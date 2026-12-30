#!/usr/bin/env python3
"""Loads an impulse response (.wav) into the pedal's IR Reverb (Extended sub-model 8, conv_rev.h).

The IR goes to the pedal's RAM over SysEx 0x0F; it is not saved and is gone after a power cycle,
so load it again after each boot. Pick "IR Reverb (Convolution)" in an Extended FX block in OpenRig
(or pass --block) to hear it. Close OpenRig first: it holds the editor session.

    python fw/ir_reverb_upload.py hall.wav [--block 8] [--trim] [--gain-db 0] [--no-normalize]

Any WAV rate is resampled to 48 kHz; mono plays on both sides, more than two channels use the first
two. By default the IR is scaled so its energy (the louder channel's) is 1, which keeps the reverb
level close between IRs; the Level knob trims +-12 dB from there. Longer IRs than the pedal holds
(4 s on the TONEX Pedal, 2 s on the ToneX One) are cut with a 50 ms fade.

Needs: pip install python-rtmidi numpy
"""

import argparse
import struct
import sys
import time

import numpy as np
import rtmidi

H = [0xF0, 0x7D, 0x4E, 0x32]
CMD = 0x0F
REPLY = 0x3E         # pedal -> host 0x0F is PRESETS_PAGE
SUB_BEGIN, SUB_DATA, SUB_COMMIT, SUB_STATUS = 0, 1, 2, 3
STATES = {0: "empty", 1: "uploading", 2: "building", 3: "ready", 4: "no SDRAM", 5: "not loaded (RAM boot)"}
PER_MSG = 64          # samples per DATA message (fw main.c: n <= 64, SysEx buffer 320 B)
ACK_EVERY = 16        # DATA messages between acknowledged ones
SR = 48000
EXT_IR_REVERB = (1 << 3) | 5  # FX_MODEL_IR_REVERB (fw fx.h): the same model byte in every slot


def read_wav(path):
    """(samples[frames, channels] float64, rate) for PCM 8/16/24/32-bit and float 32/64 WAVs."""
    data = open(path, "rb").read()
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        sys.exit(f"{path}: not a RIFF/WAVE file")
    pos, fmt, raw = 12, None, None
    while pos + 8 <= len(data):
        cid, size = data[pos:pos + 4], struct.unpack_from("<I", data, pos + 4)[0]
        body = data[pos + 8:pos + 8 + size]
        if cid == b"fmt ":
            tag, ch, rate, _, _, bits = struct.unpack_from("<HHIIHH", body)
            if tag == 0xFFFE and len(body) >= 26:
                tag = struct.unpack_from("<H", body, 24)[0]
            fmt = (tag, ch, rate, bits)
        elif cid == b"data":
            raw = body
        pos += 8 + size + (size & 1)
    if not fmt or raw is None:
        sys.exit(f"{path}: no fmt or data chunk")
    tag, ch, rate, bits = fmt
    if tag == 3 and bits in (32, 64):
        x = np.frombuffer(raw[:len(raw) // (bits // 8) * (bits // 8)], dtype="<f4" if bits == 32 else "<f8").astype(np.float64)
    elif tag == 1 and bits == 8:
        x = (np.frombuffer(raw, dtype=np.uint8).astype(np.float64) - 128.0) / 128.0
    elif tag == 1 and bits == 16:
        x = np.frombuffer(raw[:len(raw) // 2 * 2], dtype="<i2") / 32768.0
    elif tag == 1 and bits == 24:
        b = np.frombuffer(raw[:len(raw) // 3 * 3], dtype=np.uint8).reshape(-1, 3).astype(np.int32)
        v = b[:, 0] | (b[:, 1] << 8) | (b[:, 2] << 16)
        x = np.where(v >= 1 << 23, v - (1 << 24), v) / float(1 << 23)
    elif tag == 1 and bits == 32:
        x = np.frombuffer(raw[:len(raw) // 4 * 4], dtype="<i4") / float(1 << 31)
    else:
        sys.exit(f"{path}: unsupported WAV format (tag {tag}, {bits}-bit)")
    x = x[:len(x) // ch * ch].reshape(-1, ch)
    return x, rate


def resample(x, rate):
    """Band-limited FFT resampling to 48 kHz (the IR is zero-padded so nothing wraps round)."""
    if rate == SR:
        return x
    n = len(x)
    pad = n + n // 4 + 64
    m = int(round(pad * SR / rate))
    spec = np.fft.rfft(x, n=pad, axis=0)
    keep = min(spec.shape[0], m // 2 + 1)
    out = np.zeros((m // 2 + 1, x.shape[1]), dtype=complex)
    out[:keep] = spec[:keep]
    y = np.fft.irfft(out, n=m, axis=0) * (m / pad)
    return y[:int(round(n * SR / rate))]


def u21(v):
    return [v & 0x7F, (v >> 7) & 0x7F, (v >> 14) & 0x7F]


class Pedal:
    def __init__(self, needle):
        self.out, self.inp = rtmidi.MidiOut(), rtmidi.MidiIn()
        self.inp.ignore_types(sysex=False, timing=True, active_sense=True)
        port = None
        for i, name in enumerate(self.out.get_ports()):
            if any(n in name for n in needle):
                port = i
        if port is None:
            sys.exit(f"No MIDI port named like {needle} (ports: {self.out.get_ports()})")
        name = self.out.get_ports()[port]
        self.out.open_port(port)
        self.inp.open_port([i for i, n in enumerate(self.inp.get_ports()) if n == name][0])
        self.name = name
        self.send(H + [0x01, 0xF7])  # PING: makes this session the editor
        if not self.wait(0x41, 2.0):
            sys.exit(f"{name}: no PING reply (is OpenRig open? close it first)")

    def send(self, msg):
        self.out.send_message(msg)

    def wait(self, cmd, timeout, sub=None):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            m = self.inp.get_message()
            if not m:
                time.sleep(0.0005)
                continue
            b = m[0]
            if b[:4] == H and len(b) > 5 and b[4] == cmd and (sub is None or b[5] == sub):
                return b
            if b[:4] == H and len(b) > 6 and b[4] == 0x5F and b[5] == cmd:
                sys.exit(f"pedal refused command 0x{cmd:02X} (error {b[6]}): firmware without the IR Reverb?")
        return None

    def ir(self, sub, payload=(), timeout=2.0):
        self.send(H + [CMD, sub] + list(payload) + [0xF7])
        r = self.wait(REPLY, timeout, sub)
        if r is None:
            sys.exit(f"no reply to IR_REVERB sub {sub}: firmware without the IR Reverb?")
        return parse_status(r)


def parse_status(b):
    g = lambda i: b[i] | (b[i + 1] << 7) | (b[i + 2] << 14)
    return {"ok": b[6], "state": b[7], "channels": b[8], "len": g(9), "received": g(12), "max_len": g(15)}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("wav")
    ap.add_argument("--port", default="ToneX", help="MIDI port name to look for (default: ToneX)")
    ap.add_argument("--block", type=int, help="also switch this block (0..13, e.g. 8 = Reverb) to IR Reverb")
    ap.add_argument("--trim", action="store_true", help="drop silence before the IR starts (-60 dB)")
    ap.add_argument("--no-normalize", action="store_true", help="send the IR at its file level")
    ap.add_argument("--gain-db", type=float, default=0.0, help="extra gain after normalizing")
    a = ap.parse_args()

    x, rate = read_wav(a.wav)
    x = x[:, :2]
    x = resample(x, rate)
    if a.trim:
        thr = np.max(np.abs(x)) * 1e-3
        first = int(np.argmax(np.max(np.abs(x), axis=1) > thr))
        x = x[first:]
    if not a.no_normalize:
        energy = np.sqrt(np.max(np.sum(x * x, axis=0)))
        if energy > 0:
            x = x / energy
    x = x * 10 ** (a.gain_db / 20)
    peak = float(np.max(np.abs(x))) if len(x) else 0.0
    if peak > 0.999:
        print(f"note: peak {20 * np.log10(peak):+.1f} dBFS after normalizing, scaled to fit (the reverb will be quieter)")
        x = x * (0.999 / peak)

    p = Pedal([a.port])
    st = p.ir(SUB_STATUS)
    if st["state"] == 4:
        sys.exit("the pedal has no SDRAM room for the IR Reverb")
    if st["state"] == 5:
        sys.exit("the IR Reverb engine loads once the firmware is installed (a RAM boot leaves it out)")
    if len(x) > st["max_len"]:
        fade = min(2400, st["max_len"])
        x = x[:st["max_len"]].copy()
        x[-fade:] *= np.linspace(1.0, 0.0, fade)[:, None]
        print(f"note: IR cut to {st['max_len'] / SR:.2f} s (the pedal's limit)")
    n, ch = len(x), x.shape[1]
    if n == 0:
        sys.exit("empty IR")
    print(f"{p.name}: loading {a.wav} ({n} samples = {n / SR:.2f} s, {'stereo' if ch == 2 else 'mono'}, "
          f"from {rate} Hz)")
    q = np.clip(np.round(x * (1 << 27)), -(1 << 27) + 1, (1 << 27) - 1).astype(np.int64) & 0x0FFFFFFF

    st = p.ir(SUB_BEGIN, [ch] + u21(n))
    if not st["ok"]:
        sys.exit(f"BEGIN refused: {st}")
    t0 = time.monotonic()
    k = 0
    for c in range(ch):
        for off in range(0, n, PER_MSG):
            seg = q[off:off + PER_MSG, c]
            body = []
            for v in seg:
                v = int(v)
                body += [v & 0x7F, (v >> 7) & 0x7F, (v >> 14) & 0x7F, (v >> 21) & 0x7F]
            k += 1
            last = (c == ch - 1) and off + PER_MSG >= n
            ack = (k % ACK_EVERY == 0) or last
            p.send(H + [CMD, SUB_DATA, c] + u21(off) + [len(seg), 1 if ack else 0] + body + [0xF7])
            if ack:
                r = p.wait(REPLY, 2.0, SUB_DATA)
                if r is None or not parse_status(r)["ok"]:
                    sys.exit(f"DATA refused at channel {c} offset {off}: {r and parse_status(r)}")
        print(f"  channel {c + 1} sent")
    st = p.ir(SUB_COMMIT)
    if not st["ok"]:
        sys.exit(f"COMMIT refused (received {st['received']} of {n * ch}): {st}")
    while st["state"] == 2:
        time.sleep(0.1)
        st = p.ir(SUB_STATUS)
    print(f"  {STATES.get(st['state'], st['state'])} in {time.monotonic() - t0:.1f} s")
    if st["state"] != 3:
        sys.exit(1)
    if a.block is not None:
        p.send(H + [0x18, a.block & 0x0F, EXT_IR_REVERB, 0xF7])
        r = p.wait(0x1C, 2.0)
        print(f"  block {a.block} -> IR Reverb: {'ok' if r and r[6] == EXT_IR_REVERB else f'refused {r}'}")


if __name__ == "__main__":
    main()
