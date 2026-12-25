use super::*;

fn make_final(class: Class, start: usize, end: usize, origin: usize, generation: u64) -> Arc<Final> {
    Arc::new(Final {
        start,
        end,
        generation,
        class,
        origin,
        #[cfg(feature = "diagnostics")]
        how: "test",
        #[cfg(feature = "diagnostics")]
        chain: Default::default(),
        #[cfg(feature = "diagnostics")]
        check: Default::default(),
    })
}

#[test]
fn model_based_remove_overlapping_and_bounds_match_full_recomputation() {
    fn exact_bounds(map: &BTreeMap<usize, Arc<Final>>) -> [ClassBounds; 2] {
        let mut out = [ClassBounds::EMPTY; 2];
        for f in map.values() {
            let c = &mut out[f.class as usize];
            c.count += 1;
            c.min = c.min.min(f.start);
            c.max = c.max.max(f.end);
        }
        out
    }

    fn assert_bounds_exact(idx: &FinalsIndex, context: &str) {
        let snap = idx.fast.snapshot().expect("no concurrent writer");
        let table = idx.read();
        let expected = exact_bounds(&table.map);
        for class in [Class::Streamed, Class::WcHeap] {
            let a = snap[class as usize];
            let b = expected[class as usize];
            assert_eq!(
                (a.count, a.min, a.max),
                (b.count, b.min, b.max),
                "class={class:?} mismatch after {context}: got={a:?} expected={b:?}"
            );
        }
        // Fast `may_meet` / `may_meet_class` must never return false whenever
        // the map-based overlap query finds any candidate.
        for f in table.map.values() {
            assert!(
                idx.may_meet(f.start, f.end),
                "false negative may_meet({:#x}..{:#x}) after {context}",
                f.start,
                f.end
            );
            assert!(
                idx.may_meet_class(f.class, f.start, f.end),
                "false negative may_meet_class({:?}, {:#x}..{:#x}) after {context}",
                f.class,
                f.start,
                f.end
            );
            // Probe 1-byte boundaries just inside start and end as well.
            assert!(idx.may_meet(f.start, f.start + 1));
            assert!(idx.may_meet(f.end - 1, f.end));
        }
        for probe_base in [0x0800usize, 0x1_0000usize] {
            for slot in 0..16usize {
                let from = probe_base + slot * 0x4000;
                let to = from + 0x2800;
                let hits = overlapping(&table.map, from, to);
                if !hits.is_empty() {
                    assert!(
                        idx.may_meet(from, to),
                        "false negative may_meet({from:#x}..{to:#x}) with map candidate after {context}"
                    );
                    for f in &hits {
                        assert!(idx.may_meet_class(f.class, from, to));
                    }
                }
            }
        }
    }

    let idx = FinalsIndex::new();
    let mut gen_id = 1u64;
    let mut next_gen = || {
        let g = gen_id;
        gen_id += 1;
        g
    };

    // 1. Sole range in a class -> remove -> returns to EMPTY (count=0, min=MAX, max=0).
    idx.insert_replacing(make_final(Class::WcHeap, 0x2000, 0x3000, 0x2000, next_gen()));
    assert_bounds_exact(&idx, "insert sole WcHeap");
    idx.remove_overlapping(0x2000, 0x3000);
    assert_bounds_exact(&idx, "remove sole WcHeap");
    assert_eq!(idx.fast.snapshot().unwrap()[Class::WcHeap as usize].count, 0);

    // 2. Remove first range, then last range of the same class.
    idx.insert_replacing(make_final(Class::Streamed, 0x1000, 0x2000, 0x1000, next_gen()));
    idx.insert_replacing(make_final(Class::Streamed, 0x3000, 0x4000, 0x3000, next_gen()));
    idx.insert_replacing(make_final(Class::Streamed, 0x5000, 0x6000, 0x5000, next_gen()));
    assert_bounds_exact(&idx, "insert 3 Streamed");
    idx.remove_overlapping(0x1000, 0x2000); // first
    assert_bounds_exact(&idx, "remove first Streamed");
    idx.remove_overlapping(0x5000, 0x6000); // last
    assert_bounds_exact(&idx, "remove last Streamed");
    idx.remove_overlapping(0x3000, 0x4000); // sole remaining
    assert_bounds_exact(&idx, "remove final remaining Streamed");

    // 3. Remove multiple ranges in ONE remove_overlapping where first & last belong to DIFFERENT classes.
    idx.insert_replacing(make_final(Class::WcHeap, 0x1000, 0x2000, 0x1000, next_gen()));
    idx.insert_replacing(make_final(Class::Streamed, 0x2000, 0x3000, 0x2000, next_gen()));
    idx.insert_replacing(make_final(Class::WcHeap, 0x3000, 0x4000, 0x3000, next_gen()));
    idx.insert_replacing(make_final(Class::Streamed, 0x4000, 0x5000, 0x4000, next_gen()));
    idx.insert_replacing(make_final(Class::WcHeap, 0x6000, 0x7000, 0x6000, next_gen()));
    idx.insert_replacing(make_final(Class::Streamed, 0x7000, 0x8000, 0x7000, next_gen()));
    assert_bounds_exact(&idx, "insert interleaved mixed-class ranges");
    // Removes [0x1000 WcHeap, 0x2000 Streamed, 0x3000 WcHeap, 0x4000 Streamed] (first=WcHeap, last=Streamed).
    let gone = idx.remove_overlapping(0x1000, 0x5000);
    assert_eq!(gone.len(), 4);
    assert_bounds_exact(&idx, "remove multi mixed-class (first=WcHeap, last=Streamed)");
    // Now reverse order: insert Streamed below WcHeap and remove spanning Streamed..WcHeap.
    idx.insert_replacing(make_final(Class::Streamed, 0x5000, 0x6000, 0x5000, next_gen()));
    let gone = idx.remove_overlapping(0x5000, 0x7000); // first=Streamed, last=WcHeap
    assert_eq!(gone.len(), 2);
    assert_bounds_exact(&idx, "remove multi mixed-class (first=Streamed, last=WcHeap)");
    idx.remove_overlapping(0x7000, 0x8000);
    assert_bounds_exact(&idx, "drain all");

    // 4. Randomized model-based test (1,000 steps) across both classes comparing
    // published seqlock bounds against full map recomputation after every mutation.
    let mut seed = 0xA1B2_C3D4_E5F6_0718u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for step in 0..1_000usize {
        let op = next() % 10;
        let class = if next() & 1 == 0 { Class::Streamed } else { Class::WcHeap };
        if op < 5 {
            // Insert a non-overlapping (or occasionally replacing) range across interleaved addresses.
            let slot = (next() % 64) as usize;
            let width = 1 + (next() % 4) as usize;
            let start = 0x1_0000 + slot * 0x1000;
            let end = start + width * 0x1000;
            let origin = 0x1_0000 + ((next() % 8) as usize) * 0x1000;
            // Keep non-overlapping most of the time by skipping if occupied; allow replace 1/4 of the time.
            if step % 4 != 0 && has_overlapping(&idx.read().map, start, end) {
                continue;
            }
            idx.insert_replacing(make_final(class, start, end, origin, next_gen()));
            assert_bounds_exact(&idx, &format!("step {step} insert {class:?} {start:#x}..{end:#x}"));
        } else if op < 8 {
            // Remove a range (single, first, last, or multi-class span).
            let slot = (next() % 64) as usize;
            let width = 1 + (next() % 12) as usize;
            let from = 0x1_0000 + slot * 0x1000;
            let to = from + width * 0x1000;
            idx.remove_overlapping(from, to);
            assert_bounds_exact(&idx, &format!("step {step} remove_overlapping {from:#x}..{to:#x}"));
        } else {
            // Remove by origin.
            let origin = 0x1_0000 + ((next() % 8) as usize) * 0x1000;
            idx.remove_origin(class, origin);
            assert_bounds_exact(&idx, &format!("step {step} remove_origin {class:?} {origin:#x}"));
        }
    }
}

#[test]
fn finals_index_per_class_bounds_and_inter_heap_gap_exactness() {
    let idx = FinalsIndex::new();
    let mut reference: BTreeMap<usize, Arc<Final>> = BTreeMap::new();
    let mut gen_id = 1u64;

    let check = |idx: &FinalsIndex, reference: &BTreeMap<usize, Arc<Final>>| {
        let probes = [
            (0x1000usize, 0x1800usize),
            (0x2000, 0x3000),
            (0x2800, 0x3800),
            (0x3000, 0x4000),
            (0x5000, 0x6000), // gap between WcHeap and Streamed!
            (0x8000, 0x9000),
            (0x8800, 0x9800),
            (0xA000, 0xB000),
            (0xC000, 0xD000),
        ];
        for &(from, to) in &probes {
            let ref_over = overlapping(reference, from, to);
            let ref_any = !ref_over.is_empty();
            if ref_any {
                assert!(idx.may_meet(from, to), "false negative may_meet({from:#x}..{to:#x})");
            }
            assert_eq!(has_overlapping(&idx.read().map, from, to), ref_any);
            for class in [Class::Streamed, Class::WcHeap] {
                let ref_in = overlapping(reference, from, from + 1).iter().any(|f| f.class == class);
                assert_eq!(idx.in_class(class, from), ref_in, "in_class({class:?}, {from:#x})");
            }
        }
        // Bounds must mirror reference exactly per class.
        let t = idx.read();
        for class in [Class::Streamed, Class::WcHeap] {
            let mut count = 0usize;
            let mut min = usize::MAX;
            let mut max = 0usize;
            for f in reference.values().filter(|f| f.class == class) {
                count += 1;
                min = min.min(f.start);
                max = max.max(f.end);
            }
            let c = t.classes[class as usize];
            assert_eq!((c.count, c.min, c.max), (count, min, max), "bounds for {class:?}");
        }
    };

    // 1. Empty.
    check(&idx, &reference);
    assert!(!idx.may_meet(0x2000, 0x3000));
    assert!(!idx.may_meet(0x3000, 0x3000));

    // 2. WcHeap in [0x2000, 0x4000) and Streamed in [0x8000, 0xB000):
    //    gap [0x4000, 0x8000) must reject lock-free (unlike old monolithic SPAN).
    for (class, s, e, orig) in [
        (Class::WcHeap, 0x2000, 0x3000, 0x2000),
        (Class::WcHeap, 0x3000, 0x4000, 0x2000),
        (Class::Streamed, 0x8000, 0x9000, 0x8000),
        (Class::Streamed, 0xA000, 0xB000, 0xA000),
    ] {
        gen_id += 1;
        let f = make_final(class, s, e, orig, gen_id);
        assert!(idx.insert_replacing(f.clone()).is_empty());
        reference.insert(s, f);
        check(&idx, &reference);
    }
    assert!(!idx.may_meet(0x4000, 0x8000));
    assert!(!idx.may_meet_class(Class::Streamed, 0x2000, 0x4000));
    assert!(!idx.may_meet_class(Class::WcHeap, 0x8000, 0xB000));

    // 3. Replace overlapping Streamed range with a wider one.
    gen_id += 1;
    let wide = make_final(Class::Streamed, 0x8800, 0xA800, 0x8800, gen_id);
    let replaced = idx.insert_replacing(wide.clone());
    assert_eq!(replaced.len(), 2);
    reference.remove(&0x8000);
    reference.remove(&0xA000);
    reference.insert(0x8800, wide);
    check(&idx, &reference);

    // 4. remove_origin removes both WcHeap ranges sharing origin 0x2000 and resets WcHeap bounds.
    let gone_wc = idx.remove_origin(Class::WcHeap, 0x2000);
    assert_eq!(gone_wc.len(), 2);
    reference.remove(&0x2000);
    reference.remove(&0x3000);
    check(&idx, &reference);
    assert!(!idx.may_meet_class(Class::WcHeap, 0x2000, 0x4000));

    // 5. remove_overlapping empties Streamed and resets Streamed bounds.
    let gone_s = idx.remove_overlapping(0x8000, 0xB000);
    assert_eq!(gone_s.len(), 1);
    reference.remove(&0x8800);
    check(&idx, &reference);
    assert!(!idx.may_meet(0x0, usize::MAX));
}

#[test]
fn merge_interval_matches_sort_and_coalesce_reference() {
    let ref_merge = |parts: &mut Vec<(usize, usize)>, a: usize, b: usize| {
        parts.push((a, b));
        parts.sort_unstable();
        let mut joined: Vec<(usize, usize)> = Vec::with_capacity(parts.len());
        for &(x, y) in parts.iter() {
            match joined.last_mut() {
                Some(last) if x <= last.1 => last.1 = last.1.max(y),
                _ => joined.push((x, y)),
            }
        }
        *parts = joined;
    };

    let mut rng = 0x51a7_3c91u32;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng as usize
    };

    for _ in 0..100 {
        let mut fast = Vec::new();
        let mut slow = Vec::new();
        for _ in 0..40 {
            let a = (next() % 64) * 16;
            let b = a + (1 + next() % 8) * 16;
            merge_interval(&mut fast, a, b);
            ref_merge(&mut slow, a, b);
            assert_eq!(fast, slow);
        }
    }
}

#[test]
fn finals_index_concurrent_seqlock_stress() {
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;

    const READERS: usize = 4;
    const ITERS: usize = 2_000;
    let idx = FinalsIndex::new();
    idx.insert_replacing(make_final(Class::WcHeap, 0x1000_0000, 0x1010_0000, 0x1000_0000, 1));
    idx.insert_replacing(make_final(Class::Streamed, 0x8000_0000, 0x8010_0000, 0x8000_0000, 2));

    let done = AtomicBool::new(false);
    let expanding_published = AtomicUsize::new(0);
    let start = Barrier::new(READERS + 1);
    let (idx_ref, done_ref, exp_ref, start_ref) = (&idx, &done, &expanding_published, &start);

    std::thread::scope(|s| {
        for r in 0..READERS {
            s.spawn(move || {
                start_ref.wait();
                let mut n = 0usize;
                while !done_ref.load(Acquire) || n < 64 {
                    // Permanent sentinels in both classes remain visible.
                    assert!(idx_ref.in_class(Class::WcHeap, 0x1000_1000));
                    assert!(idx_ref.in_class(Class::Streamed, 0x8000_1000));
                    assert!(!idx_ref.in_class(Class::Streamed, 0x1000_1000));
                    // Inter-heap gap stays clear.
                    assert!(!idx_ref.in_class(Class::WcHeap, 0x7000_0000));
                    assert!(!idx_ref.in_class(Class::Streamed, 0x7000_0000));
                    // Every concurrently inserted range expanding bounds outside
                    // the previous span must never be rejected by `may_meet`.
                    let k = exp_ref.load(Acquire);
                    if k > 0 {
                        let latest = 0x5000_0000 + (k - 1) * 0x2000;
                        assert!(
                            idx_ref.may_meet(latest, latest + 0x1000),
                            "false negative may_meet on newly expanded range {latest:#x}"
                        );
                        assert!(
                            idx_ref.may_meet_class(Class::WcHeap, latest, latest + 0x1000),
                            "false negative may_meet_class on newly expanded range {latest:#x}"
                        );
                    }
                    let _ = idx_ref.may_meet(0x2000_0000 + ((n + r) & 31) * 0x1_0000, 0x2000_1000 + ((n + r) & 31) * 0x1_0000);
                    n += 1;
                }
            });
        }
        s.spawn(move || {
            start_ref.wait();
            for step in 0..ITERS {
                // Expand WcHeap upper bound outside the previous published span
                // on every 4th step while leaving those ranges live.
                if step % 4 == 0 {
                    let k = step / 4;
                    let base = 0x5000_0000 + k * 0x2000;
                    idx_ref.insert_replacing(make_final(
                        Class::WcHeap,
                        base,
                        base + 0x1000,
                        base,
                        10_000 + k as u64,
                    ));
                    exp_ref.store(k + 1, Release);
                }
                let slot = step & 31;
                let base = 0x2000_0000 + slot * 0x1_0000;
                if idx_ref.remove_overlapping(base, base + 0x4000).is_empty() {
                    idx_ref.insert_replacing(make_final(
                        Class::WcHeap,
                        base,
                        base + 0x4000,
                        base,
                        10 + step as u64,
                    ));
                }
            }
            done_ref.store(true, Release);
        });
    });
}

#[test]
fn remove_origin_handles_adjacent_origins_and_classes() {
    let idx = FinalsIndex::new();
    // Adjacent origins and both classes placed tightly in address order:
    // [0x1000..0x2000) Streamed origin=0x1000
    // [0x2000..0x3000), [0x3000..0x4000), [0x4000..0x5000) WcHeap origin=0x2000 (contiguous chunk)
    // [0x5000..0x6000) WcHeap origin=0x5000
    // [0x6000..0x7000) Streamed origin=0x6000
    idx.insert_replacing(make_final(Class::Streamed, 0x1000, 0x2000, 0x1000, 1));
    idx.insert_replacing(make_final(Class::WcHeap, 0x2000, 0x3000, 0x2000, 2));
    idx.insert_replacing(make_final(Class::WcHeap, 0x3000, 0x4000, 0x2000, 3));
    idx.insert_replacing(make_final(Class::WcHeap, 0x4000, 0x5000, 0x2000, 4));
    idx.insert_replacing(make_final(Class::WcHeap, 0x5000, 0x6000, 0x5000, 5));
    idx.insert_replacing(make_final(Class::Streamed, 0x6000, 0x7000, 0x6000, 6));

    // Wrong class at origin 0x2000 must remove nothing.
    assert!(idx.remove_origin(Class::Streamed, 0x2000).is_empty());
    // Absent origin below/between/above existing origins must remove nothing.
    assert!(idx.remove_origin(Class::WcHeap, 0x0800).is_empty());
    assert!(idx.remove_origin(Class::WcHeap, 0x9000).is_empty());

    // Removing (WcHeap, 0x2000) must remove all 3 contiguous entries and leave
    // both adjacent Streamed origins and the adjacent WcHeap origin 0x5000 intact.
    let gone = idx.remove_origin(Class::WcHeap, 0x2000);
    assert_eq!(gone.len(), 3);
    let snap = idx.fast.snapshot().unwrap();
    assert_eq!((snap[Class::WcHeap as usize].count, snap[Class::WcHeap as usize].min, snap[Class::WcHeap as usize].max), (1, 0x5000, 0x6000));
    assert_eq!((snap[Class::Streamed as usize].count, snap[Class::Streamed as usize].min, snap[Class::Streamed as usize].max), (2, 0x1000, 0x7000));
    assert!(!idx.may_meet_class(Class::WcHeap, 0x2000, 0x5000));
    assert!(idx.may_meet_class(Class::WcHeap, 0x5000, 0x6000));

    // Removing the last WcHeap origin resets WcHeap bounds to EMPTY without touching Streamed.
    assert_eq!(idx.remove_origin(Class::WcHeap, 0x5000).len(), 1);
    let snap = idx.fast.snapshot().unwrap();
    assert_eq!((snap[Class::WcHeap as usize].count, snap[Class::WcHeap as usize].min, snap[Class::WcHeap as usize].max), (0, usize::MAX, 0));
    assert_eq!((snap[Class::Streamed as usize].count, snap[Class::Streamed as usize].min, snap[Class::Streamed as usize].max), (2, 0x1000, 0x7000));
}

#[test]
#[ignore = "benchmark"]
fn benchmark_finals_per_class_vs_monolithic_span() {
    use std::time::Instant;

    let idx = FinalsIndex::new();
    let old: RwLock<BTreeMap<usize, Arc<Final>>> = RwLock::new(BTreeMap::new());
    for i in 0..128usize {
        let wc = make_final(Class::WcHeap, 0x2_0000_0000 + i * 0x20_0000, 0x2_0010_0000 + i * 0x20_0000, 0x2_0000_0000, i as u64 + 1);
        let st = make_final(Class::Streamed, 0x8_0000_0000 + i * 0x20_0000, 0x8_0010_0000 + i * 0x20_0000, 0x8_0000_0000, i as u64 + 200);
        idx.insert_replacing(wc.clone());
        idx.insert_replacing(st.clone());
        let mut g = old.write().unwrap();
        g.insert(wc.start, wc);
        g.insert(st.start, st);
    }
    // Monolithic SPAN covers [0x2_0000_0000, 0x8_0FF0_0000), so graphics/coherent probes in 0x3..0x7 hit FINALS.read().
    let old_span = [0x2_0000_0000usize, 0x8_1000_0000usize];
    let probes = [
        (0x3_1000_0000usize, 0x3_1000_4000usize),
        (0x4_2000_0000usize, 0x4_2000_4000usize),
        (0x5_3000_0000usize, 0x5_3000_4000usize),
        (0x6_4000_0000usize, 0x6_4000_4000usize),
    ];
    let threads = 8usize;
    let iters = 1_000_000usize;

    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let mut hits = 0usize;
                for i in 0..iters {
                    let (from, to) = probes[i & 3];
                    let ok = from < to
                        && from < old_span[1]
                        && to > old_span[0]
                        && !overlapping(&old.read().unwrap(), from, to).is_empty();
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
                    let (from, to) = probes[i & 3];
                    let ok = idx.may_meet(from, to) && has_overlapping(&idx.read().map, from, to);
                    hits += usize::from(ok);
                }
                std::hint::black_box(hits);
            });
        }
    });
    let new_dt = t1.elapsed();

    eprintln!(
        "8T x {iters} inter-heap finals probes (WcHeap + Streamed active): old(monolithic SPAN + RwLock)={:.2} ms -> new(FinalsIndex per-class seqlock)={:.2} ms, speedup={:.2}x",
        old_dt.as_secs_f64() * 1e3,
        new_dt.as_secs_f64() * 1e3,
        old_dt.as_secs_f64() / new_dt.as_secs_f64(),
    );
}
