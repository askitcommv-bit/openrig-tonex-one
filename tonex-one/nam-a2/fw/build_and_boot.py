#!/usr/bin/env python3
"""Build ToneX One NAM A2-Lite USB Audio + USB MIDI firmware and boot it into RAM via FastSDP."""
import os, struct, subprocess, sys, time
sys.stdout.reconfigure(line_buffering=True)

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
ROOT_DIR   = os.path.abspath(os.path.join(SCRIPT_DIR, ".."))
PROBE_DIR  = os.path.join(ROOT_DIR, "probe")
sys.path.insert(0, PROBE_DIR)

GCC_BASE = os.environ.get(
    "ARM_GCC_BASE",
    os.path.join(os.path.expanduser("~"), ".platformio", "packages", "toolchain-gccarmnoneeabi"),
)
GCC      = os.path.join(GCC_BASE, "bin", "arm-none-eabi-gcc.exe")
OBJCOPY  = os.path.join(GCC_BASE, "bin", "arm-none-eabi-objcopy.exe")
SIZE     = os.path.join(GCC_BASE, "bin", "arm-none-eabi-size.exe")

BASE_ADDR     = 0x20220000
NAMB_ADDR     = 0x2027D000
NAMB_PATH     = os.path.join(ROOT_DIR, "deps", "tone3000-embedded", "weights", "a2lite.namb")
FMAXF_H       = os.path.join(ROOT_DIR, "bench", "inline_fmaxf.h")
LINK_LD       = os.path.join(SCRIPT_DIR, "link_fw.ld")

COMMON_FLAGS = [
    "-B", os.path.join(GCC_BASE, "libexec", "gcc", "arm-none-eabi", "9.2.1") + "\\",
    "-B", os.path.join(GCC_BASE, "arm-none-eabi", "bin") + "\\",
    "-isystem", os.path.join(GCC_BASE, "lib", "gcc", "arm-none-eabi", "9.2.1", "include"),
    "-isystem", os.path.join(GCC_BASE, "arm-none-eabi", "include"),
    "-mcpu=cortex-m7", "-mthumb",
    "-mfpu=fpv5-sp-d16", "-mfloat-abi=hard",
    "-ffreestanding", "-fno-builtin", "-fno-tree-loop-distribute-patterns",
    "-DNAM_A2LITE_MAX_BUFFER_SIZE=48",
    "-Wall", "-Wextra",
]

SOURCES = [
    ("main.c",    os.path.join(SCRIPT_DIR, "main.c"),    ["-O2"]),
    ("board.c",   os.path.join(SCRIPT_DIR, "board.c"),   ["-O2"]),
    ("codec.c",   os.path.join(SCRIPT_DIR, "codec.c"),   ["-O2"]),
    ("usb_dev.c", os.path.join(SCRIPT_DIR, "usb_dev.c"), ["-O2"]),
    ("qspi_ro.c", os.path.join(SCRIPT_DIR, "qspi_ro.c"), ["-O2"]),
    ("fx.c",      os.path.join(SCRIPT_DIR, "fx.c"),      ["-O3", "-ffast-math"]),
    ("amp_sim.c", os.path.join(SCRIPT_DIR, "amp_sim.c"), ["-O3", "-ffast-math"]),
    ("cab_ir.c",  os.path.join(SCRIPT_DIR, "cab_ir.c"),  ["-O3", "-ffast-math"]),
    ("tuner.c",   os.path.join(SCRIPT_DIR, "tuner.c"),   ["-O3", "-ffast-math"]),
    ("dsp.c",     os.path.join(SCRIPT_DIR, "dsp.c"),     ["-O3", "-ffast-math"]),
    ("namb_reader.c", os.path.join(ROOT_DIR, "deps", "tone3000-embedded", "namb", "namb_reader.c"), ["-O2"]),
    ("nam_a2lite.c",  os.path.join(ROOT_DIR, "deps", "tone3000-embedded", "engines", "cortex-m7", "a2lite", "nam_a2lite.c"),
     ["-O3", "-ffast-math", "-include", FMAXF_H]),
]


def run(cmd):
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if r.stdout.strip():
        print(r.stdout.strip())
    if r.returncode != 0:
        raise SystemExit(r.returncode)


def build():
    build_dir = os.path.join(SCRIPT_DIR, "build")
    os.makedirs(build_dir, exist_ok=True)
    objs = []
    for name, src, extra in SOURCES:
        obj = os.path.join(build_dir, name.replace(".c", ".o"))
        cmd = [GCC] + COMMON_FLAGS + extra + ["-c", src, "-o", obj]
        print(f"CC {name}")
        run(cmd)
        objs.append(obj)

    elf = os.path.join(build_dir, "tonex_nam_a2.elf")
    bin_path = os.path.join(build_dir, "tonex_nam_a2.bin")
    print("LD tonex_nam_a2.elf")
    run([GCC] + COMMON_FLAGS + ["-nostdlib", "-T", LINK_LD] + objs + ["-o", elf])
    run([OBJCOPY, "-O", "binary", elf, bin_path])
    run([SIZE, elf])
    return bin_path


def build_ivt(code: bytes) -> bytes:
    sz = ((0x40 + len(code) + 0xFF) // 0x100) * 0x100
    img = bytearray(sz)
    img[0:0x20] = struct.pack("<8I", 0x402000D1, BASE_ADDR + 0x41, 0, 0, BASE_ADDR + 0x20, BASE_ADDR, 0, 0)
    img[0x20:0x2C] = struct.pack("<3I", BASE_ADDR, sz, 0)
    img[0x40 : 0x40 + len(code)] = code
    return bytes(img)


def maybe_reboot_running_fw_to_sdp():
    """If ToneX One NAM A2-Lite is already running, send MIDI SysEx REBOOT_TO_SDP automatically!"""
    try:
        import test_usb_audio_midi as t
        _, _, mo, mi = t.find_devices()
        if mo is not None and mi is not None:
            print("ToneX One NAM A2-Lite is already running -> sending MIDI SysEx REBOOT_TO_SDP...")
            m = t.MidiSession(mo, mi)
            m.send_sysex(b"\xF0\x7D\x4E\x32\x7F\x53\x44\x50\xF7")
            m.close()
            time.sleep(1.2)
    except Exception:
        pass


def boot(bin_path: str):
    from fast_sdp import FastSDP
    code = open(bin_path, "rb").read()
    namb = open(NAMB_PATH, "rb").read()
    img  = build_ivt(code)
    print(f"Image size: {len(img)} bytes, default a2lite.namb: {len(namb)} bytes")

    sdp = FastSDP()
    if not sdp.open(timeout_s=0.6):
        maybe_reboot_running_fw_to_sdp()
        if not sdp.open(timeout_s=6.0):
            print("ERROR: ToneX One not in SDP mode (1FC9:0135).")
            return 1
    print(f"Connected to SDP (HAB=0x{sdp.read_status():08X}). Uploading a2lite.namb + firmware to RAM...")
    sdp.write_file(NAMB_ADDR, namb)
    sdp.write_file(BASE_ADDR, img)
    print("Jumping to ToneX One NAM A2-Lite firmware! (Zero flash writes)")
    sdp.jump_and_run(BASE_ADDR)
    sdp.close()
    print("Booted! Waiting 2.5s for Windows USB Audio + USB MIDI enumeration...")
    time.sleep(2.5)
    return 0


if __name__ == "__main__":
    bin_path = build()
    if "--build-only" not in sys.argv:
        sys.exit(boot(bin_path))
