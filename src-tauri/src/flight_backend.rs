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
    /// Puts what the program needs into the folders of `plan`, before `command` starts.
    fn prepare(&self, _plan: &freecam::Plan) -> Result<(), String> { Ok(()) }
    /// What an exit code other than 0 means.
    fn explain_exit(&self, exit: i32) -> Option<&'static str>;
    /// Reads the newest run in `runs_dir`. `exit_note` is the meaning of the exit code, which the run can take back.
    fn read(&self, runs_dir: &Path, exit: i32, exit_note: Option<&'static str>) -> Result<Landed, String>;
    /// The build's log of the run that flies now, for the live frame rate.
    fn live_log(&self, runs_dir: &Path) -> Option<PathBuf>;
    /// Says in `freecam::summary` which route flew.
    fn describe(&self, summary: &mut Value);
}
