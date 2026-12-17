//! Making a host heap: its size against the host's view limit, its null
//! slots, and the GPU ranges kept for device-removed reports.

use crate::descriptor::host::buffer_slots::table_atomics;
use crate::descriptor::host::stripes::mode_from;
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::host;
use super::stripes::Stripes;

use super::{AheadSlot, HostHeap, MadeStripe, SAMPLERS, SINGLES, STAGED, title_end};
use super::buffer_slots::{Shifts, TableStrides};
use super::null_views::{NULL_KIND_DEFAULT_SRV, NULL_KIND_OTHER, null_view};

/// Host heaps' GPU ranges (start, bytes, bytes per slot, sampler), for
/// device-removed reports: a shader indexing a heap past its end faults.
static GPU_RANGES: Mutex<Vec<(u64, u64, u64, bool)>> = Mutex::new(Vec::new());

/// For device-removed reports: where host GPU address `va` lies against
/// the host descriptor heaps.
pub(crate) fn near_heaps(va: u64) -> String {
    let ranges = GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner());
    let mut text = String::new();
    for &(start, bytes, step, sampler) in ranges.iter() {
        let kind = if sampler { "sampler" } else { "view" };
        let place = if va < start {
            format!("{:#x} below", start - va)
        } else if va < start + bytes {
            format!("inside, slot {}", (va - start) / step)
        } else {
            format!("{:#x} past its end (slot {})", va - start - bytes, (va - start) / step)
        };
        text.push_str(&format!("; {kind} heap {start:#x}+{bytes:#x}: {place}"));
    }
    text
}

/// The host's limit for shader-visible view heaps on resource binding
/// tiers 1 and 2; tier 3 hardware may take more.
const PORTABLE_VIEWS: u32 = 1_000_000;

/// The size of every host view heap on a host that takes more than
/// [`PORTABLE_VIEWS`] (AMD): the title's heap (a little over 1,000,000
/// views in the retail game) plus the lists' slots ([`SINGLES`],
/// [`STAGED`]) fits, and the last slot is the null slot every view index at
/// or past it reads.
const UNCAPPED_VIEWS: u32 = 1 << 21;

fn view_heap_caps(device: &ID3D12Device) -> (Option<i32>, Option<u32>) {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: options is the correctly sized writable options structure.
    let reported = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    };
    let mut limits = D3D12_FEATURE_DATA_D3D12_OPTIONS19::default();
    // SAFETY: limits is the correctly sized writable options19 structure.
    let limits_reported = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS19,
            (&raw mut limits).cast(),
            size_of_val(&limits) as u32,
        )
    };
    (
        reported.ok().map(|_| options.ResourceBindingTier.0),
        limits_reported.ok().map(|_| limits.MaxViewDescriptorHeapSize),
    )
}

/// Returns whether a shader-visible view heap of `wanted` descriptors can fit
/// within the reported D3D12 caps before calling `CreateDescriptorHeap` (which
/// emits D3D12 debug layer ID 645 on 1,000,000-capped adapters).
fn wide_view_heap_fits_caps(
    tier: Option<i32>,
    max_view_descriptors: Option<u32>,
    wanted: u32,
) -> bool {
    if let Some(max) = max_view_descriptors
        && max > 0
    {
        return max >= wanted;
    }
    if let Some(t) = tier
        && t < D3D12_RESOURCE_BINDING_TIER_3.0
    {
        return false;
    }
    true
}

/// Picks, once, the null slot at the end of every host view heap and tells
/// the translator now (`set_view_heap_limit`) instead of when the title's
/// heap is made: a shader keeps the limit it was translated with, and the
/// title makes 25 pipelines (their shaders translated at once) before it
/// makes its view heap. Called before a shader is translated and before a
/// view heap is made.
///
/// Every host clamps. A host that caps view heaps at [`PORTABLE_VIEWS`]
/// (NVIDIA) hung on a view index past the heap; one that does not (AMD
/// RDNA3, RX 7900 XT) took a page fault and removed the device on entering
/// the world: a compute program read view slot 16,777,088 (0xffff80) of a
/// heap of 1,507,328, past its end. Unclamped, that index is undefined on
/// any host.
pub(crate) fn probe_view_limit() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(host) = host() else { return };
        let fits = |count: u32| -> windows::core::Result<()> {
            // SAFETY: plain heap creation; the heap is released at once.
            let made: windows::core::Result<ID3D12DescriptorHeap> = unsafe {
                host.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: count,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
            };
            if let Err(error) = &made {
                let (resource_binding_tier, max_view_descriptors) = view_heap_caps(&host.device);
                tracing::info!(
                    views = count,
                    hresult = format_args!("{:#010x}", error.code().0 as u32),
                    resource_binding_tier = ?resource_binding_tier,
                    max_view_descriptors = ?max_view_descriptors,
                    "host shader-visible descriptor heap allocation failed"
                );
            }
            made.map(drop)
        };
        // Port of iceboerg00/palmline-amd (45cc4f60): replacement shaders (`shader-replace`)
        // have `PORTABLE_VIEWS` (1,000,000) slot indices built in (null slot 999,999, title
        // end 606,782, heap view 606,783). Giving AMD `UNCAPPED_VIEWS` (2,097,152) shifted
        // those slots so lighting & RT shadows read garbage and rendered pitch black!
        // `PALMLINE_VIEW_HEAP=uncapped` opts back into the larger heap if needed.
        let uncapped = palmline_core::switch::word("PALMLINE_VIEW_HEAP", &["uncapped"]).is_some();
        // Other vendors keep the larger heap when every replacement has its
        // variant for it (as before the port).
        let missing_wide_variants = crate::shader_replace::missing_wide_variants();
        let wide_ok = missing_wide_variants == 0 && !host.is_amd();
        if uncapped && missing_wide_variants > 0 {
            tracing::warn!(
                missing_wide_variants,
                "PALMLINE_VIEW_HEAP=uncapped: {missing_wide_variants} replacement shaders have no variant for the larger heap; \
                 lighting can render wrong with them"
            );
        }
        let (views, uncapped_probe_hresult) = if uncapped || wide_ok {
            let (tier, max_view_descriptors) = view_heap_caps(&host.device);
            if !wide_view_heap_fits_caps(tier, max_view_descriptors, UNCAPPED_VIEWS) {
                tracing::info!(
                    views = UNCAPPED_VIEWS,
                    resource_binding_tier = ?tier,
                    max_view_descriptors = ?max_view_descriptors,
                    "host shader-visible descriptor heap capped below wide size; skipping wide probe"
                );
                (PORTABLE_VIEWS, None)
            } else {
                match fits(UNCAPPED_VIEWS) {
                    Ok(()) => (UNCAPPED_VIEWS, None),
                    Err(error) => (PORTABLE_VIEWS, Some(error.code())),
                }
            }
        } else {
            (PORTABLE_VIEWS, None)
        };
        tracing::info!(
            views,
            missing_wide_variants,
            uncapped_probe_hresult = ?uncapped_probe_hresult,
            "host view heaps: hold {views} views, view indices are clamped to the null slot at the end from the first \
             shader on"
        );
        palmline_shader::emit::set_view_heap_limit(views - 1);
        let end = title_end(views);
        tracing::debug!(
            title_slots = end,
            "descriptor tables as lists of view slots: the title's slots end at {end}, a null slot; {SINGLES} single \
             slots and {STAGED} staged views follow"
        );
        palmline_shader::emit::set_view_title_limit(end);
    });
}

/// Whether a failed host heap make for `key` (branch, sampler, the title's
/// count, the size tried) has not been warned about yet: the first failure
/// of each warns, its retries (a second apart, `descriptor::Heap::host`)
/// log at debug, so a make that never succeeds does not warn once a second
/// for the whole run.
fn heap_make_failure_first(key: (u8, bool, u32, u32)) -> bool {
    static WARNED: std::sync::Mutex<Option<std::collections::HashSet<(u8, bool, u32, u32)>>> =
        std::sync::Mutex::new(None);
    WARNED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(key)
}

impl HostHeap {
    pub(crate) fn new(sampler: bool, count: u32) -> Option<Self> {
        let host = host()?;
        let kind = if sampler {
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER
        } else {
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV
        };
        let make = |count: u32| -> windows::core::Result<ID3D12DescriptorHeap> {
            // (A view heap's memory is in no pool of the account: the
            // system's figures around its making say what it takes.)
            if !sampler {
                host.log_video_memory(&format!("right before a view heap of {count} is made"));
            }
            // SAFETY: plain heap creation.
            let heap = unsafe {
                host.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: kind,
                        NumDescriptors: count,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
            };
            if !sampler {
                host.log_video_memory("right after that view heap is made");
            }
            heap
        };
        // A view heap: a null slot, the single slots and the staged views
        // past the title's.
        let extra = if sampler { 0 } else { 1 + SINGLES + STAGED };
        // A view heap ends at the null slot shaders clamp view indices to
        // (`probe_view_limit`), whatever the title's own count: the title's
        // slots, then the lists' ones, then null up to and with that slot.
        if !sampler {
            probe_view_limit();
        }
        let null = if sampler {
            0
        } else {
            palmline_shader::emit::view_heap_limit()
        };
        let (heap, count, size) = if sampler {
            // A sampler heap of the most a host takes, whatever the title's
            // count: shaders that pick a sampler by an index they compute
            // clamp it to 2,047 (`palmline_shader::emit::Shader::heap_handle`),
            // and an index past a smaller heap read what the host had after
            // it. Under vkd3d-proton that stopped the card (an MMU fault in
            // the draw of PS_DecorationBlend, whose title heap has 128
            // samplers; its breadcrumbs named the draw). The slots past the
            // title's hold a plain sampler. A title heap of more than that is
            // cut to it: a shader-visible sampler heap of more is no heap on
            // the host (D3D12's limit), and the title's slots past it are
            // not made (Kestrel-Next ef166ce, GPL-3.0-or-later).
            if count > SAMPLERS {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    tracing::warn!(count, "host sampler heap: the title's has more than 2,048 slots, the rest are not made")
                });
            }
            let count = count.min(SAMPLERS);
            let size = SAMPLERS;
            match make(size) {
                Ok(heap) => {
                    // SAFETY: a live heap; slots inside it.
                    unsafe {
                        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
                        let step = host.device.GetDescriptorHandleIncrementSize(kind) as usize;
                        let plain = D3D12_SAMPLER_DESC {
                            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            MaxLOD: f32::MAX,
                            MaxAnisotropy: 1,
                            ..Default::default()
                        };
                        for i in count..size {
                            host.device.CreateSampler(
                                &plain,
                                D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i as usize * step },
                            );
                        }
                    }
                    (heap, count, size)
                }
                Err(e) => {
                    if heap_make_failure_first((0, sampler, count, size)) {
                        tracing::warn!(error = %e, count, sampler, "host descriptor heap: not made");
                    } else {
                        tracing::debug!(error = %e, count, sampler, "host descriptor heap: not made");
                    }
                    return None;
                }
            }
        } else if null == 0 {
            match make(count + extra) {
                Ok(heap) => (heap, count, count + extra),
                Err(e) => {
                    if heap_make_failure_first((1, sampler, count, count + extra)) {
                        tracing::warn!(error = %e, count, sampler, "host descriptor heap: not made");
                    } else {
                        tracing::debug!(error = %e, count, sampler, "host descriptor heap: not made");
                    }
                    return None;
                }
            }
        } else {
            let size = null + 1;
            // The title's slots end where the translator was told.
            let end = title_end(size);
            if count > end && heap_make_failure_first((3, sampler, count, end)) {
                tracing::warn!(count, end, "host view heap: title slots past {end} read a null slot");
            }
            let fitted = count.min(end);
            match make(size) {
                Ok(heap) => (heap, fitted, size),
                Err(e) => {
                    if heap_make_failure_first((2, sampler, count, size)) {
                        tracing::warn!(error = %e, count, size, "host view heap: not made");
                    } else {
                        tracing::debug!(error = %e, count, size, "host view heap: not made");
                    }
                    return None;
                }
            }
        };
        // SAFETY: a live heap.
        let (cpu, step) = unsafe {
            (
                heap.GetCPUDescriptorHandleForHeapStart().ptr,
                host.device.GetDescriptorHandleIncrementSize(kind),
            )
        };
        tracing::debug!(count, sampler, "host descriptor heap: made");
        // SAFETY: a live shader-visible heap.
        let gpu = unsafe { heap.GetGPUDescriptorHandleForHeapStart().ptr };
        GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner()).push((
            gpu,
            u64::from(size) * u64::from(step),
            u64::from(step),
            sampler,
        ));
        let table = |what: &'static str| {
            (!sampler)
                .then(|| {
                    let bytes = u64::from(palmline_shader::emit::SLOT_STRIDES_COUNT) * 4;
                    // Read by shaders, only written by the CPU: in the card's
                    // memory, as the lists' scratch memory.
                    let made = host.card_mapped_buffer(crate::hostmem::Pool::Bind, bytes);
                    let (buffer, data) = match made {
                        Some(made) => made,
                        None => host.upload_buffer(crate::hostmem::Pool::Bind, bytes)?,
                    };
                    // SAFETY: the buffer's whole mapping; a live buffer.
                    let gpu = unsafe {
                        std::ptr::write_bytes(data, 0, bytes as usize);
                        buffer.GetGPUVirtualAddress()
                    };
                    crate::host::name(&buffer, || what.to_owned());
                    Some((buffer, gpu, data as usize))
                })
                .flatten()
        };
        let strides = table("element strides by view heap slot");
        let shifts = table("raw view shifts by view heap slot")
            .map(|(buffer, gpu, data)| (gpu, std::sync::Arc::new(Shifts::new(buffer, data as *mut u32))));
        // A view heap: [0, count) the title's, `title_null` null, the single
        // slots, the staged views, null to the end.
        let (dynamic, dynamic_base) = if sampler {
            (0, count)
        } else {
            let end = if null == 0 { count } else { title_end(size) };
            (SINGLES, end + 1)
        };
        let slots_end = if sampler { count } else { dynamic_base + SINGLES + STAGED };
        if !sampler && table_atomics() && slots_end > palmline_shader::emit::SLOT_STRIDES_COUNT {
            tracing::warn!(
                slots_end,
                table = palmline_shader::emit::SLOT_STRIDES_COUNT,
                "host view heap: its slots go past the table of strides; atomics through tables' views in \
                 the slots past it stay raw (PALMLINE_TABLE_ATOMICS)"
            );
        }
        // The dynamic slots that are never handed out: the heap view's, the
        // loop report's, and with `PALMLINE_AMD_BUFFER_SLOTS` the null buffer
        // views' (`HostHeap::null_buffers`).
        let null_buffers = !sampler && null_buffers_here(dynamic, dynamic_base);
        let fixed = if null_buffers {
            palmline_shader::emit::NULL_BUFFERS_PAST_HEAP_VIEW + palmline_shader::emit::NULL_BUFFERS.len() as u32
        } else if cfg!(feature = "diagnostics") && palmline_shader::emit::loop_report() {
            2
        } else {
            1
        };
        let mode = mode_from(std::env::var("PALMLINE_DESCRIPTOR_STRIPES").ok().as_deref());
        let stripes = Stripes::new(count as usize, mode);
        let h = HostHeap {
            heap,
            cpu,
            gpu,
            step,
            count,
            dynamic,
            dynamic_base,
            sampler,
            heap_view: Default::default(),
            made_locks: (0..stripes.len()).map(|_| MadeStripe(Mutex::default())).collect(),
            ahead_slot: AheadSlot::new(),
            stripes,
            made: (0..count as usize)
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            null_kind: (0..count as usize)
                .map(|_| std::sync::atomic::AtomicU8::new(if sampler { NULL_KIND_OTHER } else { NULL_KIND_DEFAULT_SRV }))
                .collect(),
            kept: Arc::new((0..slots_end).map(|_| Mutex::new(None)).collect()),
            buffer_users: Arc::default(),
            // (A view heap's first dynamic slot is the heap view's for good:
            // `HostHeap::heap_view`; with the loop report its second is
            // the report's, `crate::loopreport`.)
            next: Mutex::new((0, (0..dynamic).map(|at| at < fixed).collect())),
            free: std::sync::atomic::AtomicU32::new(dynamic.saturating_sub(fixed)),
            too_long: std::sync::atomic::AtomicU32::new(u32::MAX),
            strides_held: if strides.is_some() && crate::perf_flags::opt_view_mirror() {
                let len = (count as usize).min(palmline_shader::emit::SLOT_STRIDES_COUNT as usize);
                (0..len).map(|_| std::sync::atomic::AtomicU32::new(0)).collect()
            } else {
                Box::new([])
            },
            table_strides: strides
                .as_ref()
                .filter(|_| palmline_shader::emit::typed_table_atomics())
                .map(|s| std::sync::Arc::new(TableStrides::new(s.2 as *mut u32, count))),
            strides,
            shifts,
            buffers: Mutex::default(),
            is_buffer: (0..(count as usize).div_ceil(64))
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            buffer_held: (0..if sampler { 0 } else { (count as usize).div_ceil(64) })
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            changed: Mutex::default(),
            #[cfg(feature = "diagnostics")]
            null_why: (0..if sampler { 0 } else { slots_end })
                .map(|_| std::sync::atomic::AtomicU8::new(0))
                .collect(),
        };
        // A slot never written is undefined: shaders reading one (a slot
        // the title wrote in a way we do not know, or a table entry no
        // used-resource entry names) read a wild address. Every title slot
        // starts null instead (a sampler heap keeps the linear samplers
        // written past the title's slots above).
        let started = std::time::Instant::now();
        if let Err(e) = h.fill_null(kind, null_fill_count(sampler, count, size)) {
            tracing::warn!(error = %e, "host descriptor heap: its slots not made null");
        }
        tracing::debug!(ms = started.elapsed().as_millis(), "host descriptor heap: its slots made null");
        if null_buffers {
            h.null_buffers();
        }
        if !sampler {
            let shifts = h.shifts.as_ref().map(|s| s.1.clone());
            let strides = h.table_strides.clone();
            crate::descriptor::stage::use_region(&h.heap, h.cpu, h.step, dynamic_base + SINGLES, STAGED, shifts, strides);
            #[cfg(feature = "diagnostics")]
            crate::shows::heap(h.cpu, h.step, [dynamic_base, dynamic_base + SINGLES, slots_end]);
            #[cfg(feature = "diagnostics")]
            crate::loopreport::show(&h, dynamic_base);
        }
        Some(h)
    }

    /// Makes the first `total` slots null: one null slot in a CPU-side heap,
    /// doubled by copies to a block, the block copied over the heap.
    fn fill_null(&self, kind: D3D12_DESCRIPTOR_HEAP_TYPE, total: u32) -> windows::core::Result<()> {
        let block_size = null_fill_block_size(total);
        if block_size == 0 {
            return Ok(());
        }
        let Some(host) = host() else { return Ok(()) };
        // SAFETY: plain heap creation and copies inside live heaps.
        unsafe {
            let block: ID3D12DescriptorHeap =
                host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: block_size,
                    ..Default::default()
                })?;
            let start = block.GetCPUDescriptorHandleForHeapStart();
            let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + (i * self.step) as usize,
            };
            if self.sampler {
                null_sampler(start);
            } else {
                null_view(start);
            }
            let mut filled = 1;
            while filled < block_size {
                let n = filled.min(block_size - filled);
                host.device.CopyDescriptorsSimple(n, at(filled), start, kind);
                filled += n;
            }
            let mut done = 0;
            while done < total {
                let n = block_size.min(total - done);
                host.device.CopyDescriptorsSimple(n, self.cpu(done), start, kind);
                done += n;
            }
        }
        Ok(())
    }

    /// A plain point sampler at slot `index`, for sampler slots without a
    /// view.
    pub(super) fn null_sampler(&self, index: u32) {
        null_sampler(self.cpu(index));
    }
}

/// Whether a view heap whose dynamic slots are `dynamic` from `dynamic_base`
/// keeps the null buffer views (`palmline_shader::emit::NULL_BUFFERS`) past
/// the heap view's: with `PALMLINE_AMD_BUFFER_SLOTS` on, where its first
/// dynamic slot is the one translated shaders know
/// (`palmline_shader::emit::heap_view_slot`) and the slots are there.
fn null_buffers_here(dynamic: u32, dynamic_base: u32) -> bool {
    if !palmline_shader::emit::amd_buffer_slots() {
        return false;
    }
    let wanted = palmline_shader::emit::NULL_BUFFERS_PAST_HEAP_VIEW + palmline_shader::emit::NULL_BUFFERS.len() as u32;
    let fits = null_buffers_fit(dynamic, dynamic_base, palmline_shader::emit::heap_view_slot(), wanted);
    if !fits {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                dynamic,
                dynamic_base,
                heap_view_slot = palmline_shader::emit::heap_view_slot(),
                "host view heap: no null buffer views (PALMLINE_AMD_BUFFER_SLOTS) in a heap whose dynamic slots \
                 are not where translated shaders read them"
            );
        });
    }
    fits
}

/// [`null_buffers_here`]'s test: the first dynamic slot at `heap_view_slot`
/// and `wanted` dynamic slots or more.
fn null_buffers_fit(dynamic: u32, dynamic_base: u32, heap_view_slot: u32, wanted: u32) -> bool {
    dynamic_base == heap_view_slot && dynamic >= wanted
}

impl HostHeap {
    /// Makes the null buffer views (`palmline_shader::emit::NULL_BUFFERS`) in
    /// their slots past the heap view's: what a buffer access through a title
    /// slot that holds no buffer view reads instead
    /// (`palmline_shader::emit::null_buffer_slot`). The slots are never
    /// handed out.
    fn null_buffers(&self) {
        let first = self.dynamic_base + palmline_shader::emit::NULL_BUFFERS_PAST_HEAP_VIEW;
        for (k, view) in palmline_shader::emit::NULL_BUFFERS.into_iter().enumerate() {
            super::null_views::null_buffer_of(view, self.cpu(first + k as u32));
        }
        tracing::info!(
            first,
            "host view heap: null buffer views for buffer accesses through slots that hold no buffer view \
             (PALMLINE_AMD_BUFFER_SLOTS)"
        );
    }
}

#[cfg(test)]
#[test]
fn null_buffer_views_only_where_shaders_read_them() {
    assert!(null_buffers_fit(4096, 1000, 1000, 10));
    assert!(!null_buffers_fit(4096, 1001, 1000, 10));
    assert!(!null_buffers_fit(9, 1000, 1000, 10));
}

/// How many slots from the first `fill_null` makes null: a view heap's
/// every slot; a sampler heap's title slots only, as `count..size` already
/// holds the linear samplers written when the heap is made.
pub(crate) fn null_fill_count(sampler: bool, count: u32, size: u32) -> u32 {
    if sampler { count.min(size) } else { size }
}

/// The slots of `fill_null`'s CPU-side block: at most 64K, and no more than
/// it fills (a 2,048-slot sampler heap gets a 2,048-slot block).
pub(crate) fn null_fill_block_size(total: u32) -> u32 {
    total.min(1 << 16)
}

/// A plain point sampler at `at`.
fn null_sampler(at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(host) = host() else { return };
    let desc = D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        ..Default::default()
    };
    // SAFETY: a slot of a sampler heap of ours.
    unsafe { host.device.CreateSampler(&desc, at) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_heap_make_warns_once_per_kind() {
        let key = (99u8, true, 12345, 6789);
        assert!(heap_make_failure_first(key), "the first failure of a kind warns");
        assert!(!heap_make_failure_first(key), "a retry of the same make does not");
        assert!(heap_make_failure_first((99, true, 12345, 6790)), "a different make warns again");
        assert!(heap_make_failure_first((98, false, 12345, 6789)), "a different branch warns again");
    }

    /// A sampler heap's null fill stops at the title's slots, leaving the
    /// linear samplers after them; a view heap's covers it all. The block is
    /// no larger than the fill.
    #[test]
    fn null_fill_keeps_sampler_fallbacks_and_caps_the_block() {
        assert_eq!(null_fill_count(true, 128, 2048), 128);
        assert_eq!(null_fill_count(true, 0, 2048), 0);
        assert_eq!(null_fill_count(false, 1024, 131_072), 131_072);

        assert_eq!(null_fill_block_size(0), 0);
        assert_eq!(null_fill_block_size(128), 128);
        assert_eq!(null_fill_block_size(2048), 2048);
        assert_eq!(null_fill_block_size(1_000_000), 1 << 16);
    }

    /// Sampler heaps of fewer title slots than the host's size (the linear
    /// samplers after them), of exactly that size, and with no title slot,
    /// made with the debug layer on: the null fill of the title slots says
    /// nothing to the layer. Run alone: the host is made with the layer on.
    #[test]
    #[ignore = "requires D3D12 with the debug layer (Graphics Tools); run alone"]
    fn sampler_heaps_null_fill_their_title_slots_without_validation_messages() {
        // SAFETY: set before the host is made, on the one test thread that uses it.
        unsafe { std::env::set_var("PALMLINE_D3D12_DEBUG", "1") };
        let host = host().expect("a D3D12 host");
        let _ = host.log_messages();
        for count in [128, SAMPLERS, 0] {
            let heap = HostHeap::new(true, count).expect("a host sampler heap");
            assert_eq!(host.log_messages(), None, "sampler heap of {count} title slots");
            drop(heap);
        }
        // SAFETY: the device made above.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }
}

#[cfg(test)]
mod view_limit_tests {
    use super::{PORTABLE_VIEWS, UNCAPPED_VIEWS, wide_view_heap_fits_caps};
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_BINDING_TIER_1, D3D12_RESOURCE_BINDING_TIER_2, D3D12_RESOURCE_BINDING_TIER_3,
    };

    #[test]
    fn nvidia_tier3_one_million_cap_skips_wide_probe() {
        assert!(!wide_view_heap_fits_caps(
            Some(D3D12_RESOURCE_BINDING_TIER_3.0),
            Some(PORTABLE_VIEWS),
            UNCAPPED_VIEWS,
        ));
    }

    #[test]
    fn wide_tier3_cap_allows_wide_probe() {
        assert!(wide_view_heap_fits_caps(
            Some(D3D12_RESOURCE_BINDING_TIER_3.0),
            Some(UNCAPPED_VIEWS),
            UNCAPPED_VIEWS,
        ));
        assert!(wide_view_heap_fits_caps(
            Some(D3D12_RESOURCE_BINDING_TIER_3.0),
            Some(u32::MAX),
            UNCAPPED_VIEWS,
        ));
    }

    #[test]
    fn tier1_and_tier2_skip_wide_probe_when_options19_unavailable() {
        assert!(!wide_view_heap_fits_caps(
            Some(D3D12_RESOURCE_BINDING_TIER_1.0),
            None,
            UNCAPPED_VIEWS,
        ));
        assert!(!wide_view_heap_fits_caps(
            Some(D3D12_RESOURCE_BINDING_TIER_2.0),
            Some(0),
            UNCAPPED_VIEWS,
        ));
    }

    #[test]
    fn tier3_without_options19_keeps_fallback_probe() {
        assert!(wide_view_heap_fits_caps(
            Some(D3D12_RESOURCE_BINDING_TIER_3.0),
            None,
            UNCAPPED_VIEWS,
        ));
        assert!(wide_view_heap_fits_caps(None, Some(0), UNCAPPED_VIEWS));
    }
}
