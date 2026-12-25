#!/usr/bin/env python3
"""Switches between presets as they are on the pedal (or sent from .txpreset files) while a chord plays, and
reports for each pair of them:
    silent  the longest stretch in ms more than 25 dB under the softer of the two presets;
    dip     the quietest 2 ms, in dB against that preset (a chord that beats has dips of its own, ~-20 dB);
    click   the treble peak (over 5 kHz) around the switch, in dB against the highest either preset has of its own;
    late    samples the pedal's DAC had to do without;
    cpu     the pedal's load after the switch, highest and settled.

switch_gap_probe.py measures the same with stand-ins; this one is for what people really play. RAM only.
Close OpenRig first.

    python fw/preset_walk_probe.py --slots 1 2 --out <folder>                       (0-based)
    python fw/preset_walk_probe.py --files A.txpreset B.txpreset --out <folder>
"""

import argparse
import itertools
import json
import os
import time

import numpy as np
import rtmidi
from scipy.signal import butter, sosfiltfilt

from click_probe import CC_ROUTE, CC_USB_REAMP, RATE, ROUTE_TO_CC, find_port, ping
from pedal_midi import select_slot, set_param
from preset_file import send
from switch_gap_probe import P_TRAILS, P_VOL_FOLLOWS_KNOB, underruns
from usb_tone import CHORD, UsbTone, sines

PARK = 15


def score(x, t, lag):
    """One switch, sent when `t` s were recorded: it is heard up to `lag` s later (the recording's own delay
    differs between runs), so everything from just before `t` on counts. Against the second before it and the
    last one of the recording, when the new preset has settled."""
    hp = np.abs(sosfiltfilt(butter(4, 5000, "highpass", fs=RATE, output="sos"), x))
    lvl = np.sqrt(np.convolve(x ** 2, np.ones(96) / 96, "same"))[::24]  # 2 ms: a hole of 7 ms has to show
    pk = np.array([hp[k:k + 48].max() for k in range(0, len(hp) - 48, 48)])
    cut = lambda v, r, a, b: v[int(a * r):int(b * r)]
    end = len(x) / RATE
    was, sw, now = (0.05, t - 0.03), (t - 0.03, t + lag + 0.3), (end - 1.0, end - 0.05)
    soft = min(np.median(cut(lvl, RATE / 24, *w)) for w in (was, now))
    loud = max(cut(pk, 1000, *w).max() for w in (was, now))  # a slicer or a gate has edges of its own
    v = cut(lvl, RATE / 24, *sw)
    quiet = longest = 0
    for low in v < soft * 10 ** (-25 / 20):
        quiet = quiet + 1 if low else 0
        longest = max(longest, quiet)
    db = lambda a, b: round(20 * float(np.log10(max(a, 1e-7) / max(b, 1e-7))), 1)
    return {"silent": longest / 2, "dip": db(v.min(), soft), "click": db(cut(pk, 1000, *sw).max(), loud)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--slots", nargs="*", type=int, default=[])
    ap.add_argument("--files", nargs="*", default=[])
    ap.add_argument("--at", type=int, default=12, help="first slot the files go to")
    ap.add_argument("--trails", type=int, choices=(0, 1), default=1)
    ap.add_argument("--amp", type=float, default=0.15)
    ap.add_argument("--repeat", type=int, default=2)
    ap.add_argument("--hold", type=float, default=2.5)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    start = ping(out, inp)
    print("pedal", start, flush=True)

    names = {s: str(s + 1) for s in a.slots}
    if a.files:
        select_slot(out, PARK)
        time.sleep(1.0)
        for k, f in enumerate(a.files):
            names[a.at + k] = send(out, inp, a.at + k, f)

    res = {"pedal": start, "trails": a.trails, "switches": []}
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, P_VOL_FOLLOWS_KNOB, 0)
        set_param(out, P_TRAILS, 127 * a.trails)
        with UsbTone(sines(a.amp, CHORD)) as tone:
            for s in names:
                select_slot(out, s)
                time.sleep(2.0)
                u = underruns(out, inp)
                cpu = [ping(out, inp)["cpu"] for _ in range(20) if not time.sleep(0.05)]
                print(f"{names[s]:>8}: cpu {min(cpu)}..{max(cpu)}%  late {underruns(out, inp) - u:g} in 1 s", flush=True)
            for x, y in itertools.permutations(names, 2):
                rows, slipped = [], 0
                while len(rows) < a.repeat and slipped < 10:
                    select_slot(out, x)
                    time.sleep(a.hold)
                    u = underruns(out, inp)
                    tone.clear()
                    time.sleep(0.9)
                    t = tone.seconds
                    select_slot(out, y)
                    cpu, end = [], time.time() + a.hold
                    while time.time() < end:
                        cpu.append(ping(out, inp)["cpu"])
                        time.sleep(0.05)
                    late = underruns(out, inp) - u
                    if tone.slips:  # the computer's stream: this one says nothing
                        slipped += 1
                        continue
                    snd = tone.sound()
                    np.save(os.path.join(a.out, f"{names[x]}-{names[y]}.npy"), snd.astype(np.float32))
                    rows.append({**score(snd.mean(axis=1), t, tone.lag), "late": late, "cpu": [max(cpu), cpu[-1]]})
                res["switches"].append({"from": names[x], "to": names[y], "runs": rows, "slipped": slipped})
                print(f"{names[x]:>8} -> {names[y]:8}" + "  |  ".join(
                    f"silent {r['silent']:6.1f} ms  dip {r['dip']:6.1f}  click {r['click']:5.1f}  late {r['late']:7.2f}  "
                    f"cpu {r['cpu'][0]}/{r['cpu'][1]}%" for r in rows) + (f"  ({slipped} done again)" if slipped else ""), flush=True)
    finally:
        select_slot(out, start["slot"])
        set_param(out, P_TRAILS, 127)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(start["route_mode"], 0))
        time.sleep(0.2)
        with open(os.path.join(a.out, "report.json"), "w") as f:
            json.dump(res, f, indent=2)


if __name__ == "__main__":
    main()
