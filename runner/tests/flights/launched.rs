// SPDX-License-Identifier: GPL-3.0-only
//! Builds whose program starts the game as a second process.

use std::path::PathBuf;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use runner_camera::starter::game::{Game, Image, Target};
use runner_camera::starter::look;
use runner_camera::starter::result::Status;
use runner_camera::title;

use crate::bench::{Test, dll, dummy, marked, nothing_runs};

fn target(t: &Test, image: Image) -> Target {
    Target { exe: dummy().into(), args: t.args(), env: vec![], image }
}

fn within_10_s(what: &str, mut done: impl FnMut() -> bool) {
    let from = Instant::now();
    while !done() {
        assert!(from.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Window, keys, DLL, capture, closing and exit code are those of the child.
#[test]
fn a_flight_through_a_launcher() {
    let mut t = Test::new("launched", &["launch=game", "enter=2", "fly=2"]);
    t.times.timing.ready_s = 3.0;
    let f = t.fly();
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    f.says(&[
        "the build has started process ",
        "the game is process ",
        "it has loaded the title, and it comes from the started process ",
        "Enter pressed (2), the game's window is in front",
        "DLL loaded",
        "PresentMon captures",
        "camera given back, entries restored",
        "the game's exit code is 0x0",
        "has ended with exit code 0x0",
        "capture: ",
    ]);
    assert!((170..190).contains(&f.report.capture.frames.unwrap()));
    // The frames are those of the child, not of the started process.
    let after = |s: &str| {
        let rest = f.notes.split_once(s).unwrap().1;
        rest.split(|c: char| !c.is_ascii_digit()).next().unwrap().to_string()
    };
    let (game, started) = (after("the game is process "), after("from the started process "));
    assert_ne!(game, started);
    let csv = std::fs::read_to_string(f.out.join("frames.csv")).unwrap();
    assert!(csv.lines().nth(1).unwrap().contains(&format!(",{game},")));
    nothing_runs(&f.out);
}

#[test]
fn a_build_that_is_the_game_itself_is_no_tree() {
    let f = Test::new("direct", &[]).fly();
    f.ends(0, Status::Ok, "");
    f.says(&["the game is the started process "]);
    assert!(!f.notes.contains("the build has started"), "{}", f.notes);
}

#[test]
fn a_launcher_that_ends_before_the_game_changes_nothing() {
    let f = Test::new("leave", &["launch=leave"]).fly();
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    nothing_runs(&f.out);
}

#[test]
fn a_child_that_crashes_or_ends_with_another_code() {
    std::thread::scope(|s| {
        s.spawn(|| {
            let f = Test::new("launched-crash", &["launch=game", "outside=240"]).fly();
            f.ends(4, Status::NotJudged, "is not in the stack");
            assert_eq!(f.report.game_exit_code, Some(0xC000_0005));
            nothing_runs(&f.out);
        });
        s.spawn(|| {
            let f = Test::new("launched-exit", &["launch=game", "exit=3"]).fly();
            f.ends(1, Status::Failed, "the game's exit code is 0x3 instead of 0");
            assert_eq!(f.report.game_exit_code, Some(3));
            nothing_runs(&f.out);
        });
    });
}

#[test]
fn a_launcher_that_starts_no_game() {
    let f = Test::new("none", &["launch=none", "exit=3"]).fly();
    f.ends(4, Status::Failed, "ended by itself with exit code 0x3");
    assert!(!f.notes.contains("DLL loaded") && !f.notes.contains("the game is "));
    nothing_runs(&f.out);
}

/// The build starts something, but nothing that has the title. No key goes to
/// it, and it is closed.
#[test]
fn a_tree_without_the_title_fails() {
    let mut t = Test::new("no-title", &["launch=game", "silent=1"]);
    t.times.world_limit_s = 2.0;
    let f = t.fly();
    f.ends(1, Status::Failed, "still missing: the title's image");
    f.ends(1, Status::Failed, "Enter was never pressed");
    assert_eq!(f.report.game_exit_code, None);
    nothing_runs(&f.out);
}

#[test]
fn a_stop_closes_the_whole_tree() {
    std::thread::scope(|s| {
        // Before it is known which process is the game.
        s.spawn(|| {
            let t = Test::new("launched-at-once", &["launch=game", "window=1000"]);
            t.stop.store(true, SeqCst);
            let f = t.fly();
            f.ends(3, Status::Stopped, "stopped by the caller");
            assert_eq!(f.report.game_exit_code, None);
            assert!(!f.notes.contains("by force"), "{}", f.notes);
            nothing_runs(&f.out);
        });
        s.spawn(|| {
            let t = Test::new("launched-stop", &["launch=game"]);
            let f = std::thread::scope(|s| {
                s.spawn(|| {
                    // In the middle of the route.
                    let from = Instant::now();
                    let on_route = || {
                        let log = std::fs::read_to_string(t.out.join("camera.log"));
                        log.unwrap_or_default().contains("\nP 4 ")
                    };
                    while !on_route() && from.elapsed() < Duration::from_secs(30) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    t.stop.store(true, SeqCst);
                });
                t.fly()
            });
            f.ends(3, Status::Stopped, "stopped by the caller");
            f.all_given_back();
            nothing_runs(&f.out);
        });
    });
}

/// Another process of the tree is not taken for the game, and does not stay.
#[test]
fn other_processes_of_the_build_do_not_stay_behind() {
    std::thread::scope(|s| {
        s.spawn(|| {
            let f = Test::new("helper", &["launch=helper"]).fly();
            f.ends(0, Status::Ok, "");
            f.all_given_back();
            f.says(&["(helper.exe) still runs and is ended by force"]);
            nothing_runs(&f.out);
        });
        s.spawn(|| {
            let f = Test::new("again", &["launch=again"]).fly();
            f.ends(1, Status::Failed, "the build started the game again as process ");
            nothing_runs(&f.out);
        });
        // The game does not close when it is asked.
        s.spawn(|| {
            let mut t = Test::new("deaf-child", &["launch=game", "deaf=1"]);
            t.times.close_limit_s = 1.0;
            let f = t.fly();
            f.ends(1, Status::Failed, "The runner ends it by force");
            nothing_runs(&f.out);
        });
    });
}

/// The way of a real run: a module with the hash of the title in its name and
/// the right PE timestamp.
#[test]
fn the_module_of_the_title_decides() {
    let mut t = Test::new("module", &["launch=helper"]);
    let mut image = std::fs::read(dll()).unwrap();
    let pe = u32::from_le_bytes(image[0x3c..0x40].try_into().unwrap()) as usize;
    image[pe + 8..pe + 12].copy_from_slice(&title::PE_TIMESTAMP.to_le_bytes());
    let file = t.out.join(format!("image-{}.dll", &title::EXE_BLAKE3[..16]));
    std::fs::write(&file, image).unwrap();
    t.options.push(format!("load={}", file.display()).leak());
    let mut game = Game::start(&target(&t, Image::Module), &t.out).unwrap();
    let started = game.pid;
    let mut found = None;
    within_10_s("no image", || {
        game.look_around();
        found = look::find_game(&mut game, Image::Module, "").unwrap();
        found.is_some()
    });
    // The dummy's private image is no module, and does not count beside one.
    assert!(found.unwrap().name.starts_with("image-"));
    assert!(game.is_tree() && game.pid != started && game.name() == "dummy.exe");
    drop(game);
    nothing_runs(&t.out);
}

/// The way of XEL: a compile stage that only its count shows, and then the
/// title in private memory of a child.
#[test]
fn a_private_image_after_a_shader_preparation() {
    std::thread::scope(|s| {
        for (name, options) in [
            ("private-child", &["launch=game", "prepare=3000", "enter=1"][..]),
            // Here the window of the preparation could get a key.
            ("private-own", &["prepare=3000", "enter=1"]),
        ] {
            s.spawn(move || {
                let mut t = Test::new(name, options);
                t.image = Image::Module;
                t.times.world_limit_s = 2.5;
                let f = t.fly();
                f.ends(0, Status::Ok, "");
                f.all_given_back();
                f.says(&[
                    "compiling shaders (0 min since start)",
                    "the game is ",
                    "Enter pressed (1)",
                    "image game_scarlett_master.exe at 0x",
                    "camera given back, entries restored",
                ]);
                nothing_runs(&f.out);
            });
        }
    });
}

#[test]
fn a_shader_preparation_that_stands_still_fails() {
    let mut t = Test::new("stuck", &["launch=game", "prepare=60000", "stuck=1"]);
    t.image = Image::Module;
    t.times.world_limit_s = 2.0;
    t.times.close_limit_s = 1.0;
    let f = t.fly();
    f.ends(1, Status::Failed, "of non-compiling time; still missing: the title's image");
    f.ends(1, Status::Failed, "shader preparation stands at 100 of 500 records");
    f.ends(1, Status::Failed, "Enter was never pressed");
    nothing_runs(&f.out);
}

#[test]
fn a_private_image_must_fit_and_be_the_only_one() {
    let find = |name: &'static str, options: &[&'static str]| {
        let t = Test::new(name, options);
        let mut game = Game::start(&target(&t, Image::Module), &t.out).unwrap();
        // Each game prints this once its image is there.
        let games = if options.contains(&"launch=twins") { 2 } else { 1 };
        within_10_s("no game", || {
            game.look_around();
            let printed = std::fs::read_to_string(t.out.join("game-stdout.txt")).unwrap();
            printed.matches("image ").count() == games && game.members().len() == games + 1
        });
        assert_eq!(look::find_game(&mut game, Image::Module, ""), Ok(None));
        let found = look::find_private(&mut game);
        let is_child = game.is_tree() && game.pid != game.members()[0].pid;
        drop(game);
        nothing_runs(&t.out);
        found.map(|image| image.map(|i| (i.size, is_child)))
    };
    let size = u64::from(title::IMAGE_SIZE);
    assert_eq!(find("fits", &["launch=game"]), Ok(Some((size, true))));
    assert_eq!(find("other-stamp", &["launch=game", "image=stamp"]), Ok(None));
    assert_eq!(find("other-size", &["launch=game", "image=size"]), Ok(None));
    for (name, options) in
        [("two", &["launch=game", "image=twice"][..]), ("twins", &["launch=twins"])]
    {
        let why = find(name, options).unwrap_err();
        assert!(why.starts_with("more than one private image of the title: process "), "{why}");
    }
}

const KILLED: &str = "MERIDIAN_RUNNER_TEST_KILLED";

/// Not a test of its own: the runner that the next test kills. It holds a
/// tree, and knows its game or not.
#[test]
fn a_runner_to_be_killed() {
    let Some(out) = std::env::var_os(KILLED).map(PathBuf::from) else { return };
    let mut t = Test::new("inner", &["launch=game"]);
    t.out = out;
    let mut game = Game::start(&target(&t, Image::Printed), &t.out).unwrap();
    let unknown = t.out.display().to_string().contains("unknown");
    within_10_s("no game", || {
        game.look_around();
        let printed = std::fs::read_to_string(t.out.join("game-stdout.txt")).unwrap();
        printed.contains("image ")
            && (unknown || look::find_game(&mut game, Image::Printed, &printed).unwrap().is_some())
    });
    std::fs::write(t.out.join("holds"), "").unwrap();
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn a_killed_runner_leaves_no_process_of_a_tree() {
    for name in ["killed-known", "killed-unknown"] {
        let out = Test::new(name, &[]).out;
        let mut runner = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "launched::a_runner_to_be_killed"])
            .env(KILLED, &out)
            .spawn()
            .unwrap();
        within_10_s("no tree", || out.join("holds").exists());
        assert!(marked(&out));
        runner.kill().unwrap();
        runner.wait().unwrap();
        nothing_runs(&out);
    }
}
