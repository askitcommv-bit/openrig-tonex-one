#!/usr/bin/env python3
"""Puts presets exported from OpenRig (.txpreset) on the pedal the way the app sends them, for bug reports
that come with one. RAM only: nothing is saved, a restart brings the pedal's own presets back (auto-save
must be off). NAMs come from the file; Cab IRs don't, a block that needs one is reported.

    python fw/preset_file.py --slot 12 A.txpreset B.txpreset      (12 and 13, 0-based)
"""

import argparse
import base64
import json
import sys
import time

import rtmidi

from click_probe import find_port, ping
from pedal_midi import H

CHUNK, WEIGHTS = 168, 1871 * 4
NAM1, NAM2, CAB1, CAB2, BLOCKS = 3, 4, 12, 13, 14
MIC = ("mic1_type", "mic1_pos", "mic1_angle", "mic1_dist", "mic2_type", "mic2_pos", "mic2_angle", "mic2_dist",
       "mic_blend", "mic2_phase", "room_mix", "flags")


def pack7(raw):
    out = []
    for k in range(0, len(raw), 7):
        g = raw[k:k + 7]
        out.append(sum(1 << i for i, b in enumerate(g) if b & 0x80))
        out += [b & 0x7F for b in g]
    return out


def msg(*body):
    return [*H, *(int(b) & 0x7F for b in body), 0xF7]


def read(path):
    """The preset, and the weights of its NAMs (None: the block has no capture)."""
    with open(path, encoding="utf-8") as f:
        d = json.load(f)
    p = d["preset"]
    nams = []
    for key in ("capture_path", "nam2_capture_path"):
        name = (p.get(key) or "").removeprefix("embedded://")
        raw = base64.b64decode(d["files"][name]["data_b64"]) if name else None
        nams.append(raw[len(raw) - 4 - WEIGHTS:len(raw) - 4] if raw else None)
    for u, b in enumerate((CAB1, CAB2)):
        if p["fx"][b]["enabled"] and p["fx"][b]["model"] == 0:
            print(f"{path}: Cab {u + 1} plays an IR, which isn't sent", file=sys.stderr)
    return p, nams


def state_msgs(slot, p):
    """Everything about a preset but its NAMs, as OpenRig's push writes it."""
    s, t, x = p["split"], p.get("fx_tone", {}), p.get("v16_extras", {})
    state = [0x35, slot, p["gain"], p["bass"], p["mid"], p["treble"], p["volume"], p["color_idx"] & 7, 0, *p["chain_order"]]
    for f in p["fx"]:
        state += [f["enabled"], f["model"], *f["p"]]
    state += [*p["block_lane"], s["enabled"], s["split_type"], s["xover_cc"], s["level_a"], s["level_b"], s["pan_a"],
              s["pan_b"], s["flags"], s["blend_cc"]]
    for m in p["cab_mics"]:
        state += [m[k] for k in MIC]
    out = [msg(*state)]
    e = p.get("eq_ext")
    if e:
        bands = [v for b in e["bands"] for v in (b["freq_cc"], b["gain_cc"], b["q_cc"])]
        out.append(msg(0x3B, slot, *bands, e["level_cc"], e["flags"], e.get("low_cut_cc", 0), e.get("high_cut_cc", 127)))
    out.append(msg(0x3F, slot, t.get("dly_lo_cc", 0), t.get("dly_hi_cc", 127), t.get("rev_lo_cc", 0),
                   t.get("rev_hi_cc", 127), t.get("flags", 0), t.get("dly_duck_cc", 0), t.get("frz_motion_cc", 0),
                   t.get("rev_ext", 0) & 0x0F))
    for c in p.get("eq_cut_ext", {}).get("entries", []):
        if c["blk"] < BLOCKS:
            out.append(msg(0x5B, slot, c["blk"], c["lo_cc"], c["hi_cc"], c["lo_slope"] | c["hi_slope"] << 2))
    out.append(msg(0x4F, 3, slot, *p.get("tempo", [0] * BLOCKS)))
    vol, ext = x.get("fx_out_vol", [0] * BLOCKS), x.get("fx_ext_p", [[0] * 4] * BLOCKS)
    for b in range(BLOCKS):
        out.append(msg(0x6B, 2, 1, slot, b, vol[b]))
        if b not in (NAM1, NAM2, CAB1, CAB2):
            out.append(msg(0x6B, 3, 1, slot, b, *ext[b]))
    return out


def barrier(out, inp, token=100):
    """Until the pedal has worked through everything sent so far"""
    while inp.get_message():
        pass
    out.send_message(msg(0x36, 5, token))
    end = time.time() + 5.0
    while time.time() < end:
        m = inp.get_message()
        if m and m[0][:7] == [*H, 0x76, 5, token]:
            return
        time.sleep(0.001)
    raise SystemExit("the pedal stopped answering")


def send_nam(out, inp, slot, unit, raw, p):
    out.send_message(msg(0x10, slot, *b"probe") if unit == 0 else msg(0x13, slot, unit, *b"probe"))
    for n, off in enumerate(range(0, len(raw), CHUNK)):
        out.send_message(msg(0x11, slot, off >> 7, off & 0x7F, *pack7(raw[off:off + CHUNK])))
        time.sleep(0.0005)
        if n % 8 == 7:
            barrier(out, inp)
    scalars = [p["gain"], p["bass"], p["mid"], p["treble"], p["volume"], p["color_idx"] & 7] if unit == 0 else []
    out.send_message(msg(0x12, slot | 0x40, *scalars))
    barrier(out, inp)


def send(out, inp, slot, path):
    """Puts the preset in `path` in `slot` (not the one playing)."""
    p, nams = read(path)
    for u, raw in enumerate(nams):
        if raw:
            send_nam(out, inp, slot, u, raw, p)
    for m in state_msgs(slot, p):
        out.send_message(m)
        time.sleep(0.002)
    barrier(out, inp)
    return p["name"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("files", nargs="+")
    ap.add_argument("--slot", type=int, default=12)
    a = ap.parse_args()
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    print("pedal", ping(out, inp))
    for k, f in enumerate(a.files):
        print(f"slot {a.slot + k}: {send(out, inp, a.slot + k, f)}")


if __name__ == "__main__":
    main()
