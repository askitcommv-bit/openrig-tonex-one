#!/usr/bin/env python3
"""Does the pedal keep up with a player who doesn't wait for it?

  steps   presets picked every 30 ms: the last one has to be the one that plays;
  edits   a knob turned right after a preset is picked (0..60 ms later, while the old one still fades or its
          NAM loads): the new preset has to have it.

RAM only, on presets already in the pedal; nothing is stored. Close OpenRig first.

    python fw/switch_edit_probe.py [--slots 1 2 3]     (0-based)
"""

import argparse
import itertools
import time

import rtmidi

from click_probe import find_port, ping
from pedal_midi import H, select_slot

FX_STATE, FX_PARAM, EQ = 0x33, 0x30, 5
AT = 9 + 14  # the first block in the state dump: past the header and the chain order


def fx_state(out, inp):
    """(slot, {block: [p0..p3]}) as it plays."""
    while inp.get_message():
        pass
    out.send_message([*H, FX_STATE, 0xF7])
    end = time.time() + 1.0
    while time.time() < end:
        m = inp.get_message()
        if m and m[0][:5] == [*H, 0x73]:
            b = m[0]
            fx = b[AT:AT + 14 * 6]
            return b[5], {k: fx[k * 6 + 2:k * 6 + 6] for k in range(14)}
        time.sleep(0.002)
    raise SystemExit("no FX state from the pedal")



def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--slots", nargs="*", type=int, default=[1, 2, 3])
    a = ap.parse_args()
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(find_port(out))
    inp.open_port(find_port(inp))
    start = ping(out, inp)
    print("pedal", start)
    bad = 0
    try:
        for n in (3, 4, 7, 8, 12):
            for s in itertools.islice(itertools.cycle(a.slots), n):
                select_slot(out, s)
                time.sleep(0.03)
            time.sleep(1.5)
            got = ping(out, inp)["slot"]
            bad += got != s
            print(f"{n:2} steps: plays {got + 1}, picked {s + 1}  {'ok' if got == s else 'WRONG'}")
        for k, ms in enumerate((0, 1, 2, 5, 8, 12, 20, 30, 45, 60)):
            x, y = a.slots[k % len(a.slots)], a.slots[(k + 1) % len(a.slots)]
            select_slot(out, x)
            time.sleep(1.2)
            select_slot(out, y)
            time.sleep(ms / 1000)
            want = [30 + k, 90 - k]
            for p, v in enumerate(want):
                out.send_message([*H, FX_PARAM, EQ, p, v, 0xF7])
            time.sleep(1.2)
            slot, fx = fx_state(out, inp)
            ok = slot == y and fx[EQ][:2] == want
            bad += not ok
            print(f"a knob {ms:2} ms after {x + 1} -> {y + 1}: {fx[EQ][:2]}, sent {want}  {'ok' if ok else 'WRONG'}")
    finally:
        select_slot(out, a.slots[0] if start["slot"] != a.slots[0] else a.slots[-1])
        time.sleep(0.5)
        select_slot(out, start["slot"])
    print("all ok" if not bad else f"{bad} wrong")


if __name__ == "__main__":
    main()
