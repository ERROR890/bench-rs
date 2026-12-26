// SPDX-License-Identifier: GPL-3.0-only
//! What the starter and the DLL share: the start parameters and one block of
//! memory. The starter owns the block, so what the DLL wrote there about a
//! crash is still readable when the game is gone.

use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicU32, AtomicU64};

use crate::flight::Timing;
use crate::route::Pose;

pub const MAGIC: u64 = u64::from_le_bytes(*b"meridrun");

/// Modes for [`StartParams::free`].
pub const MODE_ROUTE: u32 = 0;
pub const MODE_RECORD: u32 = 1;
pub const MODE_TRACK: u32 = 2;

/// Handed to the exported `start`. The route's samples
/// ([`crate::route::Sample`]) stand right behind it, followed by
/// [`crate::route::ClockChangeParam`] entries when `clock_changes > 0`.
#[repr(C)]
pub struct StartParams {
    pub magic: u64,
    /// The size of this structure, without the samples.
    pub size: u32,
    pub samples: u32,
    /// The shared block's section handle, valid in the game's process.
    pub section: u64,
    pub title_base: u64,
    pub timing: Timing,
    /// The field of view to put; 0 keeps the game's own.
    pub fov: f64,
    /// Time of day and weather that are held during the flight.
    pub hour: u32,
    pub minute: u32,
    pub weather: u32,
    /// 0: single route, 1: person flies (recording), 2: multi-zone track.
    pub free: u32,
    /// Number of [`crate::route::ClockChangeParam`] entries behind `samples`.
    pub clock_changes: u32,
    pub reserved: u32,
    /// Without a sign of life from the starter for this long, the DLL gives
    /// the camera back by itself.
    pub heartbeat_ms: u64,
    pub log_path: [u16; 400],
}

/// Handed to the exported `begin_zone` in track mode (`free == MODE_TRACK`).
/// Followed by `[Sample; samples]` and `[ClockChangeParam; clock_changes]`.
#[repr(C)]
pub struct ZoneParams {
    pub magic: u64,
    pub size: u32,
    /// 1-based zone number.
    pub zone_index: u32,
    pub samples: u32,
    pub clock_changes: u32,
    /// 0 keeps the game's own.
    pub fov: f64,
    pub hour: u32,
    pub minute: u32,
    pub weather: u32,
    /// 1 if `place` should be teleported to before taking the camera.
    pub has_place: u32,
    pub place: [f64; 3],
    /// Minimum time to wait at the first key during `Load` (0 = use `timing.steady_s`).
    pub settle_s: f64,
    /// Scene controls for this zone (Part 2).
    pub invincible: u32,
    pub no_wanted: u32,
    /// 0: natural, 1: keep `traffic_factor` for the zone.
    pub has_traffic: u32,
    /// 1: note the height of ground and water below the camera on the route.
    /// 2: also map the ground around the camera.
    pub probe_ground: u32,
    pub traffic_factor: f64,
}

pub const CRASH_SLOTS: usize = 16;
pub const CRASH_FRAMES: usize = 96;

/// One access violation that no earlier handler took. All fields are written
/// by the thread that crashed; `done` last.
#[repr(C)]
pub struct CrashSlot {
    /// Its number, counted from 1; 0: empty or half written.
    pub done: AtomicU32,
    pub thread: AtomicU32,
    /// Entries of `frames`, the first one is where it crashed.
    pub count: AtomicU32,
    /// 1: the stack was followed to its end.
    pub whole: AtomicU32,
    pub tick_ms: AtomicU64,
    pub address: AtomicU64,
    /// 0 read, 1 write, 8 execute.
    pub access: AtomicU64,
    pub accessed: AtomicU64,
    pub frames: [AtomicU64; CRASH_FRAMES],
}

#[repr(C)]
pub struct Shared {
    /// The starter's `GetTickCount64`.
    pub heartbeat: AtomicU64,
    /// The phase's number + 1; 0 before the first frame.
    pub phase: AtomicU32,
    pub frames: AtomicU32,
    /// [`fault`] bits.
    pub faults: AtomicU32,
    /// Access violations counted so far.
    pub crashes: AtomicU32,
    /// What the flight still waits for: a packed [`crate::ready::State`].
    pub gate: AtomicU64,
    pub crash: [CrashSlot; CRASH_SLOTS],
    /// The held keys, packed by [`crate::steer::pack`]. Only for a recording,
    /// as the rest of this block.
    pub keys: AtomicU64,
    /// Frames written to `shown` so far.
    pub shown_count: AtomicU32,
    /// Current 1-based zone index in track mode (0 when idle).
    pub zone_seq: AtomicU32,
    /// Fault bits of the active/last zone in track mode.
    pub zone_faults: AtomicU32,
    /// Fills the gap that would be here.
    pub unused: AtomicU32,
    pub shown: [ShownSlot; SHOWN_SLOTS],
}

/// At 60 frames per second this holds 17 s. The starter looks every 10 ms.
pub const SHOWN_SLOTS: usize = 1024;

/// What one frame of a recording has shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    /// The performance counter at the put that is shown, or at the read if it
    /// is none of ours.
    pub at: i64,
    pub pos: [f32; 3],
    /// Degrees.
    pub pitch: f32,
    pub yaw: f32,
    /// It shows our camera, within the limits of a flight.
    pub ours: bool,
}

impl Shown {
    pub fn pose(&self) -> Pose {
        Pose {
            pos: self.pos.map(f64::from),
            pitch: f64::from(self.pitch),
            yaw: f64::from(self.yaw),
        }
    }
}

#[repr(C)]
pub struct ShownSlot {
    /// The frame's number, counted from 1; 0 while it is written.
    number: AtomicU32,
    ours: AtomicU32,
    at: AtomicU64,
    /// Place, pitch, yaw as the bits of their numbers.
    pose: [AtomicU32; 5],
    unused: AtomicU32,
}

impl Shared {
    /// By the DLL, on one thread at a time.
    pub fn write_shown(&self, s: &Shown) {
        let n = self.shown_count.load(SeqCst);
        let slot = &self.shown[n as usize % SHOWN_SLOTS];
        slot.number.store(0, SeqCst);
        slot.ours.store(u32::from(s.ours), SeqCst);
        slot.at.store(s.at as u64, SeqCst);
        let [x, y, z] = s.pos;
        for (to, v) in slot.pose.iter().zip([x, y, z, s.pitch, s.yaw]) {
            to.store(v.to_bits(), SeqCst);
        }
        slot.number.store(n + 1, SeqCst);
        self.shown_count.store(n + 1, SeqCst);
    }

    /// By the starter: the frame `next`, and counts it on. If it is long
    /// overwritten, the oldest one that is left.
    pub fn read_shown(&self, next: &mut u32) -> Option<Shown> {
        loop {
            let count = self.shown_count.load(SeqCst);
            if *next >= count {
                return None;
            }
            // Not the very oldest ones: they are overwritten next.
            *next = (*next).max(count.saturating_sub(SHOWN_SLOTS as u32 - 8));
            let slot = &self.shown[*next as usize % SHOWN_SLOTS];
            let [x, y, z, pitch, yaw] =
                [0, 1, 2, 3, 4].map(|i| f32::from_bits(slot.pose[i].load(SeqCst)));
            let (at, ours) = (slot.at.load(SeqCst) as i64, slot.ours.load(SeqCst) == 1);
            if slot.number.load(SeqCst) == *next + 1 {
                *next += 1;
                return Some(Shown { at, pos: [x, y, z], pitch, yaw, ours });
            }
            // It was overwritten while it was read.
        }
    }
}

/// What `start` answers; 0 is good.
pub fn start_answer(code: u32) -> &'static str {
    match code {
        0 => "ok",
        1 => "the parameters are not of this version",
        2 => "started twice",
        3 => "the shared memory can't be mapped",
        4 => "the image is not the expected build",
        5 => "a function number is not where it should be",
        6 => "a table entry does not hold the script routine",
        7 => "the log file can't be written",
        8 => "a table entry can't be changed",
        9 => "a helper thread or handler can't be made",
        10 => "the route can't be flown",
        _ => "an unknown answer (a crash or a panic in start?)",
    }
}

/// What went wrong inside the DLL; `stop` answers with these bits, 0 is good.
pub mod fault {
    pub const NOT_GIVEN_BACK: u32 = 1;
    pub const NOT_RESTORED: u32 = 2;
    pub const THREADS_INSIDE: u32 = 4;
    pub const RECORDS_LOST: u32 = 8;
    pub const PANIC: u32 = 16;
    pub const LOG_WRITE: u32 = 32;
    pub const STARTER_GONE: u32 = 64;
    pub const NO_CAMERA: u32 = 128;
    pub const BAD_READ: u32 = 256;
    pub const NOT_STARTED: u32 = 512;
    pub const NO_ANSWER: u32 = 1024;
    pub const NO_SUCH_WEATHER: u32 = 2048;
    pub const NO_PLAYER: u32 = 4096;
    pub const TELEPORT_FAILED: u32 = 8192;
    pub const BAD_ZONE: u32 = 16384;
    pub const NO_SUCH_COMMAND: u32 = 32768;

    const NAMES: [(u32, &str); 16] = [
        (NOT_GIVEN_BACK, "the camera was not given back (no script run came)"),
        (NOT_RESTORED, "a table entry was not restored"),
        (THREADS_INSIDE, "a thread is still in our code"),
        (RECORDS_LOST, "log records were lost"),
        (PANIC, "a panic in the DLL"),
        (LOG_WRITE, "the log file could not be written"),
        (STARTER_GONE, "the starter gave no sign of life"),
        (NO_CAMERA, "the title made no camera"),
        (BAD_READ, "the camera read at the start makes no sense"),
        (NOT_STARTED, "the DLL was not started"),
        (NO_ANSWER, "the DLL did not finish in time"),
        (NO_SUCH_WEATHER, "the title has no such weather"),
        (NO_PLAYER, "the title reports no player"),
        (TELEPORT_FAILED, "the player teleport did not finish cleanly"),
        (BAD_ZONE, "invalid zone parameters or state"),
        (NO_SUCH_COMMAND, "a scene control command was not found uniquely in the title image"),
    ];

    pub fn names(bits: u32) -> String {
        let mut said: Vec<&str> =
            NAMES.iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| *n).collect();
        if bits >= NO_SUCH_COMMAND * 2 {
            said.push("an unknown answer");
        }
        said.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(n: u32) -> Shown {
        let v = n as f32;
        Shown { at: i64::from(n), pos: [v, v, v], pitch: v, yaw: v, ours: n.is_multiple_of(2) }
    }

    /// A reader beside a writer that is much faster than any game: it gets
    /// whole frames, in their order.
    #[test]
    fn shown_frames_are_read_whole_and_in_order() {
        // SAFETY: zeroes are a valid `Shared`.
        let shared: Box<Shared> = unsafe { Box::new(std::mem::zeroed()) };
        const FRAMES: u32 = 200_000;
        std::thread::scope(|s| {
            s.spawn(|| (0..FRAMES).for_each(|n| shared.write_shown(&shown(n))));
            let (mut next, mut last) = (0, None);
            while last != Some(i64::from(FRAMES) - 1) {
                let Some(got) = shared.read_shown(&mut next) else { continue };
                assert_eq!(got, shown(got.at as u32));
                assert!(last.is_none_or(|l| got.at > l));
                last = Some(got.at);
            }
        });
        let mut next = 0;
        assert_eq!(shared.read_shown(&mut next).unwrap().at, i64::from(FRAMES) - 1016);
        next = FRAMES;
        assert_eq!(shared.read_shown(&mut next), None);
    }
}
