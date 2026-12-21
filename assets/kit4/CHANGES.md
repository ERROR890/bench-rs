# What changed

## Kit 4 (19 Dec 2026)

Built from the 12 Dec testers' kit plus the changes made to the actiVIty bench since. Results made with it say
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
(`Start-Bench.ps1`, `universal\fairkit_mode.py`) whenever a change can move a result.

**Not tried yet:** kit 4 has not run a whole bench on a real build. Run one before testers get it.
