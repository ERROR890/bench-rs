//! Stands in for a build, the game and the flight DLL: writes what they would write. The tests in
//! `src-tauri/src/flight/e2e.rs` compile it with rustc, so it only uses the standard library.
//!
//! The durations of a flight come from the times in its events, so a pass is written at once, with times that are over.
//! FAKE_PORT_MODE says what happens.
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::{exit, Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

const SECOND: i64 = 1_000_000_000;
/// 100 FPS.
const FRAME: i64 = SECOND / 100;

#[link(name = "kernel32")]
extern "system" {
    fn QueryPerformanceCounter(ticks: *mut i64) -> i32;
    fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
}

fn now() -> i64 {
    let (mut ticks, mut frequency) = (0, 1);
    unsafe { QueryPerformanceCounter(&mut ticks); QueryPerformanceFrequency(&mut frequency); }
    (ticks as i128 * SECOND as i128 / frequency as i128) as i64
}

fn var(name: &str) -> String { std::env::var(name).unwrap_or_default() }

fn append(path: PathBuf, text: &str) { OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap(); }

fn run() -> PathBuf { var("BENCHMARK_RUN_DIR").into() }

fn event_by(pid: u32, kind: &str, name: &str, at: i64, more: &str) {
    let pid = if kind == "anchor" { format!(", \"pid\": {pid}, \"position\": [100.0, 0.0, 10.0]") } else { String::new() };
    append(run().join("scenario.jsonl"), &format!("{{\"event\": \"{kind}\", \"name\": \"{name}\", \"qpc_ticks\": {at}, \"qpc_hz\": {SECOND}{pid}{more}}}\n"));
}

fn event(kind: &str, name: &str, at: i64, more: &str) { event_by(std::process::id(), kind, name, at, more); }

fn frames(begin: i64, end: i64) {
    let path = PathBuf::from(var("BENCHMARK_FRAME_FILE"));
    let mut text = if path.exists() { String::new() } else { "qpc_ticks,qpc_hz,swap_chain\n".to_string() };
    let mut at = begin;
    while at < end { text += &format!("{at},{SECOND},0001\n"); at += FRAME; }
    append(path, &text);
}

fn wait_to_be_stopped() -> ! {
    sleep(Duration::from_secs(60));
    eprintln!("nobody stopped the game");
    exit(99)
}

fn again(mode: &str) -> Child {
    Command::new(std::env::current_exe().unwrap()).args(std::env::args().skip(1)).env("FAKE_PORT_MODE", mode).spawn().unwrap()
}

fn main() {
    let mode = var("FAKE_PORT_MODE");
    let mode = mode.as_str();
    println!("args: {:?}", std::env::args().skip(1).collect::<Vec<_>>());
    match mode {
        // A launcher in front of the engine: it waits for it, or ends once it runs.
        "launcher" => exit(again("complete").wait().unwrap().code().unwrap_or(1)),
        "launcher_exits" => { again("complete"); return; }
        "launcher_crashes" => { again("silent"); exit(5); }
        "helper" => wait_to_be_stopped(),
        "no_hook" => wait_to_be_stopped(),
        "build_refused" => { println!("virage: phase 3 wait: unexpected code, nothing patched (another build?)"); wait_to_be_stopped(); }
        "environment" => { for (name, value) in std::env::vars() { append(run().join("environment.txt"), &format!("{name}={value}\n")); } }
        _ => {}
    }
    let mut pid = std::process::id();
    if mode == "injected" {
        // The title runs in a child that does not load the DLL.
        pid = Command::new(std::env::args().nth(2).unwrap()).args(["-n", "60", "127.0.0.1"]).spawn().unwrap().id();
        let started = Instant::now();
        while !run().join("virage-loaded.txt").is_file() && started.elapsed().as_secs() < 20 { sleep(Duration::from_millis(10)); }
    } else {
        append(run().join("virage-loaded.txt"), "mapped-title call\n");
    }
    match mode {
        "silent" => wait_to_be_stopped(),
        "exits_early" => exit(-1073741819),
        "save_failed" => { println!("xgamesave: game save dir=C:/save: access denied"); wait_to_be_stopped(); }
        "own_log" => {
            let log = PathBuf::from(var("FAKE_PORT_LOG_FILE"));
            fs::write(&log, "the build's own log\n").unwrap();
            println!("MiniXS | Log: {}", log.display());
        }
        _ => {}
    }

    let passes: i64 = var("BENCHMARK_PASS_COUNT").parse().unwrap();
    let mut at = now() - 60 * SECOND;
    if mode == "restart" || mode == "restart_in_flight" {
        event("anchor", "player", at, "");
        event("pass", "1", at + 1, "");
        event("disturbed", "camera_off_route", at + 2, ", \"seconds\": 1.0, \"route_error_m\": 9.0, \"attempt\": 0");
        if mode == "restart_in_flight" {
            for (step, (kind, name)) in [("setup", "teleport"), ("phase", "warmup"), ("phase", "flight")].into_iter().enumerate() { event(kind, name, at + 3 + step as i64, ""); }
        }
        // The runner needs a moment to read them.
        sleep(Duration::from_millis(1500));
        // The DLL does this in each process that loads it.
        fs::write(run().join("scenario.jsonl"), "").unwrap();
        again("complete");
        exit(3);
    }
    // What an engine leaves behind when it crashes: a helper that stays.
    if mode == "crash_with_helper" { again("helper"); }
    event_by(pid, "anchor", "player", at, "");
    for pass in 1..=passes {
        let seconds: i64 = var(&format!("BENCHMARK_P{pass}_SCENARIO_SECONDS")).parse().unwrap();
        event("pass", &pass.to_string(), at + 1, "");
        event("setup", "teleport", at + 2, "");
        event("phase", "warmup", at + 3, "");
        let start = at + 4;
        event("phase", "flight", start, "");
        match mode {
            "crash" | "crash_with_helper" if pass == 2 => {
                sleep(Duration::from_millis(1500));
                exit(-1073741819);
            }
            "stall" => wait_to_be_stopped(),
            "scenario_error" => { event("error", "camera_not_on_route", start + 1, ""); wait_to_be_stopped(); }
            _ => {}
        }
        let quarter = seconds * SECOND / 4;
        let lost = |name: &str, at: i64, seconds: f64, attempt: i64| event("disturbed", name, at, &format!(", \"seconds\": {seconds}, \"route_error_m\": 80.0, \"attempt\": {attempt}"));
        if mode == "camera_lost" || mode == "camera_back" {
            // Off the route from 1 s into the flight, reported a second later.
            lost("camera_off_route", start + 2 * SECOND - 2, 1.0, 0);
            lost("camera_recovery", start + 2 * SECOND - 1, 1.0, 1);
        }
        if mode == "camera_back" { lost("camera_back", start + 5 * SECOND / 2, 1.5, 1); }
        if mode == "slowed" || mode == "slowed_long" {
            for step in 0..if mode == "slowed" { 2 } else { 4 } {
                event("disturbed", "camera_slowdown", start + (step + 1) * SECOND, &format!(", \"seconds\": 1.5, \"slowed_seconds\": 2.0, \"min_pace\": 0.{}, \"route_error_m\": 4.5", 4 - step.min(3)));
            }
        }
        // A freeze over the first checkpoint, which comes late by all of it.
        let gap = match mode { "hitch" => 3 * SECOND, "freeze" => 6 * SECOND, _ => 0 };
        if mode != "no_frames" {
            frames(start, start + quarter);
            frames(start + quarter + gap, start + 4 * quarter + gap);
        }
        for (step, name) in ["quarter", "half", "three_quarters"].into_iter().enumerate() {
            if !(mode == "skipped_event" && name == "half") { event("checkpoint", name, start + (step as i64 + 1) * quarter + gap, ""); }
        }
        at = start + 4 * quarter + gap;
        event("finish", "flyover", at, "");
    }
    if mode == "exits_after_the_last_pass" {
        // The game goes away before the session ends, in the middle of a line.
        append(var("BENCHMARK_FRAME_FILE").into(), &(at - 5).to_string());
        exit(9);
    }
    event("finish", "session", at + 1, "");
    wait_to_be_stopped()
}
