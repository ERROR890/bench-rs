// SPDX-License-Identifier: GPL-3.0-only
//! The started build and its game process, seen from outside: memory, modules, windows, and the
//! remote threads that load the DLL and call it (CreateRemoteThread with
//! LoadLibraryW, as Microsoft documents both).

use std::ffi::c_void;
use std::mem::{size_of, transmute, zeroed};
use std::ops::Deref;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, FILETIME, FreeLibrary, GetLastError,
    HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
    Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEM_COMMIT, MEM_FREE, MEM_PRIVATE, MEM_RELEASE,
    MEM_RESERVE, MEMORY_BASIC_INFORMATION, MapViewOfFile, PAGE_GUARD, PAGE_NOACCESS,
    PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx, VirtualQueryEx,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateRemoteThread, GetCurrentProcess, GetExitCodeProcess,
    GetExitCodeThread, GetProcessTimes, OpenProcess, PROCESS_CREATE_THREAD, PROCESS_DUP_HANDLE,
    PROCESS_QUERY_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_OPERATION, PROCESS_VM_READ,
    PROCESS_VM_WRITE, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, SC_CLOSE, WM_SYSCOMMAND,
};

use super::tree::Tree;
use crate::shared::Shared;

/// What the build prints goes into these files.
pub const STDOUT: &str = "game-stdout.txt";
pub const STDERR: &str = "game-stderr.txt";
pub const DLL_NAME: &str = "runner_camera.dll";

/// How the title's image is found in the started process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Image {
    /// A module whose name holds the start of the title's BLAKE3, or private
    /// memory with the title's PE header.
    Module,
    /// The dummy prints its fake image's address (tests only).
    Printed,
}

/// Everything needed to start a build.
#[derive(Clone, Debug)]
pub struct Target {
    pub exe: PathBuf,
    pub args: Vec<String>,
    /// The only changes to our own environment; `None` removes a name.
    pub env: Vec<(String, Option<String>)>,
    pub image: Image,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    pub name: String,
    pub base: u64,
    pub size: u64,
}

impl Module {
    pub fn holds(&self, address: u64) -> bool {
        (self.base..self.base + self.size).contains(&address)
    }
}

#[derive(Clone, Debug)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
}

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

pub(super) fn last_error(what: &str) -> String {
    // SAFETY: no arguments.
    format!("{what}: Windows error {}", unsafe { GetLastError() })
}

/// All running processes.
pub fn processes() -> Result<Vec<Process>, String> {
    let mut found = Vec::new();
    // SAFETY: the snapshot is closed; the entry has its size set.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(last_error("the process list can't be read"));
        }
        let mut e: PROCESSENTRY32W = zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut e);
        while more != 0 {
            let (pid, parent) = (e.th32ProcessID, e.th32ParentProcessID);
            found.push(Process { pid, parent, name: text(&e.szExeFile) });
            more = Process32NextW(snapshot, &mut e);
        }
        CloseHandle(snapshot);
    }
    if found.is_empty() { Err("the process list is empty".into()) } else { Ok(found) }
}

/// One process of the started tree. While it is open here, Windows does not
/// give its process ID to another one.
pub struct Member {
    handle: OwnedHandle,
    pub pid: u32,
    /// The path of its program, which Windows no longer tells after its end.
    path: String,
    /// Its window was asked to close.
    asked: bool,
}

/// The started build, and which process of its tree is the game: the started
/// one, or one that it has started. All that is done to "the game" goes to
/// that process ([`Deref`]).
pub struct Game {
    tree: Tree,
    /// The started process, then the others that were seen in its tree.
    members: Vec<Member>,
    /// How many processes the tree had had at the last look.
    looked: u32,
    /// Which of them is the game, once it is known.
    game: Option<usize>,
}

impl Deref for Game {
    type Target = Member;

    /// The started process, as long as the game is not known.
    fn deref(&self) -> &Member {
        &self.members[self.game.unwrap_or(0)]
    }
}

impl Game {
    /// Starts the build in the folder `out`, with its output going there too.
    pub fn start(target: &Target, out: &Path) -> Result<Game, String> {
        let file =
            |name: &str| std::fs::File::create(out.join(name)).map_err(|e| format!("{name}: {e}"));
        let mut c = std::process::Command::new(&target.exe);
        c.args(&target.args).current_dir(out);
        for (name, value) in &target.env {
            match value {
                Some(value) => c.env(name, value),
                None => c.env_remove(name),
            };
        }
        c.stdin(std::process::Stdio::null());
        c.stdout(file(STDOUT)?).stderr(file(STDERR)?);
        // Its own hidden console: a Ctrl+C for the runner is not one for it.
        // It runs only once it is in the job, so that no child is missed.
        c.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let failed = |e: String| format!("{} did not start: {e}", target.exe.display());
        let mut child = c.spawn().map_err(|e| failed(e.to_string()))?;
        let started = Tree::of(&child).and_then(|tree| {
            let handle = child.as_handle().try_clone_to_owned().map_err(|e| e.to_string())?;
            Ok((tree, Member::new(handle, child.id())))
        });
        match started {
            Ok((tree, member)) => Ok(Game { tree, members: vec![member], looked: 0, game: None }),
            Err(e) => {
                let _ = child.kill();
                Err(failed(e))
            }
        }
    }

    /// The build has started other processes, and none of them all is known as
    /// the game yet.
    pub fn is_unclear(&self) -> bool {
        self.game.is_none() && self.members.len() > 1
    }

    /// The started process is not the game, or may not be.
    pub fn is_tree(&self) -> bool {
        self.game.map_or_else(|| self.is_unclear(), |i| i > 0)
    }

    /// Opens the processes that are new in the tree, and answers with them.
    /// Windows adds a console host to a console program, and its crash reporter
    /// to one that crashes. They do not count: the build has not started them.
    pub fn look_around(&mut self) -> Vec<String> {
        let mut new = vec![];
        let ever = self.tree.ever();
        if ever == self.looked {
            return new;
        }
        self.looked = ever;
        for pid in self.tree.pids() {
            if self.members.iter().all(|m| m.pid != pid)
                && let Some(member) = Member::open(pid)
                && self.tree.holds(member.handle())
                && !member.is_from_windows()
            {
                new.push(member.text());
                self.members.push(member);
            }
        }
        new
    }

    /// The started process first.
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// The process that is the game from now on. If it is the started one, the
    /// tree no longer ends with the runner.
    pub fn is(&mut self, member: usize) -> Result<(), String> {
        self.game = Some(member);
        if member == 0 { self.let_go() } else { Ok(()) }
    }

    /// Whatever still runs stays when the runner ends.
    pub fn let_go(&self) -> Result<(), String> {
        self.tree.ends_with_us(false)
    }

    /// Whether a process of the tree runs.
    pub fn runs(&mut self) -> bool {
        self.look_around();
        self.members.iter().any(|m| m.exit_code().is_none())
    }

    /// Ends the whole tree by force.
    pub fn end_tree(&self) {
        self.tree.end();
    }

    /// The exit code, once the game has ended. As long as nobody knows which
    /// process is the game, the whole tree must have ended, and the code is
    /// that of the started process.
    pub fn ended(&mut self) -> Option<u32> {
        let code = self.exit_code()?;
        // Looked at after its end: it can start nothing more.
        if self.game.is_none() && self.runs() { None } else { Some(code) }
    }

    /// Total kernel + user CPU time of the game process in seconds, and of the
    /// whole tree as long as the game is not known.
    pub fn cpu_seconds(&self) -> Result<f64, String> {
        if self.is_unclear() {
            return self
                .tree
                .cpu_seconds()
                .ok_or_else(|| last_error("reading the tree's CPU time"));
        }
        let mut created: FILETIME = unsafe { zeroed() };
        let mut exited: FILETIME = unsafe { zeroed() };
        let mut kernel: FILETIME = unsafe { zeroed() };
        let mut user: FILETIME = unsafe { zeroed() };
        // SAFETY: valid process handle and output structs.
        let ok = unsafe {
            GetProcessTimes(self.handle(), &mut created, &mut exited, &mut kernel, &mut user)
        };
        if ok == 0 {
            return Err(last_error("reading process CPU times"));
        }
        let ticks =
            |ft: FILETIME| (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
        Ok((ticks(kernel) + ticks(user)) as f64 * 1e-7)
    }
}

impl Member {
    fn new(handle: OwnedHandle, pid: u32) -> Member {
        let mut path = [0; 1024];
        let mut size = path.len() as u32;
        // SAFETY: a valid handle; writes at most `size` characters.
        unsafe {
            QueryFullProcessImageNameW(handle.as_raw_handle(), 0, path.as_mut_ptr(), &mut size)
        };
        Member { handle, pid, path: text(&path), asked: false }
    }

    fn open(pid: u32) -> Option<Member> {
        let rights = PROCESS_QUERY_INFORMATION
            | PROCESS_SYNCHRONIZE
            | PROCESS_VM_OPERATION
            | PROCESS_VM_READ
            | PROCESS_VM_WRITE
            | PROCESS_CREATE_THREAD
            | PROCESS_DUP_HANDLE;
        // SAFETY: the handle is our own if there is one.
        unsafe {
            let handle = OpenProcess(rights, 0, pid);
            let handle = (!handle.is_null()).then(|| OwnedHandle::from_raw_handle(handle))?;
            Some(Member::new(handle, pid))
        }
    }

    fn handle(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    /// The exit code, once this process has ended.
    pub fn exit_code(&self) -> Option<u32> {
        let mut code = 0;
        // SAFETY: a valid handle; writes one number.
        let ended = unsafe {
            WaitForSingleObject(self.handle(), 0) == WAIT_OBJECT_0
                && GetExitCodeProcess(self.handle(), &mut code) != 0
        };
        ended.then_some(code)
    }

    fn is_from_windows(&self) -> bool {
        let root = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
        ["conhost.exe", "WerFault.exe"]
            .iter()
            .any(|name| self.path.eq_ignore_ascii_case(&format!(r"{root}\System32\{name}")))
    }

    /// The file name of its program.
    pub fn name(&self) -> &str {
        self.path.rsplit('\\').next().unwrap_or_default()
    }

    pub fn text(&self) -> String {
        format!("process {} ({})", self.pid, self.name())
    }

    pub fn read(&self, at: u64, buffer: &mut [u8]) -> Result<(), String> {
        let mut done = 0;
        // SAFETY: writes at most the buffer's length.
        let ok = unsafe {
            ReadProcessMemory(
                self.handle(),
                at as *const c_void,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut done,
            )
        };
        if ok == 0 || done != buffer.len() {
            return Err(last_error(&format!("reading {at:#x}")));
        }
        Ok(())
    }

    pub fn read_u32(&self, at: u64) -> Result<u32, String> {
        let mut b = [0; 4];
        self.read(at, &mut b).map(|()| u32::from_le_bytes(b))
    }

    pub fn read_u64(&self, at: u64) -> Result<u64, String> {
        let mut b = [0; 8];
        self.read(at, &mut b).map(|()| u64::from_le_bytes(b))
    }

    /// The pages around `at` that are alike, or none past the last address.
    fn region(&self, at: u64) -> Option<MEMORY_BASIC_INFORMATION> {
        // SAFETY: fills one structure.
        unsafe {
            let mut m: MEMORY_BASIC_INFORMATION = zeroed();
            let size = size_of::<MEMORY_BASIC_INFORMATION>();
            (VirtualQueryEx(self.handle(), at as *const c_void, &mut m, size) != 0).then_some(m)
        }
    }

    /// The protection of the page at `at`; 0 if it can't be told.
    pub fn protection(&self, at: u64) -> u32 {
        self.region(at).map_or(0, |m| m.Protect)
    }

    /// Whether there is any memory at `at`.
    pub fn is_taken(&self, at: u64) -> bool {
        self.region(at).is_some_and(|m| m.State != MEM_FREE)
    }

    /// Where the private memory blocks start that can be read there.
    pub fn private_blocks(&self) -> Vec<u64> {
        let (mut found, mut at) = (vec![], 0);
        while let Some(m) = self.region(at) {
            let start = m.BaseAddress as u64;
            if m.AllocationBase == m.BaseAddress
                && (m.State, m.Type) == (MEM_COMMIT, MEM_PRIVATE)
                && m.Protect & (PAGE_GUARD | PAGE_NOACCESS) == 0
            {
                found.push(start);
            }
            at = start + m.RegionSize as u64;
        }
        found
    }

    pub fn modules(&self) -> Result<Vec<Module>, String> {
        let mut found = Vec::new();
        // SAFETY: the snapshot is closed; the entry has its size set.
        unsafe {
            // The call fails while the process changes its module list.
            let snapshot = (0..50)
                .find_map(|_| {
                    let s = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, self.pid);
                    if s != INVALID_HANDLE_VALUE {
                        return Some(s);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    None
                })
                .ok_or_else(|| last_error("the module list can't be read"))?;
            let mut e: MODULEENTRY32W = zeroed();
            e.dwSize = size_of::<MODULEENTRY32W>() as u32;
            let mut more = Module32FirstW(snapshot, &mut e);
            while more != 0 {
                found.push(Module {
                    name: text(&e.szModule),
                    base: e.modBaseAddr as u64,
                    size: u64::from(e.modBaseSize),
                });
                more = Module32NextW(snapshot, &mut e);
            }
            CloseHandle(snapshot);
        }
        // An empty list proves nothing about our DLL.
        if found.is_empty() { Err("the module list is empty".into()) } else { Ok(found) }
    }
}

impl Game {
    pub fn dll(&self) -> Result<Option<Module>, String> {
        let modules = self.modules()?;
        Ok(modules.into_iter().find(|m| m.name.eq_ignore_ascii_case(DLL_NAME)))
    }

    /// Runs `code` on a new thread of the game and waits for its answer.
    /// `bytes` are copied into the game, and their address is the argument.
    fn call(&self, what: &str, code: u64, bytes: &[u8], wait: Duration) -> Result<u32, String> {
        // SAFETY: the memory and the thread are the game's own; the memory is
        // freed only after the thread has ended.
        unsafe {
            let mut place = std::ptr::null_mut();
            if !bytes.is_empty() {
                let kind = MEM_COMMIT | MEM_RESERVE;
                place = VirtualAllocEx(
                    self.handle(),
                    std::ptr::null(),
                    bytes.len(),
                    kind,
                    PAGE_READWRITE,
                );
                if place.is_null() {
                    return Err(last_error(&format!("{what}: no memory in the game")));
                }
                let from = bytes.as_ptr().cast();
                let done = WriteProcessMemory(
                    self.handle(),
                    place,
                    from,
                    bytes.len(),
                    std::ptr::null_mut(),
                );
                if done == 0 {
                    return Err(last_error(&format!("{what}: writing into the game")));
                }
            }
            let code: unsafe extern "system" fn(*mut c_void) -> u32 = transmute(code as usize);
            let thread = CreateRemoteThread(
                self.handle(),
                std::ptr::null(),
                0,
                Some(code),
                place,
                0,
                std::ptr::null_mut(),
            );
            if thread.is_null() {
                return Err(last_error(&format!("{what}: CreateRemoteThread")));
            }
            let waited = WaitForSingleObject(thread, wait.as_millis() as u32);
            let mut answer = 0;
            let answered = GetExitCodeThread(thread, &mut answer);
            CloseHandle(thread);
            if waited != WAIT_OBJECT_0 || answered == 0 {
                return Err(format!("{what}: no answer within {} s", wait.as_secs()));
            }
            if !bytes.is_empty() {
                VirtualFreeEx(self.handle(), place, 0, MEM_RELEASE);
            }
            Ok(answer)
        }
    }

    /// Loads the DLL and finds it in the module list.
    pub fn load(&self, dll: &Path) -> Result<Module, String> {
        let path: Vec<u8> = wide(dll.as_os_str()).iter().flat_map(|c| c.to_le_bytes()).collect();
        let what = "loading the DLL";
        let answer = self.call(what, kernel32(c"LoadLibraryW")?, &path, Duration::from_secs(30))?;
        match self.dll()? {
            Some(m) if answer == m.base as u32 => Ok(m),
            found => Err(format!(
                "LoadLibraryW answered {answer:#x} and the module list shows {found:?}. If \
                 security software has reported something, tell the user and add no exception"
            )),
        }
    }

    /// Calls the DLL's export at `offset`.
    pub fn call_dll(
        &self,
        what: &str,
        dll: &Module,
        offset: u64,
        params: &[u8],
        wait: Duration,
    ) -> Result<u32, String> {
        self.call(what, dll.base + offset, params, wait)
    }

    /// A handle to `section` that is valid in the game.
    pub fn give(&self, section: &Section) -> Result<u64, String> {
        let mut theirs = std::ptr::null_mut();
        // SAFETY: both processes are alive; the game gets the handle.
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                section.handle,
                self.handle(),
                &mut theirs,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 { Err(last_error("sharing memory with the game")) } else { Ok(theirs as u64) }
    }

    /// The game's main window: its largest visible one. There is none as long
    /// as it is unclear which process is the game.
    pub fn window(&self) -> Option<HWND> {
        if self.is_unclear() { None } else { largest_window(self.pid) }
    }

    /// Asks the game's main window to close, as its close button does, once.
    /// As long as it is unclear which process is the game, all are asked.
    pub fn ask_to_close(&mut self) -> Result<(), String> {
        let game = self.game.unwrap_or(0);
        if self.game.is_none() {
            self.look_around();
        }
        let unclear = self.is_unclear();
        for (_, m) in self.members.iter_mut().enumerate().filter(|(i, _)| unclear || *i == game) {
            if !m.asked
                && let Some(window) = largest_window(m.pid)
            {
                // SAFETY: a message without pointers.
                if unsafe { PostMessageW(window, WM_SYSCOMMAND, SC_CLOSE as usize, 0) } == 0 {
                    return Err(last_error("asking the window to close"));
                }
                m.asked = true;
            }
        }
        let asked = self.members.iter().any(|m| m.asked);
        if asked { Ok(()) } else { Err("the game has no visible window".into()) }
    }
}

/// The address of a kernel32 function. It is the same in every process of
/// the same kind until Windows restarts.
fn kernel32(name: &std::ffi::CStr) -> Result<u64, String> {
    // SAFETY: kernel32 is always loaded.
    let f = unsafe {
        GetProcAddress(
            GetModuleHandleW(windows_sys::core::w!("kernel32.dll")),
            name.as_ptr().cast(),
        )
    };
    f.map(|f| f as usize as u64).ok_or_else(|| last_error("finding a kernel32 function"))
}

/// Where the DLL's exports are, from its start: `start` and `stop`.
/// The DLL is loaded here for a moment; its `DllMain` does nothing.
pub fn exports(dll: &Path) -> Result<[u64; 2], String> {
    let [start, stop, _, _] = exports_all(dll)?;
    Ok([start, stop])
}

/// All four DLL exports: `start`, `stop`, `begin_zone`, `end_zone`.
pub fn exports_all(dll: &Path) -> Result<[u64; 4], String> {
    // SAFETY: our own DLL.
    unsafe {
        let module = LoadLibraryW(wide(dll.as_os_str()).as_ptr());
        if module.is_null() {
            return Err(last_error(&format!("{} can't be loaded", dll.display())));
        }
        let mut offsets = [0; 4];
        for (o, name) in offsets.iter_mut().zip([c"start", c"stop", c"begin_zone", c"end_zone"]) {
            let f = GetProcAddress(module, name.as_ptr().cast())
                .ok_or_else(|| last_error("the DLL has no such function"))?;
            *o = (f as usize - module as usize) as u64;
        }
        FreeLibrary(module);
        Ok(offsets)
    }
}

fn largest_window(pid: u32) -> Option<HWND> {
    struct Search {
        pid: u32,
        best: Option<(i64, HWND)>,
    }
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> i32 {
        // SAFETY: the pointer handed to EnumWindows below.
        unsafe {
            let s = &mut *(search as *mut Search);
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            let own = pid == s.pid && IsWindowVisible(window) != 0;
            if own && GetWindow(window, GW_OWNER).is_null() {
                let mut r: RECT = zeroed();
                GetWindowRect(window, &mut r);
                let size = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
                if s.best.is_none_or(|(b, _)| size > b) {
                    s.best = Some((size, window));
                }
            }
        }
        1
    }
    let mut search = Search { pid, best: None };
    // SAFETY: the callback runs before this returns.
    unsafe { EnumWindows(Some(each), &raw mut search as LPARAM) };
    search.best.map(|b| b.1)
}

/// The memory shared with the DLL. The starter keeps it, so it can be read
/// after the game is gone. Never unmapped: the starter lives for one run.
pub struct Section {
    handle: HANDLE,
    shared: &'static Shared,
    beat: Arc<AtomicBool>,
}

impl Section {
    pub fn new() -> Result<Section, String> {
        // SAFETY: a new block of zeroes, which is a valid `Shared`.
        let (handle, shared) = unsafe {
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                size_of::<Shared>() as u32,
                std::ptr::null(),
            );
            if handle.is_null() {
                return Err(last_error("making shared memory"));
            }
            let map = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            let shared = map.Value.cast::<Shared>().as_ref();
            (handle, shared.ok_or_else(|| last_error("mapping shared memory"))?)
        };
        Ok(Section { handle, shared, beat: Arc::new(AtomicBool::new(true)) })
    }

    pub fn shared(&self) -> &'static Shared {
        self.shared
    }

    /// Shows the DLL that the starter is alive, until the section is dropped.
    pub fn keep_alive(&self) {
        let (shared, beat) = (self.shared, self.beat.clone());
        // SAFETY: no arguments.
        let tick = || shared.heartbeat.store(unsafe { GetTickCount64() }, SeqCst);
        tick();
        std::thread::spawn(move || {
            while beat.load(SeqCst) {
                tick();
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }

    /// Also for the test of a runner that was killed.
    pub fn stop_beating(&self) {
        self.beat.store(false, SeqCst);
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        self.stop_beating();
        // SAFETY: our own handle; the view stays mapped.
        unsafe { CloseHandle(self.handle) };
    }
}
