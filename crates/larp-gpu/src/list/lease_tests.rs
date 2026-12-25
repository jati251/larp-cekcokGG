use super::*;
use std::sync::atomic::Ordering::Relaxed;

pub(super) fn stub() -> Arc<HostLease> {
    Arc::new(HostLease { host: None, sent: false.into(), ran: false.into(), reclaimable: false.into() })
}

fn detached(host: Arc<HostLease>) -> Detached {
    Detached { host, _uploads: Vec::new(), _state: None }
}

#[test]
fn a_sent_spare_waits_for_retirement_and_the_last_borrower() {
    let lease = stub();
    lease.reclaimable.store(true, Relaxed);
    let flight = vec![detached(lease.clone())];
    mark_sent(&flight, &[0]);
    assert!(lease.sent.load(Relaxed) && !lease.ran.load(Relaxed));
    recycle(flight, &[0]);
    assert!(lease.ran.load(Relaxed));
    assert_eq!(Arc::strong_count(&lease), 1);
}

#[test]
fn open_or_unsettled_backs_are_not_reclaimable() {
    for (closed, owed) in [(false, 0), (true, 1)] {
        let mut back = back_list_boxed(0);
        let list = back.recorded.get_mut().unwrap();
        let lease = stub();
        list.host = Some(lease.clone());
        list.closed = closed;
        list.state.heap_pass_owed = owed;
        release_back((&raw const *back).cast());
        assert!(!lease.reclaimable.load(Relaxed));
        back.recorded.get_mut().unwrap().state.heap_pass_owed = 0;
    }
}

#[test]
fn release_back_empties_parts_uploads_and_gate() {
    let mut back = boxed(0, std::ptr::null(), Made::Front);
    let list = back.recorded.get_mut().unwrap();
    let part = stub();
    let weak = Arc::downgrade(&part);
    list.earlier.push(Part { waits: Vec::new(), host: part });
    list.uploads.push(vec![1]);
    list.gate.push(ValueWait { address: 0, comparison: 8, reference: 0, mask: None });
    release_back((&raw const *back).cast());
    let list = back.recorded.get_mut().unwrap();
    assert!(list.earlier.is_empty() && list.uploads.is_empty() && list.gate.is_empty());
    assert!(weak.upgrade().is_none());
}

#[cfg(debug_assertions)]
#[test]
fn premature_lease_drop_trips_the_guard_outside_the_recording_lock() {
    let mut back = boxed(0, std::ptr::null(), Made::Front);
    // Deliberately violate the flight invariant. An in-lock drop would
    // poison the recording mutex as the assertion unwinds.
    let flight = detached(stub());
    mark_sent(std::slice::from_ref(&flight), &[0]);
    let part = Part { waits: Vec::new(), host: flight.host };
    back.recorded.get_mut().unwrap().earlier.push(part);
    let this = (&raw const *back).cast();
    assert!(std::panic::catch_unwind(|| release_back(this)).is_err());
    assert!(back.recorded.try_lock().is_ok());
}

#[test]
fn first_detach_leaves_a_shell_and_only_repeats_request_spares() {
    let mut back = boxed(0, std::ptr::null(), Made::Front);
    let list = back.recorded.get_mut().unwrap();
    list.host = Some(stub());
    list.compute = true;
    let (host, _) = list.take_hosts(|_| panic!("eager spare")).unwrap();
    assert!(list.taken && list.host.is_none());
    assert!(list.take_hosts(|_| None).is_none());
    let spare = stub();
    let (repeat, _) = list.take_hosts(|compute| {
        assert!(compute);
        Some(spare.clone())
    }).unwrap();
    assert!(Arc::ptr_eq(&repeat, &spare));
    let weak = Arc::downgrade(&host);
    let flight = vec![detached(host)];
    mark_sent(&flight, &[0]);
    release_back((&raw const *back).cast());
    assert_eq!(weak.strong_count(), 1);
    let list = back.recorded.get_mut().unwrap();
    assert!(list.taken && list.host.is_none());
    assert_eq!(Arc::strong_count(&spare), 2);
    recycle(flight, &[0]);
    assert!(weak.upgrade().is_none());
}

#[test]
fn owned_borrows_survive_concurrent_detach_and_recycle_only_until_drop() {
    let mut back = boxed(0, std::ptr::null(), Made::Front);
    let list = back.recorded.get_mut().unwrap();
    let (part, last) = (stub(), stub());
    let leases = [Arc::downgrade(&part), Arc::downgrade(&last)];
    list.earlier.push(Part { waits: Vec::new(), host: part });
    list.host = Some(last);
    let addr = (&raw const *back) as usize;
    let borrowed = host_lists_of(addr as This);
    assert_eq!(borrowed.len(), 2);
    assert!(!borrowed.spilled());
    std::thread::scope(|scope| {
        scope.spawn(move || {
            // Use the same swap as detach, without allocating a D3D12 spare.
            let (host, earlier) = locked_recording(addr as This).take_hosts(|_| unreachable!()).unwrap();
            let mut flight: Vec<_> = earlier.into_iter().map(|p| detached(p.host)).collect();
            flight.push(detached(host));
            mark_sent(&flight, &[0, 1]);
            recycle(flight, &[0, 1]);
        });
    });
    for (owner, weak) in borrowed.iter().zip(&leases) {
        assert_eq!(weak.as_ptr(), Arc::as_ptr(&owner.0));
        assert_eq!(weak.strong_count(), 1);
        assert!(owner.0.ran.load(Relaxed));
    }
    drop(borrowed);
    assert!(leases.iter().all(|lease| lease.upgrade().is_none()));
    assert!(back.recorded.get_mut().unwrap().taken, "no reset was needed");
}
