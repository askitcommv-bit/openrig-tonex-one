#!/usr/bin/env python3
"""Minimal, instant, zero-bloat NXP i.MX RT SDP client over raw hidapi (no spsdk)."""
import struct
import time
import hid

VID = 0x1FC9
PID = 0x0135


class FastSDP:
    def __init__(self):
        self.dev = None

    def open(self, timeout_s: float = 10.0) -> bool:
        deadline = time.time() + timeout_s
        while time.time() < deadline:
            devs = hid.enumerate(VID, PID)
            if devs:
                try:
                    d = hid.device()
                    d.open_path(devs[0]["path"])
                    self.dev = d
                    return True
                except Exception:
                    pass
            time.sleep(0.15)
        return False

    def close(self):
        if self.dev:
            try:
                self.dev.close()
            except Exception:
                pass
            self.dev = None

    def _cmd(self, cmd16: bytes):
        assert len(cmd16) == 16
        self.dev.write(b"\x01" + cmd16)

    def _read_rep(self, timeout_ms: int = 2000) -> bytes:
        r = bytes(self.dev.read(65, timeout_ms))
        if not r:
            raise TimeoutError("SDP HID read timeout")
        return r

    def read_status(self) -> int:
        self._cmd(struct.pack(">H14x", 0x0505))
        hab = self._read_rep()
        st = self._read_rep()
        return struct.unpack_from("<I", hab, 1)[0]

    def read_mem(self, addr: int, length: int, fmt: int = 32) -> bytes:
        # READ_REGISTER (0x0101): cmd(2), addr(4), fmt(1), count(4), data(4), rsv(1)
        self._cmd(struct.pack(">HIBIIx", 0x0101, addr, fmt, length, 0))
        _hab = self._read_rep()
        out = bytearray()
        while len(out) < length:
            rep = self._read_rep()
            if rep[0] != 4:
                break
            out.extend(rep[1:])
        return bytes(out[:length])

    def write_file(self, addr: int, data: bytes):
        # WRITE_FILE (0x0404): cmd(2), addr(4), fmt(1)=0, count(4), data(4)=0, rsv(1)=0
        self._cmd(struct.pack(">HIBIIx", 0x0404, addr, 0, len(data), 0))
        for off in range(0, len(data), 1024):
            chunk = data[off : off + 1024]
            if len(chunk) < 1024:
                chunk = chunk + b"\x00" * (1024 - len(chunk))
            self.dev.write(b"\x02" + chunk)
        _hab = self._read_rep()
        _st = self._read_rep()

    def jump_and_run(self, addr: int):
        # JUMP_ADDRESS (0x0B0B)
        self._cmd(struct.pack(">HIBIIx", 0x0B0B, addr, 0, 0, 0))
        try:
            self._read_rep(timeout_ms=500)
        except Exception:
            pass


if __name__ == "__main__":
    s = FastSDP()
    if s.open(timeout_s=3.0):
        print(f"FastSDP connected! HAB=0x{s.read_status():08X}")
        s.close()
    else:
        print("FastSDP: device not found")
