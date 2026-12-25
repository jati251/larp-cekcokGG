use super::{CopyBatch, CopyClass, copy_spans, copy_stream};

#[test]
fn copy_batch_defers_small_uploads_but_publishes_large_early_dma() {
    for (bytes, expected) in [(256 * 1024 - 1, 1), (256 * 1024, 2)] {
        let mut batch = CopyBatch::new();
        let mut sends = 0;
        for (class, len) in [(CopyClass::Pieces, bytes), (CopyClass::Heap, 8)] {
            batch.record_with(1, |_| copy_stream::Upload {
                to: class as usize, from: 7, at: 0, offset: 0, len, class: class as usize,
            }, class == CopyClass::Pieces, || (), |_, _, _, _, _| class);
            if class == CopyClass::Pieces {
                assert_eq!(batch.pending_bytes(), bytes);
                if batch.flush_early() {
                    batch.flush_with(|_, tiled, _| { assert!(tiled); sends += 1; });
                }
            }
        }
        batch.flush_with(|_, tiled, _| {
            assert_eq!(tiled, expected == 1);
            sends += 1;
        });
        assert_eq!(sends, expected);
        assert_eq!(batch.pending_bytes(), 0);
    }
}

#[test]
fn copy_batch_opens_once_per_nonempty_phase_and_unions_tile_waits() {
    let mut batch = CopyBatch::new();
    let opens = std::cell::Cell::new(0);
    let record = |batch: &mut CopyBatch<Vec<(usize, u64, u64, u64)>>, class: CopyClass, tiled, spans: &[(u64, u64)]| {
        batch.record_with(
            spans.len(),
            |i| copy_stream::Upload {
                to: class as usize,
                from: i + 10,
                at: spans[i].0,
                offset: 0,
                len: spans[i].1,
                class: class as usize,
            },
            tiled,
            || {
                opens.set(opens.get() + 1);
                Vec::new()
            },
            |list, i, at, offset, len| {
                list.push((i, at, offset, len));
                class
            },
        );
    };
    record(&mut batch, CopyClass::Pieces, true, &[]);
    record(&mut batch, CopyClass::Taken, true, &[(0, 0)]);
    batch.flush_with(|_, _, _| panic!("empty batch"));
    assert_eq!(opens.get(), 0);
    record(&mut batch, CopyClass::Heap, false, &[(0, 12), (4, 4)]);
    assert!(!batch.needs_tiles_wait);
    record(&mut batch, CopyClass::Pieces, true, &[(0, 6)]);
    record(&mut batch, CopyClass::Object, true, &[(0, 5)]);
    record(&mut batch, CopyClass::Taken, false, &[(0, 7)]);
    assert_eq!(opens.get(), 1);
    let mut sends = 0;
    batch.flush_with(|list, wait, counts| {
        assert!(wait);
        assert_eq!(list.len(), 6);
        assert_eq!(&list[..3], &[(0, 0, 0, 4), (1, 4, 0, 4), (0, 8, 8, 4)]);
        assert_eq!(counts, [3, 12, 1, 5, 1, 7, 1, 6]);
        sends += 1;
    });
    batch.flush_with(|_, _, _| panic!("phase already flushed"));
    record(&mut batch, CopyClass::Heap, false, &[(2, 9)]);
    batch.flush_with(|list, wait, counts| {
        assert!(!wait);
        assert_eq!(list, [(0, 2, 0, 9)]);
        assert_eq!(counts, [1, 9, 0, 0, 0, 0, 0, 0]);
        sends += 1;
    });
    assert_eq!((opens.get(), sends), (2, 2));
}

#[test]
fn batches_match_uploads_applied_in_order() {
    // Nested overwrites, a covered upload, a partial overwrite, an
    // adjacent range, a gap and an independent destination.
    let uploads = [(0, 0, 12), (0, 3, 2), (1, 3, 2), (0, 2, 5), (0, 9, 6), (0, 15, 1), (0, 18, 2), (1, 5, 0)];
    let mut expected = [[None; 24]; 2];
    for (index, &(buffer, at, len)) in uploads.iter().enumerate() {
        for offset in 0..len {
            expected[buffer][(at + offset) as usize] = Some((index, offset));
        }
    }
    let mut actual = [[None; 24]; 2];
    for span in copy_spans(uploads.into_iter()) {
        let (buffer, at, len) = uploads[span.copy];
        assert!(at <= span.from && span.from < span.to && span.to <= at + len);
        for pos in span.from..span.to {
            assert!(actual[buffer][pos as usize].replace((span.copy, pos - at)).is_none());
        }
    }
    assert_eq!(actual, expected);
    assert!(copy_spans([(0, 0, 0)].into_iter()).is_empty());
}
