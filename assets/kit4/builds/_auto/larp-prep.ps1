# Generic shader preparation for a larp-family build, before the measured passes: the build's own `preload`,
# `precompile` or `prepare-shaders` over the game folder (Setup saw which one its --help lists), into the bench cache.
. (Join-Path $PSScriptRoot 'larp-env.ps1')
if (-not "$($info.prep)") { 'no preparation command in this build'; return }
New-Item -ItemType Directory -Force (Get-BuildEnv CACHE_DIR), $logs | Out-Null
Set-Location $here
$t = Get-Date
# prepare-shaders (vodka and its forks) also makes the pipelines with --pipelines, as the site's vodka runs did.
$extra = @(if ($info.prep -eq 'prepare-shaders') { '--pipelines' })
& $exe $info.prep (Split-Path -Parent $GameExe) @extra *> "$logs\prep.log"
"$($info.prep) exit $LASTEXITCODE in $([int]((Get-Date) - $t).TotalSeconds) s"
