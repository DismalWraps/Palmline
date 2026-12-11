# Windows Launcher Templates (KB+M, Xbox, PlayStation)

Ready-to-use, pure-ASCII `.bat` launchers for the root of a Palmline `Palmline\` runtime folder (next to `bin\`, `controls.ini`, `cache\`, and `data\`).

Each launcher pairs the right input mode (`PALMLINE_CONTROLS`) with matching on-screen button prompts (`PALMLINE_PROMPTS`) and writes timestamped logs under `logs\`. When the game ends with a code other than `0`, the play launchers run `bin\palmline.exe zip-logs` and print the path of the zip to attach to a report. The console window of each play launcher is titled `Palmline - Series S/X (...)`; folder, file and `PALMLINE_*` variable names are unchanged.

## Quick Usage

Copy the `.bat` files from this folder into the root of your `Palmline\` folder, then:

1. **`1-Select-Game-Folder.bat`** — opens a folder picker for the directory containing `game_scarlett_master.exe` and writes `game-dir.txt`.
   - *Creating `game-dir.txt` by hand:* put the full path of the game folder on the first line and save the file as UTF-8 without a BOM (Notepad: **UTF-8**, not *UTF-8 with BOM* or *ANSI*), the same way the folder picker writes it. With another encoding, letters outside English (e.g. Cyrillic) can be misread, and older copies of these launchers reject any path saved with a BOM.
2. **`2-Fix-NVIDIA-ShaderHeap-RunAsAdmin.bat`** *(NVIDIA GPUs only, run once as Administrator)* — sets the NVIDIA driver shader heap (`2048 MiB` for 12 GB+ VRAM or `1024 MiB` for 8–10 GB VRAM) via `palmline.exe nv-profile`.
   - *Optional:* **`2b-Optional-Defender-Exclusion-RunAsAdmin.bat`** *(run as Administrator)* - excludes only `cache\pipelines` from Windows Defender real-time scanning, or removes that exclusion again. The first start writes about 75,000 small files there; Defender used about 4.5% of all processor time during a measured first compilation, so the gain is a few percent at most.
3. **Launch normally (NOT as Administrator)** using the file that matches your console profile and controller:

| Launcher | Profile | Input Mode | On-Screen Prompts | Notes |
|---|---|---|---|---|
| `3-Play-SeriesS-KBM.bat` / `3-Play-SeriesX-KBM.bat` | Series S / X | `PALMLINE_CONTROLS=mnk` | PC key caps (`PALMLINE_PROMPTS=keys`) | Direct 1:1 mouse (`PALMLINE_MOUSE_CAMERA=direct`), `PALMLINE_KEYBOARD_DRIVING=1`, `PALMLINE_VEHICLE_AUTO_CENTER=0`, uses `controls.ini` |
| `4-Play-SeriesS-Gamepad-Xbox.bat` / `4-Play-SeriesX-Gamepad-Xbox.bat` | Series S / X | `PALMLINE_CONTROLS=pad` | Xbox (`A/B/X/Y`, `PALMLINE_PROMPTS=xbox`) | Pure gamepad mode, mouse cursor stays free |
| `5-Play-SeriesS-Gamepad-PS.bat` / `5-Play-SeriesX-Gamepad-PS.bat` | Series S / X | `PALMLINE_CONTROLS=pad` | PlayStation (`PALMLINE_PROMPTS=playstation`) | Native DualSense / DualShock 4 over USB & Bluetooth (no DS4Windows needed) + `PALMLINE_DS_TRIGGERS=1` adaptive triggers |

## Optional: External MFG Unlocker (RTX 20/30)

RTX 40 (Ada) and RTX 50 (Blackwell) GPUs use `palmline`'s built-in MFG unlocker (`PALMLINE_MFG_UNLOCKER=1` or `F1` -> **MFG Unlocker**) without any external DLL.

If you use a third-party `MFGUnlocker.dll` or `winmm.dll` (for example on RTX 20/30 alongside NVIDIA Streamline DLLs in `bin\streamline\`):

1. **Auto-discovery (recommended):** Place `MFGUnlocker.dll` or `winmm.dll` in `Palmline\mfg\`, `Palmline\bin\mfg\`, or `%LOCALAPPDATA%\palmline\mfg-unlocker\`, and enable `PALMLINE_MFG_UNLOCKER=1` (or `F1` -> **MFG Unlocker**).
2. **Custom folder via `PALMLINE_MFG_UNLOCKER_DLL`:** If you place the DLL at `Palmline\bin\mfg-unlocker\MFGUnlocker.dll`, use a launcher-relative path rather than a hardcoded drive letter:
   - In `bin\launch.ps1`:
     ```powershell
     $env:PALMLINE_MFG_UNLOCKER = '1'
     $env:PALMLINE_MFG_UNLOCKER_DLL = Join-Path $bin 'mfg-unlocker\MFGUnlocker.dll'
     ```
   - In any `.bat` launcher from this folder (before `pushd "%PALMLINE_ROOT%"`):
     ```bat
     set "PALMLINE_MFG_UNLOCKER=1"
     set "PALMLINE_MFG_UNLOCKER_DLL=%PALMLINE_ROOT%\bin\mfg-unlocker\MFGUnlocker.dll"
     ```

> [!NOTE]
> On RTX 20/30, an external unlocker's NGX detours can break DLSS SuperSampling (`0xBAD00004`, `#818`/`#1080`) while Streamline Frame Generation continues to work; see [docs/environment-variables.md](../environment-variables.md) for details.