# Generic launcher for a larp-family build: `<exe> run <game> --execute --console <console> -- -skipToIIS`, the way
# the actiVIty site runs every larp build. Save folder: the copy the bench passes in BENCH_DATA_DIR.
. (Join-Path $PSScriptRoot 'larp-env.ps1')
Set-BuildEnv DATA_DIR $(if ($env:BENCH_DATA_DIR) { $env:BENCH_DATA_DIR } else { Join-Path $BuildsDir "data\$BuildName" })
New-Item -ItemType Directory -Force $logs, (Get-BuildEnv CACHE_DIR), (Get-BuildEnv DATA_DIR) | Out-Null
Set-Location $here
$benchConsole = 'series-s'; . (Join-Path $Kit 'scripts\launch_env.ps1')
$p = Start-Process -FilePath $exe -ArgumentList 'run', "`"$GameExe`"", '--execute', '--console', $benchConsole, '--', '-skipToIIS' `
    -NoNewWindow -PassThru -RedirectStandardOutput "$logs\play.log" -RedirectStandardError "$logs\play.log.err"
$null = $p.Handle
$p.WaitForExit()
"exit $($p.ExitCode)"
