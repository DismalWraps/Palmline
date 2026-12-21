//! Hooks in the title's own code, placed before it runs: the table for
//! the build is `palmline_game::hooks`, the detours are the loader's, and
//! what a hook learns goes to the graphics side.
//!
//! This file holds the constant uploads' patch; the hooks are in parts by
//! what they serve:
//!
//! - [`audio`]: the audio mix, spatial audio and the phone's speech lines
//! - [`interface`]: the UI pool for the output's size, the settings' copy,
//!   ultrawide output
//! - memory: [`heaps`] (the write-combined heap, the alias pool, the range
//!   allocator, ray-tracing structure memory), [`record_set`] (the record
//!   sets' overflow guard), [`record_pool`] (the draw records' pool four
//!   times its size), [`pager`] (the streaming pager replaced),
//!   [`wcheap`] (the write-combined heap's write windows)
//! - the frame: [`phases`] (render phases, the in-game tick, Reflex, the
//!   frame wait), [`tables`] (global and transient descriptor tables, the
//!   view pool's frees), [`upscaler`] (the upscaler pick, the camera, render
//!   sizes), [`mod_tick`] (the mod host's first calls after the in-game
//!   tick, a developer switch), [`menu_pause`] (F1 pauses the game by its
//!   time scale, after the in-game tick), [`fence_wait`] (the title's
//!   fence spin waits on the fence's address instead, #4477),
//!   [`queue_put`] (the title's queue puts take turns behind a lock)
//! - the world: [`world`] (streamed textures' bands, settings, rain, LOD,
//!   first person), [`streaming`] (mip streaming's decisions, video planes)
//! - the picture: [`dof`] (the depth of field, switched while the title runs)
//! - the title's own limits: [`scene_queue`] (the scene queue moved out of
//!   `.data` with room behind it), [`constant_heap`] (an overflow for the
//!   shader constants' heap when it is full)
//! - the title's own faults: [`title_guards`] (a pool scan's null bounds,
//!   a load phase's racing workers, a watchdog's break, an object already
//!   gone at the world's teardown, a ground check with no contacts list,
//!   a job whose object was destroyed while queued)
//! - the streets: [`population`] (fewer people and cars, switched while the
//!   title runs)

mod audio;
mod constant_heap;
mod dof;
mod fence_wait;
mod files;
mod heaps;
mod interface;
mod menu_pause;
mod mod_tick;
mod pager;
mod phases;
mod population;
mod queue_put;
mod record_pool;
mod record_set;
mod scene_queue;
mod streaming;
mod tables;
mod title_fixes;
mod title_guards;
mod upscaler;
mod wcheap;
mod world;

// What the rest of the crate takes from here (`crate::hooks::...`).
pub use audio::{audio_mix_unlock, spatial_audio_init};
pub use constant_heap::constant_heap;
#[cfg(feature = "diagnostics")]
pub use audio::speech;
pub use dof::depth_of_field;
pub use fence_wait::fence_wait;
pub use files::file_log;
pub use heaps::{bvh_memory, capacities, range_allocator};
pub use interface::{ui_pool_for_resolution, ultrawide_output};
pub use menu_pause::menu_pause;
pub use mod_tick::{catalog_proven, mod_tick, verified as verified_commands};
pub(crate) use interface::{RETAIL_BUILD, ui_pool_bytes_for_layout};
pub(crate) use phases::ingame_tick_hooked;
pub use pager::{stream_pager, streamed_final};
pub use phases::{frame_wait, phase_queue_wait, reflex, render_phases, render_phases_create};
pub use population::population;
pub use queue_put::queue_put;
pub use record_pool::record_pool;
pub use record_set::record_set_guard;
pub use scene_queue::scene_queue;
pub use streaming::video_planes;
#[cfg(feature = "diagnostics")]
pub use streaming::mip_counts;
pub use tables::{descriptor_tables, global_tables, view_pool_free};
pub use title_fixes::{fast_turns, full_pool, leaving, model_info};
pub use title_guards::{
    child_guard, frame_batch_take, frame_flip, frame_pool_wait, fw_pool_worker, ground_check, pool_bounds, stale_jobs, stall_break,
    worker_pools, world_unload,
};
pub use upscaler::{camera_source, frame_reset_for_hud, own_upscaler_sizes, upscaler_mode, upscaler_mode_pick_only};
pub(crate) use upscaler::title_tls_block;
pub use wcheap::wcheap_final;
pub(crate) use wcheap::{lock_at, resource_at};
pub use world::{first_person, lod_scale, rain_height_range, rt_ultra, settings, stream_band_choice};

/// Patches the title's constant buffer uploads in the image at `base` to
/// allocate on 256 bytes of the transient pool, if it is a build we have
/// them for (`palmline_game::hooks::Hooks::constant_alignments`): a table's
/// constant view in the fed graphics heap is then on 256 bytes of its card
/// buffer, and bound where it is with no copy where no heap view reads it
/// (`palmline_gpu`'s `draw::table_constants`). Without them such a view is
/// copied into the list's scratch memory there, as any view off 256 bytes
/// is. Call before the title runs.
pub fn constant_uploads(blake3_hex: &str, base: usize) {
    let Some(hooks) = palmline_game::hooks::hooks(blake3_hex).filter(|h| !h.constant_alignments.is_empty()) else {
        tracing::warn!("hook: none for this build (constant buffer uploads): tables' constant views are copied");
        return;
    };
    let placed = hooks
        .constant_alignments
        .iter()
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet; `mov r8d, 10h` becomes
        // `mov r8d, 100h`.
        .filter(|&&rva| match unsafe {
            palmline_loader::patch(base + rva, &[0x41, 0xB8, 0x10, 0, 0, 0], &[0x41, 0xB8, 0, 1, 0, 0])
        } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("hook: constant alignment at title+{rva:#x} not patched: {e}");
                false
            }
        })
        .count();
    tracing::debug!(
        "hook: {placed} of {} constant buffer uploads allocate on 256 bytes of the transient pool (bound in place)",
        hooks.constant_alignments.len()
    );
}
