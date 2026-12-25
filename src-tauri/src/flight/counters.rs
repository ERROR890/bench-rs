//! The two Windows sources: the kernel's process list and the GPU Engine counters.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessInformation,
};
use windows_sys::Win32::Foundation::{STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};
use windows_sys::Win32::System::Performance::{
    PDH_CALC_NEGATIVE_DENOMINATOR, PDH_CALC_NEGATIVE_VALUE, PDH_CSTATUS_INVALID_DATA,
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PDH_NO_DATA, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows_sys::core::w;

use super::sample::{GpuRow, Process};

/// Not in windows-sys: values past 100 as they are.
const PDH_FMT_NOCAP100: u32 = 0x8000;

/// The start of SYSTEM_PROCESS_INFORMATION; the threads and more follow it.
#[repr(C)]
struct ProcessEntry {
    next: u32,
    threads: u32,
    working_set_private: i64,
    hard_faults: u32,
    threads_peak: u32,
    cycles: u64,
    created: i64,
    user: i64,
    kernel: i64,
    image: UNICODE_STRING,
    base_priority: i32,
    pid: usize,
}

/// CPU times of every process, protected ones included, from one call that opens none.
#[derive(Default)]
pub struct ProcessTimes {
    // u64 for its alignment.
    buffer: Vec<u64>,
}

impl ProcessTimes {
    pub fn read(&mut self) -> Result<(Instant, Vec<Process>), String> {
        loop {
            let mut needed = 0;
            let status = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    self.buffer.as_mut_ptr().cast(),
                    size_of_val(self.buffer.as_slice()) as u32,
                    &mut needed,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                // With room for processes that start in the meantime.
                self.buffer.resize(needed as usize / 8 + 8192, 0);
                continue;
            }
            if status < 0 {
                return Err(format!("the list of processes failed ({status:#010x})"));
            }
            return Ok((Instant::now(), self.processes()));
        }
    }

    fn processes(&self) -> Vec<Process> {
        let mut processes = Vec::new();
        let mut entry: *const u8 = self.buffer.as_ptr().cast();
        loop {
            // Windows filled the buffer: entries are aligned, and names point into it.
            let process = unsafe { &*entry.cast::<ProcessEntry>() };
            let image = if process.image.Buffer.is_null() {
                String::new()
            } else {
                String::from_utf16_lossy(unsafe {
                    std::slice::from_raw_parts(
                        process.image.Buffer,
                        usize::from(process.image.Length) / 2,
                    )
                })
            };
            processes.push(Process {
                pid: process.pid as u32,
                created: process.created,
                used: process.user + process.kernel,
                image,
            });
            if process.next == 0 {
                return processes;
            }
            entry = unsafe { entry.add(process.next as usize) };
        }
    }
}

/// One query for every GPU engine of every process, new ones included as they appear.
pub struct GpuCounters {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    buffer: Vec<u64>,
}

fn check(step: &str, status: u32) -> Result<(), String> {
    match status {
        0 => Ok(()),
        _ => Err(format!(
            "GPU Engine counters: {step} failed ({status:#010x})"
        )),
    }
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

impl GpuCounters {
    /// Fails on a PC without these counters, as reading their WMI class does.
    pub fn open() -> Result<Self, String> {
        let (mut query, mut counter) = (null_mut::<c_void>(), null_mut::<c_void>());
        check("PdhOpenQuery", unsafe {
            PdhOpenQueryW(null(), 0, &mut query)
        })?;
        // The English name, whatever the language of Windows.
        let path = w!(r"\GPU Engine(*)\Utilization Percentage");
        check("PdhAddEnglishCounter", unsafe {
            PdhAddEnglishCounterW(query, path, 0, &mut counter)
        })?;
        Ok(Self {
            query,
            counter,
            buffer: Vec::new(),
        })
    }

    /// The busy engines since the previous reading, in whole percent as WMI gives them.
    pub fn read(&mut self) -> Result<Vec<GpuRow>, String> {
        match unsafe { PdhCollectQueryData(self.query) } {
            // The counters are there, but no process has an engine open.
            PDH_NO_DATA => return Ok(Vec::new()),
            status => check("PdhCollectQueryData", status)?,
        }
        let (mut size, mut count) = (0, 0);
        // Twice, as documented: PDH tells the size only to a call without a buffer.
        let mut status = self.format(&mut size, &mut count);
        if status == PDH_MORE_DATA {
            self.buffer
                .resize(self.buffer.len().max(size as usize / 8 + 1), 0);
            status = self.format(&mut size, &mut count);
        }
        match status {
            // Not one engine has a value yet: the first reading, or all of them are new.
            PDH_CSTATUS_INVALID_DATA | PDH_CALC_NEGATIVE_DENOMINATOR | PDH_CALC_NEGATIVE_VALUE => {
                return Ok(Vec::new());
            }
            status => check("PdhGetFormattedCounterArray", status)?,
        }
        let items = unsafe {
            std::slice::from_raw_parts(
                self.buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                count as usize,
            )
        };
        let rows = items.iter().filter_map(|item| {
            let value = &item.FmtValue;
            // An engine opened since the previous reading has no value yet.
            if !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
                return None;
            }
            let percent = unsafe { value.Anonymous.doubleValue } as i64;
            (percent > 0).then(|| GpuRow {
                name: unsafe { wide(item.szName) },
                percent,
            })
        });
        Ok(rows.collect())
    }

    fn format(&mut self, size: &mut u32, count: &mut u32) -> u32 {
        let buffer = if *size == 0 {
            null_mut()
        } else {
            self.buffer.as_mut_ptr().cast()
        };
        unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
                size,
                count,
                buffer,
            )
        }
    }
}

/// A zero-terminated string of Windows.
unsafe fn wide(text: *const u16) -> String {
    let length = (0..)
        .take_while(|&at| unsafe { *text.add(at) } != 0)
        .count();
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) })
}
