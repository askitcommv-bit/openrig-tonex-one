"""Watch the looper state while someone turns the pedal's knobs (firmware v1.3.40+).

Prints a line whenever the selected loop, a loop's level or (v1.3.41+) a loop's Bass / Mid / Treble
changes, so a physical knob test shows exactly what the pedal did. Read-only: it only asks for the
looper state. Close OpenRig for ToneX One first (it holds the MIDI port).

    python fw/looper_knob_watch.py [seconds]      default 60
"""
import sys
import time

import rtmidi

H = [0xF0, 0x7D, 0x4E, 0x32]
ST = {0: "empty", 1: "rec", 2: "play", 3: "mute"}
SEL = {0: "loop 1", 1: "loop 2", 2: "loop 3", 3: "all"}


def port(m):
    for i, n in enumerate(m.get_ports()):
        if "ToneX One" in n:
            return i
    sys.exit("no ToneX One port (is OpenRig still open?)")


out, inp = rtmidi.MidiOut(), rtmidi.MidiIn()
inp.ignore_types(sysex=False)
out.open_port(port(out))
inp.open_port(port(inp))


def wait_for(cmd, timeout=0.5):
    t = time.time() + timeout
    while time.time() < t:
        m = inp.get_message()
        if m and m[0][:5] == H + [cmd]:
            return m[0]
        time.sleep(0.002)
    return None


out.send_message(H + [0x01, 0xF7])
p = wait_for(0x41, 1.0)
if p:
    print("firmware %d.%d.%d %s" % (p[5], p[6], p[21], "from flash" if len(p) >= 24 and p[22] & 1 else "from RAM"))


def state():
    out.send_message(H + [0x0B, 6, 0, 0, 0xF7])
    b = wait_for(0x5C)
    if not b:
        return None
    loops = tuple((ST[b[8 + 4 * i] & 7], b[9 + 4 * i]) for i in range(3))
    tone = tuple(tuple(b[23 + 3 * i:26 + 3 * i]) for i in range(3)) if len(b) >= 33 else None
    return SEL.get(b[5], b[5]), loops, tone


secs = float(sys.argv[1]) if len(sys.argv) > 1 else 60.0
end = time.time() + secs
last = None
print("watching for %.0f s: turn Bass, Mid, Treble and Volume (footswitch in Looper mode)" % secs)
while time.time() < end:
    s = state()
    if s and s != last:
        sel, loops, tone = s
        lv = "  ".join("L%d %s %3d%%" % (i + 1, st, round(v * 100 / 127)) for i, (st, v) in enumerate(loops))
        tn = ("  tone " + " | ".join("/".join("%+.1f" % ((x - 64) * 12 / (64 if x <= 64 else 63)) for x in t) for t in tone)) if tone else ""
        print("%7.2f  sel %-6s  %s%s" % (secs - (end - time.time()), sel, lv, tn), flush=True)
        last = s
    time.sleep(0.1)
