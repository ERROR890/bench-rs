//! `pc-info.json` for freecam results ZIPs, with the same fields the Activity Kit
//! writes in `results\pc-info.json`: CPU, GPUs and drivers, RAM, Windows,
//! laptop, PresentMon and kit date. No user name, PC name or serial numbers.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hw_meta::{gpu_names_match, hidden_command, nvidia_smi_path, run_with_timeout_for};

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
const KIT_SCRIPT: &str = include_str!("../../assets/activity-kit/scripts/pc_info.ps1");
const PRESENTMON_RELATIVE: &str = "tools/PresentMon.exe";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct GpuInfo {
    name: String,
    driver: Option<String>,
}

/// Same fields as the Activity Kit's `results\pc-info.json`.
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
        .map(|root| root.join(crate::KIT_DIR).join(PRESENTMON_RELATIVE).is_file())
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

/// Only a reading that worked is kept: Windows can answer too late just after a start.
fn base() -> Base {
    static CACHE: OnceLock<Base> = OnceLock::new();
    if let Some(base) = CACHE.get() { return base.clone(); }
    let base = probe();
    if base.cpu.is_empty() { return base; }
    CACHE.get_or_init(|| base).clone()
}

/// This PC for the cards of the Benchmarks page, under the names of a result's system specification.
/// Empty when Windows gave no answer.
#[tauri::command]
pub(crate) async fn pc_spec() -> Value {
    tokio::task::spawn_blocking(|| spec_of(&base())).await.unwrap_or_else(|_| serde_json::json!({}))
}

fn spec_of(base: &Base) -> Value {
    let mut spec = serde_json::Map::new();
    let mut put = |key: &str, value: &str| if !value.is_empty() { spec.insert(key.to_string(), value.into()); };
    put("CPU Model", &base.cpu);
    put("OS Name", &base.windows);
    if let Some(gpu) = base.gpus.first() {
        put("GPU Model", &gpu.name);
        let memory = nvidia_smi_lines(base.nvidia_smi.as_deref()).into_iter()
            .find(|(name, _)| gpu_names_match(&gpu.name, name)).and_then(|(_, memory)| memory);
        if let Some(mb) = memory { spec.insert("GPU Memory (MB)".to_string(), mb.into()); }
    }
    if base.ram_gb > 0.0 { spec.insert("System Memory (GB)".to_string(), base.ram_gb.into()); }
    Value::Object(spec)
}

fn probe() -> Base {
    let mut base = probe_wmi().unwrap_or_default();
    base.nvidia_smi = probe_nvidia_smi();
    base.gpus = real_gpus_first(std::mem::take(&mut base.gpus), base.nvidia_smi.as_deref());
    base
}

/// Whoever reads the file may take the first adapter for the graphics card, and Windows can list the display driver of a
/// remote desktop or streaming program before it. Such adapters are left out when there is a real one, and the card that
/// NVIDIA's own program names, or else the only card beside integrated graphics, goes first.
fn real_gpus_first(gpus: Vec<GpuInfo>, nvidia_smi: Option<&str>) -> Vec<GpuInfo> {
    if !gpus.iter().any(|gpu| gpu_is_candidate(&gpu.name)) { return gpus; }
    let mut real: Vec<GpuInfo> = gpus.into_iter().filter(|gpu| gpu_is_candidate(&gpu.name)).collect();
    let values: Vec<Value> = real.iter().map(|gpu| serde_json::json!({"name": gpu.name})).collect();
    if let ReportedGpu::One(card) = pick_reported_gpu(&values, nvidia_smi, None, None) {
        real.sort_by_key(|gpu| card["name"] != gpu.name.as_str());
    }
    real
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

/// The adapter a results screen should name as the GPU that ran the game.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ReportedGpu {
    /// One adapter, identified.
    One(Value),
    /// Several adapters and no evidence which one rendered: surface them all by name
    /// instead of silently reporting whichever enumerated first.
    Ambiguous(Vec<String>),
    /// No adapter recorded at all.
    None,
}

fn gpu_is_virtual(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["basic display", "virtual", "remote"].iter().any(|mark| lower.contains(mark))
}

/// A real-vendor adapter (the old vendor keyword test), excluding virtual ones.
fn gpu_is_candidate(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !gpu_is_virtual(name)
        && ["nvidia", "geforce", "amd", "radeon", "intel"].iter().any(|vendor| lower.contains(*vendor))
}

/// Whether the name denotes a discrete (card) GPU rather than integrated graphics.
/// Integrated parts it must not claim: Intel UHD/HD/Iris, AMD Radeon(TM) Graphics and
/// Vega iGPUs, which share a chip with the CPU and never render a game on their own.
pub(crate) fn is_discrete_gpu_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("geforce")
        || lower.contains("nvidia")
        || lower.contains("quadro")
        || lower.contains("radeon rx")
        || lower.contains("rx vega")
        || lower.contains("intel arc a")
        || lower.contains("intel arc b")
        // RTX/GTX alone, without the GeForce/NVIDIA words.
        || lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| ["rtx", "gtx"].contains(&word))
}

/// `(name, memory MiB)` per line of an `nvidia-smi --query-gpu=name,memory.total,...` output.
fn nvidia_smi_lines(text: Option<&str>) -> Vec<(String, Option<f64>)> {
    let Some(text) = text else { return Vec::new() };
    text.lines().filter_map(|line| {
        let mut fields = line.split(',').map(str::trim);
        let name = fields.next().filter(|name| !name.is_empty())?.to_string();
        let memory = fields.next()
            .and_then(|field| field.split_whitespace().next())
            .and_then(|number| number.parse::<f64>().ok());
        Some((name, memory))
    }).collect()
}

/// Pick the adapter to report for a run, fail-closed. WMI list order is enumeration
/// order, not rendering order, so index 0 is never trusted when several real adapters
/// are present. Evidence, strongest first: a candidate whose `nvidiaSmi` memory total
/// matches the VRAM the run measured, a candidate named by the run's own records
/// (hw-meta `gpu_name`, then `nvidiaSmi`), and finally the sole discrete candidate
/// when every other candidate is integrated graphics. Anything else is `Ambiguous`.
pub(crate) fn pick_reported_gpu(gpus: &[Value], nvidia_smi: Option<&str>, hw_gpu_name: Option<&str>, vram_mb: Option<f64>) -> ReportedGpu {
    let named = |index: usize| gpus[index].get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let candidates: Vec<usize> = gpus.iter().enumerate()
        .map(|(index, _)| index)
        .filter(|&index| gpu_is_candidate(&named(index)))
        .collect();
    if candidates.is_empty() {
        return match gpus.len() {
            0 => ReportedGpu::None,
            1 => ReportedGpu::One(gpus[0].clone()),
            _ => ReportedGpu::Ambiguous(gpus.iter().map(|gpu| gpu.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string()).collect()),
        };
    }
    let one = |index: usize| ReportedGpu::One(gpus[index].clone());
    let smi = nvidia_smi_lines(nvidia_smi);
    // The run measured a total VRAM: the NVIDIA adapter whose total matches it is the
    // one the run's monitoring saw. MiB and MB readings of the same card differ by
    // about 5%, hence the tolerance.
    if let Some(vram) = vram_mb.filter(|vram| *vram > 0.0) {
        let matched: Vec<usize> = candidates.iter().copied().filter(|&index| {
            smi.iter().any(|(name, memory)| {
                gpu_names_match(&named(index), name)
                    && memory.is_some_and(|memory| (memory - vram).abs() <= (memory * 0.06).max(64.0))
            })
        }).collect();
        if let [index] = matched.as_slice() { return one(*index); }
    }
    // Names the run itself recorded for its GPU.
    let mut evidence: Vec<&str> = Vec::new();
    if let Some(name) = hw_gpu_name.filter(|name| !name.trim().is_empty()) { evidence.push(name); }
    evidence.extend(smi.iter().map(|(name, _)| name.as_str()));
    let matched: Vec<usize> = candidates.iter().copied()
        .filter(|&index| evidence.iter().any(|name| gpu_names_match(&named(index), name)))
        .collect();
    if let [index] = matched.as_slice() { return one(*index); }
    // No evidence: a sole discrete card beside integrated graphics is unambiguous.
    let discrete: Vec<usize> = candidates.iter().copied().filter(|&index| is_discrete_gpu_name(&named(index))).collect();
    if let [index] = discrete.as_slice() { return one(*index); }
    if discrete.is_empty() && candidates.len() == 1 { return one(candidates[0]); }
    ReportedGpu::Ambiguous(candidates.iter().map(|&index| named(index)).collect())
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
        assert_eq!(kit_date(), "2026-12-24");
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
    fn the_page_gets_this_pc_without_any_result() {
        let mut base = Base { cpu: "CPU".into(), gpus: vec![GpuInfo { name: "NVIDIA GeForce RTX 5070".into(), driver: None }],
            nvidia_smi: Some("NVIDIA GeForce RTX 5070, 12227 MiB, 617.70".into()), ram_gb: 31.6, windows: "Windows 11".into(), ..Base::default() };
        assert_eq!(spec_of(&base), json!({"CPU Model": "CPU", "GPU Model": "NVIDIA GeForce RTX 5070", "GPU Memory (MB)": 12227.0,
            "System Memory (GB)": 31.6, "OS Name": "Windows 11"}));
        base.gpus[0].name = "AMD Radeon RX 7900 XTX".into();
        assert_eq!(spec_of(&base).get("GPU Memory (MB)"), None, "another card's memory");
        assert_eq!(spec_of(&Base::default()), json!({}));
    }

    #[test]
    fn the_real_card_is_the_first_one() {
        let order = |names: &[&str], smi: Option<&str>| real_gpus_first(names.iter().map(|name| GpuInfo { name: name.to_string(), driver: None }).collect(), smi)
            .into_iter().map(|gpu| gpu.name).collect::<Vec<_>>();
        let card = "NVIDIA GeForce RTX 5070";
        assert_eq!(order(&["JZFSDisplayDriver Device", card], Some("NVIDIA GeForce RTX 5070, 12227 MiB, 617.70")), [card]);
        assert_eq!(order(&["JZFSDisplayDriver Device", card], None), [card]);
        assert_eq!(order(&["AMD Radeon(TM) Graphics", card], None), [card, "AMD Radeon(TM) Graphics"]);
        assert_eq!(order(&["AMD Radeon RX 7900 XTX", card], None), ["AMD Radeon RX 7900 XTX", card], "nothing says which one");
        assert_eq!(order(&["Some new adapter"], None), ["Some new adapter"]);
    }

    #[test]
    fn amd_first_dual_gpu_picks_the_nvidia_card() {
        // AMD integrated graphics enumerates first; the old first-vendor-match picked it.
        // With an NVIDIA card beside it and no other evidence, the sole discrete card wins.
        let gpus = vec![
            json!({"name": "AMD Radeon(TM) Vega 8 Graphics", "driver": "31.0.1"}),
            json!({"name": "NVIDIA GeForce RTX 4070", "driver": "32.0.16"}),
        ];
        assert_eq!(pick_reported_gpu(&gpus, None, None, None),
            ReportedGpu::One(json!({"name": "NVIDIA GeForce RTX 4070", "driver": "32.0.16"})));
    }

    #[test]
    fn two_discrete_cards_without_evidence_are_ambiguous() {
        // AMD discrete first again: neither index 0 nor the vendor order may decide.
        let gpus = vec![
            json!({"name": "AMD Radeon RX 7900 XTX", "driver": "31.0.2"}),
            json!({"name": "NVIDIA GeForce RTX 4070", "driver": "32.0.16"}),
        ];
        assert_eq!(pick_reported_gpu(&gpus, None, None, None),
            ReportedGpu::Ambiguous(vec!["AMD Radeon RX 7900 XTX".to_string(), "NVIDIA GeForce RTX 4070".to_string()]));
        // The run's own nvidiaSmi record names the NVIDIA card: evidence decides.
        let smi = "NVIDIA GeForce RTX 4070, 12282 MiB, 32.0.16.1047";
        assert_eq!(pick_reported_gpu(&gpus, Some(smi), None, None),
            ReportedGpu::One(json!({"name": "NVIDIA GeForce RTX 4070", "driver": "32.0.16"})));
    }

    #[test]
    fn measured_vram_identifies_the_rendering_card() {
        // Two NVIDIA cards: the recorded hw-meta name is the first enumerated one, but
        // the run measured the second card's VRAM total, so the second card is reported.
        let gpus = vec![
            json!({"name": "NVIDIA GeForce RTX 4070", "driver": "32.0.16"}),
            json!({"name": "NVIDIA GeForce RTX 4080", "driver": "32.0.16"}),
        ];
        let smi = "NVIDIA GeForce RTX 4070, 12282 MiB, 32.0.16.1047\nNVIDIA GeForce RTX 4080, 16384 MiB, 32.0.16.1047";
        assert_eq!(pick_reported_gpu(&gpus, Some(smi), Some("NVIDIA GeForce RTX 4070"), Some(16384.0)),
            ReportedGpu::One(json!({"name": "NVIDIA GeForce RTX 4080", "driver": "32.0.16"})));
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
