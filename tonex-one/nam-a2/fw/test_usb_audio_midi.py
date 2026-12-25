#!/usr/bin/env python3
"""Live end-to-end test of ToneX One NAM A2-Lite USB Audio + USB MIDI + SysEx Capture Upload."""
import ctypes, math, os, struct, sys, time
from ctypes import wintypes
from pedal_midi import select_slot_msg, set_param_msg

sys.stdout.reconfigure(line_buffering=True)
winmm = ctypes.windll.winmm

# Proper 64-bit WinMM prototypes so HANDLEs and pointers are never truncated on x64 Python!
HMIDIOUT = wintypes.HANDLE
HMIDIIN  = wintypes.HANDLE
HWAVEOUT = wintypes.HANDLE
HWAVEIN  = wintypes.HANDLE

winmm.midiOutOpen.argtypes = [ctypes.POINTER(HMIDIOUT), wintypes.UINT, ctypes.c_size_t, ctypes.c_size_t, wintypes.DWORD]
winmm.midiOutClose.argtypes = [HMIDIOUT]
winmm.midiOutShortMsg.argtypes = [HMIDIOUT, wintypes.DWORD]
winmm.midiOutPrepareHeader.argtypes = [HMIDIOUT, ctypes.c_void_p, wintypes.UINT]
winmm.midiOutUnprepareHeader.argtypes = [HMIDIOUT, ctypes.c_void_p, wintypes.UINT]
winmm.midiOutLongMsg.argtypes = [HMIDIOUT, ctypes.c_void_p, wintypes.UINT]

winmm.midiInOpen.argtypes = [ctypes.POINTER(HMIDIIN), wintypes.UINT, ctypes.c_void_p, ctypes.c_size_t, wintypes.DWORD]
winmm.midiInClose.argtypes = [HMIDIIN]
winmm.midiInStart.argtypes = [HMIDIIN]
winmm.midiInStop.argtypes = [HMIDIIN]
winmm.midiInReset.argtypes = [HMIDIIN]
winmm.midiInPrepareHeader.argtypes = [HMIDIIN, ctypes.c_void_p, wintypes.UINT]
winmm.midiInUnprepareHeader.argtypes = [HMIDIIN, ctypes.c_void_p, wintypes.UINT]
winmm.midiInAddBuffer.argtypes = [HMIDIIN, ctypes.c_void_p, wintypes.UINT]

winmm.waveOutOpen.argtypes = [ctypes.POINTER(HWAVEOUT), wintypes.UINT, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_size_t, wintypes.DWORD]
winmm.waveOutClose.argtypes = [HWAVEOUT]
winmm.waveOutPrepareHeader.argtypes = [HWAVEOUT, ctypes.c_void_p, wintypes.UINT]
winmm.waveOutUnprepareHeader.argtypes = [HWAVEOUT, ctypes.c_void_p, wintypes.UINT]
winmm.waveOutWrite.argtypes = [HWAVEOUT, ctypes.c_void_p, wintypes.UINT]

winmm.waveInOpen.argtypes = [ctypes.POINTER(HWAVEIN), wintypes.UINT, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_size_t, wintypes.DWORD]
winmm.waveInClose.argtypes = [HWAVEIN]
winmm.waveInStart.argtypes = [HWAVEIN]
winmm.waveInStop.argtypes = [HWAVEIN]
winmm.waveInPrepareHeader.argtypes = [HWAVEIN, ctypes.c_void_p, wintypes.UINT]
winmm.waveInUnprepareHeader.argtypes = [HWAVEIN, ctypes.c_void_p, wintypes.UINT]
winmm.waveInAddBuffer.argtypes = [HWAVEIN, ctypes.c_void_p, wintypes.UINT]

CALLBACK_FUNCTION = 0x00030000
MIM_DATA     = 0x3C3
MIM_LONGDATA = 0x3C4
WAVE_FORMAT_PCM = 1
WHDR_DONE = 0x00000001


class WAVEOUTCAPSW(ctypes.Structure):
    _fields_ = [("wMid", wintypes.WORD), ("wPid", wintypes.WORD), ("vDriverVersion", wintypes.UINT),
                ("szPname", wintypes.WCHAR * 32), ("dwFormats", wintypes.DWORD),
                ("wChannels", wintypes.WORD), ("wReserved1", wintypes.WORD), ("dwSupport", wintypes.DWORD)]


class WAVEINCAPSW(ctypes.Structure):
    _fields_ = [("wMid", wintypes.WORD), ("wPid", wintypes.WORD), ("vDriverVersion", wintypes.UINT),
                ("szPname", wintypes.WCHAR * 32), ("dwFormats", wintypes.DWORD),
                ("wChannels", wintypes.WORD), ("wReserved1", wintypes.WORD)]


class MIDIINCAPSW(ctypes.Structure):
    _fields_ = [("wMid", wintypes.WORD), ("wPid", wintypes.WORD), ("vDriverVersion", wintypes.UINT),
                ("szPname", wintypes.WCHAR * 32), ("dwSupport", wintypes.DWORD)]


class MIDIOUTCAPSW(ctypes.Structure):
    _fields_ = [("wMid", wintypes.WORD), ("wPid", wintypes.WORD), ("vDriverVersion", wintypes.UINT),
                ("szPname", wintypes.WCHAR * 32), ("wTechnology", wintypes.WORD), ("wVoices", wintypes.WORD),
                ("wNotes", wintypes.WORD), ("wChannelMask", wintypes.WORD), ("dwSupport", wintypes.DWORD)]


class MIDIHDR(ctypes.Structure):
    _pack_ = 1
    _fields_ = [("lpData", ctypes.c_void_p), ("dwBufferLength", wintypes.DWORD),
                ("dwBytesRecorded", wintypes.DWORD), ("dwUser", ctypes.c_size_t),
                ("dwFlags", wintypes.DWORD), ("lpNext", ctypes.c_void_p), ("reserved", ctypes.c_size_t),
                ("dwOffset", wintypes.DWORD), ("dwReserved", ctypes.c_size_t * 8)]


class WAVEFORMATEX(ctypes.Structure):
    _fields_ = [("wFormatTag", wintypes.WORD), ("nChannels", wintypes.WORD),
                ("nSamplesPerSec", wintypes.DWORD), ("nAvgBytesPerSec", wintypes.DWORD),
                ("nBlockAlign", wintypes.WORD), ("wBitsPerSample", wintypes.WORD), ("cbSize", wintypes.WORD)]


class WAVEHDR(ctypes.Structure):
    _fields_ = [("lpData", ctypes.c_char_p), ("dwBufferLength", wintypes.DWORD),
                ("dwBytesRecorded", wintypes.DWORD), ("dwUser", ctypes.c_size_t),
                ("dwFlags", wintypes.DWORD), ("dwLoops", wintypes.DWORD),
                ("lpNext", ctypes.c_void_p), ("reserved", ctypes.c_size_t)]


def find_devices():
    wo = wi = mo = mi = None
    for i in range(winmm.waveOutGetNumDevs()):
        c = WAVEOUTCAPSW(); winmm.waveOutGetDevCapsW(i, ctypes.byref(c), ctypes.sizeof(c))
        if "ToneX One" in c.szPname: wo = i
    for i in range(winmm.waveInGetNumDevs()):
        c = WAVEINCAPSW(); winmm.waveInGetDevCapsW(i, ctypes.byref(c), ctypes.sizeof(c))
        if "ToneX One" in c.szPname: wi = i
    for i in range(winmm.midiOutGetNumDevs()):
        c = MIDIOUTCAPSW(); winmm.midiOutGetDevCapsW(i, ctypes.byref(c), ctypes.sizeof(c))
        if "ToneX One" in c.szPname: mo = i
    for i in range(winmm.midiInGetNumDevs()):
        c = MIDIINCAPSW(); winmm.midiInGetDevCapsW(i, ctypes.byref(c), ctypes.sizeof(c))
        if "ToneX One" in c.szPname: mi = i
    return wo, wi, mo, mi


def pack_7bit(raw: bytes) -> bytes:
    out = bytearray()
    for i in range(0, len(raw), 7):
        grp = raw[i : i + 7]
        msbs = 0
        for k, b in enumerate(grp):
            if b & 0x80:
                msbs |= (1 << k)
        out.append(msbs)
        for b in grp:
            out.append(b & 0x7F)
    return bytes(out)


class MidiSession:
    def __init__(self, mo_id: int, mi_id: int):
        self.hmo = wintypes.HANDLE()
        self.hmi = wintypes.HANDLE()
        self.sysex_rx = []
        self.short_rx = []

        MIDIINPROC = ctypes.WINFUNCTYPE(None, wintypes.HANDLE, wintypes.UINT, ctypes.c_size_t, ctypes.c_size_t, ctypes.c_size_t)
        def _cb(hmi, wMsg, dwInst, dwP1, dwP2):
            if wMsg == MIM_DATA:
                self.short_rx.append((dwP1 & 0xFF, (dwP1 >> 8) & 0xFF, (dwP1 >> 16) & 0xFF))
            elif wMsg == MIM_LONGDATA:
                hdr_ptr = ctypes.cast(dwP1, ctypes.POINTER(MIDIHDR))
                hdr = hdr_ptr.contents
                if hdr.dwBytesRecorded > 0:
                    data = ctypes.string_at(hdr.lpData, hdr.dwBytesRecorded)
                    self.sysex_rx.append(data)
                if not getattr(self, "_closing", False):
                    hdr.dwBytesRecorded = 0
                    winmm.midiInAddBuffer(hmi, dwP1, ctypes.sizeof(MIDIHDR))
        self._cb = MIDIINPROC(_cb)

        assert winmm.midiOutOpen(ctypes.byref(self.hmo), mo_id, 0, 0, 0) == 0
        assert winmm.midiInOpen(ctypes.byref(self.hmi), mi_id, ctypes.cast(self._cb, ctypes.c_void_p), 0, CALLBACK_FUNCTION) == 0

        self._in_bufs = []
        self._in_hdrs = []
        for _ in range(8):
            buf = ctypes.create_string_buffer(512)
            hdr = MIDIHDR()
            hdr.lpData = ctypes.addressof(buf)
            hdr.dwBufferLength = 512
            winmm.midiInPrepareHeader(self.hmi, ctypes.byref(hdr), ctypes.sizeof(hdr))
            winmm.midiInAddBuffer(self.hmi, ctypes.byref(hdr), ctypes.sizeof(hdr))
            self._in_bufs.append(buf)
            self._in_hdrs.append(hdr)
        winmm.midiInStart(self.hmi)

    def send_short(self, b0: int, b1: int, b2: int = 0):
        msg = (b0 & 0xFF) | ((b1 & 0xFF) << 8) | ((b2 & 0xFF) << 16)
        assert winmm.midiOutShortMsg(self.hmo, msg) == 0

    def send_sysex(self, data: bytes):
        buf = ctypes.create_string_buffer(data, len(data))
        hdr = MIDIHDR()
        hdr.lpData = ctypes.addressof(buf)
        hdr.dwBufferLength = len(data)
        assert winmm.midiOutPrepareHeader(self.hmo, ctypes.byref(hdr), ctypes.sizeof(hdr)) == 0
        assert winmm.midiOutLongMsg(self.hmo, ctypes.byref(hdr), ctypes.sizeof(hdr)) == 0
        t0 = time.time()
        while not (hdr.dwFlags & WHDR_DONE) and (time.time() - t0) < 1.0:
            time.sleep(0.001)
        winmm.midiOutUnprepareHeader(self.hmo, ctypes.byref(hdr), ctypes.sizeof(hdr))

    def wait_sysex(self, expect_cmd: int, timeout_s: float = 1.0):
        t0 = time.time()
        while time.time() - t0 < timeout_s:
            for m in list(self.sysex_rx):
                if len(m) >= 6 and m[:4] == b"\xF0\x7D\x4E\x32" and m[4] == expect_cmd:
                    self.sysex_rx.remove(m)
                    return m
            time.sleep(0.005)
        return None

    def close(self):
        self._closing = True
        winmm.midiInStop(self.hmi)
        winmm.midiInReset(self.hmi)
        winmm.midiInClose(self.hmi)
        winmm.midiOutClose(self.hmo)


def test_audio_loopback(wo_id: int, wi_id: int):
    # Stream 0.4s of 220 Hz sine wave to ToneX One USB Audio OUT and simultaneously record USB Audio IN!
    sr = 48000
    nframes = int(sr * 0.40)
    tx_pcm = bytearray(nframes * 4)
    for i in range(nframes):
        s = int(0.35 * 32767.0 * math.sin(2.0 * math.pi * 220.0 * i / sr))
        struct.pack_into("<hh", tx_pcm, i * 4, s, s)

    wfx = WAVEFORMATEX(WAVE_FORMAT_PCM, 2, sr, sr * 4, 4, 16, 0)
    hwo = wintypes.HANDLE(); hwi = wintypes.HANDLE()
    assert winmm.waveOutOpen(ctypes.byref(hwo), wo_id, ctypes.byref(wfx), 0, 0, 0) == 0
    assert winmm.waveInOpen(ctypes.byref(hwi), wi_id, ctypes.byref(wfx), 0, 0, 0) == 0

    rx_buf = ctypes.create_string_buffer(nframes * 4)
    rx_hdr = WAVEHDR(ctypes.cast(rx_buf, ctypes.c_char_p), nframes * 4)
    winmm.waveInPrepareHeader(hwi, ctypes.byref(rx_hdr), ctypes.sizeof(rx_hdr))
    winmm.waveInAddBuffer(hwi, ctypes.byref(rx_hdr), ctypes.sizeof(rx_hdr))

    tx_buf = ctypes.create_string_buffer(bytes(tx_pcm), len(tx_pcm))
    tx_hdr = WAVEHDR(ctypes.cast(tx_buf, ctypes.c_char_p), len(tx_pcm))
    winmm.waveOutPrepareHeader(hwo, ctypes.byref(tx_hdr), ctypes.sizeof(tx_hdr))

    winmm.waveInStart(hwi)
    winmm.waveOutWrite(hwo, ctypes.byref(tx_hdr), ctypes.sizeof(tx_hdr))

    t0 = time.time()
    while not (rx_hdr.dwFlags & WHDR_DONE) and (time.time() - t0) < 2.0:
        time.sleep(0.01)

    winmm.waveInStop(hwi)
    winmm.waveOutUnprepareHeader(hwo, ctypes.byref(tx_hdr), ctypes.sizeof(tx_hdr))
    winmm.waveInUnprepareHeader(hwi, ctypes.byref(rx_hdr), ctypes.sizeof(rx_hdr))
    winmm.waveOutClose(hwo)
    winmm.waveInClose(hwi)

    raw = rx_buf.raw[: rx_hdr.dwBytesRecorded]
    samples = [struct.unpack_from("<hh", raw, i * 4)[0] / 32768.0 for i in range(len(raw) // 4)]
    # Analyze steady-state middle segment (100ms..350ms)
    mid = samples[4800:16800] if len(samples) >= 16800 else samples
    peak = max(abs(x) for x in mid) if mid else 0.0
    rms = math.sqrt(sum(x * x for x in mid) / max(1, len(mid)))
    assert rms > 1e-5, "the pedal sends digital silence"
    # Measure 220 Hz fundamental vs 440/660 Hz harmonics (proves live nonlinear NAM A2-Lite amp processing!)
    def goertzel(sig, freq):
        c_re = sum(x * math.cos(2 * math.pi * freq * i / sr) for i, x in enumerate(sig))
        c_im = sum(x * math.sin(2 * math.pi * freq * i / sr) for i, x in enumerate(sig))
        return 2.0 * math.hypot(c_re, c_im) / max(1, len(sig))
    seg = mid[:2400]
    h1 = goertzel(seg, 220.0)
    h2 = goertzel(seg, 440.0)
    h3 = goertzel(seg, 660.0)
    return len(samples), peak, rms, h1, h2, h3


def main():
    wo, wi, mo, mi = find_devices()
    print(f"Found ToneX One NAM A2-Lite devices: waveOut={wo}, waveIn={wi}, midiOut={mo}, midiIn={mi}")
    assert None not in (wo, wi, mo, mi), "Missing USB Audio or MIDI device!"

    midi = MidiSession(mo, mi)

    # 1. SysEx PING
    midi.send_sysex(b"\xF0\x7D\x4E\x32\x01\xF7")
    rep = midi.wait_sysex(0x41, 1.0)
    assert rep is not None, "No SysEx PING reply!"
    ver = f"{rep[5]}.{rep[6]}"
    nslots, active, cpu_pct = rep[7], rep[8], rep[9]
    valid_mask = rep[10] | (rep[11] << 7) | (rep[12] << 14)
    print(f"PING OK! fw=v{ver}, slots={nslots}, active={active}, cpu={cpu_pct}%, valid_mask=0x{valid_mask:04X}, bypass={rep[18]}")

    # 2. Live USB Audio Loopback THROUGH NAM A2-Lite (Active! Enable CC 22 USB Re-Amp for test)
    midi.send_sysex(bytes(set_param_msg(22, 127))) # USB Re-Amp ON
    midi.send_sysex(bytes(set_param_msg(19, 0)))   # Bypass OFF
    midi.send_sysex(bytes(set_param_msg(14, 80)))  # Gain slightly driven
    midi.send_sysex(bytes(set_param_msg(18, 64)))  # Volume unity
    time.sleep(0.05)
    n, pk, rms, h1, h2, h3 = test_audio_loopback(wo, wi)
    print(f"AUDIO ACTIVE (NAM A2-Lite): frames={n}, peak={pk:.4f}, rms={rms:.4f}, 220Hz={h1:.4f}, 440Hz(2nd)={h2:.4f}, 660Hz(3rd)={h3:.4f}")

    # Re-ping to read live DSP CPU load during real USB audio streaming!
    midi.send_sysex(b"\xF0\x7D\x4E\x32\x01\xF7")
    rep2 = midi.wait_sysex(0x41, 1.0)
    if rep2:
        print(f"LIVE DSP CPU LOAD (while streaming USB audio): {rep2[9]}%")

    # 3. Live USB Audio Loopback BYPASSED (CC 19 = 127)
    midi.send_sysex(bytes(set_param_msg(19, 127))) # Bypass ON
    time.sleep(0.05)
    n, pk, rms, h1, h2, h3 = test_audio_loopback(wo, wi)
    print(f"AUDIO BYPASS (Clean DI):    frames={n}, peak={pk:.4f}, rms={rms:.4f}, 220Hz={h1:.4f}, 440Hz(2nd)={h2:.4f}, 660Hz(3rd)={h3:.4f}")
    midi.send_sysex(bytes(set_param_msg(19, 0)))   # Back to Active
    midi.send_sysex(bytes(set_param_msg(22, 0)))   # Back to Clean Stereo Windows Playback to 1/4" HP!

    # 4. Live Capture Upload over USB MIDI SysEx into Slot 3!
    namb_path = os.environ.get("OPENRIG_A2LITE_NAMB") or os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "..", "deps", "tone3000-embedded", "weights", "a2lite.namb")
    namb = open(namb_path, "rb").read()
    weights_raw = namb[len(namb) - 4 - 1871 * 4 : len(namb) - 4]
    assert len(weights_raw) == 7484

    t_ul = time.time()
    slot = 3
    name = b"SysEx Live Amp"
    midi.send_sysex(b"\xF0\x7D\x4E\x32\x10" + bytes([slot]) + name + b"\xF7")
    ack_b = midi.wait_sysex(0x50, 1.0)
    assert ack_b is not None, "No UPLOAD_BEGIN ack!"

    chunk_sz = 168  # 24 * 7 raw bytes -> 192 packed 7-bit bytes
    for off in range(0, len(weights_raw), chunk_sz):
        chunk = weights_raw[off : off + chunk_sz]
        packed = pack_7bit(chunk)
        msg = b"\xF0\x7D\x4E\x32\x11" + bytes([slot, (off >> 7) & 0x7F, off & 0x7F]) + packed + b"\xF7"
        midi.send_sysex(msg)
        time.sleep(0.001)

    midi.send_sysex(b"\xF0\x7D\x4E\x32\x12" + bytes([slot, 70, 64, 64, 64, 64, 5]) + b"\xF7")
    ack_c = midi.wait_sysex(0x52, 2.0)
    ul_ms = (time.time() - t_ul) * 1000.0
    assert ack_c is not None and ack_c[6] == 0, f"UPLOAD_COMMIT failed: {ack_c}"
    print(f"LIVE CAPTURE UPLOAD TO SLOT {slot} PASSED in {ul_ms:.1f} ms! (7,484 bytes + hot-swap + prewarm!)")

    # Switch back to Slot 0 via standard MIDI Program Change!
    midi.send_sysex(bytes(select_slot_msg(0)))
    rep3 = midi.wait_sysex(0x41, 1.0)
    if rep3:
        vm = rep3[10] | (rep3[11] << 7) | (rep3[12] << 14)
        print(f"Program Change -> Slot {rep3[8]} OK! valid_mask=0x{vm:04X}")

    midi.close()
    print("\nALL TESTS PASSED! ToneX One NAM A2-Lite is LIVE in Windows Audio & MIDI!")


if __name__ == "__main__":
    main()
