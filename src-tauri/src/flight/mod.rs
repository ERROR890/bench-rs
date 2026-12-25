//! Meridian's own flight program, for the tracks of VIrage: starts a build, loads the flight DLL (`flight/dll`) into the
//! game, follows it along the track and judges what it measured. It leaves a run folder with run.json (`schema` 2),
//! presents.csv, frames.csv and load.jsonl, as VIrage does.
//!
//! It runs as a process of its own (`meridian-cli.exe flight-worker`), so that Abort can end it with the game.
//!
//! Ported from VIrage (`flight/CREDITS.md`).
mod counters;
#[cfg(test)]
mod e2e;
mod frames;
mod game;
mod inject;
mod load;
mod pynum;
mod rules;
mod sample;
mod track;
mod tree;
mod worker;

use std::fmt::Write as _;
use std::io::Write;

use serde_json::{json, Value};

pub(crate) use crate::freecam::{hex, sha256_file};
pub(crate) use worker::{is_flying, main, Request};

/// The command of `meridian-cli.exe` that is one flight. Meridian starts it; it is not for the user.
pub(crate) const COMMAND: &str = "flight-worker";

/// The version in the results. Results of different versions are not compared, so it changes with anything that changes a
/// flight or its judgement.
pub(crate) const VERSION: &str = "0.1.0+meridian.1";
/// The release of the VIrage fork that this was ported from.
const PORTED_TAG: &str = "v0.1.0-dora.2";
const PORTED_COMMIT: &str = "e26ea6d64b5b32e3de90503101e089d4af48852c";
const UPSTREAM: &str = "0.7.3";

/// Why a flight has no result. The codes and their exit codes are those of VIrage: a published number keeps its meaning.
const EXIT_CODES: [(&str, i32); 17] = [("internal", 1), ("usage", 2), ("contaminated", 3), ("cancelled", 4), ("scenario_error", 10), ("startup_timeout", 11),
    ("scenario_timeout", 12), ("game_exited", 13), ("frames_stalled", 14), ("save_failed", 15), ("host_busy", 16), ("scenario_mismatch", 17),
    ("frame_data", 18), ("tooling", 19), ("hook_not_loaded", 20), ("run_invalid", 21), ("setup_failed", 22)];

type Outcome<T> = Result<T, Failure>;

/// A failure with a stable code; `details` go to `failure` in run.json.
#[derive(Debug, Clone)]
pub(crate) struct Failure {
    code: &'static str,
    message: String,
    details: Vec<(&'static str, Value)>,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self { Self { code, message: message.into(), details: Vec::new() } }

    fn with(mut self, key: &'static str, value: Value) -> Self {
        self.details.push((key, value));
        self
    }

    fn put_into(self, report: &mut Value) {
        report["status"] = json!("failed");
        report["reason"] = json!(self.message);
        report["failure"] = json!({"code": self.code});
        for (key, value) in self.details { report["failure"][key] = value; }
    }

    fn exit_code(&self) -> i32 { exit_code_of(self.code) }
}

fn invalid(message: impl Into<String>) -> Failure { Failure::new("usage", message) }

fn exit_code_of(code: &str) -> i32 { EXIT_CODES.iter().find(|(known, _)| *known == code).map_or(1, |(_, exit)| *exit) }

fn exit_code(report: &Value) -> i32 {
    match report["status"].as_str() {
        Some("complete") => 0,
        Some("failed") => exit_code_of(report["failure"]["code"].as_str().unwrap_or("internal")),
        status => exit_code_of(status.unwrap_or("internal")),
    }
}

fn failed(report: &Value) -> bool { report["status"] == "failed" || report["status"] == "cancelled" }

fn cleanup_error(report: &mut Value, message: String) {
    match report["cleanup_errors"].as_array_mut() { Some(list) => list.push(json!(message)), None => report["cleanup_errors"] = json!([message]) }
}

/// A line for the program that started this one. Nobody listening is no reason to end a flight.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// `value` as Python's `json.dumps` writes it: the digests over such texts are part of the results.
fn python_json(value: &Value) -> String {
    match value {
        Value::Array(list) => format!("[{}]", list.iter().map(python_json).collect::<Vec<_>>().join(", ")),
        other => {
            let mut ascii = String::new();
            for unit in other.to_string().encode_utf16() {
                match u8::try_from(unit) { Ok(byte) if byte.is_ascii() => ascii.push(char::from(byte)), _ => { let _ = write!(ascii, "\\u{unit:04x}"); } }
            }
            ascii
        }
    }
}

/// The clock of the frames and of the DLL's events.
fn qpc_ns() -> i64 {
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut ticks, mut frequency) = (0, 0);
    // SAFETY: both only write the number they are given. They cannot fail on the Windows versions Meridian runs on.
    unsafe {
        QueryPerformanceCounter(&mut ticks);
        QueryPerformanceFrequency(&mut frequency);
    }
    frames::nanoseconds(ticks, frequency.max(1))
}

fn processors() -> f64 {
    use windows_sys::Win32::System::Threading::{GetActiveProcessorCount, ALL_PROCESSOR_GROUPS};
    f64::from(unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_names_its_exit_code() {
        let mut report = json!({"status": "complete"});
        assert_eq!(exit_code(&report), 0);
        Failure::new("game_exited", "gone").with("game_exit_code", json!(5)).put_into(&mut report);
        assert_eq!((exit_code(&report), &report["failure"]), (13, &json!({"code": "game_exited", "game_exit_code": 5})));
        for (status, code) in [("contaminated", 3), ("cancelled", 4), ("recording", 1)] { assert_eq!(exit_code(&json!({"status": status})), code); }
        // Every code has its sentence for the user.
        assert!(EXIT_CODES.iter().all(|(_, code)| crate::freecam::explain_exit(*code).is_some()));
    }

    #[test]
    fn digests_are_over_the_text_python_writes() {
        assert_eq!(python_json(&json!([["settings.ini", "ab"], ["a\"\u{e9}\u{1F600}", 1]])), r#"[["settings.ini", "ab"], ["a\"\u00e9\ud83d\ude00", 1]]"#);
    }

    #[test]
    fn the_clock_runs() {
        let before = qpc_ns();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!((4_000_000..5_000_000_000).contains(&(qpc_ns() - before)));
        assert!(processors() >= 1.0);
    }
}
