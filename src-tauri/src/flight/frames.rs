//! From presents.csv, which the DLL writes in the game, to frames.csv and the averages of a flight.
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use serde_json::{json, Map, Value};

use super::pynum;

/// One measured quarter of a pass, in QPC nanoseconds.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Window {
    pub pass: u64,
    pub phase: String,
    pub begin: i64,
    pub end: i64,
}

/// Frame intervals by swap chain, in the order the swap chains appeared.
type Intervals = Vec<(String, Vec<f64>)>;

fn add(intervals: &mut Intervals, chain: &str, interval: f64) {
    match intervals.iter_mut().find(|(known, _)| known == chain) {
        Some((_, list)) => list.push(interval),
        None => intervals.push((chain.to_string(), vec![interval])),
    }
}

/// The averages of the swap chain with the most intervals; null without any.
fn summarize(intervals: &Intervals) -> Value {
    let Some((chain, list)) = intervals.iter().rev().max_by_key(|(_, list)| list.len()) else { return Value::Null };
    let mut samples = list.clone();
    samples.sort_by(f64::total_cmp);
    let percentile = |fraction: f64| samples[(fraction * samples.len() as f64).ceil() as usize - 1];
    json!({
        "swap_chain": chain,
        "samples": samples.len(),
        "fps_mean": (1000 * samples.len()) as f64 / pynum::sum(samples.iter().copied()),
        "frametime_p50_ms": percentile(0.50),
        "frametime_p95_ms": percentile(0.95),
        "frametime_p99_ms": percentile(0.99),
        "frametime_max_ms": samples[samples.len() - 1],
    })
}

/// Calls `each` with the ticks, frequency and swap chain of every present. A game that ends abruptly can leave a last
/// line without its end: that line is not read, because a number cut short still looks like one. A damaged line does
/// not lose the others, and an engine that started again wrote a second header.
fn presented(path: &Path, mut each: impl FnMut(i64, i64, &str) -> io::Result<()>) -> io::Result<()> {
    let mut data = BufReader::new(File::open(path)?);
    let mut columns: Option<([usize; 3], usize)> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        data.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') { return Ok(()); }
        if !line.is_ascii() || line.contains(&0) { continue; }
        let fields: Vec<&str> = std::str::from_utf8(&line).unwrap_or("").trim().split(',').collect();
        let Some((at, width)) = columns else {
            let find = |name: &str| fields.iter().position(|field| *field == name);
            if let (Some(ticks), Some(frequency), Some(chain)) = (find("qpc_ticks"), find("qpc_hz"), find("swap_chain")) {
                columns = Some(([ticks, frequency, chain], fields.len()));
            }
            continue;
        };
        if fields.len() != width { continue; }
        let (Ok(ticks), Ok(frequency)) = (fields[at[0]].trim().parse::<i64>(), fields[at[1]].trim().parse::<i64>()) else { continue };
        if frequency > 0 && !fields[at[2]].is_empty() { each(ticks, frequency, fields[at[2]])?; }
    }
}

pub(super) fn nanoseconds(ticks: i64, frequency: i64) -> i64 { (i128::from(ticks) * 1_000_000_000).div_euclid(i128::from(frequency)) as i64 }

/// Writes frames.csv and returns the averages, those of each pass under `passes`; null without an interval. A frame
/// outside every window (loading, moving between passes) is left out. An interval counts for a pass when both its
/// frames are in that pass, and for a phase when both are in that phase.
fn write(raw: &Path, output: &mut impl Write, windows: &[Window]) -> io::Result<Value> {
    let origin = windows[0].begin;
    let mut overall = Intervals::new();
    let mut by_window: Vec<Intervals> = vec![Intervals::new(); windows.len()];
    let mut by_pass: Vec<(u64, Intervals)> = Vec::new();
    for window in windows { if !by_pass.iter().any(|(pass, _)| *pass == window.pass) { by_pass.push((window.pass, Intervals::new())); } }
    by_pass.sort_by_key(|(pass, _)| *pass);
    // The last frame of each swap chain in a window, and that window.
    let mut previous: Vec<(String, i64, usize)> = Vec::new();
    output.write_all(b"elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase\r\n")?;
    presented(raw, |ticks, frequency, chain| {
        let time = nanoseconds(ticks, frequency);
        let last = previous.iter().position(|(known, ..)| known == chain);
        let Some(here) = windows.iter().position(|window| window.begin <= time && time < window.end) else {
            if let Some(last) = last { previous.swap_remove(last); }
            return Ok(());
        };
        let window = &windows[here];
        let before = last.map(|last| std::mem::replace(&mut previous[last], (chain.to_string(), ticks, here)));
        if before.is_none() { previous.push((chain.to_string(), ticks, here)); }
        let interval = before.as_ref().filter(|(_, then, there)| windows[*there].pass == window.pass && ticks > *then)
            .map(|(_, then, _)| ((ticks - then) as i128 * 1000) as f64 / frequency as f64);
        write!(output, "{},{ticks},{frequency},{chain},{},{},{}\r\n", pynum::text((time - origin) as f64 / 1e9),
            interval.map(pynum::text).unwrap_or_default(), window.pass, window.phase)?;
        if let Some(interval) = interval {
            add(&mut overall, chain, interval);
            if let Some((_, pass)) = by_pass.iter_mut().find(|(pass, _)| *pass == window.pass) { add(pass, chain, interval); }
            if before.is_some_and(|(_, _, there)| there == here) { add(&mut by_window[here], chain, interval); }
        }
        Ok(())
    })?;
    let mut summary = summarize(&overall);
    if summary.is_null() { return Ok(summary); }
    let mut passes = Map::new();
    for (pass, intervals) in &by_pass {
        let mut entry = summarize(intervals);
        if entry.is_object() {
            entry["phases"] = windows.iter().zip(&by_window).filter(|(window, _)| window.pass == *pass)
                .map(|(window, intervals)| (window.phase.clone(), summarize(intervals))).collect::<Map<_, _>>().into();
        }
        passes.insert(pass.to_string(), entry);
    }
    summary["passes"] = passes.into();
    Ok(summary)
}

/// Writes frames.csv beside presents.csv and returns its averages (`write`). The file gets its name once it is whole:
/// one cut short never looks complete.
pub(super) fn capture(raw: &Path, output: &Path, windows: &[Window]) -> io::Result<Value> {
    if !raw.is_file() || windows.is_empty() { return Ok(Value::Null); }
    let temporary = output.with_extension("tmp");
    let written = (|| {
        let mut file = BufWriter::new(File::create(&temporary)?);
        let summary = write(raw, &mut file, windows)?;
        let file = file.into_inner().map_err(|err| err.into_error())?;
        file.sync_all()?;
        drop(file);
        move_into_place(&temporary, output)?;
        Ok(summary)
    })();
    if written.is_err() { let _ = fs::remove_file(&temporary); }
    written
}

/// A finished file under its final name. A program that looks at new files (a virus scanner, an indexer) can hold it
/// for a moment.
pub(super) fn move_into_place(temporary: &Path, path: &Path) -> io::Result<()> {
    let mut attempt = 0;
    loop {
        match fs::rename(temporary, path) {
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied && attempt < 9 => attempt += 1,
            other => return other,
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_repairs::ScratchFolder;

    const HEADER: &str = "qpc_ticks,qpc_hz,swap_chain,sync_interval,flags\n";

    fn windows() -> Vec<Window> {
        [(1, "flight", 0, 1000), (1, "quarter", 1000, 2000), (2, "flight", 5000, 6000)].into_iter()
            .map(|(pass, phase, begin, end)| Window { pass, phase: phase.into(), begin: begin * 1_000_000, end: end * 1_000_000 }).collect()
    }

    /// The averages and frames.csv of a presents.csv with these bytes. 1000 ticks are a second.
    fn read(tag: &str, data: &[u8]) -> (Value, String) {
        let dir = ScratchFolder::new(tag).unwrap();
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(dir.0.join("presents.csv"), data).unwrap();
        let summary = capture(&dir.0.join("presents.csv"), &dir.0.join("frames.csv"), &windows()).unwrap();
        assert!(!dir.0.join("frames.tmp").exists());
        (summary, fs::read_to_string(dir.0.join("frames.csv")).unwrap())
    }

    fn line(ticks: i64) -> String { format!("{ticks},1000,A,0,0\n") }

    #[test]
    fn an_interval_counts_where_both_its_frames_are() {
        let text = [HEADER.to_string(), line(980), line(1000), line(1010), line(3000), line(5000), line(5040)].concat();
        let (summary, csv) = read("frames-count", text.as_bytes());
        assert_eq!(csv, "elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase\r\n0.98,980,1000,A,,1,flight\r\n1.0,1000,1000,A,20.0,1,quarter\r\n\
            1.01,1010,1000,A,10.0,1,quarter\r\n5.0,5000,1000,A,,2,flight\r\n5.04,5040,1000,A,40.0,2,flight\r\n");
        assert_eq!((&summary["samples"], &summary["frametime_max_ms"]), (&json!(3), &json!(40.0)));
        assert_eq!((&summary["passes"]["1"]["samples"], &summary["passes"]["1"]["phases"]["quarter"]["samples"]), (&json!(2), &json!(1)));
        assert!(summary["passes"]["1"]["phases"]["flight"].is_null(), "the interval across two phases belongs to neither");
    }

    #[test]
    fn a_damaged_file_loses_only_the_damaged_lines() {
        let good = [HEADER.to_string(), line(100), line(110), line(120)].concat();
        let (whole, csv) = read("frames-good", good.as_bytes());
        for (name, tail) in [("torn", &b"130,1000"[..]), ("torn-number", b"13"), ("nul", b"\0\0\0\0"), ("garbage", b"\xff\xfe\n12,\n,,,,\nx,y,z,0,0\n130,0,A,0,0\n"),
            ("second-header", b"13\nqpc_ticks,qpc_hz,swap_chain,sync_interval,flags\n")] {
            let (summary, again) = read(&format!("frames-{name}"), &[good.as_bytes(), tail].concat());
            assert_eq!((&summary, &again), (&whole, &csv), "{name}");
        }
        let (_, restarted) = read("frames-restarted", &[good.as_bytes(), b"13\n", HEADER.as_bytes(), line(130).as_bytes()].concat());
        assert!(restarted.ends_with("0.13,130,1000,A,10.0,1,flight\r\n"), "{restarted}");
    }

    #[test]
    fn frames_csv_is_whole_or_missing() {
        let dir = ScratchFolder::new("frames-missing").unwrap();
        fs::create_dir_all(dir.0.join("frames.csv")).unwrap();
        fs::write(dir.0.join("presents.csv"), [HEADER.to_string(), line(100), line(110)].concat()).unwrap();
        // A folder has that name, so the file cannot be moved there.
        assert!(capture(&dir.0.join("presents.csv"), &dir.0.join("frames.csv"), &windows()).is_err());
        assert!(!dir.0.join("frames.tmp").exists());
        assert!(capture(&dir.0.join("none.csv"), &dir.0.join("x.csv"), &windows()).unwrap().is_null());
        assert!(capture(&dir.0.join("presents.csv"), &dir.0.join("x.csv"), &[]).unwrap().is_null());
    }

    #[test]
    fn the_swap_chain_with_the_most_frames_counts() {
        let text = [HEADER.to_string(), line(100), "105,1000,B,0,0\n".into(), line(110), "115,1000,B,0,0\n".into(), line(130)].concat();
        let (summary, _) = read("frames-chains", text.as_bytes());
        assert_eq!((&summary["swap_chain"], &summary["samples"], &summary["fps_mean"]), (&json!("A"), &json!(2), &json!(2000.0 / 30.0)));
        // As many of each: the one that came first.
        let (summary, _) = read("frames-tie", [HEADER, "100,1000,B,0,0\n101,1000,A,0,0\n110,1000,B,0,0\n111,1000,A,0,0\n"].concat().as_bytes());
        assert_eq!(summary["swap_chain"], "B");
    }
}
