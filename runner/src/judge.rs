// SPDX-License-Identifier: GPL-3.0-only
//! The limits of a flight, worked out from the log alone. Everything that is
//! missing, damaged or not a number fails.

use crate::flight::{Phase, Plan, TRIES, TRY_M, try_number};
use crate::log::{Frame, Log, TrackLog, Write};
use crate::ready::{Gate, Waiting};
use crate::route::{ClockChange, Pose, clock_at, distance, turn_between};
use crate::title::weather_text;

pub const MAX_POS_M: f64 = 0.10;
pub const MAX_ANGLE_DEG: f64 = 2.0;
pub const MAX_LAG: u32 = 3;
/// So much of the route's seconds needs at least one frame.
pub const MIN_SAMPLES: f64 = 5.0 / 6.0;
pub const MAX_GAP_S: f64 = 5.0;
pub const MAX_CLOCK_S: f64 = 0.005;
pub const LONG_FRAME_S: f64 = 0.100;
/// The return must have been watched for this part of the time asked for: two
/// of the usual three seconds.
const MIN_WATCHED: f64 = 2.0 / 3.0;
/// Within this time the game's own camera must be back.
pub const MAX_RETURN_S: f64 = 2.0;
/// The game's camera is back when the read is this far from our last pose.
const BACK_M: f64 = 1.0;
/// The game has taken the camera when the read is this far from every place
/// where we put it in the last [`RECENT_PUTS`] frames. This only gives the
/// failure its name: [`MAX_POS_M`] fails such a frame in any case.
const TAKEN_M: f64 = BACK_M;
const RECENT_PUTS: usize = 10;
/// The title's clock runs on between two checks, about 30 times as fast as
/// ours. More than this is a clock that was not held.
const MAX_CLOCK_OFF_MIN: u32 = 5;

/// What the starter asked the DLL for.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub plan: Plan,
    pub hour: u32,
    pub minute: u32,
    pub weather: u32,
    /// None: the game's own field of view stays.
    pub fov: Option<f64>,
    pub clock_changes: Vec<ClockChange>,
    /// Player place to teleport to before taking the camera (zones only).
    pub place: Option<[f64; 3]>,
}

/// What a log shows. A pass has no `failed` lines.
#[derive(Clone, Debug, Default)]
pub struct Verdict {
    /// Failed checks, the first one first.
    pub failed: Vec<String>,
    pub notes: Vec<String>,
    pub lag: Option<u32>,
    /// The worst frame from the first put to the giving back, if the lag is
    /// known; infinite if a read was not a number.
    pub position_m: Option<f64>,
    pub heading_deg: Option<f64>,
    /// Seconds of the route with at least one frame.
    pub samples: Option<usize>,
}

impl Verdict {
    pub fn passed(&self) -> bool {
        self.failed.is_empty()
    }

    fn check(&mut self, good: bool, what: impl FnOnce() -> String) {
        if !good {
            self.failed.push(what());
        }
    }
}

/// The largest value seen, with the frame and the time it was seen at.
#[derive(Clone, Copy, Debug, Default)]
struct Worst {
    value: f64,
    frame: u32,
    at_s: f64,
}

impl Worst {
    fn see(&mut self, value: f64, frame: u32, at_s: f64) {
        let value = if value.is_nan() { f64::INFINITY } else { value };
        if value > self.value {
            *self = Worst { value, frame, at_s };
        }
    }

    fn text(&self, unit: &str) -> String {
        format!("{:.4} {unit} (engine frame {}, {:.2} s)", self.value, self.frame, self.at_s)
    }
}

/// Judges a flight's log.
pub fn judge(log: &Log, asked: &Asked) -> Verdict {
    let mut v = Verdict::default();
    structure(&mut v, log, asked, true);
    if !v.passed() {
        return v;
    }
    judge_body(&mut v, log, asked);
    v
}

/// Judges one zone (0-based `zone_idx`) of a multi-zone track log.
pub fn judge_zone(track: &TrackLog, zone_idx: usize, asked: &Asked) -> Verdict {
    let mut v = Verdict::default();
    let Some(z) = track.zones.get(zone_idx) else {
        v.failed.push(format!("zone {} is missing from the log", zone_idx + 1));
        return v;
    };
    v.check(z.index as usize == zone_idx + 1, || {
        format!("log has zone {} instead of {}", z.index, zone_idx + 1)
    });
    v.check(z.has_place == asked.place.is_some(), || {
        "the log's teleport setting does not match the track".into()
    });
    v.check((z.settle_s - asked.plan.load_min_s).abs() < 1e-6, || {
        "the log's settle_s does not match the track".into()
    });
    if zone_idx == 0 {
        v.check(world_was_ready_track(track, &z.log), || {
            "the log does not show that loading was over before the flight began".into()
        });
    }
    structure(&mut v, &z.log, asked, false);
    if !v.passed() {
        return v;
    }
    if let Some(to) = asked.place {
        match z.log.teleport {
            Some((_, pos)) => {
                let at = wide(pos);
                let off = ((at[0] - to[0]).powi(2) + (at[1] - to[1]).powi(2)).sqrt();
                v.check(off <= 5.0 && at[2] >= to[2] - 3.0, || {
                    format!(
                        "player landed at ({:.1}, {:.1}, {:.1}), {:.1} m from ({:.1}, {:.1}, {:.1})",
                        at[0], at[1], at[2], off, to[0], to[1], to[2]
                    )
                });
                v.notes.push(format!(
                    "teleport landed at ({:.1}, {:.1}, {:.1}), {off:.2} m off",
                    at[0], at[1], at[2]
                ));
            }
            None => v.failed.push("the log has no teleport landing record".into()),
        }
    }
    judge_body(&mut v, &z.log, asked);
    v
}

fn judge_body(v: &mut Verdict, log: &Log, asked: &Asked) {
    v.lag = measure_lag(v, log);
    if let Some(k) = v.lag {
        follow(v, log, &asked.plan, k);
    } else {
        // Without a lag no frame can be judged, and the flight has failed. A
        // camera that was taken back is still named: that needs no lag, and
        // it explains the missing one.
        not_taken(v, log);
    }
    samples(v, log, asked.plan.path.seconds());
    sky(v, log, asked);
    given_back(v, log);
}

/// Judges the log of a recording: everything was given back. The samples were
/// checked frame by frame while they were taken. Where the game's own camera
/// is after that has no limit, because a person may leave ours just there.
pub fn judge_recording(log: &Log) -> Verdict {
    let mut v = Verdict::default();
    finished(&mut v, log);
    v.check(log.release.is_some(), || "the camera was never given back".into());
    sky_before_and_after(&mut v, log);
    v
}

/// The DLL came to its end and has no complaint.
fn finished(v: &mut Verdict, log: &Log) {
    v.check(log.end == Some(0), || match log.end {
        None => "the log has no last line: the DLL never finished".into(),
        Some(bits) => format!("the DLL reports: {}", crate::shared::fault::names(bits)),
    });
}

/// The log is whole, and all phases are there and long enough.
fn structure(v: &mut Verdict, log: &Log, asked: &Asked, check_looks: bool) {
    let path = &asked.plan.path;
    let same = log.timing == asked.plan.timing
        && (log.samples, log.route_s) == (path.samples().len(), path.seconds())
        && log.meant.is_none_or(|m| m.0 == asked.weather);
    v.check(same, || "the log is of another route or of other settings".into());
    finished(v, log);
    let numbered = log.frames.iter().enumerate().all(|(i, f)| f.seq as usize == i);
    v.check(numbered && !log.frames.is_empty(), || "frames are missing in the log".into());
    let in_order = log.frames.windows(2).all(|w| {
        let newer = w[1].engine_frame.wrapping_sub(w[0].engine_frame);
        w[1].read > w[0].read && newer != 0 && newer < 1 << 31
    });
    v.check(in_order, || "the frames are not in order".into());
    let wanted = if asked.place.is_some() { Phase::TELEPORT_FLIGHT } else { Phase::FLIGHT };
    let got: Vec<Phase> = log.phases.iter().map(|p| p.0).collect();
    v.check(got == wanted, || format!("phases {got:?} instead of {wanted:?}"));
    if check_looks {
        v.check(world_was_ready(log), || {
            "the log does not show that loading was over before the flight began".into()
        });
    }
    if !v.passed() {
        return;
    }
    // Each phase lasted as long as the plan says, by the real clock.
    for w in log.phases.windows(2) {
        let ((phase, from), (_, to)) = (w[0], w[1]);
        let least = asked.plan.least_s(phase).unwrap_or(0.0);
        let lasted = seconds(log, from, to);
        v.check(lasted >= least - 0.001, || {
            format!("phase {phase:?} lasted {lasted:.2} s instead of {least:.2} s")
        });
        if phase == Phase::Teleport {
            // Teleport runs before the camera is created, so it has no puts.
            continue;
        }
        // Its start lies inside the frame that made its first put.
        let mut puts = log.frames.iter().filter_map(|f| f.write.map(|w| (f.read, w)));
        let first = puts.find(|(_, w)| w.phase == phase);
        let inside = first.is_some_and(|(read, w)| read <= from && from <= w.done);
        v.check(inside, || format!("the start of phase {phase:?} does not match its frames"));
    }
}

/// The looks before the flight, given to the gate once more: it opens with
/// the last one, and the flight begins in that very frame.
fn world_was_ready(log: &Log) -> bool {
    let mut gate = Gate::new(log.timing.ready_s, log.ticks_per_s);
    let opened = log.looks.iter().position(|l| gate.see(*l) == Waiting::Nothing);
    let (Some(last), Some(first), Some(begin)) =
        (log.looks.last(), log.frames.first(), log.phases.first())
    else {
        return false;
    };
    opened == Some(log.looks.len() - 1) && last.at == first.read && last.at <= begin.1
}

/// In track mode the gate opens before the starter sends zone 1, so zone 1
/// starts at or after the last look.
fn world_was_ready_track(track: &TrackLog, first_zone: &Log) -> bool {
    let mut gate = Gate::new(track.timing.ready_s, track.ticks_per_s);
    let opened = track.looks.iter().position(|l| gate.see(*l) == Waiting::Nothing);
    let (Some(last), Some(first)) = (track.looks.last(), first_zone.frames.first()) else {
        return false;
    };
    opened == Some(track.looks.len() - 1) && last.at <= first.read
}

fn seconds(log: &Log, from: i64, to: i64) -> f64 {
    (to - from) as f64 / log.ticks_per_s
}

fn start_of(log: &Log, phase: Phase) -> i64 {
    log.start_of(phase).unwrap_or(i64::MIN / 2)
}

fn wide(v: [f32; 3]) -> [f64; 3] {
    v.map(f64::from)
}

/// Position, pitch and yaw error of a read against a pose.
fn errors(f: &Frame, p: &Pose) -> [f64; 3] {
    [
        distance(wide(f.pos), p.pos),
        turn_between(f64::from(f.rot[0]), p.pitch),
        turn_between(f64::from(f.rot[2]), p.yaw),
    ]
}

/// The frames where our camera is active (from `Settle` to the release).
fn flown(log: &Log) -> &[Frame] {
    let start = if log.phases.first().is_some_and(|p| p.0 == Phase::Teleport) {
        log.frames.iter().position(|f| f.write.is_some()).unwrap_or(log.frames.len())
    } else {
        0
    };
    let end = log.release.unwrap_or(i64::MIN);
    let n = log.frames.iter().take_while(|f| f.read < end).count();
    if start >= n { &[] } else { &log.frames[start..n] }
}

/// The lag k: engine frames from a move until the read shows it, the
/// same in all tries.
fn measure_lag(v: &mut Verdict, log: &Log) -> Option<u32> {
    let frames = flown(log);
    let mut lags = Vec::new();
    for n in 0..TRIES {
        let on = |f: &Frame| {
            f.write
                .is_some_and(|w| w.phase == Phase::Tries && try_number(w.t, log.timing.try_s) == n)
        };
        let lag = frames.iter().position(on).and_then(|m| {
            let to = wide(frames[m].write?.pos);
            // Only while this move is on: a later one goes to the same place.
            let mut while_on = frames[m + 1..].iter().take_while(|f| on(f));
            let seen = while_on.find(|f| distance(wide(f.pos), to) <= MAX_POS_M)?;
            Some(seen.engine_frame.wrapping_sub(frames[m].engine_frame))
        });
        lags.push(lag);
    }
    let same = lags.iter().all(|l| l.is_some() && *l == lags[0]);
    v.check(same, || format!("the lag is not the same in all tries: {lags:?}"));
    v.notes.push(format!("frames until each {TRY_M} m move was seen: {lags:?}"));
    let k = lags[0].filter(|_| same)?;
    let allowed = (1..=MAX_LAG).contains(&k);
    v.check(allowed, || format!("the lag is {k} frames, at most {MAX_LAG} are allowed"));
    allowed.then_some(k)
}

/// The game never took the camera. A read that is near one of our recent
/// places is late or stuck, not taken; `follow` fails it for its position.
fn not_taken(v: &mut Verdict, log: &Log) {
    let frames = flown(log);
    let taken = |i: usize| {
        // A new camera is not on the screen at once.
        let held = frames[i].write.is_some_and(|w| w.phase != Phase::Settle);
        let recent = frames[i.saturating_sub(RECENT_PUTS)..=i].iter().filter_map(|f| f.write);
        let mut off = recent.map(|w| distance(wide(frames[i].pos), wide(w.pos)));
        held && off.all(|m| m > TAKEN_M)
    };
    let first = (0..frames.len()).find(|&i| taken(i)).map(|i| &frames[i]);
    v.check(first.is_none(), || {
        let at = first.map_or(0.0, |f| seconds(log, frames[0].read, f.read));
        let frame = first.map_or(0, |f| f.engine_frame);
        format!("the game took the camera back (engine frame {frame}, {at:.2} s)")
    });
}

/// The stutter rule: the read of frame N against the pose stamped on the
/// write of frame N - k. No frame is dropped, and no best match is looked for.
fn follow(v: &mut Verdict, log: &Log, plan: &Plan, k: u32) {
    let frames = flown(log);
    let Some(first) = frames.first() else {
        v.failed.push("no frame before the giving back".into());
        return;
    };

    let mut frame_err = [Worst::default(); 3];
    let mut clock_err = [Worst::default(); 3];
    let mut roll = Worst::default();
    let (mut stamp, mut age) = (Worst::default(), Worst::default());
    let (mut judged, mut bad_puts, mut unmatched, mut holes) = (0, 0, 0, 0);
    // The first `ready` frames are at least k engine frames old.
    let mut ready = 0;
    for (i, f) in frames.iter().enumerate() {
        let (frame, at_s) = (f.engine_frame, seconds(log, first.read, f.read));
        let older_by = |j: usize| frame.wrapping_sub(frames[j].engine_frame);
        while ready < i && older_by(ready) >= k {
            ready += 1;
        }
        holes += usize::from(i > 0 && older_by(i - 1) != 1);
        let Some(own) = f.write else {
            bad_puts += 1;
            continue;
        };
        bad_puts += usize::from(!put_as_planned(plan, &own));
        if own.phase == Phase::Route {
            // The stamped time against the real clock when it was written.
            let real = seconds(log, start_of(log, own.phase), own.done);
            stamp.see((real - own.t).abs(), frame, at_s);
        }

        // The write that this frame should show: frame N - k, or the last one
        // before it if our code did not run in that very frame.
        let shown = ready.checked_sub(1).map(|j| (j, frames[j].write));
        let Some((j, Some(w))) = shown else {
            // Only the first frames of a new camera have none.
            unmatched += usize::from(own.phase != Phase::Settle);
            continue;
        };
        let e = plan.pose(w.phase, w.t).map_or([f64::INFINITY; 3], |p| errors(f, &p));
        judged += 1;
        for (worst, e) in frame_err.iter_mut().zip(e) {
            worst.see(e, frame, at_s);
        }
        roll.see(turn_between(f64::from(f.rot[1]), 0.0), frame, at_s);
        // Reported beside it: the same read against the plan at this moment.
        let now = log.phases.iter().rev().find(|p| p.1 <= f.read);
        let now = now.and_then(|&(phase, from)| plan.pose(phase, seconds(log, from, f.read)));
        for (worst, e) in clock_err.iter_mut().zip(now.map_or([f64::NAN; 3], |p| errors(f, &p))) {
            worst.see(e, frame, at_s);
        }
        if w.phase == Phase::Route {
            // The shown pose is not older than the last k + 1 engine frames
            // were long. If the engine drew some without us, their length is
            // taken from the time between: a camera that stood still while
            // the engine went on is not excused.
            let long = (0..j + 1).rev().find(|&b| older_by(b) > k).map_or(0.0, |b| {
                let (older, newer) = (older_by(b), older_by(b + 1));
                let part = f64::from(older - (k + 1)) / f64::from(older - newer);
                let between = seconds(log, frames[b].read, frames[b + 1].read);
                seconds(log, frames[b].read, f.read) - part * between
            });
            let old = seconds(log, start_of(log, w.phase), f.read) - w.t;
            age.see((old - long).max(-old), frame, at_s);
        }
    }

    if judged > 0 {
        (v.position_m, v.heading_deg) = (Some(frame_err[0].value), Some(frame_err[2].value));
    }
    not_taken(v, log);
    v.check(judged > 0, || "no frame could be judged".into());
    v.check(unmatched == 0, || format!("{unmatched} frames can't be matched with a put"));
    v.check(bad_puts == 0, || {
        format!("{bad_puts} frames have no put, or not the pose of their stamped time")
    });
    for (i, name) in ["position", "pitch", "yaw"].into_iter().enumerate() {
        let (limit, unit) = if i == 0 { (MAX_POS_M, "m") } else { (MAX_ANGLE_DEG, "degrees") };
        let (worst, clock) = (frame_err[i], clock_err[i].text(unit));
        v.check(worst.value <= limit, || {
            format!("{name} error of {} is over {limit} {unit}", worst.text(unit))
        });
        let worst = worst.text(unit);
        v.notes.push(format!("{name}: worst frame error {worst}, worst clock error {clock}"));
    }
    v.check(stamp.value <= MAX_CLOCK_S, || {
        format!("the stamped time is off the real clock by {}", stamp.text("s"))
    });
    v.check(age.value <= MAX_CLOCK_S, || {
        format!("a shown pose is older than the last {} frames by {}", k + 1, age.text("s"))
    });
    v.notes.push(format!("stamped time against the real clock: worst {}", stamp.text("s")));
    v.notes.push(format!("roll (no limit): worst {}", roll.text("degrees")));
    v.notes.push(format!(
        "{judged} frames judged with k = {k}; {holes} times an engine frame passed without us"
    ));
}

fn put_as_planned(plan: &Plan, w: &Write) -> bool {
    plan.pose(w.phase, w.t).is_some_and(|p| {
        let angles = [p.pitch, 0.0, p.yaw];
        distance(wide(w.pos), p.pos) <= 0.002
            && (0..3).all(|i| turn_between(f64::from(w.rot[i]), angles[i]) <= 0.001)
    })
}

/// The route's own limits: samples and gaps.
fn samples(v: &mut Verdict, log: &Log, route_s: f64) {
    let start = start_of(log, Phase::Route);
    let mut seen = vec![false; route_s.ceil() as usize];
    let (mut gap, mut long, mut count) = (Worst::default(), 0, 0);
    let (mut last, mut frame) = (0.0, 0);
    for f in flown(log) {
        let t = seconds(log, start, f.read);
        if !(0.0..route_s).contains(&t) {
            continue;
        }
        frame = f.engine_frame;
        seen[t as usize] = true;
        gap.see(t - last, frame, t);
        long += usize::from(t - last > LONG_FRAME_S);
        count += 1;
        last = t;
    }
    gap.see(route_s - last, frame, route_s);
    let samples = seen.iter().filter(|s| **s).count();
    v.samples = Some(samples);
    let least = (seen.len() as f64 * MIN_SAMPLES).ceil() as usize;
    v.check(samples >= least, || {
        format!("only {samples} of {} one-second samples, {least} are needed", seen.len())
    });
    v.check(gap.value < MAX_GAP_S, || {
        format!("a gap of {} between two frames, under {MAX_GAP_S} s is allowed", gap.text("s"))
    });
    v.notes.push(format!(
        "route: {count} frames, {samples} of {} samples, longest frame {}, {long} over {} ms",
        seen.len(),
        gap.text("s"),
        LONG_FRAME_S * 1000.0
    ));
}

/// Clock and weather were held during the whole route (including any scheduled
/// clock changes).
fn sky(v: &mut Verdict, log: &Log, asked: &Asked) {
    let Some((_, meant)) = log.meant else {
        v.failed.push("the log does not say which weather was held".into());
        return;
    };
    let (from, to) = (start_of(log, Phase::Route), start_of(log, Phase::Done));
    let minutes = |hour: u32, minute: u32| hour * 60 + minute;
    let diff = |h1: u32, m1: u32, h2: u32, m2: u32| {
        let d = minutes(h1, m1).abs_diff(minutes(h2, m2));
        d.min((24 * 60u32).saturating_sub(d))
    };
    /// Grace window right after a scheduled clock change, in case a sky check
    /// happened on the very same frame before the title updated its clock word.
    const CHANGE_GRACE_S: f64 = 0.5;
    let off = |s: &crate::log::Sky| {
        let t = seconds(log, from, s.at);
        let (eh, em) = clock_at(asked.hour, asked.minute, &asked.clock_changes, t);
        let mut best = diff(s.hour, s.minute, eh, em);
        if asked.clock_changes.iter().any(|c| t >= c.t && t < c.t + CHANGE_GRACE_S) {
            let (ph, pm) = clock_at(
                asked.hour,
                asked.minute,
                &asked.clock_changes,
                (t - CHANGE_GRACE_S).max(0.0),
            );
            best = best.min(diff(s.hour, s.minute, ph, pm));
        }
        best
    };
    let held = || log.skies.iter().filter(|s| (from..=to).contains(&s.at));
    let count = held().count();
    v.check(count > 0, || "clock and weather were never checked during the route".into());
    let worst = held().max_by_key(|s| off(s));
    if let Some(s) = worst {
        let minutes = off(s);
        v.check(minutes <= MAX_CLOCK_OFF_MIN, || {
            format!("the time of day was not held: {:02}:{:02} during the route", s.hour, s.minute)
        });
        v.notes.push(format!(
            "time of day: {count} checks during the route, at most {minutes} game minutes off"
        ));
    }
    // Every scheduled clock change that lasts long enough must be seen held.
    let route_s = asked.plan.path.seconds();
    for (i, c) in asked.clock_changes.iter().enumerate() {
        let next_t = asked.clock_changes.get(i + 1).map_or(route_s, |n| n.t);
        if next_t - (c.t + CHANGE_GRACE_S) >= 1.0 {
            let seen = held().any(|s| {
                let t = seconds(log, from, s.at);
                t >= c.t + CHANGE_GRACE_S
                    && t < next_t
                    && diff(s.hour, s.minute, c.hour, c.minute) <= MAX_CLOCK_OFF_MIN
            });
            v.check(seen, || {
                format!(
                    "clock change to {} at {:.1} s was never seen held during the route",
                    c.time_of_day, c.t
                )
            });
        }
    }
    let other = held().find(|s| (s.from, s.to) != (meant, meant));
    v.check(other.is_none(), || {
        let (from, to) = other.map_or((0, 0), |s| (s.from, s.to));
        format!(
            "the weather was not held: from {} to {} during the route instead of {}",
            weather_text(from),
            weather_text(to),
            weather_text(meant)
        )
    });
    sky_before_and_after(v, log);
    // The width has no limit: nothing has shown yet how the title rounds it.
    let wide = flown(log).iter().filter(|f| (from..=to).contains(&f.read)).map(|f| f.fov);
    let (low, high) = wide.fold((f32::INFINITY, 0f32), |(l, h), f| (l.min(f), h.max(f)));
    v.notes.push(format!(
        "field of view (no limit): {low} to {high} degrees seen, {} put, {} asked for",
        log.fov.map_or("none".into(), |f| f.to_string()),
        asked.fov.map_or("the game's own".into(), |f| f.to_string())
    ));
}

/// What was there before our clock and weather, and what came after them.
fn sky_before_and_after(v: &mut Verdict, log: &Log) {
    let say = |s: &crate::log::Sky| {
        let (from, to) = (weather_text(s.from), weather_text(s.to));
        format!("{:02}:{:02}, weather from {from} to {to}", s.hour, s.minute)
    };
    if let (Some(first), Some(last)) = (log.skies.first(), log.skies.last()) {
        v.notes.push(format!("sky before the flight: {}", say(first)));
        v.notes.push(format!("sky after the giving back: {}", say(last)));
    }
}

/// After the release the game's own camera is back within 2 s, and stays.
fn given_back(v: &mut Verdict, log: &Log) {
    let Some(at) = log.release else {
        v.failed.push("the camera was never given back".into());
        return;
    };
    let Some(last) = flown(log).iter().rev().find_map(|f| f.write) else {
        v.failed.push("no put before the release".into());
        return;
    };
    let after = || log.frames.iter().filter(|f| f.read >= at);
    let watched = after().next_back().map_or(0.0, |f| seconds(log, at, f.read));
    v.check(watched >= log.timing.watch_s * MIN_WATCHED, || {
        format!("the return was watched for only {watched:.2} s")
    });
    // A read that is not a number is no camera either. The game's own camera
    // may stand where the route ends, but it hardly looks the same way too.
    let ours = |f: &Frame| {
        let off = distance(wide(f.pos), wide(last.pos));
        let turned = |i: usize| turn_between(f64::from(f.rot[i]), f64::from(last.rot[i]));
        !off.is_finite() || (off < BACK_M && turned(0).max(turned(2)) <= MAX_ANGLE_DEG)
    };
    let last_ours = after().rfind(|f| ours(f)).map_or(at, |f| f.read);
    let back = after().find(|f| f.read > last_ours).map(|f| seconds(log, at, f.read));
    match back {
        Some(t) if t <= MAX_RETURN_S => {
            v.notes.push(format!("the game's camera was back after {t:.2} s"));
        }
        _ => v.failed.push(format!("the game's camera was not back within {MAX_RETURN_S} s")),
    }
}

#[cfg(test)]
mod tests;
