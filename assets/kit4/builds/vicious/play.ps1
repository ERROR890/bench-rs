# VIcious Cycle v1.0 (github.com/BvtterFvcker/VIcious-Cycle, tag v1.0), built from source in <BuildsDir>\vicious-src.
# Runs the author's own play script (scripts\play-3070-launcher.ps1) with -NoAsk and the options in
# vicious-src\settings.txt (the kit writes them: DLSS balanced, the author's default; frame generation off;
# ScriptHook and trainer off). Ray tracing: the bench's VICIOUS_RT=1 adds -RayTracing, 0 leaves it off.
. (Join-Path $PSScriptRoot '..\..\config.ps1')
$src = Join-Path $BuildsDir 'vicious-src'
Set-Content (Join-Path $src 'settings.txt') -Value 'dlss = balanced', 'framegen = off', 'scripthook = off', 'trainer = off' -Encoding utf8
$benchConsole = 'series-s'; . (Join-Path $Kit 'scripts\launch_env.ps1')
$env:VICTORY_CACHE_DIR = Join-Path $BuildsDir 'cache\vicious'
if (-not $env:VICTORY_DATA_DIR) { $env:VICTORY_DATA_DIR = Join-Path $BuildsDir 'data\vicious' }
New-Item -ItemType Directory -Force $env:VICTORY_CACHE_DIR, $env:VICTORY_DATA_DIR | Out-Null
$a = @{ Game = $GameExe; Console = $benchConsole; NoAsk = $true; Dlss = 'on' }
if ($env:VICIOUS_RT -eq '1') { $a.RayTracing = $true }
Set-Location $src
& (Join-Path $src 'scripts\play-3070-launcher.ps1') @a
