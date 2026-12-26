// SPDX-License-Identifier: GPL-3.0-only
//! What the tests share: short times, a desktop without a real keyboard, and
//! one run of the starter against the dummy.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use runner_camera::flight::Timing;
use runner_camera::log::{Log, TrackLog};
use runner_camera::route::Route;
use runner_camera::starter::game::{DLL_NAME, Game, Image, Target};
use runner_camera::starter::result::{Report, Status};
use runner_camera::starter::run::{Job, Task, Times, run};
use runner_camera::starter::start_screens::{Desktop, Front};
use runner_camera::track::Track;
use serde_json::Value;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_KEYDOWN};

pub const SHORT: Times = Times {
    press_s: (0.5, 0.4),
    world_steady_s: 0.5,
    world_limit_s: 20.0,
    world_hard_limit_s: 30.0,
    compile_window_s: 0.4,
    count_still_s: 1.0,
    compile_report_s: 0.8,
    ready_limit_s: 20.0,
    steady_limit_s: 20.0,
    play_s: 0.5,
    close_limit_s: 10.0,
    crash_note_s: 0.1,
    heartbeat_ms: 10_000,
    recording_s: (1.0, 2.5),
    save_limit_s: 3.0,
    timing: Timing {
        ready_s: 0.5,
        settle_s: 0.3,
        steady_s: 0.5,
        try_s: 0.3,
        rest_s: 0.3,
        watch_s: 2.2,
    },
};

/// 3 s: 2 m forward and a turn over 180 degrees. Made up.
pub const ROUTE: &str = r#"{
    "schema": 1, "name": "short", "origin": "made up for this test",
    "time_of_day": "12:00", "weather": "CLEAR", "fov_deg": null,
    "samples": [
        {"t": 0.0, "x": 510.0, "y": 700.0, "z": 35.0, "yaw": 150.0, "pitch": 0.0},
        {"t": 3.0, "x": 510.0, "y": 702.0, "z": 35.0, "yaw": -150.0, "pitch": -5.0}
    ]}"#;

/// A desktop on which the dummy's window may be in front. Enter goes to that
/// window as a message, not through the keyboard.
pub struct Fake {
    pub front: Mutex<Front>,
    /// Windows does what it is asked.
    pub helps: bool,
}

impl Desktop for Fake {
    fn front(&self, game: &Game) -> Front {
        if game.window().is_some() { *self.front.lock().unwrap() } else { Front::NoWindow }
    }
    fn modifier(&self) -> bool {
        false
    }
    fn bring_to_front(&self, _: &Game) {
        if self.helps {
            *self.front.lock().unwrap() = Front::Game;
        }
    }
    fn enter(&self, game: &Game) -> Result<(), String> {
        let window = game.window().ok_or("no window")?;
        // SAFETY: a message without pointers.
        unsafe { PostMessageW(window, WM_KEYDOWN, usize::from(VK_RETURN), 0) };
        Ok(())
    }
}

pub fn dummy() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_dummy"))
}

/// The DLL that this `cargo test` has built.
pub fn dll() -> PathBuf {
    let profile = dummy().ancestors().find(|d| d.join("deps").is_dir() || d.join("build").is_dir());
    let mut found = vec![];
    let mut folders = vec![profile.expect("the target folder").to_path_buf()];
    while let Some(folder) = folders.pop() {
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.file_name().is_some_and(|n| n == DLL_NAME) {
                found.push((e.metadata().unwrap().modified().unwrap(), path));
            }
        }
    }
    found.into_iter().max().expect("the DLL is not built").1
}

/// None of the processes runs any more that were started for the test in
/// `out`. Windows needs a moment to end one.
#[track_caller]
pub fn nothing_runs(out: &Path) {
    let from = Instant::now();
    while marked(out) {
        assert!(from.elapsed() < Duration::from_secs(5), "a process has stayed behind");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether one of them runs.
pub fn marked(out: &Path) -> bool {
    let name = format!("Local\\{}\0", out.file_name().unwrap().display());
    let name: Vec<u16> = name.encode_utf16().collect();
    // SAFETY: a name that ends with 0; the handle is closed.
    unsafe {
        let mutex = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
        !mutex.is_null() && CloseHandle(mutex) != 0
    }
}

/// One test's flight, before it starts.
pub struct Test {
    pub name: &'static str,
    /// The dummy's options, and what its PresentMon shall do.
    pub options: Vec<&'static str>,
    pub capture: &'static str,
    pub route: String,
    pub times: Times,
    /// How the title is found.
    pub image: Image,
    pub desktop: Fake,
    pub stop: AtomicBool,
    /// The lines for the caller so far.
    pub told: Mutex<Vec<Value>>,
    pub out: PathBuf,
}

/// What a flight has left.
pub struct Flown {
    pub code: i32,
    pub report: Report,
    pub notes: String,
    /// The lines for the caller.
    pub progress: Vec<Value>,
    pub out: PathBuf,
}

impl Test {
    pub fn new(name: &'static str, options: &[&'static str]) -> Test {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        // Windows gives a process id out again, and old files would be in the way.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros();
        let out = base.join(format!("{name}-{now}"));
        std::fs::create_dir_all(&out).unwrap();
        Test {
            name,
            options: options.to_vec(),
            capture: "",
            image: Image::Printed,
            route: ROUTE.into(),
            times: SHORT,
            desktop: Fake { front: Mutex::new(Front::Other), helps: true },
            stop: AtomicBool::new(false),
            told: Mutex::new(vec![]),
            out,
        }
    }

    pub fn fly(&self) -> Flown {
        let session = format!("{}-{}{}", self.name, std::process::id(), self.capture);
        let route = &Route::parse(&self.route).unwrap();
        self.run(Task::Fly { route, presentmon: dummy(), session: &session })
    }

    pub fn fly_track(&self, track: &Track) -> Flown {
        let session = format!("{}-{}{}", self.name, std::process::id(), self.capture);
        self.run(Task::Track { track, presentmon: dummy(), session: &session })
    }

    /// The dummy's command line. Its mark is the name of the folder.
    pub fn args(&self) -> Vec<String> {
        let mark = format!("mark={}", self.out.file_name().unwrap().display());
        self.options.iter().map(|o| o.to_string()).chain([mark]).collect()
    }

    pub fn run(&self, task: Task) -> Flown {
        let target =
            Target { exe: dummy().into(), args: self.args(), env: vec![], image: self.image };
        let notes = Mutex::new(vec![]);
        let mut report = Report::new();
        match &task {
            Task::Record(_) => report.recording(),
            Task::Track { track, .. } => report.track(track),
            Task::Fly { .. } => {}
        }
        let code = run(
            &Job {
                target: &target,
                task,
                dll: &dll(),
                out: &self.out,
                times: self.times,
                stop: &self.stop,
                desktop: &self.desktop,
                progress: &|p| self.told.lock().unwrap().push(serde_json::to_value(p).unwrap()),
                note: &|line| notes.lock().unwrap().push(line.to_string()),
            },
            &mut report,
        );
        let notes = notes.into_inner().unwrap().join("\n");
        println!("exit code {code}\n{report:#?}\n{notes}");
        let progress = self.told.lock().unwrap().clone();
        Flown { code, report, notes, progress, out: self.out.clone() }
    }
}

impl Flown {
    /// The phases that the caller was told, each once in a row.
    pub fn phases(&self) -> Vec<&str> {
        let mut phases: Vec<&str> =
            self.progress.iter().map(|p| p["phase"].as_str().unwrap()).collect();
        phases.dedup();
        phases
    }

    pub fn log(&self) -> Log {
        Log::parse(&std::fs::read_to_string(self.out.join("camera.log")).unwrap()).unwrap()
    }

    pub fn track_log(&self) -> TrackLog {
        Log::parse_track(&std::fs::read_to_string(self.out.join("camera.log")).unwrap()).unwrap()
    }

    /// For a track run: dummy exited with 0 and the track log ended cleanly.
    #[track_caller]
    pub fn track_all_given_back(&self) {
        assert_eq!(self.report.game_exit_code, Some(0));
        assert_eq!(self.track_log().end, Some(0));
    }

    /// These lines of the report, in this order.
    #[track_caller]
    pub fn says(&self, parts: &[&str]) {
        let mut from = 0;
        for part in parts {
            let at = self.notes[from..].find(part);
            from += at.unwrap_or_else(|| panic!("no {part:?} in its place:\n{}", self.notes));
        }
    }

    #[track_caller]
    pub fn ends(&self, code: i32, status: Status, reason: &str) {
        let said = self.report.reason.clone().unwrap_or_default();
        assert_eq!((self.code, self.report.status), (code, status), "{said}");
        assert!(said.contains(reason), "no {reason:?} in {said:?}");
    }

    /// The dummy ends with 0 only if everything was given back.
    #[track_caller]
    pub fn all_given_back(&self) {
        assert_eq!(self.report.game_exit_code, Some(0));
        assert_eq!((self.log().end, self.log().release.is_some()), (Some(0), true));
    }
}
