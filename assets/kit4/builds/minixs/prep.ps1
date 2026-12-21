# Offline shader translation for MiniXS (its own `preload`), into the bench cache. Runs before the measured passes.
. (Join-Path $PSScriptRoot 'env.ps1')
New-Item -ItemType Directory -Force $env:LARP_CACHE_DIR, $logs | Out-Null
Set-Location $here
$t = Get-Date
& "$here\MiniXS.exe" preload (Split-Path -Parent $GameExe) *> "$logs\prep.log"
"preload exit $LASTEXITCODE in $([int]((Get-Date) - $t).TotalSeconds) s"
