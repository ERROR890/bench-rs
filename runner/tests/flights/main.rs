// SPDX-License-Identifier: GPL-3.0-only
//! The starter and the DLL against the dummy: a real process, a real
//! CreateRemoteThread, a real table swap. No game and no PresentMon is
//! involved, and no key is sent to the desktop. The tests run side by side.

mod bench;
mod launched;
mod recordings;
mod tracks;

use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use runner_camera::flight::Phase;
use runner_camera::route::Route;
use runner_camera::shared::fault;
use runner_camera::starter::finish::windows_error_report;
use runner_camera::starter::game::{self, DLL_NAME, Game, Image, Target};
use runner_camera::starter::look;
use runner_camera::starter::result::Status;
use runner_camera::starter::run::{Task, Times, params};
use serde_json::Value;

use bench::{ROUTE, SHORT, Test, dll, dummy};

/// The whole way: start screens that need Enter twice, 2 s of flight above
/// the city, black, the world, the route, the end.
#[test]
fn a_flight_from_the_start_screens_to_the_result() {
    let mut t = Test::new("whole", &["enter=2", "fly=2"]);
    t.times.timing.ready_s = 3.0;
    let f = t.fly();
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    f.says(&[
        "first seen: image",
        "the game's window was not in front: asking Windows to bring it there",
        "Enter pressed (1), the game's window is in front",
        "Enter pressed (2), the game's window is in front",
        "first seen: player",
        "the world runs: no more key presses, 2 were sent",
        "the world has run steadily",
        "DLL loaded",
        "so loading is not over",
        "the world is ready",
        "PresentMon captures",
        "flying short for 3 s",
        "warning: PresentMon requires elevated privilege",
        "camera given back, entries restored",
        "asking the game to close",
        "sky before the flight: 18:4",
    ]);
    // Nothing was put before the picture was there, and the captured frames
    // and the camera are on one clock.
    let log = f.log();
    assert!(log.looks[0].apart() > 100.0, "the DLL came after the flight");
    assert_eq!(log.phases.iter().map(|p| p.0).collect::<Vec<_>>(), Phase::FLIGHT);
    assert_eq!(log.weathers.len(), 3);
    let c = &f.report.capture;
    assert!((170..190).contains(&c.frames.unwrap()), "{c:?}");
    assert!((c.fps.unwrap() - 60.0).abs() < 0.1 && c.gpu_busy_p95_ms == Some(8.5));
    assert_eq!((c.runtime.as_deref(), f.report.camera.samples), (Some("Other"), Some(3)));
    assert_eq!(f.report.camera.lag_frames, Some(1));
    // What the caller was told.
    assert_eq!(f.phases(), ["starting", "loading", "moving", "route", "closing"]);
    let far = |p: &Value| p["progress"].as_f64().unwrap();
    let (route, rest): (Vec<_>, Vec<_>) = f.progress.iter().partition(|p| p["phase"] == "route");
    assert!(rest.iter().all(|p| far(p) == f64::from(p["phase"] == "closing")));
    let route: Vec<f64> = route.into_iter().map(far).collect();
    assert!(route.len() > 3 && route.is_sorted() && route.last() == Some(&1.0), "{route:?}");
}

#[test]
fn the_lag_is_measured_in_each_flight() {
    let f = Test::new("lag", &["lag=3"]).fly();
    f.ends(0, Status::Ok, "");
    assert_eq!(f.report.camera.lag_frames, Some(3));
    f.all_given_back();
}

#[test]
fn start_screens_that_nobody_passes_are_a_clear_failure() {
    // Windows does not let the game's window come to the front.
    let mut t = Test::new("behind", &["enter=1"]);
    t.desktop.helps = false;
    t.times.world_limit_s = 3.0;
    let f = t.fly();
    f.ends(1, Status::Failed, "still missing: a player. Enter was never pressed");
    f.ends(1, Status::Failed, "the game's window was not in front");
    assert_eq!(f.report.game_exit_code, Some(0));
    assert!(!std::fs::read_to_string(f.out.join("game-stdout.txt")).unwrap().contains("Enter"));
    // It comes to the front, but Enter does not help.
    let mut t = Test::new("deaf", &["enter=99"]);
    t.times.world_limit_s = 3.0;
    let f = t.fly();
    f.ends(1, Status::Failed, "the game world was not reached within 3 s");
    f.ends(1, Status::Failed, "Enter was pressed ");
    assert!(!f.notes.contains("DLL loaded"));
}

#[test]
fn loading_that_does_not_end_fails_and_says_why() {
    let mut t = Test::new("loading", &["fly=600"]);
    t.times.ready_limit_s = 2.0;
    let f = t.fly();
    f.ends(1, Status::Failed, "loading was not over within 2 s. Still waiting: ");
    f.ends(1, Status::Failed, "m from the player, so loading is not over");
    assert_eq!(f.report.game_exit_code, Some(0));
    let log = f.log();
    assert_eq!(log.phases.iter().map(|p| p.0).collect::<Vec<_>>(), [Phase::Return]);
    assert!(log.frames.iter().all(|f| f.write.is_none()));
    assert_eq!(f.report.capture.frames, None);
}

#[test]
fn stop_gives_everything_back() {
    let t = Test::new("stop", &[]);
    let f = std::thread::scope(|s| {
        s.spawn(|| {
            // In the middle of the route.
            let from = Instant::now();
            let on_route = || {
                let text = std::fs::read_to_string(t.out.join("camera.log")).unwrap_or_default();
                text.contains("\nP 4 ")
            };
            while !on_route() && from.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(50));
            }
            t.stop.store(true, SeqCst);
        });
        t.fly()
    });
    f.ends(3, Status::Stopped, "stopped by the caller");
    f.all_given_back();
    assert_eq!(f.report.capture.frames, None);
}

/// Right after the start there is no window that could be asked to close.
#[test]
fn a_stop_right_at_the_start_waits_for_the_window() {
    let t = Test::new("at-once", &["window=1500"]);
    t.stop.store(true, SeqCst);
    let f = t.fly();
    f.ends(3, Status::Stopped, "stopped by the caller");
    assert_eq!(f.report.game_exit_code, Some(0));
}

/// The dummy checks that nothing is changed for a weather it does not have.
#[test]
fn an_unknown_weather_fails_with_the_ones_that_the_title_has() {
    let mut t = Test::new("weather", &[]);
    t.route = ROUTE.replace("CLEAR", "MIST_OF_TEST");
    let f = t.fly();
    f.ends(1, Status::Failed, "the title has no such weather, MIST_OF_TEST");
    f.ends(1, Status::Failed, "it has: 0x00000055, RAIN (0x54a69840), 0x12345678");
    assert_eq!(f.report.game_exit_code, Some(0));
    assert!(f.log().frames.iter().all(|f| f.write.is_none()));
}

#[test]
fn a_weather_that_the_title_takes_back_fails() {
    let f = Test::new("sky", &["sky=200"]).fly();
    f.ends(1, Status::Failed, "the weather was not held: from 0x12345678 to RAIN");
}

#[test]
fn a_camera_that_sticks_or_is_taken_fails() {
    std::thread::scope(|s| {
        // About 170 puts at 60 per second come before the route.
        s.spawn(|| Test::new("stick", &["stick=230"]).fly().ends(1, Status::Failed, "error of"));
        s.spawn(|| {
            let f = Test::new("taken", &["taken=230"]).fly();
            f.ends(1, Status::Failed, "took the camera back");
        });
    });
}

#[test]
fn a_capture_that_fails_fails_the_flight() {
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut t = Test::new("denied", &[]);
            t.capture = "denied";
            let f = t.fly();
            f.ends(1, Status::Failed, "PresentMon ended by itself with exit code 6: error: failed");
            f.all_given_back();
        });
        s.spawn(|| {
            let mut t = Test::new("half", &[]);
            t.capture = "half";
            let f = t.fly();
            assert_eq!((f.code, f.report.status), (1, Status::Failed));
            f.says(&["failed: the capture "]);
            f.all_given_back();
        });
    });
}

#[test]
fn a_wrong_entry_stops_before_the_dll_is_loaded() {
    let f = Test::new("entry", &["entry=bad"]).fly();
    f.ends(1, Status::Failed, "instead of the script routine");
    assert!(!f.notes.contains("DLL loaded"));
}

#[test]
fn another_exit_code_fails() {
    let f = Test::new("exit", &["exit=3"]).fly();
    f.ends(1, Status::Failed, "exit code is 0x3 instead of 0");
    assert_eq!(f.report.game_exit_code, Some(3));
}

#[test]
fn a_camera_that_cant_be_given_back_fails() {
    // The scripts stop for good, as in a pause menu.
    let mut t = Test::new("pause", &["pause=100"]);
    t.times.steady_limit_s = 2.0;
    let f = t.fly();
    assert_eq!((f.code, f.report.status), (1, Status::Failed));
    f.says(&["failed: the DLL reports: the camera was not given back"]);
}

#[test]
fn a_crash_is_not_judged() {
    std::thread::scope(|s| {
        s.spawn(|| {
            let f = Test::new("inside", &["inside=100"]).fly();
            f.ends(4, Status::NotJudged, "suspected ours: our DLL is in the stack");
            f.says(&[&format!("access violation at {DLL_NAME}+0x")]);
        });
        s.spawn(|| {
            let f = Test::new("early", &["outside=20"]).fly();
            f.ends(4, Status::NotJudged, "our DLL was not loaded");
            assert_eq!(f.report.game_exit_code, Some(0xC000_0005));
        });
        s.spawn(|| {
            let f = Test::new("outside", &["outside=240"]).fly();
            f.ends(4, Status::NotJudged, "is not in the stack");
            f.says(&["write 0x0"]);
        });
    });
}

/// A runner that was killed shows no sign of life any more. The DLL gives
/// everything back by itself, and the game runs on.
#[test]
fn a_killed_runner_leaves_nothing_behind() {
    let out = Test::new("killed", &[]).out;
    let target = Target { exe: dummy().into(), args: vec![], env: vec![], image: Image::Printed };
    let mut dummy = Game::start(&target, &out).unwrap();
    let within_10_s = |what: &str, done: &mut dyn FnMut() -> bool| {
        let from = Instant::now();
        while !done() {
            assert!(from.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut image = None;
    within_10_s("no image", &mut || {
        let printed = std::fs::read_to_string(out.join("game-stdout.txt")).unwrap();
        image = look::find_image(&dummy, Image::Printed, &printed).unwrap();
        image.is_some()
    });
    let image = image.unwrap();
    let section = game::Section::new().unwrap();
    section.keep_alive();
    let [start, stop] = game::exports(&dll()).unwrap();
    let loaded = dummy.load(&dll()).unwrap();
    let wait = Duration::from_secs(40);
    // Not started yet: stop says so.
    assert_eq!(dummy.call_dll("stop", &loaded, stop, &[], wait), Ok(fault::NOT_STARTED));
    let times = Times { heartbeat_ms: 1000, ..SHORT };
    let (route, theirs) = (Route::parse(ROUTE).unwrap(), dummy.give(&section).unwrap());
    let task = Task::Fly { route: &route, presentmon: &out, session: "" };
    let p = params(&task, theirs, image.base, &times, &out.join("camera.log")).unwrap();
    assert_eq!(dummy.call_dll("start", &loaded, start, &p, wait), Ok(0));
    assert!(look::entries(&dummy, &image).is_err());
    assert_eq!(dummy.call_dll("start", &loaded, start, &p, wait), Ok(2));
    let phase = || section.shared().phase.load(SeqCst);
    within_10_s("no flight", &mut || phase() > Phase::Load as u32);
    section.stop_beating();
    within_10_s("not restored", &mut || look::entries(&dummy, &image).is_ok());
    let bits = dummy.call_dll("stop", &loaded, stop, &[], wait).unwrap();
    assert_eq!(bits, fault::STARTER_GONE);
    assert_eq!(dummy.ended(), None);
    dummy.ask_to_close().unwrap();
    let mut code = None;
    within_10_s("not closed", &mut || {
        code = dummy.ended();
        code.is_some()
    });
    assert_eq!(code, Some(0));
}

/// The program itself refuses before anything is started, and still leaves a
/// result.
#[test]
fn a_refusal_has_a_result_too() {
    let out = Test::new("refused", &[]).out;
    let runner = |route: &str, out: &str| {
        let line = "fly --build none.exe --game none.exe --console series-s --prefix VICTORY_ \
                    --cache none --data none --route";
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_meridian-runner"));
        c.args(line.split_whitespace()).args([route, "--out", out]).output().unwrap()
    };
    let folder = out.display().to_string();
    let done = runner("no-such-route.json", &folder);
    assert_eq!(done.status.code(), Some(2));
    let said = String::from_utf8(done.stdout).unwrap();
    let lines: Vec<serde_json::Value> =
        said.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(
        (lines[0]["phase"].as_str(), lines[0]["progress"].as_f64()),
        (Some("starting"), Some(0.0))
    );
    assert_eq!(lines.last().unwrap()["phase"], "done");
    let result = std::fs::read_to_string(out.join("result.json")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        (result["status"].as_str(), result["console"].as_str()),
        (Some("failed"), Some("series-s"))
    );
    assert!(result["reason"].as_str().unwrap().starts_with("--route: "));
    assert!(result["game_exit_code"].is_null() && result["capture"]["fps"].is_null());
    assert!(std::fs::read_to_string(out.join("report.txt")).unwrap().contains("Refused"));
    // The folder is no longer empty, so nothing in it is touched again.
    let before = std::fs::read(out.join("report.txt")).unwrap();
    let again = runner("another.json", &folder);
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("is not empty"));
    assert_eq!(std::fs::read(out.join("report.txt")).unwrap(), before);
}

/// The question to the Windows event log is well formed. It names only this
/// test's own process, which has no entry.
#[test]
fn the_event_log_can_be_asked() {
    let said = windows_error_report(std::process::id(), Duration::from_secs(1));
    assert_eq!(said, Ok(String::new()));
}

/// Serialize CPU-busy compilation tests so parallel test processes do not
/// starve each other below 50 % of logical processors.
static COMPILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn compiling_shaders_longer_than_the_first_limit_still_reaches_the_world() {
    let _guard = COMPILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = Test::new("compile-ok", &["busy=3200"]);
    t.times.world_limit_s = 1.8;
    t.times.world_hard_limit_s = 25.0;
    t.times.compile_window_s = 0.3;
    t.times.compile_report_s = 0.6;
    let f = t.fly();
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    assert!(
        f.progress.iter().any(|p| {
            p["phase"] == "loading"
                && p["text"]
                    .as_str()
                    .is_some_and(|s| s.contains("compiling shaders") && s.contains("min"))
        }),
        "progress: {:?}",
        f.progress
    );
}

#[test]
fn idle_past_the_first_limit_fails_with_the_non_compiling_limit() {
    let mut t = Test::new("compile-idle-fail", &["enter=99"]);
    t.times.world_limit_s = 1.5;
    t.times.world_hard_limit_s = 25.0;
    let f = t.fly();
    f.ends(1, Status::Failed, "of non-compiling time");
    assert_eq!(f.report.game_exit_code, Some(0));
}

#[test]
fn compiling_past_the_hard_limit_fails_with_the_total_limit() {
    let _guard = COMPILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = Test::new("compile-hard-fail", &["busy=10000"]);
    t.times.world_limit_s = 1.8;
    t.times.world_hard_limit_s = 2.6;
    t.times.compile_window_s = 0.3;
    let f = t.fly();
    f.ends(1, Status::Failed, "total limit");
    assert_eq!(f.report.game_exit_code, Some(0));
}

#[test]
fn stop_while_compiling_shaders_ends_at_once() {
    let _guard = COMPILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = Test::new("compile-stop", &["busy=15000"]);
    t.times.world_limit_s = 1.8;
    t.times.world_hard_limit_s = 20.0;
    t.times.compile_window_s = 0.3;
    t.times.compile_report_s = 0.5;
    let from = Instant::now();
    let f = std::thread::scope(|s| {
        s.spawn(|| {
            let wait = Instant::now();
            while wait.elapsed() < Duration::from_secs(10) {
                let seen = t.told.lock().unwrap().iter().any(|p| {
                    p["phase"] == "loading"
                        && p["text"].as_str().is_some_and(|s| s.contains("compiling shaders"))
                });
                if seen {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            t.stop.store(true, SeqCst);
        });
        t.fly()
    });
    assert!(from.elapsed() < Duration::from_secs(12));
    f.ends(3, Status::Stopped, "stopped by the caller");
    assert_eq!(f.report.game_exit_code, Some(0));
}
