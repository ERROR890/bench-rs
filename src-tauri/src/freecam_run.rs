//! Freecam benchmark: starts the user's own VIrage (`virage.exe`) as a normal child process, first a
//! warm-up flight that fills the shader cache, then the measured flight. Everything stays in
//! `<work folder>\freecam`; the kits, their results and the game folder are not touched.
use super::*;
use crate::freecam::{self, Console};
use crate::{audit, preflight};

const LOG_TAIL_BYTES: u64 = 16 * 1024 * 1024;

fn flights_root(project: &Value) -> PathBuf {
    let work = work_dir(project);
    if work.as_os_str().is_empty() { work } else { work.join("freecam") }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(|v| v.as_str()).unwrap_or("").trim()
}

fn log(app: &AppHandle, stream: &str, line: String) {
    let _ = app.emit("run:log", json!({"stream": stream, "line": line}));
}

/// The names in front of a build's settings (`LARP_`): from its build-info, else read from the exe,
/// else the family's own.
fn settings_prefixes(work: &Path, slug: &str, exe: &Path, family: &str) -> Vec<String> {
    let info: Value = fs::read_to_string(work.join("build-info").join(format!("{}.json", slug))).ok()
        .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()).unwrap_or(Value::Null);
    let mut found: Vec<String> = match info.get("prefixes") {
        Some(Value::Array(list)) => list.iter().filter_map(|v| v.as_str()).map(str::to_string).collect(),
        Some(Value::String(one)) => vec![one.clone()],
        _ => Vec::new(),
    };
    found.push(text(&info, "envPrefix").to_string());
    let clean = |list: Vec<String>| {
        let mut names: Vec<String> = Vec::new();
        for name in list {
            let name = name.trim().trim_end_matches('_').to_ascii_uppercase();
            if !name.is_empty() && !names.iter().any(|n| n.trim_end_matches('_') == name) { names.push(format!("{}_", name)); }
        }
        names
    };
    let mut names = clean(found);
    if names.is_empty() { names = clean(preflight::probe_exe(exe).map(|probe| probe.prefixes).unwrap_or_default()); }
    if names.is_empty() { names = clean(family::env_prefix_for(family).map(str::to_string).into_iter().collect()); }
    names
}

/// True for a build the kits start with victory-env.ps1, and for one that Setup did not install but whose
/// name or exe is a VIctory fork's.
fn is_victory(work: &Path, slug: &str, name: &str, source: &str, family: &str) -> bool {
    family == "victory"
        || build_files::BuildFiles::open(work, slug).family_or_guess(name, source) == build_files::Family::Victory
}

/// The console profile and switches of the Standard Kit, so freecam uses the same rules as its runs.
fn kit_fair_dir(project: &Value) -> Option<PathBuf> {
    let bundled = find_bundled_assets_root(project).map(|assets| assets.join(STANDARD_KIT_DIR).join("fair"));
    readable_fair_dir([Some(project_root(project).join("fair")), bundled])
}

/// A kit folder that Dora wrote as administrator can be closed to a Dora without those rights. Then the kit
/// that comes with Dora does.
fn readable_fair_dir(folders: [Option<PathBuf>; 2]) -> Option<PathBuf> {
    folders.into_iter().flatten().find(|dir| fs::read(dir.join("switches.json")).is_ok() && fs::read_dir(dir.join("profiles")).is_ok())
}

#[derive(Clone)]
struct Flight {
    app: AppHandle,
    project: Value,
    job_pid: Arc<Mutex<Option<u32>>>,
    job_status: Arc<Mutex<Value>>,
    queue_running: Arc<Mutex<bool>>,
    abort_flag: Arc<Mutex<bool>>,
    started_at: Arc<Mutex<Option<Instant>>>,
    build_active: Arc<Mutex<bool>>,
    queue_mode: bool,
    queue_item_id: Option<String>,
    tool: freecam::Tool,
    slug: String,
    name: String,
    build_exe: PathBuf,
    game_exe: PathBuf,
    prefixes: Vec<String>,
    /// The shader-replace folder of a CNF build, which does not find it on its own.
    shader_replace: Option<PathBuf>,
    /// What the kits set for VIctory-family builds; empty for others.
    victory_env: Vec<(String, std::ffi::OsString)>,
    root: PathBuf,
    fair_dir: PathBuf,
    switches: Value,
    fps_cap: u32,
    skip_warmup: bool,
    /// The NVIDIA shader heap the flight runs with (`nv_heap::ensure`), None without an NVIDIA GPU.
    nvidia_heap: Option<Value>,
}

/// What one flight left behind.
struct Flown {
    report: Option<freecam::Report>,
    log: String,
    /// What virage.exe's exit code means, when it is not 0.
    exit_note: Option<&'static str>,
    /// What the memory watchdog said when it stopped the game.
    guard_stop: Option<String>,
    /// Console values this build does not offer, so it flew with the closest ones.
    closest: Vec<freecam::Closest>,
}

impl Flight {
    fn aborted(&self) -> bool { self.abort_flag.lock().map(|flag| *flag).unwrap_or(false) }

    fn set_live(&self, console: &str, warmup: bool, scene: &str) {
        if let Ok(mut status) = self.job_status.lock() {
            *status = json!({"state": if warmup { "WARM-UP" } else { "FREECAM" }, "running": true, "elapsed": 0.0, "scene": scene,
                "retry": "", "frametime": "-", "draws": "-", "fps": "-", "vram": "-", "label": format!("Freecam {}", console)});
        }
    }

    async fn run(self, consoles: Vec<Console>) {
        let mut all_ok = true;
        let mut reason = String::new();
        let mut zips = Vec::new();
        for console in consoles {
            let (result, zip) = self.run_console(console).await;
            zips.extend(zip);
            if let Err(message) = result {
                all_ok = false;
                log(&self.app, "stderr", format!("Freecam: {}", message));
                reason = message;
                if self.aborted() { break; }
            }
        }
        if let Ok(mut pid) = self.job_pid.lock() { *pid = None; }
        if let Ok(mut status) = self.job_status.lock() { *status = json!({}); }
        if let Ok(mut started) = self.started_at.lock() { *started = None; }
        if let Ok(mut active) = self.build_active.lock() { *active = false; }
        let aborted = self.aborted();
        let status = if aborted { "cancelled" } else if all_ok { "completed" } else { "error" };
        let detail = if status == "completed" {
            String::new()
        } else if !reason.is_empty() {
            reason.clone()
        } else if status == "cancelled" {
            "Cancelled.".to_string()
        } else {
            "Freecam did not complete.".to_string()
        };
        set_queue_status(self.queue_item_id.as_deref(), status, &detail);
        let _ = self.app.emit("run:status", json!({"state": "FINISHED", "code": if all_ok { 0 } else { 1 }, "label": "Freecam", "build": self.slug.clone(), "status": status, "detail": reason}));
        let _ = self.app.emit("run:completed", json!({"ok": all_ok, "freecam": true, "reason": reason, "zips": zips}));
        if self.queue_mode {
            let still_queue = self.queue_running.lock().ok().map(|q| *q).unwrap_or(false);
            if !aborted && still_queue {
                spawn_run_queue_after_flight(self.app.clone()).await;
            } else if let Ok(mut q) = self.queue_running.lock() {
                *q = false;
            }
        }
    }

    /// Flies one console and packs the results, whatever came of it. Returns the ZIP too.
    async fn run_console(&self, console: Console) -> (Result<(), String>, Option<String>) {
        let started_utc = memguard::utc_now_rfc3339();
        let stamp: String = started_utc.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let flight = self.root.join(format!("{}-{}-{}", stamp, self.slug, console.id()));
        let result = self.fly_console(console, &flight, &started_utc).await;
        // Without a flight there are no results.
        if !flight.join("freecam.json").is_file() { return (result, None); }
        let project = self.project.clone();
        let packed = tokio::task::spawn_blocking(move || flight_zip::write(&flight, &project)).await.unwrap_or_else(|err| Err(err.to_string()));
        let zip = match packed {
            Ok((zip, unread)) => {
                if !unread.is_empty() { log(&self.app, "stderr", format!("Freecam: not in the results ZIP, because they could not be read: {}", unread.join(", "))); }
                log(&self.app, "stdout", format!("Freecam: results ZIP: {}", display_path(&zip)));
                Some(display_path(&zip))
            }
            Err(message) => {
                log(&self.app, "stderr", format!("Freecam: no results ZIP. {}", message));
                None
            }
        };
        (result, zip)
    }

    async fn fly_console(&self, console: Console, flight: &Path, started_utc: &str) -> Result<(), String> {
        let label = console.label();
        fs::create_dir_all(flight).map_err(|err| format!("Could not create {}: {}", display_path(flight), err))?;
        let cache_root = self.root.join("cache");
        let cache = cache_root.join(format!("{}-{}", self.slug, console.id()));
        fs::create_dir_all(&cache).map_err(|err| format!("Could not create {}: {}", display_path(&cache), err))?;
        let ini = self.fair_dir.join("profiles").join(format!("{}.ini", console.id()));
        let ini = fs::read_to_string(&ini).map_err(|err| format!("The kit's console profile {} could not be read: {}", display_path(&ini), err))?;
        let settings = freecam::write_title_settings(&ini, self.fps_cap, &flight.join("settings"))
            .map_err(|err| format!("Could not write the console settings: {}", err))?;
        log(&self.app, "stdout", format!("Freecam: {} at {} settings, frame rate cap {}. Results: {}", self.name, label, self.fps_cap, display_path(flight)));

        let mut warmup = None;
        let mut wiped = None;
        if !self.skip_warmup {
            let wipe = freecam::clear_cache(&cache, &cache_root)?;
            log(&self.app, "stdout", format!("Freecam: cleared this build's freecam shader cache ({} files, {} in use).", wipe.removed, wipe.locked));
            wiped = Some(wipe.locked == 0);
            let mut flown = self.fly(&console, true, flight, &cache, &settings).await?;
            // Freezes are common while shaders compile. The cache keeps what is done, so a second try gets further.
            if flown.report.as_ref().is_some_and(|report| report.froze) && !self.aborted()
                && fs::rename(flight.join("warmup"), flight.join("warmup-frozen")).is_ok() {
                log(&self.app, "stdout", "Freecam: the game froze during the warm-up, so it flies once more. The compiled shaders are kept.".to_string());
                tokio::time::sleep(Duration::from_secs(2)).await;
                match self.fly(&console, true, flight, &cache, &settings).await {
                    Ok(again) => flown = again,
                    Err(message) => {
                        self.save(&console, flight, started_utc, Some(&flown), None, wiped);
                        return Err(message);
                    }
                }
            }
            let zones = flown.report.as_ref().map(|r| r.passes.iter().filter(|p| matches!(p.status.as_str(), "complete" | "contaminated")).count()).unwrap_or(0);
            if self.aborted() || zones == 0 {
                self.save(&console, flight, started_utc, Some(&flown), None, wiped);
                return Err(if self.aborted() { "Cancelled.".to_string() } else { self.failure("The warm-up flight finished no zone", &flown) });
            }
            warmup = Some(flown);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        // The warm-up shows which console values this build does not offer.
        let closest = match &warmup {
            Some(flown) => freecam::closest_values(&flown.log),
            None => freecam::earlier_warmup_log(&self.root, &self.slug, &console, &self.build_exe)
                .and_then(|log| audit::read_log_tail(&log, LOG_TAIL_BYTES).ok())
                // Flights from before Dora chose the console ran as a Series X.
                .filter(|log| audit::other_console(log, console.id()).is_none())
                .map(|log| freecam::closest_values(&log)).unwrap_or_default(),
        };
        if !closest.is_empty() {
            freecam::write_title_settings(&freecam::with_closest(&ini, &closest), self.fps_cap, &flight.join("settings"))
                .map_err(|err| format!("Could not write the console settings: {}", err))?;
            for value in &closest {
                log(&self.app, "stdout", format!("Freecam: this build does not offer {} {}, so the measured flight uses {}, the closest available.", value.key, value.want, value.used));
            }
        }
        let measured = match self.fly(&console, false, flight, &cache, &settings).await {
            Ok(measured) => Flown { closest, ..measured },
            Err(message) => {
                // The warm-up flight is a result too.
                if warmup.is_some() { self.save(&console, flight, started_utc, warmup.as_ref(), None, wiped); }
                return Err(message);
            }
        };
        self.save(&console, flight, started_utc, warmup.as_ref(), Some(&measured), wiped);
        if self.aborted() { return Err("Cancelled.".to_string()); }
        match measured.report.as_ref().filter(|report| report.complete()) {
            Some(report) => {
                let low = report.low1.map(|fps| format!(", {:.1} FPS 1% low", fps)).unwrap_or_default();
                log(&self.app, "stdout", format!("Freecam: {} finished, {:.1} FPS average{}, {} frames.", label, report.fps.unwrap_or(0.0), low, report.frames));
                Ok(())
            }
            None => Err(self.failure("The measured flight is not complete", &measured)),
        }
    }

    fn failure(&self, what: &str, flown: &Flown) -> String {
        if let Some(stop) = &flown.guard_stop { return format!("{}: {}", what, stop.trim_end_matches('.')); }
        let report = flown.report.as_ref();
        let cause = audit::classify_crash(&flown.log, report.and_then(|r| r.game_exit_code)).map(|crash| format!("{}. {}", crash.title, crash.advice))
            .or_else(|| report.and_then(|r| r.reason.clone()))
            .or_else(|| flown.exit_note.map(str::to_string))
            .unwrap_or_else(|| "the Live Console shows what VIrage reported".to_string());
        format!("{}: {}", what, cause.trim_end_matches('.'))
    }

    /// One start of virage.exe, up to its end.
    async fn fly(&self, console: &Console, warmup: bool, flight: &Path, cache: &Path, settings: &Path) -> Result<Flown, String> {
        if self.aborted() { return Err("Cancelled.".to_string()); }
        let runs_dir = flight.join(if warmup { "warmup" } else { "measured" });
        fs::create_dir_all(&runs_dir).map_err(|err| format!("Could not create {}: {}", display_path(&runs_dir), err))?;
        let plan = freecam::Plan {
            build_exe: self.build_exe.clone(), game_exe: self.game_exe.clone(),
            console: *console, prefixes: self.prefixes.clone(), title_settings: Some(settings.to_path_buf()), cache_dir: cache.to_path_buf(),
            runs_dir: runs_dir.clone(),
        };
        let mut command = tokio::process::Command::new(&self.tool.exe);
        command.args(freecam::arguments(&plan)).current_dir(flight)
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        family::clear_family_env_tokio(&mut command);
        for (name, _) in std::env::vars().filter(|(name, _)| ["BENCH", "VIRAGE_"].iter().any(|p| name.to_ascii_uppercase().starts_with(p))) {
            command.env_remove(name);
        }
        for (name, value) in freecam::environment(&self.switches, &self.prefixes, console, self.fps_cap) {
            match value { Some(value) => command.env(name, value), None => command.env_remove(name) };
        }
        for (name, value) in &self.victory_env { command.env(name, value); }
        if let Some(dir) = &self.shader_replace { command.env("LARP_SHADER_REPLACE", dir); }
        let which = if warmup { "Warm-up" } else { "Measured" };
        self.set_live(console.label(), warmup, "Starting");
        let mut child = no_window_async(&mut command).spawn().map_err(|err| format!("Could not start virage.exe: {}", err))?;
        if let Ok(mut pid) = self.job_pid.lock() { *pid = child.id(); }
        if let Ok(mut started) = self.started_at.lock() { *started = Some(Instant::now()); }
        // An Abort that came in before the PID was stored has not killed anything yet.
        if self.aborted() { let _ = child.start_kill(); }
        log(&self.app, "stdout", format!("Freecam: {} flight started. The first start can take long while shaders compile.", which));

        let stderr_task = child.stderr.take().map(|pipe| tokio::spawn(forward(self.app.clone(), pipe, "stderr", |_| {})));
        let stdout_task = child.stdout.take().map(|pipe| {
            let (app, status) = (self.app.clone(), self.job_status.clone());
            tokio::spawn(forward(self.app.clone(), pipe, "stdout", move |line| {
                let Some(progress) = freecam::progress(line) else { return };
                let scene = format!("{} zone {}/{}, {}", which, progress.zone, progress.zones, progress.phase);
                update_job_metric(&status, "scene", &scene);
                let _ = app.emit("run:telemetry", json!({"scene": scene, "progress": progress.fraction}));
            }))
        });
        let guard_log = self.app.clone();
        let guard_stop = Arc::new(Mutex::new(None::<String>));
        let guard_said = guard_stop.clone();
        let guard = child.id().map(|pid| memguard::start(pid, bench_game_names(&self.build_exe.to_string_lossy(), &self.game_exe.to_string_lossy()),
            None, runs_dir.clone(), memguard::MemGuardConfig::default(), move |report| {
                let message = memguard_message(report);
                if !report.killed.is_empty() { if let Ok(mut said) = guard_said.lock() { *said = Some(message.clone()); } }
                log(&guard_log, "stderr", message);
            }));

        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let exit = loop {
            tokio::select! {
                result = child.wait() => break result.ok().and_then(|status| status.code()).unwrap_or(-1),
                _ = tick.tick() => {
                    let dir = runs_dir.clone();
                    if let Ok(Some(fps)) = tokio::task::spawn_blocking(move || live_fps(&dir)).await {
                        update_job_metric(&self.job_status, "fps", &fps);
                        let _ = self.app.emit("run:telemetry", json!({"fps": fps}));
                    }
                }
            }
        };
        if let Ok(mut pid) = self.job_pid.lock() { *pid = None; }
        if let Some(guard) = guard { let _ = tokio::task::spawn_blocking(move || guard.stop()).await; }
        for task in [stdout_task, stderr_task].into_iter().flatten() { let _ = tokio::time::timeout(Duration::from_secs(5), task).await; }

        let exit_note = freecam::explain_exit(exit).filter(|_| exit != 0 && !self.aborted());
        if let Some(meaning) = exit_note {
            log(&self.app, "stderr", format!("Freecam: virage.exe ended with code {}. {}", exit, meaning));
        }
        let read = tokio::task::spawn_blocking(move || {
            let run = freecam::find_run(&runs_dir)?;
            let log = audit::read_log_tail(&run.join("victory.log"), LOG_TAIL_BYTES).unwrap_or_default();
            freecam::read_report(&run).map(|mut report| {
                let mut exit_note = exit_note;
                // Code 3 is VIrage's "contaminated", which read_report takes back when only Windows Defender caused it.
                if exit == 3 && report.complete() { exit_note = None; }
                if report.explained() { exit_note = None; }
                if exit_note.is_some() && exit == 14 && freecam::never_counted(&run) {
                    exit_note = Some(freecam::NEVER_COUNTED);
                    report.reason = Some(freecam::NEVER_COUNTED.to_string());
                }
                Flown { report: Some(report), log, exit_note, guard_stop: None, closest: Vec::new() }
            })
        }).await.map_err(|err| err.to_string())?;
        let mut flown = read.unwrap_or_else(|err| {
            if !self.aborted() { log(&self.app, "stderr", format!("Freecam: {}", err)); }
            Flown { report: None, log: String::new(), exit_note, guard_stop: None, closest: Vec::new() }
        });
        flown.guard_stop = guard_stop.lock().ok().and_then(|mut said| said.take());
        Ok(flown)
    }

    /// Writes freecam.json (numbers) and gate_receipt.json (log check) into the flight folder.
    fn save(&self, console: &Console, flight: &Path, started_utc: &str, warmup: Option<&Flown>, measured: Option<&Flown>, wiped: Option<bool>) {
        let meta = freecam::Meta { build: &self.name, console: *console, fps_cap: self.fps_cap, started_utc, tool: &self.tool };
        let warm_report = warmup.and_then(|flown| flown.report.as_ref());
        let report = measured.and_then(|flown| flown.report.as_ref());
        let mut summary = freecam::summary(&meta, warm_report, report);
        summary["slug"] = json!(self.slug);
        // Which kit rules it flew with; flights without this are from before the rules had a version.
        summary["rules"] = self.switches["rules"].clone();
        summary["nvidia_heap"] = json!(self.nvidia_heap);
        summary["cancelled"] = json!(self.aborted());
        summary["note"] = json!(measured.or(warmup).and_then(|flown| flown.exit_note));
        if let Some(flown) = measured.or(warmup) {
            if !flown.report.as_ref().is_some_and(|r| r.complete()) {
                // The game's exit code only says that it was ended, so it is no crash.
                if let Some(stop) = &flown.guard_stop {
                    summary["watchdog"] = json!(stop);
                    summary["note"] = Value::Null;
                } else if let Some(crash) = audit::classify_crash(&flown.log, flown.report.as_ref().and_then(|r| r.game_exit_code)) {
                    summary["crash"] = json!({"code": crash.code, "title": crash.title, "advice": crash.advice});
                }
            }
        }
        if let Some(measured) = measured.filter(|flown| flown.report.is_some()) {
            let expect = fs::read_to_string(self.fair_dir.join("profiles").join(format!("{}.expect", console.id()))).unwrap_or_default();
            let cuts: Value = fs::read_to_string(self.fair_dir.join("cuts.json")).ok()
                .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()).unwrap_or(Value::Null);
            let mut expect = audit::parse_expect(&expect);
            for value in &measured.closest { expect.insert(value.key.clone(), value.used.clone()); }
            summary["closest_values"] = json!(measured.closest);
            let mut checked = audit::audit(&audit::Input {
                cold_log: warmup.map(|flown| flown.log.as_str()).unwrap_or(""),
                measured_log: &measured.log,
                console: console.id(),
                expect: &expect,
                cuts: &audit::parse_cuts(&cuts),
                fps_cap: self.fps_cap,
                frames: report.map(|r| r.frames).unwrap_or(0),
                cold_cache_wiped: wiped,
                frame_generation_off: None,
                completed: report.is_some_and(|r| r.complete()),
            });
            if let Some(reason) = freecam::substitute_reason(&summary) {
                summary["comparable"] = json!(false);
                checked.hold(&reason);
            }
            let run_status = if report.is_some_and(|r| r.complete()) { "COMPLETED" } else { "FAILED" };
            let run_dir = flight.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mut receipt = checked.to_json(&run_dir, &memguard::utc_now_rfc3339(), run_status);
            receipt["closest_values"] = json!(measured.closest);
            receipt["comparable"] = summary["comparable"].clone();
            receipt["rules"] = self.switches["rules"].clone();
            summary["check"] = json!({"overall": receipt["overall"], "gates": receipt["gates"], "parity": receipt["parity"],
                "findings": checked.findings.iter().map(|f| json!({"what": f.what, "evidence": f.evidence})).collect::<Vec<_>>()});
            self.write_json(&flight.join("gate_receipt.json"), &receipt);
        }
        self.write_json(&flight.join("freecam.json"), &summary);
    }

    fn write_json(&self, path: &Path, value: &Value) {
        let result = serde_json::to_string_pretty(value).map_err(|err| err.to_string())
            .and_then(|body| fs::write(path, body).map_err(|err| err.to_string()));
        if let Err(err) = result { log(&self.app, "stderr", format!("Freecam: could not write {}: {}", display_path(path), err)); }
    }
}

/// Sends each line of a pipe to the Live Console. Reads bytes, so a line that is not UTF-8 cannot
/// stop the reading and block the child.
async fn forward(app: AppHandle, pipe: impl tokio::io::AsyncRead + Unpin, stream: &'static str, mut on_line: impl FnMut(&str)) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut lines = BufReader::new(pipe).split(b'\n');
    while let Ok(Some(bytes)) = lines.next_segment().await {
        let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
        on_line(&line);
        log(&app, stream, line);
    }
}

/// The newest "<number> fps" the build printed, from the end of its log.
fn live_fps(runs_dir: &Path) -> Option<String> {
    let run = fs::read_dir(runs_dir).ok()?.flatten().map(|entry| entry.path()).find(|path| path.is_dir())?;
    last_fps(&audit::strip_ansi(&audit::read_log_tail(&run.join("victory.log"), 16 * 1024).ok()?))
}

fn last_fps(log: &str) -> Option<String> {
    log.lines().rev().find_map(|line| {
        let before = &line[..line.to_ascii_lowercase().find(" fps")?];
        let value: f64 = before.rsplit(|c: char| !(c.is_ascii_digit() || c == '.')).next()?.parse().ok()?;
        (0.5..=2000.0).contains(&value).then(|| format!("{:.1}", value))
    })
}

/// The VIrage that comes with Dora: the `virage` folder beside its program. `None` when it is not there.
fn bundled_tool(program: Option<&Path>) -> Option<PathBuf> {
    let folder = program?.parent()?.join("virage");
    folder.join("virage.exe").is_file().then_some(folder)
}

/// The VIrage to fly with: the folder the user chose, or else the one that comes with Dora.
fn tool_folder(project: &Value, program: Option<&Path>) -> Option<PathBuf> {
    let chosen = text(project, "freecam_tool").trim();
    if chosen.is_empty() { bundled_tool(program) } else { Some(PathBuf::from(chosen)) }
}

fn tool_state(project: &Value) -> Value {
    let path = text(project, "freecam_tool");
    let Some(folder) = tool_folder(project, std::env::current_exe().ok().as_deref()) else {
        return json!({"path": "", "ok": false, "message": ""});
    };
    match freecam::find_tool(&folder) {
        Ok(tool) => json!({"path": path, "ok": true, "version": tool.version, "verified": tool.verified,
            "bundled": path.trim().is_empty()}),
        Err(message) => json!({"path": path, "ok": false, "message": message}),
    }
}

#[tauri::command]
pub(crate) async fn freecam_state() -> Value {
    tokio::task::spawn_blocking(|| {
        let st = read_state();
        let project = active_project(&st);
        let root = flights_root(project);
        let mut history = if root.as_os_str().is_empty() { Vec::new() } else { freecam::history(&root) };
        for flight in history.iter_mut() { flight["outcome"] = outcome::of_flight(flight); }
        json!({"tool": tool_state(project), "root": root.to_string_lossy(),
            "game": text(project, "game"), "history": history})
    }).await.unwrap_or(Value::Null)
}

#[tauri::command]
pub(crate) fn set_freecam_tool(path: String) -> Result<Value, String> {
    let path = path.trim().trim_matches('"').to_string();
    let back_to_bundled = path.is_empty() && bundled_tool(std::env::current_exe().ok().as_deref()).is_some();
    if back_to_bundled {
        // An empty field means the VIrage that comes with Dora.
    } else if let Err(message) = freecam::find_tool(Path::new(&path)) { return Ok(json!({"ok": false, "message": message})); }
    let mut st = read_state();
    let idx = active_index(&st);
    st["projects"][idx]["freecam_tool"] = json!(path);
    write_state(&st)?;
    Ok(json!({"ok": true, "message": "VIrage folder saved."}))
}

/// Packs the results of a flight that has no ZIP, such as one an older Dora flew.
#[tauri::command]
pub(crate) async fn zip_flight(dir: String) -> Value {
    let project = active_project(&read_state()).clone();
    let root = flights_root(&project);
    let packed = tokio::task::spawn_blocking(move || {
        let flight = PathBuf::from(dir.trim());
        let real = |path: &Path| fs::canonicalize(path).ok();
        // Only a flight of Dora's own, so the page cannot pack another folder.
        if real(&root).is_none() || flight.parent().and_then(real) != real(&root) || !flight.join("freecam.json").is_file() {
            return Err(format!("Not a freecam flight: {}", display_path(&flight)));
        }
        flight_zip::write(&flight, &project)
    }).await.unwrap_or_else(|err| Err(err.to_string()));
    match packed {
        Ok((zip, _)) => json!({"ok": true, "zip": display_path(&zip)}),
        Err(message) => json!({"ok": false, "message": message}),
    }
}

/// `consoles`: "series-s", "series-x" or "both". Refuses with a message when something is wrong.
#[tauri::command]
pub(crate) async fn start_freecam(app: AppHandle, state: State<'_, AppState>, slug: String, consoles: String, fps_cap: u32, skip_warmup: bool) -> Result<Value, String> {
    let refuse = |message: String| Ok(json!({"ok": false, "message": message}));
    if state.job_pid.lock().map(|pid| pid.is_some()).unwrap_or(false) { return refuse("A run is already active.".into()); }
    let consoles = match consoles.as_str() {
        "both" => vec![Console::S, Console::X],
        one => match Console::parse(one) {
            Ok(console) => vec![console],
            Err(message) => return refuse(message),
        },
    };
    let (pid, active) = (state.job_pid.lock().ok().and_then(|pid| *pid), state.build_active.lock().map(|active| *active).unwrap_or(false));
    if let Err(message) = may_start(pid, active) { return refuse(message.to_string()); }
    if let Ok(mut flag) = state.abort_flag.lock() { *flag = false; }
    launch_flight(app, AppStateParts::from(&*state), slug, consoles, fps_cap, skip_warmup, None, false).await
}

/// Starts a queued freecam flight with the default console settings, 240 fps cap and warm-up.
pub(crate) async fn start_selected_flight(app: AppHandle, state: &AppState, item: Value, queue_mode: bool) -> Result<Value, String> {
    let slug = text(&item, "slug").to_string();
    launch_flight(app, AppStateParts::from(state), slug, vec![Console::DEFAULT], 240, false, Some(item), queue_mode).await
}

async fn launch_flight(app: AppHandle, parts: AppStateParts, slug: String, consoles: Vec<Console>, fps_cap: u32, skip_warmup: bool, selected: Option<Value>, queue_mode: bool) -> Result<Value, String> {
    let refuse = |message: String| Ok(json!({"ok": false, "message": message}));
    if parts.job_pid.lock().map(|pid| pid.is_some()).unwrap_or(false) { return refuse("A run is already active.".into()); }
    let queue_item_id = selected.as_ref().and_then(|item| item.get("id")).and_then(|v| v.as_str())
        .filter(|id| !id.is_empty()).map(|id| id.to_string());
    let flight = {
        let app_for_prepare = app.clone();
        let parts_for_prepare = parts.clone();
        let item_id_for_prepare = queue_item_id.clone();
        match tokio::task::spawn_blocking(move || prepare(app_for_prepare, parts_for_prepare, slug, fps_cap, skip_warmup, selected, queue_mode, item_id_for_prepare)).await.map_err(|err| err.to_string())? {
            Ok(flight) => flight,
            Err(message) => {
                if let Some(id) = queue_item_id.as_deref() { set_queue_status(Some(id), "error", &message); }
                return refuse(message);
            }
        }
    };
    // Abort while the checks above ran.
    if parts.abort_flag.lock().map(|flag| *flag).unwrap_or(false) {
        set_queue_status(queue_item_id.as_deref(), "cancelled", "Cancelled.");
        return refuse("Cancelled.".into());
    }
    {
        let mut active = parts.build_active.lock().map_err(|_| "Dora's run state is broken. Restart Dora.".to_string())?;
        let running = parts.job_pid.lock().ok().and_then(|pid| *pid);
        if let Err(message) = may_start(running, *active) {
            drop(active);
            if let Some(id) = queue_item_id.as_deref() { set_queue_status(Some(id), "error", message); }
            return refuse(message.to_string());
        }
        *active = true;
    }
    if let Some(id) = queue_item_id.as_deref() { set_queue_status(Some(id), "running", ""); }
    let name = flight.name.clone();
    let message = format!("Freecam started for {}", name);
    tokio::spawn(flight.run(consoles));
    Ok(json!({"ok": true, "message": message, "name": name}))
}

/// The shared parts of `AppState`, so the checks can run off the async thread.
#[derive(Clone)]
struct AppStateParts {
    job_pid: Arc<Mutex<Option<u32>>>,
    job_status: Arc<Mutex<Value>>,
    queue_running: Arc<Mutex<bool>>,
    abort_flag: Arc<Mutex<bool>>,
    started_at: Arc<Mutex<Option<Instant>>>,
    build_active: Arc<Mutex<bool>>,
}

impl From<&AppState> for AppStateParts {
    fn from(state: &AppState) -> Self {
        Self { job_pid: state.job_pid.clone(), job_status: state.job_status.clone(), queue_running: state.queue_running.clone(),
            abort_flag: state.abort_flag.clone(), started_at: state.started_at.clone(), build_active: state.build_active.clone() }
    }
}

fn prepare(app: AppHandle, state: AppStateParts, slug: String, fps_cap: u32, skip_warmup: bool, selected: Option<Value>, queue_mode: bool, queue_item_id: Option<String>) -> Result<Flight, String> {
    let st = read_state();
    let project = active_project(&st);
    let mut slug = slug.trim().to_string();
    if slug.is_empty() && selected.is_none() { return Err("Choose a build first.".into()); }
    let item = match selected {
        Some(item) => {
            if slug.is_empty() { slug = text(&item, "slug").trim().to_string(); }
            if slug.is_empty() { return Err("Choose a build first.".into()); }
            item
        }
        None => choose_run_item(project, Some(slug.clone()), false)?,
    };
    let name = project_builds(project).iter().find(|card| text(card, "slug") == slug)
        .map(|card| text(card, "name").to_string()).filter(|name| !name.is_empty()).unwrap_or_else(|| slug.clone());
    let source = build_source_for(project, &item, &slug);
    if let Some(reason) = blocked_build_reason(&slug, &name, &source) { return Err(reason); }
    let tool = tool_folder(project, std::env::current_exe().ok().as_deref())
        .ok_or("Choose the folder with virage.exe first.")?;
    let tool = freecam::find_tool(&tool)?;
    log(&app, "stdout", match tool.version.as_deref() {
        Some(freecam::FORK_VERSION) => format!("Freecam: VIrage {}.", freecam::FORK_VERSION),
        version => format!("Freecam: VIrage {}, not the version that comes with Dora. It flies by its own rules.", version.unwrap_or("of an unknown version")),
    });
    let build_exe = PathBuf::from(resolve_executable_path(project, &item, &slug));
    if !build_exe.is_file() { return Err(format!("'{}' is not built yet. Press Build first.", name)); }
    if preflight::probe_exe(&build_exe).is_ok_and(|probe| probe.vulkan_only()) { return Err(freecam::vulkan_message(&name)); }
    let game_exe = PathBuf::from(text(project, "game"));
    if !game_exe.is_file() { return Err("Set the game's exe in Settings first.".into()); }
    let work = work_dir(project);
    let root = flights_root(project);
    if root.as_os_str().is_empty() { return Err("Set the build destination in Settings first.".into()); }
    let family = family::resolve_family(&[&family::exe_stem(&build_exe.to_string_lossy()), &slug, &name, &source]);
    let problems = pre_run_findings(&build_exe, &game_exe, family);
    if let Some(stop) = problems.iter().find(|p| matches!(p.level, preflight::Level::Block)) { return Err(stop.message.clone()); }
    for problem in &problems { log(&app, "stderr", format!("Note: {}", problem.message)); }
    let fair_dir = kit_fair_dir(project).ok_or("The Save-Game Kit (kit4) console profiles were not found.")?;
    let switches = fs::read_to_string(fair_dir.join("switches.json")).ok()
        .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok())
        .ok_or("The Save-Game Kit (kit4) switches.json could not be read.")?;
    let prefixes = settings_prefixes(&work, &slug, &build_exe, family);
    if prefixes.is_empty() {
        log(&app, "stderr", "Note: Dora could not find the settings names of this build, so the console settings may not reach it.".into());
    }
    let shader_replace = if family == "cnf" { build_exe.parent().and_then(|dir| preflight::resolve_shader_replace(dir, None)) } else { None };
    let victory_env = if is_victory(&work, &slug, &name, &source, family) {
        let fsr = freecam::fsr_folder(&work);
        if fsr.is_none() {
            log(&app, "stderr", "Note: AMD's FSR files are not in the build destination (runtimes\\fsr). Setup downloads them. A build that needs them for the Series S picture, such as ReVIve, can't fly as a Series S without them.".into());
        }
        freecam::victory_environment(&prefixes, fsr.as_deref())
    } else { Vec::new() };
    // Last, so a flight that is refused changes nothing in the driver.
    let nvidia_heap = ensure_nvidia_heap(resolve_build_config(project, &item, &slug).nvidia_heap_mb, &build_exe);
    if let Some(heap) = &nvidia_heap { log(&app, if heap["state"] == "active" { "stdout" } else { "stderr" }, nv_heap::log_line(heap)); }
    Ok(Flight { app, project: project.clone(), nvidia_heap, job_pid: state.job_pid, job_status: state.job_status, queue_running: state.queue_running,
        abort_flag: state.abort_flag, started_at: state.started_at, build_active: state.build_active,
        queue_mode, queue_item_id, tool, slug, name, build_exe, game_exe, prefixes, shader_replace, victory_env, root, fair_dir, switches,
        fps_cap: if fps_cap == 0 { 240 } else { fps_cap.min(1000) }, skip_warmup })
}

/// Read-only checks of the chosen files. Kit runs show them as notes and go on; freecam stops at a block.
pub(crate) fn pre_run_findings(build_exe: &Path, game_exe: &Path, family: &str) -> Vec<preflight::Finding> {
    let mods = build_exe.parent().map(|dir| dir.join("mods")).filter(|dir| dir.is_dir());
    let mut findings = preflight::check(&preflight::Input { build_exe, game_exe, mods_dir: mods.as_deref(), family, shader_replace: None });
    // The kit names each engine exe after its build (`shadder-run\shadder.exe`), so such a name says nothing there.
    if made_by_kit(build_exe) { findings.retain(|finding| finding.code != "gui_launcher"); }
    findings
}

/// True for `<slug>-run\<slug>.exe`, where the kit puts the engine it built.
fn made_by_kit(exe: &Path) -> bool {
    let name = |part: Option<&std::ffi::OsStr>| part.map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let stem = name(exe.file_stem());
    !stem.is_empty() && name(exe.parent().and_then(Path::file_name)) == format!("{}-run", stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kit_folder_that_cannot_be_read_is_passed_over() {
        let dir = build_repairs::ScratchFolder::new("fairdir").unwrap();
        let (own, bundled) = (dir.0.join("own"), dir.0.join("bundled"));
        for folder in [&own, &bundled] { fs::create_dir_all(folder.join("profiles")).unwrap(); }
        // A folder in place of the file: it is there, but reading it fails, as without the rights.
        fs::create_dir(own.join("switches.json")).unwrap();
        fs::write(bundled.join("switches.json"), "{}").unwrap();
        assert_eq!(readable_fair_dir([Some(own.clone()), Some(bundled.clone())]), Some(bundled.clone()));
        fs::remove_dir(own.join("switches.json")).unwrap();
        fs::write(own.join("switches.json"), "{}").unwrap();
        assert_eq!(readable_fair_dir([Some(own.clone()), Some(bundled)]), Some(own));
        assert_eq!(readable_fair_dir([None, None]), None);
    }

    #[test]
    fn the_chosen_virage_goes_before_the_bundled_one() {
        let dir = build_repairs::ScratchFolder::new("virage").unwrap();
        let dora = dir.0.join("Dora-Bench.exe");
        let folder = |project: Value| tool_folder(&project, Some(&dora));
        assert_eq!(folder(json!({})), None);
        fs::create_dir(dir.0.join("virage")).unwrap();
        assert_eq!(folder(json!({})), None, "an empty folder is no VIrage");
        fs::write(dir.0.join("virage/virage.exe"), "MZ").unwrap();
        assert_eq!(folder(json!({"freecam_tool": " "})), Some(dir.0.join("virage")));
        assert_eq!(folder(json!({"freecam_tool": "D:/own"})), Some(PathBuf::from("D:/own")));
    }

    #[test]
    fn kit_built_engines_are_not_taken_for_launchers() {
        let root = std::env::temp_dir().join(format!("dora-freecam-launcher-{}", std::process::id()));
        let game = root.join("game/game.exe");
        let launcher = |exe: &Path| pre_run_findings(exe, &game, "shadder").iter().any(|f| f.code == "gui_launcher");
        for dir in ["game", "shadder-run", "download"] { fs::create_dir_all(root.join(dir)).unwrap(); }
        for exe in [&game, &root.join("shadder-run/shadder.exe"), &root.join("download/shadder.exe")] { fs::write(exe, "MZ").unwrap(); }
        assert!(!launcher(&root.join("shadder-run/shadder.exe")));
        assert!(launcher(&root.join("download/shadder.exe")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn live_fps_takes_the_last_plausible_number() {
        assert_eq!(last_fps("a 58.2 fps, 17 ms\nloading\n61.75 fps, 16 ms/frame"), Some("61.8".into()));
        assert_eq!(last_fps("99999 fps\n no number fps"), None);
        assert_eq!(last_fps("é 30 FPS"), Some("30.0".into()));
        assert_eq!(last_fps(""), None);
    }

    #[test]
    fn victory_builds_are_known_by_record_or_name() {
        let dir = build_repairs::ScratchFolder::new("victoryenv").unwrap();
        fs::create_dir_all(dir.0.join("build-info")).unwrap();
        for (id, family) in [("own-fork", "victory"), ("other", "larp")] {
            fs::write(dir.0.join(format!("build-info/{id}.json")), format!("{{\"family\":\"{family}\"}}")).unwrap();
        }
        assert!(is_victory(&dir.0, "own-fork", "Own fork", "", "unknown"));
        assert!(!is_victory(&dir.0, "other", "Other", "", "larp"));
        assert!(is_victory(&dir.0, "added", "ReVIve", "", "victory"));
        assert!(!is_victory(&dir.0, "added", "JAXE", "", "jaxe"));
    }

    #[test]
    fn prefixes_come_from_build_info_then_the_family() {
        let work = std::env::temp_dir().join(format!("dora-freecam-prefix-{}", std::process::id()));
        fs::create_dir_all(work.join("build-info")).unwrap();
        fs::write(work.join("build-info/a.json"), "\u{feff}{\"prefixes\":[\"LARP\",\"larp_\",\"\"],\"envPrefix\":\"MOTHERCORE\"}").unwrap();
        let missing = work.join("none.exe");
        assert_eq!(settings_prefixes(&work, "a", &missing, "larp"), ["LARP_", "MOTHERCORE_"]);
        assert_eq!(settings_prefixes(&work, "b", &missing, "vodka"), ["VODKA_"]);
        assert!(settings_prefixes(&work, "b", &missing, "unknown").is_empty());
        fs::remove_dir_all(&work).unwrap();
    }
}
