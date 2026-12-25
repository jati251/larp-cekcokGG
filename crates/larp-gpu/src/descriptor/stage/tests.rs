use super::*;

#[test]
fn numbered_in_checks_both_ends_without_overflow() {
    for (base, slots) in [(10, 7), (10, 0), (u32::MAX - 5, 6)] {
        for index in [0, base - 1, base, base + 1, 16, 17, 18, u32::MAX] {
            let old = index.checked_sub(base).filter(|&n| n < slots).map(|n| n as usize);
            assert_eq!(numbered_in(base, slots, index), old);
        }
    }
}

#[test]
#[ignore = "requires a D3D12 staging heap"]
fn numbered_in_equals_numbered() {
    let title = crate::descriptor::test_view_heap();
    let host = title.host().unwrap();
    let (base, slots) = region_in(&host.heap).unwrap();
    for index in [0, base - 1, base, base + slots / 2, base + slots - 1, base + slots, u32::MAX] {
        assert_eq!(numbered_in(base, slots, index), numbered(index));
    }
}

#[test]
fn a_busy_entry_gives_a_direct_view_and_publishes_nothing() {
    if run_isolated("descriptor::stage::tests::a_busy_entry_gives_a_direct_view_and_publishes_nothing") {
        return;
    }
    let view = View::Shader(0, None);
    let [i, generation] = crate::descriptor::words_for(view.clone());
    let e = TABLE.entry(i).unwrap();
    let before = moved();
    let key = e.key.load(Acquire);
    let held = e.kept.lock().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(matches!(take_kept(i, generation), Got::Direct(v) if v == view));
        });
    });
    assert!(held.is_none());
    assert!(e.view.load(Acquire).is_null());
    assert_eq!(e.key.load(Acquire), key);
    assert_eq!(moved(), before);
    assert!(matches!(busy_entry(Some(View::Constant(1, 2))), Got::Other(_)));
}

#[test]
fn a_view_published_while_waiting_is_taken_staged() {
    if run_isolated("descriptor::stage::tests::a_view_published_while_waiting_is_taken_staged") {
        return;
    }
    let (page, e) = TABLE.entry_with_page(7).unwrap();
    let mut held = e.kept.lock().unwrap();
    assert!(kept_answering(e, e.key.load(Acquire), 3, None).is_none());
    // Publish after the fast miss but keep the maker lock through the retry.
    let key = 3u64 << 32;
    let kept = fake_kept(key | 7, None);
    assert!(put_kept(page, e, &mut held, &kept, key).is_none());
    let EntryTurn::Answered(answer) = entry_turn(e, 3, None) else { panic!("publication missed") };
    assert!(matches!(table_answer(e, answer), Got::Staged(t) if t.index() == 0 && !t.made));
    assert!(matches!(entry_turn(e, 3, Some(key | 8)), EntryTurn::Busy));
}

#[test]
fn a_busy_placed_entry_is_staged_on_the_next_take() {
    if run_isolated("descriptor::stage::tests::a_busy_placed_entry_is_staged_on_the_next_take") {
        return;
    }
    let mut resource = [0; 14];
    resource[0] = 3;
    let mut desc = [0; 16];
    desc[1] = 4;
    desc[10] = 0x20000;
    let view = View::Placed(false, resource, desc);
    let [i, generation] = crate::descriptor::words_for(view.clone());
    let words = u64::from(generation) << 32 | u64::from(i);
    let (index, at) = named(words, 0x20000).unwrap();
    let mut record = Record { i, generation, carried: [0; 5] };
    record.carried = entry_words(&record, index, at);
    let (page, e) = PLACED_TABLE.made_with_page(index).unwrap();
    let mut live = Live::default();
    live.begin();
    let mut held = e.kept.lock().unwrap();
    assert!(matches!(take(&record, &live), Got::Direct(v) if v == view));
    assert!(find(&record, &live).is_none());
    assert!(quick(&record).is_none());
    assert!(held.is_none());
    let mut kept = fake_kept(words, None);
    let made = Arc::get_mut(&mut kept).unwrap();
    made.view = view.clone();
    made.staged.index = 42;
    made.is_texture = true;
    let key = u64::from(at | TEXTURE) << 32 | 42;
    assert!(put_kept(page, e, &mut held, &kept, key).is_none());
    drop(held);
    assert_eq!(quick(&record).unwrap().index, 42);
    assert!(matches!(take(&record, &live), Got::Staged(t) if t.index() == 42 && t.view() == &view));
    live.end();
}

#[test]
fn a_released_view_is_gone_not_direct() {
    if run_isolated("descriptor::stage::tests::a_released_view_is_gone_not_direct") {
        return;
    }
    let [i, generation] = crate::descriptor::words_for(View::Shader(77, None));
    crate::descriptor::forget(77);
    let _held = TABLE.entry(i).unwrap().kept.lock().unwrap();
    assert!(matches!(take_kept(i, generation), Got::Gone));
}

#[test]
fn a_poisoned_entry_lock_is_taken() {
    let e = Entry::default();
    assert!(std::panic::catch_unwind(|| {
        let _held = e.kept.lock().unwrap();
        panic!("maker unwound");
    }).is_err());
    assert!(matches!(entry_turn(&e, 1, None), EntryTurn::Held(_)));
}

#[test]
fn the_prefetched_view_equals_the_locked_one() {
    if run_isolated("descriptor::stage::tests::the_prefetched_view_equals_the_locked_one") {
        return;
    }
    let [i, generation] = crate::descriptor::words_for(View::Shader(88, None));
    let prefetched = view_at(i, generation).unwrap();
    {
        let _held = TABLE.entry(i).unwrap().kept.lock().unwrap();
        assert_eq!(Some(prefetched), view_at(i, generation));
    }
    crate::descriptor::forget(88);
    let [next, newer] = crate::descriptor::words_for(View::Shader(89, None));
    assert_eq!(i, next);
    assert_ne!(generation, newer);
    assert!(view_at(i, generation).is_none());
    assert_eq!(TABLE.entry(i).unwrap().generation.load(Acquire), newer);
    assert!(matches!(take_kept(i, generation), Got::Gone));
    assert!(matches!(take_kept(i, newer), Got::Direct(View::Shader(89, None))));
}

#[test]
fn late_publication_starts_the_idle_window_after_construction() {
    let e = Entry::default();
    TEST_FRAME.set(Some(10));
    let started = now();
    let maker = e.kept.lock().unwrap();
    TEST_FRAME.set(Some(10 + IDLE_FRAMES + 1));
    let published = now();
    mark_published(&e.used);
    e.key.store(1, Release);
    drop(maker);
    let mut shared = Map::default();
    let used = Arc::new(AtomicU64::new(0));
    mark_published(&used);
    shared.insert(1, used);
    TEST_FRAME.set(None);
    assert!(started + IDLE_FRAMES < published);
    assert_eq!(e.used.load(Relaxed), published);
    assert!(claim_idle(&e, published).is_none());
    assert!(claim_idle(&e, published + IDLE_FRAMES).is_none());
    assert!(claim_idle(&e, published + IDLE_FRAMES + 1).is_some());
    assert!(take_idle(&mut shared, published + IDLE_FRAMES, |u| u.load(Relaxed)).is_empty());
    assert_eq!(take_idle(&mut shared, published + IDLE_FRAMES + 1, |u| u.load(Relaxed)).len(), 1);
}

#[test]
fn idle_claim_rechecks_publication_and_late_touches_cannot_age_a_new_entry() {
    let e = Entry::default();
    let now = IDLE_FRAMES + 3;
    e.key.store(1, Release);
    e.used.store(1, Relaxed);
    // The sweep observed an idle entry just before a maker took it.
    let maker = e.kept.lock().unwrap();
    assert!(claim_idle(&e, now).is_none());
    assert_eq!(e.key.load(Acquire), 1);
    e.used.store(now, Relaxed);
    e.key.store(2, Release);
    drop(maker);
    touch(&e.used, 1);
    assert_eq!(e.used.load(Relaxed), now);
    assert!(claim_idle(&e, now).is_none());
    assert!(claim_idle(&e, now + IDLE_FRAMES).is_none());
    assert_eq!(e.key.load(Acquire), 2);
    assert!(claim_idle(&e, now + IDLE_FRAMES + 1).is_some());
    assert_eq!(e.key.load(Acquire), 0);
    // A revoked view can be retired immediately, even if recently used.
    assert!(claim_idle(&e, now).is_some());
}

#[test]
fn idle_extraction_keeps_the_boundary_and_defers_release_until_retirement() {
    let mut shared = Map::default();
    for frame in 1..=3 {
        shared.insert(frame, Arc::new(frame));
    }
    let old = Arc::downgrade(&shared[&1]);
    let ended = take_idle(&mut shared, IDLE_FRAMES + 2, |view| **view);
    assert_eq!(ended, [Arc::new(1)]);
    assert!(shared.contains_key(&2) && shared.contains_key(&3));
    assert!(old.upgrade().is_some());
    drop(ended);
    assert!(old.upgrade().is_none());
}

#[test]
fn exited_threads_return_unused_slots_once_outside_the_registry_lock() {
    let registry = Mutex::new(Vec::new());
    let mut free = Vec::new();
    let earlier_sweep = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                thread_local! {
                    static OWNER: Arc<Mutex<Mine>> = Arc::new(Mutex::new(Mine::new()));
                }
                OWNER.with(|mine| {
                    registry.lock().unwrap().push(mine.clone());
                    mine.lock().unwrap().slots.extend(0..BLOCK);
                });
                sweep_mines(&registry, 100, |_| panic!("thread still owns its slots"));
                registry.lock().unwrap().clone()
            })
            .join()
            .unwrap()
    });
    sweep_mines(&registry, 104, |_| {
        panic!("another sweep still holds the entry")
    });
    let weak = Arc::downgrade(&earlier_sweep[0]);
    drop(earlier_sweep);
    sweep_mines(&registry, 106, |_| panic!("entry can still be upgraded"));
    assert!(weak.upgrade().is_some());
    drop(weak);
    let mut live = Live::default();
    live.begin();
    sweep_mines(&registry, 108, |slots| {
        assert!(registry.try_lock().unwrap().is_empty());
        free.append(slots);
    });
    sweep_mines(&registry, 112, |_| panic!("slots returned twice"));
    assert_eq!(free, (0..BLOCK).collect::<Vec<_>>());
    let waiting = ORDER
        .lock()
        .unwrap()
        .ended
        .iter()
        .any(|(_, ended)| matches!(ended, Ended::Set(inner) if inner.slots.is_empty()));
    assert!(!waiting);
    live.end();
}

#[test]
fn exited_thread_keeps_the_frame_set_until_idle() {
    let mut mine = Mine::new();
    mine.framed_in = 10;
    mine.made = 1;
    mine.slots.push(5);
    let serial = mine.set.serial;
    let registry = Mutex::new(vec![Arc::new(Mutex::new(mine))]);
    let idle = 10 + 4 * SWEEP_FRAMES;
    sweep_mines(&registry, idle - 1, |_| panic!("set still recent"));
    assert_eq!(
        registry.lock().unwrap()[0].lock().unwrap().set.serial,
        serial
    );
    let mut free = Vec::new();
    sweep_mines(&registry, idle, |slots| free.append(slots));
    assert_eq!(free, [5]);
    assert!(registry.lock().unwrap().is_empty());
}

#[test]
fn striped_sweep_visits_each_page_shard_and_thread_set_once_per_cycle() {
    let swept = AtomicU64::new(0);
    for cycle in 0..3 {
        let mut pages = [0; PAGES];
        let mut shards = [0; SHARDS];
        let mut sets = 0;
        for n in 1..=SWEEP_FRAMES {
            let frame = cycle * SWEEP_FRAMES + n;
            let sweep = Sweep::claim(&swept, frame, true).unwrap();
            assert!(Sweep::claim(&swept, frame, true).is_none());
            for counts in [&mut pages[..], &mut shards[..]] {
                for (i, count) in counts.iter_mut().enumerate() {
                    *count += usize::from(sweep.visits(i));
                }
            }
            sets += usize::from(sweep.visits(0));
        }
        assert_eq!(pages, [1; PAGES]);
        assert_eq!(shards, [1; SHARDS]);
        assert_eq!(sets, 1);
    }
}

#[test]
fn striped_churn_bounds_retention_and_a_full_sweep_releases_all_idle_views() {
    let swept = AtomicU64::new(0);
    let mut shards: [Map<Arc<u64>>; SHARDS] = std::array::from_fn(|_| Map::default());
    for frame in 1..=100 {
        let sweep = Sweep::claim(&swept, frame, true).unwrap();
        let now = frame + 1;
        for (i, shard) in shards.iter_mut().enumerate() {
            shard.insert(frame, Arc::new(now));
            if sweep.visits(i) {
                drop(take_idle(shard, now, |used| **used));
            }
            assert!(shard.contains_key(&frame));
            assert!(shard.len() as u64 <= IDLE_FRAMES + SWEEP_FRAMES);
        }
    }
    let last = Arc::downgrade(&shards[0][&100]);
    let full = Sweep::claim(&swept, 200, true).unwrap();
    let mut ended = Vec::new();
    for (i, shard) in shards.iter_mut().enumerate() {
        if full.visits(i) {
            ended.extend(take_idle(shard, 201, |used| **used));
        }
        assert!(shard.is_empty());
    }
    assert!(last.upgrade().is_some());
    drop(ended);
    assert!(last.upgrade().is_none());
}

#[test]
fn skipped_frames_catch_up_across_wrap_and_long_gaps_sweep_everything() {
    let swept = AtomicU64::new(3);
    let sweep = Sweep::claim(&swept, 5, true).unwrap();
    assert!(sweep.visits(0) && sweep.visits(1));
    assert!(!sweep.visits(2) && !sweep.visits(3));
    assert!(Sweep::claim(&swept, 4, true).is_none());
    let sweep = Sweep::claim(&swept, 7, true).unwrap();
    assert!(!sweep.visits(0) && !sweep.visits(1));
    assert!(sweep.visits(2) && sweep.visits(3));
    let full = Sweep::claim(&swept, 1000, true).unwrap();
    assert!((0..PAGES).all(|i| full.visits(i)));
    assert!(Sweep::claim(&swept, 1000, true).is_none());
}

#[test]
fn control_sweeps_all_at_once_and_only_one_submitter_claims_the_frame() {
    let swept = AtomicU64::new(0);
    assert!(Sweep::claim(&swept, SWEEP_FRAMES - 1, false).is_none());
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| Sweep::claim(&swept, SWEEP_FRAMES, false)))
            .collect();
        let mut winners = threads.into_iter().filter_map(|t| t.join().unwrap());
        let full = winners.next().unwrap();
        assert!((0..PAGES).all(|i| full.visits(i)));
        assert!(winners.next().is_none());
    });
}

#[test]
fn unavailable_upload_returns_only_the_unpublished_slot_for_retry() {
    let mut slots = vec![3, 7];
    for _ in 0..2 {
        let slot = slots.pop().unwrap();
        let failed = Err::<Option<u32>, _>(crate::shadow::UploadUnavailable);
        let result = staged_upload(slot, failed, |s| slots.push(s));
        assert!(matches!(result, Err(Got::Unavailable)));
        assert_eq!(slots, [3, 7]);
    }
    let slot = slots.pop().unwrap();
    let retried = staged_upload(slot, Ok(Some(12)), |s| slots.push(s));
    assert!(matches!(retried, Ok(Some(12))));
    assert_eq!(slots, [3]);
    // The caller still owns the slot for its normal null/refusal path.
    let slot = slots.pop().unwrap();
    let refused = staged_upload(slot, Ok(None::<u32>), |s| slots.push(s));
    assert!(matches!(refused, Ok(None)));
    assert!(slots.is_empty());
}

#[test]
#[ignore = "requires D3D12 and an isolated staging heap; run with --ignored --exact"]
fn kept_drop_uses_the_retained_resource_without_title_data() {
    use crate::descriptor::host::{LAST_NULL_UAV, write_shift};
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_UINT, DXGI_SAMPLE_DESC};

    let host = crate::host::host().expect("D3D12 device");
    let views = crate::descriptor::test_view_heap();
    views.host().expect("shader-visible view heap");
    // Staging alone must keep both heaps and the shift buffer alive
    // through construction and retirement, even after HostHeap drops.
    drop(views);
    let heap = heap().unwrap();
    let shifts = heap.shifts.as_deref().expect("raw view shifts");
    let buffer = host.uav_buffer(crate::hostmem::Pool::Bind, 256).unwrap();
    let mut texture = None;
    // SAFETY: a single-texel, single-mip UAV on the host device.
    unsafe {
        host.device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 1,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R32_UINT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut texture,
        )
    }
    .unwrap();

    for (resource, expected) in [
        (buffer, D3D12_UAV_DIMENSION_BUFFER),
        (texture.unwrap(), D3D12_UAV_DIMENSION_TEXTURE2D),
    ] {
        // #910: by Live::end only the staged host resource can be trusted.
        // With neither a title object nor a dimension, null_for always writes 2D.
        let (mut kept, _) = make_kept(View::Unordered(0, 0, None), 0).ok().unwrap();
        let Staged { slot, index, .. } = kept.staged;
        let at = target(heap, slot).visible.ptr;
        assert_eq!(
            LAST_NULL_UAV.take(),
            Some((at, D3D12_UAV_DIMENSION_TEXTURE2D))
        );
        Arc::get_mut(&mut kept).unwrap().staged.resource = Some(resource);
        write_shift(Some(shifts), index, 12);

        let mut live = Live::default();
        live.begin();
        retire(Ended::Kept(kept));
        assert_eq!(LAST_NULL_UAV.take(), None);
        assert_eq!(shifts.held_for_test(index), 12);
        assert!(!heap.free.lock().unwrap().contains(&slot));

        live.end();
        assert_eq!(LAST_NULL_UAV.take(), Some((at, expected)));
        assert_eq!(shifts.held_for_test(index), 0);
        let free = heap.free.lock().unwrap();
        assert_eq!(free.iter().filter(|&&s| s == slot).count(), 1);
    }
}

#[test]
fn batched_mip_index_matches_point_changes_for_sparse_and_reused_handles() {
    let base = crate::mips::HANDLE | (1 << 24);
    let next_generation = base + (1 << 24);
    let mut index = Ranged::<u32, u32>::default();
    index.insert(1, 1, 0x1000, 0x2000);
    index.insert(2, 2, base, base + 1);
    index.insert(3, 3, base, base + 1);
    index.insert(4, 4, base + 1, base + 2);
    index.insert(5, 5, next_generation, next_generation + 1);
    index.insert(6, 6, base, base + 1);
    index.insert(6, 7, base + 7, base + 8);
    index.remove(2);
    let handles = [next_generation, base + 6, base];
    let mut expected = Vec::new();
    for h in handles {
        index.meeting(h, h + 1, |id, &generation| expected.push((id, generation)));
    }
    let mut actual = Vec::new();
    index.meeting_mips(&handles, |id, &generation| actual.push((id, generation)));
    assert_eq!(actual, expected);
    assert_eq!(actual, [(5, 5), (3, 3)]);
}

#[test]
fn mip_exchange_catches_concurrent_making_without_flushing_buffer_history() {
    let handle = crate::mips::HANDLE | (1 << 24) | 37;
    let stamp = seq();
    let publication = published();
    let before = mip_version(handle).load(SeqCst);
    let neighbor = mip_version(handle + 1).load(SeqCst);
    mips_changed(&[handle]);
    assert_ne!(published(), publication);
    assert_eq!(seq(), stamp);
    assert!(met_while_made((handle, handle + 1), stamp, before));
    assert!(!met_while_made((handle + 1, handle + 2), stamp, neighbor));
    let after = mip_version(handle).load(SeqCst);
    assert!(!met_while_made((handle, handle + 1), stamp, after));
}

#[test]
fn range_filter_never_has_false_negatives_across_edges_and_wide_ranges() {
    let filter = RangeFilter::new();
    assert!(!filter.may_meet(0, u64::MAX));

    // Single-block and multi-block views (up to BLOOM_MAX_BLOCKS = 8).
    let recorded = [
        (0x10_0000u64, 0x10_0400u64),
        (0x20_F000, 0x22_1000), // spans 3 blocks
        (0x50_0000, 0x57_FFFF), // spans 8 blocks (max bloom)
    ];
    for &(a, b) in &recorded {
        filter.record(a, b);
    }
    assert!(!filter.wide.load(Relaxed));

    // Exact non-overlapping boundaries below min / above max must reject.
    assert!(!filter.may_meet(0x0F_0000, 0x10_0000));
    assert!(!filter.may_meet(0x57_FFFF, 0x60_0000));
    // Every recorded range and sub-range/overlap must match.
    for &(a, b) in &recorded {
        assert!(filter.may_meet(a, b));
        assert!(filter.may_meet(a.saturating_sub(16), a + 1));
        assert!(filter.may_meet(b - 1, b + 16));
        assert!(filter.may_meet((a + b) / 2, (a + b) / 2 + 1));
    }
    // Very wide query (> QUERY_MAX_BLOCKS) inside [min, max) must match.
    assert!(filter.may_meet(0x10_0000, 0x58_0000));

    // Disjoint hole in the middle that hashes to unset bloom bits should reject.
    let rejected = (0x30u64..0x4Fu64)
        .filter(|&blk| !filter.may_meet(blk << 16, (blk + 1) << 16))
        .count();
    assert!(rejected > 20, "expected bloom filter to reject most disjoint interior blocks, rejected {rejected}");

    // Adding a >8-block view triggers `wide` fallback while preserving zero false negatives.
    filter.record(0x80_0000, 0x90_0000);
    assert!(filter.wide.load(Relaxed));
    assert!(filter.may_meet(0x85_0000, 0x85_0100));
    assert!(!filter.may_meet(0x90_0000, 0xA0_0000));
}

#[test]
fn range_filter_matches_linear_oracle_under_random_queries() {
    let mut seed = 0x1234_5678_9ABC_DEF0u64;
    let mut next = || {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        seed.wrapping_mul(0x2545_f491_4f6c_dd1d)
    };
    for _ in 0..16 {
        let filter = RangeFilter::new();
        let mut ranges = Vec::new();
        for _ in 0..64 {
            let start = (next() & 0x0FFF_FFF0) + 0x1_0000_0000;
            let len = (next() % (256 * 1024)) + 1;
            let end = start + len;
            filter.record(start, end);
            ranges.push((start, end));
        }
        for _ in 0..500 {
            let q0 = (next() & 0x0FFF_FFF0) + 0x1_0000_0000;
            let q1 = q0 + (next() % (128 * 1024)) + 1;
            let overlaps = ranges.iter().any(|&(a, b)| a < q1 && q0 < b);
            if overlaps {
                assert!(filter.may_meet(q0, q1), "false negative for {q0:#x}..{q1:#x}");
            }
        }
    }
}

#[test]
fn range_filter_seqcst_protocol_never_misses_concurrent_change() {
    use std::sync::Barrier;
    use std::sync::atomic::AtomicUsize;

    let n = 4_000usize;
    let filter = Arc::new(RangeFilter::new());
    let ranges = Arc::new(Mutex::new(Vec::<(u64, u64, usize)>::with_capacity(n)));
    let seq = Arc::new(AtomicU64::new(0));
    let owners: Arc<Vec<AtomicU64>> = Arc::new((0..n).map(|_| AtomicU64::new(0)).collect());
    let started = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(2));
    let mut must_invalidate = vec![false; n];

    let (f2, r2, s2, o2, st2, b2) = (
        filter.clone(),
        ranges.clone(),
        seq.clone(),
        owners.clone(),
        started.clone(),
        barrier.clone(),
    );
    let changer = std::thread::spawn(move || {
        b2.wait();
        for i in 0..n {
            // Pace against the producer so both threads race head-to-head on iteration `i`.
            while st2.load(Acquire) <= i {
                std::hint::spin_loop();
            }
            let start = 0x1000_0000 + (i as u64) * 0x2_0000;
            let end = start + 0x1000;
            s2.fetch_add(1, SeqCst);
            if f2.may_meet(start, end) {
                let g = r2.lock().unwrap();
                for &(a, b, slot) in g.iter() {
                    if a < end && start < b {
                        let _ = o2[slot].compare_exchange(1, 0, AcqRel, Relaxed);
                    }
                }
            }
        }
    });

    barrier.wait();
    for (i, must) in must_invalidate.iter_mut().enumerate() {
        let start = 0x1000_0000 + (i as u64) * 0x2_0000;
        let end = start + 0x1000;
        let stamp = seq.load(SeqCst);
        // Release changer for iteration `i` right after taking `stamp` so
        // change `i` (seq `i + 1`) races directly with `record` + `push`.
        started.store(i + 1, Release);
        *must = stamp <= i as u64;
        filter.record(start, end);
        owners[i].store(1, Release);
        ranges.lock().unwrap().push((start, end, i));
        let now = seq.load(SeqCst);
        if now != stamp && stamp <= i as u64 && now > i as u64 {
            let _ = owners[i].compare_exchange(1, 0, AcqRel, Relaxed);
        }
    }
    changer.join().unwrap();

    let checked = must_invalidate.iter().filter(|&&m| m).count();
    let leaked = owners
        .iter()
        .enumerate()
        .filter(|&(i, o)| must_invalidate[i] && o.load(Acquire) != 0)
        .count();
    assert_eq!(checked, n, "every iteration must race after stamp");
    assert_eq!(leaked, 0, "{leaked} of {checked} slots missed invalidation under concurrent record/changed");
}

fn fake_kept(key: u64, range: Option<(u64, u64)>) -> Arc<Kept> {
    Arc::new(Kept {
        staged: Staged {
            slot: 0,
            index: 0,
            resource: None,
            #[cfg(feature = "diagnostics")]
            why: 0,
        },
        view: View::Shader(0, None),
        key,
        range,
        stamp: 0,
        met: AtomicBool::new(false),
        resolved: None,
        texture: None,
        is_texture: false,
        used: AtomicU64::new(0),
    })
}

fn put_entry(
    table: &Table,
    ranged: &Mutex<Option<Ranged<u32, u32>>>,
    idx: u32,
    used: u64,
    key_val: u64,
    range: Option<(u64, u64)>,
) {
    let (page, e) = table.entry_with_page(idx).expect("valid page index");
    e.used.store(used, Relaxed);
    if let Some((a, b)) = range {
        ranged
            .lock()
            .unwrap()
            .get_or_insert_with(Ranged::default)
            .insert(idx, (key_val >> 32) as u32, a, b);
    }
    let kept = fake_kept(key_val, range);
    // Write order matches `put_kept`: held entry, then `view`, then `key`.
    let view_ptr = Arc::as_ptr(&kept).cast_mut();
    if e.kept.lock().unwrap().replace(kept).is_none() {
        page.live.fetch_add(1, AcqRel);
    }
    e.view.store(view_ptr, Release);
    e.key.store(key_val, Release);
}

// Production table, range index, staging heap and list order are process globals.
fn run_isolated(test: &str) -> bool {
    const CHILD: &str = "TEST_LARP_STAGE_ISOLATED";
    if std::env::var_os(CHILD).is_none() {
        use std::io::Read;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        fn drain_pipe<R: Read + Send + 'static>(mut pipe: R) -> std::thread::JoinHandle<Vec<u8>> {
            std::thread::spawn(move || {
                let mut out = Vec::new();
                let _ = pipe.read_to_end(&mut out);
                out
            })
        }

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(CHILD, "1")
            .env("LARP_ENTRY_BUSY_DIRECT", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("isolated GPU test subprocess started");
        let read_stdout = drain_pipe(child.stdout.take().expect("piped child stdout"));
        let read_stderr = drain_pipe(child.stderr.take().expect("piped child stderr"));
        let timeout = Duration::from_secs(20);
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(Some(status)),
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Ok(None);
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(err);
                }
            }
        };
        let stdout_bytes = read_stdout.join().unwrap_or_default();
        let stderr_bytes = read_stderr.join().unwrap_or_default();
        let stdout = String::from_utf8_lossy(&stdout_bytes);
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        match status {
            Ok(Some(status)) => assert!(
                status.success() && (stdout.contains("1 passed;") || stderr.contains("1 passed;")),
                "isolated GPU test subprocess failed ({status})\nstdout:\n{stdout}\nstderr:\n{stderr}"
            ),
            Ok(None) => panic!(
                "isolated GPU test subprocess timed out after {}s\nstdout:\n{stdout}\nstderr:\n{stderr}",
                timeout.as_secs()
            ),
            Err(err) => panic!(
                "waiting on isolated GPU test subprocess failed: {err}\nstdout:\n{stdout}\nstderr:\n{stderr}"
            ),
        }
        return true;
    }
    false
}

#[test]
fn exited_thread_returns_rollback_before_published_slot_retires() {
    if run_isolated("descriptor::stage::tests::exited_thread_returns_rollback_before_published_slot_retires") {
        return;
    }
    assert!(heap().is_none());
    let registry = Mutex::new(Vec::new());
    let mut live = Live::default();
    live.begin();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut mine = Mine::new();
            mine.slots.extend([3, 4, 5]);
            let failed = Err::<Option<u32>, _>(crate::shadow::UploadUnavailable);
            let slot = mine.slots.pop().unwrap();
            let result = staged_upload(slot, failed, |s| mine.slots.push(s));
            assert!(matches!(result, Err(Got::Unavailable)));
            // Model the slot transfer in FrameSet::add without a D3D device.
            let published = mine.slots.remove(0);
            mine.set.inner.lock().unwrap().slots.push(published);
            mine.made = 1;
            registry.lock().unwrap().push(Arc::new(Mutex::new(mine)));
        });
    });
    let mut free = Vec::new();
    sweep_mines(&registry, 4 * SWEEP_FRAMES, |slots| free.append(slots));
    sweep_mines(&registry, 5 * SWEEP_FRAMES, |_| panic!("slots returned twice"));
    assert_eq!(free, [4, 5]);
    {
        let order = ORDER.lock().unwrap();
        assert_eq!(order.ended.len(), 1);
        assert!(matches!(&order.ended[0].1, Ended::Set(inner) if inner.slots == [3]));
    }
    assert_eq!(SETS[3].load(Relaxed), 0);
    live.end();
    assert!(ORDER.lock().unwrap().ended.is_empty());
    assert_eq!(SETS[3].load(Relaxed), 1);
}

#[test]
fn forget_retires_a_changed_view_outside_views_lock_after_last_live_list() {
    if run_isolated("descriptor::stage::tests::forget_retires_a_changed_view_outside_views_lock_after_last_live_list") {
        return;
    }
    let token = Box::new(1u8);
    let resource = std::ptr::from_ref(token.as_ref()) as usize;
    let [idx, generation] = super::super::VIEWS.lock().unwrap().entry(View::Shader(resource, None));
    // The alias pool needs these keys before resource release calls forget.
    let key = u64::from(generation) << 32 | u64::from(idx);
    assert_eq!(super::super::pool_view_keys(resource), [key]);
    let range = (0x2000, 0x2100);
    let mut live = Live::default();
    live.begin();
    put_entry(&TABLE, &RANGED, idx, 1, u64::from(generation) << 32, Some(range));
    let (page, e) = TABLE.made_with_page(idx).unwrap();
    assert_eq!(page.live.load(Acquire), 1);
    let held = Arc::downgrade(e.kept.lock().unwrap().as_ref().unwrap());

    changed(range.0, range.1);
    assert_eq!(e.key.load(Acquire), 0);
    let old_count = super::super::ended_count();
    std::thread::scope(|scope| {
        let maker = e.kept.lock().unwrap();
        let release = scope.spawn(|| super::super::forget(resource));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        // A concurrent maker holding `e.kept` must still be able to lock `VIEWS`
        // while release retires the staged entry.
        let table_unlocked = loop {
            if super::super::ended_count() != old_count
                && let Ok(views) = super::super::VIEWS.try_lock()
            {
                break views.list[idx as usize].1 != generation;
            }
            if std::time::Instant::now() >= deadline {
                break false;
            }
            std::thread::yield_now();
        };
        drop(maker);
        release.join().unwrap();
        assert!(table_unlocked, "release held VIEWS while waiting for staged entry lock");
    });

    assert!(matches!(take_kept(idx, generation), Got::Gone));
    assert!(super::super::pool_view_keys(resource).is_empty());
    assert!(e.view.load(Acquire).is_null(), "released view pointer must be cleared");
    assert!(e.kept.lock().unwrap().is_none(), "released kept view must retire immediately, not wait for sweep");
    assert_eq!(page.live.load(Acquire), 0, "page live count must return to zero on retirement");
    assert!(!RANGED.lock().unwrap().as_ref().is_some_and(|r| r.by_id.contains_key(&idx)));
    assert!(held.upgrade().is_some(), "kept view must remain alive while a list is live");
    live.end();
    assert!(held.upgrade().is_none(), "kept view must drop once the last live list ends");
}

#[test]
fn forgot_retires_the_kept_view_at_once_instead_of_waiting_for_sweep() {
    let table = Table([const { OnceLock::new() }; PAGES]);
    let ranged = Mutex::new(None);
    let idx = 7u32;
    let generation = 3u32;
    let key_val = u64::from(generation) << 32;
    put_entry(&table, &ranged, idx, 10, key_val, Some((0x2000, 0x2100)));
    let (page, e) = table.made_with_page(idx).expect("page just initialized");
    assert_eq!(page.live.load(Acquire), 1);
    assert!(!e.view.load(Acquire).is_null(), "put_entry must leave a view in place");

    // Wrong generation leaves the entry, page live count, and range index intact.
    assert!(forgot_in(&table, &ranged, idx, generation + 1).is_none());
    assert_eq!(e.key.load(Acquire), key_val);
    assert_eq!(e.used.load(Relaxed), 10);
    assert_eq!(page.live.load(Acquire), 1);
    assert!(!e.view.load(Acquire).is_null());
    assert!(e.kept.lock().unwrap().is_some());
    assert_eq!(ranged.lock().unwrap().as_ref().map_or(0, |r| r.by_id.len()), 1);

    // Matching release retires the kept view immediately instead of waiting for sweep.
    let ended = forgot_in(&table, &ranged, idx, generation)
        .expect("matching generation should retire its kept view immediately");
    assert!(matches!(ended, Ended::Kept(_)));
    assert_eq!(e.key.load(Acquire), 0);
    assert_eq!(e.used.load(Relaxed), 0);
    assert_eq!(page.live.load(Acquire), 0);
    assert!(e.view.load(Acquire).is_null());
    assert!(e.kept.lock().unwrap().is_none());
    assert_eq!(ranged.lock().unwrap().as_ref().map_or(0, |r| r.by_id.len()), 0);

    // Idempotent once already retired.
    assert!(forgot_in(&table, &ranged, idx, generation).is_none());
    assert_eq!(page.live.load(Acquire), 0);

    // An entry whose published key was already cleared still retires its kept view.
    let idx2 = 8u32;
    put_entry(&table, &ranged, idx2, 12, key_val, Some((0x3000, 0x3100)));
    let (page2, e2) = table.made_with_page(idx2).expect("page already initialized");
    assert_eq!(page2.live.load(Acquire), 1);
    e2.key.store(0, Release);
    let ended2 = forgot_in(&table, &ranged, idx2, generation)
        .expect("cleared key must still retire held kept view");
    assert!(matches!(ended2, Ended::Kept(_)));
    assert_eq!(e2.used.load(Relaxed), 0);
    assert_eq!(page2.live.load(Acquire), 0);
    assert!(e2.view.load(Acquire).is_null());
    assert!(e2.kept.lock().unwrap().is_none());
    assert_eq!(ranged.lock().unwrap().as_ref().map_or(0, |r| r.by_id.len()), 0);
}

#[test]
fn forgot_preserves_reused_entry_of_newer_generation() {
    let table = Table([const { OnceLock::new() }; PAGES]);
    let ranged = Mutex::new(None);
    let idx = 9u32;
    let old_gen = 3u32;
    let new_gen = 4u32;
    let new_key = u64::from(new_gen) << 32;
    // Simulate slot `idx` already reused at `new_gen` before the stale `old_gen` retirement runs.
    put_entry(&table, &ranged, idx, 25, new_key, Some((0x4000, 0x4100)));
    let (page, e) = table.made_with_page(idx).expect("page just initialized");
    assert_eq!(page.live.load(Acquire), 1);

    assert!(forgot_in(&table, &ranged, idx, old_gen).is_none());
    assert_eq!(e.key.load(Acquire), new_key, "newer generation key must stay published");
    assert_eq!(e.used.load(Relaxed), 25, "newer generation used stamp must stay intact");
    assert_eq!(page.live.load(Acquire), 1, "newer generation live count must stay intact");
    assert!(!e.view.load(Acquire).is_null(), "newer generation view pointer must stay intact");
    assert!(
        e.kept.lock().unwrap().as_ref().is_some_and(|k| (k.key >> 32) as u32 == new_gen),
        "newer generation kept view must remain installed"
    );
    assert!(
        ranged.lock().unwrap().as_ref().is_some_and(|r| r.by_id.contains_key(&idx)),
        "newer generation range entry must stay indexed"
    );

    // Positive control: retiring the newer generation itself clears and returns it.
    let ended = forgot_in(&table, &ranged, idx, new_gen)
        .expect("matching newer generation must retire");
    assert!(matches!(ended, Ended::Kept(_)));
    assert_eq!(e.key.load(Acquire), 0);
    assert_eq!(e.used.load(Relaxed), 0);
    assert_eq!(page.live.load(Acquire), 0);
    assert!(e.view.load(Acquire).is_null());
    assert!(e.kept.lock().unwrap().is_none());
    assert!(!ranged.lock().unwrap().as_ref().is_some_and(|r| r.by_id.contains_key(&idx)));
}

#[test]
#[ignore = "benchmark"]
fn bench_frameset_changed_scan_vs_filter() {
    use std::hint::black_box;
    use std::time::Instant;

    // Simulate 8 recording threads, each with 16,384 framed views in distinct 4 MiB transient arenas.
    let sets = 8usize;
    let per_set = 16_384usize;
    let boxed: Vec<Vec<Arc<(u64, u64, u32)>>> = (0..sets)
        .map(|t| {
            let base = 0x1_0000_0000u64 + (t as u64) * 0x1000_0000;
            (0..per_set)
                .map(|i| {
                    let a = base + (i as u64) * 256;
                    Arc::new((a, a + 256, i as u32))
                })
                .collect()
        })
        .collect();
    let filters_and_ranges: Vec<(RangeFilter, Vec<(u64, u64, u32)>)> = boxed
        .iter()
        .map(|v| {
            let f = RangeFilter::new();
            let mut r = Vec::with_capacity(v.len());
            for item in v {
                f.record(item.0, item.1);
                r.push(**item);
            }
            (f, r)
        })
        .collect();

    let iters = 2_000usize;
    // 1. Disjoint change inside global [FRAMED_FROM, FRAMED_TO) (between arena 3 and arena 4).
    let (q_disjoint_a, q_disjoint_b) = (0x1_3800_0000u64, 0x1_3801_0000u64);
    let t0 = Instant::now();
    let mut hits_old = 0usize;
    for _ in 0..iters {
        for v in &boxed {
            for f in v {
                if f.0 < q_disjoint_b && q_disjoint_a < f.1 {
                    hits_old += 1;
                }
            }
        }
    }
    let dt_old_disjoint = t0.elapsed();

    let t1 = Instant::now();
    let mut hits_new = 0usize;
    for _ in 0..iters {
        for (filter, ranges) in &filters_and_ranges {
            if !filter.may_meet(q_disjoint_a, q_disjoint_b) {
                continue;
            }
            for &(a, b, _) in ranges {
                if a < q_disjoint_b && q_disjoint_a < b {
                    hits_new += 1;
                }
            }
        }
    }
    let dt_new_disjoint = t1.elapsed();
    assert_eq!(black_box(hits_old), black_box(hits_new));

    // 2. Overlapping change hitting 1 of 8 arenas.
    let (q_hit_a, q_hit_b) = (0x1_2000_4000u64, 0x1_2000_5000u64);
    let t2 = Instant::now();
    let mut hits_old2 = 0usize;
    for _ in 0..iters {
        for v in &boxed {
            for f in v {
                if f.0 < q_hit_b && q_hit_a < f.1 {
                    hits_old2 += 1;
                }
            }
        }
    }
    let dt_old_hit = t2.elapsed();

    let t3 = Instant::now();
    let mut hits_new2 = 0usize;
    for _ in 0..iters {
        for (filter, ranges) in &filters_and_ranges {
            if !filter.may_meet(q_hit_a, q_hit_b) {
                continue;
            }
            for &(a, b, _) in ranges {
                if a < q_hit_b && q_hit_a < b {
                    hits_new2 += 1;
                }
            }
        }
    }
    let dt_new_hit = t3.elapsed();
    assert_eq!(black_box(hits_old2), black_box(hits_new2));

    eprintln!(
        "stage::changed (8 sets x 16k): disjoint {:.1} us -> {:.3} us ({:.0}x) | 1-set hit {:.1} us -> {:.1} us ({:.1}x)",
        dt_old_disjoint.as_secs_f64() * 1e6 / iters as f64,
        dt_new_disjoint.as_secs_f64() * 1e6 / iters as f64,
        dt_old_disjoint.as_secs_f64() / dt_new_disjoint.as_secs_f64(),
        dt_old_hit.as_secs_f64() * 1e6 / iters as f64,
        dt_new_hit.as_secs_f64() * 1e6 / iters as f64,
        dt_old_hit.as_secs_f64() / dt_new_hit.as_secs_f64(),
    );
}
