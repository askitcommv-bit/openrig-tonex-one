#!/usr/bin/env python3
"""Checks on the pedal that a mapped controller sets each setting besides the four knobs, and nothing else (#158).

For every setting in fw/type_table.h (TT_EXTRA) and the Output Level of every effect block: puts the type in a
block of slot 16 (RAM only), maps a CC to the setting, sends values and reads the live preset back; an editor has to hear of each. Then one CC on
four settings of a reverb at once, and a setting the type doesn't have.

Restart the pedal afterwards. Close OpenRig first.

    python fw/mapped_settings_probe.py
"""

import time

import rtmidi

from click_probe import find_port, ping
from exp_sweep_probe import ACT_FX_EXTRA, ACT_FX_PARAM, CC, DELAY, DRIVE, EQ, MAP, NAM1, REVERB, SLOT, stand_in, table_rows
from pedal_midi import H, select_slot

FX_STATE, STATE_REPLY, V16, V16_REPLY = 0x33, 0x73, 0x6B, 0x53
OUT_VOL, EXT_P, OUTPUT_LEVEL = 2, 3, 4


class Pedal:
    def __init__(self):
        self.out, self.inp = rtmidi.MidiOut(), rtmidi.MidiIn()
        self.inp.ignore_types(sysex=False)
        self.out.open_port(find_port(self.out))
        self.inp.open_port(find_port(self.inp))
        self.start = ping(self.out, self.inp)

    def messages(self, seconds):
        end, got = time.time() + seconds, []
        while time.time() < end:
            m = self.inp.get_message()
            if m:
                got.append(m[0])
            else:
                time.sleep(0.002)
        return got

    def ask(self, msg, head):
        """The answer to `msg` that starts with `head`."""
        for _ in range(5):
            self.messages(0.01)
            self.out.send_message([*H, *msg, 0xF7])
            for m in self.messages(0.25):
                if m[4:4 + len(head)] == head:
                    return m
        raise SystemExit(f"no answer to {msg}")

    def live(self, block):
        """(the block's own four, every block's Output Level, the state dump)"""
        own = self.ask([V16, EXT_P, 0, 0x7F, block], [V16_REPLY, EXT_P, 0x7F, block])[8:12]
        vol = self.ask([V16, OUT_VOL, 0, 0x7F], [V16_REPLY, OUT_VOL, 0x7F])[7:21]
        return list(own), list(vol), self.ask([FX_STATE], [STATE_REPLY])

    def map(self, *entries):
        self.out.send_message([*H, MAP, 0, 0xF7])
        time.sleep(0.03)
        for action, arg0, arg1 in entries:
            self.out.send_message([*H, MAP, 1, 2, 127, CC, action, arg0, arg1, 0xF7])
            time.sleep(0.03)

    def play(self, block, model, p=(64, 64, 64, 64)):
        select_slot(self.out, 0)
        time.sleep(0.05)
        stand_in(self.out, block, model, p)
        select_slot(self.out, SLOT)
        time.sleep(0.25)

    def cc(self, value):
        """Sends it; what the pedal says about it."""
        self.messages(0.01)
        self.out.send_message([0xB0, CC, value])
        return self.messages(0.12)


def wanted(cc, choices):
    return max(cc, choices) if choices < 2 else cc * choices // 128


def main():
    p, bad = Pedal(), []
    print("pedal", p.start)
    level = [(m, OUTPUT_LEVEL, 1, name, "Output Level", b) for b, m, name in (
        (DRIVE, 0, "drive"), (NAM1, 1, "amp"), (DELAY, 0, "delay"), (REVERB, 0, "reverb"), (EQ, 0, "eq"), (EQ, 5, "eq.graphic10"))]
    rows = level + [(*r, DRIVE) for r in table_rows()]
    try:
        for model, idx, choices, name, label, block in rows:
            p.map((ACT_FX_EXTRA, block, idx))
            p.play(block, model)
            told = changes = 0
            for cc in (127, 0, 77):
                own0, vol0, state0 = p.live(block)
                said = p.cc(cc)
                own, vol, state = p.live(block)
                want = wanted(cc, choices)
                changes += (own, vol) != (own0, vol0) or state != state0
                other = [(i, a, b) for i, (a, b) in enumerate(zip(state0, state)) if a != b]
                eq_level = idx == OUTPUT_LEVEL and name == "eq.graphic10"
                if idx < OUTPUT_LEVEL:
                    ok = own[idx] == want and own[:idx] + own[idx + 1:] == own0[:idx] + own0[idx + 1:] and vol == vol0
                    told += any(m[4:8] == [V16_REPLY, EXT_P, 0x7F, block] and m[8 + idx] == want for m in said)
                elif idx == OUTPUT_LEVEL and not eq_level:
                    ok = vol[block] == want and [v for i, v in enumerate(vol) if i != block] == [v for i, v in enumerate(vol0) if i != block]
                    told += any(m[4:7] == [V16_REPLY, OUT_VOL, 0x7F] and m[7 + block] == want for m in said)
                else:  # in the state dump; a multi-band EQ's twice: the preset's and the block's
                    ok = own == own0 and vol == vol0 and all((b & 0x7F) == want or idx == 9 for _, _, b in other) and len(other) <= (2 if eq_level else 1)
                    told += any(m[4:5] == [STATE_REPLY] for m in said)
                    ok = ok and (bool(other) or cc != 127 or idx == 6)
                if not ok:
                    bad.append(f"{name} {label} at {cc}: want {want}, own {own}, level {vol[block]}, state {other[:6]}")
            if told < changes:
                bad.append(f"{name} {label}: the app was told of {told} of {changes} changes")
            print(f"{name:24s} {label:16s}", "ok" if not bad or not bad[-1].startswith(f"{name} {label}") else "<-- " + bad[-1], flush=True)

        p.map((ACT_FX_EXTRA, REVERB, 4), (ACT_FX_EXTRA, REVERB, 5), (ACT_FX_PARAM, REVERB, 2), (ACT_FX_PARAM, REVERB, 0))
        p.play(REVERB, 0)
        _, _, before = p.live(REVERB)
        p.cc(33)
        _, vol, after = p.live(REVERB)
        moved = sum(1 for a, b in zip(before, after) if a != b and b == 33)
        print("one CC on four settings of a reverb: Output Level", vol[REVERB], "and", moved, "in the state")
        if vol[REVERB] != 33 or moved != 3:
            bad.append("four settings of one block")

        p.map((ACT_FX_EXTRA, DRIVE, 0), (ACT_FX_EXTRA, DRIVE, 7))
        p.play(DRIVE, 0)
        before = p.live(DRIVE)
        p.cc(99)
        if p.live(DRIVE) != before:
            bad.append("an Overdrive took a setting it doesn't have")
    finally:
        p.out.send_message([*H, MAP, 0, 0xF7])
        select_slot(p.out, p.start["slot"])
    print("all right" if not bad else "WRONG:\n  " + "\n  ".join(bad))


if __name__ == "__main__":
    main()
