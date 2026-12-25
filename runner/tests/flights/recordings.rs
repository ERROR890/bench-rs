// SPDX-License-Identifier: GPL-3.0-only
//! The recorder against the dummy. The person is a second thread of the test
//! with a cockpit that is no window.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use runner_camera::flight::Phase;
use runner_camera::recorder::Command;
use runner_camera::route::{Light, Route, distance, turn_between};
use runner_camera::starter::record::Recording;
use runner_camera::starter::result::Status;
use runner_camera::starter::run::Task;
use runner_camera::starter::window::{Cockpit, Panel};
use runner_camera::starter::window_process::WindowProcess;
use runner_camera::steer::key;
use serde_json::Value;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenThread, PROCESS_TERMINATE, SuspendThread, THREAD_SUSPEND_RESUME,
    TerminateProcess,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, SendMessageW, WM_KEYDOWN, WM_KEYUP, WM_SETFOCUS,
};

use crate::bench::{Flown, Test};

#[derive(Default)]
struct Seat {
    keys: AtomicU32,
    pressed: Mutex<Vec<Command>>,
    panel: Mutex<Panel>,
    /// The runner's own loop hangs in the next question.
    hangs: AtomicBool,
    failed: Mutex<Option<String>>,
}

struct Sits(Arc<Seat>);

impl Cockpit for Sits {
    fn keys(&self) -> u32 {
        if self.0.hangs.swap(false, SeqCst) {
            std::thread::sleep(Duration::from_secs(6));
        }
        self.0.keys.load(SeqCst)
    }
    fn pressed(&self) -> Vec<Command> {
        std::mem::take(&mut self.0.pressed.lock().unwrap())
    }
    fn has_focus(&self) -> bool {
        true
    }
    fn failed(&self) -> Option<String> {
        self.0.failed.lock().unwrap().clone()
    }
    fn show(&self, panel: Panel) {
        *self.0.panel.lock().unwrap() = panel;
    }
}

/// The person, and the caller behind stdin.
struct Person<'a> {
    test: &'a Test,
    seat: Arc<Seat>,
    lines: Mutex<Vec<String>>,
}

impl Person<'_> {
    /// Waits for a line for the caller, and gives the last one that fits.
    #[track_caller]
    fn told(&self, what: &str, fits: impl Fn(&Value) -> bool) -> Value {
        let from = Instant::now();
        loop {
            let found = self.test.told.lock().unwrap().iter().rfind(|p| fits(p)).cloned();
            if let Some(found) = found {
                return found;
            }
            if from.elapsed() > Duration::from_secs(20) {
                // Lets the run end, so that its report can be read.
                self.test.stop.store(true, SeqCst);
                panic!("never told: {what}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[track_caller]
    fn wait_for(&self, phase: &str) -> Value {
        self.told(phase, |p| p["phase"] == phase && p.get("error").is_none())
    }

    fn say(&self, line: &str) {
        self.lines.lock().unwrap().push(line.into());
    }

    fn press(&self, command: Command) {
        self.seat.pressed.lock().unwrap().push(command);
    }

    fn hold(&self, keys: u32, seconds: f64) {
        self.seat.keys.store(keys, SeqCst);
        std::thread::sleep(Duration::from_secs_f64(seconds));
        self.seat.keys.store(0, SeqCst);
    }

    /// Says a line that has to be refused, and waits for the reason.
    #[track_caller]
    fn refused(&self, line: &str, why: &str) {
        self.say(line);
        self.told(why, |p| p["error"].as_str().is_some_and(|e| e.contains(why)));
    }
}

fn routes(t: &Test) -> PathBuf {
    t.out.with_extension("routes")
}

/// One recording session, with the person on a thread of its own and no
/// window.
fn record(t: &Test, person: impl FnOnce(&Person) + Send) -> Flown {
    let seat = Arc::new(Seat::default());
    let theirs = seat.clone();
    let open = move |_| -> Result<Box<dyn Cockpit>, String> { Ok(Box::new(Sits(theirs.clone()))) };
    record_in(t, seat, &open, person)
}

fn record_in(
    t: &Test,
    seat: Arc<Seat>,
    open: &(impl Fn(Option<HWND>) -> Result<Box<dyn Cockpit>, String> + Sync + 'static),
    person: impl FnOnce(&Person) + Send,
) -> Flown {
    let routes = routes(t);
    std::fs::create_dir_all(&routes).unwrap();
    let light = Light::parse("06:30", "CLEAR").unwrap();
    let p = Person { test: t, seat, lines: Mutex::default() };
    std::thread::scope(|s| {
        s.spawn(|| person(&p));
        let (light, routes, lines) = (&light, &routes, &p.lines);
        t.run(Task::Record(Recording { light, name: "by-hand", routes, lines, open }))
    })
}

fn files(folder: &Path) -> Vec<String> {
    let all = std::fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = all.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// A person flies and records, and `fly` flies the saved file as it is.
#[test]
fn a_recorded_route_can_be_flown() {
    let t = Test::new("record", &["enter=1"]);
    let f = record(&t, |p| {
        // Before the camera can be flown nothing is obeyed.
        p.refused("record", "the camera can't be flown now");
        p.wait_for("ready");
        p.refused("end", "no recording runs");
        p.refused("save", "there is no recording to save");
        p.refused("dance", "unknown command");
        p.say("record");
        p.wait_for("recording");
        p.hold(key::FORWARD | key::TURN_LEFT, 0.2);
        // Too short to end.
        p.refused("end", "at least 1 s");
        p.hold(key::FORWARD | key::FASTER, 0.9);
        p.refused("save", "end it first");
        p.press(Command::Toggle);
        let recorded = p.wait_for("recorded");
        assert!(recorded["seconds"].as_f64().unwrap() >= 1.0, "{recorded}");
        p.refused("record", "save or discard it");
        p.refused("save a/b", "Windows does not allow");
        p.say("save");
        p.wait_for("saved");
        // Again under the same name, and then under another one.
        p.say("record");
        std::thread::sleep(Duration::from_millis(1300));
        p.say("end");
        p.refused("save", "is never replaced");
        p.say("save second try");
        p.told("the second file", |l| l["file"].as_str().is_some_and(|f| f.contains("second")));
        p.press(Command::Stop);
    });
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    let phases = ["ready", "recording", "recorded", "saved", "recording", "recorded", "saved"];
    assert_eq!(f.phases(), [&["starting", "loading"], &phases[..], &["closing"]].concat());
    let seconds = f.progress.iter().filter(|l| l["phase"] == "recording");
    assert!(seconds.filter(|l| l["seconds"].as_f64() >= Some(1.0)).count() >= 1);
    let folder = routes(&t);
    let names = ["by-hand.csv", "by-hand.json", "second try.csv", "second try.json"];
    assert_eq!(files(&folder), names);
    let saved: Vec<PathBuf> = f.report.routes.as_ref().unwrap().iter().map(PathBuf::from).collect();
    assert_eq!(saved, [folder.join(names[1]), folder.join(names[3])]);
    assert_eq!(f.report.last_text(), "the recorder ended, 2 saved");
    let phases: Vec<_> = f.log().phases.iter().map(|p| p.0).collect();
    assert_eq!(phases, [Phase::Settle, Phase::Free, Phase::Return]);

    // It has what the camera did: a turn, and forward ever faster.
    let text = std::fs::read_to_string(&saved[0]).unwrap();
    let route = Route::parse(&text).unwrap();
    let samples = route.path.samples();
    let (first, last) = (route.path.pose(0.0), route.path.pose(99.0));
    assert!(turn_between(first.yaw, last.yaw) > 2.0 && distance(first.pos, last.pos) > 5.0);
    let steps =
        samples.windows(2).map(|w| distance([w[0].x, w[0].y, w[0].z], [w[1].x, w[1].y, w[1].z]));
    let steps: Vec<f64> = steps.collect();
    assert!(steps.iter().all(|s| *s < 2.1), "{steps:?}");
    assert!(steps.windows(2).all(|w| (w[1] - w[0]).abs() < 0.8), "{steps:?}");

    let mut t = Test::new("record-flown", &["enter=1"]);
    t.route = text;
    let f = t.fly();
    f.ends(0, Status::Ok, "");
    assert!(f.report.camera.max_position_error_m.unwrap() < 0.01);
    f.all_given_back();
}

/// What was recorded is the shown camera, sample by sample.
#[test]
fn samples_are_what_the_game_has_shown() {
    let t = Test::new("shown", &["lag=2", "fps=30"]);
    let f = record(&t, |p| {
        p.wait_for("ready");
        p.say("record");
        p.hold(key::RIGHT | key::UP | key::LOOK_DOWN, 1.4);
        p.say("end");
        p.say("save");
        p.wait_for("saved");
        t.stop.store(true, SeqCst);
    });
    // The caller's stop is the normal end here.
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    let route = std::fs::read_to_string(routes(&t).join("by-hand.json")).unwrap();
    let route = Route::parse(&route).unwrap();
    assert_eq!((route.light.hour, route.light.minute), (6, 30));
    let log = f.log();
    let mut moved = 0;
    for w in route.path.samples().windows(2) {
        moved += u32::from(w[0].x != w[1].x);
        for s in w {
            // Some frame of the log lies next to it: at 6 m/s and 30 frames
            // per second it is at most 0.1 m away.
            let near = log.frames.iter().map(|f| {
                let off = distance(f.pos.map(f64::from), [s.x, s.y, s.z]);
                off.max(turn_between(f64::from(f.rot[0]), s.pitch) / 10.0)
            });
            assert!(near.fold(f64::INFINITY, f64::min) < 0.11, "{s:?}");
        }
    }
    assert!(moved > 8);
}

#[test]
fn an_unsaved_recording_is_lost_and_that_is_said() {
    let t = Test::new("lost", &[]);
    let f = record(&t, |p| {
        p.wait_for("ready");
        p.say("record");
        // It ends by itself after the longest time.
        let end = p.wait_for("recorded");
        assert_eq!(end["text"], "the longest time is reached");
        p.say("discard");
        p.told("discarded", |l| l["text"] == "the recording is discarded");
        p.press(Command::Toggle);
        std::thread::sleep(Duration::from_millis(400));
        p.press(Command::Stop);
    });
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    let said = f.report.last_text();
    assert!(said.starts_with("the recorder ended, 0 saved; a recording of 0."), "{said}");
    assert!(said.ends_with("was not saved and is lost"));
    assert_eq!(f.report.routes, Some(vec![]));
    assert!(files(&routes(&t)).is_empty());
}

/// The game takes its camera back in the middle of a recording.
#[test]
fn a_taken_camera_ends_the_recording() {
    // 0.3 s without keys come first, and about 60 puts per second after that.
    let t = Test::new("record-taken", &["taken=140"]);
    let f = record(&t, |p| {
        p.wait_for("ready");
        p.say("record");
        let end = p.wait_for("recorded");
        assert!(end["text"].as_str().unwrap().contains("the game took the camera"), "{end}");
        p.say("save");
        p.wait_for("saved");
        p.press(Command::Stop);
    });
    assert_eq!(f.report.routes.as_ref().unwrap().len(), 1);
    f.says(&["recorded: the game took the camera", "saved: "]);
}

/// The runner itself hangs: the camera stands still at once, and after the time
/// without a sign of life the DLL gives everything back.
#[test]
fn a_recorder_that_hangs_gives_the_camera_back() {
    let mut t = Test::new("hangs", &[]);
    t.times.heartbeat_ms = 3500;
    let f = record(&t, |p| {
        p.wait_for("ready");
        p.seat.keys.store(key::FORWARD, SeqCst);
        std::thread::sleep(Duration::from_millis(700));
        p.seat.hangs.store(true, SeqCst);
    });
    f.ends(1, Status::Failed, "the starter gave no sign of life");
    assert_eq!(f.report.game_exit_code, Some(0));
    let log = f.log();
    let release = log.release.unwrap();
    let puts: Vec<_> = log.frames.iter().filter_map(|f| f.write).collect();
    let last = puts.last().unwrap();
    // It moved, and had come to rest before it was given back.
    assert!(distance(puts[0].pos.map(f64::from), last.pos.map(f64::from)) > 1.0);
    let rest = puts.iter().find(|w| w.pos == last.pos).unwrap().done;
    assert!((release - rest) as f64 / log.ticks_per_s > 0.05);
}

const RUNNER: &str = env!("CARGO_BIN_EXE_meridian-runner");

/// A session with the real window in its real process, but hidden. The person
/// gets the process id.
fn record_with_window(t: &Test, person: impl FnOnce(&Person, u32) + Send) -> Flown {
    let pid = Arc::new(AtomicU32::new(0));
    let theirs = pid.clone();
    let open = move |game| -> Result<Box<dyn Cockpit>, String> {
        let window = WindowProcess::open(Path::new(RUNNER), game, false)?;
        theirs.store(window.pid(), SeqCst);
        Ok(Box::new(window))
    };
    record_in(t, Arc::default(), &open, |p| {
        p.wait_for("ready");
        person(p, pid.load(SeqCst));
    })
}

fn window_of(pid: u32) -> HWND {
    let class = windows_sys::core::w!("meridian-runner recorder");
    let mut last = std::ptr::null_mut();
    // SAFETY: plain queries.
    unsafe {
        loop {
            last = FindWindowExW(std::ptr::null_mut(), last, class, std::ptr::null());
            assert!(!last.is_null(), "the window is not there");
            let mut of = 0;
            GetWindowThreadProcessId(last, &mut of);
            if of == pid {
                return last;
            }
        }
    }
}

fn send(window: HWND, message: u32, key: u8) {
    // SAFETY: a message without pointers.
    unsafe { SendMessageW(window, message, key.into(), 1) };
}

/// Ends the window's process at once, as a crash does.
fn kill(pid: u32) {
    // SAFETY: a process that this test has started.
    unsafe {
        let p = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert_ne!(TerminateProcess(p, 0xC000_041D), 0);
        CloseHandle(p);
    }
}

/// Stops every thread of the window's process, as Windows does for a while
/// when a program has crashed.
fn freeze(pid: u32) {
    // SAFETY: threads of a process that this test has started.
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        let mut e: THREADENTRY32 = std::mem::zeroed();
        e.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(all, &mut e);
        while more != 0 {
            if e.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, e.th32ThreadID);
                assert_ne!(SuspendThread(thread), u32::MAX);
                CloseHandle(thread);
            }
            more = Thread32Next(all, &mut e);
        }
        CloseHandle(all);
    }
}

/// The keys go the whole way: window, its process, runner, DLL, camera.
#[test]
fn keys_in_the_window_move_the_camera() {
    let t = Test::new("window", &[]);
    let f = record_with_window(&t, |p, pid| {
        let window = window_of(pid);
        send(window, WM_KEYDOWN, b'W');
        std::thread::sleep(Duration::from_millis(300));
        // That was without the focus, so nothing has moved until here.
        send(window, WM_SETFOCUS, 0);
        send(window, WM_KEYDOWN, b'R');
        p.wait_for("recording");
        send(window, WM_KEYDOWN, b'E');
        std::thread::sleep(Duration::from_millis(1300));
        send(window, WM_KEYUP, b'E');
        send(window, WM_KEYUP, b'R');
        send(window, WM_KEYDOWN, b'R');
        p.wait_for("recorded");
        p.say("save");
        p.wait_for("saved");
        // Escape.
        send(window, WM_KEYDOWN, 0x1b);
    });
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    let saved = std::fs::read_to_string(routes(&t).join("by-hand.json")).unwrap();
    let path = Route::parse(&saved).unwrap().path;
    let (a, b) = (path.pose(0.0).pos, path.pose(99.0).pos);
    assert!(b[2] - a[2] > 3.0 && (a[0], a[1]) == (b[0], b[1]), "{a:?} {b:?}");
}

/// The window's process crashes during a recording. The commands are still
/// answered, the recording can be saved, and everything ends in order.
#[test]
fn a_window_that_crashes_does_not_take_the_run_with_it() {
    let t = Test::new("window-crash", &[]);
    let f = record_with_window(&t, |p, pid| {
        p.say("record");
        std::thread::sleep(Duration::from_millis(1400));
        kill(pid);
        let end = p.wait_for("recorded");
        assert_eq!(end["text"], "the recording ends here and can still be saved");
        p.refused("record", "save or discard it");
        p.say("save");
        p.wait_for("saved");
    });
    f.ends(1, Status::Failed, "the recorder's window failed: its process ended with exit code");
    f.ends(1, Status::Failed, "0xc000041d");
    f.all_given_back();
    f.says(&["the recorder's window failed", "refused: record", "saved: ", "asking the game to"]);
    assert_eq!(files(&routes(&t)), ["by-hand.csv", "by-hand.json"]);
}

/// The window's process only stands still. The camera stands, the commands
/// are answered at once, and after 5 s the run ends in order.
#[test]
fn a_window_that_hangs_does_not_take_the_run_with_it() {
    let t = Test::new("window-hang", &[]);
    let f = record_with_window(&t, |p, pid| {
        send(window_of(pid), WM_SETFOCUS, 0);
        send(window_of(pid), WM_KEYDOWN, b'W');
        std::thread::sleep(Duration::from_millis(500));
        freeze(pid);
        std::thread::sleep(Duration::from_millis(1000));
        let asked = Instant::now();
        p.refused("save", "there is no recording to save");
        assert!(asked.elapsed() < Duration::from_secs(1));
    });
    f.ends(1, Status::Failed, "the recorder's window failed: it has not answered for 5 s");
    f.all_given_back();
    let log = f.log();
    let puts: Vec<_> = log.frames.iter().filter_map(|f| f.write).collect();
    let last = puts.last().unwrap();
    assert!(distance(puts[0].pos.map(f64::from), last.pos.map(f64::from)) > 1.0);
    let rest = puts.iter().find(|w| w.pos == last.pos).unwrap().done;
    assert!((log.release.unwrap() - rest) as f64 / log.ticks_per_s > 1.0, "it did not stand");
}

/// A window that never opens: there is no `ready`, and the game is closed.
#[test]
fn without_a_window_there_is_no_ready() {
    let t = Test::new("window-none", &[]);
    let open = |game| -> Result<Box<dyn Cockpit>, String> {
        let nothing = Path::new("no-such-program.exe");
        Ok(Box::new(WindowProcess::open(nothing, game, false)?))
    };
    let f = record_in(&t, Arc::default(), &open, |_| {});
    f.ends(1, Status::Failed, "the recorder's window failed: its process did not start");
    f.all_given_back();
    assert!(!f.phases().contains(&"ready"));
}

/// Nobody saves a recording after the window has failed.
#[test]
fn a_failed_window_does_not_wait_forever() {
    let t = Test::new("window-wait", &[]);
    let f = record(&t, |p| {
        p.wait_for("ready");
        p.say("record");
        p.told("1 s", |l| l["seconds"].as_f64() >= Some(1.0));
        std::thread::sleep(Duration::from_millis(200));
        *p.seat.failed.lock().unwrap() = Some("made by a test".into());
        p.wait_for("recorded");
    });
    f.ends(1, Status::Failed, "the recorder's window failed: made by a test");
    f.all_given_back();
    assert!(f.report.last_text().ends_with("was not saved and is lost"));
}

/// The caller stops before the camera can be flown.
#[test]
fn a_stop_while_the_game_loads_is_a_stop() {
    let t = Test::new("record-early", &["enter=99"]);
    let f = record(&t, |p| {
        p.wait_for("starting");
        t.stop.store(true, SeqCst);
    });
    f.ends(3, Status::Stopped, "stopped by the caller");
    assert_eq!(f.report.routes, Some(vec![]));
}

/// The program refuses a bad name and one that is there already, before
/// anything is started.
#[test]
fn a_name_that_cant_be_used_is_refused() {
    let t = Test::new("record-refused", &[]);
    let folder = routes(&t);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("there.json"), "mine").unwrap();
    for (n, name, why) in [(1, "a?b", "file name"), (2, "There", "is never replaced")] {
        let out = t.out.join(n.to_string());
        let line = "--build none.exe --game none.exe --console series-s --prefix VICTORY_ \
                    --cache none --data none";
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_meridian-runner"));
        c.args(["--record-route", name]).arg("--routes").arg(&folder).arg("--out").arg(&out);
        let done = c.args(line.split_whitespace()).output().unwrap();
        assert_eq!(done.status.code(), Some(2));
        let result = std::fs::read_to_string(out.join("result.json")).unwrap();
        let result: Value = serde_json::from_str(&result).unwrap();
        assert_eq!((&result["kind"], &result["status"]), (&"recording".into(), &"failed".into()));
        assert!(result["reason"].as_str().unwrap().contains(why), "{result}");
        assert_eq!(result["routes"], serde_json::json!([]));
    }
    assert_eq!(std::fs::read_to_string(folder.join("there.json")).unwrap(), "mine");
}
