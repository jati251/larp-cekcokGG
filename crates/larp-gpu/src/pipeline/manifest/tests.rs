use super::*;

fn encode(identity: &[u8; IDENTITY], entries: Vec<([u8; 16], [u8; 16])>) -> Vec<u8> {
    let mut bytes = snapshot(identity, entries.into_iter());
    finish_snapshot(&mut bytes);
    bytes
}

#[test]
fn checkpoint_sorts_by_the_full_key_and_preserves_key_name_pairs() {
    let identity = [7; IDENTITY];
    let entries = (0..513u32).rev().map(|n| {
        let key = u128::from(n);
        (key.to_be_bytes(), (!key).to_be_bytes())
    });
    let mut bytes = snapshot(&identity, entries);
    finish_snapshot(&mut bytes);
    let decoded = decode(&bytes, &identity).unwrap();
    assert_eq!(decoded.len(), 513);
    for key in 0..513u128 {
        assert_eq!(decoded[&key.to_be_bytes()], (!key).to_be_bytes());
    }
}

fn parts() -> Parts {
    Parts {
        dir: b"F:/cache/pipelines/blobs".to_vec(),
        exe: [1; 32],
        translation: [2; 32],
        postfx: Strips::default(),
        diagnostics: false,
        replacements: [3; 32],
        samplers: b"title places",
        modules: [b"d3d12.dll: C:/w/d3d12.dll".to_vec(), b"D3D12Core.dll: not loaded".to_vec()],
        env: vec![(b"LARP_X".to_vec(), b"1".to_vec())],
    }
}

#[test]
fn a_host_float_mode_changes_the_translation_identity() {
    let settings = larp_shader::emit::effective_settings();
    let with_bits = |bits| {
        let mut copy = settings.clone();
        copy.float_bits = bits;
        translation_settings_for(&copy)
    };
    assert_ne!(with_bits(0), with_bits(1));
    assert_ne!(with_bits(1), with_bits(0b111));
    assert_eq!(with_bits(0b101), with_bits(0b101));
}

#[test]
fn every_part_changes_the_identity() {
    type Flip = fn(&mut Parts);
    let flips: [(&str, Flip); 16] = [
        ("dir", |p| p.dir.push(b'2')),
        ("exe", |p| p.exe[31] ^= 1),
        ("translation settings", |p| p.translation[0] ^= 1),
        ("depth of field left out", |p| p.postfx.dof = true),
        ("vignette left out", |p| p.postfx.vignette = true),
        ("dark edges left out", |p| p.postfx.gradient = true),
        ("heat haze left out", |p| p.postfx.heat_haze = true),
        ("diagnostics", |p| p.diagnostics = true),
        ("replacements", |p| p.replacements[5] ^= 1),
        ("samplers refused", |p| p.samplers = b"this run's places"),
        ("samplers unordered", |p| p.samplers = b"unordered"),
        ("d3d12", |p| p.modules[0].push(b'!')),
        ("d3d12core", |p| p.modules[1] = b"D3D12Core.dll: C:/w/D3D12Core.dll".to_vec()),
        ("env value", |p| p.env[0].1 = b"2".to_vec()),
        ("env added", |p| p.env.push((b"VKD3D_CONFIG".to_vec(), b"fault".to_vec()))),
        ("env split", |p| p.env[0] = (b"LARP_X1".to_vec(), Vec::new())),
    ];
    let base = parts().identity();
    assert_eq!(base, parts().identity(), "deterministic");
    let mut seen = std::collections::HashSet::from([base]);
    for (name, flip) in flips {
        let mut p = parts();
        flip(&mut p);
        assert!(seen.insert(p.identity()), "{name} did not change the identity");
    }
}

#[test]
fn the_environment_leaves_out_runtime_knobs() {
    let vars = [
        "LARP_LOADED_DETILE", "LARP_SDL", "LARP_HDR_PAPER_WHITE", "LARP_HDR_MAX_NITS",
        "LARP_UPLOAD_ARENA_SHARED", "LARP_UPLOAD_ARENA_AHEAD", "LARP_HEAP_GROW_ONE", "LARP_UPLOAD_HEAP_RETAIN",
        "LARP_ASYNC_RESIDENT", "LARP_MIPS_READ_POOL", "LARP_TEXTURE_ALLOC_INFO_CACHE", "LARP_TEXHEAP_FAST_SEARCH",
        "LARP_CARD_HEAP_MB", "LARP_TEX_BLOCK_MB", "LARP_COMPACT_TIMING", "LARP_COMPACT_TEXTURES",
        "LARP_PRELOAD", "LARP_PRELOAD_FLUSH_S", "LARP_KEEP_GRAPHICS_PIPELINES", "LARP_KEEP_DRAWN_PIPELINES",
        "LARP_KEEP_WORLD_LOAD", "LARP_QUAD_PREWARM", "LARP_QUAD_VARIANT_WAIT", "LARP_PIPELINE_BLOBS_MEMORY_MB",
        "LARP_PIPELINE_WAIT_MS", "LARP_PIPELINE_HOLD_PRIORITY", "LARP_WORKER_STACK_MB", "LARP_LOG",
        "LARP_LOG_FILE", "LARP_CARD_TIMES", "LARP_WARM_MANIFEST", "LARP_HIDE_PIPELINE_BANNER",
        "LARP_GAME_LANGUAGE", "LARP_WEATHER_FIX", "LARP_RAIN_FIX", "LARP_VSYNC", "LARP_NO_TEARING", "larp_log", "PATH", "LARPX",
        "LARP_SHADER_REPLACE", "VKD3D_CONFIG", "LARP_PRELOADX", "Larp_Pipeline_Blobs",
    ];
    let env = blob_env(vars.iter().rev().map(|k| (OsString::from(k), OsString::from("v"))));
    let names: Vec<&[u8]> = env.iter().map(|(k, _)| k.as_slice()).collect();
    assert_eq!(names, [&b"LARP_PRELOADX"[..], b"LARP_SHADER_REPLACE", b"Larp_Pipeline_Blobs", b"VKD3D_CONFIG"]);
}

#[test]
fn view_stripes_only_changes_runtime_locking() {
    let base = parts();
    let with = |key: &str, value: &str| {
        let mut changed = base.clone();
        changed.env.extend(blob_env([(OsString::from(key), OsString::from(value))].into_iter()));
        changed.identity()
    };
    let absent = base.identity();
    assert_eq!(with("LARP_VIEW_STRIPES", "0"), absent);
    assert_eq!(with("LARP_VIEW_STRIPES", "1"), absent);
    assert_eq!(with("Larp_View_Stripes", "1"), absent);
    assert_ne!(with("LARP_VIEW_STRIPES_EXTRA", "1"), absent);
}

#[test]
fn runtime_changes_reuse_entries_but_description_inputs_do_not() {
    let base = parts();
    let bytes = encode(&base.identity(), vec![(name(1), name(2))]);
    let with = |key: &str| {
        let mut changed = base.clone();
        changed.env.extend(blob_env([(OsString::from(key), OsString::from("1"))].into_iter()));
        decode(&bytes, &changed.identity())
    };
    for key in [
        "LARP_LOADED_DETILE", "LARP_SDL", "LARP_HDR_PAPER_WHITE", "LARP_HDR_MAX_NITS", "LARP_HDR_REFRESH",
        "LARP_NO_TEARING", "LARP_PERF_OVERLAY", "LARP_PANEL_SCALE", "LARP_OVERLAY_THEME", "LARP_DLSS_PRESET",
        "LARP_XESS_FG", "Larp_Input_Script", "LARP_PROMPTS", "LARP_MNK_BINDINGS", "LARP_DS_TRIGGERS",
        "LARP_DS_TRIGGER_STRENGTH", "LARP_DS_TRIGGER_RUMBLE", "LARP_DS_HAPTICS", "LARP_DS_LIGHTBAR",
        "LARP_DS_TOUCHPAD", "LARP_DS_SDL", "LARP_OWNED", "LARP_DSTORAGE_CACHE_GB", "LARP_DSTORAGE_PRIORITY",
        "LARP_SUBRENDER_WORKERS", "LARP_ADAPTIVE_MIP_LIMITS",
        "LARP_ASYNC_COMPUTE", "LARP_HOST_RAM_FLOOR_MB", "LARP_RECORD_PRIORITY", "LARP_TEXTURE_AT_CACHE",
        "LARP_TITLE_PRIORITY_MAX", "LARP_CORES", "LARP_AUDIO_CORES", "LARP_AUDIO_LOGICAL_CAP",
        "LARP_AUDIO_MMCSS", "LARP_AUDIO_TIMING",
        "LARP_MIXER_CADENCE", "LARP_PIPELINE_RECOVERY", "LARP_RAIN_FIX",
        "LARP_PIPELINE_WORKERS", "LARP_IN_WORLD_PIPELINE_WORKERS", "LARP_PRELOAD_THREADS", "LARP_PRELOAD_CPU",
        "LARP_CONTROLS", "LARP_NV_COMPILER_PRIO", "LARP_LAZY_PIPELINES", "LARP_LAZY_DRAWN_REPLAY",
        "LARP_CUT_PSO_PRELOAD", "LARP_WARM_SIBLINGS",
        "LARP_DATA_DIR", "LARP_TILES_AFTER_COPIES", "LARP_COMPILER_GUARD", "LARP_AMD_FAST_FP",
        "LARP_SHADOW_SLABS", "LARP_COPY_SLAB", "LARP_DEFER_LISTS", "LARP_ALLOCATOR_RESETS",
        "LARP_DLSS_BIAS_MASK", "LARP_ALIAS_SHARE", "LARP_ALIAS_OWN", "LARP_ALIAS_WHOLE", "LARP_ALIAS_SHARE_MIN",
        "LARP_THIN_STREAM_YIELD", "LARP_THIN_THREADS", "LARP_THIN_EARLY_PRIORITY", "LARP_THIN_LARGEST_FIRST", "LARP_THIN_TRACE_MS",
        "LARP_DRIVER_CACHE_TRIM", "LARP_KEEP_MIN_FREE_MB", "LARP_INFLATE_CACHE_MB", "LARP_INFLATE_STATS", "LARP_ARENA_KEEP",
        "LARP_CAPTURE", "LARP_CAPTURE_FULLRES", "LARP_CAPTURE_WORLD", "LARP_CAPTURE_WORLD_EVERY",
        "LARP_CAPTURE_FRAMES",
        "LARP_REPLAY_CAPTURE", "LARP_REPLAY_AFTER", "LARP_REPLAY_LIVE", "LARP_REPLAY_UNPACED",
        "LARP_TABLE_REPLAY_CAPTURE", "LARP_TABLE_REPLAY_AFTER",
        "LARP_RR_FRESH_FRAMES", "LARP_PSO_BIND_TRACE_US", "LARP_PSO_PREBIND",
        "LARP_FRAME_RATE", "LARP_MEM_LOG", "LARP_LOG_FILE",
        "LARP_TRANSITION_RUNS", "LARP_COALESCE_LIST_BARRIERS",
        "LARP_DLSS_PATH", "LARP_FSR_PATH", "LARP_XESS_PATH",
        "LARP_STRIPED_SWEEP", "LARP_UPLOAD_TAILS",
        "LARP_DISABLE_ECOQOS", "LARP_PROMOTED_STAGE_CACHE",
        "LARP_HEAP_PASS_DEFER_WAIT", "LARP_ENTRY_BUSY_DIRECT", "LARP_HEAP_SCATTER", "LARP_HEAP_GAP",
        "LARP_ASYNC_PRELUDE_SPLIT", "LARP_CARD_CLOCK",
        "LARP_DSTORAGE_STORE_ZLIB", "LARP_DSTORAGE_ZLIB_CAP_MB", "LARP_INFLATE", "LARP_DSTORAGE_CACHE_CHECK",
        "LARP_STAGED_MEMO", "LARP_TRANSIENT_TABLE_CACHE", "LARP_BUNDLE_RECORD_CACHE", "LARP_DSP_SIMD", "LARP_COALESCE_MIXED_BARRIERS",
        "LARP_TEXEVENT_THREADS", "LARP_XMA_SIMD",
        "LARP_SUBRENDER_LPT", "LARP_SUBRENDER_FAST_POP", "LARP_SUBRENDER_A2_FIRST",
        "LARP_SUBRENDER_BOOST_PRIORITY",
        "LARP_LPT_HOIST_DEP", "LARP_LPT_DYNAMIC_POP",
        "LARP_LIGHTING_SPLIT", "LARP_LIGHTING_SPLIT_3WAY", "LARP_LIGHTING_SPLIT_4WAY",
        "LARP_LIGHTING_3WAY_SYNC", "LARP_LIGHTING_BOOST", "LARP_LIGHTING_PROF",
        "LARP_P11_SPLIT", "LARP_RT_PHASE_BOOST",
        "LARP_SEND_AS_PREPARED", "LARP_SEND_AS_PREPARED_PARTS", "LARP_SEND_AS_PREPARED_MIN_WEIGHT",
        "LARP_SEND_AS_PREPARED_MAX_INFLIGHT",
    ] {
        let entries = with(key).unwrap_or_else(|| panic!("{key} invalidated the manifest"));
        assert_eq!(entries.get(&name(1)), Some(&name(2)));
    }
    for key in [
        "LARP_INPUT_SCRIPT_2", "LARP_DS_UNKNOWN", "LARP_MIP_BIAS", "LARP_SHADER_REPLACE", "LARP_DLSS_INT8",
        "LARP_MODS_DIR", "LARP_NO_MODS", "LARP_MNK",
        "LARP_CAPTURE_UNKNOWN", "LARP_CAPTURE_WORLD_UNKNOWN", "LARP_CAPTUREX",
        "LARP_REPLAY_UNKNOWN", "LARP_TABLE_REPLAY_UNKNOWN",
        "LARP_FSR_PATH_EXTRA",
        "LARP_MIXER_CADENCE_UNKNOWN", "LARP_PIPELINE_RECOVERY_UNKNOWN",
        "LARP_FRAME_RATE_UNKNOWN", "LARP_MEM_LOG_UNKNOWN",
        "LARP_SEND_AS_PREPARED_UNKNOWN",
        "LARP_MFG_UNLOCKER", "LARP_RT", "LARP_AMD_GLASS_PREPASS", "VKD3D_CONFIG",
    ] {
        assert!(with(key).is_none(), "{key} must stay in the identity");
    }
}

#[test]
fn runtime_guards_and_splits_preserve_blob_and_manifest_identity() {
    let base = parts();
    let bytes = encode(&base.identity(), vec![(name(1), name(2))]);
    for key in [
        "LARP_INSTANCE_LIST_GUARD", "LARP_NR_DIRECT_LEGACY",
        "LARP_LIGHTING_SPLIT", "LARP_P11_SPLIT",
    ] {
        for spelling in [key.to_owned(), key.replace("LARP_", "Larp_")] {
            assert!(!affects_blobs(OsStr::new(&spelling)));
            assert!(affects_blobs(OsStr::new(&format!("{spelling}_EXTRA"))));
            for value in ["0", "1"] {
                let mut changed = base.clone();
                changed.env.extend(blob_env([(OsString::from(&spelling), OsString::from(value))].into_iter()));
                assert_eq!(base.identity(), changed.identity());
                assert_eq!(decode(&bytes, &changed.identity()).unwrap().get(&name(1)), Some(&name(2)));
            }
        }
    }
    assert!(affects_blobs(OsStr::new("LARP_MFG_UNLOCKER")));
}

#[test]
fn nonrt_vram_switches_preserve_blob_and_manifest_identity() {
    let base = parts();
    let bytes = encode(&base.identity(), vec![(name(1), name(2))]);
    for key in [
        "LARP_PLACE_MOVE", "LARP_COPY_ADMIT_RESERVE_MB", "LARP_COPY_SLAB_BUDGET", "LARP_COPY_SLAB_BINS", "LARP_COPY_SLAB_REUSE",
        "LARP_BIND_SPARE_TRIM", "LARP_IDLE_INDIRECT_CAP_MB",
        "LARP_ASYNC_CLOSE", "LARP_CBV_SCRATCH_REUSE", "LARP_SECONDARY_MIP_BIAS",
    ] {
        assert!(affects_blobs(OsStr::new(&format!("{key}_EXTRA"))));
        for spelling in [key.to_owned(), key.to_ascii_lowercase()] {
            assert!(!affects_blobs(OsStr::new(&spelling)));
            for value in ["0", "1", "auto", "dry", "16", "768"] {
                let mut changed = base.clone();
                changed.env.extend(blob_env([(OsString::from(&spelling), OsString::from(value))].into_iter()));
                assert_eq!(base.identity(), changed.identity());
                assert_eq!(decode(&bytes, &changed.identity()).unwrap().get(&name(1)), Some(&name(2)));
            }
        }
    }
}

#[test]
fn rt_memory_settings_preserve_blob_and_manifest_identity() {
    let base = parts();
    let bytes = encode(&base.identity(), vec![(name(1), name(2))]);
    for key in ["LARP_RT_COMPACT_PREBUILT", "LARP_RT_COMPACT_MOST", "LARP_RT_SLAB_HEAPS"] {
        assert!(!affects_blobs(OsStr::new(key)));
        for value in ["0", "1", "256"] {
            let mut changed = base.clone();
            changed.env.extend(blob_env([(OsString::from(key), OsString::from(value))].into_iter()));
            assert_eq!(base.identity(), changed.identity());
            assert_eq!(decode(&bytes, &changed.identity()).unwrap().get(&name(1)), Some(&name(2)));
        }
    }
}

#[test]
fn worker_counts_preserve_the_warm_manifest() {
    // A warm start adds workers unless one of the first three asks for a
    // count. Asking must not itself make the next start a cold one.
    for name in [
        "LARP_PIPELINE_WORKERS", "LARP_PRELOAD_THREADS", "LARP_PRELOAD_CPU",
        "LARP_IN_WORLD_PIPELINE_WORKERS", "LARP_PIPELINE_RECOVERY",
    ] {
        assert!(!affects_blobs(OsStr::new(name)), "{name}");
    }
}

#[test]
fn runtime_knobs_never_name_a_description_input() {
    let inputs = larp_shader::SWITCHES.iter().copied().chain(["LARP_SHADER_REPLACE", "LARP_PIPELINE_BLOBS"]);
    for input in inputs {
        assert!(affects_blobs(OsStr::new(input)), "{input} is left out of the identity");
        assert!(!RUNTIME_ONLY.contains(&input), "{input} is listed as runtime-only");
    }
    for knob in RUNTIME_ONLY {
        assert!(!affects_blobs(OsStr::new(knob)), "{knob}");
    }
}

fn state(loaded: &Loaded) -> std::sync::RwLockWriteGuard<'_, State> {
    state_write(loaded)
}

fn name(n: u8) -> [u8; 16] {
    [n; 16]
}

fn fixture(label: &str) -> io::Result<PathBuf> {
    let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("larp-manifest-{label}-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

#[test]
fn shared_blob_directory_keeps_both_identities_across_a_b_a() -> io::Result<()> {
    let dir = fixture("shared")?;
    let identity = |mods: &str| {
        let mut p = parts();
        p.env = blob_env([(OsString::from("LARP_MODS_DIR"), OsString::from(mods))].into_iter());
        p.identity()
    };
    let a = identity("mods/a");
    let b = identity("mods/b");
    assert_ne!(a, b);
    for (id, blob) in [(a, name(2)), (b, name(3))] {
        let (loaded, _) = load_from(&dir, id, Mode::On);
        assert!(state(&loaded).entries.is_empty());
        assert!(flush_loaded(&loaded).is_none());
        *state(&loaded) = State { entries: Entries::from([(name(1), blob)]), dirty: true };
        assert_eq!(flush_loaded(&loaded).unwrap()?, 1);
    }
    for (id, blob) in [(a, name(2)), (b, name(3))] {
        let (loaded, _) = load_from(&dir, id, Mode::On);
        let listed = state(&loaded).entries.get(&name(1)).copied();
        assert_eq!(listed, Some(blob));
        assert_eq!(warm_decision(loaded.mode, true, listed.is_some(), false), Warm::Normal);
        assert_eq!(warm_decision(loaded.mode, true, listed.is_some(), true), Warm::Skip);
        assert!(flush_loaded(&loaded).is_none());
    }
    assert_eq!(std::fs::read_dir(&dir)?.count(), 2);
    std::fs::remove_dir_all(dir)
}

#[test]
fn v1_is_never_imported_or_overwritten_even_when_publication_retries() -> io::Result<()> {
    let dir = fixture("rollback")?;
    let identity = parts().identity();
    let hex = blake3::Hash::from_bytes(identity).to_hex();
    let v1_paths = [dir.join("warm-manifest-v1.bin"), dir.join(format!("warm-manifest-v1-{hex}.bin"))];
    let mut v1 = b"VICMAN01".to_vec();
    v1.extend_from_slice(&identity);
    v1.extend_from_slice(&name(1));
    v1.extend_from_slice(&name(2));
    for path in &v1_paths {
        std::fs::write(path, &v1)?;
    }

    let (loaded, found) = load_from(&dir, identity, Mode::Verify);
    assert_eq!(found, "none");
    assert_eq!(loaded.path, dir.join(format!("warm-manifest-v2-{hex}.bin")));
    assert!(state(&loaded).entries.is_empty());
    assert!(flush_loaded(&loaded).is_none());
    *state(&loaded) = State { entries: Entries::from([(name(1), name(3))]), dirty: true };
    // Block the final rename after the temporary file was written.
    std::fs::create_dir(&loaded.path)?;
    assert!(flush_loaded(&loaded).unwrap().is_err());
    assert!(state(&loaded).dirty);
    assert_eq!(std::fs::read_dir(&dir)?.count(), 3);
    std::fs::remove_dir(&loaded.path)?;
    assert_eq!(flush_loaded(&loaded).unwrap()?, 1);
    let bytes = encode(&identity, vec![(name(1), name(3))]);
    for _ in 0..2 {
        let (again, found) = load_from(&dir, identity, Mode::On);
        assert_eq!(found, "current");
        assert_eq!(state(&again).entries.get(&name(1)), Some(&name(3)));
        assert!(flush_loaded(&again).is_none());
        assert_eq!(std::fs::read(&loaded.path)?, bytes);
    }
    for path in v1_paths {
        assert_eq!(std::fs::read(path)?, v1);
    }
    std::fs::remove_dir_all(dir)
}

#[test]
fn damaged_manifest_rebuilds_from_new_descriptions_only() -> io::Result<()> {
    let dir = fixture("recovery")?;
    let id = parts().identity();
    let path = manifest_path(&dir, &id);
    std::fs::create_dir(&path)?;
    let (unreadable, _) = load_from(&dir, id, Mode::On);
    assert!(state(&unreadable).entries.is_empty());
    assert!(flush_loaded(&unreadable).is_none());
    std::fs::remove_dir(&path)?;
    let mut damaged = encode(&id, vec![(name(1), name(2)), (name(5), name(6))]);
    let mut truncated = damaged.clone();
    truncated.drain(HEADER + RECORD..HEADER + 2 * RECORD);
    damaged[HEADER + RECORD + 16] ^= 1;
    for bytes in [damaged, truncated, vec![0; HEADER - 1], encode(&[8; IDENTITY], vec![(name(1), name(3))])] {
        std::fs::write(&path, bytes)?;
        let (loaded, found) = load_from(&dir, id, Mode::On);
        assert_eq!(found, "invalid manifest");
        assert!(state(&loaded).entries.is_empty());
        let listed = state(&loaded).entries.contains_key(&name(1));
        assert_eq!(warm_decision(loaded.mode, true, listed, true), Warm::Normal);
        assert!(flush_loaded(&loaded).is_none());
        *state(&loaded) = State { entries: Entries::from([(name(1), name(4))]), dirty: true };
        assert_eq!(flush_loaded(&loaded).unwrap()?, 1);
        let (recovered, _) = load_from(&dir, id, Mode::On);
        assert_eq!(state(&recovered).entries, Entries::from([(name(1), name(4))]));
        assert!(flush_loaded(&recovered).is_none());
    }
    std::fs::remove_dir_all(dir)
}

#[test]
fn publication_bounds_only_recognized_manifests() -> io::Result<()> {
    use std::time::{Duration, UNIX_EPOCH};
    let dir = fixture("retention")?;
    let old = |i: usize| manifest_path(&dir, &[i as u8; IDENTITY]);
    for i in 1..=KEEP_MANIFESTS + 1 {
        std::fs::write(old(i), encode(&[i as u8; IDENTITY], vec![]))?;
        let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + i as u64 * 60);
        File::options().write(true).open(old(i))?.set_modified(time)?;
    }
    let hex = blake3::Hash::from_bytes([92; IDENTITY]).to_hex();
    let untouched = [
        dir.join("warm-manifest-v1.bin"),
        dir.join(format!("warm-manifest-v1-{hex}.bin")),
        old(90),
        old(91).with_extension("123.tmp"),
    ];
    for path in &untouched {
        std::fs::write(path, encode(&[92; IDENTITY], vec![]))?;
        File::options().write(true).open(path)?.set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000))?;
    }
    std::fs::create_dir(old(93))?;
    // The oldest file is still in use, without any new entries to save.
    let (warm, found) = load_from(&dir, [1; IDENTITY], Mode::On);
    assert_eq!(found, "current");
    assert!(flush_loaded(&warm).is_none());
    let (loaded, _) = load_from(&dir, [99; IDENTITY], Mode::On);
    state(&loaded).dirty = true;
    assert_eq!(flush_loaded(&loaded).unwrap()?, 0);
    assert!(loaded.path.is_file());
    for i in 1..=KEEP_MANIFESTS + 1 {
        assert_eq!(old(i).is_file(), i == 1 || i > 3, "file {i}");
    }
    assert!(old(93).is_dir());
    assert!(untouched.iter().all(|path| path.is_file()));
    std::fs::remove_dir_all(dir)
}

#[test]
fn manifest_only_checkpoint_retries_after_a_write_error() -> io::Result<()> {
    let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("larp-checkpoint-{}-{nonce}", std::process::id()));
    let entries = Entries::from([(name(1), name(2))]);
    let (loaded, _) = load_from(&dir, [7; IDENTITY], Mode::On);
    *state(&loaded) = State { entries: entries.clone(), dirty: true };
    // A file in the directory's place forces a real failed write.
    std::fs::write(&dir, b"occupied")?;
    assert!(flush_loaded(&loaded).unwrap().is_err());
    assert!(state(&loaded).dirty);
    std::fs::remove_file(&dir)?;
    assert_eq!(flush_loaded(&loaded).unwrap()?, 1);
    assert_eq!(decode(&std::fs::read(&loaded.path)?, &loaded.identity), Some(entries));
    assert!(!state(&loaded).dirty);
    assert!(flush_loaded(&loaded).is_none());
    std::fs::remove_file(&loaded.path)?;
    std::fs::remove_dir(dir)
}

#[test]
fn v2_round_trips_deterministically_and_replaces_the_whole_file() -> io::Result<()> {
    let identity = [7u8; IDENTITY];
    let entries = vec![(name(1), name(2)), (name(3), name(4)), (name(5), name(6))];
    let bytes = encode(&identity, entries.clone());
    assert_eq!(bytes.len(), HEADER + 3 * RECORD + blake3::OUT_LEN);
    let (body, digest) = bytes.split_at(HEADER + 3 * RECORD);
    assert_eq!(&body[..MAGIC.len()], b"VICMAN02");
    assert_eq!(digest, blake3::hash(body).as_bytes());
    let expected: Entries = entries.iter().copied().collect();
    assert_eq!(decode(&bytes, &identity), Some(expected));
    assert_eq!(bytes, encode(&identity, entries.iter().rev().copied().collect()));
    assert_eq!(decode(&bytes, &[8u8; IDENTITY]), None);
    let empty = encode(&identity, vec![]);
    assert_eq!(decode(&empty, &identity), Some(Entries::new()));

    let dir = fixture("replace")?;
    let path = manifest_path(&dir, &identity);
    write_whole(&path, &bytes)?;
    write_whole(&path, &empty)?;
    assert_eq!(std::fs::read(&path)?, empty);
    assert_eq!(std::fs::read_dir(&dir)?.count(), 1, "no temporary file left");
    std::fs::remove_dir_all(dir)
}

#[test]
fn any_damaged_byte_truncation_or_suffix_rejects_the_whole_snapshot() {
    let id = parts().identity();
    let mut bytes = encode(&id, vec![(name(1), name(2)), (name(3), name(4))]);
    for i in 0..bytes.len() {
        assert!(decode(&bytes[..i], &id).is_none(), "truncated to {i} bytes");
        bytes[i] ^= 1;
        assert!(decode(&bytes, &id).is_none(), "flipped byte {i}");
        bytes[i] ^= 1;
    }
    for n in 1..=RECORD {
        bytes.push(9);
        assert!(decode(&bytes, &id).is_none(), "{n} extra bytes");
    }
}

#[test]
fn even_a_matching_digest_requires_a_v2_header_and_whole_sorted_unique_records() {
    let id = parts().identity();
    let check_invalid = |mut body: Vec<u8>| {
        let digest = blake3::hash(&body);
        body.extend_from_slice(digest.as_bytes());
        assert!(decode(&body, &id).is_none());
    };
    let mut body = encode(&id, vec![(name(1), name(2)), (name(3), name(4))]);
    body.truncate(HEADER + 2 * RECORD);
    let mut v1 = body.clone();
    v1[..MAGIC.len()].copy_from_slice(b"VICMAN01");
    check_invalid(v1);
    let mut torn = body.clone();
    torn.pop();
    check_invalid(torn);
    body[HEADER..HEADER + 16].copy_from_slice(&name(3));
    check_invalid(body.clone());
    body[HEADER..HEADER + 16].copy_from_slice(&name(5));
    check_invalid(body);
}

#[test]
fn only_32_hex_digit_keys_and_names_are_kept() {
    let key = "0123456789abcdef0123456789abcdef";
    let name = "fedcba9876543210fedcba9876543210";
    assert_eq!(hex16(key).map(|b| to_hex(&b)).as_deref(), Some(key));
    let mut entries = Entries::new();
    assert!(note_into(&mut entries, key, name));
    assert!(!note_into(&mut entries, key, name), "the same entry is no change");
    for bad in [
        "",
        "abc",
        "0123456789abcdef0123456789abcde",
        "0123456789abcdef0123456789abcdef0",
        "0123456789ABCDEF0123456789abcdef",
        "0123456789abcdef0123456789abcdeg",
    ] {
        assert_eq!(hex16(bad), None, "{bad:?}");
        assert!(!note_into(&mut entries, bad, name));
        assert!(!note_into(&mut entries, key, bad));
    }
    assert_eq!(entries.len(), 1);
}

#[test]
fn a_name_of_this_runs_own_is_never_kept_and_drops_the_entry() {
    let key = "0123456789abcdef0123456789abcdef";
    let name = "fedcba9876543210fedcba9876543210";
    let later = "00112233445566778899aabbccddeeff";
    let mut entries = Entries::new();
    assert!(!described_into(&mut entries, key, Some(name), true));
    assert!(described_into(&mut entries, key, Some(name), false));
    assert!(!described_into(&mut entries, key, None, false));
    assert!(described_into(&mut entries, key, Some(later), true));
    assert!(entries.is_empty());
}

#[test]
fn the_decision_passes_over_only_a_listed_blob_only_pipeline_on_disk() {
    for mode in [Mode::Off, Mode::On, Mode::Verify] {
        for warming in [false, true] {
            for listed in [false, true] {
                for on_disk in [false, true] {
                    let expected = match (mode, warming && listed && on_disk) {
                        (Mode::On, true) => Warm::Skip,
                        (Mode::Verify, true) => Warm::Verify,
                        _ => Warm::Normal,
                    };
                    assert_eq!(warm_decision(mode, warming, listed, on_disk), expected);
                }
            }
        }
    }
}

#[test]
fn the_switch_reads_off_verify_and_on() {
    let mode = |value: Option<&str>| parse_mode(value.map(OsStr::new));
    for off in ["0", "off", "OFF", " false ", "no", "No", "0\r"] {
        assert_eq!(mode(Some(off)), Mode::Off, "{off:?}");
    }
    assert_eq!(mode(Some("verify")), Mode::Verify);
    assert_eq!(mode(Some(" Verify")), Mode::Verify);
    for on in [None, Some("1"), Some(""), Some(" "), Some("on"), Some("TRUE"), Some("yes")] {
        assert_eq!(mode(on), Mode::On, "{on:?}");
    }
    for bogus in ["2", "disabled", "verify-all", "\"0\""] {
        assert_eq!(mode(Some(bogus)), Mode::On, "{bogus:?}");
    }
}
