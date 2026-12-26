//! Freecam benchmark: starts `meridian-runner` as a normal child process, first a
//! warm-up flight that fills the shader cache, then the measured flight. Everything stays in
//! `<work folder>\freecam`; the kits, their results and the game folder are not touched.
use super::*;
use crate::freecam::{self, Console};
use crate::flight_backend::{EventSink, FlightBackend};
use crate::{audit, preflight};

/// Flights of one series at most.
pub(crate) const MOST_REPEATS: u32 = 10;

pub(crate) const LOG_TAIL_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) fn flights_root(project: &Value) -> PathBuf {
    let work = work_dir(project);
    if work.as_os_str().is_empty() { work } else { work.join("freecam") }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(|v| v.as_str()).unwrap_or("").trim()
}

fn log(sink: &dyn EventSink, stream: &str, line: String) {
    sink.send("run:log", json!({"stream": stream, "line": line}));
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

/// The console profile and switches of the Activity Kit, so freecam uses the same rules as its runs.
fn kit_fair_dir(project: &Value) -> Option<PathBuf> {
    let bundled = find_bundled_assets_root(project).map(|assets| assets.join(KIT_DIR).join("fair"));
    readable_fair_dir([Some(project_root(project).join("fair")), bundled])
}

/// A kit folder that Meridian wrote as administrator can be closed to a Meridian without those rights. Then the kit
/// that comes with Meridian does.
fn readable_fair_dir(folders: [Option<PathBuf>; 2]) -> Option<PathBuf> {
    folders.into_iter().flatten().find(|dir| fs::read(dir.join("switches.json")).is_ok() && fs::read_dir(dir.join("profiles")).is_ok())
}

#[derive(Clone)]
pub(crate) struct Flight {
    sink: Arc<dyn EventSink>,
    backend: Arc<dyn FlightBackend>,
    /// Keeps other processes from starting a run. None when the lock file cannot be used.
    lock: Option<Arc<RunLock>>,
    /// What other processes can read about the console that flies now.
    record: Option<Arc<RunRecord>>,
    project: Value,
    job_pid: Arc<Mutex<Option<u32>>>,
    job_status: Arc<Mutex<Value>>,
    queue_running: Arc<Mutex<bool>>,
    abort_flag: Arc<Mutex<bool>>,
    started_at: Arc<Mutex<Option<Instant>>>,
    build_active: Arc<Mutex<bool>>,
    queue_mode: bool,
    queue_item_id: Option<String>,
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
    /// Flights of each console, one after the other. Only the first one has a warm-up.
    repeats: u32,
    /// Wait until other programs are quiet before each flight.
    wait_idle: bool,
    /// Which one of the repeats this is, for its freecam.json.
    series: Value,
    /// The game's log of the series' warm-up, and whether the shader cache was empty before it: the later flights of
    /// the series build on it too.
    warm: Arc<Mutex<Option<(String, Option<bool>)>>>,
    /// The NVIDIA shader heap the flight runs with (`nv_heap::ensure`), None without an NVIDIA GPU.
    nvidia_heap: Option<Value>,
}

/// What one flight left behind.
struct Flown {
    report: Option<freecam::Report>,
    log: String,
    /// What the backend's exit code means, when it is not 0.
    exit_note: Option<&'static str>,
    /// What the memory watchdog said when it stopped the game.
    guard_stop: Option<String>,
    /// Console values this build does not offer, so it flew with the closest ones.
    closest: Vec<freecam::Closest>,
}

/// One console of a flight that is about to start.
pub(crate) struct Begun {
    started_utc: String,
    record: Arc<RunRecord>,
}

impl Begun {
    pub(crate) fn run_id(&self) -> &str { self.record.id() }
}

impl Flight {
    /// Abort in this process, or a cancel file from another one.
    fn aborted(&self) -> bool {
        self.abort_flag.lock().map(|flag| *flag).unwrap_or(false) || self.record.as_ref().is_some_and(|record| record.cancel_requested())
    }

    /// Changes what other processes can read about this flight.
    fn note(&self, fields: Value) {
        if let Some(record) = &self.record { record.set(fields); record.save(); }
    }

    /// Names the flight. Its id is also the name of its results folder.
    pub(crate) fn begin(&self, runs: &Runs, console: Console) -> Begun {
        let started_utc = memguard::utc_now_rfc3339();
        let stamp: String = started_utc.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let id = format!("{}-{}-{}", stamp, self.slug, console.id());
        let record = runs.begin(&id, "freecam", &self.name, Some(console.id()), &started_utc);
        Begun { started_utc, record: Arc::new(record) }
    }

    fn set_live(&self, console: &str, warmup: bool, scene: &str) {
        if let Ok(mut status) = self.job_status.lock() {
            *status = json!({"state": if warmup { "WARM-UP" } else { "FREECAM" }, "running": true, "elapsed": 0.0, "scene": scene,
                "retry": "", "frametime": "-", "draws": "-", "fps": "-", "vram": "-", "label": format!("Freecam {}", console)});
        }
    }

    /// Lets the next run start.
    fn release(&self) {
        if let Ok(mut pid) = self.job_pid.lock() { *pid = None; }
        if let Ok(mut status) = self.job_status.lock() { *status = json!({}); }
        if let Ok(mut started) = self.started_at.lock() { *started = None; }
        if let Ok(mut active) = self.build_active.lock() { *active = false; }
    }

    /// Flies the consoles one after the other. `first`: the first one, when the caller has begun it already.
    /// True when all of them finished.
    pub(crate) async fn run(self, runs: &Runs, consoles: Vec<Console>, mut first: Option<Begun>) -> bool {
        let mut all_ok = true;
        let mut reason = String::new();
        let mut zips = Vec::new();
        let count = self.repeats.max(1);
        // The first flight of the console that flies now, which names the series.
        let mut series = String::new();
        for (console, index) in consoles.into_iter().flat_map(|console| (1..=count).map(move |index| (console, index))) {
            // A build that failed at the start of its series would only fail again.
            if index > 1 && series.is_empty() { continue; }
            let begun = first.take().unwrap_or_else(|| self.begin(runs, console));
            if index == 1 {
                series = begun.run_id().to_string();
                if let Ok(mut warm) = self.warm.lock() { *warm = None; }
            }
            let flight = Self { record: Some(begun.record.clone()), skip_warmup: self.skip_warmup || index > 1,
                series: if count > 1 { json!({"id": series, "index": index, "count": count}) } else { Value::Null }, ..self.clone() };
            if count > 1 { log(&*self.sink, "stdout", format!("Freecam: {}, flight {index} of {count}.", console.label())); }
            let (result, zip) = flight.run_console(console, &begun).await;
            zips.extend(zip);
            // A cancel file is for all consoles, as Abort is.
            if flight.aborted() { if let Ok(mut flag) = self.abort_flag.lock() { *flag = true; } }
            begun.record.finish(match &result { Ok(()) => "completed", Err(_) if self.aborted() => "cancelled", Err(_) => "failed" },
                result.as_ref().err().map(String::as_str).unwrap_or(""));
            if let Err(message) = result {
                all_ok = false;
                log(&*self.sink, "stderr", format!("Freecam: {}", message));
                reason = message;
                if index == 1 { series.clear(); }
                if self.aborted() { break; }
            }
        }
        self.release();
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
        self.sink.send("run:status", json!({"state": "FINISHED", "code": if all_ok { 0 } else { 1 }, "label": "Freecam", "build": self.slug.clone(), "status": status, "detail": reason}));
        self.sink.send("run:completed", json!({"ok": all_ok, "freecam": true, "reason": reason, "zips": zips}));
        if self.queue_mode {
            let still_queue = self.queue_running.lock().ok().map(|q| *q).unwrap_or(false);
            if !aborted && still_queue {
                self.sink.continue_queue().await;
            } else if let Ok(mut q) = self.queue_running.lock() {
                *q = false;
            }
        }
        all_ok
    }

    /// Flies one console and packs the results, whatever came of it. Returns the ZIP too.
    async fn run_console(&self, console: Console, begun: &Begun) -> (Result<(), String>, Option<String>) {
        let flight = self.root.join(begun.run_id());
        let result = self.fly_console(console, &flight, &begun.started_utc).await;
        self.note(json!({"phase": "saving", "scene": null, "live_fps": null}));
        // Without a flight there are no results.
        if !flight.join("freecam.json").is_file() { return (result, None); }
        let project = self.project.clone();
        let packed = tokio::task::spawn_blocking(move || flight_zip::write(&flight, &project)).await.unwrap_or_else(|err| Err(err.to_string()));
        let zip = match packed {
            Ok((zip, unread)) => {
                if !unread.is_empty() { log(&*self.sink, "stderr", format!("Freecam: not in the results ZIP, because they could not be read: {}", unread.join(", "))); }
                log(&*self.sink, "stdout", format!("Freecam: results ZIP: {}", display_path(&zip)));
                Some(display_path(&zip))
            }
            Err(message) => {
                log(&*self.sink, "stderr", format!("Freecam: no results ZIP. {}", message));
                None
            }
        };
        (result, zip)
    }

    /// Waits until other programs are quiet for some seconds, at most `background::PATIENCE`. After that the flight starts
    /// anyway: its zones are marked when the load goes on.
    async fn wait_until_idle(&self) {
        self.note(json!({"phase": "waiting", "scene": "Waiting for a quiet PC", "live_fps": null}));
        let flight = self.clone();
        let waited = tokio::task::spawn_blocking(move || background::wait_until_idle(&mut background::Watch::new(), || flight.aborted(),
            |busy| log(&*flight.sink, "stdout", format!("Freecam: waiting for a quiet PC. {busy}")), std::thread::sleep)).await;
        match waited {
            Ok(background::Waited::Quiet) => log(&*self.sink, "stdout", "Freecam: the PC is quiet.".to_string()),
            Ok(background::Waited::StillBusy) => log(&*self.sink, "stderr", format!("Freecam: the PC did not get quiet within {} minutes, so the flight starts anyway.", background::PATIENCE.as_secs() / 60)),
            Ok(background::Waited::Cancelled) | Err(_) => {}
        }
    }

    /// The build's shader cache, the kit's profile of the console and the title's settings made from it in `flight`.
    fn console_files(&self, console: &Console, flight: &Path) -> Result<(PathBuf, String, PathBuf), String> {
        fs::create_dir_all(flight).map_err(|err| format!("Could not create {}: {}", display_path(flight), err))?;
        let cache = self.root.join("cache").join(format!("{}-{}", self.slug, console.id()));
        fs::create_dir_all(&cache).map_err(|err| format!("Could not create {}: {}", display_path(&cache), err))?;
        let ini = self.fair_dir.join("profiles").join(format!("{}.ini", console.id()));
        let ini = fs::read_to_string(&ini).map_err(|err| format!("The kit's console profile {} could not be read: {}", display_path(&ini), err))?;
        let profile = freecam::read_profile_settings(&self.fair_dir)
            .map_err(|err| format!("The kit's profile settings (storage\\settings\\settings.xml) could not be read: {}", err))?;
        let settings = freecam::write_title_settings(&ini, &profile, self.fps_cap, &flight.join("settings"))
            .map_err(|err| format!("Could not write the console settings: {}", err))?;
        Ok((cache, ini, settings))
    }

    async fn fly_console(&self, console: Console, flight: &Path, started_utc: &str) -> Result<(), String> {
        let label = console.label();
        let (cache, ini, settings) = self.console_files(&console, flight)?;
        log(&*self.sink, "stdout", format!("Freecam: {} at {} settings, frame rate cap {}. Results: {}", self.name, label, self.fps_cap, display_path(flight)));

        if self.wait_idle { self.wait_until_idle().await; }
        if self.aborted() { return Err("Cancelled.".to_string()); }
        if let Ok(Some(warning)) = tokio::task::spawn_blocking(background::warning_before_a_flight).await {
            log(&*self.sink, "stderr", format!("Freecam: {warning}"));
        }

        let mut warmup = None;
        let mut wiped = None;
        if !self.skip_warmup {
            let wipe = freecam::clear_cache(&cache, &self.root.join("cache"))?;
            log(&*self.sink, "stdout", format!("Freecam: cleared this build's freecam shader cache ({} files, {} in use).", wipe.removed, wipe.locked));
            wiped = Some(wipe.locked == 0);
            let mut flown = self.fly(&console, true, flight, &cache, &settings).await?;
            // Freezes are common while shaders compile. The cache keeps what is done, so a second try gets further.
            if flown.report.as_ref().is_some_and(|report| report.froze) && !self.aborted()
                && fs::rename(flight.join("warmup"), flight.join("warmup-frozen")).is_ok() {
                log(&*self.sink, "stdout", "Freecam: the game froze during the warm-up, so it flies once more. The compiled shaders are kept.".to_string());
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
                // Flights from before Meridian chose the console ran as a Series X.
                .filter(|log| audit::other_console(log, console.id()).is_none())
                .map(|log| freecam::closest_values(&log)).unwrap_or_default(),
        };
        if !closest.is_empty() {
            let profile = freecam::read_profile_settings(&self.fair_dir)
                .map_err(|err| format!("The kit's profile settings (storage\\settings\\settings.xml) could not be read: {}", err))?;
            freecam::write_title_settings(&freecam::with_closest(&ini, &closest), &profile, self.fps_cap, &flight.join("settings"))
                .map_err(|err| format!("Could not write the console settings: {}", err))?;
            for value in &closest {
                log(&*self.sink, "stdout", format!("Freecam: this build does not offer {} {}, so the measured flight uses {}, the closest available.", value.key, value.want, value.used));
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
                log(&*self.sink, "stdout", format!("Freecam: {} finished, {:.1} FPS average{}, {} frames.", label, report.fps.unwrap_or(0.0), low, report.frames));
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
            .unwrap_or_else(|| format!("the Live Console shows what {} reported", self.backend.program()));
        format!("{}: {}", what, cause.trim_end_matches('.'))
    }

    /// The Activity Kit's save in the open world. Without one, the game stops at its first-start pages, which wait for a person.
    fn open_world_save(&self) -> Option<PathBuf> {
        self.fair_dir.parent().map(|kit| kit.join("saves").join("openworld")).filter(|save| save.is_dir())
    }

    /// The backend with everything a flight sets for it, ready to start.
    fn command(&self, console: &Console, plan: &freecam::Plan, folder: &Path) -> tokio::process::Command {
        let mut command = self.backend.command(plan);
        command.current_dir(folder)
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
        command
    }

    /// Starts the memory watchdog. What it says when it stops the game goes into `stop`.
    fn watch_memory(&self, pid: u32, dir: &Path, stop: Arc<Mutex<Option<String>>>) -> memguard::MemGuardHandle {
        let sink = self.sink.clone();
        memguard::start(pid, bench_game_names(&self.build_exe.to_string_lossy(), &self.game_exe.to_string_lossy()),
            None, dir.to_path_buf(), memguard::MemGuardConfig::default(), move |report| {
                let message = memguard_message(report);
                if !report.killed.is_empty() { if let Ok(mut said) = stop.lock() { *said = Some(message.clone()); } }
                log(&*sink, "stderr", message);
            })
    }

    /// Starts the game for a route that a person records by hand, up to the end of the recorder. What the runner
    /// says goes to the page as `recorder:state`; `orders` are the lines for its stdin.
    async fn record(self, console: Console, orders: tokio::sync::mpsc::UnboundedReceiver<String>) {
        let result = self.run_recorder(console, orders).await;
        self.release();
        if let Err(message) = &result { log(&*self.sink, "stderr", format!("Route recorder: {}", message)); }
        self.sink.send("recorder:state", json!({"phase": "closed", "ok": result.is_ok(), "error": result.err()}));
    }

    async fn run_recorder(&self, console: Console, mut orders: tokio::sync::mpsc::UnboundedReceiver<String>) -> Result<(), String> {
        use tokio::io::AsyncWriteExt;
        let stamp: String = memguard::utc_now_rfc3339().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let folder = self.root.join("recordings").join(format!("{}-{}", stamp, self.slug));
        let (cache_dir, _, settings) = self.console_files(&console, &folder)?;
        let plan = freecam::Plan { build_exe: self.build_exe.clone(), game_exe: self.game_exe.clone(), console, prefixes: self.prefixes.clone(),
            title_settings: Some(settings), save: self.open_world_save(), cache_dir, runs_dir: folder.clone() };
        self.backend.prepare(&plan)?;
        let mut command = self.command(&console, &plan, &folder);
        command.stdin(std::process::Stdio::piped());
        if let Ok(mut status) = self.job_status.lock() {
            *status = json!({"state": "RECORDER", "running": true, "elapsed": 0.0, "scene": "Route recorder", "label": "Route recorder"});
        }
        if self.aborted() { return Err("Cancelled.".into()); }
        let mut child = no_window_async(&mut command).spawn().map_err(|err| format!("Could not start {}: {}", self.backend.program(), err))?;
        if let Ok(mut pid) = self.job_pid.lock() { *pid = child.id(); }
        if let Ok(mut started) = self.started_at.lock() { *started = Some(Instant::now()); }
        if self.aborted() { let _ = child.start_kill(); }

        let writer = child.stdin.take().map(|mut pipe| tokio::spawn(async move {
            while let Some(order) = orders.recv().await {
                if pipe.write_all(format!("{order}\n").as_bytes()).await.is_err() || pipe.flush().await.is_err() { break; }
            }
        }));
        let stderr = child.stderr.take().map(|pipe| tokio::spawn(forward(self.sink.clone(), pipe, "stderr", |_| true)));
        let stdout = child.stdout.take().map(|pipe| {
            let sink = self.sink.clone();
            tokio::spawn(forward(self.sink.clone(), pipe, "stdout", move |line| {
                let Ok(said @ Value::Object(_)) = serde_json::from_str::<Value>(line) else { return true };
                sink.send("recorder:state", said);
                false
            }))
        });
        let stop = Arc::new(Mutex::new(None::<String>));
        let guard = child.id().map(|pid| self.watch_memory(pid, &folder, stop.clone()));
        let exit = child.wait().await.ok().and_then(|status| status.code()).unwrap_or(-1);
        if let Ok(mut pid) = self.job_pid.lock() { *pid = None; }
        if let Some(guard) = guard { let _ = tokio::task::spawn_blocking(move || guard.stop()).await; }
        if let Some(writer) = writer { writer.abort(); }
        for task in [stdout, stderr].into_iter().flatten() { let _ = tokio::time::timeout(Duration::from_secs(5), task).await; }

        if let Some(message) = stop.lock().ok().and_then(|mut said| said.take()) { return Err(message); }
        if self.aborted() { return Err("Cancelled.".into()); }
        if exit == 0 { return Ok(()); }
        let note = self.backend.explain_exit(exit);
        let reason = self.backend.read(&folder, exit, note).ok().and_then(|landed| landed.report.reason);
        Err(reason.or(note.map(str::to_string)).unwrap_or_else(|| format!("{} ended with code {}.", self.backend.program(), exit)))
    }

    /// One start of the backend, up to its end.
    async fn fly(&self, console: &Console, warmup: bool, flight: &Path, cache: &Path, settings: &Path) -> Result<Flown, String> {
        if self.aborted() { return Err("Cancelled.".to_string()); }
        let runs_dir = flight.join(if warmup { "warmup" } else { "measured" });
        fs::create_dir_all(&runs_dir).map_err(|err| format!("Could not create {}: {}", display_path(&runs_dir), err))?;
        let plan = freecam::Plan {
            build_exe: self.build_exe.clone(), game_exe: self.game_exe.clone(),
            console: *console, prefixes: self.prefixes.clone(), title_settings: Some(settings.to_path_buf()), save: self.open_world_save(), cache_dir: cache.to_path_buf(),
            runs_dir: runs_dir.clone(),
        };
        self.backend.prepare(&plan)?;
        let mut command = self.command(console, &plan, flight);
        let which = if warmup { "Warm-up" } else { "Measured" };
        self.set_live(console.label(), warmup, "Starting");
        self.note(json!({"phase": if warmup { "warmup" } else { "measured" }, "scene": "Starting", "progress": 0.0, "live_fps": null}));
        let mut child = no_window_async(&mut command).spawn().map_err(|err| format!("Could not start {}: {}", self.backend.program(), err))?;
        if let Ok(mut pid) = self.job_pid.lock() { *pid = child.id(); }
        if let Ok(mut started) = self.started_at.lock() { *started = Some(Instant::now()); }
        // An Abort that came in before the PID was stored has not killed anything yet.
        if self.aborted() { let _ = child.start_kill(); }
        log(&*self.sink, "stdout", format!("Freecam: {} flight started. The first start can take long while shaders compile.", which));

        let stderr_task = child.stderr.take().map(|pipe| tokio::spawn(forward(self.sink.clone(), pipe, "stderr", |_| true)));
        let stdout_task = child.stdout.take().map(|pipe| {
            let (sink, status, backend, record) = (self.sink.clone(), self.job_status.clone(), self.backend.clone(), self.record.clone());
            tokio::spawn(forward(self.sink.clone(), pipe, "stdout", move |line| {
                // Progress is shown as such. The runner says the same in words on stderr.
                let Some(progress) = backend.progress(line) else { return true };
                let scene = format!("{} zone {}/{}, {}", which, progress.zone, progress.zones, progress.phase);
                update_job_metric(&status, "scene", &scene);
                if let Some(record) = &record { record.set(json!({"scene": scene, "progress": progress.fraction})); }
                sink.send("run:telemetry", json!({"scene": scene, "progress": progress.fraction}));
                false
            }))
        });
        let guard_stop = Arc::new(Mutex::new(None::<String>));
        let guard = child.id().map(|pid| self.watch_memory(pid, &runs_dir, guard_stop.clone()));
        let load = child.id().and_then(|pid| flight_load::Sampler::start(pid, &runs_dir));

        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut stopped = false;
        let exit = loop {
            tokio::select! {
                result = child.wait() => break result.ok().and_then(|status| status.code()).unwrap_or(-1),
                _ = tick.tick() => {
                    let (dir, backend) = (runs_dir.clone(), self.backend.clone());
                    if let Ok(Some(fps)) = tokio::task::spawn_blocking(move || live_fps(&backend.live_log(&dir)?)).await {
                        update_job_metric(&self.job_status, "fps", &fps);
                        if let Some(record) = &self.record { record.set(json!({"live_fps": fps.parse::<f64>().ok()})); }
                        self.sink.send("run:telemetry", json!({"fps": fps}));
                    }
                    if let Some(record) = &self.record {
                        record.save();
                        // Abort in this process ends the backend itself.
                        if !stopped && record.cancel_requested() {
                            stopped = true;
                            log(&*self.sink, "stderr", "Freecam: stopped from another Meridian window or program.".to_string());
                            if let Some(pid) = child.id() { kill_tree(pid).await; }
                        }
                    }
                }
            }
        };
        if let Ok(mut pid) = self.job_pid.lock() { *pid = None; }
        if let Some(guard) = guard { let _ = tokio::task::spawn_blocking(move || guard.stop()).await; }
        if let Some(load) = load { let _ = tokio::task::spawn_blocking(move || load.stop()).await; }
        for task in [stdout_task, stderr_task].into_iter().flatten() { let _ = tokio::time::timeout(Duration::from_secs(5), task).await; }

        let exit_note = self.backend.explain_exit(exit).filter(|_| exit != 0 && !self.aborted());
        if let Some(meaning) = exit_note {
            log(&*self.sink, "stderr", format!("Freecam: {} ended with code {}. {}", self.backend.program(), exit, meaning));
        }
        let backend = self.backend.clone();
        let read = tokio::task::spawn_blocking(move || backend.read(&runs_dir, exit, exit_note)).await.map_err(|err| err.to_string())?;
        let mut flown = read.map(|landed| {
            Flown { report: Some(landed.report), log: landed.log, exit_note: landed.exit_note, guard_stop: None, closest: Vec::new() }
        }).unwrap_or_else(|err| {
            if !self.aborted() { log(&*self.sink, "stderr", format!("Freecam: {}", err)); }
            Flown { report: None, log: String::new(), exit_note, guard_stop: None, closest: Vec::new() }
        });
        flown.guard_stop = guard_stop.lock().ok().and_then(|mut said| said.take());
        Ok(flown)
    }

    /// Writes freecam.json (numbers) and gate_receipt.json (log check) into the flight folder.
    fn save(&self, console: &Console, flight: &Path, started_utc: &str, warmup: Option<&Flown>, measured: Option<&Flown>, wiped: Option<bool>) {
        let meta = freecam::Meta { build: &self.name, console: *console, fps_cap: self.fps_cap, started_utc, tool: self.backend.tool() };
        let warm_report = warmup.and_then(|flown| flown.report.as_ref());
        let report = measured.and_then(|flown| flown.report.as_ref());
        let mut summary = freecam::summary(&meta, warm_report, report);
        self.backend.describe(&mut summary);
        summary["slug"] = json!(self.slug);
        summary["finished_utc"] = json!(memguard::utc_now_rfc3339());
        // Which kit rules it flew with; flights without this are from before the rules had a version.
        summary["rules"] = self.switches["rules"].clone();
        summary["nvidia_heap"] = json!(self.nvidia_heap);
        summary["cancelled"] = json!(self.aborted());
        summary["series"] = self.series.clone();
        // A flight of a series without its own warm-up builds on the one before it.
        let warm = match warmup {
            Some(flown) => {
                let warm = Some((flown.log.clone(), wiped));
                if let Ok(mut kept) = self.warm.lock() { *kept = warm.clone(); }
                warm
            }
            None => self.warm.lock().ok().and_then(|kept| kept.clone()).filter(|_| self.series.is_object()),
        };
        if report.is_some() {
            let round = flight.join("measured");
            summary["quality"] = crate::quality::of(&round);
            freecam::note_background(&mut summary, flight_points::background(&round));
            if summary["background"]["busy"] == true {
                log(&*self.sink, "stderr", format!("Freecam: other programs loaded the PC during the flight, so the result is marked: {}.", flight_points::busy_programs(&round).join(", ")));
            }
        }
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
            // What the build said it ran with, to compare two flights setting by setting.
            let used = audit::last_readback(&measured.log);
            summary["settings"] = if used.is_empty() { Value::Null } else { json!(used) };
            let expect = fs::read_to_string(self.fair_dir.join("profiles").join(format!("{}.expect", console.id()))).unwrap_or_default();
            let cuts: Value = fs::read_to_string(self.fair_dir.join("cuts.json")).ok()
                .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()).unwrap_or(Value::Null);
            let mut expect = audit::parse_expect(&expect);
            for value in &measured.closest { expect.insert(value.key.clone(), value.used.clone()); }
            summary["closest_values"] = json!(measured.closest);
            let mut checked = audit::audit(&audit::Input {
                cold_log: warm.as_ref().map(|(log, _)| log.as_str()).unwrap_or(""),
                measured_log: &measured.log,
                console: console.id(),
                expect: &expect,
                cuts: &audit::parse_cuts(&cuts),
                fps_cap: self.fps_cap,
                frames: report.map(|r| r.frames).unwrap_or(0),
                cold_cache_wiped: warm.as_ref().and_then(|(_, wiped)| *wiped),
                frame_generation_off: crate::quality::frame_generation_off(&summary["quality"]),
                completed: report.is_some_and(|r| r.complete()),
            });
            if let Some(values) = freecam::substitutes(&summary) {
                checked.hold(&format!("this build does not offer the console's value, so the flight used {values}"));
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
        if let Err(err) = result { log(&*self.sink, "stderr", format!("Freecam: could not write {}: {}", display_path(path), err)); }
    }
}

/// Sends each line of a pipe to the Live Console. Reads bytes, so a line that is not UTF-8 cannot
/// stop the reading and block the child.
/// `on_line` says whether the line goes into the log too.
async fn forward(sink: Arc<dyn EventSink>, pipe: impl tokio::io::AsyncRead + Unpin, stream: &'static str, mut on_line: impl FnMut(&str) -> bool) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut lines = BufReader::new(pipe).split(b'\n');
    while let Ok(Some(bytes)) = lines.next_segment().await {
        let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
        if on_line(&line) { log(&*sink, stream, line); }
    }
}

/// The newest "<number> fps" the build printed, from the end of its log.
fn live_fps(log: &Path) -> Option<String> {
    last_fps(&audit::strip_ansi(&audit::read_log_tail(log, 16 * 1024).ok()?))
}

fn last_fps(log: &str) -> Option<String> {
    log.lines().rev().find_map(|line| {
        let before = &line[..line.to_ascii_lowercase().find(" fps")?];
        let value: f64 = before.rsplit(|c: char| !(c.is_ascii_digit() || c == '.')).next()?.parse().ok()?;
        (0.5..=2000.0).contains(&value).then(|| format!("{:.1}", value))
    })
}

#[tauri::command]
pub(crate) async fn freecam_state() -> Value {
    tokio::task::spawn_blocking(|| {
        let st = read_state();
        let project = active_project(&st);
        let root = flights_root(project);
        let mut history = if root.as_os_str().is_empty() { Vec::new() } else { freecam::history(&root) };
        for flight in history.iter_mut() {
            flight["outcome"] = outcome::of_flight(flight);
            flight["fidelity"] = crate::fidelity::of(flight);
            flight["track_group"] = freecam::track_group(flight);
        }
        let own = runner::find_tool(project, std::env::current_exe().ok().as_deref());
        let routes = routes::list(project, own.as_ref().ok().map(|tool| tool.exe.as_path()));
        let route = routes::chosen(project, &routes).map(|route| display_path(&route.file));
        json!({"runner": {"ok": own.is_ok(), "message": own.err()}, "routes": routes, "route": route, "root": root.to_string_lossy(),
            "game": text(project, "game"), "history": history})
    }).await.unwrap_or(Value::Null)
}

/// Starts the game with the route recorder. `console`: "series-s" or "series-x".
#[tauri::command]
pub(crate) async fn start_recorder(app: AppHandle, state: State<'_, AppState>, slug: String, console: String, fps_cap: u32) -> Result<Value, String> {
    let refuse = |message: String| Ok(json!({"ok": false, "message": message}));
    let console = match Console::parse(&console) { Ok(console) => console, Err(message) => return refuse(message) };
    let parts = AppStateParts::from(&*state);
    let free = || may_start(parts.job_pid.lock().ok().and_then(|pid| *pid), parts.build_active.lock().map(|active| *active).unwrap_or(false));
    if let Err(message) = free() { return refuse(message.to_string()); }
    if let Ok(mut flag) = parts.abort_flag.lock() { *flag = false; }
    let lock = match run_record::lock_for_app() { Ok(lock) => lock, Err(message) => return refuse(message) };
    let parts_for_prepare = parts.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        let stamp: String = memguard::utc_now_rfc3339().chars().filter(|c| c.is_ascii_digit()).collect();
        let project = active_project(&read_state()).clone();
        if !session_user::may_record_frames() { return Err(NO_CAPTURE_RIGHT.into()); }
        let recorder = runner::Runner::to_record(&project, std::env::current_exe().ok().as_deref(), format!("route-{stamp}"))?;
        fs::create_dir_all(routes::own_folder(&project)).map_err(|err| format!("Could not create the folder for routes: {}", err))?;
        prepare(Arc::new(app), parts_for_prepare, slug, fps_cap, true, None, false, None, None, Some(Arc::new(recorder)))
    }).await.map_err(|err| err.to_string())?;
    let flight = match prepared { Ok(flight) => Flight { lock, ..flight }, Err(message) => return refuse(message) };
    {
        let mut active = parts.build_active.lock().map_err(|_| "Meridian's run state is broken. Restart Meridian.".to_string())?;
        if let Err(message) = may_start(parts.job_pid.lock().ok().and_then(|pid| *pid), *active) { return refuse(message.to_string()); }
        *active = true;
    }
    let (orders, inbox) = tokio::sync::mpsc::unbounded_channel();
    if let Ok(mut recorder) = state.recorder.lock() { *recorder = Some(orders); }
    tokio::spawn(flight.record(console, inbox));
    Ok(json!({"ok": true}))
}

/// `what`: "record", "end", "save", "discard" or "stop". `name` is for "save".
#[tauri::command]
pub(crate) fn tell_recorder(state: State<'_, AppState>, what: String, name: String) -> Value {
    let sent = routes::order(&what, &name).and_then(|order| {
        let recorder = state.recorder.lock().map_err(|err| err.to_string())?;
        recorder.as_ref().and_then(|orders| orders.send(order).ok()).ok_or_else(|| "The route recorder is not running.".to_string())
    });
    match sent { Ok(()) => json!({"ok": true}), Err(message) => json!({"ok": false, "message": message}) }
}

/// Packs the results of a flight that has no ZIP, such as one an older Meridian flew.
#[tauri::command]
pub(crate) async fn zip_flight(dir: String) -> Value {
    let project = active_project(&read_state()).clone();
    let root = flights_root(&project);
    let packed = tokio::task::spawn_blocking(move || {
        let flight = PathBuf::from(dir.trim());
        let real = |path: &Path| fs::canonicalize(path).ok();
        // Only a flight of Meridian's own, so the page cannot pack another folder.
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
pub(crate) async fn start_freecam(app: AppHandle, state: State<'_, AppState>, slug: String, consoles: String, fps_cap: u32, skip_warmup: bool, repeats: u32, wait_idle: bool) -> Result<Value, String> {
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
    launch_flight(app, AppStateParts::from(&*state), slug, consoles, fps_cap, skip_warmup, (repeats, wait_idle), None, false).await
}

/// Starts a queued freecam flight with the default console settings, 240 fps cap and warm-up.
pub(crate) async fn start_selected_flight(app: AppHandle, state: &AppState, item: Value, queue_mode: bool) -> Result<Value, String> {
    let slug = text(&item, "slug").to_string();
    launch_flight(app, AppStateParts::from(state), slug, vec![Console::DEFAULT], 240, false, (1, false), Some(item), queue_mode).await
}

async fn launch_flight(app: AppHandle, parts: AppStateParts, slug: String, consoles: Vec<Console>, fps_cap: u32, skip_warmup: bool, (repeats, wait_idle): (u32, bool), selected: Option<Value>, queue_mode: bool) -> Result<Value, String> {
    let refuse = |message: String| Ok(json!({"ok": false, "message": message}));
    if parts.job_pid.lock().map(|pid| pid.is_some()).unwrap_or(false) { return refuse("A run is already active.".into()); }
    let queue_item_id = selected.as_ref().and_then(|item| item.get("id")).and_then(|v| v.as_str())
        .filter(|id| !id.is_empty()).map(|id| id.to_string());
    let lock = match run_record::lock_for_app() {
        Ok(lock) => lock,
        Err(message) => {
            set_queue_status(queue_item_id.as_deref(), "error", &message);
            return refuse(message);
        }
    };
    let mut flight = {
        let app_for_prepare: Arc<dyn EventSink> = Arc::new(app);
        let parts_for_prepare = parts.clone();
        let item_id_for_prepare = queue_item_id.clone();
        match tokio::task::spawn_blocking(move || prepare(app_for_prepare, parts_for_prepare, slug, fps_cap, skip_warmup, selected, queue_mode, item_id_for_prepare, None, None)).await.map_err(|err| err.to_string())? {
            Ok(flight) => flight,
            Err(message) => {
                if let Some(id) = queue_item_id.as_deref() { set_queue_status(Some(id), "error", &message); }
                return refuse(message);
            }
        }
    };
    flight.lock = lock;
    flight.repeats = repeats.clamp(1, MOST_REPEATS);
    flight.wait_idle = wait_idle;
    // Abort while the checks above ran.
    if parts.abort_flag.lock().map(|flag| *flag).unwrap_or(false) {
        set_queue_status(queue_item_id.as_deref(), "cancelled", "Cancelled.");
        return refuse("Cancelled.".into());
    }
    {
        let mut active = parts.build_active.lock().map_err(|_| "Meridian's run state is broken. Restart Meridian.".to_string())?;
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
    tokio::spawn(flight.run(run_record::runs(), consoles, None));
    Ok(json!({"ok": true, "message": message, "name": name}))
}

/// The shared parts of `AppState`, so the checks can run off the async thread.
#[derive(Clone)]
pub(crate) struct AppStateParts {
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

/// The flight of the command line: one build, with the console settings, cap and warm-up of a queued flight.
/// `route`: the name of the track or route for this flight, or None for the project's own.
pub(crate) fn prepare_for_cli(sink: Arc<dyn EventSink>, slug: String, route: Option<String>, repeats: u32, wait_idle: bool, lock: Arc<RunLock>) -> Result<Flight, String> {
    let flight = prepare(sink, AppStateParts::from(&AppState::default()), slug, 240, false, None, false, None, route, None)?;
    Ok(Flight { lock: Some(lock), repeats: repeats.clamp(1, MOST_REPEATS), wait_idle, ..flight })
}

/// `route`: the name of what flies in place of the project's track or route. `backend`: the route recorder.
fn prepare(sink: Arc<dyn EventSink>, state: AppStateParts, slug: String, fps_cap: u32, skip_warmup: bool, selected: Option<Value>, queue_mode: bool, queue_item_id: Option<String>, route: Option<String>, backend: Option<Arc<dyn FlightBackend>>) -> Result<Flight, String> {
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
    let program = std::env::current_exe().ok();
    let backend: Arc<dyn FlightBackend> = match backend {
        Some(backend) => backend,
        None => {
            // The runner would refuse too, but it cannot name the button that helps.
            if !session_user::may_record_frames() { return Err(NO_CAPTURE_RIGHT.into()); }
            let runner = runner::Runner::to_fly(project, program.as_deref(), route.as_deref())?;
            log(&*sink, "stdout", format!("Freecam: {}.", runner.what_flies()));
            Arc::new(runner)
        }
    };
    let build_exe = PathBuf::from(resolve_executable_path(project, &item, &slug));
    if !build_exe.is_file() { return Err(format!("'{}' is not built yet. Press Build first.", name)); }
    let game_exe = PathBuf::from(text(project, "game"));
    if !game_exe.is_file() { return Err("Set the game's exe in Settings first.".into()); }
    let work = work_dir(project);
    let root = flights_root(project);
    if root.as_os_str().is_empty() { return Err("Set the build destination in Settings first.".into()); }
    let family = family::resolve_family(&[&family::exe_stem(&build_exe.to_string_lossy()), &slug, &name, &source]);
    let problems = pre_run_findings(&build_exe, &game_exe, family);
    if let Some(stop) = problems.iter().find(|p| matches!(p.level, preflight::Level::Block)) { return Err(stop.message.clone()); }
    for problem in &problems { log(&*sink, "stderr", format!("Note: {}", problem.message)); }
    let fair_dir = kit_fair_dir(project).ok_or("The Activity Kit's console profiles were not found.")?;
    let switches = fs::read_to_string(fair_dir.join("switches.json")).ok()
        .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok())
        .ok_or("The Activity Kit's switches.json could not be read.")?;
    let prefixes = settings_prefixes(&work, &slug, &build_exe, family);
    if prefixes.is_empty() {
        log(&*sink, "stderr", "Note: Meridian could not find the settings names of this build, so the console settings may not reach it.".into());
    }
    let shader_replace = if family == "cnf" { build_exe.parent().and_then(|dir| preflight::resolve_shader_replace(dir, None)) } else { None };
    let victory_env = if is_victory(&work, &slug, &name, &source, family) {
        let fsr = freecam::fsr_folder(&work);
        if fsr.is_none() {
            log(&*sink, "stderr", "Note: AMD's FSR files are not in the build destination (runtimes\\fsr). Setup downloads them. A build that needs them for the Series S picture, such as ReVIve, can't fly as a Series S without them.".into());
        }
        freecam::victory_environment(&prefixes, fsr.as_deref())
    } else { Vec::new() };
    // Last, so a flight that is refused changes nothing in the driver.
    let nvidia_heap = ensure_nvidia_heap(resolve_build_config(project, &item, &slug).nvidia_heap_mb, &build_exe);
    if let Some(heap) = &nvidia_heap { log(&*sink, if heap["state"] == "active" { "stdout" } else { "stderr" }, nv_heap::log_line(heap)); }
    Ok(Flight { sink, backend, lock: None, record: None, project: project.clone(), nvidia_heap, job_pid: state.job_pid, job_status: state.job_status, queue_running: state.queue_running,
        abort_flag: state.abort_flag, started_at: state.started_at, build_active: state.build_active,
        queue_mode, queue_item_id, slug, name, build_exe, game_exe, prefixes, shader_replace, victory_env, root, fair_dir, switches,
        fps_cap: if fps_cap == 0 { 240 } else { fps_cap.min(1000) }, skip_warmup, repeats: 1, wait_idle: false, series: Value::Null, warm: Arc::default() })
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
    use crate::flight_backend::Landed;

    #[derive(Default)]
    struct Heard(Mutex<Vec<(String, Value)>>);

    impl EventSink for Heard {
        fn send(&self, event: &str, payload: Value) { self.0.lock().unwrap().push((event.to_string(), payload)); }
        fn continue_queue(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> { Box::pin(async {}) }
    }

    /// Stands in for meridian-runner.exe: runs a command line and says that all zones flew.
    struct Pretend { tool: freecam::Tool, line: &'static str }

    impl FlightBackend for Pretend {
        fn program(&self) -> &'static str { "pretend.exe" }
        fn tool(&self) -> &freecam::Tool { &self.tool }
        fn command(&self, _: &freecam::Plan) -> tokio::process::Command {
            let mut command = tokio::process::Command::new("cmd");
            command.args(["/D", "/C", self.line]);
            command
        }
        fn progress(&self, line: &str) -> Option<freecam::Progress> {
            let (zone, zones) = line.strip_prefix("zone ")?.trim().split_once('/')?;
            let (zone, zones) = (zone.parse().ok()?, zones.parse().ok()?);
            Some(freecam::Progress { zone, zones, phase: "Recorded".into(), fraction: f64::from(zone) / f64::from(zones) })
        }
        fn live_log(&self, _: &Path) -> Option<PathBuf> { None }
        fn describe(&self, _: &mut Value) {}
        fn explain_exit(&self, _: i32) -> Option<&'static str> { None }
        fn read(&self, _: &Path, _: i32, exit_note: Option<&'static str>) -> Result<Landed, String> {
            let pass = |index| freecam::Pass { index, name: String::new(), status: "complete".into(), fps: Some(60.0), low1: None, p50_ms: None,
                p95_ms: None, p99_ms: None, frames: 10, disturbances: Vec::new() };
            Ok(Landed { exit_note, log: String::new(), report: freecam::Report { virage_version: None, zones: 6, status: "complete".into(), reason: None,
                failure_code: None, game_exit_code: None, track_sha256: None, passes: (1..=6).map(pass).collect(), fps: Some(60.0), low1: None,
                p50_ms: None, p95_ms: None, p99_ms: None, frames: 60, defender_samples: 0, froze: false } })
        }
    }

    fn flight(dir: &Path, sink: Arc<Heard>, backend: Arc<dyn FlightBackend>) -> Flight {
        let state = AppStateParts::from(&AppState::default());
        let fair_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/activity-kit/fair");
        Flight { sink, backend, lock: None, record: None, project: json!({}), job_pid: state.job_pid, job_status: state.job_status,
            queue_running: state.queue_running, abort_flag: state.abort_flag, started_at: state.started_at, build_active: state.build_active,
            queue_mode: false, queue_item_id: None, slug: "demo".into(), name: "Demo".into(), build_exe: dir.join("demo.exe"), game_exe: dir.join("game.exe"),
            prefixes: vec!["DEMO_".into()], shader_replace: Some(dir.join("shaders")), victory_env: vec![("DEMO_RESOLUTION".into(), "from-victory".into())],
            root: dir.join("freecam"), switches: serde_json::from_str(&fs::read_to_string(fair_dir.join("switches.json")).unwrap()).unwrap(), fair_dir,
            fps_cap: 240, skip_warmup: true, repeats: 1, wait_idle: false, series: Value::Null, warm: Arc::default(), nvidia_heap: None }
    }

    fn tool() -> freecam::Tool { freecam::Tool { exe: PathBuf::from("D:/Meridian/runner/meridian-runner.exe"), version: Some("0.1.0".into()), verified: true } }

    #[test]
    fn a_flight_sets_the_environment_of_the_build() {
        let dir = build_repairs::ScratchFolder::new("freecam-environment").unwrap();
        fs::create_dir_all(&dir.0).unwrap();
        let flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        let plan = freecam::Plan { build_exe: flight.build_exe.clone(), game_exe: flight.game_exe.clone(), console: Console::X, prefixes: vec!["DEMO_".into()],
            title_settings: Some(dir.0.join("settings")), save: None, cache_dir: dir.0.join("cache"), runs_dir: dir.0.join("runs") };
        let command = flight.command(&Console::X, &plan, &dir.0);
        let set: std::collections::HashMap<String, Option<String>> = command.as_std().get_envs()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), value.map(|v| v.to_string_lossy().into_owned()))).collect();
        for (name, value) in freecam::environment(&flight.switches, &flight.prefixes, &Console::X, 240) {
            if name != "DEMO_RESOLUTION" { assert_eq!(set.get(&name), Some(&value), "{name}"); }
        }
        assert_eq!(set["DEMO_RESOLUTION"].as_deref(), Some("from-victory"), "the build's own values go last");
        assert_eq!(set["LARP_SHADER_REPLACE"], Some(dir.0.join("shaders").to_string_lossy().into_owned()));
    }

    #[test]
    fn a_flight_writes_the_titles_profile_settings_with_its_settings() {
        let dir = build_repairs::ScratchFolder::new("profile-settings").unwrap();
        let flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        let (_, _, settings) = flight.console_files(&Console::S, &dir.0.join("flight")).unwrap();
        let expected = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/activity-kit/saves/openworld/7952987A/storage/settings/settings.xml")).unwrap();
        assert_eq!(fs::read_to_string(settings.join("storage").join("settings").join("settings.xml")).unwrap(), expected);
        assert!(settings.join("settings.ini").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_flight_reports_to_its_record_and_saves_its_results() {
        let dir = build_repairs::ScratchFolder::new("flight").unwrap();
        let (runs, sink) = (Runs::new(dir.0.join("runs")), Arc::new(Heard::default()));
        let mut flight = flight(&dir.0, sink.clone(), Arc::new(Pretend { tool: tool(), line: "echo zone 6/6" }));
        flight.skip_warmup = false;
        flight.lock = runs.acquire().ok();
        let begun = flight.begin(&runs, Console::S);
        let id = begun.run_id().to_string();
        assert!(tokio::runtime::Runtime::new().unwrap().block_on(flight.run(&runs, vec![Console::S], Some(begun))));
        let record = runs.read(&id).unwrap();
        assert_eq!((&record["state"], &record["progress"], &record["message"]), (&json!("completed"), &json!(1.0), &Value::Null));
        for file in ["freecam.json", "gate_receipt.json", "warmup", "measured"] { assert!(dir.0.join("freecam").join(&id).join(file).exists(), "{file}"); }
        let heard = sink.0.lock().unwrap();
        let last = heard.last().unwrap();
        assert_eq!((last.0.as_str(), &last.1["ok"], last.1["zips"].as_array().unwrap().len()), ("run:completed", &json!(true), 1));
        assert!(heard.iter().any(|(event, data)| event == "run:telemetry" && data["scene"] == "Measured zone 6/6, Recorded"));
        assert!(!heard.iter().any(|(event, data)| event != "run:telemetry" && data.to_string().contains("zone 6/6")), "progress lines stay out of the log");
    }

    #[cfg(windows)]
    #[test]
    fn repeated_flights_share_one_warm_up_and_name_their_series() {
        let dir = build_repairs::ScratchFolder::new("series").unwrap();
        let (runs, sink) = (Runs::new(dir.0.join("runs")), Arc::new(Heard::default()));
        let mut flight = flight(&dir.0, sink.clone(), Arc::new(Pretend { tool: tool(), line: "echo zone 6/6" }));
        (flight.skip_warmup, flight.repeats) = (false, 3);
        flight.lock = runs.acquire().ok();
        let begun = flight.begin(&runs, Console::S);
        let first = begun.run_id().to_string();
        assert!(tokio::runtime::Runtime::new().unwrap().block_on(flight.run(&runs, vec![Console::S], Some(begun))));
        let mut flown: Vec<(i64, String, bool)> = fs::read_dir(dir.0.join("freecam")).unwrap().flatten().filter_map(|entry| {
            let summary: Value = serde_json::from_str(&fs::read_to_string(entry.path().join("freecam.json")).ok()?).ok()?;
            Some((summary["series"]["index"].as_i64()?, summary["series"]["id"].as_str()?.to_string(), entry.path().join("warmup").exists()))
        }).collect();
        flown.sort();
        assert_eq!(flown, [(1, first.clone(), true), (2, first.clone(), false), (3, first, false)]);
        let heard = sink.0.lock().unwrap();
        assert_eq!(heard.last().unwrap().1["zips"].as_array().unwrap().len(), 3);
    }

    #[cfg(windows)]
    #[test]
    fn a_series_ends_when_its_first_flight_fails() {
        let dir = build_repairs::ScratchFolder::new("series-fails").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        let mut flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        // A folder where the results should go cannot be made below a file.
        (flight.root, flight.repeats) = (dir.0.join("file").join("freecam"), 3);
        fs::write(dir.0.join("file"), "").unwrap();
        flight.lock = runs.acquire().ok();
        assert!(!tokio::runtime::Runtime::new().unwrap().block_on(flight.run(&runs, vec![Console::S], None)));
        let records = fs::read_dir(dir.0.join("runs")).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|kind| kind == "json") && e.file_name() != "active.json").count();
        assert_eq!(records, 1, "the second and third did not start");
    }

    #[cfg(windows)]
    #[test]
    fn a_cancel_file_ends_the_flight_and_the_next_console() {
        let dir = build_repairs::ScratchFolder::new("cancel").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        let mut flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "ping -n 60 127.0.0.1" }));
        flight.lock = runs.acquire().ok();
        let begun = flight.begin(&runs, Console::S);
        let id = begun.run_id().to_string();
        let started = Instant::now();
        let finished = tokio::runtime::Runtime::new().unwrap().block_on(async {
            let ask = async { tokio::time::sleep(Duration::from_secs(6)).await; runs.request_cancel(&id).unwrap(); };
            tokio::join!(flight.run(&runs, vec![Console::S, Console::X], Some(begun)), ask).0
        });
        assert!(!finished);
        assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
        assert_eq!(runs.read(&id).unwrap()["state"], "cancelled");
        assert_eq!(fs::read_dir(dir.0.join("freecam")).unwrap().flatten().filter(|e| e.path().join("measured").is_dir()).count(), 1, "the Series X did not fly");
    }

    #[cfg(windows)]
    #[test]
    fn the_recorder_gets_its_orders_and_reports_to_the_page() {
        let dir = build_repairs::ScratchFolder::new("recorder").unwrap();
        fs::write(dir.0.join("say.cmd"), "@echo off\r\necho {\"phase\":\"ready\"}\r\nset /p a=\r\necho {\"phase\":\"%a%\"}\r\nexit %code%\r\n").unwrap();
        for (code, ok) in [("0", true), ("1", false)] {
            let sink = Arc::new(Heard::default());
            // It starts in <root>\recordings\<flight>.
            let mut flight = flight(&dir.0, sink.clone(), Arc::new(Pretend { tool: tool(), line: "..\\..\\..\\say.cmd" }));
            flight.victory_env.push(("code".into(), code.into()));
            let (build_active, job_pid) = (flight.build_active.clone(), flight.job_pid.clone());
            *build_active.lock().unwrap() = true;
            let (orders, inbox) = tokio::sync::mpsc::unbounded_channel();
            orders.send("save my pier".to_string()).unwrap();
            tokio::runtime::Runtime::new().unwrap().block_on(flight.record(Console::S, inbox));
            let heard = sink.0.lock().unwrap();
            let said: Vec<&Value> = heard.iter().filter(|(event, _)| event == "recorder:state").map(|(_, said)| said).collect();
            assert_eq!(said.iter().map(|said| said["phase"].as_str().unwrap()).collect::<Vec<_>>(), ["ready", "save my pier", "closed"]);
            assert_eq!((said[2]["ok"].as_bool(), said[2]["error"].is_null()), (Some(ok), ok));
            assert!(!*build_active.lock().unwrap() && job_pid.lock().unwrap().is_none(), "the next run can start");
        }
    }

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
