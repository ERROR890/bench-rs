// SPDX-License-Identifier: GPL-3.0-only
//! What is known about a crash, and whether our DLL is part of it.
//!
//! Two sources: the block that our DLL fills in from inside, and the text
//! that the build itself prints (QFV: `crash.rs`). Without a debugger or a
//! system-wide dump setting there is no third one.

use std::sync::atomic::Ordering::SeqCst;

use super::game::Module;
use crate::shared::{CRASH_FRAMES, Shared};

/// One access violation with its stack, from either source.
#[derive(Clone, Debug, PartialEq)]
pub struct Crash {
    pub source: &'static str,
    /// Where it happened, as `module+0x…` or as a bare address.
    pub at: String,
    pub access: String,
    pub stack: Vec<String>,
    /// The stack is complete, as far as the source can tell.
    pub whole: bool,
    pub ours: bool,
}

/// What a crash means for our DLL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blame {
    /// The DLL was never loaded.
    NotLoaded,
    /// Complete stacks, and the DLL is in none of them.
    NotInStack,
    /// The DLL is in a stack.
    Ours,
    /// The DLL was loaded and the stack is missing or cut off.
    CannotExclude,
}

impl Blame {
    pub fn of(crashes: &[Crash], loaded: bool) -> Blame {
        if !loaded {
            Blame::NotLoaded
        } else if crashes.iter().any(|c| c.ours) {
            Blame::Ours
        } else if !crashes.is_empty() && crashes.iter().all(|c| c.whole) {
            Blame::NotInStack
        } else {
            Blame::CannotExclude
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Blame::NotLoaded => "our DLL was not loaded",
            Blame::NotInStack => "our DLL was loaded and is not in the stack",
            Blame::Ours => "suspected ours: our DLL is in the stack",
            Blame::CannotExclude => {
                "suspected ours: our DLL was loaded, and without a complete stack it can't be \
                 excluded"
            }
        }
    }
}

/// `module+0x…`, or the bare address.
pub fn place(address: u64, modules: &[Module]) -> String {
    let of = modules.iter().find(|m| m.holds(address));
    of.map_or(format!("{address:#x}"), |m| format!("{}+{:#x}", m.name, address - m.base))
}

/// The module list and the title's image, which is not in it if the build has
/// mapped it by hand.
pub fn with_image(mut modules: Vec<Module>, image: &Module) -> Vec<Module> {
    if modules.iter().all(|m| m.base != image.base) {
        modules.push(image.clone());
    }
    modules
}

/// The crashes that our DLL noted. `dll` is where it is or was loaded;
/// `modules` was read before the crash.
pub fn from_shared(shared: &Shared, dll: Option<&Module>, modules: &[Module]) -> Vec<Crash> {
    let slots = shared.crash.iter().filter(|s| s.done.load(SeqCst) != 0);
    slots
        .map(|s| {
            let count = (s.count.load(SeqCst) as usize).min(CRASH_FRAMES);
            let frames: Vec<u64> = s.frames[..count].iter().map(|f| f.load(SeqCst)).collect();
            let kind = match s.access.load(SeqCst) {
                0 => "read",
                1 => "write",
                _ => "execute",
            };
            let at = s.address.load(SeqCst);
            Crash {
                source: "our DLL's handler",
                at: place(at, modules),
                access: format!("{kind} {:#x}", s.accessed.load(SeqCst)),
                ours: frames.iter().chain([&at]).any(|a| dll.is_some_and(|d| d.holds(*a))),
                stack: frames.iter().map(|a| place(*a, modules)).collect(),
                whole: s.whole.load(SeqCst) == 1,
            }
        })
        .collect()
}

/// The unhandled access violations in what the build printed.
pub fn from_text(text: &str, dll: Option<&Module>) -> Vec<Crash> {
    let mut crashes: Vec<Crash> = Vec::new();
    let mut open = false;
    let ours = |place: &str| {
        let bare = place.strip_prefix("0x").and_then(|h| u64::from_str_radix(h, 16).ok());
        dll.is_some_and(|d| {
            place.to_lowercase().starts_with(&format!("{}+", d.name.to_lowercase()))
                || bare.is_some_and(|a| d.holds(a))
        })
    };
    for line in text.lines() {
        if let Some((_, rest)) = line.split_once("unhandled exception 0xc0000005 at ") {
            let (at, access) = rest.split_once(' ').unwrap_or((rest, ""));
            crashes.push(Crash {
                source: "the build's own report",
                at: at.into(),
                access: access.trim_matches(['(', ')']).into(),
                stack: Vec::new(),
                whole: false,
                ours: ours(at),
            });
            open = true;
        } else if let (true, Some(c)) = (open, crashes.last_mut()) {
            let line = line.trim_start();
            if let Some((_, at)) = line.strip_prefix('#').and_then(|l| l.split_once(' ')) {
                let at = at.trim();
                c.ours |= ours(at);
                c.stack.push(at.into());
            } else if !c.stack.is_empty() {
                // The report goes on after the stack, so the stack is all
                // there. It is complete only if it reaches the thread's start.
                open = false;
            }
            c.whole = c
                .stack
                .last()
                .is_some_and(|l| l.to_lowercase().starts_with("ntdll.dll+") && c.stack.len() > 1);
        }
    }
    crashes
}

impl Crash {
    pub fn lines(&self) -> Vec<String> {
        let end = if self.whole { "complete" } else { "missing or cut off" };
        let head =
            format!("access violation at {} ({}), from {}", self.at, self.access, self.source);
        let mut out = vec![head, format!("  its stack is {end}:")];
        out.extend(self.stack.iter().enumerate().map(|(i, f)| format!("  #{i} {f}")));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dll() -> Module {
        Module { name: "runner_camera.dll".into(), base: 0x7000_0000, size: 0x10_0000 }
    }

    #[test]
    fn an_address_in_a_private_image_is_named() {
        let title = Module { name: "title.exe".into(), base: 0x132f_0000, size: 0xb06_d000 };
        let modules = with_image(vec![dll()], &title);
        assert_eq!(place(0x132f_1234, &modules), "title.exe+0x1234");
        assert_eq!(place(0x132f_0000 + 0xb06_d000, &modules), "0x1e35d000");
        assert_eq!(place(0x7000_0001, &modules), "runner_camera.dll+0x1");
        // A module stays the only one.
        assert_eq!(with_image(modules.clone(), &title), modules);
    }

    const REPORT: &str = "\
VIctory: first-chance exception 0xc0000005 at runner_camera.dll+0x99 (read 0x0: nothing)
  rax 0x0 rbx 0x0
  #0  runner_camera.dll+0x99
VIctory: unhandled exception 0xc0000005 at victory-image-b99f876b74d4a77f.dll+0x23cf683 (write 0x0: nothing)
  rax 0x0 rbx 0x0
  #0  victory-image-b99f876b74d4a77f.dll+0x23cf683
  #1  victory-image-b99f876b74d4a77f.dll+0x2215c35
  #2  ntdll.dll+0x5a58
";

    #[test]
    fn the_builds_report_is_read() {
        let crashes = from_text(REPORT, Some(&dll()));
        assert_eq!(crashes.len(), 1);
        let c = &crashes[0];
        assert!(c.at.ends_with("+0x23cf683") && c.whole && !c.ours);
        assert_eq!(c.stack.len(), 3);
        assert_eq!(c.access, "write 0x0: nothing");
        assert_eq!(Blame::of(&crashes, true), Blame::NotInStack);
        assert_eq!(Blame::of(&crashes, false), Blame::NotLoaded);
    }

    #[test]
    fn our_dll_in_the_stack_is_suspected() {
        for frame in ["RUNNER_camera.dll+0x1234", "0x70000123"] {
            let text = REPORT.replace("victory-image-b99f876b74d4a77f.dll+0x2215c35", frame);
            let crashes = from_text(&text, Some(&dll()));
            assert_eq!(Blame::of(&crashes, true), Blame::Ours, "{frame}");
        }
    }

    #[test]
    fn without_a_whole_stack_nothing_is_excluded() {
        let cut = REPORT.replace("  #2  ntdll.dll+0x5a58\n", "");
        assert_eq!(Blame::of(&from_text(&cut, Some(&dll())), true), Blame::CannotExclude);
        assert_eq!(Blame::of(&[], true), Blame::CannotExclude);
    }
}
