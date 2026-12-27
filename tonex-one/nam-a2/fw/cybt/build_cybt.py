#!/usr/bin/env python3
"""Build RAM-only (DIRECT_LOAD=1) dual-role CYW20706A2 firmware for TONEX ONE+ CYBT-343026-01.

Produces openrig_cybt.hcd containing ONLY 0xFC4C (WRITE_RAM) and 0xFC4E (LAUNCH_RAM)
records -- zero SFLASH writes; power cycling always returns the module to stock IK firmware.

Requires Infineon public ModusToolbox BT SDK repos checked out under --sdk-dir (or CYBT_SDK_DIR):
  20706A2, TARGET_CYBT-343026-EVAL, btsdk-include, btsdk-tools
"""
import argparse
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path

APP_DIR = Path(__file__).resolve().parent


def posix(p: Path) -> str:
    return str(p).replace("\\", "/")


def find_gcc() -> str:
    exe = "arm-none-eabi-gcc.exe" if os.name == "nt" else "arm-none-eabi-gcc"
    env = os.environ.get("ARM_GCC_BASE")
    if env:
        p = Path(env) / "bin" / exe
        if p.exists():
            return str(p)
    pio = Path.home() / ".platformio" / "packages" / "toolchain-gccarmnoneeabi" / "bin" / exe
    if pio.exists():
        return str(pio)
    w = shutil.which("arm-none-eabi-gcc")
    if w:
        return w
    raise SystemExit("ERROR: arm-none-eabi-gcc not found (checked ARM_GCC_BASE, PlatformIO toolchain, and PATH)")


def find_perl() -> str:
    w = shutil.which("perl")
    if w:
        return w
    git_perl = Path(r"C:\Program Files\Git\usr\bin\perl.exe")
    if git_perl.exists():
        return str(git_perl)
    raise SystemExit("ERROR: perl not found on PATH")


def find_cgs(sdk: Path) -> str:
    tools = sdk / "btsdk-tools"
    if os.name == "nt":
        p = tools / "Windows" / "CGS" / "cgs.exe"
    elif platform.system() == "Darwin":
        p = tools / "OSX" / "CGS" / "cgs"
    else:
        p = tools / "Linux64" / "CGS" / "cgs"
    if not p.exists():
        raise SystemExit(f"ERROR: CGS tool not found at {p}")
    return str(p)


def run(cmd, capture=False):
    r = subprocess.run(cmd, capture_output=capture, text=True)
    if r.returncode != 0:
        if capture:
            print(r.stdout)
            print(r.stderr, file=sys.stderr)
        raise SystemExit(f"Command failed ({r.returncode}): {' '.join(str(c) for c in cmd)}")
    return r


def audit_hcd(hcd_path: Path) -> None:
    data = hcd_path.read_bytes()
    off = 0
    writes = 0
    launches = 0
    min_addr = 0xFFFFFFFF
    max_addr = 0
    while off < len(data):
        if off + 3 > len(data):
            raise SystemExit("ERROR: truncated HCD record header")
        op, plen = struct.unpack_from("<HB", data, off)
        if off + 3 + plen > len(data):
            raise SystemExit("ERROR: truncated HCD record payload")
        payload = data[off + 3 : off + 3 + plen]
        off += 3 + plen
        if op == 0xFC4C:
            if plen < 4:
                raise SystemExit("ERROR: short WRITE_RAM record")
            addr = struct.unpack_from("<I", payload, 0)[0]
            dlen = plen - 4
            if addr >= 0x01000000 or dlen > (0x01000000 - addr):
                raise SystemExit(f"REFUSED: non-RAM WRITE_RAM range 0x{addr:08X}+{dlen}")
            min_addr = min(min_addr, addr)
            max_addr = max(max_addr, addr + dlen)
            writes += 1
        elif op == 0xFC4E:
            if plen != 4 or off != len(data):
                raise SystemExit("REFUSED: LAUNCH_RAM must be a 4-byte final record")
            launch_addr = struct.unpack_from("<I", payload, 0)[0]
            if launch_addr >= 0x01000000 and launch_addr != 0xFFFFFFFF:
                raise SystemExit(f"REFUSED: non-RAM LAUNCH_RAM address 0x{launch_addr:08X}")
            launches += 1
        else:
            raise SystemExit(f"REFUSED: forbidden HCD opcode 0x{op:04X}")
    if launches != 1:
        raise SystemExit(f"REFUSED: expected exactly 1 LAUNCH_RAM record, got {launches}")
    print(f"Verified RAM-only HCD: {hcd_path} ({len(data)} B, {writes} WRITE_RAM + 1 LAUNCH_RAM, "
          f"RAM 0x{min_addr:08X}..0x{max_addr:08X})")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sdk-dir", default=os.environ.get("CYBT_SDK_DIR", ""), help="Directory containing Infineon 20706A2 / TARGET_CYBT-343026-EVAL / btsdk-include / btsdk-tools")
    ap.add_argument("--out", default=str(APP_DIR.parents[2] / "software" / "assets" / "firmware" / "openrig_cybt.hcd"), help="Output RAM-only .hcd path")
    args = ap.parse_args()

    if not args.sdk_dir:
        raise SystemExit("ERROR: pass --sdk-dir or set CYBT_SDK_DIR")
    sdk = Path(args.sdk_dir).resolve()
    baselib = sdk / "20706A2" / "COMPONENT_20706A2"
    bsp = sdk / "TARGET_CYBT-343026-EVAL"
    btsdk_inc = sdk / "btsdk-include"
    scripts = baselib / "make" / "scripts"
    prebuilt_dir = baselib / "libraries" / "prebuilt"

    gcc = find_gcc()
    perl = find_perl()
    cgs_exe = find_cgs(sdk)

    build = APP_DIR / "_build"
    if build.exists():
        shutil.rmtree(build)
    build.mkdir(parents=True)

    sym_file = baselib / "internal" / "20706A2" / "wiced_uart" / "bld" / "A_20703A2" / "20703_ram_ext.sym"
    cflag_file = baselib / "internal" / "20706A2" / "BLD_ROM" / "A_20703A2" / "A_20703A2.cflag"
    hdf_file = baselib / "internal" / "20706A2" / "ConfigDef20703a2.hdf"
    uart_cgs_src = baselib / "internal" / "20706A2" / "wiced_uart" / "bld" / "20703A2_wiced_uart.cgs"
    uart_cgs_txt = uart_cgs_src.read_text(encoding="utf-8")
    for old, new in (
        ('"Type" = "3 pin 2 pin solution"', '"Type" = "No collaboration"'),
        ('"Configuration flags 1" = 0x920A8000', '"Configuration flags 1" = 0x00000000'),
        ('"Config" = 0x23000001', '"Config" = 0x00000000'),
    ):
        cnt = uart_cgs_txt.count(old)
        if cnt != 1:
            raise SystemExit(f"ERROR: expected 1 match for {old!r} in {uart_cgs_src}, found {cnt}")
        uart_cgs_txt = uart_cgs_txt.replace(old, new, 1)
    uart_cgs = build / "20703A2_wiced_uart.cgs"
    uart_cgs.write_text(uart_cgs_txt, encoding="utf-8")
    bsp_cgs = bsp / "CYBT-343026-EVAL.cgs"
    btp_file = bsp / "CYBT-343026-EVAL-SFLASH.btp"

    app_name = "openrig_cybt"
    ld_file = build / f"{app_name}.ld"
    lib_inst_c = build / "lib_installer.c"
    elf_file = build / f"{app_name}.elf"
    cgs_file = build / f"{app_name}.cgs"
    hex_file = build / f"{app_name}_download.hex"
    hcd_file = build / f"{app_name}_download.hcd"
    map_file = build / f"{app_name}.cgs.map"

    run([
        perl, "-I", posix(scripts), posix(scripts / "wiced-gen-ld.pl"),
        f"BTP={posix(btp_file)}", "DS_UPGRADE=0",
        "FLASH0_BEGIN_ADDR=0xFF000000", "FLASH0_LENGTH=0x00080000",
        "SRAM_BEGIN_ADDR=0x00200000", "SRAM_LENGTH=0x00047000",
        "NUM_PATCH_ENTRIES=128", "DIRECT_LOAD=1",
        posix(sym_file), f"out={posix(ld_file)}",
    ])

    run([perl, "-I", posix(scripts), posix(scripts / "wiced-gen-lib-installer.pl"), posix(lib_inst_c)])

    includes = [
        baselib / "include", baselib / "include" / "hal",
        baselib / "include" / "internal", baselib / "include" / "stack",
        baselib / "WICED" / "common", bsp, btsdk_inc, APP_DIR,
    ]
    defines = [
        "-DCYW20706A2=1", "-DBCM20706A2=1", "-DBCM20706=1", "-DCYW20706=1",
        "-DCHIP=20706", "-DAPP_CHIP=20706", "-DOTA_CHIP=20706",
        "-DCHIP_REV_A_20706A2=1", "-DBCM20703", "-DBUILDCFG", "-DCOMPILER_ARM",
        "-DSPAR_APP_SETUP=application_setup", "-DSPAR_CRT_SETUP=spar_crt_setup",
        "-D__TARGET_CPU_CORTEX_M3", "-D__ARMCC_VERSION=400677",
        "-DWICED_HCI_TRANSPORT_UART=1", "-DWICED_HCI_TRANSPORT_SPI=2", "-DWICED_HCI_TRANSPORT=1",
        "-DHCI_UART_MAX_BAUD=1000000", "-DHCI_UART_DEFAULT_BAUD=115200",
        "-DCY_PATCH_ENTRIES_BASE=120",
        "-DSS_LOCATION=0", "-DVS_LOCATION=4096", "-DDS_LOCATION=16384",
        "-DWICED_SDK_MAJOR_VER=4", "-DWICED_SDK_MINOR_VER=9",
        "-DWICED_SDK_REV_NUMBER=5", "-DWICED_SDK_BUILD_NUMBER=80",
        "-DTARGET_CYBT_343026_EVAL", "-DCYBT_343026_02",
        "-DCOMPONENT_20706A2", "-DCOMPONENT_btstack_v1",
    ]
    cflags = [
        "-c", "-Os", "-mcpu=cortex-m3", "-mthumb", "-mlittle-endian",
        "-funsigned-char", "-ffunction-sections", "-ffreestanding", "-fshort-wchar",
        "-std=gnu11", "-Wall", "-Wextra", "-Wno-strict-aliasing", "-Wno-unused-variable",
        "-Wno-unused-function", "-Wno-unused-parameter",
        f"@{cflag_file}",
    ] + defines + [f"-I{inc}" for inc in includes]

    sources = [
        baselib / "WICED" / "common" / "spar_setup.c",
        baselib / "WICED" / "common" / "sparinit.c",
        lib_inst_c,
        APP_DIR / "app_bt_cfg.c",
        APP_DIR / "openrig_cybt.c",
    ]
    objs = []
    for src in sources:
        obj = build / (src.stem + ".o")
        run([gcc] + cflags + [str(src), "-o", str(obj)])
        objs.append(obj)

    libs = [
        prebuilt_dir / "wiced_memory_pre_init_lib.a",
        prebuilt_dir / "wiced_transport_lib.a",
        prebuilt_dir / "wiced_hal_uart_raw_mode_lib.a",
        prebuilt_dir / "wiced_hal_gpio_lib.a",
        prebuilt_dir / "wiced_hal_mia_driver_lib.a",
        prebuilt_dir / "wiced_swd_interface.a",
        prebuilt_dir / "wiced_timer_lib.a",
        prebuilt_dir / "wiced_bt_ble_lib.a",
        prebuilt_dir / "wiced_bt_dev_lib.a",
        prebuilt_dir / "wiced_bt_tx_power_lib.a",
        prebuilt_dir / "wiced_bt_gatt_lib.a",
        prebuilt_dir / "wiced_bt_gap_lib.a",
        prebuilt_dir / "wiced_bt_l2c_lib.a",
        prebuilt_dir / "wiced_bt_trace_lib.a",
        prebuilt_dir / "bte_specific_lib.a",
    ]
    ldflags = [
        "-mcpu=cortex-m3", "-mthumb", "-mlittle-endian",
        "-funsigned-char", "-ffunction-sections",
        "-nostartfiles", "-nodefaultlibs", "-nostdlib",
        "-Wl,-A,thumb", "-Wl,--gc-sections",
        "-Wl,--entry=spar_crt_setup", "-Wl,--no-warn-mismatch",
        f"-Wl,--just-symbols={sym_file}", f"-T{ld_file}",
        f"-Wl,-Map,{build / (app_name + '.map')}",
    ]
    run([gcc] + ldflags + [str(o) for o in objs] + ["-Wl,--start-group"] + [str(l) for l in libs] + ["-Wl,--end-group", "-lgcc", "-o", str(elf_file)])

    direct_addr = "0x2404F0"
    res = run([
        perl, "-I", posix(scripts), posix(scripts / "wiced-gen-cgs.pl"),
        posix(elf_file), f"DIRECT_LOAD={direct_addr}",
        posix(uart_cgs), posix(bsp_cgs), posix(hdf_file),
        posix(ld_file), posix(btp_file), "spar_crt_setup.entry",
        f"out={posix(cgs_file)}",
    ], capture=True)
    m = re.search(r"DIRECT LOAD address (0x[0-9A-Fa-f]+)", res.stdout)
    if m:
        direct_addr = m.group(1)

    shutil.copy2(hdf_file, build / hdf_file.name)
    run([
        cgs_exe, "-D", str(build),
        "-O", f"DLConfigSSLocation:{direct_addr}",
        "-O", "DLMaxWriteSize:249",
        "-O", "DLConfigTargeting:RAM runtime",
        "-O", "DLConfigVSLocation:0",
        "-O", "DLConfigVSLength:0",
        "-O", "DLWriteVerifyMode:Write",
        "-O", "DLSectorEraseMode:Written sectors only",
        "-O", "DLConfigBD_ADDRBase:D04F52000001",
        "-B", str(btp_file), "-P", "0x00000000",
        "-I", str(hex_file), "-H", str(hcd_file), "-M", str(map_file),
        "--cgs-files", str(cgs_file),
    ])

    audit_hcd(hcd_file)
    out_path = Path(args.out).resolve()
    out_path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(hcd_file, out_path)
    shutil.rmtree(build)


if __name__ == "__main__":
    main()
