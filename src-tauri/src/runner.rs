//! What flies in freecam: `meridian-runner`, Meridian's own program. It flies one track or route file and measures the
//! frames with PresentMon, so it can also measure builds that use Vulkan. `CONTRACT.md` of that program describes its
//! options, its exit codes and its `result.json`.
use super::*;
use crate::flight_backend::{FlightBackend, Landed};
use crate::freecam::{self, Pass, Report, Tool};
use crate::routes::Route;

const EXE: &str = "meridian-runner.exe";
/// The folder of one start below `Plan::runs_dir`. The runner wants it to be empty or missing.
const OUT: &str = "run";
/// The game's own saves and settings. `flight_zip` leaves a folder of this name out.
const DATA: &str = "data";

pub(crate) struct Runner {
    tool: Tool,
    job: Job,
}

enum Job {
    Fly(Route),
    /// A person flies the camera by hand. The finished route goes into the folder `routes`.
    Record { name: String, routes: PathBuf },
}

/// The runner in the `runner` folder beside Meridian, or in the folder of the setting `freecam_runner`.
pub(crate) fn find_tool(project: &Value, program: Option<&Path>) -> Result<Tool, String> {
    let folder = match project["freecam_runner"].as_str().unwrap_or("").trim() {
        "" => program.and_then(Path::parent).map(|dir| dir.join("runner")).unwrap_or_default(),
        own => PathBuf::from(own),
    };
    let exe = folder.join(EXE);
    for needed in [&exe, &folder.join("runner_camera.dll"), &folder.join("tools").join("PresentMon.exe")] {
        if !needed.is_file() { return Err(format!("Meridian's own flight program is not complete: {} is missing.", display_path(needed))); }
    }
    Ok(Tool { exe, version: None, verified: false })
}

impl Runner {
    /// For a flight along the track or route with the name `wanted`, or along the chosen one.
    pub(crate) fn to_fly(project: &Value, program: Option<&Path>, wanted: Option<&str>) -> Result<Self, String> {
        let tool = find_tool(project, program)?;
        let routes = routes::list(project, Some(&tool.exe));
        let route = match wanted {
            Some(name) => routes::named(&routes, name).ok_or_else(|| format!("Unknown track or route '{name}'. There are: {}.",
                routes.iter().filter_map(|route| route["name"].as_str()).collect::<Vec<_>>().join(", ")))?,
            None => routes::chosen(project, &routes).ok_or("There is no route yet. Record one first.")?,
        };
        Ok(Self { tool, job: Job::Fly(route) })
    }

    /// The track or route in words, for the Live Console.
    pub(crate) fn what_flies(&self) -> String {
        match &self.job {
            Job::Fly(route) if route.track => format!("track {}, {} zones", route.name, route.zones),
            Job::Fly(route) => format!("route {}", route.name),
            Job::Record { name, .. } => format!("recording {name}"),
        }
    }

    /// For a new route. `name` is the name it gets when it is saved without one.
    pub(crate) fn to_record(project: &Value, program: Option<&Path>, name: String) -> Result<Self, String> {
        Ok(Self { tool: find_tool(project, program)?, job: Job::Record { name, routes: routes::own_folder(project) } })
    }
}

impl FlightBackend for Runner {
    fn program(&self) -> &'static str { EXE }

    fn tool(&self) -> &Tool { &self.tool }

    fn command(&self, plan: &freecam::Plan) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.tool.exe);
        match &self.job {
            Job::Fly(route) => command.arg("fly").arg(if route.track { "--track" } else { "--route" }).arg(&route.file),
            Job::Record { name, routes } => command.arg("--record-route").arg(name).arg("--routes").arg(routes),
        };
        command.arg("--build").arg(&plan.build_exe).arg("--game").arg(&plan.game_exe)
            .arg("--console").arg(plan.console.id())
            .arg("--cache").arg(&plan.cache_dir).arg("--data").arg(plan.runs_dir.join(DATA)).arg("--out").arg(plan.runs_dir.join(OUT));
        for prefix in &plan.prefixes { command.arg("--prefix").arg(prefix); }
        if let Some(settings) = &plan.title_settings { command.arg("--settings").arg(settings.join("settings.ini")); }
        command
    }

    /// The runner starts the game with exactly this data folder and adds only `settings.ini` to it.
    fn prepare(&self, plan: &freecam::Plan) -> Result<(), String> {
        let save = plan.save.as_ref().ok_or("The Activity Kit's open-world save was not found, and the game cannot start without a save. Unpack Meridian's ZIP again.")?;
        let data = plan.runs_dir.join(DATA);
        copy_tree(save, &data)?;
        let Some(settings) = &plan.title_settings else { return Ok(()) };
        let (from, title) = (settings.join("storage"), data.join(settings.file_name().unwrap_or_default()));
        if from.is_dir() { copy_tree(&from, &title.join("storage"))?; }
        Ok(())
    }

    fn progress(&self, line: &str) -> Option<freecam::Progress> {
        let said: Value = serde_json::from_str(line.trim()).ok()?;
        let phase = match said["phase"].as_str()? {
            "starting" => "Starting",
            "loading" => "Loading",
            "moving" => "Loading the start of the route",
            "route" => "Flying",
            "closing" => "Closing the game",
            "done" => "Recorded",
            _ => return None,
        };
        let fraction = match phase { "Closing the game" | "Recorded" => 1.0, _ => said["progress"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) };
        // A single route has no zones in its lines.
        let count = |key: &str| said[key].as_u64().map_or(1, |count| count.clamp(1, 999) as u32);
        Some(freecam::Progress { zone: count("zone"), zones: count("zones"), phase: phase.to_string(), fraction })
    }

    fn explain_exit(&self, exit: i32) -> Option<&'static str> {
        Some(match exit {
            1 => "The flight failed one of the runner's own checks. The reason is in result.json in the run folder.",
            2 => "The runner refused to start the game. The reason is in result.json in the run folder.",
            3 => "The flight was stopped before its end.",
            4 => "The game ended by itself during the flight.",
            _ => return None,
        })
    }

    fn read(&self, runs_dir: &Path, _: i32, exit_note: Option<&'static str>) -> Result<Landed, String> {
        let out = runs_dir.join(OUT);
        let file = out.join("result.json");
        let raw = fs::read_to_string(&file).map_err(|err| format!("Could not read {}: {}", display_path(&file), err))?;
        let result: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|err| format!("{} is not valid: {}", display_path(&file), err))?;
        if result["schema"] != 1 { return Err(format!("{} is from a newer runner than this Meridian knows.", display_path(&file))); }
        let report = report(&result);
        let log = ["game-stdout.txt", "game-stderr.txt"].iter()
            .filter_map(|name| audit::read_log_tail(&out.join(name), freecam_run::LOG_TAIL_BYTES).ok()).collect::<Vec<_>>().join("\n");
        // The runner's own reason says more than its exit code.
        let exit_note = exit_note.filter(|_| report.reason.is_none());
        Ok(Landed { report, log, exit_note })
    }

    fn live_log(&self, runs_dir: &Path) -> Option<PathBuf> { Some(runs_dir.join(OUT).join("game-stdout.txt")) }

    fn describe(&self, summary: &mut Value) {
        let Job::Fly(route) = &self.job else { return };
        summary["backend"] = json!("meridian-runner");
        summary["track"] = json!(route.name);
        summary["zones"] = json!(route.zones);
        // Flights are compared per track or route (`track_sha256`), so every finished one counts.
        summary["comparable"] = summary["complete"].clone();
    }
}

/// A track has one entry in `zones` for each zone it started, and a single route is one zone. A value that was not measured
/// is null in `result.json` and stays None.
fn report(result: &Value) -> Report {
    let words = |value: &Value| value.as_str().filter(|text| !text.trim().is_empty()).map(str::to_string);
    let status = |value: &Value| match value["status"].as_str() {
        Some("ok") => "complete",
        Some("stopped") => "cancelled",
        _ => "failed",
    }.to_string();
    let number = |capture: &Value, key: &str| capture[key].as_f64();
    let frames = |capture: &Value| capture["frames"].as_u64().unwrap_or(0);
    let pass = |index: usize, name: &Value, zone: &Value| {
        let capture = &zone["capture"];
        Pass { index: index as u32 + 1, name: words(name).unwrap_or_default(), status: status(zone), fps: number(capture, "fps"), low1: number(capture, "low_1pct_fps"),
            p50_ms: number(capture, "p50_ms"), p95_ms: number(capture, "p95_ms"), p99_ms: number(capture, "p99_ms"), frames: frames(capture), disturbances: Vec::new() }
    };
    let zones = result["zones"].as_array();
    let passes: Vec<Pass> = match zones {
        Some(zones) => zones.iter().enumerate().map(|(index, zone)| pass(index, &zone["name"], zone)).collect(),
        None => vec![pass(0, &result["route"]["name"], result)],
    }.into_iter().filter(|pass| pass.frames > 0).collect();
    let all = &result["capture"];
    let flown = if zones.is_some() { &result["track"] } else { &result["route"] };
    Report { virage_version: None, zones: zones.map_or(1, Vec::len), reason: words(&result["reason"]), failure_code: None, game_exit_code: result["game_exit_code"].as_i64(),
        track_sha256: words(&flown["sha256"]), fps: number(all, "fps"), low1: number(all, "low_1pct_fps"), p50_ms: number(all, "p50_ms"),
        p95_ms: number(all, "p95_ms"), p99_ms: number(all, "p99_ms"), frames: frames(all), defender_samples: 0, froze: false, passes, status: status(result) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(name: &str, zones: usize) -> Route { Route { file: format!("D:/routes/{name}.json").into(), name: name.into(), track: zones > 1, zones } }

    fn runner() -> Runner {
        Runner { tool: Tool { exe: PathBuf::from("D:/r/meridian-runner.exe"), version: None, verified: false }, job: Job::Fly(route("pier", 1)) }
    }

    fn landed(result: Value, exit: i32) -> Landed {
        let dir = build_repairs::ScratchFolder::new("runner-read").unwrap();
        fs::create_dir_all(dir.0.join(OUT)).unwrap();
        fs::write(dir.0.join(OUT).join("result.json"), result.to_string()).unwrap();
        fs::write(dir.0.join(OUT).join("game-stderr.txt"), "from the game").unwrap();
        runner().read(&dir.0, exit, runner().explain_exit(exit)).unwrap()
    }

    #[test]
    fn it_needs_all_its_files_and_a_route_to_fly() {
        let dir = build_repairs::ScratchFolder::new("runner-find").unwrap();
        let program = dir.0.join("Meridian.exe");
        let project = json!({"build_dir": dir.0.join("work").to_string_lossy()});
        fs::create_dir_all(dir.0.join("runner/tools")).unwrap();
        for file in [EXE, "runner_camera.dll", "tools/PresentMon.exe"] {
            assert!(find_tool(&project, Some(&program)).unwrap_err().contains(Path::new(file).file_name().unwrap().to_str().unwrap()), "{file}");
            fs::write(dir.0.join("runner").join(file), "MZ").unwrap();
        }
        assert!(Runner::to_fly(&project, Some(&program), None).err().unwrap().contains("Record one first"));
        assert!(Runner::to_record(&project, Some(&program), "pier".into()).is_ok());
        fs::create_dir(dir.0.join("runner/routes")).unwrap();
        fs::write(dir.0.join("runner/routes/station-pan.json"), r#"{"schema": 1, "samples": [{"t": 60.0}]}"#).unwrap();
        assert_eq!(Runner::to_fly(&project, Some(&program), None).unwrap().what_flies(), "route station-pan");
        assert!(Runner::to_fly(&project, Some(&program), Some("station-pan")).is_ok());
        assert_eq!(Runner::to_fly(&project, Some(&program), Some("v2")).err().unwrap(), "Unknown track or route 'v2'. There are: station-pan.");
    }

    #[test]
    fn it_gets_the_options_of_the_contract() {
        let plan = freecam::Plan { build_exe: "D:/b/victory.exe".into(), game_exe: "D:/g/game.exe".into(), console: freecam::Console::S,
            prefixes: vec!["VICTORY_".into()], title_settings: Some("D:/f/settings/7952987A".into()), save: None, cache_dir: "D:/c".into(), runs_dir: "D:/f/measured".into() };
        let command = runner().command(&plan);
        let args: Vec<String> = command.as_std().get_args().map(|arg| arg.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(args, ["fly", "--route", "D:/routes/pier.json", "--build", "D:/b/victory.exe", "--game", "D:/g/game.exe", "--console", "series-s",
            "--cache", "D:/c", "--data", "D:/f/measured/data", "--out", "D:/f/measured/run", "--prefix", "VICTORY_", "--settings", "D:/f/settings/7952987A/settings.ini"]);
        let track = Runner { job: Job::Fly(route("city", 6)), ..runner() };
        assert_eq!(track.what_flies(), "track city, 6 zones");
        let flown: Vec<String> = track.command(&plan).as_std().get_args().take(3).map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(flown, ["fly", "--track", "D:/routes/city.json"]);
        let recorder = Runner { job: Job::Record { name: "my pier".into(), routes: "D:/w/routes".into() }, ..runner() }.command(&plan);
        let recorded: Vec<String> = recorder.as_std().get_args().map(|arg| arg.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(recorded[..5], ["--record-route", "my pier", "--routes", "D:/w/routes", "--build"]);
        assert_eq!(recorded[4..], args[3..]);
    }

    #[test]
    fn the_game_starts_from_a_copy_of_the_save() {
        let dir = build_repairs::ScratchFolder::new("runner-save").unwrap();
        let (save, settings) = (dir.0.join("openworld"), dir.0.join("settings").join("7952987A"));
        fs::create_dir_all(save.join("7952987A/saves")).unwrap();
        fs::write(save.join("7952987A/saves/0"), "progress").unwrap();
        fs::create_dir_all(settings.join("storage/settings")).unwrap();
        fs::write(settings.join("storage/settings/settings.xml"), "console").unwrap();
        let mut plan = freecam::Plan { build_exe: "b.exe".into(), game_exe: "g.exe".into(), console: freecam::Console::S, prefixes: Vec::new(),
            title_settings: Some(settings), save: Some(save.clone()), cache_dir: dir.0.join("cache"), runs_dir: dir.0.join("warmup") };
        runner().prepare(&plan).unwrap();
        let copy = dir.0.join("warmup").join(DATA).join("7952987A");
        assert_eq!(fs::read_to_string(copy.join("saves/0")).unwrap(), "progress");
        assert_eq!(fs::read_to_string(copy.join("storage/settings/settings.xml")).unwrap(), "console");
        fs::write(copy.join("saves/0"), "played").unwrap();
        assert_eq!(fs::read_to_string(save.join("7952987A/saves/0")).unwrap(), "progress");
        plan.save = None;
        assert!(runner().prepare(&plan).unwrap_err().contains("save"));
    }

    #[test]
    fn its_progress_lines_are_read() {
        let read = |line: &str| runner().progress(line).map(|p| (p.phase, p.fraction));
        assert_eq!(read(r#"{"phase":"route","progress":0.5,"text":""}"#), Some(("Flying".into(), 0.5)));
        assert_eq!(read(r#"{"phase":"done","progress":0.0}"#), Some(("Recorded".into(), 1.0)));
        assert_eq!(read(r#"{"phase":"new"}"#), None);
        assert_eq!(read("not JSON"), None);
        let zone = runner().progress(r#"{"phase":"route","progress":0.5,"zone":2,"zones":6,"zone_name":"house"}"#).unwrap();
        assert_eq!((zone.zone, zone.zones), (2, 6));
    }

    #[test]
    fn a_finished_flight_is_complete_and_a_failed_one_is_not() {
        let mut result = json!({"schema": 1, "status": "ok", "reason": null, "route": {"name": "pier", "sha256": "ab"}, "game_exit_code": 0,
            "capture": {"frames": 3000, "fps": 50.0, "low_1pct_fps": 40.0, "p50_ms": 20.0, "p95_ms": 22.0, "p99_ms": null}});
        let flown = landed(result.clone(), 0);
        assert!(flown.report.complete());
        assert_eq!((flown.report.fps, flown.report.low1, flown.report.p99_ms, flown.report.frames), (Some(50.0), Some(40.0), None, 3000));
        assert!(flown.log.contains("from the game"));

        result["status"] = json!("failed");
        result["reason"] = json!("the camera left the route");
        let flown = landed(result.clone(), 1);
        assert!(!flown.report.complete());
        assert_eq!((flown.report.reason.as_deref(), flown.exit_note), (Some("the camera left the route"), None));

        // Frames of a flight that could not be judged are no result.
        result["status"] = json!("not_judged");
        result["reason"] = Value::Null;
        let flown = landed(result, 1);
        assert!(!flown.report.complete() && flown.exit_note.is_some());
    }

    #[test]
    fn a_track_has_a_pass_for_each_measured_zone() {
        let capture = |frames: u64, fps: f64| json!({"frames": frames, "fps": fps, "low_1pct_fps": 40.0});
        let mut result = json!({"schema": 1, "status": "ok", "reason": null, "route": {"sha256": null}, "track": {"name": "city", "sha256": "cd"}, "game_exit_code": 0,
            "capture": capture(6000, 50.0), "zones": [{"name": "coast", "status": "ok", "capture": capture(3600, 60.0)}, {"name": "house", "status": "ok", "capture": capture(2400, 40.0)}]});
        let flown = landed(result.clone(), 0).report;
        assert!(flown.complete());
        assert_eq!((flown.fps, flown.frames, flown.zones, flown.track_sha256.as_deref()), (Some(50.0), 6000, 2, Some("cd")));
        assert_eq!(flown.passes.iter().map(|pass| (pass.index, pass.name.as_str(), pass.fps)).collect::<Vec<_>>(), [(1, "coast", Some(60.0)), (2, "house", Some(40.0))]);

        result["status"] = json!("failed");
        result["reason"] = json!("zone 2 (house): the world did not load");
        result["zones"][1] = json!({"name": "house", "status": "failed", "capture": {"frames": null}});
        let flown = landed(result, 1).report;
        assert!(!flown.complete());
        assert_eq!((flown.passes.len(), flown.passes[0].status.as_str()), (1, "complete"), "a measured zone stays");
    }

    #[test]
    fn a_summary_names_the_runner_and_its_route() {
        let mut summary = json!({"complete": true});
        runner().describe(&mut summary);
        assert_eq!(summary, json!({"complete": true, "comparable": true, "track": "pier", "zones": 1, "backend": "meridian-runner"}));
    }
}
