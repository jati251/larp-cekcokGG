use super::*;

#[test]
fn breadcrumb_ops_and_allocations_are_named() {
    assert_eq!(op_text(D3D12_AUTO_BREADCRUMB_OP_DISPATCHMESH), "op 42 DispatchMesh");
    assert_eq!(op_text(D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER), "op 15 ResourceBarrier");
    assert_eq!(op_text(D3D12_AUTO_BREADCRUMB_OP(1000)), "op 1000 video or other");
    assert_eq!(allocation_kind(D3D12_DRED_ALLOCATION_TYPE_RESOURCE), "resource");
    assert_eq!(allocation_kind(D3D12_DRED_ALLOCATION_TYPE(30)), "type 30");
}

#[test]
fn work_in_flight_is_bounded_by_enhanced_barriers_too() {
    let op = D3D12_AUTO_BREADCRUMB_OP;
    // dispatch, Barrier, marker, mesh, marker, mesh, Barrier, dispatch
    let history = [op(6), op(45), op(0), op(42), op(0), op(42), op(45), op(6)];
    let markers = [(2, "first".to_owned()), (4, "second".to_owned())];
    let text = in_flight(&history, &markers, 5);
    assert!(text.starts_with(", commands 2..6 between its barriers:"), "{text}");
    assert!(text.contains("; command 3 (op 42 DispatchMesh): first"), "{text}");
    assert!(text.contains("; command 5 (op 42 DispatchMesh): second"), "{text}");
    assert!(!text.contains("command 7"), "{text}");
}

#[test]
fn replay_preserves_wait_only_and_mixed_plans() {
    let mut p = FastMap::default();
    assert_eq!(replay_plans(&p), (FastMap::default(), false));
    p.insert(1, Planned::Wait(4, 10, 20));
    p.insert(2, Planned::Wait(4, 11, 13));
    p.insert(3, Planned::Wait(7, 30, 40));
    let (mut waits, has_plans) = replay_plans(&p);
    assert!(!has_plans);
    waits.get_mut(&4).unwrap().sort_unstable();
    assert_eq!(waits[&4], [(10, 20), (11, 13)]);
    assert_eq!(waits[&7], [(30, 40)]);
    p.insert(4, Planned::Refresh(Vec::new()));
    let (mut mixed, has_plans) = replay_plans(&p);
    assert!(has_plans);
    mixed.get_mut(&4).unwrap().sort_unstable();
    assert_eq!(mixed, waits);
}

#[test]
fn copy_runs_accumulate_bytes_and_exclude_gaps() {
    let mut runs = CopyRuns::default();
    runs.begin(4);
    let first = runs.start;
    runs.begin(10);
    assert_eq!(runs.start, first);
    runs.stop();
    let elapsed = runs.elapsed;
    runs.stop();
    assert_eq!(runs.elapsed, elapsed);
    assert!(runs.start.is_none());
    runs.begin(3);
    runs.stop();
    assert_eq!(runs.bytes, 17);
    assert!(runs.elapsed >= elapsed);
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device"]
fn for_each_wrote_empty_after_clear() {
    let h = host().unwrap();
    let list = h.new_closed_list_for(false).unwrap();
    let copy = std::sync::Arc::new(crate::resource::HostTexture::own(h.uav_buffer(Pool::Bind, 65536).unwrap(), 0));
    list.deferred().wrote.insert(9, copy.clone());
    list.mark_dirty(DIRTY_WROTE);
    let mut count = 0;
    list.for_each_wrote(|key, value| {
        assert_eq!(key, 9);
        assert!(std::sync::Arc::ptr_eq(value, &copy));
        assert_eq!(std::sync::Arc::strong_count(&copy), 2);
        count += 1;
    });
    assert_eq!(count, 1);
    list.clear();
    assert!(list.deferred().wrote.is_empty());
    list.for_each_wrote(|_, _| panic!("stale written texture"));
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device"]
fn open_side_joins_outstanding_close() {
    let list = host().unwrap().new_list().unwrap();
    list.prepare_close();
    PENDING_CLOSES.fetch_add(1, Ordering::Relaxed);
    *list.close_state() = closing::State::Parked;
    list.close_parked_async();
    list.open_side(LEASE_LIST, &list.list).unwrap();
    assert!(matches!(*list.close_state(), closing::State::Open));
    list.close();
    list.release();
}

#[test]
fn deferred_gpu_write_ranges_preserve_gaps_and_reset() {
    let mut deferred = Deferred::default();
    for (address, len) in [(40, 8), (12, 4), (8, 4), (10, 2), (24, 0), (32, 12)] {
        deferred.note_gpu_write(address, len);
    }
    assert_eq!(deferred.gpu_writes, [(8, 16), (32, 48)]);
    assert!(!touches(&deferred.gpu_writes, 16, 32));
    assert!(!touches(&deferred.gpu_writes, 12, 12));
    assert!(touches(&deferred.gpu_writes, 15, 32));
    assert!(touches(&deferred.gpu_writes, 16, 33));
    deferred.note_gpu_write(14, 20);
    deferred.note_gpu_write(usize::MAX - 8, 16);
    assert_eq!(deferred.gpu_writes, [(8, 48), (usize::MAX - 8, usize::MAX)]);
    deferred.clear();
    assert!(deferred.gpu_writes.is_empty());
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device and buffer registry"]
fn deferred_gpu_write_tracks_only_this_recording() {
    let list = host().expect("D3D12 host").new_list().unwrap();
    let bytes = [0u8; 512];
    let base = bytes.as_ptr() as usize;
    crate::shadow::register(1, base as u64, bytes.len() as u64);
    let shadow = crate::shadow::find(base as u64, 64).unwrap();
    list.bump_indirect_epoch();
    assert!(!list.has_dirty(DIRTY_GPU_WRITES));
    assert!(!list.defers_gpu_write(base, 64));
    shadow.gpu_writes(&list, base as u64 + 16, 16);
    assert!(list.has_dirty(DIRTY_GPU_WRITES));
    assert!(list.defers_gpu_write(base + 15, 2));
    assert!(list.defers_gpu_write(base + 31, 2));
    assert!(!list.defers_gpu_write(base, 16));
    assert!(!list.defers_gpu_write(base + 32, 16));
    list.close();
    list.reset();
    assert!(!list.has_dirty(DIRTY_GPU_WRITES));
    assert!(!list.defers_gpu_write(base, 64));
    list.defer_gpu_write(&shadow, base + 48, 8);
    assert!(!list.defers_gpu_write(base + 16, 16));
    assert!(list.defers_gpu_write(base + 48, 8));
    list.close();
    list.release();
    crate::shadow::unregister(1, base as u64);
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device and registered upload object"]
fn private_constant_and_padded_srv_copies_preserve_twin_sync() {
    let device = host().expect("D3D12 host");
    crate::shadow::first_upload_tests::with_object(|bytes| {
        let address = bytes.as_ptr() as u64;
        let shadow = crate::shadow::find(address, 4).unwrap();
        let list = device.new_list().unwrap();
        let pair = TwinSync::for_copy(1, 2, crate::barriers::WHOLE, [1, 1, 1], false).unwrap();
        list.mark_dirty(DIRTY_SYNCED_TWIN);
        list.synced_twin.lock().unwrap().record(pair);
        list.gpu_work.store(GPU_TWIN_SYNCED, Ordering::Relaxed);

        list.card_constants_at(&shadow, address, 4).unwrap();
        assert_eq!(list.gpu_work.load(Ordering::Relaxed), GPU_TWIN_SYNCED);
        assert!(list.synced_twin.lock().unwrap().covers(pair));
        list.card_srv_padded(&shadow, address, 4, 16).unwrap();
        assert_eq!(list.gpu_work.load(Ordering::Relaxed), GPU_TWIN_SYNCED);
        assert!(list.synced_twin.lock().unwrap().covers(pair));

        list.note_gpu_work();
        assert_eq!(list.gpu_work.load(Ordering::Relaxed), GPU_COMMANDS);
        assert!(list.synced_twin.lock().unwrap().is_empty());
        list.close();
        list.release();
    });
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device and registered upload object"]
fn padded_reread_after_declared_gpu_write_allocates_a_new_snapshot() {
    let device = host().expect("D3D12 host");
    crate::shadow::first_upload_tests::with_object(|bytes| {
        let address = bytes.as_ptr() as u64;
        let shadow = crate::shadow::find(address, 4).unwrap();
        assert!(!shadow.owned());
        let list = device.new_list().unwrap();
        let first = list.card_srv_padded(&shadow, address, 4, 16).unwrap();
        shadow.gpu_writes(&list, address, 4);
        list.bump_indirect_epoch();
        let second = list.card_srv_padded(&shadow, address, 4, 16).unwrap();
        assert_ne!(first, second);
        assert_eq!(list.card_reads.lock().unwrap().len(), 2);
        list.close();
        list.release();
        assert!(list.card_constants.lock().unwrap().slabs.is_empty());
    });
}

#[test]
fn card_constants_pool_caps_spare_vram_and_releases_on_reset() {
    let empty = CardConstants::default();
    assert!(empty.slabs.is_empty());
    assert_eq!(empty.used, 0);
    assert!(!empty.readable);
    assert_eq!(CARD_CONST_FIRST, 256 << 10);
    assert_eq!(CARD_CONST_FULL, 1 << 20);
    assert!(CARD_CONST_SPARE_MOST <= 48 << 20);
    assert_eq!(CARD_CONST_SPARE_MOST, 32 << 20);
    assert!(SPARE_MOST <= 96 << 20);

    let mut pool: CardConstPool<u32> = CardConstPool::new();
    assert_eq!(pool.bytes, 0);
    assert_eq!(pool.take(CARD_CONST_FIRST), None);

    // Return 2x 256 KiB and 1x 1 MiB slabs; LIFO reuse per size class.
    let mut returned = vec![(1, CARD_CONST_FIRST), (2, CARD_CONST_FIRST), (3, CARD_CONST_FULL)];
    pool.give(&mut returned);
    assert!(returned.is_empty(), "slabs within cap must be admitted");
    assert_eq!(pool.bytes, 2 * CARD_CONST_FIRST + CARD_CONST_FULL);
    assert_eq!(pool.take(CARD_CONST_FIRST), Some(2));
    assert_eq!(pool.take(CARD_CONST_FULL), Some(3));
    assert_eq!(pool.bytes, CARD_CONST_FIRST);

    // Flood pool beyond CARD_CONST_SPARE_MOST (32 MiB): excess slabs must remain in `returned`
    // so the caller releases their VRAM outside the lock.
    let mut flood: Vec<(u32, u64)> = (10..60).map(|id| (id, CARD_CONST_FULL)).collect();
    pool.give(&mut flood);
    assert!(pool.bytes <= CARD_CONST_SPARE_MOST);
    assert_eq!(pool.bytes, 31 * CARD_CONST_FULL + CARD_CONST_FIRST);
    assert_eq!(flood.len(), 50 - 31, "excess slabs above 32 MiB cap must be rejected for release");
    // Verify all remaining 1 MiB slabs drain cleanly back to 256 KiB.
    let mut popped = 0u64;
    while pool.take(CARD_CONST_FULL).is_some() {
        popped += 1;
    }
    assert_eq!(popped, 31);
    assert_eq!(pool.bytes, CARD_CONST_FIRST);
    assert_eq!(pool.take(CARD_CONST_FIRST), Some(1));
    assert_eq!(pool.bytes, 0);

    // Odd/invalid slab sizes are never hoarded.
    let mut odd = vec![(99, 128 << 10)];
    pool.give(&mut odd);
    assert_eq!(odd, vec![(99, 128 << 10)]);
    assert_eq!(pool.bytes, 0);
}

#[test]
fn private_card_copies_preserve_but_cannot_restore_twin_sync() {
    let pair = TwinSync::for_copy(1, 2, crate::barriers::WHOLE, [1, 1, 1], false).unwrap();
    let mut tracker = TwinSyncTracker::default();
    tracker.record(pair);

    // A constant copy followed by a padded SRV copy targets only bind slabs.
    let constants = work_after_command(GPU_TWIN_SYNCED, || true);
    let padded = work_after_command(constants, || true);
    assert_eq!(padded, GPU_TWIN_SYNCED);
    assert!(tracker.covers(pair));

    // A write to the twin invalidates the proof even if more slab copies follow.
    let written = work_after_command(padded, || tracker.retain_after_write(pair.colour, true));
    assert_eq!(work_after_command(written, || true), GPU_COMMANDS);
    assert!(!tracker.covers(pair));
}

#[test]
fn twin_copies_a_b_a_only_copy_the_first_two_pairs() {
    let pair = |d, c| TwinSync::for_copy(d, c, crate::barriers::WHOLE, [1, 1, 1], false).unwrap();
    let (a, b) = (pair(1, 2), pair(3, 4));
    let mut tracker = TwinSyncTracker::default();
    let mut work = GPU_EMPTY;
    let mut copies = Vec::new();
    for next in [a, b, a] {
        if work == GPU_TWIN_SYNCED && tracker.covers(next) {
            continue;
        }
        if work_after_command(work, || tracker.retain_after_write(next.colour, true)) != GPU_TWIN_SYNCED {
            tracker.clear();
        }
        copies.push(next);
        tracker.record(next);
        work = GPU_TWIN_SYNCED;
    }
    assert_eq!(copies, [a, b]);
    assert!(tracker.retain_after_write(a.depth, true));
    assert!(!tracker.covers(a));
    assert!(tracker.covers(b));
    assert!(!tracker.retain_after_write(a.depth, false));
}

#[test]
fn twin_sync_tracker_preserves_unrelated_pairs_and_extends_strips() {
    let shape = [2, 4, 1];
    let a_part = TwinSync::for_copy(10, 20, [0, 2, 0, 2, 0, 1], shape, false).unwrap();
    let a_more = TwinSync::for_copy(10, 20, [0, 2, 1, 2, 0, 1], shape, false).unwrap();
    let b_whole = TwinSync::for_copy(30, 40, crate::barriers::WHOLE, shape, false).unwrap();
    let mut tracker = TwinSyncTracker::default();
    tracker.record(a_part);
    tracker.record(b_whole);
    assert!(tracker.covers(a_part));
    assert!(tracker.covers(b_whole));
    // Extending pair A leaves pair B untouched and only requests uncovered slice 2.
    let (union, strip) = tracker.extend(a_more).expect("adjacent slice strip extends");
    assert_eq!(strip, [0, 2, 2, 1, 0, 1]);
    tracker.record(union);
    assert!(tracker.covers(a_more));
    assert!(tracker.covers(b_whole));
    // Invalidating an unrelated color RT (99) preserves both pairs; invalidating depth 10 drops only pair A.
    tracker.invalidate_resource(99);
    assert!(tracker.covers(a_more));
    assert!(tracker.covers(b_whole));
    tracker.invalidate_resource(10);
    assert!(!tracker.covers(a_more));
    assert!(tracker.covers(b_whole));
}

#[test]
fn plane_pass_decodes_flat_stencil_and_partial_mips() {
    let shape = [4, 3, 2];
    assert_eq!(plane_range([18, 0, 0, 0, 0, 0], shape), Some([2, 1, 1, 1, 1, 1]));
    let partial = [1, 2, 2, 1, 0, 2];
    assert_eq!(plane_range(partial, shape), Some(partial));
    assert_eq!(plane_range(crate::barriers::WHOLE, shape), Some([0, 4, 0, 3, 0, 2]));
    assert_eq!(plane_range([3, 2, 0, 1, 0, 1], shape), None);
}
