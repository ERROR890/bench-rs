# Packs one bench run into zips\<Name>.zip, under 20 MB: every result file (json, csv, the bench logs),
# the screenshots and contact sheets as JPEG, and the game's own logs written during the run (crash logs too).
# Left out: the save copies (data_*), which are the game's save files, not results, and crash artifacts
# (*.dmp, *.mdmp, *.etl, *.etl.tmp, *.evtx), which are huge and not a result.
# Screenshots are shrunk step by step (size, then quality) until the zip fits. If it still does not fit, a second
# tier drops large non-essential files and truncates the game logs harder. If even that fails, the partial zip is
# deleted and the pack fails loudly (it never ships a bloated zip).
param([Parameter(Mandatory)][string]$Name, [int]$LimitMB = 20)
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.IO.Compression.FileSystem
. (Join-Path $PSScriptRoot '..\config.ps1')
$o = $Kit
# The results root: Dora sends a user-owned folder (BENCH_RESULTS_DIR) when the kit's own
# results folder is write-denied (os error 5), so packing reads the run from there.
$resultsRoot = if ($env:BENCH_RESULTS_DIR) { $env:BENCH_RESULTS_DIR } else { "$o\results" }
$run = Join-Path $resultsRoot $Name
if (-not (Test-Path $run)) { "pack: no $run"; return }
$zips = "$o\zips"; New-Item -ItemType Directory -Force $zips | Out-Null
$zip = "$zips\$Name.zip"
$limit = $LimitMB * 1MB

# Result archives must never contain local account names or machine paths. Scrub text files and
# game logs before they are copied into the staging folder that becomes the zip.
$script:PackScrubTokens = @{}
function Add-PackScrubPath([string]$Path, [string]$Token) {
    if (-not $Path) { return }
    $p = $Path.TrimEnd('\', '/')
    if (-not $p) { return }
    foreach ($variant in @($p, $p.Replace('\', '/'), $p.Replace('\', '\\'))) {
        if ($variant -and -not $script:PackScrubTokens.ContainsKey($variant)) {
            $script:PackScrubTokens[$variant] = $Token
        }
    }
}
Add-PackScrubPath $env:LOCALAPPDATA '<LOCALAPPDATA>'
Add-PackScrubPath $env:APPDATA '<APPDATA>'
Add-PackScrubPath $env:TEMP '<TEMP>'
Add-PackScrubPath $env:USERPROFILE '<USERPROFILE>'
Add-PackScrubPath $o '<KIT>'
Add-PackScrubPath $BuildsDir '<BUILDS>'
$script:PackScrubPairs = @($script:PackScrubTokens.GetEnumerator() | Sort-Object { $_.Key.Length } -Descending)
function Remove-PackPii([string]$Text) {
    if ($null -eq $Text -or $Text.Length -eq 0) { return $Text }
    $out = $Text
    foreach ($pair in $script:PackScrubPairs) {
        $out = [System.Text.RegularExpressions.Regex]::Replace($out, [System.Text.RegularExpressions.Regex]::Escape($pair.Key), $pair.Value, [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
    }
    # Catch user-profile paths that were not one of the known roots above (plain, slash, or JSON-escaped).
    $out = [regex]::Replace($out, '(?i)[A-Za-z]:\\{1,4}Users\\{1,4}[^\\\s"''<>|:,]+', '<USERPROFILE>')
    $out = [regex]::Replace($out, '(?i)[A-Za-z]:/{1,4}Users/{1,4}[^/\s"''<>|:,]+', '<USERPROFILE>')
    # Bare account or machine names, in case a game log prints one outside a path.
    foreach ($ident in @($env:USERNAME, $env:COMPUTERNAME)) {
        if ($ident -and $ident.Length -ge 3) {
            $out = [regex]::Replace($out, '(?i)(?<![A-Za-z0-9_.-])' + [regex]::Escape($ident) + '(?![A-Za-z0-9_.-])', '<REDACTED>')
        }
    }
    return $out
}
function Read-PackText([string]$Source, [long]$Cap = 0) {
    $fs = $null
    try {
        $fs = [IO.File]::Open($Source, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
        if ($Cap -gt 0 -and $fs.Length -gt 2 * $Cap) {
            $head = New-Object byte[] $Cap
            [void]$fs.Read($head, 0, $Cap)
            [void]$fs.Seek(-$Cap, [IO.SeekOrigin]::End)
            $tail = New-Object byte[] $Cap
            [void]$fs.Read($tail, 0, $Cap)
            $enc = if ($head.Length -ge 2 -and $head[0] -eq 0xFF -and $head[1] -eq 0xFE) { [Text.Encoding]::Unicode }
                   elseif ($head.Length -ge 2 -and $head[0] -eq 0xFE -and $head[1] -eq 0xFF) { [Text.Encoding]::BigEndianUnicode }
                   else { [Text.Encoding]::UTF8 }
            $a = Remove-PackPii ($enc.GetString($head))
            $b = Remove-PackPii ($enc.GetString($tail))
            return $a + "`r`n[... middle of the log left out ...]`r`n" + $b
        }
    } finally {
        if ($fs) { $fs.Dispose() }
    }
    return Remove-PackPii ([IO.File]::ReadAllText($Source))
}
function Write-PackScrubbed([string]$Source, [string]$Dest, [long]$Cap = 0) {
    $clean = Read-PackText $Source $Cap
    [IO.File]::WriteAllText($Dest, $clean, (New-Object System.Text.UTF8Encoding($false)))
}
function Test-PackTextFile($File) {
    $ext = $File.Extension.ToLowerInvariant()
    if ($ext -in @('.json', '.csv', '.log', '.txt', '.xml', '.ini', '.md')) { return $true }
    return ($File.Name -like '*.frames.csv')
}

# Crash artifacts are never part of a result: a run can leave multi-GB dumps and ETW traces.
$crashExt = @('.dmp', '.mdmp', '.etl', '.evtx')
function Is-CrashArtifact($f) {
    $n = $f.Name.ToLowerInvariant()
    if ($n.EndsWith('.etl.tmp')) { return $true }
    return ($crashExt -contains $f.Extension.ToLowerInvariant())
}
# Files that must survive every tier: the summaries, frame times and logs.
function Is-Essential($f) {
    $ext = $f.Extension.ToLowerInvariant()
    return (($ext -in @('.json', '.csv', '.log')) -or ($f.Name -like '*.frames.csv'))
}
function Is-Image($f) { return (@('.png', '.jpg', '.jpeg') -contains $f.Extension.ToLowerInvariant()) }

$all = @(Get-ChildItem $run -Recurse -File | Where-Object { $_.FullName -notmatch '\\data_[^\\]+\\' })
$hasCrash = @($all | Where-Object { Is-CrashArtifact $_ }).Count -gt 0
# The run's time window: from its first file to its last, with a margin.
$from = ($all | Measure-Object LastWriteTime -Minimum).Minimum.AddMinutes(-5)
$to = ($all | Measure-Object LastWriteTime -Maximum).Maximum.AddMinutes(2)
# The queue's log of the run starts with it: from then on only (no margin, or the run before leaks in).
if (Test-Path "$resultsRoot\$Name.log") { $from = (Get-Item "$resultsRoot\$Name.log").CreationTime.AddSeconds(20) }
# Game logs written in that window, from the places the builds write them.
$logDirs = @("$o\gamelogs", "$env:LOCALAPPDATA\victory\logs") +
    @(Get-ChildItem $BuildsDir -Directory -ErrorAction SilentlyContinue | ForEach-Object { Join-Path $_.FullName 'runs' })
$gameLogs = @(foreach ($d in $logDirs) { if (Test-Path $d) { Get-ChildItem $d -Recurse -File -Include *.log, *.txt -ErrorAction SilentlyContinue |
    Where-Object { $_.LastWriteTime -ge $from -and $_.LastWriteTime -le $to -and $_.FullName -notlike "$run\*" -and $_.FullName -notmatch '\\data_' } } })

# Build one zip from a given file list; game logs longer than 2x the cap keep their first and last cap.
function Build([int]$maxW, [long]$quality, $fileList, [long]$logCap) {
    $tmp = "$env:TEMP\pack_$Name"; Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $tmp | Out-Null
    $jpeg = [Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object MimeType -eq 'image/jpeg'
    $ep = New-Object Drawing.Imaging.EncoderParameters 1; $ep.Param[0] = New-Object Drawing.Imaging.EncoderParameter ([Drawing.Imaging.Encoder]::Quality, $quality)
    foreach ($f in $fileList) {
        $rel = $f.FullName.Substring($run.Length + 1); $dst = Join-Path $tmp $rel
        New-Item -ItemType Directory -Force (Split-Path $dst) | Out-Null
        if ($f.Extension -eq '.png') {
            $img = $null; $bmp = $null
            try {
                $img = [Drawing.Image]::FromFile($f.FullName)
                # Contact sheets keep twice the width: they hold many small pictures.
                $lim = if ($f.Name -like 'sheet_*') { $maxW * 2 } else { $maxW }
                $w = [math]::Min($img.Width, $lim); $h = [int]($img.Height * $w / $img.Width)
                $bmp = New-Object Drawing.Bitmap $img, $w, $h
                $bmp.Save([IO.Path]::ChangeExtension($dst, '.jpg'), $jpeg, $ep)
            } catch { Write-Host "  pack: $rel skipped ($($_.Exception.Message))" } finally { if ($bmp) { $bmp.Dispose() }; if ($img) { $img.Dispose() } }
        } elseif (Test-PackTextFile $f) { Write-PackScrubbed $f.FullName $dst }
        else { Copy-Item $f.FullName $dst }
    }
    if (Test-Path "$resultsRoot\$Name.log") { Write-PackScrubbed "$resultsRoot\$Name.log" "$tmp\queue-run.log" }
    if (Test-Path "$resultsRoot\pc-info.json") { Write-PackScrubbed "$resultsRoot\pc-info.json" "$tmp\pc-info.json" }
    if (Test-Path "$resultsRoot\run-info.json") { Write-PackScrubbed "$resultsRoot\run-info.json" "$tmp\run-info.json" }
    # Which build this was: its source, version and commit, and how the kit ran it (Setup writes it).
    $bi = Join-Path $BuildsDir ("build-info\" + ($Name -replace '-(ss|sx)(-[^-]+)?$', '') + ".json")
    if (Test-Path $bi) { Write-PackScrubbed $bi "$tmp\build-info.json" }
    if ($gameLogs.Count) {
        New-Item -ItemType Directory -Force "$tmp\game-logs" | Out-Null
        foreach ($l in $gameLogs) {
            $dst = "$tmp\game-logs\$($l.Directory.Name)_$($l.Name)"
            # A long log keeps its first and last $logCap bytes (scrubbed before writing).
            Write-PackScrubbed $l.FullName $dst $logCap
        }
    }
    Remove-Item $zip -Force -ErrorAction SilentlyContinue
    [IO.Compression.ZipFile]::CreateFromDirectory($tmp, $zip, [IO.Compression.CompressionLevel]::Optimal, $false)
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    (Get-Item $zip).Length
}

$steps = @(@(1600, 80), @(1280, 75), @(1024, 70), @(800, 60), @(640, 50), @(480, 40))
# Tier 1 (only when crash artifacts exist): drop *.dmp/*.mdmp/*.etl/*.etl.tmp/*.evtx.
# Tier 2 fallback: also drop non-essential files over 1 MB (raw dumps) and truncate game logs to 256 KB ends.
$tier2Keep = @($all | Where-Object {
    -not (Is-CrashArtifact $_) -and
    -not ((-not (Is-Essential $_) -and -not (Is-Image $_) -and $_.Length -gt 1MB))
})
$tier2Cap = 256KB
$tier1Keep = @($all | Where-Object { -not (Is-CrashArtifact $_) })
$levels = [System.Collections.Generic.List[object]]::new()
if ($hasCrash) {
    $levels.Add(@{ Files = $tier1Keep; Cap = 4MB; Label = "tier1: crash artifacts excluded ($(@($all).Count - $tier1Keep.Count) file(s) dropped)" })
} else {
    $levels.Add(@{ Files = $all; Cap = 4MB; Label = 'all result files' })
}
$levels.Add(@{ Files = $tier2Keep; Cap = $tier2Cap; Label = "tier2: large non-essential dropped, game logs truncated to 256 KB ends" })

$size = 0; $usedLabel = ''
foreach ($lv in $levels) {
    foreach ($step in $steps) {
        $size = Build $step[0] $step[1] $lv.Files $lv.Cap
        if ($size -le $limit) { break }
    }
    if ($size -le $limit) { $usedLabel = $lv.Label; break }
}
if ($size -gt $limit) {
    Remove-Item $zip -Force -ErrorAction SilentlyContinue
    throw ("pack: $zip is still {0:N1} MB after every tier (limit $LimitMB MB); the partial zip was removed. " -f ($size / 1MB) +
        "Reduce the run's screenshot count/size or the game logs, then pack again.")
}
"pack: $zip {0:N1} MB ({1} files, {2} game logs) [$usedLabel]" -f ($size / 1MB), $lv.Files.Count, $gameLogs.Count
