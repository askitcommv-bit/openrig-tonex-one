#!/usr/bin/env python3
"""Measures what a preset switch, a block or bypass does to the sound, at the pedal's USB output.

Plays a chord into the pedal over USB re-amp, and for each change reports:
    gap    the quietest 5 ms, in dB against the quiet moments of the chord around it (0 = no hole);
    click  the treble peak (over 5 kHz), in dB against the loud end of the treble around it;
    late   samples the pedal's DAC had to do without, all changes of the scenario together (0 = never late).

The presets are stand-ins written to the pedal's RAM (SLOT_SET_STATE never touches flash), so a restart
brings the saved ones back: with auto-save off, leave the pedal restarted afterwards. They keep the
captures of the slots used: --same are two presets with the same NAM, --other one with another NAM.
Close OpenRig first.

    python fw/switch_gap_probe.py --same 5 6 --other 3 --out <folder>       (slots are 0-based)
"""

import argparse
import json
import os
import time

import numpy as np
import rtmidi
from scipy.signal import butter, sosfiltfilt

from click_probe import CC_ROUTE, CC_USB_REAMP, DEF_ORDER, RATE, ROUTE_TO_CC, find_port, ping
from pedal_midi import H, select_slot, set_param
from usb_tone import CHORD, UsbTone, sines

BLOCK_ENABLE, CODEC_DIAG, SLOT_SET_STATE = 0x31, 0x02, 0x35
P_BYPASS, P_VOL_FOLLOWS_KNOB, P_TRAILS = 19, 23, 29
COMP, DRIVE, NAM1, NAM2, EQ, MOD, DELAY, REVERB, CAB1 = 1, 2, 3, 4, 5, 6, 7, 8, 12
SPLIT_OFF = [0, 0, 64, 96, 96, 64, 64, 0, 64]
MICS = [0, 30, 0, 20, 1, 60, 0, 30, 40, 0, 0, 0]  # the same microphones in every stand-in
HOLD = 1.2  # s after each change


def preset(out, slot, blocks, volume=70, cab=1):
    """A stand-in: the slot's own NAM into a built-in cab, plus `blocks` {id: (model, p0..p3)}."""
    fx = [[0, 0, 64, 64, 64, 64] for _ in range(14)]
    fx[NAM1] = [1, 0, 64, 64, 127, 0]
    fx[CAB1] = [1, cab, 20, 100, 64, 0]
    for b, v in blocks.items():
        fx[b] = [1, *v]
    msg = [*H, SLOT_SET_STATE, slot, 64, 64, 64, 64, volume, 1, 0, *DEF_ORDER]
    for f in fx:
        msg += f
    msg += [0] * 14 + SPLIT_OFF + MICS + MICS
    out.send_message(msg + [0xF7])
    time.sleep(0.12)


def underruns(out, inp):
    """Samples (48 kHz) the DAC had to do without so far. The pedal counts them at its converter's 4x rate."""
    while inp.get_message():
        pass
    out.send_message([*H, CODEC_DIAG, 0xF7])
    end = time.time() + 1.0
    while time.time() < end:
        m = inp.get_message()
        if m and m[0][:5] == [*H, 0x43]:
            w = m[0][6 + 6 * 8: 6 + 7 * 8]
            return int("".join(f"{n:x}" for n in w), 16) / 4
        time.sleep(0.002)
    raise SystemExit("no codec report")


def score(x, t):
    """Per change, over the whole second it falls in (the capture delay differs between runs): the quietest
    5 ms against the quiet end (5%) of that second, and the treble peak against its loud end (95%). What is
    steady scores near 0; `steady` is the second before the first change."""
    hp = np.abs(sosfiltfilt(butter(4, 5000, "highpass", fs=RATE, output="sos"), x))
    lvl = np.sqrt(np.convolve(x ** 2, np.ones(240) / 240, "same"))[::24]
    pk = np.array([hp[k:k + 48].max() for k in range(0, len(hp) - 48, 48)])
    db = lambda a, b: round(20 * float(np.log10(max(a, 1e-7) / max(b, 1e-7))), 1)

    def one(a, b):
        v, p = lvl[int(a * RATE / 24):int(b * RATE / 24)], pk[int(a * 1000):int(b * 1000)]
        return {"gap": db(v.min(), np.percentile(v, 5)), "click": db(p.max(), np.percentile(p, 95))}
    return one(0.1, t[0] - 0.3), [one(e - 0.3, e + HOLD - 0.3) for e in t]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--same", nargs=2, type=int, required=True)
    ap.add_argument("--other", type=int, required=True)
    ap.add_argument("--amp", type=float, default=0.15)
    ap.add_argument("--repeat", type=int, default=3)
    ap.add_argument("--only", nargs="*")
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    A, B, C = a.same[0], a.same[1], a.other

    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    start = ping(out, inp)
    print("pedal", start, flush=True)

    amb = {DELAY: (0, 50, 50, 40, 64), REVERB: (0, 60, 60, 40, 64)}
    chorus = {MOD: (0, 40, 50, 50, 64)}
    heavy = {COMP: (1, 40, 50, 60, 64), DRIVE: (0, 40, 60, 60, 64), EQ: (0, 64, 70, 64, 64), **chorus, **amb}
    sw = lambda x, y: (lambda k: select_slot(out, y if k % 2 == 0 else x))
    byp = lambda k: set_param(out, P_BYPASS, 127 if k % 2 == 0 else 0)
    blk = lambda b: (lambda k: out.send_message([*H, BLOCK_ENABLE, b, k % 2, 0xF7]))
    scenarios = {  # name: (presets {slot: (blocks, volume)}, first slot, change k)
        "bypass": ({A: ({}, 70)}, A, byp),
        "NAM block off/on": ({A: ({}, 70)}, A, blk(NAM1)),
        "chorus off/on": ({A: (chorus, 70)}, A, blk(MOD)),
        "same NAM": ({A: ({}, 70), B: ({}, 70)}, A, sw(A, B)),
        "same NAM, other effects": ({A: (chorus, 70), B: (amb, 60)}, A, sw(A, B)),
        "other NAM": ({A: ({}, 70), C: ({}, 70)}, A, sw(A, C)),
        "other NAM, other effects": ({A: (amb, 70), C: (chorus, 60)}, A, sw(A, C)),
        "other NAM, heavy presets": ({A: (heavy, 70), C: (heavy, 70)}, A, sw(A, C)),
    }

    res = {"pedal": start, "scenarios": {}}
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, P_VOL_FOLLOWS_KNOB, 0)
        set_param(out, P_TRAILS, 127)
        with UsbTone(sines(a.amp, CHORD)) as tone:
            time.sleep(1.0)
            for name, (slots, first, change) in scenarios.items():
                if a.only and name not in a.only:
                    continue
                select_slot(out, 15)
                time.sleep(0.3)
                for s, (blocks, vol) in slots.items():
                    preset(out, s, blocks, vol)
                select_slot(out, first)
                time.sleep(1.5)
                cpu = [ping(out, inp)["cpu"] for _ in range(5)]
                u0 = underruns(out, inp)
                tone.clear()
                time.sleep(HOLD)
                t = []
                for k in range(2 * a.repeat):
                    t.append(tone.seconds + tone.lag)
                    change(k)
                    time.sleep(HOLD)
                slips = tone.slips
                x = tone.sound()[:, 0]
                np.save(os.path.join(a.out, name.replace(" ", "_").replace("/", "-").replace(",", "") + ".npy"), x.astype(np.float32))
                (steady, rows), late = score(x, t), underruns(out, inp) - u0
                res["scenarios"][name] = {"steady": steady, "changes": rows, "late": late, "cpu": max(cpu), "slips": slips, "t": t}
                print(f"{name:26s} gap {' '.join('%6.1f' % r['gap'] for r in rows)}  (steady {steady['gap']:5.1f})"
                      f"  click {' '.join('%5.1f' % r['click'] for r in rows)}  (steady {steady['click']:4.1f})"
                      f"  late {late}  cpu {max(cpu)}%"
                      f"{f'  the computer let the stream slip {slips}x: run it again' if slips else ''}", flush=True)
    finally:
        set_param(out, P_BYPASS, 0)
        select_slot(out, start["slot"] & 0x0F)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(start["route_mode"], 0))
        time.sleep(0.2)
        with open(os.path.join(a.out, "report.json"), "w") as f:
            json.dump(res, f, indent=2)


if __name__ == "__main__":
    main()
