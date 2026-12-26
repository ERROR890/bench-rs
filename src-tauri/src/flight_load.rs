//! The memory and the graphics card during a flight, read once per second into `load.csv` beside the flight's `run`
//! folder. `flight_points` cuts it into the zones. Each row has the time by the performance counter, which is also
//! PresentMon's and the runner's clock. A value that could not be read stays empty: a flight never fails because of it.
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::background;

pub(crate) const FILE: &str = "load.csv";
pub(crate) const HEADER: &str = "qpc,unix_ms,pid,game_ws_mb,game_private_mb,system_commit_mb,free_ram_mb,gpu_util_pct,vram_used_mb,vram_total_mb,gpu_core_clock_mhz,gpu_mem_clock_mhz,board_power_w,gpu_temp_c,other_cpu_pct,other_gpu_pct";

/// What the graphics card says. NVIDIA only: its driver brings the library that nvidia-smi uses too.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Gpu {
    util_pct: Option<u32>,
    vram_mb: Option<(u64, u64)>,
    core_mhz: Option<u32>,
    memory_mhz: Option<u32>,
    power_w: Option<u32>,
    temp_c: Option<u32>,
}

pub(crate) struct Sampler {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

impl Sampler {
    /// Reads until `stop`, or until the process `root` ends. The game is the largest process that `root` started.
    pub(crate) fn start(root: u32, folder: &Path) -> Option<Self> {
        let mut file = fs::File::create(folder.join(FILE)).ok()?;
        writeln!(file, "{HEADER}").ok()?;
        let mut names = fs::File::create(folder.join(background::NAMES_FILE)).ok();
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new().name("flight-load".into()).spawn(move || {
            let card = sys::Card::open();
            let mut others = background::Watch::new();
            loop {
                let processes = crate::memguard::process_snapshot();
                if !processes.iter().any(|process| process.pid == root) { break; }
                let game = below(&processes, root).into_iter()
                    .filter_map(|pid| sys::process_mb(pid).map(|(ws, private)| (pid, ws, private))).max_by_key(|(_, ws, _)| *ws);
                let gpu = card.as_ref().map(sys::Card::read).unwrap_or_default();
                let other = others.read();
                if writeln!(file, "{}", row(game, sys::system_mb(), &gpu, &other)).is_err() { break; }
                if let (Some(names), Some(ticks), true) = (names.as_mut(), sys::ticks(), other.over()) {
                    for program in other.programs.iter().take(3) {
                        let _ = writeln!(names, "{ticks},{:.1},{:.1},{}", program.cpu, program.gpu, program.name);
                    }
                }
                match stopped.recv_timeout(Duration::from_secs(1)) {
                    Err(RecvTimeoutError::Timeout) => {}
                    _ => break,
                }
            }
        }).ok()?;
        Some(Self { stop, thread })
    }

    pub(crate) fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.thread.join();
    }
}

/// All processes that `root` started, and those that they started.
fn below(processes: &[crate::memguard::ProcInfo], root: u32) -> Vec<u32> {
    let mut found = vec![root];
    let mut next = 0;
    while next < found.len() {
        let parent = found[next];
        for process in processes.iter().filter(|process| process.parent_pid == parent) {
            if !found.contains(&process.pid) { found.push(process.pid); }
        }
        next += 1;
    }
    found.split_off(1)
}

fn row(game: Option<(u32, u64, u64)>, system: Option<(u64, u64)>, gpu: &Gpu, other: &background::Reading) -> String {
    fn cell<T: ToString>(value: Option<T>) -> String { value.map(|value| value.to_string()).unwrap_or_default() }
    let unix_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_millis()).ok();
    [cell(sys::ticks()), cell(unix_ms), cell(game.map(|game| game.0)), cell(game.map(|game| game.1)), cell(game.map(|game| game.2)),
        cell(system.map(|system| system.0)), cell(system.map(|system| system.1)), cell(gpu.util_pct), cell(gpu.vram_mb.map(|vram| vram.0)),
        cell(gpu.vram_mb.map(|vram| vram.1)), cell(gpu.core_mhz), cell(gpu.memory_mhz), cell(gpu.power_w), cell(gpu.temp_c),
        cell(other.cpu.map(|cpu| format!("{cpu:.1}"))), cell(other.gpu.map(|gpu| format!("{gpu:.1}")))].join(",")
}

#[cfg(windows)]
mod sys {
    use super::Gpu;
    use std::ffi::{c_void, CStr};

    const MB: u64 = 1024 * 1024;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    /// Only Windows' own folder, so no other nvml.dll can be loaded.
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemory {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quotas: [usize; 4],
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Performance {
        size: u32,
        commit_total: usize,
        commit_limit: usize,
        commit_peak: usize,
        physical_total: usize,
        physical_available: usize,
        system_cache: usize,
        kernel: [usize; 3],
        page_size: usize,
        counts: [u32; 3],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn QueryPerformanceCounter(ticks: *mut i64) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn K32GetProcessMemoryInfo(process: *mut c_void, memory: *mut ProcessMemory, size: u32) -> i32;
        fn K32GetPerformanceInfo(info: *mut Performance, size: u32) -> i32;
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(library: *mut c_void, name: *const u8) -> *mut c_void;
    }

    pub(super) fn ticks() -> Option<i64> {
        let mut ticks = 0;
        (unsafe { QueryPerformanceCounter(&mut ticks) } != 0).then_some(ticks)
    }

    /// Working set and private memory of a process.
    pub(super) fn process_mb(pid: u32) -> Option<(u64, u64)> {
        let mut memory = ProcessMemory::default();
        let size = std::mem::size_of::<ProcessMemory>() as u32;
        let read = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() { return None; }
            let read = K32GetProcessMemoryInfo(process, &mut memory, size);
            CloseHandle(process);
            read
        };
        (read != 0).then_some((memory.working_set as u64 / MB, memory.private as u64 / MB))
    }

    /// Committed memory of the whole PC, and its free RAM.
    pub(super) fn system_mb() -> Option<(u64, u64)> {
        let mut info = Performance::default();
        let size = std::mem::size_of::<Performance>() as u32;
        if unsafe { K32GetPerformanceInfo(&mut info, size) } == 0 { return None; }
        let mb = |pages: usize| pages as u64 * info.page_size as u64 / MB;
        Some((mb(info.commit_total), mb(info.physical_available)))
    }

    type Device = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct Utilization { gpu: u32, memory: u32 }

    #[repr(C)]
    #[derive(Default)]
    struct Vram { version: u32, total: u64, reserved: u64, free: u64, used: u64 }

    /// NVIDIA's first card, as in the Activity Kit.
    pub(super) struct Card {
        device: Device,
        utilization: Option<unsafe extern "C" fn(Device, *mut Utilization) -> i32>,
        vram: Option<unsafe extern "C" fn(Device, *mut Vram) -> i32>,
        clock: Option<unsafe extern "C" fn(Device, i32, *mut u32) -> i32>,
        power: Option<unsafe extern "C" fn(Device, *mut u32) -> i32>,
        temperature: Option<unsafe extern "C" fn(Device, i32, *mut u32) -> i32>,
        shutdown: Option<unsafe extern "C" fn() -> i32>,
    }

    /// SAFETY: `F` must be the type of the function `name`. `None` when the library does not have it.
    unsafe fn find<F: Copy>(library: *mut c_void, name: &CStr) -> Option<F> {
        let address = GetProcAddress(library, name.as_ptr().cast());
        (!address.is_null()).then(|| std::mem::transmute_copy(&address))
    }

    impl Card {
        pub(super) fn open() -> Option<Self> {
            let name: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
            // SAFETY: the types below are those of nvml.h. The library stays loaded, so its functions stay valid.
            unsafe {
                let library = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                if library.is_null() { return None; }
                let init: Option<unsafe extern "C" fn() -> i32> = find(library, c"nvmlInit_v2");
                let by_index: Option<unsafe extern "C" fn(u32, *mut Device) -> i32> = find(library, c"nvmlDeviceGetHandleByIndex_v2");
                let mut card = Self {
                    device: std::ptr::null_mut(),
                    utilization: find(library, c"nvmlDeviceGetUtilizationRates"),
                    vram: find(library, c"nvmlDeviceGetMemoryInfo_v2"),
                    clock: find(library, c"nvmlDeviceGetClockInfo"),
                    power: find(library, c"nvmlDeviceGetPowerUsage"),
                    temperature: find(library, c"nvmlDeviceGetTemperature"),
                    shutdown: None,
                };
                if init?() != 0 { return None; }
                card.shutdown = find(library, c"nvmlShutdown");
                (by_index?(0, &mut card.device) == 0).then_some(card)
            }
        }

        pub(super) fn read(&self) -> Gpu {
            let number = |ask: &dyn Fn(*mut u32) -> Option<i32>| {
                let mut value = 0;
                (ask(&mut value) == Some(0)).then_some(value)
            };
            let (mut utilization, mut vram) = (Utilization::default(), Vram::default());
            vram.version = std::mem::size_of::<Vram>() as u32 | 2 << 24;
            // SAFETY: `device` came from the same library, and every pointer is to a value of the type it writes.
            unsafe {
                Gpu {
                    util_pct: self.utilization.filter(|ask| ask(self.device, &mut utilization) == 0).map(|_| utilization.gpu),
                    vram_mb: self.vram.filter(|ask| ask(self.device, &mut vram) == 0).map(|_| (vram.used / MB, vram.total / MB)),
                    core_mhz: number(&|value| self.clock.map(|ask| ask(self.device, 0, value))),
                    memory_mhz: number(&|value| self.clock.map(|ask| ask(self.device, 2, value))),
                    power_w: number(&|value| self.power.map(|ask| ask(self.device, value))).map(|milliwatts| (milliwatts + 500) / 1000),
                    temp_c: number(&|value| self.temperature.map(|ask| ask(self.device, 0, value))),
                }
            }
        }
    }

    impl Drop for Card {
        fn drop(&mut self) {
            if let Some(shutdown) = self.shutdown { unsafe { shutdown() }; }
        }
    }
}

#[cfg(not(windows))]
mod sys {
    pub(super) struct Card;
    impl Card {
        pub(super) fn open() -> Option<Self> { None }
        pub(super) fn read(&self) -> super::Gpu { super::Gpu::default() }
    }
    pub(super) fn ticks() -> Option<i64> { None }
    pub(super) fn process_mb(_: u32) -> Option<(u64, u64)> { None }
    pub(super) fn system_mb() -> Option<(u64, u64)> { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memguard::ProcInfo;

    #[test]
    fn a_row_has_all_columns_and_empty_ones_for_missing_values() {
        let columns = HEADER.split(',').count();
        let full = Gpu { util_pct: Some(65), vram_mb: Some((6741, 16303)), core_mhz: Some(3142), memory_mhz: Some(15501), power_w: Some(106), temp_c: Some(41) };
        let line = row(Some((42, 11275, 19192)), Some((40181, 32516)), &full, &background::Reading { cpu: Some(3.04), gpu: None, programs: Vec::new() });
        assert_eq!(line.split(',').count(), columns, "{line}");
        assert!(line.ends_with(",42,11275,19192,40181,32516,65,6741,16303,3142,15501,106,41,3.0,"), "{line}");
        let empty = row(None, None, &Gpu::default(), &background::Reading::default());
        assert_eq!(empty.split(',').count(), columns, "{empty}");
        assert!(empty.ends_with(&",".repeat(13)), "{empty}");
    }

    #[test]
    fn only_what_the_runner_started_counts() {
        let process = |pid, parent_pid| ProcInfo { pid, parent_pid, name: String::new() };
        let all = [process(1, 0), process(10, 1), process(11, 10), process(12, 11), process(20, 1), process(10, 12)];
        assert_eq!(below(&all, 10), [11, 12]);
        assert!(below(&all, 20).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_running_program_is_read_until_the_stop() {
        let dir = crate::build_repairs::ScratchFolder::new("flightload").unwrap();
        let mut child = std::process::Command::new("ping.exe").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        // This test is the parent of the ping, so the ping is what it started.
        let sampler = Sampler::start(std::process::id(), &dir.0).unwrap();
        std::thread::sleep(Duration::from_millis(4000));
        sampler.stop();
        let _ = child.kill();
        let _ = child.wait();
        let text = fs::read_to_string(dir.0.join(FILE)).unwrap();
        let rows: Vec<Vec<&str>> = text.lines().skip(1).map(|line| line.split(',').collect()).collect();
        assert!(rows.len() >= 2, "{text}");
        for row in &rows {
            for column in [0, 1, 2, 3, 5, 6] { assert!(row[column].parse::<u64>().is_ok_and(|value| value > 0), "column {column}: {text}"); }
        }
        assert!(rows[1][0].parse::<u64>().unwrap() > rows[0][0].parse::<u64>().unwrap());
    }

    /// Prints the readings, to compare them with nvidia-smi: `cargo test the_card_says -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_card_says() { println!("{:?}", sys::Card::open().map(|card| card.read())); }
}
