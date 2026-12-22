# ---- Added by Dora Bench ----------------------------------------------------------------------------------------
# These wrap the kit's functions above. The kit's own versions stay in the two variables.
$DoraKitCompile = ${function:Invoke-Cargo}
$DoraKitDownload = ${function:Get-Verified}
if (Test-Path -LiteralPath (Join-Path $Kit 'scripts\viper-link.ps1')) { . (Join-Path $Kit 'scripts\viper-link.ps1') }

# Tries curl first: it resumes and retries. The kit's function then finds the file ready, or downloads it itself.
function Get-Verified([string]$url, [string]$file, [string]$sha, [string]$what) {
    if (-not (Test-Hash $file $sha)) {
        $ErrorActionPreference = 'Continue'
        $side = "$file.dora"
        foreach ($resume in $true, $false) {
            $from = @(if ($resume) { '--continue-at', '-' })
            if (-not $resume) { Remove-Item -LiteralPath $side -Force -ErrorAction SilentlyContinue }
            Info "Downloading $what with curl ..."
            & curl.exe --silent --show-error --fail --location --retry 4 --connect-timeout 20 @from --output $side $url 2>&1 | ForEach-Object { Info "$_" }
            if (Test-Hash $side $sha) { Move-Item -LiteralPath $side -Destination $file -Force; break }
        }
        Remove-Item -LiteralPath $side -Force -ErrorAction SilentlyContinue
        $ErrorActionPreference = 'Stop'
    }
    & $DoraKitDownload $url $file $sha $what
}

# libdeflate stops with error C1189 on compilers that default to an older C. A second try asks for C11.
function Invoke-Cargo([string]$src, [string]$pkg, [string]$blog, [bool]$locked) {
    Write-Host "       compiling $pkg ..."
    $code = & $DoraKitCompile $src $pkg $blog $locked
    if ($code -eq 0 -or -not (Test-Path -LiteralPath $blog)) { return $code }
    $said = [IO.File]::ReadAllText($blog)
    if (-not ($said.Contains('libdeflate-sys') -and $said.Contains('C1189') -and $said.Contains('C11 or later'))) { return $code }
    Info 'libdeflate needs C11 here; compiling again with /std:c11 ...'
    Copy-Item -LiteralPath $blog -Destination "$blog.first" -Force
    $flags = $env:CFLAGS_x86_64_pc_windows_msvc
    $env:CFLAGS_x86_64_pc_windows_msvc = "$flags /std:c11".Trim()
    try { & $DoraKitCompile $src $pkg $blog $locked }
    finally { $env:CFLAGS_x86_64_pc_windows_msvc = $flags }
}

# Compiles with the project's lock file, and without it when the file is out of date. Returns the exit code.
function Invoke-DoraCompile([string]$tree, [string]$package, [string]$log) {
    $code = Invoke-Cargo $tree $package $log $true
    if ($code -ne 0 -and (Select-String -LiteralPath $log -Pattern 'lock file', '--locked' -SimpleMatch -Quiet -ErrorAction SilentlyContinue)) {
        $code = Invoke-Cargo $tree $package $log $false
    }
    $code
}

# Kits with a viper-link script compile their mod hook into the game. Returns the hook if it went in.
function Add-DoraHook([string]$tree, [string]$package, [string]$prefix) {
    if (-not (Get-Command Add-ViperLink -ErrorAction SilentlyContinue)) { return }
    $hook = Add-ViperLink $tree $package $prefix
    if ($hook.Added) { Ok "mod hook added to $package"; return $hook }
    Warn "no mod hook in ${package}: $($hook.Why)"
}

# Some VIctory builds carry their engine as a second project in larp\. The kit compiles only the first one.
function Build-DoraEngine([string]$tree, [string]$name, [string]$prefix) {
    $engine = Join-Path $tree 'larp'
    foreach ($file in 'Cargo.toml', 'apps\larp\Cargo.toml') {
        if (-not (Test-Path -LiteralPath (Join-Path $engine $file))) { return }
    }
    $log = Join-Path $BuildsDir "logs\build-$name-engine.log"
    $hook = Add-DoraHook $engine 'larp' $prefix
    $code = Invoke-DoraCompile $engine 'larp' $log
    if ($code -ne 0 -and $hook) {
        Warn 'the engine does not compile with the mod hook; trying without it'
        Undo-ViperLink $hook
        $code = Invoke-DoraCompile $engine 'larp' $log
    }
    if ($code -ne 0) {
        Get-Content -LiteralPath $log -Tail 40 -ErrorAction SilentlyContinue | Write-Host
        throw "the engine in its larp folder didn't compile. All output is in $log."
    }
    Ok 'compiled the engine in its larp folder too'
}
