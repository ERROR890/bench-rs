# Generic bench settings for a VIctory-family build (the bench standard: 1920x1080, DLSS Quality, frame generation
# off, windowed). A fork ignores the variables it doesn't know. VICTORY_HOME is the bench's own folder, so the
# fork's settings file from your own play is never used or changed. Dot-sourced by builds\<name>\play.ps1 and
# prep.ps1 (made by Setup), which set $BuildName first.
. (Join-Path $PSScriptRoot '..\..\config.ps1')
$info = Get-Content (Join-Path $BuildsDir "build-info\$BuildName.json") -Raw | ConvertFrom-Json
$src = Join-Path $BuildsDir "$BuildName-src"
$exe = Join-Path $src $info.exe
# The build's settings names: VICTORY_*, or a renamed fork's own, from Setup's build-info.
$pfx = if ("$($info.envPrefix)") { "$($info.envPrefix)" } else { 'VICTORY' }
function Set-BuildEnv([string]$n, [string]$v) { Set-Item "env:$($pfx)_$n" $v }
function Get-BuildEnv([string]$n) { (Get-Item "env:$($pfx)_$n" -ErrorAction SilentlyContinue).Value }
Get-ChildItem "env:$($pfx)_*" | ForEach-Object { Remove-Item "env:$($_.Name)" }
Set-BuildEnv HOME (Join-Path $BuildsDir "home\$BuildName")
Set-BuildEnv CACHE_DIR (Join-Path $BuildsDir "cache\$BuildName")
Set-BuildEnv GAME_DIR (Split-Path -Parent $GameExe)
Set-BuildEnv RESOLUTION ('1920x1080')
Set-BuildEnv DISPLAY ('windowed')
Set-BuildEnv DLSS ('1')
Set-BuildEnv DLSS_MODE ('quality')
Set-BuildEnv FRAMEGEN ('0')
Set-BuildEnv STREAMLINE_DIR (Join-Path $Runtimes 'streamline-full')
# AMD's FSR files. On Series S the game's own upscaler is FSR 4 in console-only GPU code, which ReVIve runs
# through these; without them the picture stays black.
Set-BuildEnv FIDELITYFX_DIR (Join-Path $Runtimes 'fsr')
Set-BuildEnv PRELOAD_SCREEN ('0')
# ReVIve's window title has no fps and draws unless asked, and the bench reads both from there: without them it
# never presses a key or starts measuring.
$env:LARP_CAPTION_DIAG = '1'
# The console adds a second texture LOD bias, where the game puts its upscaler's. ReVIve leaves it out unless
# asked, so its textures are softer than the console's.
$env:LARP_SECOND_BIAS = '1'
$logs = Join-Path $Kit "gamelogs\$BuildName"
New-Item -ItemType Directory -Force (Get-BuildEnv HOME), (Get-BuildEnv CACHE_DIR), $logs | Out-Null
