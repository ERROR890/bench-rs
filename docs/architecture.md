# Architecture

```mermaid
flowchart LR
  UI["ui/ (static HTML, CSS, JS)"] -->|Tauri commands and events| APP["Meridian.exe<br/>src-tauri/src/lib.rs"]
  CLI["meridian-cli.exe<br/>cli.rs"] --> FLIGHT
  APP --> FLIGHT["freecam_run.rs<br/>settings, environment, watchdog, saving"]
  APP --> KIT["Activity Kit<br/>PowerShell and PresentMon"]
  FLIGHT --> BACKEND["FlightBackend<br/>flight_backend.rs"]
  BACKEND -->|default| VIRAGE["virage.exe (bundled fork)"]
  BACKEND -->|optional| RUNNER["meridian-runner.exe<br/>runner.rs, routes.rs"]
  FLIGHT --> AUDIT["audit.rs<br/>gates and parity"]
  CHECK["meridian-audit.exe<br/>integrity.rs"] -->|reads| SAVED["saved receipts of a flight"]
  APP <--> RECORD["run_record.rs<br/>lock and run records"]
  CLI <--> RECORD
```

- **One run at a time.** Flights, kit runs and builds of all processes share the lock `runs/run.lock` in the app's data folder. `runs/<run id>.json` holds the state of a run, and `runs/<run id>.cancel` asks a flight to stop.
- **`FlightBackend`** is the program that starts the game and flies the route once. Everything else about a flight is the same for all backends, so results stay comparable.
- **`memguard.rs`** ends the game when the PC runs out of memory. Its limits are the same for all backends.
- **[`meridian-mcp`](https://github.com/ERROR890/meridian-mcp)** (separate repository, `GPL-3.0-only`): a thin MCP server over stdio that calls `meridian-cli`. It has three tools: `run_flight`, `get_run_status` and `get_parity_report`. Starting flights through it needs a setting in Meridian that is off by default. The setup is in the README under "AI assistants (MCP)".
- **`meridian-runner`** (separate program, `GPL-3.0-only`, not published yet): Meridian's own `FlightBackend`. It flies JSON routes, records new ones and measures frames with PresentMon, so it can also measure builds that use Vulkan. The project setting `freecam_backend` chooses it. VIrage is the default, and anything but `runner` in that setting means VIrage.
- **`meridian-audit.exe`** checks the saved receipts of a flight offline against the rubric in [INTEGRITY.md](INTEGRITY.md). It starts no game, and a gate that it cannot check is never a PASS.
