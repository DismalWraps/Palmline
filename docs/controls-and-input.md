# Controls, Mouse & Keyboard, DualSense & Trainer Guide

---

## 1. Mouse & Keyboard (`PALMLINE_CONTROLS=auto|mnk|pad`)

Stock `palmline` only supported keyboard-as-gamepad buttons with no mouse input. Our **Enhanced Fork (v2+)** adds Raw Input (`WM_INPUT`) mouse camera look, mouse triggers, scroll-wheel cycling, PC keyboard key-cap prompts, and customizable `controls.ini` keybinds.

### Capturing & Releasing the Mouse
- In `auto`, an active physical controller takes priority. Keyboard/mouse mapping returns after the last active pad has been idle for 300 ms, or immediately when it disconnects. `mnk` keeps the configured bindings available regardless of past controller input.
- While captured, a sampled short button/trigger press remains available to the next current pad reading for up to 100 ms. This does not change key bindings, extend mouse movement or generate repeated presses.
- **Capture mouse:** Wait for startup shader compilation to finish, then **left-click inside the game window** (when no controller is active, or anytime when `PALMLINE_CONTROLS=mnk`).
- **Release mouse:** Press **`F1`** (opens the settings overlay) or **`Alt+Tab`** out of the window.

### Default PC Keyboard & Mouse Bindings

| Action | Default Key / Mouse Button | Xbox Equivalent |
|---|---|---|
| **Move / Steer** | `W` `A` `S` `D` | Left Stick |
| **Camera Look / Aim** | **Mouse Movement** | Right Stick |
| **Shoot / Accelerate (Gas)** | **Left Mouse Button** *(or `X`)* | Right Trigger (`RT`) |
| **Aim / Brake / Reverse** | **Right Mouse Button** *(or `Z`)* | Left Trigger (`LT`) |
| **Sprint** | `Shift` | `L3` |
| **Confirm / Accept** | `Enter` | `A` |
| **Jump / Handbrake** | `Space` | `A` |
| **Crouch / Back** | `Ctrl` / `Backspace` | `B` |
| **Melee** | `B` | `X` |
| **Interact / Enter or Exit Vehicle** | `F` or `E` | `Y` |
| **Weapon / Item Wheel** | Hold `Tab` | Left Bumper (`LB`) |
| **Next Inventory Panel** | Middle click while holding `Tab` | `LB` + `RB` |
| **Take Cover** | `Q` or middle click | Right Bumper (`RB`) |
| **Cycle Weapons / D-Pad Left-Right** | **Mouse Scroll Wheel** | D-Pad Left / Right |
| **Look Behind** | `C` | Right Stick Click (`R3`) |
| **Focus / Special** | `CapsLock` *(default; configurable as `focus` in `controls.ini`)* | Left + Right Stick Click (`LS+RS`) |
| **Phone / D-Pad** | `T` for phone, arrow keys for D-pad | D-Pad Up / Down / Left / Right |
| **Map** | `M` or `V` | View |
| **Pause** | `Esc` or `P` | Menu |
| **Palmline Settings Menu** ([f1-menu.md](f1-menu.md)) | **`F1`** | `View` + `Menu` |
| **Palmline Performance Overlay** | **`F9`** | — |
| **Benchmark** (start, or end without a result) | **`Shift + F9`** | — |
| **Borderless Window Toggle** | **`Alt + Enter`** | — |
| *(reserved for the F2 menu and the hotkey slots)* | `F2`, `Alt + Num1` … `Alt + Num9` | `RB` + `D-pad Left` (F2) |
| **Mod menu by Raxu** (built in, on by default; [modding.md](modding.md#the-built-in-mod-menu-by-raxu)) | **`F2`**; `F4` acts on its prompt, `F4` + `1`/`2`/`3` its presets, `Ctrl` + `1`…`9` its row keys | `RB` + `D-pad Left` |
| **Car radio** (your own songs as stations, [radio.md](radio.md)): next station, then off | **`.`** (`PALMLINE_RADIO_KEY`, or `F1` > Mods > Mod settings) | — |
| **Achievements list** ([achievements.md](achievements.md)): open and close; the game gets no input and stands still while it is open | **`F10`** (or another in `F1` > Mods > Mod settings) | `RB` + `D-pad Up` (or `RB` + `D-pad Right`, `LB` + `RB` + `D-pad Down`, off) |

`F1` is the settings menu's only key; `F10` opens the achievements list (another key can be picked for it, and the list can be turned off on `F1` > Mods). `F1` and `F2` (the trainer's F2 menu; the hotkey slots are `Alt + Num1` to `Alt + Num9`, bound in `F1` → Mod hotkeys) are kept for Palmline: the menu refuses them as a binding, and a binding of either in `controls.ini` does not work (the log says so at the start).

### Controls profiles
`F1` → Controls starts with a **Controls profile** row. **Classic PC** is the default above and uses the game's **Default** controller scheme. **Modern PC** is the previous built-in layout. Picking a preset replaces the bindings and keeps the mouse options. Editing a binding saves the layout as **Custom**.

Use `profile = classic`, `profile = modern` or `profile = custom` in `controls.ini`. A file with an older or unknown profile name is recognised by its layout: the Classic PC layout loads as Classic PC, anything else as Custom. Existing Classic PC preset files pick up the inventory and puzzle shortcuts automatically. Edited layouts retain their bindings. Some INI names predate the game's Default layout. For example, `sprint` sends Xbox A, `crouch` sends L3, and `reload` sends Xbox B. The table above lists what those buttons do in the game.

### Sharing `F1` settings (export / import)
`F1` → Picture → **Export settings** writes every `F1` setting to `palmline-settings-export.ini` beside `settings.ini` and shows it in Explorer; **Import settings** (same tab; `F1` → Display → Menu in the new look) reads such a file chosen in the Windows file dialog and applies it through the menu's own save. The file has `[palmline-settings]` (`format`, `version = 1`), `[settings]` (the `settings.ini` options), `[menu]` (the menu's own options and start options) and `[controls]` (profile, mouse options, keyboard driving and, for a Custom profile, every binding). Unknown keys are ignored; invalid values are skipped, and the result line says how many were applied, skipped and ignored and whether some wait for the next start. Never exported or imported: folders and paths (`pipeline_cache_dir`, anything `*_dir` / path / DLL / device-like), and the memory budgets (`stream_budget`, `card_budget`), which depend on the machine. An option fixed by an environment variable or the command line is skipped.

### Vehicle Controls
- **Keyboard driving** (on by default in Classic PC, configurable with `keyboard_driving` in `controls.ini`). At the wheel, `W` / `S` are gas / brake, `A` / `D` steer, `Space` is the handbrake, and `Shift` / `Ctrl` lean.
- **Putting the phone away at the wheel** (`wheel_phone_back`, on by default). The phone's back / put-away prompt is **B**, which Classic PC shows as `Ctrl`, but at the wheel `Ctrl` leans. After you press the phone key (`T` / `Up`) at the wheel, a lean key bound to B (Classic PC: `Ctrl`) sends B instead of leaning until 8 seconds pass without phone input (arrow keys, `Enter`, `Backspace`, `Ctrl`) or you leave the driver's seat; after a back press it stays B for 2 more seconds, for a nested phone screen. `Backspace` always works too. Nothing of the game is read: the phone is guessed open from your keys. Set `wheel_phone_back = 0` to keep `Ctrl` a lean key.
- **Vehicle camera auto-center** (`vehicle_auto_center`, or `PALMLINE_VEHICLE_AUTO_CENTER`): `auto` by default, which holds the camera free for 1.5 s after you move the mouse and then centres it smoothly (with a pad alone it centres as the game does); `1` is the game's own behaviour, `0` keeps the camera where you left it. F8 cycles auto, off, on in the game.

- **Horn / radio / headlights** (Classic PC binds `G`, `Q` and `H`). With keyboard driving enabled, these keys sound the horn, open the radio / vehicle menu, and toggle headlights.

- **Pilot-seat flight keys** (Classic PC, configurable with the flight bindings in `controls.ini`). Hold `W` to accelerate or climb in a helicopter and `S` to brake or descend. `A` / `D` work the rudder. To take off in a plane, build speed with `W` and keep it held while pulling the nose up with `Num5` or `K`. `Num8` / `I` lower the nose. `Num4` / `J` and `Num6` / `L` roll left and right. `Num+` / `Num-` are alternate throttle keys and `Num7` / `Num9` are alternate rudder keys. `Space` / `Num0` fire and `G` toggles the landing gear. Turn NumLock on to use the numpad. Mouse buttons keep their trigger inputs unless a flight binding claims them. Set `flight_mouse = 1` (or `PALMLINE_FLIGHT_MOUSE=1`) to control pitch and roll with the mouse in the pilot seat.

These need build 1.0.2.1 (checked at start) and change nothing when left off.

### Puzzle drag (hot-wiring, lockpicking, swipe / drag / turn minigames)
With the direct mouse camera (the default) the mouse turns the camera itself, not the right stick, so a puzzle that reads the right stick (hot-wiring a car, for one) does not see the mouse. Hold the **drag key** and the mouse moves the stick instead: move it in the indicated direction, keep the mouse still to hold the angle, or trace a circle to turn the stick. Release the key to center it. The camera pauses during a drag.

| Profile | Right stick (`right_stick_drag`) | Left stick (`left_stick_drag`) |
|---|---|---|
| Classic PC (the default profile) | `R` or `Mouse5` | `Mouse4` |
| Modern PC, and any file without the line | `T` or `Mouse5` | `Mouse4` |

`T` is for a mouse without side buttons: no other action has it by default, so holding it does nothing else. With the drags on the side buttons, `Mouse4` and `Mouse5` no longer open the weapon wheel or take cover (`Tab` and `Q` still do); set the drag lines to other keys, or to `none`, to give them back. Without a drag line, a default key or button that your file binds to another action stays that action's (`focus = Mouse4` leaves the left drag without a key). Both drag bindings are editable in F1 or with `left_stick_drag` and `right_stick_drag`. `stick_drag_range` (default 400 mouse counts) sets how far you move the mouse to reach the edge of the stick's range.

With key-cap prompts, the prompts of the right stick's directions show a **Mouse** key cap instead of the stick picture (the mouse is the right stick, for the camera and with the drag). `PALMLINE_PUZZLE_PROMPT=all` also gives the stick's press (`R3`) the Mouse cap, for a puzzle whose prompt is that icon (the look-behind prompt then shows it too); `off` keeps the stick pictures. If a hot-wire prompt shows `C` (look behind's key) rather than Mouse, its icon is the press: use `all`. PlayStation and Xbox prompts are unchanged.

**Automatic drag (experimental, off by default).** `puzzle_auto` in `controls.ini`, or `PALMLINE_PUZZLE_AUTO` (the file's line wins), lets the right-stick drag engage with no key held while a stick puzzle is detected:

- `off` (the default): only the drag keys.
- `hud`: while one of the puzzle's HUD components is shown. None is known yet, so for now this does nothing; once the probe below has named one, it goes into the list in `mousehook.rs` (`PUZZLE_HUD`).
- `on` (`1`): as `hud`, and also while all of these hold: the player sits at a vehicle's wheel, a camera other than the gameplay and cinematic cameras is shown (`non_gameplay`), and the title has not asked for the look camera for more than 100 ms. This guess is not confirmed in game; it stays off by default until the probe has shown the signal. It never engages with the weapon / radio wheel open, on the map or without the mouse captured. The log says `stick puzzle: automatic drag on` / `off` each time it changes.

**The probe (`PALMLINE_PUZZLE_PROBE=1`).** It changes no input. It writes `puzzle-probe.log` in the folder `PALMLINE_DATA_DIR` names (the launchers set it beside `palmline.exe`; without it the probe writes nothing and says so in the log), from the 8 ms input poll while mouse and keyboard are on; the HUD components and the look camera's asks are read only with the direct mouse camera (the default). A line every 250 ms and at each change, with: `look_pull_age_ms` (since the title last asked for the look camera; `no_hook` without the direct camera, `never` before the first ask), `seat`, `director` (`gameplay`, `cinematic_1470`, `cinematic_1478`, `non_gameplay`, `inactive`), `drag` (`-`, `left`, `right`, `right(auto)`), `puzzle` (the detector's answer), `rs` (the right stick given to the title), and the HUD components shown, by hash (`hud`, with `hud_added` / `hud_removed` against the line before). To name the hot-wire's signal: with the probe on, hot-wire once holding the drag key (`Mouse5`), then once without, and compare the lines before, during and after: a HUD hash that appears only during the minigame, a director change, or `look_pull_age_ms` growing while it is on screen.

### Customizing Keybinds & Sensitivity (`controls.ini`)
`controls.ini` is **optional** (defaults work automatically without creating it). To customize bindings or sensitivity:
1. Copy [`docs/controls.example.ini`](controls.example.ini) into your main **`Palmline\`** folder and rename it to **`controls.ini`** (next to `options.ini`).
2. Edit any key or sensitivity value and restart the game.

### Remapping Controller Buttons (`[pad]` in `controls.ini`)
The `[pad]` section of the same file remaps the controller's buttons, on every controller Palmline reads (Xbox / XInput pads, and DualSense / DualShock 4 through SDL3 or native HID). Each line is `button you press = button the game sees`; Xbox and PlayStation names both work (`a`/`cross`, `b`/`circle`, `x`/`square`, `y`/`triangle`, `lb`/`l1`, `rb`/`r1`, `lt`/`l2`, `rt`/`r2`, `ls`/`l3`, `rs`/`r3`, `view`/`share`/`create`, `menu`/`options`/`start`, `dpad_up`, `dpad_down`, `dpad_left`, `dpad_right`). `none` makes a button do nothing; a comma list presses several. Buttons not named keep their place. `swap_sticks = 1`, `invert_left_y = 1` and `invert_right_y = 1` change the sticks. The section must come after the keyboard keys (anything below `[pad]` is the controller's). Lines Palmline does not understand are reported in the log and ignored. Palmline's own controller shortcuts (View + Menu or LB + RB + View for the F1 menu, and the menu's navigation) always use the buttons as printed on the pad. The game's on-screen button prompts (Xbox and PlayStation styles) show the button you press: with `cross = circle`, every prompt for Circle shows Cross. A game button that no button gives any more (only mapped away) keeps its own picture; one given by several shows the first in the order `a b x y lb rb lt rt ls rs view menu dpad_up dpad_down dpad_left dpad_right`. `swap_sticks` and the inverted axes move the stick pictures the same way. Key-cap prompts stay as they are.

```ini
[pad]
cross = circle
circle = cross
l2 = none
invert_right_y = 1
```

### Showing PC Key-Cap Button Prompts In-Game
With `PALMLINE_PROMPTS=auto` (the default) key caps are chosen at start when `PALMLINE_CONTROLS=mnk` is set or no controller is connected. To force them anyway (for example with a pad plugged in), set in `Palmline\bin\launch.ps1`:
```powershell
$env:PALMLINE_PROMPTS = 'keys'
```

---

## 2. PlayStation DualSense / DualSense Edge / DualShock 4

Enhanced `palmline.exe` includes **native HID support** over **both USB and Bluetooth** — no third-party remappers needed!

1. **Close DS4Windows and Steam completely** before launching! Both tools intercept or create virtual Xbox controllers that conflict with native HID polling.
2. Connect your DualSense or DualShock 4 via USB or Bluetooth and launch `series-s.cmd` or `series-x.cmd`.
3. **PlayStation Prompts** (`Cross`, `Circle`, `Square`, `Triangle`, `L1`–`R2`, `Touchpad`) activate **automatically** when `PALMLINE_PROMPTS=auto` detects a PlayStation controller.
4. **Full PS5 DualSense Features** activate **automatically** whenever a PlayStation pad is connected — including pads woken from sleep or plugged in **after** `palmline` starts (build `1.0.2.1`; Xbox controllers keep stock Xbox rumble and trigger behavior while no PlayStation pad is connected, and `PALMLINE_PROMPTS=auto` is still chosen once at start):
   - **Adaptive Triggers** (`PALMLINE_DS_TRIGGERS=1`, default auto): byte-accurate PS5 trigger effects (`Weapon`, `Feedback`, `MultiFeedback`, `Slope`, `Vibration`, `MultiVibration`) on L2 & R2 over USB and Bluetooth. Active triggers are automatically released (`0x05`) and rumble motors stopped when the game exits so triggers do not stay stiff.
   - **R2 Vehicle Throttle Notch** & **PS5 Rumble Curve**: authentic PS5 70% R2 car throttle bump and PS5 dual-motor rumble split.
   - **Dynamic Light Bar**: follows the title's live PS5 light bar effects (e.g. flashing red/blue police lights) unless overridden via `PALMLINE_DS_LIGHTBAR`.
   - **USB Audio Haptics (`PadHaptics`)** (`PALMLINE_DS_HAPTICS=1`, default auto): streams the title's `PadHaptics` submix to channels 3–4 (the actuators) of the 4-channel USB DualSense audio endpoint when connected over USB. Channels 1–2 are zeroed, so the **DualSense built-in speaker stays silent**.
   - **Capacitive Touchpad** (`PALMLINE_DS_TOUCHPAD`, default `auto`/`on`, USB and Bluetooth): on the world map (build `1.0.2.1`), **1-finger drag** pans the map and **2-finger pinch** zooms smoothly around the center reticle; during gameplay, deliberate **4-direction 1-finger swipes** emit D-pad taps (up/down/left/right) with deadzone and duration filtering to ignore accidental thumb brushes. Set `PALMLINE_DS_TOUCHPAD=map` for map pan/pinch only, `split` to also split right-half clicks to `Menu` (left half stays `View`), or `0`/`off` to disable capacitive gestures (physical click stays `View`).
   - **Not with `SDL3.dll`:** the trigger effects and the light bar are sent by palmline's own HID reader, which only runs while pads are read through XInput. If `SDL3.dll` is in `Palmline\bin\` (or in the folder `PALMLINE_SDL_PATH` names) and starts, SDL becomes the pad source and reads the gamepads it recognizes, a DualSense included, and palmline's HID reader is not started, so the triggers and light bar get nothing from the game. `play.log` tells which path is active: `host pads: from SDL <version> (<path>)` means SDL, while `PlayStation pad connected` and `PlayStation pad active: ...` mean the HID reader. To get them, remove or rename `SDL3.dll`, or point `$env:PALMLINE_SDL_PATH` in `launch.ps1` at an empty folder. See #1083 for reading PlayStation pads over HID even with SDL present.
5. **Optional Customization** (live in **`F1 → Controls → Pad`**, or via `Palmline\bin\launch.ps1`):
   - **DualSense trigger intensity** (`PALMLINE_DS_TRIGGER_STRENGTH`): scale adaptive trigger strength live between `Strong` (default), `Medium`, `Weak`, or `Off`
   - **DualSense light bar** (`PALMLINE_DS_LIGHTBAR`): switch live between `Dynamic (game)`, `Off`, `Blue`, `Red`, `Amber`, `Magenta`, `White` (or set any `#RRGGBB` hex color in env)
   - **DualSense USB haptics & gain** (`PALMLINE_DS_HAPTICS`, `PALMLINE_HAPTICS_GAIN_DB`): toggle USB actuator haptics and adjust gain (`0` to `+14 dB`, default `+8 dB`) live in `F1 → Controls`
   - `$env:PALMLINE_DS_TRIGGER_RUMBLE = 'wall'` (use rigid wall instead of 28–80 Hz vibration for scalar trigger rumble fallback)
   - `$env:PALMLINE_PROMPTS = 'xbox'` (if you prefer Xbox ABXY icons on a PlayStation pad)

---

## 3. Other Controllers via SDL3 (Switch Pro, 8BitDo, Generic Bluetooth/USB Pads)

Without extra files, `palmline.exe` reads pads through **XInput**, which only sees Xbox controllers (and pads that pretend to be one). A Nintendo Switch Pro Controller, 8BitDo pads in Switch/Android mode, or a generic Bluetooth gamepad can work everywhere else in Windows and still do nothing in the game.

`palmline.exe` can read those through **SDL3**'s gamepad API. It loads `SDL3.dll` at startup if the file is there; the package does not ship it.

1. Download the official Windows build from the [SDL releases](https://github.com/libsdl-org/SDL/releases): `SDL3-<version>-win32-x64.zip` (larp is built against SDL 3.4's headers; take a 3.4.x or newer release).
2. Extract **`SDL3.dll`** only, into **`Palmline\bin\`** (next to `palmline.exe`). To keep it somewhere else, set `$env:PALMLINE_SDL_PATH` in `Palmline\bin\launch.ps1` to that folder.
3. Start the game as usual. `Palmline\logs\play.log` says which reader is in use:
   - without the DLL: `host pads: from XInput, which sees no DualShock 4 or DualSense: SDL3.dll not loaded from …`
   - with it, when a pad connects: `host pads: connected: <pad name>`
4. As with the DualSense, close Steam (Steam Input) and remappers such as DS4Windows / BetterJoy, so the pad isn't seen twice.

Notes:
- **Button prompts are chosen once at start.** If the pad is connected after the game has picked its prompts, `PALMLINE_PROMPTS=auto` can show keyboard key caps. Force the style you want in `launch.ps1`: `$env:PALMLINE_PROMPTS = 'xbox'`. Also make sure `PALMLINE_CONTROLS` is not `mnk`.
- **Input starts once pipeline compilation reaches 100 %**, the same as for any pad.
- **A DualSense read by SDL gets no adaptive triggers or light bar effects** (see section 2). Leave `SDL3.dll` out if you only play with a PlayStation pad.

### Nintendo Layout: Buttons by Printed Letter Instead of Position

SDL reports face buttons **by position**: the bottom button is Xbox **A**, which on a Nintendo pad is printed **B**. So when the game shows "A", you press the button labelled B (and X/Y are swapped the same way). The shoulders, triggers, `+`/`−` and stick clicks already line up (L/R = LB/RB, ZL/ZR = LT/RT, `+` = Menu, `−` = View).

To have the printed letters match the on-screen Xbox letters instead, give SDL a mapping with A↔B and X↔Y swapped. SDL reads `SDL_GAMECONTROLLERCONFIG` from the environment when it starts, and `launch.ps1` only clears `PALMLINE_*` variables, so add this line to `Palmline\bin\launch.ps1` next to the other `$env:` lines. It covers the **Nintendo Switch Pro Controller** over Bluetooth (`0500…`) and USB (`0300…`):

```powershell
$env:SDL_GAMECONTROLLERCONFIG = "0500b7e67e0500000920000000006803,Nintendo Switch Pro Controller,a:b1,b:b0,back:b4,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b5,leftshoulder:b9,leftstick:b7,lefttrigger:a4,leftx:a0,lefty:a1,rightshoulder:b10,rightstick:b8,righttrigger:a5,rightx:a2,righty:a3,start:b6,x:b3,y:b2,misc1:b11,`n0300b7e67e0500000920000000006803,Nintendo Switch Pro Controller,a:b1,b:b0,back:b4,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b5,leftshoulder:b9,leftstick:b7,lefttrigger:a4,leftx:a0,lefty:a1,rightshoulder:b10,rightstick:b8,righttrigger:a5,rightx:a2,righty:a3,start:b6,x:b3,y:b2,misc1:b11,"
```

- The mapping is SDL's own default for this pad with only `a`/`b` and `x`/`y` exchanged; `` `n `` separates the two lines.
- Other pads have their own GUID (the first field). Take that pad's default SDL mapping and swap the same four entries.
- Remove the line to go back to positional buttons. It is read only at startup.
- Updating palmline replaces `launch.ps1`, so add the line again after an update.

---

## 4. Native `mods\` Loader & Trainers (WorldSmith / Kerosene)

Enhanced `palmline.exe` loads `.dll` and `.asi` mods natively at startup — no `xinput1_4.dll` proxy needed:

1. Create a **`mods`** folder inside your `Palmline\` folder (`Palmline\mods\`).
2. Drop your trainer `.dll` or `.asi` (e.g., `worldsmith.dll`) into `Palmline\mods\`.
   - **ViceHook plugins:** a mods folder with `ViceHook.dll` in it is a ViceHook plugin folder. ViceHook loads **every** `.asi` beside it itself (its plugins, such as ViceMenu or Kerosene), from a copy in `%TEMP%` so that Insert can reload them. ViceHook hooks `GetModuleFileName` so that each copy still reports its path in the mods folder, and a plugin finds the files beside its `.asi` there. If that hook cannot be enabled, ViceHook loads the plugins in place instead. So once ViceHook has loaded, palmline leaves those `.asi` files to it instead of loading them a second time. If `ViceHook.dll` fails to load, palmline loads them itself, as without ViceHook. To have a standalone `.asi` trainer loaded by palmline alone, put it in another mods folder, such as `%LOCALAPPDATA%\palmline\mods`.
3. Set `$env:PALMLINE_NO_MODS = '1'` if you want to temporarily boot with all mods disabled.
