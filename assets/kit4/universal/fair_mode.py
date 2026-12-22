"""The actiVIty fair test for UniversalFAIRkit's queue mode (port of fair\\fair.ps1 and scripts\\run_bench.ps1).

Every build runs the way a Series S or Series X runs:
  - the game's own settings for that console (fair\\profiles\\<console>.ini, 60 fps for every build), written over
    the bench's save copy (never the tester's own saves);
  - every build-side shortcut forced off (fair\\switches.json, under each of the build's settings prefixes);
  - the lowest-ray-tracing pass changes only the ray tracing keys.
A pass that crashes, never reaches the world or draws a black picture is not given up: 120 s probe runs find the
switch the build can't take (each probe restores half of those left), that switch gets the build's own default back
and the pass runs again. If it crashes with every switch restored, it runs on its own settings; if it crashes on
those too, that crash is the result. Everything restored is written down in fair.json, with the read-back check
(did the console values hold), the shortcuts found in the game logs, black pictures and picture detail.

The switches, the shortcut list and the console profiles are the same files the PowerShell kit reads, so both kits
always run the same test.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import sys
import threading
import time
from pathlib import Path

FAIR_STANDARD = "fair test: console settings at 60 fps, shortcuts off"
RT_KEYS = ("bvh_quality", "rt_directional_shadows", "rt_local_shadows", "rt_lod_light_shadows",
           "rt_dynamic_shadows")
RT_LOW_INI = {"bvh_quality": "low", "rt_directional_shadows": "low", "rt_local_shadows": "low",
              "rt_lod_light_shadows": "off", "rt_dynamic_shadows": "off"}


def fair_dir(kit_root: Path) -> Path:
    return Path(kit_root) / "fair"


def load_switches(kit_root: Path):
    data = json.loads((fair_dir(kit_root) / "switches.json").read_text(encoding="utf-8"))
    return [(x["name"], str(x["value"])) for x in data["switches"]], dict(data["resolution"])


# The game's quality level 4 is called Custom. Some builds print the name, some the number.
LEVEL_4_KEYS = ("volumetrics_quality", "water_quality")


def load_harmless(kit_root: Path):
    """Log lines that share a shortcut's wording but lower nothing."""
    data = json.loads((fair_dir(kit_root) / "cuts.json").read_text(encoding="utf-8"))
    return data.get("harmless", [])


def load_checked(kit_root: Path):
    """Lines of a build's own passed check: listed as information, not as a shortcut (cuts.json, _checked)."""
    data = json.loads((fair_dir(kit_root) / "cuts.json").read_text(encoding="utf-8"))
    return [(x["pattern"], x["what"]) for x in data.get("checked", [])]


def load_cuts(kit_root: Path):
    data = json.loads((fair_dir(kit_root) / "cuts.json").read_text(encoding="utf-8"))
    return [(x["pattern"], x["what"]) for x in data["cuts"]]


def fair_env(kit_root: Path, prefixes, console: str, restore=()):
    """'NAME=value' under each prefix (Get-FairEnv). An empty value means: remove the variable (the build's default)."""
    switches, resolution = load_switches(kit_root)
    out = []
    for p in prefixes:
        for name, value in switches:
            n = f"{p}_{name}"
            out.append(f"{n}=" if n in restore else f"{n}={value}")
        out.append(f"{p}_RESOLUTION={resolution[console]}")
        out.append(f"{p}_DEVICE_TYPE={console.replace('-', '_')}")
    return out


def fair_forced(kit_root: Path, prefixes, console: str):
    """The switches a crash search may restore (Get-FairForced)."""
    return [e.split("=", 1)[0] for e in fair_env(kit_root, prefixes, console)
            if not e.endswith("=") and not re.search(r"_(RESOLUTION|DEVICE_TYPE)=", e)]


def set_fair_ini(kit_root: Path, data_dir: Path, console: str):
    """The console profile into the bench's save copy: the whole settings.ini is replaced (Set-FairIni)."""
    base = Path(data_dir)
    sub = next((p for p in base.iterdir() if p.is_dir()), None) if base.is_dir() else None
    target = (sub or base) / "settings.ini"
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(fair_dir(kit_root) / "profiles" / f"{console}.ini", target)


# ---------------------------------------------------------------- the build

def build_info(builds_dir: str, build: str):
    if not builds_dir:
        return {}
    path = Path(builds_dir) / "build-info" / f"{build}.json"
    try:
        return json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        return {}


def default_builds_dir(kit_root: Path, configured: str) -> str:
    """config.ps1's default: <drive of the kit>\\activity-bench-work."""
    if configured:
        return configured
    anchor = Path(kit_root).resolve().anchor
    return str(Path(anchor) / "activity-bench-work") if anchor else ""


def build_prefixes(info: dict):
    prefixes = [p for p in (info.get("prefixes") or []) if p]
    if prefixes:
        return prefixes, None
    fallback = [info["envPrefix"]] if info.get("envPrefix") else ["VICTORY"] if info.get("family") == "victory" else ["LARP"]
    return fallback, ('NOTE: this build was set up by an older kit (or not by Setup): run "1 - Setup.cmd" '
                      "again so it gets its settings names and the read-back.")


# ---------------------------------------------------------------- pictures (Pillow)

def _image():
    try:
        from PIL import Image  # noqa: WPS433 (optional: only the picture checks need it)
        return Image
    except ImportError:
        return None


def is_black(shots_dir: Path) -> bool:
    """Most shots darker than 20 of 255 on average (Test-FairBlack). Off with BENCH_BLACK_CHECK_OFF=1."""
    if os.environ.get("BENCH_BLACK_CHECK_OFF") == "1":
        print("  black check off for this build (screenshots can't see its window; checked by eye on the stream)")
        return False
    image = _image()
    shots = sorted(Path(shots_dir).glob("*.png")) if Path(shots_dir).is_dir() else []
    if image is None or not shots:
        return False
    dark = 0
    for path in shots:
        try:
            with image.open(path) as img:
                rgb = img.convert("RGB")
                w, h = rgb.size
                px = rgb.load()
                total = count = 0
                # Every 17th pixel inside the middle 80% (round(): PowerShell's [int] rounds the same way).
                for y in range(round(h * 0.1), h, 17):
                    if y >= h * 0.9:
                        break
                    for x in range(round(w * 0.1), w, 17):
                        if x >= w * 0.9:
                            break
                        r, g, b = px[x, y]
                        total += (r + g + b) / 3
                        count += 1
        except OSError:
            continue
        if count and total / count < 20:
            dark += 1
    return dark * 2 > len(shots)


def shot_detail(path: Path):
    """Mean edge strength (Laplacian) of the shot made grey and 1280 wide, whole picture and 4x4 regions
    (fair\\shot_stats.ps1). Returns [whole, r1..r16] or None."""
    image = _image()
    if image is None:
        return None
    with image.open(path) as img:
        w = 1280
        h = round(img.height * 1280.0 / img.width)
        rgb = img.convert("RGB").resize((w, h), image.BILINEAR)
    data = rgb.tobytes()
    g = [0.0] * (w * h)
    for i in range(w * h):
        j = i * 3
        g[i] = 0.299 * data[j] + 0.587 * data[j + 1] + 0.114 * data[j + 2]
    sums = [0.0] * 17
    counts = [0] * 17
    for y in range(1, h - 1):
        row = y * w
        band = 1 + min(3, y * 4 // h) * 4
        for x in range(1, w - 1):
            i = row + x
            lap = abs(4 * g[i] - g[i - 1] - g[i + 1] - g[i - w] - g[i + w])
            k = band + min(3, x * 4 // w)
            sums[0] += lap
            counts[0] += 1
            sums[k] += lap
            counts[k] += 1
    return [round(sums[k] / counts[k], 3) if counts[k] else 0 for k in range(17)]


def shot_stats(run_dir: Path):
    """<tag>.shots.json for every shots_<tag> folder."""
    if _image() is None:
        print("shots: Pillow not installed, picture detail not measured (pip install Pillow)")
        return
    for folder in sorted(Path(run_dir).glob("shots_*")):
        if not folder.is_dir():
            continue
        tag = folder.name[6:]
        rows = []
        for path in sorted(folder.glob("*.png")):
            try:
                v = shot_detail(path)
            except OSError:
                v = None
            if v:
                rows.append({"shot": path.name, "detail": v[0], "regions": v[1:]})
        vals = sorted(r["detail"] for r in rows)
        med = vals[len(vals) // 2] if vals else None
        (Path(run_dir) / f"{tag}.shots.json").write_text(
            json.dumps({"tag": tag, "shots": len(rows), "median_detail": med, "per_shot": rows}, indent=2),
            encoding="ascii")
        print(f"shots {tag}: {len(rows)}, median detail {med}")


# ---------------------------------------------------------------- fair.json

def read_log(path: Path) -> str:
    """A game log as .NET's ReadAllText reads it: the byte-order mark decides (some launchers write UTF-16)."""
    data = Path(path).read_bytes()
    for bom, enc in ((b"\xff\xfe\x00\x00", "utf-32-le"), (b"\x00\x00\xfe\xff", "utf-32-be"), (b"\xef\xbb\xbf", "utf-8-sig"),
                     (b"\xff\xfe", "utf-16-le"), (b"\xfe\xff", "utf-16-be")):
        if data.startswith(bom):
            return data[len(bom):].decode(enc.replace("-sig", ""), errors="replace")
    return data.decode("utf-8", errors="replace")


def write_fair_check(kit_root: Path, out: Path, console: str, restores, own_settings: bool):
    out = Path(out)
    expect = {}
    for line in (fair_dir(kit_root) / "profiles" / f"{console}.expect").read_text(encoding="utf-8").splitlines():
        k, _, v = line.partition("=")
        if k:
            expect[k] = v
    cuts = load_cuts(kit_root)
    harmless = load_harmless(kit_root)
    checked = load_checked(kit_root)
    findings = []
    information = []
    held = not own_settings
    for log in sorted(out.glob("*.game.log")):
        tag = log.name[:-len(".game.log")]
        if re.search(r"-probe\d+$", tag):
            continue
        text = read_log(log)
        err = log.with_name(f"{tag}.game.err.log")
        everything = text + "\n" + read_log(err) if err.is_file() else text
        rbs = list(re.finditer(r"(?m)^readback #(\d+):(.*?)\r?$", text))
        if not rbs:
            held = False
            findings.append({"pass": tag, "kind": "no read-back",
                             "detail": "the build printed no read-back: console values not verified"})
        for m in rbs[-1:]:
            got = {}
            for kv in m.group(2).strip().split(" "):
                k, _, v = kv.partition("=")
                if k:
                    got[k] = v
            for k in LEVEL_4_KEYS:
                if got.get(k, "").lower() == "custom":
                    got[k] = "4"
            wrong, missing = {}, []
            for k, want in expect.items():
                if tag.endswith("-rtoff") and k in RT_KEYS:
                    continue
                if k not in got:
                    missing.append(k)
                elif got[k] != want:
                    wrong[k] = f"want {want}, got {got[k]}"
            if wrong:
                held = False
                findings.append({"pass": tag, "kind": "console values not held", "apply": int(m.group(1)),
                                 "wrong": wrong})
            if missing:
                findings.append({"pass": tag, "kind": "not in read-back",
                                 "detail": "no such option in this build: the game keeps its own value",
                                 "keys": missing})
        for pattern in harmless:
            everything = re.sub(pattern, "", everything, flags=re.I)
        for pattern, what in checked:
            # Passed means every check passed: both numbers are the same, and not 0.
            ok = [m for m in re.finditer(pattern, everything, re.I)
                  if m.group(1) == m.group(2) and re.search("[1-9]", m.group(1))]
            if not ok:
                continue
            information.append({"pass": tag, "what": what, "line": re.sub(r"\s+", " ", ok[0].group(0))[:200]})
            for m in ok:
                everything = everything.replace(m.group(0), "")
        for pattern, what in cuts:
            m = re.search(pattern, everything, re.I)
            if not m:
                continue
            if what.startswith("draws dropped"):
                v = [float(x) for x in re.findall(r"dropped per frame: ([0-9.]+) without a host pipeline",
                                                  everything)]
                avg = sum(v) / len(v) if v else 0
                if avg >= 0.05:
                    findings.append({"pass": tag, "kind": "shortcut active", "what": what,
                                     "average_per_frame": round(avg, 2),
                                     "readings_dropping": len([x for x in v if x > 0]), "readings": len(v)})
                continue
            findings.append({"pass": tag, "kind": "shortcut active", "what": what, "line": m.group(0)[:200]})
    for folder in sorted(out.glob("shots_*")):
        if folder.is_dir() and is_black(folder):
            findings.append({"pass": folder.name[6:], "kind": "black picture", "detail": "most screenshots are black"})
    detail = {}
    for path in sorted(out.glob("*.shots.json")):
        try:
            detail[path.name[:-len(".shots.json")]] = json.loads(path.read_text(encoding="ascii"))["median_detail"]
        except (OSError, ValueError, KeyError):
            continue
    (out / "fair.json").write_text(json.dumps({
        "standard": "actiVIty fair test: console profile + shortcuts off", "console": console, "fps": 60,
        "consoleValuesHeld": held, "ranOnOwnSettings": own_settings, "restored": list(restores),
        "findings": findings, "information": information, "imageDetail": detail}, indent=2), encoding="ascii")
    print(f"fair check: console values held {held}, restored {len(restores)}, findings {len(findings)}, "
          f"information {len(information)}")


def mark_site(run_dir: Path, console: str, rt_kind: str):
    """site.json says which test it is, as run_bench.ps1 writes it."""
    path = Path(run_dir) / "site.json"
    if not path.is_file():
        return
    site = json.loads(path.read_text(encoding="ascii"))
    site = {"consoleProfile": console, "standard": FAIR_STANDARD,
            **{k: v for k, v in site.items() if k not in ("consoleProfile", "standard")}}
    if isinstance(site.get("rayTracing"), dict) and "onFps" in site["rayTracing"]:
        site["rayTracing"]["mode"] = f"console settings vs lowest ({rt_kind})"
    path.write_text(json.dumps(site, indent=4), encoding="ascii")


# ---------------------------------------------------------------- memory watchdog

class MemoryRule:
    """When a build has to stop so it can't freeze the PC (fair\\memory.json; same rule as scripts\\memguard.ps1)."""
    STEP = 0.5

    def __init__(self, kit_root: Path):
        self.limits = json.loads((fair_dir(kit_root) / "memory.json").read_text(encoding="utf-8"))
        self.recent = []
        self.recent_left = []
        self.low_for = 0.0

    def check(self, free: float, left: float):
        m = self.limits
        self.recent = (self.recent + [free])[-5:]
        self.recent_left = (self.recent_left + [left])[-5:]
        self.low_for = self.low_for + self.STEP if free < m["free_low_mb"] else 0.0
        if free < m["free_critical_mb"]:
            return f"only {int(free)} MB of memory free"
        if self.low_for >= m["free_low_seconds"]:
            return f"under {m['free_low_mb']} MB of memory free for {m['free_low_seconds']} s"
        if free < m["falling_below_mb"]:
            if left < m["commit_left_mb"]:
                return f"only {int(free)} MB of memory free and {int(left)} MB left to hand out"
            if len(self.recent) >= 3:
                per_second = (self.recent[0] - free) / ((len(self.recent) - 1) * self.STEP)
                # A build that uses memory up takes it from what is left to hand out too; a passing dip does not.
                taken = (self.recent_left[0] - left) / ((len(self.recent_left) - 1) * self.STEP)
                if per_second > 0 and taken >= per_second / 2 and free - per_second * m["falling_look_ahead_seconds"] < 0:
                    return f"{int(free)} MB of memory free and falling {int(per_second)} MB a second"
        return None


def read_memory():
    """(free RAM, memory left to hand out) in MB. Windows: the commit limit; elsewhere: RAM plus swap."""
    if sys.platform == "win32":
        import ctypes

        class Status(ctypes.Structure):
            _fields_ = [("length", ctypes.c_ulong), ("load", ctypes.c_ulong)] + [
                (n, ctypes.c_ulonglong) for n in ("total", "free", "total_commit", "free_commit", "total_virtual",
                                                  "free_virtual", "free_extended")]
        s = Status()
        s.length = ctypes.sizeof(Status)
        if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(s)):
            return None
        return s.free / 1048576, s.free_commit / 1048576
    import psutil
    free = psutil.virtual_memory().available / 1048576
    return free, free + psutil.swap_memory().free / 1048576


class MemoryGuard:
    """Watches memory during one pass and stops the build (and what its launcher started) when the rule says so."""

    def __init__(self, kit_root: Path, targets, read=read_memory):
        self.rule = MemoryRule(kit_root)
        self.targets = targets          # returns the psutil processes to stop: the game, the launcher
        self.read = read
        self.reason = None
        self.report = ""
        self._quit = threading.Event()
        self._thread = threading.Thread(target=self._watch, daemon=True)

    def start(self):
        self._thread.start()

    def stop(self):
        self._quit.set()
        self._thread.join(timeout=10)

    def _watch(self):
        while not self._quit.wait(MemoryRule.STEP):
            m = self.read()
            why = self.rule.check(*m) if m else None
            if why:
                self.reason = why
                names = self._kill()
                self.report = (f"{time.strftime('%Y-%m-%dT%H:%M:%S')}\nreason: {why}\nfree_ram_mb: {int(m[0])}\n"
                               f"commit_left_mb: {int(m[1])}\nstopped: {'; '.join(names)}\n")
                print(f"  STOPPED BY THE MEMORY WATCHDOG: {why}")
                return

    def _kill(self):
        names = []
        for target in self.targets():
            if target is None:
                continue
            try:
                family = [target] + target.children(recursive=True)
            except Exception:           # already gone
                continue
            for p in family:
                try:
                    names.append(f"{p.name()} pid {p.pid}")
                    p.kill()
                except Exception:
                    continue
        return names


# ---------------------------------------------------------------- the passes

class FairRun:
    """One build on one console. run(entry) runs a pass, and on a failure looks for the switch behind it."""

    def __init__(self, kit_root: Path, console: str, prefixes, rt_kind: str, log_dir: Path, run_pass, log,
                 restore=(), restore_why="found on an earlier run"):
        self.kit_root = Path(kit_root)
        self.console = console
        self.prefixes = list(prefixes)
        self.rt_kind = rt_kind
        self.log_dir = Path(log_dir)
        self.run_pass = run_pass
        self.log = log
        self.restored = [r for r in restore if r]
        self.restores = [{"switch": r, "pass": "all", "why": restore_why} for r in self.restored]
        self.own = False
        self.oom = None                 # why the memory watchdog stopped this console's run
        self.compile_retries = 0

    def _entry(self, base: dict, tag: str, restore, duration=None, shot=None):
        e = json.loads(json.dumps(base))
        e["tag"] = tag
        if duration is not None:
            e["duration_seconds"] = duration
            e["screenshot_interval_seconds"] = shot
        low = bool(base.get("fair_low"))
        envs = fair_env(self.kit_root, self.prefixes, self.console, restore)
        envs += list(base.get("fair_rt_env") or [])
        env = dict(e.get("environment") or {})
        for item in envs:
            k, _, v = item.partition("=")
            if k:
                env[k] = v          # an empty value: run_pass removes the variable
        # The same again for launchers that clear their own variables first (scripts\launch_env.ps1).
        env["BENCH_ENV"] = ";".join(envs)
        env["BENCH_CONSOLE"] = self.console
        e["environment"] = env
        e["fair_ini"] = None if self.own else self.console
        e["fair_remove_ini"] = self.own
        e["larp_ini"] = dict(RT_LOW_INI) if (low and not self.own) else None
        if low:
            e["ray_tracing"] = base.get("ray_tracing")
        elif self.own:
            e["ray_tracing"] = "the build's own settings"
        else:
            e["ray_tracing"] = f"{self.console} console settings"
        return e

    def _bench(self, base, tag, restore, duration=None, shot=None):
        entry = self._entry(base, tag, restore, duration, shot)
        summary = self.run_pass(entry)
        for src, dst in (("play.log", f"{tag}.game.log"), ("play.log.err", f"{tag}.game.err.log")):
            path = self.log_dir / src
            if path.is_file():
                try:
                    shutil.copyfile(path, Path(entry["_run_dir"]) / dst)
                except OSError:
                    pass
        if summary.get("out_of_memory"):
            self.oom = summary["out_of_memory"]
            return False, summary
        ok = bool(summary.get("reached_world")) and not summary.get("crashed")
        if ok and is_black(Path(entry["_run_dir"]) / f"shots_{tag}"):
            self.log(f"  {tag} drew a black picture")
            ok = False
        return ok, summary

    def _culprit(self, base, tag):
        remaining = [s for s in fair_forced(self.kit_root, self.prefixes, self.console) if s not in self.restored]
        if not remaining:
            return None
        i = 0
        if not self._bench(base, f"{tag}-probe{i}", self.restored + remaining, 120, 120)[0] or self.oom:
            return None
        while len(remaining) > 1:
            i += 1
            half = remaining[:len(remaining) // 2]
            if self._bench(base, f"{tag}-probe{i}", self.restored + half, 120, 120)[0]:
                remaining = half
            else:
                remaining = [s for s in remaining if s not in half]
            if self.oom:
                return None
        return remaining[0]

    def _still_compiling(self, summary: dict, tag: str, run_dir: Path):
        """Why a failed pass was only its first shaders being made (no switch to blame), or None."""
        if summary.get("crashed") or self.compile_retries >= 3:
            return None
        if summary.get("end") == "never reached the world":
            path = Path(run_dir) / f"{tag}.game.err.log"
            started = re.findall(r"compiles: \d+ running.*?(\d+) started", read_log(path)) if path.is_file() else []
            if started and int(started[-1]) >= 5000:
                return f"never reached the world while still compiling shaders ({started[-1]} started)"
        elif summary.get("reached_world") and (summary.get("avg_fps") or 0) < 5:
            return f"black and under 5 fps ({summary.get('avg_fps')}) while its first shaders are made"
        return None

    def run(self, base: dict):
        tag = base["tag"]
        summary = None
        _round = 0
        while _round < 4:
            _round += 1
            ok, summary = self._bench(base, tag, self.restored)
            if ok:
                return summary
            if self.oom:
                self.log(f"{tag} ran the PC out of memory (stopped by the watchdog): that is this console's result, no probes")
                return summary
            why = self._still_compiling(summary, tag, base["_run_dir"])
            if why:
                self.compile_retries += 1
                _round -= 1
                self.log(f"{tag} {why}: cache kept, same pass again (retry {self.compile_retries} of 3, no switch blamed)")
                continue
            self.log(f"{tag} crashed, never reached the world or drew a black picture: looking for the cause")
            if not self.own:
                c = self._culprit(base, tag)
                if self.oom:
                    self.log("a probe ran the PC out of memory (stopped by the watchdog): that is this console's result")
                    return summary
                if c:
                    self.log(f"  it can't take the fair value of {c}: back to the build's own default, pass runs again")
                    self.restored.append(c)
                    self.restores.append({"switch": c, "pass": tag})
                    continue
                self.log("  it crashes with every fair switch restored too: running on the build's own settings "
                         "instead of the console's")
                self.own = True
                self.restores.append({"switch": "console settings (settings.ini)", "pass": tag})
                continue
            self.log("  it crashes on its own defaults too: that crash is the result")
            return summary
        return summary

    def finish(self, run_dir: Path):
        shot_stats(run_dir)
        write_fair_check(self.kit_root, run_dir, self.console, self.restores, self.own)
        if self.oom:
            (Path(run_dir) / "OUT-OF-MEMORY.json").write_text(
                json.dumps({"console": self.console, "watchdog": self.oom}, indent=2), encoding="ascii")
