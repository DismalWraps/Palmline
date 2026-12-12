//! A frame's inputs for Intel's frame generation (`crate::xefg`).
//!
//! From BeanStalknJimmy's LarpCity-1.3.1-AMD-XeSS (f8d9dad, GPL-3.0).

use std::sync::atomic::Ordering::Relaxed;

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_STATES, ID3D12Resource};

use super::asking::held;
use super::camera::{View, single};
use super::inputs::SUBMITTED;
use super::{INPUT_REST, TITLE_FRAMES};

/// What Intel's frame generation takes of the frame the title presents
/// next, once: our copies of its depth and motion vectors and how to read
/// them, and the camera (world-to-view, view-to-clip, row vectors,
/// row-major) where the title's record is the dispatch's camera.
pub(crate) struct XefgInputs {
    pub(crate) depth: ID3D12Resource,
    pub(crate) vectors: ID3D12Resource,
    pub(crate) render: [u32; 2],
    pub(crate) vectors_size: [u32; 2],
    /// Width and height of the two copies.
    pub(crate) depth_extent: (u64, u32),
    pub(crate) vectors_extent: (u64, u32),
    pub(crate) vectors_scale: [f32; 2],
    pub(crate) jitter: [f32; 2],
    pub(crate) reset: bool,
    pub(crate) depth_inverted: bool,
    pub(crate) vectors_jittered: bool,
    pub(crate) vectors_at_output: bool,
    pub(crate) camera: Option<([[f32; 4]; 4], [[f32; 4]; 4])>,
    /// The share of the copies a list that reads them holds until it ran.
    pub(crate) keep: Box<dyn std::any::Any + Send>,
}

/// The inputs of the last dispatch submitted, taken (each frame's once).
/// Our copies rest in [`XEFG_INPUT_STATE`] between lists.
pub(crate) fn take_for_xefg() -> Option<XefgInputs> {
    let i = held(&SUBMITTED).take()?;
    if !i.jitter.iter().chain(&i.vectors_scale).all(|v| v.is_finite()) {
        return None;
    }
    let camera = i.camera.as_ref().and_then(|c| View::of(c, &i)).map(|v| (single(&v.from_world), single(&v.to_clip)));
    TITLE_FRAMES.fetch_add(1, Relaxed);
    let [(dw, dh, _), (vw, vh, _)] = i.copies.made_for;
    Some(XefgInputs {
        depth: i.copies.depth.clone(),
        vectors: i.copies.vectors.clone(),
        render: i.render,
        vectors_size: i.vectors_size,
        depth_extent: (dw, dh),
        vectors_extent: (vw, vh),
        vectors_scale: i.vectors_scale,
        jitter: i.jitter,
        reset: i.reset,
        depth_inverted: i.depth_inverted,
        vectors_jittered: i.vectors_jittered,
        vectors_at_output: i.vectors_at_output,
        camera,
        keep: Box::new(i.copies.clone()),
    })
}

/// The state our input copies rest in between lists.
pub(crate) const XEFG_INPUT_STATE: D3D12_RESOURCE_STATES = INPUT_REST;
