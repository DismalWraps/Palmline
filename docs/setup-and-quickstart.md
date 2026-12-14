# Setup, Quick Start & Save Migration Guide

> **Important:** This repository (**LarpCity**, `github.com/larpcity/larp`) contains **only** the open-source `larp.exe` compatibility layer (`GPL-3.0-or-later`). It contains **no** game files, assets, or proprietary SDK DLLs.

---

## 1. Prerequisites & Folder Layout

To run the game, you need **two things**:
1. **Your unpacked game folder** containing `game_scarlett_master.exe`, the `.rpf` archives (`appdata0.rpf`, `common.rpf`, `levels.rpf`, etc.), and `data\ttdb\graphics\ttdb_graphics.ttpf` (`34,411,776` bytes).
2. **The full Palmline runtime folder** (which includes `configure.cmd`, `series-s.cmd`, `series-x.cmd`, `options.ini`, `bin\dlss\`, `bin\fsr\`, and `bin\shader-replace\`).

> [!WARNING]
> **Download a `...-FULL.zip` release package (not "Source code (zip)")!**
> Running `palmline.exe` outside a `Palmline\bin\` folder without `shader-replace\` will fail immediately with:
> `Error: no replacement shaders: none of these folders exists: ...\shader-replace`
> Download the **`...-FULL.zip`** for your channel from [**Releases**](https://github.com/larpcity/larp/releases/latest) for a first install. For an existing installation, follow the [UPDATE steps](releases.md#updating-without-recompiling-shaders) to replace the shipped shaders and keep your saves and caches.

Expected `Palmline\` folder layout:
```text
Palmline\
├── configure.cmd
├── series-s.cmd
├── series-x.cmd
├── options.ini
├── user.ps1              (optional — your own launch settings; copy user.example.ps1. Updates keep it)
├── controls.ini          (optional — see docs/controls.example.ini)
├── game-dir.txt          (created by configure.cmd)
├── mods\                 (optional — drop .dll / .asi trainers here)
├── mfg\                  (optional — drop external winmm.dll / MFGUnlocker.dll here; also needs bin\streamline\ and PALMLINE_MFG_UNLOCKER=1)
└── bin\
    ├── palmline.exe          <-- replace this with the Palmline release binary
    ├── launch.ps1
    ├── SDL3.dll          (optional — not in the package; for Switch Pro, 8BitDo and generic pads, see docs/controls-and-input.md §3)
    ├── dlss\               (DLSS; can also hold the Streamline DLLs)
    ├── streamline\         (optional — NVIDIA Streamline: sl.interposer.dll, sl.common.dll, sl.dlss_g.dll, sl.reflex.dll, sl.pcl.dll; needed by MFG Unlocker, also used when PALMLINE_FG_BACKEND=streamline)
    ├── fsr\
    ├── mfg\                (optional — MFG Unlocker winmm.dll, alternative to Palmline\mfg\)
    └── shader-replace\
```

---

## 2. Step-by-Step First Launch

### Step 1 — Point Palmline to your game folder
Double-click **`configure.cmd`** inside your `Palmline\` folder and select your unpacked game directory (the folder containing `game_scarlett_master.exe`). This writes `game-dir.txt`.

### Step 2 — Apply the NVIDIA Shader Heap Fix (NVIDIA GPUs only)
By default, NVIDIA's D3D12 driver limits the shader heap to **512 MiB**, which causes **`exit -2005270523` (`0x887A0005` Device Removed)** right after the loading screen.

With Palmline's `palmline.exe`, you **do not** need NVIDIA Profile Inspector. Open **Windows PowerShell as Administrator** and run **one** line (replace the path with your actual `Palmline\bin\palmline.exe` path):

- **For 12 GB+ VRAM cards** (RTX 3060 12GB, 3080 12GB, 3090, 4070+, 5070+, 5080, 5090):
  ```powershell
  & "C:\path\to\Palmline\bin\palmline.exe" nv-profile --mb 2048
  ```
- **For 8–10 GB VRAM cards** (RTX 3060 Ti, 3070, 3070 Ti, 3080 10GB, 4060, 4060 Ti 8GB):
  ```powershell
  & "C:\path\to\Palmline\bin\palmline.exe" nv-profile --mb 1024
  ```

*(You can check the current setting anytime without admin rights using `& "C:\path\to\Palmline\bin\palmline.exe" nv-profile`.)*

### Step 3 — Laptop / Dual-GPU Users: Dedicated GPU Selection
Since **v1.1.8 (#852)**, `palmline.exe` automatically prefers high-performance hardware D3D12 adapters that support Enhanced Barriers and skips integrated GPUs that lack it. If your laptop still routes `palmline.exe` to an iGPU (e.g., `exit -1073740791` / `WaterTarget`), also set it manually:
1. Open **Windows Settings > System > Display > Graphics**.
2. Click **Add desktop app** and select `Palmline\bin\palmline.exe`.
3. Set GPU preference to **High Performance** (your dedicated RTX / Radeon GPU).

### Step 4 — Choose `series-s.cmd` or `series-x.cmd` by VRAM

| GPU VRAM | Recommended Launcher | Recommended `options.ini` | Recommended `F1` Menu Settings |
|---|---|---|---|
| **16–32 GB** (RTX 4080/4090/5070 Ti/5080/5090, RX 7900/9070 XT) | `series-x.cmd` | `stream_budget = default` | DLSS/FSR Quality, Frame Gen 2x–4x, Reflex On |
| **12 GB** (RTX 3060 12GB, 4070, 5070, RX 6700 XT / 9060 XT) | `series-s.cmd` *(or `series-x.cmd` w/ budget)* | `stream_budget = 3000` (if Series X) | DLSS/FSR Quality or Balanced, Frame Gen 2x |
| **8–10 GB** (RTX 3070, 3070 Ti, 3080 10GB, 4060 Ti 8GB) | **`series-s.cmd`** | `stream_budget = 2500` (8 GB cards: auto ≈2500 if unset) | DLSS Quality or Balanced, Frame Gen 2x, Texture Detail Default/-1 |
| **6 GB** (RTX 2060, 3060 Laptop, 4050 Laptop — *tight!*) | **`series-s.cmd`** | leave `stream_budget` unset (auto: 2400; below about 2200 the game misses roads and faces and may crash) | DLSS Performance, Texture Detail -2, close browsers/overlays |
**16 GB RAM + 8 GB VRAM (e.g. RTX 5060 Ti 8 GB) — example starting point, not a validated preset:** the suggested base is [`options-16gb-8gb.example.ini`](options-16gb-8gb.example.ini) (`frame_rate = 30` and no `stream_budget` line (and, if you use F10's new look (Menu style = new), Memory → Memory budgets → Streaming budget = default) — automatic on 8 GB cards, the sane default though that automatic value is not yet measured on 8 GB hardware, see the table above; measured on an RTX 5060 Ti 8 GB / 16 GB RAM) plus the `[picture]` rows of [`settings-16gb-8gb.example.ini`](settings-16gb-8gb.example.ini) (Series S, DLSS Performance at 1280×720, texture detail 2 levels down, frame generation **off** to start, Reflex on not Boost) — copy them to `Palmline\options.ini` (that `options.ini` route is for the packaged PowerShell launcher, `series-s.cmd`) and `Palmline\data\<title id>\settings.ini`, or set the same values in F10/options. For the Linux FULL package's `linux/run.sh`, set `PALMLINE_FRAME_RATE=30` explicitly so the same 30 fps cap applies instead of relying on that script's default. That file's `[untested]` rows (RT shadows/BVH on Low, title qualities at their low floors) are experimental starting values, not hardware-validated as a set: try them and drop any that look or behave wrong. Leave `PALMLINE_PRELOAD_THREADS` unset (it is RAM-capped automatically). Expect the first compile to take tens of minutes on 16 GB; after it, input is released and a grey idle screen waits for Enter/Start (see Step 5). Raise one knob at a time only if the F9 VRAM row stays well under target.
> **Don't slash `stream_budget` on small cards.** Left at `default`, the title keeps its own streaming budget (just under 4000 MB with `series-s.cmd`, just under 6000 MB with `series-x.cmd`). On cards with less than 10 GiB of dedicated VRAM, palmline lowers it automatically to a third of the card's memory (or of the process's current card budget, whichever is smaller), never below 2400 MB, and `play.log` says so: `streamed memory: the title's pool budget lowered from N MB to M MB`. A manual value far below that starves streaming. Textures and models stay low-detail, missing, or pop in late, and during a scripted streaming wait (prologue, prison → heist, bank heist) the title's own deadlock check can end the run with `0x80000003` at `+0x2279daa` (see [Troubleshooting](troubleshooting-and-crashes.md#3-diagnosing-exit--2147483645-0x80000003-by-exact-crash-offset)). To save VRAM on a 6 GB card, use `series-s.cmd`, lower **Texture Detail** in `F10`, and close other GPU-heavy apps instead.

> [!NOTE]
> **Do I always launch via `series-s.cmd` or `series-x.cmd`?**
> Yes! Do **not** double-click `palmline.exe` directly — `series-s.cmd`, `series-x.cmd`, and the bundled `.bat` templates configure persistent data (`PALMLINE_DATA_DIR`), `PALMLINE_DLSS_PATH`, and `PALMLINE_FSR_PATH`. The `.bat` templates leave `PALMLINE_CACHE_DIR` unset by default so Palmline puts derived caches beside the configured game folder on the same volume (falling back to `%LOCALAPPDATA%\palmline\cache` when unavailable or read-only); an explicit `PALMLINE_CACHE_DIR` override still wins. You can right-click any launcher and click **Send to > Desktop (create shortcut)** for one-click launching.
>
> **Prefer separate one-click launchers for KB+M, Xbox, and PlayStation gamepads?** See [docs/launchers/README.md](launchers/README.md) for pure-ASCII `.bat` templates with matching on-screen prompts (`keys` / `xbox` / `playstation` + DualSense adaptive triggers).

### Step 5 — Wait for Shader Precompilation at Startup!
On first launch (or after clearing the active cache directory shown by `palmline.exe config`), **all keyboard, mouse, and controller input is intentionally held** until the pipeline compilation counter at the top of the window reaches 100%. Once `play.log` prints:
```text
pipelines: every queued one is made, the title gets its input
```
your controller, keyboard, and mouse will immediately work!

Right after the counter reaches 100%, the title lands on its idle screen, which can look like a plain grey screen that waits for a **Start** press — that is expected, not a hang. Press **Enter** (keyboard) or **Start**/**A** (controller) to continue to the title menu.

#### Startup timings

From the package folder, run `bin\palmline.exe startup-report` to print a shareable timeline. Under Wine/Proton, invoke the same subcommand with your usual Wine runner from the folder containing `logs/play.log`. The command does not start the game. It finds the newest `logs/play.log` in the usual locations and displays the selected path separately on stderr. Use `--log FILE` for an archived log or a custom launcher directory.

Timings start at the first timestamped line, not at process launch. The queue marker records when earlier pipelines finished being queued, not when pipeline work started. Time after menu input is released can include waiting for the player; the report shows any separately recorded pipeline wait during render setup.

The report includes the build, runtime, console profile, hardware model and memory when the log provides them, but does not include launch arguments, the full environment or raw log lines. The first 3D sample is the first periodic frame report after render setup averaging at least 500 draws per frame. It includes FPS and estimated GPU activity when available. It is a heuristic, **not** the first visible frame of the world. Missing milestones are not inferred, and an incomplete log is not reported as a crash.

---

## 3. Updating GPU Drivers, Moving the Cache, or Updating `palmline.exe`

- **Driver updates (v1.1.7+):** Native Windows pipeline caches are automatically scoped by adapter, driver version, and PIX mode (`cache\pipelines\blobs-windows-v1-<adapter>-<driver>-plain`, PR #376), so driver updates safely create a fresh folder without colliding with old blobs. You can delete older driver folders (or the legacy `cache\pipelines\blobs\` folder) to reclaim ~6 GB of disk space.
- **Move pipeline cache to another drive (#512):** Set `PALMLINE_PIPELINE_CACHE_DIR=D:\palmline-pipelines` or add `pipeline_cache_dir = D:\palmline-pipelines` in `data\7952987A\settings.ini`.
- **Faster first compilation on Windows:** Optionally run `2b-Optional-Defender-Exclusion-RunAsAdmin.bat` (included in Windows zips) to exclude `cache\pipelines` from real-time antivirus scans.
- **Updating `palmline.exe`:** a new build whose translator and pipeline sources did not change keeps the list of compiled pipelines it can skip at the start; `play.log` says `pipeline warm manifest: reused`, or `not reused` and what changed. The line `pipelines: every queued one is made` then says with `blobs=` whether the start reused the compiled pipelines on disk, and the line of times between presents counts the pipelines made in play (from their blob or compiled) since the start.
- **Deleting `Palmline\cache` never touches your saves** — saves always live in `Palmline\data\`.
- **Driver updates (v1.1.7+):** Native Windows pipeline caches are automatically scoped by adapter, driver version, and PIX mode (`<cache-dir>\pipelines\blobs-windows-v1-<adapter>-<driver>-plain`, PR #376), so driver updates safely create a fresh folder without colliding with old blobs. You can delete older driver folders (or the legacy `pipelines\blobs\` folder) to reclaim ~6 GB of disk space.
- **Move pipeline cache to another drive (#512):** Set `PALMLINE_PIPELINE_CACHE_DIR=D:\palmline-pipelines` or add `pipeline_cache_dir = D:\palmline-pipelines` in `data\7952987A\settings.ini`. A folder whose name has a `;` or `#` goes in double quotes (`pipeline_cache_dir = "D:\My #1 games\pipelines"`); unquoted, a `;` or `#` starts a comment.
- **Faster first compilation on Windows:** Optionally run `2b-Optional-Defender-Exclusion-RunAsAdmin.bat` (included in Windows zips) after one successful normal launch to exclude the active pipeline-cache directory shown by `palmline.exe config` from real-time antivirus scans.
- **Deleting the active cache directory shown by `palmline.exe config` never touches your saves** — saves always live in `data\` (under your active `PALMLINE_DATA_DIR`, normally `Palmline\data\` with the bundled launchers).

---

## 4. Migrating Game Saves (Darner / VIctory / FoxHound ↔ Palmline)

1. Close the game. Find the source profile containing **both** `saves\` and `storage\`. If either folder is missing, stop before moving anything at the destination. Keep the source intact. Common source locations include
   - **Darner:** `%LOCALAPPDATA%\darner\data\7952987A\`
   - **VIctory / FoxHound:** `%LOCALAPPDATA%\victory\data\7952987A\`
   - If an earlier copy created `7952987A\7952987A\saves\`, the inner `7952987A\` is a separate profile. Choose it as the source only if it contains the saves you want and both folders are present.
2. Locate the destination profile using the launcher you normally use.
   - With the packaged Windows `series-s.cmd` or `series-x.cmd`, open `data\7952987A\` in the `Palmline\` folder containing that launcher. If the launcher prints a `log:` path ending in `logs\play.log`, the folder containing `logs` is the package root.
   - With a custom launcher, run `palmline.exe config` in its environment and open `7952987A\` under the reported `data_dir`.
3. If both paths name the same profile, stop here. If the destination already contains `saves\` or `storage\`, move those destination folders to a new backup folder outside both profiles. Leave the destination’s other files in place.
4. Create the destination `7952987A\` folder if needed. Once neither destination folder exists, copy `saves\` and `storage\` from the chosen source directly into the destination. For a nested source, this copies both folders up one level and leaves the originals intact. Wait for both copies to finish without errors before starting the game. If either copy fails, keep the game closed and move the partial copies aside before retrying or restoring the backup.

A folder merge can leave two versions of the same save slot together. PALMLINE opens the highest complete numbered version and can remove older versions, including the one just copied. To restore the backup, close the game, move the imported folders aside, and return the backed-up folders to the destination profile.

---

## 5. Using `palmline` Inside AmericasLauncher (Optional)

Palmline does not require an external launcher, but if you want to build and launch Palmline from **AmericasLauncher** (credit to `u/xI_AM_AFRICAx`):

1. Close **AmericasLauncher**.
2. Open `<AmericasLauncher>\Data\runners.json` in Notepad.
3. Add a comma `,` after the last `}` entry before the closing `]`, and add:
   ```json
   {
     "id": "palmline",
     "name": "Palmline",
     "gitUrl": "https://github.com/larpcity/larp.git",
     "dependencies": [
       { "name": "Git", "wingetId": "Git.Git", "check": "command:git" },
       { "name": "Visual Studio Build Tools (C++)", "wingetId": "Microsoft.VisualStudio.2022.BuildTools", "check": "vsbuildtools" },
       { "name": "Rust (rustup)", "wingetId": "Rustlang.Rustup", "check": "command:rustup" }
     ],
     "buildCommands": [
       "cargo build --release -p palmline"
     ],
     "exe": "target\\release\\palmline.exe",
     "launchArgs": "run \"{gameExe}\" --execute",
     "notes": "LarpCity build of larp (github.com/larpcity/larp). Not CNF's original larp or another fork.",
     "recommended": {}
   }
   ```
4. To skip the intro video as the package's `series-x.cmd` / `series-s.cmd` do, end `launchArgs` with ` -- -skipToIIS`: `"launchArgs": "run \"{gameExe}\" --execute -- -skipToIIS"` (everything after `--` goes to the game). Leave it out to keep the intro.
5. Note that when launching outside `Palmline\bin\`, you must also point `PALMLINE_SHADER_REPLACE`, `PALMLINE_DLSS_PATH`, and `PALMLINE_FSR_PATH` to the folders from the Palmline runtime package.

---

## 6. MFG Unlocker and Streamline DLSS Frame Generation

For which generator works on which card, and the OptiScaler + MFG Unlocker setup for RTX 20/30 cards (2x–6x), see [frame-generation.md](frame-generation.md).

Use this when you want DLSS Frame Generation / Multi-Frame Generation through [MFG Unlocker](https://github.com/dashdogy/MFG-Unlocker) (typically on RTX 30-series cards), or the built-in unlocker on RTX 40/50. An external unlocker hooks NVIDIA Streamline, not larp's default NGX path. The Streamline backend was merged in #133; from v1.1.7 it is picked automatically for the unlocker when the files are there (#492, #438, #473).

Set this in `Palmline\bin\launch.ps1` (or in the shell before `palmline.exe run`), or turn on **Start → MFG Unlocker** in the `F1` menu:
Set this in `Palmline\user.ps1` (copy `user.example.ps1` to make it; updates keep `user.ps1` and replace `bin\launch.ps1`), or in the shell before `palmline.exe run`, or turn on **MFG Unlocker** in the `F10` menu (**Frames** tab, under *Compatibility mods*):

```powershell
$env:PALMLINE_MFG_UNLOCKER = '1'
```

You do not also have to set `PALMLINE_FG_BACKEND=streamline`. If that variable is unset, and the Streamline DLLs plus an external unlocker DLL are found, palmline picks the Streamline backend itself and logs `frame generation: Streamline backend picked for MFG Unlocker`. If a file is missing, the log names it and the folders searched, and the backend stays as it is (the default NGX path, which the unlocker does not hook). When Streamline is missing, the external unlocker DLL is also not loaded, so NGX does not fail with `0xBAD00001`. Setting `PALMLINE_FG_BACKEND` yourself, including to `ngx`, always wins over that pick.

On RTX 40 Ada and RTX 50 Blackwell, `PALMLINE_MFG_UNLOCKER=1` enables palmline's built-in unlocker (`2x`–`6x`) when no external DLL is present; no `winmm.dll` is required then.

1. **Unlocker DLL (external).** With `PALMLINE_MFG_UNLOCKER=1`, palmline loads the first of these that exists, before the D3D12 device or Streamline starts. In each folder it looks for `winmm.dll`, then `MFGUnlocker.dll`:
   - `<exe dir>\mfg\` (for example `Palmline\bin\mfg\`)
   - `<exe dir>\..\mfg\` (for example `Palmline\mfg\`)
   - `%LOCALAPPDATA%\palmline\mfg\`
   - `%LOCALAPPDATA%\palmline\mfg-unlocker\`
   - `%LOCALAPPDATA%\darner\mfg\`
   - `%LOCALAPPDATA%\darner\mfg-unlocker\`
   - then `<exe dir>\winmm.dll` (beside `palmline.exe`)

   Or set `PALMLINE_MFG_UNLOCKER_DLL` to the full path of that DLL (this alone is enough; `PALMLINE_MFG_UNLOCKER=1` is then not required). A `winmm.dll` beside `palmline.exe` is also the delay-loaded proxy; if that file is already loaded, it is reused as the unlocker.

2. **Streamline DLLs (NVIDIA-signed).** Put all of these in one folder:
   `sl.interposer.dll`, `sl.common.dll`, `sl.dlss_g.dll`, `sl.reflex.dll`, `sl.pcl.dll`, and `nvngx_dlssg.dll`.

   The folder is `PALMLINE_STREAMLINE_DIR` if that is set; otherwise the first of `<exe dir>\streamline`, `<exe dir>\dlss`, and `PALMLINE_DLSS_PATH` that holds `sl.interposer.dll`. palmline checks the Authenticode signature of `sl.interposer.dll` before loading it (`PALMLINE_STREAMLINE_VERIFY=0` skips the check). Anything missing: a warning, and palmline's plain present stays (the unlocker then typically stays on "Waiting for an active DLSS-G wrapper").

   The DLSS Super Resolution model (`nvngx_dlss.dll`) can stay in the usual `bin\dlss` folder even if Streamline is in `bin\streamline`: Streamline is also given that model folder as a plugin search path (#1080, #1250).

3. **In game.** In the `F1` menu, set the frame generator to DLSS and turn frame generation on. Then choose the multiplier in the **MFG Unlocker menu** (Backspace by default), not only in `F1`.

On some setups an external unlocker stays at 2x even when a higher multiplier is asked for — for example an RTX 30-series card when the title is not on NVIDIA's list. That cap comes from the unlocker / DLSS-G, not from a palmline switch. On RTX 20/30, an external unlocker's NGX detours can also make palmline's DLSS Super Resolution fail with `0xBAD00004` while Streamline frame generation still works (#818, #1080); a warning is logged.

`PALMLINE_FG_BACKEND` also accepts `sl` as a synonym of `streamline`.

---

## 7. Using `palmline` With palmline Launcher (Optional)

Larp does not need a launcher. If you prefer a GUI, **[larp Launcher](https://github.com/jonathansigg/larp-launcher)** (unofficial community tool, GPL-3.0, Windows; by `@jonathansigg`) sets up and runs this repository's builds:

1. Get `larp-launcher.exe` from the [launcher's releases page](https://github.com/jonathansigg/larp-launcher/releases) and check it against the `larp-launcher.exe.sha256` file published next to it (`Get-FileHash .\larp-launcher.exe -Algorithm SHA256`). The exe and its `.sha256` file come from the same third-party release, so a match only shows that the download is complete and unaltered relative to that release; it does not independently authenticate the publisher. It is a **third-party, unsigned** binary from a personal account, not published or reviewed by the larp project, so Windows SmartScreen may warn. It is portable and updates itself from the same releases (each update is checked against its `.sha256` file before it replaces the exe, the same consistency check with the same limit); the source and the release workflow that builds it are public in that repository.
2. On **Source**, pick a **Release** (checksum-checked) or **Branch** to build `github.com/larpcity/larp` locally; missing Git / Rust / MSVC Build Tools can be installed from there via winget. Extra branches (for example from forks) can be merged into the build.
3. Point it to your game folder, choose **Series X** or **Series S** on **Start**, and press **PLAY**. It runs `palmline.exe run "<game exe>" --execute` like the package's `series-x.cmd` / `series-s.cmd` (with `-skipToIIS` unless you want the intro) and sets `PALMLINE_DLSS_PATH`, `PALMLINE_FSR_PATH`, `PALMLINE_CACHE_DIR` and `PALMLINE_DATA_DIR` from the `Palmline\` folder layout.

According to the launcher project's own documentation, it also edits `settings.ini` and `controls.ini` with palmline's own defaults shown, backs up `data\<title>\saves` **and** `storage` together (zip, a folder, or your own Google Drive; see the save warning in section 4), manages `mods\` and VISE, reads `logs\play.log` for frame-time and pipeline hints, can build a debug zip for bug reports here, and never ships or downloads game files. The palmline project has not audited the launcher and has not independently verified these statements, including the self-update check described in step 1.

Problems with the launcher itself go to its [issues](https://github.com/jonathansigg/larp-launcher/issues), not here.
