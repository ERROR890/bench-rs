# actiVIty bench kit: the friendly front of the bench. Double-click "2 - Run bench.cmd" to run this.
# Checks that Setup is done, asks for your run code, reminds you what to close, then runs Start-Bench.ps1.
$Kit = Split-Path -Parent $PSScriptRoot
. (Join-Path $Kit 'config.ps1')
function Read-Line([string]$p) { $r = Read-Host $p; if ($null -eq $r) { '' } else { "$r" } }
function Ok([string]$t) { Write-Host "   OK  $t" -ForegroundColor Green }
function Warn([string]$t) { Write-Host "   !!  $t" -ForegroundColor Yellow }
function Stop-Here([string]$t) { Write-Host ''; Write-Host "   XX  $t" -ForegroundColor Red; Write-Host ''; exit 1 }

Write-Host ''
Write-Host '  actiVIty bench kit - Run the bench' -ForegroundColor White
Write-Host ''

# Setup done?
if (-not ($GameExe -and (Test-Path $GameExe))) { Stop-Here 'Setup is not done yet: double-click "1 - Setup.cmd" first.' }
$names = @(Get-Content (Join-Path $Kit 'queue.txt') | Where-Object { $_ -and -not $_.StartsWith('#') } | ForEach-Object { ($_ -split '\|')[0] })
if (-not $names.Count) { Stop-Here 'No builds are set up yet: double-click "1 - Setup.cmd" first.' }
foreach ($n in $names) {
    $bi = Join-Path $BuildsDir "build-info\$n.json"
    if (-not (Test-Path $bi)) { Stop-Here "$n isn't set up yet: double-click ""1 - Setup.cmd"" first (it continues where it stopped)." }
}
Ok "Builds to bench: $($names -join ', ') (each on Series S and Series X)"

# Frame times need administrator rights.
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($admin) { Ok 'Running as administrator: frame times will be recorded' }
else { Warn 'Not running as administrator: frame times will NOT be recorded. Close this and answer Yes when Windows asks.' }
if (-not (Test-Path $BenchPresentMon)) { Warn 'PresentMon is missing: run "1 - Setup.cmd" again to get it.' }

# Laptop on battery?
$bat = Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1
if ($bat -and $bat.BatteryStatus -eq 1) { Warn 'This laptop is on battery. Plug in the charger: on battery it runs much slower and the results are wrong.' }

# A stopped bench from before?
$doneFile = Join-Path $Kit 'results\done.txt'
$resume = $false
if ((Test-Path $doneFile) -and @(Get-Content $doneFile | Where-Object { $_ }).Count) {
    Write-Host ''
    Write-Host "   There are results from an earlier bench: $(@(Get-Content $doneFile | Where-Object { $_ }) -join ', ')."
    while ($true) {
        $a = (Read-Line '   C = continue that bench (same run code), N = start a new bench (the old results are moved to old-results)').Trim().ToUpper()
        if ($a -eq 'C') { $resume = $true; break }
        if ($a -eq 'N') {
            $old = Join-Path $Kit ("old-results\" + (Get-Date -Format 'yyyy-MM-dd_HH-mm'))
            New-Item -ItemType Directory -Force $old | Out-Null
            foreach ($d in 'results', 'zips', 'gamelogs') { if (Test-Path (Join-Path $Kit $d)) { Move-Item (Join-Path $Kit $d) (Join-Path $old $d) } }
            Ok "Old results moved to $old"
            break
        }
    }
}
$stop = Join-Path $Kit 'STOP'
if (Test-Path $stop) { Remove-Item $stop -Force }

# Run code.
Write-Host ''
$code = ''
if ($resume) {
    $ri = Join-Path $Kit 'results\run-info.json'
    if (Test-Path $ri) { $code = (Get-Content $ri -Raw | ConvertFrom-Json).code }
    # A placeholder saved by an earlier run is not a code: ask again (12 Dec: AV-XXXX-XXXX carried over run after run).
    if ($code -in 'AV-XXXX-XXXX', 'AV-7K3Q-9M2P') { $code = '' }
}
if (-not $code) {
    Write-Host '   Type the run code the actiVIty team gave you. It looks like AV-7K3Q-9M2P.'
    Write-Host '   (No code yet? Ask for one first: results without a code cannot go on the site.)'
    while ($true) {
        $code = (Read-Line '   Run code').Trim().ToUpper()
        if ($code -in 'AV-XXXX-XXXX', 'AV-7K3Q-9M2P') { Warn 'That is the example, not your code. Type the code the actiVIty team gave you.'; continue }
        if ($code -match '^AV-[A-Z0-9]{4}-[A-Z0-9]{4}$') { break }
        if (-not $code) { Warn 'Without a code the bench still runs, but the results cannot go on the site.'; break }
        Warn 'That does not look like AV-XXXX-XXXX. Try again.'
    }
}
if ($code) { Ok "Run code $code" }

$hours = [math]::Max(1, [math]::Round($names.Count * 2 * 55 / 60))
Write-Host ''
Write-Host '   Before you press Enter:' -ForegroundColor White
Write-Host '    - Close Discord, browsers, game launchers and anything else that uses the graphics card.'
Write-Host '    - Turn off frame rate limiters and frame generators: NVIDIA Smooth Motion, RTSS, the "Max Frame Rate"'
Write-Host '      in the NVIDIA Control Panel, AMD Fluid Motion Frames.'
Write-Host '    - Laptop: plug in the charger.'
Write-Host ''
Write-Host "   The bench takes about $hours hours. DON'T USE THE PC while it runs: it presses keys in the game and" -ForegroundColor Yellow
Write-Host '   takes screenshots, so anything you do ends up in the results. Running it overnight is easiest.' -ForegroundColor Yellow
Write-Host '   To stop early: double-click "3 - Stop after this run.cmd" (it ends after the current run).'
Write-Host ''
Read-Host '   Press Enter to start (or close this window to cancel)' | Out-Null
for ($i = 10; $i -gt 0; $i--) { Write-Host "`r   Starting in $i s ...  " -NoNewline; Start-Sleep -Seconds 1 }
Write-Host ''

& (Join-Path $Kit 'Start-Bench.ps1') -Code $code

$zips = Join-Path $Kit 'zips'
Write-Host ''
if (Test-Path $stop) {
    Write-Host '   The bench stopped because of the STOP file. Double-click "2 - Run bench.cmd" again later and choose C to continue.' -ForegroundColor Yellow
} else {
    Write-Host '   The bench is finished.' -ForegroundColor Green
    Write-Host "   Send every zip in $zips to the actiVIty team, exactly as they are, with a short message about"
    Write-Host '   anything odd you saw (flicker, broken textures, crashes). README.md, Step 4.'
    if (Test-Path $zips) { Start-Process explorer.exe $zips }
}
