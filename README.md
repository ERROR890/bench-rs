# Dora Bench

Dora Bench is a Windows desktop app for comparing game builds. Queue benchmarks,
watch FPS and VRAM during a run, then compare average FPS, 1% lows and 0.1% lows
against a baseline.

[Launch](#launch) · [Run a benchmark](#run-a-benchmark) · [Freecam](#freecam) · [Themes](#themes) · [Accessibility](#keyboard-and-screen-readers) · [Develop Studio](#develop-studio) · [Team](#team-and-license)

## Launch

Benchmark runs require **Windows 10 or 11**.
PresentMon captures frame timing on NVIDIA, AMD and Intel GPUs. Windows may
ask for administrator access during capture.

If you have a packaged copy, open Dora Bench. To launch from source, install
Rust with Cargo, the Visual Studio C++ build tools and the Windows SDK.
Run this command from the repository root.

```powershell
cargo run --locked -p bench-studio
```

The desktop interface also runs on Linux for development. Benchmark capture
and process control depend on Windows.

## Run a benchmark

1. **Choose a kit.** Select a project in the sidebar or use **Add kit** to register
   a kit folder. In **Benchmarks**, leave **Standard Kit** selected for Kit4. **Alternate Kit** runs Kit3.
2. **Find a build.** Open **Builds** to search the catalog or import a local
   executable or folder.
   Each installed build has an NVIDIA heap selector. Auto uses 2048 MB on NVIDIA GPUs.
3. **Set up the queue.** In **Benchmarks**, use **Add build** to add the first entry to an
   empty queue. Reorder entries with **Up** and **Down**, or pause entries
   you want to skip. Use **Apply to selected** to set profiles and test kits
   for selected rows.
4. **Start the run.** Choose **Run Selected** or **Run Queue**. Follow the
   current scene, elapsed time and FPS in **Live Run Status**. The **Live
   Console** shows runner output.
5. **Compare results.** In **Results**, select a completed run and choose a
   **Baseline**. Use the same hardware, preset and capture settings for both
   runs so the comparison reflects the build change.

**Run** and **Run Queue** build any selected build that is not built yet, then run it.
If a build fails, its queue row is marked as an error and the queue moves on.

Dora Bench imports completed result archives automatically. Use **Import ZIP**
to add a saved result. New archives are also copied into separate run folders under
`Documents/Dora Bench/Results`. Change **ZIP output folder** to redirect them. **Export CSV** saves the run history, and
**Save graph** saves the selected FPS comparison as a PNG. Both exports
are written to the app data folder under `exports/`. For a failed run
or an unexpected result, open **Gates & Logs** to review the runner output
and verification checks. Partial runs are kept under `failed_runs/`.

Use **All passes** or a named pass to filter the breakdown. Sort the ranking
by FPS, lows, frame time or date. Rank and delta always refer to average FPS.
A tilde marks frame time estimated from the 1% low.

### Kit settings

In **Settings**, leave paths blank to use the displayed automatic defaults.
Dora checks the kit configuration and saved game locations. **Auto-detect paths**
also checks common game libraries for `game.exe`. If several games match, browse
to the correct executable. Review suggestions and choose **Save project**.
**Restore defaults** clears path overrides only after you save.

On Windows, the default build folder is `activity-bench-work` at the root of
the kit drive unless Setup already chose another folder. **Advanced settings**
contains the bundled PresentMon and optional NVIDIA Profile Inspector overrides.
Green labels indicate an existing file or folder. The kit checks PresentMon
compatibility at launch. Dora checks for 5 GB of free space before builds and
runs on Windows. A run also needs 8 GB free on C:.
If a kit is paused, review its PAUSE file and free space before resuming.
A full build can require considerably more.

Selecting one catalog entry prefills **Add build** with its URL and revision.
Enter your assigned actiVIty code for site runs.
It appears in captures and results. **Both** runs Series S and Series X.
Explicit queue choices take priority. **Show … fair settings** lists the
bundled resolutions and switches for the active kit. Both kits require ETW.

Clearing shared driver shader caches affects other games. Skipping the black
screen check requires visual verification. Both options default to off.
Choose **Save project** to apply changes. ZIP output copies completed runs
into separate folders and leaves originals in the kit.

### Repeating a run

A new launch archives a previous regular `STOP` marker as `STOP.previous-<id>`
in the runner folder. A directory or link at that path blocks launch. Existing
results and resume history stay in place. On Windows, **Gates & Logs → Fix
Permissions (Admin)** requests elevation to repair kit folders.

## Freecam

Freecam uses [VIrage](https://github.com/VIrage-bench/VIrage), a separate GPL-3.0 tool. Dora does not contain or download it.

1. Download `virage-v0.7.3-win-x64.zip` from the VIrage releases page and unpack it.
2. In Dora, open **Freecam**, choose **Choose VIrage folder** and pick that folder.
3. Choose a build that is already built, the console settings and the frame rate cap, then press **Start flight**.

Dora clears only the freecam shader cache of that build, flies once to compile the shaders, then flies again and measures. Results and logs are saved in `freecam` in your build destination. Freecam results are separate from kit results and are never uploaded.

## Themes

Open **Settings → Appearance** to choose a theme. **Set as default** pins
the startup theme. **Clear default** returns to the last theme you used.

To install a pack, choose **Open Themes Folder**, copy the JSON file and its
artwork folder there, then click **Refresh**. The [theme pack guide](docs/themes.md)
covers page artwork, navigation icons, button states and loading screens.
The [Relay example](examples/themes/relay.json) includes [matching artwork](examples/themes/relay/).

## Keyboard and screen readers

Every control works from the keyboard. **Tab** moves between controls, **Enter** or **Space** presses
buttons and switches, and the arrow keys change drop-downs and sliders.
Screen readers can read and operate the app through Windows UI Automation and Linux AT-SPI.

| Shortcut | Action |
| --- | --- |
| Ctrl + 1 / 2 / 3 / 4 / 5 / 6 | Open Benchmarks, Builds, Results, Settings, Gates & Logs or Freecam, respectively |
| Ctrl + Shift + H | Toggle high contrast |
| F11 | Toggle fullscreen |
| Ctrl + F | Focus the catalog search in Builds |
| Ctrl + Shift + Page Up / Page Down | Switch to the previous or next theme |

## Files and settings

| Location | Contents |
| --- | --- |
| `%LOCALAPPDATA%\Benchmark Studio\` | Project settings in `projects.json`, imported results and backgrounds |
| `themes\` beside the executable | Installed theme packs |
| `~/.local/share/benchmark-studio/` | Development data on Linux when `LOCALAPPDATA` is unset |

## Develop Studio

`tools/package.py` rebuilds the bundled kit zips and packs the Windows release.

The [Rust backend](src-tauri/src/studio.rs) manages projects, runs the queue,
and the [iced window](src-tauri/src/desktop.rs) draws the six pages.
The window loads bundled artwork directly from [assets/themes/](assets/themes/).
A queue action goes through `spawn_run` and `prepare_run_for_opts` in the backend.
The runner reports completion to `run_task_loop`, which imports the archive and advances the queue.

For a live edit loop, install `cargo-hot` and start the window with the
debug feature. The window and backend compile as one binary crate, so
saving a change to that source patches the open app. Changing the window
state or message types still needs a restart.

```bash
cargo install --locked --git https://github.com/hecrj/cargo-hot.git cargo-hot
cargo hot -p bench-studio --features debug
```

### Checks

Run these from the repository root.

```powershell
cargo check --locked -p bench-studio
cargo test --locked -p bench-studio
```

GitHub Actions runs these native checks on Linux and Windows.

### Build a release

Build the native window from the repository root:

```powershell
cargo build --locked --release -p bench-studio
```

The release binary is `target/release/bench-studio` (`bench-studio.exe` on Windows).

Release packages keep `kit4`, `kit3`, `activity-builds.json` and `assets` beside the binary. Pushing a `vX.Y.Z-rcN` tag publishes one. Release artifacts include the
license, notices and an archive of the matching source with vendored Cargo packages.
Extract that archive and run `cargo build --release --locked --offline` from its root
with the platform build tools installed.

## Team and license

Dora Bench is built by [ERROR890](https://github.com/ERROR890) and
[Pepelespooder](https://github.com/Pepelespooder). [Credits](CREDITS.md) lists everyone whose work is in it.

Dora Bench is licensed under [GPL-3.0-only](LICENSE). Separately supplied components are
listed in the [third-party notices](THIRD_PARTY.md).
