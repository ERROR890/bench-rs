//! The CPU and GPU load of the PC, once a second, from before the launch to the end of the flight: load.jsonl. Other
//! programs must leave the PC to the game, so their load decides whether a flight can start and whether a pass counts.
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Value};

use super::counters::{GpuCounters, ProcessTimes};
use super::rules::{IDLE_TIMEOUT, LOAD_SILENCE, MAX_BACKGROUND_CPU, MAX_BACKGROUND_GPU};
use super::sample::{CpuLoad, CpuRow, GpuRow};
use super::{pynum, Failure, Outcome};

const INTERVAL: Duration = Duration::from_millis(1000);
/// Windows can take long to start its counters the first time after a boot.
const FIRST_SAMPLE: Duration = Duration::from_secs(60);
const STARTUP_SAMPLE: Duration = Duration::from_secs(300);
/// The game's own load on another GPU before that one takes over as its GPU, so a moment when its GPU idles does not
/// move the choice to the GPU of the display.
const RENDER_SWITCH_PERCENT: i64 = 10;

/// Windows' own work. From the launch on it is work for the game, so it is logged apart and left out of the background.
const WINDOWS_CPU: [(&str, &str); 3] = [("windows_system_cpu_percent", "System"),
    ("windows_memory_compression_cpu_percent", "Memory Compression"), ("windows_dwm_cpu_percent", "dwm")];

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Phase { Preflight, Startup, Capture }

impl Phase {
    fn name(self) -> &'static str {
        match self { Phase::Preflight => "preflight", Phase::Startup => "startup", Phase::Capture => "capture" }
    }
}

struct Reading {
    qpc_ns: i64,
    cpu: Vec<CpuRow>,
    gpu: Vec<GpuRow>,
}

/// Sends the load of every second until nobody listens. An error of the counters goes to `errors` and ends it.
fn read_counters(rows: Sender<Reading>, errors: &mut File) {
    let run = || -> Result<(), String> {
        let (mut times, mut gpu, mut load) = (ProcessTimes::default(), GpuCounters::open()?, CpuLoad::default());
        loop {
            // Load is a difference between two readings: the first one gives none.
            let (at, processes) = times.read()?;
            let cpu = load.next(at, processes);
            let gpu = gpu.read()?;
            if let Some(cpu) = cpu { if rows.send(Reading { qpc_ns: super::qpc_ns(), cpu, gpu }).is_err() { return Ok(()); } }
            std::thread::sleep(INTERVAL);
        }
    };
    if let Err(error) = run() { let _ = writeln!(errors, "{error}"); }
}

/// The GPU of a GPU Engine counter, `luid_0x00000000_0x000142db` in `luid_0x00000000_0x000142DB_phys_0_eng_0_engtype_3D`;
/// empty when the name has none.
fn adapter_of(engine: &str) -> String {
    static LUID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(luid_0x[0-9a-fA-F]+_0x[0-9a-fA-F]+)_").expect("a valid pattern"));
    LUID.captures(engine).map(|found| found[1].to_ascii_lowercase()).unwrap_or_default()
}

/// Counts by name, in the order the names came.
type Counts = Vec<(String, i64)>;

fn slot<'a>(counts: &'a mut Counts, name: &str) -> &'a mut i64 {
    let at = counts.iter().position(|(known, _)| known == name).unwrap_or_else(|| { counts.push((name.to_string(), 0)); counts.len() - 1 });
    &mut counts[at].1
}

/// The game's GPU after one sample: the one with the game's busiest engine. Without a single busiest one (no load, or a
/// tie) the current choice stays, and a known GPU gives way only to one that carries enough of the game's load.
fn render_adapter_of(game: &Counts, current: Option<String>) -> Option<String> {
    let Some(top) = game.iter().map(|(_, value)| *value).max() else { return current };
    let mut busiest = game.iter().filter(|(_, value)| *value == top);
    match (busiest.next(), busiest.next()) {
        (Some((adapter, _)), None) if current.is_none() || current.as_ref() == Some(adapter) || top >= RENDER_SWITCH_PERCENT => Some(adapter.clone()),
        _ => current,
    }
}

/// One line of load.jsonl. `own` is this process; `game` are the processes of the game: they are what is measured, and
/// their GPU is the game's.
fn judge(reading: &Reading, phase: Phase, own: u32, game: &[u32], processors: f64, render_adapter: &mut Option<String>) -> Value {
    let excluded = |pid: u32| pid == own || game.contains(&pid);
    let mut others: Vec<&CpuRow> = reading.cpu.iter().filter(|row| !excluded(row.pid)).collect();
    let mut cpu = pynum::sum(others.iter().map(|row| row.percent)) / processors;
    let windows = WINDOWS_CPU.map(|(field, name)| {
        let rows: Vec<f64> = reading.cpu.iter().filter(|row| row.name.split('#').next() == Some(name)).map(|row| row.percent).collect();
        // Idle is 0; without a counter it is unknown.
        (field, (!rows.is_empty()).then(|| pynum::sum(rows) / processors))
    });
    if phase != Phase::Preflight { cpu = (cpu - windows.iter().filter_map(|(_, share)| *share).sum::<f64>()).max(0.0); }

    let (mut engines, mut processes, mut game_3d, mut game_other) = (Counts::new(), Counts::new(), Counts::new(), Counts::new());
    let mut invalid = 0;
    for row in &reading.gpu {
        let Some((pid, engine)) = row.name.strip_prefix("pid_").and_then(|rest| rest.split_once('_')) else { continue };
        let Ok(id) = pid.parse::<u32>() else { continue };
        if engine.is_empty() { continue; }
        let adapter = adapter_of(engine);
        // Only a recognized GPU with load identifies the game's GPU.
        if game.contains(&id) && !adapter.is_empty() && (1..=100).contains(&row.percent) {
            let load = slot(if engine.ends_with("_engtype_3D") { &mut game_3d } else { &mut game_other }, &adapter);
            *load = (*load).max(row.percent);
        }
        if excluded(id) { continue; }
        if !(0..=100).contains(&row.percent) { invalid += 1; continue; }
        *slot(&mut engines, engine) += row.percent;
        let load = slot(&mut processes, pid);
        *load = (*load).max(row.percent);
    }
    // On hybrid laptops the display hangs off another GPU, and the compositor copies each of the game's frames there.
    // That does not compete with the game: only the GPU it renders on counts, once it is known.
    *render_adapter = render_adapter_of(if game_3d.is_empty() { &game_other } else { &game_3d }, render_adapter.take());
    let (mut busiest, mut elsewhere) = (0, 0);
    for (engine, value) in &engines {
        let adapter = adapter_of(engine);
        // An engine without a recognized LUID could be on the game's GPU: it counts.
        let counts = render_adapter.as_ref().is_none_or(|chosen| adapter.is_empty() || adapter == *chosen);
        let most = if counts { &mut busiest } else { &mut elsewhere };
        *most = (*most).max(*value);
    }
    others.sort_by(|a, b| b.percent.total_cmp(&a.percent));
    processes.sort_by_key(|(_, value)| std::cmp::Reverse(*value));
    let mut entry = json!({
        "qpc_ns": reading.qpc_ns,
        "phase": phase.name(),
        "overloaded": cpu > MAX_BACKGROUND_CPU || busiest > MAX_BACKGROUND_GPU,
        "background_cpu_percent": cpu,
        "background_gpu_busiest_engine_percent": busiest,
        "background_gpu_other_adapters_percent": elsewhere,
        "render_adapter": render_adapter,
        "invalid_gpu_counters": invalid,
        "top_cpu": others.iter().take(5).map(|row| json!({"IDProcess": row.pid, "Name": row.name, "PercentProcessorTime": row.percent})).collect::<Vec<_>>(),
        "top_gpu": processes.iter().take(5).collect::<Vec<_>>(),
    });
    for (field, share) in windows { entry[field] = json!(share); }
    if !game.is_empty() { entry["game_pids"] = json!(game); }
    entry
}

pub(super) struct LoadMonitor {
    rows: Receiver<Reading>,
    log: File,
    last_row: Instant,
    started: bool,
    processors: f64,
    /// The GPU the game renders on, once one sample identified it.
    render_adapter: Option<String>,
}

impl LoadMonitor {
    /// Starts to read the counters. The lines go to `log`, an error of the counters to `errors`.
    pub(super) fn start(log: &Path, errors: &Path) -> Outcome<Self> {
        let cannot = |path: &Path, err: std::io::Error| Failure::new("run_invalid", format!("Cannot write {}: {err}", path.display()));
        let mut errors = File::create(errors).map_err(|err| cannot(errors, err))?;
        let log = File::create(log).map_err(|err| cannot(log, err))?;
        let (sender, rows) = channel();
        std::thread::Builder::new().name("load".into()).spawn(move || read_counters(sender, &mut errors))
            .map_err(|err| Failure::new("tooling", format!("Cannot start the load counters: {err}")))?;
        Ok(Self { rows, log, last_row: Instant::now(), started: false, processors: super::processors(), render_adapter: None })
    }

    /// The next load sample, or None when there is none within `wait`, so that the caller can look at the game in the
    /// meantime. Fails when the counters have been silent for too long, except during a flight: its passes are marked.
    pub(super) fn sample(&mut self, phase: Phase, game: &[u32], wait: Duration) -> Outcome<Option<Value>> {
        let patience = match phase { Phase::Startup => STARTUP_SAMPLE, _ if self.started => Duration::from_secs(LOAD_SILENCE), _ => FIRST_SAMPLE };
        let reading = match self.rows.recv_timeout(wait) {
            Ok(reading) => reading,
            Err(RecvTimeoutError::Timeout) if phase == Phase::Capture || self.last_row.elapsed() < patience => return Ok(None),
            Err(RecvTimeoutError::Timeout) => return Err(Failure::new("tooling", "Windows load counters stopped responding")),
            Err(RecvTimeoutError::Disconnected) if phase == Phase::Capture => {
                std::thread::sleep(wait);
                return Ok(None);
            }
            Err(RecvTimeoutError::Disconnected) => return Err(Failure::new("tooling", "Windows load counters unavailable; see load.stderr.log")),
        };
        self.last_row = Instant::now();
        self.started = true;
        let entry = judge(&reading, phase, std::process::id(), game, self.processors, &mut self.render_adapter);
        writeln!(self.log, "{entry}").map_err(|err| Failure::new("run_invalid", format!("Cannot write load.jsonl: {err}")))?;
        Ok(Some(entry))
    }

    /// Waits for two quiet samples in a row.
    pub(super) fn wait_for_idle(&mut self) -> Outcome<()> {
        let mut deadline: Option<Instant> = None;
        let mut quiet = 0;
        while deadline.is_none_or(|deadline| Instant::now() < deadline) {
            let Some(entry) = self.sample(Phase::Preflight, &[], INTERVAL)? else { continue };
            // Starting the counters does not count as waiting for the PC to be idle.
            deadline.get_or_insert_with(|| Instant::now() + Duration::from_secs(IDLE_TIMEOUT));
            quiet = if entry["overloaded"] == true { 0 } else { quiet + 1 };
            if quiet >= 2 { return Ok(()); }
        }
        Err(Failure::new("host_busy", "Background CPU/GPU load stayed above limits; see load.jsonl"))
    }

    /// Puts the end of load.jsonl on the disk.
    pub(super) fn finish(self) -> std::io::Result<()> { self.log.sync_all() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_repairs::ScratchFolder;

    const GAME: u32 = 4242;
    const OWN: u32 = 1;

    fn cpu(rows: &[(u32, &str, f64)]) -> Vec<CpuRow> {
        rows.iter().map(|(pid, name, percent)| CpuRow { pid: *pid, name: name.to_string(), percent: *percent }).collect()
    }

    fn gpu(rows: &[(u32, u32, &str, i64)]) -> Vec<GpuRow> {
        rows.iter().map(|(pid, adapter, kind, percent)| GpuRow { name: format!("pid_{pid}_luid_0x00000000_0x{adapter:08X}_phys_0_eng_0_engtype_{kind}"), percent: *percent }).collect()
    }

    fn luid(adapter: u32) -> String { format!("luid_0x00000000_0x{adapter:08x}") }

    fn look(phase: Phase, cpu: Vec<CpuRow>, gpu: Vec<GpuRow>, chosen: &mut Option<String>) -> Value {
        judge(&Reading { qpc_ns: 5, cpu, gpu }, phase, OWN, if phase == Phase::Preflight { &[] } else { &[GAME] }, 2.0, chosen)
    }

    #[test]
    fn windows_own_work_counts_only_before_the_launch() {
        let rows = || cpu(&[(4, "System", 40.0), (9, "dwm", 0.0), (31, "MsMpEng", 10.0), (32, "MsMpEng#1", 6.0), (GAME, "game", 100.0), (OWN, "meridian-cli", 50.0)]);
        let before = look(Phase::Preflight, rows(), vec![], &mut None);
        assert_eq!((&before["background_cpu_percent"], &before["overloaded"]), (&json!(78.0), &json!(true)), "the game does not run yet");
        let after = look(Phase::Startup, rows(), vec![], &mut None);
        assert_eq!((&after["background_cpu_percent"], &after["overloaded"]), (&json!(8.0), &json!(false)));
        for entry in [&before, &after] {
            assert_eq!((&entry["windows_system_cpu_percent"], &entry["windows_dwm_cpu_percent"]), (&json!(20.0), &json!(0.0)));
            assert!(entry["windows_memory_compression_cpu_percent"].is_null(), "no counter is not the same as idle");
        }
        let names: Vec<&str> = after["top_cpu"].as_array().unwrap().iter().map(|row| row["Name"].as_str().unwrap()).collect();
        assert_eq!(names, ["System", "MsMpEng", "MsMpEng#1", "dwm"]);
        assert!(before["game_pids"].is_null());
        assert_eq!(after["game_pids"], json!([GAME]));
        // More of Windows' own work than there was load: never below zero.
        assert_eq!(look(Phase::Capture, cpu(&[(4, "System", 1.0)]), vec![], &mut None)["background_cpu_percent"], 0.0);
    }

    #[test]
    fn only_the_gpu_the_game_renders_on_counts() {
        let mut chosen = None;
        let entry = look(Phase::Capture, vec![], gpu(&[(9, 1, "3D", 60), (GAME, 2, "3D", 90), (GAME, 1, "Copy", 95), (9, 2, "3D", 20), (10, 2, "3D", 5)]), &mut chosen);
        assert_eq!((&entry["render_adapter"], &entry["background_gpu_busiest_engine_percent"], &entry["background_gpu_other_adapters_percent"]), (&json!(luid(2)), &json!(25), &json!(60)));
        assert_eq!((&entry["overloaded"], &entry["top_gpu"]), (&json!(false), &json!([["9", 60], ["10", 5]])));
        // An idle second, a tie or a little load elsewhere changes nothing; real load does.
        for (rows, now) in [(gpu(&[]), 2), (gpu(&[(GAME, 1, "3D", 9)]), 2), (gpu(&[(GAME, 1, "3D", 50), (GAME, 2, "3D", 50)]), 2), (gpu(&[(GAME, 1, "3D", 10)]), 1)] {
            assert_eq!(look(Phase::Capture, vec![], rows, &mut chosen)["render_adapter"], json!(luid(now)));
        }
        let entry = look(Phase::Preflight, vec![], gpu(&[(9, 1, "3D", 31)]), &mut None);
        assert_eq!((&entry["render_adapter"], &entry["overloaded"]), (&Value::Null, &json!(true)), "until it is known every GPU counts");
    }

    #[test]
    fn odd_counters_are_no_load() {
        let rows = vec![GpuRow { name: "pid_9_luid_odd_eng_0".into(), percent: 40 }, GpuRow { name: "pid_9_x".into(), percent: 1_000_000 }, GpuRow { name: "other".into(), percent: 99 }];
        let entry = look(Phase::Capture, vec![], rows, &mut Some(luid(2)));
        assert_eq!((&entry["background_gpu_busiest_engine_percent"], &entry["invalid_gpu_counters"]), (&json!(40), &json!(1)), "a name without a LUID counts");
        assert_eq!(adapter_of("luid_0x00000000_0x000142DB_phys_0"), "luid_0x00000000_0x000142db");
        assert_eq!((adapter_of("luid_0xZZ_0x1_phys"), adapter_of("phys_0")), (String::new(), String::new()));
    }

    /// The live counters of this PC, whatever its load.
    #[test]
    fn this_pc_is_sampled_once_a_second() {
        let dir = ScratchFolder::new("load-live").unwrap();
        std::fs::create_dir_all(&dir.0).unwrap();
        let (log, errors) = (dir.0.join("load.jsonl"), dir.0.join("load.stderr.log"));
        let mut monitor = LoadMonitor::start(&log, &errors).unwrap();
        let mut found = Vec::new();
        let started = Instant::now();
        while found.len() < 2 && started.elapsed() < FIRST_SAMPLE {
            match monitor.sample(Phase::Preflight, &[], INTERVAL) {
                Ok(sample) => found.extend(sample),
                // Windows without GPU counters says so.
                Err(failure) => { assert_eq!(failure.code, "tooling"); assert!(std::fs::metadata(&errors).unwrap().len() > 0); return; }
            }
        }
        monitor.finish().unwrap();
        let apart = found[1]["qpc_ns"].as_i64().unwrap() - found[0]["qpc_ns"].as_i64().unwrap();
        assert!((900_000_000..5_000_000_000).contains(&apart), "{apart}");
        assert!(found.iter().all(|entry| entry["windows_system_cpu_percent"].is_number()));
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().map(|line| serde_json::from_str::<Value>(line).unwrap()).collect::<Vec<_>>(), found);
        assert_eq!(std::fs::metadata(&errors).unwrap().len(), 0);
    }
}
