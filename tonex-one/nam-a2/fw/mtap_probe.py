#!/usr/bin/env python3
"""Checks the 4-Tap delay's own per-tap settings (FW v1.3.46) on the pedal.

Sends a click into the pedal over USB re-amp, through a stand-in preset that has only a 4-Tap
Modulated delay (no amp, no cab, swirl off), and finds the echoes on each side:
  original   no settings: taps at 25 / 50 / 75 / 100 % of Time, original pans
  free       Free times: 150 ms hard left, 450 ms (past Time) hard right, the rest silent
  sync       Sync: one tap at 50 % of Time, centre
It also reads every setting back (MTAP_GET 0x4C -> MTAP_STATE 0x64) and checks it matches.

    python fw/mtap_probe.py [--out <folder>]

RAM only (SLOT_SET_STATE, MTAP_SET on a slot in RAM, Program Change, CC). Close OpenRig first.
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

FX_DELAY = 7
TIME_CC = 40
SYNC_ONE = 8192
FREE_MS_MAX = 2000.0


def time_ms(cc):
    t = cc / 127.0
    return 20.0 + 1980.0 * (0.20 * t + 0.80 * t * t)


def stand_in(out, slot):
    fx = [[0, 0, 0, 0, 0, 0] for _ in range(14)]
    fx[FX_DELAY] = [1, 6, TIME_CC, 0, 127, 0]  # 4-Tap Modulated, ~300 ms, no feedback, mix full, no swirl
    msg = [0xF0, 0x7D, 0x4E, 0x32, 0x35, slot & 0x0F, 64, 64, 64, 64, 100, 1, 0] + DEF_ORDER
    for b in fx:
        msg += [v & 0x7F for v in b]
    out.send_message(msg + [0xF7])
    time.sleep(0.05)


def unit_bytes(block, free, taps):
    """taps: 4 x (time value 0..16383, fb, pan, lvl)"""
    b = [block & 0x7F, 1 if free else 0]
    for v, fb, pan, lvl in taps:
        b += [(v >> 7) & 0x7F, v & 0x7F, fb, pan, lvl]
    return b


def sysex_reply(inp, cmd, timeout=1.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        m = inp.get_message()
        if m and m[0][:5] == [0xF0, 0x7D, 0x4E, 0x32, cmd]:
            return m[0]
        time.sleep(0.003)
    return None


def mtap_set(out, inp, slot, unit, ub):
    while inp.get_message():
        pass
    out.send_message([0xF0, 0x7D, 0x4E, 0x32, 0x4B, slot & 0x7F, unit & 1] + ub + [0xF7])
    return sysex_reply(inp, 0x64)


def mtap_get(out, inp, slot):
    while inp.get_message():
        pass
    out.send_message([0xF0, 0x7D, 0x4E, 0x32, 0x4C, slot & 0x7F, 0xF7])
    return sysex_reply(inp, 0x64)


def click_take(out, spk, line, slot, seconds=1.6):
    rec, lock, pos = [], threading.Lock(), [0]
    at = int(0.3 * RATE)

    def out_cb(outdata, frames, t, status):
        outdata[:] = 0.0
        if pos[0] <= at < pos[0] + frames:
            outdata[at - pos[0], :] = 0.5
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
    return np.concatenate(rec).astype(np.float64)


def echoes(x, thresh_db=-40.0):
    """Peaks per channel, as (ms after the dry click, dBFS); the dry click is the first peak."""
    res = []
    for ch in range(2):
        s = np.abs(x[:, ch])
        top = s.max()
        if top < 1e-6:
            res.append([])
            continue
        # the dry click is the loudest early peak on the summed signal
        dry = int(np.argmax(np.abs(x[:, 0]) + np.abs(x[:, 1])))
        lim = 10 ** (thresh_db / 20.0)
        peaks, i, n = [], dry + 48, len(s)
        while i < n:
            if s[i] > lim:
                j = i + int(np.argmax(s[i:i + 96]))
                peaks.append((round((j - dry) * 1000.0 / RATE, 1), round(20 * np.log10(s[j]), 1)))
                i = j + 480  # 10 ms on
            else:
                i += 1
        res.append(peaks)
    return res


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
    T = time_ms(TIME_CC)
    res = {"firmware": st["fw"], "time_ms": round(T, 1)}
    ok = True
    off = unit_bytes(0x7F, 0, [(0, 0, 0, 0)] * 4)
    free_ub = unit_bytes(FX_DELAY, 1, [(round(150 / FREE_MS_MAX * 16383), 127, 0, 127),
                                       (round(450 / FREE_MS_MAX * 16383), 127, 127, 127),
                                       (0, 0, 64, 0), (0, 0, 64, 0)])
    sync_ub = unit_bytes(FX_DELAY, 0, [(SYNC_ONE // 2, 127, 64, 127), (0, 0, 64, 0), (0, 0, 64, 0), (0, 0, 64, 0)])
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, 23, 0)
        stand_in(out, args.slot)
        for name, ub in (("original", off), ("free", free_ub), ("sync", sync_ub)):
            r0 = mtap_set(out, inp, args.slot, 0, ub)
            r1 = mtap_set(out, inp, args.slot, 1, off)
            back = mtap_get(out, inp, args.slot)
            want0 = ub if ub[0] != 0x7F else None
            got0 = back[7:7 + 22] if back else None
            match = back is not None and r0 is not None and r1 is not None and back[6] == 1 and \
                (want0 is None and got0[0] == 0x7F or got0 == want0)
            x = click_take(out, spk, line, args.slot)
            e = echoes(x)
            res[name] = {"left": e[0], "right": e[1], "read_back_matches": match}
            ok &= match
        # expectations
        L, R = res["original"]["left"], res["original"]["right"]
        want = [round(T * f, 1) for f in (0.25, 0.5, 0.75, 1.0)]
        near = lambda peaks, ms: any(abs(p[0] - ms) <= 2.0 for p in peaks)
        res["original_ok"] = all(near(L, m) for m in want) and all(near(R, m) for m in want)
        F = res["free"]
        res["free_ok"] = near(F["left"], 150) and not near(F["left"], 450) and near(F["right"], 450) and not near(F["right"], 150)
        S = res["sync"]
        res["sync_ok"] = near(S["left"], T / 2) and near(S["right"], T / 2) and len(S["left"]) == 1 and len(S["right"]) == 1
        ok &= res["original_ok"] and res["free_ok"] and res["sync_ok"]
    finally:
        mtap_set(out, inp, args.slot, 0, off)
        select_slot(out, st["slot"] & 0x0F)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(st["route_mode"], 0))
        time.sleep(0.2)
    res["all_ok"] = bool(ok)
    print(json.dumps(res, indent=1))
    if args.out:
        os.makedirs(args.out, exist_ok=True)
        with open(os.path.join(args.out, f"mtap_{st['fw']}.json"), "w") as f:
            json.dump(res, f, indent=2)
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
