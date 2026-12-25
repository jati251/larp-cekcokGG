use super::*;

#[test]
fn barrier_folding_requires_shared_work_in_the_same_fence_group() {
    let commands = || Some((GPU_COMMANDS, Repeat::default(), false));
    let barriers = || Some((GPU_BARRIERS, Repeat::default(), false));
    assert!(!can_fold_here(false, false, false, commands));
    assert!(!can_fold_here(false, false, false, || None));
    assert!(can_fold_here(false, false, false, barriers));
    assert!(can_fold_here(false, true, false, commands));
    assert!(can_fold_here(true, false, true, commands));
    assert!(!can_fold_here(false, false, true, barriers));
    assert!(can_fold_here(false, false, false, || Some((GPU_COMMANDS, Repeat::default(), true))));
    let repeated = Repeat { again: true, syncs: true, worked: false };
    assert!(can_fold_here(false, false, false, || Some((GPU_EMPTY, repeated, false))));
}

#[test]
fn used_lately_keeps_two_colliding_reads_and_invalidates_only_the_writer() {
    let a = 0x1000;
    let mut collisions = (a + 16..).step_by(16).filter(|&p| held_lately_set(p) == held_lately_set(a));
    let (b, c) = (collisions.next().unwrap(), collisions.next().unwrap());
    let set = UsedSet::default();
    set.update(a, Some(1));
    set.update(b, Some(2));
    assert!(set.hit(a, 1) && set.hit(b, 2));
    set.update(c, Some(3));
    assert!(!set.hit(a, 1) && set.hit(b, 2) && set.hit(c, 3));
    set.update(b, Some(4));
    assert!(!set.hit(b, 2) && set.hit(b, 4));
    set.update(b, None);
    assert!(!set.hit(b, 4) && set.hit(c, 3));
    set.clear();
    assert!(!set.hit(c, 3));
}

#[test]
fn deferred_gap_needs_matching_epoch_and_contained_range() {
    let mut gap = TakenGap::default();
    assert!(gap.allows(20, 8, 2, |_, _| Some((10, 40))));
    assert!(gap.allows(10, 30, 2, |_, _| panic!("cache hit")));
    assert!(!gap.allows(10, 31, 2, |_, _| None));
    assert!(gap.allows(20, 8, 2, |_, _| Some((10, 40))));
    assert!(!gap.allows(20, 8, 4, |_, _| None));
    assert!(gap.allows(20, 8, 4, |_, _| Some((10, 40))));
    assert!(!gap.allows(9, 8, 4, |_, _| None));
}

#[test]
#[ignore = "requires an isolated D3D12 device"]
fn note_rt_write_bumps_only_rt_epoch() {
    let list = host().expect("D3D12 host").new_list().unwrap();
    let indirect = list.indirect_epoch();
    let rt = list.rt_write_epoch();
    list.note_rt_write();
    list.note_rt_write();
    assert_eq!(list.rt_write_epoch(), rt + 2);
    assert_eq!(list.indirect_epoch(), indirect);
    assert!(list.rt_write.load(Ordering::Relaxed));
    list.close();
    list.release();
}

#[test]
fn held_lately_retains_two_colliding_copies() {
    let cache: HeldLately = std::array::from_fn(|_| HeldSet::default());
    let a = 0x1000;
    let b = (a + 16..).step_by(16).find(|&p| held_lately_set(p) == held_lately_set(a)).unwrap();
    for copy in [a, b] {
        let set = &cache[held_lately_set(copy)];
        assert!(!set.contains(copy));
        set.remember(copy);
    }
    for copy in [a, b, a, b] {
        assert!(cache[held_lately_set(copy)].contains(copy));
    }
}

#[test]
fn scoped_uav_inputs_deduplicate_by_resource_or_fall_back_as_a_unit() {
    let pieces = [(1, 4), (2, 2), (1, 9), (3, 0), (2, 1)];
    let inputs = scoped_inputs(pieces.into_iter(), |(id, _)| id).unwrap();
    assert_eq!(&inputs[..], &[(1, 4), (2, 2), (3, 0)]);
    assert!(!inputs.spilled());
    assert_eq!(scoped_inputs((0..80).map(|i| i % 8), |id| id).unwrap().len(), 8);
    assert!(scoped_inputs(0..9, |id| id).is_none());
    assert!(scoped_inputs(std::iter::empty(), |id| id).is_none());
}

#[test]
fn fenced_repeated_and_individually_timed_lists_cannot_take_following_maintenance() {
    assert!(can_append_prelude(true, false, false));
    assert!(!can_append_prelude(true, true, false));
    assert!(!can_append_prelude(false, false, false));
    assert!(!can_append_prelude(true, false, true));
}

#[test]
fn a_trailing_prelude_can_take_copybacks_when_no_title_tail_is_open() {
    assert!(share_trailing_prelude(false, true, true));
    assert!(!share_trailing_prelude(true, true, true));
    assert!(!share_trailing_prelude(false, false, true));
    assert!(!share_trailing_prelude(false, true, false));
}

#[test]
fn a_twin_copy_covers_only_contained_subresources_of_the_same_pair() {
    let whole = crate::barriers::WHOLE;
    let shape = [3, 4, 1];
    let region = [1, 2, 1, 2, 0, 1];
    let flat = [5, 0, 0, 0, 0, 0];
    let pair = |sub| TwinSync::for_copy(1, 2, sub, shape, false).unwrap();
    let synced = pair(region);
    assert!(pair([0, 3, 0, 4, 0, 1]).is_whole(shape));
    assert!(!synced.is_whole(shape));
    assert!(!pair(whole).is_whole([3, 4, 2]));
    assert!(pair(whole).covers(synced));
    assert!(synced.covers(pair(flat)));
    assert_eq!(pair(flat), pair([2, 1, 1, 1, 0, 1]));
    assert!(!synced.covers(pair([2, 1, 1, 3, 0, 1])));
    assert!(!synced.covers(pair([0, 1, 1, 1, 0, 1])));
    assert!(!synced.covers(pair(whole)));
    assert!(!synced.covers(TwinSync::for_copy(3, 2, flat, shape, false).unwrap()));
    assert!(!synced.covers(TwinSync::for_copy(1, 3, flat, shape, false).unwrap()));
    assert!(TwinSync::for_copy(1, 2, whole, shape, true).is_none());
    assert!(TwinSync::for_copy(1, 2, flat, [3, 4, 2], false).is_none());
    assert!(TwinSync::for_copy(1, 2, [12, 0, 0, 0, 0, 0], shape, false).is_none());
    assert!(TwinSync::for_copy(1, 2, [0, 1, 0, 1, 1, 1], shape, false).is_none());
    let one = |sub| TwinSync::for_copy(1, 2, sub, [1, 1, 1], false);
    assert_eq!(one(whole), one([0; 6]));
    assert_eq!(one(whole), one([0, 1, 0, 1, 0, 1]));
}

#[test]
fn only_read_only_commands_retain_a_twin_sync() {
    assert_eq!(work_after_command(GPU_TWIN_SYNCED, || true), GPU_TWIN_SYNCED);
    assert_eq!(work_after_command(GPU_TWIN_SYNCED, || false), GPU_COMMANDS);
    for work in [GPU_EMPTY, GPU_BARRIERS, GPU_COMMANDS] {
        assert_eq!(work_after_command(work, || panic!("no synchronized twin")), GPU_COMMANDS);
    }
}

#[test]
fn compare_uses_the_title_or_copy_back_tail_when_present() {
    assert!(new_tail_list_if_needed(true, || panic!("a title or copy-back list is already open")).is_none());
    assert_eq!(new_tail_list_if_needed(false, || "compare"), Some("compare"));
}

#[test]
fn folded_title_barriers_run_after_their_own_fills() {
    use crate::barriers::{Batch, FULL, Global};
    use PreludeWork::{Fills, TitleBarriers};

    let narrower = Global { sync: [0, 0], access: [0, 0] };
    let full = || Batch::new(&[FULL], &[]);
    let mut prelude = Vec::new();
    queue_prelude(&mut prelude, false, vec![1]);
    queue_barriers(&mut prelude, vec![full(), full()]);
    queue_barriers(&mut prelude, vec![Batch::new(&[narrower], &[]), full()]);
    queue_prelude(&mut prelude, true, vec![2]);
    queue_barriers(&mut prelude, vec![full()]);
    assert!(matches!(
        prelude.as_slice(),
        [Fills(first), TitleBarriers(global), Fills(second), TitleBarriers(tail)]
            if first == &[1] && second == &[2]
                && global.iter().map(Batch::full).eq([true, false, true])
                && tail.iter().map(Batch::full).eq([true])
    ));
}

#[test]
fn folded_global_wait_shares_a_repeated_wait_only_when_adjacent() {
    use crate::barriers::{Batch, FULL};
    use PreludeWork::{Fills, Sync, TitleBarriers};

    let mut prelude = Vec::new();
    queue_prelude(&mut prelude, true, vec![]);
    queue_barriers(&mut prelude, vec![Batch::new(&[FULL], &[])]);
    queue_prelude(&mut prelude, false, vec![1]);
    queue_barriers(&mut prelude, vec![Batch::new(&[FULL], &[])]);
    assert!(matches!(prelude.as_slice(), [Sync, Fills(fills), TitleBarriers(batches)]
        if fills == &[1] && batches.len() == 1 && batches[0].full()));
}

#[test]
fn adjacent_preludes_preserve_wait_order() {
    use PreludeWork::{Fills, Sync};

    let mut prelude = Vec::new();
    queue_prelude(&mut prelude, true, vec![]);
    queue_prelude(&mut prelude, true, vec![1]);
    queue_prelude(&mut prelude, false, vec![2, 3]);
    queue_prelude(&mut prelude, true, vec![4]);
    assert!(matches!(prelude.as_slice(), [Sync, Fills(a), Sync, Fills(b)] if a == &[1, 2, 3] && b == &[4]));
}

#[test]
fn skipped_noop_lists_collapse_duplicate_write_marks_and_preserve_leading_signal() {
    // Two write-ending lists separated by skipped no-op lists collapse to one signal.
    assert_eq!(
        plan_group_actions(&[2, 2, 5, 5]).collect::<Vec<_>>(),
        vec![
            GroupAction::ExecuteAndSignal(0, 2),
            GroupAction::ReusePreviousMark,
            GroupAction::ExecuteAndSignal(2, 5),
            GroupAction::ReusePreviousMark,
        ]
    );
    // Leading write on an empty list still signals once; a second empty one reuses it.
    assert_eq!(
        plan_group_actions(&[0, 0, 3]).collect::<Vec<_>>(),
        vec![
            GroupAction::SignalEmpty,
            GroupAction::ReusePreviousMark,
            GroupAction::ExecuteAndSignal(0, 3),
        ]
    );
    assert!(plan_group_actions(&[]).next().is_none());
}
