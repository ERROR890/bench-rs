// SPDX-License-Identifier: GPL-3.0-only
//! The track file of CONTRACT.md: an ordered list of zones flown in one start
//! of the game, each naming a route file beside it and optional player place,
//! settle time and scene controls.

use std::collections::HashSet;
use std::path::{Component, Path};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::Digest as _;

use crate::route::{MAX_PLACE_M, Route};

pub const MAX_ZONES: usize = 64;
pub const MAX_SETTLE_S: f64 = 300.0;
pub const MAX_ENEMIES: usize = 256;
const MAX_ENEMY_OFFSET_M: f64 = 1000.0;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Place {
    pub fn array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    fn is_sound(self) -> bool {
        self.array().iter().all(|v| v.is_finite() && v.abs() < MAX_PLACE_M)
    }
}

/// How many vehicles and pedestrians are kept for a zone.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Traffic {
    #[default]
    Natural,
    Factor(f64),
}

impl<'de> Deserialize<'de> for Traffic {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Word(String),
            Number(f64),
        }
        match Raw::deserialize(d)? {
            Raw::Word(w) if w == "natural" => Ok(Traffic::Natural),
            Raw::Word(w) => {
                Err(serde::de::Error::custom(format!("traffic {w:?} is not \"natural\"")))
            }
            Raw::Number(f) if f.is_finite() && (0.0..=1.0).contains(&f) => Ok(Traffic::Factor(f)),
            Raw::Number(f) => {
                Err(serde::de::Error::custom(format!("traffic factor {f} is not in 0..=1")))
            }
        }
    }
}

impl Serialize for Traffic {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match *self {
            Traffic::Natural => s.serialize_str("natural"),
            Traffic::Factor(f) => s.serialize_f64(f),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Enemy {
    pub t: f64,
    pub model: String,
    pub model_hash: u64,
    pub east_m: f64,
    pub north_m: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnemyFile {
    t: f64,
    model: String,
    east_m: f64,
    north_m: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub invincible: bool,
    pub no_wanted: bool,
    pub traffic: Traffic,
    /// Scouting: the DLL logs the height of ground and water along the route.
    pub probe_ground: bool,
    /// The same, and heights and roads on a grid around the camera.
    pub map_ground: bool,
    pub riot: bool,
    pub gang_war: bool,
    pub enemies: Vec<Enemy>,
}

impl Scene {
    /// Checks whether every requested control is supported. Returns a reason
    /// naming the unsupported control(s) if not.
    pub fn check_supported(&self) -> Result<(), String> {
        let mut unsupported = Vec::new();
        if self.riot {
            unsupported.push("riot");
        }
        if self.gang_war {
            unsupported.push("gang_war");
        }
        if !self.enemies.is_empty() {
            unsupported.push("enemies");
        }
        if unsupported.is_empty() {
            Ok(())
        } else {
            Err(format!("unsupported scene control(s): {}", unsupported.join(", ")))
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SceneFile {
    #[serde(default)]
    invincible: bool,
    #[serde(default)]
    no_wanted: bool,
    #[serde(default)]
    traffic: Traffic,
    #[serde(default)]
    probe_ground: bool,
    #[serde(default)]
    map_ground: bool,
    #[serde(default)]
    riot: bool,
    #[serde(default)]
    gang_war: bool,
    #[serde(default)]
    enemies: Vec<EnemyFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneFile {
    name: Option<String>,
    route: String,
    place: Option<Place>,
    settle_s: Option<f64>,
    #[serde(default)]
    scene: SceneFile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackFile {
    schema: u32,
    name: String,
    origin: String,
    zones: Vec<ZoneFile>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub name: String,
    pub route_file: String,
    pub route_sha256: String,
    pub route: Route,
    pub place: Option<Place>,
    pub settle_s: Option<f64>,
    pub scene: Scene,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub name: String,
    pub origin: String,
    /// Changes whenever the track file or any of its route files changes.
    pub sha256: String,
    pub zones: Vec<Zone>,
}

impl Track {
    /// Loads a track file and every route file beside it.
    pub fn load(path: &Path) -> Result<Track, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let track_sha = sha256_bytes(&bytes);
        let text =
            String::from_utf8(bytes).map_err(|e| format!("{}: not UTF-8: {e}", path.display()))?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let f: TrackFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if f.schema != 1 {
            return Err(format!("schema {} is not known, only 1", f.schema));
        }
        if f.name.trim().is_empty() || f.origin.trim().is_empty() {
            return Err("name or origin is empty".into());
        }
        if !(1..=MAX_ZONES).contains(&f.zones.len()) {
            return Err(format!("a track has 1 to {MAX_ZONES} zones, not {}", f.zones.len()));
        }
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let mut zones = Vec::with_capacity(f.zones.len());
        let mut names = HashSet::new();
        for (i, z) in f.zones.into_iter().enumerate() {
            let z_num = i + 1;
            check_relative_route(&z.route)
                .map_err(|e| format!("zone {z_num}: route {:?}: {e}", z.route))?;
            if let Some(p) = z.place
                && !p.is_sound()
            {
                return Err(format!("zone {z_num}: place has coordinates that can't be used"));
            }
            if let Some(s) = z.settle_s
                && (!s.is_finite() || !(0.0..=MAX_SETTLE_S).contains(&s))
            {
                return Err(format!("zone {z_num}: settle_s {s} is not in 0..={MAX_SETTLE_S}"));
            }
            let route_path = dir.join(&z.route);
            let route_bytes = std::fs::read(&route_path)
                .map_err(|e| format!("zone {z_num}: {}: {e}", route_path.display()))?;
            let route_sha256 = sha256_bytes(&route_bytes);
            let route_text = String::from_utf8(route_bytes)
                .map_err(|e| format!("zone {z_num}: {}: not UTF-8: {e}", route_path.display()))?;
            let route = Route::parse(&route_text)
                .map_err(|e| format!("zone {z_num} ({}): {e}", z.route))?;
            let name = match z.name {
                Some(n) if !n.trim().is_empty() => n,
                Some(_) => return Err(format!("zone {z_num}: name is empty")),
                None => route.name.clone(),
            };
            if !names.insert(name.clone()) {
                return Err(format!("zone {z_num}: duplicate zone name {name:?}"));
            }
            let scene = parse_scene(z.scene, route.path.seconds())
                .map_err(|e| format!("zone {z_num} ({name}): {e}"))?;
            zones.push(Zone {
                name,
                route_file: z.route,
                route_sha256,
                route,
                place: z.place,
                settle_s: z.settle_s,
                scene,
            });
        }
        let sha256 = combined_sha256(&track_sha, &zones);
        Ok(Track { name: f.name, origin: f.origin, sha256, zones })
    }

    /// Checks that every zone's scene controls are supported before starting
    /// the game.
    pub fn check_supported(&self) -> Result<(), String> {
        for (i, z) in self.zones.iter().enumerate() {
            z.scene.check_supported().map_err(|e| format!("zone {} ({}): {e}", i + 1, z.name))?;
        }
        Ok(())
    }
}

fn parse_scene(s: SceneFile, route_s: f64) -> Result<Scene, String> {
    if s.enemies.len() > MAX_ENEMIES {
        return Err(format!("more than {MAX_ENEMIES} enemies"));
    }
    let mut enemies = Vec::with_capacity(s.enemies.len());
    for (i, e) in s.enemies.into_iter().enumerate() {
        if !e.t.is_finite() || !(0.0..=route_s).contains(&e.t) {
            return Err(format!("enemies[{i}] t={} is outside 0..={route_s}", e.t));
        }
        let hex =
            e.model.strip_prefix("0x").or_else(|| e.model.strip_prefix("0X")).unwrap_or(&e.model);
        let model_hash = u64::from_str_radix(hex, 16)
            .ok()
            .filter(|h| *h != 0)
            .ok_or_else(|| format!("enemies[{i}] model {:?} is not a 64-bit hex hash", e.model))?;
        if !e.east_m.is_finite()
            || !e.north_m.is_finite()
            || e.east_m.abs() > MAX_ENEMY_OFFSET_M
            || e.north_m.abs() > MAX_ENEMY_OFFSET_M
        {
            return Err(format!("enemies[{i}] offset is out of range"));
        }
        enemies.push(Enemy {
            t: e.t,
            model: e.model,
            model_hash,
            east_m: e.east_m,
            north_m: e.north_m,
        });
    }
    Ok(Scene {
        invincible: s.invincible,
        no_wanted: s.no_wanted,
        traffic: s.traffic,
        probe_ground: s.probe_ground,
        map_ground: s.map_ground,
        riot: s.riot,
        gang_war: s.gang_war,
        enemies,
    })
}

fn check_relative_route(route: &str) -> Result<(), String> {
    if route.trim().is_empty() {
        return Err("path is empty".into());
    }
    let p = Path::new(route);
    if p.is_absolute() {
        return Err("must be a relative path beside the track file".into());
    }
    for c in p.components() {
        if matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err("must stay beside the track file (no .. or root)".into());
        }
    }
    Ok(())
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn combined_sha256(track_sha: &str, zones: &[Zone]) -> String {
    let mut h = sha2::Sha256::new();
    h.update(b"meridian-track-v1\n");
    h.update(track_sha.as_bytes());
    h.update(b"\n");
    for z in zones {
        h.update(z.route_sha256.as_bytes());
        h.update(b"\n");
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("meridian-runner-track-{tag}-{now}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const ROUTE_A: &str = r#"{
        "schema": 1, "name": "zone-a", "origin": "test",
        "time_of_day": "12:00", "weather": "CLEAR", "fov_deg": 50.0,
        "samples": [
            {"t": 0.0, "x": 1.0, "y": 2.0, "z": 3.0, "yaw": 0.0, "pitch": 0.0},
            {"t": 5.0, "x": 6.0, "y": 2.0, "z": 3.0, "yaw": 0.0, "pitch": 0.0}
        ]}"#;

    const ROUTE_B: &str = r#"{
        "schema": 1, "name": "zone-b", "origin": "test",
        "time_of_day": "12:00", "weather": "CLEAR", "fov_deg": null,
        "clock_changes": [{"t": 2.5, "time_of_day": "22:00"}],
        "samples": [
            {"t": 0.0, "x": 10.0, "y": 20.0, "z": 5.0, "yaw": 10.0, "pitch": -5.0},
            {"t": 5.0, "x": 15.0, "y": 20.0, "z": 5.0, "yaw": 10.0, "pitch": -5.0}
        ]}"#;

    #[test]
    fn a_track_is_loaded_and_its_hash_changes_with_either_file() {
        let dir = temp_dir("good");
        std::fs::write(dir.join("a.json"), ROUTE_A).unwrap();
        std::fs::write(dir.join("b.json"), ROUTE_B).unwrap();
        let track_json = r#"{
            "schema": 1,
            "name": "two-zones",
            "origin": "unit test",
            "zones": [
                {"route": "a.json", "place": {"x": 1.0, "y": 2.0, "z": 3.0}, "settle_s": 6.0},
                {"name": "second", "route": "b.json"}
            ]
        }"#;
        let tp = dir.join("track.json");
        std::fs::write(&tp, track_json).unwrap();
        let t1 = Track::load(&tp).unwrap();
        assert_eq!(t1.name, "two-zones");
        assert_eq!(t1.zones.len(), 2);
        assert_eq!(t1.zones[0].name, "zone-a");
        assert_eq!(t1.zones[1].name, "second");
        assert_eq!(t1.zones[0].settle_s, Some(6.0));
        assert_eq!(t1.zones[0].place, Some(Place { x: 1.0, y: 2.0, z: 3.0 }));
        assert_eq!(t1.zones[1].place, None);
        assert!(t1.check_supported().is_ok());

        // Changing a route changes the track SHA-256.
        std::fs::write(dir.join("b.json"), ROUTE_B.replace("22:00", "23:00")).unwrap();
        let t2 = Track::load(&tp).unwrap();
        assert_ne!(t1.sha256, t2.sha256);

        // Changing the track file itself also changes its SHA-256.
        std::fs::write(&tp, track_json.replace("6.0", "7.0")).unwrap();
        let t3 = Track::load(&tp).unwrap();
        assert_ne!(t2.sha256, t3.sha256);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_tracks_are_refused() {
        let dir = temp_dir("bad");
        std::fs::write(dir.join("a.json"), ROUTE_A).unwrap();
        for (json, why) in [
            (r#"{"schema":2,"name":"x","origin":"o","zones":[{"route":"a.json"}]}"#, "schema 2"),
            (r#"{"schema":1,"name":" ","origin":"o","zones":[{"route":"a.json"}]}"#, "empty"),
            (r#"{"schema":1,"name":"x","origin":"o","zones":[]}"#, "1 to 64"),
            (r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"../a.json"}]}"#, "no .."),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"missing.json"}]}"#,
                "zone 1",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json"},{"route":"a.json"}]}"#,
                "duplicate",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json","settle_s":-1.0}]}"#,
                "settle_s",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json","place":{"x":1e9,"y":0,"z":0}}]}"#,
                "place",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json","scene":{"traffic":1.5}}]}"#,
                "traffic",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json","scene":{"traffic":"heavy"}}]}"#,
                "natural",
            ),
        ] {
            let tp = dir.join("t.json");
            std::fs::write(&tp, json).unwrap();
            let e = Track::load(&tp).unwrap_err();
            assert!(e.contains(why), "{json}: {e}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shipped_meridian_tracks_load_and_check_cleanly() {
        let routes = Path::new(env!("CARGO_MANIFEST_DIR")).join("routes");
        let city = Track::load(&routes.join("meridian-city.json")).unwrap();
        assert_eq!(city.name, "meridian-city");
        let names: Vec<&str> = city.zones.iter().map(|z| z.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "waterfront-towers",
                "beach-boulevard",
                "stadium-blocks",
                "canal-district",
                "high-rise-street",
                "river-motorway"
            ]
        );
        assert!(city.zones.iter().all(|z| z.place.is_some() && z.settle_s == Some(6.0)));
        let light = |z: &Zone| {
            let l = &z.route.light;
            format!("{} {} {}", l.time_of_day, l.weather, z.route.clock_changes.len())
        };
        let lights: Vec<String> = city.zones.iter().map(light).collect();
        assert_eq!(
            lights,
            [
                "12:00 CLEAR 1",
                "22:00 RAIN 0",
                "12:00 RAIN 0",
                "22:00 CLEAR 1",
                "12:00 CLEAR 0",
                "12:00 CLEAR 1"
            ]
        );
        assert!(city.check_supported().is_ok());

        let riot = Track::load(&routes.join("meridian-riot.json")).unwrap();
        assert_eq!(riot.name, "meridian-riot");
        assert_eq!(riot.zones.len(), 1);
        let z = &riot.zones[0];
        assert_eq!(z.name, "riot-shootout");
        assert!(z.scene.invincible && z.scene.no_wanted && z.scene.traffic == Traffic::Factor(1.0));
        assert!(z.scene.riot && z.scene.gang_war && z.scene.enemies.len() == 8);
        let why = riot.check_supported().unwrap_err();
        assert!(
            why.contains("riot") && why.contains("gang_war") && why.contains("enemies"),
            "{why}"
        );
    }
}
