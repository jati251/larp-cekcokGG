use super::*;

const ALL_KINDS: [Kind; KINDS] = [
    Kind::Card, Kind::Upload, Kind::ReadBack, Kind::Shared, Kind::CardTilesFixed, Kind::CardGeometryTiles,
];

#[test]
fn kinds_lock_independently_and_pieces_coalesce_on_return() {
    let mut guards = Vec::new();
    for kind in ALL_KINDS {
        guards.push(POOLS[kind as usize].try_lock().expect("independent pool"));
    }
    drop(guards);

    for kind in ALL_KINDS {
        let mut heap = Heap {
            heap: kind, size: 64, free: BTreeMap::from([(0, 64)]), free_bytes: 64, empty_since: Some(0),
        };
        for len in [16, 32] {
            let (at, n) = heap.first_fit(len).unwrap();
            heap.cut(at, n, len);
        }
        assert_eq!(heap.first_fit(17), None);
        assert_eq!(heap.empty_since, None);
        heap.give_back(0, 16);
        assert_eq!(heap.free_bytes, 32);
        assert_eq!(heap.first_fit(32), None); // Two separate pieces.
        heap.give_back(16, 32);
        assert!(heap.empty());
        assert_eq!(heap.first_fit(64), Some((0, 64)));
    }
}

#[test]
fn deferred_release_charges_batches_through_destruction_and_never_exceeds_256_mib() {
    let pending = AtomicU64::new(0);
    let reserve = |bytes| reserve_release(&pending, bytes, UPLOAD_LIMIT, None);
    let in_driver = reserve(HEAP).unwrap();
    let queued = reserve(4 * SMALL_CARD_HEAP).unwrap();
    assert_eq!(pending.load(Ordering::Relaxed), 256 << 20);
    assert!(reserve(FIXED_TILE_HEAP).is_none());
    assert!(reserve(u64::MAX).is_none());
    drop(in_driver);
    assert_eq!(pending.load(Ordering::Relaxed), HEAP);
    drop(queued);
    assert!(reserve(3 * HEAP).is_none());
    assert_eq!(pending.load(Ordering::Relaxed), 0);
}

#[test]
fn deferred_release_bypasses_card_and_system_memory_pressure() {
    use crate::cardmem::Figures;
    let pending = AtomicU64::new(0);
    let f = Figures { budget: 8 << 30, system: 12 << 30, used: 0 };
    let reserve = |limit, used| reserve_release(&pending, HEAP, limit, Some(Figures { used, ..f }));
    assert!(reserve(UPLOAD_LIMIT, f.target() - 1).is_some());
    for used in [f.target(), f.budget, f.budget + 1] {
        assert!(reserve(UPLOAD_LIMIT, used).is_none());
    }
    for limit in [0, 1] {
        assert!(reserve(limit, 0).is_none());
    }
    assert_eq!(pending.load(Ordering::Relaxed), 0);
}

#[test]
fn heap_names_distinguish_kinds_and_reused_slots() {
    let mut generations = std::collections::HashSet::new();
    for (kind, label, size) in [
        (Kind::Card, "Card", HEAP),
        (Kind::Upload, "Upload", HEAP),
        (Kind::ReadBack, "ReadBack", HEAP),
        (Kind::Shared, "Shared", HEAP),
        (Kind::CardTilesFixed, "CardTilesFixed", FIXED_TILE_HEAP),
        (Kind::CardGeometryTiles, "CardGeometryTiles", geometry_heap_size(true)),
        (Kind::Card, "Card", HEAP), // A replacement in the same slot.
    ] {
        let name = heap_name(kind, size);
        let (prefix, rest) = name.split_once(" gen=").unwrap();
        assert_eq!(prefix, format!("placed buffer heap {label}"));
        let (generation, bytes) = rest.split_once(" bytes=").unwrap();
        assert_eq!(bytes.parse::<u64>().unwrap(), size);
        assert!(generations.insert(generation.parse::<u64>().unwrap()));
    }
}

#[test]
fn upload_growth_does_not_gate_other_heap_kinds_or_uncoordinated_requests() {
    let result = take_or_grow(Kind::Upload, true, || None, || {
        // Simulate a driver callback while the upload heap is being created.
        assert_eq!(take_or_grow(Kind::Upload, true, || None, || Some(0)), None);
        assert_eq!(take_or_grow(Kind::Upload, false, || None, || Some(1)), Some(1));
        for kind in ALL_KINDS.into_iter().filter(|&kind| kind != Kind::Upload) {
            assert_eq!(take_or_grow(kind, true, || None, || Some(2)), Some(2));
        }
        Some(3)
    });
    assert_eq!(result, Some(3));
}

#[test]
fn transient_memory_pressure_does_not_disable_a_pool_for_the_session() {
    let oom = Some(HRESULT(crate::object::E_OUTOFMEMORY));
    let cooling = Growth::Ready.failed(oom, 100);
    assert!(!cooling.allowed(1099));
    assert!(cooling.allowed(1100));
    let unsupported = cooling.failed(None, 1100);
    assert!(!unsupported.allowed(u64::MAX));
    assert_eq!(unsupported.failed(oom, 1200), Growth::Unsupported);
}

#[test]
fn upload_bursts_hold_spares_only_while_useful() {
    assert!(!trim_upload(3, Some(20), UPLOAD_IDLE_MS + 19, UPLOAD_LIMIT, false));
    assert!(trim_upload(3, Some(20), UPLOAD_IDLE_MS + 20, UPLOAD_LIMIT, false));
    assert!(!trim_upload(2, Some(20), UPLOAD_IDLE_MS + 20, UPLOAD_LIMIT, false));
    assert!(trim_upload(1, Some(20), 20, 0, true));
    assert!(trim_upload(2, Some(20), 20, 1, false));
    assert!(!trim_upload(2, Some(20), 20, 1, true));
    assert!(trim_upload(1, Some(20), UPLOAD_IDLE_MS + 20, 1, true));
    assert_eq!(retire_on_return(1, 4, [2].into_iter()), Some(2));
    assert_eq!(retire_on_return(UPLOAD_LIMIT, UPLOAD_LIMIT, 0..UPLOAD_LIMIT), Some(UPLOAD_LIMIT));
    assert_eq!(retire_on_return(UPLOAD_LIMIT, UPLOAD_LIMIT - 1, 0..(UPLOAD_LIMIT - 1)), None);
}

#[test]
fn repeated_upload_bursts_reuse_one_spare_unless_ram_is_critical() {
    let gib = 1 << 30;
    let allocations = |sample| {
        let ram = ram_pressure(false, Some(sample));
        let limit = upload_spares(ram, Some(sample), None, UPLOAD_LIMIT);
        let mut made = 0;
        let mut spare = None;
        for burst in 0..20 {
            let now = burst * 1000;
            let heap = take_or_grow(Kind::Upload, false, || spare.map(Some), || {
                made += 1;
                Some(made)
            }).unwrap();
            // Each burst returns its last piece, then crosses a sweep
            // before the next allocation. No two bursts overlap.
            spare = retire_on_return(limit, heap, std::iter::empty()).is_none().then_some(heap);
            if spare.is_some() && trim_upload(1, Some(now), now + 999, limit, true) {
                spare = None;
            }
        }
        made
    };
    for (free, expected) in [(gib, 1), (gib - 1, 20)] {
        assert_eq!(allocations((free, 8 * gib)), expected);
        assert_eq!(allocations((8 * gib, free)), expected);
    }
}

#[test]
fn ram_pressure_requires_both_headrooms_to_recover() {
    let gib = 1 << 30;
    for sample in [(gib, 8 * gib), (8 * gib, gib)] {
        assert!(ram_pressure(false, Some(sample)));
    }
    assert!(!ram_pressure(false, Some((2 * gib, 2 * gib))));
    assert!(ram_pressure(true, Some((3 * gib, 3 * gib - 1))));
    assert!(!ram_pressure(true, Some((3 * gib, 3 * gib))));
    for previous in [true, false] {
        assert_eq!(ram_pressure(previous, None), previous);
    }
    assert_eq!(upload_spares(true, None, None, 0), 0);
    assert_eq!(upload_spares(true, None, None, 1), 1);
    assert_eq!(upload_spares(false, None, Some([0, 0, 100, 76]), 1), 0);
    assert_eq!(upload_spares(false, None, Some([0, 0, 100, 75]), 1), UPLOAD_LIMIT);
    assert_eq!(upload_spares(false, None, Some([0, 0, 0, 76]), 1), UPLOAD_LIMIT);
}

#[test]
fn only_over_budget_cards_use_the_short_spare_timeout() {
    use crate::cardmem::Figures;
    for (budget, tight) in [(7_u64 << 30, true), (16 << 30, false)] {
        let f = Figures { budget, system: budget, used: 0 };
        let normal = tight.then_some(SPARE_IDLE_MS);
        assert_eq!(card_spare_idle_ms(Figures { used: f.target() - 1, ..f }, tight), None);
        assert_eq!(card_spare_idle_ms(Figures { used: f.target(), ..f }, tight), normal);
        assert_eq!(card_spare_idle_ms(Figures { used: budget, ..f }, tight), normal);
        assert_eq!(card_spare_idle_ms(Figures { used: budget + 1, ..f }, tight), Some(OVER_BUDGET_IDLE_MS));
    }
    assert_eq!(card_spare_idle_ms(Figures { budget: 0, system: 0, used: 1 }, true), None);
}

#[test]
fn trim_requires_a_continuously_empty_spare_and_a_pool_that_can_grow() {
    for kind in ALL_KINDS {
        assert_eq!(CARD_KINDS.contains(&kind), kind.on_card());
    }
    for idle in [SPARE_IDLE_MS, OVER_BUDGET_IDLE_MS] {
        let cold = 1_000 + idle;
        let trim = |growth, empty, since, now| trim_card_spare(growth, empty, since, now, idle);
        assert!(!trim(Growth::Ready, true, None, 20_000));
        assert!(!trim(Growth::Ready, true, Some(1_000), 999));
        assert!(!trim(Growth::Ready, true, Some(1_000), cold - 1));
        assert!(trim(Growth::Ready, true, Some(1_000), cold));
        assert!(!trim(Growth::Ready, false, Some(1_000), cold));
        assert!(!trim(Growth::Ready, true, Some(cold), cold));
        assert!(!trim(Growth::Unsupported, true, Some(1_000), cold));
        assert!(!trim(Growth::RetryAfter(cold + 1), true, Some(1_000), cold));
        assert!(trim(Growth::RetryAfter(cold), true, Some(1_000), cold));
    }
}

#[test]
fn fixed_chunks_have_small_card_heaps_of_their_own() {
    assert!(Kind::CardTilesFixed.on_card() && Kind::Card.on_card());
    assert!(!Kind::Upload.on_card() && !Kind::ReadBack.on_card() && !Kind::Shared.on_card());
    assert!(matches!(Kind::CardTilesFixed.place(), crate::hostmem::Place::Card));
    assert_eq!(heap_size_of(Kind::CardTilesFixed), FIXED_TILE_HEAP);
    assert_eq!(selected_heap_size(Kind::Card, heap_size, None), heap_size());
    // (LarpCity PR #5691: HEAP on a large card, SMALL_CARD_HEAP under 10 GiB.)
    assert!(heap_size() == HEAP || heap_size() == SMALL_CARD_HEAP);
    // The fixed chunks (a structure's 64 KiB tile, the positions' pool's 1 MiB) fit,
    // several of the largest to a heap.
    assert!(FIXED_TILE_HEAP < HEAP && FIXED_TILE_HEAP.is_multiple_of(STEP));
    assert!(FIXED_TILE_HEAP >= 4 * (1 << 20));
    assert_eq!(fixed_kind(Kind::Card, crate::hostmem::Pool::RayTracing, 1 << 20), Kind::CardTilesFixed);
    assert_eq!(fixed_kind(Kind::Card, crate::hostmem::Pool::RayTracing, 64 << 10), Kind::CardTilesFixed);
    assert_eq!(fixed_kind(Kind::Card, crate::hostmem::Pool::RayTracing, 8 << 20), Kind::Card);
    assert_eq!(fixed_kind(Kind::Upload, crate::hostmem::Pool::RayTracing, 1 << 20), Kind::Upload);
}

#[test]
fn geometry_tiles_use_dedicated_fixed_heap_kind() {
    use crate::hostmem::Pool::Geometry;
    let kind = fixed_kind(Kind::Card, Geometry, 4 << 20);
    assert_eq!(kind, Kind::CardGeometryTiles);
    assert!(CARD_KINDS.contains(&kind));
    assert!(matches!(kind.place(), crate::hostmem::Place::Card));
    assert_eq!(geometry_heap_size(true), 16 << 20);
    assert_eq!(geometry_heap_size(false), 32 << 20);
    assert_eq!(selected_heap_size(kind, || SMALL_CARD_HEAP, Some(HEAP)), 16 << 20);
    assert_eq!(selected_heap_size(kind, || HEAP, Some(SMALL_CARD_HEAP)), 32 << 20);
    assert_eq!(fixed_kind(Kind::Upload, Geometry, 4 << 20), Kind::Upload);
    for size in [GEOMETRY_CHUNK - STEP, GEOMETRY_CHUNK + STEP] {
        assert_eq!(fixed_kind(Kind::Card, Geometry, size), Kind::Card);
    }
}

#[test]
fn a_ray_tracing_slab_goes_to_a_fixed_heap() {
    assert_eq!(slab_kind(4 << 20, false, true), Some(Kind::CardTilesFixed));
    assert_eq!(slab_kind(4 << 20, false, false), Some(Kind::Card));
}

#[test]
fn a_slab_of_its_own_is_committed() {
    for size in [(2 << 20) + 256, 4 << 20, 9 << 20] {
        assert_eq!(slab_kind(size, true, true), None);
        assert_eq!(slab_kind(size, true, false), Some(Kind::Card));
    }
}

#[test]
fn other_pools_and_sizes_are_unchanged() {
    for size in [1 << 20, FIXED_TILE_HEAP - 256, FIXED_TILE_HEAP + 256] {
        assert_eq!(slab_kind(size, false, true), Some(Kind::Card));
    }
    assert_eq!(fixed_kind(Kind::Card, crate::hostmem::Pool::Copies, FIXED_TILE_HEAP), Kind::Card);
}

#[test]
fn buffer_heap_override_preserves_placement_and_other_pools() {
    for (dedicated, system) in [(0, HEAP), (8 << 30, 64 << 20), (12 << 30, 64 << 20), (16 << 30, HEAP)] {
        let automatic = heap_size_for(dedicated);
        for (raw, mb) in [(" 32 ", 32), ("64", 64), ("128", 128)] {
            let card = card_heap_override(raw);
            assert_eq!(card, Some(mb << 20));
            let size = selected_heap_size(Kind::Card, || panic!("no adapter query needed"), card);
            assert_eq!(size, mb << 20);
            assert!(size >= MOST && size.is_multiple_of(STEP));
            assert_eq!(selected_heap_size(Kind::CardTilesFixed, || unreachable!(), card), FIXED_TILE_HEAP);
            for kind in [Kind::Upload, Kind::ReadBack, Kind::Shared] {
                assert_eq!(selected_heap_size(kind, || automatic, card), system);
            }
        }
    }
    assert_eq!(card_heap_override("32"), Some(MOST));
}

#[test]
#[ignore = "requires a D3D12 device and a fresh process for the global heap pool"]
fn card_heap_places_largest_buffer_and_reuses_its_space() {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: create the default device with a live output slot.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("D3D12 device");
    let device = device.expect("device");
    let place = |bytes| {
        buffer(
            &device, Kind::Card, crate::hostmem::Pool::Geometry, bytes,
            D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_NONE,
        )
    };
    let snapshot = || {
        let card = pool(Kind::Card);
        let mut heaps = card.heaps.iter().flatten();
        let h = heaps.next().expect("one card heap");
        assert!(heaps.next().is_none());
        (h.heap.clone(), h.size, h.free_bytes, h.free.clone())
    };
    let size = heap_size_of(Kind::Card);
    eprintln!("card heap {} MiB, placement {} MiB", size >> 20, MOST >> 20);
    assert!(place(MOST + 1).is_none());
    let first = place(MOST).expect("largest placed buffer");
    let occupied = snapshot();
    assert_eq!((occupied.1, occupied.2), (size, size - MOST));
    if size == MOST {
        assert!(occupied.3.is_empty());
    }
    drop(first);
    let free = snapshot();
    assert_eq!(free.2, size);
    assert_eq!(free.3, BTreeMap::from([(0, size)]));
    let second = place(MOST).expect("reuse");
    assert_eq!(snapshot(), occupied);
    drop(second);
    assert_eq!(snapshot(), free);
}

#[test]
fn unsafe_or_invalid_buffer_heap_sizes_keep_automatic_sizing() {
    for raw in ["", "0", "16", "31", "33", "129", "-32", "32MB", "18446744073709551616"] {
        let card = card_heap_override(raw);
        assert_eq!(card, None);
        for dedicated in [0, 6 << 30, 12 << 30] {
            let auto = heap_size_for(dedicated);
            assert_eq!(selected_heap_size(Kind::Card, || auto, card), auto);
        }
    }
}

#[test]
fn small_upload_allocations_still_trigger_proactive_refill_when_room_is_low() {
    let empty = Pool { heaps: Vec::new(), growth: Growth::Ready };
    assert!(should_prefill_upload(true, Kind::Upload, &empty));
    assert!(!should_prefill_upload(false, Kind::Upload, &empty));
    assert!(!should_prefill_upload(true, Kind::Card, &empty));
    let cooling = Pool { heaps: Vec::new(), growth: Growth::RetryAfter(100) };
    assert!(!should_prefill_upload(true, Kind::Upload, &cooling));
}

#[test]
fn small_card_heap_is_32_mib_and_fits_most() {
    assert_eq!(heap_size_for(8 << 30), 32 << 20);
    assert_eq!(heap_size_for(SMALL_CARD - 1), SMALL_CARD_HEAP);
    assert_eq!(heap_size_for(SMALL_CARD), HEAP);
    assert_eq!(heap_size_for(0), HEAP);
    assert!(SMALL_CARD_HEAP >= MOST);
    assert_eq!(SMALL_CARD_HEAP % STEP, 0);
}
