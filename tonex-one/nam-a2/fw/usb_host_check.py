#!/usr/bin/env python3
"""Checks the pedal's USB host mode (firmware v1.3.0+) from the PC. Close OpenRig first.

  python usb_host_check.py info      firmware version + what the pedal saw as a USB host
  python usb_host_check.py map       the pedal's MIDI mappings, with LED feedback and "learned on the pedal"
  python usb_host_check.py testmap   RAM-booted pedal only: test mappings for an Akai APC mini
                                     (top-left pad = bypass, green while playing / red when bypassed;
                                     pad below = tuner, yellow while on; first fader = gain)

Nothing here saves to flash."""
import struct, sys, time

ACTIONS = {1: "select preset", 2: "bypass", 3: "tuner", 4: "trails", 5: "effect on/off", 6: "effect parameter",
           7: "built-in CC", 8: "stomp mode", 9: "next preset", 10: "previous preset", 11: "save preset",
           12: "A/B blend", 13: "A/B split on/off"}
TYPES = {1: "note", 2: "CC", 3: "PC"}
FAILS = {0: "none", 1: "port reset", 2: "hub port", 3: "hub port reset", 4: "low-speed device on a hub (unsupported)",
         5: "device descriptor", 6: "set address", 7: "device descriptor", 8: "configuration", 9: "set configuration",
         10: "hub setup", 11: "no room (too many devices)", 12: "hubs nested too deep", 13: "MIDI device stopped answering"}


def midi():
    import rtmidi
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    port = lambda m: next((i for i, n in enumerate(m.get_ports()) if "ToneX One" in n), None)
    po, pi = port(out), port(inp)
    if po is None or pi is None:
        sys.exit("ToneX One MIDI port not found (PC cable not plugged in, pedal in host mode, or OpenRig open).")
    out.open_port(po); inp.open_port(pi)
    out.send_message([0xF0, 0x7D, 0x4E, 0x32, 0x01, 0xF7])  # PING: editor session, else 0x36/0x3A.. answer ERROR 2
    time.sleep(0.1)
    while inp.get_message():
        pass
    return out, inp


def sx(out, *b):
    out.send_message([0xF0, 0x7D, 0x4E, 0x32, *b, 0xF7])


def wait(inp, cmd, t=1.5, sub=None):
    end = time.time() + t
    while time.time() < end:
        m = inp.get_message()
        if m and m[0][:5] == [0xF0, 0x7D, 0x4E, 0x32, cmd] and (sub is None or m[0][5] == sub):
            return m[0]
        time.sleep(0.002)


def unpack7(src):
    o, i = [], 0
    while i < len(src):
        msbs = src[i]; i += 1
        for k in range(7):
            if i >= len(src):
                break
            o.append((src[i] & 0x7F) | (((msbs >> k) & 1) << 7)); i += 1
    return bytes(o)


def version(out, inp):
    sx(out, 0x01)
    p = wait(inp, 0x41)
    if not p:
        sys.exit("No answer from the pedal.")
    return p[5], p[6], p[21], p[22] if len(p) > 23 else 0


def info(out, inp):
    ma, mi, pa, flash = version(out, inp)
    print(f"Firmware v{ma}.{mi}.{pa}, {'installed (started from flash)' if flash else 'running from RAM'}")
    if (ma, mi) < (1, 3):
        sys.exit("USB host mode needs firmware v1.3.0 or later.")
    sx(out, 0x3A)
    r = wait(inp, 0x7A)
    if not r:
        sys.exit("No USB host info.")
    d = unpack7(r[5:-1])
    att, enum, mdev, mev, err, vid, pid, fail, hubs, mnow = struct.unpack_from("<5IHHBBB", d)
    name = d[struct.calcsize("<5IHHBBB"):].split(b"\0")[0].decode("ascii", "replace")
    print(f"As a USB host since boot: {att} attaches, {enum} devices enumerated, {mdev} MIDI devices set up, "
          f"{mev} MIDI messages received, {err} failed transfers")
    print(f"Last MIDI device: {name or '-'} ({vid:04X}:{pid:04X}); last failure: {FAILS.get(fail, fail)}")


def show_map(out, inp):
    i, count = 0, None
    while count is None or i < count:
        sx(out, 0x36, 5, i)
        r = wait(inp, 0x76, sub=5)
        if not r:
            sys.exit("No answer (firmware older than v1.3.0?)")
        count = r[7]
        if count == 0:
            print("No mappings on the pedal.")
            return
        if len(r) >= 18:
            t, ch, num, act, a0, a1, fl, on, off = r[8:17]
            chs = "any" if ch == 127 else str(ch + 1)
            led = f", LED on {on} / off {off}" if fl & 1 else ""
            learned = ", learned on the pedal" if fl & 2 else ""
            what = f"{ACTIONS.get(act, act)}" + (f" {a0 + 1}" if act == 1 else f" ({a0}, {a1})" if act in (5, 6, 7, 8) else "")
            print(f"  {i + 1:2}. {TYPES.get(t, t)} {num} ch {chs} -> {what}{led}{learned}")
        i += 1


def testmap(out, inp):
    ma, mi, pa, flash = version(out, inp)
    if flash:
        sys.exit("The pedal runs installed firmware: test mappings are only for a RAM-booted pedal.")
    entries = [  # type, ch, num, action, arg0, arg1, (led flags, on, off)
        (1, 0, 0x38, 2, 0, 0, (1, 1, 3)),   # top-left pad: bypass, green while playing, red when bypassed
        (1, 0, 0x30, 3, 0, 0, (1, 5, 0)),   # pad below: tuner, yellow while on
        (2, 0, 0x30, 7, 14, 0, None),       # first fader: gain (built-in CC 14)
    ]
    for t, ch, num, act, a0, a1, fb in entries:
        sx(out, 0x36, 1, t, ch, num, act, a0, a1)
        wait(inp, 0x76, sub=1)
        if fb:
            sx(out, 0x36, 4, t, ch, num, *fb)
            wait(inp, 0x76, sub=4)
    print("Test mappings added (RAM only):")
    show_map(out, inp)


def main():
    cmd = sys.argv[1] if len(sys.argv) > 1 else "info"
    out, inp = midi()
    {"info": info, "map": show_map, "testmap": testmap}.get(cmd, lambda *_: sys.exit(__doc__))(out, inp)


if __name__ == "__main__":
    main()
