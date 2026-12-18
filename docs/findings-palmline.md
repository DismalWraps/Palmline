# Palmline: findings (local)

Measured on an RTX 5090 / Ryzen 7 9800X3D, house of the free-roam save, 200 s, the title's own upscaler, no
frame generation. "Windows" are the host's one-second fps samples, one every 5 s.

## 2026-12-06: pipelines first used in play wait for a blob's read

After the larp merge (01719ea), house runs showed hitches of 1-3.5 s just after the world began (ph3: 27.5 fps
mean, windows at 2, 6 and 7 fps). At a start after the first, every graphics pipeline nothing has asked for is
passed over while the title is held, as its blob is on disk; the first draw with it in the world makes it on
the drawing thread.

Timed by part (`pipeline::spent`, said in the "waited for its pipeline in play" line): the whole wait is the
blob's **read from disk** (`reading_blob_ms=291`, `created_with_blob_ms=0`) for an 8 KB file on an NVMe SSD.
The same reads timed outside the game: median 1.6 ms, 99th percentile 92 ms, longest 180 ms. The cost is the
file's open, not the disk. In the window after the world began: 925 waits, 7.8 s waited (ph4).

Fix: the keys of graphics pipelines a draw first asks for once the title has its input are noted
(`played-pipelines.txt` beside the blobs, `created::KeyList::Played`). The next start makes those from their
blobs while the title is held and keeps them (`Pending::played`).

| run | build | fps mean | lowest window | windows < 26 | longest present gap after the world began | pipeline waits, first world window |
|---|---|---|---|---|---|---|
| ph3 | before | 27.5 | 1.9 | 3 | 3,520 ms | (not counted) |
| ph4 | timing only | 29.2 | 6.1 | 1 | 2,390 ms | 925, 7,805 ms |
| ph5 | list written | (as ph4) | | | 2,362 ms | 929, 5,764 ms |
| ph6 | list read (1,300 kept) | 29.8 | 26.2 | 0 | 1,872 ms | 260, 711 ms |

In ph6, after the world's first window, one present gap above 150 ms (168 ms) against five in ph4 (232-272 ms,
each with pipeline waits). Process memory +220 MB for the kept pipelines. Left: the gap at the world's first
frames (1.9 s, of which 0.7 s are pipeline waits) and a 1.4 s gap at the menu, seen in ph4 as well.

## 2026-12-06: where RAM and VRAM go, and the commit the card's memory costs

Drive (route user-auto-3, 600 s) and house runs, figures from the layer's memory line (now said at info, every
30 s) and a read-only map of the process's committed memory (VirtualQueryEx, outside the process).

- **Resident** (private and resident): about 10.5 GB in the drive. The title's own memory (its addresses) about
  6.4 GB committed, of it its write-combined heap 1.55 GB; host copies of title memory 1.1 GB on the card.
- **Card**, house after 2 min: 10.4 GB in use: texture objects 3.4, streamed textures 3.1 (of it kept mip
  textures 1.3-1.5), copies of title memory 1.3, geometry 0.9, ray tracing 0.4.
- **Commit**: the process's private commit reached 32 GB in a drive, 19.5 GB of it write-combined memory on the
  host side that runs with the card's memory in use, byte for byte (house 10.4 GB card / 11 GB; drive 19.9 GB /
  19.5 GB), most of it not resident: Windows charges the card's memory to the system's commit too.
- **What grows**: the kept mip textures, a cache bounded by the card's budget alone (target 29.4 GB of 31.4 GB):
  11.6 GB after 9 min of driving, the card's use 21.7 GB. On this PC (96 GB RAM, commit limit 120 GB) harmless;
  on a PC of 16-32 GB the commit limit is near.
- The title never asks how much memory it uses (`XMemGetWorkingSetStatistics`: 0 calls), so what it is told
  there does not shape its streaming.

Bound (cardmem `commit_room`): the target is also the card's use plus the system's free commit beyond a reserve
(an eighth of the commit limit, at least 4 GB; `PALMLINE_COMMIT_RESERVE_GB` names another). Tested with the
reserve set to 46 GB (a PC short of commit): the card's use held at 10.4-10.7 GB for the whole drive (pm5: grew
to 21.7 GB), the cache dropped as it filled (12,000-23,000 textures a minute). The cost of having no cache: 29.5
fps mean, 4 windows below 26, 18 present gaps above 100 ms, 14 of them without pipeline waits (pm6, cache
whole: 29.9, 1 window, 11 gaps, 5 without). The cache is worth its memory where there is commit for it; the
bound only takes it where there is not.

Drive with the list of pipelines first used in play (9fc0d0d): pm5 (list written) 27.7 fps, 23 windows below
26, waits were the driver's creation from the blob (250-850 ms each, read 2-13 ms); pm6 (2,342 kept) 29.9 fps,
1 window below 26 (25.0, at the world's start), median frame 33.3 ms.

## 2026-12-06: the list of pipelines first used in play, built into the program

The keys of `played-pipelines.txt` are the title's description of a pipeline (its shaders' hashes and its
graphics state), the same on every PC. The runs' list (2,376 keys, house and drive) is now built into the
program (`assets/played-pipelines.txt`); a PC's own file adds to it. A first start on another PC still makes each
of those pipelines once (without a blob), but during the start's hold and not in play.

House run ph9 with only the built-in list (the PC's own file moved aside): kept_for_play 2,376, 29.7 fps mean,
one 5-s window below 26 (22.8, at the world's start).

The pause when the world is entered (1.9 s in ph6; 2.1-3.5 s in earlier larp runs) is the title's own: with
`PALMLINE_STALL_S=1` the stall report says no thread of ours noted a wait during it. The 1.4 s gap in the menu
falls in the start's hold, where the pipelines are made; both stay.

## 2026-12-06: Palmline without ray tracing (read from the code, then runs)

Host ray tracing is off when `crate::rt` has no `Ready`: the builder's imports are not hooked (`run.rs`
`bvh_builder`), the card is below ray-tracing tier 1.1 (cards without DXR, tier 1.0 cards: inline ray queries need
1.1), its set-up fails, or now `PALMLINE_BVH_BUILDER=0`. The switch takes the same path as such a card, so it tests
what low-spec testers get. On that path:

- The title's prebuild is the console library's own, its structure memory functions run as they were, and its
  build, rehydrate and copy calls make nothing. The builder's own programs never run (`of_builder`).
- Every program that traces is dropped, its outputs left as they were: the six translated with ray-query sites
  (`emit/sites/table.rs`: `IrradianceCache_ShadowTrace_WithFar`, `CS_RaytraceShadows_Mixed`,
  `LaserLightShadowRaytracing`, `CS_GatherAlphaVBuffer_WithFar`, `CS_Primary_GatherVBuffer_WithFar`,
  `CS_ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar`) at `rt::structure`, and every replacement
  with declared structure views or a `heap` line (59 of `shaders/replace` use ray queries: the eight
  `ScreenProbes_TraceRays_*` variants, `CS_RTDistantShadowTrace*`, the gathers above) at `rt::structure` /
  `rt::heap_structures`. On a card below 1.1 their pipelines could not be made either.
- Programs whose walk the translator did not substitute (`walks_unbuilt`) run as with ray tracing on: they walk
  console structures that nothing builds in either case.
- The passes after the traces run with what the traces' outputs held: zeros of a new texture or an earlier use of
  the memory. Among them `CS_ScreenProbes_TemporalResolve` (the diffuse indirect light: black rooms, blocks of
  other memory, magenta plants, as VIctory-RT's RTX 4080 tester saw without ray tracing and without the stand-in)
  and whatever reads the shadow traces' masks (not known here what an unwritten mask shows: to look at).

The stand-in for the indirect light (`crate::ambient`, ported from VIctory-RT, on by default at 0.8 whenever ray
tracing is off) follows `CS_CacheScreenSpaceRadiance`, `CS_ScreenProbes_TemporalResolve` and
`CS_AccumulateLocalLightInscatteringVolume`, as VIctory-RT's did.

Runs of 2026-12-06 (RTX 5090, the house of the free-roam save, vrt 893ae34, after `palmline shaders` and
`palmline warm` on the runs' cache):

- Ray tracing on (lt-c, lt-c2): `created_without_blob=0`, every one of 88,949 pipelines from its blob, the hold
  at the start menu 19 s; 30 fps; the picture as before.
- `PALMLINE_BVH_BUILDER=0 PALMLINE_AMBIENT=0` (lt-a): the whole picture washed out to white, blooms and flares
  everywhere: the traces' outputs left as they were hold values far too large. It looks like the fade to white
  Arc cards show (never fixed, in larp too): ray tracing that does not run right there would give it.
- `PALMLINE_BVH_BUILDER=0` with the stand-in at 0.8 (lt-b): rooms lit after their windows, no white, no magenta,
  30 fps; the stand-in's three passes found (Radiance 1280x720, Resolve 2560x1440, Air 160x90x68). The player's
  face is black in two of three shots (the body lit): a source of the face's light the stand-in does not cover.
  Open.

So a dropped program's output, left as it was, reaches the face. The stand-in does not cover it. Not yet found which
one: a shadow mask or a reflection/gather output that the skin's subsurface blur spreads over the face.

The change: on a card with tier 1.1, `PALMLINE_BVH_BUILDER=0` no longer drops these programs. `rt::Misses` holds an
empty top level, a small stand-in pool and zeroed counters, made at the first builder call. Every structure view and
heap slot of a program that traces is bound to that empty top level, so the programs run and every ray misses:

- nothing is in shadow;
- the reflection and gather traces find no surface;
- each output gets the title's own value for a miss, written each frame.

RT on runs the same way between its start and the first build. Below tier 1.1 the programs still cannot run and
stay dropped: a neutral fill of their outputs is still to do there.

2026-12-17: below tier 1.1 that fill is now the programs' own. The card's tier is known when the host device is made
(`rt::inline_rt`), before any program is translated: there no program is translated with ray queries (the site
table's six keep their walks), no replacement with ray queries is used (their `SFI0` says so; the translation
runs), and every node test of a walk misses without reading (`emit/lower/intersect.rs`), so a walk ends at its
first node and `walks_unbuilt` lets it run. Every ray misses and each output gets the title's own value for a
miss, as `rt::Misses` gives on a card with the tier. The shadow traces stay dropped (`rt::shadow_trace_dropped`,
the same list), so the two cases give the same picture. Cards with tier 1.1 are not changed, ray tracing on or
off. Not yet run on a tier 1.0 card.

The run that was to check this (lf-1, with a diagnostic that dropped the shadow programs again after 140 s) stayed
at the start screen: 12 draws a frame for 180 s. Not keyboard input, as first written here: the build ran from its
own target directory without the `D3D12` folder (the Agility runtime) next to it, so not one of the runs' pipeline
blobs fitted, and about 37,000 pipelines were still being made when the run ended. The title holds its start
screen until they are (lf-3 the same). A build from another target directory needs that folder copied, and
`palmline warm --used` run with it, before its runs.

## 2026-12-06: the sun's shadow tiles, and the shadow traces without ray tracing

Read from our own disassembly of the four programs (`palmline translate … --pipelines --list`); nothing of their code
is kept here.

- `CS_ShadowTileClassify` looks at each screen tile's depth and the shadow map and writes a word of flags per tile
  into one buffer (`CS_ShadowTileSimpleClear` zeroes it each frame): which of the tile's pixels are lit, in shadow,
  or need more than the shadow map.
- `CS_ShadowTileBalanceRTCost` (when a bit of its constants is set) adds two more flags from a ratio of
  brightnesses (Rec. 709 weights); what the later passes make of them was not followed.
- `CS_RTConstantCostShadowsTileClassificationNormalCones` reads those flags and the normals of each tile and puts the
  tiles that need rays on six lists in a counts buffer (elements 7 to 12; the last two take quarter tiles). Each wave
  takes room on a list with one atomic add by its first lane and gives each lane its place by counting the lanes
  below it: a wave64 idiom (64-bit lane masks).
- `CS_SetRTShadowsIndirectArgs` turns the six counts into six indirect dispatches (count, 1, 1), which run the
  shadow traces (`CS_RTShadowTrace32*`) over the listed tiles only. Tiles not listed keep the shadow-map result the
  other passes wrote.

So with ray tracing off, the clean way to leave every tile to the shadow maps is to let no trace write: the shadow
traces stay dropped (`rt::SHADOW_TRACES`, 37 programs: the tile traces, the distant ones, the mixed and shared
ones, `CS_TraceShadowRays_*`, the laser's and the irradiance cache's), while the other ray programs keep running
against the empty structure. Their tiles keep what the shadow maps gave, as lt-b showed; with every ray missing
(lt-b3) they had come out lit, the blocks next to shadowed tiles. Below tier 1.1 they are dropped as before, so
both cases give the same picture. Ray tracing on is not touched: the list is read only where the misses are made.

The blocks at the window sill that show with ray tracing on as well: a guess, not proven. NormalCones has the same
shape as `TV_GenerateTiles`, whose wave64 exchange lost tiles on native D3D12 until it got a wave-local form
(`Rule::LocalWaves`). Tiles lost from a list are never traced and show their shadow-map value next to traced ones:
blocks. The wave-local proof (`lower::wave_local`) does not accept NormalCones yet: it reads a register range by
index (`v_movrels`), and its counts reach the atomic through values merged from lane branches, which the proof does
not follow. Both need the proof widened; that is left open (no change to the translator here).

Tried (2026-12-07, run lw-2, not kept): the proof widened to follow values merged from lane branches (only along
edges whose lane condition can hold with the reading lanes, memoised) and told the length of NormalCones' indexed
array (12 registers, read from the data), so that NormalCones proved wave-local and took the local wave-32 form.
With ray tracing on, lw-2 ran 30 fps, but the window sill and the railing behind the window showed staircase
blocks in the same view where lt-c2, without the rule, had a smooth sill. So the local form makes it worse, not
better: either its translation of this program is wrong (the waterfall loops over descriptors, or the assumed array
length), or the widened proof has a hole. Either way the guess above is not confirmed, and the two-wave form stays
for NormalCones. The change is kept outside the tree (scratchpad diff normalcones-localwaves-lw2); a widened proof
must also be fast: the first form, without a memo, made `palmline shaders` run for over 45 minutes.

Run lf-3 (`PALMLINE_BVH_BUILDER=0`, the stand-in at 0.8, after `palmline warm --used` with the build's own `D3D12`
folder): every pipeline from its blob, the world reached, 30 fps (median 33.3 ms between presents, 99th percentile
about 36 ms). Per frame one dispatch and nine indirect executions are dropped: the shadow traces. The face is lit,
the shadows on the curtain and the walls follow the leaves without blocks, nothing white or magenta. The eyes still
glow blue-white (a task of its own).

## 2026-12-08: larp main 06c7b85 merged (023d081)

443 larp commits since 7643ba7, renamed as before (b889227) and merged with Palmline's parts kept: the perf panel,
no larp in-game menus, upscalers and frame generation off by default, `palmline shaders` / `palmline warm` and the
built-in pipeline map, the stand-in light with `PALMLINE_BVH_BUILDER=0`, the NaN scrub and HDR clamp, the pad remap,
the launcher switches, the title and the icon. larp now calls itself LarpCity; the name is not taken, only the URL
in the credits.

Notable from larp: the created-pipeline list read without copies (`Listed`, `Recipe`) and a manifest for `warm`;
a start refuses cards without barycentrics, mesh shaders and shader model 6.6 (exit 78, a warning if the driver
cannot be asked; Arc, RDNA2+ and Turing+ pass) and cards without ray queries unless `PALMLINE_ALLOW_NO_RT` is set;
the range allocator fix and the task queue ownership in larp's own form (ours removed, the fix can be turned off
with `PALMLINE_RANGE_ALLOCATOR_FIX=0`); the panel's process memory from one commit counter instead of a working-set
walk every 250 ms; mimalloc; controls profiles and UTF-16 controls files; DualSense haptics; the
`LARP_HOST_FLOAT` revert.

Run lm-06c7b85 (ray tracing on, shader replacements, after `palmline shaders` and `palmline warm`): 22 windows,
29.4 fps mean, the first window 18 (lt-c2: 23), one at 29, all others 30; median 33.3 ms, longest 56.9 ms. lt-c2
29.6, lw-2 30.0. Prep 6.2 ms per frame against 3.9 ms, 8,446 draws against 6,534 (a different spot in the house).
13 pipelines made without a blob in play (lt-c2: 0). The pictures match lt-c2: lit faces, the curtain's leaf
shadows, nothing black or white. Same warnings as lt-c2, no errors.

## 2026-12-08: Intel Arc device-loss guards (part 1), rebuilt from a Darner build

TrustNo1's Darner build "rel10-diag-1204" (`Darner-XeSS-B580-rel10-v1204.exe`) carries Arc fixes whose source was
deleted. They were rebuilt here from what that build's text says of them and, where the public Darner history at
TrustNo1's Darner has the code, ported from it (GPL-3.0). The build itself was read as data only. No
part was tried on an Arc card: this PC has an RTX 5090. On it every guard is off (unit tests, and the start's log
line).

At the start, after the host device is made, one line says the card, its vendor id, its kind (`crate::arc::Card`:
not Intel's; Intel, not Arc; Intel Arc, not B-series; Intel Arc B-series) and which guard is on and why ("Arc guards
for this card (...)"). An Intel card is one of vendor id 0x8086; Arc by "arc" in its name; B-series by "arc(tm) b",
"arc b", "arc(tm) pro b" or "arc pro b" in it, the four strings Darner's build tells them apart by (its card-tier
list has no Arc entries: "Intel Arc: none"). Note: the Arc graphics of Core Ultra 200V processors (Xe2, the
B-series' generation) are named "Arc(TM) 140V/130V" and count as not B-series by this rule, as in Darner's.

| switch | default | source | what it does |
|---|---|---|---|
| `PALMLINE_COMMAND_MEMORY` (`keep` / `release`) | on for an Intel Arc card (any Intel card until rel14b's source was read; see the arc-src section) | Darner's build text (`DARNER_COMMAND_MEMORY`); not in public source | Host lists, their preludes and their lists behind are never released: where a host list would be dropped its D3D12 lists are kept for the run (`HostList`'s drop, `arc::keep`), and the idle lists `list::recycle` keeps are not bounded then. Command allocators are never released on any card (`allocators`). |
| `DARNER_ALLOCATOR_TRIM`'s Arc rule | holds on every card | Darner's build text; the trim itself is in the public history (a3c19c8: renew allocators after 30 s to give memory back) | Nothing to switch: Palmline resets its allocators and keeps them, never releasing one or taking one anew, which is what Darner does on a B-series card. Noted in `allocators.rs` for anyone who adds a trim. |
| `PALMLINE_DEPTH_MESH` (`1` / `0`) | on for an Intel Arc card not of the B-series | Darner's build text (`DARNER_DEPTH_MESH`); not in public source | Mesh draws, direct and indirect, with no colour target set (the title's shadow tiles) are not recorded (`draw::State::depth_mesh_left_out`). Costs the shadows those draws cast. Darner's further values (2 one pixel, 3 no pixel, 5 the title's own dispatches, `allindirect`) were diagnostics and are not rebuilt. |
| `PALMLINE_MESH_COUNTS` (`exact` / `maxima`) | on for any Intel card | Darner b7e8f43 (kisekinopureya), merged as d76eced and 8937722 (PR #425); off there unless set | Ported. A mesh program whose thread 0 requests the group's outputs ahead of a barrier every thread passes once declares the requested counts after it, not the maxima, and culls up front only where the request's own path exported a primitive. Arc A770 device losses in `MS_VS_LinearDepthPreSkin` (`824dc1956e7e38b6`). Part of the translation: the shader cache keys on it while it is on. |

Not ported: Darner 4938c39 (an argument-clamp batch ends at arguments written since it opened; an A770 loss at
`CS_BatchCullInitArgs`). Palmline has no clamp batch: the title's records are executed where they are, and a record
executed in parts is clamped for that execution alone (`draw::State::execute_indirect`), so the stale read it fixed
cannot happen here.

"Switches an Intel card gets unless set" in Darner's build, and what Palmline has for each:

| Darner | Intel value | what Darner's build says it does | Palmline |
|---|---|---|---|
| `DARNER_LAZY_COMPARE_MB` | 64 | copies in the card's memory this large are compared only where written lately, before a send, and in a sweep | Not applicable: Palmline compares only the ranges shaders were declared to write, by 64 KiB piece, on the card (`shadow.rs`, `Card::before`); there is no size for it to set. |
| `DARNER_CARD_STEPS_JOIN` | 4096 | the card steps' copies go into a buffer between (joined) | Not applicable: Palmline's steps on the card (`landing.rs` `fill_late`, `copy_late`, `refresh_late`) copy each range; there is no buffer between. |
| `DARNER_LATE_WAIT` | (on) | submissions are sent to the card without a wait for each | Already so on every card: `landing.rs` `late()`, on unless `PALMLINE_GPU_TIMING`. |
| `DARNER_CARD_STEPS_GATHER` | (on) | the card's steps read into the buffer between by one dispatch per host copy | Not applicable, as `CARD_STEPS_JOIN`. |
| `DARNER_PROCESS_HEAPS` | (the next string after the line; whether it is in the list is not clear from the text) | a report of the process's heaps (MB in blocks, committed) | Not applicable: a report; Palmline's memory lines (`copystat.rs`) take the process counters, no heap walk. |

What an Arc tester should look for (a build of this branch, `palmline.log`):

- The start line "Arc guards for this card": the card's name, `vendor=0x8086`, the kind (A-series: "Intel Arc, not
  B-series"; B580: "Intel Arc B-series"), and `PALMLINE_COMMAND_MEMORY on (an Arc card)`, `PALMLINE_MESH_COUNTS on
  (an Intel card)`, and on an A-series card `PALMLINE_DEPTH_MESH on (an Arc card not of the B-series)`.
- Whether the device is still lost, and where: on an A770 at the first step outside a building and at
  `CS_BatchCullInitArgs` about 110 s in (Darner's two A770 losses); on a B580 anywhere it was lost before.
- A-series: "PALMLINE_DEPTH_MESH: a mesh draw with no colour target was not issued" once, and shadows missing on
  what mesh draws cast (skinned people, some objects). If the device holds with `PALMLINE_DEPTH_MESH=0` too, say so:
  the shadows can then stay.
- Memory over a long run: the debug line "command allocators a frame" ends with the D3D12 lists kept unreleased
  and the mesh draws left out since the start. Lists kept should level off; if they climb all run, process memory
  will too.
- To tell the guards apart when the device is lost: one at a time `PALMLINE_COMMAND_MEMORY=release`,
  `PALMLINE_MESH_COUNTS=maxima`, `PALMLINE_DEPTH_MESH=0`.

## 2026-12-08: Intel Arc fixes, part 2 (translator and table slots), rebuilt from the same Darner build

- `DARNER_RAW_BOTH`: "a table slot read both as raw bytes and by elements takes the raw twin: its typed reads read
  nothing on an Intel card"; in its view report: "left the view itself (no twin a host makes); read by elements too
  (DARNER_RAW_BOTH)". Beside it `DARNER_RAW_TABLES` ("table slots read as raw bytes take the raw twin of a typed view
  where the heap has no twins"). None of it is in the public history.
- `DARNER_INTEL_PAIRS`: a translator switch, its name among `DARNER_MASKS_PAIRED`, `DARNER_HBO_PAIRED` and
  `DARNER_WAVE_PAIR*`, and once beside "ds_swizzle" and "permute": by those, lane pairs exchanged through
  `ds_swizzle`/`ds_permute` done another way on Intel. No text of its own; not public.
- `DARNER_INTEL_LEGACY_MUL`: a translator switch, its name among `DARNER_LEGACY_PLAIN`, `DARNER_LEGACY_MUL_FORMS`
  (in the public history since a3c19c8), `DARNER_LEGACY_MIN` and `DARNER_LEGACY_FINITE`: by those, the console's
  legacy multiply (`v_mul_legacy_f32`, 0 times anything is 0) in another form on Intel. No text of its own; not
  public.

## 2026-12-08: larp's AMD and Linux release branches merged (5e798c8)

All commits of larp's `release/amd-v1.2.4` (tip 1c9c236, 54 commits beyond main 06c7b85) and
`release/linux-v1.2.6-rc.2` (tip 7531692, 112 commits; the two share most of them through `next-amd`), and main's
one new commit 7e48417 (a seqlock test), so that one Palmline build serves NVIDIA, AMD and Intel cards on Windows
and under Linux/Proton. Merged onto larp main 06c7b85 in a worktree (2c72e97, a762826, da40dda), renamed with
`do_rename.sh` as b889227 was (0f9f4cf; first parent b889227, so vrt merged only the branches' changes), then
merged into vrt (5e798c8).

Skipped: nothing. The branches' changes beyond main hold no CI, governance or release-only files; the Linux
build, setup, launcher and Proton picking (`linux/`, `flake.nix`, `devenv.*`, `.envrc`, `docs/linux.md`) came in
with Palmline's names (`palmline.exe`, `PALMLINE_*`, `.palmline-root`); the links to larp's and others' downloads
are kept as they were.

Already in Palmline before this merge (through main 06c7b85, merge 023d081): the water tile generator's own list
slots (235cae5 = main e7267f5), `CS_ShadowRenderTiledMiscCB` as lane pairs (0e75ac2), the R32_UINT shadow
classifier and cascade accesses (e803d71, 5c0e05e, ff47df1, 912fec4, 69b17a9), the heap-picked atomics through
32-bit integer views (1f9a1a6), the RDNA 2 light record trace guard (1a4d2dc), and most of 9680c0b and 16cacd1.
New with this merge, among others: the optimiser's heap-index merges (c17045a) and the size query's non-uniform
handle kept apart (1759379, an amdxc64 crash), the rest of 9680c0b/16cacd1, d51aa5a's hardware test of the sparse
unmap wait (its fix is main's form, kept), `RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES` on translated ray queries,
AMD's translator switches (BVH fences, first-lane heap indices, coherent views, `PALMLINE_NO_LIVE_QUADS`,
`PALMLINE_DEFER_DISCARDS`), the AMD pipeline worker cap and the driver-compiler crash guard, the view heap cap
with the wide variants of replacements (`shader-replace\heap-2097152`), Anti-Lag 2 (off by default), the
4 GiB by-element view guard (only on cards without byte offset views), the UMA paths, the Wine paths (one return
block, sampler order, slot-aware blob names, title textures in heaps), `PALMLINE_EVEN_PACING`, frame
generation's pacing line, and four new or changed replacements (WaveSize(32) on four: native on NVIDIA anyway).

By card and system, as larp's release branches meant them for their users:

| what | NVIDIA / Intel, Windows | AMD, Windows | under Wine |
|---|---|---|---|
| BVH fences, coherent views | off | on | on for AMD |
| first-lane heap indices, `PALMLINE_NO_LIVE_QUADS` | off | on | off |
| `PALMLINE_LOOP_EXIT`, `PALMLINE_JOIN_EDGES` | off (see below) | on | off |
| one return block, sampler order | off | off | on |
| view heap cap | wide heap when every wide variant exists | capped | as on Windows |

What could not stay as each branch had it:

- The frame-rate cap above 60: larp's AMD branch has its own form (`frame::setting_rate`, called from the
  settings' apply), Palmline has another (`frame::rate_asked`, the launcher switches). Two clocks for one cap
  cannot both run; Palmline's is kept, larp's is not taken. The settings' choices take larp's 240 beside
  Palmline's uncapped (30, 40, 60, 120, 240, uncapped).
- `PALMLINE_LOOP_EXIT` / `PALMLINE_JOIN_EDGES`: on by default "on Windows" in larp's AMD release, which only AMD
  cards run; in one build that would change every NVIDIA and Intel translation. They default on for an AMD card
  under Windows only (as `PALMLINE_NO_LIVE_QUADS` already does upstream); the variables still say otherwise.
- `tiles_send` (d51aa5a, the copy wait before sparse unmaps): main has the same fix in another shape; main's kept.
- The AMD flag for the translator (`set_host_amd`) is set beside Palmline's `set_host_vendor`, from the same
  vendor id.

Palmline's own choices kept: upscalers and frame generation off by default, the perf panel and no larp menus
(Anti-Lag 2's entry is in the settings table, reachable by `PALMLINE_ANTILAG2`), `palmline shaders` / `warm` and
the built-in pipeline map, the stand-in light and the NaN scrub, the pad remap, the launcher switches, title and
icon, and the Arc guards (`PALMLINE_COMMAND_MEMORY`, `PALMLINE_DEPTH_MESH`, `PALMLINE_MESH_COUNTS`, `arc.rs`).
larp's changes to `host.rs` and `emit/lower.rs` were placed into Palmline's split parts (`host/`, `emit/lower/`).

Tests (`palmline_build.ps1`): 0 failed, release build without errors; `palmline-shader --lib` 79 passed. Of
`palmline-hle --lib`, three tests fail that this merge does not touch (the controls catalog against
`docs/controls-list.txt` and a "walk" action, and the settings export note's path): left as they were.

The shader cache key changed (larp's switch bytes); `palmline shaders` took 163 s (25,753 in the cache, 232 do
not translate), `palmline warm --used` 147 s: of 88,946 pipelines 74,512 kept their blobs (the slot-aware names
hash as before), 2,278 were made.

Run la-5e798c8 (ray tracing on, shader replacements from `larp-rt\target\shader-replace`, presses 35/40/45 s,
180 s, shots 90/130/170 s): 22 windows, 29.6 fps mean, the first 24.0 (lm-06c7b85 17.6, lt-c2 22.7), one at
26.6, the rest 29.8 to 30.0; median 33.3 ms between presents, longest 1086 ms (at the world's start); prep 5.0 ms,
7,170 draws a frame (lm-06c7b85: 29.4 fps, 6.2 ms, 8,446; lt-c2 29.6; lw-2 30.0). No pipeline made without a blob
in play (lm-06c7b85: 13). The same five warnings as lm-06c7b85, no errors. The log says no AMD workaround on.

The window sill: shot 1 shows the same window as lt-c2's and lw-2's first shots (crops la-s1.png,
ltc2-s1b.png, lw2-s1.png). The sill and the frame are smooth, as in lt-c2; no staircase blocks as in lw-2, and
none at the bedroom window of shot 3 (la-s3.png). The classifier fixes thought to be the cause were already in
since 023d081 (lm-06c7b85's shots show other places), so this run says only that with them, and with NormalCones
in its two-wave form, the sill is clean here; lw-2's blocks came with the wave-local NormalCones, which stays
out of the tree.

Part 1's notes named three more switches of `Darner-XeSS-B580-rel10-v1204.exe` with no source anywhere. For two of
them the build has nothing but the name, so the rule was read from its machine code: the switch's name string, the
code that reads the variable, the static that keeps the answer, every place that tests that static, and what the
branches it decides emit (which DXIL operations, by their opcode numbers and by the builder calls they share with
the public Darner source at 65ad64b). Done with a disassembler (capstone, in a venv of its own on E:), the build only
read as data. What follows is the rule in our words; no code of the build was copied. Nothing was tried on an Arc
card.

| switch | default | how the rule was learnt | what it does |
|---|---|---|---|
| `PALMLINE_INTEL_LEGACY_MUL` (`1` / `0`) | on for any Intel card | Darner's `DARNER_INTEL_LEGACY_MUL`: its reader is on unless `0`; every place that tests it first asks whether the host adapter is Intel's (a flag set once from vendor 0x8086 at device creation), and then takes the branch that public Darner takes for AMD RDNA hosts' `rdna::LEGACY` bit. So on an Intel card it is the legacy multiply's RDNA form, and nothing else of the RDNA set (max/min, med3, fract stay as on other cards). It also enters the build's translation fingerprint as that bit. | `v_mul_legacy_f32` and the legacy multiply-adds (`lower/operands.rs` `legacy_mul`): no compare at all where the factors are one value, both known to be numbers (`bitcode::opt` `bounded`, ported from public Darner: constants, converted integers, saturated values, fractions, sines and what is summed, multiplied, selected, rounded, clamped from them), or one is a constant number other than 0; one compare of the factor known to be a number where only one is; else one compare of `min(|a|, |b|)` with 0. Off: both factors compared with 0 at every legacy product, as before. A product of 0 and a number may come out -0 where the console gives +0, as in Darner's form. Part of the shader cache key while on. |
| `PALMLINE_INTEL_PAIRS` (`1` / `0`) | on for any Intel card | Darner's `DARNER_INTEL_PAIRS`: read in the function that picks the forms of a console wave64 compute program on a host of 32-lane waves. Where the program's hash is the one 16-byte hash the build holds beside the name (`e006fc6e5e9cd5ed…`) and the adapter is Intel's, and the switch is not `0` (nor `DARNER_WAVE_PAIRS=0`), it translates the program in its "paired lanes" form before any other ("WAVE64-FIRST paired lanes" in its log), and goes on as usual if that form fails. The "ds_swizzle"/"permute" strings beside the name in the dump are other literals of the same unit, not part of the rule. | The program of hash `e006fc6e5e9cd5ed` (`by_hash::INTEL_PAIRS`), when it is a wave64 compute program on a 32-lane host, is first translated as lane pairs (each host thread carries two console lanes; Palmline's `Rule::LanePairs` form, `emit::lane_pairs`), so its two half-waves never wait for each other or exchange through group memory. Which program that is, the build does not say, and none of our logs names it; on any other program the switch does nothing. (Corrected with rel14b's source: the 16 bytes are the container's digest of `CS_GenerateMaterialMasks`, not a hash prefix; see the arc-src section.) Part of the shader cache key while on. |
| `DARNER_RAW_BOTH` | (not built: nothing to switch) | Darner's text and the code that writes a table slot's descriptor: a slot the program reads both as raw bytes and by elements, whose title view is typed and has a raw twin, keeps the typed view where it reaches all its bytes (`DARNER_RAW_BOTH=typed`, the default, on every card); it gets the raw twin only where the typed view is short of its bytes, or with `=twin`, and then logs that its typed reads read nothing on an Intel card. Raw-only slots take the twin (`DARNER_RAW_TABLES`). | Palmline makes no raw twin of a typed view: typed title views are made typed (`descriptor/host.rs` `fed_bytes` answers `NotFed::Typed`), and a table entry the program reads by elements is in `slot_views`, so its list word is the view's own slot (`draw.rs`, `view_entry`), never bytes in the heap. A slot read both ways therefore already keeps the typed view on every card, which is the rule's default; the case it guards against (typed reads through the raw twin) cannot happen here. The one difference: where the typed view is short of the bytes the raw reads reach, Darner gives the twin and Palmline keeps the typed view (raw reads past its end read 0). Not built: the twin would cost the typed reads on Intel, the very thing the rule avoids. |

Seen beside them and not built: `DARNER_HBO_PAIRED`, the same first try of lane pairs for one more program
(`6e87de15f83da7f6…`), also only on an Intel adapter, in the same place of the code; `DARNER_LEGACY_PLAIN` (off
unless `1`: every legacy product plain, a diagnostic).

What an Arc tester should look for (a build of this branch, `palmline.log`):

- The start line "Arc guards for this card" now ends with `PALMLINE_INTEL_LEGACY_MUL on (an Intel card)` and
  `PALMLINE_INTEL_PAIRS on (an Intel card)`. Both change the translation, so the first start with them translates the
  shaders again (the cache keys on them while on).
- Legacy multiply: frame time against part 1's build, same spot. Pictures should match; a seam, black pixel or
  sparkle that comes with this build and goes with `PALMLINE_INTEL_LEGACY_MUL=0` is a zero's sign or a factor wrongly
  taken for a number: say where.
- Pairs: whether the device holds where part 1's build lost it; if it is lost in a compute program, its hash. If the
  log names `e006fc6e5e9cd5ed`, say which program and what it drew. To tell the two apart when something goes wrong:
  one at a time `PALMLINE_INTEL_LEGACY_MUL=0`, `PALMLINE_INTEL_PAIRS=0`.

## 2026-12-08: five pieces of a tester's fork (with their consent)

A tester's private fork (VIctory on the foxhound base, a 12 GB RTX 3060-class card and an 8-core CPU) was read for
what Palmline lacks; five pieces were ported, in the loader and the layer's threads. The tester agreed that their
code may be used. Their figures below are theirs, from that fork and PC; none of the five was measured there as a
whole, and Palmline's own measurement is the A/B at the end.

| what | where | switch (default) | from the fork's text |
|---|---|---|---|
| `monitorx` / `mwaitx` replaced in place at the first fault (`nop dword [rax]`, `pause; nop`), the 12-byte `clzero` loop by a jump to a stub with plain stores | `palmline-loader` `console_insn.rs` (e88b767) | `PALMLINE_PATCH_WAITS`, `PALMLINE_PATCH_CLZERO` (on) | `clzero` loops at 25,000-28,000 exceptions a second, about 2,100 a frame, ten times the waits |
| the title's frame wait sleeps on its fence's value (`WaitOnAddress`, 4 ms at most) instead of `Sleep(0)`; woken by `fence::set` and the queue's bottom-of-pipe writes | `fence.rs` `frame_wait`, `queue.rs`, `palmline_game::hooks::FrameWait`, `apps/palmline` `hooks::frame_wait` (359e905) | `PALMLINE_FRAME_WAIT` (off) | 44 % of the busiest title thread's samples in `mwaitx`, 23 % in `Sleep(0)`; never measured with the hook |
| the layer's frame threads above normal | `host/failure.rs` `frame_thread` (f9b9489) | `PALMLINE_HELPER_PRIORITY` (on) | i5-12400F, Series S 540p: 8.6 to 9.6 fps |
| the title's idle..lowest thread priorities as below normal | `placement.rs` `SetThreadPriority` (49282f6) | `PALMLINE_TITLE_PRIORITIES` (on) | idle threads ran about once in 4 s with every core busy; loads 1.1 s late on average, 4.8 s at worst |
| a silent sound output where the host has no default output | `palmline-hle` `silent_audio.rs`, `host.rs` `resolve` (c18c353) | `PALMLINE_SILENT_AUDIO` (unset: only without an output; `0` never, `1` always) | without an output the title fell to about 4 fps at its intro, then stopped on a bounds check |

How each fits Palmline:

- The instruction patches run only from the vectored handler's illegal-instruction path: on a processor that has
  the instructions (this PC's 9800X3D, any Zen) they never fire, and nothing is replaced. The change is one 16-byte
  `cmpxchg16b` store under the lock the `clwb` patch already used; a thread that faulted on the old bytes and finds
  the new ones resumes on them (`Op::Patched`), which the fork did not handle (its decoder would have refused the new
  bytes). The stubs go in regions from `tls::near_block`. The tests call `emulate` with a made-up context on pages of
  their own, so they cover the replacing on any processor, the stub run as code included.
- The frame-wait hook is placed before the title runs, as Palmline's other hooks are (a `call_stub` over the loop's
  `call`, the loop's 46 bytes compared first, keyed by the build's hash), not swapped into running code as in the
  fork. The fence registry and the wakes exist only while the switch is on, so the default path is as before.
- The fork's submitting thread ran at HIGHEST where it had a core of its own; Palmline gives no thread a core of its
  own, so every frame thread is ABOVE_NORMAL. `frame_thread()` is called by the relay, its helper and the lander, the
  value watcher, the shadow refresh workers (`palmline-wide-*`), the texture thread and the frame pacer, whatever the
  placement mode (placement binds nothing on a CPU whose cores are all alike, such as this one). Translating threads
  keep their priority (lowered in the fork, list calls took about 5 % longer).
- Silent audio is the fork's module with Palmline's names. With an output nothing changes but a probe of the host's
  default output at each enumerator the title makes; the by-hand test here hands out the host's enumerator.

Under Wine/Proton: all of it is plain Win32 that Wine has (`cmpxchg16b` is the processor's; `VirtualProtect`,
`FlushInstructionCache`; `WaitOnAddress`/`WakeByAddressAll`, which Rust's own std links on Windows; `SetThreadPriority`,
which Wine applies where the system lets it and otherwise accepts; ole32 COM and Wine's MMDevAPI, whose missing
default device is what turns the silent output on). A Steam Deck's Zen 2 has the console's instructions, so item 1
does not fire there either.

Left out from the fork: its switch that flips settings while the title runs (for A/B inside one run), numeric
priority values for the frame threads (-2..2; here only on/off), its own priority switch and dedicated core for a
submitting thread (no such thread here), and the per-site fault counter of its diagnostics build.

A/B on this PC (9800X3D, RTX 5090; house runs of the free-roam save, ray tracing on, shader replacements, presses
35/40/45 s, 180 s, uncapped with `PALMLINE_FRAME_RATE=0` so that a processor-side change can show; 22 windows of
5 s each from the first world frame). The first run with items 3+4 on (pt-on) spent its time making pipelines (the
translated-shader cache was stale after the Arc part 2 commits) and never reached the world; it is left out, and a
second pair followed.

| run | items 3+4 | mean fps | lowest window | median between presents | longest | prep |
|---|---|---|---|---|---|---|
| pt-off | off | 42.2 | 21.9 (third window), then 35.2-49.6 | 22.4 ms | 2528 ms (early in the world) | 4.9 ms |
| pt-on2 | on | 39.8 | 31.7 | 24.1 ms | 1378 ms | 5.3 ms |
| pt-off2 | off | 43.4 | 27.7 (first window), then 41.5-48.2 | 22.4 ms | 96.5 ms | 4.4 ms |
| pt-fw | on, and `PALMLINE_FRAME_WAIT=1` | 37.4 | 19.8 | 26.8 ms | 874 ms | 6.5 ms |

On this PC, uncapped, the priorities cost about 3 fps and made the windows less even (31.7-48.9 against 41.5-48.2
after the first); one run with them on, two without, so not yet certain, and which of the two does it is not told
apart. The fork's gain was on a six-core CPU kept full by the title and eight translating threads; an 8-core X3D
here is not held up by the frame threads. At the default 30 fps cap the earlier run la-5e798c8 was 29.6 fps, so
neither would show there. Worth trying: item 3 and item 4 one at a time here, and the pair on a 6-core PC, before
leaving them on by default. `PALMLINE_FRAME_WAIT=1`: the hook was placed (the loop's bytes match), every wait of
the first 8,192 was woken by a fence write before its 4 ms ran out (8,191 of 8,192), no non-fence address came; the
run's 37.4 fps is with items 3+4 on as well, and its gaps are wider; it gives nothing on this PC, where `mwaitx` is
native.

## 2026-12-08: fork check Tier 1 taken (branch fork-tier1)

From the day's fork check, the items marked "take". All four sources are GPL-3.0 (their LICENSE files);
nothing from ryken. Each piece is credited in the code and in its commit. Nothing measured yet.

**larp main 70807aa** (6beaca9; renamed d2c3b5b as before): the three commits after 7e48417. A
reciprocal that feeds a rounding is rounded right (SSR reflections in 4x4 squares, #3251; Palmline's
`lower/rcp.rs`); the placed-view table fill line in release builds (#3901); a generation tag in front of
root signature blobs, so stale NVIDIA static-sampler blobs are passed over (#2206).

**iceboerg00/larp-amd 4.6.1** (f15434e): `PALMLINE_HEAP_NONUNIFORM` (RDNA 2, compute 3e28ebd6128bd351),
`PALMLINE_AMD_LEAVE_OUT` (mesh 06a8af4c912176a2 on RX 9000 under Windows), the atomic placement budget
(b53f699), new geometry mappings after the copies (`PALMLINE_TILES_AFTER_COPIES`), opt-in
`PALMLINE_DSTORAGE_FILE_READS`, and stream categories of 32 MiB or less keep their budget (first half of
730235c). Already here: the low-4GiB cushion (same code), give_back, sparse saturation, save migration,
the light-record guard, the AMD worker cap, a36fdaf, 434ceb0. Left out: 730235c's pause loan (needs
larp-amd's pause detection, which Palmline has not).

**Guards from open larp pull requests** (4a15d97): a bound of 65,536 rayQuery_Proceed steps and finite
ray checks (6fe241c, 447acd9); the record-set capacity wrap guard (7141785, `PALMLINE_RECORD_SET_GUARD=0`
leaves it out); texture layouts within D3D12's limits (dc45c3f); signature rows inside their part (11fa6ff,
without its cap of 32); the UAV fence at group barriers of programs with GLOBAL stores (e60de8a). Already
here or not applicable: 12b9093, 4eb98bf, fae038a/a1afda1, 368a762/b4ce480, f432179, c8326cb. Left
out: 08ce715 + 1abafbe (real clears and discards, 1,200 lines), only if testers report missing clears.

**Weaker PCs** (13a8dc6; vanya890 and ZerefDragnee1l): auto stream budget at most 1,500 MiB on cards of
6 GiB or less (acae2aa) and from the WDDM budget on UMA (40b8695); residency priorities by default only
from 7 GiB of dedicated memory (2c83d1b); DirectStorage workers also capped by free RAM (09e19ac); the
host RAM shadow floor an eighth of the RAM, 768 to 4,096 MiB (75d3ed4); named preload modes capped by RAM
(e843821); copy-on-write waiting-queue snapshots (3771bf0); at most 128 spare draw states (fd78119);
DirectStorage wait samples in a 32 Ki reservoir (20c17f7); reused xmem walk buffers (d406b31); the loader
maps DLLs from an owned buffer (b201220); staging takes a free arena first (a076d7a, part). Already here:
1c5260e. Left out: a076d7a's cap of 4 idle arenas, which drops the 5 s hold and could free and re-make
16 MiB upload arenas every second under load.

**Linux/Proton** (e4d0fa7): in-place structure updates under Wine leave out their compacted-size query
(LaLarp 16b11f9, larp PR 1690, Xid 109 on NVIDIA; `PALMLINE_WINE_AS_UPDATE_QUERY=1` keeps it); under
Wine a card budget of the card less 3 GiB, at least 2 GiB, where none is named (Darner L8, 1a42281 and
de0d9bc; Darner sets it in its launcher, Palmline in `cardmem`; `PALMLINE_WINE_CARD_BUDGET=0` off).
Already here: larp-amd 434ceb0 and LaLarp 410bb0c, c641928, e77a9af.

**For the F1 menu, not taken:** vanya890's 15 and 20 fps caps in the F10 menu (c3c5b57,
agent/frame-cap-15-20): a choice for weak PCs, to be built into the new F1 menu.

**Needs a run:** e60de8a's fence cost; the rcp correction (SSR squares gone, no cost); the rayQuery bound
and the record-set guard in a long session; `PALMLINE_HEAP_NONUNIFORM` on an RDNA 2 card and
`PALMLINE_AMD_LEAVE_OUT` on an RX 9000; tiles after copies (frame time); small categories and the
1,500 MiB cap on 6 and 8 GB cards; residency priorities off on 6 GB cards; the higher RAM floor on 16 to
32 GB PCs; both Wine items under Proton.

## 2026-12-08: the F1 menu replaces larp's F10 menu (read from the code; no game run yet)

larp's settings menu opened on F10 (sent to the window as a system key). It is now Palmline's own
menu on `F1` only (see [f1-menu.md](f1-menu.md)); F10 does nothing of ours any more. Found on the way:

- **Keys.** No default or preset bound F1 or F2, but nothing kept a player from binding them in
  `controls.ini` or in the menu's key capture. F1 (this menu), F2 and Alt+Num1-9 (the coming mod menu)
  are now refused by the capture; a hand-written binding of F1/F2 is logged as reserved at the start.
  Plain Num1-9 stay free.
- **Controls file.** The menu's controls rows wrote `controls.ini` in the Palmline folder even when
  `PALMLINE_CONTROLS_INI` named another file; they now write the file the game reads.
- **Upscaler default.** `docs/environment-variables.md` said an unset `PALMLINE_UPSCALER` meant "DLSS where
  ready, else FSR". The code (`answer_for`) keeps the title's own upscaler unless one is chosen, also with
  `fsr\` or `dlss\` present; the docs now say so and a test holds it.
- **Vehicle camera.** `vehicle_auto_center` defaults to `auto` (centres after the mouse rests; with a
  controller only it centres as `on`). F8 cycles Auto, Off, On. The hook is therefore installed by default on
  build 1.0.2.1.
- **Restart.** The menu's restart goes through the title's own end (suspend, pipeline cache kept) and starts
  palmline again with the changed switches; the new process waits for the old one. Not offered when the
  launcher started the game (it watches the process) or after a launcher-only switch changed.
- **Start file.** `palmline-start.ini` is read at the start (variable set by hand > file > default, one log
  line); `PALMLINE_CONSOLE` and `PALMLINE_SKIP_PROLOGUE` in it are the launcher's alone and never become
  variables.

To do: look at the painted menu in the game, with the user present (keyboard and controller).

## 2026-12-08: Intel Arc fixes and XeSS from the source of Darner rel14b (branch arc-src)

TrustNo1's Darner build rel14b (Intel Arc B580 fixes and XeSS; GPL-3.0; the public history is at
TrustNo1's Darner) came with its source this time. The source was read as data only: none of its
scripts or its build were run. Each Intel, Arc, B580 and XeSS item beyond the public history was set beside
Palmline's rebuilds of 2026-12-08 (the sections above, from the rel10 build's text alone). No Arc card here:
nothing below was tried on one.

**Corrected rebuilds.**

| switch | was | now (as rel14b) |
|---|---|---|
| `PALMLINE_INTEL_PAIRS` | keyed by `0xe006fc6e5e9cd5ed` as the first 8 bytes of a program's BLAKE3 hash: it matched no program | keyed by the container's digest (DXBC bytes 4..20) `e006fc6e5e9cd5ed601132d81d76bfc2`, which is `CS_GenerateMaterialMasks` (log name `f0c91b4d2578f5bf`) |
| `PALMLINE_COMMAND_MEMORY` | on for any Intel card | on for an Intel Arc card (A- and B-series, the processors' Arc graphics); UHD and Iris graphics off |
| B-series by name | "arc b" and the three others anywhere in the name | the same four, each followed by a digit ("arc b580", not "arc bridge") |

`PALMLINE_DEPTH_MESH`, `PALMLINE_MESH_COUNTS`, `PALMLINE_INTEL_LEGACY_MUL` and the allocator rule match rel14b.

**Ported** (each by its Darner switch, with its default; `docs/environment-variables.md` has the rows):

- Translator, on for an Intel adapter: `PALMLINE_HBO_PAIRED` (`CS_DepthProcessingHBO` as lane pairs; the
  costliest dispatch of an A770 frame in Darner's replay), `PALMLINE_CLUSTER_LIGHTS` (`paired`/`exact`),
  `PALMLINE_LDS_WAVE_FENCE` (17 listed programs of the shadow-mask tile chain; `1` every program, which brought
  blotches onto walls on a B580 there). Opt-in: `PALMLINE_INTEL_PAIRS=more` (ten more programs).
- Translator, on for an Arc B-series card (rel14b's launcher sets them for the B-series alone):
  `PALMLINE_SIZE_UNIFORM`, `PALMLINE_INTEL_BARRIER_GROUP`.
- Recording: `PALMLINE_LIST_CUT` (256 units on any Arc card; `PALMLINE_LIST_CUT_MESH` 16) and
  `PALMLINE_MESH_REST` (`bind` on any Intel card; in the public history since rel10 too). The cut is Palmline's cut
  at a wait (`list::cut_with`) without the wait. The rest marks the draw state's graphics pipeline and root
  signature as lost (`draw::State::host_graphics_lost`), so the next draw binds its own.
- Upscaler: Intel XeSS SR as the upscaler `xess` (`PALMLINE_UPSCALER=xess` or `4`, the `F1` row; `crate::xess`).
  The library is not shipped (`PALMLINE_XESS_PATH`, or `xess\` beside `palmline.exe`). rel14b's module credits
  VIctory-NVIDIA's `docs/xess.md`. Reworked onto Palmline's FidelityFX path as FSR is: the title's dispatch is
  recorded by XeSS in its host list, the context is held by every list that recorded it and remade where the
  output, quality setting or flags change. Darner's bilinear fallback is not ported: a dispatch XeSS cannot take
  leaves the output as it was (logged once, counted).

**Not ported.** `DARNER_UAV_FENCE_GROUP` (Palmline's half-wave meetings carry no UAV fence, so there is none to
narrow); `DARNER_INTEL_WAVE16`, `DARNER_LDS_WAVE_FENCE_OF`, `DARNER_MESH_FENCE`, `DARNER_MESH_WHY`,
`DARNER_BATCH_CARRY`, `DARNER_COMMAND_BALLAST` and the A/B phase bits (diagnostics and experiments);
`DARNER_MESH_REST=sig`/`pso`/`draw` and `DARNER_MESH_RUN` (rel11's cheaper rests for the B-series; they want an
Arc card to be tried on); XeSS Frame Generation (`DARNER_XESS_FG`, `libxess_fg.dll` and `libxell.dll`: it takes
over the swap chain, which Palmline's frame generators own).

**Memory (rel14b's B580 work).** Its measured win is the small pool (`DARNER_POOL_SMALL`, 4 KiB placement of small
textures; about 1.3 GB under the budget on a B580 at 1440p): Palmline already places small textures at 4 KiB
(`texheap.rs`, larp's rule). Its probe (`DARNER_POOL_SMALL_PROBE`) is not here. Candidates, unmeasured here: the
spare ray tracing scratch kept smaller (`DARNER_HW_RT_LEASE_TRIM`: 236 MB to 64 MB there), the fullest pool first
(`DARNER_POOL_FULLEST`; Palmline keeps one spare), and the allocator's purge (`DARNER_HEAP_PURGE`: 2,725 MB
committed for 1,568 MB live there). Not applicable: its write-combined demand, lazy pools, heap release, budget
promotion and sparse meter, which are parts of its own allocators.

What an Arc tester should look for (a build of arc-src, `palmline.log`):

- The start line "Arc guards for this card" names every Intel switch and where its state came from. A-series:
  `PALMLINE_LIST_CUT 256 units (an Arc card)`, `PALMLINE_MESH_REST on (an Intel card)`, `PALMLINE_HBO_PAIRED` and
  `PALMLINE_CLUSTER_LIGHTS` on, `PALMLINE_LDS_WAVE_FENCE on, its listed programs`, `PALMLINE_SIZE_UNIFORM` and
  `PALMLINE_INTEL_BARRIER_GROUP` off. B580: the last two on.
- "PALMLINE_LIST_CUT: a long list is cut into host lists" and "PALMLINE_MESH_REST: a mesh pipeline was unbound
  before other work". Whether the device is still lost; if it is, one at a time `PALMLINE_LIST_CUT=0`,
  `PALMLINE_MESH_REST=off`.
- The first start translates again (the cache keys on the new switches). The sun's shadow tiles: no 8x8 squares
  wrong; with `PALMLINE_LDS_WAVE_FENCE=0`, whether they come back.
- Frame time against the build before (the cut and the rests each cost a little; Darner measured 0.035 ms of card
  time per list more).
- XeSS (`PALMLINE_UPSCALER=xess`, a `libxess.dll` 2.0 or later): the line "dlss XeSS: XeSS 2.x.y from ...;
  driver: ...; XeFX ..." at the start, "XeSS: a context initialised" with its quality setting, and "the first
  upscaling recorded". Wrong motion (smearing, ghosting against the camera) is the jitter's or the motion
  vectors' sign: try `PALMLINE_XESS_JITTER=-1` or `PALMLINE_XESS_MV=-1`. AMD and NVIDIA cards too: XeSS runs there
  by its shader model 6.4 path.

## 2026-12-08: hot-wiring with mouse and keyboard (read from the code; no game run yet; branch hotwire)

Hot-wiring a car could not be done with mouse and keyboard: the mouse did nothing and the prompt showed the
right stick. From the code: the direct mouse camera (`mousehook`, the default with mouse and keyboard) puts
the mouse into the look camera, never on the right stick, as long as the title keeps asking for the camera;
the puzzle reads the right stick. The puzzle drag that places the stick with the mouse
(`right_stick_drag`) existed, but only the Classic PC profile bound it (`R`, `Mouse5`), and nothing said so in
the game. Nothing in the tree detects a puzzle.

- Every profile can drag now: without a line in the file (Modern PC) `right_stick_drag = T, Mouse5` and
  `left_stick_drag = Mouse4`; Classic PC keeps `R, Mouse5`. `T` is no other default's key (checked against
  every group of `palmline controls --list`, whose in-group collision check is now a function and a test).
  The side buttons then drag instead of opening the weapon wheel / taking cover, as in Classic PC. A default
  drag key that the file binds to another action (`focus = Mouse4`) is left to that action.
- Key-cap prompts show a "Mouse" cap for the right stick's directions (`PALMLINE_PUZZLE_PROMPT`; `all` adds
  the stick's press in case the hot-wire's icon is that one).
- Automatic drag (`puzzle_auto` / `PALMLINE_PUZZLE_AUTO`), experimental and off: a list of HUD component
  hashes, empty, and a fallback (at the wheel, a non-gameplay camera, no look-camera ask for 100 ms) that
  is a guess.
- `PALMLINE_PUZZLE_PROBE=1` logs the candidate signals to `puzzle-probe.log` in `PALMLINE_DATA_DIR`. The
  look camera's asks are now timed apart from the hook's own use (`LAST_PULL_US`): the hook stops moving its
  old timestamp while the mouse is on a stick, so that one would have shown the camera "quiet" during any
  drag.

To do, in one run with the user: hot-wire with `Mouse5` held (does the drag work? which icon is the
prompt?), then once without, with the probe on; diff the probe lines for the signal, put a HUD hash into
`PUZZLE_HUD`, and only then consider `hud` as the default.

Also: XeSS's status line ("XeSS {v} answers.") goes through the translations (`status.xess_answers`,
`status.xess_version_answers`), and `setting.upscaler.about` names XeSS in all 11 languages.

## 2026-12-08: white picture on Intel Arc, a UAV barrier before the auto exposure (branch exposure-barrier)

Idea and analysis from larpcity/larp issue #1156 (emil-011); our own implementation (the issue's patch was not
used). On Intel Arc cards (a B580 under Linux/Mesa ANV; A750 and B580 under Windows reported the same) the
whole 3D picture turns white while the HUD stays, for example in Lucia's first heist or in sunlight. The
reporter's reading: the title's auto exposure dispatches program `d511f57ab09c0a90` (1x1x1, sets up a histogram
or exposure state) and right after it `214cae4f6e1ef745` (15x1x1, atomic adds) on the same two 1024-byte UAV
buffers, with no barrier between them; on Arc the two overlap and the exposure runs away. A barrier before
every dispatch of `214cae4f6e1ef745` left 0 of 768 sampled frames white there, against 429 of 969 before, at
one barrier a frame.

- `PALMLINE_EXPOSURE_BARRIER` = `auto` (default: on for an Intel card, Arc or not; off on NVIDIA and AMD),
  `1`/`on`, `0`/`off`. Its state is in the `Arc guards for this card` line.
- Before a direct dispatch of a listed program, after its bind (`draw::State::dispatch`), one `Barrier` call
  with one global barrier: SyncBefore/After COMPUTE_SHADING, AccessBefore/After UNORDERED_ACCESS
  (`barriers::UAV_BEFORE`). The enhanced form of a UAV barrier with no resource, narrowed to compute: not a
  full flush. It names no resource because none stands for a title buffer on the host (its bytes are served
  by whichever host buffer holds their address); the layer's other buffer barriers are global for the same
  reason.
- Whether a program is listed is read once when its host pipeline is made (`Stage::uav_barrier`); a dispatch
  tests that flag and reads the switch only when it is set. With the switch off, or on NVIDIA and AMD under
  `auto`, nothing is recorded that was not recorded before.
- The first barrier is logged once: `PALMLINE_EXPOSURE_BARRIER: a UAV barrier ... was recorded before a
  dispatch of 214cae4f6e1ef745`.
- Not covered: an indirect dispatch of the program (the issue saw direct ones only).

No Arc card here: not tried on one. To check on Arc: the guard line says `PALMLINE_EXPOSURE_BARRIER on (an
Intel card)` and the once line appears; the heist and sunlit scenes stay unwhite; `PALMLINE_EXPOSURE_BARRIER=0`
brings the white back (shows the cause); fps against `=0` is unchanged.

## 2026-12-08: refactor, round 2 (read from the code; no game run yet; branch refactor2)

Splits that move code only: `list`, `rt`, `pipeline::make`, `dlssfg` (palmline-gpu), `hooks` (the app) and
`gameinput::playstation` (palmline-hle); see `docs/architecture.md`. `emit/sites.rs` is left whole because its
text is part of the shader cache's key, and `gameinput/mouse.rs` because the input work changes it every few
hours.

A read of the per-frame paths (recording draws and dispatches, descriptor copies, shadow refreshes, texture
events, the queue and fence, pipeline lookup, the shader emit path) found these, applied one commit each with
tests where code can be reached without a device:

- `CopyDescriptors` cut its ranges without making two lists per call (`descriptor::paired_runs`).
- An exact shadow refresh sorts the busy ranges once, not once per range (`shadow::merge::outside_sorted`).
- `merge_under_writes` makes its 64 KB page buffer only when a page is stale.
- An indirect call asks for the parts' command signature only when it cuts the call.
- Card-copied constant views stop taking the naming lock once 32 are named.
- Flags asked at every command (`take_rested`, `take_mesh_bound`, `pipeline::bound`) are read before they
  are exchanged.
- A mesh dispatch calls `DispatchMesh` on the host list's list 7, not on a list 6 asked for each time.
- Pipeline keys are looked up before they are copied (`make::creation::shared`, `created::Noted`).
- Dead code: the null queue's `hold` call in `ExecuteCommandLists`; one `made_one()` for five copies of the
  DONE notify.

None changes what is recorded or drawn. The gains are CPU time on the recording threads and are expected to
be small; a house run against vrt should show no change in fps or picture and no rise of the DROPPED count.
Changes that could move more (per-slot descriptor mirroring, overlap copies, the fence's SetEvent under its
lock, the barrier for an indirect dispatch of the exposure program) were written down, not applied.

## 2026-12-18: the frame path's CPU time, read from a sampling profile (branch opt-runtime; no game run)

The sampler's two runs of 12-14 (kept outside the tree as prof-cp-base1 and -base2: the drive route, RTX 5090,
the first while pipelines were still made, the second in the world) were read again against the current code.
Most of what they showed was taken in the cpu-fps work since (a lock per global table block, the list and copy
fast paths). Still there:

- The panels' squeeze (`overlay::squeeze`): on a monitor that is not 16:9 every painted panel is squeezed on the
  CPU at the present, and the performance card is painted anew each frame. In the world 44 % of what the present's
  thread ran in the layer was the squeeze (about 6 % of its wall time, some 2 ms a frame at 30), a fifth of that
  the C library's `roundf`; with the pipelines' card in the middle it was half the thread's time. The rounding is
  now done without `roundf`, to the same byte (`byte_of`, tested against `round().clamp() as u8`).
- Counters said only on debug lines, which a release build never logs, were added to by every recording thread
  at every announcement of the fed heap (two clock reads, one under the feed's lock) and at every table constant
  view of a draw. They count in diagnostics builds only now (`heapfeed::count`, `host::card_constant`).
- Reads of title memory through the kernel (`ZwReadVirtualMemory`, about 2 % of the recording threads' time):
  mostly pieces' system copies in the pager's arena, which `safecopy` does not know readable. Left as it is: an
  in-place read there would change how a read racing a release behaves, and wants a switch and a house run.
- `release-cgu1`, a build profile with one code generation unit per crate, for a measurement of whether whole-crate
  inlining helps the recording path.

None changes what is recorded, drawn or when; the picture of a squeezed panel is the same to the byte.
