// SPDX-License-Identifier: GPL-3.0-only
//! A recording without any window, file or game: the commands, the states,
//! the limits, the samples, the names and the text of the two files.

use std::fmt::Write as _;

use crate::route::{Light, Pose, Route, Sample, between};
use crate::shared::Shown;

/// A recording has at least and at most so many seconds.
pub const LIMITS_S: (f64, f64) = (5.0, 600.0);
pub const SAMPLES_PER_S: usize = 10;
/// Room for the ending and the folder in a Windows path.
const MAX_NAME: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Record,
    End,
    /// Without a name: the one of the command line.
    Save(Option<String>),
    Discard,
    /// The key R: starts or ends a recording.
    Toggle,
    /// The key Escape, or the window's close button. On stdin `stop` is no
    /// command of the recorder: it also counts while the game loads.
    Stop,
}

impl Command {
    /// One line from stdin.
    pub fn parse(line: &str) -> Result<Command, String> {
        let line = line.trim();
        match line.split_once(char::is_whitespace) {
            None => match line {
                "record" => Ok(Command::Record),
                "end" => Ok(Command::End),
                "save" => Ok(Command::Save(None)),
                "discard" => Ok(Command::Discard),
                _ => Err(format!("unknown command {line:?}")),
            },
            Some(("save", name)) => Ok(Command::Save(Some(name.trim().into()))),
            Some(_) => Err(format!("unknown command {line:?}")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Recording,
    /// Ended, and not saved yet.
    Recorded,
    Saved,
}

impl State {
    /// The phase for the caller.
    pub fn phase(self) -> &'static str {
        match self {
            State::Ready => "ready",
            State::Recording => "recording",
            State::Recorded => "recorded",
            State::Saved => "saved",
        }
    }
}

/// Every method that refuses changes nothing.
pub struct Recorder {
    state: State,
    limits_s: (f64, f64),
    ticks_per_s: f64,
    /// The first frame of the recording and the last one so far.
    first: i64,
    last: Option<(f64, Pose)>,
    samples: Vec<Sample>,
}

impl Recorder {
    pub fn new(limits_s: (f64, f64), ticks_per_s: i64) -> Recorder {
        Recorder {
            state: State::Ready,
            limits_s,
            ticks_per_s: ticks_per_s as f64,
            first: 0,
            last: None,
            samples: vec![],
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The length of what is recorded.
    pub fn seconds(&self) -> f64 {
        self.samples.last().map_or(0.0, |s| s.t)
    }

    /// The seconds that are lost if the program ends now.
    pub fn unsaved(&self) -> Option<f64> {
        matches!(self.state, State::Recording | State::Recorded).then(|| self.seconds())
    }

    pub fn begin(&mut self) -> Result<(), String> {
        match self.state {
            State::Recording => Err("a recording runs already".into()),
            State::Recorded => Err("the last recording is not saved: save or discard it".into()),
            State::Ready | State::Saved => {
                self.samples.clear();
                self.last = None;
                self.state = State::Recording;
                Ok(())
            }
        }
    }

    pub fn end(&mut self) -> Result<(), String> {
        if self.state != State::Recording {
            return Err("no recording runs".into());
        }
        let (least, has) = (self.limits_s.0, self.seconds());
        if has < least {
            return Err(format!(
                "a recording has at least {least} s, this one has {has:.1} s and goes on"
            ));
        }
        self.state = State::Recorded;
        Ok(())
    }

    pub fn discard(&mut self) -> Result<(), String> {
        if self.unsaved().is_none() {
            return Err("there is no recording to discard".into());
        }
        self.samples.clear();
        self.state = State::Ready;
        Ok(())
    }

    /// What a save has to write. [`Recorder::saved`] is called after that.
    pub fn to_save(&self) -> Result<&[Sample], String> {
        match self.state {
            State::Recorded => Ok(&self.samples),
            State::Recording => Err("the recording still runs: end it first".into()),
            State::Ready | State::Saved => Err("there is no recording to save".into()),
        }
    }

    pub fn saved(&mut self) {
        self.state = State::Saved;
    }

    /// One shown frame. The samples lie on whole tenths of a second between
    /// the frames. Answers with the reason if this frame ends the recording.
    pub fn see(&mut self, frame: &Shown) -> Option<&'static str> {
        if self.state != State::Recording {
            return None;
        }
        if !frame.ours {
            // What comes now is not the person's flight any more.
            if self.end().is_err() {
                self.samples.clear();
                self.state = State::Ready;
                return Some("the game took the camera, and the recording was too short to keep");
            }
            return Some("the game took the camera, and the recording ends before that");
        }
        let pose = frame.pose();
        let Some((before_s, before)) = &self.last else {
            self.first = frame.at;
            self.samples.push(sample(0, &pose));
            self.last = Some((0.0, pose));
            return None;
        };
        let at_s = (frame.at - self.first) as f64 / self.ticks_per_s;
        if at_s <= *before_s {
            // The same put is shown twice.
            return None;
        }
        let most = (self.limits_s.1 * SAMPLES_PER_S as f64) as usize;
        while self.samples.len() <= most {
            let next = self.samples.len();
            let t = next as f64 / SAMPLES_PER_S as f64;
            if t > at_s {
                break;
            }
            let part = (t - before_s) / (at_s - before_s);
            self.samples.push(sample(next, &between(before, &pose, part)));
        }
        self.last = Some((at_s, pose));
        if self.samples.len() > most {
            self.state = State::Recorded;
            return Some("the longest time is reached");
        }
        None
    }
}

/// Tenths of a millimetre and of a thousandth of a degree are enough.
fn sample(number: usize, p: &Pose) -> Sample {
    let short = |v: f64| (v * 1e4).round() / 1e4;
    let [x, y, z] = p.pos.map(short);
    let t = number as f64 / SAMPLES_PER_S as f64;
    Sample { t, x, y, z, yaw: short(p.yaw), pitch: short(p.pitch) }
}

/// Can this be the name of a file on Windows?
pub fn check_name(name: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("{name:?} can't be a file name: {why}"));
    if name.trim().is_empty() {
        return refuse("it is empty");
    }
    if name.chars().count() > MAX_NAME {
        return refuse(&format!("it has more than {MAX_NAME} characters"));
    }
    if let Some(c) = name.chars().find(|c| c.is_control() || "<>:\"/\\|?*".contains(*c)) {
        return refuse(&format!("Windows does not allow {c:?} there"));
    }
    if name.starts_with(' ') || name.ends_with([' ', '.']) {
        return refuse("it begins or ends with a space, or ends with a dot");
    }
    // Windows keeps these for devices, whatever comes behind a dot.
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_uppercase();
    let numbered = |of: &str| {
        let rest = stem.strip_prefix(of).unwrap_or("");
        rest.chars().count() == 1 && rest.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c))
    };
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
        || numbered("COM")
        || numbered("LPT")
    {
        return refuse("Windows keeps it for a device");
    }
    Ok(())
}

/// The route file and the table with the same samples. `when` is a date and a
/// time. The route is read back here, so that a file that can't be flown is
/// never written.
pub fn files(
    name: &str,
    light: &Light,
    when: &str,
    samples: &[Sample],
) -> Result<(String, String), String> {
    let text = |v: &str| serde_json::to_string(v).map_err(|e| e.to_string());
    let origin = format!(
        "Recorded by hand: a person flew the camera with meridian-runner {} on {when}.",
        env!("CARGO_PKG_VERSION")
    );
    let mut json = format!(
        "{{\n  \"schema\": 1,\n  \"name\": {},\n  \"origin\": {},\n  \"time_of_day\": {},\n  \
         \"weather\": {},\n  \"fov_deg\": null,\n  \"samples\": [\n",
        text(name)?,
        text(&origin)?,
        text(&light.time_of_day)?,
        text(&light.weather)?
    );
    let mut csv = String::from("t,x,y,z,yaw,pitch\n");
    for (i, Sample { t, x, y, z, yaw, pitch }) in samples.iter().enumerate() {
        let comma = if i + 1 < samples.len() { "," } else { "" };
        let _ = writeln!(
            json,
            "    {{\"t\": {t}, \"x\": {x}, \"y\": {y}, \"z\": {z}, \"yaw\": {yaw}, \"pitch\": \
             {pitch}}}{comma}"
        );
        let _ = writeln!(csv, "{t},{x},{y},{z},{yaw},{pitch}");
    }
    json += "  ]\n}\n";
    let back = Route::parse(&json).map_err(|e| format!("the recording can't be flown: {e}"))?;
    if back.path.samples() != samples {
        return Err("the recording is not the same after it was read back".into());
    }
    Ok((json, csv))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: (f64, f64) = (5.0, 600.0);

    /// A camera that moves 1 m/s along X and turns 20 degrees a second, seen
    /// at `ms`. The ticks are ms.
    fn frame(ms: i64) -> Shown {
        let s = ms as f64 / 1000.0;
        let yaw = crate::route::wrap_deg(170.0 + s * 20.0) as f32;
        Shown { at: ms, pos: [s as f32, 20.0, 5.0], pitch: -3.0, yaw, ours: true }
    }

    fn fly(r: &mut Recorder, from_ms: i64, to_ms: i64) -> Option<&'static str> {
        (from_ms..to_ms).step_by(16).find_map(|ms| r.see(&frame(ms)))
    }

    fn recorded(seconds: i64) -> Recorder {
        let mut r = Recorder::new(LIMITS, 1000);
        r.begin().unwrap();
        assert_eq!(fly(&mut r, 5000, 5000 + seconds * 1000 + 20), None);
        r.end().unwrap();
        r
    }

    #[test]
    fn commands_are_read_from_lines() {
        for (line, wanted) in [
            ("record", Command::Record),
            (" end \r", Command::End),
            ("save", Command::Save(None)),
            ("save  night drive ", Command::Save(Some("night drive".into()))),
            ("discard", Command::Discard),
        ] {
            assert_eq!(Command::parse(line), Ok(wanted), "{line:?}");
        }
        for line in ["halt", "record now", "Record", "savee x"] {
            assert!(Command::parse(line).unwrap_err().contains("unknown command"), "{line:?}");
        }
    }

    #[test]
    fn samples_lie_on_tenths_of_a_second_between_the_frames() {
        let mut r = recorded(6);
        assert_eq!((r.state(), r.seconds(), r.unsaved()), (State::Recorded, 6.0, Some(6.0)));
        let samples = r.to_save().unwrap();
        assert_eq!(samples.len(), 61);
        for (i, s) in samples.iter().enumerate() {
            assert_eq!(s.t, i as f64 / 10.0);
            // The recording begins with the first frame, at 5 s.
            let at = 5.0 + s.t;
            assert!((s.x - at).abs() < 1e-3 && (s.y, s.z, s.pitch) == (20.0, 5.0, -3.0));
            let yaw = 170.0 + at * 20.0;
            assert!(crate::route::turn_between(s.yaw, yaw) < 0.01, "{s:?}");
        }
        r.saved();
        assert_eq!((r.state(), r.unsaved()), (State::Saved, None));
        // The next one starts from nothing.
        r.begin().unwrap();
        assert_eq!((r.state(), r.seconds()), (State::Recording, 0.0));
    }

    #[test]
    fn a_frame_of_three_seconds_leaves_no_hole() {
        let mut r = Recorder::new(LIMITS, 1000);
        r.begin().unwrap();
        for ms in [0, 16, 3016, 3016, 3010, 5100] {
            assert_eq!(r.see(&frame(ms)), None);
        }
        r.end().unwrap();
        let samples = r.to_save().unwrap();
        assert_eq!((samples.len(), samples[15].t), (52, 1.5));
        assert!((samples[15].x - 1.5).abs() < 1e-3);
    }

    #[test]
    fn a_refused_command_changes_nothing() {
        let mut r = Recorder::new(LIMITS, 1000);
        // Nothing is there yet.
        assert!(r.end().is_err() && r.discard().is_err() && r.to_save().is_err());
        assert_eq!(r.state(), State::Ready);
        // While it runs.
        r.begin().unwrap();
        fly(&mut r, 0, 4000);
        assert!(r.begin().is_err() && r.to_save().is_err());
        let e = r.end().unwrap_err();
        assert!(e.contains("at least 5 s") && e.contains("3.9 s"), "{e}");
        assert_eq!((r.state(), r.seconds()), (State::Recording, 3.9));
        fly(&mut r, 4000, 5100);
        r.end().unwrap();
        // It has to be saved or discarded first.
        assert!(r.end().is_err() && r.begin().unwrap_err().contains("save or discard"));
        assert_eq!(r.to_save().unwrap().len(), 51);
        r.discard().unwrap();
        assert_eq!((r.state(), r.unsaved()), (State::Ready, None));
        // One that still runs can be discarded too.
        r.begin().unwrap();
        r.discard().unwrap();
        assert_eq!(r.state(), State::Ready);
        assert!(r.to_save().is_err());
    }

    #[test]
    fn the_longest_recording_ends_by_itself() {
        let mut r = Recorder::new(LIMITS, 1000);
        r.begin().unwrap();
        assert_eq!(fly(&mut r, 0, 700_000), Some("the longest time is reached"));
        assert_eq!((r.state(), r.seconds()), (State::Recorded, 600.0));
        assert_eq!(r.to_save().unwrap().len(), 6001);
    }

    #[test]
    fn a_camera_that_the_game_takes_ends_the_recording() {
        let lost = Shown { ours: false, ..frame(9000) };
        let mut r = Recorder::new(LIMITS, 1000);
        assert_eq!(r.see(&lost), None);
        r.begin().unwrap();
        fly(&mut r, 0, 8000);
        assert!(r.see(&lost).unwrap().contains("ends before that"));
        assert_eq!((r.state(), r.seconds()), (State::Recorded, 7.9));
        r.discard().unwrap();
        r.begin().unwrap();
        fly(&mut r, 0, 2000);
        assert!(r.see(&lost).unwrap().contains("too short"));
        assert_eq!((r.state(), r.unsaved()), (State::Ready, None));
    }

    #[test]
    fn names_that_windows_does_not_allow_are_refused() {
        for name in ["station", "Night drive 2", "a.b", "Straße", "COM10", "console", "comet"] {
            assert_eq!(check_name(name), Ok(()), "{name}");
        }
        let long = "x".repeat(101);
        for name in [
            "", " ", "a/b", "a\\b", "..", "a.", "a ", " a", "a:b", "a*", "a?", "\"a\"", "<a>",
            "a|b", "a\tb", "con", "NUL.txt", "Com1", "lpt9.x", "aux .y", "COM¹", &long,
        ] {
            assert!(check_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn a_route_file_can_be_read_by_a_flight() {
        let r = recorded(5);
        let light = Light::parse("06:30", "0x36a83d84").unwrap();
        let (json, csv) =
            files("a \"b\"", &light, "2026-12-24 12:00 UTC", r.to_save().unwrap()).unwrap();
        let route = Route::parse(&json).unwrap();
        assert_eq!((route.name.as_str(), route.fov_deg), ("a \"b\"", None));
        assert_eq!((&route.light, route.path.samples()), (&light, r.to_save().unwrap()));
        assert!(route.origin.contains("by hand") && route.origin.contains("2026-12-24 12:00 UTC"));
        // The table has the same samples.
        let rows: Vec<Vec<f64>> = csv
            .lines()
            .skip(1)
            .map(|l| l.split(',').map(|v| v.parse().unwrap()).collect())
            .collect();
        assert_eq!(csv.lines().next(), Some("t,x,y,z,yaw,pitch"));
        for (row, s) in rows.iter().zip(route.path.samples()) {
            assert_eq!(*row, [s.t, s.x, s.y, s.z, s.yaw, s.pitch]);
        }
        assert_eq!(rows.len(), 51);
        assert!(files("a", &light, "", &[]).unwrap_err().contains("can't be flown"));
    }
}
