# The F1 menu (Palmline's settings in the game)

`F1` opens Palmline's settings menu over the running game, and `F1` or `Esc` closes it. On a
controller, `View` + `Menu` (or `LB` + `RB` + `View`) opens it. It holds the same settings as the
launcher's PLAY tab: the picture, upscaling and frame generation, how the game starts, the display,
the controls and the advanced options. After them come the Mods tabs, where the mods are managed
(see below). `F10` opens the achievements list ([achievements.md](achievements.md)), not the
settings.

## The pause

While the menu is open the game is asked to stand still; the `F2` mod menu never pauses it. At the
first in-game tick after the menu opens, on the game's update thread, Palmline calls the game's
script command `SET_TIME_SCALE` with `0.0`, and with `1.0` at the first tick after it closes,
whichever way it closes (`F1`, `Esc`, `B`, `View` + `Menu`, a click). The input never calls the
game: it only opens and closes the menu, and a menu opened and closed between two ticks calls
nothing. Only where the command is verified against the game's bytes (build 1.0.2.1); elsewhere
the log says so once and the menu does not pause.

The game is not left standing: the scale also goes back to `1.0` when the game is being ended
(its window closed, **Save & close game**, **Save & restart now**), when the player's ped is gone,
and when no in-game tick came for 2 s (the game's own menu or a loading screen). After those two
the menu pauses again only once it is closed and opened again. Without a player's ped (the start
menu) it does not pause. A crash or an exit ends the game, and its time scale with it. If the
game's own scripts had a time scale of their own when the menu opened (a slow motion), it comes
back at `1.0`.

**Pause in this menu** (Display → Menu, `PALMLINE_MENU_PAUSE`) turns it off and on; a change is
taken at the next tick. Whether the world, the clock, sound and the game's interface stop under it
is to be checked in game: `PALMLINE_MOD_TICK=1` logs the clock and the player's position each
second with how far the player moved and the pause's state.

**No nudity** (Display → Content, `PALMLINE_NO_NUDITY`, off by default) keeps the player's
character dressed as far as the `F2` trainer can: its rows that take clothes off are greyed, what
it took off is put back, and when a reading finds nothing worn at all for 3 s the last clothes read
on the player go back on. It does not reach other people, scenes, props or textures, and it cannot
tell which piece covers what (shoes alone count as dressed); see `docs/modding.md`, Palmline's
trainer. A change is taken at once. The built-in mod menu by Raxu follows it at once too: its rows
that take clothes off (yours, a piece, the bodyguards', nearby people's) refuse while it is on.

**Mod menu by Raxu (F2)** (Mods tab, under *Built into Palmline*, on by default; its variable, PALMLINE_RAXU_MENU, is in `docs/environment-variables.md`) is Palmline, the
in-game mod menu by Raxu, built into the package (see `docs/modding.md`, *The built-in mod menu by
Raxu*). While it runs, `F2` and the pad's RB + D-pad Left open it and the trainer's F2 menu stays
shut; turned off, from the next start, `F2` opens the trainer's menu again. The row's text holds
the menu's credits: Palmline by Raxu (https://github.com/Raxu14/palmline), based on worldsmith by
worldsmithh (https://github.com/worldsmithh/WorldSmithTrainerVI), and the ScriptHook VI NativeDB
(CC BY 4.0).

## Keys kept for Palmline

| Key | What it is for |
|---|---|
| `F1` | This menu. It always opens the menu, whatever `controls.ini` binds to it. |
| `F2` | The mod menu by Raxu while it runs (the default); else the F2 menu (the trainer's pages). |
| `Alt + Num1` … `Alt + Num9` | The hotkey slots, bound in Mod hotkeys (plain `Num1` … `Num9` stay free). |

None of these can be bound in the menu's Controls category: the key capture refuses them with a
note. A binding of `F1` or `F2` written into `controls.ini` by hand does not work; the log says so
at the start. No preset and no default binds them.

## The look

The menu has two looks, chosen by the **Menu look** row (Display → Menu) or the start switch
`PALMLINE_MENU_LOOK`; a change is painted at once, and the F2 menu follows it.

**Game** (the default), laid out as the game's own settings menu: an opaque plum gradient over the
whole picture, lightest at the top right, with dark palms in the lower right (drawn by the menu from
shapes; no picture of the game is used). The menu's name ("SETTINGS") is at the top left in
large capitals, the categories are tabs under it, each in a thin leaning frame and the one shown
white, with the keys that turn them at both ends (`Q` / `E`, `LB` / `RB` on a controller). The rows
of the category are on the left under their sections' headings, the one picked on a white band
fading to the right, its value, `n / m` and `‹ ›` at its right; a thin scroll bar is beside them
and the row's place ("1 / 9") under them. The detail of the row picked is on the right: its name
centred over a thin pink line, what it does, when a change takes effect, and the values to choose
from with round marks, the one chosen pink. At the foot, right-aligned, each hint says what it
does and then shows its key in a white box ("CLOSE `Esc`"); there are no buttons, their actions
are hints with keys of their own (see below). Titles, tabs, headings and the foot are in narrow
capitals (Bahnschrift SemiBold Condensed, which comes with Windows 10 and 11; without it the menu
takes Arial Narrow or another narrow face the system has), the rest in Bahnschrift at its normal
width (else Segoe UI). No font of the game is read. The game look is opaque: the "see-through"
row is the launcher look's. While the menu (or the F2 mod menu) is open, the performance panel is
hidden; it comes back when the menu closes, if it was on.

Everything else Palmline shows over the game is in the game look too, whichever skin the menu
has: the cards in the bottom left corner (the benchmark's count, run and result, `Shift+F9`; the
pipelines' progress; the car radio's station and song: the plum card with a pink edge, a line in
pink capitals saying what it is, a large title, its lines and a thin pink bar) and the
achievement notice. Only the `F9` performance panel keeps its own look.

**Launcher**, the earlier look: a panel in the launcher's colours, in Segoe UI, in the middle of the
dimmed game:

- the title on the left of the top line, "F1 or Esc closes" on its right;
- the categories in a column on the left;
- the list of the category in the middle: each row with its name and value, `n/m` (which of how
  many values), `‹ ›` to step through them, and a scroll bar;
- a detail panel on the right: the row's name, what it does, when a change takes effect
  ("applies now", "applies at the next start", "applies at the next start from the launcher") and
  the value now in use;
- the buttons along the bottom: **Close**, **Save for next start**, **Save & restart now** (only
  where a restart is safe, see below) and **Save & close game**;
- the foot line: "* = changed: applies at the next start, unless live" on the left, Palmline's
  version on the right.

A row that cannot be used on this PC (DLSS without an NVIDIA card, frame generation without an
upscaler, the stand-in light with ray tracing on, …) is greyed out and says why. An option that
waits for the next start says why in its detail ("Takes effect at the next start (the hook is
placed once, before the game starts)"), a start switch names the file it is kept in
(`palmline-start.ini`), and a key binding's default is the one of the controls profile chosen.
Over the foot, on the right, the menu shows the play time of this session and of all sessions
beside Palmline's version.

There is one look: the classic text panel of earlier builds (larp's old F10 page) is gone, and so
is the choice between it and this look. A `style = classic` left in `menu_style.ini`, or a
`style` line in an imported settings file, is ignored. Where the look cannot be painted at all
(no settings read), the menu closes again at once and the log says so once, so that no menu
nobody sees holds the game.

### Keyboard and controller

| | Keyboard | Controller |
|---|---|---|
| Row | `↑` `↓` | D-pad up / down |
| Value | `←` `→` | D-pad left / right |
| List of values | `Enter` (then `↑` `↓`, `Enter` takes, `Esc` back) | `A` (then D-pad, `A` takes, `B` back) |
| Category | `Q` / `E` | `LB` / `RB` |
| Back to the default | `Space` | `X` |
| Category back to defaults | `F` (asks first) | `Y` (asks first) |
| Save & restart now | `R` (press twice) | left stick pressed (twice) |
| Save & close game | `X` (press twice) | right stick pressed (twice) |
| Buttons (launcher look) | `↓` past the last row, `↑` past the first; `←` `→` along them | the same with the D-pad |
| Close (save for next start) | `F1`, `Esc` | `B`, or `View` + `Menu` |

**Save & restart now** and **Save & close game** act on the second press. In the game look `↑` and `↓` go round the list (it has no buttons), and the foot shows
these keys.

### Mouse

While the menu is open the mouse is let go (the cursor shows); when it closes, the game takes it
back as before. Clicks and the wheel never reach the game while the menu is open.

| | Mouse |
|---|---|
| Mark | the category, row, arrow or button under the pointer is marked; the detail shows the row under it |
| Category | click it |
| Row | click it (a second click does what `Enter` does; a key binding on the Controls page starts listening at the first) |
| Value | click `‹` or `›` |
| Buttons | click them (restart and close game: click twice); in the game look, click a hint at the foot: it does what its key does |
| Scroll | the wheel, or drag the scroll bar (a click on its track jumps there) |
| List of values | the wheel moves, a click on the row takes, a click elsewhere leaves it |
| Back / close | right click, or a click outside the panel (as `Esc`; the game look has no outside) |

The menu finds what is under the pointer by the same layout numbers it is drawn by, through the
window's stretch and the output's size, so it works at any resolution, window size and render
scale.

## Categories

| Category | What is in it |
|---|---|
| Picture | output size, frame rate, the upscaler and its render scale (one row each, below), image and blur options |
| Upscaling & Frame Generation | upscaler sharpening, DLSS Ray Reconstruction, DLSS preset, frame generation and its generator, Reflex, the DLSS folder |
| Start | console, ray tracing, stand-in light, graphics card, safe mode, skip intro, skip prologue |
| Display | largest window, panels (performance panel), language, menu (its look, its pause), content |
| Controls | profile, mouse, camera, keys and controller, written to the controls file |
| Memory | the shader heap: shown, and only the way back to the driver's default 512 MiB (`nv-profile --remove` as Administrator) when a profile set another size; never raised |
| Advanced | the untested options |
| Mods | Palmline's own features that work like mods (car radio, achievements, GPS route, trainer, mod menu by Raxu), each with its switch; then every mod found, turned on or off for the next start; a quarantined mod let load again |
| Mod hotkeys | the nine hotkey slots: the action each runs and its key (`hotkeys.toml`) |
| Mod settings | the GPS line's settings, the car radio's (folder, volume, DJ, key, game radio) and the achievements' (notice, its place, chime, volume, list key and controller buttons, the game's count), then the settings the mods that load declare, written at once |

The three Mods tabs are the mod menu's management pages. They work as the other tabs: `Q` / `E`
turn the tabs, `Esc` closes, the arrows, `Enter` and `Space` act on the row, and the mouse picks,
clicks and scrolls. While Mod hotkeys waits for a key to bind, the menu takes no other input. They
are not there when `PALMLINE_MOD_MENU=0`. What each row does is in
`docs/modding.md`, section 6.

### Palmline's own features on the Mods tab

The Mods tab lists these first, under *Built into Palmline*, then the mods found. `Enter` or the
arrows switch one; a switch that waits for the next start is marked `*`. A feature whose variable
is set by hand or by the launcher shows that variable and is not changed here (the variable goes
first, as with F1's start options).

| Row | Switched | Kept in | Variable that goes first | Off means |
|---|---|---|---|---|
| Car radio | at once | `radio = 0` in `menu_style.ini` | PALMLINE_RADIO | its threads end, no sound, nothing shown, `.` goes back to the game; on again reads the radio folder anew |
| Achievements | at once | `achievements = 0` in `menu_style.ini` | — | no notice, no chime, no list, `F10` goes back to the game; the progress is still kept ([achievements.md](achievements.md)) |
| Palmline Social | at once | `social = 0` in `menu_style.ini` | — | nothing connects to the launcher, no notices, `F11` goes back to the game ([multiplayer.md](multiplayer.md), *Palmline Social in the game*) |
| GPS route on the road | at once | `gps_line` in `settings.ini` | PALMLINE_GPS_LINE | the route is not read and not drawn; on again brings back the mode it had (always, at turns) |
| Trainer (F2) | at once | `trainer = 0` in `menu_style.ini` | — | `F2` opens nothing and the hotkey slots' `palmline:` actions do not run |
| Mod menu by Raxu (F2) | at the next start | `raxu_menu = 0` in `menu_style.ini` | PALMLINE_RAXU_MENU | not loaded; `F2` opens the trainer's pages again |

The SDK mods (flying cars, the lightbar, open interiors, the dashboard, and any other) are rows of the same tab
and are switched for the next start, as before. The car radio's settings are on Mod settings,
under *Car radio*: the radio folder and how many stations it has (shown only), the volume (0 to
100 by 5), a DJ or jingle never or after every 1 to 10 songs, the key for the next station (keys
the game's keyboard controls use are not offered), and whether it plays only while the game's
radio is off or always (then it replaces the game's radio, which is switched off meanwhile). Each applies at once, also while a song plays, and is kept in
`menu_style.ini` (`radio_volume`, `radio_dj_every`, `radio_key`, `radio_game_radio`); a
PALMLINE_RADIO_* variable goes first, and its row then shows its value and that variable.
The achievements' settings are on Mod settings under *Achievements*: the progress and where it
is kept (shown only), the notice (card, minimal, off) and its place (a corner, or the middle of
the top or the bottom), the chime and its volume, the list's key (`F10` unless another is
picked) and its controller buttons (RB + D-pad Up unless others are picked), and how many
achievements the game has (55). Each applies at once and is kept in `menu_style.ini`
(`achievements_*`); see [achievements.md](achievements.md).
Palmline Social's are under *Palmline Social*: whether the launcher's Social is reached (shown
only), the notices (on, off), the overlay's key (`F11` unless another is picked; keys of the
game's keyboard controls, the car radio and the achievements list are not offered) and its
controller buttons (RB + D-pad Down, LB + RB + D-pad Up, off). Each applies at once and is kept in
`menu_style.ini` (`social_toasts`, `social_key`, `social_pad`). The achievements list's key and
Social's key are counted as taken on the Mod hotkeys tab: a slot bound to either is warned about.

### Upscaling and frame generation

Off by default, everywhere: without a choice the game keeps its own upscaler, even when the
`fsr\` or `dlss\` DLLs are present. Only a choice (here, in the launcher, in `settings.ini` or
by variable) turns one on.

| | Cards |
|---|---|
| DLSS, DLSS frame generation, Reflex | NVIDIA only |
| FSR, FSR frame generation, DittoSR, MVFG | every card (NVIDIA, AMD, Intel) |
| XeSS | not in this build; not offered |

Frame generation needs an upscaler: without DLSS, FSR or DittoSR chosen its rows are greyed out
("only with an upscaler").

**Ray Reconstruction** (Upscaling > Upscaler, below the sharpening; `ray_reconstruction` in
`settings.ini`, off by default, no variable) lets DLSS denoise the ray-traced light while it
upscales. It applies at once and needs an NVIDIA RTX card, DLSS as the upscaler and
`nvngx_dlssd.dll` in the `dlss` folder; the row's status line says which of these is missing, or
that it waits for a frame it can use. Without them, or after repeated failures (turn it off and
on to try again), DLSS upscales as it does without it.

The row is marked experimental: the game's own denoising still runs before it, so it costs frames
and can smear fine detail. A release build logs a line a minute while it is asked for (`ray
reconstruction: N frames with it, without it: ...`), so a log report says whether it ran at all.

**Ray Reconstruction: raw reflections** (the row below it; `ray_reconstruction_raw` in
`settings.ini`, off by default, no variable) hands Ray Reconstruction the game's reflections as
they were traced instead of after the game's spatial filter of them, together with how far each
reflection ray went (`DLSSD.SpecularHitDistance`). It does something only while Ray
Reconstruction runs; the game's temporal resolves of the reflections and the blur after them
stay as they are. Where a view or format is not as expected, or Ray Reconstruction has not
evaluated a frame lately (a menu, a fall back to the normal upscaler), the game's filter stays.
The minute line then also counts the passes (`raw reflections: N passes after the filter, ...`).

### One upscaler row, one render scale row

Picture > Render size has one **Upscaler** row and one **Render scale** row below it.

| Upscaler | Offered | Render scale row | Kept as |
|---|---|---|---|
| Game (its own, TAA) | always (the default) | `scaling_mode` of `settings.ini`: 1/1 .. 29/30; its default is the launcher's render scale (`PALMLINE_RENDER_SCALE`, named in the value) or the game's 2/3 | `PALMLINE_UPSCALER` not set (or `off` where `settings.ini` has another), `PALMLINE_TITLE_UPSCALER` not set (`6` as Series S) |
| Game (FidelityFX) | always | greyed: FidelityFX renders at a size of its own (2/3 of the output as Series S, the whole output as Series X) | `PALMLINE_TITLE_UPSCALER = 7` |
| DLSS, FSR, XeSS, DittoSR | each where it can run in this run; all of them, for the next start, in a run started with `PALMLINE_UPSCALER=off` (nothing is readied then) | the upscaler mode, `PALMLINE_UPSCALER_SCALE`: native .. ultra performance | `PALMLINE_UPSCALER = dlss` (`fsr`, `xess`, `dittosr`), `PALMLINE_TITLE_UPSCALER` taken out |

The row writes the same two switches the launcher writes, so either reads the other's choice, and
files written before load as they did: `PALMLINE_UPSCALER` (or, unset, `upscaler` of
`settings.ini`) names one of Palmline's, else `PALMLINE_TITLE_UPSCALER = 7` is the game's
FidelityFX, else the game's TAA. An upscaler that cannot run here is not offered, but the one
chosen is always shown. A change between the game's two takes effect at the next start; to or
from one of Palmline's at once where the game's frame reset is hooked (else at the next start).

A change between the game's TAA and one of Palmline's carries the render scale over to the
nearest the other row offers (3/4 becomes ultra quality, balanced becomes 1/2, quality and 2/3
are the same size and nothing is written), so the picture's size does not jump; the note says
what was carried. `PALMLINE_TITLE_UPSCALER` and `PALMLINE_RENDER_SCALE` have no row of their
own.

The game's own pause menu has no upscaler or render scale choice: its Graphics page was not
shipped on console (its texts are in none of the game's text databases). What it does show for
graphics is a graphics-mode slider (quality, performance, 4K quality), sharpness, motion blur
strength, HDR and brightness.

## The start switches

These are the launcher's start switches, by the variables the runtime reads. The menu writes a
change to `palmline-start.ini` at once.

| Variable | Takes effect |
|---|---|
| `PALMLINE_RESOLUTION` | as its `settings.ini` option (now where the option can be) |
| `PALMLINE_FRAME_RATE` | as its option |
| `PALMLINE_RENDER_SCALE` | next start; no row of its own (the default of the Render scale row with the game's TAA) |
| `PALMLINE_TITLE_UPSCALER` | next start; written by the Upscaler row |
| `PALMLINE_UPSCALER` | as its option; the Upscaler row |
| `PALMLINE_UPSCALER_SCALE` | as its option; the Render scale row with DLSS, FSR, XeSS or DittoSR |
| `PALMLINE_DLSS_PRESET` | next start (NVIDIA only) |
| `PALMLINE_FRAME_GENERATION` | as its option (only with an upscaler) |
| `PALMLINE_FRAME_GENERATOR` | as its option (only with an upscaler) |
| `PALMLINE_REFLEX` | as its option (NVIDIA only) |
| `PALMLINE_DLSS_PATH` | shown only; the launcher's DLSS search sets it |
| `PALMLINE_XESS_PATH` | shown only; the launcher's XeSS search sets it |
| `PALMLINE_CONSOLE` | the launcher's next start (it passes `--console`) |
| `PALMLINE_BVH_BUILDER` | next start |
| `PALMLINE_AMBIENT` | next start (only with ray tracing off) |
| `PALMLINE_AMBIENT_AIR` | next start (only with ray tracing off) |
| `PALMLINE_D3D12_ADAPTER` | next start (the cards come from the launcher's `[choices]`) |
| `PALMLINE_SAFE` | next start |
| `PALMLINE_SKIP_INTRO` | next start |
| `PALMLINE_SKIP_PROLOGUE` | the launcher's next start (it puts the save in place) |
| `PALMLINE_WINDOW_MAX` | next start |
| `PALMLINE_PERF_OVERLAY` | now |
| `PALMLINE_MENU_LOOK` | now (the menus' look: `game`, the default, or `launcher`) |
| `PALMLINE_MENU_PAUSE` | now, at the next in-game tick (whether this menu pauses the game: on, the default, or `0`) |
| `PALMLINE_NO_NUDITY` | now (whether the `F2` trainer keeps the player dressed: off, the default, or `1`) |

`PALMLINE_CONSOLE` and `PALMLINE_SKIP_PROLOGUE` are the launcher's alone: the runtime never takes
them from the file or the environment. The menu changes them in the file for the launcher; the
console is also kept in Palmline's own menu file, for starts without the launcher.

"Default" on a row takes the key out of `[switches]` (and marks it under `[changed]`), so the
runtime's own default applies.

## palmline-start.ini

The launcher writes the whole file before each start (`written_by = launcher`) and names it in
`PALMLINE_START_SETTINGS`. Without the variable (a start without the launcher) the file is
`palmline-start.ini` beside `settings.ini` (in the title's folder of the data folder,
`PALMLINE_DATA_DIR`).

```ini
[palmline-start]
format = palmline-start
version = 1
written_by = palmline
written_at = 2026-12-08T18:00:00Z

[switches]
PALMLINE_FRAME_RATE = 30
PALMLINE_UPSCALER = fsr

[changed]
PALMLINE_UPSCALER = 1

[choices]
PALMLINE_D3D12_ADAPTER = first card | second card
```

- A change in the menu writes its value under `[switches]`, its key under `[changed]` and
  `written_by = palmline`. The launcher reads that after the game has ended.
- Every write is atomic: a temporary file in the same folder, renamed over the old one. Keys,
  sections and comments the runtime does not know are kept.
- At the start each switch of `[switches]` becomes the variable of that name, in this order of
  precedence: a variable set by hand wins over the file, the file over the default. One log line
  (`start settings …`) names the file, how many switches came from it and which variables won
  against it.

The Controls category writes the controls file: `controls.ini` in the Palmline folder, or the file
`PALMLINE_CONTROLS_INI` names.

## Recommended settings

**Recommend settings for my PC** (Display → Menu) opens the review of the settings that work best
on this PC ([recommended-settings.md](recommended-settings.md)) as a page of the menu: its name at
the top, the changes under *Changes* (the option, what it has now `→` what is recommended; one
fixed elsewhere greyed), the advice under *Advice*, the reason of the row picked on the right, and
this PC on the line over the foot. `↑` `↓` (the D-pad, the wheel, a click) pick a row; **Apply**
(`Enter`, `A`, or a click on its key) applies the changes and goes back to the menu, which says how
many were applied; **Cancel** (`Esc`, `B`, the right button) goes back and changes nothing. Where
nothing would change, the one key is **Close**. Nothing asks at the start.

## Restart and close

- **Save for next start** closes the menu: every change is in its file already.
- **Save & close game** ends the game as its window's close button does (the game suspends and
  saves what it keeps on suspending, the pipeline cache is kept). Progress the game has not saved
  is lost.
- **Close game** (a row of Display → Menu) ends the game the same way, on a second `Enter` (`A`) on the row. It saves nothing more and
  nothing less than **Save & close game**: the menu writes each change as it is made, so the two
  differ only in their name.
- **Window mode** (Picture → Output) is window or borderless full screen, taken at once, as
  `Alt+Enter`. Where the start switch for the display mode is set it is fixed and says so.
- **Save & restart now** ends the game the same way and starts Palmline again with the same
  command line and the switches changed in the menu; the new run waits until the old one has
  ended. It is offered only where that is safe: not when the launcher started the game (it watches
  the process and would take the restart for the game's end; close the game and start it from the
  launcher), and not after a change of a switch only the launcher applies.
