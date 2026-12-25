# Activity Kit on Linux (test version)

The kit runs its Windows builds on Linux through Proton and takes the frame times from MangoHud. It has not run on a
real Linux PC yet: the first runs are there to find out what works. Linux results are a category of their own and are
never ranked together with Windows results.

The Meridian app and Freecam do not run on Linux yet. This is only the kit.

## What you need

- A desktop session on **X11** if you can choose one at login. Wayland is worth a second test, see below.
- Python 3.10 or newer, `xdotool` and MangoHud from your distribution (not the Flatpak):
  - Arch: `sudo pacman -S python xdotool mangohud`
  - Fedora: `sudo dnf install python3 xdotool mangohud`
  - Ubuntu, Debian: `sudo apt install python3 python3-venv xdotool mangohud`
- Steam with one Proton installed. The kit downloads nothing.
- Your own copy of the game (the folder with `game_scarlett_master.exe`). It is only read.
- About 25 GB free.

## 1. Get the builds from a Windows PC

Setup compiles the builds, and it only runs on Windows. Copy these from its builds folder (`$BuildsDir` in
`config.ps1`) into one folder on Linux:

| What | For a DirectX 12 build (family `larp`) | For QFV (family `victory`, Vulkan) |
|---|---|---|
| The build's details | `build-info/<name>.json` | `build-info/<name>.json` |
| The program | `<name>-run/` | `victory.exe` and the folder `D3D12` from `<name>-src/target/release/` (keep these folders, leave the rest out) |
| Extra files | none | `runtimes/` |

Every build in `build-info/` is run. Start with one DirectX 12 build and one Vulkan build. Builds with a hand-made
launcher (minixs, shadder, vicious) can't run here yet.

## 2. Set up the kit

In the kit's `universal` folder:

```sh
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt
sh run-linux.sh
```

The last command makes `config.linux.json`. Set in it:

- `game_exe`: the full path of `game_scarlett_master.exe`;
- `builds_dir`: the folder of step 1;
- `proton`: only when you have more than one Proton. The check lists their paths.

## 3. Check, then run

```sh
sh run-linux.sh --check
```

This starts no game. Fix every line that says `STOP`. Then:

```sh
sh run-linux.sh --only <name>
```

One build takes about an hour for both consoles, plus the first shader compile. To test one console first, set
`"consoles": ["series-s"]`. Don't use the PC while it runs: keys are only pressed while the game is in front. Ctrl+C
stops it.

Each build gets its own Proton folder in `builds_dir/proton/<name>`, so your games and their Proton folders stay as
they are.

## 4. Send back

- `zips/<name>-ss.zip` and `zips/<name>-sx.zip`. Your user name, PC name and folders are taken out of the logs.
- `results/linux-check.json`
- If a zip is missing: `results/<name>-ss.log` and what the terminal said.

And please tell us:

1. Did the game start, and did it reach the city or the open world?
2. Did the window title show FPS and draws?
3. Did the character move by itself (the kit holds W and taps keys)?
4. Which card, driver, Proton version and desktop?

## Known limits

- **Wayland:** the game's window is found through XWayland. Keys need `ydotool` with `ydotoold` running, and pictures
  need `grim`, `spectacle` or `gnome-screenshot`. Without keys the game may stay in its menu. Without pictures the
  verdict is HOLD, because nobody checked for a black picture.
- **Gamescope** hides the game's window from the kit. Don't use it for these runs.
- **Your own tuning is off** during the run: `PROTON_*`, `DXVK_*`, `VKD3D_*`, `MANGOHUD*` and similar variables are
  removed and their names are written to `run-info.json`. If a card needs one, put it in `linux.environment`. An FPS
  limit, `nodxr` and `single_queue` are refused.
- **Frame times:** `<pass>.frames.csv` has MangoHud's frame times of the measured minutes. MangoHud does not measure
  the GPU's busy time, and its numbers are not the same as PresentMon's.
