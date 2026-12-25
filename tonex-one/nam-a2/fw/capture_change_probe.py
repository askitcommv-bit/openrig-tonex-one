#!/usr/bin/env python3
"""Does the preset that's playing sound right after another NAM capture went into it: by hand, by Reset, Undo,
A/B, or an unsaved edit played again? And another cab IR? The app does it all, with its own code (its test live_captures_put_back);
this records it over a chord and reports for each step:

    level   against the first step that should sound the same, in dB (0: the same loudness)
    tone    how far its spectrum is from that step's, in dB (0: the same capture)
    burst   the loudest 5 ms on the way there, against the louder of before and after
    click   the treble peak (over 5 kHz) on the way, against the highest either side has of its own

RAM only: boot the firmware with build_and_boot.py first, close OpenRig, play nothing else on the computer.

    python fw/capture_change_probe.py --app <the app's test program> --saved A.nam --other B.nam --out <folder>
"""

import argparse
import os
import subprocess
import sys
import tempfile
import wave

import numpy as np
import rtmidi
from scipy.signal import butter, sosfiltfilt

from click_probe import CC_ROUTE, CC_USB_REAMP, RATE, ROUTE_TO_CC, find_port, ping
from pedal_midi import set_param
from switch_gap_probe import P_VOL_FOLLOWS_KNOB
from usb_tone import CHORD, UsbTone, sines

TEST = "tonex::captures::tests::live_captures_put_back"


def pedal(route=None, reamp=None):
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    was = ping(out, inp)
    if route is not None:
        set_param(out, P_VOL_FOLLOWS_KNOB, 0)
        set_param(out, CC_ROUTE, route)
        set_param(out, CC_USB_REAMP, reamp)
        ping(out, inp)
    out.close_port()
    inp.close_port()
    return was


def db(a, b):
    return 20 * float(np.log10(max(a, 1e-7) / max(b, 1e-7)))


def spectrum(x):
    """Third-octave levels, loudness taken out"""
    p = np.abs(np.fft.rfft(x * np.hanning(len(x)))) ** 2
    f = np.fft.rfftfreq(len(x), 1 / RATE)
    e = [p[(f >= c / 2 ** (1 / 6)) & (f < c * 2 ** (1 / 6))].sum() for c in 100 * 2 ** (np.arange(20) / 3)]
    v = 10 * np.log10(np.array(e) + 1e-9)
    return v - v.max()


def write_ir(path):
    """A cab nothing like a real one: only the lows pass."""
    n = np.arange(512)
    x = np.exp(-n / 12.0) * (1 - np.exp(-n / 3.0))
    with wave.open(path, "wb") as w:
        w.setparams((1, 2, RATE, 0, "NONE", ""))
        w.writeframes((x / x.max() * 0.9 * 32767).astype("<i2").tobytes())


def rms(x, n):
    return np.sqrt(np.convolve(x ** 2, np.ones(n) / n, "valid"))[::24]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", required=True)
    ap.add_argument("--test", default=TEST)
    ap.add_argument("--saved", required=True)
    ap.add_argument("--other", required=True)
    ap.add_argument("--amp", type=float, default=0.15)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    was = pedal(0, 127)
    print("pedal", was, flush=True)
    ir = os.path.join(a.out, "probe-ir.wav")
    write_ir(ir)
    env = {**os.environ, "OPENRIG_SAVED_NAM": a.saved, "OPENRIG_OTHER_NAM": a.other, "OPENRIG_PROBE_IR": ir,
           "APPDATA": tempfile.mkdtemp()}
    hp = butter(4, 5000, "highpass", fs=RATE, output="sos")
    first, bad, finished = {}, 0, False
    try:
        with UsbTone(sines(a.amp, CHORD)) as tone:
            app = subprocess.Popen([a.app, "--ignored", "--nocapture", "--exact", a.test], env=env, text=True,
                                   encoding="utf-8", stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            name, t0 = "", 0.0
            for line in app.stdout:
                line = line.strip()
                if line.startswith("DO "):
                    name, t0 = line[3:], tone.seconds
                elif line.startswith("HEAR "):
                    hear, said = line[5:].split(" ", 1)
                    t1, x = tone.seconds, tone.sound().mean(axis=1)
                    np.save(os.path.join(a.out, name.replace("/", "") + ".npy"), x[int((t0 - 1) * RATE):].astype(np.float32))
                    part = lambda u, v: x[int(u * RATE):int(v * RATE)]
                    end, way = part(t1 - 1.1, t1 - 0.1), part(t0 - 0.05, t1 - 1.1)
                    before = part(t0 - 0.6, t0 - 0.05)
                    me = (np.sqrt(np.mean(end ** 2)), spectrum(end))
                    ref = first.setdefault(hear, me)
                    level, tone_off = db(me[0], ref[0]), float(np.mean(np.abs(me[1] - ref[1])))
                    if me[0] < 1e-3:
                        sys.exit(f"{name}: hardly any sound ({db(me[0], 1.0):.0f} dB): the chord isn't getting through")
                    n = 240
                    burst = db(rms(way, n).max(), max(rms(before, n).max(), rms(end, n).max()))
                    treble = lambda v: np.abs(sosfiltfilt(hp, v))[200:-200].max()
                    click = db(treble(way), max(treble(before), treble(end)))
                    wrong = abs(level) > 0.5 or tone_off > 1.0
                    bad += wrong
                    print(f"{name:32} should be {hear:5}  level {db(me[0], 1.0):5.1f} dB, off by {level:+5.1f}  tone {tone_off:4.1f}  burst {burst:+5.1f}  "
                          f"click {click:+5.1f}  {'WRONG' if wrong else 'ok'}   {said}{'  (slips)' if tone.slips else ''}", flush=True)
                    tone.clear()
                elif line == "DONE":
                    finished = True
                elif line and not line.startswith(("running", "test ")):
                    print("   |", line, flush=True)
            app.wait()
    finally:
        pedal(ROUTE_TO_CC.get(was["route_mode"], 0), 0)
    print("all right" if finished and not bad else f"{bad} wrong" if finished else "the app's side stopped early")


if __name__ == "__main__":
    main()
