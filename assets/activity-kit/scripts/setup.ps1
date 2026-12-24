# actiVIty bench kit: Setup. Double-click "1 - Setup.cmd" to run this.
# Lets you pick the builds to bench (builds\catalog.txt, or any new one from its git page), then gets everything
# they need from official sources only, checks every downloaded file's SHA-256, compiles the builds and makes
# their launchers. Safe to run again at any time: every step checks what is already done and skips it, so after
# a problem you just run it again and it continues where it stopped.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$Kit = Split-Path -Parent $PSScriptRoot
. (Join-Path $Kit 'fair\fair.ps1')   # the fair test: read-back and the build's settings prefixes
$total = 8

# ---------------------------------------------------------------------------------------------------------------
# Runtime files. Every source is the vendor's own; the hashes are of the exact files the actiVIty site's runs used.
$Streamline = @{ Url = 'https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip'
    Sha = '32041E51DB0CAB709A271B72A352281B690C2ABBD669A827809401A5DD23956B'; File = 'streamline-sdk-v2.14.16.zip'
    What = 'NVIDIA Streamline 2.14.16 with DLSS 310.9.16 (276 MB, from github.com/NVIDIA-RTX)' }
$Agility = @{ Url = 'https://www.nuget.org/api/v2/package/Microsoft.Direct3D.D3D12/1.620.2'
    Sha = '70489669C2BBEAF318B62D72B0AC3E753D521387BFC848C9763791C4E920BFCC'; File = 'microsoft.direct3d.d3d12.1.620.2.nupkg'
    What = 'Microsoft DirectX 12 Agility SDK 1.620.2 (33 MB, from nuget.org)' }
$Sdl = @{ Url = 'https://github.com/libsdl-org/SDL/releases/download/release-3.4.20/SDL3-3.4.20-win32-x64.zip'
    Sha = '368BED8B24E44AD9EA372990814F2343FCFB9E468ABB7F8F4A3BC146C7304752'; File = 'SDL3-3.4.20-win32-x64.zip'
    What = 'SDL 3.4.20 (1 MB, from github.com/libsdl-org)' }
$FsrBase = 'https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/raw/7539ae8b6568ad29ed78a753404351daf3b5cca7/Kits/FidelityFX/signedbin'
$PresentMon = @{ Url = 'https://github.com/GameTechDev/PresentMon/releases/download/v2.6.1/PresentMon-2.6.1-x64.exe'
    Sha = '809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A'
    What = 'Intel PresentMon 2.6.1 (1 MB, from github.com/GameTechDev)' }
# The runtime folder larp-family builds load from: relative path = SHA-256.
$RuntimeFiles = [ordered]@{
    'D3D12\D3D12Core.dll'                         = '70A6D47D335B4A15180544C01A35B84474522A369DC582D85FE057313A3AEAA0'
    'D3D12\d3d12SDKLayers.dll'                    = '3140822F550003D322B0A0681E0C40AF7364C561296A1D7EEB96B3258C9CD32D'
    'dlss\nvngx_dlss.dll'                         = 'D00B5B0AB29C3CA101B70C3A5ECB3A01B7EF33766A3383A28A18623083E6123E'
    'streamline\sl.interposer.dll'                = 'B1D7395AEBD7B9722841D64DCF7433680020B6A8E421F851C16D5BA0C2182EDF'
    'streamline\sl.common.dll'                    = '38EEA3B4209AFC455636EA372B5933D65FCC13BECEC6C84D101DCFC4D8648F75'
    'streamline\sl.dlss_g.dll'                    = '3ED9538DF724993BEA8A050195A6A78B9C8C8A566D5B05ADE477AAB3C390E90F'
    'streamline\sl.reflex.dll'                    = '443577E869352436FF7EC8F4D9C90418D3E95368436CE219261E0F4F07A38122'
    'streamline\sl.pcl.dll'                       = '5698C38E722318681F215C9FE68E45B9BEDD51378ACC699D8EEE26E961E57770'
    'streamline\nvngx_dlssg.dll'                  = '8D59D49B36410DD6B62FEF2503A5871D347415BD85D943FA0848563A95DD50C7'
    'fsr\amd_fidelityfx_loader_dx12.dll'          = 'E2191D3C0828BE45EB8AFFD4E3EC0378F2293ADC345B772A7170EDCF3B021ECB'
    'fsr\amd_fidelityfx_upscaler_dx12.dll'        = 'AAD4FCCCCB29084A655F9A4F9F613BD22C8C03FB4A0F8840148CC6543B4CCACE'
    'fsr\amd_fidelityfx_framegeneration_dx12.dll' = 'E6843252F58B0341A0D80F6A20BC0D840643EE95BC48C22CAC08745344577BB6'
    'SDL3.dll'                                    = '66844F10251CC1C10619ED5D8E4E3224F564900EE6D69BA87D63DE782ADDAE40'
}
$VcRuntime = 'msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll'
# Hand-made launchers (builds\<launcher>\play.ps1): how the bench runs them.
$Profiles = @{
    vicious = @{ Proc = 'victory'; DataEnv = 'VICTORY_DATA_DIR'; Rt = 'env:VICIOUS_RT=1/0'; RunExe = '' }
    minixs  = @{ Proc = 'MiniXS'; DataEnv = 'MINIXS_DATA_DIR'; Rt = 'larp-ini'; RunExe = 'MiniXS.exe' }
    shadder = @{ Proc = 'shadder'; DataEnv = 'SHADDER_DATA_DIR'; Rt = 'larp-ini'; RunExe = 'shadder.exe' }
}
$CatalogFile = Join-Path $Kit 'builds\catalog.txt'

# ---------------------------------------------------------------------------------------------------------------
function Step([int]$n, [string]$t) { Write-Host ''; Write-Host "[$n/$total] $t" -ForegroundColor Cyan }
function Ok([string]$t) { Write-Host "   OK  $t" -ForegroundColor Green }
function Info([string]$t) { Write-Host "       $t" }
function Warn([string]$t) { Write-Host "   !!  $t" -ForegroundColor Yellow }
function Fail([string]$t) {
    Write-Host ''
    Write-Host "   XX  $t" -ForegroundColor Red
    Write-Host ''
    Write-Host 'Setup stopped. Fix the problem above, then double-click "1 - Setup.cmd" again.' -ForegroundColor Red
    Write-Host 'It skips everything that is already done and continues from here.' -ForegroundColor Red
    exit 1
}
function Read-Line([string]$p) { $r = Read-Host $p; if ($null -eq $r) { '' } else { "$r" } }
function Ask-YesNo([string]$q) {
    while ($true) {
        $a = Read-Line "       $q [Y/n]"
        if ($a -match '^\s*(y|yes)?\s*$') { return $true }
        if ($a -match '^\s*(n|no)\s*$') { return $false }
    }
}
function Update-PathFromSystem {
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
    foreach ($d in (Join-Path $env:USERPROFILE '.cargo\bin'), (Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer')) {
        if ((Test-Path $d) -and ($env:Path -notlike "*$d*")) { $env:Path = "$env:Path;$d" }
    }
}
function Test-Hash([string]$file, [string]$sha) {
    (Test-Path -LiteralPath $file) -and ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -eq $sha)
}
function Get-Verified([string]$url, [string]$file, [string]$sha, [string]$what) {
    if (Test-Hash $file $sha) { Ok "$what (already downloaded)"; return }
    Info "Downloading $what ..."
    $part = "$file.part"
    try { Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $part }
    catch { Fail "The download failed: $url`n       $($_.Exception.Message)`n       Check your internet connection." }
    $h = (Get-FileHash -LiteralPath $part -Algorithm SHA256).Hash
    if ($h -ne $sha) {
        Remove-Item -LiteralPath $part -Force
        Fail "The file from $url is not the expected one (its SHA-256 is $h). Nothing from it was used. Tell the actiVIty team."
    }
    Move-Item -LiteralPath $part -Destination $file -Force
    Ok $what
}
# Copies entries out of a zip. $map: entry path in the zip -> destination file.
function Expand-Entries([string]$zipFile, $map) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $z = [IO.Compression.ZipFile]::OpenRead($zipFile)
    try {
        foreach ($k in $map.Keys) {
            $e = $z.Entries | Where-Object { $_.FullName -eq $k } | Select-Object -First 1
            if (-not $e) { Fail "$zipFile has no $k in it. Tell the actiVIty team." }
            New-Item -ItemType Directory -Force (Split-Path -Parent $map[$k]) | Out-Null
            [IO.Compression.ZipFileExtensions]::ExtractToFile($e, $map[$k], $true)
        }
    } finally { $z.Dispose() }
}
function Get-ZipNames([string]$zipFile, [string]$pattern) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $z = [IO.Compression.ZipFile]::OpenRead($zipFile)
    try { @($z.Entries | Where-Object { $_.FullName -match $pattern } | ForEach-Object FullName) } finally { $z.Dispose() }
}
function Set-ConfigValue([string]$name, [string]$value) {
    $p = Join-Path $Kit 'config.ps1'
    $t = [IO.File]::ReadAllText($p)
    $line = '$' + $name + " = '" + $value.Replace("'", "''") + "'"
    $re = '(?m)^\$' + $name + " = '[^\r\n]*'"
    if (-not [regex]::IsMatch($t, $re)) { Fail "config.ps1 has no line for $name. Unzip the kit again." }
    $t = [regex]::Replace($t, $re, { param($m) $line })
    [IO.File]::WriteAllText($p, $t)
}
# Runs a program with its output in a log file (Windows PowerShell treats a program's progress text as errors
# otherwise). Returns the exit code.
function Invoke-Quiet([string]$exe, [string[]]$argv, [string]$logFile) {
    $q = Start-Process $exe -ArgumentList $argv -NoNewWindow -Wait -PassThru -RedirectStandardOutput $logFile -RedirectStandardError "$logFile.err"
    $q.ExitCode
}
function Find-VcVars {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) { return $null }
    $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $vs) { return $null }
    $v = Join-Path "$vs".Trim() 'VC\Auxiliary\Build\vcvars64.bat'
    if (Test-Path $v) { $v } else { $null }
}
function Find-Dxc {
    $kits = 'C:\Program Files (x86)\Windows Kits\10\bin'
    if (-not (Test-Path $kits)) { return $null }
    Get-ChildItem $kits -Directory | Sort-Object Name -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64\dxc.exe' } | Where-Object { Test-Path $_ } | Select-Object -First 1
}
function Install-WithWinget([string]$id, [string]$what, [string[]]$extra) {
    if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
        Fail "$what is missing and winget (Windows' own app installer) isn't on this PC to install it.`n       Install $what yourself (see BUILDS.md, 'Tools'), then run Setup again."
    }
    Info "Installing $what with winget. Windows may ask you to allow it: answer Yes."
    $a = @('install', '--id', $id, '--exact', '--source', 'winget') + $extra
    & winget @a
    Update-PathFromSystem
}
function Read-Catalog {
    @(Get-Content $CatalogFile | Where-Object { $_ -and -not $_.TrimStart().StartsWith('#') } | ForEach-Object {
        $f = $_ -split '\|'
        [pscustomobject]@{ Name = $f[0].Trim(); Display = $f[1].Trim(); Url = $f[2].Trim().TrimEnd('/'); Version = $f[3].Trim(); Cards = $f[4].Trim(); Launcher = $f[5].Trim() }
    })
}
function Get-BuildInfo([string]$name) {
    $p = Join-Path $BuildsDir "build-info\$name.json"
    if (Test-Path $p) { Get-Content $p -Raw | ConvertFrom-Json } else { $null }
}
# The cargo package that is the build's program, from its Cargo.toml files: larp (larp family) or victory
# (VIctory family), and the name of the exe it makes.
function Find-Package([string]$src) {
    $tomls = Get-ChildItem $src -Recurse -Filter Cargo.toml -File -ErrorAction SilentlyContinue | Where-Object { $_.FullName -notmatch '\\target\\' }
    foreach ($f in $tomls) {
        $sec = ''; $pkg = $null; $bins = @()
        foreach ($l in (Get-Content $f.FullName)) {
            if ($l -match '^\s*\[\[?([^\]]+)\]\]?\s*$') { $sec = $Matches[1].Trim(); continue }
            if ($l -match '^\s*name\s*=\s*"([^"]+)"') {
                if ($sec -eq 'package' -and -not $pkg) { $pkg = $Matches[1] }
                elseif ($sec -eq 'bin') { $bins += $Matches[1] }
            }
        }
        if ($pkg -in 'larp', 'victory') {
            $bin = if ($bins.Count) { $bins[0] } else { $pkg }
            return @{ Family = $pkg; Package = $pkg; Bin = $bin; Prefix = $pkg.ToUpper() }
        }
    }
    # Any other build (12 Dec: the kit takes every build, not only the ones it knows; clancy-larp and VIctory Bogdy
    # renamed everything). Its program: the one named like the settings names it reads most (clancy -> CLANCY_*),
    # else the program under apps\ that isn't a helper, else the only program. Its launch style: VIctory's when the
    # program has VIctory's own files (warm, translate, replay), else larp's (`run <game> --execute --console`).
    # Setup then checks that it compiles and has a 'run' command.
    $cands = @()
    foreach ($f in $tomls) {
        $sec = ''; $pkg = $null; $bins = @()
        foreach ($l in (Get-Content $f.FullName)) {
            if ($l -match '^\s*\[\[?([^\]]+)\]\]?\s*$') { $sec = $Matches[1].Trim(); continue }
            if ($l -match '^\s*name\s*=\s*"([^"]+)"') {
                if ($sec -eq 'package' -and -not $pkg) { $pkg = $Matches[1] }
                elseif ($sec -eq 'bin') { $bins += $Matches[1] }
            }
        }
        if (-not $pkg) { continue }
        if (-not $bins.Count -and (Test-Path (Join-Path $f.DirectoryName 'src\main.rs'))) { $bins = @($pkg) }
        if ($bins.Count) { $cands += [pscustomobject]@{ Pkg = $pkg; Bin = $bins[0]; Dir = $f.DirectoryName; Apps = ($f.Directory.Parent.Name -eq 'apps') } }
    }
    if (-not $cands.Count) { return $null }
    $found = @(Find-FairPrefixes $src)
    $pick = $cands | Where-Object { ($_.Pkg.ToUpper() -replace '-', '_') -in $found } | Select-Object -First 1
    if (-not $pick) { $pick = $cands | Where-Object { $_.Apps -and $_.Pkg -notmatch 'launcher|test|tool|bench|helper' } | Select-Object -First 1 }
    if (-not $pick -and $cands.Count -eq 1) { $pick = $cands[0] }
    if (-not $pick) { return $null }
    $app = Join-Path $pick.Dir 'src'
    $vic = @('warm.rs', 'translate.rs', 'replay.rs') | Where-Object { Test-Path (Join-Path $app $_) }
    $family = if ($vic.Count -ge 2) { 'victory' } else { 'larp' }
    $prefix = if ($found.Count) { $found[0] } else { $pick.Pkg.ToUpper() -replace '-', '_' }
    return @{ Family = $family; Package = $pick.Pkg; Bin = $pick.Bin; Prefix = $prefix }
    $null
}
# Which ray tracing switch the build has (scripts\rt_profiles.ps1), from its source.
function Find-Rt([string]$src, [string]$family, [string]$prefix = 'LARP') {
    $rs = @(Get-ChildItem $src -Recurse -Filter *.rs -File -ErrorAction SilentlyContinue | Where-Object { $_.FullName -notmatch '\\target\\' } | ForEach-Object FullName)
    if (-not $rs.Count) { return 'none' }
    $has = { param($s) [bool](Select-String -LiteralPath $rs -Pattern $s -SimpleMatch -List -ErrorAction SilentlyContinue | Select-Object -First 1) }
    if ($family -eq 'larp') { if (& $has 'bvh_quality') { return 'larp-ini' }; if (& $has "$($prefix)_RAY_TRACING") { return "env:$($prefix)_RAY_TRACING=full/off" }; return 'none' }
    if (& $has 'VICTORY_HW_RT') { return 'env:VICTORY_HW_RT=1/0' }
    if (& $has 'VICTORY_BVH_QUALITY') { return 'victory-rt' }
    'none'
}
# The commands a build's exe lists in its --help.
function Get-Commands([string]$exe, [string]$logFile) {
    $null = Invoke-Quiet $exe @('--help') $logFile
    @(Get-Content $logFile, "$logFile.err" -ErrorAction SilentlyContinue | Where-Object { $_ -match '^\s{2}([a-z][a-z0-9-]*)\s' } | ForEach-Object { $Matches[1] })
}
# Gets the build's source at its version into <work>\<name>-src. Returns the commit.
function Get-Source($b) {
    $src = Join-Path $BuildsDir "$($b.Name)-src"
    $glog = Join-Path $BuildsDir "logs\git-$($b.Name).log"
    $ref = $b.Version
    # Git address: the page address with .git (some git hosts refuse it without).
    $gitUrl = if ($b.Url -match '\.git$') { $b.Url } else { "$($b.Url).git" }
    if (-not $ref) {
        $rc = Invoke-Quiet $git @('ls-remote', '--tags', '--refs', '--sort=-v:refname', $gitUrl) $glog
        if ($rc -ne 0) { throw "its git page could not be reached ($($b.Url))." }
        $first = Get-Content $glog | Select-Object -First 1
        $ref = if ($first -match 'refs/tags/(.+)$') { $Matches[1] } else { 'HEAD' }
    }
    $marker = Join-Path $src '.git\bench-ref'
    if ((Test-Path $marker) -and ((Get-Content $marker -Raw).Trim() -eq "$($b.Url) $ref")) {
        return @{ Ref = $ref; Commit = (& $git -C $src rev-parse HEAD).Trim() }
    }
    if (Test-Path $src) {
        $checkoutOk = (Test-Path (Join-Path $src '.git')) -and
            ((Invoke-Quiet $git @('-C', "`"$src`"", 'rev-parse', '--is-inside-work-tree') $glog) -eq 0)
        if (-not $checkoutOk) {
            $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
            $broken = "$src.broken-$stamp"
            Warn "$src is not a valid git checkout. Renaming it to $broken and cloning a clean copy."
            Rename-Item -LiteralPath $src -NewName (Split-Path -Leaf $broken) -Force
        }
    }
    if (-not (Test-Path $src)) {
        $tmp = "$src.tmp"
        if (Test-Path $tmp) {
            Warn "Removing the stale partial clone $tmp ..."
            Remove-Item -LiteralPath $tmp -Recurse -Force
        }
        Info "cloning $gitUrl into $tmp ..."
        $rc = Invoke-Quiet $git @('clone', '--quiet', '--depth', '1', '--no-checkout', $gitUrl, "`"$tmp`"") $glog
        if ($rc -ne 0) { throw "git could not clone $gitUrl into $tmp (details in $glog.err)." }
        Move-Item -LiteralPath $tmp -Destination $src -Force
    }
    $null = Invoke-Quiet $git @('-C', "`"$src`"", 'remote', 'remove', 'origin') $glog
    $null = Invoke-Quiet $git @('-C', "`"$src`"", 'remote', 'add', 'origin', $gitUrl) $glog
    Info "downloading $ref from $($b.Url) ..."
    $rc = Invoke-Quiet $git @('-C', "`"$src`"", 'fetch', '--quiet', '--depth', '1', 'origin', $ref) $glog
    if ($rc -ne 0) { throw "git could not download version $ref from $($b.Url) (details in $glog.err)." }
    $rc = Invoke-Quiet $git @('-C', "`"$src`"", '-c', 'advice.detachedHead=false', 'checkout', '--quiet', '--force', '--detach', 'FETCH_HEAD') $glog
    if ($rc -ne 0) { throw "git could not check out $ref (details in $glog.err)." }
    $commit = (& $git -C $src rev-parse HEAD).Trim()
    if ($ref -match '^[0-9a-f]{40}$' -and $commit -ne $ref) { throw "it came out as $commit instead of $ref." }
    Set-Content $marker "$($b.Url) $ref" -Encoding ascii
    @{ Ref = $ref; Commit = $commit }
}
# The kit's one change to any larp-family build: no NVIDIA driver profile written by default (see BUILDS.md).
function Set-NoDriverProfile([string]$src) {
    $done = $false
    foreach ($f in @(Get-ChildItem $src -Recurse -Filter nvprofile.rs -File -ErrorAction SilentlyContinue | Where-Object { $_.FullName -notmatch '\\target\\' })) {
        $t = [IO.File]::ReadAllText($f.FullName)
        $nl = if ($t.Contains("`r`n")) { "`r`n" } else { "`n" }
        $re = '(?m)^([ \t]*)Err\(_\) \| Ok\(""\) \| Ok\("1"\) => Mode::Write,[ \t]*\r?$'
        if ([regex]::IsMatch($t, $re)) {
            $t = [regex]::Replace($t, $re, { param($m) $m.Groups[1].Value + 'Ok("1") => Mode::Write,' + $nl + $m.Groups[1].Value + 'Err(_) | Ok("") => Mode::Skip,' })
            [IO.File]::WriteAllText($f.FullName, $t)
        }
        if ($t.Contains('Err(_) | Ok("") => Mode::Skip,')) { $done = $true }
    }
    $done
}
function Invoke-Cargo([string]$src, [string]$pkg, [string]$blog, [bool]$locked) {
    $lk = if ($locked) { ' --locked' } else { '' }
    $cmdLine = 'call "' + $vcvars + '" >nul && cd /d "' + $src + '" && cargo build --release' + $lk + ' -p ' + $pkg + ' > "' + $blog + '" 2>&1'
    $p = Start-Process cmd.exe -ArgumentList '/d', '/s', '/c', "`"$cmdLine`"" -NoNewWindow -PassThru
    $null = $p.Handle
    $t0 = Get-Date
    while (-not $p.HasExited) {
        Start-Sleep -Seconds 5
        $n = 0
        if (Test-Path $blog) { $n = @(Select-String -LiteralPath $blog -Pattern '^\s*Compiling ' -ErrorAction SilentlyContinue).Count }
        Write-Host ("`r       {0} min, {1} parts compiled   " -f [int]((Get-Date) - $t0).TotalMinutes, $n) -NoNewline
    }
    Write-Host ''
    $p.WaitForExit()
    $p.ExitCode
}

# ---------------------------------------------------------------------------------------------------------------
Write-Host ''
Write-Host '  actiVIty bench kit - Setup' -ForegroundColor White
Write-Host '  Gets the builds you pick and everything they need. Compiling takes 5-20 minutes per build the' -ForegroundColor Gray
Write-Host '  first time; you can use the PC meanwhile.' -ForegroundColor Gray
. (Join-Path $Kit 'config.ps1')
Update-PathFromSystem

# 1. This PC ----------------------------------------------------------------------------------------------------
Step 1 'Checking this PC'
if (-not [Environment]::Is64BitOperatingSystem) { Fail 'This needs 64-bit Windows 10 or 11.' }
if ($Kit -like '*\OneDrive\*') {
    Warn 'The kit path is under OneDrive. Cloud sync can lock .git files and cause incomplete clones.'
    Warn 'Move the kit to a normal local folder, for example C:\activity-kit, before Setup.'
}
Ok ((Get-CimInstance Win32_OperatingSystem).Caption)
$gpus = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Basic Display|Virtual|Remote' } | ForEach-Object Name)
$hasNvidia = [bool]@($gpus | Where-Object { $_ -match 'NVIDIA' }).Count
$hasAmd = [bool]@($gpus | Where-Object { $_ -match 'AMD|Radeon' }).Count
Ok "Graphics: $($gpus -join ', ')"
if (-not $hasNvidia) { Warn 'No NVIDIA card found. Pick builds made for your card in step 5 (the list shows which cards each supports).' }
$ramGb = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)
if ($ramGb -lt 16) { Warn "$ramGb GB of RAM: the builds need 16 GB or more. Expect crashes; send the results anyway." }
else { Ok "$ramGb GB of RAM" }

# 2. The game ---------------------------------------------------------------------------------------------------
Step 2 'Finding your game copy'
$game = $GameExe
if (-not ($game -and (Test-Path -LiteralPath $game))) {
    Info 'A window opens now: find your game folder and pick game_scarlett_master.exe in it.'
    Info '(If no window appears, look behind this one.)'
    Add-Type -AssemblyName System.Windows.Forms
    $dlg = New-Object System.Windows.Forms.OpenFileDialog
    $dlg.Title = 'Pick your game copy''s game_scarlett_master.exe'
    $dlg.Filter = 'game_scarlett_master.exe|game_scarlett_master.exe|All programs (*.exe)|*.exe'
    $game = if ($dlg.ShowDialog() -eq 'OK') { $dlg.FileName } else { $null }
    if (-not $game) {
        $game = (Read-Line '       No file picked. Type the full path of game_scarlett_master.exe').Trim().Trim('"')
    }
    if (-not ($game -and (Test-Path -LiteralPath $game -PathType Leaf))) { Fail "Not found: $game" }
    if ((Split-Path -Leaf $game) -ne 'game_scarlett_master.exe') {
        Warn "That file is called $(Split-Path -Leaf $game), not game_scarlett_master.exe."
        if (-not (Ask-YesNo 'Use it anyway?')) { Fail 'Stopped: pick game_scarlett_master.exe next time.' }
    }
    Set-ConfigValue 'GameExe' $game
}
$GameExe = $game
Ok "Game: $GameExe"
Info 'The game folder is only read. Nothing in it is ever changed.'

# 3. Work folder ------------------------------------------------------------------------------------------------
Step 3 'Choosing the work folder'
$cfgText = [IO.File]::ReadAllText((Join-Path $Kit 'config.ps1'))
if ($cfgText -match "(?m)^\`$BuildsDir = ''") {
    Info 'Setup puts the builds, their runtime files and their caches in one folder (about 5 GB per build).'
    $a = (Read-Line "       Press Enter to use $BuildsDir, or type another folder").Trim().Trim('"')
    if ($a) { $BuildsDir = $a }
    if ($BuildsDir -match '\s') {
        Warn 'That path has a space in it, and some build tools fail on those.'
        if (-not (Ask-YesNo 'Use it anyway?')) { Fail 'Stopped: run Setup again and type a folder without spaces, for example C:\activity-bench-work.' }
    }
    Set-ConfigValue 'BuildsDir' $BuildsDir
}
New-Item -ItemType Directory -Force $BuildsDir, (Join-Path $BuildsDir 'downloads'), (Join-Path $BuildsDir 'logs'), (Join-Path $BuildsDir 'build-info') | Out-Null
$Runtimes = Join-Path $BuildsDir 'runtimes'
$drive = Get-PSDrive -Name ((Resolve-Path $BuildsDir).Path.Substring(0, 1))
$freeGb = [math]::Round($drive.Free / 1GB)
Ok "Work folder: $BuildsDir ($freeGb GB free on $($drive.Name):)"
if ($freeGb -lt 15) {
    Warn "Only $freeGb GB free there. Each build needs about 5 GB, plus 2 GB for the shared files."
    if (-not (Ask-YesNo 'Continue anyway?')) { Fail 'Stopped: free some space, or pick another folder in config.ps1 ($BuildsDir).' }
}

# 4. Tools ------------------------------------------------------------------------------------------------------
Step 4 'Checking the tools that build the code (Git, Rust, Visual Studio Build Tools)'
if (Get-Command git -ErrorAction SilentlyContinue) { Ok 'Git' }
else {
    Warn 'Git is missing. It downloads the builds'' source code (git-scm.com, free).'
    if (-not (Ask-YesNo 'Install Git now?')) { Fail 'Git is needed. Install it from https://git-scm.com and run Setup again.' }
    Install-WithWinget 'Git.Git' 'Git' @()
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) { Fail 'Git was installed, but this window cannot see it yet. Close this window and run Setup again.' }
    Ok 'Git'
}
$git = (Get-Command git).Source
if (Get-Command rustup -ErrorAction SilentlyContinue) { Ok 'Rust (rustup)' }
else {
    Warn 'Rust is missing. It compiles the builds (rustup.rs, free).'
    if (-not (Ask-YesNo 'Install Rust now?')) { Fail 'Rust is needed. Install it from https://rustup.rs and run Setup again.' }
    Install-WithWinget 'Rustlang.Rustup' 'Rust' @()
    if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) { Fail 'Rust was installed, but this window cannot see it yet. Close this window and run Setup again.' }
    Ok 'Rust (rustup)'
}
$vcvars = Find-VcVars
if ($vcvars) { Ok 'Visual Studio C++ build tools' }
else {
    Warn 'The Visual Studio C++ build tools are missing. Rust needs them on Windows (Microsoft, free, about 6 GB).'
    if (-not (Ask-YesNo 'Install them now? It takes 10-20 minutes.')) {
        Fail 'They are needed. Install "Build Tools for Visual Studio 2022" with "Desktop development with C++" (BUILDS.md, Tools), then run Setup again.'
    }
    Install-WithWinget 'Microsoft.VisualStudio.2022.BuildTools' 'Visual Studio 2022 Build Tools (C++)' @('--override', '--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
    $vcvars = Find-VcVars
    if (-not $vcvars) {
        Fail ('Visual Studio is there but without C++. Open "Visual Studio Installer" from the Start menu, press Modify,' +
              "`n       tick ""Desktop development with C++"", install, then run Setup again.")
    }
    Ok 'Visual Studio C++ build tools'
}
if (Find-Dxc) { Ok 'Windows SDK shader compiler (dxc.exe)' }
else {
    Fail ('The Windows SDK is missing (some builds need its dxc.exe). Open "Visual Studio Installer", press Modify,' +
          "`n       tick ""Windows 11 SDK"" on the right (under Desktop development with C++), install, then run Setup again.")
}

# 5. Pick the builds --------------------------------------------------------------------------------------------
Step 5 'Picking the builds to bench'
$selFile = Join-Path $BuildsDir 'selected.txt'
$sel = @(if (Test-Path $selFile) { Get-Content $selFile | Where-Object { $_ } } else { 'vicious', 'minixs', 'shadder' })
while ($true) {
    $cat = Read-Catalog
    Write-Host ''
    Write-Host ('       {0,3}  {1,-22} {2,-14} {3,-12} {4}' -f '#', 'Build', 'Version', 'Cards', 'Status') -ForegroundColor White
    for ($i = 0; $i -lt $cat.Count; $i++) {
        $b = $cat[$i]
        $ver = if ($b.Version -match '^[0-9a-f]{40}$') { $b.Version.Substring(0, 7) } elseif ($b.Version) { $b.Version } else { 'newest' }
        $bi = Get-BuildInfo $b.Name
        $st = if ($bi -and $bi.ready) { 'ready' } else { '' }
        $mark = if ($b.Name -in $sel) { '*' } else { ' ' }
        $fit = ($b.Cards -match 'NVIDIA' -and $hasNvidia) -or ($b.Cards -match 'AMD' -and $hasAmd) -or $b.Cards -eq '?'
        $color = if ($fit) { 'Gray' } else { 'DarkGray' }
        Write-Host ('     {0} {1,3}  {2,-22} {3,-14} {4,-12} {5}' -f $mark, ($i + 1), $b.Display, $ver, $b.Cards, $st) -ForegroundColor $color
    }
    Write-Host ''
    Info "Picked (*): $($sel -join ', ')"
    Info 'Type the numbers of the builds you want (for example: 1 2 5), A for all that fit your card,'
    Info '+ to add a build that isn''t listed, or just press Enter to keep what''s picked.'
    $a = (Read-Line '       Your choice').Trim()
    if (-not $a) { if ($sel.Count) { break } else { Warn 'Pick at least one build.'; continue } }
    if ($a -eq '+') {
        Info 'Only add a build from its author''s own git page (the one the actiVIty site lists), never a re-upload.'
        $url = (Read-Line '       Its git page, for example https://github.com/someone/somebuild').Trim().TrimEnd('/')
        $url = $url -replace '\.git$', ''
        if ($url -notmatch '^https://[^\s/]+/[^\s]+$') { Warn 'That isn''t a web address starting with https://.'; continue }
        $seg = ($url -split '/')[-1]
        $name = ($seg.ToLower() -replace '[^a-z0-9-]', '-')
        $same = @($cat | Where-Object { $_.Url.TrimEnd('/') -eq $url })
        if ($same.Count) { Warn "It's already listed as $($same[0].Display)."; $sel = @($sel + $same[0].Name | Select-Object -Unique); continue }
        while (@($cat | Where-Object { $_.Name -eq $name }).Count -or (Test-Path (Join-Path $Kit "builds\$name\profile.txt"))) { $name = "$name-2" }
        $ver = (Read-Line '       Which version? A tag such as v1.0, or press Enter for the newest').Trim()
        Add-Content $CatalogFile "$name|$seg|$url|$ver|?|auto" -Encoding ascii
        $sel = @($sel + $name | Select-Object -Unique)
        Ok "Added $seg"
        continue
    }
    if ($a -match '^(a|all)$') { $sel = @($cat | Where-Object { ($_.Cards -match 'NVIDIA' -and $hasNvidia) -or ($_.Cards -match 'AMD' -and $hasAmd) } | ForEach-Object Name); continue }
    $nums = @($a -split '[\s,]+' | Where-Object { $_ })
    if (@($nums | Where-Object { $_ -notmatch '^\d+$' -or [int]$_ -lt 1 -or [int]$_ -gt $cat.Count }).Count) { Warn "Use numbers from 1 to $($cat.Count)."; continue }
    $sel = @($nums | ForEach-Object { $cat[[int]$_ - 1].Name } | Select-Object -Unique)
}
Set-Content $selFile $sel -Encoding ascii
$chosen = @(Read-Catalog | Where-Object { $_.Name -in $sel })
Ok "Builds: $(@($chosen | ForEach-Object Display) -join ', ')"

# 6. Runtime files ----------------------------------------------------------------------------------------------
Step 6 'Getting the shared runtime files (DirectX, DLSS, FSR, SDL) from Microsoft, NVIDIA, AMD and SDL'
$dl = Join-Path $BuildsDir 'downloads'
$slZip = Join-Path $dl $Streamline.File
$slFull = Join-Path $Runtimes 'streamline-full'
$have = @($RuntimeFiles.Keys | Where-Object { Test-Hash (Join-Path $Runtimes $_) $RuntimeFiles[$_] })
$fullOk = (Test-Path (Join-Path $slFull 'sl.interposer.dll')) -and (Test-Path (Join-Path $slFull 'sl.dlss.dll'))
if ($have.Count -eq $RuntimeFiles.Count -and $fullOk -and (Test-Hash $slZip $Streamline.Sha)) { Ok 'all there already' }
else {
    Get-Verified $Streamline.Url $slZip $Streamline.Sha $Streamline.What
    # A few files for larp-family builds; the whole bin\x64 for VIctory forks (VICTORY_STREAMLINE_DIR).
    $full = [ordered]@{}
    foreach ($e in (Get-ZipNames $slZip '^bin/x64/[^/]+$')) { $full[$e] = Join-Path $slFull (Split-Path -Leaf $e) }
    $map = [ordered]@{ 'bin/x64/nvngx_dlss.dll' = (Join-Path $Runtimes 'dlss\nvngx_dlss.dll') }
    foreach ($f in 'sl.interposer.dll', 'sl.common.dll', 'sl.dlss_g.dll', 'sl.reflex.dll', 'sl.pcl.dll', 'nvngx_dlssg.dll') {
        $map["bin/x64/$f"] = Join-Path $Runtimes "streamline\$f"
    }
    Expand-Entries $slZip $map
    Expand-Entries $slZip $full
    $agZip = Join-Path $dl $Agility.File
    Get-Verified $Agility.Url $agZip $Agility.Sha $Agility.What
    Expand-Entries $agZip ([ordered]@{
        'build/native/bin/x64/D3D12Core.dll'      = (Join-Path $Runtimes 'D3D12\D3D12Core.dll')
        'build/native/bin/x64/d3d12SDKLayers.dll' = (Join-Path $Runtimes 'D3D12\d3d12SDKLayers.dll') })
    $sdlZip = Join-Path $dl $Sdl.File
    Get-Verified $Sdl.Url $sdlZip $Sdl.Sha $Sdl.What
    Expand-Entries $sdlZip ([ordered]@{ 'SDL3.dll' = (Join-Path $Runtimes 'SDL3.dll') })
    New-Item -ItemType Directory -Force (Join-Path $Runtimes 'fsr') | Out-Null
    foreach ($k in @($RuntimeFiles.Keys | Where-Object { $_ -like 'fsr\*' })) {
        $leaf = Split-Path -Leaf $k
        Get-Verified "$FsrBase/$leaf" (Join-Path $Runtimes $k) $RuntimeFiles[$k] "AMD FidelityFX $leaf (from github.com/GPUOpen-LibrariesAndSDKs)"
    }
    foreach ($k in $RuntimeFiles.Keys) {
        if (-not (Test-Hash (Join-Path $Runtimes $k) $RuntimeFiles[$k])) { Fail "$k doesn't match the expected file. Tell the actiVIty team." }
    }
    Ok 'all runtime files are there and match'
}
$sys = Join-Path $env:WINDIR 'System32'
if (@($VcRuntime | Where-Object { -not (Test-Path (Join-Path $sys $_)) })) {
    Warn 'The Microsoft Visual C++ runtime is missing.'
    if (-not (Ask-YesNo 'Install it now?')) { Fail 'It is needed: install "Visual C++ Redistributable x64" from Microsoft, then run Setup again.' }
    Install-WithWinget 'Microsoft.VCRedist.2015+.x64' 'Visual C++ runtime' @()
}
foreach ($f in $VcRuntime) { Copy-Item (Join-Path $sys $f) (Join-Path $Runtimes $f) -Force }
Ok 'Visual C++ runtime (from Windows)'

# 7. The builds -------------------------------------------------------------------------------------------------
Step 7 'Getting, compiling and preparing each build'
Info 'Compiling takes 5-20 minutes per build the first time, seconds when it is already done.'
$queue = @(); $skipped = @()
$i = 0
foreach ($b in $chosen) {
    $i++
    Write-Host ''
    Write-Host "     $($b.Display) ($i of $($chosen.Count))" -ForegroundColor White
    $infoFile = Join-Path $BuildsDir "build-info\$($b.Name).json"
    try {
        # Source code.
        $s = Get-Source $b
        $src = Join-Path $BuildsDir "$($b.Name)-src"
        Ok "source: $($b.Url) at $($s.Ref) ($($s.Commit.Substring(0, 7)))"
        # What kind of build it is.
        $pk = Find-Package $src
        if (-not $pk) { throw "no program found in its source (no Rust package with a main program), so the kit can't run it yet. Tell the actiVIty team." }
        $isAuto = $b.Launcher -eq 'auto'
        if (-not $isAuto -and -not $Profiles.ContainsKey($b.Launcher)) { throw "its launcher '$($b.Launcher)' isn't in this kit." }
        Ok "$($pk.Family) family, program $($pk.Bin).exe$(if ($pk.Prefix -notin 'LARP', 'VICTORY') { ", settings names $($pk.Prefix)_*" })"
        # The kit's one change: no driver profile.
        $patched = $false
        if ($pk.Family -eq 'larp') {
            $patched = Set-NoDriverProfile $src
            if ($patched) { Ok 'driver-profile change applied (BUILDS.md)' }
        }
        # The fair test (README, "The fair test"): which settings names the build reads, and the read-back.
        $prefixes = @(Find-FairPrefixes $src)
        if (-not $prefixes.Count) { $prefixes = @($pk.Prefix) }
        # A renamed fork reads only its own names: they go first, so the launcher and the fair switches use them.
        if ($pk.Prefix -notin 'LARP', 'VICTORY') { $prefixes = @($pk.Prefix) + @($prefixes | Where-Object { $_ -ne $pk.Prefix }) }
        $readback = Add-FairReadback $src
        if ($readback) { Ok "fair test: read-back added (settings names $($prefixes -join ', '))" }
        else { Warn "fair test: this build has no settings code the read-back fits; its console values are checked from the pictures only" }
        # Compile.
        $blog = Join-Path $BuildsDir "logs\build-$($b.Name).log"
        $rc = Invoke-Cargo $src $pk.Package $blog $true
        if ($rc -ne 0 -and (Select-String -LiteralPath $blog -Pattern 'lock file|--locked' -SimpleMatch -Quiet)) {
            Info 'its Cargo.lock is out of date; compiling without --locked ...'
            $rc = Invoke-Cargo $src $pk.Package $blog $false
        }
        $built = Join-Path $src "target\release\$($pk.Bin).exe"
        if ($rc -ne 0 -or -not (Test-Path $built)) {
            Get-Content -LiteralPath $blog -Tail 15 -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "       $_" -ForegroundColor DarkGray }
            throw "it didn't compile. The full output is in ${blog}: send that file to the actiVIty team."
        }
        Ok "compiled: $built"
        # Where it runs from, and its launcher.
        $cmds = Get-Commands $built (Join-Path $BuildsDir "logs\help-$($b.Name).log")
        if ($cmds -notcontains 'run') { throw "its program has no 'run' command, so the kit can't start it." }
        $runExe = ''
        if ($pk.Family -eq 'larp') {
            $runExe = if ($isAuto) { "$($b.Name).exe" } else { $Profiles[$b.Launcher].RunExe }
            $run = Join-Path $BuildsDir "$($b.Name)-run"
            New-Item -ItemType Directory -Force $run, (Join-Path $run 'shader-replace') | Out-Null
            foreach ($k in @($RuntimeFiles.Keys) + $VcRuntime) {
                $to = Join-Path $run $k
                New-Item -ItemType Directory -Force (Split-Path -Parent $to) | Out-Null
                Copy-Item (Join-Path $Runtimes $k) $to -Force
            }
            Copy-Item $built (Join-Path $run $runExe) -Force
            # Some builds compile replacement shaders into target\shader-replace and look for them beside the program.
            # Without them their ray tracing can hang the graphics card. Files from an older compile are taken out first.
            # A link already shows the compiled files, and emptying it would delete them.
            $shaders = Join-Path $src 'target\shader-replace'
            $to = Get-Item -LiteralPath (Join-Path $run 'shader-replace') -Force
            if ((Test-Path -LiteralPath $shaders) -and -not $to.LinkType) {
                Get-ChildItem -LiteralPath $to.FullName -Force | Remove-Item -Recurse -Force
                Get-ChildItem -LiteralPath $shaders -Force | Copy-Item -Destination $to.FullName -Recurse -Force
            }
            Ok "run folder: $run"
        } else {
            # VIctory forks: NVIDIA's files where the author's scripts look for them, DirectX 12 beside the program.
            $nv = [ordered]@{}
            foreach ($e in (Get-ZipNames $slZip '^bin/x64/[^/]+$')) { $nv[$e] = Join-Path $src "nvidia-sdk\Streamline\bin\x64\$(Split-Path -Leaf $e)" }
            $nv['license.txt'] = Join-Path $src 'nvidia-sdk\Streamline\license.txt'
            Expand-Entries $slZip $nv
            foreach ($k in 'D3D12\D3D12Core.dll', 'D3D12\d3d12SDKLayers.dll') {
                $to = Join-Path $src "target\release\$k"
                New-Item -ItemType Directory -Force (Split-Path -Parent $to) | Out-Null
                Copy-Item (Join-Path $Runtimes $k) $to -Force
            }
        }
        if ($isAuto) {
            $prep = if ($pk.Family -eq 'larp') { @(@('preload', 'precompile', 'prepare-shaders') | Where-Object { $_ -in $cmds } | Select-Object -First 1) }
                    else { @(@('shaders', 'warm') | Where-Object { $_ -in $cmds }) }
            $rt = Find-Rt $src $pk.Family $pk.Prefix
            $proc = if ($pk.Family -eq 'larp') { $b.Name } else { $pk.Bin }
            $dataEnv = 'BENCH_DATA_DIR'
            $bd = Join-Path $Kit "builds\$($b.Name)"
            New-Item -ItemType Directory -Force $bd | Out-Null
            Set-Content (Join-Path $bd 'play.ps1') "# Made by Setup: $($b.Display) runs with the kit's generic $($pk.Family)-family launcher.`r`n`$BuildName = '$($b.Name)'`r`n. (Join-Path `$PSScriptRoot '..\_auto\$($pk.Family)-play.ps1')" -Encoding ascii
            Set-Content (Join-Path $bd 'prep.ps1') "# Made by Setup: the build's own shader preparation, through the kit's generic $($pk.Family)-family script.`r`n`$BuildName = '$($b.Name)'`r`n. (Join-Path `$PSScriptRoot '..\_auto\$($pk.Family)-prep.ps1')" -Encoding ascii
            $launcherDir = "builds\$($b.Name)"
        } else {
            $p = $Profiles[$b.Launcher]
            $prep = @(); $rt = $p.Rt; $proc = $p.Proc; $dataEnv = $p.DataEnv
            $launcherDir = "builds\$($b.Launcher)"
        }
        $prepScript = if (Test-Path (Join-Path $Kit "$launcherDir\prep.ps1")) { "$launcherDir\prep.ps1" } else { '' }
        [ordered]@{
            name = $b.Name; display = $b.Display; source = $b.Url; version = $s.Ref; commit = $s.Commit
            family = $pk.Family; envPrefix = $pk.Prefix; package = $pk.Package; exe = "target\release\$($pk.Bin).exe"; runExe = $runExe
            launcher = $b.Launcher; prep = (@($prep) -join ' '); rayTracing = $rt; noDriverProfilePatch = $patched
            prefixes = $prefixes; fairReadback = $readback
            setUp = (Get-Date).ToString('s'); ready = $true
        } | ConvertTo-Json | Set-Content $infoFile -Encoding ascii
        $queue += "$($b.Name)|$launcherDir\play.ps1|$proc|$prepScript|1|2400|$dataEnv|$rt"
        Ok "ready (ray tracing switch: $rt)"
    } catch {
        $why = $_.Exception.Message
        Warn "Skipped $($b.Display): $why"
        $skipped += "$($b.Display): $why"
        if (Test-Path $infoFile) { Remove-Item $infoFile -Force }
    }
}

# 8. Queue + PresentMon -----------------------------------------------------------------------------------------
Step 8 'Writing the bench list and getting PresentMon (frame times)'
$head = @(
    '# Made by Setup from the builds you picked (run "1 - Setup.cmd" again to change them).'
    '# Each line runs on Series S and on Series X.'
    '# name|play script|process|preparation script or empty|mandatory (1/0)|world timeout s|data env|ray tracing kind'
)
Set-Content (Join-Path $Kit 'queue.txt') ($head + $queue) -Encoding ascii
Ok "queue.txt: $(@($queue | ForEach-Object { ($_ -split '\|')[0] }) -join ', ')"
$pm = Join-Path $Kit 'tools\PresentMon.exe'
New-Item -ItemType Directory -Force (Split-Path -Parent $pm) | Out-Null
Get-Verified $PresentMon.Url $pm $PresentMon.Sha $PresentMon.What
# Post-check: after the (idempotent, hash-skipped) download the file must exist, match the Intel hash and pass the
# Intel 2.x banner check. Fail loudly, naming the expected path and hash, so a stale FrameView copy can never slip in.
if (-not (Test-Path -LiteralPath $pm)) { Fail "PresentMon missing after download: $pm. Run '1 - Setup.cmd' again." }
if ((Get-FileHash -LiteralPath $pm -Algorithm SHA256).Hash -ne $PresentMon.Sha) {
    Fail "The PresentMon at $pm is not Intel PresentMon 2.6.1 (SHA256 mismatch).`n       Delete it and run Setup again: it re-downloads Intel PresentMon 2.6.1 (SHA256 809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A)."
}
$pmCheck = Test-IntelPresentMon -Path $pm
if (-not $pmCheck.Ok) {
    Fail "The PresentMon at $pm failed the Intel 2.x check: $($pmCheck.Reason)`n       Delete it and run Setup again: it re-downloads Intel PresentMon 2.6.1 (SHA256 809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A)."
}
Ok "PresentMon: Intel 2.6.1 verified ($($pmCheck.Reason))"

Write-Host ''
if ($skipped.Count) {
    Write-Host '  These builds were skipped:' -ForegroundColor Yellow
    $skipped | ForEach-Object { Write-Host "   - $_" -ForegroundColor Yellow }
    Write-Host ''
}
if (-not $queue.Count) { Fail 'None of the picked builds could be set up. See the reasons above.' }
Write-Host "  Setup is done: $($queue.Count) build(s) ready." -ForegroundColor Green
Write-Host ''
Write-Host '  Next:' -ForegroundColor White
Write-Host '   1. Ask the actiVIty team for a run code (it looks like AV-7K3Q-9M2P).'
Write-Host "   2. Double-click ""2 - Run bench.cmd"" when you can leave the PC alone (about 2 hours per build)."
Write-Host ''
