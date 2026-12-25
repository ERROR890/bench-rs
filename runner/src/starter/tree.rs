// SPDX-License-Identifier: GPL-3.0-only
//! The started process with everything that it starts itself, as one job
//! object. Windows puts each new process of the tree into the job, so the job
//! knows them without names, parents or process IDs that were given out again.

use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

use super::game::last_error;

/// More processes than this in one tree are not looked at.
const MAX_PIDS: usize = 256;

pub struct Tree {
    job: OwnedHandle,
}

impl Tree {
    /// Takes in `child`, which was started suspended, and lets it run. From
    /// here on the whole tree ends with the runner, see [`Tree::ends_with_us`].
    pub fn of(child: &Child) -> Result<Tree, String> {
        // SAFETY: a new job without a name, and its handle is not inherited.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(last_error("making the job"));
        }
        // SAFETY: our own new handle.
        let tree = Tree { job: unsafe { OwnedHandle::from_raw_handle(job) } };
        tree.ends_with_us(true)?;
        // SAFETY: both handles are valid.
        if unsafe { AssignProcessToJobObject(tree.handle(), child.as_raw_handle()) } == 0 {
            return Err(last_error("putting the build into the job"));
        }
        resume(child.id())?;
        Ok(tree)
    }

    fn handle(&self) -> HANDLE {
        self.job.as_raw_handle()
    }

    /// Whether Windows ends the tree when our handle is closed. Windows closes
    /// it also when the runner is killed.
    pub fn ends_with_us(&self, yes: bool) -> Result<(), String> {
        // SAFETY: a structure of the size that is given.
        let ok = unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            if yes {
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            }
            SetInformationJobObject(
                self.handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 { Err(last_error("setting up the job")) } else { Ok(()) }
    }

    fn accounting(&self) -> Option<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
        // SAFETY: fills one structure of the size that is given.
        unsafe {
            let mut a: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = zeroed();
            let ok = QueryInformationJobObject(
                self.handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut a).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            );
            (ok != 0).then_some(a)
        }
    }

    /// How many processes have ever been in the tree.
    pub fn ever(&self) -> u32 {
        self.accounting().map_or(0, |a| a.TotalProcesses)
    }

    /// Kernel and user CPU time of the whole tree so far.
    pub fn cpu_seconds(&self) -> Option<f64> {
        self.accounting().map(|a| (a.TotalKernelTime + a.TotalUserTime) as f64 * 1e-7)
    }

    /// The process IDs of the tree. Before one is used, the opened process has
    /// to pass [`Tree::holds`].
    pub fn pids(&self) -> Vec<u32> {
        #[repr(C)]
        struct List {
            assigned: u32,
            listed: u32,
            pids: [usize; MAX_PIDS],
        }
        // SAFETY: the layout of JOBOBJECT_BASIC_PROCESS_ID_LIST with more room.
        unsafe {
            let mut list: List = zeroed();
            // With too little room it fails and still fills in what fits.
            QueryInformationJobObject(
                self.handle(),
                JobObjectBasicProcessIdList,
                (&raw mut list).cast(),
                size_of::<List>() as u32,
                std::ptr::null_mut(),
            );
            let listed = (list.listed as usize).min(MAX_PIDS);
            list.pids[..listed].iter().map(|p| *p as u32).collect()
        }
    }

    /// Whether the opened process belongs to the tree.
    pub fn holds(&self, process: HANDLE) -> bool {
        let mut is = 0;
        // SAFETY: valid handles; writes one number.
        unsafe { IsProcessInJob(process, self.handle(), &mut is) != 0 && is != 0 }
    }

    /// Ends every process of the tree by force.
    pub fn end(&self) {
        // SAFETY: our own job.
        unsafe { TerminateJobObject(self.handle(), 1) };
    }
}

/// Lets a process run that was started suspended.
fn resume(pid: u32) -> Result<(), String> {
    let mut resumed = false;
    // SAFETY: all handles are closed; the entry has its size set.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(last_error("the thread list can't be read"));
        }
        let mut e: THREADENTRY32 = zeroed();
        e.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(snapshot, &mut e);
        while more != 0 {
            if e.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, e.th32ThreadID);
                if !thread.is_null() {
                    resumed |= ResumeThread(thread) != u32::MAX;
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut e);
        }
        CloseHandle(snapshot);
    }
    if resumed { Ok(()) } else { Err("its first thread can't be resumed".into()) }
}
