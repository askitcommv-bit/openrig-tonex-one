#!/usr/bin/env python3
"""Checks looper reverse and half speed (FW v1.3.46) on the pedal.

Re-amps two clicks into loop 1 over USB (+ then -, 100 ms apart) through a stand-in preset with
every block off, then listens to the loop: forward (+ first), reversed (- first), half speed
(clicks 200 ms apart, a lap twice as long), reversed and half speed together. Reads the modes back
from the looper state (0x5C). RAM only; leaves the looper empty and the modes off.

    python fw/loop_modes_probe.py [--out <folder>]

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
from mtap_probe import sysex_reply

H = [0xF0, 0x7D, 0x4E, 0x32]
GAP = 4800  # frames between the clicks


def looper(out, op, a=0, b=0):
    out.send_message(H + [0x0B, op, a, b, 0xF7])
    time.sleep(0.03)


def modes(out, inp):
    while inp.get_message():
        pass
    out.send_message(H + [0x0B, 6, 0, 0, 0xF7])
    m = sysex_reply(inp, 0x5C)
    return list(m[32:35]) if m and len(m) >= 36 else None


def marks(x):
    """(+click frame, -click frame) of the first full pair in x (mono)."""
    top = np.abs(x).max()
    hits = np.where(np.abs(x) > 0.4 * top)[0]
    found, last = [], -10**9
    for h in hits:
        if h - last > 480:
            seg = x[h:h + 48]
            k = h + int(np.argmax(np.abs(seg)))
            found.append((k, 1 if x[k] > 0 else -1))
        last = h
    return found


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
    msg = H + [0x35, args.slot & 0x0F, 64, 64, 64, 64, 100, 1, 0] + DEF_ORDER
    for b in fx:
        msg += b
    rec, lock, pos = [], threading.Lock(), [0]
    click_at = {int(0.40 * RATE): 0.5, int(0.40 * RATE) + GAP: -0.5}

    def out_cb(outdata, frames, t, status):
        outdata[:] = 0.0
        for at, v in click_at.items():
            if pos[0] <= at < pos[0] + frames:
                outdata[at - pos[0], :] = v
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
            looper(out, 9, 0)     # loop 1: record
            time.sleep(1.0)
            looper(out, 9, 0)     # play
            time.sleep(0.3)
            cases = [("forward", None, 2.2), ("reverse", (14, 1), 2.2), ("half", (14, 0, 15, 1), 4.2),
                     ("reverse_half", (14, 1), 4.2)]
            for name, ops, secs in cases:
                if ops:
                    for k in range(0, len(ops), 2):
                        looper(out, ops[k], 0, ops[k + 1])
                    time.sleep(0.3)
                x = take(secs)
                m = marks(x)
                pairs = [(m[i], m[i + 1]) for i in range(len(m) - 1) if m[i][1] != m[i + 1][1]
                         and m[i + 1][0] - m[i][0] < 3 * GAP]
                laps = [m[i + 2][0] - m[i][0] for i in range(len(m) - 2) if m[i][1] == m[i + 2][1]]
                res[name] = {
                    "first": "+" if pairs and pairs[0][0][1] > 0 else "-",
                    "gap_frames": pairs[0][1][0] - pairs[0][0][0] if pairs else None,
                    "lap_frames": laps[0] if laps else None,
                    "modes": modes(out, inp),
                }
    finally:
        looper(out, 10, 3)
        looper(out, 14, 3, 0)
        looper(out, 15, 3, 0)
        select_slot(out, st["slot"] & 0x0F)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(st["route_mode"], 0))
        time.sleep(0.2)
    f, r, h, rh = res["forward"], res["reverse"], res["half"], res["reverse_half"]
    near = lambda a, b, tol: a is not None and abs(a - b) <= tol
    checks = {
        "forward": f["first"] == "+" and near(f["gap_frames"], GAP, 4) and f["modes"] == [0, 0, 0],
        "reverse": r["first"] == "-" and near(r["gap_frames"], GAP, 4) and near(r["lap_frames"], f["lap_frames"] or 0, 4)
                   and r["modes"] == [1, 0, 0],
        "half": h["first"] == "+" and near(h["gap_frames"], 2 * GAP, 6) and near(h["lap_frames"], 2 * (f["lap_frames"] or 0), 8)
                and h["modes"] == [2, 0, 0],
        "reverse_half": rh["first"] == "-" and near(rh["gap_frames"], 2 * GAP, 6) and rh["modes"] == [3, 0, 0],
    }
    checks = {k: bool(v) for k, v in checks.items()}
    res["checks"] = checks
    res["all_ok"] = all(checks.values())
    print(json.dumps(res, indent=1, default=int))
    if args.out:
        os.makedirs(args.out, exist_ok=True)
        with open(os.path.join(args.out, f"loop_modes_{st['fw']}.json"), "w") as fh:
            json.dump(res, fh, indent=2, default=int)
    sys.exit(0 if res["all_ok"] else 1)


if __name__ == "__main__":
    main()
