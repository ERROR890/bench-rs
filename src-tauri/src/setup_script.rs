//! Turns a kit's interactive `setup.ps1` into a script that compiles one chosen build without questions.
const HELPERS: &str = include_str!("setup_helpers.ps1");

/// Picks the build from the environment Meridian starts the script with.
const CHOOSE_BUILD: &str = r#"# 5. The build Meridian asked for
$chosen = @(Read-Catalog | Where-Object { $_.Name -eq $env:DORA_BUILD_ID })
if ($chosen.Count -ne 1) { Fail "The kit's catalog has $($chosen.Count) builds named '$env:DORA_BUILD_ID' instead of one." }
if ($env:DORA_BUILD_REF) { $chosen[0].Version = $env:DORA_BUILD_REF }

"#;

/// Nobody can type an answer, so questions with one sensible answer get it and all others stop the build.
const ANSWER: &str = r#"function Read-Line([string]$p) {
    if ($p -match '(Continue|Use it) anyway\?') { return 'y' }
    if ($p -match 'Press Enter to use .+, or type another folder') { return '' }
    throw "Setup asked something Meridian can't answer: $p Fix the cause above and build again."
}"#;

struct Script(String);

impl Script {
    fn find(&self, mark: &str) -> Result<usize, String> {
        self.0.find(mark).ok_or_else(|| format!("This kit's setup.ps1 has no \"{mark}\", so Meridian can't build with it."))
    }

    /// Replaces everything from `first` up to `next`.
    fn replace_section(&mut self, first: &str, next: &str, text: &str) -> Result<(), String> {
        let start = self.find(first)?;
        let length = self.0[start..].find(next).ok_or_else(|| {
            format!("This kit's setup.ps1 has nothing after \"{first}\" that Meridian knows, so Meridian can't build with it.")
        })?;
        self.0.replace_range(start..start + length, text);
        Ok(())
    }

    fn has_once(&self, mark: &str) -> bool {
        self.0.matches(mark).count() == 1
    }

    fn insert_before(&mut self, mark: &str, text: &str) {
        self.0 = self.0.replacen(mark, &format!("{text}{mark}"), 1);
    }

    fn insert_after(&mut self, mark: &str, text: &str) {
        self.0 = self.0.replacen(mark, &format!("{mark}{text}"), 1);
    }
}

/// `mod_hook` says whether the kit has a `scripts/viper-link.ps1`.
pub fn unattended(setup: &str, mod_hook: bool) -> Result<String, String> {
    let mut script = Script(setup.trim_start_matches('\u{feff}').replace("\r\n", "\n"));
    script.replace_section("# 2. The game", "# 3. Work folder", "")?;
    script.replace_section("# 5. Pick the builds", "# 6. Runtime files", CHOOSE_BUILD)?;
    script.replace_section("function Read-Line(", "\nfunction ", ANSWER)?;
    // Meridian merges the new line into the kit's queue itself.
    let queue = "Set-Content (Join-Path $Kit 'queue.txt')";
    if !script.has_once(queue) {
        return Err("This kit's setup.ps1 does not write queue.txt in one place, so Meridian can't build with it.".into());
    }
    script.0 = script.0.replace(queue, "Set-Content -LiteralPath $env:DORA_BUILD_QUEUE");
    // The closing advice is for people who run Setup themselves.
    if let Ok(advice) = script.find("Write-Host '  Next:'") {
        script.0.truncate(advice);
    }
    add_helpers(&mut script, mod_hook);
    // The byte order mark makes Windows PowerShell read the file as UTF-8.
    Ok(format!("\u{feff}[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false\n{}", script.0))
}

/// Setup scripts of other kits work without the helpers, so a missing mark is not an error here.
fn add_helpers(script: &mut Script, mod_hook: bool) {
    let steps = "# 1. This PC";
    let wrapped = ["function Invoke-Cargo(", "function Get-Verified(", "function Test-Hash("];
    if !script.has_once(steps) || !wrapped.iter().all(|function| script.has_once(function)) {
        return;
    }
    let (compile, check) = ("        # Compile.\n", "        if ($rc -ne 0 -or -not (Test-Path $built)) {\n");
    let (record, done) = ("            launcher = $b.Launcher; prep =", "        Ok \"compiled: $built\"\n");
    let own_hook = script.0.contains("Add-ViperLink");
    if mod_hook && !own_hook && [compile, check, record].iter().all(|mark| script.has_once(mark)) {
        script.insert_before(compile, "        $doraHook = Add-DoraHook $src $pk.Package $prefixes[0]\n");
        script.insert_before(check, concat!(
            "        if ($rc -ne 0 -and $doraHook) {\n",
            "            Warn 'it does not compile with the mod hook; trying without it'\n",
            "            Undo-ViperLink $doraHook\n",
            "            $doraHook = $null\n",
            "            $rc = Invoke-DoraCompile $src $pk.Package $blog\n",
            "        }\n",
        ));
        script.insert_before(record, "            viperLink = [bool]$doraHook\n");
    }
    if script.has_once(done) && !script.0.contains(r"larp\apps\larp\Cargo.toml") {
        script.insert_after(done, "        Build-DoraEngine $src $b.Name $prefixes[0]\n");
    }
    script.insert_before(steps, &HELPERS.replace("\r\n", "\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled_setup() -> String {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../assets/activity-kit/scripts/setup.ps1")).unwrap()
    }

    #[test]
    fn bundled_setup_becomes_unattended() {
        let script = unattended(&bundled_setup(), false).unwrap();
        for gone in ["# 2. The game", "Pick the builds", "Read-Host", "queue.txt')", "  Next:"] {
            assert!(!script.contains(gone), "{gone}");
        }
        for once in ["$env:DORA_BUILD_QUEUE", "$env:DORA_BUILD_ID }", "$DoraKitCompile = ", "Build-DoraEngine $src"] {
            assert_eq!(script.matches(once).count(), 1, "{once}");
        }
        assert!(!script.contains("$doraHook"));
        assert!(script.find("$DoraKitCompile = ") > script.find("function Get-Verified("));
        assert!(script.find("$DoraKitCompile = ") < script.find("# 1. This PC"));
    }

    #[test]
    fn mod_hook_goes_around_the_compile_step() {
        let script = unattended(&bundled_setup(), true).unwrap();
        let at = |mark: &str| script.find(mark).unwrap_or_else(|| panic!("{mark}"));
        assert!(at("$doraHook = Add-DoraHook") < at("        # Compile."));
        assert!(at("Undo-ViperLink $doraHook") < at("if ($rc -ne 0 -or -not (Test-Path $built))"));
        assert!(at("viperLink = [bool]$doraHook") < at("launcher = $b.Launcher; prep ="));
    }

    #[test]
    fn an_unknown_setup_script_is_refused_by_name() {
        assert!(unattended("Write-Host hello", false).unwrap_err().contains("# 2. The game"));
    }

    /// Runs `body` after the helpers, with stand-ins for the kit's functions, and returns what it prints.
    #[cfg(windows)]
    fn run_helpers(kit: &std::path::Path, compile: &str, body: &str) -> String {
        let script = format!(
            "$ErrorActionPreference = 'Stop'\n$Kit = '{0}'\n$BuildsDir = '{0}'\n\
             function Ok($t) {{ Write-Host \"OK $t\" }}\nfunction Info($t) {{}}\nfunction Warn($t) {{ Write-Host \"WARN $t\" }}\n\
             function Test-Hash($file, $sha) {{ $true }}\nfunction Get-Verified($url, $file, $sha, $what) {{}}\n\
             function Invoke-Cargo([string]$src, [string]$pkg, [string]$blog, [bool]$locked) {{\n{compile}\n}}\n{HELPERS}\n{body}\n",
            kit.display()
        );
        let file = kit.join("test.ps1");
        std::fs::write(&file, script).unwrap();
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[cfg(windows)]
    #[test]
    fn c11_retry_sets_the_flag_only_for_the_second_try() {
        let dir = super::super::build_repairs::ScratchFolder::new("c11 retry").unwrap();
        let compile = "if ($env:CFLAGS_x86_64_pc_windows_msvc) { Write-Host \"FLAGS=$env:CFLAGS_x86_64_pc_windows_msvc\"; return 0 }\n\
            Set-Content $blog 'libdeflate-sys: fatal error C1189: C atomics require C11 or later'\nreturn 101";
        let body = "$code = Invoke-Cargo 'src' 'larp' (Join-Path $Kit 'a.log') $true\n\
            Write-Host \"CODE=$code AFTER=[$env:CFLAGS_x86_64_pc_windows_msvc] KEPT=$(Test-Path (Join-Path $Kit 'a.log.first'))\"";
        let printed = run_helpers(&dir.0, compile, body);
        assert!(printed.contains("FLAGS=/std:c11"), "{printed}");
        assert!(printed.contains("CODE=0 AFTER=[] KEPT=True"), "{printed}");
    }

    #[cfg(windows)]
    #[test]
    fn engine_is_compiled_only_when_the_source_has_one() {
        let dir = super::super::build_repairs::ScratchFolder::new("engine").unwrap();
        let compile = "Write-Host \"COMPILE $src $locked\"\nif ($locked) { Set-Content $blog 'the lock file needs an update'; return 101 }\nreturn 0";
        std::fs::create_dir_all(dir.0.join("logs")).unwrap();
        let build = "Build-DoraEngine $Kit 'demo' 'DEMO'";
        assert!(!run_helpers(&dir.0, compile, build).contains("COMPILE"));
        std::fs::create_dir_all(dir.0.join("larp/apps/larp")).unwrap();
        std::fs::write(dir.0.join("larp/Cargo.toml"), "").unwrap();
        std::fs::write(dir.0.join("larp/apps/larp/Cargo.toml"), "").unwrap();
        let printed = run_helpers(&dir.0, compile, build);
        assert!(printed.contains("larp True") && printed.contains("larp False"), "{printed}");
        assert!(printed.contains("OK compiled the engine"), "{printed}");
    }

    #[cfg(windows)]
    #[test]
    fn engine_falls_back_to_a_compile_without_the_mod_hook() {
        let dir = super::super::build_repairs::ScratchFolder::new("engine-hook").unwrap();
        for (file, text) in [
            ("larp/Cargo.toml", ""),
            ("larp/apps/larp/Cargo.toml", ""),
            ("logs/x", ""),
            ("scripts/viper-link.ps1", "function Add-ViperLink($s, $p, $x) { $script:hooked = $true; @{ Added = $true; Why = '' } }\nfunction Undo-ViperLink($h) { $script:hooked = $false }\n"),
        ] {
            let path = dir.0.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let compile = "if ($script:hooked) { Set-Content $blog 'error'; return 101 }\nreturn 0";
        let printed = run_helpers(&dir.0, compile, "Build-DoraEngine $Kit 'demo' 'DEMO'");
        assert!(printed.contains("WARN the engine does not compile with the mod hook"), "{printed}");
        assert!(printed.contains("OK compiled the engine"), "{printed}");
    }
}
