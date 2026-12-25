use super::*;

// GetAsyncKeyState is physical, window messages are logical: with the
// buttons swapped, only the Mouse1/Mouse2 bits trade places.
#[test]
fn swapped_buttons_trade_only_mouse1_and_mouse2() {
    assert_eq!(logical_buttons(1 << 1, true), 1 << 2);
    assert_eq!(logical_buttons(1 << 2, true), 1 << 1);
    assert_eq!(logical_buttons((1 << 1) | (1 << 2), true), (1 << 1) | (1 << 2));
    assert_eq!(logical_buttons((1 << 1) | (1 << 4) | (1 << 5) | (1 << 6), true), (1 << 2) | (1 << 4) | (1 << 5) | (1 << 6));
    assert_eq!(logical_buttons(0, true), 0);
    for mask in 0..128 {
        let swapped = logical_buttons(mask, true);
        assert_eq!(swapped & !0b110, mask & !0b110);
        assert_eq!(swapped & 2, (mask & 4) >> 1);
        assert_eq!(swapped & 4, (mask & 2) << 1);
        assert_eq!(logical_buttons(mask, false), mask);
        assert_eq!(logical_buttons(logical_buttons(mask, true), true), mask);
    }
}

#[test]
fn logical_holds_survive_polling_until_the_physical_release() {
    for swapped in [false, true] {
        for vk in [1, 2, 4, 5, 6] {
            let buttons = MouseButtons::default();
            buttons.note(vk, true, 0);
            let physical = if swapped && vk <= 2 { 3 - vk } else { vk };
            let held = logical_buttons(1 << physical, swapped);
            assert_eq!(buttons.poll_pad(held, TAP_KEEP_US + 1), 1 << vk);
            assert_eq!(buttons.poll_pad(held, TAP_KEEP_US + 2), 1 << vk);
            assert_eq!(buttons.poll_pad(0, TAP_KEEP_US + 3), 0);
        }
    }
}

#[test]
fn old_single_key_lists_keep_the_rest_of_the_map_active() {
    let file = "Headlights = H, J\nHandbrake = Space, Tab\nA = Enter, Shift\nMoveUp = W\nFocus = Z, X";
    for live in [false, true] {
        let b = parse_bindings(file, live).unwrap();
        assert_eq!(b.native_actions.headlights, b'H');
        assert_eq!(b.handbrake, 0x20);
        assert_eq!(b.focus, [b'Z', b'X']);
        assert_eq!(b.buttons.len(), 2);
        assert_eq!(b.axes[5], [b'W']);
        assert!(parse_bindings("Headlights = H, ", live).is_err());
        assert!(parse_bindings("Headlights = H, invalid", live).is_err());
    }
    assert_eq!(parse("Handbrake = none").unwrap().handbrake, 0);
}

#[test]
fn settings_only_recovers_at_startup_but_never_replaces_a_live_map() {
    for file in ["", "# comment", "OtherMod = 1", "\u{feff}NativeAim = 0"] {
        let b = parse(file).unwrap();
        assert_eq!(b.axes[5], [b'W']);
        assert!(b.buttons.iter().any(|&(k, _)| k == 13));
        assert!(parse_bindings(file, true).is_err());
    }
    assert!(!parse("NativeAim = 0").unwrap().aim.native);
    assert!(!parse("Enabled = 0").unwrap().enabled);
    for file in ["A = none", "Focus = off", "Headlights = H"] {
        assert!(parse(file).unwrap().buttons.is_empty());
    }
}

#[test]
fn auto_pad_layout_is_a_live_setting_not_an_action_binding() {
    assert!(parse(DEFAULT_BINDINGS_INI).unwrap().auto_pad_layout);
    let b = parse("auto_pad_layout = off").unwrap();
    assert!(!b.auto_pad_layout);
    assert_eq!(b.axes[5], [b'W']);
    assert!(parse_bindings("AutoPadLayout = 0", true).is_err());
    assert!(parse_bindings("A = Space\nAutoPadLayout = maybe", true).is_err());
    let text = "A = Space\nAutoPadLayout = 0\nAUTO_PAD_LAYOUT = Yes # restore";
    assert!(parse_bindings(text, true).unwrap().auto_pad_layout);
}

#[test]
fn legacy_auto_layout_compares_keys_after_backfill_and_respects_explicit_choices() {
    let legacy = DEFAULT_BINDINGS_INI.lines()
        .filter(|line| !["AutoPadLayout", "Horn", "AircraftPitch", "AircraftGear"]
            .iter().any(|name| line.starts_with(name)))
        .collect::<Vec<_>>().join("\n");
    let stock = legacy.replace("Shift, Enter", "0x10, Return").replace("Ctrl", "Control")
        .replace("MoveUp = W", "MoveUp = 0x57").replace("0.135", "0.2");
    assert!(parse(&stock).unwrap().auto_pad_layout);
    assert!(!parse(&format!("{stock}\nAutoPadLayout = 0")).unwrap().auto_pad_layout);
    for custom in [
        legacy.replace("B = R, Backspace", "B = C, Backspace"),
        legacy.replace("LS = Ctrl", "LS = none"),
        legacy.replace("MoveUp = W", "MoveUp = Z"),
        legacy.replace("SwitchShoulder = X", "SwitchShoulder = Z"),
        "A = Space\nB = Ctrl\nLS = Shift\nX = R".to_owned(),
    ] {
        assert!(!parse(&custom).unwrap().auto_pad_layout, "{custom}");
        assert!(!parse(&format!("{custom}\nAutoPadLayout = 0")).unwrap().auto_pad_layout);
        assert!(parse(&format!("{custom}\nauto_pad_layout = 1")).unwrap().auto_pad_layout);
    }
}

#[test]
fn only_stable_valid_external_edits_can_replace_bindings() {
    let mut watch = BindingWatch::default();
    let original = "MoveUp = W\n";
    let edited = "MoveUp = Z\n";
    assert_eq!(watch.observe(1, Some(original.into())), None);
    assert_eq!(watch.observe(1, Some(edited.into())), None);
    assert_eq!(watch.observe(1, None), None);
    assert_eq!(watch.observe(1, Some(edited.into())), None);
    assert_eq!(watch.observe(1, Some(edited.into())), Some(edited));
    assert_eq!(watch.observe(1, Some(edited.into())), None);
    assert_eq!(watch.observe(2, Some(edited.into())), None);
    assert_eq!(watch.observe(2, Some(edited.into())), Some(edited));
    for invalid in ["", "# saving", "Unknown = X", "MoveUp = bogus", "AimSensitivity = NaN", "Enabled = 0"] {
        assert!(parse_bindings(invalid, true).is_err(), "{invalid}");
    }
    let recovered = parse_bindings("Unknown = X\nMoveUp = Z\nAimSensitivity = 0.0012\n", true).unwrap();
    assert_eq!(recovered.axes[5], vec![b'Z']);
    assert_eq!(recovered.aim.sensitivity, Some(0.0012));
}

// Run in a child so the process-wide store and watcher use a private file.
#[test]
fn watch_external_saves() {
    if std::env::var_os("VODKA_TEST_BINDINGS_CHILD").is_none() {
        let path = std::env::temp_dir().join(format!("vodka-bindings-{}.ini", std::process::id()));
        save_atomic(&path, "MoveUp = W\n").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "modules::gameinput::mnk::tests::watch_external_saves"])
            .env("VODKA_TEST_BINDINGS_CHILD", &path)
            .env("LARP_MNK", "1")
            .env("LARP_MNK_BINDINGS", &path)
            .status()
            .unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(status.success());
        return;
    }
    let path = PathBuf::from(std::env::var_os("VODKA_TEST_BINDINGS_CHILD").unwrap());
    assert_eq!(path, PathBuf::from(std::env::var_os("LARP_MNK_BINDINGS").unwrap()));
    assert_eq!(path.parent(), Some(std::env::temp_dir().as_path()));
    let forward = || load_bindings().unwrap().axes[5].clone();
    assert_eq!(forward(), vec![b'W']);
    std::fs::write(&path, "MoveUp = bogus\n").unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(forward(), vec![b'W']);
    let initial = crate::mouselook::sensitivity();
    assert!(set_aim_sensitivity(0.0014).is_err());
    assert_eq!(crate::mouselook::sensitivity(), initial);
    save_atomic(&path, "MoveUp = Z\nAimSensitivity = 0.0012\nAutoPadLayout = 0\n").unwrap();
    let start = Instant::now();
    while forward() != vec![b'Z'] {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(aim_sensitivity(), 0.0012);
    assert_eq!(crate::mouselook::sensitivity(), 0.0012);
    // A live F10 rebind must preserve the layout choice on disk and in the poll cache.
    assert!(!auto_pad_layout_enabled());
    set_binding("A", Some(0x20)).unwrap();
    assert!(!auto_pad_layout_enabled());
    assert!(std::fs::read_to_string(&path).unwrap().contains("AutoPadLayout = 0"));
    // Merge the latest external edit and collapse aliases into a single assignment.
    save_atomic(&path, "MoveUp = S\nauto_pad_layout = 0\nAutoPadLayout = off\n").unwrap();
    set_auto_pad_layout(true).unwrap();
    assert!(auto_pad_layout_enabled());
    assert_eq!(forward(), vec![b'S']);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "MoveUp = S\nAutoPadLayout = 1\n");
    set_auto_pad_layout(false).unwrap();
    assert!(!auto_pad_layout_enabled());
    std::fs::write(&path, "MoveUp = S\n").unwrap();
    set_aim_sensitivity(0.0014).unwrap();
    assert_eq!(forward(), vec![b'S']);
    assert!(!auto_pad_layout_enabled(), "legacy custom keys stay literal after a sensitivity edit");
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("MoveUp = S"));
    assert!(!saved.contains("AutoPadLayout"));
    // Block the atomic save and check that neither the live hook nor the
    // thread-local cache sees the failed edit.
    let temp = path.with_extension("ini.new");
    std::fs::create_dir(&temp).unwrap();
    assert!(set_auto_pad_layout(true).is_err());
    assert!(!auto_pad_layout_enabled());
    let result = set_aim_sensitivity(0.002);
    let step = step_aim_sensitivity(1.15);
    std::fs::remove_dir(temp).unwrap();
    assert!(result.is_err());
    assert!(step.is_err());
    assert_eq!(aim_sensitivity(), 0.0014);
    assert_eq!(crate::mouselook::sensitivity(), 0.0014);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}

fn ks(vk: u8) -> KeyState {
    KeyState { virtual_key: vk, ..Default::default() }
}

#[test]
fn bracket_steps_round_trip_at_low_sensitivity() {
    // The live store and sensitivity are process-wide. Use a fresh store
    // and a private bindings.ini for the actual hotkey/save/reload path.
    if std::env::var_os(BRACKET_TEST_CHILD).is_some() {
        let ini = PathBuf::from(std::env::var_os("LARP_MNK_BINDINGS").unwrap());
        assert!(ini.starts_with(std::env::temp_dir()));
        assert_eq!(bindings_path(), Some(ini.clone()));
        let check = |expected: f32| {
            assert_eq!(aim_sensitivity(), expected);
            assert_eq!(crate::mouselook::sensitivity(), expected);
            let text = std::fs::read_to_string(&ini).unwrap();
            assert_eq!(parse(&text).unwrap().aim.sensitivity, Some(expected));
            assert!(text.contains("MoveUp = S"));
            assert_eq!(load_bindings().unwrap().axes[5], [b'S']);
        };
        set_aim_sensitivity(0.0014).unwrap();
        // The editor saved a new value and a binding before the watcher ran.
        save_atomic(&ini, "MoveUp = S\nMouseSensitivity = 0.0001\n").unwrap();
        assert_eq!(aim_sensitivity(), 0.0014);
        let mut expected = 0.0001f32;
        for factor in [1.15, 1.0 / 1.15] {
            expected *= factor;
            assert_eq!(step_aim_sensitivity(factor).unwrap(), ini);
            check(expected);
        }
        for (limit, factor) in [(0.00005, 1.0 / 1.15), (0.05, 1.15)] {
            set_aim_sensitivity(limit).unwrap();
            step_aim_sensitivity(factor).unwrap();
            check(limit);
        }

        // An editor removed the setting before the watcher ran. Use the
        // same default as the live reload, not the previous camera value.
        save_atomic(&ini, "MoveUp = S\n").unwrap();
        step_aim_sensitivity(1.15).unwrap();
        check(DEFAULT_AIM_SENSITIVITY * 1.15);

        // An incomplete save must not be repaired by replacing the bad key.
        set_aim_sensitivity(0.0014).unwrap();
        let revision = CONFIG_REV.load(Acquire);
        for invalid in ["MoveUp = Z\nAimSensitivity = NaN\n", "AimSensitivity = 0.002\n"] {
            save_atomic(&ini, invalid).unwrap();
            assert!(step_aim_sensitivity(1.15).is_err());
            assert_eq!(std::fs::read_to_string(&ini).unwrap(), invalid);
            assert_eq!(CONFIG_REV.load(Acquire), revision);
            assert_eq!(aim_sensitivity(), 0.0014);
            assert_eq!(crate::mouselook::sensitivity(), 0.0014);
        }
        return;
    }

    let dir = std::env::temp_dir().join(format!("vodka-brackets-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
        .env("LARP_MNK", "1")
        .env("LARP_MNK_BINDINGS", dir.join("bindings.ini"))
        .env(BRACKET_TEST_CHILD, "1")
        .output()
        .unwrap();
    std::fs::remove_file(dir.join("bindings.ini")).unwrap();
    std::fs::remove_dir(dir).unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed;"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stock_bindings() -> Bindings {
    parse(
        "NativeAim = 1\n\
         MoveUp = W\nMoveDown = S\nMoveLeft = A\nMoveRight = D\n\
         Sprint = none\nSprintMode = tap\n\
         RT = Mouse1\nLT = Mouse2\n\
         A = Shift, Enter\nB = R, Backspace\nX = Space, X\nY = F\n\
         LB = Tab\nRB = Q\nLS = Ctrl\nRS = C, Mouse3\n\
         DpadDown = Down\nDpadRight = E, Right\n\
         Focus = CapsLock, Mouse4\n",
    )
    .expect("stock bindings parse")
}

#[test]
fn radio_skips_automatic_stick_routes_but_keeps_manual_control() {
    for wheel in [false, true] {
        assert_eq!(positional_mode(wheel, false, true, true), 0);
        assert_eq!(positional_mode(wheel, true, false, true), 2);
    }
    assert_eq!(positional_mode(true, false, false, false), 1);
    assert_eq!(positional_mode(false, false, true, false), 3);
}

#[test]
fn scripted_triggers_ramp_independently_and_limit_hitches() {
    let mut analog = AnalogTriggers::default();
    let at = Instant::now();
    let mut step = |ms, held| {
        analog.step(at + Duration::from_millis(ms), TriggerMode::Scripted, held, [None; 2]);
        analog.level
    };
    assert_eq!(step(0, [true, true]), [0.0; 2]);
    let [lt, rt] = step(100, [true, true]);
    assert!((lt - 0.08).abs() < 1e-6 && lt == rt);
    let [lt, rt] = step(1100, [true, false]);
    assert!((lt - 0.16).abs() < 1e-6 && (rt - 0.02).abs() < 1e-6);
    for n in 12..25 {
        step(n * 100, [true, false]);
    }
    assert_eq!(step(2500, [true, false]), [1.0, 0.0]);
}

fn trigger_sample(
    mouse: &mut Mouse,
    b: &Bindings,
    now: Instant,
    scripted: bool,
    vks: &[u8],
) -> [f32; 2] {
    let pad = pressure_sample(mouse, b, now, Seat::None, scripted, true, vks).pad;
    [pad.left_trigger, pad.right_trigger]
}

fn pressure_sample(
    mouse: &mut Mouse,
    b: &Bindings,
    now: Instant,
    actual_seat: Seat,
    paired: bool,
    available: bool,
    vks: &[u8],
) -> Sample {
    let context = if paired { TriggerContext::Drill } else { TriggerContext::Idle };
    sample_triggers(mouse, b, now, actual_seat, context, available, vks)
}

fn sample_triggers(
    mouse: &mut Mouse,
    b: &Bindings,
    now: Instant,
    actual_seat: Seat,
    context: TriggerContext,
    available: bool,
    vks: &[u8],
) -> Sample {
    let keys: Vec<_> = vks.iter().copied().map(ks).collect();
    let held = |vk| key_held(&keys, vk);
    let manual = manual_stick_held(b, false, held);
    let seat = control_seat(actual_seat, true, manual, StickContext::Idle);
    let mode = TriggerMode::select(available, actual_seat, context, manual);
    let down = [0, 1].map(|i| b.axes[i].iter().copied().any(&held));
    mouse.triggers.step(now, mode, down, mode.trim(b, held));
    let mut controls = GameplayControls::default();
    if !mode.paired() {
        controls.blocked_triggers = mouse.triggers.held_over;
    }
    let pad = eval_pad(
        b, held, &keys, seat, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], controls,
    );
    // Exercise the final retention guard even if the caller would enable it.
    mouse.triggers.finish(pad, true)
}

#[test]
fn workout_clicks_press_and_release_independently_without_a_ramp_or_retained_taps() {
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let mut mouse = Mouse::default();
    let at = Instant::now();
    let mut press = |ms, keys: &[u8]| {
        let sample = sample_triggers(
            &mut mouse, &b, at + Duration::from_millis(ms), Seat::None, TriggerContext::Digital, true, keys,
        );
        assert!(!sample.retain_taps);
        [sample.pad.left_trigger, sample.pad.right_trigger]
    };
    assert_eq!(press(0, &[1]), [0.0, 1.0]);
    assert_eq!(press(1, &[1, 2]), [1.0; 2]);
    assert_eq!(press(2, &[2]), [1.0, 0.0]);
    assert_eq!(press(3, &[1]), [0.0, 1.0]);
    assert_eq!(press(4, &[]), [0.0; 2]);
    assert_eq!(press(5, b"UO"), [0.5; 2]);
    assert_eq!(press(105, &[b'U', b'O', b'8', 1]), [0.625, 1.0]);
    assert_eq!(press(106, &[]), [0.0; 2]);
    assert_eq!(press(107, &[1]), [0.0, 1.0]);
    // Carrying a held mouse button out of a workout must not fire in the world.
    let mut world = |ms, keys: &[u8]| {
        trigger_sample(&mut mouse, &b, at + Duration::from_millis(ms), false, keys)
    };
    assert_eq!(world(108, &[1, 2]), [1.0, 0.0]);
    assert_eq!(world(109, &[]), [0.0; 2]);
    assert_eq!(world(110, &[1]), [0.0, 1.0]);
}

#[test]
fn workout_pressure_resets_on_focus_loss_and_yields_to_vehicle_controls() {
    let b = stock_bindings();
    let mut mouse = Mouse::default();
    let mut taps = Taps::default();
    let buttons = MouseButtons::default();
    let at = Instant::now();
    let mut press = |ms, seat, keys: &[u8]| {
        mouse.sync_window(1, &buttons, &mut taps);
        let sample = sample_triggers(
            &mut mouse, &b, at + Duration::from_millis(ms), seat, TriggerContext::Digital, true, keys,
        );
        [sample.pad.left_trigger, sample.pad.right_trigger]
    };
    assert_eq!(press(0, Seat::None, b"UO"), [0.5; 2]);
    assert_eq!(press(100, Seat::None, b"UO89"), [0.625, 0.375]);
    buttons.lose_focus();
    assert_eq!(press(101, Seat::None, b"UO"), [0.5; 2]);
    assert_eq!(press(201, Seat::None, b"UO89"), [0.625, 0.375]);
    assert_eq!(press(202, Seat::Driver, b"UOW"), [0.0, 1.0]);
    assert_eq!(press(203, Seat::None, b"UO"), [0.5; 2]);
}

#[test]
fn light_triggers_hold_independently_and_never_charge_behind_the_keys() {
    let mut mouse = Mouse::default();
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let at = Instant::now();
    let mut press = |ms, vks: &[u8]| {
        trigger_sample(&mut mouse, &b, at + Duration::from_millis(ms), true, vks)
    };
    assert_eq!(press(0, b"U"), [0.5, 0.0]);
    assert_eq!(press(8, b"UO"), [0.5; 2]);
    assert_eq!(press(60000, b"UO"), [0.5; 2]);
    assert_eq!(press(60008, b"O"), [0.0, 0.5]);
    assert_eq!(press(60016, &[]), [0.0; 2]);
    for n in 1..=20 {
        let [lt, rt] = press(60016 + n * 100, &[b'U', 2, 1]);
        assert_eq!(lt, 0.5);
        assert!((rt - (n as f32 * 0.08).min(1.0)).abs() < 1e-6);
    }
    assert_eq!(press(62116, &[1]), [0.0, 1.0]);
    assert_eq!(press(62216, b"O"), [0.0, 0.5]);
    assert_eq!(press(62316, &[]), [0.0; 2]);
}

#[test]
fn trigger_trim_sustains_clamps_and_restarts_each_hold_at_half() {
    let mut mouse = Mouse::default();
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let at = Instant::now();
    let mut press = |ms, vks: &[u8]| {
        trigger_sample(&mut mouse, &b, at + Duration::from_millis(ms), true, vks)
    };
    assert_eq!(press(0, b"7890"), [0.0; 2]);
    assert_eq!(press(100, b"UO80"), [0.5; 2]);
    assert_eq!(press(200, b"UO89"), [0.625, 0.375]);
    assert_eq!(press(300, b"UO7890"), [0.625, 0.375]);
    assert_eq!(press(400, b"UO"), [0.625, 0.375]);
    assert_eq!(press(60000, b"UO89"), [0.75, 0.25]);
    assert_eq!(press(60100, b"O89"), [0.0, 0.125]);
    assert_eq!(press(60200, b"UO79"), [0.5, 0.0]);
    assert_eq!(press(60300, b"UO79"), [0.375, 0.0]);
    assert_eq!(press(60400, b"U70"), [0.25, 0.0]);
    assert_eq!(press(60500, b"UO70"), [0.125, 0.5]);
    for n in 1..=5 {
        assert_eq!(press(60500 + n * 100, b"UO70"), [0.0, (0.5 + n as f32 * 0.125).min(1.0)]);
    }
    assert_eq!(press(61100, b"UO"), [0.0, 1.0]);
    assert_eq!(press(61200, b"UO89"), [0.125, 0.875]);
    assert_eq!(press(61300, b"89"), [0.0; 2]);
}

#[test]
fn manual_rpm_is_explicit_and_yields_to_clicks_after_driving() {
    let b = stock_bindings();
    for seat in [Seat::Driver, Seat::BoatDriver, Seat::AircraftPilot, Seat::Passenger] {
        let mut mouse = Mouse::default();
        let at = Instant::now();
        let mut press = |ms, vks: &[u8]| {
            // Even a stale pair signal must not automate a vehicle seat.
            let sample = pressure_sample(&mut mouse, &b, at + Duration::from_millis(ms), seat, true, true, vks);
            [sample.pad.left_trigger, sample.pad.right_trigger]
        };
        assert_eq!(press(0, b"UO80"), [0.0; 2]);
        if matches!(seat, Seat::Driver | Seat::BoatDriver) {
            assert_eq!(press(10, b"WUO"), [0.0, 1.0]);
            assert_eq!(press(20, b"SUO"), [1.0, 0.0]);
        }
        assert_eq!(press(100, &[0xA4, b'W', b'O']), [0.0, 0.5]);
        assert_eq!(press(200, &[0xA4, b'S', b'O', b'9']), [0.0, 0.375]);
        assert_eq!(press(300, &[0xA4, b'U', b'O', b'0']), [0.5, 0.5]);
        assert_eq!(press(400, &[0xA4, b'U', b'O', b'7', b'0']), [0.375, 0.625]);
        assert_eq!(press(500, &[0xA4, b'U', b'O', b'8', 1]), [0.5, 1.0]);
        assert_eq!(press(600, &[0xA4, b'U', b'O', 2]), [1.0, 0.625]);
        assert_eq!(press(700, b"UO"), [0.0; 2]);
        assert_eq!(press(800, &[0xA4, b'U']), [0.5, 0.0]);
    }
}

#[test]
fn pressure_resets_between_routes_seats_and_blocked_contexts() {
    let b = stock_bindings();
    let mut mouse = Mouse::default();
    let at = Instant::now();
    let mut press = |ms, seat, paired, available| {
        let keys = &[0xA4, b'U', b'O', b'8', b'9'];
        let sample = pressure_sample(&mut mouse, &b, at + Duration::from_millis(ms), seat, paired, available, keys);
        [sample.pad.left_trigger, sample.pad.right_trigger]
    };
    assert_eq!(press(0, Seat::None, false, true), [0.5; 2]);
    assert_eq!(press(100, Seat::None, false, true), [0.625, 0.375]);
    assert_eq!(press(200, Seat::None, true, true), [0.5; 2]);
    assert_eq!(press(300, Seat::None, true, true), [0.625, 0.375]);
    assert_eq!(press(400, Seat::None, false, true), [0.5; 2]);
    assert_eq!(press(500, Seat::None, false, true), [0.625, 0.375]);
    assert_eq!(press(600, Seat::Driver, false, true), [0.5; 2]);
    assert_eq!(press(700, Seat::Driver, false, true), [0.625, 0.375]);
    assert_eq!(press(800, Seat::Passenger, false, true), [0.5; 2]);
    assert_eq!(press(900, Seat::Passenger, false, false), [0.0; 2]);
    assert_eq!(press(1000, Seat::None, true, false), [0.0; 2]);
    assert_eq!(press(1100, Seat::Passenger, false, true), [0.5; 2]);
}

#[test]
fn adjusted_pressure_never_becomes_a_retained_digital_tap() {
    let b = stock_bindings();
    let at = Instant::now();
    for (seat, paired) in [(Seat::None, true), (Seat::None, false), (Seat::Driver, false)] {
        let mut mouse = Mouse::default();
        let mut taps = super::super::taps::Taps::default();
        let mut press = |ms, keys: &[u8]| {
            let s = pressure_sample(&mut mouse, &b, at + Duration::from_millis(ms), seat, paired, true, keys);
            let pad = taps.poll(s.pad, s.retain_taps, ms * 1000);
            [pad.left_trigger, pad.right_trigger]
        };
        assert_eq!(press(0, &[0xA4, b'U', b'O']), [0.5; 2]);
        assert_eq!(press(100, &[0xA4, b'U', b'O', b'8', b'0']), [0.625; 2]);
        assert_eq!(press(200, &[]), [0.0; 2]);
    }
}

#[test]
fn light_triggers_leave_no_press_on_exit_or_focus_reset() {
    let mut mouse = Mouse::default();
    let b = stock_bindings();
    let at = Instant::now();
    assert_eq!(trigger_sample(&mut mouse, &b, at, true, &[b'U', b'O', 1]), [0.5; 2]);
    assert_eq!(trigger_sample(&mut mouse, &b, at, false, &[b'U', b'O', 1]), [0.0; 2]);
    assert_eq!(trigger_sample(&mut mouse, &b, at, false, b"UO"), [0.0; 2]);
    assert_eq!(trigger_sample(&mut mouse, &b, at, false, &[1]), [0.0, 1.0]);
    assert_eq!(trigger_sample(&mut mouse, &b, at, true, b"UO"), [0.5; 2]);
    // sample resets Mouse on focus loss, settings and window changes.
    mouse = Mouse::default();
    assert_eq!(trigger_sample(&mut mouse, &b, at, true, &[]), [0.0; 2]);
    assert_eq!(trigger_sample(&mut mouse, &b, at, false, &[2]), [1.0, 0.0]);
}

#[test]
fn manual_light_triggers_require_the_stick_modifier_and_preserve_clicks() {
    let mut mouse = Mouse::default();
    let b = stock_bindings();
    let mut press = |vks: &[u8]| trigger_sample(&mut mouse, &b, Instant::now(), false, vks);
    assert_eq!(press(b"UO"), [0.0; 2]);
    assert_eq!(press(&[0xA4, b'U', b'O']), [0.5; 2]);
    assert_eq!(press(&[0xA5, b'O']), [0.0, 0.5]);
    assert_eq!(press(&[0xA4, b'U', 1]), [0.5, 1.0]);
    assert_eq!(press(&[0xA4, b'O', 1]), [0.0, 1.0]);
    assert_eq!(press(&[0xA4, 1, 2]), [1.0; 2]);
    assert_eq!(press(&[0xA4, 9, b'U']), [0.0; 2]);
    assert_eq!(press(&[0xA4, 13, b'O']), [0.0; 2]);
    assert_eq!(press(b"UO"), [0.0; 2]);
    let custom = parse("LT = Mouse2\nRT = Mouse1\nRightStickMouse = P").unwrap();
    assert_eq!(trigger_sample(&mut mouse, &custom, Instant::now(), false, b"PUO"), [0.5; 2]);
}

#[test]
fn pressure_respects_generic_and_sided_ctrl_stick_modifiers() {
    for (binding, key) in [("Ctrl", 0xA2), ("Ctrl", 0xA3), ("LCtrl", 0xA2), ("RCtrl", 0xA3)] {
        let b = parse(&format!("LT = Mouse2\nRT = Mouse1\nRightStickMouse = {binding}")).unwrap();
        let mut mouse = Mouse::default();
        for seat in [Seat::None, Seat::Driver] {
            let mut press = |vk| {
                pressure_sample(&mut mouse, &b, Instant::now(), seat, false, true, &[vk, b'O']).pad.right_trigger
            };
            assert_eq!(press(key), 0.5);
            if binding != "Ctrl" {
                assert_eq!(press(key ^ 1), 0.0);
            }
        }
    }
}

#[test]
fn shortcuts_block_pressure_without_changing_manual_stick_semantics() {
    let b = stock_bindings();
    let at = Instant::now();
    for paired in [false, true] {
        for shortcut in [0xA2, 0xA3, 0x09, 0x0D] {
            let mut mouse = Mouse::default();
            let mut press = |ms, vks: &[u8]| {
                trigger_sample(&mut mouse, &b, at + Duration::from_millis(ms), paired, vks)
            };
            assert_eq!(press(0, &[0xA4, b'U', b'O']), [0.5; 2]);
            assert_eq!(press(100, &[0xA4, b'U', b'O', b'8', b'9']), [0.625, 0.375]);
            assert_eq!(press(200, &[0xA4, shortcut, b'U', b'O', b'8', b'9']), [0.0; 2]);
            assert_eq!(press(300, &[0xA4, b'U', b'O']), [0.5; 2]);
        }
    }
    let disabled = parse("LT = Mouse2\nRT = Mouse1\nRightStickMouse = none").unwrap();
    let mut mouse = Mouse::default();
    assert_eq!(trigger_sample(&mut mouse, &disabled, at, false, &[0xA4, b'U', b'O']), [0.0; 2]);
    assert_eq!(trigger_sample(&mut mouse, &disabled, at, true, b"UO"), [0.5; 2]);
}

#[test]
fn trigger_trim_yields_per_direction_and_ignores_numpad_keys() {
    let b = parse("LT = Mouse2\nRT = Mouse1\nA = 7\nHorn = 0\nRightStickMouse = P").unwrap();
    let mut mouse = Mouse::default();
    let at = Instant::now();
    let mut press = |ms, vks: &[u8]| {
        pressure_sample(&mut mouse, &b, at + Duration::from_millis(ms), Seat::None, false, true, vks).pad
    };
    let _ = press(0, b"PUO");
    let p = press(100, b"PUO70");
    assert_eq!((p.left_trigger, p.right_trigger, p.buttons), (0.5, 0.5, A));
    let p = press(200, b"PUO89");
    assert_eq!((p.left_trigger, p.right_trigger), (0.625, 0.375));
    let p = press(300, &[b'P', b'U', b'O', 0x68, 0x69]);
    assert_eq!((p.left_trigger, p.right_trigger), (0.625, 0.375));

    let b = parse("LT = Mouse2\nRT = Mouse1\nMoveLeft = 8\nQuickThrow = 9\nFocus = 7\nAircraftGear = 0").unwrap();
    assert_eq!(b.trigger_trim, [[0; 2]; 2]);
    let b = parse("LT = none\nRT = Mouse1\nRightStickMouse = 9").unwrap();
    assert_eq!(b.trigger_trim, [[0, 0], [0, b'0']]);
    let b = parse("LT = Mouse2\nRT = none\nSprint = 8").unwrap();
    assert_eq!(b.trigger_trim, [[b'7', 0], [0, 0]]);
}

#[test]
fn light_triggers_yield_to_bindings_and_disabled_axes_per_side() {
    for assignment in [
        "A = Enter, U", "LookLeft = U", "Sprint = U", "Focus = U", "Horn = U",
        "RightStickMouse = U", "AircraftPitchBack = U", "QuickThrow = U", "RT = U",
    ] {
        let b = parse(&format!("LT = Mouse2\nRT = Mouse1\n{assignment}")).unwrap();
        assert_eq!(b.light_triggers, [0, b'O'], "{assignment}");
    }
    let b = parse("LT = Mouse2\nRT = Mouse1\nX = O").unwrap();
    assert_eq!(b.light_triggers, [b'U', 0]);
    assert_eq!(parse("LT = none\nRT = Mouse1").unwrap().light_triggers, [0, b'O']);
    assert_eq!(parse("LT = Mouse2\nRT = none").unwrap().light_triggers, [b'U', 0]);
}

#[test]
fn leaving_the_drill_suppresses_only_a_trigger_held_across_the_transition() {
    let mut analog = AnalogTriggers::default();
    let at = Instant::now();
    let b = stock_bindings();
    analog.step(at, TriggerMode::Scripted, [false, true], [None; 2]);
    let mut press = |held: [bool; 2]| {
        analog.step(at, TriggerMode::Off, held, [None; 2]);
        let foot = GameplayControls { blocked_triggers: analog.held_over, ..Default::default() };
        let pad = eval_pad(
            &b, |vk| (vk == 2 && held[0]) || (vk == 1 && held[1]), &[], Seat::None, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], foot,
        );
        (pad.left_trigger, pad.right_trigger)
    };
    assert_eq!(press([true, true]), (1.0, 0.0));
    assert_eq!(press([false, false]), (0.0, 0.0));
    assert_eq!(press([false, true]), (0.0, 1.0));
}

#[test]
fn mouse_press_between_polls_reaches_both_consumers_once() {
    let buttons = MouseButtons::default();
    buttons.note(2, true, 0);
    buttons.note(2, false, 1);
    for reader in [PAD_PRESS, AIM_PRESS] {
        assert_eq!(buttons.take(reader, 2), 1 << 2);
        assert_eq!(buttons.take(reader, 2), 0);
    }
    buttons.note(2, true, 0);
    for reader in [AIM_PRESS, PAD_PRESS, PAD_PRESS, AIM_PRESS] {
        assert_eq!(buttons.take(reader, 2), 1 << 2);
    }
    buttons.note(2, false, 1);
    assert_eq!(buttons.take(PAD_PRESS, 2), 0);
}

#[test]
fn a_release_the_window_missed_does_not_hold_the_button() {
    let buttons = MouseButtons::default();
    let bindings = stock_bindings();
    let mut taps = super::super::taps::Taps::default();
    let mut triggers = |physical, now, real_lt| {
        let mask = buttons.poll_pad(physical, now);
        let pad = eval_pad(
            &bindings, |vk| is_mouse_button(vk) && mask & (1 << vk) != 0, &[], Seat::None, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
        );
        let host = PadState { left_trigger: real_lt, ..PadState::default() };
        let pad = super::super::with_keys(host, &taps.poll(pad, true, now));
        taps.read(pad);
        (pad.left_trigger, pad.right_trigger)
    };
    let (left, right) = (1 << 1, 1 << 2);
    buttons.note(2, true, 0);
    buttons.note(1, true, 0);
    assert_eq!(triggers(left | right, 1, 0.25), (1.0, 1.0));
    assert_eq!(buttons.take(AIM_PRESS, 1), left | right);

    // No WM_RBUTTONUP. LT follows the physical pad again while Mouse1 holds RT.
    assert_eq!(triggers(left, 2, 0.25), (0.25, 1.0));
    assert_eq!(buttons.take(AIM_PRESS, 2), left);
    assert_eq!(triggers(left, TAP_KEEP_US + 1, 0.0), (0.0, 1.0));
    assert_eq!(buttons.take(AIM_PRESS, TAP_KEEP_US + 1), left);
    assert_eq!(triggers(0, TAP_KEEP_US + 2, 0.0), (0.0, 0.0));
    assert_eq!(buttons.take(AIM_PRESS, TAP_KEEP_US + 2), 0);
}

#[test]
fn refocus_between_polls_discards_unread_digital_lt_before_pad_merge() {
    use super::super::{
        GAMEPAD_KIND, Hub, PAD, S_OK, Value, current_reading, gamepad_state, host, reading_release, with_keys,
    };

    // Threadless hub. Poll the mapped mouse independently of the title's reads.
    let hub = Hub::new(Box::new(host::Host::default()));
    let buttons = MouseButtons::default();
    let mut mouse = Mouse::default();
    let b = stock_bindings();
    let at = Instant::now();
    let mut poll = |ms: u64, physical| {
        let now = ms * 1000;
        let mut state = hub.state();
        mouse.sync_window(1, &buttons, &mut state.taps);
        let mask = buttons.poll_pad(physical, now);
        let keys: &[u8] = if mask & (1 << 2) != 0 { &[2] } else { &[] };
        let time = at + Duration::from_millis(ms);
        let s = pressure_sample(&mut mouse, &b, time, Seat::None, false, true, keys);
        let typed = state.taps.poll(s.pad, s.retain_taps, now);
        let physical_pad = PadState { left_trigger: 0.25, ..PadState::default() };
        let merged = with_keys(physical_pad, &typed);
        state.update(&hub.devices, PAD, Some(Value::Pad(merged)), now, &mut Vec::new());
        merged.left_trigger
    };
    let read_lt = || {
        let mut out = std::ptr::null();
        assert_eq!(current_reading(&hub.object, GAMEPAD_KIND, &hub.devices[PAD], &mut out), S_OK);
        let mut pad = PadState::default();
        assert!(gamepad_state(out.cast(), &mut pad));
        reading_release(out.cast());
        pad.left_trigger
    };

    // Release outside the window and return to the same HWND before the next poll.
    buttons.note(2, true, 0);
    assert_eq!(poll(0, 1 << 2), 1.0); // Sampled, still unread by the title.
    buttons.lose_focus();
    poll(8, 0);
    assert_eq!(read_lt(), 0.25);

    // With uninterrupted focus the same unread click survives until one read.
    buttons.note(2, true, 16_000);
    poll(16, 1 << 2);
    buttons.note(2, false, 17_000);
    poll(24, 0);
    assert_eq!(read_lt(), 1.0);
    poll(32, 0);
    assert_eq!(read_lt(), 0.25);

    // A fresh click on return must be retained even on the reset poll.
    buttons.lose_focus();
    buttons.note(2, true, 34_000);
    buttons.note(2, false, 35_000);
    poll(40, 0);
    poll(48, 0);
    assert_eq!(read_lt(), 1.0);
    poll(56, 0);
    assert_eq!(read_lt(), 0.25);
}

#[test]
fn refocus_between_polls_discards_scripted_pressure_before_pad_merge() {
    let buttons = MouseButtons::default();
    let mut mouse = Mouse::default();
    let mut taps = Taps::default();
    let b = stock_bindings();
    let at = Instant::now();
    let mut poll = |ms, physical| {
        mouse.sync_window(1, &buttons, &mut taps);
        let mask = buttons.poll_pad(physical, ms * 1000);
        let keys: &[u8] = if mask & (1 << 2) != 0 { &[2] } else { &[] };
        let now = at + Duration::from_millis(ms);
        let s = pressure_sample(&mut mouse, &b, now, Seat::None, true, true, keys);
        let host = PadState { left_trigger: 0.25, ..PadState::default() };
        super::super::with_keys(host, &s.pad).left_trigger
    };
    buttons.note(2, true, 0);
    for ms in (0..1300).step_by(100) {
        poll(ms, 1 << 2);
    }
    assert_eq!(poll(1300, 1 << 2), 1.0);
    // No background poll, no WM_RBUTTONUP, same foreground window.
    buttons.lose_focus();
    assert_eq!(poll(1308, 0), 0.25);
    assert_eq!(buttons.take(AIM_PRESS, 1_308_000), 0);
    buttons.note(2, true, 1_309_000);
    assert!((poll(1408, 1 << 2) - 0.08).abs() < 1e-6);
}

#[test]
fn scripted_mouse_release_decays_and_hands_back_each_trigger() {
    use larp_core::pad::PadControl;
    for (lt, binding) in [(2, "Mouse2"), (5, "Mouse4")] {
        let b = parse(&format!(
            "NativeAim = 1\nNativeActions = 1\nKeyboardDriving = 1\nLT = {binding}\nRT = Mouse1"
        )).unwrap();
        assert!(bound_keys_of(&b).contains(&(PadControl::LeftTrigger, vec![lt])));
        for missed_up in [false, true] {
            let buttons = MouseButtons::default();
            let mut mouse = Mouse::default();
            let mut taps = super::super::taps::Taps::default();
            let at = Instant::now();
            let mut poll = |ms, physical, scripted| {
                let mask = buttons.poll_pad(physical, ms * 1000);
                let keys: Vec<_> = [lt, 1].into_iter()
                    .filter(|vk| mask & (1 << *vk) != 0)
                    .collect();
                let now = at + Duration::from_millis(ms);
                let s = pressure_sample(&mut mouse, &b, now, Seat::None, scripted, true, &keys);
                let typed = taps.poll(s.pad, s.retain_taps, ms * 1000);
                let host = PadState { left_trigger: 0.25, ..PadState::default() };
                let pad = super::super::with_keys(host, &typed);
                taps.read(pad);
                (pad.left_trigger, pad.right_trigger)
            };
            let both = (1 << lt) | (1 << 1);
            buttons.note(lt, true, 0);
            buttons.note(1, true, 0);
            for ms in (0..1300).step_by(100) {
                poll(ms, both, true);
            }
            assert_eq!(poll(1300, both, true), (1.0, 1.0));
            if !missed_up {
                buttons.note(lt, false, 1_301_000);
            }
            let (left, right) = poll(1400, 1 << 1, true);
            assert!((left - 0.94).abs() < 1e-6);
            assert_eq!(right, 1.0);
            for ms in (1500..3000).step_by(100) {
                poll(ms, 1 << 1, true);
            }
            assert_eq!(poll(3000, 1 << 1, true), (0.25, 1.0));
            // The drill ends while RT is held. Only a new press may fire.
            assert_eq!(poll(3008, 1 << 1, false), (0.25, 0.0));
            assert_eq!(poll(3016, 0, false), (0.25, 0.0));
            buttons.note(1, true, 3_017_000);
            assert_eq!(poll(3024, 1 << 1, false), (0.25, 1.0));
        }
    }
}

#[test]
fn missed_mouse_up_keeps_only_unread_taps() {
    for aim_first in [false, true] {
        let buttons = MouseButtons::default();
        buttons.note(2, true, 0);
        if aim_first {
            assert_eq!(buttons.take(AIM_PRESS, 1), 1 << 2);
        }
        // Press inside and release outside the window between two pad polls.
        assert_eq!(buttons.poll_pad(0, 2), 1 << 2);
        assert_eq!(buttons.poll_pad(0, 3), 0);
        assert_eq!(buttons.take(AIM_PRESS, 3), if aim_first { 0 } else { 1 << 2 });
        assert_eq!(buttons.take(AIM_PRESS, 4), 0);
    }
    let buttons = MouseButtons::default();
    buttons.note(2, true, 0);
    assert_eq!(buttons.poll_pad(0, TAP_KEEP_US + 1), 0);
    assert_eq!(buttons.take(AIM_PRESS, TAP_KEEP_US + 1), 0);
    buttons.note(5, true, TAP_KEEP_US + 2);
    buttons.clear();
    assert_eq!(buttons.poll_pad(0, TAP_KEEP_US + 3), 0);
    assert_eq!(buttons.take(AIM_PRESS, TAP_KEEP_US + 3), 0);
}

#[test]
fn stale_clicks_expire_individually_and_focus_loss_clears_both_readers() {
    let buttons = MouseButtons::default();
    buttons.note(1, true, 0);
    buttons.note(1, false, 1);
    buttons.note(2, true, 100);
    buttons.note(2, false, 101);
    buttons.note(5, true, 0);
    assert_eq!(buttons.take(PAD_PRESS, TAP_KEEP_US + 1), (1 << 2) | (1 << 5));
    assert_eq!(buttons.take(AIM_PRESS, TAP_KEEP_US + 101), 1 << 5);
    buttons.note(6, true, TAP_KEEP_US + 102);
    buttons.clear();
    for reader in [AIM_PRESS, PAD_PRESS] {
        assert_eq!(buttons.take(reader, TAP_KEEP_US + 103), 0);
    }
}

#[test]
fn vehicle_controls_survive_camera_changes_and_resume_after_override() {
    let bindings = stock_bindings();
    for driver in [Seat::Driver, Seat::BoatDriver] {
        for (key, expected) in [(b'W', (0.0, 1.0)), (b'S', (1.0, 0.0))] {
            for context in [
                StickContext::Idle,
                StickContext::Inferred,
                StickContext::Radio,
                StickContext::Minigame,
                StickContext::Idle,
            ] {
                let seat = control_seat(driver, true, false, context);
                let pad = eval_pad(
                    &bindings, |vk| vk == key, &[], seat, false, false,
                    UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
                );
                let triggers = if context == StickContext::Minigame { (0.0, 0.0) } else { expected };
                assert_eq!((pad.left_trigger, pad.right_trigger), triggers);
            }
        }
        assert_eq!(control_seat(driver, false, false, StickContext::Idle), Seat::None);
        assert_eq!(control_seat(driver, true, true, StickContext::Idle), Seat::None);
    }
}

#[test]
fn sprint_prompt_prefers_the_key_that_confirms_in_menus() {
    let a_keys = |b: &Bindings| {
        bound_keys_of(b)
            .into_iter()
            .find(|(control, _)| *control == larp_core::pad::PadControl::A)
            .unwrap()
            .1
    };
    for (mode, fallback) in [("tap", true), ("holda", true), ("click", false), ("hold", false)] {
        let bindings = |a| {
            parse(&format!("MoveUp = W\nSprint = LShift\nSprintMode = {mode}\nA = {a}\n")).unwrap()
        };
        let b = bindings("Enter");
        let keys = a_keys(&b);
        assert_eq!(keys, if fallback { vec![13, 0xA0] } else { vec![13] });
        assert_eq!(a_keys(&bindings("none")), if fallback { vec![0xA0] } else { vec![] });
        assert_eq!(a_keys(&bindings("K, LShift, Enter")), vec![b'K', 0xA0, 13]);

        let menu = |pressed: &[KeyState]| {
            let held = |vk| key_held(pressed, vk);
            let (buttons, _) = Sprint::default().sample(&b, held, false, Instant::now());
            eval_pad(
                &b, held, pressed, Seat::None, false, false, UiMode::Menu,
                PadState::default(), buttons, [0.0; 2], GameplayControls::default(),
            ).buttons
        };
        assert_eq!(menu(&[ks(keys[0])]), A);
        assert_eq!(menu(&[]), 0);
        assert_eq!(menu(&[ks(b'W'), ks(0xA0)]), 0);
    }
}

#[test]
fn sprint_taps_release_a_shared_key_before_layout_routing() {
    let b = parse("MoveUp = W\nSprint = Shift\nSprintMode = tap\nA = Shift, Enter\nX = Shift\n").unwrap();
    let mut sprint = Sprint::default();
    let start = Instant::now();
    let mut press = |ms, keys: &[KeyState], layout| {
        let held = |vk| key_held(keys, vk);
        let (buttons, sprint_tap_release) =
            sprint.sample(&b, held, true, start + Duration::from_millis(ms));
        eval_pad(
            &b, held, keys, Seat::None, false, false, UiMode::None, PadState::default(),
            buttons, [0.0; 2], GameplayControls { layout, sprint_tap_release, ..Default::default() },
        ).buttons
    };
    let stock = PadLayout::default();
    let alternate = PadLayout::with_routes(&[(6, 10)]);
    let moving = [ks(b'W'), ks(0xA0)];
    assert_eq!(press(0, &moving, stock), A | X);
    assert_eq!(press(70, &moving, stock), X);
    assert_eq!(press(80, &[ks(b'W'), ks(0xA0), ks(13)], stock), A | X);
    assert_eq!(press(159, &moving, alternate), X);
    assert_eq!(press(160, &moving, alternate), LEFT_STICK | X);
    assert_eq!(press(230, &[ks(0xA0)], stock), A | X);
    assert_eq!(press(240, &moving, stock), A | X);
}

#[test]
fn sprint_taps_respect_modifier_sides_and_independent_a_keys() {
    let start = Instant::now();
    let gap = |a: &str, sprint_key: &str, keys: &[KeyState]| {
        let b = parse(&format!("MoveUp = W\nSprint = {sprint_key}\nSprintMode = tap\nA = {a}\n")).unwrap();
        let held = |vk| key_held(keys, vk);
        let mut sprint = Sprint::default();
        sprint.sample(&b, held, true, start);
        let (buttons, sprint_tap_release) = sprint.sample(&b, held, true, start + SPRINT_TAP_ON);
        eval_pad(
            &b, held, keys, Seat::None, false, false, UiMode::None, PadState::default(),
            buttons, [0.0; 2], GameplayControls { sprint_tap_release, ..Default::default() },
        ).buttons
    };
    let left = [ks(b'W'), ks(0xA0)];
    assert_eq!(gap("Shift", "LShift", &left), 0);
    assert_eq!(gap("LShift", "Shift", &left), 0);
    assert_eq!(gap("Shift", "LShift", &[ks(b'W'), ks(0xA0), ks(0xA1)]), A);
    assert_eq!(gap("Shift, Enter", "none", &left), A);
    assert_eq!(gap("Shift, Enter", "K", &[ks(b'W'), ks(0xA0), ks(b'K')]), A);
}

#[test]
fn sprint_only_releases_a_during_enabled_tap_intervals() {
    let start = Instant::now();
    let mut b = parse("MoveUp = W\nSprint = Shift\nA = Shift, Enter\n").unwrap();
    let keys = [ks(b'W'), ks(0xA0)];
    let held = |vk| key_held(&keys, vk);
    for (mode, expected) in [
        ("tap", (0, true)),
        ("holda", (A, false)),
        ("click", (LEFT_STICK, false)),
        ("hold", (LEFT_STICK, false)),
    ] {
        let mut sprint = Sprint::default();
        b.sprint_mode = SprintMode::parse(mode).unwrap();
        sprint.sample(&b, held, true, start);
        assert_eq!(sprint.sample(&b, held, true, start + SPRINT_TAP_ON), expected);
        assert_eq!(sprint.sample(&b, held, false, start + SPRINT_TAP_ON), (0, false));
    }
}

#[test]
fn npc_dialogue_keys_press_exactly_the_displayed_button_across_layouts() {
    use larp_core::pad::PadControl as C;
    let standard = PadLayout::with_routes(&[(6, 10), (10, 5), (5, 7), (7, 6)]);
    let classic = PadLayout::default();
    let custom = PadLayout::with_routes(&[(6, 7), (7, 5), (5, 4), (4, 6)]);
    let rebound = parse("AutoPadLayout = 1\nA = H\nX = K\nB = Space\nY = J\nLS = Z").unwrap();
    for (name, b, detected, expected) in [
        ("Standard", parse(DEFAULT_BINDINGS_INI).unwrap(), standard, [0x20, b'R', 0x11, b'F']),
        ("Classic", parse(DEFAULT_BINDINGS_INI).unwrap(), classic, [0x10, 0x20, b'R', b'F']),
        ("Custom", rebound, custom, [b'J', b'H', b'K', 0x20]),
    ] {
        let layout = on_foot_layout(&b, detected);
        let caps = foot_caps(layout);
        let bound = bound_keys_of(&b);
        let displayed = [6, 7, 5, 4].map(|button| {
            let source = caps.foot_label(button).unwrap_or(button);
            let control = match source {
                6 => C::A, 7 => C::X, 5 => C::B, 4 => C::Y, 10 => C::LeftStick,
                _ => panic!("unexpected dialogue source {source}"),
            };
            bound.iter().find(|(c, _)| *c == control).unwrap().1[0]
        });
        assert_eq!(displayed, expected, "{name}");
        assert_eq!(displayed.iter().filter(|&&vk| vk == 0x20).count(), 1, "{name}");
        for (vk, button) in displayed.into_iter().zip([A, X, B, Y]) {
            let keys = [ks(key_sides(vk)[0])];
            let pad = eval_pad(
                &b, |vk| key_held(&keys, vk), &keys, Seat::None, false, false, UiMode::None,
                PadState::default(), 0, [0.0; 2], GameplayControls { layout, ..Default::default() },
            );
            assert_eq!(pad.buttons, button, "{name} key {vk}");
        }
    }
}

#[test]
fn view_sends_the_literal_button_with_default_and_custom_bindings() {
    for (b, key) in [(parse(DEFAULT_BINDINGS_INI).unwrap(), b'V'), (parse("View = M").unwrap(), b'M')] {
        let press = |vk| eval_pad(
            &b, |k| k == vk, &[ks(vk)], Seat::None, false, false, UiMode::None,
            PadState::default(), 0, [0.0; 2], GameplayControls::default(),
        ).buttons;
        assert_eq!(press(key), VIEW);
        if key != b'V' {
            assert_eq!(press(b'V'), 0);
        }
    }
}

#[test]
fn custom_on_foot_buttons_and_labels_can_bypass_the_detected_layout() {
    let detected = PadLayout::with_routes(&[(6, 10), (10, 5), (5, 7), (7, 6)]);
    let keys = "LS = Shift\nA = Space, Enter\nB = Ctrl, Backspace\nX = R, X\n";
    for (setting, auto) in [("", false), ("AutoPadLayout = 1", true), ("AutoPadLayout = 0", false)] {
        let b = parse(&format!("{keys}{setting}")).unwrap();
        let layout = on_foot_layout(&b, detected);
        let caps = foot_caps(layout);
        let controls = GameplayControls { layout, ..Default::default() };
        let press = |vk, ui, radial| {
            let keys = [ks(vk)];
            eval_pad(
                &b, |vk| key_held(&keys, vk), &keys, Seat::None, false, radial,
                ui, PadState::default(), 0, [0.0; 2], controls,
            ).buttons
        };
        for (vk, literal, routed) in [
            (0x20, A, LEFT_STICK), (0xa0, LEFT_STICK, B), (0xa2, B, X), (b'R', X, A),
        ] {
            assert_eq!(press(vk, UiMode::None, false), if auto { routed } else { literal }, "{setting}");
            assert_eq!(press(vk, UiMode::Menu, false), literal);
            assert_eq!(press(vk, UiMode::None, true), literal);
        }
        if auto {
            assert_eq!(caps.foot_label(10), Some(6));
            assert_eq!(caps.foot_label(6), Some(7));
        } else {
            assert_eq!(caps, larp_game::prompts::KeyCapLayout::default());
        }
    }
}

#[test]
fn an_unbound_reload_key_cannot_steal_the_last_jump_button() {
    let b = parse("AutoPadLayout = 1\nA = Shift\nB = none\nX = Space\nLS = Ctrl").unwrap();
    let standard = PadLayout::with_routes(&[(6, 10), (10, 5), (7, 6), (5, 7)]);
    let layout = on_foot_layout(&b, standard);
    assert_eq!(layout, PadLayout::default());
    assert_eq!(foot_caps(layout), larp_game::prompts::KeyCapLayout::default());
    assert_eq!(route_bits(layout, X), X);
}

#[test]
fn rescans_keep_held_keys_and_prompts_on_one_layout_until_release() {
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let classic = PadLayout::default();
    let standard = PadLayout::with_routes(&[(6, 10), (10, 5), (7, 6), (5, 7)]);
    for (vk, from, to) in [(b'R', 5, 7), (0xa2, 10, 5), (0xa0, 6, 10), (0x20, 7, 6)] {
        let mut state = HeldLayout::default();
        let mut sample = |next, down: &[u8]| {
            let keys = down.iter().copied().map(ks).collect::<Vec<_>>();
            let held = |vk| key_held(&keys, vk);
            let layout = state.select(&b, Seat::None, on_foot_layout(&b, next), &keys, held);
            let caps = foot_caps(layout);
            let pad = eval_pad(
                &b, held, &keys, Seat::None, false, false, UiMode::None, PadState::default(),
                0, [0.0; 2], GameplayControls { layout, ..Default::default() },
            );
            (pad.buttons, caps.foot_label(to))
        };
        let routed = (PAD_SOURCES[usize::from(to)], Some(from));
        let literal = (PAD_SOURCES[usize::from(from)], None);
        assert_eq!(sample(standard, &[vk, b'W']), routed);
        for _ in 0..60 {
            assert_eq!(sample(classic, &[vk, b'W']), routed);
        }
        assert_eq!(sample(classic, b"W"), (0, None));
        assert_eq!(sample(classic, &[vk]), literal);
        assert_eq!(sample(standard, &[vk]), literal);
        assert_eq!(sample(standard, &[]), (0, Some(from)));
        assert_eq!(sample(standard, &[vk]), routed);
    }
}

#[test]
fn rescans_distinguish_modifier_sides_sprint_gaps_and_vehicle_contexts() {
    let b = parse(&DEFAULT_BINDINGS_INI.replace("Sprint = none", "Sprint = Z")).unwrap();
    let classic = PadLayout::default();
    let standard = PadLayout::with_routes(&[(6, 10), (10, 5), (7, 6), (5, 7)]);
    let mut state = HeldLayout::default();
    let mut select = |seat, layout, vks: &[u8]| {
        let keys = vks.iter().copied().map(ks).collect::<Vec<_>>();
        state.select(&b, seat, layout, &keys, |vk| key_held(&keys, vk))
    };
    assert_eq!(select(Seat::None, classic, &[0xa0]), classic);
    assert_eq!(select(Seat::None, standard, &[0xa1]), standard);
    assert_eq!(select(Seat::None, standard, b"WZ"), standard);
    assert_eq!(select(Seat::None, classic, b"WZ"), standard, "sprint between taps");
    assert_eq!(select(Seat::None, classic, b"W"), classic);
    let driving = PadLayout::with_routes(&[(6, 7)]);
    assert_eq!(select(Seat::None, standard, b" "), standard);
    assert_eq!(select(Seat::Driver, driving, b" "), driving);
    assert_eq!(select(Seat::Driver, classic, b" "), driving);
    assert_eq!(select(Seat::Driver, classic, b"W"), classic);
}

#[test]
fn on_foot_keys_follow_the_active_pad_layout() {
    let b = stock_bindings();
    let alternate = GameplayControls {
        layout: PadLayout::with_routes(&[(6, 10), (5, 7), (7, 6), (10, 5), (9, 8)]),
        ..Default::default()
    };
    let press = |vk, gameplay_controls| {
        let keys = [ks(vk)];
        eval_pad(
            &b, |vk| key_held(&keys, vk), &keys, Seat::None, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], gameplay_controls,
        )
    };
    assert_eq!(press(b'R', alternate).buttons, X);
    assert_eq!(press(0xa2, alternate).buttons, B);
    assert_eq!(press(0xa0, alternate).buttons, LEFT_STICK);
    assert_eq!(press(0x20, alternate).buttons, A);
    let aim = press(2, alternate);
    assert_eq!(aim.buttons, LEFT_SHOULDER);
    assert_eq!(aim.left_trigger, 0.0);
    assert_eq!(press(0x14, alternate).buttons, LEFT_STICK | RIGHT_STICK);

    let stock = GameplayControls::default();
    assert_eq!(press(b'R', stock).buttons, B);
    assert_eq!(press(0xa2, stock).buttons, LEFT_STICK);
    assert_eq!(press(2, stock).left_trigger, 1.0);
    assert_eq!(press(b'X', stock).buttons, X);
}

#[test]
fn layout_routes_custom_actions_once_and_leaves_menu_and_quick_nav_literal() {
    let b = parse("A = K, Enter\nX = J\nLS = C\nB = L\nRT = Mouse1\nDpadDown = Down\n").unwrap();
    let controls = GameplayControls {
        layout: PadLayout::with_routes(&[(6, 10), (10, 5), (5, 7), (7, 6), (12, 11)]),
        ..Default::default()
    };
    let press = |keys: &[u8], ui, radial| {
        eval_pad(&b, |key| keys.contains(&key), &[], Seat::None, false, radial,
            ui, PadState::default(), 0, [0.0; 2], controls)
    };
    assert_eq!(press(&[b'K', b'C', 1], UiMode::None, false).buttons, LEFT_STICK | B | RIGHT_SHOULDER);
    assert_eq!(press(&[b'J', b'L'], UiMode::None, false).buttons, A | X);
    assert_eq!(press(&[b'J', 40], UiMode::None, false).buttons, DOWN | X);
    assert_eq!(press(&[13], UiMode::None, true).buttons, A);
    assert_eq!(press(&[13], UiMode::Menu, false).buttons, A);
    assert_eq!(press(&[b'K'], UiMode::None, false).buttons, LEFT_STICK);
    assert_eq!(press(&[], UiMode::None, false).buttons, 0);
    assert_eq!(press(&[b'K'], UiMode::None, false).buttons, LEFT_STICK);
}

#[test]
fn keyboard_labels_and_input_agree_for_swapped_triggers_and_bumpers() {
    let layout = PadLayout::with_routes(&[(12, 11), (11, 12), (9, 8)]);
    let controls = GameplayControls { layout, ..Default::default() };
    let caps = larp_game::prompts::KeyCapLayout::foot(|source| layout.source(source));
    assert_eq!(controls.route(0, 0.0, 1.0), (RIGHT_SHOULDER, 0.0, 0.0));
    assert_eq!(caps.foot_label(11), Some(12));
    assert_eq!(controls.route(RIGHT_SHOULDER, 0.0, 0.0), (0, 0.0, 1.0));
    assert_eq!(caps.foot_label(12), Some(11));
    assert_eq!(controls.route(0, 1.0, 0.0), (LEFT_SHOULDER, 0.0, 0.0));
    assert_eq!(caps.foot_label(8), Some(9));
}

#[test]
fn driving_actions_follow_the_layout_without_stealing_manual_stick_clicks() {
    let b = parse("Horn = H\nHandbrake = J\nLS = Num2\nMoveUp = W\nMoveDown = S\nRT = Mouse1\n").unwrap();
    let controls = GameplayControls {
        layout: PadLayout::with_routes(&[(10, 6), (6, 10), (12, 7), (11, 12)]),
        ..Default::default()
    };
    let caps = driving_caps(&b, Seat::Driver, controls.layout);
    assert_eq!(caps.driving_label(6), Some(10)); // A shows H (horn)
    assert_eq!(caps.driving_label(10), Some(6)); // L3 shows J (handbrake)
    assert_eq!(caps.driving_label(7), Some(12)); // X shows W (gas)
    assert_eq!(caps.driving_label(12), Some(11)); // RT shows Mouse1
    assert_eq!(caps.driving_label(11), None);
    let drive = |keys: &[u8]| {
        eval_pad(&b, |key| keys.contains(&key), &[], Seat::Driver, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], controls)
    };
    assert_eq!(drive(&[b'H']).buttons, A);
    assert_eq!(drive(&[b'J']).buttons, LEFT_STICK);
    assert_eq!(drive(&[0x62]).buttons, LEFT_STICK);
    let pad = drive(&[b'W', 1]);
    assert_eq!((pad.buttons, pad.right_trigger), (X, 1.0));
    assert_eq!(drive(&[b'S']).left_trigger, 1.0);
}

#[test]
fn driving_partner_prompts_send_distinct_dpad_right_chords() {
    use larp_core::pad::PadControl as C;
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let normal = bound_keys_of(&b);
    let driving = driving_keys_of(&b);
    for (seat, a_key, x_key) in [(Seat::Driver, 0x20, b'X'), (Seat::Passenger, 0x10, 0x20)] {
        let caps = if seat == Seat::Driver {
            driving_caps(&b, seat, PadLayout::default())
        } else {
            larp_game::prompts::KeyCapLayout::default()
        };
        let prompt = |source, control| {
            let keys = if caps.driving_label(source) == Some(source) { &driving } else { &normal };
            keys.iter().find(|(c, _)| *c == control).unwrap().1[0]
        };
        let right = prompt(1, C::Right);
        assert_eq!(right, b'E');
        for (source, control, expected, button) in [
            (6, C::A, a_key, A), (7, C::X, x_key, X), (5, C::B, b'R', B),
        ] {
            let shown = prompt(source, control);
            assert_eq!(shown, expected, "{seat:?}");
            let keys = [ks(right), ks(key_sides(shown)[0])];
            let press = |keys: &[KeyState]| {
                eval_pad(
                    &b, |vk| key_held(keys, vk), keys, seat, false, false,
                    UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
                ).buttons
            };
            assert_eq!(press(&keys), RIGHT | button, "{seat:?}");
            assert_eq!(press(&keys[..1]), RIGHT);
        }
    }
}

#[test]
fn driving_radial_wheel_uses_literal_buttons_without_lean_or_fire() {
    use larp_core::pad::PadControl as C;
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let normal = bound_keys_of(&b);
    let sample = |seat, wheel, ui, held: &[u8]| {
        let keys: Vec<_> = held.iter().copied().map(ks).collect();
        eval_pad(
            &b, |vk| key_held(&keys, vk), &keys, seat, false, wheel, ui,
            PadState::default(), 0, [0.0; 2], GameplayControls::default(),
        )
    };
    for seat in [Seat::Driver, Seat::BoatDriver] {
        for (control, button) in [(C::X, X), (C::B, B), (C::A, A), (C::LeftStick, LEFT_STICK)] {
            let shown = normal.iter().find(|(c, _)| *c == control).unwrap().1[0];
            let vk = key_sides(shown)[0];
            let wheel = sample(seat, true, UiMode::None, &[vk, b'W']);
            assert_eq!((wheel.buttons, wheel.left_y, wheel.right_trigger), (button, 0.0, 1.0));
            assert_eq!(sample(seat, false, UiMode::Menu, &[vk]).buttons, button);
        }
        let released = sample(seat, true, UiMode::None, &[b'N', 1]);
        assert_eq!((released.buttons, released.right_trigger), (0, 0.0));
        let driving = sample(seat, false, UiMode::None, &[b'N', 1, 0xA0, 0x20]);
        let space = if seat == Seat::Driver { A } else { X };
        assert_eq!(driving.buttons, LEFT_STICK | RIGHT_SHOULDER | space);
        assert_eq!(driving.left_y, 1.0);
    }
}

#[test]
fn motorcycle_x_prompt_holds_through_throttle_and_releases_independently() {
    use larp_core::pad::PadControl as C;
    // Motorcycles use the land driver seat. The hold ring doesn't
    // change the button, and W must keep driving throughout the hold.
    for (text, expected) in [
        (DEFAULT_BINDINGS_INI, b'X'),
        ("MoveUp = W\nHandbrake = J\nX = J, K", b'K'),
        ("MoveUp = W\nHandbrake = J\nHorn = Space\nX = Space, K", b'K'),
        ("MoveUp = W\nHandbrake = none\nX = LCtrl, Shift, WheelUp, P", b'P'),
    ] {
        let b = parse(text).unwrap();
        let caps = driving_caps(&b, Seat::Driver, PadLayout::default());
        assert_eq!(caps.driving_label(7), Some(7));
        let keys = driving_keys_of(&b);
        let shown = keys.iter().find(|(control, _)| *control == C::X).unwrap().1[0];
        assert_eq!(shown, expected);
        for held in [false, true, true, true, false] {
            let mut keys = vec![ks(b'W')];
            if held {
                keys.push(ks(shown));
            }
            let pad = eval_pad(
                &b, |vk| key_held(&keys, vk), &keys, Seat::Driver, false, false,
                UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
            );
            assert_eq!(pad.buttons, if held { X } else { 0 });
            assert_eq!((pad.right_trigger, pad.left_trigger, pad.left_y), (1.0, 0.0, 0.0));
        }
    }
}

#[test]
fn motorcycle_space_tracks_the_riding_layout_and_force_on_foot_override() {
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let classic = PadLayout::default();
    let moved = PadLayout::with_routes(&[(6, 7)]);
    for (layout, force_foot, button) in [(classic, false, A), (moved, false, X), (classic, true, X)] {
        let seat = control_seat(Seat::Driver, true, force_foot, StickContext::Idle);
        let keys = [ks(b'W'), ks(0x20)];
        let pad = eval_pad(
            &b, |vk| key_held(&keys, vk), &keys, seat, false, false, UiMode::None,
            PadState::default(), 0, [0.0; 2], GameplayControls { layout, ..Default::default() },
        );
        assert_eq!(pad.buttons, button);
        if force_foot {
            assert_eq!((pad.right_trigger, pad.left_y), (0.0, 1.0));
        } else {
            assert_eq!(pad.right_trigger, 1.0);
            let caps = driving_caps(&b, seat, layout);
            assert_eq!(caps.driving_label(layout.source(6)), Some(6));
        }
    }
}

#[test]
fn moving_the_handbrake_frees_a_for_its_literal_key() {
    use larp_core::pad::{PadControl as C, VK_RETURN};
    use larp_game::prompts::LITERAL_A_SLOT;
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let layout = PadLayout::with_routes(&[(6, 7)]);
    let drive = |b: &Bindings, seat, ui, vk| {
        let keys = [ks(vk)];
        eval_pad(
            b, |key| key_held(&keys, key), &keys, seat, false, false, ui, PadState::default(),
            0, [0.0; 2], GameplayControls { layout, ..Default::default() },
        )
    };
    let keys = driving_keys_of(&b);
    assert!(keys.contains(&(C::A, vec![0x20])));
    assert!(keys.contains(&(LITERAL_A_SLOT, vec![VK_RETURN])));
    let caps = driving_caps(&b, Seat::Driver, layout);
    assert_eq!(caps.driving_label(7), Some(6));
    assert_eq!(caps.driving_label(6), Some(6));
    assert_eq!(caps, larp_game::prompts::KeyCapLayout::driving_with_literals(
        |from| Some(layout.source(from)), &[6],
    ));
    assert_eq!(drive(&b, Seat::Driver, UiMode::None, 0x20).buttons, X);
    assert_eq!(drive(&b, Seat::Driver, UiMode::None, VK_RETURN).buttons, A);
    let shift = drive(&b, Seat::Driver, UiMode::None, 0xA0);
    assert_eq!((shift.buttons, shift.left_y), (0, 1.0));

    let normal = bound_keys_of(&b);
    assert!(normal.contains(&(C::A, vec![0x10, VK_RETURN])));
    for (seat, ui) in [(Seat::Passenger, UiMode::None), (Seat::Driver, UiMode::Menu)] {
        assert_eq!(drive(&b, seat, ui, 0xA0).buttons, A);
        assert_eq!(drive(&b, seat, ui, 0x20).buttons, X);
    }
    assert_eq!(driving_caps(&b, Seat::BoatDriver, layout).driving_label(6), Some(6));
    assert_eq!(drive(&b, Seat::BoatDriver, UiMode::None, 0x20).buttons, X);

    let b = parse("Handbrake = J\nHorn = H\nSprint = P\nA = Shift, J, H, Ctrl, WheelDown, K, L").unwrap();
    assert!(driving_keys_of(&b).contains(&(LITERAL_A_SLOT, vec![b'K', b'L'])));
    assert_eq!(driving_caps(&b, Seat::Driver, layout), caps);
    assert_eq!(drive(&b, Seat::Driver, UiMode::None, b'K').buttons, A);
    assert_eq!(drive(&b, Seat::Driver, UiMode::None, b'J').buttons, X);
    for action in [4, 10, 9, 11, 12] {
        let claimed = PadLayout::with_routes(&[(6, 7), (action, 6)]);
        assert_eq!(driving_caps(&b, Seat::Driver, claimed).driving_label(6), Some(action));
    }
    let ambiguous = PadLayout::with_routes(&[(6, 7), (10, 6), (12, 6)]);
    assert_eq!(driving_caps(&b, Seat::Driver, ambiguous).driving_label(6), None);
    for text in ["Handbrake = none\nA = Enter", "A = none", "A = Ctrl, Space, WheelUp"] {
        let b = parse(text).unwrap();
        assert_eq!(driving_caps(&b, Seat::Driver, layout).driving_label(6), None);
    }
}

#[test]
fn literal_driving_prompts_skip_lean_and_horn_even_without_a_handbrake() {
    use larp_core::pad::{PadControl as C, VK_RETURN};
    for (seat, text) in [
        (Seat::BoatDriver, DEFAULT_BINDINGS_INI),
        (Seat::Driver, "Handbrake = none\nA = Shift, Enter\nX = Space, X"),
    ] {
        let b = parse(text).unwrap();
        let caps = driving_caps(&b, seat, PadLayout::default());
        assert_eq!(caps.driving_label(6), Some(6));
        assert_eq!(caps.driving_label(7), None); // Space remains usable
        let keys = driving_keys_of(&b);
        let shown = keys.iter().find(|(c, _)| *c == larp_game::prompts::LITERAL_A_SLOT).unwrap().1[0];
        assert_eq!(shown, VK_RETURN);
        for (vk, buttons, lean) in [(0xA0, 0, 1.0), (shown, A, 0.0), (0x20, X, 0.0)] {
            let pad = flight_pad(&b, &[vk], seat, UiMode::None);
            assert_eq!((pad.buttons, pad.left_y), (buttons, lean));
        }
        assert_eq!(flight_pad(&b, &[], seat, UiMode::None), PadState::default());
    }
    let b = parse("Horn = H\nB = H, R\nX = Ctrl, K").unwrap();
    let keys = driving_keys_of(&b);
    assert!(keys.contains(&(C::B, vec![b'R'])));
    assert!(keys.contains(&(C::X, vec![b'K'])));
    for seat in [Seat::Driver, Seat::BoatDriver] {
        let caps = driving_caps(&b, seat, PadLayout::default());
        assert_eq!(caps.driving_label(5), Some(5));
        assert_eq!(caps.driving_label(7), Some(7));
        assert_eq!(flight_pad(&b, b"HRK", seat, UiMode::None).buttons, LEFT_STICK | B | X);
    }
}

#[test]
fn land_handbrake_fallbacks_respect_custom_bindings_and_explicit_routes() {
    use larp_core::pad::PadControl as C;
    let b = parse("Handbrake = J\nHorn = H\nX = J, Shift, H, WheelUp, K, L\nB = J, R\n").unwrap();
    let keys = driving_keys_of(&b);
    assert!(keys.contains(&(C::X, vec![b'K', b'L'])));
    assert!(keys.contains(&(C::B, vec![b'R'])));
    let caps = driving_caps(&b, Seat::Driver, PadLayout::default());
    assert_eq!(caps.driving_label(7), Some(7));
    assert_eq!(caps.driving_label(5), Some(5));
    let boat = driving_caps(&b, Seat::BoatDriver, PadLayout::default());
    assert_eq!(boat.driving_label(7), None);
    assert_eq!(boat.driving_label(5), None);
    for action in [6, 10, 4, 11, 9, 12] {
        let layout = PadLayout::with_routes(&[(action, 7)]);
        assert_eq!(driving_caps(&b, Seat::Driver, layout).driving_label(7), Some(action));
    }
    for text in ["X = none", "X = Space", "X = Space, Ctrl, WheelUp"] {
        let b = parse(text).unwrap();
        assert!(driving_keys_of(&b).contains(&(C::X, Vec::new())));
    }
    for text in ["X = none", "X = Space, X\nHandbrake = none", "X = Space, X\nHandbrake = J"] {
        let b = parse(text).unwrap();
        assert_eq!(driving_caps(&b, Seat::Driver, PadLayout::default()).driving_label(7), None);
    }
}

#[test]
fn driving_caps_are_sourced_from_the_players_bindings() {
    use larp_core::pad::PadControl as C;
    let b = parse("Horn = none\nLS = Ctrl, Num2\nHandbrake = Z\nMoveUp = I\nMoveDown = K\nRT = P, Mouse5\n").unwrap();
    let caps = driving_keys_of(&b);
    let keys = |control| caps.iter().find(|(c, _)| *c == control).unwrap().1.clone();
    assert_eq!(keys(C::LeftStick), [0x62]);
    assert_eq!(keys(C::A), [b'Z']);
    assert_eq!(keys(C::LeftTrigger), [b'K']);
    assert_eq!(keys(C::RightTrigger), [b'I']);
    assert_eq!(keys(C::RightShoulder), [6]);

    let bumper = |text| {
        let b = parse(text).unwrap();
        let pad = eval_pad(
            &b, |vk| vk == b'Q', &[], Seat::Driver, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
        );
        assert_eq!(pad.buttons, RIGHT_SHOULDER);
        driving_keys_of(&b).into_iter().find(|(c, _)| *c == C::RightShoulder).unwrap().1
    };
    assert_eq!(bumper("RT = P\nRB = Q\nMoveUp = W"), [b'Q']);
    assert_eq!(bumper("RT = Mouse5\nRB = Q, Mouse5, Ctrl"), [6, b'Q']);
}

#[test]
fn boat_fire_can_use_the_land_handbrake_key_and_its_cap() {
    use larp_core::pad::PadControl as C;
    let b = parse("RT = P\nRB = Space\nHandbrake = Space\n").unwrap();
    let drive = |seat, layout| {
        let pad = eval_pad(
            &b, |vk| vk == 0x20, &[], seat, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls { layout, ..Default::default() },
        );
        (pad.buttons, driving_caps(&b, seat, layout))
    };
    assert!(driving_keys_of(&b).contains(&(C::A, vec![0x20])));
    let (buttons, caps) = drive(Seat::Driver, PadLayout::default());
    assert_eq!(buttons, A);
    assert_eq!(caps.driving_label(6), Some(6));
    let (buttons, caps) = drive(Seat::BoatDriver, PadLayout::default());
    assert_eq!(buttons, RIGHT_SHOULDER);
    assert_eq!(caps.driving_label(11), Some(6));
    assert_eq!(caps.driving_label(6), None);
    let (buttons, caps) = drive(Seat::BoatDriver, PadLayout::with_routes(&[(11, 7)]));
    assert_eq!(buttons, X);
    assert_eq!(caps.driving_label(7), Some(6));
    assert_eq!(caps.driving_label(11), None);

    let b = parse("RT = Mouse1\nRB = Space\nHandbrake = Space\n").unwrap();
    let caps = driving_caps(&b, Seat::BoatDriver, PadLayout::default());
    assert_eq!(caps.driving_label(11), Some(11)); // mouse still takes priority
}

#[test]
fn remapped_mouse_aim_and_fire_are_separate_from_vehicle_throttle() {
    let b = parse(
        "MoveUp = W\nMoveDown = S\nLT = Mouse4, K\nRT = Mouse5\nVehicleAim = Mouse4\n",
    ).expect("custom vehicle bindings parse");
    let drive = |held_keys: &[u8], seat| {
        eval_pad(
            &b, |vk| held_keys.contains(&vk), &[], seat, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
        )
    };
    for seat in [Seat::Driver, Seat::BoatDriver] {
        let aim = drive(&[5, b'W'], seat);
        assert_eq!((aim.buttons, aim.left_trigger, aim.right_trigger), (0, 0.0, 1.0));
        let fire = drive(&[6, b'S'], seat);
        assert_eq!((fire.buttons, fire.left_trigger, fire.right_trigger), (RIGHT_SHOULDER, 1.0, 0.0));
        assert_eq!(drive(&[1], seat).buttons, 0);
        assert_eq!(drive(&[b'K'], seat).left_trigger, 1.0);
    }
}

#[test]
fn parse_supports_extended_keys_and_vehicle_options() {
    let b = parse(
        "KeyboardDriving = 0\n\
         VehicleAutoCenter = off\n\
         Focus = CapsLock, Mouse4\n\
         Handbrake = none\n\
         AircraftYawLeft = Mouse4\n\
         AircraftYawRight = Mouse5\n\
         RightStickMouse = LAlt\n",
    )
    .expect("extended bindings parse");
    assert!(!b.vehicle.keyboard_driving);
    assert_eq!(b.vehicle.auto_center, AutoCenterMode::Off);
    assert_eq!(b.focus, vec![0x14, 5]);
    assert_eq!(b.handbrake, 0);
    assert_eq!(b.aircraft_yaw_left, 5);
    assert_eq!(b.aircraft_yaw_right, 6);
    assert_eq!(b.right_stick_mouse, 0xA4);
}

#[test]
fn driving_separates_horn_and_lean_and_keeps_non_modifier_ls() {
    let press = |b: &Bindings, vk| {
        let keys = [ks(vk)];
        eval_pad(
            b, |key| key_held(&keys, key), &keys, Seat::Driver, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
        )
    };
    for ctrl in [0xA2, 0xA3] {
        let pad = press(&stock_bindings(), ctrl);
        assert_eq!(pad.buttons, 0);
        assert_eq!(pad.left_y, -1.0);
    }
    let custom = parse("LS = Shift\nA = Shift\n").unwrap();
    assert_eq!(press(&custom, 0xA0).buttons, 0);
    let stock = stock_bindings();
    let horn = press(&stock, b'N');
    assert_eq!(horn.buttons, LEFT_STICK);
    assert_eq!(horn.left_y, 0.0);
    assert_eq!(press(&parse("Horn = none").unwrap(), b'N').buttons, 0);
    assert_eq!(press(&parse("Horn = P").unwrap(), b'P').buttons, LEFT_STICK);
    let foot = |vk| {
        let keys = [ks(vk)];
        eval_pad(
            &stock, |key| key_held(&keys, key), &keys, Seat::None, false, false,
            UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
        )
    };
    assert_eq!(foot(b'N').buttons, 0);
    assert_eq!(foot(0xA2).buttons, LEFT_STICK);
    assert_eq!(press(&custom, 0xA2).buttons, 0);
    for text in ["Y = N", "Y = 0x4E"] {
        let legacy = parse(text).unwrap();
        assert_eq!(legacy.horn, 0);
        assert_eq!(press(&legacy, b'N').buttons, Y);
    }
    assert_eq!(parse("MoveUp = N").unwrap().horn, 0);
    assert_eq!(parse("Headlights = N").unwrap().horn, 0);
    assert_eq!(parse("Y = N\nHorn = N").unwrap().horn, b'N');
    let sides = parse("Horn = LCtrl\nHandbrake = LShift").unwrap();
    for (vk, button, lean) in [(0xA2, LEFT_STICK, 0.0), (0xA3, 0, -1.0), (0xA0, A, 0.0), (0xA1, 0, 1.0)] {
        let pad = press(&sides, vk);
        assert_eq!((pad.buttons, pad.left_y), (button, lean));
    }
    let generic = parse("Horn = Ctrl\nHandbrake = Shift").unwrap();
    for vk in [0xA0, 0xA1, 0xA2, 0xA3] {
        assert_eq!(press(&generic, vk).left_y, 0.0);
    }
    let numpad = parse("LS = Num2\n").unwrap();
    assert_eq!(press(&numpad, 0x62).buttons, LEFT_STICK);
}

#[test]
fn cinematic_horn_yields_to_navigation_wheels_and_passenger_bindings() {
    let press = |b: &Bindings, seat, cinematic, wheel, keys: &[KeyState]| {
        eval_pad(
            b, |vk| key_held(keys, vk), keys, seat, cinematic, wheel,
            UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default(),
        )
    };
    let stock = stock_bindings();
    let pad = press(&stock, Seat::Driver, true, false, &[ks(b'N'), ks(b'W'), ks(0xA2)]);
    assert_eq!(pad.buttons, LEFT_STICK);
    assert_eq!((pad.right_trigger, pad.left_y), (1.0, -1.0));

    let shared = parse("Horn = E\nDpadRight = E, Right\nDpadDown = Down\n").unwrap();
    let e = [ks(b'E')];
    for cinematic in [false, true] {
        assert_eq!(press(&shared, Seat::Driver, cinematic, false, &e).buttons, LEFT_STICK);
        assert_eq!(press(&shared, Seat::Driver, cinematic, true, &e).buttons, RIGHT);
        assert_eq!(press(&shared, Seat::Passenger, cinematic, false, &e).buttons, RIGHT);
        let nav = press(&shared, Seat::Driver, cinematic, false, &[ks(b'E'), ks(40)]);
        assert_eq!(nav.buttons, DOWN | RIGHT);
    }
}

#[test]
fn driving_remaps_gas_brake_lean_handbrake_and_cinematic_auto_drive() {
    let b = stock_bindings();
    let keys = [ks(b'W'), ks(0xA0), ks(0x20)];
    let held = |vk: u8| key_held(&keys, vk);
    let pad = eval_pad(&b, held, &keys, Seat::Driver, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(pad.right_trigger, 1.0);
    assert_eq!(pad.left_trigger, 0.0);
    assert_eq!(pad.left_y, 1.0);
    assert_eq!(pad.buttons, A, "Space sends A handbrake and suppresses X");

    // Driving with Shift alone (A = Shift, Enter) leans forward without pressing A handbrake.
    let lean_only = eval_pad(
        &b,
        |vk| key_held(&[ks(0xA0)], vk),
        &[ks(0xA0)],
        Seat::Driver,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(lean_only.left_y, 1.0);
    assert_eq!(lean_only.buttons, 0, "Shift leans while driving without triggering A handbrake");

    // Normal driving: LMB fires RB, RMB does not brake or press LB.
    let lmb = eval_pad(&b, |vk| vk == 1, &[], Seat::Driver, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(lmb.buttons, RIGHT_SHOULDER);
    assert_eq!(lmb.right_trigger, 0.0);
    let rmb = eval_pad(&b, |vk| vk == 2, &[], Seat::Driver, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(rmb.buttons, 0);
    assert_eq!(rmb.left_trigger, 0.0);

    // Radial wheel suppresses LMB -> RB.
    let wheel = eval_pad(&b, |vk| vk == 1, &[], Seat::Driver, false, true, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(wheel.buttons, 0);

    // Cinematic Camera: Space yields back to X (Auto Drive), LMB/RMB stay RT/LT.
    let cin = eval_pad(
        &b,
        |vk| vk == 0x20 || vk == 1 || vk == 2,
        &[ks(0x20)],
        Seat::Driver,
        true,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(cin.buttons, X);
    assert_eq!((cin.left_trigger, cin.right_trigger), (1.0, 1.0));

    // Hold D-Pad Down (Quick Nav / Camera overlay) in a car yields Space -> X
    // (`CAMERA 1 / 2 / 3 [Space]`) while keeping W accelerating.
    let qnav_keys = [ks(b'W'), ks(40), ks(0x20)];
    let qnav = eval_pad(
        &b,
        |vk| key_held(&qnav_keys, vk),
        &qnav_keys,
        Seat::Driver,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(qnav.right_trigger, 1.0);
    assert_eq!(qnav.buttons, DOWN | X, "Hold Down + Space sends X for CAMERA 1/2/3, not A handbrake");

    // Literal X key in a car always sends Xbox X without triggering Handbrake.
    let lit_x = eval_pad(
        &b,
        |vk| vk == b'X',
        &[ks(b'X')],
        Seat::Driver,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(lit_x.buttons, X);
}

#[test]
fn a_rebind_click_stays_suppressed_when_f10_closes_before_release() {
    let swallowed = AtomicU32::new(0);
    let captured = AtomicU8::new(0);
    for (down, up, param, vk) in [
        (wm::WM_LBUTTONDOWN, wm::WM_LBUTTONUP, 0, 1),
        (wm::WM_RBUTTONDOWN, wm::WM_RBUTTONUP, 0, 2),
        (wm::WM_MBUTTONDOWN, wm::WM_MBUTTONUP, 0, 4),
        (wm::WM_XBUTTONDOWN, wm::WM_XBUTTONUP, 1 << 16, 5),
        (wm::WM_XBUTTONDOWN, wm::WM_XBUTTONUP, 2 << 16, 6),
    ] {
        assert!(rebind_button(down, param, &swallowed, &captured));
        assert_eq!(captured.swap(0, Acquire), vk);
        assert_eq!(swallowed.load(Relaxed), 1 << vk);
        for swapped in [false, true] {
            let physical = if swapped && vk <= 2 { 3 - vk } else { vk };
            let held = logical_buttons(1 << physical, swapped);
            swallowed.fetch_and(held, Relaxed);
            assert_eq!(held & !swallowed.load(Relaxed), 0);
        }
        // Up must reach normal release handling, not be re-captured.
        assert!(!rebind_button(up, param, &swallowed, &captured));
        assert_eq!(captured.load(Acquire), 0);
        swallowed.fetch_and(0, Relaxed);
    }
}

#[test]
fn a_click_that_brings_the_window_to_the_front_presses_nothing() {
    // `WM_MOUSEACTIVATE`'s lParam: the hit test, then the mouse message.
    let activate = |hit: u32, mouse: u32| ((mouse as isize) << 16) | hit as isize;
    let client = activate(wm::HTCLIENT, wm::WM_LBUTTONDOWN);
    ACTIVATING.store(0, Relaxed);
    FOCUS_CLICK.store(0, Relaxed);
    // The activating click: its down and its up are not seen.
    assert!(!focus_click(wm::WM_MOUSEACTIVATE, 0, client));
    assert_ne!(ignored_buttons() & (1 << 1), 0);
    assert!(focus_click(wm::WM_LBUTTONDOWN, 0, 0));
    assert_eq!(FOCUS_CLICK.load(Relaxed), 1 << 1);
    for (physical, swapped) in [(1, false), (2, true)] {
        let held = logical_buttons(1 << physical, swapped);
        FOCUS_CLICK.fetch_and(held, Relaxed);
        assert_eq!(held & !ignored_buttons(), 0);
    }
    assert!(focus_click(wm::WM_LBUTTONUP, 0, 0));
    assert_eq!(FOCUS_CLICK.load(Relaxed), 0);
    // The next click, in the window already in front, is a click.
    assert!(!focus_click(wm::WM_LBUTTONDOWN, 0, 0));
    assert!(!focus_click(wm::WM_LBUTTONUP, 0, 0));
    // Mouse5 (XBUTTON2) activating, then the focus lost before its up:
    // nothing stays ignored, and no later click is taken for it.
    assert!(!focus_click(wm::WM_MOUSEACTIVATE, 0, activate(wm::HTCLIENT, wm::WM_XBUTTONDOWN)));
    assert!(focus_click(wm::WM_XBUTTONDOWN, 2 << 16, 0));
    assert_eq!(FOCUS_CLICK.load(Relaxed), 1 << 6);
    assert!(!focus_click(wm::WM_KILLFOCUS, 0, 0));
    assert_eq!(FOCUS_CLICK.load(Relaxed), 0);
    assert!(!focus_click(wm::WM_RBUTTONDOWN, 0, 0));
    // A focus lost between the activation and its click: no click is eaten.
    assert!(!focus_click(wm::WM_MOUSEACTIVATE, 0, client));
    assert!(!focus_click(wm::WM_KILLFOCUS, 0, 0));
    assert!(!focus_click(wm::WM_LBUTTONDOWN, 0, 0));
    assert!(!focus_click(wm::WM_LBUTTONUP, 0, 0));
    // A framed window activated from its title bar: that click is the
    // frame's (`WM_NCLBUTTONDOWN`), and the first click inside is a click.
    assert!(!focus_click(wm::WM_MOUSEACTIVATE, 0, activate(wm::HTCAPTION, wm::WM_NCLBUTTONDOWN)));
    assert!(!focus_click(wm::WM_NCLBUTTONDOWN, 0, 0));
    assert!(!focus_click(wm::WM_LBUTTONDOWN, 0, 0));
    assert!(!focus_click(wm::WM_LBUTTONUP, 0, 0));
    assert_eq!(FOCUS_CLICK.load(Relaxed), 0);
    // Activation with no client button down must not eat the next click.
    assert!(!focus_click(wm::WM_MOUSEACTIVATE, 0, activate(wm::HTCLIENT, wm::WM_MOUSEMOVE)));
    assert!(!focus_click(wm::WM_LBUTTONDOWN, 0, 0));
    // Native bindings ignore an activating button too.
    assert!(!focus_click(wm::WM_MOUSEACTIVATE, 0, activate(wm::HTCLIENT, wm::WM_RBUTTONDOWN)));
    assert!(focus_click(wm::WM_RBUTTONDOWN, 0, 0));
    assert_ne!(ignored_buttons() & (1 << 2), 0);
    assert!(focus_click(wm::WM_RBUTTONUP, 0, 0));
    assert_eq!(ignored_buttons() & (1 << 2), 0);
}

#[test]
fn controller_cursor_yields_to_keyboard_menu_and_unlock() {
    assert!(pad_cursor_hidden(false, true, false, false));
    assert!(pad_cursor_hidden(true, false, false, false));
    assert!(!pad_cursor_hidden(true, false, true, false));
    assert!(!pad_cursor_hidden(true, true, false, true));
    assert!(!pad_cursor_hidden(false, false, false, false));
}

#[test]
fn boat_driver_keeps_space_as_x_jump_with_ws_throttle() {
    let b = stock_bindings();
    let keys = [ks(b'W'), ks(0x20)];
    let held = |vk: u8| key_held(&keys, vk);
    let pad = eval_pad(&b, held, &keys, Seat::BoatDriver, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(pad.right_trigger, 1.0);
    assert_eq!(pad.buttons, X, "Boats keep Space as X for boat-to-boat jump");
}

fn flight_pad(b: &Bindings, vks: &[u8], seat: Seat, ui: UiMode) -> PadState {
    let keys: Vec<_> = vks.iter().copied().map(ks).collect();
    eval_pad(
        b, |vk| key_held(&keys, vk), &keys, seat, false, false, ui, PadState::default(),
        0, [0.0; 2], GameplayControls::default(),
    )
}

#[test]
fn aircraft_defaults_and_old_files_separate_throttle_pitch_and_gear() {
    for b in [parse(DEFAULT_BINDINGS_INI).unwrap(), stock_bindings()] {
        let fly = |vks| flight_pad(&b, vks, Seat::AircraftPilot, UiMode::None);
        let takeoff = fly(&[b'W', 0xA2]);
        assert_eq!((takeoff.right_trigger, takeoff.left_y, takeoff.buttons), (1.0, -1.0, 0));
        let descent = fly(&[b'S', 0xA1]);
        assert_eq!((descent.left_trigger, descent.left_y, descent.buttons), (1.0, 1.0, 0));
        assert_eq!(fly(b"W").left_y, 0.0);
        assert_eq!(fly(b"D").left_x, 1.0);
        assert_eq!(fly(&[1]).right_trigger, 1.0);
        assert_eq!(fly(&[2]).left_trigger, 1.0);
        assert_eq!(fly(b"G").buttons, LEFT_STICK);
        assert_eq!(fly(&[13]).buttons, A);
        let overlay = fly(&[40, b'W', 0xA0, b'G', b'Q', 0x20]);
        assert_eq!((overlay.right_trigger, overlay.left_y), (1.0, 1.0));
        assert_eq!(overlay.buttons, DOWN | LEFT_STICK | RIGHT_SHOULDER | X);
        let native = b.flight.native(b.native_actions);
        assert_eq!((native.quick_throw, native.dive), (0, 0));
        assert_eq!((b.native_actions.quick_throw, b.native_actions.dive), (b'G', 0x11));
    }
}

#[test]
fn aircraft_follows_rebound_keys_and_only_consumes_active_sides() {
    let b = parse(
        "MoveUp = I, Z\nMoveDown = K\nLookUp = I\nLookDown = K\nA = Shift, Enter\nLS = Ctrl, Num5\n\
         AircraftPitchForward = LShift, Num8\nAircraftPitchBack = Num2\nLandingGear = P\nQuickThrow = P",
    ).unwrap();
    let fly = |vks| flight_pad(&b, vks, Seat::AircraftPilot, UiMode::None);
    let up = fly(&[b'I', 0x62]);
    assert_eq!((up.right_trigger, up.left_y, up.right_y), (1.0, -1.0, 0.0));
    let down = fly(&[b'K', 0x68]);
    assert_eq!((down.left_trigger, down.left_y, down.right_y), (1.0, 1.0, 0.0));
    assert_eq!(fly(b"Z").right_trigger, 1.0);
    assert_eq!(fly(b"W").right_trigger, 0.0);
    assert_eq!(fly(&[0xA0]).buttons, 0);
    assert_eq!(fly(&[0xA1]).buttons, A);
    assert_eq!(fly(&[0xA0, 0xA1]).buttons, A);
    assert_eq!(fly(&[0x65]).buttons, LEFT_STICK);
    assert_eq!(fly(b"P").buttons, LEFT_STICK);
    assert_eq!(fly(b"G").buttons, 0);
    assert_eq!(b.flight.native(b.native_actions).quick_throw, 0);
    let changed = parse("aircraft_gear = P\nMoveUp = Z\nQuickThrow = G").unwrap();
    assert_eq!(changed.flight.native(changed.native_actions).quick_throw, b'G');
    let unbound = parse("AircraftGear = none\nLS = Ctrl\nMoveUp = W").unwrap();
    assert_eq!(unbound.flight.gear, 0);
    assert_eq!(flight_pad(&unbound, &[0xA2], Seat::AircraftPilot, UiMode::None).buttons, LEFT_STICK);
}

#[test]
fn aircraft_invalid_pitch_pairs_keep_stick_and_do_not_steal_keys() {
    for config in [
        "AircraftPitchForward = Num8",
        "AircraftPitchBack = none",
        "AircraftPitchForward = W\nAircraftPitchBack = S",
        "AircraftPitchForward = Q\nAircraftPitchBack = E",
        "AircraftPitchForward = I\nAircraftPitchBack = K",
        "AircraftPitchForward = Shift\nAircraftPitchBack = LShift",
        "AircraftPitchForward = Num8\nAircraftPitchBack = Num8",
        "AircraftPitchForward = Num8\nAircraftPitchBack = G",
        "AircraftPitchForward = Mouse1\nAircraftPitchBack = Mouse2",
        "Y = Shift", "Y = G\nLS = Ctrl",
    ] {
        let b = parse(&format!(
            "MoveUp = W\nMoveDown = S\nLookUp = I\nLookDown = K\nRT = Mouse1\nLT = Mouse2\n{config}"
        )).unwrap();
        let pad = flight_pad(&b, b"W", Seat::AircraftPilot, UiMode::None);
        assert_eq!((pad.right_trigger, pad.left_y), (0.0, 1.0), "{config}");
    }
    let b = parse("Y = G\nLS = Ctrl").unwrap();
    assert_eq!(flight_pad(&b, b"G", Seat::AircraftPilot, UiMode::None).buttons, Y);
    assert_eq!(flight_pad(&b, &[0xA2], Seat::AircraftPilot, UiMode::None).buttons, LEFT_STICK);
}

#[test]
fn aircraft_first_live_edit_preserves_the_other_pitch_direction() {
    let legacy = "MoveUp = W\r\nMoveDown = S\r\n# AircraftPitchBack = P\r\nLandingGear = P\r\n";
    let edited = upsert_ini_key(legacy, "AircraftPitchForward", &[], "Num8");
    let parsed = parse_bindings(&edited, true).unwrap();
    assert_eq!(parsed.flight.pitch, [vec![0x68], vec![0x11]]);
    let cleared = upsert_ini_key(&edited, "AircraftPitchBack", &[], "none");
    let saved = upsert_ini_key(&cleared, "AircraftPitchForward", &[], "LShift");
    assert!(parse_bindings(&saved, true).unwrap().axes[11].is_empty());
    let gear = CONTROLS.iter().find(|m| m.key == "AircraftGear").unwrap();
    let saved = upsert_ini_key(&saved, gear.key, gear.aliases, "G");
    assert!(!saved.contains("LandingGear = P"));
    assert_eq!(parse_bindings(&saved, true).unwrap().flight.gear, b'G');
}

#[test]
fn aircraft_requires_reachable_pitch_and_gear_keys() {
    for key in ["F5", "F6", "F7", "F8", "F9", "F10", "LBracket", "RBracket"] {
        for (fwd, back) in [(key, "Num2"), ("Num8", key)] {
            let b = parse(&format!(
                "MoveUp = W\nAircraftPitchForward = {fwd}\nAircraftPitchBack = {back}",
            )).unwrap();
            let pad = flight_pad(&b, b"W", Seat::AircraftPilot, UiMode::None);
            assert_eq!((pad.right_trigger, pad.left_y), (0.0, 1.0), "{fwd}, {back}");
        }
        let b = parse(&format!("LS = Ctrl\nAircraftGear = {key}")).unwrap();
        assert_eq!(b.flight.gear, 0, "{key}");
        assert!(b.flight.pitch[0].is_empty(), "{key}");
    }
    let b = parse("AircraftPitchForward = F9, Num8\nAircraftPitchBack = Num2").unwrap();
    assert_eq!(b.flight.pitch, [vec![0x68], vec![0x62]]);
}

#[test]
fn flight_reserves_only_assigned_wheel_directions() {
    for (key, up, down) in [("WheelUp", true, false), ("WheelDown", false, true)] {
        let b = parse(&format!("MoveUp = W\nAircraftGear = {key}")).unwrap();
        let cfg = b.flight.native(b.native_actions);
        assert!(cfg.wheel_weapon_switch);
        assert_eq!((cfg.reserve_wheel_up, cfg.reserve_wheel_down), (up, down));
        assert!(!b.native_actions.reserve_wheel_up && !b.native_actions.reserve_wheel_down);
    }
}

#[test]
fn aircraft_overrides_are_pilot_only() {
    let b = stock_bindings();
    let pilot = Seat::AircraftPilot;
    for seat in [
        Seat::Passenger, Seat::None, control_seat(pilot, false, false, StickContext::Idle),
        control_seat(pilot, true, true, StickContext::Idle),
        control_seat(pilot, true, false, StickContext::Minigame),
    ] {
        let pad = flight_pad(&b, &[b'W', 0xA0, 0xA2, b'G'], seat, UiMode::None);
        assert_eq!((pad.right_trigger, pad.left_y, pad.buttons), (0.0, 1.0, A | LEFT_STICK));
    }
    let menu = flight_pad(&b, b"WG", pilot, UiMode::Menu);
    assert_eq!((menu.right_trigger, menu.left_y, menu.buttons), (0.0, 1.0, 0));
    for seat in [Seat::Driver, Seat::BoatDriver] {
        let car = flight_pad(&b, &[b'W', 0xA2, b'G'], seat, UiMode::None);
        assert_eq!((car.right_trigger, car.left_y, car.buttons), (1.0, -1.0, 0));
    }
}

#[test]
fn pilot_yaw_and_fire_prompts_match_the_keys_during_throttle() {
    use larp_core::pad::PadControl as C;
    let b = parse(DEFAULT_BINDINGS_INI).unwrap();
    let normal = bound_keys_of(&b);
    let key = |control| normal.iter().find(|(c, _)| *c == control).unwrap().1[0];
    assert_eq!(b.flight.caps.foot_label(7), Some(11));
    assert_eq!(b.flight.caps.foot_label(11), Some(7));
    let (yaw, fire) = (key(C::RightShoulder), key(C::X));
    assert_eq!((yaw, fire), (b'Q', 0x20));
    let fly = |vks: &[u8]| flight_pad(&b, vks, Seat::AircraftPilot, UiMode::None);
    for (vk, button) in [(yaw, X), (fire, RIGHT_SHOULDER)] {
        for _ in 0..2 {
            let pad = fly(&[b'W', 0xA2, vk]);
            assert_eq!((pad.buttons, pad.left_y, pad.right_trigger), (button, -1.0, 1.0));
        }
        assert_eq!(fly(b"W").buttons, 0);
        assert_eq!(fly(&[]), PadState::default());
    }
    for text in ["X = J, Space\nRB = Q", "X = Space\nRB = P", "X = Space\nRB = Q\nY = Space"] {
        let custom = parse(text).unwrap();
        assert_eq!(custom.flight.caps, larp_game::prompts::KeyCapLayout::default());
    }
}

#[test]
fn aircraft_pilot_maps_q_e_to_x_b_yaw_and_space_to_shoot_and_focus() {
    let b = stock_bindings();
    let q = eval_pad(&b, |vk| vk == b'Q', &[ks(b'Q')], Seat::AircraftPilot, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(q.buttons, X);
    let e = eval_pad(&b, |vk| vk == b'E', &[ks(b'E')], Seat::AircraftPilot, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(e.buttons, B);
    let right = eval_pad(&b, |vk| vk == 39, &[ks(39)], Seat::AircraftPilot, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(right.buttons, RIGHT);
    let space = eval_pad(&b, |vk| vk == 0x20, &[ks(0x20)], Seat::AircraftPilot, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(space.buttons, RIGHT_SHOULDER);
    let focus = eval_pad(&b, |vk| vk == 0x14, &[ks(0x14)], Seat::None, false, false, UiMode::None, PadState::default(), 0, [0.0; 2], GameplayControls::default());
    assert_eq!(focus.buttons, LEFT_STICK | RIGHT_STICK);

    // Hold D-Pad Down in aircraft yields Space -> X (CAMERA 1/2/3) and Q -> RB (MARKERS).
    let air_qnav = eval_pad(
        &b,
        |vk| vk == 40 || vk == 0x20 || vk == b'Q',
        &[ks(40), ks(0x20), ks(b'Q')],
        Seat::AircraftPilot,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(air_qnav.buttons, DOWN | X | RIGHT_SHOULDER);
}

#[test]
fn controller_prompts_are_independent_of_keyboard_input() {
    for (style, expected) in [
        ("xbox", PromptMode::Xbox),
        ("playstation", PromptMode::PlayStation),
        ("auto", PromptMode::Auto),
        ("keys", PromptMode::Auto),
    ] {
        let b = parse(&format!("Enabled = 0\nPrompts = {style}")).unwrap();
        assert_eq!(controller_prompts(&b), expected);
        assert!(!b.enabled);
    }
}

#[test]
fn vk_name_round_trips_and_default_bindings_and_upsert_work() {
    for vk in [1u8, 2, 4, 5, 6, 8, 9, 13, 16, 17, 18, 0x14, 27, 32, 37, 38, 39, 40, b'A', b'Z', b'0', b'9', 0x60, 0x69, 0x70, 0x7B, 0xA0, 0xA5, 0xDB, 0xDD] {
        let name = vk_name(vk);
        assert_eq!(key(&name), Some(vk), "round-trip failed for {vk:#x} ({name})");
    }
    let parsed = parse(DEFAULT_BINDINGS_INI).expect("DEFAULT_BINDINGS_INI must parse");
    assert!(parsed.vehicle.keyboard_driving);
    assert_eq!(parsed.vehicle.auto_center, AutoCenterMode::Auto);
    assert_eq!(parsed.sprint_mode, SprintMode::TapA);
    assert!(parsed.sprint.is_empty());
    assert_eq!(parsed.focus, vec![0x14, 5]);
    assert_eq!(parsed.aircraft_yaw_left, b'Q');
    assert_eq!(parsed.aircraft_yaw_right, b'E');

    let updated = upsert_ini_key("# keep comment\nYawLeft = Q\nInvertY = 0\n", "AircraftYawLeft", &["YawLeft"], "Z");
    assert!(updated.contains("# keep comment"));
    assert!(updated.contains("AircraftYawLeft = Z"));
    assert!(!updated.contains("YawLeft = Q"));
    let cleared = parse("X = none\nRT = unbound\n").expect("unbound buttons/axes parse");
    assert!(!cleared.buttons.iter().any(|&(_, bit)| bit == X));
    assert!(cleared.axes[1].is_empty());

    use larp_core::pad::PadControl as C;
    let bound = bound_keys_of(&parsed);
    let keys_of = |c: C| bound.iter().find(|(k, _)| *k == c).map(|(_, v)| v.clone()).unwrap_or_default();
    assert_eq!(keys_of(C::A), vec![16, 13], "A prompts show Shift first, then Enter");
    assert_eq!(keys_of(C::X), vec![32, b'X']);
    assert_eq!(keys_of(C::Y), vec![b'F']);
    assert_eq!(keys_of(C::RightTrigger), vec![1]);
    assert_eq!(keys_of(C::LeftTrigger), vec![2]);
    assert_eq!(keys_of(C::LeftStickUp), vec![b'W']);
    assert_eq!(keys_of(C::Right), vec![b'E', 39]);
    assert!(keys_of(C::RightStickUp).is_empty());

    // Legacy v2026.12.05 bindings.ini (Enabled, MouseSensitivity, unknown keys, [section]) parses cleanly.
    let legacy = parse(
        "[Controls]\n\
         Enabled = on\n\
         MouseSensitivity = 0.0020\n\
         InvertY = off\n\
         VehicleAutoCenter = on\n\
         MenuMouse = on\n\
         Prompts = auto\n\
         UnknownLegacyKey = 123\n\
         A = Shift, Enter\n\
         LookUp = I\n",
    )
    .expect("legacy v2026.12.05 bindings.ini parses");
    assert!(legacy.enabled);
    assert_eq!(legacy.aim.sensitivity, Some(0.0020));
    assert_eq!(legacy.vehicle.auto_center, AutoCenterMode::On);
    assert_eq!(legacy.axes[9], vec![b'I']);

    let disabled = parse("Enabled = off\nA = Shift\n").expect("Enabled=off parses");
    assert!(!disabled.enabled);

    // Fallback path resolution checks package root, exe dir, and auto-create target.
    let tmp = std::env::temp_dir().join(format!("larp-mnk-resolve-{}", std::process::id()));
    let bin = tmp.join("bin");
    let lad = tmp.join("lad");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(tmp.join("options.ini"), "frame_rate = 60\n").unwrap();
    // No bindings.ini anywhere -> chooses package root beside options.ini to auto-create.
    assert_eq!(
        resolve_bindings_path(None, Some(&bin), Some(&lad)),
        (tmp.join("bindings.ini"), false)
    );
    // Dropping bindings.ini beside bin\larp.exe (old v2026.12.05 habit) is found automatically.
    std::fs::write(bin.join("bindings.ini"), "A = Shift\n").unwrap();
    assert_eq!(
        resolve_bindings_path(None, Some(&bin), Some(&lad)),
        (bin.join("bindings.ini"), true)
    );
    // Package root bindings.ini takes precedence over bin\bindings.ini.
    std::fs::write(tmp.join("bindings.ini"), "A = Shift\n").unwrap();
    assert_eq!(
        resolve_bindings_path(None, Some(&bin), Some(&lad)),
        (tmp.join("bindings.ini"), true)
    );
    // Default bindings include IJKL right-stick minigame fallback without polluting R-stick prompts.
    assert_eq!(parsed.axes[6], vec![b'J']);
    assert_eq!(parsed.axes[7], vec![b'L']);
    assert_eq!(parsed.axes[8], vec![b'K']);
    assert_eq!(parsed.axes[9], vec![b'I']);

    // Positional 360-degree virtual stick holds exact angle steady when mouse stops,
    // clamps radially to the unit circle, and slides smoothly around the perimeter.
    let mut ms = Mouse::default();
    ms.update_positional_stick([200, 0], 0.135);
    assert!((ms.stick[0] - 1.0).abs() < 1e-5 && ms.stick[1].abs() < 1e-5);
    // Zero mouse movement must keep the exact held position (never snap back to 0).
    ms.update_positional_stick([0, 0], 0.135);
    assert!((ms.stick[0] - 1.0).abs() < 1e-5 && ms.stick[1].abs() < 1e-5);
    // Moving diagonally up-left pulls cleanly inside/along the unit circle.
    ms.update_positional_stick([-100, -100], 0.135);
    assert!(ms.stick[0].hypot(ms.stick[1]) <= 1.0 + 1e-5);
    assert!(ms.stick[1] > 0.0);

    // Diagonal WASD left stick normalizes cleanly to unit circle (radius 1.0, not sqrt(2)).
    let diag = eval_pad(
        &parsed,
        |vk| vk == b'W' || vk == b'D',
        &[ks(b'W'), ks(b'D')],
        Seat::None,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert!((diag.left_x.hypot(diag.left_y) - 1.0).abs() < 1e-4);

    // Scripted/cinematic vehicle camera keeps W/S on left_y when Shift/Ctrl are not held.
    let cin_ws = eval_pad(
        &parsed,
        |vk| vk == b'W',
        &[ks(b'W')],
        Seat::Driver,
        true,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(cin_ws.right_trigger, 1.0);
    assert_eq!(cin_ws.left_y, 1.0);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn switch_shoulder_suppresses_x_only_while_aiming_on_foot_and_native_actions_parse() {
    let b = parse(DEFAULT_BINDINGS_INI).expect("default bindings parse");
    assert!(b.native_actions.enabled);
    assert!(b.native_actions.wheel_weapon_switch);
    assert_eq!(b.native_actions.headlights, b'H');
    assert_eq!(b.native_actions.quick_throw, b'G');
    assert_eq!(b.native_actions.switch_shoulder, b'X');
    assert_eq!(b.native_actions.dive, 0x11);
    assert_eq!(b.native_actions.vehicle_aim, 2);

    // Aiming on foot (Mouse2 + X): X is suppressed from Xbox X so only native shoulder swap fires.
    let aim_x = eval_pad(
        &b,
        |vk| vk == 2 || vk == b'X',
        &[ks(b'X')],
        Seat::None,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls { shoulder_bound: true, ..Default::default() },
    );
    assert_eq!(aim_x.left_trigger, 1.0);
    assert_eq!(aim_x.buttons & X, 0, "X must not send Xbox X while aiming on foot");

    // Aiming on foot (Mouse2 + Space): Space still sends Xbox X (combat roll / jump).
    let aim_space = eval_pad(
        &b,
        |vk| vk == 2 || vk == 0x20,
        &[ks(0x20)],
        Seat::None,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(aim_space.buttons & X, X);

    // Walking without aiming (X alone): X still sends Xbox X normally.
    let walk_x = eval_pad(
        &b,
        |vk| vk == b'X',
        &[ks(b'X')],
        Seat::None,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(walk_x.buttons & X, X);

    // When NativeActions = 0, aiming + X keeps Xbox X untouched.
    let off = parse("NativeActions = 0\nWheelWeaponSwitch = 0\nLT = Mouse2\nX = Space, X\n")
        .expect("native actions off parses");
    assert!(!off.native_actions.enabled);
    assert!(!off.native_actions.wheel_weapon_switch);
    let off_aim_x = eval_pad(
        &off,
        |vk| vk == 2 || vk == b'X',
        &[ks(b'X')],
        Seat::None,
        false,
        false,
        UiMode::None,
        PadState::default(),
        0,
        [0.0; 2],
        GameplayControls::default(),
    );
    assert_eq!(off_aim_x.buttons & X, X);
}
