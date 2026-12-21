use super::*;

fn expand(value: &str, paths: &[(&str, &str)]) -> String {
    // Expand each placeholder once, even when a substituted path has braces.
    let mut output = String::new();
    let mut tail = value;
    while let Some(start) = tail.find('{') {
        output.push_str(&tail[..start]);
        tail = &tail[start..];
        if let Some((token, replacement)) = paths.iter().find(|(token, _)| tail.starts_with(token))
        {
            output.push_str(replacement);
            tail = &tail[token.len()..];
        } else {
            output.push('{');
            tail = &tail[1..];
        }
    }
    output.push_str(tail);
    output
}

fn platform_value<'a>(entry: &'a Value, key: &str, fallback: &str) -> Option<&'a Value> {
    entry
        .get(key)
        .and_then(|value| value.get(std::env::consts::OS))
        .or_else(|| entry.get(fallback))
}

struct KitPaths {
    kit: String,
    build: String,
    source: String,
    game: String,
    game_dir: String,
}

impl KitPaths {
    fn from_project(project: &Value) -> Result<Self, String> {
        let kit = kit_manifest_path(project)?;
        let kit = kit.parent().ok_or("Kit folder missing.")?;
        let build = project["build_dir"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| kit.to_owned());
        if !build.is_absolute() || !build.is_dir() {
            return Err("Choose an existing build destination in Settings.".into());
        }
        let source = project["source"].as_str().unwrap_or("").trim();
        let source = if source.is_empty() {
            kit
        } else {
            Path::new(source)
        };
        if !source.is_absolute() || !source.is_dir() {
            return Err("Choose a local source folder for this custom kit.".into());
        }
        let game = project["game"].as_str().unwrap_or("").to_owned();
        let game_dir = if game.is_empty() {
            &build
        } else {
            Path::new(&game).parent().unwrap_or(&build)
        };
        Ok(Self {
            kit: kit.to_string_lossy().into_owned(),
            build: build.to_string_lossy().into_owned(),
            source: source.to_string_lossy().into_owned(),
            game_dir: game_dir.to_string_lossy().into_owned(),
            game,
        })
    }

    fn tokens<'a>(&'a self, output: &'a str, id: &'a str) -> [(&'a str, &'a str); 7] {
        [
            ("{kit}", &self.kit),
            ("{build}", &self.build),
            ("{source}", &self.source),
            ("{game}", &self.game),
            ("{game_dir}", &self.game_dir),
            ("{output}", output),
            ("{run}", id),
        ]
    }
}

fn command_values(
    entry: &Value,
    tokens: &[(&str, &str)],
    default: &[&str],
) -> Result<(Vec<String>, PathBuf, serde_json::Map<String, Value>), String> {
    let args = if let Some(command) = platform_value(entry, "platform_commands", "command") {
        command
            .as_array()
            .ok_or("Commands must be arrays of strings.")?
            .iter()
            .map(|arg| arg.as_str().ok_or("Commands must be arrays of strings."))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        default.to_vec()
    };
    let args: Vec<_> = args.into_iter().map(|arg| expand(arg, tokens)).collect();
    if args.first().map_or(true, |arg| arg.trim().is_empty()) {
        return Err("Configure the kit command or choose the game executable.".into());
    }
    let cwd = PathBuf::from(expand(entry["cwd"].as_str().unwrap_or("{build}"), tokens));
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(format!(
            "Kit working folder does not exist: {}",
            cwd.display()
        ));
    }
    let mut env = serde_json::Map::new();
    if let Some(values) = entry.get("environment") {
        for (key, value) in values.as_object().ok_or("environment must be an object.")? {
            let value = value
                .as_str()
                .ok_or("Environment values must be strings.")?;
            env.insert(key.clone(), json!(expand(value, tokens)));
        }
    }
    Ok((args, cwd, env))
}

pub(super) fn build(project: &Value) -> Result<tokio::process::Command, String> {
    let paths = KitPaths::from_project(project)?;
    crate::paths::check_space(&[Path::new(&paths.build)])?;
    let manifest = manifest(project)?;
    let (args, cwd, env) = command_values(
        &manifest["build"],
        &paths.tokens(&paths.build, "build"),
        &[],
    )?;
    let mut command = tokio::process::Command::new(&args[0]);
    command.args(&args[1..]).current_dir(cwd);
    command.envs(env.iter().filter_map(|(k, v)| v.as_str().map(|v| (k, v))));
    Ok(command)
}

fn manifest(project: &Value) -> Result<Value, String> {
    let path = kit_manifest_path(project)?;
    if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 256 * 1024 {
        return Err("Kit manifest is larger than 256 KB.".into());
    }
    validate_kit_manifest(&fs::read_to_string(path).map_err(|e| e.to_string())?)
}

fn run_entries(manifest: &Value, paths: &KitPaths, output: &Path) -> Result<Vec<Value>, String> {
    let defaults = manifest["run"].as_object().cloned().unwrap_or_default();
    let configured = manifest["runs"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| vec![json!({"id":"capture"})]);
    let output_text = output.to_string_lossy();
    let mut runs = Vec::new();
    let mut ids = HashSet::new();
    let mut frames = HashSet::new();
    for candidate in configured {
        let mut entry = defaults.clone();
        entry.extend(
            candidate
                .as_object()
                .ok_or("Each run must be an object.")?
                .clone(),
        );
        let mut entry = Value::Object(entry);
        if entry["enabled"] == false {
            continue;
        }
        let id = entry["id"]
            .as_str()
            .ok_or("Give each run an ID.")?
            .to_owned();
        let lower = id.to_ascii_lowercase();
        let reserved = matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
            || ["com", "lpt"].iter().any(|prefix| {
                lower
                    .strip_prefix(prefix)
                    .is_some_and(|tail| tail.len() == 1 && tail.as_bytes()[0].is_ascii_digit())
            });
        if reserved
            || id.len() > 64
            || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            || !ids.insert(lower)
        {
            return Err(format!("Invalid or duplicate run ID: {id}"));
        }
        let tokens = paths.tokens(&output_text, &id);
        let (args, cwd, env) = command_values(&entry, &tokens, &["{game}"])?;
        entry["cwd"] = json!(cwd);
        entry["platform_commands"] = json!({ (std::env::consts::OS): args });
        entry["environment"] = json!(env);
        let duration = entry
            .get("duration_seconds")
            .map_or(Some(60.0), Value::as_f64);
        if !duration.is_some_and(|seconds| seconds >= 1.0 && seconds.is_finite()) {
            return Err(format!("Use at least one second for {id}."));
        }
        for key in ["save_source", "save_target"] {
            if let Some(raw) = entry[key].as_str().filter(|raw| !raw.is_empty()) {
                let expanded = expand(raw, &tokens);
                let path = Path::new(&expanded);
                if key == "save_target"
                    && (!path.starts_with(output)
                        || path == output
                        || path
                            .components()
                            .any(|component| matches!(component, std::path::Component::ParentDir)))
                {
                    return Err("Set save_target inside {output}.".into());
                }
                entry[key] = json!(expanded);
            }
        }
        if let Some(raw) = platform_value(&entry, "platform_frame_csv", "frame_csv")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            let frame = cwd.join(expand(raw, &tokens));
            if frame.exists() || !frames.insert(frame.clone()) {
                return Err("Each run needs a new frame CSV path.".into());
            }
            entry["platform_frame_csv"] = json!({ (std::env::consts::OS): frame });
        }
        runs.push(entry);
    }
    if runs.is_empty() {
        return Err("Enable at least one benchmark in benchkit.json.".into());
    }
    Ok(runs)
}

fn copy_collection_schema(output: &Path, project: &Value) {
    let Some(assets) = find_bundled_assets_root(project) else {
        return;
    };
    let Ok(file) = fs::File::open(assets.join("activity-bench-kit.zip")) else {
        return;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return;
    };
    let Ok(mut entry) = archive.by_name("activity-bench-kit/universal/collection.schema.json")
    else {
        return;
    };
    let mut bytes = Vec::new();
    if std::io::Read::read_to_end(&mut entry, &mut bytes).is_ok() {
        let _ = fs::write(output.join("collection.schema.json"), bytes);
    }
}

pub(super) fn run(project: &Value) -> Result<PreparedRun, String> {
    let paths = KitPaths::from_project(project)?;
    crate::paths::check_space(&[Path::new(&paths.build)])?;
    let manifest = manifest(project)?;
    let root = PathBuf::from(&paths.build).join("benchmark-results");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let output = root.join(format!("custom-{}", next_id()));
    let runs = run_entries(&manifest, &paths, &output)?;
    let interval = manifest
        .get("sample_interval_seconds")
        .map_or(Some(1.0), Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or("Use a positive sampling interval.")?;
    fs::create_dir(&output).map_err(|e| e.to_string())?;
    copy_collection_schema(&output, project);
    let config = output.join("collector-config.json");
    let result_paths = runs
        .iter()
        .map(|row| output.join(format!("{}.zip", row["id"].as_str().unwrap())))
        .collect();
    let text = serde_json::to_vec_pretty(&json!({
        "runs": runs, "results_dir": output, "sample_interval_seconds": interval,
    }))
    .map_err(|e| e.to_string())?;
    fs::write(&config, text).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = tokio::process::Command::new(exe);
    command
        .arg("--fairkit-collect")
        .arg("--config")
        .arg(config)
        .current_dir(&output)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    Ok(PreparedRun {
        kit_outputs: vec![],
        pass_sequence: None,
        use_kit3: false,
        configured_heap_mb: None,
        target_slug: String::new(),
        pre_run_notes: vec![],
        game_names: vec![],
        command,
        result_paths,
        item_id: None,
        name: "Custom kit".into(),
        kit_label: "Custom kit".into(),
        disk_guard_gb: project_disk_guard_gb(project),
        guard_roots: vec![output.clone()],
        guard_stop_root: output,
        reset_paths: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_paths_without_replacing_tokens_in_replacements() {
        assert_eq!(
            expand(
                "{build}/{run}",
                &[("{build}", "folder-{run}"), ("{run}", "capture")]
            ),
            "folder-{run}/capture"
        );
    }
}
