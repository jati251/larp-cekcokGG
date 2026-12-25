use super::*;

fn source_lookup(key: CacheKey) -> Lookup {
    Lookup {
        key,
        source: key,
        generation: emit::settings_generation(),
        basis: KeyBasis::Source,
        trust: None,
    }
}

impl ShaderCache {
    fn test_cached(
        &self,
        c: &[u8],
        key: impl FnOnce() -> CacheKey,
        translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
    ) -> Result<HostShader, String> {
        self.cached(c, Variant::Base, || source_lookup(key()), translate)
    }
    fn test_probe(&self, key: impl FnOnce() -> CacheKey) -> Option<Vec<u8>> {
        self.cached_dxil(|| source_lookup(key()))
    }
}

#[test]
fn preparation_and_live_translation_choose_the_same_binding_abi() {
    for actual in ["vertex", "pixel", "compute", "mesh"] {
        for replacement in [None, Some(actual), Some("compute")] {
            for stripped in [false, true] {
                let has = |stage: &str| replacement == Some(stage);
                let live = use_replacement_abi(Some(actual), has, || unreachable!(), || stripped);
                let offline = use_replacement_abi(None, has, || Some(actual), || stripped);
                assert_eq!(live, replacement == Some(actual) && !stripped);
                assert_eq!(offline, live);
            }
        }
    }
    assert!(!use_replacement_abi(
        None,
        |_| false,
        || unreachable!(),
        || unreachable!()
    ));
}

struct Fixture {
    root: PathBuf,
    cache: ShaderCache,
    path: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("larp-shader-cache-{name}-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let cache = ShaderCache::new();
        cache.open(root.clone());
        // Compute the original converter's key independently of cache_key().
        let mut input = vec![3; 32];
        input.extend([1, 0]);
        input.extend([7; 32]);
        input.extend(b"container");
        let key = CacheKey::for_version("shader.dxil", 2, &input);
        let path = cache.disk.get().unwrap().cache.path_for(&key);
        Self { root, cache, path }
    }

    fn key() -> CacheKey {
        cache_key(variant_id(Variant::Base), &[3; 32], true, false, &[7; 32], b"container")
    }

    fn failures(&self) -> u64 {
        self.cache.store_failures.load(Ordering::Relaxed)
    }

    fn load(&self, translate: impl FnOnce() -> Result<HostShader, String>) -> Result<HostShader, String> {
        self.cache.test_cached(b"container", Self::key, |bytes| {
            assert_eq!(bytes, b"container");
            translate()
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn shader() -> HostShader {
    HostShader {
        stage: HwStage::Cs,
        dxil: vec![1, 2, 3, 4],
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: vec![2],
        root_srvs: vec![3],
        root_uavs: vec![4],
        root_indexed_views: Vec::new(),
        half_views: vec![(1, 2)],
        half_accesses: 1,
        lds_meetings: [3, 1],
        constant_reads: vec![(1, 2, 3, 4)],
        slot_views: vec![(2, 1)],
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

#[test]
fn unopened_cache_skips_probes_and_counts_only_requested_open_failure_once() {
    let fixture = Fixture::new("unavailable");
    let blocked = fixture.root.join("blocked");
    std::fs::write(&blocked, b"file").unwrap();
    let cache = ShaderCache::new();
    let no_key = || -> CacheKey { panic!("unexpected cache key computation") };
    assert_eq!(cache.test_probe(no_key), None);
    assert_eq!(cache.store_failures.load(Ordering::Relaxed), 0);
    cache.open(blocked.clone());
    cache.open(blocked);
    let result = cache.test_cached(b"container", no_key, |_| Ok(shader()));
    assert_eq!(result.unwrap(), shader());
    assert_eq!(cache.test_probe(no_key), None);
    assert_eq!(cache.store_failures.load(Ordering::Relaxed), 1);
}

#[test]
fn disk_probe_reads_only_the_persisted_variant_without_changing_stats() {
    let fixture = Fixture::new("probe");
    let cache = &fixture.cache;
    assert_eq!(cache.test_probe(Fixture::key), None);
    assert!(!fixture.path.exists());
    assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
    assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
    let normal = variant_id(Variant::Base);
    let quad = variant_id(Variant::Quad);
    let stripped = postfx_key(
        [7; 32],
        Strips {
            dof: true,
            ..Strips::default()
        },
    );
    for (id, wave, diagnostics, rules) in [
        (quad, true, false, [7; 32]),
        (normal, false, false, [7; 32]),
        (normal, true, true, [7; 32]),
        (normal, true, false, [8; 32]),
        (normal, true, false, stripped),
    ] {
        let key = || cache_key(id, &[3; 32], wave, diagnostics, &rules, b"container");
        assert_eq!(cache.test_probe(key), None);
    }
    let quad_key = || cache_key(quad, &[3; 32], true, false, &[7; 32], b"container");
    let mut masked = shader();
    masked.dxil = vec![8, 9];
    let disk = &cache.disk.get().unwrap().cache;
    let key = quad_key();
    disk.store(&key, &encode(&key, &masked)).unwrap();
    assert_eq!(cache.test_probe(quad_key), Some(masked.dxil));
    assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
    // A valid DXIL prefix with truncated metadata is not a usable entry.
    let mut corrupt = encode(&Fixture::key(), &shader());
    corrupt.truncate(corrupt.len() - blake3::OUT_LEN - 1);
    let digest = entry_digest(&Fixture::key(), &corrupt);
    corrupt.extend_from_slice(digest.as_bytes());
    std::fs::write(&fixture.path, &corrupt).unwrap();
    assert_eq!(cache.test_probe(Fixture::key), None);
    assert_eq!(std::fs::read(&fixture.path).unwrap(), corrupt);
    assert_eq!(cache.hits.load(Ordering::Relaxed), 0);
    assert_eq!(cache.misses.load(Ordering::Relaxed), 1);
    assert_eq!(fixture.failures(), 0);
    // The gameplay path can still translate again and repair the entry.
    assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
    assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
    assert_eq!(cache.misses.load(Ordering::Relaxed), 2);
}

#[test]
fn refused_lane_pairs_cannot_reuse_an_older_or_wave64_translation() {
    let fixture = Fixture::new("lane-pairs");
    let cache = &fixture.cache;
    // A loop barrier can require pairing even when no rule by hash applies.
    let key = |build, wave32| {
        cache_key(
            variant_id(Variant::Base),
            &[build; 32],
            wave32,
            false,
            &[0; 32],
            b"container",
        )
    };
    let previous = || key(1, true);
    let wave64 = || key(2, false);
    let wave32 = || key(2, true);
    for existing in [previous(), wave64()] {
        cache.test_cached(b"container", || existing, |_| Ok(shader())).unwrap();
    }
    assert_eq!(cache.test_probe(wave32), None);
    let refused = cache.test_cached(b"container", wave32, |_| Err("lane pairs refused".into()));
    assert_eq!(refused.unwrap_err(), "lane pairs refused");
    assert_eq!(cache.test_probe(wave32), None);
    assert_eq!(cache.test_probe(wave64), Some(shader().dxil));
    assert_eq!(cache.test_probe(previous), Some(shader().dxil));
}

#[test]
fn damaged_entries_miss_both_reads_and_rebuild_once() {
    let fixture = Fixture::new("integrity");
    let cache = &fixture.cache;
    let key = Fixture::key();
    assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
    let clean = std::fs::read(&fixture.path).unwrap();
    let (body, digest) = clean.split_last_chunk::<{ blake3::OUT_LEN }>().unwrap();
    assert!(body.starts_with(b"VSH5"));
    let expected = blake3::hash(&[&key.as_bytes()[..], body].concat());
    assert_eq!(digest, expected.as_bytes());

    // All three changes preserve the stage, lengths and list structure.
    let dxil_start = MAGIC.len() + 8; // stage and DXIL length
    assert_eq!(&body[dxil_start..dxil_start + 4], &shader().dxil[..]);
    let last_slot_entry = body.len() - 4;
    for offset in [dxil_start, last_slot_entry, body.len()] {
        let mut damaged = clean.clone();
        damaged[offset] ^= 1;
        std::fs::write(&fixture.path, &damaged).unwrap();
        assert_eq!(cache.test_probe(Fixture::key), None);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), damaged);
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(std::fs::read(&fixture.path).unwrap(), clean);
        assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
        assert_eq!(fixture.load(|| panic!("expected warm hit")).unwrap(), shader());
    }
    assert_eq!(cache.misses.load(Ordering::Relaxed), 4);
    assert_eq!(cache.hits.load(Ordering::Relaxed), 3);
    assert_eq!(fixture.failures(), 0);
}

#[test]
fn valid_base_and_quad_entries_cannot_be_swapped() {
    let fixture = Fixture::new("swapped");
    let cache = &fixture.cache;
    let disk = &cache.disk.get().unwrap().cache;
    let quad = || cache_key(variant_id(Variant::Quad), &[3; 32], true, false, &[7; 32], b"container");
    let mut masked = shader();
    masked.dxil[0] ^= 1;
    let base_bytes = encode(&Fixture::key(), &shader());
    let quad_bytes = encode(&quad(), &masked);
    assert_eq!(decode(&Fixture::key(), &base_bytes), Some(shader()));
    assert_eq!(decode(&quad(), &quad_bytes), Some(masked.clone()));
    disk.store(&Fixture::key(), &quad_bytes).unwrap();
    disk.store(&quad(), &base_bytes).unwrap();
    assert_eq!(cache.test_probe(Fixture::key), None);
    assert_eq!(cache.test_probe(quad), None);
    assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
    let rebuilt = cache.test_cached(b"container", quad, |_| Ok(masked.clone())).unwrap();
    assert_eq!(rebuilt, masked);
    assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
    assert_eq!(cache.test_probe(quad), Some(masked.dxil));
    assert_eq!(cache.misses.load(Ordering::Relaxed), 2);
    assert_eq!(cache.hits.load(Ordering::Relaxed), 0);
}

#[test]
fn truncated_and_legacy_entries_are_rejected() {
    let key = Fixture::key();
    let mut bytes = encode(&key, &shader());
    for end in 0..bytes.len() {
        assert!(decode(&key, &bytes[..end]).is_none(), "length {end}");
    }
    bytes.truncate(bytes.len() - blake3::OUT_LEN);
    bytes[..4].copy_from_slice(b"VSH1");
    assert!(decode(&key, &bytes).is_none());
    // Even a matching digest cannot make an unsupported format valid.
    let digest = entry_digest(&key, &bytes);
    bytes.extend_from_slice(digest.as_bytes());
    assert!(decode(&key, &bytes).is_none());
}

#[test]
fn failed_publication_keeps_the_shader_and_retries_after_recovery() {
    let fixture = Fixture::new("blocked");
    // A regular file blocks creation of the shard even as administrator.
    let shard = fixture.path.parent().unwrap();
    std::fs::write(shard, b"blocked").unwrap();
    assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
    assert_eq!(fixture.failures(), 1);
    assert_eq!(fixture.cache.test_probe(Fixture::key), None);
    assert_eq!(
        fixture.load(|| Err("validation failed".into())).unwrap_err(),
        "validation failed"
    );
    assert_eq!(std::fs::read(shard).unwrap(), b"blocked");
    assert_eq!(fixture.failures(), 1);
    std::fs::remove_file(shard).unwrap();
    // The temporary file can now be written, but rename cannot replace a directory.
    std::fs::create_dir_all(&fixture.path).unwrap();
    assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
    assert_eq!(fixture.failures(), 2);
    assert_eq!(fixture.cache.test_probe(Fixture::key), None);
    std::fs::remove_dir(&fixture.path).unwrap();
    assert_eq!(std::fs::read_dir(shard).unwrap().count(), 0);
    assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
    assert_eq!(
        std::fs::read(&fixture.path).unwrap(),
        encode(&Fixture::key(), &shader())
    );
    assert_eq!(fixture.load(|| panic!("expected a hit")).unwrap(), shader());
    assert_eq!(fixture.cache.test_probe(Fixture::key), Some(shader().dxil));
    assert_eq!(fixture.failures(), 2);
}

#[test]
fn invalid_entries_are_replaced_only_after_translation_succeeds() {
    let fixture = Fixture::new("corrupt");
    let mut corrupt = encode(&Fixture::key(), &shader());
    corrupt.pop();
    std::fs::create_dir_all(fixture.path.parent().unwrap()).unwrap();
    std::fs::write(&fixture.path, &corrupt).unwrap();
    assert_eq!(fixture.load(|| Err("bad shader".into())).unwrap_err(), "bad shader");
    assert_eq!(std::fs::read(&fixture.path).unwrap(), corrupt);
    assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
    assert_eq!(fixture.load(|| panic!("expected repair")).unwrap(), shader());
}

#[test]
fn concurrent_misses_return_whole_shaders_and_leave_one_readable_entry() {
    let fixture = Fixture::new("writers");
    // Both callers must have missed before either can publish.
    let translated = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                let result = fixture.load(|| {
                    translated.wait();
                    Ok(shader())
                });
                assert_eq!(result.unwrap(), shader());
            });
        }
    });
    assert_eq!(fixture.load(|| panic!("expected a hit")).unwrap(), shader());
    let shard = fixture.path.parent().unwrap();
    assert_eq!(std::fs::read_dir(shard).unwrap().count(), 1);
}

#[test]
fn only_a_stripped_program_gets_a_key_of_its_own() {
    let none = Strips::default();
    // Nothing left out: the key part is the rules' own, as before the strips existed.
    assert_eq!(postfx_key([7; 32], none), [7; 32]);
    assert_eq!(postfx_key([0; 32], none), [0; 32]);
    let keys = [
        postfx_key([7; 32], Strips { vignette: true, ..none }),
        postfx_key([7; 32], Strips { gradient: true, ..none }),
        postfx_key([7; 32], Strips { dof: true, ..none }),
        postfx_key(
            [7; 32],
            Strips {
                heat_haze: true,
                ..none
            },
        ),
        postfx_key(
            [7; 32],
            Strips {
                vignette: true,
                gradient: true,
                ..none
            },
        ),
        postfx_key(
            [7; 32],
            Strips {
                vignette: true,
                gradient: true,
                dof: true,
                heat_haze: true,
            },
        ),
    ];
    for (n, key) in keys.iter().enumerate() {
        assert_ne!(*key, [7; 32]);
        assert!(keys[n + 1..].iter().all(|other| other != key));
    }
    // And of the rules too.
    assert_ne!(postfx_key([8; 32], Strips { vignette: true, ..none }), keys[0]);
}

#[test]
fn each_effect_left_out_is_its_own_strip() {
    let none = Strips::default();
    // Every effect kept, as by default: nothing is left out.
    assert_eq!(strips_of(true, true, true, true), none);
    assert!(!strips_of(true, true, true, true).any());
    assert_eq!(strips_of(false, true, true, true), Strips { dof: true, ..none });
    assert_eq!(strips_of(true, false, true, true), Strips { vignette: true, ..none });
    assert_eq!(strips_of(true, true, false, true), Strips { gradient: true, ..none });
    assert_eq!(
        strips_of(true, true, true, false),
        Strips {
            heat_haze: true,
            ..none
        }
    );
    assert_eq!(
        strips_of(false, false, false, false),
        Strips {
            vignette: true,
            gradient: true,
            dof: true,
            heat_haze: true
        }
    );
}

#[test]
fn a_shader_with_promoted_bindings_round_trips() {
    let mut s = shader();
    s.promoted_cbvs = vec![(128, 0, 2), (129, 1, 5)];
    s.promoted_srvs = vec![(160, 0, 3, 256)];
    s.promoted_table_srvs = vec![(0, 0, 1, 2), (1, 0, 2, 11), (2, 1, 0, 2), (3, 1, 1, 7), (5, 1, 4, 2)];
    s.promoted_bundle = 3;
    s.promoted_samplers = vec![(0, 2, 1, 4), (4, 2, 8, 2)];
    s.promoted_table_uavs = vec![(0, 1, 10, 11), (1, 1, 11, 2)];
    s.raw_uav_shift_base = 1;
    s.packed_shifts = true;

    let key = Fixture::key();
    let bytes = encode(&key, &s);
    assert_eq!(&bytes[..4], b"VSH5");
    assert_eq!(decode(&key, &bytes).as_ref(), Some(&s));
    assert_eq!(s.table_srv_split().0.len(), 2);
    assert_eq!(s.bundle_range(), Some((2, 4)));
    assert_eq!(larp_shader::emit::promoted_tables_of(5, 3, 2, 2), 6);

    let plain = HostShader {
        promoted_cbvs: Vec::new(),
        promoted_srvs: Vec::new(),
        promoted_table_srvs: Vec::new(),
        promoted_bundle: 0,
        promoted_samplers: Vec::new(),
        promoted_table_uavs: Vec::new(),
        raw_uav_shift_base: 0,
        packed_shifts: false,
        ..s
    };
    assert_eq!(decode(&key, &encode(&key, &plain)).as_ref(), Some(&plain));
    assert!(!plain.has_promotions());
}

fn matched_fixture() -> (BuildState, Manifest) {
    let mut s = emit::effective_settings();
    s.max_wave = 64;
    s.wave32 = false;
    s.amd = true;
    s.view_heap = 999999;
    s.view_title = 606782;
    let mut header = format!("format 1\nsources {}\n", key::SOURCES_DIGEST);
    let mut files = Vec::new();
    let full = blake3::hash(b"container").to_hex().to_string();
    for (i, name) in key::PROFILES.iter().enumerate() {
        let mut profile = s.clone();
        profile.float_bits = i as u32;
        header.push_str(&format!(
            "profile {name} {} {}\n",
            key::hex(&emit::signature_of(&profile)),
            profile.text()
        ));
        files.push(format!("{} {:016x} E # {full}\n", &full[..16], 10 + i));
    }
    header.push_str("programs 1\n");
    let (text, packed, ids) = key::assemble(&header, &files).unwrap();
    let table = Manifest::parse(&text, &packed, &ids).unwrap();
    let signature = emit::signature_of(&s);
    let settings_hash = emit::settings_hash(&s);
    let state = BuildState {
        generation: emit::settings_generation(),
        warp: false,
        signature,
        settings_hash,
        settings: s,
        source: [3; 32],
        profile: Some(0),
        ready: true,
    };
    (state, table)
}

#[test]
fn source_basis_when_sources_differ() {
    let (s, t) = matched_fixture();
    let select = |source| matching_profile(Some(&t), source, &s.settings, &s.signature, true);
    assert_eq!(select("stale"), None);
    if !s.settings.custom() && !s.settings.diagnostics {
        assert_eq!(select(key::SOURCES_DIGEST), Some(0))
    }
    assert_ne!(
        source_stamp(&s.settings_hash, false),
        source_stamp(&s.settings_hash, true)
    );
}

#[test]
fn source_basis_when_no_profile_matches() {
    let (s, t) = matched_fixture();
    let check = |settings: &emit::EffectiveSettings, eligible| {
        matching_profile(Some(&t), key::SOURCES_DIGEST, settings, &s.signature, eligible)
    };
    assert_eq!(check(&s.settings, false), None);
    for n in [0, 32, 128] {
        let mut changed = s.settings.clone();
        changed.max_wave = n;
        assert_eq!(check(&changed, true), None);
    }
    let mut changed = s.settings.clone();
    changed.diagnostics = true;
    assert_eq!(check(&changed, true), None);
    changed = s.settings.clone();
    changed.switches[0].1 = Some("".into());
    assert_eq!(check(&changed, true), None);
    changed = s.settings.clone();
    changed.facts.wine = true;
    assert_eq!(check(&changed, true), None);
    assert_eq!(
        matching_profile(None, key::SOURCES_DIGEST, &s.settings, &s.signature, true),
        None
    );
}

#[test]
fn source_basis_for_unlisted_and_error_programs() {
    let (mut s, t) = matched_fixture();
    let plain = Strips::default();
    assert!(matches!(
        basis(&s, Some(&t), b"container", Variant::Base, plain),
        KeyBasis::Output { digest: 10, .. }
    ));
    assert_eq!(
        basis(&s, Some(&t), b"container", Variant::Quad, plain),
        KeyBasis::Source
    );
    assert_eq!(basis(&s, Some(&t), b"unknown", Variant::Base, plain), KeyBasis::Source);
    assert_eq!(basis(&s, None, b"container", Variant::Base, plain), KeyBasis::Source);
    s.ready = false;
    assert_eq!(
        basis(&s, Some(&t), b"container", Variant::Base, plain),
        KeyBasis::Source
    );
}

#[test]
fn source_basis_with_any_postfx_strip() {
    let (s, t) = matched_fixture();
    for mask in 1..16 {
        let strips = Strips {
            dof: mask & 1 != 0,
            gradient: mask & 2 != 0,
            vignette: mask & 4 != 0,
            heat_haze: mask & 8 != 0,
        };
        assert_eq!(
            basis(&s, Some(&t), b"container", Variant::Base, strips),
            KeyBasis::Source
        );
    }
}

#[test]
fn source_basis_for_unpromoted_variants() {
    let (s, t) = matched_fixture();
    for variant in [Variant::BaseUnpromoted, Variant::QuadUnpromoted] {
        assert_eq!(
            basis(&s, Some(&t), b"container", variant, Strips::default()),
            KeyBasis::Source
        );
    }
}

fn out(signature: [u8; 16], digest: u64, variant: Variant) -> CacheKey {
    output_key(
        variant_id(variant),
        &signature,
        digest,
        true,
        false,
        &[7; 32],
        b"container",
    )
}

#[test]
fn output_and_source_key_spaces_are_disjoint() {
    assert_ne!(Fixture::key(), out([3; 16], 10, Variant::Base));
    assert_ne!(out([3; 16], 10, Variant::Quad), out([3; 16], 10, Variant::Base));
}

#[test]
fn output_key_moves_iff_digest_moves() {
    let keys = |changed| {
        (0..5)
            .flat_map(move |p| {
                [Variant::Base, Variant::Quad].map(|variant| {
                    let digest = if changed && p == 1 && matches!(variant, Variant::Quad) {
                        12
                    } else {
                        10
                    };
                    out([p; 16], digest, variant)
                })
            })
            .collect::<Vec<_>>()
    };
    let before = keys(false);
    let after = keys(true);
    assert_eq!(
        before
            .iter()
            .zip(&after)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect::<Vec<_>>(),
        [3]
    );
    assert_ne!(before[0], before[2]);
}

#[test]
fn body_digest_golden_per_format() {
    let mut original = shader();
    let word = body_digest(&original);
    assert_eq!((FORMAT, word), (5, 1_422_054_117_863_366_099));
    let encoded = encode(&Fixture::key(), &original);
    assert_eq!(word, digest_body_bytes(&encoded[..encoded.len() - 32]));
    let abi = abi_digest(&original);
    original.dxil.push(7);
    assert_ne!(word, body_digest(&original));
    assert_eq!(abi, abi_digest(&original));
    original.dxil.pop();
    original.raw_uav_shift_base += 1;
    assert_ne!(word, body_digest(&original));
    assert_ne!(abi, abi_digest(&original));
    let other = encode(&out([1; 16], word, Variant::Base), &shader());
    assert_ne!(other, encoded);
    assert_eq!(digest_body_bytes(&other[..other.len() - 32]), word);
}

fn verified(f: &Fixture, digest: u64) -> Lookup {
    let signature = [5; 16];
    Lookup {
        key: out(signature, digest, Variant::Base),
        source: Fixture::key(),
        basis: KeyBasis::Output {
            profile: 0,
            signature,
            digest,
        },
        generation: emit::settings_generation(),
        trust: Some(f.cache.disk.get().unwrap().trust(signature)),
    }
}

#[test]
fn read_tripwire_rejects_forged_entry() {
    let f = Fixture::new("forged");
    let lookup = verified(&f, body_digest(&shader()));
    let disk = &f.cache.disk.get().unwrap().cache;
    let mut forged = shader();
    forged.dxil.push(1);
    disk.store(&lookup.key, &encode(&lookup.key, &forged)).unwrap();
    disk.store(&lookup.source, &encode(&lookup.source, &forged)).unwrap();
    assert!(f.cache.cached_dxil(|| lookup.clone()).is_none());
    assert_eq!(f.cache.misses.load(Ordering::Relaxed), 0);
    let mut calls = 0;
    let actual = f
        .cache
        .cached(
            b"container",
            Variant::Base,
            || lookup.clone(),
            |_| {
                calls += 1;
                Ok(shader())
            },
        )
        .unwrap();
    assert_eq!(actual, shader());
    assert_eq!(calls, 1);
    assert_eq!(f.cache.cached_dxil(|| lookup.clone()), Some(shader().dxil));
    assert!(lookup.allowed());
    assert_eq!(f.cache.canaries.finish(), Ok(0));
}

#[test]
fn write_tripwire_stores_under_source_and_distrusts() {
    let f = Fixture::new("mismatch");
    let lookup = verified(&f, 99);
    f.cache
        .cached(b"container", Variant::Base, || lookup.clone(), |_| Ok(shader()))
        .unwrap();
    assert!(!lookup.allowed());
    assert_eq!(f.cache.test_probe(Fixture::key), Some(shader().dxil));
    assert!(!f.cache.disk.get().unwrap().cache.path_for(&lookup.key).exists());
    let other = Fixture::new("error");
    let expected = verified(&other, 99);
    assert!(
        other
            .cache
            .cached(
                b"container",
                Variant::Base,
                || expected.clone(),
                |_| Err("failed".into())
            )
            .is_err()
    );
    assert!(!expected.allowed());
    assert!(!other.path.exists());
    assert_eq!(other.cache.misses.load(Ordering::Relaxed), 0);
}

#[test]
fn distrust_marker_persists() {
    let f = Fixture::new("marker");
    let lookup = verified(&f, 99);
    let trust = lookup.trust.as_ref().unwrap();
    trust.reject(b"container", Variant::Base, lookup.basis, None);
    assert!(!Trust::new(&f.root, key::SOURCES_DIGEST, [5; 16]).trusted());
    assert!(Trust::new(&f.root, key::SOURCES_DIGEST, [6; 16]).trusted());
    assert!(Trust::new(&f.root, &"0".repeat(64), [5; 16]).trusted());
    let blocked = Trust::new(&f.root.join("absent"), key::SOURCES_DIGEST, [5; 16]);
    blocked.reject(b"container", Variant::Base, lookup.basis, None);
    assert!(!blocked.trusted());
    assert!(!blocked.marker.exists());
}

#[test]
fn canary_mismatch_distrusts() {
    for (case, panic) in [("canary", false), ("canary-panic", true)] {
        let f = Fixture::new(case);
        let lookup = verified(&f, 99);
        let job = Canary {
            container: b"container".to_vec(),
            variant: Variant::Base,
            lookup: lookup.clone(),
            cache: f.cache.disk.get().unwrap().cache.clone(),
        };
        assert!(
            job.replay(|| {
                assert!(!panic);
                Ok(shader())
            })
            .is_err()
        );
        assert!(!lookup.allowed());
        assert_eq!(f.path.exists(), !panic);
        assert_eq!(f.cache.misses.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn canaries_stop_at_eight_and_drain_short_runs() {
    // One wave32 compute group containing only s_endpgm.
    let container=key::unhex::<172>("445842430000000000000000000000000000000001000000ac00000001000000240000004458494c800000000000000000000000000000000000000000000000000000005844415401000000240000000d0000003000000050000000584243480300000038000000000000001401000000000000789c730b0ef66564646060616400033608c5f07edfda7ba460a83638c0259e016340ed6341925340574c2300b21a863141e37e00d8763027").unwrap();
    let shader = translate_uncached(&container, Variant::Base, Strips::default()).unwrap();
    for (n, case) in [(2, "short-drain"), (12, "bounded-drain")] {
        let f = Fixture::new(case);
        let lookup = verified(&f, body_digest(&shader));
        let disk = &f.cache.disk.get().unwrap().cache;
        disk.store(&lookup.key, &encode(&lookup.key, &shader)).unwrap();
        for _ in 0..n {
            f.cache
                .cached(&container, Variant::Base, || lookup.clone(), |_| panic!())
                .unwrap();
        }
        assert_eq!(f.cache.canaries.finish(), Ok(n.min(8)));
        assert_eq!(f.cache.canaries.finish(), Ok(n.min(8)));
        assert_eq!(f.cache.hits.load(Ordering::Relaxed), n as u64);
        assert_eq!(f.cache.misses.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn pre_init_key_recomputed_after_init() {
    const CHILD: &str = "TEST_EARLY_SHADER_KEY";
    if std::env::var_os(CHILD).is_none() {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        for name in larp_shader::SWITCHES
            .iter()
            .chain(key::LATER_SWITCHES)
            .chain(key::EMULATION)
        {
            cmd.env_remove(name);
        }
        let child = cmd
            .args(["--exact", "shader_cache::tests::pre_init_key_recomputed_after_init"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && stdout.contains("1 passed"), "{stdout}");
        return;
    }
    let early = build();
    assert!(!early.ready && early.profile.is_none());
    assert!(!crate::vendor::selected());
    assert!(!warm_index_allowed());
    let before = translation_key(&early, b"container", Variant::Base, Strips::default());
    crate::stand_in_for(crate::TranslationProfile::Amd).unwrap();
    let fixture = build();
    assert!(!fixture.ready && fixture.profile.is_none());
    assert!(!before.current());
    assert_ne!(early.source, fixture.source);
    assert_ne!(early.signature, fixture.signature);
    assert_ne!(
        before.source,
        translation_key(&fixture, b"container", Variant::Base, Strips::default()).source
    );
    assert!(!warm_index_allowed());
}

#[test]
fn concurrent_rejection_prevents_a_late_hit_or_output_write() {
    let f = Fixture::new("late-trust");
    let lookup = verified(&f, body_digest(&shader()));
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        let (done, wait) = std::sync::mpsc::channel();
        let cache = &f.cache;
        let late = lookup.clone();
        let job = scope.spawn(move || {
            cache.cached(
                b"container",
                Variant::Base,
                || late,
                |_| {
                    tx.send(()).unwrap();
                    wait.recv().unwrap();
                    Ok(shader())
                },
            )
        });
        rx.recv().unwrap();
        lookup
            .trust
            .as_ref()
            .unwrap()
            .reject(b"container", Variant::Base, lookup.basis, None);
        done.send(()).unwrap();
        assert_eq!(job.join().unwrap().unwrap(), shader());
    });
    let disk = &f.cache.disk.get().unwrap().cache;
    assert!(!disk.path_for(&lookup.key).exists());
    assert_eq!(f.cache.test_probe(Fixture::key), Some(shader().dxil));
    disk.store(&lookup.key, &encode(&lookup.key, &shader())).unwrap();
    assert!(f.cache.cached_dxil(|| lookup.clone()).is_none());
}

#[test]
fn stale_local_edit_never_reads_old_entries() {
    let f = Fixture::new("stale");
    let mut lookup = verified(&f, body_digest(&shader()));
    let disk = &f.cache.disk.get().unwrap().cache;
    disk.store(&lookup.key, &encode(&lookup.key, &shader())).unwrap();
    assert_eq!(f.cache.test_probe(Fixture::key), None);
    lookup.generation = lookup.generation.wrapping_add(1);
    assert_eq!(f.cache.cached_dxil(|| lookup.clone()), None);
    assert_eq!(f.cache.hits.load(Ordering::Relaxed), 0);
}
