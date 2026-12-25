// SPDX-License-Identifier: GPL-3.0-only
//! Brings the game from its start screens into the running world: nobody is
//! at the keyboard, and the screens wait for Enter.
//!
//! In our own M3a runs, Enter every 12 s from 25 s after the start did this
//! on both builds. A key goes only to the window of the game that the runner
//! has started, and only while that window is in front. Once the world runs,
//! no key is sent any more; the DLL is loaded after that.

use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VK_CONTROL, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
};

use super::game::Game;

/// How long Enter is held. The builds look at the keyboard once per frame;
/// QFV's own scripted keys are held as long.
const HOLD: Duration = Duration::from_millis(200);
/// The scan code of Enter.
const ENTER_SCAN: u16 = 0x1c;

/// What has the user's attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Front {
    /// The game's main window is in front.
    Game,
    /// Something else is, or nothing at all (a locked screen).
    Other,
    /// The game has no visible window yet.
    NoWindow,
}

/// How far the game is, as read from its memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum World {
    /// There is no player: the start screens, or the loading before them.
    None,
    /// There is a player, but no script was seen running yet. In our probe's
    /// runs this took 1.2 s. A key would come into the loading world.
    Player,
    /// Image, player and running scripts are there.
    Runs,
}

/// Everything that decides about a key press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    /// Seconds since the game was started, now and at the last press.
    pub at_s: f64,
    pub last_s: Option<f64>,
    pub world: World,
    pub front: Front,
    /// Shift, Ctrl, Alt or a Windows key is down: Alt and Enter, for example,
    /// changes the game's window.
    pub modifier: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Send Enter now.
    Press,
    /// Ask Windows to put the game's window in front, and look again.
    BringToFront,
    /// Not now, and why.
    Wait(&'static str),
    /// Never again in this run.
    Over,
}

/// Press now or not?
pub fn decide(m: &Moment, first_s: f64, every_s: f64) -> Decision {
    if m.world == World::Runs {
        return Decision::Over;
    }
    // A clock that is not a number never presses.
    let due = m.at_s >= first_s && m.last_s.is_none_or(|last| m.at_s - last >= every_s);
    match m.front {
        _ if !due => Decision::Wait("it was not yet time for the next key press"),
        _ if m.world == World::Player => {
            Decision::Wait("there was a player already, and only its scripts were missing")
        }
        Front::NoWindow => Decision::Wait("the game had no visible window"),
        Front::Other => Decision::BringToFront,
        Front::Game if m.modifier => Decision::Wait("Shift, Ctrl, Alt or a Windows key was held"),
        Front::Game => Decision::Press,
    }
}

/// The desktop. The tests have one of their own that sends no real key.
pub trait Desktop {
    fn front(&self, game: &Game) -> Front;
    fn modifier(&self) -> bool;
    fn bring_to_front(&self, game: &Game);
    /// Presses and releases Enter.
    fn enter(&self, game: &Game) -> Result<(), String>;
}

pub struct Windows;

impl Desktop for Windows {
    fn front(&self, game: &Game) -> Front {
        match game.window() {
            None => Front::NoWindow,
            // SAFETY: no arguments.
            Some(w) if w == unsafe { GetForegroundWindow() } => Front::Game,
            Some(_) => Front::Other,
        }
    }

    fn modifier(&self) -> bool {
        let keys = [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN];
        // SAFETY: plain queries.
        keys.iter().any(|k| unsafe { GetAsyncKeyState(i32::from(*k)) } < 0)
    }

    fn bring_to_front(&self, game: &Game) {
        let Some(window) = game.window() else { return };
        // SAFETY: a window handle; both calls fail harmlessly on a dead one.
        // Windows may refuse this. Then no key is sent, and the report says so.
        unsafe {
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_RESTORE);
            }
            SetForegroundWindow(window);
        }
    }

    fn enter(&self, game: &Game) -> Result<(), String> {
        let send = |flags: u32| {
            let ki = KEYBDINPUT {
                wVk: VK_RETURN,
                wScan: ENTER_SCAN,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            };
            let input = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } };
            // SAFETY: one structure of the size that is given.
            unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) == 1 }
        };
        if !send(0) {
            return Err("Windows did not take the key".into());
        }
        // It is let go early if another window comes to the front.
        let from = Instant::now();
        while from.elapsed() < HOLD && self.front(game) == Front::Game {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !send(KEYEVENTF_KEYUP) {
            return Err("Windows did not take the release of the key".into());
        }
        Ok(())
    }
}

/// The key presses of one run.
#[derive(Default)]
pub struct Presses {
    pub count: u32,
    last_s: Option<f64>,
    /// When the game's window was last asked to the front.
    asked_s: Option<f64>,
    /// Why the last look did not end in a key press.
    held_back: Option<&'static str>,
    over: bool,
}

impl Presses {
    /// One look at `at_s` seconds after the start. Answers with a line for
    /// the report if there is one.
    pub fn look(
        &mut self,
        desktop: &dyn Desktop,
        game: &Game,
        at_s: f64,
        world: World,
        (first_s, every_s): (f64, f64),
    ) -> Option<String> {
        if self.over {
            return None;
        }
        // Both are read right here, directly before the key.
        let (modifier, front) = (desktop.modifier(), desktop.front(game));
        let m = Moment { at_s, last_s: self.last_s, world, front, modifier };
        match decide(&m, first_s, every_s) {
            Decision::Over => {
                self.over = true;
                Some(format!("the world runs: no more key presses, {} were sent", self.count))
            }
            Decision::Press => {
                let sent = desktop.enter(game);
                self.last_s = Some(at_s);
                self.count += u32::from(sent.is_ok());
                self.held_back = sent.is_err().then_some("Windows did not take the key");
                Some(match sent {
                    Ok(()) => {
                        format!("Enter pressed ({}), the game's window is in front", self.count)
                    }
                    Err(e) => format!("Enter could not be pressed: {e}"),
                })
            }
            Decision::BringToFront => {
                let first = self.held_back != Some(NOT_IN_FRONT);
                self.held_back = Some(NOT_IN_FRONT);
                // Not more often than once a second.
                if self.asked_s.is_none_or(|a| at_s - a >= 1.0) {
                    self.asked_s = Some(at_s);
                    desktop.bring_to_front(game);
                }
                first.then(|| format!("{NOT_IN_FRONT}: asking Windows to bring it there"))
            }
            Decision::Wait(why) => {
                if at_s >= first_s && self.last_s.is_none() {
                    self.held_back = Some(why);
                }
                None
            }
        }
    }

    /// For the reason of a run that never reached the world.
    pub fn text(&self) -> String {
        let count = match self.count {
            0 => "Enter was never pressed".to_string(),
            n => format!("Enter was pressed {n} times"),
        };
        self.held_back.map_or(count.clone(), |why| format!("{count}, and later not because {why}"))
    }
}

const NOT_IN_FRONT: &str = "the game's window was not in front";

#[cfg(test)]
mod tests {
    use super::*;

    const DUE: Moment = Moment {
        at_s: 30.0,
        last_s: None,
        world: World::None,
        front: Front::Game,
        modifier: false,
    };

    fn at(m: Moment) -> Decision {
        decide(&m, 25.0, 12.0)
    }

    #[test]
    fn enter_comes_from_25_s_on_every_12_s() {
        let mut pressed = vec![];
        for tenth in 0..700 {
            let at_s = f64::from(tenth) / 10.0;
            if at(Moment { at_s, last_s: pressed.last().copied(), ..DUE }) == Decision::Press {
                pressed.push(at_s);
            }
        }
        assert_eq!(pressed, [25.0, 37.0, 49.0, 61.0]);
    }

    #[test]
    fn no_key_is_sent_to_another_window() {
        assert_eq!(at(Moment { front: Front::Other, ..DUE }), Decision::BringToFront);
        assert!(matches!(at(Moment { front: Front::NoWindow, ..DUE }), Decision::Wait(_)));
        assert!(matches!(at(Moment { modifier: true, ..DUE }), Decision::Wait(_)));
        // The window is not brought to the front before a key is due either.
        let early = Moment { at_s: 24.9, front: Front::Other, ..DUE };
        assert!(matches!(at(early), Decision::Wait(_)));
        let just_now = Moment { last_s: Some(20.0), front: Front::Other, ..DUE };
        assert!(matches!(at(just_now), Decision::Wait(_)));
    }

    #[test]
    fn nothing_is_pressed_once_there_is_a_player() {
        for front in [Front::Game, Front::Other, Front::NoWindow] {
            for at_s in [0.0, 30.0, 500.0] {
                assert_eq!(at(Moment { world: World::Runs, front, at_s, ..DUE }), Decision::Over);
            }
        }
        // Not between the player and the first script either.
        assert!(matches!(at(Moment { world: World::Player, ..DUE }), Decision::Wait(_)));
        assert_ne!(at(Moment { at_s: f64::NAN, ..DUE }), Decision::Press);
        assert_eq!(at(DUE), Decision::Press);
    }

    #[test]
    fn a_run_without_the_world_says_what_was_pressed() {
        let p = Presses::default();
        assert_eq!(p.text(), "Enter was never pressed");
        let p = Presses { count: 3, held_back: Some(NOT_IN_FRONT), ..p };
        assert!(p.text().starts_with("Enter was pressed 3 times, and later not because the game"));
    }
}
