#!/usr/bin/env python3
"""Checks Drive 2 (FW v1.3.46: RC Booster, Fuzz Face germanium / silicon) on the pedal.

Re-amps a 220 Hz sine over USB through a stand-in preset that has only the Drive slot (no amp, no
cab), set to each Drive 2 model, and measures the level, the harmonics and the DC at the output,
plus the pedal's CPU reading with the block running:
  rc_flat      RC Booster, Gain 0, tone at noon: as loud as with the block off (+/- 0.5 dB)
  rc_gain      RC Booster, full Gain: about +20 dB on a quiet sine
  fuzz_ge/si   Fuzz Face: clipping (THD > 20 %), even harmonics, no DC
  fuzz_input   Fuzz Face with Input rolled back: cleaner than at full Input

    python fw/drive2_probe.py [--out <folder>]

RAM only (SLOT_SET_STATE on a slot in RAM, Program Change, CC). Close OpenRig first.
"""

import argparse
import json
import os
import sys
import threading
import time

import numpy as np
import rtmidi
import sounddevice as sd

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pedal_midi import select_slot, set_param
from click_probe import CC_ROUTE, CC_USB_REAMP, DEF_ORDER, RATE, ROUTE_TO_CC, find_device, find_port, ping

FX_DRIVE = 2
FXCAT_DRIVE2 = 13
HZ = 220.0


def stand_in(out, slot, enabled, sub, p):
    fx = [[0, 0, 0, 0, 0, 0] for _ in range(14)]
    fx[FX_DRIVE] = [1 if enabled else 0, (FXCAT_DRIVE2 << 3) | sub] + list(p)
    msg = [0xF0, 0x7D, 0x4E, 0x32, 0x35, slot & 0x0F, 64, 64, 64, 64, 100, 1, 0] + DEF_ORDER
    for b in fx:
        msg += [v & 0x7F for v in b]
    out.send_message(msg + [0xF7])
    time.sleep(0.05)


def sine_take(out, spk, line, slot, amp, seconds=1.5):
    rec, lock, pos = [], threading.Lock(), [0]

    def out_cb(outdata, frames, t, status):
        n = np.arange(pos[0], pos[0] + frames)
        outdata[:] = (amp * np.sin(2 * np.pi * HZ * n / RATE)).astype(np.float32)[:, None]
        pos[0] += frames

    def in_cb(indata, frames, t, status):
        with lock:
            rec.append(indata.copy())

    select_slot(out, slot & 0x0F)
    time.sleep(0.3)
    ost = sd.OutputStream(device=spk, samplerate=RATE, channels=2, dtype="float32", callback=out_cb,
                          extra_settings=sd.WasapiSettings(exclusive=True))
    ist = sd.InputStream(device=line, samplerate=RATE, channels=2, dtype="float32", callback=in_cb)
    with ost, ist:
        time.sleep(seconds)
    x = np.concatenate(rec).astype(np.float64)
    return x[len(x) // 2:, :].mean(axis=1)  # the steady second half, mono


def analyse(x):
    n = np.arange(len(x))
    h = [2 * abs(np.sum(x * np.exp(-2j * np.pi * HZ * k * n / RATE))) / len(x) for k in range(1, 10)]
    h1 = max(h[0], 1e-12)
    rms = float(np.sqrt(np.mean(x * x)))
    return {
        "level_dbfs": round(20 * np.log10(h1), 2),
        "h2_db": round(20 * np.log10(max(h[1], 1e-12) / h1), 1),
        "h3_db": round(20 * np.log10(max(h[2], 1e-12) / h1), 1),
        "thd_pct": round(100 * float(np.sqrt(sum(v * v for v in h[1:]))) / h1, 1),
        "dc_of_rms": round(abs(float(np.mean(x))) / max(rms, 1e-12), 4),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--slot", type=int, default=15)
    ap.add_argument("--out")
    args = ap.parse_args()

    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    spk, line = find_device("output"), find_device("input")
    st = ping(out, inp)
    res = {"firmware": st["fw"]}
    cases = [
        ("off_quiet", False, 0, (0, 64, 64, 64), 0.01),
        ("rc_flat", True, 0, (0, 64, 64, 64), 0.01),
        ("rc_gain", True, 0, (127, 64, 64, 64), 0.01),
        ("rc_bass_up", True, 0, (0, 64, 64, 127), 0.01),
        ("fuzz_ge", True, 1, (100, 64, 64, 127), 0.1),
        ("fuzz_si", True, 2, (100, 64, 64, 127), 0.1),
        ("fuzz_input", True, 1, (100, 64, 64, 40), 0.1),
        ("fuzz_starved", True, 1, (100, 0, 64, 127), 0.1),
    ]
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, 23, 0)
        for name, en, sub, p, amp in cases:
            stand_in(out, args.slot, en, sub, p)
            r = analyse(sine_take(out, spk, line, args.slot, amp))
            r["cpu_pct"] = ping(out, inp).get("cpu")
            res[name] = r
    finally:
        select_slot(out, st["slot"] & 0x0F)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(st["route_mode"], 0))
        time.sleep(0.2)
    off = res["off_quiet"]["level_dbfs"]
    checks = {
        "rc_flat": abs(res["rc_flat"]["level_dbfs"] - off - 20 * np.log10(64 * 2.2 / 127)) < 0.5,
        "rc_gain": abs(res["rc_gain"]["level_dbfs"] - res["rc_flat"]["level_dbfs"] - 20.0) < 1.0,
        "fuzz_ge": res["fuzz_ge"]["thd_pct"] > 20 and res["fuzz_ge"]["h2_db"] > -30 and res["fuzz_ge"]["dc_of_rms"] < 0.02,
        "fuzz_si": res["fuzz_si"]["thd_pct"] > 20 and res["fuzz_si"]["dc_of_rms"] < 0.02,
        "fuzz_input": res["fuzz_input"]["thd_pct"] < 0.6 * res["fuzz_ge"]["thd_pct"],
    }
    checks = {k: bool(v) for k, v in checks.items()}
    res["checks"] = checks
    res["all_ok"] = all(checks.values())
    print(json.dumps(res, indent=1))
    if args.out:
        os.makedirs(args.out, exist_ok=True)
        with open(os.path.join(args.out, f"drive2_{st['fw']}.json"), "w") as f:
            json.dump(res, f, indent=2)
    sys.exit(0 if res["all_ok"] else 1)


if __name__ == "__main__":
    main()
