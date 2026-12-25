# UniversalFAIRkit

UniversalFAIRkit is a single Windows/Linux benchmark collector for NVIDIA and AMD systems. The collection contract is the same on every machine: one versioned JSON summary, one fixed-column sample CSV, normalized units, consistent nulls for unavailable readings, and a per-run ZIP. Platform-specific tools may feed a field, but the result schema and metric definitions do not change. Build launch commands are configurable and outside the collection parity contract.

## What stays comparable

Every run uses collection profile `universalfairkit.telemetry.v1`. `samples.csv` has the same columns, order, sampling cadence, and units on every platform:

| Column | Meaning | Unit |
|---|---|---|
| `elapsed_s` | Seconds since the benchmark process started, monotonic clock | seconds |
| `process_rss_mib` | Benchmark process resident memory | MiB (1,048,576 bytes) |
| `process_cpu_percent` | Process CPU time as a percent of one logical CPU | percent; can exceed 100 on multi-threaded workloads |
| `system_ram_used_mib` | Physical RAM total minus available RAM | MiB |
| `system_ram_total_mib` | Physical RAM capacity | MiB |
| `gpu_sample_age_s` | Age of the latest GPU sensor reading at this row | seconds |
| `gpu_vendor`, `gpu_model` | Selected adapter identity when reported by its driver/tool | text; null when unknown |
| `gpu_util_percent` | GPU engine utilization | percent; null when unavailable |
| `vram_used_mib`, `vram_total_mib` | Dedicated video memory used and capacity | MiB; null when unavailable |
| `gpu_metric_source` | Collector that supplied the normalized GPU sample | text |

Every CSV row has the same fields. Missing values are blank; they are never filled with a different metric or estimated value. Vendor-specific raw records do not go into the comparable sample file. GPU reads run separately so a slow driver utility does not stretch the CPU/RAM sampling cadence; `gpu_sample_age_s` makes any stale GPU reading visible.

FPS and frame-time summaries use the supplied capture CSV's per-frame time column. UniversalFAIRkit calculates average FPS as `1000 / mean(frame_time_ms)` and reports median, p95, and p99 in milliseconds. It accepts `frame_time_ms`, PresentMon's `MsBetweenPresents`/`FrameTime`, and MangoHud's `frametime` fields. The raw capture file is included in the ZIP so the calculation can be checked. Use the same capture configuration and frame-time definition for runs you plan to compare.

Hardware identity is serialized with the same keys in `run.json`: `vendor`, `model`, `vendor_id`, `device_id`, and `driver_version`. Some Linux drivers expose PCI IDs but not a marketing model name; that field is then null rather than replaced with an unrelated string.

## Install

- Windows 10/11 or a current Linux distribution with a graphical desktop.
- Python 3.10 or newer.
- From this folder, install dependencies:

```sh
python -m pip install -r requirements.txt
```

On Linux X11, timed keyboard input uses `pynput`. On Wayland, UniversalFAIRkit selects [`ydotool`](https://github.com/ReimuNotMoe/ydotool) when installed; its `ydotoold` service must be running and have access to `/dev/uinput`. If no backend is available, configure `input_backend: "none"` and use the benchmark application's own automation. On Wayland, screenshots use `grim` when available, then try `mss`. Screenshots cover the desktop, not a cropped game window.

## Configure

Copy `config.example.json` to `config.json`. Each enabled entry creates one run ZIP. Set the working directory, native launch command for each OS, duration, optional capture CSV path/tool, and run metadata.

```json
"platform_commands": {
  "windows": ["build.exe", "--benchmark"],
  "linux": ["./build", "--benchmark"]
}
```

Commands run directly without a shell. A PowerShell launcher can be called on Windows with `powershell -NoProfile -ExecutionPolicy Bypass -File path\\to\\play.ps1`. `gpu_vendor` may be `auto`, `nvidia`, or `amd`; `gpu_index` selects a zero-based adapter for that vendor and avoids choosing the wrong device on hybrid-GPU systems. `platform_frame_csv` and `platform_capture_tools` let one config record the OS-specific capture file and tool. `save_source` and `save_target` optionally stage a fresh copy of a save file/folder before the run. `metadata` stores labels such as a build revision or settings profile.

Timed `input_events` are offsets from process start. Each has `at_seconds`, `key`, and `action` (`tap`, `down`, or `up`). A `tap` holds the key for 0.15 s by default (the same as `scripts/bench.ps1`); set `hold_seconds` on the event to change it. Keep event timing, game settings, resolution, and capture setup the same for comparable runs.

## FAIRkit-compatible output

Set `"output_profile": "fairkit"` (see `config.fairkit.example.json`) to collect and emit the same layout as the original PowerShell FAIRkit. Each pass writes `<tag>.csv` (`t,fps,draws`), `<tag>.vram.csv`, `<tag>.mem.csv`, `<tag>.json`, `<tag>.stdout.log`, `<tag>.stderr.log`, `<tag>.presentmon.log` and `shots_<tag>/`; the suite adds `pc-info.json`, `run-info.json`, `site.json`, `queue-run.log`, `game-logs/`, and `sheet_prologue.jpg` / `sheet_openworld.jpg`. The archive is named `<build>-ss.zip` or `<build>-sx.zip` and shrinks JPEGs step by step to stay under 20 MB.

The summary keeps the upstream keys, order, rounding, nulls, and definitions: title FPS/draws once per second, VRAM and process/system memory every `memory_interval_seconds` (default 5), screenshots from 5 s every `screenshot_interval_seconds`, the world starting at `world_draws_threshold` (default 200) draws, and the upstream percentile, low-1%, freeze, and drop calculations. Set `ray_tracing_switch` (for example `larp-ini`) to keep the upstream ray-tracing suffix in `site.json`. When a game exposes no FPS/draws window title, `no_title_world_start_seconds` (default 5; the fair test waits for the draws instead) starts measurement anyway and the FPS columns stay `-1` rather than inventing values.

Frame times come from PresentMon. Leave `presentmon` empty and the profile checks the NVIDIA FrameView SDK install, then `tools/PresentMon.exe` beside the kit or at the repository root, matching the original kit's search order. On Linux, `run-linux.sh` takes them from MangoHud: `<tag>.frames.csv` then has the columns `frametime_ms` and `elapsed_s`, and `frame_time_source` says `mangohud`. For other captures, set `frame_csv_source` on a run to copy an existing capture CSV to `<tag>.frames.csv`; the frame-time columns and summary stay in the upstream format. The upstream title-screen behavior is preserved: with `title_enter` enabled (default), Enter is pressed at `enter_first_seconds` (30) and then every `enter_interval_seconds` (15) while draws remain below 50, up to `enter_max_presses` (200). Set `"title_enter": false` or `enter_key` to change it.

After the two warm-up passes (`prologue-warm`, `openworld-warm`), the measured passes are skipped when neither warm-up reached the world or none averaged at least 1 fps, as the original kit does. Set `"early_stop": false` or `"mandatory": true` to force the full suite.

The upstream stand-in pad is enabled in the example with `"stand_in_pad": true`. In `openworld*` passes it holds W for the first 20 s of each 30 s cycle and taps L every 5 s; `prologue*` passes under 150 s hold S for 3 s every 15 s and save a `turnNN` screenshot. Keys are only pressed while the game is the front window; a release is always sent. On Linux this needs `xdotool`. Set `"stand_in_pad": false` for benchmarks where those keys are not harmless.

Queue mode (fairkit profile only; on Linux see `docs/LINUX.md`): add `--queue [queue.txt]` (or set `queue_file`) to run the kit layout the way `Start-Bench.ps1` does. Each `queue.txt` line `name|play script|process|preload|mandatory|world timeout|data env|ray tracing kind` runs once as `<name>-ss` and once as `<name>-sx`, with fresh save copies from `saves/`, preloads before the warm-ups, before the measured passes, and before the ray-tracing-off pass when the build has one, ray-tracing profiles (`larp-ini`, `victory-rt`, `env:NAME=ON/OFF`, `none`), the run-code screenshot overlay, and `results/done.txt` resume (skip with `--only <name>`, finish early with a `STOP` file, rerun with `--force`). The tracked process is the game process named in field 3 whose command line matches `run ... --execute` or `play`; window title, memory, and PresentMon use that PID, not the PowerShell `play.ps1` launcher. Direct-config entries launched through a `play.ps1` can set the same fields: `track_process_name`, `track_command_regex`, `start_timeout_seconds`, `code_overlay`, and `larp_ini` (written into the save copy's `<save-id>/settings.ini`).

Without `output_profile` (or with `"universal"`), the generic `universalfairkit.telemetry.v1` / `universalfairkit.run.v2` output described below is produced instead.

## The actiVIty fair test

In the actiVIty bench kit (this folder is `universal\` inside it), the `fairkit` profile runs the same fair test as
the PowerShell kit (`fair_mode.py`, a port of `fair\fair.ps1` and `scripts\run_bench.ps1`). It reads the same
files, so both kits always run the same test:

- `fair\profiles\<console>.ini`: the game's own Series S or Series X settings at 60 fps, written over each pass's
  save copy (`openworld-rtoff` then lowers only the five ray tracing keys);
- `fair\switches.json`: every build-side shortcut forced off, under each of the build's settings prefixes (from
  Setup's `build-info\<build>.json`, or `suite.prefixes`), and passed again in `BENCH_ENV` for launchers that clear
  their own variables. An empty value removes the variable: the build's own default;
- a pass that crashes, never reaches the world or draws a black picture gets 120 s probe runs that find the switch
  the build can't take (each probe restores half of those left); that switch gets the build's default back and the
  pass runs again. If it crashes with every switch restored, it runs on its own settings; if it crashes on those
  too, that crash is the result;
- a pass that only failed because the build was still making its first shaders runs again (up to 3 times, no switch blamed);
- a build about to use up the PC's memory is stopped (`fair\memory.json`, same rule as `scripts\memguard.ps1`): that
  console's other passes are skipped and `OUT-OF-MEMORY.json` says why;
- `gate_receipt.json` and `run_summary.json`: the verdict and the passes, with the rules of `scripts\\run_bench.ps1`;
- `fair.json`: did the console values hold (the read-back Setup adds to each build), shortcuts found in the game
  logs (`fair\cuts.json`), what was restored, black pictures, picture detail (`<tag>.shots.json`, needs Pillow).

It is on in queue mode (`--queue`) and, with `"fair_test": true` and `suite.console` set, for direct-config runs,
which is how a build started by a plain command (or on Linux) gets the same test. `"fair_test": false` gives the
old collection-only runs. `run-info.json` then says `"standard": "fair test: console settings at 60 fps, shortcuts
off"` and `site.json` says which console profile ran.

Every pass also writes `<tag>.gpu.csv` (`t,gpu_util_pct,vram_used_mb,vram_total_mb,source`) and the summary gets
`gpu_util_avg_pct`, `gpu_util_peak_pct` and `gpu_metric_source`, as in the PowerShell kit.

## GPU collection

- NVIDIA uses `nvidia-smi` where installed; query values are normalized into the shared columns.
- AMD uses `amd-smi` where installed. On Linux, AMD sysfs counters are a fallback for engine use and dedicated memory.
- Unsupported readings remain blank for either vendor. The collector never substitutes another GPU or folds multiple adapters into one value.

The tools expose different device fields, so UniversalFAIRkit records the source and includes only readings it can map to the common schema. Check `gpu_sample_age_s`, `gpu_metric_source`, and null fields before comparing GPU telemetry. FPS/frame-time and system/process memory retain the same definitions regardless of GPU vendor.

## Run and output

```sh
python universal_fairkit.py --config config.json --code AV-XXXX-XXXX
```

`run-fairkit.cmd` (Windows) and `run-fairkit.sh` (Linux/macOS) bootstrap `config.json` from the fairkit example when missing, check for Python 3.10+, and forward all arguments, e.g. `run-fairkit.cmd --queue --code AV-XXXX-XXXX`.

Run one entry with `--only example-build`; stop with Ctrl+C. Each run writes `results/<id>/run.json`, fixed-column `samples.csv`, `stdout.log`, optional `frame-capture.csv`, and original screenshots, then creates `results/<id>.zip`. PNG screenshots are resized and stored as JPEGs inside the archive to reduce upload size.

`run.json` uses schema `universalfairkit.run.v2` and names the collection profile. In the generic profile the ZIP is UniversalFAIRkit's own standard output; use the `fairkit` output profile when a downstream job expects the original FAIRkit archive layout.

## Verification status

Fair test (12 Dec 2026, no game run): the switches, the forced list and the console settings file came out
identical to `fair.ps1`'s; `fair.json` from the logs of six real runs matched the PowerShell check exactly (black
check aside: Pillow was not installed); the crash search, the fall-back to the build's own settings, both
consoles of a queue run and the zips were checked with a stand-in for the game. Not yet run on a real build.
Kit 4 (19 Dec 2026): the watchdog, the shader retry and the new switches were checked with stand-ins, not in a game.

The renamed runner was smoke-run on Windows 11 with both NVIDIA- and AMD-selected configurations. Both runs produced the same CSV columns and frame-time summary; NVIDIA telemetry was available and AMD telemetry was unavailable on this host. This validates schema parity, not AMD sensor readings. The `fairkit` profile was also run end to end against a synthetic benchmark and compared key by key with an upstream `bandaid-ss.zip`: `openworld.json`, `site.json` (including `frameTime`, `memory`, `rayTracing`, and `memoryTimeline`), `pc-info.json`, and `run-info.json` matched with no missing or extra keys. Recomputing every pass summary and `site.json` from the real `results/bandaid-ss` CSV files matched the upstream JSON values exactly. Synthetic no-world runs confirmed the warm-up early stop, and PresentMon resolution found the FrameView SDK copy on this host. A synthetic Windows queue run (fake kit, PowerShell `play.ps1` starting a tracked fake game, both consoles) verified queue parsing, preloads, fresh save copies, `done.txt` resume, `STOP`, code validation, tracked-process window/measurement, and both zips. Linux hardware was not available in this environment: queue mode on Linux (25 Dec 2026) was only checked with stand-ins for Proton, MangoHud and the game (`tools/test_universal_kit.py` in Meridian's repository). The collector emits nulls instead of substituting a different metric when a sensor is unavailable.
