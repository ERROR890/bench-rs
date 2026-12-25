//! What flies the camera in a freecam flight, and where a flight sends what it has to say. `freecam_run` does the
//! rest: the console settings, the environment, the memory watchdog, Abort, the log check and the saved results.
use super::*;
use crate::freecam;
use std::future::Future;
use std::pin::Pin;

/// Receives the events of a flight: the page in Meridian's window, or the command line.
pub(crate) trait EventSink: Send + Sync {
    fn send(&self, event: &str, payload: Value);
    /// Starts the next queued item after a flight from the queue.
    fn continue_queue(&self) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

impl EventSink for AppHandle {
    fn send(&self, event: &str, payload: Value) { let _ = self.emit(event, payload); }
    fn continue_queue(&self) -> Pin<Box<dyn Future<Output = ()> + Send>> { spawn_run_queue_after_flight(self.clone()) }
}

/// What a backend read from the folder of a run that ended.
pub(crate) struct Landed {
    pub report: freecam::Report,
    pub log: String,
    pub exit_note: Option<&'static str>,
}

/// A program that starts the game, flies its route once and leaves a run folder in `Plan::runs_dir`.
pub(crate) trait FlightBackend: Send + Sync {
    /// Its file name, for messages.
    fn program(&self) -> &'static str;
    /// Which copy of it flies, for the saved results.
    fn tool(&self) -> &freecam::Tool;
    /// The VIrage track it was asked to fly. A backend that flies something else names it in `describe`.
    fn track(&self) -> &'static freecam::Track { freecam::Track::default_track() }
    /// The program with its arguments. The caller adds the environment and the pipes, and starts it.
    fn command(&self, plan: &freecam::Plan) -> tokio::process::Command;
    /// What a line of its output says about the progress.
    fn progress(&self, line: &str) -> Option<freecam::Progress>;
    /// Puts what the program needs into the folders of `plan`, before `command` starts.
    fn prepare(&self, _plan: &freecam::Plan) -> Result<(), String> { Ok(()) }
    /// What an exit code other than 0 means.
    fn explain_exit(&self, exit: i32) -> Option<&'static str>;
    /// Reads the newest run in `runs_dir`. `exit_note` is the meaning of the exit code, which the run can take back.
    fn read(&self, runs_dir: &Path, exit: i32, exit_note: Option<&'static str>) -> Result<Landed, String>;
    /// The build's log of the run that flies now, for the live frame rate.
    fn live_log(&self, runs_dir: &Path) -> Option<PathBuf> {
        let run = fs::read_dir(runs_dir).ok()?.flatten().map(|entry| entry.path()).find(|path| path.is_dir())?;
        Some(run.join("victory.log"))
    }
    /// Corrects what `freecam::summary` says about the route, for a backend that does not fly a VIrage track.
    fn describe(&self, _summary: &mut Value) {}
}

/// Which program flies: the project setting `freecam_backend`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Program {
    /// Meridian's built-in flight runner (`meridian-cli.exe flight-worker`, default).
    Native,
    /// `meridian-runner`, which flies its own routes (`runner`).
    Runner,
}

impl Program {
    pub(crate) fn named(name: &str) -> Option<Self> {
        [Self::Native, Self::Runner].into_iter().find(|program| program.id() == name)
    }

    /// The program of a project. An empty, legacy (`virage`) or unknown value means the default (`native`).
    pub(crate) fn chosen(project: &Value) -> Self { project["freecam_backend"].as_str().and_then(Self::named).unwrap_or(Self::Native) }

    pub(crate) fn id(self) -> &'static str {
        match self { Self::Native => "native", Self::Runner => "runner" }
    }
}

/// Meridian's own flight program for the VIrage tracks, in a process of its own: `meridian-cli.exe` beside Meridian. The
/// app itself cannot be it, because a program without a console shows a new one with every build it starts.
#[cfg(windows)]
pub(crate) struct Native {
    tool: freecam::Tool,
    track: &'static freecam::Track,
}

#[cfg(windows)]
impl Native {
    const EXE: &'static str = "meridian-cli.exe";

    pub(crate) fn new(program: Option<&Path>, track: &'static freecam::Track) -> Result<Self, String> {
        let exe = program.and_then(Path::parent).map(|dir| dir.join(Self::EXE)).unwrap_or_default();
        if !exe.is_file() { return Err(format!("Meridian's flight program is missing: {}. Unpack Meridian's ZIP again.", display_path(&exe))); }
        Ok(Self { tool: freecam::Tool { exe, version: Some(flight::VERSION.to_string()), verified: true }, track })
    }
}

#[cfg(windows)]
impl FlightBackend for Native {
    fn program(&self) -> &'static str { Self::EXE }

    fn tool(&self) -> &freecam::Tool { &self.tool }

    fn track(&self) -> &'static freecam::Track { self.track }

    fn command(&self, plan: &freecam::Plan) -> tokio::process::Command {
        let request = flight::Request { track: self.track.name.to_string(), build: plan.build_exe.clone(), game: plan.game_exe.clone(), console: plan.console.id().to_string(),
            runs: plan.runs_dir.clone(), cache: plan.cache_dir.clone(), title_settings: plan.title_settings.clone(), prefixes: plan.prefixes.clone() };
        let mut command = tokio::process::Command::new(&self.tool.exe);
        command.arg(flight::COMMAND).args(request.arguments());
        command
    }

    fn progress(&self, line: &str) -> Option<freecam::Progress> { freecam::progress(line) }

    fn explain_exit(&self, exit: i32) -> Option<&'static str> { freecam::explain_exit(exit) }

    fn read(&self, runs_dir: &Path, exit: i32, exit_note: Option<&'static str>) -> Result<Landed, String> { read_run(runs_dir, self.track, exit, exit_note) }
}

/// Reads a run in Meridian's flight format (`schema: 2` `run.json`).
fn read_run(runs_dir: &Path, track: &freecam::Track, exit: i32, mut exit_note: Option<&'static str>) -> Result<Landed, String> {
    let run = freecam::find_run(runs_dir)?;
    let log = audit::read_log_tail(&run.join("victory.log"), freecam_run::LOG_TAIL_BYTES).unwrap_or_default();
    let mut report = freecam::read_report(&run, track)?;
    // Code 3 is "contaminated"; fail-closed, read_report never takes it back, Defender or not.
    if exit == 3 && report.complete() { exit_note = None; }
    if report.explained() { exit_note = None; }
    if exit_note.is_some() && exit == 14 && freecam::never_counted(&run) {
        exit_note = Some(freecam::NEVER_COUNTED);
        report.reason = Some(freecam::NEVER_COUNTED.to_string());
    }
    Ok(Landed { report, log, exit_note })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_flies_unless_another_program_is_chosen() {
        for project in [json!({}), json!({"freecam_backend": ""}), json!({"freecam_backend": "virage"}), json!({"freecam_backend": "other"}), json!({"freecam_backend": 1})] {
            assert_eq!(Program::chosen(&project), Program::Native, "{project}");
        }
        assert_eq!(Program::named("virage"), None);
        for program in [Program::Native, Program::Runner] { assert_eq!(Program::chosen(&json!({"freecam_backend": program.id()})), program); }
    }
}
