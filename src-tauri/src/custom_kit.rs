//! Kits that describe themselves in `benchkit.json`: how to compile the build and which benchmarks to start.
//! Dora checks that file, fills in the folders, and hands the finished plan to its own collector.
use super::*;

const THIS_SYSTEM: &str = std::env::consts::OS;
const MANIFEST_LIMIT: u64 = 256 * 1024;

/// The names a kit may write in braces, with the text that takes their place.
#[derive(Clone)]
struct Placeholders(Vec<(&'static str, String)>);

impl Placeholders {
    fn of(project: &Value) -> Result<Self, String> {
        let manifest = kit_manifest_path(project)?;
        let kit = manifest
            .parent()
            .ok_or("The kit has no folder.")?
            .to_path_buf();
        let chosen = |key: &str| {
            let text = project[key].as_str().unwrap_or("").trim();
            (!text.is_empty()).then(|| PathBuf::from(text))
        };
        let folder = |key: &str, setting: &str| {
            let folder = chosen(key).unwrap_or_else(|| kit.clone());
            if folder.is_absolute() && folder.is_dir() {
                Ok(folder)
            } else {
                Err(format!(
                    "{setting} is not a folder on this PC: {}. Change it in Settings.",
                    folder.display()
                ))
            }
        };
        let build = folder("build_dir", "The build destination")?;
        let source = folder("source", "The source of this custom kit")?;
        let game = chosen("game").unwrap_or_default();
        let game_dir = game
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(&build);
        let text = |path: &Path| path.to_string_lossy().into_owned();
        Ok(Self(vec![
            ("game_dir", text(game_dir)),
            ("game", text(&game)),
            ("kit", text(&kit)),
            ("source", text(&source)),
            ("build", text(&build)),
        ]))
    }

    fn with(&self, output: &Path, run: &str) -> Self {
        let mut all = self.clone();
        all.0
            .push(("output", output.to_string_lossy().into_owned()));
        all.0.push(("run", run.to_owned()));
        all
    }

    fn get(&self, name: &str) -> Option<&str> {
        let (_, text) = self.0.iter().find(|(known, _)| *known == name)?;
        Some(text)
    }

    /// Fills in the known names. Text that was filled in is not searched again, and unknown names stay.
    fn fill(&self, text: &str) -> String {
        let mut filled = String::new();
        let mut rest = text;
        while let Some((before, inside)) = rest.split_once('{') {
            filled.push_str(before);
            let known = inside
                .split_once('}')
                .and_then(|(name, after)| Some((self.get(name)?, after)));
            rest = match known {
                Some((replacement, after)) => {
                    filled.push_str(replacement);
                    after
                }
                None => {
                    filled.push('{');
                    inside
                }
            };
        }
        filled + rest
    }
}

/// What to start, where, and with which extra environment variables.
struct Launch {
    words: Vec<String>,
    folder: PathBuf,
    variables: std::collections::BTreeMap<String, String>,
}

impl Launch {
    /// `usual` is the command of an entry that has none of its own.
    fn read(entry: &Value, names: &Placeholders, usual: &[&str]) -> Result<Self, String> {
        let words: Vec<String> = match for_this_system(entry, "platform_commands", "command") {
            None => usual.iter().map(|word| names.fill(word)).collect(),
            Some(command) => command
                .as_array()
                .and_then(|words| words.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
                .ok_or("In benchkit.json, write each command as a list of texts.")?
                .into_iter()
                .map(|word| names.fill(word))
                .collect(),
        };
        if words
            .first()
            .is_none_or(|program| program.trim().is_empty())
        {
            return Err(
                "There is no program to start. Set a command in benchkit.json, or the game in Settings."
                    .into(),
            );
        }
        let folder = PathBuf::from(names.fill(entry["cwd"].as_str().unwrap_or("{build}")));
        if !(folder.is_absolute() && folder.is_dir()) {
            return Err(format!(
                "benchkit.json starts a program in a folder that is not there: {}",
                folder.display()
            ));
        }
        let mut variables = std::collections::BTreeMap::new();
        if let Some(wanted) = entry.get("environment") {
            let wrong = "In benchkit.json, environment has to map names to texts.";
            for (name, value) in wanted.as_object().ok_or(wrong)? {
                variables.insert(name.clone(), names.fill(value.as_str().ok_or(wrong)?));
            }
        }
        Ok(Self {
            words,
            folder,
            variables,
        })
    }
}

/// An entry's value for this operating system, or else the one for all systems.
fn for_this_system<'a>(entry: &'a Value, per_system: &str, general: &str) -> Option<&'a Value> {
    let own = entry
        .get(per_system)
        .and_then(|systems| systems.get(THIS_SYSTEM));
    own.or_else(|| entry.get(general))
}

/// A run's ID names its files, so it has to be a file name on every system.
fn usable_id(id: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric();
    let device = {
        let id = id.to_ascii_uppercase();
        let port = id.strip_prefix("COM").or_else(|| id.strip_prefix("LPT"));
        ["CON", "PRN", "AUX", "NUL"].contains(&id.as_str())
            || port.is_some_and(|n| n.len() == 1 && n.starts_with(|c: char| c.is_ascii_digit()))
    };
    id.starts_with(plain)
        && id.len() <= 64
        && id.chars().all(|c| plain(c) || matches!(c, '-' | '_'))
        && !device
}

fn is_strictly_inside(path: &Path, folder: &Path) -> bool {
    let climbs = path
        .components()
        .any(|part| part == std::path::Component::ParentDir);
    !climbs && path != folder && path.starts_with(folder)
}

/// Turns one entry of `runs` into the form the collector takes: all names filled in, one command, one CSV path.
fn plan_run(
    mut entry: Value,
    id: &str,
    names: &Placeholders,
    output: &Path,
) -> Result<Value, String> {
    let names = names.with(output, id);
    let launch = Launch::read(&entry, &names, &["{game}"])?;
    let seconds = entry
        .get("duration_seconds")
        .map_or(Some(60.0), Value::as_f64);
    if !seconds.is_some_and(|seconds| seconds.is_finite() && seconds >= 1.0) {
        return Err(format!(
            "The run {id} needs a duration_seconds of 1 or more."
        ));
    }
    for key in ["save_source", "save_target"] {
        let Some(path) = entry[key].as_str().filter(|path| !path.is_empty()) else {
            continue;
        };
        let path = names.fill(path);
        if key == "save_target" && !is_strictly_inside(Path::new(&path), output) {
            return Err(format!(
                "The run {id} would copy its save outside its results. Start save_target with {{output}}/."
            ));
        }
        entry[key] = json!(path);
    }
    let frames = for_this_system(&entry, "platform_frame_csv", "frame_csv")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .map(|path| launch.folder.join(names.fill(path)));
    if let Some(frames) = frames {
        entry["platform_frame_csv"] = json!({ THIS_SYSTEM: frames });
    }
    entry["platform_commands"] = json!({ THIS_SYSTEM: launch.words });
    entry["cwd"] = json!(launch.folder);
    entry["environment"] = json!(launch.variables);
    Ok(entry)
}

/// The enabled benchmarks of a kit. `run` holds what they share; without `runs` there is one, called capture.
fn plan_runs(manifest: &Value, names: &Placeholders, output: &Path) -> Result<Vec<Value>, String> {
    let only = [json!({"id": "capture"})];
    let listed = manifest["runs"].as_array().map_or(&only[..], Vec::as_slice);
    let mut taken = HashSet::new();
    let mut plan = Vec::new();
    for own in listed {
        let mut fields = manifest["run"].as_object().cloned().unwrap_or_default();
        let own = own
            .as_object()
            .ok_or("In benchkit.json, runs has an entry that is not an object.")?;
        fields.extend(own.clone());
        let entry = Value::Object(fields);
        if entry["enabled"] == false {
            continue;
        }
        let id = entry["id"].as_str().unwrap_or("").to_owned();
        if !usable_id(&id) {
            return Err(format!(
                "\"{id}\" cannot name a run. Use up to 64 letters, digits, - and _ and start with a letter or digit."
            ));
        }
        if !taken.insert(id.to_ascii_lowercase()) {
            return Err(format!("benchkit.json has two runs named {id}."));
        }
        let entry = plan_run(entry, &id, names, output)?;
        if let Some(frames) = entry["platform_frame_csv"][THIS_SYSTEM].as_str() {
            // An old file would be read as this run's frames.
            if Path::new(frames).exists() || !taken.insert(format!("file {frames}")) {
                return Err(format!(
                    "The run {id} would reuse the frame file {frames}. Put {{output}} and {{run}} in its path."
                ));
            }
        }
        plan.push(entry);
    }
    if plan.is_empty() {
        return Err("benchkit.json has no enabled run.".into());
    }
    Ok(plan)
}

fn read_manifest(project: &Value) -> Result<Value, String> {
    let path = kit_manifest_path(project)?;
    let unreadable = |e: std::io::Error| format!("Could not read {}: {e}", path.display());
    if fs::metadata(&path).map_err(unreadable)?.len() > MANIFEST_LIMIT {
        return Err("benchkit.json is larger than 256 KB.".into());
    }
    validate_kit_manifest(&fs::read_to_string(&path).map_err(unreadable)?)
}

fn free_space_for(names: &Placeholders) -> Result<PathBuf, String> {
    let build = PathBuf::from(names.get("build").unwrap_or_default());
    crate::paths::check_space(&[&build])?;
    Ok(build)
}

/// The command that compiles a custom kit's build.
pub(super) fn build(project: &Value) -> Result<tokio::process::Command, String> {
    let names = Placeholders::of(project)?;
    let output = free_space_for(&names)?;
    let manifest = read_manifest(project)?;
    let launch = Launch::read(&manifest["build"], &names.with(&output, "build"), &[])?;
    let mut command = tokio::process::Command::new(&launch.words[0]);
    command
        .args(&launch.words[1..])
        .current_dir(launch.folder)
        .envs(launch.variables);
    Ok(command)
}

/// Puts the description of the collector's result format next to the results. They are complete without it.
fn add_result_schema(project: &Value, output: &Path) {
    const NAME: &str = "collection.schema.json";
    let schema = find_bundled_assets_root(project)
        .and_then(|assets| fs::File::open(assets.join("activity-bench-kit.zip")).ok())
        .and_then(|file| zip::ZipArchive::new(file).ok())
        .and_then(|mut kit| {
            let mut entry = kit
                .by_name(&format!("activity-bench-kit/universal/{NAME}"))
                .ok()?;
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).ok()?;
            Some(bytes)
        });
    if let Some(schema) = schema {
        let _ = fs::write(output.join(NAME), schema);
    }
}

/// Plans all runs of a custom kit, and the collector process that carries them out.
pub(super) fn run(project: &Value) -> Result<PreparedRun, String> {
    let names = Placeholders::of(project)?;
    let build = free_space_for(&names)?;
    let manifest = read_manifest(project)?;
    let output = build
        .join("benchmark-results")
        .join(format!("custom-{}", next_id()));
    let plan = plan_runs(&manifest, &names, &output)?;
    let interval = match manifest.get("sample_interval_seconds") {
        None => 1.0,
        Some(seconds) => seconds
            .as_f64()
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
            .ok_or("In benchkit.json, sample_interval_seconds has to be more than 0.")?,
    };
    let result_paths = plan
        .iter()
        .filter_map(|run| run["id"].as_str())
        .map(|id| output.join(format!("{id}.zip")))
        .collect();
    let plan = json!({"results_dir": output, "sample_interval_seconds": interval, "runs": plan});
    let plan_file = output.join("collector-config.json");
    fs::create_dir_all(&output)
        .and_then(|()| fs::write(&plan_file, format!("{plan:#}")))
        .map_err(|e| format!("Could not write {}: {e}", plan_file.display()))?;
    add_result_schema(project, &output);

    let dora =
        std::env::current_exe().map_err(|e| format!("Could not find Dora's own program: {e}"))?;
    let mut command = tokio::process::Command::new(dora);
    command
        .args(["--fairkit-collect", "--config"])
        .arg(&plan_file)
        .current_dir(&output)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    Ok(PreparedRun {
        command,
        result_paths,
        name: "Custom kit".into(),
        kit_label: "Custom kit".into(),
        disk_guard_gb: project_disk_guard_gb(project),
        guard_roots: vec![output.clone()],
        guard_stop_root: output,
        kit_outputs: Vec::new(),
        reset_paths: Vec::new(),
        pre_run_notes: Vec::new(),
        game_names: Vec::new(),
        target_slug: String::new(),
        item_id: None,
        pass_sequence: None,
        configured_heap_mb: None,
        use_kit3: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project with its own kit folder, deleted at the end of the test.
    fn project() -> (build_repairs::ScratchFolder, Value) {
        let dir = build_repairs::ScratchFolder::new("custom-kit").unwrap();
        let project = json!({"root": dir.0, "game": dir.0.join("game").join("play.exe")});
        (dir, project)
    }

    fn plan(manifest: Value) -> Result<Vec<Value>, String> {
        let (dir, project) = project();
        plan_runs(&manifest, &Placeholders::of(&project)?, &dir.0.join("out"))
    }

    #[test]
    fn names_are_filled_in_once() {
        let names = Placeholders(vec![("build", "a-{run}".into()), ("run", "one".into())]);
        assert_eq!(names.fill("{build}/{run}"), "a-{run}/one");
        assert_eq!(
            names.fill("{ {other} {x{run}} {run"),
            "{ {other} {xone} {run"
        );
    }

    #[test]
    fn a_kit_without_runs_starts_the_game_once() {
        let (dir, project) = project();
        let names = Placeholders::of(&project).unwrap();
        let runs = plan_runs(&json!({"version": 1}), &names, &dir.0.join("out")).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["id"], "capture");
        assert_eq!(
            runs[0]["platform_commands"][THIS_SYSTEM],
            json!([project["game"]])
        );
        assert_eq!(runs[0]["cwd"], json!(dir.0));
        assert_eq!(names.get("game_dir"), dir.0.join("game").to_str());
    }

    #[test]
    fn runs_take_over_shared_fields_and_disabled_ones_are_left_out() {
        let runs = plan(json!({
            "run": {"command": ["bench", "{run}"], "environment": {"PASS": "{run}"}, "duration_seconds": 5},
            "runs": [{"id": "a"}, {"id": "b", "command": ["other"], "duration_seconds": 9}, {"id": "c", "enabled": false}],
        }))
        .unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(
            runs[0]["platform_commands"][THIS_SYSTEM],
            json!(["bench", "a"])
        );
        assert_eq!(runs[0]["environment"], json!({"PASS": "a"}));
        assert_eq!(runs[1]["platform_commands"][THIS_SYSTEM], json!(["other"]));
        assert_eq!(
            (&runs[0]["duration_seconds"], &runs[1]["duration_seconds"]),
            (&json!(5), &json!(9))
        );
    }

    #[test]
    fn a_command_for_this_system_goes_first() {
        let runs = plan(
            json!({"run": {"command": ["any"], "platform_commands": {THIS_SYSTEM: ["own"], "other": ["x"]}}}),
        );
        assert_eq!(
            runs.unwrap()[0]["platform_commands"],
            json!({THIS_SYSTEM: ["own"]})
        );
    }

    #[test]
    fn run_ids_have_to_be_file_names() {
        for id in ["a", "Series-S_1", "com10", "console", &"x".repeat(64)] {
            assert!(usable_id(id), "{id}");
        }
        for id in [
            "",
            "-a",
            "a b",
            "a/b",
            "é",
            "NUL",
            "com1",
            "Lpt9",
            &"x".repeat(65),
        ] {
            assert!(!usable_id(id), "{id}");
        }
        let twice = plan(json!({"run": {"command": ["x"]}, "runs": [{"id": "a"}, {"id": "A"}]}));
        assert!(twice.unwrap_err().contains("two runs"));
    }

    #[test]
    fn saves_and_frame_files_stay_with_their_run() {
        let with = |key: &str, value: &str| {
            plan(json!({"run": {"command": ["x"], key: value}, "runs": [{"id": "a"}, {"id": "b"}]}))
        };
        assert!(with("save_target", "{output}/save-{run}").is_ok());
        for target in ["{output}", "{output}/../x", "{build}/save"] {
            assert!(with("save_target", target).is_err(), "{target}");
        }
        let runs = with("frame_csv", "{output}/{run}.csv").unwrap();
        let frames = runs[1]["platform_frame_csv"][THIS_SYSTEM].as_str();
        assert!(frames.is_some_and(|path| path.ends_with("b.csv")));
        assert!(
            with("frame_csv", "frames.csv").is_err(),
            "both runs would write one file"
        );
    }

    #[test]
    fn wrong_values_are_refused() {
        for run in [
            json!({"command": "text"}),
            json!({"command": [1]}),
            json!({"command": []}),
            json!({"command": ["x"], "duration_seconds": 0.5}),
            json!({"command": ["x"], "duration_seconds": "60"}),
            json!({"command": ["x"], "environment": {"A": 1}}),
            json!({"command": ["x"], "cwd": "{build}/missing"}),
        ] {
            assert!(plan(json!({"run": run})).is_err(), "{run}");
        }
        assert!(plan(json!({"runs": [{"id": "a", "enabled": false}]})).is_err());
    }
}
