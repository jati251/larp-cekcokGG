use super::*;

#[test]
fn upscaler_mode_keeps_auto_distinct_from_every_explicit_choice() {
    let read = |text: &str| {
        let mut opts = options(Path::new("settings.ini"), &file::File::parse(text));
        let opt = opts.iter_mut().find(|o| o.def.target == Target::UpscalerScale).unwrap();
        opt.env = None;
        opt.written()
    };
    assert_eq!(read(""), None);
    assert_eq!(read(&file::default_text()), None);
    for reset in ["default", "Auto"] {
        assert_eq!(read(&format!("upscaler_mode = performance\nupscaler_mode = {reset}\n")), None);
    }
    let def = SETTINGS.iter().find(|d| d.target == Target::UpscalerScale).unwrap();
    for choice in def.choices {
        for value in [choice.text.to_string(), choice.value.to_string()] {
            assert_eq!(read(&format!("upscaler_mode = {value}\n")), Some(choice.value));
        }
    }
    let mut opts = options(Path::new("settings.ini"), &file::File::parse("upscaler = off\nupscaler_mode = quality"));
    let up = opts.iter_mut().find(|o| o.def.target == Target::Upscaler).unwrap();
    up.env = None;
    assert_eq!(up.written(), Some(f64::from(larp_gpu::dlss::OWN)));
    let mode = opts.iter_mut().find(|o| o.def.target == Target::UpscalerScale).unwrap();
    mode.env = Some(("0.5".into(), 0.5));
    assert_eq!(mode.written(), Some(0.5));
}

#[test]
fn hdr_refresh_waits_for_transient_hdr_off() {
    assert_eq!(hdr_startup(false, false), HdrStartup::Unavailable);
    assert_eq!(hdr_startup(true, false), HdrStartup::Wait);
    assert_eq!(hdr_startup(true, true), HdrStartup::Ready);
}

#[test]
fn hdr_refresh_is_enabled_unless_explicitly_disabled() {
    for value in ["0", " off ", "FaLsE", "NO"] {
        assert!(!parse_hdr_refresh(value), "{value:?}");
    }
    for value in ["", "1", "on", "true", "yes", "invalid"] {
        assert!(parse_hdr_refresh(value), "{value:?}");
    }
}

#[test]
fn hdr_refresh_does_not_replace_the_title_default() {
    for step in [STEP_GIVEN, STEP_BACK] {
        assert_eq!(hdr_title_level(51.0, step, 50), 50.0);
        assert_eq!(hdr_title_level(99.0, step, 100), 100.0);
        assert_eq!(hdr_title_level(55.0, step, 50), 55.0);
    }
    assert_eq!(hdr_title_level(51.0, STEP_DONE, 50), 51.0);
}

#[test]
fn hdr_refresh_preserves_changes_and_recovers_when_apply_is_missing() {
    assert_eq!(keep_hdr_step(50, 50), Some(51));
    assert_eq!(keep_hdr_step(51, 50), Some(51));
    assert_eq!(keep_hdr_step(55, 50), None);
    assert_eq!(keep_hdr_step(100, 100), Some(99));

    assert_eq!(
        pending_hdr_step(STEP_GIVEN, 50, 50),
        PendingHdrStep::NotApplied(50)
    );
    assert_eq!(
        pending_hdr_step(STEP_GIVEN, 51, 50),
        PendingHdrStep::Applied
    );
    assert_eq!(
        pending_hdr_step(STEP_GIVEN, 55, 50),
        PendingHdrStep::Changed(55)
    );
    assert_eq!(
        pending_hdr_step(STEP_BACK, 51, 50),
        PendingHdrStep::Restore(50)
    );
    assert_eq!(
        pending_hdr_step(STEP_BACK, 55, 50),
        PendingHdrStep::Changed(55)
    );
    assert_eq!(
        pending_hdr_step(STEP_BACK, 99, 100),
        PendingHdrStep::Restore(100)
    );
}

#[test]
fn frame_rate_uses_the_effective_setting_and_keeps_the_title_default_separate() {
    let file = file::File::parse("[picture]\nframe_rate = 30\nframe_rate = 40\nframe_rate = 45\n");
    let mut opts = options(Path::new("settings.ini"), &file);
    let rate = opts.iter_mut().find(|o| o.def.key == "frame_rate").unwrap();
    rate.env = None;
    assert_eq!(rate.written(), Some(40.0));
    rate.env = Some(("60".to_owned(), 60.0));
    assert_eq!(rate.written(), Some(60.0));
    rate.env = Some(("40".to_owned(), 40.0));
    rate.running = parse(rate.def, "30").unwrap();
    assert_eq!(rate.written(), Some(40.0));
    rate.env = None;
    rate.title = Some(40.0);
    rate.running = parse(rate.def, "default").unwrap();
    assert_eq!(rate.written(), None);
    assert_eq!(rate.title, Some(40.0));
}

#[test]
fn offline_screen_effects_use_the_runtime_file_and_override_precedence() {
    let file = file::File::parse(
        "[picture]\nvignette = on\nvignette = OFF\nvignette = typo\nheat_haze = off\nheat_haze = default\n",
    );
    let mut opts = options(Path::new("settings.ini"), &file);
    let vignette = opts.iter_mut().find(|o| o.def.key == "vignette").unwrap();
    vignette.env = None;
    assert_eq!(vignette.written(), Some(0.0));
    vignette.env = Some(("on".to_owned(), 1.0));
    assert_eq!(vignette.written(), Some(1.0));
    let haze = opts.iter_mut().find(|o| o.def.key == "heat_haze").unwrap();
    haze.env = None;
    assert_eq!(haze.written(), None);
}

#[test]
fn frame_warp_and_its_reach_are_live_picture_options() {
    let picture: Vec<_> = SETTINGS
        .iter()
        .filter(|s| s.page == larp_game::settings::Page::Picture && !s.at_launch() && !s.ini_only())
        .map(|s| s.key)
        .collect();
    assert!(picture.contains(&"frame_warp") && picture.contains(&"frame_warp_reach"));
    let text = file::default_text();
    assert!(text.contains("frame_warp = default\n") && text.contains("frame_warp_reach = default\n"));
    let warp = SETTINGS.iter().find(|d| d.target == Target::FrameWarp).unwrap();
    assert_eq!(warp.when, When::Now);
    assert_eq!(parse(warp, "on"), Some(Some(1)));
    let reach = SETTINGS.iter().find(|d| d.target == Target::FrameWarpReach).unwrap();
    assert_eq!(reach.when, When::Now);
    assert_eq!(parse(reach, "default"), Some(None));
    assert_eq!(parse(reach, "1.9"), Some(Some(2)));
    assert_eq!(parse(reach, "2.50"), Some(Some(3)));
    assert_eq!(parse(reach, "2.2"), None);
    let file = file::File::parse("[picture]\nframe_warp_reach = 3.0\n");
    let mut opts = options(Path::new("settings.ini"), &file);
    let opt = opts.iter_mut().find(|o| o.def.target == Target::FrameWarpReach).unwrap();
    opt.env = None;
    assert_eq!(opt.written(), Some(3.0));
}

#[test]
fn panel_scale_env_takes_a_percent_or_a_factor_within_bounds() {
    let def = SETTINGS.iter().find(|d| d.target == Target::PanelScale).unwrap();
    assert_eq!(parse(def, "50%"), None);
    assert_eq!(parse(def, "default"), Some(None));
    assert!(file::default_text().contains("panel_scale = default\n"));
    for (text, factor) in [
        ("120", 1.2), ("120%", 1.2), ("1.2", 1.2), (" 75 % ", 0.75),
        ("0.75", 0.75), ("200", 2.0), ("2", 2.0), ("200%", 2.0),
    ] {
        assert_eq!(parse_panel_scale_env(text), Some(factor), "{text}");
    }
    for text in ["50", "74.99%", "200.01", "0.5", "3", "1.2%", "big", "", "NaN", "inf"] {
        assert_eq!(parse_panel_scale_env(text), None, "{text}");
    }
}

#[test]
fn panel_scale_menu_saves_resets_and_respects_the_environment() {
    use larp_gpu::overlay::panel_scale;
    use std::fs;

    // Isolate the menu state and environment from concurrent settings tests.
    const CHILD: &str = "LARP_TEST_PANEL_SCALE";
    let Ok(case) = std::env::var(CHILD) else {
        for value in ["50", "1.236"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
                .env(CHILD, value)
                .env("LARP_PANEL_SCALE", value)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed;"),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };

    let path = std::env::temp_dir().join(format!("larp-panel-{}.ini", std::process::id()));
    let text = "[picture]\nfirst_person_fov = 91\npanel_scale = 75%\n";
    fs::write(&path, text).unwrap();
    load(path.clone());
    let press = |action| {
        assert!(input(action, true));
        input(0, false);
    };
    press(TOGGLE);
    press(NEXT_PAGE);
    press(UP);
    press(UP); // Performance overlay size sits just above alerts on HDR & FX.
    if case == "50" {
        // An invalid override leaves the saved choice editable.
        assert_eq!(panel_scale(), 75);
        for (label, percent) in [
            ("100%", 100), ("125%", 125), ("150%", 150), ("200%", 200), ("default", 100), ("75%", 75),
        ] {
            press(CONFIRM);
            press(RIGHT);
            press(CONFIRM);
            assert_eq!(panel_scale(), percent);
            assert_eq!(fs::read_to_string(&path).unwrap(), text.replace("75%", label));
            assert!(!QUEUED.load(Ordering::Acquire));
        }
    } else {
        assert_eq!(panel_scale(), 124);
        press(CONFIRM);
        press(RIGHT);
        press(CONFIRM);
        assert_eq!(panel_scale(), 124);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
    press(TOGGLE);
    assert_eq!(first_person_fov(), Some(91.0));
    fs::remove_file(path).unwrap();
}

#[test]
fn the_advisor_knows_the_highest_frame_rate_cap_f10_offers() {
    let def = SETTINGS.iter().find(|d| d.key == "frame_rate").unwrap();
    let highest = def.choices.iter().map(|c| c.value).fold(f64::MIN, f64::max);
    assert_eq!(highest, f64::from(larp_gpu::overlay::advisor::HIGHEST_CAP));
}

#[test]
fn perf_alerts_round_trips_the_file_and_switches_live_in_f10() {
    use larp_gpu::overlay::advisor::{self, Mode};
    use std::fs;

    let def = SETTINGS.iter().find(|d| d.target == Target::PerfAlerts).unwrap();
    assert_eq!(env(def), None);
    assert_eq!(parse(def, "Always"), Some(Some(1)));
    assert_eq!(parse(def, "0"), Some(Some(2)));
    assert_eq!(parse(def, "default"), Some(None));
    assert_eq!(parse(def, "sometimes"), None);
    assert!(file::default_text().contains("perf_alerts = default\n"));

    const CHILD: &str = "LARP_TEST_PERF_ALERTS";
    if std::env::var(CHILD).is_err() {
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

    let path = std::env::temp_dir().join(format!("larp-perf-alerts-{}.ini", std::process::id()));
    let text = "[picture]\nperf_alerts = always\n; keep\n";
    fs::write(&path, text).unwrap();
    load(path.clone());
    assert_eq!(advisor::mode(), Mode::Always);
    let press = |action| {
        assert!(input(action, true));
        input(0, false);
    };
    press(TOGGLE);
    press(NEXT_PAGE);
    press(UP); // Perf Alerts is at the bottom of HDR & FX.
    for (label, mode) in [("off", Mode::Off), ("default", Mode::Auto), ("auto", Mode::Auto), ("always", Mode::Always)] {
        press(CONFIRM);
        press(RIGHT);
        press(CONFIRM);
        assert_eq!(advisor::mode(), mode, "{label}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text.replace("always", label));
        assert!(!QUEUED.load(Ordering::Acquire));
    }
    press(TOGGLE);
    fs::write(&path, "[picture]\nperf_alerts = off\n").unwrap();
    load(path.clone());
    assert_eq!(advisor::mode(), Mode::Off);
    fs::write(&path, "[picture]\n").unwrap();
    load(path.clone());
    assert_eq!(advisor::mode(), Mode::Auto);
    fs::remove_file(path).unwrap();
}

#[test]
fn hdr_paper_white_setting_reaches_the_hud_at_once() {
    let def = SETTINGS.iter().find(|d| d.target == Target::HdrPaperWhite).unwrap();
    assert!(file::default_text().contains("hdr_paper_white = default\n"));
    assert_eq!(parse(def, "190"), None);
    if std::env::var_os("LARP_HDR_PAPER_WHITE").is_some() || std::env::var_os("DARNER_HDR_PAPER_WHITE").is_some() {
        return;
    }
    for (text, nits) in [("203", 203.0), ("80", 80.0), ("default", 150.0)] {
        let pick = parse(def, text).unwrap();
        ours(def.target, pick.map(|i| def.choices[i].value));
        assert_eq!(larp_gpu::hdr::paper_white(), nits, "{text}");
    }
}

#[test]
fn first_person_fov_has_a_native_default_and_whole_degree_choices() {
    let def = SETTINGS.iter().find(|s| s.key == "first_person_fov").unwrap();
    assert_eq!(def.target, Target::FirstPersonFov);
    assert!(!def.target.in_block());
    assert_eq!(def.when, When::Now);
    assert_eq!(parse(def, "default"), Some(None));
    assert!(file::default_text().contains("first_person_fov = default\n"));
    assert_eq!(file::values(def), "default, 70 to 120");
    for (i, value) in (70..=120).enumerate() {
        assert_eq!(parse(def, &value.to_string()), Some(Some(i)));
        assert_eq!(def.choices[i].value, f64::from(value));
    }
    assert_eq!(parse(def, "90.0"), parse(def, "90"));
    for invalid in ["", "0", "69", "121", "90.5", "NaN", "inf"] {
        assert_eq!(parse(def, invalid), None);
    }
}

#[test]
fn game_default_is_a_display_label_only_for_the_upscaler() {
    for (key, expected) in [("upscaler", "Game Default (TAAU)"), ("reflex", "off")] {
        let def = SETTINGS.iter().find(|d| d.key == key).unwrap();
        let i = def.choices.iter().position(|choice| choice.text == "off").unwrap();
        let opt = Opt { def, wanted: Some(i), running: Some(i), queued: None, title: None, env: None };
        assert_eq!(opt.text(Some(i)), expected);
        assert_eq!(opt.def.choices[i].text, "off");
    }
}

#[test]
fn the_output_settles_once_and_a_fallback_holds_at_later_applies() {
    let (width_at, height_at) = SETTINGS
        .iter()
        .find_map(|d| match d.target {
            Target::OutputSize {
                width_at,
                height_at,
            } => Some((width_at, height_at)),
            _ => None,
        })
        .unwrap();
    let mut block = vec![0u8; BLOCK_SIZE];
    let b = block.as_mut_ptr();
    let size = |b: *mut u8| unsafe {
        (
            read(b, width_at, Kind::U32) as u32,
            read(b, height_at, Kind::U32) as u32,
        )
    };
    let put = |b: *mut u8, (w, h): (u32, u32)| unsafe {
        write(b, width_at, Kind::U32, f64::from(w));
        write(b, height_at, Kind::U32, f64::from(h));
    };

    // 16:10 asked for, the patches declined: 2560x1440, and still at a
    // later apply that puts the environment's 2560x1600 back.
    let mut run = RunOutput {
        size: (0, 0),
        fell_back: false,
    };
    put(b, (2560, 1600));
    unsafe { settle_output(b, (width_at, height_at), true, &mut run, || false) };
    assert_eq!(
        (run.size, run.fell_back, size(b)),
        ((2560, 1440), true, (2560, 1440))
    );
    put(b, (2560, 1600));
    unsafe {
        settle_output(b, (width_at, height_at), false, &mut run, || {
            panic!("asked once")
        })
    };
    assert_eq!((run.size, size(b)), ((2560, 1440), (2560, 1440)));

    // The patches in: 16:10 stays.
    let mut run = RunOutput {
        size: (0, 0),
        fell_back: false,
    };
    put(b, (2560, 1600));
    unsafe { settle_output(b, (width_at, height_at), true, &mut run, || true) };
    assert_eq!(
        (run.size, run.fell_back, size(b)),
        ((2560, 1600), false, (2560, 1600))
    );

    // A listed size: the patches are not asked about.
    let mut run = RunOutput {
        size: (0, 0),
        fell_back: false,
    };
    put(b, (1920, 1080));
    unsafe {
        settle_output(b, (width_at, height_at), true, &mut run, || {
            panic!("not asked")
        })
    };
    assert_eq!(
        (run.size, run.fell_back, size(b)),
        ((1920, 1080), false, (1920, 1080))
    );
}

#[test]
fn an_unlisted_size_without_the_patches_falls_back_to_the_listed_one_inside() {
    assert_eq!(listed_within(2560, 1600), (2560, 1440));
    assert_eq!(listed_within(3840, 2400), (3840, 2160));
    assert_eq!(listed_within(1920, 1200), (1920, 1080));
    assert_eq!(listed_within(1680, 1050), (1664, 936));
    assert_eq!(listed_within(1280, 800), (1280, 720));
    assert_eq!(listed_within(800, 600), (1280, 720));
}

#[test]
fn bom_is_not_part_of_a_section_or_the_first_key() {
    use larp_game::settings::Page;
    let mut file = file::File::parse("\u{feff}hdr = on\n[picture]\nb = 1\n");
    let first = file.entries().next().unwrap();
    assert_eq!((first.line, first.key, first.value), (1, "hdr", "on"));
    file.set("hdr", "off", Page::Picture);
    assert_eq!(file.text(), "\u{feff}hdr = off\n[picture]\nb = 1\n");
    let mut file = file::File::parse("\u{feff}[picture]\r\na = 1\r\n");
    file.set("b", "2", Page::Picture);
    assert_eq!(file.text(), "\u{feff}[picture]\r\na = 1\r\nb = 2\r\n");
    assert_eq!(file::File::parse("\u{feff}; comment\n").strays().count(), 0);
    assert_eq!(file::File::parse("plain = text\n").text(), "plain = text\n");
}

#[test]
fn menu_preserves_unreadable_settings_and_merges_after_recovery() {
    use std::fs;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("larp-ini-{}-{unique}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("settings.ini");
    let def = SETTINGS.iter().find(|s| s.target == Target::FirstPersonFov).unwrap();
    let mut parsed = file::File::parse("");
    for bytes in [b"\xff\xfeh\0d\0r\0".as_slice(), b"h\0d\0r\0", b"; \xe9"] {
        fs::write(&path, bytes).unwrap();
        assert!(save_choice(&path, &mut parsed, def, "85").is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    let actual = "\u{feff}[picture]\r\n; keep this\r\nhdr = on\r\nfirst_person_fov = 80\r\n";
    fs::write(&path, actual).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        assert!(save_choice(&path, &mut parsed, def, "85").is_err());
        drop(lock);
        assert_eq!(fs::read_to_string(&path).unwrap(), actual);
    }
    save_choice(&path, &mut parsed, def, "85").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), actual.replace("80", "85"));
    assert!(save(&path, Some(actual), "stale").is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), actual.replace("80", "85"));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    fs::remove_file(&path).unwrap();
    save(&path, None, actual).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), actual);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ray_reconstruction_changes_live_and_saves_from_picture_menu() {
    let def = SETTINGS.iter().find(|setting| setting.target == Target::RayReconstruction).unwrap();
    let path = std::env::temp_dir().join(format!("larp-rr-menu-{}.ini", std::process::id()));
    let contents = "[picture]\nray_reconstruction = off\n";
    let off = parse(def, "off").unwrap();
    let on = parse(def, "on").unwrap();
    *state() = Some(State {
        path: path.clone(),
        file: file::File::parse(contents),
        opts: vec![Opt { def, wanted: off, running: off, queued: None, title: None, env: None }],
        menu: menu::Menu::default(),
        manager: None,
        live: false,
        applied: false,
    });
    ours(def.target, Some(0.0));

    let press = |action| {
        assert!(input(action, true));
        input(0, false);
    };
    press(TOGGLE);
    press(CONFIRM);
    press(RIGHT);
    press(CONFIRM);
    assert!(larp_gpu::rr::asked());
    assert_eq!(state().as_ref().unwrap().opts[0].running, on);
    assert!(std::fs::read_to_string(&path).unwrap().contains("ray_reconstruction = on"));

    press(CONFIRM);
    press(LEFT);
    press(CONFIRM);
    assert!(!larp_gpu::rr::asked());
    assert_eq!(state().as_ref().unwrap().opts[0].running, off);
    assert!(std::fs::read_to_string(&path).unwrap().contains("ray_reconstruction = off"));

    press(TOGGLE);
    *state() = None;
    larp_gpu::rr::ask(None);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn neural_rendering_is_off_by_default() {
    let def = SETTINGS.iter().find(|setting| setting.target == Target::NeuralRendering).unwrap();
    assert_eq!(def.key, "neural_rendering");
    assert_eq!(def.target.layer_default(), Some("off"));
    assert_eq!(def.choices[0].text, "off");
    assert_eq!(parse(def, "default"), Some(None));
    assert_eq!(parse(def, "off"), Some(Some(0)));
    assert_eq!(parse(def, "on"), Some(Some(1)));
    assert_eq!(parse(def, "unknown"), None);
}

#[test]
fn neural_rendering_resolution_defaults_to_full() {
    let def = SETTINGS.iter().find(|setting| setting.target == Target::NeuralRenderingScale).unwrap();
    assert_eq!(def.key, "neural_rendering_scale");
    assert_eq!(def.target.layer_default(), Some("100%"));
    assert_eq!(def.choices[0].text, "100%", "left at default, the model works at full size");
    for (text, scale) in [("100%", 1.0), ("75%", 0.75), ("50%", 0.5), ("25%", 0.25)] {
        let pick = parse(def, text).unwrap().expect("one of the choices");
        assert_eq!(def.choices[pick].value, scale);
    }
    assert_eq!(parse(def, "0.75").unwrap(), Some(1), "a number names its choice too");
    assert_eq!(parse(def, "0.25"), Some(Some(3)));
}
