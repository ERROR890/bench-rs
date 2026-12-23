# Dora Bench

Dora Bench is a Windows desktop application for running reproducible game-build benchmarks with the PowerShell Alternate Kit and Intel PresentMon 2.6.1.

Repository: [ERROR890/bench-rs](https://github.com/ERROR890/bench-rs)

## About Dora Bench

Dora Bench is an offline-first desktop benchmarking tool built with Rust and Tauri. It runs local game-build benchmarks without background telemetry; result exports and uploads are manual.

- **Kits:** **Freecam (Default)** flies the same 6-zone VIrage camera route for every build. **Save-Game Kit (kit4)** plays from save games with scripted input: two 180 s warm-ups, then prologue, open world, open world with ray tracing at its lowest, and city, 300 s each. Scripted input can get stuck on scenery or in a scene. The two keep separate results and never run at the same time.
- **Frame capture:** Intel PresentMon integration for ETW-based frame timing.
- **NVIDIA DRS heap profiles:** per-build profiles `Auto (2048 MB)`, `1024 MB`, and `2048 MB`. Dora writes the size to the driver profile of the build when a run starts, which needs administrator rights, and it stays there until changed. The Builds page, the Live Console and the result files show the size that is really active. The Save-Game Kit has a single auto-retry to `2048 MB` and a results-page badge when that retry is used.
- **AMD support:** AMD GPU telemetry compatibility guards and `AMD\DxcCache` shader cache cleanup support.
- **Setup safety:** pre-flight write-permission checks, a OneDrive path warning, and safe atomic git-clone recovery.
- **Release train:** `beta -> rc1 -> rc2 -> stable`, for example `v0.1.0-beta -> v0.1.0-rc1 -> v0.1.0-rc2 -> v0.1.0`.
- **License:** `GPL-3.0-only`. Bundled Intel PresentMon remains MIT licensed.

## Features

- **Alternate Kit runner:** launches Alternate Kit passes through `Start-Bench.ps1` and `run_bench.ps1`, including the extra City pass and warn-only gate/parity receipts.
- **Freecam flights:** the same 6-zone camera flight for every build, at Series S (default) or Series X settings, with FPS per zone, a comparison of your builds and a check of the game's log. See [Freecam](#freecam).
- **Pre-checks:** before a run, Dora looks for things that spoil it, such as a launcher instead of the engine exe, leftover mod loaders in the game folder or a missing `SDL3.dll`. Kit runs only show these as notes.
- **Isolated save handling:** each pass gets a fresh save copy; launchers use the generated `DATA_DIR` and `builds/_auto/larp-play.ps1` handoff without touching personal saves.
- **1 Hz GPU telemetry:** records NVIDIA and AMD telemetry with graceful fallback to Windows GPU counters, selecting the highest-VRAM adapter where multiple GPUs are present.
- **Optional shader-cache wipe:** `-WipeShaderCache` clears known cache folders, including `AMD\DxcCache`, and skips locked files safely.
- **UAC environment forwarding:** all `BENCH_*` variables, including game/build paths and profile settings, are carried across elevation; missing game setup exits non-zero so failed runs are marked failed.
- **Dynamic Results pass pills:** the Results view builds its pass summary from the latest run's actual pass data rather than a fixed pass layout.
- **Live console and archive import:** realistic streaming logs, telemetry updates, gate receipts, and result ZIP import are handled in the app.

## Quick Start

1. Download the latest release from the [Releases page](https://github.com/ERROR890/bench-rs/releases).
2. Extract the archive, right-click `Dora-Bench.exe` and choose **Run as administrator**. Instead, you can click **Allow without admin** in **Settings** once, which adds your account to **Performance Log Users**, and sign in to Windows again. PresentMon needs one of these to record frame times, so Dora does not start a run without it.
3. Add or select a build in **Benchmarks**, then click **Run Selected**.
4. Inspect completed results and gate/parity warnings in **Results** and **Gates & Logs**.

## Freecam

Freecam uses [VIrage](https://github.com/ERROR890/vIrager), a modified fork of upstream VIrage 0.7.3 by The VIrage Team (GPL-3.0-or-later) and not an official VIrage release. The release zip contains version `0.1.0+dora.1` (tag `v0.1.0-dora.1`) in the `virage` folder (its sources are attached to each release, and `virage/CHANGES-DORA.md` lists the changes). Dora never downloads it.

1. Keep the `virage` folder beside `Dora-Bench.exe` and open **Freecam**. To use another copy of VIrage, enter its folder there and press **Save**.
2. Choose a build that is already built, the console settings and the frame rate cap, then press **Start Flight**.

Flights go on through hitches:

- A zone stops counting only when a disturbance lasts 5 seconds, such as a freeze, a camera that stands still or background load over 25% CPU or 30% GPU.
- When the game hitches or the picture falls behind the route, the camera slows down and then returns to its normal speed. A zone can take up to 20 seconds longer for it. A lost camera is switched on again.
- The flight ends when the game exits or shows no frame for 20 seconds.

Every flight records its VIrage version. Dora compares only flights with the same console settings, frame rate cap and VIrage version. With your own copy of the official VIrage 0.7.3, its rules apply: about a second of freeze or lost camera can end the flight.

Every flight also gets a results ZIP in `freecam\zips` in your build destination, whether it finished, failed or was cancelled. It holds `freecam.json`, and `run.json`, `victory.log` and the measurements of each part, flat at the ZIP root. It also has `build-info.json` and `pc-info.json` at the root, like Save-Game Kit results, so upload bots can identify the build and PC. The Live Console and **Results** show its path. Names of accounts and home folders are taken out of the copies in the ZIP as far as Dora recognizes them, so check it before you share it.

Freecam can only measure builds that show their frames through DirectX. For a Vulkan build, such as qfv, Dora says so and does not start the flight. Use Save-Game Kit (kit4) for it.

VIrage flags a flight when other programs load the PC too much. Essential Windows background services such as Windows Defender do not count as background load in Dora, so VIrage's own `run.json` can still say `contaminated` for a flight that Dora shows as complete.

Dora clears only the freecam shader cache of that build, flies once to compile the shaders, then flies again and measures. Results, logs and the check of the log are saved in `freecam` in your build destination. Freecam results are separate from kit results and are never uploaded.

## Requirements

- Windows 10 or Windows 11 with WebView2.
- Administrator rights or membership in **Performance Log Users** for PresentMon ETW capture.
- NVIDIA, AMD, or Intel GPU drivers as appropriate for the selected build.
- Recommended for Freecam: 32 GB of RAM and a graphics card with 12 GB of video memory for Series S settings, or 16 GB for Series X settings. With less, the game can stutter or crash.

## Build from Source

Prerequisites: Rust/Cargo, Node.js (for the frontend syntax check), and optionally the Tauri CLI (`cargo install tauri-cli`).

```powershell
cargo check
node --check ui/app.js
cargo build --release -p bench-studio
```

Without the Tauri CLI, run `cargo run -p bench-studio` for a development launch. The frontend is plain static HTML/CSS/JS in `ui/`, embedded through `frontendDist` in `src-tauri/tauri.conf.json`; there is no npm build step.

## Versioning and Releases

Pre-release test builds keep the upcoming stable release number and advance only the pre-release suffix:

`0.1.0-beta -> 0.1.0-rc1 -> 0.1.0-rc2 -> 0.1.0`

The upcoming pre-release target is `0.2.0-rc3a`. Beta and release candidate builds do not increment the minor or patch number. Keep the version synchronized in `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, and the `bench-studio` entry in `Cargo.lock`.

## In-app updates

**Settings > App Updates** has a manual **Check for updates** button. Dora Bench makes no update request on startup or in the background. Pressing the button downloads `latest.json` from the `updater` branch of the repository, checks the signed portable release archive, and offers **Install update and restart**. Installing waits until no run or build is active, replaces the files in the Dora Bench folder, and restarts `Dora-Bench.exe`.

Signing key setup (the private key stays out of the repository and outside release zips):

```powershell
# One time: create a key pair and put its public key in src-tauri/tauri.conf.json
npx --yes @tauri-apps/cli@2 signer generate -w <private-key-path>

# After building a release ZIP
npx --yes @tauri-apps/cli@2 signer sign --private-key-path <private-key-path> --app-version <version> Dora-Bench-<version>-win-x64.zip
python tools/package.py manifest Dora-Bench-<version>-win-x64.zip Dora-Bench-<version>-win-x64.zip.sig out
```

Attach `latest.json` to the `updater` branch so `https://raw.githubusercontent.com/ERROR890/bench-rs/updater/latest.json` points at the new release asset and signature. Keep the release ZIP itself attached to its tagged GitHub release.

## Troubleshooting & Notes

- **Force a specific Direct3D adapter:** set `BENCH_ENV=LARP_D3D12_ADAPTER=<name>` before launching or in the project environment.
- **Dry run without ETW:** opt in with `BENCH_ALLOW_NO_ETW=1` when testing pipeline flow without frame capture.
- **Console windows:** background telemetry helpers, preload scripts, and launcher wrappers are launched hidden; keep live logs visible in the app's **Live Console**.
- **Failed runs:** incomplete or cancelled runs are quarantined under `failed_runs/`; check the Gates & Logs view and `%TEMP%\DoraBench` logs for details.
- **Privacy:** result ZIPs scrub Windows user-profile paths, account names, and machine names from packed logs and JSON before archiving.
- **Report a problem:** **Report Issue** opens a pre-filled GitHub issue in your browser and copies the full log. User names, computer names, e-mail addresses and secrets are taken out. Dora sends nothing itself: read the text, then submit it on GitHub.
- **Kit scripts:** `assets/kit3` is the bundled Alternate Kit source; keep `assets/activity-bench-kit.zip` in sync after editing kit scripts.

## License

Copyright (C) 2026 ERROR890

Dora Bench is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License, version 3 only (`GPL-3.0-only`). It is distributed without any warranty. See [LICENSE](LICENSE) for the full text.

**ScikuVRC** created the original [LUNA Benchmark Studio](https://github.com/ScikuVRC/luna-benchmark-studio). Dora Bench grew out of that app; its code here is our own.

The release zip also holds Dora's modified fork of [VIrage](https://github.com/ERROR890/vIrager) (version `0.1.0+dora.1`, tag `v0.1.0-dora.1`), based on upstream VIrage 0.7.3 by The VIrage Team (GPL-3.0-or-later), a separate program that Dora starts for freecam flights. Its licenses are in `virage/licenses`, and its sources are attached to each release. Its addresses of the game's script functions come from the GTA VI NativeDB of [ScriptHook VI](https://github.com/modpapi/scripthook-vi) (CC BY 4.0).

Bundled third-party files keep their own licenses: the Alternate Kit files under `assets/kit3` that come from the actiVIty program's kit, including its save files, and Intel PresentMon (`assets/kit3/tools/PresentMon.exe`, MIT license, copyright Intel Corporation).
