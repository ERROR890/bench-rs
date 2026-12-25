//! VIrage's in-game DLL for GTA VI 1.0.2.1.
//!
//! Victory and Kelvaroq load each DLL in their LOAD_DLLS list and call
//! `victory_on_title_mapped` or `kelvaroq_on_title_mapped` once the title is mapped, before
//! any of its code runs: that is when the boot patches go in (`boot`).
//!
//! A port that calls neither (one that loads DLLs from a mods folder: record.py
//! --mods-dir puts this DLL there for the run, with BENCHMARK_BOOT_FALLBACK=1) gets the
//! same patches from a thread started when this DLL loads: it finds the title's image in
//! memory (`title`) and patches it as soon as its code reads as expected. By default
//! record.py gets here too: it loads this DLL into the port itself, so the port needs no
//! DLL list at all (the approach of BenchFlight, https://github.com/fixafail/BenchFlight;
//! ideas only, none of its code).
//!
//! After the patches, this DLL runs its own script tick (`tick`, `script`): the flyover
//! (`flight`, VIRAGE_FLIGHT=1) with frame capture (`present`) and process counters
//! (`stats`), or the route scout (`scout`, VIRAGE_SCOUT=1).

mod boot;
mod flight;
mod hook;
mod memory;
mod natives;
mod present;
mod scout;
mod script;
mod stats;
mod tick;
mod title;

use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{HINSTANCE, TRUE};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::core::BOOL;

/// What the port passes to `*_on_title_mapped`.
#[repr(C)]
pub struct TitleInfo {
    struct_size: u32,
    version: u32,
    image_base: *mut core::ffi::c_void,
    image_size: u64,
    exe_path: *const u16,
}

/// Set by the first path that patches the title: the port's call or the fallback thread.
static CLAIMED: AtomicBool = AtomicBool::new(false);

/// Tells record.py this DLL is in the game: virage-loaded.txt in the run's folder.
fn mark_loaded(how: &str) {
    if let Some(dir) = std::env::var_os("BENCHMARK_RUN_DIR").filter(|d| !d.is_empty()) {
        use std::io::Write;
        let path = std::path::Path::new(&dir).join("virage-loaded.txt");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = file.write_all(how.as_bytes());
        }
    }
}

fn on_title_mapped(title: *const TitleInfo) -> i32 {
    mark_loaded("mapped-title call\n");
    // SAFETY: the port passes a valid TitleInfo or null.
    let Some(title) = (unsafe { title.as_ref() }) else {
        return 1;
    };
    if (title.struct_size as usize) < size_of::<TitleInfo>()
        || title.image_base.is_null()
        || title.image_size < boot::NEEDED_IMAGE_SIZE
    {
        return 1;
    }
    if CLAIMED.swap(true, Ordering::AcqRel) {
        return 0;
    }
    eprintln!("virage: patching from the port's mapped-title call");
    if activate(title.image_base as usize) {
        0
    } else {
        2
    }
}

/// The boot patches, then our own tick: the flyover with frame capture and counters, or the
/// route scout.
fn activate(base: usize) -> bool {
    if !boot::install(base) {
        return false;
    }
    // The route scout (record.py --scout) takes the tick instead of the flight.
    if scout_mode() && tick::install(base) {
        script::start(base, scout::run);
    } else if flight_mode() && tick::install(base) {
        script::start(base, flight::run);
        // Frames and process counters.
        std::thread::spawn(present::install);
        stats::start();
    }
    true
}

fn scout_mode() -> bool {
    std::env::var_os("VIRAGE_SCOUT").is_some_and(|v| v == "1")
}

fn flight_mode() -> bool {
    std::env::var_os("VIRAGE_FLIGHT").is_some_and(|v| v == "1")
}

#[unsafe(no_mangle)]
pub extern "C" fn victory_on_title_mapped(title: *const TitleInfo) -> i32 {
    on_title_mapped(title)
}

#[unsafe(no_mangle)]
pub extern "C" fn kelvaroq_on_title_mapped(title: *const TitleInfo) -> i32 {
    on_title_mapped(title)
}

fn fallback() {
    mark_loaded("load-time thread\n");
    let Some(header) = title::read_file_header() else {
        return;
    };
    // Polls every millisecond while the game starts, so the patches land before its first
    // screens; a slow port gets up to 15 minutes, polled less often after the first two.
    let started = std::time::Instant::now();
    loop {
        let waited = started.elapsed().as_secs();
        if waited >= 900 {
            eprintln!("virage: the title never appeared in memory; nothing patched");
            return;
        }
        if CLAIMED.load(Ordering::Acquire) {
            return;
        }
        if let Some(base) = title::find(&header)
            && memory::matches(base + boot::SUBMIT_GRAPH.0, boot::SUBMIT_GRAPH.1)
        {
            // A port that calls victory_on_title_mapped does so once the title is mapped
            // and before its code runs: wait until a thread runs the title's code. If the
            // port has not called by then, it never will, and this thread patches. (Patching
            // from here while the port's call was still to come crashed the game deep in a
            // full bench: a stack overflow in pass 6.)
            while !title::code_running(base, header.size_of_image()) {
                if CLAIMED.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            if CLAIMED.swap(true, Ordering::AcqRel) {
                return;
            }
            eprintln!(
                "virage: patching from the load-time thread (the port made no mapped-title call)"
            );
            activate(base);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(if waited < 120 {
            1
        } else {
            250
        }));
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(
    _module: HINSTANCE,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> BOOL {
    // Only starts a thread: the loader lock is held here.
    if reason == DLL_PROCESS_ATTACH
        && std::env::var_os("BENCHMARK_BOOT_FALLBACK").is_some_and(|v| v == "1")
    {
        std::thread::spawn(fallback);
    }
    TRUE
}
