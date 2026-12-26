// SPDX-License-Identifier: GPL-3.0-only
//! Our work on a title thread, once per engine frame: read the rendered
//! camera, put ours, hold clock and weather, and give all of it back.

use std::cell::UnsafeCell;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::Ordering::{Acquire, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicU32};

use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

use super::calls::{
    NoWantedCmds, ProbeCmds, SceneNatives, Title, TrafficCmds, put_cells, weather_meant,
};
use super::ring::RECORDS;
use super::{fail, now, shared};
use crate::flight::{Flight, Phase, Plan, Timing};
use crate::log::{Frame, MAP_CELL_M, MapCell, Probe, Record, Sky, Write};
use crate::ready::{Gate, Look, Waiting};
use crate::route::{ClockChangeParam, Path, Pose};
use crate::shared::fault;
use crate::steer::{self, Free};
use crate::title;

/// Our work may run.
pub static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Held by the one thread that does our work.
static TURN: AtomicBool = AtomicBool::new(false);

/// The way back: nobody asked, asked, given back.
pub static GIVE_BACK: AtomicU32 = AtomicU32::new(NOT_ASKED);
pub const NOT_ASKED: u32 = 0;
pub const ASKED: u32 = 1;
pub const GIVEN_BACK: u32 = 2;

/// Set when track mode was already idle on global `stop`, so supervisor does
/// not need an extra return watch.
pub static ALREADY_IDLE: AtomicBool = AtomicBool::new(false);

/// Per-zone handshake in track mode.
pub static ZONE_CMD: AtomicU32 = AtomicU32::new(ZONE_NONE);
pub const ZONE_NONE: u32 = 0;
pub const ZONE_START: u32 = 1;
pub const ZONE_END: u32 = 2;
pub const ZONE_ENDED: u32 = 3;

/// Fault bits of the current or last zone in track mode.
pub static ZONE_FAULTS: AtomicU32 = AtomicU32::new(0);

/// Next zone parameters queued by `begin_zone` for the title thread.
pub static NEXT_ZONE: Mutex<Option<ZoneRequest>> = Mutex::new(None);

/// Clock and weather are checked, and set again, this many times a second.
/// QFV does it every 500 ms.
const SKY_CHECKS_PER_S: i64 = 4;
/// A zone with `probe_ground` looks at the ground this many times a second.
const PROBES_PER_S: i64 = 10;
/// A zone with `map_ground` looks at all cells within this distance of the
/// camera, so many in a frame, until each has a height.
const MAP_RADIUS_M: f32 = 250.0;
const MAP_CELLS_PER_FRAME: usize = 64;
/// Cells that are done are passed over, but not without end in one frame.
const MAP_STEPS_PER_FRAME: usize = 4000;

struct Guarded<T>(UnsafeCell<T>);
// SAFETY: used only by the thread that holds TURN, or before that is possible.
unsafe impl<T> Sync for Guarded<T> {}
static FLYER: Guarded<Option<Flyer>> = Guarded(UnsafeCell::new(None));

/// One zone handed to the DLL by `begin_zone`.
pub struct ZoneRequest {
    pub index: u32,
    pub path: Path,
    pub clock_changes: Vec<ClockChangeParam>,
    pub fov: f32,
    pub hour: u32,
    pub minute: u32,
    pub weather: u32,
    pub place: Option<[f32; 3]>,
    pub settle_s: f64,
    pub invincible: bool,
    pub no_wanted: bool,
    pub traffic: Option<f32>,
    pub probe_ground: bool,
    pub map_ground: bool,
}

/// Active scene controls for a zone, with what was saved to give back.
struct SceneHold {
    invincible: bool,
    invincible_applied: bool,
    no_wanted: Option<NoWantedCmds>,
    saved_max_wanted: Option<u32>,
    no_wanted_applied: bool,
    traffic: Option<(TrafficCmds, f32)>,
    traffic_applied: bool,
    slow_checked: Option<i64>,
    probe: Option<ProbeCmds>,
    probed: Option<i64>,
    map: Option<GroundMap>,
}

/// The cells around the camera, looked at in turn, and those that are done.
struct GroundMap {
    around: Vec<[i32; 2]>,
    next: usize,
    done: HashSet<[i32; 2]>,
}

impl GroundMap {
    fn new() -> GroundMap {
        let n = (MAP_RADIUS_M / MAP_CELL_M) as i32;
        let all = (-n..=n).flat_map(|i| (-n..=n).map(move |j| [i, j]));
        let around = all.filter(|[i, j]| i * i + j * j <= n * n).collect();
        GroundMap { around, next: 0, done: HashSet::new() }
    }
}

/// Time of day and weather: what the route asks for, and what was there.
pub struct Hold {
    pub hour: u32,
    pub minute: u32,
    /// The route's weather, then the title's own hash for it.
    pub weather: u32,
    /// Before anything was set; none before that and after the giving back.
    pub found: Option<Sky>,
    pub checked: Option<i64>,
    /// Clock changes scheduled during `Phase::Route`.
    pub clock_changes: Vec<ClockChangeParam>,
    pub next_change: usize,
    pub route_start: Option<i64>,
}

impl Hold {
    pub fn new(hour: u32, minute: u32, weather: u32, clock_changes: Vec<ClockChangeParam>) -> Hold {
        Hold {
            hour,
            minute,
            weather,
            found: None,
            checked: None,
            clock_changes,
            next_change: 0,
            route_start: None,
        }
    }
}

enum TeleportStage {
    Asked,
    Moving { since: i64 },
    Landing { began: i64, last_look: i64, last_z: f32, still_since: i64, dropped: bool },
}

struct Teleport {
    to: [f32; 3],
    heading_rad: f32,
    stage: TeleportStage,
    temp_invincible: bool,
}

/// Active zone state in track mode.
struct ActiveZone {
    index: u32,
    flight: Flight,
    hold: Hold,
    scene: SceneHold,
    fov: f32,
    teleport: Option<Teleport>,
    camera: Option<i32>,
    seq: u32,
    faults: u32,
    /// True once no more puts should occur (fault or returning).
    over: bool,
    /// When the zone camera was given back and return watching began.
    returning_since: Option<i64>,
    /// Whether a camera was created in this zone (determines return watch).
    had_camera: bool,
}

/// State of track mode across zones.
pub struct TrackState {
    pub timing: Timing,
    pub pairs: Vec<[u32; 2]>,
    pub weathers: Vec<u32>,
    pub default_fov: f32,
    pub natives: SceneNatives,
    zone: Option<ActiveZone>,
}

impl TrackState {
    pub fn new(timing: Timing) -> TrackState {
        TrackState {
            timing,
            pairs: vec![],
            weathers: vec![],
            default_fov: 0.0,
            natives: SceneNatives::default(),
            zone: None,
        }
    }
}

/// Who moves the camera.
pub enum Course {
    Route(Flight),
    Person(Free),
    Track(Box<TrackState>),
}

pub struct Flyer {
    pub title: Title,
    pub ticks_per_s: i64,
    /// Keeps everything below waiting while the title loads.
    pub gate: Gate,
    pub course: Course,
    pub hold: Hold,
    /// 0 until it is known: the route's, or the one read before the first put.
    pub fov: f32,
    pub begun: bool,
    pub camera: Option<i32>,
    pub last_frame: Option<u32>,
    pub seq: u32,
    /// No more puts: something went wrong, or the camera was given back.
    pub over: bool,
}

impl Flyer {
    /// After an outermost script run, by the holder of TURN.
    unsafe fn script_ended(&mut self) {
        // SAFETY: on a title thread, after its scripts.
        unsafe {
            if !self.title.ready() {
                return;
            }
            if GIVE_BACK.load(Acquire) == ASKED {
                self.give_back();
                GIVE_BACK.store(GIVEN_BACK, Release);
                return;
            }
            let engine_frame = self.title.word(title::ENGINE_FRAME);
            if self.last_frame == Some(engine_frame) {
                return;
            }
            self.last_frame = Some(engine_frame);
            self.engine_frame(engine_frame);
        }
    }

    /// Reads first, then puts.
    unsafe fn engine_frame(&mut self, engine_frame: u32) {
        // SAFETY: as `script_ended`.
        unsafe {
            let read = now();
            let engine_ms = self.title.word(title::ENGINE_MS);
            let (pos, rot, fov) = self.title.seen();
            if !self.begun && !self.over {
                let player = self.title.player();
                let look = Look { at: read, engine_frame, pos, rot, fov, player };
                if !self.world_is_ready(look) {
                    return;
                }
                self.begin(fov);
                if let Course::Person(free) = &mut self.course {
                    free.start_at(pos, rot);
                }
            }
            if matches!(self.course, Course::Track(_)) {
                self.track_frame(read, engine_frame, engine_ms, pos, rot, fov);
                return;
            }
            self.show(read, pos, rot);
            apply_clock_changes(self.title, self.ticks_per_s, &mut self.hold, read, self.over);
            sky_tick(self.title, self.ticks_per_s, &mut self.hold, read, self.over);
            let write = if self.over { None } else { self.put() };
            RECORDS.push(Record::Frame(Frame {
                seq: self.seq,
                thread: GetCurrentThreadId(),
                read,
                engine_frame,
                engine_ms,
                pos,
                rot,
                fov,
                write,
            }));
            self.seq += 1;
            if let Some(s) = shared() {
                s.frames.store(self.seq, Release);
            }
        }
    }

    /// Tells the starter what a person's flight has shown.
    fn show(&self, read: i64, pos: [f32; 3], rot: [f32; 3]) {
        if let (Course::Person(free), false, Some(shared)) = (&self.course, self.over, shared())
            && let Some(shown) = free.shown(read, pos, rot)
        {
            shared.write_shown(&shown);
        }
    }

    /// Notes one look. Nothing starts before the gate opens.
    fn world_is_ready(&mut self, look: Look) -> bool {
        let waiting = self.gate.see(look);
        RECORDS.push(Record::Look(look));
        if let Some(s) = shared() {
            s.gate.store(self.gate.state().pack(), Release);
        }
        waiting == Waiting::Nothing
    }

    /// The first frame after the gate has opened. The gate has checked that
    /// `fov` can be a camera's.
    unsafe fn begin(&mut self, fov: f32) {
        // SAFETY: as `script_ended`.
        let (pairs, weathers) = unsafe { self.title.weather_tables() };
        weathers.iter().for_each(|w| RECORDS.push(Record::Weather(*w)));
        if let Course::Track(track) = &mut self.course {
            track.pairs = pairs;
            track.weathers = weathers;
            track.default_fov = fov;
            self.begun = true;
            return;
        }
        let asked = self.hold.weather;
        let Some(meant) = weather_meant(asked, &pairs, &weathers) else {
            self.over = true;
            fail(fault::NO_SUCH_WEATHER);
            return;
        };
        RECORDS.push(Record::Meant { asked, meant });
        self.hold.weather = meant;
        if self.fov == 0.0 {
            self.fov = fov;
        }
        RECORDS.push(Record::Fov(self.fov));
        self.begun = true;
    }

    unsafe fn put(&mut self) -> Option<Write> {
        let new = self.camera.is_none();
        if new {
            // SAFETY: as `script_ended`.
            self.camera = unsafe { self.title.new_camera() };
        }
        let Some(camera) = self.camera else {
            self.over = true;
            fail(fault::NO_CAMERA);
            return None;
        };
        // The time is taken right before the put, and stamped on it.
        let at = now();
        let (started, put) = match &mut self.course {
            Course::Route(flight) => flight.frame(at),
            Course::Person(free) => {
                let sent = shared().map_or(0, |s| s.keys.load(Acquire));
                // SAFETY: no arguments.
                free.frame(at, steer::unpack(sent, unsafe { GetTickCount64() }))
            }
            Course::Track(_) => return None,
        };
        if let Some(phase) = started {
            RECORDS.push(Record::Phase { phase, at });
            if phase == Phase::Route {
                self.hold.route_start = Some(at);
            }
            if let Some(s) = shared() {
                s.phase.store(phase as u32 + 1, Release);
            }
        }
        let Pose { pos, pitch, yaw } = put.pose;
        let (pos, rot) = (pos.map(|v| v as f32), [pitch, 0.0, yaw].map(|v| v as f32));
        if let Course::Person(free) = &mut self.course {
            free.was_put(at, pos, rot);
        }
        // SAFETY: as `script_ended`.
        let done = unsafe {
            let given = put_cells(camera, pos, rot, self.fov, put.cut);
            self.title.call(&title::SET_CAM_PARAMS, &given);
            let done = now();
            if new {
                self.title.call(&title::SET_CAM_ACTIVE, &[u64::from(camera as u32), 1]);
                self.title.show_script_cameras(true);
            }
            self.title.focus(pos);
            done
        };
        Some(Write { phase: put.phase, t: put.t, pos, rot, done })
    }

    /// Track mode: handles `begin_zone`, teleport, zone flight, and `end_zone`.
    unsafe fn track_frame(
        &mut self,
        read: i64,
        engine_frame: u32,
        engine_ms: u32,
        pos: [f32; 3],
        rot: [f32; 3],
        fov: f32,
    ) {
        let title = self.title;
        let ticks_per_s = self.ticks_per_s;
        let Course::Track(track) = &mut self.course else { return };

        if !self.over && track.zone.is_none() && ZONE_CMD.load(Acquire) == ZONE_START {
            let req = NEXT_ZONE.lock().ok().and_then(|mut g| g.take());
            ZONE_CMD.store(ZONE_NONE, Release);
            if let Some(req) = req {
                // SAFETY: `title.base` is the checked PE image.
                unsafe { start_zone(title.base, track, req, fov, ticks_per_s) };
            }
        }

        let Some(zone) = &mut track.zone else {
            if ZONE_CMD.load(Acquire) == ZONE_END {
                ZONE_CMD.store(ZONE_ENDED, Release);
            }
            return;
        };

        // End of zone requested by starter.
        if ZONE_CMD.load(Acquire) == ZONE_END && zone.returning_since.is_none() {
            // SAFETY: as `script_ended`.
            unsafe { give_back_zone(title, zone, read) };
            zone.returning_since = Some(read);
            if !zone.had_camera {
                finish_zone(zone);
                track.zone = None;
                return;
            }
        }

        // Wait for the game's own camera return to be logged for `watch_s`.
        if let Some(since) = zone.returning_since {
            // SAFETY: as `script_ended`.
            unsafe { sky_tick(title, ticks_per_s, &mut zone.hold, read, true) };
            RECORDS.push(Record::Frame(Frame {
                seq: zone.seq,
                // SAFETY: no arguments.
                thread: unsafe { GetCurrentThreadId() },
                read,
                engine_frame,
                engine_ms,
                pos,
                rot,
                fov,
                write: None,
            }));
            zone.seq += 1;
            if let Some(s) = shared() {
                s.frames.store(zone.seq, Release);
            }
            let watched = (read - since) as f64 / ticks_per_s as f64;
            if watched >= track.timing.watch_s {
                finish_zone(zone);
                track.zone = None;
            }
            return;
        }

        // SAFETY: as `script_ended`.
        unsafe {
            apply_clock_changes(title, ticks_per_s, &mut zone.hold, read, zone.over);
            sky_tick(title, ticks_per_s, &mut zone.hold, read, zone.over);
            if !zone.over {
                scene_tick(title, ticks_per_s, &mut zone.scene, read);
            }
        }

        let mut write = None;
        if !zone.over {
            if zone.teleport.is_some() {
                // SAFETY: as `script_ended`.
                unsafe { step_teleport(title, ticks_per_s, track.timing, zone, read) };
            }
            if !zone.over && zone.teleport.is_none() {
                // SAFETY: as `script_ended`.
                write = unsafe { put_zone(title, zone) };
                if let Some(w) = write {
                    // SAFETY: as `script_ended`.
                    unsafe { probe_tick(title, ticks_per_s, &mut zone.scene, w, read) };
                }
            }
        }

        RECORDS.push(Record::Frame(Frame {
            seq: zone.seq,
            // SAFETY: no arguments.
            thread: unsafe { GetCurrentThreadId() },
            read,
            engine_frame,
            engine_ms,
            pos,
            rot,
            fov,
            write,
        }));
        zone.seq += 1;
        if let Some(s) = shared() {
            s.frames.store(zone.seq, Release);
        }
    }

    /// The camera first, then clock and weather.
    unsafe fn give_back(&mut self) {
        self.over = true;
        let at = now();
        if let Course::Track(track) = &mut self.course {
            if let Some(zone) = &mut track.zone {
                if zone.returning_since.is_none() {
                    // SAFETY: as `script_ended`.
                    unsafe { give_back_zone(self.title, zone, at) };
                    zone.returning_since = Some(at);
                }
                ALREADY_IDLE.store(!zone.had_camera, Release);
            } else {
                ALREADY_IDLE.store(true, Release);
            }
            return;
        }
        RECORDS.push(Record::Phase { phase: Phase::Return, at });
        RECORDS.push(Record::Release { at });
        // SAFETY: as `script_ended`; the camera is ours.
        unsafe {
            if let Some(camera) = self.camera.take() {
                self.title.show_script_cameras(false);
                self.title.call(&title::DESTROY_CAM, &[u64::from(camera as u32), 1]);
                self.title.call(&title::CLEAR_FOCUS, &[]);
            }
            if let Some(found) = self.hold.found.take() {
                self.title.set_clock(found.hour, found.minute);
                if (found.from, found.to) != (self.hold.weather, self.hold.weather) {
                    self.title.set_weather(found.to);
                }
            }
        }
    }
}

unsafe fn start_zone(
    base: usize,
    track: &mut TrackState,
    req: ZoneRequest,
    current_fov: f32,
    ticks_per_s: i64,
) {
    let settle_s = req.settle_s;
    let route_s = req.path.seconds();
    let samples = req.path.samples().len();
    let has_place = req.place.is_some();
    RECORDS.push(Record::ZoneBegin { index: req.index, samples, route_s, settle_s, has_place });
    ZONE_FAULTS.store(0, Release);
    if let Some(s) = shared() {
        s.phase.store(0, Release);
        s.zone_faults.store(0, Release);
        s.zone_seq.store(req.index, Release);
    }
    let asked = req.weather;
    let meant = weather_meant(asked, &track.pairs, &track.weathers);
    let mut faults = 0;
    let mut over = false;
    let weather = match meant {
        Some(m) => {
            RECORDS.push(Record::Meant { asked, meant: m });
            m
        }
        None => {
            faults |= fault::NO_SUCH_WEATHER;
            over = true;
            asked
        }
    };
    let no_wanted = if !over && req.no_wanted {
        // SAFETY: `base` is the checked PE image.
        match unsafe { track.natives.no_wanted(base) } {
            Some(nw) => Some(nw),
            None => {
                faults |= fault::NO_SUCH_COMMAND;
                over = true;
                None
            }
        }
    } else {
        None
    };
    let traffic = if !over && let Some(factor) = req.traffic {
        // SAFETY: `base` is the checked PE image.
        match unsafe { track.natives.traffic(base) } {
            Some(tr) => Some((tr, factor)),
            None => {
                faults |= fault::NO_SUCH_COMMAND;
                over = true;
                None
            }
        }
    } else {
        None
    };
    let probe = if !over && (req.probe_ground || req.map_ground) {
        // SAFETY: `base` is the checked PE image.
        let found = unsafe { track.natives.probe(base) };
        if found.is_none() {
            faults |= fault::NO_SUCH_COMMAND;
            over = true;
        }
        found
    } else {
        None
    };
    if faults != 0 {
        ZONE_FAULTS.store(faults, Release);
        if let Some(s) = shared() {
            s.zone_faults.store(faults, Release);
        }
    }
    let fov = if req.fov == 0.0 {
        if track.default_fov > 0.0 { track.default_fov } else { current_fov }
    } else {
        req.fov
    };
    if !over {
        RECORDS.push(Record::Fov(fov));
    }
    let plan = Plan::with_settle(req.path, track.timing, (settle_s > 0.0).then_some(settle_s));
    let teleport = req.place.map(|to| Teleport {
        to,
        heading_rad: 0.0,
        stage: TeleportStage::Asked,
        temp_invincible: false,
    });
    track.zone = Some(ActiveZone {
        index: req.index,
        flight: Flight::new(plan, ticks_per_s),
        hold: Hold::new(req.hour, req.minute, weather, req.clock_changes),
        scene: SceneHold {
            invincible: req.invincible,
            invincible_applied: false,
            no_wanted,
            saved_max_wanted: None,
            no_wanted_applied: false,
            traffic,
            traffic_applied: false,
            slow_checked: None,
            probe,
            probed: None,
            map: req.map_ground.then(GroundMap::new),
        },
        fov,
        teleport,
        camera: None,
        seq: 0,
        faults,
        over,
        returning_since: None,
        had_camera: false,
    });
}

/// Applies active scene controls each engine frame (and slow-tick controls at
/// 4 Hz, matching ScriptHookVI and QFV).
unsafe fn scene_tick(title: Title, ticks_per_s: i64, scene: &mut SceneHold, read: i64) {
    // Per-frame density multipliers must run every engine frame.
    if let Some((tr, factor)) = scene.traffic {
        // SAFETY: as `script_ended`.
        unsafe { title.set_traffic_density(tr, factor) };
        scene.traffic_applied = true;
    }
    if !scene.invincible && scene.no_wanted.is_none() {
        return;
    }
    // SAFETY: as `script_ended`.
    let Some(p) = (unsafe { title.player_entity() }) else { return };
    if let Some(nw) = scene.no_wanted {
        // SAFETY: as `script_ended`.
        unsafe {
            if scene.saved_max_wanted.is_none() {
                scene.saved_max_wanted = Some(title.get_max_wanted(nw));
            }
            title.clear_wanted(nw, p);
            title.set_disable_wanted(nw, p, true);
        }
        scene.no_wanted_applied = true;
    }
    if scene.slow_checked.is_some_and(|c| (read - c) * SKY_CHECKS_PER_S < ticks_per_s) {
        return;
    }
    scene.slow_checked = Some(read);
    if scene.invincible {
        // SAFETY: as `script_ended`.
        unsafe { title.set_invincible(p, true) };
        scene.invincible_applied = true;
    }
    if let Some(nw) = scene.no_wanted {
        // SAFETY: as `script_ended`.
        unsafe {
            title.set_max_wanted(nw, 0);
            title.set_police_ignore(nw, p, true);
        }
    }
}

/// Looks at the ground below the camera, and notes it on the route.
unsafe fn probe_tick(title: Title, ticks_per_s: i64, scene: &mut SceneHold, w: Write, read: i64) {
    let Some(cmds) = scene.probe else { return };
    if let Some(map) = &mut scene.map {
        // SAFETY: as `script_ended`.
        unsafe { map_tick(title, cmds, map, w.pos) };
    }
    if scene.probed.is_some_and(|p| (read - p) * PROBES_PER_S < ticks_per_s) {
        return;
    }
    scene.probed = Some(read);
    // SAFETY: as `script_ended`.
    let (ground, water) = unsafe {
        title.request_ground(cmds, w.pos);
        title.heights(cmds, w.pos[0], w.pos[1])
    };
    if w.phase == Phase::Route {
        RECORDS.push(Record::Probe(Probe { t: w.t, x: w.pos[0], y: w.pos[1], ground, water }));
    }
}

/// Looks at the next cells around the camera. One without any height is not
/// loaded yet, and its turn comes again.
unsafe fn map_tick(title: Title, cmds: ProbeCmds, map: &mut GroundMap, pos: [f32; 3]) {
    let [ci, cj] = [pos[0], pos[1]].map(|v| (v / MAP_CELL_M).round() as i32);
    let mut looks = 0;
    for _ in 0..MAP_STEPS_PER_FRAME.min(map.around.len()) {
        let [i, j] = map.around[map.next];
        map.next = (map.next + 1) % map.around.len();
        let cell = [ci + i, cj + j];
        if map.done.contains(&cell) {
            continue;
        }
        let [x, y] = cell.map(|c| c as f32 * MAP_CELL_M);
        // SAFETY: as `script_ended`.
        let (ground, water) = unsafe { title.heights(cmds, x, y) };
        if ground.is_some() || water.is_some() {
            // SAFETY: as `script_ended`.
            let road = ground.and_then(|z| unsafe { title.on_road(cmds, [x, y, z]) });
            RECORDS.push(Record::Map(MapCell { cell, ground, water, road }));
            map.done.insert(cell);
        }
        looks += 1;
        if looks == MAP_CELLS_PER_FRAME {
            return;
        }
    }
}

fn zone_fail(zone: &mut ActiveZone, bits: u32) {
    zone.over = true;
    zone.faults |= bits;
    ZONE_FAULTS.fetch_or(bits, SeqCst);
    if let Some(s) = shared() {
        s.zone_faults.fetch_or(bits, SeqCst);
    }
}

/// Applies any due clock change once `Phase::Route` has begun.
unsafe fn apply_clock_changes(
    title: Title,
    ticks_per_s: i64,
    hold: &mut Hold,
    read: i64,
    over: bool,
) {
    if over {
        return;
    }
    let Some(start) = hold.route_start else { return };
    let route_t = (read - start) as f64 / ticks_per_s as f64;
    let mut changed = false;
    while hold.next_change < hold.clock_changes.len()
        && route_t >= hold.clock_changes[hold.next_change].t
    {
        let c = hold.clock_changes[hold.next_change];
        hold.hour = c.hour;
        hold.minute = c.minute;
        hold.next_change += 1;
        changed = true;
    }
    if changed {
        // SAFETY: as `script_ended`.
        unsafe { title.set_clock(hold.hour, hold.minute) };
    }
}

/// Notes clock and weather, and sets back what is not as it should be.
/// After the giving back it only notes them.
unsafe fn sky_tick(title: Title, ticks_per_s: i64, hold: &mut Hold, at: i64, over: bool) {
    if hold.checked.is_some_and(|c| (at - c) * SKY_CHECKS_PER_S < ticks_per_s) {
        return;
    }
    hold.checked = Some(at);
    // SAFETY: as `script_ended`.
    unsafe {
        let sky = title.sky(at);
        RECORDS.push(Record::Sky(sky));
        if over {
            return;
        }
        hold.found.get_or_insert(sky);
        if (sky.hour, sky.minute) != (hold.hour, hold.minute) {
            title.set_clock(hold.hour, hold.minute);
        }
        // Both sides of a change: the title can be on its way from one
        // weather to another.
        if (sky.from, sky.to) != (hold.weather, hold.weather) {
            title.set_weather(hold.weather);
        }
    }
}

unsafe fn step_teleport(
    title: Title,
    ticks_per_s: i64,
    timing: Timing,
    zone: &mut ActiveZone,
    read: i64,
) {
    let Some(tp) = &mut zone.teleport else { return };
    let secs = |from: i64| (read - from) as f64 / ticks_per_s as f64;
    match tp.stage {
        TeleportStage::Asked => {
            // SAFETY: as `script_ended`.
            let Some(p) = (unsafe { title.player_entity() }) else {
                zone_fail(zone, fault::NO_PLAYER);
                return;
            };
            RECORDS.push(Record::Phase { phase: Phase::Teleport, at: read });
            if let Some(s) = shared() {
                s.phase.store(Phase::Teleport as u32 + 1, Release);
            }
            // SAFETY: as `script_ended`.
            unsafe {
                tp.heading_rad = title.entity_heading(p);
                title.set_invincible(p, true);
                tp.temp_invincible = true;
                title.teleport_start(p, tp.to, tp.heading_rad);
            }
            tp.stage = TeleportStage::Moving { since: read };
        }
        TeleportStage::Moving { since } => {
            let min_s = (timing.settle_s * 0.5).min(0.5);
            let elapsed = secs(since);
            if elapsed < min_s {
                return;
            }
            // SAFETY: as `script_ended`.
            let Some(p) = (unsafe { title.player_entity() }) else {
                return;
            };
            // SAFETY: as `script_ended`.
            if unsafe { title.teleport_active() } {
                if elapsed > 60.0 {
                    // SAFETY: as `script_ended`.
                    unsafe { title.teleport_stop() };
                    zone_fail(zone, fault::TELEPORT_FAILED);
                }
                return;
            }
            // SAFETY: as `script_ended`.
            if !unsafe { title.ground_loaded(p) } && elapsed < 30.0 {
                return;
            }
            // SAFETY: as `script_ended`.
            let at = unsafe { title.entity_coords(p) };
            tp.stage = TeleportStage::Landing {
                began: read,
                last_look: read,
                last_z: at[2],
                still_since: read,
                dropped: false,
            };
        }
        TeleportStage::Landing {
            began,
            ref mut last_look,
            ref mut last_z,
            ref mut still_since,
            ref mut dropped,
        } => {
            let check_every = (timing.settle_s * 0.2).min(0.2);
            if secs(*last_look) < check_every {
                return;
            }
            *last_look = read;
            // SAFETY: as `script_ended`.
            let Some(p) = (unsafe { title.player_entity() }) else {
                return;
            };
            // SAFETY: as `script_ended`.
            let at = unsafe { title.entity_coords(p) };
            if at[2] < tp.to[2] - 3.0 && !*dropped {
                let from = [tp.to[0], tp.to[1], tp.to[2] + 60.0];
                // SAFETY: as `script_ended`.
                unsafe { title.teleport_start(p, from, tp.heading_rad) };
                *dropped = true;
                *still_since = read;
                *last_z = from[2];
                return;
            }
            if (at[2] - *last_z).abs() > 0.1 {
                *still_since = read;
            }
            *last_z = at[2];
            let still_need = (timing.settle_s * 1.5).min(1.5);
            // SAFETY: as `script_ended`.
            let still = secs(*still_since) >= still_need && !unsafe { title.teleport_active() };
            if !still && secs(began) < 25.0 {
                return;
            }
            if tp.temp_invincible {
                if !zone.scene.invincible {
                    // SAFETY: as `script_ended`.
                    unsafe { title.set_invincible(p, false) };
                }
                tp.temp_invincible = false;
            }
            let off = ((at[0] - tp.to[0]).powi(2) + (at[1] - tp.to[1]).powi(2)).sqrt();
            if still && off <= 5.0 && at[2] >= tp.to[2] - 3.0 {
                RECORDS.push(Record::Teleport { at: read, pos: at });
                zone.teleport = None;
            } else {
                zone_fail(zone, fault::TELEPORT_FAILED);
            }
        }
    }
}

unsafe fn put_zone(title: Title, zone: &mut ActiveZone) -> Option<Write> {
    let new = zone.camera.is_none();
    if new {
        // SAFETY: as `script_ended`.
        zone.camera = unsafe { title.new_camera() };
    }
    let Some(camera) = zone.camera else {
        zone_fail(zone, fault::NO_CAMERA);
        return None;
    };
    zone.had_camera = true;
    let at = now();
    let (started, put) = zone.flight.frame(at);
    if let Some(phase) = started {
        RECORDS.push(Record::Phase { phase, at });
        if phase == Phase::Route {
            zone.hold.route_start = Some(at);
        }
        if let Some(s) = shared() {
            s.phase.store(phase as u32 + 1, Release);
        }
    }
    let Pose { pos, pitch, yaw } = put.pose;
    let (pos, rot) = (pos.map(|v| v as f32), [pitch, 0.0, yaw].map(|v| v as f32));
    // SAFETY: as `script_ended`.
    let done = unsafe {
        let given = put_cells(camera, pos, rot, zone.fov, put.cut);
        title.call(&title::SET_CAM_PARAMS, &given);
        let done = now();
        if new {
            title.call(&title::SET_CAM_ACTIVE, &[u64::from(camera as u32), 1]);
            title.show_script_cameras(true);
        }
        title.focus(pos);
        done
    };
    Some(Write { phase: put.phase, t: put.t, pos, rot, done })
}

unsafe fn give_back_zone(title: Title, zone: &mut ActiveZone, at: i64) {
    zone.over = true;
    if zone.had_camera {
        RECORDS.push(Record::Phase { phase: Phase::Return, at });
        RECORDS.push(Record::Release { at });
    }
    // SAFETY: as `script_ended`.
    unsafe {
        let player = title.player_entity();
        if let Some(tp) = &mut zone.teleport
            && tp.temp_invincible
        {
            if let Some(p) = player {
                title.set_invincible(p, false);
            }
            tp.temp_invincible = false;
        }
        if zone.scene.invincible_applied {
            if let Some(p) = player {
                title.set_invincible(p, false);
            }
            zone.scene.invincible_applied = false;
        }
        if zone.scene.no_wanted_applied {
            if let Some(nw) = zone.scene.no_wanted {
                let restore = zone.scene.saved_max_wanted.filter(|&v| v > 0).unwrap_or(5);
                if let Some(p) = player {
                    title.set_disable_wanted(nw, p, false);
                    title.set_police_ignore(nw, p, false);
                }
                title.set_max_wanted(nw, restore);
            }
            zone.scene.no_wanted_applied = false;
        }
        if zone.scene.traffic_applied {
            if let Some((tr, _)) = zone.scene.traffic {
                title.set_traffic_density(tr, 1.0);
            }
            zone.scene.traffic_applied = false;
        }
        if let Some(camera) = zone.camera.take() {
            title.show_script_cameras(false);
            title.call(&title::DESTROY_CAM, &[u64::from(camera as u32), 1]);
            title.call(&title::CLEAR_FOCUS, &[]);
        }
        if let Some(found) = zone.hold.found.take() {
            title.set_clock(found.hour, found.minute);
            if (found.from, found.to) != (zone.hold.weather, zone.hold.weather) {
                title.set_weather(found.to);
            }
        }
    }
}

fn finish_zone(zone: &ActiveZone) {
    RECORDS.push(Record::ZoneEnd { index: zone.index, bits: zone.faults });
    if let Some(s) = shared() {
        s.zone_seq.store(0, Release);
        s.phase.store(0, Release);
    }
    ZONE_CMD.store(ZONE_ENDED, Release);
}

/// Hands over the flyer.
///
/// # Safety
/// Once, before [`ACTIVE`] is set.
pub unsafe fn set(flyer: Flyer) {
    // SAFETY: nobody else can come here yet.
    unsafe { *FLYER.0.get() = Some(flyer) };
}

pub fn our_work() {
    if !ACTIVE.load(SeqCst) || TURN.swap(true, SeqCst) {
        return;
    }
    // A panic must not unwind into the title.
    let done = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: we hold TURN, on a title thread after its scripts.
        unsafe {
            if let Some(f) = (*FLYER.0.get()).as_mut() {
                f.script_ended();
            }
        }
    }));
    if done.is_err() {
        // SAFETY: we still hold TURN.
        if let Some(f) = unsafe { (*FLYER.0.get()).as_mut() } {
            f.over = true;
        }
        fail(fault::PANIC);
    }
    TURN.store(false, SeqCst);
}
