// SPDX-License-Identifier: GPL-3.0-only
//! `result.json` of CONTRACT.md. What was not measured is `null`, never 0.

use std::path::Path;

use serde::Serialize;

use crate::frames::Stats;
use crate::judge::Verdict;
use crate::route::{Light, Route};
use crate::track::Track;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Failed,
    Stopped,
    NotJudged,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Build {
    pub exe: Option<String>,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Title {
    pub exe: Option<String>,
    pub blake3: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RouteInfo {
    pub name: Option<String>,
    pub sha256: Option<String>,
    pub seconds: Option<f64>,
    pub time_of_day: Option<String>,
    pub weather: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Camera {
    pub lag_frames: Option<u32>,
    pub max_position_error_m: Option<f64>,
    pub max_heading_error_deg: Option<f64>,
    pub samples: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Capture {
    pub tool: Option<String>,
    pub sha256: Option<String>,
    pub runtime: Option<String>,
    pub frames: Option<usize>,
    pub seconds: Option<f64>,
    pub fps: Option<f64>,
    pub low_1pct_fps: Option<f64>,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub gpu_busy_mean_ms: Option<f64>,
    pub gpu_busy_p95_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TrackInfo {
    pub name: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ZoneCapture {
    pub runtime: Option<String>,
    pub frames: Option<usize>,
    pub seconds: Option<f64>,
    pub fps: Option<f64>,
    pub low_1pct_fps: Option<f64>,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub gpu_busy_mean_ms: Option<f64>,
    pub gpu_busy_p95_ms: Option<f64>,
}

impl ZoneCapture {
    pub fn from_stats(s: &Stats) -> ZoneCapture {
        ZoneCapture {
            runtime: Some(s.runtime.clone()),
            frames: Some(s.frames),
            seconds: Some(s.seconds),
            fps: Some(s.fps),
            low_1pct_fps: Some(s.low_1pct_fps),
            p50_ms: Some(s.p50_ms),
            p95_ms: Some(s.p95_ms),
            p99_ms: Some(s.p99_ms),
            max_ms: Some(s.max_ms),
            gpu_busy_mean_ms: s.gpu_busy_mean_ms,
            gpu_busy_p95_ms: s.gpu_busy_p95_ms,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ZoneReport {
    pub name: String,
    pub route_sha256: String,
    pub seconds: f64,
    pub status: Option<Status>,
    pub reason: Option<String>,
    pub camera: Camera,
    pub capture: ZoneCapture,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub schema: u32,
    pub runner_version: String,
    /// Only for a recording: `recording`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    pub status: Status,
    pub reason: Option<String>,
    pub build: Build,
    pub game: Title,
    pub console: Option<String>,
    pub route: RouteInfo,
    /// Only for a track run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<TrackInfo>,
    pub camera: Camera,
    pub capture: Capture,
    /// Only for a track run: one entry per zone in track order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zones: Option<Vec<ZoneReport>>,
    /// Only for a recording: the saved route files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routes: Option<Vec<String>>,
    pub game_exit_code: Option<u32>,
    /// The length of a recording that was not saved, for the last line.
    #[serde(skip)]
    pub lost_s: Option<f64>,
}

impl Report {
    /// Nothing is known yet. This is also what a runner that was killed
    /// leaves behind.
    pub fn new() -> Report {
        Report {
            schema: 1,
            runner_version: env!("CARGO_PKG_VERSION").into(),
            kind: None,
            status: Status::Failed,
            reason: Some("the runner did not finish".into()),
            build: Build::default(),
            game: Title::default(),
            console: None,
            route: RouteInfo::default(),
            track: None,
            camera: Camera::default(),
            capture: Capture::default(),
            zones: None,
            routes: None,
            game_exit_code: None,
            lost_s: None,
        }
    }

    /// Initializes track metadata and one unmeasured entry per zone.
    pub fn track(&mut self, track: &Track) {
        self.track = Some(TrackInfo { name: track.name.clone(), sha256: track.sha256.clone() });
        self.zones = Some(
            track
                .zones
                .iter()
                .map(|z| ZoneReport {
                    name: z.name.clone(),
                    route_sha256: z.route_sha256.clone(),
                    seconds: z.route.path.seconds(),
                    status: None,
                    reason: None,
                    camera: Camera::default(),
                    capture: ZoneCapture::default(),
                })
                .collect(),
        );
    }

    /// Aggregates per-zone camera measurements into the top-level `camera`.
    pub fn summarize_track_camera(&mut self) {
        let Some(zones) = &self.zones else { return };
        let lag = zones.iter().filter_map(|z| z.camera.lag_frames).max();
        let pos = zones.iter().filter_map(|z| z.camera.max_position_error_m).reduce(f64::max);
        let hdg = zones.iter().filter_map(|z| z.camera.max_heading_error_deg).reduce(f64::max);
        let samples: Vec<usize> = zones.iter().filter_map(|z| z.camera.samples).collect();
        self.camera = Camera {
            lag_frames: lag,
            max_position_error_m: pos,
            max_heading_error_deg: hdg,
            samples: (!samples.is_empty()).then(|| samples.into_iter().sum()),
        };
    }

    /// This is a recording and no flight.
    pub fn recording(&mut self) {
        (self.kind, self.routes) = (Some("recording"), Some(vec![]));
    }

    /// The light of a recording. The name and the rest of `route` stay empty:
    /// `routes` can have several files.
    pub fn light(&mut self, light: &Light) {
        self.route.time_of_day = Some(light.time_of_day.clone());
        self.route.weather = Some(light.weather.clone());
    }

    /// The text of the last line for the caller.
    pub fn last_text(&self) -> String {
        let done = match &self.routes {
            None => "flown and measured".to_string(),
            Some(routes) => format!("the recorder ended, {} saved", routes.len()),
        };
        let mut text = self.reason.clone().unwrap_or(done);
        if let Some(s) = self.lost_s {
            text += &format!("; a recording of {s:.1} s was not saved and is lost");
        }
        text
    }

    pub fn route(&mut self, route: &Route, sha256: String) {
        self.route = RouteInfo {
            name: Some(route.name.clone()),
            sha256: Some(sha256),
            seconds: Some(route.path.seconds()),
            time_of_day: Some(route.light.time_of_day.clone()),
            weather: Some(route.light.weather.clone()),
        };
    }

    /// An error that is not a number was not measured either.
    pub fn camera(&mut self, v: &Verdict) {
        self.camera = Camera {
            lag_frames: v.lag,
            max_position_error_m: v.position_m.filter(|e| e.is_finite()),
            max_heading_error_deg: v.heading_deg.filter(|e| e.is_finite()),
            samples: v.samples,
        };
    }

    pub fn frames(&mut self, s: &Stats) {
        self.capture = Capture {
            tool: self.capture.tool.take(),
            sha256: self.capture.sha256.take(),
            runtime: Some(s.runtime.clone()),
            frames: Some(s.frames),
            seconds: Some(s.seconds),
            fps: Some(s.fps),
            low_1pct_fps: Some(s.low_1pct_fps),
            p50_ms: Some(s.p50_ms),
            p95_ms: Some(s.p95_ms),
            p99_ms: Some(s.p99_ms),
            max_ms: Some(s.max_ms),
            gpu_busy_mean_ms: s.gpu_busy_mean_ms,
            gpu_busy_p95_ms: s.gpu_busy_p95_ms,
        };
    }

    pub fn write(&self, out: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())? + "\n";
        std::fs::write(out.join("result.json"), text).map_err(|e| format!("result.json: {e}"))
    }
}

impl Default for Report {
    fn default() -> Report {
        Report::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key of the contract is there, and nothing else, also when
    /// nothing was measured.
    #[test]
    fn the_result_has_the_keys_of_the_contract() {
        let mut r = Report::new();
        r.camera(&Verdict { position_m: Some(f64::INFINITY), lag: Some(1), ..Verdict::default() });
        let v = serde_json::to_value(&r).unwrap();
        let contract = include_str!("../../CONTRACT.md").replace("\r\n", "\n");
        let block = contract.split("```json\n").find(|b| b.contains("runner_version")).unwrap();
        let wanted = block.split("```").next().unwrap();
        let wanted: serde_json::Value = serde_json::from_str(wanted).unwrap();
        let keys = |v: &serde_json::Value| -> Vec<String> {
            let mut all = vec![];
            for (k, v) in v.as_object().unwrap() {
                all.push(k.clone());
                if let Some(inner) = v.as_object() {
                    all.extend(inner.keys().map(|i| format!("{k}.{i}")));
                }
            }
            all.sort();
            all
        };
        assert_eq!(keys(&v), keys(&wanted));
        assert_eq!(v["camera"]["lag_frames"], 1);
        assert!(v["camera"]["max_position_error_m"].is_null() && v["capture"]["fps"].is_null());
        assert_eq!(serde_json::to_value(Status::NotJudged).unwrap(), "not_judged");
    }

    #[test]
    fn a_recording_also_has_its_kind_and_files() {
        let mut r = Report::new();
        r.recording();
        (r.reason, r.lost_s) = (None, None);
        assert_eq!(r.last_text(), "the recorder ended, 0 saved");
        r.routes = Some(vec!["a.json".into()]);
        r.lost_s = Some(7.25);
        assert_eq!(
            r.last_text(),
            "the recorder ended, 1 saved; a recording of 7.2 s was not saved and is lost"
        );
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!((&v["kind"], &v["routes"][0]), (&"recording".into(), &"a.json".into()));
        assert!(v.get("lost_s").is_none() && v["capture"]["fps"].is_null());
    }
}
