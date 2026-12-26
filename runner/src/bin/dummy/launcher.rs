// SPDX-License-Identifier: GPL-3.0-only
//! The dummy as a build that does not load the title itself: it starts the
//! dummy again as its child, which is the game.

use std::process::Command;
use std::time::Duration;

use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
use windows_sys::Win32::System::Threading::CreateMutexW;

use crate::{number, option};

/// With `mark=` and a name, a mutex of this name is there as long as one of
/// the processes runs that were started with it.
pub fn mark() {
    if let Some(mark) = option("mark") {
        let name: Vec<u16> = format!("Local\\{mark}\0").encode_utf16().collect();
        // SAFETY: a name that ends with 0. The handle stays open to the end.
        unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    }
}

/// With `load=` and a file, the game has this module.
pub fn load() {
    if let Some(file) = option("load") {
        let name: Vec<u16> = format!("{file}\0").encode_utf16().collect();
        // SAFETY: a name that ends with 0.
        let module = unsafe { LoadLibraryW(name.as_ptr()) };
        assert!(!module.is_null(), "{file} can't be loaded");
    }
}

/// The kinds: `game` starts the game, waits for it and passes its exit code
/// on. `none` starts nothing. `leave` ends at once after the start. `helper`
/// and `again` first start another process that does not end by itself: a
/// program of another name, or the game's. `twins` starts the game twice.
#[expect(clippy::zombie_processes, reason = "leaving processes behind is what the tests ask for")]
pub fn run(kind: &str) -> i32 {
    if kind == "idle" {
        std::thread::sleep(Duration::from_secs(120));
        return 9;
    }
    if kind == "none" {
        return number("exit", 0) as i32;
    }
    let own = std::env::current_exe().unwrap();
    let args = || std::env::args().skip(1).filter(|a| !a.starts_with("launch="));
    if matches!(kind, "helper" | "again") {
        let mut exe = own.clone();
        if kind == "helper" {
            // The working folder is the test's own.
            exe = std::env::current_dir().unwrap().join("helper.exe");
            std::fs::copy(&own, &exe).unwrap();
        }
        Command::new(exe).args(args()).arg("launch=idle").spawn().unwrap();
    }
    if kind == "twins" {
        Command::new(&own).args(args()).spawn().unwrap();
    }
    let mut game = Command::new(own).args(args()).spawn().unwrap();
    if kind == "leave" {
        return 0;
    }
    game.wait().unwrap().code().unwrap()
}
