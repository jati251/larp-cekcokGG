use super::*;

/// A minimal translated program: what these decisions weigh is which result the program
/// carries, not what it holds.
fn host_shader() -> HostShader {
    HostShader {
        stage: HwStage::Cs,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        promoted_cbvs: Vec::new(),
        promoted_srvs: Vec::new(),
        promoted_table_srvs: Vec::new(),
        promoted_bundle: 0,
        promoted_samplers: Vec::new(),
        promoted_table_uavs: Vec::new(),
        raw_uav_shift_base: 0,
        packed_shifts: false,
    }
}

/// What the lane-pair capture keeps: a refusal naming a descriptor read only as data
/// ([`lower::ONLY_DATA`]) -- the one refusal [`emit`] retries with
/// [`lower::with_measured_descriptors`] -- at the place it was refused at. Every other
/// refusal names nothing that retry acts on, and a success refuses nothing, so neither
/// is kept.
#[test]
fn lane_pair_capture_keeps_only_data_at_its_place() {
    let data_refused = Err(ShaderError::Unsupported {
        offset: 0x2F,
        what: lower::ONLY_DATA,
    });
    assert_eq!(
        lane_pair_data_refusal(&data_refused),
        Some((0x2F, lower::ONLY_DATA)),
        "the data refusal is kept, at the place it was refused at",
    );
    // Another refusal names nothing the retry acts on.
    let other_refused = Err(ShaderError::Unsupported {
        offset: 0x18,
        what: lower::MASK_ELSEWHERE,
    });
    assert_eq!(
        lane_pair_data_refusal(&other_refused),
        None,
        "a refusal naming anything else is not kept",
    );
    // A success refuses nothing.
    let done = Ok((host_shader(), Some(32)));
    assert_eq!(lane_pair_data_refusal(&done), None, "a success refuses nothing");
}

/// The final form's own refusal, for the [`settled`] tests.
fn own_refusal() -> Result<HostShader, ShaderError> {
    Err(ShaderError::Unsupported {
        offset: 0x18,
        what: lower::MASK_ELSEWHERE,
    })
}

/// The final result with the lane-pair refusal preferred: the [`lower::ONLY_DATA`]
/// refusal stands in for the final form's own refusal -- [`emit`] retries it
/// alone, and `MEASURED` is set only there -- at the place the lane-pair form was
/// refused at. Everything else stands as it is.
#[test]
fn settled_prefers_the_lane_pair_data_refusal() {
    let paired = Some((0x2F, lower::ONLY_DATA));
    // The retry acts on the lane-pair refusal, so it is the one that stands.
    assert_eq!(
        settled(own_refusal(), paired),
        Err(ShaderError::Unsupported {
            offset: 0x2F,
            what: lower::ONLY_DATA,
        }),
        "the lane-pair data refusal stands, at its own place",
    );
    // With no lane-pair refusal, the final form's own refusal stands as it is.
    assert_eq!(
        settled(own_refusal(), None),
        own_refusal(),
        "with nothing to prefer, the final form's refusal stands",
    );
    // A success is never stood in for.
    assert_eq!(settled(Ok(host_shader()), paired), Ok(host_shader()), "a success stands");
    // The retry acts on an `Unsupported` refusal alone: any other result stands as it is.
    assert_eq!(
        settled::<HostShader>(
            Err(ShaderError::Isa {
                offset: 0x4,
                reason: "bad isa",
            }),
            paired,
        ),
        Err(ShaderError::Isa {
            offset: 0x4,
            reason: "bad isa",
        }),
        "a refusal that is not `Unsupported` stands",
    );
}
#[test]
fn emit_forms_preserves_only_data_refusal_for_measured_retry() {
    let paired = Some(Err(ShaderError::Unsupported {
        offset: 0x2F,
        what: lower::ONLY_DATA,
    }));
    assert_eq!(
        paired_or_refused(Ok(host_shader()), paired, 0x1234, true),
        Err(ShaderError::Unsupported {
            offset: 0x2F,
            what: lower::ONLY_DATA,
        }),
        "emit_forms must preserve the paired form data-only refusal for the measured retry",
    );
}

#[test]
fn emit_forms_keeps_wave64_fallback_when_lane_pair_data_is_refused() {
    let paired = Some(Err(ShaderError::Unsupported {
        offset: 0x2F,
        what: lower::ONLY_DATA,
    }));
    let result = paired_or_refused(Ok(host_shader()), paired, 0x1234, false);
    assert!(matches!(result, Ok(shader) if shader.stage == HwStage::Cs));
}
