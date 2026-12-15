# Upstream of `third_party/raxu-menu`

This folder is **Palmline**, the in-game mod menu by **Raxu**, taken from its source:

- Repository: <https://github.com/Raxu14/palmline>
- Commit: `4f69e27` ("v0.2.0: version and changelog"), release v0.2.0 (taken first at `836d691`)
- Licence: GPL-3.0-or-later with the additional attribution term of GPL-3.0 section 7(b) in
  [`NOTICE.md`](NOTICE.md), which is kept here unchanged and binds every copy.
- It is a modified version of **worldsmith by worldsmithh**
  (<https://github.com/worldsmithh/WorldSmithTrainerVI>). Some of the game function ids it uses
  come from the NativeDB of ScriptHook VI (<https://github.com/modpapi/scripthook-vi>), licensed
  under CC BY 4.0 (<https://creativecommons.org/licenses/by/4.0/>).

Raxu agreed that the menu is built into the palmline package, with credit and a link to the
project. palmline shows it as "Mod-Menü von Raxu (F2)" / "Mod menu by Raxu (F2)"; the menu keeps
its own name, Palmline, as its author's brand (the runtime is named palmline too: the two are
different projects).

## What was left out

The upstream repository's `.github\`, contributor rule files, `CONTRIBUTING.md` (rules for that
repository), `images\` (screenshots for its README, which therefore shows no pictures here) and
`tools\` (its installer and uninstaller scripts, the CNF larp injector and its release packager
`package.py`).
palmline builds the menu with `scripts\build-raxu-menu.ps1` instead and loads it itself.

Everything else is as upstream has it at `4f69e27`, except the changes listed in the next section
(each changed source file says so in its second line).

## palmline's changes

All for the integration into the palmline runtime, GPL-3.0-or-later as the rest:

- **Names.** The crates are `raxu-menu` (the loader, `raxu_menu.dll`) and `raxu-menu-core` (the
  menu, `raxu_menu_core.dll`); its files are `raxu_menu.log`, `raxu_menu.dev` and `live\` (the
  copy of the core it runs) in its data folder, so that nothing is named like the runtime's own
  files. The menu's own name, Palmline, is unchanged.
- **Folders.** The data folder is `RAXU_MENU_DATA_DIR` (the runtime sets it to `raxu-menu\` in its
  data folder), else `%LOCALAPPDATA%\raxu-menu` (upstream: `PALMLINE_DATA_DIR`, a variable of the
  runtime's own, and `%LOCALAPPDATA%\palmline`, which is the runtime's folder here). The copy
  of the core it runs is in `live\` there (upstream: `palmline-live` in the temp folder). The
  one-copy-per-process check runs when the DLL is loaded, so the first copy loaded runs.
- **Lists.** The lists of models and names are read from `PALMLINE_RAXU_DATA` first (the runtime
  makes them there from the game, on the player's PC), then the data folder, then
  `RAXU_MENU_LISTS_DIR` (the package folder the runtime loads the menu from). A list that was
  missing is looked for again (`props::cached`, at most every 5 s; the menu's spawn lists each
  time it opens), so a file written while the game runs is taken.
- **Keys.** Opening: F2 (upstream F8); on a pad RB + D-pad Left as upstream, now a setting of
  Settings > Menu > Keys ("Open the menu on controller": RB with left, right or up, or off; saved as
  `pad_open`), since the runtime's own F2 menu has that chord. The
  prompt and preset key is F4 (upstream F6, the runtime's mouse-capture key). The keyboard
  first-person key is off by default (upstream F5, the runtime's on-foot key).
- **No nudity.** While `PALMLINE_NO_NUDITY` is on (`1`, `on`, `true`, `yes`; the runtime's F1 row
  sets it at once) the rows that take clothes off refuse (`outfit::no_nudity`).
- **Language.** `translations\de.toml` (German) is new; the new strings have a line in every
  language. `RAXU_MENU_LANG` (the runtime's language) comes before Windows' languages while the
  player has not picked one.
- **The runtime's character page.** `core\src\bridge.rs` (new) and Player > Character > "Looks and models
  (palmline runtime)": inside the palmline runtime, which exports `palmline_bridge_v1`, the
  runtime's own character rows (looks and model changes) are a page of this menu; elsewhere the
  row is not offered. A row per player's action; Left / Right pick the character (a slider).
  The page is read again every second; a row keeps the character picked when the runtime's list
  of characters changes (`bridge::keep_picks`).
- **Input gate not taken.** Upstream's controller input gate (credited upstream to Z-ROX plus5:
  in `core\src\padmenu.rs`, the game's pad update calls redirected to stubs while the pad drives
  the menu, and the `DISABLE_CONTROL_ACTION` calls each frame from `core\src\scriptthread.rs`) is
  not taken: our project takes no code from Z-ROX. What remains of `padmenu.rs` is the menu's own
  pad navigation (it reads the pad through XInput: the chord, the D-pad, A, B, Y, LB / RB). The
  palmline runtime keeps the keys and the pad from the game while the menu is open; the menu
  tells it when it opens and closes (`bridge::menu_open`). On another runtime the game keeps the
  controller while the menu is open.
- **Footer.** Inside the palmline runtime the footer's frame rate is the runtime's
  (`bridge::fps`, in `core\src\perf.rs`), not one read from a launcher's log.
- **Tab layout.** palmline's copy has its own, tidier tab layout: 7 tabs (`TOP_TABS` in
  `core\src\menu.rs`: Quick, Player, Weapons, Vehicles, World, Teleport & Story, Settings)
  instead of upstream's 13, the weather and time rows at the top of World, the other pages under
  a tab (`SECTIONS`; Character and Police in Player, People in World, Money & relations in
  Teleport & Story, Menu in Settings, Profiles in Quick). No row was removed and the numbers of
  rows and pages stayed (favourites and Ctrl keys are saved by them): the pages that went
  (Story, Bullets, Money, Weather & time) are "(retired)" and `MOVED` sends a saved favourite or
  key of one to the page its rows went to (`menu::current_item`, used by `favs::from_settings`).
  An update from upstream keeps this layout: new upstream rows go on the page of ours that fits.

## How it is built

The folder is a cargo workspace of its own (its own `Cargo.lock`, edition and `.cargo\config.toml`),
not a member of palmline's workspace:

```powershell
scripts\build-raxu-menu.ps1 -Out <folder>
```

builds it with `cargo build --release --locked` in this folder and copies the two DLLs with
`LICENSE`, `NOTICE.md` and `assets\CREDITS.md` into `<folder>`. Its tests: `cargo test --release
--locked` in this folder.

The menu's lists (vehicle, prop and ped model names, liveries, ...) are made from the game and are
not part of upstream's repository; nothing is built into the DLLs (since v0.2.0 upstream has no
`embed` feature and no packed core either: no game files and no data lists are in its releases).
The palmline runtime makes the lists from the player's own copy of the game, on the player's PC. They are
read from the folders named under *Lists* above when they are there; without them the menu's lists
of models are empty (see `docs\modding.md`, *The built-in mod menu by Raxu*).

## How to update from upstream

1. In a clone of <https://github.com/Raxu14/palmline>, note the new commit and look at its
   `NOTICE.md`: if the licence or the attribution term changed, stop and ask first.
2. Take the new tree (`git archive <commit>`) and leave out what is listed above.
3. Put palmline's changes (above) back on top: they are small and each changed file says
   so in its second line, so `git log -p -- third_party/raxu-menu` in palmline's history shows
   them (the update to `4f69e27` was taken as upstream's diff from `836d691`, applied with
   `git apply --3way` and its three conflicts resolved for the changes above). New menu strings need a line in every `translations\*.toml`, `de.toml` included
   (the test `every_language_has_every_string` says which are missing). Keep palmline's tab
   layout (*Tab layout* above) and put upstream's new rows and pages into it.
4. Run `cargo test --release --locked` here, then `scripts\build-raxu-menu.ps1`, and record the
   new commit at the top of this file.
