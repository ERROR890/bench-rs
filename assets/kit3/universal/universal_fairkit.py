#!/usr/bin/env python3
"""UniversalFAIRkit runner with a stable, vendor-neutral result schema."""
from __future__ import annotations

import argparse
import csv
import datetime as dt
import io
import math
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import threading
import time
import zipfile
from pathlib import Path

try:
    import psutil
except ImportError:
    print("Install dependencies with: python -m pip install -r requirements.txt", file=sys.stderr)
    raise SystemExit(2)

try:
    from pynput import keyboard
except Exception:
    keyboard = None
try:
    import mss
    import mss.tools
except Exception:
    mss = None
try:
    from PIL import Image
except ImportError:
    Image = None


def command_output(args: list[str], timeout: float = 4) -> str | None:
    try:
        p = subprocess.run(args, capture_output=True, text=True, timeout=timeout, check=False)
        return p.stdout if p.returncode == 0 else None
    except (OSError, subprocess.TimeoutExpired):
        return None


def gpu_inventory() -> list[dict]:
    if sys.platform == "win32":
        script = "Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,PNPDeviceID | ConvertTo-Json -Compress"
        out = command_output(["powershell", "-NoProfile", "-NonInteractive", "-Command", script])
        if out:
            try:
                rows = json.loads(out)
                if isinstance(rows, dict):
                    rows = [rows]
                devices = []
                for x in rows:
                    pnp = x.get("PNPDeviceID") or ""
                    vendor_id = re.search(r"VEN_([0-9A-F]{4})", pnp, re.I)
                    device_id = re.search(r"DEV_([0-9A-F]{4})", pnp, re.I)
                    devices.append({"vendor": vendor_from_id(vendor_id.group(1) if vendor_id else None),
                                    "model": x.get("Name"), "vendor_id": vendor_id.group(1).lower() if vendor_id else None,
                                    "device_id": device_id.group(1).lower() if device_id else None,
                                    "driver_version": x.get("DriverVersion")})
                return devices
            except (ValueError, AttributeError):
                pass
    elif sys.platform.startswith("linux"):
        devices = []
        for dev in sorted(Path("/sys/bus/pci/devices").glob("*")):
            try:
                vendor = (dev / "vendor").read_text().strip().lower()
                if vendor not in {"0x1002", "0x10de", "0x8086"}:
                    continue
                device = (dev / "device").read_text().strip()
                version_file = dev / "driver" / "module" / "version"
                version = version_file.read_text().strip() if version_file.is_file() else None
                devices.append({"vendor": vendor_from_id(vendor), "model": None,
                                "vendor_id": vendor.removeprefix("0x"),
                                "device_id": device.removeprefix("0x"),
                                "driver_version": version})
            except OSError:
                continue
        if devices:
            return devices
    return []


def vendor_from_id(value: str | None) -> str | None:
    if value is None:
        return None
    return {"10de": "nvidia", "1002": "amd", "8086": "intel"}.get(value.lower().removeprefix("0x"), "unknown")


def parse_numeric(value):
    if isinstance(value, (bool, dict, list)) or value is None:
        return None
    try:
        return float(value)
    except (ValueError, TypeError):
        return None


def recursive_metric(node, aliases: set[str]):
    if isinstance(node, dict):
        for key, value in node.items():
            normalized = re.sub(r"[^a-z0-9]", "", str(key).lower())
            if normalized in aliases:
                number = parse_numeric(value)
                if number is not None:
                    return number
        for value in node.values():
            found = recursive_metric(value, aliases)
            if found is not None:
                return found
    elif isinstance(node, list):
        for value in node:
            found = recursive_metric(value, aliases)
            if found is not None:
                return found
    return None


def recursive_text(node, aliases: set[str]):
    if isinstance(node, dict):
        for key, value in node.items():
            normalized = re.sub(r"[^a-z0-9]", "", str(key).lower())
            if normalized in aliases and isinstance(value, str):
                return value
        for value in node.values():
            found = recursive_text(value, aliases)
            if found is not None:
                return found
    elif isinstance(node, list):
        for value in node:
            found = recursive_text(value, aliases)
            if found is not None:
                return found
    return None


def recursive_section(node, aliases: set[str]):
    if isinstance(node, dict):
        for key, value in node.items():
            normalized = re.sub(r"[^a-z0-9]", "", str(key).lower())
            if normalized in aliases:
                return value
        for value in node.values():
            found = recursive_section(value, aliases)
            if found is not None:
                return found
    elif isinstance(node, list):
        for value in node:
            found = recursive_section(value, aliases)
            if found is not None:
                return found
    return None


def canonical_gpu_row(vendor: str, model: str | None, utilization=None, used_mib=None,
                      total_mib=None, source: str | None = None) -> dict:
    def pct(value):
        value = parse_numeric(value)
        return round(value, 2) if value is not None and 0 <= value <= 100 else None
    def mib(value):
        value = parse_numeric(value)
        return round(value, 2) if value is not None and value >= 0 else None
    return {"gpu_vendor": vendor, "gpu_model": model, "gpu_util_percent": pct(utilization),
            "vram_used_mib": mib(used_mib), "vram_total_mib": mib(total_mib),
            "gpu_metric_source": source}


def gpu_sample(preferred_vendor: str = "auto", gpu_index: int = 0) -> dict:
    """Return the selected vendor's metrics in one canonical schema; unavailable values are null."""
    preference = preferred_vendor.lower()
    providers = [preference] if preference in {"nvidia", "amd"} else ["nvidia", "amd"]
    for selected in providers:
        if selected == "nvidia":
            out = command_output(["nvidia-smi", "--query-gpu=name,utilization.gpu,memory.used,memory.total",
                                  "--format=csv,noheader,nounits"], timeout=2)
            if out:
                lines = out.splitlines()
                fields = [part.strip() for part in lines[gpu_index].split(",")] if len(lines) > gpu_index else []
                if len(fields) >= 4:
                    return canonical_gpu_row("nvidia", fields[0], fields[1], fields[2], fields[3], "nvidia-smi")
        else:
            out = command_output(["amd-smi", "metric", "--gpu", str(gpu_index), "--usage", "--mem-usage", "--json"], timeout=4)
            if out:
                try:
                    data = json.loads(out)
                    utilization = recursive_metric(data, {"gfxactivity", "gpuutil", "gpuutilization", "gpuusage", "gfxutilization"})
                    used = recursive_metric(data, {"vramused", "vramusage", "memoryused", "memused", "usedvram"})
                    total = recursive_metric(data, {"vramtotal", "vramtotalsize", "memorytotal", "memtotal", "totalvram"})
                    vram_section = recursive_section(data, {"vram", "vramusage", "videomemory"})
                    if vram_section is not None:
                        used = used if used is not None else recursive_metric(vram_section, {"used", "usedbytes", "usage"})
                        total = total if total is not None else recursive_metric(vram_section, {"total", "totalbytes", "size", "capacity"})
                    model = recursive_text(data, {"marketname", "gpumodel", "productname"})
                    # AMD SMI reports memory sizes in bytes; the common output unit is MiB.
                    used_mib = used / 1048576 if used is not None else None
                    total_mib = total / 1048576 if total is not None else None
                    return canonical_gpu_row("amd", model, utilization, used_mib, total_mib, "amd-smi")
                except (ValueError, TypeError):
                    pass
            if sys.platform.startswith("linux"):
                cards = sorted(Path("/sys/class/drm").glob("card[0-9]*/device"))
                amd_cards = []
                for card in cards:
                    try:
                        if vendor_from_id((card / "vendor").read_text().strip()) == "amd":
                            amd_cards.append(card)
                    except OSError:
                        continue
                for card in amd_cards[gpu_index:gpu_index + 1]:
                    try:
                        busy = (card / "gpu_busy_percent").read_text().strip()
                        used = int((card / "mem_info_vram_used").read_text().strip()) / 1048576
                        total = int((card / "mem_info_vram_total").read_text().strip()) / 1048576
                        return canonical_gpu_row("amd", None, busy, used, total, "linux-sysfs-amdgpu")
                    except (OSError, ValueError):
                        continue
    fallback_vendor = preference if preference in {"nvidia", "amd"} else "unknown"
    return canonical_gpu_row(fallback_vendor, None, source=None)


class GpuSampler:
    """Poll GPU tools off the benchmark sampling loop so vendor tools can't skew CPU/RAM cadence."""
    def __init__(self, vendor: str, gpu_index: int, interval: float):
        self.vendor = vendor
        self.gpu_index = gpu_index
        self.interval = interval
        self.lock = threading.Lock()
        self.stop_event = threading.Event()
        self.latest = canonical_gpu_row(vendor if vendor in {"nvidia", "amd"} else "unknown", None)
        self.sampled_at = None
        self.thread = threading.Thread(target=self._run, name="UniversalFAIRkit-GPU", daemon=True)

    def start(self):
        self.thread.start()

    def _run(self):
        while not self.stop_event.is_set():
            started = time.monotonic()
            row = gpu_sample(self.vendor, self.gpu_index)
            with self.lock:
                self.latest = row
                self.sampled_at = time.monotonic()
            delay = max(0, self.interval - (time.monotonic() - started))
            self.stop_event.wait(delay)

    def snapshot(self):
        now = time.monotonic()
        with self.lock:
            row = dict(self.latest)
            sampled_at = self.sampled_at
        return row, (round(now - sampled_at, 3) if sampled_at is not None else None)

    def stop(self):
        self.stop_event.set()
        self.thread.join(timeout=5)


def summarize_frames(path: Path) -> dict:
    if not path.is_file():
        return {"source": None, "frames": 0, "avg_fps": None, "median_ms": None,
                "p95_ms": None, "p99_ms": None, "note": "capture CSV not found"}
    times = []
    try:
        lines = path.read_text(encoding="utf-8-sig").splitlines()
        candidates = {"frame_time_ms", "MsBetweenPresents", "msBetweenPresents", "FrameTime", "frametime"}
        header_at = None
        column = None
        for index, line in enumerate(lines):
            fields = next(csv.reader([line]))
            match = next((name for name in candidates if name in fields), None)
            if match:
                header_at, column = index, match
                break
        if header_at is None:
            raise ValueError("CSV requires frame_time_ms (also accepts PresentMon/MangoHud frame-time columns)")
        reader = csv.DictReader(io.StringIO("\n".join(lines[header_at:])))
        for row in reader:
            try:
                value = float(row[column])
                if value > 0:
                    times.append(value)
            except (TypeError, ValueError):
                continue
    except (OSError, ValueError) as e:
        return {"source": str(path), "frames": 0, "avg_fps": None, "median_ms": None,
                "p95_ms": None, "p99_ms": None, "note": str(e)}
    if not times:
        return {"source": str(path), "frames": 0, "avg_fps": None, "median_ms": None,
                "p95_ms": None, "p99_ms": None, "note": "no valid frame times"}
    ordered = sorted(times)
    percentile = lambda p: ordered[min(len(ordered) - 1, max(0, math.ceil(len(ordered) * p) - 1))]
    return {"source": str(path), "column": column, "frames": len(times), "avg_fps": round(1000 / statistics.fmean(times), 2),
            "median_ms": round(statistics.median(times), 3), "p95_ms": round(percentile(.95), 3),
            "p99_ms": round(percentile(.99), 3), "note": None}


def key_object(name: str):
    key_name = name.lower()
    if keyboard is None:
        raise RuntimeError("pynput is unavailable; install requirements and check the desktop session")
    special = {"enter": "enter", "return": "enter", "space": "space", "esc": "esc",
               "escape": "esc", "tab": "tab", "left": "left", "right": "right",
               "up": "up", "down": "down", "shift": "shift", "ctrl": "ctrl", "alt": "alt"}
    attr = special.get(key_name)
    if attr:
        return getattr(keyboard.Key, attr)
    if len(name) == 1:
        return name
    raise ValueError(f"unsupported input key: {name}")


def linux_keycode(name: str) -> int:
    keys = {"esc": 1, "escape": 1, "1": 2, "2": 3, "3": 4, "4": 5, "5": 6,
            "6": 7, "7": 8, "8": 9, "9": 10, "0": 11, "tab": 15,
            "q": 16, "w": 17, "e": 18, "r": 19, "t": 20, "y": 21, "u": 22,
            "i": 23, "o": 24, "p": 25, "enter": 28, "return": 28, "ctrl": 29,
            "a": 30, "s": 31, "d": 32, "f": 33, "g": 34, "h": 35, "j": 36,
            "k": 37, "l": 38, "shift": 42, "z": 44, "x": 45, "c": 46,
            "v": 47, "b": 48, "n": 49, "m": 50, "alt": 56, "space": 57,
            "right": 106, "left": 105, "down": 108, "up": 103}
    if name.lower() not in keys:
        raise ValueError(f"ydotool key not supported by UniversalFAIRkit mapping: {name}")
    return keys[name.lower()]


def select_input_backend(requested: str) -> str:
    if requested != "auto":
        if requested not in {"pynput", "ydotool", "none"}:
            raise ValueError("input_backend must be auto, pynput, ydotool, or none")
        return requested
    if sys.platform.startswith("linux") and (os.environ.get("WAYLAND_DISPLAY") or os.environ.get("XDG_SESSION_TYPE") == "wayland"):
        return "ydotool" if shutil.which("ydotool") else "none"
    return "pynput"


TAP_HOLD_SECONDS = 0.15  # matches the 150 ms key-down/key-up gap in scripts/bench.ps1


def tap_hold_seconds(event: dict) -> float:
    """Hold time for a tap: event["hold_seconds"] if given, else TAP_HOLD_SECONDS (clamped to 0..2 s)."""
    return min(2.0, max(0.0, float(event.get("hold_seconds", TAP_HOLD_SECONDS))))


def send_input_event(backend: str, controller, event: dict):
    key_name = str(event["key"])
    action = str(event.get("action", "tap")).lower()
    if action not in {"tap", "down", "up"}:
        raise ValueError(f"unsupported input action: {action}")
    if backend == "ydotool":
        code = linux_keycode(key_name)
        states = [f"{code}:1", f"{code}:0"] if action == "tap" else [f"{code}:{1 if action == 'down' else 0}"]
        command = ["ydotool", "key"]
        if action == "tap":
            # ydotool waits --key-delay ms between key events (default 12); use it as the hold time.
            hold = tap_hold_seconds(event)
            command += ["-d", str(int(round(hold * 1000)))]
        subprocess.run([*command, *states], check=True, timeout=5, capture_output=True)
        return ("ydotool", code), action
    key = key_object(key_name)
    if action in {"tap", "down"}:
        controller.press(key)
    if action == "tap":
        # A press+release with no gap is often missed by polled input (GetAsyncKeyState, per-frame loops).
        time.sleep(tap_hold_seconds(event))
    if action in {"tap", "up"}:
        controller.release(key)
    return key, action


def take_screenshot(path: Path) -> bool:
    if sys.platform.startswith("linux") and \
            (os.environ.get("WAYLAND_DISPLAY") or os.environ.get("XDG_SESSION_TYPE") == "wayland") and \
            shutil.which("grim"):
        try:
            subprocess.run(["grim", str(path)], check=True, timeout=10, capture_output=True)
            return True
        except (OSError, subprocess.SubprocessError):
            pass
    if mss is None:
        return False
    try:
        with mss.mss() as capture:
            display = capture.monitors[1]
            shot = capture.grab(display)
            mss.tools.to_png(shot.rgb, shot.size, output=str(path))
        return True
    except Exception as exc:
        print(f"screenshot skipped: {exc}", file=sys.stderr)
        return False


def run_one(entry: dict, root: Path, results_root: Path, interval: float, code: str) -> None:
    run_id = str(entry["id"])
    gpu_vendor = str(entry.get("gpu_vendor", "auto")).lower()
    if gpu_vendor not in {"auto", "nvidia", "amd"}:
        raise ValueError(f"{run_id}: gpu_vendor must be auto, nvidia, or amd")
    gpu_index = int(entry.get("gpu_index", 0))
    if gpu_index < 0:
        raise ValueError(f"{run_id}: gpu_index must be zero or greater")
    output = results_root / run_id
    output.mkdir(parents=True, exist_ok=True)
    schema_file = Path(__file__).with_name("collection.schema.json")
    if schema_file.is_file():
        shutil.copy2(schema_file, output / schema_file.name)
    cwd = (root / entry.get("cwd", ".")).resolve()
    save_source = entry.get("save_source")
    save_target = entry.get("save_target")
    if save_source and save_target:
        src = (root / save_source).resolve()
        dst = (root / save_target).resolve()
        if not src.exists():
            raise FileNotFoundError(f"{run_id}: save_source does not exist: {src}")
        if dst.exists():
            shutil.rmtree(dst) if dst.is_dir() else dst.unlink()
        if src.is_dir():
            shutil.copytree(src, dst)
        else:
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
    platform_key = {"win32": "windows"}.get(sys.platform, "linux" if sys.platform.startswith("linux") else sys.platform)
    command = entry.get("platform_commands", {}).get(platform_key, entry.get("command"))
    if not isinstance(command, list) or not command or not all(isinstance(x, str) for x in command):
        raise ValueError(f"{run_id}: command must be a non-empty array of strings")
    capture_tool = entry.get("platform_capture_tools", {}).get(platform_key, entry.get("frame_capture_tool"))
    capture_path = entry.get("platform_frame_csv", {}).get(platform_key, entry.get("frame_csv", ""))
    frame_csv = Path(capture_path)
    if not frame_csv.is_absolute():
        frame_csv = (cwd / frame_csv).resolve()
    env = os.environ.copy()
    env.update({str(k): str(v) for k, v in entry.get("environment", {}).items()})
    started = dt.datetime.now(dt.timezone.utc)
    samples_path = output / "samples.csv"
    shots_dir = output / "screenshots"
    shots_dir.mkdir(exist_ok=True)
    gpu_sources: set[str] = set()
    input_error = None
    key_controller = None
    held_keys = set()
    input_backend = select_input_backend(str(entry.get("input_backend", "auto")).lower())
    events = sorted(entry.get("input_events", []), key=lambda e: float(e.get("at_seconds", 0)))
    next_event = 0
    shot_interval = max(0, float(entry.get("screenshot_interval_seconds", 0)))
    next_shot = shot_interval
    screenshot_count = 0
    gpu_sampler = GpuSampler(gpu_vendor, gpu_index, interval)
    print(f"[{run_id}] launching: {command[0]}")
    with (output / "stdout.log").open("w", encoding="utf-8", errors="replace") as log, \
         samples_path.open("w", newline="", encoding="utf-8") as sample_file:
        writer = csv.DictWriter(sample_file, fieldnames=["elapsed_s", "process_rss_mib", "process_cpu_percent",
            "system_ram_used_mib", "system_ram_total_mib", "gpu_sample_age_s", "gpu_vendor", "gpu_model",
            "gpu_util_percent", "vram_used_mib", "vram_total_mib", "gpu_metric_source"])
        writer.writeheader()
        proc = subprocess.Popen(command, cwd=cwd, env=env, stdout=log, stderr=subprocess.STDOUT)
        gpu_sampler.start()
        try:
            run_started = time.monotonic()
            target = run_started + max(1, int(entry.get("duration_seconds", 300)))
            next_sample = run_started
            process = psutil.Process(proc.pid)
            process.cpu_percent(None)
            if events:
                try:
                    if input_backend == "none":
                        raise RuntimeError("Wayland detected but ydotool is unavailable; install/configure ydotool or set input_backend to none")
                    if input_backend == "pynput" and keyboard is None:
                        raise RuntimeError("pynput unavailable; install requirements")
                    if input_backend == "pynput":
                        key_controller = keyboard.Controller()
                except Exception as exc:
                    input_error = str(exc)
                    print(f"input disabled: {input_error}", file=sys.stderr)
            while proc.poll() is None and time.monotonic() < target:
                now = time.monotonic()
                elapsed = now - run_started
                while next_event < len(events) and float(events[next_event].get("at_seconds", 0)) <= elapsed:
                    event = events[next_event]
                    next_event += 1
                    if input_backend in {"pynput", "ydotool"}:
                        try:
                            held, action = send_input_event(input_backend, key_controller, event)
                            if action == "down":
                                held_keys.add(held)
                            elif action == "up":
                                held_keys.discard(held)
                        except Exception as exc:
                            input_error = str(exc)
                            key_controller = None
                            print(f"input disabled: {input_error}", file=sys.stderr)
                            break
                if shot_interval and elapsed >= next_shot:
                    screenshot_count += int(take_screenshot(shots_dir / f"screen-{screenshot_count + 1:04d}.png"))
                    next_shot += shot_interval
                try:
                    rss = process.memory_info().rss
                except (psutil.Error, OSError):
                    rss = None
                try:
                    cpu_percent = process.cpu_percent(None)
                except (psutil.Error, OSError):
                    cpu_percent = None
                ram = psutil.virtual_memory()
                gpu, gpu_age = gpu_sampler.snapshot()
                if gpu.get("gpu_metric_source"):
                    gpu_sources.add(gpu["gpu_metric_source"])
                writer.writerow({"elapsed_s": round(max(0, now - run_started), 2),
                    "process_rss_mib": round(rss / 1048576, 2) if rss is not None else "",
                    "process_cpu_percent": round(cpu_percent, 2) if cpu_percent is not None else "",
                    "system_ram_used_mib": round((ram.total - ram.available) / 1048576, 2),
                    "system_ram_total_mib": round(ram.total / 1048576, 2),
                    "gpu_sample_age_s": gpu_age if gpu_age is not None else "",
                    **{key: ("" if value is None else value) for key, value in gpu.items()}})
                sample_file.flush()
                next_sample += interval
                time.sleep(max(0, next_sample - time.monotonic()))
        except KeyboardInterrupt:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
        finally:
            if input_backend in {"pynput", "ydotool"}:
                for key in held_keys:
                    try:
                        if input_backend == "ydotool":
                            subprocess.run(["ydotool", "key", f"{key[1]}:0"], check=False, timeout=5, capture_output=True)
                        elif key_controller:
                            key_controller.release(key)
                    except Exception:
                        pass
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
            gpu_sampler.stop()
    frame_summary = summarize_frames(frame_csv)
    packaged_capture = None
    if frame_csv.is_file():
        packaged_capture = output / "frame-capture.csv"
        try:
            if frame_csv.resolve() != packaged_capture.resolve():
                packaged_capture.write_bytes(frame_csv.read_bytes())
            frame_summary["source"] = "frame-capture.csv"
        except OSError as exc:
            frame_summary["note"] = f"capture could not be copied into result archive: {exc}"
    finish = dt.datetime.now(dt.timezone.utc)
    result = {"schema": "universalfairkit.run.v2", "collection_profile": "universalfairkit.telemetry.v1",
        "run_id": run_id, "run_code": code or None,
        "started_utc": started.isoformat(),
        "finished_utc": finish.isoformat(), "duration_seconds": round((finish - started).total_seconds(), 2),
        "exit_code": proc.returncode, "host": {"os": platform.platform(), "os_family": platform.system(),
        "architecture": platform.machine(), "python": platform.python_version(), "cpu": platform.processor(),
        "ram_total_mb": round(psutil.virtual_memory().total / 1048576), "gpus": gpu_inventory()},
        "gpu_metric_sources": sorted(gpu_sources), "gpu_vendor_preference": gpu_vendor, "gpu_index": gpu_index,
        "input_backend": input_backend, "metadata": entry.get("metadata", {}), "frame_times": frame_summary,
        "frame_capture_tool": capture_tool,
        "screenshots": screenshot_count, "input_error": input_error}
    (output / "run.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    archive = results_root / f"{run_id}.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zf:
        for path in output.rglob("*"):
            if path.is_file():
                rel = path.relative_to(output)
                if path.suffix.lower() == ".png" and Image is not None:
                    with Image.open(path) as image:
                        image.thumbnail((1600, 1600))
                        converted = io.BytesIO()
                        image.convert("RGB").save(converted, format="JPEG", quality=78, optimize=True)
                    zf.writestr(rel.with_suffix(".jpg").as_posix(), converted.getvalue())
                else:
                    zf.write(path, rel)
    print(f"[{run_id}] complete (exit {proc.returncode}); results: {output}")
    print(f"[{run_id}] archive: {archive}")


def main() -> int:
    parser = argparse.ArgumentParser(description="UniversalFAIRkit cross-platform benchmark collector")
    parser.add_argument("--config", default="config.json")
    parser.add_argument("--only", help="run only this configured benchmark ID")
    parser.add_argument("--code", default="", help="run/submission code included in result JSON")
    parser.add_argument("--queue", nargs="?", const="auto", default=None,
                        help="fairkit queue mode: optionally a queue.txt path (default: discover queue.txt)")
    parser.add_argument("--force", action="store_true",
                        help="queue mode: ignore results/done.txt and rerun completed builds")
    args = parser.parse_args()
    config_path = Path(args.config).resolve()
    config = json.loads(config_path.read_text(encoding="utf-8-sig"))
    if args.queue is not None and str(config.get("output_profile", "universal")).lower() != "fairkit":
        parser.error("--queue requires a fairkit output_profile config")
    if str(config.get("output_profile", "universal")).lower() == "fairkit":
        from fairkit_mode import run_queue, run_suite
        if args.queue is not None or config.get("queue") or config.get("queue_file"):
            return run_queue(config, config_path, args.code, args.only, args.queue, args.force)
        return run_suite(config, config_path, args.code, args.only)
    root = config_path.parent
    results_root = (root / config.get("results_dir", "results")).resolve()
    interval = max(.25, float(config.get("sample_interval_seconds", 1)))
    entries = [e for e in config.get("runs", []) if e.get("enabled", True) and (not args.only or e.get("id") == args.only)]
    if args.only and not entries:
        parser.error(f"no enabled run found with id {args.only!r}")
    if not entries:
        parser.error("no enabled runs in config")
    for entry in entries:
        run_one(entry, root, results_root, interval, args.code.strip())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
