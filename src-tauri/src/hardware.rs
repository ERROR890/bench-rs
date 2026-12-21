// Cache host information separately from hardware in imported results.
use serde_json::{json, Value};
use std::sync::OnceLock;

pub fn host() -> &'static Value {
    static HOST: OnceLock<Value> = OnceLock::new();
    HOST.get_or_init(read_host)
}

#[cfg(target_os = "windows")]
fn read_host() -> Value {
    json!({
        "CPU Model": windows_cpu(),
        "GPU Model": windows_gpu(),
        "System Memory (MB)": windows_memory_mb(),
        "OS Name": windows_os().unwrap_or_else(|| "Windows".into())
    })
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn read_host() -> Value {
    json!({})
}

#[cfg(target_os = "linux")]
fn read_host() -> Value {
    use std::{fs, process::Command};

    let field = |path: &str, key: &str, separator: char| {
        fs::read_to_string(path).ok()?.lines().find_map(|line| {
            let (name, value) = line.split_once(separator)?;
            (name.trim() == key).then(|| value.trim().trim_matches('"').to_string())
        })
    };
    let memory = field("/proc/meminfo", "MemTotal", ':')
        .and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok());
    let gpu = Command::new("lspci").output().ok().and_then(|out| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|line| {
                let (kind, model) = line.split_once(": ")?;
                (kind.contains("VGA") || kind.contains("3D controller")).then(|| {
                    model
                        .split_once('[')
                        .and_then(|(_, s)| s.split_once(']'))
                        .map_or(model, |(name, _)| name)
                        .to_owned()
                })
            })
    });
    json!({
        "CPU Model": field("/proc/cpuinfo", "model name", ':'),
        "GPU Model": gpu,
        "System Memory (MB)": memory.map(|kb| kb / 1024),
        "OS Name": field("/etc/os-release", "PRETTY_NAME", '=').unwrap_or_else(|| "Linux".into())
    })
}

#[cfg(target_os = "windows")]
fn windows_cpu() -> Option<String> {
    reg_query(
        r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "ProcessorNameString",
    )
    .or_else(|| wmic_value("cpu", "Name"))
}

#[cfg(target_os = "windows")]
fn windows_gpu() -> Option<String> {
    wmic_value("path win32_VideoController", "Name")
        .or_else(|| {
            (0..8).find_map(|index| {
                reg_query(
                    &format!(
                        r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{index:04}"
                    ),
                    "DriverDesc",
                )
                .filter(|name| real_gpu_name(name))
            })
        })
        .or_else(|| {
            reg_query(
                r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0000",
                "DriverDesc",
            )
        })
}

#[cfg(target_os = "windows")]
fn windows_os() -> Option<String> {
    reg_query(
        r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "ProductName",
    )
    .or_else(|| wmic_value("os", "Caption"))
}

#[cfg(target_os = "windows")]
fn windows_memory_mb() -> Option<u64> {
    windows_memory_status_mb().or_else(|| {
        wmic_raw("computersystem", "TotalPhysicalMemory")
            .and_then(|text| text.parse::<u64>().ok())
            .map(|bytes| bytes / (1024 * 1024))
    })
}

#[cfg(target_os = "windows")]
fn windows_memory_status_mb() -> Option<u64> {
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
    }

    let mut status = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        memory_load: 0,
        total_phys: 0,
        avail_phys: 0,
        total_page_file: 0,
        avail_page_file: 0,
        total_virtual: 0,
        avail_virtual: 0,
        avail_extended_virtual: 0,
    };
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0 && status.total_phys > 0).then_some(status.total_phys / (1024 * 1024))
}

#[cfg(target_os = "windows")]
fn real_gpu_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["nvidia", "geforce", "amd", "radeon", "intel"]
        .iter()
        .any(|vendor| lower.contains(vendor))
}

#[cfg(target_os = "windows")]
fn reg_query(key: &str, value_name: &str) -> Option<String> {
    command_text("reg", &["query", key, "/v", value_name])
        .and_then(|text| reg_sz(&text, value_name))
}

#[cfg(target_os = "windows")]
fn wmic_value(alias: &str, header: &str) -> Option<String> {
    let mut args = alias.split_whitespace().collect::<Vec<_>>();
    args.extend(["get", header]);
    command_text("wmic", &args).and_then(|text| wmic_first_value(&text, header))
}

#[cfg(target_os = "windows")]
fn wmic_raw(alias: &str, header: &str) -> Option<String> {
    wmic_value(alias, header)
}

#[cfg(target_os = "windows")]
fn command_text(program: &str, args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    let mut command = Command::new(program);
    command.args(args).creation_flags(0x08000000);
    let output = command.output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(any(windows, test))]
fn reg_sz(output: &str, value_name: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let line = line.trim();
        let rest = line.strip_prefix(value_name)?.trim();
        let rest = rest.strip_prefix("REG_SZ")?.trim();
        (!rest.is_empty()).then(|| rest.to_string())
    })
}

#[cfg(any(windows, test))]
fn wmic_first_value(output: &str, header: &str) -> Option<String> {
    output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.eq_ignore_ascii_case(header))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_hardware_text_reads_registry_and_wmic() {
        let cpu = "\r\nHKEY_LOCAL_MACHINE\\HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0\r\n    ProcessorNameString    REG_SZ    AMD Ryzen 7 5800X 8-Core Processor\r\n";
        assert_eq!(
            reg_sz(cpu, "ProcessorNameString").as_deref(),
            Some("AMD Ryzen 7 5800X 8-Core Processor")
        );
        let gpu = "Name                     \r\nNVIDIA GeForce GTX 1070  \r\n";
        assert_eq!(
            wmic_first_value(gpu, "Name").as_deref(),
            Some("NVIDIA GeForce GTX 1070")
        );
        let memory = "TotalPhysicalMemory\r\n67285831680\r\n";
        assert_eq!(
            wmic_first_value(memory, "TotalPhysicalMemory").as_deref(),
            Some("67285831680")
        );
    }
}
