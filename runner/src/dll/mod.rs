// SPDX-License-Identifier: GPL-3.0-only
//! Runs inside the game: reads the rendered camera, puts ours along the route
//! or where a person's keys move it, holds clock and weather, writes a log.
//!
//! - `start` checks the image again, then exchanges the four table entries
//!   that hold the title's script routine for the one in [`hook`].
//! - The hook runs the title's routine. When the outermost script run of a
//!   title thread is over, [`flyer`] does our work, once per engine frame. It
//!   only touches memory: no files, no waiting.
//! - Until [`crate::ready::Gate`] says that loading is over, that work only
//!   notes what the title reports. No camera is made before that.
//! - The [`supervisor`], our one helper thread, writes the log. At the end it
//!   has everything given back on a title thread and restores the entries.
//! - `stop` waits for that and answers with `shared::fault` bits.
//!
//! The DLL's `DllMain` is the C runtime's own; we add nothing to it. Once
//! started, the DLL stays loaded until the game ends.
//! The hook, the order of calls and the commands' cells are QFV's method,
//! which has them from steenax (see SOURCES.md).

mod calls;
mod crash;
mod flyer;
mod hook;
mod ring;
mod supervisor;

use std::ffi::c_void;
use std::io::Write as _;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering::{Acquire, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Memory::{FILE_MAP_ALL_ACCESS, MapViewOfFile};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use self::calls::Title;
use self::flyer::{
    Course, Flyer, Hold, NEXT_ZONE, TrackState, ZONE_CMD, ZONE_END, ZONE_ENDED, ZONE_FAULTS,
    ZONE_NONE, ZONE_START, ZoneRequest,
};
use self::supervisor::{FLUSH_NOW, Supervisor};
use crate::flight::{Flight, Plan};
use crate::log::Log;
use crate::ready::Gate;
use crate::route::{ClockChangeParam, MAX_CLOCK_CHANGES, MAX_SAMPLES, Path, Sample};
use crate::shared::{
    MAGIC, MODE_RECORD, MODE_ROUTE, MODE_TRACK, Shared, StartParams, ZoneParams, fault,
};
use crate::steer::Free;
use crate::title;

/// `stop` waits longer than the supervisor needs in the worst case.
const STOP_WAIT: Duration = Duration::from_secs(30);

static STARTED: AtomicBool = AtomicBool::new(false);
/// The supervisor runs.
static RUNS: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static FINISHED: AtomicBool = AtomicBool::new(false);
static FAULTS: AtomicU32 = AtomicU32::new(0);
static SHARED: AtomicPtr<Shared> = AtomicPtr::new(std::ptr::null_mut());

fn fail(bits: u32) {
    FAULTS.fetch_or(bits, SeqCst);
    if let Some(s) = shared() {
        s.faults.fetch_or(bits, SeqCst);
    }
}

fn shared() -> Option<&'static Shared> {
    // SAFETY: null, or the block that `start` has mapped for good.
    unsafe { SHARED.load(Acquire).as_ref() }
}

fn now() -> i64 {
    let mut t = 0;
    // SAFETY: writes one number.
    unsafe { QueryPerformanceCounter(&mut t) };
    t
}

/// Checks everything again from inside, then goes to work. Answers with a
/// code of `shared::start_answer`.
///
/// # Safety
/// `params` points to a [`StartParams`] in this process, with its samples
/// behind it.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn start(params: *const StartParams) -> u32 {
    // SAFETY: as promised by the caller.
    let done = catch_unwind(AssertUnwindSafe(|| unsafe { start_inner(params) }));
    match done {
        Ok(Ok(())) => 0,
        Ok(Err(code)) => code,
        Err(_) => 100,
    }
}

unsafe fn start_inner(params: *const StartParams) -> Result<(), u32> {
    // SAFETY: as `start`.
    let p = unsafe { params.as_ref() }.ok_or(1u32)?;
    let mode_ok = match p.free {
        MODE_ROUTE => p.hour < 24 && p.minute < 60 && p.weather != 0,
        MODE_RECORD => {
            p.samples == 0 && p.clock_changes == 0 && p.hour < 24 && p.minute < 60 && p.weather != 0
        }
        MODE_TRACK => p.samples == 0 && p.clock_changes == 0,
        _ => false,
    };
    let good = p.magic == MAGIC
        && p.size as usize == size_of::<StartParams>()
        && p.timing.is_sound()
        && (p.fov == 0.0 || (1.0..=170.0).contains(&p.fov))
        && mode_ok;
    if !good {
        return Err(1);
    }
    if STARTED.swap(true, SeqCst) {
        return Err(2);
    }
    let count = p.samples as usize;
    let cc_count = p.clock_changes as usize;
    if count > MAX_SAMPLES || cc_count > MAX_CLOCK_CHANGES {
        return Err(10);
    }
    // SAFETY: the starter has put samples and clock changes behind `StartParams`.
    let (path, clock_changes) = if p.free == MODE_ROUTE {
        let samples_ptr = unsafe { params.add(1).cast::<Sample>() };
        let samples = unsafe { std::slice::from_raw_parts(samples_ptr, count) };
        let cc_ptr = unsafe { samples_ptr.add(count).cast::<ClockChangeParam>() };
        let cc = unsafe { std::slice::from_raw_parts(cc_ptr, cc_count) };
        (Some(Path::new(samples.to_vec()).map_err(|_| 10u32)?), cc.to_vec())
    } else {
        (None, vec![])
    };
    let base = p.title_base as usize;
    // SAFETY: the starter found the image at `base` from outside; its header
    // is checked before anything else of it is used.
    unsafe {
        let section = p.section as HANDLE;
        let map = MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Shared>());
        CloseHandle(section);
        if map.Value.is_null() {
            return Err(3);
        }
        SHARED.store(map.Value.cast(), Release);
        check_image(base)?;

        let mut ticks_per_s = 0;
        QueryPerformanceFrequency(&mut ticks_per_s);
        let route_s = path.as_ref().map_or(0.0, Path::seconds);
        let file = open_log(p, Log::header(ticks_per_s, &p.timing, count, route_s))?;
        let course = match p.free {
            MODE_ROUTE => {
                Course::Route(Flight::new(Plan::new(path.ok_or(10u32)?, p.timing), ticks_per_s))
            }
            MODE_RECORD => Course::Person(Free::new(ticks_per_s, p.timing.settle_s)),
            MODE_TRACK => Course::Track(Box::new(TrackState::new(p.timing))),
            _ => return Err(1),
        };
        flyer::set(Flyer {
            title: Title { base },
            ticks_per_s,
            gate: Gate::new(p.timing.ready_s, ticks_per_s as f64),
            course,
            hold: Hold::new(p.hour, p.minute, p.weather, clock_changes),
            fov: p.fov as f32,
            begun: false,
            camera: None,
            last_frame: None,
            seq: 0,
            over: false,
        });
        if !crash::watch() {
            return Err(9);
        }

        // From here on title threads come into our code, but no work is done
        // before everything stands: after a failure there is no camera to
        // give back.
        let installed = hook::install(base);
        let supervisor = Supervisor {
            file,
            base,
            heartbeat_ms: p.heartbeat_ms,
            watch: Duration::from_secs_f64(p.timing.watch_s),
            flushed: Instant::now(),
        };
        let runs = installed && {
            let builder = std::thread::Builder::new().name("meridian-runner".into());
            builder.spawn(move || supervisor.run()).is_ok()
        };
        if !runs {
            if !hook::restore(base) {
                fail(fault::NOT_RESTORED);
            }
            return Err(if installed { 9 } else { 8 });
        }
        RUNS.store(true, SeqCst);
        flyer::ACTIVE.store(true, SeqCst);
    }
    Ok(())
}

/// The image at `base` is the title's, and nobody has changed it yet.
///
/// # Safety
/// An image lies at `base`.
unsafe fn check_image(base: usize) -> Result<(), u32> {
    // SAFETY: the header first, then only what lies inside the image.
    unsafe {
        let u32_at = |at: usize| (at as *const u32).read_unaligned();
        let pe = base + u32_at(base + 0x3c) as usize;
        let size = u32_at(pe + 0x50) as usize;
        if (u32_at(pe), u32_at(pe + 8)) != (0x4550, title::PE_TIMESTAMP)
            || size < title::MIN_IMAGE_SIZE
        {
            return Err(4);
        }
        for c in title::USED {
            let code = (base + c.rva) as *const u8;
            let code = std::slice::from_raw_parts(code, title::NUMBER_WITHIN);
            if !title::number_is_in(c.number, code) {
                return Err(5);
            }
        }
        let original = base + title::RUN_SCRIPT;
        let holds = |rva: &usize| ((base + rva) as *const usize).read_volatile() == original;
        if title::ENTRIES.iter().all(holds) { Ok(()) } else { Err(6) }
    }
}

fn open_log(p: &StartParams, header: String) -> Result<std::fs::File, u32> {
    let end = p.log_path.iter().position(|c| *c == 0).ok_or(1u32)?;
    let path = String::from_utf16(&p.log_path[..end]).map_err(|_| 1u32)?;
    let file = std::fs::OpenOptions::new().write(true).create_new(true).open(path);
    let mut file = file.map_err(|_| 7u32)?;
    writeln!(file, "{header}").map_err(|_| 7u32)?;
    Ok(file)
}

/// Queues the next zone in track mode. Answers 0 on success, or a fault bit.
///
/// # Safety
/// `params` points to a [`ZoneParams`] in this process, followed by its
/// samples and clock changes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn begin_zone(params: *const ZoneParams) -> u32 {
    // SAFETY: as promised by the caller.
    let done = catch_unwind(AssertUnwindSafe(|| unsafe { begin_zone_inner(params) }));
    match done {
        Ok(Ok(())) => 0,
        Ok(Err(bits)) => bits,
        Err(_) => fault::PANIC,
    }
}

unsafe fn begin_zone_inner(params: *const ZoneParams) -> Result<(), u32> {
    if !RUNS.load(SeqCst) {
        return Err(fault::NOT_STARTED);
    }
    // SAFETY: as `begin_zone`.
    let p = unsafe { params.as_ref() }.ok_or(fault::BAD_ZONE)?;
    let good = p.magic == MAGIC
        && p.size as usize == size_of::<ZoneParams>()
        && p.zone_index > 0
        && (p.fov == 0.0 || (1.0..=170.0).contains(&p.fov))
        && p.hour < 24
        && p.minute < 60
        && p.weather != 0
        && p.has_place <= 1
        && p.settle_s.is_finite()
        && p.settle_s >= 0.0
        && p.invincible <= 1
        && p.no_wanted <= 1
        && p.has_traffic <= 1
        && p.probe_ground <= 2
        && (p.has_traffic == 0
            || (p.traffic_factor.is_finite() && (0.0..=1.0).contains(&p.traffic_factor)));
    if !good {
        return Err(fault::BAD_ZONE);
    }
    let count = p.samples as usize;
    let cc_count = p.clock_changes as usize;
    if count > MAX_SAMPLES || cc_count > MAX_CLOCK_CHANGES {
        return Err(fault::BAD_ZONE);
    }
    // SAFETY: the starter placed samples and clock changes right after `ZoneParams`.
    let samples_ptr = unsafe { params.add(1).cast::<Sample>() };
    let samples = unsafe { std::slice::from_raw_parts(samples_ptr, count) };
    let cc_ptr = unsafe { samples_ptr.add(count).cast::<ClockChangeParam>() };
    let clock_changes = unsafe { std::slice::from_raw_parts(cc_ptr, cc_count) }.to_vec();
    let path = Path::new(samples.to_vec()).map_err(|_| fault::BAD_ZONE)?;
    let place = (p.has_place == 1).then(|| p.place.map(|v| v as f32));
    let req = ZoneRequest {
        index: p.zone_index,
        path,
        clock_changes,
        fov: p.fov as f32,
        hour: p.hour,
        minute: p.minute,
        weather: p.weather,
        place,
        settle_s: p.settle_s,
        invincible: p.invincible == 1,
        no_wanted: p.no_wanted == 1,
        traffic: (p.has_traffic == 1).then_some(p.traffic_factor as f32),
        probe_ground: p.probe_ground == 1,
        map_ground: p.probe_ground == 2,
    };
    let mut slot = NEXT_ZONE.lock().map_err(|_| fault::PANIC)?;
    *slot = Some(req);
    drop(slot);
    ZONE_FAULTS.store(0, SeqCst);
    if let Some(s) = shared() {
        s.zone_faults.store(0, SeqCst);
    }
    ZONE_CMD.store(ZONE_START, SeqCst);
    Ok(())
}

/// Ends the active zone in track mode, gives back its camera, clock and
/// weather, watches the return, flushes the log, and returns zone fault bits.
///
/// # Safety
/// After `begin_zone` has answered.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn end_zone(_: *const c_void) -> u32 {
    if !RUNS.load(SeqCst) {
        return fault::NOT_STARTED;
    }
    let _ = ZONE_CMD.compare_exchange(ZONE_NONE, ZONE_END, SeqCst, SeqCst);
    let _ = ZONE_CMD.compare_exchange(ZONE_START, ZONE_END, SeqCst, SeqCst);
    let asked = Instant::now();
    while ZONE_CMD.load(Acquire) != ZONE_ENDED {
        if FINISHED.load(SeqCst) {
            return ZONE_FAULTS.load(SeqCst) | FAULTS.load(SeqCst);
        }
        if asked.elapsed() > STOP_WAIT {
            return ZONE_FAULTS.load(SeqCst) | fault::NO_ANSWER;
        }
        sleep(Duration::from_millis(20));
    }
    ZONE_CMD.store(ZONE_NONE, SeqCst);
    FLUSH_NOW.store(true, SeqCst);
    let flush_wait = Instant::now();
    while FLUSH_NOW.load(Acquire) && !FINISHED.load(SeqCst) && flush_wait.elapsed() < STOP_WAIT {
        sleep(Duration::from_millis(10));
    }
    ZONE_FAULTS.load(SeqCst)
}

/// Has everything given back and the entries restored, and waits for it.
///
/// # Safety
/// After `start` has answered.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn stop(_: *const c_void) -> u32 {
    if !RUNS.load(SeqCst) {
        return fault::NOT_STARTED;
    }
    STOP.store(true, SeqCst);
    let asked = Instant::now();
    while !FINISHED.load(SeqCst) {
        if asked.elapsed() > STOP_WAIT {
            return FAULTS.load(SeqCst) | fault::NO_ANSWER;
        }
        sleep(Duration::from_millis(20));
    }
    FAULTS.load(SeqCst)
}
