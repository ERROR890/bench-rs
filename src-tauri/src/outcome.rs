//! Run outcomes for results rows, failed runs and freecam flights.
//!
//! Pure module: serde_json values in, one outcome object out, no file
//! access. The outcome shape is {"code", "label", "reason"} as the page
//! contract defines it. The lead wires these into the row builders.

use serde_json::{json, Value};

/// Phrases that mark a stop by a memory or disk watchdog. Matched without
/// regard to case against the row's text fields. A game that itself ran out of
/// memory is a crash, not a watchdog stop, so plain "out of memory" is no match.
const WATCHDOG_PHRASES: &[&str] = &[
    "memory guard",
    "disk guard",
    "by the memory watchdog",
    "watchdog stop",
    "watchdog_stop",
    "ran the pc out of memory",
    "of memory free",
    "stopped by dora bench",
];

/// Phrases that mark a pass without frames or lost ETW events.
const NO_FRAME_PHRASES: &[&str] = &[
    "no frame times",
    "no frame data",
    "no frame row",
    "presentmon recorded nothing",
    "lost etw",
    "etw lost",
    "etw events",
];

/// Phrases that mark a cancelled run or flight.
const CANCEL_PHRASES: &[&str] = &["cancel"];

/// Phrases in stop fields that mark a failed or crashed run.
const FAIL_PHRASES: &[&str] = &["fail", "crash", "device removed", "unhandled", "contaminat"];

/// The outcome object the page contract defines.
fn outcome(code: &str, reason: &str) -> Value {
    let label = match code {
        "ok" => "Completed",
        "warnings" => "Completed, check failed",
        "busy" => "Completed, PC was busy",
        "marked" => "Completed, not comparable",
        "watchdog" => "Watchdog Stop",
        "no_frames" => "No Frame Data / ETW Lost",
        "cancelled" => "Cancelled",
        "failed" => "Failed",
        _ => "Unknown",
    };
    // One plain sentence: keep the first line only.
    let reason = reason.lines().next().unwrap_or("").trim();
    json!({ "code": code, "label": label, "reason": reason })
}

/// Collect the string values worth scanning, keeping their original case.
/// Objects are looked at for the usual reason and message keys, plus the
/// watchdog blobs the lead may pass (OUT-OF-MEMORY.json style).
fn collect_texts(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let text = text.trim();
            if !text.is_empty() {
                out.push(text.to_string());
            }
        }
        Value::Object(map) => {
            for key in ["reason", "console", "message", "detail", "title", "advice", "note"] {
                if let Some(inner) = map.get(key) {
                    collect_texts(inner, out);
                }
            }
            for key in ["watchdog", "outOfMemory", "guard"] {
                if let Some(inner) = map.get(key) {
                    collect_texts(inner, out);
                }
            }
        }
        _ => {}
    }
}

/// Texts from the named row fields, in field order.
fn row_texts(row: &Value, keys: &[&str]) -> Vec<String> {
    let mut texts = Vec::new();
    for key in keys {
        if let Some(value) = row.get(key) {
            collect_texts(value, &mut texts);
        }
    }
    texts
}

/// The first text that contains any phrase, original case kept.
fn matched_reason(texts: &[String], phrases: &[&str]) -> Option<String> {
    texts.iter().find_map(|text| {
        let lowered = text.to_lowercase();
        phrases
            .iter()
            .find(|phrase| lowered.contains(**phrase))
            .map(|_| text.clone())
    })
}

/// A non-empty trimmed string field, if present.
fn text_field(row: &Value, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// A non-empty trimmed string field of a nested object, if present.
fn nested_text(row: &Value, parent: &str, key: &str) -> Option<String> {
    row.get(parent)
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// True when the number field exists and is above zero.
fn positive_number(row: &Value, key: &str) -> bool {
    row.get(key)
        .and_then(Value::as_f64)
        .is_some_and(|number| number > 0.0)
}

/// True when a nested number field exists and is above zero.
fn nested_positive(row: &Value, parent: &str, key: &str) -> bool {
    row.get(parent)
        .and_then(|value| value.get(key))
        .and_then(Value::as_f64)
        .is_some_and(|number| number > 0.0)
}

/// A HOLD on these gates only means that someone still has to look at them, as on the page.
fn waits_for_a_person(gate: &str, status: &str) -> bool {
    let gate = gate.replace(' ', "").to_uppercase();
    status.starts_with("hold") && matches!(gate.as_str(), "G2" | "G4" | "ITEM5")
}

/// The first gate that says HOLD, REJECT or FAIL, as a plain sentence.
/// Falls back to the overall gate verdict.
fn gate_warning(gates: Option<&Value>, overall: Option<&str>) -> Option<String> {
    if let Some(map) = gates.and_then(Value::as_object) {
        for (key, gate) in map {
            let status = gate
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let flagged =
                status.starts_with("hold") || status.starts_with("reject") || status.starts_with("fail");
            if flagged && !waits_for_a_person(key, &status) {
                let detail = gate.get("detail").and_then(Value::as_str).unwrap_or("").trim();
                let status = status.to_uppercase();
                return Some(if detail.is_empty() {
                    format!("Gate {key} says {status}.")
                } else {
                    format!("Gate {key} says {status}: {detail}")
                });
            }
        }
    }
    if let Some(overall) = overall.map(str::trim).filter(|text| !text.is_empty()) {
        let lowered = overall.to_lowercase();
        let gates_known = gates.and_then(Value::as_object).is_some_and(|map| !map.is_empty());
        if (lowered.starts_with("hold") && !gates_known) || lowered.starts_with("reject") {
            return Some(format!("Gate check says {}.", overall.to_uppercase()));
        }
    }
    None
}

/// Outcome for a row built by `result_run_entry` / `unavailable_run_entry`.
pub(crate) fn of_kit_run(row: &Value) -> Value {
    // Guard and frame facts may arrive as plain text fields or as watchdog
    // blobs the lead adds (OUT-OF-MEMORY.json, OOM-KILL markers, console
    // lines). Scan everything for those.
    let guard_texts = row_texts(
        row,
        &[
            "status",
            "reason",
            "detail",
            "note",
            "stopReason",
            "guardReason",
            "watchdogReason",
            "watchdog",
            "outOfMemory",
        ],
    );
    let guarded = row.get("watchdog").is_some_and(|value| !value.is_null());
    if let Some(reason) = matched_reason(&guard_texts, WATCHDOG_PHRASES)
        .or_else(|| guarded.then(|| "The memory watchdog stopped this run.".to_string()))
    {
        return outcome("watchdog", &reason);
    }
    if let Some(reason) = matched_reason(&guard_texts, NO_FRAME_PHRASES) {
        return outcome("no_frames", &reason);
    }
    // Cancel and fail signals stay away from gate detail text, so a
    // completed run whose gate detail mentions FAIL is not misread.
    let stop_texts = row_texts(row, &["status", "reason", "note", "stopReason"]);
    let stop_hit = |phrases: &[&str]| {
        stop_texts
            .iter()
            .any(|text| phrases.iter().any(|phrase| text.to_lowercase().contains(*phrase)))
    };
    let status = text_field(row, "status").unwrap_or_default();
    if stop_hit(CANCEL_PHRASES) {
        let reason = text_field(row, "reason")
            .or_else(|| text_field(row, "note"))
            .unwrap_or(status);
        return outcome("cancelled", &reason);
    }
    if stop_hit(FAIL_PHRASES) {
        let reason = text_field(row, "reason")
            .or_else(|| text_field(row, "note"))
            .unwrap_or(status);
        return outcome("failed", &reason);
    }
    let overall = row
        .get("gateOverall")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            row.get("gateReceipt")
                .and_then(|gate| gate.get("overall"))
                .and_then(Value::as_str)
        });
    if let Some(reason) = gate_warning(
        row.get("gateReceipt").and_then(|gate| gate.get("gates")),
        overall,
    ) {
        return outcome("warnings", &reason);
    }
    if positive_number(row, "avgFps")
        || positive_number(row, "frameTimeMs")
        || positive_number(row, "frameTimeDerived")
    {
        return outcome("ok", "");
    }
    outcome("unknown", "")
}

/// Outcome for a row built by `failed_runs`.
pub(crate) fn of_failed_run(row: &Value) -> Value {
    let texts = row_texts(
        row,
        &["status", "failureKind", "reason", "codes", "detail", "note", "watchdog"],
    );
    if let Some(reason) = matched_reason(&texts, WATCHDOG_PHRASES) {
        return outcome("watchdog", &reason);
    }
    if let Some(reason) = matched_reason(&texts, NO_FRAME_PHRASES) {
        return outcome("no_frames", &reason);
    }
    let status = text_field(row, "status").unwrap_or_default();
    let kind = text_field(row, "failureKind").unwrap_or_default();
    let lowered = format!("{status} {kind}").to_lowercase();
    if CANCEL_PHRASES.iter().any(|phrase| lowered.contains(*phrase)) {
        let reason = text_field(row, "reason").unwrap_or_default();
        return outcome("cancelled", &reason);
    }
    let reason = text_field(row, "reason").unwrap_or_default();
    outcome("failed", &reason)
}

/// The part of a flight that decides its outcome. A flight that ended in its warm-up has no measured report.
fn last_part(row: &Value) -> &'static str {
    if row.get("measured").is_some_and(Value::is_object) { "measured" } else { "warmup" }
}

/// "Pass 5: jason-house failed. ", or nothing when no pass failed.
fn failed_pass(row: &Value) -> String {
    let passes = row.get(last_part(row)).and_then(|report| report.get("passes")).and_then(Value::as_array);
    let Some(pass) = passes.and_then(|passes| passes.iter().find(|pass| pass["status"] == "failed")) else { return String::new() };
    let zone = pass["name"].as_str().filter(|name| !name.is_empty()).map(|name| format!(": {name}")).unwrap_or_default();
    format!("Pass {}{zone} failed. ", pass["index"])
}

/// What other programs did, when they loaded the PC for long enough to change the result.
fn busy_pc(row: &Value) -> Option<String> {
    let background = row.get("background").filter(|background| background["busy"] == true)?;
    let zones: Vec<&Value> = background["zones"].as_array().into_iter().flatten().filter(|zone| zone["busy_seconds"] != 0).collect();
    let seconds: u64 = zones.iter().filter_map(|zone| zone["busy_seconds"].as_u64()).sum();
    let numbers: Vec<String> = zones.iter().map(|zone| zone["index"].to_string()).collect();
    let names: Vec<&str> = row.get("busy_programs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let names = if names.is_empty() { String::new() } else { format!(": {}", names.join(", ")) };
    Some(format!("Other programs loaded the PC for {seconds} s in {} {}{names}. Close them and fly again for a clean result.",
        if numbers.len() == 1 { "zone" } else { "zones" }, numbers.join(", ")))
}

/// Outcome for a row of `freecam::history` (a flight's freecam.json).
pub(crate) fn of_flight(row: &Value) -> Value {
    let texts = row_texts(row, &["status", "note", "reason", "crash", "measured", "watchdog"]);
    if let Some(reason) = matched_reason(&texts, WATCHDOG_PHRASES) {
        return outcome("watchdog", format!("{}{reason}", failed_pass(row)).trim());
    }
    let frames_zero = row
        .get("measured")
        .and_then(|report| report.get("frames"))
        .and_then(Value::as_f64)
        .is_some_and(|frames| frames <= 0.0);
    if frames_zero {
        let reason = matched_reason(&texts, NO_FRAME_PHRASES)
            .or_else(|| text_field(row, "note"))
            .unwrap_or_else(|| "PresentMon recorded no frames.".to_string());
        return outcome("no_frames", &reason);
    }
    if let Some(reason) = matched_reason(&texts, NO_FRAME_PHRASES) {
        return outcome("no_frames", &reason);
    }
    let status = text_field(row, "status").unwrap_or_default();
    let cancelled_flag = row.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
    let cancelled_hit = cancelled_flag
        || status.to_lowercase().contains("cancel")
        || texts.iter().any(|text| text.to_lowercase().contains("cancel"));
    if cancelled_hit {
        let reason = text_field(row, "note").unwrap_or(status);
        return outcome("cancelled", &reason);
    }
    let complete = row.get("complete").and_then(Value::as_bool).unwrap_or(false);
    let crashed = row
        .get("crash")
        .and_then(Value::as_object)
        .is_some_and(|crash| !crash.is_empty());
    let part = last_part(row);
    let failure_code = nested_text(row, part, "failure_code").unwrap_or_default();
    let lowered = status.to_lowercase();
    // In Meridian's version of VIrage a zone that does not count no longer ends the flight. Its first build, in
    // v0.2.0-rc1, wrote down a profile instead of the version.
    let flies_on = row["virage_version"].is_string() || row["virage_profile"] == "relaxed";
    if status == "contaminated" && !crashed && failure_code.is_empty() && flies_on {
        return outcome("marked", &nested_text(row, part, "reason").or_else(|| text_field(row, "note")).unwrap_or_default());
    }
    if !complete
        && (crashed
            || !failure_code.is_empty()
            || FAIL_PHRASES
                .iter()
                .any(|phrase| lowered.contains(*phrase)))
    {
        let crash = nested_text(row, "crash", "title")
            .map(|title| format!("{title}. {}", nested_text(row, "crash", "advice").unwrap_or_default()).trim().to_string());
        let mut reason = crash
            .or_else(|| text_field(row, "note"))
            .or_else(|| nested_text(row, part, "reason"))
            .unwrap_or_else(|| {
                if status.is_empty() {
                    String::new()
                } else {
                    format!("Flight did not complete (status {status}).")
                }
            });
        // First the facts: where it stopped, the exit code the game gave and the shader heap it ran with.
        let report = row.get(part);
        let gpu_error = nested_text(row, "crash", "code").is_some_and(|code| code.starts_with("gpu_device_"));
        if let Some(heap) = nested_text(row, "nvidia_heap", "text").filter(|_| gpu_error) {
            reason = format!("NVIDIA shader heap: {heap}. {reason}");
        }
        if let Some(code) = report.and_then(|r| r.get("game_exit_code")).and_then(Value::as_i64).filter(|code| *code != 0) {
            reason = format!("Game exit code: {}. {reason}", crate::audit::exit_code_text(code));
        }
        return outcome("failed", format!("{}{reason}", failed_pass(row)).trim());
    }
    let check = row.get("check");
    let overall = check.and_then(|value| value.get("overall")).and_then(Value::as_str);
    let warning = gate_warning(check.and_then(|value| value.get("gates")), overall);
    // A flight along another track can lack zones of the one it was asked to fly, so it does not count as complete.
    let other_track = crate::freecam::track_mismatch(row).filter(|_| complete || status == "complete");
    if let Some(reason) = crate::freecam::substitute_reason(row).filter(|_| complete).or(other_track) {
        return outcome("marked", format!("{reason} {}", warning.unwrap_or_default()).trim());
    }
    if let Some(reason) = busy_pc(row).filter(|_| complete) {
        return outcome("busy", &reason);
    }
    if let Some(reason) = warning {
        return outcome("warnings", &reason);
    }
    if complete && (nested_positive(row, "measured", "frames") || nested_positive(row, "measured", "fps")) {
        return outcome("ok", "");
    }
    // The round itself says that it failed, and why. The flight as a whole has no status when it ended in the warm-up.
    if let Some(reason) = nested_text(row, part, "reason").filter(|_| !complete && nested_text(row, part, "status").as_deref() == Some("failed")) {
        return outcome("failed", &reason);
    }
    outcome("unknown", "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kit_run_ok() {
        let row = json!({
            "id": "20260101-120000", "label": "run1", "build": "build-a", "kit": "Standard Kit",
            "status": "Completed", "avgFps": 142.5, "low1Fps": 98.1, "frameTimeMs": 7.04,
            "gateOverall": "PASS",
            "gateReceipt": {"overall": "PASS", "gates": {"G1": {"status": "PASS", "detail": "clean"}}},
            "fair": {"consoleValuesHeld": true}, "consoleValuesHeld": true
        });
        let out = of_kit_run(&row);
        assert_eq!(out["code"], "ok");
        assert_eq!(out["label"], "Completed");
        assert_eq!(out["reason"], "");
    }

    #[test]
    fn kit_run_warnings() {
        let row = json!({
            "id": "r2", "status": "Completed", "avgFps": 120.0, "gateOverall": "HOLD",
            "gateReceipt": {"overall": "HOLD", "gates": {"G3": {"status": "HOLD", "detail": "Overlay likely active"}}}
        });
        let out = of_kit_run(&row);
        assert_eq!(out["code"], "warnings");
        assert_eq!(out["label"], "Completed, check failed");
        assert!(out["reason"].as_str().unwrap().contains("HOLD"));
        assert!(out["reason"].as_str().unwrap().contains("Overlay"));
    }

    #[test]
    fn a_gate_that_waits_for_a_person_is_no_warning() {
        let row = json!({
            "status": "Completed", "avgFps": 60.0, "gateOverall": "HOLD",
            "gateReceipt": {"overall": "HOLD", "gates": {"G1": {"status": "PASS"}, "Item 5": {"status": "HOLD", "detail": "look at the shots"}}}
        });
        assert_eq!(of_kit_run(&row)["code"], "ok");
    }

    #[test]
    fn a_game_out_of_memory_is_a_failure_not_a_watchdog_stop() {
        let row = json!({"status": "failed", "complete": false, "crash": {"code": "out_of_memory", "title": "The game ran out of memory", "advice": "Close other apps."}});
        assert_eq!(of_flight(&row)["code"], "failed");
        assert_eq!(of_kit_run(&json!({"status": "Completed", "avgFps": 60.0, "watchdog": {"x": 1}}))["code"], "watchdog");
    }

    #[test]
    fn kit_run_watchdog() {
        let row = json!({
            "id": "r4", "status": "Completed",
            "watchdog": {"console": "run_bench: STOPPED BY THE MEMORY WATCHDOG", "reason": "only 700 MB of memory free"}
        });
        let out = of_kit_run(&row);
        assert_eq!(out["code"], "watchdog");
        assert_eq!(out["label"], "Watchdog Stop");
        assert!(out["reason"].as_str().unwrap().contains("memory free"));
    }

    #[test]
    fn kit_run_no_frames() {
        let row = json!({
            "id": "r3", "status": "Completed",
            "detail": "STOP: no frame times for pass 'run1': Windows lost 2400 events before PresentMon could read them."
        });
        let out = of_kit_run(&row);
        assert_eq!(out["code"], "no_frames");
        assert_eq!(out["label"], "No Frame Data / ETW Lost");
        assert!(out["reason"].as_str().unwrap().contains("no frame times"));
    }

    #[test]
    fn kit_run_cancelled() {
        let row = json!({
            "id": "r5", "status": "Cancelled", "reason": "Cancelled before the first pass finished."
        });
        let out = of_kit_run(&row);
        assert_eq!(out["code"], "cancelled");
        assert_eq!(out["label"], "Cancelled");
    }

    #[test]
    fn kit_run_failed() {
        let row = json!({
            "id": "r6", "status": "Crashed", "reason": "The game exited during pass 'run2'."
        });
        let out = of_kit_run(&row);
        assert_eq!(out["code"], "failed");
        assert_eq!(out["label"], "Failed");
        assert_eq!(out["reason"], "The game exited during pass 'run2'.");
    }

    #[test]
    fn kit_run_unknown() {
        let row = json!({"id": "r7", "status": "No summary"});
        let out = of_kit_run(&row);
        assert_eq!(out["code"], "unknown");
        assert_eq!(out["label"], "Unknown");
    }

    #[test]
    fn failed_run_watchdog() {
        let row = json!({
            "name": "20260101-090000", "status": "FAILED", "failureKind": "CRASH",
            "reason": "Run stopped: memory guard. Free RAM 812 MB, under 1024 MB.", "codes": "4101"
        });
        let out = of_failed_run(&row);
        assert_eq!(out["code"], "watchdog");
        assert!(out["reason"].as_str().unwrap().contains("memory guard"));
    }

    #[test]
    fn failed_run_no_frames() {
        let row = json!({
            "name": "20260101-090100", "status": "FAILED", "failureKind": "CRASH",
            "reason": "STOP: no frame times for pass 'run1' (0 frame row(s) in frame.csv). PresentMon recorded nothing."
        });
        let out = of_failed_run(&row);
        assert_eq!(out["code"], "no_frames");
        assert!(out["reason"].as_str().unwrap().contains("PresentMon recorded nothing"));
    }

    #[test]
    fn failed_run_cancelled() {
        let row = json!({
            "name": "20260101-090200", "path": "C:/kits/kit4/failed_runs/20260101-090200",
            "status": "CANCELLED", "failureKind": "CANCELLED"
        });
        let out = of_failed_run(&row);
        assert_eq!(out["code"], "cancelled");
        assert_eq!(out["label"], "Cancelled");
    }

    #[test]
    fn failed_run_failed() {
        let row = json!({
            "name": "20260101-090300", "status": "FAILED", "failureKind": "CRASH",
            "reason": "GPU device removed", "codes": "4101, 0x887A0005"
        });
        let out = of_failed_run(&row);
        assert_eq!(out["code"], "failed");
        assert_eq!(out["label"], "Failed");
        assert_eq!(out["reason"], "GPU device removed");
    }

    #[test]
    fn flight_ok() {
        let row = json!({
            "kind": "freecam", "build": "build-a", "status": "complete", "complete": true,
            "cancelled": false, "measured": {"frames": 11800, "fps": 139.8},
            "check": {"overall": "PASS", "gates": {"G1": {"status": "PASS", "detail": "clean"}}}
        });
        let out = of_flight(&row);
        assert_eq!(out["code"], "ok");
        assert_eq!(out["label"], "Completed");
    }

    #[test]
    fn flight_warnings() {
        let row = json!({
            "kind": "freecam", "status": "complete", "complete": true, "cancelled": false,
            "measured": {"frames": 11800, "fps": 139.8},
            "check": {"overall": "HOLD", "gates": {"G3": {"status": "HOLD", "detail": "Overlay detected"}}}
        });
        let out = of_flight(&row);
        assert_eq!(out["code"], "warnings");
        assert_eq!(out["label"], "Completed, check failed");
        assert!(out["reason"].as_str().unwrap().contains("Overlay"));
    }

    #[test]
    fn flight_watchdog() {
        let row = json!({
            "kind": "freecam", "status": "cancelled", "complete": false, "cancelled": true,
            "note": "Run stopped: memory guard. Free RAM 900 MB, under 1024 MB."
        });
        let out = of_flight(&row);
        assert_eq!(out["code"], "watchdog");
        assert_eq!(out["label"], "Watchdog Stop");
        let stopped = "Run stopped: memory guard. Free RAM 649 MB, under 1000 MB for 10.0 s. Stopped: dagorhir.exe (17784).";
        let out = of_flight(&json!({
            "status": "failed", "complete": false, "cancelled": false, "crash": null, "watchdog": stopped,
            "measured": {"frames": 7317, "failure_code": "game_exited", "game_exit_code": 1, "reason": "Victory exited during flyover (1)",
                "passes": [{"index": 4, "name": "port-gellhorn-road", "status": "complete"}, {"index": 5, "name": "jason-house", "status": "failed"}]}
        }));
        assert_eq!(out["code"], "watchdog");
        assert_eq!(out["reason"], format!("Pass 5: jason-house failed. {stopped}"));
    }

    #[test]
    fn flight_no_frames() {
        let row = json!({
            "kind": "freecam", "status": "failed", "complete": false, "cancelled": false,
            "measured": {"frames": 0, "fps": 0.0, "reason": "PresentMon recorded nothing"}
        });
        let out = of_flight(&row);
        assert_eq!(out["code"], "no_frames");
        assert_eq!(out["label"], "No Frame Data / ETW Lost");
    }

    #[test]
    fn flight_cancelled() {
        let row = json!({
            "kind": "freecam", "status": "cancelled", "complete": false, "cancelled": true,
            "note": "Flight cancelled by the user."
        });
        let out = of_flight(&row);
        assert_eq!(out["code"], "cancelled");
        assert_eq!(out["label"], "Cancelled");
    }

    #[test]
    fn flight_failed() {
        let row = json!({
            "kind": "freecam", "status": "contaminated", "complete": false, "cancelled": false,
            "note": "Game exited during flight.",
            "crash": {"code": "game_exited", "title": "Game exited", "advice": "Close overlays."},
            "measured": {"failure_code": "game_exited", "reason": "The game closed before the pass finished."}
        });
        let out = of_flight(&row);
        assert_eq!(out["code"], "failed");
        assert_eq!(out["label"], "Failed");
        assert_eq!(out["reason"], "Game exited. Close overlays.");
    }

    #[test]
    fn a_flight_that_ends_in_the_warm_up_says_why() {
        let row = json!({"kind": "freecam", "status": null, "complete": false, "measured": null, "note": null,
            "warmup": {"status": "failed", "complete": false, "failure_code": null, "frames": 0, "reason": "the game world was not reached"}});
        let out = of_flight(&row);
        assert_eq!((&out["code"], &out["reason"]), (&json!("failed"), &json!("the game world was not reached")));
    }

    #[test]
    fn a_flight_with_a_substitute_value_is_not_comparable() {
        let mut row = json!({"kind": "freecam", "status": "complete", "complete": true, "measured": {"frames": 100, "fps": 60.0},
            "check": {"overall": "HOLD", "gates": {"G1": {"status": "PASS"}}},
            "closest_values": [{"key": "grass_lod", "want": "0.8", "used": "0"}]});
        let out = of_flight(&row);
        assert_eq!(out["code"], "marked");
        assert!(out["reason"].as_str().unwrap().contains("grass_lod 0 instead of 0.8"));
        row["check"]["gates"]["G1"] = json!({"status": "FAIL", "detail": "x"});
        assert!(of_flight(&row)["reason"].as_str().unwrap().contains("Gate G1 says FAIL"));
        row["closest_values"] = json!([]);
        assert_eq!(of_flight(&row)["code"], "warnings");
    }

    #[test]
    fn a_flight_with_a_marked_zone_is_no_failure() {
        let mut row = json!({"kind": "freecam", "status": "contaminated", "complete": false, "virage_version": "0.1.0+dora.1",
            "measured": {"frames": 100, "reason": "All zones flew, but not all of them count. Zone 6: x."}});
        let out = of_flight(&row);
        assert_eq!((&out["code"], &out["label"]), (&json!("marked"), &json!("Completed, not comparable")));
        assert!(out["reason"].as_str().unwrap().contains("Zone 6"));
        row["virage_version"] = Value::Null;
        assert_eq!(of_flight(&row)["code"], "failed");
        row["virage_profile"] = json!("relaxed");
        assert_eq!(of_flight(&row)["code"], "marked");
    }

    #[test]
    fn flight_failed_in_the_warmup_shows_the_exit_code() {
        let hung = crate::audit::device_hung();
        let mut row = json!({
            "kind": "freecam", "status": null, "complete": false, "cancelled": false, "measured": null,
            "note": "The game process ended during the flight. Its exit code is in run.json.",
            "crash": {"code": hung.code, "title": hung.title, "advice": hung.advice},
            "warmup": {"failure_code": "game_exited", "game_exit_code": 2289696773u32, "reason": "Victory exited",
                "passes": [{"index": 4, "name": "port-gellhorn-road", "status": "complete"},
                    {"index": 5, "name": "jason-house", "status": "failed"}, {"index": 6, "name": "fast-drive", "status": "not_run"}]}
        });
        let out = of_flight(&row);
        assert_eq!(out["code"], "failed");
        assert_eq!(out["reason"], "Pass 5: jason-house failed. Game exit code: 2289696773 (0x887A0005 = DXGI_ERROR_DEVICE_REMOVED). \
            GPU stopped responding (0x887A0006 / DXGI_ERROR_DEVICE_HUNG). Check run.json exit code, lower console \
            preset/cap, close background GPU apps, or reset any GPU overclock/undervolt.");
        row["nvidia_heap"] = json!({"text": "Active: 1024 MB", "active_mb": 1024});
        assert!(of_flight(&row)["reason"].as_str().unwrap().contains("DEVICE_REMOVED). NVIDIA shader heap: Active: 1024 MB. GPU stopped"));
        row["crash"] = Value::Null;
        row["warmup"] = json!({"failure_code": "frames_stalled", "game_exit_code": null});
        row["note"] = json!("No frames.");
        let out = of_flight(&row);
        assert_eq!((out["code"].as_str(), out["reason"].as_str()), (Some("failed"), Some("No frames.")));
    }

    #[test]
    fn flight_unknown() {
        let row = json!({"kind": "freecam", "build": "build-a", "started_utc": "2026-01-01T09:00:00Z"});
        let out = of_flight(&row);
        assert_eq!(out["code"], "unknown");
        assert_eq!(out["label"], "Unknown");
    }
}
