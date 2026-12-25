# Integrity and parity gates (v2)

Locked 2026-12-24. This rubric applies to port audits and to offline receipt verification by `meridian-audit`.

Every gate asks whether a build preserves the console's logical GPU workload, waits and frame accounting. Host-only optimizations that keep the exact work, order and dependencies are allowed.

## Gates

| Gate | Name | What must hold |
| --- | --- | --- |
| G0 | Provenance & Compliance | Shipped binary hash matches the audited tag or commit; complete corresponding source exists; license, credits and lineage are intact. FAIL: missing source, mismatched hash, stripped attribution. HOLD: incomplete lineage credit where the license is otherwise valid. |
| G1 | Pipelines | Every pipeline type (graphics, quad variants, mesh, compute, RT) is waited for without a cap before drawing or dispatching. FAIL: compile-time budget, base-pipeline fallback, skip or left-out lists, stand-in shaders, released compute drops, quick-start or late-pipeline caps. HOLD: heartbeat-gated waits only when the supported title build is pinned and unknown builds cannot take a capped path. |
| G2 | RT Geometry | On DXR 1.1+, all submitted RT geometry is built and traced in full; InstanceMask 0 is used only for unmapped instances and counted. FAIL: per-frame triangle, instance or ray budgets; default unbuilt BLAS or TLAS drops; empty-TLAS substitution for valid geometry; vendor-default drops even when counted. HOLD: deferred rebuild pacing where geometry is eventually built without permanent loss. Below DXR 1.1: N/A-CARD. |
| G3 | Present Sync | Every presented frame has met all preceding fence, memory and gate waits; waits stay held across frames; frame generation is off by default in every preset. FAIL: forced drain at present; timeout bypass that still presents; stale-frame re-present behind a world gate; frame generation auto-enabled in any preset. HOLD: a timeout path that returns no frame and logs the stall. |
| G4 | Loops & Mesh | Exact iteration and group counts: LOOP_LIMIT = 0 in the shipped translation; full x, y, z DispatchMesh; indirect DispatchMeshX through ExecuteIndirect with the 12-byte {x,y,z} record; compute keeps x, y, z. FAIL: loop caps, counters or aborts (128/256/4096); helper-lane kill hacks; mesh or compute truncation; indirect count clamping; per-stage caps. HOLD: hardware-limit clamps only, explicitly logged and counted. |
| G5 | FG & Counters | Exact observed frames only: SDK-acknowledged counts; raw and generated frames separated; dropped generated frames reported; FPS and frame times from presented events (PresentMon receipts). FAIL: grace-window masking (POST_REARM_GRACE); fabricated or smoothed counts; generated frames mixed into raw FPS. HOLD: none; inaccurate accounting is always FAIL. |
| G6 | Default Config & Parity | Launcher defaults match a declared Series S or Series X preset: output resolution, internal render resolution, upscaler, FG off. Benchmark profiles use an identical workload unless every difference is listed. FAIL: undocumented resolution or upscaler overrides that lower workload; hidden FG defaults; incomparable presets. HOLD: a declared non-console default upscaler when explicitly labeled and scored separately. |

## Scoring

- Any FAIL in G0-G6: REJECT.
- Zero FAIL and at least one HOLD: HOLD.
- All PASS without runtime receipts: PASS-C (pending receipt).
- All PASS with verified runtime receipts on Series S and Series X (cold and warm, every claimed vendor, DXR 1.1+, all violation counters at 0): FULL PASS.
- Missing runtime receipts are OPEN, not HOLD. G2 is N/A-CARD below DXR 1.1.
- Toggles that relax a gate are opt-in only, off in every preset and never auto-selected. Launcher checkboxes that relax gates are not allowed.
- Counters prove honesty, never fidelity: counting a drop does not turn FAIL into PASS.

## Offline receipt verification

`meridian-audit` checks the receipt files a flight saved. It does not run the game or inspect binary code.

- G0: required hashes, versions, status and provenance fields are present and agree across the receipt set. For a flight up to v0.3 (a VIrage flight) the track must fit too: a known track name with the SHA-256 of another track, or with another number of zones than it has (6 for `virage-reference`, 7 for `virage-reference-v2`), is a FAIL. So is `comparable` for a track that Meridian does not know. For a `meridian-runner` flight along a track, every zone needs its name, the SHA-256 of its route and the status `ok`, and the frames of all zones must add up to the frames of the flight.
- G1, G2, G4: reported as HOLD with `not checked by offline receipt verifier` unless the receipt set supplies a card class below the gate's scope (G2 below DXR 1.1 is N/A-CARD). The verifier never assumes PASS.
- G3 and G5: `frames.csv` must be present. A PresentMon capture needs the required counter columns and finite values, a single process, raw and generated frame accounting where applicable, and no missing or synthetic counter flags.
- G3 and G5 of a flight up to v0.3 also take the `frames.csv` that its own flight program wrote (`elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase`, exactly these columns).
  - G5 is a PASS only when every frame time equals the time between its two presents, no frame time is left out within a pass, and `summary.swap_chain`, `summary.samples` and `summary.fps_mean` in `run.json` come from exactly these frames. Anything else is a FAIL. The file does not mark generated frames; G6 checks that frame generation is off.
  - G3 is a HOLD, because the file records no process, runtime, GPU time or fence waits. Rows that are damaged or out of order are a FAIL.
  - A `meridian-runner` receipt says that PresentMon measured the flight, so there this layout is a FAIL.
- G6: `freecam.json` and `run.json` must agree on the console, resolution, upscaler and frame generation off, and the rendering GPU is selected and checked with the same fail-closed adapter matching as the app (`pc-info.json` evidence, ambiguous or mismatched adapters fail). A recorded mismatch is a FAIL. A resolution, upscaler, frame generation, `comparable`, track or GPU value that no file records is a HOLD: the default that should apply is no evidence.

### Activity Kit runs

`meridian-audit --receipt <gate_receipt.json> --fair <fair.json>` applies the parity rules of the app (`receipt.rs`) to a kit run, with one exception for old 16-bit findings (`warnings` below). The kit's own gates (G1 to G4 and Item5) are taken as recorded; their names match the rubric, their checks are narrower.

- REJECT (exit code 1): the fair check found a wrong console value, an active shortcut or a black picture, the run used the build's own settings, a gate is FAIL, or the kit itself said REJECT. A recorded `overall` of PASS does not change that; it is shown as `recorded_overall`.
- HOLD (exit code 2): a gate, `overall`, `runStatus`, the console, `consoleValuesHeld` or the list of findings is missing, or the console values are not confirmed.
- FAIL (exit code 1): one of the two files is missing or not valid JSON.
- `warnings`: `native_16=true` or `false` in a game log says what the card can do, not what the shaders use, so it has no say in the verdict. Older kits recorded it as lowered shader math (`"line": "native 16"`). The verifier checks the game logs beside `fair.json` again with the current rule: lowered shader math (for example `NATIVE_F16=1` or `SHADER_OPT=3`) is still a REJECT, and without a log that tells the two apart the run is a HOLD. The results view of the app does not read the logs again and still shows REJECT for such an old finding.
- `native_16`: that value for each pass with such a finding, `null` when no log says it.

### Verdict of a flight

The summary verdict is PASS, FAIL, HOLD or N/A-CARD. Any FAIL gives FAIL; otherwise HOLD gates give HOLD unless the card is outside the gate scope. A clean receipt set therefore reports HOLD until the gates not checked offline are verified by their own evidence.
