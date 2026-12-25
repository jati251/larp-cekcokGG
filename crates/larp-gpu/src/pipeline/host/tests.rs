use super::*;

fn guard_shader(stage: &'static str, hash: &str) -> Arc<Shader> {
    Arc::new(Shader {
        stage,
        hash: hash.to_owned(),
        cull: false,
        container: Vec::new(),
        builder_spilled: OnceLock::new(),
        compile_started: Default::default(),
        translated: OnceLock::new(),
        unreplaced: OnceLock::new(),
        quad: OnceLock::new(),
    })
}

fn binding_stage(stores: bool) -> Stage {
    use larp_shader::emit::{SLOT_MEMORY, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, sites::SLOT_RTAS};
    let shader = guard_shader("pixel", "0000000000000000");
    let translated = Translated {
        host: larp_shader::emit::HostShader {
            stage: larp_shader::HwStage::Ps,
            dxil: vec![],
            user_data: vec![],
            samplers: vec![],
            static_samplers: vec![],
            root_cbvs: vec![],
            root_srvs: vec![],
            root_uavs: vec![],
            root_indexed_views: vec![],
            half_views: vec![],
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: vec![],
            slot_views: vec![],
            promoted_cbvs: vec![],
            promoted_srvs: vec![],
            promoted_table_srvs: vec![],
            promoted_bundle: 0,
            promoted_samplers: vec![],
            promoted_table_uavs: vec![],
            raw_uav_shift_base: 0,
            packed_shifts: false,
        },
        used: vec![],
        stores,
        stores_by_address: false,
        stores_images: false,
        threads: None,
        replaced: false,
        dxil: Default::default(),
        plan: OnceLock::new(),
    };
    let plan = translated.plan();
    assert!(shader.translated.set(Some(translated)).is_ok());
    Stage {
        shader,
        user_data: Some((0, 8)),
        root_cbvs: vec![(1, 1)],
        promoted_cbvs: vec![(2, 0, 2)],
        root_srvs: vec![
            (3, 3), (SLOT_RTAS, 4), (SLOT_TABLES, 5),
            (SLOT_SHIFTS, 6), (SLOT_STRIDES, 7), (SLOT_MEMORY, 8),
        ],
        promoted_srvs: vec![(0, 0, 0, 4, 9)],
        promoted_table_srvs: vec![(0, 0, 0, 11, 10)],
        promoted_bundle: Some(BundlePlan { param: 11, count: 2, entries: vec![(0, 0, 0, 0, 10)] }),
        root_uavs: vec![(1, 12)],
        promoted_table_uavs: vec![(0, 0, 0, 11, 13)],
        promoted_uav_bundle: Some(BundlePlan { param: 14, count: 2, entries: vec![] }),
        promoted_samplers: vec![(0, 0, 1, 15)],
        walks_listed: false,
        heap_structures: false,
        quad: false,
        fallback: false,
        lean: false,
        plan,
    }
}

#[test]
fn static_param_masks_use_final_indices_and_pipeline_wide_stores() {
    let read = binding_stage(false);
    let always = (1 << 1) | (1 << 2) | (1 << 4) | (1 << 5);
    let read_only = (1 << 3) | (1 << 9) | (1 << 10) | (1 << 11);
    assert_eq!(derive_static_param_masks(&[]), (0, 0));
    assert_eq!(derive_static_param_masks(std::slice::from_ref(&read)), (always | read_only, 1 << 4));
    let mut writer = binding_stage(true);
    writer.root_srvs = vec![(larp_shader::emit::sites::SLOT_RTAS + 1, 16)];
    assert_eq!(derive_static_param_masks(&[read, writer]), (always | (1 << 16), (1 << 4) | (1 << 16)));
}

#[test]
fn static_param_masks_cover_rs11_range_defaults_and_explicit_flags() {
    let mut masks = ParamMasks::default();
    for kind in [D3D12_DESCRIPTOR_RANGE_TYPE_SRV, D3D12_DESCRIPTOR_RANGE_TYPE_CBV] {
        masks.table(0, kind, D3D12_DESCRIPTOR_RANGE_FLAG_NONE);
        masks.table(1, kind, D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE);
        masks.table(2, kind, D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE);
        masks.table(3, kind, D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE);
        masks.table(4, kind, D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC);
        assert_eq!(masks.data, 0b11011);
        masks = ParamMasks::default();
    }
    let uav = D3D12_DESCRIPTOR_RANGE_TYPE_UAV;
    masks.table(0, uav, D3D12_DESCRIPTOR_RANGE_FLAG_NONE);
    masks.table(1, uav, D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE);
    masks.table(2, uav, D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC);
    masks.table(3, uav, D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE);
    masks.table(4, D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER, D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE);
    assert_eq!((masks.data, masks.rtas), (0b01100, 0));
}

#[test]
fn static_param_masks_never_wrap_oversized_root_indices() {
    let mut masks = ParamMasks::default();
    masks.mark(63, true);
    masks.mark(64, true);
    masks.mark(u32::MAX, false);
    assert_eq!((masks.data, masks.rtas), (1 << 63, 1 << 63));
}

#[test]
fn sun_tile_compute_guard_applies_across_vendors() {
    for hash in ["2f03a2df10503cef", "9991e29feaa26e3e"] {
        let shaders = [guard_shader("compute", hash)];
        assert!(sun_tile_lean_compute_guard(&shaders));
    }
}

#[test]
fn sun_tile_compute_guard_excludes_other_pipelines() {
    assert!(!sun_tile_lean_compute_guard(&[]));
    assert!(!sun_tile_lean_compute_guard(&[
        guard_shader("compute", "2f03a2df10503cef"),
        guard_shader("compute", "9991e29feaa26e3e"),
    ]));
    let other = [guard_shader("compute", "2f03a2df10503cee")];
    assert!(!sun_tile_lean_compute_guard(&other));
    for stage in ["vertex", "pixel", "mesh"] {
        for hash in ["2f03a2df10503cef", "9991e29feaa26e3e"] {
            assert!(!sun_tile_lean_compute_guard(&[guard_shader(stage, hash)]));
        }
    }
}

#[test]
fn root_budget_checks_cost_availability_and_replacements() {
    use LeanStages::{All, None as Normal, Pixel, Vertex};
    for cost in [63, 64, 65, 66] {
        for guard in [false, true] {
            let choose = |available: [bool; 2]| {
                Normal.retry(cost, guard, true, &[true, true], |i| available[i])
            };
            let over = guard && cost > 64;
            assert_eq!(choose([true, true]), over.then_some(Vertex));
            assert_eq!(choose([false, true]), over.then_some(Pixel));
            assert_eq!(choose([false, false]), None);
        }
    }
    assert_eq!(Pixel.retry(66, true, true, &[true, true], |i| i == 1), None);
    assert_eq!(Normal.retry(66, true, false, &[true], |_| true), Some(All));
    assert!(Vertex.can_fallback(false, 1, false, true));
    assert!(!Vertex.can_fallback(false, 1, true, true));
    assert!(!Vertex.can_fallback(true, 1, false, true));
    assert!(!Pixel.can_fallback(false, 1, false, true));
    assert!(!All.can_fallback(false, 0, false, true));
}

/// The retry chain `build` follows through `LeanStages::retry`, with
/// `dwords` standing in for the root signature each build would make.
fn root_budget_chain(promoted: &[bool], mesh: bool, dwords: impl Fn(LeanStages) -> u32) -> Vec<LeanStages> {
    let mut lean = LeanStages::None;
    let mut tried = vec![lean];
    while let Some(next) =
        lean.retry(dwords(lean), true, !mesh, promoted, |_| true)
    {
        assert!(tried.len() < 8, "root budget retries must end: {tried:?}");
        lean = next;
        tried.push(lean);
    }
    tried
}

#[test]
fn root_budget_retry_stops_at_the_first_stage_set_that_fits() {
    let max = larp_shader::emit::ROOT_SIGNATURE_DWORDS;
    let (none, vs, ps, all) = (LeanStages::None, LeanStages::Vertex, LeanStages::Pixel, LeanStages::All);
    // Each lean stage saves 2 DWORDs; the pipeline starts 2 over.
    let cost = |l: LeanStages| max + 2 - 2 * (l.of(0) as u32) - 2 * (l.of(1) as u32);
    // #2674: a mixed pipeline (only the vertex stage lean) is what fits.
    assert_eq!(root_budget_chain(&[true, true], false, cost), [none, vs]);
    // Losing the vertex stage's promotions is not enough: then the pixel's alone.
    let pixel_heavy = |l: LeanStages| max + 3 - (l.of(0) as u32) - 4 * (l.of(1) as u32);
    assert_eq!(root_budget_chain(&[true, true], false, pixel_heavy), [none, vs, ps]);
    // Neither alone fits: every stage.
    let both = |l: LeanStages| max + 3 - 2 * (l.of(0) as u32) - 2 * (l.of(1) as u32);
    assert_eq!(root_budget_chain(&[true, true], false, both), [none, vs, ps, all]);
    // Still over with everything lean: no further retry.
    assert_eq!(root_budget_chain(&[true, true], false, |_| max + 9), [none, vs, ps, all]);
    // Only the pixel stage has promotions: it alone, nothing left after it.
    // Mesh pipelines: every stage at once, as before.
    assert_eq!(root_budget_chain(&[false, true], false, |_| max + 9), [none, ps]);
    assert_eq!(root_budget_chain(&[true, true], true, |_| max + 9), [none, all]);
    // Within budget, or nothing promoted: built as is.
    assert_eq!(root_budget_chain(&[true, true], false, |_| max), [none]);
    assert_eq!(root_budget_chain(&[false, false], false, |_| max + 9), [none]);
}

#[test]
fn invalid_pso_can_retry_only_while_promotions_remain() {
    use windows::Win32::Foundation::{E_INVALIDARG, E_OUTOFMEMORY};
    assert!(retry_lean(true, &E_INVALIDARG.into()));
    assert!(!retry_lean(false, &E_INVALIDARG.into()));
    assert!(!retry_lean(true, &E_OUTOFMEMORY.into()));
}

// hodenbaer's #1498 controls for TokyoMkt's #1043 (CGBJ/VIctory).
#[test]
fn dual_source_blending_disables_only_unused_independent_targets() {
    let mut g = GraphicsState::default();
    g.targets.NumRenderTargets = 1;
    g.targets.RTFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    g.blend.IndependentBlendEnable = true.into();
    for target in &mut g.blend.RenderTarget {
        target.BlendEnable = true.into();
    }
    assert_eq!(host_blend(&g.blend, &g.targets), g.blend);
    for (field, factor) in [
        (0, D3D12_BLEND_SRC1_COLOR),
        (1, D3D12_BLEND_INV_SRC1_COLOR),
        (2, D3D12_BLEND_SRC1_ALPHA),
        (3, D3D12_BLEND_INV_SRC1_ALPHA),
    ] {
        let mut blend = g.blend;
        let t = &mut blend.RenderTarget[0];
        match field {
            0 => t.SrcBlend = factor,
            1 => t.DestBlend = factor,
            2 => t.SrcBlendAlpha = factor,
            _ => t.DestBlendAlpha = factor,
        }
        let mut expected = blend;
        for target in &mut expected.RenderTarget[1..] {
            target.BlendEnable = false.into();
        }
        let host = host_blend(&blend, &g.targets);
        assert_eq!(host, expected);
        assert_eq!(host_blend(&host, &g.targets), host);
    }
}

#[test]
fn dual_source_blending_preserves_other_states_and_integer_rules() {
    let mut g = GraphicsState::default();
    g.targets.NumRenderTargets = 1;
    g.targets.RTFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    g.blend.RenderTarget[0].DestBlend = D3D12_BLEND_INV_SRC1_COLOR;
    g.blend.RenderTarget[1].BlendEnable = true.into();
    g.blend.IndependentBlendEnable = true.into();
    assert_eq!(host_blend(&g.blend, &g.targets), g.blend);
    g.blend.RenderTarget[0].BlendEnable = true.into();
    g.blend.IndependentBlendEnable = false.into();
    assert_eq!(host_blend(&g.blend, &g.targets), g.blend);
    g.blend.IndependentBlendEnable = true.into();
    g.targets.RTFormats[1] = DXGI_FORMAT_R8G8B8A8_UNORM;
    for n in [0, 2] {
        g.targets.NumRenderTargets = n;
        assert_eq!(host_blend(&g.blend, &g.targets), g.blend);
    }
    g.targets.NumRenderTargets = 1;
    g.targets.RTFormats[0] = DXGI_FORMAT_R8_UINT;
    let mut expected = g.blend;
    expected.RenderTarget[0].BlendEnable = false.into();
    assert_eq!(host_blend(&g.blend, &g.targets), expected);

    // A shared blend for mixed integer and normalized targets on vkd3d-proton.
    g.targets.NumRenderTargets = 2;
    g.blend.IndependentBlendEnable = false.into();
    g.blend.RenderTarget[0].DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
    let host = host_blend(&g.blend, &g.targets);
    assert!(host.IndependentBlendEnable.as_bool());
    assert!(!host.RenderTarget[0].BlendEnable.as_bool());
    assert_eq!(host.RenderTarget[1], g.blend.RenderTarget[0]);
}

#[test]
fn pso_bind_trace_requires_a_positive_microsecond_threshold() {
    for raw in [None, Some(""), Some("  "), Some("0"), Some("-1"), Some("1.5"), Some("18446744073709551616")] {
        assert!(BindTrace::with_threshold(String::new(), parse_bind_trace_us(raw)).is_none(), "{raw:?}");
    }
    let trace = BindTrace::with_threshold("blob".into(), parse_bind_trace_us(Some(" 123\r"))).unwrap();
    assert_eq!(trace.threshold_us, 123);
    assert_eq!(trace.blob, "blob");
    assert!(!trace.prewarmed);
}

#[test]
fn pso_bind_trace_distinguishes_first_overlap_and_repeat_per_object() {
    let mut trace = BindTrace::with_threshold("same".into(), u64::MAX).unwrap();
    trace.prewarmed = true;
    let (class, _) = trace.measure(|| {
        std::thread::scope(|scope| {
            let other = scope.spawn(|| trace.measure(|| {}).0);
            assert_eq!(other.join().unwrap(), "concurrent_first");
        });
        assert_eq!(trace.measure(|| {}).0, "concurrent_first");
    });
    assert_eq!(class, "first");
    // Even an unreported first bind counts, including on a prewarmed PSO.
    assert_eq!(trace.measure(|| {}).0, "repeat");
    let recreated = BindTrace::with_threshold("same".into(), 1).unwrap();
    assert_eq!(recreated.measure(|| {}).0, "first");
}

#[test]
fn root_flags_deny_unused_stages() {
    let cs = root_flags(true, false, false, false, true);
    assert_eq!(
        cs,
        D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
            | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED
    );

    let ms_ps = root_flags(false, true, true, false, true);
    assert_eq!(ms_ps & D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    assert_ne!(ms_ps & D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    assert_ne!(ms_ps & D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    assert_eq!(ms_ps & D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    assert_eq!(ms_ps & D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);

    let vs_only = root_flags(false, false, false, false, true);
    assert_eq!(vs_only & D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    assert_ne!(vs_only & D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    assert_ne!(vs_only & D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);

    let vs_ia = root_flags(false, false, true, true, true);
    assert_ne!(vs_ia & D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    assert_eq!(vs_ia & D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    assert_ne!(vs_ia & D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS, D3D12_ROOT_SIGNATURE_FLAG_NONE);
}

#[test]
fn serialize_mesh_and_shared_sys_srv_root_signature() {
    let range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        BaseShaderRegister: u32::from(larp_shader::emit::SLOT_TABLES),
        RegisterSpace: ROOT_CBV_SPACE,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let params = [
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: USER_DATA_SPACE,
                    Num32BitValues: 8,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_MESH,
        },
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &range,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_MESH,
        },
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: u32::from(larp_shader::emit::SLOT_SHIFTS),
                    RegisterSpace: ROOT_CBV_SPACE,
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let mut flags = root_flags(false, true, true, false, true);
    // The test executable uses the system serializer. Older Windows 10
    // versions support mesh visibility but reject SM 6.6 heap indexing.
    // Probe those two flags alone so an invalid mesh layout still fails.
    let heap_flags = D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
        | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED;
    let probe = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 { Flags: heap_flags, ..Default::default() },
        },
    };
    // SAFETY: the empty signature has no parameter or sampler pointers to follow.
    if let Err(e) = unsafe { D3D12SerializeVersionedRootSignature(&probe, &mut None, None) } {
        assert_eq!(e.code(), windows::Win32::Foundation::E_INVALIDARG);
        flags &= !heap_flags;
    }
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: 0,
                pStaticSamplers: std::ptr::null(),
                Flags: flags,
            },
        },
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut error: Option<ID3DBlob> = None;
    // SAFETY: live stack description with valid pointers.
    let res = unsafe { D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut error)) };
    assert!(res.is_ok(), "root signature serialization failed: {res:?}");
    assert!(blob.is_some());
}

/// Builds a minimal DXBC container holding the given `(fourcc, data)` parts.
fn dxbc_container(parts: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let header_len = 32 + 4 * parts.len();
    let mut offsets = Vec::with_capacity(parts.len());
    let mut body = Vec::new();
    for (fourcc, data) in parts {
        offsets.push((header_len + body.len()) as u32);
        body.extend_from_slice(fourcc);
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
    }
    let total = (header_len + body.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(b"DXBC");
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&(parts.len() as u32).to_le_bytes());
    for off in offsets {
        out.extend_from_slice(&off.to_le_bytes());
    }
    out.extend_from_slice(&body);
    out
}

/// Builds an `ISG1`/`OSG1` part from `(name, index, sys_val, mask, rw_mask)`.
fn sig_part(elems: &[(&[u8], u32, u32, u8, u8)]) -> Vec<u8> {
    let base = 8u32;
    let mut strings_off = base + 32 * elems.len() as u32;
    let mut out = Vec::new();
    out.extend_from_slice(&(elems.len() as u32).to_le_bytes());
    out.extend_from_slice(&base.to_le_bytes());
    let mut string_buf = Vec::new();
    for (i, &(name, index, sys_val, mask, rw_mask)) in elems.iter().enumerate() {
        let name_at = strings_off + string_buf.len() as u32;
        string_buf.extend_from_slice(name);
        string_buf.push(0);
        out.extend_from_slice(&0u32.to_le_bytes()); // stream
        out.extend_from_slice(&name_at.to_le_bytes());
        out.extend_from_slice(&index.to_le_bytes());
        out.extend_from_slice(&sys_val.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes()); // float32
        out.extend_from_slice(&(i as u32).to_le_bytes()); // register
        out.push(mask);
        out.push(rw_mask);
        out.extend_from_slice(&[0u8; 2]);
        out.extend_from_slice(&0u32.to_le_bytes()); // min precision
    }
    strings_off = strings_off.wrapping_add(0);
    let _ = strings_off;
    out.extend_from_slice(&string_buf);
    out
}

#[test]
fn zero_gs_rect_vs_table_is_sorted() {
    assert!(ZERO_GS_RECT_VS.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn zero_gs_rect_eligibility_and_ps_incompatibility_checks() {
    let vs_tile = dxbc_container(&[
        (*b"ISG1", sig_part(&[(b"SV_VertexID", 0, 6, 1, 1), (b"SV_InstanceID", 0, 8, 1, 1)])),
        (*b"OSG1", sig_part(&[(b"SV_Position", 0, 1, 0xf, 0xf), (b"TEXCOORD", 0, 0, 0x3, 0x3)])),
    ]);
    let vs_with_vb = dxbc_container(&[
        (*b"ISG1", sig_part(&[(b"POSITION", 0, 0, 0x7, 0x3), (b"SV_VertexID", 0, 6, 1, 1)])),
        (*b"OSG1", sig_part(&[(b"SV_Position", 0, 1, 0xf, 0xf), (b"TEXCOORD", 0, 0, 0x3, 0x3)])),
    ]);
    let ps_uv = dxbc_container(&[(
        *b"ISG1",
        sig_part(&[(b"SV_Position", 0, 1, 0xf, 0xf), (b"TEXCOORD", 0, 0, 0x3, 0x3)]),
    )]);
    let ps_pos_only = dxbc_container(&[(*b"ISG1", sig_part(&[(b"SV_Position", 0, 1, 0xf, 0xf)]))]);
    let ps_prim_id = dxbc_container(&[(
        *b"ISG1",
        sig_part(&[(b"SV_Position", 0, 1, 0xf, 0xf), (b"SV_PrimitiveID", 0, 7, 1, 1)]),
    )]);
    let ps_bary = dxbc_container(&[(
        *b"ISG1",
        sig_part(&[(b"SV_Position", 0, 1, 0xf, 0xf), (b"SV_Barycentrics", 0, 23, 0x7, 0x7)]),
    )]);
    let ps_attr_at_vert = dxbc_container(&[
        (*b"ISG1", sig_part(&[(b"SV_Position", 0, 1, 0xf, 0xf)])),
        (*b"SFI0", 0x2_0000u64.to_le_bytes().to_vec()),
    ]);
    let ps_missing_attr = dxbc_container(&[(
        *b"ISG1",
        sig_part(&[(b"SV_Position", 0, 1, 0xf, 0xf), (b"TEXCOORD", 1, 0, 0x3, 0x3)]),
    )]);

    assert!(zero_gs_rect_eligible("e732a8b4bea4c0dd", true, &vs_tile, Some(&ps_uv)));
    assert!(zero_gs_rect_eligible("25ebc92075b62822", true, &vs_tile, Some(&ps_pos_only)));
    assert!(zero_gs_rect_eligible("1d7b30217b395cd8", true, &vs_tile, None));
    assert!(!zero_gs_rect_eligible("e732a8b4bea4c0dd", false, &vs_tile, Some(&ps_uv)));
    assert!(!zero_gs_rect_eligible("0000000000000000", true, &vs_tile, Some(&ps_uv)));
    assert!(!zero_gs_rect_eligible("e732a8b4bea4c0dd", true, &vs_with_vb, Some(&ps_uv)));
    assert!(!zero_gs_rect_eligible("e732a8b4bea4c0dd", true, &vs_tile, Some(&ps_prim_id)));
    assert!(!zero_gs_rect_eligible("e732a8b4bea4c0dd", true, &vs_tile, Some(&ps_bary)));
    assert!(!zero_gs_rect_eligible("e732a8b4bea4c0dd", true, &vs_tile, Some(&ps_attr_at_vert)));
    assert!(!zero_gs_rect_eligible("e732a8b4bea4c0dd", true, &vs_tile, Some(&ps_missing_attr)));
}

#[test]
fn depth_tested_geometry_classifies_world_and_shadow_passes() {
    // Default has DepthEnable=true but DXGI_FORMAT_UNKNOWN -> fullscreen/no-depth pass (sync).
    let mut g = GraphicsState::default();
    assert!(!g.is_depth_tested_geometry());

    // Depth-only / shadow pass (NumRenderTargets = 0, D32_FLOAT) -> sync so static shadow caches never drop casters.
    g.depth_format = DXGI_FORMAT_D32_FLOAT;
    assert!(!g.is_depth_tested_geometry());

    // Depth-tested world geometry (NumRenderTargets = 1, D32_FLOAT) -> async.
    g.targets.NumRenderTargets = 1;
    assert!(g.is_depth_tested_geometry());

    // Fullscreen lighting / post-process / UI with DepthEnable=false -> sync.
    g.depth.DepthEnable = false.into();
    assert!(!g.is_depth_tested_geometry());
}

fn push_input(g: &mut GraphicsState, name: &str, index: u32, format: DXGI_FORMAT, slot: u32, offset: u32) {
    let cname = CString::new(name).unwrap();
    g.names.push(cname);
    let ptr = g.names.last().unwrap().as_ptr();
    g.inputs.push(D3D12_INPUT_ELEMENT_DESC {
        SemanticName: PCSTR(ptr.cast()),
        SemanticIndex: index,
        Format: format,
        InputSlot: slot,
        AlignedByteOffset: offset,
        InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
        InstanceDataStepRate: 0,
    });
}

fn feed_subobject<T: Copy>(g: &mut GraphicsState, kind: u32, data: T) -> bool {
    let mut buf = vec![0u8; 4 + std::mem::size_of::<T>()];
    buf[..4].copy_from_slice(&kind.to_ne_bytes());
    unsafe {
        buf.as_mut_ptr().add(4).cast::<T>().write_unaligned(data);
        g.read(kind, buf.as_ptr())
    }
}

fn feed_input_layout(g: &mut GraphicsState, elements: Option<&[D3D12_INPUT_ELEMENT_DESC]>) -> bool {
    #[repr(C)]
    struct InputLayoutSubobject {
        kind: u32,
        _pad: u32,
        layout: D3D12_INPUT_LAYOUT_DESC,
    }
    let layout = match elements {
        Some(elements) => D3D12_INPUT_LAYOUT_DESC {
            pInputElementDescs: elements.as_ptr(),
            NumElements: elements.len() as u32,
        },
        None => D3D12_INPUT_LAYOUT_DESC {
            pInputElementDescs: std::ptr::null(),
            NumElements: 0,
        },
    };
    let subobject = InputLayoutSubobject { kind: 12, _pad: 0, layout };
    unsafe { g.read(12, std::ptr::from_ref(&subobject).cast()) }
}

#[test]
fn graphics_state_describe_matches_legacy_format() {
    let default_state = GraphicsState::default();
    assert_eq!(default_state.describe(), default_state.describe_legacy());

    let mut custom = GraphicsState::default();
    custom.depth_bounds = true;
    custom.sample_mask = 0x0F0F_00FF;
    custom.rasterizer.CullMode = D3D12_CULL_MODE_NONE;
    custom.depth.DepthEnable = false.into();
    custom.targets.NumRenderTargets = 2;
    custom.targets.RTFormats[0] = DXGI_FORMAT_R16G16B16A16_FLOAT;
    custom.targets.RTFormats[1] = DXGI_FORMAT_R8G8B8A8_UNORM;
    custom.depth_format = DXGI_FORMAT_D32_FLOAT;
    custom.samples = DXGI_SAMPLE_DESC { Count: 4, Quality: 1 };
    custom.strip_cut = D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_0xFFFF;
    custom.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    push_input(&mut custom, "POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0);
    assert_eq!(custom.describe(), custom.describe_legacy());

    push_input(&mut custom, "TEXCOORD", 1, DXGI_FORMAT_R16G16_FLOAT, 1, 12);
    push_input(&mut custom, "COLOR\"SPECIAL", 0, DXGI_FORMAT_R8G8B8A8_UNORM, 0, 24);
    custom.described.take();
    assert_eq!(custom.describe(), custom.describe_legacy());
    assert_eq!(custom.describe().as_ptr(), custom.describe().as_ptr());
}

#[test]
fn graphics_state_read_invalidates_cached_describe() {
    let mut state = GraphicsState::default();
    let initial = state.describe().to_owned();
    assert_eq!(initial, state.describe_legacy());

    assert!(feed_subobject(&mut state, 9, 0x0F0F_00FFu32));
    let after_mask = state.describe().to_owned();
    assert_ne!(after_mask, initial);
    assert_eq!(after_mask, state.describe_legacy());

    assert!(feed_subobject(&mut state, 14, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE.0));
    let after_topology = state.describe().to_owned();
    assert_ne!(after_topology, after_mask);
    assert_eq!(after_topology, state.describe_legacy());

    let mut depth1 = state.depth1();
    depth1.DepthBoundsTestEnable = true.into();
    depth1.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
    assert!(feed_subobject(&mut state, 21, depth1));
    let after_depth = state.describe().to_owned();
    assert_ne!(after_depth, after_topology);
    assert_eq!(after_depth, state.describe_legacy());

    let name = CString::new("POSITION").unwrap();
    let elements = [D3D12_INPUT_ELEMENT_DESC {
        SemanticName: PCSTR(name.as_ptr().cast()),
        SemanticIndex: 0,
        Format: DXGI_FORMAT_R32G32B32_FLOAT,
        InputSlot: 0,
        AlignedByteOffset: 0,
        InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
        InstanceDataStepRate: 0,
    }];
    assert!(feed_input_layout(&mut state, Some(&elements)));
    let after_inputs = state.describe().to_owned();
    assert_ne!(after_inputs, after_depth);
    assert_eq!(after_inputs, state.describe_legacy());
    assert_eq!(state.describe().as_ptr(), state.describe().as_ptr());
}

#[test]
fn graphics_state_read_unknown_kind_after_mutation_invalidates_describe() {
    let mut state = GraphicsState::default();
    let initial = state.describe().to_owned();
    assert_eq!(initial, state.describe_legacy());

    assert!(feed_subobject(&mut state, 17, DXGI_SAMPLE_DESC { Count: 4, Quality: 1 }));
    assert!(!feed_subobject(&mut state, 999, 0u32));
    let after_unknown = state.describe().to_owned();
    assert_ne!(after_unknown, initial);
    assert_eq!(after_unknown, state.describe_legacy());

    assert!(feed_subobject(&mut state, 13, D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_0xFFFF.0));
    assert!(!feed_input_layout(&mut state, None));
    let after_null_layout = state.describe().to_owned();
    assert_ne!(after_null_layout, after_unknown);
    assert_eq!(after_null_layout, state.describe_legacy());
}

#[test]
fn table_srv_range_flags_keep_buffer_bounds_checks() {
    let fixed = D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE;
    let volatile = D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE;
    let bounds = D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS;
    for (shapes, stores, want) in [
        (&[2u8][..], false, fixed),
        (&[2][..], true, volatile),
        (&[0x82, 7, 4][..], false, fixed),
        (&[11][..], false, fixed | bounds),
        (&[10][..], true, volatile | bounds),
        (&[0x8A][..], false, fixed | bounds),
        (&[2, 5, 0x8A, 7][..], true, volatile | bounds),
        (&[][..], false, fixed),
    ] {
        assert_eq!(table_srv_range_flags(shapes.iter().copied(), stores), want, "{shapes:?} {stores}");
    }
    let all = table_srv_range_flags([2, 10, 11], true) | table_srv_range_flags([2, 10, 11], false);
    assert_eq!(all & D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE, D3D12_DESCRIPTOR_RANGE_FLAG_NONE);
    assert_eq!(all & D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC, D3D12_DESCRIPTOR_RANGE_FLAG_NONE);
}

#[test]
fn root_param_dwords_count_as_d3d12_does() {
    let range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 24,
        BaseShaderRegister: 0,
        RegisterSpace: larp_shader::emit::PROMOTED_TABLE_SRV_SPACE,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let constants = |n: u32| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: n },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let descriptor = |kind| D3D12_ROOT_PARAMETER1 {
        ParameterType: kind,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: 0,
                RegisterSpace: 1,
                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let table = |r: &D3D12_DESCRIPTOR_RANGE1| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 { NumDescriptorRanges: 1, pDescriptorRanges: r },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    assert_eq!(root_param_dwords(&[]), 0);
    let params = [
        constants(20),
        descriptor(D3D12_ROOT_PARAMETER_TYPE_CBV),
        descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV),
        descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV),
        table(&range),
        table(&range),
    ];
    assert_eq!(root_param_dwords(&params), 20 + 2 + 2 + 2 + 1 + 1);
    let full = [constants(60), descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV), descriptor(D3D12_ROOT_PARAMETER_TYPE_CBV)];
    assert_eq!(root_param_dwords(&full), larp_shader::emit::ROOT_SIGNATURE_DWORDS);
    let over = [constants(60), descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV), descriptor(D3D12_ROOT_PARAMETER_TYPE_CBV), table(&range)];
    assert!(root_param_dwords(&over) > larp_shader::emit::ROOT_SIGNATURE_DWORDS);
}

#[test]
fn root_key_distinguishes_table_descriptor_counts() {
    let r1 = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        BaseShaderRegister: 20,
        RegisterSpace: larp_shader::emit::PROMOTED_TABLE_SRV_SPACE,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let r14 = D3D12_DESCRIPTOR_RANGE1 { NumDescriptors: 14, ..r1 };
    let k1 = RootParamKey::Table1 {
        range_type: r1.RangeType.0,
        reg: r1.BaseShaderRegister,
        space: r1.RegisterSpace,
        count: r1.NumDescriptors,
        flags: r1.Flags.0,
        vis: D3D12_SHADER_VISIBILITY_ALL.0,
    };
    let k14 = RootParamKey::Table1 {
        range_type: r14.RangeType.0,
        reg: r14.BaseShaderRegister,
        space: r14.RegisterSpace,
        count: r14.NumDescriptors,
        flags: r14.Flags.0,
        vis: D3D12_SHADER_VISIBILITY_ALL.0,
    };
    assert_ne!(k1, k14);
}
