// SPDX-License-Identifier: GPL-3.0-only
//! Logs made by a simulated title, most of them with one fault each.

use super::*;
use crate::flight::{Flight, Timing};
use crate::log::{Record, Sky};
use crate::ready::Look;
use crate::route::{Path, Sample, wrap_deg};

const TICKS: i64 = 10_000_000;
const TIMING: Timing =
    Timing { ready_s: 0.5, settle_s: 0.5, steady_s: 2.0, try_s: 0.5, rest_s: 0.5, watch_s: 3.0 };
/// The simulated game's own camera.
const GAME: ([f32; 3], [f32; 3]) = ([500.0, 700.0, 30.9], [-5.0, 0.0, 170.0]);
const WEATHER: u32 = 77;
/// Frame numbers at 60 frames per second: the moves, and the route.
const TRIES_AT: u32 = 150;
const ROUTE_AT: u32 = 330;

type Seen = ([f32; 3], [f32; 3]);

/// 20 s: 5 m each second, and 30 degrees each second from the middle on.
fn asked() -> Asked {
    let at = |t: f64, yaw| Sample { t, x: 480.0 + 5.0 * t, y: 720.0, z: 35.0, yaw, pitch: -3.0 };
    let path = Path::new(vec![at(0.0, 120.0), at(10.0, 120.0), at(20.0, 60.0 - 360.0)]).unwrap();
    Asked {
        plan: Plan::new(path, TIMING),
        hour: 12,
        minute: 0,
        weather: WEATHER,
        fov: None,
        clock_changes: vec![],
        place: None,
    }
}

/// A title that shows the camera put `lag` frames ago, and its faults.
struct Sim {
    /// Lag by frame number.
    lag: fn(u32) -> u32,
    /// Seconds from frame `n` to the next one.
    frame_s: fn(u32) -> f64,
    /// Added to the time on the stamp (and so to the pose put).
    stamp_off: f64,
    /// Changes what is read: frame number, phase, what the title shows.
    read: fn(u32, Option<Phase>, Seen) -> Seen,
}

const GOOD: Sim = Sim { lag: |_| 1, frame_s: |_| 1.0 / 60.0, stamp_off: 0.0, read: |_, _, s| s };

impl Sim {
    fn log(&self) -> Log {
        let plan = asked().plan;
        let mut flight = Flight::new(plan.clone(), TICKS);
        let (count, route_s) = (plan.path.samples().len(), plan.path.seconds());
        let mut lines = vec![Log::header(TICKS, &TIMING, count, route_s)];
        let mut put_by_frame: Vec<Option<Seen>> = Vec::new();
        let (mut now, mut phase, mut done_for, mut back) = (6_000_000, None, 0, 0);
        // The looks while the title loads; the last one is the first frame's.
        for n in 0..=50 {
            lines.push(Record::Look(look(now - (50 - n) * TICKS / 100)).line());
        }
        lines.push(Record::Meant { asked: WEATHER, meant: WEATHER }.line());
        lines.push(Record::Fov(50.0).line());
        for n in 0..1_000_000u32 {
            let shown = n.checked_sub((self.lag)(n)).and_then(|i| put_by_frame[i as usize]);
            let (pos, rot) = (self.read)(n, phase, shown.unwrap_or(GAME));
            let (read, at) = (now, now + 100);
            if n % 15 == 0 {
                let (minute, from) = if n == 0 { (30, 5) } else { (0, WEATHER) };
                lines.push(Record::Sky(Sky { at, hour: 12, minute, from, to: from }).line());
            }
            // Half a second after the end, the starter calls `stop`.
            done_for += u32::from(phase == Some(Phase::Done));
            if done_for == 30 {
                phase = Some(Phase::Return);
                done_for = u32::MAX / 2;
                // As in the DLL: given back first, the next read comes later.
                let at = read - 100;
                lines.push(Record::Phase { phase: Phase::Return, at }.line());
                lines.push(Record::Release { at }.line());
            }
            let over = phase == Some(Phase::Return);
            let mut write = None;
            if !over {
                let (started, p) = flight.frame(at);
                if let Some(p) = started {
                    phase = started;
                    lines.push(Record::Phase { phase: p, at }.line());
                }
                let t = p.t + self.stamp_off;
                let pose = plan.pose(p.phase, t).unwrap();
                let rot = [pose.pitch, 0.0, pose.yaw].map(|v| v as f32);
                let pos = pose.pos.map(|v| v as f32);
                write = Some(Write { phase: p.phase, t, pos, rot, done: at + 50 });
            }
            put_by_frame.push(write.map(|w| (w.pos, w.rot)));
            let (engine_frame, engine_ms) = (5000 + n, n);
            let frame = Frame {
                seq: n,
                thread: 1,
                read,
                engine_frame,
                engine_ms,
                pos,
                rot,
                fov: 50.0,
                write,
            };
            lines.push(Record::Frame(frame).line());
            back += u32::from(over);
            if back == 180 {
                break;
            }
            now += ((self.frame_s)(n) * TICKS as f64) as i64;
        }
        lines.push(Log::last_line(0));
        Log::parse(&(lines.join("\n") + "\n")).unwrap()
    }

    fn judge(&self) -> Verdict {
        judge(&self.log(), &asked())
    }
}

/// The normal game camera, near the player.
fn look(at: i64) -> Look {
    let player = Some([GAME.0[0] - 2.0, GAME.0[1] - 2.0, GAME.0[2] - 1.0]);
    Look { at, engine_frame: 1, pos: GAME.0, rot: GAME.1, fov: 50.0, player }
}

/// The verdict on a good log after one change.
fn with(change: impl FnOnce(&mut Log)) -> Verdict {
    let mut log = GOOD.log();
    change(&mut log);
    judge(&log, &asked())
}

#[track_caller]
fn fails(v: &Verdict, why: &str) {
    assert!(v.failed.iter().any(|f| f.contains(why)), "no {why:?} in {:#?}", v.failed);
}

#[track_caller]
fn passes(v: &Verdict) {
    assert!(v.passed(), "{:#?}", v.failed);
}

#[test]
fn a_good_flight_passes() {
    let v = GOOD.judge();
    passes(&v);
    assert_eq!((v.lag, v.samples), (Some(1), Some(20)));
    assert!(v.position_m.unwrap() < 0.001 && v.heading_deg.unwrap() < 0.001);
    assert!(v.notes.iter().any(|n| n.contains("sky before the flight: 12:30")));
    // The frame numbers that the tests below rely on.
    let log = GOOD.log();
    let first = |p| log.frames.iter().position(|f| f.write.is_some_and(|w| w.phase == p));
    assert!(first(Phase::Tries).unwrap().abs_diff(TRIES_AT as usize) < 5);
    assert!(first(Phase::Route).unwrap().abs_diff(ROUTE_AT as usize) < 5);
}

#[test]
fn a_slow_or_uneven_flight_passes_too() {
    // 30 frames per second with a 0.24 s frame now and then.
    let v = Sim { frame_s: |n| if n % 97 == 96 { 0.24 } else { 1.0 / 30.0 }, ..GOOD }.judge();
    passes(&v);
    // Then the clock error is far over the limit; it is only reported.
    let position = v.notes.iter().find(|n| n.starts_with("position")).unwrap();
    assert!(position.contains("worst clock error 1."), "{position}");
}

#[test]
fn the_lag_is_measured() {
    for (k, lag) in [(1, (|_| 1) as fn(u32) -> u32), (2, |_| 2), (3, |_| 3)] {
        let v = Sim { lag, ..GOOD }.judge();
        passes(&v);
        assert_eq!(v.lag, Some(k));
    }
    fails(&Sim { lag: |_| 4, ..GOOD }.judge(), "the lag is 4 frames");
    // Another lag from the middle of the moves on.
    let v = Sim { lag: |n| if n < TRIES_AT + 70 { 1 } else { 2 }, ..GOOD }.judge();
    fails(&v, "not the same in all tries");
    // The camera never moves at all.
    let v = Sim { read: |_, _, _| GAME, ..GOOD }.judge();
    fails(&v, "not the same in all tries");
    assert_eq!((v.lag, v.position_m, v.heading_deg), (None, None, None));
}

#[test]
fn a_stuck_or_late_camera_fails() {
    // Stands for 1 s where it was at the start of the route.
    let read = |n, _, s: Seen| {
        let held = (ROUTE_AT + 5..ROUTE_AT + 65).contains(&n);
        (if held { [480.0, 720.0, 35.0] } else { s.0 }, s.1)
    };
    fails(&Sim { read, ..GOOD }.judge(), "position error");
    // k is 1, but one frame of the route is 2 behind: 0.17 m at 30 fps.
    let lag = |n: u32| if n == ROUTE_AT { 2 } else { 1 };
    fails(&Sim { lag, frame_s: |_| 1.0 / 30.0, ..GOOD }.judge(), "position error");
    // The picture no longer turns.
    let read =
        |_, p, s: Seen| (s.0, if p == Some(Phase::Route) { [-3.0, 0.0, 120.0] } else { s.1 });
    fails(&Sim { read, ..GOOD }.judge(), "yaw error");
}

#[test]
fn a_wrong_route_time_fails() {
    // Put and stamp agree, but the time on both is not the real one.
    for off in [0.006, -0.006, 0.2] {
        fails(&Sim { stamp_off: off, ..GOOD }.judge(), "off the real clock");
    }
}

#[test]
fn a_put_that_is_not_the_plans_pose_fails() {
    let v = with(|l| l.frames[600].write.as_mut().unwrap().pos[2] += 0.01);
    fails(&v, "not the pose of their stamped time");
    fails(&with(|l| l.frames[600].write = None), "have no put");
}

#[test]
fn an_old_pose_fails_the_age_check() {
    // Our code did not run for 1 s although the engine went on: the read
    // still fits the last put, but that put is far too old.
    let v = with(|l| {
        let i = ROUTE_AT as usize + 100;
        l.frames.drain(i..i + 60);
        let last = l.frames[i - 1].write.unwrap();
        (l.frames[i].pos, l.frames[i].rot) = (last.pos, last.rot);
        for (n, f) in l.frames.iter_mut().enumerate() {
            f.seq = n as u32;
        }
    });
    fails(&v, "a shown pose is older");
    assert!(v.notes.iter().any(|n| n.contains("1 times an engine frame passed without us")));
}

#[test]
fn a_camera_taken_back_fails_and_a_late_one_is_not_called_so() {
    let taken = |v: &Verdict| v.failed.iter().any(|f| f.contains("took the camera back"));
    let read = |n, _, s| if n == 600 { GAME } else { s };
    assert!(taken(&Sim { read, ..GOOD }.judge()));
    // The game's camera from the third move on: no lag, and a taken camera.
    let read = |n, _, s| if n > TRIES_AT + 65 { GAME } else { s };
    let v = Sim { read, ..GOOD }.judge();
    assert!(v.lag.is_none() && taken(&v), "{:#?}", v.failed);
    for lag in [(|_| 2) as fn(u32) -> u32, |_| 4, |n| if n < TRIES_AT + 65 { 1 } else { 2 }] {
        let v = Sim { lag, ..GOOD }.judge();
        assert!(!taken(&v), "{:#?}", v.failed);
    }
}

#[test]
fn numbers_that_are_none_fail() {
    let read = |n, _, s: Seen| if n == 600 { ([f32::NAN; 3], s.1) } else { s };
    fails(&Sim { read, ..GOOD }.judge(), "position error");
    let read = |n, _, s: Seen| if n == 600 { (s.0, [-3.0, 0.0, f32::NAN]) } else { s };
    fails(&Sim { read, ..GOOD }.judge(), "yaw error");
}

#[test]
fn the_angle_limit_is_2_degrees_the_shorter_way() {
    fn ours(p: Option<Phase>) -> bool {
        p.is_some_and(|p| p != Phase::Return)
    }
    let read = |_, _, s: Seen| (s.0, [s.1[0] + 1.9, 0.0, s.1[2] + 360.0]);
    passes(&Sim { read, ..GOOD }.judge());
    let read = |_, p, s: Seen| {
        if ours(p) { (s.0, [s.1[0] + 2.1, 0.0, s.1[2]]) } else { s }
    };
    fails(&Sim { read, ..GOOD }.judge(), "pitch error");
    let read = |_, p, s: Seen| {
        if ours(p) { (s.0, [s.1[0], 0.0, wrap_deg(f64::from(s.1[2]) - 2.1) as f32]) } else { s }
    };
    fails(&Sim { read, ..GOOD }.judge(), "yaw error");
}

#[test]
fn samples_and_gaps_have_limits() {
    let gaps = |frame_s| {
        let log = Sim { frame_s, ..GOOD }.log();
        let mut v = Verdict::default();
        samples(&mut v, &log, 20.0);
        v
    };
    // One frame of 3.9 s hides up to 3 of the 20 seconds, 3 may be missing.
    passes(&gaps(|n| if n == 600 { 3.9 } else { 1.0 / 60.0 }));
    fails(&gaps(|n| if n == 600 { 5.1 } else { 1.0 / 60.0 }), "a gap of");
    // Two gaps of 4 s: each is allowed, but too many samples are missing.
    let v = gaps(|n| if n == 500 || n == 700 { 4.0 } else { 1.0 / 60.0 });
    fails(&v, "one-second samples");
    assert!(!v.failed.iter().any(|f| f.contains("a gap of")));
    // A gap at the end counts too.
    let mut log = GOOD.log();
    let end = start_of(&log, Phase::Route) + 14 * TICKS;
    log.frames.retain(|f| f.read < end);
    let mut v = Verdict::default();
    samples(&mut v, &log, 20.0);
    fails(&v, "a gap of 6.0");
}

#[test]
fn the_games_camera_must_come_back_and_stay() {
    // Our last pose is still seen after the release.
    let read = |_, p, s: Seen| {
        if p == Some(Phase::Return) { ([580.0, 720.0, 35.0], [-3.0, 0.0, 60.0]) } else { s }
    };
    fails(&Sim { read, ..GOOD }.judge(), "not back within");
    // The game's own camera stands in the same place but looks another way.
    let read = |_, p, s: Seen| {
        if p == Some(Phase::Return) { ([580.0, 720.0, 35.0], GAME.1) } else { s }
    };
    passes(&Sim { read, ..GOOD }.judge());
    fails(&with(|l| l.release = None), "never given back");
    // Watched too short: nothing is proven.
    fails(&with(|l| l.frames.truncate(l.frames.len() - 100)), "was watched for only");
}

#[test]
fn a_sky_that_was_not_held_fails() {
    /// The check in the middle of the route.
    fn middle(l: &mut Log) -> &mut Sky {
        let at = l.start_of(Phase::Route).unwrap() + 10 * TICKS;
        l.skies.iter_mut().find(|s| s.at > at).unwrap()
    }
    fails(&with(|l| l.skies.clear()), "never checked during the route");
    let v = with(|l| (middle(l).hour, middle(l).minute) = (11, 54));
    fails(&v, "the time of day was not held: 11:54");
    // The clock runs on a little between two checks.
    passes(&with(|l| middle(l).minute = 5));
    let v = with(|l| middle(l).to = 0x36a8_3d84);
    fails(&v, "to CLEAR (0x36a83d84) during the route");
    fails(&with(|l| l.meant = None), "which weather was held");
    // Midnight is near midnight.
    let mut log = GOOD.log();
    log.skies.iter_mut().for_each(|s| (s.hour, s.minute) = (23, 58));
    passes(&judge(&log, &Asked { hour: 0, minute: 0, ..asked() }));
}

#[test]
fn a_log_with_something_missing_fails() {
    passes(&with(|_| ()));
    fails(&with(|l| l.end = None), "no last line");
    fails(&with(|l| l.end = Some(8)), "log records were lost");
    fails(&with(|l| _ = l.frames.remove(500)), "frames are missing");
    fails(&with(|l| l.frames.clear()), "frames are missing");
    fails(&with(|l| l.frames[500].engine_frame -= 1), "not in order");
    fails(&with(|l| _ = l.phases.remove(1)), "phases");
    fails(&with(|l| l.phases[5].1 -= TICKS), "lasted");
    // A phase start that is moved, so that a wrong time looks right.
    fails(&with(|l| l.phases[4].1 += TICKS / 10), "does not match its frames");
    fails(&with(|l| l.samples = 4), "of another route");
    fails(&with(|l| l.timing.steady_s = 9.0), "of other settings");
    fails(&with(|l| l.meant = Some((5, 5))), "of other settings");
}

/// No flight counts if its log does not show the end of loading.
#[test]
fn a_flight_that_begins_while_the_title_loads_fails() {
    let early = "loading was over before the flight began";
    fails(&with(|l| l.looks.clear()), early);
    // The normal camera was not there for long enough.
    fails(&with(|l| _ = l.looks.remove(0)), early);
    // The camera was high above the player until just now.
    fails(&with(|l| l.looks[30].pos[2] += 126.0), early);
    fails(&with(|l| l.looks[30].player = None), early);
    // The flight began later than the gate opened, or before.
    fails(&with(|l| l.looks.iter_mut().for_each(|k| k.at -= 1)), early);
    fails(&with(|l| l.looks.push(look(l.frames[0].read + 1))), early);
}

/// The first second of a new camera is judged like every other.
#[test]
fn a_wrong_picture_right_at_the_start_fails() {
    let read = |n, _, s: Seen| if n == 20 { ([s.0[0] + 0.2, s.0[1], s.0[2]], s.1) } else { s };
    let v = Sim { read, ..GOOD }.judge();
    fails(&v, "position error");
    assert!(!v.failed.iter().any(|f| f.contains("took the camera back")));
}
