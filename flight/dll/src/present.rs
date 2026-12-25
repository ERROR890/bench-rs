//! Frame capture: every DXGI Present / Present1 the game makes, to BENCHMARK_FRAME_FILE.
//!
//! A header, then `qpc_ticks,qpc_hz,swap_chain,sync_interval,flags` per present (the
//! format of VIrage before 0.6, with the call's arguments added): record.py reads it by
//! column name and ignores columns it does not know.
//!
//! How: a throwaway DXGI factory, WARP D3D12 device, queue, hidden 1x1 window and swap
//! chain give the swap chain class's vtable, shared
//! by every swap chain of that class in the process. Its Present and Present1 slots are
//! pointed at ours, which record the call and go on to the original.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, UnregisterClassW, WNDCLASSW,
    WS_POPUP,
};
use windows_sys::core::GUID;

use crate::memory;

const IID_FACTORY4: GUID = GUID::from_u128(0x1bc6ea02_ef36_464f_bf0c_21ca39e5168a);
const IID_ADAPTER: GUID = GUID::from_u128(0x2411e7e1_12ac_4ccf_bd14_9798e8534dc0);
const IID_DEVICE: GUID = GUID::from_u128(0x189819f1_1db6_4b57_be54_1821339b85f7);
const IID_QUEUE: GUID = GUID::from_u128(0x0ec870a6_5d7e_4c22_8cfc_5baae07616ed);

// Vtable slots (Windows SDK order).
const FACTORY_CREATE_FOR_HWND: usize = 15;
const FACTORY_ENUM_WARP: usize = 27;
const DEVICE_CREATE_QUEUE: usize = 8;
const CHAIN_PRESENT: usize = 8;
const CHAIN_PRESENT1: usize = 22;
const RELEASE: usize = 2;

static ORIGINAL_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_PRESENT1: AtomicUsize = AtomicUsize::new(0);
static OUTPUT: Mutex<Option<BufWriter<File>>> = Mutex::new(None);
static FREQUENCY: AtomicUsize = AtomicUsize::new(0);
/// Presents so far: read by the stats collector.
pub static PRESENTS: AtomicUsize = AtomicUsize::new(0);

type Present = unsafe extern "system" fn(usize, u32, u32) -> i32;
type Present1 = unsafe extern "system" fn(usize, u32, u32, usize) -> i32;

fn record(chain: usize, sync: u32, flags: u32) {
    let mut now = 0i64;
    unsafe { QueryPerformanceCounter(&mut now) };
    PRESENTS.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut output) = OUTPUT.lock()
        && let Some(file) = output.as_mut()
    {
        let _ = writeln!(
            file,
            "{now},{},{chain:016X},{sync},{flags}",
            FREQUENCY.load(Ordering::Relaxed)
        );
        // A line at a time keeps the frames up to a crash; the buffer only saves syscalls
        // between flushes, one per present.
        let _ = file.flush();
    }
}

unsafe extern "system" fn present(chain: usize, sync: u32, flags: u32) -> i32 {
    record(chain, sync, flags);
    let original: Present =
        unsafe { core::mem::transmute(ORIGINAL_PRESENT.load(Ordering::Acquire)) };
    unsafe { original(chain, sync, flags) }
}

unsafe extern "system" fn present1(chain: usize, sync: u32, flags: u32, parameters: usize) -> i32 {
    record(chain, sync, flags);
    let original: Present1 =
        unsafe { core::mem::transmute(ORIGINAL_PRESENT1.load(Ordering::Acquire)) };
    unsafe { original(chain, sync, flags, parameters) }
}

unsafe fn slot(object: usize, index: usize) -> usize {
    unsafe { *((*(object as *const usize)) as *const usize).add(index) }
}

unsafe fn release(object: usize) {
    if object != 0 {
        let release: unsafe extern "system" fn(usize) -> u32 =
            unsafe { core::mem::transmute(slot(object, RELEASE)) };
        unsafe { release(object) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn export(module: &str, name: &core::ffi::CStr) -> Option<usize> {
    let wide = wide(module);
    unsafe {
        let mut handle = GetModuleHandleW(wide.as_ptr());
        if handle.is_null() {
            handle = LoadLibraryW(wide.as_ptr());
        }
        if handle.is_null() {
            return None;
        }
        GetProcAddress(handle, name.as_ptr().cast()).map(|f| f as usize)
    }
}

/// The address of the swap chain vtable, from a throwaway swap chain.
fn swap_chain_vtable() -> Result<usize, &'static str> {
    let create_factory = export("dxgi.dll", c"CreateDXGIFactory2").ok_or("CreateDXGIFactory2")?;
    let create_device = export("d3d12.dll", c"D3D12CreateDevice").ok_or("D3D12CreateDevice")?;
    let create_factory: unsafe extern "system" fn(u32, *const GUID, *mut usize) -> i32 =
        unsafe { core::mem::transmute(create_factory) };
    let create_device: unsafe extern "system" fn(usize, i32, *const GUID, *mut usize) -> i32 =
        unsafe { core::mem::transmute(create_device) };
    let (mut factory, mut warp, mut device, mut queue, mut chain) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let class = wide("virage_present_probe");
    let instance = unsafe { GetModuleHandleW(core::ptr::null()) };
    let mut window: HWND = core::ptr::null_mut();
    let result = (|| unsafe {
        if create_factory(0, &IID_FACTORY4, &mut factory) < 0 {
            return Err("CreateDXGIFactory2");
        }
        let enum_warp: unsafe extern "system" fn(usize, *const GUID, *mut usize) -> i32 =
            core::mem::transmute(slot(factory, FACTORY_ENUM_WARP));
        if enum_warp(factory, &IID_ADAPTER, &mut warp) < 0 {
            return Err("EnumWarpAdapter");
        }
        if create_device(warp, 0xb000, &IID_DEVICE, &mut device) < 0 {
            return Err("D3D12CreateDevice(WARP)");
        }
        // D3D12_COMMAND_QUEUE_DESC: type DIRECT (0), priority, flags, node mask.
        let description = [0u32; 4];
        let create_queue: unsafe extern "system" fn(
            usize,
            *const u32,
            *const GUID,
            *mut usize,
        ) -> i32 = core::mem::transmute(slot(device, DEVICE_CREATE_QUEUE));
        if create_queue(device, description.as_ptr(), &IID_QUEUE, &mut queue) < 0 {
            return Err("CreateCommandQueue");
        }
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(DefWindowProcW),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..core::mem::zeroed()
        };
        RegisterClassW(&window_class);
        window = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            instance,
            core::ptr::null(),
        );
        if window.is_null() {
            return Err("CreateWindowExW");
        }
        // DXGI_SWAP_CHAIN_DESC1: 1x1, R8G8B8A8_UNORM (28), one sample, render target
        // output (0x20), two buffers, flip discard (4).
        let description: [u32; 12] = [1, 1, 28, 0, 1, 0, 0x20, 2, 0, 4, 0, 0];
        let create_for_hwnd: unsafe extern "system" fn(
            usize,
            usize,
            HWND,
            *const u32,
            usize,
            usize,
            *mut usize,
        ) -> i32 = core::mem::transmute(slot(factory, FACTORY_CREATE_FOR_HWND));
        if create_for_hwnd(
            factory,
            queue,
            window,
            description.as_ptr(),
            0,
            0,
            &mut chain,
        ) < 0
        {
            return Err("CreateSwapChainForHwnd");
        }
        Ok(*(chain as *const usize))
    })();
    unsafe {
        release(chain);
        release(queue);
        release(device);
        release(warp);
        release(factory);
        if !window.is_null() {
            DestroyWindow(window);
        }
        UnregisterClassW(class.as_ptr(), instance);
    }
    result
}

/// The process that captures, as its id: a second virage.dll in it must not write each frame
/// twice. A child process inherits the variable with its parent's id, which stops nothing.
const CAPTURING: &str = "BENCHMARK_FRAME_PID";

fn claim_capture() -> bool {
    let id = std::process::id().to_string();
    if std::env::var(CAPTURING).is_ok_and(|owner| owner == id) {
        return false;
    }
    // SAFETY: on Windows the environment can be changed while other threads read it.
    unsafe { std::env::set_var(CAPTURING, id) };
    true
}

/// Opens the frame file and writes the header. An engine that starts itself again in a new
/// process goes on in the file of the first one, on a new line: the last may be cut short.
fn open_output(path: &Path) -> std::io::Result<BufWriter<File>> {
    let file = File::options().create(true).append(true).open(path)?;
    let started = file.metadata()?.len() > 0;
    let mut file = BufWriter::new(file);
    if started {
        file.write_all(b"\n")?;
    }
    file.write_all(b"qpc_ticks,qpc_hz,swap_chain,sync_interval,flags\n")?;
    file.flush()?;
    Ok(file)
}

/// Starts writing BENCHMARK_FRAME_FILE and hooks the presents. False, logged, if it cannot.
pub fn install() -> bool {
    let Some(path) = std::env::var_os("BENCHMARK_FRAME_FILE") else {
        return false;
    };
    let mut frequency = 0i64;
    unsafe { QueryPerformanceFrequency(&mut frequency) };
    FREQUENCY.store(frequency as usize, Ordering::Relaxed);
    if !claim_capture() {
        eprintln!("virage: this process already captures its frames");
        return false;
    }
    let Ok(file) = open_output(Path::new(&path)) else {
        eprintln!("virage: cannot create the frame file");
        return false;
    };
    *OUTPUT.lock().unwrap() = Some(file);
    let vtable = match swap_chain_vtable() {
        Ok(vtable) => vtable,
        Err(step) => {
            eprintln!("virage: frame capture off: {step} failed");
            return false;
        }
    };
    let present_slot = vtable + CHAIN_PRESENT * 8;
    let present1_slot = vtable + CHAIN_PRESENT1 * 8;
    unsafe {
        ORIGINAL_PRESENT.store(*(present_slot as *const usize), Ordering::Release);
        ORIGINAL_PRESENT1.store(*(present1_slot as *const usize), Ordering::Release);
    }
    let ours = (present as *const () as usize).to_ne_bytes();
    let ours1 = (present1 as *const () as usize).to_ne_bytes();
    if !memory::write(present_slot, &ours) || !memory::write(present1_slot, &ours1) {
        eprintln!("virage: frame capture off: the swap chain vtable is not writable");
        return false;
    }
    eprintln!("virage: frame capture on (DXGI Present and Present1)");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restarted_engine_goes_on_in_the_same_frame_file() {
        let path = std::env::temp_dir().join(format!("virage-frames-{}.csv", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut first = open_output(&path).unwrap();
        // The first process ends in the middle of a line.
        first.write_all(b"10,1000,0000").unwrap();
        drop(first);
        drop(open_output(&path).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let header = "qpc_ticks,qpc_hz,swap_chain,sync_interval,flags";
        assert_eq!(text, format!("{header}\n10,1000,0000\n{header}\n"));
    }

    #[test]
    fn a_process_captures_its_frames_once() {
        assert!(claim_capture());
        assert!(!claim_capture());
    }
}
