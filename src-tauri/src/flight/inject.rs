//! Loads the flight DLL into the running game, so a build needs no DLL list of its own.
//!
//! The usual Windows way: write the DLL's path into the process, then start a thread there at LoadLibraryW. kernel32 sits
//! at the same address in every process of a boot, so the address found here is valid there.
use std::collections::HashSet;
use std::ffi::{c_void, OsStr};
use std::io;
use std::mem::{size_of, transmute, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::core::{s, w};
use windows_sys::Wdk::System::Threading::{NtQueryInformationThread, ThreadQuerySetWin32StartAddress};
use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::Debug::{GetThreadContext, ReadProcessMemory, WriteProcessMemory, CONTEXT, CONTEXT_CONTROL_AMD64};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{VirtualAllocEx, VirtualFreeEx, VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::{CreateRemoteThread, GetExitCodeThread, OpenThread, ResumeThread, SuspendThread, WaitForSingleObject, PROCESS_CREATE_THREAD,
    PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME};

use super::tree::Handle;

const TIMEOUT_MS: u32 = 10_000;

/// Loads `dll` (a full path) into process `pid`.
pub(super) fn inject(pid: u32, dll: &Path) -> Result<(), String> {
    let fail = |what: &str| format!("Cannot load {} into PID {pid}: {what} ({})", dll.display(), io::Error::last_os_error());
    let access = PROCESS_CREATE_THREAD | PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_QUERY_INFORMATION;
    let process = Handle::open(pid, access).ok_or_else(|| fail("OpenProcess"))?;
    let path: Vec<u16> = OsStr::new(dll).encode_wide().chain([0]).collect();
    let size = std::mem::size_of_val(path.as_slice());
    // SAFETY: plain calls on an open process; LoadLibraryW takes one pointer and returns, as a thread start does.
    unsafe {
        let load = GetProcAddress(GetModuleHandleW(w!("kernel32.dll")), s!("LoadLibraryW")).ok_or_else(|| fail("LoadLibraryW not found"))?;
        let remote = VirtualAllocEx(process.raw(), null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() { return Err(fail("VirtualAllocEx")); }
        let free = || { VirtualFreeEx(process.raw(), remote, 0, MEM_RELEASE); };
        if WriteProcessMemory(process.raw(), remote, path.as_ptr().cast(), size, null_mut()) == 0 {
            let error = fail("WriteProcessMemory");
            free();
            return Err(error);
        }
        let start = transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(*mut c_void) -> u32>(load);
        let Some(thread) = Handle::new(CreateRemoteThread(process.raw(), null(), 0, Some(start), remote, 0, null_mut())) else {
            let error = fail("CreateRemoteThread");
            free();
            return Err(error);
        };
        // A thread that did not return may still read the path: it stays.
        if WaitForSingleObject(thread.raw(), TIMEOUT_MS) != WAIT_OBJECT_0 { return Err(fail("LoadLibraryW did not return")); }
        let mut module = 0;
        GetExitCodeThread(thread.raw(), &mut module);
        free();
        // The low 32 bits of the module handle: 0 means that LoadLibraryW failed.
        if module == 0 { return Err(format!("Cannot load {} into PID {pid}: LoadLibraryW returned no module", dll.display())); }
    }
    Ok(())
}

/// What names an executable image, in its file as in memory: TimeDateStamp and SizeOfImage of its PE header.
pub(super) type PeIdentity = (u32, u32);

pub(super) fn pe_identity(data: &[u8]) -> Option<PeIdentity> {
    let word = |at: usize| Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?));
    let pe = word(0x3C)? as usize;
    if data.get(pe..pe.checked_add(4)?)? != b"PE\0\0" { return None; }
    Some((word(pe + 8)?, word(pe + 0x18 + 0x38)?))
}

/// CONTEXT must sit on 16 bytes.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// Where a thread executes right now: suspended only for the look.
fn instruction_pointer(thread: u32) -> Option<u64> {
    // SAFETY: the thread is resumed on every way out, and `context` is aligned and as large as Windows expects.
    unsafe {
        let thread = Handle::new(OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, 0, thread))?;
        let mut context = Box::new(Aligned(zeroed()));
        context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
        if SuspendThread(thread.raw()) == u32::MAX { return None; }
        let read = GetThreadContext(thread.raw(), &mut context.0);
        ResumeThread(thread.raw());
        (read != 0 && context.0.Rip != 0).then_some(context.0.Rip)
    }
}

fn start_address(thread: u32) -> Option<u64> {
    let thread = Handle::new(unsafe { OpenThread(THREAD_QUERY_INFORMATION, 0, thread) })?;
    let mut start = 0u64;
    let status = unsafe { NtQueryInformationThread(thread.raw(), ThreadQuerySetWin32StartAddress, (&raw mut start).cast(), size_of::<u64>() as u32, null_mut()) };
    (status >= 0 && start != 0).then_some(start)
}

fn threads_of(pid: u32) -> Vec<u32> {
    let Some(snapshot) = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }) else { return Vec::new() };
    let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..unsafe { zeroed() } };
    let mut found = Vec::new();
    let mut more = unsafe { Thread32First(snapshot.raw(), &mut entry) };
    while more != 0 {
        if entry.th32OwnerProcessID == pid { found.push(entry.th32ThreadID); }
        more = unsafe { Thread32Next(snapshot.raw(), &mut entry) };
    }
    found
}

/// The start of the allocation around `address`, and the identity of the image there.
fn image_at(process: HANDLE, address: u64, seen: &mut HashSet<usize>) -> Option<PeIdentity> {
    // SAFETY: Windows checks the addresses of the other process; the buffers are ours.
    unsafe {
        let mut region: MEMORY_BASIC_INFORMATION = zeroed();
        if VirtualQueryEx(process, address as *const c_void, &mut region, size_of::<MEMORY_BASIC_INFORMATION>()) == 0 { return None; }
        if region.AllocationBase.is_null() || !seen.insert(region.AllocationBase as usize) { return None; }
        let (mut page, mut got) = ([0u8; 0x1000], 0);
        if ReadProcessMemory(process, region.AllocationBase, page.as_mut_ptr().cast(), page.len(), &mut got) == 0 { return None; }
        pe_identity(&page[..got])
    }
}

/// True once a thread of `pid` runs inside the title's image.
///
/// A build that loads the DLL from its own list and tells it that the title is mapped does so before the title's code
/// runs, so this is when it is known that the build will not. A thread counts when it started in the image or, for builds
/// that run the title on threads of their own, when it executes there now.
pub(super) fn title_code_running(pid: u32, title: PeIdentity) -> bool {
    let Some(process) = Handle::open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ) else { return false };
    let threads = threads_of(pid);
    let find = |address: fn(u32) -> Option<u64>| {
        let mut seen = HashSet::new();
        threads.iter().filter_map(|thread| address(*thread)).any(|address| image_at(process.raw(), address, &mut seen) == Some(title))
    };
    find(start_address) || find(instruction_pointer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flight::tree::module_loaded;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    #[test]
    fn a_header_names_its_image() {
        let mut data = vec![0u8; 0x200];
        data[0x3C] = 0x80;
        assert_eq!(pe_identity(&data), None);
        data[0x80..0x84].copy_from_slice(b"PE\0\0");
        data[0x88..0x8C].copy_from_slice(&7u32.to_le_bytes());
        data[0xD0..0xD4].copy_from_slice(&9u32.to_le_bytes());
        assert_eq!(pe_identity(&data), Some((7, 9)));
        assert_eq!((pe_identity(&data[..0xD2]), pe_identity(b"MZ")), (None, None));
        data[0x3C..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(pe_identity(&data), None);
    }

    /// A DLL of Windows goes into a ping, whose own code runs by then.
    #[test]
    fn a_dll_gets_into_a_running_process() {
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let ping = system.join("PING.EXE");
        let title = pe_identity(&std::fs::read(&ping).unwrap()).unwrap();
        let mut child = Command::new(&ping).args(["-n", "60", "127.0.0.1"]).creation_flags(0x0800_0000).stdout(Stdio::null()).stdin(Stdio::null()).spawn().unwrap();
        let started = std::time::Instant::now();
        while !title_code_running(child.id(), title) { assert!(started.elapsed().as_secs() < 20); }
        assert!(!title_code_running(child.id(), (1, 1)));
        assert_eq!(module_loaded(child.id(), "winmm.dll"), Some(false));
        let loaded = inject(child.id(), &system.join("winmm.dll"));
        let (there, missing) = (module_loaded(child.id(), "winmm.dll"), inject(child.id(), Path::new(r"C:\no\such.dll")));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((loaded, there), (Ok(()), Some(true)));
        assert!(missing.unwrap_err().ends_with("LoadLibraryW returned no module"));
        assert!(inject(child.id(), &ping).is_err());
    }
}
