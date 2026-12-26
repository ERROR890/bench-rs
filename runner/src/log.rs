// SPDX-License-Identifier: GPL-3.0-only
//! The DLL's log: one record per line, fields separated by spaces.
//!
//! ```text
//! H <version> <ticks per second> <ready s> <settle s> <steady s> <try s> <rest s> <watch s> <samples> <route s>
//! W <9 or 12 fields>                 a look while loading, see `Look::line`
//! E <hash>                           a weather that the title has
//! M <asked> <meant>                  the weather asked for, and the title's own for it
//! S <ticks> <hour> <minute> <from> <to>   clock and weather, before they are set again
//! B <fov>                            the field of view that is put
//! P <phase> <ticks>                  a phase starts
//! F <12 or 21 fields>                a frame, see `Frame::line`
//! R <ticks>                          camera, clock and weather are given back
//! U <zone> <samples> <route s> <settle s> <0|1>   start of a zone in a track
//! T <ticks> <x> <y> <z>              player landed after teleport
//! G <route s> <x> <y> <ground> <water>    heights below the camera, `-` for none
//! K <i> <j> <ground> <water> <road>      a cell of the map: `MAP_CELL_M` times i is x, times
//!                                    j is y; road is 1, 0 or `-`
//! V <zone> <bits>                    end of a zone in a track
//! Z RELEASED | NOT-RELEASED <bits>   the last line: is everything given back, and
//!                                    `shared::fault` bits, 0 if nothing went wrong
//! ```
//! The parser refuses what it does not understand: a damaged log is no pass.

use crate::flight::{Phase, Timing};
use crate::ready::Look;
use crate::shared::fault;

pub const VERSION: u32 = 2;

/// With one of these bits something was left behind in the game.
const LEFT_BEHIND: u32 = fault::NOT_GIVEN_BACK | fault::NOT_RESTORED;

/// What was put in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Write {
    pub phase: Phase,
    /// The time stamped on it: seconds since the start of `phase`.
    pub t: f64,
    pub pos: [f32; 3],
    /// Pitch, roll, yaw in degrees.
    pub rot: [f32; 3],
    /// The real clock right after the put.
    pub done: i64,
}

/// One engine frame: the camera read first, then the camera put.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub seq: u32,
    pub thread: u32,
    /// The real clock at the read.
    pub read: i64,
    pub engine_frame: u32,
    pub engine_ms: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub fov: f32,
    pub write: Option<Write>,
}

/// The title's clock, and the weathers it comes from and goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sky {
    pub at: i64,
    pub hour: u32,
    pub minute: u32,
    pub from: u32,
    pub to: u32,
}

/// What a zone with `probe_ground` finds below the camera on the route.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Probe {
    pub t: f64,
    pub x: f32,
    pub y: f32,
    pub ground: Option<f32>,
    pub water: Option<f32>,
}

/// The grid of `map_ground`.
pub const MAP_CELL_M: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapCell {
    pub cell: [i32; 2],
    pub ground: Option<f32>,
    pub water: Option<f32>,
    pub road: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Record {
    /// Before the first phase: what the title reports while we only wait.
    Look(Look),
    Weather(u32),
    Meant {
        asked: u32,
        meant: u32,
    },
    Sky(Sky),
    Fov(f32),
    Phase {
        phase: Phase,
        at: i64,
    },
    Frame(Frame),
    Release {
        at: i64,
    },
    ZoneBegin {
        index: u32,
        samples: usize,
        route_s: f64,
        settle_s: f64,
        has_place: bool,
    },
    Teleport {
        at: i64,
        pos: [f32; 3],
    },
    ZoneEnd {
        index: u32,
        bits: u32,
    },
    Probe(Probe),
    Map(MapCell),
}

impl Record {
    pub fn line(&self) -> String {
        match self {
            Record::Look(l) => l.line(),
            Record::Weather(hash) => format!("E {hash}"),
            Record::Meant { asked, meant } => format!("M {asked} {meant}"),
            Record::Sky(s) => format!("S {} {} {} {} {}", s.at, s.hour, s.minute, s.from, s.to),
            Record::Fov(fov) => format!("B {fov}"),
            Record::Phase { phase, at } => format!("P {} {at}", *phase as u32),
            Record::Frame(f) => f.line(),
            Record::Release { at } => format!("R {at}"),
            Record::ZoneBegin { index, samples, route_s, settle_s, has_place } => {
                format!("U {index} {samples} {route_s} {settle_s} {}", u32::from(*has_place))
            }
            Record::Teleport { at, pos } => format!("T {at} {}", three(*pos)),
            Record::ZoneEnd { index, bits } => format!("V {index} {bits}"),
            Record::Probe(Probe { t, x, y, ground, water }) => {
                format!("G {t} {x} {y} {} {}", or_none(*ground), or_none(*water))
            }
            Record::Map(MapCell { cell: [i, j], ground, water, road }) => {
                let road = or_none(road.map(u32::from));
                format!("K {i} {j} {} {} {road}", or_none(*ground), or_none(*water))
            }
        }
    }
}

fn or_none(v: Option<impl ToString>) -> String {
    v.map_or("-".into(), |v| v.to_string())
}

/// `{}` writes the shortest digits that read back as the same number.
fn three(v: [f32; 3]) -> String {
    format!("{} {} {}", v[0], v[1], v[2])
}

impl Look {
    /// Clock, engine frame, the camera's place, angles and field of view, and
    /// the player's place if there is a player.
    fn line(&self) -> String {
        let (at, frame) = (self.at, self.engine_frame);
        let mut line =
            format!("W {at} {frame} {} {} {}", three(self.pos), three(self.rot), self.fov);
        if let Some(p) = self.player {
            line += &format!(" {}", three(p));
        }
        line
    }
}

impl Frame {
    fn line(&self) -> String {
        let mut line = format!(
            "F {} {} {} {} {} {} {} {}",
            self.seq,
            self.thread,
            self.read,
            self.engine_frame,
            self.engine_ms,
            three(self.pos),
            three(self.rot),
            self.fov
        );
        if let Some(w) = &self.write {
            let (pos, rot) = (three(w.pos), three(w.rot));
            line += &format!(" {} {} {pos} {rot} {}", w.phase as u32, w.t, w.done);
        }
        line
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Log {
    pub ticks_per_s: f64,
    pub timing: Timing,
    /// The number of samples and the length of the route that was flown.
    pub samples: usize,
    pub route_s: f64,
    /// Everything seen before the first phase.
    pub looks: Vec<Look>,
    /// The title's own weathers.
    pub weathers: Vec<u32>,
    /// The weather asked for, and the one that is held for it.
    pub meant: Option<(u32, u32)>,
    /// The first one is what was there before the flight.
    pub skies: Vec<Sky>,
    pub fov: Option<f32>,
    pub phases: Vec<(Phase, i64)>,
    pub frames: Vec<Frame>,
    pub teleport: Option<(i64, [f32; 3])>,
    pub probes: Vec<Probe>,
    pub map: Vec<MapCell>,
    pub release: Option<i64>,
    /// The last line's bits; none if the log just ends.
    pub end: Option<u32>,
}

/// One zone parsed from a multi-zone track log.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ZoneLog {
    pub index: u32,
    pub settle_s: f64,
    pub has_place: bool,
    pub log: Log,
    pub zone_end: Option<u32>,
}

/// A multi-zone track log (`U` ... `V` sections inside `camera.log`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackLog {
    pub ticks_per_s: f64,
    pub timing: Timing,
    pub looks: Vec<Look>,
    pub weathers: Vec<u32>,
    pub zones: Vec<ZoneLog>,
    pub end: Option<u32>,
}

impl Log {
    pub fn header(ticks_per_s: i64, t: &Timing, samples: usize, route_s: f64) -> String {
        let Timing { ready_s, settle_s, steady_s, try_s, rest_s, watch_s } = t;
        format!(
            "H {VERSION} {ticks_per_s} {ready_s} {settle_s} {steady_s} {try_s} {rest_s} {watch_s} \
             {samples} {route_s}"
        )
    }

    pub fn last_line(bits: u32) -> String {
        format!("Z {} {bits}", if bits & LEFT_BEHIND == 0 { "RELEASED" } else { "NOT-RELEASED" })
    }

    pub fn parse(text: &str) -> Result<Log, String> {
        let mut log = Log::default();
        // A hard end can cut the last line short: only whole lines count.
        let whole = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
        for (n, line) in whole.lines().enumerate() {
            log.take(line, n == 0)
                .ok_or_else(|| format!("line {} of the log is damaged", n + 1))?;
        }
        if log.ticks_per_s.is_nan() || log.ticks_per_s <= 0.0 {
            return Err("the log has no header".into());
        }
        Ok(log)
    }

    /// Parses a multi-zone track log (`U` ... `V` sections).
    pub fn parse_track(text: &str) -> Result<TrackLog, String> {
        let mut track = TrackLog::default();
        let whole = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
        let mut current: Option<ZoneLog> = None;
        for (n, line) in whole.lines().enumerate() {
            let err = || format!("line {} of the log is damaged", n + 1);
            let mut words = line.split(' ');
            let kind = words.next().ok_or_else(err)?;
            let w: Vec<&str> = words.collect();
            if (n == 0) != (kind == "H") || track.end.is_some() {
                return Err(err());
            }
            match (kind, w.len()) {
                ("H", 10) => {
                    let mut tmp = Log::default();
                    tmp.take(line, true).ok_or_else(err)?;
                    track.ticks_per_s = tmp.ticks_per_s;
                    track.timing = tmp.timing;
                }
                ("W", 9 | 12) if current.is_none() && track.zones.is_empty() => {
                    let mut tmp = Log::default();
                    tmp.take(line, false).ok_or_else(err)?;
                    track.looks.extend(tmp.looks);
                }
                ("E", 1) if current.is_none() => {
                    track.weathers.push(num(&w, 0).ok_or_else(err)?);
                }
                ("U", 5) if current.is_none() => {
                    let index: u32 = num(&w, 0).ok_or_else(err)?;
                    let samples: usize = num(&w, 1).ok_or_else(err)?;
                    let route_s: f64 = num(&w, 2).ok_or_else(err)?;
                    let settle_s: f64 = num(&w, 3).ok_or_else(err)?;
                    let has_place: u32 = num(&w, 4).ok_or_else(err)?;
                    if has_place > 1 {
                        return Err(err());
                    }
                    let log = Log {
                        ticks_per_s: track.ticks_per_s,
                        timing: track.timing,
                        samples,
                        route_s,
                        weathers: track.weathers.clone(),
                        ..Log::default()
                    };
                    current = Some(ZoneLog {
                        index,
                        settle_s,
                        has_place: has_place == 1,
                        log,
                        zone_end: None,
                    });
                }
                ("V", 2) => {
                    let mut z = current.take().ok_or_else(err)?;
                    let index: u32 = num(&w, 0).ok_or_else(err)?;
                    let bits: u32 = num(&w, 1).ok_or_else(err)?;
                    if index != z.index {
                        return Err(err());
                    }
                    z.zone_end = Some(bits);
                    z.log.end = Some(bits);
                    track.zones.push(z);
                }
                ("Z", 2) => {
                    let bits = num(&w, 1).ok_or_else(err)?;
                    if (w[0] == "RELEASED") != (bits & LEFT_BEHIND == 0) {
                        return Err(err());
                    }
                    if let Some(z) = current.take() {
                        track.zones.push(z);
                    }
                    track.end = Some(bits);
                }
                _ => {
                    let z = current.as_mut().ok_or_else(err)?;
                    z.log.take(line, false).ok_or_else(err)?;
                }
            }
        }
        if let Some(z) = current.take() {
            track.zones.push(z);
        }
        if track.ticks_per_s.is_nan() || track.ticks_per_s <= 0.0 {
            return Err("the log has no header".into());
        }
        Ok(track)
    }

    /// When `phase` began, by the real clock.
    pub fn start_of(&self, phase: Phase) -> Option<i64> {
        self.phases.iter().find(|p| p.0 == phase).map(|p| p.1)
    }

    fn take(&mut self, line: &str, first: bool) -> Option<()> {
        let mut words = line.split(' ');
        let kind = words.next()?;
        let w: Vec<&str> = words.collect();
        // Nothing stands before the header or after the last line.
        if first != (kind == "H") || self.end.is_some() {
            return None;
        }
        let v = |at: usize| Some([num(&w, at)?, num(&w, at + 1)?, num(&w, at + 2)?]);
        match (kind, w.len()) {
            ("H", 10) => {
                if num::<u32>(&w, 0)? != VERSION {
                    return None;
                }
                self.ticks_per_s = num(&w, 1)?;
                self.timing = Timing {
                    ready_s: num(&w, 2)?,
                    settle_s: num(&w, 3)?,
                    steady_s: num(&w, 4)?,
                    try_s: num(&w, 5)?,
                    rest_s: num(&w, 6)?,
                    watch_s: num(&w, 7)?,
                };
                self.samples = num(&w, 8)?;
                self.route_s = num(&w, 9)?;
            }
            // The looks end where the flight begins.
            ("W", 9 | 12) if self.phases.is_empty() && self.frames.is_empty() => {
                self.looks.push(Look {
                    at: num(&w, 0)?,
                    engine_frame: num(&w, 1)?,
                    pos: v(2)?,
                    rot: v(5)?,
                    fov: num(&w, 8)?,
                    player: if w.len() == 12 { Some(v(9)?) } else { None },
                });
            }
            ("E", 1) => self.weathers.push(num(&w, 0)?),
            ("M", 2) if self.meant.is_none() => self.meant = Some((num(&w, 0)?, num(&w, 1)?)),
            ("S", 5) => self.skies.push(Sky {
                at: num(&w, 0)?,
                hour: num(&w, 1)?,
                minute: num(&w, 2)?,
                from: num(&w, 3)?,
                to: num(&w, 4)?,
            }),
            ("B", 1) if self.fov.is_none() => self.fov = Some(num(&w, 0)?),
            ("P", 2) => self.phases.push((Phase::from_u32(num(&w, 0)?)?, num(&w, 1)?)),
            ("T", 4) if self.teleport.is_none() => self.teleport = Some((num(&w, 0)?, v(1)?)),
            ("G", 5) => {
                self.probes.push(Probe {
                    t: num(&w, 0)?,
                    x: num(&w, 1)?,
                    y: num(&w, 2)?,
                    ground: num_or_none(&w, 3)?,
                    water: num_or_none(&w, 4)?,
                });
            }
            ("K", 5) => self.map.push(MapCell {
                cell: [num(&w, 0)?, num(&w, 1)?],
                ground: num_or_none(&w, 2)?,
                water: num_or_none(&w, 3)?,
                road: match w[4] {
                    "-" => None,
                    "0" => Some(false),
                    "1" => Some(true),
                    _ => return None,
                },
            }),
            ("R", 1) if self.release.is_none() => self.release = Some(num(&w, 0)?),
            ("Z", 2) => {
                let bits = num(&w, 1)?;
                if (w[0] == "RELEASED") != (bits & LEFT_BEHIND == 0) {
                    return None;
                }
                self.end = Some(bits);
            }
            ("F", 12 | 21) => {
                let write = if w.len() == 21 {
                    Some(Write {
                        phase: Phase::from_u32(num(&w, 12)?)?,
                        t: num(&w, 13)?,
                        pos: v(14)?,
                        rot: v(17)?,
                        done: num(&w, 20)?,
                    })
                } else {
                    None
                };
                self.frames.push(Frame {
                    seq: num(&w, 0)?,
                    thread: num(&w, 1)?,
                    read: num(&w, 2)?,
                    engine_frame: num(&w, 3)?,
                    engine_ms: num(&w, 4)?,
                    pos: v(5)?,
                    rot: v(8)?,
                    fov: num(&w, 11)?,
                    write,
                });
            }
            _ => return None,
        }
        Some(())
    }
}

fn num<T: std::str::FromStr>(words: &[&str], at: usize) -> Option<T> {
    words.get(at)?.parse().ok()
}

/// `-` stands for none.
fn num_or_none(words: &[&str], at: usize) -> Option<Option<f32>> {
    if words.get(at) == Some(&"-") { Some(None) } else { num(words, at).map(Some) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flight::TIMING;

    const SKY: Sky = Sky { at: 999_001, hour: 5, minute: 59, from: 11, to: 12 };

    fn sample() -> String {
        let write = Write {
            phase: Phase::Route,
            t: 1.234567890123,
            pos: [-1234.567, 0.1, 19.02],
            rot: [0.0, 0.0, -42.25],
            done: 1_000_123,
        };
        let frame = Frame {
            seq: 0,
            thread: 7,
            read: 1_000_000,
            engine_frame: 55,
            engine_ms: 900,
            pos: [1.0, f32::NAN, 3.5],
            rot: [0.1, 0.2, 0.3],
            fov: 50.0,
            write: Some(write),
        };
        let look = Look {
            at: 999_000,
            engine_frame: 54,
            pos: [1.0, 2.0, 3.5],
            rot: [0.1, 0.2, 0.3],
            fov: 50.0,
            player: Some([4.0, 5.0, 6.5]),
        };
        [
            Log::header(10_000_000, &TIMING, 121, 60.0),
            Record::Look(look).line(),
            Record::Look(Look { player: None, ..look }).line(),
            Record::Weather(11).line(),
            Record::Meant { asked: 10, meant: 11 }.line(),
            Record::Sky(SKY).line(),
            Record::Fov(43.5).line(),
            Record::Phase { phase: Phase::Route, at: 12 }.line(),
            Record::Frame(frame).line(),
            Record::Frame(Frame { seq: 1, write: None, ..frame }).line(),
            Record::Release { at: 99 }.line(),
            Log::last_line(0),
        ]
        .map(|l| l + "\n")
        .concat()
    }

    #[test]
    fn a_log_is_read_back_exactly() {
        let log = Log::parse(&sample()).unwrap();
        assert_eq!((log.ticks_per_s, log.timing, log.end), (1e7, TIMING, Some(0)));
        assert_eq!((log.samples, log.route_s, log.fov), (121, 60.0, Some(43.5)));
        assert_eq!((log.looks.len(), log.frames.len()), (2, 2));
        assert_eq!((log.looks[0].pos[2], log.looks[0].player), (3.5, Some([4.0, 5.0, 6.5])));
        assert_eq!((log.looks[1].at, log.looks[1].player), (999_000, None));
        assert_eq!((log.weathers.as_slice(), log.meant), (&[11][..], Some((10, 11))));
        assert_eq!(log.skies, [SKY]);
        let w = log.frames[0].write.unwrap();
        assert_eq!((w.t, w.pos[0], w.done), (1.234567890123, -1234.567, 1_000_123));
        assert!(log.frames[0].pos[1].is_nan() && log.frames[1].write.is_none());
        assert_eq!((log.release, log.start_of(Phase::Route)), (Some(99), Some(12)));
        assert_eq!(log.start_of(Phase::Done), None);
    }

    #[test]
    fn damaged_logs_are_refused() {
        let good = sample();
        assert!(Log::parse("").is_err());
        assert!(Log::parse(&good.replace("H 2", "H 1")).is_err());
        assert!(Log::parse(&good.replace("F 0 7", "F 0 x")).is_err());
        assert!(Log::parse(&good.replace("S 999001 5", "S 999001 -5")).is_err());
        assert!(Log::parse(&good.replace("Z RELEASED 0", "Z RELEASED 1")).is_err());
        assert!(Log::parse(&good.replace("R 99", "W 5 5 1 2 3 1 2 3 50")).is_err());
        assert!(Log::parse(&(good.clone() + "R 5\n")).is_err());
        // Cut short: the end is missing, and the log says so.
        let cut = &good[..good.len() - 4];
        assert_eq!(Log::parse(cut).unwrap().end, None);
    }
}
