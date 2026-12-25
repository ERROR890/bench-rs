//! One flight: prepares the run folder, starts the build, follows the DLL through every pass and writes run.json.
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use windows_sys::core::{w, PCWSTR};
use windows_sys::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};

use super::game::{Game, HOOK_TIMEOUT};
use super::load::{LoadMonitor, Phase};
use super::rules::{self, Session, Step};
use super::track::{self, Track};
use super::tree::Handle;
use super::{exit_code, frames, hex, inject, invalid, python_json, qpc_ns, say, sha256_file, Failure, Outcome};

/// The DLL that flies the camera and records the frames, built from `flight/dll` with this program.
const DLL: &[u8] = include_bytes!(env!("MERIDIAN_FLIGHT_DLL"));
/// Builds know the DLL by this name and set themselves up for a benchmark.
const DLL_NAME: &str = "virage.dll";
/// The first start of a build may compile shaders for a long time.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(2400);
/// The longest a pass may take to reach its start and warm up after the one before it.
const PASS_TRANSITION: Duration = Duration::from_secs(90);

/// What a build reads its folders and keys from, under each of its prefixes.
const DEFAULT_PREFIXES: [&str; 2] = ["VICTORY_", "KELVAROQ_"];
const LARP_PREFIXES: [&str; 2] = ["LARP_", "VICTORY_"];
/// Settings of an earlier session that must not reach the build.
const FORGOTTEN: [&str; 9] = ["VICTORY_KEYS_FROM", "VICTORY_INPUT_REPLAY", "VICTORY_KEYS_FILE", "KELVAROQ_KEYS_FILE", "LARP_KEYS_FILE",
    "LARP_KEYS_FROM", "LARP_INPUT_REPLAY", "LARP_INPUT_SCRIPT", "LARP_PRELOAD"];

const BOOT_REFUSALS: [&str; 4] = ["unexpected code, nothing patched", "not the expected build; nothing patched",
    "the title never appeared in memory; nothing patched", "script_call: unexpected code, no tick"];

/// What to fly, with which build.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Request {
    pub track: String,
    pub build: PathBuf,
    pub game: PathBuf,
    pub console: String,
    pub runs: PathBuf,
    pub cache: PathBuf,
    pub title_settings: Option<PathBuf>,
    pub prefixes: Vec<String>,
}

impl Request {
    pub(crate) fn arguments(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        let mut add = |name: &str, value: &dyn AsRef<std::ffi::OsStr>| args.extend([name.into(), value.as_ref().to_owned()]);
        add("--track", &self.track);
        add("--build", &self.build);
        add("--game", &self.game);
        add("--console", &self.console);
        add("--runs", &self.runs);
        add("--cache", &self.cache);
        if let Some(settings) = &self.title_settings { add("--title-settings", settings); }
        for prefix in &self.prefixes { add("--env-prefix", prefix); }
        args
    }

    fn parse(args: &[String]) -> Outcome<Self> {
        let mut values: Vec<(&str, &String)> = Vec::new();
        for pair in args.chunks(2) {
            let name = pair[0].as_str();
            let value = pair.get(1).ok_or_else(|| invalid(format!("{name} needs a value")))?;
            if !["--track", "--build", "--game", "--console", "--runs", "--cache", "--title-settings", "--env-prefix"].contains(&name) {
                return Err(invalid(format!("Unknown option: {name}")));
            }
            values.push((name, value));
        }
        let find = |name: &str| values.iter().find(|(known, _)| *known == name).map(|(_, value)| value.to_string());
        let need = |name: &str| find(name).ok_or_else(|| invalid(format!("{name} is missing")));
        Ok(Self {
            track: need("--track")?,
            build: need("--build")?.into(),
            game: need("--game")?.into(),
            console: need("--console")?,
            runs: need("--runs")?.into(),
            cache: need("--cache")?.into(),
            title_settings: find("--title-settings").map(PathBuf::from),
            prefixes: values.iter().filter(|(name, _)| *name == "--env-prefix").map(|(_, value)| value.to_string()).collect(),
        })
    }
}

/// There while a flight is on, for another Meridian: one whose own Meridian was ended still flies.
const FLYING: PCWSTR = w!(r"Local\MeridianFlight");

/// Says so until the handle is closed.
fn mark_flying() -> Option<Handle> { Handle::new(unsafe { CreateMutexW(null(), 0, FLYING) }) }

pub(crate) fn is_flying() -> bool { Handle::new(unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, FLYING) }).is_some() }

/// The process of one flight. Returns its exit code.
pub(crate) fn main(args: &[String]) -> i32 {
    keep_pipes_from_the_game();
    let _flying = mark_flying();
    match Request::parse(args).and_then(|request| fly(&request, &Limits::default())) {
        Ok(code) => code,
        Err(failure) => {
            let _ = writeln!(std::io::stderr(), "{}", failure.message);
            failure.exit_code()
        }
    }
}

/// Meridian reads this program's output until every process that holds it is gone: the game must not hold it.
fn keep_pipes_from_the_game() {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: Windows refuses a handle that is not there.
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
}

/// How long the parts of a flight may take. Only the tests change it.
pub(super) struct Limits {
    pub startup: Duration,
    pub hook: Duration,
    pub stall: Duration,
    /// Whether the PC must be idle before the launch.
    pub idle: bool,
    /// More of the environment of the build.
    #[cfg(test)]
    pub environment: Vec<(&'static str, String)>,
}

impl Default for Limits {
    fn default() -> Self { Self { startup: STARTUP_TIMEOUT, hook: HOOK_TIMEOUT, stall: Duration::from_secs(rules::STALL), idle: true, #[cfg(test)] environment: Vec::new() } }
}

/// The full path of something that exists, without the `\\?\` that some builds do not understand.
fn full_path(path: &Path) -> Outcome<PathBuf> {
    path.canonicalize().map(|path| crate::display_path(&path).into()).map_err(|err| invalid(format!("Cannot find {}: {err}", path.display())))
}

fn full_file(path: &Path) -> Outcome<PathBuf> {
    let path = full_path(path)?;
    if path.is_file() { Ok(path) } else { Err(invalid(format!("Expected a file: {}", path.display()))) }
}

/// Whether `path` is `folder` or lies in it, on a file system that does not tell cases apart.
fn is_inside(path: &Path, folder: &Path) -> bool {
    let parts = |path: &Path| path.components().map(|part: Component| part.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    parts(path).starts_with(&parts(folder))
}

/// `MiniXS.exe` and `larp.exe`, and versions of them.
fn is_larp(build: &Path) -> bool {
    let stem = build.file_stem().map(|stem| stem.to_string_lossy().to_lowercase()).unwrap_or_default();
    ["larp", "minixs"].iter().any(|name| stem.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_'])))
}

fn unwritable(path: &Path, err: std::io::Error) -> Failure {
    Failure::new("run_invalid", format!("Cannot write {}: {err}", path.file_name().unwrap_or_default().to_string_lossy()))
}

/// Replaces run.json. It is saved often during a flight; only the last time waits for the disk.
fn save_report(path: &Path, report: &Value, last: bool) -> Outcome<()> {
    let temporary = path.with_extension("tmp");
    (|| {
        let mut file = File::create(&temporary)?;
        file.write_all(format!("{report:#}\n").as_bytes())?;
        if last { file.sync_all()?; }
        drop(file);
        frames::move_into_place(&temporary, path)
    })().map_err(|err| unwritable(path, err))
}

/// The digest of a folder: over the names and digests of its files.
fn tree_digest(root: &Path) -> Result<String, String> {
    let mut files: Vec<PathBuf> = walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok).filter(|entry| entry.file_type().is_file()).map(|entry| entry.into_path()).collect();
    files.sort_by_key(|path| path.components().map(|part| part.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>());
    let entries = files.iter().map(|path| Ok(json!([path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/"), sha256_file(path)?])));
    Ok(hex(&Sha256::digest(python_json(&Value::Array(entries.collect::<Result<_, String>>()?)))))
}

/// Copies the title's settings into the empty data folder of the run, and returns their digest. No save is taken.
fn copy_title_settings(source: &Path, data: &Path) -> Result<String, String> {
    let target = data.join(source.file_name().unwrap_or_default());
    let mut copied = Vec::new();
    for name in ["settings.ini", "storage/settings"] {
        let (from, to) = (source.join(name), target.join(name));
        if from.is_dir() {
            for entry in walkdir::WalkDir::new(&from) {
                let entry = entry.map_err(|err| err.to_string())?;
                let to = to.join(entry.path().strip_prefix(&from).map_err(|err| err.to_string())?);
                if entry.file_type().is_dir() { fs::create_dir_all(&to) } else { fs::copy(entry.path(), &to).map(|_| ()) }.map_err(|err| format!("{}: {err}", to.display()))?;
            }
            copied.push(json!([name, tree_digest(&to)?]));
        } else if from.is_file() {
            to.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::copy(&from, &to)).map_err(|err| format!("{}: {err}", to.display()))?;
            copied.push(json!([name, sha256_file(&to)?]));
        }
    }
    if copied.is_empty() { return Err(format!("no settings in {}", source.display())); }
    Ok(hex(&Sha256::digest(python_json(&Value::Array(copied)))))
}

/// The build's log, read as it grows.
struct PortLog {
    path: PathBuf,
    offset: u64,
    rest: Vec<u8>,
    /// The first time the DLL said that it could not set up the game.
    refusal: Option<&'static str>,
    /// The first game save the build could not write. The game then shows a screen that waits for a button and covers the
    /// scene, so frames measured from then on are not the flight.
    failed_save: Option<String>,
}

impl PortLog {
    fn new(path: PathBuf) -> Self { Self { path, offset: 0, rest: Vec::new(), refusal: None, failed_save: None } }

    fn read(&mut self) {
        let mut read = || -> std::io::Result<u64> {
            let mut file = File::open(&self.path)?;
            file.seek(SeekFrom::Start(self.offset))?;
            file.read_to_end(&mut self.rest).map(|read| read as u64)
        };
        self.offset += read().unwrap_or(0);
        let data = std::mem::take(&mut self.rest);
        for line in data.split_inclusive(|byte| *byte == b'\n') {
            let text = String::from_utf8_lossy(line);
            if self.refusal.is_none() { self.refusal = BOOT_REFUSALS.into_iter().find(|message| text.contains(message)); }
            if !line.ends_with(b"\n") {
                self.rest = line.to_vec();
            } else if self.failed_save.is_none() {
                self.failed_save = text.find("xgamesave: game save dir=").map(|at| text[at..].trim().to_string());
            }
        }
    }
}

/// The log of its own that a build may name on its console (`| Log: <path>`).
fn other_log(port_log: &Path) -> Option<PathBuf> {
    static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\|\s*)Log:\s+(.+\.log)\s*$").expect("a valid pattern"));
    BufReader::new(File::open(port_log).ok()?).split(b'\n').map_while(Result::ok)
        .find_map(|line| NAMED.captures(String::from_utf8_lossy(&line).trim()).map(|found| found[1].trim().into()))
}

/// Follows the DLL through every pass.
fn follow(game: &mut Game, run: &Path, track: &Track, monitor: &mut LoadMonitor, limits: &Limits, report: &mut Value) -> Outcome<()> {
    let mut session = Session::new(track.passes.iter().map(|pass| pass.seconds).collect());
    let (event_file, frame_file) = (run.join("scenario.jsonl"), run.join("presents.csv"));
    let (report_file, hook_file) = (run.join("run.json"), run.join("virage-loaded.txt"));
    let mut log = PortLog::new(run.join("victory.log"));
    let mut samples: Vec<Value> = Vec::new();
    let started = Instant::now();
    let mut deadline = started + limits.startup;
    let mut waiting_for = "the game to load".to_string();
    let mut hooked = false;
    let (mut frame_bytes, mut last_frame) = (0, started);
    while Instant::now() < deadline {
        game.check_injector(report)?;
        // What the DLL wrote is read before the end of the game counts, so a crash still leaves the passes that finished
        // before it.
        let exited = game.ended();
        hooked = hooked || hook_file.is_file();
        if !hooked && !exited && started.elapsed() >= limits.hook {
            return Err(Failure::new("hook_not_loaded", format!("{DLL_NAME} did not load into the port: no virage-loaded.txt after {} s", limits.hook.as_secs())));
        }
        log.read();
        if let Some(refusal) = log.refusal { return Err(Failure::new("setup_failed", format!("{DLL_NAME} could not set up the game: {refusal}"))); }
        if event_file.is_file() {
            let text = fs::read_to_string(&event_file).map_err(|err| Failure::new("internal", format!("Cannot read scenario.jsonl: {err}")))?;
            for line in session.new_lines(&text, report)? {
                match session.feed(line, report, &samples)? {
                    Step::Anchor(pid) => game.started_session(pid),
                    Step::Flight(pass) => {
                        game.start_flight();
                        last_frame = Instant::now();
                        deadline = last_frame + Duration::from_secs(track.passes[pass].seconds as u64 + rules::PASS_MARGIN + rules::MAX_SLOWDOWN);
                        waiting_for = format!("pass {} to finish", pass + 1);
                    }
                    Step::Landed(pass) => {
                        deadline = Instant::now() + PASS_TRANSITION;
                        waiting_for = if pass + 1 == track.passes.len() { "the session to end".into() } else { format!("pass {} to start", pass + 2) };
                    }
                    Step::Finished => return save_report(&report_file, report, false),
                    Step::Other => {}
                }
            }
            save_report(&report_file, report, false)?;
        }
        if exited {
            let code = game.exit_code();
            let said = code.map_or("exit code unknown".to_string(), |code| code.to_string());
            return Err(Failure::new("game_exited", format!("The game exited during the flyover ({said})")).with("game_exit_code", json!(code)));
        }
        if let Some(line) = &log.failed_save {
            report["save_failure"] = json!(line);
            let line: String = line.chars().take(160).collect();
            return Err(Failure::new("save_failed", format!("The build could not write a game save; the game's save-failed screen blocks the run ({line})")));
        }
        let capture = !report["capture_start_qpc_ns"].is_null();
        if capture {
            let bytes = fs::metadata(&frame_file).map_or(0, |file| file.len());
            if bytes != frame_bytes {
                frame_bytes = bytes;
                last_frame = Instant::now();
            } else if last_frame.elapsed() >= limits.stall {
                return Err(Failure::new("frames_stalled", format!("No frames presented for {} s during the flyover", limits.stall.as_secs())));
            }
        }
        // At most a second: an exit of the game must not wait for the load counters.
        samples.extend(monitor.sample(if capture { Phase::Capture } else { Phase::Startup }, &game.pids(), Duration::from_secs(1))?);
    }
    Err(Failure::new(if report["capture_start_qpc_ns"].is_null() { "startup_timeout" } else { "scenario_timeout" },
        format!("Flyover timed out waiting for {waiting_for}; see scenario.jsonl and victory.log")))
}

/// The checked paths of a flight.
struct Place {
    build: PathBuf,
    game: PathBuf,
    title_settings: Option<PathBuf>,
    cache: PathBuf,
    run: PathBuf,
}

/// The build with everything it is told: the DLL's settings, and its own under each of its prefixes.
fn port_command(request: &Request, place: &Place, track: &Track, limits: &Limits, prefixes: &[String], load_dlls: &[String]) -> Outcome<Command> {
    let run = &place.run;
    let mut command = Command::new(&place.build);
    command.arg("run").arg(&place.game).arg("--execute").args(["--console", &request.console]).current_dir(run).stdin(Stdio::null());
    #[cfg(test)]
    command.envs(limits.environment.iter().cloned());
    // Settings from an earlier session must not reach the DLL.
    for (name, _) in std::env::vars_os() { if name.to_string_lossy().to_uppercase().starts_with("BENCHMARK_") { command.env_remove(name); } }
    for (index, pass) in track.passes.iter().enumerate() {
        let file = run.join(format!("p{}-path.csv", index + 1));
        if let Some(path) = pass.path_csv() { fs::write(&file, path).map_err(|err| unwritable(&file, err))?; }
        for (name, value) in pass.environment(index + 1, &file) { command.env(name, value.as_str().unwrap_or_default()); }
    }
    command.env("BENCHMARK_RUN_DIR", run).env("BENCHMARK_METRICS_DIR", run.join("metrics")).env("BENCHMARK_GAME_EXE", &place.game)
        .env("BENCHMARK_FRAME_FILE", run.join("presents.csv")).env("BENCHMARK_SCENARIO_STARTUP_TIMEOUT", limits.startup.as_secs().to_string())
        .env("BENCHMARK_PASS_COUNT", track.passes.len().to_string())
        // The camera shows the route from the first frame of each pass; the hidden character only keeps the world
        // streaming around it.
        .env("BENCHMARK_CAMERA_ONLY", "1").env("VIRAGE_FLIGHT", "1")
        // This program loads the DLL when the build does not. A build that reads the DLL list loads the same file from
        // the same path, so the two are one module.
        .env("BENCHMARK_BOOT_FALLBACK", "1");
    // The DLL skips the startup screens: no key is needed.
    command.env("VICTORY_CONTROLS", "keyboard").env("VICTORY_KEYS", "");
    let larp = prefixes.iter().any(|prefix| prefix == "LARP_") || is_larp(&place.build);
    for name in FORGOTTEN.iter().filter(|name| larp || !name.starts_with("LARP_") || **name == "LARP_KEYS_FILE") { command.env_remove(name); }
    if larp { command.env("LARP_CONTROLS", "keyboard").env("LARP_KEYS", ""); }
    let folder = place.game.parent().unwrap_or(&place.game);
    for prefix in prefixes.iter().map(String::as_str).chain(["VICTORY_"]) {
        command.env(format!("{prefix}GAME_DIR"), folder).env(format!("{prefix}DATA_DIR"), run.join("data"))
            .env(format!("{prefix}CACHE_DIR"), &place.cache).env(format!("{prefix}KEYS"), "");
    }
    for prefix in prefixes.iter().map(String::as_str).chain(DEFAULT_PREFIXES) { command.env_remove(format!("{prefix}LOAD_DLLS")); }
    for name in load_dlls { command.env(name, run.join(DLL_NAME)); }
    Ok(command)
}

/// Starts the build and flies. The game and the counters go to the caller, who ends them whatever happens here.
fn launch(command: &mut Command, place: &Place, track: &Track, limits: &Limits, report: &mut Value, game: &mut Option<Game>, monitor: &mut Option<LoadMonitor>) -> Outcome<()> {
    let run = &place.run;
    let monitor = monitor.insert(LoadMonitor::start(&run.join("load.jsonl"), &run.join("load.stderr.log"))?);
    let port_log = run.join("victory.log");
    let output = File::create(&port_log).map_err(|err| unwritable(&port_log, err))?;
    let errors = output.try_clone().map_err(|err| unwritable(&port_log, err))?;
    if limits.idle { monitor.wait_for_idle()?; }
    let process = command.stdout(output).stderr(errors).spawn().map_err(|err| Failure::new("internal", format!("Cannot start {}: {err}", place.build.display())))?;
    let game = game.insert(Game::new(process, &place.build.file_name().unwrap_or_default().to_string_lossy()));
    let mut header = Vec::new();
    File::open(&place.game).and_then(|file| file.take(0x1000).read_to_end(&mut header)).map_err(|err| Failure::new("internal", format!("Cannot read {}: {err}", place.game.display())))?;
    game.watch(run.join(DLL_NAME), inject::pe_identity(&header), run.join("virage-loaded.txt"))?;
    follow(game, run, track, monitor, limits, report)
}

/// The run folder with everything the DLL and the build need. Returns the build, ready to start.
fn prepare(request: &Request, place: &Place, track: &Track, limits: &Limits, prefixes: &[String], load_dlls: &[String], report: &mut Value) -> Outcome<Command> {
    let internal = |message: String| Failure::new("internal", message);
    // An empty data folder of the run's own: the build reads no save or profile of the player.
    let data = place.run.join("data");
    fs::create_dir(&data).map_err(|err| unwritable(&data, err))?;
    if let Some(settings) = &place.title_settings {
        report["title_settings_sha256"] = json!(copy_title_settings(settings, &data).map_err(|err| internal(format!("Cannot copy the title's settings: {err}")))?);
    }
    let dll = place.run.join(DLL_NAME);
    fs::write(&dll, DLL).map_err(|err| unwritable(&dll, err))?;
    report["boot_dll_sha256"] = json!(sha256_file(&dll).map_err(internal)?);
    let keys = place.run.join("flight-input.txt");
    File::create(&keys).map_err(|err| unwritable(&keys, err))?;
    port_command(request, place, track, limits, prefixes, load_dlls)
}

/// Flies the track once. An error means that there is no run folder; everything later is in its run.json.
pub(super) fn fly(request: &Request, limits: &Limits) -> Outcome<i32> {
    let track = track::read(&request.track)?;
    for (index, pass) in track.passes.iter().enumerate() { say(&format!("Track {}: pass {}/{} {}/{}", track.name, index + 1, track.passes.len(), pass.part, pass.name)); }
    say(&track.expected_duration());
    let (build, game) = (full_file(&request.build)?, full_file(&request.game)?);
    let title_settings = request.title_settings.as_deref().map(full_path).transpose()?;
    fs::create_dir_all(&request.runs).map_err(|err| invalid(format!("Cannot create {}: {err}", request.runs.display())))?;
    let runs = full_path(&request.runs)?;
    if [game.parent(), title_settings.as_deref()].into_iter().flatten().any(|folder| is_inside(&runs, folder)) {
        return Err(invalid("The runs folder must be outside the game's folder and the folder of the title's settings"));
    }
    let cache = std::path::absolute(&request.cache).map_err(|err| invalid(format!("Cannot use {}: {err}", request.cache.display())))?;
    let build_sha = sha256_file(&build).map_err(invalid)?;
    let own = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
    let prefixes = if !request.prefixes.is_empty() { request.prefixes.clone() } else if is_larp(&build) { own(&LARP_PREFIXES) } else { own(&DEFAULT_PREFIXES) };
    let load_dlls: Vec<String> = prefixes.iter().map(|prefix| format!("{prefix}LOAD_DLLS")).collect();

    let stamp: String = crate::memguard::utc_now_rfc3339().chars().filter(char::is_ascii_alphanumeric).collect();
    let id = format!("{stamp}-{}", &hex(&Sha256::digest(format!("{} {}", std::process::id(), qpc_ns())))[..8]);
    let run = runs.join(&id);
    fs::create_dir(&run).and_then(|()| fs::create_dir(run.join("metrics"))).map_err(|err| invalid(format!("Cannot create {}: {err}", run.display())))?;
    say(&format!("Run: {}", run.display()));
    let args = ["--console", &request.console];
    let dll_sha = hex(&Sha256::digest(DLL));
    let mut report = json!({
        "schema": 2,
        "id": id,
        "status": "starting",
        "requested_seconds": track.passes.iter().map(|pass| pass.seconds).sum::<i64>(),
        // The names of VIrage, which Meridian and older results use.
        "build": {"executable_sha256": build_sha, "victory_sha256": build_sha, "virage_dll_sha256": dll_sha, "virage_version": super::VERSION,
            "virage_tag": super::PORTED_TAG, "virage_upstream": super::UPSTREAM, "virage_commit": super::PORTED_COMMIT, "meridian_version": env!("CARGO_PKG_VERSION")},
        "limits": {"background_cpu_percent": rules::MAX_BACKGROUND_CPU, "background_gpu_engine_percent": rules::MAX_BACKGROUND_GPU, "sustained_seconds": rules::SUSTAINED,
            "stall_seconds": limits.stall.as_secs(), "pass_margin_seconds": rules::PASS_MARGIN, "load_silence_seconds": rules::LOAD_SILENCE, "max_slowdown_seconds": rules::MAX_SLOWDOWN},
        "frame_source": "virage.dll DXGI Present/Present1 vtable, dominant swap chain",
        "launch": {"launcher": "victory", "args": args, "victory_args": args, "title_args": [], "environment_keys": [], "load_dlls_env": load_dlls, "env_prefix": prefixes,
            "subcommand": "run", "inject": true, "load_sampler": {"name": "meridian", "version": env!("CARGO_PKG_VERSION")}},
        "save_mode": "direct",
        "metrics": {"schema": 1, "directory": "metrics", "clock": "qpc_ns"},
        "track": {"name": track.name, "sha256": track.sha256},
        "scenario": {"expected_anchor": null, "events": []},
        "passes": track.passes.iter().enumerate().map(|(index, pass)| pass.report(index + 1)).collect::<Vec<_>>(),
    });
    if let Some(nudge) = track.nudge() { report["scenario"]["camera_nudge_s"] = nudge; }
    if let Some(most) = std::env::var_os("VICTORY_WINDOW_MAX") { report["launch"]["window_max"] = json!(most.to_string_lossy()); }
    let report_file = run.join("run.json");
    if let Err(failure) = save_report(&report_file, &report, false) {
        say(&format!("failed: {}", failure.message));
        return Ok(failure.exit_code());
    }

    let place = Place { build, game, title_settings, cache, run };
    let (mut game, mut monitor) = (None, None);
    // The game must not outlive this program, whatever went wrong.
    let flown = catch_unwind(AssertUnwindSafe(|| {
        let mut command = prepare(request, &place, &track, limits, &prefixes, &load_dlls, &mut report)?;
        launch(&mut command, &place, &track, limits, &mut report, &mut game, &mut monitor)
    }));
    match flown {
        Ok(Ok(())) => {
            let disturbed = report["passes"].as_array().into_iter().flatten().any(|pass| pass["status"] == "contaminated");
            report["status"] = json!(if disturbed { "contaminated" } else { "complete" });
        }
        Ok(Err(failure)) => failure.put_into(&mut report),
        Err(_) => Failure::new("internal", "The flight program failed; its message is in the console output").put_into(&mut report),
    }
    finish(&place, game, monitor, &mut report);
    if let Err(failure) = save_report(&report_file, &report, true) {
        if rules::landed(&report) { failure.put_into(&mut report); } else { let _ = writeln!(std::io::stderr(), "{}", failure.message); }
    }
    say(&format!("{}: {}", report["status"].as_str().unwrap_or_default(), report_file.display()));
    if let Some(reason) = report["reason"].as_str() { say(reason); }
    Ok(exit_code(&report))
}

/// Ends the game, then reads what it left behind.
fn finish(place: &Place, game: Option<Game>, monitor: Option<LoadMonitor>, report: &mut Value) {
    let run = &place.run;
    // The whole tree, before presents.csv is read: nothing writes to it any more.
    if let Some(game) = game { game.stop(report); }
    if let Some(Err(err)) = monitor.map(LoadMonitor::finish) {
        let message = format!("Cannot finish load.jsonl: {err}");
        super::cleanup_error(report, message.clone());
        if rules::landed(report) { Failure::new("run_invalid", message).put_into(report); }
    }
    rules::stop_running_pass(report, qpc_ns());
    let windows = rules::windows(report);
    if let Some(end) = windows.iter().map(|window| window.end).max() {
        report["capture_end_qpc_ns"] = json!(end);
        match frames::capture(&run.join("presents.csv"), &run.join("frames.csv"), &windows) {
            Ok(summary) => rules::take_summary(report, summary),
            Err(err) => {
                let message = format!("Cannot read frame data: {err}");
                if rules::landed(report) { Failure::new("frame_data", message).put_into(report); } else { super::cleanup_error(report, message); }
            }
        }
    }
    if let Some(log) = other_log(&run.join("victory.log")).filter(|log| log.is_file()) {
        let name = log.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // One that is in the run folder already stays as it is.
        if !run.join(&name).exists() {
            match fs::copy(&log, run.join(&name)) {
                Ok(_) => report["launch"]["port_log"] = json!(name),
                Err(err) => super::cleanup_error(report, format!("Cannot copy {}: {err}", log.display())),
            }
        }
    }
    report["finished_utc"] = json!(crate::memguard::utc_now_rfc3339());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_arrives_as_it_was_sent() {
        let full = Request { track: "virage-reference".into(), build: r"D:\a build\x.exe".into(), game: r"D:\game.exe".into(), console: "series-x".into(), runs: "r".into(), cache: "c".into(),
            title_settings: Some("s".into()), prefixes: vec!["LARP_".into(), "VICTORY_".into()] };
        for request in [Request { title_settings: None, prefixes: vec![], ..full.clone() }, full.clone()] {
            let args: Vec<String> = request.arguments().into_iter().map(|arg| arg.into_string().unwrap()).collect();
            assert_eq!(Request::parse(&args).unwrap(), request);
            assert!(Request::parse(&args[1..]).is_err() && Request::parse(&args[2..]).is_err() && Request::parse(&args[..args.len() - 1]).is_err());
        }
    }

    #[test]
    fn a_log_is_read_as_it_grows() {
        let folder = crate::build_repairs::ScratchFolder::new("port-log").unwrap();
        fs::create_dir_all(&folder.0).unwrap();
        let path = folder.0.join("victory.log");
        let mut log = PortLog::new(path.clone());
        log.read();
        let mut file = File::create(&path).unwrap();
        for (text, refusal, save) in [("a xgamesave: game sa", None, None), ("ve dir=C:/x: den", None, None), ("ied\nvirage: the title never appeared in memory; nothing patched", Some(BOOT_REFUSALS[2]), Some("xgamesave: game save dir=C:/x: denied")),
            ("\nxgamesave: game save dir=later\n", Some(BOOT_REFUSALS[2]), Some("xgamesave: game save dir=C:/x: denied"))] {
            file.write_all(text.as_bytes()).unwrap();
            log.read();
            assert_eq!((log.refusal, log.failed_save.as_deref()), (refusal, save), "{text}");
        }
    }

    #[test]
    fn another_meridian_sees_a_flight() {
        let _flying = mark_flying().unwrap();
        assert!(is_flying());
    }

    #[test]
    fn larp_builds_are_known_by_name() {
        for (name, larp) in [("MiniXS.exe", true), ("larp-0.4.exe", true), ("LARP_x.exe", true), ("larper.exe", false), ("victory.exe", false)] { assert_eq!(is_larp(Path::new(name)), larp, "{name}"); }
        assert!(is_inside(Path::new(r"D:\Game\runs"), Path::new(r"d:\game")) && !is_inside(Path::new(r"D:\Games"), Path::new(r"D:\Game")));
    }
}
