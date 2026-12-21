# activity-bench-kit, patched release (test-kit-3): fixes + how to use

This folder is a clean copy of the canonical kit source tree with five targeted fixes.
The goal: a bench run can never silently produce **no frame times** (the FrameView 0-byte bug) and can never
ship a **>20 MB** zip.

Intel PresentMon 2.6.1 SHA256: `809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A` (980320 bytes).

## Files patched (before -> after)

| File | Before | After |
|---|---|---|
| `config.ps1` | `$BenchPresentMon` resolved from `tools\PresentMon.exe` **or** NVIDIA FrameView `PresentMon_x64.exe`. No validation. | Resolved **only** from `tools\PresentMon.exe` (or an explicit `$BenchPresentMon`, validated). FrameView fallback **removed**. New `Test-IntelPresentMon` / `Assert-PresentMon`: primary gate SHA256 == Intel 2.6.1 hash, else the `--help` first line (stderr) must match `^PresentMon 2\.`; FrameView 1.9 (blank version) is rejected. Fails fast naming the path + hash. Honors `-PresentMonPath` via `$env:BENCH_PRESENTMON` (validated). |
| `scripts\setup.ps1` (Step 8) | Downloaded PresentMon via `Get-Verified` (hash-checked) but did no post-check. | After the download: verifies `tools\PresentMon.exe` exists, hash == Intel SHA, and passes the Intel 2.x banner check; `Fail`s loudly otherwise. Download stays idempotent (hash-skip in `Get-Verified`). |
| `Start-Bench.ps1` | Elevation + PresentMon were only **NOTEs** and the bench continued. | Three **hard gates** before pass 1: (1) Elevation: Admin **or** Performance Log Users (S-1-5-32-559) passes; otherwise **one** self-elevating `Start-Process -Verb RunAs` relaunch (guarded by `BENCH_ELEVATED_RETRY=1`), then abort nonzero if still unprivileged / UAC declined. (2) PresentMon: `Assert-PresentMon`; abort if missing/wrong. (3) `fair\switches.json` validator (`Test-BenchSwitches`, `-Path` testable): 38 entries, every string name/value, `FRAME_RATE=60`, `UPSCALER=off`, resolution has `series-s`+`series-x`. Also snapshots switches.json bytes+SHA256 and restores it before each pack and in a `finally` if anything mutated it. Added `-SwitchesPath`/`-PresentMonPath` params; dot-sourcing defines helpers only (no bench run) via an `InvocationName -ne '.'` guard. |
| `scripts\run_bench.ps1` | Line 37 preload called unquoted (`-File $Preload`), which breaks on paths with spaces. No frame check. | Preload path quoted (`-File ('"' + $Preload + '"')`), matching `bench.ps1:153`. New `Assert-Frames($tag,$outDir)`: requires `<tag>.frames.csv` with >=2 data rows; called after `prologue-warm` and after `prologue`. On failure it **throws** (aborts the whole run, so no frame-less later passes/pack), pointing at `<tag>.presentmon.log` + elevation/PresentMon. A genuine crash / never-reached-world result is logged as a NOTE, not treated as a PresentMon failure. `*_watch.ps1` early-return path is unaffected. |
| `scripts\bench.ps1` | Comment said PresentMon = "NVIDIA FrameView SDK's copy or tools\PresentMon.exe". | Comment corrected to Intel PresentMon 2.x only; summary path (frame_time_source = `none: ...`) kept as-is (run_bench gate is the enforcement). |
| `scripts\pack_run.ps1` | Shrunk screenshots step-by-step; on failure printed `OVER 20 MB` and shipped a bloated zip. Copies all of `results\<Name>` (incl. any `.dmp`/`.etl`). | Tiered, with a **hard 20 MB cap**: Tier 1: exclude `*.dmp, *.mdmp, *.etl, *.etl.tmp, *.evtx` from the file walk and the zip (applied automatically when present). Tier 2 fallback: drop non-essential files >1 MB and truncate game logs to 256 KB ends. `*.json`, `*.frames.csv`, `*.log` and screenshots are always kept. If still over the limit after all tiers/steps, the partial zip is **deleted** and it throws (nonzero). Logs which tier/exclusions applied. |

`fair\fair.ps1` was **not** changed: the switches validator lives in `Start-Bench.ps1` (dot-source-safe).

## Usage

1. First time (gets Intel PresentMon and the runtimes): double-click **`1 - Setup.cmd`**. It fetches
   `tools\PresentMon.exe` (Intel 2.6.1) and verifies it. Safe to re-run.
2. Bench: double-click **`2 - Run bench.cmd`** and answer **Yes** to the admin (UAC) prompt. Or run
   `Start-Bench.ps1 -Code AV-XXXX-XXXX` from an elevated PowerShell. It now **refuses to start** without
   Administrator **or** "Performance Log Users" membership, since frame times via ETW need one of them, and the run
   would otherwise record `frame_time_source = none`.
   - Alternative without full admin: add the user to **Performance Log Users** (`net localgroup "Performance Log
     Users" <user> /add`, then sign out/in). PLU alone passes the gate.
3. Send the zips in `zips\` (each guaranteed <= 20 MB).

## Clean-copy exclusions

Copied with `robocopy /E` excluding `results\ zips\ gamelogs\ builds-work\ .git data_* *.zip *.log`.
The canonical kit contained **none** of these (no runtime/generated junk), so this is a faithful 76-file copy.
`saves\` and `universal\` were copied as-is; `queue.txt` was kept canonical (Setup rewrites it).

## Smoke tests (non-game, synthetic)

| Test | Result | Evidence |
|---|---|---|
| a) PresentMon validator | PASS | bundled `tools\PresentMon.exe` -> Ok (SHA256 match); FrameView -> rejected ("help banner 'Capture Target Options:'"); missing file -> rejected. |
| b) Intel ETW non-elevated vs explorer PID | PASS | `exit=6`; stderr `error: failed to start trace session: access denied.`; **no** 0-byte CSV written (not the silent FrameView behavior). |
| c) switches validator | PASS | real `fair\switches.json` -> Ok (38, 60, off); `FRAME_RATE=30` -> fail; `UPSCALER=on` -> fail; missing `series-x` -> fail. |
| d) elevation gate | PASS (predicate + inspection) | `Get-BenchPrivilege` in a non-elevated shell -> Admin=False PLU=False Ok=False. Gate relaunches once (UAC) then aborts nonzero; PLU alone passes. |
| e) pack_run 20 MB cap | PASS | synthetic 25 MB `.dmp` -> Tier 1 excluded it; zip 0.0 MB, `.dmp` absent, `site.json` + `prologue.frames.csv` + `prologue.log` present. |
| f) PS syntax (Parser::Tokenize) | PASS | all 6 patched `.ps1` parse with no errors. |

## Canonical single-binary exception

The **only** change in the canonical kit is the added `tools\PresentMon.exe`
(980320 bytes, SHA256 `809C3396...8142845A`), per the brief's explicit authorization. Nothing else in canonical
was touched (its `config.ps1` still has the old FrameView fallback; this patched copy is the fixed one).

## ETW orphan cleanup (2026-12-13)

**Root cause.** PresentMon is launched with `--session_name Bench_<Tag>` (`scripts\bench.ps1`) under a named
kernel ETW session. When a Find-Culprit probe pass crashes, or `bench.ps1` force-kills PresentMon after its 15 s
`WaitForExit`, that named session stays alive in `logman query -ets` with no consumer draining it. Accumulated
`Bench_*` sessions starve later passes of DxgKrnl events (millions dropped; `frames.csv` empty even when
elevated).

**Fix: `Clear-OrphanBenchEtwSessions`.** A never-throwing helper (duplicated in `scripts\bench.ps1` and
`Start-Bench.ps1`) that lists `logman query -ets`, matches kernel sessions anchored at line start `^\s*Bench_`
(never the NT Kernel Logger or any other session), and runs `logman stop <name> -ets`, ignoring a non-zero exit
(already-closed is fine). It uses `Write-Host` for messages so its return value (the number stopped) is the only
pipeline output.

**Call sites.**
- `scripts\bench.ps1`: in the sampling loop's `finally` (right after ensuring PresentMon is stopped, so a crashed
  or force-killed trace is cleaned); right after the normal PresentMon `WaitForExit(15000)` kill (belt-and-braces,
  idempotent); and in the never-started path before `exit 1` (clears a previous run's same-name orphan).
- `Start-Bench.ps1`: at startup after Gate 1 (elevation) passes and before Gate 2 (logman stop needs the same
  privilege; the count is logged), and inside the outer `finally` next to `Restore-Switches`.

**Verification (2026-12-13).**
- Parse: `Parser::ParseFile` -> 0 errors in both `scripts\bench.ps1` and `Start-Bench.ps1`.
- Smoke (AST-extracted helper, no bench body dot-sourced): helper returned 0 in both files, no error; `logman
  query -ets` `Bench_` session count 0 before and after; no ETW session created and no non-`Bench_` session touched.

## Launcher-stub process adoption (2026-12-14)
- Bug: builds with a GUI launcher stub (e.g. Kaixabank: `kaixabank-launcher` spawns the real game)
  hung on prologue warm-up. bench.ps1 resolved the stub process; its empty title meant
  fps/draws never parsed, Enter was never sent, Focus() failed (no window handle), so scripted
  inputs (S/W/L) were never sent and the pass timed out at the world timeout (Find-Culprit
  probes repeat the hang).
- Fix in `scripts\bench.ps1`:
  - New `Resolve-WindowedGameProc`: BFS descendants (depth <= 5) of the watched pid for a process
    with a main window; prefers an `N fps|native` title, else draws/dessins title.
  - In the sampling loop, after 10 s with no parseable title (before world/PresentMon start),
    adopt that descendant as `$p` (old pid kept as `$stubPid`, killed in cleanup after `$p`);
    log line names old/new pid+name.
  - Fallback at 60 s: title-scan adoption restricted to processes under `$BuildsDir`.
  - Pass summaries now record `watched_pid`, `watched_proc`, `last_title` (raw window title) so
    stuck-input reports are diagnosable from JSON.
- AST parse verified 0 errors. Not yet exercised against a live launcher-stub build run.
