//! Tells other processes which run is active: Meridian's window and `meridian-cli` never run at the same time,
//! and each can read what the other one flies. In `<app data>\runs`:
//!
//! - `run.lock`: empty. Whoever runs a flight, a kit or a build holds an exclusive lock on it. Windows frees the
//!   lock when the process ends, however it ends, so it is never stale.
//! - `active.json`: the id and kind of the run that holds the lock.
//! - `<run id>.json`: the state of one run.
//! - `<run id>.cancel`: asks the process that flies this run to stop.
use super::*;
use std::fs::{File, TryLockError};
use std::sync::{LazyLock, Weak};

const KEPT_RECORDS: usize = 50;
const ACTIVE: &str = "active.json";

/// Held for as long as a run lasts, also over the runs of a queue.
pub(crate) struct RunLock { _file: File }

#[derive(Debug)]
pub(crate) enum LockError {
    /// Another process runs something.
    Busy,
    /// The lock file cannot be used at all.
    Unavailable(String),
}

pub(crate) struct Runs {
    dir: PathBuf,
    /// The lock of this process. Its parts that start each other share one.
    held: Mutex<Weak<RunLock>>,
}

/// The runs of this user.
pub(crate) fn runs() -> &'static Runs {
    static RUNS: LazyLock<Runs> = LazyLock::new(|| Runs::new(app_data_dir().join("runs")));
    &RUNS
}

/// The lock for something the window starts. A folder that cannot be used must not stop it, as before there was a lock.
pub(crate) fn lock_for_app() -> Result<Option<Arc<RunLock>>, String> {
    match runs().acquire() {
        Ok(lock) => Ok(Some(lock)),
        Err(LockError::Unavailable(_)) => Ok(None),
        Err(LockError::Busy) => Err("A run outside this Meridian window is active. Wait for it to finish. Abort can stop it if it is a freecam flight.".to_string()),
    }
}

impl Runs {
    pub(crate) fn new(dir: PathBuf) -> Self { Self { dir, held: Mutex::new(Weak::new()) } }

    fn open(&self, create: bool) -> std::io::Result<File> {
        fs::OpenOptions::new().read(true).write(true).create(create).truncate(false).open(self.dir.join("run.lock"))
    }

    /// Takes the lock, or shares it when this process has it already.
    pub(crate) fn acquire(&self) -> Result<Arc<RunLock>, LockError> {
        let unavailable = |err: std::io::Error| LockError::Unavailable(format!("{}: {}", display_path(&self.dir), err));
        let mut held = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(lock) = held.upgrade() { return Ok(lock); }
        fs::create_dir_all(&self.dir).map_err(unavailable)?;
        let file = self.open(true).map_err(unavailable)?;
        // `is_held` takes the lock for an instant, so one refusal says nothing yet.
        for attempt in 0..10 {
            if attempt > 0 { std::thread::sleep(Duration::from_millis(30)); }
            match file.try_lock() {
                Ok(()) => {
                    let lock = Arc::new(RunLock { _file: file });
                    *held = Arc::downgrade(&lock);
                    return Ok(lock);
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(err)) => return Err(unavailable(err)),
            }
        }
        Err(LockError::Busy)
    }

    fn held_here(&self) -> bool {
        self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).strong_count() > 0
    }

    fn is_held(&self) -> bool {
        self.held_here() || self.open(false).is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
    }

    /// Writes down that a run starts. Needs the lock.
    pub(crate) fn begin(&self, id: &str, kind: &str, build: &str, console: Option<&str>, started_utc: &str) -> RunRecord {
        self.prune();
        let _ = fs::remove_file(self.dir.join(format!("{id}.cancel")));
        let record = RunRecord {
            dir: self.dir.clone(),
            id: id.to_string(),
            value: Mutex::new(json!({"schema": 1, "run_id": id, "kind": kind, "state": "running", "build": build, "console": console,
                "started_utc": started_utc, "started_unix": unix_now(), "updated_utc": started_utc, "phase": "starting", "scene": null, "progress": null,
                "live_fps": null, "message": null})),
        };
        // First the pointer: a record that nothing points to counts as interrupted.
        let _ = write_json(&self.dir.join(ACTIVE), &json!({"run_id": id, "kind": kind}));
        record.save();
        record
    }

    /// Removes the oldest records.
    fn prune(&self) {
        let mut records: Vec<(SystemTime, PathBuf)> = fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "json") && path.file_name().is_some_and(|n| n != ACTIVE))
            .filter_map(|path| Some((fs::metadata(&path).ok()?.modified().ok()?, path))).collect();
        records.sort();
        let extra = records.len().saturating_sub(KEPT_RECORDS - 1);
        for (_, path) in records.into_iter().take(extra) {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(path.with_extension("cancel"));
        }
    }

    /// The id is compared with the names in the folder and never made into a path.
    fn saved(&self, id: &str) -> Option<Value> {
        let path = fs::read_dir(&self.dir).ok()?.flatten().map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|e| e == "json") && path.file_stem().is_some_and(|stem| stem == id) && path.file_name().is_some_and(|n| n != ACTIVE))?;
        read_json(&path)
    }

    /// What is known about a run. A run whose process ended without a last word is `interrupted`.
    pub(crate) fn read(&self, id: &str) -> Option<Value> {
        let record = self.saved(id)?;
        let ours = || read_json(&self.dir.join(ACTIVE)).is_some_and(|active| active["run_id"] == id);
        if record["state"] != "running" || (self.is_held() && ours()) { return Some(record); }
        // It may have ended while this looked at the lock.
        let mut record = self.saved(id)?;
        if record["state"] == "running" {
            record["state"] = json!("interrupted");
            record["phase"] = Value::Null;
        }
        Some(record)
    }

    /// The active run, in this process or another. Between two runs of a queue its id is null.
    pub(crate) fn active(&self) -> Option<Value> {
        if !self.is_held() { return None; }
        let pointer = read_json(&self.dir.join(ACTIVE)).unwrap_or(Value::Null);
        Some(pointer["run_id"].as_str().and_then(|id| self.saved(id)).filter(|record| record["state"] == "running")
            .unwrap_or_else(|| json!({"schema": 1, "run_id": null, "kind": "unknown", "state": "running", "phase": "starting"})))
    }

    /// The active run when another process has it.
    pub(crate) fn elsewhere(&self) -> Option<Value> {
        if self.held_here() { None } else { self.active() }
    }

    /// Asks whoever flies this run to stop.
    pub(crate) fn request_cancel(&self, id: &str) -> std::io::Result<()> {
        fs::write(self.dir.join(format!("{id}.cancel")), "")
    }
}

/// The record of a run that this process does.
pub(crate) struct RunRecord {
    dir: PathBuf,
    id: String,
    value: Mutex<Value>,
}

impl RunRecord {
    pub(crate) fn id(&self) -> &str { &self.id }

    /// Changes fields in memory; `save` writes them.
    pub(crate) fn set(&self, fields: Value) {
        let (Ok(mut value), Value::Object(fields)) = (self.value.lock(), fields) else { return };
        for (key, field) in fields { value[key] = field; }
    }

    /// A record that cannot be written must not stop a run.
    pub(crate) fn save(&self) {
        self.set(json!({"updated_utc": memguard::utc_now_rfc3339()}));
        if let Ok(value) = self.value.lock() { let _ = write_json(&self.dir.join(format!("{}.json", self.id)), &value); }
    }

    /// `state`: completed, failed, cancelled or interrupted.
    pub(crate) fn finish(&self, state: &str, message: &str) {
        self.set(json!({"state": state, "phase": null, "live_fps": null, "message": if message.is_empty() { Value::Null } else { json!(message) }}));
        self.save();
        let _ = fs::remove_file(self.cancel_file());
    }

    fn cancel_file(&self) -> PathBuf { self.dir.join(format!("{}.cancel", self.id)) }

    pub(crate) fn cancel_requested(&self) -> bool { self.cancel_file().exists() }
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_secs()).unwrap_or(0)
}

/// Replaces the file in one step, so a reader never sees half of it. Windows refuses that while the file is being read.
fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, value.to_string())?;
    let mut result = fs::rename(&tmp, path);
    for _ in 0..5 {
        if result.is_ok() { break; }
        std::thread::sleep(Duration::from_millis(20));
        result = fs::rename(&tmp, path);
    }
    result
}

fn read_json(path: &Path) -> Option<Value> {
    (0..5).find_map(|attempt| {
        if attempt > 0 {
            if !path.exists() { return None; }
            std::thread::sleep(Duration::from_millis(10));
        }
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = "2026-12-23T10:00:00Z";

    /// Two `Runs` of one folder stand for two processes: each opens the lock file for itself.
    fn two() -> (build_repairs::ScratchFolder, Runs, Runs) {
        let dir = build_repairs::ScratchFolder::new("runs").unwrap();
        let (one, other) = (Runs::new(dir.0.join("runs")), Runs::new(dir.0.join("runs")));
        (dir, one, other)
    }

    #[test]
    fn only_one_process_gets_the_lock() {
        let (_dir, one, other) = two();
        assert!(other.active().is_none(), "no folder yet");
        let lock = one.acquire().unwrap();
        let again = one.acquire().unwrap();
        assert!(Arc::ptr_eq(&lock, &again), "one process shares its lock");
        assert!(matches!(other.acquire(), Err(LockError::Busy)));
        assert!(other.elsewhere().is_some() && one.elsewhere().is_none());
        drop(lock);
        assert!(matches!(other.acquire(), Err(LockError::Busy)), "a run that follows still has it");
        drop(again);
        assert!(other.elsewhere().is_none());
        other.acquire().unwrap();
    }

    #[test]
    fn another_process_reads_the_state_and_can_cancel() {
        let (_dir, one, other) = two();
        let lock = one.acquire().unwrap();
        assert_eq!(other.active().unwrap()["run_id"], Value::Null, "nothing has started yet");
        let record = one.begin("a", "freecam", "Build A", Some("series-s"), START);
        record.set(json!({"phase": "measured", "progress": 0.5}));
        record.save();
        let seen = other.read("a").unwrap();
        assert_eq!((&seen["state"], &seen["phase"], &seen["progress"]), (&json!("running"), &json!("measured"), &json!(0.5)));
        assert_eq!(other.active().unwrap()["run_id"], "a");
        assert!(!record.cancel_requested());
        other.request_cancel("a").unwrap();
        assert!(record.cancel_requested());
        record.finish("cancelled", "Cancelled.");
        assert!(!record.cancel_requested());
        drop(lock);
        let seen = other.read("a").unwrap();
        assert_eq!((&seen["state"], &seen["message"]), (&json!("cancelled"), &json!("Cancelled.")));
        assert!(other.active().is_none());
    }

    #[test]
    fn a_run_without_a_last_word_is_interrupted() {
        let (_dir, one, other) = two();
        let lock = one.acquire().unwrap();
        let _dead = one.begin("a", "freecam", "A", None, START);
        drop(lock);
        assert_eq!(other.read("a").unwrap()["state"], "interrupted");
        // Also while a later run has the lock.
        let _lock = one.acquire().unwrap();
        let _next = one.begin("b", "kit", "B", None, START);
        assert_eq!(other.read("a").unwrap()["state"], "interrupted");
        assert_eq!(other.read("b").unwrap()["state"], "running");
    }

    #[test]
    fn an_id_is_no_path_and_old_records_go() {
        let (dir, one, _) = two();
        fs::write(dir.0.join("secret.json"), "{\"state\":\"completed\"}").unwrap();
        let _lock = one.acquire().unwrap();
        for i in 0..KEPT_RECORDS + 5 { one.begin(&format!("r{i}"), "freecam", "A", None, START).finish("completed", ""); }
        for id in ["../secret", "..\\secret", "active", ""] { assert!(one.read(id).is_none(), "{id}"); }
        let records = fs::read_dir(dir.0.join("runs")).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).count();
        assert_eq!(records, KEPT_RECORDS + 1, "and active.json");
        assert!(one.read(&format!("r{}", KEPT_RECORDS + 4)).is_some());
    }
}
