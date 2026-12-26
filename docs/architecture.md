# Architecture

```mermaid
flowchart LR
  UI["ui/ (static HTML, CSS, JS)"] -->|Tauri commands and events| APP["Meridian.exe<br/>src-tauri/src/lib.rs"]
  CLI["meridian-cli.exe<br/>cli.rs"] --> FLIGHT
  APP --> FLIGHT["freecam_run.rs<br/>settings, environment, watchdog, saving"]
  APP --> KIT["Activity Kit<br/>PowerShell and PresentMon"]
  FLIGHT --> BACKEND["FlightBackend<br/>flight_backend.rs, runner.rs, routes.rs"]
  BACKEND --> RUNNER["meridian-runner.exe<br/>runner/"]
  FLIGHT --> AUDIT["audit.rs<br/>gates and parity"]
  CHECK["meridian-audit.exe<br/>integrity.rs"] -->|reads| SAVED["saved receipts of a flight"]
  APP <--> RECORD["run_record.rs<br/>lock and run records"]
  CLI <--> RECORD
```

- **One run at a time.** Flights, kit runs and builds of all processes share the lock `runs/run.lock` in the app's data folder. `runs/<run id>.json` holds the state of a run, and `runs/<run id>.cancel` asks a flight to stop.
- **`FlightBackend`** is the program that starts the game and flies the route once. There is one, `meridian-runner`. The trait keeps the program apart from the rest of a flight, and tests put a stand-in there.
- **Tracks and routes.** `routes.rs` lists the files in `tracks` and `routes` of the runner's folder and the recorded routes in `freecam/routes`. The project setting `freecam_route` chooses one, and an empty or unknown value means the first track. Flights are grouped by the SHA-256 that the runner reported (`freecam::track_group`), never by name.
- **[`meridian-runner`](../runner)** (`runner/`, a workspace of its own): starts the game, flies the track or route, records new routes and measures the frames with PresentMon, so it can also measure builds that use Vulkan. `runner.rs` starts it and reads its `result.json`. [`CONTRACT.md`](../runner/CONTRACT.md) is the interface between the two, and `SOURCES.md` says where each number in it comes from.
- **Flights up to v0.3** were flown by a port of VIrage, which v0.4.0 removed. `console.rs` still names its two tracks, and `freecam.rs` and `integrity.rs` still read its `run.json`, so that old results can be shown and checked.
- **`memguard.rs`** ends the game when the PC runs out of memory. Its limits do not depend on the program that flies.
- **[`meridian-mcp`](https://github.com/ERROR890/meridian-mcp)** (separate repository, `GPL-3.0-only`): a thin MCP server over stdio that calls `meridian-cli`. It has three tools: `run_flight`, `get_run_status` and `get_parity_report`. Starting flights through it needs a setting in Meridian that is off by default. The setup is in the README under "AI assistants (MCP)".
- **`meridian-audit.exe`** checks the saved receipts of a flight offline against the rubric in [INTEGRITY.md](INTEGRITY.md). It starts no game, and a gate that it cannot check is never a PASS.
