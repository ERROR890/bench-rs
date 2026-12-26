// SPDX-License-Identifier: GPL-3.0-only
//! The title's commands, called the way QFV calls them (see SOURCES.md).

use std::cell::UnsafeCell;
use std::mem::{size_of, transmute};

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::log::Sky;
use crate::scan;
use crate::title::{self, Command};

/// What a command is handed.
#[repr(C)]
struct Args {
    args: *mut u64,
    ret: *mut u64,
    argc: i32,
    retc: i32,
}

/// What the title fills in for a new camera: larger than what it writes.
#[repr(C, align(16))]
struct NewCamera {
    head: [u32; 4],
    number: i32,
    rest: [u32; 27],
}

#[derive(Clone, Copy)]
pub struct Title {
    pub base: usize,
}

fn cells(v: [f32; 3]) -> [u64; 2] {
    let [x, y, z] = v.map(|f| u64::from(f.to_bits()));
    [x | y << 32, z]
}

fn vec_of(ret: [u64; 4]) -> [f32; 3] {
    [ret[0] as u32, (ret[0] >> 32) as u32, ret[1] as u32].map(f32::from_bits)
}

/// The cells of `SET_CAM_PARAMS`: camera, place, angles, field of view, then
/// duration 0, two graph kinds, rotation order 2, the cut flag, one unused.
pub fn put_cells(camera: i32, pos: [f32; 3], rot_deg: [f32; 3], fov: f32, cut: bool) -> [u64; 12] {
    let (p, r) = (cells(pos), cells(rot_deg.map(f32::to_radians)));
    let fov = u64::from(fov.to_bits());
    [u64::from(camera as u32), p[0], p[1], r[0], r[1], fov, 0, 0, 0, 2, u64::from(cut), 0]
}
/// The cells of `SET_WEATHER_TYPE`. QFV's note on them: at once, and kept.
fn weather_cells(hash: u32) -> [u64; 7] {
    [u64::from(hash), 1, 1, 0, u64::from(0f32.to_bits()), 0, 1]
}

/// The weather that the title takes for `asked`: its pairs are applied one
/// after the other, and the result has to be one of its weathers.
pub fn weather_meant(asked: u32, pairs: &[[u32; 2]], weathers: &[u32]) -> Option<u32> {
    let meant = pairs.iter().fold(asked, |h, [from, to]| if *from == h { *to } else { h });
    weathers.contains(&meant).then_some(meant)
}

/// Resolved RVAs for the five `no_wanted` commands.
#[derive(Clone, Copy, Debug)]
pub struct NoWantedCmds {
    pub clear_wanted: usize,
    pub get_max_wanted: usize,
    pub set_max_wanted: usize,
    pub police_ignore: usize,
    pub disable_wanted: usize,
}

/// Resolved RVAs for the five `traffic` density multiplier commands.
#[derive(Clone, Copy, Debug)]
pub struct TrafficCmds {
    pub rvas: [usize; 5],
}

/// Resolved RVAs for `probe_ground` and `map_ground`.
#[derive(Clone, Copy, Debug)]
pub struct ProbeCmds {
    pub request: usize,
    pub ground: usize,
    pub water: usize,
    /// The heights are worth the flight also without it.
    pub on_road: Option<usize>,
}

/// Where the title writes what a probe asks for. As in ScriptHookVI it does
/// not lie on the stack, and the normal has 16 bytes.
#[repr(C, align(16))]
struct ProbeOut {
    normal: [f32; 4],
    ground: [f32; 4],
    water: [f32; 4],
}
struct ProbeCell(UnsafeCell<ProbeOut>);
// SAFETY: used only by `Title::heights`, which one thread at a time calls.
unsafe impl Sync for ProbeCell {}
static PROBE_OUT: ProbeCell =
    ProbeCell(UnsafeCell::new(ProbeOut { normal: [0.0; 4], ground: [0.0; 4], water: [0.0; 4] }));

/// The ground is looked for from this height down, as in ScriptHookVI.
const PROBE_FROM_Z: f32 = 1000.0;

/// Lazily resolved scene-control native RVAs for the checked title image.
#[derive(Default)]
pub struct SceneNatives {
    pub no_wanted: Option<Result<NoWantedCmds, ()>>,
    pub traffic: Option<Result<TrafficCmds, ()>>,
    pub probe: Option<Result<ProbeCmds, ()>>,
}

impl SceneNatives {
    /// Resolves `no_wanted` commands uniquely in `base`, caching the result.
    ///
    /// # Safety
    /// `base` is the checked PE image of the title.
    pub unsafe fn no_wanted(&mut self, base: usize) -> Option<NoWantedCmds> {
        let res = *self.no_wanted.get_or_insert_with(|| {
            let want: Vec<u64> = title::NO_WANTED_CMDS.iter().map(|c| c.number).collect();
            // SAFETY: checked PE image.
            let found = unsafe { scan::resolve_in_image(base, &want) };
            match found.as_slice() {
                [Some(a), Some(b), Some(c), Some(d), Some(e)] => Ok(NoWantedCmds {
                    clear_wanted: *a,
                    get_max_wanted: *b,
                    set_max_wanted: *c,
                    police_ignore: *d,
                    disable_wanted: *e,
                }),
                _ => Err(()),
            }
        });
        res.ok()
    }

    /// Resolves `traffic` commands uniquely in `base`, caching the result.
    ///
    /// # Safety
    /// `base` is the checked PE image of the title.
    pub unsafe fn traffic(&mut self, base: usize) -> Option<TrafficCmds> {
        let res = *self.traffic.get_or_insert_with(|| {
            let want: Vec<u64> = title::TRAFFIC_CMDS.iter().map(|c| c.number).collect();
            // SAFETY: checked PE image.
            let found = unsafe { scan::resolve_in_image(base, &want) };
            let rvas: Option<Vec<usize>> = found.into_iter().collect();
            rvas.and_then(|v| v.try_into().ok()).map(|rvas| TrafficCmds { rvas }).ok_or(())
        });
        res.ok()
    }

    /// Resolves the ground commands uniquely in `base`, caching the result.
    ///
    /// # Safety
    /// `base` is the checked PE image of the title.
    pub unsafe fn probe(&mut self, base: usize) -> Option<ProbeCmds> {
        let res = *self.probe.get_or_insert_with(|| {
            let want: Vec<u64> = title::PROBE_CMDS.iter().map(|c| c.number).collect();
            // SAFETY: checked PE image.
            let found = unsafe { scan::resolve_in_image(base, &want) };
            match found.as_slice() {
                [Some(a), Some(b), Some(c), on_road] => {
                    Ok(ProbeCmds { request: *a, ground: *b, water: *c, on_road: *on_road })
                }
                _ => Err(()),
            }
        });
        res.ok()
    }
}

impl Title {
    /// # Safety
    /// On a title thread, after its outermost script run, with the image
    /// checked by `start`. The same goes for the functions below.
    pub unsafe fn call(self, c: &Command, given: &[u64]) -> [u64; 4] {
        debug_assert_eq!(given.len(), c.argc);
        // SAFETY: as `call_rva`.
        unsafe { self.call_rva(c.rva, given) }
    }

    /// Calls a checked or uniquely scanned native handler at `rva`.
    ///
    /// # Safety
    /// `rva` is a verified native handler inside the checked image, called on a
    /// title thread after its outermost script run.
    pub unsafe fn call_rva(self, rva: usize, given: &[u64]) -> [u64; 4] {
        // Room for a command that touches more cells than it is said to.
        let mut args = [0u64; 32];
        let mut ret = [0u64; 32];
        args[..given.len()].copy_from_slice(given);
        let mut a = Args {
            args: args.as_mut_ptr(),
            ret: ret.as_mut_ptr(),
            argc: given.len() as i32,
            retc: 4,
        };
        // SAFETY: the command's number was found in its code.
        unsafe {
            let command: unsafe extern "system-unwind" fn(*mut Args) = transmute(self.base + rva);
            command(&mut a);
        }
        [ret[0], ret[1], ret[2], ret[3]]
    }

    pub unsafe fn word(self, rva: usize) -> u32 {
        // SAFETY: inside the checked image, aligned.
        unsafe { ((self.base + rva) as *const u32).read_volatile() }
    }

    /// The title runs its scripts, and there is a player.
    pub unsafe fn ready(self) -> bool {
        // SAFETY: inside the checked image, aligned.
        unsafe {
            self.word(title::SCRIPTS_RUN) as u8 == 1
                && ((self.base + title::PLAYER_OBJECT) as *const usize).read_volatile() != 0
        }
    }

    /// The rendered camera: place, pitch/roll/yaw in degrees, field of view.
    pub unsafe fn seen(self) -> ([f32; 3], [f32; 3], f32) {
        // SAFETY: as `call`.
        unsafe {
            (
                vec_of(self.call(&title::FINAL_COORD, &[])),
                vec_of(self.call(&title::FINAL_ROT, &[2])).map(f32::to_degrees),
                f32::from_bits(self.call(&title::FINAL_FOV, &[])[0] as u32),
            )
        }
    }

    /// The player's entity handle (two cells), if there is a player.
    pub unsafe fn player_entity(self) -> Option<(u64, u64)> {
        // SAFETY: as `call`; the caller has checked that there is a player.
        unsafe {
            let [a, b, ..] = self.call(&title::PLAYER_PED_ID, &[]);
            ((a, b) != (0, 0)).then_some((a, b))
        }
    }

    pub unsafe fn entity_coords(self, e: (u64, u64)) -> [f32; 3] {
        // SAFETY: as `call`.
        unsafe { vec_of(self.call(&title::ENTITY_COORDS, &[e.0, e.1, 0])) }
    }

    pub unsafe fn entity_heading(self, e: (u64, u64)) -> f32 {
        // SAFETY: as `call`.
        unsafe { f32::from_bits(self.call(&title::ENTITY_HEADING, &[e.0, e.1])[0] as u32) }
    }

    /// Where the player is.
    pub unsafe fn player(self) -> Option<[f32; 3]> {
        // SAFETY: as `call`; the caller has checked that there is a player.
        unsafe { self.player_entity().map(|e| self.entity_coords(e)) }
    }

    /// Clears the player's current tasks and starts the title's teleport.
    pub unsafe fn teleport_start(self, p: (u64, u64), to: [f32; 3], heading_rad: f32) {
        let [px, pz] = cells(to);
        let h = u64::from(heading_rad.to_bits());
        // SAFETY: as `call`, same cells as QFV `title.rs`.
        unsafe {
            self.call(&title::TASKS_CLEAR, &[p.0, p.1, 0, 0]);
            self.call(&title::TELEPORT_START, &[0, px, pz, h, 1, 0, 0, 0, 0, 0]);
        }
    }

    pub unsafe fn teleport_active(self) -> bool {
        // SAFETY: as `call`.
        unsafe { self.call(&title::TELEPORT_ON, &[])[0] as u32 != 0 }
    }

    pub unsafe fn teleport_stop(self) {
        // SAFETY: as `call`.
        unsafe { self.call(&title::TELEPORT_STOP, &[]) };
    }

    pub unsafe fn ground_loaded(self, p: (u64, u64)) -> bool {
        // SAFETY: as `call`.
        unsafe { self.call(&title::ENTITY_GROUND_LOADED, &[p.0, p.1])[0] as u32 != 0 }
    }

    pub unsafe fn set_invincible(self, p: (u64, u64), on: bool) {
        // SAFETY: as `call`.
        unsafe { self.call(&title::ENTITY_INVINCIBLE, &[p.0, p.1, u64::from(on)]) };
    }

    pub unsafe fn clear_wanted(self, nw: NoWantedCmds, p: (u64, u64)) {
        // SAFETY: as `call_rva`.
        unsafe { self.call_rva(nw.clear_wanted, &[p.0, p.1]) };
    }

    pub unsafe fn get_max_wanted(self, nw: NoWantedCmds) -> u32 {
        // SAFETY: as `call_rva`.
        unsafe { self.call_rva(nw.get_max_wanted, &[])[0] as u32 }
    }

    pub unsafe fn set_max_wanted(self, nw: NoWantedCmds, level: u32) {
        // SAFETY: as `call_rva`.
        unsafe { self.call_rva(nw.set_max_wanted, &[u64::from(level)]) };
    }

    pub unsafe fn set_police_ignore(self, nw: NoWantedCmds, p: (u64, u64), on: bool) {
        // SAFETY: as `call_rva`.
        unsafe { self.call_rva(nw.police_ignore, &[p.0, p.1, u64::from(on)]) };
    }

    pub unsafe fn set_disable_wanted(self, nw: NoWantedCmds, p: (u64, u64), on: bool) {
        // SAFETY: as `call_rva`.
        unsafe { self.call_rva(nw.disable_wanted, &[p.0, p.1, u64::from(on)]) };
    }

    pub unsafe fn set_traffic_density(self, tr: TrafficCmds, factor: f32) {
        let cell = u64::from(factor.to_bits());
        for rva in tr.rvas {
            // SAFETY: as `call_rva`.
            unsafe { self.call_rva(rva, &[cell]) };
        }
    }

    /// Asks for the ground around `pos` to be loaded.
    pub unsafe fn request_ground(self, pr: ProbeCmds, pos: [f32; 3]) {
        // SAFETY: as `call_rva`.
        unsafe { self.call_rva(pr.request, &cells(pos)) };
    }

    /// The height of the highest surface and of the water; none where there
    /// is none, or where nothing is loaded.
    pub unsafe fn heights(self, pr: ProbeCmds, x: f32, y: f32) -> (Option<f32>, Option<f32>) {
        let known = |found: u64, z: f32| (found as u32 != 0 && z.is_finite()).then_some(z);
        let out = PROBE_OUT.0.get();
        // SAFETY: as `call_rva`. The title writes a vector and a number each to
        // its own 16 bytes, which stay where they are.
        unsafe {
            out.write(ProbeOut { normal: [0.0; 4], ground: [0.0; 4], water: [0.0; 4] });
            let from = cells([x, y, PROBE_FROM_Z]);
            let (z, normal) = (&raw mut (*out).ground, &raw mut (*out).normal);
            let found = self.call_rva(pr.ground, &[from[0], from[1], z as u64, normal as u64])[0];
            let ground = known(found, z.cast::<f32>().read_volatile());
            // Just above the ground, but not below the level of the sea.
            let at = cells([x, y, ground.unwrap_or(0.0).max(0.0) + 1.0]);
            let z = &raw mut (*out).water;
            let found = self.call_rva(pr.water, &[at[0], at[1], z as u64])[0];
            (ground, known(found, z.cast::<f32>().read_volatile()))
        }
    }

    /// Whether `pos` is on a road; none if the title has no such command.
    pub unsafe fn on_road(self, pr: ProbeCmds, pos: [f32; 3]) -> Option<bool> {
        let [a, b] = cells(pos);
        // SAFETY: as `call_rva`. It writes nowhere; the entity is none.
        pr.on_road.map(|rva| unsafe { self.call_rva(rva, &[a, b, 0, 0])[0] as u32 != 0 })
    }

    /// A camera of no script, made under the title's own lock.
    pub unsafe fn new_camera(self) -> Option<i32> {
        let mut made = NewCamera { head: [0; 4], number: -1, rest: [0; 27] };
        // SAFETY: the title's routines, with the types QFV calls them with.
        unsafe {
            let take: unsafe extern "system-unwind" fn(usize) =
                transmute(self.base + title::LOCK_TAKE);
            let give: unsafe extern "system-unwind" fn(usize) =
                transmute(self.base + title::LOCK_GIVE);
            let new: unsafe extern "system-unwind" fn(*mut NewCamera, u32, bool) -> *mut NewCamera =
                transmute(self.base + title::NEW_CAMERA);
            take(self.base + title::LOCK);
            new(&mut made, title::hash("DEFAULT_SCRIPTED_CAMERA"), true);
            give(self.base + title::LOCK);
        }
        let _ = (made.head, made.rest);
        (made.number != -1).then_some(made.number)
    }

    pub unsafe fn show_script_cameras(self, on: bool) {
        // SAFETY: as `call`.
        unsafe { self.call(&title::RENDER_SCRIPT_CAMS, &[u64::from(on), 0, 0, 1, 0, 0]) };
    }

    /// The title's pairs of weathers, and its weathers.
    pub unsafe fn weather_tables(self) -> (Vec<[u32; 2]>, Vec<u32>) {
        // SAFETY: as `call`.
        unsafe {
            let weathers = self.table::<1>(title::WEATHERS, title::WEATHER_SIZE);
            (self.table(title::WEATHER_PAIRS, 8), weathers.into_iter().map(|[h]| h).collect())
        }
    }

    /// The first `N` words of each entry of a table that the title counts and
    /// points to. It is empty if it makes no sense. The entries are read
    /// through Windows, so that a wrong pointer is no crash.
    unsafe fn table<const N: usize>(
        self,
        (count, at): (usize, usize),
        size: usize,
    ) -> Vec<[u32; N]> {
        // SAFETY: both words lie inside the checked image, aligned.
        let (count, at) = unsafe {
            let at = ((self.base + at) as *const usize).read_volatile();
            (self.word(count) as usize, at)
        };
        if at == 0 || count > title::MAX_WEATHERS {
            return Vec::new();
        }
        (0..count)
            .map_while(|i| {
                let mut entry = [0u32; N];
                let (from, to) = ((at + i * size) as *const _, entry.as_mut_ptr().cast());
                // SAFETY: writes the entry only.
                let read = unsafe {
                    let own = GetCurrentProcess();
                    ReadProcessMemory(own, from, to, size_of::<[u32; N]>(), std::ptr::null_mut())
                };
                (read != 0).then_some(entry)
            })
            .collect()
    }

    /// The title's clock and weather now.
    pub unsafe fn sky(self, at: i64) -> Sky {
        // SAFETY: as `call`.
        unsafe {
            Sky {
                at,
                hour: self.word(title::HOUR) & 0xff,
                minute: self.word(title::MINUTE) & 0xff,
                from: self.call(&title::PREV_WEATHER, &[])[0] as u32,
                to: self.call(&title::NEXT_WEATHER, &[])[0] as u32,
            }
        }
    }

    pub unsafe fn set_clock(self, hour: u32, minute: u32) {
        // SAFETY: as `call`.
        unsafe { self.call(&title::SET_CLOCK, &[u64::from(hour), u64::from(minute), 0, 0]) };
    }

    /// At once, and the title keeps it.
    pub unsafe fn set_weather(self, hash: u32) {
        // SAFETY: as `call`.
        unsafe { self.call(&title::SET_WEATHER, &weather_cells(hash)) };
    }

    /// The world is loaded around `pos` instead of around the player.
    pub unsafe fn focus(self, pos: [f32; 3]) {
        let ([a, b], [c, d]) = (cells(pos), cells([0.0; 3]));
        // SAFETY: as `call`.
        unsafe { self.call(&title::SET_FOCUS, &[a, b, c, d]) };
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_put_has_the_cells_of_the_title() {
        let c = put_cells(7, [1.0, 2.0, 3.0], [180.0, 0.0, 90.0], 50.0, true);
        let bits = |f: f32| u64::from(f.to_bits());
        assert_eq!(c.len(), title::SET_CAM_PARAMS.argc);
        assert_eq!(c[0], 7);
        assert_eq!((c[1], c[2]), (bits(1.0) | bits(2.0) << 32, bits(3.0)));
        assert_eq!(c[3], bits(std::f32::consts::PI));
        assert_eq!(c[4], bits(std::f32::consts::FRAC_PI_2));
        assert_eq!(c[5..], [bits(50.0), 0, 0, 0, 2, 1, 0]);
        assert_eq!(put_cells(7, [0.0; 3], [0.0; 3], 50.0, false)[10], 0);
        assert_eq!(vec_of([c[1], c[2], 0, 0]), [1.0, 2.0, 3.0]);
        assert_eq!(weather_cells(9).len(), title::SET_WEATHER.argc);
    }

    #[test]
    fn a_weather_is_looked_up_in_the_titles_tables() {
        let (pairs, weathers) = ([[1, 2], [2, 3], [5, 6]], [3, 4]);
        assert_eq!(weather_meant(1, &pairs, &weathers), Some(3));
        assert_eq!(weather_meant(4, &pairs, &weathers), Some(4));
        // Its pair leads to a weather that the title does not have.
        assert_eq!(weather_meant(5, &pairs, &weathers), None);
        assert_eq!(weather_meant(9, &pairs, &weathers), None);
        assert_eq!(weather_meant(4, &[], &[]), None);
    }
}
