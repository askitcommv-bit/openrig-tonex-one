#!/usr/bin/env python3
"""Checks that the noise gate stays closed through a preset switch (GitHub #24), at the pedal's USB
output.

Feeds low hiss into the pedal over USB re-amp, puts two stand-in presets with the gate on (and an
amp, so the hiss would be clearly heard) into RAM, switches between them with Program Change and
measures the output's loudest 10 ms (100 Hz - 10 kHz) after each switch against where both presets
sit when settled (a Classic gate: digital silence). Measured on the pedal: firmware v1.3.42 burst to -9..-35 dBFS
at every switch (the gate reopened and took ~1 s to close on the hiss again); v1.3.43, where the
incoming preset's gate carries on from the outgoing one's, stays at -59..-76 dBFS.

RAM only: SLOT_SET_STATE, Program Change and CC never write flash (a power cycle brings the saved
presets back). Close OpenRig for ToneX One first. Restores the slot, route and USB re-amp.

    python fw/gate_probe.py --out <folder> [--slots 0 1] [--cycles 4] [--max-dbfs -50]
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
from scipy.signal import butter, sosfiltfilt

from click_probe import (CC_ROUTE, CC_USB_REAMP, DEF_ORDER, RATE, ROUTE_TO_CC, find_device,
                         find_port, ping)

HISS_DBFS = -50.0
WIN_MS = 10


def write_gated_preset(out, slot, model):
    """Gate (threshold well above the hiss) -> NAM1 -> built-in cab, nothing else. RAM only."""
    fx = [[0, 0, 0, 0, 0, 0] for _ in range(14)]
    fx[0] = [1, model, 100, 40, 10, 0]     # Gate: threshold -33 dB, release ~170 ms, short hold
    fx[3] = [1, 0, 64, 64, 127, 0]         # NAM1
    fx[12] = [1, 1, 20, 100, 64, 0]        # CAB1: built-in 4x12
    msg = [0xF0, 0x7D, 0x4E, 0x32, 0x35, slot & 0x0F, 64, 64, 64, 64, 100, 1, 0] + DEF_ORDER
    for b in fx:
        msg += [v & 0x7F for v in b]
    out.send_message(msg + [0xF7])
    time.sleep(0.05)


def rms_db(x):
    return 20 * np.log10(max(float(np.sqrt(np.mean(x * x))), 1e-9))


def score(x, t_switch, hold):
    """A burst is the output after a switch rising above where both presets sit when settled (an
    expander only turns the hiss down, so a preset may settle well above silence)."""
    i0 = int(t_switch * RATE)
    n = int(WIN_MS * RATE / 1000)
    before = rms_db(x[i0 - int(0.40 * RATE): i0 - int(0.05 * RATE)])
    settled = rms_db(x[i0 + int((hold - 0.8) * RATE): i0 + int((hold - 0.1) * RATE)])
    after = x[i0: i0 + int(0.40 * RATE)]
    worst = max(rms_db(after[k: k + n]) for k in range(0, len(after) - n, n // 2))
    return {"before_dbfs": round(before, 1), "settled_dbfs": round(settled, 1), "after_dbfs": round(worst, 1),
            "burst_db": round(worst - max(before, settled), 1)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--slots", nargs=2, type=int, default=[0, 1])
    ap.add_argument("--cycles", type=int, default=4)
    ap.add_argument("--hold", type=float, default=2.5, help="seconds on each preset (the old gate took ~1 s to close)")
    ap.add_argument("--model", type=int, default=0, help="gate model: 0 Classic, 1 Hard Metal, 2 Expander")
    ap.add_argument("--max-dbfs", type=float,
                    help="fail (exit 1) when a switch bursts (6 dB over both presets' settled level) louder than this")
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    mout, minp = rtmidi.MidiOut(), rtmidi.MidiIn()
    minp.ignore_types(sysex=False)
    mout.open_port(find_port(mout))
    minp.open_port(find_port(minp))
    spk, line = find_device("output"), find_device("input")
    orig = ping(mout, minp)
    print(f"start state {orig}", flush=True)
    mout.send_message([0xB0, 23, 0])  # each preset's own volume
    for sl in args.slots:
        write_gated_preset(mout, sl, args.model)

    amp = 10 ** (HISS_DBFS / 20) * np.sqrt(3)  # uniform noise at this RMS
    rng = np.random.default_rng(1)
    rec, lock = [], threading.Lock()

    def out_cb(outdata, frames, t, status):
        s = (rng.uniform(-1, 1, frames) * amp).astype(np.float32)
        outdata[:, 0] = s
        outdata[:, 1] = s

    def in_cb(indata, frames, t, status):
        with lock:
            rec.append(indata.copy())

    events = []
    try:
        mout.send_message([0xB0, CC_ROUTE, 0])
        mout.send_message([0xB0, CC_USB_REAMP, 127])
        mout.send_message([0xC0, args.slots[0] & 0x0F])
        time.sleep(0.6)
        ost = sd.OutputStream(device=spk, samplerate=RATE, channels=2, dtype="float32", callback=out_cb,
                              extra_settings=sd.WasapiSettings(exclusive=True))
        ist = sd.InputStream(device=line, samplerate=RATE, channels=2, dtype="float32", callback=in_cb)
        cur = 0
        with ost, ist:
            time.sleep(1.5)
            for _ in range(args.cycles * 2):
                cur ^= 1
                with lock:
                    t_s = sum(len(r) for r in rec) + int(ist.latency * RATE)
                mout.send_message([0xC0, args.slots[cur] & 0x0F])
                events.append(t_s / RATE)
                time.sleep(args.hold)
    finally:
        mout.send_message([0xC0, orig["slot"] & 0x0F])
        mout.send_message([0xB0, CC_USB_REAMP, 0])
        mout.send_message([0xB0, CC_ROUTE, ROUTE_TO_CC.get(orig["route_mode"], 0)])
        time.sleep(0.2)
        print(f"restored {ping(mout, minp)} (stand-in presets stay in RAM until a power cycle)", flush=True)

    st = np.concatenate(rec).astype(np.float64)
    with wave.open(os.path.join(args.out, "take.wav"), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes((np.clip(st, -1, 1) * 32767).astype(np.int16).tobytes())
    # What is heard: DC and sub-bass offsets of a capture idling at silence are not hiss
    x = sosfiltfilt(butter(4, [100.0, 10_000.0], "bandpass", fs=RATE, output="sos"), st[:, 0])
    rows = [score(x, t, args.hold) for t in events]
    with open(os.path.join(args.out, "gate_report.json"), "w") as f:
        json.dump({"args": vars(args), "start": orig, "switches": rows}, f, indent=2)
    for k, r in enumerate(rows):
        print(f"switch {k + 1}: before {r['before_dbfs']}, settled {r['settled_dbfs']}, loudest 10 ms after "
              f"{r['after_dbfs']} dBFS (burst {r['burst_db']:+.1f} dB)", flush=True)
    bursts = [r["after_dbfs"] for r in rows if r["burst_db"] > 6.0]
    worst = max(bursts) if bursts else float("-inf")
    print(f"loudest burst {worst} dBFS" if bursts else "no burst over 6 dB", flush=True)
    if args.max_dbfs is not None:
        ok = worst <= args.max_dbfs
        print(f"limit {args.max_dbfs} dBFS: {'PASS' if ok else 'FAIL'}")
        sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
