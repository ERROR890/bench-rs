//! The route files of `meridian-runner`: the ones that come with it and the ones recorded on this PC, in
//! `<work folder>\freecam\routes`. `CONTRACT.md` of the runner describes the format.
use super::*;

/// Where recordings are saved.
pub(crate) fn own_folder(project: &Value) -> PathBuf { freecam_run::flights_root(project).join("routes") }

/// The routes of one folder, sorted by name. A file that is no route is left out.
fn read_folder(folder: &Path, bundled: bool) -> Vec<Value> {
    let mut found: Vec<Value> = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")))
        .filter_map(|path| {
            let route: Value = serde_json::from_str(fs::read_to_string(&path).ok()?.trim_start_matches('\u{feff}')).ok()?;
            let seconds = route["samples"].as_array()?.last()?["t"].as_f64().filter(|_| route["schema"] == 1)?;
            Some(json!({"file": display_path(&path), "name": path.file_stem()?.to_string_lossy(), "seconds": seconds,
                "time_of_day": route["time_of_day"], "weather": route["weather"], "bundled": bundled}))
        }).collect();
    found.sort_by_key(|route| route["name"].as_str().unwrap_or("").to_lowercase());
    found
}

/// All routes: first the recorded ones, then the ones that come with the runner.
pub(crate) fn list(project: &Value, runner: Option<&Path>) -> Vec<Value> {
    let mut routes = read_folder(&own_folder(project), false);
    routes.extend(runner.and_then(Path::parent).map(|dir| read_folder(&dir.join("routes"), true)).unwrap_or_default());
    routes
}

/// The route to fly: the chosen one, or else the first.
pub(crate) fn chosen(project: &Value, routes: &[Value]) -> Option<PathBuf> {
    let wanted = project["freecam_route"].as_str().unwrap_or("");
    let route = routes.iter().find(|route| route["file"] == wanted).or(routes.first())?;
    route["file"].as_str().map(PathBuf::from)
}

/// `backend`: "native" or "runner". `route`: a file of the list, or empty to leave the choice as it is.
#[tauri::command]
pub(crate) fn set_freecam_backend(backend: String, route: String) -> Result<Value, String> {
    if crate::flight_backend::Program::named(&backend).is_none() { return Ok(json!({"ok": false, "message": "Unknown flight program."})); }
    let mut st = read_state();
    let idx = active_index(&st);
    st["projects"][idx]["freecam_backend"] = json!(backend);
    if !route.trim().is_empty() { st["projects"][idx]["freecam_route"] = json!(route.trim()); }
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
    fn recorded_routes_go_before_the_bundled_ones() {
        let dir = build_repairs::ScratchFolder::new("routes").unwrap();
        let project = json!({"build_dir": dir.0.to_string_lossy()});
        let (own, runner) = (own_folder(&project), dir.0.join("runner/meridian-runner.exe"));
        assert!(chosen(&project, &list(&project, Some(&runner))).is_none());
        route(&own.join("Pier.json"), 30.0);
        route(&own.join("beach.json"), 20.0);
        fs::write(own.join("notes.json"), "{}").unwrap();
        route(&runner.with_file_name("routes").join("station-pan.json"), 60.0);
        let routes = list(&project, Some(&runner));
        assert_eq!(routes.iter().map(|r| r["name"].as_str().unwrap()).collect::<Vec<_>>(), ["beach", "Pier", "station-pan"]);
        assert_eq!((&routes[0]["seconds"], &routes[0]["bundled"], &routes[2]["bundled"]), (&json!(20.0), &json!(false), &json!(true)));
        assert_eq!(chosen(&json!({"freecam_route": routes[2]["file"]}), &routes).unwrap().file_name().unwrap(), "station-pan.json");
        assert_eq!(chosen(&json!({"freecam_route": "D:/gone.json"}), &routes).unwrap().file_name().unwrap(), "beach.json");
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
