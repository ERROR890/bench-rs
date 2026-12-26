# Credits

`meridian-runner` is licensed under `GPL-3.0-only` (see `LICENSE`). It builds on the work of others:

| Who | What we use | License |
|---|---|---|
| QFV and VIctory | the method of the script hook, the camera, the clock and the weather, and all offsets in the title | GPL-3.0-or-later |
| steenax | script hook and command table, through QFV | GPL-3.0 |
| sandbar | engine clock, through QFV | GPL-3.0 |
| ScriptHook VI NativeDB | the names, numbers and types of the title's functions | CC BY 4.0 |
| ScriptHookVI (nanoeray and contributors) | the native handler scanner method (`src/scan.h`) and scene-control call patterns (`no_wanted`, `traffic`, `probe_ground`, `map_ground`) | MIT |
| ERROR890 and BZRK | the camera paths in `routes/` for Meridian's Activity Kit; Meridian moved the six of `meridian-city` | GPL-3.0-only |
| PresentMon | `tools\PresentMon.exe` 2.6.1, unchanged; it measures the frames | MIT, see `tools\PresentMon-LICENSE.txt` |
| The Rust crates `blake3`, `serde`, `serde_json`, `sha2`, `windows-sys` | hashes, JSON, Windows functions | Apache-2.0, all of them also under other licenses (MIT, or CC0-1.0 for `blake3`) |

`SOURCES.md` says exactly what comes from where.

## Legacy result compatibility

Meridian v0.2 and v0.3 used a flight program derived from [VIrage](https://github.com/VIrage-bench/VIrage) by The VIrage Team (GPL-3.0-or-later), through Meridian's [vIrager fork](https://github.com/ERROR890/vIrager) of VIrage 0.7.3 and its later Rust port. We credit The VIrage Team and vIrager contributors for that work.

The v0.4.0 desktop app no longer uses the old flight runtime, DLL or reference tracks for new flights. It retains code and rules for reading and checking old results, including sustained background-load checks in `src-tauri/src/freecam.rs` and legacy receipt handling in `src-tauri/src/integrity.rs`. These compatibility paths are separate from `meridian-runner` and are retained under GPL-3.0-only. They do not make old measurements comparable with new flights.

The [original v0.3.1 flight credits](https://github.com/ERROR890/meridian/blob/3544d4cc3728e16ea7af789c77dd5fbaddcc8f05/flight/CREDITS.md) preserve the complete historical attribution, including its upstream contributors and licenses. For the new runner's third-party sources, use the table above and `SOURCES.md`.
