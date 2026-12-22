//! Preflight checks for a benchmark run.
//!
//! `check` verifies the chosen game and build executables and scans the
//! folders a run touches for mod loaders, leftover plug-ins and missing
//! runtime folders. Everything here is strictly read-only: problems are
//! reported as [`Finding`] values, never fixed on disk.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Serialize;

/// Severity of a preflight finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Advisory: the run can start, but this may cause trouble.
    Warn,
    /// Hard stop: the run must not start.
    Block,
}

/// One preflight problem: a severity, a short machine code and a message
/// for the user. Messages name files, never full paths.
#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub level: Level,
    pub code: &'static str,
    pub message: String,
}

/// Everything `check` needs to know about the chosen run.
#[derive(Debug)]
pub struct Input<'a> {
    pub build_exe: &'a Path,
    pub game_exe: &'a Path,
    pub mods_dir: Option<&'a Path>,
    /// Family name such as "vodka", "tequila", "cnf" or "unknown".
    pub family: &'a str,
    /// shader-replace folder the app already found, if any.
    pub shader_replace: Option<&'a Path>,
}

/// Result of the bounded scan of a port executable.
#[derive(Debug, Clone)]
pub struct Probe {
    /// Environment prefixes (with trailing "_") in order of first find.
    pub prefixes: Vec<String>,
    pub needs_d3d12: bool,
    pub needs_sdl3: bool,
    /// Has code that shows frames through Vulkan.
    pub shows_vulkan: bool,
}

impl Probe {
    /// Every DirectX 12 engine names D3D12Core.dll; one that does not and can show frames through
    /// Vulkan is a Vulkan build. An engine with both may use either, so it does not count here.
    pub fn vulkan_only(&self) -> bool { self.shows_vulkan && !self.needs_d3d12 }
}

const MAX_PROBE_BYTES: usize = 128 * 1024 * 1024;
const LOADER_STOCK_MAX: u64 = 64 * 1024;
const LOADER_SCAN_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOKEN_RUN: usize = 20;

const LAUNCHER_EXACT_NAMES: &[&str] = &[
    "gimzzylarp.exe",
    "mandy-launcher.exe",
    "larpneo.exe",
    "revive.exe",
    "shadder.exe",
    "vesperlauncher.exe",
    "tequila-launcher.exe",
    "mothercore-launcher.exe",
    "jaxe-launcher.exe",
    "vodka-launcher.exe",
    "victory-launcher.exe",
];

const VODKA_RUNTIME_FOLDERS: &[(&str, &str)] = &[
    ("shader-replace", "vodka_missing_shader-replace"),
    ("D3D12", "vodka_missing_D3D12"),
    ("fsr", "vodka_missing_fsr"),
];

const KNOWN_PREFIXES: &[&str] = &[
    "SLAKTARNVI_", "FUNK_LARP_", "MOTHERCORE_", "KAIXABANK_", "VIGILANTE_",
    "LONGROAD_", "VICTORYX_", "KELVAROQ_", "DAGORHIR_", "VICTORY_", "TEQUILA_",
    "LEONIDA_", "SIXMOON_", "SHADDER_", "DARNER_", "MINIXS_", "VICTYX_",
    "VESPER_", "CLANCY_", "LEGEND_", "MANDY_", "VIBOX_", "BOGDY_", "VODKA_",
    "ALLAN_", "VIVID_", "LARP_", "JAXE_", "FUNK_", "OREO_", "AURA_", "CNF_",
    "XEL_", "XCL_",
];

const NOISE_TOKENS: &[&str] = &[
    "LOCALAPPDATA", "APPDATA", "USERPROFILE", "PROGRAMFILES", "SYSTEMROOT",
    "WINDOWS", "TEMP", "TMP", "SHADER", "D3D", "D3D12", "DXVK", "VKD3D",
    "NVIDIA", "AMD", "INTEL", "BENCHMARK", "BENCHFLIGHT", "VIRAGE", "RUST",
    "CARGO", "WIN", "TEST", "PER_TEST_TITLES", "XDG", "PELINE", "PIPELINE",
];

// DLLs reported through their own rules, never as generic strays.
const SPECIAL_DLLS: &[&str] = &[
    "vicerpf_mods.dll",
    "or_loader.dll",
    "virage.dll",
    "benchflight.asi",
    "amd_fidelityfx_loader_xbox.dll",
];

/// Runs every preflight check and returns the findings, blocks first, then
/// warnings, in a stable order. Each code appears at most once.
pub fn check(input: &Input) -> Vec<Finding> {
    let mut blocks: Vec<Finding> = Vec::new();
    let mut warns: Vec<Finding> = Vec::new();

    let game_ok = is_regular_file(input.game_exe);
    let build_ok = is_regular_file(input.build_exe);
    let game_dir = folder_of(input.game_exe);
    let exe_dir = folder_of(input.build_exe);
    let build_display = display_name(input.build_exe);
    let build_lower = build_display.to_lowercase();

    if !game_ok {
        blocks.push(block_finding(
            "game_exe_missing",
            format!(
                "Game file {} not found. Choose the GTA VI game executable again.",
                display_name(input.game_exe)
            ),
        ));
    }
    if !build_ok {
        blocks.push(block_finding(
            "build_exe_missing",
            format!("Build file {build_display} not found. Pick the port executable again."),
        ));
    }
    if game_ok && build_ok && same_file(input.game_exe, input.build_exe) {
        blocks.push(block_finding(
            "exes_same",
            "Build and game executable are the same file. Choose two separate files.".to_string(),
        ));
    }

    // Read-only scans of every folder the run touches.
    let game_scan = scan_folder(&game_dir);
    let exe_scan = scan_folder(&exe_dir);
    let mods_scans = mods_root_scans(&game_dir, &exe_dir, input.mods_dir);
    let mut all_scans: Vec<&[Entry]> = Vec::new();
    if let Some(entries) = &game_scan {
        all_scans.push(entries);
    }
    if let Some(entries) = &exe_scan {
        all_scans.push(entries);
    }
    for (_, entries) in &mods_scans {
        all_scans.push(entries);
    }

    // Launcher and xeleration refusal, judged from the file name alone.
    if is_gui_launcher_name(&build_lower) {
        let engine = find_engine_beside(
            exe_scan.as_deref(),
            &build_lower,
            input.game_exe,
            input.family,
        );
        let message = match engine {
            Some(name) => format!(
                "{build_display} is a GUI launcher. Pick {name} in the same folder instead."
            ),
            None => format!(
                "{build_display} is a GUI launcher. Pick the engine executable instead, \
                 for example vodka.exe, tequila.exe, larp.exe or vesper.exe."
            ),
        };
        blocks.push(block_finding("gui_launcher", message));
    } else if stem_of_name(&build_lower) == "xeleration" {
        blocks.push(block_finding(
            "xeleration_exe",
            "xeleration.exe is not a valid engine executable. Choose the port's runtime \
             executable instead."
                .to_string(),
        ));
    }

    // TrueKeys signs live in the game folder.
    if let Some(entries) = &game_scan {
        let mut logs: BTreeMap<String, String> = BTreeMap::new();
        for entry in entries.iter().filter(|e| !e.is_dir) {
            if entry.lower == "truekeys.ini" {
                blocks.push(block_finding(
                    "truekeys_ini",
                    "truekeys.ini found in the game folder. It may load TrueKeys. \
                     Choose a clean game folder. Nothing was changed."
                        .to_string(),
                ));
            }
            if entry.lower == "amd_fidelityfx_loader_xbox.dll" {
                if let Some(issue) = loader_issue(&game_dir.join(&entry.name), entry.size) {
                    let message = match issue {
                        LoaderIssue::Oversize(size) => format!(
                            "amd_fidelityfx_loader_xbox.dll is {size} bytes, above the \
                             stock 64 KiB loader, and may load TrueKeys. Choose a clean \
                             game folder. Nothing was changed."
                        ),
                        LoaderIssue::Marker => "amd_fidelityfx_loader_xbox.dll carries \
                             TrueKeys markers and may load it. Choose a clean game folder. \
                             Nothing was changed."
                            .to_string(),
                    };
                    blocks.push(block_finding("truekeys_loader", message));
                }
            }
            if entry.lower.starts_with("truekeys-run") && entry.lower.ends_with(".log") {
                logs.insert(entry.lower.clone(), entry.name.clone());
            }
        }
        if !logs.is_empty() {
            blocks.push(block_finding(
                "truekeys_log",
                format!(
                    "TrueKeys log files found: {}. Choose a clean game folder. \
                     Nothing was changed.",
                    name_list(&logs)
                ),
            ));
        }
    }

    // ViceRPF loader files anywhere scanned, plus rpf/loose trees in mods roots.
    let mut vicerpf: BTreeMap<String, String> = BTreeMap::new();
    for entries in &all_scans {
        collect_named(&mut vicerpf, entries, &["vicerpf_mods.dll", "vicerpf_mods.log"]);
    }
    for (root_name, entries) in &mods_scans {
        for entry in entries.iter().filter(|e| e.is_dir) {
            if entry.lower == "rpf" || entry.lower == "loose" {
                vicerpf.insert(
                    format!("{}/{}", root_name.to_lowercase(), entry.lower),
                    format!("{}/{}", root_name, entry.name),
                );
            }
        }
    }
    if !vicerpf.is_empty() {
        blocks.push(block_finding(
            "vicerpf",
            format!(
                "ViceRPF mod loader traces found: {}. Remove them for a clean run. \
                 Nothing was changed.",
                name_list(&vicerpf)
            ),
        ));
    }

    // Leftover benchmark plug-ins in the exe dir or mods dirs.
    let mut leftover: BTreeMap<String, String> = BTreeMap::new();
    if let Some(entries) = &exe_scan {
        collect_named(&mut leftover, entries, &["virage.dll", "benchflight.asi"]);
    }
    for (_, entries) in &mods_scans {
        collect_named(&mut leftover, entries, &["virage.dll", "benchflight.asi"]);
    }
    if !leftover.is_empty() {
        blocks.push(block_finding(
            "leftover_virage_dll",
            format!(
                "Leftover benchmark plug-in files found: {}. Remove files left by an \
                 earlier run. Nothing was changed.",
                name_list(&leftover)
            ),
        ));
    }

    // Stray plug-ins: .asi anywhere scanned, .dll only inside mods dirs.
    let mut strays_asi: BTreeMap<String, String> = BTreeMap::new();
    for entries in &all_scans {
        for entry in entries.iter().filter(|e| !e.is_dir) {
            if entry.lower.ends_with(".asi") && entry.lower != "benchflight.asi" {
                strays_asi.insert(entry.lower.clone(), entry.name.clone());
            }
        }
    }
    if !strays_asi.is_empty() {
        blocks.push(block_finding(
            "stray_asi",
            format!(
                "Unexpected .asi files found: {}. Remove them for a clean run. \
                 Nothing was changed.",
                name_list(&strays_asi)
            ),
        ));
    }
    let mut strays_dll: BTreeMap<String, String> = BTreeMap::new();
    for (_, entries) in &mods_scans {
        for entry in entries.iter().filter(|e| !e.is_dir) {
            if entry.lower.ends_with(".dll") && !SPECIAL_DLLS.contains(&entry.lower.as_str()) {
                strays_dll.insert(entry.lower.clone(), entry.name.clone());
            }
        }
    }
    if !strays_dll.is_empty() {
        blocks.push(block_finding(
            "stray_dll",
            format!(
                "Unexpected .dll files in mods folders: {}. Remove them for a clean run. \
                 Nothing was changed.",
                name_list(&strays_dll)
            ),
        ));
    }

    // or_loader.dll is a collision risk, never a block on its own.
    let mut or_hits: BTreeMap<String, String> = BTreeMap::new();
    for entries in &all_scans {
        collect_named(&mut or_hits, entries, &["or_loader.dll"]);
    }
    if !or_hits.is_empty() {
        warns.push(warn_finding(
            "or_loader",
            "or_loader.dll is present. It can collide with the benchmark plug-in, \
             so remove it if launching fails."
                .to_string(),
        ));
    }

    // Per-family runtime folder requirements and probe-based warnings.
    if build_ok {
        let family = input.family.trim().to_lowercase();
        if family == "vodka" {
            for &(folder, code) in VODKA_RUNTIME_FOLDERS {
                if !exe_dir.join(folder).is_dir() {
                    blocks.push(block_finding(
                        code,
                        format!(
                            "Missing the {folder} runtime folder beside {build_display}. \
                             Run scripts/get-runtimes.ps1 first."
                        ),
                    ));
                }
            }
        } else if family == "cnf" {
            let above = exe_dir.parent().map(|p| p.join("shader-replace"));
            let found = input.shader_replace.is_some_and(Path::is_dir)
                || exe_dir.join("shader-replace").is_dir()
                || above.is_some_and(|a| a.is_dir());
            if !found {
                blocks.push(block_finding(
                    "cnf_missing_shader_replace",
                    format!(
                        "No CNF shader-replace folder beside {build_display} or one \
                         folder above. Put one there so CNF can run."
                    ),
                ));
            }
        } else if family == "tequila" {
            match resolve_shader_replace(&exe_dir, input.shader_replace) {
                Some(dir) => {
                    if !has_dxil(&dir) {
                        blocks.push(block_finding(
                            "tequila_missing_dxil",
                            "The shader-replace folder holds no compiled .dxil files. \
                             Put at least one .dxil in it."
                                .to_string(),
                        ));
                    }
                }
                None => blocks.push(block_finding(
                    "tequila_missing_shader_replace",
                    format!(
                        "No shader-replace folder beside {build_display} or up two \
                         folders. Tequila needs one to run."
                    ),
                )),
            }
        }

        if let Ok(probe) = probe_exe(input.build_exe) {
            if probe.needs_d3d12 && !exe_dir.join("D3D12").join("D3D12Core.dll").is_file() {
                warns.push(warn_finding(
                    "missing_d3d12core",
                    format!(
                        "The build links D3D12 but D3D12\\D3D12Core.dll is not beside \
                         {build_display}. Provide the Agility SDK runtime next to the \
                         executable."
                    ),
                ));
            }
            if probe.needs_sdl3 && !exe_dir.join("SDL3.dll").is_file() {
                warns.push(warn_finding(
                    "missing_sdl3",
                    format!(
                        "The build links SDL3 but SDL3.dll is not beside {build_display}. \
                         Place SDL3.dll next to the executable."
                    ),
                ));
            }
        }
    }

    blocks.extend(warns);
    blocks
}

/// Bounded read-only scan of a port executable: env prefixes (exact known
/// list plus a delimited-token pass), mods-dir support markers and D3D12 or
/// SDL3 imports. At most 128 MiB of the file is read.
pub fn probe_exe(path: &Path) -> io::Result<Probe> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    let bytes = read_bounded(path, MAX_PROBE_BYTES)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "could not read the file"))?;
    Ok(scan_binary(&bytes))
}

/// Scores how well an executable stem matches the build identity (site id,
/// build name or repo segment): 100 for an exact match, 60 when it contains
/// the name, 40 for a shared token of 3 or more characters, 0 otherwise.
/// Helper, launcher, installer and tool names score negative and are never
/// the engine.
pub fn engine_exe_score(stem: &str, names: &[&str]) -> i32 {
    let stem_lower = stem.trim().to_lowercase();
    if excluded_stem(&stem_lower) {
        return -100;
    }
    let stem_tokens = split_tokens(&stem_lower);
    let mut best = 0;
    for name in names {
        let name_lower = name.trim().to_lowercase();
        if name_lower.is_empty() {
            continue;
        }
        if stem_lower == name_lower {
            best = best.max(100);
        } else if stem_lower.contains(&name_lower) {
            best = best.max(60);
        } else {
            let name_tokens = split_tokens(&name_lower);
            let shares = stem_tokens
                .iter()
                .any(|t| t.len() >= 3 && name_tokens.iter().any(|n| n == t));
            if shares {
                best = best.max(40);
            }
        }
    }
    best
}

fn scan_binary(buf: &[u8]) -> Probe {
    let mut hits: Vec<(usize, String)> = Vec::new();
    let mut needs_d3d12 = false;
    let mut needs_sdl3 = false;
    let mut shows_vulkan = false;

    for (i, &byte) in buf.iter().enumerate() {
        match byte {
            b'D' => {
                if eq_at(buf, i, b"DATA_DIR") {
                    record_suffix_hit(buf, i, "DATA_DIR", &mut hits);
                }
                if eq_at(buf, i, b"DATA_ROOT") {
                    record_suffix_hit(buf, i, "DATA_ROOT", &mut hits);
                }
                if eq_at(buf, i, b"D3D12SDKVersion") {
                    needs_d3d12 = true;
                }
                if eq_at_ci(buf, i, b"d3d12core.dll") {
                    needs_d3d12 = true;
                }
            }
            b'd' => {
                if eq_at_ci(buf, i, b"d3d12core.dll") {
                    needs_d3d12 = true;
                }
            }
            b'C' => {
                if eq_at(buf, i, b"CACHE_DIR") {
                    record_suffix_hit(buf, i, "CACHE_DIR", &mut hits);
                }
            }
            b'L' => {
                if eq_at(buf, i, b"LOAD_DLLS") {
                    record_suffix_hit(buf, i, "LOAD_DLLS", &mut hits);
                }
            }
            b'M' => {
                if eq_at(buf, i, b"MODS_DIR") {
                    record_suffix_hit(buf, i, "MODS_DIR", &mut hits);
                }
            }
            b'S' | b's' => {
                if eq_at_ci(buf, i, b"sdl3.dll") {
                    needs_sdl3 = true;
                }
            }
            b'v' => {
                if eq_at(buf, i, b"vkQueuePresentKHR") {
                    shows_vulkan = true;
                }
            }
            _ => {}
        }
    }

    hits.sort_by_key(|(offset, _)| *offset);
    let mut prefixes: Vec<String> = Vec::new();
    for (_, prefix) in hits {
        if !prefixes.contains(&prefix) {
            prefixes.push(prefix);
        }
    }
    Probe {
        prefixes,
        needs_d3d12,
        needs_sdl3,
        shows_vulkan,
    }
}

/// Records prefix hits for one `DATA_DIR`-style token found at `suffix_at`:
/// pass 1 matches known prefixes glued right in front, pass 2 walks back over
/// a bounded uppercase run to catch unknown delimited prefixes.
fn record_suffix_hit(buf: &[u8], suffix_at: usize, suffix: &str, hits: &mut Vec<(usize, String)>) {
    for &prefix in KNOWN_PREFIXES {
        let len = prefix.len();
        if suffix_at >= len && &buf[suffix_at - len..suffix_at] == prefix.as_bytes() {
            hits.push((suffix_at - len, prefix.to_string()));
        }
    }

    if suffix == "DATA_ROOT" || suffix_at == 0 || buf[suffix_at - 1] != b'_' {
        return;
    }
    let min_start = suffix_at.saturating_sub(MAX_TOKEN_RUN);
    let mut start = suffix_at - 1;
    while start > min_start && start > 0 && is_token_byte(buf[start - 1]) {
        start -= 1;
    }
    if start > 0 && is_token_byte(buf[start - 1]) {
        return; // the run continues past the 20-byte cap
    }
    let run = &buf[start..suffix_at];
    if run.len() < 3 {
        return;
    }
    let token = &run[..run.len() - 1];
    if token.len() > 18 || !token[0].is_ascii_uppercase() {
        return;
    }
    let text = match std::str::from_utf8(token) {
        Ok(t) => t,
        Err(_) => return,
    };
    let compound_ok = !text.contains('_') || text.ends_with("_LARP");
    if compound_ok && !NOISE_TOKENS.contains(&text) {
        hits.push((start, format!("{}_", text)));
    }
}

struct Entry {
    name: String,
    lower: String,
    is_dir: bool,
    size: u64,
}

/// One-level listing of a folder, sorted by name. Unreadable folders and
/// unreadable entries are skipped.
fn scan_folder(dir: &Path) -> Option<Vec<Entry>> {
    let reader = fs::read_dir(dir).ok()?;
    let mut entries = Vec::new();
    for item in reader {
        let item = match item {
            Ok(i) => i,
            Err(_) => continue,
        };
        let name = item.file_name().to_string_lossy().into_owned();
        let file_type = match item.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        let size = if file_type.is_dir() {
            0
        } else {
            item.metadata().map_or(0, |m| m.len())
        };
        entries.push(Entry {
            lower: name.to_lowercase(),
            name,
            is_dir: file_type.is_dir(),
            size,
        });
    }
    entries.sort_by(|a, b| a.lower.cmp(&b.lower));
    Some(entries)
}

/// Candidate mods roots that exist: `<game|exe dir>\mods`, the mods dir
/// itself and `<mods dir>\mods`, plus a game or exe dir that is itself named
/// "mods". Deduplicated by canonical path.
fn mods_root_scans(
    game_dir: &Path,
    exe_dir: &Path,
    mods_dir: Option<&Path>,
) -> Vec<(String, Vec<Entry>)> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for base in [game_dir, exe_dir] {
        if is_mods_folder(base) {
            roots.push(base.to_path_buf());
        }
        roots.push(base.join("mods"));
    }
    if let Some(dir) = mods_dir {
        roots.push(dir.to_path_buf());
        roots.push(dir.join("mods"));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let key = path_key(&root);
        if seen.contains(&key) {
            continue;
        }
        if let Some(entries) = scan_folder(&root) {
            seen.push(key);
            out.push((display_name(&root), entries));
        }
    }
    out
}

fn collect_named(out: &mut BTreeMap<String, String>, entries: &[Entry], names: &[&str]) {
    for entry in entries.iter().filter(|e| !e.is_dir) {
        if names.contains(&entry.lower.as_str()) {
            out.insert(entry.lower.clone(), entry.name.clone());
        }
    }
}

/// Renders a sorted, deduplicated name list capped at three entries.
fn name_list(names: &BTreeMap<String, String>) -> String {
    let shown: Vec<&str> = names.values().map(String::as_str).collect();
    if shown.len() > 3 {
        format!("{}, and {} more", shown[..3].join(", "), shown.len() - 3)
    } else {
        shown.join(", ")
    }
}

enum LoaderIssue {
    Oversize(u64),
    Marker,
}

/// TrueKeys suspicion for the game's loader DLL: over 64 KiB by size, or
/// carrying the runtime markers in its first 4 MiB.
fn loader_issue(path: &Path, size: u64) -> Option<LoaderIssue> {
    if size > LOADER_STOCK_MAX {
        return Some(LoaderIssue::Oversize(size));
    }
    let bytes = read_bounded(path, LOADER_SCAN_BYTES)?;
    if contains_bytes(&bytes, b"truekeys-runtime") || contains_bytes(&bytes, b"truekeys_dll_main") {
        return Some(LoaderIssue::Marker);
    }
    None
}

/// Looks for an engine executable beside a rejected launcher: an .exe that
/// is not itself a launcher and scores positively against the family name or
/// the launcher's own base name.
fn find_engine_beside(
    exe_scan: Option<&[Entry]>,
    launcher_lower: &str,
    game_exe: &Path,
    family: &str,
) -> Option<String> {
    let entries = exe_scan?;
    let game_lower = display_name(game_exe).to_lowercase();
    let mut names: Vec<String> = Vec::new();
    let family_lower = family.trim().to_lowercase();
    if !family_lower.is_empty() && family_lower != "unknown" {
        names.push(family_lower);
    }
    let stem = stem_of_name(launcher_lower);
    let base = stem
        .strip_suffix("-launcher")
        .or_else(|| stem.strip_suffix("_launcher"))
        .or_else(|| stem.strip_suffix("launcher"))
        .unwrap_or("");
    if !base.is_empty() {
        names.push(base.to_string());
    }
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();

    let mut best: Option<(i32, String)> = None;
    for entry in entries.iter().filter(|e| !e.is_dir) {
        if !entry.lower.ends_with(".exe") || entry.lower == launcher_lower {
            continue;
        }
        if entry.lower == game_lower || is_gui_launcher_name(&entry.lower) {
            continue;
        }
        let score = engine_exe_score(&stem_of_name(&entry.lower), &refs);
        if score <= 0 {
            continue;
        }
        let better = match &best {
            Some((top, _)) => score > *top,
            None => true,
        };
        if better {
            best = Some((score, entry.name.clone()));
        }
    }
    best.map(|(_, name)| name)
}

/// shader-replace lookup for tequila: the folder the app found, else beside
/// the exe, one up or two up.
pub fn resolve_shader_replace(exe_dir: &Path, provided: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = provided {
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
    }
    let mut dir = exe_dir.to_path_buf();
    for _ in 0..3 {
        let candidate = dir.join("shader-replace");
        if candidate.is_dir() {
            return Some(candidate);
        }
        if !dir.pop() {
            break;
        }
    }
    None
}

fn has_dxil(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(reader) => reader.filter_map(|i| i.ok()).any(|item| {
            let name = item.file_name().to_string_lossy().to_lowercase();
            name.ends_with(".dxil") && item.file_type().is_ok_and(|t| t.is_file())
        }),
        Err(_) => false,
    }
}

fn is_gui_launcher_name(lower_file_name: &str) -> bool {
    if LAUNCHER_EXACT_NAMES.contains(&lower_file_name) {
        return true;
    }
    let stem = stem_of_name(lower_file_name);
    stem == "launcher"
        || stem.ends_with("-launcher")
        || stem.ends_with("_launcher")
        || stem.ends_with("launcher")
}

/// Lowercase stem of a file name, ignoring any directory part.
fn stem_of_name(name: &str) -> String {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    match base.rfind('.') {
        Some(dot) if dot > 0 => base[..dot].to_string(),
        _ => base.to_string(),
    }
}

fn excluded_stem(stem_lower: &str) -> bool {
    const EXACT: &[&str] = &[
        "xeleration", "gimzzylarp", "vesperlauncher", "larpneo", "shadder", "revive",
    ];
    const SUBSTRINGS: &[&str] = &[
        "launcher", "setup", "updater", "crash", "helper", "build-script", "build_script",
        "uninstall", "installer", "modman", "mod-manager", "mod_manager",
    ];
    const TOKENS: &[&str] = &[
        "cli", "tool", "tools", "test", "tests", "example", "examples", "dep", "deps", "mods",
        "gui", "overlay", "bench", "benchmark",
    ];
    if EXACT.contains(&stem_lower) {
        return true;
    }
    if SUBSTRINGS.iter().any(|s| stem_lower.contains(s)) {
        return true;
    }
    split_tokens(stem_lower)
        .iter()
        .any(|t| TOKENS.contains(&t.as_str()))
}

fn split_tokens(text: &str) -> Vec<String> {
    text.split(['-', '_', '.', ' '])
        .filter(|part| !part.is_empty())
        .map(|part| part.to_string())
        .collect()
}

fn block_finding(code: &'static str, message: String) -> Finding {
    Finding {
        level: Level::Block,
        code,
        message,
    }
}

fn warn_finding(code: &'static str, message: String) -> Finding {
    Finding {
        level: Level::Warn,
        code,
        message,
    }
}

fn is_regular_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

fn folder_of(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn same_file(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// Canonical, lowercased path used for case-insensitive comparison.
fn path_key(path: &Path) -> String {
    fs::canonicalize(path)
        .map(|c| c.to_string_lossy().to_lowercase())
        .unwrap_or_else(|_| path.to_string_lossy().to_lowercase())
}

fn is_mods_folder(path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("mods"))
        .unwrap_or(false)
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'
}

fn eq_at(buf: &[u8], i: usize, needle: &[u8]) -> bool {
    i + needle.len() <= buf.len() && &buf[i..i + needle.len()] == needle
}

fn eq_at_ci(buf: &[u8], i: usize, needle: &[u8]) -> bool {
    i + needle.len() <= buf.len() && buf[i..i + needle.len()].eq_ignore_ascii_case(needle)
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// Reads at most `cap` bytes; a read error keeps whatever was read.
fn read_bounded(path: &Path, cap: usize) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    let mut out = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    while out.len() < cap {
        let read = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let room = cap - out.len();
        out.extend_from_slice(&chunk[..read.min(room)]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_only_needs_vulkan_and_no_directx_12() {
        assert!(scan_binary(b"MZ\0vulkan-1.dll\0vkQueuePresentKHR\0dxgi.dll").vulkan_only());
        assert!(!scan_binary(b"MZ\0vkQueuePresentKHR\0D3D12Core.dll").vulkan_only(), "it may use either");
        assert!(!scan_binary(b"MZ\0vulkan-1.dll\0D3D12Core.dll").vulkan_only());
        assert!(!scan_binary(b"MZ").vulkan_only());
    }
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::SystemTime;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempTree(PathBuf);

    impl TempTree {
        fn new() -> TempTree {
            let seq = SEQ.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir()
                .join(format!("dora-preflight-{}-{}", std::process::id(), seq));
            fs::create_dir_all(&dir).unwrap();
            TempTree(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn make_dirs(dir: &Path, names: &[&str]) {
        for name in names {
            fs::create_dir_all(dir.join(name)).unwrap();
        }
    }

    struct Fixture {
        tree: TempTree,
        game_dir: PathBuf,
        build_dir: PathBuf,
        game_exe: PathBuf,
        build_exe: PathBuf,
    }

    fn clean_fixture() -> Fixture {
        let tree = TempTree::new();
        let game_dir = tree.path().join("game");
        let build_dir = tree.path().join("build");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&build_dir).unwrap();
        let game_exe = write_file(&game_dir, "game_scarlett_master.exe", b"MZ\x90\x00game");
        write_file(&game_dir, "amd_fidelityfx_loader_xbox.dll", &[0u8; 2048]);
        let build_exe = write_file(&build_dir, "port.exe", b"MZ\x90\x00port");
        Fixture {
            tree,
            game_dir,
            build_dir,
            game_exe,
            build_exe,
        }
    }

    fn run(
        build: &Path,
        game: &Path,
        mods: Option<&Path>,
        family: &str,
        shader_replace: Option<&Path>,
    ) -> Vec<Finding> {
        check(&Input {
            build_exe: build,
            game_exe: game,
            mods_dir: mods,
            family,
            shader_replace,
        })
    }

    fn codes(findings: &[Finding]) -> Vec<&'static str> {
        findings.iter().map(|f| f.code).collect()
    }

    #[test]
    fn clean_folders_give_no_findings() {
        let fx = clean_fixture();
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert!(findings.is_empty());
    }

    #[test]
    fn missing_game_exe_blocks() {
        let fx = clean_fixture();
        let missing = fx.game_dir.join("absent.exe");
        let findings = run(&fx.build_exe, &missing, None, "larp", None);
        assert_eq!(codes(&findings), vec!["game_exe_missing"]);
        assert!(findings[0].message.contains("absent.exe"));
        assert_eq!(findings[0].level, Level::Block);
    }

    #[test]
    fn missing_build_exe_blocks() {
        let fx = clean_fixture();
        let missing = fx.build_dir.join("absent.exe");
        let findings = run(&missing, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["build_exe_missing"]);
    }

    #[test]
    fn same_file_blocks_even_with_different_case() {
        let fx = clean_fixture();
        let upper = fx.game_dir.join("GAME_SCARLETT_MASTER.EXE");
        let findings = run(&upper, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["exes_same"]);
        let findings = run(&fx.game_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["exes_same"]);
    }

    #[test]
    fn known_gui_launcher_names_block() {
        for name in [
            "gimzzylarp.exe", "mandy-launcher.exe", "larpneo.exe", "revive.exe", "shadder.exe",
            "vesperlauncher.exe", "tequila-launcher.exe", "mothercore-launcher.exe",
            "jaxe-launcher.exe", "vodka-launcher.exe", "victory-launcher.exe",
        ] {
            let fx = clean_fixture();
            let launcher = write_file(&fx.build_dir, name, b"MZ\x90\x00x");
            let findings = run(&launcher, &fx.game_exe, None, "larp", None);
            assert_eq!(codes(&findings), vec!["gui_launcher"], "case {name}");
            assert!(findings[0].message.contains("GUI launcher"), "case {name}");
        }
    }

    #[test]
    fn launcher_stem_rules_block() {
        for name in [
            "launcher.exe", "anythinglauncher.exe", "some-launcher.exe", "weird_launcher.exe",
        ] {
            let fx = clean_fixture();
            let launcher = write_file(&fx.build_dir, name, b"MZ\x90\x00x");
            let findings = run(&launcher, &fx.game_exe, None, "larp", None);
            assert_eq!(codes(&findings), vec!["gui_launcher"], "case {name}");
        }
    }

    #[test]
    fn launcher_message_names_engine_beside_it() {
        let fx = clean_fixture();
        let launcher = write_file(&fx.build_dir, "vodka-launcher.exe", b"MZ\x90\x00x");
        write_file(&fx.build_dir, "vodka.exe", b"MZ\x90\x00engine");
        make_dirs(&fx.build_dir, &["shader-replace", "D3D12", "fsr"]);
        let findings = run(&launcher, &fx.game_exe, None, "vodka", None);
        assert_eq!(codes(&findings), vec!["gui_launcher"]);
        assert!(findings[0].message.contains("vodka.exe"));
    }

    #[test]
    fn xeleration_is_rejected() {
        let fx = clean_fixture();
        let exe = write_file(&fx.build_dir, "xeleration.exe", b"MZ\x90\x00x");
        let findings = run(&exe, &fx.game_exe, None, "xel", None);
        assert_eq!(codes(&findings), vec!["xeleration_exe"]);
    }

    #[test]
    fn truekeys_ini_and_logs_block() {
        let fx = clean_fixture();
        write_file(&fx.game_dir, "truekeys.ini", b"[truekeys]\n");
        write_file(&fx.game_dir, "truekeys-run2.log", b"log");
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["truekeys_ini", "truekeys_log"]);
    }

    #[test]
    fn stock_loader_at_64_kib_is_clean() {
        let fx = clean_fixture();
        let loader = fx.game_dir.join("amd_fidelityfx_loader_xbox.dll");
        fs::write(&loader, vec![0u8; 64 * 1024]).unwrap();
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert!(findings.is_empty());
    }

    #[test]
    fn loader_just_above_64_kib_blocks() {
        let fx = clean_fixture();
        let loader = fx.game_dir.join("amd_fidelityfx_loader_xbox.dll");
        fs::write(&loader, vec![0u8; 64 * 1024 + 1]).unwrap();
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["truekeys_loader"]);
        assert!(findings[0].message.contains("65537"));
    }

    #[test]
    fn small_loader_with_truekeys_markers_blocks() {
        for marker in [b"truekeys-runtime".as_slice(), b"truekeys_dll_main".as_slice()] {
            let fx = clean_fixture();
            let loader = fx.game_dir.join("amd_fidelityfx_loader_xbox.dll");
            let mut bytes = vec![0u8; 1024];
            bytes.extend_from_slice(marker);
            fs::write(&loader, &bytes).unwrap();
            let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
            assert_eq!(codes(&findings), vec!["truekeys_loader"], "marker {marker:?}");
        }
    }

    #[test]
    fn vicerpf_files_block() {
        let fx = clean_fixture();
        write_file(&fx.game_dir, "vicerpf_mods.dll", b"dll");
        write_file(&fx.build_dir, "vicerpf_mods.log", b"log");
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["vicerpf"]);
        assert!(findings[0].message.contains("vicerpf_mods.dll"));
        assert!(findings[0].message.contains("vicerpf_mods.log"));
    }

    #[test]
    fn vicerpf_mods_subtrees_block() {
        let fx = clean_fixture();
        make_dirs(&fx.game_dir, &["mods/rpf", "mods/loose"]);
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["vicerpf"]);
        assert!(findings[0].message.contains("mods/rpf"));
        assert!(findings[0].message.contains("mods/loose"));
    }

    #[test]
    fn leftover_runner_files_block() {
        let fx = clean_fixture();
        write_file(&fx.build_dir, "virage.dll", b"dll");
        let mods = fx.build_dir.join("mods");
        fs::create_dir_all(&mods).unwrap();
        write_file(&mods, "BenchFlight.asi", b"asi");
        let findings = run(&fx.build_exe, &fx.game_exe, Some(&mods), "larp", None);
        assert_eq!(codes(&findings), vec!["leftover_virage_dll"]);
        assert!(findings[0].message.contains("virage.dll"));
        assert!(findings[0].message.contains("BenchFlight.asi"));
    }

    #[test]
    fn many_stray_asi_files_give_one_finding_naming_three() {
        let fx = clean_fixture();
        for name in ["a1.asi", "b2.asi", "c3.asi", "d4.asi"] {
            write_file(&fx.game_dir, name, b"asi");
        }
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["stray_asi"]);
        for name in ["a1.asi", "b2.asi", "c3.asi"] {
            assert!(findings[0].message.contains(name));
        }
        assert!(findings[0].message.contains("and 1 more"));
        assert!(!findings[0].message.contains("d4.asi"));
    }

    #[test]
    fn stray_dlls_flag_only_in_mods_folders() {
        let fx = clean_fixture();
        write_file(&fx.game_dir, "plain.dll", b"dll"); // game dir is not a mods folder
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert!(findings.is_empty());

        let mods = fx.build_dir.join("mods");
        fs::create_dir_all(&mods).unwrap();
        write_file(&mods, "mymod.dll", b"dll");
        let findings = run(&fx.build_exe, &fx.game_exe, Some(&mods), "larp", None);
        assert_eq!(codes(&findings), vec!["stray_dll"]);
        assert!(findings[0].message.contains("mymod.dll"));
    }

    #[test]
    fn game_folder_named_mods_counts_as_a_mods_root() {
        let tree = TempTree::new();
        let game_dir = tree.path().join("mods");
        let build_dir = tree.path().join("build");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&build_dir).unwrap();
        let game_exe = write_file(&game_dir, "game_scarlett_master.exe", b"MZ game");
        write_file(&game_dir, "helper.dll", b"dll"); // stray only because the folder is a mods root
        let build_exe = write_file(&build_dir, "port.exe", b"MZ port");
        let findings = run(&build_exe, &game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["stray_dll"]);
    }

    #[test]
    fn lone_or_loader_only_warns() {
        let fx = clean_fixture();
        write_file(&fx.build_dir, "or_loader.dll", b"dll");
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["or_loader"]);
        assert_eq!(findings[0].level, Level::Warn);
    }

    #[test]
    fn blocks_come_before_warnings() {
        let fx = clean_fixture();
        write_file(&fx.game_dir, "truekeys.ini", b"ini");
        write_file(&fx.build_dir, "or_loader.dll", b"dll");
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["truekeys_ini", "or_loader"]);
        assert_eq!(findings[0].level, Level::Block);
        assert_eq!(findings[1].level, Level::Warn);
    }

    #[test]
    fn vodka_requires_its_runtime_folders() {
        let fx = clean_fixture();
        let findings = run(&fx.build_exe, &fx.game_exe, None, "vodka", None);
        assert_eq!(
            codes(&findings),
            vec![
                "vodka_missing_shader-replace",
                "vodka_missing_D3D12",
                "vodka_missing_fsr",
            ]
        );
        assert!(findings[0].message.contains("scripts/get-runtimes.ps1"));

        make_dirs(&fx.build_dir, &["shader-replace", "D3D12", "fsr"]);
        let findings = run(&fx.build_exe, &fx.game_exe, None, "vodka", None);
        assert!(findings.is_empty());
    }

    #[test]
    fn cnf_needs_shader_replace_beside_exe() {
        let fx = clean_fixture();
        let findings = run(&fx.build_exe, &fx.game_exe, None, "cnf", None);
        assert_eq!(codes(&findings), vec!["cnf_missing_shader_replace"]);

        make_dirs(&fx.build_dir, &["shader-replace"]);
        let findings = run(&fx.build_exe, &fx.game_exe, None, "cnf", None);
        assert!(findings.is_empty());
    }

    #[test]
    fn cnf_accepts_shader_replace_one_level_up() {
        let fx = clean_fixture();
        make_dirs(fx.tree.path(), &["shader-replace"]);
        let findings = run(&fx.build_exe, &fx.game_exe, None, "cnf", None);
        assert!(findings.is_empty());
    }

    #[test]
    fn tequila_needs_shader_replace_with_a_dxil() {
        let fx = clean_fixture();
        let findings = run(&fx.build_exe, &fx.game_exe, None, "tequila", None);
        assert_eq!(codes(&findings), vec!["tequila_missing_shader_replace"]);

        let sr = fx.build_dir.join("shader-replace");
        fs::create_dir_all(&sr).unwrap();
        write_file(&sr, "notes.txt", b"no shaders here");
        let findings = run(&fx.build_exe, &fx.game_exe, None, "tequila", None);
        assert_eq!(codes(&findings), vec!["tequila_missing_dxil"]);

        write_file(&sr, "zone1.dxil", b"shader");
        let findings = run(&fx.build_exe, &fx.game_exe, None, "tequila", None);
        assert!(findings.is_empty());
    }

    #[test]
    fn tequila_accepts_the_folder_the_app_found() {
        let fx = clean_fixture();
        let sr = fx.tree.path().join("shaders");
        fs::create_dir_all(&sr).unwrap();
        write_file(&sr, "zone.dxil", b"shader");
        let findings = run(&fx.build_exe, &fx.game_exe, None, "tequila", Some(&sr));
        assert!(findings.is_empty());
    }

    #[test]
    fn missing_d3d12_and_sdl3_runtimes_warn() {
        let fx = clean_fixture();
        let build = write_file(
            &fx.build_dir,
            "d3dport.exe",
            b"MZ\x00 d3d12core.dll and SDL3.dll imports",
        );
        let findings = run(&build, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["missing_d3d12core", "missing_sdl3"]);
        assert!(findings.iter().all(|f| f.level == Level::Warn));

        make_dirs(&fx.build_dir, &["D3D12"]);
        write_file(&fx.build_dir.join("D3D12"), "D3D12Core.dll", b"dll");
        write_file(&fx.build_dir, "SDL3.dll", b"dll");
        let findings = run(&build, &fx.game_exe, None, "larp", None);
        assert!(findings.is_empty());
    }

    #[test]
    fn d3d12_sdk_version_import_also_warns() {
        let fx = clean_fixture();
        let build = write_file(&fx.build_dir, "sdkport.exe", b"MZ\x00 import D3D12SDKVersion");
        let findings = run(&build, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["missing_d3d12core"]);
    }

    #[test]
    fn probe_finds_glued_string_table_prefixes_in_order() {
        let fx = clean_fixture();
        let exe = write_file(
            &fx.build_dir,
            "probe.exe",
            b"MZ\x90\x00MOTHERCORE_DATA_DIRLARP_CACHE_DIRVODKA_MODS_DIR",
        );
        let probe = probe_exe(&exe).unwrap();
        assert_eq!(probe.prefixes, vec!["MOTHERCORE_", "LARP_", "VODKA_"]);
        assert!(!probe.needs_d3d12);
        assert!(!probe.needs_sdl3);
    }

    #[test]
    fn probe_rejects_noise_prefixes() {
        let fx = clean_fixture();
        let exe = write_file(
            &fx.build_dir,
            "noisy.exe",
            b"\x00LOCALAPPDATA_DATA_DIR\x00WINDOWS_MODS_DIR\x00TEMP_CACHE_DIR\x00PIPELINE_LOAD_DLLS",
        );
        let probe = probe_exe(&exe).unwrap();
        assert!(probe.prefixes.is_empty());
    }

    #[test]
    fn probe_discovers_unknown_prefixes_with_rules() {
        let fx = clean_fixture();
        let exe = write_file(
            &fx.build_dir,
            "scan.exe",
            b"\x00SOMEPORT_LOAD_DLLS\x00FOO_LARP_DATA_DIR\x00X_CACHE_DIR\x00FOO_BAR_DATA_DIR\x00ABCDEFGHIJKLMNOPQRS_DATA_DIR",
        );
        let probe = probe_exe(&exe).unwrap();
        // SOMEPORT_ is discovered by the delimited-token pass, FOO_LARP_ is a
        // compound token ending in _LARP (and exposes LARP_ too), X_ is too
        // short, FOO_BAR_ is a rejected compound and the 19-char token is too
        // long.
        assert_eq!(probe.prefixes, vec!["SOMEPORT_", "FOO_LARP_", "LARP_"]);
    }

    #[test]
    fn probe_detects_mods_support_and_imports() {
        let fx = clean_fixture();
        let exe = write_file(
            &fx.build_dir,
            "marks.exe",
            b"MZ\x00src/apps\\larp\\src\\mods.rs and apps/larp/src/mods.rs; d3d12core.dll; sdl3.dll",
        );
        let probe = probe_exe(&exe).unwrap();
        assert!(probe.needs_d3d12);
        assert!(probe.needs_sdl3);
        assert!(probe.prefixes.is_empty());
    }

    #[test]
    fn probe_errors_on_missing_or_non_file() {
        let fx = clean_fixture();
        assert!(probe_exe(&fx.build_dir.join("nope.exe")).is_err());
        assert!(probe_exe(&fx.build_dir).is_err());
    }

    #[test]
    fn engine_exe_score_follows_spec_order() {
        assert_eq!(engine_exe_score("vodka", &["vodka"]), 100);
        assert_eq!(engine_exe_score("Vodka-0242fc", &["vodka"]), 60);
        assert_eq!(engine_exe_score("port-v2", &["vodka port"]), 40);
        assert_eq!(engine_exe_score("unrelated", &["vodka"]), 0);
        assert_eq!(engine_exe_score("unrelated", &[]), 0);
    }

    #[test]
    fn engine_exe_score_is_negative_for_helpers() {
        assert!(engine_exe_score("vodka-launcher", &["vodka"]) < 0);
        assert!(engine_exe_score("xeleration", &["xeleration"]) < 0);
        assert!(engine_exe_score("gimzzylarp", &["gimzzylarp"]) < 0);
        assert!(engine_exe_score("crash-handler", &["vodka"]) < 0);
        assert!(engine_exe_score("vodka-cli", &["vodka"]) < 0);
        assert!(engine_exe_score("build_script-build", &["build"]) < 0);
        assert!(engine_exe_score("uninstall004", &[]) < 0);
    }

    #[test]
    fn findings_serialize_levels_as_plain_words() {
        let warn = Finding {
            level: Level::Warn,
            code: "c",
            message: "m".to_string(),
        };
        let block = Finding {
            level: Level::Block,
            code: "c",
            message: "m".to_string(),
        };
        assert_eq!(serde_json::to_value(&warn).unwrap()["level"], "warn");
        assert_eq!(serde_json::to_value(&block).unwrap()["level"], "block");
    }

    #[test]
    fn messages_use_file_names_not_full_paths() {
        let fx = clean_fixture();
        write_file(&fx.game_dir, "truekeys.ini", b"ini");
        let findings = run(&fx.build_exe, &fx.game_exe, None, "larp", None);
        assert_eq!(codes(&findings), vec!["truekeys_ini"]);
        let dir_text = fx.game_dir.to_string_lossy().into_owned();
        assert!(!findings[0].message.contains(&dir_text));
    }

    #[test]
    fn check_leaves_every_folder_untouched() {
        let tree = TempTree::new();
        let game_dir = tree.path().join("game");
        let build_dir = tree.path().join("build");
        let mods_dir = build_dir.join("mods");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&mods_dir).unwrap();
        let game_exe = write_file(&game_dir, "game_scarlett_master.exe", b"MZ game");
        write_file(&game_dir, "amd_fidelityfx_loader_xbox.dll", &[7u8; 300]);
        write_file(&game_dir, "truekeys.ini", b"ini");
        write_file(&game_dir, "truekeys-run1.log", b"log");
        write_file(&game_dir, "extra.asi", b"asi");
        let build_exe = write_file(&build_dir, "port.exe", b"MZ\x00d3d12core.dll");
        write_file(&build_dir, "virage.dll", b"v");
        write_file(&build_dir, "or_loader.dll", b"o");
        write_file(&mods_dir, "BenchFlight.asi", b"b");
        write_file(&mods_dir, "mymod.dll", b"m");
        fs::create_dir_all(mods_dir.join("rpf")).unwrap();

        let before = snapshot(tree.path());
        let findings = run(&build_exe, &game_exe, Some(&mods_dir), "larp", None);
        let after = snapshot(tree.path());
        assert_eq!(before, after);
        assert!(!findings.is_empty()); // the tree is deliberately dirty
    }

    fn snapshot(root: &Path) -> Vec<(String, u64, SystemTime)> {
        fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, u64, SystemTime)>) {
            let mut items: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            items.sort_by_key(|e| e.file_name());
            for entry in items {
                let name = entry.file_name().to_string_lossy().into_owned();
                let rel = if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                };
                let meta = entry.metadata().unwrap();
                if meta.is_dir() {
                    walk(&entry.path(), &rel, out);
                } else {
                    out.push((rel, meta.len(), meta.modified().unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, "", &mut out);
        out
    }
}
