//! What a flight has to do and what it tolerates: the events of the DLL in their order, and what disturbed each pass.
//! Nothing here looks at the game or the clock, so a saved flight can be judged again from its files.
//!
//! A flight only ends when the game exits or stands still. Anything else that lasts `SUSTAINED` seconds marks the pass
//! `contaminated`, and the flight goes on.
use serde_json::{json, Value};

use super::frames::{nanoseconds, Window};
use super::{pynum, Failure, Outcome};

pub(super) const SUSTAINED: f64 = 5.0;
/// Seconds without a frame that end a flight.
pub(super) const STALL: u64 = 20;
/// How much longer than its own time a pass may take.
pub(super) const PASS_MARGIN: u64 = 30;
/// Seconds without load counters.
pub(super) const LOAD_SILENCE: u64 = 30;
/// How much longer the DLL may make a pass by slowing the camera down (flight.rs).
pub(super) const MAX_SLOWDOWN: u64 = 20;
pub(super) const MAX_BACKGROUND_CPU: f64 = 25.0;
pub(super) const MAX_BACKGROUND_GPU: i64 = 30;
pub(super) const IDLE_TIMEOUT: u64 = 60;
/// A disturbance this long is written to the pass; `SUSTAINED` decides whether it still counts.
const REPORTED_SECONDS: f64 = 1.0;

const PASS_EVENTS: [(&str, &str); 7] = [("setup", "teleport"), ("phase", "warmup"), ("phase", "flight"), ("checkpoint", "quarter"),
    ("checkpoint", "half"), ("checkpoint", "three_quarters"), ("finish", "flyover")];

fn mismatch(message: impl Into<String>) -> Failure { Failure::new("scenario_mismatch", message) }

fn malformed(event: &Value) -> Failure { Failure::new("internal", format!("Unreadable scenario event: {event}")) }

/// When an event happened, in QPC nanoseconds.
fn event_time(event: &Value) -> Outcome<i64> {
    match (event["qpc_ticks"].as_i64(), event["qpc_hz"].as_i64()) {
        (Some(ticks), Some(frequency)) if ticks > 0 && frequency > 0 => Ok(nanoseconds(ticks, frequency)),
        _ => Err(mismatch("Invalid scenario timestamp")),
    }
}

fn seconds(event: &Value, key: &str) -> f64 { event[key].as_f64().unwrap_or(0.0) }

fn list<'a>(entry: &'a Value, key: &str) -> &'a [Value] { entry[key].as_array().map(Vec::as_slice).unwrap_or_default() }

/// What an event of the DLL means for the runner.
#[derive(Debug, PartialEq)]
pub(super) enum Step {
    /// The DLL is in the world; the process that says so, when it says it.
    Anchor(Option<u32>),
    /// The camera flies pass `index` (from 0).
    Flight(usize),
    /// Pass `index` is done.
    Landed(usize),
    /// All passes are done.
    Finished,
    Other,
}

/// The events of one flight so far.
pub(super) struct Session {
    order: Vec<(String, String)>,
    /// The planned seconds of each pass.
    planned: Vec<i64>,
    seen: usize,
    first_line: String,
    pub current: Option<usize>,
}

impl Session {
    pub(super) fn new(planned: Vec<i64>) -> Self {
        let mut order = vec![("anchor".to_string(), "player".to_string())];
        for index in 1..=planned.len() {
            order.push(("pass".into(), index.to_string()));
            order.extend(PASS_EVENTS.map(|(kind, name)| (kind.to_string(), name.to_string())));
        }
        order.push(("finish".into(), "session".into()));
        Self { order, planned, seen: 0, first_line: String::new(), current: None }
    }

    /// The new lines of scenario.jsonl (`text` is the whole file). The DLL starts the file anew when it loads: other
    /// first lines mean that the game started again in a new process, which is only allowed before the first flight.
    pub(super) fn new_lines<'a>(&mut self, text: &'a str, report: &mut Value) -> Outcome<Vec<&'a str>> {
        let lines: Vec<&str> = text.rsplit_once('\n').map(|(whole, _)| whole.lines().collect()).unwrap_or_default();
        if self.seen > 0 && lines.first() != Some(&self.first_line.as_str()) {
            if !report["capture_start_qpc_ns"].is_null() { return Err(mismatch("The game started again during the flyover")); }
            super::say("Flyover: the game started again");
            report["scenario"]["restarts"] = json!(report["scenario"]["restarts"].as_u64().unwrap_or(0) + 1);
            report["scenario"]["events"] = json!([]);
            self.seen = 0;
            self.current = None;
            for entry in report["passes"].as_array_mut().into_iter().flatten() {
                if let Some(entry) = entry.as_object_mut() { entry.remove("camera_events"); }
                entry["status"] = json!("not_run");
                entry["events"] = json!([]);
            }
        }
        if self.seen == 0 { if let Some(first) = lines.first() { self.first_line = first.to_string(); } }
        Ok(lines.into_iter().skip(self.seen).collect())
    }

    /// Takes in one line of scenario.jsonl and writes it to `report`. `samples` are the load samples so far.
    pub(super) fn feed(&mut self, line: &str, report: &mut Value, samples: &[Value]) -> Outcome<Step> {
        self.seen += 1;
        let event: Value = serde_json::from_str(line).map_err(|err| Failure::new("internal", format!("Unreadable scenario event: {err}")))?;
        let (Some(kind), Some(name)) = (event["event"].as_str(), event["name"].as_str()) else { return Err(malformed(&event)) };
        let time = event_time(&event)?;
        let passes = self.planned.len();
        let label = self.current.map(|current| format!("pass {}/{passes} ", current + 1)).unwrap_or_default();
        if let (Some(current), "disturbed") = (self.current, kind) {
            // Not a step of the flight, which goes on.
            push(&mut report["passes"][current], "camera_events", event.clone());
            let detail = if name == "camera_slowdown" {
                format!("for {:.1} s, lowest pace {:.0}%, {:.1} s added", seconds(&event, "slowed_seconds"), seconds(&event, "min_pace") * 100.0, seconds(&event, "seconds"))
            } else {
                format!("after {:.1} s, attempt {}", seconds(&event, "seconds"), event["attempt"])
            };
            super::say(&format!("Flyover: {label}{kind} {name} {detail}"));
            return Ok(Step::Other);
        }
        if kind == "error" {
            push(&mut report["scenario"], "events", event.clone());
            if let Some(current) = self.current { push(&mut report["passes"][current], "events", event.clone()); }
            return Err(Failure::new("scenario_error", format!("The flyover failed: {name}")).with("event", json!(name)));
        }
        let expected = if (kind, name) == ("setup", "spawn") { ("setup", "teleport") } else { (kind, name) };
        let events = list(&report["scenario"], "events");
        if self.order.get(events.len()).map(|(kind, name)| (kind.as_str(), name.as_str())) != Some(expected) {
            return Err(mismatch(format!("Unexpected flyover event: {kind}/{name}")));
        }
        if let Some(last) = events.last() { if time <= event_time(last)? { return Err(mismatch("Out-of-order flyover timestamp")); } }
        push(&mut report["scenario"], "events", event.clone());
        if kind == "pass" {
            // `order` has checked the number.
            let current = name.parse::<usize>().map_err(|_| malformed(&event))? - 1;
            self.current = Some(current);
            report["passes"][current]["status"] = json!("running");
        } else if let (Some(current), true) = (self.current, (kind, name) != ("finish", "session")) {
            push(&mut report["passes"][current], "events", event.clone());
        }
        let label = self.current.map(|current| format!("pass {}/{passes} ", current + 1)).unwrap_or_default();
        super::say(&format!("Flyover: {label}{kind} {name}"));
        Ok(match (kind, name, self.current) {
            ("anchor", ..) => Step::Anchor(event["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok())),
            (_, "flight", Some(current)) => {
                report["passes"][current]["capture_start_qpc_ns"] = json!(time);
                if report["capture_start_qpc_ns"].is_null() { report["capture_start_qpc_ns"] = json!(time); }
                report["status"] = json!("recording");
                Step::Flight(current)
            }
            ("finish", "flyover", Some(current)) => {
                report["capture_end_qpc_ns"] = json!(time);
                land(&mut report["passes"][current], time, self.planned[current], samples)?;
                Step::Landed(current)
            }
            ("finish", "session", _) => Step::Finished,
            _ => Step::Other,
        })
    }
}

fn push(owner: &mut Value, key: &str, value: Value) {
    match owner[key].as_array_mut() { Some(list) => list.push(value), None => owner[key] = json!([value]) }
}

/// Judges a pass that flew to its end at `end`.
fn land(entry: &mut Value, end: i64, planned: i64, samples: &[Value]) -> Outcome<()> {
    entry["capture_end_qpc_ns"] = json!(end);
    let windows = pass_windows(entry, end)?;
    let expected = planned as f64 / windows.len().max(1) as f64;
    let deviation = windows.iter().map(|window| ((window.end - window.begin) as f64 / 1e9 - expected).abs()).fold(0.0, f64::max);
    entry["camera_slowdown"] = camera_slowdown(entry);
    let found = pass_disturbances(entry, end, deviation, samples)?;
    let disturbed = found.iter().any(|item| item["contaminates"] == true);
    entry["disturbances"] = json!(found);
    entry["status"] = json!(if disturbed { "contaminated" } else { "complete" });
    Ok(())
}

/// The measured quarters of one pass.
pub(super) fn pass_windows(entry: &Value, end: i64) -> Outcome<Vec<Window>> {
    let mut windows: Vec<Window> = Vec::new();
    for event in list(entry, "events") {
        if !(event["event"] == "phase" || event["event"] == "checkpoint") || event["name"] == "warmup" { continue; }
        let begin = event_time(event)?;
        if let Some(last) = windows.last_mut() { last.end = begin; }
        windows.push(Window { pass: entry["index"].as_u64().unwrap_or(0), phase: event["name"].as_str().unwrap_or("").to_string(), begin, end });
    }
    Ok(windows)
}

/// Seconds of the longest unbroken background load between two QPC times. A sample stands for the time since the one
/// before it; a single one is a spike, whatever that time.
fn longest_overload(samples: &[Value], begin: i64, end: i64) -> f64 {
    let (mut longest, mut count, mut start, mut previous) = (0, 0, begin, begin);
    for sample in samples {
        let time = sample["qpc_ns"].as_i64().unwrap_or(0);
        if !(begin..end).contains(&time) { continue; }
        if sample["overloaded"] == true {
            if count == 0 { start = previous; }
            count += 1;
            if count > 1 { longest = longest.max(time - start); }
        } else {
            count = 0;
        }
        previous = time;
    }
    longest as f64 / 1e9
}

/// Each time the rendered view left the route, from the DLL's `disturbed` events. Together they count as one: a view
/// that keeps standing still is not the same flight.
pub(super) fn camera_disturbances(entry: &Value, end: i64) -> Outcome<Vec<Value>> {
    let mut found: Vec<Value> = Vec::new();
    let flight = entry["capture_start_qpc_ns"].as_i64().unwrap_or(0);
    for event in list(entry, "camera_events") {
        if event["name"] == "camera_slowdown" { continue; }
        if event["name"] == "camera_off_route" {
            let start = event_time(event)? - (seconds(event, "seconds") * 1e9).round_ties_even() as i64;
            found.push(json!({"cause": "camera_off_route", "seconds": (end - start) as f64 / 1e9, "at_seconds": (start - flight) as f64 / 1e9,
                "recovery_attempts": 0, "recovered": false}));
        } else if let Some(last) = found.last_mut() {
            last["recovery_attempts"] = event["attempt"].clone();
            if event["name"] == "camera_back" {
                last["seconds"] = event["seconds"].clone();
                last["recovered"] = json!(true);
            }
        }
    }
    let contaminates = pynum::sum(found.iter().map(|item| seconds(item, "seconds"))) >= SUSTAINED;
    for item in &mut found { item["contaminates"] = json!(contaminates); }
    Ok(found)
}

/// How far the camera flew below its normal pace in a pass, all stretches together.
pub(super) fn camera_slowdown(entry: &Value) -> Value {
    let events: Vec<&Value> = list(entry, "camera_events").iter().filter(|event| event["name"] == "camera_slowdown").collect();
    let total = |key: &str| pynum::round3(pynum::sum(events.iter().map(|event| seconds(event, key))));
    let pace = events.iter().map(|event| seconds(event, "min_pace")).reduce(f64::min);
    let error = events.iter().map(|event| seconds(event, "route_error_m")).reduce(f64::max);
    json!({"count": events.len(), "added_seconds": total("seconds"), "slowed_seconds": total("slowed_seconds"),
        "min_pace": pace.map_or(json!(1), |pace| json!(pace)), "max_route_error_m": error.map_or(json!(0), |error| json!(error))})
}

/// What disturbed a finished pass, the frames aside.
fn pass_disturbances(entry: &Value, end: i64, deviation: f64, samples: &[Value]) -> Outcome<Vec<Value>> {
    let begin = entry["capture_start_qpc_ns"].as_i64().unwrap_or(0);
    let mut found = camera_disturbances(entry, end)?;
    let slowed = seconds(&entry["camera_slowdown"], "added_seconds");
    if slowed > REPORTED_SECONDS { found.push(json!({"cause": "camera_slowdown", "seconds": slowed, "contaminates": slowed >= SUSTAINED})); }
    if deviation > REPORTED_SECONDS { found.push(json!({"cause": "phase_timing", "seconds": deviation, "contaminates": deviation >= SUSTAINED})); }
    let load = longest_overload(samples, begin, end);
    if load >= SUSTAINED { found.push(json!({"cause": "background_load", "seconds": load, "contaminates": true})); }
    let mut last = begin;
    let mut silence = 0;
    for time in samples.iter().filter_map(|sample| sample["qpc_ns"].as_i64()).filter(|time| (begin..end).contains(time)).chain([end]) {
        silence = silence.max(time - last);
        last = time;
    }
    let silence = silence as f64 / 1e9;
    if silence >= LOAD_SILENCE as f64 { found.push(json!({"cause": "load_unknown", "seconds": silence, "contaminates": true})); }
    Ok(found)
}

/// Adds the longest time without a frame to each finished pass, once its frames are read.
fn mark_frame_gaps(report: &mut Value) {
    let mut contaminated = false;
    for entry in report["passes"].as_array_mut().into_iter().flatten() {
        let gap = seconds(&entry["summary"], "frametime_max_ms") / 1000.0;
        if !(entry["status"] == "complete" || entry["status"] == "contaminated") || gap < REPORTED_SECONDS { continue; }
        push(entry, "disturbances", json!({"cause": "frame_gap", "seconds": gap, "contaminates": gap >= SUSTAINED}));
        if gap >= SUSTAINED {
            entry["status"] = json!("contaminated");
            contaminated = true;
        }
    }
    if contaminated && report["status"] == "complete" { report["status"] = json!("contaminated"); }
}

/// Ends the pass the game was in when the flight stopped.
pub(super) fn stop_running_pass(report: &mut Value, stopped: i64) {
    let status = if report["status"] == "cancelled" { "cancelled" } else { "failed" };
    let mut running = None;
    for entry in report["passes"].as_array_mut().into_iter().flatten().filter(|entry| entry["status"] == "running") {
        entry["status"] = json!(status);
        running = Some(entry["index"].clone());
        if entry["capture_start_qpc_ns"].is_null() { continue; }
        entry["capture_end_qpc_ns"] = json!(stopped);
        entry["camera_slowdown"] = camera_slowdown(entry);
        entry["disturbances"] = json!(camera_disturbances(entry, stopped).unwrap_or_default());
    }
    if let Some(index) = running { if report["failure"].is_object() { report["failure"]["pass"] = index; } }
}

/// The measured quarters of all passes that flew.
pub(super) fn windows(report: &Value) -> Vec<Window> {
    list(report, "passes").iter().filter_map(|entry| pass_windows(entry, entry["capture_end_qpc_ns"].as_i64()?).ok()).flatten().collect()
}

pub(super) fn landed(report: &Value) -> bool { report["status"] == "complete" || report["status"] == "contaminated" }

/// Puts the averages of `frames::capture` into the report and judges the frames.
pub(super) fn take_summary(report: &mut Value, mut summary: Value) {
    let by_pass = summary.as_object_mut().and_then(|summary| summary.remove("passes")).unwrap_or(Value::Null);
    if summary.is_object() {
        for entry in report["passes"].as_array_mut().into_iter().flatten() {
            let found = &by_pass[entry["index"].to_string()];
            if found.is_object() { entry["summary"] = found.clone(); }
        }
        mark_frame_gaps(report);
        let passes = list(report, "passes");
        if passes.iter().all(|entry| entry["summary"].is_object() && (entry["status"] == "complete" || entry["status"] == "contaminated")) {
            // Every pass counts the same, however many frames it rendered.
            summary["fps_mean_of_passes"] = json!(pynum::sum(passes.iter().map(|entry| seconds(&entry["summary"], "fps_mean"))) / passes.len() as f64);
        }
    }
    let counted = summary.is_object();
    report["summary"] = summary;
    if !landed(report) { return; }
    let measured = |entry: &Value| entry["summary"]["phases"].as_object().is_some_and(|phases| phases.values().all(Value::is_object));
    if !counted {
        Failure::new("frame_data", "The frame producer did not record frame intervals").put_into(report);
    } else if !list(report, "passes").iter().all(measured) {
        Failure::new("frame_data", "A scenario phase has no frame intervals").put_into(report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: i64 = 1_000_000_000;

    fn report(passes: usize) -> Value {
        json!({"status": "starting", "scenario": {"events": []}, "passes": (1..=passes).map(|index| json!({"index": index, "status": "not_run", "events": []})).collect::<Vec<_>>()})
    }

    fn event(kind: &str, name: &str, at: i64) -> Value { json!({"event": kind, "name": name, "qpc_ticks": at, "qpc_hz": SECOND}) }

    /// The events of a pass that starts at `start` and flies `quarter` seconds per quarter; the first quarter takes `late` more.
    fn pass(index: usize, start: i64, quarter: i64, late: i64) -> Vec<Value> {
        let at = |step: i64| start + step * quarter * SECOND + if step > 0 { late } else { 0 };
        vec![event("pass", &index.to_string(), start - 3), event("setup", "teleport", start - 2), event("phase", "warmup", start - 1), event("phase", "flight", start),
            event("checkpoint", "quarter", at(1)), event("checkpoint", "half", at(2)), event("checkpoint", "three_quarters", at(3)), event("finish", "flyover", at(4))]
    }

    /// One pass of 40 s with these extra events before its last one, and these load samples.
    fn fly(late: f64, extra: Vec<Value>, samples: Vec<Value>) -> Value {
        let mut events = vec![event("anchor", "player", 1)];
        events.extend(pass(1, 10, 10, (late * 1e9) as i64));
        let last = events.pop().unwrap();
        events.extend(extra);
        events.push(last);
        let (mut session, mut report) = (Session::new(vec![40]), report(1));
        let mut step = Step::Other;
        for event in &events { step = session.feed(&event.to_string(), &mut report, &samples).unwrap(); }
        assert_eq!(step, Step::Landed(0));
        report["passes"][0].clone()
    }

    /// Load samples once a second over the flight; those of `busy` are over the limits.
    fn load(busy: std::ops::Range<i64>) -> Vec<Value> {
        (1..40).map(|second| json!({"qpc_ns": 10 + second * SECOND, "overloaded": busy.contains(&second)})).collect()
    }

    fn causes(entry: &Value) -> Vec<(String, bool)> {
        list(entry, "disturbances").iter().map(|item| (item["cause"].as_str().unwrap().to_string(), item["contaminates"] == true)).collect()
    }

    #[test]
    fn a_flight_goes_through_its_events_in_order() {
        let mut events = vec![json!({"event": "anchor", "name": "player", "qpc_ticks": 1, "qpc_hz": SECOND, "pid": 77})];
        events.extend(pass(1, 10, 2, 0));
        events.extend(pass(2, 20 * SECOND, 2, 0));
        events.push(event("finish", "session", 60 * SECOND));
        let (mut session, mut report) = (Session::new(vec![8, 8]), report(2));
        let steps: Vec<Step> = events.iter().map(|event| session.feed(&event.to_string(), &mut report, &[]).unwrap()).filter(|step| *step != Step::Other).collect();
        assert_eq!(steps, [Step::Anchor(Some(77)), Step::Flight(0), Step::Landed(0), Step::Flight(1), Step::Landed(1), Step::Finished]);
        assert_eq!((&report["passes"][0]["status"], &report["passes"][1]["status"]), (&json!("complete"), &json!("complete")));
        assert_eq!((&report["capture_start_qpc_ns"], &report["capture_end_qpc_ns"]), (&json!(10), &json!(28 * SECOND)));
        let windows = windows(&report);
        assert_eq!(windows.iter().map(|w| w.phase.as_str()).collect::<Vec<_>>(), ["flight", "quarter", "half", "three_quarters"].repeat(2));
        assert_eq!((windows[3].end, windows[4].begin, windows[4].pass), (8 * SECOND + 10, 20 * SECOND, 2));
    }

    #[test]
    fn a_wrong_event_ends_the_flight() {
        let code = |events: &[Value]| {
            let (mut session, mut report) = (Session::new(vec![8]), report(1));
            events.iter().find_map(|event| session.feed(&event.to_string(), &mut report, &[]).err()).map(|failure| failure.code)
        };
        let anchor = event("anchor", "player", 5);
        assert_eq!(code(&[anchor.clone(), event("pass", "1", 6), event("setup", "spawn", 7)]), None);
        for wrong in [event("pass", "2", 6), event("pass", "1", 5), event("pass", "1", 0), event("finish", "session", 6), event("disturbed", "camera_back", 6)] {
            assert_eq!(code(&[anchor.clone(), wrong.clone()]), Some("scenario_mismatch"), "{wrong}");
        }
        assert_eq!(code(&[anchor, event("error", "camera_not_on_route", 6)]), Some("scenario_error"));
        assert_eq!(code(&[json!({"name": 1})]), Some("internal"));
    }

    #[test]
    fn a_disturbance_counts_from_five_seconds() {
        let clean = fly(0.0, vec![], load(0..0));
        assert_eq!((&clean["status"], causes(&clean)), (&json!("complete"), vec![]));
        for (late, found) in [(0.9, vec![]), (1.5, vec![("phase_timing".to_string(), false)]), (5.1, vec![("phase_timing".to_string(), true)])] {
            let entry = fly(late, vec![], load(0..0));
            assert_eq!(causes(&entry), found, "{late}");
            assert_eq!(entry["status"], if late >= 5.0 { "contaminated" } else { "complete" });
        }
    }

    #[test]
    fn only_sustained_load_marks_a_pass() {
        // A sample stands for the second before it.
        for (busy, contaminated) in [(3..4, false), (3..7, false), (3..8, true), (0..0, false)] {
            let entry = fly(0.0, vec![], load(busy.clone()));
            assert_eq!(causes(&entry), if contaminated { vec![("background_load".to_string(), true)] } else { vec![] }, "{busy:?}");
        }
        let mut broken = load(3..7);
        broken.extend(load(8..12));
        broken.sort_by_key(|sample| sample["qpc_ns"].as_i64());
        assert_eq!(causes(&fly(0.0, vec![], broken)), [], "a quiet second in between");
    }

    #[test]
    fn half_a_minute_without_load_counters_marks_a_pass() {
        let until = |last: i64| load(0..0).into_iter().filter(|sample| sample["qpc_ns"].as_i64().unwrap() <= 10 + last * SECOND).collect::<Vec<_>>();
        assert_eq!(causes(&fly(0.0, vec![], until(11))), []);
        assert_eq!(causes(&fly(0.0, vec![], until(10))), [("load_unknown".to_string(), true)]);
        assert_eq!(causes(&fly(0.0, vec![], vec![])), [("load_unknown".to_string(), true)]);
    }

    fn camera(name: &str, at: f64, seconds: f64, attempt: i64) -> Value {
        let mut event = event("disturbed", name, 10 + (at * 1e9) as i64);
        event["seconds"] = json!(seconds);
        event["attempt"] = json!(attempt);
        event["route_error_m"] = json!(8.0);
        event
    }

    #[test]
    fn a_lost_camera_is_reported_and_counts_when_it_stays_away() {
        let entry = fly(0.0, vec![camera("camera_off_route", 31.0, 1.0, 0), camera("camera_recovery", 31.1, 1.1, 1), camera("camera_back", 32.0, 2.0, 1)], load(0..0));
        assert_eq!(entry["status"], "complete");
        assert_eq!(entry["disturbances"], json!([{"cause": "camera_off_route", "seconds": 2.0, "at_seconds": 30.0, "recovery_attempts": 1, "recovered": true, "contaminates": false}]));
        let entry = fly(0.0, vec![camera("camera_off_route", 31.0, 1.0, 0), camera("camera_recovery", 33.0, 3.0, 2)], load(0..0));
        assert_eq!(entry["status"], "contaminated");
        assert_eq!(entry["disturbances"], json!([{"cause": "camera_off_route", "seconds": 10.0, "at_seconds": 30.0, "recovery_attempts": 2, "recovered": false, "contaminates": true}]));
    }

    #[test]
    fn a_slow_camera_counts_by_the_time_it_adds() {
        let slow = |added: f64, pace: f64| { let mut event = camera("camera_slowdown", 35.0, added, 0); event["slowed_seconds"] = json!(added + 1.0); event["min_pace"] = json!(pace); event };
        let entry = fly(0.0, vec![slow(1.5, 0.4), slow(1.25, 0.3)], load(0..0));
        assert_eq!(entry["camera_slowdown"], json!({"count": 2, "added_seconds": 2.75, "slowed_seconds": 4.75, "min_pace": 0.3, "max_route_error_m": 8.0}));
        assert_eq!((&entry["status"], causes(&entry)), (&json!("complete"), vec![("camera_slowdown".to_string(), false)]));
        assert_eq!(fly(0.0, vec![slow(3.0, 0.4), slow(2.0, 0.3)], load(0..0))["status"], "contaminated");
        assert_eq!(causes(&fly(0.0, vec![slow(0.5, 0.9)], load(0..0))), []);
    }

    fn averages(longest: f64) -> Value {
        let one = json!({"fps_mean": 60.0, "samples": 9, "frametime_max_ms": longest});
        let mut pass = one.clone();
        pass["phases"] = json!({"flight": one, "quarter": one});
        let mut all = one;
        all["passes"] = json!({"1": pass});
        all
    }

    #[test]
    fn a_long_frame_counts_from_five_seconds() {
        for (longest, status, found) in [(999.0, "complete", 0), (1500.0, "complete", 1), (5000.0, "contaminated", 1)] {
            let mut report = report(1);
            (report["status"], report["passes"][0]["status"], report["passes"][0]["disturbances"]) = (json!("complete"), json!("complete"), json!([]));
            take_summary(&mut report, averages(longest));
            assert_eq!((&report["status"], list(&report["passes"][0], "disturbances").len()), (&json!(status), found), "{longest}");
            assert_eq!((&report["passes"][0]["status"], &report["summary"]["fps_mean_of_passes"]), (&json!(status), &json!(60.0)));
        }
    }

    #[test]
    fn a_flight_without_frames_has_no_result() {
        let finished = || { let mut report = report(1); (report["status"], report["passes"][0]["status"]) = (json!("complete"), json!("complete")); report };
        let mut none = finished();
        take_summary(&mut none, Value::Null);
        assert_eq!((&none["status"], &none["failure"]["code"]), (&json!("failed"), &json!("frame_data")));
        let mut hole = averages(20.0);
        hole["passes"]["1"]["phases"]["quarter"] = Value::Null;
        let mut report = finished();
        take_summary(&mut report, hole);
        assert_eq!(report["reason"], "A scenario phase has no frame intervals");
        // What ended a flight stays its reason.
        let mut ended = finished();
        Failure::new("game_exited", "gone").put_into(&mut ended);
        take_summary(&mut ended, Value::Null);
        assert_eq!(ended["failure"]["code"], "game_exited");
    }

    #[test]
    fn a_restart_is_only_allowed_before_the_first_flight() {
        let (mut session, mut report) = (Session::new(vec![8]), report(1));
        let first = format!("{}\n{}\n", event("anchor", "player", 5), event("pass", "1", 6));
        for line in session.new_lines(&format!("{first}{{\"torn"), &mut report).unwrap() { session.feed(line, &mut report, &[]).unwrap(); }
        assert!(session.new_lines(&first, &mut report).unwrap().is_empty());
        assert_eq!((session.current, &report["passes"][0]["status"]), (Some(0), &json!("running")));
        let again = format!("{}\n", event("anchor", "player", 9));
        assert_eq!(session.new_lines(&again, &mut report).unwrap().len(), 1);
        assert_eq!((session.current, &report["passes"][0]["status"], &report["scenario"]["restarts"], &report["scenario"]["events"]), (None, &json!("not_run"), &json!(1), &json!([])));
        session.feed(again.trim(), &mut report, &[]).unwrap();
        report["capture_start_qpc_ns"] = json!(1);
        assert_eq!(session.new_lines("", &mut report).unwrap_err().code, "scenario_mismatch");
    }

    #[test]
    fn the_running_pass_ends_with_the_flight() {
        let mut report = report(2);
        Failure::new("game_exited", "gone").put_into(&mut report);
        (report["passes"][0]["status"], report["passes"][1]["status"], report["passes"][1]["capture_start_qpc_ns"]) = (json!("complete"), json!("running"), json!(5));
        stop_running_pass(&mut report, 99);
        assert_eq!((&report["passes"][0]["status"], &report["passes"][1]["status"], &report["passes"][1]["capture_end_qpc_ns"], &report["failure"]["pass"]),
            (&json!("complete"), &json!("failed"), &json!(99), &json!(2)));
    }
}
