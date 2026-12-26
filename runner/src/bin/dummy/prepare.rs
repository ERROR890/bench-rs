// SPDX-License-Identifier: GPL-3.0-only
//! The dummy as a build that compiles shaders before it loads the title. It
//! uses no processor time for that, and only its count tells that it goes on.

use std::time::{Duration, Instant};

use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    SW_SHOWNOACTIVATE, ShowWindow, WM_KEYDOWN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::{number, option, wrong};

pub fn run() {
    let ms = u64::from(number("prepare", 0));
    if ms == 0 {
        return;
    }
    let stuck = option("stuck").is_some();
    let none = std::ptr::null_mut;
    // SAFETY: a window of our own that never takes the focus.
    unsafe {
        let name = windows_sys::core::w!("STATIC");
        let style = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let w = CreateWindowExW(
            style,
            name,
            name,
            WS_POPUP,
            0,
            0,
            60,
            20,
            none(),
            none(),
            none(),
            std::ptr::null(),
        );
        ShowWindow(w, SW_SHOWNOACTIVATE);
        let begun = Instant::now();
        let mut count = 100;
        while begun.elapsed() < Duration::from_millis(ms) {
            let s = begun.elapsed().as_secs();
            eprintln!(
                "xel: Shader preparation: {count} of 500 records checked for pipelines by 16 \
                 workers after {s} s"
            );
            count += u32::from(!stuck);
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, none(), 0, 0, PM_REMOVE) != 0 {
                if m.message == WM_KEYDOWN {
                    wrong("a key during the shader preparation");
                }
                DispatchMessageW(&m);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        DestroyWindow(w);
    }
}
