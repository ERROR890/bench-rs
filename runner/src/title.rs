// SPDX-License-Identifier: GPL-3.0-only
//! Offsets and numbers of `game_scarlett_master.exe` 1.0.2.1.
//!
//! All of them come from QFV's source (96d0e037), which has them from steenax
//! (ef70b7147) and sandbar (79ae87cc0). SOURCES.md has one entry for each.

/// The name of the original executable, its BLAKE3 and its PE timestamp.
pub const EXE_NAME: &str = "game_scarlett_master.exe";
pub const EXE_BLAKE3: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
pub const PE_TIMESTAMP: u32 = 1_794_606_036;
/// SizeOfImage in its PE header.
pub const IMAGE_SIZE: u32 = 0xb06_d000;

/// The routine that runs a script, and the four table entries that hold it.
pub const RUN_SCRIPT: usize = 0x3de1f10;
pub const ENTRIES: [usize; 4] = [0x654fda8, 0x654fe68, 0x65604b8, 0x6560578];

/// Not 0 while there is a player.
pub const PLAYER_OBJECT: usize = 0xab56e38;
/// 1 while the title runs its scripts.
pub const SCRIPTS_RUN: usize = 0xab7f998;
/// Engine clock in ms, and the engine's frame number.
pub const ENGINE_MS: usize = 0xabbef40;
pub const ENGINE_FRAME: usize = ENGINE_MS + 4;

/// The title's clock: the low byte of each word is the hour and the minute.
pub const HOUR: usize = 0xab5cdd0;
pub const MINUTE: usize = 0xab5cdd4;
/// Where the title counts and points to its weathers, and the size of one
/// entry. An entry starts with the hash of the weather's name.
pub const WEATHERS: (usize, usize) = (0xab45e80, 0xab45eb8);
pub const WEATHER_SIZE: usize = 0x38;
/// The same for pairs of hashes: a weather, and the one that the title takes
/// for it.
pub const WEATHER_PAIRS: (usize, usize) = (0xab45ed4, 0xab45ed8);
/// A larger count is not taken for a table.
pub const MAX_WEATHERS: usize = 1024;

/// Makes a camera that belongs to no script, under the title's own lock.
pub const NEW_CAMERA: usize = 0x5a733a0;
pub const LOCK: usize = 0xaad44e0;
pub const LOCK_TAKE: usize = 0x4b40;
pub const LOCK_GIVE: usize = 0x4d9dab0;

/// A command's 64-bit number stands within this many bytes of its start.
pub const NUMBER_WITHIN: usize = 0x180;

/// Every offset above and below lies inside an image of at least this size.
pub const MIN_IMAGE_SIZE: usize = ENGINE_MS + 8;

#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub name: &'static str,
    pub rva: usize,
    pub number: u64,
    /// Argument cells (a place or an angle triple takes two).
    pub argc: usize,
}

const fn cmd(name: &'static str, rva: usize, number: u64, argc: usize) -> Command {
    Command { name, rva, number, argc }
}

// The fifteen commands that the DLL calls, by their NativeDB names.
pub const SET_CAM_PARAMS: Command = cmd("SET_CAM_PARAMS", 0x3CD6730, 0x47C2B2F55B844000, 12);
pub const SET_CAM_ACTIVE: Command = cmd("SET_CAM_ACTIVE", 0x3CD64A0, 0x9EC7FF3778D6A435, 2);
pub const RENDER_SCRIPT_CAMS: Command = cmd("RENDER_SCRIPT_CAMS", 0x3CD5EE0, 0x1B6BD1B0CCD7EE98, 6);
pub const DESTROY_CAM: Command = cmd("DESTROY_CAM", 0x3CD00E0, 0x2802AEBAB1981F49, 2);
pub const SET_FOCUS: Command = cmd("SET_FOCUS_POS_AND_VEL", 0x446A220, 0x99BABF1DDA091077, 4);
pub const CLEAR_FOCUS: Command = cmd("CLEAR_FOCUS", 0x445C750, 0x1B6C104179335083, 0);
pub const FINAL_COORD: Command =
    cmd("GET_FINAL_RENDERED_CAM_COORD", 0x3CD2F10, 0x13D4BE90ACAD1FDA, 0);
pub const FINAL_ROT: Command = cmd("GET_FINAL_RENDERED_CAM_ROT", 0x3CD3090, 0x7A22D9359FD97A42, 1);
pub const FINAL_FOV: Command = cmd("GET_FINAL_RENDERED_CAM_FOV", 0x3CD2FD0, 0xE1AF7095FB508868, 0);

/// The player, as an entity in two cells; both are 0 if there is none.
pub const PLAYER_PED_ID: Command = cmd("PLAYER_PED_ID", 0x4504480, 0x6471F11FF69D8A77, 0);
/// The place of an entity (two cells); the third cell is 0, as in QFV.
pub const ENTITY_COORDS: Command = cmd("GET_ENTITY_COORDS", 0x3C09D00, 0x6C660BB25792A0F9, 3);

/// Hour, minute, second, and one more cell that is 0, as in QFV.
pub const SET_CLOCK: Command = cmd("SET_CLOCK_TIME", 0x3CD69A0, 0x04D21127C5AD3A60, 4);
/// The hash of the weather and six more cells, see `dll::title_calls`.
pub const SET_WEATHER: Command = cmd("SET_WEATHER_TYPE", 0x3E920D0, 0x01F6A4A5A6E8B0E5, 7);
/// The weather that the title goes to, and the one that it comes from.
pub const NEXT_WEATHER: Command =
    cmd("GET_NEXT_WEATHER_TYPE_HASH_NAME", 0x3E86810, 0x09D5557CAEFDE2C9, 0);
pub const PREV_WEATHER: Command =
    cmd("GET_PREV_WEATHER_TYPE_HASH_NAME", 0x3E86EC0, 0x4358CD16B414BD51, 0);

/// Player teleport, ground check, heading, and invincibility (QFV's table).
pub const ENTITY_HEADING: Command = cmd("GET_ENTITY_HEADING", 0x3C09ED0, 0x91D0AAF83DCF226A, 2);
pub const TASKS_CLEAR: Command =
    cmd("CLEAR_PED_TASKS_IMMEDIATELY", 0x44BD5C0, 0x834CDF67555CB075, 4);
pub const TELEPORT_START: Command = cmd("START_PLAYER_TELEPORT", 0x4509330, 0xA12259A42077DD3A, 10);
pub const TELEPORT_ON: Command = cmd("IS_PLAYER_TELEPORT_ACTIVE", 0x4503460, 0x787C014AF7A11514, 0);
pub const TELEPORT_STOP: Command = cmd("STOP_PLAYER_TELEPORT", 0x45093D0, 0xB99FE417F7A7479E, 0);
pub const ENTITY_GROUND_LOADED: Command =
    cmd("HAS_COLLISION_LOADED_AROUND_ENTITY", 0x3C0CE60, 0xAD4630A3414E9FF6, 2);
pub const ENTITY_INVINCIBLE: Command =
    cmd("SET_ENTITY_INVINCIBLE", 0x3C14370, 0x3BD903475A3C78C9, 3);

pub const USED: [Command; 22] = [
    SET_CAM_PARAMS,
    SET_CAM_ACTIVE,
    RENDER_SCRIPT_CAMS,
    DESTROY_CAM,
    SET_FOCUS,
    CLEAR_FOCUS,
    FINAL_COORD,
    FINAL_ROT,
    FINAL_FOV,
    PLAYER_PED_ID,
    ENTITY_COORDS,
    SET_CLOCK,
    SET_WEATHER,
    NEXT_WEATHER,
    PREV_WEATHER,
    ENTITY_HEADING,
    TASKS_CLEAR,
    TELEPORT_START,
    TELEPORT_ON,
    TELEPORT_STOP,
    ENTITY_GROUND_LOADED,
    ENTITY_INVINCIBLE,
];

/// The rest of QFV's table, by QFV's names. Never called: the starter only
/// checks that they stand where they should, as further proof of the image.
pub const CHECKED_ONLY: [Command; 2] = [
    cmd("RAIN", 0x3E87050, 0x3ECFDDB46CE4A0B3, 0),
    cmd("EXPLODE", 0x3C04930, 0x6256DACF8290A709, 7),
];

/// A scanned native command whose RVA is found in the running title image by
/// its 64-bit NativeDB hash (`crate::scan`).
#[derive(Clone, Copy, Debug)]
pub struct ScannedCommand {
    pub name: &'static str,
    pub number: u64,
    pub argc: usize,
}

const fn scanned(name: &'static str, number: u64, argc: usize) -> ScannedCommand {
    ScannedCommand { name, number, argc }
}

/// Five commands for `no_wanted` (NativeDB + ScriptHookVI `trainer/extra.h`).
pub const CLEAR_WANTED: ScannedCommand =
    scanned("CLEAR_PLAYER_WANTED_LEVEL", 0x6D738559B1B46693, 2);
pub const GET_MAX_WANTED: ScannedCommand = scanned("GET_MAX_WANTED_LEVEL", 0x1D4867B52FB3052E, 0);
pub const SET_MAX_WANTED: ScannedCommand = scanned("SET_MAX_WANTED_LEVEL", 0x11DC91E6D75B42D3, 1);
pub const POLICE_IGNORE: ScannedCommand =
    scanned("SET_POLICE_IGNORE_PLAYER", 0x3CDC5451252F7504, 3);
pub const DISABLE_WANTED: ScannedCommand =
    scanned("_SET_DISABLE_PLAYER_WANTED_LEVEL", 0xC6E004E4798B2EC7, 3);

pub const NO_WANTED_CMDS: [ScannedCommand; 5] =
    [CLEAR_WANTED, GET_MAX_WANTED, SET_MAX_WANTED, POLICE_IGNORE, DISABLE_WANTED];

/// Five per-frame density multipliers for `traffic` (NativeDB + ScriptHookVI
/// `trainer/extra.h`).
pub const VEH_DENSITY: ScannedCommand =
    scanned("SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0x03D84ECC9F9C8B14, 1);
pub const RAND_VEH_DENSITY: ScannedCommand =
    scanned("SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0x6F1E15F3E06E2BBB, 1);
pub const PARKED_VEH_DENSITY: ScannedCommand =
    scanned("SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0xC729E2B501205689, 1);
pub const PED_DENSITY: ScannedCommand =
    scanned("SET_PED_DENSITY_MULTIPLIER_THIS_FRAME", 0x20E10293D13ADD21, 1);
pub const SCENARIO_PED_DENSITY: ScannedCommand =
    scanned("SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME", 0x5E3FC76785AA9EBC, 1);

pub const TRAFFIC_CMDS: [ScannedCommand; 5] =
    [VEH_DENSITY, RAND_VEH_DENSITY, PARKED_VEH_DENSITY, PED_DENSITY, SCENARIO_PED_DENSITY];

/// Three commands for `probe_ground` (NativeDB + ScriptHookVI
/// `trainer/extra.h`). The last two write to places that they are handed.
pub const REQUEST_COLLISION: ScannedCommand =
    scanned("REQUEST_COLLISION_AT_COORD", 0x9D5FCC36F5C8DF0E, 2);
pub const GROUND_Z: ScannedCommand =
    scanned("GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD", 0x9CE61954D5D63565, 4);
pub const WATER_HEIGHT: ScannedCommand =
    scanned("GET_WATER_HEIGHT_NO_WAVES", 0x5D9D3FC0230C96F5, 3);
/// A place and an entity that may be none. Only for `map_ground`.
pub const ON_ROAD: ScannedCommand = scanned("IS_POINT_ON_ROAD", 0x03AC94F6EDA40B54, 4);

pub const PROBE_CMDS: [ScannedCommand; 4] = [REQUEST_COLLISION, GROUND_Z, WATER_HEIGHT, ON_ROAD];

/// Names of weathers of an earlier title, as QFV lists them. Whether this title
/// has them is only known in the running game; the DLL logs its whole table.
pub const WEATHER_NAMES: [&str; 15] = [
    "CLEAR",
    "EXTRASUNNY",
    "CLOUDS",
    "OVERCAST",
    "RAIN",
    "CLEARING",
    "THUNDER",
    "SMOG",
    "FOGGY",
    "SNOW",
    "SNOWLIGHT",
    "BLIZZARD",
    "NEUTRAL",
    "XMAS",
    "HALLOWEEN",
];

/// The name behind a weather's hash if it is one of [`WEATHER_NAMES`], and
/// the hash in any case.
pub fn weather_text(of: u32) -> String {
    match WEATHER_NAMES.iter().find(|n| hash(n) == of) {
        Some(name) => format!("{name} ({of:#010x})"),
        None => format!("{of:#010x}"),
    }
}

/// Whether `code`, read from a command's start, holds its number.
pub fn number_is_in(number: u64, code: &[u8]) -> bool {
    code.windows(8).any(|w| w == number.to_le_bytes())
}

/// The title's hash of a name (letters as lower case).
pub const fn hash(name: &str) -> u32 {
    let (name, mut h, mut i) = (name.as_bytes(), 0u32, 0);
    while i < name.len() {
        h = h.wrapping_add(name[i].to_ascii_lowercase() as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offset_is_inside_the_smallest_image_and_used_once() {
        let all: Vec<Command> = USED.iter().chain(&CHECKED_ONLY).copied().collect();
        assert_eq!(all.len(), 24);
        for (i, c) in all.iter().enumerate() {
            assert!(c.rva + NUMBER_WITHIN < MIN_IMAGE_SIZE);
            assert!(all[..i].iter().all(|o| o.rva != c.rva && o.number != c.number));
        }
        assert!(ENTRIES.iter().all(|e| e % 8 == 0));
        for (count, at) in [WEATHERS, WEATHER_PAIRS] {
            assert!(count % 4 == 0 && at % 8 == 0 && at + 8 < MIN_IMAGE_SIZE);
        }
    }

    #[test]
    fn a_number_is_found_only_where_it_stands() {
        let mut code = [0u8; 64];
        code[21..29].copy_from_slice(&SET_CAM_PARAMS.number.to_le_bytes());
        assert!(number_is_in(SET_CAM_PARAMS.number, &code));
        assert!(!number_is_in(DESTROY_CAM.number, &code));
        assert!(!number_is_in(SET_CAM_PARAMS.number, &code[..28]));
    }

    #[test]
    fn names_hash_as_in_qfv() {
        assert_eq!(hash("a"), 0xca2e_9442);
        assert_eq!(hash("ABC"), hash("abc"));
        assert_eq!(hash("CLEAR"), 0x36a8_3d84);
        assert_eq!(weather_text(0x36a8_3d84), "CLEAR (0x36a83d84)");
        assert_eq!(weather_text(5), "0x00000005");
    }
}
