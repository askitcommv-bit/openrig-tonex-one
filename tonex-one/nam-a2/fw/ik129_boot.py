#!/usr/bin/env python3
"""Strictly RAM-only SDP loader for OpenRig on TONEX Pedal (ik129, 1963:0068).

Uploads OpenRig's OCRAM image (0x20220000), SDRAM cold blob staging (0x20242000),
and default a2lite.namb (0x2027D000) strictly into on-chip OCRAM via NXP ROM SDP
(1FC9:0135), then jumps to 0x20220000. Never writes flash, EEPROM, or fuses.
"""
import argparse
from pathlib import Path
import struct
import sys
import time
import hid
import serial
import serial.tools.list_ports

VID_IK = 0x1963
PID_IK129 = 0x0068
VID_NXP_SDP = 0x1FC9
PID_NXP_SDP = 0x0135

ENTER_SDP_IK129 = bytes.fromhex("7eb90301820300801001b90101f2cb7e")

BASE_ADDR = 0x20220000
OCRAM_IMAGE_MAX = 0x22000
COLD_STAGING_ADDR = 0x20242000  # shared staging address (fw/cold.h, v1.4.45+)
COLD_PRELOAD_FLAG_ADDR = 0x2027C020
COLD_STAGING_MAX = min(COLD_PRELOAD_FLAG_ADDR - COLD_STAGING_ADDR, 0x40000)  # flag (#32), flash slot (256 KB since v1.4.0)
COLD_MAGIC = 0x444C4F43
NAMB_ADDR = 0x2027D000
OCRAM_SAFE_START = 0x20220000
OCRAM_SAFE_END = 0x20280000
CYBT_HCD_STAGING_ADDR = 0x20208000
CYBT_HCD_STAGING_MAX = 0x18000
CYBT_HCD_MAGIC = 0x48434442


def build_ivt(code: bytes) -> bytes:
    sz = ((0x40 + len(code) + 0xFF) // 0x100) * 0x100
    img = bytearray(sz)
    img[0:0x20] = struct.pack("<8I", 0x402000D1, BASE_ADDR + 0x41, 0, 0, BASE_ADDR + 0x20, BASE_ADDR, 0, 0)
    img[0x20:0x2C] = struct.pack("<3I", BASE_ADDR, sz, 0)
    img[0x40 : 0x40 + len(code)] = code
    return bytes(img)


class Ik129Sdp:
    """Pure-Python HID client for NXP i.MX RT106x ROM SDP (strictly OCRAM RAM-only)."""

    def __init__(self):
        infos = hid.enumerate(VID_NXP_SDP, PID_NXP_SDP)
        if not infos:
            raise RuntimeError("NXP SDP (1FC9:0135) not found")
        self.dev = hid.device()
        self.dev.open_path(infos[0]["path"])

    def close(self):
        self.dev.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def _send_cmd(self, cmd: int, addr: int = 0, fmt: int = 0, cnt: int = 0, data: int = 0):
        pkt = bytes([1]) + struct.pack(">HIBII", cmd, addr, fmt, cnt, data) + b"\x00"
        assert len(pkt) == 17
        n = self.dev.write(pkt)
        if n < 0:
            raise RuntimeError(f"SDP write cmd 0x{cmd:04x} failed")

    def _read_report(self, expected_id: int, timeout_ms: int = 4000) -> bytes:
        r = bytes(self.dev.read(65, timeout_ms))
        if not r:
            raise TimeoutError(f"timeout waiting for SDP report {expected_id}")
        if r[0] != expected_id:
            raise RuntimeError(f"expected SDP report {expected_id}, got {r[0]} ({r[:8].hex()})")
        return r[1:]

    def error_status(self) -> tuple[int, int]:
        self._send_cmd(0x0505)
        hab = struct.unpack_from("<I", self._read_report(3), 0)[0]
        err = struct.unpack_from("<I", self._read_report(4), 0)[0]
        return hab, err

    def write_file_ocram(self, addr: int, data: bytes) -> tuple[int, int]:
        if not (OCRAM_SAFE_START <= addr and addr + len(data) <= OCRAM_SAFE_END):
            raise ValueError(f"REFUSED: SDP write outside OCRAM safe window: 0x{addr:08x}+{len(data)}")
        return self._write_file_raw(addr, data)

    def write_cybt_hcd_ocram(self, data: bytes) -> tuple[int, int]:
        if not (0 < len(data) <= CYBT_HCD_STAGING_MAX):
            raise ValueError(f"REFUSED: CYBT HCD staging size {len(data)} > {CYBT_HCD_STAGING_MAX}")
        return self._write_file_raw(CYBT_HCD_STAGING_ADDR, data)

    def _write_file_raw(self, addr: int, data: bytes) -> tuple[int, int]:
        self._send_cmd(0x0404, addr=addr, cnt=len(data))
        for off in range(0, len(data), 1024):
            chunk = data[off : off + 1024]
            pkt = bytes([2]) + chunk + bytes(1024 - len(chunk))
            n = self.dev.write(pkt)
            if n < 0:
                raise RuntimeError(f"SDP data write failed at 0x{addr + off:08x}")
        hab = struct.unpack_from("<I", self._read_report(3, timeout_ms=5000), 0)[0]
        st = struct.unpack_from("<I", self._read_report(4, timeout_ms=5000), 0)[0]
        return hab, st

    def jump_ocram(self, addr: int) -> int:
        if not (OCRAM_SAFE_START <= addr < OCRAM_SAFE_END):
            raise ValueError(f"REFUSED: SDP jump outside OCRAM: 0x{addr:08x}")
        self._send_cmd(0x0B0B, addr=addr)
        hab = struct.unpack_from("<I", self._read_report(3, timeout_ms=3000), 0)[0]
        return hab


def sdp_present() -> bool:
    return bool(hid.enumerate(VID_NXP_SDP, PID_NXP_SDP))


def find_ik129_com() -> str | None:
    for p in serial.tools.list_ports.comports():
        if p.vid == VID_IK and p.pid == PID_IK129:
            return p.device
    return None


BOARD_ID_TONEX_PEDAL = 2  # board.h; PING reply byte 23


def find_tonex_pedal_midi(t):
    """Windows MIDI out / in ids of a port named "ToneX Pedal" (never "ToneX One"), else (None, None)."""
    import ctypes
    mo = mi = None
    for i in range(t.winmm.midiOutGetNumDevs()):
        c = t.MIDIOUTCAPSW(); t.winmm.midiOutGetDevCapsW(i, ctypes.byref(c), ctypes.sizeof(c))
        if "ToneX Pedal" in c.szPname: mo = i
    for i in range(t.winmm.midiInGetNumDevs()):
        c = t.MIDIINCAPSW(); t.winmm.midiInGetDevCapsW(i, ctypes.byref(c), ctypes.sizeof(c))
        if "ToneX Pedal" in c.szPname: mi = i
    return mo, mi


def enter_sdp_if_needed(timeout_s: float = 12.0) -> None:
    if sdp_present():
        return
    # 1) OpenRig already running on a TONEX Pedal: only a MIDI port named "ToneX Pedal" whose PING
    #    reply says BOARD_ID_TONEX_PEDAL is rebooted. A ToneX One ("ToneX One", board 1 or no board
    #    byte) is never touched, so this script can't load the TONEX Pedal build onto it.
    try:
        fw_dir = Path(__file__).resolve().parent
        sys.path.insert(0, str(fw_dir))
        import test_usb_audio_midi as t
        mo, mi = find_tonex_pedal_midi(t)
        if mo is not None and mi is not None:
            m = t.MidiSession(mo, mi)
            m.send_sysex(b"\xF0\x7D\x4E\x32\x01\xF7")
            pong = m.wait_sysex(0x41, 1.0)
            board = pong[23] if pong is not None and len(pong) >= 26 and pong[23] != 0xF7 else None
            if board == BOARD_ID_TONEX_PEDAL:
                print("OpenRig running on the TONEX Pedal -> sending REBOOT_TO_SDP...")
                m.send_sysex(b"\xF0\x7D\x4E\x32\x7F\x53\x44\x50\xF7")
            else:
                print(f"'ToneX Pedal' MIDI port answered with board {board!r}, not the TONEX Pedal: leaving it alone.")
            m.close()
            if board == BOARD_ID_TONEX_PEDAL:
                deadline = time.monotonic() + 6.0
                while time.monotonic() < deadline:
                    if sdp_present():
                        return
                    time.sleep(0.2)
    except Exception:
        pass

    # 2) Try stock TONEX Pedal (1963:0068) HDLC enter-SDP frame
    port = find_ik129_com()
    if port:
        print(f"Switching stock TONEX Pedal (ik129) on {port} into NXP ROM SDP...")
        with serial.Serial(port, 115200, timeout=1) as s:
            s.dtr = True
            s.rts = True
            s.reset_input_buffer()
            s.write(ENTER_SDP_IK129)
            time.sleep(0.3)
        deadline = time.monotonic() + timeout_s
        while time.monotonic() < deadline:
            if sdp_present():
                return
            time.sleep(0.2)
    raise RuntimeError("TONEX Pedal (ik129) not found in stock mode (1963:0068), OpenRig MIDI, or SDP (1FC9:0135)")


def boot_ik129(bin_path: Path, namb_path: Path) -> None:
    code = bin_path.read_bytes()
    cold_path = bin_path.with_suffix(".cold.bin")
    cold = cold_path.read_bytes() if cold_path.exists() else b""
    namb = namb_path.read_bytes()
    img = build_ivt(code)
    print(f"ik129 image: {len(img)} B, cold: {len(cold)} B, a2lite.namb: {len(namb)} B")
    if len(img) > OCRAM_IMAGE_MAX:
        raise SystemExit(f"REFUSED: image {len(img)} > OCRAM_IMAGE_MAX {OCRAM_IMAGE_MAX}")
    if len(cold) > COLD_STAGING_MAX:
        raise SystemExit(f"REFUSED: cold {len(cold)} > COLD_STAGING_MAX {COLD_STAGING_MAX}")
    if NAMB_ADDR + len(namb) > OCRAM_SAFE_END:
        raise SystemExit(f"REFUSED: a2lite.namb {len(namb)} overflows OCRAM")

    enter_sdp_if_needed()
    with Ik129Sdp() as sdp:
        hab, err = sdp.error_status()
        print(f"Connected to NXP SDP: HAB=0x{hab:08x} ERR=0x{err:08x}")
        if cold:
            hab, st = sdp.write_file_ocram(COLD_STAGING_ADDR, cold)
            print(f"  write cold   @ 0x{COLD_STAGING_ADDR:08x} ({len(cold)} B): HAB=0x{hab:08x} st=0x{st:08x}")
        hab, st = sdp.write_file_ocram(NAMB_ADDR, namb)
        print(f"  write namb   @ 0x{NAMB_ADDR:08x} ({len(namb)} B): HAB=0x{hab:08x} st=0x{st:08x}")
        hab, st = sdp.write_file_ocram(BASE_ADDR, img)
        print(f"  write image  @ 0x{BASE_ADDR:08x} ({len(img)} B): HAB=0x{hab:08x} st=0x{st:08x}")
        if cold:
            hab, st = sdp.write_file_ocram(COLD_PRELOAD_FLAG_ADDR, struct.pack("<I", COLD_MAGIC))
            print(f"  write flag   @ 0x{COLD_PRELOAD_FLAG_ADDR:08x}: HAB=0x{hab:08x} st=0x{st:08x}")
        hab = sdp.jump_ocram(BASE_ADDR)
        print(f"  jump         @ 0x{BASE_ADDR:08x}: HAB=0x{hab:08x}")
    print("Booted OpenRig on ik129 (RAM-only)! Waiting 2.5 s for USB Audio + USB MIDI (1209:A201)...")
    time.sleep(2.5)


def main():
    fw_dir = Path(__file__).resolve().parent
    default_bin = fw_dir / "build_ik129" / "ik129.bin"
    default_namb = fw_dir.parents[1] / "software" / "assets" / "firmware" / "a2lite.namb"
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin", type=Path, default=default_bin)
    p.add_argument("--namb", type=Path, default=default_namb)
    args = p.parse_args()
    boot_ik129(args.bin, args.namb)


if __name__ == "__main__":
    main()
