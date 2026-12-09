#!/usr/bin/env python3
"""Checks that looper layers stay in time with loop 1 (FW v1.3.51, #151) on the pedal.

Re-amps a + click into loop 1 over USB, then records loop 2 while loop 1 plays, with a - click
part-way in, and closes it 100 ms late. While loop 2 records, the output carries loop 1's + click
and the live - click on the looper's own clock: their distance D is "where it was played". It must
stay D after the late close and after stop all + start, become -D with both loops reversed (turned
at different moments), and 2D (mod one cycle) with both at half speed. Before v1.3.51 the late
close added the lateness and the rest followed from there.

RAM only; leaves the looper empty, the modes off and the pedal's slot as it was.

    python fw/loop_sync_probe.py [--out <folder>]

Close OpenRig first.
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
from loop_modes_probe import looper, marks, modes

TOL = 3  # frames


def offsets(x, lap):
    """Distance (mod lap) from loop 1's + click to each - click in x (the nearest + before or after)."""
    m = marks(x)
    plus = [k for k, s in m if s > 0]
    if not plus:
        return []
    return [(k - min(plus, key=lambda p: abs(p - k))) % lap for k, s in m if s < 0]


def lap_of(x):
    p = [k for k, s in marks(x) if s > 0]
    laps = [b - a for a, b in zip(p, p[1:])]
    return int(np.median(laps)) if laps else None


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

    fx = [[0, 0, 0, 0, 0, 0] for _ in range(14)]
    H = [0xF0, 0x7D, 0x4E, 0x32]
    msg = H + [0x35, args.slot & 0x0F, 64, 64, 64, 64, 100, 1, 0] + DEF_ORDER
    for b in fx:
        msg += b
    rec, lock, pos = [], threading.Lock(), [0]
    clicks = {}

    def click_in(seconds, v):
        with lock:
            clicks[pos[0] + int(seconds * RATE)] = v

    def out_cb(outdata, frames, t, status):
        outdata[:] = 0.0
        with lock:
            for at, v in list(clicks.items()):
                if pos[0] <= at < pos[0] + frames:
                    outdata[at - pos[0], :] = v
                    del clicks[at]
            pos[0] += frames

    def in_cb(indata, frames, t, status):
        with lock:
            rec.append(indata.copy())

    def take(seconds):
        with lock:
            rec.clear()
        time.sleep(seconds)
        with lock:
            return np.concatenate(rec).astype(np.float64).mean(axis=1)

    res = {"firmware": st["fw"]}
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, 23, 0)
        out.send_message(msg + [0xF7])
        time.sleep(0.05)
        select_slot(out, args.slot & 0x0F)
        time.sleep(0.3)
        looper(out, 10, 3)        # clear all
        looper(out, 14, 3, 0)     # modes off
        looper(out, 15, 3, 0)
        ost = sd.OutputStream(device=spk, samplerate=RATE, channels=2, dtype="float32", callback=out_cb,
                              extra_settings=sd.WasapiSettings(exclusive=True))
        ist = sd.InputStream(device=line, samplerate=RATE, channels=2, dtype="float32", callback=in_cb)
        with ost, ist:
            time.sleep(0.1)
            click_in(0.40, 0.5)
            looper(out, 9, 0)     # loop 1: record ~1 s with a + click
            time.sleep(1.0)
            looper(out, 9, 0)     # play
            time.sleep(0.3)
            lap = lap_of(take(2.2))
            res["lap"] = lap
            if not lap:
                raise SystemExit("loop 1's click not heard")
            time.sleep(0.31)
            with lock:
                rec.clear()
            looper(out, 9, 1)     # loop 2: record from part-way into the cycle
            click_in(0.55, -0.5)
            time.sleep(lap / RATE + 0.10)
            looper(out, 9, 1)     # close 100 ms late: trimmed back to one cycle
            with lock:
                x0 = np.concatenate(rec).astype(np.float64).mean(axis=1)
            d0 = offsets(x0, lap)
            res["played"] = d0
            time.sleep(0.3)
            res["late_close"] = offsets(take(2.2), lap)
            looper(out, 4)        # stop all
            time.sleep(0.6)
            looper(out, 9, 0)     # the next tap starts them all from the top
            time.sleep(0.2)
            res["restart"] = offsets(take(2.2), lap)
            looper(out, 14, 0, 1)
            time.sleep(0.37)
            looper(out, 14, 1, 1)  # loop 2 reversed 370 ms after loop 1
            time.sleep(0.3)
            res["reversed"] = offsets(take(2.2), lap)
            looper(out, 14, 0, 0)
            time.sleep(0.23)
            looper(out, 14, 1, 0)
            looper(out, 15, 1, 1)
            time.sleep(0.41)
            looper(out, 15, 0, 1)  # half speed, loop 2 first
            time.sleep(0.3)
            res["half"] = offsets(take(4.4), lap)
            res["modes"] = modes(out, inp)
    finally:
        looper(out, 10, 3)
        looper(out, 14, 3, 0)
        looper(out, 15, 3, 0)
        select_slot(out, st["slot"] & 0x0F)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(st["route_mode"], 0))
        time.sleep(0.2)

    lap = res["lap"]
    d = res["played"][0] if res["played"] else None

    def all_near(vals, want, mod):
        return bool(vals) and want is not None and all(
            min((v - want) % mod, (want - v) % mod) <= TOL for v in vals)

    checks = {
        "played": d is not None and 1000 < d < lap - 1000,
        "late_close": all_near(res["late_close"], d, lap),
        "restart": all_near(res["restart"], d, lap),
        "reversed": all_near(res["reversed"], (-d) % lap if d is not None else None, lap),
        "half": all_near([v % lap for v in res["half"]], (2 * d) % lap if d is not None else None, lap),
        "modes": res.get("modes") == [2, 2, 0],
    }
    res["checks"] = {k: bool(v) for k, v in checks.items()}
    res["all_ok"] = all(res["checks"].values())
    print(json.dumps(res, indent=1, default=int))
    if args.out:
        os.makedirs(args.out, exist_ok=True)
        with open(os.path.join(args.out, f"loop_sync_{st['fw']}.json"), "w") as fh:
            json.dump(res, fh, indent=2, default=int)
    sys.exit(0 if res["all_ok"] else 1)


if __name__ == "__main__":
    main()
