use super::*;

// These tests exercise the actual drain and its shared OPS queue.
static SERIAL: Mutex<()> = Mutex::new(());
const KEY: [u32; 14] = [3, 0, 0, 0, 64, 0, 64, 0x10001, 28, 1, 0, 1, 0, 0];

// An inert, immortal COM buffer. Only AddRef and Release are used: no
// device, driver, allocator or GPU is involved in testing Op::Upload.
fn buffer() -> ID3D12Resource {
    use std::ffi::c_void;
    use windows::core::{GUID, HRESULT, IUnknown_Vtbl, Interface, PCWSTR};
    type Ptr = *mut c_void;
    extern "system" fn reference(_: Ptr) -> u32 { 1 }
    macro_rules! unused {
        ($result:ty, $($arg:ty),*) => {{
            extern "system" fn unused(_: Ptr, $(_: $arg),*) -> $result { std::process::abort() }
            unused
        }};
    }
    static BUFFER: &ID3D12Resource_Vtbl = &ID3D12Resource_Vtbl {
        base__: ID3D12Pageable_Vtbl {
            base__: ID3D12DeviceChild_Vtbl {
                base__: ID3D12Object_Vtbl {
                    base__: IUnknown_Vtbl {
                        QueryInterface: unused!(HRESULT, *const GUID, *mut Ptr),
                        AddRef: reference,
                        Release: reference,
                    },
                    GetPrivateData: unused!(HRESULT, *const GUID, *mut u32, Ptr),
                    SetPrivateData: unused!(HRESULT, *const GUID, u32, *const c_void),
                    SetPrivateDataInterface: unused!(HRESULT, *const GUID, Ptr),
                    SetName: unused!(HRESULT, PCWSTR),
                },
                GetDevice: unused!(HRESULT, *const GUID, *mut Ptr),
            },
        },
        Map: unused!(HRESULT, u32, *const D3D12_RANGE, *mut Ptr),
        Unmap: unused!((), u32, *const D3D12_RANGE),
        GetDesc: unused!((), *mut D3D12_RESOURCE_DESC),
        GetGPUVirtualAddress: unused!(u64,),
        WriteToSubresource: unused!(HRESULT, u32, *const D3D12_BOX, *const c_void, u32, u32),
        ReadFromSubresource: unused!(HRESULT, Ptr, u32, u32, u32, *const D3D12_BOX),
        GetHeapProperties: unused!(HRESULT, *mut D3D12_HEAP_PROPERTIES, *mut D3D12_HEAP_FLAGS),
    };
    // SAFETY: BUFFER is a static interface pointer with the full resource
    // vtable. Its reference methods never mutate or deallocate it.
    unsafe { ID3D12Resource::from_raw((&raw const BUFFER).cast_mut().cast()) }
}

fn upload(d: &LoadedDetile) -> Option<Op> {
    Some(Op::Upload { into: d.hosted.clone(), buffer: buffer(), copies: vec![(0, Default::default())] })
}

fn fixture() -> (Record, Arc<Shape>, Arc<Hosted>) {
    let shape = crate::texevents::handle_shape(&KEY, 0).unwrap();
    let hosted = Hosted::for_compaction_test(0);
    let l = Loaded { texture: 0, desc: KEY, memory: 0, size: shape.layout().size, row_prefix_len: 0 };
    let mut r = loaded_record(&l, KEY, None);
    r.shown = Some((0, shape.clone(), hosted.clone()));
    (r, shape, hosted)
}

fn view(handle: u64) -> View {
    let mut desc = [0; 16];
    desc[10] = handle as u32;
    desc[11] = (handle >> 32) as u32;
    View::Placed(false, KEY, desc)
}

// Hold the worker's queue reference here until the test lets it run.
fn pending(detile: fn(&LoadedDetile) -> Option<Op>) -> (Arc<LoadedJob>, Arc<Hosted>) {
    let (mut r, shape, hosted) = fixture();
    let landing = Arc::new(Landing::default());
    r.loaded.as_mut().unwrap().landing = Some(landing.clone());
    let d = LoadedDetile {
        texture: 0,
        shape,
        hosted: hosted.clone(),
        snapshot: Snapshot(Vec::new()),
        landing,
        detile: Some(detile),
    };
    let (handle, job) = with_mips(|m| insert_loaded(m, r, Some(d), None));
    assert!(hosted.unlanded());
    assert!(matches!(crate::texevents::lookup(&view(handle)), Ok((h, _)) if Arc::ptr_eq(&h, &hosted)));
    (job.unwrap(), hosted)
}

fn assert_removed(hosted: &Arc<Hosted>) {
    assert!(!hosted.unlanded());
    assert!(!PENDING_LOADED.lock().unwrap().contains_key(&(Arc::as_ptr(hosted) as usize)));
}

fn assert_uploaded(handle: u64, texture: &Arc<Hosted>) {
    assert_removed(texture);
    assert!(matches!(take().as_slice(),
        [Op::Upload { into, .. }, Op::Shows { handle: h, hosted }]
            if *h == handle && Arc::ptr_eq(into, texture) && Arc::ptr_eq(hosted, texture)));
    sent(&[handle]);
    field_names(handle, false);
}

fn queued_upload() -> (u64, Arc<Hosted>) {
    let (mut r, _, hosted) = fixture();
    let upload = Unsent { _buffer: buffer(), base: std::ptr::null(), copies: Vec::new() };
    r.loaded.as_mut().unwrap().readback = Readback::Upload(upload, None);
    let op = Op::Upload { into: hosted.clone(), buffer: buffer(), copies: Vec::new() };
    let (handle, _) = with_mips(|m| insert_loaded(m, r, None, Some(op)));
    assert_eq!(take().len(), 2);
    (handle, hosted)
}

#[test]
fn sent_does_not_block_while_mips_write_lock_is_held() {
    let _serial = SERIAL.lock().unwrap();
    let (handle, first) = queued_upload();
    let next = Hosted::for_compaction_test(2);
    let last = Hosted::for_compaction_test(3);
    let mut guard = MIPS.write().unwrap();
    let m = guard.as_mut().unwrap();
    let before = APPLIED.load(Relaxed);
    // Queue the next exchange before the first prelude finishes. Even
    // a changed shown must not publish any part of the next prefix.
    record(m, handle).unwrap().shown.as_mut().unwrap().2 = next.clone();
    OPS.lock().unwrap().show(handle, next.clone(), true);
    let (done, returned) = mpsc::channel();
    let submit = std::thread::spawn(move || {
        sent(&[handle]);
        done.send(()).unwrap();
    });
    // The timeout is a deadlock guard. Success requires completion
    // while this thread still owns the lock, independent of scheduling.
    let result = returned.recv_timeout(std::time::Duration::from_secs(5));
    if result.is_err() {
        drop(guard);
        submit.join().unwrap();
        panic!("sent waited for the writer");
    }
    submit.join().unwrap();
    assert_eq!(APPLIED.load(Relaxed), before);
    drain_sent(m);
    assert_eq!(APPLIED.load(Relaxed), before + 1);
    assert!(record(m, handle).unwrap().loaded.as_ref().unwrap().readback.on_card(&first));
    assert_eq!(take().len(), 1);
    sent(&[handle]);
    OPS.lock().unwrap().show(handle, last.clone(), true);
    assert_eq!(take().len(), 1);
    sent(&[handle]);
    drop(guard);
    with_mips(|m| {
        assert_eq!(APPLIED.load(Relaxed), before + 3);
        assert!(record(m, handle).unwrap().loaded.as_ref().unwrap().readback.on_card(&last));
    });
    field_names(handle, false);
}

#[test]
fn release_cancels_only_its_own_in_flight_exchange() {
    let _serial = SERIAL.lock().unwrap();
    let (old, _) = queued_upload();
    field_names(old, false);
    let (mut r, _, hosted) = fixture();
    let initial = Hosted::for_compaction_test(1);
    r.loaded.as_mut().unwrap().readback = Readback::Card(initial.clone(), None);
    let handle = with_mips(|m| insert(m, r));
    OPS.lock().unwrap().show(handle, hosted.clone(), true);
    sent(&[old]);
    with_mips(|m| {
        assert!(record(m, handle).unwrap().loaded.as_ref().unwrap().readback.on_card(&initial));
    });
    assert_eq!(take().len(), 1);
    sent(&[handle]);
    with_mips(|m| {
        assert!(record(m, handle).unwrap().loaded.as_ref().unwrap().readback.on_card(&hosted));
    });
    field_names(handle, false);
    assert!(OPS.lock().unwrap().loaded.is_empty());
}

#[test]
fn sent_drain_race_never_strands_notification() {
    let _serial = SERIAL.lock().unwrap();
    let (handle, first) = queued_upload();
    let rounds = 512;
    std::thread::scope(|scope| {
        let (go, begin) = mpsc::channel();
        let (done, returned) = mpsc::channel();
        scope.spawn(move || {
            while begin.recv().is_ok() {
                sent(&[handle]);
                done.send(()).unwrap();
            }
        });
        let mut expected = first;
        for i in 0..rounds {
            let mut guard = MIPS.write().unwrap();
            if i != 0 {
                expected = Hosted::for_compaction_test(i);
                OPS.lock().unwrap().show(handle, expected.clone(), true);
                assert_eq!(take().len(), 1);
            }
            let target = TAKEN.load(Relaxed);
            go.send(()).unwrap();
            drain_sent(guard.as_mut().unwrap());
            if i % 2 == 0 {
                drop(guard);
                returned.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            } else {
                returned.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                drop(guard);
            }
            // No further submit or with_mips call to rescue a lost wake.
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while APPLIED.load(Relaxed) != target && Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert_eq!(APPLIED.load(Relaxed), target);
            with_mips_read(|m| {
                let r = record_ref(m.unwrap(), handle).unwrap();
                assert!(r.loaded.as_ref().unwrap().readback.on_card(&expected));
            });
        }
    });
    assert!(OPS.lock().unwrap().loaded.is_empty());
    field_names(handle, false);
}

#[test]
fn loaded_detile_parser_defaults_to_worker() {
    for value in [None, Some("worker"), Some(""), Some("unknown")] {
        assert!(!inline_loaded_detile(value));
    }
    assert!(inline_loaded_detile(Some("inline")));
    assert!(inline_loaded_detile(Some(" InLiNe ")));
}

#[test]
fn needed_job_is_run_by_the_drain() {
    let _guard = SERIAL.lock().unwrap();
    let (job, hosted) = pending(upload);
    needed(&hosted);
    needed(&hosted);
    assert_eq!(NEEDED.lock().unwrap().len(), 1);
    land_needed();
    assert!(job.landing.wait_timeout(std::time::Duration::ZERO));
    assert_uploaded(job.handle, &hosted);
    job.run();
    assert!(take().is_empty());
}

#[test]
fn claimed_job_bounds_the_drain() {
    let _guard = SERIAL.lock().unwrap();
    let (job, hosted) = pending(upload);
    let (resume, hold) = mpsc::channel();
    let (claimed, ready) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let d = job.claim().unwrap();
        claimed.send(()).unwrap();
        let _ = hold.recv_timeout(std::time::Duration::from_secs(2));
        run_loaded_detile(job.handle, d);
        job.handle
    });
    ready.recv().unwrap();
    needed(&hosted);
    let before = LAND_TIMEOUTS.load(Relaxed);
    let start = std::time::Instant::now();
    land_needed();
    let elapsed = start.elapsed();
    assert_eq!(LAND_TIMEOUTS.load(Relaxed), before + 1);
    assert!(elapsed >= LAND_WAIT && elapsed < LAND_WAIT * 10, "{elapsed:?}");
    assert!(take().is_empty() && hosted.unlanded());
    resume.send(()).unwrap();
    assert_uploaded(worker.join().unwrap(), &hosted);
}

#[test]
fn claimed_jobs_share_one_drain_deadline() {
    let _guard = SERIAL.lock().unwrap();
    let (first, a) = pending(upload);
    let (second, b) = pending(upload);
    let (queued, c) = pending(upload);
    let first_detile = first.claim().unwrap();
    let second_detile = second.claim().unwrap();
    for hosted in [&a, &b, &c] {
        needed(hosted);
    }
    let before = LAND_TIMEOUTS.load(Relaxed);
    land_needed();
    // Inspect actual waits instead of imposing a wall-clock upper bound
    // on the test thread, which may itself have been descheduled.
    assert!(first.landing.waited.load(Relaxed));
    assert!(!second.landing.waited.load(Relaxed));
    assert_eq!(LAND_TIMEOUTS.load(Relaxed), before + 3);
    assert!(queued.cell.lock().unwrap().is_some());
    assert!(take().is_empty());
    run_loaded_detile(first.handle, first_detile);
    assert_uploaded(first.handle, &a);
    run_loaded_detile(second.handle, second_detile);
    assert_uploaded(second.handle, &b);
    queued.run();
    assert_uploaded(queued.handle, &c);
}

#[test]
fn pending_cleanup_survives_unwind_and_checks_job_identity() {
    let _guard = SERIAL.lock().unwrap();
    let (job, hosted) = pending(upload);
    let detile = job.claim().unwrap();
    assert!(remove_pending(&hosted, &Arc::new(Landing::default())).is_none());
    assert!(hosted.unlanded());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _finish = FinishLoaded(&detile);
        panic!("publication failed");
    })).is_err());
    assert_removed(&hosted);
    assert!(job.landing.wait_timeout(std::time::Duration::ZERO));
    field_names(job.handle, false);
}

#[test]
fn unused_job_is_not_forced() {
    let _guard = SERIAL.lock().unwrap();
    let (job, hosted) = pending(upload);
    land_needed();
    assert!(take().is_empty() && hosted.unlanded());
    assert!(job.cell.lock().unwrap().is_some());
    job.run();
    assert_uploaded(job.handle, &hosted);
}

#[test]
fn no_upload_is_never_ready() {
    let _guard = SERIAL.lock().unwrap();
    let (job, hosted) = pending(|_| None);
    needed(&hosted);
    land_needed();
    let (r, _, inline) = fixture();
    let (handle, _) = with_mips(|m| insert_loaded(m, r, None, None));
    for (handle, texture) in [(job.handle, hosted), (handle, inline)] {
        assert_removed(&texture);
        assert!(!texture.ready());
        assert!(matches!(crate::texevents::lookup(&view(handle)), Err(crate::texevents::Miss::Creation)));
        assert!(matches!(object_asked(handle, &KEY, 0), AtHandle::Refused));
        field_names(handle, false);
    }
    assert!(take().is_empty());
}

#[test]
fn released_handle_job_is_dropped() {
    let _guard = SERIAL.lock().unwrap();
    for claimed in [false, true] {
        let (job, hosted) = pending(upload);
        needed(&hosted);
        let detile = claimed.then(|| job.claim().unwrap());
        field_names(job.handle, false);
        assert_removed(&hosted);
        assert!(job.cell.lock().unwrap().is_none());
        assert!(job.landing.wait_timeout(std::time::Duration::ZERO));
        land_needed();
        if let Some(d) = detile {
            publish_loaded_detile(job.handle, &d, upload(&d), Readback::Unavailable);
        }
        job.run();
        assert!(take().is_empty());
    }
}
