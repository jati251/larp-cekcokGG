use super::shown_from_levels;
use super::{NEVER_READ, NONE_THERE, WATCH_MOST, Watches, first_complete, make_shape, retry_needed};

#[test]
fn every_permanent_watch_including_late_tail_is_polled_within_one_rotation() {
    // A linear texture whose coarse levels arrive ahead of the top mip.
    let key = [3, 0, 0, 0, 1024, 0, 1024, 0x70001, 28, 1, 0, 1, 0, 0];
    let shape = make_shape(&key, 0, false).unwrap();
    let coarse = shape.layout.bytes_from(1);
    let present = first_complete(&shape, |at, len| at + len <= coarse);
    assert_eq!(present, 1);
    assert!(!retry_needed(NEVER_READ, 0, || unreachable!()));
    assert!(!retry_needed(present, 1, || unreachable!()));
    for n in [257usize, 513] {
        let mut watches = Watches::new();
        for i in 1..=n as u64 {
            watches.arm(i, i);
        }
        for late in [false, true] {
            let mut seen = std::collections::BTreeSet::new();
            let mut retries = Vec::new();
            for _ in 0..n.div_ceil(WATCH_MOST) {
                let batch = watches.batch();
                let unique: std::collections::BTreeSet<_> = batch.iter().map(|p| p.0).collect();
                assert_eq!((unique.len(), batch.len()), (WATCH_MOST, WATCH_MOST));
                for (address, _) in batch {
                    seen.insert(address);
                    let bytes = if late && address == n as u64 { shape.layout.size } else { coarse };
                    if retry_needed(present, 0, || first_complete(&shape, |at, len| at + len <= bytes)) {
                        retries.push(address);
                        assert_ne!(shown_from_levels(0, present, 7), shown_from_levels(0, 0, 7));
                    }
                }
            }
            assert_eq!(seen.len(), n);
            assert_eq!(retries.contains(&(n as u64)), late);
            assert!(retries.iter().all(|&a| a == n as u64));
        }
    }
}

#[test]
fn cancellation_replacement_and_rearm_survive_stale_completion() {
    let mut watches = Watches::new();
    watches.arm(0, 1);
    watches.arm(u64::MAX, 2);
    let batch = watches.batch();
    assert_eq!(batch.len(), 2);
    watches.finish(0, batch[0].1);
    assert!(!watches.entries.contains_key(&0));
    watches.arm(0, 3);
    watches.arm(u64::MAX, 2);
    for (address, old) in batch {
        watches.finish(address, old);
    }
    assert_eq!(watches.entries[&0].serial, 3);
    assert_eq!(watches.entries[&u64::MAX].serial, 2);
    assert_eq!(watches.batch().len(), 2);
}

#[test]
fn rearm_if_advances_matching_watch_without_overwriting_newer_arm() {
    let mut watches = Watches::new();
    watches.arm(0x1000, 1);
    let original = watches.batch()[0].1;
    // Same-entry serial bump: rearm_if advances serial and generation.
    watches.rearm_if(0x1000, original, 2);
    let updated = watches.entries[&0x1000];
    assert_eq!(updated.serial, 2);
    assert_ne!(updated.generation, original.generation);
    // Stale finish from the earlier batch does not drop the re-armed watch.
    watches.finish(0x1000, original);
    assert_eq!(watches.entries.get(&0x1000), Some(&updated));
    // If a newer arm arrives, a stale rearm_if leaves it untouched.
    watches.arm(0x1000, 5);
    let newer = watches.entries[&0x1000];
    watches.rearm_if(0x1000, updated, 3);
    assert_eq!(watches.entries.get(&0x1000), Some(&newer));
}

#[test]
fn views_start_at_the_first_level_with_bytes() {
    // All there, or not read yet: the levels the view holds.
    assert_eq!(shown_from_levels(0, 0, 12), 0);
    assert_eq!(shown_from_levels(2, NEVER_READ, 12), 2);
    // Not even the smallest level: as before (nothing coarser to show).
    assert_eq!(shown_from_levels(2, NONE_THERE, 12), 2);
    // Finer levels lacking: from the first one with bytes.
    assert_eq!(shown_from_levels(0, 3, 12), 3);
    assert_eq!(shown_from_levels(2, 11, 12), 11);
    // Past the host texture's levels: as before.
    assert_eq!(shown_from_levels(2, 12, 12), 2);
}
