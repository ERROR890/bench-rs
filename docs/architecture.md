# Architecture

```mermaid
flowchart LR
  UI["ui/ (static HTML, CSS, JS)"] -->|Tauri commands and events| APP["Meridian.exe<br/>src-tauri/src/lib.rs"]
  CLI["meridian-cli.exe<br/>cli.rs"] --> FLIGHT
  APP --> FLIGHT["freecam_run.rs<br/>settings, environment, watchdog, saving"]
  APP --> KIT["Save-Game Kit and Alternate Kit<br/>PowerShell and PresentMon"]
  FLIGHT --> BACKEND["FlightBackend<br/>flight_backend.rs"]
  BACKEND --> VIRAGE["virage.exe (bundled fork)"]
  FLIGHT --> AUDIT["audit.rs<br/>gates and parity"]
  APP <--> RECORD["run_record.rs<br/>lock and run records"]
  CLI <--> RECORD
```

- **One run at a time.** Flights, kit runs and builds of all processes share the lock `runs/run.lock` in the app's data folder. `runs/<run id>.json` holds the state of a run, and `runs/<run id>.cancel` asks a flight to stop.
- **`FlightBackend`** is the program that starts the game and flies the route once. Everything else about a flight is the same for all backends, so results stay comparable.
- **`memguard.rs`** ends the game when the PC runs out of memory. Its limits are the same for all backends.
- **[`meridian-mcp`](https://github.com/ERROR890/meridian-mcp)** (separate repository, `GPL-3.0-only`): a thin MCP server over stdio that calls `meridian-cli`. It has three tools: `run_flight`, `get_run_status` and `get_parity_report`. Starting flights through it needs a setting in Meridian that is off by default. The setup is in the README under "AI assistants (MCP)".

## Planned

- **`meridian-runner`**: Meridian's own `FlightBackend`. It is still being investigated. VIrage stays the default until flights with both agree. Routes then live in `routes/*.toml`, with `virage-reference.toml` as the compatibility preset (GPL credit to The VIrage Team).
