use super::*;

#[test]
fn only_the_exact_direct_override_is_accepted() {
    assert!(direct_override(Some("1")));
    for value in [None, Some(" 1 "), Some("true"), Some("on"), Some("0")] {
        assert!(!direct_override(value));
    }
}

fn with_marker(test: impl FnOnce(PathBuf)) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "nr-run-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let marker = dir.join("nr-session.lock");
    test(marker.clone());
    fs::remove_file(marker.with_extension("owner")).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn interrupted_session_is_consumed_once_and_only_by_the_owner() {
    with_marker(|path| {
        let acquire = || Run::acquire(path.clone(), "build");
        let mut live = acquire().unwrap();
        assert!(live.start().unwrap());
        assert!(!path.exists());
        live.arm("route=signed").unwrap();
        assert!(acquire().is_err());
        live.exit(1).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "build=build\nroute=signed\n"
        );
        drop(live);
        let mut interrupted = acquire().unwrap();
        assert!(!interrupted.start().unwrap());
        assert!(interrupted.arm("toggle").is_err());
        assert!(!path.exists());
        assert!(acquire().is_err());
        drop(interrupted);
        let mut next = acquire().unwrap();
        assert!(next.start().unwrap());
        next.arm("first").unwrap();
        next.disarm().unwrap();
        next.arm("second").unwrap();
        next.exit(0).unwrap();
        next.exit(0).unwrap();
        assert!(!path.exists());
        assert!(next.arm("late").is_err());
    });
}

#[test]
fn torn_busy_and_unwritable_markers_fail_closed() {
    with_marker(|path| {
        let acquire = || Run::acquire(path.clone(), "build").unwrap();
        let mut run = acquire();
        assert!(run.start().unwrap());
        fs::write(&path, []).unwrap();
        assert!(run.arm("cannot overwrite").is_err());
        assert!(!run.armed);
        drop(run);
        let busy = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let mut run = acquire();
        assert!(run.start().is_err());
        assert!(run.arm("busy").is_err());
        drop((busy, run));
        assert!(!acquire().start().unwrap());
        assert!(!path.exists());
        let mut run = acquire();
        assert!(run.start().unwrap());
        run.arm("ok").unwrap();
        let busy = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(run.exit(0).is_err());
        assert!(run.armed && !run.admitted);
        drop(busy);
        run.exit(0).unwrap();
        assert!(!path.exists());
    });
}

#[test]
fn failed_write_leaves_evidence_but_never_arms_a_backend() {
    with_marker(|path| {
        let mut run = Run::acquire(path.clone(), "build").unwrap();
        assert!(run.start().unwrap());
        let result = run.persist(|file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated write failure"))
        });
        assert!(result.is_err() && !run.armed);
        run.exit(0).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"partial");
        drop(run);
        let mut next = Run::acquire(path, "build").unwrap();
        assert!(!next.start().unwrap());
        assert!(!next.admitted);
    });
}

#[test]
fn clean_close_serializes_with_rearm() {
    with_marker(|path| {
        let run = Mutex::new(Run::acquire(path.clone(), "build").unwrap());
        assert!(held(&run).start().unwrap());
        std::thread::scope(|scope| {
            scope.spawn(|| held(&run).exit(0).unwrap());
            scope.spawn(|| {
                let _ = held(&run).arm("race");
            });
        });
        assert!(!path.exists());
        assert!(held(&run).arm("late").is_err());
    });
}

fn figures(budget: u64, used: u64) -> Option<crate::cardmem::Figures> {
    Some(crate::cardmem::Figures {
        system: budget + 1,
        budget,
        used,
    })
}

#[test]
fn recovery_requires_distinct_good_frames_and_room_for_the_current_size() {
    let mut p = Presenter {
        state: None,
        recovery: None,
    };
    let size = [128, 128];
    let need = 128 * 128 * 12;
    let fit = figures(need + 1, 1);
    assert!(!p.memory_blocked(0, 2, None, size, size));
    assert!(!p.memory_blocked(0, 2, figures(1, 1), size, size));
    assert!(p.memory_blocked(0, 2, figures(1, 2), size, size));
    for level in [3, 4] {
        assert!(p.memory_blocked(0, level, fit, size, size));
    }
    for frame in 1..=299 {
        assert!(p.memory_blocked(frame, 2, fit, size, size));
        assert!(p.memory_blocked(frame, 2, fit, size, size));
    }
    assert_eq!(p.recovery.as_ref().unwrap().good, 299);
    assert!(p.memory_blocked(299, 3, fit, size, size));
    assert!(p.memory_blocked(299, 2, fit, size, size));
    assert_eq!(p.recovery.as_ref().unwrap().good, 0);
    for bad in [None, figures(0, 0), figures(1, 1), figures(need, 1)] {
        assert!(p.memory_blocked(300, 2, bad, size, size));
    }
    assert!(p.memory_blocked(301, 2, fit, size, size));
    assert!(p.memory_blocked(302, 2, fit, [256, 128], size));
    assert_eq!(p.recovery.as_ref().unwrap().good, 0);
    for frame in 303..602 {
        assert!(p.memory_blocked(frame, 2, fit, size, size));
    }
    assert!(!p.memory_blocked(602, 2, fit, size, size));
    assert!(p.recovery.is_none());
}

#[test]
fn repeated_presents_cannot_evaluate_the_same_guides() {
    assert!(!fresh_dispatch(0, 1));
    assert!(!fresh_dispatch(7, 7));
    assert!(fresh_dispatch(8, 7));
}

#[test]
fn removed_device_never_retires_work_or_returns_a_reusable_fence() {
    let mut retiring = vec![(1, "feature"), (2, "textures")];
    assert_eq!(reap_completed(u64::MAX, &mut retiring), None);
    assert_eq!(retiring, [(1, "feature"), (2, "textures")]);
    assert_eq!(reap_completed(1, &mut retiring), Some(1));
    assert_eq!(retiring, [(2, "textures")]);
    assert_eq!(
        reap_completed(u64::MAX - 1, &mut retiring),
        Some(u64::MAX - 1)
    );
    assert!(retiring.is_empty());
}

#[test]
fn descriptor_reuse_waits_for_the_actual_fence() {
    let n = u64::from(VIEW_RING);
    assert!(slot_available(n, 0));
    assert!(!slot_available(n + 1, 0));
    assert!(slot_available(n + 1, 1));
    assert!(!slot_available(2 * n + 1, n));
}

#[test]
fn bad_surfaces_and_insufficient_budget_bypass_the_model() {
    let size = [1920, 1080];
    let kind = picture(PROXY_FORMAT, false).unwrap();
    let mut desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 1920,
        Height: 1080,
        MipLevels: 1,
        DepthOrArraySize: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Format: PROXY_FORMAT,
        ..Default::default()
    };
    assert!(valid_surface(&desc, size, PROXY_FORMAT, kind));
    assert!(!valid_surface(&desc, [1280, 720], PROXY_FORMAT, kind));
    assert!(!valid_surface(&desc, size, DXGI_FORMAT(24), kind));
    for height in [0, 1, 63] {
        let tiny = D3D12_RESOURCE_DESC {
            Height: height,
            ..desc
        };
        assert!(!valid_surface(&tiny, [1920, height], PROXY_FORMAT, kind));
    }
    desc.Flags = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
    assert!(!valid_surface(&desc, size, PROXY_FORMAT, kind));
    assert!(!fits_budget(None, size, size));
    assert!(!fits_budget(figures(4, 8), size, size));
    assert!(fits_budget(figures(1 << 30, 0), size, size));
}

#[test]
fn pictures_are_taken_in_8_or_10_bits_and_hdr10_in_10() {
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        DXGI_FORMAT_R10G10B10A2_TYPELESS, DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R16G16B16A16_FLOAT,
    };
    for format in [
        DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R10G10B10A2_UNORM,
    ] {
        let kind = picture(format, false).expect("an SDR picture");
        assert_eq!(
            (kind.view, kind.store, kind.srgb_view, kind.hdr),
            (format, format, false, false)
        );
    }
    // An sRGB view decodes itself. Resolve to a plain UNORM texture.
    let kind = picture(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, false).unwrap();
    assert_eq!(
        (kind.view, kind.store, kind.srgb_view),
        (
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            true
        )
    );
    let kind = picture(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, false).unwrap();
    assert_eq!(kind.store, DXGI_FORMAT_B8G8R8A8_UNORM);
    assert_eq!(
        picture(DXGI_FORMAT_R8G8B8A8_TYPELESS, false).unwrap().view,
        DXGI_FORMAT_R8G8B8A8_UNORM
    );
    // HDR10 is PQ in 10 bits; an 8-bit picture in an HDR10 swap chain
    // is not one the passes know how to read.
    let kind = picture(DXGI_FORMAT_R10G10B10A2_TYPELESS, true).expect("an HDR10 picture");
    assert_eq!((kind.view, kind.hdr), (DXGI_FORMAT_R10G10B10A2_UNORM, true));
    assert_eq!(picture(DXGI_FORMAT_R8G8B8A8_UNORM, true), None);
    assert_eq!(picture(DXGI_FORMAT_R16G16B16A16_FLOAT, false), None);
    assert_eq!(
        picture(DXGI_FORMAT_R16G16B16A16_FLOAT, true),
        None,
        "scRGB is shown as it is"
    );
}

#[test]
fn the_working_size_is_even_and_never_tiny() {
    assert_eq!(work_size([3840, 2160], 1.0), [3840, 2160]);
    assert_eq!(work_size([3840, 2160], 0.75), [2880, 1620]);
    assert_eq!(work_size([3840, 2160], 0.5), [1920, 1080]);
    assert_eq!(work_size([2560, 1440], 0.75), [1920, 1080]);
    assert_eq!(work_size([1366, 768], 0.75), [1024, 576]);
    assert_eq!(
        work_size([1365, 767], 1.0),
        [1365, 767],
        "the whole size as it is"
    );
    assert_eq!(work_size([1365, 767], 0.5), [682, 384]);
    assert_eq!(
        work_size([100, 40], 0.5),
        [64, 40],
        "64 a side, or the picture's own if smaller"
    );
}

#[test]
fn quarter_scale_keeps_even_dimensions_and_the_model_minimum() {
    assert_eq!(nearest_scale(0.25), 0.25);
    assert_eq!(nearest_scale(0.375), 0.5);
    assert_eq!(work_size([1920, 1080], 0.25), [480, 270]);
    assert_eq!(work_size([1366, 768], 0.25), [342, 192]);
    assert_eq!(work_size([320, 180], 0.25), [80, 64]);
    assert_eq!(work_size([64, 64], 0.25), [64, 64]);
}

#[test]
fn scale_edits_coalesce_and_cancel() {
    let t = Instant::now();
    let mut r = Resolution::new(1.0);
    let mut set = |ms, v| r.update(v, t + Duration::from_millis(ms));
    assert_eq!(set(0, 0.75), 1.0);
    assert_eq!(set(100, 0.5), 1.0);
    assert_eq!(set(349, 0.5), 1.0);
    assert_eq!(set(350, 0.5), 0.5);
    assert_eq!(set(400, 1.0), 0.5);
    assert_eq!(set(500, 0.5), 0.5);
    assert_eq!(set(800, 1.0), 0.5);
}

#[test]
fn feature_rejection_keeps_the_code_and_guidance_in_one_f10_row() {
    let message = failure_status(&feature_creation_error(0xbad00001));
    assert_eq!(
        message,
        "NR 0xbad00001. Check driver and Get Runtimes. Restart to retry."
    );
    assert!(message.chars().count() <= 74);
    assert!(failure_status(&"x".repeat(56)).contains("local log"));
}

#[test]
fn the_status_names_the_model_resolution() {
    assert_eq!(scale_name(1.0), "100% resolution");
    assert_eq!(scale_name(0.75), "75% resolution");
    assert_eq!(scale_name(0.5), "50% resolution");
    assert_eq!(scale_name(0.25), "25% resolution");
}

#[test]
fn the_passes_compile() {
    let code = crate::host::compile(
        SHADER,
        windows::core::s!("main"),
        windows::core::s!("cs_5_1"),
    )
    .unwrap_or_else(|e| panic!("neural rendering's shader failed to compile: {e}"));
    assert!(code.len() > 64, "bytecode unexpectedly tiny");
}

#[test]
fn guide_regions_stay_inside_their_textures() {
    assert_eq!(guide_region([1280, 720], [2560, 1440]), [1280, 720]);
    assert_eq!(
        guide_region([0, 0], [2560, 1440]),
        [2560, 1440],
        "a frame that did not say uses the whole"
    );
    assert_eq!(guide_region([4000, 720], [2560, 1440]), [2560, 720]);
}

#[test]
fn a_motion_vector_scale_of_none_is_one() {
    assert_eq!(scale_or_one(0.0), 1.0);
    assert_eq!(scale_or_one(-0.5), -0.5);
    assert_eq!(scale_or_one(1920.0), 1920.0);
}

#[test]
fn disabled_by_default_and_reset_does_not_request_guides() {
    assert!(!asked());
    assert_eq!(scale(), 1.0);
    assert_eq!(epoch(), 0);
    ask(Some(true));
    assert!(asked());
    assert_eq!(epoch(), 0, "no probe has passed");
    EPOCH.store(PENDING + 1, Relaxed);
    ACTIVE_SCALE.store(0.75_f32.to_bits(), Relaxed);
    suspend();
    assert!(asked(), "disabling the upscaler preserves the preference");
    assert_eq!(epoch(), 0, "stale guides cannot be reused");
    assert_eq!(ACTIVE_SCALE.load(Relaxed), 0);
    ask(None);
    assert!(!asked());
    assert_eq!(epoch(), 0);
}
