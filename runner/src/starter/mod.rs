// SPDX-License-Identifier: GPL-3.0-only
//! The starter: checks everything, starts the build, brings it into the
//! running world, loads the DLL, captures the frames of the route or records a
//! new one, closes the game the normal way and writes the results.
//!
//! It runs with the user's own rights. It installs nothing, uses no network,
//! and touches only the process it started and what that one starts. It never
//! ends a build by force that is the game itself; if the build starts the game
//! as another process, nothing of both stays behind.

pub mod capture;
pub mod evidence;
pub mod finish;
pub mod game;
pub mod look;
pub mod options;
pub mod record;
pub mod result;
pub mod run;
pub mod start_screens;
mod tree;
pub mod window;
pub mod window_process;

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{BufRead, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;

use serde::Serialize;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

use self::game::{DLL_NAME, Image, Target, processes};
use self::options::{Asked, Options, USAGE, is_recording, out_of, use_out};
use self::record::{Open, Recording, is_free};
use self::result::{Report, Status};
use self::run::{Job, TIMES, Task, run};
use self::window::Cockpit;
use self::window_process::WindowProcess;
use crate::route::{Light, Route};
use crate::title;
use crate::track::Track;

/// Set by `stop` on stdin and by Ctrl+C.
static STOP: AtomicBool = AtomicBool::new(false);
/// The other lines from stdin, for the recorder.
static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

const REFUSED: i32 = 2;

/// Programs that must not run beside a measurement: games, benchmarks,
/// compilers. The names' starts, in lower case.
const BUSY: [&str; 16] = [
    "mothercore",
    "oreo",
    "victory",
    "revive",
    "larp",
    "soncore",
    "game_scarlett",
    "meridian-runner",
    "cargo.",
    "rustc.",
    "cl.",
    "link.",
    "rust-lld",
    "msbuild",
    "ninja.",
    "clang",
];

fn busy<'a>(names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    names
        .filter(|n| {
            let n = n.to_lowercase();
            BUSY.iter().any(|b| n.starts_with(b))
        })
        .collect()
}

/// One line on stdout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Progress<'a> {
    pub phase: &'a str,
    pub progress: f64,
    pub text: &'a str,
    /// 1-based zone number in a track run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone: Option<usize>,
    /// Total number of zones in a track run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zones: Option<usize>,
    /// Name of the active zone in a track run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone_name: Option<&'a str>,
    /// The length of the recording so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    /// The route file that was saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<&'a str>,
    /// Why a command was refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'a str>,
}

/// Nobody may be listening any more; that is no reason to stop.
fn print_progress(p: Progress) {
    if let Ok(line) = serde_json::to_string(&p) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    }
}

/// Ctrl+C asks for the same end as `stop`.
unsafe extern "system" fn on_ctrl_c(_: u32) -> i32 {
    STOP.store(true, SeqCst);
    1
}

/// One command per line. A closed stdin is no command. Everything but `stop`
/// goes into `lines`, if there are any for a recorder.
fn obey(stdin: impl BufRead, stop: &AtomicBool, lines: Option<&Mutex<Vec<String>>>) {
    for line in stdin.lines() {
        match line.as_deref().map(str::trim) {
            Ok("stop") => stop.store(true, SeqCst),
            Ok("") => {}
            Ok(other) if let Some(Ok(mut lines)) = lines.map(Mutex::lock) => {
                lines.push(other.into());
            }
            Ok(other) => drop(writeln!(std::io::stderr(), "unknown command {other:?}")),
            // Not text; the next line may be.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {}
            Err(_) => return,
        }
    }
}

pub fn main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == window_process::WORD) {
        return window_process::main(&args);
    }
    // Each line goes into the file at once, so that even a runner that dies
    // leaves behind what it knew.
    let file: RefCell<Option<File>> = RefCell::new(None);
    let note = |line: &str| {
        let _ = writeln!(std::io::stderr(), "{line}");
        if let Some(file) = &mut *file.borrow_mut() {
            let _ = writeln!(file, "{line}");
        }
    };
    let options = Options::parse(&args);
    // Without a folder for the results there is only the message.
    let Some(out) = options.as_ref().ok().map(|o| o.out.clone()).or_else(|| out_of(&args)) else {
        note(&format!("Refused: {}\n{USAGE}", options.err().unwrap_or_default()));
        return REFUSED;
    };
    if let Err(e) = use_out(&out) {
        note(&format!("Refused: --out: {e}"));
        return REFUSED;
    }
    match File::create(out.join("report.txt")) {
        Ok(f) => drop(file.replace(Some(f))),
        Err(e) => note(&format!("report.txt: {e}")),
    }
    let mut report = Report::new();
    if is_recording(&args) {
        report.recording();
    }
    let progress = Cell::new(0.0);
    let code = match report.write(&out).and(options).and_then(|o| prepare(&o, &mut report, &note)) {
        Err(why) => {
            note(&format!("Refused before the game was started: {why}"));
            (report.status, report.reason) = (Status::Failed, Some(why));
            REFUSED
        }
        Ok(ready) => {
            let job = Job {
                target: &ready.target,
                task: match &ready.what {
                    What::Fly { route, presentmon } => {
                        Task::Fly { route, presentmon, session: capture::SESSION }
                    }
                    What::Track { track, presentmon } => {
                        Task::Track { track, presentmon, session: capture::SESSION }
                    }
                    What::Record { name, routes, light } => {
                        let (lines, open): (_, &Open) = (&LINES, &open_window);
                        Task::Record(Recording { light, name, routes, lines, open })
                    }
                },
                dll: &ready.dll,
                out: &out,
                times: TIMES,
                stop: &STOP,
                desktop: &start_screens::Windows,
                progress: &|p| {
                    progress.set(p.progress);
                    print_progress(p);
                },
                note: &note,
            };
            run(&job, &mut report)
        }
    };
    let status = serde_json::to_value(report.status).ok();
    let status = status.as_ref().and_then(|s| s.as_str()).unwrap_or("?");
    note(&format!(
        "status {status}, exit code {code}{}",
        report.reason.as_ref().map_or(String::new(), |r| format!(": {r}"))
    ));
    if let Err(e) = report.write(&out) {
        note(&e);
    }
    print_progress(Progress {
        phase: "done",
        progress: progress.get(),
        text: &report.last_text(),
        ..Progress::default()
    });
    code
}

fn open_window(game: Option<HWND>) -> Result<Box<dyn Cockpit>, String> {
    let own = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(Box::new(WindowProcess::open(&own, game, true)?))
}

/// What a run needs, checked.
struct Ready {
    target: Target,
    what: What,
    dll: PathBuf,
}

enum What {
    Fly { route: Route, presentmon: PathBuf },
    Track { track: Track, presentmon: PathBuf },
    Record { name: String, routes: PathBuf, light: Light },
}

/// Every check that is possible before the game starts. Fills in what is
/// known already.
fn prepare(o: &Options, report: &mut Report, note: &dyn Fn(&str)) -> Result<Ready, String> {
    print_progress(Progress {
        phase: "starting",
        text: "checking the files",
        ..Progress::default()
    });
    let own = std::env::current_exe().map_err(|e| e.to_string())?;
    let dll = own.with_file_name(DLL_NAME);
    report.build.exe = Some(o.build.display().to_string());
    report.game.exe = Some(o.game.display().to_string());
    report.console = Some(o.console.clone());

    let default_pm = || own.with_file_name("tools").join("PresentMon.exe");
    let what = match &o.asked {
        Asked::Fly { route: file, presentmon } => {
            let text = std::fs::read_to_string(file).map_err(|e| format!("--route: {e}"))?;
            let route = Route::parse(&text).map_err(|e| format!("--route: {e}"))?;
            report.route(&route, capture::sha256(file)?);
            What::Fly { route, presentmon: presentmon.clone().unwrap_or_else(default_pm) }
        }
        Asked::Track { track: file, presentmon } => {
            let track = Track::load(file).map_err(|e| format!("--track: {e}"))?;
            report.track(&track);
            track.check_supported().map_err(|e| format!("--track: {e}"))?;
            What::Track { track, presentmon: presentmon.clone().unwrap_or_else(default_pm) }
        }
        Asked::Record { name, routes, light } => {
            report.light(light);
            // Better now than after the flight.
            is_free(routes, name).map_err(|e| format!("--record-route: {e}"))?;
            What::Record { name: name.clone(), routes: routes.clone(), light: light.clone() }
        }
    };

    let running = processes()?;
    let names = running.iter().filter(|p| p.pid != std::process::id()).map(|p| p.name.as_str());
    let busy = busy(names);
    if !busy.is_empty() {
        return Err(format!("another game, benchmark or build is running: {}", busy.join(", ")));
    }
    let presentmon = match &what {
        What::Fly { presentmon, .. } | What::Track { presentmon, .. } => Some(presentmon),
        What::Record { .. } => None,
    };
    for file in [Some(&o.build), Some(&o.game), Some(&dll), presentmon, o.settings.as_ref()] {
        if let Some(file) = file.filter(|f| !f.is_file()) {
            return Err(format!("{} is missing", file.display()));
        }
    }
    if let Some(presentmon) = presentmon {
        let sha = capture::sha256(presentmon)?;
        if sha != capture::SHA256 {
            let (file, tool) = (presentmon.display(), capture::TOOL);
            return Err(format!("{file} is not {tool} (SHA-256 {sha})"));
        }
        (report.capture.tool, report.capture.sha256) = (Some(capture::TOOL.into()), Some(sha));
        if !capture::may_capture() {
            return Err(capture::NO_RIGHT.into());
        }
    }
    report.build.sha256 = Some(capture::sha256(&o.build)?);
    let blake3 = game_hash(&o.game)?;
    report.game.blake3 = Some(blake3.clone());
    if blake3 != title::EXE_BLAKE3 {
        return Err(format!("{} is another version (BLAKE3 {blake3})", o.game.display()));
    }

    let routes = match &what {
        What::Record { routes, .. } => Some(routes),
        What::Fly { .. } | What::Track { .. } => None,
    };
    for folder in [&o.cache, &o.data].into_iter().chain(routes) {
        std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    if let Some(settings) = &o.settings {
        let to = o.settings_target();
        std::fs::create_dir_all(to.parent().unwrap_or(&o.data))
            .and_then(|()| std::fs::copy(settings, &to))
            .map_err(|e| format!("{}: {e}", to.display()))?;
        note(&format!("settings: {} copied to {}", settings.display(), to.display()));
    }
    let args = o.arguments();
    let target = Target { exe: o.build.clone(), args, env: o.environment(), image: Image::Module };
    note(&format!("command line: {} {}", quoted(&target.exe.display().to_string()), {
        target.args.iter().map(|a| quoted(a)).collect::<Vec<_>>().join(" ")
    }));
    note(&format!("started in: {}", o.out.display()));
    for (name, value) in &target.env {
        match value {
            Some(v) => note(&format!("environment: {name}={v}")),
            None => {
                let was = if std::env::var_os(name).is_some() { "removed" } else { "not set" };
                note(&format!("environment: {name} {was}"));
            }
        }
    }
    note("environment: everything else is passed on unchanged");
    // SAFETY: the handler only sets a flag.
    if unsafe { SetConsoleCtrlHandler(Some(on_ctrl_c), 1) } == 0 {
        return Err("Ctrl+C can't be caught".into());
    }
    let lines = matches!(what, What::Record { .. }).then_some(&LINES);
    std::thread::spawn(move || obey(std::io::stdin().lock(), &STOP, lines));
    Ok(Ready { target, what, dll })
}

fn quoted(s: &str) -> String {
    if s.contains(' ') { format!("\"{s}\"") } else { s.to_string() }
}

fn game_hash(game: &Path) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    let file = std::fs::File::open(game).map_err(|e| format!("{}: {e}", game.display()))?;
    hasher.update_reader(file).map_err(|e| format!("{}: {e}", game.display()))?;
    Ok(hasher.finalize().to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_games_and_builds_forbid_a_flight() {
        let running = ["explorer.exe", "Mothercore-launcher.exe", "cl.exe", "clipboard.exe"];
        assert_eq!(busy(running.into_iter()), ["Mothercore-launcher.exe", "cl.exe"]);
    }

    #[test]
    fn only_the_word_stop_stops() {
        for (said, stops) in
            [("", false), ("\nhalt\nstopp\n", false), ("\nhalt\n stop \r\n", true), ("stop", true)]
        {
            let stop = AtomicBool::new(false);
            obey(said.as_bytes(), &stop, None);
            assert_eq!(stop.load(SeqCst), stops, "{said:?}");
        }
        let stop = AtomicBool::new(false);
        obey(&b"\xff\xfe\nstop\n"[..], &stop, None);
        assert!(stop.load(SeqCst));
        // The recorder gets the other lines, in their order.
        let (stop, lines) = (AtomicBool::new(false), Mutex::new(vec![]));
        obey(&b"record\n\n save a b \nstop\n"[..], &stop, Some(&lines));
        assert!(stop.load(SeqCst));
        assert_eq!(lines.into_inner().unwrap(), ["record", "save a b"]);
    }

    #[test]
    fn progress_is_one_line_of_json() {
        let text = "a \"b\"";
        let p = Progress { phase: "route", progress: 0.5, text, ..Progress::default() };
        let line = serde_json::to_string(&p).unwrap();
        assert_eq!(line, r#"{"phase":"route","progress":0.5,"text":"a \"b\""}"#);
        let p = Progress { phase: "saved", file: Some("C:\\a.json"), ..Progress::default() };
        let line = serde_json::to_string(&p).unwrap();
        assert_eq!(line, r#"{"phase":"saved","progress":0.0,"text":"","file":"C:\\a.json"}"#);
    }
}
