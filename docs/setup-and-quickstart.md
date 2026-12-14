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
> Download the **`...-FULL.zip`** for your channel from [**Releases**](https://github.com/larpcity/larp/releases/latest) for a first install, or extract **`...-UPDATE.zip`** over an existing `Larp\` folder to update without losing saves or caches.

Expected `Palmline\` folder layout:
```text
Palmline\
├── configure.cmd
├── series-s.cmd
├── series-x.cmd
├── options.ini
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

> [!NOTE]
> **Do I always launch via `series-s.cmd` or `series-x.cmd`?**
> Yes! Do **not** double-click `palmline.exe` directly — `series-s.cmd` and `series-x.cmd` set `PALMLINE_CACHE_DIR`, `PALMLINE_DATA_DIR`, `PALMLINE_DLSS_PATH`, and `PALMLINE_FSR_PATH`. You can right-click `series-s.cmd` or `series-x.cmd` and click **Send to > Desktop (create shortcut)** for one-click launching.
>
> **Prefer separate one-click launchers for KB+M, Xbox, and PlayStation gamepads?** See [docs/launchers/README.md](launchers/README.md) for pure-ASCII `.bat` templates with matching on-screen prompts (`keys` / `xbox` / `playstation` + DualSense adaptive triggers).

### Step 5 — Wait for Shader Precompilation at Startup!
On first launch (or after clearing `Palmline\cache`), **all keyboard, mouse, and controller input is intentionally held** until the pipeline compilation counter at the top of the window reaches 100%. Once `play.log` prints:
```text
pipelines: every queued one is made, the title gets its input
```
your controller, keyboard, and mouse will immediately work!

Right after the counter reaches 100%, the title lands on its idle screen, which can look like a plain grey screen that waits for a **Start** press — that is expected, not a hang. Press **Enter** (keyboard) or **Start**/**A** (controller) to continue to the title menu.

---

## 3. Updating GPU Drivers, Moving the Cache, or Updating `palmline.exe`

- **Driver updates (v1.1.7+):** Native Windows pipeline caches are automatically scoped by adapter, driver version, and PIX mode (`cache\pipelines\blobs-windows-v1-<adapter>-<driver>-plain`, PR #376), so driver updates safely create a fresh folder without colliding with old blobs. You can delete older driver folders (or the legacy `cache\pipelines\blobs\` folder) to reclaim ~6 GB of disk space.
- **Move pipeline cache to another drive (#512):** Set `PALMLINE_PIPELINE_CACHE_DIR=D:\palmline-pipelines` or add `pipeline_cache_dir = D:\palmline-pipelines` in `data\7952987A\settings.ini`.
- **Faster first compilation on Windows:** Optionally run `2b-Optional-Defender-Exclusion-RunAsAdmin.bat` (included in Windows zips) to exclude `cache\pipelines` from real-time antivirus scans.
- **Updating `palmline.exe`:** a new build whose translator and pipeline sources did not change keeps the list of compiled pipelines it can skip at the start; `play.log` says `pipeline warm manifest: reused`, or `not reused` and what changed. The line `pipelines: every queued one is made` then says with `blobs=` whether the start reused the compiled pipelines on disk, and the line of times between presents counts the pipelines made in play (from their blob or compiled) since the start.
- **Deleting `Palmline\cache` never touches your saves** — saves always live in `Palmline\data\`.

---

## 4. Migrating Game Saves (Darner / VIctory / FoxHound ↔ Palmline)

Saves are **100% compatible** across Darner, VIctory, FoxHound, and Palmline because they all use the same Xbox save container format — **as long as you copy BOTH `saves` and `storage` into the exact folder level**:

1. **Close the game completely.**
2. Open your source save directory:
   - **Darner:** `%LOCALAPPDATA%\darner\data\7952987A\`
   - **VIctory / FoxHound:** `%LOCALAPPDATA%\victory\data\7952987A\`
3. Copy **both** the **`saves`** folder and the **`storage`** folder.
4. Paste both folders into the active data directory's `7952987A` folder:
   - **Bundled-launcher example** (`series-s.cmd` / `series-x.cmd`): `Palmline\data\7952987A\saves\` and `Palmline\data\7952987A\storage\`, because those launchers set `PALMLINE_DATA_DIR` to the package's `data` folder.
   - **Custom launcher / custom data directory**: `<data_dir>\7952987A\saves\` and `<data_dir>\7952987A\storage\`, where `<data_dir>` is the effective `PALMLINE_DATA_DIR` value. Run `palmline.exe config` in the same environment to see it.



> [!IMPORTANT]
> If you only copy `saves` without `storage`, or accidentally create an extra nested folder (`Palmline\data\7952987A\7952987A\saves`), the game will treat the profile as empty, start from scratch, and overwrite it! Always keep a backup copy first.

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

Use this when you want DLSS Frame Generation / Multi-Frame Generation through [MFG Unlocker](https://github.com/dashdogy/MFG-Unlocker) (typically on RTX 30-series cards), or the built-in unlocker on RTX 40/50. An external unlocker hooks NVIDIA Streamline, not larp's default NGX path. The Streamline backend was merged in #133; from v1.1.7 it is picked automatically for the unlocker when the files are there (#492, #438, #473).

Set this in `Palmline\bin\launch.ps1` (or in the shell before `palmline.exe run`), or turn on **Start → MFG Unlocker** in the `F1` menu:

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
