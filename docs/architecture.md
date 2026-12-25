# Architecture

```mermaid
flowchart LR
  UI["ui/ (static HTML, CSS, JS)"] -->|Tauri commands and events| APP["Meridian.exe<br/>src-tauri/src/lib.rs"]
  CLI["meridian-cli.exe<br/>cli.rs"] --> FLIGHT
  APP --> FLIGHT["freecam_run.rs<br/>settings, environment, watchdog, saving"]
  APP --> KIT["Activity Kit<br/>PowerShell and PresentMon"]
  FLIGHT --> BACKEND["FlightBackend<br/>flight_backend.rs"]
  BACKEND -->|default| NATIVE["meridian-cli.exe flight-worker<br/>src/flight, flight/dll"]
  BACKEND -->|optional| RUNNER["meridian-runner.exe<br/>runner.rs, routes.rs"]
  FLIGHT --> AUDIT["audit.rs<br/>gates and parity"]
  CHECK["meridian-audit.exe<br/>integrity.rs"] -->|reads| SAVED["saved receipts of a flight"]
  APP <--> RECORD["run_record.rs<br/>lock and run records"]
  CLI <--> RECORD
```

- **One run at a time.** Flights, kit runs and builds of all processes share the lock `runs/run.lock` in the app's data folder. `runs/<run id>.json` holds the state of a run, and `runs/<run id>.cancel` asks a flight to stop.
- **`FlightBackend`** is the program that starts the game and flies the route once. Everything else about a flight is the same for all backends, so results stay comparable.
- **Tracks.** `console.rs` lists the VIrage tracks that Meridian knows, with their SHA-256 and zones. The project setting `freecam_track` chooses one, and an empty or unknown value means the first. Flights are grouped by the SHA-256 that VIrage reported (`freecam::track_group`), never by name.
- **`native`** (`src-tauri/src/flight`): Meridian's own program for the VIrage tracks, ported from the bundled fork (`flight/CREDITS.md`). It writes the same run folder (`run.json` with `schema` 2, `presents.csv`, `frames.csv`, `load.jsonl`), so everything after the flight is shared. It runs as `meridian-cli.exe flight-worker`, a process of its own, so that Abort can end it with the game, and one with a console, because a build started without one opens a new window.
  - `build.rs` compiles `flight/dll` and puts it into the program: a DLL and a program from different versions cannot meet. The tracks in `flight/tracks` are compiled in too.
  - `worker.rs` prepares the run folder and follows the DLL. `game.rs`, `tree.rs` and `inject.rs` know the game's processes and load the DLL. `load.rs` samples the PC's load once a second. `rules.rs` and `frames.rs` judge the flight and touch no game, so saved flights can be judged again: `FLIGHT_REPLAY=<folder> cargo test -p meridian --lib saved_flights -- --ignored`.
  - The DLL is called `virage.dll` in the run folder, and `VIRAGE_FLIGHT` and the `virage:` lines in the log keep their names, because builds look for them to set themselves up for a benchmark.
  - Windows' crash reporters (`WerFault.exe`, `WerFaultSecure.exe`, `WerMgr.exe`) are never ended. A crashed game stays up to 30 seconds for its report.
- **`memguard.rs`** ends the game when the PC runs out of memory. Its limits are the same for all backends.
- **[`meridian-mcp`](https://github.com/ERROR890/meridian-mcp)** (separate repository, `GPL-3.0-only`): a thin MCP server over stdio that calls `meridian-cli`. It has three tools: `run_flight`, `get_run_status` and `get_parity_report`. Starting flights through it needs a setting in Meridian that is off by default. The setup is in the README under "AI assistants (MCP)".
- **`meridian-runner`** (separate program, `GPL-3.0-only`, not published yet): Meridian's own `FlightBackend`. It flies JSON routes, records new ones and measures frames with PresentMon, so it can also measure builds that use Vulkan. The project setting `freecam_backend` chooses it. `native` is the default, and any value other than `runner` in that setting means `native`.
- **`meridian-audit.exe`** checks the saved receipts of a flight offline against the rubric in [INTEGRITY.md](INTEGRITY.md). It starts no game, and a gate that it cannot check is never a PASS.
