"""Upstream FAIRkit compatible collection profile for UniversalFAIRkit.

Reproduces the artifact set, field names, units, cadence and statistics of the
original Windows FAIRkit (scripts/bench.ps1, run_bench.ps1, pack_run.ps1,
pc_info.ps1) so benchmark result zips can be submitted without downstream
changes. Cross-platform gaps fall back to nulls instead of substituting a
different metric.
"""
from __future__ import annotations

import csv
import ctypes
import datetime as dt
import io
import json
import math
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import zipfile
from pathlib import Path

import psutil

from universal_fairkit import (GpuSampler, gpu_sample, select_input_backend, send_input_event,
                               key_object, linux_keycode)
import fair_mode
import linux_run

MIB = 1048576


def platform_key() -> str:
    if sys.platform == "win32":
        return "windows"
    if sys.platform.startswith("linux"):
        return "linux"
    return sys.platform


def command_output(args, timeout: float = 4):
    try:
        p = subprocess.run(args, capture_output=True, text=True, timeout=timeout, check=False)
        return p.stdout if p.returncode == 0 else None
    except (OSError, subprocess.TimeoutExpired):
        return None


def truthy(value) -> bool:
    if isinstance(value, bool):
        return value
    if value is None:
        return False
    return str(value).strip().lower() in {"1", "true", "yes", "on"}


# ---------------------------------------------------------------- window title

def _windows_window(pid: int):
    user32 = ctypes.windll.user32
    from ctypes import wintypes
    found = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)
    def callback(hwnd, _):
        if not user32.IsWindowVisible(hwnd):
            return True
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value != pid:
            return True
        length = user32.GetWindowTextLengthW(hwnd)
        if length <= 0:
            return True
        buffer = ctypes.create_unicode_buffer(length + 1)
        user32.GetWindowTextW(hwnd, buffer, length + 1)
        rect = wintypes.RECT()
        user32.GetWindowRect(hwnd, ctypes.byref(rect))
        if buffer.value.strip():
            found.append({"title": buffer.value, "rect": (rect.left, rect.top, rect.right, rect.bottom), "hwnd": hwnd,
                          "pid": pid})
        return True

    user32.EnumWindows(callback, 0)
    if not found:
        return None
    return max(found, key=lambda item: (item["rect"][2] - item["rect"][0]) * (item["rect"][3] - item["rect"][1]))


def _linux_window(pid: int):
    if shutil.which("xdotool"):
        out = command_output(["xdotool", "search", "--pid", str(pid)], timeout=3)
        windows = []
        if out:
            for window_id in out.split():
                title = command_output(["xdotool", "getwindowname", window_id], timeout=3)
                if not (title and title.strip()):
                    continue
                geom = command_output(["xdotool", "getwindowgeometry", "--shell", window_id], timeout=3)
                rect = None
                area = 0
                if geom:
                    values = dict(line.split("=", 1) for line in geom.splitlines() if "=" in line)
                    try:
                        width, height = int(values["WIDTH"]), int(values["HEIGHT"])
                        rect = (int(values["X"]), int(values["Y"]),
                                int(values["X"]) + width, int(values["Y"]) + height)
                        area = width * height
                    except (KeyError, ValueError):
                        rect = None
                windows.append((area, {"title": title, "rect": rect, "window_id": window_id}))
        if windows:
            return max(windows, key=lambda item: item[0])[1]
    return None


def window_for_process(process: psutil.Process):
    override = os.environ.get("UFK_FAKE_TITLE")
    if override is not None:
        return {"title": override, "rect": None}
    pids = [process.pid]
    try:
        pids += [child.pid for child in process.children(recursive=True)]
    except (psutil.Error, OSError):
        pass
    for pid in pids:
        try:
            if sys.platform == "win32":
                hit = _windows_window(pid)
            elif sys.platform.startswith("linux"):
                hit = _linux_window(pid)
            else:
                hit = None
        except Exception:
            hit = None
        if hit:
            return hit
    return None


def parse_title(title: str):
    fps = -1
    draws = -1
    if title:
        match = re.search(r"(\d+(?:\.\d+)?)\s+fps", title, re.I)
        if match:
            fps = float(match.group(1))
        else:
            match = re.search(r"(\d+(?:\.\d+)?)\s+native", title, re.I)
            if match:
                fps = float(match.group(1))
        match = re.search(r"(\d+(?:\.\d+)?)(k?)\s+(draws|dessins)", title, re.I)
        if match:
            draws = int(float(match.group(1)) * (1000 if match.group(2) else 1))
    return fps, draws


# ---------------------------------------------------------------- memory / gpu

class _MemoryStatusEx(ctypes.Structure):
    _fields_ = [
        ("dwLength", ctypes.c_ulong),
        ("dwMemoryLoad", ctypes.c_ulong),
        ("ullTotalPhys", ctypes.c_ulonglong),
        ("ullAvailPhys", ctypes.c_ulonglong),
        ("ullTotalPageFile", ctypes.c_ulonglong),
        ("ullAvailPageFile", ctypes.c_ulonglong),
        ("ullTotalVirtual", ctypes.c_ulonglong),
        ("ullAvailVirtual", ctypes.c_ulonglong),
        ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
    ]


def system_commit_mib():
    if sys.platform == "win32":
        try:
            status = _MemoryStatusEx()
            status.dwLength = ctypes.sizeof(_MemoryStatusEx)
            if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
                used = status.ullTotalPageFile - status.ullAvailPageFile
                return int(used / MIB)
        except Exception:
            return None
    elif sys.platform.startswith("linux"):
        try:
            info = {}
            for line in Path("/proc/meminfo").read_text().splitlines():
                if ":" in line:
                    key, value = line.split(":", 1)
                    info[key.strip()] = value.strip()
            if "Committed_AS" in info:
                return int(int(info["Committed_AS"].split()[0]) / 1024)
        except OSError:
            return None
    return None


def windows_memory():
    if sys.platform != "win32":
        return None
    script = ("$o = Get-CimInstance Win32_OperatingSystem; "
              "'{0},{1}' -f [int](($o.TotalVirtualMemorySize - $o.FreeVirtualMemory) / 1KB), [int]($o.FreePhysicalMemory / 1KB)")
    out = command_output(["powershell", "-NoProfile", "-NonInteractive", "-Command", script], timeout=8)
    if not out:
        return None
    parts = out.strip().split(",")
    if len(parts) == 2 and all(part.lstrip("-").isdigit() for part in parts):
        return int(parts[0]), int(parts[1])
    return None


def process_private_mib(process: psutil.Process):
    try:
        info = process.memory_info()
        if hasattr(info, "private"):
            return int(info.private / MIB)
    except (psutil.Error, OSError):
        pass
    try:
        full = process.memory_full_info()
        if hasattr(full, "uss"):
            return int(full.uss / MIB)
    except (psutil.Error, OSError):
        pass
    return None


def windows_gpu_counter():
    script = ("$c = Get-Counter '\\GPU Adapter Memory(*)\\Dedicated Usage' -ErrorAction Stop; "
              "$m = ($c.CounterSamples | Measure-Object CookedValue -Maximum).Maximum; "
              "[int]($m / 1MB)")
    out = command_output(["powershell", "-NoProfile", "-NonInteractive", "-Command", script], timeout=6)
    if out and out.strip().lstrip("-").isdigit():
        return int(out.strip()), -1
    return None


def fairkit_vram(sampler: GpuSampler):
    row, _ = sampler.snapshot()
    used = row.get("vram_used_mib")
    total = row.get("vram_total_mib")
    if used is None and sys.platform == "win32":
        fallback = windows_gpu_counter()
        if fallback:
            used, total = fallback
    return (int(round(used)) if used is not None else -1,
            int(round(total)) if total is not None else -1)


# ---------------------------------------------------------------- frame times

def frame_summary(path: Path, presentmon: str | None):
    candidates = ["FrameTime", "MsBetweenPresents", "msBetweenPresents", "frametime_ms", "frametime"]
    if not path.is_file():
        if sys.platform.startswith("linux"):
            why = "no MangoHud log and no capture file"
        elif not (presentmon and Path(presentmon).exists()):
            why = "PresentMon not found"
        else:
            # What PresentMon itself said, rather than a guess (12 Dec: lost events were reported as missing rights).
            log = path.with_name(path.name.replace(".frames.csv", ".presentmon.log"))
            try:
                raw = log.read_bytes()
                text = raw[2:].decode("utf-16-le", errors="replace") if raw[:2] == b"\xff\xfe" else \
                    raw.decode("utf-8-sig", errors="replace")
                said = " / ".join(x.strip() for x in text.splitlines() if x.strip())[:300]
            except OSError:
                said = ""
            why = f"PresentMon wrote nothing; it reported: {said}" if said else \
                "PresentMon wrote nothing (needs an administrator or a member of Performance Log Users)"
        return {"source": f"none: {why}"}
    times = []
    column = None
    try:
        lines = path.read_text(encoding="utf-8-sig").splitlines()
        header_at = None
        for index, line in enumerate(lines):
            fields = next(csv.reader([line]))
            match = next((name for name in candidates if name in fields), None)
            if match:
                header_at, column = index, match
                break
        if header_at is None:
            return {"source": "none: no frames in the log"}
        reader = csv.DictReader(io.StringIO("\n".join(lines[header_at:])))
        for row in reader:
            try:
                value = float(row[column])
                if value > 0:
                    times.append(value)
            except (TypeError, ValueError, KeyError):
                continue
    except (OSError, ValueError):
        return {"source": "none: no frames in the log"}
    if len(times) < 2:
        return {"source": "none: no frames in the log"}
    ordered = sorted(times)
    at = lambda q: ordered[min(len(ordered) - 1, int(math.floor(q * (len(ordered) - 1))))]
    return {
        "source": f"{'mangohud' if column.startswith('frametime') else 'presentmon'} ({column})",
        "total_frames": len(times),
        "median_ms": round(at(0.5), 1),
        "p90_ms": round(at(0.9), 1),
        "p95_ms": round(at(0.95), 1),
        "p99_ms": round(at(0.99), 1),
        "over50_ms": sum(1 for value in times if value > 50),
        "over100_ms": sum(1 for value in times if value > 100),
        "longest_ms": round(ordered[-1], 1),
        "frametime_avg_fps": round(1000 / statistics.fmean(times), 1),
    }


# ---------------------------------------------------------------- screenshots

def _linux_active_window():
    out = command_output(["xdotool", "getactivewindow"], timeout=3)
    return out.strip() if out else None


def focus_game(window) -> bool:
    """Brings the game to the front. True only when it really is: keys must never go to another window."""
    if sys.platform == "win32":
        if window and window.get("hwnd"):
            user32 = ctypes.windll.user32
            from ctypes import wintypes
            hwnd = window["hwnd"]
            try:
                if user32.IsIconic(hwnd):
                    return False
                foreground = ctypes.WinDLL("user32", use_last_error=True).GetForegroundWindow
                foreground.restype = wintypes.HWND
                foreground.argtypes = []
                if foreground() != hwnd:
                    # Windows refuses focus to a background process unless a key was just
                    # pressed: a short Alt tap first (upstream bench.ps1 Focus workaround).
                    user32.keybd_event(0x12, 0, 0, 0)
                    user32.keybd_event(0x12, 0, 2, 0)
                    user32.SetForegroundWindow(hwnd)
                    time.sleep(0.3)
                return foreground() == hwnd
            except Exception:
                return False
        return False
    if not (window and window.get("window_id")):
        return False
    window_id = str(window["window_id"])
    if _linux_active_window() != window_id:
        try:
            subprocess.run(["xdotool", "windowactivate", "--sync", window_id],
                           timeout=3, capture_output=True, check=False)
        except (OSError, subprocess.TimeoutExpired):
            return False
    return _linux_active_window() == window_id


def send_key(backend, controller, window, name, action):
    if backend not in {"pynput", "ydotool"}:
        return controller
    # A release is always sent: a key must not stay down because the game lost the front.
    if action != "up" and not focus_game(window):
        return controller
    if backend == "pynput" and controller is None:
        from universal_fairkit import keyboard
        controller = keyboard.Controller()
    send_input_event(backend, controller, {"key": name, "action": action})
    return controller


def capture_shot(path: Path, window):
    if sys.platform.startswith("linux") and linux_run.is_wayland():
        from universal_fairkit import take_screenshot
        return take_screenshot(path)
    try:
        import mss
        import mss.tools
    except Exception:
        return False
    try:
        with mss.mss() as capture:
            region = None
            if window and window.get("rect"):
                left, top, right, bottom = window["rect"]
                if right > left and bottom > top:
                    region = {"left": left, "top": top, "width": right - left, "height": bottom - top}
            shot = capture.grab(region or capture.monitors[1])
            mss.tools.to_png(shot.rgb, shot.size, output=str(path))
        return True
    except Exception:
        try:
            from universal_fairkit import take_screenshot
            return take_screenshot(path)
        except Exception:
            return False


def contact_sheet(shots_dir: Path, out: Path) -> bool:
    try:
        from PIL import Image, ImageDraw
    except ImportError:
        return False
    files = sorted(shots_dir.glob("*.png"))
    if not files:
        return False
    cols, tw, th = 6, 320, 180
    rows = math.ceil(len(files) / cols)
    sheet = Image.new("RGB", (cols * tw, rows * (th + 16)), (0, 0, 0))
    draw = ImageDraw.Draw(sheet)
    for index, file in enumerate(files):
        with Image.open(file) as image:
            thumb = image.convert("RGB").resize((tw, th))
        x = (index % cols) * tw
        y = (index // cols) * (th + 16)
        sheet.paste(thumb, (x, y + 16))
        draw.text((x + 2, y + 1), file.stem, fill=(255, 255, 255))
    sheet.save(out)
    return True


# ---------------------------------------------------------------- pc info

def pc_info(presentmon: str | None, kit_date: str | None = None):
    info = {"cpu": None, "cores": None, "threads": None, "gpus": [], "nvidiaSmi": None,
            "ramGb": None, "ramSpeedMhz": None, "windows": None, "laptop": False,
            "presentMon": bool(presentmon and Path(presentmon).exists()), "kitDate": kit_date}
    if sys.platform == "win32":
        script = (
            "$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1; "
            "$gpus = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Basic Display|Virtual|Remote' }); "
            "$os = Get-CimInstance Win32_OperatingSystem; "
            "$ram = (Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory; "
            "$sticks = @(Get-CimInstance Win32_PhysicalMemory); "
            "$bat = [bool](Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue); "
            "$o = [ordered]@{ cpu=$cpu.Name.Trim(); cores=$cpu.NumberOfCores; threads=$cpu.NumberOfLogicalProcessors; "
            "gpus=@($gpus | ForEach-Object { [ordered]@{ name=$_.Name; driver=$_.DriverVersion } }); "
            "ramGb=[math]::Round($ram / 1GB, 1); ramSpeedMhz=($sticks | Measure-Object Speed -Maximum).Maximum; "
            "windows=\"$($os.Caption) $($os.Version)\"; laptop=$bat }; "
            "$o | ConvertTo-Json -Depth 5")
        out = command_output(["powershell", "-NoProfile", "-NonInteractive", "-Command", script], timeout=20)
        if out:
            try:
                data = json.loads(out)
                for key in ("cpu", "cores", "threads", "gpus", "ramGb", "ramSpeedMhz", "windows", "laptop"):
                    if key in data:
                        info[key] = data[key]
            except ValueError:
                pass
    elif sys.platform.startswith("linux"):
        try:
            for line in Path("/proc/cpuinfo").read_text().splitlines():
                if line.lower().startswith("model name"):
                    info["cpu"] = line.split(":", 1)[1].strip()
                    break
        except OSError:
            pass
        info["cores"] = psutil.cpu_count(logical=False)
        info["threads"] = psutil.cpu_count(logical=True)
        from universal_fairkit import gpu_inventory
        info["gpus"] = [{"name": item.get("model") or item.get("vendor_id"), "driver": item.get("driver_version")}
                        for item in gpu_inventory()]
        info["os"] = linux_run.os_name()
        info["laptop"] = any(Path("/sys/class/power_supply").glob("BAT*")) if Path("/sys/class/power_supply").is_dir() else False
    if info.get("ramGb") is None:
        info["ramGb"] = round(psutil.virtual_memory().total / (1024 ** 3), 1)
    smi = command_output(["nvidia-smi", "--query-gpu=name,memory.total,driver_version", "--format=csv,noheader"], timeout=3)
    info["nvidiaSmi"] = smi.strip() if smi else None
    return info


def utc_offset_min():
    return int(dt.datetime.now().astimezone().utcoffset().total_seconds() // 60)


def resolve_presentmon(config: dict, root: Path, override=None):
    explicit = override or config.get("presentmon")
    if explicit:
        return str(explicit)
    if sys.platform != "win32":
        return None
    candidates = [
        Path(r"C:\Program Files\NVIDIA Corporation\FrameViewSDK\bin\PresentMon_x64.exe"),
        root / "tools" / "PresentMon.exe",
        root.parent / "tools" / "PresentMon.exe",
    ]
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    return str(candidates[1])


# ---------------------------------------------------------------- kit config / ray tracing / queue helpers

def parse_kit_config(kit_root: Path):
    values = {"game_exe": "", "builds_dir": "", "bench_presentmon": ""}
    path = kit_root / "config.ps1"
    try:
        text = path.read_text(encoding="utf-8-sig", errors="replace")
    except OSError:
        return values
    for key, pattern in (("game_exe", r"\$GameExe\s*=\s*'([^']*)'"),
                         ("builds_dir", r"\$BuildsDir\s*=\s*'([^']*)'"),
                         ("bench_presentmon", r"\$BenchPresentMon\s*=\s*'([^']*)'")):
        match = re.search(pattern, text)
        if match:
            values[key] = match.group(1).strip()
    return values


def rt_setup(kind: str, state: str):
    hi = state == "on"
    q = "high" if hi else "low"
    sw = "on" if hi else "off"
    kind = (kind or "none").strip()
    if kind == "larp-ini":
        return {"env": [], "ini": {"bvh_quality": q, "rt_directional_shadows": q,
                                    "rt_local_shadows": q, "rt_lod_light_shadows": sw,
                                    "rt_dynamic_shadows": sw},
                "label": "on (high)" if hi else "lowest (this build has no off switch)"}
    if kind == "victory-rt":
        return {"env": [f"VICTORY_BVH_QUALITY={q}", f"VICTORY_RT_DIRECTIONAL_SHADOWS={q}",
                        f"VICTORY_RT_LOCAL_SHADOWS={q}", f"VICTORY_RT_LOD_LIGHT_SHADOWS={sw}",
                        f"VICTORY_RT_DYNAMIC_SHADOWS={sw}"], "ini": None,
                "label": "on (high)" if hi else "lowest (this build has no off switch)"}
    match = re.match(r"^env:([A-Z0-9_]+)=([^/]*)/(.*)$", kind)
    if match:
        return {"env": [f"{match.group(1)}={match.group(2) if hi else match.group(3)}"],
                "ini": None, "label": state}
    return {"env": [], "ini": None, "label": "as the build ships (no switch known)"}


def apply_larp_ini(data_dir: Path, keys: dict):
    if not keys:
        return
    base = Path(data_dir)
    sub = next((p for p in base.iterdir() if p.is_dir()), None) if base.is_dir() else None
    target = (sub or base) / "settings.ini"
    target.parent.mkdir(parents=True, exist_ok=True)
    lines = target.read_text(encoding="ascii", errors="replace").splitlines() if target.is_file() else []
    for key, value in keys.items():
        pattern = re.compile(rf"^\s*{re.escape(str(key))}\s*=")
        index = next((i for i, line in enumerate(lines) if pattern.match(line)), None)
        if index is None:
            lines.append(f"{key} = {value}")
        else:
            lines[index] = f"{key} = {value}"
    target.write_text("\n".join(lines) + "\n", encoding="ascii", errors="replace")


def process_name_matches(name: str, proc_name: str) -> bool:
    actual = (name or "").lower()
    wanted = (proc_name or "").lower()
    if not actual or not wanted:
        return False
    return actual == wanted or actual == wanted + ".exe" or actual.removesuffix(".exe") == wanted.removesuffix(".exe")


def is_process(proc, proc_name: str) -> bool:
    """Linux cuts a process name after 15 characters, and Wine keeps the program's Windows path in argument 0."""
    if process_name_matches(proc.info.get("name", ""), proc_name):
        return True
    if not sys.platform.startswith("linux"):
        return False
    program = (proc.info.get("cmdline") or [""])[0]
    return "\\" in program and process_name_matches(program.rsplit("\\", 1)[-1], proc_name)


def has_ended(proc) -> bool:
    """Linux gives no exit code for a process the bench did not start itself, so a crash has to be seen this way."""
    try:
        return not proc.is_running() or proc.status() == psutil.STATUS_ZOMBIE
    except psutil.NoSuchProcess:
        return True
    except (psutil.Error, OSError):
        return False


def _ancestor_pids():
    pids = {os.getpid()}
    try:
        current = psutil.Process()
        for parent in current.parents():
            pids.add(parent.pid)
    except (psutil.Error, OSError):
        pass
    return pids


def find_tracked_process(launcher_ps, proc_name: str, pattern: str | None):
    excluded = _ancestor_pids()
    if launcher_ps is not None:
        excluded.add(launcher_ps.pid)
    candidates = []
    try:
        iterator = psutil.process_iter(["pid", "name", "cmdline", "create_time"])
    except (psutil.Error, OSError):
        iterator = []
    for proc in iterator:
        try:
            if proc.pid in excluded or not is_process(proc, proc_name):
                continue
            if pattern and not re.search(pattern, " ".join(proc.info.get("cmdline") or [])):
                continue
            candidates.append(proc)
        except (psutil.Error, OSError, AttributeError):
            continue
    if candidates:
        return min(candidates, key=lambda item: item.info.get("create_time") or 0)
    if launcher_ps is not None:
        try:
            children = launcher_ps.children(recursive=True)
        except (psutil.Error, OSError):
            children = []
        for child in children:
            try:
                if process_name_matches(child.name(), proc_name):
                    return child
            except (psutil.Error, OSError):
                continue
    return None


def kill_processes_by_name(proc_name: str, pattern: str | None = None):
    excluded = _ancestor_pids()
    deadline = time.monotonic() + 60
    while True:
        alive = False
        try:
            iterator = psutil.process_iter(["pid", "name", "cmdline"])
        except (psutil.Error, OSError):
            return
        for proc in iterator:
            try:
                if proc.pid in excluded or not is_process(proc, proc_name):
                    continue
                if pattern and not re.search(pattern, " ".join(proc.info.get("cmdline") or [])):
                    continue
                alive = True
                try:
                    proc.kill()
                except (psutil.Error, OSError):
                    pass
            except (psutil.Error, OSError, AttributeError):
                continue
        if not alive or time.monotonic() >= deadline:
            return
        time.sleep(0.5)


def process_exit_code(proc):
    if proc is None:
        return None
    try:
        return proc.wait(timeout=0)
    except (psutil.TimeoutExpired, psutil.NoSuchProcess, OSError):
        return None


def run_preload_script(root: Path, script, code: str):
    script_path = Path(script)
    if not script_path.is_file():
        return [f"preload not found: {script_path}"]
    env = os.environ.copy()
    env["BENCH_RUN_CODE"] = code or ""
    try:
        done = subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
                               "-File", str(script_path)], cwd=str(root), env=env,
                              capture_output=True, text=True, timeout=None, check=False)
        text = (done.stdout or "") + (done.stderr or "")
    except OSError as exc:
        return [f"preload failed to start: {exc}"]
    return [line for line in text.splitlines() if line.strip()][-3:]


def find_code_overlay(root: Path):
    for candidate in (root / "scripts" / "code_overlay.ps1",
                      root.parent / "scripts" / "code_overlay.ps1"):
        if candidate.is_file():
            return candidate
    return None


def start_code_overlay(root: Path, code: str, game_pid: int):
    if not code or sys.platform != "win32":
        return None
    script = find_code_overlay(root)
    if script is None:
        return None
    try:
        return subprocess.Popen(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
                                 "-WindowStyle", "Hidden", "-File", str(script),
                                 "-Code", code, "-GamePid", str(game_pid)],
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except OSError:
        return None


def stop_code_overlay(overlay_proc):
    if overlay_proc is None:
        return
    try:
        if overlay_proc.poll() is None:
            overlay_proc.terminate()
            overlay_proc.wait(timeout=5)
    except (OSError, subprocess.TimeoutExpired):
        try:
            overlay_proc.kill()
        except (OSError, ProcessLookupError):
            pass


def parse_queue_file(path: Path):
    rows = []
    try:
        lines = path.read_text(encoding="utf-8-sig", errors="replace").splitlines()
    except OSError as exc:
        raise SystemExit(f"queue file not found: {path}") from exc
    for line in lines:
        text = line.strip()
        if not text or text.startswith("#"):
            continue
        fields = [field.strip() for field in text.split("|")]
        fields += [""] * (8 - len(fields))
        try:
            world_timeout = int(float(fields[5])) if fields[5] else 1200
        except ValueError:
            world_timeout = 1200
        rows.append({"name": fields[0], "play": fields[1], "process": fields[2],
                     "preload": fields[3], "mandatory": fields[4] == "1",
                     "world_timeout": world_timeout, "data_env": fields[6] or "VICTORY_DATA_DIR",
                     "rt": fields[7] or "none"})
    return rows


def _resolve_from(base: Path, value) -> Path:
    path = Path(str(value))
    return path.resolve() if path.is_absolute() else (base / path).resolve()


def build_queue_entries(config: dict, kit_root: Path, queue_entry: dict, console: str, name: str,
                          results_root: Path, fair: bool = False, launch=None):
    kit_cfg = parse_kit_config(kit_root)
    game_exe = str(launch.game_exe) if launch else kit_cfg.get("game_exe") or ""
    package_dir = Path(game_exe).parent if game_exe else kit_root
    play = None if launch else _resolve_from(kit_root, queue_entry["play"])
    preload = _resolve_from(kit_root, queue_entry["preload"]) if queue_entry.get("preload") and not launch else None
    rt_on, rt_off = rt_setup(queue_entry["rt"], "on"), rt_setup(queue_entry["rt"], "off")
    has_rt = queue_entry["rt"] != "none"
    warm = int(config.get("queue_warm_seconds", 180))
    measured = int(config.get("queue_measured_seconds", 300))
    rtoff = int(config.get("queue_rtoff_seconds", 300))
    world_timeout = int(config.get("queue_world_timeout_seconds", queue_entry["world_timeout"]))
    pattern = r"\srun\s.*--execute|\splay\s"

    def make(tag, save, setup, duration, shot, preload_before=False):
        data_dir = results_root / name / f"data_{save}"
        environment = {**launch.environment(), f"{launch.prefix}_DATA_DIR": linux_run.wine_path(data_dir)} if launch \
            else {queue_entry["data_env"]: str(data_dir)}
        for item in setup["env"]:
            key, _, value = item.partition("=")
            if key:
                environment[key] = value
        environment["BENCH_CONSOLE"] = console
        if setup["env"]:
            environment["BENCH_ENV"] = ";".join(setup["env"])
        entry = {
            "tag": tag, "enabled": True, "cwd": str(launch.here) if launch else ".",
            "command": launch.play(console) if launch else ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(play)],
            "duration_seconds": duration, "world_timeout_seconds": world_timeout,
            "start_timeout_seconds": int(config.get("queue_start_timeout_seconds", 300)),
            "screenshot_interval_seconds": shot,
            "gpu_vendor": "auto", "gpu_index": 0, "console": console,
            "ray_tracing": setup["label"], "environment": environment,
            "save_source": str(kit_root / "saves" / save), "save_target": str(data_dir),
            "package_dir": str(package_dir), "input_events": [],
            "track_process_name": launch.exe.stem if launch else queue_entry["process"], "track_command_regex": pattern,
            "code_overlay": True, "mandatory": bool(queue_entry["mandatory"]),
        }
        if setup.get("ini") and not fair:
            entry["larp_ini"] = dict(setup["ini"])
        if fair:
            # fair_mode.FairRun adds the console profile and the switches at each attempt (they change when a
            # switch is restored); here only the ray tracing part of the pass.
            low = setup is rt_off
            entry["fair_low"] = low
            entry["fair_rt_env"] = list(setup["env"]) if (low or queue_entry["rt"].startswith("env:")) else []
            entry["fair_kit_root"] = str(kit_root)
            entry["_run_dir"] = str(results_root / name)
            for item in setup["env"]:
                environment.pop(item.partition("=")[0], None)
            environment.pop("BENCH_ENV", None)
        if launch:
            entry["linux"] = {"proton": True, "mangohud": launch.mangohud}
            entry["preload_before"] = bool(preload_before)
        if preload is not None:
            entry["preload_script"] = str(preload)
            entry["preload_before"] = bool(preload_before)
        return entry

    warm_shot = 60 if fair else 30          # as scripts\run_bench.ps1
    entries = [make("prologue-warm", "prologue", rt_on, warm, warm_shot, preload_before=True),
               make("openworld-warm", "openworld", rt_on, warm, warm_shot)]
    entries.append(make("prologue", "prologue", rt_on, measured, 10, preload_before=True))
    entries.append(make("openworld", "openworld", rt_on, measured, 10))
    if has_rt or fair:                       # the fair test lowers ray tracing through settings.ini for every build
        entries.append(make("openworld-rtoff", "openworld", rt_off, rtoff, 30, preload_before=True))
    if fair and (kit_root / "saves" / "city").is_dir():
        entries.append(make("city", "city", rt_on, measured, 10))
    return entries


# ---------------------------------------------------------------- per pass

def remove_path_retry(path: Path, timeout: float = 30.0):
    deadline = time.monotonic() + timeout
    while True:
        try:
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path)
            elif path.exists() or path.is_symlink():
                path.unlink()
            return
        except PermissionError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.5)


def snapshot(package_dir: Path):
    items = []
    if not package_dir.is_dir():
        return items
    for path in sorted(package_dir.rglob("*")):
        if path.is_file():
            try:
                stat = path.stat()
                items.append(f"{path}|{stat.st_size}|{stat.st_mtime_ns}")
            except OSError:
                continue
    return items


def stop_old_recordings():
    """A recording session left by a run that was stopped half way makes the next ones lose their events."""
    for name in re.findall(r"(?m)^(Bench_\S+)\s", command_output(["logman", "query", "-ets"]) or ""):
        command_output(["logman", "stop", name, "-ets"])


def run_pass(entry: dict, root: Path, run_dir: Path, config: dict, code: str) -> dict:
    tag = str(entry.get("tag") or entry["id"])
    cwd = (root / entry.get("cwd", ".")).resolve()
    key = platform_key()
    command = entry.get("platform_commands", {}).get(key, entry.get("command"))
    if not isinstance(command, list) or not command or not all(isinstance(x, str) for x in command):
        raise ValueError(f"{tag}: command must be a non-empty array of strings")
    duration = int(entry.get("duration_seconds", 300))
    world_timeout = int(entry.get("world_timeout_seconds", 420))
    world_draws = int(entry.get("world_draws_threshold", 200))
    # The fair test waits for the draws in the title: 5 s after the start a game under Proton still shows its menu.
    no_title_start = float(entry.get("no_title_world_start_seconds", math.inf if entry.get("fair_kit_root") else 5.0))
    draws_seen = False
    shot_interval = max(0.0, float(entry.get("screenshot_interval_seconds", 10)))
    memory_interval = max(1.0, float(config.get("memory_interval_seconds", 5)))
    gpu_vendor = str(entry.get("gpu_vendor", config.get("gpu_vendor", "auto"))).lower()
    gpu_index = int(entry.get("gpu_index", config.get("gpu_index", 0)))
    ray_tracing = str(entry.get("ray_tracing", "as the build ships"))
    console = str(entry.get("console", config.get("suite", {}).get("console", "")))
    presentmon = resolve_presentmon(config, root, entry.get("presentmon"))
    if presentmon and key != "windows":
        presentmon = None
    if presentmon and not Path(presentmon).is_file():
        presentmon = None

    track_name = str(entry.get("track_process_name") or entry.get("process_name") or "")
    # An empty track_command_regex in the config takes every process of that name.
    track_pattern = entry["track_command_regex"] if "track_command_regex" in entry else \
        entry.get("process_command_regex") or (r"\srun\s.*--execute|\splay\s" if track_name else None)
    start_timeout = float(entry.get("start_timeout_seconds", 300))
    overlay_enabled = bool(entry.get("code_overlay", bool(track_name)))
    if track_name:
        kill_processes_by_name(track_name, track_pattern)

    save_source = entry.get("save_source")
    save_target = entry.get("save_target")
    if save_source and save_target:
        src = (root / save_source).resolve()
        dst = (root / save_target).resolve()
        if not src.exists():
            raise FileNotFoundError(f"{tag}: save_source does not exist: {src}")
        if dst.exists():
            remove_path_retry(dst)
        if src.is_dir():
            shutil.copytree(src, dst)
        else:
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
    if save_target and entry.get("fair_ini"):
        fair_mode.set_fair_ini(entry.get("fair_kit_root", root), (root / save_target).resolve(), entry["fair_ini"])
    elif save_target and entry.get("fair_remove_ini"):
        save_path = (root / save_target).resolve()
        sub = next((p for p in save_path.iterdir() if p.is_dir()), None) if save_path.is_dir() else None
        ((sub or save_path) / "settings.ini").unlink(missing_ok=True)
    if entry.get("larp_ini") and save_target:
        apply_larp_ini((root / save_target).resolve(), entry["larp_ini"])

    package_dir = (root / entry.get("package_dir", entry.get("cwd", "."))).resolve()
    before = snapshot(package_dir)

    shots = run_dir / f"shots_{tag}"
    # Last time's files must not stand in for a pass that writes none.
    remove_path_retry(shots)
    for stale in run_dir.glob(f"{tag}.*"):
        remove_path_retry(stale)
    shots.mkdir(parents=True, exist_ok=True)
    stdout_path = run_dir / f"{tag}.stdout.log"
    stderr_path = run_dir / f"{tag}.stderr.log"
    presentmon_log = run_dir / f"{tag}.presentmon.log"
    frame_csv = run_dir / f"{tag}.frames.csv"
    presentmon_log.write_bytes(b"")
    frame_csv.unlink(missing_ok=True)
    frame_source = entry.get("frame_csv_source")
    if frame_source and not presentmon:
        source = Path(frame_source) if Path(frame_source).is_absolute() else (root / frame_source)
        if source.is_file():
            shutil.copy2(source, frame_csv)

    env = os.environ.copy()
    for k, v in entry.get("environment", {}).items():
        if v is None or str(v) == "":
            env.pop(str(k), None)          # the build's own default (as Set-Item Env:NAME '' in the PowerShell kit)
        else:
            env[str(k)] = str(v)
    if code:
        env["BENCH_RUN_CODE"] = code
    mangohud_dir = None
    if key == "linux" and (entry.get("linux") or {}).get("mangohud"):
        mangohud_dir = run_dir / f"mangohud_{tag}"
        remove_path_retry(mangohud_dir)
        mangohud_dir.mkdir(parents=True)
        env.update(linux_run.mangohud_environment(mangohud_dir))
    if key == "linux" and not shutil.which("xdotool"):
        print("xdotool is not installed: the bench can't read the window title or check which window is in front, "
              "so it presses no keys.", file=sys.stderr)

    started = dt.datetime.now()
    input_backend = select_input_backend(str(entry.get("input_backend", "auto")).lower())
    if input_backend == "none" and (entry.get("title_enter", True) or entry.get("input_events")):
        print("No way to press keys in this session (on Wayland: install ydotool and start ydotoold, or log in to "
              "X11).", file=sys.stderr)
    events = sorted(entry.get("input_events", []), key=lambda e: float(e.get("at_seconds", 0)))
    next_event = 0
    held_keys = set()
    controller = None
    input_error = None
    title_enter = bool(entry.get("title_enter", True))
    enter_key = str(entry.get("enter_key", "enter"))
    enter_interval = float(entry.get("enter_interval_seconds", 15))
    next_enter = float(entry.get("enter_first_seconds", 30))
    enter_max = int(entry.get("enter_max_presses", 200))
    enter_presses = 0
    stand_in_pad = bool(entry.get("stand_in_pad", config.get("stand_in_pad", False)))
    pad_down = set()
    next_s = None
    turn_n = 0
    w_down = False
    pm_err = None

    cmd_file = None
    proton_log_path = None
    proton_handle = None
    stdout_handle = None
    stderr_handle = None
    if key == "linux" and (entry.get("linux") or {}).get("proton"):
        command, cmd_file = linux_run.wrap_proton_command(command, stdout_path, stderr_path, work_dir=run_dir)
    try:
        if cmd_file is not None:
            fd, raw_plog = tempfile.mkstemp(prefix=f"ufk-{tag}-", suffix=".proton.log", dir=str(run_dir))
            proton_log_path = Path(raw_plog)
            proton_handle = os.fdopen(fd, "w", encoding="utf-8", errors="replace")
            process = subprocess.Popen(command, cwd=cwd, env=env, stdout=proton_handle, stderr=subprocess.STDOUT)
        else:
            stdout_handle = stdout_path.open("w", encoding="utf-8", errors="replace")
            stderr_handle = stderr_path.open("w", encoding="utf-8", errors="replace")
            process = subprocess.Popen(command, cwd=cwd, env=env, stdout=stdout_handle, stderr=stderr_handle)
    except Exception:
        for handle in (stdout_handle, stderr_handle, proton_handle):
            if handle is not None:
                handle.close()
        if cmd_file is not None:
            cmd_file.unlink(missing_ok=True)
        if proton_log_path is not None:
            proton_log_path.unlink(missing_ok=True)
        raise
    sampler = GpuSampler(gpu_vendor, gpu_index, memory_interval)
    sampler.start()
    ps = psutil.Process(process.pid)
    launcher_ps = ps
    tracked_ps = None
    tracked_resolved = not track_name
    overlay_proc = None
    overlay_pid = None

    rows = ["t,fps,draws"]
    vrows = ["t,used_mb,total_mb"]
    grows = ["t,gpu_util_pct,vram_used_mb,vram_total_mb,source"]
    mrows = ["t,game_ws_mb,game_private_mb,system_commit_mb,free_ram_mb"]
    world_start = None
    world_clock = None
    last_world = 0.0
    crashed = False
    end = "time"
    next_v = 0.0
    next_shot = 5.0
    shot_n = 0
    pm = None
    pm_started = False
    run_started = time.monotonic()

    guard = fair_mode.MemoryGuard(entry.get("fair_kit_root", root), lambda: (tracked_ps, launcher_ps))
    guard.start()
    try:
        while True:
            now = time.monotonic()
            elapsed = now - run_started
            if track_name and not tracked_resolved:
                found = find_tracked_process(launcher_ps, track_name, track_pattern)
                if found is not None:
                    tracked_ps = found
                    ps = found
                    tracked_resolved = True
                elif elapsed >= start_timeout:
                    end = f"{track_name} never started"
                    break
                elif process.poll() is not None and elapsed >= 2:
                    end = f"{track_name} never started"
                    break
            if tracked_resolved and track_name and tracked_ps is not None:
                exit_code = process_exit_code(tracked_ps)
                if exit_code is not None or (key != "windows" and has_ended(tracked_ps)):
                    crashed = True
                    end = f"exited code {'unknown' if exit_code is None else exit_code}"
                    break
            elif process.poll() is not None:
                crashed = True
                end = f"exited code {process.returncode}"
                break
            window = window_for_process(ps)
            # The run code goes on the process that owns the window: the game, not the launcher that started it.
            if overlay_enabled and window and window.get("pid") and window["pid"] != overlay_pid:
                stop_code_overlay(overlay_proc)
                overlay_pid = window["pid"]
                overlay_proc = start_code_overlay(root, code, overlay_pid)
            fps, draws = parse_title(window["title"] if window else "")
            if world_start is None:
                draws_seen = draws_seen or draws >= 0
                start_now = draws >= world_draws or (not draws_seen and elapsed >= no_title_start)
                if start_now:
                    world_start = now
                    world_clock = time.time()
                    if presentmon and not pm_started:
                        stop_old_recordings()
                        try:
                            if pm_err is None:
                                pm_err = presentmon_log.open("w", encoding="utf-8", errors="replace")
                            pm = subprocess.Popen(
                                [presentmon, "--process_id", str(ps.pid), "--timed", str(duration),
                                 "--terminate_after_timed", "--terminate_on_proc_exit", "--no_console_stats",
                                 "--output_file", str(frame_csv), "--session_name", f"Bench_{tag}",
                                 "--stop_existing_session"],
                                stdout=subprocess.DEVNULL, stderr=pm_err,
                            )
                            pm_started = True
                        except OSError:
                            pm_started = False
                elif elapsed >= world_timeout:
                    end = "never reached the world"
                    break
                if (world_start is None and title_enter and elapsed >= next_enter
                        and enter_presses < enter_max and 0 <= draws < 50):
                    try:
                        if input_backend in {"pynput", "ydotool"} and focus_game(window):
                            controller = send_key(input_backend, controller, window, enter_key, "tap")
                            enter_presses += 1
                    except Exception as exc:
                        input_error = str(exc)
                        print(f"title enter disabled: {input_error}", file=sys.stderr)
                        title_enter = False
                    next_enter = elapsed + enter_interval
            else:
                world = now - world_start
                last_world = world
                if world >= duration:
                    break
                rows.append(f"{int(world)},{fps if fps >= 0 else -1},{draws if draws >= 0 else -1}")
                if world >= next_v:
                    used, total = fairkit_vram(sampler)
                    vrows.append(f"{int(world)},{used},{total}")
                    grow, _age = sampler.snapshot()
                    util = grow.get("gpu_util_percent")
                    grows.append(f"{int(world)},{int(round(util)) if util is not None else -1},{used},{total},"
                                 f"{grow.get('gpu_metric_source') or ('windows-counters' if used >= 0 else 'none')}")
                    ws = commit = free = private = None
                    try:
                        ws = int(ps.memory_info().rss / MIB)
                        private = process_private_mib(ps)
                        if sys.platform == "win32":
                            windows_values = windows_memory()
                            if windows_values:
                                commit, free = windows_values
                        if commit is None:
                            commit = system_commit_mib()
                        if free is None:
                            free = int(psutil.virtual_memory().free / MIB)
                    except (psutil.Error, OSError):
                        pass
                    if None not in (ws, private, commit, free):
                        mrows.append(f"{int(world)},{ws},{private},{commit},{free}")
                    next_v += memory_interval
                if shot_interval and world >= next_shot and shot_n < 60:
                    shot_n += 1
                    capture_shot(shots / f"s{shot_n:02d}.png", window)
                    next_shot += shot_interval
                if stand_in_pad and input_backend in {"pynput", "ydotool"}:
                    try:
                        if tag.lower().startswith("prologue") and world < 150:
                            if next_s is None:
                                next_s = 0.0
                                turn_n = 0
                            if world >= next_s and focus_game(window):
                                controller = send_key(input_backend, controller, window, "s", "down")
                                pad_down.add("s")
                                time.sleep(3.0)
                                controller = send_key(input_backend, controller, window, "s", "up")
                                pad_down.discard("s")
                                turn_n += 1
                                capture_shot(shots / f"turn{turn_n:02d}.png", window)
                                next_s += 15
                            time.sleep(1.0)
                            continue
                        if focus_game(window):
                            c = world % 30
                            if c < 20 and not w_down:
                                controller = send_key(input_backend, controller, window, "w", "down")
                                pad_down.add("w")
                                w_down = True
                            elif c >= 20 and w_down:
                                controller = send_key(input_backend, controller, window, "w", "up")
                                pad_down.discard("w")
                                w_down = False
                            if int(c) % 5 == 0 and c - math.floor(c) < 0.5:
                                controller = send_key(input_backend, controller, window, "l", "down")
                                time.sleep(0.25)
                                controller = send_key(input_backend, controller, window, "l", "up")
                        elif w_down:
                            controller = send_key(input_backend, controller, window, "w", "up")
                            pad_down.discard("w")
                            w_down = False
                    except Exception as exc:
                        input_error = str(exc)
                        print(f"stand-in pad disabled: {input_error}", file=sys.stderr)
                        stand_in_pad = False
                while next_event < len(events) and float(events[next_event].get("at_seconds", 0)) <= world:
                    event = events[next_event]
                    next_event += 1
                    if input_backend in {"pynput", "ydotool"}:
                        try:
                            if input_backend == "pynput" and controller is None:
                                from universal_fairkit import keyboard
                                controller = keyboard.Controller()
                            if str(event.get("action", "tap")).lower() != "up" and not focus_game(window):
                                print(f"{tag}: key {event.get('key')} at {event.get('at_seconds', 0)} s not pressed: "
                                      "the game is not the front window", file=sys.stderr)
                                continue
                            held, action = send_input_event(input_backend, controller, event)
                            if action == "down":
                                held_keys.add(held)
                            elif action == "up":
                                held_keys.discard(held)
                        except Exception as exc:
                            input_error = str(exc)
                            print(f"input disabled: {input_error}", file=sys.stderr)
                            break
            time.sleep(max(0.0, 1.0 - (time.monotonic() - now)))
    except KeyboardInterrupt:
        end = "interrupted"
    finally:
        guard.stop()
        for held in held_keys:
            try:
                if input_backend == "ydotool":
                    subprocess.run(["ydotool", "key", f"{held[1]}:0"], check=False, timeout=5, capture_output=True)
                elif controller is not None:
                    controller.release(held)
            except Exception:
                pass
        for name in list(pad_down):
            try:
                if input_backend == "ydotool":
                    subprocess.run(["ydotool", "key", f"{linux_keycode(name)}:0"], check=False,
                                   timeout=5, capture_output=True)
                elif controller is not None:
                    controller.release(key_object(name))
            except Exception:
                pass
        stop_code_overlay(overlay_proc)
        for target in (tracked_ps, launcher_ps):
            if target is None:
                continue
            try:
                for child in target.children(recursive=True):
                    try:
                        child.kill()
                    except (psutil.Error, OSError):
                        pass
            except (psutil.Error, OSError):
                pass
            if target is tracked_ps:
                try:
                    target.kill()
                except (psutil.Error, OSError):
                    pass
                try:
                    target.wait(timeout=15)
                except (psutil.Error, OSError):
                    pass
        if process.poll() is None:
            try:
                process.terminate()
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
        if entry.get("_stop"):
            entry["_stop"]()
        if pm is not None:
            try:
                pm.wait(timeout=15)
            except subprocess.TimeoutExpired:
                pm.kill()
                pm.wait(timeout=5)
        if pm_err is not None:
            pm_err.close()
        sampler.stop()
        if stdout_handle is not None:
            stdout_handle.close()
        if stderr_handle is not None:
            stderr_handle.close()
        if proton_handle is not None:
            proton_handle.close()
        if cmd_file is not None:
            cmd_file.unlink(missing_ok=True)
        if proton_log_path is not None:
            try:
                if (not stderr_path.is_file() or stderr_path.stat().st_size == 0) \
                        and proton_log_path.is_file() and proton_log_path.stat().st_size > 0:
                    shutil.copyfile(proton_log_path, stderr_path)
            except OSError:
                pass
            proton_log_path.unlink(missing_ok=True)

    (run_dir / f"{tag}.csv").write_text("\n".join(rows) + "\n", encoding="ascii", errors="replace")
    (run_dir / f"{tag}.vram.csv").write_text("\n".join(vrows) + "\n", encoding="ascii", errors="replace")
    (run_dir / f"{tag}.gpu.csv").write_text("\n".join(grows) + "\n", encoding="ascii", errors="replace")
    (run_dir / f"{tag}.mem.csv").write_text("\n".join(mrows) + "\n", encoding="ascii", errors="replace")

    no_frames = linux_run.write_frames(mangohud_dir, world_clock, min(duration, last_world), frame_csv) \
        if mangohud_dir else None
    summary = build_summary(tag, code, started, bool(world_start is not None), crashed, end, rows, vrows, mrows,
                            duration, last_world, ray_tracing, console, frame_csv, presentmon)
    if no_frames:
        summary["frame_time_source"] = f"none: {no_frames}"
    summary["package_changes"] = len(set(before) ^ set(snapshot(package_dir)))
    utils = [int(r.split(",")[1]) for r in grows[1:] if int(r.split(",")[1]) >= 0]
    if utils:
        summary["gpu_util_avg_pct"] = int(sum(utils) / len(utils))
        summary["gpu_util_peak_pct"] = max(utils)
    sources = [r.split(",")[4] for r in grows[1:]]
    summary["gpu_metric_source"] = max(set(sources), key=sources.count) if sources else None
    if guard.reason:
        summary["out_of_memory"] = guard.reason
        (run_dir / f"{tag}.OOM-KILL.txt").write_text(guard.report, encoding="ascii", errors="replace")
    if input_error:
        summary["input_error"] = input_error
    (run_dir / f"{tag}.json").write_text(json.dumps(summary, indent=4), encoding="ascii", errors="replace")
    return summary


def _ints(rows, column):
    values = []
    for row in rows:
        try:
            values.append(int(row.split(",")[column]))
        except (ValueError, IndexError):
            continue
    return values


def as_number(value):
    number = float(value)
    return int(number) if number.is_integer() else number


def build_summary(tag, code, started, reached_world, crashed, end, rows, vrows, mrows,
                  duration, last_world, ray_tracing, console, frame_csv, presentmon):
    scene_fps = []
    scene_draws = []
    for row in rows[1:]:
        parts = row.split(",")
        if len(parts) < 3:
            continue
        try:
            fps = float(parts[1])
            draws = float(parts[2])
        except ValueError:
            continue
        if fps >= 0 and draws >= 1000:
            scene_fps.append(fps)
            scene_draws.append(draws)

    summary = {
        "tag": tag,
        "run_code": code or None,
        "started": started.strftime("%Y-%m-%dT%H:%M:%S"),
        "reached_world": reached_world,
        "crashed": crashed,
        "end": end,
        "samples": len(scene_fps),
        "world_seconds": int(min(duration, math.ceil(last_world))) if reached_world else 0,
    }
    freezes = 0
    run = 0
    for fps in scene_fps:
        if fps < 1:
            run += 1
        else:
            if run >= 5:
                freezes += 1
            run = 0
    if run >= 5:
        freezes += 1
    summary["freezes"] = freezes
    if scene_fps:
        ordered = sorted(scene_fps)
        median = ordered[int(math.floor((len(ordered) - 1) / 2))]
        low_count = max(1, int(math.ceil(len(ordered) * 0.01)))
        drops = 0
        in_drop = False
        for fps in scene_fps:
            if fps < 0.5 * median:
                if not in_drop:
                    drops += 1
                    in_drop = True
            else:
                in_drop = False
        summary.update({
            "avg_fps": round(statistics.fmean(scene_fps), 1),
            "median_fps": as_number(median),
            "low1_fps": round(statistics.fmean(ordered[:low_count]), 1),
            "min_fps": as_number(ordered[0]),
            "max_fps": as_number(ordered[-1]),
            "drops": drops,
            "avg_draws": int(round(statistics.fmean(scene_draws))),
        })
    vram = [v for v in _ints(vrows, 1) if v >= 0]
    if vram:
        summary["vram_peak_mb"] = max(vram)
        totals = _ints([vrows[1]], 2) if len(vrows) > 1 else []
        if totals:
            summary["vram_total_mb"] = totals[0]
    mem_rows = []
    for row in mrows[1:]:
        parts = row.split(",")
        if len(parts) >= 5:
            try:
                mem_rows.append(tuple(int(x) for x in parts[1:5]))
            except ValueError:
                continue
    if mem_rows:
        ws = [r[0] for r in mem_rows]
        summary["ram_ws_peak_mb"] = max(ws)
        summary["ram_ws_avg_mb"] = int(round(statistics.fmean(ws)))
        summary["ram_private_peak_mb"] = max(r[1] for r in mem_rows)
        summary["system_commit_peak_mb"] = max(r[2] for r in mem_rows)
        summary["free_ram_min_mb"] = min(r[3] for r in mem_rows)
    if vram:
        summary["vram_avg_mb"] = int(round(statistics.fmean(vram)))
    summary["ray_tracing"] = ray_tracing
    summary["console"] = console or "as the launcher sets it"
    frames = frame_summary(frame_csv, presentmon)
    summary["frame_time_source"] = frames["source"]
    for key in ("total_frames", "median_ms", "p90_ms", "p95_ms", "p99_ms", "over50_ms",
                "over100_ms", "longest_ms", "frametime_avg_fps"):
        if key in frames:
            summary[key] = frames[key]
    return summary


# ---------------------------------------------------------------- suite

def suite_names(config):
    suite = config.get("suite", {})
    build = str(suite.get("build") or config.get("build") or "run")
    console = str(suite.get("console") or "")
    suffix = {"series-s": "ss", "series-x": "sx"}.get(console, "")
    return build, console, f"{build}-{suffix}" if suffix else build


def write_site(run_dir: Path, summaries: dict, config: dict | None = None):
    config = config or {}
    main = summaries.get("openworld") or {}
    off = summaries.get("openworld-rtoff")
    console = main.get("console") or ""
    site = {
        "consoleProfile": console or "the launcher's console profile",
        "frameTime": {
            "source": main.get("frame_time_source"),
            "totalFrames": main.get("total_frames"),
            "medianMs": main.get("median_ms"),
            "p90Ms": main.get("p90_ms"),
            "p95Ms": main.get("p95_ms"),
            "p99Ms": main.get("p99_ms"),
            "over50Ms": main.get("over50_ms"),
            "over100Ms": main.get("over100_ms"),
            "longestMs": main.get("longest_ms"),
        },
        "memory": {
            "peakVramMb": main.get("vram_peak_mb"),
            "avgVramMb": main.get("vram_avg_mb"),
            "budgetVramMb": main.get("vram_total_mb"),
            "peakRamMb": main.get("ram_ws_peak_mb"),
            "avgRamMb": main.get("ram_ws_avg_mb"),
            "privateRamMb": main.get("ram_private_peak_mb"),
            "commitPeakMb": main.get("system_commit_peak_mb"),
            "minFreeRamMb": main.get("free_ram_min_mb"),
        },
    }
    if off:
        rt_kind = config.get("ray_tracing_switch") or config.get("suite", {}).get("rt")
        mode = f"On: {main.get('ray_tracing')}; off: {off.get('ray_tracing')}"
        if rt_kind:
            mode += f" ({rt_kind})"
        site["rayTracing"] = {
            "mode": mode,
            "onFps": main.get("avg_fps"),
            "offFps": off.get("avg_fps"),
            "onMedianMs": main.get("median_ms"),
            "offMedianMs": off.get("median_ms"),
            "onP99Ms": main.get("p99_ms"),
            "offP99Ms": off.get("p99_ms"),
            "onVramMb": main.get("vram_peak_mb"),
            "offVramMb": off.get("vram_peak_mb"),
        }
    else:
        site["rayTracing"] = {"mode": main.get("ray_tracing"),
                              "note": "No ray tracing switch known for this build: on/off not compared."}
    vram = run_dir / "openworld.vram.csv"
    mem = run_dir / "openworld.mem.csv"
    if main and vram.is_file() and mem.is_file():
        budget = main.get("vram_total_mb")
        points = {}
        for row in csv.DictReader(io.StringIO(vram.read_text(encoding="ascii"))):
            try:
                if int(row["used_mb"]) >= 0:
                    points.setdefault(int(row["t"]), {})["vramGb"] = round(int(row["used_mb"]) / 1024, 2)
            except (ValueError, KeyError):
                continue
        for row in csv.DictReader(io.StringIO(mem.read_text(encoding="ascii"))):
            try:
                points.setdefault(int(row["t"]), {})["ramGb"] = round(int(row["game_ws_mb"]) / 1024, 2)
            except (ValueError, KeyError):
                continue
        site["memoryTimeline"] = {
            "subtitle": "Video memory and the game's RAM (working set) every 5 s of the open-world run.",
            "budgetGb": round(budget / 1024, 1) if budget and budget > 0 else None,
            "points": [{"label": f"{t // 60}:{t % 60:02d}", **points[t]} for t in sorted(points)],
        }
    (run_dir / "site.json").write_text(json.dumps(site, indent=4), encoding="ascii", errors="replace")


TEXT_FILES = {".json", ".csv", ".log", ".txt", ".xml", ".ini", ".md"}
# Names many PCs have by default: they say nothing about the person, and the distribution's name is needed.
COMMON_NAMES = {"localhost", "linux", "fedora", "ubuntu", "debian", "arch", "archlinux", "steamdeck", "deck", "bazzite"}
CRASH_FILES = (".dmp", ".mdmp", ".etl", ".etl.tmp", ".evtx")


def scrub_rules(folders: dict):
    """(pattern, token) for the PC's own folders, account and name, longest first (as scripts\\pack_run.ps1)."""
    known = {}
    for folder, token in folders.items():
        plain = str(folder or "").rstrip("\\/")
        if len(plain) < 4:
            continue
        for form in (plain, plain.replace("\\", "/"), plain.replace("/", "\\"),
                     plain.replace("/", "\\").replace("\\", "\\\\")):
            known.setdefault(form, token)
    rules = [(re.compile(re.escape(form), re.I), token) for form, token in
             sorted(known.items(), key=lambda item: -len(item[0]))]
    rules.append((re.compile(r"[A-Za-z]:(?:\\{1,4}|/{1,4})Users(?:\\{1,4}|/{1,4})(?!steamuser\b)[^\\/\s\"'<>|:,]+", re.I),
                  "<USERPROFILE>"))
    rules.append((re.compile(r"(?<![A-Za-z0-9_.-])((?:Z:)?(?:\\{1,4}|/)(?:var(?:\\{1,4}|/))?home(?:\\{1,4}|/))[^\\/\s\"'<>|:,]+"),
                  "<USERPROFILE>"))
    for word in (os.environ.get("USERNAME") or os.environ.get("USER"), platform.node()):
        if word and len(word) >= 3 and word.lower() not in COMMON_NAMES:
            rules.append((re.compile(r"(?<![A-Za-z0-9_.-])" + re.escape(word) + r"(?![A-Za-z0-9_.-])", re.I), "<REDACTED>"))
    return rules


def scrub(data: bytes, rules) -> bytes:
    encoding = "utf-16" if data[:2] in (b"\xff\xfe", b"\xfe\xff") else "utf-8-sig"
    text = data.decode(encoding, errors="replace")
    for pattern, token in rules:
        text = pattern.sub(token, text)
    return text.encode("utf-8")


def ends_of(data: bytes, cap: int) -> bytes:
    return data if len(data) <= 2 * cap else data[:cap] + b"\r\n[... middle of the log left out ...]\r\n" + data[-cap:]


def build_zip(run_dir: Path, zip_path: Path, extras: dict, game_logs: list, limit_mb: int = 20, folders: dict | None = None):
    rules = scrub_rules({Path.home(): "<USERPROFILE>", tempfile.gettempdir(): "<TEMP>", **(folders or {})})
    try:
        from PIL import Image
    except ImportError:
        Image = None
    # Left out: the save copies (data_*) and crash files, which can be huge and are no result.
    files = [p for p in run_dir.rglob("*") if p.is_file() and not p.name.lower().endswith(CRASH_FILES)
             and not any(part.startswith("data_") for part in p.relative_to(run_dir).parts)]
    # A pass with frames.csv has every frame time there already: MangoHud's own log goes in only without it.
    files = [p for p in files if not (p.parent.name.startswith("mangohud_")
                                      and (run_dir / f"{p.parent.name[9:]}.frames.csv").is_file())]
    steps = [(1600, 80, 4 * MIB), (1280, 75, 4 * MIB), (1024, 70, 4 * MIB), (800, 60, 4 * MIB), (640, 50, 4 * MIB),
             (480, 40, 4 * MIB), (480, 40, MIB // 4)]
    size = 0
    for max_width, quality, log_cap in steps:
        temp = Path(tempfile.mkdtemp(prefix="ufk-pack-"))
        try:
            for file in files:
                rel = file.relative_to(run_dir)
                if file.suffix.lower() == ".png" and Image is not None:
                    with Image.open(file) as image:
                        width = min(image.width, max_width * (2 if file.name.startswith("sheet_") else 1))
                        height = int(image.height * width / image.width)
                        converted = image.convert("RGB").resize((width, height))
                        target = temp / rel.with_suffix(".jpg")
                        target.parent.mkdir(parents=True, exist_ok=True)
                        converted.save(target, format="JPEG", quality=quality, optimize=True)
                else:
                    target = temp / rel
                    target.parent.mkdir(parents=True, exist_ok=True)
                    if file.suffix.lower() in TEXT_FILES:
                        target.write_bytes(scrub(file.read_bytes(), rules))
                    else:
                        shutil.copy2(file, target)
            for name, source in extras.items():
                if source and Path(source).is_file():
                    (temp / name).write_bytes(scrub(Path(source).read_bytes(), rules))
            if game_logs:
                logs = temp / "game-logs"
                logs.mkdir(exist_ok=True)
                for source in game_logs:
                    try:
                        body = scrub(Path(source).read_bytes(), rules)
                        (logs / f"{Path(source).parent.name}_{Path(source).name}").write_bytes(ends_of(body, log_cap))
                    except OSError:
                        continue
            zip_path.parent.mkdir(parents=True, exist_ok=True)
            zip_path.unlink(missing_ok=True)
            with zipfile.ZipFile(zip_path, "w", zipfile.ZIP_DEFLATED) as archive:
                for path in sorted(temp.rglob("*")):
                    if path.is_file():
                        archive.write(path, path.relative_to(temp))
            size = zip_path.stat().st_size
            if size <= limit_mb * MIB:
                break
        finally:
            shutil.rmtree(temp, ignore_errors=True)
    if size > limit_mb * MIB:
        zip_path.unlink(missing_ok=True)
        raise RuntimeError(f"{zip_path.name} is still {size / MIB:.1f} MB (limit {limit_mb} MB), so it was removed. "
                           f"The results are in {run_dir}.")
    return size


def _execute_suite(config: dict, root: Path, results_root: Path, zips_root: Path, name: str,
                   code: str, entries: list, started, console: str = "", game_log_dirs=None, fair_run=None,
                   launch=None, builds_dir: str = "", build: str = ""):
    run_dir = results_root / name
    run_dir.mkdir(parents=True, exist_ok=True)
    # The results folder is used again for the same build: an old "ran out of memory" must not stand in for this run.
    for stale in (run_dir / "OUT-OF-MEMORY.json", *run_dir.glob("*.OOM-KILL.txt")):
        remove_path_retry(stale)
    code = (code or "").strip().upper()
    log_path = results_root / f"{name}.log"
    started_utc = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    with_stop = lambda e: {**e, "_stop": launch.stop} if launch else e
    if fair_run is not None:
        log_lines = [f"{started.strftime('%H:%M:%S')} START {name} (fair test: {console} console settings at 60 fps, "
                     f"shortcuts off; settings names {', '.join(fair_run.prefixes)}; ray tracing switch "
                     f"{fair_run.rt_kind})"]

        def fair_log(line):
            log_lines.append(line)
            print(f"[{name}] {line}")
        fair_run.log = fair_log
        fair_run.run_pass = lambda e: run_pass(with_stop(e), root, run_dir, config, code)
        print(f"[{name}] {log_lines[0]}")
    else:
        log_lines = [f"{started.strftime('%H:%M:%S')} START {name} (console {console or 'from the launcher'})"]
    if not entries:
        raise SystemExit("no enabled runs in config")
    summaries = {}
    warmup_tags = list(config.get("suite", {}).get("warmup_tags", ["prologue-warm", "openworld-warm"]))
    early_stop = bool(config.get("early_stop", True)) and not bool(config.get("mandatory")) \
        and not any(entry.get("mandatory") for entry in entries)
    for entry in entries:
        if fair_run is not None and fair_run.oom:
            fair_run.log(f"{entry.get('tag')} skipped: this console already ran out of memory")
            continue
        if entry.get("preload_before") and entry.get("preload_script"):
            stamp = dt.datetime.now().strftime("%H:%M:%S")
            log_lines.append(f"{stamp} preload")
            for line in run_preload_script(root, entry["preload_script"], code):
                log_lines.append(line)
                print(line)
        elif entry.get("preload_before") and launch is not None:
            for line in launch.prepare(console or "series-s", root / "gamelogs" / launch.name):
                log_lines.append(line)
                print(line)
        summary = fair_run.run(entry) if fair_run is not None else run_pass(with_stop(entry), root, run_dir, config, code)
        summaries[entry.get("tag") or summary["tag"]] = summary
        log_lines.append(f"{summary['tag']} : pid")
        log_lines.append(json.dumps(summary, indent=4))
        if early_stop and all(tag in summaries for tag in warmup_tags):
            warmups = [summaries[tag] for tag in warmup_tags]
            no_world = not any(item["reached_world"] for item in warmups)
            slow = not any(item["reached_world"] and (item.get("avg_fps") or 0) >= 1 for item in warmups)
            if no_world or slow:
                line = f"SKIPPED after warm-ups (no world: {str(no_world).lower()}, under 1 fps: {str(slow).lower()})"
                log_lines.append(line)
                print(f"[{name}] {line}")
                break
    if fair_run is not None:
        fair_run.finish(run_dir)
    if "openworld" in summaries or "openworld-rtoff" in summaries:
        write_site(run_dir, summaries, config)
        if fair_run is not None:
            fair_mode.mark_site(run_dir, console, fair_run.rt_kind)
    if fair_run is not None:
        fair_mode.write_gate_audit(run_dir, name, console, fair_run.restored, started_utc, platform_name())
    for tag in ("prologue", "openworld"):
        contact_sheet(run_dir / f"shots_{tag}", run_dir / f"sheet_{tag}.png")
    game_logs = []
    cutoff = (started + dt.timedelta(seconds=20)).timestamp()
    seen = set()
    for directory in (game_log_dirs if game_log_dirs is not None else config.get("game_log_dirs", [])):
        folder = (root / directory).resolve() if not Path(directory).is_absolute() else Path(directory)
        if folder.is_dir():
            for pattern in ("*.log", "*.txt"):
                for path in folder.rglob(pattern):
                    try:
                        if path in seen or path.stat().st_mtime < cutoff:
                            continue
                        if run_dir == path.parent or run_dir in path.parents:
                            continue
                        if path.name.startswith("data_") or "data_" in str(path.parent):
                            continue
                    except OSError:
                        continue
                    seen.add(path)
                    game_logs.append(path)
    log_path.write_text("\n".join(log_lines) + "\n", encoding="utf-8", errors="replace")
    zip_path = zips_root / f"{name}.zip"
    extras = {"pc-info.json": results_root / "pc-info.json", "run-info.json": results_root / "run-info.json",
              "queue-run.log": log_path}
    if builds_dir and build:
        extras["build-info.json"] = Path(builds_dir) / "build-info" / f"{build}.json"
    size = build_zip(run_dir, zip_path, extras, game_logs, int(config.get("zip_limit_mb", 20)),
                     {root: "<KIT>", builds_dir: "<BUILDS>"})
    print(f"[{name}] complete; results: {run_dir}")
    print(f"[{name}] archive: {zip_path} ({size / MIB:.1f} MB)")
    if platform_key() == "linux":
        print(f"FAIRBENCH_ZIP={zip_path}", flush=True)
    return {"summaries": summaries, "zip": zip_path, "size": size, "run_dir": run_dir, "log": log_path}


def platform_name() -> str:
    return {"windows": "windows", "linux": linux_run.PLATFORM}.get(platform_key(), platform_key())


def _write_suite_info(config: dict, root: Path, results_root: Path, code: str, started, kit=None, kit_date=None):
    presentmon = resolve_presentmon(config, root)
    run_info = {"code": code or "", "kit": str(kit or config.get("kit", "universal-1.0")),
                "started": started.strftime("%Y-%m-%dT%H:%M:%S"), "utcOffsetMin": utc_offset_min(),
                "platform": platform_name()}
    results_root.mkdir(parents=True, exist_ok=True)
    (results_root / "run-info.json").write_text(json.dumps(run_info, indent=4), encoding="ascii")
    (results_root / "pc-info.json").write_text(
        json.dumps(pc_info(presentmon, kit_date or config.get("kitDate")), indent=4), encoding="ascii")


def run_suite(config: dict, config_path: Path, code: str, only: str | None) -> int:
    root = config_path.parent
    results_root = _resolve_from(root, config.get("results_dir", "results"))
    zips_root = _resolve_from(root, config.get("zips_dir", "zips"))
    _build, console, name = suite_names(config)
    code = (code or "").strip().upper()
    started = dt.datetime.now()
    entries = [e for e in config.get("runs", []) if e.get("enabled", True)
               and (not only or e.get("tag", e.get("id")) == only)]
    if only and not entries:
        raise SystemExit(f"no enabled run found with tag {only!r}")
    if not entries:
        raise SystemExit("no enabled runs in config")
    fair_run = None
    if config.get("fair_test") and console in ("series-s", "series-x"):
        # The fair test for a build started by its own command (Linux too): the kit's fair\ folder, the build's
        # settings prefixes from suite.prefixes or from Setup's build-info, every pass with a save copy.
        kit_root = _resolve_from(root, config.get("fair_kit_root", ".."))
        info = fair_mode.build_info(fair_mode.default_builds_dir(
            kit_root, parse_kit_config(kit_root).get("builds_dir") or ""), _build)
        if config.get("suite", {}).get("prefixes"):
            info = {**info, "prefixes": list(config["suite"]["prefixes"])}
        prefixes, note = fair_mode.build_prefixes(info)
        if note:
            print(note)
        rt_kind = str(config.get("ray_tracing_switch") or "none")
        entries = [dict(e) for e in entries]
        for e in entries:
            tag = str(e.get("tag") or e["id"])
            e["tag"] = tag
            e["fair_low"] = tag.endswith("-rtoff")
            e.setdefault("fair_rt_env", [])
            e["fair_kit_root"] = str(kit_root)
            e["_run_dir"] = str(results_root / name)
            if not e.get("save_target"):
                print(f"NOTE: {tag} has no save_target: the console settings file can't be written for it")
        log_dir = _resolve_from(root, config.get("fair_game_log_dir", str(kit_root / "gamelogs" / _build)))
        fair_run = fair_mode.FairRun(kit_root, console, prefixes, rt_kind, log_dir, run_pass=None, log=print)
        config = {**config, "kit": config.get("kit") or "2026-12-24-activity-kit-universal"}
    _write_suite_info(config, root, results_root, code, started)
    if fair_run is not None:
        info_path = results_root / "run-info.json"
        run_info = json.loads(info_path.read_text(encoding="ascii"))
        run_info["standard"] = fair_mode.FAIR_STANDARD
        info_path.write_text(json.dumps(run_info, indent=4), encoding="ascii")
    _execute_suite(config, root, results_root, zips_root, name, code, entries, started, console, fair_run=fair_run)
    return 0


def linux_queue(config: dict, kit_root: Path, queue_entries: list, check_only: bool):
    """Queue mode on Linux: the builds Setup made on Windows, each with a Launch. Returns (builds folder, launches)."""
    options = linux_run.settings(config)
    builds_dir = linux_run.builds_folder(config, kit_root)
    game_exe = linux_run.expand(options["game_exe"]) if options.get("game_exe") else None
    found = []
    for item in queue_entries:
        info = fair_mode.build_info(str(builds_dir), item["name"])
        try:
            path = linux_run.build_paths(info, item["name"], builds_dir)[1] if info else \
                f"{builds_dir}/build-info/{item['name']}.json"
        except SystemExit as exc:
            path = str(exc)
        found.append((item["name"], path))
    rows = linux_run.check(config, found, game_exe, select_input_backend("auto"))
    ready = linux_run.print_check(rows, kit_root / "results" / "linux-check.json")
    if check_only or not ready:
        raise SystemExit(0 if ready else 1)
    proton = linux_run.pick_proton(config)
    launches = {item["name"]: linux_run.Launch(config, kit_root, item["name"],
                                               fair_mode.build_info(str(builds_dir), item["name"]), builds_dir, game_exe, proton)
                for item in queue_entries}
    # As the kit's launchers do: no setting of the build may come from the tester's own environment.
    own = tuple({f"{launch.prefix}_" for launch in launches.values()})
    for key in [key for key in os.environ if own and key.startswith(own)]:
        del os.environ[key]
    return str(builds_dir), launches


def queue_game_log_dirs(config: dict, kit_root: Path):
    dirs = [str(kit_root / "gamelogs")]
    local = os.environ.get("LOCALAPPDATA")
    if local:
        dirs += [str(Path(local) / "victory" / "logs")]
    builds_dir = parse_kit_config(kit_root).get("builds_dir") or ""
    if builds_dir:
        root = Path(builds_dir)
        if root.is_dir():
            dirs += [str(child / "runs") for child in sorted(root.iterdir()) if child.is_dir()]
    return dirs


def run_queue(config: dict, config_path: Path, code: str, only: str | None,
              queue_arg: str | None = None, force: bool = False, check: bool = False) -> int:
    on_linux = platform_key() == "linux"
    if platform_key() not in ("windows", "linux"):
        raise SystemExit("queue mode runs on Windows, and on Linux through Proton")
    if check and not on_linux:
        raise SystemExit("--check is for Linux; on Windows run Setup")
    config_root = config_path.parent
    if queue_arg and queue_arg != "auto":
        queue_path = Path(queue_arg).resolve()
    elif config.get("queue_file"):
        queue_path = _resolve_from(config_root, config["queue_file"])
    else:
        queue_path = next((p for p in (config_root / "queue.txt", config_root.parent / "queue.txt")
                           if p.is_file()), config_root.parent / "queue.txt")
    kit_root = queue_path.resolve().parent
    results_root = _resolve_from(kit_root, config.get("results_dir", "results"))
    zips_root = _resolve_from(kit_root, config.get("zips_dir", "zips"))
    for folder in (results_root, zips_root, kit_root / "gamelogs"):
        folder.mkdir(parents=True, exist_ok=True)
    code = (code or "").strip().upper()
    if code in ("AV-XXXX-XXXX", "AV-7K3Q-9M2P"):
        print("That is the example code, not yours: use the code the actiVIty team gave you.")
        return 2
    if code and not re.match(r"^AV-[A-Z0-9]{4}-[A-Z0-9]{4}$", code):
        print("The code should look like AV-7K3Q-9M2P: check it and start again.")
        return 2
    if not code:
        print("NOTE: no run code (--code AV-XXXX-XXXX): these results will not be accepted for the site.")
    os.environ["BENCH_RUN_CODE"] = code
    if on_linux:
        config, only = linux_run.apply_env_overrides(config, only)
    if on_linux and not queue_path.is_file() and not (queue_arg and queue_arg != "auto") and not config.get("queue_file"):
        queue_entries = []
    else:
        queue_entries = parse_queue_file(queue_path)
    fair = bool(config.get("fair_test", True))
    launches, tuning = {}, {}
    if on_linux:
        tuning = linux_run.clean_environment(config)
        if not queue_entries:
            queue_entries = linux_run.builds_as_queue(config, kit_root)
    if only and not any(item["name"] == only for item in queue_entries):
        raise SystemExit(f"no queue entry named {only!r}")
    if on_linux:
        queue_entries = [item for item in queue_entries if not only or item["name"] == only]
        linux_builds, launches = linux_queue(config, kit_root, queue_entries, check)
    _write_suite_info(config, kit_root, results_root, code, dt.datetime.now(),
                      kit=config.get("kit") or ("2026-12-24-activity-kit-universal" if fair else "2026-12-09c"),
                      kit_date=config.get("kitDate") or "2026-12-24")
    if fair:
        info_path = results_root / "run-info.json"
        run_info = json.loads(info_path.read_text(encoding="ascii"))
        run_info["standard"] = fair_mode.FAIR_STANDARD
        info_path.write_text(json.dumps(run_info, indent=4), encoding="ascii")
    builds_dir = linux_builds if on_linux else \
        fair_mode.default_builds_dir(kit_root, parse_kit_config(kit_root).get("builds_dir") or "")
    if on_linux:
        # Which translation ran, and what of the tester's own tuning was turned off, belongs to the result.
        info_path = results_root / "run-info.json"
        run_info = json.loads(info_path.read_text(encoding="ascii"))
        any_launch = next(iter(launches.values()), None)
        run_info["linux"] = {**(linux_run.proton_versions(any_launch.proton) if any_launch else {}),
                             "session": "wayland" if linux_run.is_wayland() else "x11",
                             "environment": linux_run.settings(config).get("environment") or {},
                             "removedVariables": sorted(tuning)}
        info_path.write_text(json.dumps(run_info, indent=4), encoding="ascii")
    game_log_dirs = queue_game_log_dirs(config, kit_root)
    done_path = results_root / "done.txt"
    done = set()
    if done_path.is_file() and not force and bool(config.get("queue_resume", True)):
        done = {line.strip() for line in done_path.read_text(encoding="utf-8", errors="replace").splitlines()
                if line.strip()}
    print(f"{dt.datetime.now().strftime('%H:%M:%S')} bench starts")
    ran_any = False
    stop_requested = False
    for queue_entry in queue_entries:
        if only and queue_entry["name"] != only:
            continue
        for console, suffix in (("series-s", "ss"), ("series-x", "sx")):
            name = f"{queue_entry['name']}-{suffix}"
            if (kit_root / "STOP").is_file() or (config_root / "STOP").is_file():
                print("STOP file: bench ends")
                stop_requested = True
                break
            if name in done:
                print(f"[{name}] already done; skipping (use --force to rerun)")
                continue
            if on_linux and console not in (linux_run.settings(config).get("consoles") or ["series-s", "series-x"]):
                continue
            launch = launches.get(queue_entry["name"])
            entries = build_queue_entries(config, kit_root, queue_entry, console, name, results_root, fair=fair,
                                          launch=launch)
            fair_run = None
            if fair:
                build = queue_entry["name"]
                info = fair_mode.build_info(builds_dir, build)
                prefixes, note = fair_mode.build_prefixes(info)
                if note:
                    print(note)
                launcher = info.get("launcher")
                log_dir = kit_root / "gamelogs" / (launcher if launcher and launcher != "auto" else build)
                fair_run = fair_mode.FairRun(kit_root, console, prefixes, queue_entry["rt"], log_dir,
                                             run_pass=None, log=print)
            started = dt.datetime.now()
            try:
                _execute_suite(config, kit_root, results_root, zips_root, name, code, entries,
                               started, console, game_log_dirs=game_log_dirs, fair_run=fair_run, launch=launch,
                               builds_dir=builds_dir, build=queue_entry["name"])
            except Exception as exc:
                print(f"[{name}] failed: {exc}")
                try:
                    with (results_root / f"{name}.log").open("a", encoding="utf-8", errors="replace") as handle:
                        handle.write(f"{dt.datetime.now().strftime('%H:%M:%S')} ERROR {exc}\n")
                except OSError:
                    pass
                continue
            ran_any = True
            with done_path.open("a", encoding="utf-8") as handle:
                handle.write(name + "\n")
            done.add(name)
        if stop_requested:
            break
    if not ran_any and not done and not only:
        print("QUEUE EMPTY")
    print(f"{dt.datetime.now().strftime('%H:%M:%S')} bench finished. Send the zips in {zips_root} "
          "(README.md, 'Step 4').")
    return 0
