# Palmline's structure

Palmline is a Cargo workspace: one program (`apps/palmline`), the crates it
is built from (`crates/`), and example mods (`sdk/examples/`). This page maps
them, and the modules that are directories of parts. Where Palmline's code
comes from (larp, VIctory) is in `README.md` and `NOTICE.md`.

## The crates

| Crate | What it does |
|---|---|
| `apps/palmline` | The command-line front end: `run` starts the title; `inspect`, `census`, `translate`, `shaders`, `warm`, `mods` and the others read the user's files or the caches. Also the replacements of the title's own functions that need the whole program (mip streaming in `mips.rs`, the hooks in `hooks.rs`). |
| `palmline-core` | Shared plumbing: where the user's files live (`config`), the guard that keeps game data out of the source tree (`policy`), logging, switches, and the translations of the interface (`i18n`). |
| `palmline-loader` | Runs the title's own x86-64 image inside the process: mapping, relocations, imports, thread-local storage, detours and hooks, and instructions the PC lacks replaced in place (`console_insn`). |
| `palmline-hle` | The system API the title imports (kernel, memory, files, input, audio, storage, the Xbox services it asks), and the in-game settings and menus. |
| `palmline-gpu` | D3D12.X on the host's D3D12: the title's command lists, descriptors, resources, pipelines and memory, the host device and its submissions, ray tracing, frame generation and upscalers. |
| `palmline-shader` | The title's shaders (DXBC/DXIL with precompiled GFX10 code) translated to host DXIL, and the cache of translations. |
| `palmline-formats` | Pure data formats: texture layouts and tiling, compressed textures, audio codecs. |
| `palmline-game` | What is particular to the title: its containers, build identities, and where hooks go in its code. |
| `palmline-pipeline` | Offline conversion of the user's game data into host formats, with a content-addressed cache. |
| `palmline-pe` | Read-only analysis of PE32+ images and COFF import libraries. |
| `palmline-tracy` | Tracy profiler zones and plots; nothing without the `tracy` feature. |
| `palmline-mod-abi` | The mod ABI: the C header `palmline_mod.h` and its `#[repr(C)]` Rust mirror. |
| `palmline-sdk` | Mods in safe Rust: a safe layer over the ABI, with a mock host for tests. |
| `palmline-modhost` | The loader side of mods: manifests, the licence and source rule, load order, `mods list --json`. |
| `palmline-net` | Multiplayer transport: sessions, handshake, state messages, LAN discovery, interpolation. |
| `sdk/examples/hello` | The smallest mod: a log line, a setting, storage and two actions. |

## Modules split into parts

A module that grew past a few thousand lines is a directory of parts: the
module's own file keeps the types and helpers every part shares and opens
with a map of its parts; each part has its own module documentation and
imports what it uses from the others by name (`use super::roots::{Arg,
root_view}`). Items are visible only as far as they are used (`pub(super)`
between parts); the module's file re-exports what the rest of the workspace
takes from it, so paths such as `crate::draw::State` or
`palmline_hle::texevents::mips` did not change. Splits move code only:
every function keeps its text, which keeps merges from larp workable (a
change to a function that moved goes into the part that now holds it; see
the merge of `State::host_graphics_lost` into `draw/sets.rs`).

### palmline-gpu

- `host` (`host.rs`, `host/`): the host device, its queues and window,
  recording onto host lists, sending submissions ahead and landing them,
  title memory mapped on the card, lifetimes and reports.
- `draw` (`draw.rs`, `draw/`, 20 parts): the state a title's command list
  sets and how a draw or dispatch is bound and run on the host list.
  What the title sets: `sets`, `targets`, `fixed`, `quad`. Binding:
  `bind`, `roots`, `memo`, `upload_blocks`, `heap_views`. The lists of
  host view slots a stage reads its tables through: `built`,
  `table_lists`, `stand`, `entries`, `readable`. Running commands:
  `draws`, `dispatch`, `indirect`. Reports: `report`, `capture`,
  `uav_order`.
- `shadow` (`shadow.rs`, `shadow/`, 15 parts): host copies of title
  buffers. Making copies: `table`, `register`, `lookup`, `making`, `loose`
  (memory outside buffers). The card's memory: `card`, `uploads`. Keeping
  copies up to date: `refresh`, `stale`. What shaders write: `flights`,
  `snapshots`, `copy_back`, `merge`, `wide`. The memory line: `memory`.
- `descriptor::host` (`descriptor/host.rs`, `descriptor/host/`, 12 parts
  and `stripes`): the host descriptor heaps behind the title's
  shader-visible heaps. The heap: `new_heap`, `slots`, `mirror`,
  `buffer_slots`, `describe`. Views: `make`, `buffer_views`,
  `buffer_make`, `texture_views`, `null_views`. Also `copy_memo` and
  `drawstat` (diagnostics).
- `texevents` (`texevents.rs`, `texevents/`, 15 parts): the registry of
  textures the title describes at its events. Its textures: `shapes`,
  `hosted`, `uploads`. The title's events: `placed`, `releases`,
  `objects`, `feed`. Slots and views: `lookup`, `holds`, `same`.
  Submissions and reports: `drain`, `doubts`, `report`, `at` (per-frame
  counts), `mips` (mip streaming followed, diagnostics).
- `resource` (`resource.rs`, `resource/`, 12 parts): heaps, committed and
  placed resources and their sizes. Sizes and formats: `formats`,
  `footprints`, `desc1`. Memory and objects: `memory`, `creation`,
  `at_address`, `methods`. Textures' host sides: `hosted`,
  `host_texture`, `twins`, `placed`, `census`.
- `list` (`list.rs`, `list/`, 12 parts): command allocators and command
  lists. Allocators and lists: `recycle`, `creation`, `table` (the
  title's method table). The title's draw state: `state`. Recording:
  `cuts`, `barriers`, `copies`, `texture_copies`, `clears`, `commands`,
  `markers`. Waits for memory values: `waits` (tested in `wait_tests`).
- `rt` (`rt.rs`, `rt/`, 17 parts): host ray-tracing structures. Setting
  up, or ray tracing off on a card: `setup`, `misses`. Structures and
  their memory: `pool`, `structures`, `live`, `slabs`, `blocks`, `views`,
  `triangles`. The title's calls and their recording: `calls`, `inputs`,
  `record`, `passes`, `shaders` (our passes' HLSL). Diagnostics and
  reports: `leaves`, `hits`, `report`.
- `pipeline::make` (`pipeline/make.rs`, `pipeline/make/`, 11 parts and
  `tests`): host pipelines made by workers. What is made: `creation`,
  `world_load`, `leave_out`, `priority`. The workers and the waits on
  them: `workers`, `waits`, `claims`, `hold`, `watchdog`. Memory and
  crashes: `residency`, `guard`.
- `dlssfg` (`dlssfg.rs`, `dlssfg/`, 11 parts): frame generation between
  the title's frames (off by default). What is asked and available:
  `asking`, `availability`. Each frame: `inputs`, `camera`, `presenting`,
  `frames`, `pacing`. The generators: `features`, `streamline`. Giving up
  and reports: `give_up`, `report`.

### palmline-shader

- `emit::lower` (`emit/lower.rs`, `emit/lower/`): the lowering of GFX10
  instructions to DXIL, one part per kind of instruction, and the analyses
  that run before it.
- `emit::sites` (`emit/sites.rs`, `emit/sites/`, 7 parts and the data
  file `table`): the ray-query sites of listed programs and their
  substitution. The table and what it feeds the rules: `listed`. Our
  instructions: `synthetic`. The checks: `plan`, `checks`, `lanes`,
  `memory`. The substitution: `substitute`. Every part is registered in
  `palmline_shader::sources()`; the split went out with a batch that
  changed the translated shader cache's key anyway (the test-only modules
  and the package version left the key).

### palmline-hle

- `settings::look` (`settings/look/`): the painted look of the settings
  menu: `layout`, `paint`, `view`, `review` (the recommendation review as a
  page of it); its canvas and colours are
  `palmline_gpu::overlay::look`, which also paints the cards of the
  benchmark, the pipelines' progress and the car radio.
- `settings::menu` (`settings/menu.rs`, `settings/menu/`): the menu's
  state, keys and controls rows (`controls`).
- `modules::gameinput::playstation` (`playstation.rs`,
  `playstation/`): its host side (`host`) and its tests (`tests`), which
  were inline modules.

### palmline (the app)

- `hooks` (`apps/palmline/src/hooks.rs`, `hooks/`, 11 parts): hooks in
  the title's own code. `audio`, `interface`, `heaps`, `record_set`,
  `pager`, `phases`, `tables`, `wcheap`, `upscaler`, `world`,
  `streaming`; the constant uploads' patch stays in `hooks.rs`.

## Large files not split (yet)

- `modules/gameinput/mouse.rs` (palmline-hle): changed every few hours
  by the input work; split it once that work settles.
