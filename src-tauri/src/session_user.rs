//! The person at the screen, when Meridian runs elevated under another account.
//!
//! "Run as administrator" keeps the account when that account is an administrator. A standard user has to enter
//! someone else's password instead, and Windows 11's Administrator protection uses a hidden admin account. Meridian then
//! runs with the profile of that other account, so its own LOCALAPPDATA has none of the saved paths.

use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq)]
pub struct SessionUser {
    /// DOMAIN\name
    pub account: String,
    pub local_app_data: PathBuf,
}

/// Who is signed in, only when Meridian runs elevated under a different account. Else None: Meridian's own environment is right.
pub fn behind_elevation() -> Option<&'static SessionUser> {
    static FOUND: OnceLock<Option<SessionUser>> = OnceLock::new();
    FOUND.get_or_init(|| pick(win::is_elevated(), super::own_account().as_deref(), win::signed_in_account(), win::local_app_data_of)).as_ref()
}

/// Whether Meridian runs with administrator rights.
pub fn is_admin() -> bool { win::is_elevated() }

/// Whether frame times may be recorded: on Windows PresentMon needs an administrator or a member of
/// Performance Log Users; on Linux MangoHud runs without elevated rights.
#[cfg(windows)]
pub fn may_record_frames() -> bool { win::is_elevated() || in_log_users() }

/// Whether frame times may be recorded: on Linux MangoHud runs without elevated rights.
#[cfg(not(windows))]
pub fn may_record_frames() -> bool { true }

/// Windows' own group "Performance Log Users", which has a different name in each language.
pub const LOG_USERS_SID: &str = "S-1-5-32-559";

/// Whether the account is in Performance Log Users since its last sign-in, so frame times need no administrator.
pub fn in_log_users() -> bool { win::in_group(LOG_USERS_SID) }

/// The SID of an account, such as DOMAIN\name.
pub fn sid_of(account: &str) -> Option<String> { win::sid_of(account) }

fn pick(elevated: bool, own: Option<&str>, signed_in: Option<String>, folder_of: impl Fn(&str) -> Option<PathBuf>) -> Option<SessionUser> {
    let account = signed_in.filter(|name| elevated && own.is_some_and(|own| !own.eq_ignore_ascii_case(name)))?;
    let local_app_data = folder_of(&account)?;
    Some(SessionUser { account, local_app_data })
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};

    #[link(name = "shell32")]
    extern "system" {
        fn IsUserAnAdmin() -> i32;
    }
    #[link(name = "wtsapi32")]
    extern "system" {
        fn WTSQuerySessionInformationW(server: *mut c_void, session: u32, class: i32, buffer: *mut *mut u16, bytes: *mut u32) -> i32;
        fn WTSFreeMemory(memory: *mut c_void);
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn LookupAccountNameW(system: *const u16, account: *const u16, sid: *mut c_void, sid_len: *mut u32,
            domain: *mut u16, domain_len: *mut u32, kind: *mut i32) -> i32;
        fn ConvertStringSidToSidW(text: *const u16, sid: *mut *mut c_void) -> i32;
        fn CheckTokenMembership(token: *mut c_void, sid: *mut c_void, member: *mut i32) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, text: *mut *mut u16) -> i32;
        fn RegGetValueW(key: *mut c_void, subkey: *const u16, value: *const u16, flags: u32, kind: *mut u32,
            data: *mut c_void, bytes: *mut u32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain([0]).collect() }

    /// Safety: `text` must point to a string that ends with a zero.
    unsafe fn read_wide(text: *const u16) -> String {
        let mut len = 0;
        while *text.add(len) != 0 { len += 1; }
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    }

    pub fn is_elevated() -> bool { unsafe { IsUserAnAdmin() != 0 } }

    /// Whether this process has the rights of a group. A new member only gets them at the next sign-in.
    pub fn in_group(sid_text: &str) -> bool {
        let (mut sid, mut member) = (null_mut(), 0);
        unsafe {
            if ConvertStringSidToSidW(wide(sid_text).as_ptr(), &mut sid) == 0 { return false; }
            let checked = CheckTokenMembership(null_mut(), sid, &mut member) != 0;
            LocalFree(sid);
            checked && member != 0
        }
    }

    fn session_text(class: i32) -> Option<String> {
        const CURRENT_SESSION: u32 = u32::MAX;
        let (mut buffer, mut bytes) = (null_mut(), 0);
        unsafe {
            if WTSQuerySessionInformationW(null_mut(), CURRENT_SESSION, class, &mut buffer, &mut bytes) == 0 || buffer.is_null() { return None; }
            let text = read_wide(buffer);
            WTSFreeMemory(buffer.cast());
            Some(text).filter(|text| !text.is_empty())
        }
    }

    pub fn signed_in_account() -> Option<String> {
        const USER_NAME: i32 = 5;
        const DOMAIN_NAME: i32 = 7;
        Some(format!("{}\\{}", session_text(DOMAIN_NAME)?, session_text(USER_NAME)?))
    }

    pub fn sid_of(account: &str) -> Option<String> {
        let account = wide(account);
        // u64 keeps the SID aligned. A SID is at most 68 bytes, a domain name at most 255 characters.
        let (mut sid, mut sid_len) = ([0u64; 16], 128u32);
        let (mut domain, mut domain_len, mut kind) = ([0u16; 256], 256u32, 0);
        let mut text = null_mut();
        unsafe {
            if LookupAccountNameW(null(), account.as_ptr(), sid.as_mut_ptr().cast(), &mut sid_len, domain.as_mut_ptr(), &mut domain_len, &mut kind) == 0
                || ConvertSidToStringSidW(sid.as_mut_ptr().cast(), &mut text) == 0 { return None; }
            let found = read_wide(text);
            LocalFree(text.cast());
            Some(found)
        }
    }

    /// The LOCALAPPDATA Windows gave this signed-in user.
    pub fn local_app_data_of(account: &str) -> Option<PathBuf> {
        const USERS: *mut c_void = 0x8000_0003_u32 as i32 as isize as *mut c_void;
        const TEXT_ONLY: u32 = 2;
        let key = wide(&format!("{}\\Volatile Environment", sid_of(account)?));
        let mut data = [0u16; 1024];
        let mut bytes = std::mem::size_of_val(&data) as u32;
        let status = unsafe { RegGetValueW(USERS, key.as_ptr(), wide("LOCALAPPDATA").as_ptr(), TEXT_ONLY, null_mut(), data.as_mut_ptr().cast(), &mut bytes) };
        if status != 0 { return None; }
        Some(PathBuf::from(unsafe { read_wide(data.as_ptr()) })).filter(|dir| dir.is_dir())
    }
}

#[cfg(not(windows))]
mod win {
    use std::path::PathBuf;
    pub fn is_elevated() -> bool { false }
    pub fn in_group(_sid: &str) -> bool { false }
    pub fn sid_of(_account: &str) -> Option<String> { None }
    pub fn signed_in_account() -> Option<String> { None }
    pub fn local_app_data_of(_account: &str) -> Option<PathBuf> { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_another_admin_account_is_replaced_by_the_signed_in_user() {
        let folder = |account: &str| Some(PathBuf::from(format!(r"C:\profiles\{account}")));
        let me = || Some(r"PC\me".to_string());
        assert_eq!(pick(false, Some(r"PC\me"), me(), folder), None, "normal start");
        assert_eq!(pick(true, Some(r"pc\ME"), me(), folder), None, "elevated, same account");
        assert_eq!(pick(false, Some(r"PC\other"), me(), folder), None, "runas without elevation cannot write there");
        assert_eq!(pick(true, Some(r"PC\boss"), None, folder), None, "a service has no signed-in user");
        assert_eq!(pick(true, Some(r"PC\boss"), me(), |_| None), None, "unknown folder");
        assert_eq!(pick(true, Some(r"PC\boss"), me(), folder),
            Some(SessionUser { account: r"PC\me".into(), local_app_data: folder(r"PC\me").unwrap() }));
    }

    #[test]
    fn group_rights_are_read_from_windows() {
        assert!(win::in_group("S-1-1-0"), "Everyone");
        assert!(!win::in_group("S-1-5-32-9999"), "no such group");
        assert!(!win::in_group("nonsense"));
        assert_eq!(win::is_elevated(), win::in_group("S-1-5-32-544"), "Administrators");
    }

    #[test]
    fn windows_answers_are_usable() {
        assert_eq!(win::local_app_data_of(r"no-such-domain\no-such-user"), None);
        // Nobody is signed in when the tests run as a service.
        if let Some(dir) = win::signed_in_account().and_then(|account| win::local_app_data_of(&account)) {
            assert!(dir.is_absolute() && dir.is_dir(), "{}", dir.display());
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_may_record_frames_without_admin() {
        assert!(may_record_frames());
    }
}
