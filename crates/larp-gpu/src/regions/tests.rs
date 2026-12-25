use super::*;
use std::sync::{Arc, Barrier, mpsc};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn reservation_labels_match_only_the_wc_tuple_and_coherent_bit() {
    assert!(is_wc_heap(0x2000_3000, 0x283, 0x2404));
    assert!(!is_wc_heap(0x2000_2000, 0x283, 0x2404));
    assert!(!is_wc_heap(0x2000_3000, 0x183, 0x2404));
    assert!(!is_wc_heap(0x2000_3000, 0x283, 0x2004));
    assert!(!is_coherent(0x2404));
    assert!(!is_coherent(!0x2_0000));
    assert!(is_coherent(0x2_0000));
    assert!(is_coherent(0x2_2004));
    assert!(is_coherent(u32::MAX));
}

#[test]
fn range_set_matches_reservation_vector_after_each_insert() {
    fn check<const N: usize>() {
        let set = RangeSet::<N>::new();
        let mut old = Vec::<(usize, usize)>::new();
        let max = usize::MAX;
        let inputs = [
            (12, 0), (max - 1, 2), (16, 8), (16, 8), (18, 2), (24, 8),
            (20, 8), (12, 8), (8, 32), (0, 4), (max - 8, 8), (max, 1),
        ];
        for (base, len) in inputs {
            let insert = len != 0 && base.checked_add(len).is_some_and(|end| {
                !old.iter().any(|&(b, n)| b <= base && end <= b + n)
            });
            assert_eq!(set.add(base, len), insert, "add({base}, {len})");
            if insert {
                old.push((base, len));
            }
            assert!(set.ranges().eq(old.iter().map(|&(b, n)| (b, b + n))));
            for at in (0..=41).chain(max - 9..=max) {
                for len in [0, 1, 2, 4, 8, 9, 16, 32, max] {
                    let end = at.saturating_add(len.max(1));
                    let inside = old.iter().any(|&(b, n)| b <= at && end <= b + n);
                    let meets = old.iter().any(|&(b, n)| b < end && at < b + n);
                    assert_eq!(set.contains(at, len), inside, "contains({at}, {len})");
                    assert_eq!(set.meets(at, len), meets, "meets({at}, {len})");
                }
            }
            let windows = [(0, max), (14, 30), (21, 23), (24, 24), (32, 16), (max - 4, max)];
            for (from, to) in windows {
                let mut expected = Vec::new();
                for &(b, n) in &old {
                    let clipped = (from.max(b), to.min(b + n));
                    if clipped.0 < clipped.1 {
                        expected.push(clipped);
                    }
                }
                expected.sort_unstable();
                assert_eq!(set.parts(from, to), expected);
            }
        }
    }
    check::<1>();
    check::<2>();
    check::<8>();
}

#[test]
fn range_set_allocates_only_on_new_page_boundaries() {
    let set = RangeSet::<8>::new();
    for count in 1..=17 {
        let base = count * 16;
        assert!(set.add(base, 8));
        assert!(!set.add(base + 1, 7));
        assert_eq!(set.ranges().len(), count);
        assert!(set.contains(16, 8));
        assert!(set.contains(base, 8));
        assert!(!set.meets(base + 8, 8));
        let mut page = &set.first;
        for _ in 0..(count - 1) / 8 {
            page = page.next.get().unwrap();
        }
        assert!(page.next.get().is_none(), "extra page at {count}");
        assert!(set.ranges().eq((1..=count).map(|i| (16 * i, 16 * i + 8))));
    }
}

#[test]
fn range_set_readers_ignore_unpublished_page_and_partial_pair() {
    let set = Arc::new(RangeSet::<1>::new());
    assert!(set.add(10, 10));
    let before = set.ranges();
    let writer = set.writer.lock().unwrap();
    let page = set.first.next.get_or_init(|| Box::new(Page::new()));
    let slot = &page.slots[0];
    let check_reader = |published: bool| {
        let start = Arc::new(Barrier::new(2));
        let (ready, reader) = (start.clone(), set.clone());
        let (tx, rx) = mpsc::sync_channel(1);
        let thread = std::thread::spawn(move || {
            ready.wait();
            assert!(reader.contains(10, 10));
            assert_eq!(reader.meets(20, 30), published);
            assert_eq!(reader.contains(40, 10), published);
            assert!(!reader.contains(60, 1));
            tx.send(reader.parts(0, 100)).unwrap();
        });
        start.wait();
        let expected = if published { &[(10, 20), (40, 50)][..] } else { &[(10, 20)][..] };
        assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), expected);
        thread.join().unwrap();
    };
    check_reader(false); // The link alone cannot extend the prefix.
    // Simulate a stale end left by an interrupted append. Combining it
    // with the new base would incorrectly cover address 60.
    slot.1.store(100, Relaxed);
    slot.0.store(40, Relaxed);
    check_reader(false);
    slot.1.store(50, Relaxed);
    check_reader(false);
    set.published.store(2, Release);
    drop(writer);
    assert!(before.eq([(10, 20)]));
    check_reader(true);
}

#[test]
fn range_set_recovers_from_poison_before_publication() {
    let set = RangeSet::<1>::new();
    assert!(set.add(10, 10));
    let interrupted = std::panic::catch_unwind(|| {
        let _writer = set.writer.lock().unwrap();
        let page = set.first.next.get_or_init(|| Box::new(Page::new()));
        page.slots[0].0.store(30, Relaxed);
        page.slots[0].1.store(100, Relaxed);
        panic!("interrupted before publishing");
    });
    assert!(interrupted.is_err() && set.writer.is_poisoned());
    assert!(set.ranges().eq([(10, 20)]));
    assert!(set.add(50, 10));
    assert!(!set.add(51, 1));
    assert!(set.ranges().eq([(10, 20), (50, 60)]));
    assert!(!set.meets(60, 40));
}

#[test]
fn range_set_concurrent_prefixes_are_complete_and_monotonic() {
    const READERS: usize = 4;
    const ROUNDS: usize = 128;
    let set = Arc::new(RangeSet::<2>::new());
    let start = Arc::new(Barrier::new(READERS + 2));
    let (tx, rx) = mpsc::sync_channel(READERS + 2);
    let mut threads = Vec::new();
    // Each round both writers try the same interval, then add distinct
    // partial overlaps. All intervals have equal length, so only identical
    // attempts can be rejected, regardless of the order of the two lanes.
    let mut oracle = Vec::new();
    for i in 1..=ROUNDS {
        for offset in [0, 4, 8] {
            let base = i * 32 + offset;
            oracle.push((base, base + 16));
        }
    }
    for lane in [4, 8] {
        let (set, start, tx) = (set.clone(), start.clone(), tx.clone());
        threads.push(std::thread::spawn(move || {
            start.wait();
            let mut wins = 0;
            for i in 1..=ROUNDS {
                let base = i * 32;
                wins += usize::from(set.add(base, 16));
                if i == 1 {
                    start.wait();
                }
                assert!(set.add(base + lane, 16));
            }
            tx.send(wins).unwrap();
        }));
    }
    for _ in 0..READERS {
        let (set, start, tx) = (set.clone(), start.clone(), tx.clone());
        let oracle = oracle.clone();
        threads.push(std::thread::spawn(move || {
            let mut prior = Vec::new();
            let mut seen = vec![false; oracle.len()];
            let deadline = std::time::Instant::now() + TIMEOUT;
            start.wait();
            // Capture an initial prefix before either writer can proceed
            // beyond the first identical insert.
            let first = set.ranges();
            start.wait();
            let mut prefix: Vec<_> = first.collect();
            assert!(prefix.len() <= 1);
            loop {
                assert!(prefix.starts_with(&prior));
                for pair in &prefix[prior.len()..] {
                    let index = oracle.binary_search(pair).expect("torn or missing pair");
                    assert!(!seen[index], "duplicate reservation");
                    seen[index] = true;
                    if index % 3 != 0 {
                        assert!(seen[index - index % 3], "missing shared interval");
                        if index >= 3 {
                            assert!(seen[index - 3], "missing predecessor");
                        }
                    }
                }
                if prefix.len() == oracle.len() {
                    break;
                }
                prior = prefix;
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
                prefix = set.ranges().collect();
            }
            tx.send(0).unwrap();
        }));
    }
    drop(tx);
    let wins: usize = (0..threads.len()).map(|_| rx.recv_timeout(TIMEOUT).unwrap()).sum();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(wins, ROUNDS);
    assert_eq!(set.parts(0, usize::MAX), oracle);
}

#[test]
fn taken_epoch_advances_on_take_and_release() {
    let base = usize::MAX - 0x40_0000;
    let mut epoch = taken_epoch();
    for start in [base, base + 0x2000, base + 0x1000] {
        assert!(take(start, 0x100));
        assert_ne!(taken_epoch(), epoch);
        epoch = taken_epoch();
    }
    // Removing the interior range leaves both outer bounds unchanged.
    // Releasing the last one clears the taken span.
    for start in [base + 0x1000, base, base + 0x2000] {
        assert!(untake(start));
        assert_ne!(taken_epoch(), epoch);
        epoch = taken_epoch();
    }
}

#[test]
fn owned_index_pool_taken_and_bounds_exactness() {
    let idx = OwnedIndex::new();
    let mut reference: BTreeMap<usize, (usize, Owner)> = BTreeMap::new();

    let check_all = |idx: &OwnedIndex, reference: &BTreeMap<usize, (usize, Owner)>| {
        let probes = [
            (0x0000usize, 0x100usize),
            (0x0FFF, 1),
            (0x1000, 0),
            (0x1000, 0x1000),
            (0x1800, 0x1000),
            (0x2000, 0),
            (0x2000, 0x1000),
            (0x2800, 0x1000),
            (0x3000, 0x1000),
            (0x4000, 0x1000),
            (0x4FFF, 1),
            (0x5000, 0x1000),
            (0x5800, 0x0800),
            (0x5800, 0x0801),
            (0x6000, 0x1000),
            (0x7000, 0x1000),
            (0x8000, 0x1000),
            (usize::MAX - 0x10, 0x10),
            (usize::MAX - 1, 1),
            (usize::MAX, 0),
            (usize::MAX, 1),
        ];
        for &(at, len) in &probes {
            let end = at.saturating_add(len.max(1));
            let ref_owned = reference.range(..=at).next_back().is_some_and(|(_, v)| end <= v.0);
            let ref_touches_owned = meeting(reference, at, end).next().is_some();
            let ref_touches_taken = meeting(reference, at, end).any(|r| r.2 == Owner::Taken);
            let ref_in_taken = reference
                .range(..=at)
                .next_back()
                .is_some_and(|(_, v)| end <= v.0 && v.1 == Owner::Taken);
            let ref_taken_meeting: Vec<usize> = meeting(reference, at, end)
                .filter(|r| r.2 == Owner::Taken)
                .map(|r| r.0)
                .collect();
            let ref_pool_of = reference
                .range(..=at)
                .next_back()
                .filter(|(_, v)| v.1 == Owner::Pool && at < v.0)
                .map(|(&s, v)| (s, v.0));

            assert_eq!(idx.owned(at, len), ref_owned, "owned({at:#x}, {len:#x})");
            assert_eq!(idx.touches_owned(at, len), ref_touches_owned, "touches_owned({at:#x}, {len:#x})");
            assert_eq!(idx.touches_taken(at, len), ref_touches_taken, "touches_taken({at:#x}, {len:#x})");
            assert_eq!(idx.in_taken(at, len), ref_in_taken, "in_taken({at:#x}, {len:#x})");
            assert_eq!(idx.taken_meeting(at, len), ref_taken_meeting, "taken_meeting({at:#x}, {len:#x})");
            assert_eq!(idx.pool_range_of(at), ref_pool_of, "pool_range_of({at:#x})");
        }
        let ref_pools: Vec<(usize, usize)> = reference
            .iter()
            .filter(|(_, v)| v.1 == Owner::Pool)
            .map(|(&s, v)| (s, v.0))
            .collect();
        assert_eq!(idx.pool_ranges(), ref_pools);
    };

    // 1. Empty table.
    check_all(&idx, &reference);

    // 2. Single alias pool [0x5000, 0x8000).
    {
        let mut t = idx.write();
        t.map.insert(0x5000, (0x8000, Owner::Pool));
        t.recompute_bounds();
        idx.fast.publish(&t);
        reference.insert(0x5000, (0x8000, Owner::Pool));
    }
    check_all(&idx, &reference);

    // 3. Single taken buffer adjacent to nothing [0x2000, 0x3000) — gap [0x3000, 0x5000) stays lock-free.
    {
        let mut t = idx.write();
        assert!(t.insert_taken(0x2000, 0x3000));
        assert!(!t.insert_taken(0x2800, 0x3800)); // overlapping rejected
        idx.fast.publish(&t);
        reference.insert(0x2000, (0x3000, Owner::Taken));
    }
    check_all(&idx, &reference);

    // 4. Multiple taken buffers, including one adjacent to the pool and one at usize::MAX.
    for &(s, e) in &[(0x1000, 0x2000), (0x4000, 0x5000), (usize::MAX - 0x10, usize::MAX)] {
        {
            let mut t = idx.write();
            assert!(t.insert_taken(s, e));
            idx.fast.publish(&t);
        }
        reference.insert(s, (e, Owner::Taken));
        check_all(&idx, &reference);
    }

    // 5. Cut the pool in the middle -> pool_count == 2.
    {
        let mut t = idx.write();
        t.map.remove(&0x5000);
        t.map.insert(0x5000, (0x6000, Owner::Pool));
        t.map.insert(0x7000, (0x8000, Owner::Pool));
        t.recompute_bounds();
        idx.fast.publish(&t);
        reference.remove(&0x5000);
        reference.insert(0x5000, (0x6000, Owner::Pool));
        reference.insert(0x7000, (0x8000, Owner::Pool));
    }
    check_all(&idx, &reference);

    // 6. Remove taken buffers in min -> max -> middle -> last order to exercise bound recomputation.
    for start in [0x1000, usize::MAX - 0x10, 0x2000, 0x4000] {
        {
            let mut t = idx.write();
            assert!(t.remove_taken(start).is_some());
            idx.fast.publish(&t);
        }
        reference.remove(&start);
        check_all(&idx, &reference);
    }
    // Removing a Pool key as Taken must fail.
    {
        let mut t = idx.write();
        assert!(t.remove_taken(0x5000).is_none());
        assert_eq!(t.taken_count, 0);
        assert_eq!(t.taken_min, usize::MAX);
        assert_eq!(t.taken_max, 0);
    }
    check_all(&idx, &reference);
}

#[test]
fn owned_index_overlapping_ranges_use_the_locked_lookup() {
    let idx = OwnedIndex::new();
    {
        let mut table = idx.write();
        assert!(table.insert_taken(0x2000, 0x3000));
        table.map.insert(0x1000, (0x4000, Owner::Pool));
        table.recompute_bounds();
        idx.fast.publish(&table);
    }

    assert!(idx.fast.snapshot().is_none());
    assert!(!idx.owned(0x2800, 0x1000));
    assert_eq!(idx.pool_range_of(0x2800), None);
    {
        let mut table = idx.write();
        assert_eq!(table.remove_taken(0x2000), Some(0x3000));
        idx.fast.publish(&table);
    }
    assert!(idx.fast.snapshot().is_some());
    assert!(idx.owned(0x2800, 0x1000));
    assert_eq!(idx.pool_range_of(0x2800), Some((0x1000, 0x4000)));
}

#[test]
fn a_cut_changes_the_pool_snapshot_without_a_new_placement() {
    let idx = OwnedIndex::new();
    let placements = AtomicU64::new(1);
    let set = |ranges: &[(usize, usize)]| {
        let mut table = idx.write();
        table.map.clear();
        table.map.extend(ranges.iter().map(|&(a, b)| (a, (b, Owner::Pool))));
        table.recompute_bounds();
        idx.fast.publish(&table);
    };
    set(&[(10, 50)]);
    assert_eq!(idx.pool_at(15, &placements), Some((1, (10, 50))));
    set(&[(10, 20), (30, 50)]);
    assert_eq!(idx.pool_at(15, &placements), Some((1, (10, 20))));
    assert_eq!(idx.pool_at(20, &placements), None);
    assert_eq!(idx.pool_snapshot(&placements), (1, vec![(10, 20), (30, 50)]));
    placements.store(2, Relaxed);
    assert_eq!(idx.pool_at(30, &placements), Some((2, (30, 50))));
}

#[test]
fn owned_index_concurrent_seqlock_stress() {
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;

    const READERS: usize = 4;
    const ITERS: usize = 2_000;
    const POOL_BASE: usize = 0x5000_0000;
    const POOL_END: usize = 0x6000_0000;
    const GAP_ADDR: usize = 0x3000_0000;

    let idx = OwnedIndex::new();
    {
        let mut t = idx.write();
        t.map.insert(POOL_BASE, (POOL_END, Owner::Pool));
        t.recompute_bounds();
        idx.fast.publish(&t);
    }

    let done = AtomicBool::new(false);
    let start = Barrier::new(READERS + 1);
    let (idx_ref, done_ref, start_ref) = (&idx, &done, &start);

    std::thread::scope(|s| {
        for r in 0..READERS {
            s.spawn(move || {
                start_ref.wait();
                let mut n = 0usize;
                while !done_ref.load(Acquire) || n < 64 {
                    // Permanent pool must never disappear or look taken.
                    assert!(idx_ref.owned(POOL_BASE + 0x1000, 0x1000));
                    assert!(idx_ref.touches_owned(POOL_END - 0x10, 0x100));
                    assert_eq!(idx_ref.pool_range_of(POOL_BASE + 0x2000), Some((POOL_BASE, POOL_END)));
                    assert!(!idx_ref.touches_taken(POOL_BASE, 0x1000));
                    assert!(!idx_ref.in_taken(POOL_BASE, 0x1000));

                    // Permanent unowned gap between taken buffers and pool must stay clear.
                    assert!(!idx_ref.owned(GAP_ADDR, 0x1000));
                    assert!(!idx_ref.touches_owned(GAP_ADDR, 0x1000));
                    assert!(!idx_ref.touches_taken(GAP_ADDR, 0x1000));
                    assert!(idx_ref.pool_range_of(GAP_ADDR).is_none());

                    // Probing dynamic taken region must never panic or return inconsistent states.
                    let addr = 0x1000_0000 + ((n + r) & 31) * 0x1_0000;
                    let in_t = idx_ref.in_taken(addr, 0x1000);
                    if in_t {
                        assert!(idx_ref.pool_range_of(addr).is_none());
                    }
                    n += 1;
                }
            });
        }

        s.spawn(move || {
            start_ref.wait();
            for step in 0..ITERS {
                let slot = step & 31;
                let base = 0x1000_0000 + slot * 0x1_0000;
                {
                    let mut t = idx_ref.write();
                    if t.map.contains_key(&base) {
                        assert!(t.remove_taken(base).is_some());
                    } else {
                        assert!(t.insert_taken(base, base + 0x4000));
                    }
                    idx_ref.fast.publish(&t);
                }
            }
            done_ref.store(true, Release);
        });
    });
}

#[test]
fn exec_read_and_graphics_heap_snapshots_match_slow_path() {
    let make_region = |base: usize, len: usize, flags: u64, protect: u32| Region {
        base,
        len,
        kind: 0,
        flags,
        protect,
        counts: [const { AtomicU64::new(0) }; COUNTS],
    };

    // Case 1: unshadowed execute-read reservation nested inside a larger outer graphics-heap placeholder.
    let regions = vec![
        make_region(0x1000_0000, 0x1000_0000, GRAPHICS_HEAP, 0x2004),
        make_region(0x1200_0000, 0x0100_0000, GRAPHICS_HEAP, GPU_EXECUTE_READ | 0x404),
        make_region(0x2000_0000, 0x0400_0000, GRAPHICS_HEAP, 0x2004), // adjacent to first!
        make_region(0x3000_0000, 0x0200_0000, GRAPHICS_HEAP, 0x2004), // disjoint run
        make_region(0x4000_0000, 0x0200_0000, 0x183, 0x22004),        // non-graphics heap
    ];
    let exec_snap: RangeSnapshot<HEAP_INLINE> = RangeSnapshot::new();
    let gfx_snap: RangeSnapshot<HEAP_INLINE> = RangeSnapshot::new();
    publish_exec_read(&exec_snap, &regions);
    publish_graphics_heap(&gfx_snap, &regions);

    assert_eq!(exec_snap.count.load(Acquire), 1);
    assert_eq!(gfx_snap.copy_u64(), Some(vec![(0x1000_0000, 0x2400_0000), (0x3000_0000, 0x3200_0000)]));

    for &(at, len) in &[
        (0x0FFF_FFFFusize, 1usize),
        (0x1000_0000, 0x100),
        (0x11FF_FFFF, 2),
        (0x1200_0000, 0),
        (0x1200_0000, 0x0100_0000),
        (0x1200_0000, 0x0100_0001),
        (0x12FF_FFFF, 0),
        (0x1300_0000, 0),
        (0x1FFF_F000, 0x2000),
        (0x23FF_F000, 0x2000),
        (0x3000_0000, 0x0200_0000),
        (0x4000_0000, 0x1000),
        (usize::MAX, 1),
    ] {
        let end = at.saturating_add(len.max(1));
        assert_eq!(
            exec_snap.contains_range(at, end, true),
            Some(in_execute_read_slow(&regions, at, end)),
            "exec_read({at:#x}, {len:#x})"
        );
        // Compare graphics heap snapshot against slow merge algorithm.
        let mut gh: Vec<(usize, usize)> = regions
            .iter()
            .filter(|r| r.flags == GRAPHICS_HEAP)
            .map(|r| (r.base, r.len))
            .collect();
        gh.sort_unstable();
        let mut reached = at;
        for (b, n) in gh {
            if b <= reached && b.saturating_add(n) > reached {
                reached = b.saturating_add(n);
            }
        }
        let slow_gfx = reached >= end;
        let fast_gfx = if at >= end {
            true
        } else {
            gfx_snap.contains_range(at, end, false).unwrap()
        };
        assert_eq!(fast_gfx, slow_gfx, "graphics_heap({at:#x}..{end:#x})");
    }

    // Case 2: smaller nested non-execute-read reservation shadows execute-read -> must mark overflow.
    let mut shadowed = regions;
    shadowed.push(make_region(0x1210_0000, 0x0010_0000, GRAPHICS_HEAP, 0x2004));
    publish_exec_read(&exec_snap, &shadowed);
    assert_eq!(exec_snap.count.load(Acquire), usize::MAX);
    assert_eq!(exec_snap.contains_range(0x1200_0000, 0x1200_0100, true), None);

    // Case 3: equal-length overlapping reservation shadows execute-read -> must mark overflow.
    let mut equal_overlap = vec![
        make_region(0x5000_0000, 0x1000, GRAPHICS_HEAP, GPU_EXECUTE_READ),
        make_region(0x5000_0800, 0x1000, GRAPHICS_HEAP, 0x2004),
    ];
    publish_exec_read(&exec_snap, &equal_overlap);
    assert_eq!(exec_snap.count.load(Acquire), usize::MAX);
    equal_overlap.pop();
    publish_exec_read(&exec_snap, &equal_overlap);
    assert_eq!(exec_snap.count.load(Acquire), 1);
    assert_eq!(exec_snap.contains_range(0x5000_0000, 0x5000_1000, true), Some(true));

    // Case 4: > INLINE disjoint graphics-heap runs -> must mark overflow cleanly.
    let many_gfx: Vec<Region> = (0..=HEAP_INLINE)
        .map(|i| make_region((i + 1) * 0x1000_0000, 0x1000, GRAPHICS_HEAP, 0x2004))
        .collect();
    publish_graphics_heap(&gfx_snap, &many_gfx);
    assert_eq!(gfx_snap.count.load(Acquire), usize::MAX);
    assert_eq!(gfx_snap.contains_range(0x1000_0000, 0x1000_0100, false), None);
    assert_eq!(gfx_snap.copy_u64(), None);
}

#[test]
fn range_snapshot_concurrent_publish_never_tears() {
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;

    const READERS: usize = 4;
    let snap: RangeSnapshot<4> = RangeSnapshot::new();
    let set_a = [(0x1000usize, 0x2000usize), (0x3000, 0x4000)];
    let set_b = [(0x5000usize, 0x6000usize), (0x7000, 0x8000), (0x9000, 0xA000)];
    snap.publish(Some(&set_a));

    let done = AtomicBool::new(false);
    let start = Barrier::new(READERS + 1);
    let (snap_ref, done_ref, start_ref) = (&snap, &done, &start);

    std::thread::scope(|s| {
        for _ in 0..READERS {
            s.spawn(move || {
                start_ref.wait();
                while !done_ref.load(Acquire) {
                    if let Some(runs) = snap_ref.copy_u64() {
                        let is_a = runs == [(0x1000, 0x2000), (0x3000, 0x4000)];
                        let is_b = runs == [(0x5000, 0x6000), (0x7000, 0x8000), (0x9000, 0xA000)];
                        assert!(is_a || is_b, "torn RangeSnapshot observed: {runs:?}");
                    }
                    if let Some(hit_gap) = snap_ref.contains_range(0x2400, 0x2500, true) {
                        assert!(!hit_gap);
                    }
                }
            });
        }
        s.spawn(move || {
            start_ref.wait();
            for i in 0..5_000usize {
                match i % 3 {
                    0 => snap_ref.publish(Some(&set_a)),
                    1 => snap_ref.publish(Some(&set_b)),
                    _ => snap_ref.publish(None),
                }
            }
            snap_ref.publish(Some(&set_a));
            done_ref.store(true, Release);
        });
    });
    assert_eq!(snap.copy_u64(), Some(vec![(0x1000, 0x2000), (0x3000, 0x4000)]));
}

/// `taken_ranges` bounds and `taken_gap` clipping for issue #266:
/// mirrors of title memory must avoid taken buffers, and an ask inside
/// one gets no window.
#[test]
fn taken_ranges_and_gap_bound_mirrors_around_taken_buffers() {
    let idx = OwnedIndex::new();
    // Empty table: nothing met, the whole space is the gap.
    assert!(idx.taken_ranges(0x1000, 0x1000).is_empty());
    assert_eq!(idx.taken_gap(0x1000, 0x1000), Some((0, usize::MAX)));

    // A pool reservation is not a taken buffer, and is ignored by both.
    {
        let mut t = idx.write();
        t.map.insert(0x5000, (0x8000, Owner::Pool));
        assert!(t.insert_taken(0x2000, 0x3000));
        assert!(t.insert_taken(0x4000, 0x5000));
        assert!(t.insert_taken(usize::MAX - 0x10, usize::MAX));
        t.recompute_bounds();
        idx.fast.publish(&t);
    }

    // Ranges met: exact bounds, in order, pools excluded. Ranges only
    // adjacent to a taken buffer meet nothing.
    assert_eq!(idx.taken_ranges(0x1000, 0x2000), vec![(0x2000, 0x3000)]);
    assert_eq!(
        idx.taken_ranges(0x1000, 0x8000),
        vec![(0x2000, 0x3000), (0x4000, 0x5000)]
    );
    assert_eq!(
        idx.taken_ranges(usize::MAX - 0x20, 0x20),
        vec![(usize::MAX - 0x10, usize::MAX)]
    );
    assert!(idx.taken_ranges(0x5000, 0x1000).is_empty());
    assert!(idx.taken_ranges(0x3000, 0x1000).is_empty());

    // Gaps: bounded by the taken buffers around them.
    assert_eq!(idx.taken_gap(0x1000, 0x1000), Some((0, 0x2000)));
    assert_eq!(idx.taken_gap(0x3000, 0x1000), Some((0x3000, 0x4000)));
    assert_eq!(idx.taken_gap(0x6000, 0x1000), Some((0x5000, usize::MAX - 0x10)));

    // Touching or inside a taken buffer: no gap.
    assert_eq!(idx.taken_gap(0x2000, 1), None);
    assert_eq!(idx.taken_gap(0x2FFF, 1), None);
    assert_eq!(idx.taken_gap(0x1FFF, 2), None);
    assert_eq!(idx.taken_gap(0x2FFF, 0x1001), None);
    assert_eq!(idx.taken_gap(usize::MAX - 0x10, 1), None);

    // A single taken buffer exercises the snapshot fast paths.
    let one = OwnedIndex::new();
    {
        let mut t = one.write();
        assert!(t.insert_taken(0x9000, 0xA000));
        t.recompute_bounds();
        one.fast.publish(&t);
    }
    assert_eq!(one.taken_ranges(0x9500, 0x100), vec![(0x9000, 0xA000)]);
    assert!(one.taken_ranges(0xB000, 0x100).is_empty());
    assert_eq!(one.taken_gap(0x1000, 0x100), Some((0, 0x9000)));
    assert_eq!(one.taken_gap(0xB000, 0x100), Some((0xA000, usize::MAX)));
    assert_eq!(one.taken_gap(0x9500, 0x100), None);
}

#[test]
#[ignore = "benchmark"]
fn benchmark_owned_and_exec_read_vs_rwlock() {
    use std::time::Instant;

    let idx = OwnedIndex::new();
    let old_owned: RwLock<BTreeMap<usize, (usize, Owner)>> = RwLock::new(BTreeMap::new());
    {
        let mut t = idx.write();
        let mut old = old_owned.write().unwrap();
        t.map.insert(0x5_0000_0000, (0x5_4000_0000, Owner::Pool));
        old.insert(0x5_0000_0000, (0x5_4000_0000, Owner::Pool));
        for i in 0..256usize {
            let b = 0x2_0000_0000 + i * 0x20_0000;
            assert!(t.insert_taken(b, b + 0x10_0000));
            old.insert(b, (b + 0x10_0000, Owner::Taken));
        }
        t.recompute_bounds();
        idx.fast.publish(&t);
    }

    // Typical mix: graphics heap / coherent heap misses + alias pool hits.
    let fast_probes = [
        (0x1_2340_0000usize, 0x1000usize),
        (0x3_4560_0000usize, 0x1000usize),
        (0x5_1234_0000usize, 0x4000usize),
        (0x4_0000_1000usize, 0x2000usize),
    ];
    // Worst-case fallback mix: inside the multi-taken [taken_min, taken_max)
    // bounding box (hits, gaps, and offset reads all fall back to `OWNED.read()`).
    let in_span_probes = [
        (0x2_0000_0000usize, 0x1000usize),
        (0x2_0010_4000usize, 0x1000usize),
        (0x2_0020_8000usize, 0x2000usize),
        (0x2_1000_0000usize, 0x4000usize),
    ];
    let threads = 8usize;
    let iters = 1_000_000usize;

    for (label, probes) in [
        ("early-out (1 pool + outside taken span)", fast_probes),
        ("in-span fallback (inside 256-taken span)", in_span_probes),
    ] {
        let t0 = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    let mut hits = 0usize;
                    for i in 0..iters {
                        let (at, len) = probes[i & 3];
                        let end = at.saturating_add(len.max(1));
                        let ok = old_owned
                            .read()
                            .unwrap()
                            .range(..=at)
                            .next_back()
                            .is_some_and(|(_, v)| end <= v.0);
                        hits += usize::from(ok);
                    }
                    std::hint::black_box(hits);
                });
            }
        });
        let old_dt = t0.elapsed();

        let t1 = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    let mut hits = 0usize;
                    for i in 0..iters {
                        let (at, len) = probes[i & 3];
                        hits += usize::from(idx.owned(at, len));
                    }
                    std::hint::black_box(hits);
                });
            }
        });
        let new_dt = t1.elapsed();

        eprintln!(
            "8T x {iters} owned() [{label}]: old(RwLock+BTreeMap)={:.2} ms -> new(OwnedIndex seqlock)={:.2} ms, speedup={:.2}x",
            old_dt.as_secs_f64() * 1e3,
            new_dt.as_secs_f64() * 1e3,
            old_dt.as_secs_f64() / new_dt.as_secs_f64(),
        );
    }
}
