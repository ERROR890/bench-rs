"""Linux: runs the kit's Windows builds through an installed Proton and takes frame times from MangoHud.

Nothing is downloaded. The builds and build-info come from a Windows PC where Setup made them; Proton and
MangoHud are the ones already installed. Each build gets its own Proton folder, so no game of the tester is touched.

Linux results are a category of their own (`platform` in run-info.json, gate_receipt.json and run_summary.json).
Proton translates DirectX 12 to Vulkan and MangoHud measures at another point than PresentMon, so these numbers are
never ranked together with Windows results.
"""
from __future__ import annotations

import csv
import io
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

PLATFORM = "linux-proton"
FRAME_COLUMNS = ("frametime_ms", "elapsed_s")
# Removed from the bench's environment, so a tester's own tuning can't change a result. What was there is recorded.
TUNING = re.compile(r"^(PROTON_|WINE|DXVK_|VKD3D_|MANGOHUD|DISABLE_MANGOHUD|ENABLE_VKBASALT|VKBASALT_|LFX|LSFG|ENABLE_LSFG|"
                    r"RADV_|MESA_|NVPRESENT_|__GL_)")
# Never allowed, also not from linux.environment: a frame limit, no ray tracing, or another way to present.
REFUSED = re.compile(r"FRAME_RATE|FPS_LIMIT|NVPRESENT|LSFG|LFX|^MANGOHUD", re.I)
REFUSED_VKD3D = ("nodxr", "single_queue")


def settings(config: dict) -> dict:
    value = config.get("linux")
    return value if isinstance(value, dict) else {}


def apply_env_overrides(config: dict, only: str | None = None, environ=None) -> tuple[dict, str | None]:
    """Apply Meridian BENCH_* environment overrides onto a copy of config and --only."""
    env = os.environ if environ is None else environ
    linux = dict(settings(config))
    game_exe = (env.get("BENCH_GAME_EXE") or "").strip()
    if game_exe:
        linux["game_exe"] = game_exe
    builds_dir = (env.get("BENCH_BUILD_DIR") or "").strip()
    if builds_dir:
        linux["builds_dir"] = builds_dir
    profile = (env.get("BENCH_PROFILE") or "").strip().lower()
    if profile in ("series-s", "series-x"):
        linux["consoles"] = [profile]
    slug = (env.get("BENCH_BUILD_SLUG") or "").strip()
    effective_only = only or (slug or None)
    updated = {**config, "linux": linux} if (linux or "linux" in config) else dict(config)
    return updated, effective_only


def expand(value) -> Path:
    return Path(os.path.expandvars(os.path.expanduser(str(value))))


def wine_path(path) -> str:
    """A Linux path as a Windows program under Proton sees it: Z: is the whole file system."""
    return "Z:" + str(path).replace("/", "\\")


_CMD_SAFE = re.compile(r"^[A-Za-z0-9_./:\\-]+$")


def _cmd_quote(arg: str) -> str:
    """Quote an argument for a Windows .cmd script without altering simple flags or paths."""
    text = str(arg)
    if text and _CMD_SAFE.match(text):
        return text
    escaped = re.sub(r'(\\*)"', r'\1\1\\"', text)
    escaped = re.sub(r'(\\+)$', r'\1\1', escaped)
    escaped = escaped.replace("%", "%%")
    return f'"{escaped}"'


def _cmd_redirect_path(path: Path) -> str:
    wpath = wine_path(Path(path).resolve()).replace("%", "%%")
    return f'"{wpath}"'


def is_proton_run(command) -> bool:
    return (isinstance(command, (list, tuple)) and len(command) >= 3
            and Path(str(command[0])).name == "proton" and str(command[1]) == "run"
            and str(command[2]).lower() != "cmd.exe")


def wrap_proton_command(command, stdout_path: Path, stderr_path: Path | None = None, work_dir: Path | None = None):
    """Wrap `proton run <exe> <args...>` in a temporary .cmd script so stdout/stderr are preserved.

    GE-Proton 11-17 drops stdout from `proton run`, while `proton run` is still required for vkd3d-proton,
    DXVK, and NVAPI DLL overrides. Redirecting inside `cmd.exe /c <script.cmd>` keeps all DLL overrides and
    writes stdout/stderr directly to host-visible files on Z:. Returns (wrapped_command, cmd_file_or_None).
    """
    if not is_proton_run(command):
        return list(command), None
    proton, exe, args = str(command[0]), str(command[2]), list(command[3:])
    exe_win = wine_path(exe) if exe.startswith("/") else exe
    stdout_path = Path(stdout_path).resolve()
    stdout_path.parent.mkdir(parents=True, exist_ok=True)
    if stderr_path is not None:
        stderr_path = Path(stderr_path).resolve()
        stderr_path.parent.mkdir(parents=True, exist_ok=True)
        redir = f"> {_cmd_redirect_path(stdout_path)} 2> {_cmd_redirect_path(stderr_path)}"
    else:
        redir = f"> {_cmd_redirect_path(stdout_path)} 2>&1"
    cmdline = " ".join([_cmd_quote(exe_win), *(_cmd_quote(a) for a in args)])
    script_dir = Path(work_dir).resolve() if work_dir is not None else stdout_path.parent
    script_dir.mkdir(parents=True, exist_ok=True)
    fd, raw_path = tempfile.mkstemp(prefix="ufk-proton-", suffix=".cmd", dir=str(script_dir))
    cmd_file = Path(raw_path)
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="") as handle:
            handle.write(f"@echo off\r\n{cmdline} {redir}\r\nexit /b %ERRORLEVEL%\r\n")
    except Exception:
        cmd_file.unlink(missing_ok=True)
        raise
    return [proton, "run", "cmd.exe", "/c", wine_path(cmd_file)], cmd_file


# ---------------------------------------------------------------- Proton

def steam_dirs(home: Path | None = None):
    home = home or Path.home()
    found = []
    for rel in (".steam/root", ".steam/steam", ".local/share/Steam", ".var/app/com.valvesoftware.Steam/.local/share/Steam"):
        path = home / rel
        if path.is_dir() and path.resolve() not in found:
            found.append(path.resolve())
    return found


def find_protons(home: Path | None = None):
    found = []
    for steam in steam_dirs(home):
        for folder in (steam / "steamapps" / "common", steam / "compatibilitytools.d"):
            if folder.is_dir():
                found += [p / "proton" for p in sorted(folder.iterdir()) if (p / "proton").is_file()]
    system = Path("/usr/share/steam/compatibilitytools.d")
    if home is None and system.is_dir():
        found += [p / "proton" for p in sorted(system.iterdir()) if (p / "proton").is_file()]
    return found


def pick_proton(config: dict, home: Path | None = None) -> Path:
    wanted = settings(config).get("proton")
    if wanted:
        path = expand(wanted)
        path = path / "proton" if path.is_dir() else path
        if not path.is_file():
            raise SystemExit(f"linux.proton: no Proton at {path}")
        return path.resolve()
    found = find_protons(home)
    if len(found) == 1:
        return found[0]
    if not found:
        raise SystemExit("No Proton found. Install one in Steam, then put its path in linux.proton (config.linux.json).")
    raise SystemExit("More than one Proton is installed. Put the one to test in linux.proton (config.linux.json):\n"
                     + "\n".join(f"  {p}" for p in found))


def first_line(path: Path):
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip().splitlines()[0]
    except (OSError, IndexError):
        return None


def proton_versions(proton: Path) -> dict:
    root = Path(proton).parent
    versions = {"proton": first_line(root / "version") or root.name}
    for name in ("vkd3d-proton", "dxvk"):
        versions[name] = next((line for base in ("files", "dist") for lib in ("lib/wine", "lib64/wine")
                               if (line := first_line(root / base / lib / name / "version"))), None)
    return versions


# ---------------------------------------------------------------- environment

def refused(name: str, value) -> bool:
    if REFUSED.search(name) or re.search(r"max_?frame_?rate|syncInterval", str(value), re.I):
        return True
    return name.upper() == "VKD3D_CONFIG" and any(x in re.split(r"[,;\s]+", str(value).lower()) for x in REFUSED_VKD3D)


def clean_environment(config: dict, environ=None) -> dict:
    """Takes tuning variables out of the bench's own environment. Returns the names that were set."""
    environ = os.environ if environ is None else environ
    removed = {k: environ[k] for k in list(environ) if TUNING.match(k)}
    for key in removed:
        del environ[key]
    for key, value in (settings(config).get("environment") or {}).items():
        if refused(str(key), value):
            raise SystemExit(f"linux.environment: {key}={value} changes what is measured, so the bench can't use it.")
    return removed


def mangohud_environment(folder: Path) -> dict:
    # MANGOHUD_CONFIG makes MangoHud ignore the tester's own MangoHud.conf (it could hold an FPS limit).
    # log_interval=0 writes every frame. Nothing is ever uploaded: that needs its own option and a key press.
    return {"MANGOHUD": "1",
            "MANGOHUD_CONFIG": f"no_display,fps_limit=0,autostart_log=1,log_interval=0,output_folder={folder}"}


# ---------------------------------------------------------------- launching a build

def builds_folder(config: dict, kit_root: Path) -> Path:
    value = settings(config).get("builds_dir")
    return expand(value) if value else Path(kit_root) / "builds-linux"


def builds_as_queue(config: dict, kit_root: Path) -> list:
    """Without a queue.txt from Setup: every build of the builds folder, as Setup would list it."""
    rows = []
    for path in sorted((builds_folder(config, kit_root) / "build-info").glob("*.json")):
        try:
            info = json.loads(path.read_text(encoding="utf-8-sig"))
        except (OSError, ValueError):
            continue
        if isinstance(info, dict) and info.get("launcher") in (None, "", "auto"):
            rows.append({"name": path.stem, "play": "", "process": "", "preload": "", "mandatory": True,
                         "world_timeout": 2400, "data_env": "BENCH_DATA_DIR", "rt": info.get("rayTracing") or "none"})
    return rows


def build_paths(info: dict, name: str, builds_dir: Path):
    """(folder it runs in, its program), as builds\\_auto\\larp-env.ps1 and victory-env.ps1."""
    if info.get("launcher") not in (None, "", "auto"):
        raise SystemExit(f"{name}: has a hand-made Windows launcher ({info['launcher']}), which the Linux run can't use yet.")
    if info.get("family") == "victory":
        here = builds_dir / f"{name}-src"
        return here, here / str(info.get("exe", "")).replace("\\", "/")
    here = builds_dir / f"{name}-run"
    return here, here / str(info.get("runExe", ""))


def build_environment(info: dict, name: str, here: Path, builds_dir: Path, kit_root: Path, game_exe: Path,
                      runtimes: Path | None = None) -> dict:
    """The settings of larp-env.ps1 / victory-env.ps1. The fair test's own values come after and win."""
    prefix = info.get("envPrefix") or ("VICTORY" if info.get("family") == "victory" else "LARP")
    runtimes = runtimes or builds_dir / "runtimes"
    cache = builds_dir / "cache" / name
    cache.mkdir(parents=True, exist_ok=True)
    if info.get("family") == "victory":
        home = builds_dir / "home" / name
        home.mkdir(parents=True, exist_ok=True)
        values = {"HOME": wine_path(home), "CACHE_DIR": wine_path(cache), "GAME_DIR": wine_path(game_exe.parent),
                  "RESOLUTION": "1920x1080", "DISPLAY": "windowed", "DLSS": "1", "DLSS_MODE": "quality",
                  "FRAMEGEN": "0", "STREAMLINE_DIR": wine_path(runtimes / "streamline-full"),
                  "FIDELITYFX_DIR": wine_path(runtimes / "fsr"), "PRELOAD_SCREEN": "0"}
        extra = {"LARP_CAPTION_DIAG": "1"}
    else:
        values = {"CACHE_DIR": wine_path(cache), "FRAME_RATE": "60", "RESOLUTION": "1920x1080",
                  "DLSS_PATH": wine_path(here / "dlss"), "FSR_PATH": wine_path(here / "fsr"),
                  "STREAMLINE_DIR": wine_path(here / "streamline"), "SDL_PATH": wine_path(here), "UPSCALER": "dlss",
                  "UPSCALER_SCALE": "0.6667", "FRAME_GENERATION": "0", "NVPROFILE": "0",
                  "OWNED": "9PN4LLBR8RCH,9PLVSSH8849X",
                  "MNK_BINDINGS": wine_path(kit_root / "builds" / "bindings.ini")}
        if prefix != "LARP":
            values.update({"CONTROLS": "mnk", "NO_MODS": "1", "MFG_UNLOCKER": "0"})
        extra = {}
    return {**{f"{prefix}_{k}": v for k, v in values.items()}, **extra}


class Launch:
    """One build on Linux: what queue mode needs instead of the PowerShell play script."""

    def __init__(self, config: dict, kit_root: Path, name: str, info: dict, builds_dir: Path, game_exe: Path, proton: Path):
        options = settings(config)
        self.name, self.info, self.game_exe = name, info, Path(game_exe)
        self.kit_root, self.builds_dir, self.proton = Path(kit_root), Path(builds_dir), Path(proton)
        self.here, self.exe = build_paths(info, name, self.builds_dir)
        self.prefix = info.get("envPrefix") or ("VICTORY" if info.get("family") == "victory" else "LARP")
        self.compat = self.builds_dir / "proton" / name
        self.mangohud = bool(options.get("mangohud", True))
        steam = options.get("steam_dir")
        self.steam = expand(steam) if steam else next(iter(steam_dirs()), Path.home() / ".steam" / "steam")
        self.extra = {str(k): str(v) for k, v in (options.get("environment") or {}).items()}

    def environment(self) -> dict:
        self.compat.mkdir(parents=True, exist_ok=True)
        return {**build_environment(self.info, self.name, self.here, self.builds_dir, self.kit_root, self.game_exe),
                **self.extra,
                "STEAM_COMPAT_DATA_PATH": str(self.compat), "STEAM_COMPAT_CLIENT_INSTALL_PATH": str(self.steam)}

    def command(self, *arguments) -> list:
        return [str(self.proton), "run", str(self.exe), *arguments]

    def play(self, console: str) -> list:
        game = wine_path(self.game_exe)
        if self.info.get("family") == "victory":
            return self.command("run", game, "--console", console, "--execute")
        return self.command("run", game, "--execute", "--console", console, "--", "-skipToIIS")

    def stop(self):
        """Ends every Windows process of the bench's own Proton folder (Wine's services outlive the game)."""
        for base in ("files", "dist"):
            server = self.proton.parent / base / "bin" / "wineserver"
            if server.is_file():
                try:
                    subprocess.run([str(server), "-k"], env={**os.environ, "WINEPREFIX": str(self.compat / "pfx")},
                                   timeout=20, capture_output=True, check=False)
                except (OSError, subprocess.TimeoutExpired):
                    pass
                return

    def prepare(self, console: str, log_dir: Path) -> list:
        """The build's own shader preparation (larp-prep.ps1 / victory-prep.ps1). Returns lines for the log."""
        lines = []
        log_dir.mkdir(parents=True, exist_ok=True)
        environment = {**os.environ, **self.environment()}
        folder = wine_path(self.game_exe.parent)
        for step in str(self.info.get("prep") or "").split():
            arguments = [step]
            if self.info.get("family") == "victory":
                arguments += [folder] if step == "shaders" else []
            else:
                usage = self._output(self.command(step, "--help"), environment)
                if re.search(r"Usage:.*<[A-Z_]*EXE>", usage):
                    data = self.builds_dir / "data" / f"{self.name}-prep"
                    data.mkdir(parents=True, exist_ok=True)
                    environment[f"{self.prefix}_DATA_DIR"] = wine_path(data)
                    arguments += [wine_path(self.game_exe)] + (["--console", console] if "--console" in usage else [])
                else:
                    arguments += [folder] + (["--pipelines"] if step == "prepare-shaders" else [])
            log = log_dir / f"prep-{step}.log"
            cmd, cmd_file = wrap_proton_command(self.command(*arguments), log, None, work_dir=log_dir)
            try:
                if cmd_file is not None:
                    done = subprocess.run(cmd, cwd=self.here, env=environment, capture_output=True,
                                          timeout=2400, check=False)
                    if (not log.is_file() or log.stat().st_size == 0) and (done.stdout or done.stderr):
                        log.write_bytes((done.stdout or b"") + (done.stderr or b""))
                else:
                    with log.open("wb") as handle:
                        done = subprocess.run(cmd, cwd=self.here, env=environment, stdout=handle,
                                              stderr=subprocess.STDOUT, timeout=2400, check=False)
                lines.append(f"{step} exit {done.returncode}")
            except subprocess.TimeoutExpired:
                lines.append(f"{step} stopped after 2400 s: the shaders are only partly prepared")
            except OSError as exc:
                lines.append(f"{step} did not start: {exc}")
            finally:
                if cmd_file is not None:
                    cmd_file.unlink(missing_ok=True)
            self.stop()
        return lines

    def _output(self, command, environment) -> str:
        self.compat.mkdir(parents=True, exist_ok=True)
        out_file = None
        cmd_file = None
        try:
            if is_proton_run(command):
                fd, raw_out = tempfile.mkstemp(prefix="ufk-probe-", suffix=".log", dir=str(self.compat))
                os.close(fd)
                out_file = Path(raw_out)
                command, cmd_file = wrap_proton_command(command, out_file, None, work_dir=self.compat)
            done = subprocess.run(command, cwd=self.here, env=environment, capture_output=True, timeout=120, check=False)
            if out_file is not None and out_file.is_file() and out_file.stat().st_size > 0:
                return out_file.read_text(encoding="utf-8", errors="replace")
            return (done.stdout + b"\n" + done.stderr).decode("utf-8", errors="replace")
        except (OSError, subprocess.TimeoutExpired):
            return ""
        finally:
            if cmd_file is not None:
                cmd_file.unlink(missing_ok=True)
            if out_file is not None:
                out_file.unlink(missing_ok=True)


# ---------------------------------------------------------------- frame times

def read_mangohud(path: Path):
    """[(seconds since the log started, frame time in ms)] of a MangoHud log."""
    lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    at = next((i for i, line in enumerate(lines) if {"frametime", "elapsed"} <= set(line.split(","))), None)
    if at is None:
        return []
    rows = []
    for row in csv.DictReader(io.StringIO("\n".join(lines[at:]))):
        try:
            rows.append((int(row["elapsed"]) / 1e9, float(row["frametime"])))
        except (TypeError, ValueError, KeyError):
            continue            # the last line can be cut off when the game is stopped
    return rows


def world_frames(folder: Path, world_start: float, seconds: float):
    """The frames of the measured time from the MangoHud logs in folder: (log, rows).

    MangoHud logs from the start of the game. It writes each frame at once, so the file's last change is the time of
    its last row: that places every row on the clock (world_start is time.time() when the measuring began)."""
    best = (None, [])
    for path in sorted(folder.glob("*.csv")):
        if path.name.endswith("_summary.csv"):
            continue
        try:
            rows = read_mangohud(path)
            changed = path.stat().st_mtime
        except OSError:
            continue
        if not rows:
            continue
        began = changed - rows[-1][0]
        inside = [(began + t - world_start, ms) for t, ms in rows if 0 <= began + t - world_start <= seconds and ms > 0]
        if len(inside) > len(best[1]):
            best = (path, inside)
    return best


def write_frames(folder: Path, world_start, seconds: float, target: Path):
    """<tag>.frames.csv with the kit's own column names: these are MangoHud's frames, not PresentMon's.
    Returns why there are none, or None."""
    if world_start is None:
        return "the game never reached the world"
    log, rows = world_frames(folder, world_start, seconds)
    if log is None:
        return ("MangoHud logged no frames of the measured time" if any(folder.glob("*.csv"))
                else "MangoHud wrote no log: is it installed, with its Vulkan layer?")
    with target.open("w", encoding="ascii", newline="") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerow(FRAME_COLUMNS)
        writer.writerows((f"{ms:.4f}", f"{t:.4f}") for t, ms in rows)
    return None


# ---------------------------------------------------------------- what this PC has

def layer_files():
    folders = [Path("/usr/share/vulkan/implicit_layer.d"), Path("/etc/vulkan/implicit_layer.d"),
               Path("/usr/local/share/vulkan/implicit_layer.d"), Path.home() / ".local/share/vulkan/implicit_layer.d"]
    return [p for folder in folders if folder.is_dir() for p in sorted(folder.glob("*angoHud*.json"))]


def is_wayland() -> bool:
    return bool(os.environ.get("WAYLAND_DISPLAY")) or os.environ.get("XDG_SESSION_TYPE") == "wayland"


def os_name():
    try:
        return f"{platform.freedesktop_os_release().get('PRETTY_NAME', 'Linux')}, kernel {platform.release()}"
    except (OSError, AttributeError):
        return f"Linux, kernel {platform.release()}"


def check(config: dict, builds: list, game_exe, input_backend: str) -> list:
    """[(state, what, detail)]: OK, NOTE (works, but something is missing) or STOP. Starts nothing."""
    rows = []
    try:
        proton = pick_proton(config)
        versions = proton_versions(proton)
        rows.append(("OK", "Proton", f"{versions['proton']}, vkd3d-proton {versions['vkd3d-proton'] or 'unknown'}, "
                                     f"DXVK {versions['dxvk'] or 'unknown'}"))
    except SystemExit as exc:
        rows.append(("STOP", "Proton", str(exc)))
    if game_exe and Path(game_exe).is_file():
        rows.append(("OK", "Game", "found"))
    else:
        rows.append(("STOP", "Game", f"linux.game_exe is not a file: {game_exe or '(empty)'}"))
    if not builds:
        rows.append(("STOP", "Builds", "no build in queue.txt or in builds_dir/build-info: copy a build from a Windows PC first (docs/LINUX.md)"))
    for name, exe in builds:
        ok = isinstance(exe, Path) and exe.is_file()
        rows.append(("OK" if ok else "STOP", f"Build {name}", "found" if ok else f"not found: {exe}"))
    if not settings(config).get("mangohud", True):
        rows.append(("NOTE", "MangoHud", "turned off in config.linux.json: no frame times, so G3 stays HOLD"))
    elif layer_files():
        rows.append(("OK", "MangoHud", "Vulkan layer found"))
    else:
        rows.append(("STOP", "MangoHud", "its Vulkan layer was not found: install the package mangohud (not the Flatpak)"))
    session = "Wayland" if is_wayland() else "X11"
    if shutil.which("xdotool") and os.environ.get("DISPLAY"):
        rows.append(("OK", "Window", f"xdotool found, {session} session"))
    else:
        rows.append(("STOP", "Window", "xdotool and an X11 display (XWayland on Wayland) are needed: the bench reads "
                                       "the draws from the window title and checks which window is in front"))
    if input_backend == "none":
        rows.append(("NOTE", "Keys", "no way to press keys: on Wayland install ydotool and start ydotoold, or log in to X11"))
    else:
        rows.append(("OK", "Keys", input_backend))
    return rows


def print_check(rows: list, target: Path | None = None) -> bool:
    for state, what, detail in rows:
        print(f"{state:4}  {what}: {detail}")
    ready = not any(state == "STOP" for state, _, _ in rows)
    print("Ready to run." if ready else "Not ready: fix the STOP lines first.")
    if target is not None:
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(json.dumps({"ready": ready, "os": os_name(), "python": sys.version.split()[0],
                                      "checks": [{"state": s, "what": w, "detail": d} for s, w, d in rows]}, indent=2),
                          encoding="utf-8")
    return ready
