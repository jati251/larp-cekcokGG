use super::*;
use std::collections::{HashMap, HashSet};

/// A fixed sequence, so a failure repeats.
fn steps(mut x: u64) -> impl FnMut(u64) -> u64 {
    move |n| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    }
}

/// Ranges as the title declares them: page and 256 byte aligned starts
/// close together, and ends that several starts share.
fn range(next: &mut impl FnMut(u64) -> u64) -> (usize, usize) {
    let step = if next(2) == 0 { PAGE } else { 256 };
    let a = 0x7_0000_0000usize + next(24) as usize * step;
    (a, a + (1 + next(3) as usize) * step)
}

#[test]
fn pending_matches_a_list_searched_from_the_start() {
    let mut next = steps(0x5EED_1234_ABCD_0001);
    let mut pending = Pending::default();
    let (mut list, mut closed) = (Vec::new(), HashSet::new());
    for _ in 0..20_000 {
        let r = range(&mut next);
        match next(4) {
            0 | 1 => {
                pending.push(r);
                if !list.contains(&r) {
                    list.push(r);
                }
            }
            2 if list.contains(&r) => {
                pending.closed.insert(r);
                closed.insert(r);
            }
            _ => {
                pending.retain(|kept| *kept != r);
                list.retain(|kept| *kept != r);
                closed.remove(&r);
            }
        }
        assert_eq!(pending.contains(&r), list.contains(&r));
        assert_eq!(pending.closed(&r), closed.contains(&r));
        // The order declared is the order refreshes walk.
        assert_eq!(&pending[..], &list[..]);
        assert_eq!((pending.set.len(), pending.closed.len()), (list.len(), closed.len()));
    }
}

#[test]
fn flights_free_the_same_ranges_in_the_same_order_as_a_plain_map() {
    let mut next = steps(0x5EED_1234_ABCD_0002);
    let mut flights = Flights::default();
    let mut model: HashMap<(usize, usize), (u32, u64)> = HashMap::new();
    for number in 0..4_000u64 {
        let mut declared = Vec::new();
        for _ in 0..next(8) {
            let r = range(&mut next);
            flights.declare(r, number);
            let f = model.entry(r).or_insert((0, 0));
            if f.0 == 0 || f.1 != number {
                *f = (f.0 + 1, number);
            }
            if !declared.contains(&r) {
                declared.push(r);
            }
        }
        if next(3) != 0 {
            // (One nobody declared is free at once.)
            declared.push((number as usize, number as usize + 1));
            let expected: Vec<_> = declared
                .iter()
                .filter(|&r| match model.get_mut(r) {
                    Some(f) if f.0 > 1 => {
                        f.0 -= 1;
                        false
                    }
                    found => {
                        if found.is_some() {
                            model.remove(r);
                        }
                        true
                    }
                })
                .copied()
                .collect();
            assert_eq!(flights.done(&declared), expected);
        }
        assert_eq!(flights.0.len(), model.len());
        assert!(model.iter().all(|(r, f)| flights.0.get(r) == Some(f)));
    }
}

#[test]
fn a_scratch_list_comes_back_empty_with_its_memory() {
    let mut list = Scratch::take(&WATCH_SCRATCH);
    list.extend((0..100).map(|i| (i, 1)));
    let (at, capacity) = (list.as_ptr(), list.capacity());
    drop(list);
    for _ in 0..3 {
        let mut list = Scratch::take(&WATCH_SCRATCH);
        assert!(list.is_empty());
        assert_eq!((list.as_ptr(), list.capacity()), (at, capacity));
        list.push((7, 7));
    }
    // The marks' list is another.
    assert_eq!(Scratch::take(&MARKS_SCRATCH).capacity(), 0);
}

#[test]
fn a_scratch_list_used_inside_its_own_use_is_another_list() {
    let mut outer = Scratch::take(&WATCH_SCRATCH);
    outer.push((1, 10));
    {
        let mut inner = Scratch::take(&WATCH_SCRATCH);
        assert!(inner.is_empty());
        inner.push((2, 20));
        assert_eq!(outer[..], [(1, 10)]);
    }
    outer.push((3, 30));
    assert_eq!(outer[..], [(1, 10), (3, 30)]);
    drop(outer);
    assert!(Scratch::take(&WATCH_SCRATCH).is_empty());
}

#[test]
fn a_scratch_list_is_usable_after_an_unwind() {
    let unwound = std::panic::catch_unwind(|| {
        let mut list = Scratch::take(&WATCH_SCRATCH);
        list.push((1, 1));
        panic!("inside a use");
    });
    assert!(unwound.is_err());
    assert!(Scratch::take(&WATCH_SCRATCH).is_empty());
}

#[test]
fn a_scratch_list_grown_by_one_large_range_gives_its_memory_back() {
    let most = crate::host::KEEP_BYTES / std::mem::size_of::<(usize, u64)>();
    let mut list = Scratch::take(&WATCH_SCRATCH);
    list.reserve_exact(most);
    assert_eq!(list.capacity(), most);
    drop(list);
    let mut list = Scratch::take(&WATCH_SCRATCH);
    assert_eq!(list.capacity(), most);
    list.reserve_exact(most + 1);
    drop(list);
    assert_eq!(Scratch::take(&WATCH_SCRATCH).capacity(), 0);
}
