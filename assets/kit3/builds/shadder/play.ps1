# SHADDER v9.0 (github.com/shadder6/SHADDER, tag v9.0 + the kit's one-line patch, BUILDS.md), built from source; shadder.exe and the shared
# runtimes in <BuildsDir>\shadder-run. Save folder: the copy the bench passes in SHADDER_DATA_DIR; ray tracing comes
# from its settings.ini (larp-ini).
. (Join-Path $PSScriptRoot 'env.ps1')
$env:LARP_DATA_DIR = if ($env:SHADDER_DATA_DIR) { $env:SHADDER_DATA_DIR } else { Join-Path $BuildsDir 'data\minixs' }
New-Item -ItemType Directory -Force $logs, $env:LARP_CACHE_DIR, $env:LARP_DATA_DIR | Out-Null
Set-Location $here
$benchConsole = 'series-s'; . (Join-Path $Kit 'scripts\launch_env.ps1')
$p = Start-Process -FilePath "$here\shadder.exe" -ArgumentList 'run', "`"$GameExe`"", '--execute', '--console', $benchConsole, '--', '-skipToIIS' `
    -NoNewWindow -PassThru -RedirectStandardOutput "$logs\play.log" -RedirectStandardError "$logs\play.log.err"
$null = $p.Handle
$p.WaitForExit()
"exit $($p.ExitCode)"
