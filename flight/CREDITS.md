# Credits

This folder and `src-tauri/src/flight` are Meridian's own flight program for the tracks of
[VIrage](https://github.com/VIrage-bench/VIrage) by The VIrage Team (GPL-3.0-or-later). They come from
Meridian's fork of VIrage 0.7.3 ([vIrager](https://github.com/ERROR890/vIrager), tag `v0.1.0-dora.2`, with
later changes) and are part of Meridian under `GPL-3.0-only`, which that license allows.

- `dll/` is the DLL that flies the camera in the game, from the fork's `crates/virage`.
- `tracks/` are VIrage's tracks, unchanged: results are compared by their SHA-256.
- `src-tauri/src/flight` is the fork's Python runner and its load sampler, rewritten in Rust in December 2026.

VIrage builds on the work below, and so does this.

| Project | What it takes from it | How |
| --- | --- | --- |
| [ScriptHook VI](https://github.com/modpapi/scripthook-vi) and its GTA VI NativeDB (CC BY 4.0) | The addresses and argument layouts of the game's script functions (natives); how its script tick and story-mode gate work | `dll/src/natives.rs` and `scout.rs` call natives at addresses from its table, and `tick.rs` and `script.rs` follow its tick rules, rewritten in Rust. None of its code is built or shipped |
| [BenchFlight](https://github.com/fixafail/BenchFlight) | The idea of loading the benchmark into a port that was not built for it | `src-tauri/src/flight/inject.rs` and the DLL's load-time thread. Ideas only: none of its code is used |
| [GTAVI-Bench](https://github.com/Kiloutre/GTAVI-Bench) | The camera-only flight: a scripted camera flies the route, the character stays put | `motion = "camera"` in the tracks. Ideas only: none of its code is used |
| [Victory](https://github.com/modpapi/scripthook-vi/blob/main/hosts/victory/load_host_dlls.patch) and Kelvaroq | The ports VIrage was built on, and their `LOAD_DLLS` support | Started like any other port |
| [Androtim](https://github.com/VIrage-bench/VIrage/pull/22) | MiniXS support: recognising the port, its `LARP_*` settings and its separate log (MIT) | `src-tauri/src/flight/worker.rs`, from VIrage's pull request #22 |
| [VIrage pull request #118](https://github.com/VIrage-bench/VIrage/pull/118) | Following the game through a launcher and through a restart | `src-tauri/src/flight/tree.rs` and `game.rs` |
| [windows-sys](https://github.com/microsoft/windows-rs) (MIT, `licenses/windows-sys-LICENSE.txt`) | Windows API bindings | Compiled into the DLL and into Meridian |

If you take natives from another table, credit it here and next to the code that uses them.
