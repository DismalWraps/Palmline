//! The newer resource description ([`ResourceDesc1`]) and its allocation
//! info (device method 0x360).

use crate::object::This;
#[cfg(test)]
use crate::object::{E_INVALIDARG, E_NOTIMPL, Object, S_OK};

use super::{AllocationInfo, ResourceDesc};
#[cfg(test)]
use super::{BUFFER, HeapProperties, KIB_64, RESOURCE_IIDS, resource};
#[cfg(test)]
use super::creation::{create_at_address, create_committed3};
use super::footprints::place;
#[cfg(test)]
use super::footprints::allocation_info;
#[cfg(test)]
use super::methods::{gpu_address, resource_release};
#[cfg(test)]
use super::placed::placed_desc_key;

/// The newer description (`D3D12_RESOURCE_DESC1`, its layout checked against
/// the windows crate's type below): the plain description and the sampler
/// feedback mip region.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct ResourceDesc1 {
    pub(super) dimension: u32,
    pub(super) alignment: u64,
    pub(super) width: u64,
    pub(super) height: u32,
    pub(super) depth_or_array_size: u16,
    pub(super) mip_levels: u16,
    pub(super) format: u32,
    pub(super) sample_count: u32,
    sample_quality: u32,
    pub(super) layout: u32,
    pub(super) flags: u32,
    mip_region: [u32; 3],
}

const _: () = {
    use core::mem::{align_of, offset_of, size_of};
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1};

    assert!(size_of::<ResourceDesc1>() == 64);
    assert!(size_of::<ResourceDesc1>() == size_of::<D3D12_RESOURCE_DESC1>());
    assert!(align_of::<ResourceDesc1>() == align_of::<D3D12_RESOURCE_DESC1>());
    assert!(offset_of!(ResourceDesc1, dimension) == offset_of!(D3D12_RESOURCE_DESC1, Dimension));
    assert!(offset_of!(ResourceDesc1, alignment) == offset_of!(D3D12_RESOURCE_DESC1, Alignment));
    assert!(offset_of!(ResourceDesc1, width) == offset_of!(D3D12_RESOURCE_DESC1, Width));
    assert!(offset_of!(ResourceDesc1, height) == offset_of!(D3D12_RESOURCE_DESC1, Height));
    assert!(
        offset_of!(ResourceDesc1, depth_or_array_size)
            == offset_of!(D3D12_RESOURCE_DESC1, DepthOrArraySize)
    );
    assert!(offset_of!(ResourceDesc1, mip_levels) == offset_of!(D3D12_RESOURCE_DESC1, MipLevels));
    assert!(offset_of!(ResourceDesc1, format) == offset_of!(D3D12_RESOURCE_DESC1, Format));
    assert!(
        offset_of!(ResourceDesc1, sample_count)
            == offset_of!(D3D12_RESOURCE_DESC1, SampleDesc.Count)
    );
    assert!(
        offset_of!(ResourceDesc1, sample_quality)
            == offset_of!(D3D12_RESOURCE_DESC1, SampleDesc.Quality)
    );
    assert!(offset_of!(ResourceDesc1, layout) == offset_of!(D3D12_RESOURCE_DESC1, Layout));
    assert!(offset_of!(ResourceDesc1, flags) == offset_of!(D3D12_RESOURCE_DESC1, Flags));
    assert!(
        offset_of!(ResourceDesc1, mip_region)
            == offset_of!(D3D12_RESOURCE_DESC1, SamplerFeedbackMipRegion)
    );
    assert!(size_of::<[u32; 3]>() == size_of::<D3D12_MIP_REGION>());
};

impl ResourceDesc1 {
    pub(super) fn is_sampler_feedback(&self) -> bool {
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_SAMPLER_FEEDBACK_MIN_MIP_OPAQUE,
            DXGI_FORMAT_SAMPLER_FEEDBACK_MIP_REGION_USED_OPAQUE,
        };
        self.format == DXGI_FORMAT_SAMPLER_FEEDBACK_MIN_MIP_OPAQUE.0 as u32
            || self.format == DXGI_FORMAT_SAMPLER_FEEDBACK_MIP_REGION_USED_OPAQUE.0 as u32
    }

    /// Projects a non-sampler-feedback `D3D12_RESOURCE_DESC1` onto the 56-byte
    /// [`ResourceDesc`]. `DXGI_FORMAT_SAMPLER_FEEDBACK_*` descriptors are
    /// rejected at every [`ResourceDesc1`] entry point (`u64::MAX` from
    /// [`allocation_info2`], [`E_NOTIMPL`] from [`create_committed3`] and
    /// [`create_at_address`]) before calling `as_desc`, so
    /// `SamplerFeedbackMipRegion` is never discarded on sampler-feedback
    /// resources.
    pub(super) fn as_desc(self) -> ResourceDesc {
        ResourceDesc {
            dimension: self.dimension,
            alignment: self.alignment,
            width: self.width,
            height: self.height,
            depth_or_array_size: self.depth_or_array_size,
            mip_levels: self.mip_levels,
            format: self.format,
            sample_count: self.sample_count,
            sample_quality: self.sample_quality,
            layout: self.layout,
            flags: self.flags,
        }
    }

    pub(super) fn from_desc(desc: ResourceDesc) -> Self {
        Self {
            dimension: desc.dimension,
            alignment: desc.alignment,
            width: desc.width,
            height: desc.height,
            depth_or_array_size: desc.depth_or_array_size,
            mip_levels: desc.mip_levels,
            format: desc.format,
            sample_count: desc.sample_count,
            sample_quality: desc.sample_quality,
            layout: desc.layout,
            flags: desc.flags,
            mip_region: [0; 3],
        }
    }
}

/// Reads a canonical 14-word `D3D12_RESOURCE_DESC` image from a raw 64-byte
/// `D3D12_RESOURCE_DESC1` pointer before struct conversion: word 1 (alignment
/// padding after `dimension`) is left untouched via `MaybeUninit<u32>` so
/// uninitialized struct padding bytes are never read as `u32`, and word 13
/// (`SamplerFeedbackMipRegion.Width` in `DESC1`, tail padding in `DESC`) is
/// zeroed. `DXGI_FORMAT_SAMPLER_FEEDBACK_*` descriptors are rejected at every
/// [`ResourceDesc1`] entry point (`E_NOTIMPL` / `u64::MAX`) before reaching
/// `desc1_words`, so `SamplerFeedbackMipRegion` is never discarded on
/// sampler-feedback resources.
pub(super) unsafe fn desc1_words(desc: *const ResourceDesc1) -> [u32; 14] {
    // SAFETY: caller ensures `desc` points to a readable 64-byte `ResourceDesc1`.
    let raw = unsafe {
        desc.cast::<[std::mem::MaybeUninit<u32>; 16]>()
            .read_unaligned()
    };
    let mut words = [0u32; 14];
    // SAFETY: word 0 (`dimension`) and words 2..13 (`alignment`..`flags`) are
    // initialized non-padding fields of `ResourceDesc1`.
    unsafe {
        words[0] = raw[0].assume_init();
        for i in 2..13 {
            words[i] = raw[i].assume_init();
        }
    }
    words
}

/// Where one resource goes in [`allocation_info2`]'s placement.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AllocationInfo1 {
    pub(super) offset: u64,
    pub(super) alignment: u64,
    pub(super) size: u64,
}

/// Device method 0x360 (`ID3D12Device8::GetResourceAllocationInfo2`, inferred
/// from the title's calls): [`allocation_info`] for 64-byte
/// `D3D12_RESOURCE_DESC1` descriptions, also telling where each resource goes.
pub(crate) extern "system" fn allocation_info2(
    out: *mut AllocationInfo,
    _: This,
    _visible: u32,
    count: u32,
    descs: *const ResourceDesc1,
    each: *mut AllocationInfo1,
) -> *mut AllocationInfo {
    let count = if descs.is_null() { 0 } else { count as usize };
    let total = place(
        (0..count).map(|i| {
            // SAFETY: the title passes `count` contiguous 64-byte descriptions.
            let desc1 = unsafe { descs.add(i).read_unaligned() };
            if desc1.is_sampler_feedback() {
                tracing::warn!(?desc1, "sampler feedback resources are not supported");
                None
            } else {
                Some(desc1.as_desc())
            }
        }),
        |i, info| {
            if !each.is_null() {
                // SAFETY: the title passes room for `count` entries.
                unsafe { each.add(i).write(info) };
            }
        },
    );
    // SAFETY: the caller passes room for the value.
    unsafe { out.write(total) };
    out
}

#[cfg(test)]
mod resource_desc1_tests {
    use crate::resource::formats::depth16_as_32_for;
    use crate::resource::formats::depth_clear_format_for;
    use crate::resource::formats::depth_format_for;
    use crate::resource::formats::depth_view_cast_for;
    use crate::resource::formats::view_own_depth_format_for;
    use crate::resource::host_texture::host_desc_with;
    use core::mem::{align_of, offset_of, size_of};
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_MIP_REGION, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DESC1,
        D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        D3D12_TEXTURE_LAYOUT_UNKNOWN,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_SAMPLER_FEEDBACK_MIN_MIP_OPAQUE,
        DXGI_FORMAT_SAMPLER_FEEDBACK_MIP_REGION_USED_OPAQUE, DXGI_SAMPLE_DESC,
    };

    use super::*;

    fn plain(d: &D3D12_RESOURCE_DESC1) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: d.Dimension,
            Alignment: d.Alignment,
            Width: d.Width,
            Height: d.Height,
            DepthOrArraySize: d.DepthOrArraySize,
            MipLevels: d.MipLevels,
            Format: d.Format,
            SampleDesc: d.SampleDesc,
            Layout: d.Layout,
            Flags: d.Flags,
        }
    }

    #[test]
    fn resource_desc1_matches_d3d12_abi_layout_and_allocation_info2_stride() {
        assert_eq!(size_of::<ResourceDesc>(), size_of::<D3D12_RESOURCE_DESC>());
        assert_eq!(size_of::<D3D12_RESOURCE_DESC>(), 56);
        assert_eq!(size_of::<D3D12_RESOURCE_DESC1>(), 64);
        assert_eq!(size_of::<ResourceDesc1>(), size_of::<D3D12_RESOURCE_DESC1>());
        assert_eq!(align_of::<ResourceDesc1>(), align_of::<D3D12_RESOURCE_DESC1>());
        assert_eq!(
            offset_of!(D3D12_RESOURCE_DESC1, Flags) + size_of::<u32>(),
            offset_of!(D3D12_RESOURCE_DESC1, SamplerFeedbackMipRegion),
            "SamplerFeedbackMipRegion follows Flags in D3D12_RESOURCE_DESC's 4-byte tail padding"
        );

        let descs = [
            D3D12_RESOURCE_DESC1 {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Alignment: 0,
                Width: 256,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: Default::default(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: Default::default(),
                SamplerFeedbackMipRegion: D3D12_MIP_REGION {
                    Width: 1,
                    Height: 2,
                    Depth: 3,
                },
            },
            D3D12_RESOURCE_DESC1 {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: 512,
                Height: 256,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: Default::default(),
                SamplerFeedbackMipRegion: D3D12_MIP_REGION {
                    Width: 4,
                    Height: 4,
                    Depth: 1,
                },
            },
            D3D12_RESOURCE_DESC1 {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Alignment: 0,
                Width: 192 * 1024,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: Default::default(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: Default::default(),
                SamplerFeedbackMipRegion: D3D12_MIP_REGION {
                    Width: 8,
                    Height: 8,
                    Depth: 1,
                },
            },
        ];
        assert_eq!(size_of_val(&descs), 3 * 64);

        let plain_descs = descs.each_ref().map(plain);
        let mut expected_total = AllocationInfo {
            size: 0,
            alignment: 0,
        };
        allocation_info(
            &mut expected_total,
            std::ptr::null(),
            0,
            plain_descs.len() as u32,
            plain_descs.as_ptr().cast::<ResourceDesc>(),
        );

        let mut total = AllocationInfo {
            size: 0,
            alignment: 0,
        };
        let mut each = [
            AllocationInfo1 {
                offset: 0,
                alignment: 0,
                size: 0,
            },
            AllocationInfo1 {
                offset: 0,
                alignment: 0,
                size: 0,
            },
            AllocationInfo1 {
                offset: 0,
                alignment: 0,
                size: 0,
            },
        ];
        allocation_info2(
            &mut total,
            std::ptr::null(),
            0,
            descs.len() as u32,
            descs.as_ptr().cast::<ResourceDesc1>(),
            each.as_mut_ptr(),
        );
        assert_eq!(each[0].offset, 0);
        assert_eq!(each[0].size, KIB_64);
        assert_eq!(each[0].alignment, KIB_64);
        assert!(each[1].size >= 512 * 256 * 4);
        assert_eq!(each[1].offset, KIB_64.next_multiple_of(each[1].alignment));
        assert_eq!(
            each[2].offset,
            (each[1].offset + each[1].size).next_multiple_of(KIB_64)
        );
        assert_eq!(each[2].size, 192 * 1024);
        assert_eq!(each[2].alignment, KIB_64);
        assert_eq!(total.size, expected_total.size);
        assert_eq!(total.alignment, expected_total.alignment);
        assert_eq!(total.size, each[2].offset + each[2].size);

        // Also verify `allocation_info2` handles a 4-byte-aligned (not 8-byte-aligned) pointer.
        #[repr(align(8))]
        struct MisalignedBuf([u8; 4 + 3 * 64]);
        let mut unaligned = MisalignedBuf([0u8; 4 + 3 * 64]);
        // SAFETY: `descs` is 192 initialized bytes copied into `unaligned.0[4..196]`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                descs.as_ptr().cast::<u8>(),
                unaligned.0.as_mut_ptr().add(4),
                size_of_val(&descs),
            );
        }
        let unaligned_ptr = unsafe { unaligned.0.as_ptr().add(4) }.cast::<ResourceDesc1>();
        assert_eq!(unaligned_ptr as usize % 8, 4);

        let mut unaligned_total = AllocationInfo {
            size: 0,
            alignment: 0,
        };
        let mut unaligned_each = [
            AllocationInfo1 {
                offset: 0,
                alignment: 0,
                size: 0,
            },
            AllocationInfo1 {
                offset: 0,
                alignment: 0,
                size: 0,
            },
            AllocationInfo1 {
                offset: 0,
                alignment: 0,
                size: 0,
            },
        ];
        allocation_info2(
            &mut unaligned_total,
            std::ptr::null(),
            0,
            descs.len() as u32,
            unaligned_ptr,
            unaligned_each.as_mut_ptr(),
        );
        assert_eq!(unaligned_total.size, total.size);
        assert_eq!(unaligned_total.alignment, total.alignment);
        for i in 0..3 {
            assert_eq!(unaligned_each[i].offset, each[i].offset);
            assert_eq!(unaligned_each[i].alignment, each[i].alignment);
            assert_eq!(unaligned_each[i].size, each[i].size);
        }
    }

    #[test]
    fn create_committed3_and_create_at_address_accept_desc1_without_reading_padding_or_requiring_align8() {
        use std::mem::MaybeUninit;

        // Build a raw 16-word `D3D12_RESOURCE_DESC1` image where word 1 (alignment
        // padding) stays `MaybeUninit::uninit()` and words 13..16 hold non-zero
        // `SamplerFeedbackMipRegion` values.
        let mut raw = [MaybeUninit::<u32>::uninit(); 16];
        raw[0].write(3); // TEXTURE2D
        // raw[1] intentionally stays uninitialized padding!
        raw[2].write(0x1_0000);
        raw[3].write(0);
        raw[4].write(512);
        raw[5].write(0);
        raw[6].write(256);
        raw[7].write(1 | (4 << 16)); // depth_or_array_size = 1, mip_levels = 4
        raw[8].write(28); // DXGI_FORMAT_R8G8B8A8_UNORM
        raw[9].write(1);
        raw[10].write(0);
        raw[11].write(0);
        raw[12].write(0x4); // ALLOW_UNORDERED_ACCESS
        raw[13].write(0xCAFE_BABE); // SamplerFeedbackMipRegion.Width
        raw[14].write(0xBAAD_F00D); // SamplerFeedbackMipRegion.Height
        raw[15].write(0x1234_5678); // SamplerFeedbackMipRegion.Depth

        // SAFETY: `raw` is a 64-byte `ResourceDesc1` with all non-padding fields initialized.
        let words = unsafe { desc1_words(raw.as_ptr().cast::<ResourceDesc1>()) };
        assert_eq!(words[0], 3);
        assert_eq!(
            words[1], 0,
            "struct alignment padding word 1 must be zeroed"
        );
        assert_eq!(words[2], 0x1_0000);
        assert_eq!(words[4], 512);
        assert_eq!(words[6], 256);
        assert_eq!(words[7], 1 | (4 << 16));
        assert_eq!(words[8], 28);
        assert_eq!(words[9], 1);
        assert_eq!(words[12], 0x4);
        assert_eq!(
            words[13], 0,
            "SamplerFeedbackMipRegion.Width at word 13 must not leak into 14-word desc"
        );
        assert_eq!(placed_desc_key(&words), words);

        let desc1 = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: 4096,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: Default::default(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: Default::default(),
            SamplerFeedbackMipRegion: D3D12_MIP_REGION {
                Width: 4,
                Height: 8,
                Depth: 1,
            },
        };
        // Place `desc1` at a 4-byte-aligned (not 8-byte-aligned) address to exercise
        // unaligned reads in both `create_committed3` and `create_at_address`.
        #[repr(align(8))]
        struct MisalignedDesc1([u8; 4 + 64]);
        let mut unaligned_desc1 = MisalignedDesc1([0u8; 4 + 64]);
        // SAFETY: `desc1` is 64 initialized bytes copied into `unaligned_desc1.0[4..68]`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&raw const desc1).cast::<u8>(),
                unaligned_desc1.0.as_mut_ptr().add(4),
                size_of::<D3D12_RESOURCE_DESC1>(),
            );
        }
        let desc1_ptr = unsafe { unaligned_desc1.0.as_ptr().add(4) }.cast::<ResourceDesc1>();
        assert_eq!(desc1_ptr as usize % 8, 4);

        let heap = HeapProperties {
            kind: 1,
            cpu_pages: 0,
            pool: 0,
            creation_nodes: 1,
            visible_nodes: 1,
        };
        let casts = [28u32, 29u32];

        let mut out = std::ptr::null();
        assert_eq!(
            create_committed3(
                std::ptr::null(),
                &heap,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                &RESOURCE_IIDS[0],
                &mut out,
            ),
            E_INVALIDARG
        );
        assert_eq!(
            create_committed3(
                std::ptr::null(),
                &heap,
                0,
                desc1_ptr,
                0,
                std::ptr::null(),
                std::ptr::null(),
                casts.len() as u32,
                casts.as_ptr(),
                &RESOURCE_IIDS[0],
                &mut out,
            ),
            S_OK
        );
        assert!(!out.is_null());
        assert_eq!(resource(out).desc.dimension, BUFFER);
        assert_eq!(resource(out).desc.width, 4096);
        assert_eq!(&*resource(out).host.casts, &casts);
        assert_eq!(resource_release(out), 0);

        let backing = [0u8; 4096];
        let addr = backing.as_ptr() as u64;
        let mut placed_out = std::ptr::null();
        assert_eq!(
            create_at_address(
                std::ptr::null(),
                addr,
                std::ptr::null(),
                0,
                std::ptr::null(),
                &RESOURCE_IIDS[0],
                &mut placed_out,
            ),
            E_INVALIDARG
        );
        assert_eq!(
            create_at_address(
                std::ptr::null(),
                0,
                desc1_ptr,
                0,
                std::ptr::null(),
                &RESOURCE_IIDS[0],
                &mut placed_out,
            ),
            E_INVALIDARG
        );
        assert_eq!(
            create_at_address(
                std::ptr::null(),
                addr,
                desc1_ptr,
                0,
                std::ptr::null(),
                &RESOURCE_IIDS[0],
                &mut placed_out,
            ),
            S_OK
        );
        assert!(!placed_out.is_null());
        assert_eq!(resource(placed_out).desc.dimension, BUFFER);
        assert_eq!(resource(placed_out).desc.width, 4096);
        assert_eq!(gpu_address(placed_out), addr);
        assert_eq!(resource_release(placed_out), 0);
    }

    #[test]
    fn desc1_entry_points_reject_sampler_feedback_formats() {
        let valid_buf = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: 256,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: Default::default(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: Default::default(),
            SamplerFeedbackMipRegion: Default::default(),
        };
        let valid_tex = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 512,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: Default::default(),
            SamplerFeedbackMipRegion: Default::default(),
        };
        let heap = HeapProperties {
            kind: 1,
            cpu_pages: 0,
            pool: 0,
            creation_nodes: 1,
            visible_nodes: 1,
        };
        let backing = [0u8; 4096];
        let addr = backing.as_ptr() as u64;
        let sentinel: This = (&raw const heap).cast::<Object>();

        for format in [
            DXGI_FORMAT_SAMPLER_FEEDBACK_MIN_MIP_OPAQUE,
            DXGI_FORMAT_SAMPLER_FEEDBACK_MIP_REGION_USED_OPAQUE,
        ] {
            let feedback_tex = D3D12_RESOURCE_DESC1 {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: 512,
                Height: 256,
                DepthOrArraySize: 1,
                MipLevels: 4,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                SamplerFeedbackMipRegion: D3D12_MIP_REGION {
                    Width: 4,
                    Height: 4,
                    Depth: 1,
                },
            };
            let descs = [valid_buf, feedback_tex, valid_tex];

            #[repr(align(8))]
            struct MisalignedBuf([u8; 4 + 3 * 64]);
            let mut unaligned = MisalignedBuf([0u8; 4 + 3 * 64]);
            // SAFETY: `descs` is 192 initialized bytes copied into `unaligned.0[4..196]`.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    descs.as_ptr().cast::<u8>(),
                    unaligned.0.as_mut_ptr().add(4),
                    size_of_val(&descs),
                );
            }
            let unaligned_array_ptr =
                unsafe { unaligned.0.as_ptr().add(4) }.cast::<ResourceDesc1>();
            let unaligned_feedback_ptr = unsafe { unaligned_array_ptr.add(1) };
            assert_eq!(unaligned_array_ptr as usize % 8, 4);
            assert_eq!(unaligned_feedback_ptr as usize % 8, 4);
            assert!(!unsafe { unaligned_array_ptr.read_unaligned() }.is_sampler_feedback());
            assert!(unsafe { unaligned_feedback_ptr.read_unaligned() }.is_sampler_feedback());

            let mut single_total = AllocationInfo {
                size: 123,
                alignment: 456,
            };
            let mut single_each = AllocationInfo1 {
                offset: 1,
                alignment: 2,
                size: 3,
            };
            allocation_info2(
                &mut single_total,
                std::ptr::null(),
                0,
                1,
                unaligned_feedback_ptr,
                &mut single_each,
            );
            assert_eq!(
                single_total,
                AllocationInfo {
                    size: u64::MAX,
                    alignment: 0,
                }
            );
            assert_eq!(
                single_each,
                AllocationInfo1 {
                    offset: u64::MAX,
                    alignment: 0,
                    size: u64::MAX,
                }
            );

            let mut multi_total = AllocationInfo {
                size: 123,
                alignment: 456,
            };
            let mut multi_each = [AllocationInfo1 {
                offset: 11,
                alignment: 22,
                size: 33,
            }; 3];
            allocation_info2(
                &mut multi_total,
                std::ptr::null(),
                0,
                descs.len() as u32,
                unaligned_array_ptr,
                multi_each.as_mut_ptr(),
            );
            assert_eq!(
                multi_total,
                AllocationInfo {
                    size: u64::MAX,
                    alignment: 0,
                }
            );
            assert_eq!(
                multi_each[0],
                AllocationInfo1 {
                    offset: 0,
                    alignment: KIB_64,
                    size: KIB_64,
                }
            );
            assert_eq!(
                multi_each[1],
                AllocationInfo1 {
                    offset: u64::MAX,
                    alignment: 0,
                    size: u64::MAX,
                }
            );

            let casts = [28u32];
            let mut committed_out: This = sentinel;
            assert_eq!(
                create_committed3(
                    std::ptr::null(),
                    &heap,
                    0,
                    unaligned_feedback_ptr,
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    casts.len() as u32,
                    casts.as_ptr(),
                    &RESOURCE_IIDS[0],
                    &mut committed_out,
                ),
                E_NOTIMPL
            );
            assert!(committed_out.is_null());

            let mut placed_out: This = sentinel;
            assert_eq!(
                create_at_address(
                    std::ptr::null(),
                    addr,
                    unaligned_feedback_ptr,
                    0,
                    std::ptr::null(),
                    &RESOURCE_IIDS[0],
                    &mut placed_out,
                ),
                E_NOTIMPL
            );
            assert!(placed_out.is_null());
        }
    }

    #[test]
    fn depth16_switch_reads_like_the_others() {
        assert!(depth16_as_32_for(None, true));
        assert!(!depth16_as_32_for(None, false));
        assert!(!depth16_as_32_for(Some("0 "), true));
        assert!(!depth16_as_32_for(Some("OFF"), true));
        assert!(depth16_as_32_for(Some(" on"), false));
    }

    #[test]
    fn depth16_promotion_maps_d16_and_r16_typeless_to_32bit() {
        const DEPTH: u32 = 2;
        const DENY_SRV: u32 = 8;

        let make_tex = |format: u32, flags: u32| ResourceDesc {
            dimension: 3, // TEXTURE2D
            alignment: 0,
            width: 1024,
            height: 1024,
            depth_or_array_size: 1,
            mip_levels: 1,
            format,
            sample_count: 1,
            sample_quality: 0,
            layout: 0,
            flags,
        };

        // 1. D16_UNORM DSV resource: promoted to R32_TYPELESS (39) when SRV-readable,
        //    or D32_FLOAT (40) when DENY_SHADER_RESOURCE is set.
        assert_eq!(host_desc_with(&make_tex(55, DEPTH), true).format, 39);
        assert_eq!(host_desc_with(&make_tex(55, DEPTH | DENY_SRV), true).format, 40);
        //    Disabled (non-Intel): D16_UNORM stays R16_TYPELESS (53) / D16_UNORM (55).
        assert_eq!(host_desc_with(&make_tex(55, DEPTH), false).format, 53);
        assert_eq!(host_desc_with(&make_tex(55, DEPTH | DENY_SRV), false).format, 55);

        // 2. Typeless R16_TYPELESS depth resource: promoted to R32_TYPELESS (39).
        assert_eq!(host_desc_with(&make_tex(53, DEPTH), true).format, 39);
        assert_eq!(host_desc_with(&make_tex(53, DEPTH), false).format, 53);

        // 3. Non-depth R16_TYPELESS / R16_UNORM resources must remain unchanged.
        assert_eq!(host_desc_with(&make_tex(53, 0), true).format, 53);
        assert_eq!(host_desc_with(&make_tex(56, 0), true).format, 56);

        // 4. Already-32-bit depth formats stay unchanged.
        assert_eq!(host_desc_with(&make_tex(40, DEPTH | DENY_SRV), true).format, 40);
        assert_eq!(host_desc_with(&make_tex(20, DEPTH | DENY_SRV), true).format, 20);

        // 5. DSV / PSO depth format & clear value promotion.
        assert_eq!(depth_format_for(55, true), 40);
        assert_eq!(depth_format_for(55, false), 55);
        assert_eq!(depth_format_for(40, true), 40);
        assert_eq!(depth_clear_format_for(55, DEPTH, true), 40);
        assert_eq!(depth_clear_format_for(55, 0, true), 55);
        assert_eq!(depth_clear_format_for(55, DEPTH, false), 55);

        // 6. View-format own lookup & SRV/UAV cast formats.
        assert_eq!(view_own_depth_format_for(53, DEPTH, true), 40);
        assert_eq!(view_own_depth_format_for(55, DEPTH, true), 40);
        assert_eq!(view_own_depth_format_for(53, 0, true), 53);
        assert_eq!(view_own_depth_format_for(55, DEPTH, false), 55);

        assert_eq!(depth_view_cast_for(54, true), 41); // R16_FLOAT -> R32_FLOAT
        assert_eq!(depth_view_cast_for(56, true), 41); // R16_UNORM -> R32_FLOAT
        assert_eq!(depth_view_cast_for(55, true), 40); // D16_UNORM -> D32_FLOAT
        assert_eq!(depth_view_cast_for(57, true), 42); // R16_UINT  -> R32_UINT
        assert_eq!(depth_view_cast_for(56, false), 56);
    }
}

#[cfg(test)]
mod layout_tests {
    use crate::resource::host_texture::Layouts;

    #[test]
    fn stated_saturates_overflowing_subresource_ranges() {
        let shape = [4, 3, 2];
        let mut layouts = Layouts::new(10);

        // Non-zero first mip/slice/plane paired with u32::MAX count must saturate, not overflow/wrap.
        layouts.stated(shape, [1, u32::MAX, 0, 1, 0, 1], 20);
        let ranges = layouts.ranges();
        assert_eq!(ranges.len(), 24);
        assert_eq!(ranges[0].1, 10);
        assert_eq!(ranges[1].1, 20);
        assert_eq!(ranges[2].1, 20);
        assert_eq!(ranges[3].1, 20);
        assert!(ranges[4..].iter().all(|&(_, l)| l == 10));

        layouts.stated(shape, [0, 1, 1, u32::MAX, 0, 1], 30);
        let ranges = layouts.ranges();
        assert_eq!(ranges[0].1, 10);
        assert_eq!(ranges[4].1, 30);
        assert_eq!(ranges[8].1, 30);
        assert_eq!(ranges[12].1, 10);

        layouts.stated(shape, [0, 1, 0, 1, 1, u32::MAX], 40);
        let ranges = layouts.ranges();
        assert_eq!(ranges[12].1, 40);
        assert_eq!(ranges[16].1, 10);
    }

    #[test]
    fn stated_collapses_full_ranges_and_whole_barrier() {
        let shape = [3, 2, 2];
        let mut layouts = Layouts::new(1);

        layouts.stated(shape, [0, 3, 0, 2, 0, 2], 7);
        assert_eq!(layouts.ranges(), vec![(crate::barriers::WHOLE, 7)]);

        // Split one subresource, then collapse via saturating full-range and WHOLE.
        layouts.stated(shape, [2, 0, 0, 0, 0, 0], 8);
        assert_eq!(layouts.ranges().len(), 12);

        layouts.stated(shape, [0, u32::MAX, 0, u32::MAX, 0, u32::MAX], 5);
        assert_eq!(layouts.ranges(), vec![(crate::barriers::WHOLE, 5)]);

        layouts.stated(shape, [1, 0, 0, 0, 0, 0], 6);
        assert_eq!(layouts.ranges().len(), 12);
        layouts.stated(shape, crate::barriers::WHOLE, 9);
        assert_eq!(layouts.ranges(), vec![(crate::barriers::WHOLE, 9)]);
    }

    #[test]
    fn stated_ignores_empty_out_of_range_and_overflowing_shapes() {
        let shape = [4, 2, 1];
        let mut layouts = Layouts::new(1);

        layouts.stated(shape, [99, 0, 0, 0, 0, 0], 2);
        layouts.stated(shape, [4, 1, 0, 1, 0, 1], 2);
        layouts.stated(shape, [0, 1, 2, 1, 0, 1], 2);
        layouts.stated(shape, [0, 1, 0, 1, 1, 1], 2);
        assert_eq!(layouts.ranges(), vec![(crate::barriers::WHOLE, 1)]);

        let mut degenerate = Layouts::new(3);
        degenerate.stated([0, 1, 1], [0, 1, 0, 1, 0, 1], 4);
        assert_eq!(degenerate.ranges(), vec![(crate::barriers::WHOLE, 3)]);

        degenerate.stated([u32::MAX, u32::MAX, u32::MAX], [0, 1, 0, 1, 0, 1], 4);
        assert_eq!(degenerate.ranges(), vec![(crate::barriers::WHOLE, 3)]);
    }
}

#[cfg(test)]
mod copyable_footprints_tests {
    use crate::resource::TEXTURE_3D;
    use crate::resource::footprints::NO_FOOTPRINT;
    use crate::resource::footprints::PlacedFootprint;
    use crate::resource::footprints::copyable_footprints;
    use crate::resource::footprints::subresource;
    use super::*;

    fn tex2d_desc(format: u32, width: u64, height: u32, mips: u16, array_size: u16) -> ResourceDesc {
        ResourceDesc {
            dimension: 3, // TEXTURE2D
            alignment: 0,
            width,
            height,
            depth_or_array_size: array_size,
            mip_levels: mips,
            format,
            sample_count: 1,
            sample_quality: 0,
            layout: 0,
            flags: 0,
        }
    }

    #[test]
    fn copyable_footprints_handles_depth_stencil_planes_and_relative_base() {
        // D32_FLOAT_S8X24_UINT (DXGI 20), 16x8, 1 mip, 2 array slices -> 4 subresources (2 depth + 2 stencil).
        let desc = tex2d_desc(20, 16, 8, 1, 2);
        let mut layouts = [NO_FOOTPRINT; 4];
        let mut rows = [0u32; 4];
        let mut row_sizes = [0u64; 4];
        let mut total = 0u64;
        // Unaligned base (128) must be preserved as a relative offset, not rounded up to 512.
        copyable_footprints(
            std::ptr::null_mut(),
            &desc,
            0,
            4,
            128,
            layouts.as_mut_ptr(),
            rows.as_mut_ptr(),
            row_sizes.as_mut_ptr(),
            &mut total,
        );
        // Plane 0 (depth): R32_TYPELESS (39), 512B pitch, row_size = 16*4 = 64.
        assert_eq!(layouts[0].format, 39);
        assert_eq!(layouts[0].row_pitch, 512);
        assert_eq!(layouts[0].offset, 128);
        assert_eq!(row_sizes[0], 64);
        assert_eq!(rows[0], 8);
        assert_eq!(layouts[1].offset, 4224);
        // Plane 1 (stencil): R8_TYPELESS (60), 512B pitch, row_size = 16*1 = 16.
        assert_eq!(layouts[2].format, 60);
        assert_eq!(layouts[2].row_pitch, 512);
        assert_eq!(layouts[2].offset, 8320);
        assert_eq!(row_sizes[2], 16);
        assert_eq!(rows[2], 8);
        assert_eq!(layouts[3].offset, 12416);
        assert_eq!(total, 15888);
        // Plane 2 is out of range.
        assert!(subresource(&desc, 4).is_none());

        // Base + 64 must align subresources relative to base (base + 0, base + 512), not round base up.
        let small = tex2d_desc(28, 1, 1, 1, 2);
        let mut small_layouts = [NO_FOOTPRINT; 2];
        let mut small_rows = [0u32; 2];
        let mut small_row_sizes = [0u64; 2];
        let mut small_total = 0u64;
        copyable_footprints(
            std::ptr::null_mut(),
            &small,
            0,
            2,
            64,
            small_layouts.as_mut_ptr(),
            small_rows.as_mut_ptr(),
            small_row_sizes.as_mut_ptr(),
            &mut small_total,
        );
        assert_eq!(small_layouts[0].offset, 64);
        assert_eq!(small_layouts[1].offset, 576);
        assert_eq!(small_total, 516);
    }

    #[test]
    fn texel_block_handles_packed_2x1_formats() {
        for fmt in [68u32, 69] {
            // Even width 6x3: 4 bytes per 2x1 block -> 12 bytes/row.
            let desc = tex2d_desc(fmt, 6, 3, 1, 1);
            let (fp, rows, row_size) = subresource(&desc, 0).expect("packed 2x1 even width");
            assert_eq!((fp.width, fp.height, rows, row_size), (6, 3, 3, 12));
            assert_eq!(fp.row_pitch, 256);

            // Odd width 5x3 rounds up to 2x1 storage block width (5 -> 6 -> 12 bytes/row).
            let odd = tex2d_desc(fmt, 5, 3, 1, 1);
            let (fp, rows, row_size) = subresource(&odd, 0).expect("packed 2x1 odd width");
            assert_eq!((fp.width, fp.height, rows, row_size), (6, 3, 3, 12));
            assert_eq!(fp.row_pitch, 256);

            // PlacedFootprint helpers must also round odd width up to 2x1 blocks.
            let odd_fp = PlacedFootprint {
                offset: 0,
                format: fmt,
                width: 5,
                height: 3,
                depth: 1,
                row_pitch: 256,
            };
            assert_eq!(odd_fp.bytes(), Some(256 * 2 + 12));
            let (host, info) = odd_fp.host_rows().expect("host_rows");
            assert_eq!(host.row_pitch, 256);
            assert_eq!(info, [256 * 3, 12, 3, 256]);
        }
    }

    #[test]
    fn copyable_footprints_rejects_overflow_near_u64_max() {
        // Subresource 0 fits within [u64::MAX - 255, u64::MAX]; subresource 1 at relative
        // offset 512 overflows and must fail closed instead of wrapping to 256, and the
        // failure must propagate to subresource 2.
        let small = tex2d_desc(28, 1, 1, 1, 3);
        let mut layouts = [NO_FOOTPRINT; 3];
        let mut rows = [0u32; 3];
        let mut row_sizes = [0u64; 3];
        let mut total = 0u64;
        copyable_footprints(
            std::ptr::null_mut(),
            &small,
            0,
            3,
            u64::MAX - 255,
            layouts.as_mut_ptr(),
            rows.as_mut_ptr(),
            row_sizes.as_mut_ptr(),
            &mut total,
        );
        assert_eq!(total, u64::MAX);
        assert_eq!(layouts[0].offset, u64::MAX - 255);
        assert_eq!(rows[0], 1);
        assert_eq!(row_sizes[0], 4);
        for i in 1..3 {
            assert_eq!(layouts[i], NO_FOOTPRINT);
            assert_eq!(rows[i], u32::MAX);
            assert_eq!(row_sizes[i], u64::MAX);
        }

        // Larger subresource 0 whose own span crosses u64::MAX fails immediately.
        let ds = tex2d_desc(20, 16, 8, 1, 2);
        let mut ds_layouts = [NO_FOOTPRINT; 4];
        let mut ds_rows = [0u32; 4];
        let mut ds_row_sizes = [0u64; 4];
        let mut ds_total = 0u64;
        copyable_footprints(
            std::ptr::null_mut(),
            &ds,
            0,
            4,
            u64::MAX - 255,
            ds_layouts.as_mut_ptr(),
            ds_rows.as_mut_ptr(),
            ds_row_sizes.as_mut_ptr(),
            &mut ds_total,
        );
        assert_eq!(ds_total, u64::MAX);
        assert_eq!(ds_layouts, [NO_FOOTPRINT; 4]);
        assert_eq!(ds_rows, [u32::MAX; 4]);
        assert_eq!(ds_row_sizes, [u64::MAX; 4]);

        // base = u64::MAX cannot fit a 4-byte footprint or collide with NO_FOOTPRINT.offset.
        let one = tex2d_desc(28, 1, 1, 1, 1);
        let mut one_layout = [NO_FOOTPRINT; 1];
        let mut one_rows = [0u32; 1];
        let mut one_row_sizes = [0u64; 1];
        let mut one_total = 0u64;
        copyable_footprints(
            std::ptr::null_mut(),
            &one,
            0,
            1,
            u64::MAX,
            one_layout.as_mut_ptr(),
            one_rows.as_mut_ptr(),
            one_row_sizes.as_mut_ptr(),
            &mut one_total,
        );
        assert_eq!(one_total, u64::MAX);
        assert_eq!(one_layout[0], NO_FOOTPRINT);
        assert_eq!(one_rows[0], u32::MAX);
        assert_eq!(one_row_sizes[0], u64::MAX);

        // Multi-subresource u64 byte-span overflow from base = 0: mip 0 overflows
        // pitch * (lines - 1), and mip 1 (which alone fits in u64) must also fail closed.
        let vol = ResourceDesc {
            dimension: TEXTURE_3D,
            alignment: 0,
            width: 1 << 27,
            height: 1 << 31,
            depth_or_array_size: 32,
            mip_levels: 2,
            format: 28,
            sample_count: 1,
            sample_quality: 0,
            layout: 0,
            flags: 0,
        };
        let mut vol_layouts = [NO_FOOTPRINT; 2];
        let mut vol_rows = [0u32; 2];
        let mut vol_row_sizes = [0u64; 2];
        let mut vol_total = 0u64;
        copyable_footprints(
            std::ptr::null_mut(),
            &vol,
            0,
            2,
            0,
            vol_layouts.as_mut_ptr(),
            vol_rows.as_mut_ptr(),
            vol_row_sizes.as_mut_ptr(),
            &mut vol_total,
        );
        assert_eq!(vol_total, u64::MAX);
        assert_eq!(vol_layouts, [NO_FOOTPRINT; 2]);
        assert_eq!(vol_rows, [u32::MAX; 2]);
        assert_eq!(vol_row_sizes, [u64::MAX; 2]);

        // Wrapping first + i must fail closed rather than wrapping subresource index to 0.
        let mut wrap_layouts = [NO_FOOTPRINT; 2];
        let mut wrap_rows = [0u32; 2];
        let mut wrap_row_sizes = [0u64; 2];
        let mut wrap_total = 0u64;
        copyable_footprints(
            std::ptr::null_mut(),
            &one,
            u32::MAX,
            2,
            0,
            wrap_layouts.as_mut_ptr(),
            wrap_rows.as_mut_ptr(),
            wrap_row_sizes.as_mut_ptr(),
            &mut wrap_total,
        );
        assert_eq!(wrap_total, u64::MAX);
        assert_eq!(wrap_layouts, [NO_FOOTPRINT; 2]);
        assert_eq!(wrap_rows, [u32::MAX; 2]);
        assert_eq!(wrap_row_sizes, [u64::MAX; 2]);
    }

    #[test]
    #[ignore = "requires a D3D12 device"]
    fn copyable_footprints_matches_live_d3d12_runtime() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        use windows::core::Interface;

        let device: ID3D12Device = {
            let mut hw: Option<ID3D12Device> = None;
            // SAFETY: plain device creation on the default adapter.
            if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut hw) }.is_ok()
                && let Some(dev) = hw
            {
                dev
            } else {
                // SAFETY: plain DXGI query for the WARP software adapter.
                let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory4>() }) else {
                    eprintln!("skipped: no DXGI factory");
                    return;
                };
                // SAFETY: plain DXGI adapter query.
                let Ok(warp): Result<IDXGIAdapter, _> = (unsafe { factory.EnumWarpAdapter() }) else {
                    eprintln!("skipped: no D3D12 hardware or WARP adapter");
                    return;
                };
                let Ok(warp_unk) = warp.cast::<windows::core::IUnknown>() else {
                    eprintln!("skipped: WARP adapter cast failed");
                    return;
                };
                let mut warp_dev: Option<ID3D12Device> = None;
                // SAFETY: plain device creation on the WARP adapter.
                if unsafe { D3D12CreateDevice(&warp_unk, D3D_FEATURE_LEVEL_11_0, &mut warp_dev) }.is_err() {
                    eprintln!("skipped: no D3D12 hardware or WARP device available");
                    return;
                }
                let Some(dev) = warp_dev else {
                    eprintln!("skipped: no D3D12 hardware or WARP device available");
                    return;
                };
                dev
            }
        };

        let cases = [
            // (dxgi_format, width, height, mips, array_size, planes, allow_ds)
            (19u32, 16u64, 8u32, 2u16, 2u16, 2u32, true),
            (20, 16, 8, 2, 2, 2, true),
            (21, 16, 8, 2, 2, 2, false),
            (22, 16, 8, 2, 2, 2, false),
            (44, 16, 8, 2, 2, 2, true),
            (45, 16, 8, 2, 2, 2, true),
            (46, 16, 8, 2, 2, 2, false),
            (47, 16, 8, 2, 2, 2, false),
            (40, 16, 8, 2, 2, 1, true),
            (55, 16, 8, 2, 2, 1, true),
            // 10x6 with 3 mips exercises an odd-width mip (mip 1 = 5x3) on packed 2x1 formats.
            (68, 10, 6, 3, 2, 1, false),
            (69, 10, 6, 3, 2, 1, false),
        ];

        for (fmt, width, height, mips, array_size, planes, allow_ds) in cases {
            let count = u32::from(mips) * u32::from(array_size) * planes;
            let base = 128u64;

            let host_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: width,
                Height: height,
                DepthOrArraySize: array_size,
                MipLevels: mips,
                Format: DXGI_FORMAT(fmt as i32),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: if allow_ds {
                    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
                } else {
                    D3D12_RESOURCE_FLAG_NONE
                },
            };
            let mut d3d_layouts =
                vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count as usize];
            let mut d3d_rows = vec![0u32; count as usize];
            let mut d3d_row_sizes = vec![0u64; count as usize];
            let mut d3d_total = 0u64;
            // SAFETY: live device and sized output buffers.
            unsafe {
                device.GetCopyableFootprints(
                    &host_desc,
                    0,
                    count,
                    base,
                    Some(d3d_layouts.as_mut_ptr()),
                    Some(d3d_rows.as_mut_ptr()),
                    Some(d3d_row_sizes.as_mut_ptr()),
                    Some(&mut d3d_total),
                );
            }

            let guest_desc = tex2d_desc(fmt, width, height, mips, array_size);
            let mut our_layouts = vec![NO_FOOTPRINT; count as usize];
            let mut our_rows = vec![0u32; count as usize];
            let mut our_row_sizes = vec![0u64; count as usize];
            let mut our_total = 0u64;
            copyable_footprints(
                std::ptr::null_mut(),
                &guest_desc,
                0,
                count,
                base,
                our_layouts.as_mut_ptr(),
                our_rows.as_mut_ptr(),
                our_row_sizes.as_mut_ptr(),
                &mut our_total,
            );

            assert_eq!(our_total, d3d_total, "total bytes mismatch for fmt={fmt}");
            for i in 0..count as usize {
                let d3d = d3d_layouts[i];
                let ours = our_layouts[i];
                assert_eq!(ours.offset, d3d.Offset, "fmt={fmt} sub={i} offset");
                assert_eq!(
                    ours.format, d3d.Footprint.Format.0 as u32,
                    "fmt={fmt} sub={i} format"
                );
                assert_eq!(ours.width, d3d.Footprint.Width, "fmt={fmt} sub={i} width");
                assert_eq!(ours.height, d3d.Footprint.Height, "fmt={fmt} sub={i} height");
                assert_eq!(ours.depth, d3d.Footprint.Depth, "fmt={fmt} sub={i} depth");
                assert_eq!(
                    ours.row_pitch, d3d.Footprint.RowPitch,
                    "fmt={fmt} sub={i} row_pitch"
                );
                assert_eq!(our_rows[i], d3d_rows[i], "fmt={fmt} sub={i} rows");
                assert_eq!(
                    our_row_sizes[i], d3d_row_sizes[i],
                    "fmt={fmt} sub={i} row_size"
                );
            }
        }
    }
}
