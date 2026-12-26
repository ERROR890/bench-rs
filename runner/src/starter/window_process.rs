// SPDX-License-Identifier: GPL-3.0-only
//! The recorder's window runs in a process of its own: the runner starts
//! itself once more. Whatever happens to the window, even an access violation
//! inside of Windows, the runner goes on, answers its caller and closes the
//! game.
//!
//! The two talk in lines of JSON. The window's process says which keys are
//! held, ten times a second and at each change, and only while its window
//! answers. It gets the text to show. It ends when the runner is gone.

use std::io::{BufRead, BufReader, Write as _};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command as Program, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use super::window::{Cockpit, Panel, Window, lock};
use crate::recorder::Command;

/// The first word of the command line of the window's process.
pub const WORD: &str = "--recorder-window";

/// The window has to answer within this time after its start.
const OPEN_LIMIT: Duration = Duration::from_secs(10);
/// Keys older than this no longer count.
const KEYS_LAST: Duration = Duration::from_millis(500);
/// A window that says nothing for so long has failed.
const SILENT: Duration = Duration::from_secs(5);
const SAY_EVERY: Duration = Duration::from_millis(100);
const LOOK_EVERY: Duration = Duration::from_millis(10);

/// One line from the window's process.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Said {
    Keys { held: u32, focus: bool },
    Toggle,
    Stop,
    Failed(String),
}

fn say(said: &Said) -> bool {
    let Ok(line) = serde_json::to_string(said) else { return false };
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").and_then(|()| out.flush()).is_ok()
}

/// The window's process: `args` are [`WORD`], the game's window as a number,
/// and `show` or `hide` (for the tests).
pub fn main(args: &[String]) -> i32 {
    let game = args.get(1).and_then(|a| a.parse::<isize>().ok()).filter(|h| *h != 0);
    let show = args.get(2).is_none_or(|a| a != "hide");
    let window = match Window::open(game.map(|h| h as HWND), show) {
        Ok(w) => w,
        Err(e) => {
            say(&Said::Failed(e));
            return 1;
        }
    };
    let (give, panels) = sync_channel(4);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            // A line that can't be read is only a text that is not shown.
            if let Ok(panel) = serde_json::from_str::<Panel>(&line)
                && give.send(panel).is_err()
            {
                return;
            }
        }
    });
    let mut last: Option<(Said, Instant)> = None;
    loop {
        std::thread::sleep(LOOK_EVERY);
        if let Some(why) = window.failed() {
            say(&Said::Failed(why));
            return 1;
        }
        match panels.try_recv() {
            Ok(panel) => window.show(panel),
            Err(TryRecvError::Empty) => {}
            // The runner has closed our stdin, or is gone.
            Err(TryRecvError::Disconnected) => return 0,
        }
        let mut heard = window.pressed().into_iter().all(|c| {
            say(match c {
                Command::Stop => &Said::Stop,
                _ => &Said::Toggle,
            })
        });
        let now = Said::Keys { held: window.keys(), focus: window.has_focus() };
        let due = last.as_ref().is_none_or(|(l, at)| *l != now || at.elapsed() >= SAY_EVERY);
        if due && window.answers() {
            heard &= say(&now);
            last = Some((now, Instant::now()));
        }
        if !heard {
            return 0;
        }
    }
}

/// What the runner has heard from the window's process.
#[derive(Default)]
struct Heard {
    /// Held keys, the focus, and when that was said.
    keys: Mutex<Option<(u32, bool, Instant)>>,
    pressed: Mutex<Vec<Command>>,
    failed: Mutex<Option<String>>,
    /// Its output is closed: it has ended.
    ended: AtomicBool,
}

pub struct WindowProcess {
    child: Mutex<Child>,
    heard: Arc<Heard>,
    /// Goes to a thread that writes, because writing to a process that hangs
    /// can block. None only while it is dropped.
    panels: Option<SyncSender<Panel>>,
}

impl WindowProcess {
    /// Starts `runner` as the window's process and waits until the window
    /// answers.
    pub fn open(runner: &Path, game: Option<HWND>, show: bool) -> Result<WindowProcess, String> {
        let game = game.map_or(0, |g| g as isize).to_string();
        let mut child = Program::new(runner)
            .args([WORD, &game, if show { "show" } else { "hide" }])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("its process did not start: {e}"))?;
        // If we may bring a window to the front, it may too.
        // SAFETY: a process id.
        unsafe { AllowSetForegroundWindow(child.id()) };
        let heard = Arc::new(Heard::default());
        let (panels, shown) = sync_channel(1);
        if let (Some(to), Some(from)) = (child.stdin.take(), child.stdout.take()) {
            let theirs = heard.clone();
            std::thread::spawn(move || listen(from, &theirs));
            std::thread::spawn(move || write(to, &shown));
        }
        let new = WindowProcess { child: Mutex::new(child), heard, panels: Some(panels) };
        let from = Instant::now();
        while lock(&new.heard.keys).is_none() {
            if let Some(why) = new.failed() {
                return Err(why);
            }
            if from.elapsed() > OPEN_LIMIT {
                return Err(format!("it did not answer within {} s", OPEN_LIMIT.as_secs()));
            }
            std::thread::sleep(LOOK_EVERY);
        }
        Ok(new)
    }

    pub fn pid(&self) -> u32 {
        lock(&self.child).id()
    }

    fn fresh(&self) -> Option<(u32, bool)> {
        let keys = *lock(&self.heard.keys);
        keys.filter(|k| k.2.elapsed() <= KEYS_LAST).map(|k| (k.0, k.1))
    }
}

fn listen(from: ChildStdout, heard: &Heard) {
    for line in BufReader::new(from).lines().map_while(Result::ok) {
        match serde_json::from_str(&line) {
            Ok(Said::Keys { held, focus }) => {
                *lock(&heard.keys) = Some((held, focus, Instant::now()));
            }
            Ok(Said::Toggle) => lock(&heard.pressed).push(Command::Toggle),
            Ok(Said::Stop) => lock(&heard.pressed).push(Command::Stop),
            Ok(Said::Failed(why)) => *lock(&heard.failed) = Some(why),
            Err(_) => {}
        }
    }
    heard.ended.store(true, SeqCst);
}

fn write(mut to: ChildStdin, panels: &Receiver<Panel>) {
    for panel in panels {
        let Ok(line) = serde_json::to_string(&panel) else { continue };
        if writeln!(to, "{line}").is_err() {
            return;
        }
    }
}

impl Cockpit for WindowProcess {
    fn keys(&self) -> u32 {
        self.fresh().filter(|k| k.1).map_or(0, |k| k.0)
    }

    fn pressed(&self) -> Vec<Command> {
        std::mem::take(&mut lock(&self.heard.pressed))
    }

    fn has_focus(&self) -> bool {
        self.fresh().is_some_and(|k| k.1)
    }

    fn failed(&self) -> Option<String> {
        if self.heard.ended.load(SeqCst) {
            // Its output closes a moment before the process has ended.
            for _ in 0..50 {
                if lock(&self.heard.failed).is_some() {
                    break;
                }
                if let Ok(Some(status)) = lock(&self.child).try_wait() {
                    let code = status.code().unwrap_or(0);
                    return Some(format!("its process ended with exit code {code:#x}"));
                }
                std::thread::sleep(LOOK_EVERY);
            }
        }
        if let Some(why) = lock(&self.heard.failed).clone() {
            return Some(why);
        }
        let silent = lock(&self.heard.keys).is_some_and(|k| k.2.elapsed() > SILENT);
        silent.then(|| format!("it has not answered for {} s", SILENT.as_secs()))
    }

    fn show(&self, panel: Panel) {
        // While an older text still waits, this one is left out. The next one
        // comes in a tenth of a second.
        if let Some(panels) = &self.panels {
            let _ = panels.try_send(panel);
        }
    }
}

impl Drop for WindowProcess {
    fn drop(&mut self) {
        // The writer ends and closes its stdin, and then it ends by itself.
        self.panels = None;
        let from = Instant::now();
        let mut child = lock(&self.child);
        while from.elapsed() < Duration::from_secs(1) {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(LOOK_EVERY);
        }
        // It hangs. It is our own process and has nothing to save.
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_understand_the_lines() {
        for said in [
            Said::Keys { held: 5, focus: true },
            Said::Toggle,
            Said::Stop,
            Said::Failed("a \"b\"\nc".into()),
        ] {
            let line = serde_json::to_string(&said).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Said>(&line).unwrap(), said);
        }
    }
}
