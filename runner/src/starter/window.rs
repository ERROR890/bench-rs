// SPDX-License-Identifier: GPL-3.0-only
//! The recorder's small window. It keeps the keyboard focus, so that the
//! keys move only the camera and never reach the game.
//!
//! It reads the ordinary key messages of its own window and nothing else: no
//! hook, no raw input, no question about keys that go elsewhere. It lives in a
//! process of its own (see [`super::window_process`]), and there on a thread
//! of its own, so that dragging it does not stop the recording.
//!
//! It is always on top. Both builds show their picture in an ordinary window
//! that covers the screen without being always on top itself (SOURCES.md), so
//! Windows draws this one above it. The game's window is left as it is.

use std::mem::{size_of, zeroed};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, COLOR_WINDOW, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    DT_END_ELLIPSIS, DT_NOPREFIX, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetMonitorInfoW, GetSysColorBrush, HDC, InvalidateRect, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MonitorFromWindow, PAINTSTRUCT, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
    SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW, HWND_TOPMOST,
    IDC_ARROW, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_KEYUP, WM_KILLFOCUS, WM_NCCREATE, WM_PAINT, WM_PRINTCLIENT, WM_SETFOCUS, WM_SYSKEYUP,
    WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU,
};
use windows_sys::core::w;

use crate::recorder::Command;
use crate::steer::key;

/// What the recorder shows in its window.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Panel {
    pub state: String,
    pub place: String,
    /// The last refused command or other news.
    pub news: String,
    pub recording: bool,
}

/// Where the person sits. The tests have one of their own without a window.
pub trait Cockpit {
    /// The held keys, as [`key`] bits. None without the focus.
    fn keys(&self) -> u32;
    /// The commands since the last question, the oldest first.
    fn pressed(&self) -> Vec<Command>;
    /// The keyboard goes here.
    fn has_focus(&self) -> bool;
    /// Why there is no window any more, once it has failed for good.
    fn failed(&self) -> Option<String>;
    fn show(&self, panel: Panel);
}

/// The keyboard as seen by the window.
#[derive(Debug, Default)]
pub struct Keyboard {
    focus: bool,
    held: u32,
}

impl Keyboard {
    /// The focus came or went. Either way no key counts as held: Windows
    /// repeats one that is still down.
    pub fn focus(&mut self, focus: bool) {
        *self = Keyboard { focus, held: 0 };
    }

    /// A key went down, or repeats itself. Answers with its command.
    pub fn down(&mut self, code: u16, repeats: bool) -> Option<Command> {
        if !self.focus {
            return None;
        }
        self.held |= bit(code);
        match code {
            _ if repeats => None,
            R => Some(Command::Toggle),
            VK_ESCAPE => Some(Command::Stop),
            _ => None,
        }
    }

    pub fn up(&mut self, code: u16) {
        self.held &= !bit(code);
    }

    pub fn held(&self) -> u32 {
        self.held
    }
}

/// The code of a letter key is the letter.
const R: u16 = b'R' as u16;

fn bit(code: u16) -> u32 {
    const KEYS: [(u16, u32); 12] = [
        (b'W' as u16, key::FORWARD),
        (b'A' as u16, key::LEFT),
        (b'S' as u16, key::BACK),
        (b'D' as u16, key::RIGHT),
        (b'E' as u16, key::UP),
        (b'Q' as u16, key::DOWN),
        (VK_LEFT, key::TURN_LEFT),
        (VK_RIGHT, key::TURN_RIGHT),
        (VK_UP, key::LOOK_UP),
        (VK_DOWN, key::LOOK_DOWN),
        (VK_SHIFT, key::FASTER),
        (VK_CONTROL, key::SLOWER),
    ];
    KEYS.iter().find(|k| k.0 == code).map_or(0, |k| k.1)
}

/// The size of the inside, and the distance from the edges of the screen.
const SIZE: (i32, i32) = (340, 196);
const EDGE: i32 = 12;
/// How often the window shows that it answers, and for how long that counts.
const TIMER_MS: u32 = 50;
const ANSWERS_MS: u64 = 1000;
/// Our own message: the recording is over.
const LEAVE: u32 = WM_APP;
#[cfg(test)]
const PANIC: u32 = WM_APP + 1;

/// The lower right corner of the free part of the screen. The builds' own
/// displays are in the corners on the left.
pub fn corner(free: RECT, (width, height): (i32, i32)) -> (i32, i32) {
    let x = (free.right - width - EDGE).max(free.left);
    let y = (free.bottom - height - EDGE).max(free.top);
    (x, y)
}

/// What the window's thread and the recorder share.
#[derive(Default)]
struct Inside {
    keyboard: Mutex<Keyboard>,
    commands: Mutex<Vec<Command>>,
    panel: Mutex<Panel>,
    /// `GetTickCount64` at the last timer message; 0 before the first one.
    beat: AtomicU64,
    /// The text of a panic in the window's callback. After one it does
    /// nothing any more.
    failed: Mutex<Option<String>>,
}

/// A panic elsewhere is no reason to lose the keyboard.
pub(super) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tick() -> u64 {
    // SAFETY: no arguments.
    unsafe { GetTickCount64() }
}

pub struct Window {
    inside: Arc<Inside>,
    /// The window's handle; it belongs to `thread`.
    handle: isize,
    thread: JoinHandle<()>,
}

impl Window {
    /// Opens the window on the screen of `game`. If `front`, it is brought to
    /// the front, once; Windows may refuse that, and then a person has to
    /// click on it. If not, it stays hidden (for the tests).
    pub fn open(game: Option<HWND>, front: bool) -> Result<Window, String> {
        let inside = Arc::new(Inside::default());
        let (say, hear) = mpsc::channel();
        let (theirs, game) = (inside.clone(), game.map_or(0, |g| g as isize));
        let thread = std::thread::spawn(move || {
            // SAFETY: `theirs` lives as long as this thread, and so does the
            // window.
            unsafe {
                let window = create(&theirs, game as HWND);
                let _ = say.send(window as isize);
                if window.is_null() {
                    return;
                }
                if front {
                    // Not `ShowWindow`: its first call does what the program
                    // that started us has asked for, and that may be to hide.
                    let how = SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
                    SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0, how);
                    SetForegroundWindow(window);
                    // The first picture before anybody hears of the window.
                    RedrawWindow(window, null(), null_mut(), RDW_INVALIDATE | RDW_UPDATENOW);
                }
                let mut m: MSG = zeroed();
                while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
        });
        match hear.recv() {
            Ok(handle) if handle != 0 => Ok(Window { inside, handle, thread }),
            _ => Err("the recorder's window can't be made".into()),
        }
    }

    pub fn handle(&self) -> HWND {
        self.handle as HWND
    }

    /// The window has dealt with a message a moment ago. Not before it was
    /// drawn for the first time.
    pub fn answers(&self) -> bool {
        tick().saturating_sub(self.inside.beat.load(SeqCst)) < ANSWERS_MS
    }
}

impl Cockpit for Window {
    fn keys(&self) -> u32 {
        lock(&self.inside.keyboard).held()
    }

    fn pressed(&self) -> Vec<Command> {
        std::mem::take(&mut lock(&self.inside.commands))
    }

    fn has_focus(&self) -> bool {
        lock(&self.inside.keyboard).focus
    }

    fn failed(&self) -> Option<String> {
        lock(&self.inside.failed).clone()
    }

    fn show(&self, panel: Panel) {
        let mut old = lock(&self.inside.panel);
        if *old != panel {
            *old = panel;
            // SAFETY: our own window.
            unsafe { InvalidateRect(self.handle(), null(), 0) };
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: our own window; it is destroyed on its own thread.
        unsafe { PostMessageW(self.handle(), LEAVE, 0, 0) };
        // A window that hangs is left to the end of the process.
        for _ in 0..100 {
            if self.thread.is_finished() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// # Safety
/// `inside` outlives the window.
unsafe fn create(inside: &Inside, game: HWND) -> HWND {
    // SAFETY: plain calls with structures of our own.
    unsafe {
        let own = GetModuleHandleW(null());
        let name = w!("meridian-runner recorder");
        let class = WNDCLASSW {
            lpfnWndProc: Some(messages),
            hInstance: own,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: name,
            ..zeroed()
        };
        // A second time it fails, and the first one is used.
        RegisterClassW(&class);
        let (style, more) = (WS_POPUP | WS_CAPTION | WS_SYSMENU, WS_EX_TOPMOST);
        let mut r = RECT { left: 0, top: 0, right: SIZE.0, bottom: SIZE.1 };
        AdjustWindowRectEx(&mut r, style, 0, more);
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        let mut screen: MONITORINFO = zeroed();
        screen.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromWindow(game, MONITOR_DEFAULTTOPRIMARY), &mut screen);
        let (x, y) = corner(screen.rcWork, (width, height));
        let data = (&raw const *inside).cast();
        let title = w!("Route recorder");
        let window = CreateWindowExW(
            more,
            name,
            title,
            style,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            own,
            data,
        );
        if !window.is_null() {
            SetTimer(window, 1, TIMER_MS, None);
        }
        window
    }
}

/// Called by Windows. A panic must not go through it: its text is kept, and
/// from then on the window only does what every window does.
unsafe extern "system" fn messages(w: HWND, message: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    // SAFETY: the system's own arguments, and the pointer given to
    // `CreateWindowExW`, which outlives the window.
    unsafe {
        if message == WM_NCCREATE {
            SetWindowLongPtrW(w, GWLP_USERDATA, (*(b as *const CREATESTRUCTW)).lpCreateParams as _);
        }
        let inside = (GetWindowLongPtrW(w, GWLP_USERDATA) as *const Inside).as_ref();
        let ends = matches!(message, LEAVE | WM_DESTROY);
        let inside = inside.filter(|i| ends || lock(&i.failed).is_none());
        let Some(inside) = inside else { return DefWindowProcW(w, message, a, b) };
        match catch_unwind(AssertUnwindSafe(|| answer(inside, w, message, a, b))) {
            Ok(answer) => answer,
            Err(panic) => {
                let text = panic.downcast_ref::<String>().map(String::as_str);
                let text = text.or(panic.downcast_ref::<&str>().copied()).unwrap_or("no text");
                *lock(&inside.failed) = Some(format!("a panic at message {message:#x}: {text}"));
                0
            }
        }
    }
}

unsafe fn answer(inside: &Inside, w: HWND, message: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    // SAFETY: as `messages`.
    unsafe {
        let command = |c: Command| lock(&inside.commands).push(c);
        match message {
            WM_SETFOCUS | WM_KILLFOCUS => {
                lock(&inside.keyboard).focus(message == WM_SETFOCUS);
                InvalidateRect(w, null(), 0);
            }
            WM_KEYDOWN => {
                let pressed = lock(&inside.keyboard).down(a as u16, b & 1 << 30 != 0);
                pressed.into_iter().for_each(command);
            }
            // With Alt held, letting go of a key is a system message.
            WM_KEYUP | WM_SYSKEYUP => {
                lock(&inside.keyboard).up(a as u16);
                if message == WM_SYSKEYUP {
                    return DefWindowProcW(w, message, a, b);
                }
            }
            // The close button ends the program as Escape does.
            WM_CLOSE => command(Command::Stop),
            WM_TIMER => {
                let now = tick();
                let before = inside.beat.swap(now, SeqCst);
                // Once a second above everything that came on top later.
                if now / 1000 != before / 1000 {
                    let keep = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
                    SetWindowPos(w, HWND_TOPMOST, 0, 0, 0, 0, keep);
                }
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut p: PAINTSTRUCT = zeroed();
                let screen = BeginPaint(w, &mut p);
                paint(inside, w, screen);
                EndPaint(w, &p);
            }
            // A picture for somebody else; also how the tests draw a window
            // that is hidden.
            WM_PRINTCLIENT => paint(inside, w, a as HDC),
            LEAVE => drop(DestroyWindow(w)),
            #[cfg(test)]
            PANIC => panic!("made by a test"),
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(w, message, a, b),
        }
        0
    }
}

const BLACK: COLORREF = 0x0020_2020;
const GREY: COLORREF = 0x0060_6060;
/// Blue, green, red.
const RED: COLORREF = 0x0020_20b0;

unsafe fn paint(inside: &Inside, w: HWND, screen: HDC) {
    let (focus, panel) = (lock(&inside.keyboard).focus, lock(&inside.panel).clone());
    // SAFETY: everything that is made here is deleted here.
    unsafe {
        let mut all: RECT = zeroed();
        GetClientRect(w, &mut all);
        // Drawn beside the screen first, so that nothing flickers.
        let dc = CreateCompatibleDC(screen);
        let picture = CreateCompatibleBitmap(screen, all.right, all.bottom);
        let old = SelectObject(dc, picture);
        FillRect(dc, &all, GetSysColorBrush(COLOR_WINDOW));
        SetBkMode(dc, TRANSPARENT as i32);
        let keys = if focus {
            ("The keys move the camera.", GREY)
        } else {
            ("The camera stands still. Click here to fly it.", RED)
        };
        let state = if panel.recording { RED } else { BLACK };
        // From the top, how much room, the font's height and weight.
        for (y, height, font, text, colour) in [
            (8, 22, (20, true), panel.state.as_str(), state),
            (34, 18, (16, false), panel.place.as_str(), BLACK),
            (54, 34, (16, false), panel.news.as_str(), RED),
            (96, 18, (16, true), keys.0, keys.1),
            (116, 18, (16, false), "W A S D  move        E Q  up, down", BLACK),
            (134, 18, (16, false), "Arrow keys  turn     Shift faster, Ctrl slower", BLACK),
            (152, 18, (16, false), "R  start or end a recording", BLACK),
            (170, 18, (16, false), "Esc  end the program", BLACK),
        ] {
            let line = RECT { left: 12, top: y, right: all.right - 8, bottom: y + height };
            draw(dc, line, font, text, colour);
        }
        BitBlt(screen, 0, 0, all.right, all.bottom, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(picture);
        DeleteDC(dc);
    }
}

unsafe fn draw(
    dc: HDC,
    mut place: RECT,
    (height, bold): (i32, bool),
    text: &str,
    colour: COLORREF,
) {
    if text.is_empty() {
        return;
    }
    // `DrawTextW` reads at the pointer whatever the length is, and an empty
    // `Vec` has none that can be read. The 0 at the end makes sure of it.
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let weight = if bold { 600 } else { 400 };
    // SAFETY: the font is deleted after it was put aside.
    unsafe {
        let font = CreateFontW(height, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
        let old = SelectObject(dc, font);
        SetTextColor(dc, colour);
        let how = DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS;
        DrawTextW(dc, text.as_ptr(), -1, &mut place, how);
        SelectObject(dc, old);
        DeleteObject(font);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, SW_SHOWNOACTIVATE,
        SendMessageTimeoutW, SendMessageW, ShowWindow, WM_DISPLAYCHANGE, WM_SIZE,
    };

    use super::*;

    /// The storm hits every window of this process.
    static ALONE: Mutex<()> = Mutex::new(());

    #[test]
    fn only_keys_with_the_focus_count() {
        let mut k = Keyboard::default();
        assert_eq!((k.down(b'W'.into(), false), k.held()), (None, 0));
        k.focus(true);
        k.down(b'W'.into(), false);
        k.down(VK_SHIFT, false);
        k.down(b'X'.into(), false);
        assert_eq!(k.held(), key::FORWARD | key::FASTER);
        k.up(b'W'.into());
        assert_eq!(k.held(), key::FASTER);
        // Without the focus nothing is held, and nothing is a command.
        k.focus(false);
        assert_eq!((k.held(), k.down(R, false), k.down(VK_ESCAPE, false)), (0, None, None));
        k.focus(true);
        assert_eq!(k.held(), 0);
        // A key that was down all the time repeats itself.
        k.down(b'E'.into(), true);
        assert_eq!(k.held(), key::UP);
    }

    #[test]
    fn a_held_r_is_one_command() {
        let mut k = Keyboard::default();
        k.focus(true);
        let pressed: Vec<_> = [false, true, true].map(|r| k.down(R, r)).into();
        assert_eq!(pressed, [Some(Command::Toggle), None, None]);
        assert_eq!(k.down(VK_ESCAPE, false), Some(Command::Stop));
    }

    #[test]
    fn the_window_leaves_the_middle_free() {
        // With its frame; larger than on any usual Windows.
        let size = (SIZE.0 + 20, SIZE.1 + 45);
        for (width, height) in [(1920, 1080), (2560, 1440), (3840, 2160)] {
            let free = RECT { left: 0, top: 0, right: width, bottom: height };
            let (x, y) = corner(free, size);
            assert!(x > width * 3 / 4 && y > height * 3 / 4, "{x} {y}");
            assert!(x + size.0 < width && y + size.1 < height);
        }
        // A second screen on the left, and a very small one.
        let left = RECT { left: -1920, top: 0, right: 0, bottom: 1040 };
        assert!(corner(left, size).0 < 0);
        assert_eq!(corner(RECT { left: 5, top: 6, right: 100, bottom: 100 }, size), (5, 6));
    }

    /// The real window, but hidden: it gets the messages that Windows would
    /// send, and nothing on the desktop changes.
    #[test]
    fn a_hidden_window_takes_the_keys() {
        let _alone = lock(&ALONE);
        let window = Window::open(None, false).unwrap();
        let send = |message: u32, a: u16, b: isize| {
            // SAFETY: messages without pointers.
            unsafe { SendMessageW(window.handle(), message, a.into(), b) };
        };
        // SAFETY: a plain query.
        assert_eq!(unsafe { IsWindowVisible(window.handle()) }, 0);
        send(WM_KEYDOWN, b'W'.into(), 1);
        assert_eq!((window.keys(), window.has_focus()), (0, false));
        send(WM_SETFOCUS, 0, 0);
        send(WM_KEYDOWN, b'W'.into(), 1);
        send(WM_KEYDOWN, VK_CONTROL, 1);
        send(WM_KEYDOWN, R, 1);
        send(WM_KEYDOWN, R, 1 | 1 << 30);
        assert_eq!((window.keys(), window.has_focus()), (key::FORWARD | key::SLOWER, true));
        send(WM_KEYUP, VK_CONTROL, 1);
        send(WM_SYSKEYUP, b'W'.into(), 1);
        assert_eq!(window.keys(), 0);
        send(WM_KEYDOWN, b'D'.into(), 1);
        send(WM_KILLFOCUS, 0, 0);
        assert_eq!((window.keys(), window.has_focus()), (0, false));
        // The close button does not close it by itself.
        send(WM_CLOSE, 0, 0);
        assert_eq!(window.pressed(), [Command::Toggle, Command::Stop]);
        assert!(window.pressed().is_empty() && window.failed().is_none());
        let handle = window.handle();
        drop(window);
        // SAFETY: a plain query.
        assert_eq!(unsafe { IsWindow(handle) }, 0);
    }

    /// `DrawTextW` reads its text even if the length is 0. An empty line once
    /// ended the whole runner with 0xC000041D.
    #[test]
    fn an_empty_line_can_be_drawn() {
        // SAFETY: a picture of one point in memory.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let place = RECT { left: 0, top: 0, right: 300, bottom: 40 };
            for text in ["", "a", "a longer line that needs more than the first of the two lines"] {
                draw(dc, place, (16, false), text, BLACK);
            }
            DeleteDC(dc);
        }
    }

    /// Every window of our class in this process.
    fn windows() -> Vec<HWND> {
        let (mut all, mut last) = (vec![], null_mut());
        // SAFETY: plain queries.
        unsafe {
            loop {
                last = FindWindowExW(null_mut(), last, w!("meridian-runner recorder"), null());
                if last.is_null() {
                    return all;
                }
                let mut pid = 0;
                GetWindowThreadProcessId(last, &mut pid);
                if pid == std::process::id() {
                    all.push(last);
                }
            }
        }
    }

    /// Windows that open and close while paint, focus, size, timer and key
    /// messages already come in, with every kind of text in them.
    #[test]
    fn messages_from_the_first_moment_on_do_no_harm() {
        let _alone = lock(&ALONE);
        let over = AtomicBool::new(false);
        let sent = AtomicU64::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                // SAFETY: a picture in memory, and messages without pointers.
                unsafe {
                    let dc = CreateCompatibleDC(null_mut());
                    while !over.load(SeqCst) {
                        for w in windows() {
                            for (message, a) in [
                                (WM_PRINTCLIENT, dc as usize),
                                (WM_SETFOCUS, 0),
                                (WM_KEYDOWN, usize::from(R)),
                                (WM_SIZE, 0),
                                (WM_PRINTCLIENT, dc as usize),
                                (WM_TIMER, 1),
                                (WM_DISPLAYCHANGE, 32),
                                (WM_KILLFOCUS, 0),
                            ] {
                                SendMessageTimeoutW(w, message, a, 0, 0, 1000, null_mut());
                                sent.fetch_add(1, SeqCst);
                            }
                            PostMessageW(w, WM_PAINT, 0, 0);
                        }
                    }
                    DeleteDC(dc);
                }
            });
            for n in 0..200 {
                let window = Window::open(None, false).unwrap();
                let text = ["", "a", "long \u{1F600} & text "][n % 3].repeat(n % 9);
                let (state, place, news) = (text.clone(), String::new(), text);
                window.show(Panel { state, place, news, recording: n % 2 == 0 });
                if n % 20 == 0 {
                    std::thread::sleep(Duration::from_millis(60));
                    assert!(window.answers());
                }
                assert_eq!(window.failed(), None);
            }
            over.store(true, SeqCst);
        });
        assert!(sent.load(SeqCst) > 1000, "{sent:?}");
        assert!(windows().is_empty());
    }

    /// A panic stays inside the callback, and its text is known.
    #[test]
    fn a_panic_does_not_leave_the_callback() {
        let _alone = lock(&ALONE);
        let window = Window::open(None, false).unwrap();
        // SAFETY: messages without pointers.
        unsafe { SendMessageW(window.handle(), PANIC, 0, 0) };
        assert_eq!(window.failed().unwrap(), "a panic at message 0x8001: made by a test");
        // The rest of it still goes the usual way, also its end.
        // SAFETY: as above.
        unsafe { SendMessageW(window.handle(), WM_KEYDOWN, R.into(), 0) };
        assert!(window.pressed().is_empty());
        let handle = window.handle();
        drop(window);
        // SAFETY: a plain query.
        assert_eq!(unsafe { IsWindow(handle) }, 0);
    }

    /// For the eye: shows the window without the focus, first as it opens,
    /// with empty lines, and then with every line filled. It has crashed
    /// here, so it is also a test of the real drawing.
    #[test]
    #[ignore = "opens a window on the desktop"]
    fn look_at_the_window() {
        let window = Window::open(None, false).unwrap();
        // SAFETY: our own window.
        unsafe {
            ShowWindow(window.handle(), SW_SHOWNOACTIVATE);
            RedrawWindow(window.handle(), null(), null_mut(), RDW_INVALIDATE | RDW_UPDATENOW);
        }
        std::thread::sleep(Duration::from_millis(500));
        window.show(Panel {
            state: "Recording  12.3 s".into(),
            place: "x -912.3   y -1230.4   z 5.5   yaw 228   pitch -3".into(),
            news: "station.json exists already, and an existing file is never replaced".into(),
            recording: true,
        });
        std::thread::sleep(Duration::from_secs(2));
        assert!(window.answers() && window.failed().is_none());
    }
}
