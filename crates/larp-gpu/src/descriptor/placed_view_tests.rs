use super::*;

#[test]
fn batch_records_match_striped_reads_for_repeats_masked_indices_and_chunk_boundaries() {
    #[repr(align(32))]
    struct Table([[u64; 4]; 65]);
    let slots = Table(std::array::from_fn(|i| std::array::from_fn(|j| (4 * i + j) as u64)));
    let table = slots.0.as_ptr() as u64;
    for indices in [vec![], vec![4; 33], (0..65).collect(), vec![64, 0, 17, 1, 17, 12, 64]] {
        let entries: Vec<_> = indices.iter().map(|i| 0x8000_0000u32 | i).collect();
        let handles: Vec<_> = indices.iter().map(|&i| table + u64::from(i) * 32).collect();
        let expected: Vec<_> = handles.iter().copied().map(record_words).collect();
        let mut out = vec![[u64::MAX; 4]; entries.len()];
        read_records_table_batch(table, &entries, 0x7fff_ffff, &mut out);
        assert_eq!(out, expected);
        out.fill([u64::MAX; 4]);
        read_records_handles(&handles, &mut out);
        assert_eq!(out, expected);
    }
    // Missing slots use the caller's zero sentinel. Invalid ranges must
    // never wrap into a low address or leave an old scratch value behind.
    let mut out = [[1; 4]; 3];
    let bytes: [u8; 64] = std::array::from_fn(|i| i as u8);
    for offset in 0..16 {
        let h = bytes[offset..].as_ptr() as u64;
        read_records_handles(&[h, h, h], &mut out);
        assert_eq!(out, [record_words(h); 3]);
        let expected = std::array::from_fn(|i| {
            let start = offset + i * 8;
            u64::from_ne_bytes(bytes[start..start + 8].try_into().unwrap())
        });
        assert_eq!(out, [expected; 3]);
    }
    read_records_handles(&[0, table, u64::MAX], &mut out);
    assert_eq!(out, [[0; 4], slots.0[0], [0; 4]]);
    read_records_table_batch(u64::MAX - 15, &[0, 1, 2], u32::MAX, &mut out);
    assert_eq!(out, [[0; 4]; 3]);
    out.fill([1; 4]);
    read_records_table_batch(0, &[0, 1, 2], u32::MAX, &mut out);
    assert_eq!(out, [[0; 4]; 3]);
}

#[test]
fn read_records_table_batch_retries_on_concurrent_writer_in_any_stripe() {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    // Exercise the production batching and fallback protocol with atomic
    // payloads so the race itself is well-defined in Rust.
    let slots = [const { [const { AtomicU32::new(0) }; 8] }; 64];
    let table = slots.as_ptr() as u64;
    let entries: [usize; 64] = std::array::from_fn(|i| i);
    let handle = |&i: &usize| table + i as u64 * 32;
    let store = |i, v| {
        let _writing = writing(handle(&i));
        for word in &slots[i] {
            word.store(v, Relaxed);
        }
    };
    let mut out = [[0; 4]; 64];
    let overlap = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            overlap.wait();
            store(43, 1);
            overlap.wait();
        });
        let mut reads = 0;
        read_records_batch(&entries, &mut out, handle, |h| {
            let i = ((h - table) / 32) as usize;
            if i == 43 {
                reads += 1;
            }
            std::array::from_fn(|j| {
                if i == 43 && reads == 1 && j == 4 {
                    overlap.wait();
                    overlap.wait();
                }
                slots[i][j].load(Relaxed)
            })
        });
        assert!(reads >= 2);
        assert_eq!(out[43], [0x0000_0001_0000_0001; 4]);
    });
    std::thread::scope(|scope| {
        for parity in 0..2 {
            let store = &store;
            scope.spawn(move || {
                for v in 2..100_002u32 {
                    store((v as usize * 34 + parity) % 64, v);
                }
            });
        }
        for _ in 0..100_000 {
            read_records_batch(&entries, &mut out, handle, |h| {
                let slot = &slots[((h - table) / 32) as usize];
                std::array::from_fn(|j| slot[j].load(Relaxed))
            });
            for words in &out {
                let value = words[0] as u32;
                assert_eq!(*words, [u64::from(value) * 0x1_0000_0001; 4]);
            }
        }
    });
}

#[test]
fn heap_offsets_and_old_two_kib_aliases_use_independent_stripes() {
    let base = 0x1234_0000;
    for step in [32, 2048, 4096, 131072, 1048576] {
        assert!(!std::ptr::eq(stripe(base), stripe(base + step)));
    }
    assert!(std::ptr::eq(stripe(base), stripe(base + 16)));
}

#[test]
fn descriptor_readers_wait_for_the_last_writer_and_resume_together() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    let slot = [VIEW_TAG, 17, 23, 1, 2, 3, 4, 5];
    let handle = slot.as_ptr() as u64;
    let a = writing(handle);
    let b = writing(handle);
    std::thread::scope(|scope| {
        let readers: Vec<_> = (0..6)
            .map(|_| scope.spawn(move || read_record::<8>(handle)))
            .collect();
        let until = Instant::now() + Duration::from_secs(5);
        let word = stripe(handle);
        while word.load(Ordering::Acquire) & STRIPE_PARKED == 0 && Instant::now() < until {
            std::thread::yield_now();
        }
        let parked = word.load(Ordering::Acquire) & STRIPE_PARKED != 0;
        drop(a);
        let still_blocked = readers.iter().all(|r| !r.is_finished());
        drop(b);
        assert!(parked && still_blocked);
        for reader in readers {
            assert_eq!(reader.join().unwrap(), slot);
        }
    });
}

#[test]
fn completion_before_registration_does_not_leave_a_waiter() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let word = AtomicU64::new(STRIPE_DONE);
    wait_for_writer(&word, 1);
    assert_eq!(word.load(Ordering::Acquire), STRIPE_DONE);
}

#[test]
fn non_shader_slot_does_not_enqueue_mirror() {
    let mut slot = [0u32; 8];
    let handle = slot.as_mut_ptr() as u64;
    let resource = [3, 0, 0, 0, 64, 0, 64, 0x10001, 28, 1, 0, 1, 0, 0];
    let mut desc = [0; 16];
    desc[..6].copy_from_slice(&[28, 4, 5768, 0, 0, 1]);
    let view = View::Placed(false, resource, desc);
    event_record(handle, view.clone());
    assert_eq!(slot[0], VIEW_TAG);
    assert!(!crate::texevents::take_test_mirror(handle));

    let mut heap = test_view_heap();
    heap.start = handle;
    heap.desc.count = 1;
    let at = std::ptr::from_ref(&*heap) as usize;
    SHADER_HEAPS.change(|ranges| ranges.push((handle, heap.end(), at)));
    event_record(handle, view);
    assert!(crate::texevents::take_test_mirror(handle));
    remake_batch(&[handle], host::By::Drain, false);
    assert_eq!(*heap.pending.lock().unwrap(), [0]);
}

#[test]
fn event_store_keeps_the_full_record_and_carried_entry() {
    let mut slot = [0u32; 8];
    let handle = slot.as_mut_ptr() as u64;
    write_words_in_table(handle, 17, 23, Some([1, 2, 3, 4, 5]));
    assert_eq!(read_record::<8>(handle), [VIEW_TAG, 17, 23, 1, 2, 3, 4, 5]);
    write_words_in_table(handle, 31, 41, None);
    assert_eq!(slot, [VIEW_TAG, 31, 41, 1, 2, 3, 4, 5]);
}

// Reference order before the cache-first lookup, including the second
// probe on permanent buffer hits.
fn old_placed_words(mut view: View) -> [u32; 2] {
    match &mut view {
        View::Placed(unordered, resource, desc) => {
            *resource = crate::resource::placed_desc_key(resource);
            *desc = normalize_placed_desc(*unordered, desc);
            let (shape, address) = shape_of(*unordered, resource, desc);
            if crate::mips::is_handle(address)
                && let Some(shape) = shape_number(shape)
            {
                return mip_words(shape, address);
            }
            if address >> PLACED_ADDRESS_BITS == 0 {
                if !crate::mips::is_handle(address)
                    && resource[0] == 1
                    && setnames::enabled()
                {
                    let len = (u64::from(resource[4]) | u64::from(resource[5]) << 32).max(1);
                    let hash = shape_hash(&shape);
                    if shape_indexed(&shape, hash).is_err()
                        && crate::regions::in_graphics_heap(address as usize, address.saturating_add(len) as usize)
                        && !setnames::recurring(hash)
                        && let Some(name) = setnames::name(&view)
                    {
                        return placed_words(setnames::FRAMED_SHAPE, name);
                    }
                }
                if let Some(shape) = shape_number(shape) {
                    #[cfg(feature = "diagnostics")]
                    NAMED_WHOLE[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return placed_words(shape, address);
                }
            }
        }
        _ => unreachable!(),
    }
    VIEWS.lock().unwrap().entry(view)
}

#[test]
fn normalization_is_idempotent_for_all_view_dimensions() {
    for unordered in [false, true] {
        for dimension in (0..=12).chain([u32::MAX]) {
            let mut desc = std::array::from_fn(|i| 0xa000_0000 + i as u32);
            desc[1] = dimension;
            let once = normalize_placed_desc(unordered, &desc);
            assert_eq!(normalize_placed_desc(unordered, &once), once);
        }
    }
}

fn placed_sample(unordered: bool, buffer: bool, address: u64, format: u32) -> View {
    let mut resource = [0; 14];
    resource[0] = if buffer { 1 } else { 3 };
    resource[1] = 123;
    resource[4] = 256;
    resource[13] = 456;
    let mut desc = [0x1234; 16];
    desc[0] = format;
    desc[1] = if buffer { 1 } else { 4 };
    desc[10] = address as u32;
    desc[11] = (address >> 32) as u32;
    View::Placed(unordered, resource, desc)
}

#[test]
fn placed_records_match_the_previous_path() {
    // The ring policy, frame counter and monotonic shape table are global.
    const CHILD: &str = "TEST_LARP_SHAPE_POLICY";
    let Ok(policy) = std::env::var(CHILD) else {
        for setting in ["0", "1"] {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "descriptor::placed_view_tests::placed_records_match_the_previous_path"])
                .env(CHILD, setting)
                .env("LARP_VIEW_SHAPES", setting)
                .env("LARP_VIEW_SHAPES_FRAMES", "2")
                .output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && stdout.contains("1 passed;"), "{stdout} {}", String::from_utf8_lossy(&out.stderr));
        }
        return;
    };
    let enabled = policy == "1";
    assert_eq!(setnames::enabled(), enabled);
    const BASE: u64 = 0x3000_0000;
    crate::regions::reserved(BASE as usize, 65536, 0, 0x27, 0, false);
    let compare = |view: View, ring: bool| {
        let View::Placed(uav, resource, desc) = &view else { unreachable!() };
        let normalized = View::Placed(*uav, *resource, normalize_placed_desc(*uav, desc));
        let [i, g] = words_for_placed_normalized(&normalized);
        assert_eq!(setnames::is_name(g, payload(i, g)), ring);
        let decoded = view_at(i, g).unwrap();
        for [other, generation] in [old_placed_words(view.clone()), words_for(view)] {
            if ring {
                // Each write acquires a fresh ring name for the same view.
                assert!(setnames::is_name(generation, payload(other, generation)));
                assert_eq!(view_at(other, generation).as_ref(), Some(&decoded));
            } else {
                assert_eq!([other, generation], [i, g]);
            }
        }
        g >> KIND_SHIFT
    };
    for frame in 0..2 {
        for uav in [false, true] {
            for buffer in [false, true] {
                assert_eq!(compare(placed_sample(uav, buffer, BASE, 17), enabled && buffer && frame == 0), PLACED);
                assert_eq!(compare(placed_sample(uav, buffer, crate::mips::HANDLE | 0x1000012, 18), false), MIP);
                assert_eq!(compare(placed_sample(uav, buffer, 1 << 40, 19), false), 0);
            }
        }
        if frame == 0 {
            // Origin poll with a token even on timeout advances the ring frame.
            crate::frame::wait(std::ptr::null(), 0, 0, std::ptr::null(), 2, std::ptr::null_mut());
        }
    }
    VIEWS.lock().unwrap().shapes = SHAPES;
    assert_eq!(compare(placed_sample(false, false, BASE, 20), false), 0);
    assert_eq!(compare(placed_sample(true, true, 0x10000, 21), false), 0);
}

#[test]
fn permanent_placed_path_hashes_once() {
    let mut view = placed_sample(false, true, 0x10000, 0xfef0);
    let View::Placed(_, _, desc) = &mut view else { unreachable!() };
    *desc = normalize_placed_desc(false, desc);
    let words = words_for_placed_normalized(&view);
    assert_eq!(words[1] >> KIND_SHIFT, PLACED);
    for cold in [true, false] {
        if cold {
            SHAPE_NUMBERS.with_borrow_mut(Vec::clear);
        }
        HASH_CALLS.set(0);
        assert_eq!(words_for_placed_normalized(&view), words);
        assert_eq!(HASH_CALLS.get(), 1);
    }
}

#[test]
fn simultaneous_inserts_give_one_permanent_number() {
    let shape = (true, [0xfedc_ba98; 14], [0x89ab_cdef; 14]);
    let both = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let insert = || {
            let found = shape_lookup(&shape);
            both.wait();
            let ShapeFound::Unnumbered(h) = found else { panic!("shape already present") };
            number_new_shape(shape, h).unwrap()
        };
        let other = scope.spawn(insert);
        let n = insert();
        assert_eq!(other.join().unwrap(), n);
        assert_eq!(shape_at(n as usize), Some(&shape));
    });
}

#[test]
fn normalization_keeps_address_and_buffer_fields() {
    let mut desc = [u32::MAX; 16];
    desc[1] = 1;
    let srv = normalize_placed_desc(false, &desc);
    assert_eq!(srv, [u32::MAX, 1, u32::MAX, 0, u32::MAX, u32::MAX, u32::MAX, u32::MAX,
                     u32::MAX, 0, u32::MAX, u32::MAX, 0, 0, 0, 0]);
    let uav = normalize_placed_desc(true, &desc);
    assert_eq!(uav[3], u32::MAX); // Part of FirstElement in a UAV.
    assert_eq!(uav[9..], [0, u32::MAX, u32::MAX, 0, 0, 0, 0]);
}

fn empty_views() -> Views {
    Views {
        list: Default::default(),
        index: Default::default(),
        by_resource: Default::default(),
        free: Default::default(),
        shapes: 0,
        ownerless: Default::default(),
    }
}

#[test]
fn pool_view_keys_exclude_counters_and_reused_table_entries() {
    let mut views = empty_views();
    let resource = 100;
    let counter = 200;
    let view = View::Unordered(resource, counter, None);
    let [index, generation] = views.entry(view.clone());
    let old = u64::from(generation) << 32 | u64::from(index);
    assert_eq!(views.pool_view_keys(resource), [old]);
    assert!(views.pool_view_keys(counter).is_empty());

    // As in forget, an entry released through its counter remains in
    // the primary object's reverse index after the entry is reused.
    views.index.remove(&view);
    views.list[index as usize].1 += 1;
    views.free.push(index);
    let [reused, next] = views.entry(View::Shader(300, None));
    assert_eq!(index, reused);
    assert_ne!(generation, next);
    assert!(views.pool_view_keys(resource).is_empty());
    let new = u64::from(next) << 32 | u64::from(index);
    assert_eq!(views.pool_view_keys(300), [new]);
    assert_ne!(old, new);
    assert!(views.pool_view_keys(counter).is_empty());
}

#[test]
fn ownerless_entries_reuse_slots_with_a_new_generation() {
    let mut views = empty_views();
    let a = View::Constant(16, 16);
    let b = View::Constant(32, 16);
    let c = View::Constant(48, 16);
    let first = views.entry_kept(a.clone(), 1);
    assert_eq!(views.entry_kept(a.clone(), 1), first);
    views.entry_kept(b.clone(), 1);
    let third = views.entry_kept(c, 1);
    assert_eq!(views.list.len(), 2);
    assert_eq!(views.index.len(), 1);
    assert!(!views.index.contains_key(&a) && !views.index.contains_key(&b));
    assert_eq!(first[0], third[0]);
    assert_ne!(first[1], third[1]);
}

#[test]
fn read_record_spin_budget_yields_and_concurrent_reads_never_tear() {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    assert_eq!(READ_RECORD_SPINS, 128);
    assert_eq!(READ_RECORD_YIELD, 64);
    let slot = [VIEW_TAG, 1, 1, 1, 1, 1, 1, 1].map(AtomicU32::new);
    let handle = slot.as_ptr() as u64;
    let overlap = Barrier::new(2);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            overlap.wait();
            for v in 2..=2000 {
                {
                    let _guard = writing(handle);
                    for word in &slot[1..] {
                        word.store(v, Relaxed);
                    }
                }
                if v == 2 {
                    overlap.wait();
                }
            }
        });
        let mut attempts = 0;
        loop {
            let words = read_striped::<8>(handle, || {
                attempts += 1;
                std::array::from_fn(|i| {
                    if attempts == 1 && i == 2 {
                        // Force the very first snapshot to straddle a write.
                        overlap.wait();
                        overlap.wait();
                    }
                    slot[i].load(Relaxed)
                })
            });
            assert!(attempts >= 2);
            assert_eq!(words[0], VIEW_TAG);
            let v = words[1];
            assert!((2..=2000).contains(&v));
            assert_eq!(&words[1..], &[v; 7]);
            if writer.is_finished() {
                break;
            }
        }
        writer.join().unwrap();
    });
}
