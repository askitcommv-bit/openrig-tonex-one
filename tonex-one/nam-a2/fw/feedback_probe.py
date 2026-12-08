#!/usr/bin/env python3
"""Checks the Feedbacker (FW v1.3.46, FXCAT_FEEDBACK) on the pedal.

Re-amps a plucked A string (110 Hz, harmonics, fading 4 dB a second) over USB through a stand-in
preset that has only the Drive slot (no amp, no cab), set to the Feedbacker, and compares the
output with the same pluck through the block switched off:
  auto_before   Auto, Onset ~1.1 s: before the bloom the output is the dry pluck (+/- 1.5 dB)
  auto_bloom    after it the note no longer fades: 2.5 .. 3.5 s it is far louder than dry
  octave        harmonic Octave: the bloom sings at 220 Hz
  hold_off      Hold: nothing before the trigger (CC 33)
  hold_on       Hold: the trigger held 1.5 .. 3 s brings it in; released, it goes
  cpu           the pedal's CPU with the Feedbacker and its pitch tracking running

    python fw/feedback_probe.py [--out <folder>]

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
FXCAT_FEEDBACK = 14
HOLD = 4
HZ = 110.0
SECONDS = 4.5
CC_FREEZE = 33


def stand_in(out, slot, enabled, sub, p):
    fx = [[0, 0, 0, 0, 0, 0] for _ in range(14)]
    fx[FX_DRIVE] = [1 if enabled else 0, (FXCAT_FEEDBACK << 3) | sub] + list(p)
    msg = [0xF0, 0x7D, 0x4E, 0x32, 0x35, slot & 0x0F, 64, 64, 64, 64, 100, 1, 0] + DEF_ORDER
    for b in fx:
        msg += [v & 0x7F for v in b]
    out.send_message(msg + [0xF7])
    time.sleep(0.05)


def pluck_signal(n_total):
    t = np.arange(n_total) / RATE - 0.3
    env = np.where(t >= 0, 0.25 * 10 ** (-4.0 * np.maximum(t, 0) / 20.0), 0.0)
    ph = 2 * np.pi * HZ * t
    return (env * (np.sin(ph) + 0.5 * np.sin(2 * ph) + 0.25 * np.sin(3 * ph) + 0.12 * np.sin(4 * ph)) / 1.6).astype(np.float32)


def take(out, spk, line, slot, trigger=None):
    sig = pluck_signal(int((SECONDS + 1.0) * RATE))
    rec, lock, pos = [], threading.Lock(), [0]

    def out_cb(outdata, frames, t, status):
        a = pos[0]
        chunk = sig[a:a + frames]
        if len(chunk) < frames:
            chunk = np.pad(chunk, (0, frames - len(chunk)))
        outdata[:] = chunk[:, None]
        pos[0] += frames

    def in_cb(indata, frames, t, status):
        with lock:
            rec.append(indata.copy())

    select_slot(out, slot & 0x0F)
    time.sleep(0.4)
    ost = sd.OutputStream(device=spk, samplerate=RATE, channels=2, dtype="float32", callback=out_cb,
                          extra_settings=sd.WasapiSettings(exclusive=True))
    ist = sd.InputStream(device=line, samplerate=RATE, channels=2, dtype="float32", callback=in_cb)
    with ost, ist:
        t0 = time.time()
        if trigger:
            time.sleep(trigger[0])
            set_param(out, CC_FREEZE, 127)
            time.sleep(trigger[1] - trigger[0])
            set_param(out, CC_FREEZE, 0)
        time.sleep(max(0.0, SECONDS - (time.time() - t0)))
    return np.concatenate(rec).astype(np.float64).mean(axis=1)


def level_db(x, t0, t1, hz):
    a, z = int(t0 * RATE), int(t1 * RATE)
    seg = x[a:z]
    n = np.arange(len(seg))
    w = np.hanning(len(seg))
    best = 1e-12
    for f in np.arange(hz * 0.985, hz * 1.015, 0.25):
        v = 4 * abs(np.sum(seg * w * np.exp(-2j * np.pi * f * n / RATE))) / len(seg)
        best = max(best, v)
    return round(20 * np.log10(best), 2)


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
    auto_p = (100, 89, 110, 0)  # Onset 100 ms * 2^(89 * 5 / 127) ~ 1.13 s
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, 23, 0)
        set_param(out, CC_FREEZE, 0)
        takes = {}
        for name, en, sub, p, trig in [
            ("dry", False, 0, auto_p, None),
            ("auto", True, 0, auto_p, None),
            ("octave", True, 1, (100, 60, 110, 0), None),
            ("hold", True, HOLD, (100, 20, 110, 0), (1.5, 3.0)),
        ]:
            stand_in(out, args.slot, en, sub, p)
            x = take(out, spk, line, args.slot, trig)
            takes[name] = x
            if name == "auto":
                res["cpu_pct"] = ping(out, inp).get("cpu")
    finally:
        set_param(out, CC_FREEZE, 0)
        select_slot(out, st["slot"] & 0x0F)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(st["route_mode"], 0))
        time.sleep(0.2)

    d, a, o, h = takes["dry"], takes["auto"], takes["octave"], takes["hold"]
    res["levels"] = {
        "dry_early": level_db(d, 0.45, 0.95, HZ), "auto_early": level_db(a, 0.45, 0.95, HZ),
        "dry_late": level_db(d, 2.5, 3.5, HZ), "auto_late": level_db(a, 2.5, 3.5, HZ),
        "dry_220_late": level_db(d, 2.5, 3.5, 2 * HZ), "octave_220_late": level_db(o, 2.5, 3.5, 2 * HZ),
        "hold_before": level_db(h, 0.6, 1.4, HZ), "hold_held": level_db(h, 2.2, 2.9, HZ),
        "hold_after": level_db(h, 3.6, 4.3, HZ), "dry_hold_after": level_db(d, 3.6, 4.3, HZ),
    }
    L = res["levels"]
    checks = {
        "auto_before": abs(L["auto_early"] - L["dry_early"]) < 1.5,
        "auto_bloom": L["auto_late"] - L["dry_late"] > 8.0,
        "octave": L["octave_220_late"] - L["dry_220_late"] > 8.0,
        "hold_off": abs(L["hold_before"] - level_db(d, 0.6, 1.4, HZ)) < 1.5,
        "hold_on": L["hold_held"] - level_db(d, 2.2, 2.9, HZ) > 8.0 and abs(L["hold_after"] - L["dry_hold_after"]) < 3.0,
        "cpu": res.get("cpu_pct") is not None and res["cpu_pct"] < 60,
    }
    res["checks"] = {k: bool(v) for k, v in checks.items()}
    res["all_ok"] = all(res["checks"].values())
    print(json.dumps(res, indent=1))
    if args.out:
        os.makedirs(args.out, exist_ok=True)
        with open(os.path.join(args.out, f"feedback_{st['fw']}.json"), "w") as f:
            json.dump(res, f, indent=2)
    sys.exit(0 if res["all_ok"] else 1)


if __name__ == "__main__":
    main()
