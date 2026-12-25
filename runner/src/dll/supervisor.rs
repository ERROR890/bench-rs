// SPDX-License-Identifier: GPL-3.0-only
//! The supervisor, our one helper thread: it writes the log, watches for a
//! sign of life from the starter, and at the end has everything given back.

use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Release, SeqCst};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::SystemInformation::GetTickCount64;

use super::flyer::{ACTIVE, ALREADY_IDLE, ASKED, GIVE_BACK, GIVEN_BACK, NOT_ASKED};
use super::ring::RECORDS;
use super::{FAULTS, FINISHED, STOP, fail, hook, shared};
use crate::log::Log;
use crate::shared::fault;

/// Set by `end_zone` to flush pending records to disk before returning.
pub static FLUSH_NOW: AtomicBool = AtomicBool::new(false);

/// How long it waits for a script run that gives the camera back.
const RELEASE_WAIT: Duration = Duration::from_secs(12);
const LEAVE_WAIT: Duration = Duration::from_secs(5);
const FLUSH_EVERY: Duration = Duration::from_millis(500);

pub struct Supervisor {
    pub file: std::fs::File,
    pub base: usize,
    pub heartbeat_ms: u64,
    /// The return is logged for this long.
    pub watch: Duration,
    pub flushed: Instant,
}

impl Supervisor {
    fn write_records(&mut self) {
        self.flushed = Instant::now();
        let mut text = String::new();
        while let Some(r) = RECORDS.pop() {
            text += &r.line();
            text.push('\n');
        }
        if self.file.write_all(text.as_bytes()).is_err() {
            fail(fault::LOG_WRITE);
        }
    }

    /// Sleeps a little, writes what is due.
    fn idle(&mut self) {
        sleep(Duration::from_millis(20));
        if FLUSH_NOW.load(Acquire) || self.flushed.elapsed() >= FLUSH_EVERY {
            self.write_records();
            let _ = self.file.flush();
            FLUSH_NOW.store(false, Release);
        }
    }

    /// Until `stop` is called or the starter is gone.
    fn watch(&mut self) {
        while !STOP.load(Acquire) {
            self.idle();
            // SAFETY: no arguments.
            let tick = unsafe { GetTickCount64() };
            let beat = shared().map_or(0, |s| s.heartbeat.load(Acquire));
            if tick.saturating_sub(beat) > self.heartbeat_ms {
                fail(fault::STARTER_GONE);
                return;
            }
        }
    }

    /// Camera back, entries back, everybody out.
    fn leave(&mut self) {
        let _ = GIVE_BACK.compare_exchange(NOT_ASKED, ASKED, AcqRel, Acquire);
        let asked = Instant::now();
        while GIVE_BACK.load(Acquire) != GIVEN_BACK {
            if asked.elapsed() > RELEASE_WAIT {
                // No script ran, for example in a pause menu. The hook stays,
                // so that the next script run still gives the camera back.
                fail(fault::NOT_GIVEN_BACK | fault::NOT_RESTORED);
                return;
            }
            self.idle();
        }
        if !ALREADY_IDLE.load(Acquire) {
            let back = Instant::now();
            while back.elapsed() < self.watch {
                self.idle();
            }
        }
        ACTIVE.store(false, SeqCst);
        // SAFETY: the image checked in `start`.
        if !unsafe { hook::restore(self.base) } {
            fail(fault::NOT_RESTORED);
        }
        let since = Instant::now();
        while hook::inside() != 0 {
            if since.elapsed() > LEAVE_WAIT {
                fail(fault::THREADS_INSIDE);
                return;
            }
            self.idle();
        }
    }

    pub fn run(mut self) {
        for part in [Supervisor::watch, Supervisor::leave, Supervisor::write_records] {
            if catch_unwind(AssertUnwindSafe(|| part(&mut self))).is_err() {
                fail(fault::PANIC);
            }
        }
        let last = Log::last_line(FAULTS.load(SeqCst)) + "\n";
        if self.file.write_all(last.as_bytes()).is_err() {
            fail(fault::LOG_WRITE);
        }
        FINISHED.store(true, SeqCst);
    }
}
