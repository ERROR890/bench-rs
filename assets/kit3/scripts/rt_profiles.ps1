# Ray tracing for a bench run (rule since 2026-12-08: runs use ray tracing on where the build has it, and one
# extra open-world pass measures it off). Dot-source, then Get-RtSetup <kind> <on|off>.
# Kinds (the queue line's last field):
#   larp-ini     cnf, vodka, gwh-larp and other larp builds: the title's own RT settings in the save copy's
#                <save-id>\settings.ini (no environment variable for them). No real off: "off" = the lowest.
#   victory-rt   OceanDrive-style VICTORY_BVH_QUALITY / VICTORY_RT_* variables (same values, no real off).
#   env:NAME=ON/OFF  a build with a real switch: env:LARP_RAY_TRACING=full/off (GIMZZY),
#                env:VICTORY_HW_RT=1/0 (Dora and VIctory forks with hwrt.rs), env:JAXE_HW_RT=1/0 (jaxe).
#   none         no ray tracing switch known: runs as the build ships, no off pass.
# "On" is high, not ultra: ultra BVH does not fit an 8 GB card next to the game.
function Get-RtSetup([string]$Kind, [ValidateSet('on', 'off')][string]$State) {
    $hi = $State -eq 'on'
    $q = if ($hi) { 'high' } else { 'low' }; $sw = if ($hi) { 'on' } else { 'off' }
    switch -regex ($Kind) {
        '^larp-ini$' {
            return @{ Env = @(); Ini = [ordered]@{ bvh_quality = $q; rt_directional_shadows = $q; rt_local_shadows = $q; rt_lod_light_shadows = $sw; rt_dynamic_shadows = $sw }
                Label = $(if ($hi) { 'on (high)' } else { 'lowest (this build has no off switch)' }) }
        }
        '^victory-rt$' {
            return @{ Env = @("VICTORY_BVH_QUALITY=$q", "VICTORY_RT_DIRECTIONAL_SHADOWS=$q", "VICTORY_RT_LOCAL_SHADOWS=$q", "VICTORY_RT_LOD_LIGHT_SHADOWS=$sw", "VICTORY_RT_DYNAMIC_SHADOWS=$sw"); Ini = $null
                Label = $(if ($hi) { 'on (high)' } else { 'lowest (this build has no off switch)' }) }
        }
        '^env:([A-Z0-9_]+)=([^/]*)/(.*)$' {
            $v = if ($hi) { $Matches[2] } else { $Matches[3] }
            return @{ Env = @("$($Matches[1])=$v"); Ini = $null; Label = $State }
        }
        default { return @{ Env = @(); Ini = $null; Label = 'as the build ships (no switch known)' } }
    }
}

# Writes the given keys into a larp save copy's settings.ini (the bench's copy, never the user's): replaces a
# key's line, or adds it. A missing file gets just these keys; the build fills in the rest with its defaults.
function Set-LarpIni([string]$DataDir, $Keys) {
    if (-not $Keys) { return }
    $dataRoot = Get-ChildItem -LiteralPath $DataDir -Directory -Force -ErrorAction SilentlyContinue | Select-Object -First 1
    $f = if ($dataRoot) { Join-Path $dataRoot.FullName 'settings.ini' } else { Join-Path $DataDir 'settings.ini' }
    New-Item -ItemType Directory -Force (Split-Path $f) | Out-Null
    $lines = [System.Collections.Generic.List[string]]::new(); if (Test-Path $f) { $lines.AddRange([string[]]@(Get-Content $f)) }
    foreach ($k in $Keys.Keys) {
        $i = $lines.FindIndex([Predicate[string]] { param($l) $l -match "^\s*$k\s*=" })
        if ($i -ge 0) { $lines[$i] = "$k = $($Keys[$k])" } else { $lines.Add("$k = $($Keys[$k])") }
    }
    $lines | Set-Content $f -Encoding ascii
}
