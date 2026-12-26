// SPDX-License-Identifier: GPL-3.0-only
//! The running game, read from outside, before the DLL is loaded. Nothing is
//! written into it here.

use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY};

use super::game::{Game, Image, Member, Module};
use crate::title;

/// The first digits of the title's BLAKE3 stand in the image's name.
fn is_image_name(name: &str) -> bool {
    name.to_lowercase().contains(&title::EXE_BLAKE3[..16])
}

/// The PE timestamp and image size at `base`.
fn header(game: &Member, base: u64) -> Result<(u32, u32), String> {
    let pe = base + u64::from(game.read_u32(base + 0x3c)?);
    if game.read_u32(pe)? != 0x4550 {
        return Err(format!("there is no PE header at {base:#x}"));
    }
    Ok((game.read_u32(pe + 8)?, game.read_u32(pe + 0x50)?))
}

/// The title's image in the process, or none while it is not there yet. More
/// than one image that fits is an error: we would not know which one runs.
pub fn find_image(game: &Member, how: Image, printed: &str) -> Result<Option<Module>, String> {
    if how == Image::Printed {
        // The address, and the process that has the image.
        let base = printed.lines().find_map(|l| {
            let (base, pid) = l.strip_prefix("image ")?.trim().split_once(' ')?;
            (pid.parse() == Ok(game.pid)).then(|| base.parse().ok())?
        });
        let size = title::MIN_IMAGE_SIZE as u64;
        return Ok(base.map(|base| Module { name: "dummy-image".into(), base, size }));
    }
    let mut fit = Vec::new();
    for m in game.modules()?.into_iter().filter(|m| is_image_name(&m.name)) {
        if header(game, m.base).is_ok_and(|h| h.0 == title::PE_TIMESTAMP) {
            fit.push(m);
        }
    }
    match fit.len() {
        0 | 1 => Ok(fit.pop()),
        _ => Err(format!("more than one image fits: {fit:?}")),
    }
}

/// Finds the process of the started tree that has loaded the title's image,
/// and takes it as the game from then on. The started process comes first: a
/// build that loads the title itself is its own game, whatever it starts.
pub fn find_game(game: &mut Game, how: Image, printed: &str) -> Result<Option<Module>, String> {
    let mut fit = vec![];
    for (i, member) in game.members().iter().enumerate() {
        if member.exit_code().is_some() {
            continue;
        }
        match find_image(member, how, printed) {
            Ok(Some(image)) => fit.push((i, image)),
            Err(e) if e.starts_with("more than one") => return Err(e),
            // The list can't be read while a process is still starting.
            Ok(None) | Err(_) => {}
        }
        if i == 0 && !fit.is_empty() {
            break;
        }
    }
    if fit.len() > 1 {
        let who: Vec<String> = fit.iter().map(|(i, _)| game.members()[*i].text()).collect();
        return Err(format!("more than one process has loaded the title: {}", who.join(", ")));
    }
    let Some((member, image)) = fit.pop() else { return Ok(None) };
    game.is(member)?;
    Ok(Some(image))
}

/// Finds the title in a tree in which no process has it as a module: a build
/// can map it by hand into private memory. More than one such image in the
/// whole tree is an error, as we would not know which one runs.
pub fn find_private(game: &mut Game) -> Result<Option<Module>, String> {
    let mut fit = vec![];
    for (i, member) in game.members().iter().enumerate() {
        if member.exit_code().is_some() {
            continue;
        }
        for base in member.private_blocks() {
            let size = u64::from(title::IMAGE_SIZE);
            // A copy of the header alone, or of the file, ends earlier.
            if member.read_u32(base).is_ok_and(|start| start as u16 == 0x5a4d)
                && header(member, base) == Ok((title::PE_TIMESTAMP, title::IMAGE_SIZE))
                && member.is_taken(base + size - 1)
            {
                fit.push((i, Module { name: title::EXE_NAME.into(), base, size }));
            }
        }
    }
    if fit.len() > 1 {
        let all: Vec<String> = fit
            .iter()
            .map(|(i, m)| format!("{} at {:#x}", game.members()[*i].text(), m.base))
            .collect();
        return Err(format!("more than one private image of the title: {}", all.join(", ")));
    }
    let Some((member, image)) = fit.pop() else { return Ok(None) };
    game.is(member)?;
    Ok(Some(image))
}

/// Do the four entries hold the title's script routine?
pub fn entries(game: &Game, image: &Module) -> Result<(), String> {
    let routine = image.base + title::RUN_SCRIPT as u64;
    for rva in title::ENTRIES {
        let holds = game.read_u64(image.base + rva as u64)?;
        if holds != routine {
            return Err(format!(
                "the table entry at {rva:#x} holds {holds:#x} instead of the script routine \
                 {routine:#x}"
            ));
        }
    }
    Ok(())
}

/// All checks of the image. Stops at the first that fails; every check that was
/// made goes into `said`.
pub fn look(game: &Game, image: &Module, said: &mut Vec<String>) -> Result<(), String> {
    said.push(format!("image {} at {:#x}, {:#x} bytes", image.name, image.base, image.size));
    let (timestamp, size) = header(game, image.base)?;
    if timestamp != title::PE_TIMESTAMP {
        return Err(format!("PE timestamp {timestamp} instead of {}", title::PE_TIMESTAMP));
    }
    if (size as usize) < title::MIN_IMAGE_SIZE {
        return Err(format!("the image is only {size:#x} bytes long"));
    }
    said.push(format!("PE timestamp {timestamp}: ok"));

    for c in title::USED.iter().chain(&title::CHECKED_ONLY) {
        let mut code = [0; title::NUMBER_WITHIN];
        game.read(image.base + c.rva as u64, &mut code)?;
        if !title::number_is_in(c.number, &code) {
            return Err(format!(
                "{} at {:#x}: its number {:#x} is not there",
                c.name, c.rva, c.number
            ));
        }
    }
    let count = title::USED.len() + title::CHECKED_ONLY.len();
    said.push(format!("{count} of {count} function numbers stand at their offsets: ok"));

    entries(game, image)?;
    for rva in title::ENTRIES {
        // The DLL changes data pages only.
        let protection = game.protection(image.base + rva as u64);
        if !matches!(protection, PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY) {
            return Err(format!("the page of table entry {rva:#x} has protection {protection:#x}"));
        }
    }
    said.push("4 of 4 table entries hold the script routine, on data pages: ok".into());

    // These have no number to look for. They are only written down, so that
    // two builds can be compared.
    for (name, rva) in [
        ("script routine", title::RUN_SCRIPT),
        ("new camera", title::NEW_CAMERA),
        ("lock", title::LOCK_TAKE),
        ("unlock", title::LOCK_GIVE),
    ] {
        let mut code = [0; 16];
        game.read(image.base + rva as u64, &mut code)?;
        if code.iter().all(|b| *b == code[0]) {
            return Err(format!("there is no code at {rva:#x} ({name})"));
        }
        let hex: Vec<String> = code.iter().map(|b| format!("{b:02x}")).collect();
        said.push(format!("{name} at {rva:#x} starts with {}", hex.join(" ")));
    }
    Ok(())
}

/// One look at whether the world runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct World {
    pub engine_frame: u32,
    pub player: bool,
    pub scripts: bool,
}

pub fn world(game: &Game, image: &Module) -> Result<World, String> {
    let at = |rva: usize| image.base + rva as u64;
    Ok(World {
        engine_frame: game.read_u32(at(title::ENGINE_FRAME))?,
        player: game.read_u64(at(title::PLAYER_OBJECT))? != 0,
        scripts: game.read_u32(at(title::SCRIPTS_RUN))? as u8 == 1,
    })
}

/// Counts how long the world has been running steadily.
#[derive(Default)]
pub struct Steady {
    since: Option<f64>,
    moved: f64,
    frame: u32,
    scripts: bool,
}

/// Longer than this without a new engine frame starts the count again.
const MAX_STILL_S: f64 = 0.5;

impl Steady {
    /// Whether at time `now` the world has run for `wanted` seconds: a player
    /// all the time, no long frame, and scripts seen running.
    pub fn see(&mut self, now: f64, w: World, wanted: f64) -> bool {
        if w.engine_frame != self.frame {
            self.frame = w.engine_frame;
            self.moved = now;
        }
        if !w.player || now - self.moved > MAX_STILL_S {
            *self = Steady { frame: w.engine_frame, moved: self.moved, ..Steady::default() };
            return false;
        }
        self.scripts |= w.scripts;
        now - *self.since.get_or_insert(now) >= wanted && self.scripts
    }

    /// Why the world does not count as steady; `last` is the last look.
    pub fn missing(&self, last: Option<World>, wanted: f64) -> String {
        match last {
            None => "the title's memory can't be read yet".into(),
            Some(w) if !w.player => "a player".into(),
            Some(_) if self.since.is_none() => "new engine frames".into(),
            Some(_) if !self.scripts => "running scripts".into(),
            Some(_) => format!("{wanted} s without a frame over {MAX_STILL_S} s"),
        }
    }
}

/// A stage in which the build compiles before it loads the title, and prints
/// how far it is: `Shader preparation: 23655 of 26503 records checked ...`.
#[derive(Default)]
pub struct Preparation {
    /// The start of a line whose end is not printed yet.
    rest: Vec<u8>,
    /// The last count, what it goes up to, and what is done to the records.
    last: Option<(u64, u64, String)>,
    rose_s: f64,
}

impl Preparation {
    /// Takes in what was printed since the last call.
    pub fn see(&mut self, now_s: f64, printed: &[u8]) {
        self.rest.extend(printed);
        let Some(end) = self.rest.iter().rposition(|b| *b == b'\n') else { return };
        let lines: Vec<u8> = self.rest.drain(..=end).collect();
        for new in String::from_utf8_lossy(&lines).lines().filter_map(Self::count) {
            // Another total or another verb is the next stage, with its own count.
            let rises = self
                .last
                .as_ref()
                .is_none_or(|last| new.0 > last.0 || (new.1, &new.2) != (last.1, &last.2));
            if rises {
                self.rose_s = now_s;
                self.last = Some(new);
            }
        }
    }

    fn count(line: &str) -> Option<(u64, u64, String)> {
        let mut words = line.split_once("Shader preparation: ")?.1.split_whitespace();
        let count = words.next()?.parse().ok()?;
        let total = words.next().filter(|w| *w == "of").and_then(|_| words.next())?;
        words.next().filter(|w| *w == "records")?;
        Some((count, total.parse().ok()?, words.next()?.into()))
    }

    /// There was such a stage. It may go on, also if its count stands still.
    pub fn begun(&self) -> bool {
        self.last.is_some()
    }

    /// The count has risen in the last `still_s` seconds.
    pub fn rises(&self, now_s: f64, still_s: f64) -> bool {
        self.begun() && now_s - self.rose_s < still_s
    }

    /// For the reason of a run that never reached the title.
    pub fn text(&self) -> String {
        self.last.as_ref().map_or(String::new(), |(count, total, _)| {
            format!("; the build's shader preparation stands at {count} of {total} records")
        })
    }
}

/// Tracks whether the game process is compiling shaders (using more than half
/// of all logical processors over `window_s`, or counting up in its
/// [`Preparation`]) and counts only non-compiling
/// time toward the first world-wait limit.
pub struct CompileTracker {
    cpus: usize,
    window_s: f64,
    last_t: f64,
    last_cpu: Option<f64>,
    compiling: bool,
    non_compile_s: f64,
    last_report_s: Option<f64>,
}

impl CompileTracker {
    pub fn new(cpus: usize, window_s: f64) -> CompileTracker {
        CompileTracker {
            cpus: cpus.max(1),
            window_s: window_s.max(0.05),
            last_t: 0.0,
            last_cpu: None,
            compiling: false,
            non_compile_s: 0.0,
            last_report_s: None,
        }
    }

    /// Updates the tracker with the process's cumulative CPU time in seconds,
    /// and with whether its [`Preparation`] rises.
    /// Returns whether the process currently counts as compiling shaders.
    pub fn see(&mut self, now_s: f64, cpu_s: Option<f64>, rises: bool) -> bool {
        if self.last_cpu.is_none() {
            self.last_t = now_s;
            self.last_cpu = cpu_s;
            return false;
        }
        let dt = now_s - self.last_t;
        if dt >= self.window_s {
            self.compiling = match (self.last_cpu, cpu_s) {
                (Some(prev), Some(curr)) => {
                    let frac = (curr - prev).max(0.0) / (dt * self.cpus as f64);
                    frac > 0.5
                }
                _ => false,
            } || rises;
            if !self.compiling {
                self.non_compile_s += dt;
            }
            self.last_t = now_s;
            self.last_cpu = cpu_s;
        }
        self.compiling
    }

    pub fn is_compiling(&self) -> bool {
        self.compiling
    }

    /// Non-compiling seconds elapsed so far.
    pub fn non_compile_s(&self, now_s: f64) -> f64 {
        self.non_compile_s + if self.compiling { 0.0 } else { (now_s - self.last_t).max(0.0) }
    }

    /// Returns whole minutes since start when a compiling progress line is due.
    pub fn should_report(&mut self, now_s: f64, every_s: f64) -> Option<u64> {
        if !self.compiling {
            return None;
        }
        if self.last_report_s.is_none_or(|last| now_s - last >= every_s) {
            self.last_report_s = Some(now_s);
            return Some((now_s / 60.0).floor() as u64);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_is_found_by_the_hash_in_its_name() {
        assert!(is_image_name("victory-image-b99f876b74d4a77f.dll"));
        assert!(is_image_name("larp-image-b99f876b74d4a77f.dll"));
        assert!(!is_image_name("victory-image-0123456789abcdef.dll"));
        assert!(!is_image_name("xcl_tls_4242_2_game_scarlett_master_exe.dll"));
    }

    /// When the world counts as steady: `player` and `frame` by time.
    fn steady_at(player: fn(f64) -> bool, frame: fn(f64) -> f64, scripts: bool) -> Option<f64> {
        let mut s = Steady::default();
        (0..10_000).map(|i| f64::from(i) * 0.01).find(|&t| {
            let w = World { engine_frame: frame(t) as u32, player: player(t), scripts };
            s.see(t, w, 10.0)
        })
    }

    #[test]
    fn the_world_must_run_for_10_s_without_a_break() {
        let near = |a: Option<f64>, b: f64| assert!((a.unwrap() - b).abs() < 0.05, "{a:?}");
        near(steady_at(|_| true, |t| t * 60.0, true), 10.0);
        near(steady_at(|t| t > 5.0, |t| t * 60.0, true), 15.0);
        // Still for 1 s at 7 s: counted from 8 s on.
        near(steady_at(|_| true, |t| if t < 7.0 { t } else { t.max(8.0) } * 60.0, true), 18.0);
        assert_eq!(steady_at(|_| true, |_| 5.0, true), None);
        assert_eq!(steady_at(|_| true, |t| t * 60.0, false), None);
    }

    #[test]
    fn a_world_that_does_not_come_is_explained() {
        let mut s = Steady::default();
        assert!(s.missing(None, 10.0).contains("can't be read"));
        let mut see = |t: f64, w: World| {
            s.see(t, w, 10.0);
            s.missing(Some(w), 10.0)
        };
        let w = World { engine_frame: 1, player: false, scripts: false };
        assert_eq!(see(0.0, w), "a player");
        let w = World { player: true, ..w };
        assert_eq!(see(0.1, w), "running scripts");
        assert!(
            see(0.2, World { engine_frame: 2, scripts: true, ..w }).starts_with("10 s without")
        );
        assert_eq!(see(9.0, World { engine_frame: 2, ..w }), "new engine frames");
    }

    #[test]
    fn a_count_that_rises_is_compiling_and_one_that_stands_still_is_not() {
        let line = |n: u32, s: u32| {
            format!(
                "xel: Shader preparation: {n} of 26503 records checked for pipelines by 16 \
                 workers after {s} s\n"
            )
        };
        let mut p = Preparation::default();
        p.see(1.0, b"  26400/26503 (2 s)\nxel: Shader preparation: up to 16 worker processes\n");
        p.see(2.0, "xel: Shader preparation: compute pipelines done in 1161 s: 1778\n".as_bytes());
        assert!(!p.begun() && !p.rises(2.0, 30.0) && p.text().is_empty());
        // A line can come in two pieces.
        let whole = line(23141, 5);
        p.see(5.0, &whole.as_bytes()[..40]);
        assert!(!p.begun());
        p.see(6.0, &whole.as_bytes()[40..]);
        assert!(p.begun() && p.rises(35.9, 30.0) && !p.rises(36.0, 30.0));
        // The same count again is no progress.
        p.see(30.0, line(23141, 29).as_bytes());
        assert!(!p.rises(36.0, 30.0));
        p.see(40.0, line(23142, 39).as_bytes());
        assert!(p.rises(69.0, 30.0));
        assert!(p.text().ends_with("stands at 23142 of 26503 records"));
        // The next stage counts for itself.
        p.see(80.0, b"xel: Shader preparation: 12 of 26532 records processed after 80 s\n");
        assert!(p.rises(100.0, 30.0) && p.begun());

        // An idle processor: only the count tells.
        let mut c = CompileTracker::new(8, 5.0);
        c.see(0.0, Some(0.0), true);
        assert!(c.see(5.0, Some(0.0), true));
        assert!(!c.see(10.0, Some(0.0), false));
        assert!((c.non_compile_s(10.0) - 5.0).abs() < 1e-6);
    }

    #[test]
    fn compile_tracker_pauses_limit_only_when_over_half_of_cpus_are_busy() {
        let mut c = CompileTracker::new(8, 5.0);
        // First sample at t=0.
        assert!(!c.see(0.0, Some(0.0), false));
        // 5 s elapsed, 30 CPU-s used across 8 logical CPUs -> 30 / 40 = 75% > 50%.
        assert!(c.see(5.0, Some(30.0), false));
        assert_eq!(c.non_compile_s(5.0), 0.0);
        assert_eq!(c.should_report(5.0, 60.0), Some(0));
        assert_eq!(c.should_report(30.0, 60.0), None);
        // Still busy at t=65 s -> report again (1 min).
        assert!(c.see(65.0, Some(420.0), false));
        assert_eq!(c.non_compile_s(65.0), 0.0);
        assert_eq!(c.should_report(65.0, 60.0), Some(1));
        // Now idle: 5 s elapsed, only 4 CPU-s used -> 4 / 40 = 10% <= 50%.
        assert!(!c.see(70.0, Some(424.0), false));
        assert!((c.non_compile_s(70.0) - 5.0).abs() < 1e-6);
        assert!((c.non_compile_s(73.0) - 8.0).abs() < 1e-6);
        assert_eq!(c.should_report(140.0, 60.0), None);
    }
}
