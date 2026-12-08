#!/usr/bin/env python3
"""Checks CLEAR_SLOT (SysEx 0x4D, firmware v1.3.49, GitHub #26) on the pedal.

  1. firmware v1.3.49 or later, running from RAM (so nothing is written to the pedal);
  2. slot 1 (0) is refused: reply 0x5B 00 01, still filled;
  3. a filled slot that isn't playing is emptied: reply 0x5B <slot> 02 (RAM: until power-off), the
     PING reply's valid mask loses it (the footswitch, Cycle and next / previous walk that mask), and
     PRESETS (0x66) lists it as empty;
  4. selecting the emptied slot does nothing;
  5. clearing the preset that is playing moves to the next filled preset first, then empties it;
  6. "Back to the installed firmware" (0x7F RUN): the pedal restarts with everything as it was.

RAM only. Close OpenRig first.  python fw/build_and_boot.py, then python fw/clear_slot_probe.py
"""

import os
import sys
import time

import rtmidi

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pedal_midi import H, select_slot

NEEDLE = "ToneX One"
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
    end = time.time() + wait
    got = []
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
    mask = m[10] | (m[11] << 7) | (m[12] << 14)
    return {"fw": (m[5], m[6], m[21]), "active": m[8], "mask": mask, "installed": m[22]}


def clear(out, inp, slot):
    drain(inp)
    out.send_message(H + [0x4D, slot, 0xF7])
    got = drain(inp, 0.6)
    acks = sysex(got, 0x5B)
    return (acks[-1][5], acks[-1][6]) if acks else None, got


def filled_in_presets(got):
    """PRESETS 0x66 <active> <count> 16 x (<flags> <len> <name...>): which slots say filled."""
    r = sysex(got, 0x66)
    if not r:
        return None
    m, i, filled = r[-1], 7, 0
    for k in range(m[6]):
        if m[i] & 1:
            filled |= 1 << k
        i += 2 + m[i + 1]
    return filled


def slots(mask):
    return [k + 1 for k in range(16) if (mask >> k) & 1]


def main():
    mo, mi = rtmidi.MidiOut(), rtmidi.MidiIn()
    mi.ignore_types(sysex=False)
    mo.open_port(port(mo))
    mi.open_port(port(mi))
    out, inp = mo, mi

    st = ping(out, inp)
    print(f"fw v{st['fw'][0]}.{st['fw'][1]}.{st['fw'][2]}, installed={st['installed']}, "
          f"active slot {st['active'] + 1}, filled {slots(st['mask'])}")
    check(st["fw"] >= (1, 3, 49), "1. firmware v1.3.49 or later")
    if st["installed"]:
        sys.exit("Running from flash: this probe only runs from RAM (python fw/build_and_boot.py)")
    check(not st["installed"], "1. running from RAM: nothing is written to the pedal")
    start = st
    others = [k for k in range(1, 16) if (st["mask"] >> k) & 1 and k != st["active"]]
    if len(others) < 2:
        sys.exit("Needs two filled presets besides slot 1 and the one playing")

    ack, _ = clear(out, inp, 0)
    check(ack == (0, 1), f"2. slot 1 refused (reply {ack})")
    check(ping(out, inp)["mask"] & 1, "2. slot 1 still filled")

    k = others[-1]
    ack, got = clear(out, inp, k)
    check(ack == (k, 2), f"3. slot {k + 1} emptied until power-off (reply {ack})")
    st = ping(out, inp)
    check(not (st["mask"] >> k) & 1, f"3. valid mask without slot {k + 1}: {slots(st['mask'])}")
    check(st["mask"] == start["mask"] & ~(1 << k), "3. every other slot untouched")
    check(st["active"] == start["active"], "3. the preset playing didn't change")
    f = filled_in_presets(got)
    check(f is not None and not (f >> k) & 1, f"3. PRESETS lists slot {k + 1} as empty")

    select_slot(out, k)
    time.sleep(0.3)
    check(ping(out, inp)["active"] == start["active"], f"4. selecting the empty slot {k + 1} does nothing")

    j = others[0]
    select_slot(out, j)
    time.sleep(0.4)
    check(ping(out, inp)["active"] == j, f"5. playing slot {j + 1}")
    ack, _ = clear(out, inp, j)
    st = ping(out, inp)
    want = next(s for s in [(j + step) % 16 for step in range(1, 16)] if (start["mask"] & ~(1 << k)) >> s & 1)
    check(ack == (j, 2), f"5. slot {j + 1} emptied (reply {ack})")
    check(st["active"] == want, f"5. moved to the next filled preset, slot {want + 1} (now {st['active'] + 1})")
    check(not (st["mask"] >> j) & 1, f"5. slot {j + 1} empty: {slots(st['mask'])}")

    print("6. back to the installed firmware (RUN): everything as it was")
    out.send_message(H + [0x7F, 0x52, 0x55, 0x4E, 0xF7])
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
    st = ping(mo, mi)
    check(st["installed"] == 1, f"6. installed firmware v{st['fw'][0]}.{st['fw'][1]}.{st['fw'][2]} running")
    check(st["mask"] == start["mask"], f"6. every preset back: {slots(st['mask'])}")

    print("\nALL PASSED" if not fails else f"\n{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
