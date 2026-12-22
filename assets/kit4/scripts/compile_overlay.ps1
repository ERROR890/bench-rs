# Shows "Compiling shaders" at the top of the screen while a build is making shaders and has no game window:
# during its preparation step, or before a pass's window opens (run_bench.ps1 starts it for both and closes it).
# Once the game has a window the box stays away. It never takes focus or clicks, and is left out of screen captures.
param([Parameter(Mandatory)][string]$Proc, [Parameter(Mandatory)][string]$LogDir, [Parameter(Mandatory)][int]$OwnerPid,
    [switch]$Prep,         # the preparation step: follow prep.log, with no game window
    [switch]$Capturable)   # test hook: let screenshots see the box
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing @'
using System;
using System.Windows.Forms;
using System.Runtime.InteropServices;
public class BenchCompileForm : Form {
    protected override bool ShowWithoutActivation { get { return true; } }
    protected override CreateParams CreateParams {
        get {
            CreateParams p = base.CreateParams;
            p.ExStyle |= 0x08000000 | 0x00000080 | 0x00000008 | 0x00000020; // NOACTIVATE, TOOLWINDOW, TOPMOST, TRANSPARENT (clicks pass)
            return p;
        }
    }
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool SetWindowDisplayAffinity(IntPtr h, uint affinity);
}
'@

# How many pipelines or compiles the last report in a log says are still running; -1 when it has none.
function Get-Compiling([string]$path) {
    $fs = $null
    try {
        $fs = [IO.File]::Open($path, 'Open', 'Read', 'ReadWrite')
        $null = $fs.Seek(-[math]::Min($fs.Length, 65536), 'End')
        # prep.log is UTF-16 (PowerShell's redirection): dropping the zero bytes reads either encoding.
        $text = (New-Object IO.StreamReader $fs).ReadToEnd() -replace '\x00|\x1b\[[0-9;]*m', ''
    } catch { return -1 } finally { if ($fs) { $fs.Dispose() } }
    # larp family: "(63044 being made)" in a run, "PROGRESS 17856/26858" in preparation;
    # victory family: "compiles: 12 running".
    $hits = [regex]::Matches($text, '\((\d+) being made\)|compiles: (\d+) running|PROGRESS (\d+)/(\d+)')
    if (-not $hits.Count) { return -1 }
    $last = $hits[$hits.Count - 1]
    if ($last.Groups[3].Success) { return [int]$last.Groups[4].Value - [int]$last.Groups[3].Value }
    [int]"$($last.Groups[1].Value)$($last.Groups[2].Value)"
}

$f = New-Object BenchCompileForm
$f.FormBorderStyle = 'None'; $f.ShowInTaskbar = $false; $f.TopMost = $true; $f.StartPosition = 'Manual'
$f.BackColor = [Drawing.Color]::Black; $f.ForeColor = [Drawing.Color]::White; $f.Opacity = 0.85
$f.Size = New-Object Drawing.Size 360, 34
$l = New-Object Windows.Forms.Label
$l.Dock = 'Fill'; $l.Font = New-Object Drawing.Font 'Segoe UI', 12, ([Drawing.FontStyle]::Bold); $l.TextAlign = 'MiddleCenter'
$f.Controls.Add($l)
if (-not $Capturable) { [void][BenchCompileForm]::SetWindowDisplayAffinity($f.Handle, 0x11) }   # WDA_EXCLUDEFROMCAPTURE

$t = New-Object Windows.Forms.Timer; $t.Interval = 500
$t.Add_Tick({
    if (-not (Get-Process -Id $OwnerPid -ErrorAction SilentlyContinue)) { [Windows.Forms.Application]::ExitThread(); return }
    $game = Get-Process -Name $Proc, 'ReVIve' -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }
    $left = -1
    if ($Prep) {
        # No prep.log: this build has no preparation command.
        $log = Join-Path $LogDir 'prep.log'
        $busy = Test-Path -LiteralPath $log
        if ($busy) { $left = Get-Compiling $log }
    } else {
        foreach ($name in 'play.log.err', 'play.log') { if ($left -lt 0) { $left = Get-Compiling (Join-Path $LogDir $name) } }
        $busy = $left -gt 0
    }
    if ($game -or -not $busy) {
        if ($f.Visible) { $f.Hide() }
        return
    }
    $l.Text = if ($left -gt 0) { 'Compiling shaders ({0:N0} left)' -f $left } else { 'Compiling shaders' }
    if (-not $f.Visible) { $f.Show() }
    # HWND_TOPMOST, SWP_NOSIZE|SWP_NOACTIVATE.
    $screen = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    [void][BenchCompileForm]::SetWindowPos($f.Handle, [IntPtr](-1), [int]($screen.Left + ($screen.Width - $f.Width) / 2), $screen.Top + 12, 0, 0, 0x0001 -bor 0x0010)
})
$t.Start()
[Windows.Forms.Application]::Run()
