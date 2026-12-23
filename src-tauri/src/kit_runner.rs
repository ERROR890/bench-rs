//! Starts installed builds through the kit: its queue, its catalog, and the `runner.json` files that imported
//! kits use as launchers.
use super::*;
use build_files::{read_json, write_file, BuildFiles, Family};

struct CatalogRow {
    id: String,
    name: String,
    source: String,
}

/// The `|` separated fields of every line that is not blank or a comment.
fn rows(file: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(file).unwrap_or_default().lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.split('|').map(|field| field.trim().to_owned()).collect())
        .collect()
}

pub fn queued_ids(root: &Path) -> Vec<String> {
    rows(&root.join("queue.txt")).into_iter()
        .filter(|fields| fields.len() >= 6)
        .map(|mut fields| fields.swap_remove(0))
        .collect()
}

fn catalog(root: &Path) -> Vec<CatalogRow> {
    rows(&root.join("builds").join("catalog.txt")).into_iter()
        .filter_map(|fields| <[String; 6]>::try_from(fields).ok())
        .map(|[id, name, source, ..]| CatalogRow { id, name, source })
        .filter(|row| !row.id.is_empty())
        .collect()
}

/// Some kits say in their setup script that they only handle the VIctory family. Meridian then compiles larp
/// builds with its own bundled setup and writes their launcher.
pub fn setup_is_victory_only(setup: &str) -> bool {
    setup.to_ascii_lowercase().contains("it benches victory-family builds only")
}

fn kit_is_victory_only(root: &Path) -> bool {
    fs::read_to_string(root.join("scripts").join("setup.ps1")).is_ok_and(|setup| setup_is_victory_only(&setup))
}

/// Dagorhir cannot start from a linked game copy unless the kit's mod hook is compiled into it.
fn needs_mod_hook(source: &str) -> bool {
    build_repairs::github_repo(source).is_some_and(|repo| repo.eq_ignore_ascii_case("dagorhir-larpiest/dagorhir"))
}

pub fn is_larp(build: &BuildFiles, source: &str) -> bool {
    match build.recorded_family() {
        Some(family) => family == Family::Larp,
        None => needs_mod_hook(source),
    }
}

/// True when an installed build has to be compiled again with the mod hook before this kit can start it.
pub fn needs_repair(root: &Path, build: &BuildFiles, source: &str) -> bool {
    needs_mod_hook(source)
        && is_larp(build, source)
        && !build.has_mod_hook()
        && build.is_installed()
        && kit_is_victory_only(root)
}

/// Builds the kit can run now: everything in its queue, then installed catalog builds it can start through a
/// `runner.json`.
fn runnable_ids(project: &Value) -> Vec<String> {
    let root = project_root(project);
    let work = work_dir(project);
    let mut ids = queued_ids(&root);
    let starts_runners = template_path(&root).is_file() && root.join("lib").join("kit.ps1").is_file();
    if !starts_runners || !work.is_absolute() {
        return ids;
    }
    let any_family = kit_is_victory_only(&root);
    for row in catalog(&root) {
        let build = BuildFiles::open(&work, &row.id);
        let fits = any_family || build.family_or_guess(&row.name, &row.source) == Family::Victory;
        if fits && !ids.contains(&row.id) && build.is_installed() {
            ids.push(row.id);
        }
    }
    ids
}

pub fn installed_ids(project: &Value) -> Vec<String> {
    let work = work_dir(project);
    let mut ids = runnable_ids(project);
    ids.retain(|id| BuildFiles::open(&work, id).is_installed());
    ids
}

/// Gets an installed build ready to start: refreshes its launcher when Meridian wrote it, and adds it to the
/// queue. Returns whether the queue changed.
pub fn enqueue_installed(root: &Path, project: &Value, id: &str) -> Result<bool, String> {
    if !runnable_ids(project).iter().any(|known| known == id) {
        return Ok(false);
    }
    if let Some(row) = catalog(root).into_iter().find(|row| row.id == id) {
        let build = BuildFiles::open(&work_dir(project), id);
        if needs_repair(root, &build, &row.source) {
            return Err(format!(
                "{} was compiled without this kit's mod hook, so it can't start from the kit's linked game copy. Open Builds and choose Repair launcher to compile it again.",
                row.name
            ));
        }
        if build.is_installed() && is_larp(&build, &row.source) && kit_is_victory_only(root) {
            write_launcher(root, &build, &row.name)?;
        }
    }
    if queued_ids(root).iter().any(|queued| queued == id) {
        return Ok(false);
    }
    write_build_queue_entry(root, id, &queue_line(id))?;
    Ok(true)
}

/// name|launcher|process|preparation|mandatory|timeout in seconds|data folder variable|ray tracing switch
pub fn queue_line(id: &str) -> String {
    let launcher = format!("builds/{id}/runner.json");
    [id, &launcher, id, "", "1", "2400", "BENCH_DATA_DIR", "none"].join("|")
}

fn template_path(root: &Path) -> PathBuf {
    root.join("builds").join("_template").join("runner.json")
}

/// Mark a launcher as made by Meridian or by the kit, so a hand-made one is never overwritten.
const WRITTEN_BY_APP: &str = "_studioFamily";
const WRITTEN_BY_KIT: &str = "generatedFrom";

/// Writes `builds/<id>/runner.json` from the kit's template. Returns false when a hand-made launcher is there.
pub fn write_launcher(root: &Path, build: &BuildFiles, name: &str) -> Result<bool, String> {
    let target = root.join("builds").join(&build.id).join("runner.json");
    let generated = |old: &Value| old.get(WRITTEN_BY_APP).or(old.get(WRITTEN_BY_KIT)).is_some();
    if read_json(&target).is_some_and(|old| !generated(&old)) {
        return Ok(false);
    }
    let template = template_path(root);
    if !template.is_file() {
        return Err(format!("This kit has no launcher template ({}).", template.display()));
    }
    let Some(Value::Object(mut runner)) = read_json(&template) else {
        return Err(format!("The kit's launcher template is not a JSON object ({}).", template.display()));
    };
    if let Some((key, value)) = ray_tracing_variable(build.field("rayTracing")) {
        if let Some(env) = runner.entry("env").or_insert_with(|| json!({})).as_object_mut() {
            env.insert(key.to_owned(), json!(value));
        }
    }
    if let Value::Object(fields) = launcher_fields(build, name) {
        runner.extend(fields);
    }
    runner.remove(WRITTEN_BY_KIT);
    let text = serde_json::to_string_pretty(&runner).map_err(|e| e.to_string())?;
    write_file(&target, text.as_bytes())?;
    Ok(true)
}

fn launcher_fields(build: &BuildFiles, name: &str) -> Value {
    let family = build.recorded_family().unwrap_or(Family::Victory);
    let program = build.program().unwrap_or_default();
    let source = build.source();
    let folder = match family {
        Family::Larp => program.parent().unwrap_or(Path::new("")),
        Family::Victory => &source,
    };
    let mut prefixes = build.list("prefixes");
    if prefixes.is_empty() {
        prefixes = build.list("envPrefix");
    }
    prefixes.retain(|prefix| is_variable_name(prefix));
    let default_prefix = family.name().to_ascii_uppercase();
    if prefixes.is_empty() {
        prefixes.push(&default_prefix);
    }
    // Every preparation command except "warm" takes the game path.
    let prep: Vec<String> = build.field("prep").split_whitespace()
        .map(|command| if command == "warm" { command.to_owned() } else { format!("{command} {{game}}") })
        .collect();
    let mut fields = json!({
        "name": build.id,
        "display": name,
        "family": family.name(),
        "exe": program.to_string_lossy(),
        "workDir": folder.to_string_lossy(),
        "sourceDir": if source.is_dir() { source.to_string_lossy() } else { "".into() },
        "prefixes": prefixes,
        "prep": prep,
        "link": if build.has_mod_hook() { "build" } else { "copy" },
        "boot": "keys",
        "keepAlive": "keys",
        "requires": [],
        WRITTEN_BY_APP: family.name(),
    });
    if family == Family::Larp {
        fields["args"] = json!(["run", "\"{gamePath}\"", "--execute", "--console", "{console}", "--", "-skipToIIS"]);
    }
    fields
}

fn is_variable_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic()) && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Setup records a build's ray tracing switch as `env:NAME=on/off`. Runs use the "on" value.
fn ray_tracing_variable(switch: &str) -> Option<(&str, &str)> {
    let (name, values) = switch.strip_prefix("env:")?.split_once('=')?;
    let (on, _off) = values.split_once('/')?;
    is_variable_name(name).then_some((name, on))
}

/// Copies Meridian's bundled setup into `stage`, together with the kit's catalog and mod hook, so a kit that only
/// handles the VIctory family can still get a larp build.
pub fn stage_bundled_setup(assets: &Path, root: &Path, stage: &Path) -> Result<(), String> {
    let bundle = assets.join("activity-bench-kit.zip");
    let file = fs::File::open(&bundle).map_err(|e| format!("Could not open {}: {e}", bundle.display()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let Some(path) = entry.enclosed_name() else { continue };
        let Ok(relative) = path.strip_prefix("activity-bench-kit") else { continue };
        let wanted = relative == Path::new("config.ps1")
            || relative == Path::new("scripts/setup.ps1")
            || relative.starts_with("fair");
        if wanted && entry.is_file() {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).map_err(|e| e.to_string())?;
            write_file(&stage.join(relative), &bytes)?;
        }
    }
    let from_kit = [
        "builds/catalog.txt", "scripts/viper-link.ps1", "scripts/viper-link/viper_link.rs", "tools/PresentMon.exe",
    ];
    for relative in from_kit {
        if let Ok(bytes) = fs::read(root.join(relative)) {
            write_file(&stage.join(relative), &bytes)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use build_repairs::ScratchFolder;

    #[test]
    fn launcher_uses_the_build_record() {
        let dir = ScratchFolder::new("launcher-fields").unwrap();
        let (root, work) = (dir.0.join("kit"), dir.0.join("work"));
        write_file(&template_path(&root), br#"{"generatedFrom":"x","timeout":5,"env":{"KEEP":"1"}}"#).unwrap();
        write_file(&work.join("demo-src").join("demo.exe"), b"MZ").unwrap();
        let record = json!({
            "exe": "demo.exe", "family": "victory", "prefixes": ["DEMO", "bad name"],
            "prep": "shaders warm", "rayTracing": "env:DEMO_RT=1/0", "viperLink": true,
        });
        write_file(&work.join("build-info/demo.json"), record.to_string().as_bytes()).unwrap();

        let target = root.join("builds/demo/runner.json");
        assert!(write_launcher(&root, &BuildFiles::open(&work, "demo"), "Demo").unwrap());
        let runner = read_json(&target).unwrap();
        assert_eq!(runner["prefixes"], json!(["DEMO"]));
        assert_eq!(runner["prep"], json!(["shaders {game}", "warm"]));
        assert_eq!(runner["env"], json!({"KEEP": "1", "DEMO_RT": "1"}));
        assert_eq!(runner["link"], "build");
        assert_eq!(runner["timeout"], 5);
        assert_eq!(runner["exe"], json!(work.join("demo-src").join("demo.exe")));
        assert_eq!(runner["workDir"], json!(work.join("demo-src")));
        assert!(runner.get("generatedFrom").is_none() && runner.get("args").is_none());

        fs::write(&target, r#"{"exe":"mine.exe"}"#).unwrap();
        assert!(!write_launcher(&root, &BuildFiles::open(&work, "demo"), "Demo").unwrap());
        assert_eq!(read_json(&target).unwrap(), json!({"exe": "mine.exe"}));
    }

    #[test]
    fn staged_setup_has_the_bundled_scripts_and_the_kits_catalog() {
        let dir = ScratchFolder::new("stage-setup").unwrap();
        let (root, stage) = (dir.0.join("kit"), dir.0.join("stage"));
        write_file(&root.join("builds/catalog.txt"), b"demo|Demo|https://example.com/demo|||auto\n").unwrap();
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets");
        stage_bundled_setup(&assets, &root, &stage).unwrap();
        for file in ["scripts/setup.ps1", "config.ps1", "fair/fair.ps1", "builds/catalog.txt"] {
            assert!(stage.join(file).is_file(), "{file}");
        }
        assert!(!stage.join("Start-Bench.ps1").exists());
    }
}
