use super::*;

pub(super) fn insert(s: &mut State, address: u64, system: usize, used: usize) {
    s.pieces.insert(
        address,
        Piece {
            id: address,
            slot: 0,
            offset: address,
            len: (used as u64).max(1).next_multiple_of(UNIT),
            system,
            used,
            object: address as usize,
            bind: 0,
            kind: Kind::Placed,
            written: false,
            span: None,
            #[cfg(feature = "diagnostics")]
            bound: false,
        },
    );
    s.by_object.insert(address as usize, address);
    for part in system / REACH..=(system + used.max(1) - 1) / REACH {
        s.by_system.entry(part).or_default().push(address);
    }
}

#[test]
fn whole_pages_are_taken_once_in_address_order() {
    let mut s = State::default();
    insert(&mut s, 3 * UNIT, REACH - 1, 2);
    insert(&mut s, UNIT, 2 * REACH - 1, 2);
    insert(&mut s, 2 * UNIT, 2 * REACH, 0);
    insert(&mut s, 4 * UNIT, 3 * REACH, 1);
    let expected = s.meeting(REACH, 3 * REACH);
    assert_eq!(expected, [UNIT, 2 * UNIT, 3 * UNIT]);
    let taken = s.take_for_release(REACH, 3 * REACH);
    assert_eq!(taken, expected);
    assert!(!s.by_system.contains_key(&1));
    assert!(!s.by_system.contains_key(&2));
    assert_eq!(s.by_system[&0], [3 * UNIT]);
    for address in taken {
        s.release(address);
    }
    assert!(!s.by_system.contains_key(&0));
    assert_eq!(s.by_system[&3], [4 * UNIT]);
    assert_eq!(s.by_object.len(), 1);
    let units: Vec<_> = s
        .resting
        .iter()
        .map(|(_, rest)| match rest {
            Rest::Units(_, first, _, _) => *first,
            Rest::Own(_) => panic!("expected a piece of the shared buffer"),
        })
        .collect();
    assert_eq!(units, [1, 2, 3]);
}

#[test]
fn partial_page_release_preserves_unrelated_pieces() {
    let mut s = State::default();
    insert(&mut s, UNIT, 0, 4096);
    insert(&mut s, 32 * UNIT, 4096, 4096);
    insert(&mut s, 64 * UNIT, 8192, 4096);
    assert_eq!(s.take_for_release(0, 4096), [UNIT]);
    assert_eq!(s.take_for_release(8192, REACH), [64 * UNIT]);
    assert_eq!(s.take_for_release(4096, 8192), [32 * UNIT]);
    assert_eq!(s.by_system[&0], [UNIT, 32 * UNIT, 64 * UNIT]);
}

#[test]
fn dense_and_empty_pages_select_the_same_pieces_as_meeting() {
    let mut s = State::default();
    for i in (0..2048).rev() {
        insert(&mut s, (i as u64 + 1) * UNIT, REACH + 32 * i, 32);
    }
    let expected = s.meeting(0, 3 * REACH);
    assert_eq!(expected.len(), 2048);
    assert_eq!(s.take_for_release(0, 3 * REACH), expected);
    assert!(s.by_system.is_empty());
    for address in expected {
        s.release(address);
    }
    assert_eq!(s.resting.len(), 2048);
    assert!(s.take_for_release(0, 3 * REACH).is_empty());
}
