# Offline shader translation for SHADDER (its own `precompile`), into the bench cache. Runs before the measured passes.
. (Join-Path $PSScriptRoot 'env.ps1')
New-Item -ItemType Directory -Force $env:LARP_CACHE_DIR, $logs | Out-Null
Set-Location $here
$t = Get-Date
& "$here\shadder.exe" precompile (Split-Path -Parent $GameExe) *> "$logs\prep.log"
"precompile exit $LASTEXITCODE in $([int]((Get-Date) - $t).TotalSeconds) s"
