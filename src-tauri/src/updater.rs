//! Manual in-app updates for the portable Windows release.
//!
//! The Tauri updater plugin checks the signed update manifest and verifies the downloaded
//! archive. Dora Bench then swaps its own folder (exe, kits and VIrage) after it exits, because
//! the release is a portable ZIP rather than an installer.

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;

const RELEASE_ROOT: &str = "Dora Bench";
const RELEASE_EXE: &str = "Dora-Bench.exe";
const MAX_UPDATE_BYTES: usize = 512 * 1024 * 1024;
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
$stage = Join-Path ([IO.Path]::GetTempPath()) ("dorabench-update-" + [Guid]::NewGuid().ToString("N"))
try {
    Write-Log "waiting for process $WaitPid"
    try { Wait-Process -Id $WaitPid -Timeout 90 -ErrorAction Stop } catch { }
    Start-Sleep -Milliseconds 500
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    Expand-Archive -LiteralPath $Zip -DestinationPath $stage -Force
    $payload = Join-Path $stage "Dora Bench"
    if (-not (Test-Path (Join-Path $payload "Dora-Bench.exe"))) { throw "Update archive has no Dora Bench/Dora-Bench.exe" }
    New-Item -ItemType Directory -Force -Path $Target | Out-Null
    & robocopy.exe $payload $Target /E /IS /IT /R:2 /W:1 /NJH /NJS /NP | Out-Null
    $code = $LASTEXITCODE
    if ($code -ge 8) { throw "robocopy failed with exit code $code" }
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

/// A downloaded release ZIP must be the portable Dora Bench archive and may not contain paths
/// that escape its `Dora Bench/` folder.
fn validate_portable_release_zip(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_UPDATE_BYTES {
        return Err("The update package is larger than 512 MB.".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| format!("The update package is not a valid ZIP: {}", err))?;
    let mut has_exe = false;
    let mut entries = 0usize;
    for i in 0..archive.len() {
        let file = archive.by_index(i).map_err(|err| format!("Could not read the update package: {}", err))?;
        let raw = file.name().replace('\\', "/");
        if raw.ends_with('/') { continue; }
        entries += 1;
        let rel = raw.strip_prefix(&format!("{}/", RELEASE_ROOT))
            .ok_or_else(|| format!("Unexpected file in the update package: {}", raw))?;
        if rel.is_empty()
            || rel.starts_with('/')
            || rel.contains(':')
            || rel.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(format!("Unsafe path in the update package: {}", raw));
        }
        if rel == RELEASE_EXE { has_exe = true; }
    }
    if entries == 0 || !has_exe {
        return Err("The update package has no Dora Bench/Dora-Bench.exe.".into());
    }
    Ok(())
}

fn ensure_writable_folder(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(".dora-update-probe-{}.tmp", std::process::id()));
    let opened = fs::OpenOptions::new().write(true).create_new(true).open(&probe);
    match opened {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(err) => Err(format!("The Dora Bench folder {} cannot be updated: {}", dir.display(), err)),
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

#[tauri::command]
pub(crate) async fn check_for_app_update(app: AppHandle) -> Result<Value, String> {
    let update = app
        .updater()
        .map_err(|err| error_text(err))?
        .check()
        .await
        .map_err(|err| error_text(err))?;
    Ok(match update {
        None => json!({
            "ok": true,
            "available": false,
            "currentVersion": env!("CARGO_PKG_VERSION"),
        }),
        Some(update) => json!({
            "ok": true,
            "available": true,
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

    let exe = std::env::current_exe().map_err(|err| format!("Could not find Dora Bench's exe: {}", err))?;
    if exe.file_name().and_then(|name| name.to_str()) != Some(RELEASE_EXE) {
        return Err("In-app updates are for the packaged Dora Bench release. Download the latest ZIP from GitHub Releases.".into());
    }
    let target = exe.parent().map(Path::to_path_buf)
        .ok_or("Could not find Dora Bench's folder.")?;
    ensure_writable_folder(&target)?;

    let update = app
        .updater()
        .map_err(|err| error_text(err))?
        .check()
        .await
        .map_err(|err| error_text(err))?
        .ok_or("Dora Bench is already up to date.")?;

    let bytes = update
        .download(|_chunk, _total| {}, || {})
        .await
        .map_err(|err| format!("Could not download the update: {}", err))?;
    validate_portable_release_zip(&bytes)?;

    if app_is_busy(&state) { return Err(busy_message().into()); }

    let updates = crate::app_data_dir().join("updates");
    fs::create_dir_all(&updates).map_err(|err| format!("Could not create {}: {}", updates.display(), err))?;
    let zip_path = updates.join(format!("Dora-Bench-{}-update.zip", update.version));
    let script_path = updates.join("apply-update.ps1");
    let log_path = updates.join("apply-update.log");
    fs::write(&zip_path, &bytes).map_err(|err| format!("Could not save the update: {}", err))?;
    fs::write(&script_path, UPDATE_HELPER).map_err(|err| format!("Could not save the updater: {}", err))?;
    let _ = fs::write(&log_path, "");

    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
        .arg(&script_path)
        .arg("-Zip").arg(&zip_path)
        .arg("-Target").arg(&target)
        .arg("-Exe").arg(&exe)
        .arg("-WaitPid").arg(std::process::id().to_string())
        .arg("-Log").arg(&log_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        command.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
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
        "message": format!("Installing Dora Bench {}. It will close and restart to finish.", update.version),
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
    fn accepts_a_portable_release_zip() {
        let bytes = release_zip(&[
            ("Dora Bench/Dora-Bench.exe", "MZ"),
            ("Dora Bench/kit4/Start-Bench.ps1", "# kit"),
            ("Dora Bench/virage/virage.exe", "MZ"),
        ]);
        assert!(validate_portable_release_zip(&bytes).is_ok());
    }

    #[test]
    fn rejects_unexpected_or_unsafe_entries() {
        let flat = release_zip(&[("freecam.json", "{}"), ("Dora Bench/Dora-Bench.exe", "MZ")]);
        assert!(validate_portable_release_zip(&flat).unwrap_err().contains("Unexpected file"));
        let escape = release_zip(&[("Dora Bench/../evil.txt", "x"), ("Dora Bench/Dora-Bench.exe", "MZ")]);
        assert!(validate_portable_release_zip(&escape).unwrap_err().contains("Unsafe path"));
        let missing = release_zip(&[("Dora Bench/kit4/Start-Bench.ps1", "# kit")]);
        assert!(validate_portable_release_zip(&missing).unwrap_err().contains("Dora-Bench.exe"));
        assert!(validate_portable_release_zip(b"not a zip").is_err());
    }

    #[test]
    fn update_helper_replaces_the_release_folder_and_restarts() {
        assert!(UPDATE_HELPER.contains("Dora Bench"));
        assert!(UPDATE_HELPER.contains("robocopy.exe"));
        assert!(UPDATE_HELPER.contains("Expand-Archive"));
        assert!(UPDATE_HELPER.contains("Start-Process -FilePath $Exe"));
    }
}
