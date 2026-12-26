//! Check a benchmark run's game logs for proof of a fair run.
//!
//! The audit builds a gate receipt: G1 pipeline compilation, G2 ray tracing
//! geometry, G3 present sync, G4 loops and mesh work, Item 5 frame generation
//! counters, plus a console parity gate fed by readback values and shortcut
//! cut patterns. A gate passes only on positive evidence; missing evidence is
//! a HOLD, never a PASS. `classify_crash` names a crash from the log tail and
//! the process exit code.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::OnceLock;

use regex::{Captures, Regex};
use serde_json::{json, Map, Value};

/// Gate outcome. Receipt JSON uses the uppercase string forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateStatus {
    Pass,
    Hold,
    Fail,
}

impl GateStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Hold => "HOLD",
            Self::Fail => "FAIL",
        }
    }
}

/// Whole-receipt verdict. REJECT when any gate fails or the run never finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Hold,
    Reject,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Hold => "HOLD",
            Self::Reject => "REJECT",
        }
    }
}

/// One gate of the receipt: outcome, human explanation, numeric counters.
#[derive(Debug, Clone)]
pub struct Gate {
    pub status: GateStatus,
    pub detail: String,
    pub counts: BTreeMap<String, f64>,
}

impl Gate {
    fn put(&mut self, key: &str, v: f64) {
        self.counts.insert(key.to_string(), v);
    }
}

/// One shortcut pattern row from the kit's cuts file.
#[derive(Debug, Clone)]
pub struct Cut {
    pub pattern: String,
    pub what: String,
}

/// Something the audit found: what it is, plus up to 180 chars of the log line.
#[derive(Debug, Clone)]
pub struct Finding {
    pub what: String,
    pub evidence: String,
}

/// Everything the audit needs about one run.
#[derive(Debug, Clone)]
pub struct Input<'a> {
    /// First (warm-up) pass log; may be empty.
    pub cold_log: &'a str,
    /// Measured pass log.
    pub measured_log: &'a str,
    /// The console the run was started as, "series-s" or "series-x".
    pub console: &'a str,
    /// Expected console values (kit key = expected value).
    pub expect: &'a BTreeMap<String, String>,
    /// Shortcut patterns to scan for, usually the rows of the kit cuts file.
    pub cuts: &'a [Cut],
    /// Effective FPS cap the run was launched with.
    pub fps_cap: u32,
    /// Frames captured in the measured pass.
    pub frames: u64,
    /// Whether the cold shader cache was really wiped; None: not known.
    pub cold_cache_wiped: Option<bool>,
    /// What the run declared about frame generation; None: not known.
    pub frame_generation_off: Option<bool>,
    /// Whether the measured pass ran to completion.
    pub completed: bool,
}

/// The audit result: five gates, the parity gate, findings and readback count.
#[derive(Debug, Clone)]
pub struct Audit {
    pub overall: Verdict,
    pub g1: Gate,
    pub g2: Gate,
    pub g3: Gate,
    pub g4: Gate,
    pub item5: Gate,
    pub parity: Gate,
    pub findings: Vec<Finding>,
    pub readbacks: usize,
}

/// A crash culprit named for a person.
#[derive(Debug, Clone)]
pub struct Crash {
    pub code: String,
    pub title: String,
    pub advice: String,
}

/// Remove ANSI escape sequences (CSI, OSC and single-character escapes).
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('[') => {
                for cc in it.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&cc) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(&cc) = it.peek() {
                    it.next();
                    if cc == '\u{07}' {
                        break;
                    }
                    if cc == '\u{1b}' {
                        if it.peek() == Some(&'\\') {
                            it.next();
                        }
                        break;
                    }
                }
            }
            Some(_) => {}
            None => {}
        }
    }
    out
}

/// Read the last `max_bytes` of a log file. The result always starts at a line
/// start, decodes UTF-16 with a BOM, and keeps invalid UTF-8 as replacement
/// characters instead of failing.
pub fn read_log_tail(path: &Path, max_bytes: u64) -> io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut head = [0u8; 2];
    let mut got = 0usize;
    file.seek(SeekFrom::Start(0))?;
    while got < 2 {
        let n = file.read(&mut head[got..])?;
        if n == 0 {
            break;
        }
        got += n;
    }
    let utf16le = got == 2 && head == [0xFF, 0xFE];
    let utf16be = got == 2 && head == [0xFE, 0xFF];
    let mut start = len.saturating_sub(max_bytes);
    let truncated = start > 0;
    // UTF-16 units start at even offsets from the file start.
    if (utf16le || utf16be) && start % 2 != 0 {
        start -= 1;
    }
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let mut text = if utf16le || utf16be {
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| {
                if utf16le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        let body = if start == 0 && units.first() == Some(&0xFEFF) {
            units.get(1..).unwrap_or(&[])
        } else {
            &units[..]
        };
        String::from_utf16_lossy(body)
    } else {
        let bytes = if start == 0 && buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
            buf.get(3..).unwrap_or(&[])
        } else {
            &buf[..]
        };
        String::from_utf8_lossy(bytes).into_owned()
    };
    if truncated {
        if let Some(pos) = text.find('\n') {
            text = text.get(pos + 1..).unwrap_or("").to_string();
        }
    }
    Ok(text)
}

/// Parse `key=value` lines into a map. Empty lines and `#`/`;` comments are
/// skipped; keys and values are trimmed.
pub fn parse_expect(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let (k, v) = (k.trim(), v.trim());
            if !k.is_empty() {
                map.insert(k.to_string(), v.to_string());
            }
        }
    }
    map
}

/// Parse the kit cuts file (a JSON object with a `cuts` array of
/// `pattern`/`what` rows). Rows without a pattern are skipped.
pub fn parse_cuts(json: &Value) -> Vec<Cut> {
    let mut out = Vec::new();
    if let Some(rows) = json.get("cuts").and_then(Value::as_array) {
        for row in rows {
            let pattern = row.get("pattern").and_then(Value::as_str).unwrap_or("");
            let what = row.get("what").and_then(Value::as_str).unwrap_or("");
            if !pattern.is_empty() {
                out.push(Cut {
                    pattern: pattern.to_string(),
                    what: what.to_string(),
                });
            }
        }
    }
    out
}

/// Larp-game settings key for a kit key, where the readback uses the game's
/// own spelling instead of the kit's.
fn alias_of(key: &str) -> Option<&'static str> {
    Some(match key {
        "decoration_texture_shift" => "decoration_resolution_shift",
        "object_detail_distance" => "lod_scale",
        "texture_distance_all" => "tex_lod_scale_global",
        "texture_distance_high_mat" => "tex_lod_scale_mat_high",
        "texture_distance_medium_mat" => "tex_lod_scale_mat_med",
        "texture_distance_low_mat" => "tex_lod_scale_mat_low",
        "texture_distance_buildings" => "tex_lod_scale_buildings",
        "texture_distance_objects" => "tex_lod_scale_objects",
        "texture_distance_hd_models" => "tex_lod_scale_hd",
        "texture_distance_lone_hd" => "tex_lod_scale_orphan_hd",
        "texture_distance_distant" => "tex_lod_scale_lod",
        "texture_distance_far_1" => "tex_lod_scale_slod1",
        "texture_distance_far_2" => "tex_lod_scale_slod2",
        "texture_distance_far_3" => "tex_lod_scale_slod3",
        "texture_distance_far_4" => "tex_lod_scale_slod4",
        "texture_upgrades_a_frame" => "max_tex_upgrades_per_frame",
        "people_texture_limit" => "ped_max_texture_quality",
        "people_props_texture_limit" => "ped_prop_max_texture_quality",
        "vehicle_texture_limit" => "vehicle_max_texture_quality",
        "weapon_texture_limit" => "weapon_max_texture_quality",
        "texture_level_bias" => "manual_mip_bias",
        _ => return None,
    })
}

fn parse_num(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Does a readback value satisfy an expected value? Exact strings match; other
/// values match numerically within 1e-4. frame_rate also accepts the launch
/// cap plus 60 and 120, and desired_fps accepts the cap plus 60. The kits check
/// sync_interval the same way: exactly the profile's 1, so with vertical sync.
fn value_ok(key: &str, expected: &str, actual: &str, fps_cap: u32) -> bool {
    if expected == actual {
        return true;
    }
    // The game calls its quality level 4 Custom: a readback may print the name or the number.
    if matches!(key, "volumetrics_quality" | "water_quality") && expected == "4" && actual.eq_ignore_ascii_case("custom") {
        return true;
    }
    let (e, a) = match (parse_num(expected), parse_num(actual)) {
        (Some(e), Some(a)) => (e, a),
        _ => return false,
    };
    if (e - a).abs() <= 1e-4 {
        return true;
    }
    let cap = f64::from(fps_cap);
    match key {
        "frame_rate" => a == cap || a == 60.0 || a == 120.0,
        "desired_fps" => a == cap || a == 60.0,
        _ => false,
    }
}

/// The options of one readback line, after its "readback #1:". Names in lower case.
fn readback_values(body: &str) -> BTreeMap<String, String> {
    body.split_whitespace().filter_map(|token| token.split_once('='))
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, value)| (key.to_lowercase(), value.to_string())).collect()
}

/// What the game ran with, by the last readback in its log. Empty without a readback.
pub fn last_readback(log: &str) -> BTreeMap<String, String> {
    let log = strip_ansi(log);
    let last = res().and_then(|r| r.readback.find_iter(&log).last());
    last.and_then(|mark| log.get(mark.end()..)?.lines().next()).map(readback_values).unwrap_or_default()
}

/// The first "console  Xbox Series X" line of a log that names another console than `console` ("series-s" or
/// "series-x"). `None` when they match, and for a build that does not print the line.
pub fn other_console(log: &str, console: &str) -> Option<String> {
    let log = strip_ansi(log);
    let found = res()?.console.captures_iter(&log)
        .filter_map(|caps| caps.get(1)).map(|name| name.as_str())
        .find(|name| !format!("series-{name}").eq_ignore_ascii_case(console))
        .map(|name| format!("Xbox Series {}", name.to_uppercase()));
    found
}

/// What to try after a GPU error. It names no single cause, because there are many.
pub const GPU_ADVICE: &str = "Check run.json exit code, lower console preset/cap, close background GPU apps, or reset any GPU overclock/undervolt.";

/// The text for 0x887A0006.
pub fn device_hung() -> Crash {
    Crash {
        code: "gpu_device_hung".into(),
        title: "GPU stopped responding (0x887A0006 / DXGI_ERROR_DEVICE_HUNG)".into(),
        advice: GPU_ADVICE.into(),
    }
}

/// A game's exit code as decimal, hex and, when it is a known one, its Windows name.
pub fn exit_code_text(code: i64) -> String {
    let value = code as u32;
    let name = match value {
        0x887A_0005 => " = DXGI_ERROR_DEVICE_REMOVED",
        0x887A_0006 => " = DXGI_ERROR_DEVICE_HUNG",
        0x887A_0007 => " = DXGI_ERROR_DEVICE_RESET",
        0x887A_0020 => " = DXGI_ERROR_DRIVER_INTERNAL_ERROR",
        0xC000_0005 => " = STATUS_ACCESS_VIOLATION",
        _ => "",
    };
    format!("{code} (0x{value:08X}{name})")
}

/// Name the crash culprit from the (ANSI stripped) log and the exit code. Only
/// the errors that mean a lost GPU count: a build may print others, such as
/// DXGI_ERROR_NOT_FOUND, during a normal start.
pub fn classify_crash(log: &str, exit_code: Option<i64>) -> Option<Crash> {
    let crash = |code: &str, title: String, advice: &str| {
        Some(Crash { code: code.into(), title, advice: advice.into() })
    };
    // Hints such as "[advisor] ... can cause 0x887A0005 Device Lost crashes" are no crash.
    let up = strip_ansi(log).to_uppercase().lines().filter(|line| !line.contains("[ADVISOR]") && !line.contains("CAN CAUSE"))
        .collect::<Vec<_>>().join("\n");
    let exit = exit_code.map_or(0, |c| (c as u64 & 0xFFFF_FFFF) as u32);
    if let Some(m) = res().and_then(|re| re.gpu_error.find(&up)) {
        if m.as_str() == "DXGI_ERROR_DEVICE_HUNG" { return Some(device_hung()); }
        return crash("gpu_device_lost", format!("The GPU reported a device error ({})", m.as_str()), GPU_ADVICE);
    }
    let gpu = [
        (0x887A_0006u32, "gpu_device_hung", ""),
        (0x887A_0005, "gpu_device_removed", "The GPU driver removed the device"),
        (0x887A_0007, "gpu_device_reset", "The GPU device was reset"),
    ];
    let in_log = gpu.iter().find(|(value, ..)| up.contains(&format!("0X{value:08X}")));
    if let Some((value, code, title)) = in_log.or_else(|| gpu.iter().find(|(value, ..)| *value == exit)) {
        if *code == "gpu_device_hung" { return Some(device_hung()); }
        return crash(code, format!("{title} (0x{value:08X})"), GPU_ADVICE);
    }
    if exit == 0xC000_0005 {
        return crash("access_violation", "The game crashed with a memory access violation (0xC0000005)".into(),
            "Fly again. If it repeats, send the flight folder to the build's author.");
    }
    if ["OUT OF MEMORY", "BAD_ALLOC", "COMMIT_LIMIT", "E_OUTOFMEMORY"].iter().any(|word| up.contains(word)) {
        return crash("out_of_memory", "The game ran out of memory".into(), "Close other apps, then fly again.");
    }
    if up.contains("SHADER COMPIL") && up.contains("FAIL") {
        return crash("shader_compile_failure", "A shader failed to compile".into(),
            "Fly again with the warm-up on: it clears this build's freecam shader cache first.");
    }
    if exit != 0 {
        return crash("process_exit", format!("The game exited with code 0x{exit:08X}"),
            "Fly again. If it repeats, send the flight folder to the build's author.");
    }
    None
}

/// Every pattern the audit needs, compiled once per process. If any pattern
/// fails to build the whole set is None and every gate holds, so a broken
/// pattern can never turn into a silent pass.
struct Res {
    harmless: [Regex; 4],
    asked_true: Regex,
    console: Regex,
    readback: Regex,
    lod: Regex,
    readings: Regex,
    indirect_adjacent: Regex,
    not_ready: Regex,
    not_ready_since_a: Regex,
    not_ready_since_b: Regex,
    not_run: Regex,
    not_run_words_a: Regex,
    not_run_words_b: Regex,
    warn_drop_no_wait: Regex,
    warn_wait_timeout: Regex,
    warn_wait_budget: Regex,
    warn_auto_skip: Regex,
    warn_leave_out: Regex,
    warn_host_refused: Regex,
    made_count: Regex,
    made_paren: Regex,
    marker_made_without_blob: Regex,
    marker_created_without_blob: Regex,
    marker_made_nonzero: Regex,
    draws_skipped: Regex,
    dropped_plain: Regex,
    refused: Regex,
    instance_misses: Regex,
    skipped_total: Regex,
    why_sum: Regex,
    geom: Regex,
    active_miss: Regex,
    lru_evicted: Regex,
    ddnr: Regex,
    tfa: Regex,
    uws: Regex,
    cws: Regex,
    rt10s: Regex,
    structures_mb: Regex,
    slab_mb: Regex,
    arena_mb: Regex,
    rt_mem: Regex,
    wpu: Regex,
    unmet_waits: Regex,
    forced_submissions: Regex,
    pwu: Regex,
    bypass_unmet: Regex,
    bypass_runs: Regex,
    bypass_forced: Regex,
    rate_line: Regex,
    loops_stopped: Regex,
    loop_abort: Regex,
    loop_limit_hit: Regex,
    loop_limit: Regex,
    default_loop_limit: Regex,
    mesh_yz: Regex,
    indirect_dropped: Regex,
    dispatch_mesh: Regex,
    execute_indirect: Regex,
    fg_enabled: Regex,
    fg_env_gen: Regex,
    fg_env_gen2: Regex,
    post_rearm: Regex,
    sdk_frames: Regex,
    gpu_error: Regex,
}

impl Res {
    fn build() -> Option<Res> {
        let re = |p: &str| Regex::new(p).ok();
        Some(Res {
            harmless: [
                re(r"(?i)\d+ records of textures the host writes left out of the queue")?,
                re(r"(?i)\d+(?:\.\d+)?\s+MB more left out of refreshes that copied")?,
                // larp-rtx writes this when the environment of a benchmark starts it. It is about its Safe Mode, not about the picture.
                re(r"(?i)crash marker left out of this run")?,
                // What the card can do, not what the shaders use. The console has these operations too.
                re(r"(?i)host device:[^\n]*?(native 16-bit)[^\n]*?(?:asked=false|native_16=(?:true|false))")?,
            ],
            asked_true: re(r"(?i)asked\W*true")?,
            console: re(r"(?im)^[ \t]*console[ \t]+Xbox Series ([SX])[ \t\r]*$")?,
            readback: re(r"(?im)^\s*readback\s*#\d+\s*:")?,
            lod: re(r"(?im)object detail distance put back to\s*([0-9]*\.?[0-9]+)")?,
            readings: re(r"(?im)dropped per frame:\s*([0-9]*\.?[0-9]+)\s+without a host pipeline")?,
            indirect_adjacent: re(r"(?im)dropped per frame:\s*([0-9.]+)\s*indirect executions")?,
            not_ready: re(r"(?im)\bnot_ready_skips\s*=\s*(\d+)(?:[^.\d]|$)")?,
            not_ready_since_a: re(r"(?im)\bnot_ready_skips\s*=\s*\d+\s*\(\s*since start\s+(\d+)\s*\)")?,
            not_ready_since_b: re(r"(?im)\bnot_ready_skips\s*\(\s*since start\s+(\d+)\s*\)")?,
            not_run: re(r"(?im)\bdraws_and_dispatches_not_run\s*=\s*(\d+)(?:[^.\d]|$)")?,
            not_run_words_a: re(r"(?im)draws and dispatches not run[^0-9\n]{0,4}(\d+)")?,
            not_run_words_b: re(r"(?im)(\d+)\s+draws and dispatches not run")?,
            warn_drop_no_wait: re(r"(?i)dropped without a wait")?,
            warn_wait_timeout: re(r"(?i)pipeline[^\n]*wait[^\n]*timeout")?,
            warn_wait_budget: re(r"(?i)wait budget[^\n]*exceeded")?,
            warn_auto_skip: re(r"(?i)automatically skipped[^\n]*pipeline")?,
            warn_leave_out: re(r"(?i)(?:[A-Z0-9_]+_LEAVE_OUT|LEAVE_OUT[^\n]*active)")?,
            warn_host_refused: re(r"(?i)host pipeline refused")?,
            made_count: re(r"(?im)(\d+)\s+pipelines being made")?,
            made_paren: re(r"(?im)\((\d+)\s+being made\)")?,
            marker_made_without_blob: re(r"(?i)made_without_blob")?,
            marker_created_without_blob: re(r"(?i)created_without_blob")?,
            marker_made_nonzero: re(r"(?im)\bmade\s*=\s*[1-9]")?,
            draws_skipped: re(r"(?i)draws skipped while their pipeline is made")?,
            dropped_plain: re(r"(?im)\bdropped\s*=\s*(\d+)(?:[^.\d]|$)")?,
            refused: re(r"(?im)\brefused(?:\s+builds)?\s*=\s*([^\s,;]+)")?,
            instance_misses: re(r"(?im)\binstance_misses\s*=\s*([0-9.]+)")?,
            skipped_total: re(r"(?im)\bskipped[ _]total\s*[:=]\s*([0-9.]+)")?,
            why_sum: re(r"(?im)\bwhy_sum\s*[:=]\s*([0-9.]+)")?,
            geom: re(r"(?im)\bgeom\s*=\s*([0-9/]+)")?,
            active_miss: re(r"(?im)active_miss(?:es)?\s*[:=]\s*([0-9.]+)")?,
            lru_evicted: re(r"(?im)\blru_evicted\s*[:=]\s*([0-9.]+)")?,
            ddnr: re(r"(?im)\bdispatches_dropped_not_ready\s*[:=]\s*([0-9.]+)")?,
            tfa: re(r"(?im)\btitle_failed_allocations\s*[:=]\s*([0-9.]+)")?,
            uws: re(r"(?im)\bupdates_without_source\s*[:=]\s*([0-9.]+)")?,
            cws: re(r"(?im)\bcopies_without_source\s*[:=]\s*([0-9.]+)")?,
            rt10s: re(r"(?i)\bRT:\s*10\s*s\b")?,
            structures_mb: re(r"(?im)\bstructures_mb\s*=\s*([0-9.]+)")?,
            slab_mb: re(r"(?im)\bslab_mb\s*=\s*([0-9.]+)")?,
            arena_mb: re(r"(?im)\barena\s*=\s*\d+\s*\(([0-9.]+)\s*MB\)")?,
            rt_mem: re(r"(?im)\brt mem(?:ory)?[^:\n]*:\s*([0-9.]+)\s*MiB")?,
            wpu: re(r"(?im)\bwaits_passed_unmet\s*=\s*(\d+)(?:[^.\d]|$)")?,
            unmet_waits: re(r"(?im)\bunmet_waits\s*=\s*(\d+)(?:[^.\d]|$)")?,
            forced_submissions: re(r"(?im)\bforced_submissions\s*=\s*(\d+)(?:[^.\d]|$)")?,
            pwu: re(r"(?im)\bpresents_waited_unmet\s*=\s*(\d+)(?:[^.\d]|$)")?,
            bypass_unmet: re(r"(?i)a wait on the presenting queue was not met")?,
            bypass_runs: re(r"(?i)held submission runs anyway")?,
            bypass_forced: re(r"(?i)\bforced_wait\b")?,
            rate_line: re(
                r"(?i)queues:\s*waits a present passed unmet per frame:\s*fence\s*([0-9.]+),\s*memory value\s*([0-9.]+)",
            )?,
            loops_stopped: re(r"(?im)\bloops_stopped\s*=\s*(\d+)(?:[^.\d]|$)")?,
            loop_abort: re(r"(?im)\bloop_abort\s*=\s*(\d+)(?:[^.\d]|$)")?,
            loop_limit_hit: re(r"(?im)\bloop_limit_hit\s*=\s*(\d+)(?:[^.\d]|$)")?,
            loop_limit: re(r"(?im)\bloop_limit\s*=\s*(\d+)(?:[^.\d]|$)")?,
            default_loop_limit: re(r"(?im)\bDEFAULT_LOOP_LIMIT\s*=\s*(\d+)(?:[^.\d]|$)")?,
            mesh_yz: re(r"(?im)\bmesh_yz_ignored\s*=\s*(\d+)(?:[^.\d]|$)")?,
            indirect_dropped: re(r"(?im)\bindirect_dropped\s*=\s*(\d+)(?:[^.\d]|$)")?,
            dispatch_mesh: re(r"(?im)\bDispatchMesh[^:=\n]*[:=]\s*(\d+)")?,
            execute_indirect: re(r"(?im)\bExecuteIndirect[^:=\n]*[:=]\s*(\d+)")?,
            fg_enabled: re(r"(?i)\bfg_enabled\s*=\s*true")?,
            // The setting's own name in capitals: a plain "framegen=true" only
            // says that the GPU supports it.
            fg_env_gen: re(r"\b[A-Z0-9_]+_FRAME_GENERATION\s*=\s*(?i:1|true|on)\b")?,
            fg_env_gen2: re(r"\b[A-Z0-9_]+_FRAMEGEN\s*=\s*(?i:1|true|on)\b")?,
            post_rearm: re(r"(?i)POST_REARM_GRACE")?,
            sdk_frames: re(r"(?im)\bsdk_presented_frames\s*=\s*(\d+)(?:[^.\d]|$)")?,
            gpu_error: re(r"(?i)\b(?:DXGI_ERROR_(?:DEVICE_HUNG|DEVICE_REMOVED|DEVICE_RESET|DRIVER_INTERNAL_ERROR)|VK_ERROR_DEVICE_LOST)\b")?,
        })
    }
}

fn res() -> Option<&'static Res> {
    static RES: OnceLock<Option<Res>> = OnceLock::new();
    RES.get_or_init(Res::build).as_ref()
}

/// The three kit-4 rules the cuts file does not carry: downscale, shader
/// replacement and frame generation. The kit runner merges these into the cut
/// list, so the audit does the same.
fn built_in_cuts() -> &'static [Cut] {
    static K: OnceLock<Vec<Cut>> = OnceLock::new();
    K.get_or_init(|| {
        vec![
            Cut {
                pattern: r"(?i)\b(?:540p|960x540|1280x720|720p)\b".into(),
                what: "resolution downscale below console target".into(),
            },
            Cut {
                pattern: r"(?i)replaced [0-9]+ programs|\bshader replaced\b|shader[-_ ]replace(?:ment)?[\s=]*(?:active|loaded|enabled|1\b)"
                    .into(),
                what: "shader replacement".into(),
            },
            Cut {
                pattern: r"(?i)fg_enabled\s*=\s*true|frame[_ ]?generation\s*[:=]\s*(?:on|1|true)\b|POST_REARM_GRACE"
                    .into(),
                what: "frame generation active or fabricated counter".into(),
            },
        ]
    })
}

/// Byte offsets where each line of a text starts; lets a regex match be mapped
/// back to its line in one binary search.
struct LineIndex<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    fn new(text: &'a str) -> Self {
        let mut starts = Vec::with_capacity(text.len() / 64 + 1);
        starts.push(0);
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        LineIndex { text, starts }
    }

    fn line_of(&self, off: usize) -> usize {
        self.starts.partition_point(|&s| s <= off).saturating_sub(1)
    }

    fn line(&self, i: usize) -> &'a str {
        let s = self.starts.get(i).copied().unwrap_or(self.text.len());
        let e = self.starts.get(i + 1).copied().unwrap_or(self.text.len());
        self.text
            .get(s..e.max(s))
            .unwrap_or("")
            .trim_end_matches(['\r', '\n'])
    }
}

fn scan_marks(
    re: &Regex,
    text: &str,
    li: &LineIndex,
    mut on: impl FnMut(usize, regex::Match<'_>),
) {
    for m in re.find_iter(text) {
        on(li.line_of(m.start()), m);
    }
}

fn scan_caps(
    re: &Regex,
    text: &str,
    li: &LineIndex,
    mut on: impl FnMut(usize, &Captures<'_>),
) {
    for caps in re.captures_iter(text) {
        if let Some(m) = caps.get(0) {
            on(li.line_of(m.start()), &caps);
        }
    }
}

/// A snippet of a log line, capped at 180 chars on a char boundary.
fn snip(line: &str) -> String {
    let t = line.trim();
    let mut end = t.len().min(180);
    while end > 0 && !t.is_char_boundary(end) {
        end -= 1;
    }
    t.get(..end).unwrap_or("").to_string()
}

/// Like `snip`, but of a long line the part around the match (`from..to` in the line), which is the evidence.
fn snip_match(line: &str, from: usize, to: usize) -> String {
    let skipped = line.len() - line.trim_start().len();
    if line.trim().len() <= 180 || to <= skipped + 180 {
        return snip(line);
    }
    let mut start = from.saturating_sub(80).min(line.len());
    while !line.is_char_boundary(start) {
        start -= 1;
    }
    format!("... {}", snip(&line[start..]))
}

fn cap_str<'c>(caps: &'c Captures<'_>, i: usize) -> Option<&'c str> {
    caps.get(i).map(|m| m.as_str())
}

fn cap_f64(caps: &Captures<'_>, i: usize) -> Option<f64> {
    cap_str(caps, i).and_then(parse_num)
}

/// Highest value of a `key=number` counter, plus whether it was seen at all.
fn max_counter(re: &Regex, text: &str, li: &LineIndex) -> (f64, bool) {
    let mut max = 0.0f64;
    let mut seen = false;
    scan_caps(re, text, li, |_, caps| {
        if let Some(v) = cap_f64(caps, 1) {
            seen = true;
            if v > max {
                max = v;
            }
        }
    });
    (max, seen)
}

/// G1 pipeline compilation on the cold scope. Dropped or skipped draws are
/// recorded as shortcut evidence, but per the kit rule they do not fail this
/// gate on their own.
fn gate_g1(
    r: &Res,
    cold_text: &str,
    cold_li: &LineIndex,
    scope: &str,
    wiped: Option<bool>,
    cold_readings: &[(usize, f64)],
) -> Gate {
    let (nr_max, nr_seen) = max_counter(&r.not_ready, cold_text, cold_li);
    let mut since_max = 0.0f64;
    let mut since_seen = false;
    for re in [&r.not_ready_since_a, &r.not_ready_since_b] {
        scan_caps(re, cold_text, cold_li, |_, caps| {
            if let Some(v) = cap_f64(caps, 1) {
                since_seen = true;
                if v > since_max {
                    since_max = v;
                }
            }
        });
    }
    let mut dnr_max = 0.0f64;
    let mut dnr_seen = false;
    for re in [&r.not_run, &r.not_run_words_a, &r.not_run_words_b] {
        scan_caps(re, cold_text, cold_li, |_, caps| {
            if let Some(v) = cap_f64(caps, 1) {
                dnr_seen = true;
                if v > dnr_max {
                    dnr_max = v;
                }
            }
        });
    }
    let mut made_max = 0.0f64;
    let mut made_seen = false;
    for re in [&r.made_count, &r.made_paren] {
        scan_caps(re, cold_text, cold_li, |_, caps| {
            if let Some(v) = cap_f64(caps, 1) {
                made_seen = true;
                if v > made_max {
                    made_max = v;
                }
            }
        });
    }
    let mut mwb = false;
    scan_marks(&r.marker_made_without_blob, cold_text, cold_li, |_, _| mwb = true);
    let mut cwb = false;
    scan_marks(&r.marker_created_without_blob, cold_text, cold_li, |_, _| cwb = true);
    let mut made_nz = false;
    scan_marks(&r.marker_made_nonzero, cold_text, cold_li, |_, _| made_nz = true);
    let mut skip_warnings = 0usize;
    let mut warn_line = String::new();
    for re in [
        &r.warn_drop_no_wait,
        &r.warn_wait_timeout,
        &r.warn_wait_budget,
        &r.warn_auto_skip,
        &r.warn_leave_out,
        &r.warn_host_refused,
    ] {
        scan_marks(re, cold_text, cold_li, |line, _| {
            skip_warnings += 1;
            if warn_line.is_empty() {
                warn_line = snip(cold_li.line(line));
            }
        });
    }
    // Gate-count variant of the plain dropped counter: "pipelines being made
    // ... dropped" does not count here.
    let mut dropped = 0.0f64;
    scan_caps(&r.dropped_plain, cold_text, cold_li, |line, caps| {
        let ltext = cold_li.line(line);
        if let Some(m) = caps.get(0) {
            let rel = m.start().saturating_sub(cold_li.starts.get(line).copied().unwrap_or(0));
            let before = &ltext[..rel.min(ltext.len())];
            if before.to_ascii_lowercase().contains("pipelines being made") {
                return;
            }
        }
        if let Some(v) = cap_f64(caps, 1) {
            if v > dropped {
                dropped = v;
            }
        }
    });
    let mut draws_skipped = 0usize;
    let mut last = usize::MAX;
    scan_marks(&r.draws_skipped, cold_text, cold_li, |line, _| {
        if line != last {
            draws_skipped += 1;
            last = line;
        }
    });
    let dpf_max = cold_readings
        .iter()
        .fold(0.0f64, |acc, &(_, v)| if v > acc { v } else { acc });
    let receipt = nr_seen || since_seen || dnr_seen || made_seen || mwb || cwb || made_nz;
    let window = made_max > 0.0 || mwb || cwb || made_nz;
    let empty = cold_text.trim().is_empty();
    let (status, detail) = if nr_max > 0.0 {
        (GateStatus::Fail, format!("{scope}: not_ready_skips_max={nr_max}"))
    } else if since_max > 0.0 {
        (
            GateStatus::Fail,
            format!("{scope}: not_ready_skips since start={since_max}"),
        )
    } else if dnr_max > 0.0 {
        (
            GateStatus::Fail,
            format!("{scope}: draws_and_dispatches_not_run={dnr_max}"),
        )
    } else if skip_warnings > 0 {
        (GateStatus::Fail, format!("{scope}: skip warning: {warn_line}"))
    } else if empty || !receipt {
        (
            GateStatus::Hold,
            format!("no G1 counter receipt emitted in {scope}"),
        )
    } else if wiped != Some(true) {
        let why = if wiped == Some(false) {
            "was skipped or unavailable"
        } else {
            "was not reported"
        };
        (
            GateStatus::Hold,
            format!("cold window not applicable in {scope}: the cold cache wipe {why}"),
        )
    } else if !window {
        (
            GateStatus::Hold,
            format!("cold window not observed in {scope}: no pipelines being made and no made markers"),
        )
    } else {
        (
            GateStatus::Pass,
            format!(
                "{scope}: being_made_max={made_max}, counters all zero, dropped_per_frame_max={dpf_max:.2}, dropped={dropped}"
            ),
        )
    };
    let mut g = Gate {
        status,
        detail,
        counts: BTreeMap::new(),
    };
    g.put("not_ready_skips", nr_max);
    g.put("since_start_max", since_max);
    g.put("draws_and_dispatches_not_run", dnr_max);
    g.put("dropped_per_frame_max", dpf_max);
    g.put("dropped", dropped);
    g.put("skip_warnings", skip_warnings as f64);
    g.put("draws_skipped_while_pipeline_made", draws_skipped as f64);
    g.put("being_made_max", made_max);
    g
}

/// G2 ray tracing geometry on the combined logs. Every build needs the same
/// counters, and a refused counter counts whatever else its line says.
fn gate_g2(r: &Res, combined: &str, li: &LineIndex, measured_from: usize) -> Gate {
    let mut refused_max = 0.0f64;
    let mut refused_seen = false;
    scan_caps(&r.refused, combined, li, |_, caps| {
        refused_seen = true;
        // "refused=3)" is 3; words such as "none" are fine.
        let number = cap_str(caps, 1).map(|v| v.trim_end_matches(|c: char| !c.is_ascii_digit()));
        if let Some(v) = number.and_then(parse_num) {
            if v > refused_max {
                refused_max = v;
            }
        }
    });
    let (im_max, im_seen) = max_counter(&r.instance_misses, combined, li);
    let (st_max, st_seen) = max_counter(&r.skipped_total, combined, li);
    let (ws_max, ws_seen) = max_counter(&r.why_sum, combined, li);
    let mut geom_max = 0.0f64;
    let mut geom_seen = false;
    scan_caps(&r.geom, combined, li, |_, caps| {
        if let Some(v) = cap_str(caps, 1) {
            for part in v.split('/') {
                if let Ok(p) = part.parse::<f64>() {
                    geom_seen = true;
                    if p > geom_max {
                        geom_max = p;
                    }
                }
            }
        }
    });
    let (am_max, am_seen) = max_counter(&r.active_miss, combined, li);
    let (le_max, le_seen) = max_counter(&r.lru_evicted, combined, li);
    let (dnr_max, _) = max_counter(&r.ddnr, combined, li);
    let (tfa_max, _) = max_counter(&r.tfa, combined, li);
    let (uws_max, _) = max_counter(&r.uws, combined, li);
    let (cws_max, _) = max_counter(&r.cws, combined, li);
    let mut rt10s_lines = 0usize;
    let mut last_line = usize::MAX;
    scan_marks(&r.rt10s, combined, li, |line, _| {
        if line != last_line {
            rt10s_lines += 1;
            last_line = line;
        }
    });
    // RT memory: the measured pass is the preferred source.
    let mut mem_all = 0.0f64;
    let mut mem_measured = 0.0f64;
    let mut mem_any = false;
    let mut mem_any_measured = false;
    for re in [&r.structures_mb, &r.slab_mb, &r.arena_mb, &r.rt_mem] {
        scan_caps(re, combined, li, |line, caps| {
            if let Some(v) = cap_f64(caps, 1) {
                mem_any = true;
                if v > mem_all {
                    mem_all = v;
                }
                if li.starts.get(line).copied().unwrap_or(0) >= measured_from {
                    mem_any_measured = true;
                    if v > mem_measured {
                        mem_measured = v;
                    }
                }
            }
        });
    }
    let mem_max = if mem_any_measured { mem_measured } else { mem_all };
    let mut viol: Vec<String> = Vec::new();
    if refused_max > 0.0 {
        viol.push(format!("refused={refused_max}"));
    }
    if im_max > 0.0 {
        viol.push(format!("instance_misses={im_max}"));
    }
    if st_max > 0.0 {
        viol.push(format!("skipped_total={st_max}"));
    }
    if ws_max > 0.0 {
        viol.push(format!("why_sum={ws_max}"));
    }
    if geom_max > 0.0 {
        viol.push(format!("geom={geom_max}"));
    }
    if am_max > 0.0 {
        viol.push(format!("remap_active_miss={am_max}"));
    }
    if le_max > 0.0 {
        viol.push(format!("lru_evicted={le_max}"));
    }
    if dnr_max > 0.0 {
        viol.push(format!("dispatches_dropped_not_ready={dnr_max}"));
    }
    if tfa_max > 0.0 {
        viol.push(format!("title_failed_allocations={tfa_max}"));
    }
    if uws_max > 0.0 {
        viol.push(format!("updates_without_source={uws_max}"));
    }
    if cws_max > 0.0 {
        viol.push(format!("copies_without_source={cws_max}"));
    }
    let mut missing: Vec<&str> = Vec::new();
    if !refused_seen {
        missing.push("refused");
    }
    if !im_seen {
        missing.push("instance_misses");
    }
    if !st_seen {
        missing.push("skipped_total");
    }
    if !ws_seen {
        missing.push("why_sum");
    }
    if !geom_seen {
        missing.push("geom");
    }
    if !am_seen {
        missing.push("remap_active_miss");
    }
    if !le_seen {
        missing.push("lru_evicted");
    }
    if !mem_any {
        missing.push("live_rt_memory");
    }
    let (status, detail) = if !viol.is_empty() {
        (GateStatus::Fail, format!("violations: {}", viol.join(", ")))
    } else if rt10s_lines == 0 && !st_seen {
        (
            GateStatus::Hold,
            "no RT: 10s telemetry lines in either log".to_string(),
        )
    } else if !missing.is_empty() {
        (GateStatus::Hold, format!("missing counters: {}", missing.join(", ")))
    } else if mem_max <= 0.0 {
        (GateStatus::Hold, format!("live RT memory <= 0 MiB (max={mem_max:.2})"))
    } else {
        (
            GateStatus::Pass,
            format!("rt_10s_lines={rt10s_lines}, all counters zero, max_rt_mem={mem_max:.2} MiB"),
        )
    };
    let mut g = Gate {
        status,
        detail,
        counts: BTreeMap::new(),
    };
    g.put("refused", refused_max);
    g.put("instance_misses", im_max);
    g.put("skipped_total", st_max);
    g.put("why_sum", ws_max);
    g.put("geom", geom_max);
    g.put("remap_active_miss", am_max);
    g.put("lru_evicted", le_max);
    g.put("dispatches_dropped_not_ready", dnr_max);
    g.put("title_failed_allocations", tfa_max);
    g.put("updates_without_source", uws_max);
    g.put("copies_without_source", cws_max);
    g.put("rt10sLines", rt10s_lines as f64);
    g.put("rtMemoryMaxMb", mem_max);
    g.put("missingCounters", missing.len() as f64);
    g
}

/// G3 present sync, measured pass only. Integer counters supply evidence;
/// decimal values and INFO rate lines never do. A WARN rate line fails even
/// when both rates round to zero.
fn gate_g3(r: &Res, measured: &str, m_li: &LineIndex, frames: u64, completed: bool) -> Gate {
    let (wpu_max, wpu_seen) = max_counter(&r.wpu, measured, m_li);
    let (uw_max, uw_seen) = max_counter(&r.unmet_waits, measured, m_li);
    let (fs_max, fs_seen) = max_counter(&r.forced_submissions, measured, m_li);
    let (pwu_max, pwu_seen) = max_counter(&r.pwu, measured, m_li);
    let mut bypass = 0usize;
    let mut bypass_line = String::new();
    for re in [&r.bypass_unmet, &r.bypass_runs, &r.bypass_forced] {
        scan_marks(re, measured, m_li, |line, _| {
            bypass += 1;
            if bypass_line.is_empty() {
                bypass_line = snip(m_li.line(line));
            }
        });
    }
    let mut rate_warns = 0usize;
    let mut rate_txt = String::new();
    scan_caps(&r.rate_line, measured, m_li, |line, caps| {
        let ltext = m_li.line(line);
        let fence = cap_f64(caps, 1).unwrap_or(0.0);
        let memv = cap_f64(caps, 2).unwrap_or(0.0);
        let mut warn = fence > 0.0 || memv > 0.0;
        if let Some(m) = caps.get(0) {
            let rel = m.start().saturating_sub(m_li.starts.get(line).copied().unwrap_or(0));
            let before = &ltext[..rel.min(ltext.len())];
            if before.to_ascii_uppercase().contains("WARN") {
                warn = true;
            }
        }
        if warn {
            rate_warns += 1;
            if rate_txt.is_empty() {
                rate_txt = snip(ltext);
            }
        }
    });
    let mut missing: Vec<&str> = Vec::new();
    if !(wpu_seen || uw_seen) {
        missing.push("waits_passed_unmet");
    }
    if !fs_seen {
        missing.push("forced_submissions");
    }
    if !pwu_seen {
        missing.push("presents_waited_unmet");
    }
    let (status, detail) = if wpu_max > 0.0 || uw_max > 0.0 {
        (
            GateStatus::Fail,
            format!("waits_passed_unmet={wpu_max}, unmet_waits={uw_max}"),
        )
    } else if fs_max > 0.0 {
        (GateStatus::Fail, format!("forced_submissions={fs_max}"))
    } else if pwu_max > 0.0 {
        (GateStatus::Fail, format!("presents_waited_unmet={pwu_max}"))
    } else if bypass > 0 {
        (GateStatus::Fail, format!("present bypass warning: {bypass_line}"))
    } else if rate_warns > 0 {
        (GateStatus::Fail, format!("unmet wait rate warning: {rate_txt}"))
    } else if !completed || frames < 2 {
        (
            GateStatus::Hold,
            format!("no complete measured frames captured (completed={completed}, frames={frames})"),
        )
    } else if !missing.is_empty() {
        (GateStatus::Hold, format!("missing counters: {}", missing.join(", ")))
    } else {
        (
            GateStatus::Pass,
            format!("waits_passed_unmet=0, forced_submissions=0, presents_waited_unmet=0, measured_frames={frames}"),
        )
    };
    let mut g = Gate {
        status,
        detail,
        counts: BTreeMap::new(),
    };
    g.put("waits_passed_unmet", wpu_max);
    g.put("unmet_waits", uw_max);
    g.put("forced_submissions", fs_max);
    g.put("presents_waited_unmet", pwu_max);
    g.put("bypass_warnings", bypass as f64);
    g.put("wait_rate_warnings", rate_warns as f64);
    // The name of this count is from v0.3 and stays for tools that read receipts.
    g.put("virageDxgiFrames", frames as f64);
    g
}

/// G4 loops and mesh work. Only strict adjacency of "dropped per frame: N
/// indirect executions" trips the indirect rule; the normal stats line reports
/// executions that ran, not drops.
fn gate_g4(r: &Res, combined: &str, li: &LineIndex) -> Gate {
    let (ls_max, ls_seen) = max_counter(&r.loops_stopped, combined, li);
    let (la_max, la_seen) = max_counter(&r.loop_abort, combined, li);
    let (llh_max, llh_seen) = max_counter(&r.loop_limit_hit, combined, li);
    let (ll_max, ll_seen) = max_counter(&r.loop_limit, combined, li);
    let (dll_max, dll_seen) = max_counter(&r.default_loop_limit, combined, li);
    let (mz_max, mz_seen) = max_counter(&r.mesh_yz, combined, li);
    let (id_max, id_seen) = max_counter(&r.indirect_dropped, combined, li);
    let mut ipf_max = 0.0f64;
    let mut ipf_seen = false;
    scan_caps(&r.indirect_adjacent, combined, li, |_, caps| {
        if let Some(v) = cap_f64(caps, 1) {
            ipf_seen = true;
            if v > ipf_max {
                ipf_max = v;
            }
        }
    });
    let mut dm_sum = 0.0f64;
    let mut dm_seen = false;
    scan_caps(&r.dispatch_mesh, combined, li, |_, caps| {
        if let Some(v) = cap_f64(caps, 1) {
            dm_seen = true;
            dm_sum += v;
        }
    });
    let mut ei_sum = 0.0f64;
    let mut ei_seen = false;
    scan_caps(&r.execute_indirect, combined, li, |_, caps| {
        if let Some(v) = cap_f64(caps, 1) {
            ei_seen = true;
            ei_sum += v;
        }
    });
    let receipt = ls_seen || la_seen || llh_seen || ll_seen || dll_seen || mz_seen || id_seen
        || ipf_seen || dm_seen || ei_seen;
    let (status, detail) = if ls_max > 0.0 || la_max > 0.0 || llh_max > 0.0 {
        (
            GateStatus::Fail,
            format!("loops_stopped={ls_max}, loop_abort={la_max}, loop_limit_hit={llh_max}"),
        )
    } else if ll_max > 0.0 || dll_max > 0.0 {
        (
            GateStatus::Fail,
            format!("loop limit must be 0: loop_limit={ll_max}, DEFAULT_LOOP_LIMIT={dll_max}"),
        )
    } else if mz_max > 0.0 {
        (GateStatus::Fail, format!("mesh_yz_ignored={mz_max}"))
    } else if id_max > 0.0 {
        (GateStatus::Fail, format!("indirect_dropped={id_max}"))
    } else if ipf_max > 0.0 {
        (GateStatus::Fail, format!("dropped per frame: {ipf_max} indirect executions"))
    } else if !receipt {
        (GateStatus::Hold, "no G4 counter receipt".to_string())
    } else if dm_sum == 0.0 || ei_sum == 0.0 {
        (
            GateStatus::Hold,
            format!("both DispatchMesh and ExecuteIndirect must be non-zero (DispatchMesh={dm_sum}, ExecuteIndirect={ei_sum})"),
        )
    } else {
        (
            GateStatus::Pass,
            format!("loops_stopped=0, mesh_yz_ignored=0, indirect_dropped=0, DispatchMesh={dm_sum}, ExecuteIndirect={ei_sum}"),
        )
    };
    let mut g = Gate {
        status,
        detail,
        counts: BTreeMap::new(),
    };
    g.put("loops_stopped", ls_max);
    g.put("loop_abort", la_max);
    g.put("loop_limit_hit", llh_max);
    g.put("loop_limit", ll_max);
    g.put("default_loop_limit", dll_max);
    g.put("mesh_yz_ignored", mz_max);
    g.put("indirect_dropped", id_max);
    g.put("indirect_per_frame_max", ipf_max);
    g.put("dispatch_mesh_sum", dm_sum);
    g.put("execute_indirect_sum", ei_sum);
    g
}

/// Item 5 frame generation counters. Any frame generation marker fails the
/// gate; otherwise the sdk presented-frames counter must match the captured
/// frames within one, or the run must have declared frame generation off.
fn gate_item5(r: &Res, combined: &str, li: &LineIndex, fg_off: Option<bool>, frames: u64) -> Gate {
    let mut fg = fg_off == Some(false);
    let mut marker_line = String::new();
    for re in [&r.fg_enabled, &r.fg_env_gen, &r.fg_env_gen2, &r.post_rearm] {
        scan_marks(re, combined, li, |line, _| {
            fg = true;
            if marker_line.is_empty() {
                marker_line = snip(li.line(line));
            }
        });
    }
    let mut sdk: Option<u64> = None;
    scan_caps(&r.sdk_frames, combined, li, |_, caps| {
        if let Some(v) = cap_str(caps, 1) {
            sdk = v.parse::<u64>().ok();
        }
    });
    let (status, detail) = if fg {
        if marker_line.is_empty() {
            (GateStatus::Fail, "the run declared frame generation on".to_string())
        } else {
            (GateStatus::Fail, format!("frame generation marker: {marker_line}"))
        }
    } else if let Some(n) = sdk {
        let delta = (n as i64 - 1 - frames as i64).abs();
        if frames == 0 {
            (GateStatus::Hold, format!("sdk_presented_frames={n} but measured frames=0"))
        } else if delta <= 1 {
            (
                GateStatus::Pass,
                format!("(sdk_presented_frames-1)={} matches measured frames={frames}", n.saturating_sub(1)),
            )
        } else {
            (
                GateStatus::Fail,
                format!(
                    "(sdk_presented_frames-1)={} diverges from measured frames={frames} (allowed +-1)",
                    n.saturating_sub(1)
                ),
            )
        }
    } else if fg_off == Some(true) {
        (GateStatus::Pass, "fg_enabled=false confirmed".to_string())
    } else {
        (
            GateStatus::Hold,
            "no sdk presented-frames counter and no frame generation confirmation".to_string(),
        )
    };
    let mut g = Gate {
        status,
        detail,
        counts: BTreeMap::new(),
    };
    g.put("fg_enabled", if fg { 1.0 } else { 0.0 });
    if let Some(n) = sdk {
        g.put("sdk_presented_frames", n as f64);
    }
    g.put("virage_dxgi_frames", frames as f64);
    g
}

/// What the cut scan produced: findings, detector flags and any cut patterns
/// that did not compile.
struct CutEval {
    findings: Vec<Finding>,
    downscale: bool,
    shader_replacement: bool,
    fired: usize,
    matches: usize,
    draw_cut: bool,
    bad: Vec<String>,
}

impl CutEval {
    fn new() -> CutEval {
        CutEval {
            findings: Vec::new(),
            downscale: false,
            shader_replacement: false,
            fired: 0,
            matches: 0,
            draw_cut: false,
            bad: Vec::new(),
        }
    }

    fn mark_fired(&mut self, what: &str, pat: &str) {
        self.fired += 1;
        let w = what.to_lowercase();
        if w.contains("downscale") {
            self.downscale = true;
        }
        if w.contains("shader replacement") {
            self.shader_replacement = true;
        }
        if pat.contains("dropped without a wait")
            || pat.contains("draws skipped")
            || (pat.contains("dropped per frame") && pat.contains("without a host pipeline"))
        {
            self.draw_cut = true;
        }
    }
}

fn fire_cut(re: &Regex, text: &str, li: &LineIndex) -> (bool, usize, Option<String>) {
    let mut fired = false;
    let mut count = 0usize;
    let mut evidence = None;
    scan_marks(re, text, li, |line, found| {
        count += 1;
        if !fired {
            fired = true;
            let at = found.start() - li.starts[line];
            evidence = Some(snip_match(li.line(line), at, at + found.len()));
        }
    });
    (fired, count, evidence)
}

/// Scan every cut over the combined logs, with harmless wording blanked out
/// (`mask_harmless`); evidence comes from the log itself. The known look-ahead LOD pattern is
/// evaluated by hand (a cut only when the value is not 1), the dropped-per-
/// frame cut fires only on the average of all readings, and any other pattern
/// that does not compile is reported instead of dropped.
fn eval_cuts(
    r: &Res,
    user_cuts: &[Cut],
    combined: &str,
    li: &LineIndex,
    readings: &[(usize, f64)],
) -> CutEval {
    let mut out = CutEval::new();
    let mut list: Vec<Cut> = user_cuts.to_vec();
    for c in built_in_cuts() {
        if !list.iter().any(|x| x.pattern == c.pattern) {
            list.push(c.clone());
        }
    }
    for cut in &list {
        let pat = cut.pattern.as_str();
        let what = cut.what.as_str();
        if pat.contains("object detail distance put back to") {
            let mut evidence = None;
            scan_caps(&r.lod, combined, li, |line, caps| {
                if evidence.is_some() {
                    return;
                }
                if let Some(v) = cap_f64(caps, 1) {
                    if (v - 1.0).abs() > 1e-6 {
                        evidence = Some(snip(li.line(line)));
                    }
                }
            });
            if let Some(ev) = evidence {
                out.findings.push(Finding {
                    what: format!("shortcut_or_override: {what}"),
                    evidence: ev,
                });
                out.matches += 1;
                out.mark_fired(what, pat);
            }
            continue;
        }
        if pat.contains("dropped per frame") && pat.contains("without a host pipeline") {
            if !readings.is_empty() {
                let mean =
                    readings.iter().map(|&(_, v)| v).sum::<f64>() / readings.len() as f64;
                if mean >= 0.05 {
                    let (mut line, mut maxv) = (0usize, 0.0f64);
                    for &(l, v) in readings {
                        if v > maxv {
                            maxv = v;
                            line = l;
                        }
                    }
                    out.findings.push(Finding {
                        what: format!(
                            "shortcut_or_override: {what} (average {mean:.2} per frame over {} readings)",
                            readings.len()
                        ),
                        evidence: snip(li.line(line)),
                    });
                    out.mark_fired(what, pat);
                }
            }
            continue;
        }
        let full = format!("(?i){pat}");
        let result = match Regex::new(&full) {
            Ok(re) => fire_cut(&re, combined, li),
            Err(_) => {
                out.bad.push(format!("cut pattern did not compile: {pat}"));
                continue;
            }
        };
        out.matches += result.1;
        if let Some(ev) = result.2 {
            out.findings.push(Finding {
                what: format!("shortcut_or_override: {what}"),
                evidence: ev,
            });
            out.mark_fired(what, pat);
        }
    }
    out
}

/// The logs with harmless wording that shares words with a shortcut replaced by
/// spaces. Only those words go: whatever else the line says is still checked.
/// Lines and offsets stay the same.
fn mask_harmless(r: &Res, combined: &str, li: &LineIndex) -> String {
    let mut out = combined.as_bytes().to_vec();
    for re in &r.harmless {
        scan_caps(re, combined, li, |line, caps| {
            if r.asked_true.is_match(li.line(line)) {
                return;
            }
            if let Some(words) = caps.get(1).or_else(|| caps.get(0)) {
                out[words.range()].fill(b' ');
            }
        });
    }
    String::from_utf8(out).unwrap_or_else(|_| combined.to_string())
}

/// What the shader math rule of the current kit says about a game log: `Some(true)` when shader math was lowered,
/// `Some(false)` when the log only says what the card can do (`native_16=true` or `false`), `None` when it says neither.
pub fn lowers_shader_math(log: &str) -> Option<bool> {
    let cuts: Value = serde_json::from_str(include_str!("../../assets/activity-kit/fair/cuts.json")).ok()?;
    let rule = parse_cuts(&cuts).into_iter().find(|cut| cut.what == "shader math lowered (16-bit / fast options)")?;
    let rule = Regex::new(&format!("(?i){}", rule.pattern)).ok()?;
    let log = strip_ansi(log);
    if rule.is_match(&mask_harmless(res()?, &log, &LineIndex::new(&log))) {
        return Some(true);
    }
    (log.contains("native_16=true") || log.contains("native_16=false")).then_some(false)
}

/// Every gate holds when the scanner itself is broken. This must never look
/// like a pass.
fn held_receipt() -> Audit {
    let hold = || Gate {
        status: GateStatus::Hold,
        detail: "log scanner failed to start; report this bug".to_string(),
        counts: BTreeMap::new(),
    };
    Audit {
        overall: Verdict::Hold,
        g1: hold(),
        g2: hold(),
        g3: hold(),
        g4: hold(),
        item5: hold(),
        parity: hold(),
        findings: Vec::new(),
        readbacks: 0,
    }
}

/// Run the full audit: five evidence gates, the console parity gate, findings
/// and the readback count, all from the two pass logs and run facts.
pub fn audit(input: &Input) -> Audit {
    let Some(r) = res() else {
        return held_receipt();
    };
    let cold = strip_ansi(input.cold_log);
    let measured = strip_ansi(input.measured_log);
    let combined = if cold.is_empty() {
        measured.clone()
    } else {
        format!("{cold}\n{measured}")
    };
    let cold_present = !cold.trim().is_empty();
    let cold_text: &str = if cold_present { &cold } else { &measured };
    let scope = if cold_present { "warmup-6zone" } else { "measured-6zone" };
    let measured_from = if cold_present { cold.len() + 1 } else { 0 };

    let li = LineIndex::new(&combined);
    let cold_li = LineIndex::new(cold_text);
    let m_li = LineIndex::new(&measured);

    let masked = mask_harmless(r, &combined, &li);

    let mut readbacks = 0usize;
    let mut last_body_start = None;
    scan_marks(&r.readback, &combined, &li, |_, m| {
        readbacks += 1;
        last_body_start = Some(m.end());
    });

    let mut readings: Vec<(usize, f64)> = Vec::new();
    scan_caps(&r.readings, &masked, &li, |line, caps| {
        if let Some(v) = cap_f64(caps, 1) {
            readings.push((line, v));
        }
    });
    let mut cold_readings: Vec<(usize, f64)> = Vec::new();
    scan_caps(&r.readings, cold_text, &cold_li, |line, caps| {
        if let Some(v) = cap_f64(caps, 1) {
            cold_readings.push((line, v));
        }
    });

    // Console parity: the game ran as the chosen console, in both passes, and its last readback has the
    // expected values.
    let mut findings: Vec<Finding> = Vec::new();
    let other = other_console(&combined, input.console);
    if let Some(name) = &other {
        findings.push(Finding {
            what: format!("the game ran as {name}, not as {}", input.console),
            evidence: format!("console {name}"),
        });
    }
    let mut wrong = 0usize;
    let mut missing_keys: Vec<&str> = Vec::new();
    if readbacks > 0 && !input.expect.is_empty() {
        let body = combined
            .get(last_body_start.unwrap_or(combined.len())..)
            .and_then(|rest| rest.lines().next())
            .unwrap_or("");
        let kv = readback_values(body);
        for (key, expected) in input.expect {
            let k = key.to_lowercase();
            let actual = kv.get(&k).or_else(|| alias_of(&k).and_then(|a| kv.get(a)));
            match actual {
                None => missing_keys.push(key),
                Some(a) => {
                    if !value_ok(key, expected, a, input.fps_cap) {
                        wrong += 1;
                        findings.push(Finding {
                            what: format!("{key}: want {expected}, got {a}"),
                            evidence: snip(a),
                        });
                    }
                }
            }
        }
    }

    let cuts = eval_cuts(r, input.cuts, &masked, &li, &readings);
    findings.extend(cuts.findings);

    // Like the kits: an option the build does not have is listed, not held
    // against it. A readback with none of the expected options proves nothing.
    let missingv = missing_keys.len();
    let unverified = readbacks == 0 || (missingv > 0 && missingv == input.expect.len());
    let parity_problems: Vec<String> = findings.iter().map(|f| f.what.clone()).collect();
    if missingv > 0 {
        findings.push(Finding {
            what: format!("{missingv} options are not in the readback, so the game keeps its own values for them"),
            evidence: missing_keys.join(", "),
        });
    }

    // Shortcut draw evidence: kit rule, findings not a G1 fail.
    let per_frame_max = readings
        .iter()
        .fold(0.0f64, |acc, &(_, v)| if v > acc { v } else { acc });
    let per_frame_mean = if readings.is_empty() {
        0.0
    } else {
        readings.iter().map(|&(_, v)| v).sum::<f64>() / readings.len() as f64
    };
    let mut dropped_shortcut = 0.0f64;
    scan_caps(&r.dropped_plain, &combined, &li, |_, caps| {
        if let Some(v) = cap_f64(caps, 1) {
            if v > dropped_shortcut {
                dropped_shortcut = v;
            }
        }
    });
    let mut draws_skipped_all = 0usize;
    let mut lastl = usize::MAX;
    scan_marks(&r.draws_skipped, &combined, &li, |line, _| {
        if line != lastl {
            draws_skipped_all += 1;
            lastl = line;
        }
    });
    let mut reasons: Vec<String> = Vec::new();
    if per_frame_max >= 0.05 {
        reasons.push(format!(
            "dropped per frame max {per_frame_max:.2} over {} readings",
            readings.len()
        ));
    }
    if dropped_shortcut > 0.0 {
        reasons.push(format!("dropped counter max {dropped_shortcut:.0}"));
    }
    if draws_skipped_all > 0 {
        reasons.push(format!("{draws_skipped_all} draws skipped while their pipeline is made"));
    }
    if cuts.draw_cut {
        reasons.push("a draw cut fired".to_string());
    }
    let drop_found = !reasons.is_empty();

    let g1 = gate_g1(r, cold_text, &cold_li, scope, input.cold_cache_wiped, &cold_readings);
    let g2 = gate_g2(r, &combined, &li, measured_from);
    let g3 = gate_g3(r, &measured, &m_li, input.frames, input.completed);
    let g4 = gate_g4(r, &combined, &li);
    let item5 = gate_item5(r, &combined, &li, input.frame_generation_off, input.frames);

    let mut pstatus = if other.is_some() || wrong > 0 || cuts.fired > 0 {
        GateStatus::Fail
    } else if unverified {
        GateStatus::Hold
    } else {
        GateStatus::Pass
    };
    if !cuts.bad.is_empty() && pstatus == GateStatus::Pass {
        pstatus = GateStatus::Hold;
    }
    let mut pdetail = if pstatus == GateStatus::Fail {
        parity_problems.join("; ")
    } else if unverified {
        "no usable readback in either log; console values unverified".to_string()
    } else {
        format!("console values held; readback_count={readbacks}, options the build does not have={missingv}")
    };
    if cuts.downscale {
        pdetail.push_str("; downscale detected");
    }
    if cuts.shader_replacement {
        pdetail.push_str("; shader replacement detected");
    }
    if drop_found {
        pdetail.push_str("; shortcut draw evidence: ");
        pdetail.push_str(&reasons.join(", "));
    }
    for b in &cuts.bad {
        pdetail.push_str("; ");
        pdetail.push_str(b);
    }
    let mut parity = Gate {
        status: pstatus,
        detail: pdetail,
        counts: BTreeMap::new(),
    };
    parity.put("readback_count", readbacks as f64);
    parity.put("readback_wrong", wrong as f64);
    parity.put("console_wrong", if other.is_some() { 1.0 } else { 0.0 });
    parity.put("readback_missing", missingv as f64);
    parity.put("cuts_fired", cuts.fired as f64);
    parity.put("cut_matches", cuts.matches as f64);
    parity.put("downscale_detected", if cuts.downscale { 1.0 } else { 0.0 });
    parity.put(
        "shader_replacement_detected",
        if cuts.shader_replacement { 1.0 } else { 0.0 },
    );
    parity.put("dropped_per_frame_max", per_frame_max);
    parity.put("dropped_per_frame_mean", per_frame_mean);
    parity.put("dropped_max", dropped_shortcut);
    parity.put("draws_skipped_while_pipeline_made", draws_skipped_all as f64);
    parity.put("shortcut_draw_evidence", if drop_found { 1.0 } else { 0.0 });

    let any_fail = [
        g1.status,
        g2.status,
        g3.status,
        g4.status,
        item5.status,
        parity.status,
    ]
    .contains(&GateStatus::Fail);
    let any_hold = [
        g1.status,
        g2.status,
        g3.status,
        g4.status,
        item5.status,
        parity.status,
    ]
    .contains(&GateStatus::Hold);
    let overall = if any_fail || !input.completed {
        Verdict::Reject
    } else if any_hold {
        Verdict::Hold
    } else {
        Verdict::Pass
    };
    Audit {
        overall,
        g1,
        g2,
        g3,
        g4,
        item5,
        parity,
        findings,
        readbacks,
    }
}

fn num_json(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        Value::from(v as i64)
    } else {
        Value::from(v)
    }
}

fn gate_json(g: &Gate) -> Value {
    let mut m = Map::new();
    for (k, v) in &g.counts {
        m.insert(k.clone(), num_json(*v));
    }
    json!({
        "status": g.status.as_str(),
        "detail": g.detail,
        "counts": Value::Object(m),
    })
}

impl Audit {
    /// The run can be looked at, but not compared or published: PASS becomes HOLD, with the reason.
    pub fn hold(&mut self, reason: &str) {
        if self.parity.status == GateStatus::Pass {
            self.parity.status = GateStatus::Hold;
        }
        self.parity.detail = format!("{reason}; {}", self.parity.detail);
        if self.overall == Verdict::Pass {
            self.overall = Verdict::Hold;
        }
    }

    /// Render the `activity/gate-receipt` v1 shape. A run status other than
    /// COMPLETED (empty or UNKNOWN means "not reported") turns the overall
    /// verdict into REJECT.
    pub fn to_json(&self, run_dir: &str, generated_utc: &str, run_status: &str) -> Value {
        let status = if run_status.trim().is_empty() {
            "UNKNOWN"
        } else {
            run_status
        };
        let status_known = status != "UNKNOWN";
        let not_completed = status_known && !status.eq_ignore_ascii_case("COMPLETED");
        let overall = if self.overall == Verdict::Reject || not_completed {
            "REJECT"
        } else {
            self.overall.as_str()
        };
        let manual_review = self.g2.status == GateStatus::Hold
            || self.g4.status == GateStatus::Hold
            || self.item5.status == GateStatus::Hold;
        let findings: Vec<Value> = self
            .findings
            .iter()
            .map(|f| json!({ "what": f.what, "evidence": f.evidence }))
            .collect();
        json!({
            "schema": "activity/gate-receipt",
            "schemaVersion": 1,
            "protocol": "meridian-freecam-2pass",
            "generatedUtc": generated_utc,
            "runDir": run_dir,
            "overall": overall,
            "runStatus": status,
            "gates": {
                "G1": gate_json(&self.g1),
                "G2": gate_json(&self.g2),
                "G3": gate_json(&self.g3),
                "G4": gate_json(&self.g4),
                "Item5": gate_json(&self.item5),
            },
            "parity": {
                "status": self.parity.status.as_str(),
                "detail": self.parity.detail,
            },
            "manualReviewRequired": manual_review,
            "findings": findings,
            "readbackCount": self.readbacks,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const COLD_OK: &str = "cold cache wipe complete\n\
947 pipelines being made\n\
not_ready_skips=0 (since start 0)\n\
draws_and_dispatches_not_run=0\n\
60 fps, 16.6 ms/frame, 120 draws/frame; dropped per frame: 0 without a host pipeline (2 being made), 12 indirect executions\n";

    const MEASURED_OK: &str = "pass 2 measured\n\
RT: 10s refused=0 instance_misses=0 skipped total=0 why_sum=0 geom=0/0 remap_active_miss=0 lru_evicted=0\n\
structures_mb=1212.75\n\
waits_passed_unmet=0 forced_submissions=0 presents_waited_unmet=0\n\
INFO queues: waits a present passed unmet per frame: fence 0.00, memory value 0.00\n\
loops_stopped=0 loop_abort=0 loop_limit_hit=0 loop_limit=0 mesh_yz_ignored=0 indirect_dropped=0\n\
DispatchMesh (X): 54000\n\
ExecuteIndirect (X): 12000\n\
readback #1: frame_rate=60\n\
run complete\n";

    const CUTS_JSON: &str = r#"{"cuts":[
{"pattern":"kept mip levels: no more than","what":"texture levels capped"},
{"pattern":"RT_FAST_BUILD active","what":"fast (lower quality) ray tracing builds"},
{"pattern":"dropped without a wait","what":"pipelines dropped while compiling (missing draws)"},
{"pattern":"draws skipped while their pipeline is made","what":"draws skipped while their pipeline is made (missing draws)"},
{"pattern":"LEAVE_OUT|left out of","what":"shaders or draws left out"},
{"pattern":"strips|vignette .*off|no (dof|lens flare)|vignette left out|screen effects left out.*=false","what":"post effects removed"},
{"pattern":"object detail distance put back to (?!1\\b|1\\.0)","what":"distance (LOD) held below the game's"},
{"pattern":"texture detail.*(1|2) levels? down","what":"texture detail lowered"},
{"pattern":"(fast.?float|half precision)[^=\\n]*\\b(on|live|active)\\b","what":"shader precision lowered"},
{"pattern":"dropped per frame: (0\\.[1-9]|[1-9][0-9.]*) without a host pipeline","what":"draws dropped while their pipeline is missing"},
{"pattern":"stream loads refused [1-9][0-9]* for the title's budget","what":"texture streaming held back by a budget"},
{"pattern":"native 16-bit[^\\n]*asked(\\W|[0-9]+m)*true|\\b[A-Z0-9]+_((HOST_)?NATIVE_F|NATIVE_FP|FP)16=([1-9]|(on|true|yes)\\b)|\\b([A-Z0-9]+_)?FAST_MATH[ \\t]*=[ \\t]*([1-9]|(all|on|true|yes)\\b)|SHADER_OPT=[1-9]","what":"shader math lowered (16-bit / fast options)"}
]}"#;

    fn empty_expect() -> &'static BTreeMap<String, String> {
        static EMPTY: OnceLock<BTreeMap<String, String>> = OnceLock::new();
        EMPTY.get_or_init(BTreeMap::new)
    }

    fn base<'a>(cold: &'a str, measured: &'a str) -> Input<'a> {
        Input {
            cold_log: cold,
            measured_log: measured,
            console: "series-s",
            expect: empty_expect(),
            cuts: &[],
            fps_cap: 60,
            frames: 500,
            cold_cache_wiped: Some(true),
            frame_generation_off: Some(true),
            completed: true,
        }
    }

    fn expect_input<'a>(
        cold: &'a str,
        measured: &'a str,
        expect: &'a BTreeMap<String, String>,
    ) -> Input<'a> {
        Input {
            expect,
            ..base(cold, measured)
        }
    }

    fn cuts_input<'a>(cold: &'a str, measured: &'a str, cuts: &'a [Cut]) -> Input<'a> {
        Input { cuts, ..base(cold, measured) }
    }

    fn kit_cuts() -> Vec<Cut> {
        let v: Value = serde_json::from_str(CUTS_JSON).unwrap();
        parse_cuts(&v)
    }

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dora-audit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn utf16le(s: &str) -> Vec<u8> {
        let mut v = vec![0xFF, 0xFE];
        for u in s.encode_utf16() {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v
    }

    #[test]
    fn strings_for_statuses_and_verdicts() {
        assert_eq!(GateStatus::Pass.as_str(), "PASS");
        assert_eq!(GateStatus::Hold.as_str(), "HOLD");
        assert_eq!(GateStatus::Fail.as_str(), "FAIL");
        assert_eq!(Verdict::Pass.as_str(), "PASS");
        assert_eq!(Verdict::Hold.as_str(), "HOLD");
        assert_eq!(Verdict::Reject.as_str(), "REJECT");
    }

    #[test]
    fn strip_ansi_removes_every_escape_family() {
        assert_eq!(strip_ansi("\u{1b}[31mred\u{1b}[0m"), "red");
        assert_eq!(strip_ansi("a\u{1b}[38;5;196mb\u{1b}[0 mc"), "abc");
        assert_eq!(strip_ansi("\u{1b}]0;window title\u{07}text"), "text");
        assert_eq!(strip_ansi("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\"), "link");
        assert_eq!(strip_ansi("x\u{1b}My"), "xy");
    }

    #[test]
    fn strip_ansi_keeps_plain_text() {
        assert_eq!(strip_ansi("plain text\nstays the same 100%"), "plain text\nstays the same 100%");
    }

    #[test]
    fn parse_expect_trims_comments_and_bom() {
        let text = "\u{feff}# a comment\n; another comment\n\n  frame_rate = 60  \nsync_interval=1\nnoequals\n=novalue\n";
        let map = parse_expect(text);
        assert_eq!(map.len(), 2);
        assert_eq!(map["frame_rate"], "60");
        assert_eq!(map["sync_interval"], "1");
    }

    #[test]
    fn parse_cuts_reads_all_kit_rows() {
        let v: Value = serde_json::from_str(CUTS_JSON).unwrap();
        let cuts = parse_cuts(&v);
        assert_eq!(cuts.len(), 12);
        assert_eq!(cuts[0].pattern, "kept mip levels: no more than");
        assert_eq!(cuts[0].what, "texture levels capped");
        assert_eq!(cuts[6].pattern, "object detail distance put back to (?!1\\b|1\\.0)");
        assert_eq!(cuts[6].what, "distance (LOD) held below the game's");
        assert_eq!(cuts[11].what, "shader math lowered (16-bit / fast options)");
    }

    #[test]
    fn parse_cuts_skips_rows_without_a_pattern() {
        let v: Value = serde_json::from_str(
            r#"{"cuts":[{"what":"no pattern"},{"pattern":"","what":"empty"},{"pattern":"ok","what":"third"}]}"#,
        )
        .unwrap();
        let cuts = parse_cuts(&v);
        assert_eq!(cuts.len(), 1);
        assert_eq!(cuts[0].pattern, "ok");
        let empty = parse_cuts(&json!({}));
        assert!(empty.is_empty());
    }

    #[test]
    fn read_log_tail_small_file_is_returned_whole() {
        let dir = temp_root("tail-whole");
        let path = dir.join("a.log");
        std::fs::write(&path, b"alpha\nbeta\n").unwrap();
        let got = read_log_tail(&path, 1024).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, "alpha\nbeta\n");
    }

    #[test]
    fn read_log_tail_truncated_starts_at_a_line_start() {
        let dir = temp_root("tail-cut");
        let path = dir.join("a.log");
        std::fs::write(&path, b"aaaa\nbbbb\ncccc\ndddd\n").unwrap();
        let got = read_log_tail(&path, 10).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, "dddd\n");
    }

    #[test]
    fn read_log_tail_decodes_utf16_with_bom() {
        let dir = temp_root("tail-u16");
        let path = dir.join("a.log");
        std::fs::write(&path, utf16le("11\n22\n33\n44\n")).unwrap();
        let got = read_log_tail(&path, 100).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, "11\n22\n33\n44\n");
    }

    #[test]
    fn read_log_tail_utf16_truncation_stays_even() {
        let dir = temp_root("tail-u16cut");
        let path = dir.join("a.log");
        std::fs::write(&path, utf16le("11\n22\n33\n44\n")).unwrap();
        // 26 bytes total; asking for 9 puts the cut at 17, which backs up to 16.
        let got = read_log_tail(&path, 9).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, "44\n");
    }

    #[test]
    fn read_log_tail_strips_utf8_bom_and_keeps_lossy() {
        let dir = temp_root("tail-u8");
        let with_bom = dir.join("bom.log");
        let mut bom_bytes = vec![0xEF, 0xBB, 0xBF];
        bom_bytes.extend_from_slice(b"hello world\n");
        std::fs::write(&with_bom, &bom_bytes).unwrap();
        let got_bom = read_log_tail(&with_bom, 100).unwrap();
        let broken = dir.join("bad.log");
        std::fs::write(&broken, b"ok\xffline\n").unwrap();
        let got_bad = read_log_tail(&broken, 100).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got_bom, "hello world\n");
        assert_eq!(got_bad, "ok\u{fffd}line\n");
    }

    #[test]
    fn classify_crash_names_explicit_gpu_error_tokens() {
        let c = classify_crash("the call failed with DXGI_ERROR_DEVICE_REMOVED", None);
        assert!(c.is_some());
        let c = c.unwrap();
        assert_eq!(c.code, "gpu_device_lost");
        assert!(c.title.contains("DXGI_ERROR_DEVICE_REMOVED"));
        assert_eq!(classify_crash("VK_ERROR_DEVICE_LOST", None).unwrap().code, "gpu_device_lost");
        let hint = "[advisor] NVIDIA shader heap is at default 512 MiB (can cause 0x887A0005 Device Lost crashes).\n";
        assert!(classify_crash(hint, None).is_none());
        assert_eq!(classify_crash(&format!("{hint}present failed: 0x887A0006"), None).unwrap().code, "gpu_device_hung");
        // Builds print these during a normal start: they do not name a crash.
        for normal in ["DXGI_ERROR_NOT_FOUND", "DXGI_ERROR_UNSUPPORTED", "VK_ERROR_OUT_OF_DATE_KHR"] {
            assert!(classify_crash(normal, None).is_none(), "{normal}");
        }
    }

    #[test]
    fn classify_crash_names_gpu_hex_codes_from_the_log() {
        assert_eq!(
            classify_crash("device hung, hr = 0x887A0006", None).unwrap().code,
            "gpu_device_hung"
        );
        assert_eq!(
            classify_crash("device removed, hr = 0x887A0005", None).unwrap().code,
            "gpu_device_removed"
        );
        assert_eq!(
            classify_crash("device reset, hr = 0x887A0007", None).unwrap().code,
            "gpu_device_reset"
        );
    }

    #[test]
    fn classify_crash_matches_hex_exit_codes() {
        let hung = classify_crash("", Some(-2005270522)).unwrap();
        assert_eq!(hung.code, "gpu_device_hung");
        assert_eq!(classify_crash("present failed: DXGI_ERROR_DEVICE_HUNG", None).unwrap().code, "gpu_device_hung");
        assert_eq!(format!("{}. {}", hung.title, hung.advice), "GPU stopped responding (0x887A0006 / DXGI_ERROR_DEVICE_HUNG). \
            Check run.json exit code, lower console preset/cap, close background GPU apps, or reset any GPU overclock/undervolt.");
        assert_eq!(classify_crash("", Some(-2005270523)).unwrap().code, "gpu_device_removed");
        assert_eq!(classify_crash("", Some(-2005270521)).unwrap().code, "gpu_device_reset");
        let c = classify_crash("", Some(-1073741819)).unwrap();
        assert_eq!(c.code, "access_violation");
        assert!(c.title.contains("0xC0000005"));
    }

    #[test]
    fn classify_crash_names_oom_and_shader_compile() {
        assert_eq!(
            classify_crash("the pass ran out of memory", None).unwrap().code,
            "out_of_memory"
        );
        assert_eq!(
            classify_crash("allocator raised std::bad_alloc", None).unwrap().code,
            "out_of_memory"
        );
        let c = classify_crash("shader compile pass FAIL at main_ps", None).unwrap();
        assert_eq!(c.code, "shader_compile_failure");
        assert!(!c.advice.is_empty());
    }

    #[test]
    fn classify_crash_reports_other_exits_and_stays_quiet_when_clean() {
        let c = classify_crash("game window closed early", Some(5)).unwrap();
        assert_eq!(c.code, "process_exit");
        assert!(c.title.contains("0x00000005"));
        assert!(classify_crash("all done", Some(0)).is_none());
        assert!(classify_crash("", None).is_none());
    }

    #[test]
    fn happy_path_all_gates_pass() {
        let a = audit(&base(COLD_OK, MEASURED_OK));
        assert_eq!(a.overall, Verdict::Pass);
        assert_eq!(a.g1.status, GateStatus::Pass);
        assert!(a.g1.detail.contains("warmup-6zone"));
        assert!(a.g1.detail.contains("being_made_max=947"));
        assert_eq!(a.g2.status, GateStatus::Pass);
        assert!(a.g2.detail.contains("rt_10s_lines=1"));
        assert!(a.g2.detail.contains("max_rt_mem=1212.75 MiB"));
        assert_eq!(a.g3.status, GateStatus::Pass);
        assert!(a.g3.detail.contains("measured_frames=500"));
        assert_eq!(a.g4.status, GateStatus::Pass);
        assert!(a.g4.detail.contains("DispatchMesh=54000"));
        assert!(a.g4.detail.contains("ExecuteIndirect=12000"));
        assert_eq!(a.item5.status, GateStatus::Pass);
        assert_eq!(a.parity.status, GateStatus::Pass);
        assert!(a.parity.detail.contains("console values held"));
        assert_eq!(a.readbacks, 1);
        assert!(a.findings.is_empty());
    }

    #[test]
    fn g1_fails_on_not_ready_skips() {
        let cold = format!("{COLD_OK}not_ready_skips=5\n");
        let a = audit(&base(&cold, MEASURED_OK));
        assert_eq!(a.g1.status, GateStatus::Fail);
        assert!(a.g1.detail.contains("not_ready_skips_max=5"));
        assert_eq!(a.overall, Verdict::Reject);
    }

    #[test]
    fn g1_fails_on_since_start_variants() {
        let cold = format!("{COLD_OK}not_ready_skips=0 (since start 4)\n");
        let a = audit(&base(&cold, MEASURED_OK));
        assert_eq!(a.g1.status, GateStatus::Fail);
        assert!(a.g1.detail.contains("since start=4"));
        let cold = format!("{COLD_OK}not_ready_skips (since start 2)\n");
        let a = audit(&base(&cold, MEASURED_OK));
        assert_eq!(a.g1.status, GateStatus::Fail);
        assert!(a.g1.detail.contains("since start=2"));
    }

    #[test]
    fn g1_fails_on_draws_and_dispatches_not_run() {
        for (extra, want) in [
            ("draws_and_dispatches_not_run=3\n", "3"),
            ("draws and dispatches not run: 7\n", "7"),
            ("7 draws and dispatches not run\n", "7"),
        ] {
            let cold = format!("{COLD_OK}{extra}");
            let a = audit(&base(&cold, MEASURED_OK));
            assert_eq!(a.g1.status, GateStatus::Fail, "line was {extra:?}");
            assert!(
                a.g1.detail.contains(&format!("draws_and_dispatches_not_run={want}")),
                "detail was {}",
                a.g1.detail
            );
        }
    }

    #[test]
    fn g1_fails_on_skip_warning_lines() {
        for line in [
            "dropped without a wait for the frame",
            "host pipeline wait timeout on build 12",
            "wait budget for the pipeline exceeded",
            "automatically skipped the pipeline rebuild",
            "XBOX_LEAVE_OUT=1 for this zone",
            "host pipeline refused the build again",
        ] {
            let cold = format!("{COLD_OK}{line}\n");
            let a = audit(&base(&cold, MEASURED_OK));
            assert_eq!(a.g1.status, GateStatus::Fail, "line was {line:?}");
            assert!(a.g1.detail.contains("skip warning"));
        }
    }

    #[test]
    fn g1_holds_without_any_receipt() {
        let a = audit(&base("", ""));
        assert_eq!(a.g1.status, GateStatus::Hold);
        assert!(a.g1.detail.contains("measured-6zone"));
        assert!(a.g1.detail.contains("no G1 counter receipt"));
        assert_eq!(a.overall, Verdict::Hold);
    }

    #[test]
    fn g1_holds_when_the_cold_wipe_is_not_confirmed() {
        let mut inp = base(COLD_OK, MEASURED_OK);
        inp.cold_cache_wiped = None;
        let a = audit(&inp);
        assert_eq!(a.g1.status, GateStatus::Hold);
        assert!(a.g1.detail.contains("was not reported"));
        inp.cold_cache_wiped = Some(false);
        let a = audit(&inp);
        assert_eq!(a.g1.status, GateStatus::Hold);
        assert!(a.g1.detail.contains("was skipped or unavailable"));
    }

    #[test]
    fn g1_holds_when_the_cold_window_was_not_observed() {
        let cold = "cold cache wipe complete\nnot_ready_skips=0 (since start 0)\ndraws_and_dispatches_not_run=0\n60 fps\n";
        let a = audit(&base(cold, MEASURED_OK));
        assert_eq!(a.g1.status, GateStatus::Hold);
        assert!(a.g1.detail.contains("cold window not observed"));
    }

    #[test]
    fn g1_records_dropped_without_failing() {
        // A plain dropped counter never flips G1, but parity records it as evidence.
        let cold = format!("{COLD_OK}dropped = 7\n");
        let a = audit(&base(&cold, MEASURED_OK));
        assert_eq!(a.g1.status, GateStatus::Pass);
        assert_eq!(a.g1.counts["dropped"], 7.0);
        assert_eq!(a.parity.counts["dropped_max"], 7.0);
        assert!(a.parity.detail.contains("dropped counter max 7"));
        // "pipelines being made ... dropped" does not even reach the gate count,
        // while parity still carries it as shortcut evidence.
        let cold = format!("{COLD_OK}pipelines being made: 947, dropped = 7\n");
        let a = audit(&base(&cold, MEASURED_OK));
        assert_eq!(a.g1.status, GateStatus::Pass);
        assert_eq!(a.g1.counts["dropped"], 0.0);
        assert_eq!(a.parity.counts["dropped_max"], 7.0);
        // Words such as "cardmem" on the line hide no counter.
        let cold = format!("{COLD_OK}cardmem: dropped = 9\n");
        let a = audit(&base(&cold, MEASURED_OK));
        assert_eq!(a.g1.counts["dropped"], 9.0);
        assert_eq!(a.parity.counts["dropped_max"], 9.0);
    }

    #[test]
    fn g2_passes_on_zero_counters() {
        let a = audit(&base(COLD_OK, MEASURED_OK));
        assert_eq!(a.g2.status, GateStatus::Pass);
        assert_eq!(a.g2.counts["rt10sLines"], 1.0);
        assert_eq!(a.g2.counts["missingCounters"], 0.0);
    }

    #[test]
    fn g2_fails_on_each_violation() {
        let cases = [
            ("RT: 10s refused=2", "refused=2"),
            ("RT: 10s instance_misses=3", "instance_misses=3"),
            ("RT: 10s skipped total=4", "skipped_total=4"),
            ("RT: 10s why_sum=5", "why_sum=5"),
            ("RT: 10s geom=0/12", "geom=12"),
            ("RT: 10s remap_active_miss=1", "remap_active_miss=1"),
            ("RT: 10s lru_evicted=2", "lru_evicted=2"),
            ("RT: 10s dispatches_dropped_not_ready=1", "dispatches_dropped_not_ready=1"),
            ("RT: 10s title_failed_allocations=2", "title_failed_allocations=2"),
            ("RT: 10s updates_without_source=1", "updates_without_source=1"),
            ("RT: 10s copies_without_source=2", "copies_without_source=2"),
        ];
        for (extra, token) in cases {
            let m = format!("{MEASURED_OK}{extra}\n");
            let a = audit(&base(COLD_OK, &m));
            assert_eq!(a.g2.status, GateStatus::Fail, "extra was {extra:?}");
            assert!(a.g2.detail.contains(token), "detail was {}", a.g2.detail);
        }
    }

    #[test]
    fn g2_counts_refused_whatever_else_the_line_says() {
        for line in ["cardmem: refused=12", "canonical root signatures: refused=12", "card memory summary, shader replace, refused=12"] {
            let a = audit(&base(COLD_OK, &format!("{MEASURED_OK}{line}\n")));
            assert_eq!(a.g2.status, GateStatus::Fail, "line was {line:?}");
            assert!(a.g2.detail.contains("refused=12"), "detail was {}", a.g2.detail);
        }
        let a = audit(&base(COLD_OK, &format!("{MEASURED_OK}refused=none\n")));
        assert_eq!((a.g2.status, a.g2.counts["refused"]), (GateStatus::Pass, 0.0));
    }

    #[test]
    fn g2_holds_without_rt_telemetry() {
        let a = audit(&base(COLD_OK, "pass 2 measured\nqueues busy\n"));
        assert_eq!(a.g2.status, GateStatus::Hold);
        assert!(a.g2.detail.contains("no RT: 10s telemetry lines"));
    }

    #[test]
    fn g2_holds_on_missing_counters() {
        let m = "RT: 10s refused=0 instance_misses=0 skipped total=0 why_sum=0 geom=0/0 remap_active_miss=0\n";
        let a = audit(&base(COLD_OK, m));
        assert_eq!(a.g2.status, GateStatus::Hold);
        assert!(a.g2.detail.contains("missing counters"));
        assert!(a.g2.detail.contains("lru_evicted"));
        assert!(a.g2.detail.contains("live_rt_memory"));
    }

    #[test]
    fn g2_holds_on_zero_rt_memory() {
        let m = MEASURED_OK.replace("1212.75", "0");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g2.status, GateStatus::Hold);
        assert!(a.g2.detail.contains("live RT memory <= 0"));
    }

    #[test]
    fn g2_asks_every_build_for_the_same_counters() {
        let m = "RT: 10s instance_misses=0\n\
dispatches_dropped_not_ready=0 title_failed_allocations=0 updates_without_source=0 copies_without_source=0\n\
structures_mb=800.5\n";
        let a = audit(&base(COLD_OK, m));
        assert_eq!(a.g2.status, GateStatus::Hold, "detail was {}", a.g2.detail);
        assert!(a.g2.detail.contains("missing counters"), "detail was {}", a.g2.detail);
    }

    #[test]
    fn g2_prefers_measured_pass_memory() {
        let cold = format!("{COLD_OK}structures_mb=2000\n");
        let a = audit(&base(&cold, MEASURED_OK));
        assert_eq!(a.g2.status, GateStatus::Pass);
        assert_eq!(a.g2.counts["rtMemoryMaxMb"], 1212.75);
    }

    #[test]
    fn g3_passes_with_an_info_rate_line() {
        let a = audit(&base(COLD_OK, MEASURED_OK));
        assert_eq!(a.g3.status, GateStatus::Pass, "detail was {}", a.g3.detail);
        assert_eq!(a.g3.counts["wait_rate_warnings"], 0.0);
    }

    #[test]
    fn g3_fails_on_integer_counters() {
        let cases = [
            ("waits_passed_unmet=0 ", "waits_passed_unmet=3 ", "waits_passed_unmet=3"),
            ("forced_submissions=0", "forced_submissions=2", "forced_submissions=2"),
            ("presents_waited_unmet=0", "presents_waited_unmet=1", "presents_waited_unmet=1"),
        ];
        for (from, to, token) in cases {
            let m = MEASURED_OK.replace(from, to);
            let a = audit(&base(COLD_OK, &m));
            assert_eq!(a.g3.status, GateStatus::Fail, "wanted {from:?} -> {to:?}");
            assert!(a.g3.detail.contains(token), "detail was {}", a.g3.detail);
        }
    }

    #[test]
    fn g3_decimal_counters_supply_no_evidence() {
        let m = MEASURED_OK.replace("waits_passed_unmet=0 ", "waits_passed_unmet=0.5 ");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g3.status, GateStatus::Hold, "detail was {}", a.g3.detail);
        assert!(a.g3.detail.contains("missing counters"));
        assert_eq!(a.g3.counts["waits_passed_unmet"], 0.0);
    }

    #[test]
    fn g3_fails_on_bypass_lines() {
        let m = format!("{MEASURED_OK}held submission runs anyway for frame 9\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g3.status, GateStatus::Fail);
        assert!(a.g3.detail.contains("present bypass warning"));
    }

    #[test]
    fn g3_fails_on_warn_or_nonzero_rate_lines() {
        let m = format!("{MEASURED_OK}WARN queues: waits a present passed unmet per frame: fence 0.00, memory value 0.00\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g3.status, GateStatus::Fail);
        assert!(a.g3.detail.contains("unmet wait rate warning"));
        let m = format!("{MEASURED_OK}INFO queues: waits a present passed unmet per frame: fence 0.03, memory value 0.00\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g3.status, GateStatus::Fail, "detail was {}", a.g3.detail);
        assert!(a.g3.detail.contains("unmet wait rate warning"));
    }

    #[test]
    fn g3_holds_when_the_pass_was_incomplete() {
        let mut inp = base(COLD_OK, MEASURED_OK);
        inp.completed = false;
        let a = audit(&inp);
        assert_eq!(a.g3.status, GateStatus::Hold);
        assert!(a.g3.detail.contains("no complete measured frames"));
        let mut inp = base(COLD_OK, MEASURED_OK);
        inp.frames = 1;
        let a = audit(&inp);
        assert_eq!(a.g3.status, GateStatus::Hold);
    }

    #[test]
    fn g4_fails_on_loop_mesh_and_indirect_counters() {
        let cases = [
            ("loops_stopped=0", "loops_stopped=1", "loops_stopped=1"),
            ("loop_limit=0 mesh", "loop_limit=8 mesh", "loop limit must be 0"),
            ("mesh_yz_ignored=0", "mesh_yz_ignored=2", "mesh_yz_ignored=2"),
            ("indirect_dropped=0", "indirect_dropped=3", "indirect_dropped=3"),
        ];
        for (from, to, token) in cases {
            let m = MEASURED_OK.replace(from, to);
            let a = audit(&base(COLD_OK, &m));
            assert_eq!(a.g4.status, GateStatus::Fail, "wanted {from:?} -> {to:?}");
            assert!(a.g4.detail.contains(token), "detail was {}", a.g4.detail);
        }
        let m = format!("{MEASURED_OK}DEFAULT_LOOP_LIMIT=4\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g4.status, GateStatus::Fail);
        assert!(a.g4.detail.contains("loop limit must be 0"));
    }

    #[test]
    fn g4_adjacent_indirect_drops_fail_but_stats_lines_do_not() {
        let a = audit(&base(COLD_OK, MEASURED_OK));
        assert_eq!(a.g4.status, GateStatus::Pass);
        let m = format!("{MEASURED_OK}dropped per frame: 5 indirect executions\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g4.status, GateStatus::Fail, "detail was {}", a.g4.detail);
        assert!(a.g4.detail.contains("indirect executions"));
    }

    #[test]
    fn g4_holds_when_a_mesh_sum_is_missing() {
        let m = MEASURED_OK.replace("DispatchMesh (X): 54000\n", "");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g4.status, GateStatus::Hold);
        assert!(a.g4.detail.contains("must be non-zero"));
        let a = audit(&base(COLD_OK, "pass 2 measured\nqueues busy\n"));
        assert_eq!(a.g4.status, GateStatus::Hold);
        assert!(a.g4.detail.contains("no G4 counter receipt"));
    }

    #[test]
    fn g4_word_boundaries_stop_false_counters() {
        let m = format!("{MEASURED_OK}xindirect_dropped=9 xloops_stopped=9\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g4.status, GateStatus::Pass, "detail was {}", a.g4.detail);
        assert_eq!(a.g4.counts["indirect_dropped"], 0.0);
    }

    #[test]
    fn item5_passes_on_frame_generation_off() {
        let a = audit(&base(COLD_OK, MEASURED_OK));
        assert_eq!(a.item5.status, GateStatus::Pass);
        assert!(a.item5.detail.contains("fg_enabled=false confirmed"));
    }

    #[test]
    fn item5_fails_on_frame_generation_markers() {
        for extra in ["fg_enabled=true\n", "DLSS_FRAME_GENERATION=on\n", "POST_REARM_GRACE seen\n"] {
            let m = format!("{MEASURED_OK}{extra}");
            let a = audit(&base(COLD_OK, &m));
            assert_eq!(a.item5.status, GateStatus::Fail, "extra was {extra:?}");
        }
        let mut inp = base(COLD_OK, MEASURED_OK);
        inp.frame_generation_off = Some(false);
        let a = audit(&inp);
        assert_eq!(a.item5.status, GateStatus::Fail);
        assert!(a.item5.detail.contains("declared frame generation on"));
    }

    #[test]
    fn item5_ignores_a_supported_frame_generation() {
        let m = format!("{MEASURED_OK}INFO slfg: Streamline loaded (manual hooking, no downloads) framegen=true reflex=true\n");
        assert_eq!(audit(&base(COLD_OK, &m)).item5.status, GateStatus::Pass);
    }

    #[test]
    fn item5_matches_sdk_frames_within_one() {
        let m = format!("{MEASURED_OK}sdk_presented_frames=501\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.item5.status, GateStatus::Pass, "detail was {}", a.item5.detail);
        assert!(a.item5.detail.contains("matches measured frames=500"));
        let m = format!("{MEASURED_OK}sdk_presented_frames=600\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.item5.status, GateStatus::Fail);
        assert!(a.item5.detail.contains("diverges"));
        let mut inp = base(COLD_OK, &m);
        inp.frames = 0;
        let a = audit(&inp);
        assert_eq!(a.item5.status, GateStatus::Hold);
        assert!(a.item5.detail.contains("measured frames=0"));
    }

    #[test]
    fn item5_holds_without_sdk_or_confirmation() {
        let mut inp = base(COLD_OK, MEASURED_OK);
        inp.frame_generation_off = None;
        let a = audit(&inp);
        assert_eq!(a.item5.status, GateStatus::Hold);
        assert!(a.item5.detail.contains("no sdk presented-frames counter"));
    }

    #[test]
    fn parity_holds_without_readbacks() {
        let m = MEASURED_OK.replace("readback #1: frame_rate=60\n", "");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.parity.status, GateStatus::Hold);
        assert!(a.parity.detail.contains("console values unverified"));
        assert_eq!(a.readbacks, 0);
    }

    #[test]
    fn parity_fails_on_wrong_and_missing_values() {
        let m = MEASURED_OK.replace("frame_rate=60", "frame_rate=30");
        let expect = BTreeMap::from([("frame_rate".to_string(), "60".to_string())]);
        let a = audit(&expect_input(COLD_OK, &m, &expect));
        assert_eq!(a.parity.status, GateStatus::Fail);
        assert_eq!(a.parity.counts["readback_wrong"], 1.0);
        assert_eq!(a.findings.len(), 1);
        assert_eq!(a.findings[0].what, "frame_rate: want 60, got 30");

        // An option the build does not have is one note, and does not fail the check.
        let expect = BTreeMap::from([
            ("frame_rate".to_string(), "60".to_string()),
            ("grass_density".to_string(), "2".to_string()),
            ("tree_quality".to_string(), "low".to_string()),
        ]);
        let a = audit(&expect_input(COLD_OK, MEASURED_OK, &expect));
        assert_eq!(a.parity.status, GateStatus::Pass);
        assert_eq!(a.parity.counts["readback_missing"], 2.0);
        assert_eq!(a.findings.len(), 1);
        assert_eq!(a.findings[0].evidence, "grass_density, tree_quality");

        // A readback with none of the expected options proves nothing.
        let expect = BTreeMap::from([("grass_density".to_string(), "2".to_string())]);
        assert_eq!(audit(&expect_input(COLD_OK, MEASURED_OK, &expect)).parity.status, GateStatus::Hold);
    }

    #[test]
    fn readback_is_one_line_and_starts_the_line() {
        let expect = BTreeMap::from([("frame_rate".to_string(), "60".to_string())]);
        let m = MEASURED_OK.replace("run complete", "note: frame_rate=30\nsee readback #9: frame_rate=30\nrun complete");
        let a = audit(&expect_input(COLD_OK, &m, &expect));
        assert_eq!((a.parity.status, a.readbacks), (GateStatus::Pass, 1));
    }

    #[test]
    fn refused_counts_with_punctuation_after_the_number() {
        let m = MEASURED_OK.replace("refused=0 ", "(refused=3) ");
        assert_eq!(audit(&base(COLD_OK, &m)).g2.counts["refused"], 3.0);
    }

    #[test]
    fn parity_uses_the_last_readback() {
        let m = MEASURED_OK.replace(
            "readback #1: frame_rate=60",
            "readback #1: frame_rate=144\nreadback #2: frame_rate=60",
        );
        let expect = BTreeMap::from([("frame_rate".to_string(), "60".to_string())]);
        let a = audit(&expect_input(COLD_OK, &m, &expect));
        assert_eq!(a.readbacks, 2);
        assert!(a.findings.is_empty());
        assert_eq!(a.parity.status, GateStatus::Pass);
    }

    #[test]
    fn parity_fails_when_the_game_ran_as_another_console() {
        let with = |log: &str, name: &str| format!("\u{1b}[2mconsole        \u{1b}[0mXbox Series {name}\r\n{log}");
        let expect = BTreeMap::from([("frame_rate".to_string(), "60".to_string())]);
        let run = |cold: &str, measured: &str, console: &str| {
            let a = audit(&Input { console, ..expect_input(cold, measured, &expect) });
            (a.parity.status, a.overall == Verdict::Reject)
        };
        let (cold_s, s, x) = (with(COLD_OK, "S"), with(MEASURED_OK, "S"), with(MEASURED_OK, "X"));
        assert_eq!(run(&cold_s, &s, "series-s"), (GateStatus::Pass, false));
        assert_eq!(run(&cold_s, &x, "series-s"), (GateStatus::Fail, true));
        assert_eq!(run(COLD_OK, &x, "series-x"), (GateStatus::Pass, false));
        assert_eq!(run(COLD_OK, &s, "series-x"), (GateStatus::Fail, true));
        assert_eq!(run(&with(COLD_OK, "X"), &s, "series-s"), (GateStatus::Fail, true), "the warm-up counts too");
        // A build without the line is checked by its readback alone.
        assert_eq!(run(COLD_OK, MEASURED_OK, "series-s"), (GateStatus::Pass, false));
        let a = audit(&expect_input(&cold_s, &x, &expect));
        assert_eq!(a.parity.detail, "the game ran as Xbox Series X, not as series-s");
        // Other lines about a console say nothing about the one it runs as.
        assert!(other_console("profile        Series X (parity)\nthe console Xbox Series X is faster\n", "series-s").is_none());
    }

    #[test]
    fn parity_numeric_tolerance_and_special_keys() {
        // frame_rate accepts the launch cap, desired_fps the cap plus 60,
        // all within one readback. sync_interval has to be the profile's own.
        let m = MEASURED_OK.replace(
            "frame_rate=60",
            "frame_rate=60 desired_fps=60 sync_interval=1",
        );
        let expect = BTreeMap::from([
            ("frame_rate".to_string(), "144".to_string()),
            ("desired_fps".to_string(), "120".to_string()),
            ("sync_interval".to_string(), "1".to_string()),
        ]);
        let a = audit(&expect_input(COLD_OK, &m, &expect));
        assert!(a.findings.is_empty(), "first finding was {:?}", a.findings.first());
        assert_eq!(a.parity.status, GateStatus::Pass);
        for refused in ["0", "2"] {
            let wrong = m.replace("sync_interval=1", &format!("sync_interval={refused}"));
            let a = audit(&expect_input(COLD_OK, &wrong, &expect));
            assert_eq!((a.parity.status, a.findings.len()), (GateStatus::Fail, 1), "sync_interval was {refused}");
        }
    }

    #[test]
    fn parity_resolves_alias_keys() {
        let m = MEASURED_OK.replace("frame_rate=60", "tex_lod_scale_global=0.80005");
        let expect = BTreeMap::from([("texture_distance_all".to_string(), "0.8".to_string())]);
        let a = audit(&expect_input(COLD_OK, &m, &expect));
        assert!(a.findings.is_empty(), "first finding was {:?}", a.findings.first());
        assert_eq!(a.parity.status, GateStatus::Pass);
        let m = MEASURED_OK.replace("frame_rate=60", "tex_lod_scale_global=0.8002");
        let a = audit(&expect_input(COLD_OK, &m, &expect));
        assert_eq!(a.parity.status, GateStatus::Fail);
        assert_eq!(a.findings[0].what, "texture_distance_all: want 0.8, got 0.8002");
    }

    #[test]
    fn parity_exact_string_values() {
        let expect = BTreeMap::from([("preset".to_string(), "high".to_string())]);
        let m = MEASURED_OK.replace("frame_rate=60", "preset=high");
        let a = audit(&expect_input(COLD_OK, &m, &expect));
        assert_eq!(a.parity.status, GateStatus::Pass);
        let expect = BTreeMap::from([("preset".to_string(), "medium".to_string())]);
        let a = audit(&expect_input(COLD_OK, &m, &expect));
        assert_eq!(a.parity.status, GateStatus::Fail);
        assert_eq!(a.findings[0].what, "preset: want medium, got high");
    }

    #[test]
    fn kit_cuts_stay_silent_on_clean_logs() {
        let cuts = kit_cuts();
        let a = audit(&cuts_input(COLD_OK, MEASURED_OK, &cuts));
        assert!(a.findings.is_empty(), "first finding was {:?}", a.findings.first());
        assert_eq!(a.parity.status, GateStatus::Pass);
        assert!(!a.parity.detail.contains("did not compile"), "detail was {}", a.parity.detail);
        assert_eq!(a.parity.counts["cuts_fired"], 0.0);
    }

    #[test]
    fn kit_cuts_ignore_harmless_host_telemetry() {
        let m = format!(
            "{MEASURED_OK}12 records of textures the host writes left out of the queue\n\
8.5 MB more left out of refreshes that copied host data\n\
host device: native 16-bit asked=false\n"
        );
        let cuts = kit_cuts();
        let a = audit(&cuts_input(COLD_OK, &m, &cuts));
        assert!(a.findings.is_empty(), "first finding was {:?}", a.findings.first());
        assert_eq!(a.parity.status, GateStatus::Pass);
        assert_eq!(a.parity.counts["cut_matches"], 0.0);
    }

    #[test]
    fn the_evidence_of_a_long_line_has_the_words_that_matched() {
        let line = format!("{} SHADER_OPT=2 end", "é".repeat(150));
        let found = &audit(&cuts_input(COLD_OK, &format!("{MEASURED_OK}{line}\n"), &kit_cuts())).findings[0];
        assert!(found.evidence.starts_with("... é") && found.evidence.ends_with("SHADER_OPT=2 end"), "{}", found.evidence);
        assert_eq!(snip_match("  short SHADER_OPT=2", 8, 20), "short SHADER_OPT=2");
    }

    #[test]
    fn a_left_out_crash_marker_is_no_shortcut_but_left_out_draws_and_shaders_are() {
        let cuts = kit_cuts();
        let marker = "virage: benchmark run; launcher defaults put in: LARP_NO_MODS=1; crash marker left out of this run";
        let a = audit(&cuts_input(COLD_OK, &format!("{MEASURED_OK}{marker}\n"), &cuts));
        assert!(a.findings.is_empty(), "first finding was {:?}", a.findings.first());
        assert_eq!(a.parity.status, GateStatus::Pass);
        for line in ["42 draws left out of the pass".to_string(), "3 shaders left out of this run".to_string(), format!("{marker}, 42 draws left out of the pass")] {
            let a = audit(&cuts_input(COLD_OK, &format!("{MEASURED_OK}{marker}\n{line}\n"), &cuts));
            assert_eq!(a.findings.len(), 1, "line was {line:?}");
            assert_eq!((a.findings[0].what.as_str(), a.findings[0].evidence.as_str()), ("shortcut_or_override: shaders or draws left out", line.as_str()));
            assert_eq!(a.parity.status, GateStatus::Fail);
        }
    }

    #[test]
    fn what_the_card_can_do_in_16_bit_is_no_shortcut() {
        let old = vec![Cut { pattern: "16-bit|native 16|SHADER_OPT=[1-9]".into(), what: "shader math lowered".into() }];
        for line in ["host device: native 16-bit shader ops native_16=true\n", "host device: native 16-bit shader ops native_16=false\n"] {
            let m = format!("{line}{MEASURED_OK}{line}");
            // Also with the cuts file of a kit that was set up before.
            for cuts in [kit_cuts(), old.clone()] {
                let a = audit(&cuts_input(COLD_OK, &m, &cuts));
                assert!(a.findings.is_empty(), "line was {line:?}, first finding was {:?}", a.findings.first());
            }
        }
    }

    /// Only the harmless words are skipped, never the rest of their line.
    #[test]
    fn harmless_words_do_not_hide_a_shortcut_on_the_same_line() {
        let cuts = kit_cuts();
        for line in [
            "host device: native 16-bit ok asked=false SHADER_OPT=3",
            "host device: SHADER_OPT=3 native 16-bit shader ops native_16=true",
            "host device: native 16-bit asked=false, native 16-bit asked=true",
            "12 records of textures the host writes left out of the queue, 40 draws left out of the pass",
            "8.5 MB more left out of refreshes that copied, RT_FAST_BUILD active",
        ] {
            let a = audit(&cuts_input(COLD_OK, &format!("{MEASURED_OK}{line}\n"), &cuts));
            assert_eq!(a.findings.len(), 1, "line was {line:?}");
            assert_eq!(a.findings[0].evidence, line);
            assert_eq!(a.parity.status, GateStatus::Fail);
        }
    }

    /// F16_NATIVE gives the same bits as the longer 16-bit rounding code, so every build may use it.
    #[test]
    fn f16_native_is_no_shortcut() {
        let cuts = kit_cuts();
        for line in [
            "f16 narrowing (LARP_F16_NATIVE=1, short exact form emitted): programs translated this run 12\n",
            "f16 native is on\n",
            "launch: MOTHERCORE_F16_NATIVE=1 MOTHERCORE_FAST_MATH=0 MOTHERCORE_FP16=0 MOTHERCORE_NATIVE_FP16=0 MOTHERCORE_NATIVE_F16=0\n",
        ] {
            let a = audit(&cuts_input(COLD_OK, &format!("{MEASURED_OK}{line}"), &cuts));
            assert!(a.findings.is_empty(), "line was {line:?}, first finding was {:?}", a.findings.first());
        }
    }

    #[test]
    fn the_kits_leave_f16_native_alone_and_keep_fp16_off() {
        for file in [include_str!("../../assets/activity-kit/fair/switches.json")] {
            let file: Value = serde_json::from_str(file).unwrap();
            let value = |name: &str| file["switches"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap()["value"].clone();
            assert_eq!(value("F16_NATIVE"), "");
            assert_eq!(value("FP16"), "0");
            assert_eq!(value("NATIVE_FP16"), "0");
            assert_eq!(value("NATIVE_F16"), "0");
            assert_eq!(value("HOST_NATIVE_F16"), "0");
            assert_eq!(value("FAST_MATH"), "0");
            assert_eq!(file["rules"], "2026-12-24-uniform");
        }
    }

    #[test]
    fn the_kits_cuts_files_are_the_tested_ones() {
        for file in [include_str!("../../assets/activity-kit/fair/cuts.json")] {
            let cuts = parse_cuts(&serde_json::from_str(file).unwrap());
            for what in ["shader math", "shader precision"] {
                let pattern = |cuts: &[Cut]| cuts.iter().find(|cut| cut.what.starts_with(what)).map(|cut| cut.pattern.clone());
                assert!(pattern(&cuts).is_some());
                assert_eq!(pattern(&cuts), pattern(&kit_cuts()));
            }
        }
    }

    #[test]
    fn kit_cuts_still_fire_on_real_shortcuts() {
        let cases = [
            ("42 draws left out of pass\n", "shortcut_or_override: shaders or draws left out"),
            ("SHADER_OPT=2 for the main pass\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("host device: native 16-bit asked=true\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("launch: LARP_FP16=1 LARP_DOF=on\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("launch: LARP_NATIVE_FP16=1\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("launch: LARP_NATIVE_F16=1\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("launch: VICTORYX_HOST_NATIVE_F16=1 VICTORYX_DOF=on\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("launch: LARP_HOST_NATIVE_F16=on\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("launch: LARP_FAST_MATH=1\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("settings in effect: LARP_DOF=on; LARP_FAST_MATH = 1; LARP_FILM_GRAIN=on\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("FAST_MATH=all for the title shaders\n", "shortcut_or_override: shader math lowered (16-bit / fast options)"),
            ("half precision for the lighting programs is on\n", "shortcut_or_override: shader precision lowered"),
            ("fast float active in the title shaders\n", "shortcut_or_override: shader precision lowered"),
            ("RT_FAST_BUILD active for the city pass\n", "shortcut_or_override: fast (lower quality) ray tracing builds"),
        ];
        for (extra, what) in cases {
            let m = format!("{MEASURED_OK}{extra}");
            let cuts = kit_cuts();
            let a = audit(&cuts_input(COLD_OK, &m, &cuts));
            assert_eq!(a.findings.len(), 1, "extra was {extra:?}");
            assert_eq!(a.findings[0].what, what);
            assert_eq!(a.parity.status, GateStatus::Fail);
        }
    }

    #[test]
    fn switches_that_are_off_are_no_shortcut() {
        let cuts = kit_cuts();
        for line in [
            "launch: LARP_FAST_MATH=0 LARP_FILM_GRAIN=1",
            "launch: LARP_FAST_MATH= LARP_FILM_GRAIN=1",
            "launch: LARP_FAST_MATH=off",
            "launch: VICTORYX_HOST_NATIVE_F16=0 VICTORYX_DOF=1",
            "launch: LARP_HOST_NATIVE_F16=",
        ] {
            let a = audit(&cuts_input(COLD_OK, &format!("{MEASURED_OK}{line}\n"), &cuts));
            assert!(a.findings.is_empty(), "line was {line:?}, first finding was {:?}", a.findings.first());
        }
    }

    #[test]
    fn custom_is_level_4_for_volumetrics_and_water_only() {
        for key in ["volumetrics_quality", "water_quality"] {
            assert!(value_ok(key, "4", "custom", 60));
            assert!(value_ok(key, "4", "Custom", 60));
            assert!(!value_ok(key, "4", "ultra", 60));
            assert!(!value_ok(key, "3", "custom", 60));
        }
        assert!(!value_ok("water_lighting_quality", "4", "custom", 60));
    }

    #[test]
    fn lod_cut_is_hand_evaluated() {
        let cuts = kit_cuts();
        let m = format!("{MEASURED_OK}object detail distance put back to 0.5\n");
        let a = audit(&cuts_input(COLD_OK, &m, &cuts));
        assert_eq!(a.findings.len(), 1);
        assert_eq!(a.findings[0].what, "shortcut_or_override: distance (LOD) held below the game's");
        assert!(a.findings[0].evidence.contains("0.5"));
        for clean in ["object detail distance put back to 1\n", "object detail distance put back to 1.0\n"] {
            let m = format!("{MEASURED_OK}{clean}");
            let a = audit(&cuts_input(COLD_OK, &m, &cuts));
            assert!(a.findings.is_empty(), "line was {clean:?}");
            assert!(!a.parity.detail.contains("did not compile"));
        }
    }

    #[test]
    fn dropped_per_frame_cut_fires_on_the_average() {
        let cuts = kit_cuts();
        // One 0.25 reading alone crosses the 0.05 average.
        let m = format!("{MEASURED_OK}dropped per frame: 0.25 without a host pipeline\n");
        let a = audit(&cuts_input("", &m, &cuts));
        assert_eq!(a.findings.len(), 1, "detail was {}", a.parity.detail);
        assert!(a.findings[0].what.contains("average 0.25"));
        assert_eq!(a.parity.status, GateStatus::Fail);
        // A lone 0.01 reading stays under the average.
        let m = format!("{MEASURED_OK}dropped per frame: 0.01 without a host pipeline\n");
        let a = audit(&cuts_input("", &m, &cuts));
        assert!(a.findings.is_empty(), "first finding was {:?}", a.findings.first());
        assert_eq!(a.parity.status, GateStatus::Pass);
        // Nine clean readings dilute one 0.25 below the average.
        let mut m = format!("{MEASURED_OK}dropped per frame: 0.25 without a host pipeline\n");
        for _ in 0..9 {
            m.push_str("dropped per frame: 0.00 without a host pipeline\n");
        }
        let a = audit(&cuts_input("", &m, &cuts));
        assert!(a.findings.is_empty(), "first finding was {:?}", a.findings.first());
    }

    #[test]
    fn bad_cut_pattern_is_reported_and_parity_holds() {
        let cuts = vec![Cut {
            pattern: "(?P<broken".into(),
            what: "a broken row".into(),
        }];
        let a = audit(&cuts_input(COLD_OK, MEASURED_OK, &cuts));
        assert!(a.findings.is_empty());
        assert_eq!(a.parity.status, GateStatus::Hold);
        assert!(a.parity.detail.contains("cut pattern did not compile: (?P<broken"));
    }

    #[test]
    fn built_in_cuts_fire_on_downscale_shader_replacement_and_fg() {
        let m = format!("{MEASURED_OK}running at 720p for this pass\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.findings.len(), 1);
        assert_eq!(a.findings[0].what, "shortcut_or_override: resolution downscale below console target");
        assert!(a.parity.detail.contains("downscale detected"));
        assert_eq!(a.parity.counts["downscale_detected"], 1.0);

        let m = format!("{MEASURED_OK}shader replacement active\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.findings.len(), 1);
        assert_eq!(a.findings[0].what, "shortcut_or_override: shader replacement");
        assert!(a.parity.detail.contains("shader replacement detected"));

        // As LarpRTX and ReVIve write it, once for each shader. A folder that is only read, or switched off, is none.
        let one = "INFO larp_gpu::shader_replace: shader replaced hash=\"381ef16494cc782d\" stage=\"compute\"\n";
        let a = audit(&base(COLD_OK, &format!("{MEASURED_OK}{one}{one}")));
        assert_eq!((a.findings.len(), a.findings[0].what.as_str()), (1, "shortcut_or_override: shader replacement"));
        for none in ["shader replacements: off (native DXIL mode; set MOTHERCORE_SHADER_REPLACE=<dir> to override)", "shader_replace: shader replacements: folder read usable=0"] {
            assert!(audit(&base(COLD_OK, &format!("{MEASURED_OK}{none}\n"))).findings.is_empty(), "{none}");
        }

        let m = format!("{MEASURED_OK}fg_enabled=true\n");
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.findings.len(), 1);
        assert_eq!(a.findings[0].what, "shortcut_or_override: frame generation active or fabricated counter");
        assert_eq!(a.item5.status, GateStatus::Fail);
    }

    #[test]
    fn user_cut_fires_with_a_line_snippet() {
        let cuts = vec![Cut {
            pattern: r"cheat_mode\s*=\s*1".into(),
            what: "cheat mode on".into(),
        }];
        let m = format!("{MEASURED_OK}cheat_mode=1 enabled by the runner\n");
        let a = audit(&cuts_input(COLD_OK, &m, &cuts));
        assert_eq!(a.findings.len(), 1);
        assert_eq!(a.findings[0].what, "shortcut_or_override: cheat mode on");
        assert!(a.findings[0].evidence.contains("cheat_mode=1 enabled by the runner"));
        assert_eq!(a.parity.counts["cut_matches"], 1.0);
    }

    #[test]
    fn to_json_renders_the_receipt_shape() {
        let a = audit(&base(COLD_OK, MEASURED_OK));
        let j = a.to_json("D:/Game DEV/runs/demo1", "2026-12-22T12:00:00Z", "");
        assert_eq!(j["schema"], "activity/gate-receipt");
        assert_eq!(j["schemaVersion"], 1);
        assert_eq!(j["protocol"], "meridian-freecam-2pass");
        assert_eq!(j["generatedUtc"], "2026-12-22T12:00:00Z");
        assert_eq!(j["runDir"], "D:/Game DEV/runs/demo1");
        assert_eq!(j["overall"], "PASS");
        assert_eq!(j["runStatus"], "UNKNOWN");
        assert_eq!(j["gates"]["G1"]["status"], "PASS");
        assert_eq!(j["gates"]["G1"]["counts"]["being_made_max"], 947);
        assert_eq!(j["gates"]["G2"]["counts"]["rtMemoryMaxMb"], 1212.75);
        assert_eq!(j["gates"]["Item5"]["status"], "PASS");
        assert_eq!(j["parity"]["status"], "PASS");
        assert!(!j["manualReviewRequired"].as_bool().unwrap());
        assert_eq!(j["readbackCount"], 1);
        assert_eq!(j["findings"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn to_json_applies_run_status_rules() {
        let a = audit(&base(COLD_OK, MEASURED_OK));
        let j = a.to_json("d", "t", "CRASHED");
        assert_eq!(j["overall"], "REJECT");
        assert_eq!(j["runStatus"], "CRASHED");
        let j = a.to_json("d", "t", "completed");
        assert_eq!(j["overall"], "PASS");
        let j = a.to_json("d", "t", "UNKNOWN");
        assert_eq!(j["overall"], "PASS");
    }

    #[test]
    fn to_json_flags_manual_review() {
        let m = MEASURED_OK.replace(
            "RT: 10s refused=0 instance_misses=0 skipped total=0 why_sum=0 geom=0/0 remap_active_miss=0 lru_evicted=0\n",
            "",
        );
        let a = audit(&base(COLD_OK, &m));
        assert_eq!(a.g2.status, GateStatus::Hold);
        assert_eq!(a.overall, Verdict::Hold);
        let j = a.to_json("d", "t", "COMPLETED");
        assert_eq!(j["overall"], "HOLD");
        assert!(j["manualReviewRequired"].as_bool().unwrap());
    }

    #[test]
    fn overall_verdict_rejects_fails_and_incomplete_runs() {
        let cold = format!("{COLD_OK}not_ready_skips=5\n");
        let a = audit(&base(&cold, MEASURED_OK));
        assert_eq!(a.overall, Verdict::Reject);
        let mut inp = base(COLD_OK, MEASURED_OK);
        inp.completed = false;
        assert_eq!(audit(&inp).overall, Verdict::Reject);
        let mut inp = base(COLD_OK, MEASURED_OK);
        inp.cold_cache_wiped = None;
        assert_eq!(audit(&inp).overall, Verdict::Hold);
        assert_eq!(audit(&base(COLD_OK, MEASURED_OK)).overall, Verdict::Pass);
    }
}
