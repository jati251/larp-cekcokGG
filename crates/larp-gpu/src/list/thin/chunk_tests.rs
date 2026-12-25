use super::*;

#[test]
fn fixed_writer_matches_slice_encoding_for_mixed_commands() {
    let mut front = Front::default();
    front.put([CLOSE]);
    assert!(front.words.is_empty());
    front.begin(0, std::ptr::null());
    front.words.shrink_to_fit();
    let mut reference = vec![RESET | (1 << 16), 0];
    let mut emit = |op: u64, args: &[u64]| {
        reference.push(op | (args.len() as u64) << 16);
        reference.extend_from_slice(args);
    };
    for i in 0..20 {
        front.put([TABLE, i, u64::MAX, 0]);
        emit(TABLE, &[i, u64::MAX, 0]);
        front.put([ROOT_VIEW, i << 32, 0, i]);
        emit(ROOT_VIEW, &[i << 32, 0, i]);
        front.put([BARRIER_GROUPS, i, 0]);
        emit(BARRIER_GROUPS, &[i, 0]);
    }
    front.put([CLOSE]);
    emit(CLOSE, &[]);
    assert_eq!(front.words, reference);
    assert!(commands(&front.words).eq(commands(&reference)));
}

#[test]
fn fixed_commands_cross_the_chunk_boundary_as_a_unit() {
    let mut list = super::upload_tests::closed_list();
    let front = list.thin.get_mut().unwrap();
    front.begin(0, std::ptr::null());
    let recording = front.recording.clone().unwrap();
    // Inspect the stream without scheduling a translator.
    held(&recording.inner).scheduled = true;

    let this: This = (&raw mut *list).cast_const().cast();
    let mut expected = vec![RESET | (1 << 16), 0];
    while expected.len() + 2 < chunk() {
        topology(this, 4);
        expected.extend([Plain::TOPOLOGY as u64 | (1 << 16), 4]);
    }
    assert_eq!(recording.handed.load(Acquire), 0);
    draw_indexed(this, 12, 3, 5, -7, 9);
    expected.extend([
        Plain::DRAW_INDEXED as u64 | (5 << 16),
        12,
        3,
        5,
        (-7i32) as u64,
        9,
    ]);
    assert_eq!(recording.handed.load(Acquire), 1);
    graphics_view(this, 6, u64::MAX);
    locked_front(this).close();
    topology(this, 0);
    assert!(locked_front(this).words.is_empty());

    let inner = held(&recording.inner);
    assert_eq!(inner.chunks.len(), 2);
    assert_eq!(inner.chunks[0], expected);
    let decoded: Vec<_> = commands(&inner.chunks[0]).collect();
    assert_eq!(decoded[0], (RESET, &[0][..]));
    assert_eq!(decoded.last(), Some(&(Plain::DRAW_INDEXED as u64, &[12, 3, 5, (-7i32) as u64, 9][..])));
    assert!(decoded[1..decoded.len() - 1].iter().all(|&c| c == (Plain::TOPOLOGY as u64, &[4][..])));
    assert_eq!(commands(&inner.chunks[1]).last(), Some((CLOSE, &[][..])));
    assert_eq!(
        inner.chunks[1],
        [Plain::GRAPHICS_VIEW as u64 | (2 << 16), 6, u64::MAX, CLOSE]
    );
}

#[test]
fn appending_during_translation_preserves_order_and_word_addresses() {
    let mut inner = Inner::default();
    inner.chunks.push(vec![0]);
    let first = inner.next_chunk().unwrap();
    let words = first.as_ptr();
    for i in 1..=128 {
        inner.chunks.push(vec![i]);
    }
    inner.finish_chunk(first);
    for i in 1..=128 {
        let next = inner.next_chunk().unwrap();
        assert_eq!(next, [i]);
        inner.finish_chunk(next);
    }
    assert!(inner.next_chunk().is_none());
    let slots = inner.chunks.as_ptr();
    let kept = inner.take_finished();
    assert_eq!(kept.as_ptr(), slots);
    assert_eq!(kept.len(), 129);
    assert_eq!(kept[0].as_ptr(), words);
    assert_eq!(kept[128], [128]);
    assert!(inner.chunks.is_empty());
    assert_eq!(inner.finished, 0);
}

#[test]
fn close_recycles_only_the_completed_prefix() {
    let mut inner = Inner::default();
    inner.chunks.extend([vec![1], vec![2], vec![3]]);
    let first = inner.next_chunk().unwrap();
    inner.finish_chunk(first);
    assert_eq!(inner.take_finished(), [vec![1]]);
    let second = inner.next_chunk().unwrap();
    assert_eq!(second, [2]);
    inner.finish_chunk(second);
    inner.chunks.push(vec![4]);
    assert_eq!(inner.take_all(), [vec![3], vec![4], vec![2]]);
}

#[test]
fn drop_skips_the_slot_of_a_lost_chunk() {
    let mut inner = Inner::default();
    inner.chunks.extend([vec![1], vec![2], vec![3]]);
    let first = inner.next_chunk().unwrap();
    inner.finish_chunk(first);
    drop(inner.next_chunk().unwrap());
    assert_eq!(inner.take_all(), [vec![3], vec![1]]);
}

#[test]
fn hand_over_counts_nonempty_chunks_across_a_pause() {
    let mut front = Front::default();
    front.begin(0, std::ptr::null());
    let recording = front.recording.clone().unwrap();
    // Reserve the job here so no global worker races either drain.
    held(&recording.inner).scheduled = true;
    let words = front.words.as_ptr();
    front.hand_over();
    front.hand_over();
    assert_eq!(recording.handed.load(Acquire), 1);
    assert!(recording.run(true).is_none());
    assert_eq!(recording.translated.load(Acquire), 1);
    assert!(!recording.done());
    {
        let mut inner = held(&recording.inner);
        assert!(!inner.scheduled && !inner.has_pending());
        assert_eq!(inner.finished, 1);
        assert_eq!(inner.chunks[0].as_ptr(), words);
        assert_eq!(inner.chunks[0][0] & 0xffff, RESET);
        inner.scheduled = true;
    }
    front.close();
    front.close();
    assert_eq!(recording.handed.load(Acquire), 2);
    assert_eq!(recording.translated.load(Acquire), 1);
    assert!(recording.run(false).is_none());
    assert_eq!(recording.translated.load(Acquire), 2);
    assert!(recording.done());
    let inner = held(&recording.inner);
    assert!(inner.closed && !inner.scheduled);
    assert!(inner.chunks.is_empty());
    assert_eq!(inner.finished, 0);
}
