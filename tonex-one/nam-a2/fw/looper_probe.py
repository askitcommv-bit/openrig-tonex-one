"""Hardware check of the looper commands and MIDI map looper / auto-save actions (firmware v1.3.40+;
per-loop Bass / Mid / Treble and "back to the installed firmware" need v1.3.41+).

RAM only: looper commands and the MIDI table it sets up never write flash (the pedal reloads its
own table on the next power-up). Close OpenRig for ToneX One first (it holds the MIDI port).
Leaves the looper empty, auto-save as it was.

    python fw/looper_probe.py                  looper, tone, MIDI map
    python fw/looper_probe.py --run-installed  then leave RAM for the firmware in flash and check
                                               the pedal comes back from it (as a replug would)
"""
import sys
import time

import rtmidi

H = [0xF0, 0x7D, 0x4E, 0x32]
ST = {0: "empty", 1: "rec", 2: "play", 3: "mute"}
fails = 0


def port(m):
    for i, n in enumerate(m.get_ports()):
        if "ToneX One" in n:
            return i
    sys.exit("no ToneX One port")


out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
inp.ignore_types(sysex=False)
out.open_port(port(out))
inp.open_port(port(inp))


def drain():
    msgs = []
    while True:
        m = inp.get_message()
        if not m:
            return msgs
        msgs.append(m[0])


def wait_for(cmd, timeout=1.0):
    t = time.time() + timeout
    while time.time() < t:
        m = inp.get_message()
        if m and m[0][:5] == H + [cmd]:
            return m[0]
        time.sleep(0.002)
    return None


def state():
    drain()
    out.send_message(H + [0x0B, 6, 0, 0, 0xF7])
    b = wait_for(0x5C)
    if not b:
        sys.exit("no looper state")
    loops = []
    for i in range(3):
        o = 8 + 4 * i
        loops.append((ST[b[o] & 7], b[o + 1], b[o + 2] | (b[o + 3] << 7)))
    tone = [b[23 + 3 * i:26 + 3 * i] for i in range(3)] if len(b) >= 33 else None
    return {"sel": b[5], "mem": b[6], "restart": b[7], "loops": loops, "tone": tone}


def looper(op, a=0, b=0):
    out.send_message(H + [0x0B, op, a, b, 0xF7])
    time.sleep(0.05)


def check(name, cond, s):
    global fails
    print(("ok   " if cond else "FAIL ") + name + "   " + str(s))
    fails += not cond


def ping():
    drain()
    out.send_message(H + [0x01, 0xF7])
    p = wait_for(0x41)
    if not p:
        return None
    return (p[5], p[6], p[21]), (p[22] & 1 == 1) if len(p) >= 24 else None


ver, from_flash = ping()
print("firmware", ".".join(map(str, ver)), "from flash" if from_flash else "from RAM")

looper(10, 3)  # start from empty
s = state(); check("all empty", all(l[0] == "empty" for l in s["loops"]), s)

looper(9, 0); s = state(); check("tap loop 1: records", s["sel"] == 0 and s["loops"][0][0] == "rec", s)
time.sleep(1.0)
looper(9, 0); time.sleep(0.1); s = state()
check("tap loop 1 again: plays, ~1.0 s", s["loops"][0][0] == "play" and 9 <= s["loops"][0][2] <= 11, s)
time.sleep(0.6)
looper(9, 1); s = state(); check("tap loop 2: records, loop 1 plays", s["sel"] == 1 and s["loops"][1][0] == "rec" and s["loops"][0][0] == "play", s)
time.sleep(1.1)
looper(9, 1); time.sleep(0.2); s = state()
check("tap loop 2 again: one cycle", s["loops"][1][0] == "play" and s["loops"][1][2] == s["loops"][0][2], s)

looper(1, 3); s = state(); check("select all loops", s["sel"] == 3, s)
looper(9, 3); s = state(); check("all: tap stops every loop", s["restart"] == 1 and all(l[0] != "play" for l in s["loops"]), s)
time.sleep(0.6)
looper(9, 3); time.sleep(0.05); s = state(); check("all: tap starts them again", s["restart"] == 0 and s["loops"][0][0] == "play" and s["loops"][1][0] == "play", s)
looper(5, 3, 64); s = state(); check("all: level 64 on every loop", all(l[1] == 64 for l in s["loops"]), s)

# Per-loop tone (v1.3.41): ops 11 / 12 / 13 = bass / mid / treble, 64 = flat.
s = state(); check("tone: every loop flat", s["tone"] == [[64, 64, 64]] * 3, s["tone"])
looper(11, 0, 100); looper(12, 1, 20); looper(13, 2, 127)
s = state(); check("tone: bass loop 1, mid loop 2, treble loop 3", s["tone"] == [[100, 64, 64], [64, 20, 64], [64, 64, 127]], s["tone"])
looper(13, 3, 30); s = state(); check("tone: all loops treble 30", all(t[2] == 30 for t in s["tone"]), s["tone"])
looper(1, 1); looper(12, 9, 90); s = state(); check("tone: > 3 = the selected loop", s["tone"][1][1] == 90 and s["tone"][0][1] == 64, s["tone"])
for op in (11, 12, 13):
    looper(op, 3, 64)
s = state(); check("tone: back to flat", s["tone"] == [[64, 64, 64]] * 3, s["tone"])
looper(1, 3)

# MIDI map actions (pedal table in RAM only): note 60 tap loop 1, note 61 clear all,
# note 62 auto-save, CC 20 loop 2 level, note 63 stop loop 2, CC 21 loop 3 mid (v1.3.41).
out.send_message(H + [0x36, 0x00, 0xF7]); time.sleep(0.05)
for msg_type, num, action, arg0, arg1 in [(1, 60, 16, 0, 0), (1, 61, 18, 3, 0), (1, 62, 20, 0, 0), (2, 20, 19, 1, 0),
                                          (1, 63, 17, 1, 0), (2, 21, 21, 2, 1)]:
    out.send_message(H + [0x36, 0x01, msg_type, 0, num, action, arg0, arg1, 0xF7]); time.sleep(0.03)
time.sleep(0.6)  # past the double-tap window
out.send_message([0x90, 60, 100]); out.send_message([0x80, 60, 0]); time.sleep(0.05)
s = state(); check("MIDI note -> tap loop 1: selected and muted", s["sel"] == 0 and s["loops"][0][0] == "mute", s)
out.send_message([0xB0, 20, 30]); time.sleep(0.05)  # mapped CC, not a parameter
s = state(); check("MIDI CC -> loop 2 level 30", s["loops"][1][1] == 30, s)
out.send_message([0x90, 63, 100]); time.sleep(0.05)
s = state(); check("MIDI note -> stop loop 2", s["loops"][1][0] == "mute", s)
out.send_message([0xB0, 21, 100]); time.sleep(0.05)  # mapped CC
s = state(); check("MIDI CC -> loop 3 mid 100", s["tone"][2][1] == 100, s["tone"])
looper(12, 2, 64)

drain()
out.send_message(H + [0x22, 0xF7]); a0 = wait_for(0x62)
out.send_message([0x90, 62, 100]); a1 = wait_for(0x62)
check("MIDI note -> auto-save toggles", a0 and a1 and (a0[5] & 1) != (a1[5] & 1), (a0, a1))
out.send_message([0x90, 62, 100]); a2 = wait_for(0x62)
check("auto-save back as it was", a2 and (a2[5] & 1) == (a0[5] & 1), a2)

out.send_message([0x90, 61, 100]); time.sleep(0.05)
s = state(); check("MIDI note -> clear all", all(l[0] == "empty" for l in s["loops"]) and s["mem"] == 0, s)
out.send_message(H + [0x36, 0x00, 0xF7])

if "--run-installed" in sys.argv:
    # "RUN" (v1.3.41): the pedal drops off USB and comes back with the firmware in its flash.
    out.send_message(H + [0x7F, 0x52, 0x55, 0x4E, 0xF7])
    out.close_port(); inp.close_port()
    back = None
    t = time.time() + 15
    time.sleep(1.5)
    while time.time() < t and back is None:
        time.sleep(0.5)
        out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
        inp.ignore_types(sysex=False)
        try:
            out.open_port(port(out)); inp.open_port(port(inp))
        except SystemExit:
            continue
        back = ping()
    print("after RUN:", back)
    check("back to installed: pedal answers from flash", back is not None and back[1] is True, back)

print("FAILED" if fails else "all passed", fails)
sys.exit(1 if fails else 0)
