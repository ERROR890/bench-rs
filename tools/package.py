"""Packs Meridian. Standard library only.

  python tools/package.py kit                     rebuild the kit zip compiled into the exe
  python tools/package.py release <exe> <outdir>  build the download and the update zip and print their SHA-256
  python tools/package.py internal <exe> <commit>
                                                  build a tester zip in artifacts/, not for publishing
  python tools/package.py manifest [--beta] <update zip> <sig> <outdir> [notes]
                                                  write meridian-latest.json (or meridian-beta.json with --beta) for the in-app updater

<exe> is target/release/meridian.exe. meridian-cli.exe and meridian-audit.exe must be beside it.

A release has two zips with the same program:
  Meridian-<version>-win-x64.zip         the download, with the folder Meridian/
  Meridian-<version>-update-win-x64.zip  what the in-app updater installs. This is the one to sign.
The app was called Dora Bench up to v0.2.0-rc3a. Its updater only takes a zip whose files are all in
Dora Bench/ and that has Dora-Bench.exe, so the update zip keeps that layout. Without it the installed
copies cannot update.

A release holds this project's modified fork of upstream VIrage 0.7.3, the freecam tool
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
KIT = "activity-kit"
# The command line programs beside Meridian.exe. cargo build --release builds them too.
TOOLS = ("meridian-cli.exe", "meridian-audit.exe")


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


def kit_files():
    root = ASSETS / KIT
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


def build_kit():
    write_zip(ASSETS / f"{KIT}.zip", [(path, f"{KIT}/{rel}") for path, rel in kit_files()])


INTERNAL_NOTE = """INTERNAL TEST BUILD. NOT A RELEASE. Please do not share or publish it.

Meridian {version} with later changes, commit {commit} of https://github.com/ERROR890/meridian
The app still shows v{version}.
Bench rules: {rules}. Don't rank its results together with results from other rules.

Meridian: GPL-3.0-only, see LICENSE.
virage/ holds this project's modified fork of VIrage (GPL-3.0-or-later), see virage/CREDITS.md and virage/CHANGES-DORA.md.
Its source code is in source/{source}.
"""


UPDATE_FOLDER = "Dora Bench"


def program_files(exe, top, old_name=False):
    """What every zip holds, in the folder `top`. `old_name` adds the exe under its name up to v0.2.0-rc3a."""
    entries = [(exe, f"{top}/Meridian.exe")]
    if old_name:
        entries.append((exe, f"{top}/Dora-Bench.exe"))
    entries += [(exe.with_name(tool), f"{top}/{tool}") for tool in TOOLS]
    entries.append((REPO / "LICENSE", f"{top}/LICENSE"))
    entries += [(path, f"{top}/{KIT}/{rel}") for path, rel in kit_files()]
    return entries + [(data, f"{top}/{rel}") for data, rel in virage_files()]


def build_release(exe, outdir, commit=None):
    for program in (exe, *(exe.with_name(tool) for tool in TOOLS)):
        if not program.is_file():
            sys.exit(f"{program} is missing. cargo build --release builds all programs.")
        if re.search(rb"[A-Za-z]:[\\/]Users[\\/]", program.read_bytes(), re.I):
            sys.exit(f"{program.name} contains a home folder path. Build it with "
                     'RUSTFLAGS="--remap-path-prefix <home>\\.cargo=cargo".')
    version = json.loads((REPO / "src-tauri" / "tauri.conf.json").read_text("utf-8"))["version"]
    outdir.mkdir(parents=True, exist_ok=True)
    if commit:
        top = "Meridian INTERNAL TEST"
        rules = json.loads((ASSETS / KIT / "fair" / "switches.json").read_text("utf-8"))["rules"]
        note = INTERNAL_NOTE.format(version=version, commit=commit, rules=rules, source=VIRAGE_SOURCE)
        zips = {f"Meridian-{version}-INTERNAL-TEST-{commit}-win-x64.zip": program_files(exe, top) + [
            (note.replace("\n", "\r\n").encode(), f"{top}/INTERNAL-TEST.txt"),
            (checked(VIRAGE_SOURCE, VIRAGE_SOURCE_SHA), f"{top}/source/{VIRAGE_SOURCE}")]}
    else:
        zips = {f"Meridian-{version}-win-x64.zip": program_files(exe, "Meridian"),
                f"Meridian-{version}-update-win-x64.zip": program_files(exe, UPDATE_FOLDER, old_name=True)}
    for name, entries in zips.items():
        write_zip(outdir / name, entries)
        print("sha256", hashlib.sha256((outdir / name).read_bytes()).hexdigest())
    if not commit:
        print("attach to the release too:", checked(VIRAGE_SOURCE, VIRAGE_SOURCE_SHA))


# v0.2.0-rc3, v0.2.0-rc3a and v0.3.0-beta read latest.json and cannot install any update, so that file stays on v0.2.0-rc3.
MANIFEST = "meridian-latest.json"
BETA_MANIFEST = "meridian-beta.json"


def build_manifest(zip_path, sig_path, outdir, notes="", beta=False):
    version = json.loads((REPO / "src-tauri" / "tauri.conf.json").read_text("utf-8"))["version"]
    with zipfile.ZipFile(zip_path) as archive:
        names = archive.namelist()
    if f"{UPDATE_FOLDER}/Dora-Bench.exe" not in names or not all(name.startswith(f"{UPDATE_FOLDER}/") for name in names):
        sys.exit(f"{zip_path.name} is not the update zip. Copies up to v0.2.0-rc3a would refuse it.")
    signature = sig_path.read_text("utf-8").strip()
    if not signature:
        sys.exit(f"{sig_path} is empty")
    tag = f"v{version}"
    url = f"https://github.com/ERROR890/meridian/releases/download/{tag}/{zip_path.name}"
    manifest = {
        "version": version,
        "notes": notes or f"Meridian {version}",
        "pub_date": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "platforms": {"windows-x86_64": {"signature": signature, "url": url}},
    }
    outdir.mkdir(parents=True, exist_ok=True)
    target = outdir / (BETA_MANIFEST if beta else MANIFEST)
    target.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(target)
    print("sha256", hashlib.sha256(target.read_bytes()).hexdigest())


if sys.argv[1:] == ["kit"]:
    build_kit()
elif len(sys.argv) == 4 and sys.argv[1] == "release":
    build_release(pathlib.Path(sys.argv[2]).resolve(), pathlib.Path(sys.argv[3]))
elif len(sys.argv) == 4 and sys.argv[1] == "internal":
    build_release(pathlib.Path(sys.argv[2]).resolve(), REPO / "artifacts", sys.argv[3])
elif len(sys.argv) >= 2 and sys.argv[1] == "manifest":
    args = sys.argv[2:]
    beta = False
    if args and args[0] == "--beta":
        beta = True
        args = args[1:]
    if len(args) not in (3, 4):
        sys.exit(__doc__)
    build_manifest(pathlib.Path(args[0]).resolve(), pathlib.Path(args[1]).resolve(),
                   pathlib.Path(args[2]).resolve(), args[3] if len(args) == 4 else "", beta=beta)
else:
    sys.exit(__doc__)
