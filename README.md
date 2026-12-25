<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.svg">
    <img src="docs/assets/banner-light.svg" alt="meridian - Clean-room benchmarking suite in Rust" width="100%">
  </picture>
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: GPL-3.0-only" src="https://img.shields.io/badge/license-GPL--3.0--only-0f766e?style=flat-square"></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-stable-334155?style=flat-square">
  <img alt="Tauri 2" src="https://img.shields.io/badge/Tauri-2-334155?style=flat-square">
  <img alt="Platform: Windows" src="https://img.shields.io/badge/platform-Windows-334155?style=flat-square">
</p>

**Uniform benchmarking & parity verification.**

Meridian measures game builds under one published set of rules and checks from each build's own log that it followed them. It is a neutral, reproducible and open standard for the scene: the same route, the same settings and the same checks for every build, with nothing hidden and no favourites. The code, the rules and the checks are in this repository under `GPL-3.0-only`.

Meridian was called **Dora Bench** until v0.2.0-rc3a. See [Coming from Dora Bench](#coming-from-dora-bench).

- **Neutral:** no build gets its own rules. A build that cannot follow one is marked, not excused.
- **Reproducible:** every result names its rules version, console settings, frame rate cap, tool version and build commit. Results with different ones are not compared.
- **Verified:** a gate receipt says what the log proves and what it does not.
- **Offline first:** no telemetry and no automatic network requests. You upload result files yourself, if you want to.

Meridian runs on Windows and has two kits. They keep separate results and never run at the same time:

- **Freecam (default)** flies the same 6-zone camera route for every build. See [Freecam](#freecam).
- **Activity Kit** plays from save games with scripted input: two 180 s warm-ups, then prologue, open world, open world with ray tracing at its lowest, and city, 300 s each. Scripted input can get stuck on scenery or in a scene.

## Quick Start

1. Download the latest release from the [Releases page](https://github.com/ERROR890/meridian/releases). Take `Meridian-<version>-win-x64.zip`; the `-update-` zip is for the in-app updater.
2. Extract the archive and start `Meridian.exe`. The Activity Kit also needs the right to record frame times: right-click `Meridian.exe` and choose **Run as administrator**, or click **Allow without admin** in **Settings** once, which adds your account to **Performance Log Users**, and sign in to Windows again.
3. Add or select a build in **Benchmarks**, then click **Run Selected**.
4. Inspect completed results and gate/parity warnings in **Results** and **Gates & Logs**.

## Architecture

```mermaid
flowchart TB
  UI["Meridian UI<br/>ui/app.js (Tauri)"] -->|Tauri commands and events| FLIGHT["freecam_run.rs<br/>flight setup, lock, watchdog"]
  FLIGHT --> BACKEND["flight_backend.rs<br/>native (default) or runner"]
  BACKEND -->|default: native| NATIVE["meridian-cli.exe flight-worker<br/>flight/, 0.1.0+meridian.1"]
  BACKEND -->|runner| RUNNER["meridian-runner.exe<br/>routes.rs, runner.rs<br/>route recorder / replay"]
  RUNNER --> GAME["Game process<br/>runner_camera.dll<br/>camera control<br/>20 s / 10 m world-ready gate"]
  RUNNER --> PM["PresentMon 2.6.1<br/>frames.csv<br/>MsBetweenPresents / MsGPUBusy"]
  GAME -->|frames| PM
  PM --> RESULT["result.json"]
  RUNNER --> RESULT
  NATIVE --> CHECK["Fail-closed verdict checks<br/>freecam.json vs run.json<br/>rendering GPU match via pick_reported_gpu"]
  RESULT --> CHECK
  CHECK --> UI
```

Meridian's built-in flight runner (`native`, `0.1.0+meridian.1`) is the default flight program and is compiled directly into `meridian-cli.exe` alongside its in-game DLL (`flight/dll`) and reference tracks — no external VIrage download or `virage/` folder is needed. `meridian-runner` is optional, not published yet and not part of the release ZIP: Meridian looks for it in the folder `runner` beside `Meridian.exe`.

`freecam_run.rs` saves `freecam.json` and `gate_receipt.json` for all backends. The runner starts the game process, loads `runner_camera.dll`, waits for the 20 s / 10 m world-ready gate and drives the camera along the route. PresentMon captures the same process into `frames.csv` (`MsBetweenPresents` and `MsGPUBusy`), and the runner writes `result.json`. The fail-closed checks compare the saved `freecam.json` against `run.json`, so a contaminated zone stays contaminated, and `pick_reported_gpu` names the rendering GPU only when the recorded evidence identifies one adapter.

## Integrity & Parity Verification

The locked v2 gate rubric (G0-G6) and its scoring rules are in [docs/INTEGRITY.md](docs/INTEGRITY.md).

`meridian-audit.exe` lies beside `Meridian.exe` (from v0.3.0-rc2 on) and verifies a run's receipts offline. It prints structured JSON on stdout and a readable gate summary on stderr. Exit codes: 0 PASS, 1 FAIL or REJECT, 2 HOLD, 3 N/A-CARD, 4 wrong arguments.

```powershell
# meridian-runner receipt set
meridian-audit --result <result.json> --frames <frames.csv>

# Freecam receipt set (built-in flight runner)
meridian-audit --freecam <freecam.json> --run <run.json> --frames <frames.csv>

# Activity Kit run
meridian-audit --receipt <gate_receipt.json> --fair <fair.json>
```

On Linux, build the verifier alone (it needs neither Tauri nor a web view): `cargo build --release --locked --manifest-path audit/Cargo.toml`. The app itself does not run on Linux yet. For test runs of the Activity Kit through Proton, see `assets/activity-kit/docs/LINUX.md`.

`--frames` defaults to a sibling `frames.csv` when omitted. For a Freecam flight, the `frames.csv` of the built-in flight runner and a PresentMon capture both work. From the runner's file, G5 calculates every frame time again and compares the averages with `run.json`; G3 is `HOLD`, because the file records no process, GPU time or fence waits. G1, G2 and G4 are reported as `HOLD` (`not checked by offline receipt verifier`); the verifier never treats unchecked gates as `PASS`. G6 is also `HOLD` when the resolution, upscaler, frame generation or rendering GPU is not recorded.

An Activity Kit run is judged by the parity rules of the app: `PASS`, `HOLD` or `REJECT`, whatever `overall` its receipt holds. `--frames` does not go with it.

## The uniform rules

The current rules are `2026-12-24-uniform`. They are data, not code, in [`assets/activity-kit/fair`](assets/activity-kit/fair), and both kits use them:

| File | What it holds |
| --- | --- |
| `switches.json` | The version of the rules, the environment switches every build gets under its own prefix, and the resolution of each console |
| `profiles/<console>.ini` | The game settings of the console |
| `profiles/<console>.expect` | The values the build must report back in its log |
| `cuts.json` | Log lines that show a build left out work |

What they mean:

- **Console settings:** Series S is 1920x1080 and Series X is 3840x2160. A flight whose log names the other console fails parity.
- **No shortcuts:** upscalers, frame generation, Reflex, fast math and asynchronous or skipped pipelines are off. Depth of field, vignette, film grain, heat haze and lens flares stay on. An empty switch means the build's own default.
- **Frame rate:** kit runs use a 60 FPS cap. Freecam uses the cap you choose, 240 by default, and compares only flights with the same cap. `sync_interval` must be 1.
- **Parity:** the last settings a build reports are compared with the profile. When a build refuses a value, Freecam flies with the closest one it offers and marks the flight as not comparable.
- **Versioning:** the version changes whenever a change can move a result. Results repeat it as `rules`.

## Freecam

Freecam uses Meridian's built-in Rust flight runner (`0.1.0+meridian.1`, compiled into `meridian-cli.exe` from `src-tauri/src/flight/` and `flight/dll`), ported from the GPL-3.0-or-later VIrage fork with its tracks and tolerant rules built in. No external `virage` folder, Python runtime, or PowerShell helper is needed.

1. Open **Freecam** in Meridian.
2. Choose a build that is already built, the track, the console settings and the frame rate cap, then press **Start Flight**.

Flights go on through hitches:

- A zone stops counting only when a disturbance lasts 5 seconds, such as a freeze, a camera that stands still or background load over 25% CPU or 30% GPU.
- When the game hitches or the picture falls behind the route, the camera slows down and then returns to its normal speed. A zone can take up to 20 seconds longer for it. A lost camera is switched on again.
- The flight ends when the game exits or shows no frame for 20 seconds.

Every flight records its runner version (`0.1.0+meridian.1`). Meridian compares only flights with the same track, console settings, frame rate cap and runner version.

Every flight also gets a results ZIP in `freecam\zips` in your build destination, whether it finished, failed or was cancelled. It holds `freecam.json`, and `run.json`, `victory.log` and the measurements of each part, flat at the ZIP root. It also has `build-info.json` and `pc-info.json` at the root, like Activity Kit results, so upload bots can identify the build and PC. The Live Console and **Results** show its path. Names of accounts and home folders are taken out of the copies in the ZIP as far as Meridian recognizes them, so check it before you share it.

Freecam can only measure builds that show their frames through DirectX. For a Vulkan build, such as qfv, Meridian says so and does not start the flight. Use the Activity Kit for it.

The flight runner flags a flight when other programs load the PC too much. Meridian is fail-closed here: if `run.json` marks any zone `contaminated`, the flight is `contaminated` in Meridian too, never complete. Windows Defender samples inside a contaminated zone are still counted and reported (`defender_samples`), but they never upgrade the verdict.

Meridian clears only the freecam shader cache of that build, flies once to compile the shaders, then flies again and measures. Results, logs and the check of the log are saved in `freecam` in your build destination. Freecam results are separate from kit results and are never uploaded.

### NVIDIA shader heap

2048 MB is the recommended shader heap on NVIDIA cards, above all for the heavy tracks such as Reference v2. It is also the default: **NVIDIA Heap Profile** on a build's page is **Auto (2048 MB)**.

The NVIDIA driver uses 512 MB until a driver profile says otherwise. In our test of `virage-reference-v2` (vodka 0.9.2, RTX 5070, driver 617.42, Series S), the game lost the graphics card with `0x887A0005` in zone 6, the 150 km/h fast drive, in both the warm-up and the measured flight at 512 MB. At 2048 MB the same build finished all 7 zones in both flights. That is one run with each size, so another cause is not ruled out.

Writing the driver profile needs administrator rights once for each build:

1. Start Meridian with **Run as administrator** and start a run of the build. The setting then stays in the driver.
2. Check the line `NVIDIA shader heap: Active: 2048 MB` at the start of the Live Console. Every result also records it, as `nvidia_heap` in `freecam.json`.

Without these rights the flight still starts, with the heap that is active. The profile belongs to the name of the build's exe, so a renamed exe needs it again.

## Routes

A route is a file that says where the camera flies, how fast, at what time of day and in what weather.

- **Reference v1** (`virage-reference`, 6 zones, default) and **Reference v2** (`virage-reference-v2`, 7 zones: the first five are the same, then it flies the fast drive twice at 150 and 220 km/h, about 3 minutes longer) are compiled into Meridian's native flight runner (`flight/tracks/`). Every result records its track SHA-256, and results of different tracks are never compared with each other. The choice also counts for flights from the queue.
- **`meridian-runner`** flies JSON routes. They come with the runner in its `routes` folder, or you record them on the **Freecam** page. Recorded routes are saved in `freecam\routes` in your build destination. Meridian compares only flights on the same route, and never a flight of `meridian-runner` with one of the built-in runner.

## Command line

`meridian-cli.exe` lies beside `Meridian.exe` and uses the same builds, settings and results. It prints one line of JSON on stdout. Log lines go to stderr: read them or send them to a file, because a full pipe stops the run.

```powershell
meridian-cli flight run --build <slug or name> --console series-s [--track virage-reference|virage-reference-v2] [--backend native] --json
meridian-cli kit run --build <slug or name> [--console both|series-s|series-x] [--no-elevate] --json
meridian-cli status --json
meridian-cli status --run-id <id> --json
meridian-cli parity --run-id <id> --json
meridian-cli cache clean [--all | --build <slug or name>] [--dry-run] --json
```

`cache clean` frees disk space by deleting shader caches: `cache\<build>` and `freecam\cache\<build>-<console>` in the build folder. Without an option it takes only old builds: those that are no longer in Meridian or cannot run, and those whose cache did not change for 30 days. Builds in the queue are never old. `--all` takes every build and `--build` one. `--dry-run` only shows the file count and the size in GB. Games, saves, builds and results stay, and so does a folder with such files in it (`skipped` in the answer). It does nothing while a run is active. The next run of a build makes its shaders again and takes longer to start. The same is under **Settings**, **Shader caches**.

`flight run` flies Freecam once (`--console` is `series-s` by default, or `series-x`). `--track` chooses the reference track for this flight only; without it the flight uses the track chosen in the app. `--backend` defaults to `native` (Meridian's built-in flight runner). `kit run` does the whole Activity Kit (Series S and Series X together by default with `--console both`, or one console via `series-s` / `series-x`), leaves a results ZIP and can take hours. On Windows, `kit run` prompts for admin rights (UAC) when started from a non-admin shell so ETW frame capture and NVIDIA/RTSS/Process Lasso settings apply; pass `--no-elevate` to skip. It uses the Activity Kit even when Freecam is chosen in the app. Both print their answer when the run starts and end when it ends. The app and the command line never run at the same time, and **Abort** in the app also stops a run from the command line. `kit run` changes nothing in the queue. It refuses a build that an older kit set up: press **Build** for it in the app first. `--mcp` says that `meridian-mcp`, the server for AI assistants, asks for the run: Meridian then refuses unless **Settings > Let AI assistants start runs** is on. It is off by default.

| Exit code | Meaning |
| --- | --- |
| 0 | Done |
| 1 | The run failed, was cancelled or left no results ZIP |
| 2 | Wrong arguments |
| 3 | Another run is active |
| 4 | Unknown build or run |
| 5 | The run cannot start, or there is no report |
| 6 | Internal error |

**`flight run`** and **`kit run`**

| Field | Type | Value |
| --- | --- | --- |
| `schema` | number | `1` |
| `run_id` | string | For `status` and `parity`. For a flight also the name of the results folder |
| `state` | string | `running` |
| `build` | object | `slug`, `name` |
| `console` | string | `both` (default for `kit run`), `series-s` or `series-x` |

**`status`** without `--run-id` is about the active run. When there is none it is `{"schema":1,"state":"idle"}`.

| Field | Type | Value |
| --- | --- | --- |
| `schema` | number | `1` |
| `state` | string | `idle`, `running`, `completed`, `failed`, `cancelled` or `interrupted` (its program ended without a result) |
| `run_id`, `build`, `console`, `started_utc`, `updated_utc` | string or null | |
| `kind` | string | `freecam`, `kit`, `build` or `unknown` |
| `phase` | string or null | `starting`, `warmup`, `measured` or `saving` |
| `scene`, `message` | string or null | What it does now, and why it ended. A kit run shows the name of the pass |
| `progress` | number or null | 0 to 1. Starts again with the measured flight. Null for a kit run |
| `live_fps` | number or null | |
| `result` | object or null | For a flight that ended, only with `--run-id`: `outcome` (`code`, `label`, `reason`), `complete`, `comparable`, `track`, `zones`, `track_sha256`, `fps`, `low_1pct_fps`, `frames`, `has_parity_report` |
| `result` of a kit run | object or null | `outcome`, `status`, `gate` (`PASS`, `HOLD`, `REJECT`), `console_values_held`, `fps`, `low_1pct_fps`, `low_01pct_fps`, `zip` (its file name), `has_parity_report` |

Compare two flights only when both are `comparable` and have the same `track_sha256`.

Flights from before v0.3.0-beta have no record, so some of these fields are missing. Kit runs from v0.3.0 and before have no `result`.

**`parity`** is the `gate_receipt.json` of the flight or kit run, with local paths replaced by `<path>`:

A receipt of the kit can have more or fewer of these fields.

| Field | Value |
| --- | --- |
| `schema`, `schemaVersion` | `activity/gate-receipt`, `1` |
| `overall` | `PASS`, `HOLD` or `REJECT` |
| `runStatus` | `COMPLETED` or `FAILED` |
| `gates` | `G1`, `G2`, `G3`, `G4`, `Item5`, each with `status` (`PASS`, `HOLD`, `FAIL`), `detail` and `counts` |
| `parity` | `status` and `detail` |
| `findings` | List of `what` and `evidence` |
| `closest_values` | Settings the build refused: `key`, `want`, `used` |
| `comparable`, `rules`, `runDir`, `generatedUtc`, `protocol`, `manualReviewRequired`, `readbackCount` | As saved with the flight |

**Errors** have the form `{"schema":1,"error":{"code":"...","message":"..."}}`. Codes: `invalid_input`, `settings_unreadable`, `busy` (with `active`), `unknown_build` and `ambiguous_build` (with `available`), `mcp_disabled`, `elevation_cancelled`, `preflight_failed`, `start_failed`, `unknown_run`, `not_finished`, `no_report`, `wrong_kind`.

## AI assistants (MCP)

[`meridian-mcp`](https://github.com/ERROR890/meridian-mcp) is a small server over stdio that lets an assistant such as Claude Code or OpenCode start and read Freecam flights and Activity Kit runs. It has the tools `run_flight`, `run_kit`, `get_run_status` and `get_parity_report`, opens no network connection and only runs `meridian-cli.exe`. It is not in the release ZIP, so build it once:

```powershell
git clone https://github.com/ERROR890/meridian-mcp
cd meridian-mcp
cargo build --release --locked
```

The program is `target\release\meridian-mcp.exe`. Copy it next to `meridian-cli.exe`, or name that file with `--cli` as below. Use your own full paths.

**Claude Code:**

```powershell
claude mcp add --scope user meridian -- "C:\Path\To\meridian-mcp.exe" --cli "C:\Path\To\Meridian\meridian-cli.exe"
```

**OpenCode 2:**

```powershell
opencode mcp add --global meridian -- "C:\Path\To\meridian-mcp.exe" --cli "C:\Path\To\Meridian\meridian-cli.exe"
```

This writes the entry below to the global `opencode.json`:

```json
{
  "mcp": {
    "servers": {
      "meridian": {
        "type": "local",
        "command": ["C:\\Path\\To\\meridian-mcp.exe", "--cli", "C:\\Path\\To\\Meridian\\meridian-cli.exe"]
      }
    }
  }
}
```

**Other clients** mostly use this form:

```json
{
  "mcpServers": {
    "meridian": {
      "command": "C:\\Path\\To\\meridian-mcp.exe",
      "args": ["--cli", "C:\\Path\\To\\Meridian\\meridian-cli.exe"]
    }
  }
}
```

Reading states and reports works right away. An assistant can start flights and kit runs only while **Settings > Let AI assistants start runs** is on in Meridian. It is off by default.

## Features

- **Activity Kit runner:** launches the passes through `Start-Bench.ps1` and `run_bench.ps1`, including the extra City pass and warn-only gate/parity receipts.
- **Freecam flights:** the same 6-zone camera flight for every build, at Series S (default) or Series X settings, with FPS per zone, a comparison of your builds and a check of the game's log. See [Freecam](#freecam).
- **Pre-checks:** before a run, Meridian looks for things that spoil it, such as a launcher instead of the engine exe, leftover mod loaders in the game folder or a missing `SDL3.dll`. Kit runs only show these as notes.
- **Isolated save handling:** each pass gets a fresh save copy; launchers use the generated `DATA_DIR` and `builds/_auto/larp-play.ps1` handoff without touching personal saves.
- **1 Hz GPU telemetry:** records NVIDIA and AMD telemetry with graceful fallback to Windows GPU counters, selecting the highest-VRAM adapter where multiple GPUs are present.
- **Optional shader-cache wipe:** `-WipeShaderCache` clears known cache folders, including `AMD\DxcCache`, and skips locked files safely.
- **UAC environment forwarding:** all `BENCH_*` variables, including game/build paths and profile settings, are carried across elevation; missing game setup exits non-zero so failed runs are marked failed.
- **Dynamic Results pass pills:** the Results view builds its pass summary from the latest run's actual pass data rather than a fixed pass layout.
- **Live console and archive import:** realistic streaming logs, telemetry updates, gate receipts, and result ZIP import are handled in the app.

## Requirements

- Windows 10 or Windows 11 with WebView2.
- Administrator rights or membership in **Performance Log Users** for PresentMon ETW capture.
- NVIDIA, AMD, or Intel GPU drivers as appropriate for the selected build.
- Recommended for Freecam: 32 GB of RAM and a graphics card with 12 GB of video memory for Series S settings, or 16 GB for Series X settings. With less, the game can stutter or crash.
- Recommended on NVIDIA cards: a 2048 MB shader heap for each build. See [NVIDIA shader heap](#nvidia-shader-heap).

## Coming from Dora Bench

- **Your data stays.** When `%LOCALAPPDATA%\Benchmark Studio` exists, Meridian goes on using it, with your settings, builds, kits and results. Nothing is moved or copied. New users get `%LOCALAPPDATA%\Meridian`. Freecam results stay in `freecam` in your build destination.
- **Install Meridian by hand.** The in-app update of Dora Bench v0.2.0-rc3 and v0.2.0-rc3a, and of Meridian v0.3.0-beta, closes the app without installing anything. Download the release and unzip it into a new folder. The old copy is not damaged.
- **Results stay comparable.** The rules, the route and the result files are the same. The name of the app is in none of the comparisons.

## Build from Source

Prerequisites: Rust/Cargo, Node.js (for the frontend syntax check), Python 3 (for packaging), and optionally the Tauri CLI (`cargo install tauri-cli`).

```powershell
cargo check --locked
cargo test --locked
node --check ui/app.js
cargo test --locked --manifest-path flight/dll/Cargo.toml
cargo build --release --locked -p meridian
```

For a development launch without the Tauri CLI, run `cargo run -p meridian`. The frontend is plain static HTML/CSS/JS in `ui/`, embedded through `frontendDist` in `src-tauri/tauri.conf.json`; there is no npm build step. [docs/architecture.md](docs/architecture.md) shows how the parts fit together.

## Versioning and Releases

Pre-release test builds keep the upcoming stable release number and advance only the pre-release suffix, for example `0.2.0-beta -> 0.2.0-rc1 -> 0.2.0-rc2 -> 0.2.0`. Keep the version synchronized in `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, and the `meridian` entry in `Cargo.lock`.

`python tools/package.py release target/release/meridian.exe out` makes two zips with the same program:

- `Meridian-<version>-win-x64.zip` is the download.
- `Meridian-<version>-update-win-x64.zip` is what the in-app updater installs. It keeps the `Dora Bench/Dora-Bench.exe` layout, because the updater of v0.2.0-rc3a refuses any other.

## In-app updates

**Settings > App Updates** has a manual **Check for updates** button and an opt-in **Receive beta updates** toggle. Meridian makes no update request on startup or in the background. Pressing the button downloads `meridian-latest.json` (or `meridian-beta.json` when **Receive beta updates** is on) from the `updater` branch of the repository, checks the signed update archive, and offers **Install update and restart**. Installing waits until no run or build is active, replaces the files in the Meridian folder, and restarts Meridian.

The signing key is the one of Dora Bench (ID `941DA758C5244BE8`), so installed copies accept Meridian. The private key stays out of the repository and outside release zips. After building a release:

```powershell
npx --yes @tauri-apps/cli@2 signer sign --private-key-path <private-key-path> --app-version <version> Meridian-<version>-update-win-x64.zip
python tools/package.py manifest Meridian-<version>-update-win-x64.zip Meridian-<version>-update-win-x64.zip.sig out
# For opt-in beta channel releases:
python tools/package.py manifest --beta Meridian-<version>-update-win-x64.zip Meridian-<version>-update-win-x64.zip.sig out
```

Attach both zips and the `.sig` to the tagged GitHub release, then put `meridian-latest.json` (or `meridian-beta.json` for beta builds) on the `updater` branch.

Do not change `latest.json` on that branch. v0.2.0-rc3, v0.2.0-rc3a and v0.3.0-beta read it, and their updater closes the app without installing anything. The file stays on v0.2.0-rc3, the first version with an updater, so none of them is offered an update.

## Troubleshooting & Notes

- **Force a specific Direct3D adapter:** set `BENCH_ENV=LARP_D3D12_ADAPTER=<name>` before launching or in the project environment.
- **Dry run without ETW:** opt in with `BENCH_ALLOW_NO_ETW=1` when testing pipeline flow without frame capture.
- **Console windows:** background telemetry helpers, preload scripts, and launcher wrappers are launched hidden; keep live logs visible in the app's **Live Console**.
- **Failed runs:** **Results** lists runs that failed or were stopped, with the reason. The kit keeps their files in its `results/` folder. Check the Gates & Logs view and the logs in `%TEMP%\DoraBench` (the folder keeps its earlier name, because the kit writes there too) for details.
- **Privacy:** result ZIPs scrub Windows user-profile paths, account names, and machine names from packed logs and JSON before archiving.
- **Report a problem:** **Report Issue** opens a pre-filled GitHub issue in your browser and copies the full log. User names, computer names, e-mail addresses and secrets are taken out. Meridian sends nothing itself: read the text, then submit it on GitHub.
- **Kit scripts:** `assets/activity-kit` is the source of the Activity Kit. After a change in it, run `python tools/package.py kit` to rebuild `assets/activity-kit.zip`.
- **Older kits:** the Activity Kit replaces the Save-Game Kit (`kit4`) and the Alternate Kit (`kit3`). Their folders stay on your PC, and Meridian still shows the results and zips in them. Don't compare results from different rules versions.

## License

Copyright (C) 2026 ERROR890

Meridian is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License, version 3 only (`GPL-3.0-only`). It is distributed without any warranty. See [LICENSE](LICENSE) for the full text.

**ScikuVRC** created the original [LUNA Benchmark Studio](https://github.com/ScikuVRC/luna-benchmark-studio). Meridian, called Dora Bench until v0.2.0-rc3a, grew out of that app; its code here is our own.

Meridian's built-in flight runner (`flight` and `src-tauri/src/flight`) is a Rust port of upstream VIrage 0.7.3 (GPL-3.0-or-later) and Meridian's fork, with its tracks and tolerant rules compiled in; its addresses of the game's script functions come from the GTA VI NativeDB of [ScriptHook VI](https://github.com/modpapi/scripthook-vi) (CC BY 4.0). [flight/CREDITS.md](flight/CREDITS.md) names everyone whose work is in it.

Bundled third-party files keep their own licenses: the Activity Kit files under `assets/activity-kit` that come from the actiVIty program's kit, including its save files, and Intel PresentMon (`assets/activity-kit/tools/PresentMon.exe`, MIT license, copyright Intel Corporation).
