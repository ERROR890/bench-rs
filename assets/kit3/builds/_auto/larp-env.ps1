# Generic bench settings for a larp-family build (the bench standard: console from the bench, 1920x1080, DLSS at
# 0.6667 scale = Quality, frame generation off, 8 subrender workers, no NVIDIA driver profile). Dot-sourced by
# builds\<name>\play.ps1 and prep.ps1 (made by Setup), which set $BuildName first.
. (Join-Path $PSScriptRoot '..\..\config.ps1')
$info = Get-Content (Join-Path $BuildsDir "build-info\$BuildName.json") -Raw | ConvertFrom-Json
$here = Join-Path $BuildsDir "$BuildName-run"
$exe = Join-Path $here $info.runExe
# The build's settings names: LARP_*, or a renamed fork's own (clancy-larp: CLANCY_*), from Setup's build-info.
$pfx = if ("$($info.envPrefix)") { "$($info.envPrefix)" } else { 'LARP' }
function Set-BuildEnv([string]$n, [string]$v) { Set-Item "env:$($pfx)_$n" $v }
function Get-BuildEnv([string]$n) { (Get-Item "env:$($pfx)_$n" -ErrorAction SilentlyContinue).Value }
Get-ChildItem "env:$($pfx)_*" | ForEach-Object { Remove-Item "env:$($_.Name)" }
Set-BuildEnv CACHE_DIR (Join-Path $BuildsDir "cache\$BuildName")
Set-BuildEnv FRAME_RATE ('60')
Set-BuildEnv RESOLUTION ('1920x1080')
Set-BuildEnv DLSS_PATH ("$here\dlss")
Set-BuildEnv FSR_PATH ("$here\fsr")
Set-BuildEnv STREAMLINE_DIR ("$here\streamline")
Set-BuildEnv SDL_PATH ($here)
Set-BuildEnv UPSCALER ('dlss')
Set-BuildEnv UPSCALER_SCALE ('0.6667')
Set-BuildEnv FRAME_GENERATION ('0')
Set-BuildEnv SUBRENDER_WORKERS ('8')
Set-BuildEnv NVPROFILE ('0')
Set-BuildEnv OWNED ('9PN4LLBR8RCH,9PLVSSH8849X')
Set-BuildEnv MNK_BINDINGS (Join-Path $Kit 'builds\bindings.ini')
if ($pfx -ne 'LARP') {
    # A renamed fork: as its hand-made launcher did for clancy (12 Dec): keyboard and mouse, no mods, its frame-generation
    # unlocker off. (Left out for larp builds, which already ran without them.)
    Set-BuildEnv CONTROLS 'mnk'; Set-BuildEnv NO_MODS '1'; Set-BuildEnv MFG_UNLOCKER '0'
}
$logs = Join-Path $Kit "gamelogs\$BuildName"
