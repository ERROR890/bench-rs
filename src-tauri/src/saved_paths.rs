//! Reuses the game and build folder of one saved project in another.
use super::*;

fn text<'a>(project: &'a Value, key: &str) -> &'a str {
    project[key].as_str().unwrap_or_default()
}

fn is_file(path: &str) -> bool {
    Path::new(path).is_absolute() && Path::new(path).is_file()
}

fn is_folder(path: &str) -> bool {
    Path::new(path).is_absolute() && Path::new(path).is_dir()
}

fn is_program(path: &str) -> bool {
    is_file(path) && (!cfg!(windows) || path.to_ascii_lowercase().ends_with(".exe"))
}

/// Fills the empty game and build folder of `project` from `saved`. The build folder only goes along with
/// the same game, because its builds are linked to that game's files.
pub fn fill_empty(project: &mut Value, saved: &Value) {
    if !project.is_object() {
        *project = json!({});
    }
    let (game, folder) = (text(saved, "game"), text(saved, "build_dir"));
    if !is_program(game) {
        return;
    }
    if text(project, "game").is_empty() {
        project["game"] = json!(game);
    }
    let same_game = Path::new(text(project, "game")) == Path::new(game);
    if same_game && text(project, "build_dir").is_empty() && is_folder(folder) {
        project["build_dir"] = json!(folder);
    }
}

/// The paths to offer for `projects[active]`, when the other projects leave no doubt which ones. Paths whose
/// folder already holds builds for this kit come before paths that only exist.
pub fn suggestion(projects: &[Value], active: usize) -> Option<Value> {
    let project = projects.get(active)?;
    let (mut with_builds, mut without) = (Vec::new(), Vec::new());
    for (index, saved) in projects.iter().enumerate() {
        let mut filled = project.clone();
        if index != active {
            fill_empty(&mut filled, saved);
        }
        let (game, folder) = (text(&filled, "game"), text(&filled, "build_dir"));
        if index == active || !is_file(game) || !is_folder(folder) {
            continue;
        }
        let mut offer = json!({"game": game, "build_dir": folder});
        let builds = match text(&filled, "mode") {
            "activity" => kit_runner::installed_ids(&filled),
            _ => Vec::new(),
        };
        if builds.len() == 1 && text(&filled, "only").is_empty() {
            offer["only"] = json!(builds[0]);
        }
        let group = if builds.is_empty() { &mut without } else { &mut with_builds };
        if !group.contains(&offer) {
            group.push(offer);
        }
    }
    let mut offers = if with_builds.is_empty() { without } else { with_builds };
    if offers.len() == 1 { offers.pop() } else { None }
}
