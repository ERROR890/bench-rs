# What changed

## 26 Dec 2026: a good rerun is no longer reported as out of memory

- When the memory watchdog had stopped a run, `OUT-OF-MEMORY.json` and `*.OOM-KILL.txt` stayed in the results folder. A
  later run of the same build that finished was packed with them and shown as stopped by the watchdog. Both kits now
  remove these files when a run starts. The frame rates were never affected.

## 25 Dec 2026: builds added by hand start again

- `queue.txt` now has the name of the program that runs (`larp`), not the build's own name (`larp-6a9850`). Before, the
  bench waited 5 minutes for a program that never came and ended with "the game did not start", and the memory watchdog
  did not watch the build. Rows that earlier versions wrote are corrected at the next run.

## 25 Dec 2026: Linux test version, and a gap in the fairness check closed

- **No game log, no "held":** when a pass left no game log, `fair.json` still said that the console values held. Now it
  says `no read-back` for that pass and `consoleValuesHeld` is false, in both kits. `gate_receipt.json` says HOLD. In the
  PowerShell kit the run was already on HOLD for its missing log.
- **Python kit, Linux:** `universal/run-linux.sh` runs the builds that Setup made on Windows through an installed Proton,
  with frame times from MangoHud. See `docs/LINUX.md`. It has not run on a real Linux PC yet. Results say
  `"platform": "linux-proton"` and are a category of their own.
- **Python kit, both systems:**
  - The `city` pass, `gate_receipt.json` and `run_summary.json`, with the same rules as the PowerShell kit.
  - ZIPs have no user name, PC name or personal folders in their logs, and no save copies or crash dumps. A ZIP over the
    limit is an error, not a silent result.
  - Files of an earlier run of the same pass are removed first.
- **Python kit on Linux, by IornMan1213** (pull request #6): keys are only pressed while the game is the front window, a
  release is always sent, and the fair test waits for the draws in the window title. Before, 5 s of a menu could be
  measured as the world.

## 24 Dec 2026: one Activity Kit

Kit 3 and kit 4 are now one kit, the Activity Kit. It is kit 4 plus what kit 3 did better. Results say
`2026-12-24-activity-kit` in `run-info.json` (Python kit: `2026-12-24-activity-kit-universal`).

- **Setup** asks for `game_scarlett_master.exe`, and the bench closes a `game_scarlett_master` left open by an earlier run.
- **PresentMon** and its recording session are also closed when a pass stops with an error.
- **Builds:** JAXE and Darner have their real addresses again. hyphen, VIctory-xmem, ReVIctory and VIctory Bogdy are back
  in the list.

## 24 Dec 2026: three gaps in the fairness check closed

`fair.json` says `"rules": "2026-12-24-uniform"`. Don't rank these results together with older ones.

- **`HOST_NATIVE_F16`** is forced to 0, like `NATIVE_F16`, and the log check counts it when it is on. Some builds use this
  name for real 16-bit math, so they kept it on while others had it off.
- **`FAST_MATH`** set to on in a log line is now a shortcut. The switch was already forced to 0.
- **`custom`** counts as level 4 for `volumetrics_quality` and `water_quality`: the game calls its level 4 Custom.

## 23 Dec 2026: the same rules for every build

Results say `2026-12-23-fair-kit4` in `run-info.json` (Python kit: `2026-12-23-fair-universal-kit4`), and `fair.json`
has a new entry, `"rules": "2026-12-23-uniform"`. Don't rank them together with older results, whose `fair.json` has no
`rules`.

- **Launcher and restarts:** the same for every build. When the started program has no game window of its own, the bench
  follows the game that program started. A game that closes in the world has crashed, also when its launcher starts it
  again (a build with a `ReVIve.exe` had 60 s to come back, and its measurement started over). Before the world a
  launcher may still restart its game; `restarts_before_world` in the pass file counts that.
- **SHADDER** runs with the same settings as every other build. Its launcher's tuning for an 8 GB NVIDIA card
  (`LOW_VRAM`, `MEMORY_SAVER`, `REFLEX_SLEEP=skip` and 23 more) is no longer set.
- **Overall verdict** (`gate_receipt.json`): a new gate, `Parity`. A shortcut, a wrong console value, a black picture or a
  run on the build's own settings makes the run REJECT. A missing read-back or a switch given back after a crash makes
  it HOLD. Only PASS can be published.
- **Frame generation** is now looked for in each measured pass's game log. Before, that gate always passed. Without a
  log it says HOLD.
- **16-bit math:** `F16_NATIVE` is no longer forced to 0: every build uses its own default. In the sources checked
  (Rafx, Tequila) it gives the same bits as the longer 16-bit rounding code, with fewer steps. `NATIVE_F16` (real 16-bit
  math) is now forced to 0, like `FP16` and `NATIVE_FP16`, and the log check counts any of the three that is on.
- **Log check:** a line that only says the card has 16-bit operations is no shortcut. Harmless wording (`harmless` in
  `fair\cuts.json`) is skipped word for word; the rest of its line is still checked.
- **Memory watchdog:** it also stops a game that has another name than the program in the queue.
- **Run code:** the box is now on the game's own window, also when a launcher started the game.
- **`sync_interval`:** Dora's own check now asks for exactly 1, as the kits do.

## Kit 4 (19 Dec 2026)

Built from the 12 Dec testers' kit plus the changes made to the actiVIty bench since. Results made with it said
`2026-12-19-fair-kit4` in `run-info.json` (Python kit: `2026-12-19-fair-universal-kit4`).

**Fair test** (`fair\switches.json`, `fair\cuts.json`)
- Every screen effect is forced on: depth of field, aim vignette, dark edges, heat haze, film grain, lens flares.
  SHADDER v11.5 and clancy turn some of them off by default.
- Draws wait for their shaders instead of being skipped (`COMPILE_ASYNC`, `LAZY_PIPELINES` off; Vertex).
- The log check also finds skipped draws and left-out screen effects.

**Running**
- Memory watchdog: a build about to use up the PC's memory is stopped before it can freeze Windows.
- A black pass under 5 fps runs again (up to 3 times): its first shaders are still being made, no switch is to blame.
- Frame time recordings left behind by an interrupted run are closed first. They made later runs lose frames.
- Zips of a re-run (a name such as `vodka-ss-2`) now include `build-info.json`.

**Builds** (`builds\catalog.txt`)
- Added tequila, larp-more-better, mothercore, clancy-larp, dagorhir, funk and kaixabank; vodka follows its newest version.
- Removed larpcity: its GitHub page was taken down.

**Python kit** (`universal\`): the same watchdog, shader retry and recording clean-up.

## For developers: the parts to build on

| File | What it decides |
|---|---|
| `fair\switches.json` | The switches forced on every build, under each of its settings names (`LARP_`, `VICTORY_`, ...) |
| `fair\cuts.json` | The shortcuts looked for in the game logs |
| `fair\profiles\` | The consoles' own settings, and the values the read-back must show |
| `fair\memory.json` | When the memory watchdog stops a build |
| `scripts\run_bench.ps1` | The passes, their order and length, the retries and the crash search |
| `scripts\bench.ps1` | One pass: start, input, readings, screenshots, summary |
| `universal\fair_mode.py` | The same rules in Python |

Keep the rules in the `fair\` files: both kits read them, so they can't drift apart. Change the `kit` label
(`Start-Bench.ps1`, `universal\fairkit_mode.py`) and `rules` in `fair\switches.json` whenever a change can move a result.

**Not tried yet:** the Activity Kit has not run a whole bench on a real build. Run one before testers get it.
