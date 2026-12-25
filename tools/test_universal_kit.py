"""Tests of the Activity Kit's Python part. Needs assets/activity-kit/universal/requirements.txt.

  python tools/test_universal_kit.py

No game is started. The full queue run uses a small stand-in for Proton and the game, and on Windows it only
pretends to be Linux: a run on a real Linux PC is still needed for Proton, MangoHud, xdotool and the keys.
"""
import contextlib
import datetime as dt
import io
import json
import os
import pathlib
import sys
import tempfile
import time
import unittest
import zipfile
from unittest import mock

REPO = pathlib.Path(__file__).resolve().parent.parent
KIT = REPO / "assets" / "activity-kit"
sys.dont_write_bytecode = True
sys.path.insert(0, str(KIT / "universal"))

import fair_mode        # noqa: E402
import fairkit_mode     # noqa: E402
import linux_run        # noqa: E402
import universal_fairkit  # noqa: E402


def expected(console):
    return (KIT / "fair" / "profiles" / f"{console}.expect").read_text(encoding="utf-8").split()


def readback(console="series-s", low=False):
    values = dict(line.split("=", 1) for line in expected(console))
    if low:
        values.update(fair_mode.RT_LOW_INI)
    return "readback #1: " + " ".join(f"{k}={v}" for k, v in values.items()) + "\n"


class Folder(unittest.TestCase):
    def setUp(self):
        holder = tempfile.TemporaryDirectory()
        self.addCleanup(holder.cleanup)
        self.dir = pathlib.Path(holder.name).resolve()

    def quiet(self, call, *args, **kwargs):
        with contextlib.redirect_stdout(io.StringIO()):
            return call(*args, **kwargs)


class FairCheck(Folder):
    def run_with(self, passes, logs, restored=(), own=False):
        for tag in passes:
            (self.dir / f"{tag}.json").write_text(json.dumps(
                {"tag": tag, "reached_world": True, "crashed": False, "total_frames": 100}))
            shots = self.dir / f"shots_{tag}"
            shots.mkdir()
            from PIL import Image
            Image.new("RGB", (64, 36), (120, 120, 120)).save(shots / "s01.png")
        for tag in logs:
            (self.dir / f"{tag}.game.log").write_text(readback(low=tag.endswith("-rtoff")))
        self.quiet(fair_mode.write_fair_check, KIT, self.dir, "series-s", list(restored), own)
        fair = json.loads((self.dir / "fair.json").read_text())
        receipt = self.quiet(fair_mode.write_gate_audit, self.dir, "a-ss", "series-s", restored, "x", "linux-proton")
        return fair, receipt

    def test_no_game_log_is_not_a_pass(self):
        fair, receipt = self.run_with(fair_mode.PASSES, [])
        self.assertFalse(fair["consoleValuesHeld"])
        self.assertEqual({f["kind"] for f in fair["findings"]}, {"no read-back"})
        self.assertEqual((receipt["overall"], receipt["gates"]["Parity"]["status"], receipt["gates"]["Item5"]["status"]),
                         ("HOLD", "HOLD", "HOLD"))

    def test_nothing_ran_is_not_a_pass(self):
        fair, receipt = self.run_with([], [])
        self.assertFalse(fair["consoleValuesHeld"])
        self.assertEqual(receipt["overall"], "HOLD")

    def test_one_missing_log_is_enough(self):
        fair, _ = self.run_with(fair_mode.PASSES, [p for p in fair_mode.PASSES if p != "city"])
        self.assertFalse(fair["consoleValuesHeld"])
        self.assertEqual([(f["pass"], f["kind"]) for f in fair["findings"]], [("city", "no read-back")])

    def test_a_full_run_passes(self):
        fair, receipt = self.run_with(fair_mode.PASSES, fair_mode.PASSES)
        self.assertTrue(fair["consoleValuesHeld"], fair["findings"])
        self.assertEqual(receipt["overall"], "PASS", receipt["gates"])
        self.assertEqual(json.loads((self.dir / "run_summary.json").read_text())["platform"], "linux-proton")

    def test_a_restored_switch_holds_and_own_settings_reject(self):
        self.assertEqual(self.run_with(fair_mode.PASSES, fair_mode.PASSES, ["LARP_UPSCALER"])[1]["overall"], "HOLD")

    def test_own_settings_reject(self):
        self.assertEqual(self.run_with(fair_mode.PASSES, fair_mode.PASSES, own=True)[1]["overall"], "REJECT")


class FrontWindow(unittest.TestCase):
    """The checks of pull request #6 by IornMan1213."""
    WINDOW = {"window_id": "77", "title": "game", "rect": None}

    def focus(self, active):
        with mock.patch.object(sys, "platform", "linux"), \
                mock.patch.object(fairkit_mode.subprocess, "run"), \
                mock.patch.object(fairkit_mode, "command_output", return_value=active):
            return fairkit_mode.focus_game(self.WINDOW)

    def test_only_the_active_window_is_in_front(self):
        self.assertTrue(self.focus("77\n"))
        self.assertFalse(self.focus("12\n"))
        self.assertFalse(self.focus(None))
        with mock.patch.object(sys, "platform", "linux"):
            self.assertFalse(fairkit_mode.focus_game(None))

    def test_a_press_needs_the_front_and_a_release_does_not(self):
        with mock.patch.object(fairkit_mode, "focus_game", return_value=False), \
                mock.patch.object(fairkit_mode, "send_input_event") as sent:
            fairkit_mode.send_key("ydotool", None, self.WINDOW, "w", "down")
            fairkit_mode.send_key("ydotool", None, self.WINDOW, "w", "tap")
            self.assertEqual(sent.call_count, 0)
            fairkit_mode.send_key("ydotool", None, self.WINDOW, "w", "up")
            self.assertEqual(sent.call_count, 1)

    def test_wayland_never_takes_the_black_x11_screen(self):
        with mock.patch.object(sys, "platform", "linux"), \
                mock.patch.dict(os.environ, {"XDG_SESSION_TYPE": "wayland"}), \
                mock.patch.object(universal_fairkit.shutil, "which", return_value=None):
            self.assertFalse(fairkit_mode.capture_shot(pathlib.Path("never.png"), {"rect": (0, 0, 9, 9)}))


class LinuxRun(Folder):
    def mangohud_log(self, name, rows, ended):
        path = self.dir / name
        lines = ["os,cpu,gpu,ram,kernel,driver,cpuscheduler", "Linux,a,b,c,d,e,f", "fps,frametime,cpu_load,elapsed"]
        lines += [f"{1000 / ms},{ms},1,{int(t * 1e9)}" for t, ms in rows]
        path.write_text("\n".join(lines) + "\n60.0,16.")          # the game was stopped in the middle of a line
        os.utime(path, (ended, ended))

    def test_only_the_measured_frames_count(self):
        rows = [(i / 10, 100.0 if i < 100 else 16.0) for i in range(300)]       # 10 s of loading, then 20 s
        now = 1_800_000_000.0
        self.mangohud_log("game_2026.csv", rows, now)
        self.mangohud_log("launcher_2026.csv", rows[:3], now)
        (self.dir / "game_2026_summary.csv").write_text("x\n")
        target = self.dir / "out" / "openworld.frames.csv"
        target.parent.mkdir()
        # The world began 19.9 s before the last row and was measured for 10 s.
        self.assertIsNone(linux_run.write_frames(self.dir, now - 19.9, 10, target))
        summary = fairkit_mode.frame_summary(target, None)
        self.assertEqual(summary["source"], "mangohud (frametime_ms)")
        self.assertAlmostEqual(summary["total_frames"], 100, delta=1)
        self.assertEqual((summary["median_ms"], summary["longest_ms"]), (16.0, 16.0))
        self.assertNotIn("MsBetweenPresents", target.read_text())

    def test_a_missing_log_says_why(self):
        self.assertIn("MangoHud wrote no log", linux_run.write_frames(self.dir, 1.0, 10, self.dir / "a.frames.csv"))
        self.assertIn("never reached", linux_run.write_frames(self.dir, None, 10, self.dir / "a.frames.csv"))

    def test_tuning_is_removed_or_refused(self):
        env = {"PATH": "x", "DXVK_FRAME_RATE": "30", "PROTON_LOG": "1", "MANGOHUD_CONFIG": "fps_limit=30", "HOME": "h"}
        self.assertEqual(set(linux_run.clean_environment({}, env)), {"DXVK_FRAME_RATE", "PROTON_LOG", "MANGOHUD_CONFIG"})
        self.assertEqual(env, {"PATH": "x", "HOME": "h"})
        for name, value in (("VKD3D_CONFIG", "dxr,nodxr"), ("VKD3D_CONFIG", "single_queue"), ("DXVK_FRAME_RATE", "60"),
                            ("DXVK_CONFIG", "dxgi.maxFrameRate = 30"), ("MANGOHUD_CONFIG", "fps_limit=30")):
            with self.assertRaises(SystemExit, msg=f"{name}={value}"):
                linux_run.clean_environment({"linux": {"environment": {name: value}}}, {})
        linux_run.clean_environment({"linux": {"environment": {"PROTON_ENABLE_NVAPI": "1"}}}, {})

    def test_more_than_one_proton_needs_a_choice(self):
        common = self.dir / ".steam" / "root" / "steamapps" / "common"
        for name in ("Proton 9", "Proton 10"):
            (common / name).mkdir(parents=True)
            (common / name / "proton").write_text("")
        with self.assertRaises(SystemExit):
            linux_run.pick_proton({}, self.dir)
        picked = linux_run.pick_proton({"linux": {"proton": str(common / "Proton 9")}}, self.dir)
        self.assertEqual(picked.parent.name, "Proton 9")

    def test_wine_processes_are_found_by_their_windows_path(self):
        proc = mock.Mock(info={"name": "mothercore-28e1", "cmdline": ["Z:\\b\\mothercore-28e1ff.exe", "run"]})
        with mock.patch.object(sys, "platform", "linux"):
            self.assertTrue(fairkit_mode.is_process(proc, "mothercore-28e1ff"))
            self.assertFalse(fairkit_mode.is_process(proc, "mothercore"))

    def test_subrender_workers_not_forced(self):
        here = self.dir / "tequila-run"
        here.mkdir()
        env = linux_run.build_environment(
            {"family": "larp", "envPrefix": "LARP"}, "tequila", here, self.dir, self.dir, self.dir / "g.exe"
        )
        self.assertNotIn("LARP_SUBRENDER_WORKERS", env)

    def test_bench_env_overrides(self):
        base = {"output_profile": "fairkit", "linux": {"game_exe": "/old/g.exe", "builds_dir": "/old/b",
                                                       "consoles": ["series-s", "series-x"]}}
        updated, only = linux_run.apply_env_overrides(base, None, {
            "BENCH_GAME_EXE": "/new/game.exe",
            "BENCH_BUILD_DIR": "/new/builds",
            "BENCH_PROFILE": "series-x",
            "BENCH_BUILD_SLUG": "tequila-v0.6.0",
        })
        self.assertEqual(updated["linux"]["game_exe"], "/new/game.exe")
        self.assertEqual(updated["linux"]["builds_dir"], "/new/builds")
        self.assertEqual(updated["linux"]["consoles"], ["series-x"])
        self.assertEqual(only, "tequila-v0.6.0")
        # Original config is not mutated, CLI --only wins over BENCH_BUILD_SLUG, unset profile keeps both.
        self.assertEqual(base["linux"]["game_exe"], "/old/g.exe")
        updated2, only2 = linux_run.apply_env_overrides(base, "cli-build", {"BENCH_BUILD_SLUG": "env-build"})
        self.assertEqual(only2, "cli-build")
        self.assertEqual(updated2["linux"]["consoles"], ["series-s", "series-x"])

    def test_proton_cmd_wrapper_and_output_capture(self):
        out_log = self.dir / "logs" / "prologue.stdout.log"
        err_log = self.dir / "logs" / "prologue.stderr.log"
        raw_cmd = ["/opt/GE-Proton11-17/proton", "run", "/home/u/My Builds/tequila.exe",
                   "run", "Z:\\games\\100% test\\g.exe", "--execute", "--console", "series-s"]
        wrapped, cmd_file = linux_run.wrap_proton_command(raw_cmd, out_log, err_log, work_dir=self.dir)
        self.assertIsNotNone(cmd_file)
        try:
            self.assertEqual(wrapped[:4], ["/opt/GE-Proton11-17/proton", "run", "cmd.exe", "/c"])
            self.assertTrue(cmd_file.is_file())
            script = cmd_file.read_text(encoding="utf-8")
            self.assertIn("@echo off", script)
            self.assertIn('"Z:\\home\\u\\My Builds\\tequila.exe" run "Z:\\games\\100%% test\\g.exe" --execute --console series-s', script)
            self.assertIn(f'> "{linux_run.wine_path(out_log.resolve())}" 2> "{linux_run.wine_path(err_log.resolve())}"', script)
            self.assertIn("exit /b %ERRORLEVEL%", script)
        finally:
            cmd_file.unlink(missing_ok=True)
        # Non-proton commands are returned unchanged with no temp script.
        plain_cmd, no_file = linux_run.wrap_proton_command([sys.executable, "script.py"], out_log, err_log)
        self.assertEqual(plain_cmd, [sys.executable, "script.py"])
        self.assertIsNone(no_file)

        # Launch._output wraps proton run, reads captured output file, and cleans up temp files.
        builds = self.dir / "builds"
        (builds / "tequila-run").mkdir(parents=True)
        (builds / "tequila-run" / "tequila.exe").write_text("")
        proton = self.dir / "GE-Proton" / "proton"
        proton.parent.mkdir()
        proton.write_text("")
        launch = linux_run.Launch({}, self.dir, "tequila",
                                  {"family": "larp", "runExe": "tequila.exe"}, builds, self.dir / "g.exe", proton)

        def fake_run(cmd, **_kwargs):
            self.assertEqual(cmd[:4], [str(proton), "run", "cmd.exe", "/c"])
            probe_logs = list(launch.compat.glob("ufk-probe-*.log"))
            self.assertEqual(len(probe_logs), 1)
            probe_logs[0].write_text("Usage: tequila preload <GAME_EXE> --console\n", encoding="utf-8")
            return mock.Mock(returncode=0, stdout=b"", stderr=b"")

        with mock.patch.object(linux_run.subprocess, "run", side_effect=fake_run):
            text = launch._output(launch.command("preload", "--help"), {})
        self.assertIn("Usage: tequila preload <GAME_EXE>", text)
        self.assertEqual(list(launch.compat.glob("ufk-*.cmd")), [])
        self.assertEqual(list(launch.compat.glob("ufk-probe-*.log")), [])

    def test_only_matches_builds_as_queue_when_queue_txt_empty(self):
        kit, builds = self.dir / "kit", self.dir / "builds"
        (kit / "universal").mkdir(parents=True)
        (kit / "queue.txt").write_text("# empty on Linux\n", encoding="utf-8")
        (builds / "build-info").mkdir(parents=True)
        for name in ("alpha", "beta"):
            (builds / "build-info" / f"{name}.json").write_text(json.dumps(
                {"family": "larp", "runExe": f"{name}.exe", "launcher": "auto"}), encoding="utf-8")
            (builds / f"{name}-run").mkdir()
            (builds / f"{name}-run" / f"{name}.exe").write_text("")
        proton = self.dir / "Proton" / "proton"
        proton.parent.mkdir()
        proton.write_text("")
        game_exe = self.dir / "g.exe"
        game_exe.write_text("")
        config = {"output_profile": "fairkit",
                  "linux": {"game_exe": str(game_exe), "builds_dir": str(builds), "proton": str(proton)}}
        cfg_path = kit / "universal" / "config.linux.json"
        cfg_path.write_text(json.dumps(config), encoding="utf-8")
        with mock.patch.object(sys, "platform", "linux"), \
                mock.patch.object(fairkit_mode, "platform_key", return_value="linux"), \
                mock.patch.object(linux_run, "layer_files", return_value=[1]), \
                mock.patch.object(linux_run.shutil, "which", return_value="xdotool"), \
                mock.patch.dict(os.environ, {"DISPLAY": ":0"}), \
                contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaises(SystemExit) as ok_exit:
                fairkit_mode.run_queue(config, cfg_path, "", "beta", check=True)
            self.assertEqual(ok_exit.exception.code, 0)
            check_data = json.loads((kit / "results" / "linux-check.json").read_text(encoding="utf-8"))
            checked_builds = [c["what"] for c in check_data["checks"] if c["what"].startswith("Build ")]
            self.assertEqual(checked_builds, ["Build beta"])
            with self.assertRaises(SystemExit) as bad_exit:
                fairkit_mode.run_queue(config, cfg_path, "", "nonexistent", check=True)
            self.assertIn("no queue entry named 'nonexistent'", str(bad_exit.exception))


class Rerun(Folder):
    def test_an_old_out_of_memory_stop_is_not_kept(self):
        run = self.dir / "a-ss"
        run.mkdir()
        for name in ("OUT-OF-MEMORY.json", "prologue-warm.OOM-KILL.txt", "fair.json"):
            (run / name).write_text("{}")
        with self.assertRaises(SystemExit):  # no passes to run: it ends right after the folder is prepared
            fairkit_mode._execute_suite({}, self.dir, self.dir, self.dir, "a-ss", "", [], dt.datetime.now())
        self.assertEqual([p.name for p in run.iterdir()], ["fair.json"])


class Zip(Folder):
    def test_no_personal_paths_saves_or_dumps(self):
        run = self.dir / "results" / "a-ss"
        (run / "data_city").mkdir(parents=True)
        (run / "data_city" / "save.bin").write_text("save")
        (run / "game.dmp").write_text("dump")
        (run / "a.game.log").write_text(
            "open Z:\\home\\someone\\games\\x.exe\nopen /home/someone/games\njson \"Z:\\\\home\\\\someone\\\\k\"\n"
            "C:\\Users\\Someone\\file C:\\users\\steamuser\\ok\n")
        with mock.patch.dict(os.environ, {"USERNAME": "someone", "USER": "someone"}):
            fairkit_mode.build_zip(run, self.dir / "a.zip", {}, [run / "a.game.log"], folders={self.dir: "<KIT>"})
        with zipfile.ZipFile(self.dir / "a.zip") as archive:
            self.assertEqual(sorted(archive.namelist()), ["a.game.log", "game-logs/a-ss_a.game.log"])
            text = archive.read("a.game.log").decode()
        self.assertNotIn("someone", text.lower())
        self.assertIn("steamuser", text)

    def test_a_zip_over_the_limit_is_removed(self):
        run = self.dir / "a-ss"
        run.mkdir()
        (run / "noise.bin").write_bytes(os.urandom(2 << 20))
        with self.assertRaises(RuntimeError):
            fairkit_mode.build_zip(run, self.dir / "a.zip", {}, [], limit_mb=1)
        self.assertFalse((self.dir / "a.zip").exists())


GAME = '''
import os, sys, time
if "preload" in sys.argv: print("prepared"); raise SystemExit
print("fake game", flush=True)
low = open(os.path.join(os.environ["TEST_DATA"], "sub", "settings.ini")).read().count("rt_dynamic_shadows = off")
print(os.environ["TEST_LOW" if low else "TEST_READBACK"], flush=True)
folder = next(x.split("=", 1)[1] for x in os.environ["MANGOHUD_CONFIG"].split(",") if x.startswith("output_folder"))
began = time.monotonic()
with open(os.path.join(folder, "fake_1.csv"), "w") as log:
    log.write("os,cpu\\nLinux,x\\nfps,frametime,elapsed\\n")
    while time.monotonic() - began < 60:
        time.sleep(0.02)
        log.write(f"50,20.0,{int((time.monotonic() - began) * 1e9)}\\n"); log.flush()
'''


class FullQueue(Folder):
    """All of queue mode on "Linux" with a stand-in game: launch, six passes, frame times, verdict, ZIP."""

    def test_queue_run(self):
        kit, builds = self.dir / "kit", self.dir / "builds"
        for name in ("prologue", "openworld", "city"):
            (kit / "saves" / name / "sub").mkdir(parents=True)
        import shutil
        shutil.copytree(KIT / "fair", kit / "fair")
        (kit / "universal").mkdir()
        (kit / "queue.txt").write_text("# no Setup here: the build comes from build-info\n")
        (builds / "build-info").mkdir(parents=True)
        (builds / "build-info" / "fake.json").write_text(json.dumps(
            {"family": "larp", "envPrefix": "LARP", "prefixes": ["LARP"], "runExe": "fake.exe", "launcher": "auto",
             "prep": "preload", "rayTracing": "larp-ini"}))
        (builds / "fake-run").mkdir()
        (builds / "fake-run" / "fake.exe").write_text("")
        proton = self.dir / "Proton T" / "proton"
        proton.parent.mkdir()
        proton.write_text("")
        (proton.parent / "version").write_text("1 proton-test\n")
        (self.dir / "game").mkdir()
        game_exe = self.dir / "game" / "g.exe"
        game_exe.write_text("")
        script = self.dir / "fake_game.py"
        script.write_text(GAME)
        config = {"output_profile": "fairkit", "queue_warm_seconds": 2, "queue_measured_seconds": 3,
                  "queue_rtoff_seconds": 2, "memory_interval_seconds": 1,
                  "linux": {"game_exe": str(game_exe), "builds_dir": str(builds), "proton": str(proton),
                            "consoles": ["series-s"]}}
        path = kit / "universal" / "config.linux.json"
        path.write_text(json.dumps(config))

        def shot(target, _window):
            from PIL import Image
            Image.new("RGB", (64, 36), (120, 120, 120)).save(target)
            return True

        out = kit / "results" / "fake-ss"
        real_pass = fairkit_mode.run_pass

        def one_pass(entry, *rest):
            entry["environment"]["TEST_DATA"] = entry["save_target"]
            entry["screenshot_interval_seconds"] = 1
            entry["code_overlay"] = False
            entry["stand_in_pad"] = False
            entry["track_process_name"] = pathlib.Path(sys.executable).name
            summary = real_pass(entry, *rest)
            shot(out / f"shots_{entry['tag']}" / "s01.png", None)       # the passes end before the first one at 5 s
            return summary

        command = lambda self, *arguments: [sys.executable, str(script), *arguments]
        output = io.StringIO()
        with mock.patch.object(sys, "platform", "linux"), \
                mock.patch.object(fairkit_mode, "platform_key", return_value="linux"), \
                mock.patch.object(linux_run.Launch, "command", command), \
                mock.patch.object(linux_run, "layer_files", return_value=[1]), \
                mock.patch.object(linux_run.shutil, "which", return_value="xdotool"), \
                mock.patch.object(fairkit_mode, "capture_shot", shot), \
                mock.patch.object(fairkit_mode, "run_pass", one_pass), \
                mock.patch.dict(os.environ, {
                    "UFK_FAKE_TITLE": "60 fps 4000 draws", "DISPLAY": ":0", "TEST_READBACK": readback().strip(),
                    "TEST_LOW": readback(low=True).strip(), "DXVK_FRAME_RATE": "30", "LARP_UPSCALER": "tester"}), \
                contextlib.redirect_stdout(output):
            code = fairkit_mode.run_queue(config, path, "", None)
        self.assertEqual(code, 0, output.getvalue())
        self.assertTrue((out / "gate_receipt.json").is_file(), output.getvalue()[-4000:])
        receipt = json.loads((out / "gate_receipt.json").read_text())
        self.assertEqual(receipt["overall"], "PASS", json.dumps(receipt, indent=1) + output.getvalue()[-3000:])
        rows = json.loads((out / "run_summary.json").read_text())["passes"]
        self.assertEqual([row["pass"] for row in rows], ["prologue-warm", "openworld-warm", "prologue", "openworld",
                                                         "openworld-rtoff", "city"])
        self.assertTrue(all(row["totalFrames"] > 20 and row["frameTimeSource"].startswith("mangohud") for row in rows), rows)
        self.assertFalse((kit / "results" / "fake-sx").exists())
        info = json.loads((kit / "results" / "run-info.json").read_text())
        self.assertEqual((info["platform"], info["linux"]["proton"], info["linux"]["removedVariables"]),
                         ("linux-proton", "1 proton-test", ["DXVK_FRAME_RATE"]))
        self.assertIn(f"FAIRBENCH_ZIP={kit / 'zips' / 'fake-ss.zip'}", output.getvalue())
        with zipfile.ZipFile(kit / "zips" / "fake-ss.zip") as archive:
            names = archive.namelist()
        for name in ("gate_receipt.json", "fair.json", "run_summary.json", "city.frames.csv", "build-info.json"):
            self.assertIn(name, names)
        self.assertFalse([n for n in names if n.startswith(("data_", "mangohud_"))])


if __name__ == "__main__":
    unittest.main()
