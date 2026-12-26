# Contract between Meridian and `meridian-runner`

Written on 2026-12-24 from Meridian's own needs and from the M3a probe. Nothing here comes from VIrage. The runner's writer may propose changes; both sides change this file first.

## Commands

```
meridian-runner fly --route <file.json> [common]
meridian-runner fly --track <file.json> [common]                        (see "Tracks")
meridian-runner --record-route <name> --routes <folder> [common]        (see "Recorder")
```

Common options:

| Option | Meaning |
|---|---|
| `--build <exe>` | the build, `victory.exe` or `larp.exe`. It may be a program that starts the game as a second process, see "Builds that start the game as a second process" |
| `--game <exe>` | the title's exe |
| `--console <id>` | `series-s` or `series-x`, passed on as `--console <id>` |
| `--prefix <NAME_>` | front part of the build's settings names (`VICTORY_`, `LARP_`), may be given more than once |
| `--cache <folder>` | passed on as `<prefix>CACHE_DIR` |
| `--data <folder>` | passed on as `<prefix>DATA_DIR`. Holds saves and settings. The runner never copies from or writes to the user's own save folder |
| `--settings <file>` | optional: a `settings.ini` that is copied to `<data>\7952987A\settings.ini` before the start |
| `--out <folder>` | must be empty or missing; receives all results |
| `--presentmon <exe>` | optional; default `tools\PresentMon.exe` next to the runner |

**Environment.** The caller sets up the build's settings. The runner passes its own environment on to the game unchanged, except: it sets the cache and data folders, and it removes `VICTORY_BENCH` and `LARP_TRAINER`, because both take over the camera or the title. It prints each change.

**Nobody is at the keyboard.** Meridian starts flights from a queue, so the runner itself brings the game from its start screens into the running world. In the M3a runs a script outside the probe did this: it brought the game's window to the front and pressed Enter every 12 s, from 25 s after the start until the world ran. Whatever way the runner uses, it acts only on the game process it started, sends a key only while that game's window is in front, and stops before the camera is taken.

## Input while it runs

One command per line on stdin: `stop` (end early, give the camera back, close the game the normal way). A closed stdin is not a stop. If the caller kills the runner, the DLL gives the camera back by itself. If the build has started the game as a second process, Windows ends both instead.

## Output

Progress goes to stdout, one JSON object per line, everything else to stderr:

```json
{"phase": "loading", "progress": 0.0, "text": "waiting for the end of loading"}
```

`phase` is one of `starting`, `loading`, `moving` (the world loads at the start of the route), `route`, `closing`, `done`. `progress` runs from 0 to 1 within `route` and is 0 before it.

## Files in `--out`

- `result.json`, always written, also after a failure:

```json
{
  "schema": 1,
  "runner_version": "0.1.0",
  "status": "ok | failed | stopped | not_judged",
  "reason": null,
  "build": {"exe": "...", "sha256": "..."},
  "game": {"exe": "...", "blake3": "..."},
  "console": "series-s",
  "route": {"name": "...", "sha256": "...", "seconds": 60.0, "time_of_day": "17:30", "weather": "..."},
  "camera": {"lag_frames": 1, "max_position_error_m": 0.0, "max_heading_error_deg": 0.0, "samples": 60},
  "capture": {
    "tool": "PresentMon 2.6.1", "sha256": "...", "runtime": "Other | DXGI",
    "frames": 0, "seconds": 0.0, "fps": 0.0, "low_1pct_fps": 0.0,
    "p50_ms": 0.0, "p95_ms": 0.0, "p99_ms": 0.0, "max_ms": 0.0,
    "gpu_busy_mean_ms": 0.0, "gpu_busy_p95_ms": 0.0
  },
  "game_exit_code": 0
}
```

- `frames.csv`: PresentMon's rows, unchanged, of the game's process.
- `camera.log`, `game-stdout.txt`, `game-stderr.txt`, `report.txt`.

A value that was not measured is `null`, never 0.

**Statistics.** Only frames of the swap chain with the most frames, whose start lies between the route's first and last moment by the shared Windows performance counter. `fps` is frames divided by the summed `MsBetweenPresents`. `low_1pct_fps` is 1000 divided by the mean of the slowest 1% of frame times (frame count divided by 100, rounded down, at least 1; this is Meridian's own rule). `p50`, `p95`, `p99` use the nearest rank. GPU values come from `MsGPUBusy`. CPU busy and wait are not reported: in the M3a test they were not usable with Vulkan.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | flown and measured |
| 1 | the flight failed a check, see `reason` |
| 2 | refused before the game was started (options, busy PC, wrong game or build, no right to capture) |
| 3 | stopped by the caller |
| 4 | the game ended by itself or crashed, also `0xC0000005` |

## Route file

```json
{
  "schema": 1,
  "name": "station-pan",
  "origin": "who made it, how and when",
  "time_of_day": "17:30",
  "weather": "...",
  "fov_deg": null,
  "samples": [{"t": 0.0, "x": 0.0, "y": 0.0, "z": 0.0, "yaw": 0.0, "pitch": 0.0}]
}
```

Seconds, metres and degrees. Yaw 0 is +Y and a left turn is positive. `t` starts at 0 and only grows. Position is interpolated between samples; yaw goes the shorter way round. Time of day and weather are set before the capture and held until the camera is given back. `fov_deg: null` keeps the game's own.

## Details agreed after step 1

- The game gets `-skipToIIS`, and its working folder is `--out`.
- The runner presses Enter from 25 s after the start, every 12 s, until a player exists. The world must run within 900 s of non-compiling time (a game process using more than half of all logical processors over several seconds counts as compiling shaders, and so does a build whose shader preparation counts up, see below) and within 3 hours (10,800 s) total. While the game compiles shaders, progress lines of `loading` report it in `text` with the minutes since the start, about once per minute. `stop` ends the wait immediately.
- A refusal (exit code 2) also writes `result.json`, except when `--out` cannot be used or is not empty.
- If the game ends by itself, `status` is `failed`. After a crash with `0xC0000005` it is `not_judged`. Both use exit code 4.
- `weather` is a name or a `0x` hash. A weather the title does not have fails the flight before anything is changed. After the flight the clock and the weather are set back to their earlier values; the title keeps that weather until it closes.
- `max_heading_error_deg` is the yaw error over all frames of the runner's camera.
- `progress` stays at 1 after the route. `stop` has no effect while the game is closing.
- `frames.csv` can be missing when no frame was shown.

### Builds that start the game as a second process

Some builds do not load the title in the program of `--build`. That program starts another one, and this child is the game.

- The runner looks at the started process first. If it has loaded the title, it is the game, and everything is as before.
- Otherwise the game is the process of the started tree that has loaded the title: a module with the title's hash in its name and the right PE timestamp. The name of the program does not count. Two such processes fail the flight.
- If no process of the tree has such a module, the runner looks for the title in private memory: a build can map it by hand. It is a committed private block that starts with a PE header with the title's exact timestamp and exact `SizeOfImage`. There must be exactly one in the whole tree; two or more fail the flight. All later checks are the same as for a module, and `report.txt` calls such an image `game_scarlett_master.exe`.
- Only processes that this start has created count. Windows keeps the list of them in a job object, so a process ID that was given out again is no danger.
- The keys, the DLL, the capture, the check for shader compilation, the watch for the end, the closing and `game_exit_code` all belong to the game process. `report.txt` names it.
- If the build has started other processes and none of them has the title yet, no key is sent. If that stays so to the end, `game_exit_code` is `null`, and `reason` or `report.txt` has the build's own exit code.
- `result.json` keeps its keys. `build` is the program of `--build`.
- After the game's end the other processes get 10 s to end by themselves. Then the runner ends them by force. It also ends the game by force if it does not close within 60 s of being asked. If the runner ends or is killed, Windows ends the whole tree.
- A build that is its own game process is never ended by force. One case is new: if the runner is killed before the title is loaded, Windows ends the build too, because nobody can know yet which kind it is.

### Builds that compile before they load the title

A build can print `Shader preparation: <count> of <total> records ...` on stderr while it compiles and the title is not there yet.

- As long as this count has risen within the last 30 s, the time counts as compiling, whatever the processor load is. The limit of 3 hours stays.
- A count that stands still for longer no longer counts as compiling. The 900 s limit then ends the wait, and `reason` has the last count.
- From the first such line until the title is found no key is sent, because Enter would cancel the preparation.
- The title is looked for in private memory only while the count does not rise, so it can be found up to 30 s late.

## Recorder (step 2)

`--record-route <name>` starts the game like a flight, up to the world-ready gate, and then lets a person fly the camera by hand. `--routes` is the folder for the finished files. `--presentmon` is not needed, and the right to capture is not checked. Two more options: `--time <HH:MM>` (default `12:00`) and `--weather <name>` (default `CLEAR`), held as in a flight and written into the route.

**Window.** A small window of the runner keeps the keyboard focus, so that the keys move only the camera and not the player. It shows the keys, the position, the state and the recorded seconds, and must not cover the middle of the picture. When it loses the focus, the camera stands still.

**Keys.** W A S D move, E and Q go up and down, the arrow keys turn, Shift is faster and Ctrl slower, R starts and ends a recording, Escape ends the program. Starts, stops and turns are smoothed.

**stdin**, one command per line, for the buttons in Meridian: `record`, `end`, `save`, `save <name>`, `discard`, `stop`. `save` without a name uses the name of the command line. The keys and the commands do the same thing. A recording that is not saved when the program ends is lost, and the last progress line says so.

**Progress** has these phases after `loading`: `ready` (the camera can be flown), `recording`, `recorded` (ended, not saved yet), `saved`. Lines in `recording` carry `seconds`, about once per second. The line of `saved` carries `file`. Refused commands give a line with `error` and change nothing.

**Files.** `<name>.json` in the format of "Route file" and `<name>.csv` with the same samples (`t,x,y,z,yaw,pitch`), 10 samples per second, taken from the camera that was really shown. `origin` says that a person recorded the route by hand with this program, and when, without the name of a person or a PC. Limits: 5 s to 600 s. An existing file is never replaced, and a name with characters that Windows does not allow in file names is refused before the game starts.

**`--out`** receives `result.json` (`kind`: `"recording"`, `routes`: the saved files), `camera.log` and `report.txt`. The exit codes stay as they are.

**Details agreed after step 2**

- Once the camera is `ready`, `stop` or Escape is the normal end: `status` `ok`, exit code 0, even if nothing was saved. Before that it stays exit code 3.
- A name that already exists in `--routes` is refused before the game starts.
- `end` before 5 s is refused, and the recording goes on. At 600 s it ends by itself. `record` is refused while a recording is not saved. `discard` also works during a recording. Commands before `ready` give a line with `error`.
- `result.json` keeps all keys of a flight; what was not measured is `null`. `routes` lists the paths of the `.json` files.
- W A S D move level, whatever the camera looks at. The speeds are 6 m/s, 20 m/s with Shift and 1.5 m/s with Ctrl.
- The window runs in a second process of the runner. When it fails, a progress line carries `error`, the camera stands still, and a recording can still be saved over stdin for 120 s. Then the game is closed the normal way, with `status` `failed` and exit code 1.

## Tracks and scene controls (step 3)

`meridian-runner fly --track <file.json> [common]` flies an ordered list of zones in one start of the game. `--route` and `--track` are mutually exclusive; `--route` stays and behaves as before.

### Track file

```json
{
  "schema": 1,
  "name": "meridian-city",
  "origin": "who made it, how and when",
  "zones": [
    {
      "name": "waterfront-towers",
      "route": "waterfront-towers.json",
      "place": {"x": -552.0, "y": 735.0, "z": 2.75},
      "settle_s": 6.0,
      "scene": {
        "invincible": false,
        "no_wanted": false,
        "traffic": "natural"
      }
    }
  ]
}
```

- `zones` has at least one entry. `route` is a relative path beside the track file (no `..`, no absolute path). `name` is optional and defaults to the route's `name`; zone names within a track are unique.
- `place` is optional: when set, the player is teleported there before the zone's camera is put, and must land cleanly on ground.
- `settle_s` is optional: the least time in seconds to wait at the first key of the route while the world loads and frames become steady (at least the runner's own steady-frame window).
- `scene` is optional. All scene controls are given back at each zone's end, and after a stop or a failure.

### Clock changes in a route

A route file may carry an optional `"clock_changes": [{"t": 30.0, "time_of_day": "22:00"}]` list, strictly ordered with `0 < t < route_seconds`. Each change takes effect at that route second and the clock is held between changes. Existing route files without `clock_changes` work unchanged.

### Zone execution

For each zone, in order, in the same game:

1. Check the zone's weather and apply any scene controls.
2. If the zone sets `place`, teleport the player there and wait until the player has landed steadily.
3. Put the camera at the route's start, wait until the world there is loaded (`settle_s` and steady frames), measure the camera lag, fly the route (applying any `clock_changes`), and measure only the route frames.
4. Give back camera, clock, weather, and scene controls, and wait for the game's own camera to return before starting the next zone.

### Progress lines for tracks

During a track run, progress lines carry three extra keys:

```json
{"phase": "route", "progress": 0.5, "text": "on the route", "zone": 1, "zones": 6, "zone_name": "waterfront-towers"}
```

`zone` counts from 1 up to `zones`. `progress` runs from 0 to 1 within each zone's `route` phase.

### `result.json` for tracks

Keeps every key of a single-route flight and adds `track` and `zones`:

- `track`: `{"name": "...", "sha256": "..."}`, where `sha256` changes whenever the track file or any of its route files changes.
- `zones`: one entry per zone in track order:

```json
{
  "name": "waterfront-towers",
  "route_sha256": "...",
  "seconds": 60.0,
  "status": "ok",
  "reason": null,
  "camera": {"lag_frames": 1, "max_position_error_m": 0.0, "max_heading_error_deg": 0.0, "samples": 60},
  "capture": {
    "runtime": "Other", "frames": 3600, "seconds": 60.0, "fps": 60.0, "low_1pct_fps": 55.0,
    "p50_ms": 16.6, "p95_ms": 17.5, "p99_ms": 18.2, "max_ms": 21.0,
    "gpu_busy_mean_ms": 8.5, "gpu_busy_p95_ms": 9.2
  }
}
```

- Top-level `capture` pools all route frames of all measured zones together (not a mean of means). Top-level `camera` holds the worst position/heading errors, maximum lag, and summed samples of measured zones. Unmeasured values are `null`.
- One failed zone stops the track and makes the run `failed` (exit code 1) with a `reason` naming that zone (`zone <n> (<name>): ...`). Already measured zones keep their status and numbers in `zones`.
- A `stop` during zone `n` gives everything back cleanly, preserves already measured zones, marks zone `n` as `stopped`, and exits with code 3 (`status`: `"stopped"`).

### Scene controls

| Control | JSON value | Support |
|---|---|---|
| `invincible` | `bool` (default `false`) | Supported: keeps the player invincible during the zone and turns it off on give-back |
| `no_wanted` | `bool` (default `false`) | Supported: clears wanted level, sets max wanted level to 0, disables wanted gain, and makes police ignore the player; restores all on give-back |
| `traffic` | `"natural"` (default) or number `0.0..=1.0` | Supported: sets vehicle and pedestrian density multipliers each frame; returns to natural on give-back |
| `probe_ground` | `bool` (default `false`) | Supported, for scouting only: 10 times a second on the route, `camera.log` gets a line `G <route s> <x> <y> <ground> <water>` with the heights below the camera, `-` for none. A zone that fails the camera check still makes the run `failed`, but does not stop the track. Not for measured flights |
| `map_ground` | `bool` (default `false`) | Supported, for scouting only: all of `probe_ground`, and a line `K <i> <j> <ground> <water> <road>` once for each 3 m cell within 250 m of the camera (x is 3 i, y is 3 j, road is 1, 0 or `-`) |
| `riot` | `bool` (default `false`) | Unsupported in build 1.0.2.1 (no riot native exists in NativeDB); tracks requesting `true` are refused before the game starts (exit code 2) |
| `gang_war` | `bool` (default `false`) | Unsupported in build 1.0.2.1 (gang/police relationship group hashes and read-back are not documented); tracks requesting `true` are refused before the game starts (exit code 2) |
| `enemies` | list of `{"t": f64, "model": "0x...", "east_m": f64, "north_m": f64}` (default `[]`) | Unsupported in build 1.0.2.1 (ped spawning/arming require async GC-pinned tasks inside an active script fiber, and combat task parameters are unverified); tracks with non-empty `enemies` are refused before the game starts (exit code 2) |
