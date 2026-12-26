// SPDX-License-Identifier: GPL-3.0-only
//! What the camera does from its first frame to its last: the phases, and the
//! pose at a time in each of them. The DLL flies this, and the judge compares
//! the log with it.

use crate::route::{Path, Pose};

/// The lag is measured with this many moves, up and down one after the other.
pub const TRIES: usize = 5;
pub const TRY_M: f64 = 1.0;
/// A frame longer than this starts the wait for steady frames again.
pub const STEADY_MAX_FRAME_S: f64 = 0.25;

/// How long everything takes that the route file does not say.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timing {
    /// The normal game camera must have been there for so long before anything
    /// starts (see [`crate::ready`]).
    pub ready_s: f64,
    /// The new camera only stands.
    pub settle_s: f64,
    /// Steady frames at the start of the route while the world loads there.
    pub steady_s: f64,
    /// Each move of the lag measurement.
    pub try_s: f64,
    /// Back at the start before the route.
    pub rest_s: f64,
    /// The game's own camera is watched for so long after ours is gone.
    pub watch_s: f64,
}

pub const TIMING: Timing = Timing {
    ready_s: crate::ready::READY_S,
    settle_s: 1.0,
    steady_s: 10.0,
    try_s: 0.5,
    rest_s: 2.0,
    watch_s: 3.0,
};

impl Timing {
    pub fn is_sound(&self) -> bool {
        let all =
            [self.ready_s, self.settle_s, self.steady_s, self.try_s, self.rest_s, self.watch_s];
        all.iter().all(|s| *s > 0.0 && *s < 1000.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Phase {
    /// The camera is new. The limits hold from the first frame that shows it.
    Settle = 0,
    /// It stands at the start of the route until the frames are steady.
    Load = 1,
    /// The moves that show how many frames later a put is seen.
    Tries = 2,
    /// It stands at the start again.
    Rest = 3,
    Route = 4,
    /// The last pose is held until the starter calls `stop`.
    Done = 5,
    /// The camera was given back.
    Return = 6,
    /// A person flies the camera (see [`crate::steer`]). A flight never comes
    /// here; a recording has only `Settle`, this and `Return`.
    Free = 7,
    /// The player is teleported to the zone's place before the camera is made.
    Teleport = 8,
}

impl Phase {
    /// Every phase, by its number.
    const ALL: [Phase; 9] = [
        Phase::Settle,
        Phase::Load,
        Phase::Tries,
        Phase::Rest,
        Phase::Route,
        Phase::Done,
        Phase::Return,
        Phase::Free,
        Phase::Teleport,
    ];

    /// The phases of a flight, in their order.
    pub const FLIGHT: &[Phase] = Phase::ALL.split_at(7).0;

    /// The phases of a zone that teleports the player first.
    pub const TELEPORT_FLIGHT: &[Phase] = &[
        Phase::Teleport,
        Phase::Settle,
        Phase::Load,
        Phase::Tries,
        Phase::Rest,
        Phase::Route,
        Phase::Done,
        Phase::Return,
    ];

    pub fn from_u32(v: u32) -> Option<Phase> {
        Phase::ALL.get(v as usize).copied()
    }
}

/// Which of the moves is on `t` seconds into them. The first, third and fifth
/// go up, the second and fourth down.
pub fn try_number(t: f64, try_s: f64) -> usize {
    ((t.max(0.0) / try_s) as usize).min(TRIES - 1)
}

/// The poses of a flight.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub path: Path,
    pub timing: Timing,
    /// Minimum time to wait at the first key during `Load` (at least
    /// `timing.steady_s`).
    pub load_min_s: f64,
}

impl Plan {
    pub fn new(path: Path, timing: Timing) -> Plan {
        Plan { path, timing, load_min_s: 0.0 }
    }

    pub fn with_settle(path: Path, timing: Timing, settle_s: Option<f64>) -> Plan {
        Plan { path, timing, load_min_s: settle_s.unwrap_or(0.0) }
    }

    /// How long a phase lasts at least; none if it ends when it is told to.
    pub fn least_s(&self, phase: Phase) -> Option<f64> {
        match phase {
            Phase::Settle => Some(self.timing.settle_s),
            Phase::Load => Some(self.timing.steady_s.max(self.load_min_s)),
            Phase::Tries => Some(self.timing.try_s * TRIES as f64),
            Phase::Rest => Some(self.timing.rest_s),
            Phase::Route => Some(self.path.seconds()),
            Phase::Done | Phase::Return | Phase::Free | Phase::Teleport => None,
        }
    }

    /// The pose `t` seconds after the start of `phase`; none once the camera
    /// was given back.
    pub fn pose(&self, phase: Phase, t: f64) -> Option<Pose> {
        let mut pose = self.path.pose(0.0);
        match phase {
            Phase::Settle | Phase::Load | Phase::Rest => {}
            Phase::Tries => {
                if try_number(t, self.timing.try_s).is_multiple_of(2) {
                    pose.pos[2] += TRY_M;
                }
            }
            Phase::Route => pose = self.path.pose(t),
            Phase::Done => pose = self.path.pose(self.path.seconds()),
            Phase::Return | Phase::Free | Phase::Teleport => return None,
        }
        Some(pose)
    }
}

/// What to put in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Put {
    pub phase: Phase,
    /// Seconds since the start of the phase: the time stamped on the put.
    pub t: f64,
    pub pose: Pose,
    /// The camera jumps here (a new camera, or a move of the measurement).
    pub cut: bool,
}

/// Walks through the phases, one call per engine frame. The DLL flies it, and
/// the judge's tests make their logs with it.
pub struct Flight {
    pub plan: Plan,
    ticks_per_s: f64,
    phase: Option<(Phase, i64)>,
    last: i64,
    steady_from: i64,
    last_try: Option<usize>,
}

impl Flight {
    pub fn new(plan: Plan, ticks_per_s: i64) -> Flight {
        let ticks_per_s = ticks_per_s as f64;
        Flight { plan, ticks_per_s, phase: None, last: 0, steady_from: 0, last_try: None }
    }

    /// The phase that starts now, if one does, and what to put now.
    pub fn frame(&mut self, now: i64) -> (Option<Phase>, Put) {
        let ticks_per_s = self.ticks_per_s;
        let seconds = |from: i64| (now - from) as f64 / ticks_per_s;
        let (phase, from, started) = match self.phase {
            None => {
                self.steady_from = now;
                (Phase::Settle, now, true)
            }
            Some((phase, from)) => {
                if seconds(self.last) > STEADY_MAX_FRAME_S {
                    self.steady_from = now;
                }
                let over = self.plan.least_s(phase).is_some_and(|s| seconds(from) >= s);
                let steady = seconds(self.steady_from) >= self.plan.timing.steady_s;
                match Phase::from_u32(phase as u32 + 1) {
                    Some(next) if over && (steady || phase != Phase::Load) => (next, now, true),
                    _ => (phase, from, false),
                }
            }
        };
        self.phase = Some((phase, from));
        self.last = now;
        let t = seconds(from);
        // `Return` is never reached here: `Done` has no end of its own.
        let pose = self.plan.pose(phase, t).unwrap_or(self.plan.path.pose(0.0));
        let tried = (phase == Phase::Tries).then(|| try_number(t, self.plan.timing.try_s));
        let cut = (started && phase == Phase::Settle) || tried != self.last_try;
        self.last_try = tried;
        (started.then_some(phase), Put { phase, t, pose, cut })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::{Sample, distance};

    fn plan() -> Plan {
        let at = |t, x, yaw| Sample { t, x, y: 20.0, z: 5.0, yaw, pitch: 0.0 };
        Plan::new(Path::new(vec![at(0.0, 10.0, 0.0), at(4.0, 18.0, 40.0)]).unwrap(), TIMING)
    }

    /// Phases with their start in ms, and the times of the cuts.
    fn fly(mut frame_ms: impl FnMut(i64) -> i64) -> (Vec<(Phase, i64)>, Vec<i64>) {
        let mut flight = Flight::new(plan(), 1000);
        let (mut phases, mut cuts, mut now) = (vec![], vec![], 0);
        while now < 40_000 {
            let (started, put) = flight.frame(now);
            phases.extend(started.map(|p| (p, now)));
            assert_eq!(Some(put.pose), plan().pose(put.phase, put.t));
            if put.cut {
                cuts.push(now);
            }
            now += frame_ms(now);
        }
        (phases, cuts)
    }

    #[test]
    fn the_phases_come_in_order_and_only_jumps_are_cuts() {
        use Phase::{Done, Load, Rest, Route, Settle, Tries};
        let (phases, cuts) = fly(|_| 1);
        let wanted = [
            (Settle, 0),
            (Load, 1000),
            (Tries, 11_000),
            (Rest, 13_500),
            (Route, 15_500),
            (Done, 19_500),
        ];
        assert_eq!(phases, wanted);
        // The new camera, five moves, and back to the start.
        assert_eq!(cuts, [0, 11_000, 11_500, 12_000, 12_500, 13_000, 13_500]);
    }

    #[test]
    fn a_long_frame_starts_the_wait_for_steady_frames_again() {
        let (phases, _) = fly(|now| if now == 6000 { 300 } else { 1 });
        assert_eq!(phases[2], (Phase::Tries, 16_300));
        // One of exactly the limit does not.
        let (phases, _) = fly(|now| if now == 6000 { 250 } else { 1 });
        assert_eq!(phases[2], (Phase::Tries, 11_000));
    }

    #[test]
    fn every_move_is_1_m_and_the_route_begins_and_ends_where_it_stands() {
        let p = plan();
        let mut last = p.pose(Phase::Load, 5.0).unwrap().pos;
        for n in 0..TRIES {
            let now = p.pose(Phase::Tries, n as f64 * 0.5 + 0.2).unwrap().pos;
            assert_eq!(distance(last, now), 1.0);
            last = now;
        }
        assert_eq!(p.pose(Phase::Rest, 1.0), p.pose(Phase::Route, 0.0));
        assert_eq!(p.pose(Phase::Done, 9.0), p.pose(Phase::Route, 4.0));
        assert_eq!(p.pose(Phase::Return, 0.0), None);
        assert!(TIMING.is_sound() && !Timing::default().is_sound());
    }
}
