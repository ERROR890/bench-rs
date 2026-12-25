// SPDX-License-Identifier: GPL-3.0-only
//! The hook in the title's four table entries. It runs the title's script
//! routine, and when the outermost script run of a thread is over, our work.

use std::ffi::c_void;
use std::mem::{size_of, transmute};
use std::sync::atomic::Ordering::{Relaxed, SeqCst};
use std::sync::atomic::{AtomicU32, AtomicUsize};

use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
use windows_sys::Win32::System::Memory::{
    MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, VirtualProtect,
    VirtualQuery,
};
use windows_sys::Win32::System::Threading::{
    TLS_OUT_OF_INDEXES, TlsAlloc, TlsGetValue, TlsSetValue,
};

use super::flyer::our_work;
use crate::title;

/// The title's script routine; set before an entry is exchanged.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// A thread's depth of script runs. A slot of our own, so that nothing on the
/// title's threads leans on `thread_local!` in a DLL that was loaded late.
static DEPTH_SLOT: AtomicU32 = AtomicU32::new(TLS_OUT_OF_INDEXES);
/// Threads between the hook's entry and its end.
static INSIDE: AtomicUsize = AtomicUsize::new(0);

/// The title's routine reads six arguments.
type RunScript =
    unsafe extern "system-unwind" fn(usize, usize, usize, usize, usize, usize) -> usize;

/// Counts a thread in and out of our code, also when the title's routine is
/// left by unwinding.
struct Inside;

impl Inside {
    fn enter() -> Inside {
        INSIDE.fetch_add(1, SeqCst);
        Inside
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        INSIDE.fetch_sub(1, SeqCst);
    }
}

/// Counts the script runs under way on this thread.
struct Run;

impl Run {
    fn enter() -> Run {
        add_depth(1);
        Run
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        add_depth(-1);
    }
}

/// The new depth. The thread's last error stays as the title left it.
fn add_depth(by: isize) -> isize {
    // SAFETY: the slot was made in `start`.
    unsafe {
        let error = GetLastError();
        let slot = DEPTH_SLOT.load(Relaxed);
        let depth = TlsGetValue(slot) as isize + by;
        TlsSetValue(slot, depth as *const c_void);
        SetLastError(error);
        depth
    }
}

/// Stands in the title's four table entries.
unsafe extern "system-unwind" fn hook(
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
) -> usize {
    let _inside = Inside::enter();
    let answer = {
        let _run = Run::enter();
        // SAFETY: the address that the entries held, with the title's own
        // arguments.
        unsafe {
            let original: RunScript = transmute(ORIGINAL.load(Relaxed));
            original(a, b, c, d, e, f)
        }
    };
    if add_depth(0) == 0 {
        // SAFETY: only this thread's last error.
        let error = unsafe { GetLastError() };
        {
            // Nothing that the title calls from inside starts our work again.
            let _run = Run::enter();
            our_work();
        }
        // SAFETY: as above.
        unsafe { SetLastError(error) };
    }
    answer
}

/// Changes one table entry from `from` to `to` in one aligned write.
///
/// # Safety
/// `at` is a table entry of the checked image.
unsafe fn exchange(at: usize, from: usize, to: usize) -> bool {
    // SAFETY: aligned and mapped; the protection is put back.
    unsafe {
        let entry = at as *mut usize;
        let mut page: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        VirtualQuery(entry.cast(), &mut page, size_of::<MEMORY_BASIC_INFORMATION>());
        // Data pages only: a page with code would not run for a moment.
        if !matches!(page.Protect, PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY)
            || entry.read_volatile() != from
        {
            return false;
        }
        let mut old = 0;
        if VirtualProtect(entry.cast(), 8, PAGE_READWRITE, &mut old) == 0 {
            return false;
        }
        let done = AtomicUsize::from_ptr(entry).compare_exchange(from, to, SeqCst, SeqCst).is_ok();
        VirtualProtect(entry.cast(), 8, old, &mut old);
        done
    }
}

/// Puts the title's routine back into every entry that holds our hook.
///
/// # Safety
/// `base` is the checked image.
pub unsafe fn restore(base: usize) -> bool {
    let (ours, original) = (hook as RunScript as usize, ORIGINAL.load(SeqCst));
    let mut all = true;
    for rva in title::ENTRIES {
        // SAFETY: a table entry of the checked image.
        unsafe {
            let at = base + rva;
            all &= exchange(at, ours, original) || (at as *const usize).read_volatile() == original;
        }
    }
    all
}

/// Puts the hook into all four entries; `false` if one of them did not hold
/// the title's routine or can't be written.
///
/// # Safety
/// `base` is the checked image.
pub unsafe fn install(base: usize) -> bool {
    let original = base + title::RUN_SCRIPT;
    ORIGINAL.store(original, SeqCst);
    // SAFETY: the slot is never freed, because the DLL stays loaded.
    unsafe {
        let slot = TlsAlloc();
        DEPTH_SLOT.store(slot, SeqCst);
        let ours = hook as RunScript as usize;
        slot != TLS_OUT_OF_INDEXES
            && title::ENTRIES.iter().all(|rva| exchange(base + rva, original, ours))
    }
}

/// Threads that are in our code now.
pub fn inside() -> usize {
    INSIDE.load(SeqCst)
}
