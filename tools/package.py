"""Packs Dora Bench. Standard library only.

  python tools/package.py kits                    rebuild the kit zips compiled into the exe
  python tools/package.py release <exe> <outdir>  build the release zip and print its SHA-256

A release holds VIrage, the freecam tool, unchanged. Put its release zip in artifacts/ first. VIrage is
GPL-3.0-or-later, so attach its source zip (VIRAGE_SOURCE) to every release that holds it.

Files keep a fixed order and timestamp, so the same input gives the same zip.
"""
import hashlib
import pathlib
import re
import sys
import zipfile

REPO = pathlib.Path(__file__).resolve().parent.parent
ASSETS = REPO / "assets"
KITS = {"kit4": ("activity-bench-kit.zip", "activity-bench-kit"), "kit3": ("kit3.zip", "kit3")}


VIRAGE = "virage-v0.7.3-win-x64.zip"
VIRAGE_SHA = "157326c0b9a89ea5d6f0e2a7c1322a75779559e3c521ba218e2f1e714ef6be3d"
VIRAGE_SOURCE = "virage-v0.7.3-source.zip"
VIRAGE_SOURCE_SHA = "a801708a48617b6e3e5b32386febaca6907bc6d3f565b2f5973eee75de84cbb4"


def checked(name, sha):
    path = REPO / "artifacts" / name
    if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != sha:
        sys.exit(f"{path} is missing or not the official file. "
                 "Get it from https://github.com/VIrage-bench/VIrage/releases/tag/v0.7.3")
    return path


def virage_files():
    with zipfile.ZipFile(checked(VIRAGE, VIRAGE_SHA)) as archive:
        for name in sorted(name for name in archive.namelist() if not name.endswith("/")):
            yield archive.read(name), "virage/" + name.split("/", 1)[1]


def kit_files(kit):
    root = ASSETS / kit
    for path in sorted(root.rglob("*"), key=lambda p: p.relative_to(root).as_posix()):
        if path.is_file() and path.name != ".gitignore":
            yield path, path.relative_to(root).as_posix()


def write_zip(target, entries):
    tmp = target.with_name(target.name + ".tmp")
    with zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED) as archive:
        for source, name in entries:
            info = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(info, source if isinstance(source, bytes) else source.read_bytes())
    tmp.replace(target)
    print(target, len(entries), "files")


def build_kits():
    for kit, (name, prefix) in KITS.items():
        write_zip(ASSETS / name, [(path, f"{prefix}/{rel}") for path, rel in kit_files(kit)])


def build_release(exe, outdir):
    if re.search(rb"[A-Za-z]:[\\/]Users[\\/]", exe.read_bytes(), re.I):
        sys.exit("The exe contains a home folder path. Build it with "
                 'RUSTFLAGS="--remap-path-prefix <home>\\.cargo=cargo".')
    cargo = (REPO / "src-tauri" / "Cargo.toml").read_text("utf-8")
    version = re.search(r'(?m)^version = "([^"]+)"', cargo).group(1)
    top = "Dora Bench"
    entries = [(exe, f"{top}/Dora-Bench.exe"), (REPO / "LICENSE", f"{top}/LICENSE")]
    for kit in KITS:
        entries += [(path, f"{top}/{kit}/{rel}") for path, rel in kit_files(kit)]
    # The native window loads its themes and artwork from disk.
    art = sorted((ASSETS / "themes").rglob("*")) + sorted(ASSETS.glob("*.png"))
    entries += [(path, f"{top}/assets/{path.relative_to(ASSETS).as_posix()}") for path in art if path.is_file()]
    entries += [(REPO / name, f"{top}/{name}") for name in ("CREDITS.md", "THIRD_PARTY.md")]
    entries += [(data, f"{top}/{rel}") for data, rel in virage_files()]
    outdir.mkdir(parents=True, exist_ok=True)
    target = outdir / f"Dora-Bench-{version}-win-x64.zip"
    write_zip(target, entries)
    print("sha256", hashlib.sha256(target.read_bytes()).hexdigest())
    print("attach to the release too:", checked(VIRAGE_SOURCE, VIRAGE_SOURCE_SHA))


if sys.argv[1:] == ["kits"]:
    build_kits()
elif len(sys.argv) == 4 and sys.argv[1] == "release":
    build_release(pathlib.Path(sys.argv[2]).resolve(), pathlib.Path(sys.argv[3]))
else:
    sys.exit(__doc__)
