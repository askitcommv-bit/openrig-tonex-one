#!/usr/bin/env python3
"""Build ToneX One NAM A2-Lite USB Audio + USB MIDI firmware and boot it into RAM via FastSDP."""
import os, re, struct, subprocess, sys, time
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
    "-ffunction-sections",  # one section per function, so the linker drops unused ones (not -fdata-sections: it changes codegen)
]

SOURCES = [
    ("main.c",    os.path.join(SCRIPT_DIR, "main.c"),    ["-Os"]),
    ("board.c",   os.path.join(SCRIPT_DIR, "board.c"),   ["-Os"]),
    ("sdram.c",   os.path.join(SCRIPT_DIR, "sdram.c"),   ["-Os"]),
    ("cold_stub.c", os.path.join(SCRIPT_DIR, "cold_stub.c"), ["-Os"]),
    ("codec.c",   os.path.join(SCRIPT_DIR, "codec.c"),   ["-Os"]),
    ("usb_dev.c", os.path.join(SCRIPT_DIR, "usb_dev.c"), ["-Os"]),
    ("usb_uac2.c", os.path.join(SCRIPT_DIR, "usb_uac2.c"), ["-O2"]),  # UAC2: SDRAM control + ITCM interrupt
    ("usb_host.c", os.path.join(SCRIPT_DIR, "usb_host.c"), ["-Os"]),
    ("usb_role.c", os.path.join(SCRIPT_DIR, "usb_role.c"), ["-Os"]),
    ("qspi_ro.c", os.path.join(SCRIPT_DIR, "qspi_ro.c"), ["-Os", "-mlong-calls"]),
    ("autosave.c", os.path.join(SCRIPT_DIR, "autosave.c"), ["-Os"]),
    ("pedal_ui.c", os.path.join(SCRIPT_DIR, "pedal_ui.c"), ["-Os"]),
    ("controller_proto.c", os.path.join(SCRIPT_DIR, "controller_proto.c"), ["-Os", "-fno-tree-switch-conversion"]),  # all SDRAM: no switch tables in OCRAM .rodata
    ("fx.c",      os.path.join(SCRIPT_DIR, "fx.c"),      ["-O3", "-ffast-math", "-mfp16-format=ieee"]),  # half-float delay / reverb storage
    ("fx_plate.c", os.path.join(SCRIPT_DIR, "fx_plate.c"), ["-O3", "-ffast-math", "-mfp16-format=ieee"]),  # Studio Plate / Cloud tank (ITCM via the cold blob)
    ("comp.c",    os.path.join(SCRIPT_DIR, "comp.c"),    ["-O2", "-ffast-math"]),  # -O3 unrolls it to 4.5 KB for no gain
    ("amp_sim.c", os.path.join(SCRIPT_DIR, "amp_sim.c"), ["-O3", "-ffast-math"]),
    ("acoustic.c", os.path.join(SCRIPT_DIR, "acoustic.c"), ["-O3", "-ffast-math"]),
    ("freeze.c", os.path.join(SCRIPT_DIR, "freeze.c"), ["-O3", "-ffast-math"]),
    ("looper.c", os.path.join(SCRIPT_DIR, "looper.c"), ["-O3", "-ffast-math"]),
    ("feedback.c", os.path.join(SCRIPT_DIR, "feedback.c"), ["-O2", "-ffast-math"]),
    ("cab_ir.c",  os.path.join(SCRIPT_DIR, "cab_ir.c"),  ["-O3", "-ffast-math"]),
    ("tuner.c",   os.path.join(SCRIPT_DIR, "tuner.c"),   ["-O3", "-ffast-math"]),
    ("spectrum.c", os.path.join(SCRIPT_DIR, "spectrum.c"), ["-O3", "-ffast-math", "-mfp16-format=ieee"]),  # EQ graph spectrum (ITCM via the cold blob)
    ("dsp.c",     os.path.join(SCRIPT_DIR, "dsp.c"),     ["-O3", "-ffast-math"]),
    ("ptype.c",   os.path.join(SCRIPT_DIR, "ptype.c"),   ["-Os", "-mlong-calls", "-fno-tree-switch-conversion"]),  # per-type settings (v1.3.55), all SDRAM
    ("nam_loader.c", os.path.join(SCRIPT_DIR, "nam_loader.c"), ["-Os", "-mlong-calls"]),
    ("namb_reader.c", os.path.join(ROOT_DIR, "deps", "tone3000-embedded", "namb", "namb_reader.c"), ["-Os", "-mlong-calls"]),
    ("nam_a2lite.c",  os.path.join(ROOT_DIR, "deps", "tone3000-embedded", "engines", "cortex-m7", "a2lite", "nam_a2lite.c"),
     ["-O3", "-ffast-math", "-include", FMAXF_H]),
]


def run(cmd):
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if r.stdout.strip():
        print(r.stdout.strip())
    if r.returncode != 0:
        raise SystemExit(r.returncode)


# USB host feasibility test (RAM-only, never installed): no audio engine, see usbh_test.c.
USBH_TEST_SOURCES = [
    ("usbh_test.c", os.path.join(SCRIPT_DIR, "usbh_test.c"), ["-Os"]),
    ("board.c",     os.path.join(SCRIPT_DIR, "board.c"),     ["-Os"]),
    ("codec.c",     os.path.join(SCRIPT_DIR, "codec.c"),     ["-Os"]),
    ("usb_dev.c",   os.path.join(SCRIPT_DIR, "usb_dev.c"),   ["-Os"]),
    ("usb_uac2.c",  os.path.join(SCRIPT_DIR, "usb_uac2.c"),  ["-O2"]),  # linked, never offered (no SDRAM)
    ("sdram.c",     os.path.join(SCRIPT_DIR, "sdram.c"),     ["-Os"]),
    ("qspi_ro.c",   os.path.join(SCRIPT_DIR, "qspi_ro.c"),   ["-Os"]),
]


NAM_ENGINE_C = os.path.join(ROOT_DIR, "deps", "tone3000-embedded", "engines", "cortex-m7", "a2lite", "nam_a2lite.c")


def gen_nam_loader_table(out_dir):
    """Writes nam_loader_table.h: the copy steps of the engine's generated nam_a2lite_load_weights(),
    as data for fw/nam_loader.c. Stops the build if that function has any other shape."""
    src = open(NAM_ENGINE_C, encoding="utf-8").read()
    m = re.search(r"^int nam_a2lite_load_weights\(nam_a2lite_weights_t\* dst, const float\* weights, int num_weights\) \{\n(.*?)^\}",
                  src, re.S | re.M)
    if not m:
        raise SystemExit("nam_loader: nam_a2lite_load_weights() not found in the engine source")
    lines = [l.strip() for l in m.group(1).splitlines() if l.strip()]
    head = re.fullmatch(r"if \(num_weights != (\d+)\) return -1;", lines[0])
    if not head or lines[1] != "const float* w = weights;" or lines[-2:] != ["dst->head_scale = *w++;", "return 0;"]:
        raise SystemExit("nam_loader: the engine's weight loader changed shape; update fw/nam_loader.c")
    total, ops, used = int(head.group(1)), [], 0
    for l in lines[2:-2]:
        c = re.fullmatch(r"nam_ld_conv\(dst->la0_w \+ (\d+), &w, (\d+), (\d+), (\d+)\);", l)
        k = re.fullmatch(r"nam_ld_copy\(dst->la0_w \+ (\d+), &w, (\d+)\);", l)
        if c:
            off, cin, cout, taps = map(int, c.groups())
            if cin == 0:
                raise SystemExit(f"nam_loader: conv with cin 0: {l}")
            ops.append((off, cin, cout, taps)); used += cin * cout * taps
        elif k:
            off, n = map(int, k.groups())
            ops.append((off, 0, 0, n)); used += n
        else:
            raise SystemExit(f"nam_loader: unexpected line in the engine's weight loader: {l}")
    if any(o[0] > 0xFFFF or max(o[1:]) > 0xFF for o in ops) or used + 1 != total:
        raise SystemExit(f"nam_loader: table out of range or weight count mismatch ({used} + 1 != {total})")
    rows = ",\n".join(f"    {{ {o[0]}u, {o[1]}u, {o[2]}u, {o[3]}u }}" for o in ops)
    text = ("/* Generated by build_and_boot.py from nam_a2lite_load_weights() in nam_a2lite.c - do not edit */\n"
            f"#define NAM_LOADER_NUM_WEIGHTS {total}\n"
            f"static const nam_loader_op_t k_nam_loader_ops[{len(ops)}] = {{\n{rows}\n}};\n")
    path = os.path.join(out_dir, "nam_loader_table.h")
    if not os.path.exists(path) or open(path, encoding="utf-8").read() != text:
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)


def build(sources=SOURCES, name="tonex_nam_a2"):
    build_dir = os.path.join(SCRIPT_DIR, "build" if name == "tonex_nam_a2" else f"build_{name}")
    os.makedirs(build_dir, exist_ok=True)
    if any(n == "nam_loader.c" for n, _, _ in sources):
        gen_nam_loader_table(build_dir)
        sources = [(n, p, f + ["-I", build_dir] if n == "nam_loader.c" else f) for n, p, f in sources]
    objs = []
    for src_name, src, extra in sources:
        obj = os.path.join(build_dir, src_name.replace(".c", ".o"))
        cmd = [GCC] + COMMON_FLAGS + extra + ["-c", src, "-o", obj]
        print(f"CC {src_name}")
        run(cmd)
        objs.append(obj)

    elf = os.path.join(build_dir, f"{name}.elf")
    bin_path = os.path.join(build_dir, f"{name}.bin")
    cold_path = os.path.join(build_dir, f"{name}.cold.bin")
    print(f"LD {name}.elf")
    run([GCC] + COMMON_FLAGS + ["-nostdlib", "-Wl,--gc-sections", "-T", LINK_LD] + objs + ["-o", elf])
    # Drop .text.cold from the OCRAM image. Its VMA is SDRAM and its LMA is a
    # dummy region, so a whole-ELF objcopy would be huge. The boot path parks
    # tonex_nam_a2.cold.bin in OCRAM; the firmware copies it after SEMC init.
    run([OBJCOPY, "-O", "binary", "--remove-section=.text.cold", "--remove-section=.ext_itcm", elf, bin_path])
    run([OBJCOPY, "-O", "binary", "--only-section=.text.cold", "--only-section=.ext_itcm", elf, cold_path])
    run([SIZE, "-A", elf])
    print(f"OCRAM bin {os.path.getsize(bin_path)} bytes, cold {os.path.getsize(cold_path)} bytes")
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
            m.send_sysex(b"\xF0\x7D\x4E\x32\x01\xF7")  # PING first: v1.3.46+ runs REBOOT_TO_SDP for the editor only
            time.sleep(0.05)
            m.send_sysex(b"\xF0\x7D\x4E\x32\x7F\x53\x44\x50\xF7")
            m.close()
            time.sleep(1.2)
    except Exception:
        pass


# OCRAM window the RAM image is allowed to occupy (link_fw.ld). Past this is USB DMA.
OCRAM_IMAGE_MAX = 0x22000
# Must match COLD_STAGING_ADDR / COLD_PRELOAD_FLAG_ADDR / COLD_MAGIC in fw/cold.h.
# Staging sits in the capture pool, which dsp_init fills only after sdram_init copies it out.
# Do not run the stock DCD here: it rewrites PLL_USB1, PFD_480 and CBCDR's AHB divider.
COLD_STAGING_ADDR = 0x20260000
COLD_STAGING_MAX = 0x2027D000 - COLD_STAGING_ADDR
COLD_PRELOAD_FLAG_ADDR = 0x2027C020
COLD_MAGIC = 0x444C4F43


def boot(bin_path: str):
    from fast_sdp import FastSDP
    code = open(bin_path, "rb").read()
    cold_path = bin_path.replace(".bin", ".cold.bin")
    cold = open(cold_path, "rb").read() if os.path.exists(cold_path) else b""
    namb = open(NAMB_PATH, "rb").read()
    img  = build_ivt(code)
    print(f"Image size: {len(img)} bytes, cold: {len(cold)} bytes, a2lite.namb: {len(namb)} bytes")
    if len(img) > OCRAM_IMAGE_MAX:
        raise SystemExit(
            f"refusing RAM boot: image is {len(img)} bytes, OCRAM slot is {OCRAM_IMAGE_MAX}"
        )
    # The cold blob is written to SDRAM, never appended into this OCRAM image.
    if cold and cold in code:
        raise SystemExit("refusing RAM boot: cold bytes are still inside the OCRAM image")

    sdp = FastSDP()
    if not sdp.open(timeout_s=0.6):
        maybe_reboot_running_fw_to_sdp()
        if not sdp.open(timeout_s=6.0):
            print("ERROR: ToneX One not in SDP mode (1FC9:0135).")
            return 1
    print(f"Connected to SDP (HAB=0x{sdp.read_status():08X}).")

    if cold:
        if len(cold) > COLD_STAGING_MAX:
            raise SystemExit(
                f"refusing RAM boot: cold blob is {len(cold)} bytes, staging holds {COLD_STAGING_MAX}"
            )
        sdp.write_file(COLD_STAGING_ADDR, cold)
        print(f"Parked cold blob at 0x{COLD_STAGING_ADDR:08X} ({len(cold)} bytes); firmware copies it after SEMC init")

    print("Uploading a2lite.namb + firmware to OCRAM (zero flash writes)...")
    sdp.write_file(NAMB_ADDR, namb)
    sdp.write_file(BASE_ADDR, img)
    if cold:
        # Last, so the ROM stack cannot wipe it during the big uploads.
        sdp.write_file(COLD_PRELOAD_FLAG_ADDR, struct.pack("<I", COLD_MAGIC))
    print("Jumping to ToneX One NAM A2-Lite firmware!")
    sdp.jump_and_run(BASE_ADDR)
    sdp.close()
    print("Booted! Waiting 2.5s for Windows USB Audio + USB MIDI enumeration...")
    time.sleep(2.5)
    return 0


if __name__ == "__main__":
    bin_path = build()
    if "--build-only" not in sys.argv:
        sys.exit(boot(bin_path))
