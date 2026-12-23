//! The NVIDIA driver's shader heap size of one build: setting 0x001ABC0F of the driver profile its exe
//! belongs to. The driver takes a profile by the exe's name, and such a profile goes before the global
//! one, so Meridian writes the build's own. Reading needs no special rights, writing needs administrator
//! rights. A written value stays in the driver until it is changed again.
use serde_json::{json, Value};
use std::path::Path;

/// What the driver uses when no profile sets a size.
const DRIVER_DEFAULT_MB: u32 = 512;

#[derive(Debug, Clone, PartialEq)]
pub struct Heap {
    pub mb: u32,
    /// The driver profile that sets it, or None for the driver's default.
    pub profile: Option<String>,
}

/// The heap this build runs with now. Changes nothing.
pub fn read(exe: &Path) -> Result<Heap, String> { win::read(&super::display_path(exe)) }

/// What the page, the Live Console and the result files say about the heap. Changes nothing.
pub fn status(exe: &Path, wanted_mb: u32) -> Value {
    report(&read(exe), wanted_mb, crate::session_user::is_admin(), None)
}

/// Sets the wanted heap when it is not active yet and Meridian may do so, then reads it back.
pub fn ensure(exe: &Path, wanted_mb: u32) -> Value {
    let admin = crate::session_user::is_admin();
    let before = read(exe);
    if !admin || !matches!(&before, Ok(heap) if heap.mb != wanted_mb) { return report(&before, wanted_mb, admin, None); }
    let error = win::write(&super::display_path(exe), wanted_mb).err();
    report(&read(exe), wanted_mb, admin, Some(error.unwrap_or_else(|| "the driver kept the old value".to_string())))
}

/// `tried` holds why a write did not work; it only counts when the wanted value is not active.
fn report(heap: &Result<Heap, String>, wanted_mb: u32, admin: bool, tried: Option<String>) -> Value {
    let heap = match heap {
        Ok(heap) => heap,
        Err(err) => return json!({"state": "unknown", "wanted_mb": wanted_mb, "active_mb": null, "profile": null,
            "text": format!("Unknown: {}", err)}),
    };
    let active = heap.mb;
    let (state, text) = if active == wanted_mb {
        ("active", format!("Active: {} MB", active))
    } else if let Some(why) = tried {
        ("failed", format!("Active: {} MB. {} MB could not be set: {}", active, wanted_mb, why))
    } else if admin {
        ("pending", format!("Active: {} MB. {} MB is set when a run starts", active, wanted_mb))
    } else {
        ("needs_admin", format!("Active: {} MB. {} MB: Needs Admin / UAC to apply", active, wanted_mb))
    };
    json!({"state": state, "wanted_mb": wanted_mb, "active_mb": active, "profile": heap.profile, "text": text})
}

/// The line for the Live Console before a run.
pub fn log_line(status: &Value) -> String {
    let from = status["profile"].as_str().map(|name| format!(" (driver profile \"{}\")", name)).unwrap_or_default();
    let help = if status["state"] == "needs_admin" { ". Start Meridian once with \"Run as administrator\" and run this build; the setting then stays" } else { "" };
    format!("NVIDIA shader heap: {}{}{}", status["text"].as_str().unwrap_or("Unknown"), from, help)
}

#[cfg(windows)]
mod win {
    use super::{Heap, DRIVER_DEFAULT_MB};
    use std::ffi::c_void;
    use std::mem::{size_of, transmute, zeroed};
    use std::ptr::null_mut;

    const SETTING: u32 = 0x001A_BC0F;
    const SETTING_NOT_FOUND: i32 = -160;
    const PROFILE_NOT_FOUND: i32 = -163;
    const EXECUTABLE_NOT_FOUND: i32 = -166;
    const INVALID_USER_PRIVILEGE: i32 = -137;

    type Handle = *mut c_void;
    type Text = [u16; 2048];
    type Query = unsafe extern "C" fn(u32) -> *mut c_void;

    // The structures of NVIDIA's public nvapi.h, version 1 each.
    #[repr(C)]
    struct Profile { version: u32, name: Text, gpus: u32, predefined: u32, apps: u32, settings: u32 }
    #[repr(C)]
    struct App { version: u32, predefined: u32, name: Text, friendly: Text, launcher: Text }
    #[repr(C)]
    struct Setting {
        version: u32, name: Text, id: u32, kind: u32, location: u32, current_predefined: u32, predefined_valid: u32,
        predefined: u32, predefined_rest: [u8; 4096], current: u32, current_rest: [u8; 4096],
    }
    const _: () = assert!(size_of::<Profile>() == 4116 && size_of::<App>() == 12296 && size_of::<Setting>() == 12320);

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    /// One session of the driver's settings database, with the settings loaded.
    struct Session { query: Query, handle: Handle }

    impl Drop for Session {
        fn drop(&mut self) {
            if let Ok(end) = self.function(0xDAD9_CFF8, "DestroySession") {
                unsafe { transmute::<*mut c_void, unsafe extern "C" fn(Handle) -> i32>(end)(self.handle); }
            }
        }
    }

    fn check(status: i32, step: &str) -> Result<(), String> {
        match status {
            0 => Ok(()),
            INVALID_USER_PRIVILEGE => Err("the driver asks for administrator rights".to_string()),
            other => Err(format!("{} gave NVAPI status {}", step, other)),
        }
    }

    fn wide(text: &str) -> Result<Box<Text>, String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut out: Box<Text> = Box::new([0; 2048]);
        if units.len() >= out.len() { return Err("the path is too long for the driver".to_string()); }
        out[..units.len()].copy_from_slice(&units);
        Ok(out)
    }

    fn narrow(text: &Text) -> String {
        String::from_utf16_lossy(&text[..text.iter().position(|unit| *unit == 0).unwrap_or(text.len())])
    }

    // Safety of the calls below: each number is the one nvapi.h gives for the function whose signature is
    // used, every structure has its size and version set, and all pointers outlive the call.
    impl Session {
        fn open() -> Result<Session, String> {
            unsafe {
                let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
                const SYSTEM32_ONLY: u32 = 0x800;
                let module = LoadLibraryExW(name.as_ptr(), null_mut(), SYSTEM32_ONLY);
                if module.is_null() { return Err("no NVIDIA driver found".to_string()); }
                let query = GetProcAddress(module, c"nvapi_QueryInterface".as_ptr().cast());
                if query.is_null() { return Err("the NVIDIA driver has no NVAPI".to_string()); }
                let mut session = Session { query: transmute::<*mut c_void, Query>(query), handle: null_mut() };
                let init: unsafe extern "C" fn() -> i32 = transmute(session.function(0x0150_E828, "Initialize")?);
                check(init(), "Initialize")?;
                let create: unsafe extern "C" fn(*mut Handle) -> i32 = transmute(session.function(0x0694_D52E, "CreateSession")?);
                check(create(&mut session.handle), "CreateSession")?;
                let load: unsafe extern "C" fn(Handle) -> i32 = transmute(session.function(0x375D_BD6B, "LoadSettings")?);
                check(load(session.handle), "LoadSettings")?;
                Ok(session)
            }
        }

        fn function(&self, id: u32, name: &str) -> Result<*mut c_void, String> {
            let found = unsafe { (self.query)(id) };
            if found.is_null() { Err(format!("the NVIDIA driver has no {}", name)) } else { Ok(found) }
        }

        /// The profile the driver takes for this exe.
        fn profile_of(&self, exe: &str) -> Result<Option<Handle>, String> {
            unsafe {
                let find: unsafe extern "C" fn(Handle, *const u16, *mut Handle, *mut App) -> i32 =
                    transmute(self.function(0xEEE5_66B2, "FindApplicationByName")?);
                let mut app: Box<App> = Box::new(zeroed());
                app.version = size_of::<App>() as u32 | 1 << 16;
                let mut profile = null_mut();
                match find(self.handle, wide(exe)?.as_ptr(), &mut profile, &mut *app) {
                    EXECUTABLE_NOT_FOUND => Ok(None),
                    status => check(status, "FindApplicationByName").map(|_| Some(profile)),
                }
            }
        }

        fn heap_in(&self, profile: Handle) -> Result<Option<Heap>, String> {
            unsafe {
                let get: unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32 = transmute(self.function(0x73BF_8338, "GetSetting")?);
                let mut setting: Box<Setting> = Box::new(zeroed());
                setting.version = size_of::<Setting>() as u32 | 1 << 16;
                let status = get(self.handle, profile, SETTING, &mut *setting);
                if status == SETTING_NOT_FOUND { return Ok(None); }
                check(status, "GetSetting")?;
                if setting.current == 0 { return Ok(None); }
                let info: unsafe extern "C" fn(Handle, Handle, *mut Profile) -> i32 = transmute(self.function(0x61CD_6FD6, "GetProfileInfo")?);
                let mut about: Box<Profile> = Box::new(zeroed());
                about.version = size_of::<Profile>() as u32 | 1 << 16;
                check(info(self.handle, profile, &mut *about), "GetProfileInfo")?;
                Ok(Some(Heap { mb: setting.current >> 20, profile: Some(narrow(&about.name)) }))
            }
        }

        /// Puts an exe that no profile has into one of its own.
        fn add_profile(&self, exe: &str) -> Result<Handle, String> {
            let file = std::path::Path::new(exe).file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
            if file.is_empty() { return Err("the build has no exe".to_string()); }
            let name = wide(&format!("Meridian {}", file))?;
            unsafe {
                let find: unsafe extern "C" fn(Handle, *const u16, *mut Handle) -> i32 = transmute(self.function(0x7E4A_9A0B, "FindProfileByName")?);
                let mut profile = null_mut();
                let status = find(self.handle, name.as_ptr(), &mut profile);
                if status == PROFILE_NOT_FOUND {
                    let create: unsafe extern "C" fn(Handle, *mut Profile, *mut Handle) -> i32 = transmute(self.function(0xCC17_6068, "CreateProfile")?);
                    let mut about: Box<Profile> = Box::new(zeroed());
                    about.version = size_of::<Profile>() as u32 | 1 << 16;
                    about.name = *name;
                    check(create(self.handle, &mut *about, &mut profile), "CreateProfile")?;
                } else {
                    check(status, "FindProfileByName")?;
                }
                let add: unsafe extern "C" fn(Handle, Handle, *mut App) -> i32 = transmute(self.function(0x4347_A9DE, "CreateApplication")?);
                let mut app: Box<App> = Box::new(zeroed());
                app.version = size_of::<App>() as u32 | 1 << 16;
                app.name = *wide(&file)?;
                check(add(self.handle, profile, &mut *app), "CreateApplication")?;
                Ok(profile)
            }
        }
    }

    pub fn read(exe: &str) -> Result<Heap, String> {
        let session = Session::open()?;
        if let Some(profile) = session.profile_of(exe)? {
            if let Some(heap) = session.heap_in(profile)? { return Ok(heap); }
        }
        let mut global = null_mut();
        unsafe {
            let base: unsafe extern "C" fn(Handle, *mut Handle) -> i32 = transmute(session.function(0xDA84_66A0, "GetBaseProfile")?);
            check(base(session.handle, &mut global), "GetBaseProfile")?;
        }
        Ok(session.heap_in(global)?.unwrap_or(Heap { mb: DRIVER_DEFAULT_MB, profile: None }))
    }

    pub fn write(exe: &str, mb: u32) -> Result<(), String> {
        let session = Session::open()?;
        let profile = match session.profile_of(exe)? { Some(profile) => profile, None => session.add_profile(exe)? };
        unsafe {
            let set: unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32 = transmute(session.function(0x577D_D202, "SetSetting")?);
            let mut setting: Box<Setting> = Box::new(zeroed());
            setting.version = size_of::<Setting>() as u32 | 1 << 16;
            setting.id = SETTING;
            setting.current = mb << 20;
            check(set(session.handle, profile, &mut *setting), "SetSetting")?;
            let save: unsafe extern "C" fn(Handle) -> i32 = transmute(session.function(0xFCBC_7E14, "SaveSettings")?);
            check(save(session.handle), "SaveSettings")
        }
    }
}

#[cfg(not(windows))]
mod win {
    pub fn read(_exe: &str) -> Result<super::Heap, String> { Err("only known on Windows".to_string()) }
    pub fn write(_exe: &str, _mb: u32) -> Result<(), String> { Err("only possible on Windows".to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_says_what_is_active_and_what_is_blocked() {
        let own = Ok(Heap { mb: 1024, profile: Some("rafx".into()) });
        let seen = |heap: &Result<Heap, String>, wanted, admin, tried: Option<&str>| {
            let status = report(heap, wanted, admin, tried.map(str::to_string));
            (status["state"].as_str().unwrap().to_string(), status["text"].as_str().unwrap().to_string())
        };
        let pair = |state: &str, text: &str| (state.to_string(), text.to_string());
        assert_eq!(seen(&own, 1024, false, None), pair("active", "Active: 1024 MB"));
        assert_eq!(seen(&own, 1024, true, Some("ignored")), pair("active", "Active: 1024 MB"));
        assert_eq!(seen(&own, 2048, false, None), pair("needs_admin", "Active: 1024 MB. 2048 MB: Needs Admin / UAC to apply"));
        assert_eq!(seen(&own, 2048, true, None), pair("pending", "Active: 1024 MB. 2048 MB is set when a run starts"));
        assert_eq!(seen(&own, 2048, true, Some("x")), pair("failed", "Active: 1024 MB. 2048 MB could not be set: x"));
        assert_eq!(seen(&Err("no NVIDIA driver found".into()), 2048, true, None).0, "unknown");
        let line = log_line(&report(&own, 2048, false, None));
        assert!(line.contains("driver profile \"rafx\"") && line.contains("Run as administrator"), "{line}");
    }

    /// Reads the real driver where there is one. Never writes.
    #[cfg(windows)]
    #[test]
    fn an_unknown_exe_has_no_profile_of_its_own() {
        match read(Path::new("C:/none/dora-heap-test-no-such-build.exe")) {
            Ok(heap) => assert!(heap.mb >= 256, "{heap:?}"),
            Err(why) => assert!(!why.is_empty()),
        }
    }
}
