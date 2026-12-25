use super::*;

#[test]
fn loose_window_hit_shares_the_guard_and_keeps_the_copy_alive() {
    let key = (WINDOW, WINDOW);
    let windows = RwLock::new(BTreeMap::from([(key, Arc::new(AtomicUsize::new(0)))]));
    let making = Mutex::new(());
    let (held, made) = loose_window(
        &windows,
        &making,
        || Some(key),
        |s| {
            // Other lookups can proceed, but an idle sweep cannot remove it.
            assert!(windows.try_read().is_ok());
            assert!(windows.try_write().is_err());
            s.fetch_add(1, Ordering::Relaxed);
        },
        |_, _| panic!("made an existing window"),
        |_, _, _| unreachable!(),
        |_, _| panic!("invalidated on a hit"),
    )
    .unwrap();
    assert!(!made);
    assert_eq!(Arc::strong_count(&held), 2);
    let removed = windows.write().unwrap().remove(&key).unwrap();
    assert!(Arc::ptr_eq(&held, &removed));
    drop(removed);
    assert_eq!(held.load(Ordering::Relaxed), 1);
}

#[test]
fn loose_window_miss_rechecks_the_taken_gap_before_publication() {
    let base = (WINDOW, WINDOW);
    let clipped = (WINDOW, WINDOW / 2);
    let existing = Arc::new(1);
    let windows = RwLock::new(BTreeMap::from([(clipped, existing.clone())]));
    let making = Mutex::new(());
    // Model a registration in the gap between the fast read miss and the
    // serialized miss recheck. The ask is either clipped or refused.
    for after in [Some(clipped), None] {
        let first = std::cell::Cell::new(true);
        let got = loose_window(
            &windows,
            &making,
            || {
                if first.replace(false) {
                    Some(base)
                } else {
                    assert!(windows.try_write().is_err());
                    after
                }
            },
            |_| assert!(after.is_some()),
            |_, _| panic!("created from a stale key"),
            |_, _, _| unreachable!(),
            |_, _| panic!("published a stale key"),
        );
        if after.is_some() {
            let (held, made) = got.unwrap();
            assert!(!made && Arc::ptr_eq(&held, &existing));
        } else {
            assert!(got.is_none());
        }
    }
}

#[test]
fn loose_window_allocates_unlocked_and_discards_stale_key_on_retry() {
    let base = (WINDOW, WINDOW);
    let clipped = (WINDOW, WINDOW / 2);
    let windows = RwLock::new(BTreeMap::new());
    let making = Mutex::new(());
    let step = std::cell::Cell::new(0usize);
    let mut made_keys = Vec::new();
    let mut published = Vec::new();
    let (held, made) = loose_window(
        &windows,
        &making,
        || match step.get() {
            0 | 1 => {
                step.set(step.get() + 1);
                Some(base)
            }
            _ => {
                assert!(windows.try_read().is_err());
                Some(clipped)
            }
        },
        |s: &AtomicUsize| {
            s.fetch_add(1, Ordering::Relaxed);
        },
        |start, len| {
            // `windows` must be completely unlocked during allocation.
            assert!(windows.try_read().is_ok());
            assert!(windows.try_write().is_ok());
            made_keys.push((start, len));
            Some(Arc::new(AtomicUsize::new(0)))
        },
        |_, _, _| true,
        |lo, hi| {
            assert!(windows.try_read().is_err());
            published.push((lo, hi));
        },
    )
    .unwrap();
    assert!(made);
    assert_eq!(made_keys, vec![base, clipped]);
    assert_eq!(published, vec![(clipped.0, clipped.0 + clipped.1)]);
    assert!(Arc::ptr_eq(&held, &windows.read().unwrap()[&clipped]));
    assert!(!windows.read().unwrap().contains_key(&base));
    assert_eq!(held.load(Ordering::Relaxed), 1);
}

#[test]
fn loose_window_rechecks_ownership_after_a_transient_take() {
    let windows = RwLock::new(BTreeMap::new());
    let making = Mutex::new(());
    let mut attempts = 0;
    let (copy, made) = loose_window(
        &windows,
        &making,
        || Some((WINDOW, WINDOW)),
        |_| {},
        |_, _| {
            attempts += 1;
            // Only the first allocation observed a temporary GPU take.
            Some(Arc::new(attempts == 1))
        },
        |owned, _, _| !*owned,
        |_, _| {},
    ).unwrap();
    assert!(made && !*copy);
    assert_eq!(attempts, 2);
    assert_eq!(windows.read().unwrap().len(), 1);
}

#[test]
fn a_take_near_the_end_of_a_multi_grid_window_finds_it() {
    let windows = BTreeMap::from([
        ((WINDOW, WINDOW), 1),
        ((WINDOW, 2 * WINDOW), 2),
        ((3 * WINDOW, WINDOW), 3),
    ]);
    let max = AtomicU64::new(2 * WINDOW);
    let hits: Vec<_> = overlapping_windows(&windows, 2 * WINDOW + 1, 3 * WINDOW, &max)
        .map(|(_, &value)| value)
        .collect();
    assert_eq!(hits, [2]);
}

#[test]
fn loose_window_retries_after_failure_and_publishes_once_for_racing_asks() {
    let windows = RwLock::new(BTreeMap::new());
    let making = Mutex::new(());
    let key = (WINDOW, WINDOW);
    let failed = loose_window(
        &windows,
        &making,
        || Some(key),
        |_| panic!("noted a failed copy"),
        |_, _| None,
        |_, _, _| unreachable!(),
        |_, _| panic!("published a failed copy"),
    );
    assert!(failed.is_none() && windows.read().unwrap().is_empty());
    let published = AtomicUsize::new(0);
    let made_count = AtomicUsize::new(0);
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                start.wait();
                let (held, _) = loose_window(
                    &windows,
                    &making,
                    || Some(key),
                    |s: &AtomicUsize| {
                        s.fetch_add(1, Ordering::Relaxed);
                    },
                    |_, _| {
                        assert!(windows.try_read().is_ok());
                        made_count.fetch_add(1, Ordering::Relaxed);
                        Some(Arc::new(AtomicUsize::new(0)))
                    },
                    |_, _, _| true,
                    |lo, hi| {
                        assert_eq!((lo, hi), (WINDOW, 2 * WINDOW));
                        assert!(windows.try_read().is_err());
                        published.fetch_add(1, Ordering::Relaxed);
                    },
                )
                .unwrap();
                assert!(Arc::ptr_eq(&held, &windows.read().unwrap()[&key]));
            });
        }
    });
    assert_eq!(made_count.load(Ordering::Relaxed), 1);
    assert_eq!(published.load(Ordering::Relaxed), 1);
    assert_eq!(windows.read().unwrap()[&key].load(Ordering::Relaxed), 4);
}

#[test]
fn holding_entry_matches_holding_span_across_nested_buffers() {
    let mut map = BTreeMap::<(u64, usize), Entry<u32>>::new();
    let entry = |end: u64, id: u32| Entry {
        end,
        shadow: Some(id),
        taken: false,
        upload: false,
        object: None,
    };
    map.insert((0x1000, 1), entry(0x5000, 1));
    map.insert((0x2000, 2), entry(0x2800, 2));
    map.insert((0x3000, 3), entry(0x3400, 3));
    map.insert((0x6000, 4), entry(0x7000, 4));
    for (addr, end, expected) in [
        (0x1200, 0x1300, Some(((0x1000, 1), 1, 0x1000, 0x2000))),
        (0x2200, 0x2400, Some(((0x2000, 2), 2, 0x2000, 0x3000))),
        (0x2200, 0x2900, Some(((0x1000, 1), 1, 0x2800, 0x3000))),
        (0x3500, 0x4000, Some(((0x1000, 1), 1, 0x3400, 0x6000))),
        (0x6100, 0x6200, Some(((0x6000, 4), 4, 0x6000, u64::MAX))),
        (0x5000, 0x5100, None),
    ] {
        let got = holding_entry(&map, addr, end).map(|(k, e, from)| {
            (k, e.shadow.unwrap(), from, next_start_above(&map, addr))
        });
        assert_eq!(got, expected);
        assert_eq!(
            holding_span(&map, addr, end),
            expected.map(|(k, _, from, until)| (k, from, until))
        );
    }
}

#[test]
fn outside_ranges_keeps_writes_across_gaps_and_skips_nested_writes() {
    let ranges = [(2, 5), (8, 10), (12, 20), (21, 24), (30, 36)];
    let busy = vec![(31, 33), (8, 9), (3, 14), (20, 21), (15, 17), (16, 19), (23, 30), (0, 2)];
    assert_eq!(
        outside_ranges(&ranges, busy),
        [(2, 3), (14, 15), (19, 20), (21, 23), (30, 31), (33, 36)]
    );
    assert_eq!(outside_ranges(&ranges, vec![]), ranges);
    assert!(outside_ranges(&ranges, vec![(0, 40)]).is_empty());
}

#[test]
fn clip_window_to_gap_keeps_the_ask_covered_or_refuses_it() {
    // A 4 MiB window with the gap around it: unchanged.
    assert_eq!(
        clip_window_to_gap(0x1000_0000, 4 << 20, 0x1000_1000, 0x1000_2000, 0x1000_0000, 0x1040_0000),
        Some((0x1000_0000, 4 << 20))
    );
    // A taken buffer cutting the window's top: clipped, ask still covered.
    assert_eq!(
        clip_window_to_gap(0x1000_0000, 4 << 20, 0x1000_1000, 0x1000_2000, 0x1000_0000, 0x1020_0000),
        Some((0x1000_0000, 0x20_0000))
    );
    // A taken buffer raising the window's start: clipped, ask still covered.
    assert_eq!(
        clip_window_to_gap(0x1000_0000, 4 << 20, 0x1030_1000, 0x1030_2000, 0x1020_0000, 0x1040_0000),
        Some((0x1020_0000, 0x20_0000))
    );
    // The ask itself past the gap (a take raced the gap query): refused.
    assert_eq!(
        clip_window_to_gap(0x1000_0000, 4 << 20, 0x1000_1000, 0x1000_2000, 0x1020_0000, 0x1040_0000),
        None
    );
    // An empty clip: refused.
    assert_eq!(
        clip_window_to_gap(0x1000_0000, 4 << 20, 0x1000_1000, 0x1000_2000, 0x1040_0000, 0x1040_0000),
        None
    );
}

#[test]
fn element_12_alias_lines_cover_every_window_offset() {
    // 65,536 % 12 == 4: lines 0, 1 and 2 shift the grid by 0, 4 and 8.
    assert_eq!(65536 % 12, 4);
    assert_eq!(GRID12_SLACK, 2 * 65536);
    for offset in (0..4 << 20).step_by(4) {
        let line = (0..3u64).find(|&k| k * 65536 <= offset && (offset - k * 65536) % 12 == 0);
        // Past the spare lines every 4-aligned offset is on some line's grid...
        if offset >= 2 * 65536 {
            let line = line.unwrap_or_else(|| panic!("offset {offset:#x} has no 64 KiB alias line"));
            assert!(line <= 2, "offset {offset:#x} needs line {line}, the heap has 0-2");
        }
        // ...and a residue only its own line holds never needs a higher one:
        // residue 4 is line 1's, residue 8 line 2's, residue 0 line 0's.
        if offset >= 2 * 65536 {
            let want = (offset % 12) / 4;
            assert_eq!(line, Some(want), "offset {offset:#x}");
        }
    }
}
