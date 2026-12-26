use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemGuardConfig {
    pub poll_ms: u64,
    pub hard_floor_mb: u64,
    pub soft_floor_mb: u64,
    pub soft_hold_ms: u64,
    /// Under the soft floor, a run stops at once when Windows has less than this left to hand out.
    pub commit_floor_mb: u64,
}

impl Default for MemGuardConfig {
    fn default() -> Self {
        Self {
            poll_ms: 500,
            hard_floor_mb: 500,
            soft_floor_mb: 1000,
            // Free RAM can dip for a few seconds and come back while Windows still has plenty to hand out.
            soft_hold_ms: 10_000,
            commit_floor_mb: 2048,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TripReason {
    HardFloor,
    SoftFloorHold,
    CommitFloor,
}

#[derive(Debug, Clone)]
pub struct Decider {
    cfg: MemGuardConfig,
    soft_since_ms: Option<u64>,
}

impl Decider {
    pub fn new(cfg: MemGuardConfig) -> Self {
        Self {
            cfg,
            soft_since_ms: None,
        }
    }

    pub fn observe(&mut self, free_mb: u64, commit_left_mb: u64, now_ms: u64) -> Option<TripReason> {
        if free_mb < self.cfg.hard_floor_mb {
            return Some(TripReason::HardFloor);
        }

        if free_mb >= self.cfg.soft_floor_mb {
            self.soft_since_ms = None;
            return None;
        }

        if commit_left_mb < self.cfg.commit_floor_mb {
            return Some(TripReason::CommitFloor);
        }

        match self.soft_since_ms {
            None => {
                self.soft_since_ms = Some(now_ms);
                if self.cfg.soft_hold_ms == 0 {
                    Some(TripReason::SoftFloorHold)
                } else {
                    None
                }
            }
            Some(since_ms) => {
                if now_ms.saturating_sub(since_ms) >= self.cfg.soft_hold_ms {
                    Some(TripReason::SoftFloorHold)
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KilledProc {
    pub pid: u32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemGuardReport {
    pub utc: String,
    pub reason: TripReason,
    pub free_mb: u64,
    pub commit_left_mb: u64,
    pub hard_floor_mb: u64,
    pub soft_floor_mb: u64,
    pub soft_hold_ms: u64,
    pub root_pid: u32,
    pub killed: Vec<KilledProc>,
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    pub type Handle = *mut c_void;

    pub const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    pub const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    pub const PROCESS_TERMINATE: u32 = 0x0001;

    #[repr(C)]
    pub struct MemoryStatusEx {
        pub dw_length: u32,
        pub dw_memory_load: u32,
        pub ull_total_phys: u64,
        pub ull_avail_phys: u64,
        pub ull_total_page_file: u64,
        pub ull_avail_page_file: u64,
        pub ull_total_virtual: u64,
        pub ull_avail_virtual: u64,
        pub ull_avail_extended_virtual: u64,
    }

    #[repr(C)]
    pub struct ProcessEntry32W {
        pub dw_size: u32,
        pub cnt_usage: u32,
        pub th32_process_id: u32,
        pub th32_default_heap_id: usize,
        pub th32_module_id: u32,
        pub cnt_threads: u32,
        pub th32_parent_process_id: u32,
        pub pc_pri_class_base: i32,
        pub dw_flags: u32,
        pub sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
        pub fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> Handle;
        pub fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        pub fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        pub fn OpenProcess(access: u32, inherit_handle: i32, process_id: u32) -> Handle;
        pub fn TerminateProcess(process: Handle, exit_code: u32) -> i32;
        pub fn CloseHandle(object: Handle) -> i32;
    }
}

/// Total and free RAM.
pub fn ram_mb() -> Option<(u64, u64)> {
    memory_mb().map(|(total, free, _)| (total, free))
}

/// Total RAM, free RAM and what Windows can still hand out (RAM plus page file).
#[cfg(windows)]
pub fn memory_mb() -> Option<(u64, u64, u64)> {
    unsafe {
        let mut status: win::MemoryStatusEx = std::mem::zeroed();
        status.dw_length = std::mem::size_of::<win::MemoryStatusEx>() as u32;
        if win::GlobalMemoryStatusEx(&mut status) == 0 {
            return None;
        }
        const MB: u64 = 1024 * 1024;
        Some((status.ull_total_phys / MB, status.ull_avail_phys / MB, status.ull_avail_page_file / MB))
    }
}

#[cfg(not(windows))]
pub fn memory_mb() -> Option<(u64, u64, u64)> {
    None
}

#[cfg(windows)]
pub fn process_snapshot() -> Vec<ProcInfo> {
    unsafe {
        let snapshot = win::CreateToolhelp32Snapshot(win::TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() || snapshot == win::INVALID_HANDLE_VALUE {
            return Vec::new();
        }

        let mut entry: win::ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<win::ProcessEntry32W>() as u32;

        let mut processes = Vec::new();
        if win::Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let name_len = entry
                    .sz_exe_file
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let name = String::from_utf16_lossy(&entry.sz_exe_file[..name_len]);
                processes.push(ProcInfo {
                    pid: entry.th32_process_id,
                    parent_pid: entry.th32_parent_process_id,
                    name,
                });

                entry.dw_size = std::mem::size_of::<win::ProcessEntry32W>() as u32;
                if win::Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }

        win::CloseHandle(snapshot);
        processes
    }
}

#[cfg(not(windows))]
pub fn process_snapshot() -> Vec<ProcInfo> {
    Vec::new()
}

#[cfg(windows)]
fn terminate_pid(pid: u32) -> bool {
    unsafe {
        let process = win::OpenProcess(win::PROCESS_TERMINATE, 0, pid);
        if process.is_null() || process == win::INVALID_HANDLE_VALUE {
            return false;
        }
        let terminated = win::TerminateProcess(process, 1) != 0;
        win::CloseHandle(process);
        terminated
    }
}

#[cfg(not(windows))]
fn terminate_pid(_pid: u32) -> bool {
    false
}

/// The game a kit is benching, from its `memguard.pid` ("pid name", written by scripts\bench.ps1). It can have
/// another name than the build's exe, which may only be its launcher. The name has to match too, so a pid that
/// Windows gave out again is left alone. The same rule as kit 4's scripts\memguard.ps1.
fn recorded_game(text: &str, snapshot: &[ProcInfo]) -> Option<u32> {
    let (pid, name) = text.lines().next()?.trim().split_once(' ')?;
    let pid: u32 = pid.parse().ok()?;
    snapshot.iter().any(|proc_info| proc_info.pid == pid && normalize_exe_name(&proc_info.name) == normalize_exe_name(name))
        .then_some(pid)
}

/// What to stop: the run's named programs with everything they started, and the recorded game with everything
/// it started, deepest first.
fn game_targets(snapshot: &[ProcInfo], root_pid: u32, game_names: &[String], recorded: Option<u32>) -> Vec<u32> {
    let mut targets = tree_targets(snapshot, root_pid, game_names);
    let mut game: Vec<u32> = recorded.into_iter().collect();
    let mut next = 0;
    while next < game.len() {
        let parent = game[next];
        for proc_info in snapshot.iter().filter(|proc_info| proc_info.parent_pid == parent) {
            if proc_info.pid != root_pid && !game.contains(&proc_info.pid) {
                game.push(proc_info.pid);
            }
        }
        next += 1;
    }
    for pid in game {
        if !targets.contains(&pid) {
            targets.insert(0, pid);
        }
    }
    targets
}

fn normalize_exe_name(name: &str) -> String {
    let lower = name.to_lowercase();
    lower
        .strip_suffix(".exe")
        .unwrap_or(lower.as_str())
        .to_string()
}

pub fn tree_targets(snapshot: &[ProcInfo], root_pid: u32, game_names: &[String]) -> Vec<u32> {
    let game_set: HashSet<String> = game_names
        .iter()
        .map(|name| normalize_exe_name(name))
        .collect();

    let mut normalized_names: HashMap<u32, String> = HashMap::new();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for proc_info in snapshot {
        normalized_names
            .entry(proc_info.pid)
            .or_insert_with(|| normalize_exe_name(&proc_info.name));
        children
            .entry(proc_info.parent_pid)
            .or_default()
            .push(proc_info.pid);
    }

    let mut depths: HashMap<u32, u32> = HashMap::new();
    let mut visited: HashSet<u32> = HashSet::new();
    visited.insert(root_pid);
    let mut pending: Vec<(u32, u32)> = vec![(root_pid, 0)];

    while let Some((parent, parent_depth)) = pending.pop() {
        if let Some(kids) = children.get(&parent) {
            for &kid in kids {
                if kid == root_pid || !visited.insert(kid) {
                    continue;
                }
                let depth = parent_depth.saturating_add(1);
                depths.insert(kid, depth);
                pending.push((kid, depth));
            }
        }
    }

    let mut game_roots: Vec<u32> = depths
        .keys()
        .copied()
        .filter(|pid| {
            normalized_names
                .get(pid)
                .is_some_and(|name| game_set.contains(name))
        })
        .collect();
    game_roots.sort_unstable();

    let mut selected: HashSet<u32> = HashSet::new();
    for game_pid in game_roots {
        let mut subtree = vec![game_pid];
        while let Some(pid) = subtree.pop() {
            if !depths.contains_key(&pid) || !selected.insert(pid) {
                continue;
            }
            if let Some(kids) = children.get(&pid) {
                for &kid in kids {
                    if depths.contains_key(&kid) && !selected.contains(&kid) {
                        subtree.push(kid);
                    }
                }
            }
        }
    }

    let mut targets: Vec<u32> = selected.into_iter().collect();
    targets.sort_by(|a, b| {
        let depth_a = depths.get(a).copied().unwrap_or(0);
        let depth_b = depths.get(b).copied().unwrap_or(0);
        depth_b.cmp(&depth_a).then_with(|| a.cmp(b))
    });
    targets
}

pub fn kill_pids(pids: &[u32], snapshot_before: &[ProcInfo]) -> Vec<KilledProc> {
    let mut killed = Vec::new();

    for &pid in pids {
        let Some(before) = snapshot_before.iter().find(|proc_info| proc_info.pid == pid) else {
            continue;
        };

        let current = process_snapshot();
        let Some(now) = current.iter().find(|proc_info| proc_info.pid == pid) else {
            continue;
        };
        if !now.name.eq_ignore_ascii_case(&before.name) || now.parent_pid != before.parent_pid {
            continue;
        }

        if terminate_pid(pid) {
            killed.push(KilledProc {
                pid,
                name: before.name.clone(),
            });
        }
    }

    killed
}

pub(crate) fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year + if month <= 2 { 1 } else { 0 };
    (year, month as u32, day as u32)
}

pub fn utc_now_rfc3339() -> String {
    let secs = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs(),
        Err(_) => 0,
    };
    let days = (secs / 86_400) as i64;
    let day_secs = secs % 86_400;
    let hour = day_secs / 3_600;
    let minute = (day_secs % 3_600) / 60;
    let second = day_secs % 60;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, minute, second
    )
}

fn write_report(report_dir: &Path, report: &MemGuardReport) {
    if !report_dir.as_os_str().is_empty() {
        let _ = fs::create_dir_all(report_dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(report) {
        let _ = fs::write(report_dir.join("memguard_oom.json"), json);
    }
}

pub struct MemGuardHandle {
    stop_tx: Option<Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl MemGuardHandle {
    fn inert() -> Self {
        Self {
            stop_tx: None,
            join: None,
        }
    }

    pub fn stop(mut self) {
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub fn start(
    root_pid: u32,
    game_names: Vec<String>,
    pid_file: Option<PathBuf>,
    report_dir: PathBuf,
    cfg: MemGuardConfig,
    on_trip: impl Fn(&MemGuardReport) + Send + 'static,
) -> MemGuardHandle {
    if std::env::var("BENCH_MEMGUARD_OFF").ok().as_deref() == Some("1") {
        return MemGuardHandle::inert();
    }

    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let join = thread::Builder::new()
        .name("memguard".to_string())
        .spawn(move || {
            let poll_every = Duration::from_millis(cfg.poll_ms.max(1));
            let started = Instant::now();
            let mut decider = Decider::new(cfg);

            loop {
                let snapshot = process_snapshot();
                if !snapshot.iter().any(|proc_info| proc_info.pid == root_pid) {
                    break;
                }

                if let Some((_, free_mb, commit_left_mb)) = memory_mb() {
                    let now_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    if let Some(reason) = decider.observe(free_mb, commit_left_mb, now_ms) {
                        let recorded = pid_file.as_ref().and_then(|path| fs::read_to_string(path).ok())
                            .and_then(|text| recorded_game(&text, &snapshot));
                        let targets = game_targets(&snapshot, root_pid, &game_names, recorded);
                        if targets.is_empty() {
                            // No game process in the tree yet (for example still building):
                            // keep watching instead of reporting a trip with nothing to stop.
                            match stop_rx.recv_timeout(poll_every) {
                                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                                Err(RecvTimeoutError::Timeout) => continue,
                            }
                        }
                        let killed = kill_pids(&targets, &snapshot);
                        let report = MemGuardReport {
                            utc: utc_now_rfc3339(),
                            reason,
                            free_mb,
                            commit_left_mb,
                            hard_floor_mb: cfg.hard_floor_mb,
                            soft_floor_mb: cfg.soft_floor_mb,
                            soft_hold_ms: cfg.soft_hold_ms,
                            root_pid,
                            killed,
                        };
                        write_report(&report_dir, &report);
                        on_trip(&report);
                        break;
                    }
                }

                match stop_rx.recv_timeout(poll_every) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        })
        .ok();

    match join {
        Some(join) => MemGuardHandle {
            stop_tx: Some(stop_tx),
            join: Some(join),
        },
        None => MemGuardHandle::inert(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_info(pid: u32, parent_pid: u32, name: &str) -> ProcInfo {
        ProcInfo {
            pid,
            parent_pid,
            name: name.to_string(),
        }
    }

    #[test]
    fn config_default_values() {
        let cfg = MemGuardConfig::default();
        assert_eq!(cfg.poll_ms, 500);
        assert_eq!(cfg.hard_floor_mb, 500);
        assert_eq!(cfg.soft_floor_mb, 1000);
        assert_eq!(cfg.soft_hold_ms, 10_000);
        assert_eq!(cfg.commit_floor_mb, 2048);
    }

    #[test]
    fn decider_steady_700_mb_does_not_trip() {
        let mut decider = Decider::new(MemGuardConfig::default());
        for now_ms in [0, 500, 2000, 4000, 9500] {
            assert_eq!(decider.observe(700, 19_000, now_ms), None);
        }
    }

    #[test]
    fn decider_hard_floor_trips_once_below_hard() {
        let mut decider = Decider::new(MemGuardConfig::default());
        assert_eq!(
            decider.observe(450, 19_000, 0),
            Some(TripReason::HardFloor)
        );
        assert_eq!(
            decider.observe(499, 19_000, 10),
            Some(TripReason::HardFloor)
        );
    }

    #[test]
    fn decider_soft_floor_trips_after_hold() {
        let mut decider = Decider::new(MemGuardConfig::default());
        assert_eq!(decider.observe(900, 19_000, 0), None);
        assert_eq!(decider.observe(900, 19_000, 2000), None);
        assert_eq!(decider.observe(900, 19_000, 9500), None);
        assert_eq!(decider.observe(900, 19_000, 10_000), Some(TripReason::SoftFloorHold));
        assert_eq!(decider.observe(900, 19_000, 10_500), Some(TripReason::SoftFloorHold));
    }

    #[test]
    fn decider_low_ram_trips_at_once_when_windows_is_nearly_out_too() {
        let mut decider = Decider::new(MemGuardConfig::default());
        assert_eq!(decider.observe(900, 2048, 0), None);
        assert_eq!(decider.observe(900, 2047, 500), Some(TripReason::CommitFloor));
        assert_eq!(decider.observe(1000, 100, 1000), None, "enough RAM is free");
    }

    #[test]
    fn decider_soft_floor_hold_resets_above_soft() {
        let mut decider = Decider::new(MemGuardConfig::default());
        assert_eq!(decider.observe(900, 19_000, 0), None);
        assert_eq!(decider.observe(900, 19_000, 9500), None);
        assert_eq!(decider.observe(1500, 19_000, 9600), None);
        assert_eq!(decider.observe(900, 19_000, 9700), None);
        assert_eq!(decider.observe(900, 19_000, 19_600), None);
        assert_eq!(decider.observe(900, 19_000, 19_700), Some(TripReason::SoftFloorHold));
    }

    #[test]
    fn tree_targets_selects_game_subtree_deepest_first() {
        let snapshot = vec![
            proc_info(100, 1, "bench.exe"),
            proc_info(200, 100, "Game.EXE"),
            proc_info(300, 200, "render-helper.exe"),
            proc_info(400, 300, "deep.exe"),
            proc_info(210, 100, "launcher.exe"),
            proc_info(220, 210, "game"),
            proc_info(230, 220, "child.exe"),
            proc_info(500, 1, "game.exe"),
            proc_info(510, 500, "outside-child.exe"),
        ];

        let targets = tree_targets(&snapshot, 100, &["game.exe".to_string()]);
        assert_eq!(targets, vec![230, 400, 220, 300, 200]);

        let targets_without_extension = tree_targets(&snapshot, 100, &["GAME".to_string()]);
        assert_eq!(targets_without_extension, targets);

        for excluded in [100, 210, 500, 510] {
            assert!(!targets.contains(&excluded));
        }
    }

    #[test]
    fn tree_targets_excludes_named_root_and_handles_cycles() {
        let snapshot = vec![
            proc_info(10, 20, "game.exe"),
            proc_info(20, 10, "helper.exe"),
        ];
        assert!(tree_targets(&snapshot, 10, &["game.exe".to_string()]).is_empty());
    }

    #[test]
    fn whatever_a_launcher_starts_is_stopped_with_it() {
        let names = vec!["launcher.exe".to_string()];
        let mut snapshot = vec![
            proc_info(100, 1, "powershell.exe"),
            proc_info(200, 100, "launcher.exe"),
            proc_info(300, 200, "any-name.exe"),
            proc_info(310, 300, "shader-worker.exe"),
        ];
        assert_eq!(game_targets(&snapshot, 100, &names, None), vec![310, 300, 200]);
        assert_eq!(game_targets(&snapshot, 100, &names, Some(300)), vec![310, 300, 200], "nothing twice");
        // The launcher closed the game and started it again.
        snapshot.truncate(2);
        snapshot.push(proc_info(400, 200, "any-name.exe"));
        assert_eq!(game_targets(&snapshot, 100, &names, None), vec![400, 200]);
    }

    #[test]
    fn the_recorded_game_is_stopped_by_pid_and_name() {
        // Its launcher is gone, so it is no longer below the run.
        let snapshot = vec![
            proc_info(100, 1, "powershell.exe"),
            proc_info(300, 250, "Any Name.exe"),
            proc_info(310, 300, "shader-worker.exe"),
            proc_info(900, 1, "other.exe"),
        ];
        let names = vec!["launcher.exe".to_string()];
        assert_eq!(recorded_game("300 Any Name\r\n", &snapshot), Some(300));
        assert_eq!(game_targets(&snapshot, 100, &names, Some(300)), vec![310, 300]);
        for text in ["", "300", "300 other", "900 Any Name", "x Any Name", "301 Any Name"] {
            assert_eq!(recorded_game(text, &snapshot), None, "text was {text:?}");
        }
        assert!(game_targets(&snapshot, 100, &names, None).is_empty());
    }

    #[test]
    fn report_json_uses_camel_case_field_names() {
        let report = MemGuardReport {
            utc: "2026-01-02T03:04:05Z".to_string(),
            reason: TripReason::SoftFloorHold,
            free_mb: 450,
            commit_left_mb: 9000,
            hard_floor_mb: 500,
            soft_floor_mb: 1000,
            soft_hold_ms: 2000,
            root_pid: 4242,
            killed: vec![KilledProc {
                pid: 77,
                name: "game.exe".to_string(),
            }],
        };

        let value = serde_json::to_value(&report).unwrap();
        let object = value.as_object().unwrap();
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "commitLeftMb",
                "freeMb",
                "hardFloorMb",
                "killed",
                "reason",
                "rootPid",
                "softFloorMb",
                "softHoldMs",
                "utc",
            ]
        );
        assert_eq!(value["reason"], "softFloorHold");
        assert_eq!(value["rootPid"], 4242);
        assert_eq!(value["killed"][0]["pid"], 77);
        assert_eq!(value["killed"][0]["name"], "game.exe");

        let hard = serde_json::to_value(TripReason::HardFloor).unwrap();
        assert_eq!(hard, "hardFloor");
    }

    #[test]
    fn utc_timestamp_is_rfc3339_utc() {
        let utc = utc_now_rfc3339();
        assert_eq!(utc.len(), 20);
        assert!(utc.ends_with('Z'));
        assert_eq!(&utc[4..5], "-");
        assert_eq!(&utc[7..8], "-");
        assert_eq!(&utc[10..11], "T");
        assert_eq!(&utc[13..14], ":");
        assert_eq!(&utc[16..17], ":");
    }

    #[test]
    fn kill_pids_skips_missing_snapshot_entries() {
        let before = vec![proc_info(u32::MAX, 0, "not-a-real-process.exe")];
        assert!(kill_pids(&[], &before).is_empty());
        assert!(kill_pids(&[u32::MAX], &[]).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn memory_mb_returns_some_on_windows() {
        assert!(memory_mb().is_some_and(|(total, free, left)| total > free && left > 0));
    }

    #[cfg(windows)]
    #[test]
    fn process_snapshot_includes_current_process() {
        let current_pid = std::process::id();
        let snapshot = process_snapshot();
        assert!(snapshot.iter().any(|proc_info| proc_info.pid == current_pid));
    }
}
