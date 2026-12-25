//! The game's processes: the one the runner starts and every process it starts in turn, directly or not.
//!
//! Builds do not all render in the process the runner starts. A launcher may start the engine as a child, and an engine
//! may start itself again; the frames then come from a process whose parent may already have ended.
//!
//! The started process is put in a job object of the runner's own (no limits, and a process may leave it): what it starts
//! is in that job from its creation. Where Windows refuses the job, or a process left it, the tree follows parent ids:
//! a process joins when its parent is a member and it was created after that parent and, if the parent has ended, before
//! that end. So a process id that Windows gave again never brings a stranger in.
//!
//! After pull request #118 of VIrage.
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_BAD_LENGTH, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK};
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes, OpenProcess, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};

/// Load counters name a process a little longer than it lives. After that its id may belong to another program.
const COUNTER_LAG: Duration = Duration::from_secs(5);
/// Windows Error Reporting. It writes the dump of a game that crashed, so it is never ended.
const CRASH_REPORTERS: [&str; 3] = ["werfault.exe", "werfaultsecure.exe", "wermgr.exe"];

/// An open handle.
pub(super) struct Handle(HANDLE);

// SAFETY: a kernel handle belongs to the process, not to a thread.
unsafe impl Send for Handle {}

impl Handle {
    /// None for the values with which Windows says that there is none.
    pub(super) fn new(handle: HANDLE) -> Option<Self> { (!handle.is_null() && handle != INVALID_HANDLE_VALUE).then_some(Self(handle)) }
    pub(super) fn open(pid: u32, access: u32) -> Option<Self> { Self::new(unsafe { OpenProcess(access, 0, pid) }) }
    pub(super) fn raw(&self) -> HANDLE { self.0 }
}

impl Drop for Handle {
    fn drop(&mut self) { unsafe { CloseHandle(self.0) }; }
}

fn text(wide: &[u16]) -> String { String::from_utf16_lossy(&wide[..wide.iter().position(|c| *c == 0).unwrap_or(wide.len())]) }

/// (pid, parent pid, executable name) of every process now.
fn processes() -> Vec<(u32, u32, String)> {
    let Some(snapshot) = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return Vec::new() };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..unsafe { std::mem::zeroed() } };
    let mut found = Vec::new();
    let mut more = unsafe { Process32FirstW(snapshot.raw(), &mut entry) };
    while more != 0 {
        found.push((entry.th32ProcessID, entry.th32ParentProcessID, text(&entry.szExeFile)));
        more = unsafe { Process32NextW(snapshot.raw(), &mut entry) };
    }
    found
}

fn ticks(time: FILETIME) -> Option<u64> { Some((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)).filter(|ticks| *ticks != 0) }

/// (creation, exit) of an open process; None for what is unknown.
fn times(process: &Handle) -> (Option<u64>, Option<u64>) {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    if unsafe { GetProcessTimes(process.raw(), &mut created, &mut ended, &mut kernel, &mut user) } == 0 { return (None, None); }
    (ticks(created), ticks(ended))
}

fn creation_time(pid: u32) -> Option<u64> { Handle::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).and_then(|process| times(&process).0) }

fn now() -> u64 {
    let mut time = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    unsafe { GetSystemTimeAsFileTime(&mut time) };
    ticks(time).unwrap_or(0)
}

/// Whether process `pid` has a module with this name; None when Windows does not say.
pub(super) fn module_loaded(pid: u32, name: &str) -> Option<bool> {
    for _ in 0..5 {
        let Some(snapshot) = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, pid) }) else {
            // The list can be in flux while the process loads DLLs: try again.
            if unsafe { GetLastError() } != ERROR_BAD_LENGTH { return None; }
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        let mut entry = MODULEENTRY32W { dwSize: size_of::<MODULEENTRY32W>() as u32, ..unsafe { std::mem::zeroed() } };
        let mut more = unsafe { Module32FirstW(snapshot.raw(), &mut entry) };
        while more != 0 {
            if text(&entry.szModule).eq_ignore_ascii_case(name) { return Some(true); }
            more = unsafe { Module32NextW(snapshot.raw(), &mut entry) };
        }
        return Some(false);
    }
    None
}

/// A job of our own with process `pid` in it, or None.
fn job_for(pid: u32) -> Option<Handle> {
    let job = Handle::new(unsafe { CreateJobObjectW(null(), null()) })?;
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    // A launcher may ask Windows to start its engine outside the job. Without this flag that start would fail.
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    let process = Handle::open(pid, PROCESS_SET_QUOTA | PROCESS_TERMINATE)?;
    let ready = unsafe {
        SetInformationJobObject(job.raw(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) != 0 && AssignProcessToJobObject(job.raw(), process.raw()) != 0
    };
    ready.then_some(job)
}

fn job_pids(job: &Handle) -> HashSet<u32> {
    #[repr(C)]
    struct List { assigned: u32, listed: u32, ids: [usize; 4096] }
    let mut list = Box::new(List { assigned: 0, listed: 0, ids: [0; 4096] });
    let size = size_of::<List>() as u32;
    if unsafe { QueryInformationJobObject(job.raw(), JobObjectBasicProcessIdList, (&raw mut *list).cast(), size, null_mut()) } == 0 { return HashSet::new(); }
    list.ids.iter().take(list.listed as usize).map(|id| *id as u32).collect()
}

/// A process of the tree. `pid` and `created` together name it for good; Windows gives a bare id again.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Member {
    pub pid: u32,
    pub name: String,
    pub created: Option<u64>,
}

impl Member {
    fn reports_a_crash(&self) -> bool { CRASH_REPORTERS.iter().any(|name| self.name.eq_ignore_ascii_case(name)) }
}

struct Entry {
    member: Member,
    parent: Option<u32>,
    joined: Duration,
    /// When it ended, on the clock of `created`, and on ours.
    gone: Option<(u64, Instant)>,
    exit_code: Option<u32>,
    /// While it is open, Windows does not give the id away.
    handle: Option<Handle>,
}

impl Entry {
    /// `created` is for a process that cannot be opened to ask it.
    fn new(pid: u32, parent: Option<u32>, name: String, joined: Duration, created: Option<u64>) -> Self {
        let handle = Handle::open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE);
        let created = handle.as_ref().and_then(|handle| times(handle).0).or(created);
        Self { member: Member { pid, name, created }, parent, joined, gone: None, exit_code: None, handle }
    }

    fn leave(&mut self, gone: u64) {
        self.gone = Some((gone, Instant::now()));
        self.handle = None;
    }

    /// Notes the end of a process with a handle.
    fn look(&mut self) {
        let Some(handle) = self.handle.as_ref().filter(|_| self.gone.is_none()) else { return };
        if unsafe { WaitForSingleObject(handle.raw(), 0) } != WAIT_OBJECT_0 { return; }
        let mut code = 0;
        if unsafe { GetExitCodeProcess(handle.raw(), &mut code) } != 0 { self.exit_code = Some(code); }
        let ended = times(handle).1.unwrap_or_else(now);
        self.leave(ended);
    }
}

struct State {
    /// Every member there has been, in the order they joined, and the latest one under each id.
    all: Vec<Entry>,
    latest: HashMap<u32, usize>,
}

/// The started process and its descendants, for several threads.
pub(super) struct ProcessTree {
    root: u32,
    job: Option<Handle>,
    started: Instant,
    state: Mutex<State>,
}

// SAFETY: the job handle is only passed to Windows, which takes it from any thread.
unsafe impl Sync for ProcessTree {}

impl ProcessTree {
    /// Call it right after the start, before the process has had time to start another.
    pub(super) fn new(root: u32, name: &str) -> Self { Self::with_job(root, name, job_for(root)) }

    fn with_job(root: u32, name: &str, job: Option<Handle>) -> Self {
        let state = State { all: vec![Entry::new(root, None, name.to_string(), Duration::ZERO, None)], latest: HashMap::from([(root, 0)]) };
        Self { root, job, started: Instant::now(), state: Mutex::new(state) }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) }

    /// Takes in new descendants and notes ended members.
    pub(super) fn refresh(&self) {
        let mut state = self.state();
        let in_job = self.job.as_ref().map(job_pids).unwrap_or_default();
        state.refresh(&processes(), &in_job, creation_time, self.started.elapsed());
    }

    /// Whether a member still runs, without a look at all processes.
    pub(super) fn running(&self, member: &Member) -> bool {
        let mut state = self.state();
        state.find(member).is_some_and(|entry| { entry.look(); entry.gone.is_none() })
    }

    /// The exit code of an ended member, or None when Windows did not tell.
    pub(super) fn exit_code(&self, member: &Member) -> Option<u32> { self.state().find(member).and_then(|entry| entry.exit_code) }

    /// The ids that name the game in load counters: the running members, and those that ended a moment ago.
    pub(super) fn pids(&self) -> Vec<u32> {
        let state = self.state();
        let mut pids: Vec<u32> = state.latest.iter().filter(|(_, at)| state.all[**at].gone.is_none_or(|(_, left)| left.elapsed() <= COUNTER_LAG)).map(|(pid, _)| *pid).collect();
        pids.sort_unstable();
        pids
    }

    /// The latest member with this id, ended or not.
    pub(super) fn member(&self, pid: u32) -> Option<Member> {
        let state = self.state();
        state.latest.get(&pid).map(|at| state.all[*at].member.clone())
    }

    /// The running members, without Windows' crash reporters: those say nothing about the game.
    pub(super) fn live(&self) -> Vec<Member> {
        self.state().all.iter().filter(|entry| entry.gone.is_none() && !entry.member.reports_a_crash()).map(|entry| entry.member.clone()).collect()
    }

    /// Windows' crash reporters that still run for a member.
    pub(super) fn crash_reporters(&self) -> Vec<Member> {
        self.state().all.iter().filter(|entry| entry.gone.is_none() && entry.member.reports_a_crash()).map(|entry| entry.member.clone()).collect()
    }

    /// The members for run.json.
    pub(super) fn describe(&self) -> Value {
        self.state().all.iter().map(|entry| json!({"pid": entry.member.pid, "parent": entry.parent, "name": entry.member.name,
            "joined_s": super::pynum::round3(entry.joined.as_secs_f64()), "ended": entry.gone.is_some()})).collect()
    }

    /// Ends every member but the root and the crash reporters, and waits for each to be gone. Returns the ids it ended.
    pub(super) fn terminate_rest(&self, timeout: Duration) -> Vec<u32> {
        let deadline = Instant::now() + timeout;
        let mut ended = Vec::new();
        loop {
            // Again after each round: a member can start another while it is being ended.
            self.refresh();
            let rest: Vec<Member> = self.live().into_iter().filter(|member| member.pid != self.root).collect();
            if rest.is_empty() || Instant::now() >= deadline { return ended; }
            for member in rest {
                let Some(process) = Handle::open(member.pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) else { continue };
                // Only the process that joined: its id may have been given to another since.
                if member.created.is_none() || times(&process).0 != member.created { continue; }
                if unsafe { TerminateProcess(process.raw(), 1) } != 0 && !ended.contains(&member.pid) { ended.push(member.pid); }
                let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
                unsafe { WaitForSingleObject(process.raw(), left) };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl State {
    fn find(&mut self, member: &Member) -> Option<&mut Entry> {
        self.all.iter_mut().find(|entry| entry.member.pid == member.pid && entry.member.created == member.created)
    }

    fn refresh(&mut self, listed: &[(u32, u32, String)], in_job: &HashSet<u32>, created_at: impl Fn(u32) -> Option<u64>, joined: Duration) {
        let alive: HashSet<u32> = listed.iter().map(|(pid, ..)| *pid).collect();
        for at in self.latest.values() {
            let entry = &mut self.all[*at];
            entry.look();
            if entry.gone.is_some() || entry.handle.is_some() { continue; }
            let pid = entry.member.pid;
            let another = entry.member.created.is_some() && created_at(pid).is_some_and(|created| Some(created) != entry.member.created);
            if (!listed.is_empty() && !alive.contains(&pid)) || another { entry.leave(now()); }
        }
        // Several levels can appear between two looks: repeat until nothing joins.
        loop {
            let before = self.all.len();
            for (pid, parent, name) in listed {
                if pid == parent || !(self.latest.contains_key(parent) || in_job.contains(pid)) { continue; }
                let known = self.latest.get(pid).map(|at| &self.all[*at]);
                if known.is_some_and(|known| known.gone.is_none()) { continue; }
                let created = created_at(*pid);
                if known.is_some_and(|known| created.is_none() || created == known.member.created) { continue; }
                if !in_job.contains(pid) {
                    let father = &self.all[self.latest[parent]];
                    let (Some(created), Some(born)) = (created, father.member.created) else { continue };
                    if created < born || father.gone.is_some_and(|(gone, _)| created > gone) { continue; }
                }
                self.all.push(Entry::new(*pid, Some(*parent), name.clone(), joined, created));
                self.latest.insert(*pid, self.all.len() - 1);
            }
            if self.all.len() == before { return; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// cmd, which starts a ping and waits for it. No window, and no output.
    fn parent() -> Child {
        Command::new("cmd").args(["/c", "ping -n 60 127.0.0.1 & exit"]).creation_flags(0x0800_0000).stdout(Stdio::null()).stdin(Stdio::null()).spawn().unwrap()
    }

    #[test]
    fn a_child_that_outlives_its_parent_stays_in_the_tree_and_is_ended() {
        for with_job in [true, false] {
            let mut root = parent();
            let tree = if with_job { ProcessTree::new(root.id(), "cmd.exe") } else { ProcessTree::with_job(root.id(), "cmd.exe", None) };
            assert_eq!(tree.job.is_some(), with_job);
            let ping = || tree.live().into_iter().find(|member| member.name.eq_ignore_ascii_case("ping.exe"));
            wait_for("ping joins", || { tree.refresh(); ping().is_some() });
            let child = ping().unwrap();
            root.kill().unwrap();
            root.wait().unwrap();
            tree.refresh();
            assert!(tree.running(&child) && !tree.running(&tree.member(root.id()).unwrap()));
            assert_eq!(tree.exit_code(&tree.member(root.id()).unwrap()), Some(1));
            assert!(tree.pids().contains(&root.id()), "counters name an ended process for a moment");
            assert!(tree.terminate_rest(Duration::from_secs(10)).contains(&child.pid));
            assert!(!tree.running(&child) && tree.live().is_empty());
            assert_eq!(tree.describe()[0]["ended"], true);
        }
    }

    /// Members without a handle, as for a process that cannot be opened: ids far above those Windows gives.
    #[test]
    fn an_id_given_again_brings_no_stranger_in() {
        const BASE: u32 = 0x7000_0000;
        let row = |pid: u32, parent: u32| (BASE + pid, BASE + parent, format!("p{pid}.exe"));
        let member = |pid: u32, created: u64, gone: Option<u64>| Entry { member: Member { pid: BASE + pid, name: "x".into(), created: Some(created) }, parent: None, joined: Duration::ZERO,
            gone: gone.map(|gone| (gone, Instant::now())), exit_code: None, handle: None };
        let joined = |gone: Option<u64>, listed: Vec<(u32, u32, String)>, job: &[u32], created: &[(u32, u64)]| {
            let mut state = State { all: vec![member(1, 100, gone)], latest: HashMap::from([(BASE + 1, 0)]) };
            let at = |pid: u32| created.iter().find(|(known, _)| BASE + known == pid).map(|(_, at)| *at);
            state.refresh(&listed, &job.iter().map(|pid| BASE + pid).collect(), at, Duration::ZERO);
            state.all.iter().skip(1).map(|entry| entry.member.pid - BASE).collect::<Vec<_>>()
        };
        let ages = [(1, 100), (2, 150), (3, 160), (4, 50), (5, 250)];
        assert_eq!(joined(None, vec![row(3, 2), row(1, 9), row(2, 1), row(4, 1)], &[], &ages), [2, 3], "a child older than its parent is another's");
        assert_eq!(joined(Some(200), vec![row(2, 1), row(5, 1)], &[], &ages), [2], "born after its parent ended");
        assert_eq!(joined(Some(200), vec![row(5, 8)], &[5], &ages), [5], "the job knows better");
        assert_eq!(joined(None, vec![row(1, 9), row(2, 1)], &[], &[(1, 100)]), [0u32; 0], "an unknown age is no proof");
    }

    #[test]
    fn a_crash_reporter_is_left_alone() {
        let reporter = |name: &str| Member { pid: 1, name: name.into(), created: None }.reports_a_crash();
        assert!(reporter("WerFault.exe") && reporter("wermgr.exe") && reporter("WERFAULTSECURE.EXE"));
        assert!(!reporter("werfault-game.exe") && !reporter("game.exe"));
        let mut root = parent();
        let tree = ProcessTree::new(root.id(), "cmd.exe");
        let ping = || tree.live().into_iter().find(|member| member.name.eq_ignore_ascii_case("ping.exe"));
        wait_for("ping joins", || { tree.refresh(); ping().is_some() });
        let ping = ping().unwrap();
        root.kill().unwrap();
        root.wait().unwrap();
        tree.state().find(&ping).unwrap().member.name = "WerFault.exe".into();
        assert!(!tree.live().iter().any(|member| member.pid == ping.pid));
        assert!(!tree.terminate_rest(Duration::from_secs(1)).contains(&ping.pid));
        assert!(tree.running(&ping));
        tree.state().find(&ping).unwrap().member.name = "PING.EXE".into();
        tree.terminate_rest(Duration::from_secs(10));
        assert!(!tree.running(&ping));
    }

    #[test]
    fn modules_are_found_by_name() {
        assert_eq!((module_loaded(std::process::id(), "KERNEL32.dll"), module_loaded(std::process::id(), "virage.dll")), (Some(true), Some(false)));
        assert_eq!(module_loaded(4, "kernel32.dll"), None);
    }
}
