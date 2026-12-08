#!/usr/bin/env python3
"""Checks the SysEx-only MIDI of FW v1.3.46+ on the pedal (fw/param_sysex.h, fw/midi_map.h).

  1. firmware v1.3.46 or later;
  2. nothing is built in: CC 19 / CC 14 / Program Change on channel 1 change nothing unmapped;
  3. SysEx 0x26 SET_PARAM sets bypass and gain, 0x27 SELECT_SLOT picks a preset;
  4. a Program Change mapped on any channel picks its preset from channel 4, and the pedal reports
     the switch as SysEx 0x5E;
  5. one control, two functions: CC 20 on channel 1 runs both its channel-1 mapping (trails, reported
     as SysEx 0x5D 29) and its any-channel mapping (preset colour); on channel 6 only the any-channel one;
  6. a real Note Off releases an "on/off by value" mapping (trails off);
  7. tap or hold on one button: CC 81 tap = trails, hold = tuner. A quick press and release flips trails
     on the release; a press held 0.6 s turns the tuner on while still held (timed), and its release
     doesn't tap; the map keeps the tap / hold bits;
  8. the pedal never sends a CC or Program Change to the computer;
  9. (v1.3.47+) MMC transport commands from the computer run the map like a Program Change: MMC Play
     mapped to trails flips it on the press, for device id 7F and 15, while a Program Change 2 mapping
     (tuner) stays quiet; unmapped Stop, Locate (has data) and an MMC response do nothing.

RAM only: the pedal's map, preset, bypass, gain, colour and trails are read first and put back.
Close OpenRig first.  python fw/midi_sysex_probe.py
"""

import os
import sys
import time

import rtmidi

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pedal_midi import H, REPORT_PARAM, REPORT_SLOT, select_slot, set_param

NEEDLE = "ToneX One"
GAIN, BYPASS, ROUTE, COLOR, TRAILS, TUNER = 14, 19, 20, 21, 29, 30
SELECT_SLOT_ACT, TOGGLE_TUNER_ACT, TOGGLE_TRAILS_ACT, SET_KNOB_ACT = 1, 3, 4, 7
MMC = 4  # map entry type (midi_map.h MM_TYPE_MMC, v1.3.47)
TAP, HOLD = 0x02, 0x04  # arg1 bits 1..2 (midi_map.h MM_ARG1_PRESS_*)
ANY = 127

fails = []
seen = []  # every message from the pedal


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
            seen.append(m[0])
            continue
        if time.time() >= end:
            return got
        time.sleep(0.003)


def reply(inp, cmd, timeout=1.0, sub=None):
    end = time.time() + timeout
    while time.time() < end:
        m = inp.get_message()
        if not m:
            time.sleep(0.003)
            continue
        seen.append(m[0])
        b = m[0]
        if b[:5] == H + [cmd] and (sub is None or (len(b) > 5 and b[5] == sub)):
            return b
    return None


def ping(out, inp):
    drain(inp)
    out.send_message(H + [0x01, 0xF7])
    b = reply(inp, 0x41)
    if not b or len(b) < 23:
        sys.exit("no ping reply")
    mask = b[10] | (b[11] << 7) | ((b[12] & 3) << 14)
    return {"ver": (b[5], b[6], b[21]), "slot": b[8], "mask": mask, "gain": b[13], "bypass": b[18], "color": b[20]}


def map_cmd(out, inp, sub, *args):
    drain(inp)
    out.send_message(H + [0x36, sub, *args, 0xF7])
    return reply(inp, 0x76, sub=sub)


def read_map(out, inp):
    entries = []
    for i in range(64):
        b = map_cmd(out, inp, 5, i)
        if not b or len(b) < 18:
            break
        entries.append(b[8:17])  # type ch num action arg0 arg1 flags on off
    return entries


def restore_map(out, inp, entries):
    map_cmd(out, inp, 0)
    for e in entries:
        map_cmd(out, inp, 1, *e[:6])
        if e[6] & 1:
            map_cmd(out, inp, 4, e[0], e[1], e[2], 1, e[7], e[8])


def reports(msgs, cmd):
    return [m for m in msgs if m[:5] == H + [cmd]]


def main():
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    out.open_port(port(out))
    inp.open_port(port(inp))

    st = ping(out, inp)
    check(st["ver"] >= (1, 3, 46), f"firmware v1.3.46 or later (got {st['ver']})")
    saved_map = read_map(out, inp)
    print(f"  pedal map: {len(saved_map)} entries saved for restore")
    others = [s for s in range(16) if st["mask"] >> s & 1 and s != st["slot"]]
    if len(others) < 2:
        sys.exit("needs at least three presets on the pedal")
    a, b = others[0], others[1]
    trails_was = None
    try:
        # 2. nothing built in
        map_cmd(out, inp, 0)
        out.send_message([0xB0, BYPASS, 127])
        out.send_message([0xB0, GAIN, (st["gain"] + 40) % 128])
        out.send_message([0xC0, a])
        drain(inp, 0.3)
        now = ping(out, inp)
        check(now["bypass"] == st["bypass"], "unmapped CC 19 doesn't bypass")
        check(now["gain"] == st["gain"], "unmapped CC 14 doesn't set the gain")
        check(now["slot"] == st["slot"], f"unmapped Program Change {a} doesn't pick a preset")

        # 3. SysEx from the app
        set_param(out, BYPASS, 127)
        time.sleep(0.05)
        check(ping(out, inp)["bypass"] == 1, "SysEx SET_PARAM 19 = 127 bypasses")
        set_param(out, BYPASS, 0)
        g = (st["gain"] + 23) % 128
        set_param(out, GAIN, g)
        time.sleep(0.05)
        now = ping(out, inp)
        check(now["bypass"] == 0 and now["gain"] == g, f"SET_PARAM bypass 0, gain {g}")
        set_param(out, GAIN, st["gain"])
        select_slot(out, a)
        time.sleep(0.4)
        check(ping(out, inp)["slot"] == a, f"SysEx SELECT_SLOT picks preset {a + 1}")

        # 4. mapped Program Change, any channel, reported as 0x5E
        map_cmd(out, inp, 1, 3, ANY, 9, SELECT_SLOT_ACT, b, 0)
        drain(inp)
        out.send_message([0xC3, 9])
        got = drain(inp, 0.5)
        check(ping(out, inp)["slot"] == b, f"PC 9 on channel 4, mapped on any channel, picks preset {b + 1}")
        slot_rep = reports(got, REPORT_SLOT)
        check(bool(slot_rep) and slot_rep[-1][5] == b, f"the pedal reports it as SysEx 0x5E {b} (got {slot_rep})")

        # 5. two functions on one control
        map_cmd(out, inp, 1, 2, 0, ROUTE, TOGGLE_TRAILS_ACT, 0, 0)
        ack = map_cmd(out, inp, 1, 2, ANY, ROUTE, SET_KNOB_ACT, COLOR, 0)
        check(ack is not None and ack[6] == 3, f"CC 20 holds two entries on the pedal (map count {ack[6] if ack else None}, want 3)")
        drain(inp)
        out.send_message([0xB0, ROUTE, 127])
        got = drain(inp, 0.3)
        tr = [m for m in reports(got, REPORT_PARAM) if m[5] == TRAILS]
        check(len(tr) == 1, f"CC 20 ch 1 runs the trails mapping, reported as SysEx 0x5D 29 (got {tr})")
        if tr:
            trails_was = 0 if tr[0][6] >= 64 else 127
        check(ping(out, inp)["color"] == 7, "and the any-channel mapping too: colour 127 & 7 = 7")
        drain(inp)
        out.send_message([0xB5, ROUTE, 66])
        got = drain(inp, 0.3)
        check(not [m for m in reports(got, REPORT_PARAM) if m[5] == TRAILS], "on channel 6 the channel-1 trails mapping stays quiet")
        check(ping(out, inp)["color"] == 2, "while the any-channel colour mapping runs (66 & 7 = 2)")

        # 6. Note Off releases a by-value mapping
        map_cmd(out, inp, 0)
        map_cmd(out, inp, 1, 1, 0, 60, TOGGLE_TRAILS_ACT, 0, 1)
        out.send_message([0x80, 60, 64])
        drain(inp, 0.15)
        drain(inp)
        out.send_message([0x90, 60, 100])
        on = [m for m in reports(drain(inp, 0.25), REPORT_PARAM) if m[5] == TRAILS]
        out.send_message([0x80, 60, 64])
        off = [m for m in reports(drain(inp, 0.25), REPORT_PARAM) if m[5] == TRAILS]
        check(len(on) == 1 and on[0][6] == 127, f"Note On (by value) turns trails on (got {on})")
        check(len(off) == 1 and off[0][6] == 0, f"a real Note Off turns it off again (got {off})")

        # 7. tap or hold on one button
        map_cmd(out, inp, 0)
        map_cmd(out, inp, 1, 2, 0, 81, TOGGLE_TRAILS_ACT, 0, TAP)
        map_cmd(out, inp, 1, 2, 0, 81, TOGGLE_TUNER_ACT, 0, HOLD)
        entries = read_map(out, inp)
        check([e[5] for e in entries] == [TAP, HOLD],
              f"the pedal keeps the tap / hold bits (arg1 {[e[5] for e in entries]})")
        drain(inp)
        out.send_message([0xB0, 81, 127])
        pressed = drain(inp, 0.12)
        out.send_message([0xB0, 81, 0])
        released = drain(inp, 0.9)
        tr_p = [m for m in reports(pressed, REPORT_PARAM) if m[5] in (TRAILS, TUNER)]
        tr_r = [m for m in reports(released, REPORT_PARAM) if m[5] == TRAILS]
        tu_r = [m for m in reports(released, REPORT_PARAM) if m[5] == TUNER]
        check(not tr_p, f"a tap / hold button does nothing on the press (got {tr_p})")
        check(len(tr_r) == 1 and not tu_r, f"released within 0.6 s: trails flip on the release, no tuner (trails {tr_r}, tuner {tu_r})")
        if tr_r and trails_was is None:
            trails_was = 0 if tr_r[0][6] >= 64 else 127
        drain(inp)
        t0 = time.time()
        out.send_message([0xB0, 81, 127])
        tuner_at = None
        while time.time() - t0 < 1.2 and tuner_at is None:
            for m in drain(inp, 0.005):
                if m[:5] == H + [REPORT_PARAM] and m[5] == TUNER:
                    tuner_at = (time.time() - t0, m[6])
        check(tuner_at is not None and tuner_at[1] == 127 and 0.55 <= tuner_at[0] <= 0.8,
              f"held: the tuner comes on at about 0.6 s, while still held (got {tuner_at})")
        out.send_message([0xB0, 81, 0])
        after = drain(inp, 0.4)
        check(not [m for m in reports(after, REPORT_PARAM) if m[5] == TRAILS], "letting go after the hold doesn't tap")
        set_param(out, TUNER, 0)

        # 9. MMC transport commands (v1.3.47+)
        if st["ver"] >= (1, 3, 47):
            map_cmd(out, inp, 0)
            map_cmd(out, inp, 1, MMC, ANY, 0x02, TOGGLE_TRAILS_ACT, 0, 0)
            map_cmd(out, inp, 1, 3, ANY, 0x02, TOGGLE_TUNER_ACT, 0, 0)
            entries = read_map(out, inp)
            check([e[:3] for e in entries] == [[MMC, ANY, 2], [3, ANY, 2]],
                  f"the pedal keeps an MMC entry next to a Program Change 2 one (got {[e[:3] for e in entries]})")
            flips = []
            for dev in (0x7F, 0x15):
                drain(inp)
                out.send_message([0xF0, 0x7F, dev, 0x06, 0x02, 0xF7])
                got = drain(inp, 0.3)
                tr = [m for m in reports(got, REPORT_PARAM) if m[5] == TRAILS]
                tu = [m for m in reports(got, REPORT_PARAM) if m[5] == TUNER]
                check(len(tr) == 1 and not tu, f"MMC Play (device {dev:02X}) flips trails once, PC 2's tuner stays off (trails {tr}, tuner {tu})")
                flips += [m[6] for m in tr]
                if tr and trails_was is None:
                    trails_was = 0 if tr[0][6] >= 64 else 127
            check(len(flips) == 2 and flips[0] != flips[1], f"each MMC Play is a press: the second flips it back (got {flips})")
            for what, msg in (("unmapped MMC Stop", [0xF0, 0x7F, 0x7F, 0x06, 0x01, 0xF7]),
                              ("MMC Locate (a command with data)", [0xF0, 0x7F, 0x7F, 0x06, 0x44, 0x06, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF7]),
                              ("an MMC response (07 02)", [0xF0, 0x7F, 0x7F, 0x07, 0x02, 0xF7])):
                drain(inp)
                out.send_message(msg)
                got = drain(inp, 0.3)
                ch = [m for m in reports(got, REPORT_PARAM) if m[5] in (TRAILS, TUNER)]
                check(not ch, f"{what} does nothing (got {ch})")
            check(ping(out, inp)["ver"] == st["ver"], "the pedal still answers after the MMC messages")
    finally:
        restore_map(out, inp, saved_map)
        if trails_was is not None:
            set_param(out, TRAILS, trails_was)
        set_param(out, COLOR, st["color"])
        set_param(out, BYPASS, 127 if st["bypass"] else 0)
        set_param(out, GAIN, st["gain"])
        select_slot(out, st["slot"])
        time.sleep(0.4)
        drain(inp, 0.2)
        back = ping(out, inp)
        check(back["slot"] == st["slot"] and back["color"] == st["color"] and back["gain"] == st["gain"], "preset, colour and gain put back")
        check(len(read_map(out, inp)) == len(saved_map), "the pedal's map put back")

    # 8. never a CC or Program Change from the pedal
    chan = [m for m in seen if m and 0x80 <= m[0] < 0xF0]
    check(not chan, f"the pedal sent no channel messages (got {chan[:5]})")
    print(f"\n{'ALL PASSED' if not fails else f'{len(fails)} FAILED'}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
