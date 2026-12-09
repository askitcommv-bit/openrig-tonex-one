#!/usr/bin/env python3
"""Measures the ToneX One's round-trip latency as an audio interface (tracker #157, Sascha:
"quite horrible"): computer -> USB -> pedal -> USB -> computer.

USB re-amp (SET_PARAM 22) feeds what the computer plays into the pedal's input, so a click played
on "ToneX One" comes back on "ToneX One Line Out" after: the Windows output buffer + the pedal's USB
playback cushion + one 1 ms DSP block + the pedal's USB recording path + the Windows input buffer.
Cross-correlation of the clicks gives the time. Runs WASAPI exclusive (what a DAW in exclusive /
ASIO-like mode gets) and shared (Windows' default). Re-amp is restored as found.

Close OpenRig first.  python fw/latency_probe.py [--runs 5]
"""

import argparse
import os
import sys
import time

import numpy as np
import rtmidi
import sounddevice as sd

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pedal_midi import H, claim_editor, set_param

NEEDLE = "ToneX One"
RATE = 48000


def port(midi):
    for i, name in enumerate(midi.get_ports()):
        if NEEDLE in name:
            return i
    sys.exit("No ToneX One MIDI port (is OpenRig open?)")


def params(out, inp):
    while inp.get_message():
        pass
    out.send_message(H + [0x2D, 0xF7])
    end = time.time() + 0.5
    while time.time() < end:
        m = inp.get_message()
        if m and m[0][:5] == H + [0x77]:
            p = m[0]
            return {p[5] + k: p[7 + k] for k in range(p[6])}
        time.sleep(0.005)
    return {}


def device(kind):
    wasapi = next(i for i, h in enumerate(sd.query_hostapis()) if "WASAPI" in h["name"])
    key = "max_output_channels" if kind == "output" else "max_input_channels"
    for i, d in enumerate(sd.query_devices()):
        if d["hostapi"] == wasapi and d[key] >= 2 and NEEDLE in d["name"]:
            return i
    sys.exit(f"No WASAPI {kind} with {NEEDLE!r}")


def measure(spk, mic, exclusive, latency):
    n = int(2.0 * RATE)
    sig = np.zeros((n, 2), np.float32)
    clicks = [int(0.5 * RATE), int(1.2 * RATE)]
    for c in clicks:
        sig[c:c + 48, :] = np.hanning(48)[:, None].astype(np.float32) * 0.5
    ex = sd.WasapiSettings(exclusive=True) if exclusive else None
    rec = sd.playrec(sig, samplerate=RATE, channels=2, dtype="float32", device=(mic, spk),
                     latency=latency, extra_settings=(ex, ex) if ex else None)
    sd.wait()
    x = rec[:, 0] + rec[:, 1]
    ref = sig[:, 0]
    corr = np.correlate(x[: n], ref[: int(0.9 * RATE)], mode="valid")
    lag = int(np.argmax(np.abs(corr)))
    return lag / RATE * 1000.0, float(np.max(np.abs(x)))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=5)
    a = ap.parse_args()
    mo, mi = rtmidi.MidiOut(), rtmidi.MidiIn()
    mi.ignore_types(sysex=False)
    mo.open_port(port(mo))
    mi.open_port(port(mi))
    claim_editor(mo)
    time.sleep(0.2)
    was = params(mo, mi).get(22, 0)
    set_param(mo, 22, 127)
    time.sleep(0.3)
    spk, mic = device("output"), device("input")
    try:
        for name, exclusive, lat in [("WASAPI exclusive, low", True, "low"), ("WASAPI shared, default", False, "high"),
                                     ("WASAPI shared, low", False, "low")]:
            vals = []
            for _ in range(a.runs):
                try:
                    ms, pk = measure(spk, mic, exclusive, lat)
                except Exception as e:  # noqa: BLE001
                    print(f"{name}: {e}")
                    break
                if pk > 1e-3:
                    vals.append(ms)
            if vals:
                print(f"{name:26s} round trip {min(vals):6.1f} .. {max(vals):6.1f} ms  (median {np.median(vals):.1f}, {len(vals)} runs)")
    finally:
        set_param(mo, 22, was)
        time.sleep(0.2)
        print(f"re-amp restored to {was}")


if __name__ == "__main__":
    main()
