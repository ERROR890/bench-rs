# How the bench works

You don't need to read this to run the bench. It's here so you can see exactly what it measures and how.

## What one bench does

Each build runs twice: once as **Series S** and once as **Series X**. Each of those runs:

1. Runs the build's own shader preparation, if it has one.
2. **Warms up for 3 minutes** in each save (prologue and open world), so shaders get compiled first.
3. **Measures for 5 minutes** in each save, with the console's own ray tracing (Series S low, Series X high).
4. **Measures 5 more minutes in the open world with ray tracing at its lowest**, to compare.
5. If a pass crashes: short 2-minute probe runs find which fair-test setting the build can't take, that one goes
   back to the build's own default (written in `fair.json`), and the pass runs again. If even the console settings
   themselves crash it, the build runs on its own settings, also written down.
   A pass that only failed because the build was still making its first shaders runs again instead (up to 3 times).
6. If the build is about to use up the PC's memory, the **memory watchdog** stops it, because that can freeze Windows.
   That console's result is then "ran out of memory" (`OUT-OF-MEMORY.json`). Limits: `fair\memory.json`.

Every pass starts from a fresh copy of the kit's saves (`saves\`), so your own saves are never touched.

**The fair test: the same settings for everyone** (`fair\`):
- The game's own settings for the console: the 90 values the game picks by itself on a Series S or a Series X
  (`fair\profiles\series-s.ini`, `series-x.ini`), written into the bench's save copy. Output 1920x1080 (S) or
  3840x2160 (X), the game's own upscaler and render scale, as on console.
- 60 fps for every build (console runs 30; JAXE patches 60, so every build gets the same cap). Frame generation off.
- Build-side shortcuts off (`fair\fair.ps1`): no lowered texture levels or texture memory cap, the game's own
  draw distance, full ray tracing builds, the game's own shader precision, every effect on (vignette, depth of
  field, lens flares, heat haze, film grain...), no draws or pipelines left out, no upscaler of the build's own.
- A read-back Setup adds to each build: after every settings change the build writes the values it really runs
  with into its log. The bench compares them with the console's (`fair.json`: `consoleValuesHeld`).
- Picture detail: every screenshot's detail is measured the same way (`*.shots.json`), so the actiVIty team can
  compare builds and spot one that draws less even with the same settings.

**During each pass the bench:**
- presses Enter on the title screens, but never in the world;
- plays the same input every time:
  - in the prologue, holds S for 3 s every 15 s for the first 150 s, so the character turns away from the
    cell window;
  - after that, a 30-second cycle: W held for 20 s with a small camera nudge (L) every 5 s, then 10 s still;
- reads fps and draw calls from the game's window title every second (only seconds with 1,000+ draws count,
  so loading screens don't);
- records every frame's time with PresentMon (needs administrator rights);
- records the graphics card's use and video memory every 5 s (`<pass>.gpu.csv`: nvidia-smi on NVIDIA, amd-smi
  on AMD where it is installed, else Windows' own counters, which work on any card), and RAM;
- takes a screenshot every 10 s and makes contact sheets of them;
- shows your run code and the time in a small box at the lower left of the game window;
- checks that nothing in your game folder changed (`package_changes` should be 0).

When a run ends it's packed into **`zips\<build>-ss.zip`** (Series S) or **`zips\<build>-sx.zip`** (Series X),
under 20 MB each: the results (json, csv), the screenshots as JPEG, the build's logs, `pc-info.json` (your
PC's specs), `run-info.json` (your run code and start time) and `build-info.json` (which build: its git page,
version and exact commit, and how the kit ran it).

## How the site checks a zip

Before using a zip, the actiVIty team checks the run code, and that the numbers, frame times, memory and
screenshots in it agree with each other. A zip that was edited or put together by hand doesn't pass.

## How the site scores a build

You don't score anything yourself: the site team does it from your zips.

| Part | Weight | From |
|---|---|---|
| Performance | 32.5% | Average fps in the Series S open world with ray tracing at its lowest, against 30 fps |
| Frame pacing | 12.5% | Share of frames under 50 ms (PresentMon) |
| Stability | 27.5% | Crashes, freezes (5 s+ under 1 fps), and how long it lasted in the world |
| Fidelity | 27.5% | 100, less points for shortcuts: unfair defaults, console settings not held, switches given back, replacement shaders, effects left off, failed gate checks |

Results only compare directly between runs on the same PC, so the site lists results by PC.

## Every file in the kit

| File | What it is |
|---|---|
| `1 - Setup.cmd` | Starts `scripts\setup.ps1`: gets and builds everything (BUILDS.md) |
| `2 - Run bench.cmd` | Asks for administrator rights, then starts `scripts\run.ps1`: checks, asks your run code, runs the bench |
| `3 - Stop after this run.cmd` | Makes a `STOP` file: the bench ends after the current run |
| `config.ps1` | Your game path and work folder (Setup fills it in) |
| `queue.txt` | The builds to bench (Setup writes it from the builds you pick) |
| `builds\catalog.txt` | Every build the kit knows: git page, version |
| `builds\_auto\` | The generic launchers for larp-family and VIctory-family builds |
| `Start-Bench.ps1` | The bench engine: runs the queue (`-Code AV-XXXX-XXXX`, `-Only <build>`) |
| `scripts\setup.ps1` | Setup |
| `scripts\run.ps1` | The friendly front of the bench |
| `scripts\bench.ps1` | One pass: start, input, sampling, screenshots |
| `scripts\run_bench.ps1` | One run: preparation, warm-ups, measured passes, ray-tracing-off pass |
| `scripts\memguard.ps1` | The memory watchdog (runs by itself during a bench) |
| `scripts\rt_profiles.ps1` | How ray tracing is switched on and off per build family |
| `scripts\launch_env.ps1` | Hands the console and ray tracing switches to the launcher |
| `scripts\pack_run.ps1` | Makes the zip |
| `scripts\sheet.ps1` | Contact sheets |
| `scripts\pc_info.ps1` | Writes `pc-info.json` |
| `scripts\code_overlay.ps1` | Shows the run code on the game window |
| `fair\fair.ps1` | The fair test: console settings, shortcuts off, read-back check, `fair.json` |
| `fair\switches.json`, `fair\cuts.json` | The fair test's switches and the shortcuts looked for in the logs (both kits read them) |
| `fair\memory.json` | When the memory watchdog stops a build (both kits read it) |
| `fair\profiles\` | The console settings (`series-s.ini`, `series-x.ini`) and the values the read-back must show |
| `universal\` | The same bench in Python (UniversalFAIRkit): for Linux, AMD readings and builds started by a plain command. Same fair test, same zips (`universal\README.md`) |
| `builds\<build>\` | One launcher per build, with the bench settings |
| `saves\prologue`, `saves\openworld` | The two bench saves, copied fresh for every pass |
| `tools\PresentMon.exe` | Frame times (Setup downloads it) |
| `results\` | Raw results |
| `zips\` | What you send |
| `old-results\` | Earlier benches, moved here when you start a new one |
