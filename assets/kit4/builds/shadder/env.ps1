# Shared LARP_* switches for SHADDER bench runs: the bench standard for larp-family builds (console from the bench,
# 1920x1080, DLSS at 0.6667 scale = Quality, frame generation off, 8 subrender workers) plus the tuning SHADDER's own
# launcher (shadder-launcher\Program.cs) sets for an 8 GB NVIDIA card. LARP_RAY_TRACING=full keeps the title's RT
# settings as the bench writes them (larp-ini). LARP_NVPROFILE=0: no NVIDIA driver profile is written (see BUILDS.md).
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
# No adapter picked by the caller: 'NVIDIA' when the PC has an NVIDIA card (SHADDER's tuning is for one; on a laptop
# it also passes over the integrated GPU). Without one (AMD, Intel) it stays unset: 'NVIDIA' would name no adapter,
# and unset, larp makes its own choice, the high-performance (discrete) card rather than an integrated GPU.
if ($callerAdapter) { $env:LARP_D3D12_ADAPTER = $callerAdapter }
elseif (@(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Where-Object { $_.Name -match 'NVIDIA' }).Count) { $env:LARP_D3D12_ADAPTER = 'NVIDIA' }
$env:LARP_DLSS_PRESET = 'K'
$env:LARP_SHARPEN_MODE = 'cas'
$env:LARP_LUMASHARPEN = '0'
$env:LARP_RAY_TRACING = 'full'
$env:LARP_EVEN_PACING = '1'
$env:LARP_MEMORY_SAVER = '1'
$env:LARP_SCOPED_COPY_BARRIER = '1'
$env:LARP_BATCH_TRANSITIONS = '1'
$env:LARP_BIND_FAST = '1'
$env:LARP_DSTORAGE_ORDER = 'oldest'
$env:LARP_DSTORAGE_STAGING_MB = '48'
$env:LARP_PIPELINE_WAIT_MS = '8'
$env:LARP_WC_KEEP = '1'
$env:LARP_WC_KEEP_MB = '64'
$env:LARP_HEAP_AHEAD = '1'
$env:LARP_RESIDENCY_PRIORITY = '0'
$env:LARP_WATER_CLEAR = '0'
$env:LARP_AUDIO_BUFFER_MS = '160'
$env:LARP_XMA_HOLD_MS = '120'
$env:LARP_AUDIO_DEVICE_MS = '80'
$env:LARP_RT_POSITIONS_MB = '256'
$env:LARP_RT_FAST_TRACE = '0'
$env:LARP_WARM = 'used'
$env:LARP_LOW_VRAM = '1'
$env:LARP_COPY_SLABS_CARD_MB = '320'
$env:LARP_MFG_UNLOCKER = '0'
$env:LARP_REFLEX_SLEEP = 'skip'
$logs = Join-Path $Kit 'gamelogs\shadder'
