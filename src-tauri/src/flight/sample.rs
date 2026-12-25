//! From two readings of the counters to the load between them. Nothing here asks Windows.

use std::collections::HashMap;
use std::time::Instant;

/// Windows' own work, which the runner logs apart. Always listed, so that it can tell an
/// idle one (0) from one without a counter.
const WINDOWS_PROCESSES: [&str; 3] = ["System", "Memory Compression", "dwm"];

/// A process in one reading of the CPU counters.
pub struct Process {
    pub pid: u32,
    /// Creation time: a pid can go to another process.
    pub created: i64,
    /// CPU time since its creation, in 100 ns.
    pub used: i64,
    /// Image name, e.g. `game.exe`.
    pub image: String,
}

/// CPU load of a process since the previous reading, in percent of one logical processor.
#[derive(Debug, PartialEq)]
pub struct CpuRow {
    pub pid: u32,
    pub name: String,
    pub percent: f64,
}

/// Load of a GPU engine from one process, e.g. `pid_4_luid_0x0_0x1_phys_0_eng_0_engtype_3D`.
#[derive(Debug, PartialEq)]
pub struct GpuRow {
    pub name: String,
    pub percent: i64,
}

/// The name Windows' performance counters give a process.
fn counter_name(image: &str) -> &str {
    if image == "MemCompression" {
        return "Memory Compression";
    }
    match image
        .len()
        .checked_sub(4)
        .and_then(|at| image.split_at_checked(at))
    {
        Some((name, extension)) if extension.eq_ignore_ascii_case(".exe") => name,
        _ => image,
    }
}

/// CPU time by pid and creation time.
type Times = HashMap<(u32, i64), i64>;

/// The CPU time of every process at the previous reading.
#[derive(Default)]
pub struct CpuLoad {
    previous: Option<(Instant, Times)>,
}

impl CpuLoad {
    /// The load since the previous reading; `None` for the first one.
    pub fn next(&mut self, at: Instant, processes: Vec<Process>) -> Option<Vec<CpuRow>> {
        let used = processes
            .iter()
            .map(|p| ((p.pid, p.created), p.used))
            .collect();
        let (since, before) = self.previous.replace((at, used))?;
        // In 100 ns, as the CPU times.
        let elapsed = at.duration_since(since).as_secs_f64() * 1e7;
        let mut seen = HashMap::new();
        let mut rows = Vec::new();
        for process in processes {
            // The process that stands for idle time.
            if process.pid == 0 {
                continue;
            }
            let base = counter_name(&process.image);
            // Equal names get a number, and keep it in the list whether they are busy or not.
            let count = seen.entry(base.to_lowercase()).or_insert(0);
            let name = if *count == 0 {
                base.to_owned()
            } else {
                format!("{base}#{count}")
            };
            *count += 1;
            // Not there at the previous reading: no load to tell yet.
            let Some(last) = before.get(&(process.pid, process.created)) else {
                continue;
            };
            let used = (process.used - last).max(0);
            if elapsed > 0.0 && (used > 0 || WINDOWS_PROCESSES.contains(&base)) {
                let percent = 100.0 * used as f64 / elapsed;
                rows.push(CpuRow {
                    pid: process.pid,
                    name,
                    percent,
                });
            }
        }
        Some(rows)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn process(pid: u32, created: i64, image: &str, milliseconds: i64) -> Process {
        Process {
            pid,
            created,
            used: milliseconds * 10_000,
            image: image.to_owned(),
        }
    }

    /// The rows of the second of two readings two seconds apart.
    fn load(first: Vec<Process>, second: Vec<Process>) -> Vec<(u32, String, f64)> {
        let (start, mut load) = (Instant::now(), CpuLoad::default());
        assert_eq!(load.next(start, first), None);
        let rows = load.next(start + Duration::from_secs(2), second).unwrap();
        rows.into_iter()
            .map(|row| (row.pid, row.name, row.percent))
            .collect()
    }

    fn row(pid: u32, name: &str, percent: f64) -> (u32, String, f64) {
        (pid, name.to_owned(), percent)
    }

    #[test]
    fn load_is_percent_of_one_processor() {
        let rows = load(
            vec![
                process(0, 0, "", 0),
                process(8, 1, "game.exe", 500),
                process(9, 1, "a.exe", 7),
            ],
            vec![
                process(0, 0, "", 99),
                process(8, 1, "game.exe", 6500),
                process(9, 1, "a.exe", 7),
            ],
        );
        // Three processors busy; the idle time and the idle process are left out.
        assert_eq!(rows, [row(8, "game", 300.0)]);
    }

    #[test]
    fn a_reused_pid_and_a_new_process_have_no_load_yet() {
        let rows = load(
            vec![process(8, 1, "old.exe", 100)],
            vec![
                process(8, 2, "new.exe", 900),
                process(12, 3, "late.exe", 900),
            ],
        );
        assert_eq!(rows, []);
    }

    #[test]
    fn each_reading_is_compared_with_the_one_before() {
        let (start, mut load) = (Instant::now(), CpuLoad::default());
        let mut percent = |second: u64, milliseconds| {
            let at = start + Duration::from_secs(second);
            let rows = load.next(at, vec![process(8, 1, "a.exe", milliseconds)])?;
            rows.first().map(|row| row.percent)
        };
        assert_eq!(percent(0, 0), None);
        assert_eq!(percent(1, 250), Some(25.0));
        assert_eq!(percent(2, 1250), Some(100.0));
        assert_eq!(percent(3, 1250), None);
    }

    #[test]
    fn idle_windows_processes_are_listed_and_absent_ones_are_not() {
        let list = || {
            vec![
                process(4, 0, "System", 10),
                process(50, 1, "MemCompression", 10),
                process(60, 1, "dwm.exe", 10),
                process(61, 1, "dwm.exe", 10),
                process(70, 1, "idle.exe", 10),
            ]
        };
        let names = ["System", "Memory Compression", "dwm", "dwm#1"];
        let expected: Vec<_> = [4, 50, 60, 61]
            .into_iter()
            .zip(names)
            .map(|(pid, name)| row(pid, name, 0.0))
            .collect();
        assert_eq!(load(list(), list()), expected);
        assert_eq!(load(vec![], vec![]), []);
        // A counter that goes back is no load either.
        assert_eq!(
            load(
                vec![process(4, 0, "System", 10)],
                vec![process(4, 0, "System", 5)]
            ),
            [row(4, "System", 0.0)]
        );
    }

    #[test]
    fn equal_names_are_numbered_in_order_with_the_idle_ones() {
        let list = |used| {
            vec![
                process(1, 1, "MsMpEng.exe", used),
                process(2, 1, "MsMpEng.exe", 0),
                process(3, 1, "other.exe", used),
                process(5, 1, "MsMpEng.exe", used),
            ]
        };
        assert_eq!(
            load(list(0), list(20)),
            [
                row(1, "MsMpEng", 1.0),
                row(3, "other", 1.0),
                row(5, "MsMpEng#2", 1.0)
            ]
        );
    }

    #[test]
    fn counter_names_leave_out_only_exe() {
        for (image, name) in [
            ("game.exe", "game"),
            ("GAME.EXE", "GAME"),
            ("setup.tmp", "setup.tmp"),
            ("a.b.exe", "a.b"),
            ("Registry", "Registry"),
            ("é€", "é€"),
            ("exe", "exe"),
            ("", ""),
        ] {
            assert_eq!(counter_name(image), name);
        }
    }
}
