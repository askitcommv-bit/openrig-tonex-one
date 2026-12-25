"""Pictures of an OpenRig app's screenshot scenes (OPENRIG_SHOT) without a window on your screen.

The app runs on a hidden Windows desktop and saves its own frame (OPENRIG_SHOT_PNG, see
openrig-core's shot.rs), so a picture can't hold anything but OpenRig and nothing takes the focus.

    python shoot_scenes.py APP.exe OUT_DIR scene [scene ...] [--size 1600x1050] [--pane stage] [--touch]
    python shoot_scenes.py APP.exe OUT_DIR hero pod-rig --look desktop tablet phone --sheet
    python shoot_scenes.py APP.exe OUT_DIR amp --click 560,597          (a menu, opened by a click)

--look takes every scene in each of those sizes (hero-phone.png); --sheet also puts them side by side,
one sheet per look (sheet-phone.png), to compare them at a glance. Several apps run at once.

Windows only. The scenes are the app's own (its demo_scenes.rs); one point is one pixel.
"""
import argparse
import ctypes
import os
from concurrent.futures import ThreadPoolExecutor
from ctypes import wintypes
from pathlib import Path

DESKTOP = "openrig-shots"
GENERIC_ALL = 0x10000000
CREATE_UNICODE_ENVIRONMENT = 0x00000400
WAIT_OBJECT_0 = 0
# name: (size, touch)
LOOKS = {"desktop": ("1600x1000", False), "tablet": ("1194x834", True), "phone": ("420x860", True)}


class StartupInfo(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("lpReserved", wintypes.LPWSTR), ("lpDesktop", wintypes.LPWSTR),
                ("lpTitle", wintypes.LPWSTR), ("dwX", wintypes.DWORD), ("dwY", wintypes.DWORD),
                ("dwXSize", wintypes.DWORD), ("dwYSize", wintypes.DWORD), ("dwXCountChars", wintypes.DWORD),
                ("dwYCountChars", wintypes.DWORD), ("dwFillAttribute", wintypes.DWORD), ("dwFlags", wintypes.DWORD),
                ("wShowWindow", wintypes.WORD), ("cbReserved2", wintypes.WORD), ("lpReserved2", ctypes.c_void_p),
                ("hStdInput", wintypes.HANDLE), ("hStdOutput", wintypes.HANDLE), ("hStdError", wintypes.HANDLE)]


class ProcessInfo(ctypes.Structure):
    _fields_ = [("hProcess", wintypes.HANDLE), ("hThread", wintypes.HANDLE),
                ("dwProcessId", wintypes.DWORD), ("dwThreadId", wintypes.DWORD)]


def run_hidden(exe, env, timeout_s):
    """Runs `exe` on the hidden desktop; True when it closed by itself in time."""
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    block = ctypes.create_unicode_buffer("".join(f"{k}={v}\0" for k, v in sorted(env.items())) + "\0")
    info, proc = StartupInfo(cb=ctypes.sizeof(StartupInfo), lpDesktop=rf"winsta0\{DESKTOP}"), ProcessInfo()
    if not kernel32.CreateProcessW(str(exe), None, None, None, False, CREATE_UNICODE_ENVIRONMENT, block, None,
                                   ctypes.byref(info), ctypes.byref(proc)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        done = kernel32.WaitForSingleObject(proc.hProcess, int(timeout_s * 1000)) == WAIT_OBJECT_0
        if not done:
            kernel32.TerminateProcess(proc.hProcess, 1)
        return done
    finally:
        kernel32.CloseHandle(proc.hThread)
        kernel32.CloseHandle(proc.hProcess)


def shoot(exe, png, scene, size, pane, touch, clicks):
    """Takes one picture; False when the app didn't make it."""
    png.unlink(missing_ok=True)
    env = {**os.environ, "OPENRIG_SHOT": scene, "OPENRIG_SHOT_SIZE": size, "OPENRIG_SHOT_PNG": str(png)}
    if pane:
        env["OPENRIG_SHOT_PANE"] = pane
    if touch:
        env["OPENRIG_SHOT_TOUCH"] = "1"
    if clicks:
        env["OPENRIG_SHOT_CLICK"] = " ".join(clicks)
    return run_hidden(exe, env, 60) and png.exists()


def side_by_side(pictures, out):
    from PIL import Image   # only for --sheet
    images = [Image.open(p).convert("RGB") for p in pictures]
    gap = 16
    sheet = Image.new("RGB", (sum(i.width + gap for i in images) - gap, max(i.height for i in images)), (90, 90, 90))
    x = 0
    for i in images:
        sheet.paste(i, (x, 0))
        x += i.width + gap
    sheet.save(out)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("exe", type=Path)
    a.add_argument("out", type=Path)
    a.add_argument("scenes", nargs="+")
    a.add_argument("--size", default="1600x1050")
    a.add_argument("--pane", help="OPENRIG_SHOT_PANE, e.g. stage")
    a.add_argument("--click", nargs="+", default=[], metavar="X,Y", help="click here first, one after the other")
    a.add_argument("--touch", action="store_true", help="lay the UI out for touch")
    a.add_argument("--look", nargs="+", choices=LOOKS, default=[], help="these sizes instead of --size / --touch")
    a.add_argument("--sheet", action="store_true", help="also all scenes of a look side by side (needs Pillow)")
    a.add_argument("--jobs", type=int, default=6, help="apps running at once")
    a = a.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.CreateDesktopW.restype = wintypes.HANDLE
    desktop = user32.CreateDesktopW(DESKTOP, None, None, 0, GENERIC_ALL, None)   # lives as long as we hold it
    if not desktop:
        raise ctypes.WinError(ctypes.get_last_error())
    exe, pane = a.exe.resolve(), f"-{a.pane}" if a.pane else ""
    looks = {f"-{name}": LOOKS[name] for name in a.look} or {"": (a.size, a.touch)}
    failed = []
    with ThreadPoolExecutor(a.jobs) as pool:
        takes = {}
        for look, (size, touch) in looks.items():
            for scene in a.scenes:
                png = (a.out / f"{scene}{pane}{look}.png").resolve()
                takes[png] = look, pool.submit(shoot, exe, png, scene, size, a.pane, touch, a.click)
        for png, (_, taken) in takes.items():
            if taken.result():
                print(png)
            else:
                failed.append(png.stem)
    if failed:
        raise SystemExit(f"no picture of: {', '.join(failed)}")
    for look in looks if a.sheet else []:
        sheet = a.out / f"sheet{look}.png"
        side_by_side([png for png, (of, _) in takes.items() if of == look], sheet)
        print(sheet.resolve())


if __name__ == "__main__":
    main()
