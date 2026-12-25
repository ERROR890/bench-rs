//! A script of our own on the game's script thread: one fiber, resumed from the tick.
//!
//! The flight is written as a straight sequence that waits for frames (`wait`), the way
//! script-hook plugins are written: the tick switches to the script's fiber, and `wait`
//! switches back until enough time has passed. Natives therefore always run on the game's
//! script thread, inside a tick.
//!
//! Which tick: as ScriptHook VI does it, after the outermost `script_call` of one thread
//! (pinned; another thread takes over after 250 ms of silence), at most once per 15 ms.
//! During a flight (`pace_by_frames`) the tick instead follows an outermost call on any
//! thread, once per frame the game presents: the game spreads its script calls over many
//! threads and may run scripts on the pinned one only every few frames, and the flight
//! places its camera once per tick, so the camera would hold still for those frames and
//! jump. Before the world is up (loading screens) natives called after some of those
//! threads' calls crash, so everything else keeps the pinned tick.
//! A scripted camera needs a tick that follows a script able to own it: `owner_tick` asks
//! for one, and the next outermost call where the game's owner check (RVA 0x4F61E80)
//! answers yes ticks too.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Threading::{
    ConvertThreadToFiber, CreateFiber, GetCurrentThreadId, IsThreadAFiber, SwitchToFiber,
};

const OWNER_CHECK: usize = 0x4F61E80;
/// The global holding the game-mode object; its +0x40 (current) and +0x48 (requested) mode.
const GAME_MODE: usize = 0xAAE3B70;
const STORY_MODES: [u32; 2] = [0x5B5EEFFE, 0xFF2E93E0];
/// Story mode on this many ticks in a row before the script starts, as ScriptHook VI waits:
/// during the loading screens natives can call into what is not set up yet.
const ARM_TICKS: u32 = 30;
const SPACING_US: u64 = 15_000;
const REPIN_US: u64 = 250_000;
/// Paced by frames, but no frame presented for this long: ticks follow `SPACING_US`.
const PRESENT_STALL_US: u64 = 100_000;

static BASE: AtomicUsize = AtomicUsize::new(0);
static SCRIPT: AtomicUsize = AtomicUsize::new(0);
static ENTRY: AtomicUsize = AtomicUsize::new(0);
static FINISHED: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static WANT_OWNER: AtomicBool = AtomicBool::new(false);
static PINNED: AtomicU32 = AtomicU32::new(0);
static STORY_STREAK: AtomicU32 = AtomicU32::new(0);
static LAST_US: AtomicU64 = AtomicU64::new(0);
/// The flight is on: one tick per presented frame, on any thread.
static BY_FRAMES: AtomicBool = AtomicBool::new(false);
/// Frames presented at the last tick.
static LAST_PRESENTS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The fiber the tick runs on, to switch back to from `wait`.
    static RETURN_TO: Cell<usize> = const { Cell::new(0) };
}

/// When the current wait ends.
static RESUME_AT_US: AtomicU64 = AtomicU64::new(0);

fn now_us() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Starts `entry` as the script, from the next tick.
pub fn start(base: usize, entry: fn()) {
    BASE.store(base, Ordering::Release);
    ENTRY.store(entry as usize, Ordering::Release);
}

fn owner_may_create() -> bool {
    let base = BASE.load(Ordering::Acquire);
    let check: unsafe extern "C" fn(*mut u32) -> u8 =
        unsafe { core::mem::transmute(base + OWNER_CHECK) };
    let mut owner = 0u32;
    // SAFETY: the game's own check, as ScriptHook VI calls it on this build.
    unsafe { check(&mut owner) };
    owner != 0
}

fn in_story() -> bool {
    let global = BASE.load(Ordering::Acquire) + GAME_MODE;
    if !crate::memory::readable(global, 8) {
        return false;
    }
    // SAFETY: checked readable; the object is the game's, read as ScriptHook VI reads it.
    let object = unsafe { *(global as *const usize) };
    if object == 0 || !crate::memory::readable(object + 0x40, 12) {
        return false;
    }
    let (current, requested) = unsafe {
        (
            *((object + 0x40) as *const u32),
            *((object + 0x48) as *const u32),
        )
    };
    current == requested && STORY_MODES.contains(&current)
}

/// From the flight: one tick per presented frame, after a script call on any thread (`on`),
/// or the pinned tick again.
pub fn pace_by_frames(on: bool) {
    BY_FRAMES.store(on, Ordering::Relaxed);
}

/// Paced by frames: whether a frame was presented since the last tick, or, with none for
/// `PRESENT_STALL_US` (or frame capture off: `presents` stays 0), `SPACING_US` has passed.
fn frame_due(presents: usize, last_presents: usize, now: u64, last: u64) -> bool {
    let since = now.saturating_sub(last);
    if presents != 0 && since < PRESENT_STALL_US {
        presents != last_presents
    } else {
        since >= SPACING_US
    }
}

fn gate_allows(thread: u32, now: u64) -> bool {
    let pinned = PINNED.load(Ordering::Relaxed);
    let last = LAST_US.load(Ordering::Relaxed);
    let presents = crate::present::PRESENTS.load(Ordering::Relaxed);
    if BY_FRAMES.load(Ordering::Relaxed) {
        if !frame_due(presents, LAST_PRESENTS.load(Ordering::Relaxed), now, last) {
            return false;
        }
        // The thread that ticked last is the pinned one when the flight ends.
        PINNED.store(thread, Ordering::Relaxed);
    } else if pinned == 0 {
        PINNED.store(thread, Ordering::Relaxed);
    } else if pinned != thread {
        if now - last < REPIN_US {
            return false;
        }
        PINNED.store(thread, Ordering::Relaxed);
    } else if now - last < SPACING_US {
        return false;
    }
    LAST_PRESENTS.store(presents, Ordering::Relaxed);
    LAST_US.store(now, Ordering::Relaxed);
    true
}

unsafe extern "system" fn fiber_main(_: *mut core::ffi::c_void) {
    let entry: fn() = unsafe { core::mem::transmute(ENTRY.load(Ordering::Acquire)) };
    entry();
    FINISHED.store(true, Ordering::Release);
    loop {
        switch_back();
    }
}

fn switch_back() {
    let to = RETURN_TO.with(Cell::get);
    // SAFETY: the tick's fiber on this thread, set before switching here.
    unsafe { SwitchToFiber(to as *mut _) };
}

/// Called after each outermost `script_call`.
pub fn tick() {
    if ENTRY.load(Ordering::Acquire) == 0 || FINISHED.load(Ordering::Acquire) {
        return;
    }
    if BUSY.swap(true, Ordering::Acquire) {
        return;
    }
    let thread = unsafe { GetCurrentThreadId() };
    let now = now_us();
    if STORY_STREAK.load(Ordering::Relaxed) < ARM_TICKS {
        if gate_allows(thread, now) {
            let streak = if in_story() {
                STORY_STREAK.load(Ordering::Relaxed) + 1
            } else {
                0
            };
            STORY_STREAK.store(streak, Ordering::Relaxed);
            if streak == ARM_TICKS {
                eprintln!("virage: story mode for {ARM_TICKS} ticks, the flyover starts");
            }
        }
        BUSY.store(false, Ordering::Release);
        return;
    }
    let owner = WANT_OWNER.load(Ordering::Relaxed)
        && owner_may_create()
        && WANT_OWNER.swap(false, Ordering::Relaxed);
    if (gate_allows(thread, now) || owner) && (owner || now >= RESUME_AT_US.load(Ordering::Relaxed))
    {
        run_fiber();
    }
    BUSY.store(false, Ordering::Release);
}

fn run_fiber() {
    // SAFETY: plain Win32 fiber calls on this thread.
    unsafe {
        let current = if IsThreadAFiber() != 0 {
            // GetCurrentFiber is an inline in the SDK: the fiber data in the TEB (gs:[0x20]).
            let fiber: *mut core::ffi::c_void;
            core::arch::asm!("mov {}, gs:[0x20]", out(reg) fiber, options(nostack, readonly, preserves_flags));
            fiber
        } else {
            ConvertThreadToFiber(core::ptr::null())
        };
        if current.is_null() {
            return;
        }
        RETURN_TO.with(|r| r.set(current as usize));
        let mut script = SCRIPT.load(Ordering::Acquire);
        if script == 0 {
            script = CreateFiber(1 << 20, Some(fiber_main), core::ptr::null()) as usize;
            if script == 0 {
                return;
            }
            SCRIPT.store(script, Ordering::Release);
        }
        SwitchToFiber(script as *mut _);
    }
}

/// From the script: lets the game run for at least `ms` (0: until the next tick).
pub fn wait(ms: u64) {
    RESUME_AT_US.store(now_us() + ms * 1000, Ordering::Relaxed);
    switch_back();
}

/// From the script: waits for a tick after a script able to own a camera. False after 10 s.
pub fn owner_tick() -> bool {
    let start = Instant::now();
    while !owner_may_create() {
        if start.elapsed() > Duration::from_secs(10) {
            return false;
        }
        WANT_OWNER.store(true, Ordering::Relaxed);
        wait(0);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paced_by_frames_one_tick_per_presented_frame() {
        // Frame 7 ticked at 0 ms: more calls in the same frame wait, the next frame ticks
        // at once, even sooner than the spacing.
        assert!(!frame_due(7, 7, 5_000, 0));
        assert!(!frame_due(7, 7, 40_000, 0));
        assert!(frame_due(8, 7, 5_000, 0));
    }

    #[test]
    fn paced_by_frames_without_frames_the_spacing_paces_the_ticks() {
        // Frame capture off: no present is ever counted.
        assert!(!frame_due(0, 0, 10_000, 0));
        assert!(frame_due(0, 0, SPACING_US, 0));
        // A frame held past the stall limit (a loading screen): ticks go on.
        assert!(frame_due(7, 7, PRESENT_STALL_US, 0));
    }
}
