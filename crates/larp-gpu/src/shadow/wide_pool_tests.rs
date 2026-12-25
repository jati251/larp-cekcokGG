use super::cold_skip;
use super::wide_for_each;
use crate::watch::PAGE;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[test]
fn wide_for_each_handles_empty_single_and_large_batches() {
    let sum = Arc::new(AtomicU64::new(0));
    let s = sum.clone();
    wide_for_each(Vec::<u64>::new(), move |v| {
        s.fetch_add(v, Ordering::Relaxed);
    });
    assert_eq!(sum.load(Ordering::Relaxed), 0);

    let s = sum.clone();
    wide_for_each(vec![42u64], move |v| {
        s.fetch_add(v, Ordering::Relaxed);
    });
    assert_eq!(sum.load(Ordering::Relaxed), 42);

    sum.store(0, Ordering::Relaxed);
    let items: Vec<u64> = (1..=512).collect();
    let s = sum.clone();
    wide_for_each(items, move |v| {
        s.fetch_add(v, Ordering::Relaxed);
    });
    assert_eq!(sum.load(Ordering::Relaxed), 512 * 513 / 2);
}

#[test]
fn wide_for_each_supports_concurrent_callers_without_losing_items() {
    let handles: Vec<_> = (0..4u64)
        .map(|batch_idx| {
            std::thread::spawn(move || {
                let sum = Arc::new(AtomicU64::new(0));
                let items: Vec<u64> = (1..=200).map(|x| x + batch_idx * 1000).collect();
                let expected: u64 = items.iter().sum();
                let s = sum.clone();
                wide_for_each(items, move |v| {
                    s.fetch_add(v, Ordering::Relaxed);
                });
                assert_eq!(sum.load(Ordering::Relaxed), expected);
            })
        })
        .collect();
    for h in handles {
        h.join().expect("caller thread panicked");
    }
}

#[test]
fn plan_stale_spans_copies_only_contiguous_dirty_4k_runs_and_falls_back_safely() {
    const KERNEL_PAGE: usize = 4096;
    let base_page = 0x10_000usize;
    let start = base_page * PAGE;
    let len = 2 * PAGE;
    let mut copied = vec![0u64; 2];

    // First copy (taken == 0): must copy full range even if `subs` is present.
    let p0 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        None,
        start,
        start + len,
        10,
        &[(base_page, 10)],
        &[(base_page, 10, 0, 0x0002)],
        None,
    );
    assert_eq!(p0.runs, vec![(start, start + len)]);
    assert_eq!(copied, vec![10, 10]);

    // Sparse dirty 4 KiB bits (1, 2 coalesced -> 8 KiB; 5 -> 4 KiB) with prev_ask <= taken.
    let mask0 = (1u16 << 1) | (1u16 << 2) | (1u16 << 5);
    let p1 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        None,
        start,
        start + len,
        20,
        &[(base_page, 20)],
        &[(base_page, 20, 5, mask0)],
        None,
    );
    assert_eq!(
        p1.runs,
        vec![
            (start + KERNEL_PAGE, start + 3 * KERNEL_PAGE),
            (start + 5 * KERNEL_PAGE, start + 6 * KERNEL_PAGE),
        ]
    );
    assert_eq!(p1.runs.iter().map(|&(a, b)| b - a).sum::<usize>(), 3 * KERNEL_PAGE);

    // Trailing subpage 15 of page 0 + leading subpage 0 of page 1 merge cleanly across 64 KiB boundary.
    let p2 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        None,
        start,
        start + len,
        30,
        &[(base_page, 30), (base_page + 1, 30)],
        &[(base_page, 30, 15, 1u16 << 15), (base_page + 1, 30, 10, 1u16 << 0)],
        None,
    );
    assert_eq!(
        p2.runs,
        vec![(start + 15 * KERNEL_PAGE, start + 17 * KERNEL_PAGE)]
    );

    // prev_ask > taken -> conservatively falls back to full 64 KiB page.
    let p3 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        None,
        start,
        start + len,
        40,
        &[(base_page, 40)],
        &[(base_page, 40, 35, 1u16 << 1)],
        None,
    );
    assert_eq!(p3.runs, vec![(start, start + PAGE)]);

    // Promoted u16::MAX (e.g. guard/manual write) -> conservatively copies full 64 KiB page.
    let p4 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        None,
        start,
        start + len,
        50,
        &[(base_page, 50)],
        &[(base_page, 50, 40, u16::MAX)],
        None,
    );
    assert_eq!(p4.runs, vec![(start, start + PAGE)]);

    // Empty `subs` (guarded view / disabled 4k mode) -> conservatively copies full 64 KiB page.
    let p5 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        None,
        start,
        start + len,
        60,
        &[(base_page + 1, 60)],
        &[],
        None,
    );
    assert_eq!(p5.runs, vec![(start + PAGE, start + 2 * PAGE)]);
}

#[test]
fn plan_stale_piece_spans_copies_only_dirty_4k_runs_clipped_to_pieces() {
    const KERNEL_PAGE: usize = 4096;
    let base_page = 0x20_000usize;
    let start = base_page * PAGE;
    let len = 2 * PAGE;
    let mut copied = vec![10u64; 2];
    let pieces = [
        (start + 2 * KERNEL_PAGE, start + 7 * KERNEL_PAGE),
        (start + 12 * KERNEL_PAGE, start + 20 * KERNEL_PAGE),
    ];
    // Page 0 has dirty bits 0 (outside pieces), 3, 4 (inside piece 0), 12 (inside piece 1);
    // Page 1 has bit 1 (offset 17 * 4K inside piece 1).
    let (runs, _) = super::plan_stale_piece_spans(
        start,
        len,
        &mut copied,
        &pieces,
        (start, start + len),
        20,
        &[(base_page, 20), (base_page + 1, 20)],
        &[
            (base_page, 20, 10, (1u16 << 0) | (1u16 << 3) | (1u16 << 4) | (1u16 << 12)),
            (base_page + 1, 20, 10, 1u16 << 1),
        ],
    );
    assert_eq!(
        runs,
        vec![
            (start + 3 * KERNEL_PAGE, start + 5 * KERNEL_PAGE),
            (start + 12 * KERNEL_PAGE, start + 13 * KERNEL_PAGE),
            (start + 17 * KERNEL_PAGE, start + 18 * KERNEL_PAGE),
        ]
    );

    // Conservative 0xFFFF promotion copies exact piece-clipped whole pages.
    let (fallback, _) = super::plan_stale_piece_spans(
        start,
        len,
        &mut copied,
        &pieces,
        (start, start + len),
        30,
        &[(base_page, 30)],
        &[(base_page, 30, 20, u16::MAX)],
    );
    assert_eq!(
        fallback,
        vec![
            (start + 2 * KERNEL_PAGE, start + 7 * KERNEL_PAGE),
            (start + 12 * KERNEL_PAGE, start + PAGE),
        ]
    );
}

#[test]
fn cold_skip_skips_untouched_2mib_chunks_and_catches_new_writes() {
    let base_page = 0x40_000usize; // chunk-aligned (divisible by 32)
    let chunk_pages = cold_skip::CHUNK_PAGES;
    assert_eq!(base_page % chunk_pages, 0);
    let pages = 2 * chunk_pages; // 4 MiB = 2 chunks
    let start = base_page * PAGE;
    let len = pages * PAGE;
    let mut copied = vec![0u64; pages];
    let mut verified = vec![0u64; 2];

    let mut journal = cold_skip::Written::new();
    journal.insert(base_page + 3, 10);

    let mut written = Vec::new();
    let mut marks = Vec::new();
    journal.extend_noted(base_page, base_page + pages, Some(&mut marks), &mut written);

    // First walk: copied == 0 everywhere, so both chunks are walked (64 pages) and stamped fresh.
    let p1 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        Some(&mut verified),
        start,
        start + len,
        10,
        &written,
        &[],
        Some(&marks),
    );
    assert_eq!(p1.runs, vec![(start, start + len)]);
    assert_eq!(p1.walked, 64);
    assert_eq!(p1.passed, 0);

    // Second walk with unchanged journal marks: both 2 MiB chunks are skipped in O(1).
    written.clear();
    marks.clear();
    journal.extend_noted(base_page, base_page + pages, Some(&mut marks), &mut written);
    let p2 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        Some(&mut verified),
        start,
        start + len,
        11,
        &written,
        &[],
        Some(&marks),
    );
    assert!(p2.runs.is_empty());
    assert_eq!(p2.walked, 0);
    assert_eq!(p2.passed, 64);

    // Write a page inside chunk 1: chunk 0 is skipped (32 pages passed) while chunk 1 catches the write.
    let dirty_page = base_page + chunk_pages + 5;
    journal.insert(dirty_page, 12);
    written.clear();
    marks.clear();
    journal.extend_noted(base_page, base_page + pages, Some(&mut marks), &mut written);
    let p3 = super::plan_stale_spans(
        start,
        len,
        &mut copied,
        Some(&mut verified),
        start,
        start + len,
        12,
        &written,
        &[],
        Some(&marks),
    );
    assert_eq!(p3.passed, 32);
    assert_eq!(p3.walked, 32);
    assert_eq!(p3.runs, vec![(dirty_page * PAGE, (dirty_page + 1) * PAGE)]);
}
