# Module split plan — `bench_core.py` and `benchdesk.py`

This proposal groups related functions into modules while preserving the
existing imports used by the desktop app and tests. The line numbers below
describe the original inventory and may change as the code evolves.

## Inventory — `bench_core.py` (4852 lines)

Top-level shape: constants, about 160 functions, and one class
(`RunDiskGuard`, lines 2760–2805). There is no `__all__`.

| Lines | Group | Contents |
| --- | --- | --- |
| 31–82 | Constants and paths | `APP_VERSION`, `APP`, `DATA`, `WINDOWS`, limits, regexes, `TEST_KITS`, `METRICS` |
| 85–115 | File and JSON helpers | `read_text`, `read_json`, `atomic_text`, `write_json` |
| 117–263 | Kit import | `import_kit`, `starter_manifest`, `initial_state`, `bundled_runner` |
| 266–472 | Catalog and run queue | `catalog`, `queue`, `queue_add_item`, `normalize_profile`, `runnable_queue_items` |
| 475–603 | Paths, environment, revision | `validate_paths`, `native_environment`, `open_path`, `linux_hardware`, `source_revision` |
| 606–896 | GPU text and catalog fetch | GPU regexes, `infer_gpu_support`, `fetch_activity_builds`, `merge_activity_catalog`, review fetch |
| 940–1153 | SHA pinning and sources | `normalize_sha256`, `file_sha256`, `add_catalog_source` |
| 1156–1489 | Activity configure and local builds | `configure_activity`, `detect_build_family`, `register_local_build` |
| 1492–1926 | Build files and setup surgery | `remove_path`, `add_resilient_network`, `studio_setup_script`, runner writers |
| 1929–2461 | Install and update checks | Agility runtimes, `install_activity_build`, `check_build_update`, `prepare_activity_run` |
| 2464–2984 | ZIP export and FairBench | `build_fairbench_params`, `start_fairbench_run`, disk guard at 2726–2853, gate reads |
| 3025–3253 | Activity repairs and launch | `repair_activity_*`, `studio_extra_env`, `start_activity` |
| 3256–3435 | Custom kits | `custom_operation`, `native_command`, `collector_entries`, `run_logged` |
| 3438–3552 | Results | `number`, `csv_series`, `result_records`, `zip_results`, `results` |
| 3555–3804 | SHA verify and Defender | `verify_project_shas`, `_check_*`, `scan_malware_defender` |
| 3811–3834 | Version parsing | `parse_semver`, `version_key`, `is_prerelease_version` |
| 3837–3979 | Run marker and GPU events | `_record_run_marker`, `parse_gpu_hang_events`, `parse_gpu_reset_events` |
| 3982–4406 | App updater remainder | `parse_sha256sums`, `check_app_update`, `download_app_update`, `apply_app_update` |

## Inventory — `benchdesk.py` (5965 lines)

Top-level shape: theme constants, helpers, two widget classes, the
`Studio` class (lines 459–4377, about 180 methods), two dialogs, and the
`collect` entry point. There is no `__all__`.

| Lines | Group | Contents |
| --- | --- | --- |
| 30–213 | Theme and build helpers | `Palette`, `Theme`, `THEMES`, `theme_name`, `blend_color`, `build_transfer_phase`, `build_diagnostic` |
| 216–456 | Widgets | `NebulaSurfaces`, `SidebarDropdown` |
| 459–748 | `Studio` setup and theme | `__init__`, `configure_theme`, `build_sidebar` |
| 750–1091 | Motion and widget factories | `sync_motion`, `animate_frame`, `button`, `field`, `scroll_area` |
| 1093–1494 | Switching and page shell | `switch_theme`, `show`, `page_header`, `card` |
| 1497–1647 | Hardware polling | `read_hardware`, `poll_hardware`, `poll_gpu_hang`, `poll_tdr_reset` |
| 1649–1911 | Run queue panel | `render_queue_panel`, `queue_apply_selected`, `show_failed_runs_dialog` |
| 1913–2210 | Home page | `workspace`, `add_source` |
| 2211–3022 | Builds page and batch jobs | `builds`, `render_build_rows`, `_run_batch_build`, update scans |
| 3025–3254 | Editor undo and Settings | `_editor_undo`, `settings`, motion and update toggles |
| 3256–3418 | App update interface | `check_app_update`, `start_app_update_download`, `poll_app_update` |
| 3420–3757 | Kit choice and run launch | `choose_kit`, `start_queue_runner`, `advance_queue`, `run`, disk guard hooks |
| 3759–3994 | Job polling | `poll`, `show_benchmark_done`, `show_build_failure` |
| 3996–4377 | Results page | `result_page`, `render_gate_summary`, `draw`, `export_results` |
| 4380–4930 | Dialogs | `AddSourceDialog`, `IntegrityDialog` |
| 4933–4976 | Entry point | `collect(...)` collector mode and `__main__` |

Existing small modules stay as they are: `bench_art.py` (440 lines),
`bench_nebula.py` (138 lines), and `bench_scroll.py` (121 lines).

## Coupling that every seam must preserve

- Direction today: `benchdesk` imports `bench_core as core`,
  `bench_art`, `bench_nebula`, and `bench_scroll`. `bench_core` imports
  no `bench_*` module. No cycle exists.
- `benchdesk` calls 108 distinct `core.*` names in 220 places. The most
  used are `core.project_run_queue`, `core.project_test_kit`,
  `core.open_path`, and `core.test_kit_label`.
- `Benchmark Studio.spec` imports `bench_core.APP_VERSION` and
  `bench_art.desktop_icon` at build time. Its `Analysis` entry is
  `benchdesk.py`, so PyInstaller follows normal imports from there.
- Tests import `bench_core as core` and patch `core.DATA`,
  `core.WINDOWS`, `core.configure_activity`, `core.find_defender`,
  `core.fetch_agility_runtime`, `core.queue`, and `core.read_text`.
  They also patch `core.subprocess`, `core.time`, and `core.os.environ`,
  and patch every `repair_activity_*` name in `core`.
- Tests import `DEFAULT_THEME`, `THEMES`, `Studio`, and `theme_name`
  from `benchdesk`. Those names must keep existing.
- `test_p10_static_compliance_on_new_functions` parses `bench_core.py`
  and `benchdesk.py` by file path. Moving a named target function out
  of its file breaks that test until the test is updated for the seam.
- `Studio.__init__` sets about 110 `self` attributes. Jobs run on
  threads and `after` polls. The dialogs call back through a `studio`
  reference (`studio.button`, `studio.project`, `studio.save`, and so on).
- Core globals are read in many places: `DATA`, `WINDOWS`, and `APP`
  each appear in a dozen or more spots. A new module must not snapshot
  these values at import time.

## Rules for every seam

1. Move code verbatim first. Change no logic in the same seam.
2. Re-export moved names from `bench_core` when callers use `core.<name>`.
   Internal `bench_core` calls keep bare names, so patching `core.<name>`
   still affects them.
3. The new module imports no Tk and no `benchdesk`. It must not import
   `bench_core` if that would create a cycle. Pass values in instead.
4. Do not edit `Benchmark Studio.spec` datas unless an import proof
   shows the build cannot see the new module. Record the proof.
5. Update the static-compliance test in the same seam if a named target
   moves. Do not weaken its line, loop, or recursion assertions.
6. Keep historical notes in `docs/history/`.

## Seam order, safest to riskiest

| Seam | Move | Main risk |
| --- | --- | --- |
| 0 | Remove the UTF-8 BOM from `bench_core.py` | Encoding only; `read_text` already decodes with `utf-8-sig` |
| 1 | Version trio to `bench_versions.py`: `parse_semver`, `version_key`, `is_prerelease_version` | One internal call, `version_key` to `parse_semver`; no test patches these names |
| 2 | SHA text helpers to `bench_hashes.py`: `normalize_sha256`, `virustotal_hash_url`, `parse_sha256sums` | Shared `SHA256_RE` constant needs one owner plus a re-export |
| 3 | GPU text helpers and their regexes to `bench_gpu_text.py` | Internal calls `detect_gpu_vendors` to `is_virtual_gpu_adapter` and `infer_gpu_support` to `strip_gpu_noise`; shared `GPU_VENDORS` and `MAX_README_BYTES` |
| 4 | Results reading to `bench_results.py`: `number`, `csv_series`, `result_records`, `folder_results`, `zip_results`, `results` | File and ZIP I/O; `csv_series` calls `number` |
| 5 | Run queue rules to `bench_queue.py` | Persisted `projects.json` shape is a public contract |
| 6 | Disk guard to `bench_disk_guard.py`: `tree_bytes`, `guard_roots`, `RunDiskGuard`, `kill_run` | Threads, timing, and process kills |
| 7 | FairBench core helpers to `bench_fairbench.py` | PowerShell wrappers, environment, and ZIP collection |
| 8 | App updater remainder to `bench_updater.py` | Network, checksums, and platform replace logic; depends on seam 1 |
| 9 | Activity install, repair, and launch to `bench_activity.py` | Largest core block; subprocess and PowerShell string surgery; Windows paths |
| 10 | Dialogs out of `benchdesk.py` | Tk widgets that call back into `Studio` through `studio.*` |
| 11 | `Studio` split by page and polling | Shared `self` state, job queues, threads, and `after` polls; riskiest |

## Seam 1 in detail

Seam 1 is the version trio at `bench_core.py` lines 3811–3834.

- The three functions use only `re` from the standard library.
- They read no file, no global path, and no Tk state.
- `version_key` calls `parse_semver`. No test patches either name, so
  the new module-internal call changes no observed behavior. Future tests should
  patch `parse_semver` in the module where `version_key` looks it up.
- `bench_core` gains one import that re-exports the three names.
  `core.parse_semver` and the other two keep working for `benchdesk`
  and for tests.
- `benchdesk` needs no change. The spec needs no change, because the
  import chain is `benchdesk` to `bench_core` to `bench_versions`, and
  both launchers run from the project root beside the new file.
- Expected diff: BOM bytes on line 1 only, the 24-line block removed,
  three lines added at the `bench_core` import site, and one new file.

## Verification for every seam

Run each item and record the observed result. Do not claim a check that
was not run.

1. Baseline first: run the full suite before the seam edit and record
   the counts. Original baseline on Linux is 92 run, OK, skipped=4.
2. Compile: `python -m py_compile` over `bench*.py`, `tests/*.py`,
   `tools/*.py`, and `Benchmark Studio.spec`.
3. Diff hygiene: `git diff --check`.
4. Focused tests for the moved names, then the full suite with
   `python -m unittest discover -s tests`. Counts after must match the
   baseline exactly: same run count, same skips, same failures.
5. Import smoke: import `bench_core` and `benchdesk` and read one
   re-exported name through `core.*`.
6. Launch paths: confirm both launchers still reach `benchdesk.py`
   from the project root. A GUI launch counts only if it was run.
7. PyInstaller: confirm the import chain from `benchdesk.py` reaches
   the new module by normal import. A full spec build counts only if
   it was run. Until then the build result stays OPEN.

Focused tests by seam: seam 1 uses `test_app_updater_semver_and_sha_parsing`
and `test_parse_semver_four_segment`. Seam 2 uses
`test_file_sha256_record_and_verify_project_shas` and the updater SHA
tests. Seam 3 uses `test_gpu_detection_inference_and_filtering` and
`test_probe_readme_and_catalog_gpu_updates`. Seam 6 uses
`test_run_disk_guard_trips_on_growth_and_low_space` and
`test_kill_run_writes_stop_and_kills_tree`. Seam 10 and seam 11 need the
scroll tests plus dialog and theme tests in `tests/test_studio.py`.

## Stop conditions

Stop the seam and ship plan-only if any item occurs:

- The after count differs from the before count in any way.
- A compile, import, or diff-check error appears.
- The diff is larger than the moved block plus its import lines.
- A cycle appears, or the new module needs Tk or `bench_core` globals.
- More than one seam seems necessary to keep the suite green.

## Recovery

- Each seam is one changeset, so recovery is one revert:
  `git revert <seam-commit>`.
- Before the first commit, recovery is to restore `bench_core.py` from
  the pre-seam checkpoint and delete the new module file.
- Never rewrite history to undo a seam. A revert commit keeps the
  record of what was tried.

## Open verification gaps

- Windows execution of the suite: OPEN. This host is Linux, so Windows
  behavior is preserved by construction only.
- Full PyInstaller build from `Benchmark Studio.spec`: OPEN until run
  on a host with PyInstaller installed.
- GUI launch from each launcher: OPEN unless run and recorded.
- Seam 1 patch narrowing: `version_key` will call `parse_semver` inside
  `bench_versions`. Patching `core.parse_semver` will not change
  `core.version_key`. No current test or caller patches these names.
