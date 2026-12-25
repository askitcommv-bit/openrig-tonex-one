#!/usr/bin/env python3
"""Sweeps every knob the way an expression pedal does, and looks for clicks at the pedal's USB output (#170).

A MIDI mapping (in the pedal's RAM) puts a CC on the knob. The probe plays a steady note over USB re-amp and
sends the CC as a pedal would: `fine` = every value, 0.7 s from heel to toe; `coarse` = steps of 5 every 25 ms.
Per knob:
    fine, coarse   the treble peak (over 5 kHz) while sweeping, in dB above the loudest treble peak with the
                   knob held still at five places (0 = a sweep adds nothing);
    level          that peak in dB against the note itself: under about -60 dB no one hears it;
    late           samples the DAC had to do without;
    slips          the computer let its audio stream slip (usb_tone.py), which says nothing about the knob: that
                   sweep is done again, up to four times. A row that still has one is marked with a ?.

Then the settings besides the four knobs (v1.4.15, #158): each one of every type in fw/type_table.h, and the
Output Level of a few blocks. `--extras` does only those.

Slot 16 gets a stand-in preset (RAM only) and the MIDI map one entry: restart the pedal afterwards.
Close OpenRig first.

    python fw/exp_sweep_probe.py --out <folder> [--only "Wah" "Delay"]
"""

import argparse
import json
import os
import re
import time

import numpy as np
import rtmidi
from scipy.signal import butter, sosfiltfilt

from click_probe import CC_ROUTE, CC_USB_REAMP, DEF_ORDER, RATE, ROUTE_TO_CC, find_port, ping
from pedal_midi import H, select_slot, set_param
from switch_gap_probe import MICS, P_TRAILS, P_VOL_FOLLOWS_KNOB, SLOT_SET_STATE, SPLIT_OFF, underruns
from usb_tone import UsbTone, sines

SLOT, CC, NOTE = 15, 100, 220.0
MAP, ACT_FX_PARAM, ACT_PARAM, ACT_SPLIT_BLEND, ACT_FX_EXTRA = 0x36, 6, 7, 12, 28
EX_OUTPUT_LEVEL = 4
COMP, DRIVE, NAM1, NAM2, EQ, MOD, DELAY, REVERB, PITCH, FILTER, MOD2, CAB1 = 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12
P_VOLUME, P_GAIN = 18, 14
STILL = (0, 32, 64, 96, 127)

# name: (block, model, p0..p3, {knob: its name})
FX = {
    "Compressor": (COMP, 1, (60, 60, 60, 64), {0: "p0", 1: "p1", 2: "p2", 3: "p3"}),
    "Drive": (DRIVE, 0, (40, 64, 64, 127), {0: "Drive", 1: "Tone", 2: "Level", 3: "Mix"}),
    "Amp (built-in clean)": (NAM1, 1, (40, 64, 64, 64), {0: "Gain", 1: "p1", 2: "p2", 3: "Level"}),
    "NAM": (NAM1, 0, (64, 64, 127, 64), {0: "Input", 1: "Output", 2: "Mix", 3: "Align delay"}),
    "EQ": (EQ, 0, (64, 64, 64, 64), {0: "Bass", 1: "Mid", 2: "Treble", 3: "Level"}),
    "Chorus": (MOD, 0, (40, 60, 64, 64), {0: "Rate", 1: "Depth", 2: "Mix", 3: "p3"}),
    "Phaser": (MOD2, 0, (40, 60, 64, 64), {0: "Rate", 1: "Depth", 2: "Mix", 3: "p3"}),
    "Delay": (DELAY, 0, (60, 60, 60, 64), {0: "Time", 1: "Feedback", 2: "Mix", 3: "p3"}),
    "Tape delay": (DELAY, 1, (60, 60, 60, 64), {0: "Time", 1: "Feedback", 2: "Mix", 3: "p3"}),
    "Twin Echo": (DELAY, 11, (60, 60, 60, 64), {0: "Time", 1: "Feedback", 2: "Mix", 3: "Mod Depth"}),
    "Reverb": (REVERB, 0, (70, 60, 60, 64), {0: "Decay", 1: "p1", 2: "Mix", 3: "p3"}),
    "Plate": (REVERB, 5, (70, 60, 60, 64), {0: "Decay", 1: "p1", 2: "Mix", 3: "p3"}),
    "Flanger": (MOD, 2, (20, 60, 64, 64), {0: "Rate", 1: "Depth", 2: "Mix", 3: "p3"}),
    "Tremolo": (MOD2, 3, (40, 60, 64, 64), {0: "Rate", 1: "Depth", 2: "Mix", 3: "p3"}),
    "Rotary": (MOD2, 5, (40, 60, 64, 64), {0: "Rate", 1: "Depth", 2: "Mix", 3: "p3"}),
    "Cab": (CAB1, 1, (36, 98, 64, 0), {0: "Low cut", 1: "High cut", 2: "Level", 3: "Align delay"}),
    # types picked for a slot of another kind: category << 3 | type
    **{name: (DRIVE, cat << 3 | sub, (64, 64, 64, 64), {0: "p0", 1: "p1", 2: "p2", 3: "p3"}) for name, cat, sub in (
        ("Acoustic", 11, 0), ("Boost", 13, 0), ("Bitcrusher", 13, 3), ("Tape", 13, 4), ("Sag", 13, 5), ("Slicer", 7, 6),
        ("Dynamic EQ", 15, 0), ("Galactic", 15, 1), ("Lo-fi delay", 15, 3), ("Resonator", 15, 5))},
    **{f"Filter {m}": (FILTER, m, (64, 64, 64, 127), {0: "p0", 1: "p1", 2: "p2", 3: "p3"}) for m in range(5)},
    **{f"Pitch {m}": (PITCH, m, (64, 64, 100, 100), {0: "p0", 1: "p1", 2: "p2", 3: "p3"}) for m in range(8)},
}


def table_rows():
    """The settings besides the knobs in fw/type_table.h: (the type's model byte, setting, range, type, name)"""
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "type_table.h"), encoding="utf-8") as f:
        table = f.read().split("TT_EXTRA[", 1)[1]
    for typ, idx, rng, name, label in re.findall(r"\{\s*(\d+)u,\s*(\d+)u,\s*(\d+)u \}, /\* (\S+): (.+?) \*/", table):
        yield int(typ), int(idx), int(rng), name, label


def extras():
    """(the type's model byte, setting, type, name), a setting that several types of a category have once"""
    seen = set()
    for typ, idx, _, name, label in table_rows():
        if (typ >> 3, label) not in seen:
            seen.add((typ >> 3, label))
            yield typ, idx, name, label


def stand_in(out, block=None, model=0, p=(), split=False):
    """A preset with only `block` in it."""
    fx = [[0, 0, 64, 64, 64, 64] for _ in range(14)]
    if block is not None:
        fx[block] = [1, model, *p]
    msg = [*H, SLOT_SET_STATE, SLOT, 64, 64, 64, 64, 70, 1, 0, *DEF_ORDER]
    for f in fx:
        msg += f
    msg += [0] * 14 + ([1] + SPLIT_OFF[1:] if split else SPLIT_OFF) + MICS + MICS
    out.send_message(msg + [0xF7])
    time.sleep(0.15)


def map_cc(out, action, arg0, arg1):
    out.send_message([*H, MAP, 0, 0xF7])
    time.sleep(0.03)
    out.send_message([*H, MAP, 1, 2, 127, CC, action, arg0, arg1, 0xF7])
    time.sleep(0.03)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--amp", type=float, default=0.2)
    ap.add_argument("--only", nargs="*")
    ap.add_argument("--extras", action="store_true")
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)

    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    start = ping(out, inp)
    print("pedal", start, flush=True)

    targets = [("Volume", "Volume", None, (ACT_PARAM, P_VOLUME, 0)), ("Gain", "Gain", None, (ACT_PARAM, P_GAIN, 0)),
               ("Split", "Blend", "split", (ACT_SPLIT_BLEND, 0, 0))]
    for name, (block, model, p, knobs) in FX.items():
        for k, label in knobs.items():
            targets.append((name, label, (block, model, p), (ACT_FX_PARAM, block, k)))

    extra = [(name, label, (DRIVE, model, (64, 64, 64, 64)), (ACT_FX_EXTRA, DRIVE, idx)) for model, idx, name, label in extras()]
    levels = [(name, "Output Level", FX[name][:3], (ACT_FX_EXTRA, FX[name][0], EX_OUTPUT_LEVEL))
              for name in ("NAM", "Delay", "Reverb", "Filter 0", "Pitch 0", "EQ")]
    levels.append(("EQ 10 bands", "Output Level", (EQ, 5, (64, 64, 64, 64)), (ACT_FX_EXTRA, EQ, EX_OUTPUT_LEVEL)))
    targets = levels + extra if a.extras else targets + levels + extra

    hp = butter(6, 5000, "highpass", fs=RATE, output="sos")
    send = lambda v: out.send_message([0xB0, CC, int(v)])
    fine = [(v, 0.0055) for v in (*range(0, 128), *range(127, -1, -1))]
    coarse = [(v, 0.025) for v in (*range(0, 128, 5), 127, *range(125, -1, -5))]
    rows = []
    try:
        set_param(out, CC_ROUTE, 0)
        set_param(out, CC_USB_REAMP, 127)
        set_param(out, P_VOL_FOLLOWS_KNOB, 0)
        set_param(out, P_TRAILS, 127)
        with UsbTone(sines(a.amp, (NOTE,))) as tone:
            time.sleep(1.0)
            slips = [0, False]  # this knob's takes done again; one that slipped every time

            def take(moves):
                """What came out while `moves` [(value, wait)] were sent from the first one on, plus half a second."""
                for tries in range(5):
                    send(moves[0][0])
                    time.sleep(0.45)
                    tone.clear()
                    for v, wait in moves:
                        send(v)
                        end = time.perf_counter() + wait
                        while time.perf_counter() < end:
                            time.sleep(0.0005)
                    time.sleep(0.5)
                    slipped = tone.slips
                    if not slipped:
                        break
                    slips[0] += 1
                slips[1] |= slipped > 0
                return tone.sound()[:, 0]

            def treble(x):
                return float(np.max(np.abs(sosfiltfilt(hp, x)[480:-480])))

            for name, label, what, (action, a0, a1) in targets:
                if a.only and name not in a.only:
                    continue
                select_slot(out, 0)
                time.sleep(0.1)
                stand_in(out, *(what if isinstance(what, tuple) else ()), split=what == "split")
                map_cc(out, action, a0, a1)
                select_slot(out, SLOT)
                time.sleep(0.5)
                still, note = 0.0, 0.0
                slips[:] = [0, False]
                for v in STILL:
                    x = take([(v, 0.0)])
                    still, note = max(still, treble(x)), max(note, float(np.max(np.abs(x))))
                late = underruns(out, inp)
                row = {"fx": name, "knob": label}
                for kind, moves in (("fine", fine), ("coarse", coarse)):
                    x = take(moves)
                    t = treble(x)
                    note = max(note, float(np.max(np.abs(x))))
                    row[kind] = round(20 * np.log10(max(t, 1e-7) / max(still, 1e-7)), 1)
                    row[f"{kind}_level"] = round(20 * np.log10(max(t, 1e-7) / max(note, 1e-7)), 1)
                    np.save(os.path.join(a.out, f"{name}_{label}_{kind}.npy".replace(" ", "_").replace("/", "-")), x.astype(np.float32))
                row["late"] = underruns(out, inp) - late
                row["slips"], row["slipped"] = slips
                rows.append(row)
                loud = " <--" if max(row["fine_level"], row["coarse_level"]) > -60 and max(row["fine"], row["coarse"]) > 6 else ""
                print(f"{name:22s} {label:12s} fine {row['fine']:6.1f} ({row['fine_level']:6.1f})   coarse {row['coarse']:6.1f}"
                      f" ({row['coarse_level']:6.1f})   late {row['late']}"
                      f"{'   slips ' + str(slips[0]) if slips[0] else ''}{' ?' if slips[1] else ''}{loud}", flush=True)
    finally:
        out.send_message([*H, MAP, 0, 0xF7])
        select_slot(out, start["slot"])
        set_param(out, CC_USB_REAMP, 0)
        set_param(out, CC_ROUTE, ROUTE_TO_CC.get(start["route_mode"], 0))
        time.sleep(0.2)
        with open(os.path.join(a.out, "report.json"), "w") as f:
            json.dump({"pedal": start, "rows": rows}, f, indent=1)


if __name__ == "__main__":
    main()
