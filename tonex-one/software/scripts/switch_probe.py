"""Measures what a ToneX One preset switch sounds like at the output.

Feeds a steady 196 Hz tone into the pedal over USB re-amp, switches between two presets with
Program Change while recording the pedal's USB output, and plots the level (2 ms RMS) around
every switch. A clean switch shows: old level -> short dip -> new level. A bump above the old
level before the dip, or a step after the fade-in, is the bug being hunted.

OpenRig for ToneX One must be closed (it holds the MIDI port). Restores the original slot,
route and USB re-amp afterwards.

    python scripts/switch_probe.py --a 1 --b 0 --cycles 4 --out <folder>
Slots are 0-based (slot 02 "Dirty" = 1, slot 01 "Clean" = 0).

Record-only mode (app may stay open; switch presets in it while this records):
    python scripts/switch_probe.py --listen 90 --out <folder>
"""

import argparse
import json
import os
import sys
import threading
import time
import wave

import numpy as np
import rtmidi
import sounddevice as sd

RATE = 48_000
TONE_HZ = 196.0
TONE_AMP = 0.25  # about -12 dBFS
CC_ROUTE, CC_USB_REAMP = 20, 22
ROUTE_TO_CC = {0: 0, 1: 64, 2: 127}
NEEDLE = "ToneX One"
ENV_MS = 2.0


def find_port(midi, needle):
    for i, name in enumerate(midi.get_ports()):
        if needle in name:
            return i, name
    sys.exit(f"No MIDI port containing {needle!r}: {midi.get_ports()} (is OpenRig for ToneX One still open?)")


def find_device(kind, needle):
    wasapi = next(i for i, h in enumerate(sd.query_hostapis()) if "WASAPI" in h["name"])
    for i, d in enumerate(sd.query_devices()):
        if d["hostapi"] == wasapi and needle in d["name"] and d[f"max_{kind}_channels"] >= 2:
            return i, d["name"]
    sys.exit(f"No WASAPI {kind} device containing {needle!r}")


def ping(out, inp):
    while inp.get_message():
        pass
    out.send_message([0xF0, 0x7D, 0x4E, 0x32, 0x01, 0xF7])
    deadline = time.time() + 1.0
    while time.time() < deadline:
        m = inp.get_message()
        if m and len(m[0]) >= 23 and m[0][:5] == [0xF0, 0x7D, 0x4E, 0x32, 0x41]:
            b = m[0]
            return {"fw": f"{b[5]}.{b[6]}.{b[21]}", "slot": b[8], "volume_cc": b[17], "route_mode": b[19]}
        time.sleep(0.005)
    sys.exit("ToneX One did not answer the ping")


# Default chain order (Gate .. NAM1, CAB1, CAB2, EQ, Mod1, Mod2, Delay, Reverb), as block ids.
DEF_ORDER = [0, 1, 9, 10, 2, 4, 3, 12, 13, 5, 6, 11, 7, 8]


def write_test_preset(out, slot, volume_cc, amp=True):
    """Writes a stand-in preset to RAM only (SLOT_SET_STATE 0x35 never touches flash):
    NAM1 + built-in cab + Delay + Reverb, everything else off, at `volume_cc`."""
    fx = [[0, 0, 0, 0, 0, 0] for _ in range(14)]
    fx[3] = [1 if amp else 0, 0, 64, 64, 127, 0]  # NAM1 (off: the chain is linear end to end)
    fx[12] = [1, 1, 20, 100, 64, 0]    # CAB1: built-in 4x12
    fx[7] = [1, 0, 90, 60, 60, 72]     # Delay: tape, ~320 ms, feedback 60, mix 60
    fx[8] = [1, 0, 60, 90, 34, 96]     # Reverb: hall
    msg = [0xF0, 0x7D, 0x4E, 0x32, 0x35, slot & 0x0F, 64, 64, 64, 64, volume_cc & 0x7F, 1, 0]
    msg += DEF_ORDER
    for b in fx:
        msg += [v & 0x7F for v in b]
    msg.append(0xF7)
    out.send_message(msg)
    time.sleep(0.05)


def envelope(x, rate):
    n = int(rate * ENV_MS / 1000)
    frames = len(x) // n
    rms = np.sqrt(np.mean(x[: frames * n].reshape(frames, n) ** 2, axis=1))
    return 20 * np.log10(np.maximum(rms, 1e-7))


def analyse(sig, events, out_dir, post_s):
    env = envelope(sig, RATE)
    step = ENV_MS / 1000
    pre_s = 0.15
    rows = []
    curves = {}
    for ev in events:
        i0 = int(ev["t"] / step)
        a, b = i0 - int(pre_s / step), i0 + int(post_s / step)
        if a < 0 or b > len(env):
            continue
        w = env[a:b]
        t_ms = (np.arange(len(w)) * step - pre_s) * 1000
        pre = float(np.mean(w[(t_ms >= -150) & (t_ms < -20)]))
        post = float(np.mean(w[t_ms >= post_s * 1000 - 150]))
        early = w[(t_ms >= -20) & (t_ms < 200)]
        # Dip = where the crossfade bottoms out; look for a bump before it and a step after it.
        dip_i = int(np.argmin(early))
        before_dip = early[: dip_i + 1]
        bump = float(np.max(before_dip) - pre) if len(before_dip) else 0.0
        settle = w[(t_ms >= 60) & (t_ms < 200)]
        late_step = float(np.max(np.abs(settle - post))) if len(settle) else 0.0
        rows.append({
            "switch": ev["label"],
            "old_db": round(pre, 1),
            "new_db": round(post, 1),
            "dip_db": round(float(early[dip_i]), 1),
            "dip_at_ms": round(float(t_ms[(t_ms >= -20)][dip_i]), 1),
            "bump_over_old_db": round(bump, 2),
            "max_dev_60_200ms_db": round(late_step, 2),
        })
        curves.setdefault(ev["label"], []).append((t_ms, w))

    try:
        import matplotlib
        matplotlib.use("Agg")
        import matplotlib.pyplot as plt
        fig, axes = plt.subplots(len(curves), 1, figsize=(11, 3.4 * len(curves)), squeeze=False)
        for ax, (label, cs) in zip(axes[:, 0], curves.items()):
            for t_ms, w in cs:
                ax.plot(t_ms, w, lw=1)
            ax.axvline(0, color="k", lw=0.8, ls="--")
            ax.set_title(f"{label}  (0 ms = Program Change sent)")
            ax.set_ylabel("level, dB (2 ms RMS)")
            ax.grid(alpha=0.3)
        axes[-1, 0].set_xlabel("ms")
        fig.tight_layout()
        fig.savefig(os.path.join(out_dir, "switch_envelopes.png"), dpi=110)
    except ImportError:
        pass
    return rows


def listen(seconds, out_dir):
    """Records the pedal's USB output for `seconds` and plots the level over the whole take."""
    line, line_name = find_device("input", NEEDLE)
    print(f"recording {seconds:.0f} s from {line_name}", flush=True)
    sig = sd.rec(int(seconds * RATE), samplerate=RATE, channels=2, dtype="float32", device=line)
    sd.wait()
    st = sig.astype(np.float64)
    with wave.open(os.path.join(out_dir, "listen.wav"), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes((np.clip(st, -1, 1) * 32767).astype(np.int16).tobytes())
    env = envelope(st.mean(axis=1), RATE)
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    fig, ax = plt.subplots(figsize=(14, 3.6))
    ax.plot(np.arange(len(env)) * ENV_MS / 1000, env, lw=0.6)
    ax.set_xlabel("s")
    ax.set_ylabel("level, dB (2 ms RMS)")
    ax.grid(alpha=0.3)
    fig.tight_layout()
    fig.savefig(os.path.join(out_dir, "listen_envelope.png"), dpi=110)
    print("done", flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--a", type=int, default=1, help="first preset slot (0-based)")
    ap.add_argument("--b", type=int, default=0, help="second preset slot (0-based)")
    ap.add_argument("--cycles", type=int, default=4)
    ap.add_argument("--hold", type=float, default=1.5, help="seconds on each preset")
    ap.add_argument("--out", required=True)
    ap.add_argument("--listen", type=float, help="record-only for this many seconds")
    ap.add_argument("--test-presets", nargs=2, type=int, metavar=("VOL_A", "VOL_B"),
                    help="first write stand-in presets (RAM only) to slots a and b at these volume CCs")
    ap.add_argument("--no-amp", action="store_true", help="stand-in presets without the amp (linear chain)")
    ap.add_argument("--tone-amp", type=float, default=TONE_AMP, help="test tone peak (default 0.25)")
    ap.add_argument("--tail", action="store_true",
                    help="stop the tone 250 ms before each switch, so only delay/reverb tails cross it")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)
    if args.listen:
        listen(args.listen, args.out)
        return

    mout, minp = rtmidi.MidiOut(), rtmidi.MidiIn()
    minp.ignore_types(sysex=False)
    oi, oname = find_port(mout, NEEDLE)
    ii, _ = find_port(minp, NEEDLE)
    mout.open_port(oi)
    minp.open_port(ii)
    spk, spk_name = find_device("output", NEEDLE)
    line, line_name = find_device("input", NEEDLE)
    orig = ping(mout, minp)
    print(f"MIDI {oname} | out {spk_name} | in {line_name} | start state {orig}")
    if args.test_presets:
        mout.send_message([0xB0, 23, 0])  # recall each preset's own volume (a fresh RAM boot keeps the knob's)
        write_test_preset(mout, args.a, args.test_presets[0], not args.no_amp)
        write_test_preset(mout, args.b, args.test_presets[1], not args.no_amp)
        print(f"stand-in presets written: slot {args.a + 1} vol {args.test_presets[0]}, slot {args.b + 1} vol {args.test_presets[1]}")

    rec = []
    rec_lock = threading.Lock()
    phase = [0.0]
    tone_on = [True]
    dphi = 2 * np.pi * TONE_HZ / RATE

    def out_cb(outdata, frames, t, status):
        ph = phase[0] + dphi * np.arange(frames)
        s = (args.tone_amp * np.sin(ph) * (1.0 if tone_on[0] else 0.0)).astype(np.float32)
        outdata[:, 0] = s
        outdata[:, 1] = s
        phase[0] = (ph[-1] + dphi) % (2 * np.pi)

    def in_cb(indata, frames, t, status):
        with rec_lock:
            rec.append(indata[:, 0].copy())

    events = []
    vols = {}
    try:
        mout.send_message([0xB0, CC_ROUTE, 0])
        mout.send_message([0xB0, CC_USB_REAMP, 127])
        mout.send_message([0xC0, args.a & 0x0F])
        time.sleep(0.4)
        vols[args.a] = ping(mout, minp)["volume_cc"]
        try:
            ostream = sd.OutputStream(device=spk, samplerate=RATE, channels=2, dtype="float32",
                                      callback=out_cb, extra_settings=sd.WasapiSettings(exclusive=True))
            mode = "exclusive"
        except sd.PortAudioError as e:
            sys.exit(f"Could not open {spk_name} in exclusive mode ({e}); the Windows volume would scale the tone.")
        istream = sd.InputStream(device=line, samplerate=RATE, channels=2, dtype="float32", callback=in_cb)
        with ostream, istream:
            time.sleep(1.5)
            for c in range(args.cycles):
                for src, dst in ((args.a, args.b), (args.b, args.a)):
                    if args.tail:
                        tone_on[0] = True
                        time.sleep(1.2)
                        tone_on[0] = False
                        time.sleep(0.25)
                    with rec_lock:
                        # Audio recorded so far ends `latency` before now: the switch lands after it.
                        t_samples = sum(len(r) for r in rec) + int(istream.latency * RATE)
                    mout.send_message([0xC0, dst & 0x0F])
                    events.append({"t": t_samples / RATE, "label": f"slot {src + 1:02d} -> slot {dst + 1:02d}"})
                    time.sleep(args.hold)
        print(f"tone out: {mode}")
        mout.send_message([0xC0, args.b & 0x0F])
        time.sleep(0.3)
        vols[args.b] = ping(mout, minp)["volume_cc"]
    finally:
        mout.send_message([0xC0, orig["slot"] & 0x0F])
        mout.send_message([0xB0, CC_USB_REAMP, 0])
        mout.send_message([0xB0, CC_ROUTE, ROUTE_TO_CC.get(orig["route_mode"], 0)])
        time.sleep(0.2)
        print(f"restored: {ping(mout, minp)}")

    sig = np.concatenate(rec)
    with wave.open(os.path.join(args.out, "switch_probe.wav"), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes((np.clip(sig, -1, 1) * 32767).astype(np.int16).tobytes())
    rows = analyse(sig, events, args.out, args.hold - 0.1)
    result = {"preset_volume_cc": vols, "events": events, "switches": rows}
    with open(os.path.join(args.out, "switch_probe.json"), "w") as f:
        json.dump(result, f, indent=2)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
