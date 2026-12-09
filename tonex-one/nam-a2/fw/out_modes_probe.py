#!/usr/bin/env python3
"""Checks the output modes (firmware v1.3.51, tracker #157) on the pedal, from RAM.

  1. firmware v1.3.51+ running from RAM (nothing is written to the pedal);
  2. the user's three-preset example over SET_PARAM 37..41 and PARAMS (0x2D -> 0x77), with real
     preset switches: presets A, B Global (Stereo amp), C Per preset Stereo dry; Headphones Off on A
     -> B Off, C Stereo dry; C changed -> only C; C to Global -> Off, then follows;
  3. what the computer records (Windows "ToneX One Line Out") in each USB mode, with the internal
     test riff (SET_PARAM 20 = 127) as the guitar: Stereo dry = L and R the same dry signal; L amp ·
     R dry = R is that dry signal, L is not; Stereo amp = neither is; a Headphones change leaves USB alone;
  4. "Back to the installed firmware" (0x7F RUN): the pedal restarts as it was.

The headphones themselves (Off, Mix in computer playback) need ears: see the closing message.
RAM only. Close OpenRig first.  python fw/build_and_boot.py, then python fw/out_modes_probe.py
"""

import os
import sys
import time

import numpy as np
import rtmidi
import sounddevice as sd

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pedal_midi import H, claim_editor, select_slot, set_param

NEEDLE = "ToneX One"
RATE = 48000
P_ROUTE, P_USB, P_HP, P_USB_OWN, P_HP_OWN, P_MIX = 20, 37, 38, 39, 40, 41
AMP, LR, DRY, OFF = 0, 1, 2, 3
NAMES = {AMP: "Stereo amp", LR: "L amp · R dry", DRY: "Stereo dry", OFF: "Off"}
fails = []


def check(ok, what):
    print(("PASS " if ok else "FAIL ") + what)
    if not ok:
        fails.append(what)


def port(midi):
    for i, name in enumerate(midi.get_ports()):
        if NEEDLE in name:
            return i
    sys.exit(f"No MIDI port containing {NEEDLE!r} (is OpenRig still open?)")


def drain(inp, wait=0.0):
    end, got = time.time() + wait, []
    while True:
        m = inp.get_message()
        if m:
            got.append(m[0])
            continue
        if time.time() >= end:
            return got
        time.sleep(0.005)


def sysex(got, code):
    return [m for m in got if len(m) > 5 and m[:4] == H and m[4] == code]


def ping(out, inp):
    drain(inp)
    out.send_message(H + [0x01, 0xF7])
    r = sysex(drain(inp, 0.4), 0x41)
    if not r:
        sys.exit("No PING reply")
    m = r[-1]
    return {"fw": (m[5], m[6], m[21]), "active": m[8], "mask": m[10] | (m[11] << 7) | (m[12] << 14),
            "installed": m[22]}


def params(out, inp):
    drain(inp)
    out.send_message(H + [0x2D, 0xF7])
    r = sysex(drain(inp, 0.4), 0x77)
    if not r:
        return None
    m = r[-1]
    first, count = m[5], m[6]
    return {first + k: m[7 + k] for k in range(count)}


def outputs(out, inp):
    p = params(out, inp) or {}
    return (p.get(P_USB), p.get(P_USB_OWN, 0) >= 64, p.get(P_HP), p.get(P_HP_OWN, 0) >= 64, p.get(P_MIX))


def put(out, param, value, wait=0.15):
    set_param(out, param, value)
    time.sleep(wait)


def sel(out, slot):
    select_slot(out, slot)
    time.sleep(0.5)


def find_input():
    wasapi = next(i for i, h in enumerate(sd.query_hostapis()) if "WASAPI" in h["name"])
    for i, d in enumerate(sd.query_devices()):
        if d["hostapi"] == wasapi and d["max_input_channels"] >= 2 and NEEDLE in d["name"]:
            return i
    return None


def record(dev, secs=1.0):
    x = sd.rec(int(secs * RATE), samplerate=RATE, channels=2, dtype="float32", device=dev)
    sd.wait()
    return x[int(0.2 * RATE):]


def same(a, b):
    """How alike two signals are: 1 = identical shape and level (normalized residual)."""
    e = np.sqrt(np.mean(a * a) * np.mean(b * b)) + 1e-12
    return float(np.dot(a, b) / len(a) / e)


def example(out, inp, filled):
    """Global presets follow one shared value across real preset switches; a Per preset preset keeps
    its own. (Per preset settings are part of the preset: unsaved, they revert on a switch like any
    edit, and OpenRig carries them with the preset. That path is checked in the app.)"""
    glob = []
    for s in filled:
        sel(out, s)
        if not outputs(out, inp)[3]:
            glob.append(s)
    if len(glob) < 2:
        check(False, f"two presets on Global Headphones (found {[g + 1 for g in glob]})")
        return
    a, b = glob[0], glob[1]
    print(f"\n2. A = slot {a + 1}, B = slot {b + 1} (both Global)")
    sel(out, a)
    put(out, P_HP, AMP)
    sel(out, b)
    check(outputs(out, inp)[2:4] == (AMP, False), "B Global: Stereo amp")
    sel(out, a)
    put(out, P_HP, OFF)                                   # 1. Off on A
    check(outputs(out, inp)[2] == OFF, "1. A: Headphones Off")
    sel(out, b)
    check(outputs(out, inp)[2:4] == (OFF, False), "1. B follows Global: Off (after a real switch)")
    put(out, P_HP_OWN, 127)                               # B Per preset starts from what plays
    check(outputs(out, inp)[2:4] == (OFF, True), "B to Per preset starts at what it played (Off)")
    put(out, P_HP, DRY)                                   # 3. changes only B
    check(outputs(out, inp)[2:4] == (DRY, True), "3. B Per preset: Stereo dry")
    put(out, P_HP_OWN, 0)                                 # 4. back to Global
    check(outputs(out, inp)[2:4] == (OFF, False), "3./4. Global untouched by B's own change; B on Global plays Off")
    put(out, P_HP, LR)
    sel(out, a)
    check(outputs(out, inp)[2] == LR, "4. A follows a change made on B")
    check(outputs(out, inp)[0] == AMP, "USB untouched by Headphones changes")
    put(out, P_MIX, 0)
    check(outputs(out, inp)[4] == 0, "Mix in computer playback off")
    put(out, P_MIX, 127)
    put(out, P_HP, AMP)


def usb_audio(out, inp, dev):
    print("\n3. what the computer records, test riff as the guitar")
    put(out, P_USB_OWN, 0)
    put(out, P_ROUTE, 127, 1.0)               # test riff on (live only)
    caps = {}
    for mode in (DRY, LR, AMP):
        put(out, P_USB, mode, 0.4)
        caps[mode] = record(dev)
        x = caps[mode]
        print(f"   {NAMES[mode]:14s} rms L {np.sqrt(np.mean(x[:, 0] ** 2)):.4f}  R {np.sqrt(np.mean(x[:, 1] ** 2)):.4f}"
              f"  L~R {same(x[:, 0], x[:, 1]):+.3f}")
    d = caps[DRY]
    check(np.sqrt(np.mean(d ** 2)) > 1e-3, "riff reaches USB")
    check(same(d[:, 0], d[:, 1]) > 0.999, "Stereo dry: L and R the same signal")
    lr = caps[LR]
    check(same(lr[:, 0], lr[:, 1]) < 0.98, "L amp · R dry: L and R differ")
    check(same(caps[AMP][:, 0], caps[AMP][:, 1]) < 0.999 or
          abs(np.sqrt(np.mean(caps[AMP] ** 2)) - np.sqrt(np.mean(d ** 2))) > 0.1 * np.sqrt(np.mean(d ** 2)),
          "Stereo amp is not the dry signal")
    put(out, P_USB, OFF, 0.4)
    x = record(dev)
    check(np.count_nonzero(x) == 0, f"USB None: digital silence ({np.count_nonzero(x)} non-zero samples)")
    put(out, P_USB, AMP, 0.4)
    x = record(dev)
    check(np.sqrt(np.mean(x ** 2)) > 1e-3, "USB back to Stereo amp: the riff again")
    put(out, P_HP, OFF, 0.4)
    x = record(dev)
    check(abs(np.sqrt(np.mean(x ** 2)) / (np.sqrt(np.mean(caps[AMP] ** 2)) + 1e-9) - 1.0) < 0.5,
          "Headphones Off leaves USB playing")
    put(out, P_HP, AMP)
    put(out, P_ROUTE, 0, 0.3)                 # riff off
    check(params(out, inp).get(P_ROUTE) == 0, "test riff off again (PARAM 20 = 0)")


def main():
    mo, mi = rtmidi.MidiOut(), rtmidi.MidiIn()
    mi.ignore_types(sysex=False)
    mo.open_port(port(mo))
    mi.open_port(port(mi))
    claim_editor(mo)
    st = ping(mo, mi)
    print(f"fw v{st['fw'][0]}.{st['fw'][1]}.{st['fw'][2]}, installed={st['installed']}, active {st['active'] + 1}")
    check(st["fw"] >= (1, 3, 51), "1. firmware v1.3.51 or later")
    if st["installed"]:
        sys.exit("Running from flash: this probe only runs from RAM (python fw/build_and_boot.py)")
    filled = [k for k in range(16) if (st["mask"] >> k) & 1]
    if len(filled) < 3:
        sys.exit("Needs three filled presets")
    p = params(mo, mi)
    check(p is not None and P_MIX in p, f"PARAMS carries 14..41 ({len(p or {})} values)")
    check(p.get(P_MIX) == 127, "Mix in computer playback is on by default")

    example(mo, mi, filled)
    dev = find_input()
    if dev is None:
        check(False, "WASAPI input 'ToneX One' found")
    else:
        sel(mo, filled[0])
        usb_audio(mo, mi, dev)

    print("\n4. back to the installed firmware (RUN)")
    mo.send_message(H + [0x7F, 0x52, 0x55, 0x4E, 0xF7])
    mo.close_port()
    mi.close_port()
    time.sleep(4.0)
    mo, mi = rtmidi.MidiOut(), rtmidi.MidiIn()
    mi.ignore_types(sysex=False)
    for _ in range(20):
        if any(NEEDLE in n for n in mo.get_ports()):
            break
        time.sleep(0.5)
    time.sleep(1.0)
    mo.open_port(port(mo))
    mi.open_port(port(mi))
    end = ping(mo, mi)
    check(end["installed"] == 1, f"4. installed firmware v{end['fw'][0]}.{end['fw'][1]}.{end['fw'][2]} running")
    check(end["mask"] == st["mask"], "4. every preset as it was")
    if end["active"] != st["active"]:
        select_slot(mo, st["active"])
        time.sleep(0.5)
    check(ping(mo, mi)["active"] == st["active"], f"4. slot {st['active'] + 1} playing, as found")

    print("\nALL PASSED" if not fails else f"\n{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
