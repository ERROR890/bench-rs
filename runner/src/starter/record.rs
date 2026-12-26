// SPDX-License-Identifier: GPL-3.0-only
//! The recorder: a person flies the camera from a window of the runner, and
//! what the game has shown becomes a route file. The start of the game, the
//! gate, the camera, clock and weather, and the way back are those of a
//! flight (see [`super::run`]).

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, SYSTEMTIME};
use windows_sys::Win32::System::Performance::QueryPerformanceFrequency;
use windows_sys::Win32::System::SystemInformation::{GetSystemTime, GetTickCount64};
use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_SHOWNOACTIVATE, ShowWindow};

use super::Progress;
use super::run::{Run, Stop};
use super::window::{Cockpit, Panel};
use crate::flight::Phase;
use crate::recorder::{Command, Recorder, State, check_name, files};
use crate::route::{Light, Sample};
use crate::shared::{Shared, Shown};
use crate::steer::pack;

/// Our camera only stands for a second before the keys count.
const CAMERA_LIMIT_S: f64 = 20.0;
/// The window is written anew this often.
const PANEL_S: f64 = 0.1;
/// Without a new frame for so long the person is told.
const STILL_S: f64 = 2.0;
/// The window should have the keyboard so soon after it opened.
const FOCUS_S: f64 = 1.0;

/// Opens the window for the person, on the screen of the game's window.
pub type Open = dyn Fn(Option<HWND>) -> Result<Box<dyn Cockpit>, String>;

/// What a recording needs beside a flight's own.
pub struct Recording<'a> {
    pub light: &'a Light,
    /// For a `save` without a name.
    pub name: &'a str,
    pub routes: &'a Path,
    /// The lines from stdin, without `stop`, the oldest first.
    pub lines: &'a Mutex<Vec<String>>,
    pub open: &'a Open,
}

impl Recording<'_> {
    pub(super) fn take_lines(&self) -> Vec<String> {
        self.lines.lock().map_or(vec![], |mut l| std::mem::take(&mut *l))
    }
}

/// The two files of a route.
fn paths(routes: &Path, name: &str) -> [PathBuf; 2] {
    ["json", "csv"].map(|end| routes.join(format!("{name}.{end}")))
}

/// Fails if a file of this name is there already, or can't be there.
pub fn is_free(routes: &Path, name: &str) -> Result<(), String> {
    check_name(name)?;
    match paths(routes, name).iter().find(|p| p.symlink_metadata().is_ok()) {
        Some(there) => {
            let file = there.file_name().unwrap_or_default().to_string_lossy();
            Err(format!("{file} exists already, and an existing file is never replaced"))
        }
        None => Ok(()),
    }
}

/// Writes both files or none, and answers with the route file.
pub fn save(
    routes: &Path,
    name: &str,
    light: &Light,
    samples: &[Sample],
) -> Result<PathBuf, String> {
    is_free(routes, name)?;
    let (json, csv) = files(name, light, &now(), samples)?;
    let [route, table] = paths(routes, name);
    // Refuses a file that has come there since the check.
    let write = |path: &Path, text: &str| {
        let file = OpenOptions::new().write(true).create_new(true).open(path);
        let mut file = file.map_err(|e| format!("{}: {e}", path.display()))?;
        file.write_all(text.as_bytes()).and_then(|()| file.sync_all()).map_err(|e| {
            drop(std::fs::remove_file(path));
            format!("{}: {e}", path.display())
        })
    };
    write(&table, &csv)?;
    write(&route, &json).inspect_err(|_| drop(std::fs::remove_file(&table)))?;
    Ok(route)
}

/// The date and the time in UTC, so that they say nothing about the PC.
fn now() -> String {
    // SAFETY: fills one structure.
    let t = unsafe {
        let mut t: SYSTEMTIME = std::mem::zeroed();
        GetSystemTime(&mut t);
        t
    };
    let (date, clock) = ((t.wYear, t.wMonth, t.wDay), (t.wHour, t.wMinute));
    format!("{}-{:02}-{:02} {:02}:{:02} UTC", date.0, date.1, date.2, clock.0, clock.1)
}

/// The recorder at work.
struct Session<'a> {
    rec: &'a Recording<'a>,
    recorder: Recorder,
    last: Option<Shown>,
    news: String,
}

impl Run<'_> {
    /// From the open gate to the end of the program that the person or the
    /// caller asks for. That is the normal end of a recording.
    pub(super) fn watch_recording(
        &mut self,
        shared: &'static Shared,
        rec: &Recording,
    ) -> Result<(), Stop> {
        let from = Instant::now();
        while shared.phase.load(SeqCst) != Phase::Free as u32 + 1 {
            self.tick()?;
            if shared.faults.load(SeqCst) != 0 {
                return Ok(());
            }
            if from.elapsed().as_secs_f64() > CAMERA_LIMIT_S {
                return Err(Stop::Failed(format!(
                    "the camera could not be taken within {CAMERA_LIMIT_S} s"
                )));
            }
        }
        let mut ticks_per_s = 0;
        // SAFETY: writes one number.
        unsafe { QueryPerformanceFrequency(&mut ticks_per_s) };
        // It answers its messages when this comes back.
        let cockpit = (rec.open)(self.game.window())
            .map_err(|e| Stop::Failed(format!("the recorder's window failed: {e}")))?;
        let recorder = Recorder::new(self.job.times.recording_s, ticks_per_s);
        let mut session = Session { rec, recorder, last: None, news: String::new() };

        // From here on the sign of life comes from this very loop. If it
        // hangs, the DLL gives everything back.
        if let Some(section) = &self.section {
            section.stop_beating();
        }
        self.obeys = true;
        let done = self.steer(shared, &mut session, &*cockpit);
        self.obeys = false;
        shared.keys.store(0, SeqCst);
        if let Some(section) = &self.section {
            section.keep_alive();
        }
        self.lost_s = session.recorder.unsaved();
        if let Some(s) = self.lost_s {
            self.note(&format!("a recording of {s:.1} s was not saved and is lost"));
        }
        done
    }

    fn steer(
        &mut self,
        shared: &'static Shared,
        s: &mut Session,
        cockpit: &dyn Cockpit,
    ) -> Result<(), Stop> {
        self.enter(
            "ready",
            "the camera can be flown from the recorder's window. If the game covers it, Alt and \
             Enter in the game make the game a framed window",
        );
        let mut next = shared.shown_count.load(SeqCst);
        let (mut new_frame, mut shown, mut told) = (Instant::now(), Instant::now(), 0.0);
        let (mut still, mut woken) = (false, false);
        let (opened, mut looked) = (Instant::now(), false);
        // Why the window failed, and when.
        let mut broken: Option<(String, Instant)> = None;
        loop {
            // What was said before `stop` still counts.
            let mut leave = match self.tick() {
                Err(Stop::Asked) => true,
                other => other.map(|()| false)?,
            };
            if shared.faults.load(SeqCst) != 0 {
                return Ok(());
            }
            // SAFETY: no arguments.
            let tick = unsafe { GetTickCount64() };
            shared.heartbeat.store(tick, SeqCst);
            shared.keys.store(pack(cockpit.keys(), tick), SeqCst);
            if !looked && opened.elapsed().as_secs_f64() > FOCUS_S {
                looked = true;
                if !cockpit.has_focus() {
                    self.note("the recorder's window does not have the keyboard: click on it");
                }
            }

            while let Some(frame) = shared.read_shown(&mut next) {
                (new_frame, still) = (Instant::now(), false);
                s.last = Some(frame);
                if let Some(why) = s.recorder.see(&frame) {
                    s.news = why.into();
                    self.tell(&s.recorder, why);
                }
            }
            if !still && new_frame.elapsed().as_secs_f64() > STILL_S {
                still = true;
                s.news = "The game shows no new frames.".into();
                self.note(&s.news);
            }

            for line in s.rec.take_lines() {
                let done = Command::parse(&line).and_then(|c| self.obey(s, c));
                self.answer(s, line.trim(), done);
            }
            for command in cockpit.pressed() {
                if command == Command::Stop {
                    self.note("the person ends the program");
                    leave = true;
                    break;
                }
                let done = self.obey(s, command);
                self.answer(s, "R", done);
            }

            if broken.is_none()
                && let Some(why) = cockpit.failed()
            {
                let why = format!("the recorder's window failed: {why}");
                self.window_failed(s, &why);
                broken = Some((why, Instant::now()));
            }
            // Nobody can fly any more. A recording can still be saved.
            if let Some((why, at)) = &broken {
                let wait = self.job.times.save_limit_s;
                if s.recorder.unsaved().is_none() || at.elapsed().as_secs_f64() > wait || leave {
                    return Err(Stop::Failed(why.clone()));
                }
            }

            let seconds = s.recorder.seconds();
            if s.recorder.state() != State::Recording {
                told = 0.0;
            } else if seconds - told >= 1.0 {
                told = seconds;
                (self.job.progress)(Progress {
                    phase: "recording",
                    text: "recording",
                    seconds: Some(seconds),
                    ..Progress::default()
                });
            }
            if shown.elapsed().as_secs_f64() >= PANEL_S {
                shown = Instant::now();
                cockpit.show(s.panel());
                woken = woken || self.wake();
            }
            if leave {
                return Ok(());
            }
        }
    }

    /// Does what a command asks for, or says why not and changes nothing.
    fn obey(&mut self, s: &mut Session, command: Command) -> Result<(), String> {
        let recording = s.recorder.state() == State::Recording;
        match command {
            Command::Toggle if recording => return self.obey(s, Command::End),
            Command::Toggle => return self.obey(s, Command::Record),
            Command::Record => {
                s.recorder.begin()?;
                self.tell(&s.recorder, "the recording runs");
            }
            Command::End => {
                s.recorder.end()?;
                self.tell(&s.recorder, "the recording is ended and not saved yet");
            }
            Command::Discard => {
                s.recorder.discard()?;
                self.tell(&s.recorder, "the recording is discarded");
            }
            Command::Save(name) => {
                let name = name.as_deref().unwrap_or(s.rec.name);
                let file = save(s.rec.routes, name, s.rec.light, s.recorder.to_save()?)?;
                s.recorder.saved();
                let file = file.display().to_string();
                self.note(&format!("saved: {file}"));
                (self.job.progress)(Progress {
                    phase: "saved",
                    text: "the recording is saved",
                    file: Some(&file),
                    ..Progress::default()
                });
                self.saved.push(file);
            }
            // Handled where it comes in.
            Command::Stop => {}
        }
        Ok(())
    }

    /// Tells the caller, and ends a recording that runs.
    fn window_failed(&mut self, s: &mut Session, why: &str) {
        self.note(why);
        if s.recorder.state() == State::Recording {
            if s.recorder.end().is_ok() {
                self.tell(&s.recorder, "the recording ends here and can still be saved");
            } else if s.recorder.discard().is_ok() {
                self.tell(&s.recorder, "the recording was too short to keep");
            }
        }
        let (phase, error) = (s.recorder.state().phase(), Some(why));
        let text = "the camera can't be flown any more";
        (self.job.progress)(Progress { phase, text, error, ..Progress::default() });
    }

    /// The new state of the recording.
    fn tell(&self, r: &Recorder, text: &str) {
        let phase = r.state().phase();
        self.note(&format!("{phase}: {text}"));
        let seconds = r.unsaved();
        (self.job.progress)(Progress { phase, text, seconds, ..Progress::default() });
    }

    fn answer(&self, s: &mut Session, said: &str, done: Result<(), String>) {
        match done {
            Ok(()) => s.news.clear(),
            Err(e) => {
                self.refuse(s.recorder.state().phase(), said, &e);
                s.news = e;
            }
        }
    }

    /// Some games minimize themselves without the focus. The window comes back
    /// without taking the focus. Answers whether it had to; the recorder does
    /// this only once, and after that the person decides.
    fn wake(&self) -> bool {
        let Some(window) = self.game.window() else { return false };
        // SAFETY: a window handle; both calls fail harmlessly on a dead one.
        let minimized = unsafe { IsIconic(window) } != 0;
        if minimized {
            self.note("the game's window is minimized: it is shown again");
            // SAFETY: as above.
            unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
        }
        minimized
    }
}

impl Session<'_> {
    fn panel(&self) -> Panel {
        let seconds = self.recorder.seconds();
        let state = match self.recorder.state() {
            State::Ready => "Ready".into(),
            State::Recording => format!("Recording  {seconds:.1} s"),
            State::Recorded => format!("Recorded {seconds:.1} s, not saved yet"),
            State::Saved => format!("Saved, {seconds:.1} s"),
        };
        let place = self.last.map_or(String::new(), |f| {
            let ([x, y, z], yaw, pitch) = (f.pos, f.yaw, f.pitch);
            format!("x {x:.1}   y {y:.1}   z {z:.1}   yaw {yaw:.0}   pitch {pitch:.0}")
        });
        let recording = self.recorder.state() == State::Recording;
        Panel { state, place, news: self.news.clone(), recording }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<Sample> {
        let at = |t| Sample { t, x: t, y: 0.0, z: 5.0, yaw: 0.0, pitch: 0.0 };
        vec![at(0.0), at(0.1)]
    }

    #[test]
    fn a_saved_route_is_never_replaced() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("tmp");
        let folder = folder.join(format!("save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let light = Light::parse("12:00", "CLEAR").unwrap();
        let file = save(&folder, "one", &light, &samples()).unwrap();
        assert_eq!(file, folder.join("one.json"));
        let before = std::fs::read(&file).unwrap();
        for name in ["one", "ONE"] {
            let e = save(&folder, name, &light, &samples()).unwrap_err();
            assert!(e.contains("exists already"), "{e}");
        }
        assert_eq!(std::fs::read(&file).unwrap(), before);
        // Only the table is there: the route is not written either.
        std::fs::write(folder.join("two.csv"), "mine").unwrap();
        assert!(save(&folder, "two", &light, &samples()).is_err());
        assert!(!folder.join("two.json").exists());
        assert_eq!(std::fs::read_to_string(folder.join("two.csv")).unwrap(), "mine");
        // Bad names and recordings leave nothing behind.
        assert!(save(&folder, "../three", &light, &samples()).is_err());
        assert!(save(&folder, "three", &light, &[]).is_err());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_moment_is_a_date_and_a_time() {
        let now = now();
        assert!(now.starts_with("20") && now.ends_with(" UTC") && now.len() == 20, "{now}");
    }
}
