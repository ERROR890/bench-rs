# Generic launcher for a VIctory-family build: `victory.exe run <game> --console <console> --execute`, the way the
# actiVIty site ran OceanDrive. Save folder: the copy the bench passes in BENCH_DATA_DIR.
. (Join-Path $PSScriptRoot 'victory-env.ps1')
Set-BuildEnv DATA_DIR $(if ($env:BENCH_DATA_DIR) { $env:BENCH_DATA_DIR } else { Join-Path $BuildsDir "data\$BuildName" })
New-Item -ItemType Directory -Force (Get-BuildEnv DATA_DIR) | Out-Null
$benchConsole = 'series-s'; . (Join-Path $Kit 'scripts\launch_env.ps1')
Set-Location $src
& $exe run $GameExe --console $benchConsole --execute *> "$logs\play.log"
"exit $LASTEXITCODE"
