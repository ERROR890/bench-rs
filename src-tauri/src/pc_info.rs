//! `pc-info.json` for freecam results ZIPs, with the same fields the Save-Game Kit
//! (kit4) writes in `results\pc-info.json`: CPU, GPUs and drivers, RAM, Windows,
//! laptop, PresentMon and kit date. No user name, PC name or serial numbers.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hw_meta::{hidden_command, nvidia_smi_path, run_with_timeout_for};

const WMI_QUERY: &str = r#"$ErrorActionPreference = 'SilentlyContinue'
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$gpus = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -and $_.Name -notmatch 'Basic Display|Virtual|Remote' })
$os = Get-CimInstance Win32_OperatingSystem
$cs = Get-CimInstance Win32_ComputerSystem
$sticks = @(Get-CimInstance Win32_PhysicalMemory)
$speed = if ($sticks.Count -gt 0) { ($sticks | Measure-Object -Property Speed -Maximum).Maximum } else { $null }
$info = [ordered]@{
    cpu = if ($cpu -and $cpu.Name) { "$($cpu.Name)".Trim() } else { '' }
    cores = if ($cpu -and $cpu.NumberOfCores) { [int]$cpu.NumberOfCores } else { 0 }
    threads = if ($cpu -and $cpu.NumberOfLogicalProcessors) { [int]$cpu.NumberOfLogicalProcessors } else { 0 }
    gpus = @($gpus | ForEach-Object { [ordered]@{ name = "$($_.Name)".Trim(); driver = "$($_.DriverVersion)".Trim() } })
    ramBytes = if ($cs -and $cs.TotalPhysicalMemory) { [int64]$cs.TotalPhysicalMemory } else { [int64]0 }
    ramSpeedMhz = $speed
    windows = if ($os) { "$("$($os.Caption)".Trim()) $("$($os.Version)".Trim())".Trim() } else { '' }
    laptop = [bool](Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue)
}
$info | ConvertTo-Json -Depth 4 -Compress"#;
const WMI_TIMEOUT: Duration = Duration::from_secs(12);
const NVIDIA_TIMEOUT: Duration = Duration::from_secs(5);
const KIT_SCRIPT: &str = include_str!("../../assets/kit4/scripts/pc_info.ps1");
const PRESENTMON_RELATIVE: &str = "tools/PresentMon.exe";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct GpuInfo {
    name: String,
    driver: Option<String>,
}

/// Same fields as the Save-Game Kit's `results\pc-info.json`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PcInfo {
    cpu: String,
    cores: u32,
    threads: u32,
    gpus: Vec<GpuInfo>,
    nvidia_smi: Option<String>,
    ram_gb: f64,
    ram_speed_mhz: Option<u32>,
    windows: String,
    laptop: bool,
    present_mon: bool,
    kit_date: String,
}

#[derive(Clone, Default)]
struct Base {
    cpu: String,
    cores: u32,
    threads: u32,
    gpus: Vec<GpuInfo>,
    nvidia_smi: Option<String>,
    ram_gb: f64,
    ram_speed_mhz: Option<u32>,
    windows: String,
    laptop: bool,
}

impl PcInfo {
    pub(crate) fn collect(project: &Value) -> Self {
        let base = base();
        Self {
            cpu: base.cpu.clone(),
            cores: base.cores,
            threads: base.threads,
            gpus: base.gpus.clone(),
            nvidia_smi: base.nvidia_smi.clone(),
            ram_gb: base.ram_gb,
            ram_speed_mhz: base.ram_speed_mhz,
            windows: base.windows.clone(),
            laptop: base.laptop,
            present_mon: present_mon_available(project),
            kit_date: kit_date().to_string(),
        }
    }
}

fn present_mon_available(project: &Value) -> bool {
    crate::find_bundled_assets_root(project)
        .map(|root| root.join(crate::STANDARD_KIT_DIR).join(PRESENTMON_RELATIVE).is_file())
        .unwrap_or(false)
}

fn kit_date() -> &'static str {
    static DATE: OnceLock<String> = OnceLock::new();
    DATE.get_or_init(|| kit_date_from_script(KIT_SCRIPT).unwrap_or_default())
        .as_str()
}

fn kit_date_from_script(script: &str) -> Option<String> {
    for line in script.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("kitDate") {
            let rest = rest.trim_start().strip_prefix('=')?.trim();
            let quote = rest.chars().next()?;
            if quote != '\'' && quote != '"' {
                return None;
            }
            return rest[1..]
                .split(quote)
                .next()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
        }
    }
    None
}

fn base() -> &'static Base {
    static CACHE: OnceLock<Base> = OnceLock::new();
    CACHE.get_or_init(probe)
}

fn probe() -> Base {
    let mut base = probe_wmi().unwrap_or_default();
    base.nvidia_smi = probe_nvidia_smi();
    base
}

fn probe_wmi() -> Option<Base> {
    let mut command = hidden_command(Path::new("powershell.exe"));
    command
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(WMI_QUERY);
    let output = run_with_timeout_for(command, WMI_TIMEOUT)?;
    parse_wmi_json(&output)
}

fn probe_nvidia_smi() -> Option<String> {
    let path = nvidia_smi_path()?;
    let mut command = hidden_command(&path);
    command
        .arg("--query-gpu=name,memory.total,driver_version")
        .arg("--format=csv,noheader");
    let output = run_with_timeout_for(command, NVIDIA_TIMEOUT)?;
    let trimmed = output.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn number_u32(value: Option<&Value>) -> Option<u32> {
    match value? {
        Value::Number(number) => number
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .or_else(|| number.as_f64().filter(|v| v.is_finite() && *v >= 0.0).map(|v| v.round() as u32)),
        Value::String(text) => text.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn number_f64(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn parse_gpu(value: &Value) -> Option<GpuInfo> {
    let object = value.as_object()?;
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())?
        .to_string();
    let driver = object
        .get("driver")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|driver| !driver.is_empty())
        .map(str::to_string);
    Some(GpuInfo { name, driver })
}

fn parse_gpus(value: Option<&Value>) -> Vec<GpuInfo> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(parse_gpu).collect(),
        Some(object @ Value::Object(_)) => parse_gpu(object).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn parse_wmi_json(raw: &str) -> Option<Base> {
    let text = raw.trim_start_matches('\u{feff}').trim();
    let value: Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    let text_at = |key: &str| object.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let ram_bytes = number_f64(object.get("ramBytes"));
    let ram_gb = ((ram_bytes / (1024.0 * 1024.0 * 1024.0)) * 10.0).round() / 10.0;
    Some(Base {
        cpu: text_at("cpu"),
        cores: number_u32(object.get("cores")).unwrap_or(0),
        threads: number_u32(object.get("threads")).unwrap_or(0),
        gpus: parse_gpus(object.get("gpus")),
        nvidia_smi: None,
        ram_gb,
        ram_speed_mhz: number_u32(object.get("ramSpeedMhz")),
        windows: text_at("windows"),
        laptop: object.get("laptop").and_then(Value::as_bool).unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kit_date_is_read_from_the_bundled_kit_script() {
        assert_eq!(kit_date_from_script("\n    kitDate = '2026-12-19'\n"), Some("2026-12-19".to_string()));
        assert_eq!(kit_date_from_script("kitDate = \"2027-01-02\""), Some("2027-01-02".to_string()));
        assert_eq!(kit_date_from_script("nope"), None);
        assert_eq!(kit_date(), "2026-12-19");
    }

    #[test]
    fn parses_kit_style_wmi_json() {
        let raw = r#"{"cpu":"AMD Ryzen 9 7950X 16-Core Processor","cores":16,"threads":32,"gpus":[{"name":"NVIDIA GeForce RTX 5070","driver":"32.0.16.2147"},{"name":"JZFSDisplayDriver Device","driver":"13.54.7.798"}],"ramBytes":33930254336,"ramSpeedMhz":6200,"windows":"Microsoft Windows 11 Pro 10.0.26300","laptop":false}"#;
        let base = parse_wmi_json(raw).expect("valid pc info");
        assert_eq!(base.cpu, "AMD Ryzen 9 7950X 16-Core Processor");
        assert_eq!((base.cores, base.threads), (16, 32));
        assert_eq!(base.gpus.len(), 2);
        assert_eq!(base.gpus[0].name, "NVIDIA GeForce RTX 5070");
        assert_eq!(base.gpus[0].driver.as_deref(), Some("32.0.16.2147"));
        assert_eq!(base.ram_gb, 31.6);
        assert_eq!(base.ram_speed_mhz, Some(6200));
        assert_eq!(base.windows, "Microsoft Windows 11 Pro 10.0.26300");
        assert!(!base.laptop);
    }

    #[test]
    fn wmi_json_tolerates_single_gpu_and_missing_speed() {
        let raw = r#"{"cpu":"CPU","cores":"8","threads":16,"gpus":{"name":"GPU","driver":""},"ramBytes":17179869184,"ramSpeedMhz":null,"windows":"Windows","laptop":true}"#;
        let base = parse_wmi_json(raw).expect("valid pc info");
        assert_eq!((base.cores, base.threads), (8, 16));
        assert_eq!(base.gpus.len(), 1);
        assert_eq!(base.gpus[0].driver, None);
        assert_eq!(base.ram_gb, 16.0);
        assert_eq!(base.ram_speed_mhz, None);
        assert!(base.laptop);
    }

    #[test]
    fn pc_info_json_uses_the_kit_field_names() {
        let info = PcInfo {
            cpu: "CPU".to_string(),
            cores: 8,
            threads: 16,
            gpus: vec![GpuInfo { name: "GPU".to_string(), driver: Some("1.2".to_string()) }],
            nvidia_smi: Some("GPU, 8192 MiB, 1.2".to_string()),
            ram_gb: 32.0,
            ram_speed_mhz: Some(6000),
            windows: "Windows".to_string(),
            laptop: false,
            present_mon: true,
            kit_date: "2026-12-19".to_string(),
        };
        let value = serde_json::to_value(&info).expect("serialize");
        assert_eq!(value["cpu"], json!("CPU"));
        assert_eq!(value["gpus"][0]["driver"], json!("1.2"));
        assert_eq!(value["nvidiaSmi"], json!("GPU, 8192 MiB, 1.2"));
        assert_eq!(value["ramGb"], json!(32.0));
        assert_eq!(value["ramSpeedMhz"], json!(6000));
        assert_eq!(value["presentMon"], json!(true));
        assert_eq!(value["kitDate"], json!("2026-12-19"));
        assert_eq!(value.as_object().map(|o| o.len()), Some(11));
    }
}
