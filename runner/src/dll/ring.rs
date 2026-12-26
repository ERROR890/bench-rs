// SPDX-License-Identifier: GPL-3.0-only
//! Records go from the title's threads to the supervisor through this ring, so
//! that a title thread never waits for a file.

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use super::fail;
use crate::log::Record;
use crate::shared::fault;

/// At 1000 frames per second this holds 16 s.
const RING: usize = 16384;

pub struct Ring {
    slots: [UnsafeCell<MaybeUninit<Record>>; RING],
    written: AtomicUsize,
    read: AtomicUsize,
}
// SAFETY: one writer (the holder of TURN) and one reader (the supervisor);
// the two counters hand the slots over.
unsafe impl Sync for Ring {}

pub static RECORDS: Ring = Ring {
    slots: [const { UnsafeCell::new(MaybeUninit::uninit()) }; RING],
    written: AtomicUsize::new(0),
    read: AtomicUsize::new(0),
};

impl Ring {
    pub fn push(&self, r: Record) {
        let at = self.written.load(Relaxed);
        if at - self.read.load(Acquire) >= RING {
            fail(fault::RECORDS_LOST);
            return;
        }
        // SAFETY: free by the check above, and we are the only writer.
        unsafe { (*self.slots[at % RING].get()).write(r) };
        self.written.store(at + 1, Release);
    }

    pub fn pop(&self) -> Option<Record> {
        let at = self.read.load(Relaxed);
        if at == self.written.load(Acquire) {
            return None;
        }
        // SAFETY: written before `written` went past it.
        let r = unsafe { (*self.slots[at % RING].get()).assume_init() };
        self.read.store(at + 1, Release);
        Some(r)
    }
}
