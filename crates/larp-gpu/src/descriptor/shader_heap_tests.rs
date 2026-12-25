use super::*;

#[test]
fn only_shader_visible_views_and_samplers_enter_the_registry() {
    for kind in 0..4 {
        for flags in [0, 2, SHADER_VISIBLE, SHADER_VISIBLE | 2] {
            let desc = HeapDesc {
                kind,
                count: 1,
                flags,
                nodes: 0,
            };
            assert_eq!(desc.shader_visible(), kind < 2 && flags & 1 != 0);
        }
    }
}

#[test]
fn refresh_reuses_storage_and_preserves_first_match_and_bounds() {
    let heaps = ShaderHeaps::default();
    let mut snapshot = HeapSnapshot::default();
    assert_eq!(heaps.find(32, &mut snapshot), None);
    heaps.change(|ranges| ranges.extend([(32, 96, 1), (64, 128, 2)]));
    assert_eq!(heaps.find(31, &mut snapshot), None);
    assert_eq!(heaps.find(32, &mut snapshot), Some(1));
    assert_eq!(heaps.find(95, &mut snapshot), Some(1));
    assert_eq!(heaps.find(96, &mut snapshot), Some(2));
    assert_eq!(heaps.find(128, &mut snapshot), None);

    let storage = snapshot.ranges.as_ptr();
    std::thread::scope(|s| {
        s.spawn(|| heaps.change(|ranges| ranges.retain(|&(_, _, at)| at != 1)));
    });
    assert_eq!(heaps.find(32, &mut snapshot), None);
    assert_eq!(heaps.find(64, &mut snapshot), Some(2));
    heaps.change(|ranges| ranges.clear());
    assert_eq!(heaps.find(64, &mut snapshot), None);
    heaps.change(|ranges| ranges.push((32, 96, 3)));
    assert_eq!(heaps.find(64, &mut snapshot), Some(3));
    assert_eq!(snapshot.ranges.as_ptr(), storage);
}

#[test]
fn shader_slot_is_available_during_thread_teardown() {
    struct LateLookup(Box<Heap>, std::sync::mpsc::Sender<bool>);

    impl Drop for LateLookup {
        fn drop(&mut self) {
            let found = shader_slot(self.0.start).is_some_and(|(h, i)| std::ptr::eq(h, &*self.0) && i == 0);
            let _ = self.1.send(found);
        }
    }

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        thread_local! {
            static LATE: std::cell::OnceCell<LateLookup> = const { std::cell::OnceCell::new() };
        }
        // Initialize this destructor before the snapshot's destructor.
        LATE.with(|late| {
            let mut heap = test_view_heap();
            heap.start = std::ptr::from_ref(&*heap) as u64;
            heap.desc.count = 1;
            let lookup = late.get_or_init(|| LateLookup(heap, tx));
            let heap = &*lookup.0;
            let at = std::ptr::from_ref(heap) as usize;
            SHADER_HEAPS.change(|ranges| ranges.push((heap.start, heap.end(), at)));
            assert!(shader_slot(lookup.0.start).is_some());
        });
    }).join().unwrap();
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
}

#[test]
fn readers_keep_stable_ranges_and_refresh_reused_addresses() {
    let heaps = ShaderHeaps::default();
    heaps.change(|ranges| ranges.extend([(0, 32, 1), (32, 64, 2)]));
    let ready = std::sync::Barrier::new(5);
    let published = std::sync::Barrier::new(5);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut snapshot = HeapSnapshot::default();
                let first = heaps.find(32, &mut snapshot);
                ready.wait();
                let stable = (0..1024).all(|_| heaps.find(0, &mut snapshot) == Some(1));
                published.wait();
                assert_eq!(first, Some(2));
                assert!(stable);
                assert_eq!(heaps.find(32, &mut snapshot), Some(3));
            });
        }
        ready.wait();
        for _ in 0..128 {
            heaps.change(|ranges| ranges.push((64, 96, 4)));
            heaps.change(|ranges| ranges.truncate(2));
        }
        heaps.change(|ranges| ranges.truncate(1));
        heaps.change(|ranges| ranges.push((32, 64, 3)));
        published.wait();
    });
}

#[test]
fn saturated_generation_never_reuses_a_stale_address() {
    let mut heaps = ShaderHeaps::default();
    *heaps.generation.get_mut() = u64::MAX - 1;
    let mut snapshot = HeapSnapshot::default();
    heaps.change(|ranges| ranges.push((0, 32, 1)));
    assert_eq!(heaps.find(0, &mut snapshot), Some(1));
    heaps.change(|ranges| ranges[0].2 = 2);
    assert_eq!(heaps.find(0, &mut HeapSnapshot::default()), Some(2));
    assert_eq!(heaps.find(0, &mut snapshot), Some(2));
    heaps.change(|ranges| ranges.clear());
    assert_eq!(heaps.find(0, &mut snapshot), None);
}
