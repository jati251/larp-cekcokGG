use super::*;

#[derive(Default)]
struct TestArena {
    bytes: Vec<std::mem::MaybeUninit<u8>>,
    cuts: Vec<usize>,
    waiting: usize,
    sent_in: u64,
}

impl ChunkStaging for TestArena {
    fn cut(&mut self, bytes: usize) -> Option<ChunkCut<'_>> {
        assert!(bytes <= CHUNK_BUDGET && bytes.is_multiple_of(16));
        let offset = self.bytes.len();
        let index = self.cuts.len();
        self.cuts.push(bytes);
        self.waiting += 1;
        self.bytes.resize(offset + bytes, std::mem::MaybeUninit::new(0xee));
        Some(ChunkCut { index, offset: offset as u64, arena: Some(3), data: &mut self.bytes[offset..] })
    }

    fn taken(&mut self, arena: Option<usize>, number: u64) {
        assert_eq!(arena, Some(3));
        assert_eq!(self.waiting, 1);
        self.waiting -= 1;
        self.sent_in = self.sent_in.max(number);
    }
}

impl TestArena {
    fn contents(&self, copy: &Queued) -> Vec<u8> {
        let start = copy.offset as usize;
        self.bytes[start..start + copy.len as usize].iter().map(|byte| {
            // SAFETY: cut initializes even the padding before staging.
            unsafe { byte.assume_init() }
        }).collect()
    }
}

#[test]
fn chunk_preserves_shard_snapshots_gaps_overlap_order_and_cut_accounting() {
    let heap = [0xadu8; 128];
    let base = heap.as_ptr() as usize;
    let mut expected = heap;
    let mut writes = Vec::new();
    let mut scratches = [Vec::new(), Vec::new()];
    // The first two blocks have a protected gap between them. Within
    // the first, bridge a readable gap and preserve touching snapshots.
    for (i, (at, len)) in [(31, 8), (9, 5), (26, 10), (2, 4), (81, 1), (80, 3), (29, 3), (14, 4)]
        .into_iter().enumerate()
    {
        let seq = i as u64 + 1;
        let shard = i % 2;
        let buf = &mut scratches[shard];
        writes.push(ShardedSmallWrite {
            at: at as u64,
            seq,
            scratch_off: buf.len() as u32,
            len: len as u16,
            shard: shard as u8,
        });
        buf.resize(buf.len() + len, seq as u8);
        expected[at..at + len].fill(seq as u8);
    }
    let mut arena = TestArena::default();
    let mut queued = Vec::new();
    flush_sharded_batch(
        &mut writes, &scratches, base, &[(base + 20, base + 21)], 12, 42,
        &mut arena, &mut Vec::new(), &mut Vec::new(), &mut queued,
    );
    assert_eq!(arena.cuts, [48]);
    assert_eq!((arena.waiting, arena.sent_in), (0, 42));
    assert_eq!(
        queued.iter().map(|q| (q.at, q.len, q.seq, q.offset, q.pieces)).collect::<Vec<_>>(),
        [(2, 16, 8, 0, 1), (26, 13, 7, 16, 0), (80, 3, 6, 32, 0)],
    );
    queued.sort_unstable_by_key(|q| q.seq);
    for q in &queued {
        assert!(matches!(q.source, Upload::Chunk(0)));
        assert_eq!(q.offset % 16, 0);
        assert_eq!(arena.contents(q), expected[q.at as usize..(q.at + q.len) as usize]);
    }
}

#[test]
fn chunk_budget_splits_at_padded_boundary_and_lone_write_bypasses_scratch() {
    let scratches = [vec![0x77; SMALL_MAX]];
    let mut writes: Vec<_> = (0..CHUNK_BUDGET / SMALL_MAX + 1)
        .map(|i| ShardedSmallWrite {
            at: (i * (SMALL_MAX + 8)) as u64,
            seq: 100 - i as u64,
            len: (SMALL_MAX - 1) as u16,
            ..Default::default()
        }).collect();
    let mut arena = TestArena::default();
    let mut queued = Vec::new();
    let mut buf = Vec::new();
    flush_sharded_batch(
        &mut writes, &scratches, 0, &[], 0, 41, &mut arena, &mut Vec::new(), &mut buf, &mut queued,
    );
    assert_eq!(arena.cuts, [CHUNK_BUDGET, SMALL_MAX]);
    assert_eq!((arena.waiting, arena.sent_in), (0, 41));
    assert_eq!(queued.len(), writes.len());
    assert_eq!(queued.iter().map(|q| q.pieces).sum::<u32>(), 2);
    queued.sort_unstable_by_key(|q| q.seq);
    assert!(matches!(queued[0].source, Upload::Chunk(1)));
    assert_eq!(queued[0].offset, CHUNK_BUDGET as u64);
    for (q, w) in queued.iter().rev().zip(&writes) {
        assert_eq!((q.seq, q.at, q.len), (w.seq, w.at, u64::from(w.len)));
        assert_eq!(arena.contents(q), &scratches[0][..SMALL_MAX - 1]);
    }
    let mut untouched = Vec::new();
    flush_sharded_batch(
        &mut writes[..1], &scratches, 0, &[], 0, 42, &mut arena, &mut Vec::new(), &mut untouched, &mut queued,
    );
    assert_eq!(untouched.capacity(), 0);
    assert_eq!(arena.contents(queued.last().unwrap()), &scratches[0][..SMALL_MAX - 1]);
    assert_eq!((arena.waiting, arena.sent_in), (0, 42));
}

#[test]
fn coalesces_overlapping_touching_and_nearby_outside_cards_own() {
    let heap_start = 0x1000_0000usize;
    let cards_own = vec![(heap_start + 500, heap_start + 600)];
    let mut writes = vec![
        SmallWrite { at: 0, scratch_off: 0, len: 64 },
        // Overlaps first write (later scratch_off wins)
        SmallWrite { at: 32, scratch_off: 64, len: 64 },
        // Gap of 128 bytes (<= 512, outside cards_own) -> merges
        SmallWrite { at: 224, scratch_off: 128, len: 64 },
        // Gap crosses cards_own [500, 600) -> MUST NOT merge
        SmallWrite { at: 620, scratch_off: 192, len: 32 },
        // Touching [620, 652) -> merges
        SmallWrite { at: 652, scratch_off: 224, len: 32 },
        // Gap > 512 -> separate block
        SmallWrite { at: 2000, scratch_off: 256, len: 16 },
    ];
    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, heap_start, &cards_own, 512, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
    assert_eq!(blocks.len(), 3);
    assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (0, 288, true));
    assert_eq!(
        writes[blocks[0].first..blocks[0].first + blocks[0].count]
            .iter()
            .map(|w| w.scratch_off)
            .collect::<Vec<_>>(),
        vec![0, 64, 128]
    );
    assert_eq!((blocks[1].start, blocks[1].end, blocks[1].has_overlap), (620, 684, false));
    assert_eq!(
        writes[blocks[1].first..blocks[1].first + blocks[1].count]
            .iter()
            .map(|w| w.scratch_off)
            .collect::<Vec<_>>(),
        vec![192, 224]
    );
    assert_eq!((blocks[2].start, blocks[2].end, blocks[2].has_overlap), (2000, 2016, false));
}

#[test]
fn assemble_block_replays_snapshots_chronologically_and_bridges_gaps() {
    let heap_start = 0x2000_0000usize;
    // Simulated CPU title memory (mutated after snapshots to prove snapshot isolation).
    let mut title_mem = vec![0xAAu8; 64];
    // cards_own covers [40, 48): must never be bridged or read.
    let cards_own = vec![(heap_start + 40, heap_start + 48)];
    let mut scratch = Vec::new();
    let mut push_write = |at: u64, bytes: &[u8]| -> SmallWrite {
        let off = scratch.len() as u32;
        scratch.extend_from_slice(bytes);
        SmallWrite { at, scratch_off: off, len: bytes.len() as u32 }
    };
    // 0: [0..8) = 0x11
    let w0 = push_write(0, &[0x11; 8]);
    // 1: [4..12) = 0x22 (overlaps w0 on [4..8), must win)
    let w1 = push_write(4, &[0x22; 8]);
    // gap [12..20) in CPU title_mem = 0x77 (outside cards_own)
    title_mem[12..20].fill(0x77);
    // 2: [20..28) = 0x33
    let w2 = push_write(20, &[0x33; 8]);
    // 3: late write landing inside the gap [14..18) = 0x44 (must override gap read!)
    let w3 = push_write(14, &[0x44; 4]);
    // Touching write [28..32) = 0x55
    let w4 = push_write(28, &[0x55; 4]);
    // Separate write after cards_own [50..54) = 0x66
    let w5 = push_write(50, &[0x66; 4]);

    // Mutate title_mem at snapshotted offsets to prove snapshots (not live memory) win.
    title_mem[0..12].fill(0xEE);
    title_mem[14..18].fill(0xEE);
    title_mem[20..32].fill(0xEE);

    let mut writes = vec![w0, w1, w2, w3, w4, w5];
    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, heap_start, &cards_own, 64, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
    assert_eq!(blocks.len(), 2, "cards_own must split the two blocks");
    assert_eq!((blocks[0].start, blocks[0].end), (0, 32));
    assert_eq!((blocks[1].start, blocks[1].end), (50, 54));

    let mut out = Vec::new();
    let mut gap_reads = Vec::new();
    let group = &mut writes[blocks[0].first..blocks[0].first + blocks[0].count];
    assemble_block(blocks[0].start, blocks[0].end, group, &scratch, &mut out, |at, dst| {
        gap_reads.push((at, at + dst.len() as u64));
        dst.copy_from_slice(&title_mem[at as usize..at as usize + dst.len()]);
    });
    // Only uncovered gaps [12..14) and [18..20) are read from title_mem (never [40..48)).
    assert_eq!(gap_reads, vec![(12, 14), (18, 20)]);
    let mut expected = Vec::new();
    expected.extend_from_slice(&[0x11; 4]); // [0..4)
    expected.extend_from_slice(&[0x22; 8]); // [4..12) w1 overwrote w0 on [4..8)
    expected.extend_from_slice(&[0x77; 2]); // [12..14) bridged gap from title_mem
    expected.extend_from_slice(&[0x44; 4]); // [14..18) w3 snapshot wins over title_mem
    expected.extend_from_slice(&[0x77; 2]); // [18..20) bridged gap from title_mem
    expected.extend_from_slice(&[0x33; 8]); // [20..28) w2
    expected.extend_from_slice(&[0x55; 4]); // [28..32) w4 touching
    assert_eq!(out, expected);
}

#[test]
fn caps_coalesced_span_and_total_bridged_gap_budget() {
    let heap_start = 0x3000_0000usize;
    // 2,000 sparse 1-byte writes separated by COALESCE_GAP (512 B):
    // without caps this would amplify 2 KiB of scratch into a ~1 MiB single span!
    let mut writes: Vec<SmallWrite> = (0..2000u32)
        .map(|i| SmallWrite { at: u64::from(i) * (COALESCE_GAP + 1), scratch_off: i, len: 1 })
        .collect();
    let max_span = 64 << 10;
    let max_total_gap = 128 << 10;
    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, heap_start, &[], COALESCE_GAP, max_span, max_total_gap, &mut blocks);
    let mut total_gap = 0u64;
    for b in &blocks {
        assert!(b.end - b.start <= max_span, "span {} exceeded cap {}", b.end - b.start, max_span);
        let group = &writes[b.first..b.first + b.count];
        let payload: u64 = group.iter().map(|w| u64::from(w.len)).sum();
        total_gap += (b.end - b.start).saturating_sub(payload);
    }
    assert!(total_gap <= max_total_gap, "total bridged gap {total_gap} exceeded budget {max_total_gap}");
    assert!(blocks.len() > 2, "sparse writes must split once span/gap caps are hit");
}

#[test]
fn retry_after_partial_flush_preserves_chronological_order() {
    let heap_start = 0x4000_0000usize;
    let mut scratch = Vec::new();
    let mut pending = Vec::new();
    let push = |pending: &mut Vec<SmallWrite>, scratch: &mut Vec<u8>, at: u64, bytes: &[u8]| {
        let off = scratch.len() as u32;
        scratch.extend_from_slice(bytes);
        pending.push(SmallWrite { at, scratch_off: off, len: bytes.len() as u32 });
    };
    // 3 early blocks that will "flush" before Err(want)
    push(&mut pending, &mut scratch, 0, &[0x01; 16]);
    push(&mut pending, &mut scratch, 2000, &[0x02; 16]);
    push(&mut pending, &mut scratch, 4000, &[0x03; 16]);
    // 2 later blocks that stay pending after Err(want)
    push(&mut pending, &mut scratch, 10_000, &[0xAA; 16]);
    push(&mut pending, &mut scratch, 20_000, &[0xBB; 16]);

    let mut blocks = Vec::new();
    coalesce_spans_into(&mut pending, heap_start, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
    assert_eq!(blocks.len(), 5);
    // Simulate Err(want) on block index 3: keep remaining tail [3..].
    retain_unflushed_writes(&mut pending, blocks[3].first, blocks[3].start);
    assert_eq!(pending.len(), 2);

    // While the Feed lock is dropped for want.make(), another thread writes
    // newer bytes overlapping the pending write at 10_000.
    push(&mut pending, &mut scratch, 10_000, &[0xCC; 16]);

    coalesce_spans_into(&mut pending, heap_start, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
    assert_eq!(blocks.len(), 2);
    assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (10_000, 10_016, true));

    let mut out = Vec::new();
    let group = &mut pending[blocks[0].first..blocks[0].first + blocks[0].count];
    assemble_block(blocks[0].start, blocks[0].end, group, &scratch, &mut out, |_, _| unreachable!());
    assert_eq!(out, vec![0xCCu8; 16], "newer write arriving during retry must beat older pending snapshot");
}

#[test]
fn overlapping_writes_across_max_span_boundary_keep_last_writer_wins() {
    let heap_start = 0x5000_0000usize;
    let max_span = 128u64;
    let mut scratch = Vec::new();
    let mut push = |at: u64, bytes: &[u8]| -> SmallWrite {
        let off = scratch.len() as u32;
        scratch.extend_from_slice(bytes);
        SmallWrite { at, scratch_off: off, len: bytes.len() as u32 }
    };
    // Older write straddling the max_span boundary [104..144) = 0x11
    let w_old = push(104, &[0x11; 40]);
    // Leading write [0..96) = 0x22
    let w_head = push(0, &[0x22; 96]);
    // Newer write [96..120) = 0x99 (touching w_head, overlapping w_old on [104..120))
    let w_new = push(96, &[0x99; 24]);

    let mut writes = vec![w_old, w_head, w_new];
    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, heap_start, &[], 0, max_span, MAX_BRIDGED_GAP_BYTES, &mut blocks);

    // Emitted blocks must be strictly disjoint so copy_runs never reorders overlaps.
    for pair in blocks.windows(2) {
        assert!(pair[0].end <= pair[1].start, "emitted blocks overlapped: {:?} vs {:?}", pair[0], pair[1]);
    }

    // Apply all blocks sequentially to a simulated GPU buffer and verify byte-for-byte result.
    let mut gpu = vec![0u8; 160];
    let mut out = Vec::new();
    for b in &blocks {
        let group = &mut writes[b.first..b.first + b.count];
        assemble_block(b.start, b.end, group, &scratch, &mut out, |_, _| unreachable!());
        gpu[b.start as usize..b.end as usize].copy_from_slice(&out);
    }
    assert_eq!(&gpu[0..96], &[0x22; 96]);
    assert_eq!(&gpu[96..120], &[0x99; 24], "newer write must win over older write on [104..120)");
    assert_eq!(&gpu[120..144], &[0x11; 24]);

    let next = blocks.iter().find(|block| block.start == 128).unwrap();
    retain_unflushed_writes(&mut writes, next.first, next.start);
    compact_pending_writes(&mut writes, &mut scratch);
    assert_eq!(writes, [SmallWrite { at: 128, scratch_off: 0, len: 16 }]);
    assert_eq!(scratch, [0x11; 16]);
}

#[test]
fn zero_max_gap_merges_only_overlapping_and_touching() {
    let heap_start = 0x6000_0000usize;
    let mut writes = vec![
        SmallWrite { at: 0, scratch_off: 0, len: 32 },
        SmallWrite { at: 16, scratch_off: 32, len: 32 },  // overlaps -> merges
        SmallWrite { at: 48, scratch_off: 64, len: 16 },  // touching -> merges
        SmallWrite { at: 65, scratch_off: 80, len: 16 },  // 1-byte gap -> MUST NOT merge when max_gap == 0
    ];
    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, heap_start, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
    assert_eq!(blocks.len(), 2);
    assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (0, 64, true));
    assert_eq!((blocks[1].start, blocks[1].end, blocks[1].has_overlap), (65, 81, false));
}

#[test]
fn zero_gap_mode_merges_touching_and_overlapping_with_zero_gap_reads() {
    // Capture order differs from address order. The final write wins
    // across the middle of two touching snapshots, leaving byte 8 alone.
    let mut writes = [
        SmallWrite { at: 4, scratch_off: 0, len: 4 },
        SmallWrite { at: 0, scratch_off: 4, len: 4 },
        SmallWrite { at: 9, scratch_off: 8, len: 2 },
        SmallWrite { at: 11, scratch_off: 10, len: 2 },
        SmallWrite { at: 2, scratch_off: 12, len: 4 },
    ];
    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, 0, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
    assert_eq!(blocks.len(), 2);
    let mut bytes = Vec::new();
    for (block, (start, expected)) in blocks.iter().zip([(0, &b"abWXYZgh"[..]), (9, &b"ijkl"[..])]) {
        assert_eq!((block.start, block.end), (start, start + expected.len() as u64));
        assemble_block(
            block.start,
            block.end,
            &mut writes[block.first..block.first + block.count],
            b"efghabcdijklWXYZ",
            &mut bytes,
            |_, _| panic!("zero-gap coalescing must never read heap memory"),
        );
        assert_eq!(bytes, expected);
    }
}

#[test]
fn compact_pending_reclaims_flushed_scratch_and_preserves_order() {
    let mut scratch = Vec::new();
    scratch.extend_from_slice(&[0xFF; 100]); // dead flushed bytes [0..100)
    let off1 = scratch.len() as u32;
    scratch.extend_from_slice(&[0x11; 8]);
    scratch.extend_from_slice(&[0xEE; 50]); // dead flushed bytes
    let off2 = scratch.len() as u32;
    scratch.extend_from_slice(&[0x22; 12]);

    // Unsorted by scratch_off (e.g. after coalesce_spans_into sorted by `at`)
    let mut pending = vec![
        SmallWrite { at: 10, scratch_off: off2, len: 12 },
        SmallWrite { at: 500, scratch_off: off1, len: 8 },
    ];
    compact_pending_writes(&mut pending, &mut scratch);
    assert_eq!(scratch.len(), 20);
    assert_eq!(pending[0], SmallWrite { at: 500, scratch_off: 0, len: 8 });
    assert_eq!(pending[1], SmallWrite { at: 10, scratch_off: 8, len: 12 });
    assert_eq!(&scratch[0..8], &[0x11; 8]);
    assert_eq!(&scratch[8..20], &[0x22; 12]);
}

#[test]
fn pending_conflicts_skips_disjoint_large_writes_and_catches_overlap_or_gap() {
    let pending = vec![
        SmallWrite { at: 1000, scratch_off: 0, len: 64 },
        SmallWrite { at: 5000, scratch_off: 64, len: 32 },
    ];
    // Far away in both directions -> no flush needed (O(1) envelope skip)
    assert!(!pending_conflicts(&pending, 1000, 5032, 20_000, 30_000, 512));
    assert!(!pending_conflicts(&pending, 1000, 5032, 0, 400, 512));
    // Strictly outside pad (1064 + 512 = 1576) -> no conflict
    assert!(!pending_conflicts(&pending, 1000, 5032, 1576, 4488, 512));
    // Within pad of [1000, 1064) -> conflict
    assert!(pending_conflicts(&pending, 1000, 5032, 1500, 4000, 512));
    // Direct overlap with [5000, 5032) even with pad == 0 -> conflict
    assert!(pending_conflicts(&pending, 1000, 5032, 5016, 12_000, 0));
}

#[test]
fn clipped_pairs_match_capture_order_across_every_retry_boundary() {
    for (first, second) in [((5, 10), (0, 9)), ((0, 15), (0, 4)), ((0, 10), (6, 9)), ((0, 5), (9, 6))] {
        let mut data = Vec::new();
        let mut original = Vec::new();
        let mut expected = [0xAA; 15];
        for (at, len) in [first, second] {
            let off = data.len();
            data.extend((off..off + len).map(|i| i as u8));
            expected[at..at + len].copy_from_slice(&data[off..]);
            original.push(SmallWrite { at: at as u64, len: len as u32, scratch_off: off as u32 });
        }
        original.sort_unstable_by_key(|w| w.at);
        for cut in 1..=15 {
            let mut writes = original.clone();
            let mut scratch = data.clone();
            let mut buf = Vec::new();
            assemble_block(0, cut, &mut writes, &scratch, &mut buf, |_, dst| dst.fill(0xAA));
            assert_eq!(buf, expected[..cut as usize]);
            if cut == 15 {
                continue;
            }
            retain_unflushed_writes(&mut writes, 0, cut);
            compact_pending_writes(&mut writes, &mut scratch);
            // A new snapshot arriving during retry must win over the clipped tails.
            writes.push(SmallWrite { at: cut, scratch_off: scratch.len() as u32, len: 1 });
            scratch.push(0xFF);
            let mut blocks = Vec::new();
            coalesce_spans_into(&mut writes, 0, &[], 4, 15, 4, &mut blocks);
            assert_eq!(blocks.len(), 1);
            assemble_block(cut, 15, &mut writes, &scratch, &mut buf, |_, dst| dst.fill(0xAA));
            assert_eq!(buf[0], 0xFF);
            assert_eq!(buf[1..], expected[cut as usize + 1..]);
        }
    }
}

#[test]
fn overlap_sweep_matches_transitive_closure_and_exact_queue_boundaries() {
    let mut seed = 0x517C_C1B7_2722_0A95u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let (mut overlap, mut boundaries, mut spans) = (Vec::new(), Vec::new(), Vec::new());
    for round in 0..400 {
        let space = [64, 512, 4096, 65536][round % 4];
        let mut writes: Vec<_> = (0..1 + next() % 80)
            .map(|seq| ShardedSmallWrite {
                at: next() % space,
                seq,
                len: 1 + (next() % 128) as u16,
                scratch_off: seq as u32 * 128,
                shard: (seq % 8) as u8,
            })
            .collect();
        let queued: Vec<_> = (0..next() % 20)
            .map(|_| {
                let at = next() % space;
                (at, at + 1 + next() % (space / 4), next() % 10)
            })
            .collect();
        let end = |w: &ShardedSmallWrite| w.at + u64::from(w.len);
        let min = writes.iter().map(|w| w.at).min().unwrap();
        let max = writes.iter().map(end).max().unwrap();
        // Independent fixed point: expand from directly conflicting byte
        // ranges until no remaining snapshot overlaps a marked range.
        let mut marks = Vec::new();
        let mut expected_seqs = std::collections::BTreeSet::new();
        for &(lo, hi, seq) in &queued {
            if writes.iter().any(|w| w.at < hi && end(w) > lo) {
                marks.push((lo, hi));
                expected_seqs.insert(seq);
            }
        }
        let mut clean = writes.clone();
        let mut moved = Vec::new();
        loop {
            let before = clean.len();
            clean.retain(|w| {
                let hit = marks.iter().any(|&(lo, hi)| w.at < hi && end(w) > lo);
                if hit {
                    marks.push((w.at, end(w)));
                    moved.push(*w);
                }
                !hit
            });
            if clean.len() == before {
                break;
            }
        }
        partition_overlapping_small_writes(
            queued.into_iter(), &mut writes, min, max, &mut overlap, &mut boundaries, &mut spans,
        );
        writes.sort_unstable_by_key(|w| w.seq);
        overlap.sort_unstable_by_key(|w| w.seq);
        moved.sort_unstable_by_key(|w| w.seq);
        assert_eq!(writes, clean, "clean writes in round {round}");
        assert_eq!(overlap, moved, "overlaps in round {round}");
        assert!(boundaries.iter().copied().eq(expected_seqs), "boundaries in round {round}");
    }
}

#[test]
fn fully_covered_burst_releases_excess_capacity_after_the_swap() {
    let mut writes = Vec::with_capacity(131_072);
    writes.push(ShardedSmallWrite { at: 8, seq: 2, scratch_off: 0, len: 16, shard: 0 });
    let mut overlap = Vec::with_capacity(16);
    let mut boundaries = Vec::new();
    partition_overlapping_small_writes(
        [(0, 24, 3), (8, 25, 1)].into_iter(),
        &mut writes,
        8,
        24,
        &mut overlap,
        &mut boundaries,
        &mut Vec::new(),
    );
    assert_eq!(boundaries, [1, 3]);
    assert!(writes.is_empty());
    assert_eq!(overlap.len(), 1);
    assert!(overlap.capacity() >= 131_072);
    clear_submit_batch(&mut writes);
    clear_submit_batch(&mut overlap);
    assert_eq!(writes.capacity(), 16);
    assert!(overlap.is_empty());
    assert_eq!(overlap.capacity(), 65_536);
}

#[test]
fn newest_snapshot_is_borrowed_only_for_fully_covered_windows() {
    let scratches = [vec![1u8; 16], (0u8..16).collect()];
    let mut writes = [
        ShardedSmallWrite { at: 4, seq: 9, scratch_off: 2, len: 10, shard: 1 },
        ShardedSmallWrite { at: 0, seq: 3, scratch_off: 0, len: 16, shard: 0 },
    ];
    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, 0, &[], 0, 4, 0, &mut blocks);
    let mut sequence = GroupSequence::default();
    let mut buf = Vec::new();
    let mut expected = [1; 16];
    expected[4..14].copy_from_slice(&scratches[1][2..12]);
    assert_eq!(blocks.len(), 4);
    for block in &blocks {
        buf.resize((block.end - block.start) as usize, 0);
        let (seq, bytes) = sequence.overlap_bytes(block, &mut writes, &scratches, &mut buf, |_, _| {
            panic!("unexpected gap")
        });
        let bytes = bytes.unwrap_or(&buf);
        let start = block.start as usize;
        assert_eq!(seq, 9);
        assert_eq!(bytes, &expected[start..start + 4]);
        if start == 4 || start == 8 {
            assert_eq!(bytes.as_ptr(), scratches[1][start - 2..].as_ptr());
        }
    }
}

#[test]
fn split_windows_keep_the_shared_group_searchable_across_shards() {
    let cap = 2 * SMALL_MAX;
    let mut writes = Vec::new();
    let mut scratches = [Vec::new(), Vec::new()];
    let mut expected = vec![0xAA; cap * 3];
    // Start out of address order. Bridge one gap, then cross each
    // boundary with a snapshot and overwrite part of it from the other shard.
    let ranges = [
        (cap - 1, SMALL_MAX),
        (0, 16),
        (32, SMALL_MAX),
        (SMALL_MAX, SMALL_MAX),
        (cap, 8),
        (cap + SMALL_MAX - 2, SMALL_MAX),
        (2 * cap - 3, 40),
        (2 * cap - 3, 5),
    ];
    for (i, (at, len)) in ranges.into_iter().enumerate() {
        let shard = i % 2;
        let seq = i as u64 + 1;
        let buf = &mut scratches[shard];
        writes.push(ShardedSmallWrite {
            at: at as u64,
            seq,
            scratch_off: buf.len() as u32,
            len: len as u16,
            shard: shard as u8,
        });
        buf.resize(buf.len() + len, seq as u8);
        expected[at..at + len].fill(seq as u8);
    }

    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, 0, &[], 16, cap as u64, 16, &mut blocks);
    assert_eq!(blocks.len(), 3);
    let mut out = Vec::new();
    let mut gaps = Vec::new();
    let mut sequence = GroupSequence::default();
    for block in &blocks {
        let group = &mut writes[block.first..block.first + block.count];
        assert!(group.is_sorted_by_key(|w| w.at));
        out.resize((block.end - block.start) as usize, 0);
        let (seq, bytes) = sequence.overlap_bytes(block, group, &scratches, &mut out, |at, dst| {
            gaps.push((at, dst.len()));
            dst.fill(0xAA);
        });
        let bytes = bytes.unwrap_or(&out);
        assert_eq!(seq, 8);
        assert_eq!(bytes, &expected[block.start as usize..block.end as usize]);
    }
    assert_eq!(gaps, [(16, 16)]);
    // A following group of the same size must not inherit the previous maximum.
    for w in &mut writes {
        w.seq += 10;
    }
    assert_eq!(sequence.latest(writes.len(), &writes).seq, 18);
    assert_eq!(sequence.latest(2 * writes.len(), &writes[..1]).seq, writes[0].seq);
}

#[test]
fn long_overlap_chain_stays_within_max_span_and_preserves_order() {
    let heap_start = 0x7000_0000usize;
    let max_span = 128u64;
    let mut scratch = Vec::new();
    let mut writes = Vec::new();
    let mut expected = vec![0u8; 512];

    // Build an overlapping staircase [0..448) > 3 * max_span, then add an
    // older write straddling a split boundary followed by a newer override.
    for i in 0..27u64 {
        let at = i * 16;
        let val = (i as u8).wrapping_add(1);
        let bytes = [val; 32];
        let off = scratch.len() as u32;
        scratch.extend_from_slice(&bytes);
        writes.push(SmallWrite { at, scratch_off: off, len: 32 });
        expected[at as usize..at as usize + 32].fill(val);
    }
    // Newer write straddling the 128-byte and 256-byte boundaries ([120..264)).
    let override_bytes = [0xFEu8; 144];
    let off = scratch.len() as u32;
    scratch.extend_from_slice(&override_bytes);
    writes.push(SmallWrite { at: 120, scratch_off: off, len: 144 });
    expected[120..264].fill(0xFE);

    let mut blocks = Vec::new();
    coalesce_spans_into(&mut writes, heap_start, &[], 0, max_span, MAX_BRIDGED_GAP_BYTES, &mut blocks);
    assert!(blocks.len() >= 4, "long overlap chain must split into <= max_span windows");
    for pair in blocks.windows(2) {
        assert!(pair[0].end <= pair[1].start, "split blocks overlapped: {:?} vs {:?}", pair[0], pair[1]);
    }

    let mut gpu = vec![0u8; 512];
    let mut out = Vec::new();
    for b in &blocks {
        assert!(b.end - b.start <= max_span, "span {} exceeded cap {max_span}", b.end - b.start);
        let group = &mut writes[b.first..b.first + b.count];
        assemble_block(b.start, b.end, group, &scratch, &mut out, |_, _| unreachable!());
        gpu[b.start as usize..b.end as usize].copy_from_slice(&out);
    }
    assert_eq!(gpu, expected);
}
