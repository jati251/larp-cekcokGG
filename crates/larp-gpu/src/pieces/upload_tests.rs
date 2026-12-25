use super::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

type Queue = PendingUploads<u64, ()>;

fn copy(from: u64, len: u64) -> crate::host::CopyUp<u64> {
    crate::host::CopyUp { class: crate::host::CopyClass::Pieces, to: 42, from, offset: 0, at: 0, len }
}

#[test]
fn submission_only_releases_queued_bytes_while_producer_prepares() {
    let pending = Mutex::new(Queue::new());
    let drained = Condvar::new();
    let slow = reserve(&pending, &drained, 192 << 20, || unreachable!());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut fast = reserve(&pending, &drained, 64 << 20, || unreachable!());
            fast.publish(copy(1, 64 << 20), None);
            {
                let p = pending.lock().unwrap();
                assert_eq!(p.outstanding(), MOST);
                assert!(p.busy(1));
            }
            let mut copies = Vec::new();
            for bytes in [64 << 20, 0] {
                drain_into(&Mutex::new(None), &pending, &drained, &mut copies, &mut Vec::new());
                assert_eq!(copies.drain(..).map(|c| c.len).sum::<u64>(), bytes);
            }
            let p = pending.lock().unwrap();
            assert_eq!(p.outstanding(), 192 << 20);
            assert!(!p.busy(64 << 20));
            assert!(p.busy((64 << 20) + 1));
            assert!(p.busy(u64::MAX));
        });
    });
    drop(slow);
    assert_eq!(pending.lock().unwrap().outstanding(), 0);
}

#[test]
fn cancellation_wakes_blocked_producer_on_oom_stale_piece_and_unwind() {
    for reason in ["oom", "stale", "panic"] {
        let pending = Mutex::new(Queue::new());
        let drained = Condvar::new();
        let (waiting, ready) = mpsc::channel();
        let (done, woke) = mpsc::channel();
        std::thread::scope(|scope| {
            let guard = reserve(&pending, &drained, MOST, || unreachable!());
            scope.spawn(|| {
                let _next = reserve(&pending, &drained, 1, || waiting.send(()).unwrap());
                done.send(()).unwrap();
            });
            ready.recv_timeout(Duration::from_secs(2)).unwrap();
            let result = std::panic::catch_unwind(move || {
                let _guard = guard;
                if reason == "oom" {
                    return;
                }
                let table = Mutex::new(State::default());
                let mut s = table.lock().unwrap();
                tests::insert(&mut s, UNIT, 0, 1);
                s.release(UNIT);
                tests::insert(&mut s, UNIT, 0, 1);
                s.pieces.get_mut(&UNIT).unwrap().id = UNIT + 1;
                assert!(s.current(UNIT, UNIT).is_none());
                assert!(s.current(UNIT, UNIT + 1).is_some());
                if reason == "panic" {
                    panic!("cancel during preparation");
                }
            });
            assert_eq!(result.is_err(), reason == "panic");
            woke.recv_timeout(Duration::from_millis(750)).unwrap();
        });
        let p = pending.lock().unwrap();
        assert_eq!((p.preparing, p.queued), (0, 0));
        assert!(p.copies.is_empty() && p.holds.is_empty());
    }
}

#[test]
fn lone_oversize_and_soft_timeout_keep_later_batch_charged() {
    let pending = Mutex::new(Queue::new());
    let drained = Condvar::new();
    let slow = reserve(&pending, &drained, MOST + 1, || unreachable!());
    let mut copies = Vec::new();
    drain_into(&Mutex::new(None), &pending, &drained, &mut copies, &mut Vec::new());
    assert!(copies.is_empty());
    let start = Instant::now();
    let mut later = reserve(&pending, &drained, 1, || {});
    assert!(start.elapsed() >= Duration::from_secs(1));
    later.publish(copy(1, 1), None);
    drop(slow);
    assert_eq!(pending.lock().unwrap().outstanding(), 1);
    assert!(pending.lock().unwrap().busy(MOST));
    drain_into(&Mutex::new(None), &pending, &drained, &mut copies, &mut Vec::new());
    assert_eq!(copies[0].len, 1);
    assert_eq!(pending.lock().unwrap().outstanding(), 0);
}

#[test]
fn paused_table_owner_cannot_block_ready_drain_and_late_publication() {
    let mut s = State::default();
    s.resting.push_back((0, Rest::Units(0, 0, 1, None)));
    s.resting.push_back((u64::MAX, Rest::Units(0, 1, 1, None)));
    let table = Mutex::new(Some(s));
    let pending = Mutex::new(Queue::new());
    let drained = Condvar::new();
    reserve(&pending, &drained, 7, || unreachable!()).publish(copy(1, 7), None);
    let (sent, received) = mpsc::channel();
    std::thread::scope(|scope| {
        let mut late = reserve(&pending, &drained, 9, || unreachable!());
        let g = table.lock().unwrap();
        scope.spawn(|| {
            let mut copies = Vec::with_capacity(16);
            drain_into(&table, &pending, &drained, &mut copies, &mut Vec::new());
            sent.send(copies).unwrap();
        });
        // A blocking maintenance lock would time out here. Unwinding
        // releases the table before the scope joins its worker.
        let first = received.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!((first[0].from, first[0].len), (1, 7));
        assert_eq!(g.as_ref().unwrap().resting.len(), 2);
        assert_eq!(pending.lock().unwrap().outstanding(), 9);
        late.publish(copy(2, 9), None);
        drop(g);
    });
    let mut copies = Vec::new();
    drain_into(&table, &pending, &drained, &mut copies, &mut Vec::new());
    assert_eq!(copies.len(), 1);
    assert_eq!((copies[0].from, copies[0].len), (2, 9));
    assert!(copies.capacity() >= 16);
    assert_eq!(pending.lock().unwrap().outstanding(), 0);
    let g = table.lock().unwrap();
    let resting = &g.as_ref().unwrap().resting;
    assert_eq!(resting.len(), 1);
    assert_eq!(resting[0].0, u64::MAX);
}

#[test]
fn empty_drain_reclaims_finished_releases_without_another_make() {
    let mut s = State::default();
    for first in 0..2048 {
        s.resting.push_back((0, Rest::Units(0, first, 1, None)));
    }
    let table = Mutex::new(Some(s));
    let pending = Mutex::new(Queue::new());
    let mut copies = Vec::new();
    drain_into(&table, &pending, &Condvar::new(), &mut copies, &mut Vec::new());
    assert!(copies.is_empty());
    assert!(table.lock().unwrap().as_ref().unwrap().resting.is_empty());
}

#[test]
fn released_sparse_mapping_survives_reuse_and_fifo_drain_until_retirement() {
    let pending = Mutex::new(Queue::new());
    let drained = Condvar::new();
    let old = Arc::new(());
    let mapping = Arc::downgrade(&old);
    let new = Arc::new(());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            reserve(&pending, &drained, 8, || unreachable!()).publish(copy(1, 8), Some(old.clone()));
        });
    });
    drop(old); // Last logical piece released and settled before the first drain.
    assert_eq!(mapping.strong_count(), 1);
    reserve(&pending, &drained, 4, || unreachable!()).publish(copy(2, 4), Some(new.clone()));
    assert_eq!(pending.lock().unwrap().queued, 12);
    let (mut copies, mut holds) = (Vec::new(), Vec::new());
    drain_into(&Mutex::new(None), &pending, &drained, &mut copies, &mut holds);
    assert_eq!(copies.iter().map(|c| (c.to, c.from, c.len)).collect::<Vec<_>>(), [(42, 1, 8), (42, 2, 4)]);
    assert_eq!(pending.lock().unwrap().outstanding(), 0);
    assert_eq!(holds.len(), 2);
    assert!(Arc::ptr_eq(&holds[1], &new));
    drop(copies);
    assert_eq!(mapping.strong_count(), 1);
    drop(holds); // Completion releases the retired batch.
    assert!(mapping.upgrade().is_none());
    assert_eq!(Arc::strong_count(&new), 1);
}
