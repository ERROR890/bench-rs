//! The data points of a flight, for the root of its results ZIP: the same files, names and formulas as the Activity Kit's
//! results, with one pass for each zone (`<zone>.json`, `<zone>.frames.csv` and so on, `<zone>-warm` for the warm-up), so
//! that whoever reads kit results can read these too. They are made from what the runner and `flight_load` wrote, and a
//! value that was not measured is null or missing, never made up. Flights without the runner's `result.json` have none.
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};

/// The kit's name in the results. It must not be the Activity Kit's: the two are not compared with each other.
const KIT: &str = "Freecam";
const FRAME_COLUMN: &str = "MsBetweenPresents";
/// Names of other files at the ZIP's root, which a zone must not take.
const TAKEN: [&str; 9] = ["build-info", "pc-info", "run-info", "run_summary", "fair", "site", "gate_receipt", "freecam", "out-of-memory"];

/// One row of `flight_load`'s file. The numbers are in the order of its header, after the two clocks.
pub(crate) struct Load {
    qpc: i64,
    unix_ms: i64,
    values: Vec<Option<f64>>,
}

const PID: usize = 0;
const GAME_WS: usize = 1;
const GAME_PRIVATE: usize = 2;
const COMMIT: usize = 3;
const FREE_RAM: usize = 4;
const GPU_UTIL: usize = 5;
const VRAM: usize = 6;
const VRAM_TOTAL: usize = 7;
const GPU_CLOCK: usize = 8;
const GPU_MEMORY_CLOCK: usize = 9;
const POWER: usize = 10;
const TEMPERATURE: usize = 11;
const OTHER_CPU: usize = 12;
const OTHER_GPU: usize = 13;
const VALUES: usize = 14;

pub(crate) struct Frames<'a> {
    header: &'a str,
    rows: Vec<Frame<'a>>,
}

pub(crate) struct Frame<'a> {
    line: &'a str,
    chain: &'a str,
    program: &'a str,
    pid: &'a str,
    pub(crate) start: i64,
    pub(crate) ms: f64,
}

/// One zone of one round.
struct Pass {
    tag: String,
    warm: bool,
    summary: Value,
    files: Vec<(&'static str, String)>,
    times: Vec<f64>,
    seconds: f64,
    /// Second of the zone and the readings.
    load: Vec<(i64, Vec<Option<f64>>)>,
}

/// Name and text of each file for the flight folder `flight`. `summary` is its freecam.json.
pub(crate) fn of(flight: &Path, summary: &Value) -> Vec<(String, String)> {
    let mut notes = Vec::new();
    let mut passes = Vec::new();
    for (round, warm) in [("warmup", true), ("measured", false)] {
        passes.extend(read_round(&flight.join(round), warm, summary, &mut notes));
    }
    if passes.is_empty() { return Vec::new(); }
    let receipt = read_json(&flight.join("gate_receipt.json"));
    let mut files = vec![
        ("run-info.json".to_string(), pretty(&run_info(summary))),
        ("run_summary.json".to_string(), pretty(&run_summary(summary, &receipt, &crate::quality::of(&flight.join("measured")), &passes, &notes))),
        ("fair.json".to_string(), pretty(&fair(summary))),
        ("site.json".to_string(), pretty(&site(summary, &passes))),
    ];
    // One start of the game flies all zones of a round, so its log goes with the first one.
    for (round, warm) in [("warmup", true), ("measured", false)] {
        let Some(first) = passes.iter().find(|pass| pass.warm == warm) else { continue };
        for (name, ending) in [("game-stdout.txt", "game.log"), ("game-stderr.txt", "game.err.log")] {
            if let Ok(log) = fs::read(flight.join(round).join("run").join(name)) { files.push((format!("{}.{ending}", first.tag), String::from_utf8_lossy(&log).into_owned())); }
        }
    }
    for pass in passes {
        files.push((format!("{}.json", pass.tag), pretty(&pass.summary)));
        files.extend(pass.files.into_iter().map(|(ending, text)| (format!("{}.{ending}", pass.tag), text)));
    }
    files
}

fn pretty(value: &Value) -> String { serde_json::to_string_pretty(value).unwrap_or_default() }

fn read_json(path: &Path) -> Value {
    fs::read_to_string(path).ok().and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()).unwrap_or(Value::Null)
}

fn read_round(folder: &Path, warm: bool, flight: &Value, notes: &mut Vec<String>) -> Vec<Pass> {
    let run = folder.join("run");
    let result = read_json(&run.join("result.json"));
    // A single route is one zone, and its numbers are those of the whole flight.
    let single = json!([{"name": result["route"]["name"], "status": result["status"], "reason": result["reason"], "seconds": result["route"]["seconds"], "capture": result["capture"]}]);
    let zones = match &result {
        Value::Object(_) => result["zones"].as_array().or(single.as_array()).cloned().unwrap_or_default(),
        _ => return Vec::new(),
    };
    let read = |path: &Path| fs::read(path).map(|raw| String::from_utf8_lossy(&raw).into_owned()).unwrap_or_default();
    let (ticks, windows) = windows(&read(&run.join("camera.log")));
    let raw_frames = read(&run.join("frames.csv"));
    let frames = parse_frames(&raw_frames);
    let load = parse_load(&read(&folder.join(crate::flight_load::FILE)));
    let mut tags: Vec<String> = Vec::new();
    zones.iter().enumerate().map(|(index, zone)| {
        let mut name = tag_name(zone["name"].as_str().unwrap_or(""), index + 1);
        if tags.contains(&name) { name = format!("{name}-{}", index + 1); }
        tags.push(name.clone());
        let tag = if warm { format!("{name}-warm") } else { name };
        let window = windows.get(&(index + 1)).copied();
        let wanted = zone["capture"]["frames"].as_u64().unwrap_or(0) as usize;
        let mut shown = match (window, &frames) {
            (Some(window), Some(frames)) if wanted > 0 => frames_in(frames, window),
            _ => Vec::new(),
        };
        // The runner counted the frames of the zone itself. Other frames than those are not its result.
        if shown.len() != wanted {
            notes.push(format!("{tag}: its frames could not be cut out of frames.csv ({} instead of {wanted})", shown.len()));
            shown.clear();
        }
        let readings = window.map(|(from, to)| load.iter().filter(|row| (from..=to).contains(&row.qpc)).collect()).unwrap_or_default();
        pass(tag, warm, zone, flight, Cut { ticks, window, header: frames.as_ref().map_or("", |frames| frames.header), shown, readings, clock: load.first() })
    }).collect()
}

/// A zone's name as a file name.
fn tag_name(name: &str, number: usize) -> String {
    let tag: String = name.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    if tag.is_empty() || TAKEN.contains(&tag.to_ascii_lowercase().as_str()) { format!("zone-{number}") } else { tag }
}

/// Ticks per second, and the first and last tick of each zone's route by the zone's number, from the runner's camera.log:
/// `H <version> <ticks per second> ...`, `U <zone> ...` before each zone of a track, `P <phase> <tick>`. Phase 4 is the route.
pub(crate) fn windows(log: &str) -> (i64, BTreeMap<usize, (i64, i64)>) {
    let (mut ticks, mut zone, mut found) = (0, 1, BTreeMap::new());
    let mut open: Option<i64> = None;
    for line in log.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("H") => ticks = words.nth(1).and_then(|word| word.parse().ok()).unwrap_or(0),
            Some("U") => zone = words.next().and_then(|word| word.parse().ok()).unwrap_or(zone),
            Some("P") => {
                let (phase, Some(at)) = (words.next(), words.next().and_then(|word| word.parse().ok())) else { continue };
                if let Some(from) = open.take() { found.insert(zone, (from, at)); }
                if phase == Some("4") { open = Some(at); }
            }
            _ => {}
        }
    }
    if ticks <= 0 { found.clear(); }
    (ticks, found)
}

pub(crate) fn parse_frames(text: &str) -> Option<Frames<'_>> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let header = lines.next()?;
    let names: Vec<&str> = header.split(',').map(str::trim).collect();
    let column = |name: &str| names.iter().position(|known| *known == name);
    let (start, ms, chain) = (column("CPUStartQPC")?, column(FRAME_COLUMN)?, column("SwapChainAddress")?);
    let (program, pid) = (column("Application")?, column("ProcessID")?);
    let rows = lines.filter_map(|line| {
        let cells: Vec<&str> = line.split(',').map(str::trim).collect();
        if cells.len() != names.len() { return None; }
        let ms = cells[ms].parse::<f64>().ok().filter(|ms| ms.is_finite() && *ms > 0.0)?;
        Some(Frame { line, chain: cells[chain], program: cells[program], pid: cells[pid], start: cells[start].parse().ok()?, ms })
    }).collect();
    Some(Frames { header, rows })
}

/// The frames that began within the route, of the swap chain with the most of them: the runner's own rule.
pub(crate) fn frames_in<'a, 'b>(frames: &'b Frames<'a>, (from, to): (i64, i64)) -> Vec<&'b Frame<'a>> {
    let inside: Vec<&Frame> = frames.rows.iter().filter(|frame| (from..=to).contains(&frame.start)).collect();
    let mut chains: BTreeMap<&str, usize> = BTreeMap::new();
    for frame in &inside { *chains.entry(frame.chain).or_default() += 1; }
    let Some((most, _)) = chains.into_iter().max_by_key(|(_, count)| *count) else { return Vec::new() };
    inside.into_iter().filter(|frame| frame.chain == most).collect()
}

pub(crate) fn parse_load(text: &str) -> Vec<Load> {
    let mut lines = text.lines();
    // Flights of v0.4.0-beta do not have the last two columns yet.
    let Some(header) = lines.next().filter(|header| header.starts_with("qpc,unix_ms,") && crate::flight_load::HEADER.starts_with(header)) else { return Vec::new() };
    let columns = header.split(',').count();
    lines.filter_map(|line| {
        let cells: Vec<&str> = line.split(',').collect();
        // The last row can be cut off when Meridian was closed.
        if cells.len() != columns { return None; }
        let mut values: Vec<Option<f64>> = cells[2..].iter().map(|cell| cell.parse().ok()).collect();
        values.resize(VALUES, None);
        Some(Load { qpc: cells[0].parse().ok()?, unix_ms: cells[1].parse().ok()?, values })
    }).collect()
}

/// A reading of which `quality` wants the highest value.
#[derive(Clone, Copy)]
pub(crate) enum Peak { Ram = GAME_WS as isize, Vram = VRAM as isize, VramTotal = VRAM_TOTAL as isize }

/// The highest reading during the zones, in MB. None when there was none.
pub(crate) fn peak_of(load: &[Load], windows: &BTreeMap<usize, (i64, i64)>, what: Peak) -> Option<u64> {
    load.iter().filter(|row| windows.values().any(|(from, to)| (*from..=*to).contains(&row.qpc)))
        .filter_map(|row| row.values[what as usize]).reduce(f64::max).map(|mb| mb as u64)
}

/// What other programs did during the zones of the round in `folder`, for the flight's freecam.json. Null when nothing
/// was read. A zone is busy when the load stayed over a limit for `SUSTAINED` readings.
pub(crate) fn background(folder: &Path) -> Value {
    use crate::background::{over, LIMIT_CPU, LIMIT_GPU, SUSTAINED};
    let text = |path: &Path| fs::read(path).map(|raw| String::from_utf8_lossy(&raw).into_owned()).unwrap_or_default();
    let (_, windows) = windows(&text(&folder.join("run").join("camera.log")));
    let load = parse_load(&text(&folder.join(crate::flight_load::FILE)));
    let known = |row: &&Load| row.values[OTHER_CPU].is_some() || row.values[OTHER_GPU].is_some();
    let numbers = |rows: &[&Load], at: usize| rows.iter().filter_map(|row| row.values[at]).collect::<Vec<f64>>();
    let peak = |values: Vec<f64>| values.into_iter().reduce(f64::max).map(round1);
    let mut all: Vec<&Load> = Vec::new();
    let zones: Vec<Value> = windows.iter().filter_map(|(zone, (from, to))| {
        let rows: Vec<&Load> = load.iter().filter(|row| (*from..=*to).contains(&row.qpc)).filter(known).collect();
        if rows.is_empty() { return None; }
        // Readings in every load that lasted, one per second.
        let busy: usize = rows.split(|row| !over(row.values[OTHER_CPU], row.values[OTHER_GPU])).map(<[_]>::len).filter(|length| *length >= SUSTAINED).sum();
        all.extend(&rows);
        Some(json!({"index": zone, "busy_seconds": busy, "cpu_avg_pct": mean(&numbers(&rows, OTHER_CPU)).map(round1), "gpu_avg_pct": mean(&numbers(&rows, OTHER_GPU)).map(round1)}))
    }).collect();
    if zones.is_empty() { return Value::Null; }
    let (cpu, gpu) = (numbers(&all, OTHER_CPU), numbers(&all, OTHER_GPU));
    json!({"busy": zones.iter().any(|zone| zone["busy_seconds"] != 0), "readings": all.len(),
        "cpu_avg_pct": mean(&cpu).map(round1), "cpu_peak_pct": peak(cpu), "gpu_avg_pct": mean(&gpu).map(round1), "gpu_peak_pct": peak(gpu),
        "limits": {"cpu_pct": LIMIT_CPU, "gpu_pct": LIMIT_GPU, "seconds": SUSTAINED}, "zones": zones})
}

/// The programs that were over a limit during the zones of the round in `folder`, the busiest first. For this PC only.
pub(crate) fn busy_programs(folder: &Path) -> Vec<String> {
    let text = |path: &Path| fs::read(path).map(|raw| String::from_utf8_lossy(&raw).into_owned()).unwrap_or_default();
    let (_, windows) = windows(&text(&folder.join("run").join("camera.log")));
    let mut found: Vec<crate::background::Program> = Vec::new();
    for line in text(&folder.join(crate::background::NAMES_FILE)).lines() {
        let mut cells = line.splitn(4, ',');
        let (Some(at), Some(cpu), Some(gpu), Some(name)) = (cells.next().and_then(|cell| cell.parse::<i64>().ok()), cells.next().and_then(|cell| cell.parse::<f64>().ok()),
            cells.next().and_then(|cell| cell.parse::<f64>().ok()), cells.next()) else { continue };
        if !windows.values().any(|(from, to)| (*from..=*to).contains(&at)) { continue; }
        match found.iter_mut().find(|program| program.name == name) {
            Some(program) => { program.cpu += cpu; program.gpu += gpu; }
            None => found.push(crate::background::Program { name: name.to_string(), cpu, gpu }),
        }
    }
    found.sort_by(|a, b| b.cpu.max(b.gpu).total_cmp(&a.cpu.max(a.gpu)));
    let mut names = crate::background::names(&found);
    names.truncate(3);
    names
}

/// What belongs to one zone.
struct Cut<'a> {
    ticks: i64,
    window: Option<(i64, i64)>,
    header: &'a str,
    shown: Vec<&'a Frame<'a>>,
    readings: Vec<&'a Load>,
    /// Any row with both clocks.
    clock: Option<&'a Load>,
}

fn pass(tag: String, warm: bool, zone: &Value, flight: &Value, cut: Cut) -> Pass {
    let second = |qpc: i64, from: i64| (qpc - from) / cut.ticks.max(1);
    let seconds = cut.window.map_or(0.0, |(from, to)| (to - from) as f64 / cut.ticks.max(1) as f64);
    let when = |tick: i64| cut.clock.map(|row| utc(row.unix_ms + (tick - row.qpc) * 1000 / cut.ticks.max(1)));
    let ok = zone["status"] == "ok";
    let console = flight["console"].as_str().unwrap_or("");
    let times: Vec<f64> = cut.shown.iter().map(|frame| frame.ms).collect();
    let mut summary = json!({
        "tag": tag, "run_code": null, "warm_up": warm,
        "started": cut.window.and_then(|(from, _)| when(from)), "finished": cut.window.and_then(|(_, to)| when(to)),
        "reached_world": cut.window.is_some(), "crashed": !ok && flight["crash"].is_object(),
        "end": if ok { json!("time") } else { zone["reason"].as_str().map_or(zone["status"].clone(), |reason| json!(reason)) },
        "world_seconds": seconds.round() as u64, "samples": 0, "avg_draws": null,
        "watched_pid": cut.shown.first().and_then(|frame| frame.pid.parse::<u32>().ok()),
        "watched_proc": cut.shown.first().map(|frame| frame.program.trim_end_matches(".exe")),
        "ray_tracing": format!("{console} console settings"), "console": console,
        // The Activity Kit has no such value: its low1_fps is the mean of the slowest seconds, this one is of the slowest frames.
        "frame_low1_fps": zone["capture"]["low_1pct_fps"].as_f64().map(round1),
    });
    let mut files = Vec::new();
    let whole_seconds = seconds.floor() as usize;
    if let (Some((from, _)), false) = (cut.window, times.is_empty()) {
        let mut per_second = vec![0u64; whole_seconds];
        for frame in &cut.shown {
            if let Some(count) = per_second.get_mut(second(frame.start, from) as usize) { *count += 1; }
        }
        merge(&mut summary, second_stats(&per_second));
        files.push(("csv", table("t,fps,draws", per_second.iter().enumerate().map(|(at, fps)| format!("{},{fps},", at + 1)))));
        files.push(("frames.csv", table(cut.header, cut.shown.iter().map(|frame| frame.line.to_string()))));
    }
    merge(&mut summary, frame_stats(&times));
    let load: Vec<(i64, Vec<Option<f64>>)> = cut.window.map(|(from, _)| cut.readings.iter().map(|row| (second(row.qpc, from), row.values.clone())).collect()).unwrap_or_default();
    merge(&mut summary, load_stats(&load));
    let cell = |values: &[Option<f64>], at: usize| values[at].map(|value| value.to_string()).unwrap_or_default();
    let cells = |values: &[Option<f64>], columns: &[usize]| columns.iter().map(|at| cell(values, *at)).collect::<Vec<_>>().join(",");
    if load.iter().any(|(_, values)| values[GAME_WS].is_some()) {
        files.push(("mem.csv", table("t,game_ws_mb,game_private_mb,system_commit_mb,free_ram_mb",
            load.iter().filter(|(_, values)| values[GAME_WS].is_some()).map(|(t, values)| format!("{t},{}", cells(values, &[GAME_WS, GAME_PRIVATE, COMMIT, FREE_RAM]))))));
    }
    if load.iter().any(|(_, values)| values[VRAM].is_some()) {
        let card = || load.iter().filter(|(_, values)| values[VRAM].is_some());
        files.push(("vram.csv", table("t,used_mb,total_mb", card().map(|(t, values)| format!("{t},{}", cells(values, &[VRAM, VRAM_TOTAL]))))));
        files.push(("gpu.csv", table("t,gpu_util_pct,vram_used_mb,vram_total_mb,source,gpu_core_clock_mhz,gpu_mem_clock_mhz,board_power_w,gpu_temp_c,hotspot_temp_c",
            card().map(|(t, values)| format!("{t},{},{GPU_SOURCE},{},", cells(values, &[GPU_UTIL, VRAM, VRAM_TOTAL]), cells(values, &[GPU_CLOCK, GPU_MEMORY_CLOCK, POWER, TEMPERATURE]))))));
    }
    Pass { tag, warm, summary, files, times, seconds, load }
}

/// NVIDIA's library, the one nvidia-smi reads as well.
const GPU_SOURCE: &str = "nvml";

fn table(header: &str, rows: impl Iterator<Item = String>) -> String {
    let mut text = format!("{header}\n");
    for row in rows { text.push_str(&row); text.push('\n'); }
    text
}

fn merge(into: &mut Value, from: Value) {
    if let (Some(into), Value::Object(from)) = (into.as_object_mut(), from) { into.extend(from); }
}

fn round1(value: f64) -> f64 { (value * 10.0).round() / 10.0 }

fn mean(values: &[f64]) -> Option<f64> { (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64) }

/// The kit's numbers from its frame rate per second (`universal/fairkit_mode.py`).
fn second_stats(fps: &[u64]) -> Value {
    if fps.is_empty() { return json!({}); }
    let mut ordered = fps.to_vec();
    ordered.sort_unstable();
    let median = ordered[(ordered.len() - 1) / 2];
    let slowest: Vec<f64> = ordered[..ordered.len().div_ceil(100)].iter().map(|fps| *fps as f64).collect();
    let all: Vec<f64> = fps.iter().map(|fps| *fps as f64).collect();
    let runs = |low: &dyn Fn(u64) -> bool, least: usize| fps.split(|fps| !low(*fps)).filter(|run| run.len() >= least).count();
    json!({
        "samples": fps.len(), "avg_fps": mean(&all).map(round1), "median_fps": median, "low1_fps": mean(&slowest).map(round1),
        "min_fps": ordered[0], "max_fps": ordered[ordered.len() - 1],
        "drops": runs(&|fps| fps * 2 < median, 1), "freezes": runs(&|fps| fps < 1, 5),
    })
}

/// The kit's numbers from the frame times.
fn frame_stats(times: &[f64]) -> Value {
    if times.len() < 2 { return json!({"frame_time_source": "none: no frames in the log"}); }
    let mut ordered = times.to_vec();
    ordered.sort_unstable_by(f64::total_cmp);
    let at = |part: f64| round1(ordered[(part * (ordered.len() - 1) as f64).floor() as usize]);
    json!({
        "frame_time_source": format!("presentmon ({FRAME_COLUMN})"), "total_frames": times.len(),
        "median_ms": at(0.5), "p90_ms": at(0.9), "p95_ms": at(0.95), "p99_ms": at(0.99),
        "over50_ms": times.iter().filter(|ms| **ms > 50.0).count(), "over100_ms": times.iter().filter(|ms| **ms > 100.0).count(),
        "longest_ms": at(1.0), "frametime_avg_fps": mean(times).map(|ms| round1(1000.0 / ms)),
    })
}

/// The kit's numbers from the memory and the graphics card. Missing readings leave their keys out.
fn load_stats(load: &[(i64, Vec<Option<f64>>)]) -> Value {
    let all = |at: usize| load.iter().filter_map(|(_, values)| values[at]).collect::<Vec<f64>>();
    let peak = |at: usize| all(at).into_iter().reduce(f64::max).map(|value| json!(value as u64));
    let least = |at: usize| all(at).into_iter().reduce(f64::min).map(|value| json!(value as u64));
    let average = |at: usize| mean(&all(at)).map(|value| json!(value.round() as u64));
    let average1 = |at: usize| mean(&all(at)).map(|value| json!(round1(value)));
    let vram = peak(VRAM);
    let source = vram.as_ref().map(|_| json!(GPU_SOURCE));
    let mut found = serde_json::Map::new();
    for (key, value) in [
        ("ram_ws_peak_mb", peak(GAME_WS)), ("ram_ws_avg_mb", average(GAME_WS)), ("ram_private_peak_mb", peak(GAME_PRIVATE)),
        ("system_commit_peak_mb", peak(COMMIT)), ("free_ram_min_mb", least(FREE_RAM)),
        ("vram_peak_mb", vram), ("vram_avg_mb", average(VRAM)), ("vram_total_mb", peak(VRAM_TOTAL)),
        ("gpu_util_avg_pct", average(GPU_UTIL)), ("gpu_util_peak_pct", peak(GPU_UTIL)), ("gpu_core_clock_avg_mhz", average(GPU_CLOCK)),
        ("gpu_mem_clock_avg_mhz", average(GPU_MEMORY_CLOCK)), ("board_power_avg_w", average1(POWER)),
        ("gpu_temp_avg_c", average1(TEMPERATURE)), ("gpu_temp_peak_c", peak(TEMPERATURE)), ("gpu_metric_source", source),
        ("load_pid", peak(PID)), ("other_cpu_avg_pct", average1(OTHER_CPU)), ("other_gpu_avg_pct", average1(OTHER_GPU)),
    ] {
        if let Some(value) = value { found.insert(key.to_string(), value); }
    }
    Value::Object(found)
}

/// UTC in the kit's form. The files say so with `utcOffsetMin` 0, and the PC's own time zone stays out of them.
fn utc(unix_ms: i64) -> String {
    let seconds = unix_ms.div_euclid(1000);
    let (day, time) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = crate::memguard::civil_from_days(day);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}", time / 3600, time % 3600 / 60, time % 60)
}

fn standard(summary: &Value) -> String {
    match summary["fps_cap"].as_u64() {
        Some(cap) => format!("freecam: console settings, at most {cap} fps, shortcuts off"),
        None => "freecam: console settings, shortcuts off".to_string(),
    }
}

/// Whether the build said that it used the console's values. Null when it said nothing about them.
fn values_held(summary: &Value) -> Value {
    match summary["check"]["parity"]["status"].as_str() {
        Some("PASS") => json!(true),
        Some("FAIL") => json!(false),
        _ => Value::Null,
    }
}

fn run_info(summary: &Value) -> Value {
    json!({
        "code": "", "kit": "meridian-freecam", "meridian": env!("CARGO_PKG_VERSION"), "standard": standard(summary),
        "started": summary["started_utc"].as_str().map(|time| time.trim_end_matches('Z')), "utcOffsetMin": 0,
        "track": summary["track"], "trackSha256": summary["measured"]["track_sha256"],
    })
}

fn run_summary(summary: &Value, receipt: &Value, quality: &Value, passes: &[Pass], notes: &[String]) -> Value {
    let check = &summary["check"];
    let mut warnings: Vec<String> = check["gates"].as_object().into_iter().flatten().map(|(name, gate)| (format!("GATE_{{}} {name}"), gate))
        .chain(check["parity"].is_object().then(|| ("PARITY_{}".to_string(), &check["parity"])))
        .filter(|(_, gate)| gate["status"] != "PASS")
        .map(|(name, gate)| format!("{}: {}", name.replace("{}", gate["status"].as_str().unwrap_or("HOLD")), gate["detail"].as_str().unwrap_or(""))).collect();
    warnings.extend(notes.iter().cloned());
    warnings.extend(summary["note"].as_str().map(str::to_string));
    let status = if summary["cancelled"] == true { "CANCELLED" } else if summary["complete"] == true { "COMPLETED" } else { "FAILED" };
    json!({
        "overallStatus": status, "kit": KIT, "track": summary["track"], "console": summary["console"],
        "startedUtc": summary["started_utc"], "finishedUtc": summary["finished_utc"].as_str().or(receipt["generatedUtc"].as_str()),
        "gateOverall": check["overall"], "consoleValuesHeld": values_held(summary), "heap_retry_used": false,
        "applied_nvidia_heap_mb": summary["nvidia_heap"]["wanted_mb"], "active_nvidia_heap_mb": summary["nvidia_heap"]["active_mb"],
        "initial_exit_code": null, "warnings": warnings, "quality": quality,
        "passes": passes.iter().map(|pass| json!({
            "pass": pass.tag, "warmUp": pass.warm, "reachedWorld": pass.summary["reached_world"], "crashed": pass.summary["crashed"], "avgFps": pass.summary["avg_fps"],
            "totalFrames": pass.summary["total_frames"], "frameTimeSource": pass.summary["frame_time_source"], "rayTracing": pass.summary["ray_tracing"],
            "started": pass.summary["started"], "finished": pass.summary["finished"], "fg_enabled": check["gates"]["Item5"]["counts"]["fg_enabled"].as_u64().filter(|_| check["gates"]["Item5"]["status"] == "PASS").map(|count| count > 0),
        })).collect::<Vec<_>>(),
    })
}

fn fair(summary: &Value) -> Value {
    json!({
        "standard": standard(summary), "rules": summary["rules"], "console": summary["console"], "fps": summary["fps_cap"],
        "consoleValuesHeld": values_held(summary), "ranOnOwnSettings": null, "restored": [],
        "findings": summary["check"]["findings"].as_array().cloned().unwrap_or_default(), "closestValues": summary["closest_values"],
        "fidelity": crate::fidelity::of(summary),
    })
}

/// The measured round as a whole, as the kit does it for its open-world pass.
fn site(summary: &Value, passes: &[Pass]) -> Value {
    let measured: Vec<&Pass> = passes.iter().filter(|pass| !pass.warm).collect();
    let times: Vec<f64> = measured.iter().flat_map(|pass| pass.times.iter().copied()).collect();
    let (mut load, mut before) = (Vec::new(), 0);
    for pass in &measured {
        load.extend(pass.load.iter().map(|(t, values)| (t + before, values.clone())));
        before += pass.seconds.round() as i64;
    }
    let (frames, memory) = (frame_stats(&times), load_stats(&load));
    let gb = |mb: f64| (mb / 1024.0 * 100.0).round() / 100.0;
    let points: Vec<Value> = load.iter().step_by(5).map(|(t, values)| json!({"label": format!("{}:{:02}", t / 60, t % 60), "vramGb": values[VRAM].map(gb), "ramGb": values[GAME_WS].map(gb)})).collect();
    json!({
        "consoleProfile": summary["console"], "standard": standard(summary),
        "frameTime": {
            "source": frames["frame_time_source"], "totalFrames": frames["total_frames"], "medianMs": frames["median_ms"], "p90Ms": frames["p90_ms"], "p95Ms": frames["p95_ms"],
            "p99Ms": frames["p99_ms"], "over50Ms": frames["over50_ms"], "over100Ms": frames["over100_ms"], "longestMs": frames["longest_ms"],
        },
        "memory": {
            "peakVramMb": memory["vram_peak_mb"], "avgVramMb": memory["vram_avg_mb"], "budgetVramMb": memory["vram_total_mb"], "peakRamMb": memory["ram_ws_peak_mb"],
            "avgRamMb": memory["ram_ws_avg_mb"], "privateRamMb": memory["ram_private_peak_mb"], "commitPeakMb": memory["system_commit_peak_mb"], "minFreeRamMb": memory["free_ram_min_mb"],
        },
        "rayTracing": {"mode": format!("{} console settings", summary["console"].as_str().unwrap_or("")), "note": "A flight does not compare ray tracing on and off."},
        "memoryTimeline": {
            "subtitle": "Video memory and the game's RAM (working set) every 5 s of the measured zones, one after the other.",
            "budgetGb": memory["vram_total_mb"].as_f64().map(|mb| round1(mb / 1024.0)), "points": points,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const TICKS: i64 = 1000;

    /// A flight of two zones with 2 s and 3 s, 10 and 4 frames per second, and its camera.log. The clock of the PC runs
    /// at 1,700,000,000 s when the counter is at 0.
    fn flight(with_load: bool) -> (crate::build_repairs::ScratchFolder, PathBuf) {
        let dir = crate::build_repairs::ScratchFolder::new("flightpoints").unwrap();
        let flight = dir.0.join("20261226T010203Z-demo-1a2b3c-series-x");
        let run = flight.join("measured").join("run");
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("camera.log"), format!("H 2 {TICKS} 20 1 10\nU 1 21 2 6 1\nP 0 5000\nP 4 10000\nP 5 12000\nP 6 12100\nU 2 31 3 6 1\nP 3 19000\nP 4 20000\nP 5 23000\nP 6 23100\nZ RELEASED 0\n")).unwrap();
        let mut frames = "\u{feff}Application,ProcessID,SwapChainAddress,MsBetweenPresents,CPUStartQPC\n".to_string();
        let mut frame = |chain: &str, start: i64, ms: i64| frames.push_str(&format!("demo.exe,42,{chain},{ms},{start}\n"));
        frame("0xA", 9900, 100);
        for at in 0..20 { frame("0xA", 10_000 + at * 100 + 1, 100); }
        frame("0xB", 10_050, 7);
        frame("0xA", 15_000, 3000);
        for at in 0..12 { frame("0xA", 20_000 + at * 250 + 1, 250); }
        fs::write(run.join("frames.csv"), frames).unwrap();
        fs::write(run.join("game-stdout.txt"), "gpu  a card\n").unwrap();
        let zone = |name: &str, frames: u64, seconds: f64| json!({"name": name, "status": "ok", "reason": null, "seconds": seconds, "capture": {"frames": frames, "low_1pct_fps": 3.96}});
        fs::write(run.join("result.json"), json!({"schema": 1, "status": "ok", "zones": [zone("coast", 20, 2.0), zone("fair", 12, 3.0)]}).to_string()).unwrap();
        if with_load {
            let row = |tick: i64, ws: u64, vram: &str| format!("{tick},{},42,{ws},900,4000,8000,65,{vram},12227,2600,14001,106,41,2.5,\n", 1_700_000_000_000 + tick);
            fs::write(flight.join("measured").join(crate::flight_load::FILE), format!("{}\n{}{}{}{}20500,17000", crate::flight_load::HEADER,
                row(9_000, 9999, "9999"), row(10_100, 1000, "2048"), row(11_100, 3000, ""), row(20_100, 5000, "4096"))).unwrap();
        }
        (dir, flight)
    }

    fn summary() -> Value {
        json!({"console": "series-x", "track": "city", "fps_cap": 240, "rules": "2026-12-24-uniform", "complete": true, "started_utc": "2026-12-26T01:02:03Z", "finished_utc": "2026-12-26T01:30:00Z",
            "nvidia_heap": {"wanted_mb": 2048, "active_mb": 2048}, "measured": {"track_sha256": "ab"},
            "check": {"overall": "HOLD", "gates": {"G1": {"status": "PASS", "detail": ""}, "G2": {"status": "HOLD", "detail": "no counters"}, "Item5": {"status": "HOLD", "detail": "unknown", "counts": {"fg_enabled": 0}}},
                "parity": {"status": "HOLD", "detail": "no readback"}, "findings": []}})
    }

    fn made(files: &[(String, String)], name: &str) -> String {
        files.iter().find(|(known, _)| known == name).unwrap_or_else(|| panic!("{name} in {:?}", files.iter().map(|(name, _)| name).collect::<Vec<_>>())).1.clone()
    }

    fn made_json(files: &[(String, String)], name: &str) -> Value { serde_json::from_str(&made(files, name)).unwrap() }

    #[test]
    fn each_zone_gets_the_files_of_a_kit_pass() {
        let (_dir, flight) = flight(true);
        let files = of(&flight, &summary());
        let coast = made_json(&files, "coast.json");
        for (key, value) in [("total_frames", json!(20)), ("avg_fps", json!(10.0)), ("low1_fps", json!(10.0)), ("samples", json!(2)), ("median_ms", json!(100.0)),
            ("over50_ms", json!(20)), ("over100_ms", json!(0)), ("frametime_avg_fps", json!(10.0)), ("frame_low1_fps", json!(4.0)), ("reached_world", json!(true)),
            ("crashed", json!(false)), ("end", json!("time")), ("world_seconds", json!(2)), ("watched_pid", json!(42)), ("watched_proc", json!("demo")), ("console", json!("series-x")),
            ("started", json!("2023-11-14T22:13:30")), ("ram_ws_peak_mb", json!(3000)), ("ram_ws_avg_mb", json!(2000)), ("vram_peak_mb", json!(2048)), ("vram_avg_mb", json!(2048)),
            ("vram_total_mb", json!(12227)), ("board_power_avg_w", json!(106.0)), ("gpu_metric_source", json!("nvml")), ("avg_draws", Value::Null), ("other_cpu_avg_pct", json!(2.5))] {
            assert_eq!(coast[key], value, "{key}");
        }
        assert_eq!(made(&files, "coast.csv"), "t,fps,draws\n1,10,\n2,10,\n");
        let frames = made(&files, "coast.frames.csv");
        assert_eq!((frames.lines().count(), frames.contains("0xB"), frames.contains(",9900"), frames.contains(",20001")), (21, false, false, false));
        assert_eq!(made(&files, "coast.mem.csv"), "t,game_ws_mb,game_private_mb,system_commit_mb,free_ram_mb\n0,1000,900,4000,8000\n1,3000,900,4000,8000\n");
        assert_eq!(made(&files, "coast.vram.csv"), "t,used_mb,total_mb\n0,2048,12227\n");
        let gpu = made(&files, "coast.gpu.csv");
        assert_eq!(gpu.lines().nth(1).unwrap(), "0,65,2048,12227,nvml,2600,14001,106,41,");
        assert!(gpu.lines().all(|line| line.split(',').count() == 10), "{gpu}");
        assert_eq!((made(&files, "coast.game.log").as_str(), files.iter().filter(|(name, _)| name.contains(".game.")).count()), ("gpu  a card\n", 1));
        // A zone cannot take the name of another file.
        assert_eq!(made_json(&files, "zone-2.json")["total_frames"], json!(12));
        assert_eq!(made_json(&files, "fair.json")["fps"], json!(240));
    }

    #[test]
    fn a_load_that_lasts_marks_its_zone() {
        let (_dir, flight) = flight(true);
        let round = flight.join("measured");
        let quiet = background(&round);
        assert_eq!((&quiet["busy"], &quiet["readings"], &quiet["cpu_avg_pct"], &quiet["gpu_avg_pct"]), (&json!(false), &json!(3), &json!(2.5), &Value::Null));
        let write = |loads: &[(i64, f64, f64)]| {
            let rows: String = loads.iter().map(|(tick, cpu, gpu)| format!("{tick},{tick},42,1,1,1,1,65,1,1,1,1,1,41,{cpu},{gpu}\n")).collect();
            fs::write(round.join(crate::flight_load::FILE), format!("{}\n{rows}", crate::flight_load::HEADER)).unwrap();
        };
        // Zone 1 is from 10,000 to 12,000, zone 2 from 20,000 to 23,000.
        write(&[(9_000, 90.0, 0.0), (10_100, 40.0, 0.0), (10_200, 40.0, 0.0), (10_300, 40.0, 0.0), (10_400, 40.0, 0.0), (10_500, 1.0, 0.0), (10_600, 40.0, 0.0),
            (20_100, 3.0, 12.0), (20_200, 3.0, 12.0), (20_300, 12.0, 0.0), (20_400, 3.0, 10.0), (20_500, 3.0, 55.0), (20_600, 3.0, 1.0)]);
        let busy = background(&round);
        assert_eq!((&busy["busy"], &busy["cpu_peak_pct"], &busy["gpu_peak_pct"]), (&json!(true), &json!(40.0), &json!(55.0)), "what happened before the zone does not count");
        assert_eq!(busy["zones"].as_array().unwrap().iter().map(|zone| zone["busy_seconds"].as_u64().unwrap()).collect::<Vec<_>>(), [0, 5], "four readings are a spike");
        fs::write(round.join(crate::background::NAMES_FILE), "9000,90.0,0.0,early.exe\n10100,30.0,0.0,a, b.exe\n20100,2.0,12.0,video.exe\n20200,2.0,30.0,video.exe\n").unwrap();
        assert_eq!(busy_programs(&round), ["video.exe", "a, b.exe"]);
        // A flight of v0.4.0-beta has no such readings, but its other ones still count.
        let old = crate::flight_load::HEADER.strip_suffix(",other_cpu_pct,other_gpu_pct").unwrap();
        fs::write(round.join(crate::flight_load::FILE), format!("{old}\n10100,10100,42,3000,1,1,1,65,1,1,1,1,1,41\n")).unwrap();
        assert_eq!(background(&round), Value::Null);
        assert_eq!(made_json(&of(&flight, &summary()), "coast.json")["ram_ws_peak_mb"], json!(3000));
    }

    #[test]
    fn the_summary_files_say_that_it_was_a_flight() {
        let (_dir, flight) = flight(true);
        let files = of(&flight, &summary());
        let run = made_json(&files, "run_summary.json");
        assert_eq!((&run["overallStatus"], &run["kit"], &run["console"], &run["gateOverall"], &run["consoleValuesHeld"]), (&json!("COMPLETED"), &json!("Freecam"), &json!("series-x"), &json!("HOLD"), &Value::Null));
        assert_eq!((&run["applied_nvidia_heap_mb"], &run["finishedUtc"]), (&json!(2048), &json!("2026-12-26T01:30:00Z")));
        assert_eq!(run["warnings"], json!(["GATE_HOLD G2: no counters", "GATE_HOLD Item5: unknown", "PARITY_HOLD: no readback"]));
        assert_eq!(run["passes"].as_array().unwrap().iter().map(|pass| (pass["pass"].as_str().unwrap(), pass["avgFps"].as_f64().unwrap(), pass["fg_enabled"].is_null())).collect::<Vec<_>>(), [("coast", 10.0, true), ("zone-2", 4.0, true)]);
        let info = made_json(&files, "run-info.json");
        assert_eq!((&info["kit"], &info["started"], &info["utcOffsetMin"]), (&json!("meridian-freecam"), &json!("2026-12-26T01:02:03"), &json!(0)));
        let site = made_json(&files, "site.json");
        assert_eq!((&site["frameTime"]["totalFrames"], &site["memory"]["peakRamMb"], &site["memory"]["peakVramMb"], &site["memory"]["budgetVramMb"]), (&json!(32), &json!(5000), &json!(4096), &json!(12227)));
        assert_eq!(site["memoryTimeline"]["points"], json!([{"label": "0:00", "vramGb": 2.0, "ramGb": 0.98}]));
    }

    #[test]
    fn what_was_not_measured_is_not_made_up() {
        let (_dir, flight) = flight(false);
        let run = flight.join("measured/run");
        // The runner counted other frames than there are, so the zone gets none.
        let mut result = read_json(&run.join("result.json"));
        result["zones"][1]["capture"]["frames"] = json!(13);
        fs::write(run.join("result.json"), result.to_string()).unwrap();
        let files = of(&flight, &summary());
        let coast = made_json(&files, "coast.json");
        assert!(coast.get("ram_ws_peak_mb").is_none() && coast.get("vram_peak_mb").is_none() && coast["started"].is_null(), "{coast}");
        assert_eq!(coast["total_frames"], json!(20));
        assert!(!files.iter().any(|(name, _)| name.ends_with(".mem.csv") || name.ends_with(".gpu.csv") || name.starts_with("zone-2.frames")));
        let second = made_json(&files, "zone-2.json");
        assert!(second.get("total_frames").is_none() && second.get("avg_fps").is_none());
        assert!(made_json(&files, "run_summary.json")["warnings"].to_string().contains("12 instead of 13"));
        // A flight of VIrage has no result.json.
        fs::remove_file(run.join("result.json")).unwrap();
        assert!(of(&flight, &summary()).is_empty());
    }

    #[test]
    fn a_crash_in_the_route_leaves_a_pass_without_frames() {
        let (_dir, flight) = flight(false);
        let run = flight.join("measured/run");
        let log = fs::read_to_string(run.join("camera.log")).unwrap();
        fs::write(run.join("camera.log"), &log[..log.find("P 5 23000").unwrap()]).unwrap();
        let mut result = read_json(&run.join("result.json"));
        result["zones"][1] = json!({"name": "house", "status": "not_judged", "reason": "the game crashed", "capture": {"frames": null}});
        fs::write(run.join("result.json"), result.to_string()).unwrap();
        let mut summary = summary();
        summary["complete"] = json!(false);
        summary["crash"] = json!({"code": "0xC0000005"});
        let files = of(&flight, &summary);
        let house = made_json(&files, "house.json");
        assert_eq!((&house["crashed"], &house["end"], house.get("total_frames")), (&json!(true), &json!("the game crashed"), None));
        let run = made_json(&files, "run_summary.json");
        assert_eq!((&run["overallStatus"], &run["passes"][0]["crashed"], &run["passes"][1]["crashed"]), (&json!("FAILED"), &json!(false), &json!(true)));
        assert_eq!(run["warnings"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn the_numbers_follow_the_kit() {
        let stats = second_stats(&[60, 60, 0, 0, 0, 0, 0, 60, 20, 61, 60]);
        assert_eq!((&stats["median_fps"], &stats["drops"], &stats["freezes"], &stats["low1_fps"], &stats["max_fps"]), (&json!(20), &json!(1), &json!(1), &json!(0.0), &json!(61)));
        let stats = frame_stats(&[10.0, 20.0, 30.0, 40.0, 110.0]);
        assert_eq!((&stats["median_ms"], &stats["p90_ms"], &stats["longest_ms"], &stats["over100_ms"], &stats["frametime_avg_fps"]), (&json!(30.0), &json!(40.0), &json!(110.0), &json!(1), &json!(23.8)));
        assert_eq!(frame_stats(&[10.0]), json!({"frame_time_source": "none: no frames in the log"}));
        assert_eq!(utc(1_798_228_727_999), "2026-12-25T19:58:47");
    }
}
