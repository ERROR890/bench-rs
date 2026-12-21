# actiVIty bench kit

This kit tests how well the Xbox Series builds run on **your** PC, the same way the actiVIty site tests them.
You run it, send us the zips it makes, and your PC's results go on the site.

**You only double-click three files.** Everything else is automatic.

**The fair test (since 11 Dec 2026).** Every build runs exactly the way a Series S and a Series X run: the
game's own settings for that console (texture quality, shadows, distance, ray tracing and the rest, read from the
game itself), at 60 fps for every build. Shortcuts a build may take to look faster (lower texture levels, shorter
draw distance, a smaller render size, cheaper shaders, removed effects) are turned off. Setup adds a small check to
each build that writes down the settings it really ran with, and every zip says whether the console settings held.
If a build crashes with one of these, the bench gives it its own default for that one thing, writes it down and
carries on: the actiVIty team takes points off for it. **Already set up with an older kit? Run `1 - Setup.cmd`
again** (it only recompiles each build for a few minutes) so your builds get the check.

**This is kit 4 (19 Dec 2026).** What changed is in `CHANGES.md`. Use a new folder: don't unzip it over an older kit.

---

## What you need

- Windows 10 or 11
- A graphics card the builds support (most are made for **NVIDIA RTX**; a few for AMD) and **16 GB of RAM** or more
- **Your own game copy** (the kit has no game files in it)
- About **5 GB of free disk space per build** (plus 2 GB shared) and an internet connection for Setup
- Time: Setup takes **15-20 minutes per build** (mostly compiling, you can use the PC meanwhile); the bench takes about **2 hours per build** (you can't use the PC during the bench, so overnight is best)

---

## Step 1: Setup (once)

1. **Unzip** the kit somewhere easy, for example `C:\activity-bench-kit`.
2. Double-click **`1 - Setup.cmd`**.
3. Answer its questions:
   - **Where's your game?** A window opens: find your game folder and pick `game.exe`.
   - **Work folder?** Press Enter to accept the suggestion.
   - **Which builds?** A numbered list of every build the kit knows appears (greyed out = not made for your
     graphics card). Type the numbers you want, for example `1 4 7`, or press Enter for the ones marked `*`.
     A build that isn't listed? Type `+` and paste its git page (the author's own page, the one the actiVIty
     site links to). Setup works out the rest by itself.
   - **Install Git / Rust / Visual Studio Build Tools?** Press Enter (= yes). Only asked if they're missing.
     When Windows asks "Do you want to allow this app to make changes?", click **Yes**.

Setup then does everything else by itself:

- downloads each build's source code from its official git page and compiles it;
- downloads the files the builds need (DirectX, DLSS, FSR, SDL, PresentMon) from Microsoft, NVIDIA, AMD,
  SDL and Intel, and checks that each file is exactly the one we use;
- puts everything where the bench looks for it.

You can use the PC while Setup runs. **If Setup stops with a red message**, do what it says and double-click
`1 - Setup.cmd` again: it skips what's already done and continues. If one build can't be set up (yellow
"Skipped" message), Setup tells you why and carries on with the others.

Want to bench other builds later? Double-click `1 - Setup.cmd` again and pick them.

---

## Step 2: Get a run code

Ask the actiVIty team for a **run code**. It looks like `AV-7K3Q-9M2P`. You need a new one for every bench.
It's shown on the game window during the bench, so we know the results are fresh and made for us.

---

## Step 3: Run the bench (about 2 hours per build, more if a build crashes)

1. **Before you start:**
   - close Discord, browsers, game launchers;
   - turn off frame limiters and frame generators (NVIDIA Smooth Motion, RTSS, "Max Frame Rate" in the NVIDIA
     Control Panel);
   - laptop: plug in the charger.
2. Double-click **`2 - Run bench.cmd`**. Windows asks for administrator rights: click **Yes** (it's needed to
   measure frame times).
3. Type your **run code** and press Enter, then Enter again to start.
4. **Leave the PC alone.** The bench starts each build, presses keys in the game and takes screenshots by
   itself. If you use the PC meanwhile, it ends up in the results.

Need the PC back? Double-click **`3 - Stop after this run.cmd`**. The bench stops after the run it's on. Later,
double-click `2 - Run bench.cmd` again and press **C** to continue where it stopped.

---

## Step 4: Send the results

When the bench is done, the **`zips`** folder opens by itself. Send **every zip in it** to the actiVIty team,
with a short message about anything odd you saw (flicker, broken textures, crashes, sound problems).

- **Send the zips exactly as they are.** We check every zip, and one that was changed won't pass.
- A run that crashed is a result too: send it anyway.
- Series X runs at 3840x2160 output, as the console does: slower than Series S on every PC, that's expected.
- Each zip has your PC's specs (CPU, graphics card, RAM, Windows version), but no user name, PC name or serial
  numbers. The game logs inside can show folder paths, and those can include your Windows user name.

---

## Something went wrong?

| What you see | What to do |
|---|---|
| Setup: "The download failed" | Check your internet and run Setup again. |
| Setup: "not the expected one" | Don't work around it: tell us. A download didn't match the file it should be. |
| Setup: a build "didn't compile" | Send us the log file it names (in the work folder's `logs`). The other builds still work. |
| Setup: "no program found in its source" | The kit found nothing it can compile and start in that build. Tell us which one. |
| Setup: Git or Rust "was installed, but this window cannot see it yet" | Close the window and run Setup again. |
| Bench: "never started" for a build | Run Setup again (it checks every file), then run the bench again and press C. |
| Bench: stuck on the game's title screen | Another window took focus. Close it; press C to continue next time. |
| Bench: "stopped by the memory watchdog" | The build was about to use up your PC's memory, which can freeze Windows. That is its result: send the zip. Close other programs next time. |
| Bench: "paused" | Drive C: has under 8 GB free. Free some space, then delete the file `PAUSE` in the kit folder. |
| No frame times in the results | You clicked No to administrator rights. Run the bench again and click Yes. |

Still stuck? Send us a screenshot of the window.

---

## Using an AI assistant?

Fine by us. Point it at this folder and tell it: "Read README.md, BUILDS.md and docs\HOW-IT-WORKS.md, then
help me run `1 - Setup.cmd` and `2 - Run bench.cmd`." Rules for it to keep, so your results count:
- builds come only from their author's own git page; no exes or zips from Discord or re-uploads;
- don't change the fair test (everything in `fair\`) or the zips;
- for a build Setup can't run by itself, it can write a launcher in `builds\<name>\` (BUILDS.md, last part).
  Tell us what it changed when you send the results.

---

## More detail (optional)

- **`BUILDS.md`** - what Setup does, step by step, and how to do it by hand.
- **`docs\HOW-IT-WORKS.md`** - exactly what the bench does, how the site scores builds, and every file in the kit.
- **`universal\README.md`** - the same bench in Python, for Linux or for a build the kit can't set up yet.
  It runs the same fair test from the same `fair\` files.

What the kit changes on your PC: it installs Git, Rust and Visual Studio Build Tools (only if you say yes) and
fills its work folder. It never changes your game folder, your saves, your driver settings or Windows settings.
