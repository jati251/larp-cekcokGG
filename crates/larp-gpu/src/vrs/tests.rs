use super::*;

#[test]
fn parse_larp_vrs_modes() {
    // Auto / unset resolves to FoveatedAggressive in Turbo (default for pc-optimized),
    // Foveated in non-Turbo PcOptimized, and On otherwise.
    assert_eq!(parse_mode(None, true, true), Mode::FoveatedAggressive);
    assert_eq!(parse_mode(None, false, true), Mode::FoveatedAggressive);
    assert_eq!(parse_mode(None, true, false), Mode::Foveated);
    assert_eq!(parse_mode(None, false, false), Mode::On);
    assert_eq!(parse_mode(Some(""), true, true), Mode::FoveatedAggressive);
    assert_eq!(parse_mode(Some(""), true, false), Mode::Foveated);
    assert_eq!(parse_mode(Some(""), false, false), Mode::On);
    assert_eq!(parse_mode(Some("auto"), true, true), Mode::FoveatedAggressive);
    assert_eq!(parse_mode(Some("auto"), true, false), Mode::Foveated);
    assert_eq!(parse_mode(Some("AUTO"), false, false), Mode::On);

    // Explicit overrides always win regardless of console profile or Turbo.
    assert_eq!(parse_mode(Some("off"), true, true), Mode::Off);
    assert_eq!(parse_mode(Some("0"), true, true), Mode::Off);
    assert_eq!(parse_mode(Some("false"), false, false), Mode::Off);
    assert_eq!(parse_mode(Some("on"), true, true), Mode::On);
    assert_eq!(parse_mode(Some("1"), false, true), Mode::On);
    assert_eq!(parse_mode(Some("native"), true, true), Mode::On);
    assert_eq!(parse_mode(Some("foveated"), false, true), Mode::Foveated);
    assert_eq!(parse_mode(Some("VRS+"), false, false), Mode::Foveated);
    assert_eq!(parse_mode(Some("  foveated  "), true, true), Mode::Foveated);
    assert_eq!(parse_mode(Some("foveated-aggressive"), false, false), Mode::FoveatedAggressive);
    assert_eq!(parse_mode(Some("TURBO"), false, false), Mode::FoveatedAggressive);
    assert_eq!(parse_mode(Some("VRS++"), false, false), Mode::FoveatedAggressive);

    // Unknown values fall back to auto.
    assert_eq!(parse_mode(Some("bogus"), true, true), Mode::FoveatedAggressive);
    assert_eq!(parse_mode(Some("bogus"), true, false), Mode::Foveated);
    assert_eq!(parse_mode(Some("bogus"), false, false), Mode::On);
}

#[test]
fn active_label_reflects_mode_and_hardware_tier() {
    let none = Caps { tier: 0, tile_size: 0, additional_rates: false };
    let tier1 = Caps { tier: 1, tile_size: 0, additional_rates: false };
    let tier2 = Caps { tier: 2, tile_size: 16, additional_rates: true };
    let tier2_bad_tile = Caps { tier: 2, tile_size: 0, additional_rates: true };

    assert_eq!(label_for(Mode::Off, tier2), None);
    assert_eq!(label_for(Mode::On, none), None);
    assert_eq!(label_for(Mode::Foveated, none), None);
    assert_eq!(label_for(Mode::FoveatedAggressive, none), None);
    assert_eq!(label_for(Mode::On, tier1), Some("VRS"));
    assert_eq!(label_for(Mode::On, tier2), Some("VRS"));
    assert_eq!(label_for(Mode::Foveated, tier1), Some("VRS"));
    assert_eq!(label_for(Mode::Foveated, tier2), Some("VRS+"));
    assert_eq!(label_for(Mode::Foveated, tier2_bad_tile), Some("VRS"));
    assert_eq!(label_for(Mode::FoveatedAggressive, tier1), Some("VRS"));
    assert_eq!(label_for(Mode::FoveatedAggressive, tier2), Some("VRS++"));
    assert_eq!(label_for(Mode::FoveatedAggressive, tier2_bad_tile), Some("VRS"));
}

#[test]
fn build_foveated_tiles_geometry_and_validity() {
    for &(w, h, tile) in &[(1920, 1080, 16), (2560, 1440, 16), (3840, 2160, 8), (1280, 720, 32)] {
        let (tx, ty, data) = build_foveated_tiles(w, h, tile);
        assert_eq!(tx, w.div_ceil(tile));
        assert_eq!(ty, h.div_ceil(tile));
        assert_eq!(data.len(), (tx * ty) as usize);

        // Every tile must be a valid D3D12 Tier-2 shading rate byte (no invalid values).
        for &b in &data {
            assert!(
                matches!(b, RATE_1X1 | RATE_1X2 | RATE_2X1 | RATE_2X2),
                "unexpected shading rate byte {b:#x}"
            );
        }

        // Exact screen center must be 1x1 native sharpness.
        let cx = (tx / 2) as usize;
        let cy = (ty / 2) as usize;
        assert_eq!(data[cy * tx as usize + cx], RATE_1X1, "center must be 1x1 for {w}x{h} tile={tile}");

        // All four far corners must be 2x2.
        let last_x = (tx - 1) as usize;
        let last_y = (ty - 1) as usize;
        assert_eq!(data[0], RATE_2X2, "top-left corner must be 2x2");
        assert_eq!(data[last_x], RATE_2X2, "top-right corner must be 2x2");
        assert_eq!(data[last_y * tx as usize], RATE_2X2, "bottom-left corner must be 2x2");
        assert_eq!(data[last_y * tx as usize + last_x], RATE_2X2, "bottom-right corner must be 2x2");
    }

    // Mid-periphery directional rates at 1920x1080 (tile=16 -> 120x68).
    let (tx, ty, data) = build_foveated_tiles(1920, 1080, 16);
    let mid_y = (ty / 2) as usize;
    let mid_x = (tx / 2) as usize;
    // ~77% radius along horizontal midline (nx = -0.77 -> tx ~ 14) -> 2x1.
    let horiz_ring_x = ((1.0 - 0.77) * 0.5 * tx as f32) as usize;
    assert_eq!(data[mid_y * tx as usize + horiz_ring_x], RATE_2X1);
    // ~77% radius along vertical midline (ny = -0.77 -> ty ~ 8) -> 1x2.
    let vert_ring_y = ((1.0 - 0.77) * 0.5 * ty as f32) as usize;
    assert_eq!(data[vert_ring_y * tx as usize + mid_x], RATE_1X2);

    // Degenerate zero inputs return empty safely.
    assert_eq!(build_foveated_tiles(0, 1080, 16), (0, 0, Vec::new()));
    assert_eq!(build_foveated_tiles(1920, 0, 16), (0, 0, Vec::new()));
    assert_eq!(build_foveated_tiles(1920, 1080, 0), (0, 0, Vec::new()));
}

#[test]
fn foveated_aggressive_has_more_2x2_outer_tiles_and_keeps_center_1x1() {
    for &(w, h, tile) in &[(1920, 1080, 16), (2560, 1440, 16), (3840, 2160, 8), (1280, 720, 32)] {
        let (tx, ty, normal) = build_foveated_tiles_for_mode(Mode::Foveated, w, h, tile);
        let (tx_a, ty_a, aggressive) =
            build_foveated_tiles_for_mode(Mode::FoveatedAggressive, w, h, tile);
        assert_eq!((tx, ty), (tx_a, ty_a));
        assert_eq!(normal.len(), aggressive.len());

        for &b in &aggressive {
            assert!(
                matches!(b, RATE_1X1 | RATE_1X2 | RATE_2X1 | RATE_2X2),
                "unexpected shading rate byte {b:#x}"
            );
        }

        // Center focus area stays strictly 1x1 sharp.
        let cx = (tx / 2) as usize;
        let cy = (ty / 2) as usize;
        assert_eq!(
            aggressive[cy * tx as usize + cx],
            RATE_1X1,
            "VRS++ center must stay 1x1 for {w}x{h} tile={tile}"
        );

        // Strictly more 2x2 outer tiles and strictly fewer 1x1 tiles than standard Foveated.
        let normal_2x2 = normal.iter().filter(|&&r| r == RATE_2X2).count();
        let aggr_2x2 = aggressive.iter().filter(|&&r| r == RATE_2X2).count();
        let normal_1x1 = normal.iter().filter(|&&r| r == RATE_1X1).count();
        let aggr_1x1 = aggressive.iter().filter(|&&r| r == RATE_1X1).count();
        assert!(
            aggr_2x2 > normal_2x2,
            "expected VRS++ 2x2 tiles ({aggr_2x2}) > VRS+ ({normal_2x2}) for {w}x{h} tile={tile}"
        );
        assert!(
            aggr_1x1 < normal_1x1,
            "expected VRS++ 1x1 tiles ({aggr_1x1}) < VRS+ ({normal_1x1}) for {w}x{h} tile={tile}"
        );
    }

    // Verify aggressive mid-ring (0.55..=0.76) directional shading and outer > 0.76 -> 2x2.
    let (tx, ty, data) = build_foveated_tiles_for_mode(Mode::FoveatedAggressive, 1920, 1080, 16);
    let mid_y = (ty / 2) as usize;
    let mid_x = (tx / 2) as usize;
    // ~65% radius along horizontal midline -> 2x1.
    let horiz_ring_x = ((1.0 - 0.65) * 0.5 * tx as f32) as usize;
    assert_eq!(data[mid_y * tx as usize + horiz_ring_x], RATE_2X1);
    // ~65% radius along vertical midline -> 1x2.
    let vert_ring_y = ((1.0 - 0.65) * 0.5 * ty as f32) as usize;
    assert_eq!(data[vert_ring_y * tx as usize + mid_x], RATE_1X2);
    // ~80% radius along horizontal midline (2x1 in standard Foveated, 2x2 in FoveatedAggressive!).
    let outer_x = ((1.0 - 0.80) * 0.5 * tx as f32) as usize;
    assert_eq!(data[mid_y * tx as usize + outer_x], RATE_2X2);
}

#[test]
fn sanitize_rates_and_effective_state() {
    let tier1 = Caps { tier: 1, tile_size: 0, additional_rates: false };
    let tier2_basic = Caps { tier: 2, tile_size: 16, additional_rates: false };
    let tier2_full = Caps { tier: 2, tile_size: 16, additional_rates: true };

    // Additional rates clamp to 2x2 when unsupported.
    assert_eq!(sanitize_shading_rate(RATE_4X4 as u32, false), RATE_2X2 as u32);
    assert_eq!(sanitize_shading_rate(RATE_4X4 as u32, true), RATE_4X4 as u32);
    assert_eq!(sanitize_shading_rate(0xFF, true), RATE_1X1 as u32);

    // Tier-2 foveated (both Foveated and FoveatedAggressive) on eligible full-res RT:
    // 1x1 title uses OVERRIDE, coarser title uses MAX.
    for m in [Mode::Foveated, Mode::FoveatedAggressive] {
        assert_eq!(
            effective_state(m, tier2_full, RATE_1X1 as u32, 1, true),
            (RATE_1X1 as u32, Some([COMBINER_PASSTHROUGH, COMBINER_OVERRIDE]), true)
        );
        assert_eq!(
            effective_state(m, tier2_full, RATE_2X1 as u32, 1, true),
            (RATE_2X1 as u32, Some([COMBINER_PASSTHROUGH, COMBINER_MAX]), true)
        );
        // Depth-only / shadow pass in foveated mode resets to 1x1 and unbinds SRI.
        assert_eq!(
            effective_state(m, tier2_full, RATE_2X2 as u32, 0, false),
            (RATE_1X1 as u32, None, false)
        );
    }

    // Native-only / Tier-1 forwards sanitized base rate with None combiners and no SRI.
    assert_eq!(
        effective_state(Mode::On, tier1, RATE_2X2 as u32, 1, true),
        (RATE_2X2 as u32, None, false)
    );
    assert_eq!(
        effective_state(Mode::On, tier2_basic, RATE_4X4 as u32, 1, false),
        (RATE_2X2 as u32, None, false)
    );
}

#[test]
fn foveated_eligibility_enforces_d3d12_rules() {
    let (tx, ty) = (1920u32.div_ceil(16), 1080u32.div_ceil(16));

    // Full-res 1080p color RT -> eligible.
    assert!(is_foveated_eligible(1, 1920, 1080, 1920, 1080, 1920, 1080, 1, Some((1920.0, 1080.0)), tx, ty, 16));
    // 80% DRS RT -> eligible.
    assert!(is_foveated_eligible(2, 1536, 864, 1536, 864, 1920, 1080, 1, Some((1536.0, 864.0)), tx, ty, 16));
    // Depth-only / shadow pass -> NOT eligible.
    assert!(!is_foveated_eligible(0, 1920, 1080, 1920, 1080, 1920, 1080, 1, None, tx, ty, 16));
    // Half-res RT -> NOT eligible.
    assert!(!is_foveated_eligible(1, 960, 540, 960, 540, 1920, 1080, 1, None, tx, ty, 16));
    // 4K UI overlay plane while output is 1080p -> NOT eligible (also larger than SRI!).
    assert!(!is_foveated_eligible(1, 3840, 2160, 3840, 2160, 1920, 1080, 1, None, tx, ty, 16));
    // Bound DSV larger than SRI -> NOT eligible (D3D12 validation guard!).
    assert!(!is_foveated_eligible(1, 1920, 1080, 2560, 1440, 1920, 1080, 1, None, tx, ty, 16));
    // MSAA target -> NOT eligible.
    assert!(!is_foveated_eligible(1, 1920, 1080, 1920, 1080, 1920, 1080, 4, None, tx, ty, 16));
    // Sub-viewport draw (e.g. 256x256 corner) -> NOT eligible.
    assert!(!is_foveated_eligible(1, 1920, 1080, 1920, 1080, 1920, 1080, 1, Some((256.0, 256.0)), tx, ty, 16));
}

#[test]
fn velocity_vrs_hysteresis_fast_escalate_slow_decay() {
    let mut t = VelocityTracker::new();
    assert_eq!(t.tier, MotionTier::Still);

    // Staying still never changes tier; NaN/Inf/negative inputs are safely sanitized.
    for &(ang, lin) in &[(0.0, 0.0), (0.004, 0.05), (-1.0, -5.0), (f32::NAN, f32::INFINITY)] {
        assert_eq!(t.update(ang, lin), None);
        assert_eq!(t.tier, MotionTier::Still);
    }

    // Fast escalate Still -> Moving on moderate turn.
    assert_eq!(t.update(ANGULAR_TIER1_ENTER, 0.0), Some(MotionTier::Moving));
    assert_eq!(t.tier, MotionTier::Moving);

    // Hovering inside the Schmitt-trigger deadband sustains Moving without flicker.
    for _ in 0..30 {
        assert_eq!(t.update(ANGULAR_TIER1_EXIT + 0.001, 0.0), None);
        assert_eq!(t.tier, MotionTier::Moving);
    }

    // Fast escalate Moving -> FastPan on high linear driving speed.
    assert_eq!(t.update(0.0, LINEAR_TIER2_ENTER + 0.05), Some(MotionTier::FastPan));
    assert_eq!(t.tier, MotionTier::FastPan);

    // Brief calm pause shorter than HOLD_FRAMES_STEP_DOWN does not step down.
    for _ in 0..(HOLD_FRAMES_STEP_DOWN - 1) {
        assert_eq!(t.update(0.0, 0.0), None);
        assert_eq!(t.tier, MotionTier::FastPan);
    }
    // Renewed motion resets calm hold counter.
    assert_eq!(t.update(ANGULAR_TIER2_EXIT + 0.002, 0.0), None);
    assert_eq!(t.tier, MotionTier::FastPan);

    // Full stop: holds HOLD_FRAMES_STEP_DOWN frames before FastPan -> Moving.
    for _ in 0..(HOLD_FRAMES_STEP_DOWN - 1) {
        assert_eq!(t.update(0.0, 0.0), None);
        assert_eq!(t.tier, MotionTier::FastPan);
    }
    assert_eq!(t.update(0.0, 0.0), Some(MotionTier::Moving));
    assert_eq!(t.tier, MotionTier::Moving);

    // Continues calm: holds another HOLD_FRAMES_STEP_DOWN frames before Moving -> Still.
    for _ in 0..(HOLD_FRAMES_STEP_DOWN - 1) {
        assert_eq!(t.update(0.0, 0.0), None);
        assert_eq!(t.tier, MotionTier::Moving);
    }
    assert_eq!(t.update(0.0, 0.0), Some(MotionTier::Still));
    assert_eq!(t.tier, MotionTier::Still);

    // Direct jump Still -> FastPan on sudden whip pan.
    assert_eq!(t.update(ANGULAR_TIER2_ENTER + 0.02, 0.0), Some(MotionTier::FastPan));
}

#[test]
fn velocity_vrs_tier2_additional_rates_gating() {
    for mode in [Mode::Foveated, Mode::FoveatedAggressive] {
        for &(w, h, tile) in &[(1920, 1080, 16), (2560, 1440, 16), (3840, 2160, 8)] {
            let (tx0, ty0, t0) = build_foveated_tiles_for_tier(mode, MotionTier::Still, w, h, tile, true);
            let (tx1, ty1, t1) = build_foveated_tiles_for_tier(mode, MotionTier::Moving, w, h, tile, true);
            let (tx2_no, ty2_no, t2_no) =
                build_foveated_tiles_for_tier(mode, MotionTier::FastPan, w, h, tile, false);
            let (tx2_yes, ty2_yes, t2_yes) =
                build_foveated_tiles_for_tier(mode, MotionTier::FastPan, w, h, tile, true);

            assert_eq!((tx0, ty0), (tx1, ty1));
            assert_eq!((tx0, ty0), (tx2_no, ty2_no));
            assert_eq!((tx0, ty0), (tx2_yes, ty2_yes));

            // Center pixel tile stays strictly 1x1 across all tiers.
            let center = (ty0 / 2) as usize * tx0 as usize + (tx0 / 2) as usize;
            assert_eq!(t0[center], RATE_1X1);
            assert_eq!(t1[center], RATE_1X1);
            assert_eq!(t2_no[center], RATE_1X1);
            assert_eq!(t2_yes[center], RATE_1X1);

            // Tier 0, Tier 1, and Tier 2 (additional_rates=false) MUST NEVER emit 2x4/4x2/4x4.
            for grid in [&t0, &t1, &t2_no] {
                for &b in grid {
                    assert!(
                        matches!(b, RATE_1X1 | RATE_1X2 | RATE_2X1 | RATE_2X2),
                        "unexpected additional rate {b:#x} without gating"
                    );
                }
            }

            // Tier 2 with additional_rates=true uses only valid D3D12 rates including 2x4 (0x6) & 4x2 (0x9).
            let mut saw_2x4 = false;
            let mut saw_4x2 = false;
            for &b in &t2_yes {
                assert!(
                    matches!(b, RATE_1X1 | RATE_1X2 | RATE_2X1 | RATE_2X2 | RATE_2X4 | RATE_4X2),
                    "invalid shading rate byte {b:#x}"
                );
                if b == RATE_2X4 {
                    saw_2x4 = true;
                }
                if b == RATE_4X2 {
                    saw_4x2 = true;
                }
            }
            assert!(saw_2x4, "FastPan with additional_rates=true must emit RATE_2X4 (0x6)");
            assert!(saw_4x2, "FastPan with additional_rates=true must emit RATE_4X2 (0x9)");

            // Verify directional extreme periphery placement:
            // Far left/right midline -> RATE_2X4 (0x6); far top/bottom midline -> RATE_4X2 (0x9).
            let mid_y = (ty0 / 2) as usize;
            let mid_x = (tx0 / 2) as usize;
            assert_eq!(t2_yes[mid_y * tx0 as usize], RATE_2X4);
            assert_eq!(t2_yes[mid_y * tx0 as usize + (tx0 - 1) as usize], RATE_2X4);
            assert_eq!(t2_yes[mid_x], RATE_4X2);
            assert_eq!(t2_yes[(ty0 - 1) as usize * tx0 as usize + mid_x], RATE_4X2);

            // Strict monotonic shrinkage of 1x1 focus region as motion tier increases.
            let c0 = t0.iter().filter(|&&r| r == RATE_1X1).count();
            let c1 = t1.iter().filter(|&&r| r == RATE_1X1).count();
            let c2 = t2_no.iter().filter(|&&r| r == RATE_1X1).count();
            assert!(c0 > c1 && c1 > c2, "expected 1x1 tiles Still({c0}) > Moving({c1}) > FastPan({c2})");
        }
    }
}

#[test]
fn velocity_vrs_sri_epoch_stability() {
    // Reset to Still deterministically via calm frames.
    for _ in 0..(HOLD_FRAMES_STEP_DOWN as usize * 3) {
        update_camera_motion(0.0, 0.0);
    }
    assert_eq!(active_tier(), MotionTier::Still);
    let e0 = sri_epoch();
    assert!(e0 >= 1, "sri_epoch must never be 0 (0 is uninitialized sentinel)");

    // Repeated calm frames MUST NOT bump sri_epoch.
    for _ in 0..20 {
        update_camera_motion(0.0, 0.0);
    }
    assert_eq!(sri_epoch(), e0);

    // Escalate Still -> Moving: epoch bumps by exactly 1.
    update_camera_motion(ANGULAR_TIER1_ENTER + 0.005, 0.0);
    assert_eq!(active_tier(), MotionTier::Moving);
    let e1 = sri_epoch();
    assert_eq!(e1, e0 + 1);

    // Sustained Moving frames MUST NOT bump sri_epoch.
    for _ in 0..20 {
        update_camera_motion(ANGULAR_TIER1_ENTER, 0.0);
    }
    assert_eq!(sri_epoch(), e1);

    // Escalate Moving -> FastPan: epoch bumps by exactly 1.
    update_camera_motion(ANGULAR_TIER2_ENTER + 0.01, 0.0);
    assert_eq!(active_tier(), MotionTier::FastPan);
    let e2 = sri_epoch();
    assert_eq!(e2, e1 + 1);

    // Calm decay FastPan -> Moving -> Still bumps epoch exactly twice total.
    for _ in 0..(HOLD_FRAMES_STEP_DOWN as usize - 1) {
        update_camera_motion(0.0, 0.0);
        assert_eq!(sri_epoch(), e2);
    }
    update_camera_motion(0.0, 0.0);
    assert_eq!(active_tier(), MotionTier::Moving);
    let e3 = sri_epoch();
    assert_eq!(e3, e2 + 1);

    for _ in 0..(HOLD_FRAMES_STEP_DOWN as usize - 1) {
        update_camera_motion(0.0, 0.0);
        assert_eq!(sri_epoch(), e3);
    }
    update_camera_motion(0.0, 0.0);
    assert_eq!(active_tier(), MotionTier::Still);
    let e4 = sri_epoch();
    assert_eq!(e4, e3 + 1);

    // Settled back at Still: epoch stays completely stable.
    for _ in 0..20 {
        update_camera_motion(0.0, 0.0);
    }
    assert_eq!(sri_epoch(), e4);
}

#[test]
fn cas_vrs_mode_parsing_labels_and_dlss_render_res_eligibility() {
    let tier1 = Caps { tier: 1, tile_size: 0, additional_rates: false };
    let tier2 = Caps { tier: 2, tile_size: 16, additional_rates: true };

    assert_eq!(parse_mode(Some("cas"), false, false), Mode::Adaptive);
    assert_eq!(parse_mode(Some("adaptive"), false, false), Mode::Adaptive);
    assert_eq!(parse_mode(Some("cas+"), false, false), Mode::AdaptiveAggressive);
    assert_eq!(parse_mode(Some("cas-aggressive"), false, false), Mode::AdaptiveAggressive);
    assert!(Mode::Adaptive.is_adaptive());
    assert!(Mode::Adaptive.is_sri_mode());
    assert!(!Mode::Adaptive.is_foveated());
    assert_eq!(label_for(Mode::Adaptive, tier2), Some("VRS·A"));
    assert_eq!(label_for(Mode::AdaptiveAggressive, tier2), Some("VRS·A+"));
    assert_eq!(label_for(Mode::Adaptive, tier1), Some("VRS"));

    // Effective state binds SRI for Mode::Adaptive ONLY on MRT G-buffer passes (num_rtvs >= 2),
    // keeping single-RTV forward transparent/glass passes (num_rtvs == 1) and depth-only at 1x1.
    let (r_gbuf, comb_gbuf, use_sri_gbuf) = effective_state(Mode::Adaptive, tier2, RATE_1X1 as u32, 3, true);
    assert_eq!((r_gbuf, comb_gbuf, use_sri_gbuf), (RATE_1X1 as u32, Some([COMBINER_PASSTHROUGH, COMBINER_OVERRIDE]), true));
    let (r_glass, comb_glass, use_sri_glass) = effective_state(Mode::Adaptive, tier2, RATE_1X1 as u32, 1, true);
    assert_eq!((r_glass, comb_glass, use_sri_glass), (RATE_1X1 as u32, None, false));
    let (r_d, comb_d, use_sri_d) = effective_state(Mode::Adaptive, tier2, RATE_2X2 as u32, 0, false);
    assert_eq!((r_d, comb_d, use_sri_d), (RATE_1X1 as u32, None, false));

    // Under 1440p DLSS Quality (render = 1707x960, swapchain = 2560x1440), sizing SRI to
    // render resolution makes 3D G-buffer/lighting targets (1707x960) ELIGIBLE while
    // automatically excluding 2560x1440 post-upscale HUD/UI targets (keeping UI 1x1).
    let (rtx, rty) = (1707u32.div_ceil(16), 960u32.div_ceil(16));
    assert!(is_foveated_eligible(3, 1707, 960, 1707, 960, 1707, 960, 1, Some((1707.0, 960.0)), rtx, rty, 16));
    assert!(!is_foveated_eligible(1, 2560, 1440, 2560, 1440, 1707, 960, 1, Some((2560.0, 1440.0)), rtx, rty, 16));

    // Typeless DXGI format SRV mapping.
    assert_eq!(srv_format_for(DXGI_FORMAT_R16G16B16A16_TYPELESS), DXGI_FORMAT_R16G16B16A16_FLOAT);
    assert_eq!(srv_format_for(DXGI_FORMAT_R16G16_TYPELESS), DXGI_FORMAT_R16G16_FLOAT);
    assert_eq!(srv_format_for(DXGI_FORMAT_R8_UINT), DXGI_FORMAT_R8_UINT);
}

#[test]
fn cas_vrs_hlsl_compiles_cleanly_cs_5_1() {
    use windows::core::s;
    let bytecode = crate::host::compile(CAS_VRS_HLSL, s!("main"), s!("cs_5_1"))
        .expect("CAS_VRS_HLSL must compile cleanly with D3DCompile cs_5_1");
    assert!(!bytecode.is_empty());
}
