# VIcious prepare step, run by the bench before the passes: the author's own preparation (Invoke-VPrepare in
# scripts\vicious-options.ps1): `victory.exe shaders <game dir>`, then `victory.exe warm`. Without it VIcious
# builds every missing pipeline before each start (tens of thousands on the first runs, 10+ minutes), and the
# bench gives up waiting. The first time it takes long; later runs only build what is new.
. (Join-Path $PSScriptRoot '..\..\config.ps1')
$src = Join-Path $BuildsDir 'vicious-src'
$env:VICTORY_CACHE_DIR = Join-Path $BuildsDir 'cache\vicious'
$env:VICTORY_GAME_DIR = Split-Path -Parent $GameExe
$logs = Join-Path $Kit 'gamelogs\vicious'
New-Item -ItemType Directory -Force $env:VICTORY_CACHE_DIR, $logs | Out-Null
Set-Location $src
$exe = Join-Path $src 'target\release\victory.exe'
$t = Get-Date
& $exe shaders $env:VICTORY_GAME_DIR *> "$logs\prep-shaders.log"
"shaders exit $LASTEXITCODE in $([int]((Get-Date) - $t).TotalSeconds) s"
$t = Get-Date
& $exe warm *> "$logs\prep-warm.log"
"warm exit $LASTEXITCODE in $([int]((Get-Date) - $t).TotalSeconds) s"
