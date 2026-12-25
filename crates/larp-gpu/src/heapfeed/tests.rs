use super::*;

#[test]
fn card_reads_before_the_first_flip_are_conservative_except_for_empty_reads() {
    assert!(!touches_cards_own(u64::MAX, 0));
    assert!(touches_cards_own(100, 4));
    assert!(touches_card_ranges(100, 4, &[]));
}

#[test]
fn card_reads_use_half_open_ranges_and_reject_overflow() {
    let ranges = &[(100, 200), (300, 400)];
    assert!(!touches_card_ranges(220, 16, ranges));
    assert!(!touches_card_ranges(96, 4, ranges));
    assert!(!touches_card_ranges(200, 4, ranges));
    assert!(touches_card_ranges(96, 5, ranges));
    assert!(touches_card_ranges(199, 4, ranges));
    assert!(touches_card_ranges(320, 16, ranges));
    assert!(touches_card_ranges(u64::MAX - 1, 2, ranges));
    assert!(touches_card_ranges(u64::MAX, 1, ranges));
}

#[test]
fn mapped_first_fill_tracks_submissions_before_heap_publication() {
    let heap = OnceLock::new();
    assert!(!track_heap_cuts(false, &heap));
    let mut cut = 0;
    if track_heap_cuts(true, &heap) {
        cut = 1;
    }
    let executed = 1;
    let mapped = first_fill(Some(0), 0, cut != executed, || Err("unexpected staging"));
    assert_eq!(mapped, Ok(true));
}

#[test]
fn mapped_first_fill_stages_again_if_an_announcement_or_cut_intervened() {
    let mut staged = Vec::new();
    let mut title = 1;
    let snapshot = Some(4);
    let mut try_fill = |version, announcements, post_cut, data| {
        first_fill(version, announcements, post_cut, || {
            staged.push(data);
            Ok::<_, ()>(())
        })
    };
    assert_eq!(try_fill(snapshot, 4, false, title), Ok(true));
    title = 2;
    assert_eq!(try_fill(snapshot, 5, false, title), Ok(false));
    assert_eq!(try_fill(Some(5), 5, true, title), Ok(false));
    assert_eq!(try_fill(None, 5, false, title), Ok(false));
    assert_eq!(staged, [2, 2, 2]);
    assert_eq!(first_fill(snapshot, 5, false, || Err("need staging")), Err("need staging"));
}

fn old_outside(from: usize, to: usize, skip: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = from;
    for &(a, b) in skip.iter().filter(|&&(a, b)| a < to && b > from) {
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
    }
    if at < to {
        out.push((at, to));
    }
    out
}

#[test]
fn outside_stack_first_matches_reference_and_avoids_heap_alloc() {
    // Common no-overlap fast path: 0 heap allocation.
    let skip = [(0x1000, 0x2000), (0x5000, 0x6000)];
    let pieces = outside(0x2000, 0x5000, &skip);
    assert_eq!(pieces.spilled.capacity(), 0);
    assert_eq!(pieces.into_iter().collect::<Vec<_>>(), vec![(0x2000, 0x5000)]);

    // Empty range or fully skipped range.
    assert!(outside(0x1200, 0x1800, &skip).into_iter().collect::<Vec<_>>().is_empty());
    assert!(outside(0x3000, 0x3000, &skip).into_iter().collect::<Vec<_>>().is_empty());

    // Spill past OUTSIDE_INLINE (7 disjoint pieces).
    let many_skip: Vec<(usize, usize)> = (0..6).map(|i| (100 + i * 20, 110 + i * 20)).collect();
    let got: Vec<_> = outside(90, 230, &many_skip).into_iter().collect();
    let expected = old_outside(90, 230, &many_skip);
    assert_eq!(got, expected);
    assert_eq!(got.len(), 7);

    // Randomized equivalence over 500 cases.
    let mut seed = 0xCAFE_BABE_1357_2468u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..500 {
        let mut skip = Vec::new();
        let mut cur = (next() % 40) as usize;
        let n = (next() % 10) as usize;
        for _ in 0..n {
            let len = 1 + (next() % 20) as usize;
            skip.push((cur, cur + len));
            cur += len + 1 + (next() % 20) as usize;
        }
        let from = (next() % 250) as usize;
        let to = from + (next() % 200) as usize;
        let pieces = outside(from, to, &skip);
        let got: Vec<_> = pieces.iter().copied().collect();
        let got_into: Vec<_> = pieces.into_iter().collect();
        let expected = old_outside(from, to, &skip);
        assert_eq!(got, expected, "from={from} to={to} skip={skip:?}");
        assert_eq!(got_into, expected);
    }
}

#[test]
fn coalesce_span_merges_only_contiguous_arena_copies_and_tracks_pieces() {
    // Touching arena cuts merge cleanly.
    assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, 1, Some(0), 256, 1280, 512), Some(768));
    // Non-16-aligned previous length -> next staging cut padded, offset does not touch -> no merge.
    assert_eq!(can_coalesce_span(Some(0), 0, 1024, 20, 1, Some(0), 32, 1044, 16), None);
    // Destination gap -> no merge (never overwrites gap bytes).
    assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, 1, Some(0), 256, 1280 + 64, 256), None);
    // Overlapping / out-of-order destination -> no merge.
    assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, 1, Some(0), 256, 1024, 256), None);
    // Different staging arena -> no merge.
    assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, 1, Some(1), 256, 1280, 256), None);
    // Standalone upload buffer (`arena: None`) -> never merged (each must retire separately).
    assert_eq!(can_coalesce_span(None, 0, 1024, 256, 1, None, 256, 1280, 256), None);
    // Piece count saturation guard.
    assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, u32::MAX, Some(0), 256, 1280, 256), None);

    // Simulate a stream of cuts and verify total `pieces` equals total cuts (preserving Staging::waiting).
    struct FakeQueued {
        arena: Option<usize>,
        offset: u64,
        at: u64,
        len: u64,
        pieces: u32,
    }
    let mut q: Vec<FakeQueued> = Vec::new();
    let mut staging_offset = 0u64;
    let mut total_cuts = 0u32;
    for i in 0..200u64 {
        let len: u64 = if i % 11 == 0 { 20 } else { 256 };
        let at = if i % 25 == 0 { i * 1024 } else { q.last().map_or(0, |p| p.at + p.len) };
        let offset = staging_offset;
        staging_offset += len.next_multiple_of(16);
        total_cuts += 1;
        if let Some(prev) = q.last_mut()
            && let Some(merged_len) =
                can_coalesce_span(prev.arena, prev.offset, prev.at, prev.len, prev.pieces, Some(0), offset, at, len)
        {
            prev.len = merged_len;
            prev.pieces += 1;
        } else {
            q.push(FakeQueued { arena: Some(0), offset, at, len, pieces: 1 });
        }
    }
    assert!(q.len() < 40, "expected substantial coalescing, got {} entries from 200 cuts", q.len());
    assert_eq!(q.iter().map(|e| e.pieces).sum::<u32>(), total_cuts);
}

#[test]
fn staging_taken_decremented_once_per_coalesced_cut() {
    // Mirrors `Staging::cut_current` (+1 waiting per cut) and `Staging::taken`
    // (-1 waiting per call) across 2 arenas plus standalone (`arena: None`) cuts,
    // exercising the exact `take_queued_pieces` drain helper used by `send`.
    struct Entry {
        arena: Option<usize>,
        offset: u64,
        at: u64,
        len: u64,
        pieces: u32,
    }

    let mut waiting = [0u32; 2];
    let mut cuts_per_arena = [0u32; 2];
    let mut standalone_cuts = 0u32;
    let mut arena_off = [0u64; 2];
    let mut queued: Vec<Entry> = Vec::new();

    let mut push_cut = |arena: Option<usize>, at: u64, len: u64| {
        let offset = match arena {
            Some(i) => {
                waiting[i] += 1;
                cuts_per_arena[i] += 1;
                let off = arena_off[i];
                arena_off[i] += len.max(1).next_multiple_of(16);
                off
            }
            None => {
                standalone_cuts += 1;
                0
            }
        };
        if let Some(prev) = queued.last_mut()
            && let Some(merged_len) =
                can_coalesce_span(prev.arena, prev.offset, prev.at, prev.len, prev.pieces, arena, offset, at, len)
        {
            prev.len = merged_len;
            prev.pieces += 1;
        } else {
            queued.push(Entry { arena, offset, at, len, pieces: 1 });
        }
    };

    // 5 contiguous cuts in arena 0 -> coalesced into 1 entry with pieces == 5.
    for i in 0..5u64 {
        push_cut(Some(0), 0x1000 + i * 256, 256);
    }
    // Standalone cut (`arena: None`) -> never merges.
    push_cut(None, 0x1500, 256);
    // 4 contiguous cuts in arena 1 -> coalesced into 1 entry with pieces == 4.
    for i in 0..4u64 {
        push_cut(Some(1), 0x4000 + i * 512, 512);
    }
    // Non-16-aligned tail merges into the preceding aligned run, while the cut
    // AFTER it (offset padded to 16 bytes) does NOT merge across the 12-byte pad.
    push_cut(Some(1), 0x4800, 20);
    push_cut(Some(1), 0x4814, 64);

    assert_eq!(queued.len(), 4);
    assert_eq!(queued[0].pieces, 5);
    assert_eq!(queued[1].pieces, 1);
    assert_eq!(queued[2].pieces, 5);
    assert_eq!(queued[3].pieces, 1);
    assert_eq!(waiting, [5, 6]);

    let mut taken_per_arena = [0u32; 2];
    let mut taken_none = 0u32;
    take_queued_pieces(
        &queued,
        |e| (e.arena, e.pieces),
        |arena| match arena {
            Some(i) => {
                assert!(waiting[i] > 0, "Staging::taken underflow on arena {i}");
                waiting[i] -= 1;
                taken_per_arena[i] += 1;
            }
            None => taken_none += 1,
        },
    );
    assert_eq!(waiting, [0, 0]);
    assert_eq!(taken_per_arena, cuts_per_arena);
    assert_eq!(taken_none, standalone_cuts);
}

#[test]
fn queued_mirror_concurrent_append_and_drain_never_hides_nonempty_queue() {
    use std::sync::atomic::AtomicUsize;

    // Mirrors the exact `FEED` + `QUEUED` protocol:
    // - Producers hold mutex, either coalesce into `last_mut()` or push and
    //   set `flag.store(true, Release)` only when transitioning empty -> non-empty.
    // - Drainers gate on `flag.load(Acquire)`, take mutex, store `flag.store(false, Release)`,
    //   and drain via `mem::take`.
    struct MockFeed {
        flag: AtomicBool,
        queue: Mutex<Vec<(u64, u64, u32)>>, // (at, len, pieces)
    }

    let feed = Arc::new(MockFeed { flag: AtomicBool::new(false), queue: Mutex::new(Vec::new()) });
    let stop = Arc::new(AtomicBool::new(false));
    let drained_pieces = Arc::new(AtomicUsize::new(0));

    const PRODUCERS: usize = 4;
    const ITEMS_PER_PRODUCER: usize = 4_000;

    let mut consumers = Vec::new();
    for _ in 0..2 {
        let f = Arc::clone(&feed);
        let stop = Arc::clone(&stop);
        let drained = Arc::clone(&drained_pieces);
        consumers.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                if f.flag.load(Ordering::Acquire) {
                    let batch = {
                        let mut q = f.queue.lock().unwrap();
                        f.flag.store(false, Ordering::Release);
                        if q.is_empty() {
                            continue;
                        }
                        std::mem::take(&mut *q)
                    };
                    let pieces: usize = batch.iter().map(|&(_, _, p)| p as usize).sum();
                    drained.fetch_add(pieces, Ordering::Relaxed);
                } else {
                    std::thread::yield_now();
                }
            }
        }));
    }

    let mut producers = Vec::new();
    for tid in 0..PRODUCERS {
        let f = Arc::clone(&feed);
        producers.push(std::thread::spawn(move || {
            for i in 0..ITEMS_PER_PRODUCER {
                let mut q = f.queue.lock().unwrap();
                let at = ((tid * ITEMS_PER_PRODUCER + i) as u64) * 256;
                // Exercise both the coalescing branch (no flag write) and the empty -> non-empty branch.
                if let Some(prev) = q.last_mut()
                    && prev.0 + prev.1 == at
                {
                    prev.1 += 256;
                    prev.2 += 1;
                } else {
                    let was_empty = q.is_empty();
                    q.push((at, 256, 1));
                    if was_empty {
                        f.flag.store(true, Ordering::Release);
                    }
                }
            }
        }));
    }

    for p in producers {
        p.join().unwrap();
    }
    stop.store(true, Ordering::Release);
    for c in consumers {
        c.join().unwrap();
    }

    // One final check using ONLY the `QUEUED` mirror: if anything remained in the queue,
    // `flag` MUST be true (never hidden behind `false`).
    if feed.flag.load(Ordering::Acquire) {
        let batch = {
            let mut q = feed.queue.lock().unwrap();
            feed.flag.store(false, Ordering::Release);
            std::mem::take(&mut *q)
        };
        let pieces: usize = batch.iter().map(|&(_, _, p)| p as usize).sum();
        drained_pieces.fetch_add(pieces, Ordering::Relaxed);
    }

    assert!(
        feed.queue.lock().unwrap().is_empty(),
        "non-empty queue was hidden behind QUEUED == false"
    );
    assert!(!feed.flag.load(Ordering::Acquire));
    assert_eq!(drained_pieces.load(Ordering::Relaxed), PRODUCERS * ITEMS_PER_PRODUCER);
}

#[test]
#[ignore = "manual release benchmark"]
fn benchmark_heapfeed_outside_and_coalesce() {
    use std::hint::black_box;
    use std::time::Instant;

    // 1. outside() on 4 cards_own ranges x 2,000,000 announcements.
    const ANNOUNCE: usize = 2_000_000;
    let skip = [(0x10_0000, 0x20_0000), (0x40_0000, 0x50_0000), (0x80_0000, 0x90_0000), (0xC0_0000, 0xD0_0000)];
    let ranges = [(0x25_0000, 0x25_1000), (0x35_0000, 0x45_0000), (0x01_0000, 0x02_0000), (0xE0_0000, 0xE1_0000)];

    let t0 = Instant::now();
    let mut old_bytes = 0usize;
    for i in 0..ANNOUNCE {
        let (from, to) = ranges[i & 3];
        for (a, b) in old_outside(black_box(from), black_box(to), black_box(&skip)) {
            old_bytes += b - a;
        }
    }
    let old_outside_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let mut new_bytes = 0usize;
    for i in 0..ANNOUNCE {
        let (from, to) = ranges[i & 3];
        for (a, b) in outside(black_box(from), black_box(to), black_box(&skip)) {
            new_bytes += b - a;
        }
    }
    let new_outside_ms = t1.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(old_bytes, new_bytes);

    println!(
        "heapfeed outside() ({ANNOUNCE} announcements, 4 cards_own ranges): old={old_outside_ms:.2} ms -> new={new_outside_ms:.2} ms ({:.2}x)",
        old_outside_ms / new_outside_ms
    );
}

#[derive(Clone, Copy, Debug)]
struct Card {
    seq: u64,
    at: usize,
    len: usize,
    value: u8,
}

fn apply(card: &mut [u8], copies: &[Card]) {
    for c in copies {
        card[c.at..c.at + c.len].fill(c.value);
    }
}

#[test]
fn copies_from_separate_shards_reach_the_card_in_the_order_they_were_numbered() {
    let steps: [(usize, usize, usize); 12] = [
        (1, 0, 32),
        (2, 8, 16),
        (0, 4, 8),
        (3, 0, 4),
        (1, 12, 8),
        (2, 0, 64),
        (3, 30, 10),
        (0, 16, 16),
        (1, 31, 1),
        (3, 2, 4),
        (2, 40, 8),
        (1, 44, 20),
    ];
    let mut queues: [Vec<Card>; 4] = Default::default();
    let mut in_order = Vec::new();
    for (step, &(queue, at, len)) in steps.iter().enumerate() {
        let c = Card { seq: next_seq(), at, len, value: step as u8 + 1 };
        queues[queue].push(c);
        in_order.push(c);
    }

    let mut expected = [0u8; 64];
    apply(&mut expected, &in_order);

    let [feed, a, b, c] = queues;
    let mut unmerged = feed.clone();
    unmerged.extend(a.iter().chain(&b).chain(&c).copied());
    let mut naive = [0u8; 64];
    apply(&mut naive, &unmerged);
    assert_ne!(naive, expected, "the steps must overlap so that the order shows");

    let mut drained = feed;
    merge_in_seq(&mut drained, [a, b, c], |c| c.seq);
    assert_eq!(drained.len(), steps.len());
    assert!(drained.windows(2).all(|w| w[0].seq < w[1].seq));
    let values: Vec<u8> = drained.iter().map(|c| c.value).collect();
    assert_eq!(values, (1..=steps.len() as u8).collect::<Vec<_>>());
    let mut card = [0u8; 64];
    apply(&mut card, &drained);
    assert_eq!(card, expected);
}

#[derive(Clone, Debug)]
struct Run {
    seq: u64,
    at: usize,
    bytes: Vec<u8>,
}

fn queue_run(queue: &mut Vec<Run>, seq: u64, at: usize, bytes: &[u8]) -> bool {
    let merged = merge_if_next(queue, seq, |r| r.seq, |prev| {
        if prev.at + prev.bytes.len() == at {
            prev.bytes.extend_from_slice(bytes);
            true
        } else {
            false
        }
    });
    if !merged {
        queue.push(Run { seq, at, bytes: bytes.to_vec() });
    }
    merged
}

#[test]
fn a_merge_never_puts_a_copy_ahead_of_one_numbered_before_it() {
    for c_first in [true, false] {
        let mut one = Vec::new();
        let mut two = Vec::new();
        let a = 0;
        assert!(!queue_run(&mut one, a, 0, &[1; 8]));
        let (c, b) = if c_first { (1, 2) } else { (2, 1) };
        assert!(!queue_run(&mut two, b, 8, &[2; 8]));
        assert_eq!(queue_run(&mut one, c, 8, &[3; 8]), c_first, "C merges into A only when numbered next after it");

        let mut drained = one;
        merge_in_seq(&mut drained, [two], |r| r.seq);
        assert!(drained.windows(2).all(|w| w[0].seq < w[1].seq));
        let mut card = [0u8; 16];
        for r in &drained {
            card[r.at..r.at + r.bytes.len()].copy_from_slice(&r.bytes);
        }
        let last = if c_first { 2 } else { 3 };
        assert_eq!(card[..8], [1; 8]);
        assert_eq!(card[8..], [last; 8], "c_first {c_first}: the copy numbered last must win");
    }
}

#[test]
fn copies_numbered_under_shard_locks_on_many_threads_merge_into_one_order() {
    const THREADS: usize = 8;
    const EACH: usize = 2_000;
    let shards: Vec<Mutex<Vec<(Card, usize, usize)>>> = (0..THREADS / 2).map(|_| Mutex::new(Vec::new())).collect();
    std::thread::scope(|s| {
        for t in 0..THREADS {
            let shard = &shards[t % shards.len()];
            s.spawn(move || {
                for i in 0..EACH {
                    let mut q = shard.lock().unwrap();
                    let c = Card { seq: next_seq(), at: (i % 7) * 2, len: 8, value: (t * 31 + i) as u8 };
                    q.push((c, t, i));
                }
            });
        }
    });
    let mut queues: Vec<Vec<(Card, usize, usize)>> = shards.into_iter().map(|m| m.into_inner().unwrap()).collect();
    let mut drained = queues.remove(0);
    merge_in_seq(&mut drained, queues, |x| x.0.seq);

    assert_eq!(drained.len(), THREADS * EACH);
    assert!(drained.windows(2).all(|w| w[0].0.seq < w[1].0.seq));
    let mut next = [0usize; THREADS];
    for &(_, t, i) in &drained {
        assert_eq!(i, next[t], "thread {t}'s copies out of its own order");
        next[t] += 1;
    }
    let copies: Vec<Card> = drained.iter().map(|x| x.0).collect();
    let mut card = [0u8; 24];
    apply(&mut card, &copies);
    for (byte, &got) in card.iter().enumerate() {
        let last = copies.iter().filter(|c| (c.at..c.at + c.len).contains(&byte)).max_by_key(|c| c.seq);
        assert_eq!(got, last.map_or(0, |c| c.value), "byte {byte}");
    }
}

#[test]
fn only_the_last_writer_signals_a_registered_waiter() {
    let waiters = WriterWaiters(AtomicUsize::new(1));
    let writing = AtomicUsize::new(2);
    waiters.finish(&writing, |_| panic!("another copy is pending"));
    let mut signal = None;
    waiters.finish(&writing, |address| signal = Some(address));
    assert_eq!(signal, Some(writing.as_ptr().cast_const().cast()));

    waiters.0.store(0, Ordering::Relaxed);
    writing.store(1, Ordering::Relaxed);
    waiters.finish(&writing, |_| panic!("no submitter is waiting"));
}

#[test]
fn waiting_submitters_need_the_last_writer_even_after_an_early_wake() {
    let waiters = WriterWaiters(AtomicUsize::new(0));
    let writing = AtomicUsize::new(2);
    let copied = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let submit = || {
            waiters.wait(&writing);
            copied.load(Ordering::Relaxed)
        };
        let first = scope.spawn(submit);
        let second = scope.spawn(submit);
        let start = std::time::Instant::now();
        while waiters.0.load(Ordering::Acquire) != 2 && start.elapsed().as_secs() < 5 {
            std::thread::yield_now();
        }
        let registered = waiters.0.load(Ordering::Acquire);
        copied.store(1, Ordering::Relaxed);
        waiters.finish(&writing, crate::fence::wake_address);
        crate::fence::wake_address(writing.as_ptr().cast());
        std::thread::sleep(std::time::Duration::from_millis(3));
        let remaining = waiters.0.load(Ordering::Acquire);
        copied.store(2, Ordering::Relaxed);
        waiters.finish(&writing, crate::fence::wake_address);
        assert_eq!((registered, remaining), (2, 2));
        assert_eq!(first.join().unwrap(), 2);
        assert_eq!(second.join().unwrap(), 2);
    });
    // The last writer can also finish before registration.
    waiters.wait(&writing);
    assert_eq!(waiters.0.load(Ordering::Relaxed), 0);
}

#[test]
fn every_copy_taken_has_its_bytes_once_writers_done_returns() {
    const WRITERS: usize = 6;
    const EACH: usize = 400;
    const LEN: usize = 16 * 1024;
    struct Taken {
        dst: usize,
        value: u8,
    }
    let sources: Vec<Vec<u8>> = (0..WRITERS).map(|t| vec![t as u8 + 1; LEN]).collect();
    let mut uploads: Vec<Vec<u8>> = (0..WRITERS * EACH).map(|_| vec![0u8; LEN]).collect();
    let dsts: Vec<usize> = uploads.iter_mut().map(|u| u.as_mut_ptr() as usize).collect();
    let shards: Vec<Mutex<Vec<Taken>>> = (0..WRITERS).map(|_| Mutex::new(Vec::new())).collect();
    let stop = AtomicBool::new(false);
    let mut checked = 0usize;
    std::thread::scope(|s| {
        let writers: Vec<_> = (0..WRITERS)
            .map(|t| {
                let (shards, sources, dsts) = (&shards, &sources, &dsts);
                s.spawn(move || {
                    let writing = &SHARD_WRITING[t].0;
                    for i in 0..EACH {
                        let dst = dsts[t * EACH + i];
                        let pending = {
                            let mut q = shards[t].lock().unwrap();
                            let generation = GENERATION.load(Ordering::Relaxed) & 1;
                            writing[generation].fetch_add(1, Ordering::AcqRel);
                            q.push(Taken { dst, value: t as u8 + 1 });
                            Pending { src: sources[t].as_ptr() as usize, dst: dst as *mut u8, len: LEN, writer: &writing[generation] }
                        };
                        pending.take();
                    }
                })
            })
            .collect();
        let submitter = s.spawn(|| {
            let mut seen = 0usize;
            while !stop.load(Ordering::Acquire) || seen < WRITERS * EACH {
                let (taken, generation) = {
                    let mut held: Vec<_> = shards.iter().map(|m| m.lock().unwrap()).collect();
                    let generation = next_generation();
                    let taken: Vec<Taken> = held.iter_mut().flat_map(|q| std::mem::take(&mut **q)).collect();
                    (taken, generation)
                };
                writers_done(generation);
                for c in &taken {
                    // SAFETY: an upload of `LEN` bytes, kept for the test.
                    let bytes = unsafe { std::slice::from_raw_parts(c.dst as *const u8, LEN) };
                    assert!(bytes.iter().all(|&b| b == c.value), "a copy taken before its bytes were all written");
                }
                seen += taken.len();
                std::thread::yield_now();
            }
            seen
        });
        for w in writers {
            w.join().unwrap();
        }
        stop.store(true, Ordering::Release);
        checked = submitter.join().unwrap();
    });
    assert_eq!(checked, WRITERS * EACH);
    drop(uploads);
}

#[test]
fn sharded_coalesce_preserves_cross_shard_seq_order_and_cards_own_boundaries() {
    let heap_start = 0x4000_0000usize;
    let mut title_mem = vec![0xAAu8; 128];
    title_mem[12..20].fill(0x77);
    let cards_own = vec![(heap_start + 40, heap_start + 48)];

    // Two independent shard scratch buffers
    let mut scratches = vec![Vec::<u8>::new(), Vec::<u8>::new()];
    let mut push = |shard: u8, seq: u64, at: u64, bytes: &[u8]| -> ShardedSmallWrite {
        let buf = &mut scratches[usize::from(shard)];
        let off = buf.len() as u32;
        buf.extend_from_slice(bytes);
        ShardedSmallWrite { at, seq, scratch_off: off, len: bytes.len() as u16, shard }
    };

    // Shard 1 writes [4..12) at seq 20 (LATER than shard 0's seq 10, even though
    // shard 1's scratch_off is 0 and shard 0's scratch_off is 0!)
    let w0 = push(0, 10, 0, &[0x11; 8]);
    let w1 = push(1, 20, 4, &[0x22; 8]);
    // Shard 0 writes [20..28) at seq 25 (bridges [12..20) outside cards_own)
    let w2 = push(0, 25, 20, &[0x33; 8]);
    // Shard 1 writes [14..18) at seq 30 (lands inside gap, must beat gap read!)
    let w3 = push(1, 30, 14, &[0x44; 4]);
    // Shard 0 writes [4..8) AGAIN at seq 35 (later than shard 1's seq 20!)
    let w4 = push(0, 35, 4, &[0x55; 4]);
    // Shard 1 writes [50..58) across cards_own [40..48) -> must split
    let w5 = push(1, 40, 50, &[0x66; 8]);

    let mut writes = vec![w5, w3, w1, w4, w0, w2];
    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, heap_start, &cards_own, 64, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
    assert_eq!(blocks.len(), 2, "cards_own must prevent bridging [28..50)");
    assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (0, 28, true));
    assert_eq!((blocks[1].start, blocks[1].end, blocks[1].has_overlap), (50, 58, false));

    let mut out = vec![0; (blocks[0].end - blocks[0].start) as usize];
    let group = &mut writes[blocks[0].first..blocks[0].first + blocks[0].count];
    assemble_block_with(
        blocks[0].start,
        blocks[0].end,
        group,
        &mut out,
        |w| {
            let s = &scratches[usize::from(w.shard)];
            &s[w.scratch_off as usize..w.scratch_off as usize + usize::from(w.len)]
        },
        |at, dst| dst.copy_from_slice(&title_mem[at as usize..at as usize + dst.len()]),
    );

    let mut expected = Vec::new();
    expected.extend_from_slice(&[0x11; 4]); // [0..4)  w0 (seq 10)
    expected.extend_from_slice(&[0x55; 4]); // [4..8)  w4 (seq 35) beat w1 (seq 20) & w0 (seq 10)
    expected.extend_from_slice(&[0x22; 4]); // [8..12) w1 (seq 20)
    expected.extend_from_slice(&[0x77; 2]); // [12..14) bridged gap
    expected.extend_from_slice(&[0x44; 4]); // [14..18) w3 (seq 30) beat bridged gap
    expected.extend_from_slice(&[0x77; 2]); // [18..20) bridged gap
    expected.extend_from_slice(&[0x33; 8]); // [20..28) w2 (seq 25)
    assert_eq!(out, expected);
}

#[test]
fn sharded_epoch_partitioning_matches_strict_seq_order_with_interleaved_large_writes() {
    // Simulate interleaved small writes (across 2 shards) and large writes:
    //   seq 10: small [0..16) = 0x11
    //   seq 20: LARGE [8..24) = 0xAA  (overlaps small!)
    //   seq 30: small [16..32) = 0x22 (overlaps LARGE on [16..24)!)
    //   seq 35: small [0..4)   = 0x33 (overlaps earlier small on [0..4))
    //   seq 40: LARGE [40..60) = 0xBB (disjoint from all small writes)
    let mut scratches = vec![Vec::<u8>::new(), Vec::<u8>::new()];
    let mut push = |shard: u8, seq: u64, at: u64, bytes: &[u8]| -> ShardedSmallWrite {
        let buf = &mut scratches[usize::from(shard)];
        let off = buf.len() as u32;
        buf.extend_from_slice(bytes);
        ShardedSmallWrite { at, seq, scratch_off: off, len: bytes.len() as u16, shard }
    };
    let mut small = vec![
        push(0, 35, 0, &[0x33; 4]),
        push(1, 30, 16, &[0x22; 16]),
        push(0, 10, 0, &[0x11; 16]),
    ];
    // Large write metadata: (seq, at, len, byte)
    let larges: Vec<(u64, u64, u64, u8)> = vec![(20, 8, 16, 0xAA), (40, 40, 20, 0xBB)];

    // Compute exact reference by replaying every event in strict seq order.
    let mut expected = [0u8; 64];
    expected[0..16].fill(0x11);  // seq 10
    expected[8..24].fill(0xAA);  // seq 20
    expected[16..32].fill(0x22); // seq 30
    expected[0..4].fill(0x33);   // seq 35
    expected[40..60].fill(0xBB); // seq 40

    // Partition small writes around conflicting large seq = 20 (seq 40 does not overlap [0..32))
    let mut boundaries = Vec::new();
    let mut overlapping = Vec::new();
    partition_overlapping_small_writes(
        larges.iter().map(|&(seq, at, len, _)| (at, at + len, seq)),
        &mut small,
        0,
        32,
        &mut overlapping,
        &mut boundaries,
        &mut Vec::new(),
    );
    assert!(small.is_empty());
    assert_eq!(boundaries, [20]);
    let mut small = overlapping;
    small.sort_unstable_by_key(|w| w.seq);
    let mut emitted: Vec<(u64, u64, Vec<u8>)> = Vec::new();
    for &(seq, at, len, val) in &larges {
        emitted.push((seq, at, vec![val; len as usize]));
    }
    let mut blocks = Vec::new();
    let mut emit_epoch = |slice: &mut [ShardedSmallWrite]| {
        coalesce_spans_into(slice, 0, &[], 0, MAX_SPAN_BYTES, 0, &mut blocks);
        for b in &blocks {
            let group = &mut slice[b.first..b.first + b.count];
            let block_seq = group.iter().map(|w| w.seq).max().unwrap();
            let mut buf = vec![0; (b.end - b.start) as usize];
            assemble_block_with(
                b.start,
                b.end,
                group,
                &mut buf,
                |w| {
                    let s = &scratches[usize::from(w.shard)];
                    &s[w.scratch_off as usize..w.scratch_off as usize + usize::from(w.len)]
                },
                |_, _| panic!("max_gap=0 must never read gaps"),
            );
            emitted.push((block_seq, b.start, buf));
        }
    };
    let mut cur = 0;
    for &boundary in &boundaries {
        let split = cur + small[cur..].partition_point(|w| w.seq < boundary);
        if split > cur {
            emit_epoch(&mut small[cur..split]);
        }
        cur = split;
    }
    if cur < small.len() {
        emit_epoch(&mut small[cur..]);
    }
    emitted.sort_unstable_by_key(|e| e.0);
    let mut actual = [0u8; 64];
    for (_, at, bytes) in emitted {
        actual[at as usize..at as usize + bytes.len()].copy_from_slice(&bytes);
    }
    assert_eq!(actual, expected);
}

#[test]
fn heap_range_is_unavailable_until_the_end_is_published() {
    let bounds = [AtomicU64::new(0), AtomicU64::new(0)];
    bounds[0].store(0x7400000, Ordering::Release);
    assert_eq!(published_range(&bounds), (0, 0));
    bounds[1].store(0x7500000, Ordering::Release);
    let (base, end) = published_range(&bounds);
    assert_eq!(end, 0x7500000);
    assert_eq!(0x7400020 - base, 32);
}

#[test]
fn append_taken_copies_into_spare_capacity_preserving_prefix() {
    let mut scratch = Vec::with_capacity(64);
    scratch.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
    let src = [0x11u8, 0x22, 0x33, 0x44, 0x55];
    let off = append_taken(&mut scratch, src.as_ptr() as usize, src.len());
    assert_eq!(off, 3);
    assert_eq!(scratch, [0xAA, 0xBB, 0xCC, 0x11, 0x22, 0x33, 0x44, 0x55]);
}

#[test]
fn merge_in_seq_preserves_single_source_order_and_merges_multiple() {
    let mut single: Vec<(u64, u8)> = Vec::new();
    merge_in_seq(&mut single, [vec![(10, 1), (20, 2), (30, 3)], vec![]], |x| x.0);
    assert_eq!(single, [(10, 1), (20, 2), (30, 3)]);

    let mut multi = vec![(10, 1), (30, 3)];
    merge_in_seq(&mut multi, [vec![(20, 2)], vec![(5, 0), (25, 4)]], |x| x.0);
    assert_eq!(multi, [(5, 0), (10, 1), (20, 2), (25, 4), (30, 3)]);
}
