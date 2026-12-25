use super::*;

#[test]
fn queued_loads_are_not_disk_loads() {
    let loaded = AtomicU64::new(0);
    let disk = AtomicU64::new(0);
    BlobSource::Queued.accepted(&loaded, &disk);
    assert_eq!((loaded.load(Relaxed), disk.load(Relaxed)), (1, 0));
    BlobSource::Disk.accepted(&loaded, &disk);
    assert_eq!((loaded.load(Relaxed), disk.load(Relaxed)), (2, 1));
}

#[test]
fn rejected_queued_blob_retries_without_counting_a_load() {
    let name = "test-refused-queued-blob";
    let code = windows::core::HRESULT(0x8004_7a01u32 as i32);
    let before = (LOADED.load(Relaxed), DISK_LOADED.load(Relaxed));
    let attempts = RefCell::new(Vec::new());
    queued_shard(name).lock().unwrap().get_or_insert_with(HashMap::new).insert(name.into(), Arc::from([7u8]));
    let source = read(name);
    let result = pipeline(name, "compute", |attempt| {
        attempts.borrow_mut().push(attempt.cached.map(|bytes| bytes.to_vec()));
        Err(windows::core::Error::from(code))
    });
    queued_shard(name).lock().unwrap().as_mut().unwrap().remove(name);
    let refused = REFUSED.lock().unwrap().remove(&code.0);
    assert!(matches!(source, Found::Blob(_, BlobSource::Queued)));
    assert!(result.is_err());
    assert_eq!(refused, Some(1));
    assert_eq!(attempts.into_inner(), [Some(vec![7]), None]);
    assert_eq!((LOADED.load(Relaxed), DISK_LOADED.load(Relaxed)), before);
}

#[test]
fn cache_summary_reads_cumulative_counters_without_resetting() {
    let counts = Counts::new();
    counts.absent.store(2, Relaxed);
    counts.damaged.store(1, Relaxed);
    counts.written.store(3, Relaxed);
    counts.queue.store(1, Relaxed);
    counts.write_failed.store(1, Relaxed);
    counts.blob_failed.store(2, Relaxed);
    counts.no_room.store(1, Relaxed);
    let refused = Mutex::new(BTreeMap::from([(0x8007_0057_u32 as i32, 1), (0x887A_0021_u32 as i32, 2)]));

    let first = counts.cache_summary((1200, 3, 1), 3806, 4, &refused);
    let again = counts.cache_summary((1200, 3, 1), 3806, 4, &refused);
    assert_eq!(first, again);
    assert_eq!(
        first,
        CacheSummary {
            shader_hits: 1200,
            shader_misses: 3,
            shader_store_failures: 1,
            loaded_with_blob: 3806,
            made_without: 4,
            no_entry: 2,
            damaged: 1,
            refused: 3,
            written: 3,
            pending_writes: 1,
            write_failed: 1,
            no_blob_from_host: 2,
            not_kept_no_room: 1,
        }
    );
    assert_eq!(refused.lock().unwrap().len(), 2);

    counts.written.store(4, Relaxed);
    counts.queue.store(0, Relaxed);
    *refused.lock().unwrap().entry(0x887A_0020_u32 as i32).or_default() += 1;
    let after_second_batch = counts.cache_summary((1850, 5, 2), 6035, 6, &refused);
    assert_eq!(after_second_batch.loaded_with_blob, 6035);
    assert_eq!(after_second_batch.made_without, 6);
    assert_eq!(after_second_batch.shader_hits, 1850);
    assert_eq!(after_second_batch.shader_misses, 5);
    assert_eq!(after_second_batch.shader_store_failures, 2);
    assert_eq!(after_second_batch.refused, 4);
    assert_eq!(after_second_batch.written, 4);
    assert_eq!(after_second_batch.pending_writes, 0);
    assert_eq!(refused.lock().unwrap().len(), 3);
}

#[test]
fn stalled_driver_snapshot_is_bounded_and_never_waits_for_the_registry() {
    let calls = Mutex::new((0..6).map(|i| (i, "make", format!("key-{i}"), 0)).collect());
    let held = calls.lock().unwrap();
    assert_eq!(stall_snapshot(&calls), "pipeline calls unavailable");
    drop(held);
    let note = stall_snapshot(&calls);
    assert!(note.contains("key-3") && !note.contains("key-4") && note.ends_with("2 more"));
}

#[test]
fn only_graphics_and_mesh_record_warm_manifest_names() {
    let _ = take_last_name();
    for kind in ["graphics", "mesh", "compute"] {
        let (skipped, passed) = unless_on_disk(false, || pass_over_if_on_disk(kind, "name"));
        assert!(!skipped && !passed);
        assert_eq!(take_last_name().as_deref(), (kind != "compute").then_some("name"));
    }
}

#[test]
fn scan_uses_metadata_and_load_validates_payload() -> std::io::Result<()> {
    let root = std::env::temp_dir().join(format!("larp-blob-scan-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let name = "01000000000000000000000000000000";
    let key = parse_hex(name).unwrap();
    let path = path_of(&root, name);
    let other = "02000000000000000000000000000000";
    let other_key = parse_hex(other).unwrap();
    let other_path = path_of(&root, other);
    std::fs::create_dir(path.parent().unwrap())?;
    std::fs::create_dir(other_path.parent().unwrap())?;
    std::fs::write(&path, [0u8; HEADER + 1])?;
    std::fs::write(&other_path, [0u8; HEADER])?;
    let index = DiskIndex::scan(&root);
    assert!(index.contains(&key));
    assert!(!index.contains(&other_key));
    assert!(validated_payload(&std::fs::read(&path)?).is_none());

    index.remove(&key);
    write(&root, &index, name, b"repaired", true);
    assert!(index.contains(&key));
    let mut bytes = std::fs::read(&path)?;
    assert_eq!(validated_payload(&bytes), Some(b"repaired".as_slice()));
    bytes[HEADER] ^= 1;
    assert!(validated_payload(&bytes).is_none());

    std::fs::remove_file(&path)?;
    std::fs::remove_dir(path.parent().unwrap())?;
    write(&root, &index, name, b"recreated directory", false);
    assert_eq!(
        validated_payload(&std::fs::read(&path)?),
        Some(b"recreated directory".as_slice())
    );
    std::fs::remove_file(&path)?;
    std::fs::remove_file(&other_path)?;
    std::fs::remove_dir(path.parent().unwrap())?;
    std::fs::remove_dir(other_path.parent().unwrap())?;
    std::fs::remove_dir(root)
}

#[test]
fn flush_waits_for_writes_on_every_shard() -> std::io::Result<()> {
    let root = std::env::temp_dir().join(format!("larp-blob-writers-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    use_pipeline_cache(root.clone());
    let dir = entries().expect("pipeline cache has an entries directory");
    assert!(dir.starts_with(&root));

    let keys: Vec<_> = (0..32).map(|i| format!("{i:032x}")).collect();
    for name in &keys {
        queue(name, Arc::from(name.as_bytes()), false);
    }
    let last = &keys[0];
    queue(last, Arc::from(b"replacement".as_slice()), true);
    end();

    assert_eq!(COUNTS.queue.load(Acquire), 0);
    for name in &keys {
        let expected = if name == last {
            b"replacement".as_slice()
        } else {
            name.as_bytes()
        };
        assert!(on_disk(name));
        let key = parse_hex(name).unwrap();
        assert!(on_disk_bytes(&key));
        assert!(valid_payload(name));
        match read(name) {
            Found::Blob(bytes, _) => assert_eq!(&*bytes, expected),
            _ => panic!("expected cached blob for {name}"),
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// Whether `f`, run on a thread of its own, returns within `within`.
fn returns_within<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
    within: Duration,
) -> (std::sync::mpsc::Receiver<T>, bool) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(within) {
        Ok(v) => {
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = tx.send(v);
            (rx, true)
        }
        Err(_) => (rx, false),
    }
}

#[test]
fn producers_wait_for_room_and_go_on_when_writers_drain() {
    let gate = Arc::new(ByteGate::new());
    assert!(gate.acquire(60, 100, Duration::from_secs(5)));
    let waiting = Arc::clone(&gate);
    let (rx, returned) =
        returns_within(move || waiting.acquire(60, 100, Duration::from_secs(10)), Duration::from_millis(200));
    assert!(!returned, "a producer over the cap must wait for room");
    assert_eq!(gate.queued(), 60);
    gate.release(60);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true), "room made, the producer goes on");
    assert_eq!(gate.queued(), 60);
    gate.release(60);
    assert_eq!(gate.queued(), 0);
}

#[test]
fn a_blob_over_the_cap_goes_alone_and_a_wait_is_bounded() {
    let gate = ByteGate::new();
    // Larger than the cap, into an empty queue: never a deadlock.
    assert!(gate.acquire(500, 100, Duration::from_millis(50)));
    // Nothing else fits beside it; the wait ends and the blob is not kept.
    let began = Instant::now();
    assert!(!gate.acquire(1, 100, Duration::from_millis(50)));
    assert!(began.elapsed() < Duration::from_secs(5));
    assert_eq!(gate.queued(), 500, "a blob refused room is not counted");
    gate.release(500);
    assert!(gate.acquire(1, 100, Duration::from_millis(50)));
}

#[test]
fn only_pipeline_workers_wait_for_room() {
    // A title thread (any thread not marked) never waits.
    assert_eq!(room_patience(), Duration::ZERO);
    let gate = ByteGate::new();
    assert!(gate.acquire(90, 100, room_patience()));
    let began = Instant::now();
    assert!(!gate.acquire(20, 100, room_patience()));
    assert!(began.elapsed() < Duration::from_secs(1));
    // A pipeline worker does, up to its patience.
    let worker = std::thread::spawn(|| {
        waits_for_room();
        room_patience()
    });
    assert_eq!(worker.join().unwrap(), ROOM_PATIENCE);
    assert_eq!(room_patience(), Duration::ZERO, "marked on the worker's thread only");
}

#[test]
fn queue_cap_tightens_as_commit_headroom_drops() {
    assert_eq!(queue_cap(None), QUEUE_CAP);
    assert_eq!(queue_cap(Some(64 * GIB)), QUEUE_CAP);
    assert_eq!(queue_cap(Some(GIB)), GIB / 8);
    assert_eq!(queue_cap(Some(0)), QUEUE_FLOOR);
    let mut last = 0;
    for headroom in (0..=8 * GIB).step_by(64 * MIB as usize) {
        let cap = queue_cap(Some(headroom));
        assert!(cap >= last && (QUEUE_FLOOR..=QUEUE_CAP).contains(&cap));
        last = cap;
    }
}

#[test]
fn the_list_is_saved_ahead_of_a_backlog_of_entries_and_once() {
    let (tx, rx) = std::sync::mpsc::channel();
    for i in 0..1000 {
        tx.send(Job::Entry { name: format!("{i:032x}"), blob: Arc::from(b"x".as_slice()), replace: false })
            .unwrap();
    }
    let created = std::sync::atomic::AtomicBool::new(false);
    // `save_soon` after the backlog: the flag, and a token to wake an idle writer.
    created.store(true, Relaxed);
    tx.send(Job::Created).unwrap();
    drop(tx);
    let order = std::cell::RefCell::new(Vec::new());
    run_writer(rx, &created, |name, _, _| order.borrow_mut().push(name), || order.borrow_mut().push("save".into()));
    let order = order.into_inner();
    let saves: Vec<_> = order.iter().enumerate().filter(|(_, n)| *n == "save").map(|(i, _)| i).collect();
    assert_eq!(saves, [0], "saved once, before the entries queued ahead of it");
    assert_eq!(order.len(), 1001);
}

#[test]
fn writers_drain_producers_under_the_cap_and_stop_at_shutdown() {
    let gate = Arc::new(ByteGate::new());
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    let peak = Arc::new(AtomicU64::new(0));
    let writer = {
        let (gate, peak) = (Arc::clone(&gate), Arc::clone(&peak));
        std::thread::spawn(move || {
            let created = std::sync::atomic::AtomicBool::new(false);
            run_writer(
                rx,
                &created,
                |_, blob, _| {
                    peak.fetch_max(gate.queued(), Relaxed);
                    std::thread::sleep(Duration::from_micros(200));
                    gate.release(blob.len() as u64);
                },
                || {},
            );
        })
    };
    let producers: Vec<_> = (0..8)
        .map(|p| {
            let (gate, tx) = (Arc::clone(&gate), tx.clone());
            std::thread::spawn(move || {
                for i in 0..50 {
                    let blob: Arc<[u8]> = Arc::from(vec![0u8; 1024]);
                    assert!(gate.acquire(1024, 8 * 1024, Duration::from_secs(30)));
                    tx.send(Job::Entry { name: format!("{p}-{i}"), blob, replace: false }).unwrap();
                }
            })
        })
        .collect();
    for p in producers {
        p.join().unwrap();
    }
    drop(tx);
    let (_, stopped) = returns_within(move || writer.join().is_ok(), Duration::from_secs(30));
    assert!(stopped, "the writer stops once its senders are gone");
    assert_eq!(gate.queued(), 0);
    assert!(peak.load(Relaxed) <= 8 * 1024, "never more queued than the cap");
}
