use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{E_ABORT, E_INVALIDARG, E_OUTOFMEMORY};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;

use super::{Fallback, GraphicsState, with_rect_fallback};

/// A state with one input element per record: `[semantic_index, format,
/// input_slot, aligned_byte_offset, input_slot_class, instance_data_step_rate]`.
fn state_with(fields: &[[u32; 6]]) -> GraphicsState {
    let names: Vec<_> = fields
        .iter()
        .map(|f| std::ffi::CString::new(format!("SEM{}", f[0])).unwrap())
        .collect();
    let mut graphics = GraphicsState::default();
    graphics.set_input_layout(names, fields.iter().copied());
    graphics
}

const PER_VERTEX: u32 = 0;

#[test]
fn elements_keeps_the_offsets_of_valid_records() {
    // A 4-byte format at offset 16, then an appended 4-byte element: the
    // offsets the pre-fix code produced must be the ones it still produces.
    let graphics = state_with(&[
        [0, 41, 0, 16, PER_VERTEX, 0],
        [1, 41, 0, u32::MAX, PER_VERTEX, 0],
    ]);
    let elements = graphics.elements();
    assert_eq!(elements.len(), 2);
    assert_eq!(elements[0].offset, 16);
    assert_eq!(elements[1].offset, 20);
    assert_eq!(elements[0].slot, 0);
    assert_eq!(elements[1].slot, 0);
}

#[test]
fn elements_saturates_the_running_offset_near_u32_max() {
    // A record with AlignedByteOffset = u32::MAX - 1 and a 4-byte format,
    // then an appended element: pre-fix the running offset panicked in
    // debug and wrapped to 2 in release, so the appended element read
    // offset 2; it must now saturate at u32::MAX.
    let graphics = state_with(&[
        [0, 41, 0, u32::MAX - 1, PER_VERTEX, 0],
        [1, 41, 0, u32::MAX, PER_VERTEX, 0],
    ]);
    let elements = graphics.elements();
    assert_eq!(elements.len(), 2);
    assert_eq!(elements[0].offset, u32::MAX - 1);
    assert_eq!(elements[1].offset, u32::MAX);
}

/// What a creation does: made, refused by the host, or passed over
/// because its blob is on disk (`super::super::blobs::unless_on_disk`).
#[derive(Clone, Copy)]
enum Outcome {
    Made,
    Refused,
    OutOfMemory,
    DeviceRemoved,
    PassedOver,
}

/// Runs [`with_rect_fallback`] with creations that end as `outcomes`, in
/// order; returns how it ended, the stages asked for, and the retries.
fn run(gs: bool, outcomes: &[Outcome]) -> (Fallback<u32>, Vec<bool>, u32) {
    // Like `super::super::blobs::passed_over`: about the last creation.
    let passed = Cell::new(false);
    let asked = RefCell::new(Vec::new());
    let retries = Cell::new(0);
    let made = with_rect_fallback(
        gs,
        |with_gs| {
            let mut asked = asked.borrow_mut();
            let outcome = outcomes[asked.len()];
            asked.push(with_gs);
            passed.set(matches!(outcome, Outcome::PassedOver));
            match outcome {
                Outcome::Made => Ok(7),
                Outcome::Refused => Err(E_INVALIDARG.into()),
                Outcome::OutOfMemory => Err(E_OUTOFMEMORY.into()),
                Outcome::DeviceRemoved => Err(DXGI_ERROR_DEVICE_REMOVED.into()),
                Outcome::PassedOver => Err(E_ABORT.into()),
            }
        },
        || passed.get(),
        || retries.set(retries.get() + 1),
    );
    (made, asked.into_inner(), retries.get())
}

#[test]
fn the_fallback_without_the_geometry_stage_passed_over_is_not_refused() {
    // The geometry stage refused, the pipeline without it on disk: a warm
    // start, nothing for the host to refuse.
    let (made, asked, retries) = run(true, &[Outcome::Refused, Outcome::PassedOver]);
    assert!(matches!(made, Fallback::PassedOver), "{made:?}");
    assert_eq!(asked, [true, false]);
    assert_eq!(retries, 1);
}

#[test]
fn a_pipeline_passed_over_with_the_geometry_stage_is_not_tried_without_it() {
    let (made, asked, retries) = run(true, &[Outcome::PassedOver]);
    assert!(matches!(made, Fallback::PassedOver), "{made:?}");
    assert_eq!(asked, [true]);
    assert_eq!(retries, 0);
}

#[test]
fn a_geometry_stage_the_host_refuses_falls_back_without_it() {
    let (made, asked, retries) = run(true, &[Outcome::Refused, Outcome::Made]);
    assert!(matches!(made, Fallback::Made(7, false)), "{made:?}");
    assert_eq!(asked, [true, false]);
    assert_eq!(retries, 1);
}

#[test]
fn refused_with_and_without_the_geometry_stage_is_refused() {
    let (made, asked, _) = run(true, &[Outcome::Refused, Outcome::Refused]);
    assert!(
        matches!(made, Fallback::Refused(ref e) if e.code() == E_INVALIDARG),
        "{made:?}"
    );
    assert_eq!(asked, [true, false]);
}

#[test]
fn a_pipeline_made_with_the_geometry_stage_keeps_it() {
    let (made, asked, retries) = run(true, &[Outcome::Made]);
    assert!(matches!(made, Fallback::Made(7, true)), "{made:?}");
    assert_eq!(asked, [true]);
    assert_eq!(retries, 0);
}

#[test]
fn without_a_geometry_stage_a_refusal_is_not_retried() {
    let (made, asked, retries) = run(false, &[Outcome::Refused]);
    assert!(matches!(made, Fallback::Refused(_)), "{made:?}");
    assert_eq!(asked, [false]);
    assert_eq!(retries, 0);
    let (made, ..) = run(false, &[Outcome::PassedOver]);
    assert!(matches!(made, Fallback::PassedOver), "{made:?}");
}

/// `host_blend_for` (larpcity/larp 3498f26, gamingwithhomie; #3990 by Zum0DePapaya).
mod host_blend_tests {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    use super::super::host_blend_for;

    const ALL: u8 = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;

    /// A target's blend as plain values, to compare two descriptions.
    fn target(t: &D3D12_RENDER_TARGET_BLEND_DESC) -> (bool, bool, [i32; 7], u8) {
        (
            t.BlendEnable.as_bool(),
            t.LogicOpEnable.as_bool(),
            [
                t.SrcBlend.0,
                t.DestBlend.0,
                t.BlendOp.0,
                t.SrcBlendAlpha.0,
                t.DestBlendAlpha.0,
                t.BlendOpAlpha.0,
                t.LogicOp.0,
            ],
            t.RenderTargetWriteMask,
        )
    }

    fn same(a: &D3D12_BLEND_DESC, b: &D3D12_BLEND_DESC) -> bool {
        a.AlphaToCoverageEnable.as_bool() == b.AlphaToCoverageEnable.as_bool()
            && a.IndependentBlendEnable.as_bool() == b.IndependentBlendEnable.as_bool()
            && (0..8).all(|i| target(&a.RenderTarget[i]) == target(&b.RenderTarget[i]))
    }

    /// A blend description with one description per target, the others as D3D12's defaults.
    fn per_target() -> D3D12_BLEND_DESC {
        D3D12_BLEND_DESC { IndependentBlendEnable: true.into(), ..Default::default() }
    }

    fn targets(formats: &[DXGI_FORMAT]) -> D3D12_RT_FORMAT_ARRAY {
        let mut t = D3D12_RT_FORMAT_ARRAY { NumRenderTargets: formats.len() as u32, ..Default::default() };
        t.RTFormats[..formats.len()].copy_from_slice(formats);
        t
    }

    /// The blend `host_blend_for` gives a masked target on Intel: on, `0 * source + 1 *
    /// destination` for colour and alpha, every channel written.
    fn is_noop(t: &D3D12_RENDER_TARGET_BLEND_DESC) -> bool {
        t.BlendEnable.as_bool()
            && !t.LogicOpEnable.as_bool()
            && t.SrcBlend == D3D12_BLEND_ZERO
            && t.DestBlend == D3D12_BLEND_ONE
            && t.BlendOp == D3D12_BLEND_OP_ADD
            && t.SrcBlendAlpha == D3D12_BLEND_ZERO
            && t.DestBlendAlpha == D3D12_BLEND_ONE
            && t.BlendOpAlpha == D3D12_BLEND_OP_ADD
            && t.RenderTargetWriteMask == ALL
    }

    /// #3990's case: one description per target, the first masked.
    #[test]
    fn intel_zero_write_mask_uses_noop_blend() {
        let mut blend = per_target();
        blend.RenderTarget[0].RenderTargetWriteMask = 0;
        blend.RenderTarget[1].RenderTargetWriteMask = ALL;
        let t = targets(&[DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM]);

        let intel = host_blend_for(&blend, &t, true);
        assert!(is_noop(&intel.RenderTarget[0]));
        // The target that is written keeps its own blend.
        assert_eq!(target(&intel.RenderTarget[1]), target(&blend.RenderTarget[1]));
        assert!(intel.IndependentBlendEnable.as_bool());

        let other = host_blend_for(&blend, &t, false);
        assert!(same(&other, &blend));
    }

    /// One description for every target, masked: each target gets its own copy, and only
    /// those that are no integer targets (and are targets of the pipeline) get the blend.
    #[test]
    fn intel_shared_description_is_split_per_target() {
        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0].RenderTargetWriteMask = 0;
        let t = targets(&[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8_UINT, DXGI_FORMAT_R11G11B10_FLOAT]);

        let intel = host_blend_for(&blend, &t, true);
        assert!(intel.IndependentBlendEnable.as_bool());
        assert!(is_noop(&intel.RenderTarget[0]));
        assert!(is_noop(&intel.RenderTarget[2]));
        // The integer target stays masked, with no blend (D3D12 allows none there).
        assert_eq!(intel.RenderTarget[1].RenderTargetWriteMask, 0);
        assert!(!intel.RenderTarget[1].BlendEnable.as_bool());
        // Past the pipeline's targets: the title's description, as copied.
        for i in 3..8 {
            assert_eq!(target(&intel.RenderTarget[i]), target(&blend.RenderTarget[0]), "target {i}");
        }

        assert!(same(&host_blend_for(&blend, &t, false), &blend));
    }

    /// Without a masked target that is no integer one, an Intel host's description is the
    /// one every host gets.
    #[test]
    fn intel_without_a_masked_target_is_as_any_host() {
        // Every target written.
        let mut written = D3D12_BLEND_DESC::default();
        written.RenderTarget[0].RenderTargetWriteMask = ALL;
        written.RenderTarget[0].BlendEnable = true.into();
        let t = targets(&[DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT]);
        assert!(same(&host_blend_for(&written, &t, true), &written));
        assert!(same(&host_blend_for(&written, &t, false), &written));

        // A masked integer target only.
        let mut masked = per_target();
        masked.RenderTarget[0].RenderTargetWriteMask = ALL;
        masked.RenderTarget[1].RenderTargetWriteMask = 0;
        let t = targets(&[DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8_UINT]);
        assert!(same(&host_blend_for(&masked, &t, true), &masked));

        // A masked description beyond the pipeline's targets.
        let mut beyond = per_target();
        beyond.RenderTarget[0].RenderTargetWriteMask = ALL;
        beyond.RenderTarget[1].RenderTargetWriteMask = 0;
        let t = targets(&[DXGI_FORMAT_R8G8B8A8_UNORM]);
        assert!(same(&host_blend_for(&beyond, &t, true), &beyond));

        // No targets at all (a depth-only pipeline).
        let none = D3D12_BLEND_DESC::default();
        assert!(same(&host_blend_for(&none, &targets(&[]), true), &none));
    }

    /// What every host got before the Intel flag: blending off on integer targets, and
    /// nothing else changed, whatever the write masks; with the flag both rules apply.
    #[test]
    fn integer_targets_lose_blending_on_every_host() {
        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0].BlendEnable = true.into();
        blend.RenderTarget[0].SrcBlend = D3D12_BLEND_SRC_ALPHA;
        blend.RenderTarget[0].DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
        blend.RenderTarget[0].RenderTargetWriteMask = ALL;
        let t = targets(&[DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8_UINT]);

        for intel in [false, true] {
            let host = host_blend_for(&blend, &t, intel);
            assert!(host.IndependentBlendEnable.as_bool(), "intel={intel}");
            assert_eq!(target(&host.RenderTarget[0]), target(&blend.RenderTarget[0]), "intel={intel}");
            assert!(!host.RenderTarget[1].BlendEnable.as_bool(), "intel={intel}");
            assert_eq!(host.RenderTarget[1].RenderTargetWriteMask, ALL, "intel={intel}");
        }

        // Both at once on Intel: a masked colour target beside a blended integer one.
        let mut both = per_target();
        both.RenderTarget[0].RenderTargetWriteMask = 0;
        both.RenderTarget[1].BlendEnable = true.into();
        both.RenderTarget[1].RenderTargetWriteMask = ALL;
        let host = host_blend_for(&both, &t, true);
        assert!(is_noop(&host.RenderTarget[0]));
        assert!(!host.RenderTarget[1].BlendEnable.as_bool());
        let host = host_blend_for(&both, &t, false);
        assert_eq!(target(&host.RenderTarget[0]), target(&both.RenderTarget[0]));
        assert!(!host.RenderTarget[1].BlendEnable.as_bool());
    }
}

#[test]
fn amd_root_optimizations_stay_off_for_non_amd() {
    assert!(!super::constants_first(false));
    assert!(!super::deny_unused_stages(false));
}

#[test]
fn denied_stages_deny_absent_graphics_stages_and_keep_geometry() {
    use windows::Win32::Graphics::Direct3D12::*;

    let always_denied = D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS;

    let vs_ps = super::denied_stages(&[D3D12_SHADER_VISIBILITY_VERTEX, D3D12_SHADER_VISIBILITY_PIXEL]);
    assert_eq!(
        vs_ps,
        always_denied | D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS
    );
    assert_eq!(vs_ps & D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);

    let ms_ps = super::denied_stages(&[D3D12_SHADER_VISIBILITY_MESH, D3D12_SHADER_VISIBILITY_PIXEL]);
    assert_eq!(
        ms_ps,
        always_denied | D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS
    );

    let vs_only = super::denied_stages(&[D3D12_SHADER_VISIBILITY_VERTEX]);
    assert_eq!(
        vs_only,
        always_denied
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS
    );

    let ms_only = super::denied_stages(&[D3D12_SHADER_VISIBILITY_MESH]);
    assert_eq!(
        ms_only,
        always_denied
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS
    );
}

#[test]
fn root_cost_counts_constants_tables_and_views_per_stage() {
    use windows::Win32::Graphics::Direct3D12::*;

    let range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let params = [
        // 4 dwords for VS
        super::user_data_param(4, D3D12_SHADER_VISIBILITY_VERTEX),
        // 2 dwords (root SRV) for VS
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_VERTEX,
        },
        // 6 dwords for PS
        super::user_data_param(6, D3D12_SHADER_VISIBILITY_PIXEL),
        // 1 dword (descriptor table) for PS
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &range,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        },
        // 2 dwords (root CBV) visible to ALL
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: 1,
                    RegisterSpace: 0,
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    // Total = 4 + 2 + 6 + 1 + 2 = 15.
    // Max stage = ALL (2) + max(VS=6, PS=7) = 9.
    assert_eq!(super::root_cost(&params), (15, 9));
}

#[test]
fn user_data_param_targets_user_data_space_b0_with_stage_visibility() {
    use windows::Win32::Graphics::Direct3D12::*;

    let p = super::user_data_param(8, D3D12_SHADER_VISIBILITY_PIXEL);
    assert_eq!(p.ParameterType, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS);
    assert_eq!(p.ShaderVisibility, D3D12_SHADER_VISIBILITY_PIXEL);
    // SAFETY: `ParameterType` is `32BIT_CONSTANTS`.
    let c = unsafe { p.Anonymous.Constants };
    assert_eq!(c.ShaderRegister, 0);
    assert_eq!(c.RegisterSpace, palmline_shader::emit::USER_DATA_SPACE);
    assert_eq!(c.Num32BitValues, 8);
}

#[test]
fn hoisted_user_data_takes_the_first_root_indices_in_stage_order() {
    use windows::Win32::Graphics::Direct3D12::*;

    let mut params = Vec::new();
    let at = super::hoist_user_data(
        &mut params,
        &[(4, D3D12_SHADER_VISIBILITY_VERTEX), (0, D3D12_SHADER_VISIBILITY_PIXEL), (6, D3D12_SHADER_VISIBILITY_PIXEL)],
    );
    assert_eq!(at, [Some((0, 4)), None, Some((1, 6))]);
    assert_eq!(params.len(), 2);
    for (p, (dwords, visibility)) in params.iter().zip([(4, D3D12_SHADER_VISIBILITY_VERTEX), (6, D3D12_SHADER_VISIBILITY_PIXEL)]) {
        assert_eq!(p.ParameterType, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS);
        assert_eq!(p.ShaderVisibility, visibility);
        // SAFETY: `ParameterType` is `32BIT_CONSTANTS`.
        assert_eq!(unsafe { p.Anonymous.Constants.Num32BitValues }, dwords);
    }
}

#[test]
fn device_loss_never_drops_the_geometry_stage_to_retry() {
    let (made, asked, retries) = run(true, &[Outcome::DeviceRemoved, Outcome::Made]);
    assert!(matches!(made, Fallback::Refused(e) if e.code() == DXGI_ERROR_DEVICE_REMOVED));
    assert_eq!(asked, [true]);
    assert_eq!(retries, 0);
}

#[test]
fn rectangle_oom_keeps_the_existing_fallback() {
    let (made, asked, retries) = run(true, &[Outcome::OutOfMemory, Outcome::Made]);
    assert!(matches!(made, Fallback::Made(7, false)), "{made:?}");
    assert_eq!(asked, [true, false]);
    assert_eq!(retries, 1);
}

#[test]
fn root_descriptor_flags_marks_only_read_only_layer_srvs_static_and_serializes() {
    use windows::Win32::Graphics::Direct3D12::*;

    // Provably read-only layer root SRVs (`SLOT_STRIDES`, `SLOT_SHIFTS`) get
    // DATA_STATIC_WHILE_SET_AT_EXECUTE.
    for slot in [
        palmline_shader::emit::SLOT_STRIDES,
        palmline_shader::emit::SLOT_SHIFTS,
    ] {
        assert_eq!(
            super::root_descriptor_flags(D3D12_ROOT_PARAMETER_TYPE_SRV, slot),
            D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
        );
    }
    // Title root CBVs stay DATA_VOLATILE (256B-aligned CBVs can bind GPU-owned
    // mutable `shadow.buffer` memory across cached `Sent` bindings).
    for slot in [0u8, 1, 7, 15] {
        assert_eq!(
            super::root_descriptor_flags(D3D12_ROOT_PARAMETER_TYPE_CBV, slot),
            D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE
        );
    }
    // `SLOT_MEMORY` (concurrently mutated shared CPU directory), title root SRVs,
    // and RTAS root SRVs stay DATA_VOLATILE.
    for slot in [
        0u8,
        3,
        palmline_shader::emit::SLOT_MEMORY,
        palmline_shader::emit::sites::SLOT_RTAS,
        palmline_shader::emit::sites::SLOT_RTAS + 1,
    ] {
        assert_eq!(
            super::root_descriptor_flags(D3D12_ROOT_PARAMETER_TYPE_SRV, slot),
            D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE
        );
    }
    // All UAVs stay DATA_VOLATILE (never static), even if a UAV ever shared a
    // numeric slot with `SLOT_STRIDES` or `SLOT_SHIFTS`.
    for slot in [
        0u8,
        palmline_shader::emit::SLOT_STRIDES,
        palmline_shader::emit::SLOT_SHIFTS,
        palmline_shader::emit::SLOT_FAULTS,
        palmline_shader::emit::sites::SLOT_RT_COUNTS,
        crate::rt::SLOT_POOL,
    ] {
        assert_eq!(
            super::root_descriptor_flags(D3D12_ROOT_PARAMETER_TYPE_UAV, slot),
            D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE
        );
    }

    // Verify D3D12SerializeVersionedRootSignature accepts a combined root signature
    // containing static layer SRVs, volatile CBV, volatile title/memory SRV, and volatile UAV.
    let params = [
        (D3D12_ROOT_PARAMETER_TYPE_CBV, 0u8),
        (D3D12_ROOT_PARAMETER_TYPE_SRV, palmline_shader::emit::SLOT_STRIDES),
        (D3D12_ROOT_PARAMETER_TYPE_SRV, palmline_shader::emit::SLOT_SHIFTS),
        (D3D12_ROOT_PARAMETER_TYPE_SRV, palmline_shader::emit::SLOT_MEMORY),
        (D3D12_ROOT_PARAMETER_TYPE_SRV, 1u8),
        (D3D12_ROOT_PARAMETER_TYPE_UAV, palmline_shader::emit::SLOT_FAULTS),
    ]
    .map(|(kind, slot)| D3D12_ROOT_PARAMETER1 {
        ParameterType: kind,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: u32::from(slot),
                RegisterSpace: 1,
                Flags: super::root_descriptor_flags(kind, slot),
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    });
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
                ..Default::default()
            },
        },
    };
    let mut blob = None;
    let mut err = None;
    // SAFETY: valid versioned root signature description on stack.
    let res = unsafe { D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut err)) };
    assert!(res.is_ok(), "root signature serialization failed: {res:?}");
    assert!(blob.is_some());
}

/// The 24-bit depth standing in for the title's 16-bit one counts a bias
/// step 256 times smaller: the constant bias is scaled to stay as deep, the
/// slope-scaled one is not, and the pipelines so made are named apart from
/// the 24-bit ones' (at the switch's default: the test process sets no
/// `PALMLINE_D16_BIAS`).
#[test]
fn a_16_bit_depths_bias_is_scaled_for_the_24_bit_one_standing_in() {
    if std::env::var_os("PALMLINE_D16_BIAS").is_some() {
        return;
    }
    let with = |format: u32| {
        let mut g = GraphicsState::default();
        g.rasterizer.DepthBias = 4;
        g.rasterizer.SlopeScaledDepthBias = 1.5;
        let mut subobject = [0u8; 8];
        subobject[4..].copy_from_slice(&format.to_le_bytes());
        // SAFETY: a whole depth-format subobject.
        assert!(unsafe { g.read(16, subobject.as_ptr()) });
        g
    };
    let d16 = with(118);
    assert_eq!(d16.depth_format.0, 45);
    assert_eq!((d16.host_rasterizer().DepthBias, d16.host_rasterizer().SlopeScaledDepthBias), (1024, 1.5));
    let d24 = with(45);
    assert_eq!((d24.host_rasterizer().DepthBias, d24.host_rasterizer().SlopeScaledDepthBias), (4, 1.5));
    assert!(d16.describe().ends_with(" d16") && !d24.describe().contains(" d16"));
    let mut most = with(119);
    most.rasterizer.DepthBias = i32::MAX;
    assert_eq!(most.host_rasterizer().DepthBias, i32::MAX);
    let mut least = with(120);
    least.rasterizer.DepthBias = i32::MIN;
    assert_eq!(least.host_rasterizer().DepthBias, i32::MIN);
}
