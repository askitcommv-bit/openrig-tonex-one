"""Puts the committed state of core, this repo and the firmware into a clone of the public repo.

    git -c core.autocrlf=false clone --depth 30 https://github.com/askitcommv-bit/openrig-tonex-one.git <clone>
    git -C <clone> config core.autocrlf false
    python scripts/mirror_snapshot.py <clone> [--core main] [--software HEAD] [--firmware HEAD]

Only committed files go in, so commit first. A file that already exists in the clone keeps its line
endings (most of the public repo has CRLF since the v1.6.0 pre-releases; changing them all would bury
the real changes and conflict with open pull requests). Files we no longer have are removed. Nothing is
committed or pushed: look at `git -C <clone> diff` first. Runs on Windows, no WSL needed.
See packaging/mirror-root/NOTE.md for the steps around it.
"""
import argparse
import io
import subprocess
import tarfile
from pathlib import Path

SOFTWARE = Path(__file__).resolve().parents[1]
TONEX = SOFTWARE.parent
CORE = TONEX.parent / "core"
FIRMWARE = TONEX / "nam-a2-v16"

CORE_PATHS = [
    *(f"crates/{c}" for c in (
        "openrig-core", "openrig-audio", "openrig-midi", "openrig-fx", "openrig-nam", "openrig-tone3000",
        "openrig-device", "openrig-usb", "openrig-driver-standalone", "pod-tone3000")),
    "apps", "assets", "docs", "tools", "vendor", "packaging", "ADOPTION.md", "Cargo.lock",
]
# In the public repo only: this script never removes them.
PUBLIC_ONLY = {".gitignore", "LICENSE", "core/.gitattributes", "core/.gitignore", "core/LICENSE"}
# From this repo's packaging/ to its place in the public repo.
PLACED = {
    "mirror-root/core-Cargo.toml": "core/Cargo.toml",
    "mirror-root/README.md": "README.md",
    "mirror-root/CODE_SIGNING_POLICY.md": "CODE_SIGNING_POLICY.md",
    "windows/github-workflow-windows.yml": ".github/workflows/windows.yml",
    "macos/github-workflow-macos.yml": ".github/workflows/macos.yml",
    "macos/github-workflow-macos-guard.yml": ".github/workflows/macos-guard.yml",
    "linux/github-workflow-linux-tests.yml": ".github/workflows/linux-tests.yml",
}


def committed(repo, ref, paths=()):
    """{path: bytes} of `ref` in `repo`."""
    tar = subprocess.run(["git", "-c", "core.autocrlf=false", "-C", str(repo), "archive", ref, *paths],
                         check=True, capture_output=True).stdout
    with tarfile.open(fileobj=io.BytesIO(tar)) as t:
        return {m.name: t.extractfile(m).read() for m in t if m.isfile()}


def snapshot(core, software, firmware):
    ours = committed(SOFTWARE, software)
    out = {f"core/{p}": b for p, b in committed(CORE, core, CORE_PATHS).items()}
    out |= {f"tonex-one/software/{p}": b for p, b in ours.items()}
    out |= {f"tonex-one/nam-a2/{p}": b
            for p, b in committed(FIRMWARE, firmware, ["fw", "docs", "LICENSE", ".gitignore"]).items()}
    out |= {to: ours[f"packaging/{frm}"] for frm, to in PLACED.items()}
    out["CHANGELOG.md"] = out["tonex-one/CHANGELOG.md"] = (TONEX / "CHANGELOG.md").read_bytes()
    return out


def lf(b):
    return b.replace(b"\r\n", b"\n")


def like(new, old):
    """`new` with the line endings `old` has."""
    if b"\0" in new[:8000]:
        return new
    crlf = old.count(b"\r\n") * 2 > old.count(b"\n")
    return lf(new).replace(b"\n", b"\r\n") if crlf else lf(new)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("clone", type=Path)
    a.add_argument("--core", default="main")
    a.add_argument("--software", default="HEAD")
    a.add_argument("--firmware", default="HEAD")
    a = a.parse_args()
    if not (a.clone / ".git").exists():
        a.error(f"{a.clone} is not a clone of the public repo")
    want = snapshot(a.core, a.software, a.firmware)
    have = {p.relative_to(a.clone).as_posix() for p in a.clone.rglob("*")
            if p.is_file() and ".git" not in p.relative_to(a.clone).parts}
    changed = added = 0
    for path, new in sorted(want.items()):
        f = a.clone / path
        if path in have:
            old = f.read_bytes()
            if new == old or (b"\0" not in new[:8000] and lf(new) == lf(old)):
                continue
            new, changed = like(new, old), changed + 1
            print("changed", path)
        else:
            f.parent.mkdir(parents=True, exist_ok=True)
            added += 1
            print("new    ", path)
        f.write_bytes(new)
    gone = sorted(have - want.keys() - PUBLIC_ONLY)
    for path in gone:
        (a.clone / path).unlink()
        print("removed", path)
    print(f"{changed} changed, {added} new, {len(gone)} removed")


if __name__ == "__main__":
    main()
