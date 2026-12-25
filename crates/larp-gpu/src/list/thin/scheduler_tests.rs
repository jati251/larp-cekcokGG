use super::*;

#[test]
fn normal_unthrottled_changes_only_priority() {
    assert!(!PriorityMode::Normal.disable_throttling());
    assert!(PriorityMode::Demand.disable_throttling());
    for asked in ["normal-unthrottled", " NORMAL-UNTHROTTLED "] {
        let mode = PriorityMode::parse(Some(asked));
        assert_eq!(mode, PriorityMode::NormalUnthrottled);
        assert_eq!(mode.peak_priority(), 0);
        assert!(mode.disable_throttling());
        assert_eq!(mode.label(), "normal-unthrottled");
    }
}

#[test]
fn translator_priority_preserves_the_existing_normal_overrides() {
    for asked in [None, Some("fast"), Some("Normal"), Some(""), Some("demand"), Some("auto")] {
        assert_eq!(priority_for(asked), 1);
        assert_eq!(PriorityMode::parse(asked), PriorityMode::Demand);
    }
    for asked in ["normal", "NORMAL", " normal ", "0", "off", "OFF"] {
        assert_eq!(priority_for(Some(asked)), 0);
        assert_eq!(PriorityMode::parse(Some(asked)), PriorityMode::Normal);
    }
    for asked in ["1", "on", "true", "above", "above_normal", "always", " ABOVE "] {
        assert_eq!(priority_for(Some(asked)), 1);
        assert_eq!(PriorityMode::parse(Some(asked)), PriorityMode::AboveNormal);
    }
}

#[test]
fn early_priority_and_largest_first_default_on_with_opt_out() {
    for asked in [None, Some(""), Some("1"), Some("on"), Some("true"), Some("yes")] {
        assert!(default_on_flag(asked));
    }
    for asked in ["0", "off", "OFF", "false", "FALSE", "no", " NO "] {
        assert!(!default_on_flag(Some(asked)));
    }
}

fn job(required: bool) -> Arc<Recording> {
    let r = Arc::new(Recording::new(0));
    r.required.store(required, Release);
    r
}

#[test]
fn submitted_keeps_direct_and_duplicate_slots_after_a_missing_back() {
    let direct = super::upload_tests::closed_list();
    let direct_ptr: This = (&raw const *direct).cast();
    let back = super::upload_tests::closed_list();
    let back_ptr: This = (&raw const *back).cast();
    let finished = |ptr: This| {
        let mut list = super::upload_tests::closed_list();
        list.object = Object::new(&THIN_FUNCTIONS);
        let recording = job(false);
        // The fixture owns the list. Publish only the completed pointer,
        // keeping it out of the recording's recycling pool.
        recording.back_ptr.store(ptr as usize, Release);
        recording.done.store(true, Release);
        list.thin.get_mut().unwrap().recording = Some(recording);
        list
    };
    let mut missing = finished(std::ptr::null());
    let mut translated = finished(back_ptr);
    let gap: This = (&raw mut *missing).cast_const().cast();
    let front: This = (&raw mut *translated).cast_const().cast();
    assert_eq!(
        submitted(&[gap, direct_ptr, front, gap, std::ptr::null(), front]),
        [direct_ptr, back_ptr, std::ptr::null(), back_ptr]
    );
    assert!(submitted(&[gap]).is_empty());
}

#[test]
fn frame_pool_sizing_honours_physical_cores_and_overrides() {
    for (logical, physical, expected) in [(6, 6, 2), (8, 4, 2), (8, 8, 3), (12, 6, 4),
        (16, 8, 5), (24, 12, 6)]
    {
        assert_eq!(threads_for(logical, physical, None), expected);
        assert_eq!(threads_for(logical, physical, Some(7)), 7);
    }
    assert!(can_shed(12, 6, 0));
    assert!(!can_shed(16, 8, 0));
    assert!(!can_shed(12, 6, 2));
    assert!(!can_shed(12, 6, 4));
}

#[test]
fn pressure_ages_without_new_reads_and_steps_down_only_after_quiet_intervals() {
    use Pressure::*;
    let bus = StreamPressure::default();
    let sample = |now| bus.sample(now, true, true);
    assert_eq!(sample(0), Calm);
    bus.publish(1, 10, false);
    assert_eq!(sample(21), Calm);
    assert_eq!(sample(22), Active);
    assert_eq!(sample(50), Critical);
    bus.publish(0, 0, false);
    assert_eq!(sample(51), Critical);
    assert_eq!(sample(250), Critical);
    bus.publish(4, 250, false);
    assert_eq!(sample(250), Critical);
    bus.publish(0, 0, false);
    assert_eq!(sample(251), Critical);
    assert_eq!(sample(450), Critical);
    assert_eq!(sample(451), Active);
    assert_eq!(sample(600), Active);
    assert_eq!(sample(601), Calm);
    bus.publish(1, 700, true);
    assert_eq!(sample(700), Calm);
    assert_eq!(sample(711), Calm);
    assert_eq!(sample(712), Active);
    assert_eq!(sample(715), Critical);
    assert_eq!(bus.sample(716, false, true), Calm);
}

#[test]
fn active_pressure_can_expire_under_light_continuous_streaming() {
    use Pressure::*;
    let bus = StreamPressure::default();
    bus.publish(4, 0, false);
    assert_eq!(bus.sample(0, true, true), Active);
    bus.detiles.store(3, Release);
    for now in 1..=151 {
        bus.publish(1, now, true);
        assert_eq!(bus.sample(now, true, true), if now < 151 { Active } else { Calm });
    }
    bus.publish(16, 0, true);
    bus.detiles.store(24, Release);
    assert_eq!(bus.sample(200, false, true), Calm);
    assert_eq!(bus.state.load(Acquire), 0);
}

#[test]
fn read_publication_and_urgent_reader_boost_share_the_stream_switch() {
    for asked in [None, Some(""), Some("0"), Some("off"), Some("false"), Some("no")] {
        assert!(!opt_in_flag(asked));
    }
    for asked in ["1", "on", "ON", "true", "TRUE", "yes", " YES "] {
        assert!(opt_in_flag(Some(asked)));
    }
    let enabled = opt_in_flag(std::env::var("LARP_THIN_STREAM_YIELD").ok().as_deref());
    assert_eq!(update_dstorage_pressure(16, Some(std::time::Instant::now()), true), enabled);
    let bus = stream();
    assert_eq!(bus.reads.load(Acquire) != 0, enabled);
    if !enabled {
        assert_eq!(stream_pressure(), Pressure::Calm);
    }
    update_dstorage_pressure(0, None, false);
}

#[test]
fn detile_markers_balance_on_another_thread_without_sharing_test_pressure() {
    let bus = stream();
    let markers: Vec<_> = (0..8).map(|_| DetileQueued::new()).collect();
    assert_eq!(bus.detiles.load(Acquire), if stream_enabled() { 8 } else { 0 });
    std::thread::spawn(move || {
        assert_eq!(stream().detiles.load(Acquire), 0);
        drop(markers);
        assert_eq!(stream().detiles.load(Acquire), 0);
    }).join().unwrap();
    assert_eq!(bus.detiles.load(Acquire), 0);
}

#[test]
fn pressure_sources_combine_and_large_or_hybrid_cpus_never_shed() {
    use Pressure::*;
    for shed in [true, false] {
        let bus = StreamPressure::default();
        let active = if shed { Active } else { Calm };
        let severe = if shed { Critical } else { Calm };
        bus.publish(4, 1, false);
        assert_eq!(bus.sample(1, true, shed), active);
        bus.publish(16, 1, false);
        assert_eq!(bus.sample(1, true, shed), severe);
        let bus = StreamPressure::default();
        bus.detiles.store(8, Release);
        assert_eq!(bus.sample(1, true, shed), active);
        bus.detiles.store(24, Release);
        assert_eq!(bus.sample(2, true, shed), severe);
        bus.publish(0, 0, false);
        assert_eq!(bus.sample(500, true, shed), severe);
        assert!(!translate_inline(true, true, || unreachable!()));
        assert_eq!(translate_inline(true, false, || severe), shed);
        assert!(!translate_inline(true, false, || Calm));
        assert!(translate_inline(false, false, || unreachable!()));
    }
}

#[test]
fn pressure_keeps_the_calm_pool_and_limits_boosts_during_bursts() {
    let count = AtomicUsize::new(0);
    for (logical, n) in [(6, 2), (8, 3), (12, 6), (16, 8)] {
        assert_eq!(background_limit(n, Pressure::Calm), n);
        assert_eq!(boost_cap(logical, n, Pressure::Calm), n);
        assert_eq!(background_limit(n, Pressure::Active), (n / 2).clamp(1, 3));
        let cap = boost_cap(logical, n, Pressure::Active);
        assert!(cap <= logical - 2);
        assert!(!reserve_boost(&count, cap, || false));
        for _ in 0..cap - 1 {
            assert!(reserve_boost(&count, cap - 1, || true));
        }
        assert!(!reserve_boost(&count, cap - 1, || unreachable!()));
        assert!(reserve_boost(&count, cap, || true));
        assert!(!reserve_boost(&count, cap, || unreachable!()));
        count.store(0, Release);
    }
}

#[test]
fn concurrent_step_down_only_demotes_excess_workers_and_retries_failed_restores() {
    let count = AtomicUsize::new(8);
    let calls = AtomicUsize::new(0);
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let slot = WorkerSlot::new();
                let epoch = slot.begin_recording();
                assert!(slot.boost_if_epoch_with(epoch, true, |_, _, _| true));
                start.wait();
                slot.demote_excess(&count, 3, |_, _, above| {
                    assert!(!above);
                    calls.fetch_add(1, Relaxed);
                    true
                });
                slot.end_recording();
            });
        }
    });
    assert_eq!(calls.load(Relaxed), 5);
    assert_eq!(count.load(Relaxed), 3);
    assert!(!claim_excess(&count, 3));
    let slot = WorkerSlot::new();
    let epoch = slot.begin_recording();
    assert!(slot.boost_if_epoch_with(epoch, true, |_, _, _| true));
    slot.demote_excess(&count, 2, |_, _, _| false);
    assert_eq!(count.load(Relaxed), 3);
    assert!(slot.is_boosted());
    slot.demote_excess(&count, 2, |_, _, _| true);
    assert_eq!(count.load(Relaxed), 2);
    assert!(!slot.is_boosted());
    slot.end_recording();
}

#[test]
fn external_donation_ends_at_the_first_unblocked_chunk() {
    let r = job(false);
    let slot = WorkerSlot::new();
    let epoch = slot.begin_recording();
    assert!(slot.boost_if_epoch_with(epoch, false, |_, _, _| true));
    for (required, waiters) in [(false, 1), (true, 0), (false, 0)] {
        r.required.store(required, Release);
        r.waiters.store(waiters, Release);
        if should_demote(r.required.load(Acquire), r.waiters.load(Acquire) != 0) {
            assert!(slot.ensure_normal_with(|_, _, above| !above));
        }
        assert_eq!(slot.is_boosted(), required || waiters != 0);
    }
    slot.end_recording();
}

#[test]
fn copies_and_compute_precede_graphics_without_reordering_equal_work() {
    let make = |kind, words| {
        let r = Arc::new(Recording::new(kind));
        r.required.store(true, Release);
        r.handed_words.store(words, Release);
        r
    };
    let [small, big, compute, copy] = [make(0, 90), make(0, 4000), make(2, 32), make(3, 32)];
    for by_size in [false, true] {
        let mut pending = [small.clone(), compute.clone(), big.clone(), copy.clone()];
        let mut queue = VecDeque::from(pending.clone());
        let expected = if by_size { [&compute, &copy, &big, &small] } else { [&compute, &copy, &small, &big] };
        for r in expected {
            assert!(Arc::ptr_eq(&take_required(&mut queue, by_size).unwrap(), r));
        }
        let queue = Mutex::new(ReadyQueue { queue: VecDeque::from(pending.clone()), idle: 3 });
        let (first, wake) = promote_pending(&mut pending, &queue, by_size);
        assert!(Arc::ptr_eq(&first.unwrap(), &compute));
        assert_eq!(wake, 3);
        for (got, want) in pending.iter().zip(expected) {
            assert!(Arc::ptr_eq(got, want));
        }
    }
}

#[cfg(windows)]
#[test]
fn rewrite_boost_is_lazy_and_restored_only_with_no_held_lanes() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority, SetThreadPriority};
    std::thread::spawn(|| {
        // SAFETY: all priority operations are local to this test worker.
        let thread = unsafe { GetCurrentThread() };
        let priority = || unsafe { GetThreadPriority(thread) };
        assert_ne!(unsafe { SetThreadPriority(thread, -1) }, 0);
        drop(Rewriting::begin());
        assert_eq!(priority(), -1);
        let guard = Rewriting::begin();
        assert_eq!(priority(), -1);
        table_writing(118);
        table_writing(118);
        table_writing(119);
        let enabled = priority_mode().peak_priority() > 0;
        assert_eq!(priority(), if enabled { 1 } else { -1 });
        assert_eq!(REWRITE_PREV_PRIO.get(), enabled.then_some(-1));
        HELD.with_borrow(|held| assert_eq!(held.len(), 2 * lanes()));
        drop(guard); // set_rewrite_priority asserts HELD is empty.
        assert_eq!(priority(), -1);
        assert_eq!(REWRITE_PREV_PRIO.get(), None);
    }).join().unwrap();
}

#[test]
fn promotion_orders_only_pending_work_and_claims_each_recording_once() {
    let [small, big, tie, running, other] = std::array::from_fn(|_| job(false));
    small.handed.store(10, Release);
    small.translated.store(9, Release);
    big.handed.store(5, Release);
    tie.handed.store(7, Release);
    tie.translated.store(2, Release);
    running.handed.store(20, Release);
    let slots = [small.clone(), big.clone(), running.clone(), tie.clone(), big.clone()];
    for by_size in [false, true] {
        let mut pending = slots.clone();
        let queue = Mutex::new(ReadyQueue {
            queue: VecDeque::from([other.clone(), tie.clone(), small.clone(), big.clone()]),
            idle: 4,
        });
        let (first, wake) = promote_pending(&mut pending, &queue, by_size);
        let first = first.unwrap();
        assert_eq!(wake, 2);
        let expected = if by_size { [&big, &tie, &small] } else { [&small, &big, &tie] };
        assert!(Arc::ptr_eq(&first, expected[0]));
        let ready = held(&queue);
        assert_eq!(ready.queue.len(), 3);
        assert!(Arc::ptr_eq(&ready.queue[0], expected[1]));
        assert!(Arc::ptr_eq(&ready.queue[1], expected[2]));
        assert!(Arc::ptr_eq(&ready.queue[2], &other));
    }
}

#[test]
fn burst_promotion_matches_scalar_order_and_wake_count() {
    let mut seed = 17usize;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 12
    };
    for n in [0, 1, 15, 16, 17, 64] {
        for by_size in [false, true] {
            for idle in 0..=6 {
                let jobs: Vec<_> = (0..70).map(|i| {
                    let r = Arc::new(Recording::new(if i % 5 == 0 { 2 } else { 0 }));
                    r.handed_words.store((random() % 5) as u64, Release);
                    r.done.store(i % 7 == 0, Release);
                    r
                }).collect();
                let mut pending: Vec<_> = (0..n).map(|_| jobs[random() % 60].clone()).collect();
                let mut expected = VecDeque::from(jobs[8..].to_vec());
                expected.rotate_left(random() % 60);
                let queue = Mutex::new(ReadyQueue { queue: expected.clone(), idle });
                let mut sorted = pending.clone();
                sorted.sort_by_cached_key(|r| std::cmp::Reverse(work_key(r, by_size)));
                let mut hits = VecDeque::new();
                for rec in sorted {
                    if !rec.done() && let Some(i) = expected.iter().position(|r| Arc::ptr_eq(r, &rec)) {
                        hits.push_back(expected.remove(i).unwrap());
                    }
                }
                let (first, wake) = promote_pending(&mut pending, &queue, by_size);
                assert_eq!(first.as_ref().map(Arc::as_ptr), hits.pop_front().as_ref().map(Arc::as_ptr));
                assert_eq!(wake, idle.min(hits.len()));
                hits.append(&mut expected);
                assert!(held(&queue).queue.iter().map(Arc::as_ptr).eq(hits.iter().map(Arc::as_ptr)));
            }
        }
    }
}

#[test]
fn racing_promotions_and_worker_claim_each_entry_once() {
    let jobs: Vec<_> = (0..64).map(|_| job(true)).collect();
    let queue = Mutex::new(ReadyQueue { queue: jobs.clone().into(), idle: 1 });
    let gate = std::sync::Barrier::new(3);
    let mut claims = std::thread::scope(|scope| {
        let submit = || {
            let mut pending = jobs.clone();
            gate.wait();
            promote_pending(&mut pending, &queue, true).0.unwrap()
        };
        let a = scope.spawn(submit);
        let b = scope.spawn(submit);
        gate.wait();
        let worker = held(&queue).queue.pop_front().unwrap();
        vec![worker, a.join().unwrap(), b.join().unwrap()]
    });
    claims.extend(held(&queue).queue.drain(..));
    assert_eq!(claims.len(), jobs.len());
    assert!(jobs.iter().all(|r| claims.iter().filter(|c| Arc::ptr_eq(c, r)).count() == 1));
}

#[test]
fn promotion_caps_wake_count_to_idle_workers_and_prefers_word_volume() {
    let [tiny_one_chunk, heavy_one_chunk, multi_chunk] = std::array::from_fn(|_| job(true));
    tiny_one_chunk.handed.store(1, Release);
    tiny_one_chunk.handed_words.store(4, Release);
    heavy_one_chunk.handed.store(1, Release);
    heavy_one_chunk.handed_words.store(360, Release);
    multi_chunk.handed.store(3, Release);
    multi_chunk.handed_words.store(1100, Release);
    multi_chunk.translated_words.store(384, Release); // 716 remaining > 360 > 4

    let mut pending = [tiny_one_chunk.clone(), heavy_one_chunk.clone(), multi_chunk.clone()];
    let queue = Mutex::new(ReadyQueue {
        queue: VecDeque::from([tiny_one_chunk.clone(), heavy_one_chunk.clone(), multi_chunk.clone()]),
        idle: 1,
    });
    let (first, wake) = promote_pending(&mut pending, &queue, true);
    assert!(Arc::ptr_eq(&first.unwrap(), &multi_chunk));
    // 2 remaining promoted items, but only 1 idle worker -> wake == 1.
    assert_eq!(wake, 1);
    let ready = held(&queue);
    assert!(Arc::ptr_eq(&ready.queue[0], &heavy_one_chunk));
    assert!(Arc::ptr_eq(&ready.queue[1], &tiny_one_chunk));
}

#[test]
fn submission_waits_for_close_but_external_calls_see_each_chunk() {
    let rec = job(false);
    let mut inner = held(&rec.inner);
    assert!(!inner.needs_wake(true, &rec.waiters));
    rec.waiters.store(1, Release);
    assert!(!inner.needs_wake(false, &rec.waiters));
    assert!(inner.needs_wake(true, &rec.waiters));
    inner.progress_waiters += 1;
    rec.waiters.fetch_add(1, AcqRel);
    assert!(inner.needs_wake(false, &rec.waiters));
    assert!(inner.needs_wake(true, &rec.waiters));
    inner.progress_waiters -= 1;
    rec.waiters.fetch_sub(1, Release);
    assert!(!inner.needs_wake(false, &rec.waiters));
    assert!(inner.needs_wake(true, &rec.waiters));
}

#[test]
fn partial_and_close_waiters_are_notified_before_timeout() {
    let rec = job(false);
    // Exercise the real worker with a CPU-only back list. A live D3D
    // list must be reset before CLOSE, which this fixture never submits.
    let back = Box::into_raw(super::upload_tests::closed_list()) as usize;
    held(&rec.inner).back = back;
    rec.back_ptr.store(back, Release);
    for whole in [false, true] {
        {
            let mut inner = held(&rec.inner);
            inner.scheduled = true;
            inner.chunks.push(if whole { vec![CLOSE] } else { vec![] });
            inner.advance(&rec.handed);
        }
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let r = &rec;
            let waiter = scope.spawn(move || {
                let mut inner = held(&r.inner);
                tx.send(()).unwrap();
                while if whole { !r.done() } else { r.translated.load(Acquire) == 0 } {
                    assert!(r.wait_for_change(inner, whole, std::time::Duration::from_secs(5)));
                    inner = held(&r.inner);
                }
            });
            rx.recv().unwrap();
            // The worker cannot acquire the lock until registration.
            assert!(rec.run(false).is_none());
            waiter.join().unwrap();
        });
        assert_eq!(rec.done(), whole);
        assert_eq!(rec.waiters.load(Acquire), 0);
        assert_eq!(held(&rec.inner).progress_waiters, 0);
    }
    let back = std::mem::take(&mut held(&rec.inner).back);
    rec.back_ptr.store(0, Release);
    // SAFETY: the scoped workers have joined. Reclaim the test fixture
    // here so the CPU-only list never enters the device recycling pool.
    unsafe { drop(Box::from_raw(back as *mut List)) };
}

#[test]
fn early_priority_is_stable_and_normal_work_stays_fifo() {
    let [a, b, c, d] = [job(false), job(true), job(false), job(true)];
    let mut queue = VecDeque::from([a.clone(), b.clone(), c.clone(), d.clone()]);
    let mut fifo = queue.clone();
    for expected in [&b, &d, &a, &c] {
        assert!(Arc::ptr_eq(&take_ready(&mut queue, true, false).unwrap(), expected));
    }
    assert!(queue.is_empty());
    for expected in [&a, &b, &c, &d] {
        assert!(Arc::ptr_eq(&take_ready(&mut fifo, false, true).unwrap(), expected));
    }
}

#[test]
fn take_required_largest_first_picks_heaviest_and_breaks_ties_fifo() {
    let [bg, small, tie_a, huge, tie_b] = [job(false), job(true), job(true), job(true), job(true)];
    bg.handed_words.store(9999, Release);
    small.handed_words.store(100, Release);
    tie_a.handed_words.store(500, Release);
    huge.handed_words.store(2000, Release);
    tie_b.handed_words.store(500, Release);
    let mut queue = VecDeque::from([bg.clone(), small.clone(), tie_a.clone(), huge.clone(), tie_b.clone()]);
    for expected in [&huge, &tie_a, &tie_b, &small, &bg] {
        assert!(Arc::ptr_eq(&take_ready(&mut queue, true, true).unwrap(), expected));
    }
    assert!(queue.is_empty());
}

#[test]
fn handoff_only_exchanges_a_background_job_for_a_required_one() {
    let active = job(false);
    let other = job(false);
    let small_urgent = job(true);
    let big_urgent = job(true);
    small_urgent.handed_words.store(120, Release);
    big_urgent.handed_words.store(900, Release);
    let mut queue = VecDeque::from([other.clone()]);
    let mut inner = held(&active.inner);
    inner.scheduled = true;
    inner.chunks.extend([vec![0], vec![11], vec![22]]);
    let first = inner.next_chunk().unwrap();
    inner.finish_chunk(first);
    assert!(inner.has_pending());
    assert!(handoff(&mut queue, &active, true).is_none());
    queue.push_back(small_urgent.clone());
    queue.push_back(big_urgent.clone());
    active.waiters.store(1, Release);
    assert!(handoff(&mut queue, &active, true).is_none());
    active.waiters.store(0, Release);
    active.required.store(true, Release);
    assert!(handoff(&mut queue, &active, true).is_none());
    active.required.store(false, Release);
    assert!(Arc::ptr_eq(&handoff(&mut queue, &active, true).unwrap(), &big_urgent));
    assert_eq!(queue.len(), 3);
    assert!(Arc::ptr_eq(&queue[0], &other));
    assert!(Arc::ptr_eq(&queue[1], &small_urgent));
    assert!(Arc::ptr_eq(&queue[2], &active));
    assert!(inner.scheduled);
    drop(inner);
    let resumed = queue.pop_back().unwrap();
    let mut inner = held(&resumed.inner);
    for value in [11, 22] {
        let next = inner.next_chunk().unwrap();
        assert_eq!(next, [value]);
        inner.finish_chunk(next);
    }
    assert!(!inner.has_pending());
    assert_eq!(inner.take_finished(), [vec![0], vec![11], vec![22]]);
}

#[test]
fn outgoing_owner_does_not_clear_a_successor_after_handoff() {
    let first = WorkerSlot::new();
    let next = WorkerSlot::new();
    let token = pack_owner(0, first.begin_recording());
    let owner = AtomicU64::new(token);
    let outgoing = OwnerGuard {
        owner: &owner,
        worker: &first,
        token,
    };

    let successor = pack_owner(1, next.begin_recording());
    owner.store(successor, Release);
    let incoming = OwnerGuard {
        owner: &owner,
        worker: &next,
        token: successor,
    };
    drop(outgoing);
    assert_eq!(owner.load(Acquire), successor);
    assert_eq!(first.epoch.load(Acquire), 2);
    assert_eq!(next.epoch.load(Acquire), 1);
    drop(incoming);
    assert_eq!(owner.load(Acquire), 0);
    assert_eq!(next.epoch.load(Acquire), 2);
}

#[test]
fn worker_priority_inheritance_boosts_matching_epoch_and_restores_cleanly() {
    use std::sync::atomic::AtomicI32;

    let slot = WorkerSlot::new();
    held(&slot.ctrl).handle = 0x1234;
    let level = AtomicI32::new(0);
    let calls = AtomicU64::new(0);
    let mock_set = |handle: usize, is_self: bool, above: bool| {
        if handle == 0 && !is_self {
            return false;
        }
        calls.fetch_add(1, Relaxed);
        level.store(i32::from(above), Relaxed);
        true
    };

    // Even epoch (idle): external boost is rejected.
    assert!(!slot.boost_if_epoch_with(0, false, mock_set));
    assert!(!slot.is_boosted());
    assert_eq!(calls.load(Relaxed), 0);

    // Begin recording (epoch 1, odd): external boost succeeds once and is idempotent.
    let ep1 = slot.begin_recording();
    assert_eq!(ep1, 1);
    let packed = pack_owner(3, ep1);
    assert_eq!(unpack_owner(packed), Some((3, 1)));
    assert_eq!(unpack_owner(0), None);
    assert!(slot.boost_if_epoch_with(ep1, false, mock_set));
    assert!(slot.is_boosted());
    assert_eq!(level.load(Relaxed), 1);
    assert_eq!(calls.load(Relaxed), 1);
    // Redundant boost does not repeat the OS call.
    assert!(!slot.boost_if_epoch_with(ep1, true, mock_set));
    assert_eq!(calls.load(Relaxed), 1);

    // End recording (epoch 2, even): restore drops priority back to NORMAL.
    slot.end_recording();
    assert!(slot.ensure_normal_with(mock_set));
    assert!(!slot.is_boosted());
    assert_eq!(level.load(Relaxed), 0);
    assert_eq!(calls.load(Relaxed), 2);
    // Second restore is a lock-free no-op.
    assert!(!slot.ensure_normal_with(mock_set));
    assert_eq!(calls.load(Relaxed), 2);

    // Start a second recording (epoch 3): stale epoch 1 boost is ignored.
    let ep3 = slot.begin_recording();
    assert_eq!(ep3, 3);
    assert!(!slot.boost_if_epoch_with(ep1, false, mock_set));
    assert!(!slot.is_boosted());
    assert_eq!(calls.load(Relaxed), 2);

    // Missing handle rejects non-self external boost, but still allows self boost.
    held(&slot.ctrl).handle = 0;
    assert!(!slot.boost_if_epoch_with(ep3, false, mock_set));
    assert!(!slot.is_boosted());
    assert!(slot.boost_if_epoch_with(ep3, true, mock_set));
    assert!(slot.is_boosted());
    slot.end_recording();
    assert!(slot.ensure_normal_with(mock_set));
    assert_eq!(level.load(Relaxed), 0);
}

#[test]
fn worker_priority_restore_falls_back_to_the_current_thread() {
    let slot = WorkerSlot::new();
    held(&slot.ctrl).handle = 0x1234;
    let ep = slot.begin_recording();
    assert!(slot.boost_if_epoch_with(ep, false, |_, _, _| true));
    slot.end_recording();

    let mut calls = Vec::new();
    assert!(slot.ensure_normal_with(|handle, is_self, above| {
        calls.push((handle, is_self, above));
        handle == 0 && is_self
    }));
    assert_eq!(calls, [(0x1234, true, false), (0, true, false)]);
    assert!(!slot.is_boosted());
    assert!(!held(&slot.ctrl).boosted);
}

#[test]
fn worker_priority_restore_bounds_failed_attempts_and_can_recover() {
    for handle in [0, 0x1234] {
        let slot = WorkerSlot::new();
        held(&slot.ctrl).handle = handle;
        let ep = slot.begin_recording();
        assert!(slot.boost_if_epoch_with(ep, true, |_, _, _| true));
        slot.end_recording();

        let mut calls = 0;
        assert!(!slot.ensure_normal_with(|_, _, _| {
            calls += 1;
            assert!(calls <= 2);
            false
        }));
        assert_eq!(calls, if handle == 0 { 1 } else { 2 });
        assert!(slot.is_boosted());
        assert!(held(&slot.ctrl).boosted);
        assert!(slot.ensure_normal_with(|_, _, _| true));
        assert!(!slot.is_boosted());
    }
}

#[test]
fn worker_priority_inheritance_never_stays_stuck_boosted_under_concurrent_finish() {
    use std::sync::atomic::AtomicI32;

    struct StopBooster<'a>(&'a AtomicBool);
    impl Drop for StopBooster<'_> {
        fn drop(&mut self) {
            self.0.store(true, Release);
        }
    }

    let slot = WorkerSlot::new();
    held(&slot.ctrl).handle = 0x5678;
    let level = AtomicI32::new(0);
    let mock_set = |_handle: usize, _is_self: bool, above: bool| {
        level.store(i32::from(above), Release);
        true
    };
    let owner = AtomicU64::new(0);
    let done = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let booster = scope.spawn(|| {
            while !done.load(Acquire) {
                if let Some((_, ep)) = unpack_owner(owner.load(Acquire)) {
                    slot.boost_if_epoch_with(ep, false, mock_set);
                }
                std::hint::spin_loop();
            }
        });
        // Drop before scope joins the booster, including on assertion panic.
        let stop = StopBooster(&done);
        for _ in 0..4_000 {
            let ep = slot.begin_recording();
            owner.store(pack_owner(0, ep), Release);
            std::hint::spin_loop();
            owner.store(0, Release);
            slot.end_recording();
            slot.ensure_normal_with(mock_set);
            // A stale booster can transiently publish true before rejecting
            // this epoch. Inspect only the state committed under ctrl.
            let ctrl = held(&slot.ctrl);
            assert!(!ctrl.boosted);
            assert!(!slot.is_boosted());
            assert_eq!(level.load(Acquire), 0);
        }
        drop(stop);
        booster.join().unwrap();
    });
    assert!(!slot.is_boosted());
    assert_eq!(level.load(Acquire), 0);
}

#[test]
fn closed_front_releases_its_chunk_buffer_instead_of_hoarding_it() {
    let mut front = Front::default();
    front.begin(0, std::ptr::null());
    front.put([Plain::DRAW as u64, 3, 1, 0, 0]);
    assert!(front.words.capacity() >= chunk());
    let recording = front.recording.clone().unwrap();
    held(&recording.inner).scheduled = true;
    front.close();
    assert!(front.words.is_empty());
    assert_eq!(front.words.capacity(), 0);
    assert!(recording.remaining_work() > 0);
}
