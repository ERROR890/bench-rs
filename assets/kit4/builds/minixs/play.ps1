# MiniXS v2.1.1-rc.4 (github.com/Androtim/MiniXS, tag v2.1.1-rc.4), built from source; MiniXS.exe and the shared
# runtimes in <BuildsDir>\minixs-run. Save folder: the copy the bench passes in MINIXS_DATA_DIR; ray tracing comes
# from its settings.ini (larp-ini).
. (Join-Path $PSScriptRoot 'env.ps1')
$env:LARP_DATA_DIR = if ($env:MINIXS_DATA_DIR) { $env:MINIXS_DATA_DIR } else { Join-Path $BuildsDir 'data\minixs' }
New-Item -ItemType Directory -Force $logs, $env:LARP_CACHE_DIR, $env:LARP_DATA_DIR | Out-Null
Set-Location $here
$benchConsole = 'series-s'; . (Join-Path $Kit 'scripts\launch_env.ps1')
$p = Start-Process -FilePath "$here\MiniXS.exe" -ArgumentList 'run', "`"$GameExe`"", '--execute', '--console', $benchConsole, '--', '-skipToIIS' `
    -NoNewWindow -PassThru -RedirectStandardOutput "$logs\play.log" -RedirectStandardError "$logs\play.log.err"
$null = $p.Handle
$p.WaitForExit()
"exit $($p.ExitCode)"
