//! Fidelity points of a flight. A failed check does not stop a flight or leave it out: it costs points, and the
//! results ZIP says which ones and why. The amounts are those that activity.wtf publishes for a fair run
//! (https://activity.wtf/method, as of 26 Dec 2026). Only what the flight itself shows is counted. What a build does on
//! its own default settings is for the reviewers.

use serde_json::{json, Value};

const START: i64 = 100;
const SETTING: i64 = 5;
const SHORTCUT: i64 = 10;
const SHADER_REPLACEMENT: i64 = 2;
const DRAWS_MOST: i64 = 10;
/// A gate that fails, and what that costs. A gate on HOLD was not checked and costs nothing.
const GATES: [(&str, i64); 4] = [("G1", 3), ("G2", 3), ("G3", 2), ("G4", 2)];
const METHOD: &str = "https://activity.wtf/method";

/// `null` for a flight that did not finish or was not checked.
pub(crate) fn of(flight: &Value) -> Value {
    let check = &flight["check"];
    if flight["complete"] != true || !check.is_object() { return Value::Null; }
    let (mut points, mut not_checked, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    let mut take = |amount: i64, rule: &str, what: &str, evidence: &str| points.push(json!({"points": -amount, "rule": rule, "what": what, "evidence": evidence}));

    // Several findings can speak of the same missing draws. They cost points once.
    let mut draws: Option<(i64, String, String)> = None;
    for finding in check["findings"].as_array().into_iter().flatten() {
        let (what, evidence) = (finding["what"].as_str().unwrap_or(""), finding["evidence"].as_str().unwrap_or(""));
        if let Some(shortcut) = what.strip_prefix("shortcut_or_override: ") {
            let lower = shortcut.to_ascii_lowercase();
            if lower.contains("missing draws") || lower.contains("draws dropped while their pipeline is missing") {
                let average = shortcut.split_once("(average ").and_then(|(_, rest)| rest.split(' ').next()?.parse::<f64>().ok());
                let amount = average.map_or(1, |average| (average * 2.0).round() as i64).clamp(1, DRAWS_MOST);
                if draws.as_ref().is_none_or(|(most, ..)| amount > *most) { draws = Some((amount, shortcut.to_string(), evidence.to_string())); }
            } else if lower.contains("shader replacement") {
                take(SHADER_REPLACEMENT, "replacement shaders still on", shortcut, evidence);
            } else {
                take(SHORTCUT, "a shortcut that was still on", shortcut, evidence);
            }
        } else if what.contains(": want ") {
            take(SETTING, "a console setting that the build does not hold", what, evidence);
        } else {
            notes.push(if evidence.is_empty() { what.to_string() } else { format!("{what} ({evidence})") });
        }
    }
    if let Some((amount, what, evidence)) = draws {
        take(amount, "draws left out while pipelines are made (2 for each average draw a frame, 1 to 10)", &what, &evidence);
    }
    for value in flight["closest_values"].as_array().into_iter().flatten() {
        let part = |key: &str| value[key].as_str().unwrap_or("?");
        take(SETTING, "a console setting that the build does not hold",
            &format!("{}: want {}, ran with {}", part("key"), part("want"), part("used")), "This build does not offer the console's value, so the flight used the closest one.");
    }
    for (gate, amount) in GATES {
        let (status, detail) = (check["gates"][gate]["status"].as_str().unwrap_or(""), check["gates"][gate]["detail"].as_str().unwrap_or(""));
        match status {
            "PASS" => {}
            "FAIL" => take(amount, "a failed integrity gate", gate, detail),
            _ => not_checked.push(json!({"what": gate, "why": detail})),
        }
    }
    if check["parity"]["status"] == "HOLD" && flight["closest_values"].as_array().is_none_or(Vec::is_empty) {
        not_checked.push(json!({"what": "Console settings", "why": check["parity"]["detail"]}));
    }
    let taken: i64 = points.iter().filter_map(|point| point["points"].as_i64()).sum();
    json!({"method": METHOD, "start": START, "score": (START + taken).max(0), "points": points, "notChecked": not_checked, "notes": notes})
}

/// `REVIEW.txt` of the results ZIP: what a reviewer has to know, in words.
pub(crate) fn review(flight: &Value) -> String {
    let text = |key: &str| flight[key].as_str().unwrap_or("unknown").to_string();
    let mut lines = vec![
        "Notes for reviewers".to_string(), String::new(),
        format!("Build: {}", text("build")), format!("Console: {}", text("console_label")), format!("Track: {}", text("track")), format!("Started (UTC): {}", text("started_utc")),
    ];
    if let Some(fps) = flight["measured"]["fps"].as_f64().filter(|_| flight["complete"] == true) { lines.push(format!("Average: {fps:.1} FPS")); }
    let outcome = crate::outcome::of_flight(flight);
    lines.push(format!("Result: {}", outcome["label"].as_str().unwrap_or("Unknown")));
    if let Some(reason) = outcome["reason"].as_str().filter(|reason| !reason.is_empty()) { lines.push(format!("Reason: {reason}")); }
    lines.push(String::new());

    let fidelity = of(flight);
    if fidelity.is_null() {
        lines.push("Fidelity: not counted, because the flight did not finish or was not checked.".to_string());
        return lines.join("\n") + "\n";
    }
    lines.push(format!("Fidelity: {} of {START}", fidelity["score"]));
    let list = |key: &str| fidelity[key].as_array().cloned().unwrap_or_default();
    let words = |value: &Value, key: &str| value[key].as_str().unwrap_or("").to_string();
    let points = list("points");
    lines.push(if points.is_empty() { "Nothing was taken off.".to_string() } else { "Points taken off:".to_string() });
    for point in &points {
        lines.push(format!("  {}  {}", point["points"], words(point, "what")));
        lines.push(format!("       Rule: {}", words(point, "rule")));
        if !words(point, "evidence").is_empty() { lines.push(format!("       Evidence: {}", words(point, "evidence"))); }
    }
    let open = list("notChecked");
    if !open.is_empty() {
        lines.extend([String::new(), "Not checked, no points taken off:".to_string()]);
        lines.extend(open.iter().map(|item| format!("  {}: {}", words(item, "what"), words(item, "why"))));
    }
    let notes = list("notes");
    if !notes.is_empty() {
        lines.extend([String::new(), "Also noted:".to_string()]);
        lines.extend(notes.iter().filter_map(Value::as_str).map(|note| format!("  {note}")));
    }
    lines.extend([String::new(),
        format!("The amounts are those of the fair run on {METHOD}. This is Meridian's own count, not a score of that site."),
        "It covers this flight only. What the build does on its own default settings is not in it.".to_string(),
        "The frame rates are as measured. No points were taken off them.".to_string()]);
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flight(findings: Value, gates: Value) -> Value {
        json!({"build": "Demo", "console_label": "Series S", "track": "city", "started_utc": "2026-12-26T01:02:03Z", "status": "complete", "complete": true, "comparable": true,
            "measured": {"fps": 64.54, "frames": 100}, "closest_values": [],
            "check": {"overall": "REJECT", "gates": gates, "parity": {"status": "FAIL", "detail": "x"}, "findings": findings}})
    }

    fn amounts(flight: &Value) -> Vec<i64> { of(flight)["points"].as_array().unwrap().iter().map(|point| point["points"].as_i64().unwrap()).collect() }

    #[test]
    fn each_finding_costs_what_the_method_says() {
        let mut flown = flight(json!([
            {"what": "shortcut_or_override: shader math lowered (16-bit / fast options)", "evidence": "float mode"},
            {"what": "grass_lod: want 0.8, got 0.5", "evidence": "0.5"},
            {"what": "shortcut_or_override: shader replacement", "evidence": "one"},
            {"what": "2 options are not in the readback, so the game keeps its own values for them", "evidence": "a, b"},
        ]), json!({"G1": {"status": "FAIL", "detail": "skipped"}, "G2": {"status": "HOLD", "detail": "no counters"}, "G3": {"status": "PASS"}, "G4": {"status": "FAIL", "detail": "caps"}, "Item5": {"status": "FAIL"}}));
        flown["closest_values"] = json!([{"key": "shadow_quality", "want": "3", "used": "2"}]);
        assert_eq!(amounts(&flown), [-10, -5, -2, -5, -3, -2]);
        let counted = of(&flown);
        assert_eq!((&counted["score"], counted["notes"].as_array().unwrap().len()), (&json!(73), 1));
        assert_eq!(counted["notChecked"], json!([{"what": "G2", "why": "no counters"}]));
    }

    #[test]
    fn missing_draws_cost_points_once_and_by_their_average() {
        let dropped = |average: &str| json!({"what": format!("shortcut_or_override: draws dropped while their pipeline is missing (average {average} per frame over 386 readings)"), "evidence": ""});
        let skipped = json!({"what": "shortcut_or_override: draws skipped while their pipeline is made (missing draws)", "evidence": ""});
        for (findings, cost) in [(json!([dropped("0.06")]), -1), (json!([skipped, dropped("2.10")]), -4), (json!([dropped("90.00"), skipped]), -10), (json!([skipped]), -1)] {
            assert_eq!(amounts(&flight(findings.clone(), json!({}))), [cost], "{findings}");
        }
    }

    #[test]
    fn only_a_checked_and_finished_flight_has_points() {
        let clean = json!({"G1": {"status": "PASS"}, "G2": {"status": "PASS"}, "G3": {"status": "PASS"}, "G4": {"status": "PASS"}});
        let mut flown = flight(json!([]), clean);
        flown["check"]["parity"] = json!({"status": "PASS", "detail": ""});
        flown["check"]["overall"] = json!("PASS");
        assert_eq!((&of(&flown)["score"], &of(&flown)["notChecked"]), (&json!(100), &json!([])));
        assert!(review(&flown).contains("Fidelity: 100 of 100\nNothing was taken off.\n"));
        flown["check"]["findings"] = json!(vec![json!({"what": "shortcut_or_override: post effects removed", "evidence": ""}); 11]);
        assert_eq!(of(&flown)["score"], json!(0), "not below zero");
        flown["complete"] = json!(false);
        assert_eq!(of(&flown), Value::Null);
        assert!(review(&flown).contains("Fidelity: not counted"));
        assert!(review(&Value::Null).contains("Fidelity: not counted"));
    }

    #[test]
    fn the_review_names_rule_and_evidence() {
        let text = review(&flight(json!([{"what": "shortcut_or_override: shader math lowered (16-bit / fast options)", "evidence": "float mode"}]), json!({"G2": {"status": "HOLD", "detail": "no counters"}})));
        for part in ["Build: Demo\n", "Average: 64.5 FPS\n", "Result: Completed, check failed\n", "Fidelity: 90 of 100\n", "  -10  shader math lowered (16-bit / fast options)\n",
            "       Rule: a shortcut that was still on\n       Evidence: float mode\n", "  G2: no counters\n", "The frame rates are as measured."] {
            assert!(text.contains(part), "{part:?} in {text}");
        }
    }
}
