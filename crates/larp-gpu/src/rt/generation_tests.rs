use super::{COPY_ACCESS, CopyAccess, CopySource, Generation, ListAccess, Versions, copy_plan};
use std::sync::Arc;

#[test]
fn readers_keep_complete_a_b_c_owners_across_two_rebuilds() {
    // Stand-ins for a buffer, lease, span, BLAS set, positions and instance array.
    let owner = || std::array::from_fn::<_, 6, _>(|_| Arc::new(()));
    let mut v = Versions::<[Arc<()>; 6]>::new();
    let a = v.record(owner());
    let a_refs = a.data.each_ref().map(Arc::downgrade);
    let (first, _) = v.submit(&a, false).unwrap();
    let b = v.record(owner());
    let b_refs = b.data.each_ref().map(Arc::downgrade);
    let c = v.record(owner());
    assert_eq!(a.allocation, c.allocation);
    assert_ne!(b.build, c.build);
    assert!(v.publish(&a, first));
    let reader: Vec<_> = v.readers().cloned().collect();
    assert_eq!(reader.len(), 3);
    let (second, previous) = v.submit(&b, false).unwrap();
    assert!(Arc::ptr_eq(previous.as_ref().unwrap(), &a));
    assert!(v.publish(&b, second));
    assert!(!v.publish(&a, first));
    assert!(Arc::ptr_eq(v.latest().unwrap(), &c));
    let (third, prior) = v.submit(&c, false).unwrap();
    assert!(v.publish(&c, third));
    assert!(!v.publish(&b, second));
    drop((a, b, previous, prior));
    assert!(a_refs.iter().chain(&b_refs).all(|r| r.upgrade().is_some()));
    drop(reader);
    assert!(a_refs.iter().chain(&b_refs).all(|r| r.upgrade().is_none()));
    assert_eq!(v.readers().count(), 1);
}

#[test]
fn delayed_submission_and_replay_publish_in_gpu_order() {
    let mut v = Versions::<&str>::new();
    let b = v.record("delayed");
    let c = v.record("first submitted");
    let (c1, _) = v.submit(&c, false).unwrap();
    assert_eq!(v.data, "first submitted");
    let (b1, old) = v.submit(&b, false).unwrap();
    assert!(Arc::ptr_eq(&old.unwrap(), &c));
    assert_eq!(v.data, "delayed");
    assert!(v.publish(&b, b1));
    assert!(!v.publish(&c, c1));
    let (c2, _) = v.submit(&c, true).unwrap();
    assert!(!v.publish(&c, c1));
    assert!(!v.publish(&b, b1));
    assert!(v.publish(&c, c2));
}

#[test]
fn continuous_rebuilds_publish_with_two_submissions_in_flight() {
    let mut v = Versions::<usize>::new();
    let mut frames = Vec::new();
    for i in 0..12 {
        let g = v.record(i);
        let (submission, _) = v.submit(&g, false).unwrap();
        frames.push((g, submission));
        if i >= 2 {
            let (completed, fence) = &frames[i - 2];
            assert!(v.publish(completed, *fence));
            assert_eq!(v.published, submission - 2);
            assert!(!v.publish(completed, *fence));
        }
    }
}

#[test]
fn foreign_tlas_uses_submitted_blas_while_replacement_can_be_cancelled() {
    let mut v = Versions::<u64>::new();
    let standing = v.record_on(0x1000, false, 1);
    assert!(v.for_list(2).is_none());
    v.submit(&standing, false).unwrap();
    let replacement = v.record_on(0x2000, true, 2);
    let other = v.record_on(0x3000, true, 3);
    assert!(Arc::ptr_eq(v.for_list(2).unwrap(), &replacement));
    let foreign = v.for_list(4).unwrap().clone();
    assert!(Arc::ptr_eq(&foreign, &standing));
    v.take_pending(&replacement).unwrap();
    assert!(Arc::ptr_eq(v.for_list(2).unwrap(), &standing));
    v.submit(&other, false).unwrap();
    assert!(Arc::ptr_eq(v.for_list(4).unwrap(), &other));
    assert_eq!(foreign.data, 0x1000);
}

#[test]
fn rejected_title_scratch_preserves_submitted_and_unrelated_pending_builds() {
    let mut v = Versions::<u64>::new();
    let standing = v.record_on(4096, false, 1);
    let (submission, _) = v.submit(&standing, false).unwrap();
    let pending = v.record_on(2048, true, 2);
    let mut access = ListAccess::new(3);
    let (dest, other) = (0x7100, 0x7200);
    assert!(access.write(&mut COPY_ACCESS.lock().unwrap(), other));
    let mut prepare = |scratch: Option<(u64, u64)>| {
        let (gpu, range) = scratch?;
        assert!(access.write(&mut COPY_ACCESS.lock().unwrap(), dest));
        // The initial refit fits, but recording now requires a full build.
        access.recheck_scratch(dest, gpu, range, 1024)?;
        Some(v.record_on(1024, true, 3))
    };
    assert!(prepare(super::title_scratch(0, &[], 256)).is_none());
    assert!(prepare(super::checked_title_scratch(0x1001, 1024, 256)).is_none());
    assert!(prepare(super::checked_title_scratch(0x1000, 512, 256)).is_none());
    assert!(!COPY_ACCESS.lock().unwrap().contains_key(&dest));
    assert!(COPY_ACCESS.lock().unwrap().contains_key(&other));
    assert!(Arc::ptr_eq(v.for_list(3).unwrap(), &standing));
    assert!(Arc::ptr_eq(v.latest().unwrap(), &pending));
    assert_eq!(v.pending.len(), 1);
    assert!(v.publish(&standing, submission));
    assert_eq!(super::checked_title_scratch(0x1000, 1024, 1024), Some((0x1000, 1024)));
}

#[test]
fn cancelled_larger_rehydrate_keeps_the_standing_lease() {
    let mut v = Versions::<(usize, Arc<()>)>::new();
    let a = v.record((256, Arc::new(())));
    let lease = Arc::downgrade(&a.data.1);
    v.submit(&a, false).unwrap();
    drop(a);
    // A scratch failure drops the unattached recording just like list reset.
    let b = v.record_writer((512, Arc::new(())), true);
    assert_ne!(v.submitted.as_ref().unwrap().allocation, b.allocation);
    let larger = Arc::downgrade(&b.data.1);
    v.take_pending(&b).unwrap();
    drop(b);
    assert_eq!(v.data.0, 256);
    assert!(Arc::ptr_eq(&v.data.1, &lease.upgrade().unwrap()));
    assert!(larger.upgrade().is_none());

    let delayed = v.record_writer((512, Arc::new(())), true);
    let committed = v.record_writer((1024, Arc::new(())), true);
    v.submit(&committed, false).unwrap();
    assert!(v.take_pending(&delayed).is_none());
    assert!(v.submit(&delayed, false).is_none());
    assert!(lease.upgrade().is_none());
    assert_eq!(v.data.0, 1024);
}

#[test]
fn cancelling_a_smaller_source_cannot_leave_an_undersized_tlas_copy() {
    let mut v = Versions::<(usize, Arc<()>)>::new();
    let mut access = CopyAccess::default();
    let a = v.record_on((4096, Arc::new(())), false, 1);
    v.submit(&a, false).unwrap();
    let b = v.record_on((256, Arc::new(())), false, 2);
    assert_eq!(v.data.0, 256);
    assert!(!Arc::ptr_eq(&a.data.1, &b.data.1));
    // No native command or destination can be recorded from B on list 3.
    assert_eq!(access.read(&v, 3), None);
    v.take_pending(&b).unwrap();
    let withdrawn = Arc::downgrade(&b.data.1);
    drop(b);
    assert!(withdrawn.upgrade().is_none());
    assert_eq!(access.read(&v, 3), Some(CopySource::Pinned));
    assert_eq!(v.data.0, 4096);
    assert!(Arc::ptr_eq(&v.data.1, &a.data.1));
    // A later rebuild cannot change the encoded source, even on replay.
    assert!(!access.write(4));
}

#[test]
fn reordered_copy_requires_a_guaranteed_writer_and_its_blas_owners() {
    let mut v = Versions::<(usize, Arc<()>)>::new();
    let mut access = CopyAccess::default();
    assert!(access.write(1));
    let a = v.record_on((4096, Arc::new(())), false, 1);
    v.submit(&a, false).unwrap();
    assert!(access.write(2));
    let b = v.record_on((256, Arc::new(())), false, 2);
    assert_eq!(access.read(&v, 3), None);
    // Only B's own list can guarantee the smaller build precedes its copy.
    assert_eq!(access.read(&v, 2), Some(CopySource::SameList));
    let copy = v.data.clone();
    assert_eq!(copy.0, 256);
    assert!(Arc::ptr_eq(&copy.1, &b.data.1));
    assert!(!Arc::ptr_eq(&copy.1, &a.data.1));
    v.submit(&b, false).unwrap();
    // The older list can still replay A between recording and submission.
    assert_eq!(access.read(&v, 3), None);
    v.submit(&a, true).unwrap();
    assert_eq!(v.data.0, 4096);
    assert!(Arc::ptr_eq(&v.data.1, &a.data.1));
    v.submit(&b, true).unwrap();
    assert!(Arc::ptr_eq(&v.data.1, &copy.1));
}

#[test]
fn replayable_single_writer_compaction_uses_a_full_size_clone() {
    let mut v = Versions::<std::cell::Cell<u64>>::new();
    let mut access = CopyAccess::default();
    assert!(access.write(1));
    let source = v.record_on(std::cell::Cell::new(256), false, 1);
    v.submit(&source, false).unwrap();
    assert_eq!(access.read(&v, 2), Some(CopySource::Pinned));
    let plan = copy_plan(&v, Some(&access), 4096, true, false, |_| panic!("query can still change"));
    assert_eq!(plan.compact, None);
    assert_eq!(plan.size, 4096);
    assert!(!plan.keep_query);
    v.submit(&source, true).unwrap();
    source.data.set(2048);
    assert!(plan.size >= source.data.get());

    // Once the producer is reset the final query is safe to consume.
    access.writers.clear();
    let plan = copy_plan(&v, Some(&access), 4096, true, false, |n| Some(n.get()));
    assert_eq!(plan.compact, Some(2048));
    assert_eq!(plan.size, 2048);
    let clone = copy_plan(&v, Some(&access), 4096, false, false, |_| panic!("clone"));
    assert!(clone.keep_query);
    assert_eq!(clone.size, 4096);
}

#[test]
fn cross_list_copy_cannot_sample_an_intermediate_replay_writer() {
    let mut v = Versions::<usize>::new();
    let mut access = CopyAccess::default();
    assert!(access.write(1));
    assert!(access.write(1));
    let a = v.record_on(256, false, 1);
    let b = v.record_on(4096, false, 1);
    v.submit(&a, false).unwrap();
    v.submit(&b, false).unwrap();
    v.submit(&a, true).unwrap();
    assert!(v.pending.is_empty());
    assert_eq!(access.read(&v, 2), None);
    v.submit(&b, true).unwrap();
    assert_eq!(v.data, 4096);
}

#[test]
fn cross_list_copy_pins_release_independently_on_reset() {
    let (src, dst) = (0x1000, 0x2000);
    let mut v = Versions::<usize>::new();
    let a = v.record_on(4096, false, 1);
    v.submit(&a, false).unwrap();
    let mut first = ListAccess::new(2);
    let mut second = ListAccess::new(3);
    assert!(first.copy(src, &v, dst));
    assert!(second.copy(src, &v, dst + 4096));
    drop(first);
    let mut next = ListAccess::new(4);
    assert!(!next.write(&mut COPY_ACCESS.lock().unwrap(), src));
    drop(second);
    assert!(next.write(&mut COPY_ACCESS.lock().unwrap(), src));
    drop(next);
    let active = COPY_ACCESS.lock().unwrap();
    for at in [src, dst, dst + 4096] {
        assert!(!active.contains_key(&at));
    }
}

#[test]
fn pending_replacement_keeps_publication_until_commit() {
    let mut v = Versions::<usize>::new();
    let first = v.record(1);
    let (fence, _) = v.submit(&first, false).unwrap();
    let next = v.record(2);
    let (later, _) = v.submit(&next, false).unwrap();
    let replacement = v.record_writer(3, true);
    assert!(v.publish(&first, fence));
    let (new_fence, _) = v.submit(&replacement, false).unwrap();
    assert!(!v.publish(&next, later));
    assert!(v.publish(&replacement, new_fence));
}

#[test]
fn resetting_unsubmitted_lists_does_not_resurrect_cancelled_writers() {
    let mut v = Versions::<char>::new();
    let a = v.record('A');
    let (fence, _) = v.submit(&a, false).unwrap();
    let b = v.record('B');
    let c = v.record('C');
    v.take_pending(&b).unwrap();
    assert_eq!(v.data, 'C');
    v.take_pending(&c).unwrap();
    assert_eq!(v.data, 'A');
    assert!(v.submit(&b, false).is_none());
    assert!(v.submit(&c, false).is_none());
    assert!(v.publish(&a, fence));
    assert!(v.take_pending(&a).is_none());
    let mut unbuilt = Versions::<char>::new();
    let first = unbuilt.record('X');
    unbuilt.take_pending(&first).unwrap();
    assert!(unbuilt.latest().is_none());
    assert!(unbuilt.submit(&first, false).is_none());
}

#[test]
fn free_before_remake_and_same_address_reuse_invalidate_every_old_callback() {
    let mut map = std::collections::BTreeMap::<u64, Versions<u64>>::new();
    let dest = 0x1000_u64;
    let slot = map.entry(dest).or_insert_with(Versions::new);
    let first = slot.record(dest);
    let delayed = slot.record(dest);
    let (fence, _) = slot.submit(&first, false).unwrap();
    let can_publish = |m: &mut std::collections::BTreeMap<u64, Versions<u64>>, g: &Generation<u64>| {
        m.get_mut(&dest).is_some_and(|s| s.publish(g, fence))
    };
    assert!(can_publish(&mut map, &first));
    map.remove(&dest);
    assert!(!can_publish(&mut map, &first));
    let replacement = map.entry(dest).or_insert_with(Versions::new);
    let copy = replacement.record(dest);
    assert_ne!(first.allocation, copy.allocation);
    assert_eq!(replacement.submit(&copy, false).unwrap().0, fence);
    assert!(replacement.submit(&delayed, false).is_none());
    assert!(replacement.submit(&first, true).is_none());
    assert!(!can_publish(&mut map, &first));
    assert!(can_publish(&mut map, &copy));
}
