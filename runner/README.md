# meridian-runner

Flies the camera along a route or a multi-zone track in the running game, measures the frames with PresentMon and writes the results into one folder. It also lets a person fly the camera and records a route. Meridian starts it; `CONTRACT.md` describes everything that goes in and comes out.

One flight (`fly --route <file.json>` or `fly --track <file.json>`):

1. All files, the right to capture, and whether another game or build runs are checked before the game starts. Tracks that ask for unsupported scene controls (`riot`, `gang_war`, `enemies`) are refused here.
2. The build is started. If its program starts the game as a second process, the runner finds that process by the title that it has loaded, and works with it. From 25 s on, Enter is pressed every 12 s until the game world runs, only while the game's own window is in front. **Nobody should use the PC during this time.**
3. `runner_camera.dll` is loaded into the game. It waits until loading is over, holds time of day and weather, and puts the camera at the start of the route.
4. For each zone of a track: any supported scene controls (`invincible`, `no_wanted`, `traffic`) are applied, the player is teleported to the zone's `place` if given, the camera moves to the start, waits for steady frames and `settle_s`, measures the camera lag, flies the route (applying any `clock_changes`), and gives everything back before the next zone.
5. PresentMon captures only this game's process; for a track, `result.json` reports each zone and pools all route frames together at the top level.
6. Camera, time of day, weather and scene controls are given back, the game is closed the normal way, and the camera log is judged.

## Tracks and routes

`routes\meridian-city.json` (6 zones) and `routes\meridian-riot.json` (1 zone) fly camera paths that ERROR890 and BZRK made for Meridian's Activity Kit. `meridian-city` runs with no unsupported scene controls; `meridian-riot` is kept as a valid track file and refused before game start, so releases leave it out, because `riot`, `gang_war` and `enemies` have no safe implementation on title build 1.0.2.1.

Meridian moved the zones of `meridian-city` to real streets and renamed them:

| Zone | What it shows | Speed | Light and weather |
|---|---|---|---|
| `waterfront-towers` | around the towers at the waterfront | 22 m/s | noon, night from the middle on; clear |
| `beach-boulevard` | the boulevard behind the beach | 15 m/s | night, rain |
| `stadium-blocks` | small city blocks beside the stadium | 16 m/s | noon, rain |
| `canal-district` | a low district beside a canal | 16 m/s | night, noon from the middle on; clear |
| `high-rise-street` | very slowly along one high-rise | 2 m/s | noon, clear |
| `river-motorway` | **the fast zone**: over the river on the elevated motorway, down its ramp and along the city avenues | up to 45 m/s, 40 m/s or more for 61 % of the time | noon, night from the middle on; clear |

The camera is about 5 m above the street. The map behind the paths has no trees, lamps or signs.

## Record a route

`meridian-runner --record-route <name> --routes <folder> ...` starts the game in the same way. Then a small window opens in the lower right corner. While it has the keyboard, its keys fly the camera; the game gets none of them. Click on it if it says that the camera stands still.

- W A S D move level, E and Q go up and down, the arrow keys turn. Shift is faster (20 m/s), Ctrl slower.
- R starts and ends a recording of 5 s to 600 s. Escape ends the program.
- Saving is a command on stdin: `save` or `save <name>`. In Meridian it is a button. The other commands are `record`, `end`, `discard` and `stop`.
- If the game covers the window, press Alt and Enter in the game.
- The window runs in a process of its own, so a second `meridian-runner.exe` is normal. If the window fails, the reason is in `report.txt`, the camera stands still and a recording that runs is ended. It can still be saved on stdin for 120 s. Then the game is closed, and the run has the status `failed`.

The saved `<name>.json` can be flown at once. Look through a new route once before you measure with it.

## Build and test

```
cargo test --locked
cargo build --release --locked --config "target.x86_64-pc-windows-msvc.rustflags=['-C','target-feature=+crt-static','--remap-path-prefix=<home>\.cargo=cargo']"
```

Pass `--config` rather than setting `RUSTFLAGS`, because `RUSTFLAGS` replaces the `rustflags` in `.cargo\config.toml` and would drop `+crt-static`. The `--remap-path-prefix` flag keeps the user's home-folder path out of `meridian-runner.exe` and `runner_camera.dll`.

`meridian-runner.exe`, `runner_camera.dll` and the folder `tools` belong side by side. In `target\release` there is no `tools`, so give `--presentmon` there. In this repository PresentMon is in `assets\activity-kit\tools`, and `tools\package.py` puts it beside the runner. The tests use a stand-in for the game and for PresentMon, press no real key, and also pass when `tools\PresentMon.exe` is not in the checkout. Two more tests run only on request, with `cargo test --lib --locked -- --ignored`: one runs the real PresentMon, the other shows the recorder's window for 3 s.

## Good to know

- Capturing needs the Windows group "Performance Log Users". The runner never asks for administrator rights.
- The runner uses no network and installs nothing. It does not end a build by force that is the game itself, unless the runner is killed before the title is loaded. If the build starts the game as a second process, no process of both stays behind: what does not close is ended by force.
- `report.txt` says which process is the game.
- `camera.log` holds every frame of the camera; `src\log.rs` describes its lines.
- Sources of all numbers are in `SOURCES.md`, credits in `CREDITS.md`. License: `GPL-3.0-only`.
