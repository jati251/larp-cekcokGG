use super::{KillsGoOn, kills_go_on_default_for, kills_go_on_key_of, kills_go_on_takes, rdna2_device, read_kills_go_on};

const A: u64 = 0xc10e_7d95_d826_6d2a;
const B: u64 = 0x43fc_2af1_f709_20f1;

#[test]
fn by_host_exclusions_match_the_key_and_leave_explicit_choices_alone() {
    const GLASS: u64 = 0xc5d4_ff74_b695_d1f2;
    super::with_facts(super::TranslatorFacts {
        kill_exclusions: &[GLASS, 7, GLASS],
        ..Default::default()
    }, || {
        for value in [None, Some("bad")] {
            let (asked, unread) = read_kills_go_on(value);
            assert_eq!(unread.is_empty(), value.is_none());
            assert!(!kills_go_on_takes(&asked, true, true, GLASS));
            assert!(kills_go_on_takes(&asked, true, true, A));
            assert_eq!(asked.key(true).as_deref(), Some("all-but:0000000000000007,c5d4ff74b695d1f2"));
            assert_eq!(kills_go_on_key_of(false, &asked, true, true), None);
            assert_eq!(kills_go_on_key_of(true, &asked, true, false), None);
        }
        for value in ["all", "c5d4ff74b695d1f2", "rdna-exclusions"] {
            let asked = read_kills_go_on(Some(value)).0;
            assert!(kills_go_on_takes(&asked, true, true, GLASS));
            assert_eq!(asked.key(true).as_deref(), Some(value));
        }
        assert!(!KillsGoOn::None.takes(true, GLASS));
    });
}

#[test]
fn rdna_exclusions_only_change_the_five_programs_on_an_enabled_amd_host() {
    let (policy, unread) = read_kills_go_on(Some(" RDNA-exclusions "));
    assert!(unread.is_empty());
    assert_eq!(policy, KillsGoOn::RdnaExclusions);
    for hash in super::RDNA_DISCARD_PROGRAMS {
        assert!(kills_go_on_takes(&KillsGoOn::ByHost, true, true, hash));
        assert!(!kills_go_on_takes(&policy, true, true, hash));
        assert!(kills_go_on_takes(&KillsGoOn::All, true, true, hash));
        assert!(kills_go_on_takes(&KillsGoOn::Named(vec![hash]), true, true, hash));
    }
    let other = A + 1;
    assert!(kills_go_on_takes(&policy, true, true, other));
    assert!(!kills_go_on_takes(&policy, true, false, other));
    assert!(!kills_go_on_takes(&policy, false, true, other));
    assert_eq!(kills_go_on_key_of(true, &policy, true, true).as_deref(), Some("rdna-exclusions"));
    assert_eq!(kills_go_on_key_of(false, &policy, true, true), None);
    assert_eq!(kills_go_on_key_of(true, &policy, false, true), None);
    assert_eq!(kills_go_on_key_of(true, &policy, true, false), None);
}

/// `LARP_KILLS_GO_ON` unset takes every program on an AMD host (but an RX 6000 one), and
/// the cache keys `all` there. `0` and its other words take none and are in no key, so a
/// run with them is translated as before the form. A list takes the programs it names.
#[test]
fn kills_go_on_is_an_amd_hosts_default_and_zero_turns_it_off() {
    for unset in [None, Some(""), Some("  ")] {
        let (asked, unread) = read_kills_go_on(unset);
        assert_eq!(asked, KillsGoOn::ByHost, "{unset:?}");
        assert!(unread.is_empty(), "{unset:?}");
        assert!(kills_go_on_takes(&asked, true, true, A) && kills_go_on_takes(&asked, true, true, B), "{unset:?}");
        assert_eq!(asked.key(true).as_deref(), Some("all"), "{unset:?}");
    }
    for off in ["0", "off", " NONE ", "false", "no"] {
        let (asked, unread) = read_kills_go_on(Some(off));
        assert_eq!(asked, KillsGoOn::None, "{off:?}");
        assert!(unread.is_empty(), "{off:?}");
        for (host, default) in [(false, false), (true, false), (true, true)] {
            assert!(
                !kills_go_on_takes(&asked, host, default, A) && !kills_go_on_takes(&asked, host, default, B),
                "{off:?} host={host} default={default}"
            );
            assert_eq!(asked.key(default), None, "{off:?} default={default}");
        }
    }
    let (asked, _) = read_kills_go_on(Some("0xC10E7D95D8266D2A"));
    assert_eq!(asked, KillsGoOn::Named(vec![A]));
    assert!(kills_go_on_takes(&asked, true, true, A) && !kills_go_on_takes(&asked, true, true, B));
    let (asked, _) = read_kills_go_on(Some(" C10E7D95D8266D2A , 0x43fc2af1f70920f1,c10e7d95d8266d2a,"));
    assert_eq!(asked, KillsGoOn::Named(vec![B, A]));
    for all in ["1", "on", "All", " YES ", "all,c10e7d95d8266d2a", "yes,0x43fc2af1f70920f1"] {
        assert_eq!(read_kills_go_on(Some(all)).0, KillsGoOn::All, "{all:?}");
    }
}

/// `LARP_KILLS_GO_ON` picks among the programs `LARP_NO_LIVE_QUADS` takes. Where that takes
/// none (`LARP_NO_LIVE_QUADS=0`) no translation changes with it, so the cache's key has
/// nothing of it, unset or set: setting it there translates no shader again. Where
/// `LARP_NO_LIVE_QUADS` is on, the key is the switch as read.
#[test]
fn kills_go_on_is_in_no_key_where_no_live_quads_takes_no_program() {
    let read = |value: Option<&str>| read_kills_go_on(value).0;
    let key = |no_live: bool, value: Option<&str>, host: bool| kills_go_on_key_of(no_live, &read(value), host, host);
    for value in [None, Some("all"), Some("0"), Some("c10e7d95d8266d2a"), Some("of")] {
        assert_eq!(key(false, value, true), None, "{value:?}");
    }
    assert_eq!(key(true, None, true).as_deref(), Some("all"));
    assert_eq!(key(true, Some("all"), true).as_deref(), Some("all"));
    assert_eq!(key(true, Some("0"), true), None);
    let list = key(true, Some("c10e7d95d8266d2a,0x43FC2AF1F70920F1"), true);
    assert_eq!(list.as_deref(), Some("43fc2af1f70920f1,c10e7d95d8266d2a"));
    for value in [None, Some("all"), Some("c10e7d95d8266d2a")] {
        assert_eq!(key(true, value, false), None, "{value:?}");
    }
}

/// On an RX 6000 card (RDNA 2) the form is not confirmed: unset takes no program there and
/// the cache's key has nothing of it, so the translations are the ones from before the form.
/// Asked for there (`all`, a list), it is taken as on another AMD card.
#[test]
fn kills_go_on_is_off_on_rdna2_unless_asked_for() {
    let read = |value: Option<&str>| read_kills_go_on(value).0;
    assert!(kills_go_on_default_for(true, false));
    assert!(!kills_go_on_default_for(true, true));
    assert!(!kills_go_on_default_for(false, false) && !kills_go_on_default_for(false, true));
    let default = kills_go_on_default_for(true, true);
    let key = |value: Option<&str>| kills_go_on_key_of(true, &read(value), true, default);
    for value in [None, Some(""), Some("0"), Some("of")] {
        assert_eq!(key(value), None, "{value:?}");
        assert!(!kills_go_on_takes(&read(value), true, default, A), "{value:?}");
    }
    assert_eq!(key(Some("all")).as_deref(), Some("all"));
    assert_eq!(key(Some("1")).as_deref(), Some("all"));
    assert_eq!(key(Some("c10e7d95d8266d2a")).as_deref(), Some("c10e7d95d8266d2a"));
    // What the key says is what is taken.
    for (value, takes) in [(None, false), (Some("0"), false), (Some("all"), true), (Some("c10e7d95d8266d2a"), true)] {
        assert_eq!(kills_go_on_takes(&read(value), true, default, A), takes, "{value:?}");
        assert_eq!(key(value).is_some(), takes, "{value:?}");
    }
    assert!(!kills_go_on_takes(&read(Some("c10e7d95d8266d2a")), true, default, B));
}

/// `LARP_KILLS_GO_ON` is for an AMD card: on another host it takes no program, unset and
/// `all` included, so the translations of that host are the ones it has without the form.
#[test]
fn kills_go_on_takes_programs_on_an_amd_host_only() {
    for value in [None, Some("all"), Some("1"), Some("c10e7d95d8266d2a"), Some("all,c10e7d95d8266d2a")] {
        let (asked, _) = read_kills_go_on(value);
        assert!(kills_go_on_takes(&asked, true, true, A), "{value:?}");
        for default in [false, true] {
            assert!(
                !kills_go_on_takes(&asked, false, default, A) && !kills_go_on_takes(&asked, false, default, B),
                "{value:?}"
            );
        }
    }
}

/// A value of `LARP_KILLS_GO_ON` with an entry that is no hash (a mistyped `off` too) is
/// read as unset, so an AMD host keeps its default, and the entry is named as written for
/// the log: the mistake is not passed over in silence.
#[test]
fn kills_go_on_names_the_entries_it_did_not_read() {
    for (value, entry) in [("of", "of"), ("c10e7d95d8266d2a, XYZ", "XYZ"), ("c10e7d95", "c10e7d95")] {
        let (asked, unread) = read_kills_go_on(Some(value));
        assert_eq!(asked, KillsGoOn::ByHost, "{value:?}");
        assert_eq!(unread, [entry], "{value:?}");
        assert!(kills_go_on_takes(&asked, true, true, A) && !kills_go_on_takes(&asked, false, true, A), "{value:?}");
    }
    let (asked, unread) = read_kills_go_on(Some("all,Junk"));
    assert_eq!(asked, KillsGoOn::All);
    assert_eq!(unread, ["Junk"]);
}

/// RX 6000 cards by their device ids, and the cards beside them that are not.
#[test]
fn rdna2_cards_are_told_by_device_id() {
    // RX 6950 XT, 6900 XT, 6800 (Navi 21); 6700 XT (Navi 22); 6600 XT, 6600 (Navi 23);
    // 6500 XT, 6400 (Navi 24); the ends of the ranges.
    for rdna2 in [0x73A5, 0x73BF, 0x73AB, 0x73DF, 0x73FF, 0x73EF, 0x743F, 0x7422, 0x73A0, 0x7420] {
        assert!(rdna2_device(rdna2), "{rdna2:#06x}");
    }
    // RX 5700 XT (RDNA 1), 7900 XTX, 7800 XT, 7600 (RDNA 3), 9070 XT (RDNA 4), Raphael's
    // graphics; the ids just outside the ranges.
    for other in [0x731F, 0x744C, 0x747E, 0x7480, 0x73F0, 0x7550, 0x164E, 0x739F, 0x7400, 0x741F, 0x7440] {
        assert!(!rdna2_device(other), "{other:#06x}");
    }
}
