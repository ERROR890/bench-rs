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
