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
    /// The program with its arguments. The caller adds the environment and the pipes, and starts it.
    fn command(&self, plan: &freecam::Plan) -> tokio::process::Command;
    /// What a line of its output says about the progress.
    fn progress(&self, line: &str) -> Option<freecam::Progress>;
    /// What an exit code other than 0 means.
    fn explain_exit(&self, exit: i32) -> Option<&'static str>;
    /// Reads the newest run in `runs_dir`. `exit_note` is the meaning of the exit code, which the run can take back.
    fn read(&self, runs_dir: &Path, exit: i32, exit_note: Option<&'static str>) -> Result<Landed, String>;
    /// The build's log of the run that flies now, for the live frame rate.
    fn live_log(&self, runs_dir: &Path) -> Option<PathBuf> {
        let run = fs::read_dir(runs_dir).ok()?.flatten().map(|entry| entry.path()).find(|path| path.is_dir())?;
        Some(run.join("victory.log"))
    }
    /// Corrects what `freecam::summary` says about the route, for a backend that does not fly the reference track.
    fn describe(&self, _summary: &mut Value) {}
}

/// The user's own `virage.exe`, or the one that comes with Meridian.
pub(crate) struct Virage(pub freecam::Tool);

impl FlightBackend for Virage {
    fn program(&self) -> &'static str { "virage.exe" }

    fn tool(&self) -> &freecam::Tool { &self.0 }

    fn command(&self, plan: &freecam::Plan) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.0.exe);
        command.args(freecam::arguments(plan));
        command
    }

    fn progress(&self, line: &str) -> Option<freecam::Progress> { freecam::progress(line) }

    fn explain_exit(&self, exit: i32) -> Option<&'static str> { freecam::explain_exit(exit) }

    fn read(&self, runs_dir: &Path, exit: i32, mut exit_note: Option<&'static str>) -> Result<Landed, String> {
        let run = freecam::find_run(runs_dir)?;
        let log = audit::read_log_tail(&run.join("victory.log"), freecam_run::LOG_TAIL_BYTES).unwrap_or_default();
        let mut report = freecam::read_report(&run)?;
        // Code 3 is VIrage's "contaminated"; fail-closed, read_report never takes it back, Defender or not.
        if exit == 3 && report.complete() { exit_note = None; }
        if report.explained() { exit_note = None; }
        if exit_note.is_some() && exit == 14 && freecam::never_counted(&run) {
            exit_note = Some(freecam::NEVER_COUNTED);
            report.reason = Some(freecam::NEVER_COUNTED.to_string());
        }
        Ok(Landed { report, log, exit_note })
    }
}
