use super::*;

#[test]
fn texture_reader_sizing_and_routing() {
    assert_eq!(texture_threads(12, None), 2);
    // <=16 logical threads keep two readers (`mips::pool_workers`).
    assert_eq!(texture_threads(16, None), 2);
    assert_eq!(texture_threads(18, None), 3);
    assert_eq!(texture_threads(12, Some(" 1 ")), 1);
    assert_eq!(texture_threads(12, Some("8")), 8);
    for invalid in ["0", "9", "bogus"] {
        assert_eq!(texture_threads(12, Some(invalid)), 2);
    }
    assert_eq!(shard_index(u64::MAX, 0), 0);
    assert_eq!(shard_index(u64::MAX, 8), 1);
    for count in 1..=8 {
        for page in [0, 0x1000, 0x1000_0000, 1 << 48, u64::MAX & !0xfff] {
            let index = shard_index(page, count);
            assert!(index < count);
            assert_eq!(shard_index(page + 0xfff, count), index);
        }
    }
}

#[test]
fn texture_shards_spread_aligned_addresses_across_available_readers() {
    for expected in [
        &[10, 6][..],
        &[6, 5, 5],
        &[6, 2, 4, 4],
        &[0, 1, 2, 2, 6, 1, 2, 2],
    ] {
        let mut hits = vec![0; expected.len()];
        for i in 0..16 {
            hits[shard_index(0x1000_0000 + i * 0x1_0000, expected.len())] += 1;
        }
        assert_eq!(hits, expected);
    }
}

#[test]
fn texture_shards_read_in_address_order_even_with_collisions() {
    let key = [3, 0, 0, 0, 64, 0, 64, 0x10001, 28, 1, 0, 1, 0, 0];
    let shape = Arc::new(make_shape(&key, 0, true).unwrap());
    let hosted = Hosted::for_compaction_test(0);
    let shards = [Arc::new(Shard::default()), Arc::new(Shard::default())];
    let (a, b, c) = (0x1000_0000, 0x1001_0000, 0x1006_0000);
    let events = [a, b, c, a, b, a]
        .map(|address| Late::new(hosted.clone(), shape.clone(), address, ReadBy::Either));
    let mut queue = Queue::default();
    for late in &events {
        queue.enqueue(late.clone(), 0, &shards);
    }
    assert_eq!(queue.uploads.len(), events.len());
    for (pending, event) in queue.uploads.iter().zip(&events) {
        assert!(Arc::ptr_eq(&pending.late, event));
    }
    // Drain the second shard first. Same-address events and collisions
    // both retain their original order, independently of the first.
    for (index, expected) in [(1, &[0, 2, 3, 5][..]), (0, &[1, 4][..])] {
        assert_eq!(lock(&shards[index].waiting).len(), expected.len());
        for &i in expected {
            assert!(Arc::ptr_eq(&shards[index].pop(), &events[i]));
        }
    }
}

#[test]
fn texture_queue_keeps_drain_fallback_for_empty_and_partial_pools() {
    let key = [3, 0, 0, 0, 64, 0, 64, 0x10001, 28, 1, 0, 1, 0, 0];
    let shape = Arc::new(make_shape(&key, 0, true).unwrap());
    for count in [0, 3] {
        let shards: Vec<_> = (0..count).map(|_| Arc::new(Shard::default())).collect();
        let mut queue = Queue::default();
        let hosted = Hosted::for_compaction_test(0);
        for i in 0..16 {
            let address = 0x1000_0000 + i * 0x1_0000;
            let late = Late::new(hosted.clone(), shape.clone(), address, ReadBy::Either);
            queue.enqueue(late, 0, &shards);
        }
        assert_eq!(hosted.queued.load(Relaxed), 16);
        assert_eq!(queue.uploads.len(), 16);
        for pending in queue.uploads {
            let late = pending.late;
            if count != 0 {
                let shard = &shards[shard_index(late.address, count)];
                assert!(!lock(&shard.waiting).is_empty());
                assert!(Arc::ptr_eq(&shard.pop(), &late));
            }
            late.read_with(true, || Bytes::Read(None, 0));
            assert!(matches!(*late.state(), Bytes::Read(..)));
        }
        assert!(shards.iter().all(|s| lock(&s.waiting).is_empty()));
    }
}

#[test]
fn texture_worker_panic_hands_back_to_drain_and_cancelled_read_is_discarded() {
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;

    const LIMIT: Duration = Duration::from_secs(5);
    let key = [3, 0, 0, 0, 64, 0, 64, 0x10001, 28, 1, 0, 1, 0, 0];
    let shape = Arc::new(make_shape(&key, 0, true).unwrap());
    for cancel in [false, true] {
        let hosted = Hosted::for_compaction_test(0);
        let late = Late::new(hosted, shape.clone(), 0x1000, ReadBy::Either);
        let event = late.clone();
        let (started, reading) = sync_channel(1);
        let (resume, go) = sync_channel(1);
        let (done, finished) = sync_channel(1);
        let worker = std::thread::spawn(move || {
            event.read_with(false, || {
                started.send(()).unwrap();
                go.recv_timeout(LIMIT).unwrap();
                if !cancel {
                    panic!("simulated reader failure");
                }
                Bytes::Read(None, 0)
            });
            done.send(()).unwrap();
        });
        reading.recv_timeout(LIMIT).unwrap();
        assert!(matches!(*late.state(), Bytes::Reading));
        if cancel {
            *late.state() = Bytes::Cancelled;
        }
        resume.send(()).unwrap();
        if !cancel {
            let (state, _) = late
                .settled
                .wait_timeout_while(late.state(), LIMIT, |s| matches!(s, Bytes::Reading))
                .unwrap();
            assert!(matches!(*state, Bytes::Waiting));
            drop(state);
            late.read_with(true, || Bytes::Read(None, 0));
        }
        finished.recv_timeout(LIMIT).unwrap();
        worker.join().unwrap();
        assert!(matches!(
            (cancel, &*late.state()),
            (true, Bytes::Dropped) | (false, Bytes::Read(..))
        ));
    }
}

#[test]
fn ours_blocks_same_address_placed_until_the_drain_publishes() {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    const LIMIT: Duration = Duration::from_secs(5);
    let key = [3, 0, 0, 0, 64, 0, 64, 0x70001, 28, 1, 0, 1, 0, 0];
    let hosted = Hosted::for_compaction_test(0);
    let event = |level, read_by| {
        Late::new(hosted.clone(), Arc::new(make_shape(&key, level, true).unwrap()), 0x1000, read_by)
    };
    let mut queue = Queue::default();
    let shards = [Arc::new(Shard::default())];
    queue.enqueue(event(2, ReadBy::DrainOnly), 0, &shards); // ours
    queue.enqueue(event(1, ReadBy::Either), 0, &shards); // placed
    let ours = &queue.uploads[0].late;
    let placed = &queue.uploads[1].late;
    assert_eq!(lock(&shards[0].waiting).len(), 2);

    let (arrived, started) = mpsc::sync_channel(0);
    let (published, result) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        for i in 0..2 {
            let late = shards[0].pop();
            if i == 0 {
                arrived.send(()).unwrap();
            }
            late.read_with(false, || {
                published.send(late.hosted.read_for_copy(late.address, &late.shape, 0)).unwrap();
                Bytes::Read(None, 0)
            });
        }
    });
    started.recv_timeout(LIMIT).unwrap();
    assert_eq!(result.recv_timeout(Duration::from_millis(50)), Err(RecvTimeoutError::Timeout));
    assert!(matches!(*ours.state(), Bytes::Waiting));
    ours.read_with(true, || {
        assert!(matches!(*placed.state(), Bytes::Waiting));
        assert_eq!(hosted.read_for_copy(ours.address, &ours.shape, 0), NEVER_READ);
        Bytes::Read(None, 0)
    });
    assert_eq!(result.recv_timeout(LIMIT).unwrap(), 2);
    worker.join().unwrap();
    assert_eq!(hosted.present.load(Relaxed), 1);
}

#[test]
fn drain_and_shard_publish_same_address_reads_in_fifo_order() {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    const LIMIT: Duration = Duration::from_secs(5);
    let key = [3, 0, 0, 0, 64, 0, 64, 0x70001, 28, 1, 0, 1, 0, 0];
    for deferred in [false, true] {
        let hosted = Hosted::for_compaction_test(0);
        let event = |level| {
            Late::new(hosted.clone(), Arc::new(make_shape(&key, level, true).unwrap()), 0x1000, ReadBy::Either)
        };
        let (first, second) = (event(2), event(1));
        let shard = Shard::default();
        shard.push(first.clone());
        shard.push(second.clone());
        let (go, ready) = mpsc::channel();
        let (arrived, started) = mpsc::sync_channel(0);
        let (published, result) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let older = shard.pop();
            if deferred {
                older.read_with(false, || {
                    arrived.send(()).unwrap();
                    Bytes::Waiting
                });
            } else {
                ready.recv_timeout(LIMIT).unwrap();
                arrived.send(()).unwrap();
                read_late(&older, false);
            }
            let newer = shard.pop();
            let mut before = None;
            newer.read_with(false, || {
                before = Some(newer.hosted.read_for_copy(newer.address, &newer.shape, 0));
                Bytes::Read(None, 0)
            });
            published.send(before).unwrap();
        });
        // Either the drain claimed the read first, or the worker had
        // to hand it back because the upload bound was reached.
        if deferred {
            started.recv_timeout(LIMIT).unwrap();
        }
        first.read_with(true, || {
            if !deferred {
                go.send(()).unwrap();
                started.recv_timeout(LIMIT).unwrap();
            }
            assert_eq!(result.recv_timeout(Duration::from_millis(50)), Err(RecvTimeoutError::Timeout));
            assert!(matches!(*first.state(), Bytes::Reading));
            assert_eq!(hosted.read_for_copy(first.address, &first.shape, 0), NEVER_READ);
            Bytes::Read(None, 0)
        });
        assert_eq!(result.recv_timeout(LIMIT).unwrap(), Some(2));
        assert!(matches!(*first.state(), Bytes::Read(..)));
        assert!(matches!(*second.state(), Bytes::Read(..)));
        assert_eq!(hosted.present.load(Relaxed), 1);
        worker.join().unwrap();
    }
}

#[test]
fn sent_advances_only_through_a_matching_texture_and_releases_each_predecessor() {
    let mut registry = Registry::default();
    let handle = crate::mips::HANDLE | (1 << 24) | 17;
    // One linear RGBA8 level, no host resource or device required.
    let key = [3, 0, 0, 0, 64, 0, 64, 0x10001, 28, 1, 0, 1, 0, 0];
    let shape = Arc::new(make_shape(&key, 0, true).unwrap());
    let make = || Arc::new(Hosted::described(Default::default(), key, MIP_HANDLE));
    let entry = |hosted: &Arc<Hosted>, serial| {
        hosted.enter();
        Entry {
            key, first: 0, serial, kind: LEVELS, shape: shape.clone(), hosted: hosted.clone(),
            hash: None, frame: 0,
            #[cfg(feature = "diagnostics")]
            chain: Default::default(),
        }
    };
    let (old, passed, shown, later) = (make(), make(), make(), make());
    registry.entries.insert(handle, entry(&old, 1));
    registry.waiting.insert(handle, vec![entry(&passed, 2), entry(&shown, 3), entry(&later, 4)]);
    assert!(!handle_sent_in(&mut registry, handle, &make()));
    assert_eq!(registry.entries[&handle].serial, 1);
    assert_eq!(registry.waiting[&handle].len(), 3);
    assert!(handle_sent_in(&mut registry, handle, &shown));
    assert_eq!(registry.entries[&handle].serial, 3);
    assert_eq!(registry.waiting[&handle].len(), 1);
    assert!(old.left.load(Relaxed) && passed.left.load(Relaxed));
    assert!(!shown.left.load(Relaxed) && !later.left.load(Relaxed));
    assert!(!handle_sent_in(&mut registry, handle, &passed));
    assert!(handle_sent_in(&mut registry, handle, &later));
    assert_eq!(registry.entries[&handle].serial, 4);
    assert!(registry.waiting.is_empty());
    assert!(shown.left.load(Relaxed));
    assert!(!later.left.load(Relaxed));
    registry.remove_entry(handle);
    assert!(later.left.load(Relaxed));
}

#[test]
fn unchanged_view_stays_coarse_until_the_matching_fine_texture_drains() {
    let mut registry = Registry::default();
    let handle = crate::mips::HANDLE | (1 << 24) | 18;
    // Seven linear RGBA8 levels. The same 2D view requests levels 1..7 throughout.
    let key = [3, 0, 0, 0, 64, 0, 64, 0x70001, 28, 1, 0, 1, 0, 0];
    let mut desc = [0; 16];
    desc[0] = 28;
    desc[1] = 4;
    desc[4] = 1;
    desc[5] = 6;
    desc[10] = handle as u32;
    desc[11] = (handle >> 32) as u32;
    let view = View::Placed(false, key, desc);
    let entry = |first, serial| {
        let shape = Arc::new(make_shape(&key, first, true).unwrap());
        let hosted = Arc::new(Hosted::described(Default::default(), shape.desc, MIP_HANDLE));
        hosted.enter();
        Entry {
            key, first, serial, kind: LEVELS, shape, hosted, hash: None, frame: 0,
            #[cfg(feature = "diagnostics")]
            chain: Default::default(),
        }
    };
    let visible = |r: &Registry, expected: &Arc<Hosted>, first: u32, count: u32| {
        let found = find(r, &view);
        let (texture, words) = found.texture.unwrap();
        assert!(Arc::ptr_eq(&texture, expected));
        // Both host textures start at mip zero, but at different title levels.
        let base = r.entries[&handle].shape.base;
        assert_eq!((base + crate::resource::first_mip(&words), words[5]), (first, count));
        assert_eq!(found.clamped, first != desc[4]);
    };

    let old = entry(3, 1);
    let coarse = old.hosted.clone();
    coarse.set_sent(1);
    registry.entries.insert(handle, old);
    visible(&registry, &coarse, 3, 4);

    // Seed handle_shows' waiting state without touching the shared registry or watchers.
    let pending = entry(1, 2);
    let fine = pending.hosted.clone();
    registry.waiting.insert(handle, vec![pending]);
    visible(&registry, &coarse, 3, 4);

    let unrelated = Arc::new(Hosted::described(Default::default(), fine.title, MIP_HANDLE));
    unrelated.set_sent(2);
    assert!(!handle_sent_in(&mut registry, handle, &unrelated));
    visible(&registry, &coarse, 3, 4);

    fine.set_sent(3);
    visible(&registry, &coarse, 3, 4);
    assert!(handle_sent_in(&mut registry, handle, &fine));
    visible(&registry, &fine, 1, 6);
    registry.remove_entry(handle);
}

#[test]
fn showed_same_with_matching_key_returns_unchanged_without_rotating_or_remaking() {
    let address = crate::mips::HANDLE | (1 << 24) | 0x4b4;
    let slots = [0u64; 8];
    let slot = slots.as_ptr() as u64;
    let other = slot + 32;
    let key = [3, 0, 0, 0, 64, 0, 64, 0x70001, 28, 1, 0, 1, 0, 0];
    let mut desc = [0; 16];
    desc[..6].copy_from_slice(&[28, 4, 5768, 0, 0, 7]);
    desc[10] = address as u32;
    desc[11] = (address >> 32) as u32;
    let view = View::Placed(false, key, desc);
    let insert = |r: &mut Registry| {
        let shape = Arc::new(make_shape(&key, 0, true).unwrap());
        let hosted = Arc::new(Hosted::described(Default::default(), shape.desc, MIP_HANDLE));
        hosted.enter();
        hosted.set_sent(1);
        assert!(r.entries.insert(address, Entry {
            key, first: 0, serial: 1, kind: LEVELS, shape, hosted, hash: None, frame: 0,
            #[cfg(feature = "diagnostics")]
            chain: Default::default(),
        }).is_none());
    };
    let record = 1 << 32 | 42;
    let drain = |same_key, force_level_refresh| {
        hold(slot, record, &view, HoldFor::Drain { same_key, force_level_refresh })
    };
    with_registry(|r| {
        insert(r);
        let found = find(r, &view);
        r.show(slot, &view, &found, None);
        r.show(other, &view, &found, None);
    });
    let order = || with_registry(|r| collect_slots_showing(&[address], &r.by_address));
    assert!(matches!(drain(true, false), Hold::Unchanged));
    assert_eq!(order(), [slot, other]);
    assert!(matches!(drain(true, true), Hold::Make(..)));
    assert_eq!(order(), [other, slot]);
    assert!(matches!(drain(false, false), Hold::Make(..)));

    // The same record and resource can resolve to different mip words.
    with_registry(|r| r.by_handle.get_mut(&slot).unwrap().resolved[4] = 2);
    assert!(matches!(drain(true, false), Hold::Make(..)));
    let hosted = with_registry(|r| r.entries[&address].hosted.clone());
    hosted.ready.store(false, Relaxed);
    assert!(matches!(drain(true, false), Hold::Make(..)));
    hosted.set_sent(1);
    held().insert(slot, Held {
        key: record, hosted, started: 0, frame: 0, due: false, nothing: false,
    });
    HOLDING.fetch_add(1, Relaxed);
    assert!(matches!(drain(true, false), Hold::Keep));
    held().get_mut(&slot).unwrap().due = true;
    assert!(matches!(drain(true, false), Hold::Make(..)));
    assert!(!held().contains_key(&slot));

    with_registry(|r| {
        let shown = r.by_handle.remove(&slot).unwrap();
        let (_, old) = r.by_address.get_mut(&address).unwrap().pop().unwrap();
        r.lingering.insert(slot, (shown, old));
    });
    assert!(matches!(drain(true, false), Hold::Make(..)));
    with_registry(|r| {
        r.remove_entry(address);
        insert(r);
    });
    assert!(matches!(drain(true, false), Hold::Make(..)));
    with_registry(|r| {
        r.forget_slot(slot);
        r.forget_slot(other);
        r.remove_entry(address);
    });
}

#[test]
fn rebind_updates_the_resource_and_view_without_losing_other_slots() {
    let mut registry = Registry::default();
    let make = || Arc::new(Hosted::described(Default::default(), [0; 14], MIP_HANDLE));
    let (first, second) = (make(), make());
    let show = |r: &mut Registry, slot, address, level, hosted: &Arc<Hosted>| {
        let mut desc = [0; 16];
        desc[10] = address;
        desc[4] = level;
        let view = View::Placed(false, [0; 14], desc);
        let found = Found { texture: Ok((hosted.clone(), [0; 10])), miss: None, clamped: false };
        let position = r.by_address.get(&u64::from(address)).and_then(|v| v.iter().position(|(h, _)| *h == slot));
        r.show(slot, &view, &found, position);
    };
    show(&mut registry, 1, 4096, 0, &first);
    show(&mut registry, 1, 4096, 1, &second);
    assert_eq!(registry.by_handle[&1].view[4], 1);
    assert_eq!(registry.by_address[&4096].len(), 1);
    assert!(Arc::ptr_eq(&registry.by_address[&4096][0].1, &second));
    assert_eq!(Arc::strong_count(&first), 1);
    show(&mut registry, 2, 4096, 0, &first);
    show(&mut registry, 1, 4096, 2, &first);
    assert_eq!(registry.by_handle[&1].view[4], 2);
    assert_eq!(collect_slots_showing(&[4096], &registry.by_address), [2, 1]);
    assert!(Arc::ptr_eq(&registry.by_address[&4096][1].1, &first));
    assert_eq!(Arc::strong_count(&second), 1);
    show(&mut registry, 1, 8192, 0, &first);
    assert_eq!(registry.by_address[&4096][0].0, 2);
    assert_eq!(registry.by_address[&8192][0].0, 1);
    registry.forget_slot(1);
    assert!(!registry.by_address.contains_key(&8192));
    assert_eq!(registry.by_handle.len(), 1);
}
