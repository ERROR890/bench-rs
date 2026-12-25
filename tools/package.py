"""Packs Meridian. Standard library only.

  python tools/package.py kit                     rebuild the kit zip compiled into the exe
  python tools/package.py release <exe> <outdir>  build the download and the update zip and print their SHA-256
  python tools/package.py internal <exe> <commit>
                                                  build a tester zip in artifacts/, not for publishing
  python tools/package.py manifest [--beta] <update zip> <sig> <outdir> [notes]
                                                  write meridian-latest.json (or meridian-beta.json with --beta) for the in-app updater

<exe> is target/release/meridian.exe. meridian-cli.exe and meridian-audit.exe must be beside it, and
meridian-runner.exe and runner_camera.dll in runner/target/release.

A release has two zips with the same program:
  Meridian-<version>-win-x64.zip         the download, with the folder Meridian/
  Meridian-<version>-update-win-x64.zip  what the in-app updater installs. This is the one to sign.
The app was called Dora Bench up to v0.2.0-rc3a. Its updater only takes a zip whose files are all in
Dora Bench/ and that has Dora-Bench.exe, so the update zip keeps that layout. Without it the installed
copies cannot update.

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
# Freecam's flight program. Its source is in runner/, and it is a workspace of its own: build it with
# cargo build --release --locked --manifest-path runner/Cargo.toml
RUNNER = REPO / "runner"
RUNNER_BUILD = RUNNER / "target" / "release"
RUNNER_PROGRAMS = ("meridian-runner.exe", "runner_camera.dll")
# The runner refuses this track: its scene (riots, gang war, attackers) has no safe way in the game yet.
UNSHIPPED_ROUTES = ("meridian-riot.json", "riot-shootout.json")
RUNNER_NOTICES = ("LICENSE", "CREDITS.md", "SOURCES.md")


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

Meridian: GPL-3.0-only, see LICENSE and runner/CREDITS.md.
"""


UPDATE_FOLDER = "Dora Bench"


def program_files(exe, top, old_name=False):
    """What every zip holds, in the folder `top`. `old_name` adds the exe under its name up to v0.2.0-rc3a."""
    entries = [(exe, f"{top}/Meridian.exe")]
    if old_name:
        entries.append((exe, f"{top}/Dora-Bench.exe"))
    entries += [(exe.with_name(tool), f"{top}/{tool}") for tool in TOOLS]
    entries.append((REPO / "LICENSE", f"{top}/LICENSE"))
    entries += [(RUNNER_BUILD / name, f"{top}/runner/{name}") for name in RUNNER_PROGRAMS]
    entries += [(RUNNER / name, f"{top}/runner/{name}") for name in RUNNER_NOTICES]
    entries += [(path, f"{top}/runner/{path.relative_to(RUNNER).as_posix()}")
                for path in sorted((RUNNER / "routes").glob("*.json")) if path.name not in UNSHIPPED_ROUTES]
    # The runner takes PresentMon from its own folder. It is the same file as the kit's.
    entries += [(ASSETS / KIT / "tools" / name, f"{top}/runner/tools/{name}") for name in ("PresentMon.exe", "PresentMon-LICENSE.txt")]
    entries += [(path, f"{top}/{KIT}/{rel}") for path, rel in kit_files()]
    return entries


def build_release(exe, outdir, commit=None):
    for program in (exe, *(exe.with_name(tool) for tool in TOOLS), *(RUNNER_BUILD / name for name in RUNNER_PROGRAMS)):
        if not program.is_file():
            sys.exit(f"{program} is missing. Build Meridian and runner/ with cargo build --release --locked.")
        if re.search(rb"[A-Za-z]:[\\/]Users[\\/]", program.read_bytes(), re.I):
            sys.exit(f"{program.name} contains a home folder path. Build it with "
                     'RUSTFLAGS="--remap-path-prefix <home>\\.cargo=cargo".')
    version = json.loads((REPO / "src-tauri" / "tauri.conf.json").read_text("utf-8"))["version"]
    outdir.mkdir(parents=True, exist_ok=True)
    if commit:
        top = "Meridian INTERNAL TEST"
        rules = json.loads((ASSETS / KIT / "fair" / "switches.json").read_text("utf-8"))["rules"]
        note = INTERNAL_NOTE.format(version=version, commit=commit, rules=rules)
        zips = {f"Meridian-{version}-INTERNAL-TEST-{commit}-win-x64.zip": program_files(exe, top) + [
            (note.replace("\n", "\r\n").encode(), f"{top}/INTERNAL-TEST.txt")]}
    else:
        zips = {f"Meridian-{version}-win-x64.zip": program_files(exe, "Meridian"),
                f"Meridian-{version}-update-win-x64.zip": program_files(exe, UPDATE_FOLDER, old_name=True)}
    for name, entries in zips.items():
        write_zip(outdir / name, entries)
        print("sha256", hashlib.sha256((outdir / name).read_bytes()).hexdigest())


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
