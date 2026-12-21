# Writes results\pc-info.json: the parts that decide the numbers (CPU, GPU, driver, RAM, Windows), so results from
# different PCs can be compared. No user name, PC name, serial numbers or other personal details.
. (Join-Path $PSScriptRoot '..\config.ps1')
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$gpus = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Basic Display|Virtual|Remote' })
$os = Get-CimInstance Win32_OperatingSystem
$ram = (Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory
$sticks = @(Get-CimInstance Win32_PhysicalMemory)
$nvCmd = Get-Command nvidia-smi -ErrorAction SilentlyContinue
$nv = if ($nvCmd) {
    $r = Invoke-HiddenProcess -FilePath $nvCmd.Path -Arguments @('--query-gpu=name,memory.total,driver_version', '--format=csv,noheader') -TimeoutMs 5000
    if ($r -and $r.ExitCode -eq 0) { $r.StdOut.Trim() }
}
$info = [ordered]@{
    cpu = $cpu.Name.Trim(); cores = $cpu.NumberOfCores; threads = $cpu.NumberOfLogicalProcessors
    gpus = @($gpus | ForEach-Object { [ordered]@{ name = $_.Name; driver = $_.DriverVersion } })
    nvidiaSmi = if ($nv) { "$nv".Trim() } else { $null }
    ramGb = [math]::Round($ram / 1GB, 1); ramSpeedMhz = ($sticks | Measure-Object Speed -Maximum).Maximum
    windows = "$($os.Caption) $($os.Version)"
    laptop = [bool](Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue)
    presentMon = [bool](Test-Path $BenchPresentMon)
    kitDate = '2026-12-19'
}
New-Item -ItemType Directory -Force (Join-Path $Kit 'results') | Out-Null
$info | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $Kit 'results\pc-info.json') -Encoding ascii
$info | ConvertTo-Json -Depth 4
