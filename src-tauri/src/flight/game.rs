//! The build that runs the game, with all its processes: when the flight DLL goes in, and whether the title still runs.
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use super::inject::{inject, title_code_running, PeIdentity};
use super::tree::{module_loaded, Member, ProcessTree};
use super::{pynum, Failure, Outcome};

/// The DLL writes virage-loaded.txt in the run folder as soon as it loads: without it after this long, nothing loaded it.
pub(super) const HOOK_TIMEOUT: Duration = Duration::from_secs(90);
/// How often the injector looks before the title runs, and once it runs and nothing started after it.
const FAST: Duration = Duration::from_millis(20);
const SLOW: Duration = Duration::from_millis(250);
/// A launcher that is still there gets this long to start the title again.
const RELAUNCH: Duration = Duration::from_secs(5);
const REFRESH: Duration = Duration::from_secs(1);
const END: Duration = Duration::from_secs(10);
/// How long a crash report may take before the game that it describes is ended.
const CRASH_REPORT: Duration = Duration::from_secs(30);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> { mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) }

/// What the injector found so far.
#[derive(Default)]
struct Found {
    /// The processes that ran the title, the latest last, and how the DLL got into each.
    titles: Vec<(Member, &'static str, Duration)>,
    error: Option<String>,
    halt: bool,
}

/// Loads the DLL into each process of the game that runs the title's code.
///
/// A build that loads it from its DLL list calls it once the title is mapped and before the title's code runs. So the
/// injector waits until a thread runs the title's code, and only then injects into a process without the DLL. An earlier
/// injection, before the build has set the title up, crashes some games deep in a flight.
struct Injector {
    found: Arc<(Mutex<Found>, Condvar)>,
    marker: PathBuf,
    thread: Option<JoinHandle<()>>,
}

impl Injector {
    fn start(tree: Arc<ProcessTree>, dll: PathBuf, title: Option<PeIdentity>, marker: PathBuf) -> std::io::Result<Self> {
        let found = Arc::new((Mutex::new(Found::default()), Condvar::new()));
        let (shared, seen) = (found.clone(), marker.clone());
        let thread = std::thread::Builder::new().name("injector".into()).spawn(move || watch(&tree, &dll, title, &seen, &shared))?;
        Ok(Self { found, marker, thread: Some(thread) })
    }

    /// No more looks at the game: a restart from here on ends the flight anyway.
    fn finish(&self) {
        lock(&self.found.0).halt = true;
        self.found.1.notify_all();
    }

    fn stop(&mut self) {
        self.finish();
        if let Some(thread) = self.thread.take() {
            // An injection may take its ten seconds.
            let deadline = Instant::now() + Duration::from_secs(15);
            while !thread.is_finished() && Instant::now() < deadline { std::thread::sleep(FAST); }
            if thread.is_finished() { let _ = thread.join(); }
        }
    }

    fn running(&self) -> bool { self.thread.as_ref().is_some_and(|thread| !thread.is_finished()) }

    fn titles(&self) -> Vec<Member> { lock(&self.found.0).titles.iter().map(|(member, ..)| member.clone()).collect() }

    /// For `launch.inject`: injected, port (the build loaded the DLL itself) or none.
    fn outcome(&self) -> &'static str {
        let found = lock(&self.found.0);
        if found.titles.iter().any(|(_, how, _)| *how == "injected") { return "injected"; }
        if !found.titles.is_empty() || self.marker.exists() { "port" } else { "none" }
    }

    fn targets(&self) -> Value {
        lock(&self.found.0).titles.iter().map(|(member, how, after)| json!({"pid": member.pid, "name": member.name, "how": how, "after_s": pynum::round3(after.as_secs_f64())})).collect()
    }
}

/// The injector's thread.
fn watch(tree: &ProcessTree, dll: &Path, title: Option<PeIdentity>, marker: &Path, shared: &(Mutex<Found>, Condvar)) {
    let started = Instant::now();
    let mut done: Vec<Member> = Vec::new();
    loop {
        tree.refresh();
        let live = tree.live();
        for member in &live {
            if lock(&shared.0).halt { return; }
            if done.contains(member) || !title.is_some_and(|title| title_code_running(member.pid, title)) { continue; }
            done.push(member.clone());
            let injected_before = lock(&shared.0).titles.iter().any(|(_, how, _)| *how == "injected");
            let by_the_build = module_loaded(member.pid, "virage.dll").unwrap_or_else(|| marker.exists() && !injected_before);
            let how = if by_the_build { "port" } else {
                if let Err(error) = inject(member.pid, dll) {
                    tree.refresh();
                    // It may have ended meanwhile, as an engine that starts itself again does.
                    if !tree.live().contains(member) { continue; }
                    lock(&shared.0).error = Some(error);
                    return;
                }
                "injected"
            };
            lock(&shared.0).titles.push((member.clone(), how, started.elapsed()));
        }
        let found = lock(&shared.0);
        let settled = found.titles.last().is_some_and(|(title, ..)| live.contains(title) && !live.iter().any(|member| !done.contains(member) && member.created >= title.created));
        if found.halt { return; }
        drop(shared.1.wait_timeout(found, if settled { SLOW } else { FAST }));
    }
}

/// The build with all its processes, and whether the title still runs in one of them.
///
/// The started process may be a launcher that ends while its child runs the title, and an engine may start itself again in
/// a new process. So the title's process decides once it is known: the one the injector found, then the one the DLL names
/// in its first event. Before that the started process decides, and after a clean exit of it any process that still runs.
pub(super) struct Game {
    process: Child,
    tree: Arc<ProcessTree>,
    injector: Option<Injector>,
    flying: bool,
    /// The process that writes the events, once the DLL named it.
    named: Option<Member>,
    /// The process that flies, from the first flight on.
    title: Option<Member>,
    /// Whether the started process ended as a launcher does; None while it runs.
    handed_over: Option<bool>,
    without_title: Option<Instant>,
    refreshed: Instant,
}

impl Game {
    pub(super) fn new(process: Child, name: &str) -> Self {
        let tree = Arc::new(ProcessTree::new(process.id(), name));
        Self { process, tree, injector: None, flying: false, named: None, title: None, handed_over: None, without_title: None, refreshed: Instant::now() }
    }

    /// Loads the DLL into the process that runs the title.
    pub(super) fn watch(&mut self, dll: PathBuf, title: Option<PeIdentity>, marker: PathBuf) -> Outcome<()> {
        let injector = Injector::start(self.tree.clone(), dll, title, marker).map_err(|err| Failure::new("tooling", format!("Cannot watch the game: {err}")))?;
        self.injector = Some(injector);
        Ok(())
    }

    /// Keeps the report up to date about the DLL; fails when it could not be loaded.
    pub(super) fn check_injector(&self, report: &mut Value) -> Outcome<()> {
        let Some(injector) = &self.injector else { return Ok(()) };
        let outcome = injector.outcome();
        // "none" is a result only once the injector is done.
        if outcome != "none" || !injector.running() { report["launch"]["inject"] = json!(outcome); }
        report["launch"]["inject_targets"] = injector.targets();
        match &lock(&injector.found.0).error { Some(error) => Err(Failure::new("hook_not_loaded", error.clone())), None => Ok(()) }
    }

    /// The exit code of the started process as Windows gives it, without a sign.
    fn code(&mut self) -> Option<u32> { self.process.try_wait().ok().flatten().map(|status| status.code().unwrap_or(0) as u32) }

    /// The processes that ran the title, the latest last.
    fn known_titles(&self) -> Vec<Member> {
        if self.flying { return self.title.iter().cloned().collect(); }
        let mut titles = self.injector.as_ref().map(Injector::titles).unwrap_or_default();
        titles.extend(self.named.clone());
        titles.sort_by_key(|member| member.created);
        titles
    }

    /// The events of a flight begin, written by process `pid` (None when it did not say).
    pub(super) fn started_session(&mut self, pid: Option<u32>) {
        self.tree.refresh();
        self.named = pid.and_then(|pid| self.tree.member(pid));
    }

    /// The first flight starts: from now on one process flies, and its end is the game's.
    pub(super) fn start_flight(&mut self) {
        if self.flying { return; }
        if let Some(injector) = &self.injector { injector.finish(); }
        let titles = self.known_titles();
        let running = titles.iter().rfind(|member| self.tree.running(member)).or(titles.last()).cloned();
        self.title = self.named.clone().or(running);
        self.flying = true;
    }

    /// Whether the title is gone for good. Called about once a second.
    pub(super) fn ended(&mut self) -> bool {
        let code = self.code();
        if self.refreshed.elapsed() >= REFRESH {
            self.refreshed = Instant::now();
            self.tree.refresh();
        }
        if let Some(title) = self.known_titles().last() {
            if self.known_titles().iter().any(|member| self.tree.running(member)) {
                self.without_title = None;
                return false;
            }
            self.tree.refresh();
            let live = self.tree.live();
            if self.flying || live.is_empty() { return true; }
            // Before the flight an engine may start itself again, or its launcher may. What else is left (an overlay)
            // will not run the title.
            let again = live.iter().any(|member| member.name.eq_ignore_ascii_case(&title.name) && member.created > title.created);
            if !again && code.is_some() { return true; }
            return self.without_title.get_or_insert_with(Instant::now).elapsed() >= if again { HOOK_TIMEOUT } else { RELAUNCH };
        }
        let Some(code) = code else { return false };
        // A launcher that is done ends cleanly and before the flight; an engine that crashed leaves an error code,
        // whatever helper it leaves behind.
        if !*self.handed_over.get_or_insert(code == 0 && !self.flying) { return true; }
        self.tree.refresh();
        self.tree.live().is_empty()
    }

    /// The exit code of the title's process, or None when it cannot be known.
    pub(super) fn exit_code(&mut self) -> Option<u32> {
        match self.known_titles().last() {
            Some(title) if title.pid != self.process.id() => self.tree.exit_code(title),
            None if self.handed_over == Some(true) => None,
            _ => self.code(),
        }
    }

    pub(super) fn pids(&self) -> Vec<u32> { self.tree.pids() }

    /// Ends the game with everything it started, and says in the report what there was.
    pub(super) fn stop(mut self, report: &mut Value) {
        let mut errors = Vec::new();
        if let Some(injector) = &mut self.injector { injector.stop(); }
        if let Err(failure) = self.check_injector(report) { if !super::failed(report) { failure.put_into(report); } }
        // A crashed game is there until its report is written.
        let deadline = Instant::now() + CRASH_REPORT;
        self.tree.refresh();
        while !self.tree.crash_reporters().is_empty() && Instant::now() < deadline {
            std::thread::sleep(SLOW);
            self.tree.refresh();
        }
        if self.code().is_none() {
            let killed = self.process.kill();
            // SAFETY: the handle belongs to `process`, which is still there.
            if unsafe { WaitForSingleObject(self.process.as_raw_handle(), END.as_millis() as u32) } != WAIT_OBJECT_0 {
                let message = format!("Cannot stop PID {}: {}", self.process.id(), killed.err().map_or("it did not end".to_string(), |err| err.to_string()));
                errors.push(message.clone());
                if !super::failed(report) { Failure::new("tooling", message).put_into(report); }
            }
        }
        let ended = self.tree.terminate_rest(END);
        if !ended.is_empty() { report["launch"]["ended_with_the_game"] = json!(ended); }
        errors.extend(self.tree.live().iter().filter(|member| member.pid != self.process.id()).map(|member| format!("Cannot stop PID {}", member.pid)));
        let left = self.tree.crash_reporters();
        if !left.is_empty() { report["launch"]["left_running"] = left.iter().map(|member| json!({"pid": member.pid, "name": member.name})).collect(); }
        for error in errors { super::cleanup_error(report, error); }
        report["launch"]["process_tree"] = self.tree.describe();
    }
}
