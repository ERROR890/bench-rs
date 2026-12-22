# Dora Bench v0.1.2-rc15

Release candidate. Unit tests on Windows: 285 passed, 0 failed.

## Security: please replace older versions

In rc12, and probably in earlier versions, the "Fix Permissions (Admin)" button could be offered for a whole drive such as `C:\`. Clicking it and confirming the Windows prompt changed the owner and the permissions of files on that drive. rc13 and later refuse drives, Windows, Program Files and your main user folder. If you already used the button on a drive, ask us before you restart the PC.

## New since rc14

- **Freecam works right after unzipping.** The zip now contains the official [VIrage](https://github.com/VIrage-bench/VIrage) 0.7.3 by The VIrage Team, unchanged, in the `virage` folder. If you already set your own VIrage folder, Dora keeps using that one.

## Also new since rc13

- **The disk guard now stops a run at 40 GB of growth instead of 20 GB.** Large shader caches no longer end a normal run early. It still stops when less than 5 GB is free on the drive. If you set your own limit, it stays, except 20 GB: that was the old default and becomes 40 GB. You can change it in Settings.

### Fixed

- **Saved paths stay when you run Dora as administrator with another account.** Settings now always belong to the user who is signed in. If you entered your paths while Dora ran under another account, you may have to enter them one last time.
- Settings that cannot be read are never replaced by empty ones. A damaged settings file is kept as `projects.json.broken`.
- "Access is denied" errors from a build or run now show the "Fix Permissions (Admin)" button. Dora itself does not need to run as administrator for this.
- **Shader preparation works for builds that need the game's exe, such as Rafx-Nvidia.** It failed before, so the first passes could stutter. The game window opens during the preparation and closes by itself. Please leave it alone. The preparation stops after 40 minutes if the game hangs.

Please note: no full benchmark or freecam flight with the real game was run with this version yet. Reports are welcome.

## Install

1. Download `Dora-Bench-0.1.2-rc15-win-x64.zip`.
2. Unzip the whole zip to a new folder. Keep `kit4`, `kit3` and `virage` in the same folder as `Dora-Bench.exe`.
3. Run `Dora-Bench.exe`. No installer, no background services.
4. In Settings, "Game executable" must be the game's .exe file, not its folder.

- SHA-256: `71f58f27affdb1cda49b8f85660c61868cbbbc8e84efca229dc0060436c6dce1`

Dora Bench is GPL-3.0-only. Bundled Intel PresentMon remains MIT (`kit4\tools\PresentMon-LICENSE.txt`). VIrage is a separate program under GPL-3.0-or-later: its licenses are in `virage\licenses`, and its sources are attached here as `virage-v0.7.3-source.zip`. Its script function addresses come from the GTA VI NativeDB of [ScriptHook VI](https://github.com/modpapi/scripthook-vi) (CC BY 4.0).
