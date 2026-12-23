# One build on one console, the actiVIty fair test (since 11 Dec 2026; fair\fair.ps1 says what it is):
# the game's own Series S or Series X settings (60 fps for every build), every build-side shortcut off.
# Passes (as before): 180 s warm-up on each save, then 300 s measured on each save with a screenshot every 10 s,
# then 300 s more in the open world with ray tracing at its lowest (openworld-rtoff). Fresh save copy each pass.
# A pass that crashes is not given up: short probe runs (120 s) find the fair switch the build can't take, that
# switch gets the build's own default back (written down in fair.json: the actiVIty team takes points off for it)
# and the pass runs again. If the build can't take the console settings themselves, it runs on its own settings,
# also written down. If it crashes on its own defaults too, that crash is the result.
# At the end: site.json (frame times, memory, ray tracing), fair.json (did the console values hold, shortcuts
# found, what was restored, picture detail), contact sheets.
param(
    [Parameter(Mandatory)][string]$Name, [Parameter(Mandatory)][string]$Play, [string]$Proc = 'victory',
    [string]$DataEnv = 'BENCH_DATA_DIR', [int]$WorldTimeout = 2400, [string]$Preload, [switch]$Mandatory,
    [ValidateSet('series-s', 'series-x')][string]$Console = 'series-s', [string]$Rt = 'none',
    [string[]]$Restore = @(), [string]$RestoreWhy = 'found on an earlier run',   # switches already known to fail: their default from the start
    [switch]$WipeShaderCache,  # opt-in: clear the driver shader caches before pass 0 (locked files are skipped, never abort)
    [ValidateSet(0, 1024, 2048)][int]$NvidiaHeapMb = 0   # NVIDIA DRS shader heap override via NPI: 0 = default/off, 1024 or 2048 MiB
)
. (Join-Path $PSScriptRoot '..\config.ps1')
. (Join-Path $PSScriptRoot 'rt_profiles.ps1')
. (Join-Path $Kit 'fair\fair.ps1')
# The results root: Dora sends a user-owned folder (BENCH_RESULTS_DIR) when the kit's own
# results folder is write-denied (os error 5), so the run can start without a UAC prompt.
$resultsRoot = if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR } else { Join-Path $Kit 'results' }
$out = Join-Path $resultsRoot $Name
$b = Join-Path $PSScriptRoot 'bench.ps1'
$build = $Name -replace '-s[sx](-[^-]+)?$', ''   # a re-run's suffix too (vodka-ss-055, shadder-ss-2)
$info = Get-Content (Join-Path $BuildsDir "build-info\$build.json") -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
$prefixes = @($info.prefixes | Where-Object { $_ })
if (-not $prefixes.Count) {
    $prefixes = @(if ("$($info.envPrefix)") { "$($info.envPrefix)" } elseif ($info.family -eq 'victory') { 'VICTORY' } else { 'LARP' })
    if ($info -and -not $info.ready) { "NOTE: this exe was added by hand and does not name its settings, so $($prefixes[0])_* is assumed: the fair switches may not reach it." }
    else { 'NOTE: this build was set up by an older kit: run "1 - Setup.cmd" again so it gets the read-back.' }
}
$logDir = Join-Path $Kit "gamelogs\$(if ($info -and $info.launcher -and $info.launcher -ne 'auto') { $info.launcher } else { $build })"
$srcPro = Join-Path $Kit 'saves\prologue'; $srcOw = Join-Path $Kit 'saves\openworld'; $srcCity = Join-Path $Kit 'saves\city'
$rtOn = Get-RtSetup $Rt 'on'; $rtOff = Get-RtSetup $Rt 'off'
$rtLowIni = [ordered]@{ bvh_quality = 'low'; rt_directional_shadows = 'low'; rt_local_shadows = 'low'; rt_lod_light_shadows = 'off'; rt_dynamic_shadows = 'off' }
$restored = [System.Collections.Generic.List[string]]::new()
$restores = [System.Collections.Generic.List[object]]::new()
$script:own = $false
$script:deviceRemovedHits = 0
$script:failFast = $false
$script:compileRetries = 0
function Reset-BenchAttemptState {
    $restored.Clear()
    $restores.Clear()
    foreach ($r in $Restore) { if ($r) { $restored.Add($r); $restores.Add([ordered]@{ switch = $r; pass = 'all'; why = $RestoreWhy }) } }
    $script:own = $false
    $script:deviceRemovedHits = 0
    $script:failFast = $false
    $script:compileRetries = 0
    $script:oom = $null
}
function Pre {
    if ($Preload -and -not $script:oom) {
        Start-MemGuard; Remove-Item $oomFile -ErrorAction SilentlyContinue
        "$(Get-Date -Format HH:mm:ss) preload"
        $preRes = Invoke-HiddenProcess -FilePath 'powershell' -Arguments @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-WindowStyle', 'Hidden', '-File', $Preload) -TimeoutMs 0
        if ($preRes) {
            @(($preRes.StdOut -split "`r?`n"); ($preRes.StdErr -split "`r?`n")) | Where-Object { $_.Trim() } | Select-Object -Last 3 | ForEach-Object { Write-Output $_ }
        }
        [void](Read-Oom 'preload')
    }
}
# Opt-in (-WipeShaderCache): clear the driver shader caches so pass 0 compiles cold, as the old FairBench kit did
# on its first pass (later passes kept the warmed cache). Best-effort only: every file is tried with its own
# Remove-Item -ErrorAction SilentlyContinue, a locked file warns and counts as skipped and never aborts the run;
# the cache directories themselves stay. Only known shader-cache folders under LOCALAPPDATA are touched.
function Clear-ShaderCaches {
    $cleared = 0; $skipped = 0
    $base = $env:LOCALAPPDATA
    if (-not $base) { "$(Get-Date -Format HH:mm:ss) shader cache wipe skipped: LOCALAPPDATA is empty"; return }
    $targets = @(
        (Join-Path $base 'NVIDIA\DXCache'), (Join-Path $base 'NVIDIA\GLCache'),
        (Join-Path $base 'AMD\DxCache'), (Join-Path $base 'AMD\DxcCache'), (Join-Path $base 'AMD\GLCache'),   # DxcCache: AMD's D3D12 cache on current drivers
        (Join-Path $base 'D3DSCache')
    )
    foreach ($t in $targets) {
        if (-not (Test-Path -LiteralPath $t -PathType Container -ErrorAction SilentlyContinue)) { "$(Get-Date -Format HH:mm:ss) shader cache wipe: $t (not present, nothing to clear)"; continue }
        foreach ($f in @(Get-ChildItem -LiteralPath $t -Recurse -Force -File -ErrorAction SilentlyContinue)) {
            try { if ($f.IsReadOnly) { $f.IsReadOnly = $false } } catch { }
            Remove-Item -LiteralPath $f.FullName -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $f.FullName -ErrorAction SilentlyContinue) {
                $skipped++
                Write-Warning "shader cache wipe: could not delete $($f.FullName); skipped"
            } else { $cleared++ }
        }
    }
    "$(Get-Date -Format HH:mm:ss) shader cache wipe (-WipeShaderCache): $cleared file(s) cleared, $skipped skipped (locked)"
}

# NVIDIA DRS shader heap override (-NvidiaHeapMb 1024|2048), applied with NVIDIA Profile Inspector and the .nip
# templates in <kit>\profiles (SettingID 0x001ABC0F = 1752079 = shader heap size in bytes). The templates target
# the global Base Profile and are imported with -silentImport -mergeImport so only that setting changes (plain
# -silentImport is Replace and would reset the Base Profile). heap_default.nip (value 0 = driver default) is always
# imported in the finally block so the override never leaks to another build. Best effort: never fails the run.
$script:nvidiaHeapProfilesDir = Join-Path $Kit 'profiles'
$script:nvidiaHeapExe = $null
$script:nvidiaHeapApplied = $false
$script:nvidiaHeapAppliedMb = 0
function Test-NvidiaGpuPresent {
    $names = @()
    try { $names = @(Get-CimInstance Win32_VideoController -ErrorAction Stop | ForEach-Object { "$($_.Name)" }) }
    catch { try { $names = @(Get-WmiObject Win32_VideoController -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name)" }) } catch { } }
    if (@($names | Where-Object { $_ -match 'NVIDIA' }).Count -gt 0) { return $true }
    # WMI unavailable/empty: nvidia-smi is another reliable sign of an NVIDIA GPU/driver.
    return [bool](Get-Command 'nvidia-smi.exe' -ErrorAction SilentlyContinue)
}
function Find-NvidiaProfileInspector {
    $candidates = @()
    if ($env:BENCH_NPI_EXE) { $candidates += $env:BENCH_NPI_EXE }
    $candidates += @(
        (Join-Path $Kit 'tools\nvidiaProfileInspector.exe'),
        (Join-Path $Kit 'tools\NVIDIA Profile Inspector\nvidiaProfileInspector.exe'),
        (Join-Path $Kit 'tools\nvidiaProfileInspector\nvidiaProfileInspector.exe'),
        (Join-Path $Kit 'tools\NPI\nvidiaProfileInspector.exe'),
        (Join-Path $Kit '..\..\tools\nvidiaProfileInspector.exe'),
        (Join-Path $Kit '..\..\tools\nvidiaProfileInspector\nvidiaProfileInspector.exe'),
        (Join-Path $PSScriptRoot '..\..\..\tools\nvidiaProfileInspector.exe')
    )
    foreach ($c in $candidates) {
        if ($c -and (Test-Path -LiteralPath $c -PathType Leaf)) { return (Resolve-Path -LiteralPath $c).Path }
    }
    $toolsDir = Join-Path $Kit 'tools'
    if (Test-Path -LiteralPath $toolsDir -PathType Container) {
        $found = Get-ChildItem -LiteralPath $toolsDir -Recurse -Filter 'nvidiaProfileInspector.exe' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    $cmd = Get-Command 'nvidiaProfileInspector.exe' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd -and $cmd.Source) { return $cmd.Source }
    return $null
}
function Invoke-NvidiaProfileImport {
    param([string]$Exe, [string]$ProfilePath)
    if (-not $Exe -or -not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
        return [pscustomobject]@{ Ok = $false; Reason = 'nvidiaProfileInspector.exe not found' }
    }
    if (-not $ProfilePath -or -not (Test-Path -LiteralPath $ProfilePath -PathType Leaf)) {
        return [pscustomobject]@{ Ok = $false; Reason = "profile not found: $ProfilePath" }
    }
    $res = Invoke-HiddenProcess -FilePath $Exe -Arguments @('-silentImport', '-mergeImport', $ProfilePath) -TimeoutMs 60000
    if (-not $res) { return [pscustomobject]@{ Ok = $false; Reason = 'nvidiaProfileInspector.exe did not finish within 60 s' } }
    if ($res.ExitCode -ne 0) {
        $said = @(($res.StdOut -split "`r?`n"); ($res.StdErr -split "`r?`n")) | Where-Object { $_.Trim() } | Select-Object -First 1
        $reason = "exit $($res.ExitCode)"
        if ($said) { $reason += ": $($said.Trim())" }
        return [pscustomobject]@{ Ok = $false; Reason = $reason }
    }
    return [pscustomobject]@{ Ok = $true; Reason = '' }
}
function Enable-NvidiaHeapOverride {
    param([int]$HeapMb)
    if ($HeapMb -eq 0) { return }   # default heap: nothing to override
    if ($HeapMb -notin @(1024, 2048)) {
        Write-Warning "NVIDIA heap override skipped: unsupported -NvidiaHeapMb $HeapMb (allowed: 0, 1024, 2048)."
        return
    }
    # Dora read this back from the driver profile of this build before the run. Nothing to import or restore then.
    if ($env:BENCH_NVIDIA_HEAP_ACTIVE_MB) { "$(Get-Date -Format HH:mm:ss) NVIDIA shader heap active in the driver: $($env:BENCH_NVIDIA_HEAP_ACTIVE_MB) MB (asked: $HeapMb MB)" }
    if ($env:BENCH_NVIDIA_HEAP_ACTIVE_MB -eq "$HeapMb") {
        $script:nvidiaHeapAppliedMb = $HeapMb
        return
    }
    $npi = Find-NvidiaProfileInspector
    $hasNvidia = Test-NvidiaGpuPresent
    if (-not $hasNvidia -or -not $npi) {
        $why = @()
        if (-not $hasNvidia) { $why += 'no NVIDIA GPU detected' }
        if (-not $npi) { $why += 'nvidiaProfileInspector.exe not found' }
        Write-Warning "NVIDIA heap override (-NvidiaHeapMb $HeapMb) skipped: $($why -join '; ')."
        return
    }
    $profilePath = Join-Path $script:nvidiaHeapProfilesDir "heap_$HeapMb.nip"
    if (-not (Test-Path -LiteralPath $profilePath -PathType Leaf)) {
        Write-Warning "NVIDIA heap override (-NvidiaHeapMb $HeapMb) skipped: profile not found: $profilePath"
        return
    }
    $r = Invoke-NvidiaProfileImport -Exe $npi -ProfilePath $profilePath
    if (-not $r.Ok) {
        Write-Warning "NVIDIA heap override (-NvidiaHeapMb $HeapMb) skipped: import failed: $($r.Reason)"
        return
    }
    $script:nvidiaHeapExe = $npi
    $script:nvidiaHeapApplied = $true
    $script:nvidiaHeapAppliedMb = $HeapMb
    "$(Get-Date -Format HH:mm:ss) NVIDIA shader heap override: heap_$HeapMb.nip (${HeapMb} MiB) imported for this run"
}
function Test-NvidiaHeapRetryAvailable {
    # One auto-retry to 2048 MB is possible only on an NVIDIA GPU with Profile Inspector and the 2048 template present.
    try {
        if (-not (Test-NvidiaGpuPresent)) { return $false }
        if (-not (Find-NvidiaProfileInspector)) { return $false }
        $retryProfile = Join-Path $script:nvidiaHeapProfilesDir 'heap_2048.nip'
        return [bool](Test-Path -LiteralPath $retryProfile -PathType Leaf)
    } catch { return $false }
}
function Restore-NvidiaHeapDefault {
    if (-not $script:nvidiaHeapApplied) { return }
    $script:nvidiaHeapApplied = $false
    $script:nvidiaHeapAppliedMb = 0
    $defaultPath = Join-Path $script:nvidiaHeapProfilesDir 'heap_default.nip'
    try {
        $r = Invoke-NvidiaProfileImport -Exe $script:nvidiaHeapExe -ProfilePath $defaultPath
        if ($r.Ok) { "$(Get-Date -Format HH:mm:ss) NVIDIA shader heap override restored: heap_default.nip" }
        else { Write-Warning "NVIDIA shader heap restore failed: $($r.Reason). Re-import $defaultPath with NVIDIA Profile Inspector." }
    } catch {
        Write-Warning "NVIDIA shader heap restore failed: $($_.Exception.Message). Re-import $defaultPath with NVIDIA Profile Inspector."
    }
}
function Test-DeviceRemoved([object]$j) {
    if (-not $j -or -not $j.crashed) { return $false }
    return ("$($j.end)" -match 'exited code -?2005270523\b|0x887A0005')
}
function Register-DeviceRemoved([object]$j) {
    if (-not (Test-DeviceRemoved $j)) { return }
    $script:deviceRemovedHits++
    if (-not $script:failFast -and $script:deviceRemovedHits -ge 2) {
        $script:failFast = $true
        "$(Get-Date -Format HH:mm:ss) FAIL-FAST: repeated 0x887A0005 (DXGI_ERROR_DEVICE_REMOVED) - skipping remaining probes/stages for this console"
    }
}

# Frame-time gate: after a measured pass there must be real frames, or PresentMon is broken (FrameView 1.9's 0-byte
# capture) or the run is not privileged. Abort the whole run so later passes and a frame-less zip are never produced.
function Assert-Frames([string]$tag, [string]$outDir) {
    if ($script:oom) { return }   # stopped by the memory watchdog: that is the result, and it still gets its zip
    $csv = Join-Path $outDir "$tag.frames.csv"
    $rows = 0
    if (Test-Path -LiteralPath $csv) {
        try { $rows = @(Import-Csv -LiteralPath $csv -ErrorAction Stop).Count } catch { $rows = 0 }
        if ($rows -lt 2) {
            $lines = @(Get-Content -LiteralPath $csv -ErrorAction SilentlyContinue | Where-Object { $_.Trim() })
            if ($lines.Count -ge 3) { $rows = $lines.Count - 1 }
        }
    }
    if ($rows -lt 2) {
        $j = Get-Content (Join-Path $outDir "$tag.json") -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
        if ($j -and (($j.reached_world -eq $false) -or $j.crashed)) {
            "$(Get-Date -Format HH:mm:ss) NOTE: pass '$tag' recorded no frames, but it crashed or never reached the world: that is the crash result, not a PresentMon failure."
            return
        }
        if (-not $j -and $script:startFailure) {
            throw "STOP: the game did not start for pass '$tag', so there is nothing to measure. $(if ($script:startReason) { "The build said: $script:startReason. " })All of its output: $logDir"
        }
        $pmLog = Join-Path $outDir "$tag.presentmon.log"
        $said = @(Get-Content -LiteralPath $pmLog -ErrorAction SilentlyContinue | Where-Object { $_.Trim() } | Select-Object -First 2) -join ' / '
        # The recording ran, but Windows dropped the events the frames are made from.
        if ("$(Get-Content -LiteralPath $pmLog -Raw -ErrorAction SilentlyContinue)" -match '(\d+) ETW events were lost') {
            throw ("STOP: no frame times for pass '$tag': Windows lost $($Matches[1]) events before PresentMon could read them. " +
                'Likely causes: other programs that record frames at the same time (RTSS, MSI Afterburner, NVIDIA Overlay or OBS), ' +
                'or missing rights (administrator or Performance Log Users). ' +
                "Close those programs, start Dora Bench as administrator and run again. Details: $pmLog")
        }
        $msg = "STOP: no frame times for pass '$tag' ($rows frame row(s) in $csv). PresentMon recorded nothing."
        if ($said) { $msg += " PresentMon said: $($said.Trim())" }
        $msg += " Check the elevation gate (Administrator or Performance Log Users) and that $BenchPresentMon is Intel PresentMon 2.x. See $pmLog."
        throw $msg
    }
}
# Memory watchdog (scripts\memguard.ps1): started here when it isn't running. It stops the build when it is about to
# use up the PC's memory and writes OOM-KILL; that console's result is then "ran out of memory", with no probe runs.
$script:oom = $null; $script:compileRetries = 0
$oomFile = Join-Path $Kit 'OOM-KILL'; $hb = Join-Path $Kit 'memguard.alive'
function Test-MemGuard { (Test-Path $hb) -and ((Get-Date) - (Get-Item $hb).LastWriteTime).TotalSeconds -lt 10 }
function Start-MemGuard {
    if (Test-MemGuard) { return }
    Start-Process powershell -WindowStyle Hidden -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$(Join-Path $PSScriptRoot 'memguard.ps1')`"", '-ParentPid', $PID
    for ($i = 0; $i -lt 40 -and -not (Test-MemGuard); $i++) { Start-Sleep -Milliseconds 500 }
    if (-not (Test-MemGuard)) { throw 'The memory watchdog did not start, so the bench stops here: without it a build can freeze the PC.' }
    "$(Get-Date -Format HH:mm:ss) memory watchdog running"
}
function Read-Oom([string]$tag) {
    if (-not (Test-Path $oomFile)) { return $false }
    $script:oom = (Get-Content $oomFile -Raw) -replace '\r?\n', ' | '
    Move-Item $oomFile "$out\$tag.OOM-KILL.txt" -Force
    Write-Host "  $tag STOPPED BY THE MEMORY WATCHDOG: $script:oom"; $true
}

# The game ended before the bench saw it run: show what it wrote itself, the only place the reason is.
# Probes of the same pass usually fail alike, so the same text is printed once.
$script:startFailure = ''; $script:startReason = ''
function Show-StartFailure([string]$tag) {
    $lines = @(foreach ($f in "$out\$tag.game.err.log", "$out\$tag.game.log", "$out\$tag.stderr.log") {
        Get-Content -LiteralPath $f -Tail 15 -ErrorAction SilentlyContinue | Where-Object { "$_".Trim() }
    })
    $text = if ($lines.Count) { $lines -join "`n" } else { 'it wrote no output' }
    if ($text -eq $script:startFailure) { return }
    $script:startFailure = $text
    $errors = @(Get-Content -LiteralPath "$out\$tag.game.err.log", "$out\$tag.stderr.log" -ErrorAction SilentlyContinue | Where-Object { "$_".Trim() })
    $script:startReason = "$(if ($errors.Count) { $errors[-1] } else { $lines | Select-Object -Last 1 })".Trim()
    Write-Host "  $tag : the game did not start. Its own output:"
    $text -split "`n" | ForEach-Object { Write-Host "    $_" }
}
# One pass. The console's own ray tracing in the measured passes (plus the build's switch turned on, for builds
# that have one); the -Low pass turns it to its lowest.
function Bench([string]$src, [string]$tag, [int]$secs, [int]$shotEvery, [switch]$Low, [string[]]$Restore) {
    if ($null -eq $Restore) { $Restore = @($restored) }
    Start-MemGuard | Out-Host; Remove-Item $oomFile -ErrorAction SilentlyContinue
    $dd = "$out\data_$($tag -replace '-probe\d+$', '')"
    $null = Invoke-HiddenProcess -FilePath 'robocopy' -Arguments @($src, $dd, '/MIR', '/NJH', '/NJS', '/NFL', '/NDL') -TimeoutMs 0
    Remove-Item "$out\shots_$tag" -Recurse -Force -ErrorAction SilentlyContinue
    $saveRoot = Get-ChildItem -LiteralPath $dd -Directory -Force -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($script:own) { if ($saveRoot) { Remove-Item (Join-Path $saveRoot.FullName 'settings.ini') -ErrorAction SilentlyContinue } }
    else { Set-FairIni $dd $Console; if ($Low) { Set-LarpIni $dd $rtLowIni } }
    $envs = @(Get-FairEnv $prefixes $Console -Restore $Restore)
    if ($Low) { $envs += @($rtOff.Env) } elseif ($Rt -like 'env:*') { $envs += @($rtOn.Env) }
    $label = if ($Low) { $rtOff.Label } elseif ($script:own) { 'the build''s own settings' } else { "$Console console settings" }
    # A run that never starts writes no result: last time's files must not stand in for it.
    Remove-Item -LiteralPath "$out\$tag.json", "$out\$tag.game.log", "$out\$tag.game.err.log", "$logDir\play.log", "$logDir\play.log.err" -Force -ErrorAction SilentlyContinue
    & $b -Play $Play -Proc $Proc -DataEnv $DataEnv -DataDir $dd -Out $out -Tag $tag -Seconds $secs -ShotEvery $shotEvery `
        -WorldTimeout $WorldTimeout -Console $Console -ExtraEnv $envs -RayTracing $label | Out-Host
    Copy-Item "$logDir\play.log" "$out\$tag.game.log" -Force -ErrorAction SilentlyContinue
    Copy-Item "$logDir\play.log.err" "$out\$tag.game.err.log" -Force -ErrorAction SilentlyContinue
    $r = Get-Content "$out\$tag.json" -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
    if (-not $r) { Show-StartFailure $tag }
    if (Read-Oom $tag) { return $false }
    if ($r) { Register-DeviceRemoved $r }
    # A black picture is a failure too (the switch behind it is looked for as for a crash).
    if ($r -and $r.reached_world -and -not $r.crashed -and (Test-FairBlack "$out\shots_$tag")) { Write-Host "  $tag drew a black picture"; return $false }
    [bool]($r -and $r.reached_world -and -not $r.crashed)
}
# Which fair switch can't the build take? Each probe restores half of the ones left.
function Find-Culprit([string]$src, [string]$tag) {
    $list = @(Get-FairForced $prefixes $Console | Where-Object { $_ -notin $restored })
    if (-not $list.Count) { return $null }
    $i = 0
    if (-not (Bench $src "$tag-probe$i" 120 120 -Restore (@($restored) + $list))) { return $null }
    if ($script:failFast -or $script:oom) { return $null }
    while ($list.Count -gt 1) {
        $i++; $half = @($list[0..([math]::Floor($list.Count / 2) - 1)])
        if (Bench $src "$tag-probe$i" 120 120 -Restore (@($restored) + $half)) { $list = $half } else { $list = @($list | Where-Object { $_ -notin $half }) }
        if ($script:failFast -or $script:oom) { return $null }
    }
    $list[0]
}
function Pass([string]$src, [string]$tag, [int]$secs, [int]$shotEvery, [switch]$Low) {
    if ($script:oom) { "$(Get-Date -Format HH:mm:ss) $tag skipped: this console already ran out of memory"; return }
    if ($script:failFast) { return }
    $script:deviceRemovedHits = 0
    for ($round = 1; $round -le 4; $round++) {
        if (Bench $src $tag $secs $shotEvery -Low:$Low) { return }
        if ($script:oom) { "$(Get-Date -Format HH:mm:ss) $tag ran the PC out of memory (stopped by the watchdog): that is this console's result, no probes"; return }
        if ($script:failFast) { return }
        # Still compiling shaders when the world timeout ran out (vigilante, GimzzyLarp: ~70,000 pipelines on the first start)
        # is not a crash: the cache is kept, so the pass runs again (up to 3 times) before any fair switch is blamed.
        $j = Get-Content "$out\$tag.json" -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
        $cl = Get-Content "$out\$tag.game.err.log" -ErrorAction SilentlyContinue | Select-String 'compiles: (\d+) running.*?(\d+) started' | Select-Object -Last 1
        if ($j -and -not $j.crashed -and $j.end -eq 'never reached the world' -and $cl -and [int]$cl.Matches[0].Groups[2].Value -ge 5000 -and $script:compileRetries -lt 3) {
            $script:compileRetries++
            "$(Get-Date -Format HH:mm:ss) $tag never reached the world while still compiling shaders ($($cl.Matches[0].Groups[2].Value) started): cache kept, same pass again (retry $script:compileRetries of 3, no switch blamed)"
            $round--; continue
        }
        # (19 Dec, Vertex) In the world but black and under 5 fps: its first frames still wait for shaders (seconds a frame).
        # Not a switch's fault either: the cache is kept and the same pass runs again (same limit of 3).
        if ($j -and -not $j.crashed -and $j.reached_world -and [double]$j.avg_fps -lt 5 -and $script:compileRetries -lt 3) {
            $script:compileRetries++
            "$(Get-Date -Format HH:mm:ss) $tag black and under 5 fps ($($j.avg_fps)) while its first shaders are made: cache kept, same pass again (retry $script:compileRetries of 3, no switch blamed)"
            $round--; continue
        }
        "$(Get-Date -Format HH:mm:ss) $tag crashed, never reached the world or drew a black picture: looking for the cause"
        if (-not $script:own) {
            $c = Find-Culprit $src $tag
            if ($script:oom) { "$(Get-Date -Format HH:mm:ss) a probe ran the PC out of memory (stopped by the watchdog): that is this console's result"; return }
            if ($script:failFast) { return }
            if ($c) {
                "  it can't take the fair value of ${c}: back to the build's own default, pass runs again"
                $restored.Add($c); $restores.Add([ordered]@{ switch = $c; pass = $tag }); continue
            }
            "  it crashes with every fair switch restored too: running on the build's own settings instead of the console's"
            $script:own = $true; $restores.Add([ordered]@{ switch = 'console settings (settings.ini)'; pass = $tag }); continue
        }
        "  it crashes on its own defaults too: that crash is the result"; return
    }
}

# Was frame generation on in a pass? From the game's own log: $true, $false (nothing in the log says so), or $null
# (no log to look in). The same marks as Dora's own check (audit.rs).
function Test-FrameGeneration([string]$tag) {
    $text = @(foreach ($f in "$out\$tag.game.log", "$out\$tag.game.err.log") { if (Test-Path -LiteralPath $f) { [IO.File]::ReadAllText($f) } }) -join "`n"
    if (-not $text.Trim()) { return $null }
    $text -match '\bfg_enabled\s*=\s*true|\bframe[_ ]?generation\s*[:=]\s*(on|1|true)\b|POST_REARM_GRACE' -or
        $text -cmatch '\b[A-Z0-9_]+_(FRAME_GENERATION|FRAMEGEN)\s*=\s*(?i:1|true|on)\b'
}
function Write-WarnOnlyAudit {
    # Warn-only audit: gates/parity never abort the run, skip a pass, or block the zip. They do decide the overall
    # verdict, and only an overall PASS can be published.
    try {
        $fairPath = Join-Path $out 'fair.json'
        $fairObj = if (Test-Path -LiteralPath $fairPath) { Get-Content -LiteralPath $fairPath -Raw | ConvertFrom-Json } else { $null }
        $passTags = @('prologue-warm', 'openworld-warm', 'prologue', 'openworld', 'openworld-rtoff', 'city')
        $passRows = @()
        foreach ($tag in $passTags) {
            $path = Join-Path $out "$tag.json"
            if (-not (Test-Path -LiteralPath $path)) { continue }
            $pj = Get-Content -LiteralPath $path -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
            if ($pj) {
                $passRows += [ordered]@{
                    pass = $tag; reachedWorld = [bool]$pj.reached_world; crashed = [bool]$pj.crashed
                    avgFps = $pj.avg_fps; totalFrames = $pj.total_frames; frameTimeSource = $pj.frame_time_source
                    rayTracing = $pj.ray_tracing; started = $pj.started; finished = $pj.finished
                    fg_enabled = Test-FrameGeneration $tag
                }
            }
        }
        $findings = @(if ($fairObj) { $fairObj.findings })
        $parityHeld = [bool]($fairObj -and $fairObj.consoleValuesHeld)
        $parityKinds = @('no read-back', 'console values not held', 'not in read-back', 'shortcut active', 'black picture')
        $parityIssues = @($findings | Where-Object { $_.kind -in $parityKinds } | ForEach-Object { "$($_.kind) [$($_.pass)]" })
        $warnLines = New-Object System.Collections.Generic.List[string]
        if (-not $parityHeld) {
            $detail = if ($parityIssues.Count) { $parityIssues -join '; ' } else { 'console values not held' }
            $warnLines.Add("PARITY_WARN: $detail; continuing (warn-only)")
        }
        foreach ($f in @($findings)) {
            if ($f.kind -in $parityKinds) {
                $extra = if ($f.why) { " - $($f.why)" } elseif ($f.what) { " - $($f.what)" } else { '' }
                $line = "PARITY_WARN: $($f.kind) [$($f.pass)]$extra; continuing (warn-only)"
                if (-not $warnLines.Contains($line)) { $warnLines.Add($line) }
            }
        }
        $has = @($passRows | Where-Object { $_.pass -eq 'prologue' }).Count -gt 0
        $measured = @($passRows | Where-Object { $_.pass -in @('prologue', 'openworld', 'openworld-rtoff', 'city') })
        $framesOk = @($measured | Where-Object { [int]$_.totalFrames -gt 0 }).Count -gt 0
        $cityRow = @($passRows | Where-Object { $_.pass -eq 'city' })[0]
        $rtRow = @($passRows | Where-Object { $_.pass -eq 'openworld-rtoff' })[0]
        $crashed = @($passRows | Where-Object { $_.crashed }).Count -gt 0
        $g1Status = if ($has -and -not $crashed) { 'PASS' } elseif ($has) { 'FAIL' } else { 'HOLD' }
        $g2Status = if ($rtRow) { 'PASS' } else { 'HOLD' }
        $g3Status = if ($framesOk) { 'PASS' } else { 'HOLD' }
        $g4Status = if ($cityRow -and [int]$cityRow.totalFrames -gt 0) { 'PASS' } elseif ($cityRow) { 'FAIL' } else { 'HOLD' }
        # Frame generation: forced off for every build. A pass without a log, or a build that got its own value back, is not proven.
        $fgOn = @($measured | Where-Object { $_.fg_enabled -eq $true } | ForEach-Object { $_.pass })
        $fgUnknown = @($measured | Where-Object { $null -eq $_.fg_enabled } | ForEach-Object { $_.pass })
        $fgRestored = @($restored | Where-Object { $_ -match '_(FRAME_GENERATION|FRAME_GENERATOR|FRAMEGEN)$' })
        if ($fgOn.Count) { $item5Status = 'FAIL'; $item5Detail = "frame generation was on in: $($fgOn -join ', ')" }
        elseif (-not $measured.Count) { $item5Status = 'HOLD'; $item5Detail = 'no measured pass to check for frame generation' }
        elseif ($fgUnknown.Count) { $item5Status = 'HOLD'; $item5Detail = "no game log to check for frame generation in: $($fgUnknown -join ', ')" }
        elseif ($fgRestored.Count) { $item5Status = 'HOLD'; $item5Detail = "the build got its own value back for $($fgRestored -join ', ')" }
        else { $item5Status = 'PASS'; $item5Detail = 'frame generation forced off, and no measured pass logged it on' }
        # The console's values and the shortcuts (fair.json). Options a build does not have are only listed.
        $parityFails = @($findings | Where-Object { $_.kind -in 'shortcut active', 'console values not held', 'black picture' } |
            ForEach-Object { "$($_.kind) [$($_.pass)]$(if ($_.what) { ": $($_.what)" })" })
        $unread = @($findings | Where-Object { $_.kind -eq 'no read-back' } | ForEach-Object { $_.pass })
        if ($fairObj -and $fairObj.ranOnOwnSettings) { $parityFails += "ran on the build's own settings" }
        if ($parityFails.Count) { $parityStatus = 'FAIL'; $parityDetail = $parityFails -join '; ' }
        elseif (-not $fairObj) { $parityStatus = 'HOLD'; $parityDetail = 'no fair.json: console values and shortcuts not checked' }
        elseif ($unread.Count) { $parityStatus = 'HOLD'; $parityDetail = "no read-back, so console values not checked in: $($unread -join ', ')" }
        elseif (-not $parityHeld) { $parityStatus = 'HOLD'; $parityDetail = 'console values not confirmed' }
        elseif ($restored.Count) { $parityStatus = 'HOLD'; $parityDetail = "the build got its own value back for $($restored -join ', ')" }
        else { $parityStatus = 'PASS'; $parityDetail = 'console values held, no shortcut found' }
        $gates = [ordered]@{
            G1 = [ordered]@{ status = $g1Status; detail = 'prologue pass outputs and completion evidence' }
            G2 = [ordered]@{ status = $g2Status; detail = 'openworld-rtoff ray tracing telemetry evidence' }
            G3 = [ordered]@{ status = $g3Status; detail = "measured passes with frame counts: $(@($measured).Count)" }
            G4 = [ordered]@{ status = $g4Status; detail = 'city pass loop/mesh evidence' }
            Item5 = [ordered]@{ status = $item5Status; detail = $item5Detail }
            Parity = [ordered]@{ status = $parityStatus; detail = $parityDetail }
        }
        foreach ($key in @($gates.Keys)) {
            if ($gates[$key].status -ne 'PASS') {
                $warnLines.Add("GATE_WARN: $key $($gates[$key].status) - $($gates[$key].detail); continuing (warn-only)")
            }
        }
        $statuses = @($gates.Values | ForEach-Object { $_.status })
        $overall = if ($statuses -contains 'FAIL') { 'REJECT' } elseif ($statuses -contains 'HOLD') { 'HOLD' } else { 'PASS' }
        $now = [DateTime]::UtcNow.ToString('o')
        $receipt = [ordered]@{
            generatedUtc = $now
            runDir = "results\$Name"
            overall = $overall
            runStatus = 'COMPLETED'
            heap_retry_used = [bool]$script:heapRetryUsed
            applied_nvidia_heap_mb = [int]$script:nvidiaHeapAppliedMb
            active_nvidia_heap_mb = [int]$env:BENCH_NVIDIA_HEAP_ACTIVE_MB
            initial_exit_code = $script:initialExitCode
            gates = $gates
            parity = [ordered]@{ consoleValuesHeld = $parityHeld; findings = $findings; warnings = @($parityIssues) }
        }
        $receipt | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath (Join-Path $out 'gate_receipt.json') -Encoding utf8
        $summary = [ordered]@{
            overallStatus = 'COMPLETED'
            kit = 'Activity Kit'
            console = $Console
            startedUtc = $script:runStartedUtc
            finishedUtc = $now
            gateOverall = $overall
            consoleValuesHeld = $parityHeld
            heap_retry_used = [bool]$script:heapRetryUsed
            applied_nvidia_heap_mb = [int]$script:nvidiaHeapAppliedMb
            active_nvidia_heap_mb = [int]$env:BENCH_NVIDIA_HEAP_ACTIVE_MB
            initial_exit_code = $script:initialExitCode
            warnings = @($warnLines)
            passes = $passRows
        }
        $summary | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath (Join-Path $out 'run_summary.json') -Encoding utf8
        foreach ($line in $warnLines) { Write-Host $line }
        Write-Host "Gate audit written (warn-only): overall=$overall G1=$g1Status G2=$g2Status G3=$g3Status G4=$g4Status Item5=$item5Status Parity=$parityStatus"
    } catch {
        Write-Host ("GATE_WARN: audit could not complete: " + $_.Exception.Message + "; continuing (warn-only)")
    }
}

# Write-access preflight, before the first write of the run. The run writes everything into the results folder,
# and the build's own folder in the kit (runner.json, the play scripts) is read and rewritten around it. A folder
# that is read-only or owned by another account (for example Administrators after an elevated Setup), or a full or
# read-only drive, would make those writes fail halfway through the passes. Probe each one with a small temporary
# file: create it, then remove it. A leaf that does not exist yet (results\<name>, builds\<build>) is checked on the
# deepest folder that does exist, because that is the one the leaf gets created in.
function Test-KitFolderWritable([string]$Path) {
    $dir = $Path
    while ($dir) {
        if (Test-Path -LiteralPath $dir -PathType Container) { break }
        $parent = Split-Path -Parent $dir
        if (-not $parent -or $parent -eq $dir) { $dir = $null; break }
        $dir = $parent
    }
    if (-not $dir) { return [pscustomobject]@{ Ok = $false; Probed = $Path } }
    $probe = Join-Path $dir ("write_probe_{0}.tmp" -f [guid]::NewGuid().ToString('N'))
    $ok = $false
    try { Set-Content -LiteralPath $probe -Value 'probe' -ErrorAction Stop; $ok = $true }
    catch { $ok = $false }
    finally { Remove-Item -LiteralPath $probe -Force -ErrorAction SilentlyContinue }
    [pscustomobject]@{ Ok = $ok; Probed = $dir }
}
$buildDir = Join-Path $Kit "builds\$build"   # runner.json and this build's play scripts live here in the kit
$writeChecks = @(
    [ordered]@{ what = 'the results folder'; wanted = $out; probe = (Test-KitFolderWritable $out) },
    [ordered]@{ what = "the build's folder in the kit"; wanted = $buildDir; probe = (Test-KitFolderWritable $buildDir) }
)
foreach ($c in ($writeChecks | Where-Object { -not $_.probe.Ok })) {
    Write-Host ''
    Write-Host "STOP: the bench cannot write to $($c.probe.Probed) (needed for $($c.what): $($c.wanted))." -ForegroundColor Red
    Write-Host 'Every pass writes screenshots, frame times and metadata there, so a blocked folder means the run fails' -ForegroundColor Red
    Write-Host 'halfway and the results are lost. The folder may be marked read-only or owned by another account (for' -ForegroundColor Red
    Write-Host 'example Administrators). Either move the kit to a folder your Windows account owns, or run the bench with' -ForegroundColor Red
    Write-Host 'an account that has write permission there, then start it again.' -ForegroundColor Red
    exit 1
}
New-Item -ItemType Directory -Force $out | Out-Null
$script:runStartedUtc = [DateTime]::UtcNow.ToString('o')
if ($Play -like '*_watch.ps1') { & $Play -Out $out; "$(Get-Date -Format HH:mm:ss) TEST DONE: $out"; return }
function Invoke-BenchAttempt {
"$(Get-Date -Format HH:mm:ss) START $Name (fair test: $Console console settings at 60 fps, shortcuts off; settings names $($prefixes -join ', '); ray tracing switch $Rt)"
if ($WipeShaderCache) { "$(Get-Date -Format HH:mm:ss) wiping shader caches (-WipeShaderCache)"; Clear-ShaderCaches }
if (-not $script:failFast) { Pre }
if (-not $script:failFast) { Pass $srcPro 'prologue-warm' 180 60 }
if (-not $script:failFast) { Assert-Frames 'prologue-warm' $out }
if (-not $script:failFast) { Pass $srcOw 'openworld-warm' 180 60 }
if (-not $script:failFast) { Pre }
if (-not $script:failFast) { Pass $srcPro 'prologue' 300 10 }
if (-not $script:failFast) { Assert-Frames 'prologue' $out }
if (-not $script:failFast) { Pass $srcOw 'openworld' 300 10 }
if (-not $script:failFast) { Pre }
if (-not $script:failFast) { Pass $srcOw 'openworld-rtoff' 300 30 -Low }
if (-not $script:failFast) { Pass $srcCity 'city' 300 10 }

# Picture detail and the fair check.
& (Join-Path $Kit 'fair\shot_stats.ps1') -Run $out
Write-FairCheck $out $Console $restores $script:own
if ($script:oom) { [ordered]@{ console = $Console; watchdog = $script:oom } | ConvertTo-Json | Set-Content "$out\OUT-OF-MEMORY.json" -Encoding ascii }
# The website's parts: frame times and memory from the open-world run, ray tracing console vs lowest.
$j = { param($t) Get-Content "$out\$t.json" -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json }
$main = & $j 'openworld'; $off = & $j 'openworld-rtoff'
$site = [ordered]@{
    consoleProfile = $Console; standard = 'fair test: console settings at 60 fps, shortcuts off'
    frameTime = [ordered]@{ source = $main.frame_time_source; totalFrames = $main.total_frames; medianMs = $main.median_ms; p90Ms = $main.p90_ms
        p95Ms = $main.p95_ms; p99Ms = $main.p99_ms; over50Ms = $main.over50_ms; over100Ms = $main.over100_ms; longestMs = $main.longest_ms }
    memory = [ordered]@{ peakVramMb = $main.vram_peak_mb; avgVramMb = $main.vram_avg_mb; budgetVramMb = $main.vram_total_mb
        peakRamMb = $main.ram_ws_peak_mb; avgRamMb = $main.ram_ws_avg_mb; privateRamMb = $main.ram_private_peak_mb
        commitPeakMb = $main.system_commit_peak_mb; minFreeRamMb = $main.free_ram_min_mb }
    rayTracing = [ordered]@{ mode = "console settings vs lowest ($Rt)"; onFps = $main.avg_fps; offFps = $off.avg_fps
        onMedianMs = $main.median_ms; offMedianMs = $off.median_ms; onP99Ms = $main.p99_ms; offP99Ms = $off.p99_ms
        onVramMb = $main.vram_peak_mb; offVramMb = $off.vram_peak_mb }
}
$vr = @{}; Import-Csv "$out\openworld.vram.csv" -ErrorAction SilentlyContinue | Where-Object { [int]$_.used_mb -ge 0 } | ForEach-Object { $vr[[int]$_.t] = [int]$_.used_mb }
$rm = @{}; Import-Csv "$out\openworld.mem.csv" -ErrorAction SilentlyContinue | ForEach-Object { $rm[[int]$_.t] = [int]$_.game_ws_mb }
$site.memoryTimeline = [ordered]@{
    subtitle = 'Video memory and the game''s RAM (working set) every 5 s of the open-world run.'
    budgetGb = if ($main.vram_total_mb -gt 0) { [math]::Round($main.vram_total_mb / 1024, 1) } else { $null }
    points = @(($vr.Keys + $rm.Keys) | Sort-Object -Unique | ForEach-Object {
        $p = [ordered]@{ label = '{0}:{1:D2}' -f [math]::Floor($_ / 60), ($_ % 60) }
        if ($vr.ContainsKey($_)) { $p.vramGb = [math]::Round($vr[$_] / 1024, 2) }
        if ($rm.ContainsKey($_)) { $p.ramGb = [math]::Round($rm[$_] / 1024, 2) }
        $p })
}
$site | ConvertTo-Json -Depth 5 | Set-Content "$out\site.json" -Encoding ascii
Write-WarnOnlyAudit
foreach ($t in 'prologue', 'openworld') { & (Join-Path $PSScriptRoot 'sheet.ps1') -Dir "$out\shots_$t" -Out "$out\sheet_$t.png" }
'prologue', 'openworld', 'openworld-rtoff', 'city' | ForEach-Object { $r = & $j $_
    if ($r) { "$_ rt=$($r.ray_tracing) world=$($r.reached_world) avg=$($r.avg_fps) max=$($r.max_fps) freezes=$($r.freezes) crashed=$($r.crashed) p99=$($r.p99_ms) ms frames=$($r.frame_time_source) vram=$($r.vram_peak_mb) MB" } }

"$(Get-Date -Format HH:mm:ss) TEST DONE: $out"
}
$script:heapRetryUsed = $false
$script:initialExitCode = $null
$attempt = 0
$attemptHeap = $NvidiaHeapMb
$heapPreapplied = $false
try {
    while ($attempt -lt 2) {
        $attempt++
        Reset-BenchAttemptState
        if (-not $heapPreapplied) { Enable-NvidiaHeapOverride -HeapMb $attemptHeap }
        $heapPreapplied = $false
        $attemptExitCode = 0
        $attemptError = $null
        try {
            Invoke-BenchAttempt
        } catch {
            $attemptError = $_
            $attemptExitCode = if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) { [int]$LASTEXITCODE } else { 1 }
        }
        if (-not $attemptError) { break }
        if ($script:heapRetryUsed -or $NvidiaHeapMb -ge 2048 -or -not (Test-NvidiaHeapRetryAvailable)) { throw $attemptError }
        # Strictly one auto-retry per build: apply 2048 MB before rerunning, and only rerun if it took effect.
        Enable-NvidiaHeapOverride -HeapMb 2048
        if ($script:nvidiaHeapAppliedMb -ne 2048) {
            Write-Warning "NVIDIA shader heap auto-retry skipped: heap_2048.nip could not be applied."
            throw $attemptError
        }
        $script:heapRetryUsed = $true
        $script:initialExitCode = $attemptExitCode
        Write-Warning "Build run failed (exit $attemptExitCode); retrying this build once with a 2048 MB heap (NVIDIA shader heap override; initial -NvidiaHeapMb $NvidiaHeapMb)."
        $attemptHeap = 2048
        $heapPreapplied = $true
    }
} finally {
    Restore-NvidiaHeapDefault
}
