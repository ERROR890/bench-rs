//! Resolve rc8 paths without writing calculated defaults into projects.json.
use super::{app_data_dir, free_disk_bytes, project_root, runner_root, RUN_MIN_FREE_GB};
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub const KEYS: [&str; 5] = ["game", "build_dir", "zip_output", "presentmon", "npi_exe"];

fn configured(project: &Value, key: &str) -> Option<PathBuf> {
    project[key]
        .as_str()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

// Setup writes literal single-quoted assignments. Never run PowerShell to read them.
fn kit_path(root: &Path, name: &str) -> Option<PathBuf> {
    let config = fs::read_to_string(root.join("config.ps1")).ok()?;
    let prefix = format!("${name} = '");
    config.lines().find_map(|line| {
        let value = line.trim().strip_prefix(&prefix)?.strip_suffix('\'')?;
        let path = PathBuf::from(value.replace("''", "'"));
        path.is_absolute().then_some(path)
    })
}

fn build_default(project: &Value) -> PathBuf {
    let root = project_root(project);
    if let Some(dir) = kit_path(&root, "BuildsDir") {
        return dir;
    }
    if cfg!(windows) && root.is_absolute() {
        return root
            .ancestors()
            .last()
            .unwrap_or(&root)
            .join("activity-bench-work");
    }
    app_data_dir().join("activity-bench-work")
}
pub fn builds(project: &Value) -> PathBuf {
    let dir = configured(project, "build_dir").unwrap_or_else(|| build_default(project));
    // Forward slashes would not match process paths in the kit's memory watchdog.
    if cfg!(windows) {
        return PathBuf::from(dir.to_string_lossy().replace('/', "\\"));
    }
    dir
}

#[cfg(windows)]
fn documents() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "shell32")]
    extern "system" {
        fn SHGetFolderPathW(
            hwnd: usize,
            folder: i32,
            token: usize,
            flags: u32,
            path: *mut u16,
        ) -> i32;
    }
    let mut buffer = [0u16; 260];
    // CSIDL_PERSONAL resolves the user's redirected Documents folder too.
    if unsafe { SHGetFolderPathW(0, 5, 0, 0, buffer.as_mut_ptr()) } != 0 {
        return None;
    }
    let end = buffer.iter().position(|v| *v == 0)?;
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buffer[..end])))
}
#[cfg(not(windows))]
fn documents() -> Option<PathBuf> {
    env::var_os("HOME").map(|v| PathBuf::from(v).join("Documents"))
}
fn default_output() -> PathBuf {
    documents()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("Dora Bench"))
        .unwrap_or_else(app_data_dir)
        .join("Results")
}
pub fn output(project: &Value) -> PathBuf {
    configured(project, "zip_output").unwrap_or_else(default_output)
}

fn inspector(root: &Path) -> Option<PathBuf> {
    let tools = root.join("tools");
    let mut folders: Vec<_> = [
        "",
        "NVIDIA Profile Inspector",
        "nvidiaProfileInspector",
        "NPI",
    ]
    .into_iter()
    .map(|sub| tools.join(sub))
    .collect();
    if let Some(shared) = root.parent().and_then(Path::parent) {
        folders.push(shared.join("tools"));
        folders.push(shared.join("tools/nvidiaProfileInspector"));
    }
    for base in ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(env::var_os)
    {
        folders.push(PathBuf::from(base).join("NVIDIA Profile Inspector"));
    }
    folders
        .into_iter()
        .map(|dir| dir.join("nvidiaProfileInspector.exe"))
        .find(|p| p.is_absolute() && p.is_file())
}

fn unique_existing(paths: impl IntoIterator<Item = PathBuf>) -> Result<Option<PathBuf>, ()> {
    let mut found = None;
    for path in paths {
        if !path.is_absolute()
            || !path.is_file()
            || (cfg!(windows)
                && !path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("exe")))
        {
            continue;
        }
        if found.as_ref().is_some_and(|other| other != &path) {
            return Err(());
        }
        found = Some(path);
    }
    Ok(found)
}

fn game(state: &Value, root: &Path) -> Result<Option<PathBuf>, ()> {
    if let Some(path) = kit_path(root, "GameExe").filter(|p| p.is_file()) {
        return Ok(Some(path));
    }
    let active = super::active_index(state);
    unique_existing(
        state["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(i, _)| *i != active)
            .filter_map(|(_, p)| configured(p, "game")),
    )
}

// Only inspect common library locations when requested. Newly discovered games
// are suggestions until the user saves them.
pub fn discover_games() -> Result<Option<PathBuf>, ()> {
    let mut roots = Vec::new();
    if let Some(drive) = env::var_os("SystemDrive") {
        let base = PathBuf::from(drive).join(r"\");
        roots.extend([base.join("Games"), base.join("XboxGames")]);
    }
    for dir in ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(env::var_os)
        .map(PathBuf::from)
    {
        roots.extend([
            dir.join("Steam/steamapps/common"),
            dir.join("Epic Games"),
            dir.join("Rockstar Games"),
        ]);
    }
    if let Some(home) = env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Games"));
    }
    unique_existing(
        roots
            .into_iter()
            .filter(|p| p.is_absolute())
            .flat_map(|dir| fs::read_dir(dir).into_iter().flatten().flatten())
            .flat_map(|e| [e.path().join("game.exe"), e.path().join("Content/game.exe")]),
    )
}

pub fn defaults(state: &Value, project: &Value) -> Value {
    let root = runner_root(project).unwrap_or_else(|| project_root(project));
    let game = game(state, &root);
    json!({
        "game":game.as_ref().ok().and_then(|v|v.as_ref()),
        "ambiguous":game.is_err(),
        "build_dir":build_default(project),
        "zip_output":default_output(),
        "presentmon":kit_path(&root,"BenchPresentMon").unwrap_or_else(||root.join("tools/PresentMon.exe")),
        "npi_exe":inspector(&root)
    })
}

pub fn for_job(state: &Value, project: &Value, root: &Path) -> Value {
    let mut job = project.clone();
    job["build_dir"] = json!(builds(project));
    if configured(project, "game").is_none() {
        if let Ok(Some(path)) = game(state, root) {
            job["game"] = json!(path);
        }
    }
    if configured(project, "npi_exe").is_none() {
        job["npi_exe"] = json!(inspector(root));
    }
    job
}

pub fn status(key: &str, value: &str) -> (&'static str, bool) {
    let path = Path::new(value.trim());
    if value.trim().is_empty() {
        return if key == "npi_exe" {
            ("Optional", false)
        } else {
            ("Choose a file", false)
        };
    }
    if !path.is_absolute() {
        return ("Use an absolute path", false);
    }
    if matches!(key, "build_dir" | "zip_output") {
        if path.is_dir() {
            return ("Folder found", true);
        }
        if path
            .ancestors()
            .find(|p| p.exists())
            .is_some_and(Path::is_dir)
        {
            return ("Created on use", false);
        }
        return ("Unavailable folder", false);
    }
    if !path.is_file() {
        return ("File missing", false);
    }
    if cfg!(windows)
        && !path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
    {
        return ("Choose an .exe", false);
    }
    ("File found", true)
}

pub fn check_space(paths: &[&Path]) -> Result<(), String> {
    for path in paths {
        if let Some(bytes) = free_disk_bytes(path) {
            let gb = bytes as f64 / 1073741824.0;
            if gb < RUN_MIN_FREE_GB {
                return Err(format!("Only {gb:.1} GB free on the drive for {}. Free at least {RUN_MIN_FREE_GB:.0} GB before starting.",path.display()));
            }
        }
    }
    Ok(())
}

/// rc8 waits indefinitely for PAUSE to disappear, including on a low system drive.
pub fn check_launch(root: &Path, project: &Value) -> Result<(), String> {
    let pause = root.join("PAUSE");
    if pause
        .try_exists()
        .map_err(|err| format!("Cannot check {}: {err}", pause.display()))?
    {
        return Err(format!(
            "Kit paused. Check free space and remove {} when ready to resume.",
            pause.display()
        ));
    }
    #[cfg(windows)]
    if free_disk_bytes(Path::new(r"C:\")).is_some_and(|bytes| bytes < 8 * 1024 * 1024 * 1024) {
        return Err("rc8 pauses below 8 GB free on C:. Free space before running.".into());
    }
    // rc8 gives a configured PresentMon precedence over the environment.
    if let (Some(selected), Some(saved)) = (
        configured(project, "presentmon"),
        kit_path(root, "BenchPresentMon"),
    ) {
        if selected != saved
            && !fs::canonicalize(&selected)
                .is_ok_and(|path| fs::canonicalize(&saved).is_ok_and(|other| path == other))
        {
            return Err(format!("The kit pins PresentMon to {}. Clear the override in Advanced settings or update {} before running.",saved.display(), root.join("config.ps1").display()));
        }
    }
    Ok(())
}
