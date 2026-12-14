# Troubleshooting, Exit Codes & Crash Address Self-Diagnosis

Use this guide to diagnose any startup error, exit code, or mid-game crash in seconds using `Palmline\logs\play.log` and `Palmline\data\7952987A\crashes.log`.

---

## 1. Quick Exit Code Lookup Table

| Exit Code (Decimal) | Hex Code | Meaning | Primary Fix |
|---|---|---|---|
| **`-2005270523`** | `0x887A0005` | `DXGI_ERROR_DEVICE_REMOVED` (GPU hung / driver reset) | **NVIDIA:** Run `palmline.exe nv-profile --mb 2048` (or `1024`) as Admin.<br>**AMD / Low VRAM:** Use `series-s.cmd`, lower `stream_budget`, delete `Palmline\cache`. |
| **`-2005270522`** | `0x887A0006` | `DXGI_ERROR_DEVICE_HUNG` | See section 2A. Include the removal reason and DRED output from `play.log` when reporting the hang. |
| **`-1073741819`** | `0xC0000005` | Access violation | If `crashes.log` names `amdxc64.dll` during shader compilation on Windows Radeon, see section 2B for the AMD build. |
| **`-1073740791`** | `0xC0000409` | Abort | Check the last diagnostic in `play.log` or `crashes.log` first. If it says `(WaterTarget): no host copy of the texture; stopping`, follow section 2C. |
| **`78`** | `0x4E` | palmline's own stop: the GPU has no DirectX ray tracing or lacks a shader capability (`host device: unsupported GPU` in `play.log`), or there is no usable D3D12 device at all (`host device: no usable D3D12 device`) | Not supported (see the GTX 10-Series entry in section 4). `PALMLINE_ALLOW_NO_RT=1` runs anyway past the ray tracing stop, expect a crash in 3D scenes. Under Wine/Proton, check `VKD3D_CONFIG` for `nodxr`. `host device: no usable D3D12 device` names the adapter's refusal in brackets (e.g. no enhanced barriers): update the GPU driver, run on the discrete GPU, and keep the `D3D12\D3D12Core.dll` beside `palmline.exe` that the package ships; under Wine/Proton keep vkd3d-proton and the Vulkan driver current. `host device: the D3D12 device was made, but ... failed` names a setup step (a queue, fence or event) and its HRESULT: no missing feature; update the driver and report it with `play.log` if it repeats. |
| **`-2147483645`** | `0x80000003` | Engine breakpoint / assertion (`int3`) | Check the `+0x...` offset in `Palmline\data\7952987A\crashes.log` against **Section 3** below! (Usually missing `ttdb_graphics.ttpf` or custom `resolution` in `settings.ini`). |

---

## 2. Detailed Fixes for Common Errors

### A. Device removed (`0x887A0005`) or device hung (`0x887A0006`)
- **On NVIDIA GPUs:** Almost always caused by NVIDIA's default **512 MiB shader heap** filling up once ~2,200+ ray-tracing/compute pipelines are loaded right after the loading screen.
  - **Fix:** Open **PowerShell as Administrator** and run one command:
    ```powershell
    & "C:\path\to\Palmline\bin\palmline.exe" nv-profile --mb 2048
    ```
    *(Use `--mb 1024` on 8 GB cards.)* Verify it applied by running `& "C:\path\to\Palmline\bin\palmline.exe" nv-profile`.
  - Make sure **Resizable BAR** is enabled in BIOS and Windows **Hardware-Accelerated GPU Scheduling (HAGS)** is on.
- **NVIDIA, removal minutes into play with the shader heap already set:** the log line `no breadcrumbs (... 0x887A0004)` in older builds is *not* the reason (it only means device-removed data was off); the reason is the `0x887A0005` after it. To find which part of the layer goes with the removal, run one change at a time from a `cmd` window in the `Palmline` folder, each until it crashes or clearly outlasts the usual time:
  1. `set PALMLINE_D3D12_DRED=1` — no change in behaviour; the log then names the command and faulting address. Attach that `play.log` to the issue. If it says no list was in flight and no page fault, the device was removed outside palmline's command lists: check the shader heap above first.
  2. `set PALMLINE_BYTE_VIEWS=0` — buffer views by element instead of the 1.620 byte-offset views.
  3. `set PALMLINE_SHADER_REPLACE=0` — no replacement shaders (first start rebuilds the affected pipelines).
  Then `series-s.cmd`. The first switch that makes the removal go away names the suspect. The log also names Windows' TDR settings (`TdrLevel`, `TdrDelay`, `TdrDdiDelay`), and warns when a GPU hang would freeze the PC or blue-screen it instead of ending the run with a device removal. After a removal with a short `TdrDelay` it names `palmline.exe tdr --delay 10`, which raises it from an Administrator terminal (`palmline.exe tdr --remove` undoes it).
- **On AMD GPUs (e.g., RX 6700 XT / 6900 XT / 7000 / 9000):**
  - Launch with **`series-s.cmd`** first (Series X mode allocates significantly larger heaps and ray-tracing pools).
  - Delete `Palmline\cache` after updating drivers or `palmline.exe`.
  - In `options.ini`, set `stream_budget = 2500` (for 8–12 GB cards) to prevent VRAM eviction hangs during world entry.
  - **Removed a few seconds after entering the world, every run (`0x887A0006`):** from v1.1.8-amd the AMD build translates the pixel shaders that triggered this in another form by default (`PALMLINE_NO_LIVE_QUADS`, #353). The log says so at start: `shader translation: killed pixels leave at the kill, not with their quad`. If that line is missing on an AMD card, the wrong build is running (the Stable `palmline.exe` does not do this). The first start after updating translates the shaders and recompiles most pipelines once.
- **Which D3D12 runtime runs:** palmline.exe asks Windows for the Agility SDK runtime in `bin\D3D12\` (1.620). If that `D3D12Core.dll` is missing, or is another version, palmline uses Windows' own runtime or the file's version, and says so in the log (`D3D12 runtime: asking Windows for SDK version ...`). To bisect a device removal, `set PALMLINE_AGILITY=0` runs on Windows' own D3D12 runtime instead (it also turns byte-offset buffer views off).

### B. `exit -1073741819` (`0xC0000005`) on AMD RX 9060 XT / RX 9070 / RX 9070 XT
- **Cause:** AMD's `amdxc64.dll` shader compiler had two null-pointer crashes on RDNA 3/4 drivers:
  1. When a buffer's `getDimensions` size query shared a uniform heap handle with the buffer's loads.
  2. When compiling pixel shader `cad3ecfdcdcf2a7d` (breakable-glass alpha prepass).
- **Fix:**
  1. On the [Releases page](https://github.com/larpcity/larp/releases), choose the newest **AMD Radeon [Test]** pre-release. Extract its Windows AMD **UPDATE** zip over your existing Larp installation, or choose **FULL** for a fresh install. See [release channels](releases.md#channels).
  2. **Delete the entire `Palmline\cache` folder** (mandatory — otherwise previously cached DXIL before the translator fix will still be fed to `amdxc64.dll`!).
  3. Launch `series-s.cmd`.
  4. If a specific new shader hash still faults on an experimental AMD driver, you can skip it via `$env:PALMLINE_LEAVE_OUT = '<16-char-hex-hash>'`.

### C. `exit -1073740791` (`(WaterTarget): no host copy of the texture; stopping`)
- **First check host-device initialization.** The final `WaterTarget` message means the CPU readback path has no usable host copy; by itself it does **not** prove VRAM exhaustion. Inspect the earlier startup lines in `play.log`:
  - `host device: no D3D12 device; command lists will not run` marks host-device initialization failure. Use the attached `error` field and the preceding adapter lines to distinguish missing enhanced-barrier support or interfaces (`D3D12_OPTIONS12.EnhancedBarriersSupported`, `ID3D12Device10`, or `ID3D12GraphicsCommandList7`), a failed `D3D12CreateDevice` call (the default-adapter fallback can report an earlier candidate's error), and command-queue or fence creation failing after adapter selection. If the error points to missing capabilities, verify that your GPU meets the D3D12 requirements and update its driver.
  - `host device: skipping adapter without enhanced barriers` or `host device: skipping adapter (D3D12CreateDevice failed)` only means that candidate adapter was rejected; check whether `host device: selected high-performance adapter` appears afterward. Note that if all enumerated candidates are skipped and the default-adapter fallback succeeds without logging `selected`, startup continues normally — `host device: no D3D12 device; command lists will not run` is the definitive host-initialization failure line.
- **If a host device was created successfully**, investigate why the texture/readback copy could not be made:
  - Scroll up above the final `ERROR` in `play.log` for a `WARN` line saying `no host texture`, which includes the creation error, resource description, and layout; include that line in bug reports.
  - **Laptops & desktop CPUs with an iGPU:** set `Palmline\bin\palmline.exe` to **High Performance** in **Windows Settings > System > Display > Graphics** so Windows does not route it to integrated graphics.
  - **Tight VRAM on 6–8 GB GPUs:** use **`series-s.cmd`** (not `series-x.cmd`), keep `stream_budget = default` (on cards with less than 10 GiB of dedicated VRAM, automatic sizing picks one-third of the smaller of dedicated VRAM and the process's current card budget, at least 2400 MB but never more than half of it) or set `stream_budget = 2500` for 8–12 GB cards in `Palmline\options.ini` (consistent with section 2A; avoid pinning overly low manual values unless testing 6 GB cards), and close VRAM-heavy background apps (web browsers, Wallpaper Engine, hardware-accelerated overlays).
  - **Windows commit pressure:** press `Win+R`, run `SystemPropertiesPerformance.exe`, then open **Advanced > Virtual memory** and choose **System managed size** on an SSD with free space.

### D. `Error: no replacement shaders: none of these folders exists`
- **Cause:** You ran `palmline.exe` outside the Palmline runtime folder. (A source build run from `target\release\` finds `target\shader-replace` on its own; with a custom `CARGO_TARGET_DIR`, set `PALMLINE_SHADER_REPLACE` to the repository's `target\shader-replace`.)
- **Fix:** Copy `palmline.exe` into your full Palmline package's **`Palmline\bin\`** folder (right beside `shader-replace\`, `dlss\`, and `fsr\`), and start the game via `series-s.cmd` or `series-x.cmd`. To run a source build's `target\release\palmline.exe` in place, see [Running a source build in place](../README.md#running-a-source-build-in-place) for the other runtime files.

### E. Command Prompt Opens and Closes Immediately
- **Cause:** Either `configure.cmd` was never run (`no game-dir.txt`), `game-dir.txt` points to the wrong folder (no `game_scarlett_master.exe`), `options.ini` has an invalid value (`frame_rate` only accepts `30`, `40`, or `60`), or you double-clicked `palmline.exe` directly.
- **Fix:** Run `configure.cmd` first, check `Palmline\options.ini`, and run `series-s.cmd` from an open Command Prompt window to read any error message printed.
- **If the error says `options.ini: not an option: game_dir =`:** remove the `game_dir` line from `options.ini`. The launcher does not accept the game path as an `options.ini` setting; select the folder with `configure.cmd` (which writes `game-dir.txt`). When launching `palmline.exe` directly, the equivalent runtime setting is the `PALMLINE_GAME_DIR` environment variable.

---

## 3. Diagnosing `exit -2147483645` (`0x80000003`) by Exact Crash Offset

Whenever the game exits with **`-2147483645`**, open **`Palmline\data\7952987A\crashes.log`** in Notepad and look at `#0` at the end of the file:
```text
palmline: unhandled exception 0x80000003 at palmline-image-b99f876b74d4a77f.dll+0x3e42541
```
Match the **`+0x...`** offset after `dll` to the table below:

### `+0x3e42541` — Crashes a Few Seconds After the Title Screen
- **Registers:** `rcx = 0x1f31873945e`, `rsi = 0xf98c39ca2f0cd62a`, `rdi = 0x29db39a8e9fc1f17`
- **Exact Cause:** Your game folder is missing **`data\ttdb\graphics\ttdb_graphics.ttpf`** (exact size **`34,411,776` bytes**). Incomplete game dumps sometimes only have `ttdb_peds.ttpf`, `ttdb_props.ttpf`, and `textures_loose.ttpf` inside `data\ttdb\` with no `graphics\` subfolder. When the game looks up a graphics texture database key while entering the world, it hits this exact breakpoint.
- **Fix:** Check `<game_dir>\data\ttdb\graphics\ttdb_graphics.ttpf`. Restore/recheck that file from a complete game package, and verify `Palmline\game-dir.txt` points to the complete game directory.

### `+0x247af2d` — Crashes Immediately at Startup (`System Init, Frame 0`) After Changing Resolution
- **Exact Cause:** On older builds, changing `resolution` away from the console preset's native output size (`3840x2160` on `series-x.cmd`, `1920x1080` on `series-s.cmd`) asserted the UI render-target pool check at `+0x247af2d`. Current builds automatically patch the retail UI pool (`+0x247AD4A` / `+0x247AD45`) for supported presets (`2560x1440`, `1920x1080`, `1664x936`, `1280x720`, plus `3440x1440` and `5120x1440`), so this error now only triggers on older versions or unsupported custom dimensions.
- **Fix:**
  1. Update to a recent build that supports `2560x1440` / `1440p`, `1920x1080` / `1080p`, `1664x936` / `936p`, and `1280x720` / `720p` on Series X, or delete `resolution = ...` from `Palmline\data\7952987A\settings.ini` to reset to console default.
  2. You can also keep output resolution higher and lower **`Upscaler Scale`** in the `F1` menu (`Quality` / `Balanced` / `Performance`) to reduce internal rendering load.
  3. For **21:9 / 32:9 Ultrawide**, use `resolution = 3440x1440` or `5120x1440` (or [VI-Ultrawide](https://github.com/outcome/VI-Ultrawide)).

### `+0x2219650` — Crashes During Boot Screens on Series S
- **Registers:** `rdx = rdi = 0x882000`, `r8 = rsi = 0x10000`
- **Exact Cause:** Series S mode does not support native `1920x1080` DLAA (`upscaler_mode = native`).
- **Fix:** Open `Palmline\data\7952987A\settings.ini` and change `upscaler_mode` to `quality` or `performance`, or use `series-x.cmd`.

### `+0x2237178` or `+0x2237320` — Crashes Within 1 Second (`System Init, Frame 0`)
- **Exact Cause:** Package mount failure — `appdata0.rpf` is missing, corrupted, renamed (e.g. `appdata0 (1).rpf`), or `game_scarlett_master.exe` is in a parent folder above the `.rpf` files.
- **Fix:** Keep `game_scarlett_master.exe` in the exact same directory as `appdata0.rpf` and the other `.rpf` archives, and re-run `configure.cmd`.

### `+0x1ce6e13` or `+0x29defb1` — Crashes During Boot or 1–4 Minutes Into Loading Screen
- **Exact Cause:** Truncated or zero-filled `.rpf` files (often `pack\story000_restofworld\story000_restofworld.rpf` or `levels.rpf` from an interrupted copy/extraction that still shows the expected file size).
- **Fix:** Re-verify file integrity and re-copy any corrupted `.rpf` files from your original backup.

### `+0x4dcbc9d` — Crashes About 15 Seconds After Launch (`Frame: 82`)
- **Registers:** `rax = 0x17fb0`, `rbx = 0x50`, `rsi = r8 = 0x6c0`
- **Exact Cause:** The game could not set up your default playback device (it uses Windows spatial audio, `ISpatialAudioClient`, on it) and went on without an audio output. In that mode its audio mix takes the audio stream lock and returns without giving it back (a bug in the game that a console never reaches). The audio thread then waits on that lock forever, nothing empties the effect command buffers the game fills every tick, and the game breaks when one is full.
- **Fix:** Fixed in palmline: the game's early return now goes through its own unlocking exit, so the game keeps running. It has no sound while it has no output, and the log says so (`audio: the title found no audio output it could use`); it may stay silent until the playback device changes or you restart the game. What may help: on the one PC where this was seen, the default playback device had never had its spatial sound set, and setting it once (**Settings → System → Sound → your device → Spatial sound → Windows Sonic for Headphones**, then back to **Off** if you like) made the game's setup succeed from then on. Which step of the setup failed there is not known.

### `+0x2215c35` or `+0x23cf683` — Freeze for 30 Seconds Followed by Crash
- **Exact Cause:** The title's 30-second hang watchdog fired because the main loop stalled (usually heavy first-time shader compilation or disk I/O stall).
- **To see what stalled:** `set PALMLINE_STACKS_AT_KILL=1` prints every thread's stack at the kill. **To ride out a stall:** `set PALMLINE_TITLE_WATCHDOG=0` tells the watchdog to quit (a real hang then no longer ends by itself).
- **Fix:** Simply relaunch — already-compiled pipeline blobs in `Palmline\cache` are kept, so the next start picks up right where it left off.

---

## 4. Visual, Audio & Input Quirks

- **Controller / Keyboard / Mouse Doesn't Respond at Title Screen:**
  - Wait for the pipeline compilation counter at the top of the screen to finish! Input is intentionally held until all queued pipelines finish compiling.
  - If a controller still doesn't respond afterward, close **Steam** (Steam Input hijacks controllers) and **DS4Windows** (not needed — DualSense & DS4 work natively in Enhanced `palmline.exe`).
- **Grey Screen After the Compilation Counter Reaches 100%:**
  - Expected and not a hang: the title is sitting on its idle screen (IIS), which renders as a plain grey screen until it receives a Start press. Press **Enter** (keyboard) or **Start**/**A** (controller) and the title menu appears. Input is *not* held at this point — the title is simply waiting, with the process mostly idle and no errors in `play.log`.
  - If the screen stays grey/black for minutes with audio playing but no picture ever appearing (no logos, no menu), that is a different fault — attach `zip-logs` (see How to Report a Bug Properly below) instead of deleting the cache.
- **1440p Monitor Shows a White Picture When Pressing `Alt+Enter` on `series-x.cmd`:**
  - Known quirk when stretching a `3840x2160` Series X swapchain via `Alt+Enter` on certain `2560x1440` displays (opening the pause menu temporarily restores it).
  - **Workaround:** Play in the normal window (Windows DWM scales it cleanly without white-out), use a third-party borderless window utility (e.g. Borderless Gaming), or run `series-s.cmd`.
- **Missing Voices / Audio During Phone Calls:**
  - **Fixed in [`v2026.12.05-enhanced-v5`](https://github.com/larpcity/larp/releases/latest)+** — ported full `DECODE_CONVERT_OPUS` and `CONVERT_PCM` sample-rate conversion (`xapu.dll`) along with XMA2 overlap-buffer carry/resume (`acphal.dll` / `larp-formats`). Replace `Larp\bin\larp.exe` with the latest release.
  - *(Note: if the caller icon or subtitles shimmer/flicker while FSR Frame Generation is enabled, try toggling **Frame Generation: Off** in `F1`.)*
- **Windows Defender Flagging `palmline.exe` / `palmline.zip`:**
  - False positive: `palmline.exe` is an unsigned Rust compatibility layer that maps and patches an Xbox PE executable in memory, which triggers generic heuristic detections. Full GPL-3.0 source is in this repository if you prefer to audit and run `cargo build --release -p palmline` yourself.
- **GTX 10-Series (Pascal, e.g., GTX 1080 Ti) / Older GPUs Without DXR or Mesh Shaders:**
  - The game heavily uses DirectX 12 Ultimate features (Shader Model 6.6, hardware ray tracing / DXR, tiled resources). Cards without DXR / SM 6.6 (GTX 10-series, GTX 16-series) are not supported by Palmline's GPU layer. If `logs/play.log` reports `host GPU has no mesh shaders (or no shader model 6.6)`, the host cannot create the affected translated mesh-shader pipeline; missing geometry or black areas can therefore be a hardware-capability limitation, not damaged game textures. Reinstalling the game or clearing its texture cache cannot add these D3D12 features.
  - On a card with no DXR at all (tier 0.0, e.g. GTX 1650) palmline stops when it makes its GPU device: `play.log` shows `host device: unsupported GPU`, and palmline exits with code 78. `PALMLINE_ALLOW_NO_RT=1` starts the title anyway, without host ray tracing; it is expected to stall or crash once 3D gameplay begins. A tier 1.0 card (e.g. GTX 1660) runs with a `host device: DXR tier 1.0` warning: host ray tracing stays off, so indirectly lit places are dark. Under Wine/Proton the tier comes from vkd3d-proton: make sure `VKD3D_CONFIG` has no `nodxr`.
- **Linux / Proton (`vkd3d-proton`):**
  - Use the **Linux/Proton release zip** and the `linux/` scripts inside it (see `README-LINUX.txt` in the zip) — do not use `configure.cmd`/`series-x.cmd` on Linux (Windows PowerShell wrappers). Scripts are pure LF.
  - Black world/models but UI fine on Linux = Wine's stub `d3dcompiler_47.dll`: run `linux/setup.sh` (installs Microsoft's real one) or `winetricks -q d3dcompiler_47`.
  - **NVIDIA GPUs with 12 GB VRAM running Series X:** if card memory is exhausted while entering the world, try `LARP_WINE_NO_SPARSE=0` for one run (export it in the shell before starting `linux/run.sh`). This restores reserved/tiled buffers; one RTX 5070 12 GB A/B report measured about 0.2–0.6 GiB less whole-card use ([#897](https://github.com/larpcity/larp/issues/897)). Treat this as a per-system workaround, not a new default: `LARP_WINE_NO_SPARSE=1` remains the NVIDIA Wine default to avoid a known Proton/vkd3d-proton GPU-VA mapping failure (`intermapRegisterDmaMapping`). If that failure appears, switch back to `1`.
  - **AMD RDNA 2 / RADV warm-cache corruption (`#732`):** set `PALMLINE_PIPELINE_BLOBS=0` in `linux.env` (skips disk blob deserialization while keeping `created-pipelines.bin` and Mesa's cache).
  - **AMD RADV copy queue (opt-in, `#498`):** set `PALMLINE_RADV_TRANSFER_QUEUE=1` (or `RADV_EXPERIMENTAL=transfer_queue`) on Mesa RADV — reported ~2x frame-time improvement on RX 7900 XTX.
  - `Unable to read VR Path Registry ... openvrpaths.vrpath` (`#472`) is harmless on non-VR setups — do not install SteamVR; inspect earlier `play.log` lines for the actual error.
  - **Audio crackle under PipeWire: do not raise the latency for the game.** Two settings that other forks tried and took back: `PULSE_LATENCY_MSEC=60` put Wine's spatial-audio callback out of step with the game, and `PIPEWIRE_LATENCY=2048/48000` tripped the game's own check of the audio period. If either is set in your shell or `linux.env`, unset it for the game.
  - **Freezes of 400 ms or more while driving on Proton:** these are waits for pipelines still compiling. `PALMLINE_PIPELINE_WAIT_MS=8` (a per-frame wait budget) removed them in another fork's reports; with few cores, `PALMLINE_PRELOAD_THREADS=medium` leaves the game more of the processor. Both are opt-in; compare one run with and one without.
  - **Steam Deck or another AMD APU freezes the whole desktop** (not only the game) after loading for a while: the card driver's memory limit was reached. Set `PALMLINE_GPU_GUARD=1` in `linux.env` to stop the game short of it (see `docs/linux.md`, "Steam Deck and other AMD APUs").
  - **One core busy on the game's waits:** under Wine every `Sleep(0)` of the game is three system calls, thousands a second. `PALMLINE_YIELD=spin` (no system call) or `PALMLINE_YIELD=sleep:50` (gives the core away) are experimental choices; the default `host` is unchanged behaviour.
  - **Random crash in `RtlWakeAddressSingle` (ntdll), minutes or an hour into the world:** a race in Wine's wait-on-address, fixed in Wine on 2026-10-14 (81e52628b). Use a Proton built from a Wine after that date.
  - **Steam from Flatpak or Snap:** Proton is looked for in both (`~/.var/app/com.valvesoftware.Steam/...`, `~/snap/steam/common/...`); other places need `PROTONPATH` in `linux.env`.
- **AMD Radeon `0x887A0006` / `0x887A0005` (`-2005270523`) at World Entry:**
  - Use the **`v1.1.8-amd` (or newer `-amd` pre-release)** build, which adds **`PALMLINE_NO_LIVE_QUADS`** (`#353`/`#430` live-quads kill-form fix) and raw null UAV views (`#761`/`#762`). If it still occurs, run once with `PALMLINE_D3D12_DRED=1` and attach `zip-logs`.
- **240Hz+ DSC Monitor Shows "No Signal" in Borderless Fullscreen:**
  - **Fixed in v1.1.8 (`#804`)** — update to `v1.1.8+`.
- **DualSense R2 Trigger Stuck Stiff / Pressed with `PALMLINE_DS_TRIGGERS=1`:**
  - **Fixed in v1.1.8 (`#875`)** — zero-strength mode `0x26` now emits `effect_off()` (`0x05`) and triggers release cleanly on exit.
- **`controls.ini` Seems Ignored / Wrong Keys:**
  - The log (`logs\play.log`) now tells you exactly: search `controls.ini` — either `loaded custom controls.ini path=... entries=N` or `no controls.ini found (default keybinds in use)` listing every path searched. Put `controls.ini` next to `options.ini` (the `Palmline\` folder root), or set `PALMLINE_CONTROLS_INI` to its full path. In-game, **F1 → Controls** (v1.1.3+) edits and saves it live.
- **Pipelines Compile Again on Every Launch (Same Version):**
  - Check the release's **Shader/pipeline cache** label first (NONE updates never recompile). If it still recompiles: (1) you are launching from a different folder than last time — `cache\` lives in the `Palmline\` folder, so don't alternate between two extracts; (2) something deletes `cache\` (antivirus cleanup, extracting updates over the folder with "delete extra files"); (3) you updated across a FULL-cache release. Copy `cache\` + `data\` + `game-dir.txt` when moving folders.
- **Windows warns about low commit headroom during play**
  - If `play.log` says `Windows commit headroom fell below 4 GiB`, Palmline has stopped retaining additional drawn pipelines and quad mask variants because Windows is close to its system-wide commit limit. In Task Manager, open **Performance → Memory** and compare the two **Committed** numbers (in use / limit). Under **Details**, right-click a column heading, choose **Select columns → Commit size**, then sort that column largest first. Compare readings over time to see which process is growing.
  - After a crash, check **Event Viewer → Windows Logs → System** around the warning. Convert timestamps ending in `Z` in `play.log` from UTC to Event Viewer's local time. If Windows recorded **Resource-Exhaustion-Detector** event **2004**, its message names the largest consumers at that moment. On an [RTX 3060 12 GB system](https://github.com/larpcity/larp/issues/2446#issuecomment-7534803812), a peripheral utility had committed 29.9 GB and Larp 22.8 GB. Check for a growing background process before changing the page file.
- **Pipelines That Were Compiled Before Hitch on First Use Again (Suspect Warm Manifest):**
  - The start skips pipelines whose compiled file is already on disk using `warm-manifest-v2.bin` in `cache\pipelines\blobs-...\` (or under `PALMLINE_PIPELINE_CACHE_DIR`). It is rebuilt by itself for a palmline build that changed the translator or the pipeline sources (the start logs `pipeline warm manifest: not reused` and what changed), a new driver, D3D12 runtime, replacement shaders, translation setting, or any other `PALMLINE_`/`VKD3D_` setting except runtime-only ones (`PALMLINE_LOG`, `PALMLINE_PRELOAD*`, `PALMLINE_KEEP_*`, `PALMLINE_QUAD_PREWARM`, ...), and an entry whose file is missing is compiled as usual. If you still suspect it, close palmline and delete just `warm-manifest-v2.bin` (the next start translates every listed pipeline once and writes it again), or run once with `PALMLINE_WARM_MANIFEST=verify` and look for `pipeline warm manifest: an entry names another blob` in `play.log`. `PALMLINE_WARM_MANIFEST=0` turns it off. Do not delete the rest of `cache\` for this.
- **Stuck in First-Person View After an Update:**
  - It's a saved setting, not your save file: press **F7** to toggle it back, or set `first_person = off` in `data\7952987A\settings.ini` (F1 → Picture → *First-person view* also shows its state). An accidental F7 press is the usual cause.
- **Pixelated / Blocky Shadows (Worse Above 1080p):**
  - Try in order: in-game RT Local Shadows on **Low**, `series-s.cmd` (its shadow setup differs), and F1 *Texture detail* at full. If the blocks appear only while pipelines are still compiling at launch and clear after a minute, that's pipeline warm-up, not settings. Still blocky afterwards? Attach `zip-logs` — we need the first `refused`/`dropped` lines.
  - **NVIDIA sun-shadow workaround (e.g. RTX 3080 Ti, Series X & S):** if coarse square shadow blocks persist on sunlit surfaces, set `directional_screen_space_shadow_quality = 0`, `rt_directional_shadows = low`, and `shadow_soft_shadows = low` in `data\7952987A\settings.ini`.
- **Stutter Every 5 Seconds / Progressive Slowdown & Audio Crackle Over Time:**
  - **Update to v1.1.8+**, which removes the blocking 5-second GPU `settle()` hitch (`#464`), fixes the progressive host RAM leak (`#795`/`#826`), decouples XMA audio decoding from mixer stalls (`#515`), and adds `PALMLINE_AUDIO_LOCK=1` (`#860`).
  - For shader-compile hitches while driving, launch with `PALMLINE_PIPELINE_WAIT_MS=8`, keep your Windows pagefile on an SSD with room, and check pacing data in the `F9` panel.

---

## 5. How to Report a Bug Properly (`palmline zip-logs`)

If your issue isn't solved above, bundle your logs with the following steps. The tool masks common Windows and Linux profile paths in text. Review file names and contents for personal information before sharing.

1. Open **PowerShell** or **Command Prompt** and run:
   ```powershell
   & "C:\path\to\Palmline\bin\palmline.exe" zip-logs
   ```
2. Find the generated `palmline-logs-<timestamp>.zip` inside **`Palmline\logs\`**.
3. Open a new issue at **[github.com/larpcity/larp/issues](https://github.com/larpcity/larp/issues)** and attach:
   - The `palmline-logs-*.zip` file
   - Your **GPU model + VRAM**, **driver version**, **CPU**, and **RAM** (builds that print the header below already have them in the log)
   - Whether you launched **`series-s.cmd`** or **`series-x.cmd`**

The `.bat` launchers from `docs/launchers` run `zip-logs` by themselves when the game ends with a code other than `0`, and print the zip's path before the window closes.

**What the zip holds:** every `*.log` and `*.txt` in `logs\` and `bin\logs\`, `options.ini`, `BUILD.txt`, `controls.ini`, each title's `crashes.log` and `settings.ini`, and the text files beside the compiled pipelines (`static-samplers.txt`, `quad-pipelines.txt`, `drawn-pipelines.txt`, under `cache/pipelines/` in the zip). Compiled pipelines, saves and Aftermath dumps are not included.

### What the first lines of `play.log` say

Each run starts its log with which palmline it is and what it runs on, so a report can be read without asking:

```
palmline           build v1.3.0-amd (AMD build), commit 0123456789ab
exe            palmline.exe 41234432 bytes, SHA-256 <64 hex digits>
os             Windows 10.0 build 26100
cpu            AMD Ryzen 7 7800X3D 8-Core Processor, 16 logical processors
memory         32768 MB of RAM; commit limit 40960 MB (RAM and page file)
launch         --console series-s --execute; PALMLINE_CONTROLS=mnk PALMLINE_DATA_DIR=<path> ...
```

- `palmline`: the release the program was built as. If it is not the version you meant to install, an older copy is being started.
- `exe`: compare the SHA-256 with the release's file to rule out a damaged or modified `palmline.exe`.
- `os`: under Wine or Proton it names Wine's version and the host's kernel.
- `launch`: the options of `palmline run` and every `PALMLINE_*` variable set. A variable whose value is a path is listed by name only, and so is a secret: a name ending in `_KEY`, `_TICKET`, `_PASSWORD`, `_TOKEN` or `_SECRET` (the Social channel's key, a session ticket, the session password) and the Social channel's `PALMLINE_SOCIAL_PIPE` and `PALMLINE_SOCIAL_ADDR`.
- `gpu` follows a few lines later, once the D3D12 device is made: the card's name, vendor and device id, driver version, its memory and the budget Windows gives the game.

No computer name, account name or serial number is written.

### "does not translate" lines

`shader: 29 of the title's 29 compute programs without a DXIL part did not translate ... (known, harmless, see #81)` is expected on every run that translates shaders and is not a crash cause. A `WARN ... shader: does not translate` line with a `hash=` is a different program: include it in a report.
