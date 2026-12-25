use super::*;

fn lines(text: &str, width: usize) -> usize {
    let mut lines = 1;
    let mut col = 0;
    for word in text.split_whitespace() {
        let w = word.chars().count();
        if col > 0 && col + 1 + w <= width {
            col += 1 + w;
        } else {
            if col > 0 {
                lines += 1;
            }
            col = w;
        }
    }
    lines
}

#[test]
fn resolution_offers_listed_and_patched_sizes_in_descending_order() {
    let def = SETTINGS.iter().find(|s| s.key == "resolution").unwrap();
    let sizes: Vec<(u32, u32)> = def.choices.iter().map(|c| size_of(c.value)).collect();
    assert!(sizes.windows(2).all(|pair| pair[0] > pair[1]));
    for (w, h) in TITLE_SIZES {
        assert!(sizes.contains(&(w, h)), "{w}x{h}");
        assert!(title_lists(w, h));
    }
    for c in def.choices {
        let (w, h) = size_of(c.value);
        assert_eq!(c.text, format!("{w}x{h}"));
        assert_eq!(output_choice(&c.text.to_uppercase()), Some((w, h)));
        // Only offer unlisted sizes covered by the hosted patches.
        if !title_lists(w, h) {
            assert!(w * 10 == h * 16 || (w, h) == (3440, 1440), "{w}x{h}");
            assert!((640..=7680).contains(&w) && (360..=4320).contains(&h));
        }
    }
    assert_eq!(ui_plane(2560, 1600), (3840, 2400));
    assert_eq!(ui_plane(1920, 1200), (3840, 2400));
    assert_eq!(ui_plane(3840, 2400), (3878, 2424));
    assert_eq!(ui_plane(5120, 2160), (5171, 2182));
    assert_eq!(ui_plane(1920, 1080), (3840, 2160));
    assert_eq!(output_choice(" 2560x1600 "), Some((2560, 1600)));
    assert!(!title_lists(2560, 1600));
    assert_eq!(output_choice("3441x1440"), None);
}

#[test]
fn ultrawide_preset_requests_the_any_resolution_patches_at_launch() {
    let def = SETTINGS.iter().find(|s| s.key == "resolution").unwrap();
    assert!(def.at_launch());
    assert_eq!(def.env, Some("LARP_RESOLUTION"));
    let (w, h) = output_choice(" 3440X1440 ").unwrap();
    assert_eq!((w, h), (3440, 1440));
    assert!(!title_lists(w, h));
    assert_eq!(ui_plane(w, h), (5160, 2160));
}

#[test]
fn native_mode_and_series_s_help_fit_the_menu() {
    let mode = SETTINGS.iter().find(|s| s.key == "upscaler_mode").unwrap();
    assert!(lines(mode.about, 74) <= 2);
    assert_eq!(mode.target.layer_default(), None);
    assert!(mode.about.contains("Series S defaults to Quality"));
    assert!(mode.about.contains("Series X to Performance"));
    assert!(mode.is_default_value("Auto") && mode.is_default_value("default"));
    assert!(!mode.is_default_value("performance"));
    assert!(!SETTINGS.iter().find(|s| s.key == "perf_alerts").unwrap().is_default_value("auto"));
    for size in ["1920x1080", "2560x1440"] {
        assert!(mode.about.contains(size));
        assert!(output_choice(size).is_some());
    }
    assert!(mode.choices.iter().any(|c| c.text == "native" && c.value == 1.0));
    assert!(mode.choices.iter().any(|c| c.text == "quality" && c.value == 2.0 / 3.0));
    assert!(mode.choices.iter().any(|c| c.text == "performance" && c.value == 0.5));
}

#[test]
fn neural_rendering_is_opt_in_and_defaults_to_full_resolution() {
    assert_eq!(Target::NeuralRendering.layer_default(), Some("off"));
    let def = SETTINGS.iter().find(|s| s.key == "neural_rendering_scale").unwrap();
    assert_eq!(def.target, Target::NeuralRenderingScale);
    assert_eq!(def.target.layer_default(), Some("100%"));
    assert_eq!(def.choices, &[c("100%", 1.0), c("75%", 0.75), c("50%", 0.5), c("25%", 0.25)]);
}

#[test]
fn rain_fix_is_a_live_override_with_an_editable_default() {
    let def = SETTINGS.iter().find(|s| s.key == "rain_fix").unwrap();
    assert_eq!(def.page, Page::Picture);
    assert_eq!(def.target, Target::RainFix);
    assert_eq!(def.when, When::Now);
    assert_eq!(def.choices, SWITCH);
    assert_eq!(def.env, None, "the launcher must not lock the F10 switch");
    assert_eq!(def.target.layer_default(), Some("launcher"));
    assert!(!def.target.in_block() && !def.at_launch() && !def.ini_only());
    assert!(def.label.len() < 32 && lines(def.about, 74) <= 2);
}

#[test]
fn perf_alerts_is_a_live_settings_only_option_defaulting_to_auto() {
    let def = SETTINGS.iter().find(|s| s.key == "perf_alerts").unwrap();
    assert_eq!(def.page, Page::Picture);
    assert_eq!(def.target, Target::PerfAlerts);
    assert_eq!(def.target.layer_default(), Some("auto"));
    assert_eq!(def.when, When::Now);
    assert_eq!(def.env, None, "settings.ini only: no launch variable, no cache key");
    assert!(!def.target.in_block() && !def.at_launch() && !def.ini_only());
    assert!(def.label.len() < 32 && lines(def.about, 74) <= 2, "{}", def.about);
    let texts: Vec<&str> = def.choices.iter().map(|c| c.text).collect();
    assert_eq!(texts, ["auto", "always", "off"]);
    let values: Vec<f64> = def.choices.iter().map(|c| c.value).collect();
    assert_eq!(values, [1.0, 2.0, 0.0]);
    assert_eq!(def.label, "Perf Alerts");
    assert!(def.about.contains("F11") && !def.about.contains('\u{2014}'));
    let at = |key| SETTINGS.iter().position(|s| s.key == key).unwrap();
    assert_eq!(at("perf_alerts"), at("panel_scale") + 1);
}

#[test]
fn each_stick_has_a_live_sensitivity_and_curve_that_default_to_no_change() {
    for (key, target, choices, default) in [
        ("left_stick_sensitivity", Target::StickSensitivity(Stick::Left), STICK_SCALES, "100%"),
        ("left_stick_curve", Target::StickCurve(Stick::Left), STICK_CURVES, "linear"),
        ("right_stick_sensitivity", Target::StickSensitivity(Stick::Right), STICK_SCALES, "100%"),
        ("right_stick_curve", Target::StickCurve(Stick::Right), STICK_CURVES, "linear"),
    ] {
        let def = SETTINGS.iter().find(|s| s.key == key).unwrap();
        assert_eq!((def.page, def.target, def.when), (Page::Picture, target, When::Now), "{key}");
        assert_eq!(def.choices, choices, "{key}");
        assert_eq!(def.target.layer_default(), Some(default), "{key}");
        assert!(def.choices.iter().any(|c| c.text == default), "{key}");
        assert!(!def.target.in_block() && !def.at_launch() && !def.ini_only(), "{key}");
        assert!(def.label.len() < 32 && lines(def.about, 74) <= 2, "{key}");
    }
}

#[test]
fn panel_scale_is_a_live_picture_setting() {
    let def = SETTINGS.iter().find(|s| s.key == "panel_scale").unwrap();
    assert_eq!(def.page, Page::Picture);
    assert_eq!(def.target, Target::PanelScale);
    assert_eq!(def.target.layer_default(), Some("100%"));
    assert!(!def.target.in_block() && !def.at_launch() && !def.ini_only());
    assert_eq!(def.when, When::Now);
    assert_eq!(def.env, Some("LARP_PANEL_SCALE"));
    assert!(def.label.len() < 32 && lines(def.about, 74) <= 2);
    assert_eq!(def.choices.len(), 5);
    for (choice, percent) in def.choices.iter().zip([75, 100, 125, 150, 200]) {
        assert_eq!(choice.text, format!("{percent}%"));
        assert_eq!(choice.value, f64::from(percent) / 100.0);
    }
}

#[test]
fn hdr_picture_settings_are_live_and_fit_the_menu() {
    for (key, offset, first, last) in [
        ("hdr_peak_brightness", Some(0x484), 400.0, 4000.0),
        ("hdr_black_level", Some(0x488), 0.0, 100.0),
        ("hdr_brightness", Some(0x474), 0.0, 100.0),
        ("hdr_paper_white", None, 80.0, 500.0),
    ] {
        let def = SETTINGS.iter().find(|s| s.key == key).expect(key);
        assert_eq!(def.page, Page::Picture, "{key}");
        assert_eq!(def.when, When::Now, "{key}");
        match offset {
            Some(at) => assert_eq!(def.target, field(at, Kind::U32), "{key}"),
            None => {
                assert_eq!(def.target, Target::HdrPaperWhite);
                assert!(!def.target.in_block());
                assert_eq!(def.env, Some("LARP_HDR_PAPER_WHITE"));
            }
        }
        assert_eq!(def.choices.first().map(|c| c.value), Some(first), "{key}");
        assert_eq!(def.choices.last().map(|c| c.value), Some(last), "{key}");
        assert!(def.choices.windows(2).all(|w| w[0].value < w[1].value), "{key}");
        assert!(def.label.len() < 32 && lines(def.about, 74) <= 2, "{key}: {}", def.about);
    }
    let hdr = SETTINGS.iter().position(|s| s.key == "hdr").unwrap();
    let keys: Vec<_> = SETTINGS[hdr + 1..hdr + 5].iter().map(|s| s.key).collect();
    assert_eq!(keys, ["hdr_peak_brightness", "hdr_black_level", "hdr_brightness", "hdr_paper_white"]);
}

#[test]
fn frame_warp_is_a_live_f10_option_with_its_reach() {
    let warp = SETTINGS.iter().find(|s| s.key == "frame_warp").unwrap();
    assert_eq!(warp.page, Page::Picture);
    assert_eq!(warp.target.layer_default(), Some("off"));
    assert_eq!(warp.when, When::Now);
    assert!(!warp.target.in_block() && !warp.at_launch() && !warp.ini_only());
    // F10 draws the value at column 34 and two 74-column rows of help.
    assert!(warp.label.len() < 32 && lines(warp.about, 74) <= 2, "{}", warp.about);
    assert!(warp.about.starts_with("Experimental"));
    for needed in ["RTX", "nvngx_latewarp.dll", "upscaler", "DLSS FG", "not FSR/XeSS", "Off by default"] {
        assert!(warp.about.contains(needed), "{needed}");
    }
    let reach = SETTINGS.iter().find(|s| s.key == "frame_warp_reach").unwrap();
    assert_eq!(reach.page, Page::Picture);
    assert_eq!(reach.target, Target::FrameWarpReach);
    assert_eq!(reach.target.layer_default(), Some("1.9"));
    assert_eq!(reach.when, When::Now);
    assert_eq!(reach.env, Some("LARP_FRAME_WARP_MAX_DEG"));
    assert!(!reach.target.in_block() && !reach.at_launch() && !reach.ini_only());
    assert!(reach.label.len() < 32 && lines(reach.about, 74) <= 2, "{}", reach.about);
    let values: Vec<f64> = reach.choices.iter().map(|c| c.value).collect();
    assert_eq!(values, [1.0, 1.5, 1.9, 2.5, 3.0, 4.0]);
    for choice in reach.choices {
        assert_eq!(choice.text.parse::<f64>().unwrap(), choice.value);
    }
    assert!(SETTINGS.iter().all(|s| !s.ini_only()));
}

#[test]
fn every_key_is_in_the_table_once() {
    for (n, s) in SETTINGS.iter().enumerate() {
        assert!(SETTINGS[n + 1..].iter().all(|o| o.key != s.key), "{}", s.key);
        if let Some(env) = s.env {
            assert!(SETTINGS[n + 1..].iter().all(|o| o.env != Some(env)), "{env}");
        }
    }
}

#[test]
fn the_screen_effects_keep_the_titles_look_unless_asked() {
    let keys = ["depth_of_field", "vignette", "aim_vignette", "dark_edges", "heat_haze"];
    for key in keys {
        let s = SETTINGS.iter().find(|s| s.key == key).expect(key);
        assert!(matches!(s.target, Target::ScreenEffect(_)), "{key}");
        assert_eq!(s.page, Page::Picture, "{key}");
        assert_eq!(s.choices, SWITCH, "{key}");
        assert_eq!(s.target.layer_default(), Some("on"), "{key}");
        assert!(!s.target.in_block(), "{key}");
        assert!(!s.at_launch(), "{key}");
        assert!(matches!(s.when, When::Start(_)), "{key}");
        assert_eq!(s.env, Some(format!("LARP_{}", key.to_ascii_uppercase()).as_str()), "{key}");
        assert!(s.about.starts_with("Experimental"), "{key}");
        assert!(lines(s.about, 74) <= 2, "{key}: {}", s.about);
    }
}
