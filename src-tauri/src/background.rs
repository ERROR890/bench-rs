//! What other programs do to the PC during a flight: their share of the processor and of the graphics card. `flight_load`
//! reads it once per second into the flight's `load.csv`, and `flight_points` judges it for each zone.
//!
//! Meridian, everything it started, and the parts of Windows that work for the game itself are not "other programs".
//! The names of the programs go into a file of their own, which stays out of the results ZIP.
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Names of the programs that were busy, beside `load.csv`. It never goes into a ZIP.
pub(crate) const NAMES_FILE: &str = "other-programs.csv";
/// Percent of the whole processor, and of the busiest engine of the graphics card.
pub(crate) const LIMIT_CPU: f64 = 10.0;
pub(crate) const LIMIT_GPU: f64 = 10.0;
/// So many readings over a limit in a row, one per second. A shorter load is a spike and does not count.
pub(crate) const SUSTAINED: usize = 5;

/// Windows does these for the game: memory, disk and drivers in `System`, its picture in `dwm`.
const WORKS_FOR_THE_GAME: [&str; 4] = ["system", "memory compression", "registry", "dwm.exe"];

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Program {
    pub(crate) name: String,
    pub(crate) cpu: f64,
    pub(crate) gpu: f64,
}

/// One reading. A value that could not be read is `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reading {
    pub(crate) cpu: Option<f64>,
    pub(crate) gpu: Option<f64>,
    /// The busiest first.
    pub(crate) programs: Vec<Program>,
}

impl Reading {
    pub(crate) fn over(&self) -> bool { over(self.cpu, self.gpu) }
}

pub(crate) fn over(cpu: Option<f64>, gpu: Option<f64>) -> bool {
    cpu.is_some_and(|cpu| cpu >= LIMIT_CPU) || gpu.is_some_and(|gpu| gpu >= LIMIT_GPU)
}

/// A process with its processor time since it started, in units of 100 ns.
#[derive(Clone, Debug, PartialEq)]
struct Process { pid: u32, parent: u32, created: i64, busy: i64, name: String }

/// How much an engine of a graphics card worked for a process, in percent.
#[derive(Clone, Debug, PartialEq)]
struct Engine { pid: u32, card: String, engine: String, percent: f64 }

/// Processor time by number and start of a process: Windows gives out old numbers again.
type Times = HashMap<(u32, i64), i64>;

pub(crate) struct Watch {
    before: Option<(Instant, Times)>,
    engines: Option<sys::Engines>,
}

impl Watch {
    pub(crate) fn new() -> Self { Self { before: None, engines: sys::Engines::open() } }

    /// The load since the last call. The first call only starts the clock and gives nothing.
    pub(crate) fn read(&mut self) -> Reading {
        let processes = sys::processes();
        let engines = self.engines.as_mut().and_then(sys::Engines::read);
        let now = Instant::now();
        let times: Times = processes.iter().map(|process| ((process.pid, process.created), process.busy)).collect();
        let before = self.before.replace((now, times));
        let Some((then, before)) = before.filter(|(_, times)| !times.is_empty() && !processes.is_empty()) else { return Reading::default() };
        let cores = std::thread::available_parallelism().map_or(1, usize::from) as f64;
        let whole = now.duration_since(then).as_secs_f64() * 1e7 * cores;
        if whole <= 0.0 { return Reading::default(); }
        judge(&processes, &before, engines.as_deref(), whole, std::process::id())
    }
}

/// `whole` is the time that all cores together had. A process that is not in `before` started since then.
fn judge(processes: &[Process], before: &Times, engines: Option<&[Engine]>, whole: f64, own: u32) -> Reading {
    let ours = ours(processes, own);
    let others: Vec<&Process> = processes.iter()
        .filter(|process| process.pid != 0 && !ours.contains(&process.pid) && !WORKS_FOR_THE_GAME.contains(&process.name.to_ascii_lowercase().as_str())).collect();
    let mut programs: HashMap<&str, Program> = HashMap::new();
    let mut cpu = 0.0;
    for process in &others {
        let used = process.busy - before.get(&(process.pid, process.created)).copied().unwrap_or(0);
        let percent = used.max(0) as f64 / whole * 100.0;
        cpu += percent;
        programs.entry(&process.name).or_insert_with(|| Program { name: process.name.clone(), cpu: 0.0, gpu: 0.0 }).cpu += percent;
    }
    let gpu = engines.map(|engines| {
        // A PC can have two cards. Only the one that the game uses matters; without a game, all of them.
        let mut cards: HashMap<&str, f64> = HashMap::new();
        for engine in engines.iter().filter(|engine| ours.contains(&engine.pid)) { *cards.entry(&engine.card).or_default() += engine.percent; }
        let card = cards.into_iter().filter(|(_, percent)| *percent > 1.0).max_by(|a, b| a.1.total_cmp(&b.1)).map(|(card, _)| card);
        let names: HashMap<u32, &str> = others.iter().map(|process| (process.pid, process.name.as_str())).collect();
        let mut busy: HashMap<(&str, &str), f64> = HashMap::new();
        for engine in engines.iter().filter(|engine| card.is_none_or(|card| card == engine.card)) {
            let Some(name) = names.get(&engine.pid) else { continue };
            *busy.entry((&engine.card, &engine.engine)).or_default() += engine.percent;
            if let Some(program) = programs.get_mut(name) { program.gpu = program.gpu.max(engine.percent); }
        }
        busy.into_values().fold(0.0, f64::max).min(100.0)
    });
    let mut programs: Vec<Program> = programs.into_values().filter(|program| program.cpu >= 1.0 || program.gpu >= 1.0).collect();
    programs.sort_by(|a, b| b.cpu.max(b.gpu).total_cmp(&a.cpu.max(a.gpu)).then_with(|| a.name.cmp(&b.name)));
    Reading { cpu: Some(cpu.min(100.0)), gpu, programs }
}

/// Meridian and everything it started. A parent has to be older than its child: Windows gives out old numbers again.
fn ours(processes: &[Process], own: u32) -> HashSet<u32> {
    let mut found = HashSet::from([own]);
    let mut open: Vec<(u32, i64)> = processes.iter().filter(|process| process.pid == own).map(|process| (process.pid, process.created)).collect();
    while let Some((parent, created)) = open.pop() {
        for process in processes.iter().filter(|process| process.parent == parent && process.created >= created) {
            if found.insert(process.pid) { open.push((process.pid, process.created)); }
        }
    }
    found
}

/// The programs in words, for a person who has to close them. Parts of Windows cannot be closed, so they share one name.
pub(crate) fn names(programs: &[Program]) -> Vec<String> {
    const WINDOWS: [&str; 12] = ["msmpeng.exe", "mpdefendercoreservice.exe", "nissrv.exe", "mpcmdrun.exe", "svchost.exe", "searchindexer.exe", "csrss.exe", "services.exe",
        "tiworker.exe", "trustedinstaller.exe", "wmiprvse.exe", "audiodg.exe"];
    let mut names = Vec::new();
    for program in programs {
        let name = if WINDOWS.contains(&program.name.to_ascii_lowercase().as_str()) { "Windows itself".to_string() } else { program.name.clone() };
        if !names.contains(&name) { names.push(name); }
    }
    names
}

/// Before a flight: what to close, or nothing when the PC is quiet. Takes about three seconds.
pub(crate) fn warning_before_a_flight() -> Option<String> {
    let mut watch = Watch::new();
    watch.read();
    std::thread::sleep(Duration::from_secs(3));
    warning(&watch.read())
}

/// How long a flight waits for a quiet PC at most.
pub(crate) const PATIENCE: Duration = Duration::from_secs(600);
/// Time between two readings, and how many have to be quiet one after the other.
const EVERY: Duration = Duration::from_secs(3);
const QUIET: u32 = 4;

#[derive(Debug, PartialEq)]
pub(crate) enum Waited { Quiet, StillBusy, Cancelled }

/// What gives the load of other programs.
pub(crate) trait Load { fn load(&mut self) -> Reading; }

impl Load for Watch { fn load(&mut self) -> Reading { self.read() } }

/// Reads the load until it is quiet. `say` hears once a minute what still runs. A PC whose load cannot be read is not waited for.
pub(crate) fn wait_until_idle(watch: &mut impl Load, cancelled: impl Fn() -> bool, say: impl Fn(&str), sleep: impl Fn(Duration)) -> Waited {
    let (mut quiet, mut told) = (0, None);
    watch.load();
    for turn in 1..=(PATIENCE.as_secs() / EVERY.as_secs()) {
        if cancelled() { return Waited::Cancelled; }
        sleep(EVERY);
        let reading = watch.load();
        match warning(&reading) {
            None => quiet += 1,
            Some(busy) => {
                quiet = 0;
                if told.is_none_or(|told| turn - told >= 60 / EVERY.as_secs()) { say(&busy); told = Some(turn); }
            }
        }
        if quiet >= QUIET || reading.cpu.is_none() { return Waited::Quiet; }
    }
    Waited::StillBusy
}

fn warning(reading: &Reading) -> Option<String> {
    if !reading.over() { return None; }
    let mut names = names(&reading.programs);
    names.truncate(3);
    let who = if names.is_empty() { String::new() } else { format!(" The busiest: {}.", names.join(", ")) };
    let load: Vec<String> = [(reading.cpu, "processor"), (reading.gpu, "graphics card")].into_iter()
        .filter_map(|(percent, part)| percent.map(|percent| format!("{percent:.0}% of the {part}"))).collect();
    Some(format!("Other programs use {}.{who} Close them, or the result can be marked.", load.join(" and ")))
}

/// "pid_4242_luid_0x00000000_0x0000C5E3_phys_0_eng_0_engtype_3D": the process, the card and its engine.
fn engine_of(instance: &str, percent: f64) -> Option<Engine> {
    let rest = instance.strip_prefix("pid_")?;
    let (pid, rest) = rest.split_once("_luid_")?;
    let (card, engine) = rest.split_once("_eng_")?;
    Some(Engine { pid: pid.parse().ok()?, card: card.to_string(), engine: engine.to_string(), percent })
}

#[cfg(windows)]
mod sys {
    use super::{Engine, Process};
    use std::ffi::c_void;

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    const PDH_MORE_DATA: u32 = 0x8000_07D2;
    const PDH_FMT_DOUBLE: u32 = 0x200;

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut c_void, size: u32, needed: *mut u32) -> i32;
    }

    #[link(name = "pdh")]
    extern "system" {
        fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut *mut c_void) -> u32;
        fn PdhAddEnglishCounterW(query: *mut c_void, path: *const u16, user: usize, counter: *mut *mut c_void) -> u32;
        fn PdhCollectQueryData(query: *mut c_void) -> u32;
        fn PdhGetFormattedCounterArrayW(counter: *mut c_void, format: u32, size: *mut u32, count: *mut u32, items: *mut Item) -> u32;
        fn PdhCloseQuery(query: *mut c_void) -> u32;
    }

    /// The start of SYSTEM_PROCESS_INFORMATION on 64-bit Windows.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Entry {
        next: u32,
        threads: u32,
        private_working_set: i64,
        hard_faults: u32,
        most_threads: u32,
        cycles: u64,
        created: i64,
        user: i64,
        kernel: i64,
        name_bytes: u16,
        name_room: u16,
        name: *const u16,
        priority: i32,
        pid: usize,
        parent: usize,
    }

    /// PDH_FMT_COUNTERVALUE_ITEM_W with a double.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Item { name: *const u16, status: u32, value: f64 }

    /// All processes from one question to Windows. It needs no rights on them, so services count too.
    pub(super) fn processes() -> Vec<Process> {
        let mut room = vec![0u64; 64 * 1024];
        for _ in 0..6 {
            let mut needed = 0;
            let size = (room.len() * 8) as u32;
            // SAFETY: Windows writes at most `size` bytes into `room`.
            let status = unsafe { NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, room.as_mut_ptr().cast(), size, &mut needed) };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                room = vec![0u64; needed.max(size) as usize / 8 + 16 * 1024];
                continue;
            }
            if status < 0 { return Vec::new(); }
            // SAFETY: `room` is what Windows just wrote.
            return unsafe { parse(&room) };
        }
        Vec::new()
    }

    /// SAFETY: `room` must hold the answer of Windows. The names point into it.
    unsafe fn parse(room: &[u64]) -> Vec<Process> {
        let base = room.as_ptr().cast::<u8>();
        let bytes = std::mem::size_of_val(room);
        let mut found = Vec::new();
        let mut at = 0;
        while at + std::mem::size_of::<Entry>() <= bytes {
            let entry = base.add(at).cast::<Entry>().read_unaligned();
            let name = if entry.name.is_null() { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(entry.name, entry.name_bytes as usize / 2)) };
            found.push(Process { pid: entry.pid as u32, parent: entry.parent as u32, created: entry.created, busy: entry.user + entry.kernel, name });
            if entry.next == 0 { break; }
            at += entry.next as usize;
        }
        found
    }

    /// Windows' own counter for the engines of all graphics cards, the one behind the Task Manager.
    pub(super) struct Engines { query: *mut c_void, counter: *mut c_void, ready: bool }

    impl Engines {
        pub(super) fn open() -> Option<Self> {
            let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage\0".encode_utf16().collect();
            let (mut query, mut counter) = (std::ptr::null_mut(), std::ptr::null_mut());
            // SAFETY: both pointers are written before they are used, and `path` ends with a zero.
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 { return None; }
                let engines = Self { query, counter, ready: false };
                if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 { return None; }
                let mut engines = engines;
                engines.counter = counter;
                Some(engines)
            }
        }

        /// The first answer has nothing to compare with.
        pub(super) fn read(&mut self) -> Option<Vec<Engine>> {
            // SAFETY: the query is open until the drop. The names point into `room`, which lives longer than they do.
            unsafe {
                if PdhCollectQueryData(self.query) != 0 { return None; }
                if !std::mem::replace(&mut self.ready, true) { return None; }
                let (mut size, mut count) = (0, 0);
                let mut room: Vec<Item> = Vec::new();
                for _ in 0..4 {
                    let target = if room.is_empty() { std::ptr::null_mut() } else { room.as_mut_ptr() };
                    match PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, target) {
                        0 => {
                            return Some(room.iter().take(count as usize).filter(|item| item.status <= 1 && !item.name.is_null()).filter_map(|item| {
                                let length = (0..512).take_while(|at| *item.name.add(*at) != 0).count();
                                super::engine_of(&String::from_utf16_lossy(std::slice::from_raw_parts(item.name, length)), item.value)
                            }).collect());
                        }
                        PDH_MORE_DATA => room = vec![Item { name: std::ptr::null(), status: 0, value: 0.0 }; size as usize / std::mem::size_of::<Item>() + 1],
                        _ => return None,
                    }
                }
                None
            }
        }
    }

    impl Drop for Engines {
        fn drop(&mut self) { unsafe { PdhCloseQuery(self.query); } }
    }
}

#[cfg(not(windows))]
mod sys {
    pub(super) struct Engines;
    impl Engines {
        pub(super) fn open() -> Option<Self> { None }
        pub(super) fn read(&mut self) -> Option<Vec<super::Engine>> { None }
    }
    pub(super) fn processes() -> Vec<super::Process> { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, name: &str, busy: i64) -> Process { Process { pid, parent, created: pid as i64, busy, name: name.into() } }

    #[test]
    fn only_other_programs_count() {
        let processes = [process(0, 0, "", 900), process(4, 0, "System", 100), process(10, 1, "Meridian.exe", 50), process(11, 10, "meridian-runner.exe", 10),
            process(12, 11, "larp.exe", 500), process(20, 1, "chrome.exe", 80), process(21, 20, "chrome.exe", 60), process(22, 1, "dwm.exe", 40), process(23, 1, "quiet.exe", 7)];
        let before = HashMap::from([((20, 20), 20), ((23, 23), 7)]);
        let engine = |pid, card: &str, engine: &str, percent| Engine { pid, card: card.into(), engine: engine.into(), percent };
        let engines = [engine(12, "a", "3D", 90.0), engine(20, "a", "3D", 6.0), engine(21, "a", "3D", 5.0), engine(21, "a", "Copy", 9.0), engine(20, "b", "3D", 70.0), engine(22, "a", "3D", 30.0)];
        let reading = judge(&processes, &before, Some(&engines), 1000.0, 10);
        assert_eq!((reading.cpu, reading.gpu), (Some(12.0), Some(11.0)), "60 and 60 of 1000, and 6 + 5 on the card of the game");
        assert_eq!(reading.programs, [Program { name: "chrome.exe".into(), cpu: 12.0, gpu: 9.0 }]);
        assert!(reading.over());
        // Without the graphics card's counters the processor still counts.
        let reading = judge(&processes, &before, None, 100_000.0, 10);
        assert_eq!((reading.gpu, reading.over()), (None, false));
        assert!(!Reading::default().over());
    }

    struct Told(std::vec::IntoIter<Reading>);
    impl Load for Told { fn load(&mut self) -> Reading { self.0.next().unwrap_or_else(|| Reading { cpu: Some(50.0), gpu: None, programs: Vec::new() }) } }

    #[test]
    fn a_flight_waits_for_some_quiet_seconds() {
        let load = |cpu: f64| Reading { cpu: Some(cpu), gpu: Some(0.0), programs: Vec::new() };
        let wait = |loads: Vec<Reading>, cancelled: bool| {
            let (slept, said) = (std::cell::Cell::new(Duration::ZERO), std::cell::Cell::new(0));
            let waited = wait_until_idle(&mut Told(loads.into_iter()), || cancelled, |_| said.set(said.get() + 1), |time| slept.set(slept.get() + time));
            (waited, slept.get().as_secs(), said.get())
        };
        // The first reading only starts the clock.
        assert_eq!(wait([0.0, 0.0, 0.0, 0.0, 0.0].map(load).to_vec(), false), (Waited::Quiet, 12, 0));
        assert_eq!(wait([0.0, 0.0, 0.0, 0.0, 60.0, 0.0, 0.0, 0.0, 0.0].map(load).to_vec(), false), (Waited::Quiet, 24, 1), "a busy moment starts the count again");
        assert_eq!(wait(Vec::new(), false), (Waited::StillBusy, PATIENCE.as_secs(), 10), "one line a minute");
        assert_eq!(wait(Vec::new(), true), (Waited::Cancelled, 0, 0));
        assert_eq!(wait(vec![Reading::default(), Reading::default()], false).0, Waited::Quiet, "a load that cannot be read is not waited for");
    }

    #[test]
    fn a_process_with_a_reused_parent_number_is_not_ours() {
        let mut stranger = process(5, 10, "old.exe", 0);
        stranger.created = 1;
        assert_eq!(ours(&[process(10, 1, "Meridian.exe", 0), process(11, 10, "a", 0), process(12, 11, "b", 0), stranger], 10), HashSet::from([10, 11, 12]));
    }

    #[test]
    fn the_warning_names_what_to_close() {
        let program = |name: &str| Program { name: name.into(), cpu: 5.0, gpu: 0.0 };
        let loud = Reading { cpu: Some(15.4), gpu: None, programs: vec![program("chrome.exe"), program("MsMpEng.exe"), program("svchost.exe"), program("obs64.exe"), program("x.exe")] };
        assert_eq!(warning(&loud).unwrap(), "Other programs use 15% of the processor. The busiest: chrome.exe, Windows itself, obs64.exe. Close them, or the result can be marked.");
        assert_eq!(warning(&Reading { cpu: Some(9.9), gpu: Some(9.9), programs: Vec::new() }), None);
    }

    #[test]
    fn an_engine_is_read_from_its_name() {
        let engine = engine_of("pid_4242_luid_0x00000000_0x0000C5E3_phys_0_eng_3_engtype_VideoDecode", 4.5).unwrap();
        assert_eq!((engine.pid, engine.card.as_str(), engine.engine.as_str()), (4242, "0x00000000_0x0000C5E3_phys_0", "3_engtype_VideoDecode"));
        assert_eq!(engine_of("_Total", 1.0), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_lists_its_processes_with_names_parents_and_times() {
        let mut child = std::process::Command::new("ping.exe").args(["-n", "20", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let all = sys::processes();
        let ping = all.iter().find(|process| process.pid == child.id()).cloned();
        let _ = child.kill();
        let _ = child.wait();
        let ping = ping.unwrap();
        assert_eq!((ping.name.to_ascii_lowercase().as_str(), ping.parent), ("ping.exe", std::process::id()));
        assert!(all.iter().any(|process| process.pid == 4 && process.name == "System" && process.busy > 0));
        assert!(ours(&all, std::process::id()).contains(&ping.pid));
    }

    /// Prints ten readings and what they cost: `cargo test other_programs_now -- --ignored --nocapture`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn other_programs_now() {
        let mut watch = Watch::new();
        for _ in 0..11 {
            let begin = Instant::now();
            let reading = watch.read();
            println!("{:.1} ms, cpu {:?}, gpu {:?}, {:?}", begin.elapsed().as_secs_f64() * 1000.0, reading.cpu, reading.gpu, reading.programs.iter().take(4).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
