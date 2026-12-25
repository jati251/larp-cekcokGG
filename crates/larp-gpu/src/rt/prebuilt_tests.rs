use super::*;
use super::cpu_overhaul_tests::{structure, warp_buffer_of, warp_device};
use std::sync::{Barrier, RwLock};

const NAME: u64 = 0x7A5E_CA00_0000;
static SLAB_TEST: Mutex<()> = Mutex::new(());

fn submitted() -> (Versions<u32>, u64) {
    let mut v = Versions::<u32>::new();
    let g = v.record_on(1, false, 9);
    v.submit(&g, false).unwrap();
    (v, g.build)
}

#[test]
fn a_compaction_lands_once_when_its_submission_has_finished() {
    let (mut v, from) = submitted();
    let old = v.land(from, 2).unwrap();
    assert_ne!(v.allocation, old.allocation);
    assert_ne!(v.build, old.build);
    assert_eq!(v.list, 0);
    assert!(v.land(from, 3).is_none());
    assert_eq!(v.data, 2);
    assert!(v.submit(&old, true).is_none());
}

#[test]
fn a_pending_writer_blocks_the_start_and_the_landing() {
    let (mut v, from) = submitted();
    let pending = v.record(3);
    assert!(v.standing().is_none());
    assert!(v.land(from, 2).is_none());
    v.take_pending(&pending);
    assert_eq!(v.standing().unwrap().build, from);
}

#[test]
fn a_rebuild_before_landing_wins() {
    let (mut v, from) = submitted();
    let newer = v.record_writer(3, true);
    v.submit(&newer, false).unwrap();
    assert!(v.land(from, 2).is_none());
    assert_eq!(v.submitted.unwrap().build, newer.build);
}

#[test]
fn a_writer_claim_blocks_the_start() {
    let name = NAME + 1;
    let mut writer = ListAccess::new(3);
    let mut copy = ListAccess::new(4);
    assert!(writer.write(&mut COPY_ACCESS.lock().unwrap(), name));
    assert!(!copy.compact(&mut COPY_ACCESS.lock().unwrap(), name));
    drop(writer);
    assert!(copy.compact(&mut COPY_ACCESS.lock().unwrap(), name));
    assert!(!copy.compact(&mut COPY_ACCESS.lock().unwrap(), name));
}

#[test]
fn a_compaction_claim_does_not_refuse_a_write_but_forbids_in_place_reuse() {
    let name = NAME + 2;
    let mut writer = ListAccess::new(5);
    let mut copy = ListAccess::new(6);
    assert!(copy.compact(&mut COPY_ACCESS.lock().unwrap(), name));
    let reuse = writer.claim_build(&mut COPY_ACCESS.lock().unwrap(), name).unwrap();
    assert!(!reuse);
    assert!(!can_reuse_slab(reuse, Some(false), false, true, false, true, 1024, 512));
    drop(writer);
    assert_eq!(COPY_ACCESS.lock().unwrap()[&name].compacting, 1);
    drop(copy);
    assert!(!COPY_ACCESS.lock().unwrap().contains_key(&name));
}

#[test]
fn racing_claims_choose_exactly_one_of_compaction_and_in_place_reuse() {
    // Both claimants start together. Neither can release its claim until
    // both decisions have been made. Use a distinct name on each lap.
    let barrier = Barrier::new(2);
    const LAPS: u64 = 10_000;
    std::thread::scope(|scope| {
        let copies = scope.spawn(|| {
            let mut started = Vec::new();
            for i in 0..LAPS {
                let mut copy = ListAccess::new(7);
                barrier.wait();
                started.push(copy.compact(&mut COPY_ACCESS.lock().unwrap(), NAME + 100 + i));
                barrier.wait();
            }
            started
        });
        let mut reuse = Vec::new();
        for i in 0..LAPS {
            let mut writer = ListAccess::new(8);
            barrier.wait();
            reuse.push(writer.claim_build(&mut COPY_ACCESS.lock().unwrap(), NAME + 100 + i));
            barrier.wait();
        }
        for (started, reusable) in copies.join().unwrap().into_iter().zip(reuse) {
            assert_eq!(reusable, Some(!started));
        }
    });
}

#[test]
fn only_immutable_prebuilt_bottoms_gain_the_flag_before_sizing() {
    assert_eq!(rehydrate_flags(PERFORM_UPDATE, false, true), ALLOW_COMPACTION);
    assert_eq!(rehydrate_flags(ALLOW_UPDATE | PERFORM_UPDATE, false, true), ALLOW_UPDATE);
    assert_eq!(rehydrate_flags(0, true, true), 0);
    assert_eq!(rehydrate_flags(0, false, false), 0);
    assert_eq!(rehydrate_flags(ALLOW_COMPACTION, false, false), ALLOW_COMPACTION);
}

#[test]
fn only_over_target_use_increases_the_default_batch() {
    let mut f = crate::cardmem::Figures { budget: 0, system: 0, used: 1 };
    assert_eq!(default_compact_most(None), 64);
    assert_eq!(default_compact_most(Some(f)), 64);
    f.budget = 8 << 30;
    f.used = f.target();
    assert_eq!(default_compact_most(Some(f)), 64);
    f.used += 1;
    assert_eq!(default_compact_most(Some(f)), 256);
}

#[test]
fn a_compacted_size_of_zero_or_above_the_lease_is_refused() {
    assert!(!worthwhile(0, 1024));
    assert!(!worthwhile(1025, 1024));
    assert!(!worthwhile(u64::MAX, 1024));
}

#[test]
fn a_size_above_ninety_percent_is_not_worth_a_copy() {
    assert!(!worthwhile(900, 1000));
    assert!(worthwhile(768, 1024));
    assert!(!worthwhile(769, 1024));
    assert!(worthwhile(2304, 2560));
    assert!(!worthwhile(2305, 2560));
    assert!(!worthwhile(u64::MAX, u64::MAX));
}

#[test]
fn slab_reuse_requires_a_writer_claim_and_a_matching_level_even_for_refits() {
    for bits in 0..64 {
        let [allowed, top, updating, title, rehydrate, fits] = [1, 2, 4, 8, 16, 32].map(|b| bits & b != 0);
        for source in [None, Some(false), Some(true)] {
            let expected = match source {
                Some(level) if allowed && level == top => updating || (title != rehydrate && fits),
                _ => false,
            };
            let len = if fits { 512 } else { 256 };
            assert_eq!(can_reuse_slab(allowed, source, top, updating, title, rehydrate, len, 512),
                expected, "bits {bits}, source {source:?}");
        }
    }
}

fn with_slabs(test: impl FnOnce(&ID3D12Device)) {
    let _serial = SLAB_TEST.lock().unwrap();
    let Some(device) = warp_device() else {
        eprintln!("no WARP device: structure lease test skipped");
        return;
    };
    test(&device);
    assert_eq!(memory().leased, 0);
}

fn lease(device: &ID3D12Device, size: u64, title: bool) -> Arc<Lease> {
    Arc::new(Lease::take_with(size, title, |bytes, _| warp_buffer_of(device, bytes)).unwrap())
}

#[test]
fn rt_memory_counts_leases_and_slabs() {
    with_slabs(|device| {
        let a = lease(device, 1, false);
        let b = lease(device, 511, true);
        let own = lease(device, SLAB, false);
        let m = memory();
        assert_eq!((m.slabs, m.leased, m.slab_count, m.own_slabs), (2 * SLAB, SLAB + 768, 2, 1));
        assert_eq!(m.title_in_slabs, 512);
        drop((b, own));
        assert_eq!((memory().title_in_slabs, memory().leased), (0, 256));
        drop(a);
        let m = memory();
        assert_eq!((m.slabs, m.leased, m.slab_count, m.own_slabs), (0, 0, 0, 0));
    });
}

#[test]
fn disjoint_copy_accepts_two_live_leases_of_one_slab() {
    with_slabs(|device| {
        let a = lease(device, 1024, false);
        let b = lease(device, 512, false);
        assert_eq!(a.slab, b.slab);
        assert!(disjoint_copy(a.gpu, a.len, b.gpu, b.len));
        assert!(!disjoint_copy(a.gpu, a.len + 1, b.gpu, b.len));
    });
}

fn source(old: Arc<Lease>) -> Structure {
    static SIZE: u64 = 512;
    let mut s = structure(&old.resource, old.gpu, false);
    s.size = old.len;
    s.build_flags = ALLOW_COMPACTION;
    s.geom_sig = 17;
    s.compactable = true;
    s.compacted = Some((Arc::new(PostBuild {
        resource: old.resource.clone(),
        // Stand in for an immutable GPU result after the writer is gone.
        data: std::ptr::from_ref(&SIZE).cast_mut().cast(),
    }), 0));
    s.lease = Some(old);
    s
}

#[test]
fn updatable_top_and_noncompactable_structures_are_not_eligible() {
    with_slabs(|device| {
        for (title, updatable, top, compactable) in [
            (true, true, false, true), (false, true, false, true),
            (true, false, true, true), (true, false, false, false),
            (false, false, true, true), (false, false, false, false),
        ] {
            let mut s = source(lease(device, 1024, title));
            s.updatable = updatable;
            s.top = top;
            s.compactable = compactable;
            let mut v = Versions::<Structure>::new();
            let g = v.record(s);
            v.submit(&g, false).unwrap();
            assert!(candidate(&v, None).is_none());
        }
    });
}

fn check_scan() -> u64 {
    let guard = map_read();
    let scan = guard.iter().flat_map(|m| m.values())
        .filter(|v| v.submitted.as_deref().is_some_and(uncompacted)).count() as u64;
    assert_eq!(UNCOMPACTED.load(Ordering::Relaxed), scan);
    scan
}

fn check_count(expected: u64) {
    assert_eq!(check_scan(), expected);
}

#[test]
fn count_follows_submissions_including_replay_but_not_pending_writes() {
    with_slabs(|device| {
        let old = lease(device, 1024, false);
        let record = |data| {
            let mut batch = Recordings::default();
            batch.put(map().get_or_insert_with(BTreeMap::new), NAME, 31, data);
            batch
        };
        let first = record(source(old.clone()));
        check_count(0);
        assert!(compaction_map().is_none(), "skip the walk before COPY_ACCESS");
        assert!(candidates(64).is_empty());
        first.submit();
        check_count(1);
        assert!(compaction_map().is_some());
        assert!(candidates(64).iter().any(|c| c.0 == NAME));
        let mut no_query = source(old.clone());
        no_query.compacted = None;
        let pending = record(no_query);
        check_count(1);
        assert!(!candidates(64).iter().any(|c| c.0 == NAME));
        drop(pending);
        check_count(1);
        let mut replacement = source(old);
        replacement.compactable = false;
        let same_allocation = record(replacement);
        same_allocation.submit();
        check_count(0);
        first.submit();
        check_count(1);
        let newer = record(source(lease(device, 1024, true)));
        newer.submit();
        first.submit();
        check_count(1);
        assert!(current(NAME).unwrap().lease.as_ref().unwrap().title);
        let removed = gone(map().as_mut().unwrap(), NAME);
        drop(removed);
        check_count(0);
    });
}

fn with_copy(test: impl FnOnce(ListAccess, Vec<Arc<Compaction>>)) {
    with_slab_copy(false, test);
}

fn with_slab_copy(title: bool, test: impl FnOnce(ListAccess, Vec<Arc<Compaction>>)) {
    with_slabs(|device| {
        let mut s = source(lease(device, 1024, title));
        assert!(ranges().is_none(), "standalone test without a runtime positions pool");
        s.range = Some(Arc::new(Range { at: 64, len: 48, triangles: 1, array: false, span: None }));
        let mut v = Versions::<Structure>::new();
        let g = v.record_on(s, false, 1);
        v.submit(&g, false).unwrap();
        let build = g.build;
        drop(g);
        {
            let mut guard = map();
            let m = guard.get_or_insert_with(BTreeMap::new);
            assert!(m.insert(NAME, v).is_none());
            change_uncompacted(None, m[&NAME].submitted.as_deref());
        }
        check_count(1);
        let mut access = ListAccess::new(2);
        let found = candidates(64);
        assert_eq!(found, [(NAME, build, 512, title)]);
        let new = lease(device, found[0].2, found[0].3);
        assert!(claim_compactions(&mut access, &[(NAME, build, 256, new.clone())]).is_empty());
        assert!(claim_compactions(&mut access, &[(NAME, build + 1, 512, new.clone())]).is_empty());
        let copies = claim_compactions(&mut access, &[(NAME, build, 512, new)]);
        assert_eq!(copies.len(), 1);
        assert_eq!(current(NAME).unwrap().gpu, copies[0].old.gpu);
        check_count(1);
        test(access, copies);
        check_scan();
        let removed = map().as_mut().and_then(|m| gone(m, NAME));
        drop(removed);
        check_count(0);
        assert!(!COPY_ACCESS.lock().unwrap().contains_key(&NAME));
    });
}

#[test]
fn compacted_title_spill_keeps_its_lease_class_and_accounting() {
    with_slab_copy(true, |_access, copies| {
        assert!(uncompacted(&current(NAME).unwrap()));
        assert_eq!(memory().title_in_slabs, 1024 + 512);
        drop(Landed(copies));
        let landed = current(NAME).unwrap();
        assert!(landed.lease.as_ref().unwrap().title);
        assert_eq!(memory().title_in_slabs, 512);
        check_count(0);
    });
}

#[test]
fn a_list_never_submitted_leaves_the_structure_as_it_was() {
    with_copy(|access, copies| {
        let new = Arc::downgrade(&copies[0].new);
        let from = copies[0].from_build;
        drop((access, copies));
        assert!(new.upgrade().is_none());
        assert_eq!(current(NAME).unwrap().build, from);
        assert!(!COPY_ACCESS.lock().unwrap().contains_key(&NAME));
    });
}

#[test]
fn a_structure_freed_before_landing_is_not_resurrected() {
    with_copy(|_access, copies| {
        let removed = gone(map().as_mut().unwrap(), NAME);
        drop(removed);
        drop(Landed(copies));
        assert!(current(NAME).is_none());
    });
}

#[test]
fn a_replayed_copy_list_lands_once() {
    with_copy(|_access, copies| {
        let count = memory().compacted;
        drop(Landed(copies.clone()));
        let first = current(NAME).unwrap();
        assert_eq!(first.gpu, copies[0].new.gpu);
        drop(Landed(copies));
        assert_eq!(first.build, current(NAME).unwrap().build);
        assert_eq!(memory().compacted, count + 1);
    });
}

#[test]
fn a_writer_between_snapshot_and_publication_keeps_its_source_generation() {
    with_copy(|_access, copies| {
        let mut writer = ListAccess::new(3);
        assert_eq!(writer.claim_build(&mut COPY_ACCESS.lock().unwrap(), NAME), Some(false));
        let from = copies[0].from_build;
        drop(Landed(copies));
        assert_eq!(current(NAME).unwrap().build, from);
    });
}

#[test]
fn a_recording_holds_the_old_slab_through_stale_table_retirement() {
    with_copy(|_access, copies| {
        let cache = RwLock::new(LiveCache::new());
        let recording = live_with(3, &cache, |_, _| None).holds.clone();
        let old = Arc::downgrade(&copies[0].old);
        drop(Landed(copies));
        check_count(0);
        let current = BOTTOMS.load(Ordering::Acquire);
        let previous = AtomicU64::new(0);
        assert!(take_stale_tables(&cache, current, &previous).is_none());
        let retired = take_stale_tables(&cache, current, &previous).unwrap();
        crate::host::retire(retired);
        assert!(old.upgrade().is_some());
        let before = memory().leased;
        drop(recording);
        assert!(old.upgrade().is_none());
        assert_eq!(before - memory().leased, 1024);
    });
}

#[test]
fn an_old_reader_keeps_the_old_lease_until_it_is_dropped() {
    with_copy(|_access, copies| {
        let old = Arc::downgrade(&copies[0].old);
        let holds = live_with(3, &RwLock::new(LiveCache::new()), |_, _| None).holds.clone();
        drop(Landed(copies));
        assert!(old.upgrade().is_some());
        drop(holds);
        assert!(old.upgrade().is_none());
    });
}

#[test]
fn a_top_level_recorded_after_landing_names_the_new_range_and_holds_its_lease() {
    with_copy(|_access, copies| {
        let cache = RwLock::new(LiveCache::new());
        let before = live_with(3, &cache, |_, _| None);
        let new = copies[0].new.clone();
        drop(Landed(copies));
        let after = live_with(3, &cache, |_, _| None);
        assert!(!Arc::ptr_eq(&before, &after));
        assert!(after.table.chunks_exact(2).any(|pair| pair == [NAME, new.gpu]));
        assert!(after.holds.leases.iter().any(|l| Arc::ptr_eq(l, &new)));
    });
}

#[test]
fn the_landed_generation_keeps_the_positions_range() {
    with_copy(|_access, copies| {
        let old = current(NAME).unwrap();
        drop(Landed(copies));
        let new = current(NAME).unwrap();
        assert!(Arc::ptr_eq(old.range.as_ref().unwrap(), new.range.as_ref().unwrap()));
        assert_eq!((new.build_flags, new.geom_sig), (old.build_flags, old.geom_sig));
        assert!(!new.compactable && new.compacted.is_none());
    });
}
