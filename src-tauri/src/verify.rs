//! Checks the results ZIP of a flight without the game and without Meridian's own folders: whether its files are the ones
//! that were packed, and whether the numbers follow from the raw frames. `SHA256SUMS` shows a changed or damaged file.
//! It is no signature: whoever makes a whole ZIP anew can make new sums too.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::quality;

pub(crate) const SUMS: &str = "SHA256SUMS";
/// A flight's ZIP has some hundred files and its largest is some ten MB. More than this is something else.
const MOST_FILES: usize = 5000;
const MOST_BYTES: u64 = 1 << 30;

pub(crate) fn sha256(body: &[u8]) -> String { format!("{:x}", Sha256::digest(body)) }

/// The text of `SHA256SUMS`, as `sha256sum -c` reads it.
pub(crate) fn sums(files: &[(String, String)]) -> String { files.iter().map(|(name, hash)| format!("{hash}  {name}\n")).collect() }

/// What each check found in the ZIP at `path`: `{"schema": 1, "overall", "checks": [{"check", "status", "detail"}]}`.
pub(crate) fn zip(path: &Path) -> Result<Value, String> {
    let files = read(path)?;
    let checks = [
        ("Files", packed(&files)),
        ("Numbers", numbers(&files)),
        ("Extra frames", extra_frames(&files)),
        ("Fidelity", fidelity(&files)),
    ];
    let has = |status: &str| checks.iter().any(|(_, (found, _))| *found == status);
    let overall = if has("FAIL") { "FAIL" } else if has("HOLD") { "HOLD" } else { "PASS" };
    Ok(json!({"schema": 1, "overall": overall,
        "checks": checks.iter().map(|(name, (status, detail))| json!({"check": name, "status": status, "detail": detail})).collect::<Vec<_>>()}))
}

type Files = BTreeMap<String, Vec<u8>>;
type Found = (&'static str, String);

fn read(path: &Path) -> Result<Files, String> {
    let failed = |err: &dyn std::fmt::Display| format!("Could not read the ZIP: {err}");
    let mut archive = zip::ZipArchive::new(File::open(path).map_err(|err| failed(&err))?).map_err(|err| failed(&err))?;
    if archive.len() > MOST_FILES { return Err(format!("This is no results ZIP: it has {} files.", archive.len())); }
    let (mut files, mut left) = (Files::new(), MOST_BYTES);
    for at in 0..archive.len() {
        let entry = archive.by_index(at).map_err(|err| failed(&err))?;
        if entry.is_dir() { continue; }
        let (name, mut body) = (entry.name().to_string(), Vec::new());
        // The size in the ZIP's list can be wrong, so the reading itself has the limit.
        entry.take(left + 1).read_to_end(&mut body).map_err(|err| failed(&err))?;
        left = left.checked_sub(body.len() as u64).ok_or("This is no results ZIP: its files are too large.")?;
        if files.insert(name.clone(), body).is_some() { return Err(format!("The ZIP has two files with the name {name}.")); }
    }
    Ok(files)
}

fn text(files: &Files, name: &str) -> String { files.get(name).map(|raw| String::from_utf8_lossy(raw).into_owned()).unwrap_or_default() }

fn parsed(files: &Files, name: &str) -> Value { serde_json::from_str(text(files, name).trim_start_matches('\u{feff}')).unwrap_or(Value::Null) }

fn packed(files: &Files) -> Found {
    if !files.contains_key(SUMS) { return ("HOLD", format!("There is no {SUMS}. The ZIP is from an older Meridian.")); }
    let list = text(files, SUMS);
    let wanted: BTreeMap<&str, &str> = list.lines().filter_map(|line| line.split_once("  ")).map(|(hash, name)| (name, hash)).collect();
    let mut wrong: Vec<String> = wanted.iter().filter_map(|(name, hash)| match files.get(*name) {
        None => Some(format!("{name} is missing")),
        Some(body) => (sha256(body) != *hash).then(|| format!("{name} was changed")),
    }).collect();
    wrong.extend(files.keys().filter(|name| *name != SUMS && !wanted.contains_key(name.as_str())).map(|name| format!("{name} was added")));
    if wrong.is_empty() { ("PASS", format!("{} files are as they were packed.", wanted.len())) } else { ("FAIL", wrong.join("; ")) }
}

fn measured_zones(files: &Files) -> Vec<quality::Zone> {
    quality::zones(&text(files, "measured/run/camera.log"), &text(files, "measured/run/frames.csv"))
}

/// The runner's numbers, made again from the raw frames.
fn numbers(files: &Files) -> Found {
    let flight = parsed(files, "freecam.json");
    let measured = &flight["measured"];
    if flight["complete"] != true {
        let outcome = crate::outcome::of_flight(&flight);
        let why = outcome["reason"].as_str().filter(|why| !why.is_empty()).map(|why| format!(": {}", why.trim_end_matches('.'))).unwrap_or_default();
        return ("HOLD", format!("The flight has no complete result to check{why}."));
    }
    let zones = measured_zones(files);
    if zones.is_empty() { return ("HOLD", "The ZIP has no raw frames of the measured zones.".to_string()); }
    let mut wrong = Vec::new();
    let mut compare = |what: &str, said: &Value, times: Vec<f64>| {
        let times = quality::in_order(times.into_iter());
        let made = [("frames", Some(times.len() as f64)), ("fps", Some(1000.0 * times.len() as f64 / times.iter().sum::<f64>())), ("low_1pct_fps", quality::low(&times, 100)),
            ("p50_ms", quality::percentile(&times, 50.0)), ("p95_ms", quality::percentile(&times, 95.0)), ("p99_ms", quality::percentile(&times, 99.0))];
        for (key, made) in made {
            let (Some(made), said) = (made, said[key].as_f64()) else { continue };
            if said.is_none_or(|said| (said - made).abs() > made.abs() * 1e-4) {
                wrong.push(format!("{what}: {key} is {}, the frames give {made:.4}", said.map_or("missing".to_string(), |said| format!("{said:.4}"))));
            }
        }
    };
    let passes = measured["passes"].as_array().cloned().unwrap_or_default();
    for zone in &zones {
        let said = passes.iter().find(|pass| pass["index"] == zone.index).unwrap_or(&Value::Null);
        compare(&format!("zone {}", zone.index), said, zone.frames.iter().map(|(_, ms)| *ms).collect());
    }
    compare("flight", measured, zones.iter().flat_map(|zone| zone.frames.iter().map(|(_, ms)| *ms)).collect());
    if passes.len() != zones.len() { wrong.push(format!("{} zones have results and {} have frames", passes.len(), zones.len())); }
    if wrong.is_empty() { ("PASS", format!("The results of {} zones follow from the raw frames.", zones.len())) } else { ("FAIL", wrong.join("; ")) }
}

fn extra_frames(files: &Files) -> Found {
    let zones = measured_zones(files);
    let engine = quality::engine(&zones);
    let words = format!("{} frames shown, {} made by the engine", engine["shown"], engine["made"]);
    match quality::frame_generation_off(&json!({"engine": engine})) {
        Some(true) => ("PASS", format!("{words}.")),
        Some(false) => ("FAIL", format!("{words}: the build shows generated frames.")),
        None if engine.is_null() => ("HOLD", "The engine's frame counter is not in the ZIP.".to_string()),
        None => ("HOLD", format!("{words}. That is neither one nor two for each.")),
    }
}

/// The points in the ZIP against those that its own findings give.
fn fidelity(files: &Files) -> Found {
    let (made, said) = (crate::fidelity::of(&parsed(files, "freecam.json")), &parsed(files, "fair.json")["fidelity"]);
    if made.is_null() { return ("HOLD", "The flight did not finish or was not checked.".to_string()); }
    if said.is_null() { return ("HOLD", format!("The ZIP is from an older Meridian. Its findings give {} of {}.", made["score"], made["start"])); }
    if made["score"] == said["score"] && made["points"] == said["points"] { ("PASS", format!("{} of {} points, as its findings give.", made["score"], made["start"])) }
    else { ("FAIL", format!("The ZIP says {}, its findings give {}.", said["score"], made["score"])) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn flight() -> Vec<(String, String)> {
        let mut camera = "H 2 1000 20 1 10\nU 1 21 2 6 1\nP 4 10000\n".to_string();
        let mut frames = "Application,ProcessID,SwapChainAddress,MsBetweenPresents,CPUStartQPC\n".to_string();
        for at in 0..200 {
            camera.push_str(&format!("F {at} 7 {} {} 0 0\n", 10_000 + at * 10, 500 + at));
            frames.push_str(&format!("demo.exe,42,0xA,{},{}\n", if at % 100 == 0 { 20 } else { 10 }, 10_000 + at * 10));
        }
        camera.push_str("P 5 12000\n");
        let mut numbers = json!({"index": 1, "name": "coast", "frames": 200, "fps": 200_000.0 / 2020.0, "low_1pct_fps": 50.0, "p50_ms": 10.0, "p95_ms": 10.0, "p99_ms": 10.0});
        let pass = numbers.clone();
        numbers["passes"] = json!([pass]);
        let flown = json!({"complete": true, "measured": numbers, "check": {"gates": {}, "parity": {"status": "PASS"}, "findings": [{"what": "grass_lod: want 0.8, got 0.5", "evidence": ""}]}});
        vec![("freecam.json".into(), flown.to_string()), ("fair.json".into(), json!({"fidelity": crate::fidelity::of(&flown)}).to_string()),
            ("measured/run/camera.log".into(), camera), ("measured/run/frames.csv".into(), frames)]
    }

    fn check(files: &[(String, String)], sums: Option<String>) -> Vec<(String, String)> {
        let dir = crate::build_repairs::ScratchFolder::new("verify").unwrap();
        let path = dir.0.join("a.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, body) in files.iter().cloned().chain(sums.map(|sums| (SUMS.to_string(), sums))) {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let found = super::zip(&path).unwrap();
        let mut all: Vec<(String, String)> = found["checks"].as_array().unwrap().iter().map(|one| (one["status"].as_str().unwrap().into(), one["detail"].as_str().unwrap().into())).collect();
        all.push((found["overall"].as_str().unwrap().into(), String::new()));
        all
    }

    fn hashes(files: &[(String, String)]) -> String { sums(&files.iter().map(|(name, body)| (name.clone(), sha256(body.as_bytes()))).collect::<Vec<_>>()) }

    fn states(found: &[(String, String)]) -> Vec<&str> { found.iter().map(|(status, _)| status.as_str()).collect() }

    #[test]
    fn an_untouched_zip_passes() {
        let files = flight();
        let found = check(&files, Some(hashes(&files)));
        assert_eq!(states(&found), ["PASS", "PASS", "PASS", "PASS", "PASS"], "{found:?}");
    }

    #[test]
    fn a_better_number_does_not_follow_from_the_frames() {
        let mut files = flight();
        let before = hashes(&files);
        files[0].1 = files[0].1.replace("\"low_1pct_fps\":50.0", "\"low_1pct_fps\":60.0");
        let found = check(&files, Some(before));
        assert_eq!(states(&found), ["FAIL", "FAIL", "PASS", "PASS", "FAIL"]);
        assert!(found[0].1.contains("freecam.json was changed") && found[1].1.contains("low_1pct_fps is 60.0000, the frames give 50.0000"), "{found:?}");
        // New sums hide the change of the file, but not the wrong number.
        let sums = hashes(&files);
        assert_eq!(states(&check(&files, Some(sums))), ["PASS", "FAIL", "PASS", "PASS", "FAIL"]);
    }

    #[test]
    fn a_failed_flight_says_why_it_has_no_result() {
        let files = [("freecam.json".to_string(), json!({"kind": "freecam", "complete": false, "warmup": {"status": "failed", "reason": "the game world was not reached"}}).to_string())];
        let found = check(&files, Some(hashes(&files)));
        assert_eq!(states(&found), ["PASS", "HOLD", "HOLD", "HOLD", "HOLD"]);
        assert_eq!(found[1].1, "The flight has no complete result to check: the game world was not reached.");
    }

    #[test]
    fn added_missing_and_old_files_are_told() {
        let mut files = flight();
        let before = hashes(&files);
        files.push(("extra.txt".into(), "x".into()));
        files[1].1 = json!({"fidelity": {"score": 100, "points": []}}).to_string();
        let gone = files.remove(2);
        let found = check(&files, Some(before));
        assert!(found[0].1.contains(&format!("{} is missing", gone.0)) && found[0].1.contains("extra.txt was added"), "{found:?}");
        assert_eq!(states(&found), ["FAIL", "HOLD", "HOLD", "FAIL", "FAIL"]);
        assert_eq!(states(&check(&flight(), None)), ["HOLD", "PASS", "PASS", "PASS", "HOLD"]);
    }
}
