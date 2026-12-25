use super::{
    ASKED_BORDERLESS, ASKED_WINDOWED, Borderless, PerMonitorDpiAwareness, fit_aspect,
    startup_borderless,
};

#[cfg(windows)]
#[test]
fn dxgi_recovery_queries_once_per_event_and_requires_exclusive_mode() {
    use super::{AtomicBool, Ordering, exclusive_after_event};
    let pending = AtomicBool::new(false);
    for state in [None, Some(false), Some(true)] {
        assert!(!exclusive_after_event(&pending, || panic!("unexpected DXGI query")));
        pending.store(true, Ordering::Relaxed);
        assert_eq!(exclusive_after_event(&pending, || state), state == Some(true));
        assert!(!pending.load(Ordering::Relaxed));
    }
}

#[test]
fn fit_aspect_letterboxes_and_pillarboxes_cleanly() {
    assert_eq!(fit_aspect(2560, 1600, 2560, 1440), (0, 80, 2560, 1440));
    assert_eq!(fit_aspect(2560, 1600, 3840, 2160), (0, 80, 2560, 1440));
    assert_eq!(fit_aspect(3440, 1440, 2560, 1440), (440, 0, 2560, 1440));
    assert_eq!(fit_aspect(2560, 1440, 2560, 1440), (0, 0, 2560, 1440));
    assert_eq!(fit_aspect(2560, 1600, 0, 0), (0, 0, 2560, 1600));
    // 4:3 on 16:9, and 16:9 on a portrait monitor.
    assert_eq!(fit_aspect(1920, 1080, 1024, 768), (240, 0, 1440, 1080));
    assert_eq!(fit_aspect(1080, 1920, 1920, 1080), (0, 656, 1080, 608));
}

#[test]
fn fit_aspect_drops_slivers_of_one_percent_or_less() {
    // 16:9 on 1360x768 would leave a 3 px bar; on 1366x768 it fits.
    assert_eq!(fit_aspect(1360, 768, 1920, 1080), (0, 0, 1360, 768));
    assert_eq!(fit_aspect(1366, 768, 1920, 1080), (0, 0, 1366, 768));
    // 16:10 on 16:9 (10% bars) is still pillarboxed.
    assert_eq!(fit_aspect(1920, 1080, 1680, 1050), (96, 0, 1728, 1080));
}

#[test]
fn windows_keeps_a_pixel_off_only_for_composed_flip() {
    assert!(Borderless { exact: false, composed: true, wine: false }.stays_short());
    assert!(!Borderless { exact: false, composed: false, wine: false }.stays_short());
    assert!(!Borderless { exact: true, composed: true, wine: false }.stays_short());
}

#[test]
fn wine_covers_its_monitor_exactly() {
    assert!(!Borderless { exact: false, composed: true, wine: true }.stays_short());
    assert!(!Borderless { exact: false, composed: false, wine: true }.stays_short());
    assert!(!Borderless { exact: true, composed: true, wine: true }.stays_short());
}

#[test]
fn startup_display_mode_defaults_to_borderless_and_respects_windowed() {
    assert!(startup_borderless(0, None));
    assert!(startup_borderless(0, Some("")));
    assert!(startup_borderless(0, Some("borderless")));
    assert!(startup_borderless(0, Some("fullscreen")));
    assert!(!startup_borderless(0, Some("windowed")));
    assert!(!startup_borderless(0, Some("0")));
    assert!(!startup_borderless(ASKED_WINDOWED, Some("borderless")));
    assert!(startup_borderless(ASKED_BORDERLESS, Some("windowed")));
}

#[test]
fn per_monitor_dpi_scope_restores_the_thread_context() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetThreadDpiAwarenessContext() -> isize;
        fn AreDpiAwarenessContextsEqual(first: isize, second: isize) -> i32;
    }
    // SAFETY: only inspects the current test thread's DPI awareness context.
    unsafe {
        let before = GetThreadDpiAwarenessContext();
        {
            let _scope = PerMonitorDpiAwareness::enter();
            let current = GetThreadDpiAwarenessContext();
            assert_ne!(current, 0);
            assert_ne!(AreDpiAwarenessContextsEqual(current, -4), 0);
        }
        let after = GetThreadDpiAwarenessContext();
        assert_ne!(AreDpiAwarenessContextsEqual(before, after), 0);
    }
}
