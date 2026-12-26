//! How smooth a flight was, how much memory it took and whether the build showed more frames than the game's engine made.
//! All of it comes from files that the flight leaves anyway: PresentMon's `frames.csv`, the runner's `camera.log` with the
//! engine's own frame counter, and `load.csv`. The average, the 1% low and the percentiles stay the runner's.
use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use crate::flight_points::{frames_in, parse_frames, parse_load, peak_of, windows, Peak};

/// A frame is a stutter when it took more than twice the median of the frames around it.
const STUTTER: f64 = 2.0;
/// Frames before and after it that count as around it.
const AROUND: usize = 30;
/// Shown frames for each engine frame up to which there are no extra ones, and from which there are.
const NO_EXTRA: f64 = 1.02;
const EXTRA: f64 = 1.5;

/// The frames of one zone's route.
pub(crate) struct Zone {
    pub index: usize,
    /// Second of the route at which the frame began, and its time in ms.
    pub frames: Vec<(f64, f64)>,
    /// Frames that the engine counted in the same time.
    pub engine: Option<u64>,
}

/// The zones of a round from the text of its `camera.log` and `frames.csv`.
pub(crate) fn zones(camera: &str, frames: &str) -> Vec<Zone> {
    let (ticks, windows) = windows(camera);
    let Some(frames) = parse_frames(frames) else { return Vec::new() };
    let counted = engine_frames(camera);
    windows.into_iter().map(|(index, (from, to))| {
        let inside = |at: &&(i64, u64)| (from..=to).contains(&at.0);
        let (first, last) = (counted.iter().find(inside), counted.iter().rfind(inside));
        let engine = first.zip(last).and_then(|(first, last)| last.1.checked_sub(first.1)).filter(|made| *made > 0).map(|made| made + 1);
        let frames = frames_in(&frames, (from, to)).into_iter().map(|frame| ((frame.start - from) as f64 / ticks as f64, frame.ms)).collect();
        Zone { index, frames, engine }
    }).filter(|zone| !zone.frames.is_empty()).collect()
}

/// Tick and engine frame of each `F <n> <thread> <tick> <engine frame> ...` line.
fn engine_frames(camera: &str) -> Vec<(i64, u64)> {
    camera.lines().filter_map(|line| {
        let mut words = line.strip_prefix("F ")?.split_ascii_whitespace();
        Some((words.nth(2)?.parse().ok()?, words.next()?.parse().ok()?))
    }).collect()
}

/// The slowest `one_in`th part of the frames as frames per second: 1000 by their mean. The runner's rule for the 1% low.
pub(crate) fn low(ordered: &[f64], one_in: usize) -> Option<f64> {
    let count = (ordered.len() / one_in).max(1);
    let slowest = ordered.get(ordered.len().checked_sub(count)?..)?;
    Some(1000.0 * count as f64 / slowest.iter().sum::<f64>())
}

/// The nearest rank, as the runner takes it.
pub(crate) fn percentile(ordered: &[f64], percent: f64) -> Option<f64> {
    // In tenths of a percent and whole numbers: 99.9% of 1000 frames is the 999th, which a fraction would round up.
    let rank = ((percent * 10.0).round() as usize * ordered.len()).div_ceil(1000);
    ordered.get(rank.max(1) - 1).copied()
}

pub(crate) fn in_order(times: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut ordered: Vec<f64> = times.collect();
    ordered.sort_unstable_by(f64::total_cmp);
    ordered
}

/// Time in ms that the zone spent in stutters.
fn stutter_ms(frames: &[(f64, f64)]) -> f64 {
    frames.iter().enumerate().filter(|(at, (_, ms))| {
        let around = in_order(frames[at.saturating_sub(AROUND)..(at + AROUND + 1).min(frames.len())].iter().map(|(_, ms)| *ms));
        percentile(&around, 50.0).is_some_and(|median| *ms > STUTTER * median)
    }).map(|(_, (_, ms))| ms).sum()
}

fn round(value: f64, digits: i32) -> f64 { (value * 10f64.powi(digits)).round() / 10f64.powi(digits) }

fn text(path: &Path) -> String { fs::read(path).map(|raw| String::from_utf8_lossy(&raw).into_owned()).unwrap_or_default() }

/// The zones of the round in `folder`.
pub(crate) fn of_round(folder: &Path) -> Vec<Zone> {
    let run = folder.join("run");
    zones(&text(&run.join("camera.log")), &text(&run.join("frames.csv")))
}

/// For the flight's freecam.json. Null when the round in `folder` left no frames.
pub(crate) fn of(folder: &Path) -> Value {
    let zones = of_round(folder);
    if zones.is_empty() { return Value::Null; }
    let times = in_order(zones.iter().flat_map(|zone| zone.frames.iter().map(|(_, ms)| *ms)));
    let whole: f64 = times.iter().sum();
    let over = |limit: f64| times.iter().filter(|ms| **ms > limit).count();
    let mut slowest: Vec<(usize, f64, f64)> = zones.iter().flat_map(|zone| zone.frames.iter().map(|(at, ms)| (zone.index, *at, *ms))).collect();
    slowest.sort_by(|a, b| b.2.total_cmp(&a.2));
    slowest.truncate(3);
    let load = parse_load(&text(&folder.join(crate::flight_load::FILE)));
    let (_, windows) = windows(&text(&folder.join("run").join("camera.log")));
    let peak = |what: Peak| peak_of(&load, &windows, what);
    json!({
        "p999_ms": percentile(&times, 99.9).map(|ms| round(ms, 2)), "low_01pct_fps": low(&times, 1000).map(|fps| round(fps, 1)),
        "over50": over(50.0), "over100": over(100.0), "over250": over(250.0),
        "stutter_pct": round(zones.iter().map(|zone| stutter_ms(&zone.frames)).sum::<f64>() / whole * 100.0, 2),
        "slowest": slowest.iter().map(|(zone, at, ms)| json!({"zone": zone, "second": round(*at, 1), "ms": round(*ms, 1)})).collect::<Vec<_>>(),
        "ram_peak_mb": peak(Peak::Ram), "vram_peak_mb": peak(Peak::Vram), "vram_total_mb": peak(Peak::VramTotal),
        "engine": engine(&zones),
    })
}

/// Shown frames against the engine's own. The zone that differs most speaks for the flight. Null without the counter.
pub(crate) fn engine(zones: &[Zone]) -> Value {
    let counted: Vec<(&Zone, u64)> = zones.iter().filter_map(|zone| Some((zone, zone.engine?))).collect();
    if zones.is_empty() || counted.len() != zones.len() { return Value::Null; }
    let most = counted.iter().map(|(zone, made)| zone.frames.len() as f64 / *made as f64).fold(0.0, f64::max);
    json!({"shown": zones.iter().map(|zone| zone.frames.len()).sum::<usize>(), "made": counted.iter().map(|(_, made)| made).sum::<u64>(), "shown_per_made": round(most, 3)})
}

/// Whether frame generation was off, as far as the frames tell. None when they do not.
/// Frames that a graphics driver adds after the build has shown its own are not among them.
pub(crate) fn frame_generation_off(quality: &Value) -> Option<bool> {
    let ratio = quality["engine"]["shown_per_made"].as_f64()?;
    if ratio <= NO_EXTRA { Some(true) } else if ratio >= EXTRA { Some(false) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One zone of `made` engine frames of 10 ms, each shown `times` times.
    fn round_with(made: usize, times: usize) -> (String, String) {
        let (mut camera, mut frames) = ("H 2 1000 20 1 10\nU 1 21 2 6 1\nP 4 10000\n".to_string(), "Application,ProcessID,SwapChainAddress,MsBetweenPresents,CPUStartQPC\n".to_string());
        for at in 0..made {
            let tick = 10_000 + at * 10;
            camera.push_str(&format!("F {at} 7 {tick} {} 0 0\n", 500 + at));
            for shown in 0..times { frames.push_str(&format!("demo.exe,42,0xA,{},{}\n", 10.0 / times as f64, tick + shown * 10 / times)); }
        }
        (camera + &format!("P 5 {}\n", 10_000 + made * 10), frames)
    }

    #[test]
    fn extra_frames_are_seen() {
        for (times, off) in [(1, Some(true)), (2, Some(false)), (3, Some(false))] {
            let (camera, frames) = round_with(200, times);
            let engine = engine(&zones(&camera, &frames));
            assert_eq!((&engine["made"], &engine["shown"]), (&json!(200), &json!(200 * times)));
            assert_eq!(frame_generation_off(&json!({"engine": engine})), off, "{times}");
        }
        let (_, frames) = round_with(200, 1);
        let silent = zones("H 2 1000 20 1 10\nP 4 10000\nP 5 12000\n", &frames);
        assert!(engine(&silent).is_null(), "no counter, no claim");
        assert_eq!(frame_generation_off(&json!({"engine": null})), None);
        assert_eq!(frame_generation_off(&json!({"engine": {"shown_per_made": 1.2}})), None);
    }

    #[test]
    fn slow_frames_are_counted_where_they_were() {
        let dir = crate::build_repairs::ScratchFolder::new("quality").unwrap();
        let run = dir.0.join("run");
        fs::create_dir_all(&run).unwrap();
        assert!(of(&dir.0).is_null());
        let mut frames = "Application,ProcessID,SwapChainAddress,MsBetweenPresents,CPUStartQPC\n".to_string();
        for at in 0..1000 { frames.push_str(&format!("demo.exe,42,0xA,{},{}\n", if at == 500 { 300 } else { 10 }, 10_000 + at)); }
        fs::write(run.join("frames.csv"), frames).unwrap();
        fs::write(run.join("camera.log"), "H 2 1000 20 1 10\nU 3 21 2 6 1\nP 4 10000\nP 5 11000\n").unwrap();
        let found = of(&dir.0);
        assert_eq!((&found["over50"], &found["over100"], &found["over250"]), (&json!(1), &json!(1), &json!(1)));
        assert_eq!(found["slowest"][0], json!({"zone": 3, "second": 0.5, "ms": 300.0}));
        assert_eq!((&found["p999_ms"], &found["low_01pct_fps"], &found["stutter_pct"]), (&json!(10.0), &json!(3.3), &json!(2.92)));
        assert!(found["engine"].is_null() && found["vram_peak_mb"].is_null());
    }

    #[test]
    fn a_slow_part_is_no_stutter() {
        let steady: Vec<(f64, f64)> = (0..200).map(|at| (0.0, if at < 100 { 10.0 } else { 40.0 })).collect();
        assert!(stutter_ms(&steady[..100]) == 0.0 && stutter_ms(&steady[100..]) == 0.0);
    }

    #[test]
    fn the_rules_are_those_of_the_runner() {
        let times = in_order((1..=200).map(f64::from));
        assert_eq!((percentile(&times, 50.0), percentile(&times, 95.0), percentile(&times, 99.0)), (Some(100.0), Some(190.0), Some(198.0)));
        assert_eq!(low(&times, 100), Some(2000.0 / 399.0));
        assert_eq!((low(&[], 100), percentile(&[], 50.0)), (None, None));
    }
}
