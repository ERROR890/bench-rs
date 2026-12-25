//! Runs the real `meridian-audit` program: arguments, exit codes and what it prints.
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("meridian-audit-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn write(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn audit(args: &[&str]) -> (i32, Value, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_meridian-audit")).args(args).output().unwrap();
    let json = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.code().unwrap(), json, String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn freecam_and_run_take_frames() {
    let dir = Dir::new("frames");
    let doc = dir.write("doc.json", "{}");
    let frames = dir.write("other.csv", "Application,ProcessID,SwapChainAddress,PresentRuntime,CPUStartQPC,MsBetweenPresents,MsGPUBusy\n\
game.exe,42,0xABC,DXGI,9990000,16.0,8.0\n");
    let (code, json, _) = audit(&["--freecam", &doc, "--run", &doc, "--frames", &frames]);
    assert_eq!((code, &json["receipt"], &json["verdict"]), (1, &json!("virage"), &json!("FAIL")), "{json}");
    assert_eq!(json["gates"]["G3"]["status"], "PASS", "the frames file must be read: {json}");
}

#[test]
fn freecam_and_run_take_the_frames_of_the_flight_runner() {
    let dir = Dir::new("flight-frames");
    let freecam = dir.write("freecam.json", "{}");
    let run = dir.write("run.json", &json!({"summary": {"swap_chain": "00AB", "samples": 2, "fps_mean": 50.0}}).to_string());
    let frames = |second: &str| dir.write("frames.csv", &format!("elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase\r\n\
0.0,1000000,10000000,00AB,,1,flight\r\n0.016,1160000,10000000,00AB,{second},1,flight\r\n0.04,1400000,10000000,00AB,24.0,1,quarter\r\n"));
    // Without --frames the file beside the receipts is read.
    frames("16.0");
    let (_, json, text) = audit(&["--freecam", &freecam, "--run", &run]);
    assert_eq!((&json["gates"]["G5"]["status"], &json["gates"]["G3"]["status"]), (&json!("PASS"), &json!("HOLD")), "{json}");
    assert_eq!(json["gates"]["G5"]["counts"]["frame_times"], 2, "{json}");
    assert!(!text.contains("not a PresentMon capture"), "{text}");
    let changed = frames("12.0");
    let (code, json, _) = audit(&["--freecam", &freecam, "--run", &run, "--frames", &changed]);
    assert_eq!((code, &json["gates"]["G5"]["status"]), (1, &json!("FAIL")), "{json}");
}

#[test]
fn a_runner_receipt_without_picture_settings_does_not_pass_g6() {
    let dir = Dir::new("g6");
    let result = dir.write("result.json", &json!({"console": "series-x"}).to_string());
    dir.write("pc-info.json", r#"{"gpus":[{"name":"NVIDIA GeForce RTX 5070","driver":"32.0.16.1742"}]}"#);
    let (_, json, text) = audit(&["--result", &result]);
    assert_eq!(json["gates"]["G6"]["status"], "HOLD", "{json}");
    assert!(text.contains("resolution not recorded"), "{text}");
}

#[test]
fn a_kit_receipt_is_rejected_with_the_reasons() {
    let dir = Dir::new("kit");
    let gate = json!({"status": "PASS", "detail": "ok"});
    let receipt = dir.write("gate_receipt.json", &json!({"overall": "PASS", "runStatus": "COMPLETED",
        "gates": {"G1": gate, "G2": gate, "G3": gate, "G4": gate, "Item5": gate}}).to_string());
    let fair = dir.write("fair.json", &json!({"console": "series-x", "consoleValuesHeld": false, "findings": [
        {"pass": "city", "kind": "console values not held", "wrong": {"async_compute_enabled": "want on, got off"}},
        {"pass": "city", "kind": "shortcut active", "what": "shader math lowered (16-bit / fast options)", "line": "native 16"}]}).to_string());
    dir.write("city.game.err.log", "host device: native 16-bit shader ops native_16=true\n");
    let (code, json, text) = audit(&["--receipt", &receipt, "--fair", &fair]);
    assert_eq!((code, &json["verdict"], &json["recorded_overall"]), (1, &json!("REJECT"), &json!("PASS")), "{json}");
    assert_eq!(json["native_16"], json!({"city": true}));
    assert!(!json["summary"].as_str().unwrap().contains("16"), "the card's own line is no reason: {json}");
    for word in ["REJECT", "async_compute_enabled (want on, got off) [city]", "warnings:\n  - native_16=true in the game log [city]"] {
        assert!(text.contains(word), "{word}: {text}");
    }
}

#[test]
fn wrong_arguments_exit_with_4_and_help_names_every_form() {
    for args in [&["--receipt", "x"][..], &["--fair", "x"], &["--receipt", "x", "--fair", "x", "--frames", "x"], &["--freecam", "x", "--result", "x"], &["--no"], &[]] {
        let (code, json, _) = audit(args);
        assert_eq!((code, &json["error"]["code"]), (4, &json!("invalid_input")), "{args:?}");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_meridian-audit")).arg("--help").output().unwrap();
    let help = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0));
    for word in ["--freecam <freecam.json> --run <run.json> [--frames <frames.csv>]", "--receipt <gate_receipt.json> --fair <fair.json>", "FAIL or REJECT"] {
        assert!(help.contains(word), "{word}: {help}");
    }
}
