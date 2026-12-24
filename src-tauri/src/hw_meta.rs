//! GPU power limit and system model collection for run metadata.
//! Every probe is best effort and never panics or stalls past the command timeout.

use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const NVIDIA_QUERY: &str =
    "--query-gpu=name,power.limit,enforced.power.limit,power.default_limit,power.max_limit";
const NVIDIA_FORMAT: &str = "--format=csv,noheader,nounits";
const WMI_COMMAND: &str =
    "Get-CimInstance Win32_ComputerSystem | Select-Object Manufacturer,Model | ConvertTo-Json -Compress";

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct HwMeta {
    pub gpu_name: Option<String>,
    pub gpu_power_limit_w: Option<f64>,
    pub gpu_power_enforced_w: Option<f64>,
    pub gpu_power_default_w: Option<f64>,
    pub gpu_power_max_w: Option<f64>,
    pub system_manufacturer: Option<String>,
    pub system_model: Option<String>,
}

fn search_path_for(dir_var: &OsStr) -> Option<PathBuf> {
    for dir in env::split_paths(dir_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join("nvidia-smi.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// First `nvidia-smi.exe` found on PATH, else the System32 copy when present.
pub fn nvidia_smi_path() -> Option<PathBuf> {
    if let Some(path_var) = env::var_os("PATH") {
        if let Some(found) = search_path_for(&path_var) {
            return Some(found);
        }
    }
    let fallback = Path::new(r"C:\Windows\System32\nvidia-smi.exe");
    if fallback.is_file() {
        Some(fallback.to_path_buf())
    } else {
        None
    }
}

fn clean_name_field(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("n/a")
        || trimmed.eq_ignore_ascii_case("[n/a]")
    {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_number_field(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("n/a")
        || trimmed.eq_ignore_ascii_case("[n/a]")
    {
        return None;
    }
    match trimmed.parse::<f64>() {
        Ok(value) if value.is_finite() => Some(value),
        _ => None,
    }
}

/// Whether two GPU names denote the same adapter: same letters and digits, ignoring case,
/// spaces and punctuation (`NVIDIA GeForce RTX 4070` vs `nvidia geforce rtx-4070`).
pub(crate) fn gpu_names_match(a: &str, b: &str) -> bool {
    fn normalized(name: &str) -> String {
        name.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect()
    }
    let (a, b) = (normalized(a), normalized(b));
    !a.is_empty() && a == b
}

fn parse_nvidia_power_line(line: &str) -> Option<(Option<String>, [Option<f64>; 4])> {
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    if parts.len() < 5 {
        return None;
    }
    let name = clean_name_field(parts[0]);
    let values = [
        parse_number_field(parts[1]),
        parse_number_field(parts[2]),
        parse_number_field(parts[3]),
        parse_number_field(parts[4]),
    ];
    Some((name, values))
}

/// Parse the CSV output of an `nvidia-smi` power query into the GPU name and
/// `[limit, enforced, default, max]` in watts.
///
/// Fail-closed on multi-GPU output: with no `wanted` name, or when `wanted` matches
/// zero or several adapters, this returns None instead of silently taking the first
/// enumerated GPU (which need not be the one that rendered the run).
pub fn parse_nvidia_power_csv_for(output: &str, wanted: Option<&str>) -> Option<(Option<String>, [Option<f64>; 4])> {
    let rows: Vec<_> = output.lines().map(str::trim).filter(|line| !line.is_empty())
        .filter_map(parse_nvidia_power_line).collect();
    let chosen = match wanted {
        Some(wanted) => rows.into_iter().filter(|(name, _)| name.as_deref().is_some_and(|name| gpu_names_match(name, wanted))).collect::<Vec<_>>(),
        None => rows,
    };
    let [row] = chosen.as_slice() else { return None };
    Some(row.clone())
}

/// Parse a power query that is known to come from a single GPU (see `parse_nvidia_power_csv_for`).
pub fn parse_nvidia_power_csv(output: &str) -> Option<(Option<String>, [Option<f64>; 4])> {
    parse_nvidia_power_csv_for(output, None)
}

fn clean_system_field(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let placeholders = [
        "null",
        "n/a",
        "[n/a]",
        "to be filled by o.e.m.",
        "system manufacturer",
        "system product name",
    ];
    if placeholders
        .iter()
        .any(|placeholder| trimmed.eq_ignore_ascii_case(placeholder))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn value_field(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) => clean_system_field(text),
        Some(Value::Null) | None => None,
        Some(other) => clean_system_field(&other.to_string()),
    }
}

fn object_field<'a>(object: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a Value> {
    if let Some(value) = object.get(key) {
        return Some(value);
    }
    object
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value)
}

/// Parse compressed JSON from a `Win32_ComputerSystem` Manufacturer/Model query.
pub fn parse_computer_system_json(json: &str) -> (Option<String>, Option<String>) {
    let trimmed = json.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    let parsed: Value = match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(_) => return (None, None),
    };
    let object = match &parsed {
        Value::Object(map) => Some(map),
        Value::Array(items) => items.iter().find_map(|item| match item {
            Value::Object(map) => Some(map),
            _ => None,
        }),
        _ => None,
    };
    let object = match object {
        Some(map) => map,
        None => return (None, None),
    };
    let manufacturer = value_field(object_field(object, "Manufacturer"));
    let model = value_field(object_field(object, "Model"));
    (manufacturer, model)
}

pub(crate) fn hidden_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

pub(crate) fn run_with_timeout(command: Command) -> Option<String> {
    run_with_timeout_for(command, COMMAND_TIMEOUT)
}

pub(crate) fn run_with_timeout_for(mut command: Command, timeout: Duration) -> Option<String> {
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn probe_gpu(meta: &mut HwMeta) {
    let path = match nvidia_smi_path() {
        Some(path) => path,
        None => return,
    };
    let mut command = hidden_command(&path);
    command.arg(NVIDIA_QUERY).arg(NVIDIA_FORMAT);
    let output = match run_with_timeout(command) {
        Some(output) => output,
        None => return,
    };
    // No rendering adapter is known at probe time, so with several NVIDIA GPUs this
    // stays unset (fail-closed) instead of recording whichever one enumerated first.
    if let Some((name, values)) = parse_nvidia_power_csv(&output) {
        meta.gpu_name = name;
        meta.gpu_power_limit_w = values[0];
        meta.gpu_power_enforced_w = values[1];
        meta.gpu_power_default_w = values[2];
        meta.gpu_power_max_w = values[3];
    }
}

fn probe_system(meta: &mut HwMeta) {
    let mut command = hidden_command(Path::new("powershell.exe"));
    command
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(WMI_COMMAND);
    let output = match run_with_timeout(command) {
        Some(output) => output,
        None => return,
    };
    let (manufacturer, model) = parse_computer_system_json(&output);
    meta.system_manufacturer = manufacturer;
    meta.system_model = model;
}

/// Run both probes. Any failure leaves the affected fields as None.
pub fn probe() -> HwMeta {
    let mut meta = HwMeta::default();
    probe_gpu(&mut meta);
    probe_system(&mut meta);
    meta
}

fn cache_cell() -> &'static OnceLock<HwMeta> {
    static CACHE: OnceLock<HwMeta> = OnceLock::new();
    &CACHE
}

/// Probe once per process and return a clone of the cached result.
pub fn cached() -> HwMeta {
    cache_cell().get_or_init(probe).clone()
}

/// Fill the cache on a background thread.
pub fn warm_up_in_background() {
    let _ = thread::Builder::new()
        .name("hw-meta-warm-up".to_string())
        .spawn(|| {
            let _ = cached();
        });
}

fn rounded_watts(value: f64) -> i64 {
    value.round() as i64
}

/// Human readable power label, for example `115 W (default 115, max 140)`.
pub fn power_label(meta: &HwMeta) -> Option<String> {
    let primary = meta.gpu_power_enforced_w.or(meta.gpu_power_limit_w)?;
    let mut extras: Vec<String> = Vec::new();
    if let Some(default_w) = meta.gpu_power_default_w {
        extras.push(format!("default {}", rounded_watts(default_w)));
    }
    if let Some(max_w) = meta.gpu_power_max_w {
        extras.push(format!("max {}", rounded_watts(max_w)));
    }
    if extras.is_empty() {
        Some(format!("{} W", rounded_watts(primary)))
    } else {
        Some(format!(
            "{} W ({})",
            rounded_watts(primary),
            extras.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_normal_csv_line() {
        let line = "NVIDIA GeForce RTX 4070, 200.00, 115.00, 200.00, 215.00\n";
        let parsed = parse_nvidia_power_csv(line).expect("valid line");
        assert_eq!(parsed.0.as_deref(), Some("NVIDIA GeForce RTX 4070"));
        assert_eq!(parsed.1, [Some(200.0), Some(115.0), Some(200.0), Some(215.0)]);
    }

    #[test]
    fn parses_na_fields_as_none() {
        let line = "NVIDIA GeForce RTX 3050, [N/A], N/A, , [N/A]";
        let parsed = parse_nvidia_power_csv(line).expect("valid line");
        assert_eq!(parsed.0.as_deref(), Some("NVIDIA GeForce RTX 3050"));
        assert_eq!(parsed.1, [None, None, None, None]);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_nvidia_power_csv("garbage output without fields").is_none());
        assert!(parse_nvidia_power_csv("").is_none());
        assert!(parse_nvidia_power_csv("\n   \n").is_none());
    }

    #[test]
    fn multiple_gpus_without_a_wanted_name_are_ambiguous() {
        // Fail-closed: two enumerated GPUs and no known rendering adapter must not
        // silently record the first line (index 0).
        let output = "\n  \nNVIDIA A, 100.5, 90.5, 100.5, 120.5\nNVIDIA B, 300, 300, 300, 400\n";
        assert!(parse_nvidia_power_csv(output).is_none());
        assert!(parse_nvidia_power_csv_for(output, Some("NVIDIA C")).is_none());
        // A known adapter name selects its own line, second one included.
        let parsed = parse_nvidia_power_csv_for(output, Some("nvidia b")).expect("wanted line");
        assert_eq!(parsed.0.as_deref(), Some("NVIDIA B"));
        assert_eq!(parsed.1, [Some(300.0), Some(300.0), Some(300.0), Some(400.0)]);
        // Blank lines before a single GPU still parse.
        let parsed = parse_nvidia_power_csv("\n\nNVIDIA A, 100.5, 90.5, 100.5, 120.5\n").expect("valid line");
        assert_eq!(parsed.0.as_deref(), Some("NVIDIA A"));
    }

    #[test]
    fn parses_wmi_json_normal() {
        let json = r#"{"Manufacturer":"Dell Inc.","Model":"Precision 3660"}"#;
        assert_eq!(
            parse_computer_system_json(json),
            (
                Some("Dell Inc.".to_string()),
                Some("Precision 3660".to_string())
            )
        );
    }

    #[test]
    fn parses_wmi_json_null() {
        assert_eq!(
            parse_computer_system_json(r#"{"Manufacturer":null,"Model":null}"#),
            (None, None)
        );
        assert_eq!(parse_computer_system_json("null"), (None, None));
        assert_eq!(parse_computer_system_json(""), (None, None));
        assert_eq!(parse_computer_system_json("not json"), (None, None));
    }

    #[test]
    fn parses_wmi_json_placeholders() {
        let json = r#"{"Manufacturer":"System manufacturer","Model":"System Product Name"}"#;
        assert_eq!(parse_computer_system_json(json), (None, None));
        let oem = r#"{"Manufacturer":"To Be Filled By O.E.M.","Model":"  "}"#;
        assert_eq!(parse_computer_system_json(oem), (None, None));
        let mixed = r#"{"Manufacturer":"  ASUS  ","Model":"ROG Strix"}"#;
        assert_eq!(
            parse_computer_system_json(mixed),
            (Some("ASUS".to_string()), Some("ROG Strix".to_string()))
        );
    }

    #[test]
    fn builds_power_label_variants() {
        let full = HwMeta {
            gpu_power_enforced_w: Some(115.2),
            gpu_power_limit_w: Some(200.0),
            gpu_power_default_w: Some(114.6),
            gpu_power_max_w: Some(140.4),
            ..HwMeta::default()
        };
        assert_eq!(
            power_label(&full),
            Some("115 W (default 115, max 140)".to_string())
        );

        let falls_back_to_limit = HwMeta {
            gpu_power_limit_w: Some(100.4),
            gpu_power_max_w: Some(150.0),
            ..HwMeta::default()
        };
        assert_eq!(
            power_label(&falls_back_to_limit),
            Some("100 W (max 150)".to_string())
        );

        let default_only = HwMeta {
            gpu_power_enforced_w: Some(90.0),
            gpu_power_default_w: Some(90.0),
            ..HwMeta::default()
        };
        assert_eq!(
            power_label(&default_only),
            Some("90 W (default 90)".to_string())
        );

        let just_primary = HwMeta {
            gpu_power_enforced_w: Some(75.0),
            ..HwMeta::default()
        };
        assert_eq!(power_label(&just_primary), Some("75 W".to_string()));

        assert_eq!(power_label(&HwMeta::default()), None);
        let only_extras = HwMeta {
            gpu_power_default_w: Some(115.0),
            gpu_power_max_w: Some(140.0),
            ..HwMeta::default()
        };
        assert_eq!(power_label(&only_extras), None);
    }

    #[test]
    fn hw_meta_json_uses_snake_case_names() {
        let meta = HwMeta {
            gpu_name: Some("GPU".to_string()),
            gpu_power_limit_w: Some(200.0),
            gpu_power_enforced_w: Some(115.0),
            gpu_power_default_w: Some(115.0),
            gpu_power_max_w: Some(140.0),
            system_manufacturer: Some("Maker".to_string()),
            system_model: Some("Model X".to_string()),
        };
        let value = serde_json::to_value(&meta).expect("serialize");
        let object = value.as_object().expect("object");
        for key in [
            "gpu_name",
            "gpu_power_limit_w",
            "gpu_power_enforced_w",
            "gpu_power_default_w",
            "gpu_power_max_w",
            "system_manufacturer",
            "system_model",
        ] {
            assert!(object.contains_key(key), "missing key {key}");
        }
        assert_eq!(object.len(), 7);
        let roundtrip: HwMeta = serde_json::from_str(&value.to_string()).expect("deserialize");
        assert_eq!(roundtrip, meta);

        let empty = serde_json::to_string(&HwMeta::default()).expect("serialize");
        assert_eq!(
            empty,
            r#"{"gpu_name":null,"gpu_power_limit_w":null,"gpu_power_enforced_w":null,"gpu_power_default_w":null,"gpu_power_max_w":null,"system_manufacturer":null,"system_model":null}"#
        );
    }

    #[test]
    fn nvidia_smi_path_is_sane() {
        if let Some(path) = nvidia_smi_path() {
            assert!(path.is_file());
            assert!(path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.eq_ignore_ascii_case("nvidia-smi.exe"))
                .unwrap_or(false));
        }
    }
}
