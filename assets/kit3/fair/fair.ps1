# The fair test (actiVIty, since 11 Dec 2026): every build runs the way a Series S or Series X runs.
#  - The game's own settings for that console (fair\profiles\<console>.ini: the 90 values the game picks itself on
#    each console). One change from console for every build: 60 fps (as JAXE runs).
#  - Every build-side shortcut forced off (Get-FairEnv): the game's own upscaler and render size, every texture
#    level, the game's own distance (LOD), full ray tracing builds, the game's shader precision, every effect on,
#    no draws or pipelines left out.
#  - A read-back (Add-FairReadback, added by Setup): the build prints the settings it really runs with after every
#    settings change, so the zip shows whether the console values held.
# A build that crashes with one of these gets its own default for it back, and the zip says so (the actiVIty team
# takes points off for it, and for any shortcut found). Dot-sourced by Setup and by scripts\run_bench.ps1.
$FairDir = $PSScriptRoot
# The switches and the console output sizes: fair\switches.json (shared with universal\fair_mode.py).
$fairJson = Get-Content (Join-Path $FairDir 'switches.json') -Raw | ConvertFrom-Json
$FairSwitches = [ordered]@{}; foreach ($x in $fairJson.switches) { $FairSwitches[$x.name] = [string]$x.value }
$FairResolution = @{}; foreach ($x in $fairJson.resolution.PSObject.Properties) { $FairResolution[$x.Name] = [string]$x.Value }

# 'NAME=value' entries for bench.ps1 -ExtraEnv, under each of the build's prefixes. An empty value removes the
# variable (the build's own default). -Restore: switches put back to the build's default after a crash.
function Get-FairEnv([string[]]$Prefixes, [string]$Console, [string[]]$Restore = @()) {
    $out = [System.Collections.Generic.List[string]]::new()
    foreach ($p in $Prefixes) {
        foreach ($s in $FairSwitches.Keys) {
            $n = "${p}_$s"
            if ($n -in $Restore) { $out.Add("$n="); continue }
            $out.Add("$n=$($FairSwitches[$s])")
        }
        $out.Add("${p}_RESOLUTION=$($FairResolution[$Console])")
        $out.Add("${p}_DEVICE_TYPE=$($Console -replace '-', '_')")
    }
    $out.ToArray()
}
# The switches a crash search may restore (those with a value; an emptied one already is the build's default).
function Get-FairForced([string[]]$Prefixes, [string]$Console) {
    @(@(Get-FairEnv $Prefixes $Console) | Where-Object { $_ -notmatch '=$' -and $_ -notmatch '_(RESOLUTION|DEVICE_TYPE)=' } | ForEach-Object { ($_ -split '=', 2)[0] })
}
# The console profile into the bench's save copy (never your own saves): the whole settings.ini is replaced.
function Set-FairIni([string]$DataDir, [string]$Console) {
    $dataRoot = Get-ChildItem -LiteralPath $DataDir -Directory -Force -ErrorAction SilentlyContinue | Select-Object -First 1
    $f = if ($dataRoot) { Join-Path $dataRoot.FullName 'settings.ini' } else { Join-Path $DataDir 'settings.ini' }
    New-Item -ItemType Directory -Force (Split-Path $f) | Out-Null
    Copy-Item (Join-Path $FairDir "profiles\$Console.ini") $f -Force
}

# Setup: the build's settings prefixes (LARP_, VICTORY_, XIAOHU_, ...): those it reads FRAME_RATE or DATA_DIR under.
function Find-FairPrefixes([string]$Src) {
    $count = @{}; $key = @{}
    foreach ($f in Get-ChildItem $Src -Recurse -Filter *.rs -File -ErrorAction SilentlyContinue | Where-Object { $_.FullName -notmatch '\\target\\' }) {
        foreach ($m in [regex]::Matches([IO.File]::ReadAllText($f.FullName), '"([A-Z][A-Z0-9]{1,15})_([A-Z0-9_]+)"')) {
            $p = $m.Groups[1].Value; $count[$p] = 1 + [int]$count[$p]
            if ($m.Groups[2].Value -in 'FRAME_RATE', 'DATA_DIR') { $key[$p] = $true }
        }
    }
    @($count.Keys | Where-Object { $count[$_] -ge 15 -and $key[$_] } | Sort-Object { -$count[$_] })
}
# Setup: adds the read-back to the build's settings code (its applying() at the game's settings apply). Returns
# $true when it is in. Builds without that code: $false (their values are then checked from the pictures only).
function Add-FairReadback([string]$Src) {
    $guard = @'
    // actiVIty fair test: read-back of every option after each apply, printed when this returns (the state's
    // lock is free by then: the guard is made before it is taken, so it is dropped after it).
    struct FairReadback(*mut u8);
    impl Drop for FairReadback {
        fn drop(&mut self) {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n > 64 {
                return;
            }
            let guard = state();
            let Some(s) = guard.as_ref() else { return };
            let mut line = String::new();
            for o in &s.opts {
                // SAFETY: the block the caller gave applying(), still the caller's while it returns.
                if let Some(v) = unsafe { get(self.0, o.def.target) } {
                    line.push_str(&format!(" {}={}", o.def.key, o.number(v)));
                }
            }
            println!("readback #{n}:{line}");
        }
    }
    let _fair_readback = FairReadback(block);
'@
    $ok = $false
    foreach ($f in @(Get-ChildItem $Src -Recurse -Filter settings.rs -File -ErrorAction SilentlyContinue | Where-Object { $_.FullName -notmatch '\\target\\' -and $_.Directory.Parent.Name -like '*-hle' })) {
        $t = [IO.File]::ReadAllText($f.FullName)
        if ($t.Contains('actiVIty fair test: read-back')) { $ok = $true; continue }
        $m = [regex]::Match($t, 'pub unsafe fn applying\(block: \*mut u8\) \{\r?\n')
        if (-not $m.Success) { continue }
        $nl = if ($t.Contains("`r`n")) { "`r`n" } else { "`n" }
        [IO.File]::WriteAllText($f.FullName, $t.Substring(0, $m.Index + $m.Length) + ($guard -replace '\r?\n', $nl) + $nl + $t.Substring($m.Index + $m.Length))
        $ok = $true
    }
    $ok
}

# After a run: did the console profile hold, which shortcuts were active, what was restored. Writes fair.json
# (the actiVIty team proposes the point deductions from it; nothing here changes a score by itself).
# The shortcuts looked for in the game logs: fair\cuts.json (shared with universal\fair_mode.py).
$fairCutsJson = Get-Content (Join-Path $FairDir 'cuts.json') -Raw | ConvertFrom-Json
$FairCuts = @($fairCutsJson.cuts | ForEach-Object { ,@($_.pattern, $_.what) })
# Log lines that share a shortcut's wording but lower nothing: taken out first.
$FairHarmless = @($fairCutsJson.harmless)
# Lines of a build's own passed check: listed as information, not as a shortcut (cuts.json, _checked).
$FairChecked = @($fairCutsJson.checked)
# The game's quality level 4 is called Custom. Some builds print the name, some the number.
$FairLevel4 = 'volumetrics_quality', 'water_quality'
# A pass whose picture is black (or nearly): most shots darker than 8 of 255 on average. Such a pass counts as failed,
# as a crash does (run_bench.ps1), so the switch that causes it is found and given its default back.
function Test-FairBlack([string]$Dir) {
    Add-Type -AssemblyName System.Drawing
    # Every shot counts, the turn shots too: a probe has one timed shot and the rest are turn shots (11 Dec: JAXE).
    # Off for a build whose window the screenshots can't see (11 Dec, JAXE: black in every capture, while the user
    # watched a normal picture on the stream). The shots are still kept; a person checks the picture instead.
    if ($env:BENCH_BLACK_CHECK_OFF -eq '1') { Write-Host "  black check off for this build (screenshots can't see its window; checked by eye on the stream)"; return $false }
    $shots = @(Get-ChildItem $Dir -Filter *.png -ErrorAction SilentlyContinue)
    if ($shots.Count -lt 1) { return $false }
    $dark = 0
    foreach ($f in $shots) {
        $bmp = [Drawing.Bitmap]::FromFile($f.FullName); $s = 0; $n = 0
        try { for ($y = [int]($bmp.Height * 0.1); $y -lt $bmp.Height * 0.9; $y += 17) { for ($x = [int]($bmp.Width * 0.1); $x -lt $bmp.Width * 0.9; $x += 17) { $c = $bmp.GetPixel($x, $y); $s += ($c.R + $c.G + $c.B) / 3; $n++ } } }
        finally { $bmp.Dispose() }
        if ($n -and ($s / $n) -lt 20) { $dark++ }   # the route is daytime: working builds never go under ~35
    }
    return ($dark * 2 -gt $shots.Count)
}
function Write-FairCheck([string]$Out, [string]$Console, $Restores, [bool]$OwnSettings) {
    $expect = [ordered]@{}
    foreach ($l in Get-Content (Join-Path $FairDir "profiles\$Console.expect")) { $k, $v = $l -split '=', 2; if ($k) { $expect[$k] = $v } }
    $findings = [System.Collections.Generic.List[object]]::new(); $held = -not $OwnSettings
    $information = [System.Collections.Generic.List[object]]::new()
    foreach ($log in Get-ChildItem $Out -Filter *.game.log -ErrorAction SilentlyContinue) {
        $tag = $log.Name -replace '\.game\.log$', ''
        if ($tag -match '-probe\d+$') { continue }
        $text = [IO.File]::ReadAllText($log.FullName)
        $err = $log.FullName -replace '\.game\.log$', '.game.err.log'
        $all = if (Test-Path $err) { $text + "`n" + [IO.File]::ReadAllText($err) } else { $text }
        $rbs = [regex]::Matches($text, '(?m)^readback #(\d+):(.*)$')
        if (-not $rbs.Count) { $held = $false; $findings.Add([ordered]@{ pass = $tag; kind = 'no read-back'; detail = 'the build printed no read-back: console values not verified' }) }
        # The last read-back of the pass counts (the settings it ran with). The lowest-ray-tracing pass is meant to
        # differ in its ray tracing keys. Keys the build has no option for (not in its read-back) are listed, not
        # held against it: the game keeps its own value for them, the one it picks for that console.
        $rtKeys = 'bvh_quality', 'rt_directional_shadows', 'rt_local_shadows', 'rt_lod_light_shadows', 'rt_dynamic_shadows'
        foreach ($m in @($rbs | Select-Object -Last 1)) {
            $got = @{}; foreach ($kv in ($m.Groups[2].Value.Trim() -split ' ')) { $k, $v = $kv -split '=', 2; if ($k) { $got[$k] = $v } }
            foreach ($k in $FairLevel4) { if ($got[$k] -eq 'custom') { $got[$k] = '4' } }
            $wrong = [ordered]@{}; $missing = @()
            foreach ($k in $expect.Keys) { if ($tag -like '*-rtoff' -and $k -in $rtKeys) { continue }; if (-not $got.ContainsKey($k)) { $missing += $k } elseif ($got[$k] -ne $expect[$k]) { $wrong[$k] = "want $($expect[$k]), got $($got[$k])" } }
            if ($wrong.Count) { $held = $false; $findings.Add([ordered]@{ pass = $tag; kind = 'console values not held'; apply = [int]$m.Groups[1].Value; wrong = $wrong }) }
            if ($missing.Count) { $findings.Add([ordered]@{ pass = $tag; kind = 'not in read-back'; detail = 'no such option in this build: the game keeps its own value'; keys = $missing }) }
        }
        foreach ($h in $FairHarmless) { $all = [regex]::Replace($all, $h, '', 'IgnoreCase') }
        foreach ($c in $FairChecked) {
            # Passed means every check passed: both numbers are the same, and not 0.
            $ok = @([regex]::Matches($all, $c.pattern, 'IgnoreCase') | Where-Object { $_.Groups[1].Value -eq $_.Groups[2].Value -and $_.Groups[1].Value -match '[1-9]' })
            if (-not $ok.Count) { continue }
            $line = $ok[0].Value -replace '\s+', ' '
            $information.Add([ordered]@{ pass = $tag; what = $c.what; line = $line.Substring(0, [math]::Min(200, $line.Length)) })
            foreach ($m in $ok) { $all = $all.Replace($m.Value, '') }
        }
        foreach ($c in $FairCuts) {
            $m = [regex]::Match($all, $c[0], 'IgnoreCase')
            if (-not $m.Success) { continue }
            if ($c[1] -like 'draws dropped*') {
                # Averaged over every reading of the run, not one 5-second reading.
                $v = @([regex]::Matches($all, 'dropped per frame: ([0-9.]+) without a host pipeline') | ForEach-Object { [double]$_.Groups[1].Value })
                $avg = if ($v.Count) { ($v | Measure-Object -Average).Average } else { 0 }
                $n = @($v | Where-Object { $_ -gt 0 }).Count
                if ($avg -ge 0.05) { $findings.Add([ordered]@{ pass = $tag; kind = 'shortcut active'; what = $c[1]; average_per_frame = [math]::Round($avg, 2); readings_dropping = $n; readings = $v.Count }) }
                continue
            }
            $findings.Add([ordered]@{ pass = $tag; kind = 'shortcut active'; what = $c[1]; line = $m.Value.Substring(0, [math]::Min(200, $m.Value.Length)) })
        }
    }
    foreach ($s in Get-ChildItem $Out -Directory -Filter 'shots_*' -ErrorAction SilentlyContinue) {
        if (Test-FairBlack $s.FullName) { $findings.Add([ordered]@{ pass = ($s.Name -replace '^shots_', ''); kind = 'black picture'; detail = 'most screenshots are black' }) }
    }
    $detail = [ordered]@{}
    foreach ($s in Get-ChildItem $Out -Filter *.shots.json -ErrorAction SilentlyContinue) { $detail[($s.Name -replace '\.shots\.json$', '')] = (Get-Content $s.FullName -Raw | ConvertFrom-Json).median_detail }
    [ordered]@{
        standard = 'actiVIty fair test: console profile + shortcuts off'; console = $Console; fps = 60
        consoleValuesHeld = $held; ranOnOwnSettings = $OwnSettings; restored = @($Restores); findings = @($findings); information = @($information); imageDetail = $detail
    } | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $Out 'fair.json') -Encoding ascii
    "fair check: console values held $held, restored $(@($Restores).Count), findings $($findings.Count), information $($information.Count)"
}
