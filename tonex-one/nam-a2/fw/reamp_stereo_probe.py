#!/usr/bin/env python3
"""Stereo sound from the computer into the rig (USB re-amp): is it mixed to mono without crackle?

Up to v1.4.14 the pedal took left alone whenever a sample on the right was near 0, also in the middle of a stereo
sound: 1 to 3 samples at double level each time the right side crossed 0. Plays a tone left and another one right
through an empty preset and counts samples that stick out from their neighbours. Then left only, which has to come
out as loud as the same tone on both sides (a mono recording on one side is not halved).

Slot 16 gets a stand-in preset (RAM only): restart the pedal afterwards. Close OpenRig first, and keep the computer
quiet: whatever else it plays goes through the rig too.

    python fw/reamp_stereo_probe.py
"""

import time

import numpy as np
import rtmidi

from click_probe import CC_ROUTE, CC_USB_REAMP, RATE, ROUTE_TO_CC, find_port, ping
from exp_sweep_probe import SLOT, stand_in
from pedal_midi import select_slot, set_param
from switch_gap_probe import P_VOL_FOLLOWS_KNOB
from usb_tone import UsbTone, sines, stereo


def spikes(x):
    """Samples far off the line between their neighbours, which do go on smoothly."""
    off = np.abs(x[1:-1] - (x[:-2] + x[2:]) / 2)
    return int(np.sum((off > 0.03 * np.max(np.abs(x))) & (off > 4 * np.abs(x[2:] - x[:-2]))))


def main():
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    start = ping(out, inp)
    inp.close_port()
    print("pedal", start)
    a, b, nothing = sines(0.2, (220.0,)), sines(0.2, (171.0,)), lambda k: 0.0 * k
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, P_VOL_FOLLOWS_KNOB, 0)
        select_slot(out, 0)
        time.sleep(0.1)
        stand_in(out)
        select_slot(out, SLOT)
        for name, signal in (("the same left and right", stereo(a, a)), ("two tones", stereo(a, b)),
                             ("right much quieter", stereo(a, lambda k: 0.005 * b(k))), ("left only", stereo(a, nothing))):
            with UsbTone(signal) as tone:
                time.sleep(1.0)
                for _ in range(5):
                    tone.clear()
                    time.sleep(4.0)
                    if not tone.slips:
                        break
                x = tone.sound()[:, 0]
                print(f"{name:24s} {spikes(x):5d} spikes in {len(x) / RATE:.1f} s, level {np.std(x):.4f}"
                      f"{'   the computer slipped' if tone.slips else ''}", flush=True)
    finally:
        select_slot(out, start["slot"])
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(start["route_mode"], 0))


if __name__ == "__main__":
    main()
