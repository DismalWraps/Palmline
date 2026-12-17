//! Heaps, committed and placed resources, and resource sizes.
//!
//! Heaps and resources are host memory and a resource's GPU address is its
//! CPU address, as on the console; textures also get a host copy, and
//! buffers a host copy when a draw reads them (`shadow`).
//!
//! This file holds the descriptions and the resource object every part
//! shares; the parts:
//!
//! - sizes and formats: [`formats`] (elements, layouts, host formats),
//!   [`footprints`] (where subresources go, resources placed one after
//!   another), [`desc1`] (the newer description and its placement)
//! - memory and objects: [`memory`] (host memory standing in for GPU
//!   memory, heaps), [`creation`] (committed resources and those at an
//!   address), [`at_address`] (texture objects by their memory's address),
//!   [`methods`] (the objects' methods and function tables)
//! - textures' host sides: [`hosted`] (made at first use), [`host_texture`]
//!   (the host copy and its state), [`twins`] (colour twins of depth
//!   textures written as unordered access), [`placed`] (textures the title
//!   places in its memory), [`census`] (the memory lines)

#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::object::{Iid, Object, This, guid};

mod at_address;
mod census;
mod creation;
mod desc1;
mod footprints;
mod formats;
mod host_texture;
mod hosted;
mod memory;
mod methods;
mod placed;
mod twins;

// What the rest of the crate takes from here (`crate::resource::...`).
pub(crate) use placed::written_is;
pub(crate) use formats::{depth16_as_32, depth_format, depth_view_cast_for};
pub(crate) use at_address::{AtAddress, ObjectAt, object_at, textures_at};
#[cfg(feature = "diagnostics")]
pub(crate) use at_address::describe_at;
#[cfg(feature = "diagnostics")]
pub(crate) use census::{Census, KINDS, SIZES, census};
pub(crate) use creation::{
    buffer_bytes, create_at_address, create_committed, create_committed3, texture_memory,
};
pub(crate) use desc1::allocation_info2;
pub(crate) use footprints::{PlacedFootprint, allocation_info, copyable_footprints};
pub(crate) use formats::{
    DEPTH_FORMATS, SRGB, default_target_view_words, element, family, pc_format, stands_in, target_format,
    texture_layout, view_format,
};
pub(crate) use host_texture::{HostTexture, subresources_named};
#[cfg(test)]
pub(crate) use creation::copyback_tests;
#[cfg(feature = "diagnostics")]
pub(crate) use host_texture::HOST_TEXTURES;
pub(crate) use hosted::{
    Creation, HeldTexture, addressed, held_texture, creation, evented, follow_locks, host_copy, host_copy_made,
    host_copy_stated, host_resource, host_side, host_waits, host_wrote, lock_excluded,
    note_host_written, placed_textures, shape, title_fills,
};
#[cfg(feature = "diagnostics")]
pub(crate) use hosted::{COPIES_MADE, host_copy_fed, host_made};
pub use memory::use_allocator;
pub(crate) use memory::{Memory, create_heap};
pub(crate) use methods::custom_heap_properties;
pub(crate) use placed::{
    Left, alias_of, cast_at, create_placed, first_mip, made_for_views, placed_bytes,
    placed_bytes_from, placed_desc_from, placed_desc_key, placed_host_desc, placed_host_texture,
    placed_layout, texture_at,
};
#[cfg(feature = "diagnostics")]
pub(crate) use placed::placed_filler_twins;
pub(crate) use twins::{
    DEPTH_UNORDERED, PLANES, TWINS, Twin, depth_and_unordered, twin_plane_resource, twin_resource,
};

// What this file uses of its parts itself.
use hosted::Hosted;
use memory::{Heap, heap_release};
use methods::RESOURCE_FUNCTIONS;

/// The interfaces every device child also answers for.
pub(crate) const PAGEABLE_IIDS: [Iid; 3] = [
    guid(
        0x63ee58fb,
        0x1268,
        0x4835,
        [0x86, 0xda, 0xf0, 0x08, 0xce, 0x62, 0xf0, 0xd6],
    ),
    guid(
        0x905db94b,
        0xa00c,
        0x4140,
        [0x9d, 0xf5, 0x2b, 0x64, 0xca, 0x9e, 0xa3, 0x57],
    ),
    guid(
        0xc4fec28f,
        0x7966,
        0x4e95,
        [0x9f, 0x94, 0xf4, 0x31, 0xcb, 0x56, 0xc3, 0xb8],
    ),
];
const HEAP_IIDS: [Iid; 4] = [
    guid(
        0x6b3b2502,
        0x6e51,
        0x45b3,
        [0x90, 0xee, 0x98, 0x84, 0x26, 0x5e, 0x8d, 0xf3],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];
const RESOURCE_IIDS: [Iid; 4] = [
    guid(
        0x696442be,
        0xa72e,
        0x4059,
        [0xbc, 0x79, 0x5b, 0x5c, 0x98, 0x04, 0x0f, 0xad],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

const KIB_64: u64 = 64 << 10;
const MIB_4: u64 = 4 << 20;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeapProperties {
    kind: u32,
    cpu_pages: u32,
    pool: u32,
    creation_nodes: u32,
    visible_nodes: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeapDesc {
    size: u64,
    properties: HeapProperties,
    alignment: u64,
    flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct ResourceDesc {
    dimension: u32,
    alignment: u64,
    width: u64,
    height: u32,
    depth_or_array_size: u16,
    mip_levels: u16,
    format: u32,
    sample_count: u32,
    sample_quality: u32,
    layout: u32,
    flags: u32,
}

impl ResourceDesc {
    /// Diagnostics: width, height, depth or slices, levels and format.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn brief(&self) -> (u64, u32, u32, u32, u32) {
        (self.width, self.height, u32::from(self.depth_or_array_size), u32::from(self.mip_levels), self.format)
    }

    /// Diagnostics: [`ResourceDesc::brief`] of a description as words.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn brief_of(desc: &[u32; 14]) -> (u64, u32, u32, u32, u32) {
        // SAFETY: 56 bytes in the description's layout.
        unsafe { desc.as_ptr().cast::<ResourceDesc>().read_unaligned() }.brief()
    }

    /// The bind flags (target 0x1, depth 0x2, unordered access 0x4).
    pub(crate) fn flags(&self) -> u32 {
        self.flags
    }

    pub(crate) fn samples(&self) -> u32 {
        self.sample_count
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AllocationInfo {
    size: u64,
    alignment: u64,
}

const _: () = assert!(size_of::<HeapProperties>() == 20);
const _: () = assert!(size_of::<HeapDesc>() == 48);
const _: () = assert!(size_of::<ResourceDesc>() == 56);

const BUFFER: u32 = 1;
const TEXTURE_3D: u32 = 4;

/// A resource's memory: its own, or a range of a heap it holds a reference
/// to.
enum Backing {
    Committed(Memory),
    Placed {
        heap: This,
        offset: u64,
    },
    /// Memory the title mapped itself, at this address.
    Address(*mut u8),
    /// No memory: an object at a loaded handle (`crate::mips`), whose
    /// texture is the handle's ([`create_at_address`]). The handle stands
    /// where an address would be.
    Handle(u64),
}

impl Drop for Backing {
    fn drop(&mut self) {
        if let Backing::Placed { heap, .. } = *self {
            heap_release(heap);
        }
    }
}

#[repr(C)]
struct Resource {
    object: Object,
    desc: ResourceDesc,
    heap: HeapProperties,
    heap_flags: u32,
    backing: Backing,
    /// Textures also live on the host GPU (decision 0007); buffers do not
    /// yet. With, for a depth texture the title also writes as unordered
    /// access, the colour texture shaders write instead ([`Twin`]).
    host: Hosted,
}

/// Whether `this` is one of our resources (a pointer the title hands back).
pub(crate) fn is_resource(this: This) -> bool {
    // SAFETY: the caller's pointer is an object of ours or null.
    !this.is_null() && unsafe { (*this).table() } == RESOURCE_FUNCTIONS.0.as_ptr()
}

/// Whether `at` can be a runtime object at all: a user-mode address (below
/// the 47-bit line) on an 8-byte boundary. Free to check: it reads nothing.
fn plausible_object(at: usize) -> bool {
    at >> 47 == 0 && at.is_multiple_of(align_of::<usize>())
}

impl Resource {
    fn data(&self) -> *mut u8 {
        match self.backing {
            Backing::Committed(ref memory) => memory.ptr.as_ptr(),
            // SAFETY: placement checked the range lies inside the heap.
            Backing::Placed { heap, offset } => unsafe {
                (*heap.cast::<Heap>())
                    .memory
                    .ptr
                    .as_ptr()
                    .add(offset as usize)
            },
            Backing::Address(at) => at,
            // Not memory: what the object's GPU address answers.
            Backing::Handle(handle) => handle as *mut u8,
        }
    }
}

fn resource<'a>(this: This) -> &'a Resource {
    // SAFETY: called from resource methods only.
    unsafe { &*this.cast::<Resource>() }
}

#[cfg(test)]
mod object_tests {
    use super::*;

    #[test]
    fn tagged_values_are_no_objects() {
        // The value from Darner #120: kernel half, odd.
        assert!(!plausible_object(0xc000_0002_58a9_8ace));
        // A user-mode address off the 8-byte boundary.
        assert!(!plausible_object(0x0000_0258_aae7_2b04));
        // Just past the user-mode line.
        assert!(!plausible_object(1 << 47));
        assert!(plausible_object(0x0000_0258_aae7_2b00));
        assert!(plausible_object((1 << 47) - 8));
        // The copy is left out without reading the named memory.
        assert!(buffer_bytes(0xc000_0002_58a9_8ace_usize as This).is_none());
        assert!(buffer_bytes(0x0000_0258_aae7_2b04_usize as This).is_none());
    }
}
