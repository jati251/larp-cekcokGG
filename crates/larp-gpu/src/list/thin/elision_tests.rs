use super::*;

// A pipeline header with non-deleting AddRef/Release slots. Reset only
// stores the initial pointer, so no device or pipeline is needed.
static HEADER: Table<3> = Table(object::missing_table::<{ object::PIPELINE }, 3>());

// Force all objects to hash to the same slot, even before overflow.
#[repr(C, align(1024))]
struct Counted {
    object: Object,
    adds: AtomicUsize,
    releases: AtomicUsize,
}

impl Counted {
    fn new() -> Self {
        extern "system" fn add(ptr: This) -> u32 {
            // SAFETY: this table belongs only to Counted, whose first field is Object.
            unsafe { &*ptr.cast::<Counted>() }.adds.fetch_add(1, Relaxed);
            object::add_ref(ptr)
        }
        extern "system" fn release(ptr: This) -> u32 {
            // SAFETY: the test keeps the object alive through the last release.
            unsafe { &*ptr.cast::<Counted>() }.releases.fetch_add(1, Relaxed);
            object::release(ptr)
        }
        static TABLE: Table<3> = Table([std::ptr::null(), add as *const (), release as *const ()]);
        Self { object: Object::new(&TABLE), adds: 0.into(), releases: 0.into() }
    }

    fn check(&self, adds: usize, releases: usize) {
        assert_eq!((self.adds.load(Relaxed), self.releases.load(Relaxed)), (adds, releases));
    }
}

#[test]
fn retain_once_across_collisions_overflow_handover_and_completion() {
    let objects: Vec<_> = (0..65).map(|_| Counted::new()).collect();
    let mut front = Front::default();
    front.begin(0, std::ptr::null());
    let recording = front.recording.clone().unwrap();
    held(&recording.inner).scheduled = true;
    for object in &objects[..RETAIN_SLOTS] {
        front.retain(&object.object);
        front.retain(&objects[0].object);
    }
    assert!(front.retained.overflow.is_none());
    let buffer = front.refs.as_ptr();
    front.hand_over();
    assert!(front.refs.is_empty());
    assert_eq!(front.refs.as_ptr(), buffer);
    assert_eq!(held(&recording.inner).refs.len(), RETAIN_SLOTS);
    for object in objects.iter().rev().chain(&objects) {
        front.retain(&object.object);
    }
    assert!(front.retained.overflow_active && front.retained.overflow.is_some());
    front.close();
    assert!(
        !front.retained.overflow_active
            && front.retained.overflow.as_ref().is_some_and(|set| set.is_empty())
            && front.retained.slots == [0; RETAIN_SLOTS]
    );
    for object in &objects {
        object.check(1, 0);
    }
    assert!(recording.run(false).is_none());
    for object in &objects {
        object.check(1, 1);
    }
    drop(front);
    drop(recording);
    for object in &objects {
        object.check(1, 1);
    }
}

#[test]
fn retain_resets_on_abandon_elision_and_drop() {
    let (a, b) = (Counted::new(), Counted::new());
    let mut front = Front::default();
    front.begin(0, std::ptr::null());
    let abandoned = front.recording.clone().unwrap();
    held(&abandoned.inner).scheduled = true;
    front.retain(&a.object);
    front.hand_over();
    front.retain(&b.object);
    front.retain(&a.object);
    front.leave();
    b.check(1, 1);
    a.check(1, 0);
    drop(abandoned);
    a.check(1, 1);

    front.begin(0, std::ptr::null());
    for _ in 0..3 {
        front.retain(&a.object);
        front.retain(&b.object);
    }
    let recording = front.recording.clone().unwrap();
    if larp_tracy::ON || crate::cardzones::times() {
        // Reserve the job only when timestamps preclude elision.
        held(&recording.inner).scheduled = true;
    }
    front.close();
    if !recording.done() {
        assert!(recording.run(false).is_none());
    }
    a.check(2, 2);
    b.check(2, 2);
    front.begin(0, std::ptr::null());
    front.retain(&a.object);
    front.retain(&a.object);
    drop(front);
    a.check(3, 3);
}

#[test]
fn state_only_recording_short_circuits_without_worker_or_host_list() {
    let pipeline = Object::new(&HEADER);
    let mut list = boxed(0, std::ptr::null(), Made::Front);
    let this: This = (&raw mut *list).cast_const().cast();
    assert_eq!(object::add_ref(&pipeline), 1);
    assert_eq!(list_reset(this, this, &pipeline), S_OK);
    assert_eq!(object::release(&pipeline), 1);
    viewports(this, 1, &D3D12_VIEWPORT::default());
    compute_constant(this, 0, 42, 0);
    let (rec, storage, remaining) = {
        let f = locked_front(this);
        assert_eq!(f.refs.len(), 1);
        (f.recording.clone().unwrap(), f.words.as_ptr(), chunk() - 1 - f.words.len())
    };
    // A final CLOSE would hit the handover threshold exactly.
    let values = vec![0u32; (remaining - 3) * 2];
    graphics_constants(this, 1, values.len() as u32, values.as_ptr(), 0);
    assert_eq!(locked_front(this).words.len(), chunk() - 1);
    let before = empty_lists_elided();
    assert_eq!(list_close(this), S_OK);
    if larp_tracy::ON || crate::cardzones::times() {
        rec.wait(true);
        assert_eq!(rec.handed.load(Acquire), 1);
        return;
    }
    assert!(rec.done() && held(&rec.inner).closed);
    assert!(empty_lists_elided() > before);
    assert_eq!(rec.handed.load(Acquire), 0);
    assert!(!held(&READY).queue.iter().any(|r| Arc::ptr_eq(r, &rec)));
    assert!(rec.back().is_null() && host_list(this).is_none());
    assert_eq!(object::add_ref(&pipeline), 1, "initial pipeline still pinned");
    object::release(&pipeline);
    {
        let f = locked_front(this);
        assert!(f.refs.is_empty() && f.retained.slots == [0; RETAIN_SLOTS] && f.retained.overflow.is_none());
        assert_eq!(f.words.capacity(), 0);
    }
    TLS_WORDS.with_borrow(|local| assert!(local.iter().any(|s| s.is_empty() && s.as_ptr() == storage)));
    let lists = submitted(&[this, this]);
    assert!(lists.is_empty() && detach_parts(&lists).is_empty());
    assert!(submitted_as(this).is_null());
}

#[test]
fn side_effecting_opcodes_force_full_translation() {
    // Independent inventory of the full stream, including all plain
    // commands, reserved clear/discard slots and a future opcode.
    let mut work = vec![
        Plain::TOPOLOGY as u64, Plain::SET_PIPELINE as u64, Plain::DRAW as u64,
        Plain::DRAW_INDEXED as u64, Plain::DISPATCH as u64, Plain::DISPATCH_X as u64,
        Plain::DISPATCH_MESH as u64, Plain::DISPATCH_MESH_X as u64, Plain::COPY_BUFFER as u64,
        Plain::COPY_RESOURCE as u64, Plain::COPY_RESOURCE_X as u64, Plain::COPY_MEMORY as u64,
        Plain::RESOLVE as u64, Plain::BEGIN_QUERY as u64, Plain::END_QUERY as u64,
        Plain::RESOLVE_QUERIES as u64, Plain::EXECUTE_INDIRECT as u64, Plain::WRITE32 as u64,
        Plain::WRITE64 as u64, Plain::WAIT_VALUE as u64, Plain::WAIT_VALUE64 as u64,
        Plain::SYNC_CACHE as u64, Plain::SYNC_WAIT as u64, UPLOAD, BARRIER, BARRIER_GROUPS,
        TARGETS, CLEAR_RTV, CLEAR_DSV, COPY_TEXTURE, TABLE, after(19), after(20), after(21), 0xffff,
    ];
    if cfg!(feature = "diagnostics") {
        work.extend([
            Plain::STENCIL_REF as u64, Plain::DEPTH_BOUNDS as u64, Plain::QUAD_MASK as u64,
            Plain::COMPUTE_VIEW as u64, Plain::GRAPHICS_VIEW as u64,
        ]);
    }
    for op in 0..=ROOT_VIEW {
        assert_eq!(is_pure_state_op(op), !work.contains(&op), "opcode {op}");
    }
    assert!((ROOT_VIEW + 1..=0xffff).all(|op| !is_pure_state_op(op)));
    assert!(!is_pure_state_op(u64::MAX));
    for op in work {
        for blob in [false, true] {
            let mut f = Front::default();
            f.begin(0, std::ptr::null());
            let rec = f.recording.clone().unwrap();
            // Reserve the translator to inspect both writers' handoffs.
            // Only UPLOAD owns data, so give it a real box and drain it.
            held(&rec.inner).scheduled = true;
            let arg = if op == UPLOAD {
                Box::into_raw(Box::new(Upload {
                    block: vec![0; 16], place: 0, size: 16, _lifetime: None,
                })) as u64
            } else {
                0
            };
            if blob {
                f.put_with(op, &[arg], &[]);
            } else {
                f.put([op, arg]);
            }
            f.put([Plain::COMPUTE_CONSTANT as u64, 0, 1, 0]);
            assert!(f.has_work && !f.handed_any, "opcode {op}, blob {blob}");
            f.close();
            assert!(!rec.done());
            assert_eq!(rec.handed.load(Acquire), 1);
            assert_eq!(held(&rec.inner).chunks[0].last(), Some(&CLOSE));
            if op == UPLOAD {
                assert!(rec.run(true).is_none() && rec.done());
            }
        }
    }
}

#[test]
fn handed_off_chunk_never_short_circuits_on_close() {
    let mut list = boxed(0, std::ptr::null(), Made::Front);
    let this: This = (&raw mut *list).cast_const().cast();
    assert_eq!(list_reset(this, this, std::ptr::null()), S_OK);
    // RT builds/copies and upscalers reach the back through this drain.
    let back = for_external(this);
    assert!(!back.is_null());
    let rec = {
        let f = locked_front(this);
        assert!(f.handed_any && !f.has_work);
        f.recording.clone().unwrap()
    };
    held(&rec.inner).scheduled = true;
    assert_eq!(list_close(this), S_OK);
    assert!(!rec.done());
    assert_eq!(rec.handed.load(Acquire), 2);
    assert!(rec.run(true).is_none() && rec.done());
    assert_eq!(submitted(&[this]), [back]);
}

#[test]
fn short_circuit_handles_re_reset_and_drop_cleanly() {
    let pipeline = Object::new(&HEADER);
    let mut list = boxed(0, std::ptr::null(), Made::Front);
    let this: This = (&raw mut *list).cast_const().cast();
    assert_eq!(list_close(this), S_OK);
    assert!(submitted(&[this]).is_empty());
    assert_eq!(list_reset(this, this, &pipeline), S_OK);
    let first = locked_front(this).recording.clone().unwrap();
    draw(this, 3, 1, 0, 0);
    assert_eq!(list_reset(this, std::ptr::null(), &pipeline), E_INVALIDARG);
    assert!(Arc::ptr_eq(&first, locked_front(this).recording.as_ref().unwrap()));
    assert_eq!(list_reset_x(this, this, &pipeline, 0), S_OK);
    assert!(first.abandoned.load(Acquire));
    let next = locked_front(this).recording.clone().unwrap();
    assert!(!locked_front(this).has_work);
    let lists = submitted(&[this]); // implicit close
    if !larp_tracy::ON && !crate::cardzones::times() {
        assert!(lists.is_empty() && next.done());
    }
    assert_eq!(list_close(this), S_OK);
    assert_eq!(submitted(&[this]), lists);
    assert_eq!(list_reset(this, this, &pipeline), S_OK);
    assert_eq!(Arc::strong_count(&next), 1);
    let last = Arc::downgrade(locked_front(this).recording.as_ref().unwrap());
    drop(list); // unfinished recording
    assert!(last.upgrade().is_none());
    assert_eq!(object::add_ref(&pipeline), 1);
    object::release(&pipeline);
}
