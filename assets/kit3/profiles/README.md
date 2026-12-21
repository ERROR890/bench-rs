# NVIDIA shader heap profiles (NVIDIA Profile Inspector `.nip` templates)

Used by `scripts\run_bench.ps1 -NvidiaHeapMb 1024|2048`; `heap_default.nip` restores the driver default.

## Basis

- **SettingID: `0x001ABC0F` (decimal `1752079`)** — NVIDIA Profile Inspector `Reference.xml`
  ("Experimental - The amount of VA space in bytes reserved for the shader heap"). The same DRS setting ID is
  already read by the project's earlier FAIRkit runner (`.orch\kit\run_fairbench.ps1`, `shaderHeapMiB`), where an
  unset value is reported as `default_512`.
- **Value is bytes**, a multiple of 64 KiB: `0` = driver/runtime default (the Reference's `OverrideDefault` is
  `0x0`; DX11 uses 256 MiB and DX12 512 MiB selected at runtime), `1024 MiB = 0x40000000 = 1073741824`,
  `2048 MiB = 0x80000000 = 2147483648`.
- **Format**: NPI `.nip` XML (`ArrayOfProfile` / `Profile` / `Executeables` / `Settings` / `ProfileSetting`), with
  `SettingID` and `SettingValue` decimal and `ValueType` `Dword`.
- **ProfileName `Base Profile`** is NVIDIA's global profile, so the override applies to every build executable
  without knowing its name. Import with `-silentImport -mergeImport` (NPI 3.x) so only setting `0x001ABC0F` is
  touched: plain `-silentImport` uses Replace mode and resets the whole Base Profile. `run_bench.ps1` always
  imports `heap_default.nip` in a `finally` block so the override never leaks to the next build.
