use super::super::{
    Destination, FILE_VTABLE, File, INVALID_DATA, Instance, Object, execute, store,
};
use super::*;
use std::cell::Cell;

thread_local! {
    pub(in super::super) static NOTIFIED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    pub(in super::super) static LIMIT: Cell<Option<usize>> = const { Cell::new(None) };
}

fn compressed(len: usize) -> Vec<u8> {
    let mut output = vec![0; zlib_rs::compress_bound(len)];
    let (stream, code) =
        zlib_rs::compress_slice(&mut output, &vec![0x33; len], Default::default());
    assert_eq!(code, zlib_rs::ReturnCode::Ok);
    stream.to_vec()
}

// Compare the actual request dispatcher with the cache disabled, on a
// miss, and on a second request. Observe the post-fill GPU notification
// on this worker, including when the decoder reports an error.
fn compare(
    request: Request,
    key: Key,
    expected: Result<(), HRESULT>,
    cacheable: bool,
) -> Vec<u8> {
    let mut baseline = Vec::new();
    let size = request.destination_size as usize;
    for limit in [0, MIB, MIB] {
        let mut out = vec![0xa5; size];
        let request = Request {
            destination: out.as_mut_ptr().cast(),
            ..request
        };
        NOTIFIED.set(None);
        LIMIT.set(Some(limit));
        let result = execute(&request, Some(&Destination::Title)).map(drop);
        LIMIT.set(None);
        assert_eq!(result, expected, "{key:?} limit={limit}");
        assert_eq!(NOTIFIED.take(), Some((request.destination as usize, size)));
        if limit == 0 {
            baseline = out;
        } else {
            assert!(out == baseline, "cached output differed from direct output");
            assert_eq!(
                shard(&key).lock().unwrap().data.contains_key(&key),
                cacheable
            );
        }
    }
    baseline
}

fn memory_request(source: &[u8], size: usize) -> (Request, Key) {
    let request = Request {
        options: ZLIB | MEMORY_SOURCE,
        source: source.as_ptr().cast(),
        offset: 0,
        source_size: source.len() as u32,
        destination_size: size as u32,
        intermediate_size: 0,
        destination: std::ptr::null_mut(),
        _page_offset: 0,
        tag: 0,
        name: std::ptr::null(),
    };
    let key = Key {
        source: Source::Memory(*blake3::hash(source).as_bytes()),
        size: size as u32,
    };
    (request, key)
}

fn archive(
    source: &[u8],
    missing: usize,
    size: usize,
    expected: Result<(), HRESULT>,
) -> Vec<u8> {
    archive_with_first_read(source, missing, size, expected, None)
}

fn archive_with_first_read(
    source: &[u8],
    missing: usize,
    size: usize,
    expected: Result<(), HRESULT>,
    first_read: Option<&[u8]>,
) -> Vec<u8> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Relaxed);
    let path = std::env::temp_dir().join(format!("larp-zlib-{}-{id}.rpf", std::process::id()));
    std::fs::write(&path, source).unwrap();
    let handle = std::fs::File::open(&path).unwrap();
    let id = store::FileId::of(path.to_str().unwrap(), &handle);
    let file = Instance {
        base: Object::new("dstorage file", &FILE_VTABLE),
        refs: std::sync::atomic::AtomicU32::new(1),
        state: File::new(handle, id),
    };
    // Feed the pooled reader a different record. Recovery reads the
    // original file, so no file needs to change while open.
    let alternate = path.with_extension("first");
    if let Some(bytes) = first_read {
        assert_eq!(bytes.len(), source.len());
        std::fs::write(&alternate, bytes).unwrap();
        let reader = std::fs::File::open(&alternate).unwrap();
        file.state.readers.lock().unwrap().push(reader);
    }
    let (mut request, mut key) = memory_request(source, size);
    request.source = std::ptr::from_ref(&file).cast();
    request.options = ZLIB;
    request.source_size -= missing as u32;
    key.source = Source::File {
        generation: file.state.generation,
        offset: 0,
        bytes: request.source_size,
    };
    let cacheable = expected.is_ok() && missing == 0 && first_read.is_none();
    let out = compare(request, key, expected, cacheable);
    drop(file);
    if first_read.is_some() {
        std::fs::remove_file(alternate).unwrap();
    }
    std::fs::remove_file(path).unwrap();
    out
}

#[test]
fn aligned_retry_requires_the_record_but_not_sector_padding_at_eof() {
    let path = std::env::temp_dir().join(format!("larp-aligned-{}.rpf", std::process::id()));
    let bytes: Vec<u8> = (0..4133).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    // Exercise the same range calculations even without direct I/O support.
    let file = std::fs::File::open(&path).unwrap();
    for at in [0, 4093, 4096, 4097] {
        let mut buf = vec![0; bytes.len() - at];
        assert_eq!(read_aligned(&file, &mut buf, at as u64), Some(()));
        assert_eq!(buf, bytes[at..]);
    }
    let eof = bytes.len() as u64;
    for at in [eof - 1, eof, eof + 1, i64::MAX as u64 - 16, u64::MAX] {
        let mut buf = [0xa5; 16];
        assert_eq!(read_aligned(&file, &mut buf, at), None);
        assert_eq!(buf, [0xa5; 16]);
    }
    assert_eq!(read_aligned(&file, &mut [], 0), None);
    assert_eq!(read_aligned(&file, &mut vec![0; MAX_RECORD_BYTES + 1], 4095), None);
    // A short direct read falls back to the original reader's byte count.
    let mut buf = [0xa5; 2];
    assert_eq!(read_retry(&file, &mut buf, eof - 1), Err((1, super::super::END_OF_FILE)));
    assert_eq!(buf, [bytes[bytes.len() - 1], 0xa5]);
    drop(file);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn denied_direct_reopen_retries_on_the_original_handle() {
    use std::os::windows::fs::OpenOptionsExt;

    let path = std::env::temp_dir().join(format!("larp-buffered-{}.rpf", std::process::id()));
    std::fs::write(&path, b"prefix-record").unwrap();
    let file = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    assert!(reopen_uncached(&file).is_none());
    let mut buf = [0; 6];
    assert_eq!(read_retry(&file, &mut buf, 7), Ok(()));
    assert_eq!(&buf, b"record");
    drop(file);
    std::fs::remove_file(path).unwrap();
}

#[test]
#[ignore = "requires a Windows volume supporting unbuffered reads"]
fn direct_retry_verifies_a_record_across_sectors_and_releases_handles() {
    let record = compressed(262144);
    let mut bad = record.clone();
    *bad.last_mut().unwrap() ^= 1;
    let mut out = vec![0; 262144];
    assert!(super::super::inflate_zlib(&bad, &mut out).is_err());
    out.fill(0xa5);

    let path = std::env::temp_dir().join(format!("larp-direct-{}.rpf", std::process::id()));
    let mut bytes = vec![0x42; 4093];
    bytes.extend_from_slice(&record);
    std::fs::write(&path, &bytes).unwrap();
    let file = std::fs::File::open(&path).unwrap();
    let eof = bytes.len() as u64;
    let n = retry_archive(&bad, &mut out, Some("test.rpf"), 4093, Some(eof), |buf, at| {
        let reader = reopen_uncached(&file).unwrap();
        read_aligned(&reader, buf, at).ok_or((0, INVALID_DATA))
    });
    assert_eq!(n, Ok(out.len()));
    assert!(out.iter().all(|&byte| byte == 0x33));

    // FILE_SHARE_READ excludes deletion while any reopened handle lives.
    let reader = reopen_uncached(&file).unwrap();
    assert_eq!(read_aligned(&reader, &mut [0; 2], eof - 1), None);
    assert!(std::panic::catch_unwind(move || {
        let _reader = reader;
        panic!("unwind during retry");
    }).is_err());
    drop(file);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn shorter_verified_reread_cannot_publish_the_failed_decoders_tail() {
    let mut bad = compressed(8192);
    *bad.last_mut().unwrap() ^= 1;
    let mut good = compressed(4096);
    assert!(good.len() <= bad.len());
    good.resize(bad.len(), 0);

    // Prove the original decoder writes past the end of the good stream.
    let mut partial = vec![0xa5; 8192];
    assert_eq!(super::super::inflate(&bad, &mut partial), Err(INVALID_DATA));
    assert_eq!(partial[4096], 0x33);
    Scratch::intermediate(8192).unwrap().fill(0xcc);
    let out = archive_with_first_read(&good, 0, 8192, Ok(()), Some(&bad));
    assert_eq!(&out[..4096], &[0x33; 4096]);
    assert_eq!(&out[4096..], &[0xa5; 4096]);
}

#[test]
fn padded_short_stream_publishes_only_the_returned_prefix() {
    // A fixed-Huffman 'A' followed by enough input padding to exercise
    // libdeflate's fast loop, which stores two bytes for one literal.
    let mut stream = vec![0x78, 0x9c, 0x73, 0x04, 0, 0, 0x42, 0, 0x42];
    stream.extend_from_slice(&[0; 64]);
    let (request, key) = memory_request(&stream, 4096);
    let out = compare(request, key, Ok(()), true);
    assert_eq!(out[0], b'A');
    assert!(out[1..].iter().all(|&byte| byte == 0xa5));
}

#[test]
fn zlib_before_bcpack_exposes_only_the_inflated_bytes_on_reuse() {
    let mut retained = super::super::Scratch::intermediate(16384).unwrap();
    retained.fill(0xa5);
    let at = retained.as_ptr();
    drop(retained);
    let compressed = compressed(4096);
    let (mut request, _) = memory_request(&compressed, 8192);
    request.options |= 1 << 1;
    request.intermediate_size = 8192;
    let packed = super::super::unpacked_source(&request, 1).unwrap();
    assert_eq!(packed.as_ptr(), at);
    assert_eq!(&*packed, &[0x33; 4096]);
}

#[test]
fn damaged_streams_preserve_partial_writes_error_and_untouched_tail() {
    for (size, payload) in [(65536, 65536), (393216, 393216), (393216, 393216 - 4096)] {
        let mut source = compressed(payload);
        *source.last_mut().unwrap() ^= 1;
        let out = archive(&source, 0, size, Err(INVALID_DATA));
        assert!(out[..payload].iter().all(|&b| b == 0x33));
        assert!(out[payload..].iter().rev().take(64).all(|&b| b == 0xa5));
        let (request, key) = memory_request(&source, size);
        let out = compare(request, key, Err(INVALID_DATA), false);
        assert!(out[..payload].iter().all(|&b| b == 0x33));
    }
    let (request, key) = memory_request(b"not a zlib stream", 65536);
    assert!(
        compare(request, key, Err(INVALID_DATA), false)
            .iter()
            .all(|&b| b == 0xa5)
    );
}

#[test]
fn complete_short_and_truncated_records_use_the_same_destination_contract() {
    let full = compressed(65536);
    for missing in 0..=4 {
        let out = archive(&full, missing, 65536, Ok(()));
        assert!(out.iter().all(|&b| b == 0x33));
    }
    archive(&full, 5, 65536, Err(INVALID_DATA));
    archive(&full, 1, 131072, Err(INVALID_DATA));
    let (request, key) = memory_request(&full[..full.len() - 1], 65536);
    compare(request, key, Err(INVALID_DATA), false);
    // Uncacheable output sizes must continue through the ordinary path.
    let (request, key) = memory_request(&full, 4 * MIB + 1);
    let out = compare(request, key, Ok(()), false);
    assert_eq!(out[65536], 0xa5);
    let short = compressed(61440);
    let out = archive(&short, 0, 65536, Ok(()));
    assert!(out[..61440].iter().all(|&b| b == 0x33));
    assert!(out[61440..].iter().all(|&b| b == 0xa5));
}

fn key(i: u64) -> Key {
    Key {
        source: Source::File {
            generation: i,
            offset: 0,
            bytes: 4,
        },
        size: 8,
    }
}

#[test]
fn stored_result_respects_ram_admission_and_keeps_only_the_verified_prefix() {
    let key = Key { size: 16384, ..key(u64::MAX) };
    let cached = || shard(&key).lock().unwrap().get(&key);
    let payload = vec![0x31; key.size as usize - 7];
    Miss(None).remember_stored(&payload);
    assert!(cached().is_none());
    Miss(Some((key, MIB))).remember_stored(&vec![0; key.size as usize + 1]);
    assert!(cached().is_none());
    Miss(Some((key, MIB))).remember_stored(&payload);
    let hit = cached().expect("disk hit retained for the next read");
    assert_eq!(hit.as_slice(), payload);
    assert_eq!(hit.capacity(), key.size as usize);
}

fn spare_bytes() -> (usize, usize) {
    SPARES.with_borrow(|spares| {
        assert_eq!(spares.bytes, spares.idle.iter().map(Vec::capacity).sum::<usize>());
        assert!(spares.bytes <= SPARE_BYTES && spares.idle.len() <= SPARE_COUNT);
        assert!(spares.idle.iter().all(Vec::is_empty));
        (spares.idle.len(), spares.bytes)
    })
}

#[test]
fn spare_buffers_fit_closely_and_stay_within_one_workers_bound() {
    let mut spares = Spares::new();
    let buffer = |capacity| {
        let data = vec![0xa5; capacity];
        assert_eq!(data.capacity(), capacity);
        data
    };
    for capacity in [73728, 65536, 73729] {
        spares.put(buffer(capacity));
    }
    // The closest first, then up to an eighth more, never less or more.
    assert_eq!(spares.take(65536, 0).map(|d| (d.len(), d.capacity())), Some((0, 65536)));
    assert_eq!(spares.take(65536, 0).map(|d| d.capacity()), Some(73728));
    assert_eq!(spares.take(65536, 0), None);
    assert_eq!(spares.take(73730, 0), None);
    assert_eq!(spares.bytes, 73729);

    // Too large for the bound: dropped, and what is kept stays.
    spares.put(buffer(SPARE_BYTES + 1));
    spares.put(Vec::new());
    assert_eq!((spares.idle.len(), spares.bytes), (1, 73729));
    // Memory given back elsewhere takes these along at the next output.
    assert_eq!(spares.take(73729, 1), None);
    assert_eq!((spares.idle.len(), spares.bytes), (0, 0));
    // The oldest make room, by bytes and by count.
    for capacity in [4096, SPARE_BYTES - 4096, 8192] {
        spares.put(buffer(capacity));
    }
    assert_eq!((spares.idle.len(), spares.bytes), (1, 8192));
    spares.put(buffer(SPARE_BYTES));
    assert_eq!((spares.idle.len(), spares.bytes), (1, SPARE_BYTES));
    spares.put(buffer(1));
    assert_eq!((spares.idle.len(), spares.bytes), (1, 1));
    for _ in 0..2 * SPARE_COUNT {
        spares.put(buffer(4096));
    }
    assert_eq!((spares.idle.len(), spares.bytes), (SPARE_COUNT, SPARE_COUNT * 4096));
}

/// Decodes `source` through the cache on this worker, at the shard's limit.
fn decode(source: &[u8], size: usize, limit: usize) -> Arc<Vec<u8>> {
    let (request, key) = memory_request(source, size);
    match Miss(Some((key, limit))).serve(&request, SourceBytes::Memory(source)).unwrap() {
        Entry::Decoded(data) => data,
        _ => panic!("a valid stream is cached"),
    }
}

#[test]
fn evicted_outputs_are_reused_without_changing_what_is_decoded() {
    const CHILD: &str = "LARP_TEST_INFLATE_SPARES";
    if !alone(CHILD) {
        return;
    }
    let size = 65536;
    // Distinct full streams, then a short one, which must not show the
    // longer output that was in its buffer.
    let payload = |i: usize| -> Vec<u8> {
        (0..if i % 3 == 2 { size / 2 } else { size }).map(|at| (at * 7 + at / 251 + i) as u8).collect()
    };
    let mut reused = 0;
    for i in 0..96 {
        let expected = payload(i);
        let mut packed = vec![0; zlib_rs::compress_bound(expected.len())];
        let (stream, code) = zlib_rs::compress_slice(&mut packed, &expected, Default::default());
        assert_eq!(code, zlib_rs::ReturnCode::Ok);
        // One entry a shard: each insert into a used shard evicts one.
        let spare = SPARES.with_borrow(|spares| spares.idle.first().map(|data| data.as_ptr()));
        let data = decode(stream, size, size);
        assert_eq!(*data, expected);
        assert_eq!(data.capacity(), size);
        if let Some(spare) = spare {
            assert_eq!(data.as_ptr(), spare);
            reused += 1;
        }
        drop(data);
        // What this worker holds besides the cache is at most one eviction.
        assert!(spare_bytes().0 <= 1);
    }
    // Only the output after a shard's first has nothing to reuse.
    assert!(reused >= 95 - SHARDS, "{reused}");

    // A failed decode returns its buffer, not its bytes.
    let before = spare_bytes();
    let mut bad = compressed(size);
    *bad.last_mut().unwrap() ^= 1;
    let (request, bad_key) = memory_request(&bad, size);
    let entry = Miss(Some((bad_key, size))).serve(&request, SourceBytes::Memory(&bad)).unwrap();
    assert!(matches!(entry, Entry::Replay(_)));
    assert_eq!(spare_bytes().0, before.0.max(1));

    // Stored results take the same buffers and keep only their own prefix.
    let key = Key { size: size as u32, ..key(u64::MAX - 1) };
    Miss(Some((key, size))).remember_stored(&[0x31; 100]);
    assert_eq!(shard(&key).lock().unwrap().get(&key).unwrap().as_slice(), [0x31; 100]);

    // Pressure leaves nothing behind on this worker.
    release_decoded();
    assert_eq!(spare_bytes(), (0, 0));
}

#[test]
fn a_buffer_still_being_copied_is_never_reused() {
    const CHILD: &str = "LARP_TEST_INFLATE_SHARED";
    if !alone(CHILD) {
        return;
    }
    let size = 8192;
    let mut held = Vec::new();
    for i in 0..64u8 {
        let mut packed = vec![0; zlib_rs::compress_bound(size)];
        let (stream, _) = zlib_rs::compress_slice(&mut packed, &vec![i; size], Default::default());
        held.push(decode(stream, size, size));
        assert_eq!(spare_bytes(), (0, 0));
    }
    for (i, data) in held.iter().enumerate() {
        assert_eq!(data.as_slice(), vec![i as u8; size]);
    }
}

#[test]
fn a_spare_the_cache_would_refuse_is_not_spent_on_an_output() {
    SPARES.with_borrow_mut(|spares| {
        spares.releases = RELEASES.load(Relaxed);
        spares.put(Vec::with_capacity(9000));
    });
    assert!(take_spare(8192, 8999).is_none());
}

#[test]
fn only_verified_bytes_become_visible_in_reserved_output() {
    let mut input = compressed(4096);
    let mut data = Vec::with_capacity(8192);
    *input.last_mut().unwrap() ^= 1;
    assert_eq!(inflate_uninit(&input, &mut data, 8192), Err(INVALID_DATA));
    assert!(data.is_empty());
    *input.last_mut().unwrap() ^= 1;
    inflate_uninit(&input, &mut data, 8192).unwrap();
    assert_eq!(data, [0x33; 4096]);
}

#[test]
fn allocation_releases_once_and_retries_once_or_returns_oom() {
    let (request, _) = memory_request(b"test", 4096);
    for fail_again in [false, true] {
        let mut attempts = 0;
        let releases = std::cell::Cell::new(0);
        let result = allocate_output(&request, |data, size| {
            assert_eq!(releases.get(), attempts);
            attempts += 1;
            let fail = attempts == 1 || fail_again;
            data.try_reserve_exact(if fail { usize::MAX } else { size })
        }, || releases.set(releases.get() + 1));
        assert_eq!((attempts, releases.get()), (2, 1));
        if fail_again {
            assert_eq!(result.unwrap_err(), super::super::E_OUTOFMEMORY);
        } else {
            let data = result.unwrap();
            assert!(data.is_empty() && data.capacity() >= 4096);
        }
    }
    let data = allocate_output(&request, Vec::try_reserve_exact, || panic!("unneeded release")).unwrap();
    assert!(data.is_empty() && data.capacity() >= 4096);
}

#[test]
fn full_referenced_sweep_releases_last_arcs_after_unlock_and_charges_capacity() {
    let bucket = Mutex::new(Shard::default());
    let mut retired = Vec::new();
    let mut weak = Vec::new();
    let budget = MAX_ENTRIES * 8;
    for i in 0..MAX_ENTRIES as u64 {
        let value = Arc::new(vec![3; 8]);
        weak.push(Arc::downgrade(&value));
        insert_and_collect(&bucket, key(i), &value, budget, &mut retired);
        bucket.lock().unwrap().get(&key(i)).unwrap();
    }
    let active = weak[1].upgrade().unwrap();
    let mut bytes = Vec::with_capacity(budget);
    bytes.push(7);
    let decoded = Arc::new(bytes);
    insert_and_collect(&bucket, key(9000), &decoded, budget, &mut retired);
    assert_eq!(retired.len(), MAX_ENTRIES);
    assert_eq!(Arc::strong_count(&retired[0]), 1);
    assert!(weak.iter().all(|w| w.upgrade().is_some()));
    {
        let shard = bucket.try_lock().expect("shard unlocked before releasing evictions");
        assert_eq!((shard.used, shard.order.len(), shard.data.len()), (budget, 1, 1));
    }
    retired.clear();
    assert!(weak[0].upgrade().is_none());
    assert_eq!(Arc::strong_count(&active), 1);
    assert_eq!(active.as_slice(), &[3; 8]);
    drop(active);
    assert!(weak.iter().all(|w| w.upgrade().is_none()));
    // A duplicate cannot evict the winner, even with a full budget.
    insert_and_collect(&bucket, key(9000), &Arc::new(vec![9; 8]), budget, &mut retired);
    assert!(retired.is_empty());
    assert!(Arc::ptr_eq(&bucket.lock().unwrap().get(&key(9000)).unwrap(), &decoded));
}

#[test]
fn racing_decodes_publish_only_one_value() {
    let bucket = Mutex::new(Shard::default());
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for i in 0..4 {
            let (bucket, start) = (&bucket, &start);
            scope.spawn(move || {
                let value = Arc::new(vec![i; 8]);
                start.wait();
                insert_and_collect(bucket, key(0), &value, 8, &mut Vec::new());
                assert_eq!(value.as_slice(), &[i; 8]);
            });
        }
    });
    let shard = bucket.lock().unwrap();
    assert_eq!((shard.used, shard.order.len(), shard.data.len()), (8, 1, 1));
}

/// Whether this is the test's own process, where the process-wide cache is
/// its alone. Otherwise runs it there: clearing or filling the cache must
/// not race the cache hit tests.
fn alone(child: &str) -> bool {
    if std::env::var_os(child).is_some() {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
        .env(child, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed;"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[test]
fn pressure_releases_cache_ownership_but_keeps_active_copies() {
    if !alone("LARP_TEST_DSTORAGE_PRESSURE") {
        return;
    }

    let bucket = shard(&key(0));
    let mut cache = bucket.lock().unwrap();
    cache.insert(key(0), Arc::new(vec![7; 8]), 16, &mut Vec::new());
    cache.insert(key(1), Arc::new(vec![9; 8]), 16, &mut Vec::new());
    let active = cache.get(&key(0)).unwrap();
    let idle = Arc::downgrade(&cache.get(&key(1)).unwrap());
    drop(cache);

    release_decoded();
    assert!(idle.upgrade().is_none());
    assert_eq!(Arc::strong_count(&active), 1);
    assert_eq!(active.as_slice(), &[7; 8]);
    let mut cache = bucket.lock().unwrap();
    assert_eq!((cache.used, cache.order.len(), cache.data.len()), (0, 0, 0));
    cache.insert(key(0), Arc::new(vec![3; 8]), 8, &mut Vec::new());
    assert_eq!(cache.get(&key(0)).unwrap().as_slice(), &[3; 8]);
}

#[test]
fn clock_keeps_hot_entries_and_active_copies_survive_eviction() {
    let mut cache = Shard::default();
    for i in 0..2 {
        cache.insert(key(i), Arc::new(vec![i as u8; 8]), 16, &mut Vec::new());
    }
    let hold = cache.get(&key(0)).unwrap();
    cache.insert(key(2), Arc::new(vec![2; 8]), 16, &mut Vec::new());
    assert!(cache.get(&key(1)).is_none());
    assert!(cache.get(&key(0)).is_some());
    for i in 3..9 {
        cache.insert(key(i), Arc::new(vec![i as u8; 8]), 16, &mut Vec::new());
    }
    assert_eq!(hold.as_slice(), &[0; 8]);
    assert_eq!(cache.used, 16);
}
#[test]
fn concurrent_misses_cannot_double_charge_or_override_a_value() {
    let mut cache = Shard::default();
    for _ in 0..4 {
        cache.insert(key(1), Arc::new(vec![3; 8]), 8, &mut Vec::new());
    }
    assert_eq!((cache.used, cache.order.len()), (8, 1));
    assert!(cache.get(&key(2)).is_none());
    assert!(cache.get(&Key { size: 7, ..key(1) }).is_none());
    cache.insert(key(3), Arc::new(vec![0; 9]), 8, &mut Vec::new());
    assert!(cache.get(&key(1)).is_some());
    assert_eq!(budget_mb(Some(8)), 0);
}

#[test]
fn short_archive_trailer_requires_checksum_and_exact_length() {
    // zlib-compressed 4096 x 'A'.
    let data = [
        120, 156, 237, 193, 1, 13, 0, 0, 0, 194, 160, 108, 239, 95, 202, 30, 14, 40, 0, 0, 0,
        160, 115, 3, 255, 173, 16, 61,
    ];
    for missing in 1..=5 {
        let (head, tail) = data.split_at(data.len() - missing);
        let mut out = vec![0; 4096];
        let result = finish_record(&mut head.to_vec(), &mut out, tail);
        if missing == 5 {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap(), 4096);
            assert!(out.iter().all(|&b| b == b'A'));
        }
        assert!(finish_record(&mut head.to_vec(), &mut out, &[0; 4]).is_err());
        assert!(finish_record(&mut head.to_vec(), &mut [0; 4097], tail).is_err());
    }
}

#[test]
fn oversized_retry_is_skipped_before_rereading_or_writing() {
    let mut oversized = vec![0xa5; MAX_RECORD_BYTES + 1];
    let mut small = [0x33; 16];
    assert_eq!(
        retry_archive(&small, &mut oversized, None, 0, None, |_, _| panic!("unexpected reread")),
        Err("record size outside archive retry limits")
    );
    assert_eq!(
        retry_archive(&oversized, &mut small, None, 0, None, |_, _| panic!("unexpected reread")),
        Err("record size outside archive retry limits")
    );
    assert!(oversized.iter().all(|&b| b == 0xa5));
    assert_eq!(small, [0x33; 16]);

    oversized.truncate(MAX_RECORD_BYTES);
    assert_eq!(
        finish_record(&mut oversized, &mut small, &[0; 4]),
        Err(RetryError::Other("record size outside archive retry limits"))
    );
    assert_eq!(oversized.len(), MAX_RECORD_BYTES);
}

#[test]
fn file_retry_requires_a_complete_valid_stream() {
    let good = [
        120, 156, 237, 193, 1, 13, 0, 0, 0, 194, 160, 108, 239, 95, 202, 30, 14, 40, 0, 0, 0,
        160, 115, 3, 255, 173, 16, 61,
    ];
    let mut bad = good;
    bad[27] ^= 1;
    let mut output = vec![0; 8192];
    assert!(super::super::inflate(&bad, &mut output).is_err());
    let retry = retry_archive(&bad, &mut output, None, 123, None, |buf, _| {
        buf.copy_from_slice(&bad);
        Ok(())
    });
    assert_eq!(retry, Err("incorrect data check"));
    output.fill(0xa5);
    let n = retry_archive(&bad, &mut output, Some("test.rpf"), 123, None, |buf, _| {
        buf.copy_from_slice(&good);
        Ok(())
    })
    .unwrap();
    assert_eq!(n, 4096);
    assert_eq!(&output[..n], &[0x41; 4096]);
    assert!(output[n..].iter().all(|&b| b == 0xa5));
}

#[test]
fn zero_record_diagnosis_requires_two_complete_identical_reads() {
    let zeros = [0; 32];
    let mut damaged = zeros;
    damaged[31] = 1;
    let mut out = [0xa5; 4096];
    let raw = |bytes: &[u8]| super::super::inflate_zlib(bytes, &mut [0; 4096]).unwrap_err();
    for (first, second, expected) in [
        (zeros, zeros, "archive record was all zeros on both reads"),
        (damaged, zeros, raw(&zeros)),
        (zeros, damaged, raw(&damaged)),
        (damaged, damaged, raw(&damaged)),
    ] {
        let result = retry_archive(&first, &mut out, None, 0, None, |buf, _| {
            buf.copy_from_slice(&second);
            Ok(())
        });
        assert_eq!(result, Err(expected));
        assert_eq!(out, [0xa5; 4096]);
    }
    assert_eq!(
        retry_archive(&[], &mut out, None, 0, None, |_, _| panic!("unexpected reread")),
        Err("record size outside archive retry limits")
    );
    assert_eq!(
        retry_archive(&zeros, &mut out, None, 0, None, |_, _| Err((8, INVALID_DATA))),
        Err("archive retry read failed")
    );
    // Exercise the dispatcher with caching disabled and enabled.
    archive(&zeros, 0, 4096, Err(INVALID_DATA));
}

#[test]
fn zero_record_diagnosis_excludes_trailer_bytes_and_preserves_io_errors() {
    let mut out = vec![0xa5; 65536];
    for fail_trailer in [false, true] {
        let read = |buf: &mut [u8], at| {
            if at == 0 {
                buf.fill(0);
            } else {
                assert_eq!(at, 32);
                if fail_trailer {
                    return Err((0, INVALID_DATA));
                }
                buf.fill(1);
            }
            Ok(())
        };
        let result = retry_archive(&[0; 32], &mut out, Some("test.rpf"), 0, Some(36), read);
        let why = if fail_trailer {
            "archive retry read failed"
        } else {
            "archive record was all zeros on both reads"
        };
        assert_eq!(result, Err(why));
        assert!(out.iter().all(|&b| b == 0xa5));
    }
}

#[test]
fn failed_reread_never_uses_a_partial_record_or_replaces_the_first_writes() {
    let mut record = compressed(65536);
    let mut out = vec![0xa5; 65536];
    let mut calls = 0;
    let result = retry_archive(&record, &mut out, Some("test.rpf"), 123, Some(4096), |buf, at| {
        calls += 1;
        assert_eq!(at, 123);
        buf[..8].copy_from_slice(&record[..8]);
        Err((8, INVALID_DATA))
    });
    assert_eq!(result, Err("archive retry read failed"));
    assert_eq!(calls, 1);
    assert!(out.iter().all(|&b| b == 0xa5));

    // A different, damaged reread can itself produce all 64 KiB before
    // failing its checksum. None of those writes should escape.
    *record.last_mut().unwrap() ^= 1;
    let result = retry_archive(
        &vec![0; record.len()],
        &mut out,
        Some("test.rpf"),
        123,
        Some(4096),
        |buf, at| {
            if at == 123 {
                buf.copy_from_slice(&record);
            } else {
                assert_eq!(at, 123 + record.len() as u64);
                buf.fill(0);
            }
            Ok(())
        },
    );
    assert!(result.is_err());
    assert!(out.iter().all(|&b| b == 0xa5));
}

#[test]
fn repeated_decode_matches_bytes_and_never_reuses_a_mutated_memory_source() {
    fn serve_with_limit(request: &Request, limit: usize) -> Option<Result<Entry<'_>, HRESULT>> {
        match lookup_with_limit(request, limit) {
            Lookup::Hit(bytes) => Some(Ok(Entry::Decoded(bytes))),
            Lookup::Miss(miss) => Some(super::super::unpacked_source(request, 0)
                .and_then(|source| miss.serve(request, source))),
            Lookup::Direct => None,
        }
    }

    // Two equal-size compressed streams at the same address, shorter than
    // the destination. A cache hit must not change either written length.
    let mut src: [u8; 28] = [
        120, 156, 237, 193, 1, 13, 0, 0, 0, 194, 160, 108, 239, 95, 202, 30, 14, 40, 0, 0, 0,
        160, 115, 3, 255, 173, 16, 61,
    ];
    let mut req = Request {
        options: ZLIB | MEMORY_SOURCE,
        source: src.as_ptr().cast(),
        offset: 0,
        source_size: src.len() as u32,
        destination_size: 8192,
        intermediate_size: 0,
        destination: std::ptr::null_mut(),
        _page_offset: 0,
        tag: 0,
        name: std::ptr::null(),
    };
    assert!(matches!(serve_with_limit(&req, 0), Some(Ok(Entry::Uncached(_)))));
    let decoded = |r: &Request| match serve_with_limit(r, MIB).unwrap().unwrap() {
        Entry::Decoded(bytes) => bytes,
        Entry::Uncached(_) => panic!("cacheable stream unexpectedly bypassed the cache"),
        Entry::Replay(_) => panic!("valid stream unexpectedly failed"),
    };
    let first = decoded(&req);
    let again = decoded(&req);
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(first.as_slice(), &[0x41; 4096]);
    src.copy_from_slice(&[
        120, 156, 237, 193, 1, 13, 0, 0, 0, 194, 160, 110, 239, 31, 202, 30, 14, 40, 0, 0, 0,
        160, 115, 3, 15, 60, 32, 61,
    ]);
    req.source = src.as_ptr().cast();
    let changed = decoded(&req);
    assert_eq!(changed.as_slice(), &[0x42; 4096]);
    req.options |= super::super::BCPACK;
    assert!(serve_with_limit(&req, MIB).is_none());
}

#[test]
fn source_ranges_and_output_limits_distinguish_entries() {
    let original = key(1);
    let mut other = original;
    if let Source::File { ref mut offset, .. } = other.source {
        *offset = 65536;
    }
    assert_ne!(original, other);
    if let Source::File {
        ref mut offset,
        ref mut bytes,
        ..
    } = other.source
    {
        *offset = 0;
        *bytes += 1;
    }
    assert_ne!(original, other);
    assert_ne!(original, key(2));
}
