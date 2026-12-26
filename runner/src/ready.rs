// SPDX-License-Identifier: GPL-3.0-only
//! Is loading over, and is the normal game camera there to stay?
//!
//! While the title loads, its engine already runs steadily and a player
//! already exists. The picture shows a flight high above the city, then black,
//! and then the player. The title reports two places that tell these apart:
//! where the rendered camera is, and where the player is. During the flight
//! the camera is more than 125 m from the player. The normal camera stands
//! about 3 m from the player.
//!
//! The title puts the normal camera in place while the picture is still
//! black, more than 2 s before the picture comes back. So one look at the
//! normal camera is not enough. It has to stay for [`READY_S`] without a
//! break. The DLL asks this gate in each engine frame before it does anything
//! else, and the judge asks it again with the looks from the log.
//! SOURCES.md says where every number comes from.

use crate::route::{distance, turn_between};

/// The normal game camera is at most this far from the player.
pub const NEAR_M: f64 = 10.0;
/// A larger step between two looks is a cut to another camera.
pub const CUT_M: f64 = 3.0;
/// A larger turn between two looks is a cut to another camera.
pub const CUT_TURN_DEG: f64 = 45.0;
/// After a longer time without a look nobody knows what the camera did.
pub const BLIND_S: f64 = 0.5;
/// The normal game camera has to be there for this long without a break.
pub const READY_S: f64 = 20.0;

/// What the title reports in one engine frame while we only wait.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// The real clock.
    pub at: i64,
    pub engine_frame: u32,
    /// The rendered camera: place, then pitch, roll, yaw in degrees.
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub fov: f32,
    /// The player's place, if the title has a player.
    pub player: Option<[f32; 3]>,
}

impl Look {
    /// Metres from the camera to the player; infinite without a player.
    pub fn apart(&self) -> f64 {
        self.player.map_or(f64::INFINITY, |p| distance(self.pos.map(f64::from), p.map(f64::from)))
    }

    /// The numbers can be those of a camera.
    fn is_camera(&self) -> bool {
        let sound = |v: &f32| v.is_finite() && v.abs() < 1e5;
        self.pos.iter().chain(&self.rot).all(sound)
            && self.pos != [0.0; 3]
            && (1.0..=170.0).contains(&self.fov)
    }
}

/// What the gate is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Waiting {
    /// No script run with a player has ended yet.
    Look = 0,
    Player = 1,
    Camera = 2,
    /// The camera is not at the player: the title still loads.
    Near = 3,
    /// The normal game camera is there and has to stay.
    Stay = 4,
    /// Nothing: the world is ready. It stays like this.
    Nothing = 5,
}

impl Waiting {
    const ALL: [Waiting; 6] = [
        Waiting::Look,
        Waiting::Player,
        Waiting::Camera,
        Waiting::Near,
        Waiting::Stay,
        Waiting::Nothing,
    ];
}

/// Takes one look per engine frame and opens once.
#[derive(Clone, Debug)]
pub struct Gate {
    ready_s: f64,
    ticks_per_s: f64,
    /// Since when the normal game camera has been there without a break.
    since: Option<i64>,
    last: Option<Look>,
    waiting: Waiting,
    /// How many times the wait for [`READY_S`] has begun.
    begun: u32,
}

impl Gate {
    pub fn new(ready_s: f64, ticks_per_s: f64) -> Gate {
        Gate { ready_s, ticks_per_s, since: None, last: None, waiting: Waiting::Look, begun: 0 }
    }

    pub fn see(&mut self, look: Look) -> Waiting {
        if self.waiting == Waiting::Nothing {
            return self.waiting;
        }
        let last = self.last.replace(look);
        self.waiting = if look.player.is_none() {
            Waiting::Player
        } else if !look.is_camera() {
            Waiting::Camera
        } else if look.apart() > NEAR_M {
            Waiting::Near
        } else {
            Waiting::Stay
        };
        if self.waiting != Waiting::Stay || last.is_some_and(|l| self.broken(&l, &look)) {
            self.since = None;
        }
        if self.waiting == Waiting::Stay {
            let since = match self.since {
                Some(since) => since,
                None => {
                    self.begun += 1;
                    *self.since.insert(look.at)
                }
            };
            if self.seconds(since, look.at) >= self.ready_s {
                self.waiting = Waiting::Nothing;
            }
        }
        self.waiting
    }

    fn seconds(&self, from: i64, to: i64) -> f64 {
        (to - from) as f64 / self.ticks_per_s
    }

    /// The camera was cut between two looks, or nobody looked for too long.
    fn broken(&self, a: &Look, b: &Look) -> bool {
        let turned = |i: usize| turn_between(f64::from(a.rot[i]), f64::from(b.rot[i]));
        self.seconds(a.at, b.at) > BLIND_S
            || distance(a.pos.map(f64::from), b.pos.map(f64::from)) > CUT_M
            || turned(0) > CUT_TURN_DEG
            || turned(2) > CUT_TURN_DEG
    }

    pub fn state(&self) -> State {
        let apart = self.last.map_or(f64::INFINITY, |l| l.apart());
        // A cast ends at the largest number, which stands for "unknown".
        State { waiting: self.waiting, begun: self.begun as u16, apart_mm: (apart * 1000.0) as u32 }
    }
}

/// The gate's state in one word, so that the starter can read it at any time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub waiting: Waiting,
    pub begun: u16,
    apart_mm: u32,
}

impl State {
    pub fn pack(self) -> u64 {
        (self.waiting as u64) << 48 | u64::from(self.begun) << 32 | u64::from(self.apart_mm)
    }

    pub fn unpack(word: u64) -> State {
        State {
            waiting: *Waiting::ALL.get((word >> 48) as usize).unwrap_or(&Waiting::Look),
            begun: (word >> 32) as u16,
            apart_mm: word as u32,
        }
    }

    fn apart(self) -> String {
        match self.apart_mm {
            u32::MAX => "at an unknown distance from the player".into(),
            mm => format!("{:.1} m from the player", f64::from(mm) / 1000.0),
        }
    }

    /// For the report: what is so now.
    pub fn text(self, ready_s: f64) -> String {
        match self.waiting {
            Waiting::Look => "no script run of the title with a player has ended yet".into(),
            Waiting::Player => "the title reports no player".into(),
            Waiting::Camera => "the title reports no camera that makes sense".into(),
            Waiting::Near => format!(
                "the title's camera is {}, so loading is not over (the normal camera is within \
                 {NEAR_M} m)",
                self.apart()
            ),
            Waiting::Stay => format!(
                "the normal game camera is there, {}; it has to stay for {ready_s} s without a cut \
                 (start {} of this wait)",
                self.apart(),
                self.begun
            ),
            Waiting::Nothing => {
                format!("the normal game camera has been there for {ready_s} s: the world is ready")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::starter::look::{Steady, World};

    /// 10 MHz, as in the recorded logs.
    const TICKS: f64 = 1e7;
    /// Where the player stands: the middle of the circle on which the normal
    /// camera moved in the probe's
    /// runs larp step3-2 and qfv step3-1 to step3-5.
    /// Its height is a guess, and no check depends on it.
    const PLAYER: [f32; 3] = [-910.9, -1231.6, 2.8];
    /// The normal camera in all twelve recorded logs right after loading.
    const NORMAL: ([f32; 3], [f32; 3], f32) =
        ([-912.308, -1230.402, 3.459], [1.797, 0.0, -132.004], 43.679);

    /// The flight above the city as recorded in the probe's run larp
    /// step3-1: at 0 s
    /// and at 2 s of that log. It moves by 11.9 m per second.
    fn flight(t: f64) -> ([f32; 3], [f32; 3], f32) {
        let (a, b) = ([-902.443, -1252.537, 128.834], [-910.570, -1275.626, 128.827]);
        let pos = std::array::from_fn(|i| (a[i] + (b[i] - a[i]) * t / 2.0) as f32);
        (pos, [-35.491, 0.0, 159.0], 45.03)
    }

    fn look(t: f64, (pos, rot, fov): ([f32; 3], [f32; 3], f32)) -> Look {
        let at = (t * TICKS) as i64;
        Look { at, engine_frame: (t * 60.0) as u32, pos, rot, fov, player: Some(PLAYER) }
    }

    /// When the gate opens, looking 60 times a second.
    fn opens(ready_s: f64, of: impl Fn(f64) -> Option<Look>) -> Option<f64> {
        let mut gate = Gate::new(ready_s, TICKS);
        let mut at = (0..12_000).map(|i| f64::from(i) / 60.0);
        at.find(|&t| of(t).is_some_and(|l| gate.see(l) == Waiting::Nothing))
    }

    /// The times of the recorded runs, in seconds since the first steady
    /// frame: the camera is cut to the player, and the picture is there again.
    /// `None`: the cut came before the log began, 10 s after that frame.
    const RUNS: [(&str, Option<f64>, f64); 7] = [
        ("larp step3-1", Some(12.03), 14.9),
        ("larp step3-2", Some(12.64), 15.6),
        ("larp step4-1", Some(12.01), 14.3),
        ("qfv step3-5", None, 10.8),
        ("qfv step4-1", None, 10.2),
        ("qfv step5-2", None, 10.6),
        ("qfv step5-3", None, 10.5),
    ];

    #[test]
    fn the_old_check_is_too_early_in_every_recorded_run_and_the_gate_is_not() {
        for (run, cut, visible) in RUNS {
            // The old check: a player and 10 s of steady frames.
            let mut steady = Steady::default();
            let old = (0..12_000).map(|i| f64::from(i) / 60.0).find(|&t| {
                let w = World { engine_frame: (t * 60.0) as u32 + 1, player: true, scripts: true };
                steady.see(t, w, 10.0)
            });
            let old = old.unwrap();
            assert!(old < visible, "{run}: {old}");
            // The gate looks from then on.
            let cut = cut.unwrap_or(0.0);
            let open = opens(READY_S, |t| {
                let seen = if t < cut { flight(t - 10.0) } else { NORMAL };
                (t >= old).then(|| look(t, seen))
            });
            let open = open.unwrap();
            assert!((open - (cut.max(old) + READY_S)).abs() < 0.05, "{run}: {open}");
            assert!(open > visible + 10.0, "{run}: {open}");
        }
    }

    #[test]
    fn a_camera_far_from_the_player_never_opens_the_gate() {
        assert_eq!(opens(1.0, |t| Some(look(t, flight(t)))), None);
        // Not even one that stands still.
        assert_eq!(opens(1.0, |t| Some(look(t, flight(0.0)))), None);
        assert!(look(0.0, flight(0.0)).apart() > 125.0);
        assert!(look(0.0, NORMAL).apart() < 3.0);
    }

    #[test]
    fn whatever_breaks_the_stay_starts_it_again() {
        let near = |a: Option<f64>, b: f64| assert!((a.unwrap() - b).abs() < 0.05, "{a:?}");
        let normal = |t: f64| Some(look(t, NORMAL));
        near(opens(5.0, normal), 5.0);
        let at_3 = |t: f64| (3.0..3.01).contains(&t);
        // One frame of another camera, a cut close to the player, a jump in
        // the direction, no player, and numbers that are none.
        near(opens(5.0, |t| if at_3(t) { Some(look(t, flight(0.0))) } else { normal(t) }), 8.0);
        let moved = |t: f64| {
            let mut l = look(t, NORMAL);
            l.pos[0] += if t < 3.0 { 0.0 } else { 3.5 };
            Some(l)
        };
        near(opens(5.0, moved), 8.0);
        let turned = |t: f64| {
            let mut l = look(t, NORMAL);
            l.rot[2] += if t < 3.0 { 0.0 } else { 90.0 };
            Some(l)
        };
        near(opens(5.0, turned), 8.0);
        let alone = |t: f64| Some(Look { player: (!at_3(t)).then_some(PLAYER), ..look(t, NORMAL) });
        near(opens(5.0, alone), 8.0);
        let none =
            |t: f64| Some(Look { fov: if at_3(t) { f32::NAN } else { 43.7 }, ..look(t, NORMAL) });
        near(opens(5.0, none), 8.0);
        // Nobody looked for a second: from 3 s to 4 s.
        near(opens(5.0, |t| normal(t).filter(|_| !(3.0..4.0).contains(&t))), 9.0);
    }

    #[test]
    fn a_player_who_turns_the_view_does_not_break_the_stay() {
        // The fastest turn and step of the recorded logs at 30 frames per
        // second: 11.2 degrees and 1.70 m between two frames.
        let turning = |t: f64| {
            let n = (t * 60.0).round();
            let mut l = look(t, NORMAL);
            l.rot[2] = crate::route::wrap_deg(n * 11.2) as f32;
            l.pos[0] += if (n as u32).is_multiple_of(2) { 0.0 } else { 1.7 };
            Some(l)
        };
        assert!((opens(5.0, turning).unwrap() - 5.0).abs() < 0.05);
    }

    #[test]
    fn the_state_says_what_is_waited_for() {
        let mut gate = Gate::new(5.0, TICKS);
        let said = |g: &Gate| State::unpack(g.state().pack()).text(5.0);
        assert!(said(&gate).contains("no script run"));
        gate.see(Look { player: None, ..look(0.0, NORMAL) });
        assert!(said(&gate).contains("no player"));
        gate.see(Look { pos: [0.0; 3], ..look(0.1, NORMAL) });
        assert!(said(&gate).contains("no camera"));
        gate.see(look(0.2, flight(0.0)));
        assert!(said(&gate).contains("128.0 m") && said(&gate).contains("loading is not over"));
        gate.see(look(0.3, NORMAL));
        assert!(said(&gate).contains("has to stay for 5 s") && said(&gate).contains("start 1"));
        for i in 1..=60 {
            gate.see(look(0.3 + f64::from(i) * 0.1, NORMAL));
        }
        assert!(said(&gate).contains("the world is ready"));
        // Open is open: what the camera does later is the judge's business.
        assert_eq!(gate.see(look(9.0, flight(0.0))), Waiting::Nothing);
        for word in [0, u64::MAX, 7 << 48] {
            assert_eq!(State::unpack(word).waiting, Waiting::Look);
        }
    }
}
