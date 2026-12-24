use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Gate verdict serialized as PASS, HOLD or REJECT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Verdict {
    Pass,
    Hold,
    Reject,
}

impl Verdict {
    fn parse(text: &str) -> Option<Verdict> {
        let trimmed = text.trim();
        if trimmed.eq_ignore_ascii_case("PASS") {
            Some(Verdict::Pass)
        } else if trimmed.eq_ignore_ascii_case("HOLD") {
            Some(Verdict::Hold)
        } else if trimmed.eq_ignore_ascii_case("REJECT") {
            Some(Verdict::Reject)
        } else {
            None
        }
    }
}

/// Summary of a gate receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptSummary {
    pub overall: Option<Verdict>,
    pub reasons: Vec<String>,
    pub run_status: Option<String>,
}

fn short_detail(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= 160 {
        Some(collapsed)
    } else {
        let mut out: String = collapsed.chars().take(157).collect();
        out.push_str("...");
        Some(out)
    }
}

/// Tolerant parse of `gate_receipt.json`. Returns None when the file is missing,
/// unreadable or not valid JSON. Odd or missing fields become None or empty.
#[allow(dead_code)]
pub fn read_gate_receipt(path: &Path) -> Option<ReceiptSummary> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    parse_gate_receipt(&value)
}

/// Same as `read_gate_receipt`, for a receipt already parsed as JSON
/// (for example read straight out of a result zip).
pub fn parse_gate_receipt(value: &serde_json::Value) -> Option<ReceiptSummary> {
    let mut value = value.clone();
    apply_parity(&mut value, &serde_json::Value::Null);
    let obj = value.as_object()?;

    let overall = obj
        .get("overall")
        .and_then(|v| v.as_str())
        .and_then(Verdict::parse);
    let run_status = obj
        .get("runStatus")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut reasons = Vec::new();
    if let Some(gates) = obj.get("gates").and_then(|v| v.as_object()) {
        for (gate, info) in gates {
            let status = info
                .get("status")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(status) = status.as_deref() {
                if status.eq_ignore_ascii_case("PASS") {
                    continue;
                }
            }
            let status_label = status.as_deref().unwrap_or("UNKNOWN");
            let detail = info.get("detail").and_then(|v| v.as_str()).and_then(short_detail);
            let reason = match detail {
                Some(detail) => format!("{}: {} {}", gate, status_label, detail),
                None => format!("{}: {}", gate, status_label),
            };
            reasons.push(reason);
        }
    }

    Some(ReceiptSummary {
        overall,
        reasons,
        run_status,
    })
}

/// If the console's values held, from the receipt and the run's `fair.json`. One `false` is enough.
pub fn console_values_held(receipt: &serde_json::Value, fair: &serde_json::Value) -> Option<bool> {
    let said = [&fair["consoleValuesHeld"], &receipt["parity"]["consoleValuesHeld"]];
    said.iter().filter_map(|held| held.as_bool()).reduce(|a, b| a && b)
}

/// Findings of the kit's fair check that rule out publishing.
pub const REJECTING_FINDINGS: [&str; 3] = ["shortcut active", "console values not held", "black picture"];

/// Makes the verdict of a kit receipt agree with the fair check of its run. A kit from before 23 Dec 2026 has no
/// `Parity` gate and can say PASS next to a shortcut or a wrong console value it found itself. The gate is added
/// here by the rules of `run_bench.ps1`: a finding is a FAIL, values that are only not confirmed are a HOLD.
/// The file itself does not change. A second call changes nothing.
pub fn apply_parity(receipt: &mut serde_json::Value, fair: &serde_json::Value) {
    if !receipt.is_object() {
        return;
    }
    let mut problems = parity_problems(&receipt["parity"]);
    if problems.is_empty() {
        problems = parity_problems(fair);
    }
    let (status, verdict, detail) = if !problems.is_empty() {
        ("FAIL", Verdict::Reject, problems.join("; "))
    } else if console_values_held(receipt, fair) == Some(false) {
        ("HOLD", Verdict::Hold, "console values not confirmed".to_string())
    } else {
        return;
    };
    let known = receipt["gates"]["Parity"]["status"].as_str().is_some_and(|status| !status.trim().eq_ignore_ascii_case("PASS"));
    if !known {
        if !receipt["gates"].is_object() {
            receipt["gates"] = serde_json::json!({});
        }
        receipt["gates"]["Parity"] = serde_json::json!({"status": status, "detail": detail});
    }
    let overall = receipt["overall"].as_str().and_then(Verdict::parse);
    if overall == Some(Verdict::Pass) || (overall == Some(Verdict::Hold) && verdict == Verdict::Reject) {
        receipt["overall"] = serde_json::json!(verdict);
    }
}

/// What a kit's own fair check found that rules out publishing, each finding once with the passes it was in.
pub fn parity_problems(parity: &serde_json::Value) -> Vec<String> {
    let mut problems: Vec<(String, Vec<&str>)> = Vec::new();
    for finding in parity["findings"].as_array().into_iter().flatten() {
        let Some(kind) = finding["kind"].as_str() else { continue };
        if !REJECTING_FINDINGS.contains(&kind) {
            continue;
        }
        let wrong = finding["wrong"].as_object().map(|wrong| {
            wrong.iter().map(|(key, value)| format!("{key} ({})", value.as_str().unwrap_or("?"))).collect::<Vec<_>>().join(", ")
        });
        let what = match finding["what"].as_str().map(str::to_string).or(wrong) {
            Some(what) => format!("{kind}: {what}"),
            None => kind.to_string(),
        };
        let pass = finding["pass"].as_str().unwrap_or("?");
        match problems.iter_mut().find(|(known, _)| *known == what) {
            Some((_, passes)) => passes.push(pass),
            None => problems.push((what, vec![pass])),
        }
    }
    problems.into_iter().map(|(what, passes)| format!("{what} [{}]", passes.join(", "))).collect()
}

/// Streaming SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{:02x}", byte);
    }
    Ok(hex)
}

/// Ready marker written next to a packed result zip as `<stem>.ready`.
/// Serialized with camelCase field names. `schema` is 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadyMarker {
    pub schema: u32,
    pub build: String,
    pub commit: Option<String>,
    pub console: Option<String>,
    pub status: String,
    pub complete: bool,
    pub verdict: Option<Verdict>,
    pub publishable: bool,
    pub zip: String,
    pub bytes: u64,
    pub sha256: String,
    pub ready_utc: String,
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_sibling(final_path: &Path, tag: &str) -> PathBuf {
    let mut name: OsString = final_path.as_os_str().to_os_string();
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    name.push(format!(".{}.{}.{}.tmp", tag, pid, n));
    PathBuf::from(name)
}

fn write_atomic(final_path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = final_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let temp = temp_sibling(final_path, "write");
    let result = (|| -> io::Result<()> {
        fs::write(&temp, bytes)?;
        fs::rename(&temp, final_path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn format_utc(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = duration.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, minute, second
    )
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Writes `<zip>.sha256` and `<zip dir>/<zip stem>.ready` via temp files and rename.
pub fn write_ready_marker(
    zip: &Path,
    build: &str,
    commit: Option<&str>,
    console: Option<&str>,
    status: &str,
    complete: bool,
    receipt: Option<&ReceiptSummary>,
) -> io::Result<ReadyMarker> {
    let metadata = fs::metadata(zip)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "zip path is not a file",
        ));
    }
    let bytes = metadata.len();
    let sha256 = sha256_file(zip)?;
    let zip_name = zip
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let verdict = receipt.and_then(|r| r.overall);
    let publishable = complete && verdict == Some(Verdict::Pass);
    let marker = ReadyMarker {
        schema: 1,
        build: build.to_string(),
        commit: commit.map(|s| s.to_string()),
        console: console.map(|s| s.to_string()),
        status: status.to_string(),
        complete,
        verdict,
        publishable,
        zip: zip_name.clone(),
        bytes,
        sha256: sha256.clone(),
        ready_utc: format_utc(SystemTime::now()),
    };

    let sha_path = append_suffix(zip, ".sha256");
    let sha_text = format!("{} *{}\n", sha256, zip_name);
    write_atomic(&sha_path, sha_text.as_bytes())?;

    let ready_path = zip.with_extension("ready");
    let json = serde_json::to_vec_pretty(&marker)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    write_atomic(&ready_path, &json)?;

    Ok(marker)
}

/// Recomputes the zip hash next to `<stem>.ready` and compares it with the marker.
#[allow(dead_code)]
pub fn verify_ready_marker(ready: &Path) -> Result<bool, String> {
    let text = fs::read_to_string(ready).map_err(|e| format!("read marker failed: {}", e))?;
    let text = text.trim_start_matches('\u{feff}');
    let marker: ReadyMarker =
        serde_json::from_str(text).map_err(|e| format!("parse marker failed: {}", e))?;
    let parent = ready.parent().unwrap_or_else(|| Path::new("."));
    let zip_path = if !marker.zip.is_empty()
        && !marker.zip.contains('/')
        && !marker.zip.contains('\\')
    {
        parent.join(&marker.zip)
    } else {
        ready.with_extension("zip")
    };
    let actual = sha256_file(&zip_path).map_err(|e| format!("hash zip failed: {}", e))?;
    let size = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
    Ok(size == marker.bytes && actual == marker.sha256)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "dora-receipt-test-{}-{}-{}",
                tag,
                std::process::id(),
                n
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            TempDir { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn sha256_known_bytes() {
        let dir = TempDir::new("sha");
        let empty = dir.path.join("empty.bin");
        fs::write(&empty, b"").unwrap();
        assert_eq!(
            sha256_file(&empty).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let abc = dir.path.join("abc.bin");
        fs::write(&abc, b"abc").unwrap();
        assert_eq!(
            sha256_file(&abc).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let missing = dir.path.join("missing.bin");
        assert!(sha256_file(&missing).is_err());
    }

    #[test]
    fn parse_pass_receipt() {
        let dir = TempDir::new("pass");
        let path = dir.path.join("gate_receipt.json");
        let body = r#"{
            "overall": "PASS",
            "runStatus": "COMPLETED",
            "gates": {
                "G1": {"status": "PASS", "detail": "ok"},
                "G2": {"status": "PASS", "detail": "ok"},
                "Item5": {"status": "PASS", "detail": "off"}
            }
        }"#;
        fs::write(&path, body).unwrap();
        let summary = read_gate_receipt(&path).expect("summary");
        assert_eq!(summary.overall, Some(Verdict::Pass));
        assert_eq!(summary.run_status.as_deref(), Some("COMPLETED"));
        assert!(summary.reasons.is_empty());
        assert_eq!(serde_json::to_string(&Verdict::Pass).unwrap(), "\"PASS\"");
        assert_eq!(serde_json::to_string(&Verdict::Hold).unwrap(), "\"HOLD\"");
        assert_eq!(serde_json::to_string(&Verdict::Reject).unwrap(), "\"REJECT\"");
    }

    #[test]
    fn parse_hold_with_reasons() {
        let dir = TempDir::new("hold");
        let path = dir.path.join("gate_receipt.json");
        let body = r#"{
            "overall": "HOLD",
            "runStatus": "COMPLETED",
            "gates": {
                "G1": {"status": "PASS", "detail": "prologue"},
                "G2": {"status": "HOLD", "detail": "no telemetry   yet"},
                "G3": {"status": "FAIL"},
                "G4": {"status": "PASS", "detail": "city"}
            }
        }"#;
        fs::write(&path, body).unwrap();
        let summary = read_gate_receipt(&path).expect("summary");
        assert_eq!(summary.overall, Some(Verdict::Hold));
        assert!(summary.reasons.contains(&"G2: HOLD no telemetry yet".to_string()));
        assert!(summary.reasons.contains(&"G3: FAIL".to_string()));
        assert_eq!(summary.reasons.len(), 2);
    }

    #[test]
    fn parse_reject_and_malformed() {
        let dir = TempDir::new("reject");
        let path = dir.path.join("gate_receipt.json");
        let body = r#"{"overall":"REJECT","runStatus":"COMPLETED","gates":{"G1":{"status":"FAIL","detail":"crashed"}}}"#;
        fs::write(&path, body).unwrap();
        let summary = read_gate_receipt(&path).unwrap();
        assert_eq!(summary.overall, Some(Verdict::Reject));
        assert_eq!(summary.reasons, vec!["G1: FAIL crashed".to_string()]);

        let bad = dir.path.join("bad.json");
        fs::write(&bad, "{ not json").unwrap();
        assert!(read_gate_receipt(&bad).is_none());
        assert!(read_gate_receipt(&dir.path.join("missing.json")).is_none());

        let odd = dir.path.join("odd.json");
        fs::write(&odd, r#"{"overall":"MAYBE","runStatus":12,"gates":[]}"#).unwrap();
        let odd_summary = read_gate_receipt(&odd).expect("odd summary");
        assert!(odd_summary.overall.is_none());
        assert!(odd_summary.run_status.is_none());
        assert!(odd_summary.reasons.is_empty());
    }

    #[test]
    fn marker_round_trip_and_tamper() {
        let dir = TempDir::new("marker");
        let zip = dir.path.join("run-output.zip");
        fs::write(&zip, b"packed-result-bytes").unwrap();
        let receipt = ReceiptSummary {
            overall: Some(Verdict::Pass),
            reasons: Vec::new(),
            run_status: Some("COMPLETED".to_string()),
        };
        let marker = write_ready_marker(
            &zip,
            "build-1",
            Some("abc123"),
            Some("PLAYSTATION 5"),
            "COMPLETED",
            true,
            Some(&receipt),
        )
        .expect("write marker");
        assert_eq!(marker.schema, 1);
        assert!(marker.publishable);
        assert_eq!(marker.verdict, Some(Verdict::Pass));
        assert_eq!(marker.zip, "run-output.zip");
        assert_eq!(marker.bytes, 19);
        assert!(marker.ready_utc.ends_with('Z'));
        assert_eq!(marker.ready_utc.len(), 20);

        let sha_path = dir.path.join("run-output.zip.sha256");
        let sha_text = fs::read_to_string(&sha_path).unwrap();
        let expected_hex = sha256_file(&zip).unwrap();
        assert_eq!(sha_text, format!("{} *run-output.zip\n", expected_hex));

        let ready = dir.path.join("run-output.ready");
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&ready).unwrap()).unwrap();
        assert_eq!(json["schema"], 1);
        assert_eq!(json["readyUtc"], marker.ready_utc.as_str());
        assert_eq!(json["publishable"], true);
        assert_eq!(json["sha256"], expected_hex.as_str());

        assert_eq!(verify_ready_marker(&ready), Ok(true));
        fs::write(&zip, b"changed-result-bytes").unwrap();
        assert_eq!(verify_ready_marker(&ready), Ok(false));
        assert!(verify_ready_marker(&dir.path.join("missing.ready")).is_err());
    }

    #[test]
    fn a_pass_next_to_a_shortcut_or_a_wrong_console_value_is_not_publishable() {
        let receipt = |parity: serde_json::Value| {
            parse_gate_receipt(&serde_json::json!({"overall": "PASS", "gates": {"G1": {"status": "PASS"}}, "parity": parity})).unwrap()
        };
        let listed = serde_json::json!({"pass": "city", "kind": "not in read-back", "keys": ["x"]});
        assert_eq!(receipt(serde_json::json!({"consoleValuesHeld": true, "findings": [listed]})).overall, Some(Verdict::Pass));
        assert_eq!(receipt(serde_json::Value::Null).overall, Some(Verdict::Pass));
        for parity in [
            serde_json::json!({"consoleValuesHeld": true, "findings": [{"pass": "city", "kind": "shortcut active", "what": "texture levels capped"}]}),
            serde_json::json!({"consoleValuesHeld": false, "findings": [{"pass": "city", "kind": "console values not held"}]}),
        ] {
            let read = receipt(parity);
            assert_eq!(read.overall, Some(Verdict::Reject));
            assert_eq!(read.reasons.len(), 1, "{:?}", read.reasons);
        }
        for parity in [
            serde_json::json!({"consoleValuesHeld": false, "findings": []}),
            serde_json::json!({"consoleValuesHeld": false, "findings": [{"pass": "city", "kind": "no read-back"}]}),
        ] {
            let read = receipt(parity);
            assert_eq!(read.overall, Some(Verdict::Hold), "not confirmed is not the same as wrong");
            assert_eq!(read.reasons, ["Parity: HOLD console values not confirmed"]);
        }
    }

    #[test]
    fn the_verdict_agrees_with_the_fair_check_of_the_run() {
        let wrong = |pass: &str| serde_json::json!({"pass": pass, "kind": "console values not held", "wrong": {"async_compute_enabled": "want on, got off"}});
        let fair = serde_json::json!({"consoleValuesHeld": false, "findings": [
            wrong("city"), {"pass": "city", "kind": "not in read-back", "keys": ["x"]}, wrong("prologue")]});
        let passed = serde_json::json!({"overall": "PASS", "gates": {"G1": {"status": "PASS"}}});

        // The finding is only in fair.json: the receipt of an old kit has no word about it.
        let mut receipt = passed.clone();
        apply_parity(&mut receipt, &fair);
        assert_eq!(receipt["overall"], "REJECT");
        assert_eq!(receipt["gates"]["Parity"]["status"], "FAIL");
        assert_eq!(receipt["gates"]["Parity"]["detail"], "console values not held: async_compute_enabled (want on, got off) [city, prologue]");
        let once = receipt.clone();
        apply_parity(&mut receipt, &fair);
        assert_eq!(receipt, once);

        // The kit's own words stay, and a HOLD does not hide a failure.
        let mut receipt = serde_json::json!({"overall": "HOLD", "gates": {"Parity": {"status": "FAIL", "detail": "by the kit"}}});
        apply_parity(&mut receipt, &fair);
        assert_eq!((&receipt["overall"], &receipt["gates"]["Parity"]["detail"]), (&serde_json::json!("REJECT"), &serde_json::json!("by the kit")));

        // Nothing wrong, nothing known, no receipt: no change.
        for fair in [serde_json::json!({"consoleValuesHeld": true, "findings": []}), serde_json::Value::Null] {
            let mut receipt = passed.clone();
            apply_parity(&mut receipt, &fair);
            assert_eq!(receipt, passed);
        }
        let mut none = serde_json::Value::Null;
        apply_parity(&mut none, &fair);
        assert!(none.is_null());
    }

    #[test]
    fn publishable_rules() {
        let dir = TempDir::new("publish");
        let zip = dir.path.join("r.zip");
        fs::write(&zip, b"data").unwrap();

        let pass = ReceiptSummary {
            overall: Some(Verdict::Pass),
            reasons: Vec::new(),
            run_status: Some("COMPLETED".to_string()),
        };
        let hold = ReceiptSummary {
            overall: Some(Verdict::Hold),
            reasons: vec!["G2: HOLD test".to_string()],
            run_status: Some("COMPLETED".to_string()),
        };
        let none = ReceiptSummary {
            overall: None,
            reasons: Vec::new(),
            run_status: None,
        };

        let m = write_ready_marker(&zip, "b", None, None, "COMPLETED", true, Some(&pass)).unwrap();
        assert!(m.publishable);
        let m = write_ready_marker(&zip, "b", None, None, "COMPLETED", false, Some(&pass)).unwrap();
        assert!(!m.publishable);
        let m = write_ready_marker(&zip, "b", None, None, "COMPLETED", true, Some(&hold)).unwrap();
        assert!(!m.publishable);
        assert_eq!(m.verdict, Some(Verdict::Hold));
        let m = write_ready_marker(&zip, "b", None, None, "RUNNING", true, None).unwrap();
        assert!(!m.publishable);
        assert!(m.verdict.is_none());
        assert!(m.commit.is_none());
        assert!(m.console.is_none());
        let m = write_ready_marker(&zip, "b", None, None, "COMPLETED", true, Some(&none)).unwrap();
        assert!(!m.publishable);
        assert!(m.verdict.is_none());
    }
}
