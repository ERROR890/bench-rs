// SPDX-License-Identifier: GPL-3.0-only
//! A stand-in for the game and for PresentMon, for the tests only.
//!
//! As the game it lays out a fake title image with the same offsets, runs
//! "scripts" through the four table entries on two threads, and shows a
//! script camera some frames late. Its clock runs on and its weather is on
//! the way from one to another. It also checks how it is called: a wrong call
//! ends in exit code 7, and 8 means that the camera, the clock or the weather
//! was not given back.
//!
//! With `enter=` and a number it waits on its start screens for so many
//! presses of Enter; there is no player before. With `fly=` and a number of
//! seconds it then loads like the real title: a flight high above the player,
//! a cut to the normal camera, a black picture and then the game. A camera put
//! before the picture is back is a wrong call, and so is a key in the world.
//!
//! Options: lag=1 fps=60 entry=bad exit=0 fly=0 enter=0 window=0 (ms
//! before there is a window), and with a number of
//! camera puts (or of engine frames for `outside`) after which it happens:
//! stick= taken= pause= inside= outside= sky=
//! With `prepare=` and a number of ms it first compiles as XEL does: it counts
//! up on stderr, and a key is a wrong call. With stuck=1 the count stands still.
//! image=stamp and image=size change the image's PE header, and image=twice
//! makes a second header.
//! silent=1 does not tell where the image is, and deaf=1 never closes.
//!
//! With `--session_name` it is PresentMon, see `present_mon.rs`. With `launch=`
//! it is a build that starts the game as a second process, see `launcher.rs`.

mod launcher;
mod prepare;
mod present_mon;

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize};
use std::time::{Duration, Instant};

use runner_camera::{scan, title};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_DECOMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_READONLY, PAGE_READWRITE,
    VirtualAlloc, VirtualFree, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassW,
    SW_SHOWNOACTIVATE, ShowWindow, WM_CLOSE, WM_KEYDOWN, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

const PAGE: usize = 0x1000;
/// Where the fake image lies.
static BASE: AtomicUsize = AtomicUsize::new(0);
static WRONG_CALL: AtomicBool = AtomicBool::new(false);
static LOCKED_BY: AtomicU32 = AtomicU32::new(0);
static PUTS: AtomicU32 = AtomicU32::new(0);
/// Presses of Enter so far, and when there were enough of them.
static ENTERS: AtomicU32 = AtomicU32::new(0);
static ENTERED_MS: AtomicU32 = AtomicU32::new(0);
/// True while simulating shader compilation (`busy=<ms>`).
static COMPILING: AtomicBool = AtomicBool::new(false);

type View = ([f32; 3], [f32; 3]);

struct Camera {
    made: bool,
    active: bool,
    shown: bool,
    focus: bool,
    put: Option<View>,
    /// What was shown at the end of each engine frame.
    history: Vec<View>,
}
static CAMERA: Mutex<Camera> = Mutex::new(Camera {
    made: false,
    active: false,
    shown: false,
    focus: false,
    put: None,
    history: Vec::new(),
});

struct PlayerState {
    pos: [f32; 3],
    heading: f32,
    invincible: bool,
    invincible_on_calls: u32,
    tp_until_frame: u32,
    tasks_cleared: u32,
}
static PLAYER_STATE: Mutex<PlayerState> = Mutex::new(PlayerState {
    pos: PLAYER,
    heading: 0.0,
    invincible: false,
    invincible_on_calls: 0,
    tp_until_frame: 0,
    tasks_cleared: 0,
});

struct SceneState {
    max_wanted: u32,
    wanted_cleared: u32,
    wanted_disabled: bool,
    police_ignore: bool,
    traffic_calls: u32,
    traffic_this_frame: [f32; 5],
}
static SCENE_STATE: Mutex<SceneState> = Mutex::new(SceneState {
    max_wanted: 5,
    wanted_cleared: 0,
    wanted_disabled: false,
    police_ignore: false,
    traffic_calls: 0,
    traffic_this_frame: [1.0; 5],
});

/// The clock in minutes of the day, when it was set last, and the weathers the
/// title comes from and goes to.
struct Sky {
    minutes: u32,
    set_ms: u32,
    from: u32,
    to: u32,
}
const FOUND_MIN: u32 = 18 * 60 + 40;
const CLEAR: u32 = title::hash("CLEAR");
const RAIN: u32 = title::hash("RAIN");
/// The title's own name for CLEAR leads to this one.
const OWN_CLEAR: u32 = 0x1234_5678;
static SKY: Mutex<Sky> = Mutex::new(Sky { minutes: FOUND_MIN, set_ms: 0, from: 0x55, to: RAIN });
static WEATHERS: [[u32; title::WEATHER_SIZE / 4]; 3] = [entry(0x55), entry(RAIN), entry(OWN_CLEAR)];
static PAIRS: [[u32; 2]; 1] = [[CLEAR, OWN_CLEAR]];

const fn entry(hash: u32) -> [u32; title::WEATHER_SIZE / 4] {
    let mut e = [0; title::WEATHER_SIZE / 4];
    e[0] = hash;
    e
}

/// A minute of the title takes 2 s, as in the real one.
fn clock(sky: &Sky) -> u32 {
    let ms = word(title::ENGINE_MS).load(SeqCst);
    (sky.minutes + ms.saturating_sub(sky.set_ms) / 2000) % (24 * 60)
}

fn option(name: &str) -> Option<String> {
    std::env::args().find_map(|a| a.strip_prefix(&format!("{name}=")).map(String::from))
}

fn number(name: &str, or: u32) -> u32 {
    option(name).and_then(|v| v.parse().ok()).unwrap_or(or)
}

fn wrong(what: &str) {
    eprintln!("wrong call: {what}");
    WRONG_CALL.store(true, SeqCst);
}

const PLAYER: [f32; 3] = [498.0, 698.0, 29.0];
/// How high the flight is, how fast, and how long the picture stays black
/// after the cut: as recorded by the probe (SOURCES.md).
const FLIGHT_M: f32 = 126.0;
const FLIGHT_M_S: f32 = 11.9;
const BLACK_MS: u32 = 2200;

/// When the flight ends. Without the option there is none.
fn cut_ms() -> u32 {
    match number("fly", 0) * 1000 {
        0 => 0,
        ms => ENTERED_MS.load(SeqCst) + ms,
    }
}

fn in_start_screens() -> bool {
    ENTERS.load(SeqCst) < number("enter", 0)
}

/// The title still loads: the flight, or the black picture after it.
fn loading() -> bool {
    cut_ms() > 0 && word(title::ENGINE_MS).load(SeqCst) < cut_ms() + BLACK_MS
}

/// The game's own camera. After the flight it turns by 90 degrees a second.
fn game_view(ms: u32) -> View {
    let p = PLAYER_STATE.lock().unwrap().pos;
    if ms < cut_ms() {
        let [x, y, z] = p;
        let far = ms as f32 / 1000.0 * FLIGHT_M_S;
        return ([x + far, y, z + FLIGHT_M], [-0.62, 0.0, 2.78]);
    }
    let yaw = runner_camera::route::wrap_deg(f64::from(ms) * 0.09).to_radians();
    ([p[0] + 2.0, p[1] + 2.0, p[2] + 1.0], [-0.1, 0.0, yaw as f32])
}

fn word(rva: usize) -> &'static AtomicU32 {
    // SAFETY: committed in `lay_out`, aligned, never freed.
    unsafe { AtomicU32::from_ptr((BASE.load(SeqCst) + rva) as *mut u32) }
}

// ---- The commands -----------------------------------------------------------

#[repr(C)]
struct Args {
    args: *const u64,
    ret: *mut u64,
    argc: i32,
    retc: i32,
}

fn cells_to_vec(c: &[u64]) -> [f32; 3] {
    [c[0] as u32, (c[0] >> 32) as u32, c[1] as u32].map(f32::from_bits)
}

/// Checks the cells and the moment of a call; gives the argument cells.
unsafe fn given<'a>(a: *mut Args, c: &title::Command) -> &'a [u64] {
    // SAFETY: the DLL hands over a frame with 32 cells each way.
    unsafe {
        if (*a).argc as usize != c.argc || (*a).retc != 4 {
            wrong(c.name);
        }
        if word(title::SCRIPTS_RUN).load(SeqCst) != 1 {
            wrong("outside of the scripts");
        }
        std::slice::from_raw_parts((*a).args, 12)
    }
}

unsafe fn answer(a: *mut Args, v: [f32; 3]) {
    let v = v.map(|f| u64::from(f.to_bits()));
    // SAFETY: as `given`.
    unsafe {
        *(*a).ret = v[0] | v[1] << 32;
        *(*a).ret.add(1) = v[2];
    }
}

fn seen() -> View {
    let lag = number("lag", 1) as usize;
    let h = &CAMERA.lock().unwrap().history;
    h[h.len().saturating_sub(lag)]
}

unsafe extern "system" fn coord(a: *mut Args) {
    // SAFETY: as `given`, also below.
    unsafe {
        given(a, &title::FINAL_COORD);
        answer(a, seen().0);
    }
}
unsafe extern "system" fn rot(a: *mut Args) {
    unsafe {
        if given(a, &title::FINAL_ROT)[0] != 2 {
            wrong("rotation order");
        }
        answer(a, seen().1);
    }
}
unsafe extern "system" fn fov(a: *mut Args) {
    unsafe {
        given(a, &title::FINAL_FOV);
        answer(a, [50.0, 0.0, 0.0]);
    }
}
unsafe extern "system" fn player(a: *mut Args) {
    // SAFETY: as `given`.
    unsafe {
        given(a, &title::PLAYER_PED_ID);
        *(*a).ret = 21;
        *(*a).ret.add(1) = 22;
    }
}
unsafe extern "system" fn place(a: *mut Args) {
    unsafe {
        if given(a, &title::ENTITY_COORDS)[..3] != [21, 22, 0] {
            wrong("GET_ENTITY_COORDS cells");
        }
        answer(a, PLAYER_STATE.lock().unwrap().pos);
    }
}
unsafe extern "system" fn heading(a: *mut Args) {
    unsafe {
        if given(a, &title::ENTITY_HEADING)[..2] != [21, 22] {
            wrong("GET_ENTITY_HEADING cells");
        }
        *(*a).ret = u64::from(PLAYER_STATE.lock().unwrap().heading.to_bits());
    }
}
unsafe extern "system" fn tasks_clear(a: *mut Args) {
    unsafe {
        if given(a, &title::TASKS_CLEAR)[..4] != [21, 22, 0, 0] {
            wrong("CLEAR_PED_TASKS_IMMEDIATELY cells");
        }
        PLAYER_STATE.lock().unwrap().tasks_cleared += 1;
    }
}
unsafe extern "system" fn teleport_start(a: *mut Args) {
    unsafe {
        let c = given(a, &title::TELEPORT_START);
        if c[0] != 0 || c[4..10] != [1, 0, 0, 0, 0, 0] {
            wrong("START_PLAYER_TELEPORT cells");
        }
        let mut to = cells_to_vec(&c[1..3]);
        let h = f32::from_bits(c[3] as u32);
        let frame = word(title::ENGINE_FRAME).load(SeqCst);
        let mut ps = PLAYER_STATE.lock().unwrap();
        if option("tpfail").as_deref() == Some("wrong_pos") {
            to[0] += 50.0;
        }
        ps.pos = to;
        ps.heading = h;
        ps.tp_until_frame = if option("tpfail").as_deref() == Some("hang") {
            u32::MAX
        } else {
            frame.saturating_add(4)
        };
    }
}
unsafe extern "system" fn teleport_on(a: *mut Args) {
    unsafe {
        given(a, &title::TELEPORT_ON);
        let frame = word(title::ENGINE_FRAME).load(SeqCst);
        let on = frame < PLAYER_STATE.lock().unwrap().tp_until_frame;
        *(*a).ret = u64::from(on);
    }
}
unsafe extern "system" fn teleport_stop(a: *mut Args) {
    unsafe {
        given(a, &title::TELEPORT_STOP);
        PLAYER_STATE.lock().unwrap().tp_until_frame = 0;
    }
}
unsafe extern "system" fn ground_loaded(a: *mut Args) {
    unsafe {
        if given(a, &title::ENTITY_GROUND_LOADED)[..2] != [21, 22] {
            wrong("HAS_COLLISION_LOADED_AROUND_ENTITY cells");
        }
        *(*a).ret = 1;
    }
}
unsafe extern "system" fn entity_invincible(a: *mut Args) {
    unsafe {
        let c = given(a, &title::ENTITY_INVINCIBLE);
        if c[..2] != [21, 22] || c[2] > 1 {
            wrong("SET_ENTITY_INVINCIBLE cells");
        }
        let mut ps = PLAYER_STATE.lock().unwrap();
        ps.invincible = c[2] == 1;
        if ps.invincible {
            ps.invincible_on_calls += 1;
        }
    }
}

unsafe fn given_scanned<'a>(a: *mut Args, c: &title::ScannedCommand) -> &'a [u64] {
    unsafe {
        if (*a).argc as usize != c.argc || (*a).retc != 4 {
            wrong(c.name);
        }
        if word(title::SCRIPTS_RUN).load(SeqCst) != 1 {
            wrong("outside of the scripts");
        }
        std::slice::from_raw_parts((*a).args, 12)
    }
}

unsafe extern "system" fn clear_wanted(a: *mut Args) {
    unsafe {
        if given_scanned(a, &title::CLEAR_WANTED)[..2] != [21, 22] {
            wrong("CLEAR_PLAYER_WANTED_LEVEL cells");
        }
        SCENE_STATE.lock().unwrap().wanted_cleared += 1;
    }
}
unsafe extern "system" fn get_max_wanted(a: *mut Args) {
    unsafe {
        given_scanned(a, &title::GET_MAX_WANTED);
        *(*a).ret = u64::from(SCENE_STATE.lock().unwrap().max_wanted);
    }
}
unsafe extern "system" fn set_max_wanted(a: *mut Args) {
    unsafe {
        let c = given_scanned(a, &title::SET_MAX_WANTED);
        if c[0] > 6 {
            wrong("SET_MAX_WANTED_LEVEL cells");
        }
        SCENE_STATE.lock().unwrap().max_wanted = c[0] as u32;
    }
}
unsafe extern "system" fn police_ignore(a: *mut Args) {
    unsafe {
        let c = given_scanned(a, &title::POLICE_IGNORE);
        if c[..2] != [21, 22] || c[2] > 1 {
            wrong("SET_POLICE_IGNORE_PLAYER cells");
        }
        SCENE_STATE.lock().unwrap().police_ignore = c[2] == 1;
    }
}
unsafe extern "system" fn disable_wanted(a: *mut Args) {
    unsafe {
        let c = given_scanned(a, &title::DISABLE_WANTED);
        if c[..2] != [21, 22] || c[2] > 1 {
            wrong("_SET_DISABLE_PLAYER_WANTED_LEVEL cells");
        }
        SCENE_STATE.lock().unwrap().wanted_disabled = c[2] == 1;
    }
}
unsafe fn set_density(a: *mut Args, idx: usize) {
    unsafe {
        let c = given_scanned(a, &title::TRAFFIC_CMDS[idx]);
        let v = f32::from_bits(c[0] as u32);
        if !v.is_finite() || !(0.0..=1.0).contains(&v) {
            wrong(title::TRAFFIC_CMDS[idx].name);
        }
        let mut s = SCENE_STATE.lock().unwrap();
        s.traffic_calls += 1;
        s.traffic_this_frame[idx] = v;
    }
}
unsafe extern "system" fn density_0(a: *mut Args) {
    unsafe { set_density(a, 0) };
}
unsafe extern "system" fn density_1(a: *mut Args) {
    unsafe { set_density(a, 1) };
}
unsafe extern "system" fn density_2(a: *mut Args) {
    unsafe { set_density(a, 2) };
}
unsafe extern "system" fn density_3(a: *mut Args) {
    unsafe { set_density(a, 3) };
}
unsafe extern "system" fn density_4(a: *mut Args) {
    unsafe { set_density(a, 4) };
}
unsafe extern "system" fn request_collision(a: *mut Args) {
    unsafe {
        given_scanned(a, &title::REQUEST_COLLISION);
    }
}
/// Ground at 5 m, but none west of 0.
unsafe extern "system" fn ground_z(a: *mut Args) {
    unsafe {
        let c = given_scanned(a, &title::GROUND_Z);
        let at = cells_to_vec(c);
        if at[2] != 1000.0 || c[2] % 4 != 0 || c[3] % 16 != 0 {
            wrong("GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD cells");
        }
        if at[0] >= 0.0 {
            (c[2] as usize as *mut f32).write(5.0);
            (c[3] as usize as *mut [f32; 3]).write([0.0, 0.0, 1.0]);
            *(*a).ret = 1;
        }
    }
}
/// A road along x from 90 m to 110 m.
unsafe extern "system" fn on_road(a: *mut Args) {
    unsafe {
        let c = given_scanned(a, &title::ON_ROAD);
        let at = cells_to_vec(c);
        if at[2] != 5.0 || c[2..4] != [0, 0] {
            wrong("IS_POINT_ON_ROAD cells");
        }
        *(*a).ret = u64::from((90.0..=110.0).contains(&at[0]));
    }
}
/// Water at 0.5 m west of 0 only.
unsafe extern "system" fn water_height(a: *mut Args) {
    unsafe {
        let c = given_scanned(a, &title::WATER_HEIGHT);
        if cells_to_vec(c)[0] < 0.0 {
            (c[2] as usize as *mut f32).write(0.5);
            *(*a).ret = 1;
        }
    }
}

unsafe extern "system" fn put(a: *mut Args) {
    let c = unsafe { given(a, &title::SET_CAM_PARAMS) };
    if loading() {
        wrong("a camera is put while the title loads");
    }
    let mut camera = CAMERA.lock().unwrap();
    let first = camera.put.is_none();
    let fov_val = f32::from_bits(c[5] as u32);
    if c[0] != 7 || !(1.0..=170.0).contains(&fov_val) || c[6..10] != [0, 0, 0, 2] || c[11] != 0 {
        wrong("SET_CAM_PARAMS cells");
    }
    if first && c[10] != 1 {
        wrong("the first put is no cut");
    }
    let n = PUTS.fetch_add(1, SeqCst);
    let stick = number("stick", u32::MAX);
    if !(stick..stick.saturating_add(40)).contains(&n) {
        camera.put = Some((cells_to_vec(&c[1..]), cells_to_vec(&c[3..])));
    }
    if n == number("taken", u32::MAX) {
        camera.shown = false;
    }
}
unsafe extern "system" fn active(a: *mut Args) {
    let c = unsafe { given(a, &title::SET_CAM_ACTIVE) };
    CAMERA.lock().unwrap().active = c[..2] == [7, 1];
}
unsafe extern "system" fn show(a: *mut Args) {
    let c = unsafe { given(a, &title::RENDER_SCRIPT_CAMS) };
    if c[1..6] != [0, 0, 1, 0, 0] {
        wrong("RENDER_SCRIPT_CAMS cells");
    }
    CAMERA.lock().unwrap().shown = c[0] == 1;
}
unsafe extern "system" fn destroy(a: *mut Args) {
    let c = unsafe { given(a, &title::DESTROY_CAM) };
    let mut camera = CAMERA.lock().unwrap();
    if c[..2] != [7, 1] || !camera.made {
        wrong("DESTROY_CAM");
    }
    camera.made = false;
    camera.active = false;
    camera.put = None;
}
unsafe extern "system" fn focus(a: *mut Args) {
    let c = unsafe { given(a, &title::SET_FOCUS) };
    if c[2..4] != [0, 0] {
        wrong("SET_FOCUS cells");
    }
    CAMERA.lock().unwrap().focus = true;
}
unsafe extern "system" fn clear_focus(a: *mut Args) {
    unsafe { given(a, &title::CLEAR_FOCUS) };
    CAMERA.lock().unwrap().focus = false;
}

unsafe extern "system" fn set_clock(a: *mut Args) {
    let c = unsafe { given(a, &title::SET_CLOCK) };
    if c[0] > 23 || c[1] > 59 || c[2..4] != [0, 0] {
        wrong("SET_CLOCK_TIME cells");
    }
    let mut sky = SKY.lock().unwrap();
    (sky.minutes, sky.set_ms) =
        (c[0] as u32 * 60 + c[1] as u32, word(title::ENGINE_MS).load(SeqCst));
}
unsafe extern "system" fn set_weather(a: *mut Args) {
    let c = unsafe { given(a, &title::SET_WEATHER) };
    let known = WEATHERS.iter().any(|w| u64::from(w[0]) == c[0]);
    if c[1..7] != [1, 1, 0, 0, 0, 1] || !known {
        wrong("SET_WEATHER_TYPE cells");
    }
    if PUTS.load(SeqCst) < number("sky", u32::MAX) {
        let mut sky = SKY.lock().unwrap();
        (sky.from, sky.to) = (c[0] as u32, c[0] as u32);
    }
}
unsafe extern "system" fn next_weather(a: *mut Args) {
    unsafe {
        given(a, &title::NEXT_WEATHER);
        *(*a).ret = u64::from(SKY.lock().unwrap().to);
    }
}
unsafe extern "system" fn prev_weather(a: *mut Args) {
    unsafe {
        given(a, &title::PREV_WEATHER);
        *(*a).ret = u64::from(SKY.lock().unwrap().from);
    }
}

unsafe extern "system" fn take(lock: usize) {
    if lock != BASE.load(SeqCst) + title::LOCK {
        wrong("lock");
    }
    LOCKED_BY.store(unsafe { GetCurrentThreadId() }, SeqCst);
}
unsafe extern "system" fn give(_: usize) {
    LOCKED_BY.store(0, SeqCst);
}
unsafe extern "system" fn new_camera(made: *mut u32, kind: u32, _: bool) -> *mut u32 {
    let mut camera = CAMERA.lock().unwrap();
    let locked = LOCKED_BY.load(SeqCst) == unsafe { GetCurrentThreadId() };
    if !locked || camera.made || kind != title::hash("default_scripted_camera") {
        wrong("new camera");
    }
    camera.made = true;
    // SAFETY: the number stands behind four words.
    unsafe { *made.add(4) = 7 };
    made
}

// ---- The scripts --------------------------------------------------------------

type RunScript = unsafe extern "system" fn(usize, usize, usize, usize, usize, usize) -> usize;

/// Runs a script through table entry `i`, as the title does.
fn run_entry(i: usize, nested: usize) {
    let at = (BASE.load(SeqCst) + title::ENTRIES[i]) as *const RunScript;
    // SAFETY: the entry holds our routine or the DLL's hook.
    let sum = unsafe { at.read_volatile()(nested, 1, 2, 3, 4, 5) };
    if sum != 15 + nested {
        wrong("the script's answer or its arguments");
    }
}

unsafe extern "system" fn run_script(
    nested: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
) -> usize {
    if nested > 0 {
        // A script that runs another one.
        run_entry(nested % 4, nested - 1);
        return b + c + d + e + f + nested;
    }
    b + c + d + e + f
}

// ---- The image ------------------------------------------------------------------

/// Commits the pages from `rva` on; a second time changes nothing.
unsafe fn commit(base: usize, rva: usize, size: usize) -> *mut u8 {
    let at = base + rva;
    let from = at & !(PAGE - 1);
    // SAFETY: inside the reserved block.
    let p = unsafe {
        VirtualAlloc(from as *const c_void, at + size - from, MEM_COMMIT, PAGE_EXECUTE_READWRITE)
    };
    assert!(!p.is_null());
    at as *mut u8
}

/// `mov rax, to; jmp rax`, and the number behind it.
unsafe fn stub(base: usize, rva: usize, to: usize, number: u64) {
    // SAFETY: committed for this size.
    unsafe {
        let p = commit(base, rva, title::NUMBER_WITHIN);
        let mut code = vec![0x48, 0xb8];
        code.extend(to.to_le_bytes());
        code.extend([0xff, 0xe0]);
        code.extend(number.to_le_bytes());
        p.copy_from_nonoverlapping(code.as_ptr(), code.len());
    }
}

unsafe fn lay_out() -> usize {
    let size = title::IMAGE_SIZE as usize;
    let kind = option("image").unwrap_or_default();
    // SAFETY: a new block, written only where it was committed.
    unsafe {
        let base = VirtualAlloc(std::ptr::null(), size, MEM_RESERVE, PAGE_READWRITE) as usize;
        assert!(base != 0);
        let head = commit(base, 0, PAGE);
        let word = |at: usize, v: u32| head.add(at).cast::<u32>().write_unaligned(v);
        let half = |at: usize, v: u16| head.add(at).cast::<u16>().write_unaligned(v);
        half(0, 0x5a4d);
        word(0x3c, 0x80);
        word(0x80, 0x4550);
        half(0x80 + 6, 1); // NumberOfSections
        word(0x88, title::PE_TIMESTAMP + u32::from(kind == "stamp"));
        half(0x80 + 20, 0xF0); // SizeOfOptionalHeader (PE64)
        word(0x80 + 0x50, size as u32 - if kind == "size" { PAGE as u32 } else { 0 });
        if kind == "twice" {
            let other = VirtualAlloc(std::ptr::null(), size, MEM_RESERVE, PAGE_READWRITE) as usize;
            assert!(other != 0);
            commit(other, 0, PAGE).copy_from_nonoverlapping(head, PAGE);
        }
        // One executable `.text` section at 0x2000..0x4000 for scanned natives.
        let sec = 0x80 + 24 + 0xF0;
        word(sec + 8, 0x2000); // VirtualSize
        word(sec + 12, 0x2000); // VirtualAddress
        word(sec + 36, 0x6000_0020); // IMAGE_SCN_MEM_EXECUTE | READ | CODE
        let text_sec = commit(base, 0x2000, 0x2000);
        std::ptr::write_bytes(text_sec, 0xCC, 0x2000);
        let scanned_cmds: [(title::ScannedCommand, unsafe extern "system" fn(*mut Args)); 14] = [
            (title::CLEAR_WANTED, clear_wanted),
            (title::GET_MAX_WANTED, get_max_wanted),
            (title::SET_MAX_WANTED, set_max_wanted),
            (title::POLICE_IGNORE, police_ignore),
            (title::DISABLE_WANTED, disable_wanted),
            (title::VEH_DENSITY, density_0),
            (title::RAND_VEH_DENSITY, density_1),
            (title::PARKED_VEH_DENSITY, density_2),
            (title::PED_DENSITY, density_3),
            (title::SCENARIO_PED_DENSITY, density_4),
            (title::REQUEST_COLLISION, request_collision),
            (title::GROUND_Z, ground_z),
            (title::WATER_HEIGHT, water_height),
            (title::ON_ROAD, on_road),
        ];
        if option("noscene").as_deref() != Some("1") {
            for (i, (c, f)) in scanned_cmds.into_iter().enumerate() {
                let code = scan::make_test_handler(c.number, f as usize);
                let dst = text_sec.add(0x100 + i * 0x100);
                dst.copy_from_nonoverlapping(code.as_ptr(), code.len());
            }
        }

        for c in title::CHECKED_ONLY {
            stub(base, c.rva, 0, c.number);
        }
        let commands: [(title::Command, unsafe extern "system" fn(*mut Args)); 22] = [
            (title::SET_CAM_PARAMS, put),
            (title::SET_CAM_ACTIVE, active),
            (title::RENDER_SCRIPT_CAMS, show),
            (title::DESTROY_CAM, destroy),
            (title::SET_FOCUS, focus),
            (title::CLEAR_FOCUS, clear_focus),
            (title::FINAL_COORD, coord),
            (title::FINAL_ROT, rot),
            (title::FINAL_FOV, fov),
            (title::PLAYER_PED_ID, player),
            (title::ENTITY_COORDS, place),
            (title::SET_CLOCK, set_clock),
            (title::SET_WEATHER, set_weather),
            (title::NEXT_WEATHER, next_weather),
            (title::PREV_WEATHER, prev_weather),
            (title::ENTITY_HEADING, heading),
            (title::TASKS_CLEAR, tasks_clear),
            (title::TELEPORT_START, teleport_start),
            (title::TELEPORT_ON, teleport_on),
            (title::TELEPORT_STOP, teleport_stop),
            (title::ENTITY_GROUND_LOADED, ground_loaded),
            (title::ENTITY_INVINCIBLE, entity_invincible),
        ];
        for (c, f) in commands {
            stub(base, c.rva, f as usize, c.number);
        }
        stub(base, title::RUN_SCRIPT, run_script as RunScript as usize, 0);
        stub(base, title::LOCK_TAKE, take as *const () as usize, 0);
        stub(base, title::LOCK_GIVE, give as *const () as usize, 0);
        stub(base, title::NEW_CAMERA, new_camera as *const () as usize, 0);
        commit(base, title::LOCK, 8);
        commit(base, title::SCRIPTS_RUN, 8);
        commit(base, title::ENGINE_MS, 8);
        commit(base, title::PLAYER_OBJECT, 8);
        commit(base, title::HOUR, 8);
        for ((count, at), n, table) in [
            (title::WEATHERS, WEATHERS.len(), WEATHERS.as_ptr() as usize),
            (title::WEATHER_PAIRS, PAIRS.len(), PAIRS.as_ptr() as usize),
        ] {
            commit(base, count, 4).cast::<u32>().write(n as u32);
            commit(base, at, 8).cast::<usize>().write(table);
        }
        for rva in title::ENTRIES {
            commit(base, rva, 8).cast::<usize>().write(base + title::RUN_SCRIPT);
        }
        if option("entry").as_deref() == Some("bad") {
            // A valid routine at another address, so the dummy's own scripts
            // stay alive until the starter rejects the table.
            let wrong = base + title::RUN_SCRIPT + 0x20;
            stub(base, title::RUN_SCRIPT + 0x20, run_script as RunScript as usize, 0);
            ((base + title::ENTRIES[2]) as *mut usize).write(wrong);
        }
        // Read only, as in the real image.
        let mut old = 0;
        for rva in title::ENTRIES {
            VirtualProtect((base + rva) as *const c_void, 8, PAGE_READONLY, &mut old);
        }
        base
    }
}

// ---- The game ---------------------------------------------------------------------

/// The frame whose scripts the second thread may run, and has run.
static GO: AtomicU32 = AtomicU32::new(0);
static RAN: AtomicU32 = AtomicU32::new(0);

fn second_thread() {
    let mut frame = 0;
    loop {
        while GO.load(SeqCst) == frame {
            std::thread::sleep(Duration::from_micros(300));
        }
        frame = GO.load(SeqCst);
        for i in 0..4 {
            run_entry(i, 0);
        }
        RAN.store(frame, SeqCst);
    }
}

fn play() {
    let begun = Instant::now();
    let busy_ms = number("busy", 0);
    if busy_ms > 0 {
        COMPILING.store(true, SeqCst);
        let cpus =
            std::thread::available_parallelism().map(std::num::NonZeroUsize::get).unwrap_or(1);
        // Use ~65 % of logical processors (> 50 %) while leaving cores free
        // for other threads and parallel tests.
        let workers = ((cpus * 13) / 20).max(cpus / 2 + 1).min(cpus);
        for _ in 0..workers {
            std::thread::spawn(move || {
                let mut acc = 0u64;
                while COMPILING.load(SeqCst) {
                    for _ in 0..10_000 {
                        acc = std::hint::black_box(acc.wrapping_add(1));
                    }
                }
            });
        }
    }
    let frame_s = 1.0 / f64::from(number("fps", 60));
    let (pause, inside, outside) =
        (number("pause", u32::MAX), number("inside", u32::MAX), number("outside", u32::MAX));
    let mut flying = number("fly", 0) > 0;
    let mut gone = false;
    CAMERA.lock().unwrap().history.push(game_view(0));
    std::thread::spawn(second_thread);
    for frame in 1..u32::MAX {
        let ms = begun.elapsed().as_millis() as u32;
        if busy_ms > 0 && ms >= busy_ms {
            COMPILING.store(false, SeqCst);
        }
        let compiling = COMPILING.load(SeqCst);
        word(title::ENGINE_MS).store(ms, SeqCst);
        word(title::ENGINE_FRAME).store(frame, SeqCst);
        let mut sky = SKY.lock().unwrap();
        if PUTS.load(SeqCst) >= number("sky", u32::MAX) {
            // The title goes on to a weather of its own.
            sky.to = RAIN;
        }
        let minutes = clock(&sky);
        drop(sky);
        word(title::HOUR).store(minutes / 60, SeqCst);
        word(title::MINUTE).store(minutes % 60, SeqCst);
        if !gone {
            word(title::PLAYER_OBJECT).store(u32::from(!in_start_screens() && !compiling), SeqCst);
        }
        if PUTS.load(SeqCst) >= inside && !gone {
            gone = true;
            // The DLL is the only one that reads the player: it crashes.
            let page = (BASE.load(SeqCst) + title::PLAYER_OBJECT) & !(PAGE - 1);
            // SAFETY: a committed page that this program does not use again.
            unsafe { VirtualFree(page as *mut c_void, PAGE, MEM_DECOMMIT) };
        }
        if frame >= outside {
            // SAFETY: none. This is the crash that the test asks for.
            unsafe { (std::hint::black_box(0) as *mut u32).write_volatile(0) };
        }
        if PUTS.load(SeqCst) < pause {
            // Per-frame density multipliers reset to natural (1.0) each frame.
            SCENE_STATE.lock().unwrap().traffic_this_frame = [1.0; 5];
            word(title::SCRIPTS_RUN).store(1, SeqCst);
            GO.store(frame, SeqCst);
            for i in 0..8 {
                run_entry(i % 4, i % 3);
            }
            while RAN.load(SeqCst) != frame {
                std::thread::sleep(Duration::from_micros(300));
            }
            word(title::SCRIPTS_RUN).store(0, SeqCst);
        }
        let mut camera = CAMERA.lock().unwrap();
        if flying && !in_start_screens() && ms >= cut_ms() {
            // The title takes the camera for its own cut, whoever has it.
            flying = false;
            camera.shown = false;
        }
        let ours = camera.put.filter(|_| camera.made && camera.active && camera.shown);
        camera.history.push(ours.unwrap_or(game_view(ms)));
        drop(camera);
        let next = f64::from(frame) * frame_s - begun.elapsed().as_secs_f64();
        std::thread::sleep(Duration::from_secs_f64(next.max(0.0)));
    }
}

/// Clock and weather are what they were. The clock runs on, so a few minutes
/// more are good.
fn sky_is_back() -> bool {
    let sky = SKY.lock().unwrap();
    let untouched = PUTS.load(SeqCst) == 0;
    (untouched || sky.to == RAIN) && (FOUND_MIN..FOUND_MIN + 30).contains(&clock(&sky))
}

fn exit_code() -> i32 {
    let camera = CAMERA.lock().unwrap();
    let ps = PLAYER_STATE.lock().unwrap();
    let sc = SCENE_STATE.lock().unwrap();
    println!(
        "scene_summary invincible_calls={} wanted_cleared={} traffic_calls={}",
        ps.invincible_on_calls, sc.wanted_cleared, sc.traffic_calls
    );
    let scene_back = !ps.invincible
        && !sc.wanted_disabled
        && !sc.police_ignore
        && sc.max_wanted == 5
        && sc.traffic_this_frame.iter().all(|v| (*v - 1.0).abs() < 1e-6);
    if WRONG_CALL.load(SeqCst) {
        7
    } else if camera.made || camera.shown || camera.focus || !scene_back || !sky_is_back() {
        8
    } else {
        number("exit", 0) as i32
    }
}

unsafe extern "system" fn window(w: HWND, message: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    if message == WM_CLOSE && number("deaf", 0) == 1 {
        return 0;
    }
    if message == WM_CLOSE {
        std::process::exit(exit_code());
    }
    if message == WM_KEYDOWN && a == usize::from(VK_RETURN) {
        if !in_start_screens() && !COMPILING.load(SeqCst) {
            wrong("a key in the running world");
        }
        ENTERS.fetch_add(1, SeqCst);
        ENTERED_MS.store(word(title::ENGINE_MS).load(SeqCst), SeqCst);
        println!("Enter");
    }
    // SAFETY: the system's own arguments.
    unsafe { DefWindowProcW(w, message, a, b) }
}

fn main() {
    if let Some(session) = present_mon::after("--session_name") {
        std::process::exit(present_mon::run(&session));
    }
    launcher::mark();
    if let Some(kind) = option("launch") {
        std::process::exit(launcher::run(&kind));
    }
    launcher::load();
    prepare::run();
    // SAFETY: a window of our own that never takes the focus.
    unsafe {
        // A wanted crash must not reach Windows error reporting.
        SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS);
        BASE.store(lay_out(), SeqCst);
        // Decimal, so that the starter reads it without a prefix.
        if number("silent", 0) == 0 {
            println!("image {} {}", BASE.load(SeqCst), std::process::id());
        }
        std::thread::spawn(play);

        std::thread::spawn(|| {
            // Nothing is left behind if a test gives up.
            std::thread::sleep(Duration::from_secs(120));
            std::process::exit(9);
        });
        std::thread::sleep(Duration::from_millis(u64::from(number("window", 0))));

        let name = windows_sys::core::w!("meridian-runner dummy");
        let class =
            WNDCLASSW { lpfnWndProc: Some(window), lpszClassName: name, ..std::mem::zeroed() };
        RegisterClassW(&class);
        let none = std::ptr::null_mut;
        let w = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            name,
            name,
            WS_POPUP,
            0,
            0,
            60,
            20,
            none(),
            none(),
            none(),
            std::ptr::null(),
        );
        ShowWindow(w, SW_SHOWNOACTIVATE);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, none(), 0, 0) > 0 {
            DispatchMessageW(&m);
        }
    }
}
