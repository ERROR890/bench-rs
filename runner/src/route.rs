// SPDX-License-Identifier: GPL-3.0-only
//! The route file of CONTRACT.md, and the pose at a time on it.

use serde::Deserialize;

use crate::title;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub pos: [f64; 3],
    /// Degrees. Yaw 0 looks along +Y, a left turn is positive.
    pub pitch: f64,
    pub yaw: f64,
}

/// One line of the route: seconds, metres, degrees. The DLL gets these as
/// they are, so the layout is fixed.
#[repr(C)]
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
}

/// More samples than this are refused: 100 per second for ten minutes.
pub const MAX_SAMPLES: usize = 60_000;
pub const MAX_CLOCK_CHANGES: usize = 256;
pub const MAX_SECONDS: f64 = 3600.0;
pub const MAX_PLACE_M: f64 = 1e5;
const MAX_PITCH_DEG: f64 = 89.0;

/// Where the camera is on the route. At least two samples.
#[derive(Clone, Debug, PartialEq)]
pub struct Path(Vec<Sample>);

impl Path {
    pub fn new(samples: Vec<Sample>) -> Result<Path, String> {
        if !(2..=MAX_SAMPLES).contains(&samples.len()) {
            return Err(format!("a route has 2 to {MAX_SAMPLES} samples, not {}", samples.len()));
        }
        if samples[0].t != 0.0 {
            return Err("the first sample's t is not 0".into());
        }
        for (i, s) in samples.iter().enumerate() {
            let place = [s.x, s.y, s.z].iter().all(|v| v.is_finite() && v.abs() < MAX_PLACE_M);
            if !place || !s.yaw.is_finite() || !(-MAX_PITCH_DEG..=MAX_PITCH_DEG).contains(&s.pitch)
            {
                return Err(format!("sample {i} has a place or an angle that can't be flown"));
            }
            if i > 0 && (s.t.is_nan() || s.t <= samples[i - 1].t) {
                return Err(format!("the time does not grow at sample {i}"));
            }
        }
        let path = Path(samples);
        if path.seconds() > MAX_SECONDS {
            return Err(format!("the route is longer than {MAX_SECONDS} s"));
        }
        Ok(path)
    }

    pub fn samples(&self) -> &[Sample] {
        &self.0
    }

    pub fn seconds(&self) -> f64 {
        self.0[self.0.len() - 1].t
    }

    /// Before the start and after the end it stands.
    pub fn pose(&self, t: f64) -> Pose {
        let after = self.0.partition_point(|s| s.t <= t);
        let (a, b) = match after {
            0 => (self.0[0], self.0[0]),
            n if n == self.0.len() => (self.0[n - 1], self.0[n - 1]),
            n => (self.0[n - 1], self.0[n]),
        };
        let f = if b.t > a.t { (t - a.t) / (b.t - a.t) } else { 0.0 };
        between(&a.pose(), &b.pose(), f)
    }
}

impl Sample {
    fn pose(&self) -> Pose {
        Pose { pos: [self.x, self.y, self.z], pitch: self.pitch, yaw: self.yaw }
    }
}

/// The pose at the part `f` of the way from `a` to `b`: the camera moves
/// evenly, and turns the shorter way.
pub fn between(a: &Pose, b: &Pose, f: f64) -> Pose {
    let mix = |a: f64, b: f64| a + (b - a) * f;
    Pose {
        pos: [0, 1, 2].map(|i| mix(a.pos[i], b.pos[i])),
        pitch: mix(a.pitch, b.pitch),
        yaw: wrap_deg(a.yaw + wrap_deg(b.yaw - a.yaw) * f),
    }
}

/// Time of day and weather, which are held during a flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Light {
    pub time_of_day: String,
    pub hour: u32,
    pub minute: u32,
    pub weather: String,
    /// The title's hash of `weather`.
    pub weather_hash: u32,
}

impl Light {
    pub fn parse(time_of_day: &str, weather: &str) -> Result<Light, String> {
        let (hour, minute) =
            time(time_of_day).ok_or_else(|| format!("time_of_day {time_of_day:?} is not HH:MM"))?;
        let weather_hash = hash_of(weather)
            .ok_or_else(|| format!("weather {weather:?} is neither a name nor 0x and a hash"))?;
        let (time_of_day, weather) = (time_of_day.into(), weather.into());
        Ok(Light { time_of_day, hour, minute, weather, weather_hash })
    }
}

/// One clock change during a route, passed to the DLL in fixed layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockChangeParam {
    pub t: f64,
    pub hour: u32,
    pub minute: u32,
}

/// One clock change during a route: at route second `t`, set the clock to
/// `time_of_day` (`HH:MM`) and hold it until the next change or the end.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockChange {
    pub t: f64,
    pub time_of_day: String,
    pub hour: u32,
    pub minute: u32,
}

impl ClockChange {
    pub fn param(&self) -> ClockChangeParam {
        ClockChangeParam { t: self.t, hour: self.hour, minute: self.minute }
    }
}

/// The expected clock `(hour, minute)` at route second `t`.
pub fn clock_at(hour: u32, minute: u32, changes: &[ClockChange], t: f64) -> (u32, u32) {
    let mut current = (hour, minute);
    for c in changes {
        if t >= c.t {
            current = (c.hour, c.minute);
        } else {
            break;
        }
    }
    current
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClockChangeFile {
    t: f64,
    time_of_day: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    schema: u32,
    name: String,
    origin: String,
    time_of_day: String,
    weather: String,
    fov_deg: Option<f64>,
    #[serde(default)]
    clock_changes: Vec<ClockChangeFile>,
    samples: Vec<Sample>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub name: String,
    pub origin: String,
    pub light: Light,
    /// None: the game's own field of view stays.
    pub fov_deg: Option<f64>,
    pub clock_changes: Vec<ClockChange>,
    pub path: Path,
}

impl Route {
    pub fn parse(text: &str) -> Result<Route, String> {
        // Some editors put a mark in front of UTF-8 text.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let f: File = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if f.schema != 1 {
            return Err(format!("schema {} is not known, only 1", f.schema));
        }
        if f.name.trim().is_empty() || f.origin.trim().is_empty() {
            return Err("name or origin is empty".into());
        }
        let light = Light::parse(&f.time_of_day, &f.weather)?;
        if f.fov_deg.is_some_and(|v| !(1.0..=170.0).contains(&v)) {
            return Err("fov_deg is not between 1 and 170".into());
        }
        let path = Path::new(f.samples)?;
        if f.clock_changes.len() > MAX_CLOCK_CHANGES {
            return Err(format!("more than {MAX_CLOCK_CHANGES} clock changes"));
        }
        let mut clock_changes = Vec::with_capacity(f.clock_changes.len());
        let mut last_t = 0.0;
        for (i, c) in f.clock_changes.into_iter().enumerate() {
            if !c.t.is_finite() || c.t <= last_t || c.t >= path.seconds() {
                return Err(format!(
                    "clock_changes[{i}] t={} must grow strictly inside (0, {})",
                    c.t,
                    path.seconds()
                ));
            }
            let (hour, minute) = time(&c.time_of_day).ok_or_else(|| {
                format!("clock_changes[{i}] time_of_day {:?} is not HH:MM", c.time_of_day)
            })?;
            last_t = c.t;
            clock_changes.push(ClockChange { t: c.t, time_of_day: c.time_of_day, hour, minute });
        }
        Ok(Route { name: f.name, origin: f.origin, light, fov_deg: f.fov_deg, clock_changes, path })
    }

    pub fn clock_at(&self, t: f64) -> (u32, u32) {
        clock_at(self.light.hour, self.light.minute, &self.clock_changes, t)
    }
}

fn time(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.split_once(':')?;
    let two = |v: &str| (v.len() == 2 && v.bytes().all(|b| b.is_ascii_digit())).then(|| v.parse());
    let (h, m) = (two(h)?.ok()?, two(m)?.ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// A name, or `0x` and the title's hash of one.
fn hash_of(text: &str) -> Option<u32> {
    if let Some(hex) = text.strip_prefix("0x") {
        return u32::from_str_radix(hex, 16).ok().filter(|h| *h != 0);
    }
    let name = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    (!text.is_empty() && text.bytes().all(name)).then(|| title::hash(text))
}

/// Into [-180, 180).
pub fn wrap_deg(a: f64) -> f64 {
    (a + 180.0).rem_euclid(360.0) - 180.0
}

/// The size of the turn from `a` to `b`, the shorter way round. Infinite if
/// either is not a number, so that a bad read can't pass a limit.
pub fn turn_between(a: f64, b: f64) -> f64 {
    let d = wrap_deg(b - a).abs();
    if d.is_nan() { f64::INFINITY } else { d }
}

/// Metres between two places; infinite if one is not a number.
pub fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt();
    if d.is_nan() { f64::INFINITY } else { d }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{
        "schema": 1, "name": "made-up", "origin": "made up for this test",
        "time_of_day": "09:05", "weather": "CLEAR", "fov_deg": null,
        "samples": [
            {"t": 0.0, "x": 1.0, "y": 2.0, "z": 3.0, "yaw": 170.0, "pitch": 0.0},
            {"t": 2.0, "x": 3.0, "y": 2.0, "z": 7.0, "yaw": -170.0, "pitch": -10.0},
            {"t": 3.0, "x": 3.0, "y": 2.0, "z": 7.0, "yaw": -170.0, "pitch": -10.0}
        ]}"#;

    #[test]
    fn a_route_is_read_and_flown() {
        let r = Route::parse(GOOD).unwrap();
        assert_eq!(
            (r.light.hour, r.light.minute, r.light.weather_hash),
            (9, 5, title::hash("clear"))
        );
        assert_eq!((r.path.seconds(), r.fov_deg), (3.0, None));
        let p = r.path.pose(1.0);
        assert_eq!((p.pos, p.pitch), ([2.0, 2.0, 5.0], -5.0));
        // The shorter way from 170 to -170 goes over 180.
        assert_eq!(turn_between(p.yaw, 180.0), 0.0);
        assert!((r.path.pose(0.5).yaw - 175.0).abs() < 1e-9);
        // It stands before the start and after the end.
        assert_eq!(r.path.pose(-1.0), r.path.pose(0.0));
        assert_eq!(r.path.pose(99.0).pos, [3.0, 2.0, 7.0]);
        assert_eq!(r.path.pose(2.0).yaw, -170.0);
    }

    #[test]
    fn a_weather_may_be_a_hash_and_a_width_is_kept() {
        let text = GOOD.replace("\"CLEAR\"", "\"0x36a83d84\"").replace("null", "55.5");
        let r = Route::parse(&text).unwrap();
        assert_eq!((r.light.weather_hash, r.fov_deg), (0x36a8_3d84, Some(55.5)));
    }

    #[test]
    fn bad_routes_are_refused() {
        for (from, to, why) in [
            ("\"schema\": 1", "\"schema\": 2", "schema 2"),
            ("\"name\": \"made-up\"", "\"name\": \" \"", "name or origin"),
            ("09:05", "24:00", "HH:MM"),
            ("09:05", "9:05", "HH:MM"),
            ("CLEAR", "", "weather"),
            ("CLEAR", "0xzz", "weather"),
            ("null", "0", "fov_deg"),
            ("\"t\": 0.0", "\"t\": 0.5", "first sample"),
            ("\"t\": 3.0", "\"t\": 2.0", "does not grow"),
            ("\"t\": 3.0", "\"t\": 9000.0", "longer than"),
            ("\"z\": 3.0", "\"z\": 1e9", "sample 0"),
            ("\"pitch\": 0.0", "\"pitch\": 90.0", "sample 0"),
            ("\"origin\"", "\"orign\"", "orign"),
        ] {
            let e = Route::parse(&GOOD.replacen(from, to, 1)).unwrap_err();
            assert!(e.contains(why), "{from} to {to}: {e}");
        }
        assert!(Path::new(vec![]).is_err());
    }

    #[test]
    fn angles_go_the_shorter_way() {
        assert!((turn_between(179.0, -179.0) - 2.0).abs() < 1e-9);
        assert!((turn_between(-120.0, 240.0)).abs() < 1e-9);
        assert_eq!(turn_between(f64::NAN, 0.0), f64::INFINITY);
        assert_eq!(distance([f64::NAN, 0.0, 0.0], [0.0; 3]), f64::INFINITY);
    }

    /// The route that comes with the runner: slow, near the player's starting
    /// place in the probe's logs, and above the camera that stood free there.
    #[test]
    fn the_test_route_is_slow_and_near_the_start() {
        let r = Route::parse(include_str!("../routes/station-pan.json")).unwrap();
        assert_eq!((r.name.as_str(), r.path.seconds()), ("station-pan", 60.0));
        assert!((9..17).contains(&r.light.hour) && r.fov_deg.is_none());
        const PLAYER: [f64; 3] = [-911.171, -1232.308, 3.417];
        let mut turned = 0.0;
        for i in 0..600 {
            let (a, b) = (r.path.pose(f64::from(i) / 10.0), r.path.pose(f64::from(i + 1) / 10.0));
            assert!(distance(a.pos, PLAYER) < 10.0 && a.pos[2] > 5.0);
            assert!(distance(a.pos, b.pos) < 0.1 && turn_between(a.yaw, b.yaw) < 1.5);
            turned += turn_between(a.yaw, b.yaw);
        }
        assert!(turned > 180.0, "{turned}");
    }

    #[test]
    fn clock_changes_are_validated_and_looked_up() {
        let with = GOOD.replace(
            "\"fov_deg\": null,",
            "\"fov_deg\": null, \"clock_changes\": [\
             {\"t\": 1.0, \"time_of_day\": \"22:00\"}, \
             {\"t\": 2.5, \"time_of_day\": \"06:30\"}],",
        );
        let r = Route::parse(&with).unwrap();
        assert_eq!(r.clock_changes.len(), 2);
        assert_eq!(r.clock_at(0.0), (9, 5));
        assert_eq!(r.clock_at(0.99), (9, 5));
        assert_eq!(r.clock_at(1.0), (22, 0));
        assert_eq!(r.clock_at(2.49), (22, 0));
        assert_eq!(r.clock_at(2.5), (6, 30));
        assert_eq!(r.clock_at(3.0), (6, 30));
        // Bad times and order are refused.
        for bad in [
            r#"[{"t": 0.0, "time_of_day": "22:00"}]"#,
            r#"[{"t": 3.0, "time_of_day": "22:00"}]"#,
            r#"[{"t": 2.0, "time_of_day": "22:00"}, {"t": 1.0, "time_of_day": "23:00"}]"#,
            r#"[{"t": 1.0, "time_of_day": "25:00"}]"#,
        ] {
            let text = GOOD.replace(
                "\"fov_deg\": null,",
                &format!("\"fov_deg\": null, \"clock_changes\": {bad},"),
            );
            assert!(Route::parse(&text).is_err(), "{bad}");
        }
    }
}
