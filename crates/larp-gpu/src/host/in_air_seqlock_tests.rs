use super::{flights_write, in_air_changed, in_air_disjoint};
use std::sync::Mutex;

/// Serializes tests that mutate the global `IN_AIR` state.
static TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn seqlock_bounds_match_written_ranges_and_clear_to_disjoint() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    in_air_changed(&[], &[]);
    assert!(in_air_disjoint(0x1000, 0x2000));
    assert!(!flights_write(0x1000, 0x2000));

    in_air_changed(&[(0x2000, 0x3000), (0x5000, 0x6000)], &[(1, 0x2000, 0x3000)]);
    // Strictly outside [0x2000, 0x6000) -> lock-free disjoint fast path.
    assert!(in_air_disjoint(0x1000, 0x2000));
    assert!(in_air_disjoint(0x6000, 0x7000));
    assert!(!flights_write(0x1000, 0x2000));
    assert!(!flights_write(0x6000, 0x7000));

    // Inside gap [0x3000, 0x5000) -> falls through to RwLock and returns false.
    assert!(!in_air_disjoint(0x3000, 0x5000));
    assert!(!flights_write(0x3000, 0x5000));

    // Overlapping ranges -> returns true.
    assert!(!in_air_disjoint(0x2800, 0x2900));
    assert!(flights_write(0x2800, 0x2900));
    assert!(flights_write(0x5F00, 0x6100));

    // Clearing restores empty fast path.
    in_air_changed(&[], &[]);
    assert!(in_air_disjoint(0x2800, 0x2900));
    assert!(!flights_write(0x2800, 0x2900));
}

#[test]
fn seqlock_handles_concurrent_readers_and_writer() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    in_air_changed(&[], &[]);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    // Far-below range must never falsely report written.
                    assert!(!flights_write(0x100, 0x200));
                    // Overlap query may race with writer, must never panic or hang.
                    let _ = flights_write(0x4000, 0x4100);
                }
            })
        })
        .collect();
    for i in 0..2000usize {
        if i % 2 == 0 {
            in_air_changed(&[(0x4000, 0x5000)], &[(99, 0x4000, 0x5000)]);
        } else {
            in_air_changed(&[], &[]);
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for r in readers {
        r.join().expect("reader thread panicked");
    }
    in_air_changed(&[], &[]);
}
