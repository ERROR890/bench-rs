# Generic shader preparation for a VIctory-family build, before the measured passes: its own `shaders` over the
# game folder, then `warm` (each only if its --help lists it). Without it, many forks build every pipeline at
# start, and the bench would give up waiting.
. (Join-Path $PSScriptRoot 'victory-env.ps1')
Set-Location $src
foreach ($c in @("$($info.prep)" -split ' ')) {
    if (-not $c) { continue }
    $t = Get-Date
    if ($c -eq 'shaders') { & $exe shaders (Get-BuildEnv GAME_DIR) *> "$logs\prep-shaders.log" }
    else { & $exe $c *> "$logs\prep-$c.log" }
    "$c exit $LASTEXITCODE in $([int]((Get-Date) - $t).TotalSeconds) s"
}
