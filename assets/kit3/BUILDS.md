# What Setup does

**You don't need this file.** `1 - Setup.cmd` does all of it for you. This file shows exactly what it does,
so you can check it.

Everything comes from the official source: each build from its author's own git page (the one the actiVIty
site links to), and the runtime files from Microsoft, NVIDIA, AMD, SDL and Intel. No files from Discord, forums
or re-uploads. Setup checks every runtime download's SHA-256 fingerprint, so it gets the exact files our own
runs used, or it stops.

"Work folder" below means the folder Setup asked you about (saved in `config.ps1` as `$BuildsDir`; by default
`activity-bench-work` on the kit's drive).

---

## 1. Tools

Setup offers to install these if they're missing (with `winget`, Windows' own installer):

| Tool | What it's for | Where from |
|---|---|---|
| Git | downloads the source code | https://git-scm.com |
| Rust (rustup) | compiles the builds; each build's `rust-toolchain.toml` picks its own Rust version | https://rustup.rs |
| Visual Studio 2022 Build Tools, "Desktop development with C++" (includes the Windows SDK) | Rust needs it on Windows; some builds need the SDK's `dxc.exe` | https://visualstudio.microsoft.com/downloads/ |

---

## 2. Which builds

`builds\catalog.txt` lists every build the kit knows, with its git page and version. Builds the actiVIty site
has benched are pinned to the version it benched; the others use their newest tagged version. In Setup you
pick from that list, or type `+` to add any other build from its git page (it's added to the list).

Builds on the site that aren't in the list: their source isn't on a git page (shared as zip downloads), or,
like Dora, the git page holds only a launcher and not the source. Those can't be built by the kit.

---

## 3. For each build you pick

1. **Download** its source at the chosen version into `<work folder>\<name>-src` (`git fetch` of just that
   version). The exact commit is recorded.
2. **Work out what it is** from its `Cargo.toml` files: a **larp-family** build (a `larp` program) or a
   **VIctory-family** build (a `victory` program). Anything else is skipped with a message, since the kit
   doesn't know how to run it yet.
3. **One change, larp-family builds only.** Some larp builds change your NVIDIA driver settings every time they
   start. The bench never changes driver settings, so where `nvprofile.rs` has this line:
   ```
           Err(_) | Ok("") | Ok("1") => Mode::Write,
   ```
   Setup makes it:
   ```
           Ok("1") => Mode::Write,
           Err(_) | Ok("") => Mode::Skip,
   ```
   (The launcher also sets `LARP_NVPROFILE=0`.)
   **The fair test's read-back, every larp- and VIctory-family build.** In the build's settings code
   (`crates/*-hle/src/settings.rs`, the `applying()` the game's settings go through) Setup adds a few lines that
   only print the settings the build really runs with, as `readback #n: key=value ...` lines in the game log, after
   each settings change. It changes nothing the build does (`fair\fair.ps1`, `Add-FairReadback`). A build without
   that code is not changed; its zip says so.
   Nothing else in any build is changed.
4. **Compile** it: `cargo build --release --locked -p larp` (or `-p victory`). The output is in
   `<work folder>\logs\build-<name>.log`.
5. **Get it ready to run:**
   - larp family: a run folder `<work folder>\<name>-run` with the runtime files and the program;
   - VIctory family: NVIDIA's files in `<name>-src\nvidia-sdk\Streamline\bin\x64` (where the authors' scripts
     look) and DirectX 12 beside the program.
6. **Read its `--help`** to find its own shader preparation command (`preload` / `precompile` for larp builds,
   `shaders` and `warm` for VIctory builds), and **search its source** for its ray tracing switch.
7. **Write** `<work folder>\build-info\<name>.json` (source, version, commit, family, preparation, ray tracing;
   it goes into every result zip) and `builds\<name>\play.ps1` / `prep.ps1`, which use the kit's generic
   launchers in `builds\_auto\`.

VIcious, MiniXS and SHADDER have hand-made launchers (`builds\vicious`, `builds\minixs`, `builds\shadder`),
because the site's runs of them used the authors' own settings. Since 23 Dec 2026 SHADDER runs with the bench standard
below, like every other build: its launcher's tuning for an 8 GB NVIDIA card is no longer set.

**How the generic launchers run a build** (the bench standard, the same for every build):

| | larp family | VIctory family |
|---|---|---|
| Start | `<program> run <game> --execute --console <S or X> -- -skipToIIS` | `victory.exe run <game> --console <S or X> --execute` |
| Output | 1920x1080 | 1920x1080, windowed |
| Upscaling | DLSS at 0.6667 scale (Quality) | DLSS Quality |
| Frame generation | off | off |
| Settings | `LARP_*` variables | `VICTORY_*` variables; its own settings folder in the work folder, so your own settings are never used or changed |

---

## 4. Runtime files (shared by all builds)

| File(s) | What it is | Official source |
|---|---|---|
| `D3D12\D3D12Core.dll`, `D3D12\d3d12SDKLayers.dll` | DirectX 12 Agility SDK 1.620.2 | nuget.org, package Microsoft.Direct3D.D3D12 1.620.2 |
| `dlss\nvngx_dlss.dll` | DLSS 310.9.16 | NVIDIA Streamline 2.14.16 release zip, github.com/NVIDIA-RTX/Streamline |
| `streamline\...` (6 files), `streamline-full\...` (all of `bin\x64`) | NVIDIA Streamline 2.14.16 | the same zip |
| `fsr\amd_fidelityfx_*_dx12.dll` (3 files) | AMD FidelityFX | github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK |
| `SDL3.dll` | SDL 3.4.20 (game pads) | github.com/libsdl-org/SDL, release 3.4.20 |
| `msvcp140.dll`, `vcruntime140.dll`, `vcruntime140_1.dll` | Visual C++ runtime | copied from `C:\Windows\System32` |

**PresentMon 2.6.1** (frame times) goes into the kit's `tools\PresentMon.exe`, from
github.com/GameTechDev/PresentMon, release v2.6.1.

Frame generation stays off in every bench. The frame generation files are only there because the builds look
for them.

**Never run a build's own `nv-profile` / `nvprofile` command or its own launcher's driver option**: they change
NVIDIA driver settings, and the bench doesn't use them.

---

## For the actiVIty team: adding a build to the list

Add a line to `builds\catalog.txt`: `name|display name|git page|version|cards|auto`. If the generic launcher
doesn't suit it, copy the nearest folder in `builds\` (`minixs` for larp-family, `vicious` for a build with its
own play script), put that folder's name in the last field, and add it to `$Profiles` in `scripts\setup.ps1`.
Every launcher must dot-source `scripts\launch_env.ps1` right before it starts the game and pass
`$benchConsole` as the console, use the save folder the bench passes in its data variable, and keep frame
generation off at 1920x1080 with DLSS Quality where the build lets you set it.
