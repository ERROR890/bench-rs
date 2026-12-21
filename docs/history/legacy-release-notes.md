# Release notes

Version highlights moved from [README.md](../README.md).
Usage details live in the [user guide](user-guide.md).

## FairBench Kit, run queue and build management (0.1.9)

- **Test Kit selector:** choose **Standard Kit** (actiVIty FAIRkit) or **FairBench Kit** in the sidebar or on Home. Each Run Queue row stores its own target profile (Series S / Series X) and Test Kit; select rows and use **Apply to selected** to change them.
- **FairBench Kit (`fairbench-kit`):**
  - Runs the 4-pass suite: `pass0_prologue` cold boot, `pass1_save1`, `pass2_save2`, deterministic `pass3_city` sprint/pan.
  - Audits G1–G4 + Item 5 (`gate_receipt.json`) with `fair.json` guardrails.
  - Collects 1 Hz VRAM telemetry and PresentMon frametime/stutter metrics.
  - Studio locates `fairbench-kit` beside the app, via `LUNA_FAIRBENCH_KIT`, or you can import it as a kit.
  - Imported kits extract to a visible `LunaKit-<name>` folder beside the game `.exe`. Use **Open Kit Folder**.
- **Clean-only ZIP pulls:**
  - Studio waits for the runner process to exit.
  - It follows `FAIRBENCH_ZIP=`, `.zip.tmp` → `.zip` + `.ready` markers and the runner output directory.
  - It then copies completed zips atomically.
  - Cancelled/invalid/crashed runs never upload or import a broken zip.
  - Their `failed_runs/<run_id>/` logs are opened from **Failed runs** / the cancellation dialog.
- **Gate verdicts:** the Results page shows the selected run's `gate_receipt.json` verdicts (`G1`–`G4`, `Item 5`, overall receipt and `consoleValuesHeld`).
- **Batch GitHub imports:** paste multiple GitHub/release URLs separated by newlines or commas in **+ Add source(s)**; all are added to the catalog and Run Queue in one action and can be downloaded/compiled in the background batch.
- **Interactive Run Queue:** the Home Run Queue panel lists every queued build, its revision/commit, profile, test kit and status. Reorder with Up/Down, pause/resume or remove individual rows, edit profile/test kit per row, or launch **Run selected** / **Run queue**.
- **Local builds:** import an already-downloaded or locally compiled `.exe`/folder from **Builds** → **Import local .exe / Import local folder**. Metadata is stored by SHA-256 and path; re-importing/moving the same build updates the reference instead of re-cloning or rebuilding.
- **Input hold + focus:** synthetic keys (Enter, menu confirmations, pass3 city traversal) hold at least 80 ms; focus acquisition retries and verifies the target window handle. Activity-kit Alt focus taps are repaired at launch to a held tap (≥60 ms).
- **Larp-family builds:** Larp, Larp RTX and Funk Larp (plus other forks) are detected via build-info/env-prefix metadata and exe names; FairBench receives the detected prefix (e.g. `LARP`, `FUNK_LARP`) and Studio passes per-item profile/test kit settings cleanly.

## FairBench Director + Results Screen (0.3.0)

- FairBench Kit now ships an injected `fairbench_director.dll` companion (`\\.\pipe\fairbench_director`):
  - Record Mode hotkeys: `F9` start/stop, `F10` marker
  - Catmull-Rom timeline replay
  - Weather/follow-entity/firefight/explosion triggers (seed 1337)
  - Clean `input_fallback` when a build has no director exports
- `audit_gates.ps1` now requires:
  - all RT counters for G2
  - both `DispatchMesh` and `ExecuteIndirect` for G4
  - Item 5 holds when `sdk_presented_frames` is absent
  - Console parity fails on missing expected readback keys and shader-replacement findings
- Every completed run writes a cyberpunk-style `results_screen.json` + `results_screen.png` into the ZIP.
  Luna's Results page renders the sections, per-pass breakdown, and integrity gate strip.
