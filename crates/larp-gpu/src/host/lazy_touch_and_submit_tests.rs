use super::*;
use std::sync::atomic::AtomicUsize;

#[test]
fn completed_leases_detach_once_and_leave_in_flight_entries() {
    let mut pool = [(1, Some(11)), (3, Some(33)), (2, Some(22)), (0, None)];
    assert_eq!(completed_leases(pool.iter_mut().map(|(n, l)| (*n, l)), 2), [11, 22]);
    assert!(completed_leases(pool.iter_mut().map(|(n, l)| (*n, l)), 2).is_empty());
    assert_eq!(pool[1].1, Some(33));
    assert_eq!(completed_leases(pool.iter_mut().map(|(n, l)| (*n, l)), 3), [33]);
}

#[test]
fn card_flights_exclude_waited_work_and_preserve_unknown_dependencies() {
    let mut a = Touch::default();
    a.held.insert(10);
    let mut b = Touch::default();
    b.card.insert(20);
    let flights = [(1, None), (2, Some(&a)), (4, Some(&b))];
    assert_eq!(card_flights(&[], 0), None);
    assert_eq!(card_flights(&flights, 4), None);
    assert_eq!(card_flights(&flights, 0), Some((4, None)));
    assert_eq!(card_flights(&flights, 1), Some((4, Some([10, 20].into_iter().collect()))));
    assert_eq!(card_flights(&flights, 2), Some((4, Some([20].into_iter().collect()))));
}

#[test]
fn take_pending_repairs_first_middle_and_last_and_allows_readding() {
    for key in [10, 20, 40, 99] {
        let mut items = vec![10, 20, 30, 40];
        let mut index = FastMap::default();
        for (i, &k) in items.iter().enumerate() { index.insert(k, i); }
        assert_eq!(take_indexed(&mut items, &mut index, key, |k| *k), (key != 99).then_some(key));
        assert_eq!(take_indexed(&mut items, &mut index, key, |k| *k), None);
        index.insert(key, items.len());
        items.push(key);
        for (i, k) in items.iter().enumerate() { assert_eq!(index[k], i); }
        while let Some(&k) = items.first() {
            assert_eq!(take_indexed(&mut items, &mut index, k, |k| *k), Some(k));
        }
        assert!(index.is_empty());
    }
}

#[test]
fn repeated_list_waits_before_its_first_cpu_fill() {
    let steps = [Step::Fill(80, 12, 8, StepFrom::FillTable)];
    let mut copies = SubmitCopies::default();
    copies.written.push((16, 24));
    copies.gather(1, &steps);
    copies.gather(3, &steps);
    let mut plan = FastMap::default();
    for step in &copies.items {
        plan_cpu_fill(&mut plan, step);
    }
    // Both occurrences bypass the initial settle, so the shared wait
    // must cover the overlapping bytes before list 1 reads them.
    assert_eq!(blocked_by_steps(&copies.written, &[], &copies.items, &plan), None);
    assert_eq!(plan.len(), 1);
    assert!(matches!(plan.get(&copies.items[0].at), Some(Planned::Wait(1, 12, 20))));
    let (waits, has_plans) = replay_plans(&plan);
    assert!(!has_plans);
    assert_eq!(waits[&1], [(12, 20)]);
    assert!(!waits.contains_key(&3));
}

#[test]
fn gathered_steps_match_recorded_order_and_blocking_across_repeated_lists() {
    let first = [
        Step::Host(Box::new(|| {})),
        Step::Copy(40, 10, 4, StepFrom::CopyRegion),
        Step::Fill(80, 12, 8, StepFrom::FillTable),
    ];
    let second = [Step::HostRead(42, 8, Box::new(|| {})), Step::Copy(20, 50, 2, StepFrom::CopyResource)];
    let run = [Step::Run(Box::new(|| {}))];
    let lists = [&first[..], &second[..], &first[..], &run[..]];
    let mut copies = SubmitCopies::default();
    for with_run in [false, true] {
        let lists = &lists[..if with_run { 4 } else { 3 }];
        copies.written.push((0, 64));
        for (i, steps) in lists.iter().enumerate() {
            copies.gather(i, steps);
        }
        let expected: Vec<_> = lists.iter().enumerate().flat_map(|(list, steps)| {
            steps.iter().enumerate().filter_map(move |(i, step)| {
                (!matches!(step, Step::Host(_))).then_some((list, i, step as *const Step as usize))
            })
        }).collect();
        assert_eq!(copies.items.iter().map(|t| (t.list, t.step_idx, t.at)).collect::<Vec<_>>(), expected);
        assert_eq!(copies.has_run, with_run);

        for mask in 0..8 {
            let mut planned = FastMap::default();
            for (i, step) in [&first[1], &first[2], &second[1]].into_iter().enumerate() {
                if mask & (1 << i) != 0 {
                    planned.insert(step as *const Step as usize, Planned::Wait(0, 0, 1));
                }
            }
            for address in 0..64 {
                let written = [(address, address + 1)];
                // Reference: walk the original lists directly, taking the
                // first conflicting read unless a later Run overrides it.
                let mut expected = None;
                for step in lists.iter().flat_map(|steps| steps.iter()) {
                    let hit = |a: usize, len: usize| (a..a + len).contains(&address);
                    let on_card = planned.contains_key(&(step as *const Step as usize));
                    match *step {
                        Step::Run(_) => expected = Some((WHY_RUN, None)),
                        Step::Copy(dst, src, len, _) if !on_card && (hit(dst, len) || hit(src, len)) => {
                            expected.get_or_insert((WHY_READ, Some(15)));
                        }
                        Step::Fill(_, src, len, _) if !on_card && hit(src, len) => {
                            expected.get_or_insert((WHY_READ, Some(16)));
                        }
                        Step::HostRead(src, len, _) if hit(src, len) => {
                            expected.get_or_insert((WHY_READ, Some(16)));
                        }
                        _ => {}
                    }
                }
                assert_eq!(blocked_by_steps(&written, &[], &copies.items, &planned), expected);
            }
        }
        copies.reset();
        assert!(copies.items.is_empty() && !copies.has_run);
    }
}

#[test]
fn exact_reads_remain_blocking_when_an_aliased_refresh_is_planned() {
    let refresh = CardStep {
        list: 0, step_idx: 0, at: 1, kind: CardKind::Refresh, from: 24, to: 32, src: 0, shadow_ptr: 7,
    };
    let exact = CardStep { step_idx: 1, at: 2, kind: CardKind::Read, ..refresh };
    let mut plan = FastMap::default();
    let check = |steps: &[CardStep], owner, plan: &FastMap<_, _>| {
        blocked_by_steps(&[(16, 32)], &[(owner, 16, 32)], steps, plan)
    };
    assert_eq!(check(&[refresh, exact], 7, &plan), None);
    assert_eq!(check(&[refresh], 8, &plan), Some((WHY_READ, Some(17))));
    plan.insert(1, Planned::Refresh(Vec::new()));
    assert_eq!(check(&[refresh], 8, &plan), None);
    assert_eq!(check(&[refresh, exact], 8, &plan), Some((WHY_READ, Some(17))));
    assert_eq!(check(&[exact], 0, &plan), Some((WHY_READ, Some(17))));
}

#[test]
fn touch_ranges_match_sorting_all_ranges_and_release_bridged_storage() {
    let choices = [(0, 5), (5, 8), (1, 2), (3, 3), (8, 13), (16, 20), (0, 20), (usize::MAX - 1, usize::MAX)];
    for mut code in 0..choices.len().pow(4) {
        let input: [_; 4] = std::array::from_fn(|_| {
            let range = choices[code % choices.len()];
            code /= choices.len();
            range
        });
        let mut ranges = TouchRanges::One(input[0]);
        for &range in &input[1..] {
            ranges.push(range);
        }
        ranges.join();
        let expected = crate::shadow::joined(input.to_vec());
        assert_eq!(&*ranges, expected.as_slice(), "{input:?}");
        assert_eq!(matches!(ranges, TouchRanges::One(_)), expected.len() == 1);
    }
}

#[test]
fn sorted_range_walk_matches_probing_each_interval() {
    let ranges = [(0, 4), (4, 5), (2, 2), (7, 9), (9, 12), (6, 22), (21, 26), (usize::MAX - 1, usize::MAX)];
    let sets: Vec<_> = (0..1usize << ranges.len())
        .map(|mask| {
            let mut selected = Vec::new();
            for (i, &range) in ranges.iter().enumerate() {
                if mask & (1 << i) != 0 {
                    selected.push(range);
                }
            }
            crate::shadow::joined(selected)
        })
        .collect();
    for a in &sets {
        for b in &sets {
            let expected = b.iter().any(|&(from, to)| touches(a, from, to));
            assert_eq!(ranges_meet(a, b), expected, "{a:?} vs {b:?}");
        }
    }
}

#[test]
fn range_conflicts_preserve_other_cross_queue_flags() {
    let mut a = Touch::default();
    let mut b = Touch::default();
    a.writes.insert(1, TouchRanges::One((0, 8)));
    b.reads.insert(1, TouchRanges::One((8, 16)));
    assert!(!meet(&a, &b).order);

    b.steps.insert(1, TouchRanges::One((7, 9)));
    let shared = meet(&a, &b);
    assert!(shared.order && !shared.ranges);

    b.writes.insert(2, TouchRanges::One((30, 50)));
    a.reads.insert(2, TouchRanges::Many(vec![(0, 20), (49, 70)]));
    a.held.insert(2);
    a.textures.insert(3, TexUse { write: false, bracket: false });
    b.textures.insert(3, TexUse { write: true, bracket: false });
    for shared in [meet(&a, &b), meet(&b, &a)] {
        assert!(shared.order && shared.ranges && shared.held && shared.textures);
    }
}

#[test]
fn dirty_masks_keep_every_field_until_the_recording_is_cleared() {
    let dirty = std::sync::atomic::AtomicU16::new(0);
    for (a, b) in [(DIRTY_NAMED, DIRTY_ENTRIES), (DIRTY_CARD_READS, DIRTY_CARD_CONSTANTS)] {
        for first in [a, b] {
            mark_fields(&dirty, DIRTY_SCRATCH);
            mark_fields(&dirty, first);
            mark_fields(&dirty, a | b);
            mark_fields(&dirty, a | b);
            // HostList::clear takes this mask after the last flight lands.
            assert_eq!(dirty.swap(0, Ordering::Relaxed), DIRTY_SCRATCH | a | b);
        }
    }
}

#[test]
fn meet_orders_cross_queue_rt_writes_without_serializing_non_rt_work() {
    let none = Touch::default();
    let read = Touch { rt_read: true, ..Touch::default() };
    let write = Touch { rt_write: true, ..Touch::default() };
    let both = Touch { rt_read: true, rt_write: true, ..Touch::default() };

    // RT write meets RT read or RT write in either direction.
    assert!(meet(&write, &read).order);
    assert!(meet(&read, &write).order);
    assert!(meet(&write, &write).order);
    assert!(meet(&both, &read).order);
    assert!(meet(&read, &both).order);

    // Concurrent RT reads and non-RT compute still overlap freely.
    assert!(!meet(&read, &read).order);
    assert!(!meet(&write, &none).order);
    assert!(!meet(&none, &write).order);
    assert!(!meet(&read, &none).order);
    assert!(!meet(&none, &none).order);
}

fn linear_push_declared(out: &mut Vec<(usize, Vec<(usize, usize)>)>, key: usize, range: (usize, usize)) {
    match out.iter_mut().find(|(k, _)| *k == key) {
        Some((_, ranges)) => {
            if !ranges.contains(&range) {
                ranges.push(range);
            }
        }
        None => out.push((key, vec![range])),
    }
}

#[test]
fn declared_writes_dedup_matches_linear_reference() {
    let fixed = [
        (0x100usize, (0usize, 64usize)),
        (0x200, (128, 256)),
        (0x100, (0, 64)),
        (0x100, (0, 128)),
        (0x300, (64, 96)),
        (0x200, (128, 256)),
        (0x200, (512, 640)),
        (0x100, (256, 512)),
    ];
    let mut fast: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
    let mut by_key: FastMap<usize, usize> = FastMap::default();
    let mut linear: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
    for &(key, range) in &fixed {
        push_declared_range(&mut fast, &mut by_key, key, || key, range);
        linear_push_declared(&mut linear, key, range);
    }
    assert_eq!(fast, linear);

    let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
    let mut next = || -> usize {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let mut fast_fuzz: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
    let mut by_key_fuzz: FastMap<usize, usize> = FastMap::default();
    let mut linear_fuzz: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
    for _ in 0..300 {
        let key = 0x1000 + (next() % 17) * 8;
        let addr = (next() % 12) * 64;
        let len = ((next() % 4) + 1) * 64;
        let range = (addr, addr + len);
        push_declared_range(&mut fast_fuzz, &mut by_key_fuzz, key, || key, range);
        linear_push_declared(&mut linear_fuzz, key, range);
    }
    assert_eq!(fast_fuzz, linear_fuzz);
}

#[test]
fn flight_touch_pending_materializes_lazily_and_caches() {
    let touch = FlightTouch::Pending {
        noted: PreludeNotes { moves: vec![11, 22], read: vec![33, 44] },
        from: 42,
        built: std::sync::OnceLock::new(),
    };
    match &touch {
        FlightTouch::Pending { built, .. } => assert!(built.get().is_none()),
        FlightTouch::Ready(_) => panic!("expected Pending"),
    }
    let calls = AtomicUsize::new(0);
    let first = touch.get_or_build(|noted, from| {
        calls.fetch_add(1, Ordering::Relaxed);
        Touch::of(&[], None, noted, from)
    });
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(first.from, 42);
    assert!(first.textures.get(&11).is_some_and(|u| u.bracket && !u.write));
    assert!(first.textures.get(&22).is_some_and(|u| u.bracket && !u.write));
    assert!(first.fills.contains(&33));
    assert!(first.fills.contains(&44));

    let second = touch.get_or_build(|_, _| panic!("builder must not run twice"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(std::ptr::eq(first, second));
}

#[test]
fn flight_touch_ready_returns_without_invoking_builder() {
    let touch = FlightTouch::Ready(Box::new(Touch { from: 99, ..Touch::default() }));
    let got = touch.get_or_build(|_, _| panic!("Ready touch must not invoke builder"));
    assert_eq!(got.from, 99);
}

#[test]
fn clone_step_shadow_returns_none_for_out_of_bounds() {
    assert!(clone_step_shadow(&[], 0, 0).is_none());
}
