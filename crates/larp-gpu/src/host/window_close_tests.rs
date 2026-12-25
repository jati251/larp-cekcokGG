use super::*;

#[test]
fn a_mod_window_is_never_presented_to() {
    // #3989: a trainer's hidden 1x1 menu and 64x64 ESP windows.
    assert_eq!(window_candidate(false, 0, 1, 1), WindowCandidate::No);
    assert_eq!(window_candidate(false, 0, 64, 64), WindowCandidate::No);
    assert_eq!(
        window_candidate(false, WS_EX_TOOLWINDOW.0, 2560, 1440),
        WindowCandidate::No
    );
    assert_eq!(
        window_candidate(false, WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0, 2560, 1440),
        WindowCandidate::No
    );
    assert_eq!(window_candidate(false, 0, 2458, 1353), WindowCandidate::Other);
}

#[test]
fn a_mod_window_never_beats_a_title_window_not_shown_yet() {
    // Review on #3996: the title's window exists but is not visible yet
    // when the swap chain is made; a large mod window must not win.
    assert_eq!(pick_window(None, Some(2), true), None);
    assert_eq!(pick_window(None, Some(2), false), Some(2));
    assert_eq!(pick_window(Some(1), Some(2), true), Some(1));
    assert_eq!(pick_window::<u8>(None, None, false), None);
}

#[test]
fn the_titles_window_wins_whatever_its_shape() {
    assert_eq!(window_candidate(true, 0, 2458, 1353), WindowCandidate::Title);
    assert_eq!(window_candidate(true, WS_EX_TOOLWINDOW.0, 1, 1), WindowCandidate::Title);
}

#[test]
fn only_the_presentation_window_ends_the_run() {
    assert!(close_target(5, 5, || unreachable!()));
    assert!(!close_target(4, 5, || unreachable!()));
    assert!(!close_target(0, 0, || unreachable!()));
    assert!(close_target(5, 0, || true));
    assert!(!close_target(4, 0, || false));
}

#[test]
fn window_loss_ends_once_outside_the_presenter_lock() {
    let presenter = Mutex::new(());
    let lost = std::sync::atomic::AtomicBool::new(false);
    let mut calls = 0;
    for _ in 0..2 {
        finish_window_loss(presenter.lock().unwrap(), &lost, || {
            assert!(presenter.try_lock().is_ok());
            assert!(lost.load(Ordering::Acquire));
            calls += 1;
        });
    }
    assert_eq!(calls, 1);
}

#[test]
fn direct_and_user_close_messages_agree() {
    assert!(is_close_message(WM_CLOSE, 0));
    assert!(is_close_message(WM_SYSCOMMAND, SC_CLOSE as usize));
    assert!(is_close_message(WM_SYSCOMMAND, SC_CLOSE as usize | 3));
    assert!(!is_close_message(WM_SYSCOMMAND, SC_KEYMENU as usize));
    assert!(!is_close_message(WM_KEYDOWN, SC_CLOSE as usize));
    assert!(!is_close_message(WM_NCDESTROY, 0));
}
