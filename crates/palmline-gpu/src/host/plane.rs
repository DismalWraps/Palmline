//! The plane pass and the copy of a texture's twin, recorded by the host itself.

use std::sync::{Mutex, OnceLock};
use std::collections::VecDeque;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::host_list::HostList;
use super::{FINISHED, STARTED, host, transition};
use super::card::root_signature_from_params;

/// The pass that draws the twin of a depth plane into the plane: one
/// triangle over each mip of each slice, its pixel shader writing the
/// twin's texel as the depth, with the depth test "always" and no stencil
/// (the stencil plane is copied through a buffer and not touched here).
///
/// A 16-bit twin holds whole steps of 1/65535, and the depth written is
/// the step times the float nearest 1/65535 (0x37800080). That is how
/// The title's tiled lighting computes the depth of the
/// rectangles it then draws with the test "equal", one class of materials
/// a draw (all six of its vertex shaders multiply the class number by that
/// constant), so the pass and the draw give the host the same float, and
/// the host turns the same float into the same 24 bits. The step divided
/// by 65535 is another float for 512 of the 65,536 steps (none under 257),
/// and lands in another 24-bit step for 127 of them (none under 385).
pub(crate) const PLANE_CORNERS: &str = r#"
float4 corner(uint i : SV_VertexID) : SV_Position {
    return float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
}
"#;
pub(crate) const PLANE_STEPS: &str = r#"
Texture2DArray<uint> twin : register(t0);
float plane(float4 p : SV_Position) : SV_Depth {
    return float(twin.Load(int4(int2(p.xy), 0, 0))) * asfloat(0x37800080);
}
"#;
pub(crate) const PLANE_FLOATS: &str = r#"
Texture2DArray<float> twin : register(t0);
float plane(float4 p : SV_Position) : SV_Depth {
    return twin.Load(int4(int2(p.xy), 0, 0));
}
"#;

/// Views of twins the pass reads, in a heap of ours ([`PlaneSlots`]).
const PLANE_VIEWS: u32 = 256;

/// The pass's view slots. A view must last until its list has run, so a
/// slot taken for a list ([`PlaneSlotsLease`]) is out of circulation until
/// the list is reset, and then until every submission started by that
/// time has finished. Before, the slots were a plain ring (`next % 256`):
/// with many depth-plane copies over a long session it could come round
/// and overwrite a view a list still on the card was reading.
struct PlaneSlots {
    free: VecDeque<u32>,
    /// Slots given back, with the submission that must have finished
    /// before they are written again.
    pending: VecDeque<(u64, u32)>,
}

impl PlaneSlots {
    fn new(capacity: u32) -> Self {
        Self { free: (0..capacity).collect(), pending: VecDeque::new() }
    }

    /// Moves the slots whose submission has finished (`finished`) back to
    /// the free ones.
    fn reclaim(&mut self, finished: u64) {
        while let Some(&(fence, slot)) = self.pending.front() {
            if fence > finished {
                break;
            }
            self.pending.pop_front();
            self.free.push_back(slot);
        }
    }

    /// A free slot, `None` if every one is still in use.
    fn take(&mut self, finished: u64) -> Option<u32> {
        self.reclaim(finished);
        self.free.pop_front()
    }

    /// `slots` free again once submission `fence` has finished.
    fn release(&mut self, slots: impl IntoIterator<Item = u32>, fence: u64) {
        for slot in slots {
            self.pending.push_back((fence, slot));
        }
    }
}

/// Overflow counters of [`record_plane_pass`]: `[0]` overflow heaps made,
/// `[1]` subresources drawn through one.
pub(super) static PLANE_OVERFLOW: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// A shader-visible view heap made for one pass when every slot of
/// [`PLANE_VIEWS`] is still read by a list not yet run, so the rest of the
/// pass's subresources are drawn rather than left out.
struct PlaneOverflow {
    heap: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    /// Views written in it so far.
    used: u32,
    capacity: u32,
    #[cfg(feature = "diagnostics")]
    step: u32,
}

// SAFETY: D3D12 descriptor heaps are free-threaded.
unsafe impl Send for PlaneOverflow {}

#[cfg(feature = "diagnostics")]
impl Drop for PlaneOverflow {
    fn drop(&mut self) {
        for i in 0..self.used {
            let cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + (i * self.step) as usize };
            crate::shows::wrote(cpu, None, "a pass's overflow heap was retired");
        }
    }
}

/// The slots one [`record_plane_pass`] took, held by its list
/// ([`HostList::hold`]) until the list is reset; they are then given back
/// fenced at the last submission started, and an overflow heap is dropped
/// once every submission running then has finished.
struct PlaneSlotsLease {
    pass: &'static PlanePass,
    slots: Vec<u32>,
    overflow: Option<PlaneOverflow>,
}

impl Drop for PlaneSlotsLease {
    fn drop(&mut self) {
        if let Some(overflow) = self.overflow.take() {
            super::retiring::retire(overflow);
        }
        if self.slots.is_empty() {
            return;
        }
        let fence = STARTED.load(Ordering::SeqCst);
        let mut slots = self.pass.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.release(self.slots.drain(..), fence);
    }
}

/// What the pass draws with: the heap of its views of twins, and per kind
/// of twin (16-bit steps or floats) and depth format the root signature
/// and pipeline, made when first needed (`None`: the host refused).
struct PlanePass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    slots: Mutex<PlaneSlots>,
    made: Mutex<Vec<(bool, i32, Option<PlanePipeline>)>>,
}

/// The pass's root signature and pipeline for one kind of twin and one
/// depth format.
type PlanePipeline = (ID3D12RootSignature, ID3D12PipelineState);

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for PlanePass {}
// SAFETY: as above.
unsafe impl Sync for PlanePass {}

fn plane_pass() -> Option<&'static PlanePass> {
    static PASS: OnceLock<Option<PlanePass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: plain heap creation and queries.
        unsafe {
            let views: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: PLANE_VIEWS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()?;
            Some(PlanePass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: host.device.GetDescriptorHandleIncrementSize(kind),
                views,
                slots: Mutex::new(PlaneSlots::new(PLANE_VIEWS)),
                made: Mutex::default(),
            })
        }
    })
    .as_ref()
}

/// Compiles function `entry` of `source` for `target` with the system's
/// compiler, as the indirect-argument clamp is (`crate::indirect`).
pub(crate) fn compile(
    source: &str,
    entry: windows::core::PCSTR,
    target: windows::core::PCSTR,
) -> windows::core::Result<Vec<u8>> {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            windows::core::s!("palmline"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!("shaders of ours: one did not compile: {}", String::from_utf8_lossy(text));
        }
        return Err(e);
    }
    let code = code.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: the blob's own bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize())
    };
    Ok(bytes.to_vec())
}

impl PlanePass {
    /// The root signature and pipeline for a twin of 16-bit steps (`steps`)
    /// or of floats and the depth format `format`.
    fn pipeline(&self, steps: bool, format: DXGI_FORMAT) -> Option<PlanePipeline> {
        let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, pipeline)) = made.iter().find(|m| (m.0, m.1) == (steps, format.0)) {
            return pipeline.clone();
        }
        let pipeline = match Self::make(steps, format) {
            Ok(pipeline) => Some(pipeline),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    steps,
                    format = format.0,
                    "depth planes: no pipeline to draw one from its twin; such planes stay as they are"
                );
                None
            }
        };
        made.push((steps, format.0, pipeline.clone()));
        pipeline
    }

    fn make(steps: bool, format: DXGI_FORMAT) -> windows::core::Result<PlanePipeline> {
        use windows::core::s;
        let device = &host().ok_or_else(windows::core::Error::empty)?.device;
        let vs = compile(PLANE_CORNERS, s!("corner"), s!("vs_5_1"))?;
        let source = if steps { PLANE_STEPS } else { PLANE_FLOATS };
        let ps = compile(source, s!("plane"), s!("ps_5_1"))?;
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        };
        // SAFETY: `range` lives through serialization inside
        // `root_signature_from_params`; the PSO points at live data.
        unsafe {
            let range = D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 1,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
            };
            let param = D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            };
            let root = root_signature_from_params(device, &[param])?;
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                VS: code(&vs[..]),
                PS: code(&ps[..]),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                // Every texel is written; stencil stays off.
                DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                    DepthEnable: true.into(),
                    DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
                    DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                DSVFormat: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            let pipeline: ID3D12PipelineState = device.CreateGraphicsPipelineState(&desc)?;
            Ok((root, pipeline))
        }
    }
}

/// Records into `list` the pass that draws `plane`, the twin of the depth
/// plane of `depth`, into that plane: `depth` in the depth-write state,
/// `plane` readable by pixel shaders. The pass sets the list's descriptor
/// heap, graphics root signature, pipeline, depth target, viewport,
/// scissor and topology and puts none of them back: the list records
/// nothing of the title's after it, or has the title's state set again
/// (`HostList::pass_state_left`).
pub(super) fn record_plane_pass(
    host_list: &HostList,
    depth: &ID3D12Resource,
    plane: &ID3D12Resource,
) {
    let (Some(host), Some(pass)) = (host(), plane_pass()) else {
        return;
    };
    let list = &host_list.list;
    // SAFETY: live resources.
    let (of, twin) = unsafe { (depth.GetDesc(), plane.GetDesc()) };
    // An R16 typeless twin (53) holds steps, read as R16_UINT (57); an R32
    // typeless one floats, read as R32_FLOAT (41). The depth view names
    // the depth-stencil format of the texture's family (44: 45, 19: 20).
    let steps = twin.Format.0 == 53;
    let format = DXGI_FORMAT(match of.Format.0 {
        44 => 45,
        19 => 20,
        typed => typed,
    });
    let Some((root, pipeline)) = pass.pipeline(steps, format) else {
        return;
    };
    let slices = u32::from(of.DepthOrArraySize);
    let mips = u32::from(of.MipLevels);
    if slices == 0 || mips == 0 {
        return;
    }
    // Bind invariant descriptor heap, root signature, PSO and topology once
    // before the (slice, mip) loop instead of re-binding on every subresource.
    // SAFETY: an open list; the pass's heap, root signature and pipeline live
    // for the process.
    unsafe {
        list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        list.SetGraphicsRootSignature(&root);
        list.SetPipelineState(&pipeline);
        list.IASetPrimitiveTopology(
            windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4),
        );
    }
    let mut lease = PlaneSlotsLease { pass, slots: Vec::new(), overflow: None };
    let total = slices * mips;
    'draws: for slice in 0..slices {
        for mip in 0..mips {
            // Once in an overflow heap, the pass stays there: the list's heap
            // is set once at the switch.
            let (cpu, gpu) = if let Some(o) = lease.overflow.as_mut().filter(|o| o.used < o.capacity) {
                let at = o.used;
                o.used += 1;
                PLANE_OVERFLOW[1].fetch_add(1, Ordering::Relaxed);
                (o.cpu + (at * pass.step) as usize, o.gpu + u64::from(at * pass.step))
            } else if lease.overflow.is_some() {
                break 'draws;
            } else {
                let taken = pass.slots.lock().unwrap_or_else(|e| e.into_inner()).take(FINISHED.load(Ordering::Acquire));
                match taken {
                    Some(slot) => {
                        lease.slots.push(slot);
                        (pass.cpu + (slot * pass.step) as usize, pass.gpu + u64::from(slot * pass.step))
                    }
                    None => {
                        // Every slot is read by a list not yet run: the rest
                        // of the pass is drawn through a heap made for it
                        // rather than overwrite a view in use or be left out.
                        let left = total - (slice * mips + mip);
                        let Some(mut o) = plane_overflow(&host.device, left, pass.step) else {
                            static SAID: std::sync::Once = std::sync::Once::new();
                            SAID.call_once(|| {
                                tracing::warn!(
                                    slots = PLANE_VIEWS,
                                    "depth planes: every view slot of the plane pass is in use by a list not yet \
                                     run and no overflow heap could be made; the pass's draws are left out until \
                                     one is free (said once)"
                                );
                            });
                            break 'draws;
                        };
                        static SAID: std::sync::Once = std::sync::Once::new();
                        SAID.call_once(|| {
                            tracing::info!(
                                slots = PLANE_VIEWS,
                                "depth planes: every view slot of the plane pass is in use by a list not yet run; \
                                 the rest of a pass is drawn through a heap made for it (said once)"
                            );
                        });
                        PLANE_OVERFLOW[0].fetch_add(1, Ordering::Relaxed);
                        PLANE_OVERFLOW[1].fetch_add(1, Ordering::Relaxed);
                        o.used = 1;
                        // SAFETY: an open list; the heap lives until every
                        // submission running when the lease is dropped has
                        // finished.
                        unsafe { list.SetDescriptorHeaps(&[Some(o.heap.clone())]) };
                        let at = (o.cpu, o.gpu);
                        lease.overflow = Some(o);
                        at
                    }
                }
            };
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT(if steps { 57 } else { 41 }),
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_SRV {
                        MostDetailedMip: mip,
                        MipLevels: 1,
                        FirstArraySlice: slice,
                        ArraySize: 1,
                        ..Default::default()
                    },
                },
            };
            let target = D3D12_DEPTH_STENCIL_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D12_DEPTH_STENCIL_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_DSV {
                        MipSlice: mip,
                        FirstArraySlice: slice,
                        ArraySize: 1,
                    },
                },
                ..Default::default()
            };
            let Some(target) = host.dsv(depth, Some(&target), &[]) else {
                continue;
            };
            let (width, height) = ((of.Width >> mip).max(1) as u32, (of.Height >> mip).max(1));
            let cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu };
            let gpu = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu };
            // SAFETY: an open list; a slot of our heap; live resources and
            // objects (the pass's own live as long as the process).
            unsafe {
                host.device
                    .CreateShaderResourceView(plane, Some(&view), cpu);
                crate::shows::wrote(cpu, Some(plane), "as a pass's view of a plane");
                list.SetGraphicsRootDescriptorTable(0, gpu);
                list.OMSetRenderTargets(0, None, false, Some(&target));
                list.RSSetViewports(&[D3D12_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: width as f32,
                    Height: height as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]);
                list.RSSetScissorRects(&[RECT {
                    left: 0,
                    top: 0,
                    right: width as i32,
                    bottom: height as i32,
                }]);
                list.DrawInstanced(3, 1, 0, 0);
            }
            crate::resource::PLANES[0].fetch_add(1, Ordering::Relaxed);
        }
    }
    if !lease.slots.is_empty() || lease.overflow.is_some() {
        host_list.hold(Box::new(lease));
    }
}

/// A shader-visible view heap of `count` views for the rest of a plane
/// pass ([`PlaneOverflow`]); `None` where the host refused it.
fn plane_overflow(device: &ID3D12Device, count: u32, _step: u32) -> Option<PlaneOverflow> {
    // SAFETY: a valid description of a shader-visible view heap.
    let heap: ID3D12DescriptorHeap = unsafe {
        device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: count.max(1),
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })
    }
    .ok()?;
    // SAFETY: a live heap.
    let (cpu, gpu) = unsafe { (heap.GetCPUDescriptorHandleForHeapStart().ptr, heap.GetGPUDescriptorHandleForHeapStart().ptr) };
    Some(PlaneOverflow {
        heap,
        cpu,
        gpu,
        used: 0,
        capacity: count.max(1),
        #[cfg(feature = "diagnostics")]
        step: _step,
    })
}

/// Whether a barrier's `D3D12_BARRIER_SUBRESOURCE_RANGE` `sub` names every
/// subresource (`IndexOrFirstMipLevel == u32::MAX` with `NumMipLevels == 0`).
/// Per the D3D12 Enhanced Barriers specification, the remaining array and
/// plane fields are ignored when `NumMipLevels == 0`.
pub(crate) const fn is_all_subresources(sub: [u32; 6]) -> bool {
    sub[0] == crate::barriers::WHOLE[0] && sub[1] == 0
}

/// The subresources of a depth plane of `mips` by `slices` that a twin
/// copy of `sub` (a barrier's range, as the title gave it) names: an
/// index, every one for `u32::MAX`, or each mip and slice of a range. A
/// range's count may be `u32::MAX` (all that remain), so its end is
/// clamped to the shape, not added past it, as in `HostTexture::stated`;
/// an index or range outside the shape names none.
pub(crate) fn twin_copy_indices(sub: [u32; 6], mips: u32, slices: u32) -> Vec<u32> {
    let Some(count) = mips.checked_mul(slices) else {
        return Vec::new();
    };
    if sub[1] == 0 {
        return match sub[0] {
            u32::MAX => (0..count).collect(),
            index if index < count => vec![index],
            _ => Vec::new(),
        };
    }
    let mip_end = sub[0].saturating_add(sub[1]).min(mips);
    let slice_end = sub[2].saturating_add(sub[3]).min(slices);
    (sub[2]..slice_end).flat_map(|slice| (sub[0]..mip_end).map(move |mip| mip + slice * mips)).collect()
}

/// Records into `list` the copy of the subresources `sub` (a barrier's
/// range) of depth texture `depth` into its colour twin (`colour`) or of
/// the twin's into the depth texture, each side where a copy may read or
/// write it: textures of one size in one format family, which the host
/// copies as they are; or, for the twin of a stencil plane, that plane
/// alone and whole, through the twin's buffer.
pub(super) fn record_twin_copy(
    list: &ID3D12GraphicsCommandList,
    depth: &crate::resource::HostTexture,
    twin: &crate::resource::Twin,
    sub: [u32; 6],
    colour: bool,
) {
    let whole = is_all_subresources(sub);
    let [mips, slices, _] = depth.shape();
    let depth = &depth.texture;
    let (from, to) = if colour {
        (depth, &twin.colour.texture)
    } else {
        (&twin.colour.texture, depth)
    };
    crate::resource::TWINS[2 + usize::from(colour)].fetch_add(1, Ordering::Relaxed);
    // shortcut: the depth plane's twin is not given the plane (that is a
    // pass the other way: the plane read by a shader, the twin as its
    // target). The twin then lacks what draws and clears wrote to the
    // plane since shaders last wrote the twin. In the title
    // nothing writes that plane but the twin's pass (its 192 draws against
    // it only test), so the twin lacks nothing. Counted.
    if colour && twin.plane.is_some() {
        crate::resource::PLANES[1].fetch_add(1, Ordering::Relaxed);
    }
    let subresource = |texture: &ID3D12Resource, index: u32| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: index,
        },
    };
    let Some(through) = &twin.through else {
        // SAFETY: an open list and two live textures of one shape.
        unsafe {
            if whole {
                list.CopyResource(to, from);
            } else {
                // The depth plane's subresources (the twin has that plane
                // alone), none outside the texture: an index past it is an
                // invalid copy on the host.
                let plane = [sub[0], sub[1], sub[2], sub[3], 0, 1];
                for index in crate::resource::subresources_named(plane, [mips, slices, 1]) {
                    list.CopyTextureRegion(&subresource(to, index), 0, 0, 0, &subresource(from, index), None);
                }
            }
        }
        return;
    };
    // A stencil plane and its twin: each mip and slice of the plane goes
    // into the buffer, laid out as the host lays the plane out for copies,
    // and from the buffer into the other texture, whole subresources both
    // times. In the depth texture the stencil plane's subresources follow
    // the depth plane's; the twin has the one plane.
    let rows = &twin.through_rows;
    let planes = rows.len() as u32;
    if planes == 0 {
        return;
    }
    let (first_from, first_to) = if colour { (planes, 0) } else { (0, planes) };
    let placed = |row: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(through) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: *row,
        },
    };
    let (common, source, dest) = (
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    // SAFETY: an open list and live resources; the buffer was made as big
    // as these footprints, and rests in the common state between copies.
    unsafe {
        list.ResourceBarrier(&[transition(through, common, dest)]);
        for (i, row) in rows.iter().enumerate() {
            let index = first_from + i as u32;
            list.CopyTextureRegion(&placed(row), 0, 0, 0, &subresource(from, index), None);
        }
        list.ResourceBarrier(&[transition(through, dest, source)]);
        for (i, row) in rows.iter().enumerate() {
            let index = first_to + i as u32;
            list.CopyTextureRegion(&subresource(to, index), 0, 0, 0, &placed(row), None);
        }
        list.ResourceBarrier(&[transition(through, source, common)]);
    }
}

#[cfg(test)]
mod plane_slot_tests {
    use super::PlaneSlots;

    /// A slot is taken again only once the submission it was given back at
    /// has finished, and none is taken twice while in use.
    #[test]
    fn slots_come_back_only_after_their_submission_finished() {
        let mut slots = PlaneSlots::new(4);
        // All four taken; a fifth is refused instead of coming round to 0.
        assert_eq!(slots.take(10), Some(0));
        assert_eq!(slots.take(10), Some(1));
        assert_eq!(slots.take(10), Some(2));
        assert_eq!(slots.take(10), Some(3));
        assert_eq!(slots.take(10), None);
        // 0 and 1 given back at submission 12: not before it has finished.
        slots.release([0, 1], 12);
        assert_eq!(slots.take(11), None);
        assert_eq!(slots.take(12), Some(0));
        assert_eq!(slots.take(12), Some(1));
        assert_eq!(slots.take(12), None);
        slots.release([2, 3], 15);
        assert_eq!(slots.take(14), None);
        assert_eq!(slots.take(15), Some(2));
        assert_eq!(slots.take(15), Some(3));
        assert_eq!(slots.take(15), None);
    }
}
