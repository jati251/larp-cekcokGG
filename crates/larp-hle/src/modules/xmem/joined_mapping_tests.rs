use super::*;

// Only section identity is used. The static retains the inert handle
// for the process lifetime, so even Drop makes no host calls.
static SECTION: LazyLock<Arc<Section>> = LazyLock::new(|| {
    Arc::new(Section(
        std::ptr::null_mut(),
        Box::default(),
        32 * PAGE,
        Mutex::default(),
        false,
    ))
});

#[test]
fn empty_clears_exclude_adjacent_views_but_never_skip_an_intersection() {
    let mut table = Physical::default();
    let slice = || Slice { section: SECTION.clone(), index: 0 };
    table.views.insert(3 * PAGE, (3 * PAGE, slice()));
    table.views.insert(9 * PAGE, (PAGE, slice()));
    for base in 1..=12 {
        for count in 0..=10 {
            let overlaps = (base..base + count).any(|p| (3..6).contains(&p) || p == 9);
            assert_eq!(empty_clear(&table, base * PAGE, count), !overlaps, "{base} {count}");
        }
    }
    assert!(empty_clear(&table, usize::MAX, 0));
    assert!(!empty_clear(&table, PAGE, usize::MAX / PAGE + 1));
    let last = usize::MAX - (PAGE - 1);
    assert!(!empty_clear(&table, last, 1));
    assert!(!empty_clear(&table, PAGE + 1, 1));
    assert!(!empty_clear(&table, 0, 1));
    for size in [0, PAGE - 1, last] {
        table.views.insert(12 * PAGE, (size, slice()));
        assert!(!empty_clear(&table, 14 * PAGE, 1));
    }
}

#[test]
fn repeated_empty_clears_and_scattered_zero_pages_succeed() {
    let at = |page: usize| (page * PAGE) as *mut c_void;
    let addresses = [at(12), at(13), at(8), at(12), at(9)];
    let zeros = [0usize; 5];
    for pages in [std::ptr::null(), zeros.as_ptr()] {
        assert_eq!(XMemMapPhysicalPages(at(12), 0, std::ptr::null()), at(12));
        assert_eq!(XMemMapPhysicalPages(at(12), 2, std::ptr::null()), at(12));
        assert_eq!(XMemMapPhysicalPagesScatter(addresses.as_ptr(), addresses.len(), pages), 1);
    }
}

// Three old pages, two requested pages and three old pages. Simulate
// the views left by the first attempt, then record each repair in pages.
fn simulate(
    original: Result<(), u32>,
    existing: &[(usize, usize)],
    fail_restore: Option<usize>,
) -> Vec<(usize, usize)> {
    const BASE: usize = 11 * PAGE;
    const INDEX: usize = 17;
    let fresh = (BASE + 3 * PAGE, BASE + 5 * PAGE);
    let mut physical = Physical::default();
    let mut attempts = Vec::new();
    let mut first = true;
    let result = map_lifted(
        &mut physical,
        BASE,
        8 * PAGE,
        Slice { section: Arc::clone(&SECTION), index: INDEX },
        fresh,
        |physical, at, len, slice, new| {
            let page = (at - BASE) / PAGE;
            assert!(Arc::ptr_eq(&slice.section, &SECTION));
            assert_eq!(slice.index, INDEX + page);
            if first {
                first = false;
                assert_eq!((at, len, new), (BASE, 8 * PAGE, fresh));
                for &(start, size) in existing {
                    let shown = Slice { section: Arc::clone(&SECTION), index: INDEX + start };
                    physical.views.insert(BASE + start * PAGE, (size * PAGE, shown));
                }
                return original;
            }
            assert_eq!(new, (at, at), "recovery must never request fresh contents");
            assert!(len > 0 && len.is_multiple_of(PAGE));
            assert!(at + len <= fresh.0 || at >= fresh.1);
            assert!(physical.views.iter().all(|(&start, &(size, _))| {
                start + size <= at || start >= at + len
            }));
            attempts.push((page, len / PAGE));
            if fail_restore == Some(page) {
                return Err(ERROR_OUTOFMEMORY);
            }
            physical.views.insert(at, (len, slice));
            Ok(())
        },
    );
    assert!(!first);
    assert_eq!(result, original);
    for &(start, size) in existing {
        let (len, shown) = &physical.views[&(BASE + start * PAGE)];
        assert_eq!((*len, shown.index), (size * PAGE, INDEX + start));
    }
    attempts
}

#[test]
fn middle_failure_after_left_fallback_restores_right() {
    let left = [(0, 1), (1, 1), (2, 1)];
    assert_eq!(simulate(Err(ERROR_NOT_ENOUGH_MEMORY), &left, None), [(5, 3)]);
    let partial_request = [(0, 3), (3, 1)];
    assert_eq!(
        simulate(Err(ERROR_NOT_ENOUGH_MEMORY), &partial_request, None),
        [(5, 3)]
    );
}

#[test]
fn partial_neighbours_resume_at_the_missing_section_offset() {
    let failed = Err(ERROR_NOT_ENOUGH_MEMORY);
    assert_eq!(simulate(failed, &[(0, 1)], None), [(1, 2), (5, 3)]);
    // A later failure leaves the requested pages mapped too.
    assert_eq!(simulate(failed, &[(0, 3), (3, 2), (5, 1)], None), [(6, 2)]);
}

#[test]
fn recovery_preserves_views_inside_and_across_the_edges_of_a_gap() {
    let existing = [(1, 1), (3, 3), (7, 1)];
    assert_eq!(
        simulate(Err(ERROR_NOT_ENOUGH_MEMORY), &existing, None),
        [(0, 1), (2, 1), (6, 1)]
    );
}

#[test]
fn failed_commit_restores_both_neighbours_and_leaves_the_request_empty() {
    assert_eq!(simulate(Err(ERROR_COMMITMENT_LIMIT), &[], None), [(0, 3), (5, 3)]);
}

#[test]
fn a_failed_repair_keeps_the_original_error_and_still_attempts_the_other_side() {
    assert_eq!(simulate(Err(ERROR_COMMITMENT_LIMIT), &[], Some(0)), [(0, 3), (5, 3)]);
}

#[test]
fn successful_join_needs_no_repair() {
    assert!(simulate(Ok(()), &[(0, 8)], None).is_empty());
}
