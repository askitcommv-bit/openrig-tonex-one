#!/usr/bin/env python3
"""ToneX One SDRAM probe: the stock boot DCD maps 32 MB of SDRAM; 16 MB is fitted (2026-12-05). How fast is it?

RAM only, nothing is written to flash:
  1. If OpenRig firmware is running, check it is the installed one (started from flash), then send
     REBOOT_TO_SDP. Refuses a RAM-booted firmware unless --allow-ram (it would be lost).
  2. Send the stock boot DCD (flash 0x1030, from the 16 MB dump) with SDP DCD_WRITE: the ROM programs
     SEMC exactly as IK's boot does.
  3. Spot-check 1 KB of SDRAM over SDP, then run sdram_probe.c from DTCM (address lines, byte lanes,
     a full 32 MB march, timing against OCRAM, instruction fetch).
  4. Read the results, save them to sdram_probe_results.json, reset the pedal into its installed
     firmware and ping it.
"""
import json, os, struct, subprocess, sys, time
sys.stdout.reconfigure(line_buffering=True)
SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, SCRIPT_DIR)
sys.path.insert(0, os.path.join(SCRIPT_DIR, "..", "fw"))
from fast_sdp import FastSDP

GCC_BASE = r"C:\Users\0blivious\.platformio\packages\toolchain-gccarmnoneeabi"
GCC      = os.path.join(GCC_BASE, "bin", "arm-none-eabi-gcc.exe")
OBJCOPY  = os.path.join(GCC_BASE, "bin", "arm-none-eabi-objcopy.exe")
DUMP     = os.path.join(SCRIPT_DIR, "..", "..", "firmware-dump", "tonex_one_flash_16mb.bin")
OUT_JSON = os.path.join(SCRIPT_DIR, "sdram_probe_results.json")

BASE        = 0x20000000
RESULT_ADDR = 0x20008000
MODE_ADDR   = 0x20007F00
MODE_RESET  = 0x21545352
DCD_LOAD    = 0x20010000
SDP_OK_DCD  = 0x128A8A12

FIELDS = """magic stage
semc_mcr semc_sts0 semc_br0 semc_sdramcr0 semc_sdramcr1 semc_sdramcr2 semc_sdramcr3
ccm_cbcdr ccm_cbcmr ccm_cacrr pll_arm pll_sys pfd_528 scb_ccr mpu_ctrl gpr17 core_cycles_10ms
alias_fail_mask alias_base_after lane_word_after
march_errors march_first_addr march_first_exp march_first_got march_diff_bits march_cycles
sd_seq_wr_64k sd_seq_rd_64k oc_seq_wr_64k oc_seq_rd_64k sd_block_x1000 oc_block_x1000
sd_rand_x4096 oc_rand_x4096 sd_sled_nocache oc_sled_nocache
sd_sled_cold oc_sled_cold sd_sled_warm oc_sled_warm done""".split()


class SDP(FastSDP):
    def dcd_write(self, addr: int, dcd: bytes) -> int:
        # DCD_WRITE (0x0A0A): the ROM loads the DCD at `addr` and executes it.
        self._cmd(struct.pack(">HIBIIx", 0x0A0A, addr, 0, len(dcd), 0))
        for off in range(0, len(dcd), 1024):
            chunk = dcd[off:off + 1024]
            self.dev.write(b"\x02" + chunk + b"\x00" * (1024 - len(chunk)))
        self._read_rep()                       # HAB mode
        st = self._read_rep()
        return struct.unpack_from("<I", st, 1)[0]


def build() -> bytes:
    src, elf, binp = (os.path.join(SCRIPT_DIR, "sdram_probe" + e) for e in (".c", ".elf", ".bin"))
    r = subprocess.run([
        GCC,
        "-B", os.path.join(GCC_BASE, "libexec", "gcc", "arm-none-eabi", "9.2.1") + "\\",
        "-B", os.path.join(GCC_BASE, "arm-none-eabi", "bin") + "\\",
        "-isystem", os.path.join(GCC_BASE, "lib", "gcc", "arm-none-eabi", "9.2.1", "include"),
        "-isystem", os.path.join(GCC_BASE, "arm-none-eabi", "include"),
        "-mcpu=cortex-m7", "-mthumb", "-O2", "-ffreestanding", "-fno-builtin",
        "-fno-tree-loop-distribute-patterns", "-nostdlib", "-Wall",
        "-T", os.path.join(SCRIPT_DIR, "link_dtcm.ld"), "-o", elf, src,
    ], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if r.returncode != 0 or r.stdout.strip():
        print(r.stdout)
    if r.returncode != 0:
        sys.exit(1)
    subprocess.run([OBJCOPY, "-O", "binary", elf, binp], check=True)
    code = open(binp, "rb").read()
    assert 0x40 + len(code) < MODE_ADDR - BASE, "probe too big for DTCM below MODE_ADDR"
    return code


def ivt_image(code: bytes) -> bytes:
    sz = ((0x40 + len(code) + 0xFF) // 0x100) * 0x100
    img = bytearray(sz)
    img[0:0x20] = struct.pack("<8I", 0x402000D1, BASE + 0x41, 0, 0, BASE + 0x20, BASE, 0, 0)
    img[0x20:0x2C] = struct.pack("<3I", BASE, sz, 0)
    img[0x40:0x40 + len(code)] = code
    return bytes(img)


def stock_dcd() -> bytes:
    d = open(DUMP, "rb").read(0x2000)
    assert d[0x1000:0x1004] == bytes.fromhex("d1002041"), "IVT header not found in dump"
    hdr = d[0x1030:0x1034]
    assert hdr[0] == 0xD2 and hdr[3] in (0x40, 0x41), f"bad DCD header {hdr.hex()}"
    ln = struct.unpack(">H", hdr[1:3])[0]
    return d[0x1030:0x1030 + ln]


def ping_firmware():
    """Returns (version string, from_flash) or None when no OpenRig firmware answers."""
    try:
        import test_usb_audio_midi as t
        _, _, mo, mi = t.find_devices()
        if mo is None or mi is None:
            return None
        m = t.MidiSession(mo, mi)
        m.send_sysex(bytes.fromhex("F07D4E3201F7"))
        r = m.wait_sysex(0x41, 1.5)
        m.close()
        if not r or len(r) < 23:
            return None
        return f"1.{r[6]}.{r[21]}", r[22]
    except Exception as e:
        print(f"  (MIDI ping failed: {e})")
        return None


def reboot_to_sdp():
    import test_usb_audio_midi as t
    _, _, mo, mi = t.find_devices()
    m = t.MidiSession(mo, mi)
    m.send_sysex(bytes.fromhex("F07D4E327F534450F7"))
    m.close()


def open_sdp(timeout_s: float) -> SDP:
    s = SDP()
    return s if s.open(timeout_s=timeout_s) else None


def retry(s: SDP, fn, tries: int = 3):
    """Runs fn(s); on an SDP HID timeout (seen right after the ROM enumerates) reconnects and retries.
    Returns (result, connection)."""
    for i in range(tries):
        try:
            return fn(s), s
        except TimeoutError:
            if i == tries - 1:
                raise
            print("  (SDP reply timed out; reconnecting)")
            s.close()
            time.sleep(0.5)
            s = open_sdp(5.0)
            s.read_status()


def report(r: dict):
    mhz = r["core_cycles_10ms"] / 10000.0
    ns = lambda c: c / mhz * 1000.0
    mbps = lambda c: 65536 / (c / mhz) if c else 0.0     # bytes per microsecond = MB/s
    print(f"\nCore clock during the test: {mhz:.0f} MHz (OpenRig firmware runs at 600 MHz)")
    br0 = r["semc_br0"]
    ms = (br0 >> 1) & 0x1F
    print(f"SEMC: BR0=0x{br0:08X} (base 0x{br0 & 0xFFFFF000:08X}, {(4096 << ms) / 1048576:g} MB, "
          f"valid={br0 & 1}), SDRAMCR0..3 = "
          f"{r['semc_sdramcr0']:#x} {r['semc_sdramcr1']:#x} {r['semc_sdramcr2']:#x} {r['semc_sdramcr3']:#x}")
    cbcdr, pfd = r["ccm_cbcdr"], r["pfd_528"]
    podf = (cbcdr >> 16) & 7
    if cbcdr & (1 << 6) and not cbcdr & (1 << 7):
        frac = (pfd >> 16) & 0x3F
        print(f"SEMC clock: PLL2 PFD2 {528 * 18 / frac:.0f} MHz / {podf + 1} = {528 * 18 / frac / (podf + 1):.0f} MHz")
    else:
        print(f"SEMC clock: CBCDR=0x{cbcdr:08X} (not PLL2 PFD2; raw)")
    print(f"Caches at entry: CCR=0x{r['scb_ccr']:08X}  MPU_CTRL=0x{r['mpu_ctrl']:X}")
    if r["done"] != 0x600DD00E and r["semc_br0"] & 1 == 0:
        print("SEMC window not valid: the probe stopped before touching SDRAM.")
    al = r["alias_fail_mask"]
    print(f"\nAddress lines (markers 4 B .. 8 MB): {'PASS' if al == 0 else f'FAIL mask=0x{al:08X}'}"
          f" (base after = 0x{r['alias_base_after']:08X})")
    lw = r["lane_word_after"]
    print(f"Byte lanes: {'PASS' if lw == 0xBBCCAA44 else 'FAIL'} (0x{lw:08X}, expect 0xBBCCAA44)")
    me = r["march_errors"]
    print(f"Full 16 MB march (3 passes): {'PASS, 0 errors' if me == 0 else f'FAIL, {me} errors'}"
          f" in {r['march_cycles'] / mhz / 1e6:.2f} s")
    if me:
        print(f"  first at 0x{r['march_first_addr']:08X}: expected 0x{r['march_first_exp']:08X} got "
              f"0x{r['march_first_got']:08X}; bits that differed 0x{r['march_diff_bits']:08X}")
    print("\nSpeed, D-cache off (as in OpenRig firmware)      SDRAM        OCRAM")
    print(f"  sequential write (MB/s)                    {mbps(r['sd_seq_wr_64k']):8.0f}     {mbps(r['oc_seq_wr_64k']):8.0f}")
    print(f"  sequential read  (MB/s)                    {mbps(r['sd_seq_rd_64k']):8.0f}     {mbps(r['oc_seq_rd_64k']):8.0f}")
    print(f"  random single read (ns)                    {ns(r['sd_rand_x4096']) / 4096:8.0f}     {ns(r['oc_rand_x4096']) / 4096:8.0f}")
    sb, ob = ns(r["sd_block_x1000"]) / 1000, ns(r["oc_block_x1000"]) / 1000
    print(f"  looper block, 48 frames r+w (us)           {sb / 1000:8.2f}     {ob / 1000:8.2f}"
          f"   -> {sb / 1e6 * 100:.2f}% of each 1 ms block in SDRAM")
    print("Code fetch, 16 KB NOP sled (us)")
    for k, label in (("nocache", "I-cache off"), ("cold", "I-cache on, cold"), ("warm", "I-cache on, warm")):
        print(f"  {label:<42} {ns(r['sd_sled_' + k]) / 1000:8.1f}     {ns(r['oc_sled_' + k]) / 1000:8.1f}")
    print(f"\nAll stages finished: {'yes' if r['done'] == 0x600DD00E else 'NO (stopped at stage %d)' % r['stage']}")


def main():
    allow_ram = "--allow-ram" in sys.argv
    code = build()
    img = ivt_image(code)
    dcd = stock_dcd()
    print(f"Built sdram_probe.bin ({len(code)} bytes); stock DCD {len(dcd)} bytes")

    s = open_sdp(0.5)
    if not s:
        p = ping_firmware()
        if not p:
            sys.exit("Pedal not found (neither OpenRig firmware over MIDI nor SDP). Is OpenRig holding the MIDI port?")
        ver, from_flash = p
        print(f"Pedal runs firmware v{ver}, {'installed (from flash)' if from_flash else 'from RAM'}")
        if not from_flash and not allow_ram:
            sys.exit("Refusing: the firmware runs from RAM and would be lost. Install it first, or pass --allow-ram.")
        print("Sending REBOOT_TO_SDP ...")
        reboot_to_sdp()
        s = open_sdp(8.0)
        if not s:
            sys.exit("Pedal did not come up in SDP.")
    hab, s = retry(s, lambda c: c.read_status())
    print(f"SDP connected, HAB=0x{hab:08X}")

    # (The pedal's own flash DCD can't be read here: FlexSPI isn't set up for AHB reads in SDP mode.)
    # Never read a SEMC register while its clock is gated: that stalls the bus and freezes the ROM.
    # CCM_CCGR3 (always clocked) bits 5:4 = SEMC gate; the DCD turns it on.
    raw_ccgr3, s = retry(s, lambda c: c.read_mem(0x400FC074, 4))
    semc_clocked = (struct.unpack("<I", raw_ccgr3)[0] >> 4) & 3 != 0
    br0 = 0
    if semc_clocked:
        raw_br0, s = retry(s, lambda c: c.read_mem(0x402F0010, 4))
        br0 = struct.unpack("<I", raw_br0)[0]
    if br0 == 0x8000001B:
        print("SEMC already set up by an earlier DCD_WRITE in this SDP visit (BR0=0x8000001B); the ROM runs a DCD only once")
    else:
        st = s.dcd_write(DCD_LOAD, dcd)
        print(f"DCD_WRITE status 0x{st:08X} ({'OK' if st == SDP_OK_DCD else 'unexpected'})")
        if st != SDP_OK_DCD:
            sys.exit("ROM did not accept the DCD; stopping (power-cycle the pedal to get back to its firmware).")

    spot = bytes((i * 37 + 11) & 0xFF for i in range(1024))
    _, s = retry(s, lambda c: c.write_file(0x80001000, spot))
    back, s = retry(s, lambda c: c.read_mem(0x80001000, 1024))
    print(f"SDP spot check, 1 KB at 0x80001000: {'match' if back == spot else 'MISMATCH'}")

    s.write_file(MODE_ADDR, struct.pack("<I", 0))
    s.write_file(RESULT_ADDR, struct.pack("<I", 0xDEADBEEF))
    s.write_file(BASE, img)
    print("Running the probe (full 16 MB march, ~5-10 s) ...")
    t0 = time.time()
    s.jump_and_run(BASE)
    s.close()

    time.sleep(2.0)
    raw = None
    while time.time() - t0 < 50 and raw is None:
        s2 = open_sdp(1.0)
        if not s2:
            continue
        try:
            time.sleep(0.2)
            s2.read_status()
            raw = s2.read_mem(RESULT_ADDR, 4 * len(FIELDS))
            s = s2
        except Exception:
            s2.close()
            time.sleep(0.3)
    if raw is None:
        sys.exit("No answer from the probe within 50 s (the watchdog returns the pedal to its firmware at 64 s).")
    print(f"Probe answered after {time.time() - t0:.1f} s")

    r = dict(zip(FIELDS, struct.unpack(f"<{len(FIELDS)}I", raw)))
    if r["magic"] != 0x4D415244:
        print(f"Bad result magic 0x{r['magic']:08X}")
    json.dump({"date": time.strftime("%Y-%m-%d %H:%M:%S"), "results": r}, open(OUT_JSON, "w"), indent=1)
    report(r)
    print(f"\nRaw results saved to {OUT_JSON}")

    print("\nResetting the pedal into its installed firmware ...")
    try:
        s.write_file(MODE_ADDR, struct.pack("<I", MODE_RESET))
        s.jump_and_run(BASE)
    finally:
        s.close()
    for _ in range(20):
        time.sleep(0.75)
        p = ping_firmware()
        if p:
            print(f"Pedal is back: firmware v{p[0]}, {'installed (from flash)' if p[1] else 'from RAM'}")
            return
    print("Pedal firmware did not answer yet; if it stays silent, unplug and replug the pedal.")


if __name__ == "__main__":
    main()
