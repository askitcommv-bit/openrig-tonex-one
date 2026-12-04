#!/usr/bin/env python3
"""USB host feasibility test for the ToneX One (see usbh_test.c). RAM only: nothing is installed.

  python usbh_test.py boot    build the test firmware and boot it into RAM (pedal in SDP mode)
  python usbh_test.py start   switch the pedal's USB port to host mode now
  python usbh_test.py log     read and explain the pedal's log (after plugging the PC back in)
  python usbh_test.py sdp     reboot the pedal into SDP mode

The pedal must stay powered by its 9 V adapter while USB cables are swapped, or the test
firmware (and its log) is gone. Close OpenRig first: it holds the pedal's MIDI port."""
import struct, sys, time

import build_and_boot as bb


def midi():
    import rtmidi
    out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
    inp.ignore_types(sysex=False)
    port = lambda m: next((i for i, n in enumerate(m.get_ports()) if "ToneX One" in n), None)
    po, pi = port(out), port(inp)
    if po is None or pi is None:
        sys.exit("ToneX One MIDI port not found (test firmware not running, PC cable not plugged in, or OpenRig open).")
    out.open_port(po); inp.open_port(pi)
    return out, inp


def sx(out, *b):
    out.send_message([0xF0, 0x7D, 0x4E, 0x32, *b, 0xF7])


def wait(inp, cmd, t=1.5):
    end = time.time() + t
    while time.time() < end:
        m = inp.get_message()
        if m and m[0][:5] == [0xF0, 0x7D, 0x4E, 0x32, cmd]:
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


STAGES = {2: "port reset", 3: "device descriptor (first 8 bytes)", 4: "set address", 5: "device descriptor",
          6: "configuration descriptor", 7: "product name", 8: "looking for a USB-MIDI interface",
          9: "reading MIDI", 10: "configuring the hub", 11: "hub descriptor", 12: "hub port request",
          13: "hub port status", 14: "hub port reset", 15: "low-speed device on the hub (not supported by this test)",
          16: "more than five hubs deep", 17: "configuring the MIDI device"}
SPEEDS = {0: "full speed (12 Mbit/s)", 1: "low speed (1.5 Mbit/s)", 2: "high speed (480 Mbit/s)"}


def vbus(v):
    analog = "VBUS valid" if v & 8 else "no VBUS"
    return f"{analog} (raw 0x{v:06X})"


def token(t):
    if t == 0:
        return "-"
    bits = [n for b, n in ((7, "active"), (6, "halted"), (5, "buffer error"), (4, "babble"), (3, "transaction error"), (2, "missed frame")) if t >> b & 1]
    return f"0x{t:08X} {'/'.join(bits) or 'done'}, {t >> 16 & 0x7FFF} bytes left"


def portsc(p):
    bits = [n for b, n in ((0, "connected"), (2, "enabled"), (8, "resetting"), (12, "powered")) if p >> b & 1]
    return f"0x{p:08X} ({', '.join(bits) or 'nothing'})"


def hubport(s):
    bits = [n for b, n in ((0, "connected"), (1, "enabled"), (2, "suspended"), (3, "over-current"), (4, "resetting"),
                          (8, "powered"), (9, "low speed"), (10, "high speed"),
                          (16, "connect changed"), (17, "enable changed"), (19, "over-current changed"), (20, "reset done")) if s >> b & 1]
    return f"0x{s:08X} ({', '.join(bits) or 'nothing'})"


def hp(v):
    return f"hub {v >> 8} port {v & 0xFF}" if v >> 8 else f"hub port {v}"


def midi_msg(p):
    cin, b0, b1, b2 = p
    kind = {0x8: "note off", 0x9: "note on", 0xB: "control change", 0xC: "program change", 0xE: "pitch bend"}.get(cin & 0xF, f"CIN {cin & 0xF}")
    return f"{kind}: {b0:02X} {b1:02X} {b2:02X} (channel {(b0 & 0xF) + 1})"


def explain(log):
    i = 0
    while i + 6 <= len(log):
        ms, code, n = struct.unpack_from("<IBB", log, i)
        d = log[i + 6:i + 6 + n]
        i += 6 + n
        u = lambda k: struct.unpack_from("<I", d, 4 * k)[0]
        t = f"{ms / 1000:8.3f}s "
        if code == 1:
            print(t + f"test firmware started, {vbus(u(0))}")
        elif code == 2:
            print(t + f"PC connected (device mode), {vbus(u(0))}")
        elif code == 3:
            print(t + ("switching to host mode (asked by the PC)" if u(0) == 1 else "switching to host mode (PC went away)") + f", {vbus(u(1))}")
        elif code == 4:
            print(t + f"host mode on, port {portsc(u(0))}, {vbus(u(1))}")
        elif code == 17:
            print(t + f"VBUS changed: {vbus(u(0))}, port {portsc(u(1))}")
        elif code == 18:
            print(t + f"no device connected within 120 s, port {portsc(u(0))}, {vbus(u(1))}")
        elif code == 5:
            print(t + f"DEVICE CONNECTED, port {portsc(u(0))}, {vbus(u(1))}")
        elif code == 6:
            print(t + f"port reset done: {portsc(u(0))}, {SPEEDS.get(u(1), u(1))}")
        elif code == 7:
            print(t + f"device answered (first 8 bytes of its descriptor): {d.hex(' ')}; endpoint 0 packet size {d[7]}")
        elif code == 8:
            print(t + (f"address {d[0]} set" if d else "address set"))
        elif code == 9:
            vid, pid = struct.unpack_from("<HH", d, 8)
            print(t + f"device descriptor: USB {d[3]}.{d[2]:02X}, class {d[4]}, VID:PID {vid:04X}:{pid:04X}")
        elif code == 10:
            print(t + f"configuration descriptor ({len(d)} bytes): {d.hex(' ')}")
        elif code == 11:
            print(t + f"product name: {d.decode('utf-16-le', 'replace')}")
        elif code == 12:
            cfg, iface, ep, _pad, mps = struct.unpack_from("<BBBBH", d)
            print(t + f"USB-MIDI interface {iface} found: configuration {cfg}, MIDI IN endpoint {ep}, packets of {mps} bytes")
        elif code == 13:
            print(t + "CONFIGURED: reading MIDI from the controller")
        elif code == 14:
            print(t + f"MIDI from controller: {midi_msg(d)}")
        elif code == 15:
            print(t + f"device unplugged, port {portsc(u(0))}, {u(1)} MIDI messages received")
        elif code == 16:
            print(t + f"back to device mode, {vbus(u(0))}")
        elif code == 19:
            print(t + f"HUB: {d[2]} ports, characteristics 0x{d[3] | d[4] << 8:04X}, power-on time {d[5] * 2} ms")
        elif code == 20:
            print(t + f"{hp(u(0))}: {hubport(u(1))}")
        elif code == 21:
            print(t + f"device on {hp(u(0))} unplugged, {u(1)} MIDI messages received")
        elif code == 0x40:
            stage, t0, t1, t2, ps = struct.unpack_from("<5I", d)
            what = STAGES.get(stage, stage)
            if stage == 8:
                print(t + f"FAILED at {what}: the {t0}-byte configuration has none")
            elif stage in (14, 15, 16):
                print(t + f"FAILED at {what}: {hp(t0)}" + (f", {hubport(t1)}" if t1 else ""))
            elif stage in (2, 9):
                print(t + f"FAILED at {what}: " + (f"token {token(t0)}; " if t0 else "") + f"port {portsc(ps)}")
            else:
                print(t + f"FAILED at {what}: setup {token(t0)}; data {token(t1)}; status {token(t2)}; port {portsc(ps)}")
        elif code == 0x7F:
            print(t + "log full")
        else:
            print(t + f"code {code}: {d.hex(' ')}")


def main():
    cmd = sys.argv[1] if len(sys.argv) > 1 else "log"
    if cmd == "boot":
        sys.exit(bb.boot(bb.build(bb.USBH_TEST_SOURCES, "usbh_test")))
    out, inp = midi()
    while inp.get_message():
        pass
    sx(out, 0x01)
    p = wait(inp, 0x41)
    if not p or p[5:7] != [ord("U"), ord("H")]:
        sys.exit("The pedal isn't running the USB host test firmware (run: python usbh_test.py boot).")
    if cmd == "start":
        sx(out, 0x63)
        print("Host mode on. Now: unplug the PC cable, plug in the controller on the powered cable,")
        print("press a few buttons, unplug it, plug the PC back in and run: python usbh_test.py log")
    elif cmd == "sdp":
        sx(out, 0x7F, 0x53, 0x44, 0x50)
        print("Rebooting into SDP mode.")
    elif cmd == "log":
        n = p[7] | (p[8] << 7)
        log = b""
        for chunk in range((n + 111) // 112):
            sx(out, 0x60, chunk)
            r = wait(inp, 0x61)
            if not r:
                sys.exit(f"no answer for log chunk {chunk}")
            log += unpack7(r[6:-1])
        explain(log[:n])
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
