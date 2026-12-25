use super::playstation::Mode;
use super::*;

fn pad(buttons: u32) -> PadState {
    PadState { buttons, ..Default::default() }
}

#[test]
fn native_with_sdl_playstation_falls_back_only_while_hid_is_silent() {
    use MotorTarget::{Hid, Host};
    let mut auto = AutoHid::default();
    let mut reports = Vec::new();
    let mut targets = Vec::new();
    let mut ps_slots = [false; PADS];
    ps_slots[0] = true;
    let mut read = |buttons: Option<u32>| {
        let mut pads = [None; PADS];
        pads[0] = Some(pad(B));
        auto.sample_into(Mode::Native, &pads, &ps_slots, &mut reports, |out| {
            out.extend(buttons.map(|bits| (42, pad(bits))));
        });
        auto.motor_targets(Mode::Native, &pads, &reports, &mut targets);
        let hid = reports.first().map(|&(_, state)| state);
        let activity = host_activity(&pads, &ps_slots);
        let prompt = select_host_pads(Mode::Native, &mut pads, activity, hid);
        let input = joined_input(Mode::Native, &pads, hid);
        (input.buttons, prompt, targets.clone())
    };
    let ps = Some(LastInput::PlayStationPad);
    let hosts = vec![Host(0), Host(1), Host(2), Host(3)];
    assert_eq!(read(None), (B, ps, hosts.clone()));
    assert_eq!(read(Some(VIEW)), (VIEW, ps, vec![Hid(42)]));
    assert_eq!(read(Some(0)), (0, None, vec![Hid(42)]));
    assert_eq!(read(None), (B, ps, hosts));
    assert_eq!(read(Some(VIEW)), (VIEW, ps, vec![Hid(42)]));
}

fn poll(auto: &mut AutoHid, host: Option<PadState>, hid: Option<(u64, PadState)>) -> Option<PadState> {
    let mut pads = [None; PADS];
    pads[PADS - 1] = host;
    let reports = auto.sample(Mode::Auto, &pads, &[false; PADS], |out| out.extend(hid));
    reports.first().map(|&(_, state)| state)
}

#[test]
fn late_host_translation_cancels_a_released_tap() {
    let mut auto = AutoHid::default();
    let mut seen = Vec::new();
    for (host, hid) in [(0, A), (0, 0), (B, 0), (0, 0)] {
        let routed = poll(&mut auto, Some(pad(host)), Some((1, pad(hid))));
        seen.push(host | routed.unwrap_or_default().buttons);
    }
    assert_eq!(seen, [0, 0, B, 0]);
}

#[test]
fn host_press_before_the_first_report_still_counts() {
    for gap in 0..=1 {
        let mut auto = AutoHid::default();
        poll(&mut auto, Some(pad(B)), None);
        for _ in 0..gap {
            poll(&mut auto, Some(pad(0)), None);
        }
        for hid in [A, 0, 0, 0] {
            let routed = poll(&mut auto, Some(pad(0)), Some((1, pad(hid))));
            assert_eq!(routed.unwrap_or_default().buttons, 0);
        }
    }
}

#[test]
fn host_trigger_press_can_be_a_remap() {
    let mut auto = AutoHid::default();
    for (rt, hid) in [(0.0, 0), (0.0, A), (1.0, A), (1.0, A), (0.0, A), (0.0, 0)] {
        let host = PadState { right_trigger: rt, ..pad(0) };
        let routed = poll(&mut auto, Some(host), Some((1, pad(hid))));
        assert_eq!(routed.unwrap_or_default().buttons, 0);
    }
}

#[test]
fn remapped_trigger_stays_with_host_until_physical_release() {
    for skew in -2..=2 {
        let mut auto = AutoHid::default();
        let mut pads = [None; PADS];
        let mut targets = Vec::new();
        let mut reports = Vec::new();
        for tick in 0..12 {
            let host = if (3 + skew..9).contains(&tick) { B } else { 0 };
            pads[2] = Some(pad(host));
            let rt = if (3..10).contains(&tick) { 0.8 } else { 0.0 };
            let hid = PadState { right_trigger: rt, ..pad(0) };
            auto.sample_into(Mode::Auto, &pads, &[false; PADS], &mut reports, |out| {
                out.push((1, hid));
            });
            assert_eq!(reports.len(), 1);
            let input = joined_input(Mode::Auto, &pads, Some(reports[0].1));
            assert_eq!(input, pad(host), "skew {skew}, tick {tick}");
            auto.motor_targets(Mode::Auto, &pads, &reports, &mut targets);
            if host == B {
                assert_eq!(targets, [MotorTarget::Host(2)], "skew {skew}, tick {tick}");
            }
        }
    }
}

#[test]
fn held_remap_keeps_rumble_past_the_overlap_window() {
    let mut auto = AutoHid::default();
    let stick = PadState { right_x: 0.7, ..pad(0) };
    let hid = PadState { right_trigger: 1.0, ..stick };
    for tick in 0..6 {
        assert_eq!(poll(&mut auto, Some(pad(B)), Some((1, hid))), Some(stick));
        assert_eq!(auto.host, Some(PADS - 1), "tick {tick}");
    }
    assert_eq!(poll(&mut auto, Some(pad(0)), Some((1, stick))), Some(stick));
    assert_eq!(auto.host, None);
}

#[test]
fn gradual_squeeze_yields_to_a_remap_near_the_activity_threshold() {
    for delay in 0..=2 {
        let mut auto = AutoHid::default();
        for (tick, rt) in [0.05, 0.15, 0.30, 0.60, 0.90, 1.0, 0.50, 0.0].into_iter().enumerate() {
            let host = if (2 + delay..6).contains(&tick) { B } else { 0 };
            let hid = PadState { right_trigger: rt, ..pad(0) };
            let routed = poll(&mut auto, Some(pad(host)), Some((1, hid))).unwrap();
            assert_eq!(routed.right_trigger, 0.0, "delay {delay}, tick {tick}");
            if tick >= 2 + delay {
                assert_eq!(auto.host, Some(PADS - 1));
            }
        }
    }
}

#[test]
fn accepted_trigger_keeps_a_peak_even_before_full_release() {
    for lead in 0..=5 {
        for fall in [0.0, 0.05, 0.3, 0.75] {
            let mut auto = AutoHid::default();
            let host = Some(pad(0));
            let mut sample = |rt| {
                let hid = PadState { right_trigger: rt, ..pad(0) };
                poll(&mut auto, host, Some((1, hid))).unwrap().right_trigger
            };
            for _ in 0..lead {
                sample(0.05);
            }
            let seen = [1.0, fall, fall, fall, 0.0].map(sample);
            assert_eq!(seen[2..], [1.0, fall, 0.0], "lead {lead}, fall {fall}");
        }
    }
}

#[test]
fn rapid_trigger_taps_keep_the_release_between_distinct_peaks() {
    let mut auto = AutoHid::default();
    let seen = [0.9, 0.0, 0.4, 0.35, 0.0].map(|rt| {
        let hid = PadState { right_trigger: rt, ..pad(0) };
        poll(&mut auto, Some(pad(0)), Some((1, hid))).unwrap().right_trigger
    });
    assert_eq!(seen, [0.0, 0.0, 0.9, 0.0, 0.4]);
}

#[test]
fn independent_squeeze_rearms_once_and_tracks_the_live_hold() {
    let mut auto = AutoHid::default();
    let seen = [0.1, 0.2, 0.2, 0.4, 0.6, 0.8, 0.1, 0.9, 0.0].map(|rt| {
        let hid = PadState { right_trigger: rt, ..pad(0) };
        poll(&mut auto, Some(pad(0)), Some((1, hid))).unwrap().right_trigger
    });
    assert_eq!(seen, [0.0, 0.0, 0.2, 0.2, 0.2, 0.8, 0.1, 0.9, 0.0]);
}

#[test]
fn quick_trigger_release_replays_peak_without_carrying_it_into_the_next_tap() {
    let mut auto = AutoHid::default();
    let seen = [1.0, 0.05, 0.0, 0.3, 0.0, 0.0].map(|lt| {
        let hid = PadState { left_trigger: lt, ..pad(0) };
        poll(&mut auto, Some(pad(0)), Some((1, hid))).unwrap().left_trigger
    });
    assert_eq!(seen, [0.0, 0.0, 1.0, 0.0, 0.0, 0.3]);
}

#[test]
fn independent_triggers_keep_live_levels_and_short_taps() {
    let mut auto = AutoHid::default();
    let wheel = Some(PadState { left_trigger: 1.0, ..pad(0) });
    for (lt, rt, expected_lt, expected_rt) in [
        (0.1, 0.6, 0.0, 0.0),
        (0.4, 0.0, 0.0, 0.0),
        (0.7, 0.2, 0.0, 0.6), // LT crossed the activity threshold last poll.
        (0.3, 0.0, 0.7, 0.0), // First accepted LT sample retains its peak.
        (0.0, 0.0, 0.0, 0.2),
    ] {
        let hid = PadState { left_trigger: lt, right_trigger: rt, ..pad(0) };
        let routed = poll(&mut auto, wheel, Some((1, hid))).unwrap();
        assert_eq!((routed.left_trigger, routed.right_trigger), (expected_lt, expected_rt));
    }
    let lone = PadState { left_trigger: 0.1, right_trigger: 0.9, ..pad(A) };
    assert_eq!(poll(&mut auto, None, Some((2, lone))), Some(lone));
}

#[test]
fn already_held_host_owns_first_report_after_discovery_or_silence() {
    for recovering in [true, false] {
        let mut auto = AutoHid::default();
        if recovering {
            poll(&mut auto, Some(pad(0)), Some((1, pad(0))));
        }
        for _ in 0..3 {
            poll(&mut auto, Some(pad(B)), None);
        }
        let seen = [B, B, B, 0, 0, 0].map(|host| {
            poll(&mut auto, Some(pad(host)), Some((1, pad(A)))).unwrap().buttons
        });
        assert_eq!(seen, [0; 6], "recovering {recovering}");
        poll(&mut auto, Some(pad(0)), Some((1, pad(0))));
        for buttons in [0, 0, A] {
            assert_eq!(poll(&mut auto, Some(pad(0)), Some((1, pad(A)))), Some(pad(buttons)));
        }
    }
}

#[test]
fn known_host_trigger_hold_only_blocks_controls_down_at_discovery() {
    let mut auto = AutoHid::default();
    let host = Some(PadState { right_trigger: 0.8, ..pad(0) });
    poll(&mut auto, Some(pad(0)), None);
    for _ in 0..3 {
        poll(&mut auto, host, None);
    }
    let seen = [A, A | X, A | X, A | X].map(|buttons| {
        poll(&mut auto, host, Some((1, pad(buttons)))).unwrap().buttons
    });
    assert_eq!(seen, [0, 0, 0, X]);
}

#[test]
fn unplugging_host_between_two_taps_keeps_the_release() {
    let mut auto = AutoHid::default();
    let seen = [(true, A), (true, 0), (false, A), (false, 0), (false, 0), (false, 0)]
        .map(|(connected, hid)| {
            poll(&mut auto, connected.then(|| pad(0)), Some((1, pad(hid)))).unwrap().buttons
        });
    assert_eq!(seen, [0, 0, A, 0, A, 0]);
}

#[test]
fn auto_keeps_the_stronger_stick_pair() {
    let center = 1.0 / 255.0;
    let mut auto = AutoHid::default();
    for (lx, buttons) in [(0.6, A), (0.2, 0)] {
        let host = PadState { left_x: lx, ..pad(0) };
        let hid = PadState { left_x: center, left_y: -center, ..pad(buttons) };
        for _ in 0..3 {
            let routed = poll(&mut auto, Some(host), Some((1, hid)));
            let input = joined_input(Mode::Auto, &[Some(host); PADS], routed);
            assert_eq!((input.left_x, input.left_y), (lx, 0.0));
        }
    }
}

#[test]
fn unplugging_host_flushes_a_short_tap_once() {
    let mut auto = AutoHid::default();
    let seen = [(Some(pad(0)), A), (None, 0), (None, 0), (None, 0)].map(|(host, hid)| {
        poll(&mut auto, host, Some((1, pad(hid)))).unwrap_or_default().buttons
    });
    assert_eq!(seen, [0, A, 0, 0]);
}

fn updates(old: &[MotorTarget], new: &[MotorTarget], request: Option<Motors>) -> Vec<(MotorTarget, Motors)> {
    let mut out = Vec::new();
    motor_updates(old, new, request, |target, command| out.push((target, command)));
    out
}

#[test]
fn auto_hid_takeover_stops_host_instead_of_duplicating_rumble() {
    use MotorTarget::{Hid, Host};
    let running = Feedback::default().motors(12, 34);
    let stop = Motors::default();
    assert_eq!(updates(&[Host(2)], &[Hid(5)], Some(running)), [(Host(2), stop), (Hid(5), running)]);
    assert_eq!(updates(&[Hid(5)], &[Host(2)], Some(running)), [(Hid(5), stop), (Host(2), running)]);
    assert_eq!(updates(&[Hid(5)], &[Hid(7)], None), [(Hid(5), stop)]);
    assert!(updates(&[Hid(7)], &[Hid(7)], None).is_empty());
}

#[test]
fn idle_host_allows_hid_taps_and_axes() {
    let mut auto = AutoHid::default();
    let idle = Some(pad(0));
    let moved = PadState { left_x: 0.8, ..pad(A) };
    let first = poll(&mut auto, idle, Some((1, moved))).unwrap();
    assert_eq!((first.left_x, first.buttons), (0.8, 0));
    assert_eq!(poll(&mut auto, idle, Some((1, pad(0)))), idle);
    assert_eq!(poll(&mut auto, idle, Some((1, pad(0)))), Some(pad(A)));
    assert_eq!(poll(&mut auto, idle, Some((1, pad(0)))), idle);
    let wheel = Some(PadState { left_trigger: 1.0, left_x: 0.4, ..pad(0) });
    let mut auto = AutoHid::default();
    for _ in 0..2 {
        assert_eq!(poll(&mut auto, wheel, Some((1, pad(A)))), idle);
    }
    assert_eq!(poll(&mut auto, wheel, Some((1, pad(A)))), Some(pad(A)));
    assert_eq!(poll(&mut auto, wheel, Some((1, pad(0)))), idle);
    assert_eq!(auto.host, None); // A steady pedal cannot take rumble back.
}

#[test]
fn two_quick_presses_stay_separate_beside_a_held_host_button() {
    let mut auto = AutoHid::default();
    let host = Some(pad(B));
    for _ in 0..3 {
        poll(&mut auto, host, Some((1, pad(0))));
    }
    let seen = [A, 0, A, 0, 0, 0].map(|buttons| {
        poll(&mut auto, host, Some((1, pad(buttons)))).unwrap().buttons
    });
    assert_eq!(seen, [0, 0, A, 0, A, 0]);
}

#[test]
fn remapped_press_wins_even_one_poll_apart_and_never_leaks_on_release() {
    for (host, hid) in [
        ([B, B, 0, 0, 0], [A, A, A, 0, 0]),
        ([0, B, B, 0, 0], [A, A, 0, 0, 0]),
        ([B, 0, 0, 0, 0], [0, A, 0, 0, 0]),
        ([0, B, 0, 0, 0], [A, 0, 0, 0, 0]),
    ] {
        let mut auto = AutoHid::default();
        for (host, hid) in host.into_iter().zip(hid) {
            let routed = poll(&mut auto, Some(pad(host)), Some((1, pad(hid))));
            assert_eq!(routed.unwrap_or_default().buttons, 0);
            if host != 0 {
                assert_eq!(auto.host, Some(PADS - 1));
            }
        }
    }
}

#[test]
fn unrelated_overlap_rearms_without_disconnect_or_releasing_other_buttons() {
    let mut auto = AutoHid::default();
    let idle = Some(pad(0));
    assert_eq!(poll(&mut auto, Some(pad(B)), Some((1, pad(A)))), idle);
    for _ in 0..2 {
        assert_eq!(poll(&mut auto, idle, Some((1, pad(A)))), idle);
    }
    for _ in 0..2 {
        assert_eq!(poll(&mut auto, idle, Some((1, pad(A | X)))), idle);
    }
    assert_eq!(poll(&mut auto, idle, Some((1, pad(A | X)))), Some(pad(X)));
    poll(&mut auto, idle, Some((1, pad(0))));
    for _ in 0..2 {
        assert_eq!(poll(&mut auto, idle, Some((1, pad(A)))), idle);
    }
    assert_eq!(poll(&mut auto, idle, Some((1, pad(A)))), Some(pad(A)));
}

#[test]
fn a_later_host_press_does_not_interrupt_an_accepted_hold() {
    let mut auto = AutoHid::default();
    for host in [0, 0, 0, B, B, 0] {
        let hid = poll(&mut auto, Some(pad(host)), Some((1, pad(A))));
        if host == B {
            assert_eq!(hid, Some(pad(A)));
        }
    }
    assert_eq!(poll(&mut auto, Some(pad(0)), Some((1, pad(0)))), Some(pad(0)));
}

#[test]
fn reconnect_silence_and_slot_reuse_discard_stale_buttons() {
    let mut auto = AutoHid::default();
    let idle = Some(pad(0));
    poll(&mut auto, idle, Some((1, pad(A))));
    for _ in 0..3 {
        assert_eq!(poll(&mut auto, idle, Some((2, pad(0)))), idle);
    }
    poll(&mut auto, idle, Some((2, pad(A))));
    assert_eq!(poll(&mut auto, idle, None), None);
    for _ in 0..3 {
        assert_eq!(poll(&mut auto, idle, Some((2, pad(0)))), idle);
    }
    assert_eq!(poll(&mut auto, Some(pad(B)), Some((2, pad(A)))), idle);
    assert_eq!(poll(&mut auto, None, Some((2, pad(A)))), Some(pad(A)));
    assert_eq!(poll(&mut auto, idle, Some((2, pad(A)))), Some(pad(A)));
    assert_eq!(poll(&mut auto, idle, Some((2, pad(A)))), Some(pad(A)));
}

#[test]
fn host_keeps_rumble_at_rest_until_independent_hid_activity() {
    let mut auto = AutoHid::default();
    let mut pads = [None; PADS];
    pads[0] = Some(pad(0));
    pads[2] = Some(pad(B));
    use MotorTarget::{Hid, Host};
    let mut sample = |pads: &[_; PADS], state| {
        let reports = auto.sample(Mode::Auto, pads, &[false; PADS], |out| out.extend([(1, state), (2, pad(0))]));
        let mut targets = Vec::new();
        auto.motor_targets(Mode::Auto, pads, &reports, &mut targets);
        targets
    };
    assert_eq!(sample(&pads, pad(A)), [Host(2)]);
    pads[2] = Some(pad(0));
    assert_eq!(sample(&pads, pad(0)), [Host(2)]);
    assert_eq!(sample(&pads, pad(0)), [Host(2)]);
    assert_eq!(sample(&pads, PadState { right_x: 0.8, ..pad(0) }), [Hid(1)]);
    assert_eq!(sample(&pads, pad(0)), [Hid(1)]);
    pads[2] = Some(pad(B));
    assert_eq!(sample(&pads, pad(A)), [Host(2)]);
    pads[2] = None; // A different idle slot remains.
    assert_eq!(sample(&pads, pad(0)), [Hid(1)]);
}

#[test]
fn explicit_modes_and_sdl_do_not_replay_auto_buttons() {
    let mut auto = AutoHid::default();
    let pads = [Some(pad(0)); PADS];
    for mode in [Mode::Native, Mode::Both, Mode::Off, Mode::Auto] {
        poll(&mut auto, Some(pad(0)), Some((1, pad(A))));
        let reports = auto.sample(mode, &pads, &[mode == Mode::Auto; PADS], |out| {
            out.extend([(1, pad(X)), (2, pad(Y))]);
        });
        if matches!(mode, Mode::Native | Mode::Both) {
            assert_eq!(reports, [(1, pad(X)), (2, pad(Y))]);
        } else {
            assert!(reports.is_empty());
        }
        for _ in 0..3 {
            assert_eq!(poll(&mut auto, Some(pad(0)), Some((1, pad(0)))), Some(pad(0)));
        }
    }
}

#[test]
fn native_takeover_stops_host_motors_once_and_respects_mute_on_fallback() {
    use MotorTarget::{Hid, Host};
    let auto = AutoHid::default();
    let mut targets = Vec::new();
    let hosts = [Host(0), Host(1), Host(2), Host(3)];
    let pads = [Some(pad(0)); PADS];
    auto.motor_targets(Mode::Off, &pads, &[], &mut targets);
    assert_eq!(targets, hosts);
    auto.motor_targets(Mode::Native, &pads, &[(1, pad(0))], &mut targets);
    assert_eq!(targets, [Hid(1)]);
    let stop = Motors::default();
    assert_eq!(updates(&hosts, &targets, None), hosts.map(|host| (host, stop)));
    assert!(updates(&targets, &targets, None).is_empty());
    auto.motor_targets(Mode::Native, &pads, &[], &mut targets);
    assert_eq!(targets, hosts);
    let mut expected = vec![(Hid(1), stop)];
    expected.extend(hosts.map(|host| (host, stop)));
    assert_eq!(updates(&[Hid(1)], &targets, Some(stop)), expected);
    auto.motor_targets(Mode::Both, &pads, &[(1, pad(0)), (2, pad(0))], &mut targets);
    assert_eq!(targets, [Host(0), Host(1), Host(2), Host(3), Hid(1), Hid(2)]);
}
