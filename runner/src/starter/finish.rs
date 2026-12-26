// SPDX-License-Identifier: GPL-3.0-only
//! The end of a flight: close the game, look for a crash, judge the camera and
//! work out the statistics.

use std::path::Path;
use std::time::{Duration, Instant};

use super::evidence::{self, Blame};
use super::game::{self, Section};
use super::result::{Camera, Report, Status, ZoneCapture};
use super::run::{FRAMES_CSV, Run, Stop, Task, zone_asked};
use crate::flight::{Phase, Plan};
use crate::frames;
use crate::judge::{self, Asked};
use crate::route::Route;
use crate::track::Track;

const ACCESS_VIOLATION: u32 = 0xC000_0005;
/// After the game's end, the build's other processes end within this time.
const OTHERS_END: Duration = Duration::from_secs(10);

impl Run<'_> {
    /// Closes the game if it still runs, collects the evidence and judges.
    pub(super) fn finish(mut self, done: Result<(), Stop>, report: &mut Report) -> i32 {
        let (mut failed, mut stopped, mut exit) = (vec![], false, None);
        if let Some(routes) = &mut report.routes {
            *routes = std::mem::take(&mut self.saved);
        }
        report.lost_s = self.lost_s;
        match done {
            Ok(()) => {}
            Err(Stop::Failed(e)) => failed.push(e),
            Err(Stop::Asked) => stopped = true,
            Err(Stop::Ended(code)) => exit = Some(code),
        }
        failed.extend(self.end_capture().err());
        let by_itself = exit.is_some();
        if exit.is_none() {
            match self.close() {
                Ok(code) => exit = Some(code),
                Err(e) => failed.push(e),
            }
        }
        // Without a known game process its exit code is not known either.
        let unclear = self.game.is_unclear();
        report.game_exit_code = exit.filter(|_| !unclear);
        if let Some(code) = exit {
            let (who, whose) = if unclear {
                ("the build, of which no process was seen with the title,", "the build's")
            } else {
                ("the game", "the game's")
            };
            self.note(&format!("{whose} exit code is {code:#x}"));
            if by_itself {
                failed.push(format!("{who} ended by itself with exit code {code:#x}"));
            } else if code != 0 {
                failed.push(format!("{whose} exit code is {code:#x} instead of 0"));
            }
        }
        if self.game.is_tree() {
            failed.extend(self.leave_tree(exit.is_some()).err());
        } else {
            failed.extend(self.game.let_go().err());
            if exit.is_some() {
                failed.extend(self.no_second_process().err());
            }
        }

        let (crash, more) = self.evidence(exit);
        failed.extend(more);
        if self.dll.is_some() {
            let judged = match &self.job.task {
                Task::Fly { route, .. } if !stopped => self.judge(route, report),
                Task::Track { track, .. } => self.judge_track(track, report, stopped),
                Task::Record(_) if !stopped => self.judge_recording(),
                _ => Ok(vec![]),
            };
            match judged {
                Ok(more) => failed.extend(more),
                Err(e) => failed.push(e),
            }
        }
        // The first one is the reason; the report has all of them.
        failed.iter().for_each(|f| self.note(&format!("failed: {f}")));
        let first = failed.into_iter().next();
        let (status, reason, code) = match (crash, stopped, first) {
            (Some(crash), ..) => (Status::NotJudged, Some(crash), 4),
            (None, _, why) if by_itself => (Status::Failed, why, 4),
            (None, true, why) => {
                let and = why.map_or(String::new(), |w| format!("; {w}"));
                (Status::Stopped, Some(format!("stopped by the caller{and}")), 3)
            }
            (None, false, Some(why)) => (Status::Failed, Some(why), 1),
            (None, false, None) => (Status::Ok, None, 0),
        };
        (report.status, report.reason) = (status, reason);
        code
    }

    /// What is known about an access violation: the reason if the game had an
    /// unhandled one, and further failed checks.
    fn evidence(&mut self, exit: Option<u32>) -> (Option<String>, Vec<String>) {
        let mut failed = vec![];
        let read = |name: &str| {
            let bytes = std::fs::read(self.job.out.join(name)).unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let printed = read(game::STDERR) + &read(game::STDOUT);
        let shared = self.section.as_ref().map(Section::shared);
        let noted =
            shared.map_or(vec![], |s| evidence::from_shared(s, self.dll.as_ref(), &self.modules));
        let reported = evidence::from_text(&printed, self.dll.as_ref());
        let windows = if exit == Some(0) && reported.is_empty() {
            Ok(String::new())
        } else {
            std::thread::sleep(Duration::from_secs_f64(self.job.times.crash_note_s));
            windows_error_report(self.game.pid, self.begun.elapsed())
        };
        match &windows {
            Ok(none) if none.is_empty() => {}
            Ok(found) => failed.push(format!("Windows error report: {found}")),
            Err(e) => self.note(&format!("Windows error reports can't be checked: {e}")),
        }
        let in_windows = |what: &str| windows.as_ref().is_ok_and(|w| w.contains(what));
        if exit == Some(ACCESS_VIOLATION) || !reported.is_empty() || in_windows("c0000005") {
            let crashes = [noted, reported].concat();
            let mut blame = Blame::of(&crashes, self.dll.is_some());
            if in_windows(game::DLL_NAME) {
                blame = Blame::Ours;
            }
            if crashes.is_empty() {
                self.note("neither the DLL nor the build left a crash address");
            }
            for line in crashes.iter().flat_map(|c| c.lines()) {
                (self.job.note)(&line);
            }
            return (Some(format!("the game ended with 0xC0000005; {}", blame.text())), failed);
        }
        // The game caught these itself; still worth a look.
        for c in &noted {
            self.note(&format!("handled by the game: access violation at {}", c.at));
        }
        if noted.iter().any(|c| c.at.starts_with(game::DLL_NAME)) {
            failed.push("an access violation inside our DLL".into());
        }
        (None, failed)
    }

    /// Asks the game to close and waits for its end. This never ends it by
    /// force; for a game that the build has started, [`Self::leave_tree`] does.
    fn close(&mut self) -> Result<u32, String> {
        self.enter("closing", "asking the game to close");
        let from = Instant::now();
        let mut asked = self.game.ask_to_close();
        while from.elapsed().as_secs_f64() < self.job.times.close_limit_s {
            if let Some(code) = self.game.ended() {
                return Ok(code);
            }
            std::thread::sleep(Duration::from_millis(50));
            self.refuse_lines();
            // Right after the start there may be no window yet, or only that of
            // a process that is not the game.
            if asked.is_err() || self.game.is_unclear() {
                asked = self.game.ask_to_close();
            }
        }
        let next = if self.game.is_tree() {
            "The runner ends it by force, with everything else that the build has started"
        } else {
            "Close it by hand; the runner does not end it by force"
        };
        Err(format!(
            "the game still runs after {} s of asking it to close ({}). {next}",
            self.job.times.close_limit_s,
            asked.err().unwrap_or("it was asked".into())
        ))
    }

    /// Nothing of a tree stays behind. After the game's own end the others get
    /// some time to end by themselves. Fails if the game was started again.
    fn leave_tree(&mut self, wait: bool) -> Result<(), String> {
        let from = Instant::now();
        while wait && self.game.runs() && from.elapsed() < OTHERS_END {
            std::thread::sleep(Duration::from_millis(100));
        }
        self.game.look_around();
        let game = self.game.name().to_string();
        let mut again = None;
        for (i, m) in self.game.members().iter().enumerate() {
            if let Some(code) = m.exit_code() {
                self.note(&format!("{} has ended with exit code {code:#x}", m.text()));
                continue;
            }
            self.note(&format!("{} still runs and is ended by force", m.text()));
            if wait && i > 0 && m.name().eq_ignore_ascii_case(&game) {
                again = Some(m.text());
            }
        }
        self.game.end_tree();
        again.map_or(Ok(()), |m| Err(format!("the build started the game again as {m}")))
    }

    /// The build did not start itself again (QFV can do that).
    fn no_second_process(&self) -> Result<(), String> {
        let exe = self.job.target.exe.file_name().unwrap_or_default().to_string_lossy();
        let from = Instant::now();
        loop {
            let ours =
                |p: &&game::Process| p.parent == self.game.pid && p.name.eq_ignore_ascii_case(&exe);
            let running = game::processes()?;
            let Some(child) = running.iter().find(ours) else { return Ok(()) };
            if from.elapsed() > OTHERS_END {
                return Err(format!(
                    "the build started itself again as process {}. Close it by hand",
                    child.pid
                ));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Judges the camera and works out the statistics. Answers with the
    /// failed checks.
    fn judge(&self, route: &Route, report: &mut Report) -> Result<Vec<String>, String> {
        let log = self.log()?;
        let v = judge::judge(
            &log,
            &Asked {
                plan: Plan::new(route.path.clone(), self.job.times.timing),
                hour: route.light.hour,
                minute: route.light.minute,
                weather: route.light.weather_hash,
                fov: route.fov_deg,
                clock_changes: route.clock_changes.clone(),
                place: None,
            },
        );
        report.camera(&v);
        v.notes.iter().for_each(|n| (self.job.note)(n));
        let mut failed = v.failed;
        // Without a whole route there is no time to measure.
        if let (Some(from), Some(to)) = (log.start_of(Phase::Route), log.start_of(Phase::Done)) {
            match self.measure(from, to) {
                Ok(s) => {
                    report.frames(&s);
                    let covered = s.seconds / route.path.seconds();
                    if covered < frames::MIN_COVERED {
                        failed.push(format!(
                            "the capture covers only {:.0} % of the route",
                            covered * 100.0
                        ));
                    }
                }
                Err(e) => failed.push(e),
            }
        }
        Ok(failed)
    }

    /// Judges every zone of a track log, measures each zone and pools all
    /// measured zones together into the top-level `capture`.
    fn judge_track(
        &self,
        track: &Track,
        report: &mut Report,
        stopped: bool,
    ) -> Result<Vec<String>, String> {
        let tlog = self.track_log()?;
        let mut failed = vec![];
        if !stopped {
            match tlog.end {
                Some(0) => {}
                None => failed.push("the log has no last line: the DLL never finished".into()),
                Some(bits) => {
                    failed.push(format!("the DLL reports: {}", crate::shared::fault::names(bits)));
                }
            }
        }
        let rows = self.read_capture();
        if let Ok(rows) = &rows {
            (self.job.note)(&format!(
                "capture: {} frames of the game, {} without a time, {} rows of other processes",
                rows.rows.len(),
                rows.without_time,
                rows.others
            ));
        }

        let mut pooled_ranges: Vec<(i64, i64)> = vec![];
        for (idx, zone) in track.zones.iter().enumerate() {
            let z_num = idx + 1;
            let runtime_fail =
                self.zone_failures.iter().find(|(i, _)| *i == idx).map(|(_, e)| e.clone());
            let started = idx < tlog.zones.len() || self.active_zone.is_some_and(|a| idx <= a);
            if !started && runtime_fail.is_none() {
                continue;
            }
            if stopped && self.active_zone == Some(idx) {
                if let Some(zr) = report.zones.as_mut().and_then(|zs| zs.get_mut(idx)) {
                    zr.status = Some(Status::Stopped);
                    zr.reason = Some("stopped by the caller".into());
                }
                continue;
            }
            let mut z_failed: Vec<String> = runtime_fail.into_iter().collect();
            let mut z_cam = Camera::default();
            let mut z_cap = ZoneCapture::default();

            if idx < tlog.zones.len() {
                let asked = zone_asked(zone, self.job.times.timing);
                let v = judge::judge_zone(&tlog, idx, &asked);
                z_cam = Camera {
                    lag_frames: v.lag,
                    max_position_error_m: v.position_m.filter(|e| e.is_finite()),
                    max_heading_error_deg: v.heading_deg.filter(|e| e.is_finite()),
                    samples: v.samples,
                };
                for n in &v.notes {
                    (self.job.note)(&format!("zone {z_num} ({}): {n}", zone.name));
                }
                z_failed.extend(v.failed);

                let zlog = &tlog.zones[idx].log;
                if let (Some(from), Some(to)) =
                    (zlog.start_of(Phase::Route), zlog.start_of(Phase::Done))
                {
                    match &rows {
                        Ok(rows) => match frames::stats(&rows.rows, from, to) {
                            Ok(s) => {
                                (self.job.note)(&format!(
                                    "zone {z_num} ({}): {} frames in {:.2} s, {:.1} fps, 1 % low \
                                     {:.1} fps, p50 {:.2} ms, p99 {:.2} ms, longest {:.2} ms",
                                    zone.name,
                                    s.frames,
                                    s.seconds,
                                    s.fps,
                                    s.low_1pct_fps,
                                    s.p50_ms,
                                    s.p99_ms,
                                    s.max_ms
                                ));
                                z_cap = ZoneCapture::from_stats(&s);
                                pooled_ranges.push((from, to));
                                let covered = s.seconds / zone.route.path.seconds();
                                if covered < frames::MIN_COVERED {
                                    z_failed.push(format!(
                                        "the capture covers only {:.0} % of the route",
                                        covered * 100.0
                                    ));
                                }
                            }
                            Err(e) => z_failed.push(e),
                        },
                        Err(e) => z_failed.push(e.clone()),
                    }
                }
            }

            let (status, reason) = match z_failed.into_iter().next() {
                None => (Status::Ok, None),
                Some(why) => {
                    failed.push(format!("zone {z_num} ({}): {why}", zone.name));
                    (Status::Failed, Some(why))
                }
            };
            if let Some(zr) = report.zones.as_mut().and_then(|zs| zs.get_mut(idx)) {
                zr.status = Some(status);
                zr.reason = reason;
                zr.camera = z_cam;
                zr.capture = z_cap;
            }
        }

        report.summarize_track_camera();
        if !pooled_ranges.is_empty()
            && let Ok(rows) = &rows
            && let Ok(s) = frames::stats_ranges(&rows.rows, &pooled_ranges)
        {
            (self.job.note)(&format!(
                "track total: {} frames in {:.2} s, {:.1} fps, 1 % low {:.1} fps, p50 {:.2} ms, \
                 p99 {:.2} ms, longest {:.2} ms",
                s.frames, s.seconds, s.fps, s.low_1pct_fps, s.p50_ms, s.p99_ms, s.max_ms
            ));
            report.frames(&s);
        }
        Ok(failed)
    }

    fn judge_recording(&self) -> Result<Vec<String>, String> {
        let v = judge::judge_recording(&self.log()?);
        v.notes.iter().for_each(|n| (self.job.note)(n));
        Ok(v.failed)
    }

    fn read_capture(&self) -> Result<frames::Rows, String> {
        let csv = std::fs::read_to_string(self.job.out.join(FRAMES_CSV)).map_err(|e| {
            format!("PresentMon's file can't be read, perhaps the game showed no frame: {e}")
        })?;
        frames::read(&csv, self.game.pid)
    }

    /// Camera and frames are on one clock: both moments and the start of each
    /// frame are values of the performance counter.
    fn measure(&self, from: i64, to: i64) -> Result<frames::Stats, String> {
        let rows = self.read_capture()?;
        (self.job.note)(&format!(
            "capture: {} frames of the game, {} without a time, {} rows of other processes",
            rows.rows.len(),
            rows.without_time,
            rows.others
        ));
        let s = frames::stats(&rows.rows, from, to)?;
        (self.job.note)(&format!(
            "route: {} frames in {:.2} s, {:.1} fps, 1 % low {:.1} fps, p50 {:.2} ms, p99 {:.2} \
             ms, longest {:.2} ms",
            s.frames, s.seconds, s.fps, s.low_1pct_fps, s.p50_ms, s.p99_ms, s.max_ms
        ));
        Ok(s)
    }
}

/// What Windows noted about a crash of process `pid` since the run began;
/// empty if nothing. The question names our own process, so no entry of
/// another program is ever read.
pub fn windows_error_report(pid: u32, since: Duration) -> Result<String, String> {
    let ms = since.as_millis() + 10_000;
    let query = format!(
        "*[System[Provider[@Name='Application Error'] and \
         TimeCreated[timediff(@SystemTime) <= {ms}]]] and \
         *[EventData[Data[@Name='ProcessId']='{pid:#x}']]"
    );
    let root = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
    let out = std::process::Command::new(Path::new(&root).join(r"System32\wevtutil.exe"))
        .args(["qe", "Application", "/f:xml", "/c:3", &format!("/q:{query}")])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let xml = String::from_utf8_lossy(&out.stdout).to_string();
    let field = |name: &str| {
        let from = xml.split_once(&format!("Name='{name}'>"))?.1;
        Some(format!("{name} {}", from.split_once('<')?.0))
    };
    let fields = ["AppName", "ModuleName", "ExceptionCode", "FaultingOffset"];
    let said: Vec<String> = fields.into_iter().filter_map(field).collect();
    Ok(match (xml.trim().is_empty(), said.is_empty()) {
        (true, _) => String::new(),
        (false, true) => "an entry that can't be read".into(),
        (false, false) => said.join(", "),
    })
}
