//! `meridian-cli`: starts a freecam flight and reads its state and log check, as one line of JSON on stdout.
//! It uses the builds, settings and results of the app. Everything else it says goes to stderr.
use super::*;
use crate::flight_backend::EventSink;
use crate::freecam::Console;
use crate::run_record::LockError;
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::LazyLock;

const USAGE: &str = "Usage:
  meridian-cli flight run --build <slug or name> [--console series-s|series-x] [--mcp] [--json]
  meridian-cli status [--run-id <id>] [--json]
  meridian-cli parity --run-id <id> [--json]

Prints one line of JSON. `flight run` prints it when the flight starts and ends with the flight.
--mcp says that meridian-mcp asks. Meridian then only flies when its setting for that is on.
Exit codes: 0 done, 1 flight failed or cancelled, 2 wrong arguments, 3 another run is active,
4 unknown build or run, 5 cannot start, or no report, 6 internal error.";

const USAGE_ERROR: i32 = 2;
const BUSY: i32 = 3;
const UNKNOWN: i32 = 4;
const REFUSED: i32 = 5;
const INTERNAL: i32 = 6;

/// An answer that is an error: the exit code and the JSON.
#[derive(Debug, PartialEq)]
struct Refusal(i32, Value);

fn refusal(exit: i32, code: &str, message: &str) -> Refusal {
    Refusal(exit, json!({"schema": 1, "error": {"code": code, "message": without_paths(message)}}))
}

fn mcp_disabled() -> Refusal {
    refusal(REFUSED, "mcp_disabled", "Meridian does not let AI assistants start flights. The user can allow it in Meridian under Settings.")
}

#[derive(Debug, PartialEq)]
enum Request {
    Flight { build: String, console: Console, mcp: bool },
    Status { run_id: Option<String> },
    Parity { run_id: String },
}

fn parse(args: &[String]) -> Result<Request, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (command, options) = match words.as_slice() {
        ["flight", "run", rest @ ..] => ("flight", rest),
        ["status", rest @ ..] => ("status", rest),
        ["parity", rest @ ..] => ("parity", rest),
        _ => return Err("Unknown command.".into()),
    };
    let (mut build, mut console, mut run_id, mut mcp) = (None, None, None, false);
    let mut options = options.iter();
    while let Some(option) = options.next() {
        // The output is always JSON. The option says so in scripts.
        if *option == "--json" { continue; }
        if (command, *option) == ("flight", "--mcp") { mcp = true; continue; }
        let slot = match (command, *option) {
            ("flight", "--build") => &mut build,
            ("flight", "--console") => &mut console,
            ("status" | "parity", "--run-id") => &mut run_id,
            _ => return Err(format!("Unknown option: {option}")),
        };
        let value = options.next().map(|value| value.trim()).filter(|value| !value.is_empty()).ok_or(format!("{option} needs a value."))?;
        if slot.replace(value.to_string()).is_some() { return Err(format!("{option} is there twice.")); }
    }
    match command {
        "flight" => Ok(Request::Flight {
            build: build.ok_or("--build is missing.")?,
            console: console.map_or(Ok(Console::DEFAULT), |id| Console::parse(&id))?,
            mcp,
        }),
        "status" => Ok(Request::Status { run_id }),
        _ => Ok(Request::Parity { run_id: run_id.ok_or("--run-id is missing.")? }),
    }
}

/// What the command line does with `args`. Returns the exit code.
pub fn cli_main(args: Vec<String>) -> i32 {
    let request = match parse(&args) {
        Ok(request) => request,
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "{USAGE}");
            return answer(Err(refusal(USAGE_ERROR, "invalid_input", &message)));
        }
    };
    let state = read_state();
    if let Some(message) = state.get(LOAD_ERROR).and_then(|v| v.as_str()) {
        return answer(Err(refusal(INTERNAL, "settings_unreadable", message)));
    }
    let roots = flight_roots(&state);
    match request {
        Request::Flight { mcp: true, .. } if !mcp_flights_allowed(&state) => answer(Err(mcp_disabled())),
        Request::Flight { build, console, .. } => fly(active_project(&state), &build, console),
        Request::Status { run_id } => answer(status(run_record::runs(), &roots, run_id.as_deref())),
        Request::Parity { run_id } => answer(parity(run_record::runs(), &roots, &run_id)),
    }
}

/// Prints the one line. A reader that is gone must not end a flight.
fn answer(result: Result<Value, Refusal>) -> i32 {
    let (exit, value) = match result { Ok(value) => (0, value), Err(Refusal(exit, value)) => (exit, value) };
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}").and_then(|_| out.flush());
    exit
}

/// Text without account names and folders of this PC.
fn without_paths(text: &str) -> String {
    static PATH: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(?:\b[a-z]:[\\/]|\\\\[^\\\s])[^"'<>|\r\n:;,*?()]*(?:<user>[^"'<>|\r\n:;,*?()]*)*"#).expect("fixed pattern")
    });
    PATH.replace_all(&issue_report::clean_copy(text), "<path>").into_owned()
}

fn clean_strings(value: &mut Value) {
    match value {
        Value::String(text) => *text = without_paths(text),
        Value::Array(items) => items.iter_mut().for_each(clean_strings),
        Value::Object(fields) => fields.values_mut().for_each(clean_strings),
        _ => {}
    }
}

/// The freecam folders of all projects, because the active one can change after a flight.
fn flight_roots(state: &Value) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = state["projects"].as_array().into_iter().flatten().map(freecam_run::flights_root)
        .filter(|root| !root.as_os_str().is_empty()).collect();
    roots.sort();
    roots.dedup();
    roots
}

/// The results folder of a flight. The id is compared with the names there and never made into a path.
fn flight_folder(roots: &[PathBuf], id: &str) -> Option<PathBuf> {
    roots.iter().filter_map(|root| fs::read_dir(root).ok()).flat_map(|entries| entries.flatten())
        .find(|entry| entry.file_name() == id && entry.path().join("freecam.json").is_file()).map(|entry| entry.path())
}

/// A build by its slug, or else by a name that only one build has.
fn find_build(cards: &[Value], wanted: &str) -> Result<(String, String), Refusal> {
    let field = |card: &Value, key: &str| card[key].as_str().unwrap_or("").to_string();
    let named: Vec<&Value> = cards.iter().filter(|card| field(card, "name") == wanted).collect();
    match cards.iter().find(|card| field(card, "slug") == wanted).or(if named.len() == 1 { Some(named[0]) } else { None }) {
        Some(card) => Ok((field(card, "slug"), field(card, "name"))),
        None => {
            let list = |cards: Vec<&Value>| cards.into_iter().map(|card| json!({"slug": field(card, "slug"), "name": field(card, "name")})).collect::<Vec<_>>();
            let (code, message, builds) = if named.is_empty() {
                ("unknown_build", "Meridian has no such build.", list(cards.iter().collect()))
            } else {
                ("ambiguous_build", "Several builds have this name. Use the slug.", list(named))
            };
            let mut refused = refusal(UNKNOWN, code, message);
            refused.1["error"]["available"] = json!(builds);
            Err(refused)
        }
    }
}

fn busy(active: Option<Value>) -> Refusal {
    let active = active.unwrap_or(Value::Null);
    let mut refused = refusal(BUSY, "busy", "A run is already active.");
    refused.1["error"]["active"] = json!({"run_id": active["run_id"], "kind": active["kind"].as_str().unwrap_or("unknown"), "started_utc": active["started_utc"]});
    refused
}

/// Shows what the Live Console shows.
struct Stderr;

impl EventSink for Stderr {
    fn send(&self, event: &str, payload: Value) {
        if event == "run:log" { let _ = writeln!(std::io::stderr(), "{}", payload["line"].as_str().unwrap_or("")); }
    }

    fn continue_queue(&self) -> Pin<Box<dyn Future<Output = ()> + Send>> { Box::pin(async {}) }
}

/// Starts the flight, prints its id and stays until it ends.
fn fly(project: &Value, build: &str, console: Console) -> i32 {
    let runs = run_record::runs();
    let prepared = find_build(&project_builds(project), build).and_then(|(slug, name)| {
        // First the lock: the checks can change the driver.
        let lock = runs.acquire().map_err(|err| match err {
            LockError::Busy => busy(runs.active()),
            LockError::Unavailable(message) => refusal(INTERNAL, "start_failed", &message),
        })?;
        // One whose Meridian was ended still flies.
        if memguard::process_snapshot().iter().any(|process| process.name.eq_ignore_ascii_case("virage.exe")) { return Err(busy(None)); }
        let flight = freecam_run::prepare_for_cli(Arc::new(Stderr), slug.clone(), lock).map_err(|message| refusal(REFUSED, "preflight_failed", &message))?;
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()
            .map_err(|err| refusal(INTERNAL, "start_failed", &err.to_string()))?;
        Ok((flight, runtime, slug, name))
    });
    let (flight, runtime, slug, name) = match prepared { Ok(parts) => parts, Err(refused) => return answer(Err(refused)) };
    let begun = flight.begin(runs, console);
    let id = begun.run_id().to_string();
    answer(Ok(json!({"schema": 1, "run_id": id, "state": "running", "build": {"slug": slug, "name": name}, "console": console.id()})));
    let finished = runtime.block_on(async {
        tokio::spawn(async move {
            // Ctrl+C ends the game too.
            while tokio::signal::ctrl_c().await.is_ok() { let _ = runs.request_cancel(&id); }
        });
        flight.run(runs, vec![console], Some(begun)).await
    });
    i32::from(!finished)
}

/// The numbers and the verdict of a saved flight.
fn flight_result(flight: &Value, folder: &Path) -> Value {
    let measured = &flight["measured"];
    json!({
        "outcome": outcome::of_flight(flight),
        "complete": flight["complete"] == true,
        "comparable": flight["comparable"] == true,
        "fps": measured["fps"], "low_1pct_fps": measured["low_1pct_fps"], "frames": measured["frames"],
        "has_parity_report": folder.join("gate_receipt.json").is_file(),
    })
}

/// The state of a run. Without an id: of the active run, or `idle`.
fn status(runs: &Runs, roots: &[PathBuf], id: Option<&str>) -> Result<Value, Refusal> {
    let record = match id {
        Some(id) => runs.read(id),
        None => match runs.active() { Some(active) => Some(active), None => return Ok(json!({"schema": 1, "state": "idle"})) },
    };
    let folder = id.and_then(|id| flight_folder(roots, id));
    let flight = folder.as_deref().and_then(freecam::past_flight);
    let mut answer = match (&record, &flight) {
        (Some(record), _) => {
            let keys = ["run_id", "kind", "state", "build", "console", "started_utc", "updated_utc", "phase", "scene", "progress", "live_fps", "message"];
            Value::Object(keys.iter().map(|key| (key.to_string(), record[*key].clone())).collect())
        }
        // A flight from before there were records.
        (None, Some(flight)) => {
            let code = outcome::of_flight(flight)["code"].clone();
            let state = if code == "cancelled" { "cancelled" } else if flight["complete"] == true { "completed" } else { "failed" };
            json!({"run_id": id, "kind": "freecam", "state": state, "build": flight["build"], "console": flight["console"], "started_utc": flight["started_utc"]})
        }
        (None, None) => return Err(refusal(UNKNOWN, "unknown_run", "Meridian has no such run.")),
    };
    answer["schema"] = json!(1);
    answer["result"] = match (&flight, &folder) {
        (Some(flight), Some(folder)) if answer["state"] != "running" => flight_result(flight, folder),
        _ => Value::Null,
    };
    clean_strings(&mut answer);
    Ok(answer)
}

/// The saved log check of a flight.
fn parity(runs: &Runs, roots: &[PathBuf], id: &str) -> Result<Value, Refusal> {
    let record = runs.read(id);
    if let Some(record) = &record {
        if record["kind"] != "freecam" { return Err(refusal(REFUSED, "wrong_kind", "This is not a freecam flight.")); }
        if record["state"] == "running" { return Err(refusal(REFUSED, "not_finished", "The flight has not ended yet.")); }
    }
    let Some(folder) = flight_folder(roots, id) else {
        return Err(if record.is_some() { refusal(REFUSED, "no_report", "The flight left no results.") } else { refusal(UNKNOWN, "unknown_run", "Meridian has no such run.") });
    };
    let mut receipt: Value = fs::read(folder.join("gate_receipt.json")).ok().and_then(|text| serde_json::from_slice(&text).ok())
        .ok_or_else(|| refusal(REFUSED, "no_report", "The flight has no measured part, so its log was not checked."))?;
    clean_strings(&mut receipt);
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> { line.split(' ').map(str::to_string).collect() }

    fn code(refused: Result<Value, Refusal>) -> (i32, String) {
        let Refusal(exit, value) = refused.unwrap_err();
        (exit, value["error"]["code"].as_str().unwrap().to_string())
    }

    #[test]
    fn arguments_are_read_or_refused() {
        assert_eq!(parse(&args("flight run --build larp --json")), Ok(Request::Flight { build: "larp".into(), console: Console::S, mcp: false }));
        assert_eq!(parse(&args("flight run --console series-x --build larp")), Ok(Request::Flight { build: "larp".into(), console: Console::X, mcp: false }));
        assert_eq!(parse(&args("flight run --build larp --mcp --json")), Ok(Request::Flight { build: "larp".into(), console: Console::S, mcp: true }));
        assert_eq!(parse(&args("status --json")), Ok(Request::Status { run_id: None }));
        assert_eq!(parse(&args("parity --run-id a --json")), Ok(Request::Parity { run_id: "a".into() }));
        for wrong in ["", "flight", "flight run", "flight run --build", "flight run --build a --build b", "flight run --build a --console ps5",
            "parity", "status --build a", "status --run-id", "status --mcp", "flight run --build a --exe x"] {
            assert!(parse(&args(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn mcp_flights_are_off_until_the_user_allows_them() {
        for state in [json!({}), json!({"mcp_flights": false}), json!({"mcp_flights": "yes"}), json!({"projects": [{"mcp_flights": true}]})] {
            assert!(!mcp_flights_allowed(&state), "{state}");
        }
        assert!(mcp_flights_allowed(&json!({"mcp_flights": true})));
        assert_eq!(code(Err(mcp_disabled())), (5, "mcp_disabled".into()));
    }

    #[test]
    fn a_build_is_found_by_slug_or_by_its_only_name() {
        let cards = [json!({"slug": "a", "name": "Same"}), json!({"slug": "b", "name": "Same"}), json!({"slug": "c", "name": "a"}), json!({"slug": "d", "name": "Own"})];
        assert_eq!(find_build(&cards, "a").unwrap(), ("a".into(), "Same".into()), "a slug goes before a name");
        assert_eq!(find_build(&cards, "Own").unwrap().0, "d");
        let Refusal(exit, value) = find_build(&cards, "Same").unwrap_err();
        assert_eq!((exit, &value["error"]["code"], value["error"]["available"].as_array().unwrap().len()), (4, &json!("ambiguous_build"), 2));
        let Refusal(_, value) = find_build(&cards, "D:/game.exe").unwrap_err();
        assert_eq!((&value["error"]["code"], value["error"]["available"].as_array().unwrap().len()), (&json!("unknown_build"), 4));
    }

    #[test]
    fn answers_name_no_folder() {
        assert_eq!(without_paths(r"Could not read D:\Game DEV\x\run.json: Access denied"), "Could not read <path>: Access denied");
        assert_eq!(without_paths(r#"at "\\server\share\a b", then"#), r#"at "<path>", then"#);
        assert_eq!(without_paths("zone 3/6 at 10:30, 59.9 fps"), "zone 3/6 at 10:30, 59.9 fps");
        assert!(!without_paths(r"no C:\Users\someone here\AppData\x.log").contains("someone"));
    }

    #[test]
    fn status_and_parity_of_running_ended_and_older_runs() {
        let dir = build_repairs::ScratchFolder::new("cli").unwrap();
        let (runs, roots) = (Runs::new(dir.0.join("runs")), [dir.0.join("freecam")]);
        let root = &roots[0];
        assert_eq!(status(&runs, &roots, None).unwrap(), json!({"schema": 1, "state": "idle"}));
        assert_eq!(code(status(&runs, &roots, Some("a"))), (4, "unknown_run".into()));

        let lock = runs.acquire().unwrap();
        let record = runs.begin("a", "freecam", "Build A", Some("series-s"), "2026-12-23T10:00:00Z");
        let now = status(&runs, &roots, None).unwrap();
        assert_eq!((&now["run_id"], &now["state"], &now["phase"], &now["result"]), (&json!("a"), &json!("running"), &json!("starting"), &Value::Null));
        assert!(now.get("started_unix").is_none());
        assert_eq!(code(parity(&runs, &roots, "a")), (5, "not_finished".into()));
        record.finish("failed", r"Could not start D:\tools\virage.exe");
        assert_eq!(status(&runs, &roots, Some("a")).unwrap()["message"], "Could not start <path>");
        assert_eq!(code(parity(&runs, &roots, "a")), (5, "no_report".into()));
        runs.begin("k", "kit", "Kit", None, "2026-12-23T10:00:00Z").finish("completed", "");
        assert_eq!(code(parity(&runs, &roots, "k")), (5, "wrong_kind".into()));
        drop(lock);

        // A flight without a record.
        fs::create_dir_all(root.join("old")).unwrap();
        fs::write(root.join("old/freecam.json"), json!({"kind": "freecam", "build": "Old", "console": "series-x", "complete": true, "comparable": true,
            "status": "complete", "measured": {"fps": 60.0, "low_1pct_fps": 50.0, "frames": 100}}).to_string()).unwrap();
        assert_eq!(code(parity(&runs, &roots, "old")), (5, "no_report".into()));
        fs::write(root.join("old/gate_receipt.json"), json!({"schema": "activity/gate-receipt", "parity": {"status": "PASS", "detail": r"D:\x\y"}}).to_string()).unwrap();
        let old = status(&runs, &roots, Some("old")).unwrap();
        assert_eq!((&old["state"], &old["result"]["fps"], &old["result"]["outcome"]["code"], &old["result"]["has_parity_report"]),
            (&json!("completed"), &json!(60.0), &json!("ok"), &json!(true)));
        assert_eq!(parity(&runs, &roots, "old").unwrap()["parity"], json!({"status": "PASS", "detail": "<path>"}));
        assert_eq!(code(parity(&runs, &roots, "../freecam/old")), (4, "unknown_run".into()));
    }
}
