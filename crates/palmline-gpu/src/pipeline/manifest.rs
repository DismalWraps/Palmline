//! The warm manifest: for each title pipeline made in an earlier run of the
//! same build, the name of its blob on disk (`super::blobs::name`), so that a
//! start after the first passes over a pipeline made only for its blob
//! (`super::make`, `Pending::make`) without translating its shaders or
//! describing its host pipeline (`HostPipeline::new`) to learn that name.
//!
//! A blob's name is a hash of the host description, which follows from the
//! title pipeline's key only for one build of everything between them: the
//! sources of the translator and of the pipelines' descriptions (the files
//! `pipeline-sources.txt` lists, hashed by `build.rs`), this crate's
//! dependencies, the compiler and the build's configuration, the
//! translation's settings ([`translation_settings`]), the shader
//! replacements, the driver and the host's capabilities, the static
//! samplers' places (`super::samplers`), the host's D3D12 runtime and the
//! environment's switches. The file holds a digest of each of them and one
//! of all ([`Parts`]); a file of another identity is not read, the start
//! says which of them changed, and the next save writes it anew. A name
//! with this run's own sampler places is never kept ([`note`]). A pipeline
//! passed over by the manifest still has its blob checked on disk
//! (`super::blobs::on_disk`), so a missing or deleted blob is made as before.
//!
//! Not the executable's hash, which it was keyed by before: every new
//! `palmline.exe`, one that changed only the audio or the menus included,
//! threw the manifest away, and its first start described and translated
//! every listed pipeline again (after larpcity/larp 63302cab, #5928, and
//! c01b04f3, #5926, ExzoTikStyle, GPL-3.0).
//!
//! One file per identity, `warm-manifest-v2-<id>.bin` beside the blobs
//! (`<id>`: the identity's first 8 bytes in hex), so that going back to a
//! setting or a build of before finds its manifest still there; the
//! [`MAX_MANIFESTS`] used last are kept, the oldest beyond them removed
//! when one is written. `warm-manifest-v2.bin`, the one file of the builds
//! before, is read when this identity has none yet, and never written. A
//! file: [`MAGIC`], the identity (32 bytes), the number of parts (2 bytes), each part as the
//! length of its name (1 byte), its name and its digest (32 bytes), then
//! records of 32 bytes: the title pipeline's key and its blob's name, 16
//! bytes each (both are 32 hex digits). A torn last record is ignored; of
//! two records of one key the later wins. It is written whole, to a
//! temporary name renamed over it, by whoever saves the list of creations
//! (`super::blobs::save_created`), when something changed (after
//! larpcity/larp a54a203a, #257).
//!
//! `PALMLINE_WARM_MANIFEST` (read as `palmline_core::switch::word_in` reads a word):
//! unset, empty, `1`, `on`, `true` or `yes` on; `0`, `off`, `false` or `no`
//! off; `verify` makes each pipeline the manifest would pass over anyway and
//! warns of an entry whose name differs. Any other value warns and is on. Off
//! with the blobs off (`PALMLINE_PIPELINE_BLOBS=0`) or kept in process.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// The one file of the builds before per-identity files: read when this
/// identity has none yet, never written.
const FILE: &str = "warm-manifest-v2.bin";
/// A manifest's file: this, the identity's first [`NAME_BYTES`] bytes in
/// hex, [`NAME_END`]. The file's head still holds the whole identity.
const NAME_START: &str = "warm-manifest-v2-";
const NAME_END: &str = ".bin";
const NAME_BYTES: usize = 8;
/// The most manifests kept beside the blobs, this run's among them.
const MAX_MANIFESTS: usize = 16;
/// The file of the builds that keyed it by the executable's hash.
const OLD_FILE: &str = "warm-manifest-v1.bin";
const MAGIC: &[u8; 8] = b"VICMAN02";
/// The first of the identity's parts: a change of the format or of what a
/// name follows from changes it.
const VERSION: &[u8] = b"warm-manifest-v2";
const IDENTITY: usize = 32;
const RECORD: usize = 32;
/// A part's name and digest, as the file keeps them.
type Part = (String, [u8; 32]);

/// Variables of these names change nothing a blob's name follows from:
/// runtime knobs, logging, stall and crash diagnostics, and this switch
/// itself. (Slices, not arrays of a stated length: a name added is one
/// line, after larpcity/larp 4b92c07c, mihalij.)
const RUNTIME_ONLY: &[&str] = &[
    // Where some render targets' memory comes from (`placedrt`), how copy
    // lists are submitted and copies remembered, the descriptor heap's
    // stripes, the recording threads' priority and the skip of untouched
    // lists, the shader dumps, and the view-age switch (`texevents`): read at
    // run or record time, none reaches a pipeline's description.
    "PALMLINE_COMMITTED_RT_PLACED_TEST",
    // A test that removes the host device after some seconds (`crate::host`).
    "PALMLINE_TEST_REMOVE_DEVICE",
    // A one-tap anisotropic point sampler kept a point sampler: heap samplers too.
    "PALMLINE_ONE_TAP_POINT",
    // Barriers of a bind's card copies: host-side only.
    "PALMLINE_CARD_COPY_GROUP",
    // Global barriers of one call sent as one: recorded on lists only.
    "PALMLINE_BARRIER_MERGE",
    // Diagnostic waits around the indirect clamp: recorded on lists only.
    "PALMLINE_CLAMP_DRAIN",
    "PALMLINE_CLAMP_LEGACY",
    // How many reset command allocators a thread keeps: host-side only.
    "PALMLINE_ALLOCATOR_HOME_MOST",
    "PALMLINE_COPY_ENHANCED_BARRIER",
    "PALMLINE_COPY_MEMO",
    "PALMLINE_DESCRIPTOR_STRIPES",
    // Fed-heap copy coalescing (`heapfeed`): how uploads are batched on
    // the CPU, never a pipeline's description or a translation.
    "PALMLINE_HEAP_COALESCE_WIDE",
    "PALMLINE_OPT_RECORD_PRIORITY",
    "PALMLINE_OPT_SKIP_UNTOUCHED_LISTS",
    "PALMLINE_SHADER_SAVE",
    "PALMLINE_VIEW_AGE",
    // A driving knob read in the input module (`palmline_hle`).
    "PALMLINE_SMOOTH_STEERING",
    // Whether the driver compiles again in the background, not what it is
    // given.
    "PALMLINE_D3D12_BACKGROUND_OFF",
    "PALMLINE_PRELOAD",
    "PALMLINE_KEEP_GRAPHICS_PIPELINES",
    "PALMLINE_KEEP_DRAWN_PIPELINES",
    "PALMLINE_KEEP_WORLD_LOAD",
    "PALMLINE_KEEP_COMPUTE",
    "PALMLINE_QUAD_PREWARM",
    "PALMLINE_QUAD_VARIANT_WAIT",
    "PALMLINE_PIPELINE_WAIT_MS",
    "PALMLINE_ASYNC_PIPELINES",
    "PALMLINE_PIPELINE_HOLD_PRIORITY",
    "PALMLINE_PIPELINE_BLOBS_MEMORY_MB",
    // Host-only pipeline compile scheduling and post-warmup DXIL memory
    // release: neither alters shader translations or PSO descriptions, so A/B
    // toggling either keeps the warm manifest.
    "PALMLINE_RELEASE_SHADER_CODE",
    "PALMLINE_TITLE_COMPILE_LIMIT",
    "PALMLINE_WORKER_STACK_MB",
    "PALMLINE_LOG",
    // Whether log lines are written by a thread of their own (`palmline_core::logging`).
    "PALMLINE_SYNC_LOG",
    "PALMLINE_CARD_TIMES",
    "PALMLINE_CARD_SPLIT",
    "PALMLINE_CARD_HEAP_MB",
    // The size of ray tracing's shared buffers of prebuilt structures (`rt::slabs`):
    // made at run time, no pipeline's description.
    "PALMLINE_RT_SLAB_MB",
    "PALMLINE_TRACY_FINE",
    "PALMLINE_TRACY_WAIT",
    "PALMLINE_ZONE_TRACE",
    "PALMLINE_WARM_MANIFEST",
    "PALMLINE_TITLE_TEXTURES_IN_HEAPS",
    // How streamed geometry's reserved buffers are mapped and where its pieces
    // go (`pieces`, `heaps`): run time memory, no pipeline's description.
    "PALMLINE_SMALL_CARD_GEOMETRY",
    "PALMLINE_GEOMETRY_FULLEST_FIRST",
    "PALMLINE_STALL_S",
    // The title's watchdog fed while the card stands still (`crate::stall`).
    "PALMLINE_STALL_FEEDS",
    "PALMLINE_STACKS",
    "PALMLINE_STACKS_AT_KILL",
    "PALMLINE_TITLE_WATCHDOG",
    "PALMLINE_CARD_WAIT_BOUND_S",
    // Device-removed data and the timing run (`crate::host`): what the
    // device records about lists and how they are sent, never a
    // pipeline's description.
    "PALMLINE_D3D12_DRED",
    "PALMLINE_GPU_TIMING",
    // How long a hold with none made waits before the title goes on
    // (`make::hold` `hold_stuck`): what is made does not change.
    "PALMLINE_HOLD_STUCK_S",
    // Ray tracing's test whose rays meet nothing (`rt::setup` `no_hits`): the
    // layer's own instance pass, made at the start, not the title's pipelines.
    "PALMLINE_RT_NO_HITS",
    // Which build of a top level a trace binds (`rt::structures`): chosen as
    // a list is recorded, no pipeline's description.
    "PALMLINE_RT_LIST_VISIBILITY",
    // When a title view heap that goes is let go (`descriptor` `heap_retired`).
    "PALMLINE_HEAP_RETIRE",
    // How long a title texture's host copy stands after the title lets it
    // go (`host::retiring` `texture_grace`): when it is freed.
    "PALMLINE_TEXTURE_GRACE",
    // How many threads make the heap pass's burst of buffer views (`crate::heappass`).
    "PALMLINE_HEAP_PASS_HELPERS",
    // A/B switches of memory, queue order and frame pacing, the menu's
    // input during the warm-up, and the benchmark: none reaches a
    // pipeline's description.
    "PALMLINE_RAM_PRIORITY",
    "PALMLINE_POOL_VIEW_RECLAIM",
    "PALMLINE_COPY_BEHIND_QUEUES",
    "PALMLINE_MENU_INPUT_EARLY",
    // Which pipelines the hold waits for and which are made in the
    // background after it (`make::background`): when, not how, they are made.
    "PALMLINE_PIPELINE_BACKGROUND",
    "PALMLINE_PIPELINE_BACKGROUND_KEEP",
    "PALMLINE_PIPELINE_BACKGROUND_YIELD",
    "PALMLINE_PIPELINE_BACKGROUND_MIN_FPS",
    // How long upload arenas are kept (`crate::staging`).
    "PALMLINE_STAGING_HOLD",
    // When kept mip textures leave (`crate::mips`).
    "PALMLINE_KEPT_MIPS_RELEASE_TRIM",
    "PALMLINE_PIPELINE_COLD",
    // Whether the blobs are packed (`blobs` `pack`): where an entry is
    // kept, not its name.
    "PALMLINE_PIPELINE_BLOB_PACKS",
    "PALMLINE_FG_MIDFRAME",
    // Which queue Streamline's swap chain presents on (`crate::slfg`).
    "PALMLINE_SL_PRESENT_QUEUE",
    // How many unused mip levels are kept (`mips` `kept_cap`) and whether low
    // Windows commit headroom trims them and empty texture heaps
    // (`commit_pressure`): residency ceilings only. A texture is made with the
    // same description at any ceiling, so no pipeline's description or
    // translation follows from either, and a change of them must not throw
    // the kept pipelines away.
    "PALMLINE_KEPT_MIPS_MB",
    "PALMLINE_COMMIT_PRESSURE",
    // Whether typeless sRGB textures are made castable to their family's
    // formats on AMD (`formatviews` `amd_srgb_casts`): how a texture is
    // made, not a pipeline's description.
    "PALMLINE_AMD_SRGB_CASTS",
    "PALMLINE_BENCH_SECONDS",
    "PALMLINE_BENCH_DIR",
    "PALMLINE_FILE_LOG",
    "PALMLINE_YIELD",
    // Whether the title's resources share the alias pool's pages
    // (`cardmem` `share_pool`): the memory a resource is placed in, not a
    // pipeline's description (larpcity/larp 47cffcc3, mihalij).
    "PALMLINE_ALIAS_SHARE",
    // Which alias-pool members keep memory of their own while the pool
    // shares (`poolheap` `AliasPolicy`): memory, not a pipeline's description.
    "PALMLINE_ALIAS_OWN",
    "PALMLINE_ALIAS_WHOLE",
    "PALMLINE_ALIAS_SHARE_MIN",
    // The barriers around the copies into a view placed in another
    // format's memory (`texture` `alias_writes`): recorded on lists only.
    "PALMLINE_ALIAS_COPY_BARRIERS",
    // The wait after ray-tracing structure builds (`rt::record` `after_builds`):
    // recorded on lists only.
    "PALMLINE_RT_SCOPED_BARRIERS",
    // The streaming pressure's pace and the budget the pool shares under
    // (`cardmem` `settle`): memory, not a pipeline's description.
    "PALMLINE_CARD_SETTLE",
    // The streaming pressure's calm after a lowering that held (`cardmem`
    // `unwind`): memory, not a pipeline's description.
    "PALMLINE_PRESSURE_UNWIND",
    // The streamed categories' fit to the card (`pager` `fit_tick`):
    // the title's budgets, not a pipeline's description.
    "PALMLINE_STREAM_FIT",
    // The budget by what the card really holds (`cardroom`): memory, not a
    // pipeline's description.
    "PALMLINE_CARD_ROOM",
    // The card's memory reserved for the process on a small card
    // (`cardmem` `reserve_look`): what the system keeps for it, not a
    // pipeline's description.
    "PALMLINE_VRAM_RESERVE",
    // Frame pacing, the swap chain's buffers, the upscaler's version, the
    // way small copies and the settle before a sweep are sent, the
    // shadow buffers' copies on a shared-memory card, the driver's
    // Anti-Lag and the title's render threads: how frames are sent and
    // paced, none a pipeline's description (after larpcity/larp's list).
    "PALMLINE_EVEN_PACING",
    // The game clock's step (`gameclock`): the title's time, not a
    // pipeline's description.
    "PALMLINE_SMOOTH_CLOCK",
    "PALMLINE_SWAP_BUFFERS",
    // When the title's freed view slots go back to its pool (`slotfree`).
    "PALMLINE_SLOTFREE_TWO_PHASE",
    "PALMLINE_FSR_VERSION",
    "PALMLINE_INLINE_SMALL_COPIES",
    "PALMLINE_SWEEP_SETTLE",
    "PALMLINE_UMA_SINGLE_COPY",
    "PALMLINE_ANTILAG2",
    "PALMLINE_SUBRENDER_WORKERS",
    // The opt-in subrender scheduler (`apps/palmline` `subrender::schedule`):
    // recording order and phase splits name no blob.
    "PALMLINE_REA_SCHED",
    // A lock per block of the title's global tables, or one (`hooks::tables`).
    "PALMLINE_TABLE_LOCKS",
    // The title's queue puts behind a lock (`apps/palmline` `hooks::queue_put`).
    "PALMLINE_QUEUE_PUT_LOCK",
    "PALMLINE_DEFER_LISTS",
    // The route painted on the road (`crate::gps_line`): passes and
    // pipelines of our own, never the title's.
    "PALMLINE_GPS_LINE",
    "PALMLINE_GPS_LINE_COLOUR",
    "PALMLINE_GPS_LINE_STRENGTH",
    // The bind path's fast paths (read as lists are recorded and sent), when
    // the compute pipelines a cached run has are made, frame generation's
    // backend, pacing and HUD-less picture, DLSS's jitter and log and
    // Reflex's sleep: how frames are recorded, sent and paced, none a
    // pipeline's description (after Praisser/DarlingLucia a969fd3).
    "PALMLINE_FAST_HEAP_TABLES",
    "PALMLINE_OPT_COPY_BATCH",
    "PALMLINE_OPT_FENCE_WAIT",
    "PALMLINE_OPT_LIST_REUSE",
    "PALMLINE_OPT_RELEASE_HELD",
    "PALMLINE_OPT_VIEW_MIRROR",
    "PALMLINE_DEFER_CACHED_COMPUTE",
    "PALMLINE_FG_ANY_RATE",
    "PALMLINE_FG_BACKEND",
    "PALMLINE_FG_HUDLESS",
    "PALMLINE_FG_PACE_MADE",
    "PALMLINE_DLSS_JITTER",
    "PALMLINE_DLSS_LOG",
    "PALMLINE_REFLEX_SLEEP",
    // Start options of the settings menu that `palmline run` sets from the
    // menu's file: the picture's stretch (`crate::planes`) and the window's
    // display mode (the presenter; Alt+Enter keeps it for the next start).
    // The planes make their own pipelines on the device, apart from the
    // title's pipelines and their blobs, so neither reaches a title
    // pipeline's description or a translation's settings. In the identity,
    // each change of one of them in the menu threw the warm manifest away at
    // the next start (a panel colour change alone: 67.7 s of translating
    // instead of 2.1 s). The menu's other start options are in the lists
    // below; the frame-generation unlocker stays in the identity.
    "PALMLINE_STRETCH",
    "PALMLINE_DISPLAY_MODE",
];
/// Nor do these: the input mapping and button prompts, the mouse, pad,
/// DualSense and driving knobs, and the input recordings, all read only in
/// `palmline_hle`'s input module (`gameinput`), its settings or the
/// `palmline` launcher code; then the play switches of the launcher and
/// the `F1`/`F2` menus (fewer people and cars, the menus' look and pause,
/// the mod menu, multiplayer), read in `palmline_hle`, `palmline_game` or
/// `palmline`. None of them reaches a pipeline's description or a
/// translation's settings. In the identity they threw the warm manifest
/// away whenever a run switched controller or launcher (keyboard and mouse
/// to a pad, key prompts to PlayStation ones), and every drawn pipeline
/// was described again: one such switch cost 1764 s of translating
/// (larpcity/larp ec83def, #5890, Yahia Kemari, GPL-3.0, for the first five
/// of larp's; the rest are Palmline's own). The audio's, the car radio's,
/// the title's start (videos and prologue skipped) and the mods' switches,
/// read in `palmline_hle`, `palmline_formats`, `palmline_radio` or
/// `palmline`, are of the same kind (`PALMLINE_DSP_REVERB` after
/// larpcity/larp f882d559, #5003, Saurabh Bhoir). None of these is read in
/// this crate or the translator ([`tests`] checks it).
const INPUT_AND_PLAY_ONLY: &[&str] = &[
    "PALMLINE_CONTROLS",
    "PALMLINE_CONTROLS_INI",
    "PALMLINE_PROMPTS",
    "PALMLINE_MOUSE_CAMERA",
    "PALMLINE_MOUSE_CAMERA_SENS",
    "PALMLINE_MOUSE_SENS",
    "PALMLINE_MOUSE_INVERT_Y",
    "PALMLINE_ADS_SENS",
    "PALMLINE_KEYBOARD_DRIVING",
    "PALMLINE_VEHICLE_AUTO_CENTER",
    "PALMLINE_FLIGHT_MOUSE",
    "PALMLINE_LMB_MELEE",
    "PALMLINE_WALK_KEY",
    "PALMLINE_WALK_SCALE",
    "PALMLINE_WHEEL_SCROLL_INVERT",
    "PALMLINE_MAP_MOUSE",
    "PALMLINE_MAP_DRAG_SENS",
    "PALMLINE_MAP_WHEEL_INVERT",
    "PALMLINE_STICK_DRAG_RANGE",
    "PALMLINE_PUZZLE_AUTO",
    "PALMLINE_PUZZLE_PROMPT",
    "PALMLINE_DUALSENSE",
    "PALMLINE_DS_HAPTICS",
    "PALMLINE_DS_LIGHTBAR",
    "PALMLINE_DS_TOUCHPAD",
    // The water disturbers' order (`palmline_hle::water_order`): hooks on the
    // title's CPU code that order its disturber records and count reads. It
    // reaches no pipeline's description, and its off and on runs must start
    // from the same warm manifest to be compared at all.
    "PALMLINE_WATER_DISTURBER_ORDER",
    "PALMLINE_DS_TRIGGERS",
    "PALMLINE_DS_TRIGGER_RUMBLE",
    "PALMLINE_DS_TRIGGER_STRENGTH",
    "PALMLINE_DS_TRIGGER_HOLD",
    "PALMLINE_DS_SPEAKER",
    "PALMLINE_DS_SPEAKER_GAIN_DB",
    "PALMLINE_DS_POLICE_RADIO",
    "PALMLINE_DS_PS5_FEEL",
    "PALMLINE_HAPTICS_GAIN_DB",
    "PALMLINE_HAPTICS_LOG",
    "PALMLINE_PAD_EFFECTS_LOG",
    "PALMLINE_PAD_SECONDS",
    "PALMLINE_SDL_PATH",
    "PALMLINE_INPUT_INSERT",
    "PALMLINE_INPUT_RECORD",
    "PALMLINE_INPUT_REPLAY",
    "PALMLINE_INPUT_SCRIPT",
    "PALMLINE_INPUT_POLL_AT_TICK",
    "PALMLINE_KEY_TAPS",
    "PALMLINE_FPS_MODE",
    "PALMLINE_MENU_LOOK",
    "PALMLINE_MENU_PAUSE",
    "PALMLINE_MOD_MENU",
    "PALMLINE_MP_NAME",
    "PALMLINE_MP_KEY",
    "PALMLINE_MP_PASSWORD",
    "PALMLINE_MP_CREATE",
    "PALMLINE_MP_GHOST",
    "PALMLINE_MP_WALK",
    "PALMLINE_MP",
    "PALMLINE_MAP_DRAG_INVERT",
    "PALMLINE_IME_DETACH",
    "PALMLINE_DSP_REVERB",
    "PALMLINE_AUDIO_LOCK",
    "PALMLINE_SILENT_AUDIO",
    "PALMLINE_VOICE_LOG",
    "PALMLINE_XMA_DUMP",
    "PALMLINE_XMA_PRIORITY",
    "PALMLINE_XMA_REFERENCE",
    "PALMLINE_XMA_STREAMS",
    "PALMLINE_RADIO",
    "PALMLINE_SKIP_BINK",
    "PALMLINE_SKIP_INTRO",
    "PALMLINE_SKIP_PROLOGUE",
    "PALMLINE_NO_MODS",
    "PALMLINE_MOD_TICK",
    "PALMLINE_RAXU_MENU",
    "PALMLINE_NO_ADVISOR",
    "PALMLINE_MENU_SHOTS",
    // The title guard over a composite entity's children, placed by `palmline`.
    "PALMLINE_CHILD_GUARD",
    // Fixes of the title's own code placed by `palmline` (`hooks::title_fixes`).
    "PALMLINE_FULL_POOL_GUARD",
    "PALMLINE_FAST_TURNS",
    "PALMLINE_MODEL_INFO_GUARD",
    "PALMLINE_LEAVING_GUARD",
    // The title guard over the frame flip's delete (`hooks::title_guards`).
    "PALMLINE_FLIP_GUARD",
    // Faults of the title's code recovered in the crash handler (`palmline_loader`).
    "PALMLINE_ENTITY_GUARD",
    "PALMLINE_SCRIPT_GUARD",
    // The console the launcher starts the title as (`--console`): read by
    // the launcher and the settings alone.
    "PALMLINE_CONSOLE",
    // MMCSS registration of the title's sound threads (`palmline_hle`'s audio):
    // thread priorities only.
    "PALMLINE_SOUND_THREADS",
];

/// The settings of the picture, the window and the game that the F1 menu
/// and the launcher set: the output's size and frame rate, upscalers and
/// frame generation, the overlay, Reflex, the title's own options (depth of
/// field, exposure, sharpening, texture detail, first person, the weather
/// hook) and the layer's own passes after the title's (the indirect light's
/// stand-in, CPU-visible card memory). A title option that makes the title
/// create other pipelines gives them other keys, so the manifest needs no
/// identity for it; none changes how one key is described: none is read by
/// the translator or in `crate::pipeline` ([`tests`] checks it). In the
/// identity, a package that set the output's size threw the manifest away
/// for the next start of a package that did not (2026-12-13).
const PICTURE_AND_GAME_SETTINGS: &[&str] = &[
    "PALMLINE_RESOLUTION",
    "PALMLINE_FRAME_RATE",
    "PALMLINE_WINDOW_MAX",
    "PALMLINE_WINDOW_POS",
    "PALMLINE_RENDER_SCALE",
    "PALMLINE_TITLE_UPSCALER",
    "PALMLINE_UPSCALER",
    "PALMLINE_UPSCALER_SCALE",
    "PALMLINE_DLSS_PATH",
    "PALMLINE_DLSS_PRESET",
    "PALMLINE_DLSS_REACTIVE",
    "PALMLINE_XESS_PATH",
    "PALMLINE_FRAME_GENERATION",
    "PALMLINE_FRAME_GENERATOR",
    "PALMLINE_REFLEX",
    "PALMLINE_PERF_OVERLAY",
    "PALMLINE_HUD_SCALE",
    "PALMLINE_HUD_PLACEMENT",
    "PALMLINE_LANGUAGE",
    "PALMLINE_DOF",
    // Our depth of field (`crate::custom_dof`): passes of our own after the
    // title's, its sliders read as lists are recorded.
    "PALMLINE_DOF_CUSTOM",
    "PALMLINE_DOF_DISTANCE",
    "PALMLINE_DOF_STRENGTH",
    "PALMLINE_DOF_ROUGHNESS",
    "PALMLINE_EXPOSURE",
    "PALMLINE_SHARPENING",
    "PALMLINE_TEXTURE_DETAIL",
    "PALMLINE_TREE_TESSELLATION",
    "PALMLINE_FIRST_PERSON",
    "PALMLINE_NO_NUDITY",
    "PALMLINE_WEATHER_FIX",
    "PALMLINE_RT_ULTRA_GUARDS",
    "PALMLINE_AMBIENT",
    "PALMLINE_AMBIENT_AIR",
    "PALMLINE_CVV",
    "PALMLINE_HDR",
];
/// Nor do those with these prefixes: the preload's and the log's, the
/// overlay panel's look (our own drawing), and the car radio's, the
/// multiplayer's, the trainer's probes', the title's storage reads' knobs
/// and the Social channel's (read outside this crate, checked in [`tests`]
/// for the last five). The Social channel's key and a session's ticket are
/// new at each launcher start: in the identity they would start a new warm
/// manifest every time, and their digest would be kept on disk.
const RUNTIME_ONLY_PREFIXES: &[&str] = &[
    "PALMLINE_PRELOAD_",
    "PALMLINE_LOG_",
    "PALMLINE_PANEL_",
    "PALMLINE_RADIO_",
    "PALMLINE_MP_",
    "PALMLINE_TRAINER_",
    "PALMLINE_DSTORAGE_",
    "PALMLINE_SOCIAL_",
];
/// The prefixes of [`RUNTIME_ONLY_PREFIXES`] whose variables this crate and
/// the translator never read.
#[cfg(test)]
const PREFIXES_READ_ELSEWHERE: &[&str] = &["PALMLINE_RADIO_", "PALMLINE_MP_", "PALMLINE_TRAINER_", "PALMLINE_DSTORAGE_", "PALMLINE_SOCIAL_"];

/// Nor do these folders and files, which say where Palmline keeps or finds
/// things outside the title's pipelines: its data and cache, captures, and
/// the upscaler, frame generation and their loaders' libraries. Moving one,
/// or only quoting it differently, threw the manifest away. Not
/// `PALMLINE_SHADER_REPLACE`, whose replacements a description is made from.
const PLACES: &[&str] = &[
    "PALMLINE_DATA_DIR",
    "PALMLINE_CACHE_DIR",
    "PALMLINE_CAPTURE",
    "PALMLINE_FSR_PATH",
    "PALMLINE_DITTOSR_PATH",
    "PALMLINE_STREAMLINE_DIR",
    "PALMLINE_MFG_UNLOCKER_DLL",
];

/// `PALMLINE_WARM_MANIFEST`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    On,
    Verify,
}

/// The words `PALMLINE_WARM_MANIFEST` takes.
const WORDS: [&str; 9] = ["0", "off", "false", "no", "1", "on", "true", "yes", "verify"];

/// `PALMLINE_WARM_MANIFEST`'s mode: on unless an off word or `verify`; a value
/// that is none of [`WORDS`] warns (`palmline_core::switch::word_in`) and is on.
fn parse_mode(value: Option<&OsStr>) -> Mode {
    match palmline_core::switch::word_in("PALMLINE_WARM_MANIFEST", value, &WORDS) {
        Some("0" | "off" | "false" | "no") => Mode::Off,
        Some("verify") => Mode::Verify,
        _ => Mode::On,
    }
}

/// What `Pending::make` does with a pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Warm {
    /// Describes and makes it as without a manifest (`blobs::unless_on_disk`).
    Normal,
    /// Passes it over: its blob is on disk under the name the manifest has.
    Skip,
    /// Describes it as without a manifest and checks the name against it.
    Verify,
}

/// What `Pending::make` does with a pipeline made only for its blob
/// (`warming`), given whether the manifest has a name for it (`listed`) and
/// whether a blob of that name is on disk.
pub(crate) fn warm_decision(mode: Mode, warming: bool, listed: bool, on_disk: bool) -> Warm {
    if !warming || !listed || !on_disk {
        return Warm::Normal;
    }
    match mode {
        Mode::Off => Warm::Normal,
        Mode::On => Warm::Skip,
        Mode::Verify => Warm::Verify,
    }
}

/// Pipelines passed over by the manifest, and entries `verify` found wrong.
pub(crate) static SKIPPED: AtomicU64 = AtomicU64::new(0);
pub(crate) static MISMATCHED: AtomicU64 = AtomicU64::new(0);

type Entries = HashMap<[u8; 16], [u8; 16]>;

struct Loaded {
    mode: Mode,
    path: PathBuf,
    identity: [u8; IDENTITY],
    /// The digests the identity is made of, written into the file so that a
    /// later start can say which of them changed.
    parts: Vec<Part>,
    state: Mutex<State>,
}

struct State {
    entries: Entries,
    /// Changed since the file was read or written.
    dirty: bool,
}

static MANIFEST: OnceLock<Loaded> = OnceLock::new();
/// One save at a time, in the order their contents were taken.
static FLUSHING: Mutex<()> = Mutex::new(());

fn state(loaded: &Loaded) -> std::sync::MutexGuard<'_, State> {
    loaded.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads the manifest of this build, if it is on (`make::listed`, before
/// the listed pipelines are queued; until then every pipeline is made as
/// without one), and says in one line whether it is reused, and when not,
/// why not.
pub(crate) fn load() {
    if MANIFEST.get().is_some() {
        return;
    }
    let mode = parse_mode(std::env::var_os("PALMLINE_WARM_MANIFEST").as_deref());
    if mode == Mode::Off {
        tracing::info!("pipeline warm manifest: off (PALMLINE_WARM_MANIFEST)");
        return;
    }
    let Some(dir) = super::blobs::entries_dir() else {
        tracing::debug!("pipeline warm manifest: off, the pipelines' blobs are not kept on disk");
        return;
    };
    let began = std::time::Instant::now();
    let parts = parts_now(dir).named();
    let identity = identity_of(&parts);
    let path = identity_path(dir, &identity);
    let found = read_from(dir, &identity, &parts);
    let reused = found.entries.is_some();
    let entries = found.entries.unwrap_or_default();
    let count = entries.len();
    // A manifest taken from the old single file is written to this
    // identity's own at the next save; the old file is left as it is.
    let dirty = found.from_old_file && count > 0;
    let loaded = Loaded { mode, path, identity, parts, state: Mutex::new(State { entries, dirty }) };
    if MANIFEST.set(loaded).is_err() {
        return;
    }
    let ms = began.elapsed().as_millis() as u64;
    if reused {
        tracing::info!(
            entries = count,
            ?mode,
            ms,
            old_file = found.from_old_file,
            "pipeline warm manifest: reused, pipelines with a blob on disk are passed over undescribed"
        );
    } else {
        tracing::info!(
            why = %found.why_not,
            others_kept = found.others,
            ?mode,
            ms,
            "pipeline warm manifest: not reused, every listed pipeline is described again this start"
        );
    }
}

/// What [`read_from`] found for an identity.
struct Found {
    /// The entries, if a manifest of the identity was there.
    entries: Option<Entries>,
    /// They came from the old single file ([`FILE`]).
    from_old_file: bool,
    /// Without entries: why not, as the start says it.
    why_not: String,
    /// The manifests of other identities beside it.
    others: usize,
}

/// The file of the manifest of `identity` in `dir`.
fn identity_path(dir: &Path, identity: &[u8; IDENTITY]) -> PathBuf {
    let hex: String = identity[..NAME_BYTES].iter().map(|b| format!("{b:02x}")).collect();
    dir.join(format!("{NAME_START}{hex}{NAME_END}"))
}

/// Whether `name` is the name of a manifest's file ([`identity_path`]).
fn is_manifest_name(name: &str) -> bool {
    name.strip_prefix(NAME_START).and_then(|rest| rest.strip_suffix(NAME_END)).is_some_and(|hex| {
        hex.len() == NAME_BYTES * 2 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// The manifests' files in `dir` other than `own`, with when each was
/// written or used last.
fn other_manifests(dir: &Path, own: &Path) -> Vec<(std::time::SystemTime, PathBuf)> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    read.filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(is_manifest_name))
        .map(|entry| entry.path())
        .filter(|path| path != own)
        .filter_map(|path| {
            let meta = std::fs::metadata(&path).ok().filter(std::fs::Metadata::is_file)?;
            Some((meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH), path))
        })
        .collect()
}

/// The manifest of `identity` in `dir`: its own file (marked as used now,
/// so it is among the last ones kept), else the old single file if that is
/// of this identity. Without one, why not: the parts that changed against
/// the manifest used last.
fn read_from(dir: &Path, identity: &[u8; IDENTITY], parts: &[Part]) -> Found {
    let own = identity_path(dir, identity);
    let others = other_manifests(dir, &own);
    let found = |entries, from_old_file, why_not: String| Found { entries, from_old_file, why_not, others: others.len() };
    let why_not_of = |bytes: &[u8]| match stored_parts(bytes) {
        Some(stored) => format!("changed: {}", changed(&stored, parts).join(", ")),
        None => "the file is not one of this format".to_owned(),
    };
    match std::fs::read(&own) {
        Ok(bytes) => {
            return match decode(&bytes, identity) {
                Some(entries) => {
                    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&own) {
                        let _ = file.set_modified(std::time::SystemTime::now());
                    }
                    found(Some(entries), false, String::new())
                }
                None => found(None, false, why_not_of(&bytes)),
            };
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(error = %e, path = %own.display(), "pipeline warm manifest: not read, written anew");
            return found(None, false, "unreadable".to_owned());
        }
    }
    let old = dir.join(FILE);
    let old_bytes = std::fs::read(&old).ok();
    if let Some(entries) = old_bytes.as_deref().and_then(|bytes| decode(bytes, identity)) {
        return found(Some(entries), true, String::new());
    }
    // The manifest used last: the newest of the others, or the old file.
    let last = others
        .iter()
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .and_then(|(_, path)| std::fs::read(path).ok())
        .or(old_bytes);
    let why_not = match last {
        Some(bytes) => why_not_of(&bytes),
        None if dir.join(OLD_FILE).is_file() => "the file is an older build's, keyed by its executable".to_owned(),
        None => "none kept yet".to_owned(),
    };
    found(None, false, why_not)
}

/// Removes the manifests beside `own` that were written or used longest
/// ago, so that at most `most` are kept, `own` among them.
fn prune(own: &Path, most: usize) {
    let Some(dir) = own.parent() else { return };
    let mut others = other_manifests(dir, own);
    let keep = most.saturating_sub(1);
    if others.len() <= keep {
        return;
    }
    others.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, path) in others.into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

/// The mode of a loaded manifest; [`Mode::Off`] without one.
pub(crate) fn mode() -> Mode {
    MANIFEST.get().map_or(Mode::Off, |loaded| loaded.mode)
}

/// The blob's name the manifest has for the title pipeline with `key`.
pub(crate) fn expected(key: &str) -> Option<String> {
    let loaded = MANIFEST.get()?;
    let key = hex16(key)?;
    let name = *state(loaded).entries.get(&key)?;
    Some(to_hex(&name))
}

/// The title pipeline with `key` was made, loaded or passed over under the
/// blob's name `name` (`blobs::take_last_name`). A key or name that is not
/// 32 lower-case hex digits is not kept. A name that holds this run's own
/// static sampler places (`run_own`, `super::samplers::take_run_own`) is not
/// kept either, and drops the key's entry: a later run never reads that blob,
/// and would pass the pipeline over for an older one of another name.
pub(crate) fn note(key: &str, name: Option<String>, run_own: bool) {
    let Some(loaded) = MANIFEST.get() else { return };
    let mut state = state(loaded);
    if described_into(&mut state.entries, key, name.as_deref(), run_own) {
        state.dirty = true;
    }
}

/// [`note`] in `entries`; whether that changed them.
fn described_into(entries: &mut Entries, key: &str, name: Option<&str>, run_own: bool) -> bool {
    if run_own {
        return hex16(key).is_some_and(|key| entries.remove(&key).is_some());
    }
    name.is_some_and(|name| note_into(entries, key, name))
}

/// Puts `key`'s `name` in `entries`; whether that changed them.
fn note_into(entries: &mut Entries, key: &str, name: &str) -> bool {
    let (Some(key), Some(name)) = (hex16(key), hex16(name)) else { return false };
    entries.insert(key, name) != Some(name)
}

/// Drops the entry of the title pipeline with `key`.
pub(crate) fn forget(key: &str) {
    let (Some(loaded), Some(key)) = (MANIFEST.get(), hex16(key)) else { return };
    let mut state = state(loaded);
    if state.entries.remove(&key).is_some() {
        state.dirty = true;
    }
}

/// `verify`: whether the name the pipeline with `key` was described under
/// (`actual`) is the one the manifest has; a mismatch is counted and said.
pub(crate) fn verified(key: &str, expected: &str, actual: Option<&str>) -> bool {
    if actual == Some(expected) {
        return true;
    }
    let n = MISMATCHED.fetch_add(1, Ordering::Relaxed);
    if n < 16 {
        tracing::warn!(
            pipeline = key,
            expected,
            actual = actual.unwrap_or("none"),
            "pipeline warm manifest: an entry names another blob than the pipeline's (PALMLINE_WARM_MANIFEST=verify), it is replaced"
        );
    }
    false
}

/// Writes the manifest if it changed (`blobs::save_created`): the number of
/// entries written, `None` without a manifest or a change. A failed write
/// is tried again at the next save.
pub(crate) fn flush() -> Option<io::Result<usize>> {
    let loaded = MANIFEST.get()?;
    let _one = FLUSHING.lock().unwrap_or_else(|e| e.into_inner());
    let entries: Vec<([u8; 16], [u8; 16])> = {
        let mut state = state(loaded);
        if !state.dirty {
            return None;
        }
        state.dirty = false;
        state.entries.iter().map(|(k, v)| (*k, *v)).collect()
    };
    let count = entries.len();
    let bytes = encode(&loaded.identity, &loaded.parts, entries);
    match write_whole(&loaded.path, &bytes) {
        Ok(()) => {
            prune(&loaded.path, MAX_MANIFESTS);
            tracing::debug!(
                entries = count,
                skipped = SKIPPED.load(Ordering::Relaxed),
                mismatched = MISMATCHED.load(Ordering::Relaxed),
                "pipeline warm manifest: written"
            );
            Some(Ok(count))
        }
        Err(e) => {
            state(loaded).dirty = true;
            Some(Err(e))
        }
    }
}

/// The file's parts ([`Part`]) and where its records begin; `None` if it is
/// not a file of this format or its head is cut short.
fn head(bytes: &[u8]) -> Option<(Vec<Part>, usize)> {
    if bytes.get(..MAGIC.len())? != MAGIC {
        return None;
    }
    let mut at = MAGIC.len() + IDENTITY;
    let count = u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?);
    at += 2;
    let mut parts = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let length = usize::from(*bytes.get(at)?);
        let name = String::from_utf8_lossy(bytes.get(at + 1..at + 1 + length)?).into_owned();
        at += 1 + length;
        let digest: [u8; 32] = bytes.get(at..at + 32)?.try_into().ok()?;
        at += 32;
        parts.push((name, digest));
    }
    Some((parts, at))
}

/// The parts a file was written with, to tell which of them changed.
fn stored_parts(bytes: &[u8]) -> Option<Vec<Part>> {
    head(bytes).map(|(parts, _)| parts)
}

/// The names of the parts that differ between `stored` and `now`: changed,
/// added or gone. A switch is named by its variable.
fn changed(stored: &[Part], now: &[Part]) -> Vec<String> {
    let before: HashMap<&str, &[u8; 32]> = stored.iter().map(|(n, d)| (n.as_str(), d)).collect();
    let after: HashMap<&str, &[u8; 32]> = now.iter().map(|(n, d)| (n.as_str(), d)).collect();
    let mut names: Vec<String> = now
        .iter()
        .filter(|(name, digest)| before.get(name.as_str()) != Some(&digest))
        .map(|(name, _)| if before.contains_key(name.as_str()) { name.clone() } else { format!("{name} (set)") })
        .chain(stored.iter().filter(|(name, _)| !after.contains_key(name.as_str())).map(|(name, _)| format!("{name} (unset)")))
        .collect();
    if names.is_empty() {
        // Every part the same and yet another identity: the identity's own
        // version.
        names.push("format".to_owned());
    }
    names
}

/// The file's entries, if it is a manifest of `identity`.
fn decode(bytes: &[u8], identity: &[u8; IDENTITY]) -> Option<Entries> {
    if bytes.get(MAGIC.len()..MAGIC.len() + IDENTITY)? != identity {
        return None;
    }
    let (_, records) = head(bytes)?;
    let mut entries = Entries::new();
    // `chunks_exact` leaves a torn last record out.
    for record in bytes[records..].chunks_exact(RECORD) {
        let (key, name) = record.split_at(16);
        if let (Ok(key), Ok(name)) = (key.try_into(), name.try_into()) {
            entries.insert(key, name);
        }
    }
    Some(entries)
}

/// The file of `entries` (in sorted order, so that one content is one file).
/// A part's name is cut to 255 bytes; past 65535 parts the rest are left out
/// of the file (not of the identity).
fn encode(identity: &[u8; IDENTITY], parts: &[Part], mut entries: Vec<([u8; 16], [u8; 16])>) -> Vec<u8> {
    entries.sort_unstable();
    let mut bytes = Vec::with_capacity(MAGIC.len() + IDENTITY + 2 + parts.len() * 64 + entries.len() * RECORD);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(identity);
    let parts = &parts[..parts.len().min(usize::from(u16::MAX))];
    bytes.extend_from_slice(&(parts.len() as u16).to_le_bytes());
    for (name, digest) in parts {
        let name = &name.as_bytes()[..name.len().min(255)];
        bytes.push(name.len() as u8);
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(digest);
    }
    for (key, name) in entries {
        bytes.extend_from_slice(&key);
        bytes.extend_from_slice(&name);
    }
    bytes
}

/// Writes `bytes` to a temporary name beside `path`, renamed over it when
/// whole: the file under `path` is always a whole one.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let file = path.file_name().and_then(OsStr::to_str).unwrap_or(FILE);
    let write = WRITES.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!("{file}.{}.{write}.tmp", std::process::id()));
    let written = File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_data()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// 32 lower-case hex digits as 16 bytes; `None` for anything else.
fn hex16(text: &str) -> Option<[u8; 16]> {
    let digits = text.as_bytes();
    if digits.len() != 32 {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut bytes = [0u8; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        *byte = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(bytes)
}

fn to_hex(bytes: &[u8; 16]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(32), |mut text, b| {
        let _ = write!(text, "{b:02x}");
        text
    })
}

/// What a blob's name follows from, beyond the title pipeline's key.
#[derive(Clone)]
struct Parts {
    /// The blobs' folder (adapter, driver and PIX mode, or vkd3d-proton's host).
    dir: Vec<u8>,
    /// The digests of the translator's sources and of this crate's sources a
    /// pipeline's description follows from (`pipeline-sources.txt`, hashed
    /// by `build.rs`), of this crate's dependencies in `Cargo.lock`, and the
    /// compiler's version and the build's configuration (features, target,
    /// profile, opt-level, a digest of the compiler's flags): the same
    /// sources built otherwise can describe pipelines otherwise.
    build: Build,
    /// The translation's settings ([`translation_settings`]).
    translation: [u8; 32],
    diagnostics: bool,
    /// The shader replacements (`crate::shader_replace::identity`).
    replacements: [u8; 32],
    /// The NVIDIA driver's version and whether the GPU is a Blackwell
    /// (they choose a replacement's variant).
    driver: Option<u32>,
    blackwell: bool,
    /// The host's capabilities a description or the choice of a pipeline
    /// reads (`super::host`, `super::make`): mesh shaders, depth bounds, and
    /// whether the card is AMD's.
    capabilities: [bool; 3],
    /// Whether the device runs native 16-bit operations (`None` not known): a
    /// device without them refuses the replacements that use them.
    native_16bit_ops: Option<bool>,
    /// What the static samplers' places in a name are this run
    /// (`super::samplers::identity`): the list's, none, or this run's own.
    samplers: &'static [u8],
    /// The loaded D3D12 runtime's modules: path, size and time.
    modules: [Vec<u8>; 2],
    /// The `PALMLINE_` and `VKD3D_` variables that may change a description.
    env: Vec<(Vec<u8>, Vec<u8>)>,
}

/// What [`Parts::build`] holds: the `MANIFEST_*` variables `build.rs` sets.
#[derive(Clone)]
struct Build {
    translator: &'static str,
    pipeline: &'static str,
    dependencies: &'static str,
    rustc: &'static str,
    config: &'static str,
}

/// This build's [`Build`].
const BUILD: Build = Build {
    translator: env!("MANIFEST_TRANSLATOR_SOURCES"),
    pipeline: env!("MANIFEST_PIPELINE_SOURCES"),
    dependencies: env!("MANIFEST_DEPENDENCIES"),
    rustc: env!("MANIFEST_RUSTC"),
    config: env!("MANIFEST_BUILD_CONFIG"),
};

/// The digest of one part's bytes.
fn digest_of(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

impl Parts {
    /// Each part's name and digest, in a fixed order: what the file keeps
    /// to say which of them changed ([`changed`]). A switch is a part of
    /// its own, named by its variable.
    fn named(&self) -> Vec<Part> {
        let mut driver = vec![u8::from(self.driver.is_some())];
        driver.extend_from_slice(&self.driver.unwrap_or(0).to_le_bytes());
        driver.push(u8::from(self.blackwell));
        let mut parts: Vec<Part> = vec![
            ("blobs folder".to_owned(), digest_of(&self.dir)),
            ("translator sources".to_owned(), digest_of(self.build.translator.as_bytes())),
            ("pipeline sources".to_owned(), digest_of(self.build.pipeline.as_bytes())),
            ("dependencies".to_owned(), digest_of(self.build.dependencies.as_bytes())),
            ("compiler".to_owned(), digest_of(self.build.rustc.as_bytes())),
            ("build configuration".to_owned(), digest_of(self.build.config.as_bytes())),
            ("translation settings".to_owned(), self.translation),
            ("diagnostics".to_owned(), digest_of(&[u8::from(self.diagnostics)])),
            ("shader replacements".to_owned(), self.replacements),
            ("driver".to_owned(), digest_of(&driver)),
            ("host capabilities".to_owned(), digest_of(&self.capabilities.map(u8::from))),
            (
                "native 16-bit ops".to_owned(),
                digest_of(&[match self.native_16bit_ops {
                    None => 0,
                    Some(false) => 1,
                    Some(true) => 2,
                }]),
            ),
            ("sampler places".to_owned(), digest_of(self.samplers)),
            ("d3d12.dll".to_owned(), digest_of(&self.modules[0])),
            ("D3D12Core.dll".to_owned(), digest_of(&self.modules[1])),
        ];
        for (key, value) in &self.env {
            parts.push((String::from_utf8_lossy(key).into_owned(), digest_of(value)));
        }
        parts
    }

    #[cfg(test)]
    fn identity(&self) -> [u8; IDENTITY] {
        identity_of(&self.named())
    }
}

/// The identity of `parts`: one digest of all of them, names and order
/// included.
fn identity_of(parts: &[Part]) -> [u8; IDENTITY] {
    let mut hash = blake3::Hasher::new();
    let mut part = |bytes: &[u8]| {
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    part(VERSION);
    part(&(parts.len() as u64).to_le_bytes());
    for (name, digest) in parts {
        part(name.as_bytes());
        part(digest);
    }
    *hash.finalize().as_bytes()
}

/// This run's parts.
fn parts_now(dir: &Path) -> Parts {
    let host = crate::host::host();
    Parts {
        dir: dir.as_os_str().as_encoded_bytes().to_vec(),
        build: BUILD,
        translation: translation_settings(),
        diagnostics: cfg!(feature = "diagnostics"),
        replacements: crate::shader_replace::identity(),
        driver: host.and_then(|h| h.nvidia_driver_version()),
        blackwell: host.is_some_and(|h| h.is_nvidia_blackwell()),
        capabilities: [
            host.is_some_and(|h| h.mesh_shaders()),
            host.is_some_and(|h| h.depth_bounds()),
            host.is_some_and(|h| h.is_amd()),
        ],
        native_16bit_ops: crate::host::native_16bit_ops(),
        // After the host is made: its device primes the samplers.
        samplers: super::samplers::identity(),
        modules: [module("d3d12.dll"), module("D3D12Core.dll")],
        env: blob_env(std::env::vars_os()),
    }
}

/// The settings a translation runs with: the shader cache's own
/// (`crate::shader_cache::settings_digest`), so a setting added to the
/// shader cache's key is in the identity too, and the two never disagree.
/// The translator's sources are in [`Parts::build`].
fn translation_settings() -> [u8; 32] {
    crate::shader_cache::settings_digest()
}

/// The loaded module `name`: its path and the bytes of its file, or that it
/// is not loaded.
fn module(name: &str) -> Vec<u8> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
    const ROOM: usize = 32_768;
    let mut out = name.as_bytes().to_vec();
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a terminated name; no reference is taken.
    let handle = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if handle.is_null() {
        out.extend_from_slice(b": not loaded");
        return out;
    }
    let mut path = vec![0u16; ROOM];
    // SAFETY: a module's handle and a buffer of the length given.
    let length = unsafe { GetModuleFileNameW(handle, path.as_mut_ptr(), ROOM as u32) } as usize;
    // The whole buffer: a path cut short.
    let Some(path) = path.get(..length).filter(|p| !p.is_empty() && p.len() < ROOM) else {
        out.extend_from_slice(b": no path");
        return out;
    };
    let path = PathBuf::from(OsString::from_wide(path));
    out.extend_from_slice(b": ");
    out.extend_from_slice(path.as_os_str().as_encoded_bytes());
    match module_bytes(&path) {
        Ok(identity) => {
            out.push(1);
            out.extend_from_slice(&identity);
        }
        Err(e) => {
            out.push(0);
            out.extend_from_slice(format!(" unreadable {:?}", e.kind()).as_bytes());
        }
    }
    out
}

/// The Direct3D 12 runtime this process loaded, as the pipeline blobs' folder takes it
/// (`super::blobs::WindowsIdentity::runtime`): 0 for the Agility SDK runtime the package ships
/// (version 620, `D3D12\D3D12Core.dll` beside the program, as `apps/palmline` `agility` chose
/// it), whose entries keep the folder they had before; else the first 8 bytes of the loaded
/// `D3D12Core.dll`'s hash (at least 2), and 1 where it is not loaded or not read. Why: a cached
/// blob of one runtime is refused by another (E_INVALIDARG, 0x80070057) and its entry written
/// over with the other's. House runs that took turns between a package (Agility 1.620) and a
/// build without `D3D12\` (System32's runtime) on one cache refused 240 to 1063 compute
/// pipelines a start, each compiled anew for 2 to 9 s, while `palmline warm` counted every
/// entry as there.
pub(crate) fn d3d12_runtime_key() -> u64 {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};
    const ROOM: usize = 32_768;
    let wide: Vec<u16> = "D3D12Core.dll".encode_utf16().chain(Some(0)).collect();
    // SAFETY: a terminated name; no reference is taken.
    let handle = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if handle.is_null() {
        return 1;
    }
    let mut path = vec![0u16; ROOM];
    // SAFETY: a module's handle and a buffer of the length given.
    let length = unsafe { GetModuleFileNameW(handle, path.as_mut_ptr(), ROOM as u32) } as usize;
    let Some(path) = path.get(..length).filter(|p| !p.is_empty() && p.len() < ROOM) else {
        return 1;
    };
    let path = PathBuf::from(OsString::from_wide(path));
    // SAFETY: the program's own module; its export `D3D12SDKVersion` is a `u32` static
    // (`apps/palmline` `agility`), read once Windows has read it.
    let version = unsafe {
        let program = GetModuleHandleW(std::ptr::null());
        GetProcAddress(program, c"D3D12SDKVersion".as_ptr().cast()).map(|f| *(f as usize as *const u32))
    };
    let shipped = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|d| d.join("D3D12").join("D3D12Core.dll")));
    let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    if version == Some(620) && shipped.is_some_and(|shipped| same(&shipped, &path)) {
        return 0;
    }
    match module_bytes(&path) {
        Ok(hash) => u64::from_le_bytes(hash[..8].try_into().unwrap_or_default()).max(2),
        Err(_) => 1,
    }
}

/// The bytes of the file at `path`, hashed: a replaced module changes this
/// even when its size and modification time are put back.
fn module_bytes(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hash = blake3::Hasher::new();
    hash.update_reader(&mut file)?;
    Ok(*hash.finalize().as_bytes())
}

/// Whether the variable `key` may change what a pipeline is described as.
pub(super) fn affects_blobs(key: &OsStr) -> bool {
    let key = key.to_string_lossy().to_ascii_uppercase();
    (key.starts_with("PALMLINE_") || key.starts_with("VKD3D_"))
        && !RUNTIME_ONLY.contains(&key.as_str())
        && !INPUT_AND_PLAY_ONLY.contains(&key.as_str())
        && !PICTURE_AND_GAME_SETTINGS.contains(&key.as_str())
        && !PLACES.contains(&key.as_str())
        && !RUNTIME_ONLY_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

/// Those of `vars` that [`affects_blobs`], sorted by name and value.
fn blob_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut env: Vec<_> = vars
        .filter(|(key, _)| affects_blobs(key))
        .map(|(key, value)| (key.as_encoded_bytes().to_vec(), value.as_encoded_bytes().to_vec()))
        .collect();
    env.sort();
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for a test of the manifests' files.
    fn manifest_dir(label: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("palmline-manifests-{label}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The parts of a run with `PALMLINE_SHADER_REPLACE` set to `value`.
    fn parts_with(value: &str) -> Vec<Part> {
        let mut p = parts();
        p.env = blob_env([(OsString::from("PALMLINE_SHADER_REPLACE"), OsString::from(value))].into_iter());
        p.named()
    }

    fn write_manifest(dir: &Path, parts: &[Part], entries: Vec<([u8; 16], [u8; 16])>) -> PathBuf {
        let identity = identity_of(parts);
        let path = identity_path(dir, &identity);
        write_whole(&path, &encode(&identity, parts, entries)).unwrap();
        prune(&path, MAX_MANIFESTS);
        path
    }

    /// Going from one setting a pipeline depends on to another and back
    /// finds the first one's manifest still there, and the second's too.
    #[test]
    fn each_identity_keeps_its_own_manifest() {
        let dir = manifest_dir("round-trip");
        let (a, b) = (parts_with("a"), parts_with("b"));
        assert_ne!(identity_of(&a), identity_of(&b));
        let path_a = write_manifest(&dir, &a, vec![(name(1), name(2))]);
        let path_b = write_manifest(&dir, &b, vec![(name(1), name(3))]);
        assert_ne!(path_a, path_b);
        let found = read_from(&dir, &identity_of(&a), &a);
        assert!(!found.from_old_file);
        assert_eq!(found.others, 1);
        assert_eq!(found.entries.unwrap().get(&name(1)), Some(&name(2)));
        let found = read_from(&dir, &identity_of(&b), &b);
        assert_eq!(found.entries.unwrap().get(&name(1)), Some(&name(3)));
        // No temporary file is left.
        let names: Vec<String> =
            std::fs::read_dir(&dir).unwrap().filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| is_manifest_name(n)), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without a file of its own, an identity reads the old single file if
    /// it is of that identity, and the old file is never written.
    #[test]
    fn the_old_single_file_is_read_until_the_identity_has_its_own() {
        let dir = manifest_dir("old-file");
        let a = parts_with("a");
        let old = encode(&identity_of(&a), &a, vec![(name(4), name(5))]);
        std::fs::write(dir.join(FILE), &old).unwrap();
        let found = read_from(&dir, &identity_of(&a), &a);
        assert!(found.from_old_file);
        assert_eq!(found.entries.unwrap().get(&name(4)), Some(&name(5)));
        // Another identity says what changed against the old file.
        let b = parts_with("b");
        let found = read_from(&dir, &identity_of(&b), &b);
        assert!(found.entries.is_none());
        assert!(found.why_not.contains("PALMLINE_SHADER_REPLACE"), "{}", found.why_not);
        // Its own file, once written, is read before the old one, which stays.
        write_manifest(&dir, &a, vec![(name(4), name(6))]);
        let found = read_from(&dir, &identity_of(&a), &a);
        assert!(!found.from_old_file);
        assert_eq!(found.entries.unwrap().get(&name(4)), Some(&name(6)));
        assert_eq!(std::fs::read(dir.join(FILE)).unwrap(), old);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An identity without a manifest says which parts changed against the
    /// manifest used last, not against an older one.
    #[test]
    fn a_new_identity_is_compared_with_the_manifest_used_last() {
        let dir = manifest_dir("used-last");
        let (a, b, c) = (parts_with("a"), parts_with("b"), parts_with("c"));
        let path_a = write_manifest(&dir, &a, vec![]);
        let mut changed_driver = parts();
        changed_driver.driver = Some(1);
        changed_driver.env = blob_env([(OsString::from("PALMLINE_SHADER_REPLACE"), OsString::from("c"))].into_iter());
        let d = changed_driver.named();
        let path_d = write_manifest(&dir, &d, vec![]);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::OpenOptions::new().write(true).open(&path_a).unwrap().set_modified(old).unwrap();
        // `c` differs from `d` (used last) only in the driver.
        let found = read_from(&dir, &identity_of(&c), &c);
        assert!(found.entries.is_none());
        assert_eq!(found.others, 2);
        assert!(found.why_not.contains("driver") && !found.why_not.contains("PALMLINE_SHADER_REPLACE"), "{}", found.why_not);
        // Reading `a`'s marks it as used now: `b` is then compared with it.
        assert!(read_from(&dir, &identity_of(&a), &a).entries.is_some());
        std::fs::OpenOptions::new().write(true).open(&path_d).unwrap().set_modified(old).unwrap();
        let found = read_from(&dir, &identity_of(&b), &b);
        assert!(found.why_not.contains("PALMLINE_SHADER_REPLACE") && !found.why_not.contains("driver"), "{}", found.why_not);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Past [`MAX_MANIFESTS`] the manifests used longest ago are removed;
    /// this run's own and other files beside them stay.
    #[test]
    fn the_manifests_used_last_are_kept() {
        let dir = manifest_dir("prune");
        std::fs::write(dir.join(FILE), b"old").unwrap();
        std::fs::write(dir.join("0123456789abcdef0123456789abcdef"), b"blob").unwrap();
        let base = std::time::SystemTime::now() - std::time::Duration::from_secs(100_000);
        let mut paths = Vec::new();
        for i in 0..MAX_MANIFESTS + 3 {
            // Written without the pruning of a save: more than are kept.
            let p = parts_with(&i.to_string());
            let path = identity_path(&dir, &identity_of(&p));
            write_whole(&path, &encode(&identity_of(&p), &p, vec![])).unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(base + std::time::Duration::from_secs(i as u64 * 60))
                .unwrap();
            paths.push(path);
        }
        // The oldest one is used again, then a new one is written.
        assert!(read_from(&dir, &identity_of(&parts_with("0")), &parts_with("0")).entries.is_some());
        let newest = write_manifest(&dir, &parts_with("new"), vec![]);
        let kept: Vec<&PathBuf> = paths.iter().filter(|p| p.is_file()).collect();
        assert_eq!(kept.len() + 1, MAX_MANIFESTS);
        assert!(newest.is_file() && paths[0].is_file());
        for gone in &paths[1..5] {
            assert!(!gone.is_file(), "{}", gone.display());
        }
        assert!(dir.join(FILE).is_file());
        assert!(dir.join("0123456789abcdef0123456789abcdef").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_names_are_the_identitys_first_bytes() {
        let identity = [0xAB; IDENTITY];
        let path = identity_path(Path::new("dir"), &identity);
        assert_eq!(path.file_name().unwrap(), "warm-manifest-v2-abababababababab.bin");
        assert!(is_manifest_name("warm-manifest-v2-0123456789abcdef.bin"));
        for name in [FILE, OLD_FILE, "warm-manifest-v2-0123456789ABCDEF.bin", "warm-manifest-v2-0123.bin", "warm-manifest-v2-0123456789abcdef.bin.1.2.tmp"] {
            assert!(!is_manifest_name(name), "{name}");
        }
    }

    fn parts() -> Parts {
        Parts {
            dir: b"C:/cache/pipelines/blobs-windows-v1-x".to_vec(),
            build: Build {
                translator: "t1",
                pipeline: "p1",
                dependencies: "d1",
                rustc: "rustc 1.90.0",
                config: "features=;target=x86_64-pc-windows-msvc;profile=release",
            },
            translation: [2; 32],
            diagnostics: false,
            replacements: [3; 32],
            driver: Some(61664),
            blackwell: false,
            capabilities: [true, true, false],
            native_16bit_ops: Some(true),
            samplers: b"title places",
            modules: [b"d3d12.dll: C:/w/d3d12.dll".to_vec(), b"D3D12Core.dll: not loaded".to_vec()],
            env: vec![(b"PALMLINE_X".to_vec(), b"1".to_vec())],
        }
    }

    #[test]
    fn a_module_is_identified_by_its_bytes() {
        // A replaced module with the same size and time must change this.
        let dir = std::env::temp_dir().join(format!("palmline-module-bytes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("module.dll");
        std::fs::write(&path, b"abcd").unwrap();
        let first = module_bytes(&path).unwrap();
        let before = std::fs::metadata(&path).unwrap();
        std::fs::write(&path, b"abce").unwrap();
        // The point of the test: the bytes change, the size and the time do
        // not, so the old path/size/mtime identity would not see it.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(after.len(), before.len());
        assert_eq!(after.modified().unwrap(), before.modified().unwrap());
        let second = module_bytes(&path).unwrap();
        assert_ne!(first, second);
        std::fs::write(&path, b"abcd").unwrap();
        assert_eq!(first, module_bytes(&path).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_part_changes_the_identity() {
        type Flip = fn(&mut Parts);
        let flips: [(&str, Flip); 22] = [
            ("dir", |p| p.dir.push(b'2')),
            ("translator sources", |p| p.build.translator = "t2"),
            ("pipeline sources", |p| p.build.pipeline = "p2"),
            ("dependencies", |p| p.build.dependencies = "d2"),
            ("compiler", |p| p.build.rustc = "rustc 1.91.0"),
            ("build configuration", |p| p.build.config = "features=diagnostics;target=x86_64-pc-windows-msvc;profile=release"),
            ("mesh shaders", |p| p.capabilities[0] = false),
            ("depth bounds", |p| p.capabilities[1] = false),
            ("translation settings", |p| p.translation[0] ^= 1),
            ("diagnostics", |p| p.diagnostics = true),
            ("replacements", |p| p.replacements[5] ^= 1),
            ("driver version", |p| p.driver = Some(61665)),
            ("driver unknown", |p| p.driver = None),
            ("blackwell", |p| p.blackwell = true),
            ("amd", |p| p.capabilities[2] = true),
            // The static samplers' places: a refused list, or no order kept.
            ("samplers refused", |p| p.samplers = b"this run's places"),
            ("samplers unordered", |p| p.samplers = b"unordered"),
            ("d3d12", |p| p.modules[0].push(b'!')),
            ("d3d12core", |p| p.modules[1] = b"D3D12Core.dll: C:/w/D3D12Core.dll".to_vec()),
            ("env value", |p| p.env[0].1 = b"2".to_vec()),
            ("env added", |p| p.env.push((b"VKD3D_CONFIG".to_vec(), b"fault".to_vec()))),
            // Length prefixes: moving a byte between parts is a change.
            ("env split", |p| p.env[0] = (b"PALMLINE_X1".to_vec(), Vec::new())),
        ];
        let base = parts().identity();
        assert_eq!(base, parts().identity(), "deterministic");
        let mut seen = std::collections::HashSet::from([base]);
        for (name, flip) in flips {
            let mut p = parts();
            flip(&mut p);
            assert!(seen.insert(p.identity()), "{name} did not change the identity");
        }
    }

    /// A start that does not reuse the manifest says which parts changed:
    /// by name, a switch by its variable.
    #[test]
    fn the_parts_that_changed_are_named() {
        let base = parts().named();
        let mut p = parts();
        p.build.pipeline = "p2";
        p.env.push((b"PALMLINE_Y".to_vec(), b"1".to_vec()));
        assert_eq!(changed(&base, &p.named()), ["pipeline sources", "PALMLINE_Y (set)"]);
        let mut q = parts();
        q.env.clear();
        q.driver = Some(1);
        assert_eq!(changed(&base, &q.named()), ["driver", "PALMLINE_X (unset)"]);
        assert_eq!(changed(&base, &base), ["format"]);
        // A rebuild whose listed sources, dependencies, compiler and
        // configuration are the same keeps the identity: the executable's
        // other changes are no part of it.
        let bytes = encode(&parts().identity(), &base, vec![(name(1), name(2))]);
        assert_eq!(decode(&bytes, &identity_of(&base)).and_then(|e| e.get(&name(1)).copied()), Some(name(2)));
    }

    /// This build's own parts come from `build.rs`: digests, a compiler and
    /// a configuration, none of them empty.
    #[test]
    fn this_build_names_its_sources() {
        for digest in [BUILD.translator, BUILD.pipeline, BUILD.dependencies] {
            assert_eq!(digest.len(), 64, "{digest}");
            assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()), "{digest}");
        }
        assert!(BUILD.rustc.contains("rustc"), "{}", BUILD.rustc);
        assert!(BUILD.config.contains(";profile="), "{}", BUILD.config);
        assert_eq!(BUILD.config.contains("diagnostics"), cfg!(feature = "diagnostics"), "{}", BUILD.config);
    }

    #[test]
    fn the_environment_leaves_out_runtime_knobs() {
        let vars = [
            "PALMLINE_PRELOAD", "PALMLINE_PRELOAD_FLUSH_S", "PALMLINE_KEEP_GRAPHICS_PIPELINES", "PALMLINE_KEEP_DRAWN_PIPELINES",
            "PALMLINE_KEEP_COMPUTE",
            "PALMLINE_KEEP_WORLD_LOAD", "PALMLINE_QUAD_PREWARM", "PALMLINE_QUAD_VARIANT_WAIT", "PALMLINE_PIPELINE_BLOBS_MEMORY_MB",
            "PALMLINE_PIPELINE_WAIT_MS", "PALMLINE_PIPELINE_HOLD_PRIORITY", "PALMLINE_RELEASE_SHADER_CODE",
            "PALMLINE_TITLE_COMPILE_LIMIT", "PALMLINE_WORKER_STACK_MB", "PALMLINE_LOG",
            "PALMLINE_LOG_FILE", "PALMLINE_CARD_TIMES", "PALMLINE_WARM_MANIFEST", "palmline_log", "PATH", "PALMLINEX",
            "PALMLINE_SHADER_REPLACE", "VKD3D_CONFIG", "PALMLINE_PRELOADX", "Palmline_Pipeline_Blobs",
        ];
        let env = blob_env(vars.iter().rev().map(|k| (OsString::from(k), OsString::from("v"))));
        let names: Vec<&[u8]> = env.iter().map(|(k, _)| k.as_slice()).collect();
        assert_eq!(names, [&b"PALMLINE_PRELOADX"[..], b"PALMLINE_SHADER_REPLACE", b"Palmline_Pipeline_Blobs", b"VKD3D_CONFIG"]);
    }

    #[test]
    fn changing_tracy_settings_reuses_the_warm_manifest() {
        let base = parts();
        let bytes = encode(&base.identity(), &base.named(), vec![(name(1), name(2))]);
        for (key, value) in [
            ("PALMLINE_TRACY_FINE", "1"),
            ("PALMLINE_TRACY_WAIT", "10"),
            ("PALMLINE_ZONE_TRACE", "1"),
            ("PALMLINE_RELEASE_SHADER_CODE", "0"),
            ("PALMLINE_TITLE_COMPILE_LIMIT", "0"),
        ] {
            let mut recording = base.clone();
            recording.env.extend(blob_env([(OsString::from(key), OsString::from(value))].into_iter()));
            let entries = decode(&bytes, &recording.identity())
                .unwrap_or_else(|| panic!("{key} invalidated the manifest"));
            assert_eq!(entries.get(&name(1)), Some(&name(2)));
        }
    }

    /// The launchers' input mapping and button prompts (and the mouse, pad
    /// and driving knobs, and the play switches of the menus) are read only
    /// outside the pipelines, so switching launcher or controller keeps the
    /// warm manifest, where it used to throw it away and describe every
    /// drawn pipeline again. (After larpcity/larp ec83def, #5890.)
    #[test]
    fn input_mapping_and_prompts_keep_the_warm_manifest() {
        let base = parts();
        let bytes = encode(&base.identity(), &base.named(), vec![(name(1), name(2))]);
        for (key, value) in [
            ("PALMLINE_CONTROLS", "mnk"),
            ("PALMLINE_CONTROLS", "pad"),
            ("PALMLINE_PROMPTS", "keys"),
            ("PALMLINE_PROMPTS", "xbox"),
            ("PALMLINE_PROMPTS", "playstation"),
            ("PALMLINE_MOUSE_CAMERA", "direct"),
            ("PALMLINE_KEYBOARD_DRIVING", "1"),
            ("PALMLINE_VEHICLE_AUTO_CENTER", "0"),
            ("PALMLINE_DS_TRIGGERS", "0"),
            ("PALMLINE_MOUSE_SENS", "1.5"),
            ("PALMLINE_FPS_MODE", "less"),
            ("PALMLINE_MENU_LOOK", "launcher"),
            ("PALMLINE_MP_NAME", "someone"),
            ("PALMLINE_MP", "1"),
            ("PALMLINE_MP_UPNP", "0"),
            ("PALMLINE_DSP_REVERB", "0"),
            ("PALMLINE_RADIO", "1"),
            ("PALMLINE_RADIO_VOLUME", "0.5"),
            ("PALMLINE_SKIP_INTRO", "1"),
            ("PALMLINE_NO_MODS", "1"),
        ] {
            let mut recording = base.clone();
            recording.env.extend(blob_env([(OsString::from(key), OsString::from(value))].into_iter()));
            let entries = decode(&bytes, &recording.identity())
                .unwrap_or_else(|| panic!("{key}={value} invalidated the manifest"));
            assert_eq!(entries.get(&name(1)), Some(&name(2)));
        }
        // A description input still changes the identity.
        let mut changed = base.clone();
        changed.env.extend(blob_env(
            [("PALMLINE_SHADER_REPLACE", "1")].into_iter().map(|(k, v)| (OsString::from(k), OsString::from(v))),
        ));
        assert!(decode(&bytes, &changed.identity()).is_none());
    }

    /// The settings menu's start options (the values `palmline run` sets
    /// from the menu's file) change only the overlay, the presenter's window
    /// and input, so changing one in the menu keeps the warm manifest at the
    /// next start. A description input still changes the identity.
    #[test]
    fn settings_menu_start_options_keep_the_warm_manifest() {
        let base = parts();
        let bytes = encode(&base.identity(), &base.named(), vec![(name(1), name(2))]);
        for (key, value) in [
            ("PALMLINE_PERF_OVERLAY", "0"),
            ("PALMLINE_PANEL_SCALE", "150"),
            ("PALMLINE_PANEL_CORNER", "bottom-right"),
            ("PALMLINE_PANEL_OPACITY", "0"),
            ("PALMLINE_PANEL_COLOR", "navy"),
            ("PALMLINE_PANEL_SMALL_DETAIL", "0"),
            ("PALMLINE_NO_ADVISOR", "1"),
            ("PALMLINE_STRETCH", "1"),
            ("PALMLINE_DISPLAY_MODE", "borderless"),
            ("PALMLINE_DS_TRIGGERS", "0"),
            ("PALMLINE_DS_TRIGGER_STRENGTH", "weak"),
            ("PALMLINE_DS_LIGHTBAR", "red"),
            ("PALMLINE_DS_HAPTICS", "0"),
            ("PALMLINE_HAPTICS_GAIN_DB", "10"),
        ] {
            let mut recording = base.clone();
            recording.env.extend(blob_env([(OsString::from(key), OsString::from(value))].into_iter()));
            assert_eq!(recording.identity(), base.identity(), "{key}={value} changed the identity");
            let entries = decode(&bytes, &recording.identity())
                .unwrap_or_else(|| panic!("{key}={value} invalidated the manifest"));
            assert_eq!(entries.get(&name(1)), Some(&name(2)));
        }
        let mut changed = base.clone();
        changed.env.extend(blob_env(
            [("PALMLINE_SHADER_REPLACE", "1")].into_iter().map(|(k, v)| (OsString::from(k), OsString::from(v))),
        ));
        assert!(decode(&bytes, &changed.identity()).is_none());
    }

    /// The stall, stack-dump and watchdog switches only change what a run
    /// reports or whether the title's watchdog may end it, so turning one on
    /// for a diagnostic run keeps the normal run's manifest, and the other
    /// way round. A description input still changes the identity.
    #[test]
    fn diagnostic_switches_keep_the_warm_manifest() {
        let with = |extra: Option<(&str, &str)>| {
            let mut p = parts();
            let vars = [("PALMLINE_SHADER_REPLACE", "1")].into_iter().chain(extra);
            p.env = blob_env(vars.map(|(k, v)| (OsString::from(k), OsString::from(v))));
            p.identity()
        };
        let base = with(None);
        for (key, value) in [
            ("PALMLINE_STALL_S", "20"),
            ("PALMLINE_STALL_S", "0"),
            ("PALMLINE_STACKS", "10,60"),
            ("PALMLINE_STACKS_AT_KILL", "1"),
            ("PALMLINE_TITLE_WATCHDOG", "0"),
            ("PALMLINE_D3D12_DRED", "1"),
            ("PALMLINE_D3D12_DRED", "hw"),
            ("PALMLINE_GPU_TIMING", "1"),
            ("PALMLINE_CARD_WAIT_BOUND_S", "0"),
            ("PALMLINE_CARD_WAIT_BOUND_S", "60"),
            ("PALMLINE_FG_MIDFRAME", "1"),
            ("PALMLINE_FG_MIDFRAME", "0"),
            ("PALMLINE_KEPT_MIPS_MB", "512"),
            ("PALMLINE_KEPT_MIPS_MB", "0"),
            ("PALMLINE_HOLD_STUCK_S", "0"),
            ("PALMLINE_AMD_SRGB_CASTS", "0"),
            ("PALMLINE_ALIAS_SHARE", "0"),
            ("PALMLINE_ALIAS_SHARE", "1"),
            ("PALMLINE_EVEN_PACING", "1"),
            ("PALMLINE_SMOOTH_CLOCK", "1"),
            ("PALMLINE_SWAP_BUFFERS", "3"),
            ("PALMLINE_FSR_VERSION", "3.1.4"),
            ("PALMLINE_SUBRENDER_WORKERS", "2"),
            ("PALMLINE_GPS_LINE", "0"),
            ("PALMLINE_DOF_CUSTOM", "1"),
            ("PALMLINE_DOF_DISTANCE", "auto"),
            ("PALMLINE_DOF_STRENGTH", "8"),
            ("PALMLINE_DOF_ROUGHNESS", "70%"),
            ("PALMLINE_PANEL_SCALE", "1.5"),
            ("PALMLINE_DSTORAGE_WORKERS", "4"),
            ("PALMLINE_FAST_HEAP_TABLES", "0"),
            ("PALMLINE_OPT_VIEW_MIRROR", "0"),
            ("PALMLINE_FG_BACKEND", "streamline"),
            ("PALMLINE_REFLEX_SLEEP", "0"),
            ("PALMLINE_HDR", "1"),
            ("PALMLINE_CONSOLE", "series-s"),
        ] {
            assert_eq!(with(Some((key, value))), base, "{key}={value} changed the identity");
        }
        assert_eq!(with(Some(("PALMLINE_RESOLUTION", "3840x2160"))), base);
        assert_eq!(with(Some(("PALMLINE_FRAME_RATE", "60"))), base);
        assert_ne!(with(Some(("PALMLINE_SHADER_OPT", "0"))), base);
    }

    /// The water disturbers' order switch hooks title CPU code only, so its
    /// off, on and probe runs share one warm manifest and can be compared. A
    /// description input still changes the identity.
    #[test]
    fn water_order_switch_keeps_the_warm_manifest() {
        let with = |extra: Option<(&str, &str)>| {
            let mut p = parts();
            let vars = [("PALMLINE_SHADER_REPLACE", "1")].into_iter().chain(extra);
            p.env = blob_env(vars.map(|(k, v)| (OsString::from(k), OsString::from(v))));
            p.identity()
        };
        let base = with(None);
        for value in ["1", "0", "probe"] {
            assert_eq!(with(Some(("PALMLINE_WATER_DISTURBER_ORDER", value))), base, "PALMLINE_WATER_DISTURBER_ORDER={value}");
        }
        assert_ne!(with(Some(("PALMLINE_SHADER_OPT", "0"))), base);
    }

    #[test]
    fn card_split_keeps_the_warm_manifest() {
        let identity = |key: &str, value: &str| {
            let mut p = parts();
            p.env = blob_env(std::iter::once((OsString::from(key), OsString::from(value))));
            p.identity()
        };
        let mut base = parts();
        base.env.clear();
        for value in ["0", "1"] {
            assert_eq!(identity("PALMLINE_CARD_SPLIT", value), base.identity());
        }
        assert_ne!(identity("PALMLINE_CARD_SPLIT_EXTRA", "1"), base.identity());
    }

    /// Enabling or disabling the opt-in subrender scheduler keeps the warm
    /// manifest: recording queue order and phase splits name no blob.
    #[test]
    fn rea_sched_switch_keeps_the_warm_manifest() {
        let with = |extra: Option<(&str, &str)>| {
            let mut p = parts();
            let vars = [("PALMLINE_SHADER_REPLACE", "1")].into_iter().chain(extra);
            p.env = blob_env(vars.map(|(k, v)| (OsString::from(k), OsString::from(v))));
            p.identity()
        };
        let base = with(None);
        for value in ["1", "0"] {
            assert_eq!(with(Some(("PALMLINE_REA_SCHED", value))), base, "PALMLINE_REA_SCHED={value} changed the identity");
        }
        assert_ne!(with(Some(("PALMLINE_REA_SCHED_2", "1"))), base);
    }

    /// No runtime knob, by name or prefix, leaves out of the identity a
    /// variable a blob's name follows from: the translator's switches, the
    /// shader replacements, or the blobs' own switch.
    #[test]
    fn runtime_knobs_never_name_a_description_input() {
        let inputs = palmline_shader::SWITCHES.iter().copied().chain(["PALMLINE_SHADER_REPLACE", "PALMLINE_PIPELINE_BLOBS", "PALMLINE_RT_WALK_REPLACE"]);
        for input in inputs {
            assert!(affects_blobs(OsStr::new(input)), "{input} is left out of the identity");
            assert!(!RUNTIME_ONLY.contains(&input), "{input} is listed as runtime-only");
            assert!(!INPUT_AND_PLAY_ONLY.contains(&input), "{input} is listed as input or play only");
            assert!(!PICTURE_AND_GAME_SETTINGS.contains(&input), "{input} is listed as a picture or game setting");
        }
        for knob in RUNTIME_ONLY.iter().chain(INPUT_AND_PLAY_ONLY).chain(PICTURE_AND_GAME_SETTINGS) {
            assert!(!affects_blobs(OsStr::new(knob)), "{knob}");
        }
        // What is new at each launcher start never starts a new manifest.
        for each_start in ["PALMLINE_SOCIAL_KEY", "PALMLINE_SOCIAL_PIPE", "PALMLINE_SOCIAL_ADDR", "PALMLINE_MP_TICKET"] {
            assert!(!affects_blobs(OsStr::new(each_start)), "{each_start}");
        }
    }

    /// The picture's and the game's settings are read neither by the
    /// translator nor where a pipeline is described or made
    /// (`crate::pipeline`); one that is, now or later, fails here.
    #[test]
    fn picture_and_game_settings_are_read_nowhere_a_pipeline_is_described() {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let gpu = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = vec![gpu.join("src/pipeline.rs")];
        walk(&gpu.join("src/pipeline"), &mut files);
        walk(&gpu.join("../palmline-shader/src"), &mut files);
        let mut found = Vec::new();
        for path in files.iter().filter(|p| !p.ends_with("pipeline/manifest.rs")) {
            let text = std::fs::read_to_string(path).unwrap();
            for name in PICTURE_AND_GAME_SETTINGS {
                if text.contains(&format!("\"{name}\"")) {
                    found.push(format!("{name} in {}", path.display()));
                }
            }
        }
        assert!(found.is_empty(), "read where a pipeline is described: {found:?}");
    }

    /// The input, play, audio and radio switches (and the prefixes read
    /// elsewhere) are left out of the identity because nothing that makes a
    /// pipeline reads them: none is named in this crate's sources or the
    /// translator's. A switch of these lists that one of them reads, now or
    /// later, fails here and belongs in the identity or in [`RUNTIME_ONLY`]
    /// with the reason it changes no description.
    #[test]
    fn input_and_play_switches_are_read_nowhere_a_pipeline_is_made() {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let gpu = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        walk(&gpu.join("src"), &mut files);
        walk(&gpu.join("../palmline-shader/src"), &mut files);
        let mut found = Vec::new();
        for path in files.iter().filter(|p| !p.ends_with("pipeline/manifest.rs")) {
            let text = std::fs::read_to_string(path).unwrap();
            for name in INPUT_AND_PLAY_ONLY {
                if text.contains(&format!("\"{name}\"")) {
                    found.push(format!("{name} in {}", path.display()));
                }
            }
            for prefix in PREFIXES_READ_ELSEWHERE {
                if text.contains(&format!("\"{prefix}")) {
                    found.push(format!("{prefix}* in {}", path.display()));
                }
            }
        }
        assert!(found.is_empty(), "read where a pipeline is made: {found:?}");
        for prefix in PREFIXES_READ_ELSEWHERE {
            assert!(RUNTIME_ONLY_PREFIXES.contains(prefix), "{prefix}");
        }
    }

    fn name(n: u8) -> [u8; 16] {
        [n; 16]
    }

    #[test]
    fn the_file_round_trips_and_reads_safely() {
        let identity = [7u8; IDENTITY];
        let entries = vec![(name(1), name(2)), (name(3), name(4)), (name(5), name(6))];
        let named = parts().named();
        let bytes = encode(&identity, &named, entries.clone());
        let head = MAGIC.len() + IDENTITY + 2 + named.iter().map(|(n, _)| 1 + n.len() + 32).sum::<usize>();
        assert_eq!(bytes.len(), head + 3 * RECORD);
        assert_eq!(stored_parts(&bytes), Some(named.clone()));
        let expected: Entries = entries.iter().copied().collect();
        assert_eq!(decode(&bytes, &identity), Some(expected.clone()));
        // Sorted: one content is one file.
        assert_eq!(bytes, encode(&identity, &named, entries.iter().rev().copied().collect()));

        // A torn last record is left out.
        let mut torn = bytes.clone();
        torn.extend_from_slice(&[9; RECORD - 1]);
        assert_eq!(decode(&torn, &identity), Some(expected.clone()));

        // Another build's, another format's, or no manifest at all.
        assert_eq!(decode(&bytes, &[8u8; IDENTITY]), None);
        let mut magic = bytes.clone();
        magic[0] ^= 1;
        assert_eq!(decode(&magic, &identity), None);
        assert_eq!(decode(&bytes[..head - 1], &identity), None);
        assert_eq!(decode(&bytes[..head], &identity), Some(Entries::new()));
        // The file of the builds before: another format, not read.
        let mut old = b"VICMAN01".to_vec();
        old.extend_from_slice(&identity);
        old.extend_from_slice(&[1; RECORD]);
        assert_eq!(decode(&old, &identity), None);
        assert_eq!(stored_parts(&old), None);

        // Of two records of one key, the later wins.
        let mut twice = bytes.clone();
        twice.extend_from_slice(&name(3));
        twice.extend_from_slice(&name(9));
        assert_eq!(decode(&twice, &identity).unwrap().get(&name(3)), Some(&name(9)));

        // Written whole and read back.
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("palmline-manifest-test-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        write_whole(&path, &bytes).unwrap();
        write_whole(&path, &twice).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), twice);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_32_hex_digit_keys_and_names_are_kept() {
        let key = "0123456789abcdef0123456789abcdef";
        let name = "fedcba9876543210fedcba9876543210";
        assert_eq!(hex16(key).map(|b| to_hex(&b)).as_deref(), Some(key));
        let mut entries = Entries::new();
        assert!(note_into(&mut entries, key, name));
        assert!(!note_into(&mut entries, key, name), "the same entry is no change");
        for bad in [
            "",
            "abc",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcdeg",
            "0123456789abcdef0123456789abcdé",
        ] {
            assert_eq!(hex16(bad), None, "{bad:?}");
            assert!(!note_into(&mut entries, bad, name));
            assert!(!note_into(&mut entries, key, bad));
        }
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.get(&hex16(key).unwrap()).map(to_hex).as_deref(), Some(name));
    }

    /// A name with this run's own static sampler places (`super::samplers`)
    /// is never kept: the next run would find this run's blob on disk under
    /// it and pass over a pipeline whose name by then is another.
    #[test]
    fn a_name_of_this_runs_own_is_never_kept_and_drops_the_entry() {
        let key = "0123456789abcdef0123456789abcdef";
        let name = "fedcba9876543210fedcba9876543210";
        let later = "00112233445566778899aabbccddeeff";
        let mut entries = Entries::new();
        assert!(!described_into(&mut entries, key, Some(name), true), "nothing to drop");
        assert!(entries.is_empty());
        assert!(described_into(&mut entries, key, Some(name), false));
        assert!(!described_into(&mut entries, key, None, false), "no name leaves the entry");
        assert_eq!(entries.get(&hex16(key).unwrap()).map(to_hex).as_deref(), Some(name));
        // Described again under this run's own name: the older entry goes.
        assert!(described_into(&mut entries, key, Some(later), true));
        assert!(entries.is_empty());
        assert!(!described_into(&mut entries, key, None, true));
        assert!(!described_into(&mut entries, "not a key", Some(name), true));
    }

    #[test]
    fn the_decision_passes_over_only_a_listed_blob_only_pipeline_on_disk() {
        for mode in [Mode::Off, Mode::On, Mode::Verify] {
            for warming in [false, true] {
                for listed in [false, true] {
                    for on_disk in [false, true] {
                        let expected = match (mode, warming && listed && on_disk) {
                            (Mode::On, true) => Warm::Skip,
                            (Mode::Verify, true) => Warm::Verify,
                            _ => Warm::Normal,
                        };
                        assert_eq!(
                            warm_decision(mode, warming, listed, on_disk),
                            expected,
                            "{mode:?} warming={warming} listed={listed} on_disk={on_disk}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_switch_reads_off_verify_and_on() {
        let mode = |value: Option<&str>| parse_mode(value.map(OsStr::new));
        for off in ["0", "off", "OFF", " false ", "no", "No", "0\r"] {
            assert_eq!(mode(Some(off)), Mode::Off, "{off:?}");
        }
        assert_eq!(mode(Some("verify")), Mode::Verify);
        assert_eq!(mode(Some(" Verify")), Mode::Verify);
        for on in [None, Some("1"), Some(""), Some(" "), Some("on"), Some("TRUE"), Some("yes")] {
            assert_eq!(mode(on), Mode::On, "{on:?}");
        }
        // Not one of the words: warned of, and on.
        for bogus in ["2", "disabled", "verify-all", "\"0\""] {
            assert_eq!(mode(Some(bogus)), Mode::On, "{bogus:?}");
        }
    }
}
