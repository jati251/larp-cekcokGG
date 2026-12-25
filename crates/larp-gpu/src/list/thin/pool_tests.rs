use super::*;

#[test]
fn the_pool_keeps_at_most_its_bytes() {
    let mut pool = Pool::new();
    // 1,024 streams grown to the most a stream may be kept at: 48 MiB
    // without the ceiling.
    for _ in 0..1024 {
        pool.keep(&mut Vec::with_capacity(16 * CHUNK));
    }
    assert!(pool.bytes <= POOL_BYTES, "{} bytes kept", pool.bytes);
    assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
    // Bigger than a stream is kept at: freed.
    let before = pool.streams.len();
    let mut pool2 = Pool::new();
    pool2.keep(&mut Vec::with_capacity(16 * CHUNK + 1));
    assert!(pool2.streams.is_empty() && pool2.bytes == 0);
    // Taking gives the bytes back, and room for another.
    let mut s = pool.take().expect("a stream kept");
    assert!(s.is_empty());
    assert_eq!(pool.streams.len(), before - 1);
    assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
    pool.keep(&mut s);
    assert_eq!(pool.streams.len(), before);
    assert!(pool.bytes <= POOL_BYTES);
}

#[test]
fn only_accepted_streams_transfer_their_storage() {
    let mut pool = Pool::new();
    let mut oversized = vec![7; 16 * CHUNK + 1];
    pool.keep(&mut oversized);
    assert_eq!(oversized.len(), 16 * CHUNK + 1);

    let mut reused = vec![9; CHUNK];
    let storage = reused.as_ptr();
    pool.keep(&mut reused);
    assert_eq!(reused.capacity(), 0);
    let buffer = pool.take().unwrap();
    assert_eq!(buffer.as_ptr(), storage);
    assert!(buffer.is_empty());
    assert_eq!(pool.bytes, 0);
}

#[test]
fn streams_fill_local_slots_before_the_shared_pool_and_skip_oversized_buffers() {
    std::thread::spawn(|| {
        let mut streams = vec![vec![1; 16 * CHUNK + 1], vec![2; CHUNK]];
        let first = streams[1].as_ptr();
        streams.extend((1..TLS_WORDS_MAX).map(|_| vec![3; CHUNK]));
        let shared = Mutex::new(Pool::new());
        let a = vec![4; CHUNK];
        let b = vec![5; 2 * CHUNK];
        let storage = [a.as_ptr(), b.as_ptr()];
        let bytes = (a.capacity() + b.capacity()) * 8;
        streams.extend([a, vec![6; 16 * CHUNK + 1], b]);

        give_back_to(streams, &shared);
        TLS_WORDS.with_borrow(|local| {
            assert_eq!(local.len(), TLS_WORDS_MAX);
            assert_eq!(local[0].as_ptr(), first);
            assert!(local.iter().all(Vec::is_empty));
        });
        let mut pool = shared.into_inner().unwrap();
        assert_eq!(pool.streams.len(), 2);
        assert_eq!(pool.bytes, bytes);
        for ptr in storage.into_iter().rev() {
            let stream = pool.take().unwrap();
            assert!(stream.is_empty());
            assert_eq!(stream.as_ptr(), ptr);
        }
        assert_eq!(pool.bytes, 0);
    })
    .join()
    .unwrap();
}

#[test]
fn streams_of_the_usual_size_are_kept_as_before() {
    let mut pool = Pool::new();
    for _ in 0..2000 {
        pool.keep(&mut Vec::with_capacity(chunk() + 256));
    }
    // The count, not the bytes, is what stops them (5 MiB < 8 MiB).
    assert_eq!(pool.streams.len(), 1024);
    let mut extra = vec![42; CHUNK];
    pool.keep(&mut extra);
    assert_eq!(extra.len(), CHUNK);
    assert!(pool.bytes <= POOL_BYTES);
    while pool.take().is_some() {}
    assert_eq!(pool.bytes, 0);
}
