use super::*;

#[test]
fn layout_scan_uses_active_single_pad_inputs_and_prefers_the_original_button() {
    #[repr(C)]
    struct Sources {
        capacity: u32,
        count: u32,
        entries: u64,
    }

    let entries: [[u32; 3]; 4] = [
        [0x3007, NO_SOURCE, 0], // Xbox X
        [0x3006, 0x300a, 0],   // A + L3 chord
        [RIGHT_X, NO_SOURCE, 0],
        [0x1020, NO_SOURCE, 0], // native KBM source
    ];
    let sources = Sources {
        capacity: 4,
        count: 4,
        entries: entries.as_ptr() as u64,
    };
    let base = 0x1_4000_0000;
    let mut mapping = [0u64; 9];
    mapping[0] = base + CLASS_PLAIN;
    mapping[2] = std::ptr::addr_of!(sources) as u64;
    let address = mapping.as_ptr() as u64;
    assert_eq!(unsafe { active_pad_sources(base, address, true) }, None);
    mapping[8] = 1 << 8; // active flag at +0x41
    let mask = unsafe { active_pad_sources(base, mapping.as_ptr() as u64, true) }.unwrap();
    assert_eq!(mask, 1 << 7);
    assert_eq!(choose_pad_source(mask, 5), Some(7));
    assert_eq!(choose_pad_source(mask | (1 << 5), 5), Some(5));
    assert_eq!(choose_pad_source(mask | (1 << 6), 5), None);
}

fn standard_without_reload() -> LayoutMasks {
    let mut masks = LayoutMasks::default();
    for (from, to) in [(6, 10), (10, 5), (7, 6)] {
        masks.include(LayoutTarget { source: from, specific: false }, 1 << to);
    }
    masks
}

#[test]
fn standard_interaction_keeps_reload_and_crouch_distinct_when_reload_is_absent() {
    let layout = standard_without_reload().resolve(Some(Seat::None));
    assert_eq!([7, 5, 10, 6].map(|from| layout.source(from)), [6, 7, 5, 10]);
    let caps = larp_game::prompts::KeyCapLayout::foot(|from| layout.source(from));
    assert_eq!(caps.foot_label(7), Some(5), "X shows the reload key");
    assert_eq!(caps.foot_label(5), Some(10), "B shows the crouch key");
    assert_eq!(caps.foot_label(6), Some(7), "A shows the jump key");
}

#[test]
fn standard_interaction_completes_unusable_reload_records() {
    let base = 0x1_4000_0000;
    let foot = Some(Seat::None);
    let st = EngineState {
        layout_seat: foot,
        layout_targets: ["INPUT_SPRINT", "INPUT_DUCK", "INPUT_JUMP", "INPUT_RELOAD"]
            .map(|name| layout_target(foot, joaat(name))).to_vec(),
        ..Default::default()
    };
    let mut controls = [[0u8; CONTROL_SIZE]; 4];
    let entries = [
        [0x300a, NO_SOURCE, 0],
        [0x3005, NO_SOURCE, 0],
        [0x3006, NO_SOURCE, 0],
        [0x3004, 0x3006, 0],
    ];
    let sets = entries.each_ref().map(|entry| [1u64 | (1 << 32), entry.as_ptr() as u64]);
    let mut mappings = [[0u64; 9]; 4];
    for (i, mapping) in mappings.iter_mut().enumerate() {
        controls[i][CONTROL_FLAGS_OFFSET as usize] = CONTROL_ENABLED_BIT;
        mapping[0] = base + CLASS_PLAIN;
        mapping[2] = sets[i].as_ptr() as u64;
        mapping[3] = i as u64;
        mapping[8] = 1 << 8;
    }
    let scan = |controls: &[[u8; CONTROL_SIZE]; 4], mappings: &[[u64; 9]; 4]| {
        let candidates = mappings.each_ref().map(|mapping| mapping.as_ptr() as u64);
        unsafe { read_layout(base, controls.len(), controls.as_ptr() as u64, &st, &candidates) }
    };
    let standard = PadLayout::with_routes(&[(6, 10), (10, 5), (7, 6), (5, 7)]);
    assert_eq!(scan(&controls, &mappings), standard, "active chord");
    controls[3][CONTROL_FLAGS_OFFSET as usize] = 0;
    assert_eq!(scan(&controls, &mappings), standard, "active but disabled");
    controls[3][CONTROL_FLAGS_OFFSET as usize] = CONTROL_ENABLED_BIT;
    mappings[3][2] = 0;
    assert_eq!(scan(&controls, &mappings), standard, "unreadable source set");
    mappings[3][8] = 0;
    assert_eq!(scan(&controls, &mappings), standard, "no active reload");
}

#[test]
fn standard_interaction_respects_other_assignments_and_contexts() {
    let foot = Some(Seat::None);
    for seat in [None, Some(Seat::Driver), Some(Seat::BoatDriver)] {
        assert_eq!(standard_without_reload().resolve(seat).source(5), 5);
    }
    let classic = PadLayout::default();
    let standard = PadLayout::with_routes(&[(6, 10), (10, 5), (7, 6), (5, 7)]);
    let mut masks = LayoutMasks::default();
    for &(_, source) in FOOT {
        masks.common[source as usize] = 1 << source;
    }
    assert_eq!(masks.resolve(foot), classic);
    for (source, mask, expected) in [
        (5, 0, standard),
        (5, 1 << 7, standard),
        (5, (1 << 7) | (1 << 6), standard), // only X is free
        (5, 1 << 5, classic),
        (5, 1 << 4, classic),
        (5, (1 << 4) | (1 << 6), classic),
        (11, 1 << 7, classic), // cover claims X
        (9, 1 << 8, classic),  // collides with literal LB
        (6, 1 << 4, classic),  // ambiguous sprint
        (4, (1 << 9) | (1 << 11), classic), // unrelated ambiguity
    ] {
        let mut masks = standard_without_reload();
        masks.include(LayoutTarget { source, specific: false }, mask);
        assert_eq!(masks.resolve(foot), expected, "source {source}, mask {mask:#x}");
    }
    for missing in [6, 7, 10] {
        let mut masks = standard_without_reload();
        masks.common[missing] = 0;
        assert_eq!(masks.resolve(foot), classic);
    }
}

#[test]
fn every_primary_assignment_preserves_all_literal_and_remapped_destinations() {
    let mut masks = LayoutMasks::default();
    for mut combination in 0..5usize.pow(4) {
        for from in [5, 6, 7, 10] {
            masks.common[from] = [0, 1 << 5, 1 << 6, 1 << 7, 1 << 10][combination % 5];
            combination /= 5;
        }
        let layout = masks.resolve(Some(Seat::None));
        let mut actual = std::array::from_fn::<_, 16, _>(|from| layout.source(from as u8));
        actual.sort_unstable();
        assert_eq!(actual, std::array::from_fn(|i| i as u8));
    }
}

#[test]
fn vehicle_layout_prefers_its_own_controls_and_never_leaks_into_foot_input() {
    let car = Some(Seat::Driver);
    let boat = Some(Seat::BoatDriver);
    let common = layout_target(car, joaat("INPUT_VEH_ACCELERATE")).unwrap();
    let specific = layout_target(car, joaat("INPUT_VEH_CAR_ACCELERATE")).unwrap();
    assert_eq!(layout_target(boat, joaat("INPUT_VEH_CAR_ACCELERATE")), None);
    assert_eq!(layout_target(car, joaat("INPUT_SPRINT")), None);
    assert_eq!(layout_target(None, joaat("INPUT_VEH_HORN")), None);
    let mut masks = LayoutMasks::default();
    masks.include(common, 1 << 5);
    assert_eq!(masks.resolve(car).source(12), 5);
    masks.include(specific, 1 << 7);
    masks.include(layout_target(car, joaat("INPUT_VEH_HORN")).unwrap(), 1 << 6);
    let active = masks.resolve(car);
    assert_eq!((active.source(12), active.source(10)), (7, 6));
    let packed = PadLayout::tag(Seat::Driver) | active.0;
    assert_eq!(PadLayout::for_seat(packed, Seat::Driver), active);
    assert_eq!(PadLayout::for_seat(packed, Seat::None), PadLayout::default());
    assert_eq!(PadLayout::for_seat(packed, Seat::BoatDriver), PadLayout::default());
    masks.include(specific, 1 << 8);
    assert_eq!(masks.resolve(car).source(12), 12, "ambiguous assignments stay literal");
}

#[test]
fn joaat_matches_known_title_controls() {
    assert_eq!(joaat("INPUT_NEXT_WEAPON"), HASH_NEXT_WEAPON);
    assert_eq!(joaat("INPUT_PREV_WEAPON"), HASH_PREV_WEAPON);
    assert_eq!(joaat("INPUT_JUMP"), HASH_JUMP);
    assert_eq!(joaat("INPUT_HUD_QUICK_SELECT_NEXT_ITEM"), HASH_HUD_QUICK_SELECT_NEXT_ITEM);
    assert_eq!(joaat("INPUT_HUD_QUICK_SELECT_PREV_ITEM"), HASH_HUD_QUICK_SELECT_PREV_ITEM);
    assert_eq!(joaat("INPUT_VEH_HEADLIGHT_NEXT"), HASH_VEH_HEADLIGHT_NEXT);
    assert_eq!(joaat("INPUT_QUICK_THROW_AIM"), HASH_QUICK_THROW_AIM);
    assert_eq!(joaat("INPUT_DETONATE"), HASH_DETONATE);
    assert_eq!(joaat("INPUT_SCOPED_DETONATE"), HASH_SCOPED_DETONATE);
    assert_eq!(joaat("INPUT_SWITCH_SHOULDER"), HASH_SWITCH_SHOULDER);
    assert_eq!(joaat("INPUT_DIVE"), HASH_DIVE);
    assert_eq!(joaat("INPUT_VEH_CAR_AIM"), HASH_VEH_CAR_AIM);
    assert_eq!(joaat("INPUT_VEH_BOAT_AIM"), HASH_VEH_BOAT_AIM);
    assert!(MINIGAME_RIGHT_STICK_HASHES.contains(&0xbd20_44f6)); // INPUT_LOCKPICK_RIGHT_LR
    assert!(MINIGAME_RIGHT_STICK_HASHES.contains(&0x1aaa_e62a)); // INPUT_LOCKPICK_RIGHT_UD
    assert!(MINIGAME_RIGHT_STICK_HASHES.contains(&0x4fd4_e558)); // INPUT_MINIGAME_FISHING_RIGHT_AXIS_X
    assert!(MINIGAME_RIGHT_STICK_HASHES.contains(&0x95f2_f193)); // INPUT_MINIGAME_FISHING_RIGHT_AXIS_Y
    assert!(MINIGAME_RIGHT_STICK_HASHES.contains(&0x39ce_21f8)); // INPUT_MINIGAME_ROTATE_RIGHT_STICK_X
    assert!(MINIGAME_RIGHT_STICK_HASHES.contains(&0x4b91_c57f)); // INPUT_MINIGAME_ROTATE_RIGHT_STICK_Y
    assert!(MINIGAME_RIGHT_STICK_HASHES.contains(&0x8ca2_e22a)); // van slim jim break-in, X
    assert!(MINIGAME_RIGHT_STICK_HASHES.contains(&0xbba2_a415)); // van slim jim break-in, Y
    // Case-insensitive parity.
    assert_eq!(joaat("input_next_weapon"), joaat("INPUT_NEXT_WEAPON"));
}

#[test]
fn reserved_scroll_does_not_leak_or_block_the_other_direction() {
    for (delta, expected) in [(120, WheelDir::Down), (-120, WheelDir::Up)] {
        let cfg = mnk::NativeActionSettings {
            reserve_wheel_up: delta > 0,
            reserve_wheel_down: delta < 0,
            ..Default::default()
        };
        let mut p = WheelPulse::default();
        p.scroll(2 * delta + delta / 2);
        assert!(p.poll(1000).is_some());
        assert_eq!(p.poll_for(1001, cfg), None);
        assert_eq!(p.rest, 0);
        assert_eq!(p.poll(1002), None);
        p.scroll(-delta);
        assert_eq!(p.poll_for(1003, cfg), Some(expected));
    }
}

#[test]
fn wheel_pulse_holds_100ms_with_60ms_gap() {
    let mut p = WheelPulse::default();
    // Two downward notches queued.
    p.scroll(-240);
    assert_eq!(p.poll(1000), Some(WheelDir::Down));
    assert_eq!(p.poll(1050), Some(WheelDir::Down));
    assert_eq!(p.poll(1099), Some(WheelDir::Down));
    // Released at 1100 ms; stays in 60 ms gap until 1160 ms.
    assert_eq!(p.poll(1100), None);
    assert_eq!(p.poll(1159), None);
    // Second notch starts at 1160 ms and holds for 100 ms.
    assert_eq!(p.poll(1160), Some(WheelDir::Down));
    assert_eq!(p.poll(1259), Some(WheelDir::Down));
    assert_eq!(p.poll(1260), None);

    // Direction reversal clears opposite-direction backlog.
    p.scroll(-360);
    p.scroll(120);
    assert_eq!(p.poll(1400), Some(WheelDir::Up));
    assert_eq!(p.poll(1600), None);
}

#[test]
fn active_context_reader_detects_lockpick_mapping() {
    #[repr(C, align(8))]
    struct FakeMapping {
        bytes: [u8; 0x60],
    }
    #[repr(C, align(8))]
    struct FakeGroup {
        bytes: [u8; 0x790],
    }

    let mut mapping = FakeMapping { bytes: [0; 0x60] };
    let lockpick_ctl: u16 = 0x003d;
    mapping.bytes[0x18..0x1a].copy_from_slice(&lockpick_ctl.to_le_bytes());
    mapping.bytes[0x41] = 0; // initially inactive

    let list_entries: [u64; 1] = [std::ptr::addr_of!(mapping) as u64];

    let mut group = FakeGroup { bytes: [0xff; 0x790] };
    // Slot 2 occupied (< 0x80) with key = RIGHT_X (0x3012), list A pointing at `list_entries`.
    group.bytes[2] = 0x01;
    let rec_off = 0x10 + 2 * 0x78;
    group.bytes[rec_off..rec_off + 4].copy_from_slice(&RIGHT_X.to_le_bytes());
    group.bytes[rec_off + 0x0c..rec_off + 0x10].copy_from_slice(&1u32.to_le_bytes());
    group.bytes[rec_off + 0x10..rec_off + 0x18]
        .copy_from_slice(&(list_entries.as_ptr() as u64).to_le_bytes());
    group.bytes[rec_off + 0x1c..rec_off + 0x20].copy_from_slice(&0u32.to_le_bytes());

    let gptr = std::ptr::addr_of!(group) as u64;
    let minigame_ctls = [lockpick_ctl, 0x01a5];
    let camera_ctls = [0x0007u16];

    // Inactive mapping -> false.
    assert_eq!(
        unsafe { scan_minigame_active_in_map(1, gptr, 0, 0, &minigame_ctls, &camera_ctls).stick },
        (StickContext::Idle, None)
    );

    // Activate known minigame mapping (+0x41 = 1) -> detected immediately.
    mapping.bytes[0x41] = 1;
    assert_eq!(
        unsafe { scan_minigame_active_in_map(1, gptr, 0, 0, &minigame_ctls, &camera_ctls).stick },
        (StickContext::Minigame, Some(lockpick_ctl))
    );

    // Normal camera look control active -> false (normal gameplay).
    let camera_ctl: u16 = 0x0007;
    mapping.bytes[0x18..0x1a].copy_from_slice(&camera_ctl.to_le_bytes());
    assert_eq!(
        unsafe { scan_minigame_active_in_map(1, gptr, 0, 0, &minigame_ctls, &camera_ctls).stick },
        (StickContext::Idle, None)
    );

    // Unknown single-stick minigame active while camera look is inactive -> detected!
    let single_stick_ctl: u16 = 0x02bb;
    mapping.bytes[0x18..0x1a].copy_from_slice(&single_stick_ctl.to_le_bytes());
    assert_eq!(
        unsafe { scan_minigame_active_in_map(1, gptr, 0, 0, &minigame_ctls, &camera_ctls).stick },
        (StickContext::Inferred, Some(single_stick_ctl))
    );

    // Camera look mapping stays active (+0x41 == 1), but script disables it via
    // `DISABLE_CONTROL_ACTION` (clearing bit 1 of `[control + 0x158]`) while a
    // script right-stick control remains enabled -> detected immediately!
    #[derive(Clone)]
    #[repr(C, align(8))]
    struct FakeControl {
        bytes: [u8; CONTROL_SIZE],
    }
    let mut controls = vec![FakeControl { bytes: [0; CONTROL_SIZE] }; 16];
    let cam_ctl: u16 = 3;
    let script_rs_ctl: u16 = 5;
    controls[usize::from(cam_ctl)].bytes[CONTROL_FLAGS_OFFSET as usize] = CONTROL_ENABLED_BIT;
    controls[usize::from(script_rs_ctl)].bytes[CONTROL_FLAGS_OFFSET as usize] = CONTROL_ENABLED_BIT;

    let mut cam_map = FakeMapping { bytes: [0; 0x60] };
    cam_map.bytes[0x18..0x1a].copy_from_slice(&cam_ctl.to_le_bytes());
    cam_map.bytes[0x41] = 1;
    let mut script_map = FakeMapping { bytes: [0; 0x60] };
    script_map.bytes[0x18..0x1a].copy_from_slice(&script_rs_ctl.to_le_bytes());
    script_map.bytes[0x41] = 1;

    let both_entries: [u64; 2] = [
        std::ptr::addr_of!(cam_map) as u64,
        std::ptr::addr_of!(script_map) as u64,
    ];
    group.bytes[rec_off + 0x0c..rec_off + 0x10].copy_from_slice(&2u32.to_le_bytes());
    group.bytes[rec_off + 0x10..rec_off + 0x18]
        .copy_from_slice(&(both_entries.as_ptr() as u64).to_le_bytes());

    let cptr = controls.as_ptr() as u64;
    // Both enabled -> normal camera look (not minigame).
    assert_eq!(
        unsafe {
            scan_minigame_active_in_map(1, gptr, controls.len(), cptr, &minigame_ctls, &[cam_ctl]).stick
        },
        (StickContext::Idle, None)
    );
    // Script disables camera look (`[control + 0x158] &= ~2`) -> minigame activates immediately!
    controls[usize::from(cam_ctl)].bytes[CONTROL_FLAGS_OFFSET as usize] = 0;
    assert_eq!(
        unsafe {
            scan_minigame_active_in_map(1, gptr, controls.len(), cptr, &minigame_ctls, &[cam_ctl]).stick
        },
        (StickContext::Inferred, Some(script_rs_ctl))
    );

    controls[usize::from(script_rs_ctl)].bytes[0x128..0x12c]
        .copy_from_slice(&0x69cf_4b1fu32.to_le_bytes());
    let scan = |known: &[u16]| unsafe {
        scan_minigame_active_in_map(1, gptr, controls.len(), cptr, known, &[cam_ctl]).stick
    };
    assert_eq!(scan(&minigame_ctls), (StickContext::Radio, Some(script_rs_ctl)));
    assert_eq!(scan(&[script_rs_ctl]), (StickContext::Minigame, Some(script_rs_ctl)));

    // An unrelated mapping preceding the radio must not hide it. A known
    // minigame still wins, and an enabled camera cancels the fallback.
    controls[usize::from(cam_ctl)].bytes[CONTROL_FLAGS_OFFSET as usize] = CONTROL_ENABLED_BIT;
    let scan_both = |known: &[u16], camera: &[u16]| unsafe {
        scan_minigame_active_in_map(1, gptr, controls.len(), cptr, known, camera).stick
    };
    assert_eq!(scan_both(&[], &[7]), (StickContext::Radio, Some(script_rs_ctl)));
    assert_eq!(scan_both(&[cam_ctl], &[7]), (StickContext::Minigame, Some(cam_ctl)));
    assert_eq!(scan_both(&[], &[cam_ctl]), (StickContext::Idle, None));
    assert_eq!(scan_both(&[], &[]), (StickContext::Idle, None));
}

#[test]
fn drill_triggers_without_stick_caches() {
    #[repr(align(8))]
    struct Aligned<T>(T);
    // Only the two headers and the gap between them need backing storage.
    const MAP: usize = SOURCES_CAP - CONTROLS_COUNT;
    let scan = |count: u32, lt_enabled: bool, rt_active: bool, keys: [u32; 2]| {
        let mut headers = [0u8; MAP + 16];
        let mut controls = Aligned([[0u8; CONTROL_SIZE]; 2]);
        let mut mappings = Aligned([[0u8; 0x60]; 2]);
        let mut entries = [0u64; 2];
        let mut group = Aligned([0xffu8; 0x790]);
        for (i, hash) in [HASH_SCRIPT_LT, HASH_SCRIPT_RT].into_iter().enumerate() {
            controls.0[i][0x128..0x12c].copy_from_slice(&hash.to_le_bytes());
            if i != 0 || lt_enabled {
                controls.0[i][CONTROL_FLAGS_OFFSET as usize] = CONTROL_ENABLED_BIT;
            }
            mappings.0[i][0x18..0x1a].copy_from_slice(&(i as u16).to_le_bytes());
            mappings.0[i][0x41] = u8::from(i != 1 || rt_active);
            entries[i] = mappings.0[i].as_ptr() as u64;
            group.0[i] = 1;
            let rec = 0x10 + i * 0x78;
            group.0[rec..rec + 4].copy_from_slice(&keys[i].to_le_bytes());
            // Put LT in list A and RT in list B.
            let list = rec + 0x0c + i * 0x10;
            group.0[list..list + 4].copy_from_slice(&1u32.to_le_bytes());
            let entry = std::ptr::addr_of!(entries[i]) as u64;
            group.0[list + 4..list + 12].copy_from_slice(&entry.to_le_bytes());
        }
        headers[..4].copy_from_slice(&count.to_le_bytes());
        headers[4..12].copy_from_slice(&(controls.0.as_ptr() as u64).to_le_bytes());
        headers[MAP..MAP + 4].copy_from_slice(&1u32.to_le_bytes());
        headers[MAP + 8..MAP + 16].copy_from_slice(&(group.0.as_ptr() as u64).to_le_bytes());
        let base = headers.as_ptr() as u64 - CONTROLS_COUNT as u64;
        // SAFETY: both header RVAs point into headers and all referenced arrays stay live.
        let result = unsafe { scan_minigame_active(base, &[], &[]) };
        assert_eq!(result.stick, (StickContext::Idle, None));
        result.trigger_pair
    };
    let triggers = [0x3009, 0x300c];
    assert!(scan(2, true, true, triggers));
    assert!(!scan(2, false, true, triggers));
    assert!(!scan(2, true, false, triggers));
    assert!(!scan(2, true, true, [0x300c, 0x3009]));
    assert!(!scan(1, true, true, triggers)); // RT index out of bounds
    assert!(!scan(0, true, true, triggers)); // no control table
}

// Each entry is (source, control hash, enabled, mapping active).
fn scan_trigger_sources<const N: usize>(sources: [(u32, u32, bool, bool); N], sticks: &[u16]) -> MinigameScan {
    #[repr(align(8))]
    struct Aligned<T>(T);
    assert!(N <= 16);
    let mut controls = Aligned([[0u8; CONTROL_SIZE]; N]);
    let mut mappings = Aligned([[0u8; 0x60]; N]);
    let mut entries = [0u64; N];
    let mut group = Aligned([0xffu8; 0x790]);
    for (i, (key, hash, enabled, active)) in sources.into_iter().enumerate() {
        if enabled {
            controls.0[i][CONTROL_FLAGS_OFFSET as usize] = CONTROL_ENABLED_BIT;
        }
        controls.0[i][0x128..0x12c].copy_from_slice(&hash.to_le_bytes());
        mappings.0[i][0x18..0x1a].copy_from_slice(&(i as u16).to_le_bytes());
        mappings.0[i][0x41] = u8::from(active);
        entries[i] = mappings.0[i].as_ptr() as u64;
        group.0[i] = 1;
        let rec = 0x10 + i * 0x78;
        group.0[rec..rec + 4].copy_from_slice(&key.to_le_bytes());
        group.0[rec + 0x0c..rec + 0x10].copy_from_slice(&1u32.to_le_bytes());
        let list = std::ptr::addr_of!(entries[i]) as u64;
        group.0[rec + 0x10..rec + 0x18].copy_from_slice(&list.to_le_bytes());
    }
    // SAFETY: the group, lists, mappings and controls above stay live during the scan.
    unsafe { scan_minigame_active_in_map(1, group.0.as_ptr() as u64, N, controls.0.as_ptr() as u64, sticks, &[]) }
}

#[test]
fn trigger_minigame_requires_both_enabled_matching_sources() {
    assert_eq!(HASH_SCRIPT_LT, 0x2b31_4a1e);
    assert_eq!(HASH_SCRIPT_RT, 0x26e9_cd17);
    let scan = |lt_enabled, rt_active, rt_hash| {
        scan_trigger_sources([
            (RIGHT_X, 0, true, true),
            (LEFT_TRIGGER, HASH_SCRIPT_LT, lt_enabled, true),
            (RIGHT_TRIGGER, rt_hash, true, rt_active),
        ], &[0])
    };
    let both = scan(true, true, HASH_SCRIPT_RT);
    assert_eq!(both.stick, (StickContext::Minigame, Some(0)));
    assert!(both.trigger_pair);
    assert!(!scan(false, true, HASH_SCRIPT_RT).trigger_pair);
    assert!(!scan(true, false, HASH_SCRIPT_RT).trigger_pair);
    assert!(!scan(true, true, HASH_SCRIPT_LT).trigger_pair);
}

#[test]
fn workouts_stay_digital_until_an_enabled_active_drill_marker_follows_the_pair() {
    use TriggerContext::*;
    let lt = (LEFT_TRIGGER, HASH_SCRIPT_LT, true, true);
    let rt = (RIGHT_TRIGGER, HASH_SCRIPT_RT, true, true);
    let gym = scan_trigger_sources([lt, rt], &[]);
    assert_eq!(gym.triggers(true, false, Idle), Digital);
    for hash in [0x296A_FCEA, 0xB291_5FE0, 0x597C_337F] {
        for source in [LEFT_TRIGGER, RIGHT_TRIGGER, LEFT_X, LEFT_Y] {
            let scan = |enabled, active| scan_trigger_sources([lt, rt, (source, hash, enabled, active)], &[]);
            assert_eq!(scan(false, true).triggers(true, false, Digital), Digital);
            assert_eq!(scan(true, false).triggers(true, false, Digital), Digital);
            let drill = scan(true, true);
            assert_eq!(drill.triggers(true, false, Digital), Drill);
            assert_eq!(drill.stick, (StickContext::Idle, None));
        }
        let unrelated = scan_trigger_sources([lt, rt, (RIGHT_X, hash, true, true)], &[2]);
        assert_eq!(unrelated.triggers(true, false, Idle), Digital);
        assert_eq!(unrelated.stick, (StickContext::Minigame, Some(2)));
    }
}

#[test]
fn drill_confirmation_lasts_only_for_an_uninterrupted_on_foot_pair() {
    use TriggerContext::*;
    let lt = (LEFT_TRIGGER, HASH_SCRIPT_LT, true, true);
    let rt = (RIGHT_TRIGGER, HASH_SCRIPT_RT, true, true);
    let marker = (LEFT_Y, DEFAULT_DRILL_SIGNATURE[0], true, true);
    let paired = scan_trigger_sources([lt, rt], &[]);
    let drill = scan_trigger_sources([marker, lt, rt], &[]);
    let confirmed = drill.triggers(true, false, Idle);
    assert_eq!(confirmed, Drill);
    assert_eq!(paired.triggers(true, false, confirmed), Drill);

    // Transient F10 or pause overlay preserves drill confirmation even when
    // the drill marker is absent while paused and on resume.
    let paused_empty = scan_trigger_sources([], &[]).triggers(true, true, confirmed);
    assert_eq!(paused_empty, Drill);
    assert_eq!(paired.triggers(true, false, paused_empty), Drill);
    // Leaving the world (or entering a seat) while paused still clears it,
    // as does resuming after the trigger pair has ended.
    assert_eq!(paired.triggers(false, true, confirmed), Idle);
    assert_eq!(scan_trigger_sources([marker, lt], &[]).triggers(true, false, paused_empty), Idle);

    for reset in [
        scan_trigger_sources([marker, lt], &[]).triggers(true, false, confirmed),
        scan_trigger_sources([marker, rt], &[]).triggers(true, false, confirmed),
        drill.triggers(false, false, confirmed),
    ] {
        assert_eq!(reset, Idle);
        assert_eq!(paired.triggers(true, false, reset), Digital);
    }
}

#[test]
fn radio_context_only_suppresses_stick_in_a_vehicle() {
    use crate::vehicle::Seat;
    use StickContext::*;
    assert_eq!(StickContext::resolve(Radio as u8, || Seat::None), Minigame);
    for seat in [Seat::Driver, Seat::BoatDriver, Seat::AircraftPilot, Seat::Passenger] {
        assert_eq!(StickContext::resolve(Radio as u8, || seat), Radio);
    }
    assert_eq!(StickContext::resolve(Minigame as u8, || unreachable!()), Minigame);
    assert_eq!(StickContext::resolve(Idle as u8, || unreachable!()), Idle);
}
