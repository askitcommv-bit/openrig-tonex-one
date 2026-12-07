#!/usr/bin/env python3
"""Finds clicks at ToneX One preset switches, measured at the pedal's USB output.

Plays a test signal into the pedal over USB re-amp (or silence), switches presets with Program
Change while recording the output, and for each switch measures the high-passed peak in the switch
window against the same measure in quiet stretches before and after it. A clean switch scores
around 0 dB; a click stands out by 10 dB or more. Writes the take, a JSON report and a plot of the
raw and high-passed waveform around every switch.

RAM only: Program Change and CC never write flash. Close OpenRig for ToneX One first (it holds the
MIDI port). Restores the original slot, route and USB re-amp afterwards.

    python fw/click_probe.py --slots 0 1 2 --cycles 3 --out <folder>             (silence in)
    python fw/click_probe.py --slots 0 1 --signal sine --out <folder>
    python fw/click_probe.py --slots 0 1 --signal chord --tail --out <folder>     (tails cross the switch)
    python fw/click_probe.py --slots 0 1 2 --burst 15 --out <folder>             (scrolling: 3 PCs 15 ms apart)
    python fw/click_probe.py --slots 0 1 --cc 29:127 --out <folder>              (CCs first, e.g. trails on)
Slots are 0-based. Switches walk every ordered pair of the given slots. --max-click-db makes it a
test: exit status 1 when any switch scores above it.
"""

import argparse
import itertools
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

RATE = 48_000
NEEDLE = "ToneX One"
CC_ROUTE, CC_USB_REAMP = 20, 22
ROUTE_TO_CC = {0: 0, 1: 64, 2: 127}
HP_HZ = 1500.0
WIN = (-0.030, 0.250)          # switch window, s after the Program Change lands
QUIET = ((-0.60, -0.10), (0.45, 0.95))


def find_port(midi):
    for i, name in enumerate(midi.get_ports()):
        if NEEDLE in name:
            return i
    sys.exit(f"No MIDI port containing {NEEDLE!r} (is OpenRig for ToneX One still open?)")


def find_device(kind):
    wasapi = next(i for i, h in enumerate(sd.query_hostapis()) if "WASAPI" in h["name"])
    for i, d in enumerate(sd.query_devices()):
        if d["hostapi"] == wasapi and NEEDLE in d["name"] and d[f"max_{kind}_channels"] >= 2:
            return i
    sys.exit(f"No WASAPI {kind} device containing {NEEDLE!r}")


def ping(out, inp):
    while inp.get_message():
        pass
    out.send_message([0xF0, 0x7D, 0x4E, 0x32, 0x01, 0xF7])
    deadline = time.time() + 1.0
    while time.time() < deadline:
        m = inp.get_message()
        if m and len(m[0]) >= 23 and m[0][:5] == [0xF0, 0x7D, 0x4E, 0x32, 0x41]:
            b = m[0]
            return {"fw": f"{b[5]}.{b[6]}.{b[21]}", "slot": b[8], "route_mode": b[19]}
        time.sleep(0.005)
    sys.exit("ToneX One did not answer the ping")


# Default chain order (Gate .. NAM1, CAB1, CAB2, EQ, Mod1, Mod2, Delay, Reverb), as block ids.
DEF_ORDER = [0, 1, 9, 10, 2, 4, 3, 12, 13, 5, 6, 11, 7, 8]


def write_stand_in(out, slot, volume_cc, amp):
    """Stand-in preset in RAM only (SLOT_SET_STATE 0x35 never touches flash; a power cycle brings
    the saved one back): NAM1 or not, built-in cab, tape delay and hall reverb with long tails."""
    fx = [[0, 0, 0, 0, 0, 0] for _ in range(14)]
    fx[3] = [1 if amp else 0, 0, 64, 64, 127, 0]   # NAM1
    fx[12] = [1, 1, 20, 100, 64, 0]                # CAB1: built-in 4x12
    fx[7] = [1, 0, 90, 60, 60, 72]                 # Delay: tape, ~320 ms, feedback 60, mix 60
    fx[8] = [1, 0, 60, 90, 34, 96]                 # Reverb: hall
    msg = [0xF0, 0x7D, 0x4E, 0x32, 0x35, slot & 0x0F, 64, 64, 64, 64, volume_cc & 0x7F, 1, 0] + DEF_ORDER
    for b in fx:
        msg += [v & 0x7F for v in b]
    out.send_message(msg + [0xF7])
    time.sleep(0.05)


def make_signal(kind, amp):
    """Returns f(frame_index_array) -> mono float32 test signal."""
    if kind == "silence":
        return lambda n: np.zeros(len(n), np.float32)
    freqs = [196.0] if kind == "sine" else [98.0, 146.8, 196.0, 246.9, 293.7]  # G chord
    w = [2 * np.pi * f / RATE for f in freqs]

    def f(n):
        s = sum(np.sin(wi * n) for wi in w) / len(w)
        return (amp * s).astype(np.float32)
    return f


def score(x, events, hp):
    rows = []
    for ev in events:
        i0 = int(ev["t"] * RATE)

        def seg(a, b, sig):
            return sig[max(0, i0 + int(a * RATE)): i0 + int(b * RATE)]
        if i0 + int(QUIET[1][1] * RATE) > len(x) or i0 + int(QUIET[0][0] * RATE) < 0:
            continue
        w = seg(*WIN, hp)
        quiet = max(float(np.max(np.abs(seg(a, b, hp)))) for a, b in QUIET)
        k = int(np.argmax(np.abs(w)))
        dq = max(float(np.max(np.abs(np.diff(seg(a, b, x))))) for a, b in QUIET)
        dw = float(np.max(np.abs(np.diff(seg(*WIN, x)))))
        rows.append({
            "switch": ev["label"],
            "hp_peak_db": round(20 * np.log10(max(float(np.abs(w[k])), 1e-9)), 1),
            "hp_quiet_db": round(20 * np.log10(max(quiet, 1e-9)), 1),
            "click_db": round(20 * np.log10(max(float(np.abs(w[k])), 1e-9) / max(quiet, 1e-9)), 1),
            "at_ms": round((k / RATE + WIN[0]) * 1000, 1),
            "step_ratio": round(dw / max(dq, 1e-9), 2),
        })
    return rows


def plot(x, hp, events, rows, path):
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    n = len(rows)
    fig, axes = plt.subplots(n, 1, figsize=(12, 2.3 * n), squeeze=False)
    for ax, ev, r in zip(axes[:, 0], events, rows):
        i0 = int(ev["t"] * RATE)
        a, b = i0 + int(-0.05 * RATE), i0 + int(0.30 * RATE)
        t = (np.arange(a, b) - i0) / RATE * 1000
        ax.plot(t, x[a:b], lw=0.6, label="output")
        ax.plot(t, hp[a:b] * 4, lw=0.6, label="high-passed x4")
        ax.axvline(0, color="k", lw=0.8, ls="--")
        ax.set_title(f"{r['switch']}   click {r['click_db']} dB at {r['at_ms']} ms", fontsize=9)
        ax.grid(alpha=0.3)
    axes[0, 0].legend(fontsize=8, loc="upper right")
    axes[-1, 0].set_xlabel("ms after Program Change")
    fig.tight_layout()
    fig.savefig(path, dpi=100)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--slots", nargs="+", type=int, default=[0, 1])
    ap.add_argument("--cycles", type=int, default=2)
    ap.add_argument("--hold", type=float, default=1.4, help="seconds on each preset")
    ap.add_argument("--signal", choices=["silence", "sine", "chord"], default="silence")
    ap.add_argument("--amp", type=float, default=0.25)
    ap.add_argument("--tail", action="store_true", help="stop the signal 300 ms before each switch")
    ap.add_argument("--burst", type=float, help="each switch passes through the other slots, this many ms apart")
    ap.add_argument("--cc", nargs="*", default=[], metavar="CC:VAL", help="send these CCs first (RAM only)")
    ap.add_argument("--restore-cc", nargs="*", default=[], metavar="CC:VAL", help="send these CCs at the end")
    ap.add_argument("--stand-in", action="store_true",
                    help="first write delay + reverb stand-in presets into the slots (RAM only): amp on the odd ones")
    ap.add_argument("--max-click-db", type=float, help="fail (exit 1) when a switch scores above this")
    ap.add_argument("--floor-dbfs", type=float, default=-60.0,
                    help="a peak below this (high-passed dBFS) is inaudible: never a fail (default -60)")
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

    if args.stand_in:
        mout.send_message([0xB0, 23, 0])  # each preset's own volume
        for k, sl in enumerate(args.slots):
            write_stand_in(mout, sl, 100, amp=(k % 2 == 1))
        print(f"stand-in presets (RAM only) in slots {[x + 1 for x in args.slots]}", flush=True)

    gen = make_signal(args.signal, args.amp)
    rec, lock, pos, on = [], threading.Lock(), [0], [True]

    def out_cb(outdata, frames, t, status):
        s = gen(np.arange(pos[0], pos[0] + frames)) * (1.0 if on[0] else 0.0)
        outdata[:, 0] = s
        outdata[:, 1] = s
        pos[0] += frames

    def in_cb(indata, frames, t, status):
        with lock:
            rec.append(indata.copy())

    pairs = [p for p in itertools.permutations(args.slots, 2)]
    events = []
    try:
        for cv in args.cc:
            c, v = (int(t) for t in cv.split(":"))
            mout.send_message([0xB0, c & 0x7F, v & 0x7F])
        mout.send_message([0xB0, CC_ROUTE, 0])
        mout.send_message([0xB0, CC_USB_REAMP, 127])
        mout.send_message([0xC0, pairs[0][0] & 0x0F])
        time.sleep(0.6)
        ost = sd.OutputStream(device=spk, samplerate=RATE, channels=2, dtype="float32", callback=out_cb,
                              extra_settings=sd.WasapiSettings(exclusive=True))
        ist = sd.InputStream(device=line, samplerate=RATE, channels=2, dtype="float32", callback=in_cb)
        cur = pairs[0][0]
        with ost, ist:
            time.sleep(1.5)
            for _ in range(args.cycles):
                for src, dst in pairs:
                    if cur != src:  # get onto src first, unmeasured
                        mout.send_message([0xC0, src & 0x0F])
                        time.sleep(args.hold)
                    if args.tail:
                        on[0] = True
                        time.sleep(1.0)
                        on[0] = False
                        time.sleep(0.3)
                    with lock:
                        t_s = sum(len(r) for r in rec) + int(ist.latency * RATE)
                    if args.burst:
                        for mid in [x for x in args.slots if x not in (src, dst)]:
                            mout.send_message([0xC0, mid & 0x0F])
                            time.sleep(args.burst / 1000.0)
                    mout.send_message([0xC0, dst & 0x0F])
                    events.append({"t": t_s / RATE, "label": f"{src + 1:02d}->{dst + 1:02d}"})
                    cur = dst
                    time.sleep(args.hold)
    finally:
        for cv in args.restore_cc:
            c, v = (int(t) for t in cv.split(":"))
            mout.send_message([0xB0, c & 0x7F, v & 0x7F])
        mout.send_message([0xC0, orig["slot"] & 0x0F])
        mout.send_message([0xB0, CC_USB_REAMP, 0])
        mout.send_message([0xB0, CC_ROUTE, ROUTE_TO_CC.get(orig["route_mode"], 0)])
        time.sleep(0.2)
        print(f"restored {ping(mout, minp)}", flush=True)

    st = np.concatenate(rec).astype(np.float64)
    x = st[:, 0]
    hp = sosfiltfilt(butter(4, HP_HZ, "highpass", fs=RATE, output="sos"), x)
    with wave.open(os.path.join(args.out, "take.wav"), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes((np.clip(st, -1, 1) * 32767).astype(np.int16).tobytes())
    rows = score(x, events, hp)
    plot(x, hp, events, rows, os.path.join(args.out, "switches.png"))
    rep = {"args": vars(args), "start": orig, "events": events, "switches": rows}
    with open(os.path.join(args.out, "report.json"), "w") as f:
        json.dump(rep, f, indent=2)
    for r in rows:
        print(f"{r['switch']}  click {r['click_db']:6.1f} dB at {r['at_ms']:6.1f} ms  "
              f"(peak {r['hp_peak_db']} / quiet {r['hp_quiet_db']} dBFS, step x{r['step_ratio']})")
    if args.max_click_db is not None:
        # A switch into a noisier preset in silence scores high against a near-silent floor
        # (e.g. -76 over -91 dBFS): the score only counts when the peak can be heard.
        audible = [r["click_db"] for r in rows if r["hp_peak_db"] >= args.floor_dbfs]
        worst = max(audible) if audible else float("-inf")
        ok = worst <= args.max_click_db
        print(f"worst {worst} dB (peaks over {args.floor_dbfs} dBFS), limit {args.max_click_db} dB: "
              f"{'PASS' if ok else 'FAIL'}")
        sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
