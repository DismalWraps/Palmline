# Palmline

Palmline runs an Xbox Series title natively on a Windows PC from files the
user supplies. It loads the title's own x86-64 code into its process,
answers the system calls the title makes, and translates its D3D12.X command
streams and shaders onto the host's D3D12, with hardware ray tracing.

**This repository contains no game files, code or assets.** You need your own
copy of the game. Palmline is not affiliated with or endorsed by the game's
developer or publisher.

Project page: the `site/` folder, published with GitHub Pages
([`site/README.md`](site/README.md)).

## What Palmline does differently

Palmline grew out of [larp](https://github.com/gamingwithhomie/larp), which
continues [VIctory](https://github.com/Marvisak/VIctory). It keeps most of
larp's runtime and changes how the game is set up, played and modded around it.

- **Everything is built before the game starts.** The launcher translates
  every shader and builds every pipeline of the game's list ahead of time
  (`palmline shaders`, `palmline warm`), not in the game window. The built
  pipelines are kept per card, driver and D3D12 runtime, so switching between
  builds never throws them away.
- **Settings in the game (F1)**, drawn in the style of the game's own menus:
  every launcher option, changed live where it can be, with the game paused
  while the menu is open ([`docs/f1-menu.md`](docs/f1-menu.md)).
- **A mod menu built in (F2)**: the mod menu by Raxu (see the credits), in the
  game's colours and in six languages. It has a page of Palmline's own: swap
  either lead with any story character of the game, or give a lead another
  character's look, and back.
- **Mods**: a mod SDK and a mod host. Mods are managed in the F1 menu's Mods
  tabs ([`docs/modding.md`](docs/modding.md)).
- **Multiplayer groundwork**: sessions hosted by a player, peer to peer. A
  player's address is never passed on to another player
  ([`docs/multiplayer.md`](docs/multiplayer.md)).
- **The card's memory, automatic.** Texture detail follows the card's memory
  (6 GB or less two levels coarser, 8 or 10 GB one, 12 GB or more full). A card
  of 8 GB or less keeps more room free, and caches give way before the card
  runs out.
- **Nothing changes the picture by default.** DLSS, FSR and XeSS, with frame
  generation, are built in and never on until you turn them on.

## Where it is strong

- **Steady frames.** The goal is the Series X picture, ray tracing included,
  at a steady 30 frames a second with even frame times. Measured on an
  RTX 5090 (3840×2160, the title's own upscaler, no frame generation):

  | Run | Frames a second | Notes |
  |---|---|---|
  | House, 200 s | 29.6 mean, 30 throughout after loading | longest frame 46 ms |
  | Recorded drive through the city, 600 s | 28.9 mean | 9 of 106 five-second windows under 26 |

- **Every card maker.** NVIDIA, AMD and Intel Arc, with fixes for each.
  Software ray tracing stays for cards without hardware ray tracing.
- **Stability.** Fixes for the title's range allocator, its memory
  statistics, its task queues and its render job ring, many carried over from
  other forks (see the credits).
- **Windows and Linux.** A Linux build runs through Proton next to the
  Windows one ([`docs/linux.md`](docs/linux.md)).
- **You see what happens.** A performance card from the start: frame rate
  and time, 1 % low, what holds the frame, GPU, per-core CPU and submit
  meters, VRAM and RAM. F3 shows or hides it, F9 adds the details.
- **Extras**: a GPS line on the road, first person, depth of field on or
  off, a weather fix ([`docs/weather.md`](docs/weather.md)), achievements kept
  locally, recorded routes for measured runs, one window with no console
  beside it.

## What we are working on

- **Crashes testers still report**, first of all: reading their logs and
  fixing what they show.
- **Memory on smaller cards**: how the automatic texture detail and the
  lower memory target do on 6 and 8 GB cards.
- **Multiplayer**: from the groundwork to other players seen and synced in
  the world.
- **Mods**: a wider SDK and more of the game reachable from mods.
- **Intel Arc and AMD**: more fixes per card, with the authors of the forks
  they come from.
- **The picture**: weak mirror reflections, and frame caps of 30, 60 and 120.
- **Linux**: the launcher as an AppImage and an easier setup.

## Building on Windows, step by step

You need about 10 GB of free space (most of it for the tools). Installing
the tools takes a while; the build itself takes a few minutes on a fast PC
and up to half an hour on a slow one.

### 1. Install three tools (once)

1. **Git**: download it from [git-scm.com/download/win](https://git-scm.com/download/win)
   and install it with the default choices.
2. **Visual Studio 2022 Build Tools**: download them from
   [visualstudio.microsoft.com/visual-cpp-build-tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/).
   In the installer, tick **Desktop development with C++** and click
   *Install*. Leave the parts it ticks by itself as they are (they include
   the Windows SDK the build needs).
3. **Rust**: download `rustup-init.exe` from [rustup.rs](https://rustup.rs)
   and run it. When it asks, press **Enter** for the default installation.

Then **close every PowerShell window and open a new one**, so that it finds
the new tools.

### 2. Download the source

In the new PowerShell window:

```powershell
cd $HOME
git clone <this repository's URL> palmline
cd palmline
```

(`<this repository's URL>` is the address GitHub shows under the green
*Code* button.)

### 3. Build

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
```

The script does everything else on its own:

1. builds `palmline.exe` and the replacement shaders;
2. builds the mod menu (F2);
3. downloads `D3D12Core.dll` from Microsoft's Agility SDK 1.620.2
   ([NuGet](https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2));
4. puts it all into the folder `Palmline` in your user folder
   (`-Out D:\Palmline` puts it somewhere else).

It ends with a green **Done**. If it stops with a red message, that message
says what is missing.

### 4. Start the game

Once, to prepare (translates the game's shaders and builds the pipelines for
your card, a few minutes each):

```powershell
cd $HOME\Palmline
.\palmline.exe shaders "<game folder>"
.\palmline.exe warm
```

Then, every time:

```powershell
.\palmline.exe run "<game folder>\game_scarlett_master.exe" --execute
```

`<game folder>` is the folder of your own copy of the game, the one with
`game_scarlett_master.exe` in it. Put it in quotes as shown.

Optional: `SDL3.dll` from [SDL 3](https://github.com/libsdl-org/SDL/releases)
beside `palmline.exe` for PlayStation and other controllers. DLSS, FSR and XeSS
need their own runtime files; where they go is in
[`docs/environment-variables.md`](docs/environment-variables.md), with every
other switch. Controls are in
[`docs/controls-and-input.md`](docs/controls-and-input.md).

### Updating later

```powershell
cd $HOME\palmline
git pull
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
```

## Building on Linux

Palmline is built on Linux as a Windows program with `cargo-xwin` and runs
through Proton:

```bash
./linux/build.sh --install-toolchain
./linux/setup.sh
./linux/run.sh "/path/to/game/game_scarlett_master.exe"
```

What each step needs, per distribution and with Nix, is in
[`docs/linux.md`](docs/linux.md).

## Layout

| Crate | What it does |
|---|---|
| [`apps/palmline`](apps/palmline) | The program: commands (`run`, `config`, `translate`, …) and the hooks placed in the title |
| [`crates/palmline-loader`](crates/palmline-loader) | Loads the title's x86-64 image into the process and binds its imports |
| [`crates/palmline-pe`](crates/palmline-pe) | Reads PE32+ images and COFF import libraries |
| [`crates/palmline-hle`](crates/palmline-hle) | The Xbox system API the title calls: memory, threads, input, audio, storage |
| [`crates/palmline-gpu`](crates/palmline-gpu) | D3D12.X command streams and GPU memory on host D3D12; the overlay |
| [`crates/palmline-shader`](crates/palmline-shader) | Xbox shader containers (DXBC/DXIL with GFX10 code) to host DXIL |
| [`crates/palmline-pipeline`](crates/palmline-pipeline) | Offline conversion of the user's game data, with a content-addressed cache |
| [`crates/palmline-formats`](crates/palmline-formats) | Platform data formats: tiled textures, compressed textures, audio |
| [`crates/palmline-game`](crates/palmline-game) | What is specific to the title: containers, build identities, patches, settings |
| [`crates/palmline-core`](crates/palmline-core) | Paths, logging, languages, and the guard that keeps game data out of the source tree |
| [`crates/palmline-tracy`](crates/palmline-tracy) | Tracy profiler instrumentation (feature `tracy`) |
| [`crates/palmline-net`](crates/palmline-net) | Multiplayer: sessions, transport and the state players share |
| [`crates/palmline-sdk`](crates/palmline-sdk), [`crates/palmline-mod-abi`](crates/palmline-mod-abi) | The mod SDK and the interface between mods and Palmline |
| [`crates/palmline-modhost`](crates/palmline-modhost) | Loads and runs mods |
| [`third_party/raxu-menu`](third_party/raxu-menu) | The built-in mod menu (F2) by Raxu |
| [`mods`](mods) | The built-in mods: a dashboard while driving (on by default), and lights and siren in stages, open story places and flying cars, each off until switched on in F1 > Mod settings |
| [`site`](site) | The project page (GitHub Pages) |

## Documentation

- [`docs/environment-variables.md`](docs/environment-variables.md): commands and `PALMLINE_*` switches
- [`docs/controls-and-input.md`](docs/controls-and-input.md), [`docs/controls.example.ini`](docs/controls.example.ini): mouse, keyboard and controllers
- [`docs/f1-menu.md`](docs/f1-menu.md): the settings menu in the game
- [`docs/modding.md`](docs/modding.md): mods and the SDK
- [`docs/multiplayer.md`](docs/multiplayer.md): multiplayer
- [`docs/linux.md`](docs/linux.md): Linux
- [`docs/weather.md`](docs/weather.md): the weather fix
- [`docs/troubleshooting-and-crashes.md`](docs/troubleshooting-and-crashes.md): exit codes and known crashes
- [`docs/faq.md`](docs/faq.md)

Some of these documents came from larp and still describe its package
layout in places; they are being rewritten for Palmline.

## Credits and licence

Palmline builds on:

- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and
  contributors: the runtime Palmline descends from.
- **[larp](https://github.com/gamingwithhomie/larp)** by CNF and the
  community: the fork of VIctory Palmline continues; most of Palmline's code
  is larp's.
- **VIctory-RT**: our own earlier fork of VIctory, from which Palmline's
  performance card, recorded routes and several fixes are carried over.
- **[Darner](https://github.com/tyr0nsur/Darner)** and contributors, by way
  of larp: DualSense input, button prompts, `nv-profile`, HDR10, exposure,
  AMD fixes.
- **[XCL](https://github.com/ivall/xcl)** by ivall: consulted as a reference
  for behaviour only; no code taken.
- **Mod menu: [Palmline](https://github.com/Raxu14/palmline) by Raxu**, based
  on **[worldsmith](https://github.com/worldsmithh/WorldSmithTrainerVI) by
  worldsmithh**: the in-game mod menu every package ships (F2), built in
  with Raxu's agreement (`third_party/raxu-menu`, GPL-3.0-or-later with the
  attribution term of its `NOTICE.md`). Some of its game function ids come
  from the NativeDB of
  [ScriptHook VI](https://github.com/modpapi/scripthook-vi) (CC BY 4.0).
- **Palmline Launcher**: the launcher every package ships, for Windows and as
  a Linux AppImage. It lives in its own repository,
  [VIctory-Launcher](https://github.com/DismalWraps/VIctory-Launcher)
  (GPL-3.0-or-later); the Linux AppImage is built from its folder `linux/`.

Where each part comes from is set out in [`NOTICE.md`](NOTICE.md). Licensed
under the GNU General Public License, version 3 or later: see
[`LICENSE`](LICENSE).
