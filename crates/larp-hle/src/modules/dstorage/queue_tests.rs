use super::*;

#[test]
fn worker_priority_defaults_to_normal() {
    for asked in [None, Some("normal"), Some("0"), Some("off"), Some(""), Some("unknown")] {
        assert_eq!(worker_priority(asked, || panic!("no opt-in")), 0);
    }
}

#[test]
fn worker_priority_opt_in_matches_translators_with_a_normal_floor() {
    for asked in ["match", "above", "1", "on", " MATCH ", "Above"] {
        for translators in [-1, 0, 1] {
            assert_eq!(worker_priority(Some(asked), || translators), translators.max(0));
        }
    }
}

/// A mip buffer's destination is written whole: what the request does
/// not bring is zeros, whatever the buffer held before.
#[test]
fn the_rest_of_a_buffer_destination_is_zeroed() {
    let mut out = [0xA5u8; 16];
    zero_rest(&mut out, 10);
    assert_eq!(out[..10], [0xA5; 10]);
    assert_eq!(out[10..], [0; 6]);
    let mut full = [0xA5u8; 4];
    zero_rest(&mut full, 4);
    assert_eq!(full, [0xA5; 4]);
    zero_rest(&mut full, 9);
    assert_eq!(full, [0xA5; 4]);
}

#[test]
fn dstorage_workers_are_capped_by_installed_memory() {
    assert_eq!(streaming_workers(12, 12, 0), 2);
    assert_eq!(streaming_workers(4, 8, 0), 2);
    assert_eq!(streaming_workers(1, 1, 0), 1);
    assert_eq!(streaming_workers(2, 2, 0), 2);
    assert_eq!(streaming_workers(12, 12, 6), 6);
    assert_eq!(streaming_workers(12, 16, 0), 12);
    assert_eq!(dstorage_workers_for(Some(15), 16), 4);
    assert_eq!(dstorage_workers_for(Some(16), 16), 4);
    assert_eq!(dstorage_workers_for(Some(17), 16), 6);
    assert_eq!(dstorage_workers_for(Some(23), 16), 6);
    assert_eq!(dstorage_workers_for(Some(24), 16), 6);
    assert_eq!(dstorage_workers_for(Some(25), 16), 12);
    assert_eq!(dstorage_workers_for(Some(31), 24), 12);
    assert_eq!(dstorage_workers_for(Some(32), 16), 12);
    assert_eq!(dstorage_workers_for(Some(33), 32), 16);
    assert_eq!(dstorage_workers_for(Some(63), 32), 16);
    assert_eq!(dstorage_workers_for(Some(64), 32), 16);
    assert_eq!(dstorage_workers_for(Some(65), 32), 24);
    assert_eq!(dstorage_workers_for(Some(128), 32), 24);
    assert_eq!(dstorage_workers_for(None, 12), 8);
    assert_eq!(dstorage_workers_for(Some(32), 4), 4);
    assert_eq!(dstorage_workers_for(Some(16), 0), 1);
}

#[test]
fn streaming_keeps_the_full_ram_tier_above_twelve_threads() {
    let pool = |ram, threads, ecores| {
        let base = dstorage_workers_for(Some(ram), threads);
        let primary = streaming_workers(base, threads, ecores);
        (primary, burst_workers_for(base, primary, ecores))
    };
    assert_eq!(pool(32, 12, 0), (2, 2));
    assert_eq!(pool(32, 13, 0), (12, 0));
    assert_eq!(pool(32, 15, 0), (12, 0));
    assert_eq!(pool(32, 16, 0), (12, 0));
    assert_eq!(pool(64, 16, 0), (16, 0));
    assert_eq!(pool(16, 16, 0), (4, 0));
    assert_eq!(pool(32, 16, 6), (6, 0));
    assert_eq!(pool(32, 17, 0), (12, 0));
}

fn test_lanes(staging: u64) -> Lanes {
    Lanes {
        reclaim_zlib: false,
        lanes: HashMap::new(),
        next_id: 0,
        next_seq: 0,
        staged: 0,
        staging,
        starved: false,
        clock: [0; 4],
        now: 0,
        lane_now: [0; 4],
        primary_workers: 2,
        busy_primaries: 0,
        burst_threshold: Some(4),
        finished_waiters: 0,
    }
}

#[test]
fn failed_primary_spawns_leave_a_worker_for_small_queues_or_fail_startup() {
    assert_eq!(spawn_workers(2, 2, |_, _| false), None);
    let mut roles = Vec::new();
    let counts = spawn_workers(2, 2, |i, burst| {
        if i == 3 {
            roles.push(burst);
            true
        } else {
            false
        }
    });
    assert_eq!(counts, Some((1, 0)));
    assert_eq!(roles, [false]);
    let mut lanes = test_lanes(STAGING);
    lanes.lanes.insert(1, Lane::new(0, 8));
    push_read(&mut lanes, 1, 4096);
    let job = lanes.start_for(roles[0], &Condvar::new()).expect("one ordinary read must run");
    lanes.finish(&job, Ok(()));

    roles.clear();
    let counts = spawn_workers(2, 2, |i, burst| {
        roles.push(burst);
        i != 0
    });
    assert_eq!(counts, Some((2, 1)));
    assert_eq!(roles, [false, false, false, true]);
}

#[test]
fn last_busy_primary_wakes_sleeping_helper_for_third_urgent_read() {
    use std::time::{Duration, Instant};
    const LIMIT: Duration = Duration::from_secs(5);
    let mut lanes = test_lanes(STAGING);
    lanes.lanes.insert(1, Lane::new(1, 8));
    for _ in 0..3 {
        push_read(&mut lanes, 1, 4096);
    }
    let scheduler = Scheduler {
        lanes: Mutex::new(lanes),
        work: Condvar::new(),
        finished: Condvar::new(),
    };
    std::thread::scope(|scope| {
        let (ready, waiting) = std::sync::mpsc::channel();
        let s = &scheduler;
        let helper = scope.spawn(move || {
            let mut lanes = s.lock();
            assert!(lanes.start_for(true, &s.work).is_none());
            // The primaries cannot acquire the lock until the helper waits.
            ready.send(()).unwrap();
            let deadline = Instant::now() + LIMIT;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let (guard, timeout) = s.work.wait_timeout(lanes, left).unwrap();
                lanes = guard;
                assert!(!timeout.timed_out() && Instant::now() < deadline, "helper stayed asleep");
                if let Some(job) = lanes.start_for(true, &s.work) {
                    lanes.finish(&job, Ok(()));
                    return job.seq;
                }
            }
        });
        waiting.recv_timeout(LIMIT).unwrap();
        let mut lanes = scheduler.lock();
        let first = lanes.start_for(false, &scheduler.work).unwrap();
        assert!(!lanes.burst_needed());
        let second = lanes.start_for(false, &scheduler.work).unwrap();
        drop(lanes);
        assert_eq!(helper.join().unwrap(), 2);
        let mut lanes = scheduler.lock();
        assert_eq!(lanes.busy_primaries, 2);
        lanes.finish(&first, Ok(()));
        lanes.finish(&second, Ok(()));
        assert_eq!(lanes.busy_primaries, 0);
    });
}

#[test]
fn burst_workers_stay_idle_on_light_load_and_wake_on_backlog_or_urgent_lanes() {
    assert_eq!(burst_workers_for(4, 2, 0), 2);
    assert_eq!(burst_workers_for(12, 2, 0), 2);
    assert_eq!(burst_workers_for(12, 12, 0), 0);
    assert_eq!(burst_workers_for(12, 4, 4), 0);

    let mut lanes = test_lanes(STAGING);
    lanes.lanes.insert(1, Lane::new(0, 16)); // Normal
    lanes.lanes.insert(2, Lane::new(1, 16)); // High

    // Light normal backlog (< burst_threshold=4): burst worker stays idle
    // without marking staging as starved.
    for _ in 0..3 {
        push_read(&mut lanes, 1, 1 << 20);
    }
    assert!(lanes.start_for(true, &Condvar::new()).is_none());
    assert!(!lanes.starved);

    // Once backlog hits threshold (4 queued), burst worker assists.
    push_read(&mut lanes, 1, 1 << 20);
    let assisted = lanes.start_for(true, &Condvar::new()).expect("burst wakes on backlog");
    assert_eq!(assisted.lane, 1);
    lanes.finish(&assisted, Ok(()));
    // Drain remaining 3 normal reads back to 0.
    for _ in 0..3 {
        let job = lanes.start().unwrap();
        lanes.finish(&job, Ok(()));
    }

    // Two primary workers busy on normal reads + 1 High-priority read waiting:
    // burst worker wakes immediately so urgent work is not starved behind
    // slow normal decodes.
    push_read(&mut lanes, 1, 2 << 20);
    push_read(&mut lanes, 1, 2 << 20);
    let p1 = lanes.start().unwrap();
    let p2 = lanes.start().unwrap();
    push_read(&mut lanes, 2, 1 << 20);
    let urgent = lanes.start_for(true, &Condvar::new()).expect("burst wakes for urgent lane");
    assert_eq!(urgent.lane, 2);
    lanes.finish(&urgent, Ok(()));
    lanes.finish(&p1, Ok(()));
    lanes.finish(&p2, Ok(()));
}

fn test_req(source_size: u32, options: u64) -> Request {
    Request {
        options,
        destination: std::ptr::null_mut(),
        _page_offset: 0,
        destination_size: source_size,
        source: std::ptr::null(),
        offset: 0,
        source_size,
        intermediate_size: 0,
        tag: 0,
        name: std::ptr::null(),
    }
}

fn push_read(lanes: &mut Lanes, id: u64, source_size: u32) {
    lanes
        .lanes
        .get_mut(&id)
        .unwrap()
        .unsubmitted.lock().unwrap()
        .push(Command::Read(QueuedRequest::new(test_req(source_size, ZLIB)), None));
    lanes.submit(id);
}

#[test]
fn staging_floor_respects_ram_and_bounds_uncharged_plain_buffers() {
    assert_eq!(staging_floor(None), STAGING);
    assert_eq!(staging_floor(Some(13)), STAGING);
    assert_eq!(staging_floor(Some(14)), 64 << 20);
    assert_eq!(staging_floor(Some(19)), 64 << 20);
    assert_eq!(staging_floor(Some(20)), 96 << 20);
    let limit = scratch::RETAIN_CAP as u32;
    assert_eq!(staging_bytes(&test_req(limit, 0)), 0);
    assert_eq!(staging_bytes(&test_req(limit + 1, 0)), u64::from(limit + 1));
    assert_eq!(staging_bytes(&test_req(limit, BCPACK)), u64::from(limit));
}

#[test]
fn plain_reads_do_not_block_decode_and_large_reads_release_staging_on_failure() {
    let mut lanes = test_lanes(8 << 20);
    lanes.lanes.insert(1, Lane::new(0, 8));
    let lane = lanes.lanes.get_mut(&1).unwrap();
    for (size, options) in [(6, 0), (6, ZLIB), (9, 0)] {
        lane.unsubmitted.lock().unwrap().push(Command::Read(
            QueuedRequest::new(test_req(size << 20, options)),
            None,
        ));
    }
    lanes.submit(1);
    let plain = lanes.start().unwrap();
    assert_eq!(plain.staging, 0);
    let mut compressed = lanes.start().unwrap();
    assert_eq!(lanes.staged, 6 << 20);
    assert!(lanes.start().is_none());
    lanes.release_staging(&mut compressed);
    let large = lanes.start().unwrap();
    assert_eq!(lanes.staged, 9 << 20);
    lanes.finish(&large, Err(END_OF_FILE));
    lanes.finish(&plain, Ok(()));
    lanes.finish(&compressed, Ok(()));
    assert_eq!(lanes.staged, 0);
    assert_eq!(staging_bytes(&test_req(6 << 20, MEMORY_SOURCE)), 0);
    assert_eq!(staging_bytes(&test_req(6 << 20, MEMORY_SOURCE | ZLIB)), 0);
}

#[test]
fn only_the_first_primary_escapes_starvation_on_shared_cores() {
    for (class, ms, urgent) in [(1, 5, false), (1, 29, false), (1, 30, true),
        (2, 9, false), (2, 10, true), (3, 12, true), (0, 35, true)]
    {
        let boost = ReadBoost::for_read(false, 32, class, Duration::from_millis(ms), true);
        assert_eq!(boost == ReadBoost::Urgent, urgent);
        assert_eq!(active_priority(0, false, true, boost, false, 0), i32::from(urgent));
        assert_eq!(active_priority(0, false, true, boost, false, 1), 0);
        assert_eq!(active_priority(-1, true, true, boost, false, 2), if urgent { 0 } else { -1 });
        assert_eq!(active_priority(-1, false, false, boost, false, 0), -1);
    }
}

#[test]
fn only_urgent_bursts_reach_normal_on_shared_cpus() {
    let base = THREAD_PRIORITY_BELOW_NORMAL;
    for large in [false, true] {
        for boost in [ReadBoost::None, ReadBoost::Normal, ReadBoost::Urgent] {
            let expected = match boost {
                ReadBoost::None => base,
                ReadBoost::Normal if !large => base,
                _ => THREAD_PRIORITY_NORMAL,
            };
            assert_eq!(active_priority(base, true, true, boost, large, 2), expected);
            assert_eq!(active_priority(base, true, false, boost, large, 2), base);
        }
    }
}

#[test]
fn disabling_stream_yield_keeps_only_the_original_large_host_boost() {
    for (class, ms) in [(1, 30), (2, 10), (3, 40)] {
        let boost = ReadBoost::for_read(false, 1, class, Duration::from_millis(ms), false);
        assert_eq!(boost, ReadBoost::Normal);
        for reader in 0..3 {
            assert_eq!(active_priority(0, false, true, boost, false, reader), 0);
            assert_eq!(active_priority(0, false, true, boost, true, reader), i32::from(reader < 2));
        }
    }
}

#[test]
fn priority_boost_is_bounded_by_work_and_explicit_settings() {
    let mut lanes = test_lanes(STAGING);
    lanes.lanes.insert(1, Lane::new(0, 16));
    for _ in 0..8 {
        push_read(&mut lanes, 1, 4096);
    }
    let first = lanes.start().unwrap();
    assert_ne!(first.boost, ReadBoost::None);
    assert_eq!(active_priority(0, false, true, first.boost, true, 1), 1);
    assert_eq!(active_priority(0, false, true, first.boost, false, 1), 0);
    assert_eq!(active_priority(0, false, false, first.boost, true, 1), 0);
    assert_eq!(active_priority(2, false, false, first.boost, true, 1), 2);
    let helper = lanes.start_for(true, &Condvar::new()).unwrap();
    assert_eq!(active_priority(-1, true, true, helper.boost, true, 2), 0);
    let shared = if helper.boost == ReadBoost::Urgent { 0 } else { -1 };
    assert_eq!(active_priority(-1, true, true, helper.boost, false, 2), shared);
    assert_eq!(active_priority(-1, true, false, helper.boost, true, 2), -1);
    lanes.finish(&helper, Ok(()));
    lanes.finish(&first, Ok(()));
    let front = lanes.lanes.get_mut(&1).unwrap().reads.front_mut().unwrap();
    front.2.at -= Duration::from_millis(5);
    assert_ne!(lanes.start().unwrap().boost, ReadBoost::None);
    assert_eq!(active_priority(-1, true, true, ReadBoost::None, true, 2), -1);
    assert_eq!(active_priority(0, false, true, ReadBoost::None, true, 0), 0);
}

#[test]
fn enqueue_is_local_and_pager_sees_every_stage_until_finish_or_close() {
    let mut lanes = test_lanes(STAGING);
    let lane = Lane::new(0, 4);
    let pending = Arc::clone(&lane.unsubmitted);
    lanes.lanes.insert(1, lane);
    let scheduler = Scheduler {
        lanes: Mutex::new(lanes),
        work: Condvar::new(),
        finished: Condvar::new(),
    };
    let read = |at: usize| {
        let request = Request {
            destination: at as *mut c_void,
            ..test_req(64, 0)
        };
        Command::Read(QueuedRequest::new(request), None)
    };
    // Holding lanes must not block an ordinary enqueue.
    std::thread::scope(|scope| {
        let mut lanes = scheduler.lock();
        let (tx, rx) = std::sync::mpsc::channel();
        let s = &scheduler;
        let batch = &pending;
        scope.spawn(move || {
            s.enqueue(1, batch, read(0x1000));
            tx.send(()).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(lanes.start().is_none());
        assert!(in_flight(&lanes, 0x103f, 1));
        assert!(!in_flight(&lanes, 0x1040, 1));
        lanes.submit(1);
        assert!(in_flight(&lanes, 0x1000, 64));
        let job = lanes.start().unwrap();
        assert!(in_flight(&lanes, 0x1000, 64));
        lanes.finish(&job, Ok(()));
        assert!(!in_flight(&lanes, 0x1000, 64));
    });
    // Last submit left a conservative limit of two. Completion made
    // room for a third command, so the slow path must not auto-submit.
    for at in [0x2000, 0x3000, 0x4000] {
        scheduler.enqueue(1, &pending, read(at));
    }
    assert!(scheduler.lock().start().is_none());
    scheduler.close_lane(1);
    scheduler.enqueue(1, &pending, read(0x5000));
    assert!(pending.lock().unwrap().commands.is_empty());
    assert!(!in_flight(&scheduler.lock(), 0x2000, 0x4000));
}

fn compare_destination_scans(lanes: &Lanes) {
    let probes = (0..100).map(|i| (i * 256, 0)).chain([
        (0, usize::MAX), (1, 255), (255, 2), (4097, 1), (0x10000, 64),
        (usize::MAX - 8, 32), (usize::MAX - 1, 1), (usize::MAX, 0),
    ]);
    for (at, len) in probes {
        let end = at.saturating_add(len.max(1));
        let meets = |d: Option<(usize, usize)>| {
            d.is_some_and(|(a, n)| a < end && at < a.saturating_add(n.max(1)))
        };
        let expected = lanes.lanes.values().any(|lane| {
            let batch = lane.unsubmitted.lock().unwrap();
            assert_eq!(batch.destinations.len, batch.commands.len());
            assert_eq!(lane.destinations.len, lane.reads.len());
            batch.commands.iter().any(|c| matches!(c, Command::Read(r, _) if meets(r.address_destination())))
                || lane.reads.iter().any(|r| meets(r.1.address_destination()))
                || lane.running.values().any(|&d| meets(d))
        });
        assert_eq!(in_flight(lanes, at, len), expected, "at={at} len={len}");
    }
}

#[test]
fn grouped_destination_scans_follow_enqueue_submit_wrap_finish_and_close() {
    let mut lanes = test_lanes(STAGING);
    let lane = Lane::new(0, 66);
    let pending = lane.unsubmitted.clone();
    lanes.lanes.insert(1, lane);
    lanes.lanes.insert(2, Lane::new(0, 4));
    let other = lanes.lanes[&2].unsubmitted.clone();
    let scheduler = Scheduler {
        lanes: Mutex::new(lanes),
        work: Condvar::new(),
        finished: Condvar::new(),
    };
    let read = |i: usize| {
        let (at, size, options) = match i % 17 {
            0 => (usize::MAX - 4, 16, 0),
            1 => (usize::MAX, 0, 0),
            2 => (0x10000, 64, PAGE_DESTINATION),
            3 | 4 => (4096, 0, 0),
            _ => ((i % 100) * 256, 1, 0),
        };
        Command::Read(QueuedRequest::new(Request {
            destination: at as *mut c_void,
            ..test_req(size, options)
        }), None)
    };
    // The leading status frees a slot when enqueue auto-submits the full batch.
    let array = Instance::create(
        Object::new("dstorage status array", &STATUS_VTABLE),
        StatusArray { entries: Box::new([AtomicI32::new(E_PENDING)]) },
    ).cast();
    scheduler.enqueue(1, &pending, Command::Status(Status { array, index: 0, submitted: Stamp::now() }));
    compare_destination_scans(&scheduler.lock());
    for i in 0..65 {
        scheduler.enqueue(1, &pending, read(i));
        compare_destination_scans(&scheduler.lock());
    }
    assert_eq!(scheduler.lock().lanes[&1].reads.len(), 64);
    scheduler.lock().submit(1);
    compare_destination_scans(&scheduler.lock());
    let capacity = scheduler.lock().lanes[&1].reads.capacity();
    let mut wrapped = false;
    for i in 0..capacity {
        let mut lanes = scheduler.lock();
        let job = lanes.start().unwrap();
        compare_destination_scans(&lanes);
        lanes.finish(&job, Ok(()));
        compare_destination_scans(&lanes);
        drop(lanes);
        scheduler.enqueue(1, &pending, read(i + 65));
        let mut lanes = scheduler.lock();
        compare_destination_scans(&lanes);
        lanes.submit(1);
        wrapped |= !lanes.lanes[&1].reads.as_slices().1.is_empty();
        compare_destination_scans(&lanes);
    }
    assert!(wrapped);
    scheduler.enqueue(2, &other, read(76));
    let mut lanes = scheduler.lock();
    compare_destination_scans(&lanes);
    lanes.submit(2);
    compare_destination_scans(&lanes);
    while lanes.lanes[&1].reads.len() > 29 || !lanes.lanes[&2].reads.is_empty() {
        let job = lanes.start().unwrap();
        compare_destination_scans(&lanes);
        lanes.finish(&job, Err(END_OF_FILE));
        compare_destination_scans(&lanes);
    }
    drop(lanes);
    for i in 0..33 {
        scheduler.enqueue(1, &pending, read(i));
        compare_destination_scans(&scheduler.lock());
    }
    scheduler.close_lane(1);
    assert_eq!(pending.lock().unwrap().destinations.len, 0);
    compare_destination_scans(&scheduler.lock());
    scheduler.close_lane(2);
    compare_destination_scans(&scheduler.lock());
}

#[test]
fn destination_groups_only_visit_candidates_and_fall_back_for_short_or_missing_summaries() {
    let mut groups = Destinations::default();
    for i in 0..96 {
        groups.push((i >= 32).then_some((i * 8, 1)));
    }
    let mut scans = Vec::new();
    assert!(!groups.any(96, 400, 401, |range| { scans.push(range); false }));
    assert_eq!(scans, [32..64]);
    assert!(!groups.any(96, 0, 1, |_| panic!("disjoint")));
    assert!(groups.any(95, 0, 1, |range| range == (0..95)));
    for _ in 0..65 {
        groups.pop_front();
    }
    assert!(groups.any(31, 0, 1, |range| range == (0..31)));

    groups.clear();
    for _ in 0..32 {
        groups.push(Some((0, 64)));
    }
    for _ in 0..32 {
        groups.pop_front();
        groups.push(Some((1024, 64)));
    }
    assert!(!groups.any(32, 0, 1, |_| panic!("stale bounds after a full turnover")));
}

#[test]
fn full_queue_submits_only_the_previous_batch() {
    let mut lanes = test_lanes(STAGING);
    let lane = Lane::new(0, 2); // One usable slot.
    let pending = Arc::clone(&lane.unsubmitted);
    lanes.lanes.insert(1, lane);
    let scheduler = Scheduler {
        lanes: Mutex::new(lanes),
        work: Condvar::new(),
        finished: Condvar::new(),
    };
    let array: Array = Instance::create(
        Object::new("dstorage status array", &STATUS_VTABLE),
        StatusArray {
            entries: Box::new([AtomicI32::new(E_PENDING)]),
        },
    )
    .cast();
    let status = || Status {
        array,
        index: 0,
        submitted: Stamp::now(),
    };
    let observer = status();
    add_ref_instance(array);
    scheduler.enqueue(1, &pending, Command::Status(status()));
    assert_eq!(observer.entry().load(Ordering::Acquire), E_PENDING);
    scheduler.enqueue(
        1,
        &pending,
        Command::Read(QueuedRequest::new(test_req(64, 0)), None),
    );
    assert_eq!(observer.entry().load(Ordering::Acquire), S_OK);
    assert_eq!(pending.lock().unwrap().commands.len(), 1);
    assert!(scheduler.lock().start().is_none());
    scheduler.close_lane(1);
}

#[test]
fn submit_reuses_the_lane_allocation_without_reordering_reads() {
    let mut lanes = test_lanes(STAGING);
    lanes.lanes.insert(1, Lane::new(0, 8));
    let mut allocation = None;
    for batch in 0..2 {
        let lane = lanes.lanes.get_mut(&1).unwrap();
        for tag in (batch * 3)..(batch * 3 + 3) {
            let request = Request { tag, ..test_req(1, 0) };
            lane.unsubmitted.lock().unwrap().push(Command::Read(QueuedRequest::new(request), None));
        }
        let before = {
            let batch = lane.unsubmitted.lock().unwrap();
            (batch.commands.as_ptr(), batch.commands.capacity())
        };
        assert_eq!(*allocation.get_or_insert(before), before);
        lanes.submit(1);
        let commands = &lanes.lanes[&1].unsubmitted.lock().unwrap().commands;
        assert!(commands.is_empty());
        assert_eq!((commands.as_ptr(), commands.capacity()), before);
    }
    for seq in 0..6 {
        let job = lanes.start().unwrap();
        assert_eq!((job.seq, job.request.tag), (seq, seq));
        lanes.finish(&job, Ok(()));
    }
}

#[test]
fn start_bypasses_head_of_line_blocking_across_lanes_and_allows_first_large_request() {
    let mut lanes = test_lanes(16 << 20);
    lanes.lanes.insert(1, Lane::new(1, 8));
    lanes.lanes.insert(2, Lane::new(0, 8));

    // First large request (> staging) is still allowed when staged == 0.
    push_read(&mut lanes, 1, 20 << 20);
    let mut large = lanes.start().expect("first large request allowed");
    assert_eq!(large.lane, 1);
    assert_eq!(lanes.staged, 20 << 20);
    lanes.release_staging(&mut large);
    assert_eq!(lanes.staged, 0);
    assert_eq!(large.staging, 0);
    lanes.finish(&large, Ok(()));
    assert_eq!(lanes.staged, 0);

    // Hold 10 MiB in flight; high-priority lane 1 wants 12 MiB (doesn't fit),
    // normal-priority lane 2 wants 4 MiB (fits) -> lane 2 starts instead of HoL blocking.
    push_read(&mut lanes, 2, 10 << 20);
    let hold = lanes.start().expect("10 MiB request fits");
    assert_eq!(lanes.staged, 10 << 20);

    push_read(&mut lanes, 1, 12 << 20);
    push_read(&mut lanes, 2, 4 << 20);

    let small = lanes.start().expect("smaller lane 2 request bypasses HoL");
    assert_eq!(small.lane, 2);
    assert_eq!(lanes.staged, 14 << 20);
    assert!(!lanes.starved);

    // Now only lane 1's 12 MiB remains and doesn't fit -> starved.
    assert!(lanes.start().is_none());
    assert!(lanes.starved);

    lanes.finish(&hold, Ok(()));
    lanes.finish(&small, Ok(()));
    assert_eq!(lanes.staged, 0);
    let now_fits = lanes.start().expect("lane 1 fits once staging freed");
    assert_eq!(now_fits.lane, 1);
    lanes.finish(&now_fits, Ok(()));
}

#[test]
fn start_prevents_hol_starvation_under_sustained_small_requests() {
    // 1. Sustained stream of small requests while a holding job keeps staging > 0.
    let mut lanes = test_lanes(16 << 20);
    lanes.lanes.insert(1, Lane::new(1, 32));
    lanes.lanes.insert(2, Lane::new(0, 64));

    push_read(&mut lanes, 2, 10 << 20);
    let hold = lanes.start().expect("10 MiB hold starts");
    assert_eq!(lanes.staged, 10 << 20);

    push_read(&mut lanes, 1, 12 << 20);
    for _ in 0..8 {
        push_read(&mut lanes, 2, 2 << 20);
    }

    let mut bypasses = 0usize;
    for _ in 0..(MAX_HOL_BYPASS + 4) {
        if let Some(job) = lanes.start() {
            assert_eq!(job.lane, 2, "only small fitting requests may bypass hold");
            bypasses += 1;
            lanes.finish(&job, Ok(()));
            push_read(&mut lanes, 2, 2 << 20);
        } else {
            assert!(lanes.starved);
            break;
        }
    }
    assert_eq!(bypasses, MAX_HOL_BYPASS);

    lanes.finish(&hold, Ok(()));
    assert_eq!(lanes.staged, 0);
    let large = lanes
        .start()
        .expect("blocked large winner starts immediately after drain");
    assert_eq!(large.lane, 1);
    assert_eq!(large.staging, 12 << 20);
    lanes.finish(&large, Ok(()));

    // 2. Partial drain where hold finishes while a 6 MiB bypass stays in flight:
    //    subsequent 6 MiB requests cannot keep staged >= 6 MiB forever.
    let mut lanes = test_lanes(16 << 20);
    lanes.lanes.insert(1, Lane::new(1, 32));
    lanes.lanes.insert(2, Lane::new(0, 64));

    push_read(&mut lanes, 2, 8 << 20);
    let hold = lanes.start().expect("8 MiB hold starts");
    push_read(&mut lanes, 1, 12 << 20);
    push_read(&mut lanes, 2, 6 << 20);
    push_read(&mut lanes, 2, 6 << 20);

    let mut in_flight = lanes.start().expect("first 6 MiB bypasses hold");
    assert_eq!(in_flight.lane, 2);
    lanes.finish(&hold, Ok(()));
    assert_eq!(lanes.staged, 6 << 20);

    let mut total_bypasses = 1usize;
    for _ in 0..MAX_HOL_BYPASS {
        push_read(&mut lanes, 2, 6 << 20);
        if let Some(next) = lanes.start() {
            assert_eq!(next.lane, 2);
            total_bypasses += 1;
            lanes.finish(&in_flight, Ok(()));
            in_flight = next;
        } else {
            assert!(lanes.starved);
            break;
        }
    }
    assert_eq!(total_bypasses, MAX_HOL_BYPASS);
    assert!(lanes.start().is_none());
    assert!(lanes.starved);

    lanes.finish(&in_flight, Ok(()));
    assert_eq!(lanes.staged, 0);
    let large = lanes
        .start()
        .expect("12 MiB winner starts once remaining bypass drains");
    assert_eq!(large.lane, 1);
    lanes.finish(&large, Ok(()));

    // 3. Oversized winner (> staging) still starts at staged == 0 even with small stream.
    let mut lanes = test_lanes(16 << 20);
    lanes.lanes.insert(1, Lane::new(1, 32));
    lanes.lanes.insert(2, Lane::new(0, 64));

    push_read(&mut lanes, 2, 10 << 20);
    let hold = lanes.start().expect("10 MiB hold starts");
    push_read(&mut lanes, 1, 20 << 20);
    for _ in 0..8 {
        push_read(&mut lanes, 2, 2 << 20);
    }

    for _ in 0..MAX_HOL_BYPASS {
        let job = lanes.start().expect("bypass within budget");
        assert_eq!(job.lane, 2);
        lanes.finish(&job, Ok(()));
        push_read(&mut lanes, 2, 2 << 20);
    }
    assert!(lanes.start().is_none());
    assert!(lanes.starved);

    lanes.finish(&hold, Ok(()));
    assert_eq!(lanes.staged, 0);
    let oversized = lanes
        .start()
        .expect("oversized request starts when staged == 0");
    assert_eq!(oversized.lane, 1);
    assert_eq!(lanes.staged, 20 << 20);
    lanes.finish(&oversized, Ok(()));

    let resumed = lanes
        .start()
        .expect("small stream resumes once oversized finishes");
    assert_eq!(resumed.lane, 2);
    lanes.finish(&resumed, Ok(()));
}

#[test]
fn start_bounds_high_lane_wait_with_full_probe() {
    check_high_lane_wait(true);
}

#[test]
fn start_bounds_high_lane_wait_without_full_probe() {
    check_high_lane_wait(false);
}

fn check_high_lane_wait(probe_full: bool) {
    const NORMAL: u64 = 1;
    const HIGH_A: u64 = 2;
    const HIGH_B: u64 = 3;
    let mut lanes = test_lanes(10 << 20);
    lanes.lanes.insert(NORMAL, Lane::new(0, 32));
    lanes.lanes.insert(HIGH_A, Lane::new(1, 32));
    lanes.lanes.insert(HIGH_B, Lane::new(1, 32));

    // Keep both streams queued past the bound so exhaustion cannot rescue A.
    for _ in 0..MAX_HOL_BYPASS + 2 {
        push_read(&mut lanes, NORMAL, 6 << 20);
    }
    push_read(&mut lanes, HIGH_A, 6 << 20);
    let array: Array = Instance::create(
        Object::new("dstorage status array", &STATUS_VTABLE),
        StatusArray { entries: Box::new([AtomicI32::new(E_PENDING)]) },
    )
    .cast();
    let status = || Status { array, index: 0, submitted: Stamp::now() };
    // The observer and queued status each own a reference, including on panic.
    let observer = status();
    add_ref_instance(array);
    lanes
        .lanes
        .get_mut(&HIGH_A)
        .unwrap()
        .unsubmitted
        .lock()
        .unwrap()
        .push(Command::Status(status()));
    lanes.submit(HIGH_A);
    let lane = lanes.lanes.get_mut(&HIGH_B).unwrap();
    for _ in 0..MAX_HOL_BYPASS + 2 {
        let request = Request { destination_size: 60 << 20, ..test_req(4 << 20, ZLIB) };
        lane.unsubmitted.lock().unwrap().push(Command::Read(QueuedRequest::new(request), None));
    }
    lanes.submit(HIGH_B);

    let mut normal = lanes.start().expect("normal wins the initial class tie");
    assert_eq!(normal.lane, NORMAL);
    for _ in 0..=MAX_HOL_BYPASS {
        // Only B fits beside normal. Its 60 MiB output costs as much at high
        // priority as 6 MiB at normal priority, restoring the class tie.
        let bypass = lanes.start();
        if let Some(b) = &bypass {
            assert_eq!(b.lane, HIGH_B);
            assert_eq!(lanes.staged, lanes.staging);
            if probe_full {
                // A third worker finding no space must not erase A's wait.
                assert!(lanes.start().is_none());
            }
        }

        lanes.finish(&normal, Ok(()));
        // Give the finishing worker a turn before B releases its 4 MiB.
        let mut next = lanes.start();
        if let Some(b) = bypass {
            lanes.finish(&b, Ok(()));
            if next.is_none() {
                next = lanes.start();
            }
        }
        let job = next.expect("a read must start after staging drains");
        assert_eq!(status_result(observer.array, 0), E_PENDING);
        if job.lane == HIGH_A {
            lanes.finish(&job, Ok(()));
            assert_eq!(status_result(observer.array, 0), S_OK);
            return;
        }
        assert_eq!(job.lane, NORMAL);
        normal = job;
    }
    panic!("high A never started within the bypass bound (probe_full={probe_full})");
}

#[test]
fn two_workers_cannot_starve_a_normal_read_across_staging_drains() {
    const HIGH: u64 = 1;
    const A: u64 = 2;
    const B: u64 = 3;
    let mut lanes = test_lanes(STAGING);
    lanes.lanes.insert(HIGH, Lane::new(1, 8));
    lanes.lanes.insert(A, Lane::new(0, 8));
    lanes.lanes.insert(B, Lane::new(0, 8));
    push_read(&mut lanes, HIGH, 16 << 20);
    let mut high = lanes.start().unwrap();
    push_read(&mut lanes, A, 18 << 20);

    // In weighted MiB, (high, normal) goes from (160, 0) to (160, 200)
    // after B, then (360, 200) after the next high. Both clocks advance
    // by 200 per cycle, so A wins while blocked and loses on every drain.
    for _ in 0..(2 * MAX_HOL_BYPASS + 2) {
        push_read(&mut lanes, HIGH, 20 << 20);
        if lanes.lanes[&B].reads.is_empty() {
            push_read(&mut lanes, B, 2 << 20);
        }

        // Only B fits alongside high. Worker two may also wait for A.
        if let Some(small) = lanes.start() {
            assert_eq!(small.lane, B);
            lanes.finish(&small, Ok(()));
            // Worker two retries before worker one releases staging.
            assert!(lanes.start().is_none());
        }
        lanes.finish(&high, Ok(()));
        let next = lanes.start().expect("pending work after a full drain");
        if next.lane == A {
            lanes.finish(&next, Ok(()));
            return;
        }
        assert_eq!(next.lane, HIGH);
        high = next;
    }
    panic!("the 18 MiB normal read never started despite repeated full drains");
}

#[test]
fn removing_one_blocked_front_preserves_the_other_fronts_turn() {
    let (first, second, small, high) = (1, 2, 3, 4);
    let mut lanes = test_lanes(10 << 20);
    for id in [first, second, small] {
        lanes.lanes.insert(id, Lane::new(0, 8));
    }
    lanes.lanes.insert(high, Lane::new(1, 8));
    push_read(&mut lanes, small, 6 << 20);
    let hold = lanes.start().unwrap();
    push_read(&mut lanes, first, 8 << 20);
    push_read(&mut lanes, second, 8 << 20);
    push_read(&mut lanes, second, 8 << 20);

    // Both zero-clock fronts precede small. Only actual starts age them.
    for _ in 0..MAX_HOL_BYPASS {
        for _ in 0..=MAX_HOL_BYPASS {
            assert!(lanes.start().is_none());
        }
        push_read(&mut lanes, small, 4 << 20);
        let job = lanes.start().expect("failed probes spent the bypass budget");
        assert_eq!(job.lane, small);
        lanes.finish(&job, Ok(()));
    }

    lanes.lanes.remove(&first).unwrap();
    push_read(&mut lanes, high, 1 << 20);
    assert!(lanes.clock[lanes.lanes[&high].class] < lanes.clock[lanes.lanes[&second].class]);
    assert!(
        lanes.start().is_none(),
        "second must keep its turn while staging drains"
    );
    lanes.finish(&hold, Ok(()));
    let aged = lanes.start().unwrap();
    assert_eq!(aged.lane, second);
    lanes.finish(&aged, Ok(()));

    // Both fit again. The next front must inherit no priority boost.
    for expected in [high, second] {
        let job = lanes.start().unwrap();
        assert_eq!(job.lane, expected);
        lanes.finish(&job, Ok(()));
    }
}

#[test]
fn growing_staging_wakes_a_blocked_read_before_completion() {
    check_staging_wake(false);
}

#[test]
fn closing_a_blocked_winner_wakes_other_lanes_before_close_returns() {
    check_staging_wake(true);
}

fn check_staging_wake(close: bool) {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    const LIMIT: Duration = Duration::from_secs(2);
    let mut lanes = test_lanes(16 << 20);
    lanes.lanes.insert(1, Lane::new(0, 8));
    if close {
        // Tie the lane clocks after the hold so the earlier 12 MiB read wins.
        lanes.lanes.insert(2, Lane::new(0, 8));
        push_read(&mut lanes, 2, 10 << 20);
        let warmup = lanes.start().unwrap();
        lanes.finish(&warmup, Ok(()));
    }
    push_read(&mut lanes, 1, 10 << 20);
    let hold = lanes.start().unwrap();
    push_read(&mut lanes, 1, 12 << 20);
    if close {
        for _ in 0..=MAX_HOL_BYPASS {
            push_read(&mut lanes, 2, 1 << 20);
        }
        for _ in 0..MAX_HOL_BYPASS {
            let small = lanes.start().unwrap();
            assert_eq!(small.lane, 2);
            lanes.finish(&small, Ok(()));
        }
        assert_eq!(lanes.lanes[&1].bypasses, MAX_HOL_BYPASS);
    }
    assert_eq!(lanes.staged, 10 << 20);
    let scheduler = Scheduler {
        lanes: Mutex::new(lanes),
        work: Condvar::new(),
        finished: Condvar::new(),
    };
    std::thread::scope(|scope| {
        let (ready, waiting) = mpsc::channel();
        let s = &scheduler;
        let worker = scope.spawn(move || {
            let mut lanes = s.lock();
            assert!(lanes.start().is_none());
            // The mutator cannot acquire lanes until wait atomically unlocks it.
            ready.send(()).unwrap();
            let deadline = Instant::now() + LIMIT;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let (guard, timeout) = s.work.wait_timeout(lanes, left).unwrap();
                lanes = guard;
                if timeout.timed_out() || Instant::now() >= deadline {
                    return None;
                }
                if let Some(job) = lanes.start() {
                    lanes.finish(&job, Ok(()));
                    return Some((job.lane, job.staging));
                }
            }
        });
        waiting.recv_timeout(LIMIT).unwrap();
        let closer = if close {
            Some(scope.spawn(move || s.close_lane(1)))
        } else {
            s.set_staging(22 << 20);
            None
        };

        // Even on timeout or worker panic, let close finish before asserting.
        let progress = worker.join();
        let mut lanes = s.lock();
        let closing = lanes.lanes.get(&1).is_some_and(|lane| {
            lane.unsubmitted.lock().unwrap().closed
                && lane.reads.is_empty()
                && lane.running.contains_key(&hold.seq)
        });
        lanes.finish(&hold, Ok(()));
        drop(lanes);
        s.finished.notify_all();
        if let Some(closer) = closer {
            closer.join().unwrap();
            assert!(closing);
            assert!(!s.lock().lanes.contains_key(&1));
        }
        let expected = if close { (2, 1 << 20) } else { (1, 12 << 20) };
        assert_eq!(progress.unwrap(), Some(expected), "no progress before hold finished");
    });
}

#[test]
fn cold_bcpack_file_requests_match_gdk_and_reject_bad_lane_ends() {
    use std::io::Write;

    // Start with an unopened store and fresh process-wide BCPack tables.
    const CHILD: &str = "LARP_TEST_DSTORAGE_COLD_BCPACK";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    // Synthetic GDK vectors from @wish131400 (larpcity/larp#1855) via @SergeAx
    // (skuza-oss/vodka#470, GPL-3.0-or-later). See larp-formats/src/bcpack/tests.rs.
    const BC1: [u8; 72] = [
        0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x03, 0x03, 0x03, 0x03, 0x03, 0x03, 0x03,
        0x03, 0x01, 0x01, 0x20, 0x40, 0x20, 0x20, 0x40, 0x20, 0x01, 0x01, 0x04, 0x10, 0x04, 0x04,
        0x10, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x02, 0x05, 0x11, 0x05,
        0x05, 0x11, 0x05, 0x10, 0x10, 0x10, 0x10, 0x03, 0x03, 0x03, 0x03, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x02, 0x02, 0x02, 0x02,
    ];
    const BC4: [u8; 72] = [
        0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x03, 0x03, 0x03, 0x03, 0x03, 0x03, 0x03,
        0x03, 0x01, 0x01, 0x01, 0x01, 0x40, 0x40, 0x40, 0x40, 0x01, 0x01, 0x01, 0x01, 0x10, 0x10,
        0x10, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x02, 0x02, 0x02, 0x11,
        0x11, 0x11, 0x11, 0x10, 0x10, 0x10, 0x10, 0x03, 0x03, 0x03, 0x03, 0x40, 0x40, 0x40, 0x40,
        0x10, 0x10, 0x10, 0x10, 0x00, 0x00, 0x00, 0x00, 0x11, 0x11, 0x11, 0x11,
    ];

    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let removed = std::fs::remove_file(&self.0);
            if !std::thread::panicking() {
                removed.unwrap();
            }
        }
    }

    let run = |case: &str, bc: u64, packed: &[u8]| {
        let path = std::env::temp_dir().join(format!("larp-bcpack-{}-{case}.bin", std::process::id()));
        let mut writer = std::fs::File::create_new(&path).unwrap();
        let fixture = Fixture(path);
        let written = writer.write_all(packed);
        drop(writer);
        written.unwrap();

        let handle = std::fs::File::open(&fixture.0).unwrap();
        let id = store::FileId::of(&fixture.0.to_string_lossy(), &handle).unwrap();
        let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), File::new(handle, Some(id)));
        let mut out = [0xa5u8; 8];
        let request = QueuedRequest::new(Request {
            source: file.cast_const(),
            destination: out.as_mut_ptr().cast(),
            destination_size: out.len() as u32,
            ..test_req(packed.len() as u32, bc << 1)
        });
        release::<File>(file.cast()); // The queue owns the remaining reference.
        let result = execute(&request, Some(&Destination::Title));
        drop(request);
        (result, out)
    };

    let (result, out) = run("bc4", 4, &BC4);
    assert!(matches!(result, Ok(Served::Decoded)));
    assert_eq!(out, [0x80, 0x80, 0x49, 0x92, 0x24, 0x49, 0x92, 0x24]);
    let (result, out) = run("bc1", 1, &BC1);
    assert!(matches!(result, Ok(Served::Decoded)));
    assert_eq!(out, [0, 0, 0, 0, 0xaa, 0xaa, 0xaa, 0xaa]);

    // Request exactly the bytes on disk so truncation reaches the decoder.
    let mut damaged = BC4;
    *damaged.last_mut().unwrap() ^= 1;
    for (case, bytes) in [("truncated", &BC4[..BC4.len() - 1]), ("damaged", &damaged[..])] {
        let (result, out) = run(case, 4, bytes);
        assert_eq!(result.map(drop), Err(INVALID_DATA), "{case}");
        assert_eq!(out, [0xa5; 8], "{case}");
    }
}

#[test]
fn archive_readers_are_reused_per_worker_and_released_with_the_file() {
    use std::os::windows::io::AsRawHandle;
    let path =
        std::env::temp_dir().join(format!("larp-dstorage-pool-{}.bin", std::process::id()));
    std::fs::write(&path, b"hello").unwrap();
    let file = File::new(std::fs::File::open(&path).unwrap(), None);
    std::thread::scope(|scope| {
        let worker = |slot| {
            READER_SLOT.set((slot, 2));
            let reader = file.reader();
            assert!(std::ptr::eq(reader, file.reader()));
            assert_ne!(reader.as_raw_handle(), file.file.as_raw_handle());
            reader.as_raw_handle() as usize
        };
        let first = scope.spawn(move || worker(0));
        let second = scope.spawn(move || worker(1));
        assert_ne!(first.join().unwrap(), second.join().unwrap());
    });
    drop(file);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn plain_file_reads_use_the_mip_hold_directly_and_clear_the_tail() {
    use larp_gpu::mips;

    let path = std::env::temp_dir().join(format!("larp-dstorage-mip-{}.bin", std::process::id()));
    std::fs::write(&path, b"hello").unwrap();
    let mut state = File::new(std::fs::File::open(&path).unwrap(), None);
    // Simulate a short read after a successful range check.
    state.length = Some(8);
    let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
    for (offset, size, expected) in [
        (2, 3, Ok(())),
        (0, 8, Err(END_OF_FILE)),
        (u64::MAX, 3, Err(END_OF_FILE)),
        (u64::MAX, 0, Ok(())),
    ] {
        // A detached read has a real pooled buffer and hold but drops
        // the bytes at landing without creating a GPU texture.
        let at = mips::read_into(mips::HANDLE, 0, 8);
        let into = mips::destination(at as usize, 8);
        assert!(matches!(into, Destination::Buffer(_)));
        // SAFETY: our hold covers all eight bytes, with no other writer.
        unsafe { at.write_bytes(0xa5, 8) };
        let request = Request {
            destination: at.cast(),
            destination_size: 8,
            source: file.cast_const(),
            offset,
            ..test_req(size, 0)
        };
        Scratch::read(8).unwrap().fill(0xcc);
        inflate_cache::tests::NOTIFIED.set(None);
        let result = execute(&request, Some(&into));
        assert_eq!(result.map(drop), expected);
        assert_eq!(inflate_cache::tests::NOTIFIED.take(), None);
        assert_eq!(&*Scratch::read(8).unwrap(), &[0xcc; 8]);
        // SAFETY: execution is complete and the hold remains live.
        let out = unsafe { std::slice::from_raw_parts(at, 8) };
        match size {
            0 => assert_eq!(out, &[0; 8]),
            3 if offset == 2 => assert_eq!(out, b"llo\0\0\0\0\0"),
            3 => assert_eq!(out, &[0xa5; 8]),
            8 => assert_eq!(out, b"hello\xa5\xa5\xa5"),
            _ => unreachable!(),
        }
        mips::landed(into, expected.is_ok());
    }
    release::<File>(file.cast());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_short_file_read_cannot_publish_an_earlier_requests_bytes() {
    let path = std::env::temp_dir().join(format!("larp-dstorage-short-{}.bin", std::process::id()));
    std::fs::write(&path, b"hello").unwrap();
    let mut state = File::new(std::fs::File::open(&path).unwrap(), None);
    // Simulate an unexpected short read after the original range check.
    state.length = Some(8);
    let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
    let mut out = [0xa5u8; 8];
    let request = Request {
        destination: out.as_mut_ptr().cast(),
        source: file.cast_const(),
        ..test_req(8, 0)
    };
    Scratch::read(8).unwrap().fill(0xcc);
    inflate_cache::tests::NOTIFIED.set(None);
    assert!(matches!(execute(&request, Some(&Destination::Title)), Err(END_OF_FILE)));
    assert_eq!(inflate_cache::tests::NOTIFIED.take(), None);
    assert_eq!(out, [0xa5; 8]);
    let short = Request { source_size: 3, offset: 2, ..request };
    assert!(matches!(execute(&short, Some(&Destination::Title)), Ok(Served::Plain)));
    assert_eq!(inflate_cache::tests::NOTIFIED.take(), Some((out.as_ptr() as usize, 3)));
    assert_eq!(&out, b"llo\xa5\xa5\xa5\xa5\xa5");
    release::<File>(file.cast());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn archive_pressure_reclaims_once_and_resumes_at_the_unread_suffix() {
    let released = std::cell::Cell::new(false);
    let mut out = [0; 4];
    let mut calls = 0;
    let mut waits = Vec::new();
    let result = read_exact_with(&mut out, 17, |buf, at| {
        calls += 1;
        match calls {
            1 => {
                assert_eq!(at, 17);
                buf[..2].copy_from_slice(b"ab");
                Ok(2)
            }
            2 => Err(std::io::Error::from_raw_os_error(1450)),
            3 => {
                assert!(released.get());
                assert_eq!(at, 19);
                buf.copy_from_slice(b"cd");
                Ok(2)
            }
            _ => unreachable!(),
        }
    }, || released.set(true), |d| waits.push(d));
    assert_eq!(result, Ok(()));
    assert_eq!(&out, b"abcd");
    assert!(waits.is_empty());
}

#[test]
fn archive_pressure_is_bounded_and_other_errors_pass_through() {
    let pressure = 0x8007_05aau32 as i32;
    let denied = 0x8007_0005u32 as i32;
    for (first, last, expected, done, reclaims, expected_waits) in [
        (5, Ok(0), denied, 2, 0, 0),
        (1450, Err(1450), pressure, 3, 1, RETRY_WAITS_MS.len()),
        (1450, Err(5), denied, 3, 1, 0),
        (1450, Ok(0), END_OF_FILE, 3, 1, 0),
    ] {
        let mut out = [0; 4];
        let mut steps = [Ok(2), Err(first), Ok(1)].into_iter();
        let mut releases = 0;
        let mut waits = Vec::new();
        let result = read_exact_with(
            &mut out,
            17,
            |buf, at| {
                assert_eq!(at + buf.len() as u64, 21);
                match steps.next().unwrap_or(last) {
                    Ok(n) => {
                        buf[..n].fill(1);
                        Ok(n)
                    }
                    Err(code) => Err(std::io::Error::from_raw_os_error(code)),
                }
            },
            || releases += 1,
            |d| waits.push(d),
        );
        assert_eq!(result, Err((done, expected)));
        assert_eq!(releases, reclaims);
        assert_eq!(waits.len(), expected_waits);
        if expected_waits > 0 {
            let expected_schedule: Vec<_> = RETRY_WAITS_MS.into_iter().map(Duration::from_millis).collect();
            assert_eq!(waits, expected_schedule);
        }
        assert_eq!(out, if done == 2 { [1, 1, 0, 0] } else { [1, 1, 1, 0] });
    }
}

#[test]
fn transient_resource_errors_back_off_and_recover() {
    for code in [8, 14, 1450, 1451, 1452, 1453, 1455] {
        assert!(is_transient_resource_error(&std::io::Error::from_raw_os_error(code)));
    }
    for code in [2, 5, 38, 1454] {
        assert!(!is_transient_resource_error(&std::io::Error::from_raw_os_error(code)));
    }
    assert!(RETRY_WAITS_MS.iter().sum::<u64>() < 2000);

    let mut out = [0; 4];
    let mut calls = 0;
    let mut releases = 0;
    let mut waits = Vec::new();
    let result = read_exact_with(
        &mut out,
        100,
        |buf, at| {
            calls += 1;
            match calls {
                1 => Err(std::io::Error::from_raw_os_error(1455)),
                2 => Err(std::io::Error::from_raw_os_error(8)),
                3 => Err(std::io::Error::from_raw_os_error(14)),
                4 => {
                    assert_eq!(at, 100);
                    buf.copy_from_slice(b"wxyz");
                    Ok(4)
                }
                _ => unreachable!(),
            }
        },
        || releases += 1,
        |d| waits.push(d),
    );
    assert_eq!(result, Ok(()));
    assert_eq!(&out, b"wxyz");
    assert_eq!(releases, 1);
    assert_eq!(waits, [Duration::from_millis(2), Duration::from_millis(5)]);
}

#[test]
fn short_reread_counts_only_the_prefix_and_preserves_the_decode_error() {
    let path = std::env::temp_dir().join(format!("larp-dstorage-retry-{}.rpf", std::process::id()));
    std::fs::write(&path, b"hello").unwrap();
    let handle = std::fs::File::open(&path).unwrap();
    let mut bytes = [0xa5; 4];
    assert_eq!(read_exact_at(&handle, &mut bytes, 2), Err((3, END_OF_FILE)));
    assert_eq!(&bytes, b"llo\xa5");
    let name = r"X:\private/folder\TEST.RPF";
    assert_eq!(basename(name), "TEST.RPF");
    let id = store::FileId::of(name, &handle).unwrap();
    assert_eq!(id.basename(), Some("test.rpf"));
    let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), File::new(handle, Some(id)));
    let request = Request {
        source: file.cast_const(),
        offset: 2,
        destination_size: 65536,
        ..test_req(4, ZLIB)
    };
    let mut out = vec![0xa5; 65536];
    assert_eq!(unpack(&request, 0, None, b"bad!", &mut out), Err(INVALID_DATA));
    assert!(out.iter().all(|&b| b == 0xa5));
    release::<File>(file.cast());
    std::fs::remove_file(path).unwrap();
}

/// A file read whose range runs past the file's end fails with
/// `END_OF_FILE` before the request's size is allocated.
#[test]
fn a_past_eof_file_read_fails_without_allocating_source_size() {
    let path = std::env::temp_dir().join(format!("larp-dstorage-eof-{}.bin", std::process::id()));
    std::fs::write(&path, b"hello").unwrap();
    let state = File::new(std::fs::File::open(&path).unwrap(), None);
    let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
    let mut out = [0xa5u8; 4];
    let request = Request {
        destination: out.as_mut_ptr().cast(),
        source: file.cast_const(),
        offset: 2,
        ..test_req(u32::MAX, 0)
    };
    assert!(matches!(read_file_bytes(&request), Err(END_OF_FILE)));
    assert!(matches!(read_source(&request), Err(END_OF_FILE)));
    let overflow = Request {
        offset: u64::MAX,
        source_size: 4,
        destination_size: 4,
        ..request
    };
    assert!(matches!(execute(&overflow, Some(&Destination::Title)), Err(END_OF_FILE)));
    assert_eq!(out, [0xa5; 4]);
    let empty = Request { source_size: 0, ..overflow };
    assert!(read_file_bytes(&empty).unwrap().is_empty());
    // A range that fits is still read, and its bytes still come back.
    let in_range = Request { offset: 1, ..overflow };
    assert!(matches!(execute(&in_range, Some(&Destination::Title)), Ok(Served::Plain)));
    assert_eq!(&out, b"ello");
    release::<File>(file.cast());
    std::fs::remove_file(&path).unwrap();
}
