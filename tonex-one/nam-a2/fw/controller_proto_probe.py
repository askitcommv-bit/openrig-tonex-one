#!/usr/bin/env python3
"""Hardware test: acts as a third-party controller on the ToneX One's USB-MIDI port.

Written ONLY from the public contract, docs/sysex-protocol.md ("SysEx Controller Protocol v1"), as
an independent check of the firmware. It never sends the private editor commands (except the one
deliberate private probe in steps 2 and 13) and never sends the legacy PING (0x01): in steps 1-12
the session is a controller session.

  1. HELLO (controller) -> HELLO_REPLY: proto 1.x, fw, 16 slots, 14 blocks, features, installed
  2. private command (0x22) from a controller -> ERROR 22 02, and no normal reply
  3. unknown command -> ERROR <cmd> 01; too-short public commands -> ERROR <cmd> 03
  4. PARAMS_GET -> PARAMS (first 14, count 23, values 0-127, per-parameter ranges)
  5. PRESETS_GET -> PRESETS (16 records, flags, names, total length)
  6. BLOCKS_GET -> BLOCKS (14 x 8 bytes, ids 0-13 once, categories and models in the table)
  7. SET_PARAM Volume, read back with PARAMS_GET, not echoed; restored
  8. SELECT_PRESET -> PARAMS then BLOCKS unasked within 1 s; empty slot ignored; back to the start
  9. BLOCK_SET_ENABLE reflected by BLOCKS_GET, not echoed; restored
 10. SUBSCRIBE meters: METERS ~25/s, stop ~5 s after the last keep-alive, stop at once on SUBSCRIBE 0
 11. tuner (parameter 30) with the tuner stream: TUNER active=1 at ~25/s, one TUNER active=0 on off
 12. extension rule: HELLO (and a few other messages) with extra trailing bytes still work
 13. as an editor: HELLO role 1, then the private 0x22 gets its normal reply (0x62), no ERROR

The pedal is read first and put back afterwards (preset, the 23 parameters, block states); a final
check says whether it is exactly as found. The session is left as an EDITOR (step 13) so the
OpenRig app keeps working; with --only that leaves out step 13 the session stays a controller.

Close OpenRig first (one host at a time).

  python fw/controller_proto_probe.py                 run everything
  python fw/controller_proto_probe.py --list          list the MIDI ports and exit
  python fw/controller_proto_probe.py --only 4,5,6    run some steps (1-3 and 4-6 can be ranges: 3-6)
  python fw/controller_proto_probe.py --port "ToneX"  pick the port by name part (or index)
  python fw/controller_proto_probe.py --selftest      no hardware: builders, parsers, and a software
                                                      pedal that the whole script is run against
Exit code = number of failed checks (WARN lines don't count).
"""

from __future__ import annotations

import argparse
import heapq
import sys
import threading
import time
import traceback
from collections import namedtuple

# --------------------------------------------------------------------------------------------
# Protocol constants (docs/sysex-protocol.md)
# --------------------------------------------------------------------------------------------

H = [0xF0, 0x7D, 0x4E, 0x32]
EOX = 0xF7

# host -> pedal
HELLO, SUBSCRIBE, SET_PARAM, SELECT_PRESET = 0x28, 0x29, 0x26, 0x27
PARAMS_GET, PRESETS_GET, BLOCKS_GET = 0x2D, 0x2A, 0x2C
BLOCK_SET_ENABLE, BLOCK_SET_PARAM, LOOPER, PRESET_SET_NAME = 0x31, 0x30, 0x0B, 0x2B
# pedal -> host
HELLO_REPLY, PARAM, PRESET, PARAMS, PRESETS = 0x65, 0x5D, 0x5E, 0x77, 0x66
BLOCKS, BLOCK, TUNER, METERS, LOOPER_STATE = 0x70, 0x71, 0x49, 0x42, 0x5C
PRESET_NAME_ACK, ERROR = 0x67, 0x5F

# Not defined by the spec; named by the task brief. A private command, and its normal reply.
PRIVATE_CMD, PRIVATE_REPLY = 0x22, 0x62          # AUTOSAVE_GET (harmless read)
UNKNOWN_CMD = 0x7E                                # no number in the spec; --unknown-cmd overrides
PING = 0x01                                       # declares an editor: never sent as a controller

SPEC_HOST_CMDS = {HELLO, SUBSCRIBE, SET_PARAM, SELECT_PRESET, PARAMS_GET, PRESETS_GET, BLOCKS_GET,
                  BLOCK_SET_ENABLE, BLOCK_SET_PARAM, LOOPER, PRESET_SET_NAME}
SPEC_PEDAL_CMDS = {HELLO_REPLY, PARAM, PRESET, PARAMS, PRESETS, BLOCKS, BLOCK, TUNER, METERS,
                   LOOPER_STATE, PRESET_NAME_ACK, ERROR}

ERR_UNKNOWN, ERR_ROLE, ERR_SHORT, ERR_BUSY = 1, 2, 3, 4

STREAM_TUNER, STREAM_METERS, STREAM_LOOPER = 1, 2, 4

FIRST_PARAM, N_PARAMS = 14, 23
VOLUME, TUNER_PARAM = 18, 30
PARAM_NAMES = {14: "Gain", 15: "Bass", 16: "Mid", 17: "Treble", 18: "Volume", 19: "Bypass",
               20: "Output routing", 21: "Preset colour", 22: "USB reamp", 23: "Volume follows knob",
               24: "Headphone boost", 25: "Input trim", 26: "Footswitch mode", 27: "A/B preset A",
               28: "A/B preset B", 29: "Trails", 30: "Tuner", 31: "Tuner 3 s hold",
               32: "Mute while tuning", 33: "Audio Freeze", 34: "3 s hold does",
               35: "Pedalboard focus", 36: "Delay Kill Dry"}
PARAM_MAX = {21: 7, 27: 15, 28: 15, 35: 13}      # the table's value column where it is narrower than 127

BLOCK_NAMES = ["General 1", "General 2", "General 3", "Amp 1", "Amp 2", "General 4", "General 5",
               "General 6", "General 7", "General 8", "General 9", "General 10", "Cab 1", "Cab 2"]
AMP_IDS, CAB_IDS = (3, 4), (12, 13)
# category -> (name, highest model number); Feedbacker's model is a bit field (bits 0-2).
CATEGORIES = {1: ("Gate", 2), 2: ("Compressor", 7), 3: ("Drive", 6), 4: ("EQ", 7), 5: ("Filter", 4),
              6: ("Mod 1", 4), 7: ("Mod 2", 5), 8: ("Pitch", 6), 9: ("Delay", 6), 10: ("Reverb", 4),
              11: ("Acoustic Sim", 5), 12: ("Audio Freeze", 1), 13: ("Boost / Fuzz", 2),
              14: ("Feedbacker", 7), 32: ("Amp", 16), 33: ("Cab", 16)}
DANGEROUS_TOGGLE_CATS = (12, 14)                  # Audio Freeze, Feedbacker: don't switch these on and off

MAX_FRAME = 511                                   # "Keep every message under 512 bytes"
SPEC_STATED_PRESETS_MAX = 330                     # the spec's claim about the preset list

HEX_LIMIT = [96]                                  # bytes shown per frame in failures (-v: all)


# --------------------------------------------------------------------------------------------
# Pure message builders
# --------------------------------------------------------------------------------------------

def sysex(cmd, *payload):
    """F0 7D 4E 32 <cmd> <payload> F7, checked to be 7-bit."""
    body = [cmd, *payload]
    for b in body:
        if not 0 <= b <= 0x7F:
            raise ValueError(f"byte 0x{b:X} is not 7-bit")
    return H + body + [EOX]


def hello(role=0, streams=0, name="probe", extra=(), major=1, minor=0):
    nb = list(name.encode("ascii"))
    if len(nb) > 16:
        raise ValueError("HELLO name is at most 16 characters")
    return sysex(HELLO, major, minor, role, streams, len(nb), *nb, *extra)


def subscribe(streams, extra=()):
    return sysex(SUBSCRIBE, streams, *extra)


def set_param(param, value, extra=()):
    return sysex(SET_PARAM, param, value, *extra)


def select_preset(slot):
    return sysex(SELECT_PRESET, slot)


def params_get(extra=()):
    return sysex(PARAMS_GET, *extra)


def presets_get():
    return sysex(PRESETS_GET)


def blocks_get():
    return sysex(BLOCKS_GET)


def block_set_enable(block, on):
    return sysex(BLOCK_SET_ENABLE, block, 1 if on else 0)


def block_set_param(block, index, value):
    return sysex(BLOCK_SET_PARAM, block, index, value)


# --------------------------------------------------------------------------------------------
# Pure parsers (payload = the bytes between the command and F7)
# --------------------------------------------------------------------------------------------

class ProtoError(Exception):
    """A frame is structurally unusable (too short for its own length fields)."""


HelloReply = namedtuple("HelloReply", "proto_major proto_minor role fw slots active blocks features installed extra")
Params = namedtuple("Params", "first count values trailing")
PresetRec = namedtuple("PresetRec", "flags name_len name")
Presets = namedtuple("Presets", "active count records trailing")
BlockRec = namedtuple("BlockRec", "id flags cat model p")
Blocks = namedtuple("Blocks", "active count records trailing")
TunerMsg = namedtuple("TunerMsg", "active note cents locked")
MetersMsg = namedtuple("MetersMsg", "inp out extra")


def frame_problems(raw):
    """Structure problems of a received OpenRig frame (empty list = fine)."""
    out = []
    if len(raw) < 6:
        out.append(f"only {len(raw)} bytes")
    if raw[-1] != EOX:
        out.append("does not end with F7")
    body = raw[1:-1] if raw and raw[-1] == EOX else raw[1:]
    hi = [b for b in body if b > 0x7F]
    if hi:
        out.append(f"{len(hi)} byte(s) above 0x7F in the body")
    if len(raw) > MAX_FRAME:
        out.append(f"{len(raw)} bytes, spec says under 512")
    return out


def is_openrig(raw):
    return len(raw) >= 5 and list(raw[:4]) == H


def frame_cmd(raw):
    return raw[4] if len(raw) > 4 else -1


def frame_payload(raw):
    return list(raw[5:-1]) if raw and raw[-1] == EOX else list(raw[5:])


def parse_hello_reply(pl):
    if len(pl) < 12:
        raise ProtoError(f"HELLO_REPLY payload is {len(pl)} bytes, needs 12")
    return HelloReply(pl[0], pl[1], pl[2], (pl[3], pl[4], pl[5]), pl[6], pl[7], pl[8],
                      pl[9] | (pl[10] << 7), pl[11], pl[12:])


def parse_error(pl):
    if len(pl) < 2:
        raise ProtoError("ERROR payload shorter than <cmd> <code>")
    return pl[0], pl[1]


def parse_params(pl):
    if len(pl) < 2:
        raise ProtoError("PARAMS payload shorter than <first> <count>")
    first, count = pl[0], pl[1]
    return Params(first, count, list(pl[2:2 + count]), list(pl[2 + count:]))


def parse_presets(pl):
    if len(pl) < 2:
        raise ProtoError("PRESETS payload shorter than <active> <count>")
    active, count = pl[0], pl[1]
    pos, recs = 2, []
    for i in range(count):
        if pos + 2 > len(pl):
            raise ProtoError(f"PRESETS ends inside record {i} header")
        flags, nl = pl[pos], pl[pos + 1]
        if pos + 2 + nl > len(pl):
            raise ProtoError(f"PRESETS ends inside the name of record {i} (name_len {nl})")
        recs.append(PresetRec(flags, nl, list(pl[pos + 2:pos + 2 + nl])))
        pos += 2 + nl
    return Presets(active, count, recs, list(pl[pos:]))


def parse_block_record(b):
    if len(b) < 8:
        raise ProtoError(f"block record is {len(b)} bytes, needs 8")
    return BlockRec(b[0], b[1], b[2], b[3], tuple(b[4:8]))


def parse_blocks(pl):
    if len(pl) < 2:
        raise ProtoError("BLOCKS payload shorter than <active> <count>")
    active, count = pl[0], pl[1]
    if len(pl) < 2 + 8 * count:
        raise ProtoError(f"BLOCKS has {len(pl) - 2} record bytes, needs {8 * count}")
    recs = [parse_block_record(pl[2 + 8 * i:10 + 8 * i]) for i in range(count)]
    return Blocks(active, count, recs, list(pl[2 + 8 * count:]))


def parse_block(pl):
    return parse_block_record(pl)


def parse_tuner(pl):
    if len(pl) < 4:
        raise ProtoError("TUNER payload shorter than 4 bytes")
    return TunerMsg(*pl[:4])


def parse_meters(pl):
    if len(pl) < 2:
        raise ProtoError("METERS payload shorter than 2 bytes")
    return MetersMsg(pl[0], pl[1], list(pl[2:]))


def parse_param_report(pl):
    if len(pl) < 2:
        raise ProtoError("PARAM payload shorter than 2 bytes")
    return pl[0], pl[1]


def name_text(bytes_):
    return "".join(chr(b) for b in bytes_)


def fmt_fw(fw):
    return ".".join(str(x) for x in fw)


# --------------------------------------------------------------------------------------------
# Pure verdicts. Each returns [(ok, text)]; ok is True, False, or None (a warning, not a failure).
# --------------------------------------------------------------------------------------------

def verdicts_hello(h, want_role, want_fw):
    feats = [n for bit, n in enumerate(["looper", "tuner stream", "meters", "preset names", "blocks"])
             if h.features >> bit & 1]
    return [
        (h.proto_major == 1, f"protocol major is 1 (got {h.proto_major}; minor {h.proto_minor})"),
        (h.role == want_role, f"role granted is {want_role} (got {h.role})"),
        (h.fw == want_fw, f"firmware is {fmt_fw(want_fw)} (got {fmt_fw(h.fw)})"),
        (h.slots == 16, f"slots is 16 (got {h.slots})"),
        (h.active < 16, f"active slot is 0-15 (got {h.active})"),
        (h.blocks == 14, f"blocks is 14 (got {h.blocks})"),
        ((h.features & 0x1F) == 0x1F,
         f"features 0x{h.features:04X} has bits 0-4 (looper, tuner, meters, names, blocks) all set; has: {', '.join(feats) or 'none'}"),
        (h.features >> 5 == 0, "reserved feature bits 5+ read 0"),
        (h.installed in (0, 1),
         f"installed is 0 or 1 (got {h.installed}: {'running from flash' if h.installed == 1 else 'RAM test boot, will not survive power off'})"),
    ]


def verdicts_params(pr, raw_len):
    out = [
        (pr.first == FIRST_PARAM, f"first parameter id is 14 (got {pr.first})"),
        (pr.count == N_PARAMS, f"count is 23 (got {pr.count})"),
        (len(pr.values) == N_PARAMS, f"carries 23 values (got {len(pr.values)})"),
        (raw_len == 5 + 2 + N_PARAMS + 1, f"message is 31 bytes (got {raw_len})"),
        (all(0 <= v <= 127 for v in pr.values), "every value is 0-127"),
    ]
    bad = [f"{i} {PARAM_NAMES[i]}={pr.values[i - FIRST_PARAM]} (max {m})" for i, m in PARAM_MAX.items()
           if i - FIRST_PARAM < len(pr.values) and pr.values[i - FIRST_PARAM] > m]
    out.append((not bad, "values inside the table's narrower ranges (colour 0-7, A/B presets 0-15, focus 0-13)"
                + (": " + "; ".join(bad) if bad else "")))
    if pr.trailing:
        out.append((None, f"{len(pr.trailing)} trailing byte(s) after the values (legal by the extension rule)"))
    return out


def verdicts_presets(pr, raw_len, hello_reply=None):
    out = []
    out.append((pr.count == 16 and len(pr.records) == 16, f"16 records (count byte {pr.count}, parsed {len(pr.records)})"))
    out.append((pr.active < 16, f"active slot is 0-15 (got {pr.active})"))
    if hello_reply is not None:
        out.append((pr.active == hello_reply.active or None,
                    f"active slot {pr.active} equals HELLO_REPLY's {hello_reply.active}"
                    + ("" if pr.active == hello_reply.active else " (WARN only: the preset may have been changed on the pedal since)")))
    long_ = [i for i, r in enumerate(pr.records) if r.name_len > 19]
    out.append((not long_, f"name_len is 0-19 in every record" + (f" (slots over: {long_})" if long_ else "")))
    badname = [(i, name_text(r.name)) for i, r in enumerate(pr.records)
               if any(not 0x20 <= b <= 0x7E for b in r.name)]
    out.append((not badname, "names are printable 7-bit ASCII (0x20-0x7E)" + (f"; bad: {badname}" if badname else "")))
    unfilled_named = [i for i, r in enumerate(pr.records) if not r.flags & 1 and r.name_len]
    out.append((not unfilled_named, "empty slots have an empty name" + (f"; named but unfilled: {unfilled_named}" if unfilled_named else "")))
    odd = [(i, r.flags) for i, r in enumerate(pr.records) if r.flags & ~3]
    out.append((not odd or None, "flags use only bit 0 (filled) and bit 1 (unsaved)" + (f"; other bits set: {odd}" if odd else "")))
    if pr.active < len(pr.records):
        out.append((bool(pr.records[pr.active].flags & 1) or None, "the active slot is filled"))
    exp = 5 + 2 + sum(2 + r.name_len for r in pr.records) + 1
    out.append((raw_len == exp and not pr.trailing, f"total length matches the records: {exp} bytes expected, {raw_len} received"))
    out.append((raw_len <= MAX_FRAME, f"under 512 bytes ({raw_len})"))
    if raw_len > SPEC_STATED_PRESETS_MAX:
        out.append((None, f"{raw_len} bytes is above the 330 the spec calls the largest public reply (16 x 21 + 8 = 344 is the true maximum)"))
    out.append((any(r.flags & 1 for r in pr.records), "at least one slot is filled"))
    return out


def verdicts_blocks(b, raw_len):
    ids = [r.id for r in b.records]
    out = [
        (b.count == 14 and len(b.records) == 14, f"14 records (count byte {b.count})"),
        (raw_len == 5 + 2 + 8 * 14 + 1 and not b.trailing, f"message is 120 bytes (got {raw_len})"),
        (sorted(ids) == list(range(14)), f"ids 0-13 each exactly once (got order {ids})"),
        (b.active < 16, f"active slot is 0-15 (got {b.active})"),
    ]
    odd = [(r.id, r.flags) for r in b.records if r.flags & ~7 or (r.flags & 4 and (r.id != 12 or r.model != 0))]
    out.append((not odd or None, "flags use only bit 0 (on), bit 1 (loaded) and bit 2 (long IR, Cab 1 model 0 only)" + (f"; other bits: {odd}" if odd else "")))
    unloaded = [r.id for r in b.records if r.cat < 32 and not r.flags & 2]
    out.append((not unloaded, "effect blocks always have loaded=1" + (f"; not loaded: {unloaded}" if unloaded else "")))
    unk = [(r.id, r.cat) for r in b.records if r.cat not in CATEGORIES]
    out.append((not unk, "every category is in the spec's table" + (f"; unknown: {unk}" if unk else "")))
    badm = [(r.id, r.cat, r.model) for r in b.records if r.cat in CATEGORIES and r.model > CATEGORIES[r.cat][1]]
    out.append((not badm, "every model is in the spec's table for its category" + (f"; out of range: {badm}" if badm else "")))
    kind = []
    for r in b.records:
        if r.id in AMP_IDS and r.cat != 32:
            kind.append((r.id, "Amp slot should be category 32"))
        elif r.id in CAB_IDS and r.cat != 33:
            kind.append((r.id, "Cab slot should be category 33"))
        elif r.id not in AMP_IDS + CAB_IDS and r.cat in (32, 33):
            kind.append((r.id, "general slot holds Amp/Cab category"))
    out.append((not kind, "Amp ids 3,4 are category 32, Cab ids 12,13 are 33, general slots hold general effects" + (f"; {kind}" if kind else "")))
    return out


def verdicts_tuner(t):
    return [(t.active in (0, 1) and t.locked in (0, 1) and t.note <= 127 and t.cents <= 127,
             f"TUNER fields valid (active {t.active}, note {t.note}, cents+64 {t.cents}, locked {t.locked})")]


def verdicts_meters(m):
    return [(m.inp <= 127 and m.out <= 127, f"METERS dB7 values 0-127 (in {m.inp}, out {m.out})")]


def stream_rate(times):
    """Messages per second from the arrival times of one burst (needs >= 3)."""
    if len(times) < 3 or times[-1] <= times[0]:
        return 0.0
    return (len(times) - 1) / (times[-1] - times[0])


def params_diff(a, b):
    """Parameter ids whose values differ, as [(id, a, b)]."""
    return [(FIRST_PARAM + i, x, y) for i, (x, y) in enumerate(zip(a.values, b.values)) if x != y]


def blocks_diff(a, b):
    """Differences between two BLOCKS by block id: [(id, field, a, b)]. 'loaded' is ignored."""
    da, db = {r.id: r for r in a.records}, {r.id: r for r in b.records}
    out = []
    for i in sorted(set(da) | set(db)):
        x, y = da.get(i), db.get(i)
        if x is None or y is None:
            out.append((i, "present", x is not None, y is not None))
            continue
        for field, vx, vy in (("on", x.flags & 1, y.flags & 1), ("cat", x.cat, y.cat),
                              ("model", x.model, y.model), ("params", x.p, y.p)):
            if vx != vy:
                out.append((i, field, vx, vy))
    return out


def parse_steps_arg(text):
    out = set()
    for part in text.split(","):
        part = part.strip()
        if not part:
            continue
        if "-" in part:
            a, b = part.split("-", 1)
            out.update(range(int(a), int(b) + 1))
        else:
            out.add(int(part))
    return out


def hexs(raw, limit=None):
    if hasattr(raw, "raw"):
        raw = raw.raw
    limit = HEX_LIMIT[0] if limit is None else limit
    body = " ".join(f"{b:02X}" for b in (raw if limit is None else raw[:limit]))
    if limit is not None and len(raw) > limit:
        body += f" ... ({len(raw)} bytes)"
    return body


# --------------------------------------------------------------------------------------------
# Transport: a Link sends frames and delivers (time, bytes). Real = rtmidi; Virtual = selftest.
# --------------------------------------------------------------------------------------------

class RealLink:
    def __init__(self, in_idx, out_idx):
        import rtmidi
        self.inp, self.out = rtmidi.MidiIn(), rtmidi.MidiOut()
        self.inp.ignore_types(sysex=False, timing=True, active_sense=True)
        self._q, self._lock = [], threading.Lock()
        self.inp.set_callback(self._on_msg)               # arrival time stamped in the callback
        self.out.open_port(out_idx)
        self.inp.open_port(in_idx)

    def _on_msg(self, event, data=None):
        msg, _delta = event
        t = time.perf_counter()
        with self._lock:
            self._q.append((t, list(msg)))

    def now(self):
        return time.perf_counter()

    def sleep(self, s):
        time.sleep(s)

    def send(self, frame):
        self.out.send_message(frame)

    def poll(self):
        with self._lock:
            q, self._q = self._q, []
        return q

    def close(self):
        try:
            self.inp.cancel_callback()
            self.inp.close_port()
            self.out.close_port()
        except Exception:
            pass


def list_ports():
    import rtmidi
    for label, dev in (("MIDI in ", rtmidi.MidiIn()), ("MIDI out", rtmidi.MidiOut())):
        names = dev.get_ports()
        print(f"{label}: {len(names)} port(s)")
        for i, n in enumerate(names):
            print(f"  {i}: {n}")


def find_ports(port_arg):
    import rtmidi
    found = []
    for label, dev in (("in", rtmidi.MidiIn()), ("out", rtmidi.MidiOut())):
        names = dev.get_ports()
        idx = None
        if port_arg and port_arg.isdigit() and int(port_arg) < len(names):
            idx = int(port_arg)
        else:
            for needle in ([port_arg] if port_arg else ["ToneX One", "OpenRig"]):
                idx = next((i for i, n in enumerate(names) if needle.lower() in n.lower()), None)
                if idx is not None:
                    break
        if idx is None:
            sys.exit(f"No MIDI {label} port matching {port_arg or 'ToneX One / OpenRig'!r} "
                     f"(is OpenRig still open? try --list, then --port).")
        found.append((idx, names[idx]))
    return found


# --------------------------------------------------------------------------------------------
# The probe: sends, receives, timestamps, prints PASS/FAIL
# --------------------------------------------------------------------------------------------

Rx = namedtuple("Rx", "t raw cmd payload problems")


class StepAbort(Exception):
    def __init__(self, msg, raw=None):
        super().__init__(msg)
        self.raw = raw


class Skip(Exception):
    pass


class Base:
    """The pedal as found."""
    def __init__(self, params, presets, blocks):
        self.params, self.presets, self.blocks = params, presets, blocks


class Probe:
    def __init__(self, link, out=print, verbose=False, opts=None):
        self.link, self.out, self.verbose = link, out, verbose
        self.opts = opts or {}
        self.rx = []
        self.problems = []            # (Rx, text) for malformed frames
        self.errors_seen = []         # ERROR frames nobody asked for
        self.foreign = 0
        self.last_tx_t = -1e9
        self.fails = self.warns = self.checks = 0
        self.hello_reply = None
        self.base = None
        self.step_no, self.n = 0, 0
        self._problems_mark = 0
        self.results = {}             # step -> "PASS" / "FAIL" / "SKIP"

    # ---- reporting
    def say(self, text=""):
        self.out(text)

    def check(self, ok, what, raw=None, detail=None):
        self.n += 1
        label = f"{self.step_no}.{self.n}"
        if ok is None:
            self.warns += 1
            self.say(f"WARN  {label} {what}")
        elif ok:
            self.say(f"PASS  {label} {what}")
        else:
            self.fails += 1
            self.say(f"FAIL  {label} {what}")
        self.checks += 1
        if ok is not True and (raw is not None or detail):
            if detail:
                self.say(f"          {detail}")
            for r in (raw if isinstance(raw, (list, tuple)) and raw and hasattr(raw[0], "raw") else [raw]):
                if r is not None:
                    self.say(f"          bytes: {hexs(r)}")

    def info(self, text):
        self.say(f"      . {text}")

    # ---- transport
    def send(self, frame):
        if len(frame) > 4 and frame[4] == PING:
            raise AssertionError("a controller must never send PING (0x01)")
        self.last_tx_t = self.link.now()
        self.link.send(frame)
        if self.verbose:
            self.say(f"      TX {hexs(frame, None)}")

    def pump(self):
        for t, raw in self.link.poll():
            if not raw or raw[0] != 0xF0 or not is_openrig(raw):
                self.foreign += 1            # channel messages and other makers' SysEx: ignored by the spec
                continue
            probs = frame_problems(raw)
            rx = Rx(t, raw, frame_cmd(raw), frame_payload(raw), probs)
            if probs:
                self.problems.append((rx, "; ".join(probs)))
            if self.verbose:
                self.say(f"      RX {hexs(raw, None)}")
            self.rx.append(rx)

    def _stash_errors(self, frames):
        self.errors_seen.extend(r for r in frames if r.cmd == ERROR)

    def flush(self):
        self.pump()
        self._stash_errors(self.rx)
        self.rx = []

    def wait(self, pred, timeout):
        end = self.link.now() + timeout
        while True:
            self.pump()
            for i, r in enumerate(self.rx):
                if pred(r):
                    return self.rx.pop(i)
            if self.link.now() >= end:
                return None
            self.link.sleep(0.002)

    def collect(self, dur, keepalive=None):
        """Let `dur` seconds pass and return every frame that arrived. keepalive=streams sends
        SUBSCRIBE <streams> whenever 1 s has passed since the last transmission."""
        end = self.link.now() + dur
        while True:
            now = self.link.now()
            if keepalive is not None and now - self.last_tx_t >= 1.0:
                self.send(subscribe(keepalive))
            self.pump()
            if now >= end:
                break
            self.link.sleep(0.005)
        got, self.rx = self.rx, []
        self._stash_errors(got)
        return got

    def request(self, frame, cmd, timeout=1.0):
        self.flush()
        t0 = self.link.now()
        self.send(frame)
        r = self.wait(lambda x: x.cmd == cmd, timeout)
        return r, (None if r is None else r.t - t0)

    def get(self, frame, cmd, parser, label, timeout=1.0):
        r, dt = self.request(frame, cmd, timeout)
        if r is None:
            raise StepAbort(f"no {label} within {timeout * 1000:.0f} ms of {hexs(frame)}")
        try:
            return r, parser(r.payload), dt
        except ProtoError as e:
            raise StepAbort(f"{label} unreadable: {e}", r)

    def get_params(self):
        r, v, dt = self.get(params_get(), PARAMS, parse_params, "PARAMS")
        return r, v

    def get_presets(self):
        r, v, dt = self.get(presets_get(), PRESETS, parse_presets, "PRESETS")
        return r, v

    def get_blocks(self):
        r, v, dt = self.get(blocks_get(), BLOCKS, parse_blocks, "BLOCKS")
        return r, v

    # ---- session
    def ensure_session(self):
        if self.hello_reply is None:
            r, dt = self.request(hello(0, 0, "probe"), HELLO_REPLY, 0.5)
            if r is None:
                raise StepAbort("no HELLO_REPLY within 500 ms: firmware older than the controller profile, or another host has the pedal")
            try:
                self.hello_reply = parse_hello_reply(r.payload)
            except ProtoError as e:
                raise StepAbort(f"HELLO_REPLY unreadable: {e}", r)
        self.ensure_baseline()

    def ensure_baseline(self):
        if self.base is None:
            _, params = self.get_params()
            _, presets = self.get_presets()
            _, blocks = self.get_blocks()
            self.base = Base(params, presets, blocks)

    def base_vol(self):
        return self.base.params.values[VOLUME - FIRST_PARAM]

    # ---- steps
    def begin(self, n, title):
        self.step_no, self.n = n, 0
        self._fails_at_start = self.fails
        self._problems_mark = len(self.problems)
        self.errors_seen = []
        self.flush()
        self.errors_seen = []
        self.say("")
        self.say(f"[{n}] {title}")

    def end(self, with_hygiene=True):
        if with_hygiene:
            self.pump()
            self._stash_errors(self.rx)
            self.rx = []
            new = self.problems[self._problems_mark:]
            errs = self.errors_seen
            self.check(not new and not errs,
                       "every pedal frame well-formed (F7, 7-bit, <512) and no unexpected ERROR"
                       if not (new or errs) else
                       "every pedal frame well-formed (F7, 7-bit, <512) and no unexpected ERROR: "
                       + "; ".join([f"bad frame ({t})" for _, t in new]
                                   + [f"ERROR cmd 0x{r.payload[0]:02X} code {r.payload[1]}" if len(r.payload) > 1 else "short ERROR" for r in errs]),
                       [r for r, _ in new] + errs)

    def run_step(self, n, title, fn, hygiene=True):
        self.begin(n, title)
        status = "PASS"
        try:
            fn(self)
        except StepAbort as e:
            self.check(False, str(e), e.raw)
        except Skip as e:
            self.say(f"SKIP  {n} {e}")
            status = "SKIP"
        except KeyboardInterrupt:
            raise
        except Exception as e:
            self.check(False, f"step crashed: {type(e).__name__}: {e}")
            self.say("          " + traceback.format_exc().strip().splitlines()[-3].strip())
        if status != "SKIP":
            try:
                self.end(hygiene)
            except Exception as e:
                self.check(False, f"end-of-step check crashed: {e}")
        if status != "SKIP" and self.fails > self._fails_at_start:
            status = "FAIL"
        self.results[n] = status


def by_cmd(c):
    return lambda r: r.cmd == c


def show(p, verdicts, raw):
    for ok, text in verdicts:
        p.check(ok, text, raw if ok is False else None)


# --------------------------------------------------------------------------------------------
# Steps
# --------------------------------------------------------------------------------------------

STEPS = {}


def step(n, title, hygiene=True):
    def deco(fn):
        STEPS[n] = (title, fn, hygiene)
        return fn
    return deco


@step(1, "HELLO as controller -> HELLO_REPLY")
def step1(p):
    p.flush()
    t0 = p.link.now()
    frame = hello(0, 0, "probe")
    p.send(frame)
    r = p.wait(by_cmd(HELLO_REPLY), 0.5)
    if r is None:
        raise StepAbort(f"no HELLO_REPLY within 500 ms of {hexs(frame)}")
    p.check(True, f"HELLO_REPLY in {(r.t - t0) * 1000:.0f} ms (limit 500)")
    try:
        h = parse_hello_reply(r.payload)
    except ProtoError as e:
        raise StepAbort(f"HELLO_REPLY unreadable: {e}", r)
    p.hello_reply = h
    p.check(len(r.raw) >= 18, f"reply is at least 18 bytes (got {len(r.raw)})", r)
    show(p, verdicts_hello(h, 0, p.opts.get("fw", (1, 3, 46))), r)
    p.ensure_baseline()


@step(2, "Private command from a controller -> ERROR <cmd> 02")
def step2(p):
    p.ensure_session()
    cmd = p.opts.get("private_cmd", PRIVATE_CMD)
    p.flush()
    frame = sysex(cmd)
    p.send(frame)
    r = p.wait(lambda x: x.cmd == ERROR or x.cmd == PRIVATE_REPLY, 0.5)
    if r is None:
        raise StepAbort(f"no answer at all to private command 0x{cmd:02X} ({hexs(frame)}); expected ERROR 0x{cmd:02X} 02")
    if r.cmd != ERROR:
        p.check(False, f"private command 0x{cmd:02X} was executed for a controller (got normal reply 0x{r.cmd:02X}, expected ERROR)", r)
        return
    try:
        ecmd, code = parse_error(r.payload)
    except ProtoError as e:
        raise StepAbort(f"ERROR unreadable: {e}", r)
    p.check(ecmd == cmd and code == ERR_ROLE, f"ERROR names command 0x{cmd:02X} with code 2 (got cmd 0x{ecmd:02X} code {code})", r)
    more = p.collect(0.3)
    normal = [x for x in more if x.cmd not in (PARAM, PRESET)]
    p.check(not [x for x in normal if x.cmd != ERROR], "and no normal reply follows the ERROR", normal or None)
    p.check(not [x for x in more if x.cmd == ERROR], "exactly one ERROR for one command", [x for x in more if x.cmd == ERROR] or None)


@step(3, "Unknown command -> ERROR <cmd> 01; too-short public commands -> ERROR <cmd> 03")
def step3(p):
    p.ensure_session()
    unknown = p.opts.get("unknown_cmd", UNKNOWN_CMD)
    assert unknown not in SPEC_HOST_CMDS and unknown not in (PING, PRIVATE_CMD), "unknown command id collides with a known one"

    def expect_error(frame, cmd, code, what):
        p.flush()
        p.send(frame)
        r = p.wait(by_cmd(ERROR), 0.5)
        if r is None:
            p.check(False, f"{what}: no ERROR within 500 ms (sent {hexs(frame)})")
            return
        try:
            ecmd, ecode = parse_error(r.payload)
        except ProtoError as e:
            p.check(False, f"{what}: ERROR unreadable ({e})", r)
            return
        p.check(ecmd == cmd and ecode == code, f"{what}: ERROR 0x{cmd:02X} {code:02d} (got 0x{ecmd:02X} {ecode:02d})", r)
        extra = p.collect(0.15)
        p.check(not [x for x in extra if x.cmd not in (PARAM, PRESET)], f"{what}: nothing else answers", extra or None)

    expect_error(sysex(unknown), unknown, ERR_UNKNOWN, f"unknown command 0x{unknown:02X}")
    expect_error(sysex(unknown, 0x01, 0x02), unknown, ERR_UNKNOWN, f"unknown command 0x{unknown:02X} with payload")
    expect_error(sysex(SET_PARAM, 21), SET_PARAM, ERR_SHORT, "SET_PARAM with one payload byte")
    expect_error(sysex(SET_PARAM), SET_PARAM, ERR_SHORT, "SET_PARAM with no payload")
    expect_error(sysex(SELECT_PRESET), SELECT_PRESET, ERR_SHORT, "SELECT_PRESET with no payload")
    expect_error(sysex(SUBSCRIBE), SUBSCRIBE, ERR_SHORT, "SUBSCRIBE with no payload")
    expect_error(sysex(BLOCK_SET_ENABLE, 0), BLOCK_SET_ENABLE, ERR_SHORT, "BLOCK_SET_ENABLE with one payload byte")
    expect_error(sysex(BLOCK_SET_PARAM, 0, 0), BLOCK_SET_PARAM, ERR_SHORT, "BLOCK_SET_PARAM with two payload bytes")


@step(4, "PARAMS_GET -> PARAMS")
def step4(p):
    p.ensure_session()
    r, params, dt = p.get(params_get(), PARAMS, parse_params, "PARAMS")
    p.check(True, f"PARAMS in {dt * 1000:.0f} ms")
    show(p, verdicts_params(params, len(r.raw)), r)
    p.info("values: " + ", ".join(f"{i}={params.values[i - FIRST_PARAM]}" for i in range(FIRST_PARAM, FIRST_PARAM + len(params.values))))


@step(5, "PRESETS_GET -> PRESETS")
def step5(p):
    p.ensure_session()
    r, pr, dt = p.get(presets_get(), PRESETS, parse_presets, "PRESETS")
    p.check(True, f"PRESETS in {dt * 1000:.0f} ms")
    show(p, verdicts_presets(pr, len(r.raw), p.hello_reply), r)
    for i, rec in enumerate(pr.records):
        if rec.flags & 1:
            p.info(f"slot {i + 1:2d}{'*' if i == pr.active else ' '} {name_text(rec.name)!r}{' (unsaved edits)' if rec.flags & 2 else ''}")


@step(6, "BLOCKS_GET -> BLOCKS")
def step6(p):
    p.ensure_session()
    r, b, dt = p.get(blocks_get(), BLOCKS, parse_blocks, "BLOCKS")
    p.check(True, f"BLOCKS in {dt * 1000:.0f} ms")
    show(p, verdicts_blocks(b, len(r.raw)), r)
    for rec in b.records:
        cat = CATEGORIES.get(rec.cat, (f"cat {rec.cat}", 0))[0]
        p.info(f"id {rec.id:2d} {BLOCK_NAMES[rec.id] if rec.id < 14 else '?':10s} {'on ' if rec.flags & 1 else 'off'} {cat} model {rec.model} p={list(rec.p)}")
    if b.active != p.base.presets.active:
        p.check(None, f"BLOCKS active slot {b.active} differs from the slot at start ({p.base.presets.active})")


@step(7, "SET_PARAM Volume -> PARAMS_GET shows it; not echoed; restored")
def step7(p):
    p.ensure_session()
    vol0 = p.base_vol()
    vol1 = vol0 - 20 if vol0 >= 20 else vol0 + 20
    try:
        p.flush()
        p.send(set_param(VOLUME, vol1))
        seen = p.collect(0.15)
        echo = [r for r in seen if r.cmd == PARAM and r.payload[:1] == [VOLUME]]
        p.check(not echo, "SET_PARAM itself is not echoed back as PARAM 18", echo or None)
        r, now = p.get_params()
        p.check(now.values[VOLUME - FIRST_PARAM] == vol1,
                f"PARAMS_GET shows Volume {vol1} (was {vol0}; got {now.values[VOLUME - FIRST_PARAM]})", r)
        others = [d for d in params_diff(p.base.params, now) if d[0] != VOLUME]
        p.check(not others, "no other parameter changed" + (f": {others}" if others else ""), r if others else None)
    finally:
        p.send(set_param(VOLUME, vol0))
        p.collect(0.1)
    r, back = p.get_params()
    p.check(back.values[VOLUME - FIRST_PARAM] == vol0, f"Volume restored to {vol0}", r)


def _filled(presets):
    return [i for i, r in enumerate(presets.records) if r.flags & 1]


@step(8, "SELECT_PRESET -> PARAMS then BLOCKS unasked; empty slot ignored; back to the start")
def step8(p):
    p.ensure_session()
    pres = p.base.presets
    act = pres.active
    filled = [s for s in _filled(pres) if s != act]
    if not filled:
        raise Skip("needs a second filled slot on the pedal")
    if pres.records[act].flags & 2 and not p.opts.get("allow_discard"):
        raise Skip("the active preset has unsaved edits; switching away might lose them (use --allow-discard)")
    target = next((s for s in filled if s > act), filled[0])
    empty = [i for i, r in enumerate(pres.records) if not r.flags & 1]

    if empty:
        e = empty[0]
        p.flush()
        p.send(select_preset(e))
        seen = p.collect(0.5)
        p.check(not [r for r in seen if r.cmd in (PARAMS, BLOCKS, ERROR)],
                f"SELECT_PRESET of the empty slot {e + 1} does nothing (no reply)", seen or None)
        r, now = p.get_presets()
        p.check(now.active == act, f"active slot is still {act + 1} (got {now.active + 1})", r)

    def switch(slot, what):
        p.flush()
        t0 = p.link.now()
        p.send(select_preset(slot))
        got = {}
        end = t0 + 1.0
        while p.link.now() < end and not (PARAMS in got and BLOCKS in got):
            r = p.wait(lambda x: x.cmd in (PARAMS, BLOCKS) and x.cmd not in got, 0.05)
            if r is not None:
                got[r.cmd] = r
        for cmd, label in ((PARAMS, "PARAMS"), (BLOCKS, "BLOCKS")):
            p.check(cmd in got, f"{what}: {label} arrives unasked within 1 s"
                    + (f" ({(got[cmd].t - t0) * 1000:.0f} ms)" if cmd in got else ""))
        if PARAMS in got and BLOCKS in got:
            p.check(got[PARAMS].t <= got[BLOCKS].t, f"{what}: PARAMS comes before BLOCKS", [got[PARAMS], got[BLOCKS]])
        if PARAMS not in got or BLOCKS not in got:
            return None, None
        try:
            pa, bl = parse_params(got[PARAMS].payload), parse_blocks(got[BLOCKS].payload)
        except ProtoError as e:
            raise StepAbort(f"{what}: {e}", got[BLOCKS])
        p.check(pa.first == FIRST_PARAM and pa.count == N_PARAMS and len(pa.values) == N_PARAMS, f"{what}: the PARAMS is a full 23-value message", got[PARAMS])
        p.check(bl.count == 14 and bl.active == slot, f"{what}: BLOCKS reports active slot {slot + 1} (got {bl.active + 1}, count {bl.count})", got[BLOCKS])
        pr = [r for r in p.collect(0.1) if r.cmd == PRESET]
        if pr:
            p.check(None, f"{what}: pedal also sent PRESET {pr[0].payload[:1]} (host's own change; spec says only PARAMS+BLOCKS follow)", pr)
        return pa, bl

    try:
        switch(target, f"to slot {target + 1}")
        r, now = p.get_presets()
        p.check(now.active == target, f"PRESETS reports slot {target + 1} active (got {now.active + 1})", r)
    finally:
        pa, bl = switch(act, f"back to slot {act + 1}")
    if pa is not None and bl is not None:
        pd = params_diff(p.base.params, pa)
        bd = blocks_diff(p.base.blocks, bl)
        p.check(not pd and not bd, "the original slot comes back with its original parameters and blocks"
                + (f": params {pd}, blocks {bd}" if pd or bd else ""))
    r, now = p.get_presets()
    p.check(now.active == act, f"PRESETS reports the original slot {act + 1} active again (got {now.active + 1})", r)


def pick_block(blocks, forced=None):
    recs = {r.id: r for r in blocks.records}
    if forced is not None:
        if forced not in recs:
            raise StepAbort(f"--block {forced} is not a block id")
        return recs[forced]
    cand = [r for r in blocks.records if r.id not in AMP_IDS + CAB_IDS and r.cat not in DANGEROUS_TOGGLE_CATS]
    cand.sort(key=lambda r: (not r.flags & 1, r.id))          # prefer one that is on: off, then on again
    if not cand:
        raise Skip("no general block that is safe to toggle")
    return cand[0]


@step(9, "BLOCK_SET_ENABLE -> BLOCKS_GET reflects it; not echoed; restored")
def step9(p):
    p.ensure_session()
    blk = pick_block(p.base.blocks, p.opts.get("block"))
    was = bool(blk.flags & 1)
    p.info(f"toggling block {blk.id} ({BLOCK_NAMES[blk.id]}, {CATEGORIES.get(blk.cat, ('cat %d' % blk.cat,))[0]}), now {'on' if was else 'off'}")
    try:
        p.flush()
        p.send(block_set_enable(blk.id, not was))
        seen = p.collect(0.15)
        echo = [r for r in seen if r.cmd == BLOCK]
        p.check(not echo, "the host's own change is not echoed back as BLOCK", echo or None)
        r, now = p.get_blocks()
        rec = next((x for x in now.records if x.id == blk.id), None)
        p.check(rec is not None and bool(rec.flags & 1) == (not was),
                f"BLOCKS_GET shows block {blk.id} {'off' if was else 'on'}", r)
        diffs = [d for d in blocks_diff(p.base.blocks, now) if d[0] != blk.id]
        p.check(not diffs, "no other block changed" + (f": {diffs}" if diffs else ""), r if diffs else None)
        same = rec is not None and (rec.cat, rec.model, rec.p) == (blk.cat, blk.model, blk.p)
        p.check(same, "the block's category, model and parameters are unchanged", r)
    finally:
        p.send(block_set_enable(blk.id, was))
        p.collect(0.1)
    r, back = p.get_blocks()
    p.check(not blocks_diff(p.base.blocks, back), f"block {blk.id} restored, all blocks as at the start", r)


@step(10, "SUBSCRIBE meters: ~25/s, stops ~5 s after the last keep-alive, stops at once on SUBSCRIBE 0")
def step10(p):
    p.ensure_session()
    p.flush()
    t0 = p.link.now()
    p.send(subscribe(STREAM_METERS))
    seen = p.collect(2.5, keepalive=STREAM_METERS)
    m = [r for r in seen if r.cmd == METERS]
    if not m:
        raise StepAbort("no METERS within 2.5 s of SUBSCRIBE 2", seen[:3] or None)
    p.check(m[0].t - t0 <= 0.5, f"first METERS {1000 * (m[0].t - t0):.0f} ms after SUBSCRIBE (limit 500)")
    rate = stream_rate([r.t for r in m])
    p.check(18 <= rate <= 32, f"METERS rate {rate:.1f}/s, expected about 25 (accepted 18-32), {len(m)} messages in 2.5 s")
    bad = []
    for r in m:
        try:
            bad += [v for v in verdicts_meters(parse_meters(r.payload)) if not v[0]]
        except ProtoError:
            bad.append((False, "short"))
    p.check(not bad, "every METERS has in/out dB7 values 0-127 (private extra bytes ignored)", m[0] if bad else None)
    p.check(not [r for r in seen if r.cmd == TUNER], "no TUNER while only meters are subscribed")

    # no keep-alives, and nothing else sent, for up to 7.5 s
    t_last_tx = p.last_tx_t
    quiet = p.collect(7.5)
    mt = [r.t for r in quiet if r.cmd == METERS]
    p.info(f"last keep-alive sent, then silence: {len(mt)} METERS followed")
    if mt:
        stop = mt[-1] - t_last_tx
        p.check(stop <= 6.5, f"METERS stop within ~5-6 s of the last keep-alive (last one {stop:.1f} s after it; limit 6.5)")
        if stop < 4.0:
            p.check(None, f"METERS stopped after only {stop:.1f} s; the spec says 5 s of silence")
    else:
        p.check(None, "METERS had already stopped before the silent window began")
    p.check(not [t for t in mt if t - t_last_tx > 7.0], "no METERS at all later than 7 s after the last keep-alive")

    # resubscribe after the timeout, then SUBSCRIBE 0
    p.flush()
    t1 = p.link.now()
    p.send(subscribe(STREAM_METERS))
    r = p.wait(by_cmd(METERS), 1.0)
    p.check(r is not None, "SUBSCRIBE after the timeout starts METERS again", None)
    p.collect(0.3, keepalive=STREAM_METERS)
    p.flush()
    ts = p.link.now()
    p.send(subscribe(0))
    after = p.collect(1.0)
    late = [x for x in after if x.cmd == METERS and x.t - ts > 0.25]
    p.check(not late, f"SUBSCRIBE 0 stops METERS at once (none later than 250 ms after it; {len(late)} late of "
            f"{len([x for x in after if x.cmd == METERS])} total)", late[:1] or None)

    # HELLO's own streams field
    p.flush()
    p.send(hello(0, STREAM_METERS, "probe"))
    got = p.collect(0.8)
    p.check(any(x.cmd == HELLO_REPLY for x in got) and any(x.cmd == METERS for x in got),
            "HELLO with streams=meters answers HELLO_REPLY and starts METERS", got[:2] or None)
    p.send(subscribe(0))
    p.collect(0.4)


@step(11, "Tuner: parameter 30 with the tuner stream -> TUNER active=1 at ~25/s; off -> one active=0")
def step11(p):
    p.ensure_session()
    tuner0 = p.base.params.values[TUNER_PARAM - FIRST_PARAM]
    try:
        p.send(subscribe(STREAM_TUNER))
        if tuner0 >= 64:
            p.info("the tuner was on at the start: switching it off first, back on at the end")
            p.send(set_param(TUNER_PARAM, 0))
        p.collect(0.6, keepalive=STREAM_TUNER)
        p.flush()
        p.send(set_param(TUNER_PARAM, 127))
        seen = p.collect(1.6, keepalive=STREAM_TUNER)
        tun = [r for r in seen if r.cmd == TUNER]
        if not tun:
            raise StepAbort("no TUNER within 1.6 s of SET_PARAM 30 = 127 with the tuner stream subscribed", seen[:3] or None)
        parsed = []
        for r in tun:
            try:
                parsed.append(parse_tuner(r.payload))
            except ProtoError:
                p.check(False, "a TUNER message is too short", r)
        p.check(all(t.active == 1 for t in parsed), "every TUNER while the tuner is on has active=1", tun[0])
        rate = stream_rate([r.t for r in tun])
        p.check(18 <= rate <= 32, f"TUNER rate {rate:.1f}/s, expected about 25 (accepted 18-32), {len(tun)} messages")
        bad = [v for t in parsed for v in verdicts_tuner(t) if not v[0]]
        p.check(not bad, "TUNER fields valid (bools 0/1, note 0-127, cents+64 0-127)", tun[0] if bad else None)
        p.check(not [r for r in seen if r.cmd == METERS], "no METERS while only the tuner is subscribed (SUBSCRIBE replaces the set)")
        p.check(not [r for r in seen if r.cmd == PARAM and r.payload[:1] == [TUNER_PARAM]], "SET_PARAM 30 is not echoed as PARAM 30")

        p.send(set_param(TUNER_PARAM, 0))
        off = p.collect(0.8, keepalive=STREAM_TUNER)
        seq = [(r, parse_tuner(r.payload)) for r in off if r.cmd == TUNER and len(r.payload) >= 4]
        zeros = [i for i, (r, t) in enumerate(seq) if t.active == 0]
        p.check(len(zeros) == 1, f"exactly one TUNER with active=0 when the tuner turns off (got {len(zeros)})", [r for r, _ in seq][-2:] or None)
        if zeros:
            after = [t for r, t in seq[zeros[0] + 1:]]
            p.check(not after, f"nothing from the TUNER stream after that active=0 ({len(after)} more)")
    finally:
        p.send(set_param(TUNER_PARAM, tuner0))
        p.collect(0.2, keepalive=STREAM_TUNER)
        p.send(subscribe(0))
        p.collect(0.3)


@step(12, "Extension rule: extra trailing bytes are ignored, not rejected")
def step12(p):
    p.ensure_session()
    r, dt = p.request(hello(0, 0, "probe", extra=[0x11, 0x22, 0x33]), HELLO_REPLY, 0.5)
    p.check(r is not None, "HELLO with 3 extra trailing bytes still gets HELLO_REPLY"
            + ("" if r is None else f" ({dt * 1000:.0f} ms)"))
    if r is not None:
        try:
            h = parse_hello_reply(r.payload)
            same = p.hello_reply is None or (h.slots, h.blocks, h.fw, h.features) == (
                p.hello_reply.slots, p.hello_reply.blocks, p.hello_reply.fw, p.hello_reply.features)
            p.check(h.role == 0 and same, "and it is the same reply as for the plain HELLO (role 0, same version, slots, blocks, features)", r)
        except ProtoError as e:
            p.check(False, f"reply unreadable: {e}", r)
    r, dt = p.request(params_get(extra=[0x01, 0x02]), PARAMS, 1.0)
    p.check(r is not None, "PARAMS_GET with 2 extra bytes still gets PARAMS")
    p.flush()
    p.send(subscribe(0, extra=[0x55]))
    seen = p.collect(0.3)
    p.check(not [x for x in seen if x.cmd == ERROR], "SUBSCRIBE with an extra byte is accepted (no ERROR)", seen or None)
    vol0 = p.base_vol()
    vol1 = vol0 - 20 if vol0 >= 20 else vol0 + 20
    try:
        p.send(set_param(VOLUME, vol1, extra=[0x66]))
        seen = p.collect(0.15)
        p.check(not [x for x in seen if x.cmd == ERROR], "SET_PARAM with an extra byte is not refused", seen or None)
        r, now = p.get_params()
        p.check(now.values[VOLUME - FIRST_PARAM] == vol1, f"and it is applied: Volume {vol1} (got {now.values[VOLUME - FIRST_PARAM]})", r)
    finally:
        p.send(set_param(VOLUME, vol0))
        p.collect(0.1)
    r, back = p.get_params()
    p.check(back.values[VOLUME - FIRST_PARAM] == vol0, f"Volume restored to {vol0}", r)


@step(13, "As an editor: HELLO role 1, then the private command gets its normal reply")
def step13(p):
    cmd = p.opts.get("private_cmd", PRIVATE_CMD)
    p.flush()
    frame = hello(1, 0, "probe")
    p.send(frame)
    r = p.wait(by_cmd(HELLO_REPLY), 0.5)
    if r is None:
        raise StepAbort(f"no HELLO_REPLY within 500 ms of {hexs(frame)} (role 1)")
    try:
        h = parse_hello_reply(r.payload)
    except ProtoError as e:
        raise StepAbort(f"HELLO_REPLY unreadable: {e}", r)
    p.check(h.role == 1, f"HELLO role 1 is granted (got role {h.role})", r)
    p.flush()
    probe = sysex(cmd)
    p.send(probe)
    r = p.wait(lambda x: x.cmd in (ERROR, PRIVATE_REPLY), 0.5)
    if r is None:
        raise StepAbort(f"no answer to private command 0x{cmd:02X} as an editor ({hexs(probe)})")
    p.check(r.cmd == PRIVATE_REPLY, f"private command 0x{cmd:02X} gets the normal reply 0x{PRIVATE_REPLY:02X}, not an ERROR"
            + ("" if r.cmd == PRIVATE_REPLY else f" (got ERROR {r.payload[:2]})"), r)
    more = p.collect(0.3)
    p.check(not [x for x in more if x.cmd == ERROR], "and no ERROR follows", more or None)
    p.info("session left as editor (role 1) so the OpenRig app keeps working")


# --------------------------------------------------------------------------------------------
# Leave the pedal as found, then run
# --------------------------------------------------------------------------------------------

def cleanup(p):
    """Put preset, parameters and block states back, then say whether the pedal is as found."""
    if p.base is None:
        return
    p.begin("C", "Pedal left exactly as found (preset, parameters, block states)")
    try:
        p.send(subscribe(0))
        p.collect(0.2)
        base = p.base
        r, pres = p.get_presets()
        if pres.active != base.presets.active:
            p.info(f"restoring slot {base.presets.active + 1}")
            p.send(select_preset(base.presets.active))
            p.collect(0.8)
        for attempt in range(2):
            r, par = p.get_params()
            pd = params_diff(base.params, par)
            for pid, want, _got in ((d[0], d[1], d[2]) for d in pd):
                p.send(set_param(pid, want))
            r2, blk = p.get_blocks()
            bd = blocks_diff(base.blocks, blk)
            for bid, field, want, _got in bd:
                if field == "on":
                    p.send(block_set_enable(bid, bool(want)))
                elif field == "params":
                    for i, v in enumerate(want):
                        p.send(block_set_param(bid, i, v))
            if not pd and not bd:
                break
            p.info(f"put back: params {pd}, blocks {bd}")
            p.collect(0.3)
        r, pres = p.get_presets()
        r, par = p.get_params()
        r2, blk = p.get_blocks()
        pd, bd = params_diff(base.params, par), blocks_diff(base.blocks, blk)
        p.check(pres.active == base.presets.active and not pd and not bd,
                f"slot {base.presets.active + 1} active, 23 parameters and 14 blocks as at the start"
                + ("" if not (pd or bd) else f": params {pd}, blocks {bd}"))
        was = bool(base.presets.records[base.presets.active].flags & 2)
        now = bool(pres.records[pres.active].flags & 2) if pres.active < 16 else False
        if now and not was:
            p.check(None, "the active preset now shows 'unsaved edits': our edits were put back, but the pedal still flags it "
                    "(autosave, if on, may also have written them to flash)")
    except StepAbort as e:
        p.check(False, f"could not verify the pedal was left as found: {e}", e.raw)
    except Exception as e:
        p.check(False, f"cleanup crashed: {type(e).__name__}: {e}")
    p.end(False)


def run(p, numbers):
    interrupted = False
    try:
        for n in sorted(x for x in numbers if x != 13 and x in STEPS):
            title, fn, hyg = STEPS[n]
            p.run_step(n, title, fn, hyg)
    except KeyboardInterrupt:
        interrupted = True
        p.say("\ninterrupted: restoring the pedal")
    finally:
        cleanup(p)
    if 13 in numbers and not interrupted:
        title, fn, hyg = STEPS[13]
        p.run_step(13, title, fn, hyg)
    p.say("")
    for n in sorted(p.results):
        p.say(f"  step {n:2d}: {p.results[n]}  {STEPS[n][0]}")
    p.say("")
    if p.foreign:
        p.say(f"  ({p.foreign} non-OpenRig messages were ignored, as the spec says)")
    p.say("ALL PASSED" if p.fails == 0 else f"{p.fails} FAILED")
    if p.warns:
        p.say(f"{p.warns} warning(s)")
    return p.fails


# --------------------------------------------------------------------------------------------
# Self-test: pure functions, and a software pedal written from the spec
# --------------------------------------------------------------------------------------------

class FakePedal:
    """A spec-following pedal for --selftest, on a virtual clock. `faults` break one rule each."""

    def __init__(self, faults=()):
        self.faults = set(faults)
        self.role = None
        self.subs, self.sub_t = 0, -1e9
        self.next_stream = 0.0
        self.heap, self.seq = [], 0
        self.fw = (1, 3, 46)
        filled = {0: "Clean Fender", 2: "Crunch Plexi", 3: "Lead Tone", 5: "Bass Amp", 9: "Ambient Wash"}
        self.names = [filled.get(i, "") for i in range(16)]
        self.stored_params = {s: self._params_for(s) for s in range(16)}
        self.stored_blocks = {s: self._blocks_for(s) for s in range(16)}
        self.order = [0, 1, 2, 3, 4, 5, 6, 12, 13, 7, 8, 9, 10, 11]
        self.active = 3
        self.params, self.blocks = dict(self.stored_params[3]), {k: list(v) for k, v in self.stored_blocks[3].items()}
        self.dirty = False
        self.tuner = False
        self.private_runs = 0

    @staticmethod
    def _params_for(s):
        v = {14: 64 + s, 15: 64, 16: 60, 17: 70, 18: 90 - s, 19: 0, 20: 0, 21: s % 8, 22: 0, 23: 127, 24: 0,
             25: 64, 26: 0, 27: 0, 28: 1, 29: 127, 30: 0, 31: 127, 32: 127, 33: 0, 34: 0, 35: 3, 36: 0}
        return v

    @staticmethod
    def _blocks_for(s):
        cats = {0: (1, 0), 1: (2, 2), 2: (3, 0), 3: (32, 0), 4: (32, 0), 5: (4, 0), 6: (6, 0), 7: (9, 0),
                8: (10, 1), 9: (8, 0), 10: (5, 3), 11: (7, 2), 12: (33, 1), 13: (33, 0)}
        on = {0, 2, 3, 5, 7, 8, 12}
        return {i: [(1 if i in on else 0) | 2, c, m, 10 + i, 20, 30, 40 + s] for i, (c, m) in cats.items()}

    # ---- plumbing
    def emit(self, t, frame):
        self.seq += 1
        heapq.heappush(self.heap, (t, self.seq, frame))

    def due(self, t):
        out = []
        while self.heap and self.heap[0][0] <= t:
            tt, _, f = heapq.heappop(self.heap)
            out.append((tt, f))
        return out

    def advance(self, t_to):
        while self.next_stream <= t_to:
            ts = self.next_stream
            self.next_stream += 0.04
            live = ts - self.sub_t <= 5.0 or "meters_never_stop" in self.faults
            if live and self.subs & STREAM_METERS:
                self.emit(ts, sysex(METERS, 70, 60, 1, 2))
            if live and self.subs & STREAM_TUNER and self.tuner:
                self.emit(ts, sysex(TUNER, 1, 69, 64, 0))

    # ---- messages out
    def params_frame(self):
        return sysex(PARAMS, FIRST_PARAM, N_PARAMS, *[self.params[i] for i in range(14, 37)])

    def blocks_frame(self):
        recs = []
        for i in self.order:
            recs += [i, *self.blocks[i]]
        if "duplicate_block_id" in self.faults:
            recs[8] = recs[0]
        return sysex(BLOCKS, self.active, 14, *recs)

    def presets_frame(self):
        body = []
        for i, name in enumerate(self.names):
            flags = (1 if name else 0) | (2 if self.dirty and i == self.active else 0)
            nb = [ord(c) for c in name]
            if "bad_name_char" in self.faults and name == "Crunch Plexi":
                nb[2] = 0x05
            body += [flags, len(nb), *nb]
        return sysex(PRESETS, self.active, 16, *body)

    # ---- messages in
    def handle(self, raw, t):
        if raw[:4] != H or raw[-1] != EOX or len(raw) < 6:
            return
        cmd, pl = raw[4], raw[5:-1]
        at = t + 0.004

        def reply(c, *body):
            self.emit(at, sysex(c, *body))

        def err(code):
            reply(ERROR, cmd, code)

        def short(n):
            if len(pl) < n:
                if "short_silent" not in self.faults:
                    err(ERR_SHORT)
                return True
            return False

        if cmd == HELLO:
            if len(pl) < 5 or len(pl) < 5 + pl[4]:
                return err(ERR_SHORT)
            if "hello_ext_reject" in self.faults and len(pl) > 5 + pl[4]:
                return err(ERR_SHORT)
            role = 1 if pl[2] == 1 and "editor_denied" not in self.faults else 0
            self.role, self.subs, self.sub_t = role, pl[3] & 7, t
            reply(HELLO_REPLY, 1, 0, role, *self.fw, 16, self.active, 14, 0x1F, 0x00, 1)
        elif cmd == SUBSCRIBE:
            if short(1):
                return
            self.subs, self.sub_t = pl[0] & 7, t
        elif cmd == SET_PARAM:
            if short(2):
                return
            if pl[0] in self.params:
                self.params[pl[0]] = pl[1]
                self.dirty = True
                if pl[0] == TUNER_PARAM:
                    on = pl[1] >= 64
                    if self.tuner and not on and self.subs & STREAM_TUNER and "tuner_no_off" not in self.faults:
                        reply(TUNER, 0, 0, 64, 0)
                        if "tuner_off_twice" in self.faults:
                            reply(TUNER, 0, 0, 64, 0)
                    self.tuner = on
                if "echo_set_param" in self.faults:
                    reply(PARAM, pl[0], pl[1])
        elif cmd == SELECT_PRESET:
            if short(1):
                return
            s = pl[0]
            if s < 16 and self.names[s]:
                self.active = s
                self.params = dict(self.stored_params[s])
                self.blocks = {k: list(v) for k, v in self.stored_blocks[s].items()}
                self.dirty = False
                late = 1.5 if "select_late" in self.faults else 0.0
                self.emit(t + 0.03 + late, self.params_frame())
                if "no_blocks_after_select" not in self.faults:
                    self.emit(t + 0.05 + late, self.blocks_frame())
        elif cmd == PARAMS_GET:
            reply(PARAMS, *self.params_frame()[5:-1])
        elif cmd == PRESETS_GET:
            reply(PRESETS, *self.presets_frame()[5:-1])
        elif cmd == BLOCKS_GET:
            reply(BLOCKS, *self.blocks_frame()[5:-1])
        elif cmd == BLOCK_SET_ENABLE:
            if short(2):
                return
            if pl[0] in self.blocks:
                self.blocks[pl[0]][0] = (self.blocks[pl[0]][0] & ~1) | (1 if pl[1] else 0)
                self.dirty = True
        elif cmd == BLOCK_SET_PARAM:
            if short(3):
                return
            if pl[0] in self.blocks and pl[1] < 4:
                self.blocks[pl[0]][3 + pl[1]] = pl[2]
        elif cmd == LOOPER:
            short(1)
        elif cmd == PRIVATE_CMD:
            if self.role == 1 or "private_allowed" in self.faults:
                self.private_runs += 1
                reply(PRIVATE_REPLY, 0)
            else:
                err(ERR_ROLE)
                if "private_also_replies" in self.faults:
                    reply(PRIVATE_REPLY, 0)
        elif "unknown_silent" not in self.faults:
            err(ERR_UNKNOWN)


class VirtualLink:
    def __init__(self, fake):
        self.fake, self.t = fake, 0.0

    def now(self):
        return self.t

    def sleep(self, s):
        self.t += s
        self.fake.advance(self.t)

    def send(self, frame):
        self.fake.handle(list(frame), self.t)

    def poll(self):
        return self.fake.due(self.t)


def selftest_run(faults=(), opts=None):
    fake = FakePedal(faults)
    lines = []
    p = Probe(VirtualLink(fake), out=lines.append, opts=opts or {})
    run(p, set(range(1, 14)))
    return p, fake, lines


def run_selftest():
    bad = []

    def t(cond, what):
        if not cond:
            bad.append(what)
            print("SELFTEST FAIL " + what)

    # builders against the spec's own examples
    t(hello(0, 5, "TonexCtrl 2") == [0xF0, 0x7D, 0x4E, 0x32, 0x28, 1, 0, 0, 5, 11, 0x54, 0x6F, 0x6E, 0x65, 0x78, 0x43,
                                      0x74, 0x72, 0x6C, 0x20, 0x32, 0xF7], "HELLO matches the spec example")
    t(set_param(18, 80) == H + [0x26, 0x12, 0x50, 0xF7], "SET_PARAM Volume 80 matches the spec example")
    t(select_preset(5) == H + [0x27, 5, 0xF7], "SELECT_PRESET 5 matches the spec example")
    t(subscribe(5) == H + [0x29, 5, 0xF7], "SUBSCRIBE matches the spec example")
    t(params_get() == H + [0x2D, 0xF7] and presets_get() == H + [0x2A, 0xF7] and blocks_get() == H + [0x2C, 0xF7],
      "the three GET messages")
    t(block_set_enable(3, True) == H + [0x31, 3, 1, 0xF7] and block_set_param(3, 2, 99) == H + [0x30, 3, 2, 99, 0xF7],
      "block builders")
    t(hello(0, 0, "p", extra=[1, 2, 3])[-4:] == [1, 2, 3, 0xF7], "HELLO extra bytes go after the name")
    for bad_call in (lambda: sysex(0x26, 0x80), lambda: hello(0, 0, "x" * 17), lambda: set_param(18, 128)):
        try:
            bad_call()
            t(False, "8-bit byte / long name rejected")
        except ValueError:
            pass
    t(len(hello(0, 0, "probe")) == 5 + 5 + 5 + 1, "HELLO 'probe' is 16 bytes")

    # parsers against the spec's example reply
    ex = [0x01, 0x00, 0x00, 0x01, 0x03, 0x2F, 0x10, 0x03, 0x0E, 0x1F, 0x00, 0x01]
    h = parse_hello_reply(ex)
    t(h == HelloReply(1, 0, 0, (1, 3, 47), 16, 3, 14, 0x1F, 1, []), "HELLO_REPLY example parses")
    t(parse_hello_reply(ex + [9, 9]).extra == [9, 9], "HELLO_REPLY trailing bytes tolerated")
    t(all(ok for ok, _ in verdicts_hello(h, 0, (1, 3, 47))), "example reply passes the HELLO verdicts")
    t(not all(ok for ok, _ in verdicts_hello(h, 0, (1, 3, 46))), "wrong firmware version is caught")
    t(any(ok is False for ok, _ in verdicts_hello(h._replace(features=0x3F), 0, (1, 3, 47))), "reserved feature bit is caught")
    t(parse_error([0x22, 2]) == (0x22, 2), "ERROR parses")
    for fn, what in ((parse_hello_reply, "HELLO_REPLY"), (parse_params, "PARAMS"), (parse_presets, "PRESETS"),
                     (parse_blocks, "BLOCKS"), (parse_tuner, "TUNER"), (parse_meters, "METERS"), (parse_error, "ERROR")):
        try:
            fn([])
            t(False, f"{what} refuses an empty payload")
        except ProtoError:
            pass
    pr = parse_params([14, 23] + [v % 8 for v in range(23)])
    t(pr.first == 14 and pr.count == 23 and len(pr.values) == 23 and not pr.trailing, "PARAMS parses")
    t(all(ok is not False for ok, _ in verdicts_params(pr, 31)), "good PARAMS passes")
    t(any(ok is False for ok, _ in verdicts_params(parse_params([14, 23] + [200] * 23), 31)), "value over 127 caught")
    t(any(ok is False for ok, _ in verdicts_params(parse_params([14, 22] + [0] * 22), 30)), "count 22 caught")
    t(any(ok is False for ok, _ in verdicts_params(parse_params([14, 23] + [0] * 7 + [99] + [0] * 15), 31)),
      "colour 99 (table says 0-7) caught")
    # presets
    body = [3, 16]
    for i in range(16):
        nm = [ord(c) for c in ("Lead" if i in (0, 3) else "")]
        body += [1 if nm else 0, len(nm), *nm]
    pp = parse_presets(body)
    t(pp.active == 3 and len(pp.records) == 16 and name_text(pp.records[0].name) == "Lead", "PRESETS parses")
    t(all(ok is not False for ok, _ in verdicts_presets(pp, len(body) + 6, h)), "good PRESETS passes")
    t(any(ok is False for ok, _ in verdicts_presets(pp, len(body) + 8, h)), "PRESETS with stray byte caught")
    try:
        parse_presets(body[:10])
        t(False, "truncated PRESETS raises")
    except ProtoError:
        pass
    # blocks
    recs = []
    for i in range(14):
        cat = 32 if i in AMP_IDS else 33 if i in CAB_IDS else 1
        recs += [i, 3, cat, 0, 1, 2, 3, 4]
    bb = parse_blocks([3, 14] + recs)
    t(all(ok is not False for ok, _ in verdicts_blocks(bb, 120)), "good BLOCKS passes")
    dup = parse_blocks([3, 14] + recs[:8] + recs[:8] + recs[16:])
    t(any(ok is False for ok, _ in verdicts_blocks(dup, 120)), "duplicate block id caught")
    cat99 = recs[:]
    cat99[2] = 99
    t(any(ok is False for ok, _ in verdicts_blocks(parse_blocks([3, 14] + cat99), 120)), "unknown category caught")
    m99 = recs[:]
    m99[3] = 9
    t(any(ok is False for ok, _ in verdicts_blocks(parse_blocks([3, 14] + m99), 120)), "model outside table caught")
    try:
        parse_blocks([3, 14] + recs[:-3])
        t(False, "truncated BLOCKS raises")
    except ProtoError:
        pass
    t(parse_block(recs[:8]).id == 0 and parse_tuner([1, 69, 64, 0]) == TunerMsg(1, 69, 64, 0)
      and parse_meters([70, 60, 1]).extra == [1], "BLOCK, TUNER, METERS parse")
    t(parse_param_report([15, 64]) == (15, 64), "PARAM report parses")
    # misc pure helpers
    t(frame_problems(H + [0x77, 1, 0xF7]) == [] and frame_problems(H + [0x77, 0x90, 0xF7]) != []
      and frame_problems(H + [0x77, 1]) != [], "frame_problems")
    t(is_openrig(H + [0x65, 0xF7]) and not is_openrig([0xF0, 0x41, 0x10, 0x00, 0x01]), "foreign SysEx is told apart")
    t(abs(stream_rate([i * 0.04 for i in range(50)]) - 25) < 1e-6 and stream_rate([0.0]) == 0.0, "stream_rate")
    t(parse_steps_arg("1,3-5, 9") == {1, 3, 4, 5, 9}, "--only parsing")
    t(UNKNOWN_CMD not in SPEC_HOST_CMDS | SPEC_PEDAL_CMDS | {PING, PRIVATE_CMD, PRIVATE_REPLY, 0x7D}
      and 0x7E <= 0x7F, "the unknown command id is not used by the spec or the private probe")
    t(params_diff(Params(14, 3, [1, 2, 3], []), Params(14, 3, [1, 9, 3], [])) == [(15, 2, 9)], "params_diff")
    t(not blocks_diff(bb, bb) and blocks_diff(bb, parse_blocks([3, 14] + [recs[0], 2] + recs[2:]))[0][:2] == (0, "on"), "blocks_diff")
    t(hexs(H + [0x10], 3) == "F0 7D 4E ... (5 bytes)", "hexs truncation")

    # the whole script against a software pedal that follows the spec
    p, fake, lines = selftest_run()
    t(p.fails == 0 and p.warns <= 1 and all(s == "PASS" for s in p.results.values()) and len(p.results) == 13,
      "all 13 steps pass against the spec-following software pedal"
      + ("" if p.fails == 0 else "\n" + "\n".join(l for l in lines if l.startswith(("FAIL", "WARN", "SKIP")))))
    t(fake.active == 3 and fake.params == fake.stored_params[3] and fake.role == 1 and not fake.tuner
      and fake.private_runs == 1, "the software pedal ends as found, as an editor, private command run once (step 13)")
    t(p.last_tx_t > 0 and not p.problems, "no malformed frames in the self-test run")
    # --only and the empty-slot / skip handling
    fake2 = FakePedal()
    pp2 = Probe(VirtualLink(fake2), out=lambda s: None)
    run(pp2, {7})
    t(pp2.fails == 0 and set(pp2.results) == {7}, "--only 7 runs just step 7 (and puts things back)")
    fk = FakePedal()
    fk.names = [n if i == 3 else "" for i, n in enumerate(fk.names)]
    pp3 = Probe(VirtualLink(fk), out=lambda s: None)
    run(pp3, {8})
    t(pp3.results.get(8) == "SKIP" and pp3.fails == 0, "step 8 skips when there is no second preset")

    # each fault must make exactly the step that covers it fail
    faults = {"echo_set_param": 7, "private_allowed": 2, "private_also_replies": 2, "short_silent": 3,
              "unknown_silent": 3, "hello_ext_reject": 12, "meters_never_stop": 10,
              "no_blocks_after_select": 8, "select_late": 8, "tuner_no_off": 11, "tuner_off_twice": 11,
              "editor_denied": 13, "bad_name_char": 5, "duplicate_block_id": 6}
    for fault, want in faults.items():
        pf, fk, lines = selftest_run([fault])
        failed = {n for n, s in pf.results.items() if s == "FAIL"}
        t(want in failed, f"fault '{fault}' is caught by step {want} (failed steps: {sorted(failed)})")
        t(failed <= {want} or fault in ("duplicate_block_id", "echo_set_param"),
          f"fault '{fault}' fails only step {want} (failed steps: {sorted(failed)})")
    print(f"\nselftest: {'ALL OK' if not bad else f'{len(bad)} FAILED'}"
          f" ({len(faults)} fault injections, 13 steps, parsers and builders)")
    return len(bad)


# --------------------------------------------------------------------------------------------

def main(argv=None):
    ap = argparse.ArgumentParser(description="ToneX One controller-protocol (SysEx v1) hardware probe")
    ap.add_argument("--port", help="MIDI port name part (or index); default 'ToneX One' then 'OpenRig'")
    ap.add_argument("--list", action="store_true", help="list MIDI ports and exit")
    ap.add_argument("--only", help="steps to run, e.g. 4,5,6 or 3-6")
    ap.add_argument("--selftest", action="store_true", help="no hardware: check builders, parsers, and the steps against a software pedal")
    ap.add_argument("--fw", default="1.3.46", help="firmware version step 1 expects (default 1.3.46)")
    ap.add_argument("--unknown-cmd", default=hex(UNKNOWN_CMD), help="command id used as 'unknown' in step 3")
    ap.add_argument("--private-cmd", default=hex(PRIVATE_CMD), help="private command id used in steps 2 and 13")
    ap.add_argument("--block", type=int, help="block id to toggle in step 9 (default: a safe general block)")
    ap.add_argument("--allow-discard", action="store_true", help="let step 8 switch away from a preset with unsaved edits")
    ap.add_argument("-v", "--verbose", action="store_true", help="print every message sent and received")
    a = ap.parse_args(argv)

    if a.selftest:
        return min(run_selftest(), 125)
    if a.list:
        list_ports()
        return 0
    try:
        fw = tuple(int(x) for x in a.fw.split("."))
        assert len(fw) == 3
    except Exception:
        ap.error("--fw must look like 1.3.46")
    numbers = parse_steps_arg(a.only) if a.only else set(STEPS)
    unknown = numbers - set(STEPS)
    if unknown:
        ap.error(f"no such step(s): {sorted(unknown)} (1-13)")
    opts = {"fw": fw, "unknown_cmd": int(a.unknown_cmd, 0), "private_cmd": int(a.private_cmd, 0),
            "block": a.block, "allow_discard": a.allow_discard}
    if a.verbose:
        HEX_LIMIT[0] = None

    (in_idx, in_name), (out_idx, out_name) = find_ports(a.port)
    print(f"MIDI in : {in_name}\nMIDI out: {out_name}")
    print("Controller-protocol probe. Close OpenRig first; the pedal is put back as found.")
    link = RealLink(in_idx, out_idx)
    try:
        p = Probe(link, verbose=a.verbose, opts=opts)
        fails = run(p, numbers)
    finally:
        link.close()
    return min(fails, 125)


if __name__ == "__main__":
    sys.exit(main())
