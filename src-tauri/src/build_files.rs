//! The files Setup leaves for one build in the project's build folder:
//! `<id>-src` (source and compiled program), `<id>-run` (a separate run folder, larp family only)
//! and `build-info/<id>.json`.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Victory,
    Larp,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Victory => "victory",
            Family::Larp => "larp",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Family::Victory, Family::Larp].into_iter().find(|family| text.trim().eq_ignore_ascii_case(family.name()))
    }

    /// Records without a family are old. The names of the known VIctory forks decide then.
    fn guess(text: &str) -> Self {
        const VICTORY_FORKS: [&str; 10] = [
            "echidna", "foxhound", "hyphen", "leila", "miranda", "qfv", "revive", "vertex", "vesper", "victory",
        ];
        let text = text.to_ascii_lowercase();
        if VICTORY_FORKS.iter().any(|fork| text.contains(fork)) { Family::Victory } else { Family::Larp }
    }
}

/// Reads a JSON file that may start with a byte order mark. Unreadable or invalid files give `None`.
pub fn read_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()
}

/// Writes a file and the folders it needs.
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    path.parent().map_or(Ok(()), fs::create_dir_all)
        .and_then(|_| fs::write(path, bytes))
        .map_err(|e| format!("Could not write {}: {e}", path.display()))
}

pub struct BuildFiles {
    pub id: String,
    base: PathBuf,
    record: Value,
}

impl BuildFiles {
    pub fn open(base: &Path, id: &str) -> Self {
        let record = read_json(&base.join("build-info").join(format!("{id}.json"))).unwrap_or_default();
        Self { id: id.to_owned(), base: base.to_owned(), record }
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn source(&self) -> PathBuf {
        self.base.join(format!("{}-src", self.id))
    }

    /// A text field of the build record; empty when it is missing.
    pub fn field(&self, key: &str) -> &str {
        self.record[key].as_str().unwrap_or_default()
    }

    /// A field that holds one text or a list of them.
    pub fn list(&self, key: &str) -> Vec<&str> {
        match &self.record[key] {
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
            Value::String(one) => vec![one],
            _ => Vec::new(),
        }
    }

    /// Where the program can be, the copy in the run folder first.
    fn programs(&self) -> impl Iterator<Item = PathBuf> {
        let run = Some(self.field("runExe")).filter(|name| !name.is_empty())
            .map(|name| self.base.join(format!("{}-run", self.id)).join(name));
        let compiled = Some(self.field("exe")).filter(|name| !name.is_empty())
            .map(|name| self.source().join(name));
        run.into_iter().chain(compiled)
    }

    pub fn program(&self) -> Option<PathBuf> {
        self.programs().find(|path| path.is_file())
    }

    /// Setup finished this build and the program it starts from is still there.
    pub fn is_installed(&self) -> bool {
        let safe_id = !self.id.is_empty()
            && !self.id.starts_with('-')
            && self.id.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
        safe_id
            && !self.base.as_os_str().is_empty()
            && self.record["ready"] == true
            && self.programs().next().is_some_and(|path| path.is_file())
    }

    pub fn recorded_family(&self) -> Option<Family> {
        Family::parse(self.field("family"))
    }

    pub fn family_or_guess(&self, name: &str, source: &str) -> Family {
        self.recorded_family().unwrap_or_else(|| Family::guess(&format!("{name} {source}")))
    }

    pub fn has_mod_hook(&self) -> bool {
        self.record["viperLink"] == true
    }

    /// Whether one of this build's compile logs mentions `text`.
    pub fn compile_log_mentions(&self, text: &str) -> bool {
        ["", "-engine"].iter().any(|part| {
            let log = self.base.join("logs").join(format!("build-{}{part}.log", self.id));
            fs::read(log).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(text))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use build_repairs::ScratchFolder;

    fn build(record: Value) -> (ScratchFolder, BuildFiles) {
        let dir = ScratchFolder::new("build-files").unwrap();
        write_file(&dir.0.join("build-info/demo.json"), format!("\u{feff}{record}").as_bytes()).unwrap();
        let files = BuildFiles::open(&dir.0, "demo");
        (dir, files)
    }

    #[test]
    fn a_missing_run_copy_is_not_installed_even_when_the_compiled_program_exists() {
        let (dir, files) = build(json!({"ready": true, "exe": "demo.exe", "runExe": "demo.exe"}));
        write_file(&files.source().join("demo.exe"), b"MZ").unwrap();
        assert!(!files.is_installed());
        assert_eq!(files.program(), Some(files.source().join("demo.exe")));
        write_file(&dir.0.join("demo-run").join("demo.exe"), b"MZ").unwrap();
        assert!(files.is_installed());
        assert_eq!(files.program(), Some(dir.0.join("demo-run").join("demo.exe")));
    }

    #[test]
    fn unfinished_and_unsafe_records_are_not_installed() {
        let (dir, files) = build(json!({"ready": false, "exe": "demo.exe"}));
        write_file(&files.source().join("demo.exe"), b"MZ").unwrap();
        assert!(!files.is_installed());
        for id in ["", "-demo", "../demo", "Demo"] {
            assert!(!BuildFiles::open(&dir.0, id).is_installed(), "{id}");
        }
    }

    #[test]
    fn the_recorded_family_wins_over_the_name() {
        let (_dir, files) = build(json!({"family": "larp"}));
        assert_eq!(files.family_or_guess("VIctory", ""), Family::Larp);
        let (_dir, files) = build(json!({}));
        assert_eq!(files.family_or_guess("ReVIve", ""), Family::Victory);
        assert_eq!(files.family_or_guess("MiniXS", "https://github.com/example/minixs"), Family::Larp);
    }
}
