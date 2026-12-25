use super::*;

fn layout(id: u64, placement: u64) -> Layout {
    let place = Place { heap: 0, offset: 0, desc: buffer_desc(PAGE as u64), tiles: None };
    Layout {
        id, placement, range: (0, PAGE), heaps: Vec::new(),
        places: HashMap::from([(0, place)]), released: HashSet::new(),
    }
}

fn member_of(object: usize, id: u64) -> Member {
    Member {
        object, placement: 1, layout: Some(id), end: PAGE,
        desc: buffer_desc(PAGE as u64), casts: Box::default(),
    }
}

#[test]
fn reset_views_require_both_recording_grace_and_completed_submissions() {
    let mut reset = ResetViews::default();
    reset.enqueue([42], 10);
    assert!(reset.take(12, (50, 50)).is_none());
    assert!(reset.take(13, (60, 59)).is_none());
    assert_eq!(reset.take(14, (60, 60)), Some(HashSet::from([42])));
    assert!(reset.take(15, (61, 61)).is_none());
}

#[test]
fn rapid_resets_and_retries_extend_grace_even_for_duplicate_keys() {
    let mut reset = ResetViews::default();
    let next = (1 << 32) | 11;
    reset.enqueue([11, next], 10);
    reset.enqueue([11, 11], 12);
    reset.enqueue([next], 11);
    assert!(reset.take(14, (60, 60)).is_none());
    assert_eq!(reset.take(15, (60, 60)), Some(HashSet::from([11, next])));
    reset.enqueue([11], u64::MAX - 1);
    assert!(reset.take(u64::MAX - 1, (61, 61)).is_none());
    assert_eq!(reset.take(u64::MAX, (61, 61)), Some(HashSet::from([11])));
}

#[test]
fn a_cut_retires_without_another_placement_and_late_drop_starts_new_grace() {
    let mut s = State::default();
    let mut retired = Vec::new();
    let mut member = member_of(17, 7);
    member.layout = None;
    assert!(!member.fits(2, PAGE));
    assert!(!member.fits(1, PAGE - 1));
    s.add_member(0, member, true);
    s.publish(layout(7, 1));
    assert_eq!(s.members[&0].layout, Some(7));
    s.release_views(7, vec![42, 42], 9);
    s.prune(1, &[(0, PAGE)], 10, true, &mut retired);
    assert!(retired.is_empty() && s.reset.keys.is_empty());
    s.prune(1, &[(0, PAGE - 1)], 11, true, &mut retired);
    assert_eq!(retired.len(), 1);
    assert!(s.layouts.is_empty());
    assert_eq!(s.reset.take(14, (30, 30)), Some(HashSet::from([42])));
    let id = s.remove_member(17, 0).unwrap();
    assert!(s.remove_member(17, 0).is_none());
    s.release_views(id, vec![43], 15);
    assert!(s.reset.take(17, (35, 35)).is_none());
    assert_eq!(s.reset.take(18, (35, 35)), Some(HashSet::from([43])));
}

#[test]
fn replacement_and_eviction_during_lookup_cannot_capture_the_new_layout() {
    let mut s = State::default();
    s.layouts.push(layout(1, 1));
    s.add_member(0, member_of(10, 1), true);
    s.add_member(0, member_of(11, 1), true);
    let id = s.remove_member(10, 0).unwrap();
    assert_eq!(s.members[&0].object, 11);
    // STATE is unlocked for descriptor lookup. Even the address and
    // placement of a newly published layout can match the old ones.
    s.prune(1, &[], 7, true, &mut Vec::new());
    s.layouts.push(layout(2, 1));
    s.add_member(0, member_of(12, 2), true);
    s.release_views(id, vec![100], 8);
    assert_eq!(s.remove_member(11, 0), Some(1));
    assert!(s.remove_member(11, 0).is_none());
    assert_eq!(s.remove_member(12, 0), Some(2));
    s.release_views(2, vec![200], 9);
    assert_eq!(s.layouts[0].released, HashSet::from([200]));
    assert_eq!(s.reset.keys, HashSet::from([100]));
    assert!(s.late.is_empty());
}

#[test]
fn tracking_is_bounded_by_outstanding_objects_and_optional() {
    for track in [false, true] {
        let mut s = State::default();
        for i in 1..=128 {
            s.layouts.push(layout(i, 1));
            s.add_member(0, member_of(1, i), track);
            s.add_member(0, member_of(2, i), track);
            s.prune(2, &[(0, PAGE)], i, track, &mut Vec::new());
            assert_eq!(s.late.len(), if track { 2 } else { 0 });
            for object in [1, 2] {
                assert_eq!(s.remove_member(object, 0), track.then_some(i));
            }
            assert!(s.members.is_empty() && s.late.is_empty());
        }
        s.add_member(0, member_of(3, 1), track);
        s.remove_member(3, 0);
        assert!(s.members.is_empty());
    }
}
