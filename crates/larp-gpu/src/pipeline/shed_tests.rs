use super::*;
// Each fixture changes the same process-wide retained blob and byte counts.
// Keep the store/shed/cleanup sequences from overlapping the counter assertions.
static DXIL_FIXTURES: Mutex<()> = Mutex::new(());

// Ported from DarlingLucia 03ad2d8 (LARP_SHED_DXIL).
fn host_shader(dxil: Vec<u8>) -> larp_shader::emit::HostShader {
    larp_shader::emit::HostShader {
        stage: larp_shader::HwStage::Ps,
        dxil,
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
fn translated(dxil: Vec<u8>, replaced: bool) -> Translated {
    let mut t = Translated { host: host_shader(dxil), used: Vec::new(), stores: false, stores_by_address: false, stores_images: false, threads: None, replaced, dxil: Mutex::new(None), plan: OnceLock::new() };
    t.store_dxil();
    t
}
fn shader(stage: &'static str, container: &[u8], normal: Option<Translated>, quad: Option<Translated>) -> Shader {
    let translated = OnceLock::new();
    let _ = translated.set(normal);
    let quad_lock = OnceLock::new();
    let _ = quad_lock.set(quad);
    Shader { stage, hash: "0123456789abcdef".to_owned(), cull: false, container: container.to_vec(), builder_spilled: OnceLock::new(), translated, compile_started: Default::default(), unreplaced: OnceLock::new(), quad: quad_lock }
}
fn rebalance(t: &Translated) {
    if let Some(bytes) = t.dxil.lock().unwrap().take() {
        KEPT[2].fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        KEPT[3].fetch_sub(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}
#[test]
fn shed_dxil_flag_parser_defaults_on_and_accepts_off_values() {
    assert!(shed_dxil_enabled_from(None));
    assert!(shed_dxil_enabled_from(Some("1")));
    assert!(shed_dxil_enabled_from(Some("true")));
    assert!(!shed_dxil_enabled_from(Some("0")));
    assert!(!shed_dxil_enabled_from(Some("off")));
    assert!(!shed_dxil_enabled_from(Some(" FALSE ")));
}
#[test]
fn store_dxil_moves_host_dxil_into_sheddable_slot() {
    let _fixture = DXIL_FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = Translated { host: host_shader(vec![1, 2, 3, 4]), used: Vec::new(), stores: false, stores_by_address: false, stores_images: false, threads: None, replaced: false, dxil: Mutex::new(None), plan: OnceLock::new() };
    let before = kept();
    t.store_dxil();
    assert!(t.host.dxil.is_empty());
    assert_eq!(t.dxil.lock().unwrap().as_deref(), Some(&[1u8, 2, 3, 4][..]));
    let after = kept();
    assert!(after[2] > before[2]);
    assert!(after[3] >= before[3] + 4);
    rebalance(&t);
}
#[test]
fn shed_and_reload_round_trip_normal_and_quad_masked() {
    let _fixture = DXIL_FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let s = shader("pixel", b"fake-container-normal", Some(translated(vec![1, 2, 3, 4], false)), None);
    let reload = |_: &[u8], quad: bool| {
        assert!(!quad);
        Some(Arc::from(&[1u8, 2, 3, 4][..]))
    };
    let probe = |_: &[u8], quad: bool| {
        assert!(!quad);
        Some(vec![1, 2, 3, 4])
    };
    assert_eq!(s.shed_dxil_if_safe_with(false, true, &probe), Some(4));
    assert_eq!(s.container, b"fake-container-normal".to_vec(), "container must never be shed");
    assert!(s.translated().unwrap().dxil.lock().unwrap().is_none());
    assert_eq!(s.dxil_bytes_with(false, false, &reload).as_deref(), Some(&[1u8, 2, 3, 4][..]));
    assert!(s.translated().unwrap().dxil.lock().unwrap().is_none(), "reload must not re-pin");
    let q = shader("pixel", b"fake-container-quad", None, Some(translated(vec![5, 6, 7], false)));
    let reload_q = |_: &[u8], quad: bool| {
        assert!(quad);
        Some(Arc::from(&[5u8, 6, 7][..]))
    };
    let probe_q = |_: &[u8], quad: bool| {
        assert!(quad);
        Some(vec![5, 6, 7])
    };
    assert_eq!(q.shed_dxil_if_safe_with(true, true, &probe_q), Some(3));
    assert_eq!(q.container, b"fake-container-quad".to_vec(), "container must never be shed");
    assert_eq!(q.dxil_bytes_with(true, false, &reload_q).as_deref(), Some(&[5u8, 6, 7][..]));
    assert!(q.quad_translated().unwrap().dxil.lock().unwrap().is_none(), "reload must not re-pin");
}
#[test]
fn shed_dxil_opt_out_replaced_and_unpersisted_are_not_shed() {
    let _fixture = DXIL_FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let probe = |_: &[u8], _: bool| Some(vec![1u8, 2]);
    let s = shader("pixel", b"fake-container-optout", Some(translated(vec![1, 2], false)), None);
    assert_eq!(s.shed_dxil_if_safe_with(false, false, &probe), None);
    assert!(s.translated().unwrap().dxil.lock().unwrap().is_some());
    rebalance(s.translated().unwrap());
    let r = shader("pixel", b"fake-container-replaced", Some(translated(vec![1, 2], true)), None);
    assert_eq!(r.shed_dxil_if_safe_with(false, true, &probe), None);
    assert!(r.translated().unwrap().dxil.lock().unwrap().is_some());
    rebalance(r.translated().unwrap());
    let u = shader("pixel", b"fake-container-unpersisted", Some(translated(vec![9, 9], false)), None);
    assert_eq!(u.shed_dxil_if_safe_with(false, true, &probe), None);
    assert!(u.translated().unwrap().dxil.lock().unwrap().is_some());
    rebalance(u.translated().unwrap());
}

#[test]
fn missing_disk_entries_keep_normal_quad_and_unreplaced_dxil() {
    let _fixture = DXIL_FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let s = shader(
        "pixel",
        b"missing",
        Some(translated(vec![1], false)),
        Some(translated(vec![2], false)),
    );
    let missing = |_: &[u8], _: bool| None;
    let unexpected = |_: &[u8], _: bool| -> Option<Arc<[u8]>> {
        panic!("resident bytes should avoid gameplay reload")
    };
    for (quad, expected) in [(false, 1u8), (true, 2)] {
        assert_eq!(s.shed_dxil_if_safe_with(quad, true, &missing), None);
        assert_eq!(s.dxil_bytes_with(quad, false, &unexpected).unwrap().as_ref(), &[expected]);
    }
    rebalance(s.translated().unwrap());
    rebalance(s.quad_translated().unwrap());

    let r = shader("pixel", b"fallback", Some(translated(vec![3], true)), None);
    assert!(r.unreplaced.set(Some(translated(vec![4], false))).is_ok());
    assert_eq!(r.shed_unreplaced_if_safe_with(true, &missing), None);
    assert_eq!(r.dxil_bytes_with(false, true, &unexpected).unwrap().as_ref(), &[4]);
    let persisted = |container: &[u8], quad: bool| {
        assert_eq!(container, b"fallback");
        assert!(!quad);
        Some(vec![4])
    };
    assert_eq!(r.shed_unreplaced_if_safe_with(true, &persisted), Some(1));
    rebalance(r.translated().unwrap());
}
