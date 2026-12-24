# Memory watchdog: stops a build that is about to use up all the PC's memory, which can freeze Windows for hours
# (13 Dec 2026, Luna on Series X). run_bench.ps1 starts it; it ends by itself when the bench ends.
# It only ever stops a build being benched: a program named in queue.txt that runs from the work folder, or the game
# process bench.ps1 wrote down in memguard.pid. The limits are in fair\memory.json (the Python kit reads the same file).
# After a stop it writes OOM-KILL, which run_bench.ps1 reads: that console's result is then "ran out of memory".
# Heartbeat: memguard.alive is written every second.
#   -Replay "free:left,free:left,...": no watching, only says what it would do with these readings (MB, two a second).
param([int]$ParentPid = 0, [string]$Replay = '')
$ErrorActionPreference = 'Continue'
. (Join-Path $PSScriptRoot '..\config.ps1')
$limits = Get-Content (Join-Path $Kit 'fair\memory.json') -Raw | ConvertFrom-Json
$step = 0.5
$script:recent = New-Object System.Collections.Generic.List[double]   # free memory, the last 2 s
$script:recentLeft = New-Object System.Collections.Generic.List[double]   # and what was left to hand out
$script:lowFor = 0.0
# Why the build has to stop, or nothing. Same rule as MemoryRule in universal\fair_mode.py.
function Test-Memory([double]$free, [double]$left) {
    $script:recent.Add($free); while ($script:recent.Count -gt 5) { $script:recent.RemoveAt(0) }
    $script:recentLeft.Add($left); while ($script:recentLeft.Count -gt 5) { $script:recentLeft.RemoveAt(0) }
    if ($free -lt $limits.free_low_mb) { $script:lowFor += $step } else { $script:lowFor = 0.0 }
    if ($free -lt $limits.free_critical_mb) { return "only $([int]$free) MB of memory free" }
    if ($script:lowFor -ge $limits.free_low_seconds) { return "under $($limits.free_low_mb) MB of memory free for $($limits.free_low_seconds) s" }
    if ($free -lt $limits.falling_below_mb) {
        if ($left -lt $limits.commit_left_mb) { return "only $([int]$free) MB of memory free and $([int]$left) MB left to hand out" }
        if ($script:recent.Count -ge 3) {
            $perSecond = ($script:recent[0] - $free) / (($script:recent.Count - 1) * $step)
            # A build that uses memory up takes it from what is left to hand out too; a passing dip does not.
            $takenPerSecond = ($script:recentLeft[0] - $left) / (($script:recentLeft.Count - 1) * $step)
            if ($perSecond -gt 0 -and $takenPerSecond -ge $perSecond / 2 -and ($free - $perSecond * $limits.falling_look_ahead_seconds) -lt 0) {
                return "$([int]$free) MB of memory free and falling $([int]$perSecond) MB a second"
            }
        }
    }
}
if ($Replay) {
    $i = 0
    foreach ($r in $Replay -split ',') { $f, $l = $r -split ':'; $i++; $why = Test-Memory ([double]$f) ([double]$l); if ($why) { "STOP at reading ${i}: $why"; exit } }
    'no stop'; exit
}
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class KitMemory {
    [StructLayout(LayoutKind.Sequential)] struct Status {
        public uint Length, Load; public ulong TotalPhys, FreePhys, TotalCommit, FreeCommit, TotalVirtual, FreeVirtual, FreeExtended; }
    [DllImport("kernel32.dll")] static extern bool GlobalMemoryStatusEx(ref Status s);
    public static long[] Read() { var s = new Status(); s.Length = (uint)Marshal.SizeOf(typeof(Status));
        return GlobalMemoryStatusEx(ref s) ? new long[] { (long)(s.FreePhys >> 20), (long)(s.FreeCommit >> 20) } : null; }
}
'@
$alive = Join-Path $Kit 'memguard.alive'; $marker = Join-Path $Kit 'OOM-KILL'; $log = Join-Path $Kit 'memguard.log'
$quit = Join-Path $Kit 'memguard.quit'; $pidFile = Join-Path $Kit 'memguard.pid'
Remove-Item $quit -Force -ErrorAction SilentlyContinue
try { (Get-Process -Id $PID).PriorityClass = 'High' } catch {}
function Say([string]$s) { for ($i = 0; $i -lt 5; $i++) { try { [IO.File]::AppendAllText($log, "$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') $s`r`n"); return } catch { Start-Sleep -Milliseconds 200 } } }
function Get-BenchedBuilds {
    $names = @(Get-Content (Join-Path $Kit 'queue.txt') -ErrorAction SilentlyContinue | Where-Object { $_ -and -not $_.StartsWith('#') } | ForEach-Object { ($_ -split '\|')[2] } | Where-Object { $_ } | Select-Object -Unique)
    $root = $BuildsDir.TrimEnd('\') + '\'
    # The game itself can have another name than the program in the queue, which may only be its launcher.
    $id, $name = "$(Get-Content $pidFile -ErrorAction SilentlyContinue | Select-Object -First 1)" -split ' ', 2
    $game = if ($id -match '^\d+$' -and $name) { Get-Process -Id $id -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -eq $name } }
    $queued = if ($names.Count) { Get-Process $names -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($root, 'OrdinalIgnoreCase') } }
    @($game) + @($queued) | Where-Object { $_ } | Sort-Object Id -Unique
}
Say "watchdog started (pid $PID, bench pid $ParentPid)"
$tick = 0
while ($true) {
    if ((Test-Path $quit) -or ($ParentPid -and -not (Get-Process -Id $ParentPid -ErrorAction SilentlyContinue))) { break }
    $m = [KitMemory]::Read()
    if ($m) {
        if ($tick++ % 2 -eq 0) { try { [IO.File]::WriteAllText($alive, "$(Get-Date -Format s) free=$($m[0]) left=$($m[1])") } catch {} }
        $why = Test-Memory $m[0] $m[1]
        if ($why) {
            $victims = @(Get-BenchedBuilds)
            if ($victims.Count) {
                $what = ($victims | ForEach-Object { "$($_.Name) pid $($_.Id) $([int]($_.PrivateMemorySize64 / 1MB)) MB" }) -join '; '
                # The marker first: run_bench must find it as soon as the game is gone.
                [IO.File]::WriteAllText($marker, "$(Get-Date -Format s)`r`nreason: $why`r`nfree_ram_mb: $($m[0])`r`ncommit_left_mb: $($m[1])`r`nstopped: $what")
                foreach ($v in $victims) { try { $v.Kill() } catch {} }
                Say "STOPPED ($why): $what"
                Start-Sleep -Seconds 3
            }
            $script:recent.Clear(); $script:recentLeft.Clear(); $script:lowFor = 0.0
        }
    }
    Start-Sleep -Milliseconds ([int]($step * 1000))
}
Remove-Item $alive, $quit -Force -ErrorAction SilentlyContinue
Say 'watchdog ended with the bench'
