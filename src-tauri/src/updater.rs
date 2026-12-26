//! Manual in-app updates for the portable Windows release.
//!
//! The Tauri updater plugin checks the signed update manifest and verifies the downloaded
//! archive. Meridian then swaps its own folder (exe, kit and flight runner) after it exits, because
//! the release is a portable ZIP rather than an installer.
//!
//! Up to v0.2.0-rc3a the app was called Dora Bench, and its updater only takes an archive with `Dora Bench/Dora-Bench.exe`
//! and starts that exe again. So the update archive has that layout, with Meridian.exe beside it.

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;

/// The folder in the archive: of the download, and of the update archive.
const RELEASE_ROOTS: [&str; 2] = ["Meridian", "Dora Bench"];
const RELEASE_EXE: &str = "Meridian.exe";
/// The name of the exe up to v0.2.0-rc3a. A folder that was updated from there still has it.
const OLD_EXE: &str = "Dora-Bench.exe";
const MAX_UPDATE_BYTES: usize = 512 * 1024 * 1024;
const STABLE_ENDPOINTS: [&str; 2] = [
    "https://raw.githubusercontent.com/ERROR890/meridian/updater/meridian-latest.json",
    "https://raw.githubusercontent.com/ERROR890/bench-rs/updater/meridian-latest.json",
];
const BETA_ENDPOINTS: [&str; 2] = [
    "https://raw.githubusercontent.com/ERROR890/meridian/updater/meridian-beta.json",
    "https://raw.githubusercontent.com/ERROR890/bench-rs/updater/meridian-beta.json",
];

fn endpoints_for_channel(beta: bool) -> Result<Vec<tauri::Url>, String> {
    let urls = if beta { BETA_ENDPOINTS } else { STABLE_ENDPOINTS };
    urls.iter()
        .map(|raw| tauri::Url::parse(raw).map_err(|err| format!("Invalid updater URL: {}", err)))
        .collect()
}
const UPDATE_HELPER: &str = r#"param(
    [Parameter(Mandatory=$true)][string]$Zip,
    [Parameter(Mandatory=$true)][string]$Target,
    [Parameter(Mandatory=$true)][string]$Exe,
    [Parameter(Mandatory=$true)][int]$WaitPid,
    [Parameter(Mandatory=$true)][string]$Log
)
$ErrorActionPreference = 'Stop'
function Write-Log([string]$Message) {
    try {
        Add-Content -LiteralPath $Log -Value ("{0} {1}" -f (Get-Date -Format o), $Message)
    } catch { }
}
$stage = Join-Path ([IO.Path]::GetTempPath()) ("meridian-update-" + [Guid]::NewGuid().ToString("N"))
try {
    Write-Log "waiting for process $WaitPid"
    try { Wait-Process -Id $WaitPid -Timeout 90 -ErrorAction Stop } catch { }
    Start-Sleep -Milliseconds 500
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    Expand-Archive -LiteralPath $Zip -DestinationPath $stage -Force
    $payload = @("Meridian", "Dora Bench") | ForEach-Object { Join-Path $stage $_ } | Where-Object { Test-Path (Join-Path $_ "Meridian.exe") } | Select-Object -First 1
    if (-not $payload) { throw "Update archive has no Meridian.exe" }
    New-Item -ItemType Directory -Force -Path $Target | Out-Null
    & robocopy.exe $payload $Target /E /IS /IT /XF "Dora-Bench.exe" /R:2 /W:1 /NJH /NJS /NP | Out-Null
    $code = $LASTEXITCODE
    if ($code -ge 8) { throw "robocopy failed with exit code $code" }
    # Shortcuts to the old name must not start an old version.
    $old = Join-Path $Target "Dora-Bench.exe"
    if (Test-Path -LiteralPath $old) { Copy-Item -LiteralPath (Join-Path $Target "Meridian.exe") -Destination $old -Force }
    $Exe = Join-Path $Target "Meridian.exe"
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $Zip -Force -ErrorAction SilentlyContinue
    Write-Log "updated $Target; starting $Exe"
    Start-Process -FilePath $Exe -WorkingDirectory $Target
} catch {
    Write-Log ("FAILED: " + $_.Exception.Message)
    try { Start-Process -FilePath $Exe -WorkingDirectory $Target } catch { }
    exit 1
} finally {
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue }
}
"#;

fn error_text(err: impl std::fmt::Display) -> String {
    let text = err.to_string();
    if text.contains("404") || text.to_ascii_lowercase().contains("not found") {
        "No update manifest has been published yet.".to_string()
    } else {
        format!("Update check failed: {}", text)
    }
}

/// A downloaded release ZIP must be the portable Meridian archive and may not contain paths
/// that escape its one folder.
fn validate_portable_release_zip(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_UPDATE_BYTES {
        return Err("The update package is larger than 512 MB.".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| format!("The update package is not a valid ZIP: {}", err))?;
    let mut has_exe = false;
    let mut root = None;
    for i in 0..archive.len() {
        let file = archive.by_index(i).map_err(|err| format!("Could not read the update package: {}", err))?;
        let raw = file.name().replace('\\', "/");
        if raw.ends_with('/') { continue; }
        let (folder, rel) = raw.split_once('/').filter(|(folder, _)| RELEASE_ROOTS.contains(folder))
            .ok_or_else(|| format!("Unexpected file in the update package: {}", raw))?;
        if root.get_or_insert_with(|| folder.to_string()) != folder {
            return Err(format!("Unexpected file in the update package: {}", raw));
        }
        if rel.is_empty()
            || rel.starts_with('/')
            || rel.contains(':')
            || rel.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(format!("Unsafe path in the update package: {}", raw));
        }
        if rel == RELEASE_EXE { has_exe = true; }
    }
    if !has_exe {
        return Err("The update package has no Meridian.exe.".into());
    }
    Ok(())
}

fn ensure_writable_folder(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(".meridian-update-probe-{}.tmp", std::process::id()));
    let opened = fs::OpenOptions::new().write(true).create_new(true).open(&probe);
    match opened {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(err) => Err(format!("The Meridian folder {} cannot be updated: {}", dir.display(), err)),
    }
}

fn busy_message() -> &'static str {
    "Stop the active run or build before installing an update."
}

fn app_is_busy(state: &crate::AppState) -> bool {
    let job = state.job_pid.lock().ok().map(|pid| pid.is_some()).unwrap_or(false);
    let build = state.build_active.lock().map(|active| *active).unwrap_or(false);
    let build_pid = state.build_pid.lock().ok().map(|pid| pid.is_some()).unwrap_or(false);
    job || build || build_pid || crate::run_record::runs().elsewhere().is_some()
}

/// The start of the update helper. The app and the test share it, so that the test covers the real flags.
fn helper_command(script: &Path, zip: &Path, target: &Path, exe: &Path, wait_pid: u32, log: &Path) -> Command {
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
        .arg(script)
        .arg("-Zip").arg(zip)
        .arg("-Target").arg(target)
        .arg("-Exe").arg(exe)
        .arg("-WaitPid").arg(wait_pid.to_string())
        .arg("-Log").arg(log)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Started from PowerShell 7, the app has its module path, and Windows PowerShell cannot unpack the archive with those modules.
    command.env_remove("PSModulePath");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Not DETACHED_PROCESS: without a console, powershell.exe exits with code 0 and never runs the script.
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[tauri::command]
pub(crate) async fn check_for_app_update(app: AppHandle) -> Result<Value, String> {
    let beta = crate::beta_updates_enabled(&crate::read_state());
    let channel = if beta { "beta" } else { "stable" };
    let endpoints = endpoints_for_channel(beta)?;
    let update = app
        .updater_builder()
        .endpoints(endpoints)
        .map_err(|err| error_text(err))?
        .build()
        .map_err(|err| error_text(err))?
        .check()
        .await
        .map_err(|err| error_text(err))?;
    Ok(match update {
        None => json!({
            "ok": true,
            "available": false,
            "channel": channel,
            "currentVersion": env!("CARGO_PKG_VERSION"),
        }),
        Some(update) => json!({
            "ok": true,
            "available": true,
            "channel": channel,
            "version": update.version,
            "currentVersion": update.current_version,
            "notes": update.body.unwrap_or_default(),
            "date": update.date.map(|date| date.to_string()),
            "downloadUrl": update.download_url.as_str(),
        }),
    })
}

#[tauri::command]
pub(crate) async fn install_app_update(app: AppHandle) -> Result<Value, String> {
    let state = app.state::<crate::AppState>();
    if app_is_busy(&state) { return Err(busy_message().into()); }

    let exe = std::env::current_exe().map_err(|err| format!("Could not find Meridian's exe: {}", err))?;
    if !exe.file_name().and_then(|name| name.to_str()).is_some_and(|name| [RELEASE_EXE, OLD_EXE].contains(&name)) {
        return Err("In-app updates are for the packaged Meridian release. Download the latest ZIP from GitHub Releases.".into());
    }
    let target = exe.parent().map(Path::to_path_buf)
        .ok_or("Could not find Meridian's folder.")?;
    ensure_writable_folder(&target)?;

    let beta = crate::beta_updates_enabled(&crate::read_state());
    let endpoints = endpoints_for_channel(beta)?;
    let update = app
        .updater_builder()
        .endpoints(endpoints)
        .map_err(|err| error_text(err))?
        .build()
        .map_err(|err| error_text(err))?
        .check()
        .await
        .map_err(|err| error_text(err))?
        .ok_or("Meridian is already up to date.")?;

    let bytes = update
        .download(|_chunk, _total| {}, || {})
        .await
        .map_err(|err| format!("Could not download the update: {}", err))?;
    validate_portable_release_zip(&bytes)?;

    if app_is_busy(&state) { return Err(busy_message().into()); }

    let updates = crate::app_data_dir().join("updates");
    fs::create_dir_all(&updates).map_err(|err| format!("Could not create {}: {}", updates.display(), err))?;
    let zip_path = updates.join(format!("Meridian-{}-update.zip", update.version));
    let script_path = updates.join("apply-update.ps1");
    let log_path = updates.join("apply-update.log");
    fs::write(&zip_path, &bytes).map_err(|err| format!("Could not save the update: {}", err))?;
    fs::write(&script_path, UPDATE_HELPER).map_err(|err| format!("Could not save the updater: {}", err))?;
    let _ = fs::write(&log_path, "");

    let mut command = helper_command(&script_path, &zip_path, &target, &exe, std::process::id(), &log_path);
    let child = command.spawn().map_err(|err| format!("Could not start the updater: {}", err))?;
    drop(child);

    let exiting = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        exiting.exit(0);
    });
    Ok(json!({
        "ok": true,
        "installing": true,
        "version": update.version,
        "message": format!("Installing Meridian {}. It will close and restart to finish.", update.version),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn release_zip(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn accepts_the_download_and_the_update_archive() {
        for root in RELEASE_ROOTS {
            let names = ["Meridian.exe", "activity-kit/Start-Bench.ps1", "runner/CREDITS.md"].map(|name| format!("{root}/{name}"));
            assert!(validate_portable_release_zip(&release_zip(&names.each_ref().map(|name| (name.as_str(), "MZ")))).is_ok(), "{root}");
        }
    }

    #[test]
    fn rejects_unexpected_or_unsafe_entries() {
        let refused = |entries: &[(&str, &str)]| validate_portable_release_zip(&release_zip(entries)).unwrap_err();
        assert!(refused(&[("freecam.json", "{}"), ("Meridian/Meridian.exe", "MZ")]).contains("Unexpected file"));
        assert!(refused(&[("Other/Meridian.exe", "MZ")]).contains("Unexpected file"));
        assert!(refused(&[("Meridian/Meridian.exe", "MZ"), ("Dora Bench/Dora-Bench.exe", "MZ")]).contains("Unexpected file"), "one folder only");
        assert!(refused(&[("Meridian/../evil.txt", "x"), ("Meridian/Meridian.exe", "MZ")]).contains("Unsafe path"));
        assert!(refused(&[("Meridian/activity-kit/Start-Bench.ps1", "# kit")]).contains("Meridian.exe"));
        assert!(refused(&[("Dora Bench/Dora-Bench.exe", "MZ")]).contains("Meridian.exe"), "a release from before the new name");
        assert!(validate_portable_release_zip(b"not a zip").is_err());
    }

    /// Older copies cannot install any update, so new versions must stay out of the manifest that those copies read.
    #[test]
    fn new_versions_have_their_own_manifest() {
        let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let endpoints = config["plugins"]["updater"]["endpoints"].as_array().unwrap();
        assert!(!endpoints.is_empty());
        for url in endpoints { assert!(url.as_str().unwrap().ends_with("/updater/meridian-latest.json"), "{url}"); }
        assert!(include_str!("../../tools/package.py").contains("MANIFEST = \"meridian-latest.json\""), "package.py writes another file");
    }

    #[test]
    fn beta_channel_switches_to_beta_manifest() {
        let stable = endpoints_for_channel(false).unwrap();
        let beta = endpoints_for_channel(true).unwrap();
        assert_eq!(stable.len(), 2);
        assert_eq!(beta.len(), 2);
        assert!(stable.iter().all(|u| u.as_str().ends_with("/updater/meridian-latest.json")));
        assert!(beta.iter().all(|u| u.as_str().ends_with("/updater/meridian-beta.json")));
    }

    /// Runs the helper on a folder. It writes down what it would start.
    #[cfg(windows)]
    fn update(archive: &[(&str, &str)], installed: &[(&str, &str)]) -> crate::build_repairs::ScratchFolder {
        let dir = crate::build_repairs::ScratchFolder::new("update").unwrap();
        let target = dir.0.join("Dora Bench");
        fs::create_dir_all(&target).unwrap();
        for (name, body) in installed { fs::write(target.join(name), body).unwrap(); }
        fs::write(dir.0.join("update.zip"), release_zip(archive)).unwrap();
        let start = "Start-Process -FilePath $Exe -WorkingDirectory $Target";
        assert_eq!(UPDATE_HELPER.matches("Start-Process").count(), UPDATE_HELPER.matches(start).count());
        fs::write(dir.0.join("apply.ps1"), UPDATE_HELPER.replace(start, "Write-Log \"started $Exe\"")).unwrap();
        // No process has this id.
        let status = helper_command(&dir.0.join("apply.ps1"), &dir.0.join("update.zip"), &target, &target.join("Dora-Bench.exe"), 999_999_999, &dir.0.join("log.txt"))
            .status().unwrap();
        assert!(status.success(), "{status}");
        dir
    }

    #[cfg(windows)]
    #[test]
    fn the_helper_updates_folders_of_both_names() {
        let archive = [("Dora Bench/Meridian.exe", "new"), ("Dora Bench/Dora-Bench.exe", "new"), ("Dora Bench/LICENSE", "text")];
        let read = |dir: &crate::build_repairs::ScratchFolder, name: &str| fs::read_to_string(dir.0.join("Dora Bench").join(name)).ok();
        let old = update(&archive, &[("Dora-Bench.exe", "old"), ("own.txt", "mine")]);
        for name in ["Meridian.exe", "Dora-Bench.exe"] { assert_eq!(read(&old, name).as_deref(), Some("new"), "{name}"); }
        assert_eq!(read(&old, "own.txt").as_deref(), Some("mine"));
        let log = fs::read_to_string(old.0.join("log.txt")).expect("the helper did not run");
        assert!(log.trim_end().ends_with("Meridian.exe") && log.contains("started ") && !log.contains("FAILED"), "{log}");
        let new = update(&archive, &[("Meridian.exe", "old")]);
        assert_eq!(read(&new, "Meridian.exe").as_deref(), Some("new"));
        assert_eq!(read(&new, "Dora-Bench.exe"), None, "a new install does not get the old name");
    }
}
