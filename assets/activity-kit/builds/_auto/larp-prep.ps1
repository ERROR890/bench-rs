# Generic shader preparation for a larp-family build, before the measured passes: the build's own `preload`,
# `precompile` or `prepare-shaders` over the game folder (Setup saw which one its --help lists), into the bench cache.
. (Join-Path $PSScriptRoot 'larp-env.ps1')
if (-not "$($info.prep)") { 'no preparation command in this build'; return }
New-Item -ItemType Directory -Force (Get-BuildEnv CACHE_DIR), $logs | Out-Null
Set-Location $here
$t = Get-Date
# prepare-shaders (vodka and its forks) also makes the pipelines with --pipelines, as the site's vodka runs did.
$extra = @(if ($info.prep -eq 'prepare-shaders') { '--pipelines' })
$help = Invoke-HiddenProcess -FilePath $exe -Arguments @($info.prep, '--help') -TimeoutMs 30000
if ($help -and "$($help.StdOut)`n$($help.StdErr)" -match 'Usage:.*<[A-Z_]*EXE>') {
    # This command wants the game's exe, not its folder (rafx): it starts the game, makes the shaders and closes it.
    # So it needs the console, a save folder of its own (never yours) and a time limit.
    Set-BuildEnv DATA_DIR (Join-Path $BuildsDir "data\$BuildName-prep")
    New-Item -ItemType Directory -Force (Get-BuildEnv DATA_DIR) | Out-Null
    $benchConsole = if ($env:BENCH_PROFILE -in 'series-s', 'series-x') { $env:BENCH_PROFILE } else { 'series-s' }
    . (Join-Path $Kit 'scripts\launch_env.ps1')
    $options = @(if ("$($help.StdOut)`n$($help.StdErr)" -match '--console') { '--console', $benchConsole })
    $limit = 2400
    $p = Start-Process -FilePath $exe -ArgumentList (@($info.prep, "`"$GameExe`"") + $options) -NoNewWindow -PassThru `
        -RedirectStandardOutput "$logs\prep.log" -RedirectStandardError "$logs\prep.log.err"
    $null = $p.Handle
    if (-not $p.WaitForExit($limit * 1000)) {
        taskkill /PID $p.Id /T /F 2>&1 | Out-Null
        "$($info.prep) stopped after $limit s: the shaders are only partly prepared, so the first pass may stutter"
        return
    }
    $code = $p.ExitCode
} else {
    & $exe $info.prep (Split-Path -Parent $GameExe) @extra *> "$logs\prep.log"
    $code = $LASTEXITCODE
}
if ($code -ne 0) { "shader preparation failed, so the first pass may stutter: see prep.log and prep.log.err in $logs" }
"$($info.prep) exit $code in $([int]((Get-Date) - $t).TotalSeconds) s"
