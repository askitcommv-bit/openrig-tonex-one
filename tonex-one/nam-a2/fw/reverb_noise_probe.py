#!/usr/bin/env python3
"""Measures the noise the reverb (and optionally the delay) adds while a quiet note plays.

Plays a steady 440 Hz sine into the pedal over USB re-amp, through a stand-in preset with no amp,
a built-in cab and a Hall reverb (plus a Crisp Digital delay with --delay; --no-reverb for the delay alone), and measures the output
spectrum away from the sine's harmonics: whatever sits there was added by the effects. Then the
same with the effects off, for the floor of the rest of the chain. FW v1.3.46 stores delay lines
and reverb tanks as half floats; before, int16 truncation left a floor near -78 dBFS.

    python fw/reverb_noise_probe.py --amp-db -40 [--delay [--no-reverb]] [--out <folder>]

RAM only (SLOT_SET_STATE, Program Change, CC). Close OpenRig for ToneX One first.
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

F0 = 440.0


def stand_in(out, slot, reverb, delay, delay_model=2):
    fx = [[0, 0, 0, 0, 0, 0] for _ in range(14)]
    fx[12] = [1, 1, 20, 100, 64, 0]                       # CAB1: built-in 4x12
    fx[7] = [1 if delay else 0, delay_model, 90, 100, 60, 72]  # Delay: Crisp Digital (no wow), ~320 ms, feedback 100, mix 60
    fx[8] = [1 if reverb else 0, 0, 127, 30, 127, 64]     # Reverb: hall, longest decay, mix full
    msg = [0xF0, 0x7D, 0x4E, 0x32, 0x35, slot & 0x0F, 64, 64, 64, 64, 100, 1, 0] + DEF_ORDER
    for b in fx:
        msg += [v & 0x7F for v in b]
    out.send_message(msg + [0xF7])
    time.sleep(0.05)


def take(out, spk, line, slot, amp, seconds):
    rec, lock, pos = [], threading.Lock(), [0]

    def out_cb(outdata, frames, t, status):
        n = np.arange(pos[0], pos[0] + frames)
        s = amp * np.sin(2 * np.pi * F0 * n / RATE)
        outdata[:, 0] = s
        outdata[:, 1] = s
        pos[0] += frames

    def in_cb(indata, frames, t, status):
        with lock:
            rec.append(indata.copy())

    select_slot(out, slot & 0x0F)
    ost = sd.OutputStream(device=spk, samplerate=RATE, channels=2, dtype="float32", callback=out_cb,
                          extra_settings=sd.WasapiSettings(exclusive=True))
    ist = sd.InputStream(device=line, samplerate=RATE, channels=2, dtype="float32", callback=in_cb)
    with ost, ist:
        time.sleep(seconds)
    x = np.concatenate(rec)[:, 0].astype(np.float64)
    return x[-int(4.0 * RATE):]  # the last 4 s: the onset's own tail (T60 ~3 s at full decay) has died away


def off_harmonic_floor(x):
    """RMS (dBFS) of the spectrum between 100 Hz and 16 kHz, away from the sine's harmonics."""
    n = len(x) - len(x) % RATE
    x = x[:n]
    win = np.hanning(n)
    spec = np.fft.rfft(x * win)
    f = np.fft.rfftfreq(n, 1.0 / RATE)
    keep = (f > 100) & (f < 16000)
    for k in range(1, int(16000 / F0) + 1):
        keep &= np.abs(f - k * F0) > 40.0
    # Parseval with the Hann window's power gain, scaled back to the whole band.
    pw = np.sum(np.abs(spec[keep]) ** 2) / np.sum(win ** 2) * 2.0 / n
    band = np.sum((f > 100) & (f < 16000))
    pw *= band / max(np.sum(keep), 1)
    return round(10 * np.log10(max(pw, 1e-20)), 1)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--amp-db", type=float, default=-40.0, help="sine level into the pedal, dBFS")
    ap.add_argument("--delay", action="store_true", help="Crisp Digital delay on too")
    ap.add_argument("--no-reverb", action="store_true", help="with --delay: the delay alone")
    ap.add_argument("--slot", type=int, default=15)
    ap.add_argument("--seconds", type=float, default=12.0)
    ap.add_argument("--out")
    args = ap.parse_args()

    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    spk, line = find_device("output"), find_device("input")
    st = ping(out, inp)
    amp = 10 ** (args.amp_db / 20.0)
    res = {"firmware": st["fw"], "amp_dbfs": args.amp_db, "delay": args.delay}
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, 23, 0)
        for name, rv in (("effects_off", False), ("effects_on", True)):
            stand_in(out, args.slot, reverb=rv and not args.no_reverb, delay=rv and args.delay)
            x = take(out, spk, line, args.slot, amp, args.seconds)
            res[name + "_noise_dbfs"] = off_harmonic_floor(x)
            res[name + "_rms_dbfs"] = round(20 * np.log10(np.sqrt(np.mean(x ** 2)) + 1e-12), 1)
    finally:
        select_slot(out, st["slot"] & 0x0F)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(st["route_mode"], 0))
        time.sleep(0.2)
    print(json.dumps(res))
    if args.out:
        os.makedirs(args.out, exist_ok=True)
        with open(os.path.join(args.out, f"reverb_noise_{st['fw']}_{int(args.amp_db)}.json"), "w") as f:
            json.dump(res, f, indent=2)


if __name__ == "__main__":
    main()
