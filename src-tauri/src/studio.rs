use crate::host::Host;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
mod a11y;
mod audit;
mod freecam;
mod freecam_run;
mod preflight;
mod custom_kit;
mod kit_options;
mod desktop;
mod fairkit;
mod hardware;
mod host;

mod family;
mod hw_meta;
mod memguard;
mod paths;
mod receipt;
mod safeguard;

#[derive(Default, Clone)]
struct AppState {
    run_active: Arc<Mutex<bool>>,
    job_pid: Arc<Mutex<Option<u32>>>,
    job_status: Arc<Mutex<Value>>,
    queue_running: Arc<Mutex<bool>>,
    abort_flag: Arc<Mutex<bool>>,
    started_at: Arc<Mutex<Option<Instant>>>,
    build_active: Arc<Mutex<bool>>,
}

#[derive(Clone)]
struct RunContext {
    state: AppState,
    run_active: Arc<Mutex<bool>>,
    selected_ids: Option<Vec<String>>,
    app: Host,
    job_pid: Arc<Mutex<Option<u32>>>,
    job_status: Arc<Mutex<Value>>,
    queue_running: Arc<Mutex<bool>>,
    abort_flag: Arc<Mutex<bool>>,
    started_at: Arc<Mutex<Option<Instant>>>,
}

struct PreparedRun {
    result_paths: Vec<PathBuf>,
    kit_outputs: Vec<KitOutput>,
    command: tokio::process::Command,
    item_id: Option<String>,
    name: String,
    kit_label: String,
    pass_sequence: Option<String>,
    disk_guard_gb: f64,
    guard_roots: Vec<PathBuf>,
    guard_stop_root: PathBuf,
    reset_paths: Vec<PathBuf>,
    /// True when the run goes through the Alternate Kit runner, which owns its heap retry.
    use_kit3: bool,
    /// The build's configured NVIDIA heap profile before any retry override (None = Default).
    configured_heap_mb: Option<u32>,
    /// Slug of the build this run belongs to, so a failed run can be retried by slug.
    target_slug: String,
    /// Live Console notes emitted just before the run starts (results fallback and such).
    pre_run_notes: Vec<String>,
    /// Exe file names of the benched game; the memory guard stops only these (and their children).
    game_names: Vec<String>,
}

struct FinishedRun {
    exit_code: i32,
    zip_markers: Vec<String>,
    cancel_marker: Option<String>,
    guard_reason: Option<String>,
    elevated_handoff: Option<String>,
}

fn app_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join("Benchmark Studio");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".local/share/benchmark-studio");
    }
    PathBuf::from(".bench-studio")
}

fn state_path() -> PathBuf {
    app_data_dir().join("projects.json")
}

const GTA_BG_BYTES: &[u8] = include_bytes!("../../assets/gta-vi-wallpaper.png");

fn themes_dir() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    base.join("themes")
}

fn mime_for_path(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn file_to_data_url(path: &Path) -> Option<String> {
    let mime = mime_for_path(path)?;
    let bytes = fs::read(path).ok()?;
    Some(format!("data:{};base64,{}", mime, STANDARD.encode(bytes)))
}

fn resolve_theme_background(value: &str, theme_dir: &Path) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("data:") || lower.starts_with("https://") || lower.starts_with("http://") {
        return trimmed.to_string();
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return file_to_data_url(candidate).unwrap_or_default();
    }
    if candidate
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return String::new();
    }
    file_to_data_url(&theme_dir.join(candidate)).unwrap_or_default()
}

fn default_extra_vars(id: &str) -> Option<Vec<(&'static str, &'static str)>> {
    match id {
        "nova-blue" => Some(vec![
            ("--accent-2", "#2563EB"),
            ("--accent-3", "#38BDF8"),
            (
                "--cta-gradient",
                "linear-gradient(135deg, var(--accent), var(--accent-2))",
            ),
            ("--cta-text", "#04141B"),
        ]),
        "blue-pink" => Some(vec![
            ("--accent-2", "#38BDF8"),
            ("--accent-3", "#8B5CF6"),
            (
                "--cta-gradient",
                "linear-gradient(135deg, var(--accent-2), var(--accent))",
            ),
            ("--cta-text", "#FFFFFF"),
        ]),
        "amber-vibe" => Some(vec![
            ("--accent-2", "#FF2E93"),
            ("--accent-3", "#00D4FF"),
            (
                "--cta-gradient",
                "linear-gradient(135deg, var(--accent-2), var(--accent))",
            ),
            ("--cta-text", "#FFFFFF"),
        ]),
        _ => None,
    }
}

fn seed_theme_files(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    ensure_gta_background(dir);
    let has_json = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .any(|entry| {
            entry
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("json"))
                .unwrap_or(false)
        });
    if has_json {
        return Ok(());
    }
    let seeds: [(&str, Value); 3] = [
        (
            "nova-blue.json",
            json!({
                "id": "nova-blue",
                "name": "Nova Blue",
                "author": "Bench Studio",
                "vars": {
                    "--bg-base": "#040B18",
                    "--bg-panel": "rgba(10, 14, 24, 0.58)",
                    "--bg-sidebar": "rgba(8, 11, 20, 0.65)",
                    "--border-subtle": "rgba(56, 189, 248, 0.14)",
                    "--accent": "#0EA5E9",
                    "--accent-soft": "rgba(14, 165, 233, 0.16)",
                    "--glow-1": "rgba(6, 182, 212, 0.22)",
                    "--glow-2": "rgba(37, 99, 235, 0.20)",
                    "--accent-2": "#2563EB",
                    "--accent-3": "#38BDF8",
                    "--cta-gradient": "linear-gradient(135deg, var(--accent), var(--accent-2))",
                    "--cta-text": "#04141B"
                }
            }),
        ),
        (
            "blue-pink.json",
            json!({
                "id": "blue-pink",
                "name": "Blue Pink",
                "author": "Bench Studio",
                "vars": {
                    "--bg-base": "#0D061B",
                    "--bg-panel": "rgba(10, 14, 24, 0.58)",
                    "--bg-sidebar": "rgba(8, 11, 20, 0.65)",
                    "--border-subtle": "rgba(236, 72, 153, 0.14)",
                    "--accent": "#EC4899",
                    "--accent-soft": "rgba(236, 72, 153, 0.16)",
                    "--glow-1": "rgba(56, 189, 248, 0.22)",
                    "--glow-2": "rgba(236, 72, 153, 0.20)",
                    "--accent-2": "#38BDF8",
                    "--accent-3": "#8B5CF6",
                    "--cta-gradient": "linear-gradient(135deg, var(--accent-2), var(--accent))",
                    "--cta-text": "#FFFFFF"
                }
            }),
        ),
        (
            "gta-vi.json",
            json!({
                "id": "gta-vi",
                "name": "GTA VI Vibe",
                "author": "Bench Studio",
                "backgroundImage": "gta-vi-wallpaper.png",
                "vars": {
                    "--bg-base": "#160814",
                    "--bg-panel": "rgba(10, 14, 24, 0.58)",
                    "--bg-sidebar": "rgba(8, 11, 20, 0.65)",
                    "--border-subtle": "rgba(255, 138, 76, 0.14)",
                    "--accent": "#FF8A4C",
                    "--accent-soft": "rgba(255, 138, 76, 0.16)",
                    "--glow-1": "rgba(255, 138, 76, 0.22)",
                    "--glow-2": "rgba(255, 46, 147, 0.20)",
                    "--accent-2": "#FF2E93",
                    "--accent-3": "#00D4FF",
                    "--cta-gradient": "linear-gradient(135deg, var(--accent-2), var(--accent))",
                    "--cta-text": "#FFFFFF"
                }
            }),
        ),
    ];
    for (filename, value) in seeds {
        let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
        fs::write(dir.join(filename), text + "\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn load_themes() -> Vec<Value> {
    let dir = themes_dir();
    let _ = seed_theme_files(&dir);
    let mut themes: Vec<Value> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| !s.eq_ignore_ascii_case("json"))
                .unwrap_or(true)
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(mut data) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
            else {
                continue;
            };
            let Some(id) = data
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
            else {
                continue;
            };
            let Some(name) = data
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
            else {
                continue;
            };
            if id.is_empty()
                || name.is_empty()
                || !data.get("vars").map(|v| v.is_object()).unwrap_or(false)
            {
                continue;
            }
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let author = data
                .get("author")
                .and_then(|v| v.as_str())
                .unwrap_or("Custom")
                .to_string();
            if let Some(extras) = default_extra_vars(&id) {
                if let Some(vars) = data.get_mut("vars").and_then(|v| v.as_object_mut()) {
                    for (key, value) in extras {
                        if !vars.contains_key(key) {
                            vars.insert(key.to_string(), json!(value));
                        }
                    }
                    if let Some(panel) = vars.get("--bg-panel").and_then(|v| v.as_str()) {
                        if panel == "rgba(10, 14, 24, 0.55)" {
                            vars.insert("--bg-panel".to_string(), json!("rgba(10, 14, 24, 0.58)"));
                        }
                    }
                }
            }
            if id == "gta-vi" {
                ensure_gta_background(&dir);
                let has_bg = data
                    .get("backgroundImage")
                    .and_then(|v| v.as_str())
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
                if !has_bg {
                    data["backgroundImage"] = json!("gta-vi-wallpaper.png");
                }
            }
            let background_raw = data
                .get("backgroundImage")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let background_data = if background_raw.is_empty() {
                String::new()
            } else {
                resolve_theme_background(&background_raw, &dir)
            };
            if !background_data.is_empty() {
                data["backgroundImageData"] = json!(background_data);
            }
            for field in ["headerImage", "loadingImage"] {
                if let Some(image) = data[field].as_str() {
                    data[field] = json!(resolve_theme_background(image, &dir));
                }
            }
            resolve_pack_assets(&mut data, &dir);
            data["id"] = json!(id);
            data["name"] = json!(name);
            data["author"] = json!(author);
            themes.push(data);
        }
    }
    // User packs with matching IDs take precedence over bundled themes.
    for theme in studio_themes() {
        if seen_ids.insert(theme["id"].as_str().unwrap().to_owned()) {
            themes.push(theme);
        }
    }
    let order = |id: &str| -> usize {
        match id {
            "nova-blue" => 0,
            "blue-pink" => 1,
            "gta-vi" => 2,
            _ => 3,
        }
    };
    themes.sort_by(|a, b| {
        let ai = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let bi = b.get("id").and_then(|v| v.as_str()).unwrap_or("");
        order(ai).cmp(&order(bi)).then_with(|| ai.cmp(bi))
    });
    themes
}

fn resolve_theme_id(value: &str, themes: &[Value]) -> String {
    let needle = value.trim();
    let needle = needle.strip_prefix("pack:").unwrap_or(needle);
    // Keep saved and pinned themes from earlier releases working.
    let needle = match needle {
        "luna-moonrise" | "Luna Moonrise" => "dora-moonrise",
        "lunar-dark" | "Lunar Dark" => "dora-dark",
        "lunar-studio" | "Lunar Studio" => "dora-studio",
        other => other,
    };
    for theme in themes {
        if theme.get("id").and_then(|v| v.as_str()) == Some(needle) {
            return needle.to_string();
        }
    }
    for theme in themes {
        if theme.get("name").and_then(|v| v.as_str()) == Some(needle) {
            return theme
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or(needle)
                .to_string();
        }
    }
    themes
        .first()
        .and_then(|t| t.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("nova-blue")
        .to_string()
}

fn current_theme_id(state: &Value, themes: &[Value]) -> String {
    let stored = state.get("theme").and_then(|v| v.as_str()).unwrap_or("");
    resolve_theme_id(stored, themes)
}

fn sha256_file(path: &Path) -> String {
    let mut hasher = Sha256::new();
    if let Ok(bytes) = fs::read(path) {
        hasher.update(&bytes);
        return format!("{:x}", hasher.finalize());
    }
    String::new()
}

fn normalize_kit(value: &str) -> String {
    let text = value
        .trim()
        .to_lowercase()
        .replace('_', "-")
        .replace(' ', "-");
    if text.starts_with("fairbench")
        || matches!(
            text.as_str(),
            "kit3"
                | "kit-3"
                | "kit3-kit"
                | "kit-3-kit"
                | "kit3kit"
                | "activity-kit"
                | "activity-kit-kit"
                | "activitykit"
                | "activitykit-kit"
                | "alternate-kit"
                | "alternate-kit-kit"
                | "alternatekit"
                | "alternatekit-kit"
                | "alternate"
        )
    {
        "kit3".to_string()
    } else {
        "standard".to_string()
    }
}

fn kit_label(value: &str) -> String {
    if normalize_kit(value) == "kit3" {
        "Alternate Kit".to_string()
    } else {
        "Standard Kit".to_string()
    }
}

fn normalize_profile(value: &str) -> String {
    let text = value.trim().to_lowercase();
    if text == "both" {
        return text;
    }
    if text.contains("x") || text == "series-x" || text == "seriesx" {
        "series-x".to_string()
    } else {
        "series-s".to_string()
    }
}

/// Per-build configuration persisted in projects.json (run_queue items,
/// local_builds items and build_registry records).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct BuildConfig {
    /// NVIDIA shader heap size in MB for this build: Default (None), 1024 or 2048.
    #[serde(default)]
    nvidia_heap_mb: Option<u32>,
}

fn normalize_nvidia_heap_mb(value: Option<u32>) -> Option<u32> {
    match value {
        Some(1024) => Some(1024),
        Some(2048) => Some(2048),
        _ => None,
    }
}

impl BuildConfig {
    fn sanitized(mut self) -> Self {
        self.nvidia_heap_mb = normalize_nvidia_heap_mb(self.nvidia_heap_mb);
        self
    }
}

fn json_u32(value: Option<&Value>) -> Option<u32> {
    match value? {
        Value::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

/// Reads the per-build key directly from a JSON container. Returns None when
/// the key is absent (legacy config), Some(None) for an explicit default.
fn extract_nvidia_heap_mb(container: &Value) -> Option<Option<u32>> {
    for key in ["nvidia_heap_mb", "nvidiaHeapMb"] {
        if let Some(value) = container.get(key) {
            if value.is_null() {
                return Some(None);
            }
            return Some(normalize_nvidia_heap_mb(json_u32(Some(value))));
        }
    }
    None
}

fn build_config_from_value(container: &Value) -> BuildConfig {
    let mut config: BuildConfig = serde_json::from_value(container.clone()).unwrap_or_default();
    if let Some(value) = extract_nvidia_heap_mb(container) {
        config.nvidia_heap_mb = value;
    } else if let Some(profile) = container
        .get("bench_profile")
        .or_else(|| container.get("benchProfile"))
    {
        if let Some(value) = extract_nvidia_heap_mb(profile) {
            config.nvidia_heap_mb = value;
        }
    }
    config.sanitized()
}

fn resolve_build_config(project: &Value, item: &Value, slug: &str) -> BuildConfig {
    if let Some(value) = extract_nvidia_heap_mb(item) {
        return BuildConfig {
            nvidia_heap_mb: value,
        };
    }
    if let Some(record) = project.get("build_registry").and_then(|v| v.get(slug)) {
        if let Some(value) = extract_nvidia_heap_mb(record) {
            return BuildConfig {
                nvidia_heap_mb: value,
            };
        }
        if let Some(profile) = record
            .get("bench_profile")
            .or_else(|| record.get("benchProfile"))
        {
            if let Some(value) = extract_nvidia_heap_mb(profile) {
                return BuildConfig {
                    nvidia_heap_mb: value,
                };
            }
        }
    }
    if let Some(profile) = item
        .get("bench_profile")
        .or_else(|| item.get("benchProfile"))
        .or_else(|| project.get("bench_profile"))
        .or_else(|| project.get("benchProfile"))
    {
        if let Some(value) = extract_nvidia_heap_mb(profile) {
            return BuildConfig {
                nvidia_heap_mb: value,
            };
        }
    }
    BuildConfig::default()
}

/// Writes a per-build configuration onto matching queue/local entries and the
/// project's build_registry record. Returns true when at least one record was updated.
fn write_build_config_to_state(
    state: &mut Value,
    idx: usize,
    slug: &str,
    config: &BuildConfig,
) -> bool {
    let Some(project) = state.get_mut("projects").and_then(|v| v.get_mut(idx)) else {
        return false;
    };
    let heap = normalize_nvidia_heap_mb(config.nvidia_heap_mb);
    let matches = |entry: &Value| {
        entry
            .get("slug")
            .and_then(|v| v.as_str())
            .map(|s| s.eq_ignore_ascii_case(slug))
            .unwrap_or(false)
    };
    let mut changed = false;
    for key in ["run_queue", "local_builds"] {
        if let Some(entries) = project.get_mut(key).and_then(|v| v.as_array_mut()) {
            for entry in entries.iter_mut() {
                if matches(entry) {
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("nvidia_heap_mb".to_string(), json!(heap));
                        changed = true;
                    }
                }
            }
        }
    }
    if !project
        .get("build_registry")
        .map(|v| v.is_object())
        .unwrap_or(false)
    {
        project["build_registry"] = json!({});
    }
    if let Some(registry) = project
        .get_mut("build_registry")
        .and_then(|v| v.as_object_mut())
    {
        let registry_key = registry
            .keys()
            .find(|k| k.eq_ignore_ascii_case(slug))
            .cloned()
            .unwrap_or_else(|| slug.to_string());
        let record = registry
            .entry(registry_key)
            .or_insert_with(|| json!({"slug": slug}));
        if let Some(obj) = record.as_object_mut() {
            obj.insert("nvidia_heap_mb".to_string(), json!(heap));
            changed = true;
        }
    }
    changed
}

/// Appends the runner's NVIDIA heap option when a valid heap size is configured.
fn append_nvidia_heap_args(args: &mut Vec<String>, nvidia_heap_mb: Option<u32>) {
    if let Some(mb) = normalize_nvidia_heap_mb(nvidia_heap_mb) {
        args.push("-NvidiaHeapMb".to_string());
        args.push(mb.to_string());
    }
}

/// The NVIDIA shader heap profile a build runs with: an explicit configuration wins,
/// and an unset profile defaults to 2048 MB on machines with an NVIDIA GPU. A
/// default-sized shader heap can crash the NVIDIA driver (nvlddmkm Event 153) about
/// 90 seconds into a run, which takes Dora down with it, so NVIDIA builds no longer
/// run unset.
const NVIDIA_HEAP_DEFAULT_MB: u32 = 2048;

/// Resolves the heap profile for a run: an explicit setting (user choice or the heap
/// retry override) always wins; an unset one defaults to 2048 MB only when an NVIDIA
/// GPU is present, and stays unset (no heap flag) on machines without one.
fn effective_nvidia_heap_mb(configured: Option<u32>, nvidia_gpu: bool) -> Option<u32> {
    if configured.is_some() {
        return configured;
    }
    if nvidia_gpu {
        return Some(NVIDIA_HEAP_DEFAULT_MB);
    }
    None
}

/// True when the machine has an NVIDIA GPU. Checked once per process: the standard
/// driver installs nvidia-smi.exe into System32, then the PATH is scanned, then a
/// one-shot WMI query asks Win32_VideoController.
fn nvidia_gpu_detected() -> bool {
    static NVIDIA: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NVIDIA.get_or_init(detect_nvidia_gpu)
}

fn detect_nvidia_gpu() -> bool {
    if Path::new(r"C:\Windows\System32\nvidia-smi.exe").is_file() {
        return true;
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join("nvidia-smi.exe").is_file() {
                return true;
            }
        }
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -match 'NVIDIA' } | Select-Object -First 1).Name",
        ]);
        no_window(&mut cmd);
        if let Ok(output) = cmd.output() {
            return String::from_utf8_lossy(&output.stdout)
                .trim()
                .to_ascii_lowercase()
                .contains("nvidia");
        }
    }
    false
}

/// Builds the runner CLI arguments for a selected build, preserving -Only.
fn runner_args_for_build(slug: &str, nvidia_heap_mb: Option<u32>) -> Vec<String> {
    let mut args = vec!["-Only".to_string(), slug.to_string()];
    append_nvidia_heap_args(&mut args, nvidia_heap_mb);
    args
}

fn default_standard_root() -> PathBuf {
    standard_kit_next_to_exe().unwrap_or_else(|| app_data_dir().join("kits").join(STANDARD_KIT_DIR))
}

fn read_state() -> Value {
    let path = state_path();
    if let Ok(text) = fs::read_to_string(&path) {
        if let Some(mut state) = parse_saved_state(&text) {
            if state
                .get("projects")
                .and_then(|v| v.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false)
            {
                if state.get("active").and_then(|v| v.as_u64()).is_none() {
                    state["active"] = json!(0);
                }
                for project in state["projects"].as_array_mut().into_iter().flatten() {
                    if project["root"].as_str() == Some("") && project["mode"] == "activity" {
                        project["root"] = json!(default_standard_root());
                    }
                }
                return state;
            }
        }
    }
    json!({
        "active": 0,
        "projects": [{
            "name": "Standard Kit",
            "root": default_standard_root(),
            "mode": "activity",
            "build_dir": "",
            "game": "",
            "presentmon": "",
            "source": "",
            "ref": "",
            "code": "",
            "only": "",
            "imports": [],
            "zip_output": "",
            "test_kit": "standard",
            "run_queue": [],
            "local_builds": [],
            "build_registry": {}
        }],
        "theme": "Nova Blue"
    })
}

fn state_for_save(state: &Value) -> Value {
    let mut clean = state.clone();
    if let Some(obj) = clean.as_object_mut() {
        obj.remove("telemetry_allowed");
    }
    if let Some(projects) = clean.get_mut("projects").and_then(|v| v.as_array_mut()) {
        for project in projects {
            if let Some(obj) = project.as_object_mut() {
                obj.remove("telemetry_enabled");
            }
        }
    }
    clean
}

fn write_state(state: &Value) -> Result<(), String> {
    let path = state_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&state_for_save(state)).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(())
}

fn active_index(state: &Value) -> usize {
    let len = state
        .get("projects")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    if len == 0 {
        return 0;
    }
    let idx = state.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    idx.min(len - 1)
}

fn active_project<'a>(state: &'a Value) -> &'a Value {
    let idx = active_index(state);
    state["projects"].get(idx).unwrap_or(&state["projects"][0])
}

/// The kit folder of a project. With no root set (the default Standard Kit), this is the
/// kit4 folder shipped next to bench-studio.exe in the release zip, used in place.
fn project_root(project: &Value) -> PathBuf {
    let root = project.get("root").and_then(|v| v.as_str()).unwrap_or("");
    if root.trim().is_empty() {
        return standard_kit_next_to_exe().unwrap_or_default();
    }
    PathBuf::from(root)
}

/// `<exe folder>\kit4` when it holds a kit (the release zip layout).
fn standard_kit_next_to_exe() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    standard_kit_in(&exe_dir).or_else(|| standard_kit_in(&exe_dir.join("assets")))
}

fn standard_kit_in(dir: &Path) -> Option<PathBuf> {
    let kit = dir.join(STANDARD_KIT_DIR);
    kit.join("Start-Bench.ps1").is_file().then_some(kit)
}

const RUN_GROWTH_LIMIT_GB: f64 = 20.0;
const RUN_MIN_FREE_GB: f64 = 5.0;
const RUN_GUARD_INTERVAL: Duration = Duration::from_secs(15);
const RUN_GUARD_MAX_HOURS: u64 = 72;
const UNSAFE_BUILD_URL: &str = "https://github.com/imtaneax/victory-rtx3050-4gb";
const UNSAFE_BUILD_ID: &str = "victory-rtx3050-4gb";
const UNSAFE_BUILD_REASON: &str = "VIctory-RTX3050-4gb is blocked: its shader precompile never finishes. A test run wrote about 1.6 TB of shader cache in 23 minutes and filled the disk. It stays blocked until its author fixes the precompile.";
const REMOVED_CATALOG_BUILDS: &[(&str, &str)] = &[
    ("larpcity", "https://github.com/gamingwithhomie/larp"),
    ("foxhound", "https://github.com/readmet3xt-lab/foxhound"),
    ("hyphen", "https://github.com/fxceless/victory-fork"),
    ("victory-xmem", "https://github.com/lobomfz/VIctory-xmem"),
    ("revictory", "https://github.com/ReTerryDavis/ReVIctory"),
    ("victory-bogdy", "https://github.com/ByBogdy/victory-bogdy"),
];

fn catalog_source_key(source: &str) -> String {
    let mut key = source.trim().trim_end_matches('/').to_string();
    if key.to_ascii_lowercase().ends_with(".git") {
        key.truncate(key.len() - 4);
    }
    key.to_ascii_lowercase()
}

fn unsafe_build_reason(slug: &str, name: &str, source: &str) -> Option<String> {
    if !source.trim().is_empty() && catalog_source_key(source) == UNSAFE_BUILD_URL {
        return Some(UNSAFE_BUILD_REASON.to_string());
    }
    let slug_key = slug.trim().to_ascii_lowercase();
    let name_key = name.trim().to_ascii_lowercase();
    if slug_key == UNSAFE_BUILD_ID || name_key.contains("victory-rtx3050-4gb") {
        return Some(UNSAFE_BUILD_REASON.to_string());
    }
    None
}

fn is_removed_catalog_build(slug: &str, source: &str) -> bool {
    let slug_key = slug.trim().to_ascii_lowercase();
    let source_key = catalog_source_key(source);
    REMOVED_CATALOG_BUILDS
        .iter()
        .any(|(removed_slug, removed_source)| {
            slug_key == *removed_slug
                || (!source_key.is_empty() && source_key == catalog_source_key(removed_source))
        })
}

fn catalog_source_for_root(root: &Path, slug: &str) -> String {
    let path = root.join("builds").join("catalog.txt");
    let Ok(text) = fs::read_to_string(&path) else {
        return String::new();
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = trimmed.split('|').collect();
        if fields.len() >= 3 && fields[0].trim().eq_ignore_ascii_case(slug) {
            return fields[2].trim().to_string();
        }
    }
    String::new()
}

fn build_source_for(project: &Value, item: &Value, slug: &str) -> String {
    if let Some(source) = item
        .get("source")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return source.to_string();
    }
    if let Some(record) = project.get("build_registry").and_then(|v| v.get(slug)) {
        if let Some(source) = record
            .get("source")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            return source.to_string();
        }
    }
    let work = paths::builds(project);
    if !work.as_os_str().is_empty() {
        let info_path = work.join("build-info").join(format!("{}.json", slug));
        if let Ok(text) = fs::read_to_string(&info_path) {
            if let Ok(info) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
                if let Some(source) = info
                    .get("source")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    return source.to_string();
                }
            }
        }
    }
    catalog_source_for_root(&project_root(project), slug)
}

fn find_bundled_assets_root(project: &Value) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(value) = std::env::var("BENCH_STUDIO_ASSETS") {
        if !value.trim().is_empty() {
            let path = PathBuf::from(value);
            candidates.push(path.clone());
            candidates.push(path.join("assets"));
        }
    }
    if let Ok(value) = std::env::var("BENCH_STUDIO_ROOT") {
        if !value.trim().is_empty() {
            candidates.push(PathBuf::from(value).join("assets"));
        }
    }
    if let Some(value) = project.get("assets_root").and_then(|v| v.as_str()) {
        if !value.trim().is_empty() {
            candidates.push(PathBuf::from(value));
        }
    }
    if let Some(dir)=std::env::current_exe().ok().and_then(|p|p.parent().map(Path::to_owned)) {candidates.push(dir);}
    if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
        if let Some(repo) = Path::new(&manifest_dir).parent() {
            candidates.push(repo.join("assets"));
        }
    }
    if let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
        candidates.push(repo.join("assets"));
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| cwd.clone());
    // The release zip puts kit4\ and kit3\ right next to the exe.
    for base in [cwd, exe_dir] {
        let mut cursor = Some(base.as_path());
        for _ in 0..6 {
            if let Some(dir) = cursor {
                candidates.push(dir.join("assets"));
                candidates.push(dir.join("bench-studio-rs").join("assets"));
                cursor = dir.parent();
            }
        }
    }
    candidates
        .into_iter()
        .find(|assets| {
            assets
                .join(STANDARD_KIT_DIR)
                .join("Start-Bench.ps1")
                .is_file()
                || assets
                    .join(ALTERNATE_KIT_DIR)
                    .join("Start-Bench.ps1")
                    .is_file()
                || assets.join("activity-bench-kit.zip").is_file()
        })
        .or_else(embedded_assets_root)
}

/// Both kits and the build list compiled into the exe, so a downloaded Dora works without an
/// assets folder next to it: activity-bench-kit.zip is kit 4 (Standard Kit), kit3.zip is
/// kit 3 (Alternate Kit).
const EMBEDDED_KIT_ZIP: &[u8] = include_bytes!("../../assets/activity-bench-kit.zip");
const EMBEDDED_KIT3_ZIP: &[u8] = include_bytes!("../../assets/kit3.zip");
const EMBEDDED_ACTIVITY_BUILDS: &[u8] = include_bytes!("../../assets/activity-builds.json");

/// Unpacks the embedded kits once per Dora version into
/// `<app data>\bundled-assets\<zip hash>` (activity-bench-kit.zip, activity-builds.json,
/// kit4\ and kit3\) and returns that folder. A `.complete` file marks a finished unpack,
/// so an interrupted one is redone. Used only when no assets folder is found on disk.
fn embedded_assets_root() -> Option<PathBuf> {
    static ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let base = app_data_dir().join("bundled-assets");
        match unpack_embedded_assets(
            &base,
            EMBEDDED_KIT_ZIP,
            EMBEDDED_KIT3_ZIP,
            EMBEDDED_ACTIVITY_BUILDS,
        ) {
            Ok(root) => Some(root),
            Err(err) => {
                eprintln!(
                    "[assets] Could not unpack the bundled Activity Kit into {}: {}",
                    base.display(),
                    err
                );
                None
            }
        }
    })
    .clone()
}

fn unpack_embedded_assets(
    base: &Path,
    kit4_zip: &[u8],
    kit3_zip: &[u8],
    builds_json: &[u8],
) -> Result<PathBuf, String> {
    let mut hasher = Sha256::new();
    hasher.update(kit4_zip);
    hasher.update(kit3_zip);
    hasher.update(builds_json);
    let stamp: String = hasher
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{:02x}", b))
        .collect();
    let root = base.join(&stamp);
    let done = root.join(".complete");
    if done.is_file()
        && root
            .join(STANDARD_KIT_DIR)
            .join("Start-Bench.ps1")
            .is_file()
        && root
            .join(ALTERNATE_KIT_DIR)
            .join("Start-Bench.ps1")
            .is_file()
    {
        return Ok(root);
    }
    if root.exists() {
        fs::remove_dir_all(&root).map_err(|e| format!("clear {}: {}", root.display(), e))?;
    }
    fs::create_dir_all(&root).map_err(|e| format!("create {}: {}", root.display(), e))?;
    fs::write(root.join("activity-bench-kit.zip"), kit4_zip).map_err(|e| e.to_string())?;
    fs::write(root.join("activity-builds.json"), builds_json).map_err(|e| e.to_string())?;
    unpack_kit_zip(kit4_zip, "activity-bench-kit", &root.join(STANDARD_KIT_DIR))?;
    unpack_kit_zip(kit3_zip, "kit3", &root.join(ALTERNATE_KIT_DIR))?;
    fs::write(&done, &stamp).map_err(|e| e.to_string())?;
    Ok(root)
}

/// Extracts the files under `prefix/` in a kit zip into `dest`.
fn unpack_kit_zip(bytes: &[u8], prefix: &str, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("create {}: {}", dest.display(), e))?;
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let Ok(rel) = rel.strip_prefix(prefix) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let dst = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out =
            fs::File::create(&dst).map_err(|e| format!("write {}: {}", dst.display(), e))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|e| format!("write {}: {}", dst.display(), e))?;
    }
    Ok(())
}

fn copy_if_changed(src: &Path, dst: &Path) -> Result<bool, String> {
    if !src.is_file() {
        return Ok(false);
    }
    if let (Ok(src_path), Ok(dst_path)) = (fs::canonicalize(src), fs::canonicalize(dst)) {
        if src_path == dst_path {
            return Ok(false);
        }
    }
    if let (Ok(a), Ok(b)) = (fs::read(src), fs::read(dst)) {
        if a == b {
            return Ok(false);
        }
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Could not create {}: {}", parent.display(), err))?;
    }
    let file_name = dst.file_name().and_then(|s| s.to_str()).unwrap_or("asset");
    let tmp = dst.with_file_name(format!("{}.dora-sync.tmp", file_name));
    fs::copy(src, &tmp).map_err(|err| {
        format!(
            "Could not copy {} to {}: {}",
            src.display(),
            tmp.display(),
            err
        )
    })?;
    if dst.exists() {
        if let Err(err) = fs::remove_file(dst) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("Could not replace {}: {}", dst.display(), err));
        }
    }
    fs::rename(&tmp, dst)
        .map_err(|err| format!("Could not finalize {}: {}", dst.display(), err))?;
    Ok(true)
}

fn update_activity_catalog(root: &Path) -> Result<bool, String> {
    let path = root.join("builds").join("catalog.txt");
    if !path.is_file() {
        return Ok(false);
    }
    let original = fs::read_to_string(&path)
        .map_err(|err| format!("Could not read {}: {}", path.display(), err))?;
    let mut updated = String::new();
    for segment in original.split_inclusive('\n') {
        let line = segment.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();
        let mut drop_line = false;
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let fields: Vec<&str> = trimmed.split('|').collect();
            if fields.len() >= 3
                && (is_removed_catalog_build(fields[0], fields[2])
                    || unsafe_build_reason(fields[0], fields[1], fields[2]).is_some())
            {
                drop_line = true;
            }
        }
        if !drop_line {
            updated.push_str(segment);
        }
    }
    if updated != original {
        fs::write(&path, updated)
            .map_err(|err| format!("Could not update {}: {}", path.display(), err))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn project_disk_guard_gb(project: &Value) -> f64 {
    project
        .get("disk_guard_gb")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .unwrap_or(RUN_GROWTH_LIMIT_GB)
        .clamp(1.0, 1000.0)
}

/// Every outbound telemetry send, upload, analytics call, crash report or heartbeat must check telemetry_enabled first.
fn telemetry_enabled(state: &Value) -> bool {
    state
        .get("telemetry_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn tree_bytes(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    walkdir::WalkDir::new(path)
        .into_iter()
        .filter_map(Result::ok)
        .filter_map(|entry| entry.metadata().ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum()
}

fn normalize_guard_roots(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| !p.as_os_str().is_empty() && p.exists())
        .map(|p| fs::canonicalize(&p).unwrap_or(p))
        .collect();
    roots.sort_by_key(|p| p.components().count());
    let mut kept: Vec<PathBuf> = Vec::new();
    for root in roots {
        if kept.iter().any(|parent| root.starts_with(parent)) {
            continue;
        }
        kept.push(root);
    }
    kept
}

#[cfg(windows)]
fn free_disk_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            lpDirectoryName: *const u16,
            lpFreeBytesAvailableToCaller: *mut u64,
            lpTotalNumberOfBytes: *mut u64,
            lpTotalNumberOfFreeBytes: *mut u64,
        ) -> i32;
    }
    let target = if path.exists() {
        path.to_path_buf()
    } else {
        path.ancestors()
            .find(|p| !p.as_os_str().is_empty() && p.exists())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
    };
    let wide: Vec<u16> = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut total_free) };
    if ok != 0 {
        Some(free)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn free_disk_bytes(_path: &Path) -> Option<u64> {
    None
}

fn check_disk_guard(
    roots: &[PathBuf],
    baseline: u64,
    growth_limit_gb: f64,
    min_free_gb: f64,
) -> Option<String> {
    for root in roots {
        if let Some(free) = free_disk_bytes(root) {
            let free_gb = free as f64 / (1024.0 * 1024.0 * 1024.0);
            if free_gb < min_free_gb {
                return Some(format!(
                    "Run stopped: the drive of {} is down to {:.1} GB free (the guard stops runs below {:.0} GB).",
                    root.display(), free_gb, min_free_gb
                ));
            }
        }
    }
    let current: u64 = roots.iter().map(|root| tree_bytes(root)).sum();
    let grown_gb = current.saturating_sub(baseline) as f64 / (1024.0 * 1024.0 * 1024.0);
    if grown_gb > growth_limit_gb {
        return Some(format!(
            "Run stopped: it wrote {:.0} GB to the kit and build folders (limit {:.0} GB). A build's shader cache is likely growing without end.",
            grown_gb, growth_limit_gb
        ));
    }
    None
}

async fn stop_guard_processes(stop_root: &Path, roots: &[PathBuf]) {
    if !stop_root.as_os_str().is_empty() {
        let _ = fs::write(
            stop_root.join("STOP"),
            "Run stopped by Dora Bench disk guard\n",
        );
    }
    let roots_literal = roots
        .iter()
        .map(|root| format!("'{}'", root.to_string_lossy().replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        "$roots=@({}); Get-CimInstance Win32_Process | Where-Object {{ $p=$_.ExecutablePath; $p -and ($roots | Where-Object {{ $p.StartsWith($_,[StringComparison]::OrdinalIgnoreCase) }}) }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}",
        roots_literal
    );
    let _ = no_window_async(&mut tokio::process::Command::new("powershell"))
        .args(["-NoProfile", "-Command", &script])
        .output()
        .await;
}

fn find_kit3_root(project: &Value) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let is_kit3_root = |p: &Path| {
        p.join("Start-Bench.ps1").is_file() && p.join("scripts").join("run_bench.ps1").is_file()
    };
    for var in ["BENCH_KIT3_ROOT", "DORA_KIT3_ROOT"] {
        if let Ok(env_kit) = std::env::var(var) {
            if !env_kit.trim().is_empty() {
                candidates.push(PathBuf::from(env_kit));
            }
        }
    }
    if let Some(assets) = find_bundled_assets_root(project) {
        candidates.push(assets.join("kit3"));
    }
    for key in ["kit3_root", "fairbench_root"] {
        if let Some(fb) = project.get(key).and_then(|v| v.as_str()) {
            if !fb.trim().is_empty() {
                candidates.push(PathBuf::from(fb));
            }
        }
    }
    let root = project_root(project);
    if !root.as_os_str().is_empty() {
        candidates.push(root.clone());
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| cwd.clone());
    for base in [cwd, exe_dir] {
        let mut cursor = Some(base.as_path());
        for _ in 0..6 {
            if let Some(dir) = cursor {
                candidates.push(dir.join("kit3"));
                candidates.push(dir.join("assets").join("kit3"));
                candidates.push(dir.join("bench-studio-rs").join("assets").join("kit3"));
                cursor = dir.parent();
            }
        }
    }
    candidates.into_iter().find(|p| is_kit3_root(p))
}

fn copy_missing_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("Could not create {}: {}", dst.display(), e))?;
    let entries =
        fs::read_dir(src).map_err(|e| format!("Could not read {}: {}", src.display(), e))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let name = entry.file_name();
        let to = dst.join(&name);
        if from.is_dir() {
            copy_missing_tree(&from, &to)?;
        } else if !to.is_file() {
            fs::copy(&from, &to)
                .map_err(|e| format!("Could not copy {}: {}", from.display(), e))?;
        }
    }
    Ok(())
}

fn sync_kit_config(src: &Path, dst: &Path) -> Result<(), String> {
    let read = |path: &Path| fs::read_to_string(path).map_err(|e| format!("Could not read {}: {}", path.display(), e));
    let installed = read(dst)?;
    let merged = merge_kit_config(&read(src)?, &installed);
    if merged == installed { return Ok(()); }
    fs::write(dst, merged).map_err(|e| format!("Could not write {}: {}", dst.display(), e))
}

fn kit_config_value(config: &str, name: &str) -> Option<String> {
    let prefix = format!("${} = '", name);
    config.lines()
        .find_map(|line| line.strip_prefix(prefix.as_str())?.trim_end().strip_suffix('\''))
        .map(|value| value.replace("''", "'"))
        .filter(|value| !value.trim().is_empty())
}

fn merge_kit_config(bundled: &str, installed: &str) -> String {
    let mut merged = bundled.to_string();
    for name in ["GameExe", "BuildsDir", "BenchPresentMon"] {
        let empty = format!("${} = ''", name);
        let at = if merged.starts_with(&empty) { Some(0) } else { merged.find(&format!("\n{}", empty)).map(|i| i + 1) };
        if let (Some(at), Some(value)) = (at, kit_config_value(installed, name)) {
            merged.replace_range(at..at + empty.len(), &format!("${} = '{}'", name, value.replace('\'', "''")));
        }
    }
    merged
}

fn stale_setup_version(info_text: &str) -> Option<String> {
    let info: Value = serde_json::from_str(info_text.trim_start_matches('\u{feff}')).ok()?;
    let text = |key: &str| info.get(key).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if info.get("ready").and_then(|v| v.as_bool()) != Some(true) || text("source").is_empty() { return None; }
    let has_prefix = match info.get("prefixes") {
        Some(Value::Array(items)) => items.iter().any(|p| p.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false)),
        Some(Value::String(single)) => !single.trim().is_empty(),
        _ => false,
    };
    if has_prefix { None } else { Some(text("version")) }
}

fn sync_kit3_tree(src: &Path, dst: &Path) -> Result<(), String> {
    const SKIP_TOP: &[&str] = &[
        "results",
        "zips",
        "gamelogs",
        "logs",
        "out",
        "failed_runs",
        "cache",
        "studio-logs",
    ];
    fs::create_dir_all(dst).map_err(|e| format!("Could not create {}: {}", dst.display(), e))?;
    let entries =
        fs::read_dir(src).map_err(|e| format!("Could not read {}: {}", src.display(), e))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if name_text == ".gitignore" {
            continue;
        }
        let to = dst.join(&name);
        if from.is_dir() {
            if SKIP_TOP.contains(&name_text.as_ref()) {
                continue;
            }
            if name_text == "saves" {
                sync_kit_saves(&from, &to)?;
                continue;
            }
            sync_kit3_tree(&from, &to)?;
        } else if name_text == "config.ps1" && to.is_file() {
            sync_kit_config(&from,&to)?;
        } else if !(name_text == "queue.txt" && to.is_file()) {
            copy_if_changed(&from, &to)?;
        }
    }
    Ok(())
}

/// Bundled kit folders under assets: the Standard Kit (main Activity Kit) runs kit 4,
/// the Alternate Kit runs kit 3.
const STANDARD_KIT_DIR: &str = "kit4";
const ALTERNATE_KIT_DIR: &str = "kit3";
/// Save folders the passes load. Each is replaced whole when it differs from the bundled
/// copy, so an older kit's save versions never stay next to the current ones.
const REPLACED_SAVE_DIRS: &[&str] = &["prologue", "openworld"];

fn tree_matches(src: &Path, dst: &Path) -> bool {
    let list = |root: &Path| -> Option<Vec<(PathBuf, u64)>> {
        let mut out = Vec::new();
        for entry in walkdir::WalkDir::new(root).sort_by_file_name() {
            let entry = entry.ok()?;
            if entry.file_type().is_file() {
                let rel = entry.path().strip_prefix(root).ok()?.to_path_buf();
                out.push((rel, entry.metadata().ok()?.len()));
            }
        }
        Some(out)
    };
    match (list(src), list(dst)) {
        (Some(a), Some(b)) if a == b => a
            .iter()
            .all(|(rel, _)| fs::read(src.join(rel)).ok() == fs::read(dst.join(rel)).ok()),
        _ => false,
    }
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("Could not create {}: {}", dst.display(), e))?;
    let entries =
        fs::read_dir(src).map_err(|e| format!("Could not read {}: {}", src.display(), e))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to)
                .map_err(|e| format!("Could not copy {}: {}", from.display(), e))?;
        }
    }
    Ok(())
}

/// Saves of a bundled kit: the pass saves (prologue, openworld) are replaced whole when
/// they differ; any other save folder (city) is only filled in where files are missing.
fn sync_kit_saves(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("Could not create {}: {}", dst.display(), e))?;
    let entries =
        fs::read_dir(src).map_err(|e| format!("Could not read {}: {}", src.display(), e))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let name = entry.file_name();
        let to = dst.join(&name);
        if !from.is_dir() {
            if !to.exists() {
                copy_if_changed(&from, &to)?;
            }
            continue;
        }
        if REPLACED_SAVE_DIRS.contains(&name.to_string_lossy().as_ref()) {
            if !tree_matches(&from, &to) {
                if to.exists() {
                    fs::remove_dir_all(&to)
                        .map_err(|e| format!("Could not replace {}: {}", to.display(), e))?;
                }
                copy_tree(&from, &to)?;
            }
        } else {
            copy_missing_tree(&from, &to)?;
        }
    }
    Ok(())
}

/// Syncs an installed Standard Kit from the bundled kit 4 folder. Skips results, zips, logs
/// and the other run folders, an existing queue.txt and the per-build folders under
/// builds\<slug>\ (only the files directly in builds\ and builds\_auto\ are synced). Saves go
/// through `sync_kit_saves`.
fn sync_standard_kit_tree(src: &Path, dst: &Path) -> Result<(), String> {
    const SKIP_TOP: &[&str] = &[
        "results",
        "zips",
        "gamelogs",
        "logs",
        "out",
        "failed_runs",
        "cache",
        "studio-logs",
    ];
    fs::create_dir_all(dst).map_err(|e| format!("Could not create {}: {}", dst.display(), e))?;
    let entries =
        fs::read_dir(src).map_err(|e| format!("Could not read {}: {}", src.display(), e))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if name_text == ".gitignore" {
            continue;
        }
        let to = dst.join(&name);
        if from.is_dir() {
            match name_text.as_ref() {
                n if SKIP_TOP.contains(&n) => {}
                "saves" => sync_kit_saves(&from, &to)?,
                "builds" => {
                    fs::create_dir_all(&to)
                        .map_err(|e| format!("Could not create {}: {}", to.display(), e))?;
                    let builds = fs::read_dir(&from)
                        .map_err(|e| format!("Could not read {}: {}", from.display(), e))?;
                    for b in builds.flatten() {
                        let bfrom = b.path();
                        let bto = to.join(b.file_name());
                        if bfrom.is_file() {
                            copy_if_changed(&bfrom, &bto)?;
                        } else if b.file_name() == "_auto" {
                            sync_kit3_tree(&bfrom, &bto)?;
                        }
                    }
                }
                _ => sync_kit3_tree(&from, &to)?,
            }
        } else if name_text == "config.ps1" && to.is_file() {
            sync_kit_config(&from,&to)?;
        } else if !(name_text == "queue.txt" && to.is_file()) {
            copy_if_changed(&from, &to)?;
        }
    }
    Ok(())
}

/// Recreates a missing Standard Kit folder from the bundled kit 4. Only folders Dora owns
/// (under `<app data>\kits\`) are created; a missing linked kit elsewhere is left alone.
/// Returns true when the folder was created and synced.
fn ensure_standard_kit_root(root: &Path, assets: &Path) -> Result<bool, String> {
    ensure_standard_kit_root_in(root, assets, &app_data_dir().join("kits"))
}

fn ensure_standard_kit_root_in(
    root: &Path,
    assets: &Path,
    kits_base: &Path,
) -> Result<bool, String> {
    if root.as_os_str().is_empty()
        || root.join("Start-Bench.ps1").is_file()
        || !root.starts_with(kits_base)
    {
        return Ok(false);
    }
    if !assets
        .join(STANDARD_KIT_DIR)
        .join("Start-Bench.ps1")
        .is_file()
    {
        return Ok(false);
    }
    fs::create_dir_all(root).map_err(|e| format!("Could not create {}: {}", root.display(), e))?;
    sync_standard_kit_from_assets(assets, root)?;
    eprintln!(
        "[kit-sync] Recreated the missing Standard Kit folder {} from the bundled kit 4",
        root.display()
    );
    Ok(true)
}

/// Syncs `root` from the bundled Standard Kit (kit 4) when the assets have one.
fn sync_standard_kit_from_assets(assets: &Path, root: &Path) -> Result<(), String> {
    let src = assets.join(STANDARD_KIT_DIR);
    if !src.join("Start-Bench.ps1").is_file() {
        return Ok(());
    }
    // The kit next to the exe is used in place: never sync a folder onto itself.
    if let (Ok(a), Ok(b)) = (fs::canonicalize(&src), fs::canonicalize(root)) {
        if a == b {
            return Ok(());
        }
    }
    sync_standard_kit_tree(&src, root)
}

fn resolve_build_folder(
    project: &Value,
    slug: &str,
    exe_path: &str,
    folder_override: &str,
) -> String {
    if !exe_path.is_empty() {
        let exe = Path::new(exe_path);
        if exe.is_file() {
            if let Some(parent) = exe.parent() {
                if parent.is_dir() {
                    return display_path(parent);
                }
            }
        }
    }
    if !folder_override.is_empty() {
        let folder = Path::new(folder_override);
        if folder.is_dir() {
            return display_path(folder);
        }
    }
    if slug.is_empty() || slug.contains(['/', '\\']) || slug == ".." {
        return String::new();
    }
    let mut kit_roots: Vec<PathBuf> = Vec::new();
    let root = project_root(project);
    if !root.as_os_str().is_empty() {
        kit_roots.push(root);
    }
    if let Some(kit3) = find_kit3_root(project) {
        kit_roots.push(kit3);
    }
    for root in kit_roots {
        let candidate = root.join("builds").join(slug);
        if candidate.is_dir() {
            return display_path(&candidate);
        }
    }
    String::new()
}

// Kits are read from the bundle but the Alternate runner executes in its user copy.
fn runner_root(project: &Value) -> Option<PathBuf> {
    if normalize_kit(project["test_kit"].as_str().unwrap_or_default()) == "kit3" {
        return Some(app_data_dir().join("kits").join(ALTERNATE_KIT_DIR));
    }
    let root = project_root(project);
    (!root.as_os_str().is_empty()).then_some(root)
}

fn active_zips_dir(project: &Value) -> Option<PathBuf> {
    Some(runner_root(project)?.join("zips"))
}

fn log_permission_reset_warning(message: impl AsRef<str>) {
    eprintln!("[permission-reset] Warning: {}", message.as_ref());
}

/// The account this process runs as, as USERDOMAIN\USERNAME (or USERNAME when no domain
/// is set), so icacls grant lines can name the interactive user.
fn current_user_account() -> Option<String> {
    std::env::var("USERDOMAIN")
        .ok()
        .map(|domain| domain.trim().to_string())
        .filter(|domain| !domain.is_empty())
        .zip(
            std::env::var("USERNAME")
                .ok()
                .map(|user| user.trim().to_string())
                .filter(|user| !user.is_empty()),
        )
        .map(|(domain, user)| format!("{}\\{}", domain, user))
        .or_else(|| {
            std::env::var("USERNAME")
                .ok()
                .map(|user| user.trim().to_string())
                .filter(|user| !user.is_empty())
        })
}

/// The inline PowerShell script the non-elevated reset runs: takeown without /A (only when
/// the process is already elevated, so a non-elevated call stays quiet) plus an explicit
/// full-control grant to this process's account. takeown /A hands ownership to the
/// Administrators group and a plain icacls /reset only restores inherited ACLs, which is
/// how the kit folders got locked before; /reset stays as the fallback for the rare case
/// where no account is known.
fn reset_kit_permissions_script(paths: &[PathBuf], account: Option<&str>) -> String {
    let existing: Vec<String> = paths
        .iter()
        .filter(|path| path.exists())
        .map(|path| format!("'{}'", path.to_string_lossy().replace('\'', "''")))
        .collect();
    if existing.is_empty() {
        return String::new();
    }
    format!(
        "$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)\nforeach ($p in @({})) {{\n    if (-not (Test-Path -LiteralPath $p)) {{ continue }}\n    if ($admin) {{ try {{ takeown /F $p /R /D Y 2>&1 | Out-Null; if ($LASTEXITCODE -ne 0) {{ Write-Warning \"permission reset: takeown failed for $p (exit $LASTEXITCODE)\" }} }} catch {{ Write-Warning \"permission reset: takeown failed for $p ($($_.Exception.Message))\" }} }}\n    try {{ {}; if ($LASTEXITCODE -ne 0) {{ Write-Warning \"permission reset: icacls failed for $p (exit $LASTEXITCODE)\" }} }} catch {{ Write-Warning \"permission reset: icacls failed for $p ($($_.Exception.Message))\" }}\n}}",
        existing.join(","),
        elevated_repair_grant_line(account)
    )
}

fn reset_kit_permissions(paths: &[PathBuf]) {
    let script = reset_kit_permissions_script(paths, current_user_account().as_deref());
    if script.is_empty() {
        return;
    }
    match no_window(&mut Command::new("powershell"))
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"])
        .arg(script)
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !output.status.success() {
                log_permission_reset_warning(format!(
                    "PowerShell reset exited with {}",
                    output.status
                ));
            }
            for line in stdout.lines().chain(stderr.lines()) {
                let trimmed = line.trim();
                if !trimmed.is_empty()
                    && (trimmed.contains("permission reset")
                        || trimmed.to_ascii_lowercase().contains("warning"))
                {
                    log_permission_reset_warning(trimmed);
                }
            }
        }
        Err(err) => {
            log_permission_reset_warning(format!("could not run PowerShell reset: {}", err))
        }
    }
}

/// Targets an elevated permission reset covers when the caller gives no explicit paths:
/// the output folders of every configured kit root, plus the Standard Kit's builds folder
/// (runner.json and the play scripts are read and rewritten around each run).
fn permission_repair_targets() -> Vec<PathBuf> {
    let st = read_state();
    let project = active_project(&st);
    let mut targets: Vec<PathBuf> = Vec::new();
    let standard = project_root(project);
    if !standard.as_os_str().is_empty() {
        targets.extend(kit_permission_reset_paths(false, &standard));
        targets.push(standard.join("builds"));
    }
    targets.extend(kit_permission_reset_paths(
        true,
        &app_data_dir().join("kits").join(ALTERNATE_KIT_DIR),
    ));
    targets
}

/// Base64 of the UTF-16LE encoding `powershell -EncodedCommand` expects, so the repair
/// script can reach an elevated window through Start-Process as one argument with no
/// spaces to quote.
fn utf16le_base64(text: &str) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = text
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(CHARS[(n >> 18) as usize & 63] as char);
        out.push(CHARS[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            CHARS[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            CHARS[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Runs takeown and an explicit icacls grant on `paths` in an elevated PowerShell window.
/// Start-Process -Verb RunAs makes Windows show the UAC prompt, and -Wait keeps the hidden
/// non-elevated caller blocked until the elevated reset finishes. The inner script travels
/// as an -EncodedCommand because Start-Process joins -ArgumentList with spaces, so a plain
/// -Command string with spaces would be split. takeown runs without /A so ownership goes to
/// the account running the elevated window instead of the Administrators group, and the
/// grant hands the interactive user full control (a plain icacls /reset would only restore
/// inherited ACLs, which can still leave the folder unwritable for a non-elevated user).
/// The grant account is captured from this non-elevated process before elevating, because
/// the elevated window can run under a different account.
/// The icacls line the elevated repair runs for one folder: an explicit full-control
/// grant to the interactive user's account when it is known, else the inherited-ACL
/// reset fallback.
fn elevated_repair_grant_line(account: Option<&str>) -> String {
    match account {
        Some(user) if !user.trim().is_empty() => {
            format!(
                "icacls $p /grant '{}:(OI)(CI)F' /T /C /Q 2>&1 | Out-Null",
                user.trim().replace('\'', "''")
            )
        }
        _ => "icacls $p /reset /T /C /Q 2>&1 | Out-Null".to_string(),
    }
}

/// The inner PowerShell script the elevated repair window runs: takeown without /A (so
/// ownership goes to the elevated account, not the Administrators group) and the icacls
/// grant line for the interactive user's account.
fn elevated_repair_script(paths: &[PathBuf], account: Option<&str>) -> String {
    let quoted: Vec<String> = paths
        .iter()
        .map(|path| format!("'{}'", path.to_string_lossy().replace('\'', "''")))
        .collect();
    format!(
        "foreach ($p in @({})) {{\n    if (-not (Test-Path -LiteralPath $p)) {{ continue }}\n    takeown /F $p /R /D Y 2>&1 | Out-Null\n    if ($LASTEXITCODE -ne 0) {{ Write-Warning ('takeown failed for ' + $p + ' (exit ' + $LASTEXITCODE + ')') }}\n    {}\n    if ($LASTEXITCODE -ne 0) {{ Write-Warning ('icacls failed for ' + $p + ' (exit ' + $LASTEXITCODE + ')') }}\n}}\nWrite-Host 'Permission reset finished.'",
        quoted.join(","),
        elevated_repair_grant_line(account)
    )
}

fn run_elevated_permission_reset(paths: &[PathBuf]) -> Result<(), String> {
    // The grant must name the interactive user's account, not the elevated window's
    // account, so it is captured from this non-elevated process before elevating.
    let account = current_user_account();
    let inner = elevated_repair_script(paths, account.as_deref());
    let outer = format!(
        "Start-Process powershell -Verb RunAs -Wait -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-EncodedCommand','{}'",
        utf16le_base64(&inner)
    );
    let output = no_window(&mut Command::new("powershell"))
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"])
        .arg(&outer)
        .stdin(std::process::Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!(
                "The elevated permission reset did not run (exit {}). If you cancelled the Windows prompt, nothing was changed. Detail: {}",
                output.status,
                stderr.trim()
            ))
        }
        Err(err) => Err(format!(
            "Could not start the elevated permission reset: {}",
            err
        )),
    }
}

/// The user-owned results root Dora falls back to when a kit's own results folder is
/// write-denied (os error 5): <LOCALAPPDATA>\DoraBench\results\<kit>-<hash>, one folder
/// per kit so two kits never share results.
fn results_fallback_root(kit_root: &Path) -> PathBuf {
    let base_local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/share"))
        })
        .unwrap_or_else(std::env::temp_dir);
    let kit_dir = kit_root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("kit");
    let clean: String = kit_dir
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let clean = clean.trim_matches('-');
    let base = if clean.is_empty() {
        "kit".to_string()
    } else {
        clean.to_string()
    };
    let mut hasher = Sha256::new();
    hasher.update(kit_root.to_string_lossy().to_ascii_lowercase().as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    base_local
        .join("DoraBench")
        .join("results")
        .join(format!("{}-{}", base, &digest[..8]))
}

/// The fallback results root persisted for this project, when it still exists.
fn persisted_results_fallback(project: &Value) -> Option<PathBuf> {
    let raw = project
        .get("results_fallback_dir")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    if path.is_dir() {
        Some(path)
    } else {
        None
    }
}

/// Records the fallback results root for the active project so later runs reuse it.
fn persist_results_fallback(fallback: &Path) {
    let mut st = read_state();
    let idx = active_index(&st);
    st["projects"][idx]["results_fallback_dir"] = json!(fallback.to_string_lossy().to_string());
    let _ = write_state(&st);
}

/// The results root a run should use: when the kit's own results folder probe fails with
/// Access is denied (os error 5), a user-owned fallback folder so the run can start
/// without a UAC prompt; Fix Permissions (Admin) stays available to reclaim the original.
/// Other probe failures (read-only, missing parent) block the run with the usual STOP.
enum ResultsRoot {
    Default,
    Fallback(PathBuf),
    Blocked(String),
}

fn resolve_results_root(kit_root: &Path, project: &Value) -> (ResultsRoot, Vec<String>) {
    let default_root = kit_root.join("results");
    match probe_folder_writable_detailed(&default_root, "the kit results folder") {
        Ok(_) => (ResultsRoot::Default, Vec::new()),
        Err(blocked) => {
            if !blocked.permission_denied {
                // Read-only or missing parent: not the os error 5 case; keep the run
                // blocked with the usual STOP message.
                return (
                    ResultsRoot::Blocked(blocked_stop_message(&[blocked])),
                    Vec::new(),
                );
            }
            let note = |root: &Path| {
                format!(
                    "NOTE: {} is not writable (Access is denied); results for this kit go to {}.",
                    display_path(&blocked.path),
                    display_path(root)
                )
            };
            if let Some(existing) = persisted_results_fallback(project) {
                if probe_folder_writable_detailed(&existing, "the fallback results folder").is_ok()
                {
                    let note_text = note(&existing);
                    return (ResultsRoot::Fallback(existing), vec![note_text]);
                }
            }
            let candidate = results_fallback_root(kit_root);
            if fs::create_dir_all(&candidate).is_err()
                || probe_folder_writable_detailed(&candidate, "the fallback results folder")
                    .is_err()
            {
                return (ResultsRoot::Blocked(format!(
                    "STOP: {}. The user-owned fallback folder could not be created either. Use Fix Permissions (Admin) to reclaim the original, or move the kit to a folder your Windows account owns.",
                    blocked.message
                )), Vec::new());
            }
            let note_text = note(&candidate);
            persist_results_fallback(&candidate);
            (ResultsRoot::Fallback(candidate), vec![note_text])
        }
    }
}

/// Repairs kit folders a non-elevated Dora cannot write to (Access is denied, os error 5)
/// because an earlier elevated run created them: runs an elevated takeown and icacls
/// reset, then re-probes every folder. With no `paths`, it covers the current project's
/// kit roots. Returns per-folder results so the UI can show what is still blocked.
fn repair_results_permissions(paths: Option<Vec<String>>) -> Value {
    let mut requested: Vec<PathBuf> = paths
        .into_iter()
        .flatten()
        .map(|path| PathBuf::from(path.trim()))
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    if requested.is_empty() {
        requested = permission_repair_targets();
    }
    let existing: Vec<PathBuf> = requested.into_iter().filter(|path| path.is_dir()).collect();
    if existing.is_empty() {
        return json!({"ok": false, "message": "No existing kit folders were found to repair."});
    }
    if let Err(message) = run_elevated_permission_reset(&existing) {
        return json!({"ok": false, "message": message});
    }
    let mut results: Vec<Value> = Vec::new();
    let mut all_ok = true;
    for path in &existing {
        let probe = probe_folder_writable(path, "the repaired folder");
        let ok = probe.is_ok();
        if !ok {
            all_ok = false;
        }
        results.push(json!({
            "path": display_path(path),
            "ok": ok,
            "error": probe.err().unwrap_or_default(),
        }));
    }
    let message = if all_ok {
        "Permissions repaired. The kit folders are writable again.".to_string()
    } else {
        "The elevated reset finished, but some folders are still not writable. Move the kit to a folder your Windows account owns if the problem stays.".to_string()
    };
    json!({"ok": all_ok, "message": message, "results": results})
}

fn studio_extra_env(existing: &str) -> String {
    let mut parts: Vec<String> = existing
        .split(';')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let has = parts.iter().any(|part| {
        part.split_once('=')
            .map(|(name, _)| name.trim().eq_ignore_ascii_case("DARNER_NV_HEAP_OFFER"))
            .unwrap_or(false)
    });
    if !has {
        parts.push("DARNER_NV_HEAP_OFFER=0".to_string());
    }
    parts.join(";")
}

/// True when an installed victory-only build needs its launcher rebuilt with the
/// native mod hook, matching the check `register_installed_activity_build` enforces
/// at run time. Those cards show a Repair launcher action on the Builds page.
fn launcher_repair_needed(project: &Value, slug: &str, source: &str) -> bool {
    if source.trim().is_empty() {
        return false;
    }
    let root = project_root(project);
    let setup_text = fs::read_to_string(root.join("scripts").join("setup.ps1")).unwrap_or_default();
    if !safeguard::activity_kit_is_victory_only(&setup_text) {
        return false;
    }
    let work = paths::builds(project);
    if work.as_os_str().is_empty() {
        return false;
    }
    if !safeguard::activity_build_needs_larp(&work, slug, source) {
        return false;
    }
    if !safeguard::activity_build_requires_native_link(source) {
        return false;
    }
    match safeguard::installed_build(&work, slug) {
        Some(build) => build.get("viperLink").and_then(|v| v.as_bool()) != Some(true),
        None => false,
    }
}

fn project_builds(project: &Value) -> Vec<Value> {
    let work = paths::builds(project);
    let mut cards = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let queue = project
        .get("run_queue")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut add_card = |seen: &mut HashSet<String>,
                        slug: &str,
                        name: &str,
                        revision: &str,
                        exe_path: &str,
                        status: &str,
                        status_class: &str,
                        queued: bool,
                        queue_id: &str,
                        folder_override: &str,
                        nvidia_heap_mb: Option<u32>| {
        if slug.is_empty() || !seen.insert(slug.to_string()) {
            return;
        }
        let folder = resolve_build_folder(project, slug, exe_path, folder_override);
        let folder_available = !folder.is_empty();
        let has_exe = !exe_path.is_empty() && Path::new(exe_path).is_file();
        let final_status = if has_exe { status } else { "NOT_BUILT" };
        let final_class = if has_exe { status_class } else { "not-built" };
        let source = build_source_for(project, &json!({"slug": slug}), slug);
        let unsafe_reason = unsafe_build_reason(slug, name, &source);
        let blocked = unsafe_reason.is_some();
        let unsafe_reason_text = unsafe_reason.unwrap_or_default();
        cards.push(json!({
            "slug": slug,
            "name": name,
            "revision": if revision.is_empty() { "latest" } else { revision },
            "path": if exe_path.is_empty() { "not built yet" } else { exe_path },
            "folder": folder,
            "folderAvailable": folder_available,
            "status": final_status,
            "statusClass": final_class,
            "installed": has_exe && (final_status == "INSTALLED" || final_status == "LOCAL"),
            "local": has_exe && final_status == "LOCAL",
            "queued": queued,
            "queueItem": queue_id,
            "blocked": blocked,
            "unsafeReason": unsafe_reason_text,
            "needsLauncherRepair": launcher_repair_needed(project, slug, &source),
            "nvidia_heap_mb": nvidia_heap_mb,
        }));
    };
    for item in &queue {
        let slug = item.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        if slug.is_empty() {
            continue;
        }
        let qid = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or(slug);
        let mut revision = item
            .get("revision")
            .and_then(|v| v.as_str())
            .unwrap_or("latest")
            .to_string();
        let info_path = work.join("build-info").join(format!("{}.json", slug));
        let info = fs::read_to_string(&info_path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok());
        let mut exe_path = item
            .get("exe_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut status = "QUEUED";
        let mut status_class = "queued";
        if let Some(info) = info {
            if info.get("version").and_then(|v| v.as_str()).is_some() && revision == "latest" {
                revision = info["version"].as_str().unwrap_or("latest").to_string();
            }
            if exe_path.is_empty() {
                let run_exe = info.get("runExe").and_then(|v| v.as_str()).unwrap_or("");
                if !run_exe.is_empty() {
                    let candidate = work.join(format!("{}-run", slug)).join(run_exe);
                    if candidate.is_file() {
                        exe_path = candidate.to_string_lossy().to_string();
                    }
                } else if let Some(exe_hint) = info
                    .get("exe")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    let candidate = work.join(format!("{}-src", slug)).join(exe_hint);
                    if candidate.is_file() {
                        exe_path = candidate.to_string_lossy().to_string();
                    }
                }
            }
            if !exe_path.is_empty() && Path::new(&exe_path).is_file() {
                status = "INSTALLED";
                status_class = "installed";
            } else {
                status = "NOT_BUILT";
                status_class = "not-built";
            }
        }
        let heap = resolve_build_config(project, item, slug).nvidia_heap_mb;
        add_card(
            &mut seen,
            slug,
            name,
            &revision,
            &exe_path,
            status,
            status_class,
            true,
            qid,
            "",
            heap,
        );
    }
    for local in project
        .get("local_builds")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
    {
        let slug = local.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        let name = local.get("name").and_then(|v| v.as_str()).unwrap_or(slug);
        let rev = local
            .get("version")
            .or_else(|| local.get("commit"))
            .and_then(|v| v.as_str())
            .unwrap_or("local");
        let exe = local.get("exe").and_then(|v| v.as_str()).unwrap_or("");
        let queued_item = queue
            .iter()
            .find(|q| q.get("slug").and_then(|v| v.as_str()) == Some(slug));
        let heap = resolve_build_config(project, &local, slug).nvidia_heap_mb;
        add_card(
            &mut seen,
            slug,
            name,
            rev,
            exe,
            "LOCAL",
            "local",
            queued_item.is_some(),
            queued_item
                .and_then(|q| q.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or(""),
            local.get("root").and_then(|v| v.as_str()).unwrap_or(""),
            heap,
        );
    }
    if work.is_dir() {
        if let Ok(entries) = fs::read_dir(work.join("build-info")) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let slug = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                if slug.is_empty() || seen.contains(&slug) {
                    continue;
                }
                if let Ok(text) = fs::read_to_string(&path) {
                    if let Ok(info) =
                        serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
                    {
                        let ready = info.get("ready").and_then(|v| v.as_bool()).unwrap_or(false);
                        let run_exe = info.get("runExe").and_then(|v| v.as_str()).unwrap_or("");
                        let mut exe_path = if run_exe.is_empty() {
                            String::new()
                        } else {
                            let candidate = work.join(format!("{}-run", slug)).join(run_exe);
                            if candidate.is_file() {
                                candidate.to_string_lossy().to_string()
                            } else {
                                String::new()
                            }
                        };
                        if exe_path.is_empty() {
                            if let Some(exe_hint) = info
                                .get("exe")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                            {
                                let candidate = work.join(format!("{}-src", slug)).join(exe_hint);
                                if candidate.is_file() {
                                    exe_path = candidate.to_string_lossy().to_string();
                                }
                            }
                        }
                        if ready {
                            let name = info
                                .get("display")
                                .and_then(|v| v.as_str())
                                .unwrap_or(&slug);
                            let rev = info
                                .get("version")
                                .and_then(|v| v.as_str())
                                .unwrap_or("latest");
                            let has_exe = !exe_path.is_empty() && Path::new(&exe_path).is_file();
                            let heap = resolve_build_config(project, &json!({"slug": slug}), &slug)
                                .nvidia_heap_mb;
                            add_card(
                                &mut seen,
                                &slug,
                                name,
                                rev,
                                &exe_path,
                                if has_exe { "INSTALLED" } else { "NOT_BUILT" },
                                if has_exe { "installed" } else { "not-built" },
                                false,
                                "",
                                "",
                                heap,
                            );
                        }
                    }
                }
            }
        }
    }
    cards
}

fn queue_rows(project: &Value) -> Vec<Value> {
    project.get("run_queue").and_then(|v| v.as_array()).cloned().unwrap_or_default()
        .into_iter().map(|item| {
            let kit_raw = item.get("test_kit").and_then(|v| v.as_str()).unwrap_or("standard");
            let paused = item.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
            let status = if paused {
                "Paused".to_string()
            } else {
                let s = item.get("status").and_then(|v| v.as_str()).unwrap_or("queued");
                let mut chars = s.chars();
                match chars.next() {
                    Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                    None => "Queued".into(),
                }
            };
            json!({
                "id": item.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                "slug": item.get("slug").and_then(|v| v.as_str()).unwrap_or(""),
                "name": item.get("name").or_else(|| item.get("slug")).and_then(|v| v.as_str()).unwrap_or(""),
                "revision": item.get("revision").and_then(|v| v.as_str()).unwrap_or("latest"),
                "testKit": kit_label(kit_raw),
                "testKitKey": normalize_kit(kit_raw), "profile":queue_profile(project,&item),
                "status": status,
                "lastResult": item.get("last_result").and_then(|v| v.as_str()).unwrap_or(""),
                "paused": paused,
                "nvidia_heap_mb": resolve_build_config(project, &item, item.get("slug").and_then(|v| v.as_str()).unwrap_or("")).nvidia_heap_mb,
            })
        }).collect()
}

fn command_output_with_timeout(program: &str, args: &[&str], timeout_ms: u64) -> Option<String> {
    let mut child = no_window(&mut Command::new(program))
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                if let Some(mut out) = child.stdout.take() {
                    let mut text = String::new();
                    if std::io::Read::read_to_string(&mut out, &mut text).is_ok() {
                        return Some(text);
                    }
                }
                return None;
            }
            Ok(None) => {
                if started.elapsed() >= Duration::from_millis(timeout_ms) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn json_find_number(node: &Value, names: &[&str]) -> Option<f64> {
    match node {
        Value::Object(map) => {
            for (key, value) in map {
                let norm: String = key
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_lowercase();
                if names.iter().any(|name| *name == norm) {
                    let num = match value {
                        Value::Number(n) => n.as_f64(),
                        Value::String(s) => s.trim().parse::<f64>().ok(),
                        Value::Object(o) => o.get("value").and_then(|v| {
                            v.as_f64()
                                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                        }),
                        _ => None,
                    };
                    if num.is_some() {
                        return num;
                    }
                }
            }
            for value in map.values() {
                if let Some(num) = json_find_number(value, names) {
                    return Some(num);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(|item| json_find_number(item, names)),
        _ => None,
    }
}

fn probe_gpu_memory_mb() -> Option<f64> {
    static CACHE: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        if let Some(out) = command_output_with_timeout(
            "nvidia-smi",
            &["--query-gpu=memory.total", "--format=csv,noheader,nounits"],
            2500,
        ) {
            for line in out.lines() {
                let first = line.split(',').next().unwrap_or("").trim();
                if let Ok(value) = first.parse::<f64>() {
                    if value > 0.0 {
                        return Some(value);
                    }
                }
            }
        }
        if let Some(out) = command_output_with_timeout(
            "amd-smi",
            &["metric", "--gpu", "0", "--mem-usage", "--json"],
            2000,
        ) {
            if let Ok(val) = serde_json::from_str::<Value>(out.trim_start_matches('\u{feff}')) {
                if let Some(mut value) = json_find_number(
                    &val,
                    &["vramtotal", "totalvram", "memorytotal", "memtotal", "total"],
                ) {
                    if value > 1048576.0 {
                        value = (value / 1048576.0).round();
                    }
                    if value > 0.0 {
                        return Some(value);
                    }
                }
            }
        }
        let ps_script = r#"$k=Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' -Name HardwareInformation.qwMemorySize -ErrorAction SilentlyContinue | Sort-Object { $_.'HardwareInformation.qwMemorySize' } -Descending | Select-Object -First 1; if($k){ [math]::Round([double]$k.'HardwareInformation.qwMemorySize'/1MB) }"#;
        if let Some(out) = command_output_with_timeout(
            "powershell",
            &["-NoProfile", "-NonInteractive", "-Command", ps_script],
            4000,
        ) {
            if let Ok(value) = out.trim().parse::<f64>() {
                if value > 0.0 {
                    return Some(value);
                }
            }
        }
        None
    })
}

fn normalize_results_screen(screen: &mut Value) {
    let Some(spec) = screen
        .get_mut("systemSpecification")
        .and_then(|v| v.as_object_mut())
    else {
        return;
    };
    let normalized_ver = spec
        .get("Game Version")
        .and_then(|v| v.as_str())
        .map(|ver| {
            let trimmed = ver.trim();
            if trimmed.starts_with('v') || trimmed.starts_with('V') {
                let rest = trimmed.trim_start_matches(|c| c == 'v' || c == 'V');
                if rest.is_empty() {
                    trimmed.to_string()
                } else {
                    format!("v{}", rest)
                }
            } else if trimmed
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
            {
                format!("v{}", trimmed)
            } else {
                trimmed.to_string()
            }
        });
    if let Some(ver) = normalized_ver {
        if spec.get("Game Version").and_then(|v| v.as_str()) != Some(ver.as_str()) {
            spec.insert("Game Version".to_string(), json!(ver));
        }
    }
    let mem = spec.get("GPU Memory (MB)").and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
    });
    let needs_probe = match mem {
        None => true,
        Some(v) => v <= 0.0 || v == 4095.0 || v == 4096.0,
    };
    if needs_probe {
        if let Some(probe) = probe_gpu_memory_mb() {
            if probe > 0.0 {
                spec.insert("GPU Memory (MB)".to_string(), json!(probe.round() as i64));
            }
        }
    }
}

fn json_num(value: Option<&Value>) -> Option<f64> {
    let num = match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    num.filter(|n| n.is_finite())
}

fn json_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Retry metadata the PowerShell runner records in run_summary.json when an
/// automatic NVIDIA heap retry happens. Old result JSON without these
/// properties deserializes to defaults (no retry, no applied heap).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct RunRetryMetadata {
    /// True when the runner retried a failed build with an NVIDIA heap.
    #[serde(default, alias = "heapRetryUsed")]
    heap_retry_used: Option<bool>,
    /// Heap size in MB that was actually applied for the successful retry.
    #[serde(default, alias = "appliedNvidiaHeapMb")]
    applied_nvidia_heap_mb: Option<u32>,
    /// Exit code of the first attempt before the automatic retry.
    #[serde(default, alias = "initialExitCode")]
    initial_exit_code: Option<i32>,
}

impl RunRetryMetadata {
    fn merge(&mut self, other: RunRetryMetadata) {
        if self.heap_retry_used.is_none() {
            self.heap_retry_used = other.heap_retry_used;
        }
        if self.applied_nvidia_heap_mb.is_none() {
            self.applied_nvidia_heap_mb = other.applied_nvidia_heap_mb;
        }
        if self.initial_exit_code.is_none() {
            self.initial_exit_code = other.initial_exit_code;
        }
    }

    fn payload(&self) -> Value {
        json!({
            "heap_retry_used": self.heap_retry_used.unwrap_or(false),
            "applied_nvidia_heap_mb": self.applied_nvidia_heap_mb,
            "initial_exit_code": self.initial_exit_code,
        })
    }
}

fn json_bool(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(value) => Some(*value),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" => Some(false),
            _ => None,
        },
        Value::Number(number) => number.as_i64().map(|value| value != 0),
        _ => None,
    }
}

fn json_i32(value: Option<&Value>) -> Option<i32> {
    match value? {
        Value::Number(number) => number.as_i64().and_then(|value| i32::try_from(value).ok()),
        Value::String(text) => text.trim().parse::<i32>().ok(),
        _ => None,
    }
}

fn first_present<'a>(container: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| container.get(*key).filter(|value| !value.is_null()))
}

fn retry_metadata_from_container(container: &Value) -> RunRetryMetadata {
    RunRetryMetadata {
        heap_retry_used: json_bool(first_present(
            container,
            &["heap_retry_used", "heapRetryUsed"],
        )),
        applied_nvidia_heap_mb: json_u32(first_present(
            container,
            &["applied_nvidia_heap_mb", "appliedNvidiaHeapMb"],
        ))
        .filter(|mb| *mb > 0),
        initial_exit_code: json_i32(first_present(
            container,
            &["initial_exit_code", "initialExitCode"],
        )),
    }
}

fn extract_retry_metadata(value: &Value) -> RunRetryMetadata {
    let mut metadata = retry_metadata_from_container(value);
    for key in [
        "run_summary",
        "runSummary",
        "summary",
        "metadata",
        "retry",
        "heap_retry",
        "heapRetry",
    ] {
        if let Some(inner) = value.get(key) {
            metadata.merge(retry_metadata_from_container(inner));
        }
    }
    metadata
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn put_text(map: &mut serde_json::Map<String, Value>, key: &str, value: &str) {
    if !value.is_empty() {
        map.insert(key.to_string(), json!(value));
    }
}

/// Path as Explorer and the UI need it: no `\\?\` prefix (fs::canonicalize adds it) and no forward slashes.
fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy().to_string();
    if !cfg!(windows) {
        return text;
    }
    let text = text.replace('/', "\\");
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{}", rest);
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    text
}

fn is_zip_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("zip"))
        .unwrap_or(false)
}

fn file_modified_ms(path: &Path) -> Option<u64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

/// Stable id of an imported run: a hash of its ZIP path, so a rerun that overwrites the ZIP keeps its id.
fn result_run_id(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(display_path(path).to_lowercase().as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    digest[..16].to_string()
}

/// One pass summary discovered from result data, keyed by the id reported by the run.
#[derive(Clone, Default)]
struct PassData {
    id: String,
    summary: Value,
}

/// JSON read from one imported result ZIP or results folder (Alternate Kit or Standard Kit). Missing files stay Null.
#[derive(Default)]
struct ResultZip {
    screen: Value,
    gate: Value,
    fair: Value,
    /// Last pass summary in run order (else run.json), with its pass id: the history row.
    summary: Value,
    pass_name: String,
    passes: Vec<PassData>,
    run: Value,
    run_summary: Value,
    retry_metadata: RunRetryMetadata,
    run_info: Value,
    build_info: Value,
    pc_info: Value,
    /// GPU power limits and system model recorded by Dora when the run's ZIP was finalized.
    hw_meta: Value,
    metrics: Vec<Value>,
    has_png: bool,
}

impl ResultZip {
    fn runtime_summaries(&self) -> impl Iterator<Item = &Value> {
        self.passes
            .iter()
            .map(|p| &p.summary)
            .chain(std::iter::once(&self.run))
    }

    /// Retry metadata gathered from every parsed result JSON in this ZIP or
    /// results folder. Top-level metadata wins over nested copies.
    fn retry_metadata(&self) -> RunRetryMetadata {
        let mut metadata = self.retry_metadata.clone();
        for source in [
            &self.run_summary,
            &self.run,
            &self.summary,
            &self.screen,
            &self.gate,
            &self.fair,
            &self.run_info,
            &self.build_info,
            &self.pc_info,
        ] {
            metadata.merge(extract_retry_metadata(source));
        }
        for pass in &self.passes {
            metadata.merge(extract_retry_metadata(&pass.summary));
        }
        for metric in &self.metrics {
            metadata.merge(extract_retry_metadata(metric));
        }
        metadata
    }
}

fn looks_like_pass_summary(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    [
        "reached_world",
        "crashed",
        "avg_fps",
        "frametime_avg_fps",
        "frame_times",
        "p99_ms",
        "min_fps",
        "max_fps",
        "low1_fps",
        "low01_fps",
        "total_frames",
        "world_seconds",
        "frame_time_source",
        "ray_tracing",
        "vram_total_mb",
        "ram_ws_peak_mb",
        "freezes",
    ]
    .iter()
    .any(|key| obj.contains_key(*key))
}

fn pass_summary_from_run_row(row: &Value) -> Value {
    let Some(mut obj) = row.as_object().cloned() else {
        return Value::Null;
    };
    for (snake, camel) in [
        ("reached_world", "reachedWorld"),
        ("avg_fps", "avgFps"),
        ("total_frames", "totalFrames"),
        ("frame_time_source", "frameTimeSource"),
        ("ray_tracing", "rayTracing"),
        ("world_seconds", "worldSeconds"),
        ("p99_ms", "p99Ms"),
    ] {
        if !obj.contains_key(snake) {
            if let Some(value) = obj.get(camel).cloned().filter(|v| !v.is_null()) {
                obj.insert(snake.to_string(), value);
            }
        }
    }
    Value::Object(obj)
}

/// PresentMon per-pass metrics (`metrics_pass*.json`) as a pass summary in the kit's snake_case shape.
/// Frame-time percentiles invert to FPS: the slowest frame is the minimum FPS. Only keys with real
/// numbers are set, so a capture without frames never becomes a fake pass summary.
fn pass_summary_from_metrics(metric: &Value) -> Value {
    let Some(presentmon) = metric.get("presentmon").and_then(|v| v.as_object()) else {
        return Value::Null;
    };
    let mut obj = serde_json::Map::new();
    let mut put = |key: &str, value: Option<&Value>| {
        if let Some(num) = json_num(value) {
            obj.insert(key.to_string(), json!(num));
        }
    };
    put("avg_fps", presentmon.get("avgFps"));
    put("p99_ms", presentmon.get("p99Ms"));
    put("low1_fps", presentmon.get("low1Fps"));
    put("low01_fps", presentmon.get("low01Fps"));
    let max_ms = json_num(presentmon.get("maxMs"));
    let min_ms = json_num(presentmon.get("minMs"));
    if max_ms.filter(|ms| *ms > 0.0).is_some() {
        obj.insert(
            "min_fps".to_string(),
            json!(round2(1000.0 / max_ms.unwrap())),
        );
    }
    if min_ms.filter(|ms| *ms > 0.0).is_some() {
        obj.insert(
            "max_fps".to_string(),
            json!(round2(1000.0 / min_ms.unwrap())),
        );
    }
    let frames = json_num(presentmon.get("validFrames"))
        .or_else(|| json_num(presentmon.get("applicationFrames")));
    if let Some(frames) = frames.filter(|frames| *frames > 0.0) {
        obj.insert("total_frames".to_string(), json!(frames));
    }
    if obj.is_empty() {
        Value::Null
    } else {
        Value::Object(obj)
    }
}

/// Feeds PresentMon metrics of one pass into the discovered pass list. A pass the summaries already
/// cover keeps its own numbers; the metrics only fill numeric keys the summary lacks.
fn discover_metrics_pass_summary(
    val: &Value,
    discovered: &mut Vec<PassData>,
    seen: &mut HashSet<String>,
) {
    let summary = pass_summary_from_metrics(val);
    if summary.is_null() {
        return;
    }
    let id = json_text(val.get("pass"));
    if id.is_empty() {
        return;
    }
    if let Some(pass) = discovered.iter_mut().find(|pass| pass.id == id) {
        if let (Some(target), Some(source)) = (pass.summary.as_object_mut(), summary.as_object()) {
            for (key, value) in source {
                let missing = target.get(key).and_then(|v| json_num(Some(v))).is_none();
                if missing {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
        return;
    }
    if seen.insert(id.clone()) {
        discovered.push(PassData { id, summary });
    }
}

fn order_result_passes(discovered: Vec<PassData>, run_summary: &Value) -> Vec<PassData> {
    if let Some(rows) = run_summary
        .get("passes")
        .and_then(|v| v.as_array())
        .filter(|rows| !rows.is_empty())
    {
        let mut ordered = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for row in rows {
            let (id, fallback) = if let Some(text) = row.as_str() {
                (text.trim().to_string(), None)
            } else if row.is_object() {
                (
                    row.get("pass")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    Some(pass_summary_from_run_row(row)),
                )
            } else {
                (String::new(), None)
            };
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            let summary = discovered
                .iter()
                .find(|pass| pass.id == id)
                .map(|pass| pass.summary.clone())
                .or(fallback)
                .unwrap_or(Value::Null);
            ordered.push(PassData { id, summary });
        }
        if !ordered.is_empty() {
            return ordered;
        }
    }
    // The Standard Kit writes `passes` as a map of pass id to row, keyed by pass order.
    if let Some(map) = run_summary
        .get("passes")
        .and_then(|v| v.as_object())
        .filter(|map| !map.is_empty())
    {
        let mut rows: Vec<(&String, &Value)> = map.iter().collect();
        rows.sort_by_key(|(_, row)| row.get("pass").and_then(|v| v.as_i64()).unwrap_or(i64::MAX));
        let mut ordered = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (key, row) in rows {
            let id = row
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| key.trim().to_string());
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            let summary = discovered
                .iter()
                .find(|pass| pass.id == id)
                .map(|pass| pass.summary.clone())
                .or_else(|| Some(pass_summary_from_run_row(row)))
                .unwrap_or(Value::Null);
            ordered.push(PassData { id, summary });
        }
        if !ordered.is_empty() {
            return ordered;
        }
    }
    let mut ordered = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for pass in discovered {
        if !pass.id.is_empty() && seen.insert(pass.id.clone()) {
            ordered.push(pass);
        }
    }
    ordered
}

fn apply_result_json(
    data: &mut ResultZip,
    base: &str,
    val: Value,
    discovered: &mut Vec<PassData>,
    seen: &mut HashSet<String>,
) {
    data.retry_metadata.merge(extract_retry_metadata(&val));
    let lower = base.to_ascii_lowercase();
    match lower.as_str() {
        "results_screen.json" => data.screen = val,
        "gate_receipt.json" => data.gate = val,
        "fair.json" => data.fair = val,
        "run.json" => data.run = val,
        "run_summary.json" => data.run_summary = val,
        "run-info.json" => data.run_info = val,
        "build-info.json" => data.build_info = val,
        "pc-info.json" => data.pc_info = val,
        "hw-meta.json" => data.hw_meta = val,
        _ if lower.starts_with("metrics_pass") && lower.ends_with(".json") => {
            data.metrics.push(val.clone());
            discover_metrics_pass_summary(&val, discovered, seen);
        }
        _ if lower.ends_with(".json") && looks_like_pass_summary(&val) => {
            let id = base[..base.len() - 5].trim().to_string();
            if !id.is_empty() && seen.insert(id.clone()) {
                discovered.push(PassData { id, summary: val });
            }
        }
        _ => {}
    }
}

fn finish_result_data(data: &mut ResultZip, discovered: Vec<PassData>) {
    data.passes = order_result_passes(discovered, &data.run_summary);
    if let Some(last) = data
        .passes
        .iter()
        .rev()
        .find(|pass| !pass.summary.is_null())
    {
        data.pass_name = last.id.clone();
        data.summary = last.summary.clone();
    } else {
        data.pass_name.clear();
        if !data.run.is_null() {
            data.summary = data.run.clone();
        }
    }
}

fn read_result_zip(path: &Path) -> Option<ResultZip> {
    let file = fs::File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let names: Vec<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
        .collect();
    let mut data = ResultZip::default();
    let mut discovered: Vec<PassData> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for name in names {
        let base = Path::new(&name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if base.eq_ignore_ascii_case("results_screen.png") {
            data.has_png = true;
            continue;
        }
        if !base.to_ascii_lowercase().ends_with(".json") {
            continue;
        }
        let Ok(mut entry) = archive.by_name(&name) else {
            continue;
        };
        let mut text = String::new();
        if std::io::Read::read_to_string(&mut entry, &mut text).is_err() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
            continue;
        };
        apply_result_json(&mut data, base, val, &mut discovered, &mut seen);
    }
    finish_result_data(&mut data, discovered);
    let recognized = data.has_png
        || !data.metrics.is_empty()
        || !data.passes.is_empty()
        || [
            &data.screen,
            &data.summary,
            &data.run_summary,
            &data.gate,
            &data.fair,
        ]
        .iter()
        .any(|v| v.is_object());
    recognized.then_some(data)
}

/// Results-folder counterpart to `read_result_zip`: discovers pass summaries by content, not by fixed file names.
fn read_result_folder(path: &Path) -> Option<ResultZip> {
    let entries = fs::read_dir(path).ok()?;
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    let mut data = ResultZip::default();
    let mut discovered: Vec<PassData> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for file in files {
        let base = file.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if base.eq_ignore_ascii_case("results_screen.png") {
            data.has_png = true;
            continue;
        }
        if !base.to_ascii_lowercase().ends_with(".json") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
            continue;
        };
        apply_result_json(&mut data, base, val, &mut discovered, &mut seen);
    }
    finish_result_data(&mut data, discovered);
    Some(data)
}

fn preset_label(value: &str) -> String {
    let text = value.trim();
    match text.to_ascii_lowercase().replace(' ', "-").as_str() {
        "series-s" => "Series S".to_string(),
        "series-x" => "Series X".to_string(),
        _ => text.to_string(),
    }
}

fn preset_from_stem(stem: &str) -> String {
    let lower = stem.to_ascii_lowercase();
    if lower.contains("series-s") || lower.ends_with("-ss") {
        "Series S".to_string()
    } else if lower.contains("series-x") || lower.ends_with("-sx") {
        "Series X".to_string()
    } else {
        String::new()
    }
}

/// Build name and version from a result ZIP name: `<name>-ss` or `fairbench_<name>_<version>_series-s`.
fn build_from_stem(stem: &str) -> (String, String) {
    let name = stem.trim_end_matches("-ss").trim_end_matches("-sx");
    let Some(rest) = name.strip_prefix("fairbench_") else {
        return (name.to_string(), String::new());
    };
    let core = match rest.find("_series-") {
        Some(pos) => &rest[..pos],
        None => rest,
    };
    match core.rsplit_once('_') {
        Some((build, version)) => (build.to_string(), version.to_string()),
        None => (core.to_string(), String::new()),
    }
}

/// Build name, version or tag, and short commit of one imported run.
fn result_run_build(data: &ResultZip, stem: &str) -> (String, String, String) {
    let (stem_name, stem_version) = build_from_stem(stem);
    if !data.build_info.is_null() {
        let mut name = json_text(data.build_info.get("display"));
        if name.is_empty() {
            name = json_text(data.build_info.get("name"));
        }
        if name.is_empty() {
            name = stem_name;
        }
        let commit: String = json_text(data.build_info.get("commit"))
            .chars()
            .take(8)
            .collect();
        return (name, json_text(data.build_info.get("version")), commit);
    }
    let tag = json_text(
        data.screen
            .pointer("/systemSpecification/Build Commit & Tag"),
    );
    if let Some((name, reference)) = tag.split_once('@') {
        let name = name.trim().to_string();
        let reference = reference.trim().to_string();
        if !name.is_empty() {
            let is_hash = reference.len() >= 7 && reference.chars().all(|c| c.is_ascii_hexdigit());
            if is_hash {
                let commit: String = reference.chars().take(8).collect();
                return (name, String::new(), commit);
            }
            return (name, reference, String::new());
        }
    }
    (stem_name, stem_version, String::new())
}

fn result_run_preset(data: &ResultZip, stem: &str) -> String {
    let candidates = [
        data.screen.pointer("/settings/Preset Name"),
        data.fair.get("profile"),
        data.fair.get("console"),
    ];
    for value in candidates {
        let label = preset_label(&json_text(value));
        if !label.is_empty() {
            return label;
        }
    }
    for summary in data.runtime_summaries() {
        let label = preset_label(&json_text(summary.get("console")));
        if !label.is_empty() {
            return label;
        }
    }
    preset_from_stem(stem)
}

/// When the run happened, as the ISO text stored in the ZIP (UTC for Alternate Kit, local time for the Standard Kit).
fn result_run_date(data: &ResultZip) -> String {
    let finished = [
        data.screen.get("generatedUtc"),
        data.run_summary.get("finishedUtc"),
        data.run_summary.get("startedUtc"),
    ];
    for value in finished {
        let text = json_text(value);
        if !text.is_empty() {
            return text;
        }
    }
    let mut last_pass = String::new();
    for summary in data.runtime_summaries() {
        let started = json_text(summary.get("started"));
        if started > last_pass {
            last_pass = started;
        }
    }
    if last_pass.is_empty() {
        json_text(data.run_info.get("started"))
    } else {
        last_pass
    }
}

fn result_run_status(data: &ResultZip) -> String {
    let overall = json_text(data.run_summary.get("overallStatus"))
        .to_lowercase()
        .replace('_', " ");
    let mut chars = overall.chars();
    if let Some(first) = chars.next() {
        return first.to_uppercase().collect::<String>() + chars.as_str();
    }
    let crashed = data.runtime_summaries().any(|summary| {
        summary
            .get("crashed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    });
    let status = if crashed {
        "Crashed"
    } else if !data.summary.is_null() {
        "Completed"
    } else if !data.screen.is_null() {
        "Recorded"
    } else {
        "No summary"
    };
    status.to_string()
}

fn summary_avg_fps(summary: &Value) -> Option<f64> {
    json_num(summary.get("avg_fps"))
        .or_else(|| json_num(summary.get("frametime_avg_fps")))
        .or_else(|| json_num(summary.pointer("/frame_times/avg_fps")))
}

fn summary_p99_ms(summary: &Value) -> Option<f64> {
    json_num(summary.get("p99_ms")).or_else(|| json_num(summary.pointer("/frame_times/p99_ms")))
}

/// Worst P99 frame time over the passes: per-pass metrics when the ZIP has them, else the pass summaries.
fn result_run_p99_ms(data: &ResultZip) -> Option<f64> {
    let metrics = data
        .metrics
        .iter()
        .filter_map(|m| json_num(m.pointer("/presentmon/p99Ms")))
        .reduce(f64::max);
    if metrics.is_some() {
        return metrics;
    }
    let mut worst: Option<f64> = None;
    for summary in data.runtime_summaries() {
        if let Some(p99) = summary_p99_ms(summary) {
            worst = Some(worst.map(|w| w.max(p99)).unwrap_or(p99));
        }
    }
    worst
}

fn summary_pass_row(name: &str, summary: &Value) -> Value {
    let crashed = summary
        .get("crashed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // An explicit pass status from the runner wins: a partial route or skipped
    // pass must not be presented as COMPLETED just because it did not crash.
    let explicit = json_text(summary.get("status")).to_ascii_uppercase();
    let status = if crashed {
        "CRASHED".to_string()
    } else if !explicit.is_empty() {
        explicit
    } else {
        "COMPLETED".to_string()
    };
    json!({
        "pass": name,
        "avgFps": summary_avg_fps(summary),
        "minFps": json_num(summary.get("min_fps")),
        "maxFps": json_num(summary.get("max_fps")),
        "low1Fps": json_num(summary.get("low1_fps")),
        "low01Fps": json_num(summary.get("low01_fps")),
        "frames": json_num(summary.get("total_frames")),
        "timeSec": json_num(summary.get("world_seconds")),
        "status": status,
    })
}

/// Detail data in the results_screen.json shape for ZIPs without that file, built from the kit's pass summaries.
/// Totals follow the Alternate Kit pass summaries: time-weighted average FPS, and the worst pass for Min, 1% and 0.1% Low.
fn summary_results_screen(data: &ResultZip, stem: &str, preset: &str) -> Value {
    let passes: Vec<Value> = data
        .passes
        .iter()
        .filter(|pass| !pass.summary.is_null())
        .map(|pass| summary_pass_row(&pass.id, &pass.summary))
        .collect();

    let column = |key: &str| -> Vec<f64> {
        passes
            .iter()
            .filter_map(|row| json_num(row.get(key)))
            .collect()
    };
    let lowest = |key: &str| -> Option<f64> { column(key).into_iter().reduce(f64::min) };
    let highest = |key: &str| -> Option<f64> { column(key).into_iter().reduce(f64::max) };
    let total = |key: &str| -> Option<f64> { column(key).into_iter().reduce(|a, b| a + b) };

    let mut rated: Vec<(f64, f64)> = Vec::new();
    for row in &passes {
        if let Some(avg) = json_num(row.get("avgFps")) {
            rated.push((avg, json_num(row.get("timeSec")).unwrap_or(0.0)));
        }
    }
    let timed = rated.iter().all(|pass| pass.1 > 0.0);
    let mut weighted = 0.0_f64;
    let mut weight = 0.0_f64;
    for (avg, secs) in &rated {
        let share = if timed { *secs } else { 1.0 };
        weighted += *avg * share;
        weight += share;
    }
    let average = if weight > 0.0 {
        Some(round2(weighted / weight))
    } else {
        None
    };

    let (name, version, commit) = result_run_build(data, stem);
    let reference = if version.is_empty() {
        commit
    } else if commit.is_empty() {
        version.clone()
    } else {
        format!("{} ({})", version, commit)
    };
    let build_tag = if reference.is_empty() {
        name
    } else {
        format!("{} @ {}", name, reference)
    };
    let gpus = data
        .pc_info
        .get("gpus")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    // Virtual display adapters can come first in the kit's list: prefer a real GPU vendor.
    let gpu = gpus
        .iter()
        .find(|g| {
            let gpu_name = json_text(g.get("name")).to_ascii_lowercase();
            ["nvidia", "geforce", "amd", "radeon", "intel"]
                .iter()
                .any(|vendor| gpu_name.contains(*vendor))
        })
        .or_else(|| gpus.first())
        .cloned()
        .unwrap_or(Value::Null);
    let vram_mb = data
        .passes
        .iter()
        .find_map(|pass| json_num(pass.summary.get("vram_total_mb")))
        .or_else(|| json_num(data.run.get("vram_total_mb")));

    let mut spec = serde_json::Map::new();
    put_text(&mut spec, "Game Version", &version);
    put_text(&mut spec, "Build Commit & Tag", &build_tag);
    put_text(&mut spec, "GPU Model", &json_text(gpu.get("name")));
    if let Some(mb) = vram_mb {
        spec.insert("GPU Memory (MB)".to_string(), json!(mb.round() as i64));
    }
    put_text(
        &mut spec,
        "GPU Driver Version",
        &json_text(gpu.get("driver")),
    );
    // Only the ZIP's own hw-meta.json feeds these rows, never the machine viewing the results.
    let recorded_hw =
        serde_json::from_value::<hw_meta::HwMeta>(data.hw_meta.clone()).unwrap_or_default();
    put_text(
        &mut spec,
        "GPU Power Limit",
        &hw_meta::power_label(&recorded_hw).unwrap_or_default(),
    );
    put_text(
        &mut spec,
        "System Manufacturer",
        recorded_hw.system_manufacturer.as_deref().unwrap_or(""),
    );
    put_text(
        &mut spec,
        "System Model",
        recorded_hw.system_model.as_deref().unwrap_or(""),
    );
    put_text(&mut spec, "CPU Model", &json_text(data.pc_info.get("cpu")));
    put_text(
        &mut spec,
        "System Memory (GB)",
        &json_text(data.pc_info.get("ramGb")),
    );
    put_text(
        &mut spec,
        "OS Name",
        &json_text(data.pc_info.get("windows")),
    );

    let mut settings = serde_json::Map::new();
    put_text(&mut settings, "Preset Name", preset);
    put_text(
        &mut settings,
        "Maximum FPS",
        &json_text(data.fair.get("fps")),
    );
    put_text(
        &mut settings,
        "Test Standard",
        &json_text(data.fair.get("standard")),
    );
    if let Some(own) = data.fair.get("ranOnOwnSettings").and_then(|v| v.as_bool()) {
        put_text(
            &mut settings,
            "Ran On Own Settings",
            if own { "Yes" } else { "No" },
        );
    }

    let mut ray_tracing = serde_json::Map::new();
    for pass in &data.passes {
        let value = json_text(pass.summary.get("ray_tracing"));
        if !value.is_empty() {
            ray_tracing.insert(pass.id.clone(), json!(value));
        }
    }

    let gate_status = |key: &str| -> Value {
        data.gate
            .pointer(&format!("/gates/{}/status", key))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let mut screen = json!({
        "runId": stem,
        "synthesized": true,
        "results": {
            "Average FPS": average,
            "Min FPS": lowest("minFps"),
            "Max FPS": highest("maxFps"),
            "1% Low FPS": lowest("low1Fps"),
            "0.1% Low FPS": lowest("low01Fps"),
            "Time": total("timeSec"),
            "Number of Frames": total("frames"),
            "Per-Pass Breakdown": passes,
        },
        "systemSpecification": spec,
        "settings": settings,
        "rayTracing": ray_tracing,
        "integrityGateStrip": {
            "G1": gate_status("G1"),
            "G2": gate_status("G2"),
            "G3": gate_status("G3"),
            "G4": gate_status("G4"),
            "Item 5": gate_status("Item5"),
            "consoleValuesHeld": data.fair.get("consoleValuesHeld").and_then(|v| v.as_bool()),
        },
    });
    if let Some(obj) = screen.as_object_mut() {
        if let Some(meta_obj) = data.retry_metadata().payload().as_object() {
            for (key, value) in meta_obj {
                obj.insert(key.clone(), value.clone());
            }
        }
    }
    screen
}

/// The screen a run shows: its results_screen.json when present, else one synthesized from the
/// pass summaries. A real screen that lacks numbers (or rows) gets them filled in from the
/// synthesized data, so PresentMon metrics reach the UI even when the screen JSON does not carry them.
fn display_results_screen(data: &ResultZip, stem: &str, profile: &str) -> Value {
    let synthesized = summary_results_screen(data, stem, profile);
    if data.screen.is_null() {
        return synthesized;
    }
    let mut screen = data.screen.clone();
    let synth_results = synthesized
        .get("results")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let Some(obj) = screen.as_object_mut() else {
        return screen;
    };
    merge_recorded_hw_spec(obj, &synthesized);
    match obj.get_mut("results").and_then(|v| v.as_object_mut()) {
        Some(target) => {
            for key in [
                "Average FPS",
                "Min FPS",
                "Max FPS",
                "1% Low FPS",
                "0.1% Low FPS",
                "Time",
                "Number of Frames",
            ] {
                let missing = target.get(key).map(|v| v.is_null()).unwrap_or(true);
                if missing {
                    if let Some(value) = synth_results.get(key).filter(|v| !v.is_null()) {
                        target.insert(key.to_string(), value.clone());
                    }
                }
            }
            let rows_empty = target
                .get("Per-Pass Breakdown")
                .and_then(|v| v.as_array())
                .map(|rows| rows.is_empty())
                .unwrap_or(true);
            if rows_empty {
                if let Some(rows) = synth_results
                    .get("Per-Pass Breakdown")
                    .and_then(|v| v.as_array())
                    .filter(|rows| !rows.is_empty())
                {
                    target.insert("Per-Pass Breakdown".to_string(), json!(rows));
                }
            }
        }
        None => {
            let has_numbers = synth_results
                .as_object()
                .map(|m| m.iter().any(|(_, v)| !v.is_null()))
                .unwrap_or(false);
            if has_numbers {
                obj.insert("results".to_string(), synth_results);
            }
        }
    }
    screen
}

/// Adds the hw-meta.json rows (GPU power limit, system maker and model) to a kit-written
/// results screen whose systemSpecification does not have them yet.
fn merge_recorded_hw_spec(screen: &mut serde_json::Map<String, Value>, synthesized: &Value) {
    let Some(synth_spec) = synthesized
        .get("systemSpecification")
        .and_then(|v| v.as_object())
    else {
        return;
    };
    let spec = screen
        .entry("systemSpecification".to_string())
        .or_insert_with(|| json!({}));
    let Some(spec) = spec.as_object_mut() else {
        return;
    };
    for key in ["GPU Power Limit", "System Manufacturer", "System Model"] {
        let missing = spec.get(key).map(|v| v.is_null()).unwrap_or(true);
        if missing {
            if let Some(value) = synth_spec.get(key).filter(|v| !v.is_null()) {
                spec.insert(key.to_string(), value.clone());
            }
        }
    }
}

/// One entry of `results.runs`: what the Results selector, detail view and ranking need for a readable ZIP.
fn result_run_entry(run_id: &str, path: &Path, data: &ResultZip, history: &Value) -> Value {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("result");
    let has_screen = !data.screen.is_null();
    let has_summary = !data.summary.is_null() || !data.passes.is_empty();
    // Both rc8 runners produce results screens and pass summaries.
    let kit = match data.run_info["kit"].as_str().unwrap_or_default() {
        "2026-12-12-fair-gpu" | "kit3" => "Alternate Kit",
        id if id == "kit4" || id.ends_with("-kit4") => "Standard Kit",
        _ => "Unknown kit",
    };
    let (build, version, commit) = result_run_build(data, stem);
    let profile = result_run_preset(data, stem);
    let screen = if has_screen || has_summary {
        display_results_screen(data, stem, &profile)
    } else {
        json!({})
    };
    let low1 = json_num(screen.pointer("/results/1% Low FPS"));
    let p99 = result_run_p99_ms(data);
    // Without a P99 the closest figure is the frame time of the 1% Low; the UI marks it as derived.
    let frame_time = p99.or_else(|| {
        low1.filter(|fps| *fps > 0.0)
            .map(|fps| round2(1000.0 / fps))
    });
    let zip_path = display_path(path);
    let retry = data.retry_metadata();
    json!({
        "id": run_id,
        "label": stem,
        "build": build,
        "version": version,
        "commit": commit,
        "kit": kit,
        "profile": profile,
        "date": result_run_date(data),
        "timestamp": file_modified_ms(path),
        "zip_path": zip_path,
        "importPath": zip_path,
        "status": result_run_status(data),
        "hasScreen": has_screen,
        "hasSummary": has_summary,
        "hasPng": data.has_png,
        "avgFps": json_num(screen.pointer("/results/Average FPS")),
        "low1Fps": low1,
        "low01Fps": json_num(screen.pointer("/results/0.1% Low FPS")),
        "frameTimeMs": frame_time,
        "frameTimeDerived": p99.is_none() && frame_time.is_some(),
        "heap_retry_used": retry.heap_retry_used.unwrap_or(false),
        "applied_nvidia_heap_mb": retry.applied_nvidia_heap_mb,
        "initial_exit_code": retry.initial_exit_code,
        "screen": screen,
        "gateReceipt": if data.gate.is_null() { json!({}) } else { data.gate.clone() },
        "fair": if data.fair.is_null() { json!({}) } else { data.fair.clone() },
        "gateOverall": json_text(data.gate.get("overall")),
        "consoleValuesHeld": data.fair.get("consoleValuesHeld").and_then(|v| v.as_bool()),
        "history": history,
    })
}

/// `results.runs` entry for an import that could not be read at all (missing, damaged or denied):
/// listed with no metrics, so a failed import is a visible warning instead of a blank results screen.
fn unavailable_run_entry(run_id: &str, path: &Path) -> Value {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("result");
    let (build, version) = build_from_stem(stem);
    let on_disk = path.exists();
    let zip = is_zip_path(path);
    let status = if path.is_dir() {
        "Unreadable results folder"
    } else if on_disk && zip {
        "Unreadable ZIP"
    } else if on_disk {
        "Unreadable result file"
    } else if zip {
        "ZIP missing"
    } else {
        "Results folder missing"
    };
    json!({
        "id": run_id,
        "label": stem,
        "build": build,
        "version": version,
        "commit": "",
        "kit": "",
        "profile": preset_from_stem(stem),
        "date": "",
        "timestamp": file_modified_ms(path),
        "zip_path": if on_disk { display_path(path) } else { String::new() },
        "importPath": display_path(path),
        "status": status,
        "hasScreen": false,
        "hasSummary": false,
        "hasPng": false,
        "avgFps": null,
        "low1Fps": null,
        "low01Fps": null,
        "frameTimeMs": null,
        "frameTimeDerived": false,
        "heap_retry_used": false,
        "applied_nvidia_heap_mb": null,
        "initial_exit_code": null,
        "screen": {},
        "gateReceipt": {},
        "fair": {},
        "gateOverall": "",
        "consoleValuesHeld": null,
        "history": null,
    })
}

fn results_data(project: &Value) -> Value {
    let mut history: Vec<Value> = Vec::new();
    let mut runs: Vec<Value> = Vec::new();
    let mut seen_runs: HashSet<String> = HashSet::new();
    let mut latest_screen = Value::Object(Default::default());
    let mut latest_gate = Value::Object(Default::default());
    let mut latest_fair = Value::Object(Default::default());
    let mut latest_held: Option<bool> = None;
    let mut latest_label = String::new();
    let mut screen_label = String::new();
    let mut latest_has_screen = false;
    let mut latest_gates = Value::Object(Default::default());
    let mut latest_retry = RunRetryMetadata::default();
    let imports = project
        .get("imports")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    // newest last; process in order so latest screen/gate override
    for import in &imports {
        let Some(p) = import.as_str().map(PathBuf::from) else {
            continue;
        };
        // A ZIP parses from the archive; a results folder parses from its JSON files. Anything
        // else becomes a visible unavailable entry below instead of a silent skip.
        let parsed = if p.is_file() && is_zip_path(&p) {
            read_result_zip(&p)
        } else if p.is_dir() {
            read_result_folder(&p)
        } else {
            None
        };
        let run_id = result_run_id(&p);
        let Some(mut data) = parsed else {
            if seen_runs.insert(run_id.clone()) {
                runs.push(unavailable_run_entry(&run_id, &p));
            }
            continue;
        };
        if !data.screen.is_null() {
            normalize_results_screen(&mut data.screen);
        }
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("result")
            .to_string();
        let run_name = stem.trim_end_matches("-ss").trim_end_matches("-sx");
        let label = if data.pass_name.is_empty() {
            run_name.to_string()
        } else {
            format!("{} / {}", run_name, data.pass_name)
        };
        let summary = &data.summary;
        let capture = summary.get("avg_fps").cloned().unwrap_or(Value::Null);
        let game = summary
            .get("frametime_avg_fps")
            .cloned()
            .or_else(|| summary.pointer("/frame_times/avg_fps").cloned())
            .unwrap_or(Value::Null);
        let p99 = summary
            .get("p99_ms")
            .cloned()
            .or_else(|| summary.pointer("/frame_times/p99_ms").cloned())
            .unwrap_or(Value::Null);
        let ram = summary
            .get("ram_ws_peak_mb")
            .cloned()
            .unwrap_or(Value::Null);
        let crashed = summary
            .get("crashed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let gate_overall = data
            .gate
            .get("overall")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let held = data.fair.get("consoleValuesHeld").and_then(|v| v.as_bool());
        // The file's own retry metadata wins; a Standard Kit heap retry Dora recorded in
        // the project state fills the fields the results files never carry.
        let mut retry = data.retry_metadata();
        retry.merge(stored_heap_retry(project, &p));
        let row = json!({
            "label": label,
            "scope": "Imported",
            "pass": data.pass_name,
            "status": if crashed { "Crashed" } else if summary.is_null() { "Recorded" } else { "Recorded" },
            "capture": capture,
            "game": game,
            "p99": p99,
            "ram": ram,
            "gateOverall": gate_overall,
            "consoleValuesHeld": held,
            "heap_retry_used": retry.heap_retry_used.unwrap_or(false),
            "applied_nvidia_heap_mb": retry.applied_nvidia_heap_mb,
            "initial_exit_code": retry.initial_exit_code,
        });
        if seen_runs.insert(run_id.clone()) {
            let mut entry = result_run_entry(&run_id, &p, &data, &row);
            // result_run_entry recomputes retry metadata from the result files only; carry
            // the merged view (a Dora-recorded Standard Kit heap retry included) into it.
            entry["heap_retry_used"] = json!(retry.heap_retry_used.unwrap_or(false));
            entry["applied_nvidia_heap_mb"] = json!(retry.applied_nvidia_heap_mb);
            entry["initial_exit_code"] = json!(retry.initial_exit_code);
            runs.push(entry);
        }
        history.push(row);
        latest_retry = retry;
        latest_label = label.clone();
        latest_has_screen = !data.screen.is_null();
        if !data.screen.is_null() || !data.gate.is_null() {
            if !data.screen.is_null() {
                let profile = result_run_preset(&data, &stem);
                latest_screen = display_results_screen(&data, &stem, &profile);
                screen_label = label;
            }
            if !data.gate.is_null() {
                latest_gate = data.gate;
            }
            if !data.fair.is_null() {
                latest_fair = data.fair;
            }
            if held.is_some() {
                latest_held = held;
            }
            latest_gates = latest_gate.get("gates").cloned().unwrap_or(json!({}));
        }
    }
    let gate_overall = latest_gate
        .get("overall")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    json!({
        "latestLabel": latest_label,
        "latestHasScreen": latest_has_screen,
        "screenLabel": screen_label,
        "screen": latest_screen,
        "gateReceipt": latest_gate,
        "fair": latest_fair,
        "history": history,
        "gateOverall": gate_overall,
        "consoleValuesHeld": latest_held,
        "gates": latest_gates,
        "heap_retry_used": latest_retry.heap_retry_used.unwrap_or(false),
        "applied_nvidia_heap_mb": latest_retry.applied_nvidia_heap_mb,
        "initial_exit_code": latest_retry.initial_exit_code,
        "count": history.len(),
        "runs": runs,
    })
}

fn failed_runs(project: &Value) -> Vec<Value> {
    let Some(kit_root) = runner_root(project) else {
        return Vec::new();
    };
    let folder = kit_root.join("failed_runs");
    let Ok(entries) = fs::read_dir(&folder) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let summary = fs::read_to_string(path.join("CANCELLED.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
            .or_else(|| {
                fs::read_to_string(path.join("run_summary.json"))
                    .ok()
                    .and_then(|t| {
                        serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok()
                    })
            })
            .unwrap_or_else(|| json!({}));
        let crash = fs::read_to_string(path.join("crash_report.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
            .unwrap_or(Value::Null);
        let mut codes: Vec<String> = Vec::new();
        let mut push_code = |c: String| {
            if !codes.contains(&c) {
                codes.push(c);
            }
        };
        if let Some(events) = crash.get("displayTdrEvents").and_then(|v| v.as_array()) {
            for ev in events {
                push_code(
                    ev.get("id")
                        .and_then(|v| v.as_i64())
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "4101".into()),
                );
            }
        }
        if let Some(events) = crash.get("appCrashEvents").and_then(|v| v.as_array()) {
            for ev in events {
                if let Some(id) = ev.get("id").and_then(|v| v.as_i64()) {
                    push_code(id.to_string());
                }
            }
        }
        let blob = crash.to_string().to_lowercase();
        for code in ["4101", "0x887a0005", "0xc0000005"] {
            if blob.contains(code) {
                push_code(code.to_uppercase());
            }
        }
        let retry = extract_retry_metadata(&summary);
        rows.push(json!({
            "name": path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
            "path": path.to_string_lossy(),
            "status": summary.get("overallStatus").and_then(|v| v.as_str()).unwrap_or("CANCELLED"),
            "failureKind": summary.get("failureKind").and_then(|v| v.as_str()).unwrap_or("CANCELLED"),
            "reason": summary.get("stopReason").and_then(|v| v.as_str()).unwrap_or(""),
            "codes": if codes.is_empty() { "-".to_string() } else { codes.join(", ") },
            "heap_retry_used": retry.heap_retry_used.unwrap_or(false),
            "applied_nvidia_heap_mb": retry.applied_nvidia_heap_mb,
            "initial_exit_code": retry.initial_exit_code,
        }));
    }
    rows.sort_by(|a, b| {
        b["name"]
            .as_str()
            .unwrap_or("")
            .cmp(a["name"].as_str().unwrap_or(""))
    });
    rows.truncate(30);
    rows
}

fn artwork_mode(mode: &Value) -> &'static str {
    match mode.as_str() {
        Some("idle") => "idle",
        Some("hidden") => "hidden",
        _ => "always",
    }
}

fn settings_data(state: &Value, project: &Value) -> Value {
    let kit_root = runner_root(project)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let has_manifest = kit_manifest_path(project).is_ok_and(|path| path.is_file());
    let fields = [
        ("build_dir", "Build destination", "Build output folder"),
        ("game", "Game executable", "Benchmark game executable"),
        if has_manifest {
            (
                "source",
                "Custom source folder",
                "Blank uses the kit folder for custom builds",
            )
        } else {
            ("source", "Git or release URL", "Default source URL")
        },
        ("ref", "Default tag or commit", "Optional ref"),
        ("presentmon", "PresentMon executable", "Override path"),
        (
            "npi_exe",
            "NVIDIA Profile Inspector",
            "Optional executable for shader heap settings",
        ),
        (
            "code",
            "actiVIty run code",
            "Optional AV-XXXX-XXXX code shown in captures and results",
        ),
        (
            "kit_profile",
            "Console profile",
            "Queue overrides take priority",
        ),
        (
            "wipe_shader_cache",
            "Clear driver shader caches",
            "Deletes shared driver caches before each test. Affects other games.",
        ),
        (
            "disable_black_check",
            "Skip black screen check",
            "Only for manual verification when screenshots cannot see the game",
        ),
        (
            "zip_output",
            "ZIP output folder",
            "Copies finished runs here",
        ),
        (
            "disk_guard_gb",
            "Run disk guard (GB)",
            "Stop a run that grows kit/build folders past this; default 20 GB, 5 GB free floor",
        ),
    ]
    .iter()
    .map(|(key, label, desc)| {
        let value = if *key == "kit_profile" {
            normalize_profile(
                project[*key]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .unwrap_or("both"),
            )
        } else if matches!(*key, "wipe_shader_cache" | "disable_black_check") {
            if project[*key] == true {
                "on".to_owned()
            } else {
                "off".to_owned()
            }
        } else if *key == "disk_guard_gb" {
            let limit = project_disk_guard_gb(project);
            if limit.fract() == 0.0 {
                format!("{:.0}", limit)
            } else {
                format!("{}", limit)
            }
        } else {
            project
                .get(*key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        json!({ "key": key, "label": label, "desc": desc, "value": value })
    })
    .collect::<Vec<_>>();
    let background_image = project
        .get("background_image")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let background_image_data = if background_image.is_empty() {
        String::new()
    } else if background_image.starts_with("data:")
        || background_image.starts_with("https://")
        || background_image.starts_with("http://")
    {
        background_image.clone()
    } else {
        file_to_data_url(Path::new(&background_image)).unwrap_or_default()
    };
    let background_dim = project
        .get("background_dim")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.90);
    let background_blur = project
        .get("background_blur")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let themes = load_themes();
    let theme_names: Vec<String> = themes
        .iter()
        .filter_map(|t| {
            t.get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .collect();
    json!({
        "fields": fields,
        "high_contrast": state["high_contrast"] == true,
        "artwork_mode": artwork_mode(&state["artwork_mode"]),
        "kit4_changes": project["kit4_changes"],
        "automatic": paths::defaults(state, project),
        "kitRoot": kit_root,
        "projectRoot": project.get("root").and_then(|v| v.as_str()).unwrap_or(""),
        "testKit": kit_label(project.get("test_kit").and_then(|v| v.as_str()).unwrap_or("standard")),
        "theme": current_theme_id(state, &themes),
        "themeOptions": theme_names,
        "background_image": background_image,
        "background_image_data": background_image_data,
        "background_dim": background_dim,
        "background_blur": background_blur,
        "diskGuardGb": project_disk_guard_gb(project),
        "diskGuardMinFreeGb": RUN_MIN_FREE_GB,
        "telemetry_enabled": telemetry_enabled(state),
        "animate_launcher": state["animate_launcher"].as_bool().unwrap_or(true), "defaultTheme":state["default_theme"].as_str().filter(|s| !s.is_empty()).map(|s| resolve_theme_id(s, &themes)),"hasManifest":has_manifest,
        "update_channel": "stable",
        "statePath": state_path().to_string_lossy(),
    })
}

fn catalog_source_from_link(link: &str) -> String {
    let link = link.trim();
    if !link.starts_with("https://") {
        return String::new();
    }
    if link
        .chars()
        .any(|c| c.is_whitespace() || c == '\\' || c == '|')
    {
        return String::new();
    }
    let rest = &link["https://".len()..];
    let Some(slash) = rest.find('/') else {
        return String::new();
    };
    let authority = &rest[..slash];
    let mut path = rest[slash..].trim_end_matches('/');
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || authority.contains('?')
    {
        return String::new();
    }
    if let Some(stripped) = path.strip_suffix("/releases") {
        path = stripped;
    }
    if path.contains('?') || path.contains('#') {
        return String::new();
    }
    let host = authority.to_ascii_lowercase();
    let known_host = matches!(
        host.as_str(),
        "github.com" | "gitlab.com" | "codeberg.org" | "oceanport.site" | "gitgud.io"
    );
    if !(known_host || path.ends_with(".git")) {
        return String::new();
    }
    let segments = path
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .count();
    if segments < 2 {
        return String::new();
    }
    format!("https://{}{}", authority, path)
}

fn bundled_activity_entries_with_dropped(assets_root: Option<&Path>) -> (Vec<Value>, usize) {
    let Some(assets) = assets_root else {
        return (Vec::new(), 0);
    };
    let path = assets.join("activity-builds.json");
    let Ok(text) = fs::read_to_string(&path) else {
        return (Vec::new(), 0);
    };
    let Ok(payload) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return (Vec::new(), 0);
    };
    let mut entries = Vec::new();
    let mut dropped = 0usize;
    for entry in payload
        .get("builds")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
    {
        let slug = entry
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&slug)
            .trim()
            .to_string();
        if slug.is_empty() || name.is_empty() {
            continue;
        }
        let link = entry
            .get("repoUrl")
            .and_then(|v| v.as_str())
            .or_else(|| entry.get("releasesUrl").and_then(|v| v.as_str()))
            .unwrap_or("");
        let source = catalog_source_from_link(link);
        if source.is_empty() {
            dropped += 1;
            continue;
        }
        let vendors: Vec<String> = entry
            .get("vendors")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|v| v.as_str())
            .map(|v| v.trim().to_ascii_lowercase())
            .collect();
        let gpu_parts: Vec<&str> = [("nvidia", "NVIDIA"), ("amd", "AMD"), ("intel", "Intel")]
            .iter()
            .filter(|(key, _)| vendors.iter().any(|v| v == key))
            .map(|(_, label)| *label)
            .collect();
        let gpu = if gpu_parts.is_empty() {
            "?".to_string()
        } else {
            gpu_parts.join(", ")
        };
        let status = entry
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        entries.push(json!({
            "slug": slug, "name": name, "source": source, "gpu": gpu, "status": status,
        }));
    }
    (entries, dropped)
}

fn bundled_activity_entries(assets_root: Option<&Path>) -> Vec<Value> {
    let (entries, dropped) = bundled_activity_entries_with_dropped(assets_root);
    if dropped > 0 {
        eprintln!(
            "[catalog] Dropped {} bundled activity build(s) without a Git source.",
            dropped
        );
    }
    entries
}

fn catalog_family_for(slug: &str, name: &str, source: &str, launcher: &str) -> String {
    let l = launcher.trim().to_ascii_lowercase();
    if l == "victory" || l == "larp" {
        return l;
    }
    let hay = format!("{} {} {}", slug, name, source).to_ascii_lowercase();
    for term in [
        "victory", "vertex", "qfv", "revive", "vesper", "hyphen", "miranda", "foxhound", "leila",
        "echidna",
    ] {
        if hay.contains(term) {
            return "victory".to_string();
        }
    }
    "larp".to_string()
}

fn catalog_rows(project: &Value) -> Vec<Value> {
    let root = project_root(project);
    let mut rows: Vec<Value> = Vec::new();
    let mut keys: HashSet<String> = HashSet::new();
    let mut used_slugs: HashSet<String> = HashSet::new();
    let catalog_path = root.join("builds").join("catalog.txt");
    if let Ok(text) = fs::read_to_string(&catalog_path) {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = trimmed.split('|').map(|f| f.trim()).collect();
            if fields.len() < 6 {
                continue;
            }
            let slug = fields[0];
            let name = fields[1];
            let source = fields[2];
            let reference = fields[3];
            let gpu = if fields[4].is_empty() { "?" } else { fields[4] };
            let launcher = fields[5];
            if slug.is_empty() || is_removed_catalog_build(slug, source) {
                continue;
            }
            let key = catalog_source_key(source);
            if !key.is_empty() {
                keys.insert(key);
            }
            used_slugs.insert(slug.to_ascii_lowercase());
            let unsafe_reason = unsafe_build_reason(slug, name, source);
            let blocked = unsafe_reason.is_some();
            rows.push(json!({
                "slug": slug,
                "name": name,
                "source": source,
                "ref": if reference.is_empty() { "latest" } else { reference },
                "gpu": gpu,
                "family": catalog_family_for(slug, name, source, launcher),
                "added": false,
                "blocked": blocked,
                "reason": unsafe_reason.unwrap_or_default(),
            }));
        }
    }
    let assets_root = find_bundled_assets_root(project);
    for entry in bundled_activity_entries(assets_root.as_deref()) {
        let slug = entry.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or(slug);
        let source = entry.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let gpu = entry.get("gpu").and_then(|v| v.as_str()).unwrap_or("?");
        if slug.is_empty() || source.is_empty() || is_removed_catalog_build(slug, source) {
            continue;
        }
        let key = catalog_source_key(source);
        if keys.contains(&key) {
            continue;
        }
        let mut final_slug = slug.to_string();
        let mut n = 2;
        while used_slugs.contains(&final_slug.to_ascii_lowercase()) {
            final_slug = format!("{}-{}", slug, n);
            n += 1;
        }
        used_slugs.insert(final_slug.to_ascii_lowercase());
        if !key.is_empty() {
            keys.insert(key);
        }
        let unsafe_reason = unsafe_build_reason(&final_slug, name, source);
        let blocked = unsafe_reason.is_some();
        rows.push(json!({
            "slug": final_slug,
            "name": name,
            "source": source,
            "ref": "latest",
            "gpu": gpu,
            "family": catalog_family_for(&final_slug, name, source, "auto"),
            "added": false,
            "blocked": blocked,
            "reason": unsafe_reason.unwrap_or_default(),
        }));
    }
    let mut added_slugs: HashSet<String> = HashSet::new();
    let mut added_keys: HashSet<String> = HashSet::new();
    for card in project_builds(project) {
        let slug = card
            .get("slug")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if slug.is_empty() {
            continue;
        }
        added_slugs.insert(slug.to_ascii_lowercase());
        let source = build_source_for(project, &json!({"slug": slug}), &slug);
        if source.is_empty() && !root.as_os_str().is_empty() {
            let from_catalog = catalog_source_for_root(&root, &slug);
            if !from_catalog.is_empty() {
                added_keys.insert(catalog_source_key(&from_catalog));
            }
        }
        let key = catalog_source_key(&source);
        if !key.is_empty() {
            added_keys.insert(key);
        }
    }
    for item in project
        .get("run_queue")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
    {
        let slug = item
            .get("slug")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if !slug.is_empty() {
            added_slugs.insert(slug.to_ascii_lowercase());
        }
        if let Some(source) = item.get("source").and_then(|v| v.as_str()) {
            let key = catalog_source_key(source);
            if !key.is_empty() {
                added_keys.insert(key);
            }
        }
    }
    for local in project
        .get("local_builds")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
    {
        if let Some(slug) = local.get("slug").and_then(|v| v.as_str()) {
            added_slugs.insert(slug.trim().to_ascii_lowercase());
        }
    }
    for row in &mut rows {
        let slug = row
            .get("slug")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let source = row.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let key = catalog_source_key(source);
        let added = added_slugs.contains(&slug) || (!key.is_empty() && added_keys.contains(&key));
        if let Some(obj) = row.as_object_mut() {
            obj.insert("added".to_string(), json!(added));
        }
    }
    rows
}

fn cleaned_catalog_slug(slug: &str) -> String {
    slug.replace(['\r', '\n', '|'], "")
}

fn catalog_add_root(project: &Value) -> Result<PathBuf, String> {
    let root = project_root(project);
    if root.as_os_str().is_empty() {
        Err("No kit folder is selected. Choose an Alternate Kit first.".to_string())
    } else {
        Ok(root)
    }
}

fn write_catalog_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Could not update kit catalog: {}", err))?;
    }
    fs::write(path, text).map_err(|err| format!("Could not update kit catalog: {}", err))
}

fn add_catalog_rows(slugs: Vec<String>, queue: bool) -> Result<Value, String> {
    let mut st = read_state();
    let idx = active_index(&st);
    let project = st["projects"][idx].clone();
    let root = catalog_add_root(&project)?;
    let rows = catalog_rows(&project);
    let mut wanted: Vec<String> = Vec::new();
    for raw in slugs {
        let slug = raw.trim().to_string();
        if !slug.is_empty() && !wanted.iter().any(|s| s.eq_ignore_ascii_case(&slug)) {
            wanted.push(slug);
        }
    }
    if wanted.is_empty() {
        return Ok(json!({"ok": false, "message": "Select at least one catalog build first."}));
    }
    let mut chosen: Vec<(String, String, String, String, String)> = Vec::new();
    let mut already = 0usize;
    for slug in &wanted {
        let Some(row) = rows.iter().find(|r| {
            r.get("slug")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case(slug))
                .unwrap_or(false)
        }) else {
            return Ok(
                json!({"ok": false, "message": format!("Catalog build not found: {}", slug)}),
            );
        };
        let blocked = row
            .get("blocked")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let reason = row
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if blocked {
            return Ok(
                json!({"ok": false, "message": if reason.is_empty() { "That build is blocked as unsafe.".to_string() } else { reason }}),
            );
        }
        if row.get("added").and_then(|v| v.as_bool()).unwrap_or(false) {
            already += 1;
            continue;
        }
        let raw_slug = row
            .get("slug")
            .and_then(|v| v.as_str())
            .unwrap_or(slug)
            .to_string();
        let row_slug = cleaned_catalog_slug(&raw_slug);
        if row_slug.is_empty() {
            continue;
        }
        let name = row
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&row_slug)
            .to_string();
        let source = row
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let reference = row
            .get("ref")
            .and_then(|v| v.as_str())
            .unwrap_or("latest")
            .trim()
            .to_string();
        let gpu = row
            .get("gpu")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .to_string();
        if source.is_empty() {
            return Ok(
                json!({"ok": false, "message": format!("No source URL is available for {}.", name)}),
            );
        }
        if let Some(reason) = unsafe_build_reason(&row_slug, &name, &source) {
            return Ok(json!({"ok": false, "message": reason}));
        }
        if is_removed_catalog_build(&row_slug, &source) {
            return Ok(
                json!({"ok": false, "message": format!("{} is no longer in the catalog.", name)}),
            );
        }
        chosen.push((row_slug, name, source, reference, gpu));
    }
    if chosen.is_empty() {
        let msg = if already > 0 {
            "Selected build(s) are already added.".to_string()
        } else {
            "Select at least one catalog build first.".to_string()
        };
        return Ok(json!({"ok": false, "message": msg}));
    }
    let catalog_path = root.join("builds").join("catalog.txt");
    let mut catalog_text = fs::read_to_string(&catalog_path).unwrap_or_default();
    let kit = normalize_kit(
        project
            .get("test_kit")
            .and_then(|v| v.as_str())
            .unwrap_or("standard"),
    );
    let mut catalog_added = 0usize;
    let mut catalog_changed = false;
    for (slug, name, source, reference, gpu) in &chosen {
        let existing = catalog_text.lines().any(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return false;
            }
            let fields: Vec<&str> = trimmed.split('|').map(|f| f.trim()).collect();
            if fields.len() < 3 {
                return false;
            }
            fields[0].eq_ignore_ascii_case(slug)
                || (!fields[2].is_empty()
                    && catalog_source_key(fields[2]) == catalog_source_key(source))
        });
        if !existing {
            let display = name.replace('|', " ").replace(['\r', '\n'], " ");
            let clean_source = source.replace('|', "").replace(['\r', '\n'], "");
            let clean_ref = reference.replace('|', "").replace(['\r', '\n'], "");
            let clean_gpu = gpu.replace('|', " ").replace(['\r', '\n'], " ");
            if !catalog_text.is_empty() && !catalog_text.ends_with('\n') {
                catalog_text.push('\n');
            }
            catalog_text.push_str(&format!(
                "{}|{}|{}|{}|{}|auto\n",
                slug, display, clean_source, clean_ref, clean_gpu
            ));
            catalog_changed = true;
            catalog_added += 1;
        }
    }
    if catalog_changed {
        write_catalog_file(&catalog_path, &catalog_text)?;
    }
    let mut queued_added = 0usize;
    if queue {
        for (slug, name, source, reference, _gpu) in &chosen {
            if !st["projects"][idx]
                .get("run_queue")
                .map(|v| v.is_array())
                .unwrap_or(false)
            {
                st["projects"][idx]["run_queue"] = json!([]);
            }
            let mut queued = false;
            if let Some(queue_items) = st["projects"][idx]["run_queue"].as_array() {
                queued = queue_items.iter().any(|q| {
                    let same_slug = q
                        .get("slug")
                        .and_then(|v| v.as_str())
                        .map(|s| s.eq_ignore_ascii_case(slug))
                        .unwrap_or(false);
                    let same_source = q
                        .get("source")
                        .and_then(|v| v.as_str())
                        .map(|s| {
                            !s.trim().is_empty()
                                && catalog_source_key(s) == catalog_source_key(source)
                        })
                        .unwrap_or(false);
                    same_slug || same_source
                });
            }
            if !queued {
                let item = json!({
                    "id": next_id(),
                    "slug": slug,
                    "name": name,
                    "revision": reference,
                    "test_kit": kit,
                    "source": source,
                    "exe_path": "",
                    "paused": false,
                    "status": "queued",
                    "last_result": "",
                    "nvidia_heap_mb": resolve_build_config(&project, &json!({}), slug).nvidia_heap_mb,
                });
                if let Some(queue_items) = st["projects"][idx]["run_queue"].as_array_mut() {
                    queue_items.push(item);
                    queued_added += 1;
                }
            }
        }
    }
    let added = if queue { queued_added } else { catalog_added };
    if queued_added > 0 {
        write_state(&st)?;
    }
    let msg = if added == 0 {
        if already > 0 {
            "Selected build(s) are already added.".to_string()
        } else if queue {
            "Selected build(s) are already in the queue.".to_string()
        } else {
            "Selected build(s) are already in the catalog.".to_string()
        }
    } else if queue {
        format!("Added and queued {} build(s)", added)
    } else {
        format!("Added {} build(s)", added)
    };
    let active = active_project(&st);
    let state_data = full_state(active, &st, idle_live(active), &msg);
    Ok(json!({"ok": added > 0, "added": added, "state": state_data, "message": msg}))
}

fn latest_live_gate(project: &Value) -> Value {
    let Some(root) = runner_root(project) else {
        return Value::Null;
    };
    let mut best: Option<(SystemTime, Value)> = None;
    for sub in ["results", "logs", "failed_runs"] {
        let base = root.join(sub);
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let receipt_path = dir.join("gate_receipt.json");
            let Some(receipt) = fs::read_to_string(&receipt_path)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
            else {
                continue;
            };
            let mtime = fs::metadata(&receipt_path)
                .and_then(|m| m.modified())
                .or_else(|_| dir.metadata().and_then(|m| m.modified()))
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let run_dir = dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let held = fs::read_to_string(dir.join("fair.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
                .and_then(|f| f.get("consoleValuesHeld").and_then(|v| v.as_bool()));
            let generated = receipt
                .get("generatedUtc")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let run_status = receipt
                .get("runStatus")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let overall = receipt
                .get("overall")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let path_str = receipt_path.to_string_lossy().to_string();
            let candidate = json!({
                "label": run_dir,
                "runDir": receipt.get("runDir").and_then(|v| v.as_str()).map(|s| s.to_string()).unwrap_or_else(|| path_str.clone()),
                "path": path_str,
                "source": sub,
                "overall": overall,
                "runStatus": run_status,
                "gates": receipt.get("gates").cloned().unwrap_or(json!({})),
                "generatedUtc": generated,
                "consoleValuesHeld": held,
                "parity": receipt.get("parity").cloned().unwrap_or(Value::Null),
            });
            if best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                best = Some((mtime, candidate));
            }
        }
    }
    best.map(|(_, value)| value).unwrap_or(Value::Null)
}

fn pass_sequence_from_run_summary(run_summary: &Value) -> Option<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_id = |text: &str| {
        let id = text.trim();
        if !id.is_empty() && seen.insert(id.to_string()) {
            ids.push(id.to_string());
        }
    };
    if let Some(rows) = run_summary.get("passes").and_then(|v| v.as_array()) {
        for row in rows {
            push_id(
                row.as_str()
                    .or_else(|| row.get("pass").and_then(|v| v.as_str()))
                    .unwrap_or(""),
            );
        }
    } else if let Some(map) = run_summary.get("passes").and_then(|v| v.as_object()) {
        let mut rows: Vec<(&String, &Value)> = map.iter().collect();
        rows.sort_by_key(|(_, row)| row.get("pass").and_then(|v| v.as_i64()).unwrap_or(i64::MAX));
        for (key, row) in rows {
            push_id(row.get("name").and_then(|v| v.as_str()).unwrap_or(key));
        }
    }
    if ids.is_empty() {
        None
    } else {
        Some(ids.join(" -> "))
    }
}

fn latest_run_summary_passes(project: &Value) -> Option<String> {
    let root = runner_root(project)?;
    let mut candidates: Vec<PathBuf> = Vec::new();
    let direct = root.join("run_summary.json");
    if direct.is_file() {
        candidates.push(direct);
    }
    for sub in ["results", "logs", "failed_runs"] {
        let base = root.join(sub);
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let path = dir.join("run_summary.json");
            if path.is_file() {
                candidates.push(path);
            }
        }
    }
    let mut best: Option<(SystemTime, Option<String>)> = None;
    for path in candidates {
        let mtime = fs::metadata(&path)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let sequence = fs::read_to_string(&path)
            .ok()
            .and_then(|text| {
                serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok()
            })
            .and_then(|summary| pass_sequence_from_run_summary(&summary));
        if best.as_ref().map(|(time, _)| mtime > *time).unwrap_or(true) {
            best = Some((mtime, sequence));
        }
    }
    best.and_then(|(_, sequence)| sequence)
}

fn full_state(project: &Value, state: &Value, live: Value, status: &str) -> Value {
    let test_kit = kit_label(
        project
            .get("test_kit")
            .and_then(|v| v.as_str())
            .unwrap_or("standard"),
    );
    json!({
        "project": {
            "name": project.get("name").and_then(|v| v.as_str()).unwrap_or("Bench Studio"),
            "root": project.get("root").and_then(|v| v.as_str()).unwrap_or(""),
            "mode": project.get("mode").and_then(|v| v.as_str()).unwrap_or(""),
            "testKit": test_kit,
            "testKitOptions": ["Standard Kit", "Alternate Kit"],
            "hardware": hardware::host(),
            "buildDir": project.get("build_dir").and_then(|v| v.as_str()).unwrap_or(""),
            "game": project.get("game").and_then(|v| v.as_str()).unwrap_or(""),
        },
        "projects": state["projects"].as_array().into_iter().flatten()
            .map(|p| p["name"].as_str().unwrap_or("Kit")).collect::<Vec<_>>(),
        "activeProject": active_index(state),
        "themes": load_themes(),
        "builds": project_builds(project),
        "buildHistory": build_history(project),
        "queue": queue_rows(project),
        "catalog": catalog_rows(project),
        "results": results_data(project),
        "latestGateReceipt": latest_live_gate(project),
        "failedRuns": failed_runs(project),
        "settings": settings_data(state, project),
        "live": live,
        "status": status,
    })
}

/// How far a build has got, from 0 to 1, with what it is doing. The compile share is an
/// estimate: Cargo.lock also lists packages for other platforms.
fn build_progress(work: &Path, slug: &str, since: SystemTime) -> (f32, String) {
    let log = work.join("logs").join(format!("build-{slug}.log"));
    let current = fs::metadata(&log)
        .and_then(|m| m.modified())
        .is_ok_and(|modified| modified >= since);
    if !current {
        return (0.05, "Getting the source".into());
    }
    let text = String::from_utf8_lossy(&fs::read(&log).unwrap_or_default()).into_owned();
    if text.lines().any(|line| line.trim_start().starts_with("Finished ")) {
        return (0.95, "Preparing the build".into());
    }
    let compiled = text.lines().filter(|line| line.trim_start().starts_with("Compiling ")).count();
    let total = fs::read_to_string(work.join(format!("{slug}-src")).join("Cargo.lock"))
        .map(|lock| lock.lines().filter(|line| line.trim() == "[[package]]").count())
        .unwrap_or(0);
    let share = if total == 0 { 0.0 } else { (compiled as f32 / total as f32).min(1.0) };
    (0.1 + 0.8 * share, format!("Compiling: {compiled} packages"))
}

fn live_status(state: &AppState, project: &Value) -> Value {
    #[cfg(windows)]
    if let Ok(mut guard) = state.job_pid.lock() {
        if let Some(pid) = *guard {
            // If process is gone, mark idle.
            let output = no_window(&mut Command::new("tasklist"))
                .args(["/FI", &format!("PID eq {}", pid), "/NH"])
                .output();
            let alive = output
                .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
                .unwrap_or(false);
            if !alive {
                *guard = None;
                if let Ok(mut st) = state.job_status.lock() {
                    *st = json!({});
                }
                if let Ok(mut started) = state.started_at.lock() {
                    *started = None;
                }
            }
        }
    }
    if let Ok(st) = state.job_status.lock() {
        if !st.is_null() && st.get("running").and_then(|v| v.as_bool()).unwrap_or(false) {
            let mut live = st.clone();
            if let Ok(started) = state.started_at.lock() {
                if let Some(t0) = *started {
                    let elapsed = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
                    if let Some(obj) = live.as_object_mut() {
                        obj.insert("elapsed".to_string(), json!(elapsed));
                    }
                    if live["state"] == "BUILDING" {
                        // A log older than this build belongs to an earlier one.
                        let since = SystemTime::now() - (t0.elapsed() + Duration::from_secs(2));
                        let work = PathBuf::from(live["work"].as_str().unwrap_or(""));
                        let slug = live["slug"].as_str().unwrap_or("").to_string();
                        let (progress, step) = build_progress(&work, &slug, since);
                        live["progress"] = json!(progress);
                        live["progressText"] = json!(step);
                    }
                }
            }
            return live;
        }
    }
    let mut live = json!({"state":"IDLE","running":false,"elapsed":0.0,"scene":"-","retry":"","frametime":"-","draws":"-","fps":"-","vram":"-","label":""});
    if let Some(sequence) = latest_run_summary_passes(project) {
        live["pass"] = json!(sequence);
    }
    live
}

fn load_project_state(state: &AppState) -> Value {
    let st = read_state();
    let project = active_project(&st);
    full_state(project, &st, live_status(state, project), "Ready")
}

fn save_project_settings(payload: Value, state: &AppState) -> Result<Value, String> {
    let mut st = read_state();
    let mut ok_msg = "Settings saved".to_string();
    let idx = active_index(&st);
    let mut theme_update: Option<String> = None;
    if let Some(obj) = payload.as_object() {
        for (key, value) in obj {
            match key.as_str() {
                "theme" => {
                    let val = value.as_str().unwrap_or("Nova Blue");
                    let themes = load_themes();
                    theme_update = Some(resolve_theme_id(val, &themes));
                }
                "default_theme" => {
                    let val = value.as_str().unwrap_or("").trim();
                    if val.is_empty() {
                        if let Some(obj) = st.as_object_mut() {
                            obj.remove("default_theme");
                        }
                        ok_msg = "Default theme cleared".into();
                    } else {
                        let themes = load_themes();
                        st["default_theme"] = json!(resolve_theme_id(val, &themes));
                        ok_msg = "Default theme saved".into();
                    }
                }
                "kit4_changes" => {
                    let edits = kit_options::changes(value)?;
                    ok_msg = if kit_options::enabled(&edits) {kit_options::WARNING.into()} else {"Kit4 defaults restored".into()};
                    st["projects"][idx]["kit4_changes"] = edits;
                }
                "high_contrast" => st["high_contrast"] = json!(value == true),
                "artwork_mode" => st["artwork_mode"] = json!(artwork_mode(value)),
                "animate_launcher" => {
                    if let Some(enabled) = value.as_bool() {
                        st["animate_launcher"] = json!(enabled);
                    }
                }
                "test_kit" => {
                    let norm = normalize_kit(value.as_str().unwrap_or("standard"));
                    st["projects"][idx]["test_kit"] = json!(norm);
                    ok_msg = format!("Active kit: {}", kit_label(&norm));
                }
                "profile" => {}
                "code" => st["projects"][idx][key] = json!(kit_run_code(value)?),
                "wipe_shader_cache" | "disable_black_check" => {
                    st["projects"][idx][key] = json!(value == "on" || value == true)
                }
                "background_dim" => {
                    let dim = value.as_f64().unwrap_or(0.90).clamp(0.15, 0.90);
                    st["projects"][idx]["background_dim"] = json!(dim);
                }
                "background_blur" => {
                    let blur = value.as_f64().unwrap_or(0.0).clamp(0.0, 24.0);
                    st["projects"][idx]["background_blur"] = json!(blur);
                }
                "disk_guard_gb" => {
                    let limit = value
                        .as_f64()
                        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                        .unwrap_or(RUN_GROWTH_LIMIT_GB)
                        .clamp(1.0, 1000.0);
                    st["projects"][idx]["disk_guard_gb"] = json!(limit);
                    ok_msg = format!("Run disk guard: {:.0} GB", limit);
                }
                "telemetry_enabled" => {}
                _ => {
                    st["projects"][idx][key.as_str()] = value.clone();
                }
            }
        }
    }
    if let Some(theme) = theme_update {
        st["theme"] = json!(theme);
    }
    write_state(&st)?;
    let project = active_project(&st);
    let state_data = full_state(project, &st, live_status(state, project), &ok_msg);
    Ok(json!({"ok": true, "state": state_data, "message": ok_msg}))
}

fn save_build_settings(slug: String, payload: Value, state: &AppState) -> Result<Value, String> {
    let slug = slug.trim().to_string();
    if slug.is_empty() {
        return Ok(json!({"ok": false, "message": "Select a build first."}));
    }
    let config = build_config_from_value(&payload);
    let mut st = read_state();
    let idx = active_index(&st);
    if !write_build_config_to_state(&mut st, idx, &slug, &config) {
        return Ok(json!({"ok": false, "message": format!("Build not found: {}", slug)}));
    }
    write_state(&st)?;
    let label = config
        .nvidia_heap_mb
        .map(|mb| format!("{} MB", mb))
        .unwrap_or_else(|| "Default".to_string());
    let msg = format!("Build settings saved for {}: NVIDIA heap {}", slug, label);
    let project = active_project(&st);
    let state_data = full_state(project, &st, live_status(state, project), &msg);
    Ok(json!({"ok": true, "state": state_data, "message": msg}))
}

fn set_telemetry_enabled(enabled: bool, state: &AppState) -> Result<Value, String> {
    let mut st = read_state();
    st["telemetry_enabled"] = json!(enabled);
    write_state(&st)?;
    let project = active_project(&st);
    let message = if enabled {
        "Telemetry enabled"
    } else {
        "Telemetry disabled"
    };
    let state_data = full_state(project, &st, live_status(state, project), message);
    Ok(json!({"ok": true, "enabled": enabled, "state": state_data, "message": message}))
}

fn reuse_saved_paths(state: &AppState) -> Result<Value, String> {
    let mut st = read_state();
    let idx = active_index(&st);
    let project = st["projects"][idx].clone();
    let projects = st
        .get("projects")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let Some(setup) = safeguard::reusable_project_setup(&project, &projects, idx) else {
        let message =
            "Choose the game executable and build destination in Project setup.".to_string();
        let active = active_project(&st);
        let state_data = full_state(active, &st, live_status(state, active), &message);
        return Ok(json!({"ok": false, "state": state_data, "message": message}));
    };
    if let Some(setup_obj) = setup.as_object() {
        for key in ["game", "build_dir", "only"] {
            if let Some(value) = setup_obj.get(key) {
                st["projects"][idx][key] = value.clone();
            }
        }
    }
    write_state(&st)?;
    let message = "Reused saved game and build paths".to_string();
    let active = active_project(&st);
    let state_data = full_state(active, &st, live_status(state, active), &message);
    Ok(json!({"ok": true, "state": state_data, "message": message}))
}

fn next_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", nanos & 0xffff_ffff_ffff)
}

fn slug_from_url(url: &str, ref_part: &str) -> String {
    let clean = url.trim_end_matches('/').trim_end_matches(".git");
    let tail = clean.rsplit('/').next().unwrap_or("build");
    let base: String = tail
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let short = sha256_file(Path::new(url));
    let _ = &short;
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hasher.update(ref_part.as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    let base = base.trim_matches('-');
    if base.is_empty() {
        format!("build-{}", &digest[..6])
    } else {
        format!("{}-{}", base, &digest[..6])
    }
}

fn add_builds_batch(text: String) -> Result<Value, String> {
    let mut st = read_state();
    let entries: Vec<String> = text
        .split(|c| c == '\n' || c == '\r' || c == ',')
        .map(|s| s.trim().to_string())
        .filter(|s| {
            !s.is_empty()
                && (s.starts_with("http://") || s.starts_with("https://") || s.starts_with("git@"))
        })
        .collect();
    if entries.is_empty() {
        return Ok(json!({"ok": false, "message": "Paste at least one HTTPS Git or release URL."}));
    }
    let mut added = 0usize;
    {
        let idx = active_index(&st);
        let project = &mut st["projects"][idx];
        let kit = normalize_kit(
            project
                .get("test_kit")
                .and_then(|v| v.as_str())
                .unwrap_or("standard"),
        );
        for entry in &entries {
            let (url, reference) = if let Some(pos) = entry.rfind('@') {
                if pos > entry.find("://").map(|i| i + 3).unwrap_or(0)
                    && !entry[pos + 1..].contains('/')
                {
                    (entry[..pos].to_string(), entry[pos + 1..].to_string())
                } else {
                    (entry.clone(), String::new())
                }
            } else {
                (entry.clone(), String::new())
            };
            let slug = slug_from_url(&url, &reference);
            let name = url
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(&slug)
                .trim_end_matches(".git")
                .to_string();
            if let Some(reason) = unsafe_build_reason(&slug, &name, &url) {
                return Ok(json!({"ok": false, "message": reason}));
            }
        }
        if !project
            .get("run_queue")
            .map(|v| v.is_array())
            .unwrap_or(false)
        {
            project["run_queue"] = json!([]);
        }
        for entry in entries {
            let (url, reference) = if let Some(pos) = entry.rfind('@') {
                if pos > entry.find("://").map(|i| i + 3).unwrap_or(0)
                    && !entry[pos + 1..].contains('/')
                {
                    (entry[..pos].to_string(), entry[pos + 1..].to_string())
                } else {
                    (entry.clone(), String::new())
                }
            } else {
                (entry.clone(), String::new())
            };
            let slug = slug_from_url(&url, &reference);
            let name = url
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(&slug)
                .trim_end_matches(".git")
                .to_string();
            let item = json!({
                "id": next_id(),
                "slug": slug,
                "name": name,
                "revision": if reference.is_empty() { "latest" } else { &reference },
                "test_kit": kit,
                "source": url,
                "exe_path": "",
                "paused": false,
                "status": "queued",
                "last_result": "",
                "nvidia_heap_mb": null,
            });
            if let Some(queue) = project["run_queue"].as_array_mut() {
                queue.push(item);
                added += 1;
            }
        }
    }
    write_state(&st)?;
    let msg = format!("Added {} build source(s) to the queue", added);
    let active = active_project(&st);
    let state_data = full_state(active, &st, idle_live(active), &msg);
    Ok(json!({"ok": true, "added": added, "state": state_data, "message": msg}))
}

fn import_local_build(path: String) -> Result<Value, String> {
    let target = PathBuf::from(path.trim());
    if !target.exists() {
        return Ok(
            json!({"ok": false, "message": format!("Path not found: {}", target.display())}),
        );
    }
    let exe = if target.is_dir() {
        fs::read_dir(&target)
            .ok()
            .and_then(|mut entries| {
                entries.find_map(|e| {
                    let p = e.ok()?.path();
                    if p.extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.eq_ignore_ascii_case("exe"))
                        .unwrap_or(false)
                    {
                        Some(p)
                    } else {
                        None
                    }
                })
            })
            .unwrap_or_else(|| target.clone())
    } else {
        target.clone()
    };
    let name = exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("local-build")
        .to_string();
    if let Some(reason) = unsafe_build_reason(&name, &name, exe.to_string_lossy().as_ref()) {
        return Ok(json!({"ok": false, "message": reason}));
    }
    let slug_base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let digest = sha256_file(&exe);
    let slug = format!(
        "{}-{}",
        slug_base.trim_matches('-'),
        &digest[..digest.len().min(6)]
    );
    let mut st = read_state();
    {
        let idx = active_index(&st);
        let project = &mut st["projects"][idx];
        if !project
            .get("local_builds")
            .map(|v| v.is_array())
            .unwrap_or(false)
        {
            project["local_builds"] = json!([]);
        }
        if let Some(locals) = project["local_builds"].as_array_mut() {
            if !locals
                .iter()
                .any(|b| b.get("slug").and_then(|v| v.as_str()) == Some(slug.as_str()))
            {
                locals.push(json!({
                    "slug": slug,
                    "name": name,
                    "exe": exe.to_string_lossy(),
                    "root": exe.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
                    "version": "local",
                    "sha256": digest,
                }));
            }
        }
    }
    write_state(&st)?;
    let msg = format!("Local build registered: {}", slug);
    let proj = active_project(&st);
    let kit = normalize_kit(
        proj.get("test_kit")
            .and_then(|v| v.as_str())
            .unwrap_or("standard"),
    );
    let item = json!({
        "id": next_id(), "slug": slug, "name": name, "revision": "local",
        "test_kit": kit, "source": "", "exe_path": exe.to_string_lossy(),
        "paused": false, "status": "queued", "last_result": "",
        "nvidia_heap_mb": null
    });
    let idx2 = active_index(&st);
    if let Some(queue) = st["projects"][idx2]["run_queue"].as_array_mut() {
        queue.push(item);
    }
    write_state(&st)?;
    Ok(json!({"ok": true, "message": msg}))
}

fn reorder_queue(ids: Vec<String>, offset: i32) -> Result<Value, String> {
    let mut st = read_state();
    {
        let idx = active_index(&st);
        let queue = st["projects"][idx]["run_queue"]
            .as_array_mut()
            .ok_or("No run queue")?;
        let ordered: Vec<String> = if offset > 0 {
            ids.iter().rev().cloned().collect()
        } else {
            ids.clone()
        };
        for id in ordered {
            if let Some(pos) = queue
                .iter()
                .position(|it| it.get("id").and_then(|v| v.as_str()) == Some(id.as_str()))
            {
                let new_pos = (pos as i32 + offset).clamp(0, queue.len() as i32 - 1) as usize;
                if new_pos != pos {
                    let item = queue.remove(pos);
                    queue.insert(new_pos, item);
                }
            }
        }
    }
    write_state(&st)?;
    Ok(
        json!({"ok": true, "state": full_state(active_project(&st), &st, json!({}), "Queue reordered")}),
    )
}

fn remove_queue_item(id: String) -> Result<Value, String> {
    let mut st = read_state();
    {
        let idx = active_index(&st);
        if let Some(queue) = st["projects"][idx]["run_queue"].as_array_mut() {
            queue.retain(|it| it.get("id").and_then(|v| v.as_str()) != Some(id.as_str()));
        }
    }
    write_state(&st)?;
    Ok(json!({"ok": true, "message": "Queue item removed"}))
}

fn delete_build(slug: String) -> Result<Value, String> {
    let slug = slug.trim().to_string();
    if slug.is_empty() {
        return Ok(json!({"ok": false, "message": "Select a build first."}));
    }
    let mut st = read_state();
    let idx = active_index(&st);
    let mut removed = false;
    let mut display = slug.clone();
    if let Some(queue) = st["projects"][idx]["run_queue"].as_array_mut() {
        if let Some(item) = queue.iter().find(|it| {
            it.get("slug")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case(&slug))
                .unwrap_or(false)
        }) {
            if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                display = name.to_string();
            }
        }
        let before = queue.len();
        queue.retain(|it| {
            !it.get("slug")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case(&slug))
                .unwrap_or(false)
        });
        if queue.len() != before {
            removed = true;
        }
    }
    if let Some(locals) = st["projects"][idx]["local_builds"].as_array_mut() {
        let before = locals.len();
        locals.retain(|it| {
            !it.get("slug")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case(&slug))
                .unwrap_or(false)
        });
        if locals.len() != before {
            removed = true;
        }
    }
    for key in ["build_registry", "build_jobs"] {
        if let Some(obj) = st["projects"][idx][key].as_object_mut() {
            let keys: Vec<String> = obj
                .keys()
                .filter(|k| k.eq_ignore_ascii_case(&slug))
                .cloned()
                .collect();
            for k in keys {
                obj.remove(&k);
                removed = true;
            }
        }
        if let Some(arr) = st["projects"][idx][key].as_array_mut() {
            let before = arr.len();
            arr.retain(|it| {
                !it.get("slug")
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case(&slug))
                    .unwrap_or(false)
            });
            if arr.len() != before {
                removed = true;
            }
        }
    }
    if let Ok(root) = catalog_add_root(active_project(&st)) {
        let catalog_path = root.join("builds").join("catalog.txt");
        if let Ok(text) = fs::read_to_string(&catalog_path) {
            let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let kept: Vec<&str> = text
                .lines()
                .filter(|line| {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') {
                        return true;
                    }
                    let first = trimmed.split('|').next().unwrap_or("").trim();
                    !first.eq_ignore_ascii_case(&slug)
                })
                .collect();
            let new_text = kept.join(nl);
            let old_text = text.trim_end_matches(|c| c == '\r' || c == '\n');
            if new_text != old_text {
                let suffix = if text.ends_with('\n') { nl } else { "" };
                let _ = fs::write(&catalog_path, format!("{}{}", new_text, suffix));
                removed = true;
            }
        }
    }
    if !removed {
        return Ok(
            json!({"ok": false, "message": format!("Build not found in projects.json: {}", slug)}),
        );
    }
    write_state(&st)?;
    Ok(json!({"ok": true, "message": format!("Deleted build: {}", display)}))
}

fn pause_resume_queue(ids: Vec<String>) -> Result<Value, String> {
    if ids.is_empty() {
        return Ok(json!({"ok": false, "message": "Select a queue item first"}));
    }
    let mut st = read_state();
    {
        let idx = active_index(&st);
        if let Some(queue) = st["projects"][idx]["run_queue"].as_array_mut() {
            for item in queue.iter_mut() {
                let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if ids.iter().any(|x| x == id) {
                    let cur = item
                        .get("paused")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    item["paused"] = json!(!cur);
                }
            }
        }
    }
    write_state(&st)?;
    Ok(json!({"ok": true, "message": "Queue pause state updated"}))
}

fn open_folder(path: String) -> Value {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return json!({"ok": false, "message": "No folder path set."});
    }
    let p = PathBuf::from(trimmed);
    let target = if p.is_file() {
        p.parent().map(|x| x.to_path_buf()).unwrap_or(p.clone())
    } else {
        p
    };
    if !target.exists() {
        return json!({"ok": false, "message": format!("Folder not found: {}", target.display())});
    }
    let result = explorer_command(target.to_string_lossy().as_ref(), false).spawn();
    match result {
        Ok(_) => json!({"ok": true, "message": "Opened folder"}),
        Err(err) => json!({"ok": false, "message": err.to_string()}),
    }
}

/// Accepts only an existing `.zip` file, so the webview cannot start other programs through Explorer.
fn checked_result_zip(path: &str) -> Result<String, String> {
    let text = display_path(Path::new(path.trim()));
    if text.is_empty() {
        return Err("No ZIP found".to_string());
    }
    let target = PathBuf::from(&text);
    if !target.is_absolute() || !is_zip_path(&target) || text.contains('"') {
        return Err(format!("Not a results ZIP: {}", text));
    }
    if !target.is_file() {
        return Err(format!("No ZIP found: {}", text));
    }
    Ok(text)
}

/// Explorer parses its own command line: `/select,"<path>"` needs the quotes around the path only, and
/// Command::arg would quote the whole argument. No shell is involved, and the path was checked for quotes.
#[cfg(windows)]
fn explorer_command(target: &str, select: bool) -> Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new("explorer");
    if select {
        cmd.raw_arg(format!("/select,\"{}\"", target));
    } else {
        cmd.raw_arg(format!("\"{}\"", target));
    }
    cmd
}

#[cfg(not(windows))]
fn explorer_command(target: &str, select: bool) -> Command {
    let path = Path::new(target);
    // Without an archive handler xdg-open silently does nothing for a ZIP, so show the file's
    // folder instead.
    let has_zip_handler = Command::new("xdg-mime")
        .args(["query", "default", "application/zip"])
        .output()
        .map(|out| !String::from_utf8_lossy(&out.stdout).trim().is_empty())
        .unwrap_or(false);
    let mut cmd = Command::new("xdg-open");
    cmd.arg(if select || (is_zip_path(path) && !has_zip_handler) {
        path.parent().unwrap_or(path)
    } else {
        path
    });
    cmd
}

fn open_in_explorer(path: &str, select: bool) -> Value {
    let target = match checked_result_zip(path) {
        Ok(target) => target,
        Err(message) => return json!({"ok": false, "message": message}),
    };
    // No "message" on success: the UI reloads the whole state for results that carry one.
    match explorer_command(&target, select).spawn() {
        Ok(_) => json!({"ok": true, "path": target}),
        Err(err) => json!({"ok": false, "message": format!("Could not start Explorer: {}", err)}),
    }
}

/// Opens one results ZIP with its default program.
fn open_result_zip(path: String) -> Value {
    open_in_explorer(&path, false)
}

/// Opens the folder of one results ZIP with the file selected.
fn open_result_zip_folder(path: String) -> Value {
    open_in_explorer(&path, true)
}

fn open_elevated_logs_folder() -> Value {
    let base = std::env::var_os("TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("DoraBench");
    if let Err(err) = fs::create_dir_all(&dir) {
        return json!({"ok": false, "message": format!("Could not create logs folder: {}", err)});
    }
    match explorer_command(dir.to_string_lossy().as_ref(), false).spawn() {
        Ok(_) => json!({"ok": true}),
        Err(err) => json!({"ok": false, "message": format!("Could not open logs folder: {}", err)}),
    }
}

fn open_kit_zips_folder() -> Value {
    let st = read_state();
    let project = active_project(&st);
    let Some(dir) = active_zips_dir(project) else {
        return json!({"ok": false, "message": "Active kit folder not found."});
    };
    if let Err(err) = fs::create_dir_all(&dir) {
        return json!({"ok": false, "message": format!("Could not create zips folder: {}", err)});
    }
    match explorer_command(dir.to_string_lossy().as_ref(), false).spawn() {
        Ok(_) => json!({"ok": true}),
        Err(err) => json!({"ok": false, "message": format!("Could not open zips folder: {}", err)}),
    }
}

fn open_build_folder(slug: String) -> Value {
    let slug = slug.trim();
    if slug.is_empty() {
        return json!({"ok": false, "message": "Select a build first."});
    }
    let st = read_state();
    let project = active_project(&st);
    for card in project_builds(project) {
        if card.get("slug").and_then(|v| v.as_str()) == Some(slug) {
            let folder = card.get("folder").and_then(|v| v.as_str()).unwrap_or("");
            if !folder.is_empty() && Path::new(folder).is_dir() {
                return open_folder(folder.to_string());
            }
            break;
        }
    }
    json!({"ok": false, "message": "Build folder not created yet"})
}

fn add_kit(path: Option<String>, state: &AppState) -> Result<Value, String> {
    let _idle = idle_project_guard(state)?;
    let Some(path) = path else {
        return Ok(json!({"ok": false, "message": "Kit folder path required."}));
    };
    let p = PathBuf::from(path);
    if !p.is_dir() {
        return Ok(json!({"ok": false, "message": "Kit folder not found."}));
    }
    let name = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Kit")
        .to_string();
    let is_kit3 = !name.eq_ignore_ascii_case("kit4")
        && p.join("Start-Bench.ps1").is_file()
        && p.join("scripts").join("run_bench.ps1").is_file();
    let kit_mode = if is_kit3 { "kit3" } else { "standard" };
    let mut st = read_state();
    let had_projects = st
        .get("projects")
        .and_then(|v| v.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let previous = active_project(&st).clone();
    let mut project = json!({
        "name": name, "root": p.to_string_lossy(), "mode": "activity",
        "build_dir": "", "game": "", "presentmon": "", "source": "", "ref": "", "code": "", "only": "",
        "imports": [], "zip_output": "", "test_kit": kit_mode,
        "run_queue": [], "local_builds": [], "build_registry": {},
        "kit3_root": if is_kit3 { p.to_string_lossy().to_string() } else { String::new() }
    });
    if had_projects {
        safeguard::inherit_kit_paths(&mut project, &previous);
    }
    if let Some(projects) = st["projects"].as_array_mut() {
        projects.push(project);
        st["active"] = json!(projects.len() - 1);
    }
    write_state(&st)?;
    Ok(json!({"ok": true, "message": format!("Added kit: {}", name)}))
}

fn remove_kit(state: &AppState) -> Result<Value, String> {
    let _idle = idle_project_guard(state)?;
    let mut st = read_state();
    let len = st["projects"].as_array().map(|a| a.len()).unwrap_or(0);
    if len <= 1 {
        return Ok(json!({"ok": false, "message": "At least one kit must remain."}));
    }
    let idx = active_index(&st);
    if let Some(projects) = st["projects"].as_array_mut() {
        projects.remove(idx);
        st["active"] = json!(idx.min(projects.len() - 1));
    }
    write_state(&st)?;
    Ok(json!({"ok": true, "message": "Kit removed"}))
}

fn idle_live(project: &Value) -> Value {
    let mut live =
        json!({"state":"IDLE","running":false,"elapsed":0.0,"fps":"-","vram":"-","label":""});
    if let Some(sequence) = latest_run_summary_passes(project) {
        live["pass"] = json!(sequence);
    }
    live
}

fn resolve_executable_path(project: &Value, item: &Value, slug: &str) -> String {
    let queued_exe = item.get("exe_path").and_then(|v| v.as_str()).unwrap_or("");
    if !queued_exe.is_empty() && Path::new(queued_exe).is_file() {
        return queued_exe.to_string();
    }
    if let Some(locals) = project.get("local_builds").and_then(|v| v.as_array()) {
        for local in locals {
            if local.get("slug").and_then(|v| v.as_str()) == Some(slug) {
                if let Some(exe) = local.get("exe").and_then(|v| v.as_str()) {
                    if Path::new(exe).is_file() {
                        return exe.to_string();
                    }
                }
            }
        }
    }
    let work = paths::builds(project);
    if !work.as_os_str().is_empty() {
        let info_path = work.join("build-info").join(format!("{}.json", slug));
        if let Ok(text) = fs::read_to_string(&info_path) {
            if let Ok(info) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
                let run_exe = info.get("runExe").and_then(|v| v.as_str()).unwrap_or("");
                if !run_exe.is_empty() {
                    let candidate = work.join(format!("{}-run", slug)).join(run_exe);
                    if candidate.is_file() {
                        return candidate.to_string_lossy().to_string();
                    }
                }
                if let Some(exe_hint) = info.get("exe").and_then(|v| v.as_str()) {
                    if let Some(name) = Path::new(exe_hint).file_name() {
                        let candidate = work.join(format!("{}-run", slug)).join(name);
                        if candidate.is_file() {
                            return candidate.to_string_lossy().to_string();
                        }
                    }
                    let src_candidate = work.join(format!("{}-src", slug)).join(exe_hint);
                    if src_candidate.is_file() {
                        return src_candidate.to_string_lossy().to_string();
                    }
                }
            }
        }
    }
    for card in project_builds(project) {
        let same_slug = card.get("slug").and_then(|v| v.as_str()) == Some(slug);
        let same_queue = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(|qid| {
                !qid.is_empty() && card.get("queueItem").and_then(|v| v.as_str()) == Some(qid)
            })
            .unwrap_or(false);
        if same_slug || same_queue {
            if let Some(path) = card.get("path").and_then(|v| v.as_str()) {
                if Path::new(path).is_file() {
                    return path.to_string();
                }
            }
        }
    }
    String::new()
}

fn set_queue_status(item_id: Option<&str>, status: &str, last_result: &str) {
    let Some(item_id) = item_id.filter(|s| !s.is_empty()) else {
        return;
    };
    let mut st = read_state();
    let idx = active_index(&st);
    let mut changed = false;
    if let Some(queue) = st["projects"][idx]["run_queue"].as_array_mut() {
        for item in queue.iter_mut() {
            if item.get("id").and_then(|v| v.as_str()) == Some(item_id) {
                item["status"] = json!(status);
                if !last_result.is_empty() {
                    item["last_result"] = json!(last_result);
                }
                changed = true;
                break;
            }
        }
    }
    if changed {
        let _ = write_state(&st);
    }
}

fn prepare_fail(item_id: Option<&str>, msg: String) -> Result<PreparedRun, String> {
    if item_id.is_some() {
        set_queue_status(item_id, "error", &msg);
    }
    Err(msg)
}

fn normalize_run_slug(slug: Option<String>) -> Option<String> {
    slug.and_then(|s| {
        let trimmed = s.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    })
}

const RUN1_RESET_KIT_PERMISSIONS_PS: &str = r#"function Reset-KitPermissions([string[]]$Paths) {
    $admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    foreach ($p in $Paths) {
        if (-not $p -or -not (Test-Path -LiteralPath $p)) { continue }
        if ($admin) { try { takeown /F $p /R /A /D Y 2>&1 | Out-Null } catch {} }
        try { icacls $p /reset /T /C /Q 2>&1 | Out-Null } catch {}
    }
    $global:LASTEXITCODE = 0
}"#;

const RESET_KIT_PERMISSIONS_PS: &str = r#"function Reset-KitPermissions([string[]]$Paths) {
    try {
        $admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)
        if (-not $admin) { return }
        foreach ($p in $Paths) {
            if (-not $p -or -not (Test-Path -LiteralPath $p)) { continue }
            try {
                takeown /F $p /R /A /D Y 2>&1 | Out-Null
                if ($LASTEXITCODE -ne 0) { Write-Warning ("Reset-KitPermissions: takeown failed for {0} (exit {1})" -f $p, $LASTEXITCODE) }
            } catch { Write-Warning ("Reset-KitPermissions: takeown failed for {0}: {1}" -f $p, $_.Exception.Message) }
            try {
                icacls $p /reset /T /C /Q 2>&1 | Out-Null
                if ($LASTEXITCODE -ne 0) { Write-Warning ("Reset-KitPermissions: icacls failed for {0} (exit {1})" -f $p, $LASTEXITCODE) }
            } catch { Write-Warning ("Reset-KitPermissions: icacls failed for {0}: {1}" -f $p, $_.Exception.Message) }
        }
    } catch { Write-Warning ("Reset-KitPermissions failed: " + $_.Exception.Message) }
}"#;

const PERM_RESET_V3_BEGIN: &str = "# dora-perm-reset v3 begin";
const PERM_RESET_V3_END: &str = "# dora-perm-reset v3 end";
const PERM_RESET_V2_BEGIN: &str = "# dora-perm-reset v2 begin";
const PERM_RESET_V2_END: &str = "# dora-perm-reset v2 end";

fn marker_block<'a>(text: &'a str, role: &str) -> Option<&'a str> {
    let begin = format!("{} {}", PERM_RESET_V3_BEGIN, role);
    let end = format!("{} {}", PERM_RESET_V3_END, role);
    let start = text.find(&begin)? + begin.len();
    let rest = &text[start..];
    let end_pos = rest.find(&end)?;
    Some(&rest[..end_pos])
}

fn text_has_permission_reset(text: &str) -> bool {
    let function_ok = marker_block(text, "function")
        .map(|block| block.contains("function Reset-KitPermissions"))
        .unwrap_or(false);
    let pre_ok = marker_block(text, "pre")
        .map(|block| block.contains("Reset-KitPermissions $doraResetPaths"))
        .unwrap_or(false);
    let post_ok = marker_block(text, "post")
        .map(|block| {
            block.contains("Reset-KitPermissions $doraResetPaths")
                && block.contains("$global:LASTEXITCODE = $saved")
        })
        .unwrap_or(false);
    function_ok && pre_ok && post_ok
}

fn script_has_permission_reset(path: &Path) -> bool {
    fs::read_to_string(path)
        .map(|text| text_has_permission_reset(&text))
        .unwrap_or(false)
}

fn strip_reset_blocks(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    let mut end_marker = String::new();
    for segment in text.split_inclusive('\n') {
        let line = segment.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start();
        if skipping {
            if trimmed.starts_with(&end_marker) {
                skipping = false;
                end_marker.clear();
            }
            continue;
        }
        if trimmed.starts_with(PERM_RESET_V3_BEGIN) {
            skipping = true;
            end_marker = PERM_RESET_V3_END.to_string();
            continue;
        }
        if trimmed.starts_with(PERM_RESET_V2_BEGIN) {
            skipping = true;
            end_marker = PERM_RESET_V2_END.to_string();
            continue;
        }
        out.push_str(segment);
    }
    out
}

fn strip_run1_reset_function(text: &str) -> String {
    text.replace(&format!("{}\n\n", RUN1_RESET_KIT_PERMISSIONS_PS), "")
        .replace(&format!("{}\n", RUN1_RESET_KIT_PERMISSIONS_PS), "")
        .replace(RUN1_RESET_KIT_PERMISSIONS_PS, "")
}

fn strip_run1_start_bench_patches(text: String) -> String {
    let mut cleaned = strip_run1_reset_function(&text);
    let pre = "$doraResetPaths = @((Join-Path $dir 'results'), (Join-Path $dir 'zips'), (Join-Path $dir 'gamelogs'), (Join-Path $dir 'studio-logs'))\nReset-KitPermissions $doraResetPaths\n$doraBenchCode = 0\n";
    cleaned = cleaned.replace(pre, "");
    let old_finally = "} finally {\n    $doraBenchCode = $LASTEXITCODE\n    Restore-Switches\n    Clear-OrphanBenchEtwSessions | Out-Null\n    Reset-KitPermissions $doraResetPaths\n    $global:LASTEXITCODE = $doraBenchCode\n}";
    let original_finally =
        "} finally {\n    Restore-Switches\n    Clear-OrphanBenchEtwSessions | Out-Null\n}";
    cleaned = cleaned.replace(old_finally, original_finally);
    cleaned = cleaned.replace(
        "if ($doraBenchCode -and $doraBenchCode -ne 0) { exit $doraBenchCode }\n",
        "",
    );
    cleaned
}

fn patch_start_bench_text(original: &str) -> Result<String, String> {
    let normalized = original.replace("\r\n", "\n");
    if text_has_permission_reset(&normalized) {
        return Ok(original.to_string());
    }
    let base = strip_run1_start_bench_patches(strip_reset_blocks(&normalized));
    let dir_anchor = "$dir = $PSScriptRoot\n";
    let open_anchor = "if ($MyInvocation.InvocationName -ne '.') {\n";
    let end_anchor = "\"$(Get-Date -Format HH:mm:ss) bench finished. Send the zips in $dir\\zips (README.md, 'Step 4').\"\n\n}\n";
    if !base.contains(dir_anchor) {
        return Err("missing $dir = $PSScriptRoot anchor".to_string());
    }
    if !base.contains(open_anchor) {
        return Err("missing main block anchor".to_string());
    }
    if !base.contains(end_anchor) {
        return Err("missing final bench-finished message anchor".to_string());
    }
    let function_block = format!(
        "{} function\n{}\n{} function\n",
        PERM_RESET_V3_BEGIN, RESET_KIT_PERMISSIONS_PS, PERM_RESET_V3_END
    );
    let pre_block = format!(
        "{} pre\n$doraResetPaths = @((Join-Path $dir 'results'), (Join-Path $dir 'zips'), (Join-Path $dir 'gamelogs'), (Join-Path $dir 'studio-logs'))\ntry {{ Reset-KitPermissions $doraResetPaths }} catch {{ Write-Warning (\"Reset-KitPermissions failed: \" + $_.Exception.Message) }}\ntry {{\n{} pre\n",
        PERM_RESET_V3_BEGIN, PERM_RESET_V3_END
    );
    let post_block = format!(
        "{} post\n}} finally {{\n    $saved = $LASTEXITCODE\n    if ($null -eq $saved) {{ $saved = 0 }}\n    try {{ Reset-KitPermissions $doraResetPaths }} catch {{ Write-Warning (\"Reset-KitPermissions failed: \" + $_.Exception.Message) }}\n    $global:LASTEXITCODE = $saved\n}}\n{} post\n",
        PERM_RESET_V3_BEGIN, PERM_RESET_V3_END
    );
    let mut updated = base.replacen(
        dir_anchor,
        &format!("{}\n{}", dir_anchor, function_block),
        1,
    );
    updated = updated.replacen(open_anchor, &format!("{}{}", open_anchor, pre_block), 1);
    updated = updated.replacen(
        end_anchor,
        &format!("\"$(Get-Date -Format HH:mm:ss) bench finished. Send the zips in $dir\\zips (README.md, 'Step 4').\"\n\n{}}}\n", post_block),
        1,
    );
    let updated = if original.contains("\r\n") {
        updated.replace('\n', "\r\n")
    } else {
        updated
    };
    Ok(updated)
}

/// Extends the installed Start-Bench.ps1 with the optional NVIDIA heap argument and
/// forwards it to scripts/run_bench.ps1. Idempotent and anchor-based; unchanged files
/// without the expected anchors are left alone.
fn patch_start_bench_nvidia_heap_text(original: &str) -> String {
    let normalized = original.replace("\r\n", "\n");
    let mut text = normalized.clone();
    let param_anchor = "    [string]$PresentMonPath = ''              # PresentMon override, validated by the Intel check; test hook\n)";
    let param_replacement = "    [string]$PresentMonPath = '',             # PresentMon override, validated by the Intel check; test hook\n    [ValidateSet(0, 1024, 2048)][int]$NvidiaHeapMb = 0   # NVIDIA shader heap override in MiB: 0 = default\n)";
    if text.contains(param_anchor) {
        text = text.replacen(param_anchor, param_replacement, 1);
    }
    let env_anchor = "$env:BENCH_RUN_CODE = $Code\n";
    let env_replacement = "$env:BENCH_RUN_CODE = $Code\nif ($NvidiaHeapMb -gt 0) { $env:BENCH_NVIDIA_HEAP_MB = [string]$NvidiaHeapMb }\n";
    if !text.contains("BENCH_NVIDIA_HEAP_MB") && text.contains(env_anchor) {
        text = text.replacen(env_anchor, env_replacement, 1);
    }
    let hashtable_anchor = "        $a = @{ Name = $next.Name; Play = (Resolve-Kit $f[1]); Proc = $f[2]; WorldTimeout = [int]$f[5]; Console = $next.Console }\n";
    let hashtable_replacement = "        $nvHeapMb = if ($NvidiaHeapMb -gt 0) { [int]$NvidiaHeapMb } elseif ($env:BENCH_NVIDIA_HEAP_MB) { [int]$env:BENCH_NVIDIA_HEAP_MB } else { 0 }\n        $a = @{ Name = $next.Name; Play = (Resolve-Kit $f[1]); Proc = $f[2]; WorldTimeout = [int]$f[5]; Console = $next.Console; NvidiaHeapMb = $nvHeapMb }\n";
    if text.contains(hashtable_anchor) {
        text = text.replacen(hashtable_anchor, hashtable_replacement, 1);
    }
    if !text.contains("BENCH_WIPE_SHADER_CACHE") {
        let anchor = "NvidiaHeapMb = $nvHeapMb }\n";
        text = text.replacen(anchor, &format!("{anchor}        if ($env:BENCH_WIPE_SHADER_CACHE -eq '1') {{ $a.WipeShaderCache = $true }}\n"), 1);
    }
    if original.contains("\r\n") {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

/// Points the installed Start-Bench.ps1's results writes at BENCH_RESULTS_DIR, so a
/// user-owned fallback results folder (os error 5 on the kit's own results folder) covers
/// run-info, the resume list, the per-run logs and the cancel marker too. Idempotent.
fn patch_start_bench_results_dir_text(original: &str) -> String {
    if original.contains("BENCH_RESULTS_DIR") {
        return original.to_string();
    }
    let normalized = original.replace("\r\n", "\n");
    let mut text = normalized;
    let anchor = "New-Item -ItemType Directory -Force \"$dir\\results\", \"$dir\\zips\", \"$dir\\gamelogs\" | Out-Null";
    let replacement = "$resultsDir = if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR } else { Join-Path $dir 'results' }\nNew-Item -ItemType Directory -Force $resultsDir, \"$dir\\zips\", \"$dir\\gamelogs\" | Out-Null";
    if text.contains(anchor) {
        text = text.replacen(anchor, replacement, 1);
    }
    text = text.replace(
        "ConvertTo-Json | Set-Content \"$dir\\results\\run-info.json\" -Encoding ascii",
        "ConvertTo-Json | Set-Content \"$resultsDir\\run-info.json\" -Encoding ascii",
    );
    text = text.replace(
        "Write-Output (\"FAIRBENCH_CANCELLED=\" + (Join-Path $dir 'results'))",
        "Write-Output (\"FAIRBENCH_CANCELLED=\" + $resultsDir)",
    );
    text = text.replace(
        "$done = @(Get-Content \"$dir\\results\\done.txt\" -ErrorAction SilentlyContinue)",
        "$done = @(Get-Content \"$resultsDir\\done.txt\" -ErrorAction SilentlyContinue)",
    );
    text = text.replace(
        "| Tee-Object -FilePath \"$dir\\results\\$($next.Name).log\"",
        "| Tee-Object -FilePath \"$resultsDir\\$($next.Name).log\"",
    );
    text = text.replace(
        "Add-Content \"$dir\\results\\done.txt\" $next.Name",
        "Add-Content \"$resultsDir\\done.txt\" $next.Name",
    );
    if original.contains("\r\n") {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

/// Points the installed run_bench.ps1's results root at BENCH_RESULTS_DIR. Idempotent.
fn patch_run_bench_results_dir_text(original: &str) -> String {
    if original.contains("BENCH_RESULTS_DIR") {
        return original.to_string();
    }
    let anchor = "$out = Join-Path $Kit \"results\\$Name\"";
    if !original.contains(anchor) {
        return original.to_string();
    }
    let normalized = original.replace("\r\n", "\n");
    let replacement = "# The results root: Dora sends a user-owned folder (BENCH_RESULTS_DIR) when the kit's own\n# results folder is write-denied (os error 5), so the run can start without a UAC prompt.\n$resultsRoot = if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR } else { Join-Path $Kit 'results' }\n$out = Join-Path $resultsRoot $Name";
    let text = normalized.replacen(anchor, replacement, 1);
    if original.contains("\r\n") {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

/// Points the installed pack_run.ps1 at BENCH_RESULTS_DIR so a fallback run still packs.
/// Idempotent.
fn patch_pack_run_results_dir_text(original: &str) -> String {
    if original.contains("BENCH_RESULTS_DIR") {
        return original.to_string();
    }
    let anchor = "$run = \"$o\\results\\$Name\"";
    if !original.contains(anchor) {
        return original.to_string();
    }
    let normalized = original.replace("\r\n", "\n");
    let replacement = "# The results root: Dora sends a user-owned folder (BENCH_RESULTS_DIR) when the kit's own\n# results folder is write-denied (os error 5), so packing reads the run from there.\n$resultsRoot = if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR } else { \"$o\\results\" }\n$run = Join-Path $resultsRoot $Name";
    let mut text = normalized.replacen(anchor, replacement, 1);
    text = text.replace("\"$o\\results\\$Name.log\"", "\"$resultsRoot\\$Name.log\"");
    text = text.replace(
        "\"$o\\results\\pc-info.json\"",
        "\"$resultsRoot\\pc-info.json\"",
    );
    text = text.replace(
        "\"$o\\results\\run-info.json\"",
        "\"$resultsRoot\\run-info.json\"",
    );
    if original.contains("\r\n") {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

fn kit3_wrapper_script() -> String {
    let mut script = String::new();
    script.push_str("param(\n    [string]$Runner = '',\n    [string]$KitRoot = '',\n    [Parameter(ValueFromRemainingArguments=$true)]\n    [string[]]$RunnerArgs = @()\n)\n$ErrorActionPreference = 'Continue'\n");
    script.push_str(&format!(
        "{} function\n{}\n{} function\n",
        PERM_RESET_V3_BEGIN, RESET_KIT_PERMISSIONS_PS, PERM_RESET_V3_END
    ));
    script.push_str("$doraResetPaths = @((Join-Path $KitRoot 'results'), (Join-Path $KitRoot 'zips'), (Join-Path $KitRoot 'gamelogs'), (Join-Path $KitRoot 'studio-logs'))\n");
    script.push_str(&format!(
        "{} pre\ntry {{ Reset-KitPermissions $doraResetPaths }} catch {{ Write-Warning (\"Reset-KitPermissions failed: \" + $_.Exception.Message) }}\n{} pre\n",
        PERM_RESET_V3_BEGIN, PERM_RESET_V3_END
    ));
    script.push_str(r#"function ConvertTo-DoraQuotedArgument([string]$Value) {
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.Append('"')
    $bs = 0
    foreach ($ch in $Value.ToCharArray()) {
        if ($ch -eq '\') { $bs++ }
        elseif ($ch -eq '"') {
            [void]$sb.Append('\', (2 * $bs) + 1)
            [void]$sb.Append('"')
            $bs = 0
        } else {
            if ($bs -gt 0) { [void]$sb.Append('\', $bs); $bs = 0 }
            [void]$sb.Append($ch)
        }
    }
    if ($bs -gt 0) { [void]$sb.Append('\', 2 * $bs) }
    [void]$sb.Append('"')
    return $sb.ToString()
}
$code = 1
try {
    $doraPowerShell = Join-Path $PSHOME 'powershell.exe'
    if (-not (Test-Path -LiteralPath $doraPowerShell)) { $doraPowerShell = 'powershell.exe' }
    $doraArgLine = New-Object System.Text.StringBuilder
    [void]$doraArgLine.Append('-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File ')
    [void]$doraArgLine.Append((ConvertTo-DoraQuotedArgument $Runner))
    foreach ($doraArg in @($RunnerArgs)) {
        [void]$doraArgLine.Append(' ')
        [void]$doraArgLine.Append((ConvertTo-DoraQuotedArgument ([string]$doraArg)))
    }
    $doraPsi = New-Object System.Diagnostics.ProcessStartInfo
    $doraPsi.FileName = $doraPowerShell
    $doraPsi.Arguments = $doraArgLine.ToString()
    $doraPsi.WorkingDirectory = [System.IO.Directory]::GetCurrentDirectory()
    $doraPsi.UseShellExecute = $false
    $doraPsi.CreateNoWindow = $true
    $doraPsi.WindowStyle = 'Hidden'
    $doraPsi.RedirectStandardOutput = $true
    $doraPsi.RedirectStandardError = $true
    $doraProc = [System.Diagnostics.Process]::Start($doraPsi)
    $doraOutTask = $doraProc.StandardOutput.ReadLineAsync()
    $doraErrTask = $doraProc.StandardError.ReadLineAsync()
    while ($doraOutTask -or $doraErrTask) {
        $doraWait = New-Object System.Collections.Generic.List[System.Threading.Tasks.Task]
        if ($doraOutTask) { [void]$doraWait.Add($doraOutTask) }
        if ($doraErrTask) { [void]$doraWait.Add($doraErrTask) }
        $doraIdx = [System.Threading.Tasks.Task]::WaitAny($doraWait.ToArray(), 100)
        if ($doraIdx -lt 0) { continue }
        $doraDone = $doraWait[$doraIdx]
        if ($doraOutTask -and [object]::ReferenceEquals($doraDone, $doraOutTask)) {
            $doraLine = $doraOutTask.GetAwaiter().GetResult()
            if ($null -ne $doraLine) { [Console]::Out.WriteLine($doraLine); $doraOutTask = $doraProc.StandardOutput.ReadLineAsync() }
            else { $doraOutTask = $null }
        } elseif ($doraErrTask -and [object]::ReferenceEquals($doraDone, $doraErrTask)) {
            $doraLine = $doraErrTask.GetAwaiter().GetResult()
            if ($null -ne $doraLine) { [Console]::Error.WriteLine($doraLine); $doraErrTask = $doraProc.StandardError.ReadLineAsync() }
            else { $doraErrTask = $null }
        }
    }
    $doraProc.WaitForExit()
    $global:LASTEXITCODE = $doraProc.ExitCode
    $code = $LASTEXITCODE
} catch {
    Write-Warning ("Alternate Kit runner failed: " + $_.Exception.Message)
    $code = 1
} finally {
"#);
    script.push_str(&format!("    {} post\n", PERM_RESET_V3_BEGIN));
    script.push_str("    $saved = $LASTEXITCODE\n    if ($null -eq $saved) { $saved = 0 }\n    try { Reset-KitPermissions $doraResetPaths } catch { Write-Warning (\"Reset-KitPermissions failed: \" + $_.Exception.Message) }\n    $global:LASTEXITCODE = $saved\n");
    script.push_str(&format!("    {} post\n", PERM_RESET_V3_END));
    script.push_str("}\nexit $code\n");
    script
}

fn prepare_kit3_wrapper() -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("DoraBench");
    if let Err(err) = fs::create_dir_all(&dir) {
        log_permission_reset_warning(format!(
            "Could not create {}: {}; Alternate Kit will use Rust fallback",
            dir.display(),
            err
        ));
        return None;
    }
    let path = dir.join("run_kit3_reset_wrapper.ps1");
    let tmp = dir.join(format!("run_kit3_reset_wrapper.{}.tmp", std::process::id()));
    if let Err(err) = fs::write(&tmp, kit3_wrapper_script()) {
        log_permission_reset_warning(format!(
            "Could not write {}: {}; Alternate Kit will use Rust fallback",
            tmp.display(),
            err
        ));
        let _ = fs::remove_file(&tmp);
        return None;
    }
    if let Err(err) = fs::rename(&tmp, &path) {
        log_permission_reset_warning(format!(
            "Could not replace {}: {}; Alternate Kit will use Rust fallback",
            path.display(),
            err
        ));
        let _ = fs::remove_file(&tmp);
        return None;
    }
    eprintln!(
        "[permission-reset] Alternate Kit: using generated wrapper {}",
        path.display()
    );
    Some(path)
}

fn strip_run1_kit3_patches(original: &str) -> String {
    let normalized = strip_reset_blocks(&original.replace("\r\n", "\n"));
    let mut cleaned = strip_run1_reset_function(&normalized);
    for line in [
        "$doraKitOutput = @((Join-Path $KitRoot 'logs'), (Join-Path $KitRoot 'out'), (Join-Path $KitRoot 'zips'), (Join-Path $KitRoot 'failed_runs'))\n",
        "Reset-KitPermissions $doraKitOutput\n",
        "$doraBenchCode = 0\n",
        "    $doraBenchCode = $LASTEXITCODE\n",
        "    Reset-KitPermissions $doraKitOutput\n",
        "    $global:LASTEXITCODE = $doraBenchCode\n",
    ] {
        cleaned = cleaned.replace(line, "");
    }
    if original.contains("\r\n") {
        cleaned.replace('\n', "\r\n")
    } else {
        cleaned
    }
}

#[allow(dead_code)]
fn strip_run1_kit3_runner_patch(path: &Path, assets_root: Option<&Path>) {
    if !path.is_file() {
        return;
    }
    if let Some(assets) = assets_root {
        if let (Ok(runner_path), Ok(assets_path)) =
            (fs::canonicalize(path), fs::canonicalize(assets))
        {
            if runner_path.starts_with(&assets_path) {
                return;
            }
        }
    }
    let original = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            log_permission_reset_warning(format!("Could not read {}: {}", path.display(), err));
            return;
        }
    };
    let updated = strip_run1_kit3_patches(&original);
    if updated != original {
        match fs::write(path, updated) {
            Ok(()) => eprintln!(
                "[permission-reset] Stripped Run 1 permission blocks from {}",
                path.display()
            ),
            Err(err) => log_permission_reset_warning(format!(
                "Could not strip Run 1 blocks from {}: {}",
                path.display(),
                err
            )),
        }
    }
}

fn refresh_kit_universal_files(root: &Path, assets_root: Option<&Path>) {
    let Some(assets) = assets_root else {
        return;
    };
    let zip_path = assets.join("activity-bench-kit.zip");
    if !zip_path.is_file() {
        return;
    }
    let file = match fs::File::open(&zip_path) {
        Ok(file) => file,
        Err(err) => {
            log_permission_reset_warning(format!("Could not open {}: {}", zip_path.display(), err));
            return;
        }
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(archive) => archive,
        Err(err) => {
            log_permission_reset_warning(format!("Could not read {}: {}", zip_path.display(), err));
            return;
        }
    };
    for name in [
        "activity-bench-kit/universal/universal_fairkit.py",
        "activity-bench-kit/universal/README.md",
    ] {
        let mut entry = match archive.by_name(name) {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let mut bytes = Vec::new();
        use std::io::Read;
        if let Err(err) = entry.read_to_end(&mut bytes) {
            log_permission_reset_warning(format!("Could not read {} from kit ZIP: {}", name, err));
            continue;
        }
        let dst = root.join(name.trim_start_matches("activity-bench-kit/"));
        if fs::read(&dst)
            .map(|existing| existing == bytes)
            .unwrap_or(false)
        {
            continue;
        }
        if let Some(parent) = dst.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                log_permission_reset_warning(format!(
                    "Could not create {}: {}",
                    parent.display(),
                    err
                ));
                continue;
            }
        }
        let file_name = dst
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("universal");
        let tmp = dst.with_file_name(format!("{}.dora-refresh.tmp", file_name));
        if let Err(err) = fs::write(&tmp, &bytes) {
            log_permission_reset_warning(format!("Could not write {}: {}", tmp.display(), err));
            continue;
        }
        if dst.exists() {
            if let Err(err) = fs::remove_file(&dst) {
                log_permission_reset_warning(format!(
                    "Could not replace {}: {}",
                    dst.display(),
                    err
                ));
                let _ = fs::remove_file(&tmp);
                continue;
            }
        }
        if let Err(err) = fs::rename(&tmp, &dst) {
            log_permission_reset_warning(format!("Could not finalize {}: {}", dst.display(), err));
            let _ = fs::remove_file(&tmp);
        }
    }
}

/// Refreshes an old kit's scripts\setup.ps1 and scripts\run_bench.ps1 from the bundled
/// kit scripts. Linked kit folders are not synced like the Alternate Kit tree, so a kit
/// set up with an older Dora keeps its original scripts forever: a victory-only scanner
/// then skips builds the current kit runs fine (for example Dagorhir or funk-larp). The
/// refresh only replaces a script that predates the current one, judged by a marker the
/// current script carries, backs the old copy up first and logs what it did. A missing
/// script is written from the bundled copy when the kit folder exists and is writable.
fn refresh_stale_kit_scripts(
    root: &Path,
    assets_root: Option<&Path>,
    kit_dir: &str,
) -> Vec<String> {
    let mut write_errors = Vec::new();
    let Some(assets) = assets_root else {
        return write_errors;
    };
    let checks: &[(&str, &str)] = &[
        ("setup.ps1", "Any other build"),
        ("run_bench.ps1", "BENCH_RESULTS_DIR"),
    ];
    for (name, marker) in checks {
        let installed = root.join("scripts").join(name);
        let bundled = assets.join(kit_dir).join("scripts").join(name);
        if !bundled.is_file() {
            continue;
        }
        if !installed.exists() {
            if !root.is_dir() {
                continue;
            }
            let written = fs::create_dir_all(root.join("scripts"))
                .and_then(|_| fs::copy(&bundled, &installed));
            match written {
                Ok(_) => eprintln!(
                    "[kit-refresh] Wrote missing scripts\\{} in {} from the bundled kit scripts",
                    name,
                    root.display()
                ),
                Err(err) => {
                    let message = format!(
                        "Could not write missing scripts\\{} in {}: {}",
                        name,
                        root.display(),
                        err
                    );
                    eprintln!("[kit-refresh] {}", message);
                    write_errors.push(message);
                }
            }
            continue;
        }
        if !installed.is_file() {
            continue;
        }
        let (Ok(installed_text), Ok(bundled_text)) =
            (fs::read_to_string(&installed), fs::read_to_string(&bundled))
        else {
            continue;
        };
        if installed_text.is_empty() || bundled_text.is_empty() || installed_text.contains(marker) {
            continue;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup = installed.with_file_name(format!("{}.bak-{}", name, stamp));
        let has_backup = backup
            .parent()
            .and_then(|parent| fs::read_dir(parent).ok())
            .map(|entries| {
                entries.flatten().any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(&format!("{}.bak-", name))
                })
            })
            .unwrap_or(false);
        if !has_backup {
            if let Err(err) = fs::copy(&installed, &backup) {
                eprintln!(
                    "[kit-refresh] Could not back up scripts\\{} before the refresh: {}",
                    name, err
                );
                continue;
            }
        }
        match fs::copy(&bundled, &installed) {
            Ok(_) => eprintln!(
                "[kit-refresh] Refreshed scripts\\{} in {} from the bundled kit scripts; the older copy is backed up at {}",
                name, root.display(), backup.display()),
            Err(err) => eprintln!("[kit-refresh] Could not refresh scripts\\{} in {}: {}", name, root.display(), err),
        }
    }
    write_errors
}

fn standard_setup_missing_message(
    root: &Path,
    assets_root: Option<&Path>,
    write_errors: &[String],
) -> String {
    if root.as_os_str().is_empty() {
        return "Standard Kit folder not found. Unzip the whole Dora Bench release and keep the kit4 folder next to the Dora Bench exe".to_string();
    }
    let mut message = format!("Standard kit setup.ps1 was not found in {}", root.display());
    if !write_errors.is_empty() {
        message.push_str(&format!(". {}", write_errors.join(". ")));
    } else if assets_root.is_none() {
        message.push_str(". The bundled kit assets were not found, so the kit could not be restored. Check the [assets] lines in the Dora log");
    } else if !root.is_dir() {
        message.push_str(". The folder does not exist and is not under the Dora kits folder, so it was not recreated");
    } else if !assets_root
        .map(|a| {
            a.join(STANDARD_KIT_DIR)
                .join("scripts")
                .join("setup.ps1")
                .is_file()
        })
        .unwrap_or(false)
    {
        message.push_str(". The bundled kit 4 has no scripts\\setup.ps1 to restore it from");
    }
    message
}

fn repair_activity_kit_scripts(root: &Path) {
    fn patch(path: &Path, replacements: &[(&str, &str)]) {
        if !path.is_file() {
            return;
        }
        let original = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                log_permission_reset_warning(format!("Could not read {}: {}", path.display(), err));
                return;
            }
        };
        let mut updated = original.clone();
        for (old, new) in replacements {
            if updated.contains(old) {
                updated = updated.replace(old, new);
            }
        }
        if updated != original {
            if let Err(err) = fs::write(path, updated) {
                log_permission_reset_warning(format!(
                    "Could not update {}: {}",
                    path.display(),
                    err
                ));
            }
        }
    }
    patch(
        &root.join("scripts").join("pc_info.ps1"),
        &[(
            "$nv = & nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader 2>$null",
            "$nv = if (Get-Command nvidia-smi -ErrorAction SilentlyContinue) { & nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader 2>$null }",
        )],
    );
    patch(
        &root.join("scripts").join("bench.ps1"),
        &[(
            "$q = & nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits 2>$null",
            "$q = if (Get-Command nvidia-smi -ErrorAction SilentlyContinue) { & nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits 2>$null }",
        )],
    );
    // The results-folder fallback: point run_bench.ps1 and pack_run.ps1 at
    // BENCH_RESULTS_DIR so an os error 5 results folder does not stop the run.
    for (name, patch_fn) in [
        (
            "run_bench.ps1",
            patch_run_bench_results_dir_text as fn(&str) -> String,
        ),
        (
            "pack_run.ps1",
            patch_pack_run_results_dir_text as fn(&str) -> String,
        ),
    ] {
        let path = root.join("scripts").join(name);
        if !path.is_file() {
            continue;
        }
        match fs::read_to_string(&path) {
            Ok(original) => {
                let updated = patch_fn(&original);
                if updated != original {
                    if let Err(err) = fs::write(&path, updated) {
                        log_permission_reset_warning(format!(
                            "Could not update {}: {}",
                            path.display(),
                            err
                        ));
                    }
                }
            }
            Err(err) => {
                log_permission_reset_warning(format!("Could not read {}: {}", path.display(), err))
            }
        }
    }
    let uint_fix = [(
        "SetConsoleMode(h, m & ~0x0040)",
        "SetConsoleMode(h, m & ~0x40u)",
    )];
    patch(&root.join("scripts").join(".dora-run.ps1"), &uint_fix);
    let start_bench = root.join("Start-Bench.ps1");
    if start_bench.is_file() {
        let original = match fs::read_to_string(&start_bench) {
            Ok(text) => text,
            Err(err) => {
                log_permission_reset_warning(format!(
                    "Could not read {}: {}",
                    start_bench.display(),
                    err
                ));
                return;
            }
        };
        let mut text = original.replace(
            "SetConsoleMode(h, m & ~0x0040)",
            "SetConsoleMode(h, m & ~0x40u)",
        );
        match patch_start_bench_text(&text) {
            Ok(updated) => {
                text = patch_start_bench_nvidia_heap_text(&updated);
                text = patch_start_bench_results_dir_text(&text);
                if script_has_permission_reset(&start_bench) || text_has_permission_reset(&text) {
                    eprintln!(
                        "[permission-reset] Start-Bench.ps1: script patch active ({})",
                        start_bench.display()
                    );
                } else {
                    eprintln!(
                        "[permission-reset] Start-Bench.ps1: using Rust fallback ({})",
                        start_bench.display()
                    );
                }
            }
            Err(err) => {
                log_permission_reset_warning(format!(
                    "Start-Bench.ps1 patch skipped ({}): {}",
                    start_bench.display(),
                    err
                ));
                eprintln!(
                    "[permission-reset] Start-Bench.ps1: using Rust fallback ({})",
                    start_bench.display()
                );
            }
        }
        if text != original {
            if let Err(err) = fs::write(&start_bench, text) {
                log_permission_reset_warning(format!(
                    "Could not update {}: {}",
                    start_bench.display(),
                    err
                ));
            }
        }
    }
}

fn resolve_bench_profile(project: &Value, item: &Value, slug: &str) -> Option<Value> {
    fn pick(container: &Value) -> Option<Value> {
        container
            .get("bench_profile")
            .or_else(|| container.get("benchProfile"))
            .filter(|v| v.is_object())
            .cloned()
    }
    if let Some(profile) = pick(item) {
        return Some(profile);
    }
    if let Some(record) = project.get("build_registry").and_then(|v| v.get(slug)) {
        if let Some(profile) = pick(record) {
            return Some(profile);
        }
    }
    pick(project)
}

#[allow(dead_code)]
fn bench_profile_string_list(profile: &Value, keys: &[&str]) -> Vec<String> {
    for key in keys {
        if let Some(value) = profile.get(*key) {
            match value {
                Value::Array(items) => {
                    return items
                        .iter()
                        .filter_map(|item| item.as_str())
                        .map(|text| text.to_string())
                        .filter(|text| !text.trim().is_empty())
                        .collect();
                }
                Value::String(text) if !text.trim().is_empty() => return vec![text.clone()],
                _ => {}
            }
        }
    }
    Vec::new()
}

#[allow(dead_code)]
fn push_bench_profile_list_arg(cmd: &mut tokio::process::Command, flag: &str, values: &[String]) {
    if values.is_empty() {
        return;
    }
    if values.len() == 1 {
        cmd.arg(flag).arg(&values[0]);
    } else if let Ok(encoded) = serde_json::to_string(values) {
        cmd.arg(flag).arg(encoded);
    }
}

fn kit_permission_reset_paths(_use_kit3: bool, root: &Path) -> Vec<PathBuf> {
    let dirs: &[&str] = &["results", "zips", "gamelogs", "studio-logs"];
    dirs.iter().map(|dir| root.join(dir)).collect()
}

/// Deepest existing container on `path`, or an error naming what blocks it: a leaf that
/// does not exist yet (results\<name>, builds\<build>) is created inside the deepest
/// folder that does, so that is the one probed. An existing file in the middle of the
/// path (a leftover artifact) would stop the leaf from ever being created.
fn deepest_existing_dir(path: &Path) -> Result<PathBuf, String> {
    let mut dir = path.to_path_buf();
    loop {
        if dir.is_dir() {
            return Ok(dir);
        }
        if dir.exists() {
            return Err(format!("{} is a file, not a folder", display_path(&dir)));
        }
        let Some(parent) = dir.parent().map(|p| p.to_path_buf()) else {
            return Err(format!(
                "{} has no existing folder above it",
                display_path(path)
            ));
        };
        if parent == dir {
            return Err(format!(
                "{} has no existing folder above it",
                display_path(path)
            ));
        }
        dir = parent;
    }
}

/// A drive root such as C:\ lets a normal account create folders but not files, so probing
/// the root says nothing about a folder that does not exist yet (the default work folder is
/// C:\activity-bench-work). Creates that first folder so it is the one probed.
fn create_below_root(dir: PathBuf, path: &Path) -> PathBuf {
    if dir.parent().is_none() {
        if let Some(first) = path.strip_prefix(&dir).ok().and_then(|rest| rest.components().next()) {
            let folder = dir.join(first);
            if fs::create_dir(&folder).is_ok() {
                return folder;
            }
        }
    }
    dir
}

/// One folder a pre-flight write probe could not write to. `permission_denied` is true
/// when Windows answered Access is denied (os error 5), which an elevated permission
/// reset (takeown plus icacls) can repair: a folder left behind by an earlier run of an
/// elevated (Admin) account denies the non-elevated app, and the app cannot take
/// ownership of it silently. Other failures, such as a read-only attribute or a file in
/// the middle of the path, cannot be fixed that way.
struct BlockedFolder {
    /// The folder that was probed, for the repair action.
    path: PathBuf,
    /// The human message naming the folder, what it is needed for and the OS error.
    message: String,
    permission_denied: bool,
}

/// Probe-writes a small temp file in `path` (or its deepest existing parent) and removes
/// it again, mirroring the Alternate Kit's Test-KitFolderWritable preflight. Returns the
/// folder that was probed, or a structured `BlockedFolder` naming the blocked folder.
/// `what` says what the folder is needed for, for the error message.
fn probe_folder_writable_detailed(path: &Path, what: &str) -> Result<PathBuf, BlockedFolder> {
    let dir = match deepest_existing_dir(path).map(|dir| create_below_root(dir, path)) {
        Ok(dir) => dir,
        Err(reason) => {
            return Err(BlockedFolder {
                path: path.to_path_buf(),
                message: format!("{} (needed for {})", reason, what),
                permission_denied: false,
            });
        }
    };
    let probe = dir.join(format!("dora_write_probe_{}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = fs::File::create(&probe)?;
        file.write_all(b"probe")?;
        file.sync_all().ok();
        Ok(())
    })();
    let _ = fs::remove_file(&probe);
    result.map(|_| dir.clone()).map_err(|err| BlockedFolder {
        path: dir.clone(),
        message: format!(
            "{} (needed for {}, probe {}): {}",
            display_path(&dir),
            what,
            display_path(&probe),
            err
        ),
        permission_denied: err.kind() == std::io::ErrorKind::PermissionDenied,
    })
}

/// String-returning wrapper for callers that only need the message.
fn probe_folder_writable(path: &Path, what: &str) -> Result<PathBuf, String> {
    probe_folder_writable_detailed(path, what).map_err(|blocked| blocked.message)
}

/// Pre-flight write-permission checks before the first write of a Standard Kit run or
/// before runner.json writes. The Alternate Kit checks these folders inside its
/// run_bench.ps1; the Standard Kit's runner is user-supplied, so Dora checks them here.
/// `wants` pairs each probed path with what it is needed for, for the error message.
fn check_folders_writable(wants: &[(&'static str, PathBuf)]) -> Result<(), String> {
    check_folders_writable_detailed(wants).map_err(|blocked| blocked_stop_message(&blocked))
}

/// Structured variant of `check_folders_writable`: returns every blocked folder with
/// whether its failure is a permission denial a repair action can fix.
fn check_folders_writable_detailed(
    wants: &[(&'static str, PathBuf)],
) -> Result<(), Vec<BlockedFolder>> {
    let mut blocked: Vec<BlockedFolder> = Vec::new();
    for (what, path) in wants {
        if let Err(failure) = probe_folder_writable_detailed(path, what) {
            blocked.push(failure);
        }
    }
    if blocked.is_empty() {
        return Ok(());
    }
    Err(blocked)
}

/// The STOP message for blocked pre-flight folders. When any block is a permission
/// denial, the message also points at the Fix Permissions (Admin) repair action.
fn blocked_stop_message(blocked: &[BlockedFolder]) -> String {
    let listed: Vec<String> = blocked
        .iter()
        .map(|blocked| format!("cannot write to {}", blocked.message))
        .collect();
    let mut text = format!(
        "STOP: {}. Every pass writes screenshots, frame times and metadata there, so a blocked folder means the run fails halfway and the results are lost. The folder may be marked read-only or owned by another account (for example Administrators). Either move the kit to a folder your Windows account owns, or run the bench with an account that has write permission there, then start it again.",
        listed.join("; ")
    );
    if blocked.iter().any(|blocked| blocked.permission_denied) {
        text.push_str(" For the Access is denied folders, you can click Fix Permissions (Admin) in the yellow banner or on the failed run row: Dora runs an elevated permission reset (takeown and icacls) and Windows shows the UAC prompt for it.");
    }
    text
}

/// The paths the Standard Kit setup pre-flight must be able to write to: the kit's
/// builds folder (runner.json, catalog, queue.txt), the kit folder itself (queue.txt
/// is written directly there, so the folder is probed, never the file), and the work
/// folder the build's <slug>-src clone is created in.
fn setup_write_targets(root: &Path, work_dir: &Path, slug: &str) -> Vec<(&'static str, PathBuf)> {
    vec![
        ("the kit's builds folder", root.join("builds")),
        ("the kit folder (queue.txt)", root.to_path_buf()),
        ("the build work folder", work_dir.join(slug)),
    ]
}

/// True when a failed Standard Kit run may be re-run once with a forced 2048 MB NVIDIA
/// shader heap. The Alternate Kit retries inside its run_bench.ps1, so its runs are
/// never retried here. A run that was aborted, cancelled, disk-guard stopped or handed
/// off to an elevated window is not retried, nor is a run whose build already offered
/// or defaulted to a 2048 MB heap profile, and only one retry happens per run.
fn standard_heap_retry_eligible(
    use_kit3: bool,
    exit_code: i32,
    configured_heap_mb: Option<u32>,
    aborted: bool,
    cancelled: bool,
    guard_reason: Option<&str>,
    elevated_handoff: Option<&str>,
    already_retried: bool,
) -> bool {
    if use_kit3 || already_retried || aborted || cancelled || exit_code == 0 {
        return false;
    }
    if guard_reason.is_some() || elevated_handoff.is_some() {
        return false;
    }
    configured_heap_mb.unwrap_or(0) < 2048
}

/// Persists one Standard Kit heap retry in the project state so the Results screen can
/// badge it: the Standard Kit's own result files carry no heap retry fields. The record
/// is keyed by the results ZIP path the retry produced, when it produced one.
fn record_heap_retry_metadata(zip_path: Option<&Path>, initial_exit_code: i32) {
    let entry = json!({
        "zip_path": zip_path.map(display_path).unwrap_or_default(),
        "heap_retry_used": true,
        "applied_nvidia_heap_mb": 2048,
        "initial_exit_code": initial_exit_code,
    });
    let mut st = read_state();
    let idx = active_index(&st);
    let project = &mut st["projects"][idx];
    if !project
        .get("heap_retries")
        .map(|v| v.is_array())
        .unwrap_or(false)
    {
        project["heap_retries"] = json!([]);
    }
    if let Some(list) = project["heap_retries"].as_array_mut() {
        let key = entry["zip_path"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase();
        list.retain(|item| {
            item.get("zip_path")
                .and_then(|v| v.as_str())
                .map(|s| s.to_ascii_lowercase())
                != Some(key.clone())
        });
        list.push(entry);
        let len = list.len();
        if len > 20 {
            list.drain(0..len - 20);
        }
    }
    let _ = write_state(&st);
}

/// Retry metadata Dora recorded for this import path in the project state, for results
/// whose own files do not carry heap retry fields. Empty when no retry was recorded.
fn stored_heap_retry(project: &Value, path: &Path) -> RunRetryMetadata {
    let key = display_path(path).to_ascii_lowercase();
    for record in project
        .get("heap_retries")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let stored = record
            .get("zip_path")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !stored.is_empty() && stored.to_ascii_lowercase() == key {
            return retry_metadata_from_container(record);
        }
    }
    RunRetryMetadata::default()
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[cfg(windows)]
fn hide_powershell_console(cmd: &mut tokio::process::Command) {
    // Tokio's Windows-only creation_flags maps to the same CREATE_NO_WINDOW flag as
    // std::os::windows::process::CommandExt::creation_flags, without suppressing UAC.
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_powershell_console(_cmd: &mut tokio::process::Command) {}

// Dora is a windowed program, so every console program it starts (tasklist, taskkill, powershell, cmd, curl,
// nvidia-smi) opens a console window of its own unless it is started with CREATE_NO_WINDOW. The UI polls
// get_live_status once a second during a run, and its tasklist check flashed a window each time.
#[cfg(windows)]
fn no_window(cmd: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
fn no_window(cmd: &mut Command) -> &mut Command {
    cmd
}

#[cfg(windows)]
fn no_window_async(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    cmd.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
fn no_window_async(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    cmd
}

// Both rc8 launchers treat a STOP left by a previous session as a new cancellation.
// Archive only that regular file, never the kit's results or resume history.
fn archive_previous_stop(root: &Path) -> Result<Option<PathBuf>, String> {
    let stop = root.join("STOP");
    match fs::symlink_metadata(&stop) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Cannot inspect {}: {e}", stop.display())),
        Ok(meta) if !meta.is_file() => {
            return Err(format!(
                "Expected a regular STOP file at {}",
                stop.display()
            ))
        }
        Ok(_) => {}
    }
    let backup = root.join(format!("STOP.previous-{}", next_id()));
    if backup.try_exists().map_err(|e| e.to_string())? {
        return Err("STOP backup already exists".into());
    }
    fs::rename(&stop, &backup).map_err(|e| format!("Cannot archive {}: {e}", stop.display()))?;
    Ok(Some(backup))
}

/// The queue row (or bare build) that a run request refers to.
fn select_run_item(
    project: &Value,
    queue: &[Value],
    slug: Option<String>,
    queue_mode: bool,
    selected: Option<&[String]>,
) -> Result<Value, String> {
    let requested = normalize_run_slug(slug);
    let item: Value;
    if let Some(requested) = &requested {
        item = queue.iter().find(|q|q["id"]==*requested).or_else(||queue.iter().find(|q|q["slug"]==*requested)).cloned().unwrap_or_else(|| json!({
            "slug": requested,
            "name": requested,
            "revision": "latest",
            "test_kit": project.get("test_kit").and_then(|v| v.as_str()).unwrap_or("standard"),
            "exe_path": ""
        }));
    } else if queue_mode {
        let Some(found) = queue
            .iter()
            .find(|q| {
                let paused = q.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
                let status = q.get("status").and_then(|v| v.as_str()).unwrap_or("queued");
                selected.map_or(true, |ids| ids.iter().any(|id| q["id"] == *id))
                    && !paused
                    && (status == "queued" || status.is_empty())
            })
            .cloned()
        else {
            return Err("__QUEUE_EMPTY__".to_string());
        };
        item = found;
    } else {
        let Some(found) = queue
            .iter()
            .find(|q| !q.get("paused").and_then(|v| v.as_bool()).unwrap_or(false))
            .or_else(|| queue.first())
            .cloned()
        else {
            return Err("No queued build selected.".to_string());
        };
        item = found;
    }
    Ok(item)
}

/// A row's queue id, if it has one, and the slug of the build it runs.
fn run_item_ids(item: &Value) -> (Option<String>, String) {
    let item_id = item
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let target_slug = item
        .get("slug")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| item_id.clone())
        .unwrap_or_default();
    (item_id, target_slug)
}

fn prepare_run_for(
    slug: Option<String>,
    queue_mode: bool,
    selected: Option<&[String]>,
) -> Result<PreparedRun, String> {
    prepare_run_for_opts(slug, queue_mode, None, selected)
}

/// `heap_override` replaces the build's own NVIDIA heap profile for this run: the
/// Standard Kit heap retry re-runs a failed build once with a forced 2048 MB profile.
fn prepare_run_for_opts(
    slug: Option<String>,
    queue_mode: bool,
    heap_override: Option<u32>,
    selected: Option<&[String]>,
) -> Result<PreparedRun, String> {
    let st = read_state();
    let idx = active_index(&st);
    let project = st["projects"][idx].clone();
    let queue = project
        .get("run_queue")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let item = select_run_item(&project, &queue, slug, queue_mode, selected)?;
    let (item_id, target_slug) = run_item_ids(&item);
    if target_slug.is_empty() {
        return prepare_fail(item_id.as_deref(), "No queued build selected.".to_string());
    }
    let exe_path = resolve_executable_path(&project, &item, &target_slug);
    let kit_raw = item
        .get("test_kit")
        .and_then(|v| v.as_str())
        .or_else(|| project.get("test_kit").and_then(|v| v.as_str()))
        .unwrap_or("standard");
    let use_kit3 = normalize_kit(kit_raw) == "kit3";
    let run_root = if use_kit3 {
        app_data_dir().join("kits").join(ALTERNATE_KIT_DIR)
    } else {
        project_root(&project)
    };
    let project = paths::for_job(&st, &project, &run_root);
    if let Err(e) = paths::check_space(&[
        &run_root,
        &paths::builds(&project),
        &paths::output(&project),
    ]) {
        return prepare_fail(item_id.as_deref(), e);
    }
    let game_exe = project
        .get("game")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let pins = &project["expected_sha256"];
    let build_pin = format!("build:{target_slug}");
    if let Err(e) = verify_pinned_executable(&pins[build_pin.as_str()], Path::new(&exe_path))
        .and_then(|_| verify_pinned_executable(&pins["game"], Path::new(&game_exe)))
    {
        return prepare_fail(item_id.as_deref(), e);
    }
    let bench_profile = resolve_bench_profile(&project, &item, &target_slug);
    let build_config = resolve_build_config(&project, &item, &target_slug);
    // An unset heap profile runs at the 2048 MB default on NVIDIA GPUs so the default
    // shader heap cannot crash the driver about 90 seconds into a run. The effective
    // value also feeds the heap retry decision: a run that already used 2048 MB,
    // whether chosen or defaulted, has no reason to retry at the same size.
    let requested_heap_mb = heap_override.or(build_config.nvidia_heap_mb);
    let configured_heap_mb = effective_nvidia_heap_mb(requested_heap_mb, nvidia_gpu_detected());
    let build_config = BuildConfig {
        nvidia_heap_mb: configured_heap_mb,
    };
    let profile = effective_profile(&project, &item, bench_profile.as_ref());
    let custom = !use_kit3 && kit_options::enabled(&project["kit4_changes"]);
    let code = if custom {String::new()} else { match kit_run_code(&project["code"]) {
        Ok(code) => code,
        Err(message) => return prepare_fail(item_id.as_deref(), message),
    }};
    let name = item
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(&target_slug)
        .to_string();
    let revision = item
        .get("revision")
        .and_then(|v| v.as_str())
        .unwrap_or("latest")
        .to_string();
    let build_source = build_source_for(&project, &item, &target_slug);
    if let Some(reason) = unsafe_build_reason(&target_slug, &name, &build_source) {
        return prepare_fail(item_id.as_deref(), reason);
    }
    if exe_path.is_empty() || !Path::new(&exe_path).is_file() {
        return prepare_fail(
            item_id.as_deref(),
            format!(
                "Build '{}' is not built yet. Click Build first before running it.",
                name
            ),
        );
    }
    if let Err(message) = refuse_gui_launcher(&exe_path) {
        return prepare_fail(item_id.as_deref(), message);
    }
    // Unknown families still run; they only get no family variable prefix.
    let family = family::resolve_family(&[
        &family::exe_stem(&exe_path),
        &family::exe_stem(&game_exe),
        &target_slug,
        &name,
        &build_source,
    ]);
    let game_names = bench_game_names(&exe_path, &game_exe);
    if let Some(id) = item_id.as_deref() {
        set_queue_status(Some(id), "running", "");
    }
    let standard_root = project_root(&project);
    let assets_root = find_bundled_assets_root(&project);
    if !use_kit3 {
        if let Some(assets) = &assets_root {
            if let Err(err) = ensure_standard_kit_root(&standard_root, assets) {
                return prepare_fail(
                    item_id.as_deref(),
                    format!("Could not recreate the Standard Kit folder: {}", err),
                );
            }
        }
    }
    if !use_kit3 && !standard_root.join("Start-Bench.ps1").is_file() {
        return prepare_fail(
            item_id.as_deref(),
            format!(
                "Kit4 launcher missing from {}. Select a Standard Kit folder.",
                standard_root.display()
            ),
        );
    }
    let guard_stop_root;
    let mut pre_run_notes: Vec<String>;
    let mut command = if use_kit3 {
        let Some(source_root) = assets_root
            .as_ref()
            .map(|assets| assets.join("kit3"))
            .filter(|p| p.is_dir())
            .or_else(|| find_kit3_root(&project))
        else {
            return prepare_fail(
                item_id.as_deref(),
                "Alternate Kit folder not found.".to_string(),
            );
        };
        let root = app_data_dir().join("kits").join("kit3");
        if let Err(err) = sync_kit3_tree(&source_root, &root) {
            return prepare_fail(
                item_id.as_deref(),
                format!("Could not sync Alternate Kit from bundled assets: {}", err),
            );
        }
        reset_kit_permissions(&kit_permission_reset_paths(true, &root));
        refresh_stale_kit_scripts(&root, assets_root.as_deref(), ALTERNATE_KIT_DIR);
        repair_activity_kit_scripts(&root);
        refresh_kit_universal_files(&root, assets_root.as_deref());
        guard_stop_root = root.clone();
        let runner = root.join("Start-Bench.ps1");
        if !runner.is_file() {
            return prepare_fail(
                item_id.as_deref(),
                "Alternate Kit Start-Bench.ps1 not found.".to_string(),
            );
        }
        eprintln!(
            "[permission-reset] Alternate Kit Start-Bench.ps1: script reset {}; wrapper/Rust reset always runs ({})",
            if script_has_permission_reset(&runner) { "active" } else { "unavailable" },
            runner.display()
        );
        let wrapper = prepare_kit3_wrapper();
        if wrapper.is_none() {
            eprintln!("[permission-reset] Alternate Kit: generated wrapper unavailable; using Rust fallback");
        }
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ]);
        hide_powershell_console(&mut cmd);
        apply_family_env(&mut cmd, family);
        if let Some(wrapper_path) = wrapper {
            cmd.arg(wrapper_path)
                .arg("-Runner")
                .arg(&runner)
                .arg("-KitRoot")
                .arg(&root);
        } else {
            cmd.arg(&runner);
        }
        if !target_slug.is_empty() {
            let mut runner_args = vec!["-Only".to_string(), target_slug.clone()];
            append_nvidia_heap_args(&mut runner_args, build_config.nvidia_heap_mb);
            cmd.args(&runner_args);
        }
        let extra_existing = std::env::var("BENCH_EXTRA_ENV").unwrap_or_default();
        cmd.env("BENCH_BUILD_EXE", &exe_path)
            .env("BENCH_BUILD_NAME", &name)
            .env("BENCH_BUILD_SLUG", &target_slug)
            .env("BENCH_COMMIT_ID", &revision)
            .env("BENCH_EXTRA_ENV", studio_extra_env(&extra_existing));
        if let Some(mb) = normalize_nvidia_heap_mb(build_config.nvidia_heap_mb) {
            cmd.env("BENCH_NVIDIA_HEAP_MB", mb.to_string());
        }
        // The kit's own pre-flight runs inside run_bench.ps1, so give it a writable results
        // root here when the kit's results folder is write-denied (os error 5).
        let (results_root, notes) = resolve_results_root(&root, &project);
        if let ResultsRoot::Blocked(message) = &results_root {
            return prepare_fail(item_id.as_deref(), message.clone());
        }
        if let ResultsRoot::Fallback(fallback) = &results_root {
            cmd.env("BENCH_RESULTS_DIR", fallback.to_string_lossy().to_string());
        }
        pre_run_notes = notes;
        cmd.current_dir(&root);
        cmd
    } else {
        let root = if custom {
            let local = app_data_dir().join("local-runs").join(format!("kit4-{}",active_index(&st)));
            let Some(source) = assets_root.as_ref().map(|dir|dir.join(STANDARD_KIT_DIR)).filter(|p|p.join("Start-Bench.ps1").is_file()) else {
                return prepare_fail(item_id.as_deref(),"Bundled Kit4 is required for local overrides.".into());
            };
            if let Err(e)=sync_standard_kit_tree(&source,&local) {return prepare_fail(item_id.as_deref(),e);}
            local
        } else {standard_root.clone()};
        reset_kit_permissions(&kit_permission_reset_paths(false, &root));
        // Pre-flight write checks, before the runner or Dora's runner.json update writes
        // anything: this build's folder in the kit (runner.json and the play scripts are
        // read and rewritten around the run). The results folder is handled below so an
        // Access is denied (os error 5) results folder falls back instead of blocking.
        if let Err(message) = check_folders_writable(&[(
            "the build's folder in the kit",
            root.join("builds").join(&target_slug),
        )]) {
            return prepare_fail(item_id.as_deref(), message);
        }
        if let Some(assets) = &assets_root {
            if let Err(err) = sync_standard_kit_from_assets(assets, &root) {
                return prepare_fail(
                    item_id.as_deref(),
                    format!(
                        "Could not sync the Standard Kit from bundled assets: {}",
                        err
                    ),
                );
            }
            let src_zip = assets.join("activity-bench-kit.zip");
            if src_zip.is_file() {
                let dst_zip = app_data_dir().join("kits").join("activity-bench-kit.zip");
                if let Err(err) = copy_if_changed(&src_zip, &dst_zip) {
                    return prepare_fail(
                        item_id.as_deref(),
                        format!(
                            "Could not sync Alternate Kit ZIP from bundled assets: {}",
                            err
                        ),
                    );
                }
            }
        }
        if let Err(err) = update_activity_catalog(&root) {
            return prepare_fail(
                item_id.as_deref(),
                format!("Could not update Alternate Kit catalog: {}", err),
            );
        }
        refresh_stale_kit_scripts(&root, assets_root.as_deref(), STANDARD_KIT_DIR);
        repair_activity_kit_scripts(&root);
        refresh_kit_universal_files(&root, assets_root.as_deref());
        if let Err(err) =
            safeguard::register_installed_activity_build(&root, &project, &target_slug)
        {
            return prepare_fail(item_id.as_deref(), err);
        }
        if custom {
            if let Err(e)=kit_options::install(&root,&project["kit4_changes"]) {return prepare_fail(item_id.as_deref(),e);}
        }
        guard_stop_root = root.clone();
        let runner = root.join("Start-Bench.ps1");
        eprintln!(
            "[permission-reset] Start-Bench.ps1: script reset {}; Rust fallback reset always runs ({})",
            if script_has_permission_reset(&runner) { "active" } else { "unavailable" },
            runner.display()
        );
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(runner);
        cmd.args(runner_args_for_build(
            &target_slug,
            build_config.nvidia_heap_mb,
        ));
        hide_powershell_console(&mut cmd);
        apply_family_env(&mut cmd, family);
        // Pass selected build paths through environment; Start-Bench.ps1 reads them.
        let extra_existing = std::env::var("BENCH_EXTRA_ENV").unwrap_or_default();
        cmd.env("BENCH_BUILD_EXE", &exe_path)
            .env("BENCH_BUILD_NAME", &name)
            .env("BENCH_BUILD_SLUG", &target_slug)
            .env("BENCH_COMMIT_ID", &revision)
            .env("BENCH_EXTRA_ENV", studio_extra_env(&extra_existing));
        if let Some(mb) = normalize_nvidia_heap_mb(build_config.nvidia_heap_mb) {
            cmd.env("BENCH_NVIDIA_HEAP_MB", mb.to_string());
        }
        let (results_root, notes) = resolve_results_root(&root, &project);
        if let ResultsRoot::Blocked(message) = &results_root {
            return prepare_fail(item_id.as_deref(), message.clone());
        }
        if let ResultsRoot::Fallback(fallback) = &results_root {
            cmd.env("BENCH_RESULTS_DIR", fallback.to_string_lossy().to_string());
        }
        pre_run_notes = notes;
        cmd.current_dir(&root);
        cmd
    };
    if let Err(message) = paths::check_launch(&guard_stop_root, &project) {
        return prepare_fail(item_id.as_deref(), message);
    }
    apply_kit_settings(&mut command, &project, &profile, &code);
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    match archive_previous_stop(&guard_stop_root) {
        Ok(Some(path)) => pre_run_notes.push(format!(
            "Archived previous STOP marker at {}",
            path.display()
        )),
        Ok(None) => {}
        Err(e) => return prepare_fail(item_id.as_deref(), e),
    }
    if custom {pre_run_notes.push(kit_options::WARNING.to_owned());}
    pre_run_notes.insert(0, format!("Build family: {}", family));
    pre_run_notes.extend(freecam_run::pre_run_findings(Path::new(&exe_path), Path::new(&game_exe), family)
        .into_iter().map(|finding| format!("Pre-check: {}",finding.message)));
    let mut guard_paths = vec![guard_stop_root.clone()];
    for key in ["build_dir", "cache_dir"] {
        if let Some(path) = project
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            guard_paths.push(PathBuf::from(path));
        }
    }
    let guard_roots = normalize_guard_roots(guard_paths);
    let reset_paths = kit_permission_reset_paths(use_kit3, &guard_stop_root);
    Ok(PreparedRun {
        result_paths: vec![],
        kit_outputs: kit_outputs(&guard_stop_root, &target_slug, &profile),
        command,
        item_id,
        name,
        kit_label: if custom {"Kit4 · Invalid for actiVIty".into()} else {kit_label(kit_raw)},
        pass_sequence: latest_run_summary_passes(&project),
        disk_guard_gb: project_disk_guard_gb(&project),
        guard_roots,
        guard_stop_root,
        reset_paths,
        use_kit3,
        configured_heap_mb,
        target_slug,
        pre_run_notes,
        game_names,
    })
}

/// Refuses a GUI launcher, installer or updater as the benched exe: the bench must start the
/// game engine itself. Names a non-launcher exe from the same folder when one exists.
fn refuse_gui_launcher(exe_path: &str) -> Result<(), String> {
    if !family::is_gui_launcher(exe_path) {
        return Ok(());
    }
    let path = Path::new(exe_path);
    let mut siblings: Vec<PathBuf> = path
        .parent()
        .and_then(|dir| fs::read_dir(dir).ok())
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.as_path() != path
                        && p.is_file()
                        && p.extension()
                            .map(|x| x.eq_ignore_ascii_case("exe"))
                            .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    siblings.sort();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| exe_path.to_string());
    let hint = match family::pick_engine_exe(&siblings) {
        Ok(candidate) => format!(
            " A possible engine exe in the same folder: {}.",
            candidate
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ),
        Err(_) => String::new(),
    };
    Err(format!("{} is a GUI launcher, not the game engine. Set the build's exe to the engine executable.{}", file_name, hint))
}

/// Drops family variables inherited from Dora's own environment, then tells the kit
/// which family the build belongs to.
fn apply_family_env(cmd: &mut tokio::process::Command, family: &str) {
    family::clear_family_env_tokio(cmd);
    cmd.env("BENCH_FAMILY", family);
    cmd.env(
        "BENCH_FAMILY_ENV_PREFIX",
        family::env_prefix_for(family).unwrap_or(""),
    );
}

/// Exe file names (with extension) the memory guard may stop: the build exe and the game exe.
fn bench_game_names(exe_path: &str, game_exe: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for raw in [exe_path, game_exe] {
        let name = Path::new(raw.trim())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    }
    names
}

fn parse_metric_after(line: &str, key: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let pos = lower.find(key)?;
    let after = line[pos + key.len()..].trim_start();
    let mut value = String::new();
    for ch in after.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            value.push(ch);
        } else if !value.is_empty() {
            break;
        }
    }
    if value.is_empty() {
        return None;
    }
    let tail = after[value.len()..].trim_start().to_ascii_lowercase();
    if tail.starts_with("mb") {
        Some(format!("{} MB", value))
    } else {
        Some(value)
    }
}

fn update_job_metric(status: &Arc<Mutex<Value>>, field: &str, value: &str) {
    if let Ok(mut status) = status.lock() {
        if let Some(obj) = status.as_object_mut() {
            obj.insert(field.to_string(), json!(value));
        }
    }
}

fn standard_bench_event(
    line: &str,
    status: &Arc<Mutex<Value>>,
    telemetry: &mut serde_json::Map<String, Value>,
) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let scene_tag = if let Some(pos) = trimmed.find(" : pid ") {
        Some(trimmed[..pos].trim())
    } else if let Some(pos) = trimmed.find(" : in the world after ") {
        Some(trimmed[..pos].trim())
    } else if let Some(pos) = trimmed.find(" crashed, never reached the world") {
        Some(trimmed[..pos].trim())
    } else if let Some(pos) = trimmed.find(" never reached the world while still compiling shaders")
    {
        Some(trimmed[..pos].trim())
    } else {
        None
    };
    if let Some(tag) = scene_tag {
        if !tag.is_empty() && !tag.contains(' ') {
            update_job_metric(status, "scene", tag);
            telemetry.insert("scene".to_string(), json!(tag));
            if let Some(probe_pos) = tag.rfind("-probe") {
                let num = &tag[probe_pos + 6..];
                if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                    let retry = format!("probe {}", num);
                    update_job_metric(status, "retry", &retry);
                    telemetry.insert("retry".to_string(), json!(retry));
                }
            }
        }
    }
    if let Some(pos) = trimmed.find("(retry ") {
        let after = &trimmed[pos + 7..];
        let num = after.split(" of ").next().unwrap_or(after).trim();
        if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
            let total = after
                .split(" of ")
                .nth(1)
                .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
                .unwrap_or("");
            let retry = if !total.is_empty() {
                format!("retry {}/{}", num, total)
            } else {
                format!("retry {}", num)
            };
            update_job_metric(status, "retry", &retry);
            telemetry.insert("retry".to_string(), json!(retry));
        }
    }
    if trimmed.starts_with('"') {
        if let Some(pos) = trimmed.find("\":") {
            let key = &trimmed[1..pos];
            let value = trimmed[pos + 2..]
                .trim()
                .trim_end_matches(',')
                .trim()
                .trim_matches('"');
            if value.is_empty() || value == "null" {
                return;
            }
            match key {
                "avg_fps" | "frametime_avg_fps" => {
                    update_job_metric(status, "fps", value);
                    telemetry.insert("fps".to_string(), json!(value));
                }
                "median_ms" => {
                    let formatted = format!("{} ms", value);
                    update_job_metric(status, "frametime", &formatted);
                    telemetry.insert("frametime".to_string(), json!(formatted));
                }
                "avg_draws" => {
                    update_job_metric(status, "draws", value);
                    telemetry.insert("draws".to_string(), json!(value));
                }
                "vram_peak_mb" => {
                    let formatted = format!("{} MB", value);
                    update_job_metric(status, "vram", &formatted);
                    telemetry.insert("vram".to_string(), json!(formatted));
                }
                _ => {}
            }
        }
    }
}

async fn monitor_child(
    ctx: &RunContext,
    child: &mut tokio::process::Child,
    prepared: &PreparedRun,
) -> FinishedRun {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let zip_marker = Arc::new(Mutex::new(Vec::<String>::new()));
    let cancel_marker = Arc::new(Mutex::new(None::<String>));
    let elevated_handoff = Arc::new(Mutex::new(None::<String>));
    let status_arc = ctx.job_status.clone();
    let app_handle = ctx.app.clone();
    let mut tasks = Vec::new();
    if let Some(stdout) = stdout {
        let app2 = app_handle.clone();
        let status2 = status_arc.clone();
        let zip2 = zip_marker.clone();
        let cancel2 = cancel_marker.clone();
        let handoff2 = elevated_handoff.clone();
        tasks.push(tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let _ = app2.emit("run:log", json!({"stream":"stdout","line":line}));
                let lower_line = line.to_ascii_lowercase();
                if lower_line.contains("elevated window opened")
                    && lower_line.contains("this one ends")
                {
                    if let Ok(mut g) = handoff2.lock() {
                        *g = Some(line.clone());
                    }
                }
                if let Some(value) = line.strip_prefix("FAIRBENCH_ZIP=") {
                    let path = value
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .to_string();
                    if !path.is_empty() {
                        if let Ok(mut g) = zip2.lock() {
                            if !g.contains(&path) {
                                g.push(path);
                            }
                        }
                    }
                    let _ = app2.emit("run:status", json!({"event": line}));
                } else if let Some(value) = line.strip_prefix("FAIRBENCH_CANCELLED=") {
                    let path = value
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .to_string();
                    if !path.is_empty() {
                        if let Ok(mut g) = cancel2.lock() {
                            *g = Some(path);
                        }
                    }
                    let _ = app2.emit("run:status", json!({"event": line}));
                }
                let mut telemetry = serde_json::Map::new();
                standard_bench_event(&line, &status2, &mut telemetry);
                if let Some(fps) = parse_metric_after(&line, "fps=") {
                    update_job_metric(&status2, "fps", &fps);
                    telemetry.insert("fps".to_string(), json!(fps));
                }
                if let Some(vram) = parse_metric_after(&line, "vram=") {
                    update_job_metric(&status2, "vram", &vram);
                    telemetry.insert("vram".to_string(), json!(vram));
                }
                if !telemetry.is_empty() {
                    let _ = app2.emit("run:telemetry", Value::Object(telemetry));
                }
            }
        }));
    }
    if let Some(stderr) = stderr {
        let app3 = app_handle.clone();
        tasks.push(tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let mut reader = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let _ = app3.emit("run:log", json!({"stream":"stderr","line":line}));
            }
        }));
    }
    let child_pid = child.id().map(|p| p.to_string()).unwrap_or_default();
    let memguard_reason = Arc::new(Mutex::new(None::<String>));
    // A kit with its own memory watchdog (scripts\memguard.ps1, limits in fair\memory.json) decides
    // alone: its stop marks the console "ran out of memory" in the results, so Dora's guard stays off.
    let kit_has_watchdog = kit_has_memory_watchdog(&prepared.guard_stop_root);
    let memguard = child
        .id()
        .filter(|_| !prepared.game_names.is_empty() && !kit_has_watchdog)
        .map(|root_pid| {
            let app_mg = app_handle.clone();
            let reason_mg = memguard_reason.clone();
            memguard::start(
                root_pid,
                prepared.game_names.clone(),
                prepared.guard_stop_root.join("logs"),
                memguard::MemGuardConfig::default(),
                move |report| {
                    let line = memguard_message(report);
                    if let Ok(mut g) = reason_mg.lock() {
                        *g = Some(line.clone());
                    }
                    let _ = app_mg.emit("run:log", json!({"stream":"stderr","line": line.clone()}));
                    let _ = app_mg.emit("run:status", json!({"event": "MEMGUARD", "line": line}));
                },
            )
        });
    let guard_enabled = prepared.disk_guard_gb > 0.0 && !prepared.guard_roots.is_empty();
    let guard_baseline: u64 = if guard_enabled {
        prepared
            .guard_roots
            .iter()
            .map(|root| tree_bytes(root))
            .sum()
    } else {
        0
    };
    let guard_started = Instant::now();
    let mut guard_tick = tokio::time::interval(RUN_GUARD_INTERVAL);
    guard_tick.tick().await;
    let mut guard_reason: Option<String> = None;
    let mut exit_code = -1;
    let mut wait_fut = Box::pin(child.wait());
    loop {
        tokio::select! {
            result = &mut wait_fut => {
                exit_code = result.ok().and_then(|status| status.code()).unwrap_or(-1);
                break;
            }
            _ = guard_tick.tick() => {
                if guard_enabled {
                    if let Some(reason) = check_disk_guard(&prepared.guard_roots, guard_baseline, prepared.disk_guard_gb, RUN_MIN_FREE_GB) {
                        guard_reason = Some(reason.clone());
                        let _ = app_handle.emit("run:log", json!({"stream":"stderr","line": format!("Disk guard: {}", reason)}));
                        let _ = app_handle.emit("run:status", json!({"event": "DISK_GUARD", "line": reason}));
                        let _ = no_window_async(&mut tokio::process::Command::new("taskkill"))
                            .args(["/PID", &child_pid, "/T", "/F"])
                            .output().await;
                        stop_guard_processes(&prepared.guard_stop_root, &prepared.guard_roots).await;
                        break;
                    }
                    if guard_started.elapsed() >= Duration::from_secs(RUN_GUARD_MAX_HOURS * 3600) {
                        let reason = format!("Run stopped: disk guard exceeded {} hours.", RUN_GUARD_MAX_HOURS);
                        guard_reason = Some(reason.clone());
                        let _ = app_handle.emit("run:log", json!({"stream":"stderr","line": format!("Disk guard: {}", reason)}));
                        let _ = no_window_async(&mut tokio::process::Command::new("taskkill"))
                            .args(["/PID", &child_pid, "/T", "/F"]).output().await;
                        stop_guard_processes(&prepared.guard_stop_root, &prepared.guard_roots).await;
                        break;
                    }
                }
            }
        }
    }
    drop(wait_fut);
    if let Some(handle) = memguard {
        let _ = tokio::task::spawn_blocking(move || handle.stop()).await;
    }
    if guard_reason.is_none() {
        guard_reason = memguard_reason.lock().ok().and_then(|g| g.clone());
    }
    reset_kit_permissions(&prepared.reset_paths);
    for task in tasks {
        let _ = task.await;
    }
    let zip = zip_marker
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    let cancel = cancel_marker.lock().ok().and_then(|g| g.clone());
    let handoff = elevated_handoff.lock().ok().and_then(|g| g.clone());
    let _ = prepared;
    FinishedRun {
        exit_code,
        zip_markers: zip,
        cancel_marker: cancel,
        guard_reason,
        elevated_handoff: handoff,
    }
}

/// True when the kit runs its own memory watchdog during a bench.
fn kit_has_memory_watchdog(kit_root: &Path) -> bool {
    kit_root.join("scripts").join("memguard.ps1").is_file()
        && kit_root.join("fair").join("memory.json").is_file()
}

fn memguard_message(report: &memguard::MemGuardReport) -> String {
    let why = match report.reason {
        memguard::TripReason::HardFloor => format!("under {} MB", report.hard_floor_mb),
        memguard::TripReason::SoftFloorHold => format!(
            "under {} MB for {:.1} s",
            report.soft_floor_mb,
            report.soft_hold_ms as f64 / 1000.0
        ),
    };
    let stopped = if report.killed.is_empty() {
        "nothing (the game had already exited)".to_string()
    } else {
        report
            .killed
            .iter()
            .map(|k| format!("{} ({})", k.name, k.pid))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "Run stopped: memory guard. Free RAM {} MB, {}. Stopped: {}.",
        report.free_mb, why, stopped
    )
}

/// True when the ZIP can be opened and holds at least one entry. A just-finished run's ZIP can be
/// briefly locked (antivirus scan, ACL reset still in flight), so callers retry over a window.
fn zip_archive_ready(path: &Path) -> bool {
    match fs::File::open(path).ok().map(zip::ZipArchive::new) {
        Some(Ok(archive)) => archive.len() > 0,
        _ => false,
    }
}

/// Adds hw-meta.json (GPU power limits, system maker and model) to a finished results ZIP.
/// Works on a copy that replaces the ZIP only once written, so a failure leaves it untouched.
/// Returns Ok(false) when the ZIP already has one.
fn append_hw_meta(zip_path: &Path) -> Result<bool, String> {
    {
        let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
        let archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
        let present = archive.file_names().any(|name| {
            Path::new(name)
                .file_name()
                .and_then(|s| s.to_str())
                .map(|base| base.eq_ignore_ascii_case("hw-meta.json"))
                .unwrap_or(false)
        });
        if present {
            return Ok(false);
        }
    }
    let json = serde_json::to_vec_pretty(&hw_meta::cached()).map_err(|e| e.to_string())?;
    let tmp = PathBuf::from(format!("{}.hwmeta.tmp", zip_path.to_string_lossy()));
    fs::copy(zip_path, &tmp).map_err(|e| e.to_string())?;
    let written = (|| -> Result<(), String> {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        let mut writer = zip::ZipWriter::new_append(file).map_err(|e| e.to_string())?;
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer
            .start_file("hw-meta.json", options)
            .map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut writer, &json).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(err) = written {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::rename(&tmp, zip_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(true)
}

/// Last step for a valid results ZIP: add hw-meta.json, then write `<stem>.ready` and
/// `<zip>.sha256` with the gate verdict. The hash is taken after the append so it covers
/// the final ZIP. Returns Live Console lines; nothing here fails the run.
fn finalize_result_zip(zip_path: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    match append_hw_meta(zip_path) {
        Ok(true) => {
            notes.push("Hardware metadata added to the results ZIP (hw-meta.json).".to_string())
        }
        Ok(false) => {}
        Err(err) => notes.push(format!(
            "Could not add hardware metadata to the results ZIP: {}",
            err
        )),
    }
    let stem = zip_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let data = read_result_zip(zip_path);
    let (build, commit) = match &data {
        Some(d) => {
            let (name, _version, commit) = result_run_build(d, &stem);
            (name, commit)
        }
        None => (stem.clone(), String::new()),
    };
    let status = data
        .as_ref()
        .map(result_run_status)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown".to_string());
    let gate = data
        .as_ref()
        .and_then(|d| receipt::parse_gate_receipt(&d.gate));
    let commit = Some(commit.as_str()).filter(|c| !c.is_empty());
    match receipt::write_ready_marker(
        zip_path,
        &build,
        commit,
        None,
        &status,
        data.is_some(),
        gate.as_ref(),
    ) {
        Ok(marker) => {
            let verdict = marker
                .verdict
                .map(|v| format!("{:?}", v).to_uppercase())
                .unwrap_or_else(|| "NO RECEIPT".to_string());
            notes.push(format!(
                "Ready marker written: gate {}, publishable {}, SHA-256 {}.",
                verdict,
                if marker.publishable { "yes" } else { "no" },
                marker.sha256
            ));
            if let Some(gate) = &gate {
                for reason in gate.reasons.iter().take(6) {
                    notes.push(format!("Gate: {}", reason));
                }
            }
        }
        Err(err) => notes.push(format!("Could not write the ready marker: {}", err)),
    }
    notes
}

// rc8 emits one marker per console and reuses filenames. A failed pack can
// still announce the previous archive, so snapshot the expected files first.
struct KitOutput {
    path: PathBuf,
    previous: Option<(SystemTime, u64)>,
}

fn zip_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn kit_outputs(root: &Path, slug: &str, profile: &str) -> Vec<KitOutput> {
    [("series-s", "ss"), ("series-x", "sx")]
        .into_iter()
        .filter(|(key, _)| profile == "both" || *key == profile)
        .map(|(_, suffix)| {
            let path = root.join("zips").join(format!("{slug}-{suffix}.zip"));
            KitOutput {
                previous: zip_stamp(&path),
                path,
            }
        })
        .collect()
}

impl KitOutput {
    fn fresh(&self, markers: &[String]) -> bool {
        let Some(stamp) = zip_stamp(&self.path) else {
            return false;
        };
        if Some(stamp) == self.previous {
            return false;
        }
        markers.iter().any(|marker| {
            let path = Path::new(marker);
            path == self.path
                || fs::canonicalize(path)
                    .is_ok_and(|p| fs::canonicalize(&self.path).is_ok_and(|expected| expected == p))
        })
    }
}

async fn process_kit_outputs(
    app: &Host,
    outputs: &[KitOutput],
    markers: &[String],
    retry: Option<i32>,
) -> bool {
    let mut ok = true;
    let mut recorded = false;
    for output in outputs {
        if !output.fresh(markers) {
            let _=app.emit("run:log",json!({"stream":"stderr","line":format!("No fresh result for {}",output.path.display())}));
            ok = false;
            continue;
        }
        let valid =
            process_zip_marker(app.clone(), output.path.to_string_lossy().into_owned()).await;
        ok &= valid;
        if let Some(code) = retry.filter(|_| valid) {
            record_heap_retry_metadata(Some(&output.path), code);
            recorded = true;
        }
    }
    if let Some(code) = retry.filter(|_| !recorded) {
        record_heap_retry_metadata(None, code);
    }
    ok
}

async fn process_zip_marker(app: Host, raw_path: String) -> bool {
    let mut final_path = PathBuf::from(raw_path.trim());
    if final_path.to_string_lossy().ends_with(".tmp") {
        let text = final_path.to_string_lossy().to_string();
        let trimmed = text.trim_end_matches(".tmp").to_string();
        final_path = PathBuf::from(trimmed);
    }
    let tmp_path = PathBuf::from(format!("{}.tmp", final_path.to_string_lossy()));
    let ready_path = final_path.with_extension("ready");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut valid = false;
    loop {
        let tmp_exists = tmp_path.exists();
        if final_path.is_file() && !tmp_exists && (!ready_path.exists() || ready_path.is_file()) {
            // Validate on every pass: a valid ZIP that is still locked or flushing must be
            // retried until the deadline instead of being dropped from the results screen.
            valid = zip_archive_ready(&final_path);
            if valid {
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if valid {
        let finalize_path = final_path.clone();
        let notes = tokio::task::spawn_blocking(move || finalize_result_zip(&finalize_path))
            .await
            .unwrap_or_default();
        for line in notes {
            let _ = app.emit("run:log", json!({"stream":"stdout","line": line}));
        }
        let path = match register_result_zip(&final_path, true) {
            Ok((path, warning)) => {
                if let Some(message) = warning {
                    let _ = app.emit("run:log", json!({"stream":"stderr","line":message}));
                }
                path
            }
            Err(message) => {
                let _ = app.emit("run:log", json!({"stream":"stderr","line":message}));
                let _ = app.emit(
                    "run:completed",
                    json!({"zip":final_path,"ok":false,"reason":message}),
                );
                return false;
            }
        };
        let _ = app.emit("run:completed", json!({"zip": path, "ok": true}));
        true
    } else {
        let reason = if final_path.is_file() {
            format!(
                "Results ZIP could not be read after the run: {}",
                display_path(&final_path)
            )
        } else {
            format!("No results ZIP appeared at {}", display_path(&final_path))
        };
        let _ = app.emit(
            "run:completed",
            json!({"zip": final_path.to_string_lossy(), "ok": false, "reason": reason}),
        );
        false
    }
}

async fn run_task_loop(
    ctx: RunContext,
    first_child: tokio::process::Child,
    first_prepared: PreparedRun,
    queue_mode: bool,
) {
    let mut child = first_child;
    let mut prepared = first_prepared;
    loop {
        let mut finished = monitor_child(&ctx, &mut child, &prepared).await;
        if let Ok(mut guard) = ctx.job_pid.lock() {
            *guard = None;
        }
        let aborted = ctx.abort_flag.lock().ok().map(|g| *g).unwrap_or(false);
        let mut guard_reason = finished.guard_reason.clone();
        let mut elevated_handoff = finished.elevated_handoff.clone();
        let mut zip_ok =
            process_kit_outputs(&ctx.app, &prepared.kit_outputs, &finished.zip_markers, None).await;
        if !aborted && finished.exit_code == 0 {
            for path in &prepared.result_paths {
                if !path.is_file() {
                    let _ = ctx.app.emit("run:log", json!({"stream":"stderr","line":format!("Missing custom kit result: {}", path.display())}));
                    zip_ok = false;
                } else {
                    zip_ok &=
                        process_zip_marker(ctx.app.clone(), path.to_string_lossy().into_owned())
                            .await;
                }
            }
        }
        let mut had_cancel = finished.cancel_marker.is_some();
        if let Some(marker) = finished.cancel_marker.take() {
            // Rescan failed_runs so quarantine data is ready for the UI refresh triggered by the event.
            let st = read_state();
            let _ = failed_runs(active_project(&st));
            let _ = ctx
                .app
                .emit("run:completed", json!({"cancelled": marker, "ok": false}));
        }
        // Standard Kit heap retry: when the first attempt failed without a heap profile
        // configured, re-run it once with a forced 2048 MB profile. The Alternate Kit's
        // runner owns its own retry inside run_bench.ps1, so its runs are left alone.
        let mut heap_retried = false;
        if prepared.result_paths.is_empty()
            && nvidia_gpu_detected()
            && standard_heap_retry_eligible(
                prepared.use_kit3,
                finished.exit_code,
                prepared.configured_heap_mb,
                aborted,
                had_cancel,
                guard_reason.as_deref(),
                elevated_handoff.as_deref(),
                false,
            )
        {
            heap_retried = true;
            let initial_exit_code = finished.exit_code;
            let slug = prepared
                .item_id
                .clone()
                .unwrap_or_else(|| prepared.target_slug.clone());
            let _ = ctx.app.emit("run:log", json!({"stream":"stderr","line": format!(
                "Build run failed (exit {}); retrying once with a 2048 MB NVIDIA shader heap (initial -NvidiaHeapMb 0).",
                initial_exit_code
            )}));
            let retry_prepared = prepare_run_for_opts(Some(slug), false, Some(2048), None);
            match retry_prepared {
                Ok(mut retry_prepared) => {
                    let mut status_value = json!({
                        "state": "RUNNING", "running": true, "elapsed": 0.0,
                        "scene": "-", "retry": "", "frametime": "-", "draws": "-",
                        "fps": "-", "vram": "-", "label": retry_prepared.kit_label
                    });
                    if let Some(sequence) = retry_prepared.pass_sequence.as_ref() {
                        status_value["pass"] = json!(sequence);
                    }
                    if let Ok(mut status) = ctx.job_status.lock() {
                        *status = status_value;
                    }
                    if let Ok(mut started) = ctx.started_at.lock() {
                        *started = Some(Instant::now());
                    }
                    for note in retry_prepared.pre_run_notes.iter() {
                        let _ = ctx
                            .app
                            .emit("run:log", json!({"stream":"stderr","line": note.clone()}));
                    }
                    match retry_prepared.command.spawn() {
                        Ok(mut retry_child) => {
                            if let Ok(mut guard) = ctx.job_pid.lock() {
                                *guard = retry_child.id();
                            }
                            let retry_finished =
                                monitor_child(&ctx, &mut retry_child, &retry_prepared).await;
                            if let Ok(mut guard) = ctx.job_pid.lock() {
                                *guard = None;
                            }
                            let retry_zip_ok = process_kit_outputs(
                                &ctx.app,
                                &retry_prepared.kit_outputs,
                                &retry_finished.zip_markers,
                                Some(initial_exit_code),
                            )
                            .await;
                            let _ = ctx.app.emit("run:log", json!({
                                "stream": if retry_finished.exit_code == 0 && retry_zip_ok { "stdout" } else { "stderr" },
                                "line": format!("2048 MB heap retry for {} finished with exit {}.",
                                    retry_prepared.name, retry_finished.exit_code)
                            }));
                            // The retried attempt's outcome replaces the failed attempt's
                            // for the finished event, the queue status and the badge.
                            finished.exit_code = retry_finished.exit_code;
                            finished.cancel_marker = retry_finished.cancel_marker;
                            finished.guard_reason = retry_finished.guard_reason;
                            finished.elevated_handoff = retry_finished.elevated_handoff;
                            guard_reason = finished.guard_reason.clone();
                            elevated_handoff = finished.elevated_handoff.clone();
                            had_cancel = had_cancel || finished.cancel_marker.is_some();
                            zip_ok = retry_zip_ok;
                        }
                        Err(err) => {
                            let line = format!("Could not start the 2048 MB heap retry: {}", err);
                            let _ = ctx
                                .app
                                .emit("run:log", json!({"stream":"stderr","line": line}));
                            record_heap_retry_metadata(None, initial_exit_code);
                        }
                    }
                }
                Err(err) => {
                    let line = format!("Could not prepare the 2048 MB heap retry: {}", err);
                    let _ = ctx
                        .app
                        .emit("run:log", json!({"stream":"stderr","line": line}));
                    record_heap_retry_metadata(None, initial_exit_code);
                }
            }
        }
        let handoff_waiting = elevated_handoff.is_some()
            && finished.exit_code == 0
            && !aborted
            && !had_cancel
            && guard_reason.is_none();
        let final_status = if guard_reason.is_some() {
            "error"
        } else if aborted {
            "cancelled"
        } else if had_cancel {
            "cancelled"
        } else if handoff_waiting {
            "waiting"
        } else if finished.exit_code == 0 && zip_ok {
            "completed"
        } else {
            "error"
        };
        if let Some(id) = prepared.item_id.as_deref() {
            let detail =
                if let Some(reason) = elevated_handoff.as_deref().filter(|_| handoff_waiting) {
                    format!(
                        "Elevated window opened; waiting for the elevated run. {}",
                        reason
                    )
                } else if let Some(reason) = guard_reason.as_deref() {
                    reason.to_string()
                } else if final_status == "error" && finished.exit_code == 0 && !zip_ok {
                    "Missing, stale or invalid results ZIP. See Live Console.".to_string()
                } else if final_status == "error" {
                    format!("Exit {}", finished.exit_code)
                } else {
                    String::new()
                };
            set_queue_status(Some(id), final_status, &detail);
        }
        if let Ok(mut status) = ctx.job_status.lock() {
            *status = json!({});
        }
        if let Ok(mut started) = ctx.started_at.lock() {
            *started = None;
        }
        let outgoing_state = if handoff_waiting {
            "ELEVATED_HANDOFF"
        } else {
            "FINISHED"
        };
        let mut finished_event = json!({
            "state": outgoing_state,
            "code": finished.exit_code,
            "label": prepared.kit_label,
            "status": final_status,
        });
        if heap_retried {
            finished_event["heapRetry"] = json!(true);
        }
        if let Some(reason) = guard_reason.as_deref() {
            finished_event["detail"] = json!(reason);
        }
        if handoff_waiting {
            if let Some(reason) = elevated_handoff.as_deref() {
                finished_event["detail"] = json!(reason);
                finished_event["message"] =
                    json!("Elevated window opened; waiting for the elevated run.");
            }
        }
        let _ = ctx.app.emit("run:status", finished_event);
        if !queue_mode || aborted || guard_reason.is_some() || handoff_waiting {
            break;
        }
        let still_queue = ctx.queue_running.lock().ok().map(|g| *g).unwrap_or(false);
        if !still_queue {
            break;
        }
        // Prepare and spawn next unpaused queued item; skip items whose preparation fails.
        let mut next: Option<(tokio::process::Child, PreparedRun)> = None;
        loop {
            if let Ok(mut active)=ctx.run_active.lock() {
                if build_missing(&ctx.app,&ctx.state,None,true,ctx.selected_ids.clone()).is_some(){
                    *active=false;
                    return;
                }
            }
            match prepare_run_for(None, true, ctx.selected_ids.as_deref()) {
                Ok(mut next_prepared) => {
                    if let Ok(mut active)=ctx.run_active.lock() {
                        if refresh_old_setup(&ctx.app,&ctx.state,&next_prepared,true,ctx.selected_ids.clone()).is_some(){
                            *active=false;
                            return;
                        }
                    }
                    for note in next_prepared.pre_run_notes.iter() {
                        let _ = ctx
                            .app
                            .emit("run:log", json!({"stream":"stderr","line": note.clone()}));
                    }
                    match next_prepared.command.spawn() {
                        Ok(next_child) => {
                            next = Some((next_child, next_prepared));
                            break;
                        }
                        Err(err) => {
                            let message = format!("Failed to start run: {}", err);
                            if let Some(id) = next_prepared.item_id.as_deref() {
                                set_queue_status(Some(id), "error", &message);
                            }
                            let _ = ctx
                                .app
                                .emit("run:log", json!({"stream":"stderr","line": message}));
                        }
                    }
                }
                Err(err) if err == "__QUEUE_EMPTY__" => break,
                Err(err) => {
                    let _ = ctx.app.emit(
                        "run:log",
                        json!({"stream":"stderr","line": format!("Skipping queued item: {}", err)}),
                    );
                }
            }
        }
        let Some((next_child, next_prepared)) = next else {
            break;
        };
        if let Ok(mut guard) = ctx.job_pid.lock() {
            *guard = next_child.id();
        }
        if let Ok(mut started) = ctx.started_at.lock() {
            *started = Some(Instant::now());
        }
        let mut status_value = json!({
            "state": "RUNNING", "running": true,
            "elapsed": 0.0,
            "scene": "-", "retry": "", "frametime": "-", "draws": "-",
            "fps": "-", "vram": "-", "label": next_prepared.kit_label
        });
        if let Some(sequence) = next_prepared.pass_sequence.as_ref() {
            status_value["pass"] = json!(sequence);
        }
        if let Ok(mut status) = ctx.job_status.lock() {
            *status = status_value;
        }
        child = next_child;
        prepared = next_prepared;
    }
    if let Ok(mut active) = ctx.run_active.lock() {
        *active = false;
    }
    if queue_mode {
        if let Ok(mut q) = ctx.queue_running.lock() {
            *q = false;
        }
    }
}

/// A run waiting for its build to finish.
struct PendingRun {
    slug: String,
    queue: bool,
    selection: Option<Vec<String>>,
    /// Set when an installed build's setup is being redone; unset for a first build.
    refresh: Option<SetupRefresh>,
}

struct SetupRefresh {
    version: String,
    info_path: PathBuf,
    previous: String,
}

fn refresh_old_setup(app:&Host, state:&AppState, prepared:&PreparedRun, queue:bool, selection:Option<Vec<String>>) -> Option<Value> {
    if prepared.use_kit3 || prepared.target_slug.is_empty() || !prepared.result_paths.is_empty() {return None;}
    let info_path=paths::builds(active_project(&read_state())).join("build-info").join(format!("{}.json",prepared.target_slug));
    let previous=fs::read_to_string(&info_path).ok()?;
    let version=stale_setup_version(&previous)?;
    if version.is_empty() {
        let _=app.emit("run:log",json!({"stream":"stderr","line":"Old setup has no pinned version. Keeping the installed build."}));
        return None;
    }
    let slug=prepared.item_id.clone().unwrap_or_else(||prepared.target_slug.clone());
    let pending=PendingRun{slug,queue,selection,refresh:Some(SetupRefresh{version,info_path,previous})};
    let result=start_build(app.clone(),state,prepared.target_slug.clone(),Some(pending)).unwrap_or_else(|e|json!({"message":e}));
    if result["ok"]==true {
        set_queue_status(prepared.item_id.as_deref(),"queued","");
        let _=app.emit("run:log",json!({"stream":"stdout","line":"Refreshing old setup at the installed version. The run will resume automatically."}));
        Some(result)
    } else {
        let _=app.emit("run:log",json!({"stream":"stderr","line":format!("Using existing setup. {}",result["message"])}));
        None
    }
}

/// Starts the build for the next run when it has no executable yet. The run, or the queue,
/// resumes when the build finishes. `None` means there is nothing to build. A queue skips
/// rows whose build cannot start.
fn build_missing(app:&Host, state:&AppState, slug:Option<String>, queue:bool, selection:Option<Vec<String>>) -> Option<Value> {
    let mut failed=None;
    loop {
        let st=read_state();
        let project=active_project(&st);
        let rows=project["run_queue"].as_array().cloned().unwrap_or_default();
        let Ok(item)=select_run_item(project,&rows,slug.clone(),queue,selection.as_deref()) else {break};
        let (item_id,target)=run_item_ids(&item);
        let job=paths::for_job(&st,project,&project_root(project));
        if target.is_empty() || Path::new(&resolve_executable_path(&job,&item,&target)).is_file() {return None;}
        let pending=PendingRun{slug:item_id.clone().unwrap_or_else(||target.clone()),queue,selection:selection.clone(),refresh:None};
        set_queue_status(item_id.as_deref(),"queued","");
        let _=app.emit("run:log",json!({"stream":"stdout","line":format!("{target} is not built yet. Building it first; the run starts when the build finishes.")}));
        let result=start_build(app.clone(),state,target,Some(pending)).unwrap_or_else(|e|json!({"ok":false,"message":e}));
        if result["ok"]==true {return Some(result);}
        let message=result["message"].as_str().unwrap_or("Could not start the build.");
        set_queue_status(item_id.as_deref(),"error",message);
        let _=app.emit("run:log",json!({"stream":"stderr","line":format!("Run blocked: {message}")}));
        failed=Some(result);
        // Only a queue row, now marked as an error, lets the queue move on to another.
        if !queue || item_id.is_none() {break;}
    }
    if failed.is_some() {
        if let Ok(mut running)=state.queue_running.lock(){*running=false;}
    }
    failed
}

fn spawn_run(app:Host,state:&AppState,slug:Option<String>,queue_mode:bool,selected_ids:Option<Vec<String>>)->Result<Value,String>{
    launch_run(app,state,slug,queue_mode,selected_ids,false)
}

fn launch_run(
    app: Host,
    state: &AppState,
    slug: Option<String>,
    queue_mode: bool,
    selected_ids: Option<Vec<String>>,
    resuming: bool,
) -> Result<Value, String> {
    let mut active = idle_project_guard(state)?;
    if queue_mode && !resuming {
        let mut saved = read_state();
        let index = active_index(&saved);
        if let Some(queue) = saved["projects"][index]["run_queue"].as_array_mut() {
            for row in queue {
                let selected = selected_ids.as_ref().map_or(true, |ids| {
                    row["id"]
                        .as_str()
                        .is_some_and(|id| ids.iter().any(|s| s == id))
                });
                if selected && row["paused"].as_bool() != Some(true) {
                    row["status"] = json!("queued");
                    row["last_result"] = json!("");
                }
            }
        }
        write_state(&saved)?;
    }
    if let Ok(mut q) = state.queue_running.lock() {
        *q = queue_mode;
    }
    if let Ok(mut ab) = state.abort_flag.lock() {
        *ab = false;
    }
    // A resume that names a row has just built it, so it must not build it again.
    if slug.as_deref() != Some("__custom_kit__") && (!resuming || slug.is_none()) {
        if let Some(result) = build_missing(&app, state, slug.clone(), queue_mode, selected_ids.clone()) {
            return Ok(result);
        }
    }
    let plan = if slug.as_deref() == Some("__custom_kit__") && !queue_mode {
        custom_kit::run(active_project(&read_state()))
    } else {
        prepare_run_for(slug, queue_mode, selected_ids.as_deref())
    };
    let mut prepared = match plan {
        Ok(prepared) => prepared,
        Err(message) => {
            if queue_mode {
                if let Ok(mut q) = state.queue_running.lock() {
                    *q = false;
                }
            }
            let text = if message == "__QUEUE_EMPTY__" {
                "No unpaused queued items.".to_string()
            } else {
                message
            };
            let _ = app.emit(
                "run:log",
                json!({"stream":"stderr","line": format!("Run blocked: {}", text)}),
            );
            return Ok(json!({"ok": false, "message": text}));
        }
    };
    if !resuming {
        if let Some(result)=refresh_old_setup(&app,state,&prepared,queue_mode,selected_ids.clone()) {return Ok(result);}
    }
    for note in prepared.pre_run_notes.iter() {
        let _ = app.emit("run:log", json!({"stream":"stderr","line": note.clone()}));
    }
    let child = match prepared.command.spawn() {
        Ok(child) => child,
        Err(err) => {
            let message = format!("Failed to start run: {}", err);
            if let Some(id) = prepared.item_id.as_deref() {
                set_queue_status(Some(id), "error", &message);
            }
            if queue_mode {
                if let Ok(mut q) = state.queue_running.lock() {
                    *q = false;
                }
            }
            let _ = app.emit("run:log", json!({"stream":"stderr","line": message}));
            return Ok(json!({"ok": false, "message": message}));
        }
    };
    let pid = child.id();
    if let Ok(mut guard) = state.job_pid.lock() {
        *guard = pid;
    }
    if let Ok(mut started) = state.started_at.lock() {
        *started = Some(Instant::now());
    }
    let mut status_value = json!({
        "state": "RUNNING", "running": true,
        "elapsed": 0.0,
        "scene": "-", "retry": "", "frametime": "-", "draws": "-",
        "fps": "-", "vram": "-", "label": prepared.kit_label
    });
    if let Some(sequence) = prepared.pass_sequence.as_ref() {
        status_value["pass"] = json!(sequence);
    }
    if let Ok(mut status) = state.job_status.lock() {
        *status = status_value.clone();
    }
    *active = true;
    let ctx = RunContext {
        state: state.clone(),
        run_active: state.run_active.clone(),
        selected_ids,
        app: app.clone(),
        job_pid: state.job_pid.clone(),
        job_status: state.job_status.clone(),
        queue_running: state.queue_running.clone(),
        abort_flag: state.abort_flag.clone(),
        started_at: state.started_at.clone(),
    };
    let name = prepared.name.clone();
    tokio::spawn(async move {
        run_task_loop(ctx, child, prepared, queue_mode).await;
    });
    let st = read_state();
    Ok(json!({
        "ok": true,
        "message": format!("Running {}", name),
        "state": full_state(active_project(&st), &st, status_value, "Running"),
    }))
}

async fn run_selected_build(
    app: Host,
    state: &AppState,
    slug: Option<String>,
) -> Result<Value, String> {
    spawn_run(app, &state, slug, false, None)
}

async fn run_queue(app: Host, state: &AppState, ids: Option<Vec<String>>) -> Result<Value, String> {
    spawn_run(app, &state, None, true, ids)
}

async fn abort_active_run(state: &AppState) -> Result<Value, String> {
    if let Ok(mut ab) = state.abort_flag.lock() {
        *ab = true;
    }
    if let Ok(mut q) = state.queue_running.lock() {
        *q = false;
    }
    let pid = state.job_pid.lock().ok().and_then(|g| *g);
    if let Some(pid) = pid {
        #[cfg(windows)]
        let _ = no_window_async(&mut tokio::process::Command::new("taskkill"))
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output()
            .await;
        #[cfg(not(windows))]
        let _ = tokio::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .output()
            .await;
    }
    if let Ok(mut guard) = state.job_pid.lock() {
        *guard = None;
    }
    if let Ok(mut st) = state.job_status.lock() {
        *st = json!({});
    }
    if let Ok(mut started) = state.started_at.lock() {
        *started = None;
    }
    Ok(json!({"ok": true, "message": "Abort requested"}))
}

fn get_live_status(state: &AppState) -> Value {
    let st = read_state();
    let project = active_project(&st);
    live_status(state, project)
}

fn enqueue_build(slug: String) -> Result<Value, String> {
    let slug = slug.trim().to_string();
    if slug.is_empty() {
        return Ok(json!({"ok": false, "message": "Select a build first."}));
    }
    let mut st = read_state();
    let idx = active_index(&st);
    let project = st["projects"][idx].clone();
    let queue = project
        .get("run_queue")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if queue
        .iter()
        .any(|q| q.get("slug").and_then(|v| v.as_str()) == Some(slug.as_str()))
    {
        let msg = "Build already in queue".to_string();
        let active = active_project(&st);
        let state_data = full_state(active, &st, idle_live(active), &msg);
        return Ok(json!({"ok": true, "state": state_data, "message": msg}));
    }
    let cards = project_builds(&project);
    let Some(card) = cards
        .iter()
        .find(|c| c.get("slug").and_then(|v| v.as_str()) == Some(slug.as_str()))
        .cloned()
    else {
        return Ok(json!({"ok": false, "message": format!("Build not found: {}", slug)}));
    };
    let name = card
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(&slug)
        .to_string();
    let revision = card
        .get("revision")
        .and_then(|v| v.as_str())
        .unwrap_or("latest")
        .to_string();
    let source = build_source_for(&project, &json!({"slug": slug}), &slug);
    if let Some(reason) = unsafe_build_reason(&slug, &name, &source) {
        return Ok(json!({"ok": false, "message": reason}));
    }
    let exe_path = card
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|p| Path::new(p).is_file())
        .unwrap_or("")
        .to_string();
    let kit = normalize_kit(
        project
            .get("test_kit")
            .and_then(|v| v.as_str())
            .unwrap_or("standard"),
    );
    let item = json!({
        "id": next_id(),
        "slug": slug,
        "name": name,
        "revision": revision,
        "test_kit": kit,
        "source": "",
        "exe_path": exe_path,
        "paused": false,
        "status": "queued",
        "last_result": "",
        "nvidia_heap_mb": resolve_build_config(&project, &json!({}), &slug).nvidia_heap_mb,
    });
    if !st["projects"][idx]
        .get("run_queue")
        .map(|v| v.is_array())
        .unwrap_or(false)
    {
        st["projects"][idx]["run_queue"] = json!([]);
    }
    if let Some(queue) = st["projects"][idx]["run_queue"].as_array_mut() {
        queue.push(item);
    }
    write_state(&st)?;
    let msg = format!("Queued {}", name);
    let active = active_project(&st);
    let state_data = full_state(active, &st, idle_live(active), &msg);
    Ok(json!({"ok": true, "state": state_data, "message": msg}))
}

/// Brings a Standard Kit setup.ps1's source-fetch step up to the Alternate Kit's clone
/// safety before Dora ports it into `.dora-build-<slug>.ps1`: clone into
/// `<build>-src.tmp`, remove a stale temp clone, rename into place only after
/// `git clone` exits 0, rename an invalid `<build>-src` to `<build>-src.broken-<stamp>`
/// instead of failing, and warn when the kit path is under OneDrive. Anchor based and
/// idempotent: a setup that already carries the fixes is returned unchanged.
fn patch_setup_source_safety(original: &str) -> String {
    let had_crlf = original.contains("\r\n");
    let mut text = original.replace("\r\n", "\n");
    let old_fetch = "    if (-not (Test-Path (Join-Path $src '.git'))) {\n        if (Test-Path $src) { throw \"$src exists but isn't a git checkout. Rename or move it.\" }\n        $null = Invoke-Quiet $git @('init', '--quiet', \"`\"$src`\"\") $glog\n    }\n";
    let new_fetch = "    if (Test-Path $src) {\n        $checkoutOk = (Test-Path (Join-Path $src '.git')) -and\n            ((Invoke-Quiet $git @('-C', \"`\"$src`\"\", 'rev-parse', '--is-inside-work-tree') $glog) -eq 0)\n        if (-not $checkoutOk) {\n            $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'\n            $broken = \"$src.broken-$stamp\"\n            Warn \"$src is not a valid git checkout. Renaming it to $broken and cloning a clean copy.\"\n            Rename-Item -LiteralPath $src -NewName (Split-Path -Leaf $broken) -Force\n        }\n    }\n    if (-not (Test-Path $src)) {\n        $tmp = \"$src.tmp\"\n        if (Test-Path $tmp) {\n            Warn \"Removing the stale partial clone $tmp ...\"\n            Remove-Item -LiteralPath $tmp -Recurse -Force\n        }\n        Info \"cloning $gitUrl into $tmp ...\"\n        $rc = Invoke-Quiet $git @('clone', '--quiet', '--depth', '1', '--no-checkout', $gitUrl, \"`\"$tmp`\"\") $glog\n        if ($rc -ne 0) { throw \"git could not clone $gitUrl into $tmp (details in $glog.err).\" }\n        Move-Item -LiteralPath $tmp -Destination $src -Force\n    }\n";
    if text.contains(old_fetch) {
        text = text.replace(old_fetch, new_fetch);
    }
    let onedrive_anchor = "if (-not [Environment]::Is64BitOperatingSystem) { Fail 'This needs 64-bit Windows 10 or 11.' }\n";
    let onedrive_block = "if (-not [Environment]::Is64BitOperatingSystem) { Fail 'This needs 64-bit Windows 10 or 11.' }\nif ($Kit -like '*\\OneDrive\\*') {\n    Warn 'The kit path is under OneDrive. Cloud sync can lock .git files and cause incomplete clones.'\n    Warn 'Move the kit to a normal local folder, for example C:\\activity-bench-kit, before Setup.'\n}\n";
    if !text.contains("*\\OneDrive\\*") && text.contains(onedrive_anchor) {
        text = text.replacen(onedrive_anchor, onedrive_block, 1);
    }
    if had_crlf {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

fn port_setup_script(source: &str) -> Result<String, String> {
    let mut s = source.replace("\r\n", "\n");
    let sel_start = s
        .find("# 5. Pick the builds")
        .ok_or_else(|| "Setup script is missing the build-picker section.".to_string())?;
    let sel_end = s[sel_start..]
        .find("# 6. Runtime files")
        .map(|i| sel_start + i)
        .ok_or_else(|| "Setup script is missing the runtime-files section.".to_string())?;
    let selection = "\n# Selection supplied by Dora Bench\n$chosen = @(Read-Catalog | Where-Object { $_.Name -eq $env:DORA_BUILD_ID })\nif ($chosen.Count -ne 1) { Fail 'The selected catalog build could not be resolved.' }\nif ($env:DORA_BUILD_REF) { $chosen[0].Version = $env:DORA_BUILD_REF }\n\n";
    s.replace_range(sel_start..sel_end, selection);
    let game_start = s
        .find("# 2. The game")
        .ok_or_else(|| "Setup script is missing the game step.".to_string())?;
    let game_end = s[game_start..]
        .find("# 3. Work folder")
        .map(|i| game_start + i)
        .ok_or_else(|| "Setup script is missing the work-folder step.".to_string())?;
    s.replace_range(game_start..game_end, "");
    let target = "Set-Content (Join-Path $Kit 'queue.txt')";
    if s.matches(target).count() != 1 {
        return Err("Setup script queue target was not found exactly once.".to_string());
    }
    s = s.replace(target, "Set-Content -LiteralPath $env:DORA_BUILD_QUEUE");
    let rl_start = s
        .find("function Read-Line([string]$p)")
        .ok_or_else(|| "Setup script Read-Line helper was not found.".to_string())?;
    let rl_end = s[rl_start..]
        .find('\n')
        .map(|i| rl_start + i + 1)
        .unwrap_or(s.len());
    s.replace_range(rl_start..rl_end, "function Read-Line([string]$p) { if ($p -match \"(Continue|Use it) anyway\\?\") { return \"y\" }; if ($p -match \"Press Enter to use .+, or type another folder\") { return \"\" }; throw \"Setup needs attention: $p. Review the prerequisite above and retry.\" }\n");
    if let Some(next_pos) = s.find("Write-Host '  Next:'") {
        s.truncate(next_pos);
    }
    s = safeguard::add_compiling_log_ps(&s);
    s = safeguard::add_nested_engine_build_ps(&s);
    s = safeguard::add_libdeflate_retry_ps(&s);
    s = safeguard::add_resilient_network_ps(&s);
    Ok(format!(
        "\u{feff}[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n{}",
        s
    ))
}

fn write_build_queue_entry(root: &Path, slug: &str, entry: &str) -> Result<(), String> {
    let queue_file = root.join("queue.txt");
    let existing = fs::read_to_string(&queue_file).unwrap_or_default();
    let lines: Vec<&str> = existing.lines().collect();
    let same_slug = |line: &&str| {
        line.split('|')
            .next()
            .map(|name| name.trim().eq_ignore_ascii_case(slug))
            .unwrap_or(false)
    };
    let original = lines
        .iter()
        .position(|line| same_slug(line))
        .unwrap_or(lines.len());
    let mut new_line = entry.trim().to_string();
    if !new_line.is_empty() && original < lines.len() {
        let mut fields: Vec<String> = new_line.split('|').map(|s| s.to_string()).collect();
        let prior: Vec<&str> = lines[original].split('|').collect();
        if fields.len() >= 6 && prior.len() >= 6 {
            fields[4] = prior[4].to_string();
            fields[5] = prior[5].to_string();
            new_line = fields.join("|");
        }
    }
    let mut kept: Vec<String> = lines
        .iter()
        .filter(|line| line.trim_start().starts_with('#') || !same_slug(line))
        .map(|line| line.to_string())
        .collect();
    if !new_line.is_empty() {
        kept.insert(original.min(kept.len()), new_line);
    }
    let text = format!("{}\n", kept.join("\n"));
    let tmp = queue_file.with_file_name("queue.txt.dora.tmp");
    fs::write(&tmp, text).map_err(|err| format!("Could not update kit queue.txt: {}", err))?;
    if let Err(err) = fs::rename(&tmp, &queue_file) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Could not update kit queue.txt: {}", err));
    }
    Ok(())
}

fn setup_build_command(
    script_path: &Path,
    cwd: &Path,
    slug: &str,
    ref_text: &str,
    queue_path: &Path,
    extra_env: Option<(&str, &str)>,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script_path);
    cmd.env("DORA_BUILD_ID", slug)
        .env("DORA_BUILD_REF", ref_text)
        .env("DORA_BUILD_QUEUE", queue_path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .current_dir(cwd)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some((key, value)) = extra_env {
        cmd.env(key, value);
    }
    // Setup's output reaches the Live Console through the pipes above; its own console window stays hidden.
    hide_powershell_console(&mut cmd);
    cmd
}

async fn monitor_setup_child(app: Host, mut child: tokio::process::Child) -> (i32, String) {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let log = Arc::new(Mutex::new(String::new()));
    let mut tasks = Vec::new();
    if let Some(out) = stdout {
        let app_out = app.clone();
        let log_out = log.clone();
        tasks.push(tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let mut reader = BufReader::new(out).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if let Ok(mut g) = log_out.lock() {
                    g.push_str(&line);
                    g.push('\n');
                }
                let _ = app_out.emit("run:log", json!({"stream":"stdout","line":line}));
            }
        }));
    }
    if let Some(err_out) = stderr {
        let app_err = app.clone();
        let log_err = log.clone();
        tasks.push(tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let mut reader = BufReader::new(err_out).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if let Ok(mut g) = log_err.lock() {
                    g.push_str(&line);
                    g.push('\n');
                }
                let _ = app_err.emit("run:log", json!({"stream":"stderr","line":line}));
            }
        }));
    }
    let status = child.wait().await;
    let code = status.ok().and_then(|s| s.code()).unwrap_or(-1);
    for task in tasks {
        let _ = task.await;
    }
    let text = log.lock().ok().map(|g| g.clone()).unwrap_or_default();
    (code, text)
}

async fn build_selected_build(app: Host, state: &AppState, slug: String) -> Result<Value, String> {
    let _idle = idle_project_guard(state)?;
    start_build(app,state,slug,None)
}

// Caller holds the run lock through the handoff to the build monitor.
fn start_build(app:Host,state:&AppState,slug:String,pending:Option<PendingRun>)->Result<Value,String>{
    let slug = slug.trim().to_string();
    if slug.is_empty() {
        return Ok(json!({"ok": false, "message": "Select a build first."}));
    }
    if let Ok(active) = state.build_active.lock() {
        if *active {
            return Ok(json!({"ok": false, "message": "A build is already running."}));
        }
    }
    if let Ok(pid) = state.job_pid.lock() {
        if pid.is_some() {
            return Ok(
                json!({"ok": false, "message": "A benchmark run is active. Wait for it to finish before building."}),
            );
        }
    }
    let st = read_state();
    let idx = active_index(&st);
    let root = project_root(&st["projects"][idx]);
    let project = paths::for_job(&st, &st["projects"][idx], &root);
    let queue = project
        .get("run_queue")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let item = queue
        .iter()
        .find(|q| q.get("slug").and_then(|v| v.as_str()) == Some(slug.as_str()))
        .cloned()
        .unwrap_or_else(|| json!({"slug": slug}));
    let cards = project_builds(&project);
    let card = cards
        .iter()
        .find(|c| c.get("slug").and_then(|v| v.as_str()) == Some(slug.as_str()))
        .cloned()
        .unwrap_or(Value::Null);
    let name = item
        .get("name")
        .and_then(|v| v.as_str())
        .or_else(|| card.get("name").and_then(|v| v.as_str()))
        .unwrap_or(&slug)
        .to_string();
    let revision = item
        .get("revision")
        .and_then(|v| v.as_str())
        .or_else(|| card.get("revision").and_then(|v| v.as_str()))
        .unwrap_or("latest")
        .to_string();
    let source = build_source_for(&project, &item, &slug);
    if let Some(reason) = unsafe_build_reason(&slug, &name, &source) {
        return Ok(json!({"ok": false, "message": reason}));
    }
    let work_dir = paths::builds(&project);
    paths::check_space(&[&root, &work_dir])?;
    let assets_root_opt = find_bundled_assets_root(&project);
    let setup_path = root.join("scripts").join("setup.ps1");
    if let Some(assets) = assets_root_opt.as_deref() {
        if let Err(err) = ensure_standard_kit_root(&root, assets) {
            return Ok(
                json!({"ok": false, "message": format!("Could not recreate the Standard Kit folder: {}", err)}),
            );
        }
        if root.is_dir() {
            if let Err(err) = sync_standard_kit_from_assets(assets, &root) {
                return Ok(
                    json!({"ok": false, "message": format!("Could not sync the Standard Kit from bundled assets: {}", err)}),
                );
            }
        }
    }
    let refresh_errors =
        refresh_stale_kit_scripts(&root, assets_root_opt.as_deref(), STANDARD_KIT_DIR);
    if !setup_path.is_file() {
        return Ok(
            json!({"ok": false, "message": standard_setup_missing_message(&root, assets_root_opt.as_deref(), &refresh_errors)}),
        );
    }
    if let Some(assets) = assets_root_opt.as_ref() {
        let src_zip = assets.join("activity-bench-kit.zip");
        if src_zip.is_file() {
            let dst_zip = app_data_dir().join("kits").join("activity-bench-kit.zip");
            if let Err(err) = copy_if_changed(&src_zip, &dst_zip) {
                return Ok(
                    json!({"ok": false, "message": format!("Could not sync Alternate Kit ZIP from bundled assets: {}", err)}),
                );
            }
        }
    }
    if let Err(err) = update_activity_catalog(&root) {
        return Ok(
            json!({"ok": false, "message": format!("Could not update Alternate Kit catalog: {}", err)}),
        );
    }
    reset_kit_permissions(&kit_permission_reset_paths(false, &root));
    // Pre-flight write checks before Setup writes the catalog, the build helper script and
    // later runner.json: the kit's builds folder (runner.json, catalog, queue.txt) and the
    // work folder the build's <slug>-src clone is created in.
    if let Err(message) = check_folders_writable(&setup_write_targets(&root, &work_dir, &slug)) {
        return Ok(json!({"ok": false, "message": message}));
    }
    refresh_stale_kit_scripts(&root, assets_root_opt.as_deref(), STANDARD_KIT_DIR);
    repair_activity_kit_scripts(&root);
    refresh_kit_universal_files(&root, assets_root_opt.as_deref());
    let catalog_path = root.join("builds").join("catalog.txt");
    let existing_catalog = fs::read_to_string(&catalog_path).unwrap_or_default();
    let has_row = existing_catalog.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && trimmed
                .split('|')
                .next()
                .map(|n| n.trim().eq_ignore_ascii_case(&slug))
                .unwrap_or(false)
    });
    if !has_row {
        if source.trim().is_empty() {
            return Ok(
                json!({"ok": false, "message": format!("No source URL is recorded for {}. Add it as a repository URL before building.", name)}),
            );
        }
        if let Some(parent) = catalog_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let display = name.replace('|', " ").replace(['\r', '\n'], " ");
        let mut updated = existing_catalog;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(&format!(
            "{}|{}|{}||{}|auto\n",
            slug,
            display,
            source.trim(),
            "NVIDIA, AMD"
        ));
        if let Err(err) = fs::write(&catalog_path, updated) {
            return Ok(
                json!({"ok": false, "message": format!("Could not add build to kit catalog: {}", err)}),
            );
        }
    }
    let setup_source = match fs::read_to_string(&setup_path) {
        Ok(text) => text,
        Err(err) => {
            return Ok(
                json!({"ok": false, "message": format!("Could not read setup.ps1: {}", err)}),
            )
        }
    };
    let victory_only = safeguard::activity_kit_is_victory_only(&setup_source);
    let needs_larp = safeguard::activity_build_needs_larp(&work_dir, &slug, &source);
    let mut effective_root = root.clone();
    let mut stage_cleanup: Option<PathBuf> = None;
    let mut effective_setup_source = setup_source.clone();
    if victory_only && needs_larp {
        if let Some(assets) = assets_root_opt.as_ref() {
            let stage = std::env::temp_dir().join(format!("dora-multi-setup-{}", next_id()));
            if let Err(err) = safeguard::stage_activity_build_setup(assets, &root, &stage) {
                return Ok(
                    json!({"ok": false, "message": format!("Could not stage multi-family setup for {}: {}", name, err)}),
                );
            }
            let staged_setup = stage.join("scripts").join("setup.ps1");
            match fs::read_to_string(&staged_setup) {
                Ok(text) => {
                    effective_setup_source = text;
                    effective_root = stage.clone();
                    stage_cleanup = Some(stage);
                }
                Err(err) => {
                    let _ = fs::remove_dir_all(&stage);
                    return Ok(
                        json!({"ok": false, "message": format!("Could not read staged setup.ps1: {}", err)}),
                    );
                }
            }
        } else {
            let _ = app.emit("run:log", json!({"stream":"stderr","line":"WARNING: victory-only kit needs larp setup, but bundled assets were not found; trying kit setup.ps1 directly."}));
        }
    }
    let has_viper = effective_root
        .join("scripts")
        .join("viper-link.ps1")
        .is_file();
    let effective_setup_source =
        match safeguard::studio_viper_build_setup(&effective_setup_source, has_viper) {
            Ok(text) => text,
            Err(err) => {
                if let Some(stage) = &stage_cleanup {
                    let _ = fs::remove_dir_all(stage);
                }
                return Ok(json!({"ok": false, "message": err}));
            }
        };
    // Clone safety comes from the Alternate Kit's setup.ps1; the Standard Kit's own
    // setup.ps1 gets the same fixes applied while Dora ports it into the build script.
    let effective_setup_source = patch_setup_source_safety(&effective_setup_source);
    let script_body = match port_setup_script(&effective_setup_source) {
        Ok(text) => text,
        Err(err) => {
            if let Some(stage) = &stage_cleanup {
                let _ = fs::remove_dir_all(stage);
            }
            return Ok(json!({"ok": false, "message": err}));
        }
    };
    let source_dir = work_dir.join(format!("{}-src", slug));
    if source_dir.is_dir() && !safeguard::source_has_rust_program(&source_dir) {
        if let Err(err) = safeguard::restore_release_source(&work_dir, &slug, &source) {
            let _ = app.emit("run:log", json!({"stream":"stderr","line": format!("Release source restore warning: {}", err)}));
        }
    }
    let _ = safeguard::restore_shared_source_files(&work_dir, &slug);
    let safe_slug: String = slug
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let script_path = effective_root
        .join("scripts")
        .join(format!(".dora-build-{}.ps1", safe_slug));
    if let Err(err) = fs::write(&script_path, script_body.as_bytes()) {
        if let Some(stage) = &stage_cleanup {
            let _ = fs::remove_dir_all(stage);
        }
        return Ok(
            json!({"ok": false, "message": format!("Could not write build helper script: {}", err)}),
        );
    }
    let queue_path =
        std::env::temp_dir().join(format!("dora-build-{}-{}.queue", safe_slug, next_id()));
    let _ = fs::remove_file(&queue_path);
    let ref_text = if let Some(refresh)=pending.as_ref().and_then(|p|p.refresh.as_ref()) {refresh.version.clone()} else if revision.is_empty()
        || revision.eq_ignore_ascii_case("latest")
        || revision.eq_ignore_ascii_case("HEAD")
    {
        String::new()
    } else {
        revision.clone()
    };
    let setup_cwd = effective_root.join("scripts");
    let mut cmd = setup_build_command(
        &script_path,
        &setup_cwd,
        &slug,
        &ref_text,
        &queue_path,
        None,
    );
    apply_kit_paths(&mut cmd, &project);
    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            let _ = fs::remove_file(&script_path);
            if let Some(stage) = &stage_cleanup {
                let _ = fs::remove_dir_all(stage);
            }
            return Ok(
                json!({"ok": false, "message": format!("Could not start setup.ps1: {}", err)}),
            );
        }
    };
    if let Ok(mut active) = state.build_active.lock() {
        *active = true;
    }
    let build_active = state.build_active.clone();
    let shared=state.clone();
    if pending.is_none(){if let Ok(mut flag)=shared.abort_flag.lock(){*flag=false;}}
    let pid = child.id();
    if let Ok(mut guard)=shared.job_pid.lock(){*guard=pid;}
    if let Ok(mut started)=shared.started_at.lock(){*started=Some(Instant::now());}
    if let Ok(mut status)=shared.job_status.lock(){*status=json!({"state":"BUILDING","running":true,"elapsed":0.0,"label":name,"scene":"Setup","fps":"-","vram":"-","slug":slug,"work":work_dir});}
    let app_task = app.clone();
    let name_task = name.clone();
    let slug_task = slug.clone();
    let _ = app.emit("run:log", json!({"stream":"stdout","line": format!("Building {} with kit setup.ps1 (PID {:?})...", name, pid)}));
    let _ = app.emit(
        "run:status",
        json!({"state":"BUILDING","event":"BUILD_STARTED","slug":slug,"name":name}),
    );
    let source_task = source.clone();
    let work_task = work_dir.clone();
    let root_task = root.clone();
    let cwd_task = setup_cwd.clone();
    let script_path_task = script_path.clone();
    let queue_path_task = queue_path.clone();
    let ref_task = ref_text.clone();
    let stage_task = stage_cleanup.clone();
    tokio::spawn(async move {
        let mut code;
        let mut log_text;
        let (c, text) = monitor_setup_child(app_task.clone(), child).await;
        code = c;
        log_text = text;
        let aborted=||shared.abort_flag.lock().map(|f|*f).unwrap_or(true);
        if code != 0 && !aborted() && safeguard::build_hit_masm_line_limit(&log_text) {
            let _ = app_task.emit("run:log", json!({"stream":"stderr","line": format!("Build hit the MASM line limit (A1009); retrying {} with CARGO_FEATURE_PREFER_INTRINSICS=1...", name_task)}));
            let _ = fs::remove_file(&queue_path_task);
            let mut retry_cmd = setup_build_command(
                &script_path_task,
                &cwd_task,
                &slug_task,
                &ref_task,
                &queue_path_task,
                Some(("CARGO_FEATURE_PREFER_INTRINSICS", "1")),
            );
            apply_kit_paths(&mut retry_cmd, &project);
            match retry_cmd.spawn() {
                Ok(retry_child) => {
                    if let Ok(mut guard)=shared.job_pid.lock(){*guard=retry_child.id();}
                    let (rc, rtext) = monitor_setup_child(app_task.clone(), retry_child).await;
                    code = rc;
                    log_text.push_str(&rtext);
                }
                Err(err) => {
                    let line = format!("Could not start MASM retry build: {}", err);
                    log_text.push_str(&line);
                    let _ = app_task.emit("run:log", json!({"stream":"stderr","line":line}));
                }
            }
        }
        if let Ok(mut guard)=shared.job_pid.lock(){*guard=None;}
        let logs = root_task.join("studio-logs");
        if let Err(e) = fs::create_dir_all(&logs)
            .and_then(|_| fs::write(logs.join(format!("{}-build.log", next_id())), log_text))
        {
            let _ = app_task.emit(
                "run:log",
                json!({"stream":"stderr","line":format!("Could not save build log: {e}")}),
            );
        }
        let _ = fs::remove_file(&script_path_task);
        let mut merged = false;
        if code == 0 {
            // Pre-flight before the runner.json write: a blocked builds folder (read-only or
            // owned by another account) must fail loudly instead of dropping the queue entry.
            let runner_block = if let Err(message) =
                check_folders_writable(&[("the kit's builds folder", root_task.join("builds"))])
            {
                let line = format!("Could not write runner.json: {}", message);
                let _ = app_task.emit("run:log", json!({"stream":"stderr","line":line}));
                Some(line)
            } else {
                None
            };
            let runner_written = if runner_block.is_some() {
                false
            } else {
                safeguard::write_activity_build_runner(
                    &root_task,
                    &work_task,
                    &slug_task,
                    &name_task,
                    &source_task,
                )
                .unwrap_or(false)
            };
            let mut entry_opt: Option<String> = if runner_written {
                Some(safeguard::activity_runner_entry(&slug_task))
            } else {
                None
            };
            if entry_opt.is_none() {
                if let Ok(queue_text) = fs::read_to_string(&queue_path_task) {
                    if let Some(entry) = queue_text.lines().map(|l| l.trim()).find(|line| {
                        !line.is_empty()
                            && line
                                .split('|')
                                .next()
                                .map(|n| n.trim().eq_ignore_ascii_case(&slug_task))
                                .unwrap_or(false)
                    }) {
                        entry_opt = Some(entry.to_string());
                    }
                }
            }
            if let Some(entry) = entry_opt {
                if write_build_queue_entry(&root_task, &slug_task, &entry).is_ok() {
                    merged = true;
                }
            }
            if let Some(exe) = safeguard::find_build_info_exe(&work_task, &slug_task) {
                let src_dir = work_task.join(format!("{}-src", slug_task));
                if let Err(err) =
                    safeguard::link_build_sidecars(&work_task, &slug_task, &src_dir, &exe)
                {
                    let _ = app_task.emit(
                        "run:log",
                        json!({"stream":"stderr","line": format!("Sidecar link warning: {}", err)}),
                    );
                }
                if let Err(err) = safeguard::ensure_agility_runtimes(&work_task, &src_dir, &exe) {
                    let _ = app_task.emit("run:log", json!({"stream":"stderr","line": format!("Agility runtime warning: {}", err)}));
                }
            }
            let _ = safeguard::restore_shared_source_files(&work_task, &slug_task);
        }
        let _ = fs::remove_file(&queue_path_task);
        if let Some(stage) = stage_task {
            let _ = fs::remove_dir_all(stage);
        }
        let ok = code == 0 && merged;
        let message = if ok {
            format!("Build completed: {}", name_task)
        } else if code == 0 {
            format!(
                "Build finished, but setup did not produce a queue entry for {}.",
                slug_task
            )
        } else {
            format!("Build failed (exit {}): {}", code, name_task)
        };
        let _ = app_task.emit(
            "run:log",
            json!({"stream": if ok { "stdout" } else { "stderr" }, "line": message}),
        );
        let _ = app_task.emit(
            "run:status",
            json!({
                "state":"BUILD_FINISHED","event":"BUILD_FINISHED","slug":slug_task,"name":name_task,
                "ok":ok,"code":code,"detail":message
            }),
        );
        if let Ok(mut status)=shared.job_status.lock(){*status=json!({});}
        if let Ok(mut started)=shared.started_at.lock(){*started=None;}
        let cancelled=aborted();
        if let Some(refresh)=pending.as_ref().and_then(|p|p.refresh.as_ref()) {
            if !ok && !refresh.info_path.exists(){let _=fs::write(&refresh.info_path,&refresh.previous);}
        }
        if let Ok(mut active) = build_active.lock() { *active = false; }
        if let Some(pending)=pending {
            if cancelled {return;}
            let mut next=Some(pending.slug.clone());
            if !ok {
                if pending.refresh.is_some() {
                    let _=app_task.emit("run:log",json!({"stream":"stderr","line":"Setup refresh failed. Trying the previously installed version."}));
                } else {
                    set_queue_status(Some(&pending.slug),"error",&format!("{message}. See Live Console."));
                    if !pending.queue {return;}
                    next=None;
                }
            }
            if let Err(err)=launch_run(app_task.clone(),&shared,next,pending.queue,pending.selection,true) {
                let _=app_task.emit("run:log",json!({"stream":"stderr","line":err}));
            }
        }
    });
    Ok(
        json!({"ok": true, "message": format!("Building {} — watch Live Console for progress.", name)}),
    )
}

/// Exports results_screen.png of the imported run at `path`, or of the newest import that has one without `path`.
fn export_results_png(path: Option<String>) -> Value {
    let st = read_state();
    let project = active_project(&st);
    let mut imports = project
        .get("imports")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let wanted = path
        .filter(|p| !p.trim().is_empty())
        .map(|p| result_run_id(Path::new(p.trim())));
    if let Some(wanted) = &wanted {
        imports.retain(|import| {
            import
                .as_str()
                .map(|s| result_run_id(Path::new(s)) == *wanted)
                .unwrap_or(false)
        });
    }
    let mut found: Option<(String, Vec<u8>)> = None;
    for import in imports.iter().rev() {
        let Some(p) = import.as_str().map(PathBuf::from) else {
            continue;
        };
        if !p.is_file() {
            continue;
        }
        let Ok(file) = fs::File::open(&p) else {
            continue;
        };
        let Ok(mut archive) = zip::ZipArchive::new(file) else {
            continue;
        };
        let names: Vec<String> = (0..archive.len())
            .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
            .collect();
        for name in names {
            if Path::new(&name).file_name().and_then(|s| s.to_str()) != Some("results_screen.png") {
                continue;
            }
            if let Ok(mut entry) = archive.by_name(&name) {
                let mut buf = Vec::new();
                if std::io::Read::read_to_end(&mut entry, &mut buf).is_ok() {
                    let stem = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("results")
                        .to_string();
                    found = Some((stem, buf));
                    break;
                }
            }
        }
        if found.is_some() {
            break;
        }
    }
    let Some((stem, bytes)) = found else {
        let message = if wanted.is_some() {
            "The selected run has no results_screen.png to export."
        } else {
            "No results_screen.png found in imported result ZIPs."
        };
        return json!({"ok": false, "message": message});
    };
    let profile = std::env::var("USERPROFILE").ok().map(PathBuf::from);
    let mut out_dir = profile
        .as_ref()
        .map(|p| p.join("Downloads"))
        .filter(|p| p.is_dir())
        .or_else(|| {
            profile
                .as_ref()
                .map(|p| p.join("Desktop"))
                .filter(|p| p.is_dir())
        })
        .unwrap_or_else(app_data_dir);
    if fs::create_dir_all(&out_dir).is_err() {
        out_dir = app_data_dir();
        let _ = fs::create_dir_all(&out_dir);
    }
    let out_path = out_dir.join(format!("{}_results_screen.png", stem));
    if let Err(err) = fs::write(&out_path, &bytes) {
        return json!({"ok": false, "message": format!("Could not write PNG: {}", err)});
    }
    if let Some(parent) = out_path.parent() {
        let _ = explorer_command(parent.to_string_lossy().as_ref(), false).spawn();
    }
    json!({
        "ok": true,
        "path": out_path.to_string_lossy(),
        "message": format!("Exported results PNG: {}", out_path.display()),
    })
}

fn set_background_image(path: String, state: &AppState) -> Result<Value, String> {
    let src = PathBuf::from(path.trim());
    if !src.is_file() {
        return Ok(json!({"ok": false, "message": format!("Image not found: {}", src.display())}));
    }
    let ext = src
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
        return Ok(
            json!({"ok": false, "message": "Unsupported image type. Use .png, .jpg, .jpeg or .webp."}),
        );
    }
    let bg_dir = app_data_dir().join("backgrounds");
    if let Err(err) = fs::create_dir_all(&bg_dir) {
        return Ok(
            json!({"ok": false, "message": format!("Could not create backgrounds folder: {}", err)}),
        );
    }
    let digest = sha256_file(&src);
    let short = if digest.len() >= 12 {
        &digest[..12]
    } else {
        digest.as_str()
    };
    let dest = bg_dir.join(format!("{}.{}", short, ext));
    if let Err(err) = fs::copy(&src, &dest) {
        return Ok(json!({"ok": false, "message": format!("Could not copy image: {}", err)}));
    }
    let mut st = read_state();
    let idx = active_index(&st);
    st["projects"][idx]["background_image"] = json!(dest.to_string_lossy().to_string());
    if st["projects"][idx]
        .get("background_dim")
        .and_then(|v| v.as_f64())
        .is_none()
    {
        st["projects"][idx]["background_dim"] = json!(0.90);
    }
    if st["projects"][idx]
        .get("background_blur")
        .and_then(|v| v.as_f64())
        .is_none()
    {
        st["projects"][idx]["background_blur"] = json!(0.0);
    }
    write_state(&st)?;
    let msg = format!("Background image set: {}", dest.display());
    let project = active_project(&st);
    let state_data = full_state(project, &st, live_status(state, project), &msg);
    Ok(json!({"ok": true, "state": state_data, "message": msg}))
}

fn clear_background_image(state: &AppState) -> Result<Value, String> {
    let mut st = read_state();
    let idx = active_index(&st);
    st["projects"][idx]["background_image"] = json!("");
    write_state(&st)?;
    let msg = "Background image cleared".to_string();
    let project = active_project(&st);
    let state_data = full_state(project, &st, live_status(state, project), &msg);
    Ok(json!({"ok": true, "state": state_data, "message": msg}))
}

fn open_themes_folder() -> Value {
    let dir = themes_dir();
    let _ = seed_theme_files(&dir);
    let _ = fs::create_dir_all(&dir);
    match explorer_command(dir.to_string_lossy().as_ref(), false).spawn() {
        Ok(_) => json!({"ok": true, "message": "Opened themes folder"}),
        Err(err) => json!({"ok": false, "message": err.to_string()}),
    }
}

fn register_result_zip(
    path: &Path,
    copy_to_output: bool,
) -> Result<(PathBuf, Option<String>), String> {
    if !is_zip_path(path) || read_result_zip(path).is_none() {
        return Err("No supported benchmark results were found in this ZIP.".into());
    }
    let source = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mut saved = read_state();
    let index = active_index(&saved);
    let project = &mut saved["projects"][index];
    let source_text = source.to_string_lossy().into_owned();
    if !project["imports"].is_array() {
        project["imports"] = json!([]);
    }
    let imports = project["imports"].as_array_mut().unwrap();
    if !imports
        .iter()
        .any(|item| item.as_str() == Some(&source_text))
    {
        imports.push(json!(source_text));
        write_state(&saved)?;
    }
    if copy_to_output {
        let output = paths::output(&saved["projects"][index]);
        let folder = output.join(format!("run-{}", next_id()));
        let copy = || -> std::io::Result<()> {
            fs::create_dir_all(&output)?;
            fs::create_dir(&folder)?;
            let destination = folder.join(source.file_name().unwrap_or_default());
            fs::copy(&source, &destination)
                .map(|_| ())
                .inspect_err(|_| {
                    let _ = fs::remove_file(&destination);
                    let _ = fs::remove_dir(&folder);
                })
        };
        if let Err(e) = copy() {
            return Ok((
                source,
                Some(format!(
                    "Result imported, but copying to ZIP output failed: {e}"
                )),
            ));
        }
    }
    Ok((source, None))
}

fn run_custom_kit(app: Host, state: &AppState) -> Result<Value, String> {
    spawn_run(app, &state, Some("__custom_kit__".into()), false, None)
}

fn trace_points(text: &str, time: &str, metric: &str, limit: usize) -> Vec<[f64; 2]> {
    let mut lines = text.lines();
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let names = header
        .trim_start_matches('\u{feff}')
        .split(',')
        .map(|name| name.trim().trim_matches('"'));
    let Some(x) = names.clone().position(|name| name == time) else {
        return Vec::new();
    };
    let Some(y) = names.clone().position(|name| name == metric) else {
        return Vec::new();
    };
    let stride = (lines.clone().count() / limit.max(1)).max(1);
    lines
        .step_by(stride)
        .filter_map(|line| {
            let columns = line
                .split(',')
                .map(|cell| cell.trim().trim_matches('"').parse::<f64>().ok());
            let t = columns.clone().nth(x)??;
            let v = columns.clone().nth(y)??;
            (t.is_finite() && v.is_finite() && t >= 0.0 && v >= 0.0).then_some([t, v])
        })
        .collect()
}

fn csv_field(value: &Value) -> String {
    let mut text = match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    if value.is_string() && text.trim_start().starts_with(['=', '+', '-', '@']) {
        text.insert(0, '\'');
    }
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn ensure_gta_background(dir: &Path) {
    let target = dir.join("gta-vi-wallpaper.png");
    if !target.is_file() {
        let _ = fs::write(target, GTA_BG_BYTES);
    }
}

fn import_result_zip(path: String, state: &AppState) -> Result<Value, String> {
    let _idle = idle_project_guard(&state)?;
    register_result_zip(Path::new(path.trim()), false)?;
    Ok(json!({"ok": true, "message": "Result imported"}))
}

fn validate_kit_manifest(raw: &str) -> Result<Value, String> {
    if raw.len() > 256 * 1024 {
        return Err("Kit manifest is larger than 256 KB.".into());
    }
    let manifest: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("Invalid kit JSON: {e}"))?;
    if manifest["version"].as_u64() != Some(1) {
        return Err("benchkit.json requires version 1.".into());
    }
    for section in ["run", "build"] {
        if manifest
            .get(section)
            .is_some_and(|value| !value.is_object())
        {
            return Err(format!("{section} must be a JSON object."));
        }
    }
    if manifest.get("runs").is_some_and(|value| {
        !value
            .as_array()
            .is_some_and(|rows| rows.iter().all(Value::is_object))
    }) {
        return Err("runs must be an array of JSON objects.".into());
    }
    Ok(manifest)
}

fn verify_pinned_executable(expected: &Value, path: &Path) -> Result<(), String> {
    let Some(pin) = expected
        .as_str()
        .map(str::trim)
        .filter(|pin| !pin.is_empty())
    else {
        return Ok(());
    };
    let digest = sha256_file(path);
    if !digest.is_empty() && digest.eq_ignore_ascii_case(pin) {
        return Ok(());
    }
    Err(format!(
        "Executable does not match its saved SHA-256: {}",
        path.display()
    ))
}

fn build_custom_kit(app: Host, state: &AppState) -> Result<Value, String> {
    let _idle = idle_project_guard(&state)?;
    let saved = read_state();
    let project = active_project(&saved);
    let mut command = custom_kit::build(project)?;
    let folder = project_root(project).join("studio-logs");
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let path = folder.join(format!("{}-custom-build.log", next_id()));
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = command.spawn().map_err(|e| e.to_string())?;
    let active = state.build_active.clone();
    *active.lock().map_err(|e| e.to_string())? = true;
    tokio::spawn(async move {
        let (code, log) = monitor_setup_child(app.clone(), child).await;
        let saved = fs::write(&path, log);
        if let Ok(mut active) = active.lock() {
            *active = false;
        }
        let _ = app.emit(
            "run:status",
            json!({"state":"BUILD_FINISHED","code":code,"log":path,
            "detail": saved.err().map(|e| format!("Could not save build log: {e}"))}),
        );
    });
    Ok(json!({"ok":true,"message":"Custom build started"}))
}

fn select_project(index: usize, state: &AppState) -> Result<Value, String> {
    let _idle = idle_project_guard(&state)?;
    let mut saved = read_state();
    if saved["projects"].get(index).is_none() {
        return Err("Project no longer exists.".into());
    }
    saved["active"] = json!(index);
    write_state(&saved)?;
    Ok(json!({"ok": true, "message": "Project switched"}))
}

fn read_result_traces_limited(path: String, pass: String, limit: usize) -> Result<Value, String> {
    let target = checked_result_zip(&path)?;
    let file = fs::File::open(target).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    // Any pass name the capture wrote (prologue, openworld, openworld-rtoff, ...) is a plain file stem.
    let pass = if !pass.is_empty()
        && pass.len() <= 48
        && pass
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        pass.as_str()
    } else {
        "run"
    };
    let files = [
        (format!("{pass}.csv"), "t", "fps", "FPS"),
        (
            "samples.csv".into(),
            "elapsed_s",
            "process_rss_mib",
            "Memory (MiB)",
        ),
        (
            format!("{pass}.mem.csv"),
            "t",
            "game_ws_mb",
            "Game memory (MiB)",
        ),
        (
            "samples.csv".into(),
            "elapsed_s",
            "vram_used_mib",
            "VRAM (MiB)",
        ),
    ];
    let mut traces = Vec::new();
    for (filename, time, metric, label) in files {
        let name = zip
            .file_names()
            .find(|name| Path::new(name).file_name().and_then(|n| n.to_str()) == Some(&filename))
            .map(str::to_owned);
        let Some(name) = name else {
            continue;
        };
        let Ok(mut entry) = zip.by_name(&name) else {
            continue;
        };
        if entry.size() > 8 * 1024 * 1024 {
            continue;
        }
        let mut text = String::new();
        if std::io::Read::read_to_string(&mut entry, &mut text).is_err() {
            continue;
        }
        let points = trace_points(&text, time, metric, limit);
        if !points.is_empty() {
            traces.push(json!({"label": label, "points": points}));
        }
    }
    Ok(json!({"traces": traces}))
}

fn resolve_pack_assets(data: &mut Value, dir: &Path) {
    let Some(assets) = data.get_mut("assets").and_then(Value::as_object_mut) else {
        return;
    };
    let Ok(base) = dir.canonicalize() else {
        assets.clear();
        return;
    };
    assets.retain(|_, image| {
        let Some(relative) = image.as_str().map(Path::new) else {
            return false;
        };
        if relative.is_absolute() {
            return false;
        }
        let Ok(file) = base.join(relative).canonicalize() else {
            return false;
        };
        if !file.starts_with(&base) || !file.is_file() {
            return false;
        }
        let Some(url) = file_to_data_url(&file) else {
            return false;
        };
        *image = Value::String(url);
        true
    });
}

fn read_result_traces(path: String, pass: String) -> Result<Value, String> {
    read_result_traces_limited(path, pass, 800)
}

fn copy_current_zips(state: &AppState) -> Result<Value, String> {
    let _idle = idle_project_guard(&state)?;
    let saved = read_state();
    let project = active_project(&saved);
    let output_path = paths::output(project);
    let output = output_path.as_path();
    let zips = active_zips_dir(project).ok_or("Active kit folder not found.")?;
    let files = fs::read_dir(zips)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_zip_path(path))
        .collect::<Vec<_>>();
    if files.is_empty() {
        return Err("No ZIP archives were found in the active kit.".into());
    }
    let folder = output.join(format!("session-{}", next_id()));
    fs::create_dir_all(output).map_err(|e| e.to_string())?;
    fs::create_dir(&folder).map_err(|e| e.to_string())?;
    for source in &files {
        if let Err(e) = fs::copy(source, folder.join(source.file_name().unwrap_or_default())) {
            let _ = fs::remove_dir_all(&folder);
            return Err(format!("Could not copy benchmark ZIPs: {e}"));
        }
    }
    Ok(
        json!({"ok": true, "message": format!("Copied {} ZIPs to {}", files.len(), folder.display())}),
    )
}

pub fn run() {
    let _ = seed_theme_files(&themes_dir());
    hw_meta::warm_up_in_background();
    desktop::run();
}

pub fn collect_fairkit(config: &Path) -> i32 {
    match fairkit::collect(config) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn studio_themes() -> Vec<Value> {
    let mut themes: Vec<Value> =
        serde_json::from_str(include_str!("../studio-themes.json")).unwrap();
    let mut moonrise: Value = serde_json::from_str(include_str!(
        "../../assets/themes/Dora-Moonrise/dora-moonrise.json"
    ))
    .unwrap();
    moonrise["backgroundImageData"] = json!("studio-art/Dora-Moonrise/dora-orbit.png");
    moonrise["banner"] = json!("peek");
    if let Some(assets) = moonrise["assets"].as_object_mut() {
        for image in assets.values_mut() {
            *image = json!(format!(
                "studio-art/Dora-Moonrise/{}",
                image.as_str().unwrap()
            ));
        }
    }
    themes.push(moonrise);
    themes
}

fn bundled_fair_settings(kit: &str) -> Value {
    let raw = if normalize_kit(kit) == "kit3" {
        include_str!("../../assets/kit3/fair/switches.json")
    } else {
        include_str!("../../assets/kit4/fair/switches.json")
    };
    let rules: Value = serde_json::from_str(raw).expect("bundled rc8 switches");
    let mut settings = rules["resolution"].clone();
    for rule in rules["switches"].as_array().expect("switch list") {
        settings[rule["name"].as_str().expect("switch name")] = rule["value"].clone();
    }
    settings
}

fn kit_run_code(value: &Value) -> Result<String, String> {
    let code = value.as_str().unwrap_or("").trim().to_ascii_uppercase();
    let bytes = code.as_bytes();
    if code.is_empty()
        || (bytes.len() == 12
            && code.starts_with("AV-")
            && bytes[7] == b'-'
            && bytes[3..7]
                .iter()
                .chain(&bytes[8..])
                .all(u8::is_ascii_alphanumeric)
            && !matches!(code.as_str(), "AV-XXXX-XXXX" | "AV-7K3Q-9M2P"))
    {
        Ok(code)
    } else {
        Err("Enter your assigned actiVIty code (AV-XXXX-XXXX), or leave it blank.".into())
    }
}

fn apply_kit_paths(cmd: &mut tokio::process::Command, project: &Value) {
    for (key, env) in [
        ("game", "BENCH_GAME_EXE"),
        ("build_dir", "BENCH_BUILD_DIR"),
        ("presentmon", "BENCH_PRESENTMON"),
        ("npi_exe", "BENCH_NPI_EXE"),
    ] {
        if let Some(path) = project[key]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            cmd.env(env, path);
        }
    }
}

fn apply_kit_settings(
    cmd: &mut tokio::process::Command,
    project: &Value,
    profile: &str,
    code: &str,
) {
    apply_kit_paths(cmd, project);
    if !code.is_empty() {
        cmd.args(["-Code", code]);
    }
    if profile == "both" {
        cmd.env_remove("BENCH_PROFILE");
    } else {
        cmd.env("BENCH_PROFILE", profile);
    }
    for (key, env) in [
        ("wipe_shader_cache", "BENCH_WIPE_SHADER_CACHE"),
        ("disable_black_check", "BENCH_BLACK_CHECK_OFF"),
    ] {
        cmd.env(env, if project[key] == true { "1" } else { "0" });
    }
}

fn effective_profile(project: &Value, item: &Value, bench: Option<&Value>) -> String {
    let bench = bench.unwrap_or(&Value::Null);
    [
        &item["profile"],
        &bench["profile"],
        &bench["kit_profile"],
        &bench["kitProfile"],
        &project["kit_profile"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|s| !s.trim().is_empty())
    .map(normalize_profile)
    .unwrap_or_else(|| "both".into())
}

fn queue_profile(project: &Value, item: &Value) -> String {
    let bench = resolve_bench_profile(project, item, item["slug"].as_str().unwrap_or(""));
    effective_profile(project, item, bench.as_ref())
}

fn kit_manifest_path(project: &Value) -> Result<PathBuf, String> {
    let root = project_root(project);
    if !root.is_absolute() || !root.is_dir() {
        return Err("Choose a kit folder first.".into());
    }
    let path = root.join("benchkit.json");
    if let Ok(link) = fs::symlink_metadata(&path) {
        if !link.file_type().is_file() {
            return Err("benchkit.json must be a regular file inside the kit folder.".into());
        }
    }
    Ok(path)
}

fn export_results_csv() -> Result<Value, String> {
    let saved = read_state();
    let data = results_data(active_project(&saved));
    let rows = data["history"]
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or("No results to export.")?;
    let mut csv = String::from(
        "\u{feff}Run,Scope,Pass,Capture FPS,Game FPS,P99 frame time (ms),Peak RAM (MiB),Status\r\n",
    );
    for row in rows {
        let fields = [
            "label", "scope", "pass", "capture", "game", "p99", "ram", "status",
        ];
        csv.push_str(&fields.map(|key| csv_field(&row[key])).join(","));
        csv.push_str("\r\n");
    }
    let folder = app_data_dir().join("exports");
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let path = folder.join(format!("benchmark-results-{}.csv", next_id()));
    fs::write(&path, csv).map_err(|e| e.to_string())?;
    Ok(json!({"ok": true, "message": format!("CSV saved to {}", path.display())}))
}

fn build_history(project: &Value) -> Vec<String> {
    let root = project_root(project);
    if root.as_os_str().is_empty() {
        return Vec::new();
    }
    let mut logs: Vec<_> = fs::read_dir(root.join("studio-logs"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.contains("build") && name.ends_with(".log"))
        .collect();
    logs.sort_unstable_by(|a, b| b.cmp(a));
    logs
}

fn idle_project_guard(state: &AppState) -> Result<std::sync::MutexGuard<'_, bool>, String> {
    let active = state.run_active.lock().map_err(|e| e.to_string())?;
    if *active || *state.build_active.lock().map_err(|e| e.to_string())? {
        return Err("Wait for the active benchmark or build to finish.".into());
    }
    Ok(active)
}

fn duplicate_queue(ids: Vec<String>, state: &AppState) -> Result<Value, String> {
    let _idle = idle_project_guard(&state)?;
    let mut saved = read_state();
    let index = active_index(&saved);
    let queue = saved["projects"][index]["run_queue"]
        .as_array_mut()
        .ok_or("Select a queue entry first.")?;
    let mut copies: Vec<_> = queue
        .iter()
        .filter(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| ids.iter().any(|selected| selected == id))
        })
        .cloned()
        .collect();
    if copies.is_empty() {
        return Err("Select a queue entry first.".into());
    }
    for row in &mut copies {
        row["id"] = json!(next_id());
        row["status"] = json!("queued");
        row["last_result"] = json!("");
    }
    queue.extend(copies);
    write_state(&saved)?;
    Ok(json!({"ok": true, "message": "Queue entries duplicated"}))
}

fn save_comparison_png(image: String) -> Result<Value, String> {
    let encoded = image
        .strip_prefix("data:image/png;base64,")
        .ok_or("Expected a PNG image.")?;
    if encoded.len() > 4 * 1024 * 1024 {
        return Err("The comparison image is too large.".into());
    }
    let bytes = STANDARD.decode(encoded).map_err(|e| e.to_string())?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("The comparison image is invalid.".into());
    }
    let folder = app_data_dir().join("exports");
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let path = folder.join(format!("fps-comparison-{}.png", next_id()));
    fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(json!({"ok": true, "message": format!("Comparison saved to {}", path.display())}))
}

fn save_kit_manifest(text: String, original: String, state: &AppState) -> Result<Value, String> {
    let _idle = idle_project_guard(&state)?;
    let saved = read_state();
    let path = kit_manifest_path(active_project(&saved))?;
    if !path.is_file() {
        return Err("This kit has no benchkit.json.".into());
    }
    validate_kit_manifest(&text)?;
    let actual = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    if actual != original {
        return Err("The manifest changed on disk. Reload it before saving.".into());
    }
    let temporary = path.with_extension(format!("json.{}.tmp", next_id()));
    fs::write(&temporary, text).map_err(|e| e.to_string())?;
    if let Err(err) = fs::rename(&temporary, &path) {
        let _ = fs::remove_file(temporary);
        return Err(format!("Could not save kit manifest: {err}"));
    }
    Ok(json!({"ok": true, "message": "Kit manifest saved"}))
}

fn read_kit_manifest() -> Result<Value, String> {
    let saved = read_state();
    let path = kit_manifest_path(active_project(&saved))?;
    if !path.exists() {
        return Ok(json!({"text": "", "exists": false}));
    }
    if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 256 * 1024 {
        return Err("Kit manifest is larger than 256 KB.".into());
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(json!({"text": text, "exists": true}))
}

fn edit_queue(
    ids: Vec<String>,
    profile: String,
    kit: String,
    state: &AppState,
) -> Result<Value, String> {
    let _idle = idle_project_guard(&state)?;
    let mut saved = read_state();
    let index = active_index(&saved);
    let mut changed = false;
    if let Some(queue) = saved["projects"][index]["run_queue"].as_array_mut() {
        for row in queue {
            if row["id"]
                .as_str()
                .is_some_and(|id| ids.iter().any(|selected| selected == id))
            {
                row["profile"] = json!(normalize_profile(&profile));
                row["test_kit"] = json!(normalize_kit(&kit));
                changed = true;
            }
        }
    }
    if !changed {
        return Err("Select a queue entry first.".into());
    }
    write_state(&saved)?;
    Ok(json!({"ok": true, "message": "Queue settings saved"}))
}

fn parse_saved_state(text: &str) -> Option<Value> {
    let state: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let projects = state["projects"].as_array()?;
    (!projects.is_empty() && projects.iter().all(Value::is_object)).then_some(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn write_test_zip(path: &Path, entries: &[(&str, String)]) {
        let file = fs::File::create(path).expect("create test zip");
        let mut writer = zip::ZipWriter::new(file);
        for (name, text) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("start zip entry");
            writer.write_all(text.as_bytes()).expect("write zip entry");
        }
        writer.finish().expect("finish test zip");
    }

    #[test]
    fn finalize_result_zip_adds_hw_meta_once_and_writes_ready_marker() {
        let dir = std::env::temp_dir().join(format!("dora-finalize-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test dir");
        let zip_path = dir.join("demo_run.zip");
        write_test_zip(&zip_path, &[
            ("gate_receipt.json", json!({"overall": "HOLD", "gates": {"frames": {"status": "HOLD", "detail": "short run"}}}).to_string()),
            ("build-info.json", json!({"name": "demo", "commit": "0123456789abcdef"}).to_string()),
        ]);

        let notes = finalize_result_zip(&zip_path);
        assert!(
            notes.iter().any(|n| n.contains("hw-meta.json")),
            "{:?}",
            notes
        );
        assert!(notes.iter().any(|n| n.contains("gate HOLD")), "{:?}", notes);
        let data = read_result_zip(&zip_path).expect("zip still readable after append");
        assert!(data.hw_meta.is_object());
        assert!(data.gate.is_object());

        let ready = dir.join("demo_run.ready");
        let marker: Value =
            serde_json::from_str(&fs::read_to_string(&ready).expect("ready marker"))
                .expect("marker json");
        assert_eq!(marker["verdict"], "HOLD");
        assert_eq!(marker["publishable"], false);
        assert_eq!(marker["commit"], "01234567");
        assert_eq!(
            marker["sha256"].as_str().unwrap(),
            receipt::sha256_file(&zip_path).unwrap()
        );
        assert!(dir.join("demo_run.zip.sha256").is_file());

        // A second pass must not append a duplicate entry.
        let entries_before = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap())
            .unwrap()
            .len();
        let _ = finalize_result_zip(&zip_path);
        let entries_after = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap())
            .unwrap()
            .len();
        assert_eq!(entries_before, entries_after);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn embedded_kits_unpack_kit4_as_standard_and_kit3_as_alternate() {
        let tmp = TestDir::new("embedded-assets");
        let root = unpack_embedded_assets(
            tmp.path(),
            EMBEDDED_KIT_ZIP,
            EMBEDDED_KIT3_ZIP,
            EMBEDDED_ACTIVITY_BUILDS,
        )
        .expect("unpack");
        for kit in [STANDARD_KIT_DIR, ALTERNATE_KIT_DIR] {
            for rel in [
                "Start-Bench.ps1",
                "scripts/setup.ps1",
                "scripts/run_bench.ps1",
                "tools/PresentMon.exe",
                "tools/PresentMon-LICENSE.txt",
            ] {
                assert!(
                    root.join(kit).join(rel).is_file(),
                    "missing {}/{}",
                    kit,
                    rel
                );
            }
        }
        assert!(
            root.join(STANDARD_KIT_DIR)
                .join("scripts")
                .join("memguard.ps1")
                .is_file(),
            "kit 4 is the Standard Kit"
        );
        assert!(
            !root
                .join(ALTERNATE_KIT_DIR)
                .join("scripts")
                .join("memguard.ps1")
                .exists(),
            "kit 3 is the Alternate Kit"
        );
        assert!(root.join("activity-bench-kit.zip").is_file());
        assert!(root.join("activity-builds.json").is_file());
        let again = unpack_embedded_assets(
            tmp.path(),
            EMBEDDED_KIT_ZIP,
            EMBEDDED_KIT3_ZIP,
            EMBEDDED_ACTIVITY_BUILDS,
        )
        .expect("reuse");
        assert_eq!(root, again);
    }

    #[test]
    fn only_builds_an_older_setup_installed_are_stale() {
        let old = r#"{"ready":true,"source":"https://example.com/a","version":"v1.0","envPrefix":"LARP"}"#;
        assert_eq!(stale_setup_version(old).as_deref(), Some("v1.0"));
        assert_eq!(stale_setup_version(&old.replace("\"envPrefix\"", "\"prefixes\":[\"\"],\"x\"")).as_deref(), Some("v1.0"));
        assert_eq!(stale_setup_version(&format!("\u{feff}{}", old.replace("\"envPrefix\":\"LARP\"", "\"prefixes\":[\"LARP\"]"))), None);
        assert_eq!(stale_setup_version(&old.replace("\"envPrefix\":\"LARP\"", "\"prefixes\":\"LARP\"")), None);
        // Start-Bench.ps1 writes this for an exe added by hand: there is no source to build.
        assert_eq!(stale_setup_version(r#"{"name":"a","slug":"a","exe":"a.exe","family":"larp","envPrefix":"","prefixes":[]}"#), None);
        assert_eq!(stale_setup_version("not json"), None);
    }

    #[test]
    fn kit_sync_keeps_the_game_and_work_folder_setup_saved() {
        let bundled = fs::read_to_string(repo_assets().join("kit4").join("config.ps1")).unwrap();
        let installed = "$GameExe = 'D:\\it''s\\game.exe'\r\n$BuildsDir = 'E:\\work'\r\n";
        let merged = merge_kit_config(&bundled, installed);
        assert_eq!(kit_config_value(&merged, "GameExe").as_deref(), Some("D:\\it's\\game.exe"));
        assert_eq!(kit_config_value(&merged, "BuildsDir").as_deref(), Some("E:\\work"));
        assert_eq!(merge_kit_config(&bundled, &merged), merged, "a second sync changes nothing");
        assert_eq!(merge_kit_config(&bundled, "$GameExe = ''\r\n"), bundled);
    }

    #[test]
    fn local_switches_are_validated_and_labelled() {
        let temp=TestDir::new("local-kit");
        let root=temp.path();
        fs::create_dir(root.join("fair")).unwrap();
        fs::copy(repo_assets().join("kit4/Start-Bench.ps1"), root.join("Start-Bench.ps1")).unwrap();
        assert_eq!(kit_options::changes(&bundled_fair_settings("standard")).unwrap(),json!({}));
        for invalid in [json!({"series-x":"0x0"}),json!({"FRAME_RATE":"bad"}),json!({"UPSCALER":"x'"}),json!({"unknown":""})] {
            assert!(kit_options::changes(&invalid).is_err());
        }
        kit_options::install(root,&json!({"series-s":"1280x720","FRAME_RATE":"120","UPSCALER":"fsr"})).unwrap();
        let script=fs::read_to_string(root.join("Start-Bench.ps1")).unwrap();
        assert!(script.contains("activityEligible = $false") && script.contains("$Code = ''\n$fairOverrides") && script.contains("$map['FRAME_RATE'] -ne '120'"));
        let file:Value=serde_json::from_slice(&fs::read(root.join("fair/switches.json")).unwrap()).unwrap();
        assert_eq!(file["resolution"]["series-s"],"1280x720");
        assert_eq!(file["switches"][1]["value"],"fsr");
        assert_eq!(file["switches"].as_array().unwrap().len(),46);
    }

    #[test]
    fn both_profiles_require_fresh_distinct_kit_outputs() {
        let tmp = TestDir::new("both-profiles");
        let root = tmp.path();
        fs::create_dir(root.join("zips")).unwrap();
        let first = root.join("zips/sample-ss.zip");
        let second = root.join("zips/sample-sx.zip");
        fs::write(&first, "stale").unwrap();
        let outputs = kit_outputs(root, "sample", "both");
        assert_eq!(outputs.len(), 2);
        let mut markers = vec![first.to_string_lossy().into_owned()];
        assert!(!outputs[0].fresh(&markers));
        fs::write(&first, "new result").unwrap();
        fs::write(&second, "another").unwrap();
        assert!(outputs[0].fresh(&markers));
        assert!(!outputs[1].fresh(&markers));
        markers.push(second.to_string_lossy().into_owned());
        assert!(outputs.iter().all(|o| o.fresh(&markers)));
        assert_eq!(kit_outputs(root, "sample", "series-x")[0].path, second);
        assert_eq!(kit_outputs(root, "sample", "series-s").len(), 1);
    }

    #[test]
    fn launch_reports_pause_and_conflicting_presentmon_without_mutating_kit() {
        let tmp = TestDir::new("launch-preflight");
        let root = tmp.path();
        let pause = root.join("PAUSE");
        fs::write(&pause, "manual").unwrap();
        assert!(paths::check_launch(root, &json!({}))
            .unwrap_err()
            .contains("PAUSE"));
        assert_eq!(fs::read_to_string(&pause).unwrap(), "manual");
        fs::remove_file(pause).unwrap();
        let pinned = root.join("pinned.exe");
        fs::write(
            root.join("config.ps1"),
            format!("$BenchPresentMon = '{}'", pinned.display()),
        )
        .unwrap();
        assert!(
            paths::check_launch(root, &json!({"presentmon":root.join("other.exe")}))
                .unwrap_err()
                .contains("PresentMon")
        );
    }

    #[test]
    fn automatic_paths_use_setup_and_preserve_overrides() {
        let tmp = TestDir::new("auto-paths");
        let root = tmp.path();
        let work = root.join("Sam's builds");
        let game = root.join("game.exe");
        let npi = root.join("tools/NPI/nvidiaProfileInspector.exe");
        fs::create_dir_all(npi.parent().unwrap()).unwrap();
        fs::write(&npi, "").unwrap();
        fs::write(&game, "").unwrap();
        fs::write(
            root.join("config.ps1"),
            format!(
                "$BuildsDir = '{}'\r\n$GameExe = '{}'\r\n",
                work.display().to_string().replace("'", "''"),
                game.display()
            ),
        )
        .unwrap();
        let project = json!({"root":root,"build_dir":"","game":""});
        let state = json!({"projects":[project]});
        let defaults = paths::defaults(&state, &project);
        let job = paths::for_job(&state, &project, root);
        assert_eq!(job["game"], json!(game));
        assert_eq!(job["build_dir"], json!(work));
        assert_eq!(Path::new(job["npi_exe"].as_str().unwrap()), npi);
        assert_eq!(
            defaults["presentmon"],
            json!(root.join("tools/PresentMon.exe"))
        );
        assert_eq!(defaults["zip_output"], json!(paths::output(&project)));
        assert_eq!(defaults["build_dir"], job["build_dir"]);
        assert!(!work.exists());
        assert_eq!(project["game"], "");
        let manual = json!({"root":root,"game":root.join("custom.exe"),"build_dir":root.join("other"),"zip_output":root,"npi_exe":root.join("inspector.exe")});
        assert_eq!(paths::for_job(&state, &manual, root), manual);
        assert_eq!(paths::output(&manual), root);
    }

    #[test]
    fn saved_game_detection_requires_one_distinct_existing_file() {
        let tmp = TestDir::new("game-detection");
        let first = tmp.path().join("game.exe");
        let second = tmp.path().join("other.exe");
        let project = json!({"root":tmp.path()});
        let saved = json!({"projects":[{"game":first},{"game":first},{"game":second}]});
        assert!(paths::defaults(&saved, &project)["game"].is_null());
        fs::write(&first, "").unwrap();
        let only_current = json!({"active":0,"projects":[{"game":first}]});
        assert!(paths::defaults(&only_current, &project)["game"].is_null());
        assert_eq!(paths::defaults(&saved, &project)["game"], json!(first));
        fs::write(&second, "").unwrap();
        assert_eq!(paths::defaults(&saved, &project)["ambiguous"], true);
        assert!(paths::for_job(&saved, &project, tmp.path())["game"].is_null());
        assert!(!paths::status("game", tmp.path().to_str().unwrap()).1);
        assert!(paths::status("game", first.to_str().unwrap()).1);
        assert!(!paths::status("build_dir", first.to_str().unwrap()).1);
    }

    #[test]
    fn bundled_kit_controls_reach_both_runners() {
        let project = json!({"game":"game.exe","build_dir":"builds folder","presentmon":"pm.exe","npi_exe":"npi.exe","wipe_shader_cache":true,"kit_profile":"series-x"});
        let code = kit_run_code(&json!(" av-a123-b456 ")).unwrap();
        assert_eq!(code, "AV-A123-B456");
        for invalid in ["AV-XXXX-XXXX", "AV-7K3Q-9M2P", "incomplete", "AV-1234-567!"] {
            assert!(kit_run_code(&json!(invalid)).is_err());
        }
        assert_eq!(queue_profile(&project, &json!({})), "series-x");
        assert_eq!(queue_profile(&project, &json!({"profile":"both"})), "both");
        assert_eq!(queue_profile(&json!({}), &json!({})), "both");
        let mut cmd = tokio::process::Command::new("powershell");
        apply_kit_settings(&mut cmd, &project, "series-x", &code);
        assert_eq!(
            cmd.as_std().get_args().collect::<Vec<_>>(),
            ["-Code", "AV-A123-B456"]
        );
        let env: std::collections::HashMap<_, _> = cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| (k.to_str().unwrap(), v.unwrap().to_str().unwrap()))
            .collect();
        for (key, value) in [
            ("BENCH_BUILD_DIR", "builds folder"),
            ("BENCH_GAME_EXE", "game.exe"),
            ("BENCH_PRESENTMON", "pm.exe"),
            ("BENCH_NPI_EXE", "npi.exe"),
            ("BENCH_PROFILE", "series-x"),
            ("BENCH_WIPE_SHADER_CACHE", "1"),
            ("BENCH_BLACK_CHECK_OFF", "0"),
        ] {
            assert_eq!(env[key], value);
        }
        for (kit, label) in [("kit3", "Alternate Kit"), ("kit4", "Standard Kit")] {
            let root = repo_assets().join(kit);
            let base = fs::read_to_string(root.join("Start-Bench.ps1")).unwrap();
            let patched =
                patch_start_bench_nvidia_heap_text(&apply_runtime_start_bench_patches(&base));
            assert!(patched.contains("$a.WipeShaderCache = $true"));
            assert_eq!(patched, patch_start_bench_nvidia_heap_text(&patched));
            let rules: Value =
                serde_json::from_slice(&fs::read(root.join("fair/switches.json")).unwrap())
                    .unwrap();
            let shown = bundled_fair_settings(label);
            for rule in rules["switches"].as_array().unwrap() {
                assert_eq!(shown[rule["name"].as_str().unwrap()], rule["value"]);
            }
            assert_eq!(shown["series-x"], rules["resolution"]["series-x"]);
        }
    }

    #[test]
    fn saved_state_requires_projects_and_queue_profile_prefers_row() {
        assert!(parse_saved_state(r#"{"projects":[null]}"#).is_none());
        assert!(parse_saved_state(r#"{"projects":[{"name":"Saved kit"}]}"#).is_some());
        assert_eq!(
            queue_profile(
                &json!({"profile":"series-s"}),
                &json!({"profile":"series-x"})
            ),
            "series-x"
        );
    }

    #[test]
    fn result_zip_requires_benchmark_data() {
        let dir = TestDir::new("result-validation");
        let path = dir.path().join("result.zip");
        for (name, valid) in [("readme.json", false), ("results_screen.json", true)] {
            let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, br#"{"results":{"Average FPS":60}}"#).unwrap();
            writer.finish().unwrap();
            assert_eq!(read_result_zip(&path).is_some(), valid);
        }
    }

    #[test]
    fn integrity_and_csv_handle_existing_pins_and_untrusted_labels() {
        let dir = TestDir::new("verify-pins");
        let path = dir.path().join("build.exe");
        fs::write(&path, "first").unwrap();
        let pin = json!(sha256_file(&path).to_uppercase());
        assert!(verify_pinned_executable(&pin, &path).is_ok());
        fs::write(&path, "changed").unwrap();
        assert!(verify_pinned_executable(&pin, &path).is_err());
        assert_eq!(csv_field(&json!("=1+1")), "\"'=1+1\"");
        assert_eq!(csv_field(&json!(-1)), "\"-1\"");
    }

    #[test]
    fn kit_manifest_and_trace_parsers_reject_invalid_input() {
        assert!(validate_kit_manifest(r#"{"version":1,"run":{"command":["{game}"]}}"#).is_ok());
        assert!(validate_kit_manifest(r#"{"version":2}"#).is_err());
        assert!(validate_kit_manifest(r#"{"version":1,"runs":[1]}"#).is_err());
        assert_eq!(
            trace_points("t,fps\n0,60\n1,NaN\n2,62", "t", "fps", 800),
            [[0.0, 60.0], [2.0, 62.0]]
        );
    }

    #[test]
    fn studio_packs_have_distinct_scenes_and_resolvable_ids() {
        let themes = studio_themes();
        assert_eq!(
            resolve_theme_id("pack:dora-moonrise", &themes),
            "dora-moonrise"
        );
        for (old, new) in [
            ("pack:luna-moonrise", "dora-moonrise"),
            ("Lunar Dark", "dora-dark"),
            ("lunar-studio", "dora-studio"),
        ] {
            assert_eq!(resolve_theme_id(old, &themes), new);
            assert!(themes.iter().any(|theme| theme["id"] == new));
        }
        let mut scenes = HashSet::new();
        assert_eq!(themes.len(), 9);
        for theme in &themes {
            let id = theme["id"].as_str().unwrap();
            assert_eq!(
                resolve_theme_id(theme["name"].as_str().unwrap(), &themes),
                id
            );
            assert!(theme["vars"]["--accent"].is_string());
            let scene = theme["backgroundImageData"].as_str().unwrap();
            assert!(scenes.insert(scene));
            assert!(repo_assets()
                .join("themes")
                .join(scene.strip_prefix("studio-art/").unwrap())
                .is_file());
        }
    }

    #[test]
    fn build_history_uses_only_the_active_kits_build_logs() {
        let dir = TestDir::new("build-history");
        let project = json!({"root": dir.path()});
        assert!(build_history(&project).is_empty());
        let logs = dir.path().join("studio-logs");
        fs::create_dir_all(logs.join("folder-build.log")).unwrap();
        fs::write(logs.join("01-run.log"), "").unwrap();
        assert!(build_history(&project).is_empty());
        fs::write(logs.join("01-build.log"), "").unwrap();
        fs::write(logs.join("02-build.log"), "").unwrap();
        assert_eq!(build_history(&project), ["02-build.log", "01-build.log"]);
    }

    #[test]
    fn theme_art_is_local_and_missing_images_fall_back() {
        let dir = TestDir::new("theme-assets");
        let base = dir.path().join("pack");
        fs::create_dir_all(base.join("icons")).unwrap();
        fs::write(base.join("icons/home.png"), b"icon").unwrap();
        fs::write(dir.path().join("other.png"), b"other").unwrap();
        let mut theme = json!({"assets": {
            "home": "icons/home.png", "outside": "../other.png", "missing": "gone.png",
            "absolute": base.join("icons/home.png"), "invalid": 3
        }});
        resolve_pack_assets(&mut theme, &base);
        assert_eq!(
            theme["assets"],
            json!({"home": "data:image/png;base64,aWNvbg=="})
        );
    }

    #[test]
    fn result_kit_uses_the_runner_stamp_instead_of_screen_presence() {
        let mut data = ResultZip {
            screen: json!({"results":{"Average FPS":60}}),
            ..Default::default()
        };
        for (stamp, expected) in [
            ("2026-12-19-fair-kit4", "Standard Kit"),
            ("2026-12-12-fair-gpu", "Alternate Kit"),
            ("", "Unknown kit"),
        ] {
            data.run_info = json!({"kit":stamp});
            let entry = result_run_entry("test", Path::new("result.zip"), &data, &Value::Null);
            assert_eq!(entry["kit"], expected);
        }
    }

    #[test]
    fn kit4_receipts_and_zip_folder_follow_the_working_kit() {
        let tmp = TestDir::new("kit4-gate");
        let dir = tmp.path().join("results/latest");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("gate_receipt.json"), br#"{"overall":"PASS"}"#).unwrap();
        let mut project = json!({"root":tmp.path(),"test_kit":"standard"});
        assert_eq!(latest_live_gate(&project)["overall"], "PASS");
        assert_eq!(active_zips_dir(&project), Some(tmp.path().join("zips")));
        project["test_kit"] = json!("kit3");
        assert_eq!(
            active_zips_dir(&project),
            Some(app_data_dir().join("kits/kit3/zips"))
        );
    }

    #[test]
    fn stale_stop_is_archived_without_disturbing_results() {
        let tmp = TestDir::new("stale-stop");
        let root = tmp.path();
        fs::create_dir(root.join("results")).unwrap();
        fs::write(root.join("results/done.txt"), "previous").unwrap();
        fs::write(root.join("STOP"), "disk guard").unwrap();
        let archived = archive_previous_stop(root).unwrap().unwrap();
        assert_eq!(fs::read_to_string(archived).unwrap(), "disk guard");
        assert!(!root.join("STOP").exists());
        assert!(archive_previous_stop(root).unwrap().is_none());
        assert_eq!(
            fs::read_to_string(root.join("results/done.txt")).unwrap(),
            "previous"
        );
        fs::create_dir(root.join("STOP")).unwrap();
        assert!(archive_previous_stop(root).is_err());
        assert!(root.join("STOP").is_dir());
    }

    #[test]
    fn bundled_zips_match_their_kit_folders() {
        for (zip_name, prefix, kit) in [
            (
                "activity-bench-kit.zip",
                "activity-bench-kit/",
                STANDARD_KIT_DIR,
            ),
            ("kit3.zip", "kit3/", ALTERNATE_KIT_DIR),
        ] {
            let mut archive =
                zip::ZipArchive::new(fs::File::open(repo_assets().join(zip_name)).unwrap())
                    .unwrap();
            let kit_root = repo_assets().join(kit);
            let mut on_disk = 0;
            for entry in walkdir::WalkDir::new(&kit_root) {
                let entry = entry.unwrap();
                if !entry.file_type().is_file() || entry.file_name() == ".gitignore" {
                    continue;
                }
                on_disk += 1;
                let rel = entry
                    .path()
                    .strip_prefix(&kit_root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let mut zipped = Vec::new();
                archive
                    .by_name(&format!("{}{}", prefix, rel))
                    .unwrap_or_else(|_| panic!("{} lacks {}", zip_name, rel))
                    .read_to_end(&mut zipped)
                    .unwrap();
                assert_eq!(
                    zipped,
                    fs::read(entry.path()).unwrap(),
                    "{} differs from {}/{}",
                    zip_name,
                    kit,
                    rel
                );
            }
            assert_eq!(archive.len(), on_disk, "{} has extra entries", zip_name);
        }
    }

    #[test]
    fn bench_loop_start_time_is_set_before_it_is_read() {
        for kit in [STANDARD_KIT_DIR, ALTERNATE_KIT_DIR] {
            let script = repo_assets().join(kit).join("scripts").join("bench.ps1");
            let source = fs::read_to_string(script).unwrap();
            let first = source.lines().find(|l| l.contains("$loopStart")).unwrap();
            assert!(first.starts_with("$loopStart = Get-Date"), "{}: {}", kit, first);
        }
    }

    #[test]
    fn ported_kit4_setup_accepts_the_default_work_folder() {
        let source =
            fs::read_to_string(repo_assets().join("kit4").join("scripts").join("setup.ps1"))
                .unwrap();
        assert!(source.contains("Press Enter to use $BuildsDir, or type another folder"));
        let ported = port_setup_script(&source).unwrap();
        let read_line = ported
            .lines()
            .find(|l| l.starts_with("function Read-Line("))
            .unwrap();
        assert!(
            read_line.contains(
                r#"if ($p -match "Press Enter to use .+, or type another folder") { return "" }"#
            ),
            "{}",
            read_line
        );
        assert!(read_line.contains("throw \"Setup needs attention: $p."));
    }

    #[test]
    fn kit4_next_to_the_exe_is_used_in_place() {
        let tmp = TestDir::new("kit4-in-place");
        let release = tmp.path().join("Dora Bench");
        assert!(standard_kit_in(&release).is_none());
        let kit = release.join("kit4");
        fs::create_dir_all(kit.join("scripts")).unwrap();
        fs::write(kit.join("Start-Bench.ps1"), "# kit 4\n").unwrap();
        fs::write(kit.join("scripts").join("setup.ps1"), "# setup\n").unwrap();
        assert_eq!(standard_kit_in(&release), Some(kit.clone()));

        // The exe folder is the assets root and the kit root at once: the sync is a no-op.
        sync_standard_kit_from_assets(&release, &kit).unwrap();
        assert_eq!(
            fs::read_to_string(kit.join("scripts").join("setup.ps1")).unwrap(),
            "# setup\n"
        );

        let message = standard_setup_missing_message(Path::new(""), None, &[]);
        assert!(message.contains("kit4 folder next to the Dora Bench exe"));
    }

    #[test]
    fn missing_standard_kit_folder_is_recreated_from_kit4() {
        let tmp = TestDir::new("missing-kit-root");
        let kits_base = tmp.path().join("kits");
        let root = kits_base.join("2541b490fa3e4d5094092dd190fcc8d5");
        assert!(!root.exists());
        assert!(ensure_standard_kit_root_in(&root, &repo_assets(), &kits_base).unwrap());
        for rel in [
            "Start-Bench.ps1",
            "scripts/setup.ps1",
            "scripts/run_bench.ps1",
            "scripts/memguard.ps1",
            "queue.txt",
            "builds/catalog.txt",
        ] {
            assert!(root.join(rel).is_file(), "missing {}", rel);
        }
        assert_eq!(
            fs::read(root.join("scripts/setup.ps1")).unwrap(),
            fs::read(
                repo_assets()
                    .join(STANDARD_KIT_DIR)
                    .join("scripts/setup.ps1")
            )
            .unwrap()
        );
        // An existing folder is left to the normal sync.
        assert!(!ensure_standard_kit_root_in(&root, &repo_assets(), &kits_base).unwrap());
        // A catalog can be created before the first build. It is not a complete kit.
        let partial = kits_base.join("kit4");
        fs::create_dir_all(partial.join("builds")).unwrap();
        fs::write(partial.join("queue.txt"), "keep").unwrap();
        assert!(ensure_standard_kit_root_in(&partial, &repo_assets(), &kits_base).unwrap());
        assert!(partial.join("Start-Bench.ps1").is_file());
        assert_eq!(
            fs::read_to_string(partial.join("queue.txt")).unwrap(),
            "keep"
        );
        // A missing folder outside Dora's kits folder (a linked kit) is never created.
        let linked = tmp.path().join("elsewhere").join("my-kit");
        assert!(!ensure_standard_kit_root_in(&linked, &repo_assets(), &kits_base).unwrap());
        assert!(!linked.exists());
        assert!(!ensure_standard_kit_root_in(Path::new(""), &repo_assets(), &kits_base).unwrap());
    }

    #[test]
    fn standard_kit_sync_takes_kit4_but_keeps_run_and_build_files() {
        let tmp = TestDir::new("standard-sync");
        let src = tmp.path().join("kit4");
        let dst = tmp.path().join("installed");
        for dir in [
            "scripts",
            "builds/_auto",
            "builds/shadder",
            "saves/prologue/v6",
            "saves/city/v1",
            "results",
        ] {
            fs::create_dir_all(src.join(dir)).unwrap();
        }
        fs::write(src.join("Start-Bench.ps1"), "kit4 runner").unwrap();
        fs::write(src.join("scripts/memguard.ps1"), "watchdog").unwrap();
        fs::write(src.join("builds/catalog.txt"), "kit4 catalog").unwrap();
        fs::write(src.join("builds/_auto/larp-env.ps1"), "kit4 auto").unwrap();
        fs::write(src.join("builds/shadder/play.ps1"), "kit4 shadder").unwrap();
        fs::write(src.join("saves/prologue/v6/0"), "kit4 save").unwrap();
        fs::write(src.join("saves/city/v1/0"), "bundled city").unwrap();
        fs::write(src.join("queue.txt"), "bundled queue").unwrap();
        fs::write(src.join("results/x.json"), "bundled result").unwrap();

        for dir in [
            "scripts",
            "builds/dagorhir",
            "builds/shadder",
            "saves/prologue/v133",
            "saves/city/v9",
            "results",
        ] {
            fs::create_dir_all(dst.join(dir)).unwrap();
        }
        fs::write(dst.join("Start-Bench.ps1"), "kit3 runner").unwrap();
        fs::write(dst.join("queue.txt"), "my queue").unwrap();
        fs::write(dst.join("builds/dagorhir/play.ps1"), "my build").unwrap();
        fs::write(dst.join("builds/shadder/play.ps1"), "my shadder").unwrap();
        fs::write(dst.join("saves/prologue/v133/0"), "old save").unwrap();
        fs::write(dst.join("saves/city/v9/0"), "my city").unwrap();
        fs::write(dst.join("results/run.json"), "my result").unwrap();

        sync_standard_kit_tree(&src, &dst).unwrap();

        let read = |rel: &str| fs::read_to_string(dst.join(rel)).unwrap();
        assert_eq!(read("Start-Bench.ps1"), "kit4 runner");
        assert_eq!(read("scripts/memguard.ps1"), "watchdog");
        assert_eq!(read("builds/catalog.txt"), "kit4 catalog");
        assert_eq!(read("builds/_auto/larp-env.ps1"), "kit4 auto");
        assert_eq!(
            read("queue.txt"),
            "my queue",
            "an existing queue.txt is kept"
        );
        assert_eq!(
            read("builds/dagorhir/play.ps1"),
            "my build",
            "per-build files are kept"
        );
        assert_eq!(
            read("builds/shadder/play.ps1"),
            "my shadder",
            "per-build files are kept"
        );
        assert_eq!(read("results/run.json"), "my result");
        assert!(
            !dst.join("results/x.json").exists(),
            "results are never synced"
        );
        assert_eq!(read("saves/prologue/v6/0"), "kit4 save");
        assert!(
            !dst.join("saves/prologue/v133").exists(),
            "old save versions are removed"
        );
        assert_eq!(
            read("saves/city/v9/0"),
            "my city",
            "other save folders are only filled in"
        );
        assert_eq!(read("saves/city/v1/0"), "bundled city");

        // A second sync with matching saves leaves them alone.
        let stamp = fs::metadata(dst.join("saves/prologue/v6/0"))
            .unwrap()
            .modified()
            .unwrap();
        sync_standard_kit_tree(&src, &dst).unwrap();
        assert_eq!(
            fs::metadata(dst.join("saves/prologue/v6/0"))
                .unwrap()
                .modified()
                .unwrap(),
            stamp
        );
    }

    #[test]
    fn dora_memory_guard_steps_aside_for_a_kit_watchdog() {
        let tmp = TestDir::new("kit-watchdog");
        let kit = tmp.path().join("kit");
        fs::create_dir_all(kit.join("scripts")).unwrap();
        fs::create_dir_all(kit.join("fair")).unwrap();
        assert!(!kit_has_memory_watchdog(&kit));
        fs::write(kit.join("scripts").join("memguard.ps1"), "# watchdog").unwrap();
        assert!(
            !kit_has_memory_watchdog(&kit),
            "the watchdog needs its limits file too"
        );
        fs::write(kit.join("fair").join("memory.json"), "{}").unwrap();
        assert!(kit_has_memory_watchdog(&kit));
        assert!(
            kit_has_memory_watchdog(&repo_assets().join(STANDARD_KIT_DIR)),
            "kit 4 brings its own watchdog"
        );
        assert!(
            !kit_has_memory_watchdog(&repo_assets().join(ALTERNATE_KIT_DIR)),
            "kit 3 has none, so Dora's guard runs"
        );
    }

    #[test]
    fn gui_launcher_is_refused_and_engine_exe_passes() {
        let dir = std::env::temp_dir().join(format!("dora-launcher-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test dir");
        let launcher = dir.join("Game-Launcher.exe");
        let engine = dir.join("game.exe");
        fs::write(&launcher, b"x").unwrap();
        fs::write(&engine, b"x").unwrap();
        let err = refuse_gui_launcher(&launcher.to_string_lossy()).unwrap_err();
        assert!(
            err.contains("GUI launcher") && err.contains("game.exe"),
            "{}",
            err
        );
        assert!(refuse_gui_launcher(&engine.to_string_lossy()).is_ok());
        assert_eq!(
            bench_game_names(&engine.to_string_lossy(), "GAME.EXE"),
            vec!["game.exe".to_string()]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recorded_hw_rows_come_from_the_zip_only() {
        let mut data = ResultZip::default();
        data.hw_meta = json!({"gpu_power_limit_w": 250.0, "gpu_power_enforced_w": 250.0,
            "gpu_power_default_w": 250.0, "gpu_power_max_w": 275.0,
            "system_manufacturer": "Maker", "system_model": "Board"});
        let screen = summary_results_screen(&data, "demo_run", "");
        let spec = &screen["systemSpecification"];
        assert_eq!(spec["GPU Power Limit"], "250 W (default 250, max 275)");
        assert_eq!(spec["System Manufacturer"], "Maker");
        assert_eq!(spec["System Model"], "Board");
        let empty = summary_results_screen(&ResultZip::default(), "demo_run", "");
        assert!(empty["systemSpecification"]
            .get("GPU Power Limit")
            .is_none());
    }

    /// A Standard Kit style result ZIP: `passes` is an id-keyed map, the pass JSON summaries carry
    /// only null FPS, and the real PresentMon numbers live in `metrics_pass*.json`.
    fn write_fairbench_style_zip(path: &Path, with_screen: bool) {
        let row = |n: i64, name: &str| {
            json!({
                "pass": n, "name": name, "status": "COMPLETED", "reachedWorld": true,
                "consoleValuesHeld": true, "elapsedSec": 120.0, "reason": "completed",
            })
            .to_string()
        };
        let run_summary = json!({
            "runId": "fairbench_x_v1_series-s_20261218_125526",
            "startedUtc": "2026-12-18T05:55:26Z", "finishedUtc": "2026-12-18T06:18:51Z",
            "overallStatus": "COMPLETED",
            "passes": {
                "pass0_prologue": serde_json::from_str::<Value>(&row(0, "pass0_prologue")).unwrap(),
                "pass1_save1": serde_json::from_str::<Value>(&row(1, "pass1_save1")).unwrap(),
                "pass2_save2": serde_json::from_str::<Value>(&row(2, "pass2_save2")).unwrap(),
            },
        })
        .to_string();
        let metrics = |name: &str, fps: f64, p99: f64| {
            json!({
                "pass": name, "generatedUtc": "2026-12-18T06:10:00Z",
                "presentmon": {"present": true, "totalRows": 3600, "validFrames": 3600,
                    "applicationFrames": 3600, "avgFps": fps, "p99Ms": p99, "low1Fps": fps * 0.6,
                    "low01Fps": fps * 0.4, "avgMs": 1000.0 / fps},
            })
            .to_string()
        };
        // The pass summary the kit writes for reachability and memory: no FPS numbers at all.
        let pass_json = json!({
            "tag": "prologue", "reached_world": true, "crashed": false, "exit_code": 0,
            "avg_fps": null, "frametime_avg_fps": null, "p99_ms": null, "ram_ws_peak_mb": 11587,
            "frame_times": {"avg_fps": null, "p99_ms": null},
        })
        .to_string();
        let mut entries = vec![
            ("run_summary.json", run_summary),
            ("metrics_pass0.json", metrics("pass0_prologue", 58.0, 18.2)),
            ("metrics_pass1.json", metrics("pass1_save1", 62.0, 16.9)),
            ("metrics_pass2.json", metrics("pass2_save2", 60.0, 17.5)),
            ("prologue.json", pass_json),
        ];
        if with_screen {
            entries.push(("results_screen.json", json!({
                "schema": "fairbench_results_screen_v1", "generatedUtc": "2026-12-18T06:18:51Z",
                "results": {"Average FPS": null, "Min FPS": null, "Max FPS": null, "1% Low FPS": null,
                    "0.1% Low FPS": null, "Time": 391.0, "Number of Frames": 0, "Per-Pass Breakdown": []},
                "systemSpecification": {}, "settings": {}, "integrityGateStrip": {},
            }).to_string()));
        }
        write_test_zip(path, &entries);
    }

    #[test]
    fn result_zip_uses_presentmon_metrics_when_summaries_lack_fps() {
        let tmp = TestDir::new("metrics-empty-screen");
        // With a results screen whose numbers are all null: the screen keeps its identity but the
        // PresentMon metrics fill the missing values, so the run is not shown as empty.
        let zip_path = tmp.path().join("fairbench_style.zip");
        write_fairbench_style_zip(&zip_path, true);
        let results = results_data(&json!({"imports": [zip_path.to_string_lossy()]}));
        let run = &results["runs"][0];
        assert_eq!(run["hasScreen"], json!(true));
        assert_eq!(run["status"], json!("Completed"));
        assert_eq!(
            run["avgFps"],
            json!(60.0),
            "metrics avg FPS must fill the null screen value"
        );
        assert_eq!(
            run["low1Fps"],
            json!(34.8),
            "metrics 1% low must fill the null screen value"
        );
        assert_eq!(
            run["frameTimeMs"],
            json!(18.2),
            "worst metrics p99 is the frame time"
        );
        let rows = run["screen"]["results"]["Per-Pass Breakdown"]
            .as_array()
            .expect("breakdown rows");
        let shown: Vec<String> = rows
            .iter()
            .map(|row| format!("{}:{}", row["pass"].as_str().unwrap_or("?"), row["avgFps"]))
            .collect();
        assert_eq!(
            shown,
            vec![
                "pass0_prologue:58.0",
                "pass1_save1:62.0",
                "pass2_save2:60.0"
            ],
            "empty screen breakdown must be replaced by the real per-pass metrics"
        );

        // Without a results screen at all: the synthesized screen carries the metrics numbers.
        let bare_path = tmp.path().join("fairbench_style_bare.zip");
        write_fairbench_style_zip(&bare_path, false);
        let bare = results_data(&json!({"imports": [bare_path.to_string_lossy()]}));
        let bare_run = &bare["runs"][0];
        assert_eq!(bare_run["hasScreen"], json!(false));
        assert_eq!(
            bare_run["avgFps"],
            json!(60.0),
            "synthesized screen must use metrics FPS"
        );
        let ids: Vec<&str> = bare_run["screen"]["results"]["Per-Pass Breakdown"]
            .as_array()
            .expect("breakdown")
            .iter()
            .map(|row| row["pass"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec!["pass0_prologue", "pass1_save1", "pass2_save2"],
            "object-shaped run_summary passes set the order"
        );
        assert_eq!(
            bare["history"][0]["capture"],
            json!(60.0),
            "history capture uses the last pass metrics"
        );
        assert_eq!(
            bare["history"][0]["p99"],
            json!(17.5),
            "history p99 uses the last pass metrics"
        );
    }

    #[test]
    fn results_folder_import_parses_and_unreadable_import_warns() {
        let tmp = TestDir::new("results-folder");
        let dir = tmp.path();

        // A results folder import (no ZIP) parses its JSON files like a ZIP would.
        let folder = dir.join("telemetry-run-ss");
        fs::create_dir_all(&folder).expect("create results folder");
        fs::write(folder.join("run_summary.json"), json!({
            "overallStatus": "COMPLETED",
            "passes": [{"pass": "prologue", "reachedWorld": true, "crashed": false, "avgFps": 55.0}],
        }).to_string()).expect("write run summary");
        fs::write(
            folder.join("prologue.json"),
            json!({
                "reached_world": true, "crashed": false, "avg_fps": 55.0,
                "total_frames": 600, "world_seconds": 10.0,
            })
            .to_string(),
        )
        .expect("write pass summary");
        let results = results_data(&json!({"imports": [folder.to_string_lossy()]}));
        let run = &results["runs"][0];
        assert_eq!(
            results["runs"].as_array().map(|a| a.len()),
            Some(1),
            "folder import must not be skipped"
        );
        assert_eq!(run["hasSummary"], json!(true));
        assert_eq!(run["avgFps"], json!(55.0));
        assert_eq!(run["screen"]["results"]["Average FPS"], json!(55.0));

        // A folder with nothing readable still shows up as a visible warning entry.
        let empty = dir.join("empty-results");
        fs::create_dir_all(&empty).expect("create empty folder");
        let mixed = json!({"imports": [folder.to_string_lossy(), empty.to_string_lossy()]});
        let mixed_results = results_data(&mixed);
        let runs = mixed_results["runs"].as_array().expect("runs");
        assert_eq!(
            runs.len(),
            2,
            "unreadable folder must appear instead of vanishing"
        );
        assert_eq!(runs[1]["hasSummary"], json!(false));
        assert_eq!(runs[1]["status"], json!("No summary"));
        assert_eq!(runs[1]["screen"], json!({}));

        // A missing import path is listed with an explicit missing status.
        let gone = dir.join("gone-results");
        let missing = results_data(&json!({"imports": [gone.to_string_lossy()]}));
        assert_eq!(
            missing["runs"][0]["status"],
            json!("Results folder missing")
        );
        assert_eq!(missing["runs"][0]["zip_path"], json!(""));
    }

    #[test]
    fn standard_write_preflight_probes_and_blocks() {
        let tmp = TestDir::new("write-preflight");
        let dir = tmp.path();

        // A writable kit folder passes; a missing leaf is probed on its existing parent.
        let results = dir.join("results");
        fs::create_dir_all(&results).expect("create results folder");
        assert!(check_folders_writable(&[("the results folder", results.clone())]).is_ok());
        let fresh = results.join("run-name");
        assert!(check_folders_writable(&[("the results folder", fresh)]).is_ok());

        // A path whose deepest existing ancestor is a file cannot receive writes.
        let blocker = dir.join("blocker.txt");
        fs::write(&blocker, "x").expect("write blocker file");
        let blocked = blocker.join("build-name");
        let err = check_folders_writable(&[("the build's folder in the kit", blocked)])
            .expect_err("a file ancestor must block the probe");
        assert!(
            err.contains("STOP:"),
            "the message must mirror the kit's stop text: {}",
            err
        );
        assert!(
            err.contains("the build's folder in the kit"),
            "the message must name what was needed: {}",
            err
        );

        // Every probe is cleaned up: no probe files left behind.
        let leftovers: Vec<_> = fs::read_dir(&results)
            .expect("read results folder")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.contains("dora_write_probe"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "probe files must be removed, found {:?}",
            leftovers
        );
    }

    #[test]
    #[cfg(windows)]
    fn permission_denied_probe_yields_repairable_block() {
        use std::process::Command as TestCommand;
        let tmp = TestDir::new("write-preflight-perm-denied");
        let locked = tmp.path().join("results");
        fs::create_dir_all(&locked).expect("create locked results folder");

        // Deny Everyone the right to create files in the folder. A non-elevated test can
        // do this because it owns the folder, and it reproduces the os error 5 probe
        // failure a results folder left behind by an elevated run produces.
        let deny = TestCommand::new("icacls")
            .arg(&locked)
            .args(["/deny", "*S-1-1-0:(OI)(CI)(S,WD,AD,WA)"])
            .output()
            .expect("run icacls deny");
        assert!(
            deny.status.success(),
            "icacls deny failed: {}",
            String::from_utf8_lossy(&deny.stderr)
        );

        let blocked = check_folders_writable_detailed(&[("the results folder", locked.clone())])
            .expect_err("a write-denied folder must block the probe");
        assert_eq!(blocked.len(), 1, "one blocked folder expected");
        assert!(
            blocked[0].permission_denied,
            "Access is denied must be flagged as repairable: {}",
            blocked[0].message
        );
        assert_eq!(
            blocked[0].path, locked,
            "the blocked folder must carry the probed path for the repair action"
        );

        let message = blocked_stop_message(&blocked);
        assert!(
            message.contains("STOP:"),
            "the message must mirror the kit's stop text: {}",
            message
        );
        assert!(
            message.contains("Fix Permissions (Admin)"),
            "the message must offer the repair action: {}",
            message
        );
        assert!(
            message.contains("Access is denied"),
            "the message must keep the OS error text: {}",
            message
        );

        // Cleanup: drop the deny ACE so the temp folder can be removed again.
        let _ = TestCommand::new("icacls")
            .arg(&locked)
            .args(["/remove:d", "*S-1-1-0"])
            .output();
        let _ = fs::remove_dir_all(tmp.path());
    }

    #[test]
    fn elevated_repair_takes_ownership_without_admin_group_and_grants_the_user() {
        let paths = vec![PathBuf::from(r"C:\kit\results")];
        let script = elevated_repair_script(&paths, Some(r"DESKTOP\tester"));
        assert!(
            script.contains("takeown /F $p /R /D Y"),
            "takeown must run without /A: {}",
            script
        );
        assert!(
            !script.contains("/R /A"),
            "the Administrators group must not take ownership: {}",
            script
        );
        assert!(
            script.contains(r"icacls $p /grant 'DESKTOP\tester:(OI)(CI)F' /T /C /Q"),
            "the interactive user must get an explicit grant: {}",
            script
        );
        assert!(
            !script.contains("/reset"),
            "a plain inherited-ACL reset must not be used when the account is known: {}",
            script
        );

        // Without an account (no USERNAME env), the script falls back to the old reset.
        let fallback = elevated_repair_script(&paths, None);
        assert!(
            fallback.contains("icacls $p /reset /T /C /Q"),
            "fallback: {}",
            fallback
        );
        assert!(
            fallback.contains("takeown /F $p /R /D Y"),
            "fallback takeown: {}",
            fallback
        );

        // An account with an apostrophe must stay a valid single-quoted PowerShell string.
        let odd = elevated_repair_script(&paths, Some("O'BRIEN\\user"));
        assert!(
            odd.contains("icacls $p /grant 'O''BRIEN\\user:(OI)(CI)F' /T /C /Q"),
            "escaped account: {}",
            odd
        );
    }

    #[test]
    fn non_elevated_reset_script_skips_admin_group_and_grants_the_user() {
        let paths = vec![std::env::temp_dir()];
        let script = reset_kit_permissions_script(&paths, Some(r"DESKTOP\tester"));
        assert!(
            script.contains("takeown /F $p /R /D Y"),
            "takeown must run without /A: {}",
            script
        );
        assert!(
            !script.contains("/R /A"),
            "the Administrators group must not take ownership: {}",
            script
        );
        assert!(
            script.contains(r"icacls $p /grant 'DESKTOP\tester:(OI)(CI)F' /T /C /Q"),
            "the interactive user must get an explicit grant: {}",
            script
        );
        assert!(
            !script.contains("/reset"),
            "a plain inherited-ACL reset must not be used when the account is known: {}",
            script
        );

        // Without an account (no USERNAME env), the script falls back to the old reset.
        let fallback = reset_kit_permissions_script(&paths, None);
        assert!(
            fallback.contains("icacls $p /reset /T /C /Q"),
            "fallback: {}",
            fallback
        );
        assert!(
            fallback.contains("takeown /F $p /R /D Y"),
            "fallback takeown: {}",
            fallback
        );
    }

    #[test]
    fn results_fallback_root_is_stable_per_kit_and_user_owned() {
        let kits = std::env::temp_dir()
            .join("bench-studio-fallback-test")
            .join("kits");
        let a = results_fallback_root(&kits.join("kit3"));
        let b = results_fallback_root(&kits.join("2541b490"));
        assert_eq!(
            results_fallback_root(&kits.join("kit3")),
            a,
            "the same kit root must always map to the same fallback folder"
        );
        assert_ne!(a, b, "two kits must not share a fallback results folder");
        assert!(
            a.is_absolute()
                && a.parent()
                    .unwrap()
                    .ends_with(Path::new("DoraBench").join("results")),
            "the fallback must live under the user-owned DoraBench results root: {}",
            a.display()
        );
        assert!(
            a.to_string_lossy().contains("kit3") || a.to_string_lossy().contains("kit3-"),
            "the kit name should appear in the fallback folder: {}",
            a.display()
        );
    }

    #[test]
    fn persisted_results_fallback_reads_only_existing_dirs() {
        let tmp = TestDir::new("results-fallback-persisted");
        let dir = tmp.path().join("fallback");
        fs::create_dir_all(&dir).unwrap();
        let project = json!({"results_fallback_dir": dir.to_string_lossy().to_string()});
        assert_eq!(persisted_results_fallback(&project), Some(dir.clone()));
        assert_eq!(persisted_results_fallback(&json!({})), None);
        assert_eq!(
            persisted_results_fallback(
                &json!({"results_fallback_dir": tmp.path().join("missing").to_string_lossy().to_string()})
            ),
            None
        );
    }

    #[test]
    fn resolve_results_root_uses_the_kit_results_folder_when_writable() {
        let tmp = TestDir::new("results-root-ok");
        let kit = tmp.path().join("kit");
        fs::create_dir_all(kit.join("results")).unwrap();
        let (root, notes) = resolve_results_root(&kit, &json!({}));
        assert!(
            matches!(root, ResultsRoot::Default),
            "a writable results folder must be used as-is"
        );
        assert!(notes.is_empty(), "no notes expected: {:?}", notes);
    }

    #[test]
    fn results_dir_patches_cover_all_writes_and_are_idempotent() {
        // run_bench.ps1
        let run_bench = "$out = Join-Path $Kit \"results\\$Name\"\n";
        let patched = patch_run_bench_results_dir_text(run_bench);
        assert!(patched.contains("if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR } else { Join-Path $Kit 'results' }"), "run_bench patch: {}", patched);
        assert!(
            patched.contains("$out = Join-Path $resultsRoot $Name"),
            "run_bench patch: {}",
            patched
        );
        assert_eq!(
            patch_run_bench_results_dir_text(&patched),
            patched,
            "run_bench patch must be idempotent"
        );

        // Start-Bench.ps1
        let start_bench = "New-Item -ItemType Directory -Force \"$dir\\results\", \"$dir\\zips\", \"$dir\\gamelogs\" | Out-Null\n\
            ConvertTo-Json | Set-Content \"$dir\\results\\run-info.json\" -Encoding ascii\n\
            if (Test-Path \"$dir\\STOP\") { Write-Output (\"FAIRBENCH_CANCELLED=\" + (Join-Path $dir 'results')); break }\n\
            $done = @(Get-Content \"$dir\\results\\done.txt\" -ErrorAction SilentlyContinue)\n\
            & \"$dir\\scripts\\run_bench.ps1\" @a *>&1 | Tee-Object -FilePath \"$dir\\results\\$($next.Name).log\"\n\
            Add-Content \"$dir\\results\\done.txt\" $next.Name\n\
            & \"$dir\\scripts\\pack_run.ps1\" -Name $next.Name *>&1 | Tee-Object -FilePath \"$dir\\results\\$($next.Name).log\" -Append\n";
        let patched_start = patch_start_bench_results_dir_text(start_bench);
        assert!(patched_start.contains("if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR } else { Join-Path $dir 'results' }"), "Start-Bench patch: {}", patched_start);
        assert!(
            !patched_start.contains("$dir\\results"),
            "every results write must move to $resultsDir: {}",
            patched_start
        );
        assert!(
            patched_start.contains("$resultsDir\\run-info.json")
                && patched_start.contains("$resultsDir\\done.txt")
                && patched_start.contains("$resultsDir\\$($next.Name).log"),
            "Start-Bench patch: {}",
            patched_start
        );
        assert_eq!(
            patch_start_bench_results_dir_text(&patched_start),
            patched_start,
            "Start-Bench patch must be idempotent"
        );

        // pack_run.ps1
        let pack_run = "$run = \"$o\\results\\$Name\"\n\
            if (Test-Path \"$o\\results\\$Name.log\") { $from = (Get-Item \"$o\\results\\$Name.log\").CreationTime.AddSeconds(20) }\n\
            if (Test-Path \"$o\\results\\pc-info.json\") { Write-PackScrubbed \"$o\\results\\pc-info.json\" \"$tmp\\pc-info.json\" }\n\
            if (Test-Path \"$o\\results\\run-info.json\") { Write-PackScrubbed \"$o\\results\\run-info.json\" \"$tmp\\run-info.json\" }\n";
        let patched_pack = patch_pack_run_results_dir_text(pack_run);
        assert!(
            patched_pack.contains(
                "if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR } else { \"$o\\results\" }"
            ),
            "pack patch: {}",
            patched_pack
        );
        assert!(
            patched_pack.contains("$run = Join-Path $resultsRoot $Name"),
            "pack patch: {}",
            patched_pack
        );
        assert!(
            !patched_pack.contains("$o\\results\\"),
            "every pack read must move to $resultsRoot: {}",
            patched_pack
        );
        assert_eq!(
            patch_pack_run_results_dir_text(&patched_pack),
            patched_pack,
            "pack patch must be idempotent"
        );
    }

    #[test]
    fn refresh_stale_kit_scripts_replaces_only_pre_marker_scripts_with_backup() {
        let tmp = TestDir::new("kit-refresh");
        let assets = tmp.path().join("assets");
        let root = tmp.path().join("kit");
        fs::create_dir_all(assets.join("kit3").join("scripts")).unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();
        let new_setup = "# current multi-family scanner\nif ($pkg -in 'larp','victory') {}\n# Any other build (12 Dec)\n";
        let new_run = "$resultsRoot = if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR }\n";
        fs::write(
            assets.join("kit3").join("scripts").join("setup.ps1"),
            new_setup,
        )
        .unwrap();
        fs::write(
            assets.join("kit3").join("scripts").join("run_bench.ps1"),
            new_run,
        )
        .unwrap();
        // An old victory-only scanner setup.ps1 and an already-current run_bench.ps1.
        let old_setup =
            "if ($pkg -ne 'victory') { throw 'no VIctory-family program found in its source' }\n";
        fs::write(root.join("scripts").join("setup.ps1"), old_setup).unwrap();
        fs::write(root.join("scripts").join("run_bench.ps1"), new_run).unwrap();

        refresh_stale_kit_scripts(&root, Some(&assets), ALTERNATE_KIT_DIR);

        assert_eq!(
            fs::read_to_string(root.join("scripts").join("setup.ps1")).unwrap(),
            new_setup,
            "an outdated setup.ps1 must be replaced by the bundled one"
        );
        assert_eq!(
            fs::read_to_string(root.join("scripts").join("run_bench.ps1")).unwrap(),
            new_run,
            "a script that already carries the current marker must be left alone"
        );
        let backup_names = |dir: &Path| -> Vec<String> {
            fs::read_dir(dir)
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .filter(|name| name.starts_with("setup.ps1.bak-"))
                .collect()
        };
        let backups = backup_names(&root.join("scripts"));
        assert_eq!(backups.len(), 1, "exactly one backup: {:?}", backups);
        assert_eq!(
            fs::read_to_string(root.join("scripts").join(backups[0].as_str())).unwrap(),
            old_setup,
            "the backup must hold the replaced old script"
        );

        // A second refresh is a no-op: the refreshed setup now carries the marker.
        refresh_stale_kit_scripts(&root, Some(&assets), ALTERNATE_KIT_DIR);
        assert_eq!(
            fs::read_to_string(root.join("scripts").join("setup.ps1")).unwrap(),
            new_setup
        );
        assert_eq!(
            backup_names(&root.join("scripts")).len(),
            1,
            "no extra backups without a new refresh"
        );
    }

    #[test]
    fn refresh_stale_kit_scripts_writes_missing_scripts_only_into_existing_kit() {
        let tmp = TestDir::new("kit-refresh-missing");
        let assets = tmp.path().join("assets");
        fs::create_dir_all(assets.join("kit3").join("scripts")).unwrap();
        fs::write(
            assets.join("kit3").join("scripts").join("setup.ps1"),
            "# Any other build\n",
        )
        .unwrap();
        fs::write(
            assets.join("kit3").join("scripts").join("run_bench.ps1"),
            "# BENCH_RESULTS_DIR\n",
        )
        .unwrap();

        // Kit folder exists but has no scripts folder yet: both scripts are written.
        let root = tmp.path().join("kit");
        fs::create_dir_all(&root).unwrap();
        refresh_stale_kit_scripts(&root, Some(&assets), ALTERNATE_KIT_DIR);
        assert_eq!(
            fs::read_to_string(root.join("scripts").join("setup.ps1")).unwrap(),
            "# Any other build\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("scripts").join("run_bench.ps1")).unwrap(),
            "# BENCH_RESULTS_DIR\n"
        );

        // A kit folder that does not exist is never created.
        let absent = tmp.path().join("no-such-kit");
        refresh_stale_kit_scripts(&absent, Some(&assets), ALTERNATE_KIT_DIR);
        assert!(!absent.exists());
    }

    #[test]
    fn setup_missing_message_names_the_write_error_or_missing_assets() {
        let tmp = TestDir::new("kit-refresh-error");
        let assets = tmp.path().join("assets");
        fs::create_dir_all(assets.join("kit4").join("scripts")).unwrap();
        fs::write(
            assets.join("kit4").join("scripts").join("setup.ps1"),
            "# Any other build\n",
        )
        .unwrap();

        // A file named "scripts" blocks the folder, so the write fails and the error comes back.
        let root = tmp.path().join("kit");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("scripts"), "not a folder").unwrap();
        let errors = refresh_stale_kit_scripts(&root, Some(&assets), STANDARD_KIT_DIR);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("Could not write missing scripts\\setup.ps1"));
        let message = standard_setup_missing_message(&root, Some(&assets), &errors);
        assert!(message.starts_with("Standard kit setup.ps1 was not found in "));
        assert!(message.contains(&errors[0]));

        let message = standard_setup_missing_message(&root, None, &[]);
        assert!(message.contains("bundled kit assets were not found"));
    }

    #[test]
    fn setup_write_targets_probe_folders_not_queue_txt_file() {
        let tmp = TestDir::new("write-preflight-helper");
        let root = tmp.path().join("activity-bench-kit");
        let work_dir = tmp.path().join("work");
        fs::create_dir_all(&root).expect("create kit folder");
        fs::create_dir_all(&work_dir).expect("create work folder");

        // An existing queue.txt file in the kit folder is normal: the helper must probe
        // the kit folder itself, so no returned target is a file and pre-flight passes.
        let queue = root.join("queue.txt");
        fs::write(&queue, "item|args").expect("write queue.txt");
        let targets = setup_write_targets(&root, &work_dir, "some-game");
        assert!(targets
            .iter()
            .any(|(what, _)| *what == "the kit folder (queue.txt)"));
        for (_, path) in &targets {
            assert!(
                !path.is_file(),
                "a pre-flight target must not be a file: {}",
                path.display()
            );
        }
        assert!(
            check_folders_writable(&setup_write_targets(&root, &work_dir, "some-game")).is_ok()
        );
    }

    #[test]
    fn folder_target_that_is_a_file_still_blocks_preflight() {
        let tmp = TestDir::new("write-preflight-file-target");
        let dir = tmp.path();

        // A folder target that itself exists as a file is a real block and keeps the
        // explicit is-a-file message.
        let impostor = dir.join("impostor");
        fs::write(&impostor, "x").expect("write impostor file");
        let err = check_folders_writable(&[("the kit's builds folder", impostor)])
            .expect_err("a file passed as a folder target must block the probe");
        assert!(
            err.contains("is a file, not a folder"),
            "the message must say the path is a file: {}",
            err
        );
    }

    #[test]
    fn standard_heap_retry_rules_allow_one_shot_2048() {
        let retry = |use_kit3: bool,
                     exit: i32,
                     heap: Option<u32>,
                     aborted: bool,
                     cancelled: bool,
                     guard: bool,
                     handoff: bool,
                     already: bool| {
            standard_heap_retry_eligible(
                use_kit3,
                exit,
                heap,
                aborted,
                cancelled,
                guard.then_some("disk guard"),
                handoff.then_some("elevated"),
                already,
            )
        };
        // A failed Standard Kit run with the default heap profile is retried once.
        assert!(retry(false, 1, None, false, false, false, false, false));
        // A build offering 1024 MB is still retried (up to 2048), 2048 MB is not.
        assert!(retry(
            false,
            1,
            Some(1024),
            false,
            false,
            false,
            false,
            false
        ));
        assert!(!retry(
            false,
            1,
            Some(2048),
            false,
            false,
            false,
            false,
            false
        ));
        // Alternate Kit runs retry inside their own runner, not here.
        assert!(!retry(true, 1, None, false, false, false, false, false));
        // A successful, aborted, cancelled, guarded, handed-off or already-retried run is not retried.
        assert!(!retry(false, 0, None, false, false, false, false, false));
        assert!(!retry(false, 1, None, true, false, false, false, false));
        assert!(!retry(false, 1, None, false, true, false, false, false));
        assert!(!retry(false, 1, None, false, false, true, false, false));
        assert!(!retry(false, 1, None, false, false, false, true, false));
        assert!(!retry(false, 1, None, false, false, false, false, true));
    }

    #[test]
    fn unset_nvidia_heap_defaults_to_2048_only_on_nvidia_gpus() {
        // No explicit profile: NVIDIA machines run 2048 MB, others run without the flag.
        assert_eq!(effective_nvidia_heap_mb(None, true), Some(2048));
        assert_eq!(effective_nvidia_heap_mb(None, false), None);
        // An explicit profile (user choice or heap retry override) always wins.
        assert_eq!(effective_nvidia_heap_mb(Some(1024), true), Some(1024));
        assert_eq!(effective_nvidia_heap_mb(Some(2048), true), Some(2048));
        assert_eq!(effective_nvidia_heap_mb(Some(1024), false), Some(1024));
    }

    #[test]
    fn heap_retry_skips_runs_that_already_defaulted_to_2048() {
        // A run whose unset profile defaulted to 2048 MB already ran at the retry size.
        let effective = effective_nvidia_heap_mb(None, true);
        assert!(!standard_heap_retry_eligible(
            false, 1, effective, false, false, None, None, false,
        ));
    }

    #[test]
    fn standard_heap_retry_metadata_badges_results() {
        let tmp = TestDir::new("heap-retry-badge");
        let zip_path = tmp.path().join("fairbench_style.zip");
        write_fairbench_style_zip(&zip_path, false);
        let zip_text = zip_path.to_string_lossy().to_string();
        // Dora recorded the 2048 MB auto-retry for this run's ZIP; the results files
        // themselves carry no heap retry fields.
        let project = json!({
            "imports": [zip_text],
            "heap_retries": [{
                "zip_path": zip_text,
                "heap_retry_used": true,
                "applied_nvidia_heap_mb": 2048,
                "initial_exit_code": 3,
            }],
        });
        let results = results_data(&project);
        let run = &results["runs"][0];
        assert_eq!(
            run["heap_retry_used"],
            json!(true),
            "the stored retry must badge the run"
        );
        assert_eq!(run["applied_nvidia_heap_mb"], json!(2048));
        assert_eq!(run["initial_exit_code"], json!(3));
        assert_eq!(
            results["history"][0]["heap_retry_used"],
            json!(true),
            "the history row carries it too"
        );

        // A record for another ZIP never leaks onto this run.
        let other = results_data(&json!({
            "imports": [zip_text],
            "heap_retries": [{"zip_path": "C:\\somewhere\\else.zip", "heap_retry_used": true,
                "applied_nvidia_heap_mb": 2048, "initial_exit_code": 1}],
        }));
        assert_eq!(other["runs"][0]["heap_retry_used"], json!(false));
        assert_eq!(other["runs"][0]["applied_nvidia_heap_mb"], json!(null));
    }

    #[test]
    fn setup_port_adds_clone_safety_and_onedrive_warning() {
        // The pre-fix fetch step: git init in place, and a hard failure on a non-checkout folder.
        let old_fetch = "    if (-not (Test-Path (Join-Path $src '.git'))) {\n        if (Test-Path $src) { throw \"$src exists but isn't a git checkout. Rename or move it.\" }\n        $null = Invoke-Quiet $git @('init', '--quiet', \"`\"$src`\"\") $glog\n    }\n";
        let source = format!(
            "function Get-Source($b) {{\n    $src = Join-Path $BuildsDir \"$($b.Name)-src\"\n{}\n    $null = Invoke-Quiet $git @('-C', \"`\"$src`\"\", 'remote', 'add', 'origin', $gitUrl) $glog\n}}\nStep 1\nif (-not [Environment]::Is64BitOperatingSystem) {{ Fail 'This needs 64-bit Windows 10 or 11.' }}\n",
            old_fetch
        );
        let patched = patch_setup_source_safety(&source);
        assert!(
            patched.contains("$tmp = \"$src.tmp\""),
            "the clone must go into <build>-src.tmp"
        );
        assert!(
            patched.contains("Removing the stale partial clone $tmp ..."),
            "a stale temp clone must be deleted"
        );
        assert!(
            patched.contains("if ($rc -ne 0) { throw \"git could not clone $gitUrl into $tmp (details in $glog.err).\" }"),
            "the rename into place must only happen after git clone exits 0"
        );
        assert!(
            patched.contains("$broken = \"$src.broken-$stamp\""),
            "an invalid <build>-src must be renamed aside"
        );
        assert!(
            patched.contains("The kit path is under OneDrive."),
            "a OneDrive kit path must be warned about"
        );
        assert!(
            !patched.contains("'init', '--quiet',"),
            "the old in-place git init must be gone"
        );
        // CRLF is preserved for a CRLF source.
        assert_eq!(
            patch_setup_source_safety(&source.replace('\n', "\r\n")).contains("\r\n"),
            true
        );

        // A setup that already carries the fixes is returned unchanged (idempotent).
        assert_eq!(patch_setup_source_safety(&patched), patched);
    }

    #[test]
    fn normalize_kit_round_trips_activity_and_standard_values() {
        for value in [
            "Kit 3",
            "kit3",
            "kit-3",
            "kit3-kit",
            "Activity Kit",
            "activity kit",
            "activity-kit",
            "activitykit",
            "activity-kit-kit",
            "fairbench",
            "fairbench-kit",
            "fairbench_v1",
            "Alternate Kit",
            "alternate kit",
            "alternate-kit",
            "alternatekit",
        ] {
            assert_eq!(
                normalize_kit(value),
                "kit3",
                "activity kit value: {}",
                value
            );
            assert_eq!(kit_label(value), "Alternate Kit", "kit label: {}", value);
        }
        for value in ["Standard Kit", "standard", "standard-kit", "Standard", ""] {
            assert_eq!(
                normalize_kit(value),
                "standard",
                "standard kit value: {}",
                value
            );
            assert_eq!(
                kit_label(value),
                "Standard Kit",
                "standard kit label: {}",
                value
            );
        }
        assert_eq!(
            normalize_kit("activity"),
            "standard",
            "mode 'activity' must not collide with kit3"
        );
    }

    #[test]
    fn result_zip_keeps_run_summary_pass_order() {
        let tmp = TestDir::new("pass-order");
        let zip_path = tmp.path().join("custom-passes.zip");
        let pass = |fps: f64| {
            json!({
                "reached_world": true, "crashed": false, "avg_fps": fps,
                "total_frames": 600, "world_seconds": 10.0,
            })
            .to_string()
        };
        let run_summary = json!({
            "overallStatus": "COMPLETED",
            "passes": [
                {"pass": "alpha", "reachedWorld": true, "crashed": false, "avgFps": 55.0, "totalFrames": 600},
                {"pass": "beta", "reachedWorld": true, "crashed": false, "avgFps": 60.0, "totalFrames": 600},
            ],
        }).to_string();
        write_test_zip(
            &zip_path,
            &[
                ("run_summary.json", run_summary),
                ("beta.json", pass(60.0)),
                ("alpha.json", pass(55.0)),
            ],
        );
        let data = read_result_zip(&zip_path).expect("read custom pass zip");
        let ids: Vec<&str> = data.passes.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["alpha", "beta"],
            "run_summary pass order must be kept"
        );
        assert_eq!(data.pass_name, "beta");
        let screen = summary_results_screen(&data, "custom-passes", "Series S");
        let rows = screen
            .pointer("/results/Per-Pass Breakdown")
            .and_then(|v| v.as_array())
            .expect("breakdown rows");
        let row_ids: Vec<&str> = rows
            .iter()
            .map(|row| row["pass"].as_str().unwrap())
            .collect();
        assert_eq!(row_ids, vec!["alpha", "beta"]);
        assert_eq!(rows[0]["avgFps"].as_f64(), Some(55.0));
        assert_eq!(rows[1]["avgFps"].as_f64(), Some(60.0));
    }

    #[test]
    fn result_zip_without_run_summary_discovers_pass_json_by_content() {
        let tmp = TestDir::new("pass-discovery");
        let zip_path = tmp.path().join("no-summary.zip");
        let pass = |fps: f64| {
            json!({
                "reached_world": true, "crashed": false, "avg_fps": fps,
                "total_frames": 300, "frame_time_source": "presentmon",
            })
            .to_string()
        };
        write_test_zip(
            &zip_path,
            &[
                ("run.json", json!({"console": "Series S"}).to_string()),
                ("zeta.json", pass(41.0)),
                ("alpha.json", pass(52.0)),
            ],
        );
        let data = read_result_zip(&zip_path).expect("read discovered pass zip");
        let ids: Vec<&str> = data.passes.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["zeta", "alpha"],
            "fallback keeps discovered entry order"
        );
        assert_eq!(data.pass_name, "alpha");
        assert_eq!(summary_avg_fps(&data.passes[0].summary), Some(41.0));
    }

    fn repo_assets() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("assets")
    }

    fn ps_check_dir() -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .join("target")
            .join("run3-ps-check");
        fs::create_dir_all(&dir).expect("create run3-ps-check dir");
        dir
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "bench-studio-run3b-{}-{}",
                name,
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup_victory_kit(name: &str, source: &str, viper_link: bool) -> (TestDir, PathBuf, Value) {
        let tmp = TestDir::new(name);
        let root = tmp.path().join("kit");
        fs::create_dir_all(root.join("builds").join("_template")).unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::write(
            root.join("scripts").join("setup.ps1"),
            "# it benches victory-family builds only\n",
        )
        .unwrap();
        fs::write(root.join("lib").join("kit.ps1"), "# test\n").unwrap();
        fs::write(
            root.join("builds").join("_template").join("runner.json"),
            "{}\n",
        )
        .unwrap();
        fs::write(
            root.join("builds").join("catalog.txt"),
            format!("sample|Sample|{}|latest|?|victory\n", source),
        )
        .unwrap();
        fs::write(
            root.join("queue.txt"),
            "sample|builds/sample/runner.json|sample||1|2400|BENCH_DATA_DIR|none\n",
        )
        .unwrap();
        let work = tmp.path().join("work");
        fs::create_dir_all(work.join("build-info")).unwrap();
        fs::create_dir_all(work.join("sample-src")).unwrap();
        fs::write(work.join("sample-src").join("sample.exe"), "MZ").unwrap();
        fs::write(
            work.join("build-info").join("sample.json"),
            json!({"ready": true, "exe": "sample.exe", "family": "larp", "viperLink": viper_link})
                .to_string(),
        )
        .unwrap();
        let project = json!({
            "mode": "activity",
            "root": root.to_string_lossy().to_string(),
            "build_dir": work.to_string_lossy().to_string(),
            "only": "",
            "test_kit": "standard",
        });
        (tmp, root, project)
    }

    fn unpatched_start_bench() -> String {
        let zip_path = repo_assets().join("activity-bench-kit.zip");
        let file = fs::File::open(&zip_path).expect("open activity-bench-kit.zip");
        let mut archive = zip::ZipArchive::new(file).expect("read activity-bench-kit.zip");
        let mut entry = archive
            .by_name("activity-bench-kit/Start-Bench.ps1")
            .expect("Start-Bench.ps1 in kit zip");
        let mut text = String::new();
        entry
            .read_to_string(&mut text)
            .expect("read Start-Bench.ps1");
        text
    }

    fn apply_runtime_start_bench_patches(source: &str) -> String {
        let uint_fixed = source.replace(
            "SetConsoleMode(h, m & ~0x0040)",
            "SetConsoleMode(h, m & ~0x40u)",
        );
        patch_start_bench_text(&uint_fixed).expect("patch Start-Bench.ps1")
    }

    #[test]
    fn start_bench_permission_patch_is_complete_idempotent_and_repairs_run1() {
        let out = ps_check_dir();
        let source = unpatched_start_bench();
        let base = source.replace(
            "SetConsoleMode(h, m & ~0x0040)",
            "SetConsoleMode(h, m & ~0x40u)",
        );
        let patched = patch_start_bench_text(&base).expect("patch unpatched Start-Bench.ps1");
        assert!(text_has_permission_reset(&patched));
        assert_eq!(patched.matches("# dora-perm-reset v3 begin").count(), 3);
        assert_eq!(patched.matches("# dora-perm-reset v3 end").count(), 3);
        let admin_pos = patched
            .find("if (-not $admin) { return }")
            .expect("Administrator gate");
        let takeown_pos = patched.find("takeown /F $p /R /A /D Y").expect("takeown");
        let icacls_pos = patched.find("icacls $p /reset").expect("icacls");
        assert!(
            admin_pos < takeown_pos && admin_pos < icacls_pos,
            "reset must be gated on Administrator role"
        );
        let main_pos = patched
            .find("if ($MyInvocation.InvocationName -ne '.') {")
            .expect("main block");
        let pre_pos = patched
            .find("# dora-perm-reset v3 begin pre")
            .expect("pre marker");
        let pre_call_pos = patched
            .find("try { Reset-KitPermissions $doraResetPaths }")
            .expect("pre reset call");
        let config_pos = patched.find(". \"$dir\\config.ps1\"").expect("config load");
        assert!(
            main_pos < pre_pos && pre_pos < pre_call_pos && pre_call_pos < config_pos,
            "pre-reset must be first in main block"
        );
        assert!(patched.contains("} finally {\n    $saved = $LASTEXITCODE"));
        assert!(patched.contains("$global:LASTEXITCODE = $saved"));
        let second = patch_start_bench_text(&patched).expect("second patch");
        assert_eq!(patched, second, "patching must be idempotent");
        let v2 = patched.replace("# dora-perm-reset v3", "# dora-perm-reset v2");
        let repatched = patch_start_bench_text(&v2).expect("re-patch v2 Start-Bench.ps1");
        assert!(text_has_permission_reset(&repatched));
        assert_eq!(repatched.matches("# dora-perm-reset v3 begin").count(), 3);
        assert_eq!(repatched.matches("# dora-perm-reset v3 end").count(), 3);
        assert!(
            !repatched.contains("# dora-perm-reset v2"),
            "v2 blocks must be stripped"
        );
        assert!(
            repatched.contains("if (-not $admin) { return }"),
            "v2 script must be repatched with v3 admin gate"
        );
        fs::write(out.join("Start-Bench.patched.ps1"), &patched)
            .expect("write patched Start-Bench");
        fs::write(out.join("Start-Bench.v2-repatched.ps1"), &repatched)
            .expect("write v2-repatched Start-Bench");

        let one_call = format!(
            "{}\nReset-KitPermissions $doraResetPaths\n",
            RESET_KIT_PERMISSIONS_PS
        );
        assert!(
            !text_has_permission_reset(&one_call),
            "single call site must not count as patched"
        );
        let no_restore = patched.replace("    $global:LASTEXITCODE = $saved\n", "");
        assert!(
            !text_has_permission_reset(&no_restore),
            "post block must restore exit code"
        );

        let mut run1 = base.replacen(
            "$dir = $PSScriptRoot\n",
            &format!(
                "$dir = $PSScriptRoot\n{}\n\n",
                RUN1_RESET_KIT_PERMISSIONS_PS
            ),
            1,
        );
        run1 = run1.replacen(
            "if ($MyInvocation.InvocationName -ne '.') {\n",
            "if ($MyInvocation.InvocationName -ne '.') {\n$doraResetPaths = @((Join-Path $dir 'results'), (Join-Path $dir 'zips'), (Join-Path $dir 'gamelogs'), (Join-Path $dir 'studio-logs'))\nReset-KitPermissions $doraResetPaths\n$doraBenchCode = 0\n",
            1,
        );
        run1 = run1.replacen(
            "} finally {\n    Restore-Switches\n    Clear-OrphanBenchEtwSessions | Out-Null\n}",
            "} finally {\n    $doraBenchCode = $LASTEXITCODE\n    Restore-Switches\n    Clear-OrphanBenchEtwSessions | Out-Null\n    Reset-KitPermissions $doraResetPaths\n    $global:LASTEXITCODE = $doraBenchCode\n}",
            1,
        );
        let repaired = patch_start_bench_text(&run1).expect("repair Run 1 Start-Bench patch");
        assert!(text_has_permission_reset(&repaired));
        assert!(
            !repaired.contains("$doraBenchCode"),
            "Run 1 patch must be stripped"
        );
        fs::write(out.join("Start-Bench.run1-repaired.ps1"), &repaired)
            .expect("write repaired Start-Bench");

        let missing_anchor =
            base.replace("$dir = $PSScriptRoot\n", "$dir = $PSScriptRoot # moved\n");
        let before = missing_anchor.clone();
        assert!(patch_start_bench_text(&missing_anchor).is_err());
        assert_eq!(
            missing_anchor, before,
            "missing anchor must leave script unchanged"
        );
        fs::write(out.join("Start-Bench.no-anchor.ps1"), &missing_anchor)
            .expect("write no-anchor Start-Bench");
        let _ = apply_runtime_start_bench_patches(&source);
    }

    #[test]
    fn kit3_wrapper_has_pre_post_reset_and_exit_code_restore() {
        let wrapper = kit3_wrapper_script();
        assert!(text_has_permission_reset(&wrapper));
        assert_eq!(wrapper.matches("# dora-perm-reset v3 begin").count(), 3);
        assert_eq!(wrapper.matches("# dora-perm-reset v3 end").count(), 3);
        let admin_pos = wrapper
            .find("if (-not $admin) { return }")
            .expect("Administrator gate");
        let takeown_pos = wrapper.find("takeown /F $p /R /A /D Y").expect("takeown");
        let icacls_pos = wrapper.find("icacls $p /reset").expect("icacls");
        assert!(
            admin_pos < takeown_pos && admin_pos < icacls_pos,
            "reset must be gated on Administrator role"
        );
        let pre_pos = wrapper
            .find("try { Reset-KitPermissions $doraResetPaths }")
            .expect("pre reset");
        let child_pos = wrapper
            .find("$doraPsi = New-Object System.Diagnostics.ProcessStartInfo")
            .expect("child process start");
        let runner_pos = child_pos;
        assert!(wrapper.contains("-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File "));
        assert!(wrapper.contains("$doraPsi.CreateNoWindow = $true"));
        assert!(wrapper.contains("$doraPsi.WindowStyle = 'Hidden'"));
        assert!(
            !wrapper.contains("@RunnerArgs"),
            "array splatting breaks named binding"
        );
        let finally_pos = wrapper.find("} finally {").expect("finally block");
        let post_rel = wrapper[finally_pos..]
            .find("Reset-KitPermissions $doraResetPaths")
            .expect("post reset inside finally");
        let post_pos = finally_pos + post_rel;
        let restore_pos = wrapper
            .find("$global:LASTEXITCODE = $saved")
            .expect("exit code restore");
        assert!(pre_pos < runner_pos, "pre-reset must run before runner");
        assert!(
            runner_pos < finally_pos,
            "runner call must be before finally"
        );
        assert!(finally_pos < post_pos, "post-reset must be inside finally");
        assert!(
            post_pos < restore_pos,
            "exit code must be saved before reset and restored after"
        );
        assert!(
            wrapper.contains("$code = $LASTEXITCODE"),
            "exit code saved right after child call"
        );
        assert!(
            wrapper.trim_end().ends_with("exit $code"),
            "no exit inside finally"
        );
        let out = ps_check_dir();
        fs::write(out.join("kit3-wrapper.ps1"), &wrapper).expect("write wrapper");

        let runner_path = repo_assets()
            .join("kit3")
            .join("scripts")
            .join("run_bench.ps1");
        let runner_text =
            fs::read_to_string(&runner_path).expect("read bundled Activity Kit script read-only");
        assert!(!runner_text.trim().is_empty());
        let _ = strip_run1_kit3_patches(&runner_text);
    }

    #[cfg(windows)]
    #[test]
    fn kit3_wrapper_preserves_arguments_and_exit_codes() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .join("target")
            .join("run4-ps-check");
        fs::create_dir_all(&dir).expect("create run4-ps-check dir");
        let kit_root = dir.join("kit");
        for sub in ["results", "zips", "gamelogs", "studio-logs"] {
            fs::create_dir_all(kit_root.join(sub)).unwrap();
        }
        let runner = dir.join("dummy-runner.ps1");
        let runner_text = r#"[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExePath,
    [string]$GameExe = 'DEFAULTGAME',
    [ValidateSet('a','b')][string]$Profile = 'a',
    [string]$BuildName = 'DEFAULTNAME',
    [string]$CommitId = 'DEFAULTCOMMIT',
    [switch]$AllowNoEtw,
    [switch]$NoLegacyFamilyDefaults,
    [string]$Mode = 'normal'
)
Write-Output ("ExePath=<" + $ExePath + ">")
Write-Output ("GameExe=<" + $GameExe + ">")
Write-Output ("Profile=<" + $Profile + ">")
Write-Output ("BuildName=<" + $BuildName + ">")
Write-Output ("CommitId=<" + $CommitId + ">")
Write-Output ("AllowNoEtw=" + [bool]$AllowNoEtw)
Write-Output ("NoLegacyFamilyDefaults=" + [bool]$NoLegacyFamilyDefaults)
Write-Output ("Mode=<" + $Mode + ">")
Write-Output ("Cwd=<" + (Get-Location).Path + ">")
if ($Mode -eq 'exit7') { exit 7 }
if ($Mode -eq 'throw') { throw 'run4 dummy failure' }
exit 0
"#;
        fs::write(&runner, runner_text).unwrap();
        let wrapper = dir.join("kit3-wrapper.ps1");
        fs::write(&wrapper, kit3_wrapper_script()).unwrap();

        let runner_args: Vec<String> = vec![
            "-ExePath".to_string(),
            r"C:\Program Files\Build With Spaces\game.exe".to_string(),
            "-GameExe".to_string(),
            "".to_string(),
            "-BuildName".to_string(),
            "Name \"Quoted\" Value".to_string(),
            "-CommitId".to_string(),
            "abc123".to_string(),
            "-Profile".to_string(),
            "b".to_string(),
            "-NoLegacyFamilyDefaults".to_string(),
            "-AllowNoEtw".to_string(),
        ];
        for (mode, expected_code) in [("exit7", 7), ("normal", 0), ("throw", 1)] {
            let mut wrapper_cmd = Command::new("powershell");
            wrapper_cmd
                .current_dir(&kit_root)
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&wrapper)
                .arg("-Runner")
                .arg(&runner)
                .arg("-KitRoot")
                .arg(&kit_root);
            let mut direct_cmd = Command::new("powershell");
            direct_cmd
                .current_dir(&kit_root)
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&runner);
            for arg in &runner_args {
                wrapper_cmd.arg(arg);
                direct_cmd.arg(arg);
            }
            wrapper_cmd.arg("-Mode").arg(mode);
            direct_cmd.arg("-Mode").arg(mode);
            let wrapper_out = wrapper_cmd.output().expect("run wrapper");
            let direct_out = direct_cmd.output().expect("run direct runner");
            let wrapper_stdout = String::from_utf8_lossy(&wrapper_out.stdout).replace("\r\n", "\n");
            let direct_stdout = String::from_utf8_lossy(&direct_out.stdout).replace("\r\n", "\n");
            assert_eq!(
                wrapper_out.status.code(),
                Some(expected_code),
                "wrapper exit code for {}: stderr={}",
                mode,
                String::from_utf8_lossy(&wrapper_out.stderr)
            );
            assert_eq!(
                direct_out.status.code(),
                Some(expected_code),
                "direct exit code for {}: stderr={}",
                mode,
                String::from_utf8_lossy(&direct_out.stderr)
            );
            assert_eq!(wrapper_stdout, direct_stdout, "wrapper output for {}", mode);
            assert!(
                wrapper_stdout.contains(r"ExePath=<C:\Program Files\Build With Spaces\game.exe>")
            );
            assert!(wrapper_stdout.contains("GameExe=<>"));
            assert!(wrapper_stdout.contains("Profile=<b>"));
            assert!(wrapper_stdout.contains("BuildName=<Name \"Quoted\" Value>"));
            assert!(wrapper_stdout.contains("AllowNoEtw=True"));
            assert!(wrapper_stdout.contains("NoLegacyFamilyDefaults=True"));
            assert!(wrapper_stdout.contains(&format!("Mode=<{}>", mode)));
        }
    }

    #[test]
    fn telemetry_root_setting_and_legacy_project_keys_are_stripped_on_save() {
        let mut state = json!({
            "active": 0,
            "telemetry_allowed": true,
            "projects": [
                {"name": "A", "telemetry_enabled": true},
                {"name": "B", "telemetry_enabled": true}
            ]
        });
        assert!(
            !telemetry_enabled(&state),
            "root telemetry_allowed must not be honored; missing telemetry_enabled is false"
        );
        state["telemetry_enabled"] = json!(true);
        assert!(telemetry_enabled(&state));
        state["active"] = json!(1);
        assert!(
            telemetry_enabled(&state),
            "switching projects does not change app-wide value"
        );
        state["telemetry_enabled"] = json!("yes");
        assert!(!telemetry_enabled(&state), "invalid root value is false");
        let cleaned = state_for_save(&state);
        assert!(
            cleaned.get("telemetry_allowed").is_none(),
            "legacy root key must be dropped"
        );
        assert_eq!(
            cleaned.get("telemetry_enabled"),
            Some(&json!("yes")),
            "root telemetry_enabled must be kept"
        );
        for project in cleaned["projects"].as_array().unwrap() {
            assert!(
                project.get("telemetry_enabled").is_none(),
                "legacy per-project key must be dropped"
            );
        }
        assert!(
            state["projects"][0].get("telemetry_enabled").is_some(),
            "save helper must not mutate input"
        );
        assert!(
            state.get("telemetry_allowed").is_some(),
            "save helper must not mutate input root"
        );
    }

    #[test]
    fn catalog_listing_is_read_only() {
        let tmp = TestDir::new("catalog-readonly");
        let root = tmp.path().join("kit");
        fs::create_dir_all(root.join("builds")).unwrap();
        let original = "# comment\nsafe|Safe Build|https://github.com/example/safe|latest|NVIDIA|auto\nlarpcity|Removed|https://github.com/gamingwithhomie/larp|latest|?|auto\nvictory-rtx3050-4gb|Unsafe|https://github.com/imtaneax/victory-rtx3050-4gb|latest|?|auto\n";
        let catalog = root.join("builds").join("catalog.txt");
        fs::write(&catalog, original).unwrap();
        let project = json!({"root": root.to_string_lossy().to_string(), "test_kit": "standard"});
        let rows = catalog_rows(&project);
        assert_eq!(
            fs::read_to_string(&catalog).unwrap(),
            original,
            "listing must not rewrite catalog.txt"
        );
        assert!(rows
            .iter()
            .any(|r| r["slug"] == "safe" && !r["blocked"].as_bool().unwrap()));
        assert!(!rows.iter().any(|r| r["slug"] == "larpcity"));
        assert!(rows
            .iter()
            .any(|r| r["slug"] == "victory-rtx3050-4gb" && r["blocked"].as_bool().unwrap()));
    }

    #[test]
    fn catalog_slug_sanitizer_guards_empty_root_and_write_errors() {
        assert_eq!(cleaned_catalog_slug("a\r\n|b|c\r"), "abc");
        assert_eq!(cleaned_catalog_slug("\r\n|"), "");
        assert!(catalog_add_root(&json!({"root": ""})).is_err());
        let tmp = TestDir::new("catalog-helper");
        assert_eq!(
            catalog_add_root(&json!({"root": tmp.path().to_string_lossy().to_string()})).unwrap(),
            tmp.path()
        );
        let blocked_target = tmp.path().join("builds").join("catalog.txt");
        fs::create_dir_all(&blocked_target).unwrap();
        let err = write_catalog_file(&blocked_target, "row\n").unwrap_err();
        assert!(
            err.contains("Could not update kit catalog"),
            "unexpected error: {}",
            err
        );
        let good_target = tmp.path().join("other").join("catalog.txt");
        write_catalog_file(&good_target, "row\n").unwrap();
        assert_eq!(fs::read_to_string(&good_target).unwrap(), "row\n");
    }

    #[test]
    fn bundled_entries_drop_and_count_missing_git_sources() {
        let tmp = TestDir::new("bundled-drop");
        fs::write(
            tmp.path().join("activity-builds.json"),
            json!({"builds": [
                {"id": "good", "name": "Good", "repoUrl": "https://github.com/example/good", "vendors": ["nvidia"]},
                {"id": "nogit", "name": "No Git", "repoUrl": "https://example.com/notknown"},
                {"id": "local", "name": "Local", "releasesUrl": ""}
            ]}).to_string(),
        ).unwrap();
        let (entries, dropped) = bundled_activity_entries_with_dropped(Some(tmp.path()));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["slug"], "good");
        assert_eq!(dropped, 2);
        let (none_entries, none_dropped) = bundled_activity_entries_with_dropped(None);
        assert!(none_entries.is_empty());
        assert_eq!(none_dropped, 0);
    }

    #[test]
    fn inherit_kit_paths_uses_untrimmed_lexical_paths() {
        let tmp = TestDir::new("inherit-kit");
        let game_path = tmp.path().join("game.exe");
        fs::write(&game_path, "MZ").unwrap();
        let work = tmp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        let game = game_path.to_string_lossy().to_string();
        let work_text = work.to_string_lossy().to_string();

        let mut project = json!({"game": "", "build_dir": ""});
        let previous = json!({"game": game, "build_dir": work_text});
        safeguard::inherit_kit_paths(&mut project, &previous);
        assert_eq!(project["game"], game);
        assert_eq!(project["build_dir"], work_text);

        let padded_game = format!("  {}  ", game);
        let mut padded_project = json!({"game": padded_game, "build_dir": ""});
        safeguard::inherit_kit_paths(&mut padded_project, &previous);
        assert_eq!(padded_project["game"], padded_game);
        assert_eq!(
            padded_project["build_dir"], "",
            "lexical comparison must not trim or canonicalize"
        );

        let mut project2 = json!({"game": "", "build_dir": ""});
        let padded_previous = json!({"game": padded_game, "build_dir": work_text});
        safeguard::inherit_kit_paths(&mut project2, &padded_previous);
        assert_eq!(
            project2["game"], "",
            "untrimmed previous path is not a valid file"
        );
        assert_eq!(project2["build_dir"], "");
    }

    #[test]
    fn reusable_project_setup_excludes_active_index_and_fills_saved_paths() {
        let tmp = TestDir::new("reuse-setup");
        let game_path = tmp.path().join("game.exe");
        fs::write(&game_path, "MZ").unwrap();
        let work = tmp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        let game = game_path.to_string_lossy().to_string();
        let work_text = work.to_string_lossy().to_string();
        let active =
            json!({"mode": "standard", "root": "", "game": "", "build_dir": "", "only": ""});
        let saved = json!({"mode": "standard", "root": "", "game": game, "build_dir": work_text});
        assert!(
            safeguard::reusable_project_setup(&active, &[saved.clone()], 0).is_none(),
            "active project must be excluded by index, not value equality"
        );
        let setup = safeguard::reusable_project_setup(&active, &[active.clone(), saved.clone()], 0)
            .expect("saved project paths should be reusable");
        assert_eq!(setup["game"], game);
        assert_eq!(setup["build_dir"], work_text);
        assert!(setup.get("only").is_none());
    }

    #[test]
    fn register_already_queued_regenerates_victory_only_runner() {
        let (_tmp, root, project) =
            setup_victory_kit("register-runner", "https://github.com/example/sample", true);
        let before = fs::read_to_string(root.join("queue.txt")).unwrap();
        assert_eq!(
            safeguard::register_installed_activity_build(&root, &project, "sample").unwrap(),
            false
        );
        let runner_text =
            fs::read_to_string(root.join("builds").join("sample").join("runner.json"))
                .expect("already queued build should regenerate its runner");
        let runner: Value = serde_json::from_str(&runner_text).unwrap();
        assert_eq!(runner["name"], "sample");
        assert_eq!(runner["family"], "larp");
        assert_eq!(runner["_studioFamily"], "larp");
        assert_eq!(fs::read_to_string(root.join("queue.txt")).unwrap(), before);
    }

    #[test]
    fn register_already_queued_runs_native_viper_link_check() {
        let (_tmp, root, project) = setup_victory_kit(
            "register-viper",
            "https://github.com/dagorhir-larpiest/dagorhir",
            false,
        );
        let err =
            safeguard::register_installed_activity_build(&root, &project, "sample").unwrap_err();
        assert!(
            err.contains("linked game copy"),
            "unexpected error: {}",
            err
        );
        assert!(!root
            .join("builds")
            .join("sample")
            .join("runner.json")
            .exists());
    }

    #[test]
    fn launcher_repair_needed_matches_native_link_check_and_flags_cards() {
        let (_tmp, _root, project) = setup_victory_kit(
            "repair-flag",
            "https://github.com/dagorhir-larpiest/dagorhir",
            false,
        );
        assert!(launcher_repair_needed(
            &project,
            "sample",
            "https://github.com/dagorhir-larpiest/dagorhir"
        ));
        assert!(!launcher_repair_needed(
            &project,
            "sample",
            "https://github.com/example/sample"
        ));
        let cards = project_builds(&project);
        let card = cards
            .iter()
            .find(|c| c.get("slug").and_then(|v| v.as_str()) == Some("sample"))
            .expect("card");
        assert_eq!(card["needsLauncherRepair"], json!(true));

        let (_tmp2, _root2, project2) = setup_victory_kit(
            "repair-flag-ok",
            "https://github.com/dagorhir-larpiest/dagorhir",
            true,
        );
        assert!(!launcher_repair_needed(
            &project2,
            "sample",
            "https://github.com/dagorhir-larpiest/dagorhir"
        ));
        let cards2 = project_builds(&project2);
        let card2 = cards2
            .iter()
            .find(|c| c.get("slug").and_then(|v| v.as_str()) == Some("sample"))
            .expect("card2");
        assert_eq!(card2["needsLauncherRepair"], json!(false));
    }

    #[test]
    fn write_activity_build_runner_rejects_missing_and_non_object_template() {
        let tmp = TestDir::new("runner-template");
        let root = tmp.path().join("kit");
        let work = tmp.path().join("work");
        fs::create_dir_all(root.join("builds")).unwrap();
        fs::create_dir_all(&work).unwrap();
        let runner_path = root.join("builds").join("sample").join("runner.json");
        let err = safeguard::write_activity_build_runner(&root, &work, "sample", "Sample", "")
            .unwrap_err();
        assert_eq!(err, "The imported kit is missing its runner template.");
        assert!(!runner_path.exists());
        let template = root.join("builds").join("_template").join("runner.json");
        fs::create_dir_all(template.parent().unwrap()).unwrap();
        fs::write(&template, "[]\n").unwrap();
        let err = safeguard::write_activity_build_runner(&root, &work, "sample", "Sample", "")
            .unwrap_err();
        assert!(err.contains("JSON object"), "unexpected error: {}", err);
        assert!(
            !runner_path.exists(),
            "non-object template must not be written back"
        );
    }

    #[test]
    fn write_build_queue_entry_rewrites_via_temp_without_leftovers() {
        let tmp = TestDir::new("queue-entry");
        let root = tmp.path().join("kit");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("queue.txt"),
            "# note\nOld|builds/old/runner.json|old||1|2400|BENCH_DATA_DIR|none\nkeep|builds/keep/runner.json|keep||1|2400|BENCH_DATA_DIR|none\n",
        ).unwrap();
        write_build_queue_entry(&root, "OLD", "old|builds/old/runner.json|old||9|9999|X|Y")
            .unwrap();
        let expected = "# note\nold|builds/old/runner.json|old||1|2400|X|Y\nkeep|builds/keep/runner.json|keep||1|2400|BENCH_DATA_DIR|none\n";
        assert_eq!(
            fs::read_to_string(root.join("queue.txt")).unwrap(),
            expected
        );
        let leftovers: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.contains("dora.tmp") || name.ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp queue file left behind: {:?}",
            leftovers
        );
    }

    #[test]
    fn activity_queue_names_matches_upstream_row_and_field_rules() {
        let tmp = TestDir::new("queue-names");
        fs::write(
            tmp.path().join("queue.txt"),
            "# comment|a|b|c|d|e\n  spaced | builds/spaced/runner.json | spaced || 1 | 2400 | X | Y\nshort|one\n   # indented comment|a|b|c|d|e\n\n",
        ).unwrap();
        assert_eq!(
            safeguard::activity_queue_names(tmp.path()),
            vec!["spaced".to_string()]
        );
    }

    #[cfg(windows)]
    #[test]
    fn kit3_scripts_define_functions_before_top_level_calls() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root");
        let kit_root = repo_root.join("assets").join("kit3");
        assert!(
            kit_root.is_dir(),
            "missing kit3 directory: {}",
            kit_root.display()
        );
        let dir = repo_root.join("target").join("kit3-ast-order-test");
        fs::create_dir_all(&dir).expect("create ast order test dir");
        let script = dir.join("check-top-level-order.ps1");
        let script_text = r#"param([Parameter(Mandatory)][string]$KitRoot)
$ErrorActionPreference = 'Stop'
$kit = (Resolve-Path -LiteralPath $KitRoot).Path
$files = @(Get-ChildItem -LiteralPath $kit -Recurse -Filter *.ps1 -File | Sort-Object FullName)
if (-not $files.Count) { Write-Output 'NO_PS1_FILES'; exit 2 }
$violations = 0
$parseErrors = 0
foreach ($file in $files) {
  $tokens = $null; $errors = $null
  $ast = [System.Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$tokens, [ref]$errors)
  foreach ($err in @($errors)) {
    if ($err) {
      Write-Output ("PARSE_ERROR {0}:{1}: {2}" -f $file.FullName, $err.Extent.StartLineNumber, $err.Message)
      $parseErrors++
    }
  }
  $defs = @{}
  foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true)) {
    $parent = $fn.Parent
    while ($parent -and -not ($parent -is [System.Management.Automation.Language.ScriptBlockAst])) { $parent = $parent.Parent }
    if ($parent -eq $ast) { $defs[$fn.Name.ToLowerInvariant()] = $fn }
  }
  foreach ($cmd in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true)) {
    $name = $cmd.GetCommandName()
    if (-not $name) { continue }
    $key = $name.ToLowerInvariant()
    if (-not $defs.ContainsKey($key)) { continue }
    $parent = $cmd.Parent
    $insideFunction = $false
    while ($parent) {
      if ($parent -is [System.Management.Automation.Language.FunctionDefinitionAst]) { $insideFunction = $true; break }
      $parent = $parent.Parent
    }
    if ($insideFunction) { continue }
    $def = $defs[$key]
    $callLine = $cmd.Extent.StartLineNumber
    $defLine = $def.Extent.StartLineNumber
    if ($callLine -lt $defLine) {
      Write-Output ("VIOLATION {0}: function {1} defined at line {2}, top-level call at line {3}" -f $file.FullName, $def.Name, $defLine, $callLine)
      $violations++
    }
  }
}
Write-Output ("CHECKED_FILES={0} VIOLATIONS={1} PARSE_ERRORS={2}" -f $files.Count, $violations, $parseErrors)
if ($violations -gt 0 -or $parseErrors -gt 0) { exit 1 }
exit 0
"#;
        fs::write(&script, script_text).expect("write AST order checker");
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg("-KitRoot")
            .arg(&kit_root)
            .output()
            .expect("run PowerShell AST order check");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "kit3 top-level call-before-definition check failed:\n{}\n{}",
            stdout,
            stderr
        );
        assert!(
            stdout.contains("VIOLATIONS=0"),
            "unexpected AST check output:\n{}\n{}",
            stdout,
            stderr
        );
        assert!(
            stdout.contains("PARSE_ERRORS=0"),
            "unexpected AST check output:\n{}\n{}",
            stdout,
            stderr
        );
    }

    #[test]
    fn build_config_nvidia_heap_mb_serde_round_trips_default_and_sizes() {
        for (value, expected) in [
            (None, json!({"nvidia_heap_mb": null})),
            (Some(1024), json!({"nvidia_heap_mb": 1024})),
            (Some(2048), json!({"nvidia_heap_mb": 2048})),
        ] {
            let config = BuildConfig {
                nvidia_heap_mb: value,
            };
            let encoded = serde_json::to_value(&config).expect("serialize build config");
            assert_eq!(
                encoded, expected,
                "serialized JSON key must be nvidia_heap_mb"
            );
            let decoded: BuildConfig =
                serde_json::from_value(encoded).expect("deserialize build config");
            assert_eq!(decoded, config);
            let text = serde_json::to_string(&config).expect("serialize build config text");
            let from_text: BuildConfig =
                serde_json::from_str(&text).expect("deserialize build config text");
            assert_eq!(from_text, config);
        }
        let legacy: BuildConfig = serde_json::from_str("{}").expect("legacy config without field");
        assert_eq!(
            legacy.nvidia_heap_mb, None,
            "missing legacy field loads as Default"
        );
        let explicit_null: BuildConfig =
            serde_json::from_str(r#"{"nvidia_heap_mb": null}"#).expect("null config");
        assert_eq!(explicit_null.nvidia_heap_mb, None);
        assert_eq!(
            normalize_nvidia_heap_mb(Some(4096)),
            None,
            "only 1024 and 2048 are offered"
        );
    }

    #[test]
    fn build_config_persists_on_queue_entries_registry_and_ui_state() {
        let mut state = json!({
            "active": 0,
            "projects": [{
                "name": "Kit",
                "run_queue": [{
                    "id": "q1", "slug": "alpha", "name": "Alpha", "revision": "latest",
                    "test_kit": "kit3", "exe_path": "", "paused": false,
                    "status": "queued", "last_result": "", "nvidia_heap_mb": null
                }],
                "local_builds": [],
                "build_registry": {}
            }]
        });
        let config = BuildConfig {
            nvidia_heap_mb: Some(2048),
        };
        assert!(write_build_config_to_state(&mut state, 0, "alpha", &config));
        assert_eq!(
            state["projects"][0]["run_queue"][0]["nvidia_heap_mb"],
            json!(2048)
        );
        assert_eq!(
            state["projects"][0]["build_registry"]["alpha"]["nvidia_heap_mb"],
            json!(2048)
        );

        let text = serde_json::to_string(&state_for_save(&state)).expect("save state JSON");
        let mut loaded: Value = serde_json::from_str(&text).expect("load state JSON");
        let project = active_project(&loaded).clone();
        assert_eq!(
            resolve_build_config(&project, &project["run_queue"][0], "alpha").nvidia_heap_mb,
            Some(2048)
        );
        let cards = project_builds(&project);
        let card = cards
            .iter()
            .find(|card| card["slug"] == "alpha")
            .expect("build card");
        assert_eq!(
            card["nvidia_heap_mb"],
            json!(2048),
            "UI build card exposes nvidia_heap_mb"
        );
        let rows = queue_rows(&project);
        assert_eq!(
            rows[0]["nvidia_heap_mb"],
            json!(2048),
            "UI queue row exposes nvidia_heap_mb"
        );

        assert!(write_build_config_to_state(
            &mut loaded,
            0,
            "alpha",
            &BuildConfig::default()
        ));
        assert_eq!(
            loaded["projects"][0]["run_queue"][0]["nvidia_heap_mb"],
            Value::Null
        );
        assert_eq!(
            loaded["projects"][0]["build_registry"]["alpha"]["nvidia_heap_mb"],
            Value::Null
        );

        let legacy_project = json!({
            "run_queue": [{"slug": "legacy"}],
            "build_registry": {"legacy": {"nvidia_heap_mb": 1024}}
        });
        assert_eq!(
            resolve_build_config(&legacy_project, &legacy_project["run_queue"][0], "legacy")
                .nvidia_heap_mb,
            Some(1024),
            "registry value is used when a legacy queue item lacks the field"
        );
    }

    #[test]
    fn runner_args_include_nvidia_heap_only_when_configured() {
        let strings = |items: &[&str]| {
            items
                .iter()
                .map(|item| item.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            runner_args_for_build("alpha", None),
            strings(&["-Only", "alpha"])
        );
        assert_eq!(
            runner_args_for_build("alpha", Some(1024)),
            strings(&["-Only", "alpha", "-NvidiaHeapMb", "1024"])
        );
        assert_eq!(
            runner_args_for_build("alpha", Some(2048)),
            strings(&["-Only", "alpha", "-NvidiaHeapMb", "2048"])
        );
        assert_eq!(
            runner_args_for_build("alpha", Some(4096)),
            strings(&["-Only", "alpha"]),
            "unsupported values behave like Default and omit the flag"
        );
    }

    #[test]
    fn start_bench_nvidia_heap_patch_accepts_and_forwards_argument_idempotently() {
        let path = repo_assets().join("kit3").join("Start-Bench.ps1");
        let base = fs::read_to_string(&path).expect("read bundled Start-Bench.ps1");
        let with_permissions = apply_runtime_start_bench_patches(&base);
        let patched = patch_start_bench_nvidia_heap_text(&with_permissions);
        assert!(
            text_has_permission_reset(&patched),
            "permission reset patch must be kept"
        );
        assert!(patched.contains("[ValidateSet(0, 1024, 2048)][int]$NvidiaHeapMb = 0"));
        assert!(patched.contains("$env:BENCH_NVIDIA_HEAP_MB = [string]$NvidiaHeapMb"));
        assert!(
            patched.contains("NvidiaHeapMb = $nvHeapMb"),
            "run_bench.ps1 must receive NvidiaHeapMb"
        );
        assert_eq!(
            patch_start_bench_nvidia_heap_text(&patched),
            patched,
            "second patch must be a no-op"
        );
    }

    #[test]
    fn heap_retry_metadata_defaults_for_normal_pass_without_retry() {
        let tmp = TestDir::new("heap-normal");
        let zip_path = tmp.path().join("normal-ss.zip");
        let pass = json!({
            "reached_world": true, "crashed": false, "avg_fps": 60.0,
            "total_frames": 600, "world_seconds": 10.0,
        })
        .to_string();
        let run_summary = json!({
            "overallStatus": "COMPLETED",
            "passes": [
                {"pass": "prologue", "reachedWorld": true, "crashed": false, "avgFps": 60.0},
            ],
        })
        .to_string();
        write_test_zip(
            &zip_path,
            &[("run_summary.json", run_summary), ("prologue.json", pass)],
        );
        let data = read_result_zip(&zip_path).expect("read normal result zip");
        let retry = data.retry_metadata();
        assert_eq!(
            retry,
            RunRetryMetadata::default(),
            "normal pass must not invent retry metadata"
        );
        assert_eq!(retry.heap_retry_used, None);
        assert_eq!(retry.applied_nvidia_heap_mb, None);
        assert_eq!(retry.initial_exit_code, None);

        let project = json!({"imports": [zip_path.to_string_lossy()]});
        let results = results_data(&project);
        assert_eq!(results["heap_retry_used"], json!(false));
        assert_eq!(results["applied_nvidia_heap_mb"], Value::Null);
        assert_eq!(results["initial_exit_code"], Value::Null);
        assert_eq!(results["runs"][0]["heap_retry_used"], json!(false));
        assert_eq!(results["runs"][0]["applied_nvidia_heap_mb"], Value::Null);
        assert_eq!(results["runs"][0]["initial_exit_code"], Value::Null);
        assert_eq!(results["history"][0]["heap_retry_used"], json!(false));
        assert_eq!(results["history"][0]["applied_nvidia_heap_mb"], Value::Null);
        assert_eq!(results["history"][0]["initial_exit_code"], Value::Null);
        assert_eq!(
            results["runs"][0]["screen"]["heap_retry_used"],
            json!(false)
        );
    }

    #[test]
    fn heap_retry_metadata_missing_for_failed_run_without_nvidia() {
        let tmp = TestDir::new("heap-no-nvidia");
        let zip_path = tmp.path().join("failed-ss.zip");
        let failed_pass = json!({
            "reached_world": false, "crashed": true, "avg_fps": 0.0,
            "total_frames": 0, "world_seconds": 0.0,
        })
        .to_string();
        let run_summary = json!({
            "overallStatus": "FAILED",
            "failureKind": "CRASH",
            "stopReason": "GPU device removed",
            "passes": [
                {"pass": "prologue", "reachedWorld": false, "crashed": true, "avgFps": 0.0},
            ],
        })
        .to_string();
        write_test_zip(
            &zip_path,
            &[
                ("run_summary.json", run_summary),
                ("prologue.json", failed_pass),
            ],
        );
        let data = read_result_zip(&zip_path).expect("read failed result zip");
        let retry = data.retry_metadata();
        assert_eq!(
            retry,
            RunRetryMetadata::default(),
            "failed run without NVIDIA retry has no retry metadata"
        );
        assert_eq!(retry.heap_retry_used, None);
        assert_eq!(retry.applied_nvidia_heap_mb, None);
        assert_eq!(retry.initial_exit_code, None);

        let project = json!({"imports": [zip_path.to_string_lossy()]});
        let results = results_data(&project);
        assert_eq!(results["heap_retry_used"], json!(false));
        assert_eq!(results["applied_nvidia_heap_mb"], Value::Null);
        assert_eq!(results["initial_exit_code"], Value::Null);
        assert_eq!(results["runs"][0]["heap_retry_used"], json!(false));
        assert_eq!(results["runs"][0]["applied_nvidia_heap_mb"], Value::Null);
        assert_eq!(results["history"][0]["heap_retry_used"], json!(false));

        let legacy: RunRetryMetadata = serde_json::from_value(json!({"overallStatus": "FAILED"}))
            .expect("old summary JSON without retry fields loads cleanly");
        assert_eq!(legacy, RunRetryMetadata::default());
        let explicit_false: RunRetryMetadata =
            serde_json::from_value(json!({"heap_retry_used": false}))
                .expect("explicit false retry flag loads");
        assert_eq!(explicit_false.heap_retry_used, Some(false));
        assert_eq!(explicit_false.applied_nvidia_heap_mb, None);
        assert_eq!(explicit_false.initial_exit_code, None);
    }

    #[test]
    fn heap_retry_metadata_auto_retry_with_2048_heap_exposes_and_round_trips() {
        let tmp = TestDir::new("heap-retry-2048");
        let zip_path = tmp.path().join("retry-ss.zip");
        let pass = json!({
            "reached_world": true, "crashed": false, "avg_fps": 60.0,
            "total_frames": 600, "world_seconds": 10.0,
        })
        .to_string();
        let run_summary_value = json!({
            "overallStatus": "COMPLETED",
            "heap_retry_used": true,
            "applied_nvidia_heap_mb": 2048,
            "initial_exit_code": -1073741819,
            "passes": [
                {"pass": "prologue", "reachedWorld": true, "crashed": false, "avgFps": 60.0},
            ],
        });
        write_test_zip(
            &zip_path,
            &[
                ("run_summary.json", run_summary_value.to_string()),
                ("prologue.json", pass.clone()),
            ],
        );
        let data = read_result_zip(&zip_path).expect("read retried result zip");
        let retry = data.retry_metadata();
        assert_eq!(
            data.run_summary.get("heap_retry_used"),
            Some(&json!(true)),
            "summary JSON keeps retry metadata"
        );
        assert_eq!(
            data.run_summary.get("applied_nvidia_heap_mb"),
            Some(&json!(2048))
        );
        assert_eq!(
            data.run_summary.get("initial_exit_code"),
            Some(&json!(-1073741819))
        );
        assert_eq!(retry.heap_retry_used, Some(true));
        assert_eq!(retry.applied_nvidia_heap_mb, Some(2048));
        assert_eq!(retry.initial_exit_code, Some(-1073741819));

        let encoded = serde_json::to_value(&retry).expect("serialize retry metadata");
        assert_eq!(
            encoded,
            json!({
                "heap_retry_used": true,
                "applied_nvidia_heap_mb": 2048,
                "initial_exit_code": -1073741819,
            })
        );
        let decoded: RunRetryMetadata =
            serde_json::from_value(encoded).expect("deserialize retry metadata");
        assert_eq!(decoded, retry, "retry metadata round-trips through JSON");

        let project = json!({"imports": [zip_path.to_string_lossy()]});
        let results = results_data(&project);
        let expected_fields = |entry: &Value| {
            assert_eq!(entry["heap_retry_used"], json!(true));
            assert_eq!(entry["applied_nvidia_heap_mb"], json!(2048));
            assert_eq!(entry["initial_exit_code"], json!(-1073741819));
        };
        expected_fields(&results["runs"][0]);
        expected_fields(&results["history"][0]);
        expected_fields(&results);
        assert_eq!(results["runs"][0]["screen"]["heap_retry_used"], json!(true));
        assert_eq!(
            results["runs"][0]["screen"]["applied_nvidia_heap_mb"],
            json!(2048)
        );
        assert_eq!(
            results["runs"][0]["screen"]["initial_exit_code"],
            json!(-1073741819)
        );

        let camel_zip = tmp.path().join("retry-camel-ss.zip");
        let camel_summary = json!({
            "overallStatus": "COMPLETED",
            "heapRetryUsed": true,
            "appliedNvidiaHeapMb": 2048,
            "initialExitCode": 3,
            "passes": [
                {"pass": "prologue", "reachedWorld": true, "crashed": false, "avgFps": 60.0},
            ],
        })
        .to_string();
        write_test_zip(
            &camel_zip,
            &[("run_summary.json", camel_summary), ("prologue.json", pass)],
        );
        let camel_data = read_result_zip(&camel_zip).expect("read camelCase retry summary");
        let camel_retry = camel_data.retry_metadata();
        assert_eq!(camel_retry.heap_retry_used, Some(true));
        assert_eq!(camel_retry.applied_nvidia_heap_mb, Some(2048));
        assert_eq!(camel_retry.initial_exit_code, Some(3));
        let camel_project = json!({"imports": [camel_zip.to_string_lossy()]});
        let camel_results = results_data(&camel_project);
        assert_eq!(camel_results["runs"][0]["heap_retry_used"], json!(true));
        assert_eq!(
            camel_results["runs"][0]["applied_nvidia_heap_mb"],
            json!(2048)
        );
        assert_eq!(camel_results["runs"][0]["initial_exit_code"], json!(3));
    }
}
