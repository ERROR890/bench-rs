//! Whole flights with a program that stands in for the build (`flight/testdata/fake_port.rs`), and saved flights of real
//! games judged again.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use serde_json::{json, Value};

use super::rules::{self, Session, Step};
use super::worker::{fly, Limits, Request};
use super::frames;
use crate::build_repairs::ScratchFolder;

/// The compiled stand-in. It stays in the build folder, so it is only built when it changed.
static PORT: LazyLock<PathBuf> = LazyLock::new(|| {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../flight/testdata/fake_port.rs");
    let digest = &super::sha256_file(&source).unwrap()[..16];
    let folder = std::env::current_exe().unwrap().with_file_name(format!("fake-port-{digest}"));
    let port = folder.join("fake port.exe");
    if !port.is_file() {
        fs::create_dir_all(&folder).unwrap();
        let fresh = folder.join(format!("{}.exe", std::process::id()));
        let built = Command::new("rustc").args(["--edition", "2021", "-o"]).arg(&fresh).arg(&source).status().unwrap();
        assert!(built.success());
        let _ = fs::rename(&fresh, &port);
    }
    port
});

struct Flown {
    exit: i32,
    report: Value,
    run: PathBuf,
    _folder: ScratchFolder,
}

impl Flown {
    fn statuses(&self) -> Vec<&str> { self.report["passes"].as_array().unwrap().iter().map(|pass| pass["status"].as_str().unwrap()).collect() }

    /// The causes of the disturbances of the first pass, and whether each counts.
    fn disturbances(&self) -> Vec<(&str, bool)> {
        self.report["passes"][0]["disturbances"].as_array().unwrap().iter().map(|found| (found["cause"].as_str().unwrap(), found["contaminates"] == true)).collect()
    }
}

/// Flies the short track with the stand-in in this mode.
fn launch(mode: &str, change: impl FnOnce(&mut Request, &mut Limits, &Path) -> Vec<(&'static str, String)>) -> Flown {
    let folder = ScratchFolder::new(&format!("flight-{mode}")).unwrap();
    let at = |name: &str| folder.0.join(name);
    fs::create_dir_all(at("game folder")).unwrap();
    // The stand-in loads the DLL itself, so nothing in it may look like the title.
    fs::write(at("game folder").join("game.exe"), "MZ").unwrap();
    let mut request = Request { track: "test-track".into(), build: PORT.clone(), game: at("game folder").join("game.exe"), console: "series-s".into(), runs: at("runs"), cache: at("cache"),
        title_settings: None, prefixes: vec!["DEMO_".into()] };
    let mut limits = Limits { startup: Duration::from_secs(40), hook: Duration::from_secs(3), stall: Duration::from_secs(3), idle: false, environment: Vec::new() };
    let variables = change(&mut request, &mut limits, &folder.0);
    limits.environment = std::iter::once(("FAKE_PORT_MODE", mode.to_string())).chain(variables).collect();
    let exit = fly(&request, &limits).unwrap();
    let run = fs::read_dir(at("runs")).unwrap().next().unwrap().unwrap().path();
    let report: Value = serde_json::from_str(&fs::read_to_string(run.join("run.json")).unwrap()).unwrap();
    assert_eq!(report["id"], run.file_name().unwrap().to_string_lossy().as_ref());
    assert!(report["cleanup_errors"].is_null(), "{}", report["cleanup_errors"]);
    assert!(!run.join("run.tmp").exists() && !run.join("frames.tmp").exists());
    // Nothing of the game is left.
    for member in report["launch"]["process_tree"].as_array().into_iter().flatten() { assert_eq!(member["ended"], true, "{mode}: {member}"); }
    if let Ok(keep) = std::env::var("FLIGHT_KEEP") { fs::create_dir_all(&keep).and_then(|()| fs::copy(run.join("run.json"), Path::new(&keep).join(format!("{mode}.json")))).unwrap(); }
    Flown { exit, report, run, _folder: folder }
}

fn plain(mode: &str) -> Flown { launch(mode, |_, _, _| Vec::new()) }

#[test]
fn a_whole_flight_is_complete() {
    let flown = launch("complete", |request, _, folder| {
        let settings = folder.join("settings").join("7952987A");
        fs::create_dir_all(settings.join("storage").join("settings")).unwrap();
        fs::write(settings.join("settings.ini"), "[picture]\n").unwrap();
        fs::write(settings.join("storage").join("settings").join("settings.xml"), "<settings/>").unwrap();
        fs::write(settings.join("save.dat"), "a save").unwrap();
        request.title_settings = Some(settings);
        Vec::new()
    });
    let report = &flown.report;
    assert_eq!((flown.exit, &report["status"], flown.statuses()), (0, &json!("complete"), vec!["complete"; 2]), "{report:#}");
    assert_eq!((&report["schema"], &report["track"]["name"], &report["requested_seconds"]), (&json!(2), &json!("test-track"), &json!(16)));
    for pass in report["passes"].as_array().unwrap() {
        assert_eq!((&pass["disturbances"], &pass["summary"]["phases"].as_object().unwrap().len()), (&json!([]), &4));
        assert_eq!((&pass["summary"]["samples"], &pass["summary"]["frametime_p99_ms"]), (&json!(799), &json!(10.0)));
    }
    assert_eq!((&report["summary"]["fps_mean"], &report["summary"]["fps_mean_of_passes"]), (&json!(100.0), &json!(100.0)));
    assert_eq!((&report["launch"]["inject"], &report["launch"]["process_tree"].as_array().unwrap().len()), (&json!("port"), &1));
    // Meridian's own checks read these.
    assert_eq!((&report["build"]["virage_version"], &report["boot_dll_sha256"]), (&json!(super::VERSION), &report["build"]["virage_dll_sha256"]));
    assert_eq!(super::sha256_file(&flown.run.join("virage.dll")).unwrap(), report["boot_dll_sha256"].as_str().unwrap());
    assert_eq!(report["launch"]["args"], json!(["--console", "series-s"]));
    // The digest that Python's json.dumps gives, and no save.
    let data = flown.run.join("data").join("7952987A");
    assert!(data.join("storage").join("settings").join("settings.xml").is_file() && !data.join("save.dat").exists());
    let sha = |text: &str| super::hex(&<sha2::Sha256 as sha2::Digest>::digest(text));
    let storage = sha(&format!(r#"[["settings.xml", "{}"]]"#, sha("<settings/>")));
    assert_eq!(report["title_settings_sha256"], sha(&format!(r#"[["settings.ini", "{}"], ["storage/settings", "{storage}"]]"#, sha("[picture]\n"))));
    // What Meridian reads from the folder.
    let sha256: &str = Box::leak(report["track"]["sha256"].as_str().unwrap().to_string().into_boxed_str());
    let read = crate::freecam::read_report(&flown.run, &crate::freecam::Track { name: "test-track", sha256, zones: 2, label: "Test" }).unwrap();
    assert!(read.complete());
    let tool = crate::freecam::Tool { exe: "meridian-cli.exe".into(), version: Some(super::VERSION.into()), verified: true };
    let meta = crate::freecam::Meta { build: "Demo", console: crate::freecam::Console::S, fps_cap: 240, started_utc: "", tool: &tool, track: crate::freecam::Track::default_track() };
    let gate = crate::integrity::check_g0_virage(&crate::freecam::summary(&meta, None, Some(&read)), report);
    // The short track is no track of Meridian. Nothing else is wrong.
    assert!(gate.detail.split("; ").all(|reason| reason.contains("track 'virage-reference'")), "{}", gate.detail);
    assert_eq!((read.fps, read.frames, read.virage_version.as_deref()), (Some(100.0), 1598, Some(super::VERSION)));
    let frames = fs::read_to_string(flown.run.join("frames.csv")).unwrap();
    assert_eq!((frames.lines().count(), frames.lines().nth(2).unwrap().ends_with(",10.0,1,flight")), (1601, true));
}

#[test]
fn the_build_gets_its_settings_under_its_own_names() {
    let flown = launch("environment", |request, _, _| {
        request.prefixes = vec!["LARP_".into(), "DEMO_".into()];
        ["VICTORY_LOAD_DLLS", "LARP_INPUT_SCRIPT", "VICTORY_KEYS_FILE"].map(|name| (name, "left over".to_string())).to_vec()
    });
    let text = fs::read_to_string(flown.run.join("environment.txt")).unwrap();
    let set: BTreeMap<&str, &str> = text.lines().filter_map(|line| line.split_once('=')).collect();
    // The flight resolves its folders. The temporary folder can have a short name (`RUNNER~1`), as on GitHub.
    let run = crate::display_path(&flown.run.canonicalize().unwrap());
    for prefix in ["LARP_", "DEMO_", "VICTORY_"] {
        assert_eq!(set[format!("{prefix}DATA_DIR").as_str()], format!(r"{run}\data"), "{prefix}");
        assert!(set[format!("{prefix}GAME_DIR").as_str()].ends_with("game folder") && set[format!("{prefix}CACHE_DIR").as_str()].ends_with("cache"));
    }
    for name in ["LARP_LOAD_DLLS", "DEMO_LOAD_DLLS"] { assert_eq!(set[name], format!(r"{run}\virage.dll")); }
    for name in ["VICTORY_LOAD_DLLS", "KELVAROQ_LOAD_DLLS", "LARP_INPUT_SCRIPT", "VICTORY_KEYS_FILE"] { assert!(!set.contains_key(name), "{name}"); }
    for (name, value) in [("VIRAGE_FLIGHT", "1"), ("BENCHMARK_CAMERA_ONLY", "1"), ("BENCHMARK_BOOT_FALLBACK", "1"), ("BENCHMARK_PASS_COUNT", "2"), ("LARP_CONTROLS", "keyboard"),
        ("BENCHMARK_P2_SCENARIO_SECONDS", "8"), ("BENCHMARK_P1_FLIGHT_START", "100.0 0.0 10.0")] { assert_eq!(set[name], value, "{name}"); }
    assert_eq!(set["BENCHMARK_FRAME_FILE"], format!(r"{run}\presents.csv"));
    let log = fs::read_to_string(flown.run.join("victory.log")).unwrap();
    assert!(log.starts_with("args: [\"run\", ") && log.contains("game.exe\", \"--execute\", \"--console\", \"series-s\"]"), "{log}");
    assert_eq!(flown.report["status"], "complete");
}

#[test]
fn the_dll_goes_into_the_process_that_runs_the_title() {
    let flown = launch("injected", |request, _, _| {
        request.game = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("PING.EXE");
        Vec::new()
    });
    let launch = &flown.report["launch"];
    assert_eq!((&flown.report["status"], &launch["inject"]), (&json!("complete"), &json!("injected")), "{:#}", flown.report);
    assert_eq!((&launch["inject_targets"][0]["name"], &launch["inject_targets"][0]["how"]), (&json!("PING.EXE"), &json!("injected")));
    assert_eq!(fs::read_to_string(flown.run.join("virage-loaded.txt")).unwrap(), "load-time thread\n", "the DLL itself says so");
    assert_eq!(launch["ended_with_the_game"], json!([launch["inject_targets"][0]["pid"]]));
}

#[test]
fn a_failed_flight_says_why() {
    let cases = [("no_hook", 20, "hook_not_loaded"), ("build_refused", 22, "setup_failed"), ("exits_early", 13, "game_exited"), ("save_failed", 15, "save_failed"),
        ("scenario_error", 10, "scenario_error"), ("skipped_event", 17, "scenario_mismatch"), ("no_frames", 18, "frame_data"), ("restart_in_flight", 17, "scenario_mismatch"),
        ("launcher_crashes", 13, "game_exited")];
    std::thread::scope(|scope| {
        for (mode, exit, code) in cases {
            scope.spawn(move || {
                let flown = plain(mode);
                assert_eq!((flown.exit, &flown.report["status"], &flown.report["failure"]["code"]), (exit, &json!("failed"), &json!(code)), "{mode}: {:#}", flown.report);
                match mode {
                    "exits_early" => assert_eq!(flown.report["failure"]["game_exit_code"], 3221225477u32, "without a sign, as Windows gives it"),
                    "launcher_crashes" => assert_eq!(flown.report["failure"]["game_exit_code"], 5),
                    "scenario_error" => assert_eq!((flown.statuses(), &flown.report["failure"]["event"]), (vec!["failed", "not_run"], &json!("camera_not_on_route"))),
                    "save_failed" => assert_eq!(flown.report["save_failure"], "xgamesave: game save dir=C:/save: access denied"),
                    _ => {}
                }
            });
        }
    });
}

#[test]
fn a_flight_that_never_starts_times_out() {
    let flown = launch("silent", |_, limits, _| { limits.startup = Duration::from_secs(2); Vec::new() });
    assert_eq!((flown.exit, &flown.report["failure"]["code"]), (11, &json!("startup_timeout")));
    assert!(flown.report["reason"].as_str().unwrap().contains("waiting for the game to load"));
}

#[test]
fn a_crash_keeps_the_passes_before_it() {
    for mode in ["crash", "crash_with_helper"] {
        let flown = plain(mode);
        assert_eq!((flown.exit, flown.statuses()), (13, vec!["complete", "failed"]), "{mode}: {:#}", flown.report);
        assert_eq!(flown.report["failure"], json!({"code": "game_exited", "game_exit_code": 3221225477u32, "pass": 2}));
        assert_eq!(flown.report["passes"][0]["summary"]["samples"], 799);
        assert!(flown.run.join("frames.csv").is_file());
    }
}

#[test]
fn a_game_that_stands_still_is_ended() {
    let flown = plain("stall");
    assert_eq!((flown.exit, &flown.report["failure"]["code"], flown.statuses()), (14, &json!("frames_stalled"), vec!["failed", "not_run"]));
}

#[test]
fn an_exit_after_the_last_pass_keeps_all_passes() {
    let flown = plain("exits_after_the_last_pass");
    assert_eq!((flown.exit, &flown.report["failure"]["code"], flown.statuses()), (13, &json!("game_exited"), vec!["complete"; 2]));
    assert_eq!(flown.report["passes"][1]["summary"]["samples"], 799, "the torn last line is not read");
}

#[test]
fn an_engine_behind_a_launcher_and_one_that_starts_again_both_fly() {
    for (mode, processes) in [("launcher", 2), ("launcher_exits", 2), ("restart", 2)] {
        let flown = plain(mode);
        assert_eq!((flown.exit, flown.statuses()), (0, vec!["complete"; 2]), "{mode}: {:#}", flown.report);
        assert_eq!(flown.report["launch"]["process_tree"].as_array().unwrap().len(), processes, "{mode}");
        assert_eq!(flown.report["scenario"]["restarts"], if mode == "restart" { json!(1) } else { Value::Null });
        assert!(flown.report["passes"][0]["camera_events"].is_null());
    }
}

#[test]
fn a_disturbed_flight_goes_on() {
    let cases: [(&str, &[(&str, bool)]); 6] = [("camera_back", &[("camera_off_route", false)]), ("camera_lost", &[("camera_off_route", true)]),
        ("slowed", &[("camera_slowdown", false)]), ("slowed_long", &[("camera_slowdown", true)]),
        ("hitch", &[("phase_timing", false), ("frame_gap", false)]), ("freeze", &[("phase_timing", true), ("frame_gap", true)])];
    std::thread::scope(|scope| {
        for (mode, found) in cases {
            scope.spawn(move || {
                let flown = plain(mode);
                let counts = found.iter().any(|(_, contaminates)| *contaminates);
                assert_eq!(flown.disturbances(), found, "{mode}");
                assert_eq!((flown.exit, flown.statuses()), if counts { (3, vec!["contaminated"; 2]) } else { (0, vec!["complete"; 2]) }, "{mode}");
            });
        }
    });
}

#[test]
fn the_log_of_the_build_is_kept() {
    let flown = launch("own_log", |_, _, folder| vec![("FAKE_PORT_LOG_FILE", folder.join("own.log").to_string_lossy().into_owned())]);
    assert_eq!((&flown.report["launch"]["port_log"], fs::read_to_string(flown.run.join("own.log")).unwrap().as_str()), (&json!("own.log"), "the build's own log\n"));
}

#[test]
fn a_flight_that_cannot_start_leaves_no_folder() {
    let folder = ScratchFolder::new("flight-refused").unwrap();
    fs::create_dir_all(&folder.0).unwrap();
    let game = folder.0.join("game.exe");
    fs::write(&game, "MZ").unwrap();
    let good = Request { track: "test-track".into(), build: game.clone(), game: game.clone(), console: "series-s".into(), runs: folder.0.join("GAME").join("runs"), cache: "cache".into(), title_settings: None, prefixes: vec![] };
    for (request, said) in [(Request { track: "zones/fast-drive".into(), ..good.clone() }, "Unknown track"), (Request { build: folder.0.join("none.exe"), ..good.clone() }, "Cannot find"),
        (Request { game: folder.0.clone(), ..good.clone() }, "Expected a file"), (good.clone(), "must be outside")] {
        let failure = fly(&request, &Limits::default()).unwrap_err();
        assert!(failure.message.contains(said) && failure.exit_code() == 2, "{failure:?}");
        assert!(fs::read_dir(&request.runs).map_or(true, |mut runs| runs.next().is_none()));
    }
}

/// Judges the saved flights below the folders in FLIGHT_REPLAY (separated by `;`) again and compares everything with what
/// VIrage's Python runner wrote then.
#[test]
#[ignore = "needs saved flights: FLIGHT_REPLAY=<folder;folder>"]
fn saved_flights_are_judged_as_before() {
    let folders = std::env::var("FLIGHT_REPLAY").expect("FLIGHT_REPLAY names the folders");
    let runs: Vec<PathBuf> = folders.split(';').flat_map(|folder| walkdir::WalkDir::new(folder).max_depth(5)).filter_map(Result::ok)
        .filter(|entry| entry.file_name() == "scenario.jsonl").map(|entry| entry.path().parent().unwrap().to_path_buf()).collect();
    let mut wrong = 0;
    for run in &runs {
        let differences = replay(run);
        println!("{} {}: {}", if differences.is_empty() { "same" } else { "DIFFERENT" }, run.display(), differences.join("; "));
        wrong += usize::from(!differences.is_empty());
    }
    assert!(!runs.is_empty());
    assert_eq!(wrong, 0, "of {} flights", runs.len());
}

fn replay(run: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(run.join("run.json")) else { return vec!["no run.json".into()] };
    let before: Value = serde_json::from_str(&text).unwrap();
    let samples: Vec<Value> = fs::read_to_string(run.join("load.jsonl")).unwrap_or_default().lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    let mut report = json!({"status": "starting", "scenario": {"events": []}, "passes": before["passes"]});
    for pass in report["passes"].as_array_mut().unwrap() {
        let pass = pass.as_object_mut().unwrap();
        for written in ["camera_events", "camera_slowdown", "disturbances", "summary", "capture_start_qpc_ns", "capture_end_qpc_ns"] { pass.remove(written); }
        pass.insert("status".into(), json!("not_run"));
        pass.insert("events".into(), json!([]));
    }
    let mut session = Session::new(before["passes"].as_array().unwrap().iter().map(|pass| pass["requested_seconds"].as_i64().unwrap()).collect());
    let events = fs::read_to_string(run.join("scenario.jsonl")).unwrap();
    let mut finished = false;
    for line in session.new_lines(&events, &mut report).unwrap() {
        match session.feed(line, &mut report, &samples) {
            Ok(step) => finished = step == Step::Finished,
            Err(failure) => { failure.put_into(&mut report); break; }
        }
    }
    if finished {
        let disturbed = report["passes"].as_array().unwrap().iter().any(|pass| pass["status"] == "contaminated");
        report["status"] = json!(if disturbed { "contaminated" } else { "complete" });
    } else if report["status"] != "failed" {
        // What the runner itself saw: an exit or a freeze.
        (report["status"], report["reason"], report["failure"]) = (before["status"].clone(), before["reason"].clone(), before["failure"].clone());
    }
    let stopped = before["passes"].as_array().unwrap().iter().filter_map(|pass| pass["capture_end_qpc_ns"].as_i64()).max().unwrap_or(0);
    rules::stop_running_pass(&mut report, stopped);
    let windows = rules::windows(&report);
    let folder = ScratchFolder::new("flight-replay").unwrap();
    fs::create_dir_all(&folder.0).unwrap();
    let output = folder.0.join("frames.csv");
    if !windows.is_empty() {
        let summary = frames::capture(&run.join("presents.csv"), &output, &windows).unwrap();
        rules::take_summary(&mut report, summary);
    }
    let mut differences = Vec::new();
    for key in ["status", "reason", "failure", "passes", "summary", "capture_start_qpc_ns"] { compare(key, &before[key], &report[key], &mut differences); }
    if fs::read(run.join("frames.csv")).ok() != fs::read(&output).ok() { differences.push("frames.csv".into()); }
    differences
}

fn compare(at: &str, before: &Value, after: &Value, differences: &mut Vec<String>) {
    match (before, after) {
        (Value::Object(old), Value::Object(new)) => {
            for key in old.keys().chain(new.keys().filter(|key| !old.contains_key(*key))) { compare(&format!("{at}.{key}"), &before[key], &after[key], differences); }
        }
        (Value::Array(old), Value::Array(new)) if old.len() == new.len() => for (index, (old, new)) in old.iter().zip(new).enumerate() { compare(&format!("{at}[{index}]"), old, new, differences); },
        // 6 and 6.0 are the same.
        (Value::Number(old), Value::Number(new)) if old.as_f64() == new.as_f64() => {}
        _ if before == after => {}
        _ => differences.push(format!("{at}: {before} -> {after}")),
    }
}
