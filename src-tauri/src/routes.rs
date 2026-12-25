//! The files that `meridian-runner` flies: tracks, which are several zones in one start of the game, and single routes. Tracks
//! and some routes come with it, and routes recorded on this PC are in `<work folder>\freecam\routes`. `CONTRACT.md` of the
//! runner describes the formats.
use super::*;

/// Where recordings are saved.
pub(crate) fn own_folder(project: &Value) -> PathBuf { freecam_run::flights_root(project).join("routes") }

/// What a flight flies.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Route {
    pub file: PathBuf,
    pub name: String,
    /// Several zones, and not a single route.
    pub track: bool,
    pub zones: usize,
}

/// A JSON file with the format number that this Meridian knows.
fn read_json(path: &Path) -> Option<Value> {
    let value: Value = serde_json::from_str(fs::read_to_string(path).ok()?.trim_start_matches('\u{feff}')).ok()?;
    (value["schema"] == 1).then_some(value)
}

fn seconds(route: &Value) -> Option<f64> { route["samples"].as_array()?.last()?["t"].as_f64() }

/// The tracks and routes of one folder, tracks first, each sorted by name. A file that is neither is left out, and so is a
/// track without one of its routes.
fn read_folder(folder: &Path, bundled: bool) -> Vec<Value> {
    let mut found: Vec<Value> = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")))
        .filter_map(|path| {
            let read = read_json(&path)?;
            let about = |track: bool, zones: usize, seconds: f64, first: &Value| Some(json!({"file": display_path(&path), "name": path.file_stem()?.to_string_lossy(),
                "track": track, "zones": zones, "seconds": seconds, "time_of_day": first["time_of_day"], "weather": first["weather"], "bundled": bundled}));
            let Some(zones) = read["zones"].as_array() else { return about(false, 1, seconds(&read)?, &read) };
            let routes = zones.iter().map(|zone| read_json(&folder.join(zone["route"].as_str()?))).collect::<Option<Vec<_>>>()?;
            about(true, routes.len(), routes.iter().map(seconds).sum::<Option<f64>>()?, routes.first()?)
        }).collect();
    found.sort_by_key(|route| (route["track"] != true, route["name"].as_str().unwrap_or("").to_lowercase()));
    found
}

/// All tracks and routes: first the ones that come with the runner, then the recorded ones.
pub(crate) fn list(project: &Value, runner: Option<&Path>) -> Vec<Value> {
    let mut routes = runner.and_then(Path::parent).map(|dir| read_folder(&dir.join("routes"), true)).unwrap_or_default();
    routes.extend(read_folder(&own_folder(project), false));
    routes
}

fn route(entry: &Value) -> Option<Route> {
    Some(Route { file: PathBuf::from(entry["file"].as_str()?), name: entry["name"].as_str()?.to_string(), track: entry["track"] == true,
        zones: entry["zones"].as_u64()? as usize })
}

/// The one to fly: the chosen one, or else the first.
pub(crate) fn chosen(project: &Value, routes: &[Value]) -> Option<Route> {
    let wanted = project["freecam_route"].as_str().unwrap_or("");
    routes.iter().find(|route| route["file"] == wanted).or(routes.first()).and_then(route)
}

/// The one with this name.
pub(crate) fn named(routes: &[Value], name: &str) -> Option<Route> {
    routes.iter().find(|route| route["name"].as_str().is_some_and(|own| own.eq_ignore_ascii_case(name.trim()))).and_then(route)
}

/// `route`: a file of the list.
#[tauri::command]
pub(crate) fn set_freecam_route(route: String) -> Result<Value, String> {
    let mut st = read_state();
    let idx = active_index(&st);
    st["projects"][idx]["freecam_route"] = json!(route.trim());
    write_state(&st)?;
    Ok(json!({"ok": true}))
}

/// Deletes a recorded route and its CSV file. Routes that come with the runner stay.
fn delete(own: &Path, file: &Path) -> Result<(), String> {
    let real = |path: &Path| fs::canonicalize(path).ok();
    let is_json = file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    if !is_json || real(own).is_none() || file.parent().and_then(real) != real(own) { return Err("Only a recorded route can be deleted.".into()); }
    fs::remove_file(file).map_err(|err| format!("Could not delete {}: {}", display_path(file), err))?;
    let _ = fs::remove_file(file.with_extension("csv"));
    Ok(())
}

#[tauri::command]
pub(crate) fn delete_route(file: String) -> Value {
    match delete(&own_folder(active_project(&read_state())), Path::new(file.trim())) {
        Ok(()) => json!({"ok": true}),
        Err(message) => json!({"ok": false, "message": message}),
    }
}

/// The line for the runner's stdin. A name must not bring a second command along.
pub(crate) fn order(what: &str, name: &str) -> Result<String, String> {
    let name = name.trim();
    match what {
        "record" | "end" | "discard" | "stop" => Ok(what.to_string()),
        "save" if name.chars().any(char::is_control) => Err("A route name must be one line.".into()),
        "save" => Ok(format!("save {name}").trim_end().to_string()),
        _ => Err("Unknown command for the recorder.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(file: &Path, seconds: f64) {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, json!({"schema": 1, "time_of_day": "12:00", "weather": "CLEAR", "samples": [{"t": 0.0}, {"t": seconds}]}).to_string()).unwrap();
    }

    #[test]
    fn tracks_go_first_and_recorded_routes_last() {
        let dir = build_repairs::ScratchFolder::new("routes").unwrap();
        let project = json!({"build_dir": dir.0.to_string_lossy()});
        let (own, runner) = (own_folder(&project), dir.0.join("runner/meridian-runner.exe"));
        assert!(chosen(&project, &list(&project, Some(&runner))).is_none());
        route(&own.join("Pier.json"), 30.0);
        route(&own.join("beach.json"), 20.0);
        fs::write(own.join("notes.json"), "{}").unwrap();
        let bundled = runner.with_file_name("routes");
        route(&bundled.join("coast.json"), 60.0);
        route(&bundled.join("house.json"), 46.0);
        let track = |name: &str, routes: [&str; 2]| fs::write(bundled.join(name), json!({"schema": 1, "zones": [{"route": routes[0]}, {"route": routes[1]}]}).to_string()).unwrap();
        track("meridian-city.json", ["coast.json", "house.json"]);
        track("broken.json", ["coast.json", "gone.json"]);
        let routes = list(&project, Some(&runner));
        assert_eq!(routes.iter().map(|r| r["name"].as_str().unwrap()).collect::<Vec<_>>(), ["meridian-city", "coast", "house", "beach", "Pier"]);
        assert_eq!((&routes[0]["seconds"], &routes[0]["zones"], &routes[0]["track"], &routes[0]["time_of_day"]), (&json!(106.0), &json!(2), &json!(true), &json!("12:00")));
        assert_eq!((&routes[3]["seconds"], &routes[3]["zones"], &routes[3]["bundled"], &routes[1]["bundled"]), (&json!(20.0), &json!(1), &json!(false), &json!(true)));
        assert_eq!(chosen(&json!({"freecam_route": routes[4]["file"]}), &routes).unwrap().name, "Pier");
        let first = chosen(&json!({"freecam_route": "D:/gone.json"}), &routes).unwrap();
        assert_eq!((first.name.as_str(), first.track, first.zones), ("meridian-city", true, 2));
        assert_eq!(named(&routes, " HOUSE ").unwrap().file, bundled.join("house.json"));
        assert!(named(&routes, "virage-reference").is_none());
    }

    #[test]
    fn only_recorded_routes_can_be_deleted() {
        let dir = build_repairs::ScratchFolder::new("routes-delete").unwrap();
        let (own, other) = (dir.0.join("own"), dir.0.join("other/station-pan.json"));
        route(&own.join("pier.json"), 30.0);
        route(&other, 60.0);
        fs::write(own.join("pier.csv"), "t").unwrap();
        fs::write(own.join("notes.txt"), "keep").unwrap();
        for wrong in [other.clone(), own.join("../other/station-pan.json"), own.join("notes.txt")] { assert!(delete(&own, &wrong).is_err(), "{}", wrong.display()); }
        delete(&own, &own.join("pier.json")).unwrap();
        assert!(other.is_file() && own.join("notes.txt").is_file() && !own.join("pier.json").exists() && !own.join("pier.csv").exists());
    }

    #[test]
    fn a_name_cannot_smuggle_in_a_second_command() {
        assert_eq!(order("save", " Pier at noon "), Ok("save Pier at noon".into()));
        assert_eq!(order("save", ""), Ok("save".into()));
        assert_eq!(order("record", "ignored"), Ok("record".into()));
        assert!(order("save", "a\nstop").is_err());
        assert!(order("fly", "").is_err());
    }
}
