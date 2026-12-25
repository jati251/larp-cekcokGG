use super::super::*;

pub(super) fn closed_list() -> Box<List> {
    let mut list = boxed(0, std::ptr::null(), Made::Front);
    list.object = Object::new(&NEWER_LIST_FUNCTIONS);
    list.thin.get_mut().unwrap().closed = true;
    list
}

/// A list closed (or never recorded) still gets a block, aligned and
/// kept until its next reset, as without the deferral: the title reads
/// through the pointer it is given.
#[test]
fn a_closed_list_still_gets_an_upload_block() {
    let mut list = closed_list();
    let this: This = (&raw mut *list).cast_const().cast();
    let place = super::allocate_upload(this, 100, 256);
    assert!(!place.is_null());
    assert_eq!(place as usize % 256, 0);
    // SAFETY: 100 bytes were handed out.
    unsafe { std::ptr::write_bytes(place, 0xab, 100) };
    assert_eq!(list.thin.get_mut().unwrap().unrecorded.len(), 1);
    assert!(list.thin.get_mut().unwrap().words.is_empty(), "nothing is written down on a closed list");
}

#[test]
fn reset_and_drop_release_only_unhanded_uploads() {
    use super::{Front, Upload, UPLOAD, RESET};
    use std::sync::Arc;

    let owners = Arc::new(());
    let record = |front: &mut Front| {
        let upload = Box::new(Upload {
            block: vec![0; 64],
            place: 0,
            size: 64,
            _lifetime: Some(owners.clone()),
        });
        front.put([UPLOAD, Box::into_raw(upload) as u64]);
    };
    let mut front = Front::default();
    front.begin(0, std::ptr::null());
    record(&mut front);
    // A payload can look like an upload header. Only visit command boundaries.
    front.put([RESET, UPLOAD | (1 << 16), 0]);
    record(&mut front);
    assert_eq!(Arc::strong_count(&owners), 3);
    front.begin(0, std::ptr::null());
    assert_eq!(Arc::strong_count(&owners), 1);
    record(&mut front);
    drop(front);
    assert_eq!(Arc::strong_count(&owners), 1);
}

#[test]
fn a_worker_still_owns_uploads_after_the_front_is_dropped() {
    let mut list = closed_list();
    list.thin.get_mut().unwrap().begin(0, std::ptr::null());
    let recording = list.thin.get_mut().unwrap().recording.clone().unwrap();
    super::held(&recording.inner).scheduled = true;
    let this: This = (&raw mut *list).cast_const().cast();
    let place = super::allocate_upload(this, 64, 16);
    assert!(!place.is_null());
    list.thin.get_mut().unwrap().hand_over();
    drop(list);
    // No worker was scheduled. Only this drain can take the upload.
    assert!(recording.run(false).is_none());
    assert_eq!(recording.translated.load(std::sync::atomic::Ordering::Acquire), 1);
    let back = recording.back();
    assert!(!back.is_null());
    let back = locked_recording(back);
    let blocks = &back.uploads;
    assert!(blocks.iter().any(|block| {
        let range = block.as_ptr_range();
        range.contains(&place.cast_const()) && range.end as usize - place as usize >= 64
    }));
}

#[test]
fn deferred_recording_pins_com_objects_until_drop() {
    use std::sync::atomic::{AtomicBool, Ordering};
    #[repr(C)]
    struct Dummy {
        object: Object,
        dropped: *const AtomicBool,
    }
    impl Drop for Dummy {
        fn drop(&mut self) {
            unsafe { (*self.dropped).store(true, Ordering::SeqCst) };
        }
    }
    extern "system" fn dummy_release(this: This) -> u32 {
        object::release_boxed::<Dummy>(this)
    }
    static DUMMY_TABLE: Table<8> = {
        let mut f = object::missing_table::<{ object::PIPELINE }, 8>();
        f[2] = dummy_release as *const ();
        Table(f)
    };

    let dropped = AtomicBool::new(false);
    let dummy = Box::into_raw(Box::new(Dummy {
        object: Object::new(&DUMMY_TABLE),
        dropped: &dropped,
    }))
    .cast_const()
    .cast::<Object>();
    object::add_ref(dummy); // title's initial ref = 1

    let mut list = closed_list();
    let this: This = (&raw mut *list).cast_const().cast();
    // Closed list must not retain.
    list.thin.get_mut().unwrap().retain(dummy);
    assert!(list.thin.get_mut().unwrap().refs.is_empty());

    // Begin a recording and bind `dummy` as pipeline.
    list.thin.get_mut().unwrap().begin(0, dummy);
    // Repeated consecutive bind is deduplicated (still 1 retained ref).
    super::set_pipeline(this, dummy);
    assert_eq!(list.thin.get_mut().unwrap().refs.len(), 1);

    // Simulate title releasing its own reference while the deferred recording is still live!
    assert_eq!(dummy_release(dummy), 1);
    assert!(!dropped.load(Ordering::SeqCst), "recording must keep COM object alive");

    // Leaving/dropping the recording must release the pinned ref and free `Dummy`.
    list.thin.get_mut().unwrap().leave();
    assert!(dropped.load(Ordering::SeqCst), "pinned COM object must be released when recording ends");
}

#[test]
fn backs_cache_is_tightly_bounded_well_below_whiskey() {
    // Direct + compute back-list cache stays <= 96 total (NOT Whiskey's 512)
    // so idle back-lists cannot hoard Bind/upload VRAM.
    assert!(super::BACKS_MOST <= 48);
    assert!(super::BACKS_MOST * 2 <= 96);
}

fn drop_and_reclaim_back(back: Box<List>) -> Box<List> {
    let mut recording = super::Recording::new(0);
    let addr = Box::into_raw(back) as usize;
    recording.inner.get_mut().unwrap().back = addr;
    let pools = Default::default();
    recording.retire_back(&pools);
    let back = super::held(&pools[usize::from(compute_for(0))]).pop().unwrap();
    assert_eq!(back, addr);
    // SAFETY: this fixture owns the box again after removing it from BACKS.
    unsafe { Box::from_raw(back as *mut List) }
}

#[test]
fn back_overflow_returns_every_settled_lease_before_discarding_shells() {
    let pools = Default::default();
    for _ in 0..200 {
        let mut recording = super::Recording::new(0);
        let mut back = back_list_boxed(0);
        let list = back.recorded.get_mut().unwrap();
        assert!(list.host.is_none());
        let lease = lease_tests::stub();
        list.host = Some(lease.clone());
        list.closed = true;
        let inner = recording.inner.get_mut().unwrap();
        inner.closed = true;
        inner.back = Box::into_raw(back) as usize;
        recording.retire_back(&pools);
        // Simulate a final diagnostic borrower. Even a cached shell
        // must relinquish the lease, eligible for IDLE at last drop.
        assert_eq!(Arc::strong_count(&lease), 1);
        assert!(lease.reclaimable.load(super::Relaxed));
    }
    let mut backs = super::held(&pools[usize::from(compute_for(0))]);
    assert_eq!(backs.len(), super::BACKS_MOST);
    for addr in backs.drain(..) {
        // SAFETY: the isolated pool owns each returned shell exactly once.
        let mut shell = unsafe { Box::from_raw(addr as *mut List) };
        assert!(shell.recorded.get_mut().unwrap().host.is_none());
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device and idle pool"]
fn back_overflow_reuses_the_same_native_list_without_an_allocator() {
    use windows::core::Interface;
    let pools = Default::default();
    let host = crate::host::host().expect("D3D12 host");
    let mut native = host.new_closed_list_for(false).unwrap();
    let identity = native.list.as_raw();
    for _ in 0..200 {
        let mut recording = super::Recording::new(0);
        let mut back = back_list_boxed(0);
        native.open();
        back.recorded.get_mut().unwrap().host = Some(HostLease::new(native));
        recording.inner.get_mut().unwrap().back = Box::into_raw(back) as usize;
        recording.abandoned.store(true, super::Relaxed);
        recording.retire_back(&pools);
        native = idle_list(false).expect("closed back returned to IDLE");
        assert!(native.released() && native.untouched());
        assert_eq!(native.list.as_raw(), identity);
    }
    let mut backs = super::held(&pools[0]);
    assert_eq!(backs.len(), super::BACKS_MOST);
    for addr in backs.drain(..) {
        // SAFETY: this isolated pool owns each returned shell exactly once.
        unsafe { drop(Box::from_raw(addr as *mut List)) };
    }
}

#[test]
fn recording_drop_cleans_before_pooling() {
    let mut back = closed_list();
    let list = back.recorded.get_mut().unwrap();
    let part = lease_tests::stub();
    let weak = Arc::downgrade(&part);
    list.earlier.push(Part { waits: Vec::new(), host: part });
    list.uploads.push(vec![42]);
    list.gate.push(ValueWait { address: 0, comparison: 8, reference: 0, mask: None });
    let mut back = drop_and_reclaim_back(back);
    let list = back.recorded.get_mut().unwrap();
    assert!(list.earlier.is_empty() && list.uploads.is_empty() && list.gate.is_empty());
    assert!(weak.upgrade().is_none());
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device and registered upload object"]
fn abandoned_back_releases_allocator_and_returns_constant_slab() {
    let device = crate::host::host().expect("D3D12 host");
    crate::shadow::first_upload_tests::with_object(|bytes| {
        let address = bytes.as_ptr() as u64;
        let shadow = crate::shadow::find(address, 4).unwrap();
        let mut back = closed_list();
        let host = HostLease::new(device.new_list().unwrap());
        let slab = host.card_constants_at(&shadow, address, 4).unwrap();
        assert!(!host.released());
        back.recorded.get_mut().unwrap().host = Some(host);
        let mut back = drop_and_reclaim_back(back);
        assert!(back.recorded.get_mut().unwrap().host.is_none());
        let next = device.new_list().unwrap();
        assert_eq!(next.card_constants_at(&shadow, address, 4).unwrap(), slab);
        next.close();
        next.release();
    });
}

#[test]
fn concurrent_thin_handoff_detach_and_tables_done_share_one_recording() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut back = closed_list();
    let addr = (&raw mut *back) as usize;
    let mut front = closed_list();
    front.object = Object::new(&THIN_FUNCTIONS);
    let title = (&raw mut *front) as usize;
    let barrier = std::sync::Barrier::new(4);
    let transfers = AtomicUsize::new(0);
    // Reset only between submissions. The fixture owns the back across
    // generations and simulates a completed translation of each RESET.
    for generation in 0..16 {
        assert_eq!(super::list_reset(title as This, title as This, std::ptr::null()), S_OK);
        {
            let mut data = locked_recording(addr as This);
            data.uploads.push(vec![generation]);
            data.state.set_quad_mask(0x1234);
        }
        {
            let mut front = super::locked_front(title as This);
            front.words.clear();
            front.closed = true;
            let recording = front.recording.as_ref().unwrap();
            recording.back_ptr.store(addr, Ordering::Release);
            recording.done.store(true, Ordering::Release);
        }
        std::thread::scope(|scope| {
            for worker in 0..4 {
                let barrier = &barrier;
                let transfers = &transfers;
                scope.spawn(move || {
                    barrier.wait();
                    for _ in 0..4 {
                        let lists = super::submitted(&[title as This, title as This]);
                        assert_eq!(lists, [addr as This; 2]);
                        assert_eq!(super::submitted_as(title as This), addr as This);
                        if worker < 2 {
                            tables_done(&lists);
                            continue;
                        }
                        if worker == 2 {
                            assert!(detach(&lists).0.is_empty());
                        } else {
                            assert!(detach_parts(&lists).is_empty());
                        }
                        // A hostless fixture cannot swap a D3D12 list. Exercise
                        // the same payload transfer under the production guard.
                        let (uploads, _state) = locked_recording(lists[0]).take_payload();
                        if !uploads.is_empty() {
                            assert_eq!(uploads, [vec![generation]]);
                            transfers.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        assert!(super::locked_front(title as This).submitted);
        assert_eq!(transfers.load(Ordering::Relaxed), generation as usize + 1);
    }
}

#[test]
fn sharded_list_counters_and_direct_translate_accumulate_draws_and_dispatches() {
    // Keep the unwind check in this test so no parallel counter drain
    // can consume its increments.
    let _ = super::super::take_counts();
    let unwound = std::panic::catch_unwind(|| {
        let _counts = ChunkCounts { draws: 7, dispatches: 3 };
        panic!("interrupted translation");
    });
    assert!(unwound.is_err());
    let (draws, dispatches) = super::super::take_counts();
    assert!(draws >= 7 && dispatches >= 3);

    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut front_list = closed_list();
                front_list.thin.get_mut().unwrap().begin(0, std::ptr::null());
                let front_this: This = (&raw mut *front_list).cast_const().cast();
                super::draw(front_this, 3, 1, 0, 0);
                super::draw_indexed(front_this, 6, 1, 0, 0, 0);
                super::dispatch_mesh(front_this, 2, 1, 1);
                super::dispatch(front_this, 4, 1, 1);
                super::dispatch_x(front_this, 64, 1, 1, super::super::USE_THREAD_DIMENSIONS);
                let stream = std::mem::take(&mut front_list.thin.get_mut().unwrap().words);

                let mut back = closed_list();
                let back_this: This = (&raw mut *back).cast_const().cast();
                let abandoned = std::sync::atomic::AtomicBool::new(false);

                barrier.wait();
                let (calls, closed) = super::translate(back_this, &stream, &abandoned);
                assert_eq!(calls, 6); // RESET + 3 draws + 2 dispatches
                assert!(!closed);
            });
        }
    });
    let (draws, dispatches) = super::super::take_counts();
    assert!(draws >= 12, "expected at least 12 sharded draws across 4 threads, got {draws}");
    assert!(dispatches >= 8, "expected at least 8 sharded dispatches across 4 threads, got {dispatches}");
}

#[test]
fn stack_barrier_groups_round_trips_inline_and_spilled_batches() {
    for group_count in [1usize, 4, 8, 12] {
        let mut list = closed_list();
        list.thin.get_mut().unwrap().begin(0, std::ptr::null());
        list.thin.get_mut().unwrap().words.clear();
        let this: This = (&raw mut *list).cast_const().cast();

        let global_recs: Vec<[u32; 4]> = (0..group_count)
            .map(|i| [i as u32, (i as u32) + 1, 0x10, 0x20])
            .collect();
        let groups: Vec<super::Group> = global_recs
            .iter()
            .map(|rec| super::Group {
                kind: 0, // global barrier (16 bytes)
                count: 1,
                records: rec.as_ptr().cast(),
            })
            .collect();
        super::barrier_groups(this, group_count as u32, groups.as_ptr().cast());
        let stream = std::mem::take(&mut list.thin.get_mut().unwrap().words);

        let cmds: Vec<_> = super::commands(&stream).collect();
        assert_eq!(cmds.len(), 1);
        let (op, w) = cmds[0];
        assert_eq!(op, super::BARRIER_GROUPS);
        assert_eq!(w[0], group_count as u64);
        assert_eq!(w[1], 1);
        for k in 0..group_count {
            let head = w[2 + k];
            assert_eq!(head as u32, 0);
            assert_eq!((head >> 32) as u32, 1);
        }

        // Translate on a hostless back list (verifies SmallVec decode without panic/OOB).
        let mut back = closed_list();
        let back_this: This = (&raw mut *back).cast_const().cast();
        let abandoned = std::sync::atomic::AtomicBool::new(false);
        let (calls, closed) = super::translate(back_this, &stream, &abandoned);
        assert_eq!(calls, 1);
        assert!(!closed);
    }
}
