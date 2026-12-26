// SPDX-License-Identifier: GPL-3.0-only
//! The dummy as a stand-in for PresentMon.

use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForSingleObject,
};

/// The word behind `name` on the command line.
pub fn after(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

/// What the runner asks of PresentMon: one session of a name, which another
/// call ends, and then a file with one row per frame of the wanted process,
/// 60 per second. A session named `...denied` fails like one without rights,
/// and one named `...half` notes only the first half of the time.
pub fn run(session: &str) -> i32 {
    let name: Vec<u16> = format!("Local\\{session}\0").encode_utf16().collect();
    let has = |option: &str| std::env::args().any(|a| a == option);
    if has("--terminate_existing_session") {
        // SAFETY: a name that ends with 0.
        return unsafe {
            let event = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
            if event.is_null() || SetEvent(event) == 0 { 7 } else { 0 }
        };
    }
    if session.ends_with("denied") {
        eprintln!("error: failed to start trace session: access denied.");
        return 6;
    }
    let all = ["--qpc_time", "--stop_existing_session", "--terminate_after_timed"];
    if !all.iter().all(|o| has(o)) {
        eprintln!("error: an option is missing");
        return 1;
    }
    let limit_s: u32 = after("--timed").and_then(|v| v.parse().ok()).unwrap();
    let (pid, file) = (after("--process_id").unwrap(), after("--output_file").unwrap());
    let now = || {
        let mut t = 0;
        // SAFETY: writes one number.
        unsafe { QueryPerformanceCounter(&mut t) };
        t
    };
    let from = now();
    let mut ticks_per_s = 0;
    // SAFETY: as above, and a name that ends with 0.
    let ended = unsafe {
        QueryPerformanceFrequency(&mut ticks_per_s);
        let event = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
        WaitForSingleObject(event, limit_s * 1000) == WAIT_OBJECT_0
    };
    let to = if session.ends_with("half") { from + (now() - from) / 2 } else { now() };
    let mut csv = String::from(
        "\u{feff}Application,ProcessID,SwapChainAddress,PresentRuntime,MsBetweenPresents,\
         CPUStartQPC,MsGPUBusy\n",
    );
    let mut at = from;
    while at < to {
        csv += &format!("<unknown>,{pid},0x1,Other,16.6666666666667,{at},8.5000\n");
        at += ticks_per_s / 60;
    }
    std::fs::write(file, csv).unwrap();
    eprintln!("warning: PresentMon requires elevated privilege for something");
    i32::from(!ended)
}
