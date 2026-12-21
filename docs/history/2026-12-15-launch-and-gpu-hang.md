# Launch and GPU hang incident

## 2026-12-15 — Elevation cwd loss + false GPU-hang banner (FIXED in 0.1.5.1; Results-refresh hardening in 0.1.5.2, tests green)

**Reported (0.1.5, AMD 375 / Radeon 890M):** launch → UAC accepted → prints
no-code NOTE → exits immediately, no logs; next launch shows stale
`Last session ended in a GPU hang` banner.

**Root causes**
1. Silent early exit: elevated `Start-Process -Verb RunAs` (studio broker in
   `bench_core.start_activity`, and kit `Start-Bench.ps1` self-relaunch) passed
   no `-WorkingDirectory`, so the elevated child starts in
   `C:\Windows\System32`; downstream relative-path assumptions break and the
   elevated console closes unseen. Kit GameExe check also `return`ed silently.
2. False hang banner: `last_gpu_hang()` attributed any Event 153 within 6 h
   before an Event 41 boot to the previous Studio session, regardless of
   whether anything ran; `latest_gpu_reset()` live poll could also fire on a
   pre-session reset.

**Fixes (bench_core.py / benchdesk.py only)**
- Broker + kit relaunch now pass `-WorkingDirectory <kit root>`; kit relaunch
  patched idempotently at launch (`repair_activity_start_launcher`, same
  pattern as the bench.ps1 repair). Launcher body casts Code/Only to string.
- Kit GameExe failure now `Write-Host STOP …; exit 1` (visible) instead of
  silent `return`.
- Run marker (`%LOCALAPPDATA%\Benchmark Studio\.last-run.json`): recorded in
  `start_activity`, finished in `poll()` on Benchmark job exit.
  `last_gpu_hang()` only reports hangs inside `[started, finished]`;
  no marker ⇒ no banner. Live TDR poll seeds its baseline silently at startup.

**Verification:** `py_compile` clean; `tests.test_studio` 43 tests OK
(4 new: hang window, marker window, broker cwd, kit repair). Diff:
bench_core.py +80/−, benchdesk.py +16, tests +60. Rebuild exe via existing
PyInstaller spec when shipping.

## Errata — 2026-12-17

The 43-test count above is stale. It described `tests.test_studio` only, at the time of the 0.1.5.1 fix.

At the 2026-12-17 audit, `tests/` held 92 test methods in total. They are spread across `tests/test_studio.py` and `tests/test_scroll.py`. The original entry above is preserved unchanged for history.

## Errata — 2026-12-17

The 92-test count above is stale too. At the 2026-12-17 cleanup on base
`acba0df`, the full suite held 191 test methods (192 with the new
release-restore traversal test), OK with skipped=4 in the isolated
runtime. The counts above are preserved unchanged for history.
