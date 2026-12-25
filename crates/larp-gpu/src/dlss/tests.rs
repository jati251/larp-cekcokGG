#[test]
fn jitter_overrides_apply_only_to_the_selected_backend() {
    let j = [0.25, -0.5];
    for ngx in [None, Some(false), Some(true)] {
        for local in [false, true] {
            for (fsr, xess) in [(true, false), (false, true), (false, false)] {
                let parsed = super::signed_jitter(j, super::dlss_negates(fsr, xess, ngx));
                let actual = super::signed_jitter(parsed, xess && local);
                let flip = if xess { local } else { !fsr && ngx == Some(true) };
                assert_eq!(actual, if flip { [-0.25, 0.5] } else { j });
            }
        }
    }
}

use super::{
    Console, DLSS, Duration, FSR, Instant, Mutex, OWN, QUALITY, SrBackoff, SrIdle, XESS,
    feature_request, scaled_size, native_allowed, perf_quality,
    resolved_scale, sanitize_pre_exposure,
};

#[test]
fn auto_follows_the_profile_and_explicit_scales_survive_switches() {
    use super::{ASKED_SCALE, DEFAULT, Relaxed, TAKEN, ask_scale, render_size, request_for, upscaler_of};
    // Keep the process-wide console, live selection and mip bias private.
    const CHILD: &str = "LARP_TEST_UPSCALER_PROFILES";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed;"), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        return;
    }
    assert_eq!(ASKED_SCALE.load(Relaxed), DEFAULT);
    for backend in [DLSS, FSR, XESS] {
        for console in [Console::SeriesX, Console::SeriesS, Console::SeriesX] {
            crate::console::set(console);
            let series_s = console == Console::SeriesS;
            // Supply an available backend without loading a vendor runtime.
            let take = || {
                let selection = request_for(console, backend, ASKED_SCALE.load(Relaxed), Some((1920, 1080)));
                assert_eq!(upscaler_of(selection), backend);
                TAKEN.store(selection, Relaxed);
                f32::from_bits(selection as u32)
            };
            assert_eq!(take(), if series_s { QUALITY } else { 0.5 });
            let (w, h, expected) = if series_s {
                (1920, 1080, (1280, 720))
            } else {
                (3840, 2160, (1920, 1088))
            };
            assert_eq!(render_size(w, h), expected);
            for explicit in [0.77, 2.0 / 3.0, 0.58, 1.0 / 3.0, 0.5] {
                ask_scale(Some(explicit));
                assert_eq!(take(), explicit as f32);
            }
            assert_eq!(render_size(1920, 1080), (960, 544));
            assert_eq!(render_size(3440, 1440), (1728, 720));
            if backend == DLSS {
                ask_scale(Some(1.0));
                assert_eq!(take(), 1.0);
            }
            ask_scale(None);
            assert_eq!(take(), if series_s { QUALITY } else { 0.5 });
            assert_eq!(render_size(w, h), expected);
        }
    }
}

#[test]
fn taau_ignores_host_modes_even_across_profile_changes() {
    let own = super::request_for(Console::SeriesX, OWN, super::DEFAULT, None);
    assert_eq!(super::upscaler_of(own), OWN);
    assert_eq!(super::dlss_mip_scale(own, None), None);
    for console in [Console::SeriesS, Console::SeriesX] {
        for bits in [super::DEFAULT, QUALITY.to_bits(), 0.5_f32.to_bits(), 1.0_f32.to_bits()] {
            assert_eq!(super::request_for(console, OWN, bits, Some((1920, 1080))), own);
        }
    }
}

#[test]
fn unavailable_reports_only_the_selected_runtime_error() {
    use super::{DEFAULT, OnceLock, unavailable};
    let errors = ["ngx", "ffx", "intel"].map(|s| OnceLock::from(s.to_owned()));
    for (backend, detail) in [(DLSS, "DLSS: ngx"), (FSR, "FSR: ffx"), (XESS, "XeSS: intel")] {
        assert_eq!(unavailable(backend, "none", &errors), format!("Not there: none. {detail}."));
    }
    for backend in [DEFAULT, OWN, 4] {
        assert_eq!(unavailable(backend, "none", &errors), "Not there: none.");
    }
    assert_eq!(unavailable(DLSS, "no hooks", &[OnceLock::new()]), "Not there: no hooks.");
}

#[test]
fn frame_history_forwards_the_evaluated_reset_across_gaps_and_switches() {
    use super::{AtomicU64, evaluate_with_history};
    let sr = AtomicU64::new(0);
    let rr = AtomicU64::new(0);
    // The caller supplies the title reset or a change of mode. A gap
    // in this feature's dispatch numbers can also force a reset.
    for (feature, dispatch, requested, expected) in [
        (&sr, 1, false, false),
        (&sr, 2, false, false),
        (&sr, 4, false, true),
        (&sr, 5, false, false),
        (&sr, 6, true, true),
        (&rr, 7, true, true),
        (&rr, 8, false, false),
        (&sr, 9, true, true),
        (&sr, 10, false, false),
    ] {
        let published = evaluate_with_history(feature, dispatch, requested, |reset| {
            assert_eq!(reset, expected, "NGX dispatch {dispatch}");
            1
        });
        assert_eq!(published, Ok(expected), "generation dispatch {dispatch}");
    }
}

#[test]
fn frame_history_only_publishes_the_successful_fallback() {
    use super::{AtomicU64, evaluate_with_history};
    const FAILED: u32 = 0xBAD0_0001;
    // A failed switch away from continuous SR must not reset SR.
    // Conversely, falling back from continuous RR must reset SR.
    for was_rr in [false, true] {
        let rr = AtomicU64::new(if was_rr { 5 } else { 4 });
        let sr = AtomicU64::new(if was_rr { 4 } else { 5 });
        let attempt = evaluate_with_history(&rr, 6, !was_rr, |reset| {
            assert_eq!(reset, !was_rr);
            FAILED
        });
        assert_eq!(attempt, Err(FAILED));
        assert_eq!(evaluate_with_history(&sr, 6, was_rr, |_| 1), Ok(was_rr));
        assert_eq!(evaluate_with_history(&sr, 7, false, |_| 1), Ok(false));
    }
    let sr = AtomicU64::new(5);
    assert_eq!(evaluate_with_history(&sr, 6, false, |_| FAILED), Err(FAILED));
    assert_eq!(evaluate_with_history(&sr, 7, false, |_| 1), Ok(true));
}

#[test]
fn reactive_mask_missing_or_invalid_does_not_bind_or_transition() {
    // None covers an opt-out, null resource or absent host copy. The
    // unsupported state must not accidentally turn into COMMON.
    for state in [None, Some(0), Some(1 << 7), Some(1 << 6), Some(0x8000_0004), Some(2 | 4)] {
        let (input, restore) = super::reactive_input::<u32, _>(
            state,
            false,
            |_, _| panic!("unexpected barrier"),
            || panic!("unexpected input"),
        );
        assert_eq!(input, None);
        assert!(restore.is_none());
    }
}

#[test]
fn reactive_mask_alias_keeps_the_copy_destination_in_common() {
    let (input, restore) = super::reactive_input(
        Some(crate::ffx::STATE_UNORDERED_ACCESS),
        true,
        |_, _| panic!("producer state does not apply to the alias"),
        || Some(7),
    );
    assert_eq!(input, Some(7));
    assert!(restore.is_none());
}

#[test]
fn reactive_mask_compute_read_needs_no_transition() {
    for state in [4, 4 | 8, 4 | 16] {
        let (input, restore) = super::reactive_input(
            Some(state),
            false,
            |_, _| panic!("unexpected barrier"),
            || Some(7),
        );
        assert_eq!(input, Some(7));
        assert!(restore.is_none());
    }
}

#[test]
fn reactive_mask_scopes_both_evaluations_and_restores_on_early_exit() {
    use std::cell::RefCell;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Step { Barrier(u32, u32), Lookup, Rr, Sr }
    use Step::*;
    for (state, before) in [(1, 0), (2, 8), (8, 0x80), (16, 0x800), (32, 0x400), (256, 4), (512, 0x10)] {
        for (found, rr_ok, sr_ready) in [(false, false, false), (true, true, false), (true, false, false), (true, false, true)] {
            let trace = RefCell::new(Vec::new());
            let execute = || {
                let (input, restore) = super::reactive_input(
                    Some(state),
                    false,
                    |from, to| trace.borrow_mut().push(Barrier(from, to)),
                    || {
                        trace.borrow_mut().push(Lookup);
                        found.then_some(7)
                    },
                );
                if !found {
                    assert_eq!(input, None);
                    assert!(restore.is_none());
                    return;
                }
                assert_eq!(input, Some(7));
                trace.borrow_mut().push(Rr);
                if !rr_ok {
                    if !sr_ready {
                        return; // failure to create the fallback feature
                    }
                    trace.borrow_mut().push(Sr);
                }
                drop(restore);
            };
            execute();
            let mut expected = vec![Barrier(before, 0x40), Lookup];
            if found { expected.push(Rr); }
            if sr_ready { expected.push(Sr); }
            expected.push(Barrier(0x40, before));
            assert_eq!(trace.into_inner(), expected);
        }
    }
}

#[test]
fn aligned_dlss_sizes_and_ngx_modes_do_not_depend_on_capacity() {
    for (scale, expected, mode) in [
        (1.0, (1920, 1080), 5), (0.77, (1472, 832), 2), (QUALITY, (1280, 720), 2),
        (0.58, (1120, 624), 1), (0.5, (960, 544), 0), (1.0 / 3.0, (640, 368), 3),
    ] {
        let (w, h) = scaled_size(1920, 1080, scale, DLSS);
        assert_eq!((w, h), expected);
        for console in [Console::SeriesS, Console::SeriesX] {
            let request = feature_request(console, Some((1920, 1080)), [1920, 1088], [w as u32, h as u32], [1920, 1080], true);
            assert_eq!(request.quality, mode);
            assert_eq!(request.render, [1920, 1080]);
        }
    }
    for backend in [FSR, XESS] {
        assert_eq!(scaled_size(1920, 1080, 0.5, backend), (960, 544));
    }
}

#[test]
fn scaled_reflection_buffers_have_no_partial_tiles() {
    assert_eq!(scaled_size(3440, 1440, 0.58, DLSS), (2000, 832));
    assert_eq!(scaled_size(2560, 1440, 0.58, DLSS), (1488, 832));
    assert_eq!(scaled_size(3440, 1440, 0.6003, DLSS), (2064, 864));
    for (width, height) in [(1920, 1080), (2560, 1440), (3440, 1440), (3840, 2160)] {
        for scale in [0.77, QUALITY, 0.58, 0.5, 1.0 / 3.0] {
            let (w, h) = scaled_size(width, height, scale, DLSS);
            assert_eq!((w % 16, h % 16), (0, 0));
            assert!(w <= width && h <= height);
        }
        assert_eq!(scaled_size(width, height, 1.0, DLSS), (width, height));
    }
}

#[test]
fn overlay_reads_one_complete_dispatch() {
    let sizes = [1707, 960, 2560, 1440];
    assert_eq!(super::unpack_sizes(super::pack_sizes(sizes)), sizes);
    assert_eq!(super::pack_sizes([1920, 0, 1920, 1080]), 0);
    assert_eq!(super::pack_sizes([65536, 720, 1920, 1080]), 0);
}

#[test]
fn series_s_native_requires_checked_pools_dlss_and_an_exact_supported_output() {
    let s = Console::SeriesS;
    for (w, h) in [(1280, 720), (1280, 800), (1664, 936), (1680, 1050), (1920, 1080), (1920, 1200), (2560, 1440)] {
        assert_eq!(resolved_scale(1.0, s, DLSS, Some((w, h))), 1.0);
        assert_eq!(scaled_size(w as i32, h as i32, 1.0, DLSS), (w as i32, h as i32));
    }
    for output in [None, Some((0, 0)), Some((2560, 1600)), Some((3840, 2160))] {
        assert!(!native_allowed(s, DLSS, output));
        assert_eq!(resolved_scale(1.0, s, DLSS, output), QUALITY);
    }
    let ok = Some((1280, 720));
    for backend in [OWN, FSR, XESS] {
        assert_eq!(resolved_scale(1.0, s, backend, ok), QUALITY);
    }
    for scale in [0.98, 0.99] {
        assert_eq!(resolved_scale(scale, s, DLSS, ok), QUALITY);
    }
    for scale in [0.77, QUALITY, 0.58, 0.5, 1.0 / 3.0] {
        assert_eq!(resolved_scale(scale, s, DLSS, None), scale);
    }
    assert_eq!(resolved_scale(1.0, Console::SeriesX, DLSS, None), 1.0);
    assert_eq!(resolved_scale(1.0, Console::SeriesX, FSR, None), 1.0);
}

#[test]
fn series_s_ngx_does_not_infer_dlaa_from_capacity_or_width_alone() {
    let output = [1280, 720];
    for render in [[1280, 704], [1264, 720], [848, 480]] {
        let request = feature_request(Console::SeriesS, Some((1280, 720)), output, render, output, false);
        assert_eq!(request.quality, 2);
    }
    for budget in [None, Some((1280, 800))] {
        let request = feature_request(Console::SeriesS, budget, output, output, output, false);
        assert_eq!(request.quality, 2);
    }
}

#[test]
fn early_mip_scale_tracks_only_dlss_then_uses_the_aligned_width() {
    let selected = |backend: u32| (u64::from(backend) << super::UPSCALER_SHIFT) | u64::from(QUALITY.to_bits());
    assert_eq!(super::dlss_mip_scale(selected(DLSS), None), Some(QUALITY));
    let measured = 848.0 / 1280.0;
    assert_eq!(super::dlss_mip_scale(selected(DLSS), Some(measured)), Some(measured));
    for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert_eq!(super::dlss_mip_scale(selected(DLSS), Some(invalid)), None);
    }
    for backend in [OWN, FSR, XESS] {
        assert_eq!(super::dlss_mip_scale(selected(backend), None), None);
        assert_eq!(super::dlss_mip_scale(selected(backend), Some(measured)), None);
    }
}

#[test]
fn late_rr_creation_only_prepares_a_vacant_non_refused_sr_request() {
    let output = [1920, 1080];
    let sr = feature_request(Console::SeriesX, None, output, [1280, 720], output, true);
    for packed in [true, false] {
        let rr = super::FeatureRequest { packed: Some(packed), ..sr };
        assert!(super::standby_request(rr, false, None) == Some(sr));
        assert!(super::standby_request(rr, true, None).is_none());
        assert!(super::standby_request(rr, false, Some(sr)).is_none());
        let other = super::FeatureRequest { quality: 0, ..sr };
        let refused = Some(other);
        assert!(super::standby_request(rr, false, refused) == Some(sr));
        let mut slot = super::FeatureSlot { refused, ..Default::default() };
        slot.install_standby(&None);
        assert!(slot.feature.is_none() && slot.refused == refused);
        slot.install_standby(&Some(std::sync::Arc::new(sr)));
        assert!(slot.feature.as_deref() == Some(&sr));
        assert!(super::standby_request(other, false, slot.refused).is_none());
    }
}

#[test]
fn sr_on_8gb_requires_three_seconds_of_consecutive_rr_before_release() {
    use super::{Arc, FeatureSlot, keep_sr_room, release_idle};
    let in_flight = Arc::new(());
    let slot = Mutex::new(FeatureSlot { feature: Some(in_flight.clone()), ..Default::default() });
    let backoff = Mutex::new(SrBackoff::Armed);
    let start = Instant::now();
    let rr = |dispatch, ms| {
        release_idle(&slot, |idle| {
            idle.after_rr(dispatch, None, start + Duration::from_millis(ms), &backoff, || keep_sr_room(7 << 30, 5 << 30))
        })
    };
    assert!(!rr(1, 0));
    assert!(!rr(2, 3000)); // A pause alone is not enough.
    // Missing dispatches represent SR fallbacks or skipped evaluations.
    assert!(!rr(4, 4000));
    assert!(!rr(5, 4022));
    assert!(!rr(6, 4044));
    assert!(!rr(7, 4066));
    assert!(!rr(8, 6999));
    assert_eq!(Arc::strong_count(&in_flight), 2);
    assert!(rr(9, 7000));
    assert_eq!(Arc::strong_count(&in_flight), 1);
    assert!(!rr(10, 7016));
}

#[test]
fn sr_on_12gb_stays_until_headroom_changes() {
    use super::{keep_sr_room, prewarm_room};
    let gb = 1u64 << 30;
    let (budget, used) = (101 * gb / 10, 88 * gb / 10);
    assert!(keep_sr_room(budget, used));
    assert!(!prewarm_room(budget, used));
    assert!(keep_sr_room(10 * gb, 9 * gb));
    assert!(!keep_sr_room(10 * gb - 1, 0));
    assert!(!keep_sr_room(budget, budget + 1));
    let mut idle = SrIdle::default();
    let backoff = Mutex::new(SrBackoff::Armed);
    let start = Instant::now();
    let mut queries = 0;
    for dispatch in 0..=60 {
        let now = start + Duration::from_millis(dispatch * 100);
        assert!(!idle.after_rr(dispatch + 1, None, now, &backoff, || {
            queries += 1;
            keep_sr_room(budget, used)
        }));
    }
    assert_eq!(queries, 1);
    assert!(idle.after_rr(62, None, start + Duration::from_millis(6100), &backoff, || {
        keep_sr_room(budget, budget - gb + 1)
    }));
}

#[test]
fn quick_sr_recreation_disables_auto_release_across_contexts_for_the_session() {
    let start = Instant::now();
    for (delay_ms, release_again) in [(14_999, false), (15_000, true)] {
        let mut backoff = Mutex::new(SrBackoff::Armed);
        let run = |now: Instant, backoff: &Mutex<SrBackoff>| {
            let mut idle = SrIdle::default();
            (1..=4).any(|n| idle.after_rr(n, None, now + Duration::from_secs(n - 1), backoff, || false))
        };
        assert!(run(start, &backoff));
        let released = start + Duration::from_secs(3);
        backoff.get_mut().unwrap().created(released + Duration::from_millis(delay_ms));
        assert_eq!(run(released + Duration::from_secs(30), &backoff), release_again);
        if !release_again {
            backoff.get_mut().unwrap().created(released + Duration::from_secs(60));
            assert!(!run(released + Duration::from_secs(120), &backoff));
        }
    }
}

#[test]
fn sr_explicit_overrides_bypass_the_budget_and_grace_period() {
    let backoff = Mutex::new(SrBackoff::Disabled);
    for (value, keep) in [
        ("1", true), (" true ", true), ("ON", true), ("Yes", true),
        ("0", false), ("False", false), ("off", false), (" no ", false),
    ] {
        let mut idle = SrIdle::default();
        let setting = super::sr_override(value);
        assert_eq!(setting, Some(keep));
        for dispatch in 1..=5 {
            assert_eq!(idle.after_rr(dispatch, setting, Instant::now(), &backoff, || panic!("unexpected query")), !keep);
        }
    }
    assert_eq!(super::sr_override(""), None);
    assert_eq!(super::sr_override("auto"), None);
}

#[test]
fn sr_prewarm_respects_budget_and_available_room() {
    assert!(!super::prewarm_room(8 << 30, 1 << 30));
    assert!(!super::prewarm_room(11 << 30, 10 << 30));
    assert!(!super::prewarm_room(11 << 30, 12 << 30));
    assert!(super::prewarm_room(11 << 30, 9 << 30));
}

#[test]
fn sanitize_pre_exposure_guards_non_finite_and_non_positive() {
    assert_eq!(sanitize_pre_exposure(0.0), 1.0);
    assert_eq!(sanitize_pre_exposure(-0.0), 1.0);
    assert_eq!(sanitize_pre_exposure(-2.5), 1.0);
    assert_eq!(sanitize_pre_exposure(f32::NAN), 1.0);
    assert_eq!(sanitize_pre_exposure(f32::INFINITY), 1.0);
    assert_eq!(sanitize_pre_exposure(f32::NEG_INFINITY), 1.0);
    assert_eq!(sanitize_pre_exposure(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
    assert_eq!(sanitize_pre_exposure(0.25), 0.25);
    assert_eq!(sanitize_pre_exposure(4.0), 4.0);
}

/// Each mode's render width on the title's grid, at the common output
/// widths, gives that mode's perf-quality value.
#[test]
fn perf_quality_by_mode_on_the_grid() {
    let modes = [(1.0, 5), (0.77, 2), (2.0 / 3.0, 2), (0.58, 1), (0.5, 0), (1.0 / 3.0, 3)];
    for output in [1280, 1920, 2560, 3440, 3840] {
        for (scale, expected) in modes {
            let lines = (f64::from(output) * scale / 16.0 + 0.5).floor() as i32;
            let width = lines.min(output / 16).max(1) * 16;
            assert_eq!(perf_quality(width as f32 / output as f32), expected, "{output} at {scale}");
        }
    }
}
