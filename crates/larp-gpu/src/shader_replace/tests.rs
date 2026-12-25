use super::{File, ReplacementHash, Replacements, SHADOW, key, retired};
use std::sync::OnceLock;

#[test]
fn facial_rig_requires_wave64_on_wine_and_the_portable_heap_layout() {
    use super::face_rig_supported;
    assert!(face_rig_supported(true, true, 64, 999_999, 606_783));
    for (amd, wine, wave, null, heap_view) in [
        (false, true, 64, 999_999, 606_783),
        (true, false, 64, 999_999, 606_783),
        (true, true, 32, 999_999, 606_783),
        (true, true, 0, 999_999, 606_783),
        (true, true, 64, 0, 1),
        (true, true, 64, 2_097_151, 1_703_935),
        (true, true, 64, 999_999, 606_782),
    ] {
        assert!(!face_rig_supported(amd, wine, wave, null, heap_view));
    }
}

fn packaged_dir() -> std::path::PathBuf {
    std::env::var_os("LARP_SHADER_REPLACE").map(std::path::PathBuf::from).unwrap_or_else(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist/vodka-win64/shader-replace")
    })
}

// #1107: verify the actual DXIL and its fixed bindings even on a
// build machine where the Radeon/Wine replacement stays inactive.
#[test]
#[ignore = "requires the unpacked release or LARP_SHADER_REPLACE"]
fn packaged_facial_rig_uses_only_user_data_and_the_table_srv() {
    let replacements = super::read(&packaged_dir(), true).expect("read packaged shader replacements");
    let file = replacements.files.get(&super::FACE_RIG).expect("packaged CS_FormulaOperation");
    let mut bindings: Vec<_> = file.bindings
        .iter()
        .map(|b| (b.kind, b.space, b.lower, b.upper, b.structure()))
        .collect();
    bindings.sort_unstable();
    let tables = u32::from(super::SLOT_TABLES);
    assert_eq!(
        bindings,
        [
            (2, super::USER_DATA_SPACE, 0, 0, false),
            (4, super::ROOT_CBV_SPACE, tables, tables, false),
        ]
    );
    assert!(file.views.is_empty() && !file.heap && file.interface.is_none());
}

// Packaging checks file names and digests. Also run both actual files
// through the runtime parser and selector for the system in #894.
#[test]
#[ignore = "requires the unpacked Windows release from scripts/build-release.ps1"]
fn packaged_shadow_variant_for_blackwell_616_92() {
    let dir = packaged_dir();
    let replacements = super::read(&dir, true).expect("read packaged shader replacements");
    let selected = |revision| {
        let umd = (32u64 << 48) | (16u64 << 16) | revision;
        crate::vendor::HostPolicy::defaults(
            crate::vendor::Vendor::Nvidia, 0, "NVIDIA GeForce RTX 5060 Ti", false, || Some(umd),
        ).shadow_od
    };
    let name = "191ecaed66eea3b1.compute.dxil";
    let guarded = replacements.active(SHADOW, selected(1692));
    let normal = replacements.active(SHADOW, selected(2147)).expect("load standard shader");
    assert_eq!(normal.path, dir.join(name));
    // Pin both DXC 1.8.2502.11 release fixtures independently of the
    // selection logic. A stale allowlist must fail the structured case.
    match normal.bytes.len() {
        40_636 => {
            assert_eq!(normal.bytes[4..20], 0x81e6d9bcb4e0885803ea1292e87484a3u128.to_be_bytes());
            assert_eq!(guarded.expect("structured shader").path, normal.path);
            assert_eq!(replacements.identity(selected(1692)), replacements.identity(selected(2147)));
            assert!(replacements.shadow_od.get().is_none());
        }
        173_416 => {
            assert_eq!(normal.bytes[4..20], 0xdb878502998aab18dab0af2f90bd33b4u128.to_be_bytes());
            // v0.6.3 shipped the flat shader without a sidecar. Exercise
            // both that layout and the later guarded package.
            let sidecar = dir.join("nvidia-od").join(name);
            if sidecar.try_exists().unwrap() {
                let guarded = guarded.expect("load distinct legacy sidecar");
                assert_eq!(guarded.path, sidecar);
                assert_eq!(guarded.bytes.len(), 513_544);
                assert_eq!(guarded.bytes[4..20], 0xbf21455fd9183d724ac2c858e484a221u128.to_be_bytes());
            } else {
                assert!(guarded.is_none());
            }
            assert_ne!(replacements.identity(selected(1692)), replacements.identity(selected(2147)));
            check_rejected_shadow_variants(&normal.bytes, name);
        }
        size => panic!("unexpected shadow fixture ({size} bytes), verify compiler version"),
    }
}

fn check_rejected_shadow_variants(legacy: &[u8], name: &str) {
    let dir = std::env::temp_dir().join(format!("larp-shadow-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(dir.join("nvidia-od")).unwrap();
    std::fs::write(dir.join(name), legacy).unwrap();
    let mut skipped = None;
    for bytes in [None, Some(legacy), Some(&b"not DXIL"[..])] {
        if let Some(data) = bytes {
            std::fs::write(dir.join("nvidia-od").join(name), data).unwrap();
        }
        let files = super::read(&dir, true).unwrap();
        assert!(files.active(SHADOW, true).is_none());
        assert_eq!(files.active(SHADOW, false).unwrap().bytes, legacy);
        let identity = files.identity(true);
        assert_ne!(identity, files.identity(false));
        assert_eq!(*skipped.get_or_insert(identity), identity);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

fn test_file(byte: u8) -> File {
    File {
        path: std::env::temp_dir()
            .join(format!("missing-shadow-{}", std::process::id()))
            .join("191ecaed66eea3b1.compute.dxil"),
        bytes: vec![byte],
        digest_set: false,
        bindings: vec![],
        views: vec![],
        heap: false,
        cbvs: Vec::new(),
        srvs: Vec::new(),
        srv_shift_dword: None,
        tsrvs: Vec::new(),
        tsrv_shift_dword: None,
        tuavs: Vec::new(),
        interface: None,
    }
}

#[test]
fn promoted_table_dimensions_must_match_psv_even_for_typed_views() {
    let mut file = test_file(1);
    let binding = |kind, dimension| super::Binding {
        kind, space: larp_shader::emit::PROMOTED_TABLE_SRV_SPACE,
        lower: 0, upper: 0, resource_kind: Some(dimension),
    };
    file.bindings = vec![binding(3, 10), binding(6, 2)];
    file.tsrvs.push((0, 0, 0, 2));
    file.tuavs.push((0, 0, 0, 0x82));
    assert_eq!(file.missing_promotion().unwrap().kind, 3);
    file.tsrvs[0].3 = 0x8a;
    assert!(file.missing_promotion().is_none());
    file.bindings[0] = binding(3, 2);
    assert_eq!(file.missing_promotion().unwrap().kind, 3);
    file.tsrvs[0].3 = 2;
    file.tuavs[0].3 = 7;
    assert_eq!(file.missing_promotion().unwrap().kind, 6);
    file.tuavs[0].3 = 2;
    file.bindings[0] = binding(4, 11);
    assert!(file.missing_promotion().is_some());
    file.tsrvs[0].3 = 11;
    assert!(file.missing_promotion().is_none());
}

#[test]
fn raw_srv_bias_fields_cannot_overlap_or_name_different_dwords() {
    let mut file = test_file(1);
    file.srvs.push((128, 0, 0, 16));
    file.srv_shift_dword = Some(7);
    file.tsrvs.push((15, 0, 1, 11));
    assert!(file.validate_shifts().unwrap_err().contains("same shift bits"));
    file.tsrvs[0].0 = 14;
    assert!(file.validate_shifts().is_ok());
    file.srvs[0].0 = 129;
    assert!(file.validate_shifts().is_err());
    file.tsrvs[0].3 = 2;
    assert!(file.validate_shifts().is_ok());
    file.tsrv_shift_dword = Some(6);
    assert!(file.validate_shifts().unwrap_err().contains("disagree"));
    file.tsrv_shift_dword = Some(7);
    assert!(file.validate_shifts().is_ok());
    file.srvs.clear();
    file.srv_shift_dword = None;
    file.tsrvs[0].3 = 11;
    assert!(file.validate_shifts().is_ok());
    file.tsrv_shift_dword = None;
    assert!(file.validate_shifts().is_err());
}

#[test]
fn bundled_contract_detects_wrong_guest_entries_even_with_the_right_shape() {
    for &(stem, [cbvs, srvs, tsrvs, tuavs]) in super::PROMOTIONS {
        let mut file = test_file(1);
        file.path = format!("{stem}.dxil").into();
        assert!(file.validate_contract().is_err());
        file.cbvs = super::cbvs_of(cbvs).unwrap();
        let (shift, roots) = super::srvs_of(srvs).unwrap();
        file.srv_shift_dword = Some(shift);
        file.srvs = roots;
        (file.tsrv_shift_dword, file.tsrvs) = super::tsrvs_of(tsrvs).unwrap();
        file.tuavs = super::tuavs_of(tuavs).unwrap();
        assert!(file.validate_contract().is_ok());
        file.tsrvs[0].2 += 1;
        assert!(file.validate_contract().is_err());
        assert!(file.validate_sidecars(false).is_ok());
    }
}

#[test]
fn bundled_sidecars_must_match_in_both_directions() {
    let mut file = test_file(1);
    file.cbvs.push((128, 0, 0));
    assert!(file.validate_sidecars(true).is_err());
    assert!(file.validate_sidecars(false).is_ok());
    file.cbvs.clear();
    file.bindings.push(super::Binding {
        kind: 4, space: super::ROOT_CBV_SPACE, lower: 248, upper: 248,
        resource_kind: Some(super::KIND_STRUCTURE),
    });
    assert!(file.validate_sidecars(true).is_err());
    file.views.push(super::View { k: 0, slot: 1, dword: 8, positions: false });
    assert!(file.validate_sidecars(true).is_ok());
    file.views[0].k = 1;
    assert!(file.validate_sidecars(true).is_err());
}

#[test]
fn shadow_lookup_and_manifest_use_only_the_selected_variant() {
    let file = test_file;
    let pixel = (SHADOW.0, "pixel");
    let other = (ReplacementHash(42), "compute");
    let folder = |base, od: Option<u8>| Replacements {
        files: [(SHADOW, file(base)), (pixel, file(3)), (other, file(4))].into(),
        shadow_od: od.map_or_else(OnceLock::new, |byte| OnceLock::from(Some(file(byte)))),
    };
    let mut portable = folder(1, None);
    let without_face = portable.identity(false);
    portable.files.insert(super::FACE_RIG, file(9));
    assert_eq!(
        portable.identity(false) != without_face,
        portable.active(super::FACE_RIG, false).is_some()
    );
    let mut structured = folder(1, None);
    let base = structured.files.get_mut(&SHADOW).unwrap();
    base.bytes.resize(40_636, 0);
    base.bytes[4..20].copy_from_slice(&0x81e6d9bcb4e0885803ea1292e87484a3u128.to_be_bytes());
    assert!(std::ptr::eq(
        structured.active(SHADOW, true).unwrap(),
        structured.active(SHADOW, false).unwrap()
    ));
    assert_eq!(structured.identity(true), structured.identity(false));
    assert!(structured.shadow_od.get().is_none());
    structured.files.get_mut(&SHADOW).unwrap().bytes[4] ^= 1;
    assert!(structured.active(SHADOW, true).is_none());
    assert_ne!(structured.identity(true), structured.identity(false));

    let ready = folder(1, Some(2));
    let missing = folder(1, None);
    assert_eq!(ready.active(SHADOW, false).unwrap().bytes, [1]);
    assert_eq!(ready.active(SHADOW, true).unwrap().bytes, [2]);
    assert_eq!(ready.active(pixel, true).unwrap().bytes, [3]);
    assert_eq!(ready.active(other, true).unwrap().bytes, [4]);
    assert_eq!(missing.active(SHADOW, false).unwrap().bytes, [1]);
    assert_eq!(ready.identity(false), missing.identity(false));
    assert!(missing.shadow_od.get().is_none());
    assert!(missing.active(SHADOW, true).is_none());
    assert!(matches!(missing.shadow_od.get(), Some(None)));
    assert_ne!(ready.identity(true), ready.identity(false));
    assert_ne!(ready.identity(true), missing.identity(true));
    assert_ne!(missing.identity(true), missing.identity(false));
    assert_eq!(ready.identity(true), folder(5, Some(2)).identity(true));
    assert_ne!(ready.identity(true), folder(1, Some(5)).identity(true));
}

#[test]
fn retired_replacements_match_whole_names_only() {
    assert!(retired("adc5c689b0552cc2.mesh.dxil"));
    assert!(retired("b7a81f5b96f4ca93.mesh.views"));
    assert!(retired("6697dff15287e544.compute.dxil"));
    assert!(!retired("6697dff15287e544.pixel.dxil"));
    assert!(!retired("adc5c689b0552cc2.meshx.dxil"));
    assert!(!retired("adc5c689b0552cc2.pixel.dxil"));
    assert!(!retired("0000caed66eea3b1.compute.dxil"));
}

#[test]
fn replacement_hash_preserves_the_filename_format() {
    let (hash, stage, _) = key("0000caed66eea3b1.compute.dxil", ".dxil").unwrap();
    assert_eq!(hash, ReplacementHash(0x0000_caed_66ee_a3b1));
    assert_eq!(hash.to_string(), "0000caed66eea3b1");
    assert_eq!(stage, "compute");
    for invalid in ["0000CAED66EEA3B1", "0000caed66eea3", "0000caed66eea3bZ"] {
        assert!(ReplacementHash::parse(invalid).is_none());
    }
}

#[test]
fn a_tuavs_sidecar_declares_table_uavs() {
    let text = "# outputs\n0 1 16 tex2d\n1 1 17 tex2du # packed\n\n2 0 3 tex3d\n3 1 20 tex2darray\n";
    assert_eq!(super::tuavs_of(text), Ok(vec![(0, 1, 16, 2), (1, 1, 17, 0x82), (2, 0, 3, 4), (3, 1, 20, 7)]));
    for bad in [
        "",
        "# nothing\n",
        "0 1 16",
        "0 1 16 raw",
        "0 1 16 texcube",
        "0 1 16 buf",
        "256 1 16 tex2d",
        "0 1 16 tex2d\n0 1 17 tex2d",
        "u0 1 16 tex2d",
    ] {
        assert!(super::tuavs_of(bad).is_err(), "{bad:?}");
    }
    let lines = |n: u32| (0..n).map(|k| format!("{k} 1 {k} tex2d\n")).collect::<String>();
    assert_eq!(super::tuavs_of(&lines(16)).map(|v| v.len()), Ok(16));
    assert!(super::tuavs_of(&lines(17)).is_err());
}

#[test]
fn a_typed_uav_binds_only_at_a_declared_table_uav() {
    use larp_shader::emit::{HostShader, PROMOTED_TABLE_SRV_SPACE};
    let host = HostShader {
        stage: larp_shader::HwStage::Cs,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: vec![5],
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        promoted_cbvs: Vec::new(),
        promoted_srvs: Vec::new(),
        promoted_table_srvs: vec![(0, 0, 3, 2)],
        promoted_bundle: 0,
        promoted_samplers: Vec::new(),
        promoted_table_uavs: vec![(0, 1, 16, 2), (2, 1, 18, 2)],
        raw_uav_shift_base: 0,
        packed_shifts: false,
    };
    let binding = |kind, space| super::Binding { kind, space, lower: 0, upper: 0, resource_kind: Some(2) };
    let typed_uav = binding(6, PROMOTED_TABLE_SRV_SPACE);
    assert!(super::declared(&host, &typed_uav, 0));
    assert!(super::declared(&host, &typed_uav, 2));
    assert!(!super::declared(&host, &typed_uav, 1));
    assert!(!super::declared(&host, &binding(6, super::ROOT_CBV_SPACE), 0));
    assert!(!super::declared(&host, &binding(7, PROMOTED_TABLE_SRV_SPACE), 0));
    assert!(super::declared(&host, &binding(3, PROMOTED_TABLE_SRV_SPACE), 0));
    assert!(!super::declared(&host, &binding(3, PROMOTED_TABLE_SRV_SPACE), 2));
    for kind in [3, 6] {
        let wrong = super::Binding { resource_kind: Some(10), ..binding(kind, PROMOTED_TABLE_SRV_SPACE) };
        assert!(!super::declared(&host, &wrong, 0));
    }
}

#[test]
fn promoted_replacements_bypass_cleanly_when_disabled_and_repo_sidecars_parse() {
    let promoted_key = (ReplacementHash(0x2dc3_64df_5d32_78b8), "compute");
    let plain_key = (ReplacementHash(0x1111_2222_3333_4444), "compute");
    let make_file = |name: &str, cbvs: Vec<(u8, u8, u32)>, tuavs: Vec<(u8, u8, u32, u8)>| super::File {
        path: std::path::PathBuf::from(name),
        bytes: vec![1],
        digest_set: false,
        bindings: Vec::new(),
        views: Vec::new(),
        interface: None,
        heap: false,
        cbvs,
        srvs: Vec::new(),
        srv_shift_dword: None,
        tsrvs: Vec::new(),
        tsrv_shift_dword: None,
        tuavs,
    };
    let mut promoted_file = make_file("2dc364df5d3278b8.compute.dxil", vec![(128, 0, 0)], Vec::new());
    let plain_file = make_file("1111222233334444.compute.dxil", Vec::new(), Vec::new());
    let tuav_file = make_file("2dc364df5d3278b8.compute.dxil", Vec::new(), vec![(0, 1, 16, 2)]);
    // A nonempty sidecar covering only the first register is still incomplete.
    promoted_file.bindings.push(super::Binding { kind: 2, space: 1, lower: 128, upper: 129, resource_kind: None });
    assert!(promoted_file.missing_promotion().is_some());
    promoted_file.cbvs.push((129, 0, 1));
    assert!(promoted_file.missing_promotion().is_none());
    assert!(promoted_file.uses_promoted_bindings());
    assert!(!plain_file.uses_promoted_bindings());
    assert!(tuav_file.uses_promoted_bindings());

    let folder = Replacements {
        files: std::collections::HashMap::from([(promoted_key, promoted_file), (plain_key, plain_file)]),
        shadow_od: OnceLock::new(),
    };
    // With promotions disabled on this thread, the promoted replacement is cleanly
    // bypassed (`None`, zero refusals) while non-promoted replacements stay active.
    larp_shader::emit::with_promote_cbvs_disabled(|| {
        assert!(folder.active(promoted_key, false).is_none());
        assert!(folder.active(plain_key, false).is_some());
    });
    // With promotions enabled (unless `LARP_PROMOTE_BINDINGS=0` in process env), active matches flag.
    assert_eq!(
        folder.active(promoted_key, false).is_some(),
        larp_shader::emit::promote_bindings_enabled()
    );

    // Validate all 16 sidecar files for the 4 promoted replacements in `shaders/replace/`.
    let replace_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    for hash in ["2dc364df5d3278b8", "34fb51b8a0312e82", "940c2635dc1312f4", "f0c91b4d2578f5bf"] {
        let cbvs = super::read_cbvs(&replace_dir.join(format!("{hash}.compute.cbvs")))
            .unwrap_or_else(|e| panic!("{hash}.cbvs: {e}"));
        let (_, srvs) = super::read_srvs(&replace_dir.join(format!("{hash}.compute.srvs")))
            .unwrap_or_else(|e| panic!("{hash}.srvs: {e}"));
        let (_, tsrvs) = super::read_tsrvs(&replace_dir.join(format!("{hash}.compute.tsrvs")))
            .unwrap_or_else(|e| panic!("{hash}.tsrvs: {e}"));
        let tuavs = super::read_tuavs(&replace_dir.join(format!("{hash}.compute.tuavs")))
            .unwrap_or_else(|e| panic!("{hash}.tuavs: {e}"));
        assert!(!cbvs.is_empty() && !srvs.is_empty() && !tsrvs.is_empty() && !tuavs.is_empty());
    }
}
