use super::{HeapPassGate, Ordering, PassRun, PassTurn};
use std::sync::Barrier;

fn start(gate: &HeapPassGate, stamp: u64) -> PassRun<'_> {
    let PassTurn::Run(pass) = gate.turn(stamp, true) else { panic!("pass already complete") };
    pass
}

#[test]
fn a_running_pass_is_owed_not_waited_for() {
    let gate = HeapPassGate::new();
    let owner = start(&gate, 1);
    assert!(matches!(gate.turn(1, false), PassTurn::Owed));
    assert_eq!(gate.completed.load(Ordering::Acquire), 0);
    owner.finish();
}

#[test]
fn settle_waits_until_the_running_pass_finishes() {
    let gate = HeapPassGate::new();
    let ready = Barrier::new(2);
    std::thread::scope(|scope| {
        let owner = start(&gate, 7);
        let waiter = scope.spawn(|| {
            assert!(matches!(gate.turn(7, false), PassTurn::Owed));
            ready.wait();
            assert!(matches!(gate.turn(7, true), PassTurn::Done));
            assert_eq!(gate.completed.load(Ordering::Acquire), 7);
        });
        ready.wait();
        assert!(!waiter.is_finished());
        owner.finish();
    });
}

#[test]
fn settle_runs_the_pass_an_unwound_owner_left() {
    let gate = HeapPassGate::new();
    let result = std::panic::catch_unwind(|| {
        let _owner = start(&gate, 5);
        assert!(matches!(gate.turn(5, false), PassTurn::Owed));
        panic!("owner unwound");
    });
    assert!(result.is_err());
    assert!(gate.running.is_poisoned());
    start(&gate, 5).finish();
    assert!(matches!(gate.turn(5, true), PassTurn::Done));
}

#[test]
fn a_finished_stamp_is_never_run_again() {
    let gate = HeapPassGate::new();
    start(&gate, 7).finish();
    let _owner = start(&gate, 8);
    for stamp in 0..=7 {
        for wait in [false, true] {
            assert!(matches!(gate.turn(stamp, wait), PassTurn::Done));
        }
    }
}

#[test]
fn an_older_running_pass_leaves_the_newer_stamp_to_the_settler() {
    let gate = HeapPassGate::new();
    let owner = start(&gate, 3);
    assert!(matches!(gate.turn(4, false), PassTurn::Owed));
    owner.finish();
    start(&gate, 4).finish();
    assert_eq!(gate.completed.load(Ordering::Acquire), 4);
}

#[test]
fn an_unfinished_pass_is_not_published_on_drop() {
    let gate = HeapPassGate::new();
    drop(start(&gate, 1));
    let PassTurn::Run(pass) = gate.turn(1, false) else { panic!("unfinished stamp lost") };
    pass.finish();
    assert_eq!(gate.completed.load(Ordering::Acquire), 1);
}

#[test]
fn eight_recorders_run_each_stamp_once() {
    use std::sync::atomic::AtomicUsize;
    let gate = HeapPassGate::new();
    let runs: Vec<_> = (0..10_000).map(|_| AtomicUsize::new(0)).collect();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for (i, count) in runs.iter().enumerate() {
                    let stamp = i as u64 + 1;
                    let turn = match gate.turn(stamp, false) {
                        PassTurn::Owed => gate.turn(stamp, true),
                        other => other,
                    };
                    match turn {
                        PassTurn::Run(pass) => {
                            count.fetch_add(1, Ordering::Relaxed);
                            pass.finish();
                        }
                        PassTurn::Done => {}
                        PassTurn::Owed => panic!("unsettled debt"),
                    }
                    assert!(gate.completed.load(Ordering::Acquire) >= stamp);
                }
            });
        }
    });
    assert!(runs.iter().all(|n| n.load(Ordering::Relaxed) == 1));
}
