"""Packs Dora Bench. Standard library only.

  python tools/package.py kits                    rebuild the kit zips compiled into the exe
  python tools/package.py release <exe> <outdir>  build the release zip and print its SHA-256
  python tools/package.py internal <exe> <commit>
                                                  build a tester zip in artifacts/, not for publishing
  python tools/package.py manifest <zip> <sig> <outdir> [notes]
                                                  write latest.json for the in-app updater

A release holds Dora's modified fork of upstream VIrage 0.7.3, the freecam tool
(https://github.com/ERROR890/vIrager, tag v0.1.0-dora.1). It is not an official VIrage
release and keeps the upstream GPL-3.0-or-later license. Put both of its zips in artifacts/ first, and
attach its source zip (VIRAGE_SOURCE) to every release that holds it. The SHA-256 of its virage.exe and
virage.dll are in PINS in src-tauri/src/freecam.rs.

Files keep a fixed order and timestamp, so the same input gives the same zip.
"""
import hashlib
import json
import pathlib
import re
import sys
import time
import zipfile

REPO = pathlib.Path(__file__).resolve().parent.parent
ASSETS = REPO / "assets"
KITS = {"kit4": ("activity-bench-kit.zip", "activity-bench-kit"), "kit3": ("kit3.zip", "kit3")}


VIRAGE = "virage-v0.1.0-dora.1-win-x64.zip"
VIRAGE_SHA = "7bd4fd070525351598eb75aeee0d4349af45d71604197cc2f941bd4b057a0feb"
VIRAGE_SOURCE = "virage-v0.1.0-dora.1-source.zip"
VIRAGE_SOURCE_SHA = "64600700e2f58f3305818051d78a6261c2d736502d1d43a1599510bde0e5f907"


def checked(name, sha):
    path = REPO / "artifacts" / name
    if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != sha:
        sys.exit(f"{path} is missing or not the file of the release. "
                 "Get it from https://github.com/ERROR890/vIrager/releases/tag/v0.1.0-dora.1")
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


INTERNAL_NOTE = """INTERNAL TEST BUILD. NOT A RELEASE. Please do not share or publish it.

Dora Bench {version} with later changes, commit {commit} of https://github.com/ERROR890/bench-rs
The app still shows v{version}.
Bench rules: {rules}. Don't rank its results together with results from other rules.

Dora Bench: GPL-3.0-only, see LICENSE.
virage/ holds Dora's modified fork of VIrage (GPL-3.0-or-later), see virage/CREDITS.md and virage/CHANGES-DORA.md.
Its source code is in source/{source}.
"""


def build_release(exe, outdir, commit=None):
    if re.search(rb"[A-Za-z]:[\\/]Users[\\/]", exe.read_bytes(), re.I):
        sys.exit("The exe contains a home folder path. Build it with "
                 'RUSTFLAGS="--remap-path-prefix <home>\\.cargo=cargo".')
    version = json.loads((REPO / "src-tauri" / "tauri.conf.json").read_text("utf-8"))["version"]
    top = "Dora Bench INTERNAL TEST" if commit else "Dora Bench"
    entries = [(exe, f"{top}/Dora-Bench.exe"), (REPO / "LICENSE", f"{top}/LICENSE")]
    for kit in KITS:
        entries += [(path, f"{top}/{kit}/{rel}") for path, rel in kit_files(kit)]
    entries += [(data, f"{top}/{rel}") for data, rel in virage_files()]
    label = ""
    if commit:
        label = f"-INTERNAL-TEST-{commit}"
        rules = json.loads((ASSETS / "kit4" / "fair" / "switches.json").read_text("utf-8"))["rules"]
        note = INTERNAL_NOTE.format(version=version, commit=commit, rules=rules, source=VIRAGE_SOURCE)
        entries += [(note.replace("\n", "\r\n").encode(), f"{top}/INTERNAL-TEST.txt"),
                    (checked(VIRAGE_SOURCE, VIRAGE_SOURCE_SHA), f"{top}/source/{VIRAGE_SOURCE}")]
    outdir.mkdir(parents=True, exist_ok=True)
    target = outdir / f"Dora-Bench-{version}{label}-win-x64.zip"
    write_zip(target, entries)
    print("sha256", hashlib.sha256(target.read_bytes()).hexdigest())
    if commit:
        return
    print("attach to the release too:", checked(VIRAGE_SOURCE, VIRAGE_SOURCE_SHA))


def build_manifest(zip_path, sig_path, outdir, notes=""):
    version = json.loads((REPO / "src-tauri" / "tauri.conf.json").read_text("utf-8"))["version"]
    signature = sig_path.read_text("utf-8").strip()
    if not signature:
        sys.exit(f"{sig_path} is empty")
    tag = f"v{version}"
    url = f"https://github.com/ERROR890/bench-rs/releases/download/{tag}/{zip_path.name}"
    manifest = {
        "version": version,
        "notes": notes or f"Dora Bench {version}",
        "pub_date": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "platforms": {"windows-x86_64": {"signature": signature, "url": url}},
    }
    outdir.mkdir(parents=True, exist_ok=True)
    target = outdir / "latest.json"
    target.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(target)
    print("sha256", hashlib.sha256(target.read_bytes()).hexdigest())


if sys.argv[1:] == ["kits"]:
    build_kits()
elif len(sys.argv) == 4 and sys.argv[1] == "release":
    build_release(pathlib.Path(sys.argv[2]).resolve(), pathlib.Path(sys.argv[3]))
elif len(sys.argv) == 4 and sys.argv[1] == "internal":
    build_release(pathlib.Path(sys.argv[2]).resolve(), REPO / "artifacts", sys.argv[3])
elif len(sys.argv) in (5, 6) and sys.argv[1] == "manifest":
    build_manifest(pathlib.Path(sys.argv[2]).resolve(), pathlib.Path(sys.argv[3]).resolve(),
                   pathlib.Path(sys.argv[4]).resolve(), sys.argv[5] if len(sys.argv) == 6 else "")
else:
    sys.exit(__doc__)
