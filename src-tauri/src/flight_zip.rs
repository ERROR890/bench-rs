//! The results ZIP of a freecam flight: `<freecam folder>\zips\<build>-<ss or sx>-freecam-<time>.zip`.
//!
//! Every flight gets one, also a failed or cancelled one. It holds what Meridian and its runner wrote about
//! the flight, flat at the ZIP root like the Activity Kit's results ZIP, plus `build-info.json`
//! and `pc-info.json` so upload bots can tell the build and the PC. `flight_points` adds the same files for each
//! zone as the Activity Kit has for each pass. The files of the game itself
//! (its data folder, DLLs, memory dumps) stay out. Account names and the like are taken out
//! of the copies in the ZIP, because users share it.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use serde_json::{json, Value};
use zip::write::SimpleFileOptions;

const CLEANED: [&str; 6] = ["json", "jsonl", "log", "txt", "ini", "toml"];
/// Numbers only, and long: copied as they are.
const COPIED: [&str; 1] = ["csv"];
/// The game's own data folder of a run.
const GAME_DATA: &str = "data";

/// Metadata placed at the root of every flight ZIP.
#[derive(Clone, Debug)]
pub(crate) struct Metadata {
    build_info: Value,
    pc_info: Value,
}

/// Where the ZIP of this flight folder goes, or where it is.
pub(crate) fn path_for(flight: &Path) -> Option<PathBuf> {
    let folder = flight.file_name()?.to_string_lossy();
    let zips = flight.parent()?.join("zips");
    // The ZIPs of Meridian v0.3 have the name of the flight folder.
    let older = zips.join(format!("{folder}.zip"));
    if older.is_file() { return Some(older); }
    // A build can have another name in its ZIP (`named_like_its_release`), but only one flight begins in a second.
    if let Some(ending) = zip_name(&folder).and_then(|name| name.rfind("-freecam-").map(|at| name[at - 3..].to_string() + ".zip")) {
        let made = fs::read_dir(&zips).into_iter().flatten().flatten().find(|entry| entry.file_name().to_string_lossy().ends_with(&ending));
        if let Some(made) = made { return Some(made.path()); }
    }
    Some(zips.join(format!("{}.zip", zip_name(&folder).unwrap_or_else(|| folder.into_owned()))))
}

/// `larp-6a9850-ss-freecam-20261225T195847Z` for the flight folder `20261225T195847Z-larp-6a9850-series-s`: the build and
/// the console first, as in the Activity Kit's names.
fn zip_name(folder: &str) -> Option<String> {
    let (time, rest) = folder.split_once('-')?;
    let (build, console) = [("-series-s", "ss"), ("-series-x", "sx")].iter().find_map(|(ending, short)| Some((rest.strip_suffix(ending)?, *short)))?;
    (!build.is_empty()).then(|| format!("{build}-{console}-freecam-{time}"))
}

/// Writes the ZIP with `build-info.json` and `pc-info.json` for `project`, over an older one.
/// Returns its path and the files that could not be read.
pub(crate) fn write(flight: &Path, project: &Value) -> Result<(PathBuf, Vec<String>), String> {
    let metadata = metadata_for(flight, project);
    write_with(flight, &metadata)
}

fn metadata_for(flight: &Path, project: &Value) -> Metadata {
    let summary = read_json(&flight.join("freecam.json")).unwrap_or(Value::Null);
    let slug = text(&summary, "slug");
    let build_name = text(&summary, "build");
    let pc_info = serde_json::to_value(crate::pc_info::PcInfo::collect(project)).unwrap_or_else(|_| json!({}));
    Metadata { build_info: build_info_for(project, slug, build_name), pc_info }
}

fn read_json(path: &Path) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}').trim()).ok()?;
    value.is_object().then_some(value)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn first_text<'a>(values: &[Option<&'a str>]) -> &'a str {
    values.iter().flatten().copied().map(str::trim).find(|value| !value.is_empty()).unwrap_or("")
}

fn find_by_slug<'a>(project: &'a Value, key: &str, slug: &str) -> Option<&'a Value> {
    if slug.is_empty() { return None; }
    project.get(key).and_then(Value::as_array).and_then(|items| {
        items.iter().find(|item| text(item, "slug").eq_ignore_ascii_case(slug))
    })
}

/// The build's `build-info.json`: from the kit's `work\build-info\<slug>.json`, else made from the
/// project's local build record or registry/queue entry so the metadata is always present. A build that was added as a
/// program only has no source there: then its own `BUILD.txt` says which release it is.
pub(crate) fn build_info_for(project: &Value, slug: &str, build_name: &str) -> Value {
    let mut info = known_build_info(project, slug, build_name);
    if text(&info, "source").is_empty() {
        let exe = find_by_slug(project, "local_builds", slug).map(|local| text(local, "exe")).filter(|exe| !exe.is_empty());
        if let (Some(release), Some(info)) = (exe.and_then(|exe| release_of(Path::new(exe))), info.as_object_mut()) {
            // Such as `larp-rtx-6a9850`, as the Activity Kit names the build. The site knows builds by the first part.
            let mark = slug.rsplit_once('-').map_or("", |(_, mark)| mark);
            let name = format!("{}-{mark}", release["display"].as_str().unwrap_or("")).trim_matches('-').to_string();
            info.extend(release);
            info.insert("name".to_string(), json!(name));
            info.insert("slug".to_string(), json!(name));
        }
    }
    info
}

/// The release that `BUILD.txt` names, in the folder of the build's program or the one above. The file counts only when it
/// has the SHA-256 of exactly this program, so it cannot be of another version.
fn release_of(exe: &Path) -> Option<serde_json::Map<String, Value>> {
    let note = exe.ancestors().skip(1).take(2).find_map(|dir| fs::read_to_string(dir.join("BUILD.txt")).ok())?;
    let sha256 = crate::sha256_file(exe);
    if sha256.len() != 64 || !note.to_ascii_lowercase().contains(&sha256.to_ascii_lowercase()) { return None; }
    let source = regex::Regex::new(r"https://github\.com/[A-Za-z0-9_.-]+/([A-Za-z0-9_-]+)").ok()?.captures(&note)?;
    let line = |key: &str| note.lines().find_map(|line| line.trim().strip_prefix(key)).map(str::trim).filter(|value| !value.is_empty());
    let mut found = serde_json::Map::new();
    found.insert("source".to_string(), json!(&source[0]));
    found.insert("display".to_string(), json!(&source[1]));
    found.insert("version".to_string(), json!(line("Tag:")?));
    if let Some(commit) = line("Commit:") { found.insert("commit".to_string(), json!(commit)); }
    found.insert("sha256".to_string(), json!(sha256));
    Some(found)
}

fn known_build_info(project: &Value, slug: &str, build_name: &str) -> Value {
    let work = crate::work_dir(project);
    if !slug.is_empty() && !work.as_os_str().is_empty() {
        let path = work.join("build-info").join(format!("{}.json", slug));
        if let Some(info) = read_json(&path) { return info; }
    }
    let local = find_by_slug(project, "local_builds", slug);
    let queue = find_by_slug(project, "run_queue", slug);
    let registry = project.get("build_registry").and_then(|records| records.get(slug));
    let null = Value::Null;
    let fallback_source = crate::build_source_for(project, queue.unwrap_or(&null), slug);
    let fallback_source = fallback_source.trim();
    let source = first_text(&[
        local.map(|value| text(value, "source")),
        queue.map(|value| text(value, "source")),
        registry.map(|value| text(value, "source")),
        (!fallback_source.is_empty()).then_some(fallback_source),
    ]).to_string();
    let name = first_text(&[
        local.map(|value| text(value, "name")),
        queue.map(|value| text(value, "name")),
        registry.map(|value| text(value, "name")),
        (!build_name.is_empty()).then_some(build_name),
        (!slug.is_empty()).then_some(slug),
    ]).to_string();
    let name = if name.is_empty() { "unknown".to_string() } else { name };
    let display = if build_name.is_empty() { name.clone() } else { build_name.to_string() };
    let version = first_text(&[
        local.map(|value| text(value, "version")),
        queue.map(|value| text(value, "revision")),
        registry.map(|value| text(value, "revision")),
    ]).to_string();
    let version = if version.is_empty() && local.is_some() { "local".to_string() } else { version };
    let sha256 = first_text(&[
        local.map(|value| text(value, "sha256")),
        registry.map(|value| text(value, "sha256")),
    ]).to_string();
    let commit = first_text(&[
        local.map(|value| text(value, "commit")),
        queue.map(|value| text(value, "commit")),
        registry.map(|value| text(value, "commit")),
        (!sha256.is_empty()).then_some(sha256.as_str()),
    ]).to_string();
    let exe = first_text(&[
        local.map(|value| text(value, "exe")),
        queue.map(|value| text(value, "exe_path")),
        registry.map(|value| text(value, "exe")),
    ]).to_string();
    let run_exe = first_text(&[
        local.map(|value| text(value, "runExe")),
        queue.map(|value| text(value, "runExe")),
        registry.map(|value| text(value, "runExe")),
        (!exe.is_empty()).then(|| Path::new(&exe).file_name().and_then(|name| name.to_str()).unwrap_or("")),
    ]).to_string();
    let mut info = serde_json::Map::new();
    info.insert("name".to_string(), json!(name));
    info.insert("display".to_string(), json!(display));
    info.insert("source".to_string(), json!(source));
    info.insert("version".to_string(), json!(version));
    info.insert("commit".to_string(), json!(commit));
    info.insert("exe".to_string(), json!(exe));
    info.insert("runExe".to_string(), json!(run_exe));
    info.insert("ready".to_string(), json!(true));
    if let Some(local) = local {
        info.insert("local".to_string(), json!(true));
        let sha = text(local, "sha256");
        if !sha.is_empty() { info.insert("sha256".to_string(), json!(sha)); }
    }
    Value::Object(info)
}

/// The ZIP's name with the build's name of `build-info.json`, when that is another one than Meridian's own (`slug`).
fn named_like_its_release(target: PathBuf, slug: &str, build_info: &Value) -> PathBuf {
    let (name, file) = (text(build_info, "slug"), target.file_name().unwrap_or_default().to_string_lossy().into_owned());
    match file.strip_prefix(slug).filter(|rest| rest.starts_with('-') && !slug.is_empty() && !name.is_empty() && name != slug) {
        Some(rest) => target.with_file_name(format!("{name}{rest}")),
        None => target,
    }
}

/// The game's output as `measured/<run>/victory.log`, where the upload bot looks for the graphics card. Its line
/// has the form of the logs that the bot knows. The card is the one the game itself names, else the PC's first real one.
fn log_for_bots(stdout: &str, pc_info: &Value) -> String {
    let named = stdout.lines().filter_map(|line| line.strip_prefix("gpu ")).find_map(|rest| rest.split_once(" (vendor")).map(|(card, _)| card.trim());
    let card = named.or_else(|| pc_info["gpus"][0]["name"].as_str().map(str::trim)).filter(|card| !card.is_empty());
    match card.filter(|_| !stdout.contains("adapter=") && !stdout.contains("adapter name=")) {
        Some(card) => format!("adapter={card} adapter_index=0\nThe line above was added by Meridian. The game's own output follows.\n{stdout}"),
        None => stdout.to_string(),
    }
}

/// The build's name in freecam.json of the ZIP. Upload bots take a commit at its end for the version, so the mark of
/// the program (six digits of its SHA-256) makes way for the release's commit, or for nothing when that is unknown.
/// A build that the user added by hand has no slug in `build_info`: `flown` is the one that its flight has.
fn slug_for_bots(build_info: &Value, flown: &str) -> String {
    let (slug, commit) = (text(build_info, "slug"), text(build_info, "commit"));
    let slug = if slug.is_empty() { flown } else { slug };
    let hex = |word: &str| word.chars().all(|c| c.is_ascii_hexdigit());
    let name = slug.rsplit_once('-').filter(|(_, mark)| mark.len() == 6 && hex(mark)).map_or(slug, |(name, _)| name);
    if commit.len() == 40 && hex(commit) { format!("{name}-{}", &commit[..6]) } else { name.to_string() }
}

fn write_with(flight: &Path, metadata: &Metadata) -> Result<(PathBuf, Vec<String>), String> {
    let summary = read_json(&flight.join("freecam.json")).unwrap_or(Value::Null);
    let target = path_for(flight).map(|target| named_like_its_release(target, text(&summary, "slug"), &metadata.build_info))
        .ok_or_else(|| format!("Not a flight folder: {}", flight.display()))?;
    let failed = |err: io::Error| format!("Could not write {}: {}", target.display(), err);
    let mut points = crate::flight_points::of(flight, &summary);
    if summary.is_object() { points.push(("REVIEW.txt".to_string(), crate::fidelity::review(&summary))); }
    let measured = flight.join("measured");
    if let Some(page) = crate::flight_report::page(&summary, &crate::quality::of(&measured), &crate::quality::of_round(&measured)) { points.push(("report.html".to_string(), page)); }
    // freecam.json in the ZIP names the build as build-info.json does.
    let (name, display) = (slug_for_bots(&metadata.build_info, text(&summary, "slug")), text(&metadata.build_info, "display"));
    let renamed = (summary.is_object() && !name.is_empty() && name != text(&summary, "slug")).then(|| {
        let mut copy = summary.clone();
        copy["slug"] = json!(name);
        if !display.is_empty() { copy["build"] = json!(display); }
        serde_json::to_string_pretty(&copy).unwrap_or_default()
    });
    fs::create_dir_all(target.parent().unwrap_or(flight)).map_err(failed)?;
    // Under another name first, so a ZIP with the right name is always whole.
    let part = target.with_extension("zip.part");
    let mut unread = Vec::new();
    let written = (|| -> io::Result<()> {
        let mut zip = zip::ZipWriter::new(File::create(&part)?);
        let mut sums = Vec::new();
        let mut add = |name: &str, body: &[u8]| -> io::Result<()> {
            sums.push((name.to_string(), crate::verify::sha256(body)));
            zip.start_file(name, SimpleFileOptions::default())?;
            zip.write_all(body)
        };
        for (name, value) in [("build-info.json", &metadata.build_info), ("pc-info.json", &metadata.pc_info)] {
            let body = serde_json::to_string_pretty(value)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            let body = crate::issue_report::clean_copy(&body);
            add(name, body.as_bytes())?;
        }
        for (name, body) in &points {
            if !name.ends_with(".csv") { add(name, crate::issue_report::clean_copy(body).as_bytes())?; } else { add(name, body.as_bytes())?; }
        }
        let mut has_measured_victory_log = false;
        let mut measured_game_stdout: Option<String> = None;
        for file in files(flight, &mut unread) {
            let name = file.strip_prefix(flight).unwrap_or(&file).to_string_lossy().replace('\\', "/");
            if name.eq_ignore_ascii_case("build-info.json") || name.eq_ignore_ascii_case("pc-info.json") || points.iter().any(|(point, _)| name.eq_ignore_ascii_case(point)) {
                continue;
            }
            if name.starts_with("measured/") && name.ends_with("/victory.log") {
                has_measured_victory_log = true;
            }
            let body = match fs::read(&file) {
                Ok(_) if name == "freecam.json" && renamed.is_some() => renamed.clone().unwrap_or_default().into_bytes(),
                Ok(body) => body,
                Err(_) => { unread.push(name); continue; }
            };
            if name == "measured/run/game-stdout.txt" {
                measured_game_stdout = Some(crate::issue_report::clean_copy(&String::from_utf8_lossy(&body)));
            }
            if has_extension(&file, &CLEANED) {
                add(&name, crate::issue_report::clean_copy(&String::from_utf8_lossy(&body)).as_bytes())?;
            } else {
                add(&name, &body)?;
            }
        }
        if let (false, Some(stdout)) = (has_measured_victory_log, &measured_game_stdout) {
            add("measured/run/victory.log", log_for_bots(stdout, &metadata.pc_info).as_bytes())?;
        }
        zip.start_file(crate::verify::SUMS, SimpleFileOptions::default())?;
        zip.write_all(crate::verify::sums(&sums).as_bytes())?;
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
        } else if entry.file_name().eq_ignore_ascii_case(crate::background::NAMES_FILE) {
            // The names of the programs on this PC are nobody else's business.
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

    fn test_metadata() -> Metadata {
        Metadata {
            build_info: json!({
                "name": "demo", "display": "Demo", "source": "https://example.invalid/demo",
                "version": "v1", "commit": "0123456789abcdef", "ready": true,
                "exe": "C:\\Users\\Jane Doe\\demo.exe"
            }),
            pc_info: json!({
                "cpu": "Test CPU", "cores": 8, "threads": 16,
                "gpus": [{"name": "Test GPU", "driver": "1.2.3"}]
            }),
        }
    }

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

        let (zip, unread) = write_with(&flight, &test_metadata()).unwrap();
        assert_eq!(zip, dir.0.join("zips").join("demo-ss-freecam-20261222T174759Z.zip"));
        assert_eq!((Some(&zip), unread.len()), (path_for(&flight).as_ref(), 0));
        let mut archive = zip::ZipArchive::new(File::open(&zip).unwrap()).unwrap();
        let names: Vec<String> = archive.file_names().map(str::to_string).collect();
        let part = "warmup/20261222T174817Z-0b4a5fb0";
        for name in ["build-info.json".to_string(), "pc-info.json".to_string(), "freecam.json".to_string(),
            format!("{part}/run.json"), format!("{part}/victory.log"), format!("{part}/presents.csv"),
            format!("{part}/metrics/virage.jsonl")] {
            assert!(names.contains(&name), "{name} in {names:?}");
        }
        assert_eq!(names.len(), 9, "{names:?}");
        let mut review = String::new();
        archive.by_name("REVIEW.txt").unwrap().read_to_string(&mut review).unwrap();
        assert!(review.starts_with("Notes for reviewers\n") && review.contains("Fidelity: not counted"), "{review}");
        for name in ["run.json", "victory.log"] {
            let mut text = String::new();
            archive.by_name(&format!("{part}/{name}")).unwrap().read_to_string(&mut text).unwrap();
            assert!(!text.contains("Jane") && text.contains("<user>"), "{text}");
            if name == "run.json" { serde_json::from_str::<serde_json::Value>(&text).unwrap(); }
        }
        let mut build_info = String::new();
        archive.by_name("build-info.json").unwrap().read_to_string(&mut build_info).unwrap();
        assert!(!build_info.contains("Jane") && build_info.contains("<user>"), "{build_info}");
        let parsed: Value = serde_json::from_str(&build_info).unwrap();
        assert_eq!(parsed["name"], json!("demo"));
        let mut pc_info = String::new();
        archive.by_name("pc-info.json").unwrap().read_to_string(&mut pc_info).unwrap();
        let parsed: Value = serde_json::from_str(&pc_info).unwrap();
        assert_eq!(parsed["cpu"], json!("Test CPU"));
        // A second time writes over the first one and leaves nothing behind.
        write_with(&flight, &test_metadata()).unwrap();
        assert_eq!(fs::read_dir(dir.0.join("zips")).unwrap().count(), 1);
    }

    #[test]
    fn a_build_added_as_a_program_is_named_by_its_build_txt() {
        let dir = crate::build_repairs::ScratchFolder::new("flightrelease").unwrap();
        let bin = dir.0.join("Larp").join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(dir.0.join("build-info")).unwrap();
        fs::write(bin.join("larp.exe"), "MZ program").unwrap();
        let project = json!({"build_dir": dir.0.to_string_lossy(), "local_builds": [{"slug": "larp-1a2b3c", "name": "larp", "exe": bin.join("larp.exe").to_string_lossy(), "version": "local"}]});
        fs::write(dir.0.join("build-info/larp-1a2b3c.json"), r#"{"name":"larp-1a2b3c","display":"larp","commit":"local"}"#).unwrap();
        let info = || build_info_for(&project, "larp-1a2b3c", "larp");
        assert_eq!((&info()["display"], info().get("source")), (&json!("larp"), None));

        let note = |sha: &str| fs::write(dir.0.join("Larp/BUILD.txt"), format!("LarpRTX - Windows\nNot official: https://github.com/someone/larp-rtx (a fork).\nTag: v0.4.2\nCommit: c5d6ac5563a8796e2e99729f030262d3ca98a40c\nlarp.exe SHA-256: {sha}\n")).unwrap();
        note(&"AB".repeat(32));
        assert_eq!(info().get("source"), None, "a BUILD.txt of another program");
        let sha = crate::sha256_file(&bin.join("larp.exe"));
        note(&sha.to_uppercase());
        for (key, value) in [("name", "larp-rtx-1a2b3c"), ("slug", "larp-rtx-1a2b3c"), ("display", "larp-rtx"), ("source", "https://github.com/someone/larp-rtx"), ("version", "v0.4.2"), ("commit", "c5d6ac5563a8796e2e99729f030262d3ca98a40c"), ("sha256", sha.as_str())] {
            assert_eq!(info()[key], json!(value), "{key}");
        }

        let flight = dir.0.join("20261225T195847Z-larp-1a2b3c-series-s");
        fs::create_dir_all(&flight).unwrap();
        fs::write(flight.join("freecam.json"), r#"{"slug":"larp-1a2b3c","build":"larp","status":"complete"}"#).unwrap();
        assert_eq!(path_for(&flight).unwrap().file_name().unwrap(), "larp-1a2b3c-ss-freecam-20261225T195847Z.zip");
        for _ in 0..2 {
            let (zip, _) = write(&flight, &project).unwrap();
            assert_eq!(zip.file_name().unwrap(), "larp-rtx-1a2b3c-ss-freecam-20261225T195847Z.zip");
            assert_eq!(path_for(&flight).unwrap(), zip);
            let mut text = String::new();
            zip::ZipArchive::new(File::open(&zip).unwrap()).unwrap().by_name("freecam.json").unwrap().read_to_string(&mut text).unwrap();
            let named: Value = serde_json::from_str(&text).unwrap();
            assert_eq!((&named["slug"], &named["build"], &named["status"]), (&json!("larp-rtx-c5d6ac"), &json!("larp-rtx"), &json!("complete")));
        }
    }

    #[test]
    fn the_log_names_the_graphics_card_for_the_upload_bot() {
        let pc = json!({"gpus": [{"name": "Other GPU"}]});
        assert!(log_for_bots("os  Windows\ngpu     NVIDIA GeForce RTX 5070 (vendor 0x10de), driver 1\n", &pc).starts_with("adapter=NVIDIA GeForce RTX 5070 adapter_index=0\n"));
        assert!(log_for_bots("nothing\n", &pc).starts_with("adapter=Other GPU adapter_index=0\n"));
        assert_eq!(log_for_bots("nothing\n", &json!({})), "nothing\n");
        assert_eq!(log_for_bots("adapter name=A luid=1\n", &pc), "adapter name=A luid=1\n");
        assert_eq!(slug_for_bots(&json!({"slug": "revive-1372d7", "commit": "local"}), "other-123456"), "revive");
        assert_eq!(slug_for_bots(&json!({"slug": "clancy-larp", "commit": ""}), ""), "clancy-larp");
        let by_hand = json!({"name": "ReVIve", "commit": "4283796460331425ed7b4b6444fb616d304b6090"});
        assert_eq!(slug_for_bots(&by_hand, "revive-503430"), "revive-428379");
        assert_eq!(slug_for_bots(&json!({}), "revive-503430"), "revive");
    }

    #[test]
    fn a_zip_is_named_like_the_kits_and_an_older_one_is_still_found() {
        assert_eq!(zip_name("20261225T195847Z-larp-6a9850-series-s").unwrap(), "larp-6a9850-ss-freecam-20261225T195847Z");
        assert_eq!(zip_name("20261225T195847Z-larp-6a9850-series-x").unwrap(), "larp-6a9850-sx-freecam-20261225T195847Z");
        assert_eq!((zip_name("20261225T195847Z-larp-6a9850"), zip_name("20261225T195847Z-series-s")), (None, None));
        let dir = crate::build_repairs::ScratchFolder::new("flightname").unwrap();
        let flight = dir.0.join("20261225T195847Z-larp-series-x");
        fs::create_dir_all(dir.0.join("zips")).unwrap();
        assert_eq!(path_for(&flight).unwrap().file_name().unwrap(), "larp-sx-freecam-20261225T195847Z.zip");
        let older = dir.0.join("zips").join("20261225T195847Z-larp-series-x.zip");
        fs::write(&older, "PK").unwrap();
        assert_eq!(path_for(&flight).unwrap(), older);
    }

    #[test]
    fn build_info_comes_from_work_then_local_build_record() {
        let dir = crate::build_repairs::ScratchFolder::new("flightmeta").unwrap();
        fs::create_dir_all(dir.0.join("build-info")).unwrap();
        let project = json!({
            "build_dir": dir.0.to_string_lossy(),
            "local_builds": [{
                "exe": "C:\\builds\\mothercore-run\\mothercore.exe",
                "name": "mothercore",
                "sha256": "753bc6eceda821d259360e9b75a618af3f36b62e7f5d211ab47383bc61fb2d26",
                "slug": "mothercore-753bc6",
                "version": "local"
            }]
        });
        fs::write(dir.0.join("build-info").join("dagorhir.json"),
            r#"{"name":"dagorhir","display":"Dagorhir","version":"v0.4.1","commit":"0c936088","ready":true}"#).unwrap();
        assert_eq!(build_info_for(&project, "dagorhir", "Dagorhir")["display"], json!("Dagorhir"));
        assert_eq!(build_info_for(&project, "dagorhir", "Dagorhir")["version"], json!("v0.4.1"));

        let local = build_info_for(&project, "mothercore-753bc6", "mothercore");
        assert_eq!(local["name"], json!("mothercore"));
        assert_eq!(local["display"], json!("mothercore"));
        assert_eq!(local["version"], json!("local"));
        assert_eq!(local["commit"], json!("753bc6eceda821d259360e9b75a618af3f36b62e7f5d211ab47383bc61fb2d26"));
        assert_eq!(local["sha256"], json!("753bc6eceda821d259360e9b75a618af3f36b62e7f5d211ab47383bc61fb2d26"));
        assert_eq!(local["runExe"], json!("mothercore.exe"));
        assert_eq!(local["local"], json!(true));
        assert_eq!(local["ready"], json!(true));
    }
}
