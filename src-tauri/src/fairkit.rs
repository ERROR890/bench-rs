//! Universal custom-kit collector. This replaces launching `universal_fairkit.py`
//! for the profile Dora Bench writes. FairKit queue mode stays in the bundled kit.

use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FRAME_COLUMNS: &[&str] = &[
    "frame_time_ms",
    "MsBetweenPresents",
    "msBetweenPresents",
    "FrameTime",
    "frametime",
];

pub fn collect(config_path: &Path) -> Result<(), String> {
    let config_path = config_path.canonicalize().map_err(|e| e.to_string())?;
    let text = fs::read_to_string(&config_path).map_err(|e| e.to_string())?;
    let config: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let profile = config
        .get("output_profile")
        .and_then(Value::as_str)
        .unwrap_or("universal");
    if profile.eq_ignore_ascii_case("fairkit") {
        return Err("FairKit queue mode is still the bundled Python collector.".into());
    }
    let root = config_path
        .parent()
        .ok_or("Collector config has no folder.")?;
    let results_root = resolve_under(
        root,
        config
            .get("results_dir")
            .and_then(Value::as_str)
            .unwrap_or("results"),
    );
    let interval = config
        .get("sample_interval_seconds")
        .and_then(Value::as_f64)
        .unwrap_or(1.0)
        .max(0.25);
    let entries = config
        .get("runs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let entries: Vec<_> = entries
        .into_iter()
        .filter(|entry| entry.get("enabled") != Some(&Value::Bool(false)))
        .collect();
    if entries.is_empty() {
        return Err("no enabled runs in config".into());
    }
    fs::create_dir_all(&results_root).map_err(|e| e.to_string())?;
    for entry in entries {
        run_one(&entry, root, &results_root, interval)?;
    }
    Ok(())
}

fn resolve_under(root: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

fn run_one(entry: &Value, root: &Path, results_root: &Path, interval: f64) -> Result<(), String> {
    let run_id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or("Give each run an ID.")?;
    let gpu_vendor = entry
        .get("gpu_vendor")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_ascii_lowercase();
    if !matches!(gpu_vendor.as_str(), "auto" | "nvidia" | "amd") {
        return Err(format!("{run_id}: gpu_vendor must be auto, nvidia, or amd"));
    }
    let gpu_index = entry.get("gpu_index").and_then(Value::as_i64).unwrap_or(0);
    if gpu_index < 0 {
        return Err(format!("{run_id}: gpu_index must be zero or greater"));
    }
    let output = results_root.join(run_id);
    fs::create_dir_all(&output).map_err(|e| e.to_string())?;
    let schema = root.join("collection.schema.json");
    if schema.is_file() {
        let _ = fs::copy(&schema, output.join("collection.schema.json"));
    }
    let cwd = resolve_under(
        root,
        entry.get("cwd").and_then(Value::as_str).unwrap_or("."),
    );
    stage_save(entry, root, run_id)?;
    let command = command_for(entry)
        .ok_or_else(|| format!("{run_id}: command must be a non-empty array of strings"))?;
    let duration = entry
        .get("duration_seconds")
        .and_then(Value::as_f64)
        .unwrap_or(300.0)
        .max(1.0) as u64;
    let started = SystemTime::now();
    let input_backend = select_input_backend(
        entry
            .get("input_backend")
            .and_then(Value::as_str)
            .unwrap_or("auto"),
    );
    let events = input_events(entry);
    let mut input_error = input_backend_error(&input_backend, &events);
    if let Some(error) = &input_error {
        eprintln!("input disabled: {error}");
    }
    let shot_interval = entry
        .get("screenshot_interval_seconds")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .max(0.0);
    println!("[{run_id}] launching: {}", command[0]);
    let mut screenshot_count = 0u64;
    let mut gpu_sources = Vec::new();
    let exit_code = {
        let log_path = output.join("stdout.log");
        let log = File::create(&log_path).map_err(|e| e.to_string())?;
        let log_err = log.try_clone().map_err(|e| e.to_string())?;
        let mut samples = File::create(output.join("samples.csv")).map_err(|e| e.to_string())?;
        writeln!(samples, "elapsed_s,process_rss_mib,process_cpu_percent,system_ram_used_mib,system_ram_total_mib,gpu_sample_age_s,gpu_vendor,gpu_model,gpu_util_percent,vram_used_mib,vram_total_mib,gpu_metric_source")
            .map_err(|e| e.to_string())?;
        let mut child = Command::new(&command[0]);
        child
            .args(&command[1..])
            .current_dir(&cwd)
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err));
        if let Some(env) = entry.get("environment").and_then(Value::as_object) {
            for (key, value) in env {
                if let Some(value) = value.as_str() {
                    child.env(key, value);
                }
            }
        }
        let mut child = child
            .spawn()
            .map_err(|e| format!("{run_id}: could not launch {}: {e}", command[0]))?;
        let sampler = GpuSampler::start(gpu_vendor.clone(), gpu_index as usize, interval);
        let mut cpu = CpuSample::prime(child.id());
        let run_started = Instant::now();
        let target = Duration::from_secs(duration);
        let mut next_sample = run_started;
        let mut next_event = 0usize;
        let mut next_shot = shot_interval;
        let mut held: Vec<u16> = Vec::new();
        while child.try_wait().map_err(|e| e.to_string())?.is_none()
            && run_started.elapsed() < target
        {
            let elapsed = run_started.elapsed().as_secs_f64();
            while next_event < events.len() && events[next_event].at <= elapsed {
                let event = &events[next_event];
                next_event += 1;
                if input_backend == "ydotool" && input_error.is_none() {
                    match send_ydotool(event) {
                        Ok(code) if event.action == "down" => held.push(code),
                        Ok(code) if event.action == "up" => held.retain(|held| *held != code),
                        Ok(_) => {}
                        Err(error) => {
                            input_error = Some(error.clone());
                            eprintln!("input disabled: {error}");
                            break;
                        }
                    }
                }
            }
            if shot_interval > 0.0 && elapsed >= next_shot {
                let path = output.join("screenshots");
                let _ = fs::create_dir_all(&path);
                screenshot_count += 1;
                if !take_screenshot(&path.join(format!("screen-{screenshot_count:04}.png"))) {
                    screenshot_count -= 1;
                }
                next_shot += shot_interval;
            }
            let (gpu, age) = sampler.snapshot();
            if let Some(source) = &gpu.source {
                if !gpu_sources.contains(source) {
                    gpu_sources.push(source.clone());
                }
            }
            let (rss, cpu_percent) = cpu.read(child.id());
            let (ram_used, ram_total) = system_ram_mib();
            writeln!(
                samples,
                "{},{},{},{},{},{},{},{},{},{},{},{}",
                csv_num(round_digits(elapsed, 2)),
                optional_num(rss),
                optional_num(cpu_percent),
                optional_num(ram_used),
                optional_num(ram_total),
                optional_num(age),
                csv_text(&gpu.vendor),
                csv_text(gpu.model.as_deref().unwrap_or("")),
                optional_num(gpu.util),
                optional_num(gpu.used),
                optional_num(gpu.total),
                csv_text(gpu.source.as_deref().unwrap_or(""))
            )
            .map_err(|e| e.to_string())?;
            let _ = samples.flush();
            next_sample += Duration::from_secs_f64(interval);
            let now = Instant::now();
            if next_sample > now {
                thread::sleep(next_sample - now);
            }
        }
        for code in held {
            let _ = Command::new("ydotool")
                .args(["key", &format!("{code}:0")])
                .output();
        }
        let status = if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
            child.wait().ok()
        } else {
            child.wait().ok()
        };
        sampler.stop();
        status.and_then(|status| status.code()).unwrap_or(-1)
    };
    let capture = frame_csv_path(entry, &cwd);
    let mut frame_summary = summarize_frames(&capture);
    if capture.is_file() {
        let packaged = output.join("frame-capture.csv");
        if capture.canonicalize().ok() != packaged.canonicalize().ok() {
            if fs::copy(&capture, &packaged).is_ok() {
                frame_summary["source"] = json!("frame-capture.csv");
            }
        }
    }
    let finished = SystemTime::now();
    let duration_seconds = finished
        .duration_since(started)
        .map(|d| round_digits(d.as_secs_f64(), 2))
        .unwrap_or(0.0);
    let result = json!({
        "schema": "universalfairkit.run.v2",
        "collection_profile": "universalfairkit.telemetry.v1",
        "run_id": run_id,
        "run_code": null,
        "started_utc": iso8601(started),
        "finished_utc": iso8601(finished),
        "duration_seconds": duration_seconds,
        "exit_code": exit_code,
        "host": host_info(),
        "gpu_metric_sources": gpu_sources,
        "gpu_vendor_preference": gpu_vendor,
        "gpu_index": gpu_index,
        "input_backend": input_backend,
        "metadata": entry.get("metadata").cloned().unwrap_or(json!({})),
        "frame_times": frame_summary,
        "frame_capture_tool": entry.get("frame_capture_tool").cloned().or_else(|| entry.get("capture_tool").cloned()),
        "screenshots": screenshot_count,
        "input_error": input_error,
        "collector": "bench-studio"
    });
    fs::write(
        output.join("run.json"),
        serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let archive = results_root.join(format!("{run_id}.zip"));
    write_result_zip(&output, &archive)?;
    println!(
        "[{run_id}] complete (exit {exit_code}); results: {}",
        output.display()
    );
    println!("[{run_id}] archive: {}", archive.display());
    Ok(())
}

fn stage_save(entry: &Value, root: &Path, run_id: &str) -> Result<(), String> {
    let source = entry
        .get("save_source")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let target = entry
        .get("save_target")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let (Some(source), Some(target)) = (source, target) else {
        return Ok(());
    };
    let src = resolve_under(root, source);
    let dst = resolve_under(root, target);
    if !src.exists() {
        return Err(format!(
            "{run_id}: save_source does not exist: {}",
            src.display()
        ));
    }
    if dst.exists() {
        if dst.is_dir() {
            fs::remove_dir_all(&dst).map_err(|e| e.to_string())?;
        } else {
            fs::remove_file(&dst).map_err(|e| e.to_string())?;
        }
    }
    if src.is_dir() {
        copy_dir(&src, &dst)?;
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(&src, &dst).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = dst.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn command_for(entry: &Value) -> Option<Vec<String>> {
    let os = std::env::consts::OS;
    let value = entry
        .get("platform_commands")
        .and_then(|v| v.get(os))
        .or_else(|| entry.get("command"))?;
    let args = value.as_array()?;
    let args: Option<Vec<_>> = args
        .iter()
        .map(|arg| arg.as_str().map(str::to_owned))
        .collect();
    let args = args?;
    if args.is_empty() || args[0].trim().is_empty() {
        None
    } else {
        Some(args)
    }
}

fn frame_csv_path(entry: &Value, cwd: &Path) -> PathBuf {
    let os = std::env::consts::OS;
    let raw = entry
        .get("platform_frame_csv")
        .and_then(|v| v.get(os))
        .and_then(Value::as_str)
        .or_else(|| entry.get("frame_csv").and_then(Value::as_str))
        .unwrap_or("");
    resolve_under(cwd, raw)
}

struct InputEvent {
    at: f64,
    key: String,
    action: String,
    hold: f64,
}

fn input_events(entry: &Value) -> Vec<InputEvent> {
    let mut events = Vec::new();
    let Some(rows) = entry.get("input_events").and_then(Value::as_array) else {
        return events;
    };
    for row in rows {
        events.push(InputEvent {
            at: row.get("at_seconds").and_then(Value::as_f64).unwrap_or(0.0),
            key: row
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            action: row
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("tap")
                .to_ascii_lowercase(),
            hold: tap_hold_seconds(row.get("hold_seconds").and_then(Value::as_f64)),
        });
    }
    events.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
    events
}

fn tap_hold_seconds(value: Option<f64>) -> f64 {
    value.unwrap_or(0.15).clamp(0.0, 2.0)
}

fn select_input_backend(requested: &str) -> String {
    let requested = requested.to_ascii_lowercase();
    if requested != "auto" {
        return if matches!(requested.as_str(), "pynput" | "ydotool" | "none") {
            requested
        } else {
            "none".into()
        };
    }
    if cfg!(target_os = "linux")
        && (std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var("XDG_SESSION_TYPE").ok().as_deref() == Some("wayland"))
    {
        return if on_path("ydotool") {
            "ydotool".into()
        } else {
            "none".into()
        };
    }
    "pynput".into()
}

fn input_backend_error(backend: &str, events: &[InputEvent]) -> Option<String> {
    if events.is_empty() {
        return None;
    }
    match backend {
        "none" => Some("Wayland detected but ydotool is unavailable; install/configure ydotool or set input_backend to none".into()),
        "pynput" => Some("pynput unavailable; the Rust collector does not inject keys with pynput".into()),
        _ => None,
    }
}

pub(crate) fn ydotool_args(key: &str, action: &str, hold: f64) -> Result<Vec<String>, String> {
    let code = linux_keycode(key)?;
    let action = action.to_ascii_lowercase();
    if !matches!(action.as_str(), "tap" | "down" | "up") {
        return Err(format!("unsupported input action: {action}"));
    }
    let mut command = vec!["ydotool".into(), "key".into()];
    if action == "tap" {
        command.push("-d".into());
        command.push(format!("{}", (hold * 1000.0).round() as i64));
        command.push(format!("{code}:1"));
        command.push(format!("{code}:0"));
    } else {
        let state = if action == "down" { 1 } else { 0 };
        command.push(format!("{code}:{state}"));
    }
    Ok(command)
}

fn send_ydotool(event: &InputEvent) -> Result<u16, String> {
    let args = ydotool_args(&event.key, &event.action, event.hold)?;
    let status = Command::new(&args[0])
        .args(&args[1..])
        .output()
        .map_err(|e| e.to_string())?;
    if !status.status.success() {
        return Err(String::from_utf8_lossy(&status.stderr).trim().to_owned());
    }
    Ok(linux_keycode(&event.key)?)
}

fn linux_keycode(name: &str) -> Result<u16, String> {
    let code = match name.to_ascii_lowercase().as_str() {
        "esc" | "escape" => 1,
        "1" => 2,
        "2" => 3,
        "3" => 4,
        "4" => 5,
        "5" => 6,
        "6" => 7,
        "7" => 8,
        "8" => 9,
        "9" => 10,
        "0" => 11,
        "tab" => 15,
        "q" => 16,
        "w" => 17,
        "e" => 18,
        "r" => 19,
        "t" => 20,
        "y" => 21,
        "u" => 22,
        "i" => 23,
        "o" => 24,
        "p" => 25,
        "enter" | "return" => 28,
        "ctrl" => 29,
        "a" => 30,
        "s" => 31,
        "d" => 32,
        "f" => 33,
        "g" => 34,
        "h" => 35,
        "j" => 36,
        "k" => 37,
        "l" => 38,
        "shift" => 42,
        "z" => 44,
        "x" => 45,
        "c" => 46,
        "v" => 47,
        "b" => 48,
        "n" => 49,
        "m" => 50,
        "alt" => 56,
        "space" => 57,
        "right" => 106,
        "left" => 105,
        "down" => 108,
        "up" => 103,
        _ => {
            return Err(format!(
                "ydotool key not supported by UniversalFAIRkit mapping: {name}"
            ))
        }
    };
    Ok(code)
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path)
            .any(|dir| dir.join(name).is_file() || dir.join(format!("{name}.exe")).is_file())
    })
}

fn take_screenshot(path: &Path) -> bool {
    if !cfg!(target_os = "linux") || !on_path("grim") {
        return false;
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none()
        && std::env::var("XDG_SESSION_TYPE").ok().as_deref() != Some("wayland")
    {
        return false;
    }
    Command::new("grim")
        .arg(path)
        .status()
        .is_ok_and(|status| status.success())
        && path.is_file()
}

struct GpuRow {
    vendor: String,
    model: Option<String>,
    util: Option<f64>,
    used: Option<f64>,
    total: Option<f64>,
    source: Option<String>,
}

impl GpuRow {
    fn empty(vendor: &str) -> Self {
        Self {
            vendor: vendor.to_owned(),
            model: None,
            util: None,
            used: None,
            total: None,
            source: None,
        }
    }
}

struct GpuSampler {
    latest: Arc<Mutex<(GpuRow, Option<Instant>)>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl GpuSampler {
    fn start(vendor: String, index: usize, interval: f64) -> Self {
        let latest = Arc::new(Mutex::new((
            GpuRow::empty(if matches!(vendor.as_str(), "nvidia" | "amd") {
                &vendor
            } else {
                "unknown"
            }),
            None,
        )));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let latest_thread = latest.clone();
        let stop_thread = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_thread.load(std::sync::atomic::Ordering::Relaxed) {
                let started = Instant::now();
                let row = gpu_sample(&vendor, index);
                if let Ok(mut guard) = latest_thread.lock() {
                    *guard = (row, Some(Instant::now()));
                }
                let deadline = started + Duration::from_secs_f64(interval);
                while Instant::now() < deadline
                    && !stop_thread.load(std::sync::atomic::Ordering::Relaxed)
                {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        });
        Self {
            latest,
            stop,
            handle: Some(handle),
        }
    }

    fn snapshot(&self) -> (GpuRow, Option<f64>) {
        let guard = self.latest.lock().ok();
        let Some((row, sampled)) = guard.as_ref().map(|g| (clone_row(&g.0), g.1)) else {
            return (GpuRow::empty("unknown"), None);
        };
        let age = sampled.map(|sampled| round_digits(sampled.elapsed().as_secs_f64(), 3));
        (row, age)
    }

    fn stop(mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn clone_row(row: &GpuRow) -> GpuRow {
    GpuRow {
        vendor: row.vendor.clone(),
        model: row.model.clone(),
        util: row.util,
        used: row.used,
        total: row.total,
        source: row.source.clone(),
    }
}

fn gpu_sample(vendor: &str, index: usize) -> GpuRow {
    let selected = if matches!(vendor, "nvidia" | "amd") {
        vec![vendor.to_owned()]
    } else {
        vec!["nvidia".into(), "amd".into()]
    };
    for name in selected {
        if name == "nvidia" {
            if let Some(row) = nvidia_sample(index) {
                return row;
            }
        } else if let Some(row) = amd_smi_sample(index) {
            return row;
        } else if let Some(row) = amd_sysfs_sample(index) {
            return row;
        }
    }
    GpuRow::empty(if matches!(vendor, "nvidia" | "amd") {
        vendor
    } else {
        "unknown"
    })
}

fn command_output(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut text = String::new();
                std::io::Read::read_to_string(child.stdout.as_mut()?, &mut text).ok()?;
                return Some(text);
            }
            Ok(None) if started.elapsed() > timeout => {
                let _ = child.kill();
                return None;
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    }
}

fn nvidia_sample(index: usize) -> Option<GpuRow> {
    let text = command_output(
        "nvidia-smi",
        &[
            "--query-gpu=name,utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ],
        Duration::from_secs(2),
    )?;
    let line = text.lines().nth(index)?;
    let fields: Vec<_> = line.split(',').map(str::trim).collect();
    if fields.len() < 4 {
        return None;
    }
    Some(GpuRow {
        vendor: "nvidia".into(),
        model: Some(fields[0].to_owned()),
        util: bounded(fields[1].parse().ok(), 0.0, 100.0),
        used: non_negative(fields[2].parse().ok()),
        total: non_negative(fields[3].parse().ok()),
        source: Some("nvidia-smi".into()),
    })
}

fn amd_smi_sample(index: usize) -> Option<GpuRow> {
    let gpu = index.to_string();
    let text = command_output(
        "amd-smi",
        &["metric", "--gpu", &gpu, "--usage", "--mem-usage", "--json"],
        Duration::from_secs(4),
    )?;
    let data: Value = serde_json::from_str(&text).ok()?;
    Some(amd_row_from_json(&data))
}

fn amd_row_from_json(data: &Value) -> GpuRow {
    let utilization = recursive_metric(
        data,
        &[
            "gfxactivity",
            "gpuutil",
            "gpuutilization",
            "gpuusage",
            "gfxutilization",
        ],
    );
    let mut used = recursive_metric(
        data,
        &["vramused", "vramusage", "memoryused", "memused", "usedvram"],
    );
    let mut total = recursive_metric(
        data,
        &[
            "vramtotal",
            "vramtotalsize",
            "memorytotal",
            "memtotal",
            "totalvram",
        ],
    );
    if let Some(section) = recursive_section(data, &["vram", "vramusage", "videomemory"]) {
        if used.is_none() {
            used = recursive_metric(section, &["used", "usedbytes", "usage"]);
        }
        if total.is_none() {
            total = recursive_metric(section, &["total", "totalbytes", "size", "capacity"]);
        }
    }
    let model = recursive_text(data, &["marketname", "gpumodel", "productname"]);
    GpuRow {
        vendor: "amd".into(),
        model,
        util: bounded(utilization, 0.0, 100.0),
        used: non_negative(used.map(|value| value / 1_048_576.0)),
        total: non_negative(total.map(|value| value / 1_048_576.0)),
        source: Some("amd-smi".into()),
    }
}

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(|ch| ch.to_lowercase())
        .collect()
}

fn parse_numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn recursive_metric(node: &Value, aliases: &[&str]) -> Option<f64> {
    match node {
        Value::Object(map) => {
            for (key, value) in map {
                if aliases.contains(&normalize_key(key).as_str()) {
                    if let Some(number) = parse_numeric(value) {
                        return Some(number);
                    }
                }
            }
            map.values()
                .find_map(|value| recursive_metric(value, aliases))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|value| recursive_metric(value, aliases)),
        _ => None,
    }
}

fn recursive_text(node: &Value, aliases: &[&str]) -> Option<String> {
    match node {
        Value::Object(map) => {
            for (key, value) in map {
                if aliases.contains(&normalize_key(key).as_str()) {
                    if let Some(text) = value.as_str() {
                        return Some(text.to_owned());
                    }
                }
            }
            map.values()
                .find_map(|value| recursive_text(value, aliases))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|value| recursive_text(value, aliases)),
        _ => None,
    }
}

fn recursive_section<'a>(node: &'a Value, aliases: &[&str]) -> Option<&'a Value> {
    match node {
        Value::Object(map) => {
            for (key, value) in map {
                if aliases.contains(&normalize_key(key).as_str()) {
                    return Some(value);
                }
            }
            map.values()
                .find_map(|value| recursive_section(value, aliases))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|value| recursive_section(value, aliases)),
        _ => None,
    }
}

fn amd_sysfs_sample(index: usize) -> Option<GpuRow> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let mut cards = Vec::new();
    let entries = fs::read_dir("/sys/class/drm").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("card")
            && !name.contains('-')
            && name[4..].chars().all(|ch| ch.is_ascii_digit()))
        {
            continue;
        }
        let device = entry.path().join("device");
        let Ok(vendor) = fs::read_to_string(device.join("vendor")) else {
            continue;
        };
        if vendor_from_id(vendor.trim()) == Some("amd") {
            cards.push(device);
        }
    }
    cards.sort();
    let card = cards.get(index)?;
    let Ok(busy) = fs::read_to_string(card.join("gpu_busy_percent")) else {
        return None;
    };
    let Ok(used) = fs::read_to_string(card.join("mem_info_vram_used")) else {
        return None;
    };
    let Ok(total) = fs::read_to_string(card.join("mem_info_vram_total")) else {
        return None;
    };
    let Ok(used) = used.trim().parse::<f64>() else {
        return None;
    };
    let Ok(total) = total.trim().parse::<f64>() else {
        return None;
    };
    let used = used / 1048576.0;
    let total = total / 1048576.0;
    Some(GpuRow {
        vendor: "amd".into(),
        model: None,
        util: bounded(busy.trim().parse().ok(), 0.0, 100.0),
        used: non_negative(Some(used)),
        total: non_negative(Some(total)),
        source: Some("linux-sysfs-amdgpu".into()),
    })
}

fn vendor_from_id(value: &str) -> Option<&'static str> {
    match value
        .trim()
        .trim_start_matches("0x")
        .to_ascii_lowercase()
        .as_str()
    {
        "10de" => Some("nvidia"),
        "1002" => Some("amd"),
        "8086" => Some("intel"),
        _ => None,
    }
}

fn bounded(value: Option<f64>, low: f64, high: f64) -> Option<f64> {
    value
        .filter(|value| value.is_finite() && *value >= low && *value <= high)
        .map(|value| round_digits(value, 2))
}

fn non_negative(value: Option<f64>) -> Option<f64> {
    value
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| round_digits(value, 2))
}

struct CpuSample {
    ticks: Option<u64>,
    at: Option<Instant>,
}

impl CpuSample {
    fn prime(pid: u32) -> Self {
        Self {
            ticks: proc_ticks(pid),
            at: Some(Instant::now()),
        }
    }

    fn read(&mut self, pid: u32) -> (Option<f64>, Option<f64>) {
        let ticks = proc_ticks(pid);
        let now = Instant::now();
        let percent = match (self.ticks, ticks, self.at) {
            (Some(previous), Some(current), Some(at)) => {
                let elapsed = now.duration_since(at).as_secs_f64();
                if elapsed > 0.0 {
                    Some(round_digits(
                        ((current.saturating_sub(previous)) as f64) / 100.0 / elapsed * 100.0,
                        2,
                    ))
                } else {
                    None
                }
            }
            _ => None,
        };
        self.ticks = ticks;
        self.at = Some(now);
        (proc_rss_mib(pid), percent)
    }
}

fn proc_ticks(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = text.rsplit_once(')').map(|(_, rest)| rest.trim_start())?;
    let mut fields = rest.split_whitespace();
    fields.nth(10)?;
    let utime: u64 = fields.next()?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    Some(utime + stime)
}

fn proc_rss_mib(pid: u32) -> Option<f64> {
    let text = fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages: f64 = text.split_whitespace().nth(1)?.parse().ok()?;
    Some(round_digits(pages * 4.0 / 1024.0, 2))
}

fn system_ram_mib() -> (Option<f64>, Option<f64>) {
    let Ok(text) = fs::read_to_string("/proc/meminfo") else {
        return (None, None);
    };
    let mut total = None;
    let mut available = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("MemTotal:") {
            total = kib_line(value);
        }
        if let Some(value) = line.strip_prefix("MemAvailable:") {
            available = kib_line(value);
        }
    }
    match (total, available) {
        (Some(total), Some(available)) => (
            Some(round_digits((total - available) / 1024.0, 2)),
            Some(round_digits(total / 1024.0, 2)),
        ),
        _ => (None, None),
    }
}

fn kib_line(value: &str) -> Option<f64> {
    value.split_whitespace().next()?.parse().ok()
}

fn host_info() -> Value {
    let (_used, total) = system_ram_mib();
    json!({
        "os": std::env::consts::OS,
        "os_family": std::env::consts::FAMILY,
        "architecture": std::env::consts::ARCH,
        "python": null,
        "ram_total_mb": total.map(|value| value.round() as u64),
        "gpus": gpu_inventory(),
        "collector": "bench-studio"
    })
}

fn gpu_inventory() -> Vec<Value> {
    if cfg!(windows) {
        windows_gpu_inventory().unwrap_or_default()
    } else if cfg!(target_os = "linux") {
        linux_gpu_inventory(Path::new("/sys/bus/pci/devices"))
    } else {
        Vec::new()
    }
}

fn linux_gpu_inventory(root: &Path) -> Vec<Value> {
    let mut names = Vec::new();
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        names.push(entry.path());
    }
    names.sort();
    let mut devices = Vec::new();
    for dev in names {
        let Ok(vendor) = fs::read_to_string(dev.join("vendor")) else {
            continue;
        };
        let vendor = vendor.trim().to_ascii_lowercase();
        if !matches!(vendor.as_str(), "0x1002" | "0x10de" | "0x8086") {
            continue;
        }
        let Ok(device) = fs::read_to_string(dev.join("device")) else {
            continue;
        };
        let version_path = dev.join("driver").join("module").join("version");
        let driver = fs::read_to_string(&version_path)
            .ok()
            .map(|text| text.trim().to_owned());
        let vendor_id = vendor.trim_start_matches("0x");
        devices.push(json!({
            "vendor": vendor_from_id(vendor_id).unwrap_or("unknown"),
            "model": null,
            "vendor_id": vendor_id,
            "device_id": device.trim().strip_prefix("0x").unwrap_or(device.trim()),
            "driver_version": driver,
        }));
    }
    devices
}

fn windows_gpu_inventory() -> Option<Vec<Value>> {
    let text = command_output(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command",
          "Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,PNPDeviceID | ConvertTo-Json -Compress"],
        Duration::from_secs(4),
    )?;
    windows_controllers(&text)
}

fn windows_controllers(text: &str) -> Option<Vec<Value>> {
    let parsed: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let rows = match parsed {
        Value::Array(rows) => rows,
        other @ Value::Object(_) => vec![other],
        _ => return None,
    };
    Some(rows.into_iter().map(|row| {
        let pnp = row.get("PNPDeviceID").and_then(Value::as_str).unwrap_or("");
        let vendor_id = pnp_field(pnp, "VEN");
        let device_id = pnp_field(pnp, "DEV");
        json!({
            "vendor": vendor_id.as_deref().map(|id| vendor_from_id(id).unwrap_or("unknown")),
            "model": row.get("Name").filter(|value| value.is_string()).cloned().unwrap_or(Value::Null),
            "vendor_id": vendor_id,
            "device_id": device_id,
            "driver_version": row.get("DriverVersion").filter(|value| value.is_string()).cloned().unwrap_or(Value::Null),
        })
    }).collect())
}

fn pnp_field(pnp: &str, key: &str) -> Option<String> {
    let upper = pnp.to_ascii_uppercase();
    let token = format!("{key}_");
    let rest = upper.split(&token).nth(1)?;
    let id: String = rest.chars().take(4).collect();
    (id.len() == 4 && id.chars().all(|ch| ch.is_ascii_hexdigit())).then(|| id.to_ascii_lowercase())
}

pub fn summarize_frames(path: &Path) -> Value {
    let missing = |note: &str| {
        json!({
            "source": if path.as_os_str().is_empty() { Value::Null } else { json!(path.display().to_string()) },
            "frames": 0, "avg_fps": null, "median_ms": null, "p95_ms": null, "p99_ms": null, "note": note
        })
    };
    if !path.is_file() {
        return missing("capture CSV not found");
    }
    let text = match fs::read_to_string(path) {
        Ok(text) => text.trim_start_matches('\u{feff}').to_owned(),
        Err(error) => return missing(&error.to_string()),
    };
    let lines: Vec<_> = text.lines().collect();
    let mut header_at = None;
    let mut column = None;
    for (index, line) in lines.iter().enumerate() {
        let fields = csv_fields(line);
        if let Some(name) = FRAME_COLUMNS
            .iter()
            .copied()
            .find(|name| fields.iter().any(|field| field == name))
        {
            header_at = Some(index);
            column = Some(name);
            break;
        }
    }
    let (Some(header_at), Some(column)) = (header_at, column) else {
        return missing(
            "CSV requires frame_time_ms (also accepts PresentMon/MangoHud frame-time columns)",
        );
    };
    let header = csv_fields(lines[header_at]);
    let Some(position) = header.iter().position(|field| field == column) else {
        return missing("frame time column disappeared");
    };
    let mut times = Vec::new();
    for line in lines.iter().skip(header_at + 1) {
        if line.trim().is_empty() {
            continue;
        }
        let fields = csv_fields(line);
        if let Some(value) = fields
            .get(position)
            .and_then(|value| value.parse::<f64>().ok())
        {
            if value > 0.0 {
                times.push(value);
            }
        }
    }
    if times.is_empty() {
        return missing("no valid frame times");
    }
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = if times.len() % 2 == 1 {
        times[times.len() / 2]
    } else {
        (times[times.len() / 2 - 1] + times[times.len() / 2]) / 2.0
    };
    json!({
        "source": path.display().to_string(),
        "column": column,
        "frames": times.len(),
        "avg_fps": round_digits(1000.0 / mean, 2),
        "median_ms": round_digits(median, 3),
        "p95_ms": round_digits(percentile(&times, 0.95), 3),
        "p99_ms": round_digits(percentile(&times, 0.99), 3),
        "note": null
    })
}

fn percentile(ordered: &[f64], p: f64) -> f64 {
    let index = ((ordered.len() as f64) * p).ceil() as usize - 1;
    ordered[index.min(ordered.len() - 1)]
}

fn csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => {
                fields.push(std::mem::take(&mut field));
            }
            _ => field.push(ch),
        }
    }
    fields.push(field);
    fields
}

fn csv_text(value: &str) -> String {
    if value.contains([',', '"', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn csv_num(value: f64) -> String {
    format_float(value)
}

fn optional_num(value: Option<f64>) -> String {
    value.map(format_float).unwrap_or_default()
}

fn format_float(value: f64) -> String {
    let text = format!("{value}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

fn round_digits(value: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    (value * factor).round() / factor
}

fn iso8601(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = seconds / 86_400;
    let time_of_day = seconds % 86_400;
    let (year, month, day) = civil_date(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}+00:00",
        time_of_day / 3600,
        (time_of_day / 60) % 60,
        time_of_day % 60
    )
}

fn civil_date(days_since_epoch: u64) -> (i32, u32, u32) {
    let z = days_since_epoch as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

fn write_result_zip(folder: &Path, archive: &Path) -> Result<(), String> {
    let file = File::create(archive).map_err(|e| e.to_string())?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for entry in walkdir::WalkDir::new(folder).sort_by_file_name() {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(folder)
            .map_err(|e| e.to_string())?;
        let name = relative.to_string_lossy().replace('\\', "/");
        writer
            .start_file(name, options)
            .map_err(|e| e.to_string())?;
        let bytes = fs::read(entry.path()).map_err(|e| e.to_string())?;
        writer.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    writer.finish().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let target = exe.parent().unwrap().parent().unwrap().parent().unwrap();
        let dir = target.join("fairkit-tests").join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn frame_summary_matches_the_collector_percentile_rule() {
        let dir = scratch("frames");
        let path = dir.join("frames.csv");
        fs::write(&path, "noise\nframe_time_ms,other\n10\n20\n30\n40\n").unwrap();
        let summary = summarize_frames(&path);
        assert_eq!(summary["frames"], 4);
        assert_eq!(summary["column"], "frame_time_ms");
        assert_eq!(summary["avg_fps"], 40.0);
        assert_eq!(summary["median_ms"], 25.0);
        assert_eq!(summary["p95_ms"], 40.0);
        assert_eq!(summary["p99_ms"], 40.0);
        assert_eq!(
            summarize_frames(Path::new("missing.csv"))["note"],
            "capture CSV not found"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn gpu_inventory_reads_pci_vendors_and_windows_pnp_ids() {
        let dir = scratch("pci");
        let nvidia = dir.join("0000-01-00.0");
        let other = dir.join("0000-02-00.0");
        fs::create_dir_all(nvidia.join("driver/module")).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(nvidia.join("vendor"), "0x10DE\n").unwrap();
        fs::write(nvidia.join("device"), "0x2484\n").unwrap();
        fs::write(nvidia.join("driver/module/version"), "580.1\n").unwrap();
        fs::write(other.join("vendor"), "0x1234\n").unwrap();
        fs::write(other.join("device"), "0x0001\n").unwrap();
        let rows = linux_gpu_inventory(&dir);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["vendor"], "nvidia");
        assert_eq!(rows[0]["vendor_id"], "10de");
        assert_eq!(rows[0]["device_id"], "2484");
        assert_eq!(rows[0]["driver_version"], "580.1");
        assert!(rows[0]["model"].is_null());
        let text = r#"{"Name":"GeForce","DriverVersion":"32.0.15.6094","PNPDeviceID":"PCI\\VEN_10DE&DEV_2484&SUBSYS_0"}"#;
        let windows = windows_controllers(text).unwrap();
        assert_eq!(windows[0]["vendor"], "nvidia");
        assert_eq!(windows[0]["model"], "GeForce");
        assert_eq!(windows[0]["device_id"], "2484");
        assert_eq!(
            windows_controllers(r#"{"PNPDeviceID":"PCI\\VEN_1234&DEV_0001"}"#).unwrap()[0]
                ["vendor"],
            "unknown"
        );
    }

    #[test]
    fn amd_smi_json_prefers_named_fields_and_skips_bools() {
        let nested = json!({
            "gpu": [{"GPU Utilization": true, "gfx_activity": 42.126, "market_name": "Navi"}],
            "vram": {"used": 2_097_152, "total": 8_388_608}
        });
        let row = amd_row_from_json(&nested);
        assert_eq!(row.model.as_deref(), Some("Navi"));
        assert_eq!(row.util, Some(42.13));
        assert_eq!(row.used, Some(2.0));
        assert_eq!(row.total, Some(8.0));
        assert_eq!(row.source.as_deref(), Some("amd-smi"));
        let named = json!({"vram_used": 1_048_576, "vram": {"used": 9_999_999}});
        assert_eq!(amd_row_from_json(&named).used, Some(1.0));
    }

    #[test]
    fn ydotool_tap_uses_the_fairkit_key_delay() {
        assert_eq!(
            ydotool_args("enter", "tap", 0.15).unwrap(),
            ["ydotool", "key", "-d", "150", "28:1", "28:0"]
        );
        assert_eq!(
            ydotool_args("enter", "tap", 0.1).unwrap(),
            ["ydotool", "key", "-d", "100", "28:1", "28:0"]
        );
        assert_eq!(
            ydotool_args("enter", "down", 0.15).unwrap(),
            ["ydotool", "key", "28:1"]
        );
        assert!(ydotool_args("not-a-key", "tap", 0.15).is_err());
    }

    #[test]
    fn collector_packages_a_finished_command_without_python() {
        let dir = scratch("run");
        let command = if cfg!(windows) {
            json!(["cmd", "/C", "exit", "0"])
        } else {
            json!(["/bin/true"])
        };
        let config = json!({
            "sample_interval_seconds": 1,
            "results_dir": dir,
            "runs": [{"id": "capture", "duration_seconds": 1, "cwd": dir, "command": command}]
        });
        let path = dir.join("collector-config.json");
        fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        collect(&path).unwrap();
        let archive = dir.join("capture.zip");
        assert!(archive.is_file(), "result zip missing");
        let text = fs::read_to_string(dir.join("capture").join("run.json")).unwrap();
        let result: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(result["exit_code"], 0);
        assert_eq!(result["collector"], "bench-studio");
        assert!(result["host"]["python"].is_null());
        assert!(result["host"]["gpus"].is_array());
        let _ = fs::remove_dir_all(dir);
    }
}
