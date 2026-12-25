use super::*;
use std::sync::{Arc, Barrier, Mutex};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
};

#[test]
fn page_bits_sparse_addresses_and_boundaries() {
    let mut bits = PageBits::new();
    let high = ((1usize << 48) - 1) / PAGE;
    let pages = [0, 1, 63, 64, LEAF_PAGES - 1, LEAF_PAGES, DIR_PAGES - 1, DIR_PAGES, high];
    for page in pages {
        bits.insert(page);
        bits.insert(page);
        assert!(bits.contains(&page));
    }
    assert_eq!(bits.len, pages.len());
    assert!(!bits.contains(&PAGE_LIMIT));
    assert!(!bits.all(high, PAGE_LIMIT + 1));
    assert!(!bits.any(PAGE_LIMIT, usize::MAX));
    let mut got = Vec::new();
    bits.for_each(0, PAGE_LIMIT, |b| got.push(b));
    assert_eq!(got, pages);
    assert!(bits.remove(&high));
    assert!(!bits.remove(&high));
    assert!(!bits.any(DIR_PAGES + 1, PAGE_LIMIT));
    assert!(bits.contains(&0));
    bits.clear_range(0, PAGE_LIMIT);
    assert!(bits.is_empty());
}

#[test]
fn page_bits_range_removal_prunes_empty_nodes_after_sparse_churn() {
    let mut bits = PageBits::new();
    let node_counts = |bits: &PageBits| {
        let dirs = bits.roots.iter().flatten();
        let leaves = dirs.clone().map(|dir| dir.iter().flatten().count()).sum::<usize>();
        (dirs.count(), leaves)
    };
    for page in [1, 65, LEAF_PAGES, DIR_PAGES, PAGE_LIMIT - 1] {
        bits.insert(page);
    }
    assert_eq!(node_counts(&bits), (3, 4));
    bits.clear_range(1, 2);
    assert_eq!(node_counts(&bits), (3, 4));
    assert!(bits.contains(&65));
    bits.clear_range(65, 66);
    assert_eq!(node_counts(&bits), (3, 3));
    bits.drain(LEAF_PAGES, DIR_PAGES + 1, |_| {});
    assert_eq!(node_counts(&bits), (1, 1));
    // A fault leaves storage for re-arming. A later remap must reclaim
    // it even when no bits anywhere remain set.
    assert!(bits.remove(&(PAGE_LIMIT - 1)));
    assert!(bits.is_empty());
    assert_eq!(node_counts(&bits), (1, 1));
    bits.clear_range(PAGE_LIMIT - 1, PAGE_LIMIT);
    assert_eq!(node_counts(&bits), (0, 0));
}

#[test]
fn page_bits_partial_words_overlap_and_drain() {
    for edge in [64, LEAF_PAGES, DIR_PAGES, PAGE_LIMIT - 128] {
        let mut bits = PageBits::new();
        bits.insert_range(edge - 63, edge + 64);
        bits.insert_range(edge, edge + 65);
        assert!(bits.all(edge - 63, edge + 65));
        assert!(!bits.all(edge - 64, edge + 65));
        assert!(!bits.any(edge + 65, edge + 66));
        assert_eq!(bits.len, 128);
        bits.clear_range(edge - 1, edge + 1);
        assert!(!bits.any(edge - 1, edge + 1));
        let mut drained = Vec::new();
        bits.drain(edge - 3, edge + 64, |b| drained.push(b));
        assert_eq!(drained, (edge - 3..edge - 1).chain(edge + 1..edge + 64).collect::<Vec<_>>());
        assert!(bits.all(edge - 63, edge - 3));
        assert!(bits.contains(&(edge + 64)));
        assert_eq!(bits.len, 61);
        bits.insert_range(edge, edge);
        bits.clear_range(edge + 2, edge);
        assert!(!bits.any(edge, edge));
        assert!(bits.all(edge, edge));
        assert_eq!(bits.len, 61);
    }
}

#[test]
fn page_bits_match_ordered_set() {
    let mut bits = PageBits::new();
    let mut reference = std::collections::BTreeSet::new();
    let mut seed = 0x3c79_ac49_2ba7_b653u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let anchors = [0, 64, LEAF_PAGES, DIR_PAGES, 97 * DIR_PAGES, PAGE_LIMIT - 1];
    for _ in 0..10_000 {
        let anchor = anchors[next() % anchors.len()];
        let lo = anchor.saturating_sub(256) + next() % 257;
        let hi = (lo + next() % 160).min(PAGE_LIMIT);
        match next() % 6 {
            0 => {
                bits.insert(lo);
                reference.insert(lo);
            }
            1 => assert_eq!(bits.remove(&lo), reference.remove(&lo)),
            2 => {
                bits.insert_range(lo, hi);
                reference.extend(lo..hi);
            }
            3 => {
                bits.clear_range(lo, hi);
                for b in lo..hi {
                    reference.remove(&b);
                }
            }
            4 => {
                let mut drained = Vec::new();
                bits.drain(lo, hi, |b| drained.push(b));
                assert_eq!(drained, (lo..hi).filter(|b| reference.remove(b)).collect::<Vec<_>>());
            }
            _ => {
                let mut got = Vec::new();
                bits.for_each(lo, hi, |b| got.push(b));
                assert_eq!(got, reference.range(lo..hi).copied().collect::<Vec<_>>());
            }
        }
        assert_eq!(bits.len, reference.len());
        assert_eq!(bits.contains(&lo), reference.contains(&lo));
        assert_eq!(bits.any(lo, hi), reference.range(lo..hi).next().is_some());
        assert_eq!(bits.all(lo, hi), reference.range(lo..hi).copied().eq(lo..hi));
    }
    let mut drained = Vec::new();
    bits.drain(0, PAGE_LIMIT, |b| drained.push(b));
    assert_eq!(drained, reference.into_iter().collect::<Vec<_>>());
    assert!(bits.is_empty());
}

/// Serializes tests that touch `AHEAD` state or install/exercise `MEM_MAPPED` views.
static WATCH_TEST_LOCK: Mutex<()> = Mutex::new(());

struct MappedView {
    mapping: windows_sys::Win32::Foundation::HANDLE,
    base: usize,
    len: usize,
}

impl MappedView {
    fn new(blocks: usize) -> Self {
        let len = blocks * BLOCK;
        // SAFETY: creates an anonymous page-file-backed section and maps a read-write view.
        unsafe {
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                len as u32,
                std::ptr::null(),
            );
            assert!(!mapping.is_null(), "CreateFileMappingW failed");
            let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, len);
            assert!(!view.Value.is_null(), "MapViewOfFile failed");
            Self {
                mapping,
                base: view.Value as usize,
                len,
            }
        }
    }
}

impl Drop for MappedView {
    fn drop(&mut self) {
        unguarded(self.base, self.len);
        let first = self.base / PAGE;
        let last = (self.base + self.len).div_ceil(PAGE);
        journal_clear_range(first, last);
        // SAFETY: handle and view came from CreateFileMappingW / MapViewOfFile.
        unsafe {
            UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.base as *mut _,
            });
            CloseHandle(self.mapping);
        }
    }
}

#[test]
fn block_stripes_match_sorted_unique_locks_across_wraps() {
    const WIDTH: usize = STRIPE_BLOCKS * BLOCK;
    for first in 0..BLOCK_STRIPES {
        for count in 1..=BLOCK_STRIPES + 1 {
            let start = (first + 1) * WIDTH - 1;
            let end = (first + count) * WIDTH;
            let mut expected: Vec<_> = (first..first + count)
                .map(|i| block_stripe(i * STRIPE_BLOCKS))
                .collect();
            expected.sort_unstable();
            expected.dedup();
            assert!(block_stripe_indices(block_stripe_mask(start, end)).eq(expected));
        }
    }
}

#[test]
fn copy_back_stripes_deduplicate_overlaps_and_skip_empty_ranges() {
    const WIDTH: usize = STRIPE_BLOCKS * BLOCK;
    let wrap = BLOCK_STRIPES * WIDTH;
    let mut spans = [
        (wrap - 1, 2),
        (0, WIDTH),
        (2 * WIDTH, WIDTH),
        (4 * WIDTH, 0),
        (usize::MAX - 1, 8),
    ];
    let original = spans;
    let mut reported = Vec::new();
    let mask = opening_stripes(&mut spans, |at, len| reported.push((at, len)));
    assert_eq!(reported, original);
    assert!(block_stripe_indices(mask).eq([0, 2, BLOCK_STRIPES - 1]));
    assert_eq!(spans[0], (wrap - 1, wrap + 1));
    assert_eq!(spans[2], (2 * WIDTH, 3 * WIDTH));
    assert_eq!(spans[3], (4 * WIDTH, 4 * WIDTH));
    assert_eq!(spans[4], (usize::MAX - 1, usize::MAX));
    assert_eq!(opening_stripes(&mut [], |_, _| unreachable!()), 0);
    let mut empty = [(usize::MAX, 1), (0, 0)];
    assert_eq!(opening_stripes(&mut empty, |_, _| {}), 0);
    assert_eq!(block_stripe_mask(1, 0), 0);
    assert_eq!(block_stripe_mask(0, usize::MAX), u64::MAX);
}

#[test]
fn journal_striping_records_and_reads_across_64mib_boundary() {
    let base_page = 0x20_0000usize;
    let boundary = ((base_page >> JOURNAL_PAGE_STRIPE_SHIFT) + 1) << JOURNAL_PAGE_STRIPE_SHIFT;
    let first = boundary - 2;
    let last = boundary + 3;
    journal_clear_range(first, last);
    let pages = [(first, 0x0001u16), (boundary - 1, 0x0010), (boundary, 0x0100), (last - 1, 0x8000)];
    let read = journal_record_and_read(&pages, 77, first, last, true);
    assert_eq!(
        read,
        vec![(first, 77), (boundary - 1, 77), (boundary, 77), (last - 1, 77)]
    );
    let read2 = journal_read_range(first, last);
    assert_eq!(read2, read);
    journal_clear_range(first, last);
}

#[test]
fn subpages_accumulate_and_conservatively_promote_on_whole_page_write() {
    let first = 0x30_0000usize;
    let last = first + 2;
    journal_clear_range(first, last);
    assert!(dirty4k());

    let _ = journal_record_and_read(&[(first, 0x0002)], 10, first, last, true);
    // Same asking ORs sub-page bits instead of clobbering.
    let _ = journal_record_and_read(&[(first, 0x0040)], 10, first, last, true);
    let subs = subpages(first * PAGE, last * PAGE);
    assert_eq!(subs, vec![(first, 10, 0, 0x0042)]);

    // New asking sets prev_ask = 10 and resets mask to newly reported bits.
    let _ = journal_record_and_read(&[(first, 0x0008)], 11, first, last, true);
    let subs = subpages(first * PAGE, last * PAGE);
    assert_eq!(subs, vec![(first, 11, 10, 0x0008)]);

    // Non-kernel write must conservatively promote mask to u16::MAX (`0xFFFF`).
    journal_record_range(first, last, 12);
    let subs = subpages(first * PAGE, last * PAGE);
    assert_eq!(subs, vec![(first, 12, 11, u16::MAX)]);

    // Non-kernel `kernel_sub = false` record on second page also promotes existing entry to 0xFFFF.
    let _ = journal_record_and_read(&[(first + 1, 0x0001)], 13, first, last, true);
    let _ = journal_record_and_read(&[(first + 1, 0x0004)], 14, first, last, false);
    let subs = subpages(first * PAGE, last * PAGE);
    assert_eq!(
        subs,
        vec![(first, 12, 11, u16::MAX), (first + 1, 14, 13, u16::MAX)]
    );
    journal_clear_range(first, last);
}

#[test]
fn watchable_pages_filters_before_allocating_and_preserves_retries() {
    let views = [(1, PAGE + 1); 256];
    assert_eq!(watchable_pages(&views, |_| true).capacity(), 0);
    let ranges = [(0, 0), (3, 1), (1, PAGE), (PAGE + 1, 2 * PAGE + 1), (2, PAGE)];
    let mut queries = Vec::new();
    let pages = watchable_pages(&ranges, |at| {
        queries.push(at);
        at == PAGE
    });
    assert_eq!(queries, [0, PAGE, 0]);
    assert_eq!(pages, [(0, 1), (0, 1)]);
    assert_eq!(watchable_pages(&ranges, |_| false), [(0, 1), (1, 3), (0, 1)]);
}

#[test]
fn singleton_queries_match_eager_merging_including_failures() {
    // A successful [0, 3) bridges into three batches, covering [1, 10).
    // A failure must allow a duplicate to retry. The gap at 10 needs a query.
    let batches = [(3, 6), (5, 7), (7, 10), (12, 14), (20, 21)];
    let pieces = [
        (0, 3),
        (0, 3),
        (1, 10),
        (3, 4),
        (6, 10),
        (10, 12),
        (11, 14),
        (14, 16),
        (18, 19),
        (18, 19),
    ];
    for outcomes in 0..(1usize << pieces.len()) {
        // Reference: the previous per-success sort and merge. Index the
        // replies by call, so even two identical queries can differ.
        let mut expected = batches.to_vec();
        merge_page_intervals(&mut expected);
        let mut queries = Vec::new();
        for (first, last) in pieces {
            if !ahead_contains(&expected, first, last) {
                let success = outcomes & (1 << queries.len()) != 0;
                queries.push((first, last));
                if success {
                    expected.push((first, last));
                    merge_page_intervals(&mut expected);
                }
            }
        }
        let mut actual = batches.to_vec();
        let mut calls = Vec::new();
        ask_singletons(&pieces, &mut actual, |first, last| {
            let success = outcomes & (1 << calls.len()) != 0;
            calls.push((first, last));
            success
        });
        merge_page_intervals(&mut actual);
        assert_eq!(calls, queries, "outcomes {outcomes:b}");
        assert_eq!(actual, expected, "outcomes {outcomes:b}");
    }
}

#[test]
fn singleton_chains_reuse_one_slot_and_leave_gaps_uncovered() {
    let pieces: Vec<_> = (0..512)
        .flat_map(|i| [(4 * i, 4 * i + 2), (4 * i + 1, 4 * i + 3)])
        .collect();
    let mut covered = Vec::with_capacity(512);
    let capacity = covered.capacity();
    ask_singletons(&pieces, &mut covered, |_, _| true);
    assert_eq!(covered.capacity(), capacity);
    assert_eq!(covered.len(), 512);
    for (i, &range) in covered.iter().enumerate() {
        assert_eq!(range, (4 * i, 4 * i + 3));
    }
}

#[test]
fn ahead_partition_point_and_clean_ahead_or_journal() {
    let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let first = 0x40_0000usize;
    let last = first + 4;
    journal_clear_range(first, last);

    let mut intervals = vec![(first + 2, first + 4), (first, first + 2), (first + 10, first + 12)];
    merge_page_intervals(&mut intervals);
    assert_eq!(intervals, vec![(first, first + 4), (first + 10, first + 12)]);
    assert!(ahead_contains(&intervals, first, first + 4));
    assert!(ahead_contains(&intervals, first + 10, first + 12));
    assert!(!ahead_contains(&intervals, first, first + 5));
    assert!(!ahead_contains(&intervals, first + 4, first + 11));

    let prev = {
        let mut a = AHEAD.write().unwrap_or_else(|e| e.into_inner());
        let old = (
            std::mem::replace(&mut a.ranges, intervals),
            a.asked,
            a.kept,
            AHEAD_ACTIVE.load(Ordering::Acquire),
        );
        a.asked = 50;
        a.kept = false;
        AHEAD_ACTIVE.store(true, Ordering::Release);
        old
    };

    let _ = journal_record_and_read(&[(first + 1, 0x0001)], 40, first, last, true);
    let ep = clean_ahead_or_journal(first * PAGE, last * PAGE, 45, None)
        .expect("no write newer than 45 should hit fast path");
    assert_eq!(
        clean_ahead_or_journal(first * PAGE, last * PAGE, 45, Some(ep)),
        Some(ep)
    );
    // Unrelated page bump leaves [first, last) epoch intact.
    assert!(clean_ahead_or_journal(first * PAGE, last * PAGE, 45, Some(ep)).is_some());
    // Write inside [first, last) newer than 45 invalidates both epoch and clean check.
    let _ = journal_record_and_read(&[(first + 2, 0x0001)], 46, first, last, true);
    assert!(clean_ahead_or_journal(first * PAGE, last * PAGE, 45, Some(ep)).is_none());

    {
        let mut a = AHEAD.write().unwrap_or_else(|e| e.into_inner());
        a.ranges = prev.0;
        a.asked = prev.1;
        a.kept = prev.2;
        AHEAD_ACTIVE.store(prev.3, Ordering::Release);
    }
    journal_clear_range(first, last);
}

#[test]
fn clean_guarded_and_concurrent_veh_unaliased_writes_do_not_race() {
    let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    LIGHT_REFRESH_HERE.set(Some(true));
    let view = MappedView::new(3);
    let start = view.base;
    let end = start + view.len;

    // First refresh discovers MEM_MAPPED view, guards all 3 blocks, and publishes them.
    let (ask1, w1) = writes_guarded_marked(start, end, None).expect("MEM_MAPPED view");
    assert_eq!(w1.len(), 3);
    assert!(PUBLISHED.all(start / BLOCK, end / BLOCK));
    let ep = clean_guarded_or_journal(start, end, ask1, None)
        .expect("clean guarded range must satisfy clean_guarded_or_journal");
    assert_eq!(
        clean_guarded_or_journal(start, end, ask1, Some(ep)),
        Some(ep)
    );

    // Hammer concurrent VEH faults across 8 threads hitting the EXACT SAME 64 KiB block (block 0)
    // plus block 2 across multiple rounds. Every fault must succeed cleanly under BLOCK_LOCKS!
    for round in 0..8usize {
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::with_capacity(8);
        for tid in 0..8usize {
            let b = Arc::clone(&barrier);
            let addr0 = start + (tid * 64);
            let addr2 = start + 2 * BLOCK + (tid * 64);
            handles.push(std::thread::spawn(move || {
                b.wait();
                // SAFETY: writes into mapped RW/guarded view handled by our installed VEH.
                unsafe {
                    std::ptr::write_volatile(addr0 as *mut u64, (round as u64) << 16 | tid as u64);
                    std::ptr::write_volatile(addr2 as *mut u64, (round as u64) << 16 | tid as u64);
                }
                assert!(writable(addr0));
                assert!(writable(addr2));
            }));
        }
        for h in handles {
            h.join().expect("VEH thread panicked or faulted unhandled");
        }

        assert!(clean_guarded_or_journal(start, end, ask1, Some(ep)).is_none());
        let (ask_round, w_round) = writes_guarded_marked(start, end, None).expect("view");
        let pages: Vec<usize> = w_round.into_iter().filter(|&(_, a)| a == ask_round).map(|(p, _)| p).collect();
        assert_eq!(pages, vec![start / PAGE, start / PAGE + 2]);
        assert!(PUBLISHED.all(start / BLOCK, end / BLOCK));
    }

    // Also test simultaneous direct `try_open_guarded` calls on the same block.
    let fault_addr = start + BLOCK + 128;
    unsafe {
        // Trigger block 1 back to PAGE_READWRITE, then ensure clean & re-protected first:
        std::ptr::write_volatile(fault_addr as *mut u8, 1);
    }
    let _ = writes_guarded_marked(start, end, None).expect("view");
    let barrier = Arc::new(Barrier::new(6));
    let mut handles = Vec::with_capacity(6);
    for _ in 0..6 {
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            assert!(try_open_guarded(fault_addr));
            assert!(writable(fault_addr));
        }));
    }
    for h in handles {
        h.join().expect("concurrent try_open_guarded failed");
    }

    LIGHT_REFRESH_HERE.set(None);
}

#[test]
fn arm_stripes_off_lock_does_not_undo_already_protected_or_aliased_block() {
    let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    LIGHT_REFRESH_HERE.set(Some(true));
    let view = MappedView::new(2);
    let b0 = view.base / BLOCK;
    let b1 = b0 + 1;
    let p0 = view.base / PAGE;

    let _ = writes_guarded_marked(view.base, view.base + view.len, None).expect("MEM_MAPPED view");
    assert!(!writable(view.base) && accessible(view.base, false));
    assert!(!writable(b1 * BLOCK) && accessible(b1 * BLOCK, false));

    let (epoch, snap_view) = {
        let g = guards_read();
        assert!(g.protected.contains(&b0) && g.clean.contains(&b0));
        (g.remap_epoch, VIEW_EPOCH.load(Ordering::Acquire))
    };

    // Simulate a concurrent/duplicate arm_stripes_off_lock on already-protected block b0:
    // must enter the `else` branch without pushing b0 to `to_undo` or reverting to PAGE_READWRITE.
    let mut written = Vec::new();
    arm_stripes_off_lock(&[(b0, b0 + 1)], epoch, snap_view, &mut written);
    assert_eq!(written, vec![p0]);
    assert!(!writable(view.base) && accessible(view.base, false));
    assert!(PUBLISHED.all(b0, b0 + 1));
    {
        let g = guards_read();
        assert!(g.protected.contains(&b0));
        assert!(g.clean.contains(&b0));
    }

    // Also verify an aliased block in `g.alias` is never reverted to PAGE_READWRITE.
    {
        let mut g = guards_mut();
        g.protected.remove(&b1);
        g.clean.remove(&b1);
        g.dirty.remove(&b1);
        g.alias.entry(b1).or_default().insert(b0);
        g.alias_of.entry(b0).or_default().insert(b1);
    }
    written.clear();
    arm_stripes_off_lock(&[(b1, b1 + 1)], epoch, snap_view, &mut written);
    assert_eq!(written, vec![b1 * BLOCK / PAGE]);
    assert!(!writable(b1 * BLOCK) && accessible(b1 * BLOCK, false));
    {
        let mut g = guards_mut();
        g.alias.remove(&b1);
        if let Some(set) = g.alias_of.get_mut(&b0) {
            set.remove(&b1);
            if set.is_empty() {
                g.alias_of.remove(&b0);
            }
        }
        g.protected.insert(b1);
        g.clean.insert(b1);
    }

    // Verify stale epoch on an unguarded, unaliased block DOES restore PAGE_READWRITE.
    assert!(try_open_guarded(view.base));
    assert!(writable(view.base));
    written.clear();
    arm_stripes_off_lock(&[(b0, b0 + 1)], epoch.wrapping_sub(1), snap_view, &mut written);
    assert!(writable(view.base));

    // Concurrent arm_stripes_off_lock race across multiple threads must leave protected blocks read-only.
    for _ in 0..8 {
        assert!(try_open_guarded(view.base) || writable(view.base));
        {
            let mut g = guards_mut();
            g.protected.remove(&b0);
            g.clean.remove(&b0);
            g.dirty.insert(b0);
        }
        let (ep, sv) = (guards_read().remap_epoch, VIEW_EPOCH.load(Ordering::Acquire));
        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::with_capacity(4);
        for _ in 0..4 {
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                let mut w = Vec::new();
                arm_stripes_off_lock(&[(b0, b0 + 1)], ep, sv, &mut w);
            }));
        }
        for h in handles {
            h.join().expect("concurrent arm_stripes_off_lock thread panicked");
        }
        assert!(!writable(view.base) && accessible(view.base, false));
        let g = guards_read();
        assert!(g.protected.contains(&b0) && g.clean.contains(&b0));
    }

    LIGHT_REFRESH_HERE.set(None);
}

#[test]
fn writes_guarded_marked_waits_for_pending_journal_notes() {
    let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    LIGHT_REFRESH_HERE.set(Some(false));
    let view = MappedView::new(2);
    let b0 = view.base / BLOCK;
    let b1 = b0 + 1;
    let p0 = view.base / PAGE;
    let p1 = p0 + 1;
    let end = view.base + view.len;

    // Establish initial guarded clean state on [b0, b1+1).
    let _ = writes_guarded_marked(view.base, end, None).expect("MEM_MAPPED view");

    // Case 1: guarded.is_empty() branch must wait for overlapping PendingNote before reading JOURNALS.
    let note = PendingNote::acquire_for_pages(&[p0]).expect("pending note");
    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let started_t = Arc::clone(&started);
    let done_t = Arc::clone(&done);
    let handle = std::thread::spawn(move || {
        LIGHT_REFRESH_HERE.set(Some(false));
        started_t.store(true, Ordering::Release);
        let res = writes_guarded_marked(view.base, view.base + BLOCK, None).expect("view");
        done_t.store(true, Ordering::Release);
        LIGHT_REFRESH_HERE.set(None);
        res
    });

    while !started.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        !done.load(Ordering::Acquire),
        "writes_guarded_marked returned stale JOURNALS while PendingNote was active"
    );

    let write_ask1 = ASKED.fetch_add(1, Ordering::AcqRel) + 1;
    let _ = journal_record_and_read_marked(&[(p0, u16::MAX)], write_ask1, 0, 0, false, None);
    drop(note);

    let (ask_after1, out1) = handle.join().expect("worker panicked");
    assert!(done.load(Ordering::Acquire));
    assert!(ask_after1 > write_ask1);
    assert!(out1.contains(&(p0, write_ask1)));

    // Case 2: non-empty guarded branch drops its own PendingNote before waiting for peer PendingNote
    // (no self-deadlock) and reads both its own and the peer's journal entries.
    assert!(try_open_guarded(b1 * BLOCK));
    let note2 = PendingNote::acquire_for_pages(&[p0]).expect("pending note 2");
    let started2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let started2_t = Arc::clone(&started2);
    let done2_t = Arc::clone(&done2);
    let handle2 = std::thread::spawn(move || {
        LIGHT_REFRESH_HERE.set(Some(false));
        started2_t.store(true, Ordering::Release);
        let res = writes_guarded_marked(view.base, end, None).expect("view");
        done2_t.store(true, Ordering::Release);
        LIGHT_REFRESH_HERE.set(None);
        res
    });

    while !started2.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        !done2.load(Ordering::Acquire),
        "non-empty guarded branch returned before overlapping PendingNote drained"
    );

    let write_ask2 = ASKED.fetch_add(1, Ordering::AcqRel) + 1;
    let _ = journal_record_and_read_marked(&[(p0, u16::MAX)], write_ask2, 0, 0, false, None);
    drop(note2);

    let (ask_after2, out2) = handle2.join().expect("worker 2 panicked");
    assert!(done2.load(Ordering::Acquire));
    assert!(out2.contains(&(p0, write_ask2)));
    assert!(out2.contains(&(p1, ask_after2)));

    LIGHT_REFRESH_HERE.set(None);
}

#[test]
fn wait_off_lock_open_range_drains_active_stripes() {
    let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let block = 100usize;
    let stripe = block_stripe(block);
    let other_block = block + STRIPE_BLOCKS;

    // Unrelated stripe returns immediately even while `stripe` is active.
    OFF_LOCK_OPEN[stripe].fetch_add(1, Ordering::SeqCst);
    wait_off_lock_open_range(other_block, other_block + 1);

    // Overlapping wait_off_lock_open_range blocks until OFF_LOCK_OPEN[stripe] drains to 0.
    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let drained = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let started_t = Arc::clone(&started);
    let drained_t = Arc::clone(&drained);
    let h1 = std::thread::spawn(move || {
        started_t.store(true, Ordering::Release);
        wait_off_lock_open_range(block, block + 1);
        drained_t.store(true, Ordering::Release);
    });
    while !started.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(!drained.load(Ordering::Acquire));
    OFF_LOCK_OPEN[stripe].fetch_sub(1, Ordering::Release);
    h1.join().expect("drain thread panicked");
    assert!(drained.load(Ordering::Acquire));

    // Wide range (>= BLOCK_STRIPES stripes) drains all slots including the last stripe.
    let wide_stripe = BLOCK_STRIPES - 1;
    OFF_LOCK_OPEN[wide_stripe].fetch_add(1, Ordering::SeqCst);
    let drained_wide = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let drained_wide_t = Arc::clone(&drained_wide);
    let h_wide = std::thread::spawn(move || {
        wait_off_lock_open_range(0, BLOCK_STRIPES * STRIPE_BLOCKS + 1);
        drained_wide_t.store(true, Ordering::Release);
    });
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(!drained_wide.load(Ordering::Acquire));
    OFF_LOCK_OPEN[wide_stripe].fetch_sub(1, Ordering::Release);
    h_wide.join().expect("wide drain thread panicked");
    assert!(drained_wide.load(Ordering::Acquire));

    // End-to-end: protect() must wait for active OFF_LOCK_OPEN before VirtualProtect(PAGE_READONLY).
    let view = MappedView::new(1);
    let vb = view.base / BLOCK;
    let vs = block_stripe(vb);
    OFF_LOCK_OPEN[vs].fetch_add(1, Ordering::SeqCst);
    let p_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let p_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let p_started_t = Arc::clone(&p_started);
    let p_done_t = Arc::clone(&p_done);
    let h_prot = std::thread::spawn(move || {
        p_started_t.store(true, Ordering::Release);
        let mut g = guards_mut();
        protect(&mut g, vb, vb + 1);
        p_done_t.store(true, Ordering::Release);
    });
    while !p_started.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        !p_done.load(Ordering::Acquire),
        "protect() did not drain OFF_LOCK_OPEN before protecting"
    );
    let _ = set_block(vb, PAGE_READWRITE);
    OFF_LOCK_OPEN[vs].fetch_sub(1, Ordering::Release);
    h_prot.join().expect("protect thread panicked");
    assert!(p_done.load(Ordering::Acquire));
    assert!(!writable(view.base) && accessible(view.base, false));
}

/// `asked_any` short-circuits without allocating and `writes_into`
/// reuses the caller's buffer, both honoring ahead bounds
/// (LarpCity #5646, adapted to the sharded journal + `AHEAD` ranges).
#[test]
fn asked_any_and_writes_into_reuse_buffer_and_honor_ahead_bounds() {
    let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let first = 0x50_0000usize;
    let last = first + 4;
    journal_clear_range(first, last);

    let _ = journal_record_and_read(&[(first, 0x0001)], 39, first, last, true);
    let _ = journal_record_and_read(&[(first + 1, 0x0001)], 42, first, last, true);
    let _ = journal_record_and_read(&[(first + 3, 0x0001)], 41, first, last, true);

    let prev = {
        let mut a = AHEAD.write().unwrap_or_else(|e| e.into_inner());
        let old = (
            std::mem::replace(&mut a.ranges, vec![(first, first + 2)]),
            a.asked,
            a.kept,
            AHEAD_ACTIVE.load(Ordering::Acquire),
        );
        a.asked = 50;
        a.kept = false;
        AHEAD_ACTIVE.store(true, Ordering::Release);
        old
    };

    let (cov_start, cov_end) = (first * PAGE, (first + 2) * PAGE);
    // Empty and ahead-uncovered ranges return None without reaching the kernel.
    assert_eq!(asked_any(cov_start, cov_start, |_, _| true), None);
    assert_eq!(asked_any((first + 2) * PAGE, (first + 4) * PAGE, |_, _| true), None);
    // A covered range checks the predicate without allocating.
    assert_eq!(asked_any(cov_start, cov_end, |_, w| w >= 42), Some(true));
    assert_eq!(asked_any(cov_start, cov_end, |_, w| w > 42), Some(false));
    assert_eq!(asked_any(cov_start, cov_start + PAGE, |_, w| w >= 42), Some(false));

    // Covered writes fill `out` in order and preserve caller capacity across reuse.
    let mut out = Vec::with_capacity(16);
    let cap_before = out.capacity();
    assert_eq!(writes_into(cov_start, cov_end, &mut out), Some(50));
    assert_eq!(out, vec![(first, 39), (first + 1, 42)]);
    out.clear();
    assert_eq!(writes_into(cov_start, cov_end, &mut out), Some(50));
    assert_eq!(out, vec![(first, 39), (first + 1, 42)]);
    assert_eq!(out.capacity(), cap_before);

    {
        let mut a = AHEAD.write().unwrap_or_else(|e| e.into_inner());
        a.ranges = prev.0;
        a.asked = prev.1;
        a.kept = prev.2;
        AHEAD_ACTIVE.store(prev.3, Ordering::Release);
    }
    journal_clear_range(first, last);
}

/// Every way an asking of view memory ends leaves in a reused list what
/// it leaves in a new one, whatever the last use left there.
#[test]
fn a_reused_list_holds_only_the_writes_of_the_last_asking() {
    const STALE: (usize, u64) = (usize::MAX, u64::MAX);
    let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    LIGHT_REFRESH_HERE.set(Some(true));
    let view = MappedView::new(3);
    let (start, end) = (view.base, view.base + view.len);
    let page = start / PAGE;
    let pages = |out: &[(usize, u64)]| out.iter().map(|w| w.0).collect::<Vec<_>>();
    let mut out = vec![STALE; 64];
    let (at, capacity) = (out.as_ptr(), out.capacity());

    // The first asking guards the blocks and finds all of them written.
    let mut marks = Vec::new();
    let now = writes_guarded_marked_into(start, end, Some(&mut marks), &mut out).expect("view");
    assert_eq!(out, [(page, now), (page + 1, now), (page + 2, now)]);
    assert!(!marks.is_empty());

    // Published as clean: the journal alone, by both ways in.
    let first = out.clone();
    out.fill(STALE);
    assert!(writes_guarded_marked_into(start, end, None, &mut out).expect("view") > now);
    assert_eq!(out, first);
    out.fill(STALE);
    assert!(writes_marked_into(start, end, true, None, &mut out).expect("view") > now);
    assert_eq!(out, first);
    // Fewer pages than the use before.
    assert!(writes_marked_into(start + PAGE, start + 2 * PAGE, true, None, &mut out).is_some());
    assert_eq!(pages(&out), [page + 1]);

    // A block written since is open again: found through the guards.
    // SAFETY: inside the mapped view; its guard is opened by the handler.
    unsafe { std::ptr::write_volatile((start + PAGE) as *mut u8, 1) };
    out.fill(STALE);
    let later = writes_marked_into(start, end, true, None, &mut out).expect("view");
    assert_eq!(out, [(page, now), (page + 1, later), (page + 2, now)]);

    // Light refresh off: the guards are asked and none was opened.
    LIGHT_REFRESH_HERE.set(Some(false));
    let before = out.clone();
    out.fill(STALE);
    assert!(writes_guarded_marked_into(start, end, None, &mut out).is_some());
    assert_eq!(out, before);
    assert_eq!(writes_guarded_marked(start, end, None).expect("view").1, before);
    LIGHT_REFRESH_HERE.set(Some(true));

    // Nothing asked, and nothing that can say: empty, not the last use's.
    out.push(STALE);
    assert!(writes_guarded_marked_into(start, start, None, &mut out).is_some());
    assert!(out.is_empty());
    out.push(STALE);
    assert!(writes_marked_into(start, start, true, None, &mut out).is_some());
    assert!(out.is_empty());
    let heap = vec![0u8; 4 * PAGE];
    let inside = (heap.as_ptr() as usize).next_multiple_of(PAGE);
    out.push(STALE);
    assert_eq!(writes_marked_into(inside, inside + PAGE, false, None, &mut out), None);
    assert!(out.is_empty());
    assert_eq!((out.as_ptr(), out.capacity()), (at, capacity));
    LIGHT_REFRESH_HERE.set(None);
}

#[test]
#[ignore]
fn benchmark_asked_any_and_writes_into_zero_alloc() {
    use std::hint::black_box;
    use std::time::Instant;

    let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let first = 0x54_0000usize;
    let last = first + 4096;
    journal_clear_range(first, last);
    for p in (first..last).step_by(2) {
        let asking = if p % 64 == 0 { 100 } else { 50 };
        let _ = journal_record_and_read(&[(p, 0x0001)], asking, first, last, true);
    }
    let prev = {
        let mut a = AHEAD.write().unwrap_or_else(|e| e.into_inner());
        let old = (
            std::mem::replace(&mut a.ranges, vec![(first, last)]),
            a.asked,
            a.kept,
            AHEAD_ACTIVE.load(Ordering::Acquire),
        );
        a.asked = 100;
        a.kept = false;
        AHEAD_ACTIVE.store(true, Ordering::Release);
        old
    };

    const QUERIES: usize = 200_000;
    let ranges: Vec<(usize, usize)> = (0..64).map(|i| (first + i * 64, first + i * 64 + 64)).collect();

    // 1. Allocating collect + scan vs short-circuiting `asked_any`.
    let t0 = Instant::now();
    let mut old_any = 0usize;
    for i in 0..QUERIES {
        let (a, b) = ranges[i & 63];
        let v: Vec<(usize, u64)> = journal_read_range_marked(a, b, None);
        old_any += usize::from(black_box(&v).iter().any(|&(_, w)| w >= 100));
    }
    let old_any_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let mut new_any = 0usize;
    for i in 0..QUERIES {
        let (a, b) = ranges[i & 63];
        let hit = asked_any(black_box(a * PAGE), black_box(b * PAGE), |_, w| w >= 100);
        new_any += usize::from(hit == Some(true));
    }
    let new_any_ms = t1.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(old_any, new_any);

    // 2. Allocating fresh `Vec` per call vs `writes_into` reusing scratch.
    let t2 = Instant::now();
    let mut old_pages = 0usize;
    for i in 0..QUERIES {
        let (a, b) = ranges[i & 63];
        let v: Vec<(usize, u64)> = journal_read_range_marked(a, b, None);
        old_pages += black_box(&v).len();
    }
    let old_writes_ms = t2.elapsed().as_secs_f64() * 1000.0;

    let t3 = Instant::now();
    let mut new_pages = 0usize;
    let mut scratch = Vec::new();
    for i in 0..QUERIES {
        let (a, b) = ranges[i & 63];
        scratch.clear();
        let _ = writes_into(black_box(a * PAGE), black_box(b * PAGE), &mut scratch);
        new_pages += black_box(&scratch).len();
    }
    let new_writes_ms = t3.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(old_pages, new_pages);

    println!(
        "watch asked_any vs allocating collect+scan (32 entries/range x {QUERIES}): old={old_any_ms:.2} ms -> new={new_any_ms:.2} ms ({:.2}x)",
        old_any_ms / new_any_ms
    );
    println!(
        "watch writes_into vs allocating fresh Vec (32 entries/range x {QUERIES}): old={old_writes_ms:.2} ms -> new={new_writes_ms:.2} ms ({:.2}x)",
        old_writes_ms / new_writes_ms
    );

    {
        let mut a = AHEAD.write().unwrap_or_else(|e| e.into_inner());
        a.ranges = prev.0;
        a.asked = prev.1;
        a.kept = prev.2;
        AHEAD_ACTIVE.store(prev.3, Ordering::Release);
    }
    journal_clear_range(first, last);
}
