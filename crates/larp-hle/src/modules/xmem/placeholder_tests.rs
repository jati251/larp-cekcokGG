use super::*;

#[cfg(all(windows, target_arch = "x86_64"))]
mod wine_sentinel;

/// A reservation of `PAGES` placeholder pages cut at `cuts` (pages from
/// its start), with the placeholders `known` (start and length in
/// pages) believed, and a view mapped in place of the placeholder that
/// starts at page `view`: its base and the beliefs.
fn placeholders_cut(cuts: &[usize], known: &[(usize, usize)], view: Option<usize>) -> (usize, Physical) {
    // SAFETY: reserves a placeholder of our own.
    let base = unsafe {
        VirtualAlloc2(
            std::ptr::null_mut(),
            std::ptr::null(),
            PAGES * PAGE,
            MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
            PAGE_NOACCESS,
            std::ptr::null_mut(),
            0,
        )
    } as usize;
    assert_ne!(base, 0);
    let mut from = 0;
    for &cut in cuts {
        // SAFETY: splits `[from, cut)` out of the placeholder that is the reservation's rest.
        let split = unsafe {
            VirtualFree((base + from * PAGE) as *mut c_void, (cut - from) * PAGE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER)
        };
        assert_ne!(split, 0);
        if view == Some(from) {
            let len = (cut - from) * PAGE;
            // SAFETY: a section of our own, mapped in place of the
            // placeholder just split out; the view keeps the section.
            let mapped = unsafe {
                let section =
                    CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE | SEC_RESERVE, 0, len as u32, std::ptr::null());
                assert!(!section.is_null());
                let mapped = MapViewOfFile3(
                    section,
                    GetCurrentProcess(),
                    (base + from * PAGE) as *const c_void,
                    0,
                    len,
                    MEM_REPLACE_PLACEHOLDER,
                    PAGE_READWRITE,
                    std::ptr::null_mut(),
                    0,
                );
                CloseHandle(section);
                mapped
            };
            assert_eq!(mapped.Value as usize, base + from * PAGE);
        }
        from = cut;
    }
    let mut physical = Physical::default();
    for &(at, len) in known {
        physical.placeholders.0.insert(base + at * PAGE, len * PAGE);
    }
    (base, physical)
}
const PAGES: usize = 16;

/// The placeholders (and a view in place of one) the system has over the
/// reservation at `base` (start and length in pages), which are then
/// released.
fn placeholders_there(base: usize) -> Vec<(usize, usize)> {
    let (mut there, mut at) = (Vec::new(), base);
    while at < base + PAGES * PAGE {
        // SAFETY: a plain query of our own reservation.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let got = unsafe { VirtualQueryEx(GetCurrentProcess(), at as *const c_void, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        assert_ne!(got, 0);
        assert_eq!(info.AllocationBase as usize, at, "a placeholder starts where the one before ends");
        there.push(((at - base) / PAGE, info.RegionSize / PAGE));
        // SAFETY: releases a placeholder of our own, or takes our view away.
        let released = unsafe {
            if info.Type == windows_sys::Win32::System::Memory::MEM_MAPPED {
                UnmapViewOfFile2(GetCurrentProcess(), MEMORY_MAPPED_VIEW_ADDRESS { Value: at as *mut c_void }, 0)
            } else {
                VirtualFree(at as *mut c_void, 0, MEM_RELEASE)
            }
        };
        assert_ne!(released, 0);
        at += info.RegionSize;
    }
    there
}

#[cfg(windows)]
#[test]
fn failed_join_restores_only_missing_neighbour_pages() {
    use std::sync::atomic::AtomicU64;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;

    fn section(pages: usize) -> Arc<Section> {
        let size = pages * PAGE;
        // SAFETY: unnamed pagefile section, owned and closed by Section.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE | SEC_COMMIT,
                0,
                size as u32,
                std::ptr::null(),
            )
        };
        assert!(!handle.is_null());
        let committed = Box::new([AtomicU64::new(u64::MAX)]);
        Arc::new(Section(handle, committed, size, Mutex::default(), false))
    }

    struct Reservation(usize);
    impl Drop for Reservation {
        fn drop(&mut self) {
            // Forget all views before another test can reuse any address,
            // even on assertion failure. Release actual views and holes.
            larp_gpu::title_memory_view_again(self.0, PAGES * PAGE);
            let _ = placeholders_there(self.0);
        }
    }

    // Two old pages, two requested pages, three old pages. A separate
    // view blocks the first request page so fallback maps the left
    // neighbour page by page and stops before reaching the right one.
    let (base, mut physical) = placeholders_cut(&[2, 3, 4, 7], &[], None);
    let _changing = larp_gpu::title_memory_remapping(base, PAGES * PAGE);
    let _reservation = Reservation(base);
    let old = section(10);
    let blocker = section(1);
    let at = |page: usize| base + page * PAGE;
    let original = |page: usize| Slice { section: old.clone(), index: 3 + page };
    for (start, end, slice) in [
        (0, 2, original(0)),
        (2, 3, Slice { section: blocker.clone(), index: 0 }),
        (4, 7, original(4)),
    ] {
        map(&mut physical, at(start), at(end) - at(start), slice, (at(start), at(end))).unwrap();
        for page in start..end {
            // SAFETY: our newly mapped, committed, writable section.
            unsafe { (at(page) as *mut u8).write(0xa0 + page as u8) };
        }
    }

    assert_eq!(physical.views[&base].0, 2 * PAGE);
    assert_eq!(physical.views[&at(4)].0, 3 * PAGE);
    assert!(map_joined(&mut physical, at(2), 2 * PAGE, original(2)).is_err());
    assert_eq!(physical.views[&base].0, PAGE, "fallback split the original left view");
    for page in 0..7 {
        let address = at(page);
        let view = physical
            .views
            .range(..=address)
            .next_back()
            .filter(|(start, (len, _))| **start + len > address);
        let mut byte = 0u8;
        // SAFETY: Windows checks the source even if recovery left a hole.
        let read = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                address as *const _,
                (&raw mut byte).cast(),
                1,
                std::ptr::null_mut(),
            )
        };
        if page == 3 {
            assert!(view.is_none());
            assert_eq!(read, 0, "the remaining requested page must stay empty");
            continue;
        }
        let (&start, (_, shown)) = view.unwrap();
        let (section, index) = if page == 2 { (&blocker, 0) } else { (&old, 3 + page) };
        assert!(Arc::ptr_eq(&shown.section, section));
        assert_eq!(shown.index + (address - start) / PAGE, index);
        assert_ne!(read, 0, "page {page} is missing");
        assert_eq!(byte, 0xa0 + page as u8, "page {page} changed");
    }
}

/// `join` leaves what it left when it split both ends out every time
/// (`join_split` with nothing spared, which is the body it had): the same
/// answer, the same placeholders in the system and the same beliefs,
/// whether the ends are known, unknown or wrongly believed, and where
/// the range cannot be joined (it lies over a mapped view).
#[test]
fn a_join_that_spares_known_ends_leaves_what_both_splits_left() {
    type Case = (&'static str, &'static [usize], &'static [(usize, usize)], (usize, usize), Option<usize>);
    let cases: [Case; 10] = [
        ("a page joins the view lifted before it", &[2, 6], &[(2, 4)], (2, 5), None),
        ("a page joins the view lifted after it", &[7, 11], &[(7, 4)], (6, 5), None),
        ("a page between two views lifted", &[2, 6, 7, 10], &[(2, 4), (7, 3)], (2, 8), None),
        ("nothing known", &[], &[], (3, 5), None),
        ("pages taken away one by one", &[4, 5, 6, 7, 8], &[(4, 1), (5, 1), (6, 1), (7, 1)], (4, 4), None),
        ("a start wrongly believed", &[], &[(3, 2)], (3, 5), None),
        ("an end wrongly believed", &[2], &[(2, 6)], (2, 5), None),
        ("both ends wrongly believed", &[], &[(3, 2), (6, 2)], (3, 5), None),
        ("a view after the view lifted", &[2, 6, 8], &[(2, 4)], (2, 5), Some(6)),
        ("a view in a range with nothing known", &[4, 6], &[], (3, 5), Some(4)),
    ];
    for (what, cuts, known, (at, len), view) in cases {
        let after = |spare: bool| {
            let (base, mut physical) = placeholders_cut(cuts, known, view);
            let joined = if spare {
                join(&mut physical, base + at * PAGE, len * PAGE)
            } else {
                join_split(&mut physical, base + at * PAGE, len * PAGE, [false; 2])
            };
            let believed: Vec<(usize, usize)> =
                physical.placeholders.0.iter().map(|(&start, &len)| ((start - base) / PAGE, len / PAGE)).collect();
            (joined, placeholders_there(base), believed)
        };
        let (spared, both) = (after(true), after(false));
        assert_eq!(spared, both, "{what}");
        assert_eq!(spared.0, view.is_none(), "{what}");
        // Joined: one placeholder of exactly the range, and known to be.
        assert_eq!(spared.1.contains(&(at, len)), spared.0, "{what}: the system's, {:?}", spared.1);
        assert_eq!(spared.2.contains(&(at, len)), spared.0, "{what}: believed, {:?}", spared.2);
    }
}

/// What `Placeholders::starts` and `ends` say of the placeholders known.
#[test]
fn placeholders_known_to_start_and_end() {
    let mut known = Placeholders::default();
    known.one(4 * PAGE, 2 * PAGE);
    assert!(known.starts(4 * PAGE) && known.ends(6 * PAGE));
    assert!(!known.starts(5 * PAGE) && !known.starts(6 * PAGE));
    assert!(!known.ends(4 * PAGE) && !known.ends(5 * PAGE) && !known.ends(7 * PAGE));
    known.one(6 * PAGE, PAGE);
    assert!(known.starts(6 * PAGE) && known.ends(6 * PAGE) && known.ends(7 * PAGE));
}
