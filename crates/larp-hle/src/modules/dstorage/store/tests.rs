use super::*;
use std::sync::LazyLock;

thread_local! {
    pub(super) static LOCAL_STORE: std::cell::Cell<Option<&'static Store>> = const { std::cell::Cell::new(None) };
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "larp-dstorage-store-{label}-{}-{stamp}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = READER.try_with(|cell| {
            if let Ok(mut reader) = cell.try_borrow_mut()
                && reader.open.as_ref().is_some_and(|(p, _)| p.starts_with(&self.0))
            {
                reader.open = None;
            }
        });
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fake_file(path: &str) -> FileId {
    let lower: Box<str> = path.to_lowercase().into();
    FileId {
        path_hash: fnv(lower.as_bytes()),
        path: lower,
        size: 123_456,
        time: 789_012,
    }
}

fn fake_request(offset: u64, len: u32) -> Request {
    Request {
        options: BCPACK,
        destination: std::ptr::null_mut(),
        _page_offset: 0,
        destination_size: len,
        source: std::ptr::null(),
        offset,
        source_size: len / 2,
        intermediate_size: 0,
        tag: 0,
        name: std::ptr::null(),
    }
}

fn fake_key(file: &FileId, offset: u64, len: u32) -> Key {
    Key::of(file, &fake_request(offset, len))
}

#[test]
fn plain_zlib_key_is_distinct_from_bcpack_and_ignores_intermediate_size() {
    let file = FileId {
        path: "test.rpf".into(),
        path_hash: 0x0807060504030201,
        size: 0x100f0e0d0c0b0a09,
        time: 0x1817161514131211,
    };
    let mut req = Request {
        options: ZLIB,
        source_size: 0x24232221,
        intermediate_size: 0x28272625,
        ..fake_request(0x201f1e1d1c1b1a19, 0x2c2b2a29)
    };
    let plain = Key::of(&file, &req).0;
    assert_eq!(plain, Key::of(&file, &Request { intermediate_size: 0, ..req }).0);
    assert_eq!(FORMAT, 1);
    // Fixed format-1 bytes, including each four-bit format number.
    let mut golden = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
        17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32,
        33, 34, 35, 36, 0, 0, 0, 0, 41, 42, 43, 44, 1, 0, 0, 0,
    ];
    assert_eq!(plain, golden);
    for format in 1..=15 {
        for zlib in [false, true] {
            req.options = (format << 1) | u64::from(zlib);
            golden[44] = req.options as u8;
            golden[36..40].copy_from_slice(if zlib { &[37, 38, 39, 40] } else { &[0; 4] });
            let key = Key::of(&file, &req).0;
            assert_eq!(key, golden);
            assert_ne!(key, plain);
        }
    }
}

#[test]
fn plain_zlib_roundtrip_stores_serves_and_skips_small_and_memory() {
    use super::super::{Destination, FILE_VTABLE, File, Instance, Object, Served, execute, inflate_cache};

    // Only this test thread sees the fixture. Drain its queue synchronously
    // so corruption and eviction cannot race the writer.
    static LOCAL: OnceLock<Store> = OnceLock::new();
    let dir = TempDir::new("plain-zlib");
    let store = LOCAL.get_or_init(|| Store::new(&dir.0, 16 << 20));
    let mut files = load(store, &dir.0).unwrap();
    store.state.store(READY, Release);
    LOCAL_STORE.set(Some(store));
    let size = ZLIB_STORE_MIN_BYTES;
    let payload = vec![0x33; size as usize - 7];
    let mut buf = vec![0; zlib_rs::compress_bound(payload.len())];
    let (stream, status) = zlib_rs::compress_slice(&mut buf, &payload, Default::default());
    assert_eq!(status, zlib_rs::ReturnCode::Ok);
    let path = dir.0.join("test.rpf");
    std::fs::write(&path, &*stream).unwrap();
    let open = || {
        let handle = std::fs::File::open(&path).unwrap();
        let id = FileId::of("test.rpf", &handle).unwrap();
        Instance {
            base: Object::new("dstorage file", &FILE_VTABLE),
            refs: std::sync::atomic::AtomicU32::new(1),
            state: File::new(handle, Some(id)),
        }
    };
    let first = open();
    let file = first.state.id.as_ref();
    let mut req = Request {
        options: ZLIB,
        source: std::ptr::from_ref(&first).cast(),
        source_size: stream.len() as u32,
        ..fake_request(0, size)
    };
    assert!(wanted(&Request { destination_size: size - 1, ..req }, file).is_none());
    assert!(wanted(&Request { options: ZLIB | MEMORY_SOURCE, ..req }, file).is_none());
    assert!(wanted(&req, None).is_none());
    assert!(wanted(&Request { options: 2, ..req }, file).is_some());
    if std::env::var("LARP_DSTORAGE_STORE_ZLIB").as_deref() == Ok("0") {
        assert!(wanted(&req, file).is_none());
        LOCAL_STORE.set(None);
        return;
    }
    let key = wanted(&req, file).unwrap().key;
    let run = |mut req: Request| {
        let mut out = vec![0xa5; req.destination_size as usize];
        req.destination = out.as_mut_ptr().cast();
        let served = execute(&req, Some(&Destination::Title)).unwrap();
        assert_eq!(&out[..payload.len()], payload);
        if req.destination_size == size {
            assert_eq!(&out[payload.len()..], &[0xa5; 7]);
        }
        served
    };
    let flush = |files: &mut Files| {
        let entry = store.queue.lock().unwrap().pop_front().unwrap();
        assert_eq!(entry.bytes.data, payload);
        append_entry(store, files, &entry, &mut Vec::new()).unwrap();
    };
    assert!(matches!(run(req), Served::Decoded));
    flush(&mut files);
    // Reopening changes the RAM generation but preserves the disk key.
    drop(files);
    let mut files = load(store, &dir.0).unwrap();
    let second = open();
    req.source = std::ptr::from_ref(&second).cast();
    req.intermediate_size = u32::MAX;
    inflate_cache::tests::LIMIT.set(Some(1 << 20));
    assert!(matches!(run(req), Served::Stored));
    assert!(matches!(inflate_cache::lookup(&req), inflate_cache::Lookup::Hit(_)));
    // RAM hits use the decoded path, bypassing both disk and the writer.
    assert!(matches!(run(req), Served::Decoded));
    assert!(store.queue.lock().unwrap().is_empty());

    // Bypass RAM so this request must detect the bad CRC and evict.
    inflate_cache::tests::LIMIT.set(Some(0));
    write_all_at(&files.data, &[0xff], files.data_end - 1).unwrap();
    assert!(matches!(run(req), Served::Decoded));
    inflate_cache::tests::LIMIT.set(None);
    assert!(store.lookup(&key).is_none());
    flush(&mut files);
    assert_eq!(wanted(&req, file).unwrap().get().unwrap().bytes(), payload);

    // Destinations above the RAM limit use the direct decode path but
    // must still keep only the verified prefix and reuse it on disk.
    let large = Request { destination_size: (4 << 20) + 1, ..req };
    assert!(matches!(run(large), Served::Decoded));
    flush(&mut files);
    assert!(matches!(run(large), Served::Stored));

    // An incomplete stream must never enter the queue, including on replay.
    let mut out = vec![0xa5; size as usize];
    req.destination = out.as_mut_ptr().cast();
    req.source_size -= 1;
    assert!(execute(&req, Some(&Destination::Title)).is_err());
    assert!(store.queue.lock().unwrap().is_empty());
    LOCAL_STORE.set(None);
}

fn make_entry(file: &FileId, offset: u64, payload: &[u8]) -> Entry {
    static FIXTURE: LazyLock<Store> = LazyLock::new(|| Store::new(Path::new(""), u64::MAX));
    let key = fake_key(file, offset, payload.len() as u32);
    Entry {
        key,
        path: file.path.clone(),
        bytes: FIXTURE.keep(payload).expect("reserve fixture payload"),
    }
}

#[test]
fn startup_failure_drains_queue_and_rejects_delayed_put() {
    static LOCAL: LazyLock<Store> = LazyLock::new(|| Store::new(Path::new(""), u64::MAX));
    let store = &*LOCAL;
    let file = fake_file("textures.rpf");
    let wanted = |offset| Wanted { key: fake_key(&file, offset, 4), file: &file };
    assert_eq!(store.state.load(Acquire), LOADING);

    // Two decodes finish during load. Only one reaches put before startup fails.
    wanted(0).put(store.keep(&[1; 4]).expect("queued"));
    let delayed = store.keep(&[2; 4]).expect("still writing destination");
    assert_eq!(store.queue.lock().unwrap().len(), 1);
    assert_eq!(store.pending.load(Relaxed), 8);

    store.fail_startup();
    assert_eq!(store.state.load(Acquire), FAILED);
    assert!(!store.writing.load(Acquire));
    assert!(store.queue.lock().unwrap().is_empty());
    assert_eq!(store.pending.load(Relaxed), 4);
    assert!(store.keep(&[3; 4]).is_none());

    wanted(4).put(delayed);
    assert!(store.queue.lock().unwrap().is_empty());
    assert_eq!(store.pending.load(Relaxed), 0);
}

#[test]
fn writer_refuses_full_queue_without_charging_bytes() {
    static LOCAL: LazyLock<Store> = LazyLock::new(|| Store::new(Path::new(""), u64::MAX));
    let store = &*LOCAL;
    // Simulate an almost-full queue without allocating 256 MiB.
    store.pending.store(QUEUE_BYTES - 1, Relaxed);
    assert!(store.keep(&[0; 2]).is_none());
    assert_eq!(store.dropped.load(Relaxed), 1);
    assert_eq!(store.pending.load(Relaxed), QUEUE_BYTES - 1);
    let last = store.keep(&[0]).expect("exact fit");
    assert_eq!(store.pending.load(Relaxed), QUEUE_BYTES);
    drop(last);
    assert_eq!(store.pending.fetch_sub(QUEUE_BYTES - 1, Relaxed), QUEUE_BYTES - 1);

    assert_eq!(store.pending.load(Relaxed), 0);
}

#[test]
fn cap_parsing_saturates_without_overflow() {
    assert_eq!(parse_cap_bytes(None), DEFAULT_CAP_GB << 30);
    assert_eq!(parse_cap_bytes(Some("0")), 0);
    assert_eq!(parse_cap_bytes(Some(" 64 ")), 64 << 30);
    assert_eq!(parse_cap_bytes(Some("not-a-number")), DEFAULT_CAP_GB << 30);
    assert_eq!(parse_cap_bytes(Some("18446744073709551615")), u64::MAX);
    assert_eq!(parse_zlib_cap_bytes(None), 8 << 30);
    assert_eq!(parse_zlib_cap_bytes(Some("0")), 0);
    assert_eq!(parse_zlib_cap_bytes(Some(" 64 ")), 64 << 20);
    assert_eq!(parse_zlib_cap_bytes(Some("18446744073709551615")), u64::MAX);
    for raw in [None, Some("0"), Some("2047"), Some("bad"), Some("18446744073709551615")] {
        assert_eq!(retention_floor(raw), 4 << 30);
    }
    assert_eq!(retention_floor(Some(" 2048 ")), 2 << 30);
    assert_eq!(retention_floor(Some("8192")), 8 << 30);
}

fn zlib_entry(file: &FileId, offset: u64, payload: &[u8]) -> Entry {
    let mut entry = make_entry(file, offset, payload);
    entry.key = Key::of(file, &Request {
        options: ZLIB,
        ..fake_request(offset, payload.len() as u32)
    });
    entry
}

#[test]
fn zlib_cap_survives_reload_and_leaves_the_entire_bcpack_budget_available() {
    let dir = TempDir::new("zlib-cap");
    let file = fake_file("assets.rpf");
    let payload = vec![7; ZLIB_STORE_MIN_BYTES as usize];
    let record = (RECORD_HEAD + file.path.len() + payload.len()) as u64;
    let new_store = || Store {
        zlib_cap: record,
        ..Store::new(&dir.0, HEADER + 2 * record)
    };
    let store = new_store();
    let mut files = load(&store, &dir.0).unwrap();
    let batch = [
        zlib_entry(&file, 1, &payload),
        zlib_entry(&file, 2, &payload),
        make_entry(&file, 3, &payload),
    ];
    append_batch(&store, &mut files, &batch, &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(store.zlib_bytes.load(Relaxed), record);
    assert_eq!(store.bcpack_bytes.load(Relaxed), HEADER + record);
    assert_eq!(store.over_cap.load(Relaxed), 1);
    assert_eq!(store.checksummed_bytes.load(Relaxed), 2 * payload.len() as u64);
    drop(files);

    static REOPENED: OnceLock<Store> = OnceLock::new();
    let store = REOPENED.get_or_init(new_store);
    let mut files = load(store, &dir.0).unwrap();
    assert_eq!(store.zlib_bytes.load(Relaxed), record);
    let wanted = |key| Wanted { key, file: &file };
    LOCAL_STORE.set(Some(store));
    assert!(wanted(batch[1].key).keep(&payload).is_none());
    assert_eq!(store.pending.load(Relaxed), 0);
    let two_stage = Key::of(&file, &Request {
        options: ZLIB | 2,
        ..fake_request(4, payload.len() as u32)
    });
    let kept = wanted(two_stage).keep(&payload).expect("BCPack still has room");
    wanted(two_stage).put(kept);
    LOCAL_STORE.set(None);
    let last = store.queue.lock().unwrap().pop_front().unwrap();
    let pending = [zlib_entry(&file, 2, &payload), last];
    append_batch(store, &mut files, &pending, &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(files.data_end, HEADER + 3 * record);
    assert_eq!(store.zlib_bytes.load(Relaxed), record);
    assert_eq!(store.bcpack_bytes.load(Relaxed), store.bcpack_cap);
    assert!(store.lookup(&batch[1].key).is_none());
    for key in [batch[0].key, batch[2].key, two_stage] {
        assert_eq!(wanted(key).get_from(store).unwrap().bytes(), payload);
    }
}

#[test]
fn free_space_floor_skips_both_formats_preserves_reads_and_resumes() {
    let dir = TempDir::new("disk-floor");
    let store = Store::new(&dir.0, 16 << 20);
    let mut files = load(&store, &dir.0).unwrap();
    let file = fake_file("assets.rpf");
    let saved = make_entry(&file, 0, &[9; 32]);
    append_entry(&store, &mut files, &saved, &mut Vec::new()).unwrap();
    let ends = (files.data_end, files.index_end);
    let payload = vec![3; ZLIB_STORE_MIN_BYTES as usize];
    let pending = [zlib_entry(&file, 1, &payload), make_entry(&file, 2, &payload)];
    let growth = (RECORD_HEAD + file.path.len() + payload.len() + INDEX_RECORD) as u64;
    let floor = store.free_floor + DISK_MARGIN;
    let append = |files: &mut Files, free| {
        append_batch_with(
            &store, files, &pending, &mut Vec::new(), &mut Vec::new(),
            |path| {
                assert_eq!(path, dir.0);
                free
            },
            write_all_at,
        ).unwrap();
    };
    for free in [0, u64::MAX, store.free_floor, floor + growth - 1] {
        append(&mut files, free);
        assert_eq!((files.data_end, files.index_end), ends);
        assert_eq!((files.data.metadata().unwrap().len(), files.index.metadata().unwrap().len()), ends);
        assert_eq!(store.zlib_bytes.load(Relaxed), 0);
        assert_eq!(store.checksummed_bytes.load(Relaxed), 32);
        assert!(pending.iter().all(|entry| store.lookup(&entry.key).is_none()));
        let hit = Wanted { key: saved.key, file: &file };
        assert_eq!(hit.get_from(&store).unwrap().bytes(), &[9; 32]);
    }
    assert!(store.low_space_logged.load(Relaxed));
    // Enough for either record, one byte short of both including their index.
    append(&mut files, floor + 2 * growth - 1);
    assert!(store.lookup(&pending[0].key).is_some());
    assert!(store.lookup(&pending[1].key).is_none());
    append(&mut files, floor + growth);
    drop(files);
    let reopened = Store::new(&dir.0, store.bcpack_cap);
    let _files = load(&reopened, &dir.0).unwrap();
    for entry in [&saved, &pending[0], &pending[1]] {
        let hit = Wanted { key: entry.key, file: &file };
        assert_eq!(hit.get_from(&reopened).unwrap().bytes(), entry.bytes.data);
    }
}

#[test]
fn roundtrip_write_reload_and_read_small_and_large_entries() {
    let dir = TempDir::new("roundtrip");
    let store = Store::new(&dir.0, 64 << 20);
    let mut files = load(&store, &dir.0).expect("load new store");
    let file = fake_file("G:\\data\\textures.rpf");

    let small: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(31) & 0xff) as u8).collect();
    let large: Vec<u8> = (0..(WRITE_MERGE_MAX + 8192))
        .map(|i| ((i * 17 + 3) & 0xff) as u8)
        .collect();

    let e_small = make_entry(&file, 0x1000, &small);
    // Same archive and offset share a shard. Sizes still distinguish keys.
    let e_large = make_entry(&file, 0x1000, &large);
    let mut write_buf = Vec::new();
    assert!(matches!(
        append_entry(&store, &mut files, &e_small, &mut write_buf).expect("write small"),
        WriteOutcome::Stored
    ));
    assert!(matches!(
        append_entry(&store, &mut files, &e_small, &mut write_buf).expect("dup small"),
        WriteOutcome::Duplicate
    ));
    assert!(matches!(
        append_entry(&store, &mut files, &e_large, &mut write_buf).expect("write large"),
        WriteOutcome::Stored
    ));

    let w_small = Wanted { key: e_small.key, file: &file };
    let w_large = Wanted { key: e_large.key, file: &file };
    assert_eq!(w_small.get_from(&store).expect("hit small").bytes(), small.as_slice());
    assert_eq!(w_large.get_from(&store).expect("hit large").bytes(), large.as_slice());

    // Append torn trailing bytes to both files and verify reload truncates cleanly.
    write_all_at(&files.index, &[0xAB; 13], files.index_end).expect("torn index");
    write_all_at(&files.data, &[0xCD; 77], files.data_end).expect("unindexed data");
    let expected_index_end = files.index_end;
    let expected_data_end = files.data_end;
    drop(files);
    READER.with(|c| c.borrow_mut().open = None);

    let reloaded = Store::new(&dir.0, 64 << 20);
    let reloaded_files = load(&reloaded, &dir.0).expect("reload store");
    assert_eq!(reloaded_files.index_end, expected_index_end);
    assert_eq!(reloaded_files.data_end, expected_data_end);
    assert_eq!(w_small.get_from(&reloaded).expect("reloaded small").bytes(), small.as_slice());
    assert_eq!(w_large.get_from(&reloaded).expect("reloaded large").bytes(), large.as_slice());
}

#[test]
fn reader_scratch_buffer_reused_and_outlier_not_retained() {
    let dir = TempDir::new("scratch");
    let store = Store::new(&dir.0, 64 << 20);
    let mut files = load(&store, &dir.0).expect("load store");
    let file = fake_file("G:\\data\\mips.rpf");

    let normal = vec![0x5Au8; 256 << 10];
    let outlier = vec![0xA5u8; RETAIN_CAP + 4096];
    let e_normal = make_entry(&file, 0x100, &normal);
    let e_outlier = make_entry(&file, 0x200, &outlier);
    let mut write_buf = Vec::new();
    append_entry(&store, &mut files, &e_normal, &mut write_buf).expect("write normal");
    append_entry(&store, &mut files, &e_outlier, &mut write_buf).expect("write outlier");

    let w_normal = Wanted { key: e_normal.key, file: &file };
    let first_ptr = {
        let s = w_normal.get_from(&store).expect("first read");
        assert_eq!(s.bytes(), normal.as_slice());
        s.record.as_ptr() as usize
    };
    let second_ptr = {
        let s = w_normal.get_from(&store).expect("second read");
        assert_eq!(s.bytes(), normal.as_slice());
        s.record.as_ptr() as usize
    };
    assert_eq!(first_ptr, second_ptr, "steady-state cache hits must reuse the scratch buffer");

    let w_outlier = Wanted { key: e_outlier.key, file: &file };
    {
        let s = w_outlier.get_from(&store).expect("outlier read");
        assert_eq!(s.bytes(), outlier.as_slice());
        assert!(s.record.len() > RETAIN_CAP);
    }
    // An oversized record must not displace the normal buffer. Archive
    // reads can use that same allocation on the next miss.
    assert_eq!(Scratch::read(4096).unwrap().as_ptr() as usize, first_ptr);
}

#[test]
fn reader_recovers_after_transient_open_failure() {
    let dir = TempDir::new("recover");
    let store = Store::new(&dir.0, 16 << 20);
    let file = fake_file("G:\\data\\transient.rpf");
    let payload = vec![0x33u8; 4096];
    let entry = make_entry(&file, 0x400, &payload);
    let wanted = Wanted { key: entry.key, file: &file };

    // Before `data.bin` exists, `read` returns `NoReader` without permanently
    // poisoning the thread-local reader handle.
    let dummy_loc = Loc {
        offset: HEADER,
        path_len: file.path.len() as u32,
        len: payload.len() as u32,
        crc: zlib_rs::crc32::crc32(0, &payload),
    };
    assert!(matches!(wanted.read(&store, dummy_loc), Err(Unread::NoReader)));

    // Once the store is created, the same thread immediately succeeds.
    let mut files = load(&store, &dir.0).expect("load store");
    let mut write_buf = Vec::new();
    append_entry(&store, &mut files, &entry, &mut write_buf).expect("write entry");
    let stored = wanted.get_from(&store).expect("reader must recover and hit");
    assert_eq!(stored.bytes(), payload.as_slice());
}

#[test]
fn corrupt_record_evicted_without_affecting_other_keys() {
    let dir = TempDir::new("corrupt");
    let store = Store::new(&dir.0, 16 << 20);
    let mut files = load(&store, &dir.0).expect("load store");
    let file = fake_file("G:\\data\\crc.rpf");

    let a = vec![0x11u8; 1024];
    let b = vec![0x22u8; 1024];
    let e_a = make_entry(&file, 0x10, &a);
    let e_b = make_entry(&file, 0x20, &b);
    let mut write_buf = Vec::new();
    append_entry(&store, &mut files, &e_a, &mut write_buf).expect("write a");
    append_entry(&store, &mut files, &e_b, &mut write_buf).expect("write b");

    // Flip one byte inside `a`'s payload.
    let loc_a = store.lookup(&e_a.key).unwrap();
    let payload_at = loc_a.offset + (RECORD_HEAD + loc_a.path_len as usize) as u64;
    write_all_at(&files.data, &[0xFF], payload_at).expect("corrupt a");

    let w_a = Wanted { key: e_a.key, file: &file };
    let w_b = Wanted { key: e_b.key, file: &file };
    assert!(w_a.get_from(&store).is_none());
    assert!(store.lookup(&e_a.key).is_none());
    assert_eq!(w_b.get_from(&store).expect("b intact").bytes(), b.as_slice());
}

#[test]
fn warm_store_recovers_damaged_entry_until_decoder_identity_changes() {
    let dir = TempDir::new("warm-recovery");
    let file = fake_file("G:\\data\\warm.rpf");
    let entry = make_entry(&file, 0x100, &[0x42; 64]);
    let wanted = Wanted { key: entry.key, file: &file };
    let reopen = || {
        let store = Store::new(&dir.0, 16 << 20);
        let files = load(&store, &dir.0).expect("open store");
        (store, files)
    };
    let mut buf = Vec::new();
    {
        let (store, mut files) = reopen();
        append_entry(&store, &mut files, &entry, &mut buf).expect("seed entry");
        write_all_at(&files.data, &[0xff], files.data_end - 1).expect("damage payload");
    }
    {
        let (store, mut files) = reopen();
        assert!(store.lookup(&entry.key).is_some());
        assert!(wanted.get_from(&store).is_none());
        assert!(matches!(
            append_entry(&store, &mut files, &entry, &mut buf).expect("replace damaged entry"),
            WriteOutcome::Stored
        ));
    }
    READER.with(|c| c.borrow_mut().open = None);
    {
        let (store, files) = reopen();
        assert_eq!(wanted.get_from(&store).expect("replacement wins").bytes(), &[0x42; 64]);

        // Both files agree with each other but belong to a different decoder.
        let mut stale = identity();
        stale[0] ^= 1;
        for handle in [&files.data, &files.index] {
            write_all_at(handle, &stale, MAGIC.len() as u64).expect("change decoder identity");
        }
    }
    READER.with(|c| c.borrow_mut().open = None);
    let (store, files) = reopen();
    assert!(wanted.get_from(&store).is_none());
    assert_eq!(files.data.metadata().unwrap().len(), HEADER);
    assert_eq!(files.index.metadata().unwrap().len(), HEADER);
}

#[test]
fn over_cap_skips_payload_crc_and_keeps_later_exact_fit() {
    let dir = TempDir::new("batch-cap");
    let file = fake_file("batch.rpf");
    let batch = [
        make_entry(&file, 0x100, &[1; 4096]),
        make_entry(&file, 0x200, &[7; 64]),
    ];
    let cap = HEADER + (RECORD_HEAD + file.path.len() + 64) as u64;
    let store = Store::new(&dir.0, cap);
    let mut files = load(&store, &dir.0).unwrap();
    append_batch(&store, &mut files, &batch, &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(files.data_end, cap);
    assert_eq!(store.over_cap.load(Relaxed), 1);
    assert_eq!(store.checksummed_bytes.load(Relaxed), 64);
    assert_eq!(store.entries.load(Relaxed), 1);
    assert!(store.lookup(&batch[0].key).is_none());
    let hit = Wanted {
        key: batch[1].key,
        file: &file,
    };
    assert_eq!(hit.get_from(&store).unwrap().bytes(), &[7; 64]);
}

#[test]
fn reads_legacy_format_one_with_unchanged_decoder_identity() {
    assert_eq!(FORMAT, 1);
    let mut hash = blake3::Hasher::new();
    hash.update(&1u32.to_le_bytes());
    for part in larp_formats::bcpack::IDENTITY {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.update(&[larp_formats::bcpack::old_bc7_reading() as u8]);
    let decoder = hash.finalize();
    assert_eq!(&identity(), decoder.as_bytes());

    // Build a v1 pair independently of the current writer and shard layout.
    let dir = TempDir::new("legacy");
    let file = fake_file("v1.rpf");
    let key = fake_key(&file, 0x1000, 4);
    let mut header = b"larp dstorage\0\0\0".to_vec();
    header.extend_from_slice(decoder.as_bytes());
    let mut data = header.clone();
    data.extend_from_slice(b"LDSR");
    data.extend_from_slice(&6u32.to_le_bytes());
    data.extend_from_slice(&key.0);
    data.extend_from_slice(b"v1.rpfabcd");
    let mut record = key.0.to_vec();
    record.extend_from_slice(&48u64.to_le_bytes());
    record.extend_from_slice(&6u32.to_le_bytes());
    record.extend_from_slice(&4u32.to_le_bytes());
    record.extend_from_slice(&zlib_rs::crc32::crc32(0, b"abcd").to_le_bytes());
    record.extend_from_slice(&zlib_rs::crc32::crc32(0, &record).to_le_bytes());
    header.extend_from_slice(&record);
    std::fs::write(dir.0.join("data.bin"), &data).unwrap();
    std::fs::write(dir.0.join("index.bin"), &header).unwrap();
    let store = Store::new(&dir.0, 1 << 20);
    let files = load(&store, &dir.0).unwrap();
    assert_eq!(files.data_end, data.len() as u64);
    assert_eq!(files.index_end, header.len() as u64);
    let wanted = Wanted { key, file: &file };
    assert_eq!(wanted.get_from(&store).unwrap().bytes(), b"abcd");
}

#[test]
fn shard_writes_allow_unrelated_hits_and_stale_evictions_cannot_remove_replacements() {
    let dir = TempDir::new("shards");
    let file = fake_file("aligned.rpf");
    let store = Store::new(&dir.0, 1 << 20);
    let mut files = load(&store, &dir.0).unwrap();
    assert_eq!(store.index.len(), 16);
    let batch: Vec<_> = (0..16)
        .map(|shard| {
            let offset = (0..1024)
                .map(|i| i * 65536)
                .find(|&off| fake_key(&file, off, 64).shard() == shard)
                .unwrap();
            make_entry(&file, offset, &[shard as u8; 64])
        })
        .collect();
    let mut write = Vec::new();
    let mut index = Vec::new();
    append_batch(&store, &mut files, &batch, &mut write, &mut index).unwrap();
    assert_eq!(store.entries.load(Relaxed), 16);
    let key = batch[1].key;
    let replacement = make_entry(
        &file,
        u64::from_le_bytes(key.0[24..32].try_into().unwrap()),
        &[9; 64],
    );
    let old = store.lookup(&key).unwrap();
    std::thread::scope(|scope| {
        let busy = store.index[0].write().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let store = &store;
        let file = &file;
        let files = &mut files;
        scope.spawn(move || {
            let wanted = Wanted { key, file };
            assert_eq!(wanted.get_from(store).unwrap().bytes(), &[1; 64]);
            store.evict(&key, old);
            assert_eq!(store.entries.load(Relaxed), 15);
            append_batch(store, files, &[replacement], &mut write, &mut index).unwrap();
            tx.send(()).unwrap();
        });
        let progress = rx.recv_timeout(std::time::Duration::from_secs(5));
        drop(busy);
        progress.expect("unrelated shard blocked");
        store.evict(&key, old);
    });
    assert_eq!(store.entries.load(Relaxed), 16);
    let wanted = Wanted { key, file: &file };
    assert_eq!(wanted.get_from(&store).unwrap().bytes(), &[9; 64]);
}

#[test]
fn batches_stop_before_crossing_16_mib_and_drain_an_oversized_entry_alone() {
    let file = fake_file("batch.rpf");
    let mib = 1 << 20;
    let payload = vec![0; 16 * mib + 1];
    let mut queue: VecDeque<_> = [15 * mib, mib + 1, 15 * mib - 1, 16 * mib + 1, 1]
        .into_iter()
        .enumerate()
        .map(|(i, len)| make_entry(&file, i as u64, &payload[..len]))
        .collect();
    let mut batch = Vec::new();
    for expected in [&[15 * mib][..], &[mib + 1, 15 * mib - 1], &[16 * mib + 1], &[1]] {
        batch.clear();
        take_batch(&mut queue, &mut batch);
        assert_eq!(batch.iter().map(|entry| entry.bytes.data.len()).collect::<Vec<_>>(), expected);
    }
    assert!(queue.is_empty());
}

// Encode the original single-record v1 layout independently of append_batch,
// append_entry (which calls it), Loc and the writer's size constants.
fn legacy_files(batch: &[Entry]) -> (Vec<u8>, Vec<u8>) {
    let mut data = b"larp dstorage\0\0\0".to_vec();
    data.extend_from_slice(&identity());
    let mut index = data.clone();
    for entry in batch {
        let offset = data.len() as u64;
        let path_len = (entry.path.len() as u32).to_le_bytes();
        let bytes = &entry.bytes.data;
        data.extend_from_slice(b"LDSR");
        data.extend_from_slice(&path_len);
        data.extend_from_slice(&entry.key.0);
        data.extend_from_slice(entry.path.as_bytes());
        data.extend_from_slice(bytes);

        let mut record = entry.key.0.to_vec();
        record.extend_from_slice(&offset.to_le_bytes());
        record.extend_from_slice(&path_len);
        record.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        record.extend_from_slice(&zlib_rs::crc32::crc32(0, bytes).to_le_bytes());
        record.extend_from_slice(&zlib_rs::crc32::crc32(0, &record).to_le_bytes());
        index.extend_from_slice(&record);
    }
    (data, index)
}

#[test]
fn grouped_records_match_single_writes_across_flushes() {
    let dir = TempDir::new("grouped");
    let single_dir = TempDir::new("single");
    let store = Store::new(&dir.0, 64 << 20);
    let single = Store::new(&single_dir.0, store.bcpack_cap);
    let mut files = load(&store, &dir.0).unwrap();
    let mut single_files = load(&single, &single_dir.0).unwrap();
    let file = fake_file("batch.rpf");
    let small = WRITE_MERGE_MAX;
    // Four headers put the fourth record over the group limit. Follow it with
    // a direct payload, then leave two small records for the final flush.
    let batch: Vec<_> = [small, small, small, small, small + 1, 17, 99]
        .into_iter()
        .enumerate()
        .map(|(i, len)| make_entry(&file, i as u64, &vec![i as u8; len]))
        .collect();
    append_batch(&store, &mut files, &batch, &mut Vec::new(), &mut Vec::new()).unwrap();
    let mut buf = Vec::new();
    for entry in &batch {
        append_entry(&single, &mut single_files, entry, &mut buf).unwrap();
    }
    drop(files);
    drop(single_files);
    let (data, index) = legacy_files(&batch);
    for (name, expected) in [("data.bin", data), ("index.bin", index)] {
        let grouped = std::fs::read(dir.0.join(name)).unwrap();
        let individual = std::fs::read(single_dir.0.join(name)).unwrap();
        assert!(grouped == expected, "{name} differs from v1");
        assert!(grouped == individual, "{name} differs");
    }

    let reopened = Store::new(&dir.0, store.bcpack_cap);
    let _files = load(&reopened, &dir.0).unwrap();
    for entry in &batch {
        let hit = Wanted {
            key: entry.key,
            file: &file,
        };
        assert_eq!(
            hit.get_from(&reopened).unwrap().bytes(),
            &entry.bytes.data[..]
        );
    }
}

#[test]
fn exact_group_limit_direct_payload_and_oversized_header_preserve_offsets() {
    let dir = TempDir::new("group-limits");
    let store = Store::new(&dir.0, 64 << 20);
    let mut files = load(&store, &dir.0).unwrap();
    let file = fake_file("limit.rpf");
    let head = RECORD_HEAD + file.path.len();
    let long = fake_file(&"a".repeat(256 << 10));
    let mut batch: Vec<_> = (0..4)
        .map(|i| make_entry(&file, i, &vec![1; (64 << 10) - head]))
        .collect();
    batch.push(make_entry(&file, 4, &vec![2; 64 << 10]));
    batch.push(make_entry(&file, 5, &vec![3; (64 << 10) + 1]));
    batch.push(make_entry(&long, 6, &[4]));
    batch.push(make_entry(&file, 7, &[5]));
    let writes = RefCell::new(Vec::new());
    append_batch_with(
        &store, &mut files, &batch, &mut vec![99; 42], &mut Vec::new(),
        |_| 8 << 30,
        |file, bytes, at| {
            writes.borrow_mut().push((at, bytes.len()));
            write_all_at(file, bytes, at)
        },
    ).unwrap();
    let mut offset = HEADER;
    let mut expected = Vec::new();
    for len in [256 << 10, 2 * head + (64 << 10), (64 << 10) + 1, RECORD_HEAD + long.path.len() + 1, head + 1] {
        expected.push((offset, len));
        offset += len as u64;
    }
    expected.push((HEADER, batch.len() * INDEX_RECORD));
    assert_eq!(writes.into_inner(), expected);
    assert_eq!(files.data_end, offset);
    let (data, index) = legacy_files(&batch);
    assert_eq!(files.index_end, index.len() as u64);
    assert!(std::fs::read(dir.0.join("data.bin")).unwrap() == data);
    assert!(std::fs::read(dir.0.join("index.bin")).unwrap() == index);
    let mut queue = (0..33).map(|i| make_entry(&file, i, &[1])).collect();
    batch.clear();
    take_batch(&mut queue, &mut batch);
    assert_eq!((batch.len(), queue.len()), (32, 1));
}

#[test]
fn partial_data_and_torn_index_writes_publish_nothing_and_reopen_only_complete_records() {
    let file = fake_file("failure.rpf");
    let batch: Vec<_> = [65536, 65536, 65536, 65536, 65537, 7]
        .into_iter()
        .enumerate()
        .map(|(i, len)| {
            let payload = vec![i as u8; len];
            if i == 0 {
                zlib_entry(&file, 0, &payload)
            } else {
                make_entry(&file, i as u64, &payload)
            }
        })
        .collect();
    // First group, second group through the header, direct payload,
    // final suffix, then index (one full record plus a torn one).
    for fail_at in 0..5 {
        let dir = TempDir::new("torn");
        let store = Store::new(&dir.0, 64 << 20);
        let mut files = load(&store, &dir.0).unwrap();
        let calls = std::cell::Cell::new(0);
        let result = append_batch_with(
            &store, &mut files, &batch, &mut Vec::new(), &mut Vec::new(),
            |_| 8 << 30,
            |f, bytes, at| {
                let i = calls.get();
                calls.set(i + 1);
                if i == fail_at {
                    let partial = if i == 4 { INDEX_RECORD + 5 } else { bytes.len() / 2 };
                    write_all_at(f, &bytes[..partial], at)?;
                    return Err(std::io::ErrorKind::WriteZero.into());
                }
                write_all_at(f, bytes, at)
            },
        );
        assert!(result.is_err());
        assert_eq!(calls.get(), fail_at + 1);
        assert_eq!((files.data_end, files.index_end), (HEADER, HEADER));
        assert_eq!(store.zlib_bytes.load(Relaxed), 0);
        assert!(batch.iter().all(|entry| store.lookup(&entry.key).is_none()));
        drop(files);

        let reopened = Store::new(&dir.0, store.bcpack_cap);
        let files = load(&reopened, &dir.0).unwrap();
        let kept = usize::from(fail_at == 4);
        let (data, index) = legacy_files(&batch[..kept]);
        assert_eq!(reopened.zlib_bytes.load(Relaxed), data.len() as u64 - HEADER);
        assert_eq!(reopened.bcpack_bytes.load(Relaxed), HEADER);
        assert_eq!((files.data_end, files.index_end), (data.len() as u64, index.len() as u64));
        assert!(std::fs::read(dir.0.join("data.bin")).unwrap() == data);
        assert!(std::fs::read(dir.0.join("index.bin")).unwrap() == index);
        for (i, entry) in batch.iter().enumerate() {
            assert_eq!(reopened.lookup(&entry.key).is_some(), i < kept);
        }
    }
}

#[test]
fn failed_group_write_leaves_the_index_untouched() {
    let dir = TempDir::new("group-error");
    let store = Store::new(&dir.0, 64 << 20);
    let mut files = load(&store, &dir.0).unwrap();
    files.data = std::fs::File::open(&store.data).unwrap(); // read-only
    let file = fake_file("batch.rpf");
    let batch = [
        make_entry(&file, 1, &[1; 17]),
        make_entry(&file, 2, &[2; 99]),
    ];
    let mut buf = Vec::new();
    assert!(append_batch(&store, &mut files, &batch, &mut buf, &mut Vec::new()).is_err());
    // Both records reached the same failed write.
    assert_eq!(buf.len(), 2 * (RECORD_HEAD + file.path.len()) + 17 + 99);
    assert_eq!((files.data_end, files.index_end), (HEADER, HEADER));
    assert_eq!(files.index.metadata().unwrap().len(), HEADER);
    assert!(batch.iter().all(|entry| store.lookup(&entry.key).is_none()));
}

#[test]
fn batched_write_deduplicates_and_reloads_cleanly() {
    let dir = TempDir::new("batch");
    let store = Store::new(&dir.0, 64 << 20);
    let mut files = load(&store, &dir.0).expect("load store");
    let file = fake_file("G:\\data\\batch.rpf");

    let a: Vec<u8> = (0..8192u32).map(|i| (i * 13 & 0xff) as u8).collect();
    let b: Vec<u8> = (0..(WRITE_MERGE_MAX + 4096)).map(|i| (i * 29 & 0xff) as u8).collect();
    let batch = vec![
        make_entry(&file, 0x100, &a),
        make_entry(&file, 0x100, &a), // intra-batch duplicate
        make_entry(&file, 0x200, &b),
    ];
    let mut write_buf = Vec::new();
    let mut index_buf = Vec::new();
    append_batch(&store, &mut files, &batch, &mut write_buf, &mut index_buf).expect("append batch");
    assert_eq!(store.entries.load(Relaxed), 2);
    assert_eq!(files.index_end, HEADER + 2 * INDEX_RECORD as u64);

    let w_a = Wanted { key: batch[0].key, file: &file };
    let w_b = Wanted { key: batch[2].key, file: &file };
    assert_eq!(w_a.get_from(&store).expect("hit a").bytes(), a.as_slice());
    assert_eq!(w_b.get_from(&store).expect("hit b").bytes(), b.as_slice());

    // Reloading from disk must see the exact same two entries.
    drop(files);
    READER.with(|c| c.borrow_mut().open = None);
    let reloaded = Store::new(&dir.0, 64 << 20);
    let reloaded_files = load(&reloaded, &dir.0).expect("reload batched store");
    assert_eq!(reloaded_files.index_end, HEADER + 2 * INDEX_RECORD as u64);
    assert_eq!(w_a.get_from(&reloaded).expect("reloaded a").bytes(), a.as_slice());
    assert_eq!(w_b.get_from(&reloaded).expect("reloaded b").bytes(), b.as_slice());
}

#[test]
fn streaming_index_load_spans_multiple_chunks() {
    let dir = TempDir::new("chunks");
    let count = INDEX_CHUNK_RECORDS + 37;
    let store = Store::new(&dir.0, 64 << 20);
    let mut files = load(&store, &dir.0).expect("load store");
    let file = fake_file("G:\\data\\many.rpf");
    let mut write_buf = Vec::new();
    let mut keys = Vec::with_capacity(count);
    for i in 0..count {
        let payload = [(i & 0xff) as u8; 64];
        let entry = make_entry(&file, (i as u64) * 64, &payload);
        keys.push(entry.key);
        append_entry(&store, &mut files, &entry, &mut write_buf).expect("write");
    }
    drop(files);
    READER.with(|c| c.borrow_mut().open = None);

    let reloaded = Store::new(&dir.0, 64 << 20);
    let _files = load(&reloaded, &dir.0).expect("reload store");
    assert_eq!(reloaded.entries.load(Relaxed), count as u64);
    for &idx in &[0, INDEX_CHUNK_RECORDS - 1, INDEX_CHUNK_RECORDS, count - 1] {
        let w = Wanted { key: keys[idx], file: &file };
        let got = w.get_from(&reloaded).expect("entry present");
        assert_eq!(got.bytes(), vec![(idx & 0xff) as u8; 64].as_slice());
    }
}
