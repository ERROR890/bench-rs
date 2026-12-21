# Fair test: image detail of every screenshot of a run, measured the same way for every build: the shot is made
# grey and 1280 wide, then the mean edge strength (Laplacian) is taken for the whole picture and for each of 16
# regions (4x4). Lower texture detail, blur, missing effects or a smaller render size all lower it.
# Writes <tag>.shots.json per pass (shots_<tag>\*.png). compare_fair.py compares builds of the same console.
param([Parameter(Mandatory)][string]$Run)
Add-Type -AssemblyName System.Drawing
if (-not ('FairShot' -as [type])) {
Add-Type -ReferencedAssemblies System.Drawing @'
using System; using System.Drawing; using System.Drawing.Imaging; using System.Runtime.InteropServices;
public static class FairShot {
    public static double[] Detail(string path) {
        using (var src = Image.FromFile(path)) {
            int w = 1280, h = (int)Math.Round(src.Height * 1280.0 / src.Width);
            using (var bmp = new Bitmap(src, w, h)) {
                var d = bmp.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.ReadOnly, PixelFormat.Format24bppRgb);
                var px = new byte[d.Stride * h]; Marshal.Copy(d.Scan0, px, 0, px.Length); bmp.UnlockBits(d);
                var g = new double[w * h];
                for (int y = 0; y < h; y++) for (int x = 0; x < w; x++) { int i = y * d.Stride + x * 3; g[y * w + x] = 0.114 * px[i] + 0.587 * px[i + 1] + 0.299 * px[i + 2]; }
                var r = new double[17]; var n = new int[17];
                for (int y = 1; y < h - 1; y++) for (int x = 1; x < w - 1; x++) {
                    double l = Math.Abs(4 * g[y * w + x] - g[y * w + x - 1] - g[y * w + x + 1] - g[(y - 1) * w + x] - g[(y + 1) * w + x]);
                    int k = 1 + Math.Min(3, y * 4 / h) * 4 + Math.Min(3, x * 4 / w);
                    r[0] += l; n[0]++; r[k] += l; n[k]++;
                }
                for (int k = 0; k < 17; k++) r[k] = n[k] > 0 ? Math.Round(r[k] / n[k], 3) : 0;
                return r;
            }
        }
    }
}
'@
}
foreach ($d in Get-ChildItem $Run -Directory -Filter 'shots_*') {
    $tag = $d.Name.Substring(6)
    $rows = @(foreach ($f in Get-ChildItem $d.FullName -Filter *.png | Sort-Object Name) {
        try { $v = [FairShot]::Detail($f.FullName); [ordered]@{ shot = $f.Name; detail = $v[0]; regions = @($v[1..16]) } } catch { }
    })
    $vals = @($rows | ForEach-Object { $_.detail } | Sort-Object)
    $med = if ($vals.Count) { $vals[[math]::Floor($vals.Count / 2)] } else { $null }
    [ordered]@{ tag = $tag; shots = $rows.Count; median_detail = $med; per_shot = $rows } | ConvertTo-Json -Depth 4 |
        Set-Content "$Run\$tag.shots.json" -Encoding ascii
    "shots ${tag}: $($rows.Count), median detail $med"
}
