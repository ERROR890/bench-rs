// SPDX-License-Identifier: GPL-3.0-only
//! Notes every access violation that no earlier handler took, with its stack,
//! in the shared block. The starter reads it there when the game is gone.

use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::{Relaxed, Release, SeqCst};

use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, CONTEXT, EXCEPTION_POINTERS, RtlLookupFunctionEntry,
    RtlVirtualUnwind,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{GetCurrentThreadId, GetCurrentThreadStackLimits};

use super::shared;
use crate::shared::{CRASH_FRAMES, CrashSlot};

/// Adds the handler behind all others. It stays until the process ends.
pub fn watch() -> bool {
    // SAFETY: the DLL is never unloaded.
    !unsafe { AddVectoredExceptionHandler(0, Some(on_exception)) }.is_null()
}

/// The thread whose stack is being read; 0: none.
static READING_STACK: AtomicU32 = AtomicU32::new(0);

#[repr(C, align(16))]
struct AlignedContext(CONTEXT);

/// Called last of all vectored handlers, so what the build's own handlers
/// solve never comes here. Notes address and stack in the shared block and
/// changes nothing: the exception goes on as it would without us.
unsafe extern "system" fn on_exception(info: *mut EXCEPTION_POINTERS) -> i32 {
    const CONTINUE_SEARCH: i32 = 0;
    // SAFETY: the system hands over valid records.
    unsafe {
        let record = &*(*info).ExceptionRecord;
        if record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION {
            return CONTINUE_SEARCH;
        }
        let thread = GetCurrentThreadId();
        // Reading a broken stack failed: that is not a crash of its own.
        if READING_STACK.load(SeqCst) == thread {
            return CONTINUE_SEARCH;
        }
        let Some(s) = shared() else { return CONTINUE_SEARCH };
        let number = s.crashes.fetch_add(1, SeqCst);
        let Some(slot) = s.crash.get(number as usize) else { return CONTINUE_SEARCH };
        slot.thread.store(thread, Relaxed);
        slot.tick_ms.store(GetTickCount64(), Relaxed);
        slot.address.store(record.ExceptionAddress as u64, Relaxed);
        slot.access.store(record.ExceptionInformation[0] as u64, Relaxed);
        slot.accessed.store(record.ExceptionInformation[1] as u64, Relaxed);
        slot.frames[0].store((*(*info).ContextRecord).Rip, Relaxed);
        slot.count.store(1, Relaxed);
        // From here on it counts, even if the walk below fails.
        slot.done.store(number + 1, Release);
        if READING_STACK.compare_exchange(0, thread, SeqCst, SeqCst).is_ok() {
            let mut c = AlignedContext(*(*info).ContextRecord);
            walk(&mut c.0, slot);
            READING_STACK.store(0, SeqCst);
        }
        CONTINUE_SEARCH
    }
}

/// Unwinds with the images' own tables, never outside the thread's stack.
unsafe fn walk(c: &mut CONTEXT, slot: &CrashSlot) {
    // SAFETY: every read of ours is inside the stack's limits.
    unsafe {
        let (mut low, mut high) = (0, 0);
        GetCurrentThreadStackLimits(&mut low, &mut high);
        for n in 1..CRASH_FRAMES {
            if !c.Rsp.is_multiple_of(8) || c.Rsp < low as u64 || c.Rsp + 8 > high as u64 {
                return;
            }
            let mut image = 0;
            let entry = RtlLookupFunctionEntry(c.Rip, &mut image, std::ptr::null_mut());
            if entry.is_null() {
                // A leaf, or a call to nowhere: the return address is on top.
                c.Rip = (c.Rsp as *const u64).read();
                c.Rsp += 8;
            } else {
                let (mut data, mut frame) = (std::ptr::null_mut(), 0);
                RtlVirtualUnwind(
                    0,
                    image,
                    c.Rip,
                    entry,
                    c,
                    &mut data,
                    &mut frame,
                    std::ptr::null_mut(),
                );
            }
            if c.Rip == 0 {
                slot.whole.store(1, Release);
                return;
            }
            slot.frames[n].store(c.Rip, Relaxed);
            slot.count.store(n as u32 + 1, Release);
        }
    }
}
