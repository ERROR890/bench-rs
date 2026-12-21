# LUNA Benchmark Studio — user guide

Detailed usage instructions moved from [README.md](../README.md).
Release highlights live in [release notes](release-notes.md).

## Themes

The sidebar **Theme** picker above the Bench kit selector switches themes live, with no restart:

- **Lunar Dark** (default)
- **Vice City Nights**
- **Lunar Studio**
- **Crimson Macabre**

The choice is saved as the `theme` key in `projects.json`. Older builds ignore the unknown key.

Vice City Nights grades the existing `assets/lunar-orbit.png` artwork at runtime. That asset must ship with the build — the frozen spec includes it. Without Pillow, a Tk-native approximation of the same grading and left fade is used.

Lunar Studio layers the same lunar artwork, nebula clouds and starfield behind translucent panels on every page.

Switching themes rebuilds the current page. It also preserves the Settings editor’s undo history.

### Custom themes

You can add your own theme as a JSON file. Put one file per theme in the `themes` folder inside the Studio data folder — `%LOCALAPPDATA%\Benchmark Studio\themes` on Windows, or `${XDG_DATA_HOME:-~/.local/share}/benchmark-studio/themes` on Linux. Click **Reload themes** in Settings after adding or editing a file by hand. The theme then appears in the **Theme** picker under its `name`. Studio saves the choice as `custom:<slug>` in `projects.json`.

Missing palette and layout values inherit from Lunar Dark. A file with invalid values is skipped, and Studio still starts.

Custom themes are also checked for readable contrast: text, muted text, selections, and buttons must reach at least 3.0:1, and body text below 4.5:1 still loads but shows a contrast warning in Settings. The warning is only a label in the Custom themes card, so a low-contrast theme keeps working while you adjust its colors.

In Settings, the **Custom themes** card creates a theme from a built-in base (name and slug fields), edits the selected custom theme's background image and overlay coordinates, deletes a custom theme file after confirmation, and reloads hand-edited files without a restart. Saving overlay fields validates them against the theme schema, and the change applies live when that theme is active. Theme files in the `themes` folder stay hand-editable at any time; a file that no longer validates is skipped and the picker falls back to Lunar Dark.

```json
{
  "version": 2,
  "name": "Midnight Grill",
  "slug": "midnight-grill",
  "description": "Warm dark theme with a grill photo",
  "author": "You",
  "extends": "Vice City Nights",
  "palette": { "bg": "#14100e", "accent": "#ffb454", "text": "#f5ead9" },
  "layout": { "sidebar_width": 230, "font_delta": 1 },
  "fonts": { "family": "Georgia", "mono_family": "Consolas", "size_delta": 0,
             "heading_family": null, "heading_size_delta": 1 },
  "buttons": { "padx": 16, "pady": 9, "relief": "raised", "border_width": 2,
               "bg": "#2a2019", "active_bg": "#3d2c1e", "cursor": "hand2",
               "font_size_delta": 0, "disabled_fg": null, "highlight_width": null,
               "primary_bg": null, "primary_fg": null,
               "danger_bg": null, "danger_fg": null },
  "background": { "image": "grill.png", "x": 0, "y": 0, "anchor": "center",
                  "mode": "cover", "opacity": 0.85, "blur": 0,
                  "brightness": 1.0, "contrast": 1.0, "saturation": 1.0,
                  "scale": 100, "flip": "none", "rotation": 0, "gradient": null },
  "background_layers": [
    { "gradient": { "colors": ["#14100e", "#2a2019", "#3d2c1e"], "angle": 45 }, "opacity": 1.0 },
    { "image": "grill.png", "x": 0, "y": 0, "anchor": "center", "mode": "cover", "opacity": 0.6 }
  ],
  "borders": { "width": 2, "color": "#664d2e", "relief": null },
  "scrollbars": { "width": null, "arrow_color": null },
  "logo": { "image": null, "opacity": 1.0 }
}
```

- `palette` takes `#rrggbb` colors. `chart` is a list of five colors.
- `layout` overrides sidebar, logo, hero, row and field metrics. `home_layout` is `split` or `stacked`.
- `extends` inherits from a built-in theme name (for example `Vice City Nights`) or another custom theme (`custom:<slug>` or just `<slug>`). Every section merges over the base: fields you leave out keep the base values, and an explicit `null` color or image resets that field to the built-in behavior. Inheritance cycles are skipped.
- `description` and `author` are free-text notes stored with the theme.
- `fonts` sets the interface, mono, and heading family names. `size_delta` and `heading_size_delta` shift font sizes.
- `buttons` sets padding, relief (`flat`, `raised`, `sunken`, `groove`, `ridge`, `solid`), border width, cursor, font size shift, focus-ring width, and colors for normal, primary, danger, disabled, and active states. Button color fields may be `null` to keep the palette colors.
- `background.image` is relative to the `themes` folder, or an absolute path. `x` and `y` place the image. `anchor` (`nw`, `center`, `se`, and the other compass points) says which image point `x` and `y` refer to. `mode` is `stretch`, `tile`, `cover`, or `native`. `opacity` runs from 0 to 1. `blur` is a radius from 0 upward. `brightness`, `contrast`, and `saturation` run from 0 to 2 (1 is neutral). `scale` is a percentage for `native` and `tile` modes. `flip` is `none`, `horizontal`, `vertical`, or `both`. `rotation` is 0, 90, 180, or 270 degrees clockwise. A missing or unreadable image leaves the solid palette background.
- A layer may use `gradient` instead of `image`: `colors` is two to five hex colors, and `angle` is degrees. Do not set both in one layer.
- `background_layers` stacks up to six layers, bottom first. When present it replaces the single `background`.
- `borders` sets the card border width, color, and relief.
- `scrollbars` sets the scrollbar width and arrow color.
- `logo.image` (relative to the `themes` folder, or absolute) replaces the sidebar logo. `logo.opacity` runs from 0 to 1.

Version 1 files remain valid. The schema example above uses version 2.

## Linux

Extract the Linux x64 archive and run `./luna-benchmark-studio` from a graphical desktop session.

The portable build targets Ubuntu 22.04 or newer. It also supports compatible x86-64 distributions with glibc 2.35 or newer.

The launcher keeps project settings under `${XDG_DATA_HOME:-~/.local/share}/benchmark-studio`.

The Linux starter kit runs a native game or benchmark executable. Set the build destination and executable on **Home**. Use **Settings** to set launch arguments, duration, frame capture, or a queue.

**Builds** compiles a local source folder or HTTPS Git checkout with the kit's build command. A kit can also launch Wine or Proton explicitly through its command array.

The actiVIty catalog installer and its PowerShell launchers are Windows-specific. On Linux, importing an actiVIty ZIP makes a configurable native kit using UniversalFAIRkit. The Results view can import existing ZIPs from either platform.

From a source checkout, install Python 3.10 or newer with Tk (`python3-tk` on Ubuntu), then run:

```sh
python3 -m venv .venv
.venv/bin/pip install -r legacy/requirements-linux.txt
sh legacy/launch-linux.sh
```

`legacy/pyproject.toml` is the source of truth for dependency bounds, and `legacy/requirements-linux.txt` mirrors its runtime set (the platform-neutral `legacy/requirements.txt` carries the same set for Windows source runs). Installing with `pip install ./legacy` from the checkout installs that same runtime set from the project metadata.

Some systems need a C compiler, Python development headers, and Linux API headers to install `pynput` from source. To build the standalone binary, install the dev extra in the same environment with `.venv/bin/pip install "./legacy[dev]"` (it adds the pinned `ruff` and PyInstaller), then run `.venv/bin/python -m PyInstaller --noconfirm legacy/"Benchmark Studio.spec"` on Linux from the repository root.

## Cutting a release

Maintainers set `APP_VERSION` in `legacy/bench_core.py`, then push a tag `vX.Y.Z` that matches it exactly (or run the Release workflow manually, which uses `APP_VERSION` directly); the workflow fails loudly if a tag and `APP_VERSION` disagree. It builds the Windows ZIP and Linux tarball with PyInstaller, publishes a GitHub Release with generated notes, and attaches `SHA256SUMS.txt` checksums for both packages. The [README download link](../README.md#launch) still points to the upstream ScikuVRC releases pending a user decision on fork releases, so this workflow does not change it.
## From source

On Windows, use Python 3.10 or newer with Tk and a graphical session, with Python on your `PATH`.
Double-click **Launch Benchmark Studio.cmd**, or run `python benchdesk.py` from the `legacy/` folder.
Run **Install Collector Support.cmd** once to enable custom benchmarks from a source checkout.

To rebuild the Windows executable, install the collector dependencies and PyInstaller into a Windows Python environment, then run `python -m PyInstaller --noconfirm legacy/"Benchmark Studio.spec"` from the repository root.
The build writes `dist/Benchmark Studio/Benchmark Studio.exe`.
For Linux source setup and the standalone Linux binary, see [Linux](#linux) above.

Run the regression suite with `cd legacy && python -m unittest discover -s tests`.

Where to work (the Tauri app lives in [`src-tauri/`](../src-tauri/) and [`ui/`](../ui/); the legacy Tk client lives in `legacy/`):

- Desktop entry point, pages, and job coordination: [`benchdesk.py`](../legacy/benchdesk.py)
- Project settings, build and run rules, and result handling: [`bench_core.py`](../legacy/bench_core.py)
- Theme artwork and scroll behavior: [`bench_art.py`](../legacy/bench_art.py), [`bench_nebula.py`](../legacy/bench_nebula.py), [`bench_scroll.py`](../legacy/bench_scroll.py)
- Bundled kits and artwork: [`assets/`](../assets/), including the [FairBench kit](../assets/fairbench-kit/README.md)
- Launch and packaging: [`Launch Benchmark Studio.cmd`](../legacy/Launch%20Benchmark%20Studio.cmd), [`launch-linux.sh`](../legacy/launch-linux.sh), [`Benchmark Studio.spec`](../legacy/Benchmark%20Studio.spec)
- Regression tests: [`legacy/tests/`](../legacy/tests/)
- Scroll measurements and report: [`legacy/tools/`](../legacy/tools/) and the [performance report](../legacy/artifacts/SCROLL-PERFORMANCE.md)
- Maintenance history: [`docs/history/`](history/)

## Run the bundled kit

1. On **Home**, pick the build destination and your game executable.
   - Use a local drive for the build destination.
   - A path without spaces gives the kit's build tools the best compatibility.
   - To add a source or a different release, paste its GitHub release link, or enter its HTTPS Git URL and an optional tag or commit, then choose **Add source to builds**.
   - Or click **Browse review list** to open the optional review-list importer.
2. In **Builds**, click **+ Add source** to add a custom Git/release URL (with an optional expected SHA-256) or load a review list.
   - The review list is opt-in. Nothing is fetched until you enter a **Review API URL** and click **Load** — there is no built-in default.
   - Any HTTPS JSON API works. It should return a `repos` array (or a bare array) of `{"owner", "repo"}`, `{"url"}`/`{"repoUrl"}`, or `"owner/repo"` entries.
   - Paste `https://activity.wtf/api/review` — or its `https://activity.wtf/review` page link — only if you want that particular list.
   - Adding repos from a list asks whether to download, compile, and queue them right away.
   - Inside **+ Add source**, use **Detect GPUs** to probe repository READMEs for supported GPUs. CPU names (such as AMD Ryzen or Intel Core), cross-vendor upscalers (FSR, DLSS, XeSS) and legal boilerplate are ignored. A discrete card outranks integrated CPU graphics for **My GPU**.
   - Then filter by GPU vendor (including **My GPU**, **My GPU + ?**, AMD, NVIDIA or Intel). Click **Add all visible** to import matching sources at once.
   - Click **Download** next to a single build. Or click **Queue visible** to download, compile, verify SHA-256, and queue all visible builds sequentially (skipping any build that fails).
   - Progress and errors are shown in Studio. **Open job log** opens the detailed output.
   - Install Git, Rust, and the Visual Studio C++/Windows SDK prerequisites before downloading.
   - **Update** appears when Studio finds a newer revision for an installed build.
   - **Delete** removes that build's source, binaries, and queue entry.
3. Click **Verify SHA** in **Builds** to verify these files against official or user-pinned SHA-256 hashes:
   - downloaded runtime DLLs
   - Intel PresentMon
   - git commit SHAs
   - compiled build executables
   - your game executable

   Studio records each compiled build's SHA-256 after setup. It warns before running if any verified file mismatches or changed.

   The pre-run check now runs in the background, so the studio stays responsive while files are hashed.
   During a queue run you are asked about a mismatch once, and that answer applies to later queued items.
   A row left as running when the studio closed is returned to queued on the next launch.

   From the **SHA-256 & Malware Scan** dialog you can:
   - pin or set expected hashes
   - look up any computed hash on VirusTotal
   - run an on-demand local **Windows Defender** (`MpCmdRun.exe`) scan
4. In **Settings**, you can pick PresentMon. You can also edit the queue, controller bindings, Series S and X profiles, and other actiVIty configuration files in the kit copy.
   - Save each file after editing.
   - Downloads and updates change only the queue entry for the affected build.
5. On **Home**, choose **Run benchmark** or **Resume**.
   - **All queued builds** runs the queue on both console profiles.
   - While a run is in progress, the status bar shows the current pass from the run log and the elapsed time.
   - Build catalog, build update, and app update checks pause during a run and resume when it finishes.
   - Leave the run code blank for local testing.
   - PresentMon needs administrator access or a suitably configured Performance Log Users account.
   - The kit can take over game input and capture screenshots while it runs.
6. **Results** shows summary comparisons. It also shows game FPS and process memory timelines where those measurements exist.
   - Use the session and pass filters to compare matching runs.
   - Select rows to focus the graph or CSV export.
   - Existing actiVIty and UniversalFAIRkit result ZIPs can be imported here.
   - The FairBench gate receipt overall verdict is PASS, HOLD or REJECT, and REJECT is shown in the danger color. Results also carry the kit version or schema, with a warning when it is missing or does not match, so the run still loads.

In **Settings**, choose **ZIP output folder** to copy completed archives into a separate subfolder for each benchmark session.

- A stopped actiVIty run copies the ZIPs it has already completed.
- Resuming uses the same session folder.
- **Copy current ZIPs** exports the current actiVIty session again or to a newly selected location.
- Leave the field blank to use the kit's own ZIP location.

## Add a custom kit

Choose **Add bench kit** to import a kit ZIP or folder. You can also create an editable `benchkit.json`.

Imported kits are copied into the studio's local data folder.

A custom kit can build from an existing source folder. It can also clone an HTTPS Git remote into the selected build destination. Use a tag, commit, or remote branch such as `origin/main` to pin the source.

Example manifest for a CMake project with a built-in benchmark:

```json
{
  "version": 1,
  "sample_interval_seconds": 1,
  "build": {
    "cwd": "{build}",
    "command": ["cmake", "-S", "{source}", "-B", "{build}"]
  },
  "run": {
    "cwd": "{game_dir}",
    "command": ["{game}", "--benchmark", "--frame-csv", "{output}/frames.csv"],
    "duration_seconds": 120,
    "frame_csv": "{output}/frames.csv",
    "capture_tool": "Game benchmark",
    "input_backend": "none",
    "environment": {}
  }
}
```

The example build command configures CMake. For a compile step as well, call a kit script that runs both `cmake -S ... -B ...` and `cmake --build ...`. Replace the sample game flags with those supported by your executable.

Commands use argument arrays. These placeholders expand in paths, arguments and environment values:

- `{source}`
- `{build}`
- `{game}`
- `{game_dir}`
- `{kit}`
- `{output}`

The custom run can use the selected executable or a launcher defined in the manifest.

Optional run settings include:

- GPU vendor and index
- screenshot interval
- timed input
- save staging within `{output}`

UniversalFAIRkit records process telemetry for the launched process. So prefer launching the benchmark executable directly.

Use `platform_commands` in a build or run to provide separate `linux` and `windows` argument arrays.

For a benchmark queue, add a top-level `runs` array. Each run has its own `id`. It can override any option in the shared `run` object.

The app runs enabled entries in order. It creates one ZIP per entry. The desktop app runs that collector itself. Timed key input still needs `ydotool` on Wayland; other desktops record the input as unavailable. Screenshots are taken with `grim` on Wayland.

Frame capture paths should include the ID when multiple entries generate frame data. For example, use `{output}/{run}-frames.csv`.

To graph capture FPS and frame time, configure the game or a capture wrapper to write a fresh CSV. It needs a frame-time column such as `frame_time_ms` or `MsBetweenPresents`.

Runs without a frame capture can still show process memory.

Each custom session writes its raw data and result ZIP under the build destination's `benchmark-results` folder.

The studio stores the kit library and project settings under `%LOCALAPPDATA%\Benchmark Studio`.

## Updates and launcher motion

Studio checks GitHub Releases for updates and verifies the package against `SHA256SUMS.txt` before installing.

Use **Settings → Animate launcher** to turn splash, Home, and navigation motion on or off.
Launcher motion pauses while a benchmark is running.

## LUNA artwork

The app uses the supplied `assets/luna-asset-sheet.png` for the Home banner, Windows icon, navigation icons, kit chooser, first-run splash, and empty Results view. The charts display recorded data separately from the Results illustration.

The original lunar banner (`assets/lunar-orbit.png`), eight theme backgrounds, banner sheet and Emerald Terminal header were created with OpenAI ImageGen. Moonrise uses the owner-supplied theme and character artwork. Its Results and Settings illustrations were generated from supplied artwork.
