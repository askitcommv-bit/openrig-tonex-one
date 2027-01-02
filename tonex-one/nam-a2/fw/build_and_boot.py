#!/usr/bin/env python3
"""Build ToneX One NAM A2-Lite USB Audio + USB MIDI firmware and boot it into RAM via FastSDP."""
import os, re, shutil, struct, subprocess, sys, time, zlib
sys.stdout.reconfigure(line_buffering=True)

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
ROOT_DIR   = os.path.abspath(os.path.join(SCRIPT_DIR, ".."))
PROBE_DIR  = os.path.join(ROOT_DIR, "probe")
sys.path.insert(0, PROBE_DIR)

def _find_gcc_base() -> str:
    env = os.environ.get("ARM_GCC_BASE")
    if env and os.path.isdir(env):
        return env
    pio = os.path.join(os.path.expanduser("~"), ".platformio", "packages", "toolchain-gccarmnoneeabi")
    if os.path.isdir(pio):
        return pio
    which = shutil.which("arm-none-eabi-gcc")
    if which:
        return os.path.dirname(os.path.dirname(os.path.abspath(which)))
    return pio


def _tool_path(base: str, tool: str) -> str:
    exe = os.path.join(base, "bin", tool + (".exe" if os.name == "nt" else ""))
    if os.path.exists(exe):
        return exe
    plain = os.path.join(base, "bin", tool)
    return plain if os.path.exists(plain) else tool


GCC_BASE = _find_gcc_base()
GCC      = _tool_path(GCC_BASE, "arm-none-eabi-gcc")
OBJCOPY  = _tool_path(GCC_BASE, "arm-none-eabi-objcopy")
SIZE     = _tool_path(GCC_BASE, "arm-none-eabi-size")
NM       = _tool_path(GCC_BASE, "arm-none-eabi-nm")
OBJDUMP  = _tool_path(GCC_BASE, "arm-none-eabi-objdump")


def _toolchain_flags() -> list:
    ver = "9.2.1"
    try:
        out = subprocess.check_output([GCC, "-dumpversion"], text=True, stderr=subprocess.DEVNULL).strip()
        if out:
            ver = out
    except Exception:
        pass
    flags = []
    for d in (
        os.path.join(GCC_BASE, "libexec", "gcc", "arm-none-eabi", ver),
        os.path.join(GCC_BASE, "arm-none-eabi", "bin"),
    ):
        if os.path.isdir(d):
            flags += ["-B", d + os.sep]
    for d in (
        os.path.join(GCC_BASE, "lib", "gcc", "arm-none-eabi", ver, "include"),
        os.path.join(GCC_BASE, "arm-none-eabi", "include"),
    ):
        if os.path.isdir(d):
            flags += ["-isystem", d]
    return flags


BASE_ADDR     = 0x20220000
NAMB_ADDR     = 0x2027D000
NAMB_PATH     = os.path.join(ROOT_DIR, "deps", "tone3000-embedded", "weights", "a2lite.namb")
FMAXF_H       = os.path.join(ROOT_DIR, "bench", "inline_fmaxf.h")
LINK_LD       = os.path.join(SCRIPT_DIR, "link_fw.ld")

COMMON_FLAGS = _toolchain_flags() + [
    "-mcpu=cortex-m7", "-mthumb",
    "-mfpu=fpv5-sp-d16", "-mfloat-abi=hard",
    "-ffreestanding", "-fno-builtin", "-fno-tree-loop-distribute-patterns",
    "-DNAM_A2LITE_MAX_BUFFER_SIZE=48",
    "-Wall", "-Wextra", "-Wvla",
    "-ffunction-sections",  # one section per function, so the linker drops unused ones (not -fdata-sections: it changes codegen)
]

SOURCES = [
    ("main.c",    os.path.join(SCRIPT_DIR, "main.c"),    ["-Os"]),
    ("board.c",   os.path.join(SCRIPT_DIR, "board.c"),   ["-Os"]),
    ("sdram.c",   os.path.join(SCRIPT_DIR, "sdram.c"),   ["-Os"]),
    ("cold_stub.c", os.path.join(SCRIPT_DIR, "cold_stub.c"), ["-Os"]),
    ("codec.c",   os.path.join(SCRIPT_DIR, "codec.c"),   ["-O2", "-ffast-math"]),
    ("usb_dev.c", os.path.join(SCRIPT_DIR, "usb_dev.c"), ["-Os"]),
    ("usb_uac2.c", os.path.join(SCRIPT_DIR, "usb_uac2.c"), ["-O2"]),  # UAC2: SDRAM control + ITCM interrupt
    ("usb_host.c", os.path.join(SCRIPT_DIR, "usb_host.c"), ["-Os"]),
    ("usb_role.c", os.path.join(SCRIPT_DIR, "usb_role.c"), ["-Os"]),
    ("tempmon.c", os.path.join(SCRIPT_DIR, "tempmon.c"), ["-Os", "-mlong-calls"]),
    ("qspi_ro.c", os.path.join(SCRIPT_DIR, "qspi_ro.c"), ["-Os", "-mlong-calls"]),
    ("flash_bk.c", os.path.join(SCRIPT_DIR, "flash_bk.c"), ["-Os", "-mlong-calls"]),  # Step 2 verified backup (v1.3.70), all SDRAM
    ("hw_report.c", os.path.join(SCRIPT_DIR, "hw_report.c"), ["-Os", "-mlong-calls"]),  # read-only hardware report (pedal.8, #25), all SDRAM
    ("autosave.c", os.path.join(SCRIPT_DIR, "autosave.c"), ["-Os"]),
    ("pedal_ui.c", os.path.join(SCRIPT_DIR, "pedal_ui.c"), ["-Os"]),
    ("controller_proto.c", os.path.join(SCRIPT_DIR, "controller_proto.c"), ["-Os", "-fno-tree-switch-conversion"]),  # all SDRAM: no switch tables in OCRAM .rodata
    ("fx.c",      os.path.join(SCRIPT_DIR, "fx.c"),      ["-O3", "-ffast-math", "-mfp16-format=ieee"]),  # half-float delay / reverb storage
    ("fx_v16.c",  os.path.join(SCRIPT_DIR, "fx_v16.c"),  ["-Os", "-fno-tree-switch-conversion", "-ffast-math"]),  # M3 extended FX engines (all SDRAM .coldtext; -Os cuts SDRAM I-cache misses & frees Cold staging)
    ("fx_plate.c", os.path.join(SCRIPT_DIR, "fx_plate.c"), ["-O3", "-ffast-math", "-mfp16-format=ieee"]),  # Studio Plate / Cloud tank (ITCM via the cold blob)
    ("fx_spring.c", os.path.join(SCRIPT_DIR, "fx_spring.c"), ["-Os", "-ffast-math"]),  # Clean-room MIT Spring Reverb tank (ITCM via the cold blob)
    ("fx_ringmod.c", os.path.join(SCRIPT_DIR, "fx_ringmod.c"), ["-Os", "-mlong-calls", "-fno-tree-switch-conversion", "-ffast-math"]),  # ring modulator (PR #159), all SDRAM .text.cold
    ("fx_twin.c", os.path.join(SCRIPT_DIR, "fx_twin.c"), ["-Os", "-ffast-math", "-mfp16-format=ieee"]),  # Twin Echo (ITCM via the cold blob)
    ("comp.c",    os.path.join(SCRIPT_DIR, "comp.c"),    ["-O2", "-ffast-math"]),  # -O3 unrolls it to 4.5 KB for no gain
    ("amp_sim.c", os.path.join(SCRIPT_DIR, "amp_sim.c"), ["-O3", "-ffast-math"]),
    ("acoustic.c", os.path.join(SCRIPT_DIR, "acoustic.c"), ["-Os", "-fno-tree-switch-conversion", "-ffast-math"]),
    ("freeze.c", os.path.join(SCRIPT_DIR, "freeze.c"), ["-O3", "-ffast-math"]),
    ("looper.c", os.path.join(SCRIPT_DIR, "looper.c"), ["-O3", "-ffast-math"]),
    ("feedback.c", os.path.join(SCRIPT_DIR, "feedback.c"), ["-Os", "-fno-tree-switch-conversion", "-ffast-math"]),
    ("env_trig.c", os.path.join(SCRIPT_DIR, "env_trig.c"), ["-Os", "-mlong-calls", "-ffast-math"]),
    ("dyneq.c",   os.path.join(SCRIPT_DIR, "dyneq.c"),   ["-O2", "-ffast-math"]),
    ("cab_ir.c",  os.path.join(SCRIPT_DIR, "cab_ir.c"),  ["-O3", "-ffast-math"]),
    ("cab_ir_ac200.c", os.path.join(SCRIPT_DIR, "cab_ir_ac200.c"), ["-Os", "-mlong-calls", "-ffast-math"]),  # 200 ms Acoustic IR tail (SDRAM .coldtext)
    ("tuner.c",   os.path.join(SCRIPT_DIR, "tuner.c"),   ["-O3", "-ffast-math"]),
    ("spectrum.c", os.path.join(SCRIPT_DIR, "spectrum.c"), ["-O3", "-ffast-math", "-mfp16-format=ieee"]),  # EQ graph spectrum (ITCM via the cold blob)
    ("dsp.c",     os.path.join(SCRIPT_DIR, "dsp.c"),     ["-Os", "-ffast-math"]),
    ("ptype.c",   os.path.join(SCRIPT_DIR, "ptype.c"),   ["-Os", "-mlong-calls", "-fno-tree-switch-conversion"]),  # per-type settings (v1.3.55), all SDRAM
    ("scenes.c",  os.path.join(SCRIPT_DIR, "scenes.c"),  ["-Os", "-mlong-calls"]),  # per-preset gapless scenes (v1.4.40), all SDRAM
    ("preset_store.c", os.path.join(SCRIPT_DIR, "preset_store.c"), ["-Os", "-mlong-calls"]),  # 150-slot v2 SDRAM/QSPI store (v1.4.0), all SDRAM
    ("dyneq_store.c", os.path.join(SCRIPT_DIR, "dyneq_store.c"), ["-Os", "-mlong-calls"]),  # Dynamic EQ setting per block (v1.3.73), all SDRAM
    ("eq_store.c",    os.path.join(SCRIPT_DIR, "eq_store.c"),    ["-Os", "-mlong-calls"]),  # Multiband EQ setting per block (v1.3.77), all SDRAM
    ("nam_loader.c", os.path.join(SCRIPT_DIR, "nam_loader.c"), ["-Os", "-mlong-calls"]),
    ("namb_reader.c", os.path.join(ROOT_DIR, "deps", "tone3000-embedded", "namb", "namb_reader.c"), ["-Os", "-mlong-calls"]),
    ("nam_a2lite_ws.c", os.path.join(SCRIPT_DIR, "nam_a2lite_ws.c"),
     ["-O3", "-ffast-math", "-include", FMAXF_H]),
]


IK129_HAL_OVERRIDES = {
    "board.c":    ("board_ik129.c",    os.path.join(SCRIPT_DIR, "board_ik129.c"),    ["-Os"]),
    "codec.c":    ("codec_ik129.c",    os.path.join(SCRIPT_DIR, "codec_ik129.c"),    ["-O2", "-ffast-math"]),
    # The ToneX One's flash reader and writer (same W25Q128JV boot flash, #32). Writes open only once
    # the PCM1863 answered (codec_board_confirmed), so a wrong pick never writes another pedal's flash.
    "qspi_ro.c":  ("qspi_ro.c",        os.path.join(SCRIPT_DIR, "qspi_ro.c"),        ["-Os", "-mlong-calls"]),
    "usb_role.c": ("usb_role_ik129.c", os.path.join(SCRIPT_DIR, "usb_role_ik129.c"), ["-Os"]),
}
IK129_SKIP_SOURCES = {"usb_host.c"}


def _tonex_one_defs():
    env_blk = os.environ.get("DSP_BLOCK_SIZE", "").strip()
    env_osr = os.environ.get("CODEC_OSR", "").strip()
    hiir = os.environ.get("CODEC_HIIR_ORDER") or "6"
    if env_blk:
        osr = env_osr or ("1" if int(env_blk) >= 48 else ("2" if int(env_blk) >= 24 else "4"))
        defs = [
            f"-DDSP_BLOCK_SIZE={env_blk}",
            "-UNAM_A2LITE_MAX_BUFFER_SIZE",
            f"-DNAM_A2LITE_MAX_BUFFER_SIZE={env_blk}",
            f"-DCODEC_OSR={osr}u",
            f"-DCODEC_HIIR_ORDER={hiir}u",
        ]
    else:
        defs = [
            "-DDSP_RUNTIME_AUDIO_MODE=1",
            "-UNAM_A2LITE_MAX_BUFFER_SIZE",
            "-DNAM_A2LITE_MAX_BUFFER_SIZE=48",
            "-DCODEC_OSR=4u",
            f"-DCODEC_HIIR_ORDER={hiir}u",
        ]
    for env_k, def_k in (
        ("CODEC_USE_EDMA", "CODEC_USE_EDMA"),
        ("HW_TX_TARGET_FRAMES", "HW_TX_TARGET_FRAMES"),
    ):
        v = os.environ.get(env_k, "")
        if v:
            defs.append(f"-D{def_k}={v}")
    return defs


def tonex_one_plus_sources(cybt_central: bool = False):
    defs = _tonex_one_defs() + ["-DTONEX_ONE_PLUS"]
    if cybt_central:
        defs.append("-DTONEX_ONE_PLUS_BLE_CENTRAL")
    out = []
    for n, p, f in SOURCES:
        extra = list(defs) + list(f)
        if n == "usb_dev.c":
            extra.append("-mlong-calls")
        out.append((n, p, extra))
    out.append(("bt_cybt.c", os.path.join(SCRIPT_DIR, "bt_cybt.c"), list(defs) + ["-Os", "-mlong-calls", "-fno-tree-switch-conversion"]))
    return out


def ik129_sources():
    env_blk = os.environ.get("DSP_BLOCK_SIZE", "").strip()
    env_osr = os.environ.get("CODEC_OSR", "").strip()
    hiir = os.environ.get("CODEC_HIIR_ORDER") or "6"
    if env_blk:
        osr = env_osr or ("1" if int(env_blk) >= 48 else ("2" if int(env_blk) >= 24 else "4"))
        ik_defs = [
            "-DTONEX_PEDAL_IK129",
            f"-DDSP_BLOCK_SIZE={env_blk}",
            "-UNAM_A2LITE_MAX_BUFFER_SIZE",
            f"-DNAM_A2LITE_MAX_BUFFER_SIZE={env_blk}",
            f"-DCODEC_OSR={osr}u",
            f"-DCODEC_HIIR_ORDER={hiir}u",
        ]
    else:
        ik_defs = [
            "-DTONEX_PEDAL_IK129",
            "-DDSP_RUNTIME_AUDIO_MODE=1",
            "-UNAM_A2LITE_MAX_BUFFER_SIZE",
            "-DNAM_A2LITE_MAX_BUFFER_SIZE=48",
            "-DCODEC_OSR=4u",
            f"-DCODEC_HIIR_ORDER={hiir}u",
        ]
    for env_k, def_k in (
        ("HW_TX_TARGET_FRAMES", "HW_TX_TARGET_FRAMES"),
        ("HW_RX_WM", "HW_RX_WM"),
        ("HW_TX_FIFO_MAX_WORDS", "HW_TX_FIFO_MAX_WORDS"),
    ):
        v = os.environ.get(env_k, "")
        if v:
            ik_defs.append(f"-D{def_k}={v}u")
    out = []
    for src_name, src_path, flags in SOURCES:
        if src_name in IK129_SKIP_SOURCES:
            continue
        if src_name in IK129_HAL_OVERRIDES:
            src_name, src_path, flags = IK129_HAL_OVERRIDES[src_name]
        out.append((src_name, src_path, list(ik_defs) + list(flags)))
    out.append((
        "ik125_panel_ik129.c",
        os.path.join(SCRIPT_DIR, "ik125_panel_ik129.c"),
        list(ik_defs) + ["-Os", "-mlong-calls", "-fno-tree-switch-conversion"],
    ))
    out.append((
        "exp_pedal_ik129.c",
        os.path.join(SCRIPT_DIR, "exp_pedal_ik129.c"),
        list(ik_defs) + ["-Os", "-mlong-calls", "-fno-tree-switch-conversion"],
    ))
    return out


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
            f"COLD_RODATA static const nam_loader_op_t k_nam_loader_ops[{len(ops)}] = {{\n{rows}\n}};\n")
    path = os.path.join(out_dir, "nam_loader_table.h")
    if not os.path.exists(path) or open(path, encoding="utf-8").read() != text:
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)


def check_dtcm_stack_headroom(elf_path: str, min_bytes: int = 12288) -> None:
    """Fail the build if DTCM static data (.bss + .data) leaves less than `min_bytes` below SP (0x2005FF00)."""
    out = subprocess.check_output([NM, elf_path], text=True)
    bss_end = None
    data_end = None
    for line in out.splitlines():
        parts = line.split()
        if len(parts) >= 3 and parts[2] == "__bss_end":
            bss_end = int(parts[0], 16)
        elif len(parts) >= 3 and parts[2] == "__data_end":
            data_end = int(parts[0], 16)
    if bss_end is None or data_end is None:
        raise SystemExit(f"ERROR: __bss_end or __data_end not found in {elf_path}")
    dtcm_end = max(bss_end, data_end)
    sp_top = 0x2005FF00
    headroom = sp_top - dtcm_end
    print(f"DTCM stack headroom: {headroom} bytes (dtcm_end=0x{dtcm_end:08X}, SP=0x{sp_top:08X}, min={min_bytes})")
    if headroom < min_bytes:
        raise SystemExit(
            f"ERROR: DTCM stack headroom {headroom} B < {min_bytes} B! "
            f"Move cold buffers out of DTCM before shipping."
        )


def parse_elf_sections(elf_path: str) -> dict:
    """Parse section VMA/LMA/size from `arm-none-eabi-objdump -h`."""
    out = subprocess.check_output([OBJDUMP, "-h", elf_path], text=True)
    sections = {}
    for line in out.splitlines():
        m = re.match(r"^\s*\d+\s+(\S+)\s+([0-9a-fA-F]+)\s+([0-9a-fA-F]+)\s+([0-9a-fA-F]+)\s+", line)
        if m:
            sections[m.group(1)] = {
                "size": int(m.group(2), 16),
                "vma":  int(m.group(3), 16),
                "lma":  int(m.group(4), 16),
            }
    return sections


def sum_obj_cold_leaks(obj_path: str) -> tuple:
    """Return (.text* bytes, .rodata* bytes) emitted by an object file."""
    secs = parse_elf_sections(obj_path)
    text_b = 0
    rodata_b = 0
    for sec_name, info in secs.items():
        if sec_name == ".text" or sec_name.startswith(".text."):
            text_b += info["size"]
        elif sec_name == ".rodata" or sec_name.startswith(".rodata."):
            rodata_b += info["size"]
    return text_b, rodata_b


PURE_COLD_OBJS = (
    "tempmon.o",
    "controller_proto.o",
    "dyneq_store.o",
    "eq_store.o",
    "flash_bk.o",
    "hw_report.o",
    "cold_stub.o",
    "nam_loader.o",
    "ptype.o",
    "preset_store.o",
    "fx_v16.o",
    "fx_ringmod.o",
    "cab_ir_ac200.o",
    "bt_cybt.o",
)
BASELINE_LEAK_OBJS = ("main.o",)


def parse_map_ocram_bytes(map_path: str) -> dict:
    """Return {obj_basename: bytes_linked_in_ocram_sections} from a GNU ld map file."""
    ocram_secs = {".text.boot", ".itcm"}
    usage = {}
    cur_sec = None
    in_memory_map = False
    with open(map_path, encoding="utf-8", errors="replace") as f:
        for line in f:
            if line.startswith("Linker script and memory map"):
                in_memory_map = True
                continue
            if not in_memory_map:
                continue
            if line and not line[0].isspace():
                cur_sec = line.split()[0]
                continue
            if cur_sec not in ocram_secs:
                continue
            m = re.search(r"\s0x[0-9a-fA-F]+\s+0x([0-9a-fA-F]+)\s+(\S+\.o)\s*$", line)
            if m:
                sz = int(m.group(1), 16)
                base = os.path.basename(m.group(2))
                if sz > 0:
                    usage[base] = usage.get(base, 0) + sz
    return usage


def verify_build_layout(elf_path: str, bin_path: str, cold_path: str, map_path: str, name: str, objs: list) -> None:
    """Enforce OCRAM IVT, ITCM, USBDMA, cold staging, DTCM stack, and cold-object purity."""
    secs = parse_elf_sections(elf_path)
    for req in (".text.boot", ".itcm", ".noinit_itcm", ".ext_itcm", ".usbdma", ".text.cold"):
        if req not in secs:
            raise SystemExit(f"ERROR: missing ELF section {req} in {elf_path}")

    bin_len = os.path.getsize(bin_path)
    ivt_len = ((0x40 + bin_len + 0xFF) // 0x100) * 0x100
    print(f"OCRAM IVT image: {ivt_len} / {OCRAM_IMAGE_MAX} bytes "
          f"({OCRAM_IMAGE_MAX - ivt_len} free; raw bin {bin_len} B)")
    if ivt_len > OCRAM_IMAGE_MAX:
        raise SystemExit(
            f"ERROR: OCRAM IVT image {ivt_len} B > {OCRAM_IMAGE_MAX} B (0x{OCRAM_IMAGE_MAX:X})"
        )

    itcm_main = secs[".itcm"]["size"]
    itcm_noinit = secs[".noinit_itcm"]["size"]
    itcm_ext = secs[".ext_itcm"]["size"]
    itcm_total = itcm_main + itcm_noinit + itcm_ext
    print(f"ITCM usage: {itcm_total} / {ITCM_MAX} bytes ({ITCM_MAX - itcm_total} free; "
          f".itcm={itcm_main}, .noinit_itcm={itcm_noinit}, .ext_itcm={itcm_ext})")
    if itcm_total > ITCM_MAX:
        raise SystemExit(f"ERROR: ITCM usage {itcm_total} B > {ITCM_MAX} B (0x{ITCM_MAX:X})")

    usbdma_end = secs[".usbdma"]["vma"] + secs[".usbdma"]["size"]
    print(f"USBDMA end: 0x{usbdma_end:08X} / 0x{USBDMA_MAX:08X} ({USBDMA_MAX - usbdma_end} free)")
    if usbdma_end > USBDMA_MAX:
        raise SystemExit(f"ERROR: .usbdma end 0x{usbdma_end:08X} > 0x{USBDMA_MAX:08X}")

    cold_len = os.path.getsize(cold_path)
    cold_elf = secs[".text.cold"]["size"] + secs[".ext_itcm"]["size"]
    staging_max = cold_staging_max(COLD_STAGING_ADDR)
    print(f"Cold blob: {cold_len} / {staging_max} bytes ({staging_max - cold_len} below RAM-boot staging limit; "
          f"ELF sections={cold_elf} B)")
    if cold_len > staging_max or cold_elf > staging_max:
        raise SystemExit(
            f"ERROR: cold blob {max(cold_len, cold_elf)} B > RAM-boot staging {staging_max} B (fw/cold.h)"
        )

    check_dtcm_stack_headroom(elf_path, min_bytes=12288)
    ocram_usage = parse_map_ocram_bytes(map_path)

    for obj in objs:
        base = os.path.basename(obj)
        if base in PURE_COLD_OBJS:
            linked_ocram = ocram_usage.get(base, 0)
            if linked_ocram != 0:
                raise SystemExit(
                    f"ERROR: pure cold object {base} linked {linked_ocram} B into OCRAM sections"
                )
            t_b, r_b = sum_obj_cold_leaks(obj)
            # ptype.c calls static inline helpers from fx.h (.text.fx_*), which link_fw.ld
            # routes out of .text.boot into .text.cold without forcing fx.h inline code cold globally.
            if (base == "ptype.o" and r_b != 0) or (base != "ptype.o" and (t_b != 0 or r_b != 0)):
                raise SystemExit(
                    f"ERROR: pure cold object {base} emitted .text*={t_b} B, .rodata*={r_b} B into OCRAM"
                )
        elif base in BASELINE_LEAK_OBJS:
            t_b, r_b = sum_obj_cold_leaks(obj)
            if t_b != 0 or r_b != 0:
                print(f"WARN: baseline OCRAM section telemetry {base}: .text*={t_b} B, .rodata*={r_b} B")


def build(sources=SOURCES, name="tonex_nam_a2"):
    build_dir = os.path.join(SCRIPT_DIR, "build" if name == "tonex_nam_a2" else f"build_{name}")
    os.makedirs(build_dir, exist_ok=True)
    if any(n == "nam_loader.c" for n, _, _ in sources):
        gen_nam_loader_table(build_dir)
        sources = [(n, p, f + ["-I", build_dir] if n == "nam_loader.c" else f) for n, p, f in sources]
    objs = []
    for src_name, src, extra in sources:
        obj = os.path.join(build_dir, src_name.replace(".c", ".o"))
        peel = ["--param", "max-completely-peel-times=2", "--param", "max-completely-peeled-insns=20"] if (src_name not in ("nam_a2lite.c", "nam_a2lite_ws.c") and "-O3" in extra) else []
        cmd = [GCC] + COMMON_FLAGS + extra + peel + ["-c", src, "-o", obj]
        print(f"CC {src_name}")
        run(cmd)
        objs.append(obj)

    elf = os.path.join(build_dir, f"{name}.elf")
    map_path = os.path.join(build_dir, f"{name}.map")
    bin_path = os.path.join(build_dir, f"{name}.bin")
    cold_path = os.path.join(build_dir, f"{name}.cold.bin")
    print(f"LD {name}.elf")
    run([GCC] + COMMON_FLAGS + ["-nostdlib", "-Wl,--gc-sections", f"-Wl,-Map={map_path}", "-T", LINK_LD] + objs + ["-o", elf])
    # Drop .text.cold from the OCRAM image. Its VMA is SDRAM and its LMA is a
    # dummy region, so a whole-ELF objcopy would be huge. The boot path parks
    # tonex_nam_a2.cold.bin in OCRAM; the firmware copies it after SEMC init.
    run([OBJCOPY, "-O", "binary", "--remove-section=.text.cold", "--remove-section=.ext_itcm", elf, bin_path])
    run([OBJCOPY, "-O", "binary", "--only-section=.text.cold", "--only-section=.ext_itcm", elf, cold_path])
    run([SIZE, "-A", elf])
    cold_len = os.path.getsize(cold_path)
    staging_max = cold_staging_max(COLD_STAGING_ADDR)
    if name in ("tonex_nam_a2", "ik129", "tonex_one_plus", "tonex_one_plus_cybt"):
        verify_build_layout(elf, bin_path, cold_path, map_path, name, objs)
    else:
        print(f"OCRAM bin {os.path.getsize(bin_path)} bytes, cold {cold_len} bytes "
              f"({staging_max - cold_len} below the RAM-boot staging limit)")
        if cold_len > staging_max:
            raise SystemExit(f"ERROR: cold blob {cold_len} bytes > RAM-boot staging {staging_max} (fw/cold.h)")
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
ITCM_MAX        = 0x20000
USBDMA_MAX      = 0x20248000
# Must match COLD_STAGING_ADDR / COLD_PRELOAD_FLAG_ADDR / COLD_MAGIC in fw/cold.h.
# Staging starts at 0x20242000 (reclaiming NOLOAD .usbdma + OCRAM2 preset pools before
# codec_init()/usb_role_init()/preset_store_init() run; +24 KB headroom on all 3 boards).
# Do not run the stock DCD here: it rewrites PLL_USB1, PFD_480 and CBCDR's AHB divider.
COLD_STAGING_ADDR = 0x20242000  # shared ToneX One / ik129 / ToneX One+ boot-only staging (v1.4.45+)
COLD_PRELOAD_FLAG_ADDR = 0x2027C020
COLD_FLASH_MAX = 0x40000  # the cold blob's flash slot (cold.h, 256 KB in v1.4.0)


def cold_staging_max(staging_addr: int) -> int:
    """Up to the flag, not the NAM blob: the flag sits inside the staging pool (#32), and never past
    the 256 KB the firmware copies from it."""
    return min(COLD_PRELOAD_FLAG_ADDR - staging_addr, COLD_FLASH_MAX)


COLD_STAGING_MAX = cold_staging_max(COLD_STAGING_ADDR)
COLD_MAGIC = 0x444C4F43


def boot(bin_path: str):
    from fast_sdp import FastSDP
    code = open(bin_path, "rb").read()
    cold_path = bin_path.replace(".bin", ".cold.bin")
    if not os.path.exists(cold_path):  # without it the firmware halts, and only a replug brings the pedal back
        raise SystemExit(f"refusing RAM boot: {cold_path} is missing")
    cold = open(cold_path, "rb").read()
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


def _audit_cybt_hcd(data: bytes) -> None:
    off = 0
    launches = 0
    while off < len(data):
        if off + 3 > len(data):
            raise SystemExit("REFUSED: truncated CYBT HCD record header")
        op, plen = struct.unpack_from("<HB", data, off)
        if off + 3 + plen > len(data):
            raise SystemExit("REFUSED: truncated CYBT HCD record payload")
        payload = data[off + 3 : off + 3 + plen]
        off += 3 + plen
        if op == 0xFC4C:
            if plen < 4:
                raise SystemExit("REFUSED: short CYBT WRITE_RAM record")
            addr = struct.unpack_from("<I", payload, 0)[0]
            dlen = plen - 4
            if addr >= 0x01000000 or dlen > (0x01000000 - addr):
                raise SystemExit(f"REFUSED: non-RAM CYBT WRITE_RAM range 0x{addr:08X}+{dlen}")
        elif op == 0xFC4E:
            if plen != 4 or off != len(data):
                raise SystemExit("REFUSED: CYBT LAUNCH_RAM must be a 4-byte final record")
            launch_addr = struct.unpack_from("<I", payload, 0)[0]
            if launch_addr >= 0x01000000 and launch_addr != 0xFFFFFFFF:
                raise SystemExit(f"REFUSED: non-RAM CYBT LAUNCH_RAM address 0x{launch_addr:08X}")
            launches += 1
        else:
            raise SystemExit(f"REFUSED: forbidden CYBT HCD opcode 0x{op:04X}")
    if launches != 1:
        raise SystemExit(f"REFUSED: expected 1 CYBT LAUNCH_RAM record, got {launches}")


def boot_tonex_one_plus(bin_path: str, cybt_central: bool = False) -> int:
    """Strictly RAM-only SDP boot for TONEX ONE+ (zero flash writes; never touches other pedals)."""
    from pathlib import Path
    import ik129_boot
    bp = Path(bin_path)
    namb = Path(SCRIPT_DIR).parents[1] / "software" / "assets" / "firmware" / "a2lite.namb"
    if not namb.exists():
        namb = Path(NAMB_PATH)
    code = bp.read_bytes()
    cold_path = bp.with_suffix(".cold.bin")
    if not cold_path.exists():
        raise SystemExit(f"refusing RAM boot: {cold_path} is missing")
    cold = cold_path.read_bytes()
    namb_bytes = namb.read_bytes()
    img = ik129_boot.build_ivt(code)
    cybt_staged = b""
    if cybt_central and os.environ.get("OPENRIG_CYBT_STOCK") != "1":
        hcd_path = Path(SCRIPT_DIR) / "cybt" / "openrig_cybt.hcd"
        if not hcd_path.exists():
            hcd_path = Path(SCRIPT_DIR).parents[1] / "software" / "assets" / "firmware" / "openrig_cybt.hcd"
        if hcd_path.exists():
            hcd = hcd_path.read_bytes()
            _audit_cybt_hcd(hcd)
            if 16 + len(hcd) > ik129_boot.CYBT_HCD_STAGING_MAX:
                raise SystemExit(f"REFUSED: openrig_cybt.hcd ({len(hcd)} B) exceeds OCRAM staging")
            cybt_staged = struct.pack("<4I", ik129_boot.CYBT_HCD_MAGIC, len(hcd), zlib.crc32(hcd) & 0xFFFFFFFF, 0) + hcd
        else:
            print("NOTE: --cybt-central enabled but openrig_cybt.hcd not found; booting with stock IK BLE fallback.")
    print(f"tonex-one-plus image: {len(img)} B, cold: {len(cold)} B, a2lite.namb: {len(namb_bytes)} B"
          + (f", cybt_hcd: {len(cybt_staged) - 16} B" if cybt_staged else ""))
    if len(img) > OCRAM_IMAGE_MAX:
        raise SystemExit(f"REFUSED: image {len(img)} > OCRAM_IMAGE_MAX {OCRAM_IMAGE_MAX}")
    if len(cold) > COLD_STAGING_MAX:
        raise SystemExit(f"REFUSED: cold {len(cold)} > COLD_STAGING_MAX {COLD_STAGING_MAX}")
    if cold and cold in code:
        raise SystemExit("refusing RAM boot: cold bytes are still inside the OCRAM image")
    if not ik129_boot.sdp_present():
        try:
            import ctypes
            if SCRIPT_DIR not in sys.path:
                sys.path.insert(0, SCRIPT_DIR)
            import test_usb_audio_midi as t
            mo = mi = None
            for i in range(t.winmm.midiOutGetNumDevs()):
                c = t.MIDIOUTCAPSW(); t.winmm.midiOutGetDevCapsW(i, ctypes.byref(c), ctypes.sizeof(c))
                if "ToneX One+" in c.szPname: mo = i
            for i in range(t.winmm.midiInGetNumDevs()):
                c = t.MIDIINCAPSW(); t.winmm.midiInGetDevCapsW(i, ctypes.byref(c), ctypes.sizeof(c))
                if "ToneX One+" in c.szPname: mi = i
            if mo is not None and mi is not None:
                m = t.MidiSession(mo, mi)
                time.sleep(0.15)
                pong = None
                for _ in range(3):
                    m.send_sysex(b"\xF0\x7D\x4E\x32\x01\xF7")
                    pong = m.wait_sysex(0x41, 0.8)
                    if pong is not None:
                        break
                bid = pong[23] if pong is not None and len(pong) >= 26 and pong[23] != 0xF7 else None
                if bid == 3:
                    print("OpenRig running on TONEX ONE+ -> sending REBOOT_TO_SDP...")
                    m.send_sysex(b"\xF0\x7D\x4E\x32\x7F\x53\x44\x50\xF7")
                    time.sleep(0.1)
                m.close()
                if bid == 3:
                    deadline = time.monotonic() + 6.0
                    while time.monotonic() < deadline and not ik129_boot.sdp_present():
                        time.sleep(0.2)
        except Exception as exc:
            print(f"WARN: auto-reboot from ToneX One+ MIDI failed: {exc}")
    if not ik129_boot.sdp_present():
        try:
            import serial, serial.tools.list_ports
            com = next((p.device for p in serial.tools.list_ports.comports() if p.vid == 0x1963 and p.pid == 0x00EB), None)
            if com:
                print(f"Switching stock TONEX ONE+ on {com} into NXP ROM SDP...")
                with serial.Serial(com, 115200, timeout=1) as s:
                    s.dtr = True
                    s.rts = True
                    s.reset_input_buffer()
                    s.write(ik129_boot.ENTER_SDP_IK129)
                    time.sleep(0.3)
                deadline = time.monotonic() + 10.0
                while time.monotonic() < deadline and not ik129_boot.sdp_present():
                    time.sleep(0.2)
        except Exception as exc:
            print(f"WARN: auto-reboot from stock TONEX ONE+ COM failed: {exc}")
    if not ik129_boot.sdp_present():
        print("ERROR: TONEX ONE+ not in SDP mode (1FC9:0135).")
        return 1
    with ik129_boot.Ik129Sdp() as sdp:
        hab, err = sdp.error_status()
        print(f"Connected to NXP SDP: HAB=0x{hab:08x} ERR=0x{err:08x}")
        if cybt_staged:
            sdp.write_cybt_hcd_ocram(cybt_staged)
        if cold:
            sdp.write_file_ocram(COLD_STAGING_ADDR, cold)
        sdp.write_file_ocram(NAMB_ADDR, namb_bytes)
        sdp.write_file_ocram(BASE_ADDR, img)
        if cold:
            sdp.write_file_ocram(COLD_PRELOAD_FLAG_ADDR, struct.pack("<I", COLD_MAGIC))
        sdp.jump_ocram(BASE_ADDR)
    print("Booted OpenRig on TONEX ONE+ (RAM-only)! Waiting 2.5 s for USB + BLE bring-up...")
    time.sleep(2.5)
    return 0


if __name__ == "__main__":
    import argparse
    args = argparse.ArgumentParser(description="Builds the firmware, then starts it on the pedal from RAM (nothing is written to flash).")
    args.add_argument("--build-only", action="store_true", help="build, leave the pedal alone")
    args.add_argument("--board", choices=("tonex-one", "ik129", "tonex-one-plus"), default="tonex-one", help="ik129 = the full-size TONEX Pedal; tonex-one-plus = TONEX ONE+")
    args.add_argument("--cybt-central", action="store_true", help="opt-in TONEX ONE+ build with RAM-only CYBT BLE-MIDI Central loader (also OPENRIG_CYBT_CENTRAL=1)")
    args = args.parse_args()
    cybt_central = args.cybt_central or os.environ.get("OPENRIG_CYBT_CENTRAL") == "1"
    if cybt_central and args.board != "tonex-one-plus":
        raise SystemExit("ERROR: --cybt-central / OPENRIG_CYBT_CENTRAL=1 is only valid with --board tonex-one-plus")
    if args.board == "ik129":
        bin_path = build(sources=ik129_sources(), name="ik129")
        if not args.build_only:
            from pathlib import Path
            import ik129_boot
            namb = Path(SCRIPT_DIR).parents[1] / "software" / "assets" / "firmware" / "a2lite.namb"
            if not namb.exists():
                namb = Path(NAMB_PATH)
            ik129_boot.boot_ik129(Path(bin_path), namb)
    elif args.board == "tonex-one-plus":
        out_name = "tonex_one_plus_cybt" if cybt_central else "tonex_one_plus"
        bin_path = build(sources=tonex_one_plus_sources(cybt_central=cybt_central), name=out_name)
        if cybt_central:
            from pathlib import Path
            bp = Path(bin_path)
            assets_fw = Path(SCRIPT_DIR).parents[1] / "software" / "assets" / "firmware"
            if assets_fw.is_dir():
                shutil.copy2(bp, assets_fw / "tonex_one_plus_cybt.bin")
                shutil.copy2(bp.with_suffix(".cold.bin"), assets_fw / "tonex_one_plus_cybt.cold.bin")
                print(f"Staged local opt-in assets -> {assets_fw / 'tonex_one_plus_cybt.{bin,cold.bin}'}")
        if not args.build_only:
            sys.exit(boot_tonex_one_plus(bin_path, cybt_central=cybt_central))
    else:
        t1_defs = _tonex_one_defs()
        t1_sources = [(n, p, list(t1_defs) + list(f)) for n, p, f in SOURCES]
        bin_path = build(sources=t1_sources, name="tonex_nam_a2")
        if not args.build_only:
            sys.exit(boot(bin_path))
