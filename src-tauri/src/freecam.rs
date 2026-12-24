// Freecam flight support for Meridian: build the command line and parity
// environment for a VIrage flyover run, guard the cache wipe, and read the
// run folder back. The app starts the user's own virage.exe itself; this
// module never starts a process.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const TRACK: &str = "virage-reference";
pub const ZONES: usize = 6;
/// SHA-256 of the composite reference track; a different digest means the
/// numbers are not comparable with reference flights.
pub const REFERENCE_TRACK_SHA256: &str =
    "2bac4a4037b3751c0e63d00b4e2539532c882459bea67dd40f024c6a37cb428c";

const STARTUP_TIMEOUT_SECS: u32 = 2400;
const TITLE_ID: &str = "7952987A";
const DEFAULT_FPS_CAP: u32 = 240;

/// Meridian's modified fork of upstream VIrage 0.7.3 (GPL-3.0-or-later), not an official VIrage release:
/// https://github.com/ERROR890/vIrager (tag `v0.1.0-dora.1`).
pub const FORK_VERSION: &str = "0.1.0+dora.1";

// VIrage release pins: the exe and dll digests must match as a pair.
const PINS: [(&str, &str, &str); 4] = [
    (
        FORK_VERSION,
        "c40a7fb252724c2d6f76ab4ad748049b2f4e19a77c023385b204c0982f5ef571",
        "f355287bdc07ca237b9f6050a290bf4ae443b2db6d7e2489d3302e7dd2ce00fa",
    ),
    (
        "0.7.3+dora.2",
        "c1073ad255e8c251db86b691efd8f2a9cc038b9a3ac2cb6576d2b4aba07be486",
        "9836cb0fb0bc1de5b24f40f952aa98d5b8281198c46fcc2fdb847cacd552c3de",
    ),
    (
        "0.7.3",
        "333c0016fd0c1bb5bddbf230bc75de6ba0f35e13dd11e4d7b1e5c06bf117081c",
        "17c17de93b19e736ef7fdb3d0563879ed5033e275593cb5288d12f30638b4593",
    ),
    (
        "0.7.2",
        "e43b817e472319c45cad5e2d86b2a44a985df947de4d06e665f466ed364ce777",
        "d056ef20bbcfb06b089aa4f17c70968a00d643c44bde067cbc28a6250576cca5",
    ),
];

const FPS_KEYS: [&str; 5] = ["fps_mean", "avg_fps", "mean_fps", "fps_avg", "mean"];
const LOW_KEYS: [&str; 2] = ["low_1pct_fps", "fps_low_1pct"];
const P50_KEYS: [&str; 3] = ["frametime_p50_ms", "median_ms", "p50_ms"];
const P95_KEYS: [&str; 2] = ["frametime_p95_ms", "p95_ms"];
const P99_KEYS: [&str; 2] = ["frametime_p99_ms", "p99_ms"];
const SAMPLE_KEYS: [&str; 4] = ["samples", "frames", "count", "total_frames"];

// Prefixes that get the frame interval extras; every prefix that is neither
// in this set nor a known other-family prefix counts as unknown and also
// gets them.
const VICTORY_LINE_PREFIXES: [&str; 13] = [
    "VICTORY_", "VICTORYX_", "VICTYX_", "VIC_", "KELVAROQ_", "BOGDY_", "REVIVE_", "REVICTORY_",
    "OCEANDRIVE_", "VERTEX_", "VIVIDIA_", "JAXE_", "VESPER_",
];
const OTHER_FAMILY_PREFIXES: [&str; 29] = [
    "LARP_", "TEQUILA_", "VODKA_", "MOTHERCORE_", "LEONIDA_", "MANDY_", "SIXMOON_", "SHADDER_",
    "CLANCY_", "DAGORHIR_", "FUNK_", "FUNK_LARP_", "KAIXABANK_", "CNF_", "VIBOX_", "LEGEND_",
    "DARNER_", "MINIXS_", "ALLAN_", "SLAKTARNVI_", "VIGILANTE_", "VIVID_", "LONGROAD_", "OREO_",
    "AURA_", "RAFX_", "DXVK_", "XEL_", "XCL_",
];

// Hard locks of the [picture] section; they win over any preset key.
const PICTURE_LOCKS: [(&str, &str); 14] = [
    ("upscaler", "off"),
    ("frame_generation", "off"),
    ("ray_reconstruction", "off"),
    ("neural_rendering", "off"),
    ("reflex", "off"),
    ("texture_detail", "full"),
    ("depth_of_field", "on"),
    ("vignette", "on"),
    ("aim_vignette", "on"),
    ("dark_edges", "on"),
    ("heat_haze", "on"),
    ("draw_scale", "100%"),
    ("crowd_density", "100%"),
    ("traffic_density", "100%"),
];

// Some builds name these options differently in settings.ini, so both names are written.
const KEY_ALIASES: [(&str, &str); 21] = [
    ("decoration_texture_shift", "decoration_resolution_shift"),
    ("object_detail_distance", "lod_scale"),
    ("texture_distance_all", "tex_lod_scale_global"),
    ("texture_distance_high_mat", "tex_lod_scale_mat_high"),
    ("texture_distance_medium_mat", "tex_lod_scale_mat_med"),
    ("texture_distance_low_mat", "tex_lod_scale_mat_low"),
    ("texture_distance_buildings", "tex_lod_scale_buildings"),
    ("texture_distance_objects", "tex_lod_scale_objects"),
    ("texture_distance_hd_models", "tex_lod_scale_hd"),
    ("texture_distance_lone_hd", "tex_lod_scale_orphan_hd"),
    ("texture_distance_distant", "tex_lod_scale_lod"),
    ("texture_distance_far_1", "tex_lod_scale_slod1"),
    ("texture_distance_far_2", "tex_lod_scale_slod2"),
    ("texture_distance_far_3", "tex_lod_scale_slod3"),
    ("texture_distance_far_4", "tex_lod_scale_slod4"),
    ("texture_upgrades_a_frame", "max_tex_upgrades_per_frame"),
    ("people_texture_limit", "ped_max_texture_quality"),
    ("people_props_texture_limit", "ped_prop_max_texture_quality"),
    ("vehicle_texture_limit", "vehicle_max_texture_quality"),
    ("weapon_texture_limit", "weapon_max_texture_quality"),
    ("texture_level_bias", "manual_mip_bias"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Console {
    S,
    X,
}

impl Console {
    /// What a run from the queue flies with. The Freecam page starts with the same one.
    pub const DEFAULT: Console = Console::S;

    pub fn parse(text: &str) -> Result<Console, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "series-s" | "series_s" | "series s" | "s" => Ok(Console::S),
            "series-x" | "series_x" | "series x" | "x" => Ok(Console::X),
            _ => Err(format!("Unknown console profile '{text}'. Use series-s or series-x.")),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Console::S => "Series S",
            Console::X => "Series X",
        }
    }

    pub fn resolution(&self) -> &'static str {
        match self {
            Console::S => "1920x1080",
            Console::X => "3840x2160",
        }
    }

    pub fn id(&self) -> &'static str {
        match self {
            Console::S => "series-s",
            Console::X => "series-x",
        }
    }

    fn device(&self) -> &'static str {
        match self {
            Console::S => "series_s",
            Console::X => "series_x",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tool {
    pub exe: PathBuf,
    pub version: Option<String>,
    pub verified: bool,
}

/// Locate the unpacked VIrage tool. `path` is either the unpacked folder or
/// virage.exe itself. An unknown digest pair is allowed and simply reports
/// no version and verified false.
pub fn find_tool(path: &Path) -> Result<Tool, String> {
    let root = if path.is_dir() {
        path.to_path_buf()
    } else if path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("virage.exe"))
    {
        path.parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("No folder above {}", path.display()))?
    } else {
        return Err(format!(
            "Expected the VIrage folder or virage.exe, got {}",
            path.display()
        ));
    };
    let exe = root.join("virage.exe");
    let dll = root.join("tools").join("virage.dll");
    let track = root.join("tracks").join(format!("{TRACK}.toml"));
    let mut missing: Vec<String> = Vec::new();
    if !exe.is_file() {
        missing.push("virage.exe".to_string());
    }
    if !dll.is_file() {
        missing.push("tools\\virage.dll".to_string());
    }
    if !track.is_file() {
        missing.push(format!("tracks\\{TRACK}.toml"));
    }
    if !missing.is_empty() {
        return Err(format!("VIrage at {} is missing {}", root.display(), missing.join(", ")));
    }
    let exe_sha = sha256_file(&exe)?;
    let dll_sha = sha256_file(&dll)?;
    let version = known_pin_version(&exe_sha, &dll_sha)
        .map_err(|message| format!("VIrage at {}: {message}", root.display()))?;
    Ok(Tool {
        exe,
        version: version.map(str::to_string),
        verified: version.is_some(),
    })
}

fn match_pins(exe_sha: &str, dll_sha: &str) -> Option<&'static str> {
    PINS.iter()
        .find(|(_, exe_pin, dll_pin)| exe_sha == *exe_pin && dll_sha == *dll_pin)
        .map(|(version, _, _)| *version)
}

/// A matching pin pair, `Ok(None)` for an unknown pair, or a clear error when one half
/// is a known VIrage version and the other half does not belong to it.
fn known_pin_version(exe_sha: &str, dll_sha: &str) -> Result<Option<&'static str>, String> {
    if let Some(version) = match_pins(exe_sha, dll_sha) {
        return Ok(Some(version));
    }
    let exe = PINS.iter().find(|(_, pin, _)| exe_sha == *pin).map(|(version, _, _)| *version);
    let dll = PINS.iter().find(|(_, _, pin)| dll_sha == *pin).map(|(version, _, _)| *version);
    match (exe, dll) {
        (None, None) => Ok(None),
        (Some(exe), Some(dll)) => Err(format!("virage.exe is from VIrage {exe} but tools\\virage.dll is from {dll}; use the virage.exe and virage.dll from the same release")),
        (Some(exe), None) => Err(format!("virage.exe is from VIrage {exe} but tools\\virage.dll is not from a known VIrage release; use the virage.exe and virage.dll from the same release")),
        (None, Some(dll)) => Err(format!("tools\\virage.dll is from VIrage {dll} but virage.exe is not from a known VIrage release; use the virage.exe and virage.dll from the same release")),
    }
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let read = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Cannot read {}: {e}", path.display())),
        };
        hasher.update(&buf[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub build_exe: PathBuf,
    pub game_exe: PathBuf,
    pub console: Console,
    pub prefixes: Vec<String>,
    pub title_settings: Option<PathBuf>,
    pub cache_dir: PathBuf,
    pub runs_dir: PathBuf,
}

/// Command line arguments for one virage.exe flight, without the program
/// path itself.
pub fn arguments(plan: &Plan) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        OsString::from("--track"),
        OsString::from(TRACK),
        OsString::from("--executable"),
        plan.build_exe.clone().into_os_string(),
        OsString::from("--game"),
        plan.game_exe.clone().into_os_string(),
        OsString::from("--runs"),
        plan.runs_dir.clone().into_os_string(),
        OsString::from("--cache"),
        plan.cache_dir.clone().into_os_string(),
    ];
    if let Some(settings) = &plan.title_settings {
        args.push(OsString::from("--title-settings"));
        args.push(settings.clone().into_os_string());
    }
    // One pair per known prefix; with no prefix known both flags stay out and
    // VIrage uses its default prefixes.
    for prefix in &plan.prefixes {
        args.push(OsString::from("--env-prefix"));
        args.push(OsString::from(prefix.as_str()));
        args.push(OsString::from("--load-dlls-env"));
        args.push(OsString::from(format!("{prefix}LOAD_DLLS")));
    }
    // The build's own option, as the kits start every build. Without it a build runs as a Series X, whatever
    // its settings say.
    args.push(OsString::from("--arg=--console"));
    args.push(OsString::from(format!("--arg={}", plan.console.id())));
    // The first launch may compile shaders for a long time.
    args.push(OsString::from("--startup-timeout"));
    args.push(OsString::from(STARTUP_TIMEOUT_SECS.to_string()));
    args
}

fn effective_cap(requested: u32) -> u32 {
    if requested == 0 {
        return DEFAULT_FPS_CAP;
    }
    requested.clamp(1, 1000)
}

/// Parity environment for one flight. `None` means the variable is removed.
/// The same variable name is never emitted twice; a later value replaces an
/// earlier one, so the always-set keys win over kit switches.
pub fn environment(
    switches: &Value,
    prefixes: &[String],
    console: &Console,
    fps_cap: u32,
) -> Vec<(String, Option<String>)> {
    let cap = effective_cap(fps_cap).to_string();
    let kit = kit_switches(switches);
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    for prefix in prefixes {
        let upper = prefix.to_ascii_uppercase();
        for (name, value) in &kit {
            if name == "FRAME_RATE" {
                continue;
            }
            let value = if value.is_empty() { None } else { Some(value.clone()) };
            push_var(&mut out, format!("{prefix}{name}"), value);
        }
        push_var(&mut out, format!("{prefix}RESOLUTION"), Some(console.resolution().to_string()));
        push_var(&mut out, format!("{prefix}DEVICE_TYPE"), Some(console.device().to_string()));
        push_var(&mut out, format!("{prefix}NVPROFILE"), Some("0".to_string()));
        push_var(&mut out, format!("{prefix}NZPROFILE"), Some("0".to_string()));
        push_var(&mut out, format!("{prefix}MFG_UNLOCKER"), Some("0".to_string()));
        push_var(&mut out, format!("{prefix}NO_MFG_UNLOCKER"), Some("1".to_string()));
        push_var(&mut out, format!("{prefix}RR"), Some("0".to_string()));
        push_var(&mut out, format!("{prefix}DRAW_SCALE"), Some("1.0".to_string()));
        push_var(&mut out, format!("{prefix}CROWD_DENSITY"), Some("1.0".to_string()));
        push_var(&mut out, format!("{prefix}TRAFFIC_DENSITY"), Some("1.0".to_string()));
        push_var(&mut out, format!("{prefix}FRAME_RATE"), Some(cap.clone()));
        push_var(&mut out, format!("{prefix}VSYNC"), Some("0".to_string()));
        push_var(&mut out, format!("{prefix}NO_MODS"), None);
        if prefix_gets_interval_extras(&upper) {
            push_var(&mut out, format!("{prefix}FRAME_INTERVAL_MS"), Some("0".to_string()));
            push_var(&mut out, format!("{prefix}FRAME_INTERVAL_US"), Some("1000".to_string()));
            push_var(&mut out, format!("{prefix}TITLE_FPS"), Some(cap.clone()));
        }
        if upper == "JAXE_" {
            push_var(&mut out, format!("{prefix}DISPLAY_MODE"), Some(console.resolution().to_string()));
            push_var(&mut out, format!("{prefix}WINDOW_MODE"), Some("windowed".to_string()));
            push_var(&mut out, format!("{prefix}UPSCALER"), Some("6".to_string()));
            push_var(&mut out, format!("{prefix}FSR_4K"), Some("0".to_string()));
            push_var(&mut out, format!("{prefix}FSR_PC"), Some("0".to_string()));
            push_var(&mut out, format!("{prefix}FIDELITYFX_FRAMEGEN"), Some("0".to_string()));
            push_var(&mut out, format!("{prefix}ALLOW_TEARING"), Some("1".to_string()));
        }
        if upper == "VESPER_" {
            push_var(&mut out, format!("{prefix}DISPLAY_MODE"), Some(console.resolution().to_string()));
            push_var(&mut out, format!("{prefix}BORDERLESS"), Some("0".to_string()));
            push_var(&mut out, format!("{prefix}UPSCALER"), Some("off".to_string()));
            push_var(&mut out, format!("{prefix}FSR_4K"), Some("0".to_string()));
            push_var(&mut out, format!("{prefix}PORT_RT"), Some("1".to_string()));
            push_var(&mut out, format!("{prefix}FRAME_INTERVAL_MS"), Some("0".to_string()));
            push_var(&mut out, format!("{prefix}TITLE_FPS"), Some(cap.clone()));
        }
    }
    out
}

/// AMD's FSR files that Setup downloads. `None` when the two the upscaler needs are not both there.
pub fn fsr_folder(work: &Path) -> Option<PathBuf> {
    let dir = work.join("runtimes").join("fsr");
    ["amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_upscaler_dx12.dll"]
        .iter().all(|name| dir.join(name).is_file()).then_some(dir)
}

/// What the kits' victory-env.ps1 sets for a VIctory-family build and a flight needs too.
/// On Series S the game's own upscaler is AMD FSR 4, which ReVIve runs through AMD's PC files.
pub fn victory_environment(prefixes: &[String], fsr: Option<&Path>) -> Vec<(String, OsString)> {
    let Some(fsr) = fsr else { return Vec::new() };
    prefixes.iter().map(|prefix| (format!("{prefix}FIDELITYFX_DIR"), fsr.as_os_str().to_owned())).collect()
}

fn push_var(out: &mut Vec<(String, Option<String>)>, name: String, value: Option<String>) {
    if let Some(slot) = out.iter_mut().find(|(n, _)| *n == name) {
        slot.1 = value;
    } else {
        out.push((name, value));
    }
}

fn kit_switches(switches: &Value) -> Vec<(String, String)> {
    let list = match switches {
        Value::Array(list) => Some(list),
        Value::Object(map) => match map.get("switches") {
            Some(Value::Array(list)) => Some(list),
            _ => None,
        },
        _ => None,
    };
    let Some(list) = list else { return Vec::new() };
    let mut out: Vec<(String, String)> = Vec::new();
    for entry in list {
        let Some(name) = entry.get("name").and_then(Value::as_str) else { continue };
        let value = match entry.get("value") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        if !out.iter().any(|(n, _)| n == name) {
            out.push((name.to_string(), value));
        }
    }
    out
}

fn prefix_gets_interval_extras(upper: &str) -> bool {
    VICTORY_LINE_PREFIXES.contains(&upper) || !OTHER_FAMILY_PREFIXES.contains(&upper)
}

fn frame_rate_rule(fps_cap: u32) -> &'static str {
    let cap = effective_cap(fps_cap);
    if cap <= 20 {
        "20"
    } else if cap <= 30 {
        "30"
    } else if cap <= 40 {
        "40"
    } else {
        "60"
    }
}

struct IniSection {
    name: String,
    keys: Vec<(String, String)>,
}

fn parse_ini(text: &str) -> Vec<IniSection> {
    let mut sections: Vec<IniSection> = Vec::new();
    let mut current: Option<usize> = None;
    for raw in text.lines() {
        let cut = raw.find([';', '#']).unwrap_or(raw.len());
        let line = raw[..cut].trim();
        if line.is_empty() {
            continue;
        }
        if let Some(inner) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            let name = inner.trim().to_string();
            if let Some(index) = sections.iter().position(|s| s.name.eq_ignore_ascii_case(&name)) {
                current = Some(index);
            } else {
                sections.push(IniSection { name, keys: Vec::new() });
                current = Some(sections.len() - 1);
            }
            continue;
        }
        let Some(index) = current else { continue };
        let Some(eq) = line.find('=') else { continue };
        let key = line[..eq].trim().to_string();
        let value = line[eq + 1..].trim().to_string();
        if key.is_empty() {
            continue;
        }
        let section = &mut sections[index];
        if !section.keys.iter().any(|(k, _)| k.eq_ignore_ascii_case(&key)) {
            section.keys.push((key, value));
        }
    }
    sections
}

/// Console values that some builds do not offer, by the names a build may use for them. Such a build
/// flies with the closest value it has, and the results say so.
const CLOSEST_KEYS: [(&str, &str); 3] = [
    ("grass_lod", "grass_lod"),
    ("texture_level_bias", "texture_level_bias"),
    ("manual_mip_bias", "texture_level_bias"),
];

/// A console value the build refused, and the closest one it offers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Closest {
    /// The kit's name of the option.
    pub key: String,
    pub want: String,
    pub used: String,
}

/// Reads from a build's log which console values it refused:
/// "`0.8` is not a value of grass_lod (default, 0.25, 0.5, 0.75, 1), ignored".
/// Between two equally close values the one nearer to 0 is used.
/// A refused value is only replaced when the last readback shows that the game runs with another one: as the
/// right console it often has the console's value already, although the build does not offer it as an option.
pub fn closest_values(log: &str) -> Vec<Closest> {
    let mut found: Vec<Closest> = Vec::new();
    let readback = crate::audit::last_readback(log);
    for line in crate::audit::strip_ansi(log).lines() {
        let Some((before, after)) = line.split_once("` is not a value of ") else { continue };
        let Some((_, want)) = before.rsplit_once('`') else { continue };
        let Some((name, offered)) = after.split_once(" (") else { continue };
        let Some((offered, _)) = offered.split_once(')') else { continue };
        let Some((_, key)) = CLOSEST_KEYS.iter().find(|(build, _)| *build == name) else { continue };
        let number = |text: &str| text.trim().parse::<f64>().ok().filter(|value| value.is_finite());
        let Some(target) = number(want) else { continue };
        let runs_with = CLOSEST_KEYS.iter().filter(|(_, kit)| kit == key).find_map(|(build, _)| number(readback.get(*build)?));
        if runs_with.is_none_or(|value| (value - target).abs() <= 1e-4) { continue; }
        let rank = |text: &str| number(text).map(|value| ((value - target).abs(), value.abs()));
        let used = offered.split(',').map(str::trim).filter_map(|text| Some((rank(text)?, text)))
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
        let Some((_, used)) = used else { continue };
        if !found.iter().any(|value| value.key == *key) {
            found.push(Closest { key: key.to_string(), want: want.to_string(), used: used.to_string() });
        }
    }
    found
}

/// Why a flight with substitute values is not comparable: the build did other work than the console and than
/// builds that offer the console's value. `None` for a flight that used the console's own values.
pub fn substitute_reason(flight: &Value) -> Option<String> {
    let part = |value: &Value, key: &str| value[key].as_str().unwrap_or("?").to_string();
    let values: Vec<String> = flight["closest_values"].as_array()?.iter()
        .map(|value| format!("{} {} instead of {}", part(value, "key"), part(value, "used"), part(value, "want"))).collect();
    (!values.is_empty()).then(|| format!("Not comparable: this build does not offer the console's value, so the flight used {}.", values.join(", ")))
}

/// The console profile with the closest values in place of the refused ones.
pub fn with_closest(profile_ini: &str, closest: &[Closest]) -> String {
    profile_ini.lines().map(|line| {
        let key = line.split('=').next().unwrap_or("").trim();
        match closest.iter().find(|value| value.key.eq_ignore_ascii_case(key)) {
            Some(value) if line.contains('=') => format!("{key} = {}\n", value.used),
            _ => format!("{line}\n"),
        }
    }).collect()
}

/// The newest warm-up log of an earlier flight of this build, for a flight without a warm-up. A log older
/// than the build's exe is from another version of the build.
pub fn earlier_warmup_log(root: &Path, slug: &str, console: &Console, build_exe: &Path) -> Option<PathBuf> {
    let built = fs::metadata(build_exe).and_then(|meta| meta.modified()).ok()?;
    let wanted = format!("{slug}-{}", console.id());
    let mut logs: Vec<(SystemTime, PathBuf)> = fs::read_dir(root).ok()?.flatten()
        .filter(|entry| entry.file_name().to_string_lossy().split_once('-').is_some_and(|(_, rest)| rest == wanted))
        .filter_map(|entry| {
            let log = find_run(&entry.path().join("warmup")).ok()?.join("victory.log");
            let written = fs::metadata(&log).and_then(|meta| meta.modified()).ok()?;
            (written > built).then_some((written, log))
        })
        .collect();
    logs.sort();
    logs.pop().map(|(_, log)| log)
}

/// Read the title's profile settings (`storage\settings\settings.xml`) from the kit's saves.
/// `fair_dir` is `<kit>\fair`; the profile settings live next to it under `saves`.
pub fn read_profile_settings(fair_dir: &Path) -> io::Result<String> {
    let kit = fair_dir.parent().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the kit folder has no parent"))?;
    let mut missing = Vec::new();
    for save in ["openworld", "city", "prologue"] {
        let path = kit.join("saves").join(save).join(TITLE_ID).join("storage").join("settings").join("settings.xml");
        match fs::read_to_string(&path) {
            Ok(text) if !text.trim().is_empty() => return Ok(text),
            Ok(_) => missing.push(path),
            Err(err) if err.kind() == io::ErrorKind::NotFound => missing.push(path),
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("the kit has no profile settings at {}", missing.first().map(|path| path.display().to_string()).unwrap_or_default()),
    ))
}

/// Write the title's `settings.ini` from a kit console profile and its profile settings
/// (`storage\settings\settings.xml`), and return the title folder (`<dest>\7952987A`). Both
/// files are deterministic: same inputs always produce the same bytes.
pub fn write_title_settings(profile_ini: &str, profile_settings: &str, fps_cap: u32, dest: &Path) -> io::Result<PathBuf> {
    let sections = parse_ini(profile_ini);
    let title_dir = dest.join(TITLE_ID);
    fs::create_dir_all(&title_dir)?;
    let mut body = String::new();
    body.push_str(
        "; Generated by Meridian from the Activity Kit's 1:1 console profile.\n; The file is rebuilt before every flight, so manual edits are lost.\n\n",
    );
    body.push_str("[picture]\n");
    let mut picture_written: Vec<String> = Vec::new();
    for (key, value) in PICTURE_LOCKS {
        body.push_str(&format!("{key} = {value}\n"));
        picture_written.push(key.to_string());
    }
    let picture = sections.iter().find(|s| s.name.eq_ignore_ascii_case("picture"));
    if let Some(picture) = picture {
        write_section_keys(&mut body, &mut picture_written, picture, fps_cap);
    }
    if !picture_written.iter().any(|k| k.eq_ignore_ascii_case("sync_interval")) {
        body.push_str("sync_interval = 1\n");
    }
    write_section_aliases(&mut body, &mut picture_written, picture);
    for section in &sections {
        if section.name.eq_ignore_ascii_case("picture") {
            continue;
        }
        body.push_str(&format!("\n[{}]\n", section.name));
        let mut written: Vec<String> = Vec::new();
        write_section_keys(&mut body, &mut written, section, fps_cap);
        write_section_aliases(&mut body, &mut written, Some(section));
    }
    fs::write(title_dir.join("settings.ini"), body)?;
    let storage = title_dir.join("storage").join("settings");
    fs::create_dir_all(&storage)?;
    fs::write(storage.join("settings.xml"), profile_settings.as_bytes())?;
    Ok(title_dir)
}

fn write_section_keys(body: &mut String, written: &mut Vec<String>, section: &IniSection, fps_cap: u32) {
    for (key, value) in &section.keys {
        if written.iter().any(|w| w.eq_ignore_ascii_case(key)) {
            continue;
        }
        let value = if key.eq_ignore_ascii_case("frame_rate") {
            frame_rate_rule(fps_cap)
        } else {
            value.as_str()
        };
        body.push_str(&format!("{key} = {value}\n"));
        written.push(key.clone());
    }
}

fn write_section_aliases(body: &mut String, written: &mut Vec<String>, section: Option<&IniSection>) {
    let Some(section) = section else { return };
    for (source, alias) in KEY_ALIASES {
        let Some((_, value)) = section.keys.iter().find(|(k, _)| k.eq_ignore_ascii_case(source)) else {
            continue;
        };
        if written.iter().any(|w| w.eq_ignore_ascii_case(alias)) {
            continue;
        }
        body.push_str(&format!("{alias} = {value}\n"));
        written.push(alias.to_string());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheWipe {
    pub removed: u64,
    pub locked: u64,
}

/// Clear a build working cache. The wipe only touches `dir` when it is
/// strictly inside `owner`; links and junctions are removed as links and
/// their targets are never touched. A file that cannot be deleted is
/// counted as locked and the wipe carries on.
pub fn clear_cache(dir: &Path, owner: &Path) -> Result<CacheWipe, String> {
    let owner_canon = owner.canonicalize().map_err(|e| {
        format!("Cannot open the cache owner folder {}: {e}", owner.display())
    })?;
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(CacheWipe { removed: 0, locked: 0 });
        }
        Err(e) => return Err(format!("Cannot open the cache folder {}: {e}", dir.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!("{} is a link. The wipe never follows links.", dir.display()));
    }
    let dir_canon = dir
        .canonicalize()
        .map_err(|e| format!("Cannot open the cache folder {}: {e}", dir.display()))?;
    if dir_canon == owner_canon {
        return Err("The cache folder must be a subfolder of the owner, not the owner itself.".to_string());
    }
    if !dir_canon.starts_with(&owner_canon) {
        return Err(format!("The cache folder {} is not inside {}", dir.display(), owner.display()));
    }
    let mut wipe = CacheWipe { removed: 0, locked: 0 };
    wipe_children(&dir_canon, &mut wipe);
    Ok(wipe)
}

fn wipe_children(dir: &Path, wipe: &mut CacheWipe) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => {
            wipe.locked += 1;
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(t) => t,
            Err(_) => {
                wipe.locked += 1;
                continue;
            }
        };
        let removed = if file_type.is_symlink() {
            remove_link(&path)
        } else if file_type.is_dir() {
            wipe_children(&path, wipe);
            fs::remove_dir(&path).is_ok()
        } else {
            fs::remove_file(&path).is_ok()
        };
        if removed {
            wipe.removed += 1;
        } else {
            wipe.locked += 1;
        }
    }
}

// A link is deleted itself, whichever kind it is; the target is not touched.
fn remove_link(path: &Path) -> bool {
    if fs::remove_file(path).is_ok() {
        return true;
    }
    fs::remove_dir(path).is_ok()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pass {
    pub index: u32,
    pub name: String,
    pub status: String,
    pub fps: Option<f64>,
    pub low1: Option<f64>,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub frames: u64,
    /// What disturbed the zone, one sentence part each. Only Meridian's version of VIrage writes it down.
    pub disturbances: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// The version in run.json, None for the official VIrage, which does not write it down.
    pub virage_version: Option<String>,
    /// How many zones the route has.
    pub zones: usize,
    pub status: String,
    pub reason: Option<String>,
    pub failure_code: Option<String>,
    pub game_exit_code: Option<i64>,
    pub track_sha256: Option<String>,
    pub passes: Vec<Pass>,
    pub fps: Option<f64>,
    pub low1: Option<f64>,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub frames: u64,
    /// Load samples over VIrage's limit that Meridian does not count, because only Windows Defender caused them.
    pub defender_samples: usize,
    /// The game froze so long that VIrage ended the flight.
    pub froze: bool,
}

/// Windows Defender is an essential Windows service that runs on every PC. Its samples are counted for
/// the report, but fail-closed they never upgrade a contaminated verdict.
const DEFENDER: &[&str] = &["MsMpEng", "MpDefenderCoreService", "NisSrv", "MpCmdRun"];

/// Whether one line of load.jsonl is within the limits once Defender's share is taken out.
/// VIrage adds up the load of all programs and divides it by the number of logical processors.
fn within_limits_without_defender(sample: &Value, limits: &Value, processors: f64) -> bool {
    let (Some(cpu), Some(gpu)) = (sample["background_cpu_percent"].as_f64(), sample["background_gpu_busiest_engine_percent"].as_f64()) else { return false };
    let (Some(max_cpu), Some(max_gpu)) = (limits["background_cpu_percent"].as_f64(), limits["background_gpu_engine_percent"].as_f64()) else { return false };
    // Windows numbers programs that run more than once: MsMpEng#1
    let defender: f64 = sample["top_cpu"].as_array().into_iter().flatten()
        .filter(|row| row["Name"].as_str().is_some_and(|name| DEFENDER.contains(&name.split('#').next().unwrap_or(name))))
        .filter_map(|row| row["PercentProcessorTime"].as_f64()).sum();
    gpu <= max_gpu && cpu - defender / processors <= max_cpu
}

/// Seconds of the longest unbroken load over the limits, by the rule of Meridian's version of VIrage: a sample
/// stands for the time since the one before it, and a single one is a spike. `samples` are the times and
/// whether each is over the limits.
fn longest_overload(samples: &[(i64, bool)], begin: i64) -> f64 {
    let (mut longest, mut count, mut start, mut previous) = (0, 0, begin, begin);
    for &(at, over) in samples {
        if over {
            if count == 0 { start = previous; }
            count += 1;
            if count > 1 { longest = longest.max(at - start); }
        } else {
            count = 0;
        }
        previous = at;
    }
    longest as f64 / 1e9
}

/// What disturbed a zone, as parts of a sentence. Only what made VIrage mark the zone
/// when `marked`. A freeze shows up as a gap between frames, as a slower camera and as a zone that ran late: the
/// first of them says it all.
fn disturbance_texts(entry: &Value, marked: bool) -> Vec<String> {
    let list: Vec<&Value> = entry["disturbances"].as_array().into_iter().flatten()
        .filter(|item| !marked || item["contaminates"] == true).collect();
    let has = |cause: &str| list.iter().any(|item| item["cause"] == cause);
    let (froze, slowed) = (has("frame_gap"), has("camera_slowdown"));
    list.iter().filter_map(|item| {
        let seconds = item["seconds"].as_f64()?;
        let tries = item["recovery_attempts"].as_u64().unwrap_or(0);
        let tries = format!("{tries} {}", if tries == 1 { "try" } else { "tries" });
        Some(match item["cause"].as_str()? {
            "camera_off_route" if item["recovered"] == true => format!("the view stood still for {seconds:.1} s and came back after {tries}"),
            "camera_off_route" => format!("the view stood still for {seconds:.1} s, and {tries} did not bring it back"),
            "frame_gap" => format!("the game froze for {seconds:.1} s"),
            "camera_slowdown" if froze => return None,
            "camera_slowdown" => format!("the camera slowed down for the game, which took {seconds:.1} s longer"),
            "phase_timing" if froze || slowed => return None,
            "phase_timing" => format!("the camera ran {seconds:.1} s off its schedule"),
            "background_load" => format!("other programs loaded the PC for {seconds:.1} s"),
            "load_unknown" => format!("Windows gave no load data for {seconds:.0} s"),
            _ => return None,
        })
    }).collect()
}

/// Counts the samples in the contaminated zones that only Defender caused. Counting is all it does:
/// the verdict stays fail-closed, so a zone VIrage marked contaminated in run.json stays contaminated
/// in freecam.json too, Defender or not. A zone with any other cause, or without a sample that
/// explains it, contributes nothing.
/// In Meridian's version of VIrage (`sustained_seconds` in the limits) the rest may still be over for a short time.
fn count_defender_samples(run_dir: &Path, run: &Value, passes: &[Pass], processors: f64) -> usize {
    let Ok(text) = fs::read_to_string(run_dir.join("load.jsonl")) else { return 0 };
    let samples: Vec<Value> = text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).collect();
    let sustained = run["limits"]["sustained_seconds"].as_f64();
    let mut counted = 0;
    for (entry, pass) in run["passes"].as_array().into_iter().flatten().zip(passes) {
        let (Some(begin), Some(end)) = (entry["capture_start_qpc_ns"].as_i64(), entry["capture_end_qpc_ns"].as_i64()) else { continue };
        let other_cause = entry["disturbances"].as_array().into_iter().flatten()
            .any(|item| item["contaminates"] == true && item["cause"] != "background_load");
        if pass.status != "contaminated" || other_cause { continue; }
        // Time, and whether the sample is over the limits with and without Defender.
        let inside: Vec<(i64, bool, bool)> = samples.iter().filter_map(|sample| {
            let (at, over) = (sample["qpc_ns"].as_i64().filter(|at| begin <= *at && *at < end)?, sample["overloaded"] == true);
            Some((at, over, over && !within_limits_without_defender(sample, &run["limits"], processors)))
        }).collect();
        let defender = inside.iter().filter(|(_, over, rest)| *over && !rest).count();
        let rest: Vec<(i64, bool)> = inside.iter().map(|(at, _, rest)| (*at, *rest)).collect();
        let quiet = match sustained {
            Some(limit) => longest_overload(&rest, begin) < limit,
            None => rest.iter().all(|(_, over)| !over),
        };
        if defender > 0 && quiet {
            counted += defender;
        }
    }
    counted
}

/// The one child folder of `runs_dir` that holds a run.json. No such folder or
/// several of them is an error.
pub fn find_run(runs_dir: &Path) -> Result<PathBuf, String> {
    let entries = fs::read_dir(runs_dir)
        .map_err(|e| format!("Cannot open the runs folder {}: {e}", runs_dir.display()))?;
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("run.json").is_file() {
            found.push(path);
        }
    }
    match found.len() {
        1 => Ok(found.swap_remove(0)),
        0 => Err(format!("No VIrage run folder with run.json in {}", runs_dir.display())),
        _ => {
            let names: Vec<String> = found.iter().map(|p| p.display().to_string()).collect();
            Err(format!(
                "Several run folders with run.json in {}: {}",
                runs_dir.display(),
                names.join(", ")
            ))
        }
    }
}

/// Read a run folder: run.json for everything except the 1% lows, which come
/// from frames.csv when it exists.
pub fn read_report(run_dir: &Path) -> Result<Report, String> {
    let json_path = run_dir.join("run.json");
    let text = fs::read_to_string(&json_path)
        .map_err(|e| format!("Cannot read {}: {e}", json_path.display()))?;
    let run: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("Broken JSON in {}: {e}", json_path.display()))?;
    if !run.is_object() {
        return Err(format!("The report in {} is not a JSON object", json_path.display()));
    }
    let status = match run.get("status").and_then(Value::as_str) {
        Some(status) => norm_status(status),
        None => return Err(format!("The report in {} has no status", json_path.display())),
    };
    let failure = run.get("failure").filter(|f| f.is_object());
    let reason = run
        .get("reason")
        .and_then(Value::as_str)
        .or_else(|| failure.and_then(|f| f.get("reason")).and_then(Value::as_str))
        .map(str::to_string);
    let failure_code = failure
        .and_then(|f| f.get("code"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let game_exit_code = failure
        .and_then(|f| f.get("game_exit_code"))
        .and_then(number_i64);
    let track_sha256 = run
        .get("track")
        .and_then(|t| t.get("sha256"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let lows = frames_lows(run_dir);
    // VIrage ends a flight when a zone takes over a second too long, and only says that the time was wrong.
    let froze = failure_code.as_deref() == Some("scenario_mismatch") && lows.longest_ms >= 1000.0;
    let reason = if froze { Some(format!("The game froze for {:.1} s, so the zone took longer than VIrage allows. Fly again.", lows.longest_ms / 1000.0)) } else { reason };
    let off_route = failure.and_then(|f| f.get("event")).and_then(Value::as_str) == Some("camera_not_on_route");
    let reason = if off_route { Some(OFF_ROUTE.to_string()) } else { reason };
    let run_summary = run.get("summary").filter(|s| s.is_object());
    let fps = metric_f64(&run, run_summary, &FPS_KEYS);
    let low1 = metric_f64(&run, run_summary, &LOW_KEYS).or(lows.overall);
    let p50_ms = metric_f64(&run, run_summary, &P50_KEYS);
    let p95_ms = metric_f64(&run, run_summary, &P95_KEYS);
    let p99_ms = metric_f64(&run, run_summary, &P99_KEYS);
    let frames = metric_u64(&run, run_summary, &SAMPLE_KEYS).unwrap_or(0);

    let mut passes: Vec<Pass> = Vec::new();
    if let Some(list) = run.get("passes").and_then(Value::as_array) {
        for entry in list {
            if !entry.is_object() {
                continue;
            }
            let index =
                get_u32(entry, &["index", "pass", "pass_index"]).unwrap_or(passes.len() as u32 + 1);
            // VIrage names every pass "day-night"; the zone is its part of the track.
            let name = get_str(entry, &["part", "name", "pass_name"]).unwrap_or_default();
            let status = get_str(entry, &["status"]).map(|s| norm_status(&s)).unwrap_or_default();
            let summary = entry.get("summary").filter(|s| s.is_object());
            let pass_fps = metric_f64(entry, summary, &FPS_KEYS);
            let pass_low = metric_f64(entry, summary, &LOW_KEYS).or_else(|| {
                lows.per_pass.iter().find(|(i, _)| *i == index).and_then(|(_, low)| *low)
            });
            let pass_p50 = metric_f64(entry, summary, &P50_KEYS);
            let pass_p95 = metric_f64(entry, summary, &P95_KEYS);
            let pass_p99 = metric_f64(entry, summary, &P99_KEYS);
            let pass_frames = metric_u64(entry, summary, &SAMPLE_KEYS).unwrap_or(0);
            passes.push(Pass {
                index,
                name,
                status,
                fps: pass_fps,
                low1: pass_low,
                p50_ms: pass_p50,
                p95_ms: pass_p95,
                p99_ms: pass_p99,
                frames: pass_frames,
                disturbances: disturbance_texts(entry, false),
            });
        }
    }
    let processors = std::thread::available_parallelism().map_or(1, usize::from) as f64;
    // Fail-closed: run.json's verdict stands. Defender-only samples are counted for information,
    // but they never turn a contaminated run (or zone) into a complete one.
    let defender_samples = count_defender_samples(run_dir, &run, &passes, processors);
    let virage_version = run["build"]["virage_version"].as_str().map(str::to_string);
    let reason = if status == "contaminated" && reason.is_none() {
        let zones: Vec<String> = run["passes"].as_array().into_iter().flatten().zip(&passes)
            .filter(|(_, pass)| pass.status == "contaminated")
            .map(|(entry, pass)| (pass, disturbance_texts(entry, true))).filter(|(_, texts)| !texts.is_empty())
            .map(|(pass, texts)| format!("Zone {}: {}.", pass.index, texts.join(", "))).collect();
        (!zones.is_empty()).then(|| format!("All zones flew, but not all of them count. {}", zones.join(" ")))
    } else { reason };
    Ok(Report {
        virage_version,
        zones: ZONES,
        froze,
        defender_samples,
        status,
        reason,
        failure_code,
        game_exit_code,
        track_sha256,
        passes,
        fps,
        low1,
        p50_ms,
        p95_ms,
        p99_ms,
        frames,
    })
}

impl Report {
    /// The reason already says what happened and what to do, so the general text for the exit code is not needed.
    pub fn explained(&self) -> bool {
        self.froze || self.status == "contaminated" && self.reason.is_some() || self.reason.as_deref() == Some(OFF_ROUTE)
    }

    /// A run only counts as a finished flight when every zone of the route
    /// completed and real frame numbers exist.
    pub fn complete(&self) -> bool {
        self.status == "complete"
            && self.passes.len() == self.zones
            && self.passes.iter().all(|p| p.status == "complete")
            && self.frames > 0
            && self.fps.is_some_and(|f| f.is_finite() && f > 0.0)
    }
}

fn norm_status(status: &str) -> String {
    if status == "canceled" {
        "cancelled".to_string()
    } else {
        status.to_string()
    }
}

fn get_str(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| value.get(*k).and_then(Value::as_str).map(str::to_string))
}

fn get_u32(value: &Value, keys: &[&str]) -> Option<u32> {
    keys.iter().find_map(|k| value.get(*k).and_then(number_u32))
}

fn number_u32(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok())
}

fn number_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|n| i64::try_from(n).ok()))
}

fn number_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_f64().and_then(|f| if f.is_finite() && f >= 0.0 { Some(f as u64) } else { None }))
}

fn metric_f64(source: &Value, summary: Option<&Value>, keys: &[&str]) -> Option<f64> {
    if let Some(summary) = summary {
        for key in keys {
            if let Some(found) = summary.get(*key).and_then(Value::as_f64) {
                return Some(found);
            }
        }
    }
    for key in keys {
        if let Some(found) = source.get(*key).and_then(Value::as_f64) {
            return Some(found);
        }
    }
    None
}

fn metric_u64(source: &Value, summary: Option<&Value>, keys: &[&str]) -> Option<u64> {
    if let Some(summary) = summary {
        for key in keys {
            if let Some(found) = summary.get(*key).and_then(number_u64) {
                return Some(found);
            }
        }
    }
    for key in keys {
        if let Some(found) = source.get(*key).and_then(number_u64) {
            return Some(found);
        }
    }
    None
}

struct FrameLows {
    longest_ms: f64,
    overall: Option<f64>,
    per_pass: Vec<(u32, Option<f64>)>,
}

/// 1% lows from frames.csv, streamed: only the swap chain with the most
/// measured intervals counts, and the pass column links rows to passes.
fn frames_lows(run_dir: &Path) -> FrameLows {
    let empty = FrameLows { longest_ms: 0.0, overall: None, per_pass: Vec::new() };
    let path = run_dir.join("frames.csv");
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(_) => return empty,
    };
    let mut reader = BufReader::new(file);
    let mut header = String::new();
    if reader.read_line(&mut header).unwrap_or(0) == 0 {
        return empty;
    }
    let cols: Vec<String> = header
        .trim_end()
        .split(',')
        .map(|c| c.trim().to_ascii_lowercase())
        .collect();
    let Some(chain_col) = cols.iter().position(|c| c == "swap_chain") else { return empty };
    let Some(ms_col) = cols.iter().position(|c| c == "frametime_ms") else { return empty };
    let Some(pass_col) = cols.iter().position(|c| c == "pass") else { return empty };

    let mut chains: Vec<(String, Vec<(String, f64)>)> = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let fields: Vec<&str> = line.trim_end().split(',').collect();
        let Some(chain) = fields.get(chain_col) else { continue };
        let chain = chain.trim();
        let Some(ms_text) = fields.get(ms_col) else { continue };
        let ms_text = ms_text.trim();
        if ms_text.is_empty() {
            continue;
        }
        let Ok(ms) = ms_text.parse::<f64>() else { continue };
        if !ms.is_finite() || ms <= 0.0 {
            continue;
        }
        let pass = fields.get(pass_col).map(|p| p.trim().to_string()).unwrap_or_default();
        match chains.iter_mut().find(|(name, _)| name.as_str() == chain) {
            Some((_, rows)) => rows.push((pass, ms)),
            None => chains.push((chain.to_string(), vec![(pass, ms)])),
        }
    }
    let mut dominant = match chains.first() {
        Some(chain) => chain,
        None => return empty,
    };
    for chain in &chains {
        if chain.1.len() > dominant.1.len() {
            dominant = chain;
        }
    }
    let overall = low_1pct(&dominant.1.iter().map(|(_, ms)| *ms).collect::<Vec<f64>>());
    let mut per_pass: Vec<(u32, Option<f64>)> = Vec::new();
    for (pass_name, _) in &dominant.1 {
        let Ok(index) = pass_name.parse::<u32>() else { continue };
        if per_pass.iter().any(|(i, _)| *i == index) {
            continue;
        }
        let values: Vec<f64> = dominant
            .1
            .iter()
            .filter(|(p, _)| p.as_str() == pass_name.as_str())
            .map(|(_, ms)| *ms)
            .collect();
        per_pass.push((index, low_1pct(&values)));
    }
    let longest_ms = dominant.1.iter().map(|(_, ms)| *ms).fold(0.0, f64::max);
    FrameLows { longest_ms, overall, per_pass }
}

fn low_1pct(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted: Vec<f64> = values.to_vec();
    sorted.sort_by(|a, b| b.partial_cmp(a).unwrap_or(Ordering::Equal));
    let count = (sorted.len() / 100).max(1);
    let sum: f64 = sorted.iter().take(count).sum();
    if sum.is_finite() && sum > 0.0 {
        Some(1000.0 * count as f64 / sum)
    } else {
        None
    }
}

/// VIrage counts the frames a game hands to DXGI, so it sees none of a game that uses Vulkan.
pub fn vulkan_message(build: &str) -> String {
    format!("'{build}' shows its frames through Vulkan. Freecam can only count DirectX frames, so it cannot measure this build. Use the Activity Kit for it.")
}

/// For a flight that VIrage ended as frozen (exit code 14) without having counted one frame since the
/// game started: such a game most likely did not freeze.
pub const NEVER_COUNTED: &str = "VIrage counted no frame of this build at all, not even while it loaded. The build may show its frames through Vulkan, and freecam can only count DirectX frames. Use the Activity Kit for it.";

/// For a flight that VIrage ended with camera_not_on_route. VIrage names it as a limit of some ports in
/// the fast-drive zone, which they fail from time to time.
pub const OFF_ROUTE: &str = "The view stood still while the camera route went on, so VIrage stopped the flight. Most likely the build could not load the world fast enough, a known limit of some builds in the Fast Drive zone. Fly again: it does not fail every time.";

/// True when presents.csv of a run folder has its header and no frame.
pub fn never_counted(run_dir: &Path) -> bool {
    use std::io::{BufRead, BufReader};
    fs::File::open(run_dir.join("presents.csv")).is_ok_and(|file| {
        let mut lines = BufReader::new(file).lines();
        matches!(lines.next(), Some(Ok(header)) if header.starts_with("qpc_ticks")) && lines.next().is_none()
    })
}

/// One plain sentence per VIrage exit code: what went wrong and what to try.
/// Exit code 0 and unknown codes have nothing to explain.
pub fn explain_exit(code: i32) -> Option<&'static str> {
    Some(match code {
        1 => "VIrage stopped without a specific cause. Read the reason in run.json in the run folder.",
        2 => "The command line, track or local files were invalid and no run was started. Check the paths and the track name.",
        3 => "All zones flew but other programs loaded the PC too much during the capture. Close them and fly again for comparable numbers.",
        4 => "The flight was cancelled by the operator. Start it again when the PC is free.",
        10 => "The camera flight stopped with a scenario error. Read failure.event in run.json, fix the track or settings and retry.",
        11 => "No flight started in time. A first launch can compile shaders for a long time; check the game starts, then retry.",
        12 => "A flight had started but an expected event did not arrive in time. Check victory.log to see where it stopped, then retry.",
        13 => "The game process ended during the flight. Its exit code is in run.json; check the game and the port, then retry.",
        14 => "No frame was presented for 20 s (12 s with the official VIrage) during the capture, so the game froze. Lower the settings or check the build, then retry.",
        15 => "The port could not write a game save. Check that its data folder is writable, then retry.",
        16 => "Background load stayed above the limits before the launch. Close other programs and wait for the PC to be idle.",
        17 => "The flight events did not match the track order, timing or start position. Check the track and the build, then retry.",
        18 => "Frame intervals were missing or unreadable, so the run has no numbers. Read victory.log in the run folder.",
        19 => "A support tool failed: load counters, the Windows trace or process cleanup. Retry, and use an administrator terminal if it repeats.",
        20 => "virage.dll never reached the game. Check that the port runs the game, then try a load-dlls variable or a mods folder.",
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub zone: u32,
    pub zones: u32,
    pub phase: String,
    pub fraction: f64,
}

/// One line of virage.exe stdout as flight progress, or None when the line
/// says nothing about progress (zone previews, the run folder, the final
/// status line, unknown events).
pub fn progress(line: &str) -> Option<Progress> {
    let rest = line.trim().strip_prefix("Flyover: pass ")?;
    let (index, event) = rest.split_once(' ')?;
    let (zone_text, zones_text) = index.split_once('/')?;
    let zone: u32 = zone_text.parse().ok()?;
    let zones: u32 = zones_text.parse().ok()?;
    if zones == 0 {
        return None;
    }
    let (phase, fraction) = match event.trim() {
        "setup teleport" | "setup spawn" => ("Setting up", 0.05),
        "phase warmup" => ("Warming up", 0.12),
        "phase flight" => ("Flying", 0.25),
        "checkpoint quarter" => ("Flying 25%", 0.50),
        "checkpoint half" => ("Flying 50%", 0.70),
        "checkpoint three_quarters" => ("Flying 75%", 0.88),
        "finish flyover" => ("Recorded", 1.0),
        _ => return None,
    };
    let done = f64::from(zone.saturating_sub(1)) + fraction;
    Some(Progress { zone, zones, phase: phase.to_string(), fraction: (done / f64::from(zones)).min(1.0) })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Meta<'a> {
    pub build: &'a str,
    pub console: Console,
    pub fps_cap: u32,
    pub started_utc: &'a str,
    pub tool: &'a Tool,
}

/// The flight summary saved as freecam.json. Results are local only, so the
/// summary always carries ranked false and marks whether the measured flight
/// ran the reference track.
pub fn summary(meta: &Meta, warmup: Option<&Report>, measured: Option<&Report>) -> Value {
    let reference = measured
        .map(|r| r.track_sha256.as_deref() == Some(REFERENCE_TRACK_SHA256))
        .unwrap_or(false);
    json!({
        "kind": "freecam",
        "build": meta.build,
        "console": meta.console.id(),
        "console_label": meta.console.label(),
        "fps_cap": effective_cap(meta.fps_cap),
        "started_utc": meta.started_utc,
        "track": TRACK,
        "zones": ZONES,
        "ranked": false,
        "tool": serde_json::to_value(meta.tool).unwrap_or(Value::Null),
        // From VIrage's own report, so a flight without one stays unlabelled.
        "virage_version": measured.or(warmup).and_then(|r| r.virage_version.as_deref()),
        "reference_track": reference,
        "comparable": measured.map(|r| r.complete() && reference).unwrap_or(false),
        "status": match measured { Some(r) => json!(r.status), None => Value::Null },
        "complete": measured.map(Report::complete).unwrap_or(false),
        "warmup": match warmup { Some(r) => report_json(r), None => Value::Null },
        "measured": match measured { Some(r) => report_json(r), None => Value::Null },
    })
}

fn report_json(report: &Report) -> Value {
    let zones_complete = report.passes.iter().filter(|p| p.status == "complete").count();
    json!({
        "status": report.status,
        "complete": report.complete(),
        "contaminated": report.status == "contaminated",
        "defender_samples": report.defender_samples,
        "zones_complete": zones_complete,
        "reason": report.reason,
        "failure_code": report.failure_code,
        "game_exit_code": report.game_exit_code,
        "track_sha256": report.track_sha256,
        "fps": report.fps,
        "low_1pct_fps": report.low1,
        "p50_ms": report.p50_ms,
        "p95_ms": report.p95_ms,
        "p99_ms": report.p99_ms,
        "frames": report.frames,
        "fps_mean_of_passes": passes_mean(&report.passes),
        "passes": report.passes.iter().map(pass_json).collect::<Vec<Value>>(),
    })
}

fn pass_json(pass: &Pass) -> Value {
    json!({
        "index": pass.index,
        "name": pass.name,
        "status": pass.status,
        "fps": pass.fps,
        "low_1pct_fps": pass.low1,
        "p50_ms": pass.p50_ms,
        "p95_ms": pass.p95_ms,
        "p99_ms": pass.p99_ms,
        "frames": pass.frames,
        "disturbances": pass.disturbances,
    })
}

// Mean of the pass means, but only when every pass reported one.
fn passes_mean(passes: &[Pass]) -> Option<f64> {
    if passes.is_empty() {
        return None;
    }
    let mut sum = 0.0;
    for pass in passes {
        sum += pass.fps?;
    }
    Some(sum / passes.len() as f64)
}

/// What the memory watchdog wrote about a flight that an older Meridian saved as a crash of the game. Both parts of
/// such a flight shared one report file, so it only counts when it is from the last part.
fn unread_guard_stop(dir: &Path, flight: &Value) -> Option<String> {
    if flight["complete"] == true || flight["watchdog"].is_string() { return None; }
    let report: crate::memguard::MemGuardReport = serde_json::from_str(&fs::read_to_string(dir.join("memguard_oom.json")).ok()?).ok()?;
    let part = if flight["measured"].is_object() { "measured" } else { "warmup" };
    let started = find_run(&dir.join(part)).ok()?.file_name()?.to_string_lossy().into_owned();
    // The run folder starts with its time: 20261222T155246Z-4133c290
    let stopped: String = report.utc.chars().filter(char::is_ascii_alphanumeric).collect();
    (!report.killed.is_empty() && stopped.as_str() >= started.split('-').next()?).then(|| crate::memguard_message(&report))
}

/// Brings a flight that an older Meridian saved up to date: zone names instead of the pass name all zones
/// share, and the current text for a GPU error and for a flight without one counted frame.
fn refresh_flight(dir: &Path, flight: &mut Value) {
    if substitute_reason(flight).is_some() {
        flight["comparable"] = json!(false);
    }
    let crash = flight["crash"]["code"].as_str().unwrap_or("").to_string();
    if crash == "gpu_device_hung" {
        flight["crash"]["title"] = json!(crate::audit::device_hung().title);
    }
    if crash.starts_with("gpu_device_") {
        flight["crash"]["advice"] = json!(crate::audit::GPU_ADVICE);
    }
    if let Some(stop) = unread_guard_stop(dir, flight) {
        flight["watchdog"] = json!(stop);
        flight["crash"] = Value::Null;
        flight["note"] = Value::Null;
    }
    let last = if flight["measured"].is_object() { "measured" } else { "warmup" };
    if (flight[last]["failure_code"] == "scenario_mismatch" || flight[last]["failure_code"] == "scenario_error") && flight["note"].is_string() {
        if let Some(report) = find_run(&dir.join(last)).ok().and_then(|run| read_report(&run).ok()).filter(Report::explained) {
            flight[last]["reason"] = json!(report.reason);
            flight["note"] = Value::Null;
        }
    }
    // Fail-closed cross-check, for flights an older Meridian saved as complete (it forgave
    // Defender-only load): if run.json flags any pass of a part contaminated while freecam.json
    // calls that part -- or, for the measured part, the flight -- complete, the verdict is
    // contaminated, never complete.
    for part in ["warmup", "measured"] {
        let claims_complete = flight[part]["complete"] == true
            || flight[part]["status"] == "complete"
            || (part == "measured" && flight["complete"] == true);
        if !claims_complete { continue; }
        let Ok(run_dir) = find_run(&dir.join(part)) else { continue };
        let Some(run): Option<Value> = fs::read_to_string(run_dir.join("run.json")).ok()
            .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()) else { continue };
        let flagged: Vec<usize> = run["passes"].as_array().into_iter().flatten().enumerate()
            .filter(|(_, pass)| pass["status"].as_str().is_some_and(|status| norm_status(status) == "contaminated"))
            .map(|(index, _)| index).collect();
        if flagged.is_empty() { continue; }
        let report = &mut flight[part];
        report["status"] = json!("contaminated");
        report["complete"] = json!(false);
        report["contaminated"] = json!(true);
        if let Some(passes) = report["passes"].as_array_mut() {
            for index in &flagged {
                if let Some(pass) = passes.get_mut(*index) { pass["status"] = json!("contaminated"); }
            }
            report["zones_complete"] = json!(passes.iter().filter(|pass| pass["status"] == "complete").count());
        }
        if part == "measured" {
            flight["status"] = json!("contaminated");
            flight["complete"] = json!(false);
            flight["comparable"] = json!(false);
        }
    }
    for part in ["warmup", "measured"] {
        let report = &flight[part];
        let stalled = report["failure_code"] == "frames_stalled";
        let shared_name = report["passes"].as_array()
            .is_some_and(|passes| passes.len() > 1 && passes.iter().all(|pass| pass["name"] == passes[0]["name"]));
        if !stalled && !shared_name {
            continue;
        }
        let run_dir = find_run(&dir.join(part)).ok();
        if stalled && run_dir.as_deref().is_some_and(never_counted) {
            flight["note"] = json!(NEVER_COUNTED);
            flight[part]["reason"] = json!(NEVER_COUNTED);
        }
        if !shared_name {
            continue;
        }
        let run: Value = run_dir.and_then(|run| fs::read_to_string(run.join("run.json")).ok())
            .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()).unwrap_or(Value::Null);
        for (i, pass) in flight[part]["passes"].as_array_mut().into_iter().flatten().enumerate() {
            // Without a name the page shows the zone's number.
            pass["name"] = json!(run["passes"][i]["part"].as_str().unwrap_or(""));
        }
    }
}

/// The saved flight in `dir`, up to date, with its folder under "dir" and its ZIP under "zip".
/// `None` without a readable freecam.json.
pub fn past_flight(dir: &Path) -> Option<Value> {
    let mut value: Value = serde_json::from_str(&fs::read_to_string(dir.join("freecam.json")).ok()?).ok()?;
    if !value.is_object() { return None; }
    refresh_flight(dir, &mut value);
    let object = value.as_object_mut()?;
    object.insert("dir".to_string(), Value::String(dir.display().to_string()));
    let zip = crate::flight_zip::path_for(dir).filter(|zip| zip.is_file());
    object.insert("zip".to_string(), zip.map_or(Value::Null, |zip| Value::String(zip.display().to_string())));
    Some(value)
}

/// All past flights under `root`, newest first. Unreadable freecam.json files are skipped.
pub fn history(root: &Path) -> Vec<Value> {
    let mut items: Vec<(SystemTime, String, Value)> = Vec::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(value) = past_flight(&dir) else { continue };
        let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mtime = fs::metadata(dir.join("freecam.json"))
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        items.push((mtime, name, value));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    items.into_iter().map(|(_, _, value)| value).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let path = std::env::temp_dir().join(format!("freecam-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            TempDir(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn console_profiles() {
        for ok in ["series-s", "series_s", "series s", "S", " Series-S "] {
            assert_eq!(Console::parse(ok).unwrap(), Console::S, "input {ok}");
        }
        for ok in ["series-x", "series_x", "series x", "X"] {
            assert_eq!(Console::parse(ok).unwrap(), Console::X, "input {ok}");
        }
        assert!(Console::parse("both").is_err());
        assert!(Console::parse("").is_err());
        let s = Console::S;
        assert_eq!(s.label(), "Series S");
        assert_eq!(s.resolution(), "1920x1080");
        assert_eq!(s.id(), "series-s");
        let x = Console::X;
        assert_eq!(x.label(), "Series X");
        let page = include_str!("../../ui/app.js");
        assert!(page.contains(&format!("consoles: \"{}\"", Console::DEFAULT.id())), "the page starts with the same console");
        assert_eq!(x.resolution(), "3840x2160");
        assert_eq!(x.id(), "series-x");
    }

    #[test]
    fn tool_pin_pairs() {
        assert_eq!(
            match_pins(
                "c40a7fb252724c2d6f76ab4ad748049b2f4e19a77c023385b204c0982f5ef571",
                "f355287bdc07ca237b9f6050a290bf4ae443b2db6d7e2489d3302e7dd2ce00fa"
            ),
            Some("0.1.0+dora.1")
        );
        assert_eq!(
            match_pins(
                "c1073ad255e8c251db86b691efd8f2a9cc038b9a3ac2cb6576d2b4aba07be486",
                "9836cb0fb0bc1de5b24f40f952aa98d5b8281198c46fcc2fdb847cacd552c3de"
            ),
            Some("0.7.3+dora.2")
        );
        assert_eq!(
            match_pins(
                "333c0016fd0c1bb5bddbf230bc75de6ba0f35e13dd11e4d7b1e5c06bf117081c",
                "17c17de93b19e736ef7fdb3d0563879ed5033e275593cb5288d12f30638b4593"
            ),
            Some("0.7.3")
        );
        assert_eq!(
            match_pins(
                "e43b817e472319c45cad5e2d86b2a44a985df947de4d06e665f466ed364ce777",
                "d056ef20bbcfb06b089aa4f17c70968a00d643c44bde067cbc28a6250576cca5"
            ),
            Some("0.7.2")
        );
        assert_eq!(
            match_pins(
                "333c0016fd0c1bb5bddbf230bc75de6ba0f35e13dd11e4d7b1e5c06bf117081c",
                "d056ef20bbcfb06b089aa4f17c70968a00d643c44bde067cbc28a6250576cca5"
            ),
            None
        );
        assert_eq!(match_pins("0000", "0000"), None);
    }

    #[test]
    fn tool_pin_halves_must_match() {
        let (_, new_exe, new_dll) = PINS[0];
        let (_, old_exe, old_dll) = PINS[1];
        assert_eq!(known_pin_version(new_exe, new_dll), Ok(Some(FORK_VERSION)));
        assert_eq!(known_pin_version(old_exe, old_dll), Ok(Some("0.7.3+dora.2")));
        assert_eq!(known_pin_version("0000", "0000"), Ok(None));
        let err = known_pin_version(new_exe, old_dll).unwrap_err();
        assert!(err.contains(FORK_VERSION) && err.contains("0.7.3+dora.2"), "{err}");
        assert!(err.contains("virage.exe") && err.contains("tools\\virage.dll"), "{err}");
        let err = known_pin_version(new_exe, "0000").unwrap_err();
        assert!(err.contains(FORK_VERSION) && err.contains("not from a known"), "{err}");
        let err = known_pin_version("0000", old_dll).unwrap_err();
        assert!(err.contains("0.7.3+dora.2") && err.contains("not from a known"), "{err}");
    }

    #[test]
    fn sha256_of_empty_file() {
        let guard = TempDir::new("shaempty");
        let path = guard.path().join("empty.bin");
        fs::write(&path, b"").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn tool_accepts_folder_and_exe_with_unknown_pair() {
        let guard = TempDir::new("toolok");
        let root = guard.path().join("virage-v0.7.3-win-x64");
        fs::create_dir_all(root.join("tools")).unwrap();
        fs::create_dir_all(root.join("tracks")).unwrap();
        fs::write(root.join("virage.exe"), b"stub runner").unwrap();
        fs::write(root.join("tools").join("virage.dll"), b"stub dll").unwrap();
        fs::write(root.join("tracks").join("virage-reference.toml"), b"[track]").unwrap();
        let tool = find_tool(&root).unwrap();
        assert_eq!(tool.exe, root.join("virage.exe"));
        assert_eq!(tool.version, None);
        assert!(!tool.verified);
        let tool_via_exe = find_tool(&root.join("virage.exe")).unwrap();
        assert_eq!(tool_via_exe, tool);
    }

    #[test]
    fn tool_missing_files_error() {
        let guard = TempDir::new("toolmiss");
        let root = guard.path().join("virage");
        fs::create_dir_all(&root).unwrap();
        let err = find_tool(&root).unwrap_err();
        assert!(err.contains("virage.exe"), "message was {err}");
        fs::write(root.join("virage.exe"), b"stub").unwrap();
        let err = find_tool(&root).unwrap_err();
        assert!(err.contains("virage.dll"), "message was {err}");
        fs::create_dir_all(root.join("tools")).unwrap();
        fs::write(root.join("tools").join("virage.dll"), b"stub").unwrap();
        let err = find_tool(&root).unwrap_err();
        assert!(err.contains("virage-reference.toml"), "message was {err}");
        fs::create_dir_all(root.join("tracks")).unwrap();
        fs::write(root.join("tracks").join("virage-reference.toml"), b"[track]").unwrap();
        assert!(find_tool(&root).is_ok());
    }

    #[test]
    fn tool_rejects_wrong_input() {
        let guard = TempDir::new("toolbad");
        let notes = guard.path().join("notes.txt");
        fs::write(&notes, b"x").unwrap();
        assert!(find_tool(&notes).is_err());
        assert!(find_tool(&guard.path().join("missing")).is_err());
        assert!(find_tool(&guard.path().join("missing").join("virage.exe")).is_err());
    }

    fn sample_plan(prefixes: Vec<String>, title_settings: Option<PathBuf>) -> Plan {
        Plan {
                build_exe: PathBuf::from(r"D:\ports\victory\victory.exe"),
            game_exe: PathBuf::from(r"D:\Game\game_scarlett_master.exe"),
            console: Console::S,
            prefixes,
            title_settings,
            cache_dir: PathBuf::from(r"D:\bench\flight-cache"),
            runs_dir: PathBuf::from(r"D:\bench\flights\20261222T101010Z\measured"),
            }
    }

    fn as_strings(args: &[OsString]) -> Vec<String> {
        args.iter().map(|a| a.to_string_lossy().to_string()).collect()
    }

    #[test]
    fn arguments_full_plan() {
        let plan = sample_plan(
            vec!["VICTORY_".to_string(), "KELVAROQ_".to_string()],
            Some(PathBuf::from(r"D:\bench\settings")),
        );
        let args = as_strings(&arguments(&plan));
        assert_eq!(args[0], "--track");
        assert_eq!(args[1], "virage-reference");
        let want = vec![
            "--executable", "D:\\ports\\victory\\victory.exe",
            "--game", "D:\\Game\\game_scarlett_master.exe",
            "--runs", "D:\\bench\\flights\\20261222T101010Z\\measured",
            "--cache", "D:\\bench\\flight-cache",
            "--title-settings", "D:\\bench\\settings",
            "--env-prefix", "VICTORY_",
            "--load-dlls-env", "VICTORY_LOAD_DLLS",
            "--env-prefix", "KELVAROQ_",
            "--load-dlls-env", "KELVAROQ_LOAD_DLLS",
        ];
        for item in &want {
            assert!(args.contains(&item.to_string()), "missing {item} in {args:?}");
        }
        let settings_pos = args.iter().position(|a| a == "--title-settings").unwrap();
        let prefix_pos = args.iter().position(|a| a == "--env-prefix").unwrap();
        assert!(settings_pos < prefix_pos);
        assert_eq!(args[args.len() - 2], "--startup-timeout");
        assert_eq!(args[args.len() - 1], "2400");
        for absent in ["--no-inject", "--console", "--mods-dir", "--scout"] {
            assert!(!args.contains(&absent.to_string()), "{absent} must not be passed");
        }
    }

    #[test]
    fn every_build_starts_as_the_chosen_console() {
        for (console, id) in [(Console::S, "series-s"), (Console::X, "series-x")] {
            for prefixes in [vec![], vec!["VICTORY_".to_string()], vec!["LARP_".to_string()]] {
                let args = as_strings(&arguments(&Plan { console, ..sample_plan(prefixes, None) }));
                let at = args.iter().position(|a| a == "--arg=--console").expect("--console for the build");
                assert_eq!(args[at + 1], format!("--arg={id}"));
                assert_eq!(args.iter().filter(|a| a.starts_with("--arg")).count(), 2);
            }
        }
    }

    #[test]
    fn no_option_only_one_version_of_virage_knows() {
        let args = as_strings(&arguments(&sample_plan(Vec::new(), None)));
        assert!(!args.iter().any(|a| a == "--profile" || a == "--idle-timeout" || a.starts_with("--max-background")),
            "the limits are built into Meridian's version of VIrage: {args:?}");
        assert_eq!(args[args.len() - 2..], ["--startup-timeout", "2400"]);
    }

    #[test]
    fn arguments_without_prefixes() {
        let plan = sample_plan(Vec::new(), None);
        let args = as_strings(&arguments(&plan));
        for absent in ["--env-prefix", "--load-dlls-env", "--title-settings"] {
            assert!(!args.contains(&absent.to_string()), "{absent} must not be passed");
        }
        assert!(args.contains(&"--runs".to_string()));
        assert_eq!(args[args.len() - 2], "--startup-timeout");
    }

    fn kit() -> Value {
        json!({
            "switches": [
                {"name": "FRAME_RATE", "value": "60"},
                {"name": "UPSCALER", "value": "off"},
                {"name": "NATIVE_SIZE", "value": ""},
                {"name": "TEXTURE_DETAIL", "value": "full"},
                {"name": "DLSS", "value": "0"},
                {"name": "VSYNC", "value": "1"},
            ]
        })
    }

    fn value_of<'a>(env: &'a [(String, Option<String>)], name: &str) -> Option<Option<&'a str>> {
        env.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_deref())
    }

    fn count_of(env: &[(String, Option<String>)], name: &str) -> usize {
        env.iter().filter(|(n, _)| n == name).count()
    }

    fn assert_unique_names(env: &[(String, Option<String>)]) {
        for (name, _) in env {
            assert_eq!(count_of(env, name), 1, "duplicate variable {name}");
        }
    }

    #[test]
    fn environment_victory_s_cap_rule() {
        for (cap, frame_rate, title_fps) in
            [(0u32, "240", "240"), (60, "60", "60"), (240, "240", "240"), (5000, "1000", "1000")]
        {
            let env = environment(&kit(), &["VICTORY_".to_string()], &Console::S, cap);
            assert_unique_names(&env);
            assert_eq!(count_of(&env, "VICTORY_FRAME_RATE"), 1);
            assert_eq!(value_of(&env, "VICTORY_FRAME_RATE"), Some(Some(frame_rate)));
            assert_eq!(value_of(&env, "VICTORY_TITLE_FPS"), Some(Some(title_fps)));
            assert_eq!(value_of(&env, "VICTORY_RESOLUTION"), Some(Some("1920x1080")));
            assert_eq!(value_of(&env, "VICTORY_DEVICE_TYPE"), Some(Some("series_s")));
            assert_eq!(value_of(&env, "VICTORY_UPSCALER"), Some(Some("off")));
            // empty kit switch and the mod gate are removals
            assert_eq!(value_of(&env, "VICTORY_NATIVE_SIZE"), Some(None));
            assert_eq!(value_of(&env, "VICTORY_NO_MODS"), Some(None));
            // the always-set keys win over kit switches
            assert_eq!(value_of(&env, "VICTORY_VSYNC"), Some(Some("0")));
            assert_eq!(value_of(&env, "VICTORY_NVPROFILE"), Some(Some("0")));
            assert_eq!(value_of(&env, "VICTORY_NZPROFILE"), Some(Some("0")));
            assert_eq!(value_of(&env, "VICTORY_MFG_UNLOCKER"), Some(Some("0")));
            assert_eq!(value_of(&env, "VICTORY_NO_MFG_UNLOCKER"), Some(Some("1")));
            assert_eq!(value_of(&env, "VICTORY_RR"), Some(Some("0")));
            assert_eq!(value_of(&env, "VICTORY_DRAW_SCALE"), Some(Some("1.0")));
            assert_eq!(value_of(&env, "VICTORY_CROWD_DENSITY"), Some(Some("1.0")));
            assert_eq!(value_of(&env, "VICTORY_TRAFFIC_DENSITY"), Some(Some("1.0")));
            assert_eq!(value_of(&env, "VICTORY_FRAME_INTERVAL_MS"), Some(Some("0")));
            assert_eq!(value_of(&env, "VICTORY_FRAME_INTERVAL_US"), Some(Some("1000")));
        }
    }

    #[test]
    fn environment_console_x() {
        let env = environment(&kit(), &["KELVAROQ_".to_string()], &Console::X, 240);
        assert_eq!(value_of(&env, "KELVAROQ_RESOLUTION"), Some(Some("3840x2160")));
        assert_eq!(value_of(&env, "KELVAROQ_DEVICE_TYPE"), Some(Some("series_x")));
        assert_eq!(value_of(&env, "KELVAROQ_TITLE_FPS"), Some(Some("240")));
    }

    #[test]
    fn environment_larp_has_no_interval_extras() {
        let env = environment(&kit(), &["LARP_".to_string()], &Console::S, 240);
        assert_eq!(value_of(&env, "LARP_FRAME_INTERVAL_MS"), None);
        assert_eq!(value_of(&env, "LARP_FRAME_INTERVAL_US"), None);
        assert_eq!(value_of(&env, "LARP_TITLE_FPS"), None);
        assert_eq!(value_of(&env, "LARP_NO_MODS"), Some(None));
        assert_eq!(value_of(&env, "LARP_FRAME_RATE"), Some(Some("240")));
    }

    #[test]
    fn environment_two_prefixes() {
        let env = environment(
            &kit(),
            &["VICTORY_".to_string(), "LARP_".to_string()],
            &Console::S,
            240,
        );
        assert_unique_names(&env);
        assert!(value_of(&env, "VICTORY_TITLE_FPS").is_some());
        assert!(value_of(&env, "LARP_TITLE_FPS").is_none());
    }

    #[test]
    fn environment_jaxe_extras() {
        let env = environment(&kit(), &["JAXE_".to_string()], &Console::S, 240);
        assert_unique_names(&env);
        assert_eq!(value_of(&env, "JAXE_DISPLAY_MODE"), Some(Some("1920x1080")));
        assert_eq!(value_of(&env, "JAXE_WINDOW_MODE"), Some(Some("windowed")));
        assert_eq!(count_of(&env, "JAXE_UPSCALER"), 1);
        assert_eq!(value_of(&env, "JAXE_UPSCALER"), Some(Some("6")));
        assert_eq!(value_of(&env, "JAXE_FSR_4K"), Some(Some("0")));
        assert_eq!(value_of(&env, "JAXE_FSR_PC"), Some(Some("0")));
        assert_eq!(value_of(&env, "JAXE_FIDELITYFX_FRAMEGEN"), Some(Some("0")));
        assert_eq!(value_of(&env, "JAXE_ALLOW_TEARING"), Some(Some("1")));
        assert_eq!(value_of(&env, "JAXE_FRAME_INTERVAL_MS"), Some(Some("0")));
        assert_eq!(value_of(&env, "JAXE_FRAME_INTERVAL_US"), Some(Some("1000")));
        assert_eq!(value_of(&env, "JAXE_TITLE_FPS"), Some(Some("240")));
    }

    #[test]
    fn environment_vesper_extras_no_duplicates() {
        let env = environment(&kit(), &["VESPER_".to_string()], &Console::X, 240);
        assert_unique_names(&env);
        assert_eq!(count_of(&env, "VESPER_FRAME_INTERVAL_MS"), 1);
        assert_eq!(count_of(&env, "VESPER_TITLE_FPS"), 1);
        assert_eq!(count_of(&env, "VESPER_UPSCALER"), 1);
        assert_eq!(value_of(&env, "VESPER_UPSCALER"), Some(Some("off")));
        assert_eq!(value_of(&env, "VESPER_DISPLAY_MODE"), Some(Some("3840x2160")));
        assert_eq!(value_of(&env, "VESPER_BORDERLESS"), Some(Some("0")));
        assert_eq!(value_of(&env, "VESPER_FSR_4K"), Some(Some("0")));
        assert_eq!(value_of(&env, "VESPER_PORT_RT"), Some(Some("1")));
        assert_eq!(value_of(&env, "VESPER_FRAME_INTERVAL_US"), Some(Some("1000")));
    }

    #[test]
    fn environment_unknown_prefix_gets_interval_extras() {
        let env = environment(&kit(), &["OTHER_".to_string()], &Console::S, 60);
        assert_eq!(value_of(&env, "OTHER_FRAME_INTERVAL_MS"), Some(Some("0")));
        assert_eq!(value_of(&env, "OTHER_FRAME_INTERVAL_US"), Some(Some("1000")));
        assert_eq!(value_of(&env, "OTHER_TITLE_FPS"), Some(Some("60")));
    }

    #[test]
    fn fsr_folder_needs_the_loader_and_the_upscaler() {
        let guard = TempDir::new("fsrfolder");
        let dir = guard.path().join("runtimes").join("fsr");
        assert_eq!(fsr_folder(guard.path()), None);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("amd_fidelityfx_loader_dx12.dll"), "MZ").unwrap();
        assert_eq!(fsr_folder(guard.path()), None);
        fs::write(dir.join("amd_fidelityfx_upscaler_dx12.dll"), "MZ").unwrap();
        assert_eq!(fsr_folder(guard.path()), Some(dir));
    }

    #[test]
    fn victory_flights_get_the_fsr_folder_under_each_prefix() {
        let prefixes = ["LARP_".to_string(), "VICTORY_".to_string()];
        let env = victory_environment(&prefixes, Some(Path::new("runtimes/fsr")));
        for name in ["LARP_FIDELITYFX_DIR", "VICTORY_FIDELITYFX_DIR"] {
            assert!(env.contains(&(name.to_string(), OsString::from("runtimes/fsr"))), "{name}");
        }
        assert!(!victory_environment(&prefixes, None).iter().any(|(name, _)| name.ends_with("FIDELITYFX_DIR")));
    }

    #[test]
    fn environment_without_prefixes() {
        let env = environment(&kit(), &[], &Console::S, 240);
        assert!(env.is_empty());
    }

    const PROFILE_SETTINGS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rage__fwSystemSettingsCollection />\n";

    const SERIES_S_INI: &str = r#"; Fair-test console profile: series-s. Every value is what the game chose for series-s itself,
; except frame_rate, desired_fps and sync_interval (60 fps for every build, user 10 Dec 2026).
[picture]
resolution = 1920x1080
frame_rate = 60 ; console 30
scaling_mode = 1/1
taa = 2
motion_blur = on
motion_blur_limit = 16
motion_blur_scale = 1
gamma = 15
sync_interval = 1 ; console 2
[untested]
desired_fps = 60 ; console 30
directional_shadow_quality = medium
global_illumination_quality = medium
graphics_quality_preset = 0
lighting_quality = medium
local_shadow_quality = low
mirror_quality = high
particle_quality = medium
reflection_quality = low
subsurface_scatter_quality = medium
tessellation = low
texture_quality = medium
volumetrics_quality = 4
water_quality = 4
async_compute_enabled = on
alpha_transmission = high
bvh_quality = low
damage_models_enabled = on
decal_quality = high
decoration_texture_shift = 1
deepsurface_quality = high
directional_screen_space_shadow_quality = 0
fur_display_quality = medium
grass_lod = 0.8
hair_gpu_memory_budget = low
hair_simulation_quality = low
object_detail_distance = 1
texture_distance_all = 1
texture_distance_high_mat = 0.25
texture_distance_medium_mat = 0.5
texture_distance_low_mat = 1
texture_distance_buildings = 1
texture_distance_objects = 1
texture_distance_hd_models = 1
texture_distance_lone_hd = 1
texture_distance_distant = 2
texture_distance_far_1 = 4
texture_distance_far_2 = 8
texture_distance_far_3 = 16
texture_distance_far_4 = 32
small_cull_threshold = 1
texture_upgrades_a_frame = 5
texture_streaming_quality = low
lens_flares_screen_res_div_exponent = 2
people_texture_limit = ultra
people_props_texture_limit = ultra
pom_quality = medium
rt_directional_shadows = low
rt_local_shadows = low
rt_lod_light_shadows = off
rt_dynamic_shadows = on
shadow_alpha_shadow_quality = low
shadow_alpha_tinted_shadows = off
shadow_grass_shadows = low
shadow_long_shadows = off
shadow_particle_shadows = on
shadow_soft_shadows = high
sharpen_intensity = 1
ssro_sample_count = 2
transfer_queues_enabled = on
tree_quality = low
tree_tessellation_enabled = off
imposter_quality = low
vehicle_lod_bias = 0
vehicle_texture_limit = medium
vehicle_hd_count = 0
volumetrics_lighting_quality = low
volumetrics_raymarch_resolution_unclamped = off
water_lighting_quality = high
water_reflection_res_x = 512
water_reflection_res_y = 256
water_reflection_ssr = on
water_simulation_quality = medium
water_surface_wave_sim_quality = medium
water_tessellation_quality = low
weapon_texture_limit = low
world_height_shadow_quality = 0
map_msaa = off
vrs_enabled = off
timecycle_quality = low
texture_level_bias = -1.5
"#;

    type ParsedSection = (String, Vec<(String, String)>);

    // Parses the generated file without dedupe so duplicates are visible.
    fn parse_output_ini(text: &str) -> (Vec<ParsedSection>, usize, usize) {
        let mut sections: Vec<ParsedSection> = Vec::new();
        let mut total = 0;
        let mut duplicates = 0;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                sections.push((line[1..line.len() - 1].to_string(), Vec::new()));
                continue;
            }
            let (key, value) = line.split_once('=').expect("key = value line");
            let section = sections.last_mut().expect("key inside a section");
            let key = key.trim();
            if section.1.iter().any(|(k, _)| k.eq_ignore_ascii_case(key)) {
                duplicates += 1;
            }
            section.1.push((key.to_string(), value.trim().to_string()));
            total += 1;
        }
        (sections, total, duplicates)
    }

    fn ini_value<'a>(
        sections: &'a [(String, Vec<(String, String)>)],
        section: &str,
        key: &str,
    ) -> Option<&'a str> {
        sections
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(section))
            .and_then(|(_, keys)| keys.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn title_settings_full_profile() {
        let guard = TempDir::new("settingsfull");
        let dir = write_title_settings(SERIES_S_INI, PROFILE_SETTINGS_XML, 0, guard.path()).unwrap();
        assert_eq!(dir, guard.path().join("7952987A"));
        let text = fs::read_to_string(dir.join("settings.ini")).unwrap();
        let saved_profile = fs::read_to_string(dir.join("storage").join("settings").join("settings.xml")).unwrap();
        assert_eq!(saved_profile, PROFILE_SETTINGS_XML, "profile settings.xml missing from the title settings folder");
        assert!(text.starts_with(';'), "generated-by header missing");
        let (sections, total, duplicates) = parse_output_ini(&text);
        assert_eq!(duplicates, 0, "no duplicate keys allowed");
        assert!(total >= 110, "expected at least 110 keys, got {total}");
        for (key, value) in PICTURE_LOCKS {
            assert_eq!(ini_value(&sections, "picture", key), Some(value), "lock {key}");
        }
        assert_eq!(ini_value(&sections, "picture", "resolution"), Some("1920x1080"));
        assert_eq!(ini_value(&sections, "picture", "frame_rate"), Some("60"));
        assert_eq!(ini_value(&sections, "picture", "sync_interval"), Some("1"));
        assert_eq!(ini_value(&sections, "untested", "desired_fps"), Some("60"));
        assert_eq!(ini_value(&sections, "untested", "texture_level_bias"), Some("-1.5"));
        assert_eq!(ini_value(&sections, "untested", "manual_mip_bias"), Some("-1.5"));
        assert_eq!(ini_value(&sections, "untested", "object_detail_distance"), Some("1"));
        assert_eq!(ini_value(&sections, "untested", "lod_scale"), Some("1"));
        assert_eq!(ini_value(&sections, "untested", "decoration_texture_shift"), Some("1"));
        assert_eq!(ini_value(&sections, "untested", "decoration_resolution_shift"), Some("1"));
        assert!(!text.contains("console 30"), "comments must be stripped");
    }

    const REFUSED_LOG: &str = "2026-12-22T18:00:39Z  WARN larp_hle::settings: settings: D:\\x\\settings.ini line 42: `4` is not a value of volumetrics_quality (default, low, medium, high, ultra), ignored
\u{1b}[33m WARN\u{1b}[0m settings: x line 53: `0.8` is not a value of grass_lod (default, 0.25, 0.5, 0.75, 1, 1.5, 2, 4), ignored
 WARN settings: x line 110: unknown key `texture_level_bias`, ignored
 WARN settings: x line 131: `-1.5` is not a value of manual_mip_bias (default, -2, -1, -0.5, 0, 0.5, 1), ignored
readback #1: grass_lod=0.8 manual_mip_bias=-1.5
readback #2: frame_rate=240 grass_lod=1 manual_mip_bias=0 volumetrics_quality=4
";

    #[test]
    fn a_refused_console_value_becomes_the_closest_one() {
        let closest = closest_values(REFUSED_LOG);
        let short: Vec<_> = closest.iter().map(|c| (c.key.as_str(), c.want.as_str(), c.used.as_str())).collect();
        assert_eq!(short, [("grass_lod", "0.8", "0.75"), ("texture_level_bias", "-1.5", "-1")]);
        assert!(closest_values("all options set").is_empty());

        let guard = TempDir::new("closest");
        let dir = write_title_settings(&with_closest(SERIES_S_INI, &closest), PROFILE_SETTINGS_XML, 0, guard.path()).unwrap();
        let (sections, total, duplicates) = parse_output_ini(&fs::read_to_string(dir.join("settings.ini")).unwrap());
        assert_eq!(ini_value(&sections, "untested", "grass_lod"), Some("0.75"));
        assert_eq!(ini_value(&sections, "untested", "texture_level_bias"), Some("-1"));
        assert_eq!(ini_value(&sections, "untested", "manual_mip_bias"), Some("-1"));
        assert_eq!(duplicates, 0);

        // Without a refused value the file stays the same.
        let plain = TempDir::new("closestnone");
        let dir = write_title_settings(&with_closest(SERIES_S_INI, &[]), PROFILE_SETTINGS_XML, 0, plain.path()).unwrap();
        let (sections, same_total, _) = parse_output_ini(&fs::read_to_string(dir.join("settings.ini")).unwrap());
        assert_eq!((same_total, ini_value(&sections, "untested", "grass_lod")), (total, Some("0.8")));
    }

    #[test]
    fn a_console_value_the_game_already_has_is_not_replaced() {
        let last = "readback #2: frame_rate=240 grass_lod=1 manual_mip_bias=0 volumetrics_quality=4";
        let log = |readback: &str| REFUSED_LOG.replace(last, readback);
        let keys = |log: &str| closest_values(log).into_iter().map(|c| c.key).collect::<Vec<_>>();
        assert!(keys(&log("readback #2: grass_lod=0.8 manual_mip_bias=-1.5")).is_empty());
        assert!(keys(&log("\u{1b}[2mreadback #2:\u{1b}[0m grass_lod=0.800000 texture_level_bias=-1.50")).is_empty());
        assert_eq!(keys(&log("readback #2: grass_lod=0.8 manual_mip_bias=0")), ["texture_level_bias"]);
        assert_eq!(keys(&log("readback #2: grass_lod=1 texture_level_bias=-1.5")), ["grass_lod"]);
        // Nothing shows that the game runs with another value.
        assert!(keys(&log("readback #2: frame_rate=240")).is_empty());
        assert!(keys(REFUSED_LOG.split("readback").next().unwrap()).is_empty());
    }

    #[test]
    fn a_flight_without_a_warm_up_reads_the_newest_earlier_one() {
        let guard = TempDir::new("earlierlog");
        let exe = guard.path().join("build.exe");
        fs::write(&exe, "x").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        for (flight, text) in [("20260101T000000Z-my-build-series-s", "old"), ("20260102T000000Z-my-build-series-s", "new"),
            ("20260103T000000Z-other-my-build-series-s", "other build"), ("20260104T000000Z-my-build-series-x", "other console")] {
            let run = guard.path().join(flight).join("warmup").join("run1");
            fs::create_dir_all(&run).unwrap();
            fs::write(run.join("run.json"), "{}").unwrap();
            fs::write(run.join("victory.log"), text).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let log = earlier_warmup_log(guard.path(), "my-build", &Console::S, &exe).expect("a log");
        assert_eq!(fs::read_to_string(log).unwrap(), "new");
        fs::write(&exe, "newer build").unwrap();
        assert_eq!(earlier_warmup_log(guard.path(), "my-build", &Console::S, &exe), None);
    }

    #[test]
    fn profile_settings_come_from_the_kits_saves() {
        let guard = TempDir::new("profilexml");
        let kit = guard.path().join("kit");
        let fair = kit.join("fair");
        fs::create_dir_all(&fair).unwrap();
        assert!(read_profile_settings(&fair).is_err(), "no profile settings yet");
        let openworld = kit.join("saves").join("openworld").join(TITLE_ID).join("storage").join("settings").join("settings.xml");
        fs::create_dir_all(openworld.parent().unwrap()).unwrap();
        fs::write(&openworld, PROFILE_SETTINGS_XML).unwrap();
        assert_eq!(read_profile_settings(&fair).unwrap(), PROFILE_SETTINGS_XML);
        fs::remove_file(&openworld).unwrap();
        let city = kit.join("saves").join("city").join(TITLE_ID).join("storage").join("settings").join("settings.xml");
        fs::create_dir_all(city.parent().unwrap()).unwrap();
        fs::write(&city, "<city/>").unwrap();
        assert_eq!(read_profile_settings(&fair).unwrap(), "<city/>");
    }

    #[test]
    fn title_settings_cap_rule() {
        let guard = TempDir::new("settingscap");
        let ini = "[picture]\nframe_rate = 30\n[untested]\nbvh_quality = low\n";
        for (cap, want) in [
            (0u32, "60"), (15, "20"), (20, "20"), (30, "30"), (35, "40"), (40, "40"),
            (41, "60"), (240, "60"), (5000, "60"),
        ] {
            let dir = write_title_settings(ini, PROFILE_SETTINGS_XML, cap, guard.path()).unwrap();
            let text = fs::read_to_string(dir.join("settings.ini")).unwrap();
            let (sections, _, _) = parse_output_ini(&text);
            assert_eq!(ini_value(&sections, "picture", "frame_rate"), Some(want), "cap {cap}");
        }
    }

    #[test]
    fn title_settings_dedupes_and_defaults() {
        let guard = TempDir::new("settingsdedup");
        let ini = "[picture]\naa = 1\nAA = 2\n[untested]\nb = 3\n";
        let dir = write_title_settings(ini, PROFILE_SETTINGS_XML, 240, guard.path()).unwrap();
        let text = fs::read_to_string(dir.join("settings.ini")).unwrap();
        let (sections, _, duplicates) = parse_output_ini(&text);
        assert_eq!(duplicates, 0);
        assert_eq!(ini_value(&sections, "picture", "aa"), Some("1"), "first value wins");
        assert_eq!(ini_value(&sections, "picture", "sync_interval"), Some("1"), "sync_interval defaults to 1");
        assert_eq!(ini_value(&sections, "untested", "b"), Some("3"));
    }

    #[test]
    fn cache_wipe_removes_contents() {
        let guard = TempDir::new("cachewipe");
        let owner = guard.path().join("owner");
        let cache = owner.join("build-series-s");
        fs::create_dir_all(cache.join("sub")).unwrap();
        fs::write(cache.join("a.txt"), b"a").unwrap();
        fs::write(cache.join("sub").join("b.txt"), b"b").unwrap();
        let wipe = clear_cache(&cache, &owner).unwrap();
        assert_eq!(wipe.removed, 3);
        assert_eq!(wipe.locked, 0);
        assert!(cache.is_dir(), "the cache folder itself is kept");
        assert!(!cache.join("a.txt").exists());
        assert!(!cache.join("sub").exists());
    }

    #[test]
    fn cache_guard_refuses_equal_and_outside() {
        let guard = TempDir::new("cacheguard");
        let owner = guard.path().join("owner");
        fs::create_dir_all(owner.join("cache")).unwrap();
        fs::write(owner.join("cache").join("a.txt"), b"a").unwrap();
        assert!(clear_cache(&owner, &owner).is_err());
        let elsewhere = guard.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("a.txt"), b"a").unwrap();
        assert!(clear_cache(&elsewhere, &owner).is_err());
        assert!(elsewhere.join("a.txt").exists());
        assert!(owner.join("cache").join("a.txt").exists());
    }

    #[test]
    fn cache_missing_dir_is_empty_wipe() {
        let guard = TempDir::new("cachemiss");
        let owner = guard.path().join("owner");
        fs::create_dir_all(&owner).unwrap();
        let wipe = clear_cache(&owner.join("nope"), &owner).unwrap();
        assert_eq!(wipe, CacheWipe { removed: 0, locked: 0 });
    }

    #[cfg(windows)]
    #[test]
    fn cache_guard_refuses_a_junction() {
        let guard = TempDir::new("cachejunct");
        let owner = guard.path().join("owner");
        let real = owner.join("real");
        fs::create_dir_all(&real).unwrap();
        let link = owner.join("link");
        let made = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&link)
            .arg(&real)
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false);
        if !made {
            return; // no junction support here, so the guard cannot be exercised
        }
        assert!(clear_cache(&link, &owner).is_err(), "a junction must be refused");
        assert!(real.is_dir(), "the junction target must survive");
    }

    #[cfg(windows)]
    #[test]
    fn cache_wipe_deletes_link_not_target() {
        use std::os::windows::fs::symlink_file;
        let guard = TempDir::new("cachsym");
        let owner = guard.path().join("owner");
        let cache = owner.join("cache");
        let keep = guard.path().join("keep");
        fs::create_dir_all(&cache).unwrap();
        fs::create_dir_all(&keep).unwrap();
        fs::write(keep.join("target.txt"), b"data").unwrap();
        if symlink_file(keep.join("target.txt"), cache.join("link.txt")).is_err() {
            return; // symlink privilege not available
        }
        fs::write(cache.join("plain.txt"), b"x").unwrap();
        let wipe = clear_cache(&cache, &owner).unwrap();
        assert_eq!(wipe.locked, 0);
        assert_eq!(wipe.removed, 2, "the plain file and the link itself");
        assert!(!cache.join("link.txt").exists());
        assert!(keep.join("target.txt").exists(), "the link target must survive");
    }

    #[cfg(windows)]
    #[test]
    fn cache_wipe_counts_locked_files() {
        use std::os::windows::fs::OpenOptionsExt;
        let guard = TempDir::new("cachelocked");
        let owner = guard.path().join("owner");
        let cache = owner.join("cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("free.txt"), b"x").unwrap();
        fs::write(cache.join("busy.txt"), b"x").unwrap();
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(cache.join("busy.txt"))
            .unwrap();
        let wipe = clear_cache(&cache, &owner).unwrap();
        assert_eq!(wipe.removed, 1);
        assert_eq!(wipe.locked, 1);
        assert!(cache.join("busy.txt").exists());
        drop(handle);
        let _ = fs::remove_file(cache.join("busy.txt"));
    }

    #[test]
    fn never_counted_only_without_a_single_frame() {
        let dir = std::env::temp_dir().join(format!("dora-freecam-presents-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("presents.csv");
        assert!(!never_counted(&dir), "no file says nothing");
        fs::write(&file, "").unwrap();
        assert!(!never_counted(&dir), "the counter never started");
        fs::write(&file, "qpc_ticks,qpc_hz,swap_chain,sync_interval,flags\n").unwrap();
        assert!(never_counted(&dir));
        fs::write(&file, "qpc_ticks,qpc_hz,swap_chain,sync_interval,flags\n1,10,0x1,0,0\n").unwrap();
        assert!(!never_counted(&dir), "it froze later");
        fs::remove_dir_all(&dir).unwrap();
        for text in [vulkan_message("qfv"), NEVER_COUNTED.to_string()] {
            assert!(text.contains("Use the Activity Kit") && !text.contains('\u{2014}'));
        }
    }

    #[test]
    fn exit_codes_have_one_sentence_each() {
        assert!(explain_exit(0).is_none());
        let codes = [1, 2, 3, 4, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20];
        let mut seen: Vec<&str> = Vec::new();
        for code in codes {
            let text = explain_exit(code).unwrap_or_else(|| panic!("no text for exit code {code}"));
            assert!(text.ends_with('.'), "code {code} should be a full sentence");
            assert!(!text.contains('\u{2014}'), "no em dashes in user messages");
            assert!(!seen.contains(&text), "code {code} repeats an earlier text");
            seen.push(text);
        }
        for unknown in [5, 9, 42, 99, -1] {
            assert!(explain_exit(unknown).is_none(), "code {unknown} is not a VIrage code");
        }
    }

    #[test]
    fn progress_line_sequence() {
        let preview = [
            "Track virage-reference: pass 1/6 abismo-key-road",
            "Track virage-reference: pass 2/6 vice-city-downtown-1",
            "Track virage-reference: pass 3/6 atlantic-coast",
            "Track virage-reference: pass 4/6 port-gellhorn-road",
            "Track virage-reference: pass 5/6 jason-house",
            "Track virage-reference: pass 6/6 fast-drive",
        ];
        for line in preview {
            assert!(progress(line).is_none(), "preview line must not be progress: {line}");
        }
        assert!(progress("Run: D:\\runs\\flight1").is_none());
        let sequence = [
            ("Flyover: pass 1/6 setup teleport", 1u32, "Setting up", 0.05),
            ("Flyover: pass 1/6 phase warmup", 1, "Warming up", 0.12),
            ("Flyover: pass 1/6 phase flight", 1, "Flying", 0.25),
            ("Flyover: pass 1/6 checkpoint quarter", 1, "Flying 25%", 0.50),
            ("Flyover: pass 1/6 checkpoint half", 1, "Flying 50%", 0.70),
            ("Flyover: pass 1/6 checkpoint three_quarters", 1, "Flying 75%", 0.88),
            ("Flyover: pass 1/6 finish flyover", 1, "Recorded", 1.0),
            ("Flyover: pass 2/6 setup teleport", 2, "Setting up", 0.05),
            ("Flyover: pass 2/6 phase flight", 2, "Flying", 0.25),
            ("Flyover: pass 6/6 finish flyover", 6, "Recorded", 1.0),
        ];
        for (line, zone, phase, fraction) in sequence {
            let step = progress(line).unwrap();
            assert_eq!(step.zone, zone, "line {line}");
            assert_eq!(step.zones, 6, "line {line}");
            assert_eq!(step.phase, phase, "line {line}");
            // The fraction covers the whole flight, not only the current zone.
            let expected = (f64::from(zone - 1) + fraction) / 6.0;
            assert!((step.fraction - expected).abs() < 1e-9, "line {line}");
        }
        assert!(progress("complete: D:\\runs\\flight1\\run.json").is_none());
        assert!(progress("Flyover: pass x/6 phase flight").is_none());
        assert!(progress("Flyover: pass 1/6 some unknown event").is_none());
        assert!(progress("").is_none());
    }

    fn zone_passes_json() -> Value {
        let names = [
            "abismo-key-road",
            "vice-city-downtown-1",
            "atlantic-coast",
            "port-gellhorn-road",
            "jason-house",
            "fast-drive",
        ];
        let fps = [60.0, 58.0, 55.0, 52.0, 50.0, 61.0];
        Value::Array(
            (0..6)
                .map(|i| {
                    json!({
                        "index": i + 1,
                        "name": names[i],
                        "status": "complete",
                        "summary": {
                            "samples": 100,
                            "fps_mean": fps[i],
                            "frametime_p50_ms": 16.6,
                            "frametime_p95_ms": 19.0,
                            "frametime_p99_ms": 22.0,
                        }
                    })
                })
                .collect(),
        )
    }

    fn complete_run_json() -> Value {
        json!({
            "status": "complete",
            "reason": Value::Null,
            "failure": Value::Null,
            "track": {"name": TRACK, "sha256": REFERENCE_TRACK_SHA256},
            "passes": zone_passes_json(),
            "summary": {
                "samples": 600,
                "fps_mean": 55.5,
                "frametime_p50_ms": 16.6,
                "frametime_p95_ms": 19.5,
                "frametime_p99_ms": 21.5,
                "fps_mean_of_passes": 56.0,
            }
        })
    }

    fn frames_csv_text() -> String {
        fn row(pass: u32, chain: u32, ms: f64) -> String {
            format!("1.00,1000,10000000,{chain},{ms},{pass},flight\n")
        }
        let mut text =
            String::from("elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase\n");
        for _ in 0..100 {
            text.push_str(&row(1, 0, 10.0));
        }
        for _ in 0..40 {
            text.push_str(&row(1, 1, 4.0));
        }
        for _ in 0..100 {
            text.push_str(&row(2, 0, 20.0));
        }
        for pass in 3..=6 {
            for _ in 0..100 {
                text.push_str(&row(pass, 0, 12.0));
            }
        }
        text
    }

    fn write_run(guard: &TempDir, tag: &str, value: &Value) -> PathBuf {
        let dir = guard.path().join(tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("run.json"), serde_json::to_string(value).unwrap()).unwrap();
        dir
    }

    fn read_written(guard: &TempDir, tag: &str, value: &Value) -> Report {
        let dir = write_run(guard, tag, value);
        read_report(&dir).unwrap()
    }

    #[test]
    fn run_complete_with_two_swap_chains() {
        let guard = TempDir::new("runcomplete");
        let dir = guard.path().join("run");
        fs::create_dir_all(&dir).unwrap();
        // the file starts with a UTF-8 BOM on purpose
        fs::write(dir.join("run.json"), format!("\u{feff}{}", complete_run_json())).unwrap();
        fs::write(dir.join("frames.csv"), frames_csv_text()).unwrap();
        let report = read_report(&dir).unwrap();
        assert!(report.complete());
        assert_eq!(report.status, "complete");
        assert_eq!(report.fps, Some(55.5));
        assert_eq!(report.frames, 600);
        assert_eq!(report.p50_ms, Some(16.6));
        assert_eq!(report.p95_ms, Some(19.5));
        assert_eq!(report.p99_ms, Some(21.5));
        assert_eq!(report.track_sha256.as_deref(), Some(REFERENCE_TRACK_SHA256));
        assert_eq!(report.passes.len(), 6);
        assert_eq!(report.passes[0].name, "abismo-key-road");
        assert_eq!(report.passes[0].fps, Some(60.0));
        assert_eq!(report.passes[0].frames, 100);
        // chain 0 has 600 intervals, chain 1 only 40, so only chain 0 counts:
        // its six slowest frames are the six 20 ms ones of pass 2
        assert_eq!(report.low1, Some(50.0));
        assert_eq!(report.passes[0].low1, Some(100.0));
        assert_eq!(report.passes[1].low1, Some(50.0));
        let third = report.passes[2].low1.unwrap();
        assert!((third - 1000.0 / 12.0).abs() < 1e-9);
    }

    #[test]
    fn run_contaminated_shows_numbers() {
        let guard = TempDir::new("runcontam");
        let mut value = complete_run_json();
        value["status"] = json!("contaminated");
        let report = read_written(&guard, "run", &value);
        assert!(!report.complete());
        assert_eq!(report.status, "contaminated");
        assert_eq!(report.fps, Some(55.5), "numbers are still shown");
    }

    #[test]
    fn a_flight_that_ended_after_a_freeze_says_so() {
        let guard = TempDir::new("froze");
        let mut run = complete_run_json();
        run["status"] = json!("failed");
        run["reason"] = json!("Pass 1: phase duration outside the 1 s tolerance");
        run["failure"] = json!({"code": "scenario_mismatch", "pass": 1});
        let dir = write_run(&guard, "flight/warmup/run", &run);
        let frames = |longest: &str| fs::write(dir.join("frames.csv"),
            format!("elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase\n1,1,1,0,15.0,1,flight\n2,2,1,0,{longest},1,flight\n")).unwrap();
        frames("60.0");
        assert_eq!(read_report(&dir).unwrap().reason.as_deref(), Some("Pass 1: phase duration outside the 1 s tolerance"), "another cause");
        frames("5280.8");
        let mut flight = json!({"measured": null, "note": "x", "warmup": {"failure_code": "scenario_mismatch", "passes": []}});
        refresh_flight(&guard.path().join("flight"), &mut flight);
        assert!(flight["warmup"]["reason"].as_str().unwrap().starts_with("The game froze for 5.3 s"), "{flight}");
        assert!(flight["note"].is_null());
    }

    #[test]
    fn a_camera_that_stood_still_is_explained() {
        let guard = TempDir::new("offroute");
        let mut run = complete_run_json();
        run["status"] = json!("failed");
        run["reason"] = json!("The flyover failed: camera_not_on_route");
        run["failure"] = json!({"code": "scenario_error", "event": "flight_position_mismatch", "pass": 6});
        let dir = write_run(&guard, "flight/measured/run", &run);
        assert!(!read_report(&dir).unwrap().explained(), "another scenario error");
        run["failure"]["event"] = json!("camera_not_on_route");
        write_run(&guard, "flight/measured/run", &run);
        let mut flight = json!({"measured": {"failure_code": "scenario_error", "passes": []}, "note": "x"});
        refresh_flight(&guard.path().join("flight"), &mut flight);
        assert_eq!(flight["measured"]["reason"], OFF_ROUTE);
        assert!(flight["note"].is_null());
    }

    fn marked_run(guard: &TempDir, tag: &str, disturbances: Value, load: &[(f64, f64, f64)]) -> Report {
        // One zone of 60 s that VIrage marked; `load` is time, total CPU and Defender's share of it.
        let processors = std::thread::available_parallelism().map_or(1, usize::from) as f64;
        let mut run = complete_run_json();
        run["status"] = json!("contaminated");
        run["build"] = json!({"virage_version": FORK_VERSION});
        run["limits"] = json!({"background_cpu_percent": 25, "background_gpu_engine_percent": 30, "sustained_seconds": 5});
        run["passes"][1]["status"] = json!("contaminated");
        run["passes"][1]["capture_start_qpc_ns"] = json!(0);
        run["passes"][1]["capture_end_qpc_ns"] = json!(60_000_000_000i64);
        run["passes"][1]["disturbances"] = disturbances;
        let dir = write_run(guard, tag, &run);
        let lines: Vec<String> = load.iter().map(|(at, cpu, defender)| json!({"qpc_ns": (at * 1e9) as i64, "overloaded": *cpu > 25.0,
            "background_cpu_percent": cpu, "background_gpu_busiest_engine_percent": 0.0,
            "top_cpu": [{"Name": "MsMpEng", "PercentProcessorTime": defender * processors}]}).to_string()).collect();
        fs::write(dir.join("load.jsonl"), lines.join("\n")).unwrap();
        read_report(&dir).unwrap()
    }

    #[test]
    fn defender_load_follows_the_five_second_rule() {
        let guard = TempDir::new("relaxeddefender");
        let load = |seconds: f64| json!([{"cause": "background_load", "seconds": seconds, "contaminates": true}]);
        // Defender for 6 s, and another program over the limit for 3 s of it.
        let mixed = [(10.0, 5.0, 0.0), (11.5, 40.0, 30.0), (13.0, 60.0, 30.0), (14.5, 60.0, 30.0), (16.0, 40.0, 30.0), (17.5, 5.0, 0.0)];
        let report = marked_run(&guard, "mixed", load(6.0), &mixed);
        // Fail-closed: Defender samples are counted, but never upgrade the verdict.
        assert!(!report.complete(), "{report:?}");
        assert_eq!(report.status, "contaminated");
        assert_eq!(report.defender_samples, 2);
        assert_eq!(report.reason.as_deref(), Some("All zones flew, but not all of them count. Zone 2: other programs loaded the PC for 6.0 s."));
        // The other program alone lasts 6 s.
        let other: Vec<_> = mixed.iter().map(|(at, cpu, defender)| (*at, if *cpu > 25.0 { 60.0 } else { *cpu }, *defender)).collect();
        let report = marked_run(&guard, "other", load(6.0), &other);
        assert_eq!(report.status, "contaminated");
        assert_eq!(report.reason.as_deref(), Some("All zones flew, but not all of them count. Zone 2: other programs loaded the PC for 6.0 s."));
        assert!(report.explained());
    }

    #[test]
    fn a_lost_camera_is_not_forgiven_with_defender() {
        let guard = TempDir::new("relaxedcamera");
        let lost = json!([{"cause": "camera_off_route", "seconds": 157.6, "recovery_attempts": 78, "recovered": false, "contaminates": true},
            {"cause": "background_load", "seconds": 6.0, "contaminates": true}]);
        let report = marked_run(&guard, "run", lost, &[(10.0, 40.0, 30.0), (12.0, 40.0, 30.0), (16.0, 40.0, 30.0)]);
        assert_eq!((report.status.as_str(), report.defender_samples), ("contaminated", 0));
        let reason = report.reason.unwrap();
        assert!(reason.contains("Zone 2: the view stood still for 157.6 s, and 78 tries did not bring it back, other programs"), "{reason}");
    }

    #[test]
    fn a_short_disturbance_is_kept_with_a_complete_zone() {
        let entry = json!({"disturbances": [{"cause": "phase_timing", "seconds": 3.0, "contaminates": false}, {"cause": "frame_gap", "seconds": 3.0, "contaminates": false},
            {"cause": "camera_off_route", "seconds": 1.5, "recovery_attempts": 1, "recovered": true, "contaminates": false}]});
        assert_eq!(disturbance_texts(&entry, false), ["the game froze for 3.0 s", "the view stood still for 1.5 s and came back after 1 try"]);
        assert!(disturbance_texts(&entry, true).is_empty());
        // The slower camera also makes the zone late, which is the same thing.
        let slowed = json!({"disturbances": [{"cause": "camera_slowdown", "seconds": 6.2, "contaminates": true}, {"cause": "phase_timing", "seconds": 5.1, "contaminates": true}]});
        assert_eq!(disturbance_texts(&slowed, true), ["the camera slowed down for the game, which took 6.2 s longer"]);
    }

    #[test]
    fn defender_load_is_counted_but_still_contaminates() {
        let guard = TempDir::new("defender");
        let processors = std::thread::available_parallelism().map_or(1, usize::from) as f64;
        let mut run = complete_run_json();
        run["status"] = json!("contaminated");
        run["limits"] = json!({"background_cpu_percent": 15, "background_gpu_engine_percent": 20});
        for (i, pass) in run["passes"].as_array_mut().unwrap().iter_mut().enumerate() {
            pass["capture_start_qpc_ns"] = json!(i * 100);
            pass["capture_end_qpc_ns"] = json!(i * 100 + 90);
        }
        run["passes"][2]["status"] = json!("contaminated");
        // 27 percent in total, of which one program takes 20
        let sample = |at: u64, name: &str, gpu: u32| json!({"qpc_ns": at, "phase": "capture", "overloaded": true, "background_cpu_percent": 27.0,
            "background_gpu_busiest_engine_percent": gpu, "top_cpu": [{"Name": name, "PercentProcessorTime": 20.0 * processors}]}).to_string();
        let read = |tag: &str, load: &[String]| {
            let dir = write_run(&guard, tag, &run);
            fs::write(dir.join("load.jsonl"), load.join("\n")).unwrap();
            read_report(&dir).unwrap()
        };
        let clean = read("defender", &[sample(210, "MsMpEng", 0), sample(220, "MsMpEng#1", 5), sample(195, "chrome", 0)]);
        // Fail-closed: even Defender-only load leaves the flight contaminated; the samples are only counted.
        assert!(!clean.complete(), "a sample between two zones does not count towards the samples");
        assert_eq!(clean.status, "contaminated");
        assert_eq!(clean.defender_samples, 2);
        assert_eq!(report_json(&clean)["contaminated"], true);
        for (tag, load) in [
            ("other", vec![sample(210, "MsMpEng", 0), sample(220, "chrome", 0)]),
            ("gpu", vec![sample(210, "MsMpEng", 25)]),
            ("unexplained", vec![sample(50, "MsMpEng", 0)]),
        ] {
            let report = read(tag, &load);
            assert_eq!((report.status.as_str(), report.passes[2].status.as_str(), report.defender_samples), ("contaminated", "contaminated", 0), "{tag}");
        }

        // A flight that an older Meridian saved as contaminated stays contaminated, Defender or not.
        let dir = write_run(&guard, "old/measured/run", &run);
        fs::write(dir.join("load.jsonl"), sample(210, "MsMpEng", 0)).unwrap();
        let mut flight = json!({"status": "contaminated", "complete": false, "comparable": false, "reference_track": true, "note": "x",
            "measured": {"status": "contaminated", "passes": [{"status": "contaminated"}]}});
        refresh_flight(&guard.path().join("old"), &mut flight);
        assert_eq!((&flight["complete"], &flight["comparable"], &flight["status"]), (&json!(false), &json!(false), &json!("contaminated")));
        assert_eq!(flight["note"], "x");

        // A substitute value is still not comparable, and still not complete.
        flight["measured"] = json!({"status": "contaminated", "passes": [{"status": "contaminated"}]});
        flight["closest_values"] = json!([{"key": "grass_lod", "want": "0.8", "used": "0.75"}]);
        refresh_flight(&guard.path().join("old"), &mut flight);
        assert_eq!((&flight["complete"], &flight["comparable"]), (&json!(false), &json!(false)));
        assert!(substitute_reason(&flight).unwrap().contains("grass_lod 0.75 instead of 0.8"));
        flight["closest_values"] = json!([]);
        assert!(substitute_reason(&flight).is_none());

        // One that failed in a later zone does not get its earlier contaminated zone back either.
        run["status"] = json!("failed");
        run["passes"][5]["status"] = json!("failed");
        fs::write(dir.join("run.json"), run.to_string()).unwrap();
        let mut flight = json!({"status": "failed", "complete": false, "note": "x", "measured": {"status": "failed", "passes": [
            {"status": "complete"}, {"status": "complete"}, {"status": "contaminated"},
            {"status": "complete"}, {"status": "complete"}, {"status": "failed"}]}});
        refresh_flight(&guard.path().join("old"), &mut flight);
        assert_eq!((&flight["measured"]["passes"][2]["status"], &flight["complete"], &flight["note"]), (&json!("contaminated"), &json!(false), &json!("x")));
    }

    #[test]
    fn a_saved_complete_flight_is_failed_closed_when_run_json_marks_a_zone() {
        let guard = TempDir::new("failclosed");
        let mut run = complete_run_json();
        run["status"] = json!("contaminated");
        run["passes"][1]["status"] = json!("contaminated");
        write_run(&guard, "closed/measured/run", &run);
        // An older Meridian forgave Defender-only load and saved this flight as complete.
        let mut flight = json!({"status": "complete", "complete": true, "comparable": true, "reference_track": true,
            "measured": {"status": "complete", "complete": true, "passes": [
                {"status": "complete"}, {"status": "complete"}, {"status": "complete"},
                {"status": "complete"}, {"status": "complete"}, {"status": "complete"}]}});
        refresh_flight(&guard.path().join("closed"), &mut flight);
        assert_eq!(flight["measured"]["status"], "contaminated");
        assert_eq!(flight["measured"]["complete"], false);
        assert_eq!(flight["measured"]["contaminated"], true);
        assert_eq!(flight["measured"]["passes"][1]["status"], "contaminated");
        assert_eq!(flight["measured"]["zones_complete"], 5);
        assert_eq!((&flight["status"], &flight["complete"], &flight["comparable"]), (&json!("contaminated"), &json!(false), &json!(false)), "{flight}");
    }

    fn failed_run_json(exit_code: Value) -> Value {
        let mut value = complete_run_json();
        value["status"] = json!("failed");
        value["reason"] = json!("the game process ended");
        value["failure"] = json!({
            "code": "game_exited",
            "reason": "the game process ended",
            "pass": 3,
            "game_exit_code": exit_code,
        });
        value["passes"][2]["status"] = json!("failed");
        value["passes"][2]["summary"] = Value::Null;
        value["summary"]["samples"] = json!(200);
        value
    }

    #[test]
    fn run_failed_zone_three() {
        let guard = TempDir::new("runfailed");
        let report = read_written(&guard, "run", &failed_run_json(json!(-1073741819)));
        assert_eq!(report.status, "failed");
        assert_eq!(report.failure_code.as_deref(), Some("game_exited"));
        assert_eq!(report.game_exit_code, Some(-1073741819));
        assert_eq!(report.reason.as_deref(), Some("the game process ended"));
        assert_eq!(report.passes[2].index, 3);
        assert_eq!(report.passes[2].status, "failed");
        assert!(!report.complete());
        // the game exit code may also be written unsigned
        let unsigned = read_written(&guard, "unsigned", &failed_run_json(json!(3221225477u64)));
        assert_eq!(unsigned.game_exit_code, Some(3221225477));
    }

    #[test]
    fn run_without_frames_csv_has_no_lows() {
        let guard = TempDir::new("runnoframes");
        let report = read_written(&guard, "run", &failed_run_json(json!(0)));
        assert_eq!(report.low1, None);
        assert_eq!(report.passes[0].low1, None);
        assert_eq!(report.fps, Some(55.5), "finished passes keep their numbers");
    }

    #[test]
    fn run_reads_alias_fields() {
        let guard = TempDir::new("runalias");
        let mut passes: Vec<Value> = Vec::new();
        for i in 0..6 {
            let mut pass = json!({
                "pass": i + 1,
                "part": format!("zone{i}"),
                "status": "complete",
                "avg_fps": 70.0,
                "summary": {
                    "fps_mean": 60.0,
                    "samples": 100,
                    "median_ms": 16.0,
                    "frametime_p95_ms": 19.0,
                    "frametime_p99_ms": 21.0,
                }
            });
            if i == 0 {
                pass["summary"]["low_1pct_fps"] = json!(48.0);
            }
            passes.push(pass);
        }
        let value = json!({
            "status": "complete",
            "passes": passes,
            "avg_fps": 99.0,
            "total_frames": 600,
            "track": {"sha256": "0000000000000000000000000000000000000000000000000000000000000000"},
        });
        let report = read_written(&guard, "run", &value);
        assert!(report.complete());
        assert_eq!(report.fps, Some(99.0), "run-level alias on the top object");
        assert_eq!(report.frames, 600);
        assert_eq!(report.passes[0].index, 1, "index alias 'pass'");
        assert_eq!(report.passes[0].name, "zone0", "name alias 'part'");
        assert_eq!(report.passes[0].fps, Some(60.0), "summary beats the top-level avg_fps");
        assert_eq!(report.passes[0].p50_ms, Some(16.0), "p50 alias median_ms");
        assert_eq!(report.passes[0].low1, Some(48.0), "low alias in the summary");
        assert_eq!(report.passes[0].frames, 100, "samples alias");
        assert_eq!(report.passes[1].low1, None);
    }

    #[test]
    fn zones_get_their_own_names_also_in_older_flights() {
        let guard = TempDir::new("zonenames");
        let zones = ["abismo-key-road", "vice-city-downtown-1", "atlantic-coast", "port-gellhorn-road", "jason-house", "fast-drive"];
        let passes: Vec<Value> = zones.iter().enumerate()
            .map(|(i, zone)| json!({"index": i + 1, "name": "day-night", "part": zone, "status": "not_run"})).collect();
        let run = json!({"status": "failed", "passes": passes, "failure": {"code": "game_exited", "game_exit_code": 2289696773u32}});
        let flight = guard.path().join("20261222T150127Z-rafx-series-x");
        let report = read_written(&TempDir(flight.join("warmup")), "run", &run);
        let names: Vec<&str> = report.passes.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, zones);

        fs::create_dir_all(flight.join("warmup/run")).unwrap();
        fs::write(flight.join("warmup/run/run.json"), run.to_string()).unwrap();
        let mut saved = report_json(&report);
        for pass in saved["passes"].as_array_mut().unwrap() { pass["name"] = json!("day-night"); }
        fs::write(flight.join("freecam.json"), json!({"warmup": saved, "measured": null,
            "crash": {"code": "gpu_device_hung", "title": "old", "advice": "Remove any GPU overclock."}}).to_string()).unwrap();
        let shown = |entries: Vec<Value>| -> Vec<String> {
            entries[0]["warmup"]["passes"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect()
        };
        let entries = history(guard.path());
        assert_eq!(entries[0]["crash"]["title"], "GPU stopped responding (0x887A0006 / DXGI_ERROR_DEVICE_HUNG)");
        assert!(entries[0]["measured"].is_null());
        assert_eq!(shown(entries), zones);
        fs::remove_file(flight.join("warmup/run/run.json")).unwrap();
        assert_eq!(shown(history(guard.path())), [""; 6], "no false name when run.json is gone");
    }

    #[test]
    fn run_broken_json() {
        let guard = TempDir::new("runbroken");
        let dir = guard.path().join("run");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("run.json"), "{ not json").unwrap();
        assert!(read_report(&dir).is_err());
    }

    #[test]
    fn run_canceled_normalized() {
        let guard = TempDir::new("runcancel");
        let value = json!({"status": "canceled", "passes": [], "summary": {}});
        let report = read_written(&guard, "run", &value);
        assert_eq!(report.status, "cancelled");
        assert!(!report.complete());
    }

    #[test]
    fn find_run_wants_exactly_one() {
        let guard = TempDir::new("findrun");
        let runs = guard.path().join("runs");
        fs::create_dir_all(runs.join("flight-a")).unwrap();
        fs::write(runs.join("flight-a").join("run.json"), "{}").unwrap();
        assert_eq!(find_run(&runs).unwrap(), runs.join("flight-a"));
        fs::create_dir_all(runs.join("no-report")).unwrap();
        assert_eq!(find_run(&runs).unwrap(), runs.join("flight-a"), "folders without run.json are ignored");
        fs::create_dir_all(runs.join("flight-b")).unwrap();
        fs::write(runs.join("flight-b").join("run.json"), "{}").unwrap();
        assert!(find_run(&runs).is_err(), "two run folders is an error");
    }

    #[test]
    fn find_run_without_any_is_error() {
        let guard = TempDir::new("findrunnone");
        assert!(find_run(&guard.path().join("nothing")).is_err());
    }

    fn sample_report(status: &str, sha: Option<&str>, fps: Option<f64>) -> Report {
        let passes: Vec<Pass> = (0..6)
            .map(|i| Pass {
                index: i as u32 + 1,
                name: format!("zone{i}"),
                status: "complete".to_string(),
                fps,
                low1: fps.map(|f| f * 0.8),
                p50_ms: Some(16.0),
                p95_ms: Some(19.0),
                p99_ms: Some(21.0),
                frames: 100,
                disturbances: Vec::new(),
            })
            .collect();
        Report {
            froze: false,
            defender_samples: 0,
            status: status.to_string(),
            reason: None,
            failure_code: None,
            game_exit_code: None,
            virage_version: Some(FORK_VERSION.into()),
            zones: ZONES,
            track_sha256: sha.map(str::to_string),
            passes,
            fps,
            low1: fps.map(|f| f * 0.8),
            p50_ms: Some(16.0),
            p95_ms: Some(19.0),
            p99_ms: Some(21.0),
            frames: 600,
        }
    }

    #[test]
    fn summary_json_fields() {
        let tool = Tool {
            exe: PathBuf::from(r"D:\Game\virage\virage.exe"),
            version: Some("0.7.3".to_string()),
            verified: true,
        };
        let meta = Meta {
            build: "mybuild",
            console: Console::X,
            fps_cap: 0,
            started_utc: "2026-12-22T10:15:30Z",
            tool: &tool,
        };
        let warmup = sample_report("contaminated", Some(REFERENCE_TRACK_SHA256), Some(50.0));
        let measured = sample_report("complete", Some(REFERENCE_TRACK_SHA256), Some(61.0));
        let summary = summary(&meta, Some(&warmup), Some(&measured));
        assert_eq!(summary["kind"], json!("freecam"));
        assert_eq!(summary["build"], json!("mybuild"));
        assert_eq!(summary["console"], json!("series-x"));
        assert_eq!(summary["console_label"], json!("Series X"));
        assert_eq!(summary["fps_cap"], json!(240), "a requested 0 cap means 240");
        assert_eq!(summary["started_utc"], json!("2026-12-22T10:15:30Z"));
        assert_eq!(summary["track"], json!(TRACK));
        assert_eq!(summary["zones"], json!(6));
        assert_eq!(summary["ranked"], json!(false), "results are local only");
        assert_eq!(summary["reference_track"], json!(true));
        assert_eq!(summary["comparable"], json!(true));
        assert_eq!(summary["status"], json!("complete"));
        assert_eq!(summary["tool"]["verified"], json!(true));
        assert_eq!(summary["tool"]["version"], json!("0.7.3"));
        assert_eq!(summary["virage_version"], json!(FORK_VERSION), "from run.json");
        assert_eq!(summary["measured"]["status"], json!("complete"));
        assert_eq!(summary["measured"]["fps"], json!(61.0));
        assert_eq!(summary["measured"]["fps_mean_of_passes"], json!(61.0));
        assert_eq!(summary["measured"]["passes"].as_array().unwrap().len(), 6);
        assert_eq!(summary["warmup"]["contaminated"], json!(true));
        assert_eq!(summary["warmup"]["complete"], json!(false));
    }

    #[test]
    fn summary_without_measured() {
        let tool = Tool { exe: PathBuf::from(r"D:\Game\virage\virage.exe"), version: None, verified: false };
        let meta = Meta {
            build: "mybuild",
            console: Console::S,
            fps_cap: 240,
            started_utc: "2026-12-22T10:15:30Z",
            tool: &tool,
        };
        let summary = summary(&meta, None, None);
        assert!(summary["measured"].is_null());
        assert!(summary["warmup"].is_null());
        assert!(summary["status"].is_null());
        assert_eq!(summary["reference_track"], json!(false));
        assert_eq!(summary["comparable"], json!(false));
        assert_eq!(summary["ranked"], json!(false));
    }

    #[test]
    fn summary_flags_foreign_track() {
        let tool = Tool { exe: PathBuf::from(r"D:\Game\virage\virage.exe"), version: None, verified: false };
        let meta = Meta {
            build: "mybuild",
            console: Console::S,
            fps_cap: 240,
            started_utc: "2026-12-22T10:15:30Z",
            tool: &tool,
        };
        let measured = sample_report(
            "complete",
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            Some(60.0),
        );
        let summary = summary(&meta, None, Some(&measured));
        assert_eq!(summary["reference_track"], json!(false));
        assert_eq!(summary["comparable"], json!(false), "numbers are not comparable without the reference track");
    }

    #[test]
    fn an_older_flight_stopped_by_the_watchdog_is_no_crash() {
        let guard = TempDir::new("guardstop");
        let run = guard.path().join("measured").join("20261222T155246Z-4133c290");
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("run.json"), "{}").unwrap();
        let report = |utc: &str| fs::write(guard.path().join("memguard_oom.json"), json!({"utc": utc, "reason": "softFloorHold", "freeMb": 649,
            "commitLeftMb": 16450, "hardFloorMb": 500, "softFloorMb": 1000, "softHoldMs": 10000, "rootPid": 1,
            "killed": [{"pid": 2, "name": "dagorhir.exe"}]}).to_string()).unwrap();
        let saved = json!({"complete": false, "crash": {"code": "process_exit", "title": "x"}, "measured": {"passes": []}});
        report("2026-12-22T15:59:28Z");
        let mut flight = saved.clone();
        refresh_flight(guard.path(), &mut flight);
        assert!(flight["watchdog"].as_str().unwrap().contains("Free RAM 649 MB"), "{flight}");
        assert!(flight["crash"].is_null());
        report("2026-12-22T15:52:41Z");
        let mut flight = saved.clone();
        refresh_flight(guard.path(), &mut flight);
        assert_eq!(flight["crash"]["code"], "process_exit", "that stop was in the warm-up");
    }

    #[test]
    fn history_newest_first_and_skips_broken() {
        let guard = TempDir::new("history");
        let old = guard.path().join("20261222T101010Z");
        let new = guard.path().join("20261222T111111Z");
        let broken = guard.path().join("20261222T121212Z");
        let array = guard.path().join("20261222T131313Z");
        let empty = guard.path().join("20261222T141414Z");
        for dir in [&old, &new, &broken, &array, &empty] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(old.join("freecam.json"), r#"{"build":"old"}"#).unwrap();
        fs::write(new.join("freecam.json"), r#"{"build":"new"}"#).unwrap();
        fs::write(broken.join("freecam.json"), "not json").unwrap();
        fs::write(array.join("freecam.json"), "[1,2]").unwrap();
        let entries = history(guard.path());
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["build"], json!("new"));
        assert_eq!(entries[0]["dir"], json!(new.display().to_string()));
        assert_eq!(entries[1]["build"], json!("old"));
        assert_eq!(entries[1]["dir"], json!(old.display().to_string()));
        assert!(history(&guard.path().join("missing")).is_empty());
    }
}
