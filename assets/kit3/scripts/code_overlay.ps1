# Shows the run code and the time in a small box on top of the game window for the whole pass, so every
# screenshot carries them (bench.ps1 starts it and closes it). The box never takes focus or keyboard input.
# The code proves the run was made after the code was issued: a run from before has no code in its pictures.
param([Parameter(Mandatory)][string]$Code, [Parameter(Mandatory)][int]$GamePid)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
if (-not ('BenchCodeForm' -as [type])) {
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing @'
using System;
using System.Windows.Forms;
using System.Runtime.InteropServices;
public class BenchCodeForm : Form {
    protected override bool ShowWithoutActivation { get { return true; } }
    protected override CreateParams CreateParams {
        get {
            CreateParams p = base.CreateParams;
            p.ExStyle |= 0x08000000 | 0x00000080 | 0x00000008 | 0x00000020; // NOACTIVATE, TOOLWINDOW, TOPMOST, TRANSPARENT (clicks pass)
            return p;
        }
    }
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
}
'@
}
$f = New-Object BenchCodeForm
$f.FormBorderStyle = 'None'; $f.ShowInTaskbar = $false; $f.TopMost = $true; $f.StartPosition = 'Manual'
$f.BackColor = [Drawing.Color]::Black; $f.ForeColor = [Drawing.Color]::Yellow; $f.Opacity = 0.85
$f.Size = New-Object Drawing.Size 330, 26
$l = New-Object Windows.Forms.Label
$l.Dock = 'Fill'; $l.Font = New-Object Drawing.Font 'Consolas', 11, ([Drawing.FontStyle]::Bold); $l.TextAlign = 'MiddleCenter'
$f.Controls.Add($l)
$t = New-Object Windows.Forms.Timer; $t.Interval = 500
$t.Add_Tick({
    $p = Get-Process -Id $GamePid -ErrorAction SilentlyContinue
    if (-not $p) { $f.Close(); return }
    $l.Text = "actiVIty $Code  $(Get-Date -Format 'HH:mm:ss')"
    $h = $p.MainWindowHandle
    if ($h -ne [IntPtr]::Zero) {
        $r = New-Object BenchCodeForm+RECT
        if ([BenchCodeForm]::GetWindowRect($h, [ref]$r)) {
            # Lower-left corner inside the game window, clear of the title bar; HWND_TOPMOST, SWP_NOSIZE|SWP_NOACTIVATE.
            [void][BenchCodeForm]::SetWindowPos($f.Handle, [IntPtr](-1), $r.L + 12, $r.B - 46, 0, 0, 0x0001 -bor 0x0010)
        }
    }
})
$t.Start()
[Windows.Forms.Application]::Run($f)
