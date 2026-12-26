//! Offline receipt verification for the locked v2 gate rubric (G0-G6).
//!
//! `meridian-audit` checks the receipt files a flight left behind. It does not start a flight
//! and does not assume a gate passed when the receipt holds no evidence for it.

use crate::console::Track;
use crate::freecam::Console;
use crate::pc_info::{self, ReportedGpu};
use crate::receipt::{self, Verdict};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const USAGE: &str = "Usage:
  meridian-audit --result <result.json> [--frames <frames.csv>]
  meridian-audit --freecam <freecam.json> --run <run.json> [--frames <frames.csv>]
  meridian-audit --receipt <gate_receipt.json> --fair <fair.json>

The first form verifies a meridian-runner flight (`result.json` + PresentMon `frames.csv`).
The second verifies a Freecam flight (`freecam.json` + `run.json` + `frames.csv` of the flight runner or PresentMon).
The third verifies an Activity Kit run (`gate_receipt.json` + `fair.json`) by the app's parity rules.
Without --frames, `frames.csv` is looked for beside the supplied receipt files.
Prints structured JSON on stdout and a readable gate summary on stderr.
Exit codes: 0 PASS, 1 FAIL or REJECT, 2 HOLD, 3 N/A-CARD, 4 wrong arguments.";

/// The gates every Activity Kit writes into `gate_receipt.json`. `Parity` came later.
const KIT_GATES: [&str; 5] = ["G1", "G2", "G3", "G4", "Item5"];

const GATES: [(&str, &str); 7] = [
    ("G0", "Provenance & Compliance"),
    ("G1", "Pipelines"),
    ("G2", "RT Geometry"),
    ("G3", "Present Sync"),
    ("G4", "Loops & Mesh"),
    ("G5", "FG & Counters"),
    ("G6", "Default Config & Parity"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateStatus {
    Pass,
    Fail,
    Hold,
    NaCard,
}

impl GateStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            GateStatus::Pass => "PASS",
            GateStatus::Fail => "FAIL",
            GateStatus::Hold => "HOLD",
            GateStatus::NaCard => "N/A-CARD",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GateResult {
    pub status: GateStatus,
    pub detail: String,
    pub counts: BTreeMap<String, Value>,
}

impl GateResult {
    fn pass(detail: impl Into<String>) -> Self {
        Self { status: GateStatus::Pass, detail: detail.into(), counts: BTreeMap::new() }
    }

    fn fail(detail: impl Into<String>) -> Self {
        Self { status: GateStatus::Fail, detail: detail.into(), counts: BTreeMap::new() }
    }

    fn hold(detail: impl Into<String>) -> Self {
        Self { status: GateStatus::Hold, detail: detail.into(), counts: BTreeMap::new() }
    }

    fn na_card(detail: impl Into<String>) -> Self {
        Self { status: GateStatus::NaCard, detail: detail.into(), counts: BTreeMap::new() }
    }

    fn with_counts(mut self, counts: BTreeMap<String, Value>) -> Self {
        self.counts = counts;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceiptPaths {
    pub result: Option<PathBuf>,
    pub frames: Option<PathBuf>,
    pub freecam: Option<PathBuf>,
    pub run: Option<PathBuf>,
    pub receipt: Option<PathBuf>,
    pub fair: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct AuditReport {
    pub kind: &'static str,
    pub gates: BTreeMap<&'static str, GateResult>,
    pub verdict: GateStatus,
    pub reasons: Vec<String>,
    pub holds: Vec<String>,
}

impl AuditReport {
    fn from_gates(kind: &'static str, gates: BTreeMap<&'static str, GateResult>) -> Self {
        let mut reasons = Vec::new();
        let mut holds = Vec::new();
        for (id, gate) in &gates {
            match gate.status {
                GateStatus::Fail => reasons.push(format!("{id}: {}", gate.detail)),
                GateStatus::Hold | GateStatus::NaCard => holds.push(format!("{id}: {}", gate.detail)),
                GateStatus::Pass => {}
            }
        }
        Self { kind, verdict: summarize(&gates), gates, reasons, holds }
    }

    pub fn summary_line(&self) -> String {
        match self.verdict {
            GateStatus::Pass => "PASS: all gates passed".to_string(),
            GateStatus::Fail => format!("FAIL: {}", self.reasons.join("; ")),
            GateStatus::Hold => format!("HOLD: {}", self.holds.join("; ")),
            GateStatus::NaCard => {
                let card: Vec<&str> = self.holds.iter().map(String::as_str).filter(|line| line.contains("N/A-CARD") || line.contains("card")).collect();
                if card.is_empty() { format!("N/A-CARD: {}", self.holds.join("; ")) } else { format!("N/A-CARD: {}", card.join("; ")) }
            }
        }
    }

    pub fn to_json(&self) -> Value {
        let mut gates = Map::new();
        for (id, name) in GATES {
            if let Some(gate) = self.gates.get(id) {
                let mut entry = Map::new();
                entry.insert("name".into(), json!(name));
                entry.insert("status".into(), json!(gate.status.as_str()));
                entry.insert("detail".into(), json!(gate.detail));
                if !gate.counts.is_empty() {
                    entry.insert("counts".into(), json!(gate.counts));
                }
                gates.insert(id.to_string(), Value::Object(entry));
            }
        }
        json!({
            "schema": 1,
            "tool": "meridian-audit",
            "receipt": self.kind,
            "verdict": self.verdict.as_str(),
            "summary": self.summary_line(),
            "gates": gates,
            "reasons": self.reasons,
            "holds": self.holds,
        })
    }

    pub fn human_summary(&self) -> String {
        let mut out = format!("meridian-audit: {} ({})", self.verdict.as_str(), self.kind);
        out.push_str("\n");
        out.push_str(&format!("summary: {}\n", self.summary_line()));
        for (id, name) in GATES {
            if let Some(gate) = self.gates.get(id) {
                out.push_str(&format!("  {id} {name:<23} {:<8} {}\n", gate.status.as_str(), gate.detail));
            }
        }
        if !self.reasons.is_empty() {
            out.push_str("failures:\n");
            for reason in &self.reasons {
                out.push_str(&format!("  - {reason}\n"));
            }
        }
        if !self.holds.is_empty() {
            out.push_str("holds:\n");
            for hold in &self.holds {
                out.push_str(&format!("  - {hold}\n"));
            }
        }
        out
    }

    pub fn exit_code(&self) -> i32 {
        match self.verdict {
            GateStatus::Pass => 0,
            GateStatus::Fail => 1,
            GateStatus::Hold => 2,
            GateStatus::NaCard => 3,
        }
    }
}

fn summarize(gates: &BTreeMap<&'static str, GateResult>) -> GateStatus {
    if gates.values().any(|gate| gate.status == GateStatus::Fail) {
        GateStatus::Fail
    } else if gates.values().any(|gate| gate.status == GateStatus::NaCard) {
        GateStatus::NaCard
    } else if gates.values().any(|gate| gate.status == GateStatus::Hold) {
        GateStatus::Hold
    } else {
        GateStatus::Pass
    }
}

fn parse_paths(args: &[String]) -> Result<Option<ReceiptPaths>, String> {
    let mut paths = ReceiptPaths::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(None);
        }
        if arg == "--json" {
            continue;
        }
        let slot = match arg.as_str() {
            "--result" => &mut paths.result,
            "--frames" => &mut paths.frames,
            "--freecam" => &mut paths.freecam,
            "--run" => &mut paths.run,
            "--receipt" => &mut paths.receipt,
            "--fair" => &mut paths.fair,
            _ => return Err(format!("Unknown option: {arg}")),
        };
        let value = iter.next().map(|value| value.trim()).filter(|value| !value.is_empty()).ok_or(format!("{arg} needs a value."))?;
        if slot.replace(PathBuf::from(value)).is_some() {
            return Err(format!("{arg} is there twice."));
        }
    }
    if paths == ReceiptPaths::default() {
        return Err("Provide --result/--frames, --freecam/--run or --receipt/--fair.".to_string());
    }
    // --frames goes with a runner flight and with a VIrage flight, so it does not choose the set.
    let runner = paths.result.is_some();
    let virage = paths.freecam.is_some() || paths.run.is_some();
    let kit = paths.receipt.is_some() || paths.fair.is_some();
    if [runner, virage, kit].into_iter().filter(|set| *set).count() > 1 {
        return Err("Provide one receipt set: --result/--frames, --freecam/--run/--frames or --receipt/--fair.".to_string());
    }
    if kit && paths.frames.is_some() {
        return Err("--frames does not go with --receipt/--fair: a kit run has one capture per pass.".to_string());
    }
    if kit && (paths.receipt.is_none() || paths.fair.is_none()) {
        return Err("--receipt and --fair go together.".to_string());
    }
    Ok(Some(paths))
}

/// Runs the CLI, prints JSON on stdout and the readable summary on stderr, and returns the exit code.
pub fn audit_cli_main(args: Vec<String>) -> i32 {
    let paths = match parse_paths(&args) {
        Ok(Some(paths)) => paths,
        Ok(None) => {
            println!("{USAGE}");
            return 0;
        }
        Err(message) => {
            eprintln!("{USAGE}");
            let error = json!({"schema": 1, "error": {"code": "invalid_input", "message": message}});
            println!("{error}");
            return 4;
        }
    };
    let (json, summary, code) = if let (Some(receipt), Some(fair)) = (&paths.receipt, &paths.fair) {
        let report = verify_kit_receipt(receipt, fair);
        (report.to_json(), report.human_summary(), report.exit_code())
    } else {
        let report = verify_receipts(&paths);
        (report.to_json(), report.human_summary(), report.exit_code())
    };
    let json = serde_json::to_string_pretty(&json).unwrap_or_else(|_| "{}".to_string());
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{json}").and_then(|_| out.flush());
    eprintln!("{summary}");
    code
}

/// What the parity rules of the app say about an Activity Kit run.
#[derive(Debug, Clone, Default)]
pub struct KitReport {
    /// PASS, HOLD, REJECT, or FAIL when a file could not be read.
    pub verdict: &'static str,
    /// `overall` as the kit wrote it, before the parity rules.
    pub recorded_overall: Option<String>,
    pub console: Option<String>,
    pub console_values_held: Option<bool>,
    pub gates: Map<String, Value>,
    pub reasons: Vec<String>,
    pub holds: Vec<String>,
    /// Worth knowing, without a say in the verdict.
    pub warnings: Vec<String>,
    /// For each pass with a native 16-bit finding: `native_16` from its game log, `None` when no log says it.
    pub native_16: BTreeMap<String, Option<bool>>,
}

impl KitReport {
    pub fn summary_line(&self) -> String {
        match self.verdict {
            "PASS" => "PASS: all gates passed".to_string(),
            "HOLD" => format!("HOLD: {}", self.holds.join("; ")),
            verdict => format!("{verdict}: {}", self.reasons.join("; ")),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "schema": 1,
            "tool": "meridian-audit",
            "receipt": "kit",
            "verdict": self.verdict,
            "summary": self.summary_line(),
            "recorded_overall": self.recorded_overall,
            "console": self.console,
            "console_values_held": self.console_values_held,
            "gates": self.gates,
            "reasons": self.reasons,
            "holds": self.holds,
            "warnings": self.warnings,
            "native_16": self.native_16,
        })
    }

    pub fn human_summary(&self) -> String {
        let mut out = format!("meridian-audit: {} (kit)\nsummary: {}\n", self.verdict, self.summary_line());
        out.push_str(&format!("recorded overall: {}\n", self.recorded_overall.as_deref().unwrap_or("not recorded")));
        for (id, gate) in &self.gates {
            let text = |key: &str| gate[key].as_str().unwrap_or("not recorded").to_string();
            out.push_str(&format!("  {id:<7} {:<8} {}\n", text("status"), text("detail")));
        }
        for (title, lines) in [("findings", &self.reasons), ("holds", &self.holds), ("warnings", &self.warnings)] {
            if !lines.is_empty() {
                out.push_str(&format!("{title}:\n"));
                for line in lines {
                    out.push_str(&format!("  - {line}\n"));
                }
            }
        }
        out
    }

    pub fn exit_code(&self) -> i32 {
        match self.verdict {
            "PASS" => 0,
            "HOLD" => 2,
            _ => 1,
        }
    }
}

/// Verifies the receipt of an Activity Kit run with the app's parity rules (`receipt::apply_parity`).
/// Evidence that is not in the files is a HOLD, never a PASS.
pub fn verify_kit_receipt(receipt_path: &Path, fair_path: &Path) -> KitReport {
    let mut report = KitReport::default();
    let (mut gate_receipt, mut fair) = match (load_json(Some(receipt_path), "gate_receipt.json"), load_json(Some(fair_path), "fair.json")) {
        (Ok(gate_receipt), Ok(fair)) => (gate_receipt, fair),
        (gate_receipt, fair) => {
            report.verdict = "FAIL";
            report.reasons = [gate_receipt.err(), fair.err()].into_iter().flatten().collect();
            return report;
        }
    };
    report.recorded_overall = text_at(&gate_receipt, &["overall"]).map(str::to_string);
    report.console = text_at(&fair, &["console"]).map(str::to_string);
    report.console_values_held = receipt::console_values_held(&gate_receipt, &fair);
    report.native_16 = settle_native_16(&mut gate_receipt, &mut fair, fair_path);

    // The kit writes the same findings into both files. One that is only in one of them counts too.
    let mut findings = receipt::parity_problems(&fair);
    for finding in receipt::parity_problems(&gate_receipt["parity"]) {
        if !findings.contains(&finding) { findings.push(finding); }
    }
    if fair["ranOnOwnSettings"].as_bool() == Some(true) {
        findings.push("ran on the build's own settings".to_string());
    }
    let parity_holds = kit_parity_holds(&gate_receipt, &fair, report.console_values_held, !findings.is_empty());

    receipt::apply_parity(&mut gate_receipt, &fair);
    report.gates = gate_receipt["gates"].as_object().cloned().unwrap_or_default();
    let recorded = report.gates.get("Parity").and_then(|gate| text_at(gate, &["status"])).unwrap_or("").to_ascii_uppercase();
    let parity = if !findings.is_empty() {
        (recorded != "FAIL").then(|| ("FAIL", findings.join("; ")))
    } else if !parity_holds.is_empty() {
        matches!(recorded.as_str(), "" | "PASS").then(|| ("HOLD", parity_holds.join("; ")))
    } else {
        recorded.is_empty().then(|| ("PASS", "console values held, no shortcut found".to_string()))
    };
    if let Some((status, detail)) = parity {
        report.gates.insert("Parity".to_string(), json!({"status": status, "detail": detail}));
    }

    for id in KIT_GATES {
        if !report.gates.contains_key(id) { report.holds.push(format!("{id}: not recorded")); }
    }
    for (id, gate) in &report.gates {
        let detail = text_at(gate, &["detail"]).unwrap_or("no detail recorded");
        match text_at(gate, &["status"]).unwrap_or("").to_ascii_uppercase().as_str() {
            "PASS" => {}
            "FAIL" | "REJECT" if id == "Parity" && !findings.is_empty() => {
                report.reasons.extend(findings.iter().map(|finding| format!("Parity: {finding}")));
            }
            "FAIL" | "REJECT" => report.reasons.push(format!("{id}: {detail}")),
            _ => report.holds.push(format!("{id}: {detail}")),
        }
    }
    for value in [true, false] {
        let passes: Vec<&str> = report.native_16.iter().filter(|(_, found)| **found == Some(value)).map(|(pass, _)| pass.as_str()).collect();
        if !passes.is_empty() {
            report.warnings.push(format!("native_16={value} in the game log [{}]: what the card can do, not what the shaders use", passes.join(", ")));
        }
    }
    match receipt::parse_gate_receipt(&gate_receipt).and_then(|summary| summary.overall) {
        Some(Verdict::Pass) => {}
        Some(Verdict::Reject) if report.reasons.is_empty() => report.reasons.push("the kit's own overall is REJECT".to_string()),
        Some(Verdict::Reject) => {}
        Some(Verdict::Hold) if report.holds.is_empty() => report.holds.push("the kit's own overall is HOLD".to_string()),
        Some(Verdict::Hold) => {}
        None => report.holds.push("overall is missing or not PASS, HOLD or REJECT".to_string()),
    }
    let run_status = text_at(&gate_receipt, &["runStatus"]);
    if run_status != Some("COMPLETED") {
        report.holds.push(format!("runStatus is not COMPLETED: {}", run_status.unwrap_or("<missing>")));
    }
    report.verdict = if !report.reasons.is_empty() { "REJECT" } else if !report.holds.is_empty() { "HOLD" } else { "PASS" };
    report
}

/// What the fair check of a kit run leaves open. `found` is true when it already has a finding that rejects the run.
fn kit_parity_holds(gate_receipt: &Value, fair: &Value, held: Option<bool>, found: bool) -> Vec<String> {
    let mut holds = Vec::new();
    if text_at(fair, &["console"]).and_then(|value| Console::parse(value).ok()).is_none() {
        holds.push("fair.json does not say series-s or series-x".to_string());
    }
    if !fair["findings"].is_array() {
        holds.push("fair.json has no list of findings".to_string());
    }
    match held {
        Some(true) => {}
        Some(false) if found => {}
        Some(false) => holds.push("console values not confirmed".to_string()),
        None => holds.push("consoleValuesHeld is not recorded".to_string()),
    }
    for finding in kit_findings(gate_receipt, fair) {
        let kind = finding["kind"].as_str().unwrap_or("a finding without a kind");
        // An option that the build does not have is only listed, as in the kit.
        if receipt::REJECTING_FINDINGS.contains(&kind) || kind == "not in read-back" || kind == CARD_CAPABILITY { continue; }
        let hold = format!("{kind} [{}]", finding["pass"].as_str().unwrap_or("?"));
        if !holds.contains(&hold) { holds.push(hold); }
    }
    let restored: Vec<&str> = fair["restored"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !restored.is_empty() {
        holds.push(format!("the build got its own value back for {}", restored.join(", ")));
    }
    holds
}

fn kit_findings<'a>(gate_receipt: &'a Value, fair: &'a Value) -> impl Iterator<Item = &'a Value> {
    [&fair["findings"], &gate_receipt["parity"]["findings"]].into_iter().filter_map(Value::as_array).flatten()
}

const CARD_CAPABILITY: &str = "card capability";

/// The log rule of older kits took every "native 16" for lowered shader math, also the line that only says what the
/// card can do, and `fair.json` keeps no more than those words. The game logs beside it are checked again with the
/// current rule. Lowered shader math stays a finding, the card's line becomes `CARD_CAPABILITY`, and without a log
/// that tells them apart the finding is open (a HOLD). Only the values in memory change.
fn settle_native_16(gate_receipt: &mut Value, fair: &mut Value, fair_path: &Path) -> BTreeMap<String, Option<bool>> {
    let mut seen: BTreeMap<String, (Option<bool>, Option<bool>)> = BTreeMap::new();
    let dir = fair_path.parent().unwrap_or(Path::new(""));
    let lists = [fair.get_mut("findings"), gate_receipt.get_mut("parity").and_then(|parity| parity.get_mut("findings"))];
    for finding in lists.into_iter().flatten().filter_map(Value::as_array_mut).flatten() {
        let old_words = finding["line"].as_str().is_some_and(|line| line.trim().eq_ignore_ascii_case("native 16"));
        if finding["kind"].as_str() != Some("shortcut active") || !old_words { continue; }
        let pass = finding["pass"].as_str().unwrap_or("?").to_string();
        let (_, lowered) = *seen.entry(pass).or_insert_with_key(|pass| {
            // The name comes from a file: it must not lead out of the run's folder.
            if !pass.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') { return (None, None); }
            let log: String = ["game.err.log", "game.log"].iter()
                .filter_map(|name| fs::read(dir.join(format!("{pass}.{name}"))).ok())
                .map(|bytes| crate::audit::strip_ansi(&String::from_utf8_lossy(&bytes)) + "\n").collect();
            let value = [true, false].into_iter().find(|value| log.contains(&format!("native_16={value}")));
            (value, crate::audit::lowers_shader_math(&log))
        });
        match lowered {
            Some(true) => {}
            Some(false) => finding["kind"] = json!(CARD_CAPABILITY),
            None => finding["kind"] = json!("native 16-bit finding, and no game log says if shader math was lowered"),
        }
    }
    seen.into_iter().map(|(pass, (value, _))| (pass, value)).collect()
}

/// Verifies one receipt set without printing anything.
pub fn verify_receipts(paths: &ReceiptPaths) -> AuditReport {
    let virage = paths.freecam.is_some() || paths.run.is_some();
    let kind = if virage { "virage" } else { "runner" };
    let mut gates: BTreeMap<&'static str, GateResult> = BTreeMap::new();

    let module_hold = || GateResult::hold("not checked by offline receipt verifier");

    if virage {
        let (freecam_path, run_path) = locate_virage(paths);
        let freecam = load_json(freecam_path.as_deref(), "freecam.json");
        let run = load_json(run_path.as_deref(), "run.json");
        let load_errors: Vec<String> = [freecam.as_ref().err(), run.as_ref().err()].into_iter().flatten().cloned().collect();
        let freecam_doc = freecam.as_ref().ok();
        let run_doc = run.as_ref().ok();
        let mut dirs = search_dirs(&[freecam_path.as_deref(), run_path.as_deref(), paths.frames.as_deref()]);
        if let Some(path) = &freecam_path { dirs.extend(search_dirs(&[Some(path.as_path())])); }
        dirs.sort();
        dirs.dedup();

        let g0 = if load_errors.is_empty() {
            check_g0_virage(freecam_doc.unwrap(), run_doc.unwrap())
        } else {
            GateResult::fail(load_errors.join("; "))
        };
        let (g6, gpu_check) = if load_errors.is_empty() {
            let docs = [freecam_doc.unwrap(), run_doc.unwrap()];
            check_g6_virage(freecam_doc.unwrap(), run_doc.unwrap(), &docs, &dirs)
        } else {
            (GateResult::fail(format!("parity check unavailable: {}", load_errors.join("; "))), GpuCheck::Missing)
        };
        let frames_path = locate_frames(paths, freecam_path.as_deref(), run_path.as_deref());
        let frames = check_frames(frames_path.as_deref(), None, Some(run_doc.unwrap_or(&Value::Null)));
        gates.insert("G0", g0);
        gates.insert("G1", module_hold());
        gates.insert("G2", held_g2(&gpu_check));
        gates.insert("G3", frames.g3);
        gates.insert("G4", module_hold());
        gates.insert("G5", frames.g5);
        gates.insert("G6", g6);
    } else {
        let result_path = paths.result.clone();
        let result = load_json(result_path.as_deref(), "result.json");
        let dirs = search_dirs(&[result_path.as_deref(), paths.frames.as_deref()]);
        let result_doc = result.as_ref().ok();
        let g0 = match (&result, result_doc) {
            (Err(message), _) => GateResult::fail(message.clone()),
            (Ok(doc), Some(_)) => check_g0_runner(doc),
            _ => GateResult::fail("result.json could not be read"),
        };
        let frames_path = locate_frames(paths, result_path.as_deref(), None);
        let runtime = result_doc.and_then(|doc| doc.get("capture")).and_then(|capture| capture.get("runtime")).and_then(Value::as_str);
        let frames = check_frames(frames_path.as_deref(), runtime, None);
        let (g6, gpu_check) = match result_doc {
            Some(doc) => {
                let docs = [doc];
                check_g6_runner(doc, &docs, &dirs)
            }
            None => (GateResult::fail("parity check unavailable: result.json could not be read"), GpuCheck::Missing),
        };
        gates.insert("G0", g0);
        gates.insert("G1", module_hold());
        gates.insert("G2", held_g2(&gpu_check));
        gates.insert("G3", frames.g3);
        gates.insert("G4", module_hold());
        gates.insert("G5", frames.g5);
        gates.insert("G6", g6);
    }
    AuditReport::from_gates(kind, gates)
}

fn held_g2(gpu: &GpuCheck) -> GateResult {
    if let GpuCheck::One { name, discrete: false, .. } = gpu {
        GateResult::na_card(format!("not applicable: non-discrete rendering adapter '{name}' is outside the DXR 1.1+ parity card class"))
    } else {
        GateResult::hold("not checked by offline receipt verifier")
    }
}

fn locate_virage(paths: &ReceiptPaths) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut freecam = paths.freecam.clone();
    let mut run = paths.run.clone();
    if freecam.is_none() {
        if let Some(run_path) = &run {
            for base in ancestor_dirs(run_path) {
                let candidate = base.join("freecam.json");
                if candidate.is_file() { freecam = Some(candidate); break; }
            }
        }
    }
    if run.is_none() {
        if let Some(freecam_path) = &freecam {
            for base in ancestor_dirs(freecam_path) {
                let candidate = base.join("run.json");
                if candidate.is_file() { run = Some(candidate); break; }
                let measured = base.join("measured");
                if let Ok(entries) = fs::read_dir(&measured) {
                    for entry in entries.flatten() {
                        let candidate = entry.path().join("run.json");
                        if candidate.is_file() { run = Some(candidate); break; }
                    }
                }
                if run.is_some() { break; }
            }
        }
    }
    (freecam, run)
}

fn locate_frames(paths: &ReceiptPaths, primary: Option<&Path>, secondary: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = &paths.frames { return Some(path.clone()); }
    for file in [primary, secondary].into_iter().flatten() {
        for base in ancestor_dirs(file) {
            let candidate = base.join("frames.csv");
            if candidate.is_file() { return Some(candidate); }
        }
    }
    None
}

fn ancestor_dirs(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = if path.is_dir() { Some(path) } else { path.parent() };
    for _ in 0..4 {
        let Some(dir) = current else { break };
        if !out.contains(&dir.to_path_buf()) { out.push(dir.to_path_buf()); }
        current = dir.parent();
    }
    out
}

fn search_dirs(paths: &[Option<&Path>]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths.iter().flatten() {
        for dir in ancestor_dirs(path) {
            if !out.contains(&dir) { out.push(dir); }
        }
    }
    out
}

fn load_json(path: Option<&Path>, name: &str) -> Result<Value, String> {
    let Some(path) = path else {
        return Err(format!("{name} was not supplied"));
    };
    if !path.is_file() {
        return Err(format!("{name} is missing: {}", path.display()));
    }
    let text = fs::read_to_string(path).map_err(|err| format!("{name} could not be read: {err}"))?;
    let text = text.trim_start_matches('\u{feff}');
    let value: Value = serde_json::from_str(text).map_err(|err| format!("{name} is not valid JSON: {err}"))?;
    if !value.is_object() {
        return Err(format!("{name} is not a JSON object"));
    }
    Ok(value)
}

fn text_at<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let mut current = value;
    for key in keys {
        current = current.get(*key)?;
    }
    current.as_str().map(str::trim).filter(|text| !text.is_empty())
}

fn number_at(value: &Value, keys: &[&str]) -> Option<f64> {
    let mut current = value;
    for key in keys {
        current = current.get(*key)?;
    }
    current.as_f64()
}

fn valid_hex(value: &str, length: Option<usize>) -> bool {
    let value = value.trim();
    let ok_len = match length {
        Some(want) => value.len() == want,
        None => (7..=128).contains(&value.len()),
    };
    ok_len && value.chars().all(|c| c.is_ascii_hexdigit()) && value.chars().any(|c| c != '0')
}

fn valid_sha256(value: &str) -> bool {
    valid_hex(value, Some(64))
}

fn non_empty(value: Option<&str>) -> bool {
    value.is_some_and(|text| !text.trim().is_empty())
}

/// What a flight along one route must say about it.
fn check_route(result: &Value, reasons: &mut Vec<String>) {
    if !non_empty(text_at(result, &["route", "name"])) {
        reasons.push("route.name is missing".to_string());
    }
    match text_at(result, &["route", "sha256"]) {
        Some(hash) if valid_sha256(hash) => {}
        Some(hash) => reasons.push(format!("route.sha256 is not a valid SHA-256: {hash}")),
        None => reasons.push("route.sha256 is missing".to_string()),
    }
    if !number_at(result, &["route", "seconds"]).is_some_and(|seconds| seconds > 0.0) {
        reasons.push("route.seconds is missing or not positive".to_string());
    }
    if !non_empty(text_at(result, &["route", "time_of_day"])) {
        reasons.push("route.time_of_day is missing".to_string());
    }
    if !non_empty(text_at(result, &["route", "weather"])) {
        reasons.push("route.weather is missing".to_string());
    }
}

/// What a flight along a track must say about it and about each of its zones.
fn check_zones(result: &Value, reasons: &mut Vec<String>) {
    let hash = |what: &str, value: Option<&str>| match value {
        Some(hash) if valid_sha256(hash) => None,
        Some(hash) => Some(format!("{what} is not a valid SHA-256: {hash}")),
        None => Some(format!("{what} is missing")),
    };
    if !non_empty(text_at(result, &["track", "name"])) {
        reasons.push("track.name is missing".to_string());
    }
    reasons.extend(hash("track.sha256", text_at(result, &["track", "sha256"])));
    let zones = result["zones"].as_array().map(Vec::as_slice).unwrap_or_default();
    if zones.is_empty() {
        reasons.push("zones is missing or empty".to_string());
    }
    for (index, zone) in zones.iter().enumerate() {
        let what = format!("zones[{index}]");
        if !non_empty(text_at(zone, &["name"])) {
            reasons.push(format!("{what}.name is missing"));
        }
        reasons.extend(hash(&format!("{what}.route_sha256"), text_at(zone, &["route_sha256"])));
        if !number_at(zone, &["seconds"]).is_some_and(|seconds| seconds > 0.0) {
            reasons.push(format!("{what}.seconds is missing or not positive"));
        }
        if text_at(zone, &["status"]) != Some("ok") {
            reasons.push(format!("{what}.status is not ok: {}", text_at(zone, &["status"]).unwrap_or("<missing>")));
        }
    }
    let frames: Option<u64> = zones.iter().map(|zone| zone["capture"]["frames"].as_u64()).sum();
    if !zones.is_empty() && (frames.is_none() || frames != result["capture"]["frames"].as_u64()) {
        reasons.push("capture.frames is not the sum of the frames of all zones".to_string());
    }
}

fn check_g0_runner(result: &Value) -> GateResult {
    let mut reasons = Vec::new();
    if result.get("schema").and_then(Value::as_u64) != Some(1) {
        reasons.push("result.json schema is not 1".to_string());
    }
    if text_at(result, &["status"]) != Some("ok") {
        reasons.push(format!("runner status is not ok: {}", text_at(result, &["status"]).unwrap_or("<missing>")));
    }
    if result.get("game_exit_code").and_then(Value::as_i64) != Some(0) {
        reasons.push("game_exit_code is not 0".to_string());
    }
    if !non_empty(text_at(result, &["runner_version"])) {
        reasons.push("runner_version is missing".to_string());
    }
    if !non_empty(text_at(result, &["build", "exe"])) {
        reasons.push("build.exe is missing".to_string());
    }
    match text_at(result, &["build", "sha256"]) {
        Some(hash) if valid_sha256(hash) => {}
        Some(hash) => reasons.push(format!("build.sha256 is not a valid SHA-256: {hash}")),
        None => reasons.push("build.sha256 is missing".to_string()),
    }
    if !non_empty(text_at(result, &["game", "exe"])) {
        reasons.push("game.exe is missing".to_string());
    }
    match text_at(result, &["game", "blake3"]) {
        Some(hash) if valid_sha256(hash) => {}
        Some(hash) => reasons.push(format!("game.blake3 is not a valid hash: {hash}")),
        None => reasons.push("game.blake3 is missing".to_string()),
    }
    // A flight along a track has its routes in `zones`.
    if result["track"].is_object() { check_zones(result, &mut reasons); } else { check_route(result, &mut reasons); }
    if text_at(result, &["console"]).and_then(|value| Console::parse(value).ok()).is_none() {
        reasons.push("console is not series-s or series-x".to_string());
    }
    if !non_empty(text_at(result, &["capture", "tool"])) {
        reasons.push("capture.tool is missing".to_string());
    }
    match text_at(result, &["capture", "sha256"]) {
        Some(hash) if valid_sha256(hash) && hash.eq_ignore_ascii_case(crate::PRESENTMON_SHA256) => {}
        Some(hash) if valid_sha256(hash) => reasons.push(format!("capture.sha256 does not match the bundled PresentMon 2.6.1: {hash}")),
        Some(hash) => reasons.push(format!("capture.sha256 is not a valid SHA-256: {hash}")),
        None => reasons.push("capture.sha256 is missing".to_string()),
    }
    if !non_empty(text_at(result, &["capture", "runtime"])) {
        reasons.push("capture.runtime is missing".to_string());
    }
    if reasons.is_empty() {
        GateResult::pass("runner result has build, game, route and PresentMon provenance hashes")
    } else {
        GateResult::fail(reasons.join("; "))
    }
}

pub(crate) fn check_g0_virage(freecam: &Value, run: &Value) -> GateResult {
    let mut reasons = Vec::new();
    if run.get("schema").and_then(Value::as_u64) != Some(2) {
        reasons.push("run.json schema is not 2".to_string());
    }
    if text_at(run, &["status"]) != Some("complete") {
        reasons.push(format!("run.json status is not complete: {}", text_at(run, &["status"]).unwrap_or("<missing>")));
    }
    if text_at(freecam, &["status"]) != Some("complete") {
        reasons.push(format!("freecam.json status is not complete: {}", text_at(freecam, &["status"]).unwrap_or("<missing>")));
    }
    if freecam.get("complete").and_then(Value::as_bool) != Some(true) {
        reasons.push("freecam.json complete is not true".to_string());
    }
    if freecam.get("cancelled").and_then(Value::as_bool) == Some(true) {
        reasons.push("freecam.json is marked cancelled".to_string());
    }
    if freecam.get("measured").and_then(Value::as_object).is_none() {
        reasons.push("freecam.json has no measured flight".to_string());
    } else {
        if freecam["measured"].get("complete").and_then(Value::as_bool) != Some(true) {
            reasons.push("freecam.json measured.complete is not true".to_string());
        }
        if freecam["measured"].get("status").and_then(Value::as_str) != Some("complete") {
            reasons.push("freecam.json measured.status is not complete".to_string());
        }
        match text_at(freecam, &["measured", "track_sha256"]) {
            Some(hash) if valid_sha256(hash) => {}
            Some(hash) => reasons.push(format!("freecam.json measured.track_sha256 is not a valid SHA-256: {hash}")),
            None => reasons.push("freecam.json measured.track_sha256 is missing".to_string()),
        }
    }
    for (field, label) in [
        ("executable_sha256", "build.executable_sha256"),
        ("victory_sha256", "build.victory_sha256"),
        ("virage_dll_sha256", "build.virage_dll_sha256"),
    ] {
        match text_at(run, &["build", field]) {
            Some(hash) if valid_sha256(hash) => {}
            Some(hash) => reasons.push(format!("run.json {label} is not a valid SHA-256: {hash}")),
            None => reasons.push(format!("run.json {label} is missing")),
        }
    }
    if !non_empty(text_at(run, &["build", "virage_version"])) {
        reasons.push("run.json build.virage_version is missing".to_string());
    }
    if !non_empty(text_at(run, &["build", "virage_tag"])) {
        reasons.push("run.json build.virage_tag is missing".to_string());
    }
    match text_at(run, &["build", "virage_commit"]) {
        Some(commit) if valid_hex(commit, Some(40)) || valid_hex(commit, Some(64)) => {}
        Some(commit) => reasons.push(format!("run.json build.virage_commit is not a full commit hash: {commit}")),
        None => reasons.push("run.json build.virage_commit is missing".to_string()),
    }
    if let Some(boot) = text_at(run, &["boot_dll_sha256"]) {
        if !valid_sha256(boot) {
            reasons.push(format!("run.json boot_dll_sha256 is not a valid SHA-256: {boot}"));
        } else if let (Some(dll), true) = (text_at(run, &["build", "virage_dll_sha256"]), valid_sha256(text_at(run, &["build", "virage_dll_sha256"]).unwrap_or(""))) {
            if !dll.eq_ignore_ascii_case(boot) {
                reasons.push("run.json boot_dll_sha256 does not match build.virage_dll_sha256".to_string());
            }
        }
    }
    if let Some(hash) = text_at(run, &["title_settings_sha256"]) {
        if !valid_sha256(hash) {
            reasons.push(format!("run.json title_settings_sha256 is not a valid SHA-256: {hash}"));
        }
    }
    if !non_empty(text_at(run, &["track", "name"])) {
        reasons.push("run.json track.name is missing".to_string());
    }
    match text_at(run, &["track", "sha256"]) {
        Some(hash) if valid_sha256(hash) => {}
        Some(hash) => reasons.push(format!("run.json track.sha256 is not a valid SHA-256: {hash}")),
        None => reasons.push("run.json track.sha256 is missing".to_string()),
    }
    let version = text_at(run, &["build", "virage_version"]);
    match text_at(freecam, &["virage_version"]) {
        Some(v) if version.is_some_and(|wanted| v == wanted) => {}
        Some(v) => reasons.push(format!("freecam.json virage_version '{v}' does not match run.json")),
        None => reasons.push("freecam.json virage_version is missing".to_string()),
    }
    match freecam.get("tool").and_then(Value::as_object) {
        Some(tool) => {
            if !non_empty(text_at(freecam, &["tool", "exe"])) {
                reasons.push("freecam.json tool.exe is missing".to_string());
            }
            if tool.get("verified").and_then(Value::as_bool) != Some(true) {
                reasons.push("freecam.json tool pair is not verified".to_string());
            }
            match tool.get("version").and_then(Value::as_str).map(str::trim) {
                Some(v) if version.is_some_and(|wanted| v == wanted) => {}
                Some(v) => reasons.push(format!("freecam.json tool.version '{v}' does not match run.json")),
                None => reasons.push("freecam.json tool.version is missing".to_string()),
            }
        }
        None => reasons.push("freecam.json tool provenance is missing".to_string()),
    }
    if let (Some(track_hash), Some(measured_track)) = (text_at(run, &["track", "sha256"]), text_at(freecam, &["measured", "track_sha256"])) {
        if !track_hash.eq_ignore_ascii_case(measured_track) {
            reasons.push("freecam.json measured.track_sha256 does not match run.json track.sha256".to_string());
        }
    }
    reasons.extend(check_track(freecam, run));
    if reasons.is_empty() {
        GateResult::pass("freecam.json and run.json provenance hashes and versions match")
    } else {
        GateResult::fail(reasons.join("; "))
    }
}

/// A track that Meridian knows has one digest and one number of zones, and both files must agree with them. A digest
/// that no known track has can still be a valid receipt, but not one that claims to be comparable.
fn check_track(freecam: &Value, run: &Value) -> Vec<String> {
    let mut reasons = Vec::new();
    let count = |value: &Value| value.as_array().map_or(0, Vec::len);
    for (file, name, sha256, zones) in [
        ("freecam.json", text_at(freecam, &["track"]), text_at(freecam, &["measured", "track_sha256"]), freecam["zones"].as_u64().unwrap_or(0) as usize),
        ("run.json", text_at(run, &["track", "name"]), text_at(run, &["track", "sha256"]), count(&run["passes"])),
    ] {
        let named = name.and_then(Track::named);
        let flown = sha256.and_then(Track::with_sha256);
        // A name that is not recorded is no mismatch: G6 holds for it.
        if let (Some(name), Some(sha256), true) = (name, sha256, named != flown) {
            reasons.push(format!("{file} track '{name}' does not belong to the track SHA-256 {sha256}"));
        }
        if let Some(track) = named.filter(|track| track.zones != zones) {
            reasons.push(format!("{file} has {zones} zones, but track '{}' has {}", track.name, track.zones));
        }
    }
    if let Some(track) = text_at(freecam, &["track"]).and_then(Track::named) {
        let passes = count(&freecam["measured"]["passes"]);
        if passes != track.zones { reasons.push(format!("freecam.json measured has {passes} zones, but track '{}' has {}", track.name, track.zones)); }
    }
    let known = text_at(freecam, &["measured", "track_sha256"]).and_then(Track::with_sha256);
    if known.is_none() && freecam.get("comparable").and_then(Value::as_bool) == Some(true) {
        reasons.push("freecam.json comparable is true for a track that Meridian does not know".to_string());
    }
    let reference = freecam.get("reference_track").and_then(Value::as_bool);
    if reference == Some(true) && known != Some(Track::default_track()) {
        reasons.push("freecam.json reference_track is true for another track".to_string());
    }
    reasons
}

struct FrameAudit {
    g3: GateResult,
    g5: GateResult,
}

impl FrameAudit {
    fn missing(path: Option<&Path>) -> Self {
        let reason = match path {
            Some(path) if !path.is_file() => format!("PresentMon frames.csv is missing: {}", path.display()),
            Some(path) => format!("PresentMon frames.csv could not be read: {}", path.display()),
            None => "PresentMon frames.csv is missing (no --frames path or sibling frames.csv)".to_string(),
        };
        Self { g3: GateResult::fail(reason.clone()), g5: GateResult::fail(reason) }
    }

}

/// The columns of the `frames.csv` that Meridian's flight runner (and VIrage before it) writes, see `flight/frames.rs`.
const FLIGHT_COLUMNS: [&str; 7] = ["elapsed_seconds", "qpc_ticks", "qpc_hz", "swap_chain", "frametime_ms", "pass", "phase"];

/// Checks a `frames.csv` of PresentMon. `flight_run` is the `run.json` of a Freecam flight: only with it can the file
/// also be the flight runner's own. A `meridian-runner` receipt says PresentMon measured it, so there it cannot.
fn check_frames(path: Option<&Path>, expected_runtime: Option<&str>, flight_run: Option<&Value>) -> FrameAudit {
    let Some(path) = path else { return FrameAudit::missing(None) };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            let reason = if err.kind() == std::io::ErrorKind::NotFound {
                format!("PresentMon frames.csv is missing: {}", path.display())
            } else {
                format!("PresentMon frames.csv could not be read: {err}")
            };
            return FrameAudit { g3: GateResult::fail(reason.clone()), g5: GateResult::fail(reason) };
        }
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut lines = text.lines();
    let Some(header_line) = lines.next() else {
        let reason = "PresentMon frames.csv is empty".to_string();
        return FrameAudit { g3: GateResult::fail(reason.clone()), g5: GateResult::fail(reason) };
    };
    let header: Vec<&str> = header_line.split(',').map(str::trim).collect();
    if let Some(run) = flight_run.filter(|_| header == FLIGHT_COLUMNS) { return check_flight_frames(lines, run); }
    let find = |name: &str| header.iter().position(|column| *column == name);
    let required = ["ProcessID", "SwapChainAddress", "PresentRuntime", "CPUStartQPC", "MsBetweenPresents", "MsGPUBusy"];
    let mut cols = BTreeMap::new();
    let mut missing = Vec::new();
    for name in required {
        match find(name) {
            Some(index) => { cols.insert(name, index); }
            None => missing.push(name),
        }
    }
    if !missing.is_empty() {
        let reason = format!("frames.csv is not a PresentMon capture: missing column(s) {}", missing.join(", "));
        return FrameAudit { g3: GateResult::fail(reason.clone()), g5: GateResult::fail(reason) };
    }
    let norm = |name: &str| name.trim().to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
    let flag_columns: Vec<(usize, String)> = header.iter().enumerate()
        .filter(|(_, name)| {
            let n = norm(name);
            n.contains("synthetic") || n.contains("missing") || n.contains("fabricated")
        })
        .map(|(index, name)| (index, name.to_string())).collect();
    let kind_column = header.iter().position(|name| {
        let n = norm(name);
        matches!(n.as_str(), "generated" | "isgenerated" | "framegenerated" | "frametype" | "presenttype" | "framekind")
    });

    let mut g3_errors: Vec<String> = Vec::new();
    let mut g5_errors: Vec<String> = Vec::new();
    let mut rows = 0usize;
    let mut raw_frames = 0usize;
    let mut generated_frames = 0usize;
    let mut process_id: Option<&str> = None;
    let mut runtime: Option<&str> = None;
    let mut sum_ms = 0.0f64;
    for (line_index, line) in lines.enumerate() {
        if line.trim().is_empty() { continue; }
        let number = line_index + 2;
        let cells: Vec<&str> = line.split(',').map(str::trim).collect();
        if cells.len() != header.len() {
            let reason = format!("frames.csv line {number} has {} columns, expected {}", cells.len(), header.len());
            g3_errors.push(reason.clone());
            g5_errors.push(reason);
            break;
        }
        rows += 1;
        let cell = |name: &str| cells[*cols.get(name).expect("required column")];
        let pid = cell("ProcessID");
        if pid.parse::<u32>().is_err() {
            let reason = format!("frames.csv line {number} has invalid ProcessID '{pid}'");
            g3_errors.push(reason.clone());
            g5_errors.push(reason);
        }
        if let Some(first) = process_id {
            if first != pid {
                g3_errors.push(format!("frames.csv line {number} has ProcessID '{pid}', expected '{first}'"));
            }
        } else {
            process_id = Some(pid);
        }
        let chain = cell("SwapChainAddress");
        if chain.is_empty() {
            g3_errors.push(format!("frames.csv line {number} has no SwapChainAddress"));
        }
        let row_runtime = cell("PresentRuntime");
        if row_runtime.is_empty() {
            g3_errors.push(format!("frames.csv line {number} has no PresentRuntime"));
        }
        if let Some(first) = runtime {
            if first != row_runtime {
                g3_errors.push(format!("frames.csv line {number} has PresentRuntime '{row_runtime}', expected '{first}'"));
            }
        } else {
            runtime = Some(row_runtime);
        }
        if cell("CPUStartQPC") == "NA" || cell("CPUStartQPC").parse::<i64>().is_err() {
            let reason = format!("frames.csv line {number} is missing CPUStartQPC");
            g3_errors.push(reason.clone());
            g5_errors.push(reason);
        }
        match cell("MsBetweenPresents").parse::<f64>() {
            Ok(ms) if ms.is_finite() && ms >= 0.0 => sum_ms += ms,
            _ => {
                let reason = format!("frames.csv line {number} is missing MsBetweenPresents");
                g3_errors.push(reason.clone());
                g5_errors.push(reason);
            }
        }
        match cell("MsGPUBusy").parse::<f64>() {
            Ok(gpu) if gpu.is_finite() && gpu >= 0.0 => {}
            _ => {
                let reason = format!("frames.csv line {number} is missing MsGPUBusy");
                g3_errors.push(reason.clone());
                g5_errors.push(reason);
            }
        }
        for (index, name) in &flag_columns {
            let value = cells.get(*index).copied().unwrap_or("");
            if flag_is_set(value) {
                g5_errors.push(format!("frames.csv line {number} sets synthetic/missing counter flag {name}='{value}'"));
                break;
            }
        }
        if let Some(index) = kind_column {
            let value = cells.get(index).copied().unwrap_or("");
            match frame_kind(value) {
                Some(true) => generated_frames += 1,
                Some(false) => raw_frames += 1,
                None => {
                    g5_errors.push(format!("frames.csv line {number} has missing or unknown frame-kind marker '{}' in {}", value, header[index]));
                }
            }
        }
    }
    if rows == 0 {
        let reason = "PresentMon frames.csv has no frame rows".to_string();
        g3_errors.push(reason.clone());
        g5_errors.push(reason);
    }
    if sum_ms <= 0.0 && rows > 0 {
        let reason = "PresentMon frames.csv has no positive frame time".to_string();
        g3_errors.push(reason.clone());
        g5_errors.push(reason);
    }
    if let (Some(expected), Some(found)) = (expected_runtime, runtime) {
        if !expected.trim().is_empty() && expected.trim() != found {
            g3_errors.push(format!("frames.csv PresentRuntime '{found}' does not match result capture.runtime '{expected}'"));
        }
    }
    if kind_column.is_none() {
        raw_frames = rows;
        generated_frames = 0;
    }
    g3_errors.truncate(6);
    g5_errors.truncate(6);
    let mut g3_counts = BTreeMap::new();
    g3_counts.insert("frames".to_string(), json!(rows));
    if let Some(pid) = process_id { g3_counts.insert("process_id".to_string(), json!(pid)); }
    if let Some(rt) = runtime { g3_counts.insert("runtime".to_string(), json!(rt)); }
    let mut g5_counts = BTreeMap::new();
    g5_counts.insert("frames".to_string(), json!(rows));
    g5_counts.insert("raw_frames".to_string(), json!(raw_frames));
    g5_counts.insert("generated_frames".to_string(), json!(generated_frames));
    let g3 = if g3_errors.is_empty() {
        GateResult::pass(format!("PresentMon frames.csv: {rows} valid rows, process {}, runtime {}", process_id.unwrap_or("?"), runtime.unwrap_or("?") )).with_counts(g3_counts)
    } else {
        GateResult::fail(g3_errors.join("; ")).with_counts(g3_counts)
    };
    let split_note = if kind_column.is_some() { "generated split from frame-kind column" } else { "generated not applicable (no frame-kind column)" };
    let g5 = if g5_errors.is_empty() {
        GateResult::pass(format!("frame accounting: raw={raw_frames}, generated={generated_frames}; {split_note}; no missing or synthetic counter flags")).with_counts(g5_counts)
    } else {
        GateResult::fail(g5_errors.join("; ")).with_counts(g5_counts)
    };
    FrameAudit { g3, g5 }
}

/// Checks the flight runner's own `frames.csv`: one row per observed DXGI present, with its QPC time. Every frame time is
/// calculated again from those times, and the averages in `run.json` must come from exactly these frames.
///
/// The file has no process, runtime, GPU time or fence column. G3 therefore holds instead of passing on them.
fn check_flight_frames<'a>(lines: impl Iterator<Item = &'a str>, run: &Value) -> FrameAudit {
    const TOLERANCE_MS: f64 = 0.001;
    let mut errors: Vec<String> = Vec::new();
    let mut rows = 0usize;
    let mut clock: Option<i64> = None;
    // The last frame of each swap chain (QPC time and pass), and the number and sum of its frame times.
    let mut chains: BTreeMap<&str, (i64, u64, usize, f64)> = BTreeMap::new();
    for (line_index, line) in lines.enumerate() {
        if line.trim().is_empty() { continue; }
        let number = line_index + 2;
        let cells: Vec<&str> = line.split(',').map(str::trim).collect();
        let &[_, ticks, hz, chain, frame_time, pass, phase] = cells.as_slice() else {
            errors.push(format!("frames.csv line {number} has {} columns, expected {}", cells.len(), FLIGHT_COLUMNS.len()));
            break;
        };
        rows += 1;
        let (Ok(ticks), Some(hz), Ok(pass)) = (ticks.parse::<i64>(), hz.parse::<i64>().ok().filter(|hz| *hz > 0), pass.parse::<u64>()) else {
            errors.push(format!("frames.csv line {number} has an invalid qpc_ticks, qpc_hz or pass"));
            continue;
        };
        if chain.is_empty() || phase.is_empty() { errors.push(format!("frames.csv line {number} has no swap_chain or no phase")); }
        if *clock.get_or_insert(hz) != hz { errors.push(format!("frames.csv line {number} has another qpc_hz than the lines before")); }
        let before = chains.get(chain).copied();
        let (mut count, mut sum) = before.map_or((0, 0.0), |(_, _, count, sum)| (count, sum));
        // Between two passes the camera moves, so the first frame of a pass has no frame time.
        let interval = before.filter(|(_, last_pass, ..)| *last_pass == pass).map(|(then, ..)| i128::from(ticks) - i128::from(then));
        match (interval, frame_time) {
            (Some(ticks), _) if ticks < 0 => errors.push(format!("frames.csv line {number} goes back in time")),
            (None | Some(0), "") => {}
            (None | Some(0), _) => errors.push(format!("frames.csv line {number} has a frame time, but no earlier frame of its pass")),
            (Some(_), "") => errors.push(format!("frames.csv line {number} is missing frametime_ms")),
            (Some(ticks), text) => {
                let presented = (ticks * 1000) as f64 / hz as f64;
                match text.parse::<f64>() {
                    Ok(ms) if (ms - presented).abs() <= TOLERANCE_MS => { count += 1; sum += ms; }
                    _ => errors.push(format!("frames.csv line {number} has frametime_ms '{text}', but its presents are {presented:.4} ms apart")),
                }
            }
        }
        chains.insert(chain, (ticks, pass, count, sum));
    }
    let frame_times: usize = chains.values().map(|(_, _, count, _)| count).sum();
    if frame_times == 0 { errors.push("frames.csv has no frame times".to_string()); }

    // The averages are those of the swap chain with the most frame times.
    let mut g5_errors = errors.clone();
    let summary = &run["summary"];
    let recorded = (text_at(summary, &["swap_chain"]), summary["samples"].as_u64(), summary["fps_mean"].as_f64());
    if let (Some(chain), Some(samples), Some(fps)) = recorded {
        let (count, sum) = chains.get(chain).map_or((0, 0.0), |(_, _, count, sum)| (*count, *sum));
        if count as u64 != samples { g5_errors.push(format!("run.json summary has {samples} frame times, frames.csv has {count} for swap chain {chain}")); }
        if chains.values().any(|(_, _, other, _)| *other > count) { g5_errors.push(format!("run.json summary uses swap chain {chain}, but another one has more frames")); }
        let measured = if sum > 0.0 { 1000.0 * count as f64 / sum } else { 0.0 };
        if (measured - fps).abs() > 0.001 { g5_errors.push(format!("run.json summary has {fps:.3} FPS, the frames give {measured:.3}")); }
    } else {
        g5_errors.push("run.json summary has no swap_chain, samples or fps_mean to compare the frames with".to_string());
    }

    errors.truncate(6);
    g5_errors.truncate(6);
    let counts: BTreeMap<String, Value> = [("frames", rows), ("frame_times", frame_times), ("swap_chains", chains.len())].into_iter()
        .map(|(name, count)| (name.to_string(), json!(count))).collect();
    let g3 = if errors.is_empty() {
        GateResult::hold(format!("flight runner frames.csv: {rows} presents in order; it records no process, runtime, GPU time or fence waits"))
    } else {
        GateResult::fail(errors.join("; "))
    };
    let g5 = if g5_errors.is_empty() {
        GateResult::pass(format!("frame accounting: {rows} observed presents, {frame_times} frame times match their QPC times and the run.json averages; \
            no frame-kind column, so G6 checks that frame generation is off"))
    } else {
        GateResult::fail(g5_errors.join("; "))
    };
    FrameAudit { g3: g3.with_counts(counts.clone()), g5: g5.with_counts(counts) }
}

fn flag_is_set(value: &str) -> bool {
    let text = value.trim().to_ascii_lowercase();
    if text.is_empty() || matches!(text.as_str(), "0" | "false" | "no" | "off" | "none" | "ok") { return false; }
    if let Ok(number) = text.parse::<f64>() { return number != 0.0; }
    true
}

fn frame_kind(value: &str) -> Option<bool> {
    let text = value.trim().to_ascii_lowercase();
    match text.as_str() {
        "raw" | "original" | "normal" | "presented" | "displayed" | "0" | "false" | "no" | "host" => Some(false),
        "generated" | "fg" | "framegen" | "frame_gen" | "1" | "true" | "yes" => Some(true),
        _ => None,
    }
}

#[derive(Debug, Clone)]
enum GpuCheck {
    Missing,
    One { name: String, driver: String, discrete: bool },
    Ambiguous(Vec<String>),
    None,
    Mismatch(String),
}

#[derive(Debug, Default)]
struct GpuEvidence {
    gpus: Vec<Value>,
    nvidia_smi: Option<String>,
    hw_gpu_name: Option<String>,
    vram_mb: Option<f64>,
    recorded_names: Vec<String>,
}

fn gather_gpu_evidence(dirs: &[PathBuf], docs: &[&Value]) -> GpuEvidence {
    let mut evidence = GpuEvidence::default();
    for dir in dirs {
        if let Some(value) = read_optional_json(&dir.join("pc-info.json")) {
            collect_gpu_fields(&value, &mut evidence, true);
        }
        if let Some(value) = read_optional_json(&dir.join("hw-meta.json")) {
            collect_gpu_fields(&value, &mut evidence, false);
        }
    }
    for doc in docs {
        collect_gpu_fields(doc, &mut evidence, true);
    }
    evidence
}

fn read_optional_json(path: &Path) -> Option<Value> {
    if !path.is_file() { return None; }
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

fn collect_gpu_fields(value: &Value, out: &mut GpuEvidence, allow_gpu_list: bool) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                let n = key.trim().to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
                if allow_gpu_list && n == "gpus" && out.gpus.is_empty() {
                    match item {
                        Value::Array(list) => out.gpus = list.clone(),
                        Value::Object(_) => out.gpus = vec![item.clone()],
                        _ => {}
                    }
                }
                if n == "nvidiasmi" {
                    if let Some(text) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if out.nvidia_smi.is_none() { out.nvidia_smi = Some(text.to_string()); }
                    }
                }
                if matches!(n.as_str(), "vramtotalmb" | "vrammb" | "gpumemorymb") {
                    if let Some(number) = item.as_f64().filter(|number| *number > 0.0) {
                        if out.vram_mb.is_none() { out.vram_mb = Some(number); }
                    }
                }
                if matches!(n.as_str(), "gpuname" | "reportedgpu" | "renderinggpu" | "gpu") {
                    if let Some(text) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if !out.recorded_names.iter().any(|name| name.eq_ignore_ascii_case(text)) {
                            out.recorded_names.push(text.to_string());
                        }
                        if n == "gpuname" && out.hw_gpu_name.is_none() { out.hw_gpu_name = Some(text.to_string()); }
                    } else if let Some(name) = item.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                        if !out.recorded_names.iter().any(|recorded| recorded.eq_ignore_ascii_case(name)) {
                            out.recorded_names.push(name.to_string());
                        }
                    }
                }
                if item.is_object() || item.is_array() {
                    collect_gpu_fields(item, out, allow_gpu_list);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                if item.is_object() || item.is_array() { collect_gpu_fields(item, out, allow_gpu_list); }
            }
        }
        _ => {}
    }
}

fn check_gpu(evidence: &GpuEvidence) -> GpuCheck {
    if evidence.gpus.is_empty() {
        return GpuCheck::Missing;
    }
    match pc_info::pick_reported_gpu(&evidence.gpus, evidence.nvidia_smi.as_deref(), evidence.hw_gpu_name.as_deref(), evidence.vram_mb) {
        ReportedGpu::None => GpuCheck::None,
        ReportedGpu::Ambiguous(names) => GpuCheck::Ambiguous(names),
        ReportedGpu::One(gpu) => {
            let name = gpu.get("name").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
            if name.is_empty() { return GpuCheck::None; }
            for recorded in &evidence.recorded_names {
                if !recorded.trim().is_empty() && !crate::hw_meta::gpu_names_match(recorded, &name) && !crate::hw_meta::gpu_names_match(&name, recorded) {
                    return GpuCheck::Mismatch(format!("rendering GPU mismatch: recorded '{}' does not match selected '{}'", recorded, name));
                }
            }
            let driver = gpu.get("driver").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
            GpuCheck::One { name: name.clone(), driver, discrete: pc_info::is_discrete_gpu_name(&name) }
        }
    }
}

fn gpu_result_detail(gpu: &GpuCheck) -> (Option<String>, Option<String>) {
    match gpu {
        GpuCheck::One { name, driver, .. } => {
            let driver = if driver.is_empty() { String::new() } else { format!(" ({driver})") };
            (Some(format!("rendering GPU {name}{driver}")), None)
        }
        GpuCheck::Ambiguous(names) => (None, Some(format!("rendering GPU is ambiguous across adapters: {}", names.join(", ")))),
        GpuCheck::None => (None, Some("no rendering GPU was recorded in pc-info.json".to_string())),
        GpuCheck::Mismatch(reason) => (None, Some(reason.clone())),
        GpuCheck::Missing => (None, None),
    }
}

#[derive(Default)]
struct ParityValues {
    resolution: Vec<String>,
    upscaler: Vec<String>,
    frame_generation: Vec<String>,
}

fn push_distinct(list: &mut Vec<String>, value: String) {
    let value = value.trim().to_string();
    if !value.is_empty() && !list.iter().any(|item| item.eq_ignore_ascii_case(&value)) {
        list.push(value);
    }
}

fn normalize_resolution(value: &str) -> Option<String> {
    let text = value.trim().to_ascii_lowercase().replace(' ', "").replace('*', "x").replace('×', "x");
    let (w, h) = text.split_once('x')?;
    let (w, h) = (w.trim_matches('x'), h.trim_matches('x'));
    if w.is_empty() || h.is_empty() { return None; }
    if !w.chars().all(|c| c.is_ascii_digit()) || !h.chars().all(|c| c.is_ascii_digit()) { return None; }
    Some(format!("{w}x{h}"))
}

fn resolution_value(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => normalize_resolution(text),
        Value::Object(map) => {
            let w = map.get("width").and_then(value_number_string)?;
            let h = map.get("height").and_then(value_number_string)?;
            normalize_resolution(&format!("{w}x{h}"))
        }
        _ => None,
    }
}

fn value_number_string(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.trim().to_string()),
        _ => None,
    }
}

fn collect_parity_json(value: &Value, out: &mut ParityValues) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                let n = key.trim().to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
                match n.as_str() {
                    "resolution" | "titleresolution" => {
                        if let Some(res) = resolution_value(item) { push_distinct(&mut out.resolution, res); }
                    }
                    "upscaler" => {
                        if let Some(text) = item.as_str() { push_distinct(&mut out.upscaler, text.to_string()); }
                        else if let Some(text) = item.get("value").and_then(Value::as_str) { push_distinct(&mut out.upscaler, text.to_string()); }
                    }
                    "framegeneration" | "framegen" | "fg" => {
                        if let Some(text) = item.as_str() { push_distinct(&mut out.frame_generation, text.to_string()); }
                        else if let Some(flag) = item.as_bool() { push_distinct(&mut out.frame_generation, if flag { "on" } else { "off" }.to_string()); }
                        else if let Some(number) = item.as_u64() { push_distinct(&mut out.frame_generation, number.to_string()); }
                    }
                    _ => {}
                }
                if item.is_object() || item.is_array() {
                    collect_parity_json(item, out);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                if item.is_object() || item.is_array() { collect_parity_json(item, out); }
            }
        }
        _ => {}
    }
}

fn parse_picture_ini(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut in_picture = false;
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").split('#').next().unwrap_or("").trim();
        if line.is_empty() { continue; }
        if line.starts_with('[') && line.ends_with(']') {
            in_picture = line[1..line.len() - 1].trim().eq_ignore_ascii_case("picture");
            continue;
        }
        if !in_picture { continue; }
        if let Some((key, value)) = line.split_once('=') {
            let key_norm: String = key.trim().to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            out.insert(key_norm, value.trim().to_string());
        }
    }
    out
}

fn find_settings_ini(dirs: &[PathBuf]) -> Option<String> {
    for dir in dirs {
        for rel in [
            Path::new("settings").join("7952987A").join("settings.ini"),
            Path::new("data").join("7952987A").join("settings.ini"),
            Path::new("7952987A").join("settings.ini"),
            PathBuf::from("settings.ini"),
        ] {
            let path = dir.join(&rel);
            if path.is_file() {
                if let Ok(text) = fs::read_to_string(&path) { return Some(text); }
            }
        }
    }
    None
}

fn collect_parity(freecam: Option<&Value>, run: Option<&Value>, dirs: &[PathBuf]) -> ParityValues {
    let mut values = ParityValues::default();
    if let Some(ini) = find_settings_ini(dirs) {
        let picture = parse_picture_ini(&ini);
        if let Some(res) = picture.get("resolution").and_then(|value| normalize_resolution(value)) { push_distinct(&mut values.resolution, res); }
        if let Some(value) = picture.get("upscaler") { push_distinct(&mut values.upscaler, value.clone()); }
        if let Some(value) = picture.get("framegeneration") { push_distinct(&mut values.frame_generation, value.clone()); }
    }
    for doc in [freecam, run].into_iter().flatten() {
        collect_parity_json(doc, &mut values);
    }
    values
}

fn single_value(field: &str, values: &[String]) -> Result<Option<String>, String> {
    if values.len() > 1 {
        Err(format!("conflicting {field} records: {}", values.join(", ")))
    } else {
        Ok(values.first().cloned())
    }
}

fn is_off(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "off" | "none" | "disabled" | "false" | "0" | "no")
}

/// Returns the mismatches. What no file records goes to `holds`: a default that should apply is no evidence.
fn check_parity_values(console: Console, values: &ParityValues, notes: &mut Vec<String>, holds: &mut Vec<String>) -> Vec<String> {
    let mut reasons = Vec::new();
    match single_value("resolution", &values.resolution) {
        Err(err) => reasons.push(err),
        Ok(Some(actual)) => {
            if actual != console.resolution() {
                reasons.push(format!("resolution mismatch: recorded {actual}, console {} requires {}", console.id(), console.resolution()));
            } else {
                notes.push(format!("resolution {actual}"));
            }
        }
        Ok(None) => holds.push(format!("resolution not recorded (console {} requires {})", console.id(), console.resolution())),
    }
    match single_value("upscaler", &values.upscaler) {
        Err(err) => reasons.push(err),
        Ok(Some(actual)) => {
            if actual.eq_ignore_ascii_case("default") {
                holds.push("upscaler recorded as 'default', which does not say that it was off".to_string());
            } else if !is_off(&actual) {
                reasons.push(format!("upscaler is not off: recorded '{actual}'"));
            } else {
                notes.push(format!("upscaler {actual}"));
            }
        }
        Ok(None) => holds.push("upscaler not recorded (must be off)".to_string()),
    }
    match single_value("frame generation", &values.frame_generation) {
        Err(err) => reasons.push(err),
        Ok(Some(actual)) => {
            if !is_off(&actual) {
                reasons.push(format!("frame generation is not off: recorded '{actual}'"));
            } else {
                notes.push(format!("frame generation {actual}"));
            }
        }
        Ok(None) => holds.push("frame generation not recorded (must be off)".to_string()),
    }
    reasons
}

fn console_from_launch(run: &Value) -> Option<String> {
    let args = run.get("launch").and_then(|launch| launch.get("args")).and_then(Value::as_array)?;
    let values: Vec<&str> = args.iter().filter_map(Value::as_str).collect();
    for pair in values.windows(2) {
        if pair[0] == "--console" {
            return Some(pair[1].trim().to_string());
        }
    }
    values.iter().find_map(|arg| arg.strip_prefix("--console=").map(|value| value.trim().to_string()))
}

fn g6_result(gpu: &GpuCheck, reasons: Vec<String>, mut holds: Vec<String>, notes: &[String]) -> GateResult {
    if !reasons.is_empty() {
        return GateResult::fail(reasons.join("; "));
    }
    if matches!(gpu, GpuCheck::Missing) {
        holds.push("rendering GPU evidence not supplied (pc-info.json with gpus missing)".to_string());
    }
    if !holds.is_empty() {
        return GateResult::hold(format!("{}; recorded: {}", holds.join("; "), notes.join(", ")));
    }
    GateResult::pass(notes.join(", "))
}

fn check_g6_virage(freecam: &Value, run: &Value, docs: &[&Value], dirs: &[PathBuf]) -> (GateResult, GpuCheck) {
    let mut reasons = Vec::new();
    let mut notes = Vec::new();
    let mut holds = Vec::new();
    let freecam_console = text_at(freecam, &["console"]).and_then(|value| Console::parse(value).ok());
    let run_console_text = console_from_launch(run);
    let run_console = run_console_text.as_deref().and_then(|value| Console::parse(value).ok());
    let console = match (freecam_console, run_console) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(a), Some(b)) => {
            reasons.push(format!("console mismatch: freecam.json {} vs run.json {}", a.id(), b.id()));
            None
        }
        (None, _) => {
            reasons.push("freecam.json console is missing or not series-s/series-x".to_string());
            None
        }
        (_, None) => {
            reasons.push(format!("run.json launch has no valid --console argument: {}", run_console_text.unwrap_or_else(|| "<missing>".to_string())));
            None
        }
    };
    if let Some(console) = console {
        notes.push(format!("console {}", console.id()));
        let values = collect_parity(Some(freecam), Some(run), dirs);
        reasons.extend(check_parity_values(console, &values, &mut notes, &mut holds));
    }
    if freecam.get("closest_values").and_then(Value::as_array).is_some_and(|list| !list.is_empty()) {
        reasons.push("freecam.json nearest-value substitutions (closest_values) are present".to_string());
    }
    match freecam.get("comparable").and_then(Value::as_bool) {
        Some(true) => {}
        Some(false) => reasons.push("freecam.json comparable is false".to_string()),
        None => holds.push("freecam.json comparable is not recorded".to_string()),
    }
    if freecam.get("reference_track").and_then(Value::as_bool) == Some(false) && freecam.get("track").and_then(Value::as_str) == Some(crate::freecam::TRACK) {
        reasons.push("freecam.json reference_track is false for the reference track".to_string());
    }
    match (text_at(freecam, &["track"]), text_at(run, &["track", "name"])) {
        (Some(ft), Some(rt)) if ft == rt => notes.push(format!("track {ft}")),
        (Some(ft), Some(rt)) => reasons.push(format!("track mismatch: freecam.json '{ft}' vs run.json '{rt}'")),
        _ => holds.push("track name not recorded in both freecam.json and run.json".to_string()),
    }
    let evidence = gather_gpu_evidence(dirs, docs);
    let gpu = check_gpu(&evidence);
    let (gpu_ok, gpu_problem) = gpu_result_detail(&gpu);
    if let Some(ok) = &gpu_ok { notes.push(ok.clone()); }
    if let Some(problem) = &gpu_problem { reasons.push(problem.clone()); }
    (g6_result(&gpu, reasons, holds, &notes), gpu)
}

fn check_g6_runner(result: &Value, docs: &[&Value], dirs: &[PathBuf]) -> (GateResult, GpuCheck) {
    let mut reasons = Vec::new();
    let mut notes = Vec::new();
    let mut holds = Vec::new();
    let console_text = text_at(result, &["console"]);
    let console = console_text.and_then(|value| Console::parse(value).ok());
    if let Some(console) = console {
        notes.push(format!("console {}", console.id()));
        let values = collect_parity(Some(result), None, dirs);
        reasons.extend(check_parity_values(console, &values, &mut notes, &mut holds));
    } else {
        reasons.push(format!("console is missing or not series-s/series-x: {}", console_text.unwrap_or("<missing>")));
    }
    let evidence = gather_gpu_evidence(dirs, docs);
    let gpu = check_gpu(&evidence);
    let (gpu_ok, gpu_problem) = gpu_result_detail(&gpu);
    if let Some(ok) = &gpu_ok { notes.push(ok.clone()); }
    if let Some(problem) = &gpu_problem { reasons.push(problem.clone()); }
    (g6_result(&gpu, reasons, holds, &notes), gpu)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SERIAL: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let id = SERIAL.fetch_add(1, Ordering::Relaxed);
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            let dir = std::env::temp_dir().join(format!("meridian-audit-{name}-{stamp}-{id}"));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path { &self.0 }

        fn write(&self, rel: &str, text: &str) -> PathBuf {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() { fs::create_dir_all(parent).unwrap(); }
            fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const HASH_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    const HASH_D: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    const PRESENTMON_HEADER: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,PresentMode,TimeInQPC,MsBetweenPresents,CPUStartQPC,MsGPUBusy";
    const PRESENTMON_ROWS: &str = "game.exe,42,0xABC,DXGI,Hardware: Independent Flip,10000000,16.0,9990000,8.0\n\
game.exe,42,0xABC,DXGI,Hardware: Independent Flip,10016000,16.5,10000000,8.5\n\
game.exe,42,0xABC,DXGI,Hardware: Independent Flip,10032500,16.2,10016000,8.2\n";

    fn pc_info_one_gpu() -> &'static str {
        r#"{"gpus":[{"name":"NVIDIA GeForce RTX 5070","driver":"32.0.16.1742"}],"nvidiaSmi":"NVIDIA GeForce RTX 5070, 12227 MiB, 617.42"}"#
    }

    fn runner_result() -> Value {
        json!({
            "schema": 1,
            "runner_version": "0.2.1",
            "status": "ok",
            "reason": null,
            "build": {"exe": "build.exe", "sha256": HASH_A},
            "game": {"exe": "game.exe", "blake3": HASH_B},
            "console": "series-s",
            "route": {"name": "station-pan", "sha256": HASH_C, "seconds": 60.0, "time_of_day": "12:00", "weather": "CLEAR"},
            "camera": {"lag_frames": 1, "samples": 60},
            "capture": {"tool": "PresentMon 2.6.1", "sha256": crate::PRESENTMON_SHA256, "runtime": "DXGI", "frames": 3, "seconds": 0.049, "fps": 61.0},
            "game_exit_code": 0
        })
    }

    fn picture_ini(resolution: &str) -> String {
        format!("[picture]\nresolution = {resolution}\nupscaler = off\nframe_generation = off\n")
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    fn zones(count: usize) -> Value {
        Value::Array((1..=count).map(|index| json!({"index": index, "status": "complete"})).collect())
    }

    fn virage_fixture(dir: &TestDir, settings_ini: Option<&str>, run_console: &str, freecam_console: &str) -> ReceiptPaths {
        dir.write("pc-info.json", pc_info_one_gpu());
        dir.write("frames.csv", &format!("{PRESENTMON_HEADER}\n{PRESENTMON_ROWS}"));
        if let Some(ini) = settings_ini {
            dir.write("settings/7952987A/settings.ini", ini);
        }
        let track = crate::console::REFERENCE_TRACK_SHA256;
        let freecam = json!({
            "kind": "freecam",
            "slug": "larp-6a9850",
            "build": "larp",
            "console": freecam_console,
            "console_label": "Series S",
            "fps_cap": 240,
            "rules": "2026-12-23-uniform",
            "status": "complete",
            "complete": true,
            "cancelled": false,
            "comparable": true,
            "reference_track": true,
            "track": crate::freecam::TRACK,
            "zones": 6,
            "virage_version": "0.1.0+dora.1",
            "tool": {"exe": "virage.exe", "version": "0.1.0+dora.1", "verified": true},
            "closest_values": [],
            "measured": {"status": "complete", "complete": true, "frames": 3, "track_sha256": track, "passes": zones(6)}
        });
        let run = json!({
            "schema": 2,
            "status": "complete",
            "build": {
                "executable_sha256": HASH_A,
                "victory_sha256": HASH_B,
                "virage_dll_sha256": HASH_C,
                "virage_version": "0.1.0+dora.1",
                "virage_tag": "v0.1.0-dora.1",
                "virage_commit": COMMIT
            },
            "boot_dll_sha256": HASH_C,
            "title_settings_sha256": HASH_D,
            "track": {"name": crate::freecam::TRACK, "sha256": track},
            "passes": zones(6),
            "launch": {"args": ["--console", run_console]},
            "summary": {"samples": 3}
        });
        let fc_path = dir.write("freecam.json", &freecam.to_string());
        let run_path = dir.write("run.json", &run.to_string());
        ReceiptPaths { freecam: Some(fc_path), run: Some(run_path), ..ReceiptPaths::default() }
    }

    #[test]
    fn all_pass_gates_summarize_to_pass() {
        let mut gates = BTreeMap::new();
        for (id, _) in GATES {
            gates.insert(id, GateResult::pass("ok"));
        }
        assert_eq!(summarize(&gates), GateStatus::Pass);
        let mut failing = gates.clone();
        failing.insert("G3", GateResult::fail("counter missing"));
        assert_eq!(summarize(&failing), GateStatus::Fail);
        let mut holding = gates;
        holding.insert("G1", GateResult::hold("not checked"));
        assert_eq!(summarize(&holding), GateStatus::Hold);
    }

    #[test]
    fn clean_runner_receipt_passes_automated_checks_and_holds_unchecked_gates() {
        let dir = TestDir::new("runner-pass");
        let result = dir.write("result.json", &runner_result().to_string());
        dir.write("frames.csv", &format!("{PRESENTMON_HEADER}\n{PRESENTMON_ROWS}"));
        dir.write("pc-info.json", pc_info_one_gpu());
        dir.write("settings.ini", &picture_ini("1920x1080"));
        let report = verify_receipts(&ReceiptPaths { result: Some(result), ..ReceiptPaths::default() });
        assert_eq!(report.kind, "runner");
        assert_eq!(report.gates["G0"].status, GateStatus::Pass, "{:?}", report.gates["G0"]);
        assert_eq!(report.gates["G3"].status, GateStatus::Pass, "{:?}", report.gates["G3"]);
        assert_eq!(report.gates["G5"].status, GateStatus::Pass, "{:?}", report.gates["G5"]);
        assert_eq!(report.gates["G6"].status, GateStatus::Pass, "{:?}", report.gates["G6"]);
        for id in ["G1", "G2", "G4"] {
            assert_eq!(report.gates[id].status, GateStatus::Hold, "{id}");
            assert_eq!(report.gates[id].detail, "not checked by offline receipt verifier");
        }
        assert!(report.reasons.is_empty(), "{:?}", report.reasons);
        assert_eq!(report.verdict, GateStatus::Hold, "unchecked gates hold until evidence is supplied");
        assert_eq!(report.gates["G5"].counts["raw_frames"], json!(3));
        assert_eq!(report.gates["G5"].counts["generated_frames"], json!(0));
    }

    #[test]
    fn missing_frames_file_fails_closed() {
        let dir = TestDir::new("missing-frames");
        let result = dir.write("result.json", &runner_result().to_string());
        let report = verify_receipts(&ReceiptPaths { result: Some(result), ..ReceiptPaths::default() });
        assert_eq!(report.gates["G3"].status, GateStatus::Fail);
        assert_eq!(report.gates["G5"].status, GateStatus::Fail);
        assert!(report.gates["G3"].detail.contains("frames.csv"), "{}", report.gates["G3"].detail);
        assert_eq!(report.verdict, GateStatus::Fail);
    }

    #[test]
    fn missing_receipt_file_fails_closed() {
        let dir = TestDir::new("missing-receipt");
        let report = verify_receipts(&ReceiptPaths {
            freecam: Some(dir.path().join("missing-freecam.json")),
            run: Some(dir.path().join("missing-run.json")),
            ..ReceiptPaths::default()
        });
        assert_eq!(report.verdict, GateStatus::Fail);
        assert!(report.reasons.iter().any(|reason| reason.contains("missing")), "{:?}", report.reasons);
    }

    #[test]
    fn clean_virage_receipt_passes_parity_and_gpu_match() {
        let dir = TestDir::new("virage-pass");
        let ini = "[picture]\nresolution = 1920x1080\nupscaler = off\nframe_generation = off\n";
        let paths = virage_fixture(&dir, Some(ini), "series-s", "series-s");
        let report = verify_receipts(&paths);
        assert_eq!(report.kind, "virage");
        assert_eq!(report.gates["G0"].status, GateStatus::Pass, "{:?}", report.gates["G0"]);
        assert_eq!(report.gates["G3"].status, GateStatus::Pass, "{:?}", report.gates["G3"]);
        assert_eq!(report.gates["G5"].status, GateStatus::Pass, "{:?}", report.gates["G5"]);
        assert_eq!(report.gates["G6"].status, GateStatus::Pass, "{:?}", report.gates["G6"]);
        assert!(report.gates["G6"].detail.contains("NVIDIA GeForce RTX 5070"), "{}", report.gates["G6"].detail);
        assert_eq!(report.verdict, GateStatus::Hold);
    }

    #[test]
    fn parity_mismatch_fails_g6() {
        let dir = TestDir::new("parity-upscaler");
        let ini = "[picture]\nresolution = 1920x1080\nupscaler = dlss\nframe_generation = off\n";
        let paths = virage_fixture(&dir, Some(ini), "series-s", "series-s");
        let report = verify_receipts(&paths);
        assert_eq!(report.gates["G6"].status, GateStatus::Fail);
        assert!(report.gates["G6"].detail.contains("upscaler"), "{}", report.gates["G6"].detail);
        assert_eq!(report.verdict, GateStatus::Fail);

        let dir2 = TestDir::new("parity-console");
        let ini2 = "[picture]\nresolution = 1920x1080\nupscaler = off\nframe_generation = off\n";
        let paths2 = virage_fixture(&dir2, Some(ini2), "series-x", "series-s");
        let report2 = verify_receipts(&paths2);
        assert_eq!(report2.gates["G6"].status, GateStatus::Fail);
        assert!(report2.gates["G6"].detail.contains("console mismatch"), "{}", report2.gates["G6"].detail);
    }

    #[test]
    fn synthetic_or_missing_counter_fails_g5() {
        let dir = TestDir::new("synthetic");
        let result = dir.write("result.json", &runner_result().to_string());
        dir.write("pc-info.json", pc_info_one_gpu());
        let header = "Application,ProcessID,SwapChainAddress,PresentRuntime,TimeInQPC,MsBetweenPresents,CPUStartQPC,MsGPUBusy,SyntheticCounter";
        dir.write("frames.csv", &format!("{header}\ngame.exe,42,0xABC,DXGI,10000000,16.0,9990000,8.0,1\n"));
        let report = verify_receipts(&ReceiptPaths { result: Some(result), ..ReceiptPaths::default() });
        assert_eq!(report.gates["G5"].status, GateStatus::Fail);
        assert!(report.gates["G5"].detail.to_ascii_lowercase().contains("synthetic"), "{}", report.gates["G5"].detail);
        assert_eq!(report.verdict, GateStatus::Fail);
    }

    const FLIGHT_HEADER: &str = "elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase";
    /// Two passes of the flight runner: 16 and 24 ms, then 20 ms. That is 50 FPS.
    const FLIGHT_ROWS: &str = "0.0,1000000,10000000,00AB,,1,flight\r\n0.016,1160000,10000000,00AB,16.0,1,quarter\r\n\
0.04,1400000,10000000,00AB,24.0,1,quarter\r\n9.0,91000000,10000000,00AB,,2,flight\r\n9.02,91200000,10000000,00AB,20.0,2,flight\r\n";

    /// The receipt of a flight with this `frames.csv` and this `summary` in its `run.json`.
    fn flight_report(frames: &str, summary: Value) -> AuditReport {
        let dir = TestDir::new("flight-frames");
        let paths = virage_fixture(&dir, Some(&picture_ini("1920x1080")), "series-s", "series-s");
        dir.write("frames.csv", frames);
        let run = paths.run.as_ref().unwrap();
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(run).unwrap()).unwrap();
        doc["summary"] = summary;
        fs::write(run, doc.to_string()).unwrap();
        verify_receipts(&paths)
    }

    fn flight_summary() -> Value { json!({"swap_chain": "00AB", "samples": 3, "fps_mean": 50.0}) }

    #[test]
    fn a_track_needs_every_zone_and_all_their_frames() {
        let zone = |name: &str, frames: u64| json!({"name": name, "route_sha256": HASH_C, "seconds": 60.0, "status": "ok", "capture": {"frames": frames}});
        let mut result = runner_result();
        result["track"] = json!({"name": "meridian-city", "sha256": HASH_D});
        result["route"] = json!({"name": null, "sha256": null, "seconds": null, "time_of_day": null, "weather": null});
        result["zones"] = json!([zone("coast", 1), zone("house", 2)]);
        let checked = check_g0_runner(&result);
        assert_eq!(checked.status, GateStatus::Pass, "{}", checked.detail);
        type Change = fn(&mut Value);
        let broken: [(&str, Change); 6] = [
            ("track.sha256 is missing", |r| r["track"]["sha256"] = Value::Null),
            ("zones is missing or empty", |r| r["zones"] = json!([])),
            ("zones[1].status is not ok: failed", |r| r["zones"][1]["status"] = json!("failed")),
            ("zones[0].route_sha256 is not a valid SHA-256", |r| r["zones"][0]["route_sha256"] = json!("abc")),
            ("capture.frames is not the sum", |r| r["zones"][1]["capture"]["frames"] = json!(1)),
            ("route.name is missing", |r| r["track"] = Value::Null),
        ];
        for (reason, change) in broken {
            let mut result = result.clone();
            change(&mut result);
            let checked = check_g0_runner(&result);
            assert!(checked.status == GateStatus::Fail && checked.detail.contains(reason), "{reason}: {}", checked.detail);
        }
    }

    #[test]
    fn frames_of_the_flight_runner_pass_g5_and_hold_g3() {
        let report = flight_report(&format!("{FLIGHT_HEADER}\r\n{FLIGHT_ROWS}"), flight_summary());
        let (g3, g5) = (&report.gates["G3"], &report.gates["G5"]);
        assert_eq!(g5.status, GateStatus::Pass, "{g5:?}");
        assert_eq!((&g5.counts["frames"], &g5.counts["frame_times"], &g5.counts["swap_chains"]), (&json!(5), &json!(3), &json!(1)));
        assert_eq!(g3.status, GateStatus::Hold, "the file has no evidence for G3: {g3:?}");
        assert!(report.reasons.is_empty(), "{:?}", report.reasons);
        assert_eq!(report.verdict, GateStatus::Hold);
        // Another swap chain with fewer frames, such as an overlay, is not in the averages.
        let overlay = "9.03,91300000,10000000,00CD,,2,flight\r\n9.04,91400000,10000000,00CD,10.0,2,flight\r\n";
        let report = flight_report(&format!("{FLIGHT_HEADER}\r\n{FLIGHT_ROWS}{overlay}"), flight_summary());
        assert_eq!(report.gates["G5"].status, GateStatus::Pass, "{:?}", report.gates["G5"]);
    }

    #[test]
    fn frames_of_the_flight_runner_that_do_not_add_up_fail() {
        for (from, to, word) in [
            (",16.0,1", ",12.0,1", "16.0000 ms apart"),
            (",16.0,1", ",,1", "is missing frametime_ms"),
            (",16.0,1", ",NaN,1", "'NaN'"),
            (",16.0,1,quarter", ",16.0,1", "has 6 columns"),
            (",,2,flight", ",20.0,2,flight", "no earlier frame of its pass"),
            ("1400000,", "1100000,", "goes back in time"),
            ("1160000,10000000", "1160000,0", "invalid qpc_ticks"),
            ("1160000,10000000", "1160000,20000000", "another qpc_hz"),
            ("16.0,1,quarter", "16.0,1,", "no phase"),
        ] {
            assert!(FLIGHT_ROWS.contains(from), "{from}");
            let report = flight_report(&format!("{FLIGHT_HEADER}\r\n{}", FLIGHT_ROWS.replacen(from, to, 1)), flight_summary());
            for id in ["G3", "G5"] {
                assert_eq!(report.gates[id].status, GateStatus::Fail, "{id} {to}");
                assert!(report.gates[id].detail.contains(word), "{id} {to}: {}", report.gates[id].detail);
            }
        }
        let empty = flight_report(&format!("{FLIGHT_HEADER}\r\n"), flight_summary());
        assert!(empty.gates["G5"].detail.contains("no frame times"), "{}", empty.gates["G5"].detail);
    }

    #[test]
    fn averages_that_are_not_those_of_the_frames_fail_g5() {
        for (summary, word) in [
            (json!({"swap_chain": "00AB", "samples": 4, "fps_mean": 50.0}), "has 4 frame times"),
            (json!({"swap_chain": "00AB", "samples": 3, "fps_mean": 60.0}), "60.000 FPS"),
            (json!({"swap_chain": "00CD", "samples": 3, "fps_mean": 50.0}), "another one has more frames"),
            (json!({"samples": 3}), "no swap_chain"),
            (Value::Null, "no swap_chain"),
        ] {
            let report = flight_report(&format!("{FLIGHT_HEADER}\r\n{FLIGHT_ROWS}"), summary);
            assert_eq!(report.gates["G5"].status, GateStatus::Fail, "{word}");
            assert!(report.gates["G5"].detail.contains(word), "{word}: {}", report.gates["G5"].detail);
        }
    }

    #[test]
    fn frames_of_another_layout_or_of_another_receipt_still_fail() {
        // One column more or less is not the flight runner's file.
        for header in ["elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass", "elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase,synthetic"] {
            let report = flight_report(&format!("{header}\r\n"), flight_summary());
            assert!(report.gates["G5"].detail.contains("not a PresentMon capture"), "{}", report.gates["G5"].detail);
        }
        // meridian-runner measures with PresentMon and says so in its receipt.
        let dir = TestDir::new("flight-frames-runner");
        let result = dir.write("result.json", &runner_result().to_string());
        dir.write("frames.csv", &format!("{FLIGHT_HEADER}\r\n{FLIGHT_ROWS}"));
        let report = verify_receipts(&ReceiptPaths { result: Some(result), ..ReceiptPaths::default() });
        assert_eq!(report.gates["G5"].status, GateStatus::Fail);
    }

    #[test]
    fn frames_go_with_a_runner_and_with_a_virage_receipt() {
        for list in [
            &["--freecam", "f.json", "--run", "r.json", "--frames", "x.csv"][..],
            &["--frames", "x.csv", "--freecam", "f.json", "--run", "r.json"],
            &["--result", "r.json", "--frames", "x.csv"],
            &["--receipt", "g.json", "--fair", "f.json"],
        ] {
            assert!(matches!(parse_paths(&args(list)), Ok(Some(_))), "{list:?}");
        }
        for (list, word) in [
            (&["--result", "r.json", "--freecam", "f.json"][..], "one receipt set"),
            (&["--result", "r.json", "--run", "r.json", "--frames", "x.csv"], "one receipt set"),
            (&["--receipt", "g.json", "--fair", "f.json", "--result", "r.json"], "one receipt set"),
            (&["--receipt", "g.json", "--fair", "f.json", "--frames", "x.csv"], "one capture per pass"),
            (&["--receipt", "g.json"], "go together"),
            (&["--fair", "f.json"], "go together"),
            (&["--fair"], "needs a value"),
            (&[], "Provide"),
        ] {
            let error = parse_paths(&args(list)).unwrap_err();
            assert!(error.contains(word), "{list:?}: {error}");
        }
    }

    #[test]
    fn g6_never_passes_on_what_no_file_records() {
        let g6 = |ini: Option<&str>| {
            let dir = TestDir::new("g6-virage");
            verify_receipts(&virage_fixture(&dir, ini, "series-s", "series-s")).gates["G6"].clone()
        };
        assert_eq!(g6(Some(&picture_ini("1920x1080"))).status, GateStatus::Pass);
        for (ini, word) in [
            (None, "resolution not recorded"),
            (Some("[picture]\nupscaler = off\nframe_generation = off\n"), "resolution not recorded"),
            (Some("[picture]\nresolution = native\nupscaler = off\nframe_generation = off\n"), "resolution not recorded"),
            (Some("[picture]\nresolution = 1920x1080\nframe_generation = off\n"), "upscaler not recorded"),
            (Some("[picture]\nresolution = 1920x1080\nupscaler = default\nframe_generation = off\n"), "upscaler recorded as 'default'"),
            (Some("[picture]\nresolution = 1920x1080\nupscaler = off\n"), "frame generation not recorded"),
        ] {
            let gate = g6(ini);
            assert_eq!(gate.status, GateStatus::Hold, "{ini:?}: {}", gate.detail);
            assert!(gate.detail.contains(word), "{ini:?}: {}", gate.detail);
        }
        // A recorded mismatch is a FAIL, also when something else is not recorded.
        assert_eq!(g6(Some("[picture]\nresolution = 1280x720\n")).status, GateStatus::Fail);

        // The runner's result.json has no picture settings of its own.
        let dir = TestDir::new("g6-runner");
        let result = dir.write("result.json", &runner_result().to_string());
        dir.write("pc-info.json", pc_info_one_gpu());
        let gate = verify_receipts(&ReceiptPaths { result: Some(result), ..ReceiptPaths::default() }).gates["G6"].clone();
        assert_eq!(gate.status, GateStatus::Hold, "{}", gate.detail);
    }

    #[test]
    fn g6_holds_without_comparable_or_track() {
        for (file, key) in [("freecam.json", "comparable"), ("freecam.json", "track"), ("run.json", "track")] {
            let dir = TestDir::new("g6-missing-key");
            let paths = virage_fixture(&dir, Some(&picture_ini("1920x1080")), "series-s", "series-s");
            let path = dir.path().join(file);
            let mut doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            doc.as_object_mut().unwrap().remove(key);
            fs::write(&path, doc.to_string()).unwrap();
            let gate = verify_receipts(&paths).gates["G6"].clone();
            assert_eq!(gate.status, GateStatus::Hold, "{file} {key}: {}", gate.detail);
            assert!(gate.detail.contains(key), "{file} {key}: {}", gate.detail);
        }
    }

    /// G0 of a clean receipt after `change` to its freecam.json and run.json.
    fn g0_after(change: impl Fn(&mut Value, &mut Value)) -> GateResult {
        let dir = TestDir::new("g0-track");
        let paths = virage_fixture(&dir, Some(&picture_ini("1920x1080")), "series-s", "series-s");
        let read = |path: &Option<PathBuf>| -> Value { serde_json::from_str(&fs::read_to_string(path.as_ref().unwrap()).unwrap()).unwrap() };
        let (mut freecam, mut run) = (read(&paths.freecam), read(&paths.run));
        change(&mut freecam, &mut run);
        dir.write("freecam.json", &freecam.to_string());
        dir.write("run.json", &run.to_string());
        let report = verify_receipts(&paths);
        if report.gates["G0"].status == GateStatus::Pass {
            assert_eq!(report.gates["G6"].status, GateStatus::Pass, "{:?}", report.gates["G6"]);
        }
        report.gates["G0"].clone()
    }

    fn fly(track: &Track, freecam: &mut Value, run: &mut Value) {
        freecam["track"] = json!(track.name);
        freecam["zones"] = json!(track.zones);
        freecam["reference_track"] = json!(track == Track::default_track());
        freecam["measured"]["track_sha256"] = json!(track.sha256);
        freecam["measured"]["passes"] = zones(track.zones);
        run["track"] = json!({"name": track.name, "sha256": track.sha256});
        run["passes"] = zones(track.zones);
    }

    #[test]
    fn every_known_track_passes_with_its_own_digest_and_zones() {
        for track in &crate::console::TRACKS {
            let gate = g0_after(|freecam, run| fly(track, freecam, run));
            assert_eq!(gate.status, GateStatus::Pass, "{}: {}", track.name, gate.detail);
        }
    }

    #[test]
    fn a_track_with_another_digest_or_another_number_of_zones_fails() {
        let [v1, v2] = &crate::console::TRACKS;
        type Change<'a> = Box<dyn Fn(&mut Value, &mut Value) + 'a>;
        let cases: Vec<(&str, Change)> = vec![
            ("freecam.json track 'virage-reference-v2' does not belong", Box::new(|f, r| { fly(v1, f, r); f["track"] = json!(v2.name); })),
            ("run.json track 'virage-reference' does not belong", Box::new(|f, r| { fly(v2, f, r); r["track"]["name"] = json!(v1.name); })),
            ("measured.track_sha256 does not match run.json", Box::new(|f, r| { fly(v2, f, r); f["measured"]["track_sha256"] = json!(v1.sha256); })),
            ("track 'virage-reference-v2' does not belong", Box::new(|f, r| {
                fly(v2, f, r);
                f["measured"]["track_sha256"] = json!(HASH_A);
                r["track"]["sha256"] = json!(HASH_A);
            })),
            ("track that Meridian does not know", Box::new(|f, r| {
                f["track"] = json!("my-track");
                f["measured"]["track_sha256"] = json!(HASH_A);
                r["track"] = json!({"name": "my-track", "sha256": HASH_A});
            })),
            ("freecam.json has 6 zones, but track 'virage-reference-v2' has 7", Box::new(|f, r| { fly(v2, f, r); f["zones"] = json!(6); })),
            ("run.json has 6 zones", Box::new(|f, r| { fly(v2, f, r); r["passes"] = zones(6); })),
            ("freecam.json measured has 8 zones", Box::new(|f, r| { fly(v2, f, r); f["measured"]["passes"] = zones(8); })),
            ("run.json has 7 zones, but track 'virage-reference' has 6", Box::new(|_, r| r["passes"] = zones(7))),
            ("reference_track is true for another track", Box::new(|f, r| { fly(v2, f, r); f["reference_track"] = json!(true); })),
        ];
        for (word, change) in cases {
            let gate = g0_after(change);
            assert_eq!(gate.status, GateStatus::Fail, "{word}: {}", gate.detail);
            assert!(gate.detail.contains(word), "{word}: {}", gate.detail);
        }
    }

    fn kit_receipt() -> Value {
        let gate = json!({"status": "PASS", "detail": "ok"});
        json!({"overall": "PASS", "runStatus": "COMPLETED", "gates": {"G1": gate, "G2": gate, "G3": gate, "G4": gate, "Item5": gate}})
    }

    fn kit_fair() -> Value {
        json!({"console": "series-x", "consoleValuesHeld": true, "ranOnOwnSettings": false, "restored": [], "findings": [
            {"pass": "city", "kind": "not in read-back", "keys": ["texture_level_bias"]}]})
    }

    fn kit_audit(dir: &TestDir, receipt: &Value, fair: &Value) -> KitReport {
        let receipt = dir.write("gate_receipt.json", &receipt.to_string());
        let fair = dir.write("fair.json", &fair.to_string());
        verify_kit_receipt(&receipt, &fair)
    }

    #[test]
    fn a_clean_kit_receipt_passes() {
        let dir = TestDir::new("kit-pass");
        let report = kit_audit(&dir, &kit_receipt(), &kit_fair());
        assert_eq!((report.verdict, report.exit_code()), ("PASS", 0), "{}", report.human_summary());
        assert_eq!(report.gates["Parity"]["status"], "PASS");
    }

    fn native_16(pass: &str) -> Value {
        json!({"pass": pass, "kind": "shortcut active", "what": "shader math lowered (16-bit / fast options)", "line": "native 16"})
    }

    #[test]
    fn a_kit_receipt_that_says_pass_is_rejected_for_what_its_fair_check_found() {
        let dir = TestDir::new("kit-reject");
        dir.write("city.game.err.log", "host device: native 16-bit shader ops \u{1b}[3mnative_16\u{1b}[0m\u{1b}[2m=\u{1b}[0mtrue\n");
        let mut fair = kit_fair();
        fair["consoleValuesHeld"] = json!(false);
        fair["findings"] = json!([
            {"pass": "city", "kind": "console values not held", "wrong": {"async_compute_enabled": "want on, got off"}}, native_16("city")]);
        let report = kit_audit(&dir, &kit_receipt(), &fair);
        assert_eq!((report.verdict, report.exit_code()), ("REJECT", 1));
        assert_eq!(report.recorded_overall.as_deref(), Some("PASS"));
        assert_eq!(report.gates["Parity"]["status"], "FAIL");
        assert_eq!(report.reasons, ["Parity: console values not held: async_compute_enabled (want on, got off) [city]"]);
        assert_eq!(report.warnings, ["native_16=true in the game log [city]: what the card can do, not what the shaders use"]);
        assert!(report.holds.is_empty(), "{:?}", report.holds);
    }

    #[test]
    fn what_the_card_can_do_in_16_bit_is_only_a_warning() {
        let dir = TestDir::new("kit-native-16");
        dir.write("city.game.err.log", "host device: native 16-bit shader ops native_16=true\n");
        dir.write("prologue.game.log", "host device: native 16-bit shader ops native_16=false\n");
        let mut fair = kit_fair();
        fair["findings"] = json!([native_16("city"), native_16("prologue")]);
        // The kit writes the findings into its receipt too.
        let mut receipt = kit_receipt();
        receipt["parity"] = fair.clone();
        let report = kit_audit(&dir, &receipt, &fair);
        assert_eq!((report.verdict, report.exit_code()), ("PASS", 0), "{}", report.human_summary());
        assert_eq!(report.warnings.len(), 2, "{:?}", report.warnings);
        assert!(report.human_summary().contains("native_16=true in the game log [city]"));
        assert_eq!(report.to_json()["native_16"], json!({"city": true, "prologue": false}));
        assert_eq!(report.to_json()["warnings"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_native_16_finding_is_only_dropped_when_the_log_clears_it() {
        let card = "host device: native 16-bit shader ops native_16=true\n";
        for (log, verdict) in [
            (Some(format!("{card}LARP_SHADER_OPT=3\n")), "REJECT"),
            (Some(format!("{card}LARP_NATIVE_F16=1\n")), "REJECT"),
            (Some("host device: native 16-bit asked=true\n".to_string()), "REJECT"),
            (Some("nothing about it\n".to_string()), "HOLD"),
            (None, "HOLD"),
        ] {
            let dir = TestDir::new("kit-native-16-real");
            if let Some(log) = &log { dir.write("city.game.err.log", log); }
            let mut fair = kit_fair();
            fair["findings"] = json!([native_16("city")]);
            let report = kit_audit(&dir, &kit_receipt(), &fair);
            assert_eq!(report.verdict, verdict, "{log:?}: {}", report.human_summary());
        }
        // A finding that keeps more than the old words is the current rule's own: no second look.
        let dir = TestDir::new("kit-native-16-new");
        dir.write("city.game.err.log", card);
        let mut fair = kit_fair();
        fair["findings"] = json!([native_16("city")]);
        fair["findings"][0]["line"] = json!("native 16-bit asked=true");
        assert_eq!(kit_audit(&dir, &kit_receipt(), &fair).verdict, "REJECT");
    }

    #[test]
    fn a_kit_receipt_without_evidence_holds() {
        let dir = TestDir::new("kit-hold");
        let mut cases: Vec<(&str, Value, Value)> = Vec::new();
        for key in ["overall", "runStatus", "gates"] {
            let mut receipt = kit_receipt();
            receipt.as_object_mut().unwrap().remove(key);
            cases.push((key, receipt, kit_fair()));
        }
        for key in ["console", "consoleValuesHeld", "findings"] {
            let mut fair = kit_fair();
            fair.as_object_mut().unwrap().remove(key);
            cases.push((key, kit_receipt(), fair));
        }
        for (key, value) in [
            ("consoleValuesHeld", json!(false)),
            ("restored", json!(["LARP_X"])),
            ("findings", json!([{"pass": "city", "kind": "no read-back"}])),
            ("findings", json!([{"pass": "city", "kind": "a new kind"}])),
        ] {
            let mut fair = kit_fair();
            fair[key] = value;
            cases.push((key, kit_receipt(), fair));
        }
        let mut one_gate_less = kit_receipt();
        one_gate_less["gates"].as_object_mut().unwrap().remove("Item5");
        cases.push(("Item5", one_gate_less, kit_fair()));
        cases.push(("empty", json!({}), json!({})));
        for (name, receipt, fair) in cases {
            let report = kit_audit(&dir, &receipt, &fair);
            assert_eq!((report.verdict, report.exit_code()), ("HOLD", 2), "{name}: {}", report.human_summary());
        }
    }

    #[test]
    fn a_kit_receipt_rejects_a_failed_gate_own_settings_and_its_own_verdict() {
        let dir = TestDir::new("kit-own");
        let mut failed = kit_receipt();
        failed["gates"]["Item5"] = json!({"status": "FAIL", "detail": "frame generation was on in: city"});
        let mut own = kit_fair();
        own["ranOnOwnSettings"] = json!(true);
        let mut said = kit_receipt();
        said["overall"] = json!("REJECT");
        // The kit's own Parity gate can say PASS or HOLD next to a finding that is only in the receipt.
        let mut inside = kit_receipt();
        inside["parity"] = json!({"consoleValuesHeld": true, "findings": [{"pass": "city", "kind": "black picture"}]});
        inside["gates"]["Parity"] = json!({"status": "HOLD", "detail": "x"});
        for (receipt, fair, word) in [
            (failed, kit_fair(), "Item5: frame generation was on"),
            (kit_receipt(), own, "own settings"),
            (said, kit_fair(), "overall is REJECT"),
            (inside, kit_fair(), "black picture [city]"),
        ] {
            let report = kit_audit(&dir, &receipt, &fair);
            assert_eq!((report.verdict, report.exit_code()), ("REJECT", 1), "{word}");
            assert!(report.summary_line().contains(word), "{}", report.summary_line());
        }
    }

    #[test]
    fn a_kit_file_that_cannot_be_read_fails() {
        let dir = TestDir::new("kit-unreadable");
        let receipt = dir.write("gate_receipt.json", &format!("\u{feff}{}", kit_receipt()));
        let fair = dir.write("fair.json", &format!("\u{feff}{}", kit_fair()));
        assert_eq!(verify_kit_receipt(&receipt, &fair).verdict, "PASS", "a BOM is no problem");
        for other in [dir.path().join("none.json"), dir.write("broken.json", "{")] {
            for report in [verify_kit_receipt(&other, &fair), verify_kit_receipt(&receipt, &other)] {
                assert_eq!((report.verdict, report.exit_code(), report.reasons.len()), ("FAIL", 1, 1));
            }
        }
    }

    #[test]
    fn a_pass_name_never_leads_out_of_the_run_folder() {
        let dir = TestDir::new("kit-names");
        dir.write("city.game.log", "native_16=true\n");
        dir.write("run/x", "");
        let mut fair = kit_fair();
        fair["findings"] = json!([{"pass": "../city", "kind": "shortcut active", "what": "x", "line": "native 16"}]);
        let receipt = dir.write("run/gate_receipt.json", &kit_receipt().to_string());
        let fair = dir.write("run/fair.json", &fair.to_string());
        let report = verify_kit_receipt(&receipt, &fair);
        assert_eq!(report.verdict, "HOLD");
        assert_eq!(report.native_16["../city"], None);
    }
}
