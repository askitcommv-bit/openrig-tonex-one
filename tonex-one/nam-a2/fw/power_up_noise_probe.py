#!/usr/bin/env python3
"""Checks that a delay never plays the noise SDRAM holds after a power-up (fixed in FW v1.3.46).

SDRAM keeps whatever it held over a reset without a power cut, so a reset can stand in for a
power-up: fill the delay lines' part of SDRAM with pseudo-random data (the SDRAM_STATUS march
leaves its inverted pattern behind), restart the firmware, switch to a delay preset with the
input silent, and measure the output. Firmware that clears its delay lines at start-up stays
near the noise floor; firmware that doesn't plays the data at full scale.

    python fw/power_up_noise_probe.py --fill --run-installed --out <folder>   firmware in flash
    python fw/power_up_noise_probe.py --fill                                   then: python fw/build_and_boot.py
    python fw/power_up_noise_probe.py --out <folder>                           measure the RAM boot

LOUD: firmware with the bug plays full-scale noise. Turn the amp and headphones down first.
RAM only: the stand-in preset (SLOT_SET_STATE), Program Change, CC and the march never write
flash. Close OpenRig for ToneX One first (it holds the MIDI port). --max-dbfs makes it a test.
"""

import argparse
import json
import os
import sys
import threading
import time
import wave

import numpy as np
import rtmidi
import sounddevice as sd

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pedal_midi import select_slot, set_param
from click_probe import CC_ROUTE, CC_USB_REAMP, RATE, ROUTE_TO_CC, find_device, find_port, ping, write_stand_in

H = [0xF0, 0x7D, 0x4E, 0x32]
# The delay lines are SDRAM's first allocation after the 64 KB cold-code window: 2 x 2 x 192 KB.
FILL_OFF, FILL_LEN = 0x10000, 0x100000


def b7(v):
    return [(v >> (7 * i)) & 0x7F for i in range(5)]


def connect():
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    return out, inp


def fill(out, inp):
    while inp.get_message():
        pass
    out.send_message(H + [0x09] + b7(FILL_OFF) + b7(FILL_LEN) + [0xF7])
    deadline = time.time() + 5.0
    while time.time() < deadline:
        m = inp.get_message()
        if m and m[0][:5] == H + [0x59]:
            b = m[0]
            errs = sum(b[11 + i] << (7 * i) for i in range(5))
            print(f"filled {FILL_LEN // 1024} KB of SDRAM at 0x{FILL_OFF:X} with pseudo-random data "
                  f"(sdram ok {b[5]}, march errors {errs})", flush=True)
            return
        time.sleep(0.005)
    sys.exit("no SDRAM_STATUS reply (firmware without the SDRAM status command?)")


def reconnect(timeout=15.0):
    t = time.time() + timeout
    time.sleep(1.5)
    while time.time() < t:
        time.sleep(0.5)
        try:
            out, inp = connect()
            return out, inp
        except SystemExit:
            continue
    sys.exit("the pedal did not come back")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--fill", action="store_true", help="fill the delay lines' SDRAM with pseudo-random data first")
    ap.add_argument("--run-installed", action="store_true", help="then restart into the firmware in flash")
    ap.add_argument("--slot", type=int, default=15, help="0-based slot for the stand-in delay preset (RAM only)")
    ap.add_argument("--seconds", type=float, default=4.0)
    ap.add_argument("--max-dbfs", type=float, help="fail (exit 1) when the output peak is above this")
    ap.add_argument("--out", help="measure and write the take here")
    args = ap.parse_args()

    out, inp = connect()
    st = ping(out, inp)
    print(f"running firmware {st['fw']}, slot {st['slot'] + 1}", flush=True)
    if args.fill:
        fill(out, inp)
    if args.run_installed:
        out.send_message(H + [0x7F, 0x52, 0x55, 0x4E, 0xF7])
        out.close_port()
        inp.close_port()
        out, inp = reconnect()
        st = ping(out, inp)
        print(f"restarted into firmware {st['fw']} from flash", flush=True)
    if not args.out:
        return

    os.makedirs(args.out, exist_ok=True)
    spk, line = find_device("output"), find_device("input")
    rec, lock = [], threading.Lock()

    def out_cb(outdata, frames, t, status):
        outdata[:] = 0.0  # silent USB re-amp input: anything at the output comes from the pedal

    def in_cb(indata, frames, t, status):
        with lock:
            rec.append(indata.copy())

    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, 23, 0)  # each preset's own volume
        write_stand_in(out, args.slot, 100, amp=False)  # tape delay ~320 ms, feedback 60, mix 60 + hall
        ost = sd.OutputStream(device=spk, samplerate=RATE, channels=2, dtype="float32", callback=out_cb,
                              extra_settings=sd.WasapiSettings(exclusive=True))
        ist = sd.InputStream(device=line, samplerate=RATE, channels=2, dtype="float32", callback=in_cb)
        with ost, ist:
            time.sleep(0.5)
            select_slot(out, args.slot & 0x0F)  # the delay starts on, as at power-up
            time.sleep(args.seconds)
    finally:
        select_slot(out, st["slot"] & 0x0F)
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(st["route_mode"], 0))
        time.sleep(0.2)

    x = np.concatenate(rec).astype(np.float64)
    with wave.open(os.path.join(args.out, "take.wav"), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes((np.clip(x, -1, 1) * 32767).astype(np.int16).tobytes())
    after = x[int(0.5 * RATE):]
    db = lambda v: round(20 * np.log10(max(v, 1e-9)), 1)
    peak, rms = db(np.max(np.abs(after))), db(np.sqrt(np.mean(after ** 2)))
    rep = {"firmware": st["fw"], "filled": args.fill, "peak_dbfs": peak, "rms_dbfs": rms}
    with open(os.path.join(args.out, "report.json"), "w") as f:
        json.dump(rep, f, indent=2)
    print(f"output after the switch: peak {peak} dBFS, RMS {rms} dBFS", flush=True)
    if args.max_dbfs is not None and peak > args.max_dbfs:
        print(f"FAIL: peak above {args.max_dbfs} dBFS")
        sys.exit(1)


if __name__ == "__main__":
    main()
