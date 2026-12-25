//! Reading and writing the title's code safely.

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY, VirtualProtect, VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Whether `size` bytes at `at` are committed and readable now.
pub fn readable(at: usize, size: usize) -> bool {
    let mut cursor = at;
    while cursor < at + size {
        let mut region: MEMORY_BASIC_INFORMATION = unsafe { core::mem::zeroed() };
        // SAFETY: VirtualQuery only describes the address space.
        let got = unsafe {
            VirtualQuery(
                cursor as *const _,
                &mut region,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if got == 0
            || region.State != MEM_COMMIT
            || region.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0
        {
            return false;
        }
        let read = PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY;
        if region.Protect & read == 0 {
            return false;
        }
        cursor = region.BaseAddress as usize + region.RegionSize;
    }
    true
}

/// Whether the bytes at `at` are `expected`; false if they can't be read.
pub fn matches(at: usize, expected: &[u8]) -> bool {
    // SAFETY: read only once `readable` said the range is committed and readable.
    readable(at, expected.len())
        && unsafe { core::slice::from_raw_parts(at as *const u8, expected.len()) } == expected
}

/// Writes `bytes` over code at `at`.
pub fn write(at: usize, bytes: &[u8]) -> bool {
    let mut old = 0;
    // SAFETY: `at` lies in the title's image, whose bytes were checked just before.
    unsafe {
        if VirtualProtect(
            at as *const _,
            bytes.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old,
        ) == 0
        {
            return false;
        }
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
        VirtualProtect(at as *const _, bytes.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, bytes.len());
    }
    true
}
