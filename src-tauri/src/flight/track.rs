//! The tracks that come with Meridian: their files are compiled in. A track is a file that includes one file per zone.
//! `sha256` is over the file and the digests of its zones, as VIrage computes it, because results are compared by it.
use std::path::Path;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use toml::{Table, Value as Toml};

use super::{hex, invalid, pynum, Outcome};

const FILES: &[(&str, &str)] = &[
    ("virage-reference", include_str!("../../../flight/tracks/virage-reference.toml")),
    ("virage-reference-v2", include_str!("../../../flight/tracks/virage-reference-v2.toml")),
    ("zones/abismo-key-road", include_str!("../../../flight/tracks/zones/abismo-key-road.toml")),
    ("zones/vice-city-downtown-1", include_str!("../../../flight/tracks/zones/vice-city-downtown-1.toml")),
    ("zones/atlantic-coast", include_str!("../../../flight/tracks/zones/atlantic-coast.toml")),
    ("zones/port-gellhorn-road", include_str!("../../../flight/tracks/zones/port-gellhorn-road.toml")),
    ("zones/jason-house", include_str!("../../../flight/tracks/zones/jason-house.toml")),
    ("zones/fast-drive", include_str!("../../../flight/tracks/zones/fast-drive.toml")),
    ("zones/v2/fast-drive", include_str!("../../../flight/tracks/zones/v2/fast-drive.toml")),
    #[cfg(test)]
    ("test-track", include_str!("../../../flight/testdata/test-track.toml")),
    #[cfg(test)]
    ("test-zone", include_str!("../../../flight/testdata/test-zone.toml")),
];

const PATH_COLUMNS: &str = "seconds,x,y,z,pitch_deg,yaw_deg";
/// Typical times outside the flights, for the announced duration only.
const TYPICAL_LOAD_SECONDS: i64 = 30;
const TYPICAL_PASS_SETUP_SECONDS: i64 = 21;

pub(super) struct Track {
    pub name: String,
    pub sha256: String,
    pub passes: Vec<Pass>,
}

/// One flight along one zone. Numbers that go to the DLL or into run.json keep the type they have in the file.
#[derive(Clone)]
pub(super) struct Pass {
    pub part: String,
    part_sha256: String,
    pub name: String,
    pub seconds: i64,
    speed: Option<Toml>,
    start: Vec<Toml>,
    end: Vec<Toml>,
    step_ms: i64,
    hour: i64,
    hour_after_half: Option<i64>,
    hour_changes: Vec<(Toml, i64)>,
    weather: Option<String>,
    nudge: Option<Toml>,
    path: Option<Vec<[f64; 6]>>,
}

fn file(name: &str) -> Outcome<&'static str> {
    FILES.iter().find(|(known, _)| *known == name).map(|(_, text)| *text).ok_or_else(|| invalid(format!("Unknown track: {name}")))
}

fn float(value: &Toml) -> f64 {
    match value { Toml::Integer(number) => *number as f64, Toml::Float(number) => *number, _ => f64::NAN }
}

fn words(value: &Toml) -> String {
    match value { Toml::Float(number) => pynum::text(*number), Toml::Integer(number) => number.to_string(), other => other.to_string() }
}

fn number(value: &Toml) -> Value {
    match value { Toml::Integer(number) => json!(number), other => json!(float(other)) }
}

fn point(route: &Table, key: &str) -> Outcome<Vec<Toml>> {
    let list = route.get(key).and_then(Toml::as_array).filter(|list| list.len() == 3 && list.iter().all(|v| float(v).is_finite()));
    list.cloned().ok_or_else(|| invalid(format!("route.{key} must contain three finite world coordinates")))
}

fn distance(a: &[f64], b: &[f64]) -> f64 { a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum::<f64>().sqrt() }

/// The track with this name: all passes of its zones, in order.
pub(super) fn read(name: &str) -> Outcome<Track> {
    if name.contains('/') { return Err(invalid(format!("Unknown track: {name}"))); }
    let raw = file(name)?;
    let source: Table = raw.parse().map_err(|err| invalid(format!("{name}: {err}")))?;
    let own = source.get("override").and_then(Toml::as_table);
    let nudge = own.and_then(|own| own.get("camera_nudge_s")).cloned();
    let includes = source.get("include").and_then(Toml::as_array).filter(|list| !list.is_empty()).ok_or_else(|| invalid(format!("{name} includes no zone")))?;
    let mut passes = Vec::new();
    for include in includes {
        let zone = include.get("track").and_then(Toml::as_str).unwrap_or("");
        passes.extend(read_zone(zone, file(zone)?, &nudge)?);
    }
    let mut tree = Sha256::new();
    tree.update(raw);
    for pass in &passes { tree.update(format!("\n{}:{}", pass.part, pass.part_sha256)); }
    Ok(Track { name: name.to_string(), sha256: hex(&tree.finalize()), passes })
}

fn read_zone(name: &str, raw: &str, nudge: &Option<Toml>) -> Outcome<Vec<Pass>> {
    let wrong = |what: &str| invalid(format!("{name}: {what}"));
    let source: Table = raw.parse().map_err(|err| invalid(format!("{name}: {err}")))?;
    let route = source.get("route").and_then(Toml::as_table).ok_or_else(|| wrong("no [route]"))?;
    let (path, start, end, length) = match source.get("path").and_then(|path| path.get("samples")).and_then(Toml::as_array) {
        Some(rows) => {
            let mut samples: Vec<[f64; 6]> = Vec::with_capacity(rows.len());
            for row in rows {
                let row: Vec<f64> = row.as_array().map(|row| row.iter().map(float).collect()).unwrap_or_default();
                let sample = <[f64; 6]>::try_from(row).ok().filter(|sample| sample.iter().all(|v| v.is_finite()) && samples.last().is_none_or(|last| sample[0] > last[0]));
                samples.push(sample.ok_or_else(|| wrong("a path needs later samples of six numbers"))?);
            }
            let (Some(first), Some(last)) = (samples.first().copied(), samples.last().copied()) else { return Err(wrong("an empty path")) };
            let length = pynum::sum(samples.windows(2).map(|pair| distance(&pair[0][1..4], &pair[1][1..4])));
            let corner = |sample: [f64; 6]| sample[1..4].iter().map(|v| Toml::Float(*v)).collect::<Vec<_>>();
            (Some(samples), corner(first), corner(last), length)
        }
        None => {
            let (start, end) = (point(route, "start")?, point(route, "end")?);
            let floats = |point: &[Toml]| point.iter().map(float).collect::<Vec<_>>();
            let length = distance(&floats(&start), &floats(&end));
            (None, start, end, length)
        }
    };
    let part_sha256 = hex(&Sha256::digest(raw));
    let mut passes = Vec::new();
    for entry in source.get("passes").and_then(Toml::as_array).ok_or_else(|| wrong("no [[passes]]"))? {
        let whole = |key: &str| entry.get(key).and_then(Toml::as_integer);
        let speed = entry.get("speed_mps").cloned();
        let seconds = match (&speed, &path) {
            (Some(speed), _) => (length / float(speed)).round_ties_even() as i64,
            (None, Some(samples)) => (samples[samples.len() - 1][0] - samples[0][0]).round_ties_even() as i64,
            (None, None) => whole("seconds").unwrap_or(300),
        };
        if !(8..=3600).contains(&seconds) { return Err(wrong("a pass must take 8 to 3600 seconds")); }
        let hour_changes = entry.get("hour_changes").and_then(Toml::as_array).into_iter().flatten()
            .filter_map(|change| Some((change.get(0)?.clone(), change.get(1)?.as_integer()?))).collect();
        passes.push(Pass {
            part: name.rsplit('/').next().unwrap_or(name).to_string(),
            part_sha256: part_sha256.clone(),
            name: entry.get("name").and_then(Toml::as_str).ok_or_else(|| wrong("a pass without a name"))?.to_string(),
            seconds,
            speed,
            start: start.clone(),
            end: end.clone(),
            step_ms: route.get("step_ms").and_then(Toml::as_integer).unwrap_or(500),
            hour: whole("hour").unwrap_or(22),
            hour_after_half: whole("hour_after_half"),
            hour_changes,
            weather: entry.get("weather").and_then(Toml::as_str).map(str::to_string),
            nudge: nudge.clone(),
            path: path.clone(),
        });
    }
    Ok(passes)
}

impl Track {
    /// The shortest time between two taps of the camera stick that a pass asks for.
    pub(super) fn nudge(&self) -> Option<Value> {
        self.passes.iter().filter_map(|pass| pass.nudge.as_ref()).min_by(|a, b| float(a).total_cmp(&float(b))).map(number)
    }

    /// What to tell the user before the game starts.
    pub(super) fn expected_duration(&self) -> String {
        let flights: i64 = self.passes.iter().map(|pass| pass.seconds).sum();
        let total = flights + TYPICAL_LOAD_SECONDS + TYPICAL_PASS_SETUP_SECONDS * self.passes.len() as i64;
        let minutes = ((total as f64 / 60.0).round_ties_even() as i64).max(1);
        format!("Expected duration: about {minutes} min, of which {} min {:02} s of measured flight", flights / 60, flights % 60)
    }
}

impl Pass {
    /// The path as the DLL reads it.
    pub(super) fn path_csv(&self) -> Option<String> {
        let samples = self.path.as_ref()?;
        let mut csv = format!("{PATH_COLUMNS}\n");
        for sample in samples {
            csv.push_str(&sample.iter().map(|v| pynum::text(*v)).collect::<Vec<_>>().join(","));
            csv.push('\n');
        }
        Some(csv)
    }

    /// What run.json says about the pass before it runs.
    pub(super) fn report(&self, index: usize) -> Value {
        let length = match &self.path {
            Some(samples) => pynum::sum(samples.windows(2).map(|pair| distance(&pair[0][1..4], &pair[1][1..4]))),
            None => distance(&self.start.iter().map(float).collect::<Vec<_>>(), &self.end.iter().map(float).collect::<Vec<_>>()),
        };
        let numbers = |list: &[Toml]| list.iter().map(number).collect::<Vec<_>>();
        let mut route = json!({"start": numbers(&self.start), "end": numbers(&self.end), "hour": self.hour, "step_ms": self.step_ms, "motion": "camera",
            "target_speed_mps": length / self.seconds as f64, "via": [], "route_tolerance_m": 6, "checkpoint_tolerance_m": 2});
        if let Some(hour) = self.hour_after_half { route["hour_after_half"] = json!(hour); }
        if let Some(weather) = &self.weather { route["weather"] = json!(weather); }
        if !self.hour_changes.is_empty() { route["hour_changes"] = self.hour_changes.iter().map(|(at, hour)| json!([number(at), hour])).collect(); }
        if let Some(speed) = &self.speed { route["requested_speed_mps"] = number(speed); }
        if let (Some(csv), Some(samples)) = (self.path_csv(), &self.path) {
            route["path"] = json!({"sha256": hex(&Sha256::digest(csv)), "samples": samples.len()});
        }
        let mut entry = json!({"index": index, "name": self.name, "id": if self.path.is_some() { "camera-path-v1" } else { "camera-flyover-v1" },
            "requested_seconds": self.seconds, "route": route, "part": self.part, "part_sha256": self.part_sha256, "status": "not_run", "events": []});
        if let Some(nudge) = &self.nudge { entry["camera_nudge_s"] = number(nudge); }
        entry
    }

    /// The DLL's settings for pass `index`. `path_file` is where `path_csv` was written.
    pub(super) fn environment(&self, index: usize, path_file: &Path) -> Map<String, Value> {
        let point = |list: &[Toml]| list.iter().map(words).collect::<Vec<_>>().join(" ");
        let weather = match self.weather.as_deref() { Some("sunny") => 0x614A_1F91u32, Some("overcast") => 0xBB89_8D2D, Some("fog") => 0xD61B_DE01, _ => 0 };
        let mut values = vec![
            ("SCENARIO_SECONDS", self.seconds.to_string()),
            ("FLIGHT_START", point(&self.start)),
            ("FLIGHT_END", point(&self.end)),
            // The DLL still has other ways to fly; a track only uses the camera.
            ("FLIGHT_TRACE", "0".into()),
            ("FLIGHT_STATIONARY", "0".into()),
            ("FLIGHT_FROM_SPAWN", "0".into()),
            ("FLIGHT_INPUT", "0".into()),
            ("FLIGHT_INPUT_REPOSITION", "0".into()),
            ("FLIGHT_SMOOTH", "1".into()),
            ("FLIGHT_ACTOR", "0".into()),
            ("FLIGHT_CAMERA", "1".into()),
            ("FLIGHT_HOUR", self.hour.to_string()),
            ("FLIGHT_HOUR_AFTER_HALF", self.hour_after_half.unwrap_or(self.hour).to_string()),
            ("FLIGHT_WEATHER", weather.to_string()),
            ("FLIGHT_WEATHER_AFTER_HALF", "0".into()),
            ("FLIGHT_STEP_MS", self.step_ms.to_string()),
        ];
        if !self.hour_changes.is_empty() {
            let changes = self.hour_changes.iter().map(|(at, hour)| format!("{}:{hour}", (float(at) * 1000.0).round_ties_even() as i64)).collect::<Vec<_>>();
            values.push(("FLIGHT_HOUR_CHANGES", changes.join(";")));
        }
        if self.path.is_some() { values.push(("FLIGHT_PATH", path_file.to_string_lossy().into_owned())); }
        values.into_iter().map(|(name, value)| (format!("BENCHMARK_P{index}_{name}"), json!(value))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::TRACKS;

    /// Equal but for the last digits of a computed float.
    fn same(ours: &Value, theirs: &Value, at: &str) {
        match (ours, theirs) {
            (Value::Object(a), Value::Object(b)) => {
                assert_eq!(a.keys().collect::<std::collections::BTreeSet<_>>(), b.keys().collect(), "{at}");
                for (key, value) in a { same(value, &b[key], &format!("{at}.{key}")); }
            }
            (Value::Array(a), Value::Array(b)) => {
                assert_eq!(a.len(), b.len(), "{at}");
                for (index, value) in a.iter().enumerate() { same(value, &b[index], &format!("{at}[{index}]")); }
            }
            (Value::Number(a), Value::Number(b)) if at.ends_with("target_speed_mps") => {
                assert!((a.as_f64().unwrap() - b.as_f64().unwrap()).abs() < 1e-9, "{at}: {a} {b}");
            }
            _ => assert_eq!(ours, theirs, "{at}"),
        }
    }

    /// `flight/testdata/passes.json` is what the Python runner of VIrage gave the DLL and wrote to run.json.
    #[test]
    fn every_pass_starts_as_virage_started_it() {
        let golden: Value = serde_json::from_str(include_str!("../../../flight/testdata/passes.json")).unwrap();
        for known in &TRACKS {
            let track = read(known.name).unwrap();
            let theirs = &golden[known.name];
            assert_eq!((track.sha256.as_str(), track.passes.len()), (known.sha256, known.zones));
            assert_eq!(json!(track.sha256), theirs["sha256"]);
            assert_eq!(json!(track.expected_duration()), theirs["expected"]);
            assert_eq!(theirs["passes"].as_array().unwrap().len(), track.passes.len());
            for (index, pass) in track.passes.iter().enumerate() {
                let at = format!("{} {}", known.name, index + 1);
                same(&pass.report(index + 1), &theirs["passes"][index]["report"], &at);
                let path = format!("<run>\\p{}-path.csv", index + 1);
                same(&Value::Object(pass.environment(index + 1, Path::new(&path))), &theirs["passes"][index]["environment"], &at);
            }
        }
    }

    #[test]
    fn only_the_two_tracks_can_be_flown() {
        for name in ["", "virage-reference-v3", "zones/jason-house", "../virage-reference", "D:/my.toml"] { assert!(read(name).is_err(), "{name}"); }
    }

    #[test]
    fn the_track_files_keep_their_line_endings() {
        for (name, text) in FILES { assert!(!text.contains('\r'), "{name}: a checkout with CRLF changes the SHA-256 of the track"); }
    }
}
