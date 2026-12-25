use std::collections::BTreeMap;

use super::{collect_slots_showing, distinct_handles};

#[test]
fn drain_requests_are_distinct_in_first_seen_order_only_within_one_drain() {
    let mut mirrors = vec![5, 2, 5, 3];
    let mut remakes = vec![2, 7, 3, 7];
    super::distinct_drain_requests(&mut mirrors, &mut remakes);
    assert_eq!(mirrors, [5]);
    assert_eq!(remakes, [2, 7, 3]);

    let mut ordered = vec![0, 0, 4, 6, 6, 8];
    distinct_handles(&mut ordered, None);
    assert_eq!(ordered, [0, 4, 6, 8]);

    let mut next = vec![7, 5, 7];
    distinct_handles(&mut next, None);
    assert_eq!(next, [7, 5]);

    let mut burst = (0..6904).map(|i| i % 2048).collect::<Vec<u64>>();
    let mut more = vec![2047, 3072, 0, 4096, 3072];
    distinct_handles(&mut burst, Some(&mut more));
    assert!(burst.into_iter().eq(0..2048));
    assert_eq!(more, [3072, 4096]);
}

#[test]
fn collects_distinct_slots_across_addresses_and_skips_duplicates() {
    let mut by_address: BTreeMap<u64, Vec<(u64, ())>> = BTreeMap::new();
    by_address.insert(0x1000, vec![(11, ()), (12, ())]);
    by_address.insert(0x2000, vec![(12, ()), (13, ())]);
    by_address.insert(0x3000, vec![(14, ())]);

    // Duplicate address 0x1000 and shared slot 12 are each emitted once,
    // preserving first-seen order; missing address 0x9999 is ignored.
    // (larpcity/larp#5399)
    let slots = collect_slots_showing(&[0x1000, 0x9999, 0x2000, 0x1000], &by_address);
    assert_eq!(slots, vec![11, 12, 13]);
    assert!(collect_slots_showing(&[], &by_address).is_empty());
}
