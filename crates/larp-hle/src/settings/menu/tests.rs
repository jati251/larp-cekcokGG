use super::*;

fn open_menu() -> State {
    State {
        path: Default::default(),
        file: file::File::parse(""),
        opts: Vec::new(),
        menu: Menu { open: true, ..Menu::default() },
        manager: None,
        live: false,
        applied: false,
    }
}

fn menu_with_options() -> State {
    let mut s = open_menu();
    s.opts = crate::settings::options(&s.path, &s.file);
    s
}

#[test]
fn automatic_pad_layout_is_one_switch_outside_the_action_list() {
    let rows = control_rows(&menu_with_options());
    assert_eq!(rows.iter().filter(|r| matches!(r, ControlRow::AutoPadLayout)).count(), 1);
    assert_eq!(control_choice_count(ControlRow::AutoPadLayout), 2);
    assert_eq!(control_choice_text(ControlRow::AutoPadLayout, 0), "off");
    assert_eq!(control_choice_text(ControlRow::AutoPadLayout, 1), "on");
    assert!(!mnk::CONTROLS.iter().any(|m| m.key == "AutoPadLayout"));
}

#[test]
fn close_returns_gameplay_at_the_deadline_and_tracks_only_the_original_press() {
    for (action, keys) in [(TOGGLE, &[0x79][..]), (BACK, &[0x1b][..]), (PAD_BACK, &[][..])] {
        let mut s = open_menu();
        // Controls accepts Back without a settings file or picture rows.
        s.menu.page = CONTROLS_PAGE;
        assert!(poll(&mut s, action, true, keys));
        assert!(!s.menu.open);
        assert!(poll(&mut s, action, true, keys));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        let mut moving = keys.to_vec();
        moving.push(b'W');
        assert!(!poll(&mut s, action | UP, true, &moving));
        assert_eq!(s.menu.swallow.as_ref().unwrap().sources, action);
        assert!(!poll(&mut s, UP, true, b"W"));
        assert!(s.menu.swallow.is_none());
        assert!(!poll(&mut s, 0, false, &[]));
        assert!(!poll(&mut s, BACK, true, &[0x1b]));
    }
}

#[test]
fn closing_back_follows_only_continuous_visible_connections() {
    use crate::modules::gameinput::back_sample;
    let sample = |reports: &[(u64, bool)]| back_sample(true, Some((1, true)), true, reports);
    let hid = sample(&[(8, true)]);
    let replaced = sample(&[(7, true), (8, false)]);
    let disconnected = sample(&[(7, true)]);
    let overlap = back_sample(false, Some((1, true)), false, &[(8, true)]);
    let host = back_sample(false, Some((1, true)), false, &[]);
    let script = back_sample(false, None, true, &[]);
    let script_on_idle_pad = back_sample(false, Some((1, false)), true, &[]);
    assert_eq!(script_on_idle_pad.held, SCRIPT_BACK);
    let both = back_sample(false, Some((1, true)), true, &[]);
    assert_eq!(hid.held, PAD_BACK << 4);
    assert_eq!(sample(&[(7, false), (8, true)]).held, 0);
    assert_eq!(both.held, PAD_BACK | SCRIPT_BACK);
    assert_eq!(overlap.held, PAD_BACK | (PAD_BACK << 4));
    let read = |s: &mut State, b: BackPads| poll_with_pad_ids(s, b.held, b.held != 0, &[], b.ids);
    for (first, next, last, taken) in [
        (hid, hid, hid, true),
        (hid, replaced, replaced, false),
        (hid, replaced, hid, false),
        (hid, disconnected, disconnected, false),
        (overlap, host, host, true),
        (overlap, hid, hid, true),
        (host, both, script, false),
        (script, both, host, false),
        (script_on_idle_pad, both, host, false),
        (both, script, script, true),
        (host, host, back_sample(false, Some((2, true)), false, &[]), false),
        (both, hid, hid, false),
    ] {
        let mut s = open_menu();
        s.menu.page = CONTROLS_PAGE;
        assert!(read(&mut s, first));
        assert!(!s.menu.open);
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now() + Duration::from_secs(3600);
        assert!(read(&mut s, next));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!read(&mut s, last));
        assert_eq!(s.menu.swallow.is_some(), taken, "{first:?} -> {next:?} -> {last:?}");
    }
}

fn poll_back(s: &mut State, sources: u32) -> bool {
    let keys: &[u8] = if sources & BACK != 0 { &[0x1b] } else { &[] };
    poll(s, sources, sources != 0, keys)
}

#[test]
fn back_handoff_without_a_neutral_poll_keeps_only_the_grace_period() {
    for (first, second) in [(BACK, PAD_BACK), (PAD_BACK, BACK), (PAD_BACK, PAD_BACK << 1)] {
        let mut s = open_menu();
        s.menu.page = CONTROLS_PAGE;
        assert!(poll_back(&mut s, first));
        assert!(!s.menu.open);
        assert!(poll_back(&mut s, second));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll_back(&mut s, second));
        assert!(s.menu.swallow.is_none());
    }
}

#[test]
fn back_handoff_during_overlap_waits_only_for_continuous_closing_presses() {
    for (first, second) in [(BACK, PAD_BACK), (PAD_BACK, BACK), (PAD_BACK << 4, PAD_BACK << 1)] {
        let mut s = open_menu();
        s.menu.page = CONTROLS_PAGE;
        assert!(poll_back(&mut s, first));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll_back(&mut s, first | second));
        assert_eq!(s.menu.swallow.as_ref().unwrap().sources, first);
        assert!(!poll_back(&mut s, second));
        assert!(s.menu.swallow.is_none());

        // Both closed together. Once released, the first button cannot
        // take over again when the second is finally released.
        let mut s = open_menu();
        s.menu.page = CONTROLS_PAGE;
        assert!(poll_back(&mut s, first | second));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll_back(&mut s, second));
        assert!(!poll_back(&mut s, first | second));
        assert_eq!(s.menu.swallow.as_ref().unwrap().sources, second);
        assert!(!poll_back(&mut s, first));
        assert!(s.menu.swallow.is_none());
    }
}

#[test]
fn back_handoff_does_not_turn_edit_cancel_into_a_second_navigation_press() {
    let mut s = open_menu();
    // Redraw an in-memory settings row without loading live bindings.
    s.opts = crate::settings::options(&s.path, &s.file);
    s.opts.retain(|o| o.def.key == "reflection_quality");
    s.menu.page = UNTESTED_PAGE;
    s.menu.edit = Some(0);
    assert!(poll_back(&mut s, PAD_BACK));
    assert!(s.menu.open && s.menu.edit.is_none());
    let mut ids = [0; BACK_PADS];
    ids[0] = 7;
    assert!(poll_with_pad_ids(&mut s, PAD_BACK, true, &[], ids));
    assert!(s.menu.open);
    assert!(poll_back(&mut s, PAD_BACK | BACK));
    assert!(poll_back(&mut s, BACK));
    assert!(s.menu.open);
    assert!(poll_back(&mut s, 0));
    assert!(poll_back(&mut s, BACK));
    assert!(!s.menu.open);
}

#[test]
fn a_neutral_poll_releases_immediately_but_drift_and_unrelated_holds_are_bounded() {
    let mut s = open_menu();
    assert!(poll(&mut s, TOGGLE, true, &[0x79]));
    assert!(!poll(&mut s, 0, false, &[]));
    assert!(!poll(&mut s, 0, true, b"W"));

    // A trigger or mild drift contributes only to "anything". Larger
    // left-stick drift also contributes a menu direction.
    for (held, keys) in [(0, &[][..]), (UP, &[][..]), (0, &b"W"[..]), (BACK, &[0x1b][..])] {
        let mut s = open_menu();
        assert!(poll(&mut s, TOGGLE | held, true, &[0x79]));
        assert!(poll(&mut s, held, true, keys));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll(&mut s, held, true, keys));
        assert!(s.menu.swallow.is_none());
        assert!(!poll(&mut s, held, true, keys));
    }
}

#[test]
fn reopening_cancels_the_previous_hold_and_a_new_back_press_is_not_the_old_one() {
    let mut s = open_menu();
    assert!(poll(&mut s, TOGGLE, true, &[0x79]));
    assert!(poll(&mut s, 0, true, &[]));
    assert!(poll(&mut s, TOGGLE, true, &[0x79]));
    assert!(s.menu.open && s.menu.swallow.is_none());
    assert!(poll(&mut s, 0, false, &[]));
    s.menu.page = CONTROLS_PAGE;
    assert!(poll(&mut s, PAD_BACK, true, &[]));
    assert!(poll(&mut s, 0, true, &[]));
    s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
    assert!(!poll(&mut s, PAD_BACK, true, &[]));
}

#[test]
fn escape_cancels_even_when_confirm_releases_in_the_same_poll() {
    for confirm in [0, CONFIRM] {
        let mut s = open_menu();
        s.menu.rebind = Some(Rebind { control_idx: 0, wait_release: true, ignored: Vec::new() });
        assert!(poll(&mut s, CONFIRM, true, &[0x0d]));
        assert!(poll(&mut s, confirm | BACK, true, &[0x1b]));
        assert!(s.menu.open && s.menu.rebind.is_none());
        assert_eq!(s.menu.note.as_deref(), Some("Rebind cancelled."));
        assert!(poll(&mut s, BACK, true, &[0x1b, b'K']));
        assert!(s.menu.open && s.menu.rebind.is_none());
    }
}

#[test]
fn escape_beats_a_fresh_key_and_click_on_release_or_during_rebind() {
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN;

    // The bindings store and mouse queue are process-wide. An empty file
    // loads built-in defaults. Block the atomic writer even on regression.
    const CHILD: &str = "LARP_TEST_REBIND_ESCAPE";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = std::env::temp_dir().join(format!("larp-rebind-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("bindings.ini");
        std::fs::File::create_new(&path).unwrap();
        let blocker = path.with_extension("ini.new");
        std::fs::create_dir(&blocker).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, &root)
            .env("LARP_MNK", "1")
            .env("LARP_MNK_BINDINGS", &path)
            .env("LARP_DATA_DIR", &path)
            .output();
        std::fs::remove_dir(blocker).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
        let output = output.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let root = std::path::PathBuf::from(root);
    let path = root.join("bindings.ini");
    assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    assert_eq!(std::env::var_os("LARP_MNK_BINDINGS").as_deref(), Some(path.as_os_str()));
    assert!(path.is_file() && path.with_extension("ini.new").is_dir());
    assert_eq!(mnk::bindings_path(), Some(path));

    for (capturing, click) in [(false, false), (true, false), (true, true)] {
        let mut s = open_menu();
        s.menu.page = CONTROLS_PAGE;
        s.menu.cursor[CONTROLS_PAGE] = control_rows(&s)
            .iter()
            .position(|r| matches!(r, ControlRow::Bind(0)))
            .unwrap();
        assert!(poll(&mut s, CONFIRM, true, &[0x0d, b'W']));
        assert!(s.menu.rebind.as_ref().unwrap().wait_release);
        if capturing {
            assert!(poll(&mut s, 0, true, b"W"));
            assert!(!s.menu.rebind.as_ref().unwrap().wait_release);
        }
        if click {
            assert_eq!(mnk::window_message(std::ptr::null_mut(), WM_LBUTTONDOWN, 0, 0), Some(0));
        }
        // K precedes Escape so ordinary first-key selection would try to save.
        assert!(poll(&mut s, BACK, true, &[b'W', b'K', 0x1b]));
        assert!(s.menu.open && s.menu.rebind.is_none());
        // A save attempt, including a failed one, reports a different note.
        assert_eq!(s.menu.note.as_deref(), Some("Rebind cancelled."));
        assert_eq!(mnk::take_rebind_mouse_vk(), None);
        assert!(poll(&mut s, BACK, true, &[b'W', b'K', 0x1b]));
        assert!(s.menu.open);

        // Start another edit without releasing W or K. Neither key nor
        // the cancelled click may complete it, even after both keys lift.
        assert!(poll(&mut s, CONFIRM, true, &[0x0d, b'W', b'K']));
        assert!(poll(&mut s, 0, true, b"WK"));
        assert!(poll(&mut s, 0, true, b"WK"));
        assert!(poll(&mut s, 0, false, &[]));
        let rb = s.menu.rebind.as_mut().unwrap();
        assert!(!rb.wait_release);
        assert_eq!(rb.next_key(b"K"), Some(b'K'));
        assert!(poll(&mut s, BACK, true, &[0x1b]));
        assert_eq!(s.menu.note.as_deref(), Some("Rebind cancelled."));
    }
}

#[test]
fn rebind_ignores_preexisting_keys_and_f10_can_always_close() {
    let mut s = open_menu();
    s.menu.rebind = Some(Rebind { control_idx: 0, wait_release: true, ignored: Vec::new() });
    assert!(poll(&mut s, CONFIRM, true, &[0x0d, b'W']));
    assert!(poll(&mut s, 0, true, b"W"));
    let rb = s.menu.rebind.as_mut().unwrap();
    assert!(!rb.wait_release);
    assert_eq!(rb.next_key(b"W"), None);
    assert_eq!(rb.next_key(&[b'W', 0x10, b'K']), Some(b'K'));
    assert_eq!(rb.next_key(&[]), None);
    assert_eq!(rb.next_key(b"W"), Some(b'W'));
    // Escape cancels the rebind. A held Escape must not close the menu too.
    assert!(poll(&mut s, BACK, true, &[0x1b]));
    assert!(s.menu.open && s.menu.rebind.is_none());
    assert!(poll(&mut s, BACK, true, &[0x1b]));
    assert!(s.menu.open);
    assert!(poll(&mut s, BACK | TOGGLE, true, &[0x1b, 0x79]));
    assert!(!s.menu.open);
    for wait_release in [false, true] {
        let mut s = open_menu();
        s.menu.rebind = Some(Rebind { control_idx: 0, wait_release, ignored: Vec::new() });
        assert!(poll(&mut s, CONFIRM | TOGGLE, true, &[0x0d, 0x79]));
        assert!(!s.menu.open && s.menu.rebind.is_none());
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll(&mut s, TOGGLE, true, &[0x79]));
        assert_eq!(s.menu.swallow.as_ref().unwrap().sources, TOGGLE);
        assert!(!poll(&mut s, CONFIRM, true, &[0x0d]));
    }
}

#[test]
fn reflection_quality_waits_for_restart_in_both_directions() {
    use crate::settings::{BLOCK_SIZE, applying, load};
    use std::sync::atomic::Ordering;

    // load and applying touch process-wide settings shared with other tests.
    const CHILD: &str = "LARP_TEST_REFLECTION_RESTART";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let root = std::env::temp_dir().join(format!("larp-reflections-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("settings.ini");
    std::fs::write(&path, "[untested]\nreflection_quality = default\n").unwrap();
    let apply = |title: i32| {
        let mut block = [0u8; BLOCK_SIZE];
        block[0x4c4..0x4c8].copy_from_slice(&title.to_le_bytes());
        // SAFETY: this test owns a complete, writable settings block.
        unsafe { applying(block.as_mut_ptr()) };
        i32::from_le_bytes(block[0x4c4..0x4c8].try_into().unwrap())
    };
    load(path.clone());
    assert_eq!(apply(0), 0);
    for (actions, saved, title, current, next) in [
        (&[LEFT][..], "ultra", 0, 0, 3),
        (&[RIGHT, RIGHT][..], "low", 1, 3, 0),
        (&[LEFT][..], "default", 1, 0, 1),
    ] {
        {
            let mut guard = state();
            let s = guard.as_mut().unwrap();
            s.live = true;
            s.menu.page = UNTESTED_PAGE;
            let rows = on_page(s, UNTESTED_PAGE);
            let row = rows.iter()
                .position(|&i| s.opts[i].def.key == "reflection_quality")
                .unwrap();
            s.menu.cursor[UNTESTED_PAGE] = row;
            act_on(s, CONFIRM);
            for &action in actions {
                act_on(s, action);
            }
            act_on(s, CONFIRM);
            let opt = &s.opts[rows[row]];
            assert_eq!(when_text(opt.when(s.live)).0, "next start");
            assert_ne!(opt.wanted, opt.running);
            assert_eq!(opt.queued, None);
            assert!(!QUEUED.load(Ordering::Acquire));
        }
        assert_eq!(apply(title), current);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("[untested]\nreflection_quality = {saved}\n")
        );
        load(path.clone());
        assert_eq!(apply(1), next);
    }

    let mut guard = state();
    let s = guard.as_mut().unwrap();
    s.live = true;
    for (key, when) in [("mirror_quality", When::Reset), ("particle_quality", When::Now)] {
        let i = s.opts.iter().position(|o| o.def.key == key).unwrap();
        assert_eq!(s.opts[i].when(s.live), when);
        change(s, i, Some(1));
        assert_eq!(s.opts[i].queued, Some(Some(1)));
        assert!(QUEUED.swap(false, Ordering::AcqRel));
    }
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn rain_fix_changes_live_and_reset_restores_the_launcher_default() {
    let mut s = open_menu();
    s.path = std::env::temp_dir().join(format!("larp-rain-menu-{}.ini", std::process::id()));
    let contents = "[picture]\nrain_fix = default\n; keep\n";
    std::fs::write(&s.path, contents).unwrap();
    s.file = file::File::parse(contents);
    s.opts = crate::settings::options(&s.path, &s.file);
    let i = s.opts.iter().position(|o| o.def.target == Target::RainFix).unwrap();
    assert!(on_page(&s, HDR_FX_PAGE).contains(&i));
    assert_eq!(s.opts[i].when(false), When::Now);
    assert_eq!(s.opts[i].written(), None);
    for (pick, expected) in [(Some(1), Some(true)), (Some(0), Some(false)), (None, None)] {
        change(&mut s, i, pick);
        assert_eq!(crate::settings::rain_fix(), expected);
        let saved = std::fs::read_to_string(&s.path).unwrap();
        assert!(saved.contains("; keep"));
        let reread = crate::settings::options(&s.path, &file::File::parse(&saved));
        assert_eq!(reread[i].running, pick);
    }
    std::fs::remove_file(s.path).unwrap();
}

#[test]
fn upscaler_mode_default_fits_and_resets_without_baking_in_the_profile() {
    use crate::console::{self, Console};
    // The profile and frame-reset hooks are process-wide.
    const CHILD: &str = "LARP_TEST_F10_UPSCALER";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed;"), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        return;
    }
    let mut s = open_menu();
    s.path = std::env::temp_dir().join(format!("larp-upscaler-menu-{}.ini", std::process::id()));
    let contents = "[picture]\nupscaler = off\nupscaler_mode = performance\n";
    std::fs::write(&s.path, contents).unwrap();
    s.file = file::File::parse(contents);
    s.opts = crate::settings::options(&s.path, &s.file);
    let i = s.opts.iter().position(|o| o.def.target == Target::UpscalerScale).unwrap();
    s.opts[i].env = None;
    let def = s.opts[i].def;
    assert!(on_page(&s, PICTURE_PAGE).contains(&i));
    assert!(wrap(def.about, (COLUMNS - 2) as usize).len() <= ABOUT_ROWS);
    assert!(def.label.chars().count() < usize::from(VALUE_AT - LABEL_AT));
    for (profile, label) in [
        (Console::SeriesX, "default (performance)"),
        (Console::SeriesS, "default (quality)"),
        (Console::SeriesX, "default (performance)"),
    ] {
        console::set(profile);
        assert_eq!(s.opts[i].text(None), label);
        assert!(format!("< {label} >").len() < usize::from(WHEN_AT - VALUE_AT));
        assert_eq!(s.opts[i].text(s.opts[i].wanted), "performance");
    }
    console::set(Console::SeriesS);
    let mut request = 0_u8;
    larp_gpu::dlss::reset_hooked(&raw mut request as usize);
    larp_gpu::dlss::render_thread_hooked();
    assert_eq!(s.opts[i].when(s.live), When::Reset);
    let performance = s.opts[i].wanted;
    for choice in [None, performance, None] {
        change(&mut s, i, choice);
        assert_eq!(s.opts[i].running, choice);
        assert_eq!(s.opts[i].text(choice), if choice.is_some() { "performance" } else { "default (quality)" });
        let saved = std::fs::read_to_string(&s.path).unwrap();
        assert!(saved.contains("upscaler = off"));
        assert_eq!(crate::settings::options(&s.path, &file::File::parse(&saved))[i].running, choice);
    }
    std::fs::remove_file(s.path).unwrap();
}

#[test]
fn neural_rendering_round_trips_launcher_and_f10_choices() {
    use crate::settings::options;
    use larp_gpu::dlss::nr;

    let mut s = open_menu();
    s.path = std::env::temp_dir().join(format!("larp-nr-menu-{}.ini", std::process::id()));
    let launcher = "[picture]\nneural_rendering = off\nneural_rendering_scale = 75%\n; keep\n";
    std::fs::write(&s.path, launcher).unwrap();
    s.file = file::File::parse(launcher);
    s.opts = options(&s.path, &s.file);
    let find = |target| s.opts.iter().position(|o| o.def.target == target).unwrap();
    let on = find(Target::NeuralRendering);
    let scale = find(Target::NeuralRenderingScale);
    for index in [on, scale] {
        let opt = &s.opts[index];
        assert!(on_page(&s, PICTURE_PAGE).contains(&index));
        assert!(wrap(opt.def.about, (COLUMNS - 2) as usize).len() <= ABOUT_ROWS);
        assert!(opt.def.label.chars().count() < usize::from(VALUE_AT - LABEL_AT));
        assert_eq!(opt.when(false), When::Now);
        crate::settings::ours(opt.def.target, opt.written());
    }
    assert!(!nr::asked());
    assert_eq!(nr::scale(), 0.75);
    change(&mut s, on, Some(1));
    change(&mut s, scale, Some(2));
    assert!(nr::asked());
    assert_eq!(nr::scale(), 0.5);
    assert!(nr::status().chars().count() <= usize::from(COLUMNS - 2));
    let saved = std::fs::read_to_string(&s.path).unwrap();
    assert!(saved.contains("; keep"));
    let reread = options(&s.path, &file::File::parse(&saved));
    assert_eq!(reread[on].written(), Some(1.0));
    assert_eq!(reread[scale].written(), Some(0.5));
    change(&mut s, on, None);
    change(&mut s, scale, None);
    assert!(!nr::asked());
    assert_eq!(nr::scale(), 1.0);
    std::fs::remove_file(s.path).unwrap();
}

/// The screen effects' help texts carry their warnings: each is shown whole in the
/// panel's rows for it, and each label fits before the value's column.
#[test]
fn the_screen_effects_help_fits_the_panel() {
    for key in ["depth_of_field", "vignette", "aim_vignette", "dark_edges", "heat_haze"] {
        let def = larp_game::settings::SETTINGS.iter().find(|s| s.key == key).expect(key);
        let about = wrap(def.about, (COLUMNS - 2) as usize);
        assert!(about.len() <= ABOUT_ROWS, "{key}: {about:?}");
        assert!(def.about.starts_with("Experimental"), "{key}");
        assert!(def.label.chars().count() < usize::from(VALUE_AT - LABEL_AT), "{key}");
    }
}

#[test]
fn picture_and_hdr_fx_partition_the_visible_picture_settings() {
    let s = menu_with_options();
    let keys = |page| {
        on_page(&s, page).into_iter().map(|i| s.opts[i].def.key).collect::<Vec<_>>()
    };
    let visible = |page| {
        larp_game::settings::SETTINGS.iter()
            .filter(|def| def.page == page && !def.at_launch() && !def.ini_only())
            .map(|def| def.key)
            .collect::<Vec<_>>()
    };
    let picture = keys(PICTURE_PAGE);
    let fx = keys(HDR_FX_PAGE);
    let controls = keys(CONTROLS_PAGE);
    let mut actual = [picture.as_slice(), fx.as_slice(), controls.as_slice()].concat();
    let mut expected = visible(Page::Picture);
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected);
    assert!(actual.windows(2).all(|pair| pair[0] != pair[1]));
    assert_eq!(keys(UNTESTED_PAGE), visible(Page::Untested));
    assert_eq!(
        controls,
        ["left_stick_sensitivity", "left_stick_curve", "right_stick_sensitivity", "right_stick_curve"]
    );
    assert!(picture.starts_with(&["display_mode", "frame_rate", "upscaler", "upscaler_mode"]));
    assert!(!picture.iter().any(|key| key.starts_with("hdr")));
    for key in ["ray_reconstruction", "frame_generation", "reflex"] {
        assert!(picture[..VISIBLE].contains(&key), "{key}");
    }
    assert!(fx.starts_with(&[
        "hdr", "hdr_peak_brightness", "hdr_black_level", "hdr_brightness", "hdr_paper_white",
    ]));
    for key in [
        "gamma", "first_person", "first_person_fov", "depth_of_field", "vignette",
        "aim_vignette", "dark_edges", "heat_haze", "motion_blur", "motion_blur_limit",
        "motion_blur_scale", "scaling_mode", "taa", "sync_interval", "rain_fix",
        "panel_scale", "perf_alerts",
    ] {
        assert!(fx.contains(&key), "{key}");
    }
    assert_eq!(picture_page("future_picture_option"), PICTURE_PAGE);
}

#[test]
fn title_tabs_fit_with_room_between_spans_on_every_page() {
    for page in 0..PAGE_NAMES.len() {
        let title = title_bar(page);
        assert_eq!(title.spans.len(), PAGE_NAMES.len() + 2);
        assert_eq!(title.spans[0].text, "cekcokGG");
        assert_eq!(title.spans[1].text, "SETTINGS");
        let mut end = 0;
        for span in &title.spans {
            assert!(span.column > end, "{span:?}");
            end = span.column + span.text.chars().count() as u16;
            assert!(end < COLUMNS, "{span:?}");
        }
        for (i, name) in PAGE_NAMES.iter().enumerate() {
            let tab = &title.spans[i + 2];
            if i == page {
                assert_eq!(tab.text, format!("[{name}]"));
            } else {
                assert_eq!(tab.text.trim(), *name);
                assert_eq!(tab.tone, Tone::Dim);
            }
        }
    }
}

#[test]
fn page_keys_and_arrows_wrap_and_preserve_scroll_positions() {
    let mut s = menu_with_options();
    assert_eq!(s.menu.page, 0);
    for page in 0..4 {
        assert_eq!(s.menu.page, page);
        assert_eq!((s.menu.cursor[page], s.menu.top[page]), (0, 0));
        act_on(&mut s, UP);
        assert!(s.menu.top[page] > 0);
        act_on(&mut s, NEXT_PAGE);
    }
    assert_eq!(s.menu.page, 0);
    let positions = (s.menu.cursor, s.menu.top);
    for (action, order) in [
        (PREV_PAGE, [3, 2, 1, 0]),
        (RIGHT, [1, 2, 3, 0]),
        (LEFT, [3, 2, 1, 0]),
    ] {
        for page in order {
            act_on(&mut s, action);
            assert_eq!(s.menu.page, page);
            assert_eq!((s.menu.cursor, s.menu.top), positions);
        }
    }
}

#[test]
fn fov_slider_activates_only_on_hdr_fx_while_its_row_is_visible() {
    let mut s = menu_with_options();
    show(&mut s);
    assert!(s.menu.slider.is_none());
    act_on(&mut s, NEXT_PAGE);
    show(&mut s);
    assert_eq!(s.menu.page, HDR_FX_PAGE);
    assert!(s.menu.slider.is_some());
    let row = on_page(&s, HDR_FX_PAGE)
        .iter()
        .position(|&i| s.opts[i].def.target == Target::FirstPersonFov)
        .unwrap();
    act_on(&mut s, UP);
    show(&mut s);
    assert!(s.menu.top[HDR_FX_PAGE] > row);
    assert!(s.menu.slider.is_none());
    act_on(&mut s, DOWN);
    for _ in 0..row {
        act_on(&mut s, DOWN);
    }
    act_on(&mut s, CONFIRM);
    show(&mut s);
    assert!(s.menu.slider.is_some() && s.menu.edit.is_some());
    act_on(&mut s, CONFIRM);
    act_on(&mut s, NEXT_PAGE);
    show(&mut s);
    assert!(s.menu.slider.is_none());
    act_on(&mut s, PREV_PAGE);
    show(&mut s);
    assert_eq!(s.menu.cursor[HDR_FX_PAGE], row);
    assert!(s.menu.slider.is_some());
    overlay::hide();
}

#[test]
fn the_limiter_row_fits_and_follows_the_advisor() {
    let r = limiter_row();
    assert_eq!(r.band, Band::Plain);
    assert_eq!(r.spans[0].text, "Limiter:");
    assert!(1 + r.spans[0].text.len() < usize::from(LIMITER_AT));
    assert_eq!(r.spans[1].column, LIMITER_AT);
    assert!(usize::from(LIMITER_AT) + advisor::SUMMARY_MOST <= usize::from(COLUMNS));
    assert!(r.spans[1].text.chars().count() <= advisor::SUMMARY_MOST);
    let mut s = open_menu();
    s.menu.limiter_seen = u64::MAX;
    show(&mut s);
    assert_ne!(s.menu.limiter_seen, u64::MAX);
    s.menu.page = CONTROLS_PAGE;
    s.menu.limiter_seen = u64::MAX;
    show(&mut s);
    assert_ne!(s.menu.limiter_seen, u64::MAX);
    overlay::hide();
}
