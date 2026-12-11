//! No mesh pipeline stays bound on a host list behind its draws on an Intel card
//! (`PALMLINE_MESH_REST`, [`crate::arc::mesh_rest_on`]). From TrustNo1's Darner build
//! (`DARNER_MESH_REST`, public since rel10, as in his build rel14b with the Intel Arc B580
//! fixes), whose comments say: the Arc B580 hung (`DXGI_ERROR_DEVICE_HUNG`, now and then a page
//! fault at a small address) on the first big frame of the world whenever a mesh pipeline stayed
//! bound on a list while copies, clears, dispatches or barriers were recorded after it. No mesh
//! draw was needed, a trivial synthetic mesh pipeline did the same, and the more mesh binds a
//! frame had, the likelier the hang: the driver's, not the title's. GPL-3.0.
//!
//! So a host list that has a mesh pipeline bound gets a plain vertex pipeline (the rest
//! pipeline) and its empty root signature in its place ([`leave`]) before the next title call
//! records into it (`crate::list`), before the layer records its own work into it, and before it
//! closes (`crate::host::HostList::close`). The next draw or dispatch binds its own pipeline,
//! root signature and root arguments again (`crate::draw::State::host_graphics_lost`). Darner's
//! `bind` mode; its later `sig`, `pso`, `draw` and `MESH_RUN` are not taken.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::s;

/// A vertex shader alone, with an empty root signature; its one point would be outside the
/// clip volume, and it never draws.
const SOURCE: &str = r#"
[RootSignature("")]
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(2, 2, 2, 1); }
"#;

/// The rest pipeline and its root signature.
struct Rest {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Rest {}
// SAFETY: as above.
unsafe impl Sync for Rest {}

/// Rests recorded since the start.
static RESTS: AtomicU64 = AtomicU64::new(0);

/// The rest pipeline, made on first use; `None` if it cannot be made (said once).
fn rest() -> Option<&'static Rest> {
    static REST: OnceLock<Option<Rest>> = OnceLock::new();
    REST.get_or_init(|| {
        let made = crate::host::host().ok_or_else(windows::core::Error::empty).and_then(|h| make(&h.device));
        match made {
            Ok(rest) => Some(rest),
            Err(e) => {
                tracing::warn!(error = %e, "PALMLINE_MESH_REST: no rest pipeline could be made; mesh pipelines stay bound");
                None
            }
        }
    })
    .as_ref()
}

fn make(device: &ID3D12Device) -> windows::core::Result<Rest> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the calls; the blob's bytes live while it
    // does, and the description borrows the root signature and the blob only for the call.
    unsafe {
        D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("mesh_rest"), None, None, s!("vs"), s!("vs_5_1"), 0, 0, &mut code, None)?;
        let vs = code.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(vs.GetBufferPointer().cast::<u8>(), vs.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.GetBufferPointer(), BytecodeLength: vs.GetBufferSize() },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_POINT,
            NumRenderTargets: 0,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let pso = device.CreateGraphicsPipelineState(&desc)?;
        Ok(Rest { root, pso })
    }
}

/// If a mesh pipeline is bound on `list` (an open host list) and the rest is on: the rest
/// pipeline and its root signature are bound in its place, and the list notes that its graphics
/// pipeline and root signature changed (`crate::arc::OnList::take_rested`). True if a rest was
/// recorded.
pub(crate) fn leave(list: &crate::host::HostList) -> bool {
    if !list.arc.take_mesh_bound() || !crate::arc::mesh_rest_on() {
        return false;
    }
    let Some(rest) = rest() else {
        return false;
    };
    // SAFETY: an open list and live objects.
    unsafe {
        list.list.SetGraphicsRootSignature(&rest.root);
        list.list.SetPipelineState(&rest.pso);
    }
    list.arc.rested();
    if RESTS.fetch_add(1, Ordering::Relaxed) == 0 {
        tracing::info!("PALMLINE_MESH_REST: a mesh pipeline was unbound before other work; the next are the same way");
    }
    true
}
