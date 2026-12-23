# What changed

## 23 Dec 2026: Python kit, keys and start of the measurement

The Python kit now says `2026-12-23b-fair-universal-kit4` in `run-info.json` (before: `2026-12-23-fair-universal-kit4`). The PowerShell kit and the
rules have not changed.

- **Keys on Linux:** the kit said the game was in front even when it was not, so its keys could go to another window, such
  as a chat. It now checks, like `bench.ps1`, and presses nothing while another window is in front. `xdotool` is needed.
- **Held keys:** a release is always sent, and W is let go when the game loses the focus.
- **Start of the measurement:** the fair test waits for the draws in the window title, as `bench.ps1` does. It used to start
  after 5 s when there was no title yet, which measured the title screen of a game under Proton.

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

**Not tried yet:** kit 4 has not run a whole bench on a real build. Run one before testers get it.
