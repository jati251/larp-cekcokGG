use super::*;

fn legacy<H: Clone>(
    slabs: &Mutex<Slabs<H>>, size: u64, enabled: bool, make: impl FnOnce() -> Option<H>,
) -> Option<(H, u64, Placed)> {
    place_owned(slabs, size, enabled, Kind::Legacy, |_| true, |_| make())
}

fn counts() -> &'static Counts {
    Box::leak(Box::default())
}

fn reusable<H>(over: fn() -> bool) -> &'static ReuseSlabs<H> {
    Box::leak(Box::new(ReuseSlabs::new(counts(), over)))
}

fn slot(slabs: &'static ReuseSlabs<u64>, pool: PoolKind, bytes: u64) -> Slot<u64> {
    slabs.allocate(pool, bytes, 4 * ALIGN, true, |_| true, |_| Some(crate::host::fresh_id())).unwrap()
}

#[test]
fn reused_slot_queues_zero_and_virgin_slot_does_not() {
    let slabs = reusable(|| false);
    let pending = Mutex::new(Vec::new());
    let waiting = AtomicBool::new(false);
    let first = slot(slabs, PoolKind::Owned, 2 * ALIGN);
    let id = first.heap_id;
    drop(first);
    let tail = slot(slabs, PoolKind::Owned, 2 * ALIGN);
    assert_eq!((tail.heap_id, tail.offset), (id, 2 * ALIGN));
    queue_zero(&pending, &waiting, tail.needs_zero, &tail.offset, tail.bytes);
    assert!(!waiting.load(Acquire));
    // A failed zero-source allocation disables reuse, including holes
    // large enough for the request.
    assert!(slabs.allocate(PoolKind::Owned, ALIGN, 4 * ALIGN, false, |_| false, |_| unreachable!()).is_none());
    let reused = slot(slabs, PoolKind::Owned, ALIGN);
    assert_eq!((reused.heap_id, reused.offset), (id, 0));
    queue_zero(&pending, &waiting, reused.needs_zero, &reused.offset, reused.bytes);
    assert!(waiting.load(Acquire));
    assert_eq!(*pending.lock().unwrap(), [(0, ALIGN)]);
    let split = slot(slabs, PoolKind::Owned, ALIGN);
    assert_eq!((split.heap_id, split.offset, split.needs_zero), (id, ALIGN, true));
}

#[test]
fn slot_only_returns_after_last_ref_drop_and_coalesces_off_lock() {
    let slabs = reusable(|| false);
    let a = slot(slabs, PoolKind::Owned, ALIGN);
    let b = slot(slabs, PoolKind::Owned, ALIGN);
    let id = b.heap_id;
    let c = slot(slabs, PoolKind::Owned, 2 * ALIGN);
    let resource = SlotTag::unknown(b);
    let descriptor = resource.cast::<IUnknown>().unwrap();
    let list = descriptor.clone();
    drop((a, c, resource, descriptor, Placed { book: None, bytes: 0 }));
    assert_eq!(slabs.counts.live.load(Relaxed), ALIGN);
    assert!(slabs.allocate(PoolKind::Owned, 3 * ALIGN, 4 * ALIGN, true, |_| false, |_| unreachable!()).is_none());
    drop(list);
    assert_eq!(slabs.counts.live.load(Relaxed), 0);
    let all = slot(slabs, PoolKind::Owned, 4 * ALIGN);
    assert_eq!((all.heap_id, all.offset, all.needs_zero), (id, 0, true));
    slabs.sweep(|_| true);
    assert_eq!(slabs.counts.kept.load(Relaxed), 4 * ALIGN);
    drop(all);
    slabs.sweep(|_| false);
    assert_eq!(slabs.counts.kept.load(Relaxed), 4 * ALIGN);
    slabs.sweep(|_| true);
    assert_eq!(slabs.counts.reserved.load(Relaxed), 0);
}

struct Probe(&'static ReuseSlabs<Arc<Probe>>, Arc<AtomicU64>);

impl Drop for Probe {
    fn drop(&mut self) {
        assert!(self.0.pools.try_lock().is_ok(), "final heap release under lock");
        self.1.fetch_add(1, Relaxed);
    }
}

#[test]
fn fullest_heap_first_drains_sparse_heaps_and_releases_empty_off_lock() {
    let slabs = reusable(|| false);
    let releases = Arc::new(AtomicU64::new(0));
    let take = |n| slabs.allocate(PoolKind::Uploaded, n * ALIGN, 4 * ALIGN, true, |_| true,
        |_| Some(Arc::new(Probe(slabs, releases.clone())))).unwrap();
    let sparse = take(1);
    let gone = take(3);
    let full = take(3);
    drop(gone);
    let fill = take(1);
    assert_eq!(fill.heap_id, full.heap_id);
    assert_ne!(fill.heap_id, sparse.heap_id);
    drop(sparse);
    assert_eq!(releases.load(Relaxed), 0);
    drop((full, fill));
    assert_eq!(releases.load(Relaxed), 1);
    assert_eq!(slabs.counts.kept.load(Relaxed), 4 * ALIGN);
    slabs.sweep(|_| true);
    assert_eq!(releases.load(Relaxed), 2);
    assert_eq!(slabs.counts.reserved.load(Relaxed), 0);
}

#[test]
fn reuse_growth_rolls_back_failure_and_losing_creator_off_lock() {
    let slabs = reusable(|| false);
    let c = slabs.counts;
    let releases = Arc::new(AtomicU64::new(0));
    let make = || Some(Arc::new(Probe(slabs, releases.clone())));
    let cap = 4 * ALIGN;
    assert!(slabs.allocate(PoolKind::Owned, ALIGN, cap, true, |_| true, |_| None).is_none());
    assert_eq!(c.reserved.load(Relaxed), 0);
    let mut peer = None;
    let hit = slabs.allocate(PoolKind::Owned, ALIGN, cap, true, |_| true, |_| {
        assert!(slabs.pools.try_lock().is_ok());
        assert_eq!(c.reserved.load(Relaxed), cap);
        peer = slabs.allocate(PoolKind::Owned, ALIGN, cap, true, |_| true, |_| make());
        assert_eq!((c.reserved.load(Relaxed), c.kept.load(Relaxed)), (2 * cap, cap));
        make()
    }).unwrap();
    assert_eq!((c.reserved.load(Relaxed), c.kept.load(Relaxed)), (cap, cap));
    assert_eq!(releases.load(Relaxed), 1);
    let peer = peer.unwrap();
    assert_eq!(hit.heap_id, peer.heap_id);
    assert_ne!(hit.offset, peer.offset);
    drop((hit, peer));
    slabs.sweep(|_| true);
    assert_eq!(releases.load(Relaxed), 2);
}

#[test]
fn owned_and_uploaded_never_share_a_heap() {
    let slabs = reusable(|| false);
    let owned = slot(slabs, PoolKind::Owned, ALIGN);
    let uploaded = slot(slabs, PoolKind::Uploaded, ALIGN);
    assert_ne!(owned.heap, uploaded.heap);
    assert_ne!(owned.heap_id, uploaded.heap_id);
    drop((owned, uploaded));
    assert_eq!(slabs.counts.kept.load(Relaxed), 8 * ALIGN);
}

#[test]
fn budget_gate_only_checks_new_heap_growth() {
    let slabs = reusable(|| true);
    for tight in [false, true] {
        let cap = reuse_capacity(tight);
        assert_eq!(cap, if tight { 4 << 20 } else { 8 << 20 });
        let first = slabs.allocate(PoolKind::Owned, ALIGN, cap, true,
            |n| growth_allowed(true, n, |bytes| bytes == cap), Some).unwrap();
        let more = slabs.allocate(PoolKind::Owned, ALIGN, cap, true,
            |_| unreachable!(), |_| unreachable!()).unwrap();
        assert_eq!(more.heap_id, first.heap_id);
        drop((first, more));
        assert_eq!(slabs.counts.reserved.load(Relaxed), 0);
    }
}

#[test]
fn tight_over_budget_still_grows_unless_explicitly_gated() {
    let slabs = reusable(|| true);
    let cap = reuse_capacity(true);
    let allocate = |explicit| slabs.allocate(PoolKind::Owned, ALIGN, cap, true,
        |n| growth_allowed(explicit, n, |_| false), Some);
    assert!(allocate(true).is_none());
    let first = allocate(false).unwrap();
    assert_eq!(first.heap, 4 << 20);
    assert_eq!(slabs.counts.reserved.load(Relaxed), first.heap);
}

#[test]
#[ignore = "requires a D3D12 hardware device, run alone"]
fn reuse_slot_zero_fill_clears_prior_bytes_on_d3d12() {
    use crate::hostmem::Pool;
    let host = crate::host::host().expect("D3D12 device");
    let (upload, data) = host.upload_buffer(Pool::Copies, LARGEST).unwrap();
    let readback = host.read_back_buffer(Pool::Copies, LARGEST).unwrap();
    // SAFETY: the mapped upload is CPU-owned until the first copy.
    unsafe { data.write_bytes(0xa5, LARGEST as usize) };
    let check = |expected: u8| {
        let mut data = std::ptr::null_mut();
        // SAFETY: the test copy helper waits for the entire transfer.
        unsafe {
            readback.Map(0, None, Some(&mut data)).unwrap();
            let matches = std::slice::from_raw_parts(data.cast::<u8>(), LARGEST as usize)
                .iter().all(|&v| v == expected);
            readback.Unmap(0, None);
            assert!(matches, "expected every byte to be {expected:#x}");
        }
    };
    let take = || reuse_buffer(LARGEST, PoolKind::Uploaded).unwrap();
    let (first, placed) = take();
    let _pins: Vec<_> = (1..reuse_capacity(crate::cardmem::tight_budget()) / LARGEST).map(|_| take()).collect();
    assert!(!zeros_waiting());
    // SAFETY: the heap remains live via the other placements.
    let address = unsafe { first.GetGPUVirtualAddress() };
    host.slab_test_copy(&upload, &first, LARGEST);
    host.slab_test_copy(&first, &readback, LARGEST);
    check(0xa5);
    drop((first, placed));
    let (second, _placed) = take();
    // SAFETY: a live placed buffer.
    assert_eq!(unsafe { second.GetGPUVirtualAddress() }, address);
    assert!(zeros_waiting());
    host.slab_test_copy(&second, &readback, LARGEST);
    assert!(!zeros_waiting());
    check(0);
}

#[test]
fn class_and_capacity_follow_producer_size_and_slack() {
    for i in 1..=16 {
        let bytes = i * ALIGN;
        assert_eq!(Kind::Owned.bin(bytes), (i - 1) as usize);
        assert_eq!(Kind::Uploaded.bin(bytes), (i - 1) as usize + CLASSES);
        for (gap, slots) in [(0, 8), ((64 << 20) - 1, 8), (64 << 20, 4), (128 << 20, 2), (u64::MAX, 2)] {
            let cap = Kind::Owned.capacity(bytes, gap);
            assert_eq!(cap, Kind::Uploaded.capacity(bytes, gap));
            assert_eq!(cap, slots.min((2 << 20) / bytes) * bytes);
            assert!((2 * bytes..=2 << 20).contains(&cap));
            assert_eq!(Kind::Shared.capacity(bytes, gap), HEAP);
        }
    }
}

#[test]
fn only_fresh_default_heaps_require_admission_and_failed_attachment_never_rewinds() {
    let c = counts();
    let slabs = Mutex::new(Slabs::new(c));
    for size in [0, LARGEST + 1] {
        assert!(allocate(&slabs, size, Kind::Owned, |_| unreachable!(), |_| unreachable!()).is_none());
    }
    let allow = |cap| {
        assert_eq!(cap, 8 * ALIGN);
        true
    };
    let (heap, at, charge) = allocate(&slabs, 1, Kind::Owned, allow, |cap| {
        assert!(slabs.try_lock().is_ok());
        assert_eq!(cap, c.reserved.load(Relaxed));
        Some(Arc::new(vec![0u8; cap as usize]))
    }).unwrap();
    assert_eq!(at, 0);
    drop(charge); // Failed attachment. The resource may still retain the heap.
    let second = allocate(&slabs, ALIGN, Kind::Owned, |_| unreachable!(), |_| unreachable!()).unwrap();
    assert!(Arc::ptr_eq(&heap, &second.0));
    assert_eq!(second.1, ALIGN);
    assert!(second.0[second.1 as usize..][..ALIGN as usize].iter().all(|&x| x == 0));
    assert!(allocate(&slabs, ALIGN, Kind::Uploaded, |_| false, |_| unreachable!()).is_none());
    assert!(allocate(&slabs, ALIGN + 1, Kind::Owned, |_| false, |_| unreachable!()).is_none());
    trim_idle(&slabs, |_| true);
    assert_eq!(c.kept.load(Relaxed), 8 * ALIGN);
    drop(second);
    trim_idle(&slabs, |_| false);
    assert_eq!(c.kept.load(Relaxed), 8 * ALIGN);
    trim_idle(&slabs, |_| true);
    assert_eq!((c.live.load(Relaxed), c.kept.load(Relaxed), c.reserved.load(Relaxed)), (0, 0, 0));
    assert_eq!(Arc::strong_count(&heap), 1);
    let shared = Mutex::new(Slabs::new(counts()));
    let hit = allocate(&shared, ALIGN, Kind::Shared, |_| unreachable!(), Some).unwrap();
    assert_eq!(hit.0, HEAP);
}

#[test]
fn competing_creators_publish_one_heap_and_release_loser_and_idle_heap_off_lock() {
    struct Probe(std::sync::Weak<Mutex<Slabs<Arc<Probe>>>>, Arc<AtomicU64>);
    impl Drop for Probe {
        fn drop(&mut self) {
            let slabs = self.0.upgrade().unwrap();
            assert!(slabs.try_lock().is_ok());
            self.1.fetch_add(1, Relaxed);
        }
    }
    let c = counts();
    let slabs = Arc::new(Mutex::new(Slabs::new(c)));
    let released = Arc::new(AtomicU64::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    let (resume, go) = std::sync::mpsc::channel();
    let make = || Arc::new(Probe(Arc::downgrade(&slabs), released.clone()));
    let (first, second) = std::thread::scope(|scope| {
        let pool = &slabs;
        let slow = scope.spawn(move || {
            allocate(pool, ALIGN, Kind::Uploaded, |_| true, |cap| {
                assert!(pool.try_lock().is_ok());
                tx.send(cap).unwrap();
                go.recv().unwrap();
                Some(make())
            }).unwrap()
        });
        let capacity = rx.recv().unwrap();
        assert_eq!(c.reserved.load(Relaxed), capacity);
        assert_eq!(c.kept.load(Relaxed), 0);
        trim_idle(&slabs, |_| true);
        let fast = allocate(&slabs, ALIGN, Kind::Uploaded, |cap| cap == capacity, |_| Some(make())).unwrap();
        assert_eq!(c.reserved.load(Relaxed), capacity * 2);
        resume.send(()).unwrap();
        (fast, slow.join().unwrap())
    });
    assert!(Arc::ptr_eq(&first.0, &second.0));
    assert_eq!((first.1, second.1), (0, ALIGN));
    assert_eq!(released.load(Relaxed), 1);
    assert_eq!(c.reserved.load(Relaxed), 8 * ALIGN);
    drop(first);
    trim_idle(&slabs, |_| true);
    assert_eq!(c.live.load(Relaxed), ALIGN);
    drop(second);
    trim_idle(&slabs, |_| true);
    assert_eq!(released.load(Relaxed), 2);
    assert_eq!(c.reserved.load(Relaxed), 0);
}

#[test]
fn concurrent_growth_cannot_oversubscribe_and_failure_rolls_back() {
    let c = counts();
    let slabs = Mutex::new(Slabs::<u32>::new(c));
    let cap = 8 * ALIGN;
    let allow = |bytes| c.reserved.load(Relaxed) + bytes <= cap;
    let miss = allocate(&slabs, ALIGN, Kind::Owned, allow, |_| {
        assert!(allocate(&slabs, ALIGN, Kind::Uploaded, allow, |_| unreachable!()).is_none());
        None
    });
    assert!(miss.is_none());
    assert_eq!(c.reserved.load(Relaxed), 0);
    let panic = std::panic::catch_unwind(|| {
        allocate(&slabs, ALIGN, Kind::Owned, allow, |_| panic!("creation failed"))
    });
    assert!(panic.is_err());
    assert_eq!(c.reserved.load(Relaxed), 0);
    let mut placements = Vec::new();
    for slot in 0..8 {
        let hit = allocate(&slabs, ALIGN, Kind::Owned, allow, |_| Some(1)).unwrap();
        assert_eq!(hit.1, slot * ALIGN);
        placements.push(hit);
    }
    assert!(allocate(&slabs, ALIGN, Kind::Owned, allow, |_| unreachable!()).is_none());
    placements.swap_remove(3);
    assert_eq!(c.reserved.load(Relaxed), cap);
    drop(placements);
    assert_eq!(c.reserved.load(Relaxed), 0);
    assert_eq!(allocate(&slabs, ALIGN, Kind::Owned, allow, |_| Some(2)).unwrap().0, 2);
}

#[test]
fn parallel_churn_never_reuses_a_range_or_loses_capacity() {
    let c = counts();
    let slabs = Mutex::new(Slabs::new(c));
    let next = AtomicU64::new(0);
    let ranges = Mutex::new(std::collections::HashSet::new());
    std::thread::scope(|scope| {
        for producer in 0..4 {
            let kind = if producer % 2 == 0 { Kind::Owned } else { Kind::Uploaded };
            let (pool, serial, ranges) = (&slabs, &next, &ranges);
            scope.spawn(move || {
                let mut live = std::collections::VecDeque::new();
                for i in 0..2500 {
                    let size = (1 + i % 16) * ALIGN - 1;
                    let result = allocate(pool, size, kind, |_| true, |cap| {
                        Some((serial.fetch_add(1, Relaxed), cap))
                    });
                    if let Some(((id, cap), offset, placed)) = result {
                        let bytes = size.next_multiple_of(ALIGN);
                        assert!(offset + bytes <= cap && offset % bytes == 0);
                        assert!(ranges.lock().unwrap().insert((id, offset)));
                        live.push_back(placed);
                    }
                    if live.len() > 24 {
                        live.pop_front();
                    }
                    if i % 13 == 0 {
                        trim_idle(pool, |_| true);
                    }
                }
            });
        }
    });
    assert!(ranges.lock().unwrap().len() > 1000);
    trim_idle(&slabs, |_| true);
    assert_eq!((c.live.load(Relaxed), c.kept.load(Relaxed), c.reserved.load(Relaxed)), (0, 0, 0));
}

#[test]
fn replaced_heap_releases_after_unlock_even_when_growth_fails() {
    use std::sync::Weak;

    struct Probe(Weak<Mutex<Slabs<Arc<Probe>>>>, Arc<AtomicU64>);
    impl Drop for Probe {
        fn drop(&mut self) {
            if let Some(slabs) = self.0.upgrade() {
                assert!(slabs.try_lock().is_ok(), "heap released under the placement lock");
                self.1.fetch_add(1, Relaxed);
            }
        }
    }

    for grow in [true, false] {
        let c = counts();
        let slabs = Arc::new(Mutex::new(Slabs::new(c)));
        let released = Arc::new(AtomicU64::new(0));
        let make = || Arc::new(Probe(Arc::downgrade(&slabs), released.clone()));
        drop(legacy(&slabs, ALIGN, true, || Some(make())).unwrap());
        slabs.lock().unwrap().bins[0].as_mut().unwrap().next = HEAP;
        let next = legacy(&slabs, ALIGN, true, || grow.then(make));
        assert_eq!(released.load(Relaxed), 1);
        assert_eq!(next.is_some(), grow);
        assert_eq!(slabs.lock().unwrap().bins[0].is_some(), grow);
        assert_eq!(c.kept.load(Relaxed), if grow { HEAP } else { 0 });
        assert_eq!(c.live.load(Relaxed), if grow { ALIGN } else { 0 });
    }
}

#[test]
fn failed_growth_preserves_outstanding_placements_and_allows_retry() {
    let c = counts();
    let slabs = Mutex::new(Slabs::new(c));
    let old = legacy(&slabs, ALIGN, true, || Some(1)).unwrap();
    slabs.lock().unwrap().bins[0].as_mut().unwrap().next = HEAP;
    assert!(legacy(&slabs, ALIGN, true, || None).is_none());
    assert_eq!((c.kept.load(Relaxed), c.live.load(Relaxed)), (HEAP, ALIGN));
    let new = legacy(&slabs, ALIGN, true, || Some(2)).unwrap();
    assert_eq!((new.0, new.1), (2, 0));
    assert_eq!(c.kept.load(Relaxed), 2 * HEAP);
    drop(old);
    assert_eq!((c.kept.load(Relaxed), c.live.load(Relaxed)), (HEAP, ALIGN));
}

#[test]
fn disabled_copy_slabs_fall_back_without_allocating_or_consuming_a_range() {
    let c = counts();
    let slabs = Mutex::new(Slabs::new(c));
    assert!(legacy(&slabs, ALIGN, false, || unreachable!()).is_none());
    assert!(legacy(&slabs, ALIGN, true, || None).is_none());
    let a = legacy(&slabs, ALIGN, true, || Some(1u32)).unwrap();
    assert!(legacy(&slabs, ALIGN, false, || unreachable!()).is_none());
    let b = legacy(&slabs, ALIGN, true, || unreachable!()).unwrap();
    assert_eq!((a.0, a.1, b.0, b.1), (1, 0, 1, ALIGN));
    assert_eq!((c.live.load(Relaxed), c.kept.load(Relaxed)), (2 * ALIGN, HEAP));
}

#[test]
fn shared_placements_match_the_committed_buffer_mapping_and_have_their_own_budget() {
    use windows::Win32::Graphics::Direct3D12::*;
    let shared = properties(true);
    assert_eq!(shared.Type, D3D12_HEAP_TYPE_CUSTOM);
    assert_eq!(shared.CPUPageProperty, D3D12_CPU_PAGE_PROPERTY_WRITE_BACK);
    assert_eq!(shared.MemoryPoolPreference, D3D12_MEMORY_POOL_L0);
    assert_eq!(properties(false).Type, D3D12_HEAP_TYPE_DEFAULT);
    assert!(!std::ptr::eq(&COUNTS, &SHARED_COUNTS));
    assert!(shadow_buffer(0, true).is_none());
    assert!(shadow_buffer(LARGEST + 1, false).is_none());
}

#[test]
fn copies_are_placed_one_after_another_on_64_kib() {
    assert_eq!(fit(0, 1, HEAP), Some((0, ALIGN)));
    assert_eq!(fit(ALIGN, 3 * ALIGN, HEAP), Some((ALIGN, 4 * ALIGN)));
    assert_eq!(fit(ALIGN + 1, ALIGN, HEAP), Some((2 * ALIGN, 3 * ALIGN)));
}

#[test]
fn a_copy_that_does_not_fit_asks_for_a_new_heap() {
    assert_eq!(fit(HEAP - ALIGN, ALIGN, HEAP), Some((HEAP - ALIGN, HEAP)));
    assert_eq!(fit(HEAP - ALIGN, ALIGN + 1, HEAP), None);
    assert_eq!(fit(HEAP, 1, HEAP), None);
    assert_eq!(fit(u64::MAX - 1, ALIGN, HEAP), None);
}

#[test]
fn the_largest_copy_fits_a_fresh_heap_many_times() {
    const { assert!(LARGEST <= HEAP / 16) };
    assert_eq!(fit(0, LARGEST, HEAP), Some((0, LARGEST)));
}

#[test]
fn copies_and_heaps_are_counted_until_let_go() {
    let c = counts();
    let slabs = Mutex::new(Slabs::<u32>::new(c));
    let a = legacy(&slabs, 1, true, || Some(1)).unwrap();
    let b = legacy(&slabs, ALIGN + 1, true, || unreachable!()).unwrap();
    assert_eq!((a.0, a.1, b.0, b.1), (1, 0, 1, ALIGN));
    assert_eq!(
        (c.live.load(Relaxed), c.kept.load(Relaxed)),
        (3 * ALIGN, HEAP)
    );
    assert!(legacy(&slabs, LARGEST + 1, true, || unreachable!()).is_none());
    drop((a, b));
    assert_eq!(c.live.load(Relaxed), 0);
    // The heap placed in now is still kept.
    assert_eq!(c.kept.load(Relaxed), HEAP);
    slabs.lock().unwrap().bins[0] = None;
    assert_eq!(c.kept.load(Relaxed), 0);
}

/// Places 200,000 copies of 64 KiB, the `n`th let go `life(n)` copies
/// later (never for `None`), and checks after each that the heaps kept
/// stay within twice the most copies alive so far, the slack and the
/// heap being filled. Returns the copies placed, those left to commit,
/// and the bytes of copies alive and of heaps kept at the end.
fn churn(life: impl Fn(u32) -> Option<u32>) -> (u32, u32, u64, u64) {
    let c = counts();
    let slabs = Mutex::new(Slabs::<u32>::new(c));
    let mut alive: std::collections::BTreeMap<u32, Vec<Placed>> = Default::default();
    let mut forever = Vec::new();
    let (mut placed, mut committed, mut most) = (0, 0, 0);
    for n in 0..200_000u32 {
        alive.remove(&n);
        match legacy(&slabs, ALIGN, true, || Some(n)) {
            Some((_, _, p)) => {
                placed += 1;
                match life(n) {
                    Some(l) => alive.entry(n + l.max(1)).or_default().push(p),
                    None => forever.push(p),
                }
            }
            None => committed += 1,
        }
        let (live, kept) = (c.live.load(Relaxed), c.kept.load(Relaxed));
        most = most.max(live);
        assert!(
            kept <= 2 * most + SLACK + HEAP,
            "kept {kept} most alive {most} at {n}"
        );
    }
    (
        placed,
        committed,
        c.live.load(Relaxed),
        c.kept.load(Relaxed),
    )
}

/// Copies let go after a few hundred others, as a frame's are: all are
/// placed.
#[test]
fn short_lived_copies_are_all_placed() {
    let (placed, committed, _, kept) = churn(|n| Some(200 + n % 300));
    assert_eq!((placed, committed), (200_000, 0));
    // The copies of about two heaps alive at the end.
    assert!(kept <= 3 * HEAP, "kept {kept}");
}

/// Lifetimes from one copy to about 100,000, spread: the heaps kept stay
/// within the bound, and every copy is placed or committed.
#[test]
fn staggered_lifetimes_stay_within_the_bound() {
    let (placed, committed, _, _) = churn(|n| Some(n.wrapping_mul(2_654_435_761) % 100_000));
    assert_eq!(placed + committed, 200_000);
}

/// One copy in seven kept for good pins every heap: past the bound the
/// rest are committed on their own, and the heaps kept stay within it.
#[test]
fn copies_kept_for_good_fall_back_to_their_own_buffers() {
    let (placed, committed, _, _) = churn(|n| (n % 7 != 0).then_some(300));
    assert!(
        placed > 0 && committed > 0,
        "placed {placed} committed {committed}"
    );
}
