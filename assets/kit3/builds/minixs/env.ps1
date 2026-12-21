# Shared LARP_* switches for MiniXS bench runs: the bench standard for larp-family builds (console from the bench,
# 1920x1080, DLSS at 0.6667 scale = Quality, frame generation off, 8 subrender workers). Its replacement shaders are
# compiled into MiniXS.exe. MiniXS writes no NVIDIA driver profile unless you run its nv-profile command (don't).
. (Join-Path $PSScriptRoot '..\..\config.ps1')
$here = Join-Path $BuildsDir 'minixs-run'
Get-ChildItem env:LARP_* | ForEach-Object { Remove-Item "env:$($_.Name)" }
$env:LARP_CACHE_DIR = Join-Path $BuildsDir 'cache\minixs'
$env:LARP_FRAME_RATE = '60'
$env:LARP_RESOLUTION = '1920x1080'
$env:LARP_DLSS_PATH = "$here\dlss"
$env:LARP_FSR_PATH = "$here\fsr"
$env:LARP_STREAMLINE_DIR = "$here\streamline"
$env:LARP_SDL_PATH = $here
$env:LARP_UPSCALER = 'dlss'
$env:LARP_UPSCALER_SCALE = '0.6667'
$env:LARP_FRAME_GENERATION = '0'
$env:LARP_SUBRENDER_WORKERS = '8'
$env:LARP_OWNED = '9PN4LLBR8RCH,9PLVSSH8849X'
$env:LARP_MNK_BINDINGS = Join-Path $Kit 'builds\bindings.ini'
$logs = Join-Path $Kit 'gamelogs\minixs'
