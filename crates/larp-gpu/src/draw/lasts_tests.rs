use super::{
    BUILT_KEEP_BYTES, BUILT_POOL_BUDGET_BYTES, BUILT_POOL_MOST, Built, BuiltPool, Counts, LASTS_SHIFT, Lasts, OWED,
};

#[test]
fn lasts_and_dirty_mask_separate_buffers_textures_and_openings() {
    let mut built = Built::default();
    built.words.resize(4, 0);
    built.entries = vec![
        0 | ((Lasts::Buffers as u32) << LASTS_SHIFT),
        1 | ((Lasts::List as u32) << LASTS_SHIFT),
        2 | OWED | ((Lasts::Opening as u32) << LASTS_SHIFT),
    ];
    built.owe();
    assert_eq!(built.owed, 1);
    assert!(built.owes(2));
    assert_eq!(
        built.lasts_mask,
        (1 << (Lasts::Buffers as u8)) | (1 << (Lasts::List as u8)) | (1 << (Lasts::Opening as u8))
    );

    let base = Counts { moved: 1, buffers: 10, textures: 20, objects: 30 };
    let tex_only = Counts { moved: 1, buffers: 10, textures: 21, objects: 30 };
    let buf_changed = Counts { moved: 1, buffers: 11, textures: 20, objects: 30 };
    assert_eq!(built.lasts_mask & base.dirty_mask(tex_only), 0);
    assert_ne!(built.lasts_mask & base.dirty_mask(buf_changed), 0);
    assert_eq!(Lasts::of((Lasts::Textures as u32) << LASTS_SHIFT), Lasts::Textures);
}

#[test]
fn only_transient_tables_retain_snapshots() {
    let mut built = Built::default();
    built.entries.resize(128, 0);
    built.prepare_snapshots(0);
    assert_eq!(built.records.capacity(), 0);
    built.prepare_snapshots(1);
    assert_eq!(built.records.len(), 128);
    built.records[0] = [42; 4];
    built.prepare_snapshots(0);
    assert!(built.records.is_empty());
    built.prepare_snapshots(1);
    assert_eq!(built.records[0], [0; 4]);
}

#[test]
fn built_pool_enforces_aggregate_budget() {
    let mut oversized = Box::new(Built::default());
    oversized.records.reserve(BUILT_KEEP_BYTES / std::mem::size_of::<[u64; 4]>() + 8);
    oversized.words.reserve(BUILT_KEEP_BYTES / std::mem::size_of::<u32>() + 8);
    oversized.reuse();
    assert!(oversized.retained_bytes() <= 9 * BUILT_KEEP_BYTES);

    let mut pool = BuiltPool::default();
    for _ in 0..64 {
        let mut b = Box::new(Built::default());
        b.entries.reserve(1024);
        b.words.reserve(1024);
        b.records.reserve(128);
        b.before.reserve(1024);
        b.owing.reserve(512);
        b.at.reserve(2048);
        b.found.reserve(512);
        b.bytes.reserve(512);
        b.before_bytes.reserve(512);
        pool.recycle(b);
    }

    assert!(pool.len() <= BUILT_POOL_MOST);
    assert!(pool.bytes() <= BUILT_POOL_BUDGET_BYTES);
    let actual: usize = pool.items.iter().map(|b| b.retained_bytes()).sum();
    assert_eq!(pool.bytes(), actual);

    while pool.len() > 0 {
        let _ = pool.take();
    }
    assert_eq!(pool.len(), 0);
    assert_eq!(pool.bytes(), 0);
}

#[test]
fn incremental_owing_carry_and_dirty_mark_match_full_owe() {
    use super::{Entry, Own, walked};

    let assert_matches_owe = |built: &Built| {
        let mut expected = Built {
            entries: built.entries.clone(),
            words: built.words.clone(),
            ..Default::default()
        };
        expected.owe();
        assert_eq!(built.owed, expected.owed);
        assert_eq!(built.owing, expected.owing);
        assert_eq!(built.lasts_mask, expected.lasts_mask);
    };

    // 1. Fresh build across multiple 64-slot bitset words (slots 0, 63, 64, 129).
    let mut built = Built {
        entries: vec![0, 63, 64, 129],
        words: vec![0; 130],
        at: vec![0; 130],
        ..Default::default()
    };
    built.prepare_snapshots(1);
    built.reset_owing();
    let initial = [
        Entry { word: 10, owed: false, lasts: Lasts::Buffers, own: Own::None },
        Entry { word: 20, owed: true, lasts: Lasts::Textures, own: Own::None },
        Entry { word: 30, owed: false, lasts: Lasts::Opening, own: Own::None },
        Entry { word: 40, owed: false, lasts: Lasts::List, own: Own::Place },
    ];
    let mut lasts_mask = 0u8;
    for (i, entry) in initial.iter().enumerate() {
        let k = built.entries[i] & crate::tablefill::INDEX;
        assert!(built.write_entry(i, 1, [i as u64 + 1; 4], entry));
        built.note_owed(k, entry.owed, entry.lasts, &mut lasts_mask);
    }
    built.lasts_mask = lasts_mask;
    assert_matches_owe(&built);

    // 2. Standing `mark_dirty_owed` marks only matching non-owed classes without double counting.
    let dirty_buf_tex = (1u8 << (Lasts::Buffers as u8)) | (1u8 << (Lasts::Textures as u8));
    built.mark_dirty_owed(dirty_buf_tex);
    assert_matches_owe(&built);
    assert!(built.owes(0) && built.owes(63) && !built.owes(64) && !built.owes(129));
    // Repeating the same dirty mask is idempotent.
    built.mark_dirty_owed(dirty_buf_tex);
    assert_matches_owe(&built);

    // 3. Carry dirty and unchanged entries alongside a newly owed write.
    built.reset_owing();
    built.before = built.entries.clone();
    built.entries = vec![0, 63, 64, 129];
    built.found.clear();
    let dirty_open = (1u8 << (Lasts::Opening as u8)) & built.lasts_mask;
    let mut lasts_mask = 0u8;
    // Carry entries 0, 1, 2; rebuild entry 3 as newly owed.
    for i in 0..3 {
        let k = built.entries[i] & crate::tablefill::INDEX;
        let old = built.before[i];
        built.carry_entry(i, k, old, dirty_open, &mut lasts_mask);
    }
    assert!(built.found.is_empty(), "`found` stays empty until first non-carried entry");
    built.mark_found(129);
    assert_eq!(built.found.len(), built.words.len().div_ceil(64));
    assert_ne!(built.found[129 / 64] & (1 << (129 % 64)), 0);
    let rebuilt3 = Entry { word: 41, owed: true, lasts: Lasts::List, own: Own::None };
    assert!(built.write_entry(3, 1, [99; 4], &rebuilt3));
    built.note_owed(129, rebuilt3.owed, rebuilt3.lasts, &mut lasts_mask);
    built.lasts_mask = lasts_mask;
    assert_matches_owe(&built);
    assert!(built.owes(0) && built.owes(63) && built.owes(64) && built.owes(129));

    // 4. Rebuild one of two entries sharing a slot.
    built.before = vec![
        walked(5, &Entry { word: 1, owed: true, lasts: Lasts::Buffers, own: Own::None }),
        walked(5, &Entry { word: 2, owed: true, lasts: Lasts::Textures, own: Own::None }),
    ];
    built.entries = built.before.clone();
    built.words.resize(16, 0);
    built.words[5] = 2;
    built.at.resize(16, 0);
    built.reset_owing();
    built.entries = vec![5, 5];
    let mut lasts_mask = 0u8;
    // Carry entry 0 (stays OWED), rebuild entry 1 as !OWED with unchanged word.
    let old0 = built.before[0];
    built.carry_entry(0, 5, old0, 0, &mut lasts_mask);
    let ready1 = Entry { word: 2, owed: false, lasts: Lasts::List, own: Own::Place };
    assert!(!built.write_entry(1, 1, [7; 4], &ready1));
    built.note_owed(5, ready1.owed, ready1.lasts, &mut lasts_mask);
    built.lasts_mask = lasts_mask;
    assert_matches_owe(&built);
    assert_eq!(built.owed, 1);
    assert!(built.owes(5));

    // A standing read of the last entry cleared the shared bit. Carrying
    // both records unchanged must recover the first entry's pending work.
    built.owing[0] = 0;
    built.before = built.entries.clone();
    built.reset_owing();
    let mut mask = 0;
    for i in 0..2 {
        built.carry_entry(i, 5, built.before[i], 0, &mut mask);
    }
    built.lasts_mask = mask;
    assert_matches_owe(&built);
    assert!(built.owes(5));
}
