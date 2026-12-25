use std::sync::Arc;

use super::{Mirrored, Picked, Picks, View};

fn snap_sorted(picks: &mut Picks<u32>) -> Vec<(u32, u64, u64)> {
    let mut out: Vec<(u32, u64, u64)> =
        picks.published_spans().iter().map(|(s, from, to)| (**s, *from, *to)).collect();
    out.sort_unstable();
    out
}

fn expected_from_slots(picks: &Picks<u32>) -> Vec<(u32, u64, u64)> {
    let mut by_id: std::collections::BTreeMap<u32, (u64, u64)> = Default::default();
    for picked in picks.slots.values() {
        if let Some((shadow, from, to)) = &picked.copy {
            by_id
                .entry(**shadow)
                .and_modify(|(min_f, max_t)| {
                    *min_f = (*min_f).min(*from);
                    *max_t = (*max_t).max(*to);
                })
                .or_insert((*from, *to));
        }
    }
    by_id.into_iter().map(|(id, (f, t))| (id, f, t)).collect()
}

#[test]
fn joined_reuses_change_storage_and_keeps_gaps() {
    let changes = vec![
        (20, u64::MAX),
        (8, 10),
        (0, 4),
        (1, 2),
        (4, 8),
        (0, 4),
        (19, 21),
    ];
    let storage = changes.as_ptr();
    let joined = super::joined(changes);
    assert_eq!(joined, [(0, 10), (19, u64::MAX)]);
    assert_eq!(joined.as_ptr(), storage);
}

#[test]
fn bucketed_changes_match_a_full_scan_without_duplicate_slots() {
    let b = 1u64 << super::WATCH_BUCKET_SHIFT;
    let points = [0, 1, b - 3, b - 1, b, b + 2, b + 4, 2 * b + 1, 4 * b, 4 * b + 1, u64::MAX - 1, u64::MAX];
    let mut picks = Picks::<()>::default();
    let mut watches = Vec::new();
    for (i, &from) in points.iter().enumerate() {
        for &to in &points[i + 1..] {
            watches.push((from, to));
        }
    }
    watches.push((b - 1, b + 2));
    for (slot, &watch) in watches.iter().enumerate() {
        picks.update(slot as u32, Some(Picked { copy: None, watch, entry: None }));
    }

    // Each subset of the intervals between the endpoints is one pass.
    for mask in 0..1usize << (points.len() - 1) {
        let changes = super::joined(
            points.windows(2)
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, w)| (w[0], w[1]))
                .collect(),
        );
        let mut slots = vec![u32::MAX];
        picks.slots_meeting(&changes, &mut slots);
        let mut expected = vec![u32::MAX];
        for (slot, &(a, b)) in watches.iter().enumerate() {
            if changes.iter().any(|&(from, to)| a < to && b > from) {
                expected.push(slot as u32);
            }
        }
        slots[1..].sort_unstable();
        assert_eq!(slots, expected, "changes {changes:?}");
    }
}

#[test]
fn spatial_watches_cover_boundaries_and_keep_shared_ranges_until_the_last_slot() {
    let mut picks = Picks::<()>::default();
    let bucket = 1 << super::WATCH_BUCKET_SHIFT;
    let across = (bucket - 8, bucket + 8);
    for (slot, watch) in [(0, across), (1, across), (2, (0, super::WATCH_LARGE + 1)), (3, (bucket + 8, bucket + 16))] {
        picks.update(slot, Some(Picked { copy: None, watch, entry: None }));
    }

    let mut matching = Vec::new();
    picks.slots_meeting(&[(bucket - 3, bucket - 2), (bucket, bucket + 8)], &mut matching);
    matching.sort_unstable();
    assert_eq!(matching, [0, 1, 2]);

    picks.update(0, None);
    matching.clear();
    picks.slots_meeting(&[(bucket, bucket + 1)], &mut matching);
    matching.sort_unstable();
    assert_eq!(matching, [1, 2]);

    picks.update(1, None);
    picks.update(2, None);
    matching.clear();
    picks.slots_meeting(&[(bucket - 3, bucket + 8)], &mut matching);
    assert!(matching.is_empty());
    assert!(picks.large_watches.is_empty());
    assert_eq!(picks.by_bucket.len(), 1);
}

#[test]
fn watch_slots_preserve_order_and_release_the_tree_after_sharing() {
    use super::WatchSlots;

    let mut slots = WatchSlots::new(u32::MAX);
    let mut expected = std::collections::BTreeSet::from([u32::MAX]);
    let mut out = Vec::new();
    // Visit every ID twice, including duplicates at the promotion thresholds.
    for i in 0..80 {
        let slot = i * 37 % 80;
        slots.insert(slot);
        slots.insert(slot);
        expected.insert(slot);
        out.clear();
        slots.append_to(&mut out);
        assert!(out.iter().copied().eq(expected.iter().copied()));
        match expected.len() {
            ..=7 => assert!(matches!(slots, WatchSlots::Inline { .. })),
            8..=64 => assert!(matches!(slots, WatchSlots::Shared(_))),
            _ => assert!(matches!(slots, WatchSlots::Tree(_))),
        }
    }
    for slot in 0..80 {
        assert!(!slots.remove(slot));
        assert!(!slots.remove(slot));
        expected.remove(&slot);
        out.clear();
        slots.append_to(&mut out);
        assert!(out.iter().copied().eq(expected.iter().copied()));
    }
    assert!(matches!(slots, WatchSlots::Inline { .. }));
    assert!(slots.remove(u32::MAX));
    out.clear();
    slots.append_to(&mut out);
    assert!(out.is_empty());
}

#[test]
fn changed_watches_match_a_full_scan_while_slots_move_between_ranges() {
    let mut picks = Picks::<()>::default();
    let edge = 1 << super::WATCH_BUCKET_SHIFT;
    let ranges = [
        (0, 32),
        (edge - 8, edge + 8),
        (edge, edge + 16),
        (4, super::WATCH_LARGE + 5),
    ];
    let mut expected = [None; 80];
    let mut found = Vec::new();
    for round in 0..5 {
        for i in 0..expected.len() {
            let slot = i * 17 % expected.len();
            let next = match round {
                0 => Some(ranges[0]),
                1 | 3 => Some(ranges[(slot + round) % ranges.len()]),
                2 if slot < 4 => expected[slot],
                _ => None,
            };
            expected[slot] = next;
            picks.update(slot as u32, next.map(|watch| Picked { copy: None, watch, entry: None }));

            for changes in [
                &[(0, 4)][..],
                &[(edge, edge + 1)],
                &[(7, 16), (edge - 1, edge + 16)],
            ] {
                let wanted: Vec<_> = expected
                    .iter()
                    .enumerate()
                    .filter_map(|(id, watch)| {
                        watch
                            .filter(|&(a, b)| changes.iter().any(|&(l, r)| a < r && l < b))
                            .map(|_| id as u32)
                    })
                    .collect();
                found.clear();
                picks.slots_meeting(changes, &mut found);
                found.sort_unstable();
                assert_eq!(found, wanted);
            }
        }
    }
    assert!(picks.by_watch.is_empty());
    assert!(picks.by_bucket.is_empty());
    assert!(picks.large_watches.is_empty());
}

#[test]
fn held_pick_keeps_its_span_and_skips_the_sweep_until_drain() {
    let mut picks = Picks::<u32>::default();
    picks.update(7, Some(Picked { copy: Some((Arc::new(1), 100, 200)), watch: (80, 256), entry: Some(3) }));
    let spans = picks.published_spans();
    for _ in 0..3 {
        picks.refresh(7, Mirrored::Held, |_, _| panic!("a held slot must skip inspection"));
        assert!(Arc::ptr_eq(&spans, &picks.published_spans()));
        assert_eq!(picks.views, 1);
        assert!(picks.by_entry.contains(&(3, 7)));
        let mut matching = Vec::new();
        picks.slots_meeting(&[(80, 81)], &mut matching);
        assert_eq!(matching, [7]);
    }

    picks.refresh(7, Mirrored::Resolved(None), |_, view| {
        assert!(view.is_none());
        None
    });
    assert_eq!(picks.views, 0);
    assert!(picks.slots.is_empty());
    assert!(picks.by_entry.is_empty());
    assert!(picks.by_watch.is_empty());
    assert!(picks.by_bucket.is_empty());
    assert!(picks.published_spans().is_empty());
}

#[test]
fn held_pick_replaced_when_slot_reused_before_next_pass() {
    let mut picks = Picks::<u32>::default();
    picks.update(7, Some(Picked { copy: Some((Arc::new(1), 100, 200)), watch: (80, 256), entry: Some(3) }));
    picks.refresh(7, Mirrored::Held, |_, _| panic!("a held slot must skip inspection"));
    // The drain and the following write can name the same slot in a single batch.
    picks.refresh(7, Mirrored::Resolved(Some(View::Constant(512, 64))), |_, view| {
        assert!(view.is_some());
        Some(Picked { copy: Some((Arc::new(2), 512, 576)), watch: (512, 576), entry: Some(4) })
    });
    assert_eq!(snap_sorted(&mut picks), [(2, 512, 576)]);
    assert!(!picks.by_entry.contains(&(3, 7)));
    assert!(picks.by_entry.contains(&(4, 7)));
    assert!(!picks.by_watch.contains_key(&(80, 256)));
}

#[test]
fn picks_cached_spans_skip_rebuild_on_unchanged_and_interior_updates() {
    let mut picks = Picks::<u32>::default();
    let a = Arc::new(1u32);
    let b = Arc::new(2u32);

    picks.update(0, Some(Picked { copy: Some((a.clone(), 100, 500)), watch: (100, 500), entry: Some(10) }));
    picks.update(1, Some(Picked { copy: Some((a.clone(), 200, 400)), watch: (200, 400), entry: Some(11) }));
    picks.update(2, Some(Picked { copy: Some((b.clone(), 0, 64)), watch: (0, 64), entry: None }));

    let first = picks.published_spans();
    assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
    assert_eq!(snap_sorted(&mut picks), vec![(1, 100, 500), (2, 0, 64)]);

    picks.update(0, Some(Picked { copy: Some((a.clone(), 100, 500)), watch: (100, 500), entry: Some(10) }));
    picks.update(99, None);
    let second = picks.published_spans();
    assert!(Arc::ptr_eq(&first, &second));

    picks.update(1, Some(Picked { copy: Some((a.clone(), 250, 350)), watch: (250, 350), entry: Some(11) }));
    let third = picks.published_spans();
    assert!(Arc::ptr_eq(&first, &third));
    assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));

    picks.update(1, Some(Picked { copy: Some((a.clone(), 50, 600)), watch: (50, 600), entry: Some(11) }));
    let fourth = picks.published_spans();
    assert!(!Arc::ptr_eq(&first, &fourth));
    assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
    assert_eq!(snap_sorted(&mut picks), vec![(1, 50, 600), (2, 0, 64)]);

    picks.update(1, None);
    assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
    assert_eq!(snap_sorted(&mut picks), vec![(1, 100, 500), (2, 0, 64)]);

    picks.update(2, None);
    assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
    assert_eq!(snap_sorted(&mut picks), vec![(1, 100, 500)]);
    assert_eq!(picks.views, 1);

    picks.update(0, None);
    assert_eq!(snap_sorted(&mut picks), Vec::<(u32, u64, u64)>::new());
    assert_eq!(picks.views, 0);
    assert!(picks.by_entry.is_empty());
    assert!(picks.by_watch.is_empty());
    assert!(picks.by_bucket.is_empty());
    assert!(picks.large_watches.is_empty());
}

#[test]
fn picks_cached_spans_match_recomputation_across_churn() {
    let mut picks = Picks::<u32>::default();
    let copies: Vec<Arc<u32>> = (0..8u32).map(Arc::new).collect();
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        state >> 32
    };

    for _ in 0..2_000 {
        let slot = (next() % 64) as u32;
        let op = next() % 5;
        let now = if op == 0 {
            None
        } else if op == 1 {
            Some(Picked { copy: None, watch: (0x1000, 0x2000), entry: Some(slot % 16) })
        } else {
            let c = &copies[(next() % copies.len() as u64) as usize];
            let from = (next() % 16) * 64;
            let len = ((next() % 16) + 1) * 64;
            Some(Picked {
                copy: Some((c.clone(), from, from + len)),
                watch: (from, from + len),
                entry: (next() % 2 == 0).then_some(slot % 16),
            })
        };
        picks.update(slot, now);
        assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
    }
}

#[test]
fn invalidating_spans_releases_the_cache_reference_but_preserves_active_readers() {
    let mut picks = Picks::<u32>::default();
    let copy = Arc::new(1);
    let weak = Arc::downgrade(&copy);
    picks.update(0, Some(Picked { copy: Some((copy, 10, 20)), watch: (10, 20), entry: None }));

    let reader = picks.published_spans();
    picks.update(0, None);
    assert_eq!(*reader[0].0, 1);
    drop(reader);
    assert_eq!(weak.strong_count(), 0, "the invalidated cache still owns the removed copy");
}
