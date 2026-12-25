//! Gives back the disk space of shader caches. Builds make them again by themselves, so only time is lost.
//!
//! Two folders hold them, both in a project's build folder: `cache\<build>` of the Activity Kit and
//! `freecam\cache\<build>-<console>` of Freecam. The build folder is the user's choice and can hold anything, so a folder in
//! it is only touched when it is a cache by its content too, and never when a game, a save or a program is in it.
use super::*;

/// A cache that did not change for this long counts as one of an old build.
pub(crate) const OLD_AFTER_DAYS: u64 = 30;

/// Never part of a shader cache: packed game data, saves and programs.
const FOREIGN_FILES: &[&str] = &["exe", "rpf", "xvc", "xvd", "xvi", "msixvc", "pak", "sav", "save", "zip", "7z"];
const FOREIGN_NAMES: &[&str] = &["saves", "savegames", "savegame", "settings.ini", "settings.xml"];

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Scope {
    Inactive,
    All,
    Build(String),
}

/// What Meridian's settings say about builds and folders.
#[derive(Default)]
struct Known {
    /// The build folders of all projects.
    works: Vec<PathBuf>,
    /// Builds that can run now, in lower case.
    usable: HashSet<String>,
    queued: HashSet<String>,
    /// Every build Meridian has or had.
    named: HashSet<String>,
    /// The games, programs and kits. A folder with one of them in it is no cache.
    keep: Vec<PathBuf>,
}

impl Known {
    fn of(state: &Value) -> Self {
        let mut known = Self::default();
        for project in state["projects"].as_array().into_iter().flatten() {
            let work = work_dir(project);
            if work.is_absolute() {
                known.keep.push(work.join("data"));
                known.works.push(work);
            }
            known.keep.push(project_root(project));
            known.keep.extend(project["game"].as_str().map(PathBuf::from));
            for card in project_builds(project) {
                let slug = card["slug"].as_str().unwrap_or("").to_lowercase();
                if card["installed"] == true { known.usable.insert(slug.clone()); }
                if card["queued"] == true { known.queued.insert(slug.clone()); }
                known.named.insert(slug);
                known.keep.extend(card["path"].as_str().map(PathBuf::from));
            }
            known.named.extend(project["deleted_builds"].as_array().into_iter().flatten().filter_map(|slug| Some(slug.as_str()?.to_lowercase())));
        }
        known.keep = known.keep.iter().filter(|path| path.is_absolute()).filter_map(|path| fs::canonicalize(path).ok()).collect();
        known
    }

    /// Whether Meridian or Setup had a build of this name in this build folder.
    fn had_build(&self, work: &Path, slug: &str) -> bool {
        self.named.contains(&slug.to_lowercase())
            || work.join("build-info").join(format!("{slug}.json")).is_file()
            || ["run", "src"].iter().any(|kind| work.join(format!("{slug}-{kind}")).is_dir())
    }

    /// Why this counts as the cache of an old build. None: it is in use.
    fn inactive(&self, slug: &str, newest: Option<SystemTime>) -> Option<&'static str> {
        let slug = slug.to_lowercase();
        if self.queued.contains(&slug) { return None; }
        if !self.usable.contains(&slug) { return Some("The build is no longer in Meridian or cannot run."); }
        let age = newest.and_then(|time| SystemTime::now().duration_since(time).ok()).unwrap_or_default();
        (age > Duration::from_secs(OLD_AFTER_DAYS * 24 * 3600)).then_some("Not changed for 30 days.")
    }
}

#[derive(Debug, Clone)]
struct Cache {
    slug: String,
    /// Set for a freecam cache: each console has its own.
    console: Option<freecam::Console>,
    owner: PathBuf,
    dir: PathBuf,
    files: u64,
    bytes: u64,
    inactive: Option<&'static str>,
    /// Why it is never deleted.
    refused: Option<&'static str>,
}

#[derive(Default)]
struct Measured { files: u64, bytes: u64, newest: Option<SystemTime>, foreign: bool, unreadable: bool }

/// The size of a folder. Links count as nothing and are not followed.
fn measure(dir: &Path) -> Measured {
    let mut sum = Measured::default();
    let mut open = vec![dir.to_path_buf()];
    while let Some(dir) = open.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { sum.unreadable = true; continue };
        for entry in entries {
            // On Windows the folder listing has the sizes already, so no file is opened.
            let Some((entry, meta)) = entry.ok().and_then(|entry| entry.metadata().ok().map(|meta| (entry, meta))) else { sum.unreadable = true; continue };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let extension = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("");
            sum.foreign |= FOREIGN_NAMES.contains(&name.as_str()) || (meta.is_file() && FOREIGN_FILES.contains(&extension));
            if meta.is_dir() {
                open.push(entry.path());
            } else if meta.is_file() {
                sum.files += 1;
                sum.bytes += meta.len();
                sum.newest = sum.newest.max(meta.modified().ok());
            }
        }
    }
    sum
}

/// The folders in a build's cache: shaders, pipelines and translated game modules.
fn has_cache_layout(dir: &Path) -> bool {
    ["shaders", "pipelines", "images"].iter().any(|name| dir.join(name).is_dir())
}

/// `images\<port>-image-<hash>.dll` is a name that only these builds use.
fn has_translated_modules(dir: &Path) -> bool {
    fs::read_dir(dir.join("images")).into_iter().flatten().flatten()
        .any(|entry| entry.file_name().to_str().is_some_and(|name| name.contains("-image-") && name.ends_with(".dll")))
}

/// All shader caches in the build folders, the largest first.
fn find(known: &Known) -> Vec<Cache> {
    let mut owners: Vec<(&PathBuf, PathBuf, bool)> = Vec::new();
    for work in &known.works {
        for (owner, is_freecam) in [(work.join("cache"), false), (work.join("freecam").join("cache"), true)] {
            let Ok(owner) = fs::canonicalize(owner) else { continue };
            if !owners.iter().any(|(_, seen, _)| *seen == owner) { owners.push((work, owner, is_freecam)); }
        }
    }
    let mut caches = Vec::new();
    for (work, owner, is_freecam) in owners {
        for entry in fs::read_dir(&owner).into_iter().flatten().flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) { continue; }
            let Ok(name) = entry.file_name().into_string() else { continue };
            let dir = entry.path();
            let (slug, console) = if is_freecam {
                let split = [freecam::Console::S, freecam::Console::X].into_iter()
                    .find_map(|console| Some((name.strip_suffix(&format!("-{}", console.id()))?.to_string(), Some(console))));
                let Some(split) = split else { continue };
                split
            } else {
                // Not a folder of ours, whatever it is.
                if !known.had_build(work, &name) && !has_translated_modules(&dir) { continue; }
                (name, None)
            };
            let size = measure(&dir);
            if size.files == 0 && !size.unreadable { continue; }
            let refused = if size.foreign || known.keep.iter().any(|keep| keep.starts_with(&dir)) {
                Some("It also has game files, saves or programs in it.")
            } else if size.unreadable {
                Some("Not all of it can be read.")
            } else if !has_cache_layout(&dir) {
                Some("It does not look like a shader cache.")
            } else { None };
            caches.push(Cache { inactive: known.inactive(&slug, size.newest), slug, console, owner: owner.clone(), dir, files: size.files, bytes: size.bytes, refused });
        }
    }
    caches.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.dir.cmp(&b.dir)));
    caches
}

fn gb(bytes: u64) -> f64 { (bytes as f64 / (1u64 << 30) as f64 * 100.0).round() / 100.0 }

/// Whether a build of this name has a cache, also one that is no longer in Meridian.
pub(crate) fn has_cache_of(state: &Value, slug: &str) -> bool {
    find(&Known::of(state)).iter().any(|cache| cache.slug.eq_ignore_ascii_case(slug))
}

/// Measures the caches and, unless `dry_run`, deletes those in `scope`. The caller makes sure that nothing runs.
pub(crate) fn clean(state: &Value, scope: &Scope, dry_run: bool) -> Value { clean_known(&Known::of(state), scope, dry_run) }

fn clean_known(known: &Known, scope: &Scope, dry_run: bool) -> Value {
    let caches = find(known);
    let wanted = |cache: &&Cache| match scope {
        Scope::Inactive => cache.inactive.is_some(),
        Scope::All => true,
        Scope::Build(slug) => cache.slug.eq_ignore_ascii_case(slug),
    };
    let row = |cache: &Cache| json!({"build": cache.slug, "kind": if cache.console.is_some() { "freecam" } else { "kit" },
        "console": cache.console.map(|console| console.id()), "files": cache.files, "bytes": cache.bytes, "gb": gb(cache.bytes), "inactive": cache.inactive});
    let (refused, picked): (Vec<&Cache>, Vec<&Cache>) = caches.iter().filter(wanted).partition(|cache| cache.refused.is_some());
    let sum = |caches: &[&Cache]| caches.iter().fold((0u64, 0u64), |(files, bytes), cache| (files + cache.files, bytes + cache.bytes));
    let ((files, bytes), (total_files, total_bytes)) = (sum(&picked), sum(&caches.iter().collect::<Vec<_>>()));
    let mut report = json!({
        "dry_run": dry_run,
        "scope": match scope { Scope::Inactive => "inactive", Scope::All => "all", Scope::Build(_) => "build" },
        "files": files, "bytes": bytes, "gb": gb(bytes),
        "total_files": total_files, "total_bytes": total_bytes, "total_gb": gb(total_bytes),
        "caches": picked.iter().map(|cache| row(cache)).collect::<Vec<_>>(),
        "skipped": refused.iter().map(|cache| { let mut row = row(cache); row["reason"] = json!(cache.refused); row }).collect::<Vec<_>>(),
    });
    if dry_run { return report; }
    let (mut files_left, mut bytes_left) = (0, 0);
    for cache in picked {
        // Its answer is not needed: what is left is counted below, also after an error.
        let _ = freecam::clear_cache(&cache.dir, &cache.owner);
        // This only removes an empty folder. A run makes it again.
        if fs::remove_dir(&cache.dir).is_ok() { continue; }
        let left = measure(&cache.dir);
        files_left += left.files;
        bytes_left += left.bytes;
    }
    report["files_left"] = json!(files_left);
    report["freed_files"] = json!(files.saturating_sub(files_left));
    report["freed_bytes"] = json!(bytes.saturating_sub(bytes_left));
    report["freed_gb"] = json!(gb(bytes.saturating_sub(bytes_left)));
    report
}

/// Keeps runs of this window from starting while caches are read or deleted.
struct Busy(Arc<Mutex<bool>>);

impl Drop for Busy {
    fn drop(&mut self) { if let Ok(mut active) = self.0.lock() { *active = false; } }
}

/// The buttons in Settings: first with `dry_run` for the size, then for real.
#[tauri::command]
pub(crate) async fn clean_shader_caches(old_only: bool, dry_run: bool, state: State<'_, AppState>) -> Result<Value, String> {
    let _busy = {
        let pid = state.job_pid.lock().ok().and_then(|pid| *pid);
        let mut active = state.build_active.lock().map_err(|_| "Meridian's run state is broken. Restart Meridian.".to_string())?;
        if let Err(message) = may_start(pid, *active) { return Ok(json!({"ok": false, "message": message})); }
        *active = true;
        Busy(state.build_active.clone())
    };
    let _lock = match run_record::lock_for_app() {
        Ok(lock) => lock,
        Err(message) => return Ok(json!({"ok": false, "message": message})),
    };
    let settings = read_state();
    if let Some(problem) = settings.get(LOAD_ERROR).and_then(|v| v.as_str()) { return Ok(json!({"ok": false, "message": problem})); }
    let scope = if old_only { Scope::Inactive } else { Scope::All };
    let report = tokio::task::spawn_blocking(move || clean(&settings, &scope, dry_run)).await.map_err(|err| err.to_string())?;
    if dry_run { return Ok(json!({"ok": true, "report": report})); }
    let mut message = format!("Freed {:.2} GB ({} files).", report["freed_gb"].as_f64().unwrap_or(0.0), report["freed_files"]);
    if report["files_left"] != 0 { message.push_str(&format!(" {} files could not be deleted. A program may be using them.", report["files_left"])); }
    Ok(json!({"ok": true, "message": message, "report": report}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_repairs::ScratchFolder;

    fn put(path: PathBuf, size: usize) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![7u8; size]).unwrap();
        path
    }

    /// A cache as builds write it: 3 files, 600 bytes.
    fn cache(dir: PathBuf) -> PathBuf {
        put(dir.join("images").join("larp-image-45d7eba75627fecc.dll"), 100);
        put(dir.join("shaders").join("00").join("0a1b"), 200);
        put(dir.join("pipelines").join("created-shaders.bin"), 300);
        dir
    }

    fn make_old(dir: &Path) {
        let then = SystemTime::now() - Duration::from_secs((OLD_AFTER_DAYS + 1) * 24 * 3600);
        for file in ["images/larp-image-45d7eba75627fecc.dll", "shaders/00/0a1b", "pipelines/created-shaders.bin"] {
            fs::File::options().write(true).open(dir.join(file)).unwrap().set_modified(then).unwrap();
        }
    }

    fn known(work: &Path, usable: &[&str], queued: &[&str]) -> Known {
        let set = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<HashSet<_>>();
        Known { works: vec![work.to_path_buf()], usable: set(usable), queued: set(queued), named: set(&[usable, queued].concat()), keep: Vec::new() }
    }

    fn builds(report: &Value, key: &str) -> Vec<String> {
        let mut names: Vec<String> = report[key].as_array().unwrap().iter()
            .map(|row| format!("{}{}", row["build"].as_str().unwrap(), row["console"].as_str().map(|id| format!("/{id}")).unwrap_or_default())).collect();
        names.sort();
        names
    }

    #[test]
    fn a_dry_run_counts_and_deletes_nothing() {
        let folder = ScratchFolder::new("cache-dry").unwrap();
        let work = &folder.0;
        let (kit, flown) = (cache(work.join("cache/larp-1")), cache(work.join("freecam/cache/larp-1-series-s")));
        put(flown.join("dstorage/data.bin"), 3 << 20);
        let report = clean_known(&known(work, &["larp-1"], &[]), &Scope::All, true);
        assert_eq!((&report["files"], &report["bytes"]), (&json!(7), &json!(1200 + (3 << 20))));
        assert_eq!((&report["total_files"], &report["dry_run"], &report["scope"]), (&json!(7), &json!(true), &json!("all")));
        assert_eq!(builds(&report, "caches"), ["larp-1", "larp-1/series-s"]);
        assert_eq!(report["caches"][0]["kind"], "freecam", "the largest first");
        assert!(report.get("freed_bytes").is_none());
        assert_eq!((measure(&kit).files, measure(&flown).files), (3, 4));
        assert_eq!(gb(3 << 29), 1.5);
    }

    #[test]
    fn only_old_builds_go_unless_all_are_asked_for() {
        let folder = ScratchFolder::new("cache-old").unwrap();
        let work = &folder.0;
        let used = cache(work.join("cache/used-1"));
        let gone = cache(work.join("freecam/cache/gone-1-series-x"));
        let stale = cache(work.join("cache/stale-1"));
        let waiting = cache(work.join("cache/waiting-1"));
        for dir in [&stale, &waiting] { make_old(dir); }
        let known = known(work, &["used-1", "stale-1", "waiting-1"], &["waiting-1"]);

        let report = clean_known(&known, &Scope::Inactive, false);
        assert_eq!(builds(&report, "caches"), ["gone-1/series-x", "stale-1"]);
        assert_eq!((&report["freed_files"], &report["freed_bytes"], &report["files_left"]), (&json!(6), &json!(1200), &json!(0)));
        assert_eq!(report["total_bytes"], 2400);
        assert!(!gone.exists() && !stale.exists());
        assert_eq!((measure(&used).files, measure(&waiting).files), (3, 3));

        clean_known(&known, &Scope::All, false);
        assert!(!used.exists() && !waiting.exists());
        assert!(work.join("cache").is_dir());
        assert_eq!(clean_known(&known, &Scope::All, false)["files"], 0);
    }

    #[test]
    fn one_build_loses_only_its_own_caches() {
        let folder = ScratchFolder::new("cache-one").unwrap();
        let work = &folder.0;
        let mine = [cache(work.join("cache/larp-1")), cache(work.join("freecam/cache/larp-1-series-s")), cache(work.join("freecam/cache/larp-1-series-x"))];
        let others = [cache(work.join("cache/larp-10")), cache(work.join("freecam/cache/larp-10-series-s"))];
        let report = clean_known(&known(work, &["larp-1", "larp-10"], &[]), &Scope::Build("LARP-1".into()), false);
        assert_eq!(report["freed_files"], 9);
        assert!(mine.iter().all(|dir| !dir.exists()) && others.iter().all(|dir| measure(dir).files == 3));
    }

    #[test]
    fn games_saves_builds_and_other_folders_are_never_touched() {
        let folder = ScratchFolder::new("cache-keep").unwrap();
        let work = &folder.0;
        let mut known = known(work, &["larp-1", "plain-1", "holds-build"], &[]);
        let own = put(cache(work.join("cache/holds-build")).join("my build"), 10);
        let keep = [
            // Beside the caches.
            put(work.join("data/larp-1/7952987A/SGTA0001"), 10), put(work.join("larp-1-run/larp.exe"), 10), put(work.join("larp-1-src/shaders/a.hlsl"), 10),
            put(work.join("freecam/20261225T000000Z-larp-1/frames.csv"), 10), put(work.join("cache/loose.bin"), 10),
            // In the same folders, but of something else.
            put(work.join("freecam/cache/notes/shaders/a"), 10), put(work.join("cache/my-engine/shaders/a.bin"), 10),
            put(work.join("cache/plain-1/photo.jpg"), 10),
            // A cache with something in it that does not belong there.
            put(cache(work.join("cache/larp-1")).join("game/common.RPF"), 10),
            put(cache(work.join("freecam/cache/larp-1-series-s")).join("saves/slot1"), 10),
        ];
        known.keep = vec![fs::canonicalize(&own).unwrap()];
        let report = clean_known(&known, &Scope::All, false);
        assert_eq!((&report["files"], &report["freed_files"]), (&json!(0), &json!(0)));
        assert_eq!(builds(&report, "skipped"), ["holds-build", "larp-1", "larp-1/series-s", "plain-1"]);
        for file in keep.iter().chain([&own]) { assert!(file.is_file(), "{}", file.display()); }
        assert_eq!(measure(&work.join("cache/larp-1")).files, 4, "a refused cache stays whole");
    }

    #[test]
    fn the_cache_of_an_unknown_build_is_known_by_its_modules() {
        let folder = ScratchFolder::new("cache-unknown").unwrap();
        let removed = cache(folder.0.join("cache/removed-long-ago"));
        clean_known(&known(&folder.0, &[], &[]), &Scope::Inactive, false);
        assert!(!removed.exists());
    }

    #[cfg(windows)]
    #[test]
    fn links_are_not_followed_and_files_in_use_are_reported() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = ScratchFolder::new("cache-link").unwrap();
        let work = folder.0.join("work");
        let precious = put(folder.0.join("elsewhere/shaders/precious.bin"), 10);
        let dir = cache(work.join("cache").join("larp-1"));
        let junction = |link: &Path| {
            let made = no_window(&mut Command::new("cmd")).args(["/C", "mklink", "/J"]).arg(link).arg(folder.0.join("elsewhere")).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        };
        junction(&dir.join("link"));
        junction(&work.join("cache").join("linked-1"));
        // Others may read it, but not delete it.
        let held = fs::File::options().read(true).share_mode(1).open(dir.join("shaders/00/0a1b")).unwrap();

        let known = known(&work, &["larp-1", "linked-1"], &[]);
        let report = clean_known(&known, &Scope::All, false);
        assert_eq!(builds(&report, "caches"), ["larp-1"]);
        assert_eq!((&report["files"], &report["freed_files"], &report["freed_bytes"], &report["files_left"]), (&json!(3), &json!(2), &json!(400), &json!(1)));
        assert!(precious.is_file() && dir.join("shaders/00/0a1b").is_file());
        drop(held);
    }

    #[test]
    fn the_settings_say_which_builds_are_in_use() {
        let folder = ScratchFolder::new("cache-state").unwrap();
        let work = folder.0.join("work");
        let exe = put(folder.0.join("mine/larp.exe"), 2);
        let caches = [cache(work.join("cache/local-1")), cache(work.join("cache/removed-1")), cache(work.join("freecam/cache/lost-1-series-s"))];
        let state = json!({"projects": [{"build_dir": work, "game": folder.0.join("game.exe"), "deleted_builds": ["removed-1"],
            "local_builds": [{"slug": "local-1", "name": "Mine", "exe": exe}, {"slug": "lost-1", "name": "Lost", "exe": folder.0.join("no.exe")}]}]});
        assert!(has_cache_of(&state, "Removed-1") && !has_cache_of(&state, "other"));
        let report = clean(&state, &Scope::Inactive, false);
        assert_eq!(builds(&report, "caches"), ["lost-1/series-s", "removed-1"]);
        assert_eq!(caches.map(|dir| dir.exists()), [true, false, false]);
    }
}
