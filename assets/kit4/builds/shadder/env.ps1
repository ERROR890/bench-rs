# Shared LARP_* switches for SHADDER bench runs: the bench standard for larp-family builds (console from the bench,
# 1920x1080, DLSS at 0.6667 scale = Quality, frame generation off, 8 subrender workers) and nothing else. The tuning
# SHADDER's own launcher sets for an 8 GB NVIDIA card (low video memory, memory saver, Reflex sleep and so on) stays
# out: no other build gets such a set. LARP_NVPROFILE=0: no NVIDIA driver profile is written (see BUILDS.md).
# Shaders: an empty shader-replace folder (the repository has none; they ship only in the release zip).
. (Join-Path $PSScriptRoot '..\..\config.ps1')
$here = Join-Path $BuildsDir 'shadder-run'
$callerAdapter = $env:LARP_D3D12_ADAPTER   # an adapter the caller picked explicitly survives the LARP_* wipe below
Get-ChildItem env:LARP_* | ForEach-Object { Remove-Item "env:$($_.Name)" }
$env:LARP_CACHE_DIR = Join-Path $BuildsDir 'cache\shadder'
$env:LARP_DLSS_PATH = "$here\dlss"
$env:LARP_FSR_PATH = "$here\fsr"
$env:LARP_STREAMLINE_DIR = "$here\streamline"
$env:LARP_SDL_PATH = $here
$env:LARP_MNK_BINDINGS = Join-Path $Kit 'builds\bindings.ini'
$env:LARP_FRAME_RATE = '60'
$env:LARP_RESOLUTION = '1920x1080'
$env:LARP_UPSCALER = 'dlss'
$env:LARP_UPSCALER_SCALE = '0.6667'
$env:LARP_FRAME_GENERATION = '0'
$env:LARP_SUBRENDER_WORKERS = '8'
$env:LARP_OWNED = '9PN4LLBR8RCH,9PLVSSH8849X'
$env:LARP_NVPROFILE = '0'
if ($callerAdapter) { $env:LARP_D3D12_ADAPTER = $callerAdapter }
$env:LARP_MFG_UNLOCKER = '0'
$logs = Join-Path $Kit 'gamelogs\shadder'
