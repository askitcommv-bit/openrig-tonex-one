#!/usr/bin/env python3
"""Measures what each block costs in DSP CPU on the pedal, for the app's offline CPU estimate.

For every effect type and sub-model, every built-in amp, the NAM capture and the cabs, a stand-in
preset holds that one block (everything else off) and the pedal's CPU reading is averaged over many
pings; the block's cost is that minus the empty chain. Writes a JSON table:

    python fw/cpu_cost_probe.py --out <file.json> [--slot 15] [--pings 24]

RAM only (SLOT_SET_STATE on a slot in RAM, Program Change). Close OpenRig first. The NAM capture
cost needs a capture in the stand-in slot's NAM 1 (the slot's own capture stays referenced).
"""

import argparse
import json
import os
import statistics
import sys
import time

import rtmidi

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pedal_midi import select_slot, set_param
from click_probe import DEF_ORDER, find_port, ping

FX_GATE, FX_COMP, FX_DRIVE, FX_NAM1, FX_NAM2, FX_EQ, FX_MOD, FX_DELAY = 0, 1, 2, 3, 4, 5, 6, 7
FX_REVERB, FX_PITCH, FX_FILTER, FX_MOD2, FX_CAB1, FX_CAB2 = 8, 9, 10, 11, 12, 13
NATIVE = {  # category -> its own slot (no override needed)
    1: FX_GATE, 2: FX_COMP, 3: FX_DRIVE, 4: FX_EQ, 5: FX_FILTER, 6: FX_MOD, 7: FX_MOD2, 8: FX_PITCH,
    9: FX_DELAY, 10: FX_REVERB,
}
TWIN_ECHO = 11  # the Delay's ninth type, by a number of its own (FX_MODEL_TWIN_ECHO, fx.h): last in the Delay's list
OVERRIDE = [11, 12, 13, 14, 15]  # Acoustic, Freeze, Boost / Fuzz, Feedbacker, Ext (DynEQ + v1.6): in the Drive slot


def stand_in(out, slot, blocks):
    fx = [[0, 0, 64, 64, 64, 64] for _ in range(14)]
    for blk, model in blocks:
        fx[blk] = [1, model, 64, 64, 64, 64]
    msg = [0xF0, 0x7D, 0x4E, 0x32, 0x35, slot & 0x0F, 64, 64, 64, 64, 100, 1, 0] + DEF_ORDER
    for b in fx:
        msg += [v & 0x7F for v in b]
    out.send_message(msg + [0xF7])
    time.sleep(0.05)
    select_slot(out, slot & 0x0F)


def measure(out, inp, n):
    time.sleep(0.7)  # the preset switch and any background setup settle
    vals = []
    for _ in range(n):
        vals.append(ping(out, inp)["cpu"])
        time.sleep(0.02)
    return statistics.mean(vals), statistics.pstdev(vals)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--slot", type=int, default=15)
    ap.add_argument("--pings", type=int, default=24)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    st = ping(out, inp)
    res = {"firmware": st["fw"], "unit": "percent of the 1 ms block", "fx": {}, "amp_builtin": {}}
    try:
        stand_in(out, args.slot, [])
        base, base_sd = measure(out, inp, args.pings)
        res["base"] = round(base, 2)
        res["base_sd"] = round(base_sd, 2)

        def cost(blocks):
            stand_in(out, args.slot, blocks)
            m, _ = measure(out, inp, args.pings)
            return round(max(0.0, m - base), 2)

        for cat, blk in NATIVE.items():
            models = list(range(8)) + ([TWIN_ECHO] if blk == FX_DELAY else [])
            res["fx"][str(cat)] = [cost([(blk, m)]) for m in models]
            print(f"cat {cat}: {res['fx'][str(cat)]}", flush=True)
        for cat in OVERRIDE:
            res["fx"][str(cat)] = [cost([(FX_DRIVE, (cat << 3) | sub)]) for sub in range(8)]
            print(f"cat {cat}: {res['fx'][str(cat)]}", flush=True)
        for m in range(1, 17):
            res["amp_builtin"][str(m)] = cost([(FX_NAM1, m)])
        print(f"amps: {res['amp_builtin']}", flush=True)
        res["nam_capture"] = cost([(FX_NAM1, 0)])
        res["nam_capture_both"] = cost([(FX_NAM1, 0), (FX_NAM2, 0)])
        res["cab_builtin"] = cost([(FX_CAB1, 1)])
        res["cab_both"] = cost([(FX_CAB1, 1), (FX_CAB2, 2)])
        print(f"nam {res['nam_capture']} / both {res['nam_capture_both']}, cab {res['cab_builtin']} / both {res['cab_both']}")
    finally:
        select_slot(out, st["slot"] & 0x0F)
        time.sleep(0.2)
    with open(args.out, "w") as f:
        json.dump(res, f, indent=1)
    print(json.dumps({k: v for k, v in res.items() if k not in ("fx", "amp_builtin")}, indent=1))


if __name__ == "__main__":
    main()
