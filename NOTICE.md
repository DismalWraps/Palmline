# Notice

Palmline is a modified version of **larp** (CNF and the community,
https://github.com/gamingwithhomie/larp, since December 2026 named LarpCity,
https://github.com/larpcity/larp), which is a modified version of
**VIctory** (Marvisak, https://github.com/Marvisak/VIctory). Most of its code
is theirs; Palmline's own changes are recorded in this repository's history
from 2026-12-06 on, starting from larp's `main` at commit 459db13.

Carried over from VIctory-RT (our earlier fork of VIctory): the performance
card (`crates/palmline-gpu/src/overlay/vpanel.rs`), recorded routes
(`crates/palmline-hle/src/modules/gameinput/route.rs`) and the title memory
statistics (`crates/palmline-hle/src/modules/xmem.rs`). The range allocator
fix and the task queue ownership Palmline carried until 2026-12-08 are now
larp's own versions of the same fixes (`apps/palmline/src/hooks.rs`,
VIctory #466; `crates/palmline-hle/src/modules/xasync.rs`).

On 2026-12-06 the names were changed from larp's to Palmline's: crates
`larp-*` to `palmline-*`, switches `LARP_*` to `PALMLINE_*`, the program
`larp.exe` to `palmline.exe`. Four identifiers keep larp's name because files
and caches written before depend on them: the DXIL ident of translated
shaders, the DirectStorage store's tag, the pad's device id, and the
replacement shaders' sources.

The mod ABI, the SDK and the mod loader (`crates/palmline-mod-abi`,
`crates/palmline-sdk`, `crates/palmline-modhost`, `sdk/`) are Palmline's own
code. Some of their ideas (one stable C table of host functions, script
commands only from a table the host verified for the game build, entity
handles that carry a generation, per-mod settings and storage) follow the
work of an anonymous modder, with their consent.

The BBC mod ABI's names and calling convention (`bbc_mod_init(base,
tls_index)`, called once before the title runs; `apps/palmline/src/bbc_mods.rs`)
are those of VISF and BBC Mod Manager by fxceless (GPL-3.0-or-later); no code
of theirs is in this repository.

The hashes of the title's script commands in
`crates/palmline-game/src/commands.rs` (build 1.0.2.1) are facts taken from
two GPL-3.0 projects, or read by us from the game executable; the handlers'
places and bytes were found by us in the executable for each hash. From El1xr
(kylepelham, https://github.com/kylepelham/El1xr, GPL-3.0-or-later, commit
cdf6cdf5, `third_party/victory/crates/victory-gpu/src/modmenu/`):
PLAYER_PED_ID, GET_ENTITY_COORDS, GET_CLOCK_HOURS, GET_CLOCK_MINUTES and
SET_CLOCK_TIME (`model.rs`), PAUSE_CLOCK and IS_CLOCK_PAUSED (`clock.rs`),
GET_ENTITY_HEALTH and GET_ENTITY_MAX_HEALTH (`stats.rs`); SET_ENTITY_COORDS
is in its teleport candidates (`candidates.rs`). triumph-rebuild (jleybourne,
https://github.com/jleybourne/triumph-rebuild, GPL-3.0-only, commit a947376,
`crates/devmenu/src/native.rs`) names GET_ENTITY_COORDS at the same handler.
SET_ENTITY_COORDS's and SET_TIME_SCALE's readings are our own.

Palmline's trainer (`apps/palmline/src/trainer.rs`,
`crates/palmline-game/src/trainer.rs`, `crates/palmline-game/src/models.rs`)
is our own code, except the part the next paragraph names. The commands it adds to that table, REQUEST_MODEL,
SET_MODEL_AS_NO_LONGER_NEEDED, IS_MODEL_A_VEHICLE, IS_MODEL_A_PED,
SET_ENTITY_HEADING, GET_ENTITY_HEADING, SET_WANTED_LEVEL and
GET_WANTED_LEVEL, are our own reading of the executable; El1xr lists
SET_ENTITY_HEADING among its float setters (`candidates.rs`), and
ProjectLeonida-mandy (HEAD aa918e5d9f, GPL-3.0,
`d3d12/crates/leonida-loader/src/game_actions.rs`) calls the inner function
SET_WANTED_LEVEL calls. The probe's candidates are our own reading, except
the fifteen invincibility candidates, which are El1xr's
(`third_party/victory/crates/victory-gpu/src/modmenu/god.rs` and
`candidates.rs`). The game's vehicle-cheat spawn function and the cheat
table it is found through, the model hash (MurmurHash3 x64_128 of the
lowercase name, low 64 bits; `docs/world_names.md`, `tools/psin_names.py`)
and the story characters' model names (`docs/character_models.md`,
`docs/character_skeleton.md`) were documented by ProjectLeonida-mandy and
read again by us; the MurmurHash3 implementation is ours, of the
public-domain algorithm. Only facts were taken (hashes, addresses, byte
patterns, names); no code.

The trainer's calls of the game's internal functions are ported from
ReVictory-RDNA3 (VGLALALA, https://github.com/VGLALALA/ReVictory-RDNA3,
GPL-3.0, commit 9052c60, `crates/larp-hle/src/rv/cheats.rs`), which builds on
ReTerryDavis/ReVIctory: the heal (the game's heal cheat's guard and refill)
and god mode's refill, the vehicle factory spawn (the model lookup, the
streaming request, the spawn description and its cleanup, the ground height,
the vehicles' pool check) with the player warped into the driver's seat, the
check that the last spawned vehicle is still that vehicle, the clothing id,
streaming, equip and removal calls, the hand-off to the game's task queue
(phase 4, its closure shape and copy helpers), and the byte checks of all of
them with the comparison that accepts the loader's rewrite of a thread-storage
load (`crates/palmline-game/src/title_code.rs`, `apps/palmline/src/trainer/live.rs`,
`apps/palmline/src/trainer/phase.rs`). The structure, the names, the tests and
the rest are ours, and so are four entries of that table (the clothing
component lookup, the removal's inner step and the two searches of the worn
set) with the reading of what the player wears and the "no nudity" guard
(`apps/palmline/src/trainer/clothes.rs`, `jobs.rs`).

The trainer's vehicle list is ported from ReVictory-RDNA3 (VGLALALA,
GPL-3.0, commit 17a95ed, `crates/victory-hle/src/title_cheats.rs`:
`refresh_vehicle_catalog`, `vehicle_class_by_id`, `localized_string`,
`clean_gxt_text`, `joaat` and the byte checks of the vehicle metadata store
and the localized text): the store walked, each model looked up, its name and
class read from its model info and the game's texts, the class names' English
table (`apps/palmline/src/trainer/catalog.rs`, `live.rs`, the four
vehicle-list entries of `crates/palmline-game/src/title_code.rs`). The
structure, the names, the fallback to the cheat vehicles the game knows, the
class names' translations and the tests are ours.

The map waypoint's reading is ported from Nesyth's ReVictory-RT (Nesyth,
https://github.com/Nesyth/ReVictory-RT, GPL-3.0, commit 75cc47a,
`crates/victory-hle/src/title_cheats.rs`: the byte checks `gps waypoint get`,
`gps waypoint active` and `gps waypoint set`, and the waypoint's x and y at
`+0x14` and `+0x18` as `teleport_to_waypoint` reads them):
`crates/palmline-game/src/waypoint.rs` and the waypoint entries of
`crates/palmline-game/src/title_code.rs`. There the getter and the "is set"
check are read as their bytes say instead of called; the setter's check is
longer; where the game's start puts the waypoint, the trainer's use and the
GPS probe (`apps/palmline/src/trainer/probe/gps.rs`) are ours.

The direct ped creation's steps follow TideOPL's GotTwoApples (TideOPL,
https://github.com/TideOPL/GotTwoApples, GPL-3.0-or-later, commit dcc643a,
`src/hook.rs` `spawn_coop_peer_ped` and `config/rvas.json`: the order params
init, creation, random variation, `add_ped_to_world`, outfit, and the names
and addresses of those four functions): `apps/palmline/src/mp/direct.rs` and
the `PED_DIRECT` entries of `crates/palmline-game/src/title_code.rs`. No code
was taken; the byte checks, the game's own sequence they are proved by, the
fields, the model check by reads, the outfit by the trainer's path and the
reading of the hand-over (nothing without a running script) are ours.

The live depth of field switch is ported from Nesyth's ReVictory-RT (Nesyth,
https://github.com/Nesyth/ReVictory-RT, GPL-3.0, commit 75cc47a,
`crates/victory-loader/src/postfx.rs`, its depth of field part: the five
functions it hooks, their checked first bytes, the fields of the effect's
object and each function's off path): `crates/palmline-hle/src/dof.rs`,
`apps/palmline/src/hooks/dof.rs` and the `DepthOfField` entry of
`crates/palmline-game/src/hooks.rs`. There the hooks are placed by Palmline's
detours, and the update gives the configured mode back once when switched on
again instead of on every call; the vignette part was not taken.

The weather fix (`crates/palmline-hle/src/weather.rs`, the `weather_fix`
option, `PALMLINE_WEATHER_FIX`) is ported from LarpCity's weather fix
(gamingwithhomie and contributors, GPL-3.0, commit 58a568f,
`crates/larp-hle/src/weather.rs`), as carried by MiB119's LarpedChimera
(https://github.com/MiB119/LarpedChimera, commit 8bad26e). That module joins:
the analysis of the three faults and the logic for the expired hold, the locks
left behind and when a season is asked for, from lowbit's PS5 weather research
(GPL-3.0-only), ported to this
build by boludoz (larp PR 4458); the single hook on the weather update, the
address checks and the season asked through the game's own function, by
FIocker (larp PR 3744); the forward-only season and the release through the
game's own function, after sov87/larp-weather-fix
(https://github.com/sov87/larp-weather-fix, GPL-3.0-or-later), ported by
maxdoorman (larp PR 3715). Because lowbit's work is GPL-3.0-only, that file is
distributed under version 3 of the GPL. The story flags and the season each
stands for (five flag hashes, each one's season set and cycle hash, and which
of the four set hashes is which season) are facts from VI-Patch's "Weather
fix" (ZiZc3, TaPiOn- and idarius, https://github.com/ZiZc3/VI-Patch), whose
licence is not known to us; only those numbers were taken, no text or code.
Palmline's names, the `F1` row, the translated texts, the split-out hold rules
with their tests and the comparison of every address with build 1.0.2.1's
executable are ours. See `docs/weather.md`.

From ByBogdy's victory-bogdy (ByBogdy, https://github.com/ByBogdy/victory-bogdy,
GPL-3.0-or-later, commit 154884c) come: the processor check at start
(`apps/palmline/src/cpu_check.rs`, from its `apps/bogdy/src/cpu_check.rs`;
here it asks only for the features the build was compiled to use); the log
line for a run ended from outside through its console
(`crates/palmline-hle/src/outside_close.rs`, from its
`apps/bogdy/src/console_ctrl.rs`; the session's end through the title's
window is ours); the three opt-in card-memory target switches of
`crates/palmline-gpu/src/cardmem.rs` (`PALMLINE_SMALL_CARD_TARGET`,
`PALMLINE_VRAM_TARGET_PCT`, `PALMLINE_VRAM_BUDGET_MEAN`, from its
`crates/bogdy-gpu/src/cardmem.rs`; the budget mean's idea is
JustNowaa/JustCity's, e4016e7d); the people and cars part of its FPS
mode (`crates/palmline-hle/src/population.rs`,
`apps/palmline/src/hooks/population.rs` and the `Population` entry of
`crates/palmline-game/src/hooks.rs`: the five density functions it hooks
and their checked first bytes; here a switch on the Mod settings page that
passes straight through while off; its shadow, reflection and mirror
quality presets were not taken); and the opaque-ray builds of the
ray-tracing replacements (`apps/palmline/build_support/opaque_rays.rs`, its
build in `apps/palmline/build.rs` and its use in
`crates/palmline-gpu/src/shader_replace.rs`, `PALMLINE_OPAQUE_RAYS`), whose
idea and program list are larp #3813's; here opt-in on any card instead of
on by default on NVIDIA.

Multiplayer's game side (`apps/palmline/src/mp`) is our own code. The
commands it adds to the table as candidates, GET_CLOCK_SECONDS,
GET_CURR_WEATHER_STATE, DELETE_ENTITY, the mission-entity pair and the four
ped-creation candidates, are our own reading of the executable, as are the
title code it checks (the entity id resolution, the entity's handle and the
weather lookup in `crates/palmline-game/src/title_code.rs`);
SET_CURR_WEATHER_STATE and the next/previous weather getters are also named
by El1xr (`third_party/victory/crates/victory-gpu/src/modmenu/weather.rs`).
The player's model read from its ped (`+0x20`, `+0x60`) is ReVictory's, as
credited above. Only facts were taken.

The game look of the F1 settings menu and the F2 mod menu
(`crates/palmline-hle/src/settings/look/game.rs`) was first ported from
LarpCity's settings menu (larpcity/larp, `crates/larp-hle/src/settings/look.rs`
at commit 038c34e, GPL-3.0-or-later), which follows the F1 menu of Darner
(tyr0nsur/Darner, GPL-3.0-or-later). It has since been redrawn by us after the
game's own settings menu (layout, colours, the palms drawn from shapes, the
keys at the foot, the faces); what remains of the port is the sliding tab
strip with its fade, the leaning tab frames and the reading of the hint lines.

The UAV barrier before the auto exposure's accumulation on Intel cards
(`crates/palmline-gpu/src/exposure_barrier.rs`): idea and analysis from
larpcity/larp issue #1156 (emil-011); our own implementation.

GPU and shader stability fixes ported from other forks of larp (each commit
names its source commit; structure and names adapted to Palmline):
- larp-xmem (DekompileDisDih, https://github.com/DekompileDisDih/larp-xmem,
  GPL-3.0): the dynamic descriptor slot search that also finds a free run
  lying across its start (commit 030399b, from larp PR #3640;
  `crates/palmline-gpu/src/descriptor/host/slots.rs`); four more wave64
  compute programs whose idle lanes read LDS (commit a22ff31, from larp PR
  #2410; `crates/palmline-shader/src/emit/by_hash/idle_lds_reads.rs`); the
  sampler heap's null fill that stops at the title's slots (commit 989c4f8,
  from larp PR #4133; `crates/palmline-gpu/src/descriptor/host/new_heap.rs`).
- Kestrel-Next (niansi12580, https://github.com/niansi12580/kestrel-next,
  GPL-3.0-or-later): one copy-queue submission per run instead of a global
  barrier on AMD cards (commit 95f9b0b; `crates/palmline-gpu/src/host/send.rs`);
  the clamp of the ray-traced lighting's indirect dispatches (commit 813cd16;
  `crates/palmline-gpu/src/indirect.rs`); the checks of render target and
  depth views before the host makes them, the default view of a typeless
  target and the sampler heap cut to 2,048 slots (commit ef166ce;
  `crates/palmline-gpu/src/host/target_views.rs`,
  `crates/palmline-gpu/src/resource/formats.rs`,
  `crates/palmline-gpu/src/descriptor.rs`).
- VictoryX (VictoryX-dev with Szabolcs05, https://github.com/VictoryX-dev/VictoryX,
  GPL-3.0): the optimiser's folded heap index that keeps its non-uniform mark
  apart (commit f1ac5db, #76; `crates/palmline-shader/src/emit/bitcode/opt.rs`).
- VIctory-xmem-RDNA3 (Tim van Oudheusden, Tommie Hansen,
  https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3, GPL-3.0): Winsock
  exports Wine lacks fail as unsupported (commits b8d4653, 554b0da;
  `crates/palmline-hle/src/modules/net.rs`).
- LaLarp (LalondeCx, https://github.com/LalondeCx/LaLarp, GPL-3.0): a queue's
  signal never moves a fence value back, from s3lverd's larp PR #4998
  (commit 6a2ceeb; `crates/palmline-gpu/src/fence.rs`).
- NonbigR (LowBacon, https://github.com/LowBacon/NonbigR, GPL-3.0): the D3D12
  Memory Allocator's free-list search with no room, from popgirl993's larp
  PR #3700 (commit 231b3c4; `crates/palmline-gpu/d3d12ma/D3D12MemAlloc.cpp`).
- Darner (trustno1-coder, TrustNo1's version, GPL-3.0):
  the D3D12 Memory Allocator built without the constexpr mutex constructor
  (commit 3ff96415; `crates/palmline-gpu/build.rs`).
- VODKA (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0): the idea of
  waiting for the card in 1 s slices with a removed-device check and a bound
  on the whole wait (commit b766927; our own code, grown from our debugging
  aids' wait; `crates/palmline-gpu/src/host/mapped.rs`, `host/submit.rs`).
- larp (larpcity, https://github.com/larpcity/larp, GPL-3.0): the title's
  last two static samplers (commit 46f4dd7, #3431, Pavan Rikhi;
  `crates/palmline-gpu/src/pipeline/samplers.rs`).
- LNX-victory (Linox IDK, https://github.com/Linox-IDK/LNX-victory, GPL-3.0):
  a carded shadow copy in CARDED before it is published, from larpcity/larp
  #5561 (commit 7c10742d; `crates/palmline-gpu/src/shadow/lookup.rs`).
- clancy-larp (ka1qux, https://github.com/ka1qux/clancy-larp, GPL-3.0): the
  game end's cleanup deadline, the process ended at the latest 15 s after the
  end began, and a WM_CLOSE sent straight as a close (commits 1fcac45,
  3536414; `crates/palmline-hle/src/modules/lifecycle.rs`).
- larp (larpcity, https://github.com/larpcity/larp, GPL-3.0): the picture's
  window erased black, never with the title class's brush (commit 0a93702,
  #2783, scratchyone; `crates/palmline-gpu/src/host/host_window.rs`,
  `crates/palmline-hle/src/modules/lifecycle.rs`).
- Darner (trustno1-coder, TrustNo1's version, GPL-3.0):
  `nv-profile --mb` also sets the shader heap in the profile the NVIDIA
  driver uses for the executable's full path (commit 870b08c6;
  `apps/palmline/src/nvprofile.rs`).
- Darner (trustno1-coder, TrustNo1's version, GPL-3.0):
  a preload process leaves as soon as the blob writer has none queued
  (commit c795c486; `crates/palmline-gpu/src/pipeline/make/hold.rs`).
- larp (larpcity, https://github.com/larpcity/larp, GPL-3.0): the launchers'
  input knobs left out of the warm manifest's identity (commit ec83def,
  #5890, Yahia Kemari; `crates/palmline-gpu/src/pipeline/manifest.rs`; the
  list of Palmline's own input and play knobs is ours).
- VODKA (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0): the alias
  pool's heaps at the render targets' residency priority, from larpcity/larp
  #3789/#4650 (commit 79a6612, PR #186;
  `crates/palmline-gpu/src/poolheap.rs`).
- larp (larpcity, https://github.com/larpcity/larp, GPL-3.0): on cards under
  10 GiB the automatic stream budget held at 2400 MB, a thirty-second of the
  budget as the card's margin and the streaming pressure stepped every frame
  (commit f5fb9e2, #5690, Szekely Daniel; `crates/palmline-gpu/src/pager.rs`,
  `cardmem.rs`, `frame.rs`, `apps/palmline/src/hooks/world.rs`; the bound at
  half the card and the switches are ours).
- LinkoArts (linkoovosh, https://github.com/linkoovosh/LinkoArts-build,
  GPL-3.0): an automatic stream budget that grows while the pool is full and
  the card has room, and steps back when it is short, opt-in, with the card's
  room published in one word (commit 57c944b2;
  `crates/palmline-gpu/src/pager.rs`, `cardmem.rs`). Ravana (iamsandakelum,
  https://github.com/iamsandakelum/ravana, GPL-3.0-or-later, commit 82dcc73)
  reported the same starvation at a third of the card; no code of it is used.
- larp (larpcity, https://github.com/larpcity/larp, GPL-3.0), by way of VODKA
  (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0, commit bcda79b):
  a streaming thread refused again and again with nothing freed waits for a
  free, 1 ms at most, instead of spinning (#3746;
  `crates/palmline-gpu/src/pager.rs`; written anew with one signal for all
  refusals, VODKA's per-kind signals not taken).
- larp (larpcity, https://github.com/larpcity/larp, GPL-3.0): streamed
  textures' heaps of 32 MiB on cards under 10 GiB (commit f5fb9e2, #5690,
  Szekely Daniel; `crates/palmline-gpu/src/texheap.rs`); VODKA (468eb24) and
  mangrove (Skyfrye, c576f2f) made the same change.
- VODKA (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0): the idea
  of letting the card's idle spare heap of placed buffers go on a small card
  at its target (commit 4880fc4; `crates/palmline-gpu/src/heaps.rs`, written
  anew).
- VIctory-xmem-RDNA3 (Tim van Oudheusden,
  https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3, GPL-3.0): the idea
  of a heap slot's structure mark that is never set over a slot holding
  another view (commit a700d12, there a bit of its table of strides; here the
  existing mark of the table of shifts, cleared before the descriptor is
  written; `crates/palmline-gpu/src/descriptor/host/buffer_slots.rs`,
  `descriptor/host/mirror.rs`).
- larp (larpcity, https://github.com/larpcity/larp, GPL-3.0): title memory
  pages past the directory's 32-bit offsets left unmapped instead of
  wrapped, with its tests (commit bc1f1db, #4974, Saurabh Bhoir;
  `crates/palmline-gpu/src/memory.rs`).
- larp (larpcity, https://github.com/larpcity/larp, GPL-3.0): the view
  heap's buffer pass claimed for its frame before its lock, so the frame's
  other recording threads go on, and its end stamped after its refreshes,
  with its tests (commits f22954e, #5504, and 7605b88, #5664, yaro;
  `crates/palmline-gpu/src/draw/heap_views.rs`); VictoryX (VictoryX-dev with
  Szabolcs05, GPL-3.0): the wait for the pass's end, here opt-in
  `PALMLINE_HEAP_PASS_WAIT` (commit 502778c, #87).
- VictoryX (VictoryX-dev with Szabolcs05, GPL-3.0): a push onto the title's
  full render-phase ring waits for room instead of dropping its job, and
  the table of the ring's lock, count and three full tests for build
  1.0.2.1 (commit f3a7a5e, #92, ported there from Edynu/larp-amd-rdna
  03205382, 790d789b, a16e4b3b; its lighting-first order not taken; the
  wait bounded and the title's own test kept here;
  `apps/palmline/src/hooks/phases.rs`, `crates/palmline-game/src/hooks.rs`).
- VODKA (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0): the
  process and the pipeline workers opted out of Windows 11's
  execution-speed throttling (EcoQoS) (commit aa9281b;
  `crates/palmline-hle/src/runtime.rs`,
  `crates/palmline-gpu/src/pipeline/make/priority.rs`).

CPU frame-time changes ported from ByBogdy's victory-bogdy (ByBogdy,
https://github.com/ByBogdy/victory-bogdy, GPL-3.0-or-later; names adapted to
Palmline):
- the sub-render hooks' records and shadow views kept in 64 shards with a
  small cache on each thread, in place of one global lock (commit 7be67f3;
  `apps/palmline/src/subrender.rs`).
- work spread over the kept threads woken by its estimated size, small work
  run on the calling thread (commit e8e25f0;
  `crates/palmline-gpu/src/shadow/wide_small.rs`, `shadow/wide.rs`).
- the BCPack lanes on AVX2 (commit 58b24c9;
  `crates/palmline-formats/src/bcpack/avx2.rs`), which ByBogdy took from
  DropItLikeItsHot (commit e4d8ad75c, GPL-3.0), who took it from
  readmet3xt-lab/foxhound (Texbirds, commit 2262afb, GPL-3.0); in use until
  2026-12-12, when the fast-bcpack crate replaced the in-tree decoder.

The built-in mod menu (`third_party/raxu-menu`, shipped in every package's
`builtin\raxu-menu\`): Mod menu: Palmline by Raxu,
https://github.com/Raxu14/palmline (v0.2.0, commit 4f69e27), based on worldsmith by
worldsmithh, https://github.com/worldsmithh/WorldSmithTrainerVI;
GPL-3.0-or-later with the additional attribution term of GPL-3.0 section 7(b)
in its own `third_party/raxu-menu/NOTICE.md`, which binds every copy of it.
Raxu agreed that it is built in, with credit and a link. Some of the game
function ids it uses come from the NativeDB of ScriptHook VI
(https://github.com/modpapi/scripthook-vi), licensed under CC BY 4.0
(https://creativecommons.org/licenses/by/4.0/). What palmline changed in it
is listed in `third_party/raxu-menu/UPSTREAM.md`. The hashes of five story
characters' models in `crates/palmline-game/src/models.rs` (Vicki, Stefanie,
Cal, Brian, Dre'Quan) are facts taken from that menu's quick picks; their
names are ours, checked against those hashes.

The script commands added on 2026-12-12 to build 1.0.2.1's verified table
(`crates/palmline-game/src/commands.rs`, the rows after "commands for the built-in
mods") are named, with hash and handler, by VISE's native table (letilav0/VISE,
MIT, `profiles/natives.1.0.2.1.json`; its licence below); every entry and `movabs`
place was read again from the executable and is checked by a test against it.

Stability changes ported on 2026-12-12 (all GPL-3.0; each fitted to Palmline's code):
- nocx (wtalal7025/nocx, commit a1a6b5b): a root constant buffer the title
  left unset, or whose memory has no host copy, reads the buffer of zeros
  (`crates/palmline-gpu/src/draw/bind.rs`, `draw/roots.rs`).
- larp (larpcity, https://github.com/larpcity/larp): a panicking
  DirectStorage request fails instead of ending its worker (4c51d532, #4371,
  s3lverd); console lines that cannot be written no longer end the game
  (e59310e2, #2755, Thiago Diogo with ExzoTikStyle; `crates/palmline-core/src/out.rs`);
  a negative ray t min in the replacement shaders clamped to +0 (35746f06,
  #4871, montesbelosent-cloud); a mip level copied from upload memory outside
  the lock (13d9b4f1, #4448, owsware); `palmline tdr`, which shows and raises
  Windows' GPU timeout by hand (daf77783, #4990, Kevin Rojo); the removal
  report's lists bound by either barrier (398c650, #566, Arthur, as taken
  into hako6998/hako d30499e3).
- vodka-rdna (VGLALALA, after skuza-oss/vodka and SousaTrashBin/larp 747eec1):
  ray-tracing dispatches over structures nothing has built are dropped
  (48c2cb4); `PALMLINE_D3D12_DRED=hw`, page-fault data without breadcrumbs
  (4a4dec9, after skuza-oss/vodka a446760).
- Legend (fixafail/Legend): the present copy list keeps the shown texture
  alive (c30727f); the plane pass's view slots fenced (31a4125); a placed
  heap's out-of-memory pause ends when a heap is released (012b41d).
- clancy-larp (ka1qux): placed-buffer heaps recover from a transient
  out-of-memory (02fa805, larp #4620); textures placed in the alias pool are
  initialised before first use (6944a2d, 848fdc1; `PALMLINE_ALIAS_INIT`).
- larp-amd-9070xt (fredericogasparini), taking larp pull requests: no
  pipeline retries after a device loss (6151622, #4682, h1nt); refused host
  memory relieved and tried again (f90cf48, #5124, liam-mcelhaney122); a
  failed descriptor heap make tried again (c039a15, #4942, Saurabh Bhoir); a
  view heap shift keeps its buffer alive (045bf1f, #5468, yaro). With
  janderjann/larp-Maxx 9396d4f/d8103ce and CheatoOfficial/pascalvodka 146826e:
  out of memory keeps the pipeline blob.
- VIctory-xmem-RDNA3 (Tim van Oudheusden, chefulano): a pool scan's null
  bounds and the pool load phase serialised (b0e4d81, 5056558;
  `apps/palmline/src/hooks/title_guards.rs`, `PALMLINE_FWPOOL_GUARD`).
- Darner (trustno1-coder, TrustNo1's version): the frame-stall watchdog's
  break stepped over (ab62c477); the alias pool at 3 GiB of pages (3ac48252).
- VI-M (moritz-eckhard-nickel): the driver's background shader compiles
  switchable for a test (3e86a659, `PALMLINE_D3D12_BACKGROUND_OFF`, off by
  default); a small minidump beside the crash log (d77ec38c).

More changes ported on 2026-12-12 (all GPL-3.0; each fitted to Palmline's code):
- larp (gamingwithhomie/larp): an early CPU fence wait no longer makes the
  D3D12 device (88394f66, #6123, Logan); a texture read released mid-read
  gives its upload bytes back (aad14254, #3732, Zeref; with mythical's
  634b0af in ZerefDragnee1l/Schockgeber); queued XAsync work holds the call
  that scheduled it (9670f4c6, #4913, s3lverd); on NVIDIA under Wine, ray
  tracing builds wait for the position copies and structures that take
  updates are kept whole (2b581cc9, #6204, lysergia25); cached pipeline
  blobs checked before they are read (013de34, #3518, Zeref; also arshiatxd/
  miamiVice 99796bc); pixel shaders may keep the console's waterfall loops
  (2de369b, #5437, Imontlaji; `PALMLINE_PS_KEEP_WATERFALL`); lane-pair webs
  on every host (64dd250, #5459, Jake Lancaster); the DXIL bitcode writer
  writes bytes (f2cb0c1d, #4316, ilovetoscam); no usable D3D12 device stops
  the run with a message (99f0563, #6116, vanya890).
- miamiVice (arshiatxd): pipeline workers past the first two pause while
  memory is short (61de7c8, b61cc85; `PALMLINE_PIPELINE_RAM_FLOOR_MB`); the
  title's texture barrier sync NONE sent as ALL (50ba2ba, after jaxe
  251ce4f; `PALMLINE_BARRIERS_TITLE_SYNC_ALL`, off by default).
- Schockgeber (ZerefDragnee1l/freaky-larp): a barrier rewritten to COMMON
  orders the indirect read again (42edfd9).
- Amelo32/larp, taking larp pull requests: `write_if_changed` stages under
  a name of its own process (4e2e51ad, #3522, turnip; moving it into place
  is tried again while another program holds the file, after the idea of
  iamsandakelum/Ravana 1e10286 and 6380e49, written anew); saves: a torn
  manifest no longer displaces the last complete save, with a blob count
  beside it (18d1a60f, #5264, Kaan Koç; also in Schockgeber aa24b01), the
  kill-at-every-step test (9213ef43, #5133, liam-mcelhaney122, after
  VIctory, GPL-3.0-or-later) and the free-space check before unchanged blobs
  are copied (64c7f0d3, #3946, Youness El Alami).
- larp-amd-integration (pharos-off): pad input renews Windows' idle timers
  at most every 15 s, and a used pad that disconnects does not hand the
  game to the keyboard (88be20e, from larp-amd #968, #845, #564).

The SDK's command names (`crates/palmline-sdk/natives/`, generated into
`crates/palmline-sdk/src/natives.rs` by our own `natives/gen.py`) come from
the community native database (RAGEngineer & Contributors, MIT; its licence is
`natives/LICENSE-natives-database` and below) and from the commands sixm named
itself (traidy2222/sixm, `crates/larp-mod-api/natives/ours.json` at 9407a71,
and at 13f874f its seven vehicle commands and refined layouts,
GPL-3.0-or-later; where a comment named an earlier game of the series, it now
says "the previous game"). Where each command's handler lies in build 1.0.2.1
(`crates/palmline-game/src/native_catalog.tsv`) is sixm's survey of the
executable (`catalog.tsv`, same commit and licence); a place is used only
after the mapped image proved it by the handler's `movabs` of its hash. The
database's licence:

    MIT License

    Copyright (c) 2026 RAGEngineer & Contributors

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

Further credits of 2026-12-12 (all GPL-3.0 or GPL-3.0-or-later; each
fitted to Palmline's code; switches off by default unless said):
- larp (larpcity, https://github.com/larpcity/larp): readback copies bracketed
  by COPY_SOURCE (2447376c, #2259, Juliano Laranjeira); the upscaled render
  size kept within the lighting's 256 tiles (b6326a02, #6127, Jeff Mitchell);
  Ctrl at the wheel puts the phone away (8a86de91, #6034, mihalij with
  vanya890); the partial-wave shader tests (64dd250e, #5459, Jake Lancaster);
  the reaper bounded by entries, after the idea of f24b7cf1 and 8d4bc75d
  (ExzoTikStyle); menu input during the pipeline warm-up
  (`PALMLINE_MENU_INPUT_EARLY`, d132c7c1, ExzoTikStyle); the frame-generation
  midframe pacer (`PALMLINE_FG_MIDFRAME`, ef2e77cc, #5629, brutalizer69, with
  the reasoning of 5b16ba56, lysergia25); an empty `PALMLINE_LOG` read as
  unset (54ffb81e, #5312, Avttok); the relaunch handle and title arguments
  (9f925240, #4970), fread's overflow check (f42ed230, #4945) and the
  descriptor-slot refusal warning (d63d3e00, #4967), all three by Saurabh
  Bhoir; radio and headlight keys for older Classic profiles (d54186ec,
  #5869, vanya890); the mouse clip put back (f4c3c8ab, #3189, Jeff Mitchell
  with 0nezer0); AMD workarounds only for an adapter AMD's by name too
  (f3a7cd50) and pixel discards deferred before joined returns (0b5b5e33),
  both by lysergia25.
- miamiVice (arshiatxd/miamiVice): upscaler history reset on a size change
  (04a43b4); sign-bit abs/neg, exact rpi rounding and level-query coordinates
  (281cde9, a port of larp d09d7bbb by egemego); copy-queue uploads behind the
  host queues' work (`PALMLINE_COPY_BEHIND_QUEUES`, 50ba2ba, a port of jaxe
  251ce4f).
- larp-amd-integration (pharos-off): the drawn-pipelines list ages, at most
  6,000 kept (3408d50, larp-amd-fix); views of a superseded alias-pool
  placement made null (`PALMLINE_POOL_VIEW_RECLAIM`, 6e31e2b, TibixDev).
- Allan (LadrilloEnBici): RAM priority, a soft working-set floor
  (`PALMLINE_RAM_PRIORITY`, 9f06668).
- gen-larp (bo00fish): the benchmark and its "steady 30" verdict, Shift+F9
  (36df56f, bacdbad; `crates/palmline-gpu/src/overlay/bench.rs`).
- VIctoryLarp2077 (DeV2047real): the files the game opens, to
  `logs\files.log` (`PALMLINE_FILE_LOG`, 9a98578); the lookup's address from
  VISE's notes (letilav0/VISE, MIT, licence below).
- VIctory-xmem-lab (danfq, DanFQ, TrademarkPoIicy, goldfishdev): what the
  game's `Sleep(0)` does (`PALMLINE_YIELD`, ce9da11, 7c687bb); the card driver
  memory guard of `linux/run.sh` (`PALMLINE_GPU_GUARD`, 5ea8221, 128cb86).
- freaky-larp-d4r (Schockgeber): Proton under Snap's Steam (573b8a9,
  DekompileDisDih); Linux audio and pipeline-wait findings in the
  troubleshooting page (e199b2e, 2d56203, 7d8f3b4).

The built-in mods under `mods/` are ports, each with a NOTICE.md of its own:
`mods/lightbar` of lightbar by keiranross (GPL-3.0),
`mods/open-interiors` of open-all-interiors by AvixWinner (GPL-3.0; the location
hashes only), `mods/flying-cars` of FlyingCars by iMex6K (MIT, its licence
text in `mods/flying-cars/NOTICE.md`). `mods/speedometer` (the dashboard) is
our own; the name and argument layout of the fuel command it reads
(`GET_PETROL_CAPACITY_AND_LEVEL`) were first seen in worldsmith by worldsmithh
(GPL-3.0-or-later).

The multiplayer transport (`crates/palmline-net`) uses renet and
renet_netcode (Lucas Poffo and contributors, MIT OR Apache-2.0, used under
MIT).

Car radio (`crates/palmline-radio`, `apps/palmline/src/radio.rs`): our own
code. Where the game keeps the player's radio object, its vtable, the
player's vehicle, the radio-on byte and the current station
(`crates/palmline-game/src/hooks.rs`, `RadioState`) are facts taken from
c4k3ss's Spotify radio mod (c4k3ss, https://github.com/c4k3ss, MIT, Copyright
(c) 2026 c4k3ss) as tyuthesavage's Linux fork of it has them
(https://github.com/tyuthesavage, commit 6f5f68b, `asi/src/game.rs`); no code
of it is used, and we checked the places in the executable ourselves. The car
radio on the game's radio wheel (`apps/palmline/src/radio_menu.rs`,
`RadioMenu` in `crates/palmline-game/src/hooks.rs`) follows the same mod's
method (`asi/src/setup.rs`, `inject.rs`, `songs.rs`): a copy of an idle
station added to the wheel with a free station's row, the wave players'
first vtable entry with each tick's frames written over and raised by the
song's headroom, the outgoing carrier song silenced, and the song lines'
key helpers and text lookup answered with our own text objects; the places,
the station's reset fields and hashes are its facts, the code is our own. Its
own wheel icon (`apps/palmline/src/radio_menu/icon.rs`, `WheelIcon`) follows
the mod's `asi/src/icon.rs` method as well: the free station's icon key on our
row, and a texture made by the title's creation thunk over our pixels put
in that icon's slot once the game has loaded it; the functions, globals,
the icon's key and description are its facts (checked by us in the
executable where it has them), the code is our own.
The
two script commands with which "always" switches the game's radio off and on
again (`radio.rs`, `TURN_PLAYER_RADIO_OFF` / `_ON`) are named, with hash, by
VISE's native table (letilav0/VISE, MIT, `profiles/natives.1.0.2.1.json`; its
licence below), and what they do and how the game's own scripts call them is
OpenRage's reading of the executable (openragee/openrage, MIT, Copyright (c)
2026 OpenRage contributors, commit 5f5c0d5,
its merged table of native names); facts only, the
handlers are proven by their hash in the running image. Ideas
taken from geovannisz's spotify-radio-bridge (https://github.com/geovannisz,
GPL-3.0-or-later, commit 41cd6c2): the ReplayGain track gain from the tags,
and holding the radio while the game is paused. The radio's libraries:
symphonia 0.5.5 with its demuxers and decoders (Philip Deljanov and
contributors, https://github.com/pdeljanov/Symphonia, MPL-2.0, used
unmodified as a library), and what they use: encoding_rs ((Apache-2.0 OR MIT)
AND BSD-3-Clause, used under MIT and BSD-3-Clause), bytemuck (Zlib OR
Apache-2.0 OR MIT, used under MIT), bitflags, core_detect, extended,
multiversion_no_op, scopeguard and simdutf8 (each MIT, or MIT OR Apache-2.0
used under MIT). The loudness measurement follows ITU-R BS.1770.

Achievements (`crates/palmline-hle/src/modules/achievements.rs`,
`apps/palmline/src/achievements.rs`, `docs/achievements.md`): from Local
Achievements by Kindeeer (Kindeeer, https://github.com/Kindeeer,
GPL-3.0-or-later, Copyright (C) 2026 Kindeeer, `crates/larp-achievements`):
the strict JSON reading of the title's progress update with numeric ids and
the highest value per id, the progress file that is never written over when
none of its lines reads, the copies of the progress, the names file's format,
and the notices (their count, the one for all of them) and the list (tabs,
search, progress, unlock dates), drawn here in Palmline's own menu look. Its
two chimes (`apps/palmline/assets/achievements/chime.ogg` and `platinum.ogg`,
synthesised by Kindeeer for that mod, part of its GPL-3.0-or-later repository)
are bundled, re-encoded from Ogg Opus to Ogg Vorbis. That mod reads the body as
larpcity/larp #3313 (zorde23) found, and follows larpcity/larp #4686 (Lucy,
Amzi-01) for the notice, the list and the chime. The rest is our own code.

BCPack streams are decoded by the fast-bcpack crate 0.2.0 (Sergey Aksenov,
https://github.com/SergeAx/fast-bcpack, MIT OR Apache-2.0, used under MIT;
`crates/palmline-formats/src/bcpack.rs`), a fork of bcpack-rs by Ahmet
Dedeler (https://github.com/Ahmet-Dedeler/bcpack-rs, MIT). Its own notices
(`THIRD_PARTY_NOTICES.md` and the `LICENSE-*` files of the crate) credit
Microsoft's silicon-rans model tables (MIT), the BC2 reconstruction of
Xbox2Windows (MIT), a BC6H reconstruction by HolyRoses (MIT) and bcdec's BC6H
layouts (Sergii Kudlai, MIT or Unlicense). Its switch to the crate follows
larp 9791c96c (#3784, Sergey Aksenov with vanya890); the test streams with
GDK output come from Darner's BCPack regressions (TrustNo1, GPL-3.0-or-later).
The crate's licence:

    MIT License

    Copyright (c) 2026 Sergey Aksenov

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

The file overrides (`crates/palmline-modhost/src/overrides.rs`,
`apps/palmline/src/file_overrides.rs`, docs/modding.md section 8) follow VISE
(keiranross/VISE at commit e4d8087, a fork of letilav0/VISE): its folder
layout (`mods\<mount>\...`, `mods\stream\`) and the title functions and
addresses it hooks for build 1.0.2.1 (`docs/vfs-modding-guide.md`,
`docs/re-deep/rage9-fidevice-vfs-1.0.2.1.md`, `plugins/vise-vfs`), each
checked again against the executable; the code is written anew. VISE's
licence:

    MIT License

    Copyright (c) 2026 letilav0

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

The Raxu menu's data files (`apps/palmline/src/raxu_data.rs`,
`crates/palmline-game/src/raxu_data.rs`) are written in the formats that the
menus' own parsers read: Raxu's palmline (Raxu14, a fork of worldsmith) and
"worldsmith by worldsmithh" (worldsmith by worldsmithh and the worldsmith
contributors, GPL-3.0-or-later; its attribution term asks anyone who reuses,
ports or re-implements anything of it to credit "worldsmith by worldsmithh").
Only the formats were taken (columns, separators, what each column holds);
the code is our own. That the archives' data areas are zlib streams whose
resources carry their names follows ProjectLeonida-mandy's notes
(`docs/rpf.md`, `docs/resource_names.md`, GPL-3.0); the model store's count
and which files hold the names are our own reading. The files themselves are
made on the player's PC and never shipped.

Larger ports of 2026-12-12 (each fitted to Palmline's code):
- sixm (traidy2222/sixm, GPL-3.0-or-later; `docs/native-crash-guards.md`,
  `mods/sixm/src/native_guards.rs`, `crashfix.rs`, `code_patch.rs` at
  9407a71): the guards over an object already gone at the world's teardown
  and a ground check with no contacts list, their bytes, ways out and stub
  tests (`apps/palmline/src/hooks/title_guards.rs`, `PALMLINE_TITLE_NULL_GUARDS`).
- Ravana (iamsandakelum/ravana, Sandakelum Senevirathna, GPL-3.0-or-later):
  the placement of the title's threads by
  their priority on hybrid CPUs (6349648, with 2c750d2 and fa41ce9 read),
  written anew for Palmline's placement (`crates/palmline-hle/src/modules/placement.rs`,
  `PALMLINE_CORES_BY_PRIORITY`).
- LarpCity-1.3.1-AMD-XeSS (BeanStalknJimmy, GPL-3.0; f8d9dad, 8d9c5f3): Intel
  XeSS frame generation 2x with XeLL through Intel's swap chain, its ring of
  input copies and its place in the present (`crates/palmline-gpu/src/xefg.rs`,
  `dlssfg/intel.rs`, `host/present.rs`, `PALMLINE_XESS_FG`); its ABI declarations
  follow Intel's SDK headers in their first Rust form by MrEikka (jaxe) as
  ported by iceboerg00. The same design: Avennitro10's larpcity-xess-fg,
  LadrilloEnBici's Allan, Gatewayzero's larp-zer0-amd. Intel's libraries are
  not part of Palmline.
- larp (larpcity/larp, GPL-3.0; 51ad22ea, #6196 by ExzoTikStyle and vanya890 on
  #3913 by ZerefDragnee1l): instruction words and operands held inline instead
  of in a heap list each, and the registers an instruction reads listed once
  as they are found (`crates/palmline-shader/src/gfx10/`, `ir.rs`), with its
  test programs whose translations must keep their bytes
  (`crates/palmline-shader/tests/translation_parity.rs`).

Last ports of 2026-12-12 (each fitted to Palmline's code):
- larp (larpcity/larp, GPL-3.0): four shadow replacements count their
  denoise records on the ballot taken before the first-lane branch
  (62785bee, #3958, Hoernchen); `v_dot4_i32_i8` and `v_dot4c_i32_i8` lowered
  as byte extracts and float multiply-adds (9e562c07, #5590, Ueslii with
  ExzoTikStyle, from the VIctory rdna1 fork); the title's 1D tiling probe of
  format 0 gets a texture computer (342140d2, #6248, mihalij).
- VIctory-xmem-RDNA3 (Tim van Oudheusden, GPL-3.0): a removed device's fence
  value (u64::MAX) counts as lost, not as completed, before results are
  landed or lists and buffers reused (7b2adf2, Tommie Hansen; written for
  Palmline's queues in `crates/palmline-gpu/src/completion.rs`).
- sixm (traidy2222/sixm, GPL-3.0-or-later; `crates/larp-net/src/portmap.rs`
  and `portmap_tests.rs` at 13f874f): the host's UPnP port forward on its own
  router (`crates/palmline-net/src/portmap.rs`, `PALMLINE_MP_UPNP`), with a
  plain-std HTTP client of ours in place of `ureq`.

Title-input and stability ports of 2026-12-12, part g (all GPL-3.0; each
fitted to Palmline's code; switches off by default unless said):
- pascalvodka (CheatoOfficial/pascalvodka), taking larp pull requests: a
  DirectStorage file read's range checked before its size is allocated
  (7d30c8c, #5914, Yahia Kemari; also vyvd-dev/larp-vyvd 4dec415); a block
  header checked before XMemFreeDefault frees by it (981f92c, Ausbloke, the
  form of #4929 without a registry); physical map spans that overflow refused
  (87f5879, #3944, Assaf112).
- VIctory-Best (fasolka092/victory-best, after VIctory-NVIDIA 088fc4dc): the
  blocks a faulting thread's stack lies in are never guarded (d3f1187c;
  `PALMLINE_GUARD_STACKS`, on by default); the game's package folder
  read-only to the game (2d1209c2, a port of VIctory 703635cb;
  `crates/palmline-hle/src/modules/files/readonly.rs`,
  `PALMLINE_PACKAGE_READONLY`, on by default); presents shown at an even
  pace (2bb803f7 by thatblend, from VIctory-NVIDIA 0484229c;
  `crates/palmline-gpu/src/host/pace.rs`, `PALMLINE_PRESENT_PACE`).
- larp-vyvd (vyvd-dev, taking larp pull request 6031 by vanya890): a present
  lets only its own queue past unmet waits (3109bdd;
  `PALMLINE_PRESENT_OWN_WAITS`).
- ArgenLARP (bashhie/argenlarp): card-memory reservations kept with the
  figures they were made against, under one lock (d58d51c).

Evening ports of 2026-12-12, part h (all GPL-3.0 or GPL-3.0-or-later; each
fitted to Palmline's code; switches as said):
- larp (larpcity/larp, GPL-3.0; cf0996a2, #1586, mihalij with ExzoTikStyle
  and vanya890): a panic in a shader's translation is caught and kept as a
  shader that does not translate, a panic in a pipeline's making publishes
  it as not made and wakes its waiters, and the translator's thread-local
  switches are set back on the unwind (`crates/palmline-shader/src/scope.rs`).
- larp (larpcity/larp, GPL-3.0; 134918fa, #6276, Yahia Kemari with vanya890):
  the host copies' heap let go for a new one is dropped after the lock that
  guards the heaps, not under it, and a mip read's buffer is zeroed before
  the mips' lock; Palmline also makes the new heap after that lock.
- vodka (skuza-oss/vodka 0.7.0, ad61e45, GPL-3.0-or-later; #931): the
  reflections' quality takes effect at the next start instead of by a live
  frame reset, with a test of a change in play in both directions.
- VI-M (moritz-eckhard-nickel/VI-M, GPL-3.0; 53398768, after vodka bc10254 by
  skuzadev): the title descriptor records' write stripes 64 -> 4096, with the
  slot's higher bits folded in.
- Darner (trustno1-coder/Darner, GPL-3.0; 698373f4 and adcd2c6a,
  trustno1-coder): a fence value already reached sets the event or ends the
  wait without the fence's lock; the frame-event wait sleeps all but its
  last 1.5 ms and spins to a deadline counted from the clock's sample.
- LinkoArts build (linkoovosh/LinkoArts-build, GPL-3.0; abf10db7, 0.48.3,
  linkoovosh): a pad's reading counts as use only within 2 s of its last
  change, so a pad held still off its rest (a wheel's pedals, a flight
  stick, a drifting stick) no longer keeps the keyboard and mouse off.
- LinkoArts build (linkoovosh/LinkoArts-build, GPL-3.0; e06f309c, 0.48.3,
  linkoovosh): frame generation's count held to what the main display's
  refresh can show while the title keeps 30 frames a second, for every
  generator that picks a count (`PALMLINE_FG_ANY_RATE=1` lifts it).
- vodka (skuza-oss/vodka 0.7.0, ad61e45, GPL-3.0-or-later; its trimmer first
  in vodka 0.3.0, which names GIMZZY v3.0.0, GPL-3.0-or-later): NVIDIA's
  shader cache views taken out of the process's working set by
  `VirtualUnlock`, found by one region query per allocation
  (`crates/palmline-gpu/src/drivercache.rs`, `PALMLINE_DRIVER_CACHE_TRIM`,
  on by default).
- vodka (skuza-oss/vodka 0.7.0, ad61e45, GPL-3.0-or-later; the structured
  program by jstBRA, larpcity/larp #5603, 9e7b1c3c48, and ly05010419,
  vodka #939): the structured tiled shadow program
  (`shaders/replace/191ecaed66eea3b1.compute.hlsl`), taken at `-O3` on
  Blackwell with the 616 to 620 drivers too, by a first-line marker.

Credits of 2026-12-13, part k (AMD first; all GPL-3.0 or GPL-3.0-or-later;
each fitted to Palmline's code; switches as said):
- larp-amd-rdna2 (trinityforever15/larp-amd-rdna2, GPL-3.0; 8d0b95e2, a
  cherry-pick of a8ce2083, TrinityForever15; the hang it fixes also seen in
  Hdpjiax/VICE-CORE 0b4b21a7 and 76b3da13): the empty top level holds one
  instance of a one-triangle bottom level far past any ray's reach, not none
  (`crates/palmline-gpu/src/rt/setup.rs`, `PALMLINE_RT_EMPTY_TOP`, on by
  default on every card).
- ReVictory-RDNA (VGLALALA/ReVictory-RDNA, GPL-3.0; 5f4ccf7e, VGLALALA),
  larp-amd (iceboerg00/larp-amd, GPL-3.0; 7fdb03ca), larp-amd-9070xt
  (fredericogasparini/larp-amd-9070xt, GPL-3.0; 305f68a3, Fred) and
  VIctory-MA (MahanYTT/VIctory-MA, GPL-3.0; 3a7ddad3, MahanYTT): FSR 3.1 by
  default on AMD cards; Palmline keeps the newest on RDNA 4, told by the
  card's PCI device id (`crates/palmline-gpu/src/ffx.rs`,
  `PALMLINE_FSR_VERSION`, `PALMLINE_FSR_FG_VERSION`; `newest` restores the
  runtime's pick).
- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0; aa1e59c, VGLALALA, after
  port-gellhorn gellhorn-050 387dc775): the dispatches that trace are held
  back for the first frames that trace and again after a stretch without
  (`crates/palmline-gpu/src/rt/hold.rs`, `PALMLINE_RT_HOLD_FRAMES`, 60 on AMD
  cards, 0 on others).
- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0; 18c5722, a cherry-pick of
  4af7e5d4, slashkeyvalue): a ray query's committed-hit getters read only
  behind a hit, now on by default on AMD cards as well as Intel's
  (`PALMLINE_RT_HIT_GUARD`; Palmline's guard itself from YXC0915/larp-arc
  1200e97).
- larp-amd-integration (pharos-off/larp-amd-integration, GPL-3.0; 6a388b94,
  LeagueRaINi; the same fix in VGLALALA/vodka-rdna 1d86ea3, VictoryX
  07d698e and larp pull request 1026): a test made again behind a join of
  "not found" constants folded on AMD hosts, around an RDNA 3 compiler
  miscompile (`crates/palmline-shader/src/emit/bitcode/opt.rs`
  `Module::thread`, `PALMLINE_REPEATED_TESTS`, with its three tests).
- larp-amd-integration (pharos-off/larp-amd-integration, GPL-3.0; ce81c4a4,
  shadowdev): every candidate loop of 20 ray-query replacement shaders also
  ends after 4095 candidates, as a finished walk (`shaders/replace/`; their
  heap, Intel and opaque-ray builds are made from the same sources).
- larp (gamingwithhomie/larp, GPL-3.0; 90b83a4a, DixonEurAnoos): every
  structure build into the title's memory bounded by the range the title
  gave it, not only by a reserved block's span
  (`crates/palmline-gpu/src/rt/record.rs`).
- larp-amd-mix (unluckiestly/larp-amd-mix, GPL-3.0; 64eb86eb, unluckiestly):
  the compiler guard also catches an indirect call to null from
  `amdxc64.dll` (`crates/palmline-gpu/src/pipeline/make/guard.rs`,
  `PALMLINE_COMPILER_GUARD`).
- larp (larpcity/larp, GPL-3.0; 45ed524c, #6294, Yahia Kemari): `v_permlane`
  counted among the instructions that need the console's wave size and lane
  order, with its two tests (`crates/palmline-shader/src/emit/lower/setup.rs`).

Credits of 2026-12-13, part l (all GPL-3.0 or GPL-3.0-or-later; each fitted
to Palmline's code; switches as said):
- Flint-VI (VexFlint/Flint-VI, GPL-3.0; 57aaa3f6 and 66330d53, Vex): the
  upscaler's frame reset is asked for only once the title's render phases
  are built, with its tests (`crates/palmline-gpu/src/dlss.rs`
  `reset_due`; on every card, no switch).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0; 5134114, ka1qux): FSR frame
  generation does not call the runtime once the host device is gone, nor
  make a context for an empty picture (`crates/palmline-gpu/src/fsrfg.rs`;
  on every card, no switch).
- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0; e48536b, VGLALALA, after
  larp-amd pull request 419): on AMD cards a descriptor joined after a
  per-lane skip keeps a per-lane handle instead of the wave-wide retry,
  with its test (`crates/palmline-shader/src/emit/lower/descriptors.rs`
  `split_join`, `PALMLINE_AMD_SPLIT_JOINS`, on for AMD cards only).
- LinkoArts-build (linkoovosh/LinkoArts-build, GPL-3.0; e0d44881,
  linkoovosh; larp pull request 6419): a rebuild of a set's 48-byte
  graphics record waits while the title's record pool is empty instead of
  writing at address 0, heap feed on or off, with its tests
  (`apps/palmline/src/heap_events.rs` `record_rebuilt`, the pool's free
  list in `crates/palmline-game/src/hooks.rs`; on every card, no switch).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0; df5c08d, ka1qux): an aliasing
  or unordered access barrier on one of Palmline's own textures (or a
  depth texture's colour twin) keeps the texture until its list is reset
  (`crates/palmline-gpu/src/list/barriers.rs` `host_barrier`; on every
  card, no switch).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0; 0149d09, ka1qux): the copy
  queue's later writes to a streamed-geometry buffer wait for the
  unmapping of its idle chunks, as for a mapping
  (`crates/palmline-gpu/src/sparse.rs` `send`; on every card, no switch).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0; a9bd049, ka1qux): a view
  without a resource that the title asks for again outlives its turn
  once before it is freed, with its test
  (`crates/palmline-gpu/src/descriptor.rs` `Views::entry_kept`; on every
  card, under `PALMLINE_OWNERLESS_VIEWS`'s cap).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0; f903b8d, ka1qux): a barrier's
  subresource range names only subresources of its texture, with its test
  (`crates/palmline-gpu/src/resource/host_texture.rs`
  `subresources_named`, used by `HostTexture::stated` and the depth
  twin's copy in `crates/palmline-gpu/src/host/plane.rs`; on every card,
  no switch).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0; 50eb1f7, ka1qux; the same
  race as larp pull request 6285, aef59fad, ExzoTikStyle): a rectangle
  draw's vertices read at submission from a piece's system copy only while
  that piece is still the one looked up, and the streaming allocator
  releases a block's pieces before it gives the block back
  (`crates/palmline-gpu/src/pieces.rs` `LivePiece`,
  `crates/palmline-gpu/src/draw/draws.rs`, `crates/palmline-gpu/src/pager.rs`
  `unblock`; on every card, no switch).
- radeonvi (andbal23/radeonvi, GPL-3.0; 3d1cb91, Andbal23; from
  freaky-larp 4a7568f and larp pull request 2068): a VOP3 `v_cmpx` is
  decoded as writing EXEC only, with its test
  (`crates/palmline-shader/src/gfx10/fields.rs`; on every card, no switch).
- VIctory-4090 (MrHuangJser/VIctory-4090, GPL-3.0; 7661ac9c, the image
  address part, MrHuangJser): a plain `image_sample_d` with `a16` takes
  32-bit gradients, only `_g16` opcodes pack them, in the decoder and the
  lowering, with its test (`crates/palmline-shader/src/gfx10/fields.rs`
  `image_addr_dwords`, `crates/palmline-shader/src/emit/lower/image.rs`;
  on every card, no switch).
- larp (larpcity/larp, GPL-3.0; 22e84b85, #6448, Yahia Kemari):
  `PALMLINE_KEPT_MIPS_MB` is a runtime-only switch that keeps the warm
  pipeline manifest when it changes, with its test rows
  (`crates/palmline-gpu/src/pipeline/manifest.rs` `RUNTIME_ONLY`).
- larp-amd (iceboerg00/larp-amd, GPL-3.0; 3b762b7, the hold's watchdog
  only): a hold for pipelines in which none is made for three minutes
  ends with a warning and the title goes on, with its tests
  (`crates/palmline-gpu/src/pipeline/make/hold.rs`,
  `PALMLINE_HOLD_STUCK_S`, 180 s on every card, `0` off).
- larp-6800xt (ayphex/larp-6800xt, GPL-3.0; 6922b14, Ayphex): on AMD cards
  typeless sRGB-family host textures are made castable to their family's
  typed formats, for delta colour compression of their sRGB views, with
  its tests (`crates/palmline-gpu/src/formatviews.rs` `casts_for`,
  `PALMLINE_AMD_SRGB_CASTS`, on for AMD cards only).

Credits of 2026-12-13, part m (pipelines and frame pacing; all GPL-3.0 or
GPL-3.0-or-later, read in Amelo32/larp, which merges larpcity/larp; each
fitted to Palmline's code; switches as said):
- larp (larpcity/larp, GPL-3.0; #5928 63302cab and #5926 c01b04f3,
  ExzoTikStyle; with 2926453d, mihalij): the pipeline warm manifest is
  keyed by the sources a translation and a pipeline's description follow
  from (`crates/palmline-gpu/pipeline-sources.txt`, hashed by
  `crates/palmline-gpu/build.rs` and `build/identity.rs`), this crate's
  dependencies in `Cargo.lock`, the compiler and the build's
  configuration, not by the program file's hash; the translation settings
  are one function shared with the shader cache
  (`crates/palmline-gpu/src/shader_cache.rs` `settings_digest`); the file
  keeps each part's digest so a start says what changed; with the test
  that keeps the source list honest
  (`crates/palmline-gpu/tests/pipeline_sources.rs`) (on every card, no
  new switch; `PALMLINE_WARM_MANIFEST` as before).
- larp (larpcity/larp, GPL-3.0; 47cffcc3 and 4b92c07c, mihalij; 14621a83,
  vanya890; f882d559, #5003, Saurabh Bhoir): `PALMLINE_ALIAS_SHARE`, the
  pacing, present and copy knobs larp lists and `PALMLINE_DSP_REVERB` and
  `PALMLINE_SUBRENDER_WORKERS` keep the warm manifest, the runtime-only
  lists are slices, and Palmline's own audio, radio, start, mod and
  multiplayer switches join them, with a test that none of the input and
  play switches is read where a pipeline is made
  (`crates/palmline-gpu/src/pipeline/manifest.rs`; no new switch).
- larp (larpcity/larp, GPL-3.0; #1844 ee38f881, Paulo Santana; #2993
  77482fb1, KelboLive; #1552 25aca61e, Lesloo, the idea of the line): a
  pipeline made while a title thread waited for it counts as made in play
  whichever thread made it, marked by the waits that do wait; the hold's
  last line says whether the start reused the blobs on disk; the line of
  times between presents counts the pipelines made in play, with tests
  (`crates/palmline-gpu/src/pipeline/blobs.rs` `in_play`,
  `pipeline/make/waits.rs` `waiting_for`, `pipeline/make/hold.rs`
  `start_kind`, `crates/palmline-gpu/src/host/meter.rs`; on every card,
  no switch).
- larp (larpcity/larp, GPL-3.0; #4355 15e1720e, s3lverd; #6120 75d6c439,
  Jeff Mitchell): an empty entry of the conversion cache is a miss and is
  converted again instead of served (`crates/palmline-pipeline/src/cache.rs`
  `is_usable`; the per-entry sync of #4355 is not taken); a line of
  `warm-bad.txt` is written in one write on a line of its own, so a line
  cut off by a run that ended does not swallow the next entry, and a
  failed write warns (`crates/palmline-gpu/src/pipeline/make/guard.rs`
  `append_line`), with tests (on every card, no switch).
- Amelo32/larp (GPL-3.0; 971a0121 on its branch merge-upstream, Amelo32,
  committed as "local build"): Streamline's swap chain presents on a
  direct queue of its own, made through the device proxy, which waits
  on the card for the frames' queue before each present, so frame
  generation's hold on the presenting queue does not fall on the next
  frame's lists; frame generation's depth and motion vector copies
  alternate between two sets meanwhile
  (`crates/palmline-gpu/src/slfg.rs` `present_queue`,
  `crates/palmline-gpu/src/host/present.rs`,
  `crates/palmline-gpu/src/dlssfg/inputs.rs`; NVIDIA with Streamline's
  frame generation only; `PALMLINE_SL_PRESENT_QUEUE=0` for the frames'
  queue as before).
- Amelo32/larp (GPL-3.0; dc9bcafb and 221ed5b3 on its branch
  merge-upstream, Amelo32, committed as "local build"): Streamline's frame
  generation is given the frame's colour without the interface, tagged as
  DLSS-G's `HUDLessColor` where it is the back buffer's size: the capture
  in front of the interface composite runs while frame generation is
  asked of Streamline, and where the interface is a plane over the first
  and the first is copied whole, the first plane is tagged
  (`crates/palmline-gpu/src/hudless.rs` `wanted`,
  `crates/palmline-gpu/src/slfg.rs` `before_present`,
  `crates/palmline-gpu/src/host/present.rs`; with a test; NVIDIA with
  Streamline's frame generation only; `PALMLINE_FG_HUDLESS=0` leaves it
  out as for the other frame generations).
- Amelo32/larp (GPL-3.0; 44bf2309 on its branch merge-upstream, Amelo32,
  committed as "local build"): with `PALMLINE_CARD_TIMES` the line of
  presents sent ahead, with the swap chain's Present call times, and the
  card's clock line are logged at info
  (`crates/palmline-gpu/src/host/card_clock.rs`; diagnostics only; the
  counts of sends that waited behind a Present holding the graphics
  queue's lock are not taken, as Palmline holds no lock at the Present).
- Amelo32/larp (GPL-3.0; 0e0b19cf, Amelo32, committed as "local build";
  after Bad3r/larp 029e0ced, GPL-3.0): a jitter, motion vector scale or
  frame time that is not finite (or a frame time below 0, a scale of 0)
  never reaches NGX or the frame generation after it; the pre-exposure was
  already made sound (`crates/palmline-gpu/src/dlss.rs` `sound_jitter`,
  `sound_vectors_scale`, `sound_frame_ms`; with a test; NVIDIA's DLSS
  only, no switch).

Credits of 2026-12-13, part v (from skuza-oss/vodka, GPL-3.0-or-later; each
fitted to Palmline's code; switches as said):
- vodka (skuza-oss/vodka, GPL-3.0-or-later; 7e28100 and its test 8e08d4f,
  VGLALALA, after iceboerg00/larp-amd 5414ec2): a branch on the negation of
  a condition goes on the condition with its ways exchanged, around an AMD
  compiler fault that cost the shadow tile classifier its sunlight
  (`crates/palmline-shader/src/emit/bitcode/opt.rs`
  `Module::branch_on_plain_conditions`, `PALMLINE_PLAIN_BRANCHES`, on for
  AMD cards only; with tests).
- vodka (skuza-oss/vodka, GPL-3.0-or-later; 11a5c0c, VGLALALA): a switch
  that commits owned copies on their own instead of placing them in shared
  heaps (`crates/palmline-gpu/src/ownedslab.rs`, `PALMLINE_COPY_SLAB`,
  on by default).
- vodka (skuza-oss/vodka 0.7.0, ad61e45, GPL-3.0-or-later; after
  rinsrevenge's #385): a run whose window is destroyed with no other to
  take its place ends through the title's own ending instead of going on
  without a window (`crates/palmline-gpu/src/host/present.rs`
  `on_window_gone`, `crates/palmline-hle/src/modules/lifecycle.rs`
  `window_gone`; with tests; no switch).
- moistman7/larp (GPL-3.0-or-later; c1456677, 6a598929, fc34fd22, a6d46f63,
  812b9b22, 534200f2), after vodka 0.5.2 (skuza-oss/vodka) and the thin
  lists of ReVictory-RDNA3 (VGLALALA, GPL-3.0): list calls written down and
  translated by threads of ours, with the objects a recording names held
  until it is translated and the global tables' rewrite locks
  (`crates/palmline-gpu/src/list/thin.rs`, `list/thin/adapt.rs`,
  `PALMLINE_DEFER_LISTS`, on by default since 2026-12-20; with tests).

Further credits (crash, hang and flicker fixes, ray-tracing hangs on AMD
cards, the world's load and a lock, memory, audio, saves, pad rumble, the
HUD on ultrawide screens and frame generation; each fitted to Palmline's
code; switches as said):
- JLVI (Alekesiii/JLVI, GPL-3.0-or-later; 0.5.2 and 0.6.1, f2c707c,
  `crates/larp-gpu/src/sparse.rs`): idle chunks of ray tracing's reserved
  buffers are no longer mapped to NULL while their buffer lives, and an
  ended buffer's only once its submissions have finished and some frames
  have passed (`crates/palmline-gpu/src/sparse.rs` `Defer`,
  `PALMLINE_RT_DEFER_UNMAP`, `never` by default; with tests). JLVI's
  diagnostics of the tile operations (`rtdiag.rs`) are not taken.
- JLVI (Alekesiii/JLVI, GPL-3.0-or-later; f2c707c, after the loop budget
  of larpcity/larp #3007; `crates/larp-shader/src/emit/loop_budget.rs`,
  `crates/larp-shader/src/emit/bitcode/loop_budget.rs`): one count of the
  loop passes per compute invocation, shared by all its loops, on top of
  each loop's own limit; lane pairs carry it, programs with a group barrier
  after such a loop are translated without it
  (`crates/palmline-shader/src/emit/loop_budget.rs`,
  `crates/palmline-shader/src/emit/bitcode/loop_budget.rs`,
  `PALMLINE_SHADER_LOOP_BUDGET`, 65536 by default, `0` turns it off; with
  tests). The way JLVI keeps it out of the shader cache's identity is not
  taken; the budget is part of the cache key here.
- MiniXS (Androtim/MiniXS, GPL-3.0-or-later; c540b15, #430,
  `crates/larp-gpu/src/cullfirst.rs`), after DropItLikeItsHot's
  `DILIH_CULL_FIRST` (`cullwatch`, GPL-3.0-or-later): the title's culling
  chain on the card (depth pyramid, count resets, meshlet culling) is known
  by its programs' names, waited for however long its pipelines take and
  never skipped by `PALMLINE_SKIP_PIPELINES`
  (`crates/palmline-gpu/src/cullfirst.rs`, `PALMLINE_CULL_FIRST`, on by
  default; with tests).
- skuza-oss/vodka (GPL-3.0-or-later; v0.7.0, ad61e45,
  `crates/larp-loader/src/parachute_guard.rs` and its call in the crash
  handler): the parachute stage's one null call of the title's script on
  the Series X 1.0.2.1 executable is recovered, the script going on in the
  branch it has for a missing object
  (`crates/palmline-loader/src/parachute_guard.rs`,
  `PALMLINE_PARACHUTE_GUARD`, off by default; with its test).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0-or-later; 14b3133,
  `crates/clancy-gpu/src/rt.rs`): a top level rebuilt in place, or replaced
  by a build or copy, keeps the bottom levels and the span it held until
  the list of the new record and every submission before it have finished;
  the first of the layer's decode and instance passes waits behind a
  barrier on all resources (`crates/palmline-gpu/src/rt/structures.rs`
  `put_on`, `rt/views.rs`, `rt/record.rs`, `rt/calls.rs`; no switch, a
  lifetime and ordering fix; with a test).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0-or-later; fda86e8 and 520ef39,
  `crates/clancy-gpu/src/rt.rs`): the instance pass gives an instance whose
  transform is no number, infinite, past 1e10 or flattened to nothing
  mask 0 and the identity, and a test switch masks every instance
  (`crates/palmline-gpu/src/rt/shaders.rs` `INSTANCES`, `rt/setup.rs`;
  the guard always on, `PALMLINE_RT_NO_HITS` off by default; with tests).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0-or-later; 34c733f,
  `crates/clancy-shader/src/emit/rayquery.rs`,
  `shaders/replace/ray_safe.hlsli`): rays whose origin or direction is past
  1e10 or whose direction goes nowhere are not traced, in the translator's
  queries and, through `ray_safe`, in every replacement that traces
  (`crates/palmline-shader/src/emit/lower/rayquery.rs`,
  `shaders/replace/ray_safe.hlsli` and the replacements; no switch, a
  bound; with tests).
- clancy-larp (ka1qux/clancy-larp, GPL-3.0-or-later; 0c811d1,
  `crates/clancy-gpu/src/descriptor.rs`, `descriptor/host.rs`): a title
  view heap let go keeps its host heap until the submissions running have
  finished, and a slot made null lets go of what it showed last
  (`crates/palmline-gpu/src/descriptor.rs`, `descriptor/host/slots.rs`;
  `PALMLINE_HEAP_RETIRE`, unset: Intel and AMD; with a test).
- ravana (iamsandakelum/ravana, GPL-3.0-or-later; e56304a, the buffer
  slots form of `crates/ravana-programs/src/lower/descriptor.rs`) and larp
  (larpcity/larp, GPL-3.0-or-later; PR #6700 by vanya890, typed null views
  for missing heap buffers, after #4294 by Bruno Magalhães / ExzoTikStyle):
  on an AMD card a buffer access through a view picked from the view heap
  reads a null buffer view of its kind where the host's table of strides
  gives the slot no buffer view (`crates/palmline-shader/src/emit/lower/
  descriptors.rs`, `lower/buffer.rs`, `emit/shader.rs`; host views in
  `crates/palmline-gpu/src/descriptor/host/new_heap.rs`, `null_views.rs`;
  `PALMLINE_AMD_BUFFER_SLOTS`, on for an AMD card; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 8f9c7e96, PR #6845 by
  gamingwithhomie): the world's load stops reading the commit guard once
  its cap is reached, and the system's commit is read through
  `GlobalMemoryStatusEx` (`crates/palmline-gpu/src/pipeline/make/
  world_load.rs`, `host.rs`; with a test).
- larp (larpcity/larp, GPL-3.0-or-later; d1393cc2, #1260 by Mae McConigly
  with vanya890): whether the title's views show a range is read without a
  lock from a published list of their joined spans, aliases are found
  through a per-section index of views, and the copy steps' thread-local
  notes are kept only in diagnostics builds (`crates/palmline-gpu/src/
  titleviews.rs`, `safecopy.rs`; with tests).
- neovi (Dracu0/neovi, GPL-3.0-or-later; 8a7160c by Dracu0, the
  card-copy barrier coalescing of `crates/larp-gpu/src/host.rs`,
  `barriers.rs`): the copies of a bind's constants into a list's buffer on
  the card share one leading barrier pair and one transition back to the
  read states at the bind's end (`crates/palmline-gpu/src/host/deferred.rs`,
  `draw/bind.rs`; `PALMLINE_CARD_COPY_GROUP`, on by default; with a test).
- larp (larpcity/larp, GPL-3.0-or-later; 0eae07b8, #1955 by HolyRoses,
  adapted from the audio work of DavidDsz and LionelDerBoven in #763 and
  #1143): APU streams and XMA voice buffers are kept across activations
  and reused, with the decoder history and converter state reset
  (`crates/palmline-hle/src/modules/apu.rs`, `modules/audio.rs`; with
  tests).
- yotikz (Kosko4578/yotikz, GPL-3.0-or-later; 0846d64, the `tiles_send`
  part of `crates/yotikz-gpu/src/host.rs`): off NVIDIA, new tile mappings
  of reserved buffers go behind the copy queue's writes sent so far
  (`crates/palmline-gpu/src/host/submit.rs`; no switch; with a test).
- larp (larpcity/larp, GPL-3.0-or-later; 25f5fdf8, PR #6886 by
  ExzoTikStyle): a creation of the world's load takes its place to keep
  under the queue lock a worker lets a made pipeline go under, so one that
  comes while a worker makes the pipeline for its blob keeps it; a
  pipeline not made or let go gives its place back, one that cannot be
  made takes none (`crates/palmline-gpu/src/pipeline/make.rs`,
  `make/world_load.rs`, `make/creation.rs`, `make/guard.rs`; no switch,
  under `PALMLINE_KEEP_WORLD_LOAD`; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 82638cdb, PR #6889 by
  ExzoTikStyle): a copy into a texture's readback buffer holds its source
  texture until the submission it was sent with has run, and a released
  texture's queued first copy is taken out before its host copy is retired
  (`crates/palmline-gpu/src/copyback.rs`, `copyback/buffers.rs`,
  `resource/creation.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 1867825f, PR #6885 by
  ExzoTikStyle): a recording thread that ends gives its unused staging
  slots back and ends its set of views; the sweep keeps only weak
  references to the threads' own and prunes those gone
  (`crates/palmline-gpu/src/descriptor/stage.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 34e3c363, PR #6911 by
  ExzoTikStyle): on a discrete card the PC's memory shared with the card
  is read with the card's own; with it in its last twentieth and the
  card's use at three quarters, copies of title memory stop going to the
  card (one may still cross into four fifths), the empty texture heaps
  kept drop to the least and the streaming pressure counts it
  (`crates/palmline-gpu/src/cardmem.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; ed28be4c, PR #6894 by
  gamingwithhomie, after skuza-oss/vodka bc10254 by skuzadev): a DLSS
  feature's render size is held to its output and never below the
  dispatch's render size (`crates/palmline-gpu/src/dlss.rs`; no switch;
  with a test). The pre-exposure guard of the same PR was in Palmline
  already.
- larp (larpcity/larp, GPL-3.0-or-later; 3297eaff, PR #6870 by Logan):
  on an ultrawide picture the HUD's radar group ends at the round
  background of the health badge, so the badge and its heart stay with
  the health bar (`crates/palmline-gpu/src/draw/fixed.rs`; with the HUD at the edges or
  scaled; with a test).
- larp (larpcity/larp, GPL-3.0-or-later; 411f3c98, PR #6901 by
  ExzoTikStyle): late partial MEM_COMMIT inside 64 KiB XMem placeholders,
  checked against the allocation, rolled back in reverse order on failure
  with the Win32 error kept (`crates/palmline-hle/src/modules/xmem.rs`;
  no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; a447411c, PR #6905 by
  ExzoTikStyle): XGameSave blob reads are bounded to the opened size and
  refuse blobs that change length meanwhile
  (`crates/palmline-hle/src/modules/xgamesave.rs`; no switch; with
  tests).
- larp (larpcity/larp, GPL-3.0-or-later; d48a918f, PR #6906 by
  ExzoTikStyle): XMA quantisation step boundary and early end of stream
  (`crates/palmline-formats/src/xma.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 4a1da8f8, PR #6861 by
  ExzoTikStyle): pad haptics resume after a reconnect and refuse stale
  mixer frames (`crates/palmline-hle/src/modules/gameinput/haptics.rs`;
  under PALMLINE_DS_HAPTICS as before; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 5584e09d, PR #6857 by Logan):
  the screen-edge radar keeps 16:9 proportions on ultrawide outputs
  (`crates/palmline-gpu/src/hud_layout.rs`; with the HUD's screen-edge
  setting as before; with tests).
- DarlingLucia (Praisser/DarlingLucia, GPL-3.0-or-later; a969fd3, the
  idea of `crates/larp-gpu/src/pipeline/manifest.rs`'s longer lists): 14
  more runtime-only switches, the HDR setting and the console setting
  are left out of the warm pipeline manifest's identity, only those
  Palmline has and none a pipeline's description reads
  (`crates/palmline-gpu/src/pipeline/manifest.rs`; with a test).
- larp (larpcity/larp, GPL-3.0-or-later; e6a95615, PR #6887 by
  ExzoTikStyle): ray tracing structure builds choose an update or a full
  build, the bytes written and the source from the structure standing at
  recording time, under the map's lock; a full build that outgrew its
  reserved span but fits the title's range takes a larger span once; an
  update reuses its source's decoded indices only while that exact cache
  still stands, else decodes its own; refused builds end their structure
  in call order so an earlier update keeps its source and compacted size,
  and builds of one level are recorded together so instance tables see
  preceding removals; empty packed geometries are not decoded and point
  at a live buffer (`crates/palmline-gpu/src/rt/record.rs`, `rt/calls.rs`,
  `rt/blocks.rs`, `rt/inputs.rs`, `rt/passes.rs`; no switch; with
  tests).
- larp (larpcity/larp, GPL-3.0-or-later; 4096bfc2, PR #6863 by
  ExzoTikStyle): MVFG sized from the motion grid with a depth scaling
  pass, replaced history pairs retired after their list
  (`crates/palmline-gpu/src/mvfg.rs`, `crates/palmline-gpu/src/dlssfg.rs`,
  `dlssfg/frames.rs`, `dlssfg/inputs.rs`, `dlssfg/streamline.rs`,
  `dlssfg/features.rs`; with MVFG frame generation as before; with
  tests).
- larp (larpcity/larp, GPL-3.0-or-later; 7137b9c9, PR #6869 by
  ExzoTikStyle): swap chain changes wait until Streamline has switched
  frame generation off (`crates/palmline-gpu/src/slfg.rs`,
  `crates/palmline-gpu/src/host/present.rs`; with DLSS frame generation
  as before; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 20145f43, PR #6860 by
  ExzoTikStyle): partial sub-render hook installation is reported to the
  runner (`apps/palmline/src/subrender.rs`, `apps/palmline/src/run.rs`;
  under PALMLINE_SUBRENDER_WORKERS as before).

Credits of 2026-12-16 (each fitted to Palmline's code; switches as said):
- yotikz (Kosko4578/yotikz, GPL-3.0-or-later; b66246d by Kosko4578): a
  title texture's host copy the title lets go stands 180 frames off NVIDIA
  before it is destroyed (`crates/palmline-gpu/src/host/retiring.rs`,
  `resource/creation.rs`; `PALMLINE_TEXTURE_GRACE`, 180 on AMD and Intel,
  0 on NVIDIA; with a test).
- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; f48ed06 by VGLALALA):
  the warm-start retention of pipelines drawn in earlier runs stops at six
  tenths of the card's memory budget (`crates/palmline-gpu/src/pipeline/
  make/residency.rs`; `PALMLINE_PRELOAD_CARD_TENTHS`, 6; with a test).
- VODKA (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0-or-later;
  3f1f5ef by skuzadev): log lines written by a bounded background thread,
  with the exits and crash reports writing the queued lines first
  (`crates/palmline-core/src/logging.rs`, `crates/palmline-loader/src/
  threads.rs`, `crash.rs`, `crates/palmline-hle/src/modules/kernel.rs`,
  `lifecycle.rs`, `d3d12x.rs`, `apps/palmline/src/main.rs`;
  `PALMLINE_SYNC_LOG=1` writes at once; with tests); and the two-way
  64-set cache of the copies a command list holds
  (`crates/palmline-gpu/src/host/host_list.rs`; no switch; with tests).
- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; c5764df by
  VGLALALA): bursts of written heap buffer views made ahead of the heap
  pass on helper threads, and a longer log of host copy changes
  (`crates/palmline-gpu/src/heappass.rs`, `draw/heap_views.rs`,
  `descriptor/stage.rs`; `PALMLINE_HEAP_PASS_HELPERS`, half the logical
  processors, 2 to 6; with a test).
- Kelvaroq (fablinoo/kelvaroq, GPL-3.0-or-later; snapshot 233b89f by the
  Kelvaroq contributors): full barriers around the indirect dispatches of
  the two ray-traced far-field gathers, by card (`crates/palmline-gpu/src/
  gather_order.rs`, `draw/indirect.rs`, `barriers.rs`;
  `PALMLINE_RT_GATHER_BARRIER`, `PALMLINE_RT_PRIMARY_ISOLATE`: on for AMD
  RDNA 2/3, the barriers and on Navi 48 the isolation for RDNA 4, on for
  Intel, off for NVIDIA; with tests).
- Ravana (iamsandakelum/ravana, GPL-3.0-or-later; ab3d2b8 by
  iamsandakelum): the title's three worker-object pools made twice the size
  their configuration asks, below their free lists' limit, with a pool line
  (`crates/palmline-game/src/hooks.rs`, `apps/palmline/src/hooks/
  title_guards.rs`, `run.rs`; `PALMLINE_POOL_ROOM`, on; with tests).
- Ravana (iamsandakelum/ravana, Sandakelum Senevirathna, GPL-3.0-or-later;
  b14062c): the idea of hashing a placed view's words in four lanes of
  eight bytes at once in place of one chain of multiplies, written anew for
  the shapes' hash (`crates/palmline-gpu/src/descriptor.rs`;
  `PALMLINE_SHAPES_HASH_WIDE`, on; with tests).
- Ravana (iamsandakelum/ravana, Sandakelum Senevirathna, GPL-3.0-or-later;
  8166e52): the idea of taking the fed heap's small announcements on each
  thread's own lane, every copy numbered from one counter and a send
  waiting for the lanes still reading below its number, written anew
  around Palmline's pending small writes
  (`crates/palmline-gpu/src/heapfeed.rs`, `heapfeed/lanes.rs`;
  `PALMLINE_HEAP_LANES`, on; with tests).
- VODKA (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0-or-later;
  a40d8cf, and 19c68e6 from PR #2619 by Elijah-J), as back-ported in
  Omega-VI (NitricAcidDev/Omega-VI, GPL-3.0; eb1da12 by NitricAcidDev):
  NVIDIA's driver shader cache mapped at the loading screen by a probe
  compile (`crates/palmline-gpu/src/drivercache.rs`, `pipeline/make/
  hold.rs`; `PALMLINE_DRIVER_CACHE_WARM`, on; with tests), and in-world
  waits for a pipeline a worker makes bounded to 4 s, 10 s for compute and
  bakes (`pipeline/make/waits.rs`, `make.rs`; `PALMLINE_PSO_WAIT_LIMIT`,
  on; with tests).
- yotikz (Kosko4578/yotikz, GPL-3.0-or-later; f695c57 by Kosko4578), with
  the same idea in VODKA's PR #2619 (Elijah-J): DirectStorage archive reads
  Windows refuses for want of memory asked again at the unread byte, up to
  20 times (`crates/palmline-hle/src/modules/dstorage.rs`;
  `PALMLINE_READ_PRESSURE_RETRY`, on; with tests).

Credits of 2026-12-16, B items (each fitted to Palmline's code; switches as
said):
- larp, Amelo32's line (Amelo32/larp, GPL-3.0-or-later; bde4e376, #162 by
  Zeref with gamingwithhomie, after Kebab 4a407099): a card budget that
  reads zero is no pressure; placement caps and refused copies still count
  (`crates/palmline-gpu/src/cardmem.rs`; no switch; with a test).
- Darner (trustno1-coder, TrustNo1's version, git.gtahub.st/TrustNo1/Darner,
  GPL-3.0-or-later; bf9947db by trustno1-coder): DLAA asks DLSS preset K
  unless a preset is named (`crates/palmline-gpu/src/dlss.rs`;
  `PALMLINE_DLSS_PRESET` decides where set; with a test).
- larp, Amelo32's line (Amelo32/larp, GPL-3.0-or-later; 92a9e408, #118 by
  Dr.Jumbled (aptenstudio) with vanya890, the command allocator part): a
  thread's pool keeps at most 16 reset command allocators of a kind and
  releases the rest after their reset (`crates/palmline-gpu/src/
  allocators.rs`; `PALMLINE_ALLOCATOR_HOME_MOST`, 16, every one kept on
  Intel under Windows; with tests).
- larp, Amelo32's line (Amelo32/larp, GPL-3.0-or-later; 260b306c, after
  ByBogdy's victory-bogdy V2.4.0 `BOGDY_BARRIER_MERGE`, from OceanDrive's
  victory-gpu barriers, GPL-3.0): global barriers of one call that wait for
  the same stages are sent as one, and coverage follows D3D12's aggregate
  stages and keeps COMMON from NO_ACCESS (`crates/palmline-gpu/src/
  barriers.rs`; `PALMLINE_BARRIER_MERGE`, on; with tests).
- larp, Amelo32's line (Amelo32/larp, GPL-3.0-or-later; bdb142d2, #159 by
  Zeref with gamingwithhomie, after Kebab 48e53d0b): settings and controls
  files are saved through staged files of their own, and a rename Windows
  refuses for a moment is tried again (`crates/palmline-hle/src/
  settings.rs`, `modules/gameinput/mouse.rs`; no switch; with tests).
- Darner (trustno1-coder, TrustNo1's version, git.gtahub.st/TrustNo1/Darner,
  GPL-3.0-or-later; c9032a61 by trustno1-coder): two diagnostic switches
  for a GPU hang at the indirect clamp's wait (`crates/palmline-gpu/src/
  indirect.rs`, `barriers.rs`, `host/device.rs`; `PALMLINE_CLAMP_DRAIN`
  and `PALMLINE_CLAMP_LEGACY`, both off; with tests).

Credits of 2026-12-16, input (fitted to Palmline's code; switches as
said):
- Kelvaroq (fablinoo/kelvaroq, GPL-3.0-or-later; 233b89f, the fresh
  reading at each game tick of
  `engine/crates/kelvaroq-hle/src/modules/input/gameinput/fresh.rs`,
  called from the tick hook in `engine/apps/kelvaroq-engine/src/hooks/
  mod.rs`): each game tick, after the driver's latency sleep, asks the
  input poll thread for a poll and waits for it at most 2 ms
  (`crates/palmline-hle/src/modules/gameinput/fresh.rs`,
  `gameinput.rs`, `apps/palmline/src/hooks/phases.rs`;
  `PALMLINE_INPUT_POLL_AT_TICK`, on by default; with tests). Palmline's
  own with it: `PALMLINE_KEY_TAPS` (`short` by default) keeps one
  unread press per button instead of a queue
  (`crates/palmline-hle/src/modules/gameinput/taps.rs`; with tests).

Credits of 2026-12-16, samplers:
- Kelvaroq (fablinoo/kelvaroq, GPL-3.0-or-later; 8550a11): the console
  sampler's secondary LOD bias added to the host's bias
  (`crates/palmline-gpu/src/sampler.rs`; `PALMLINE_SECOND_LOD_BIAS`, on;
  with a test).

Credits of 2026-12-17 (each fitted to Palmline's code; switches as said in
`docs/environment-variables.md`):
- larp (larpcity/larp, GPL-3.0-or-later; v1.4-rc.2 and the commits after
  it up to c68ecc2f): commit-limit handling and commit pressure, placed
  heaps and alias pools, readback and plane fixes, the shader cache's
  check trailer, map input, sound pacing, render scheduling, Reflex,
  DLSS-FG and FidelityFX hardening, start advice, device-removal advice,
  HDR captures, the zone recorder and shader-translation fixes (BORDER
  gathers, counted loops, LDS counters, native 16-bit floats).
  Also from larp (larpcity/larp, GPL-3.0-or-later), fitted the same way:
  DLSS reactive mask and per-mode feature sizing, DLSS Ray Reconstruction
  (with its contributors), the midframe pacer's queue judgement, Reflex
  frame numbering and submission start, compile permits and shader code
  eviction, per-presenter tearing, indexed buffer view rebinding, streamed
  view slots made ahead, joined uploads ahead and sender lists, and the
  table, heap pass and release hot paths.
- larp, open contributions (larpcity/larp, GPL-3.0-or-later; not in its main
  branch on 2026-12-17):
  - Daan Riegman (switchboy) with ExzoTikStyle, a1d0faac and after (#2989):
    a job batch take that finds the context pool empty waits for one
    (`crates/palmline-loader/src/frame_batch_take.rs`,
    `apps/palmline/src/hooks/title_guards.rs`; no switch; with tests).
  - Luis-Muller-Larp with vanya890, b4968498 and after: on AMD under
    Windows, pipelines nothing drew are left for their first draw
    (`crates/palmline-gpu/src/pipeline/make.rs`;
    `PALMLINE_AMD_SKIP_UNASKED`, on there; with tests).
  - KelboLive with vanya890, a5300eea and after (#557, #540): a plain
    "Close game" row and the window mode in the classic panel
    (`crates/palmline-hle/src/settings/`; with tests).
  - scratchyone with vanya890, 783b6183 and after: the title's texture
    transitions of one call in one barrier call
    (`crates/palmline-gpu/src/barriers.rs`, `list/barriers.rs`;
    `PALMLINE_BATCH_TRANSITIONS`, on; with tests).
  - qwe4559999 with vanya890, ce9e21dd and after (#5400): small mirrored
    copies placed in shared heaps (`crates/palmline-gpu/src/ownedslab.rs`,
    `shadow/lookup.rs`; `PALMLINE_MIRROR_SLAB`, on; with tests).
  - Fr4nzz (FranzCh) with vanya890, a2f26706 and after: the card heap's
    size can be set (`crates/palmline-gpu/src/heaps.rs`;
    `PALMLINE_CARD_HEAP_MB`, opt-in; with tests).
  - rison1337 with vanya890, dfeb32b8 and after: a write refreshes every
    texture it overlaps (`crates/palmline-gpu/src/texevents.rs`;
    `PALMLINE_EVERY_OVERLAP`, on; with tests).
  - setsumi-vrc with vanya890, 89128188 and after (#1818): a waiting plain
    2D colour texture samples grey, not zeros
    (`crates/palmline-gpu/src/host/neutral.rs`, `descriptor/host/`;
    `PALMLINE_GREY_STAND_IN`, on; with a test).
  - larping-clanker with vanya890, bd3b41ec and after: pipelines queued at
    their first bind once the world is played
    (`crates/palmline-gpu/src/pipeline/make/waits.rs`;
    `PALMLINE_ASYNC_PIPELINES`, opt-in; with tests).
  - Koscheiles with vanya890, 897cafc6 and after (#6315): wider coalescing
    of the fed heap's copies (`crates/palmline-gpu/src/heapfeed.rs`;
    `PALMLINE_HEAP_COALESCE_WIDE`, opt-in; with tests).
  - SnakeD, 754d68ff (#5404): the buffer a copy on the card goes through
    is placed in a kept heap (`crates/palmline-gpu/src/list/
    texture_copies.rs`; `PALMLINE_PLACED_COPY_BUFFERS`, on).
  - X.G (XG2020) with vanya890, db465937 and after: the tiled shadow
    replacement marks its tile once per group, atomically
    (`shaders/replace/191ecaed66eea3b1.compute.hlsl`; with tests).
  - Kaz (kazmc99), 23d6eb64 and after (#1918): below ray-tracing tier 1.1
    the programs that trace keep their walks and every ray misses
    (`crates/palmline-shader/src/emit/lower/intersect.rs`,
    `crates/palmline-gpu/src/rt/setup.rs`, `shader_replace.rs`; no switch,
    by the card's tier; with tests). Palmline keeps its shadow traces
    dropped there and changes nothing on cards with the tier.

Credits of 2026-12-17, second part (fitted to Palmline's code; switches as
said):
- larp-more-better (larp-more-better/larp-more-better, GPL-3.0-or-later;
  5c6340c, v0.6.3): the two radix sorts of the ray tracing tile list
  scan their histogram through LDS behind the loops each lane leaves on
  its own, take a loop's iteration limit at its one exit test, and keep
  LDS addresses made from the group id inside the console's LDS
  (`crates/palmline-shader/src/emit/by_hash/group_scans.rs`,
  `emit/lower/lane_analysis.rs`, `lower/lds.rs`, `lower/flow.rs`,
  `lower/setup.rs`; by hash, no switch; with tests).
- larp-more-better (larp-more-better/larp-more-better, GPL-3.0-or-later;
  309fb14, v0.6.2, `crates/larp-hle/src/rtultra.rs`): the Ultra row of
  the ray-traced reflections and global illumination made finite, the
  upscale flag kept in step with the illumination tier, and the aliased
  tile lists cleared before the title frees them
  (`crates/palmline-hle/src/rt_ultra.rs`, `apps/palmline/src/hooks/
  world.rs`; `PALMLINE_RT_ULTRA_GUARDS`, on; with tests). The same
  empty ranges were found by ka1qux (ka1qux/clancy-larp,
  GPL-3.0-or-later; bfe47e6).
- larp-more-better (larp-more-better/larp-more-better, GPL-3.0-or-later;
  309fb14, v0.6.2, `crates/larp-hle/src/crashguard.rs`): a composite
  entity skips a child whose vtable is gone
  (`apps/palmline/src/hooks/title_guards.rs`, `crates/palmline-game/
  src/hooks.rs`; `PALMLINE_CHILD_GUARD`, on; with tests).
- larp-more-better (larp-more-better/larp-more-better, GPL-3.0-or-later;
  v0.6.1, `crates/larp-hle/src/settings.rs`): the idea of fixing the
  tree tessellation option from outside the title's menu
  (`crates/palmline-hle/src/settings.rs`, `crates/palmline-game/src/
  settings.rs`; `PALMLINE_TREE_TESSELLATION`, `game` by default, which
  leaves the title's own setting; with a test).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; 4498185): the ray
  tracing hold at the first frames that trace only, once a run
  (`crates/palmline-gpu/src/rt/hold.rs`; `PALMLINE_RT_HOLD_FRAMES` as
  before; with a test).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; 0a004a2, 94a275f,
  d2b807e): the first creation that finds the device removed ends the
  run and nothing more is made on it, the failure report on a thread of
  its own (`crates/palmline-gpu/src/host/failure.rs`, `heaps.rs`,
  `host/mapped.rs`, `texheap.rs`, `pipeline/host.rs`;
  `PALMLINE_TEST_REMOVE_DEVICE`, a test switch, off; with a test).
- Sergey Aksenov (Amelo32/larp, GPL-3.0-or-later; e137d104): the
  DirectStorage workers at normal priority
  (`crates/palmline-hle/src/modules/dstorage.rs`;
  `PALMLINE_DSTORAGE_PRIORITY=below` gives the old priority back; with
  a test).

Credits of 2026-12-17, evening (fitted to Palmline's code; switches as said):
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; 9481859, 220be5e,
  b5137d1, after funk-larp 3589d1c by finn): on AMD a texture's size
  query takes a heap handle of its own, except in the four head
  ray-traced resolves and on RX 6000 cards
  (`crates/palmline-shader/src/emit/lower/descriptors.rs`,
  `emit/lower/switches.rs`, `emit/by_hash.rs`, `emit/mod.rs`,
  `crates/palmline-gpu/src/shader_cache.rs`, `host/device.rs`;
  `PALMLINE_AMD_TEXTURE_SIZES`, on for AMD; with tests).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; 1ffaa3c) and Nitric
  Acid (NitricAcidDev/Omega-VI, GPL-3.0-or-later; 4e06bc5): the two
  temporal reflection resolves of the Ultra illumination tier read the
  full-resolution reflections from the cache, with the LDS they need
  (`crates/palmline-shader/src/emit/by_hash/code.rs`,
  `emit/by_hash/lds_bytes.rs`, `emit/by_hash.rs`, `emit/lower/setup.rs`,
  `emit/gi_reflect_tests.rs`; `PALMLINE_GI_REFLECT_FIX`, on; with
  tests).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; e8e120a, after
  larp-swizz 0863ef7 by swizz): a loop that holds a whole-wave section
  takes the compute iteration limit in every stage
  (`crates/palmline-shader/src/emit/lower/flow.rs`, `emit/lower.rs`,
  `emit/lower/setup.rs`; no switch; with a test).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; 751ec93): on AMD the
  lamp lens alpha prepass is left out
  (`crates/palmline-gpu/src/pipeline/make/leave_out.rs`;
  `PALMLINE_AMD_SKIP_LENS_PREPASS`, on for AMD; with a test).
- XcCVc (XcCVc/ViceLarp, GPL-3.0-or-later; 7bda95b7): a full shader
  cache write queue writes on the converting thread instead of dropping
  the translation (`crates/palmline-pipeline/src/cache.rs`; no switch;
  with tests).
- Darner (trustno1-coder, TrustNo1's version, GPL-3.0-or-later;
  62dfe406): a frame pool asked for before the title's set-up wrote it
  waits for the set-up, behind a check of the title's bytes
  (`crates/palmline-loader/src/frame_pool_wait.rs`,
  `frame_batch_take.rs`, `crates/palmline-game/src/hooks.rs`,
  `apps/palmline/src/hooks/title_guards.rs`, `apps/palmline/src/run.rs`;
  no switch; with tests).
- Nimbuuuuu (Nimbuuuuu/Luffy, GPL-3.0-or-later; a9bff48) and shadder6
  (shadder6/SHADDER, GPL-3.0-or-later; 02ce6d8): static bottom-level
  ray tracing structures built with minimum memory on cards under
  9 GiB (`crates/palmline-gpu/src/rt/inputs.rs`; `PALMLINE_RT_MINIMIZE`,
  by card memory; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; aa41b84cf, #251 by
  ExzoTikStyle) and ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later;
  4b5421a, after funk-larp 3486308ac by finn): a ten-bit picture counts
  as HDR for DLSS frame generation, and as PQ for FSR frame
  generation, while the swap chain is HDR10
  (`crates/palmline-gpu/src/dlssfg/features.rs`, `fsrfg.rs`; no switch;
  with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 9d15af776, #263 by
  ExzoTikStyle): a private-data size query refused with E_INVALIDARG
  is asked again into a pointer-sized place
  (`crates/palmline-gpu/src/poolheap.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 7f7deb9bc, #261 by
  ExzoTikStyle): the frame generation proxy keeps its separate
  interface picture for the overlay when the HUD planes are empty
  (`crates/palmline-gpu/src/dlssfg/presenting.rs`; no switch; with a
  test).

Credits of 2026-12-17, night (fitted to Palmline's code; switches as said):
- Voidopcode (voidopcode0x/vilocity, GPL-3.0-or-later; 85e8db9): a
  full element pool gives nothing instead of breaking, and motion
  vectors follow fast camera turns, behind a check of the title's bytes
  (`apps/palmline/src/hooks/title_fixes.rs`, `apps/palmline/src/hooks.rs`,
  `apps/palmline/src/run.rs`; `PALMLINE_FULL_POOL_GUARD`,
  `PALMLINE_FAST_TURNS`, on for build 1.0.2.1; with tests).
- Voidopcode (voidopcode0x/vilocity, GPL-3.0-or-later; 129841f): a
  person's object with no model info is read as one with no flags,
  behind a check of the title's bytes
  (`apps/palmline/src/hooks/title_fixes.rs`, `apps/palmline/src/run.rs`;
  `PALMLINE_MODEL_INFO_GUARD`, on for build 1.0.2.1; with tests).
- Voidopcode (voidopcode0x/vilocity, GPL-3.0-or-later; 2757fba): a
  one-tap anisotropic point filter stays a point filter
  (`crates/palmline-gpu/src/sampler.rs`; `PALMLINE_ONE_TAP_POINT`, on;
  with tests).
- Voidopcode (voidopcode0x/vilocity, GPL-3.0-or-later; cd60d44): a
  16-bit depth's bias is scaled for the 24-bit depth standing in for it
  (`crates/palmline-gpu/src/pipeline/host.rs`, `pipeline/host/tests.rs`;
  `PALMLINE_D16_BIAS`, on; with a test).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; 04ad985): the title's
  watchdog is fed while the card stands still and the device is not
  removed (`crates/palmline-gpu/src/stall.rs`, `host/failure.rs`,
  `host.rs`, `host/mapped.rs`, `host/notes.rs`, `host/relay.rs`,
  `host/submit.rs`, `pipeline/make/watchdog.rs`, `pipeline/make.rs`,
  `pipeline.rs`; `PALMLINE_STALL_FEEDS`, on; with tests).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; 5bbccc2): an entity
  whose model the title does not know counts as no match in the entity
  test (`crates/palmline-loader/src/entity_test.rs`, `hooks.rs`,
  `crash.rs`, `lib.rs`, `apps/palmline/src/run.rs`;
  `PALMLINE_ENTITY_GUARD`, on for build 1.0.2.1; with tests).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; c1b11e4, 375c721): a
  script call that faults on a null object ends as one returning 0, and
  the crash report names faults in the script interpreter
  (`crates/palmline-loader/src/script_vm.rs`, `hooks.rs`, `crash.rs`,
  `lib.rs`, `apps/palmline/src/run.rs`; `PALMLINE_SCRIPT_GUARD`, on for
  build 1.0.2.1; with tests).
- ka1qux (ka1qux/clancy-larp, GPL-3.0-or-later; 40293f9): a copy back
  that stops after the device was removed ends the run as a GPU failure
  (`crates/palmline-gpu/src/copyback/buffers.rs`,
  `apps/palmline/src/copyback.rs`; no switch).
Credits of 2026-12-18 (fitted to Palmline's code; switches as said):
- Voidopcode (voidopcode0x/vilocity, GPL-3.0-or-later; fbd0283): a
  person or vehicle deleted while the title already takes it away is
  let go, behind a check of the title's bytes, and the crash report
  names both addresses (`apps/palmline/src/hooks/title_fixes.rs`,
  `apps/palmline/src/run.rs`, `crates/palmline-loader/src/hooks.rs`;
  `PALMLINE_LEAVING_GUARD`, on for build 1.0.2.1; with tests).
- Julio Cacko (JulioCacko/OceanBay, GPL-3.0-or-later; 1f7e01ae, after
  the XEL and XCL contributors' frame_pace): the background's pipeline
  workers stay back while the title's frames are under a set rate
  (`crates/palmline-gpu/src/pipeline/make/frame_pace.rs`,
  `pipeline/make/workers.rs`, `host/meter.rs`;
  `PALMLINE_PIPELINE_BACKGROUND_MIN_FPS`, off; with tests).
- pitxyqq (pitxyqq/vodka-slim, GPL-3.0-or-later; a8dbdc5, after
  skuza-oss/vodka #3542 by andrewpozdnakov7-jpg): frame generation
  gives way to the title's own frames when its pacer thread cannot
  start (`crates/palmline-gpu/src/dlssfg/frames.rs`; no switch).
- Amelo32 (Amelo32/larp, GPL-3.0-or-later; 473aa1d2, idea from
  PengVIn): upload staging can keep its recent peak of busy arenas for
  five minutes, and the opt-in per-thread texture lookup cache holds
  65,536 entries (`crates/palmline-gpu/src/staging.rs`,
  `resource/placed.rs`; `PALMLINE_STAGING_HOLD`, off; with a test).
- Blaue Gurke (kasetex/moscow-squirrel, GPL-3.0-or-later; 2e18cbc,
  after skuza-oss/vodka #3688): after a large streaming release near the
  card's memory target the unused mip textures' ceiling is halved for a
  moment (`crates/palmline-gpu/src/mips.rs`, `streamed.rs`;
  `PALMLINE_KEPT_MIPS_RELEASE_TRIM`, on; with tests).
- fabionfsc (fabionfsc/sixseven, GPL-3.0-or-later; edd7fdb): device-removed
  data and the timing run keep the compiled pipelines' warm manifest
  (`crates/palmline-gpu/src/pipeline/manifest.rs`; with a test).

Credits of 2026-12-18, Linux and Wine (fitted to Palmline's code; switches as said):
- larp (larpcity/larp, GPL-3.0-or-later; c962e84d, #6570, Yahia Kemari
  with LouisBunt, yahiake and mihalij): `linux/run.sh` mounts
  `PALMLINE_LINUX_FSR_DIR` and the targets of symlinked FidelityFX DLLs
  into Pressure Vessel (`linux/run.sh`, `linux/common.sh`; no switch;
  with `linux/tests/fsr-pressure-vessel.sh`).
- larp (larpcity/larp, GPL-3.0-or-later; 7f638cc8, #6632, vanya890 with
  LouisBunt): `linux/setup.sh --check` lists the FidelityFX DLLs on AMD in
  the order `linux/run.sh` looks for them (`linux/setup.sh`; with
  `linux/tests/setup-fsr-check.sh`).
- larp (larpcity/larp, GPL-3.0-or-later; 1596a7da, #153, DanteP with
  grading7095 and gamingwithhomie): `linux/setup.sh` runs winetricks
  with the found Proton's own Wine (`linux/setup.sh`; a `WINE` of the
  user's is kept; with tests in `linux/tests/setup-d3dcompiler.sh`).
- larp (larpcity/larp, GPL-3.0-or-later; 286d973d, #249, ExzoTikStyle):
  the search for a fixed GE-Proton skips trees whose vkd3d-proton has an
  old translator (`linux/common.sh`; with tests in
  `linux/tests/proton-selection.sh`).
- larp (larpcity/larp, GPL-3.0-or-later; b4c43083, #264, ExzoTikStyle):
  under Wine the runtime neither reads nor logs Windows' TDR values nor
  advises `palmline tdr`, and `palmline tdr` refuses there
  (`crates/palmline-gpu/src/tdr.rs`, `apps/palmline/src/tdr_cmd.rs`; no
  switch; with tests).

Credits of 2026-12-18 (fitted to Palmline's code; switches as said):
- larp (larpcity/larp, GPL-3.0-or-later; 1f6ca798, PR #6755 by DanteP
  with Amelo32): the title's own upscaler keeps its two thirds of the
  output with the upscaler off; its size detours are no longer placed, as
  rendering at the whole output crashed every start at render scale 1/1
  (`apps/palmline/src/hooks/upscaler.rs`; no switch; with a test).
- larp (larpcity/larp, GPL-3.0-or-later; 196630ef, #221 by ExzoTikStyle,
  after funk-larp d996b820 by funkyraptorzz): a pixel helper lane takes
  its own operand for a wave minimum read only by a waterfall's exit and
  advance tests, so it leaves the loop
  (`crates/palmline-shader/src/emit/lower/setup.rs`, `emit/lower.rs`; no
  switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; faf162a6, #273 by Logan): packed
  DXIL signature rows ordered by name offset within a register
  (`crates/palmline-shader/src/emit/container.rs`; no switch; with a
  test).
- larp (larpcity/larp, GPL-3.0-or-later; 4a0ec806, #238 by ExzoTikStyle):
  a DSP mono block's input is copied before an output that may overlap it
  is written (`crates/palmline-hle/src/modules/dsp.rs`; no switch; with
  tests).
- larp (larpcity/larp, GPL-3.0-or-later; eaacf7e0, #234 by ExzoTikStyle):
  table layouts parsed directly again instead of through a per-list cache
  that cost as much on a hit, and the slot read retry test written only
  while its reader is paused (`crates/palmline-gpu/src/tablefill.rs`,
  `draw.rs`, `draw/stand.rs`, `draw/draws.rs`, `descriptor.rs`,
  `descriptor/read_tests.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 05f696b0, PR #6809 by
  Dr.Jumbled): a Safe Mode start from the crash marker alone keeps the
  normal pipeline cache and the console chosen, with the warm manifest
  off for that start (`apps/palmline/src/safe_mode.rs`; no switch; with
  tests).
- larp (larpcity/larp, GPL-3.0-or-later; 14da34d2, PR #6803 by tasoby,
  after #3690 by xmorvay): native renders every line of the output
  (`crates/palmline-core/src/upscale.rs`, `crates/palmline-game/src/
  settings.rs`, `locales/en.json`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 729379e1, PR #6794 by tasoby,
  from part of #2843 by weedeater-png): the settings menu's stretch and
  display mode start options keep the warm manifest, and every start
  option's variable is checked against its classification
  (`crates/palmline-gpu/src/pipeline/manifest.rs`, `pipeline.rs`,
  `crates/palmline-hle/src/settings/extra.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; a54a203a, #257 by ExzoTikStyle):
  a warm manifest for each identity, the 16 used last kept, the single
  file of earlier builds read until replaced
  (`crates/palmline-gpu/src/pipeline/manifest.rs`; no switch; with
  tests).

Credits of 2026-12-18, GPU stability (fitted to Palmline's code; switches as said):
- larp (larpcity/larp, GPL-3.0-or-later; 2fb9b927, PR #6856 by
  ExzoTikStyle): a BVH geometry with neither packed triangles nor an
  index buffer counts no indices instead of reading address 0x8
  (`apps/palmline/src/pieces.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 441178b1, PR #286 by
  gamingwithhomie, adapted from larp-more-better e605cbd, after
  larp-frontier): a direct dispatch is cut to 65,535 groups in each
  dimension, x only where the program has no group base to run it in
  parts (`crates/palmline-gpu/src/draw/dispatch.rs`; no switch; with a
  test).
- larp (larpcity/larp, GPL-3.0-or-later; 2ba567bc, PR #252 by
  ExzoTikStyle): a barrier's range of all subresources (first mip
  `u32::MAX`, no mip count) counts as the whole texture whatever its
  array and plane fields hold, so a stencil plane's twin is copied
  (`crates/palmline-gpu/src/host/plane.rs`, `host/host_list.rs`,
  `host.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; a14a3780, PR #6853 by
  ExzoTikStyle): a failed wait for a host submission, or for the card
  in a longer wait, ends the run instead of counting the submission
  finished and freeing what may still be in use; both builds take the
  same decision (`crates/palmline-gpu/src/host/submit.rs`,
  `host/mapped.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 78bfffd1, PR #6855 by
  ExzoTikStyle): a submission takes off the piece uploads' count only
  the queued copies it takes, so reservations still being prepared stay
  counted, and a cancelled upload gives its room back under the lock and
  wakes those waiting for room (`crates/palmline-gpu/src/pieces.rs`; no
  switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 8644240d, PR #6859 by
  ExzoTikStyle): a queue's fence wait and a null-event
  `SetEventOnCompletion` are registered with the fence before anything
  settles or drains and remember a signal that reached their value, so
  one that moves the value back before the waiter looks again (the
  title's CPU signal) cannot hide it; fitted to Palmline's queue
  signals, which never move a fence back
  (`crates/palmline-gpu/src/fence.rs`, `queue.rs`; no switch; with
  tests).
- larp (larpcity/larp, GPL-3.0-or-later; cbd731a5, PR #6862 by
  ExzoTikStyle): an MSAA resolve is checked before it is recorded (2D
  textures, sample counts, subresources inside both, extents in a
  rectangle's range) and bounded by both selected mips where the base
  or array sizes or the mips differ; one that fails is skipped, counted
  and said once (`crates/palmline-gpu/src/list/texture_copies.rs`; no
  switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 1b8b5152, PR #6706 by
  vanya890 with Lakanya): a window of loose title memory is cut clear of
  the buffers the GPU has taken where the ask lies between them, none is
  made for an ask that meets one, and a window's copy leaves taken ranges
  out, each part copied under a guard that holds off a take
  (`crates/palmline-gpu/src/regions.rs`, `shadow/loose.rs`,
  `shadow/refresh.rs`, `host/mapped.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 60f796cd, PR #213 by
  ExzoTikStyle, adapted from funkyraptorzz/funk-larp 7000d312): the AMD
  compiler guard also takes the write RDNA2's compiler makes through an
  indexed null pointer at 0x2000000c, takes only reads, writes and calls
  to null of the first pages (other access kinds go on to the next
  handler) and names the fault's kind
  (`crates/palmline-gpu/src/pipeline/make/guard.rs`, `pipeline/make.rs`;
  under `PALMLINE_COMPILER_GUARD`; with tests). The `LARP_MAX_WAVE`
  alias of the same PR is not taken.
- larp (larpcity/larp, GPL-3.0-or-later; 7a13e445, PR #242 by
  ExzoTikStyle): frame generation's presenting side, and what its lists
  name, is kept until its fence is read at the value sent: a drain that
  times out, fails or meets a removed device puts it back and is read
  again at later presents (turning off, turning on again, a resize), and
  the AMD proxy's context is replaced only after such a drain, with
  preparation borrowing only the context made for the frame
  (`crates/palmline-gpu/src/dlssfg/presenting.rs`, `dlssfg/frames.rs`,
  `fsrfg.rs`, `completion.rs`; no switch; with tests).
- sixseven (fabionfsc/sixseven, GPL-3.0-or-later; 5b1a1ac by
  fabionfsc): the last places that read a host fence's completed value
  as it stands (the copy queue's lists given back, early upload buffers
  let go, the copy queue's wait before geometry is unmapped) read a
  removed device's value as nothing reached, as the others already did
  (`crates/palmline-gpu/src/host/send.rs`, `host/submit.rs`,
  `host.rs`; no switch).
- larp (larpcity/larp, GPL-3.0-or-later; PR #3535 by bobjoe400, branch
  fix/amd-kills-go-on-3027, 5c6c1c5a to d061deb7, for issue #3027),
  carried on in VIctory Bogdy 2.4.0 (ByBogdy/victory-bogdy,
  GPL-3.0-or-later; ByBogdy: the RX 6000 default and the hang guard's
  five programs) and taken from Joshua-Launcher
  (joshuagamingcode-ux/Joshua-Launcher, GPL-3.0-or-later; c2734bb by
  Josue Pascual): `PALMLINE_KILLS_GO_ON` translates the pixel programs
  `PALMLINE_NO_LIVE_QUADS` takes with every lane going on past its kills
  to the export, keeping the quad partners the other form loses, on AMD
  cards but RX 6000 ones by default; `PALMLINE_AMD_HANG_GUARD` (on)
  keeps the five programs that still removed the device out of that
  default (`crates/palmline-shader/src/emit/mod.rs`,
  `emit/lower/lane_analysis.rs`, `emit/lower/threads.rs`,
  `crates/palmline-gpu/src/host/device.rs`, `shader_cache.rs`; with
  tests). RX 6000 is told by Palmline's own test (`set_host_rdna2`), not
  by device ids; the hang guard's other half there (descriptor joins
  not widened on AMD) was already `PALMLINE_AMD_SPLIT_JOINS`, and the
  same pack's slot hold (418228b) and constant buffer sentinel
  (5d80f5b) were already Palmline's (`crate::slotfree` holds on every
  card, `VIEW_CONSTANT` with `PALMLINE_AMD_BUFFER_SLOTS`).

Credits of 2026-12-18, memory and texture streaming (fitted to Palmline's code;
switches as said):
- larp (larpcity/larp, GPL-3.0-or-later; 58f4edc21, #6797 by
  ExzoTikStyle): the texture detiling and the mip handles' making ahead
  run on small worker pools on a shared queue instead of one thread each
  (`crates/palmline-gpu/src/work_queue.rs`, `texevents/uploads.rs`,
  `texevents/placed.rs`, `mips.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 472070672, #4950 by Saurabh
  Bhoir with vanya890): a failed make of the placed textures' allocator
  is tried again after a rest growing from one second to one minute
  instead of being kept for the run, and a texture missed while the
  allocator was not there stays unsettled for a later try
  (`crates/palmline-gpu/src/texheap.rs`, `texevents/hosted.rs`; no
  switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 65449e484, #141 by Dr.Jumbled
  with vanya890): a thread that needs a streamed texture another thread
  is making waits for that make instead of dropping the upload and
  nulling its slots; an upload whose texture cannot be made yet stays
  queued for a later submission with its slots; the worker pools wake a
  warm lead worker first (`crates/palmline-gpu/src/texevents/hosted.rs`,
  `texevents/uploads.rs`, `texevents/drain.rs`, `work_queue.rs`,
  `mips.rs`, `host/send.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; c772609db, #241 by
  ExzoTikStyle): a texture read is guarded from the moment it takes its
  upload, so a worker that unwinds hands the read back to the drain that
  waits for it and gives back only the bytes it reserved
  (`crates/palmline-gpu/src/texevents/uploads.rs`; no switch; with
  tests).
- larp (larpcity/larp, GPL-3.0-or-later; 57493b7c5, #207 by
  ExzoTikStyle with vanya890, after cuddlyblanket/larp-frontier
  e0f549d4, originally Legend c6d629b): a write of ours into title
  memory tells the texture events and the fed heap only once its bytes
  are in, also when the write unwinds, and both views of pager memory
  are looked up under one lock pair
  (`crates/palmline-gpu/src/watch.rs`, `texevents/releases.rs`,
  `heapfeed.rs`, `streamed.rs`; no switch; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 3bd1b4b39, #6865 by
  Dr.Jumbled): on discrete cards under 10 GiB the automatic stream
  budget is the room less 4 GiB instead of a third (the floor and its
  half-memory bound kept), a full streamed pool that takes what it asks
  for no longer holds the streaming pressure up, and kept textures
  dropped for the card's target and for the kept side's ceiling are
  counted apart (`crates/palmline-gpu/src/pager.rs`, `cardmem.rs`,
  `mips.rs`, `docs/`; no switch, `PALMLINE_STREAM_PRESSURE=0` as
  before; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; ecb2bea47, #218 by
  ExzoTikStyle): the empty spare heap each kind of placed
  buffers keeps is let go after 30 seconds unused where the
  card's budget is under 10 GiB or its room, or the shared memory's for
  host-visible kinds, is tight, and before a new heap is made
  (`crates/palmline-gpu/src/heaps.rs`; no switch, the small-card trim
  and `PALMLINE_SPARE_HEAP_TRIM` as before; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 6c93cc036, #246 by
  ExzoTikStyle): save files held by another program get one short
  retry window per operation, the save quota is counted from the
  versions already checked, and a quota or container scan that fails
  with an I/O error refuses the write or the listing instead of reading
  as empty (`crates/palmline-hle/src/modules/xgamesave.rs`; no switch;
  with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 40614d5ee, #255 by
  ExzoTikStyle): an archive read over 64 KiB refused with
  ERROR_NO_SYSTEM_RESOURCES is asked again at once in halves down to
  64 KiB pieces before the wait-and-retry, and a read that reports more
  bytes than asked fails (`crates/palmline-hle/src/modules/dstorage.rs`;
  `PALMLINE_READ_PRESSURE_RETRY`, on; with tests).
- moscow-squirrel (kasetex/moscow-squirrel, GPL-3.0-or-later; 0f1ae65
  by JD-Espinoza, with 169fa66 and 19bd8c2 by kasetex): a gentler pace
  for the card's memory, for stutter late in long sessions: the
  streaming pressure takes a level after 30 frames instead of 8, the
  card past its target alone thins only the farthest bands, and the
  alias pool shares under a budget of 12 GiB instead of 10
  (`crates/palmline-gpu/src/cardmem.rs`; behind
  `PALMLINE_CARD_SETTLE=1`, off by default; with tests).
- vodka-slim (pitxyqq/vodka-slim, GPL-3.0-or-later; 26f6ef6 and the
  fit's part of 82b86db by pitxyqq): on a small card with the automatic
  streamed budget the title's category budgets step down while the card
  stays past its budget, to half at the least, and back once one more
  step fits; categories of 32 MiB or less are left as they are
  (`crates/palmline-gpu/src/pager.rs`, `cardmem.rs`; behind
  `PALMLINE_STREAM_FIT=1`, off by default; with tests).
- vodka-slim (pitxyqq/vodka-slim, GPL-3.0-or-later; 82b86db by
  pitxyqq): on a small discrete card on Windows the system's GPU memory
  counters are read once a second, and where part of our memory counted
  as the card's is not on a full card, the budget goes by what is on it
  (`crates/palmline-gpu/src/cardroom.rs`, `cardmem.rs`; behind
  `PALMLINE_CARD_ROOM=1`, off by default; with tests, without the one
  that fills the card).

Shader ports of 2026-12-18 (fitted to Palmline's code; what changes the
emitted code is off by default):
- larp (larpcity/larp, GPL-3.0-or-later; 2e254adc, #224 by ExzoTikStyle,
  adapting larpalpatin/LarpCeption 434550e4, GPL-3.0-or-later): small
  two-way branches of scalar arithmetic folded to selects and cheap scalar
  arithmetic moved down to where it is used (`PALMLINE_SHADER_OPT` bits 2048
  and 4096), loop-invariant motion of heap handles kept to uniform raw
  buffer views (bit 256), and an immediate sampler's handle made once per
  block (`crates/palmline-shader/src/emit/bitcode/opt.rs`,
  `emit/shader.rs`; with their tests).
- Darner (trustno1 Darner, GPL-3.0-or-later; 6b94e895 by Davetheshrew-git):
  lane conditions kept with the latest atom at the root of the
  structurisation's table, so a block's condition under one more test is a
  node or two (`PALMLINE_LANE_ORDER=newest`; `crates/palmline-shader/src/
  structure.rs`, `emit/threading.rs`; with their tests).

Credits of 2026-12-18, evening (fitted to Palmline's code; switches as said):
- larp (larpcity/larp, GPL-3.0-or-later; b9311cb97, #275 by Sergey
  Aksenov with vanya890): the present's copy and frame generation's
  synchronous and ahead sends go behind the copy queue's work sent so far,
  and an early heap feed waits while a synchronous submitter is
  registered, so staging an early feed stamped with a submission's number
  is not reused before the copy queue has read it
  (`crates/palmline-gpu/src/host.rs`, `host/submit.rs`; no switch; with
  tests).
- larp (larpcity/larp, GPL-3.0-or-later; 5c252054e, #313 by Sophia,
  TaylorIsBlue): a group barrier after the shared tile store in five
  shadow-ray replacement shaders (002e93a6cc2aa355, 0e64f14fae060d04,
  559d9f0184e15fe3, 96ccb14ef981fd85, dbdbf36298727135), the last one's
  tail moved behind the barrier so every lane reaches it
  (`shaders/replace/`, `crates/palmline-shader/tests/
  shadow_ray_tile_sync.rs`; no switch; with its test).
- moscow-squirrel (kasetex/moscow-squirrel, GPL-3.0-or-later; f8641c7 by
  kasetex with CoverRat, group counts by mirjomi): the trail map's blur
  and the two in-scattering passes, whose indirect dispatches ask for more
  than 65,535 groups, run in parts (`crates/palmline-gpu/src/indirect.rs`;
  no switch; with tests).
- sixm (traidy2222/sixm, GPL-3.0-or-later; b913366d with 1d6e7420 by
  traidy2222): the frame flip's delete of an object already torn down
  (its first vtable entry the title's stop) is skipped instead of ending
  the game; the title's own call stays for every other object
  (`apps/palmline/src/hooks/title_guards.rs`; `PALMLINE_FLIP_GUARD`, on
  for build 1.0.2.1; with tests).
- vodka-slim (pitxyqq/vodka-slim, GPL-3.0-or-later; caaf737 by
  pitxyqq, adapted from skuza-oss/vodka #2669): each lowering of the
  streaming pressure that holds halves the calm the next one asks for,
  and a lowering undone does not count as one that held
  (`crates/palmline-gpu/src/cardmem.rs`; behind
  `PALMLINE_PRESSURE_UNWIND=1`, off by default; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; 065d6774b, #308 by
  ExzoTikStyle): the full shadow-ray trace replacement (07c93bfb77fecebb)
  joins the ballots, first-lane reads, minimums and sums of its two
  32-lane waves through unused group memory behind group barriers
  (`shaders/replace/`, `crates/palmline-shader/tests/
  shadow_tile_count.rs`; no switch; with its test).
- VDL-FSR (HJY-hajiyang/VDL-FSR, GPL-3.0-or-later; 7420a89 by HJYang):
  the ray-tracing hold starts again only after a loading screen (a gap
  without traces in which at least 256 bottom levels were built or
  rehydrated), and a held dispatch fills the outputs bound to it as root
  views with fallbacks (1.0 for eight shadow programs, all ones for every
  other) through a small pass instead of being dropped whole
  (`crates/palmline-gpu/src/rt/hold.rs`, `rt/structures.rs`,
  `rt/views.rs`, `rt/record.rs`, `draw/`; `PALMLINE_RT_HOLD_FILL`, on by
  default; with tests).
- vodka-slim (pitxyqq/vodka-slim, GPL-3.0-or-later; 4aaca06 by
  pitxyqq): a raise of the streaming pressure within 1200 frames of a
  lowering, not 300, counts as undoing it, and a lowering must last as
  long to count as held (`crates/palmline-gpu/src/cardmem.rs`;
  `PALMLINE_PRESSURE_BOUNCE_FRAMES`, 1200 by default, 300 the window
  before; with tests).
- larp (larpcity/larp, GPL-3.0-or-later; f917e45e1, #312 by Logan with
  vanya890): an unused float pixel input packed into a register with
  live ones takes their interpolation mode, where they agree, so the
  register has one (`crates/palmline-shader/src/emit/lower.rs`,
  `lower/setup.rs`, `emit/lower_tests.rs`; no switch; with its tests).
- larp (larpcity/larp, GPL-3.0-or-later; 234f7c9ce, #311 by Sergey
  Aksenov with RussianSanta12 and vanya890): the numeric keypad's keys
  keep their fixed Set 1 scan codes when the layout lookup gives none, as
  under Wine (`crates/palmline-hle/src/modules/gameinput.rs`; no switch;
  with its test).

Changes of 2026-12-19 after PengVIn (Radicle project
`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, GPL-3.0-or-later; each fitted to this
runtime's code, its offsets checked against build 1.0.2.1):

- PengVIn patch 973e0a6 (revision 57bb32f) by alien: the title's scene
  queue moved out of its `.data` into a block of 4,194,304 entries, with
  the references that reach it from the pool before it moved along
  (`apps/palmline/src/hooks/scene_queue.rs`, the loader's named fields
  that go back in `crates/palmline-loader/src/relocate.rs`;
  `PALMLINE_SCENE_QUEUE_ROOM`, on by default; with tests).

- PengVIn 0.3.0 (main 9293224), `crates/pengvin-loader/src/constant_heap.rs`:
  an overflow for the title's heap of shader constants when it has no
  room, in a tail added to the title's reservation for its graphics
  regions, and a log of the heap's free units
  (`apps/palmline/src/hooks/constant_heap.rs`; tail of 64 MiB instead of
  256 MiB, the title's own answer instead of a stop when the tail is
  spent; `PALMLINE_CONSTANT_HEAP_GUARD`, on by default; with tests).

- PengVIn 0.3.0 (main 9293224), `script_heap.rs`: the script heap's two
  regions and where a pointer lies in them, said in the crash report of a
  fault in the script interpreter (`crates/palmline-loader/src/script_vm.rs`;
  no switch, report only; with tests).

- PengVIn patch 78d41f3 by th3: each trigger's pressure set on its own
  with the mouse wheel while its bind is held, for screens that want the
  two triggers at different strengths; here with the `soft_trigger`
  modifier held (`crates/palmline-hle/src/modules/gameinput/mouse.rs`,
  `docs/controls.example.ini`; no switch, the modifier is unbound by
  default; with tests).

- vodka-rdna (VGLALALA, https://github.com/VGLALALA/vodka-rdna, GPL-3.0-or-later,
  commits 5eb2c10 and 95e2535 by hombx, after VODKA (skuza-oss) #3996): the
  swap chain goes into the title's own window, not a mod's dialog or
  overlay; here the title's windows are known by its `CreateWindowEx`
  instead of a window property (`crates/palmline-gpu/src/host/present.rs`,
  `crates/palmline-hle/src/modules/lifecycle.rs`; no switch; with tests).

- vodka-rdna (VGLALALA, https://github.com/VGLALALA/vodka-rdna, GPL-3.0-or-later,
  commit bee70e6, after larp-more-better v0.6.3): a comparing sampler takes
  the place of the reduction type instead of adding the comparison bit, so a
  minimum sampler no longer becomes a maximum one in shadow filtering
  (`crates/palmline-shader/src/emit/sampler.rs`, `emit/mod.rs`,
  `crates/palmline-gpu/src/shader_replace.rs`; no switch; with a test).

- clancy-larp (ka1qux, https://github.com/ka1qux/clancy-larp, GPL-3.0-or-later,
  commit 30603f8 by Vladyslav Kashtelyanov, with 8dbcd46 checked against
  our build of 3592426e3e9142d8, which already stops each candidate loop at
  4095): on AMD cards the seven ray-walk replacements are left to the
  translation's own host ray queries (`crates/palmline-gpu/src/shader_replace.rs`,
  `host.rs`, `host/device.rs`, `pipeline/manifest.rs`;
  `PALMLINE_RT_WALK_REPLACE=1` uses them there as before, off by default;
  NVIDIA and Intel unchanged; with tests).

- clancy-larp (ka1qux, https://github.com/ka1qux/clancy-larp, GPL-3.0-or-later,
  commit 34b4b6b by Giancarlo Pereira): a small card's memory is reserved
  for the process (`IDXGIAdapter3::SetVideoMemoryReservation`), up to what
  the system can reserve and never over the layer's budget, looked at once
  a second at most without waiting on another thread
  (`crates/palmline-gpu/src/cardmem.rs`, `host/device.rs`,
  `host/card_clock.rs`, `pipeline/manifest.rs`; `PALMLINE_VRAM_RESERVE`,
  on under 10 GiB, `0` off, `1` on for any card; with tests).

- clancy-larp (ka1qux, https://github.com/ka1qux/clancy-larp, GPL-3.0-or-later,
  commit 83c0cd8 by ka1qux; 7037068 and 05d7bbe read, not needed here, as
  no pipeline is struck for a removal alone): an access violation of the
  driver's code on a thread inside a pipeline creation call, followed by a
  device removal within 5 s, strikes that pipeline alone in `warm-bad.txt`
  (an entry when struck before), not the others in the making
  (`crates/palmline-gpu/src/pipeline/blobs/faults.rs`, `pipeline/blobs.rs`,
  `pipeline/make.rs`, `pipeline/make/guard.rs`, `pipeline.rs`,
  `host/notes.rs`; `PALMLINE_COMPILER_GUARD=0` off, on by default; with
  tests).

- liveleek (vashle-da-best, https://github.com/vashle-da-best/liveleek, GPL-3.0-or-later,
  1.3.43, 19a24d2): ray tracing's position copies read nothing for a geometry with
  no vertices, where the clamp of its indices is gone; and the barrier between
  those copies and the structure builds offered on any host for tests
  (`crates/palmline-gpu/src/rt/shaders.rs`, `rt/record.rs`;
  `PALMLINE_RT_COPY_BARRIER`, unset as before).

- VDL-FSR (HJYang, https://github.com/HJY-hajiyang/VDL-FSR, GPL-3.0-or-later,
  0.4.0, 08a111b) as carried by vodka-rdna (VGLALALA,
  https://github.com/VGLALALA/vodka-rdna, GPL-3.0-or-later, a757f2b), after
  the XeFGUnlock research and the XeFGPacing engine of OptiScaler / AMD-NR
  (OptiScaler and contributors, https://github.com/optiscaler/OptiScaler;
  AMD-NR---OptiScaler by 3zwr1; Coldwood1026; GPL-3.0 as VDL-FSR credits
  them): XeSS frame generation 3x and 4x off Intel cards. The five places of
  `libxess_fg.dll` 1.3.1.78 that hold its one-frame cap, its time stamp and
  size, written anew around checks of every byte before and after a write
  (`crates/palmline-gpu/src/xeunlock.rs`), and the pacing of its generated
  pictures through its present, scheduler and deadline thunks
  (`crates/palmline-gpu/src/xepacing.rs`, fitted to Palmline, with checks of
  the functions it calls and their callers); the multiplier asked, held and
  said (`crates/palmline-gpu/src/xefg.rs`, `dlssfg/asking.rs`;
  `PALMLINE_XESS_FG=3`/`4`, `PALMLINE_XESS_FG_PACING`; with tests). Intel's
  library is not part of Palmline and its file is never changed.

- larp (larpcity, https://git.larpcity.xyz/larpcity/larp, GPL-3.0-or-later):
  the host view heap's slot guards (commit d8c0d10, #336, ExzoTikStyle): the
  idle value of the slot made ahead neither waits nor is reserved, a failed
  reservation leaves the one held, and slots outside the heap are refused
  where a texture's slot is made null, where a record is written and where a
  slot is described (`crates/palmline-gpu/src/descriptor/host/ahead.rs`,
  `host/mirror.rs`, `host/describe.rs`; with tests).

- larp (larpcity, https://git.larpcity.xyz/larpcity/larp, GPL-3.0-or-later):
  the world-load window opened as the render phases' build begins (commit
  4f0dd24, #323, DanteP, with Jesse Casco and vanya890): open until the
  build's pipelines are made, during the menu's hold and after a long stay
  at the menu alike, its cap and time written once
  (`crates/palmline-gpu/src/pipeline/make/world_load.rs`, `make/creation.rs`,
  `make/hold.rs`, `pipeline.rs`, `apps/palmline/src/hooks/phases.rs`; with
  tests).

- vodka (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0-or-later,
  commit b9378de by skuzadev, after Tequila v0.3.0 by recompdev, 49973e7,
  GPL-3.0) as carried by vodka-rdna (VGLALALA,
  https://github.com/VGLALALA/vodka-rdna, GPL-3.0-or-later, 3f0ab43): a
  DualSense's or DualShock 4's centred stick reads exactly 0, 128 steps
  below the centre and 127 above, the ends still -1 and 1
  (`crates/palmline-hle/src/modules/gameinput/playstation.rs`; with tests).

- vodka (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0-or-later,
  commits 03bb7da and 2839869 by skuzadev) as carried by vodka-rdna
  (VGLALALA, https://github.com/VGLALALA/vodka-rdna, GPL-3.0-or-later,
  502b252): DRED walked once when several threads fail on a removed device,
  the first keeping the gate through the failure report and the others
  waiting 2.5 s at most, never on their own report; an empty page fault and
  breadcrumbs pair asked for again after 25 ms; the removal reason last
  before the debug layer's messages; no device made by a failure
  (`crates/palmline-gpu/src/host/failure.rs`, `host/submit.rs`,
  `host/relay.rs`; with tests).

- vodka (skuza-oss, https://github.com/skuza-oss/vodka, GPL-3.0-or-later,
  commit 8df4d24 by skuzadev, after Tequila's two-phase slot retirement) as
  carried by vodka-rdna (VGLALALA, https://github.com/VGLALALA/vodka-rdna,
  GPL-3.0-or-later, e8b3277): freed view slots retired in two phases, past
  the presents' queue: stamped only by the submitting thread, with its next
  submission, once one frame past the swap chain's back buffers (one more
  while frame generation runs) has begun; pressure past the limit warned of
  and counted, never pushed early (`crates/palmline-gpu/src/slotfree.rs`,
  `host/present.rs`, `host.rs`, `pipeline/manifest.rs`;
  `PALMLINE_SLOTFREE_TWO_PHASE`, on by default, `0` off; with tests).

- Legend (fixafail, https://github.com/fixafail/Legend, GPL-3.0-or-later,
  commit a5b916a): raw buffer reads in the replacement programs
  002e93a6cc2aa355, 07c93bfb77fecebb, 0e64f14fae060d04, 96ccb14ef981fd85
  and 6d7fe7745ab9c6d8 apply their own slot's byte shift, and a test names
  every raw access without it (`shaders/replace/`,
  `apps/palmline/tests/shader_sources.rs`); the same shift in
  559d9f0184e15fe3, which the test found.

- Legend (fixafail, https://github.com/fixafail/Legend, GPL-3.0-or-later,
  commit f02a1fd): mesh primitive corners read as a 9-bit vertex index
  plus an edge flag by default, so a primitive with an edge flag set is no
  longer culled (`crates/palmline-shader/src/emit/mod.rs`;
  `PALMLINE_MESH_EDGE_FLAGS`, on by default, `0` off; with tests).

- Legend (fixafail, https://github.com/fixafail/Legend, GPL-3.0-or-later,
  commits 73ef2be and 1fcedc3): ten more programs whose indirect records
  were read back over 65,535 groups in x at 1440p/2160p run in parts, the
  four of the ray-traced lighting's highest quality at every quality
  (`crates/palmline-gpu/src/indirect.rs`; with tests).

- Fireball (zinpod, https://github.com/zinpod/Fireball, GPL-3.0-or-later,
  commit 10ae0b9): the heaps of an alias-pool layout the
  title replaced go to the lowest residency priority while the host keeps
  them alive (`crates/palmline-gpu/src/poolheap.rs`, `residency.rs`;
  `PALMLINE_ALIAS_RETIRED_LOW`, on by default, `0` off; with tests).

- Legend (fixafail, https://github.com/fixafail/Legend, GPL-3.0-or-later,
  commits fc9bb4c and bccb2f0 by fixafail; after larp pull request 3386 by
  Xyzstk and LowBacon/NonbigR 13c8a6b1, the offline pair after
  Neo-AzTeK/Causeway ea57b9f5): a mesh program whose outputs pass the D3D12
  limit of 32 KiB linked to each pixel program it is drawn with, both
  translated again with only the fields the other uses, as shader cache
  entries of their own, and the whole interface again where the link does
  not hold or the driver refuses it; the offline check of such a program as
  a compute writer and a vertex reader (`crates/palmline-shader/src/emit/mesh_link.rs`,
  `emit/bitcode/mesh_compute.rs` and its GPU test, `emit/bitcode.rs`,
  `emit/shader.rs`; `crates/palmline-gpu/src/pipeline/host.rs`,
  `shader_cache.rs`, `pipeline.rs`; `apps/palmline/src/translate.rs`;
  `PALMLINE_MESH_LINK=0` off, on by default; with tests).

- vodka (skuza-oss/vodka, GPL-3.0-or-later; c21b51c, v8816, after vodka pull
  request 4232, 64aa40e605; the same change in apxllxz/Aetos 1e85539): a slot
  of a shared small page that a storage read still writes rests when it is
  freed and is given out again only once the read is over, asked about once
  per mapping and only when its class would need a new page
  (`crates/palmline-gpu/src/pager.rs`, with tests).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 9cd83d07b, VGLALALA; the
  same change in triadwoozie/uniVIed f69eb33): on a card under 10 GiB the
  heaps of owned copies keep a slack of 16 MiB instead of 64, and no new one
  is made once the card's use is at or past the target
  (`crates/palmline-gpu/src/ownedslab.rs`, `cardmem.rs`,
  `PALMLINE_SMALL_CARD_SLAB=0` off, on by default; with tests).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 48db7fe, VGLALALA, after
  skuza-oss/vodka 60e4ffd and 07bf934 by skuzadev): a switch that scopes the
  wait after a call's ray-tracing structure builds to the buffers it knows,
  with the positions' pool and counts where the call wrote them, for
  measuring what the global wait costs (`crates/palmline-gpu/src/rt/record.rs`,
  `PALMLINE_RT_SCOPED_BARRIERS=1`, off by default; with tests).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 56eaa08, VGLALALA, after
  skuza-oss/vodka 0585b40 and 613d1d9 by skuzadev, which names neon-agi/tequila
  for the charge of the kept-apart bytes alone): while the alias pool shares
  memory, its R11G11B10_FLOAT members (the previous frame's scene colour that
  water samples) keep memory of their own where the card has room for their
  bytes with the streamed textures' reserve kept, and the pool is laid out as
  before where it has not; switches for the formats kept apart, the formats
  that share only whole, and the least shared fraction
  (`crates/palmline-gpu/src/poolheap.rs`, `PALMLINE_ALIAS_OWN`,
  `PALMLINE_ALIAS_WHOLE`, `PALMLINE_ALIAS_SHARE_MIN`; with tests).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; e57832c, VGLALALA, after
  skuza-oss/vodka 613d1d9 by skuzadev): the copy into a view the title placed
  in another format's memory is bracketed by a write-after-read and a
  read-after-write texture barrier over all its subresources, in the common
  layout it rests in (`crates/palmline-gpu/src/texture.rs`,
  `PALMLINE_ALIAS_COPY_BARRIERS=0` off, on by default; with a test).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 08c8d04, VGLALALA, after
  skuza-oss/vodka 0.7.8 by skuzadev, who adapted it from nerofrizzy/Whiskey
  v0.1.1 by frizzynero, GPL-3.0): two code edits of
  `deferred_tiled:CS_DepthProcessingHBO` keep the low nibble of the OR
  reduction it packs into its tile flags (black squares in sunlight)
  (`crates/palmline-shader/src/emit/by_hash.rs`, `PALMLINE_SUN_TILE_PACK=0`
  off, on by default; with a test).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 08c8d04, VGLALALA, after
  skuza-oss/vodka 0.7.8 by skuzadev and the table of PandaChanMan#1221,
  GPL-3.0): six point and capsule light programs sample the far street lamps'
  light profiles as cube arrays, the face and slice taken apart from the
  console's face coordinate (`crates/palmline-shader/src/emit/by_hash.rs`,
  `emit/by_hash/cube_arrays.rs`, `emit/lower/image.rs`,
  `emit/lower/descriptors.rs`, `PALMLINE_CUBE_ARRAYS=0` off, on by default;
  with tests).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 08c8d04, VGLALALA, after
  skuza-oss/vodka 0.8.x by skuzadev, vodka #3969): the walk that branches on
  plain conditions stops after 64 steps (a value defined by itself in a block
  nothing reaches was peeled for ever), and on AMD runs once more after the
  clean-up rounds (`crates/palmline-shader/src/emit/bitcode/opt.rs`, under
  `PALMLINE_PLAIN_BRANCHES`; with a test).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 09c65b1, VGLALALA, after
  skuza-oss/vodka 07bf934 and 82200c5 by skuzadev): on a card under 10 GiB a
  shared buffer of ray tracing's prebuilt structures is 2 MiB instead of
  4 MiB, a structure over half of it still has one of its own
  (`crate::cardmem::small_card_seen`; `crates/palmline-gpu/src/rt/slabs.rs`,
  `PALMLINE_RT_SLAB_MB=1|2|4`; with tests).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 802c39c, VGLALALA, after
  skuza-oss/vodka a9d7e41 and the geometry tile heaps of 7132b81 (#3521) by
  skuzadev): on a card under 10 GiB streamed geometry's reserved buffers are
  mapped in 2 MiB chunks from 8 MiB heaps of their own, and the opt-in
  placement in the fullest chunk first (`crates/palmline-gpu/src/pieces.rs`,
  `heaps.rs`, `sparse.rs`; `PALMLINE_SMALL_CARD_GEOMETRY=0` off, on by
  default; `PALMLINE_GEOMETRY_FULLEST_FIRST=1`, off by default; with tests).

- vodka-rdna (VGLALALA/vodka-rdna, GPL-3.0-or-later; 5544554, VGLALALA, after
  the top-level visibility rule of skuza-oss/vodka 07bf934 (#3295) by
  skuzadev): a trace binds only a build of its top level that its own list
  recorded or that has been submitted, a top level keeps the earlier builds a
  trace on another list may still bind, and with none the trace counts as over
  a top level not built yet (`crates/palmline-gpu/src/rt/structures.rs`,
  `PALMLINE_RT_LIST_VISIBILITY=0` off, on by default; with tests).

- moscow-squirrel (kasetex/moscow-squirrel, GPL-3.0-or-later; 1fcba03 and
  0c154a5 by hombx): a device-removed report of a list stopped at a barrier
  right behind other barriers steps back over them and lists the work they
  wait for, and always names the stopped command, also past the cap of
  twelve (`crates/palmline-gpu/src/host.rs`; with tests).

- moscow-squirrel (kasetex/moscow-squirrel, GPL-3.0-or-later; 82eeaab by
  Alessandro Maria Calista, skuza-oss/vodka PR #4483): a title job whose
  object was destroyed while it was queued is skipped before its lock is
  taken, and a job on an object destroyed right after that check takes the
  title's own skip branch in the crash handler, written anew as a jump stub
  beside the other title guards (`apps/palmline/src/hooks/title_guards.rs`,
  `crates/palmline-loader/src/stale_job.rs`, `crash.rs`;
  `PALMLINE_STALE_JOB_GUARD`, on; with tests).

- Ravana (iamsandakelum/ravana, Sandakelum Senevirathna, GPL-3.0-or-later;
  25b37c2): the title's pool of 48-byte draw records made four times its
  size where its first arena has room, the configuration's size kept where
  it has not, with a pool line, its guard over the arena's check a jump stub
  (`apps/palmline/src/hooks/record_pool.rs`, `run.rs`;
  `PALMLINE_RECORD_POOL_ROOM`, on; with tests).

- Ravana (iamsandakelum/ravana, Sandakelum Senevirathna, GPL-3.0-or-later;
  2dc9e8d on 54878f4): the constant heap's overflow as a tail behind the
  title's last graphics arena, the last arena's size passed to the
  reservation larger while the title's record keeps the configured one, so
  the title reserves, pages and maps the tail with the arena
  (`apps/palmline/src/hooks/constant_heap.rs`;
  `PALMLINE_CONSTANT_HEAP_GUARD`, on by default; with tests).

- Legend (fixafail, https://github.com/fixafail/Legend, GPL-3.0-or-later,
  commit 9a93a04): the upper half of a 32 x 32-bit product (`s_mul_hi_*`,
  `v_mul_hi_*`) is DXIL's two-result product, not a 64-bit product shifted
  down, which NVIDIA's compiler read as the lower half where the factors are
  the same for the whole group (bright areas in lighting and GI); the
  replacement programs take it from `high_product.hlsli`, and a test keeps
  64-bit products out of them (`crates/palmline-shader/src/emit/lower/operands.rs`,
  `shaders/replace/`, `apps/palmline/tests/shader_sources.rs`; with tests).

- moscow-squirrel (kasetex/moscow-squirrel, GPL-3.0-or-later; 5dcce49e by
  Masimar, cherry-picked from 6f4918cf): `tex_release` of a texture with
  description flag 0x40 that still names memory is said once and goes on as
  the title does after its assert, instead of stopping the game (a mod's
  script picture given back) (`apps/palmline/src/mips.rs`; with tests).

- larp (larpcity, https://git.larpcity.xyz/larpcity/larp, GPL-3.0-or-later):
  the crash dump written from outside the crashing process (commit 61d2396,
  #6904, gamingwithhomie): a hidden second palmline.exe, which serves only
  the process that started it, writes the minidump from a copy of the
  exception that is never freed, ends the crashed game past its limit, and
  leaves no half file; inside the process under Wine, with
  `PALMLINE_CRASH_DUMP_INSIDE=1` or when the helper does not start
  (`crates/palmline-loader/src/crash_dump.rs`, `crash.rs`,
  `apps/palmline/src/main.rs`; with tests).

- Darner (trustno1-coder, TrustNo1's version, git.gtahub.st/TrustNo1/Darner,
  GPL-3.0-or-later; 91f07f8f by GCSC666, merged as 7c6b8147, #1149): a full
  pool of the title's 48-byte draw records caught in its allocator, which
  then hands out the title's none record and a 64-byte scratch record of the
  thread's instead of a null, with the test that runs the stub on eight
  threads at once; and the 40,000-slot return list the pool may not outgrow
  (`apps/palmline/src/hooks/record_pool.rs`, `heap_events.rs`, `run.rs`;
  on, also with `PALMLINE_RECORD_POOL_ROOM=0`; with tests).

- Darner (trustno1-coder, TrustNo1's version, git.gtahub.st/TrustNo1/Darner,
  GPL-3.0-or-later; 969bdf54 by Jesper-Andersson, merged as affb8d24, #926):
  waterfall loops over an M0 register index (`v_movrels_b32`,
  `v_movreld_b32` with a first-lane M0) proven like a descriptor's loop and
  run once per lane (`crates/palmline-shader/src/resource.rs`, `lib.rs`;
  `PALMLINE_MOVREL_WATERFALL`, on; with tests).

- Darner (trustno1-coder, TrustNo1's version, git.gtahub.st/TrustNo1/Darner,
  GPL-3.0-or-later; bb4df555 by andrewpozdnakov7-jpg, after Darner #659 by
  Nyutt and #538 by holoslicer): a frame wait with a zero time-out returns
  without `sleep(0)`, which gives the thread's turn away on Windows
  (`crates/palmline-gpu/src/frame.rs`; no switch; with a test).

- Darner (trustno1-coder, TrustNo1's version, git.gtahub.st/TrustNo1/Darner,
  GPL-3.0-or-later; ae6d50b3 by Jesper-Andersson and a73884f1 by
  andrewpozdnakov7-jpg, merged as fbfdb5f0, #949): the DLSS jitter phase
  count rounded up in whole numbers instead of cut off, 24 for Balanced
  (`crates/palmline-gpu/src/dlss.rs`; no switch; with a test).

- Darner (trustno1-coder, TrustNo1's version, git.gtahub.st/TrustNo1/Darner,
  GPL-3.0-or-later; 01760cfa by Jesper-Andersson, merged as 422be6db, #953):
  the SDR range (0, 100 and 100 nits) written to the title's HDR mode
  structure when HDR is declined (`crates/palmline-hle/src/modules/
  display.rs`; no switch; with a test).

- vodka-amd (masyaprogg1488-oss/vodka-amd, GPL-3.0-or-later; 8cc98be by
  CblH_IIIJ1IOXN, 0.8.4, after recompdev/tequila 23e524a5): DirectStorage
  reads whose classes stand at equal virtual times start from the most
  urgent class (`crates/palmline-hle/src/modules/dstorage.rs`; no switch;
  with a test).

- Cal (JamesCicada/Cal, GPL-3.0-or-later; a51e136 by JamesCicada, after
  VODKA #4617): the card's ceiling on the warm start stops the quad mask
  variants made while the title is held together with the pipelines drawn
  in earlier runs (`crates/palmline-gpu/src/pipeline/make.rs`,
  `make/residency.rs`; `PALMLINE_PRELOAD_CARD_TENTHS`, 6; with a test).

- vodka-shot (zbigniewstefaniuk/vodka-shot, zayn, GPL-3.0-or-later; commit
  0662c691): the kept views a table's entries name are asked for ahead of
  their lookups with a prefetch, a hint that reads nothing and makes no page
  (`crates/palmline-gpu/src/descriptor/stage.rs` `load_ahead`,
  `descriptor.rs`, `draw/stand.rs`; `PALMLINE_TABLE_PREFETCH`, off by
  default; with a test).

- larp (larpcity/larp, GPL-3.0-or-later; c3b32ce1d, #550 by ExzoTikStyle):
  a group barrier fences the views only from the first access that may
  alias one; aligned reads of up to four dwords from a root view as one
  load; one directory lookup for a naturally aligned span of title memory;
  aligned constant rows read whole; the counter of a wave64 program run in
  waves of 32 cleared by thread zero and taken by lane zero only; the
  multi-dword group memory reads of idle lanes skipped
  (`crates/palmline-shader/src/emit/lower*`, `emit/bitcode*`; no switch;
  with tests and `tests/perf_parity.rs`).

- funk-larp (funkyraptorzz/funk-larp, GPL-3.0-or-later; a0597fd, 283c6a3,
  3e56444, a92de39 and 08c8c81 by finn): hand-written replacements for the
  screen-space radiance probes' final gathers 2dc364df5d3278b8 and
  940c2635dc1312f4 and their temporal accumulation 34fb51b8a0312e82, run
  in waves of 32 and left to the translation on a host of wider waves; the
  accumulation's build with two console groups to a host group, taken with
  `PALMLINE_WIDE_GROUPS=1` (`shaders/replace/`,
  `apps/palmline/build_support/wide_groups.rs`,
  `crates/palmline-gpu/src/shader_replace.rs`; with tests).

- Legend (fixafail, https://github.com/fixafail/Legend, GPL-3.0-or-later,
  commits 0e99b3d5, 94d6d58b, f43baaa6, 0ce9ab04 and 37df2b61): the line
  of a lost device and of a failure says how the card's and the process's
  memory stood and how many residency and structure requests were refused
  (`crates/palmline-gpu/src/cardmem.rs`, `host/failure.rs`, `host/notes.rs`);
  a Reflex sleep that lasts 250 ms or more five times in a row is given up
  until frame generation is asked for or turned off again
  (`crates/palmline-gpu/src/reflex.rs`; with tests).

- Legend (fixafail, https://github.com/fixafail/Legend, GPL-3.0-or-later,
  commits 9fd1fe50 and 56324250): the six sites of the alias pool's size
  are patched together or not at all, and a run whose code was left half
  changed stops before the title starts (`apps/palmline/src/hooks/heaps.rs`;
  with tests).

- Flint-VI (VexFlint/Flint-VI, GPL-3.0-or-later; the signal map of the
  title's reflections in `docs/TODO.md`, 6d63d57d, tested by 305a9c6b, Vex;
  Flint-VI's own work): which views of the title's spatial filters of its
  reflections hold the traced light, the rays' hit distances, the ray words
  and the filter's output. Palmline's pass after those filters is written
  from that map and the programs' own code; no code of Flint-VI's is in it
  (`crates/palmline-gpu/src/rr/reflections.rs`, `crates/palmline-gpu/src/
  dlss.rs`; `ray_reconstruction_raw`, off by default; with tests).

- VODKA-ULTRA (Mifu, https://codefloe.com/Mifu/vodka-ultra, GPL-3.0-or-later;
  pull request #1081 of skuza-oss/vodka by BennettStaley): the idea of
  opening the window at a chosen point of the desktop, so that a swap chain
  larger than the main monitor keeps tearing and variable refresh on a
  larger one. Written anew for Palmline from that idea, with the window
  fitted to the chosen monitor's work area and a line at the start that
  says when a swap chain larger than its monitor loses them
  (`crates/palmline-gpu/src/host/host_window.rs`, `host/present.rs`,
  `crates/palmline-hle/src/modules/lifecycle.rs`; `PALMLINE_WINDOW_POS`;
  with tests).

- vodka-shot (zayn, https://github.com/zbigniewstefaniuk/vodka-shot,
  GPL-3.0-or-later, commits 460b2ce3 and 13f1031b): the title's queue put
  behind a lock, a put inside another on the same thread taking none, and
  the function's place and first bytes in build 1.0.2.1
  (`apps/palmline/src/hooks/queue_put.rs`, `crates/palmline-game/src/
  hooks.rs`; `PALMLINE_QUEUE_PUT_LOCK`; with tests).

- larp (larpcity/larp, GPL-3.0-or-later; 86b6f70, #557 by ExzoTikStyle):
  on NVIDIA's driver 610.74 the release of a warm pipeline nobody asked for
  and every swap chain Present take turns, so that the driver's job manager
  and a shader job are not waited for crosswise; on other drivers no lock
  (`crates/palmline-gpu/src/host/submit.rs`, `host/present.rs`,
  `host/device.rs`, `pipeline/make.rs`; with tests).

- larp (larpcity/larp, GPL-3.0-or-later; 9c0d858, #552 by Logan): the wait
  for fewer lists in the air after a late send comes after the submission
  lock is let go, once for a split submission
  (`crates/palmline-gpu/src/host/submit.rs`, `host/sendprep.rs`; with
  tests).

- larp (larpcity/larp, GPL-3.0-or-later; ba7841b, #575 by Logan): the
  translation's clean-up folds first-lane reads of values the same in every
  lane and non-uniform marks of heap handles that are uniform, with guards
  for the exit values of parted loops and for handles that leave the block
  (`crates/palmline-shader/src/emit/bitcode/opt.rs`; with tests and
  `tests/perf_parity.rs`).

- larp (larpcity/larp, GPL-3.0-or-later; d5623f8, #576 and 5c886c0, #558 by
  Logan): frame generation's copy textures of the colour without the
  interface let go once it is off; the heap of owned copies placed in now let
  go once its copies are gone; where small copies are packed, one of up to
  192 KiB goes to a packed heap and not to a heap of owned copies
  (`crates/palmline-gpu/src/hudless.rs`, `ownedslab.rs`, `copyheaps.rs`,
  `shadow/making.rs`, `host/retiring.rs`; with tests).

- larp (larpcity/larp, GPL-3.0-or-later; 2f9219c, #566 by Dr.Jumbled): an
  immediate sampler's secondary LOD bias added to its first, and the sum of
  both kinds of sampler held to D3D12's range by one function
  (`crates/palmline-shader/src/emit/sampler.rs`, `emit/sampler_tests.rs`,
  `crates/palmline-gpu/src/sampler.rs`; `PALMLINE_SECOND_LOD_BIAS`; with
  tests).

- larp (larpcity/larp, GPL-3.0-or-later; a215cb7, #548 and 8fa73d3, #541 by
  vanya890; 9eec33c, #560 by Dr.Jumbled): an audio result's event set after
  the connection's lock is let go; the movies' decisions read under a shared
  lock; what the decoded store's identity hashes
  (`crates/palmline-hle/src/modules/apu.rs`, `modules/bink.rs`,
  `modules/dstorage/store.rs`; with tests).

- larp-more-better (larp-more-better, https://github.com/larp-more-better/larp-more-better,
  GPL-3.0-or-later; 82a3657): the PlayStation pads' haptics over Bluetooth
  (report 0x32) and in haptics mode, with the motors as a hum on the
  actuators and a low-pass below the pad's fold-back; the pad speaker (the
  title's Pad mix group, route 6), the police radio on it, its level and the
  speaker or headphone-jack path; the PS5 feel (haptics gain, engine haptics
  per vehicle class, pad-shake levels); the title's Vibration & Haptics
  Strength at 0 muting the PlayStation pads; trigger rumble off; trigger
  strength in percent; the HID slot assignment
  (`crates/palmline-hle/src/modules/gameinput/haptics.rs`, `band.rs`,
  `feel.rs`, `feedback.rs`, `playstation.rs`, `playstation/host.rs`,
  `ps5_trigger.rs`; with tests).

- dualsense-ps5-compatibility (StuartVoid,
  https://github.com/StuartVoid/dualsense-ps5-compatibility,
  GPL-3.0-or-later; 4061d53), by way of larp-more-better: the DualSense
  haptics over Bluetooth (report 0x32, its link check), the motors as voices
  on the actuators, the pad speaker and the police radio on it
  (`haptics.rs`, `playstation.rs`, `playstation/host.rs`). Its own sources,
  as it names them: the USB haptics by lobomfz (VIctory-xmem pull request
  273); the rumble voices and the Bluetooth link check from VODKA pull
  request 518 (swad231), after larpcity/larp pull requests 1909 and 3351
  (GPL-3.0); the police radio on the speaker from larpcity/larp pull
  request 3116 (a-elkaim, GPL-3.0); the speaker under larp-more-better by
  felix-297 (pull request 1).

- DualSense PS5 Parity (Chris346logo,
  https://github.com/Chris346logo/dualsense-ps5-parity, GPL-3.0-or-later;
  b6f2617), by way of dualsense-ps5-compatibility and larp-more-better: the
  PS5 feel (haptics gain, engine haptics, pad-shake levels; `feel.rs`), the
  low-pass below the pad's fold-back (`band.rs`) and the speaker routing
  (route 6, `haptics.rs`).

- SAxense (Sdore, https://github.com/egormanga/SAxense, MPL-2.0): the
  layout of the DualSense's Bluetooth haptics report, from its research
  (no code).

- DS5Dongle (awalol, https://github.com/awalol/DS5Dongle, MIT): the
  measurement of the DualSense actuators' 1.5 kHz limit behind the
  low-pass (no code).

- The DualSense's report layouts (the headphone bit of its input report;
  the speaker path, volume and preamp bytes of its output report) as the
  Linux kernel's `hid-playstation` driver documents them; the code that
  reads and sets them is Palmline's own.

All of it is licensed under the GNU General Public License, version 3 or
later (`LICENSE`). This repository contains no game files, code or assets.
