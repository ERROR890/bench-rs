//! The results ZIP of a freecam flight: `<freecam folder>\zips\<flight>.zip`.
//!
//! Every flight gets one, also a failed or cancelled one. It holds what Dora and VIrage wrote about
//! the flight. The files of the game itself (its data folder, virage.dll, memory dumps) stay out.
//! Account names and the like are taken out of the copies in the ZIP, because users share it.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;

const CLEANED: [&str; 6] = ["json", "jsonl", "log", "txt", "ini", "toml"];
/// Numbers only, and long: copied as they are.
const COPIED: [&str; 1] = ["csv"];
/// The game's own data folder of a run.
const GAME_DATA: &str = "data";

/// Where the ZIP of this flight folder goes.
pub(crate) fn path_for(flight: &Path) -> Option<PathBuf> {
    Some(flight.parent()?.join("zips").join(format!("{}.zip", flight.file_name()?.to_string_lossy())))
}

/// Writes the ZIP, over an older one. Returns its path and the files that could not be read.
pub(crate) fn write(flight: &Path) -> Result<(PathBuf, Vec<String>), String> {
    let target = path_for(flight).ok_or_else(|| format!("Not a flight folder: {}", flight.display()))?;
    let folder = flight.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let failed = |err: io::Error| format!("Could not write {}: {}", target.display(), err);
    fs::create_dir_all(target.parent().unwrap_or(flight)).map_err(failed)?;
    // Under another name first, so a ZIP with the right name is always whole.
    let part = target.with_extension("zip.part");
    let mut unread = Vec::new();
    let written = (|| -> io::Result<()> {
        let mut zip = zip::ZipWriter::new(File::create(&part)?);
        for file in files(flight, &mut unread) {
            let name = file.strip_prefix(flight).unwrap_or(&file).to_string_lossy().replace('\\', "/");
            let body = match fs::read(&file) {
                Ok(body) => body,
                Err(_) => { unread.push(name); continue; }
            };
            zip.start_file(format!("{folder}/{name}"), SimpleFileOptions::default())?;
            if has_extension(&file, &CLEANED) {
                zip.write_all(crate::issue_report::clean_copy(&String::from_utf8_lossy(&body)).as_bytes())?;
            } else {
                zip.write_all(&body)?;
            }
        }
        zip.finish()?.sync_all()?;
        fs::rename(&part, &target)
    })();
    if let Err(err) = written {
        let _ = fs::remove_file(&part);
        return Err(failed(err));
    }
    Ok((target, unread))
}

fn has_extension(file: &Path, list: &[&str]) -> bool {
    file.extension().is_some_and(|ext| list.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

/// The result files below `dir`, sorted. Links are not followed.
fn files(dir: &Path, unread: &mut Vec<String>) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        unread.push(dir.file_name().unwrap_or_default().to_string_lossy().into_owned());
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let (path, Ok(kind)) = (entry.path(), entry.file_type()) else { continue };
        if kind.is_dir() && !entry.file_name().eq_ignore_ascii_case(GAME_DATA) {
            found.extend(files(&path, unread));
        } else if kind.is_file() && (has_extension(&path, &CLEANED) || has_extension(&path, &COPIED)) {
            found.push(path);
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn a_failed_flight_gets_a_zip_with_all_its_results() {
        let dir = crate::build_repairs::ScratchFolder::new("flightzip").unwrap();
        let flight = dir.0.join("20261222T174759Z-demo-series-s");
        let run = flight.join("warmup").join("20261222T174817Z-0b4a5fb0");
        for folder in [run.join("metrics"), run.join("data").join("7952987A")] { fs::create_dir_all(folder).unwrap(); }
        let put = |file: PathBuf, text: &str| fs::write(file, text).unwrap();
        put(flight.join("freecam.json"), r#"{"status":"failed"}"#);
        put(run.join("run.json"), r#"{"status":"failed","port":"C:\\Users\\Jane Doe\\port.exe"}"#);
        put(run.join("victory.log"), "loading C:\\Users\\Jane Doe\\build\\x.dll\n");
        put(run.join("presents.csv"), "1,2,3\n");
        put(run.join("metrics").join("virage.jsonl"), "{\"metric\":\"x\"}\n");
        put(run.join("data").join("7952987A").join("settings.ini"), "game data");
        put(run.join("virage.dll"), "program");
        put(run.join("flight-hang.dmp"), "memory");

        let (zip, unread) = write(&flight).unwrap();
        assert_eq!(zip, dir.0.join("zips").join("20261222T174759Z-demo-series-s.zip"));
        assert_eq!((Some(&zip), unread.len()), (path_for(&flight).as_ref(), 0));
        let mut archive = zip::ZipArchive::new(File::open(&zip).unwrap()).unwrap();
        let names: Vec<String> = archive.file_names().map(str::to_string).collect();
        let part = "20261222T174759Z-demo-series-s/warmup/20261222T174817Z-0b4a5fb0";
        for name in ["20261222T174759Z-demo-series-s/freecam.json".to_string(), format!("{part}/run.json"),
            format!("{part}/victory.log"), format!("{part}/presents.csv"), format!("{part}/metrics/virage.jsonl")] {
            assert!(names.contains(&name), "{name} in {names:?}");
        }
        assert_eq!(names.len(), 5, "{names:?}");
        for name in ["run.json", "victory.log"] {
            let mut text = String::new();
            archive.by_name(&format!("{part}/{name}")).unwrap().read_to_string(&mut text).unwrap();
            assert!(!text.contains("Jane") && text.contains("<user>"), "{text}");
            if name == "run.json" { serde_json::from_str::<serde_json::Value>(&text).unwrap(); }
        }
        // A second time writes over the first one and leaves nothing behind.
        write(&flight).unwrap();
        assert_eq!(fs::read_dir(dir.0.join("zips")).unwrap().count(), 1);
    }
}
