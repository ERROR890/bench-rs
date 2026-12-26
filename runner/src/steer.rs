// SPDX-License-Identifier: GPL-3.0-only
//! The camera that a person flies by hand: which keys are held, how they move
//! the camera, and which of our puts a frame shows.
//!
//! The runner's window only sends the held keys. The DLL turns them into a
//! movement here, once per engine frame and with the length of that very
//! frame. Places sent from outside would come at the runner's own pace, and
//! at 30 frames per second the difference between the two is a visible
//! stutter.

use std::collections::VecDeque;

use crate::flight::{Phase, Put};
use crate::judge::{MAX_ANGLE_DEG, MAX_LAG, MAX_POS_M};
use crate::route::{Pose, distance, turn_between, wrap_deg};
use crate::shared::Shown;

/// The held keys, one bit each.
pub mod key {
    pub const FORWARD: u32 = 1;
    pub const LEFT: u32 = 2;
    pub const BACK: u32 = 4;
    pub const RIGHT: u32 = 8;
    pub const UP: u32 = 16;
    pub const DOWN: u32 = 32;
    pub const TURN_LEFT: u32 = 64;
    pub const TURN_RIGHT: u32 = 128;
    pub const LOOK_UP: u32 = 256;
    pub const LOOK_DOWN: u32 = 512;
    pub const FASTER: u32 = 1024;
    pub const SLOWER: u32 = 2048;
}

/// Metres per second: slow, normal and fast. The fast one is the limit for
/// the streaming of the world: 72 km/h, a speed at which the title has to
/// keep up with a car.
pub const SPEED_M_S: [f64; 3] = [1.5, 6.0, 20.0];
/// Degrees per second, to the side and up or down.
pub const TURN_DEG_S: [f64; 3] = [12.0, 40.0, 80.0];
/// The camera looks at most this far up or down.
pub const MAX_PITCH_DEG: f64 = 85.0;
/// Each of the two steps between the keys and the speed takes this long.
/// After four times as long the speed is nearly the wanted one.
const SMOOTH_S: f64 = 0.15;
/// A longer frame moves the camera only as far as one of this length.
const MAX_STEP_S: f64 = 0.1;
/// Each frame is worked out in steps of at most this length, so that the
/// way does not depend on the frame rate.
const PART_S: f64 = 0.005;
/// Metres or degrees per second that count as standing.
const STILL: f64 = 1e-3;

/// Keys that were sent longer ago than this no longer count: the runner
/// hangs, and the camera stands still.
pub const KEYS_LAST_MS: u64 = 500;

/// The held keys with the moment (`GetTickCount64`) they were sent at, in one
/// number.
pub fn pack(keys: u32, tick_ms: u64) -> u64 {
    tick_ms << 16 | u64::from(keys & 0xffff)
}

/// The keys that still count at `tick_ms`.
pub fn unpack(sent: u64, tick_ms: u64) -> u32 {
    let age = tick_ms.saturating_sub(sent >> 16);
    if age <= KEYS_LAST_MS { (sent & 0xffff) as u32 } else { 0 }
}

/// The camera's place and its speed: x, y, z, yaw and pitch.
#[derive(Clone, Debug, PartialEq)]
pub struct Rider {
    pub pose: Pose,
    speed: [f64; 5],
    /// Between the keys and the speed, so that also the acceleration starts
    /// and ends gently.
    wish: [f64; 5],
}

impl Rider {
    pub fn new(pose: Pose) -> Rider {
        let pitch = pose.pitch.clamp(-MAX_PITCH_DEG, MAX_PITCH_DEG);
        Rider { pose: Pose { pitch, ..pose }, speed: [0.0; 5], wish: [0.0; 5] }
    }

    /// The speed that the keys ask for. W A S D stay level, whatever the
    /// camera looks at. All directions together are never faster than one.
    fn asked(&self, keys: u32) -> [f64; 5] {
        let axis = |plus: u32, minus: u32| {
            f64::from(i8::from(keys & plus != 0) - i8::from(keys & minus != 0))
        };
        let gear = (1.0 + axis(key::FASTER, key::SLOWER)) as usize;
        let (ahead, right, up) =
            (axis(key::FORWARD, key::BACK), axis(key::RIGHT, key::LEFT), axis(key::UP, key::DOWN));
        let speed = SPEED_M_S[gear] / (ahead * ahead + right * right + up * up).sqrt().max(1.0);
        let (sin, cos) = self.pose.yaw.to_radians().sin_cos();
        [
            (right * cos - ahead * sin) * speed,
            (right * sin + ahead * cos) * speed,
            up * speed,
            axis(key::TURN_LEFT, key::TURN_RIGHT) * TURN_DEG_S[gear],
            axis(key::LOOK_UP, key::LOOK_DOWN) * TURN_DEG_S[gear],
        ]
    }

    /// Moves on by `seconds` with these keys held.
    pub fn step(&mut self, keys: u32, seconds: f64) {
        let seconds = seconds.clamp(0.0, MAX_STEP_S);
        let parts = (seconds / PART_S).ceil();
        let part = seconds / parts.max(1.0);
        let share = 1.0 - (-part / SMOOTH_S).exp();
        for _ in 0..parts as u32 {
            let asked = self.asked(keys);
            let mut way = [0.0; 5];
            for (i, way) in way.iter_mut().enumerate() {
                let before = self.speed[i];
                self.wish[i] += (asked[i] - self.wish[i]) * share;
                self.speed[i] += (self.wish[i] - self.speed[i]) * share;
                if asked[i] == 0.0 && self.wish[i].abs().max(self.speed[i].abs()) < STILL {
                    (self.wish[i], self.speed[i]) = (0.0, 0.0);
                }
                *way = (before + self.speed[i]) / 2.0 * part;
            }
            let p = &mut self.pose;
            p.pos = [p.pos[0] + way[0], p.pos[1] + way[1], p.pos[2] + way[2]];
            p.yaw = wrap_deg(p.yaw + way[3]);
            let pitch = p.pitch + way[4];
            p.pitch = pitch.clamp(-MAX_PITCH_DEG, MAX_PITCH_DEG);
            if p.pitch != pitch {
                (self.wish[4], self.speed[4]) = (0.0, 0.0);
            }
        }
    }
}

/// One put that a later frame may show.
struct Past {
    at: i64,
    pos: [f32; 3],
    /// Pitch, roll, yaw in degrees.
    rot: [f32; 3],
}

/// Walks through the two phases of a recording: the new camera stands for a
/// moment, then the keys move it. One call of [`Free::frame`] per engine
/// frame.
pub struct Free {
    ticks_per_s: f64,
    settle_s: f64,
    rider: Rider,
    phase: Option<(Phase, i64)>,
    last: i64,
    puts: VecDeque<Past>,
}

impl Free {
    pub fn new(ticks_per_s: i64, settle_s: f64) -> Free {
        let nowhere = Pose { pos: [0.0; 3], pitch: 0.0, yaw: 0.0 };
        Free {
            ticks_per_s: ticks_per_s as f64,
            settle_s,
            rider: Rider::new(nowhere),
            phase: None,
            last: 0,
            puts: VecDeque::with_capacity(MAX_LAG as usize + 1),
        }
    }

    /// The camera starts where the game's own one is.
    pub fn start_at(&mut self, pos: [f32; 3], rot: [f32; 3]) {
        let [pitch, _, yaw] = rot.map(f64::from);
        self.rider = Rider::new(Pose { pos: pos.map(f64::from), pitch, yaw });
    }

    /// The phase that starts now, if one does, and what to put now.
    pub fn frame(&mut self, now: i64, keys: u32) -> (Option<Phase>, Put) {
        let seconds = |from: i64| (now - from) as f64 / self.ticks_per_s;
        let (phase, from, started) = match self.phase {
            None => (Phase::Settle, now, true),
            Some((Phase::Settle, from)) if seconds(from) >= self.settle_s => {
                (Phase::Free, now, true)
            }
            Some((phase, from)) => (phase, from, false),
        };
        if phase == Phase::Free && !started {
            self.rider.step(keys, seconds(self.last));
        }
        let cut = self.phase.is_none();
        self.phase = Some((phase, from));
        let t = seconds(from);
        self.last = now;
        (started.then_some(phase), Put { phase, t, pose: self.rider.pose, cut })
    }

    /// Remembers what was put at `at`.
    pub fn was_put(&mut self, at: i64, pos: [f32; 3], rot: [f32; 3]) {
        if self.puts.len() == MAX_LAG as usize {
            self.puts.pop_back();
        }
        self.puts.push_front(Past { at, pos, rot });
    }

    /// What the frame read at `read` shows, once the keys count. It gets the
    /// time of the put that it shows: between that put and the one before
    /// lies the time that the camera moved for. If it shows none of our last
    /// puts, the game has taken the camera.
    pub fn shown(&self, read: i64, pos: [f32; 3], rot: [f32; 3]) -> Option<Shown> {
        if self.phase?.0 != Phase::Free {
            return None;
        }
        let off = |p: &Past| {
            let turned = |i: usize| turn_between(f64::from(rot[i]), f64::from(p.rot[i]));
            let away = distance(pos.map(f64::from), p.pos.map(f64::from));
            (away / MAX_POS_M).max(turned(0).max(turned(2)) / MAX_ANGLE_DEG)
        };
        // The newest of the nearest ones.
        let mut best: Option<(f64, i64)> = None;
        for (off, at) in self.puts.iter().map(|p| (off(p), p.at)) {
            if off <= 1.0 && best.is_none_or(|b| off < b.0) {
                best = Some((off, at));
            }
        }
        let at = best.map_or(read, |b| b.1);
        Some(Shown { at, pos, pitch: rot[0], yaw: rot[2], ours: best.is_some() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Pose = Pose { pos: [100.0, 200.0, 10.0], pitch: 0.0, yaw: 0.0 };

    /// The rider after so many seconds with these keys.
    fn ride(r: &mut Rider, keys: u32, seconds: f64, fps: f64) {
        for _ in 0..(seconds * fps).round() as u32 {
            r.step(keys, 1.0 / fps);
        }
    }

    fn after(yaw: f64, keys: u32, seconds: f64) -> [f64; 3] {
        let mut r = Rider::new(Pose { yaw, ..START });
        ride(&mut r, keys, seconds, 60.0);
        [0, 1, 2].map(|i| r.pose.pos[i] - START.pos[i])
    }

    #[test]
    fn each_key_moves_its_own_way() {
        // Yaw 0 looks along +Y, a left turn is positive.
        let far = |v: f64| v > 3.0;
        for (yaw, keys, axis, sign) in [
            (0.0, key::FORWARD, 1, 1.0),
            (0.0, key::BACK, 1, -1.0),
            (0.0, key::RIGHT, 0, 1.0),
            (0.0, key::LEFT, 0, -1.0),
            (0.0, key::UP, 2, 1.0),
            (0.0, key::DOWN, 2, -1.0),
            (90.0, key::FORWARD, 0, -1.0),
            (90.0, key::RIGHT, 1, 1.0),
        ] {
            let way = after(yaw, keys, 1.0);
            assert!(far(way[axis] * sign), "{yaw} {keys}: {way:?}");
            let others = (0..3).filter(|i| *i != axis).all(|i| way[i].abs() < 1e-6);
            assert!(others, "{yaw} {keys}: {way:?}");
        }
        let mut r = Rider::new(START);
        ride(&mut r, key::TURN_LEFT | key::LOOK_UP, 1.0, 60.0);
        assert!(r.pose.yaw > 20.0 && r.pose.pitch > 20.0 && r.pose.pos == START.pos);
        ride(&mut r, key::TURN_RIGHT | key::LOOK_DOWN, 2.0, 60.0);
        assert!(r.pose.yaw < -20.0 && r.pose.pitch < -20.0);
        // It is level flight, whatever the camera looks at.
        ride(&mut r, key::FORWARD, 1.0, 60.0);
        assert_eq!(r.pose.pos[2], START.pos[2]);
        // Opposite keys cancel each other.
        assert_eq!(after(0.0, key::FORWARD | key::BACK, 1.0), [0.0; 3]);
    }

    /// Our own flown route glides forward for its first 20 s.
    #[test]
    fn forward_is_where_the_title_looks() {
        let route = include_str!("../routes/station-pan.json");
        let path = crate::route::Route::parse(route).unwrap().path;
        let (a, b) = (path.pose(0.0), path.pose(15.0));
        let way = after(a.yaw, key::FORWARD, 1.0);
        let angle = |x: f64, y: f64| y.atan2(x).to_degrees();
        let glide = angle(b.pos[0] - a.pos[0], b.pos[1] - a.pos[1]);
        assert!(turn_between(angle(way[0], way[1]), glide) < 3.0);
    }

    #[test]
    fn no_way_is_faster_than_the_limit() {
        let all = key::FORWARD | key::RIGHT | key::UP;
        for (gear, keys) in [(0, key::SLOWER), (1, 0), (2, key::FASTER)] {
            for keys in [key::FORWARD | keys, all | keys] {
                let mut r = Rider::new(START);
                let mut fastest = 0f64;
                for _ in 0..300 {
                    let from = r.pose.pos;
                    r.step(keys, 0.01);
                    fastest = fastest.max(distance(from, r.pose.pos) / 0.01);
                }
                let limit = SPEED_M_S[gear];
                assert!(fastest <= limit + 1e-6 && fastest > limit * 0.99, "{keys}: {fastest}");
            }
        }
        // Both together are the normal speed.
        let both = after(0.0, key::FORWARD | key::FASTER | key::SLOWER, 1.0);
        assert_eq!(both, after(0.0, key::FORWARD, 1.0));
    }

    #[test]
    fn starts_and_stops_are_smooth_and_end_in_a_stand() {
        let mut r = Rider::new(START);
        let (mut speeds, mut from) = (vec![0.0], START.pos[1]);
        for i in 0..240 {
            r.step(if i < 120 { key::FORWARD | key::FASTER } else { 0 }, 1.0 / 60.0);
            speeds.push((r.pose.pos[1] - from) * 60.0);
            from = r.pose.pos[1];
        }
        // No jump of the speed, and none of the acceleration: from 0 to 20
        // m/s it takes a good half second.
        let gains: Vec<f64> = speeds.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gains.iter().all(|g| g.abs() < 1.0), "{gains:?}");
        assert!(gains.windows(2).all(|w| (w[1] - w[0]).abs() < 0.3), "{gains:?}");
        assert!(gains[..100].iter().all(|g| *g >= -1e-9), "it never swings");
        // It comes to a full stop, soon.
        assert!(speeds[180] < 0.5 && speeds.iter().all(|s| *s >= 0.0));
        let still = r.clone();
        ride(&mut r, 0, 5.0, 60.0);
        ride(&mut r, 0, 1.0, 60.0);
        let end = r.clone();
        ride(&mut r, 0, 1.0, 60.0);
        assert!(r == end && distance(still.pose.pos, end.pose.pos) < 0.01);
    }

    #[test]
    fn the_way_does_not_depend_on_the_frame_rate() {
        let fly = |fps: f64| {
            let mut r = Rider::new(START);
            ride(&mut r, key::FORWARD | key::TURN_LEFT, 2.0, fps);
            ride(&mut r, key::RIGHT | key::LOOK_DOWN | key::FASTER, 1.0, fps);
            ride(&mut r, 0, 2.0, fps);
            r.pose
        };
        let (slow, fast) = (fly(30.0), fly(144.0));
        assert!(distance(slow.pos, fast.pos) < 0.1, "{slow:?} {fast:?}");
        assert!(turn_between(slow.yaw, fast.yaw) < 0.5);
        // A frame of a second is no jump of 20 m.
        let mut r = Rider::new(START);
        ride(&mut r, key::FORWARD | key::FASTER, 2.0, 60.0);
        let from = r.pose.pos;
        r.step(key::FORWARD | key::FASTER, 1.0);
        assert!(distance(from, r.pose.pos) <= 2.0 + 1e-6);
    }

    #[test]
    fn the_camera_never_turns_over() {
        let mut r = Rider::new(Pose { pitch: 89.0, ..START });
        assert_eq!(r.pose.pitch, MAX_PITCH_DEG);
        ride(&mut r, key::LOOK_DOWN | key::FASTER, 5.0, 60.0);
        assert_eq!(r.pose.pitch, -MAX_PITCH_DEG);
        // It leaves the end at once, not after the keys were undone.
        ride(&mut r, key::LOOK_UP, 0.5, 60.0);
        assert!(r.pose.pitch > -MAX_PITCH_DEG + 5.0);
    }

    #[test]
    fn keys_of_a_runner_that_hangs_no_longer_count() {
        let sent = pack(key::FORWARD | key::SLOWER, 1_000_000);
        assert_eq!(unpack(sent, 1_000_000), key::FORWARD | key::SLOWER);
        assert_eq!(unpack(sent, 1_000_500), key::FORWARD | key::SLOWER);
        assert_eq!(unpack(sent, 1_000_501), 0);
        // Nothing was sent yet.
        assert_eq!(unpack(0, 1_000_000), 0);
    }

    #[test]
    fn a_frame_gets_the_time_of_the_put_that_it_shows() {
        // 60 frames per second, ticks in ms, a lag of two frames.
        for lag in [1, 2, 3] {
            let mut free = Free::new(1000, 0.1);
            free.start_at([1.0, 2.0, 3.0], [-10.0, 0.0, 90.0]);
            let mut puts = vec![];
            let mut seen = 0;
            for frame in 0..120i64 {
                let now = frame * 16;
                if frame >= lag {
                    let (at, pos, rot): (i64, _, _) = puts[(frame - lag) as usize];
                    if let Some(s) = free.shown(now, pos, rot) {
                        assert!(s.ours);
                        // While the camera stands, the puts look the same.
                        assert!(s.at == at || frame < 30, "{frame} {lag}: {s:?}");
                        seen += 1;
                    }
                }
                let (phase, put) = free.frame(now, key::FORWARD | key::TURN_LEFT);
                assert_eq!((phase == Some(Phase::Settle), put.cut), (frame == 0, frame == 0));
                assert_eq!(phase == Some(Phase::Free), frame == 7);
                let pos = put.pose.pos.map(|v| v as f32);
                let rot = [put.pose.pitch, 0.0, put.pose.yaw].map(|v| v as f32);
                free.was_put(now, pos, rot);
                puts.push((now, pos, rot));
            }
            assert!(seen > 100);
            // The game's own camera is none of ours.
            let s = free.shown(9999, [5.0, 2.0, 3.0], [0.0; 3]).unwrap();
            assert_eq!((s.ours, s.at), (false, 9999));
            let s = free.shown(9999, [f32::NAN; 3], [0.0; 3]).unwrap();
            assert!(!s.ours);
        }
    }
}
