use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

// Addresses far from any other test's (nothing is read at them: the
// spans only compare numbers).
const BASE: usize = 0x7a5a_0000_0000;

// A read in a slot ends on the thread that began it: `Reading` must not
// be `Send` (this is ambiguous, and fails to build, if it is).
const _: fn() = || {
    trait AmbiguousIfSend<A> {
        fn some_item() {}
    }
    impl<T: ?Sized> AmbiguousIfSend<()> for T {}
    impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}
    let _ = <Reading as AmbiguousIfSend<_>>::some_item;
};

#[test]
fn a_slot_outlives_its_thread_while_a_read_in_it_is_live() {
    // As when a thread's own destructor holds a read past the one that
    // frees its slot.
    let at = BASE + 0x600_0000;
    let slot = &OWN[OWN_SLOTS - 1];
    assert!(!slot.taken.swap(true, SeqCst));
    slot.at.store(at, SeqCst);
    slot.end.store(at + 64, SeqCst);
    let held = Held::Own(slot);
    free_or_orphan(slot);
    assert!(slot.taken.load(SeqCst), "the slot was freed under a live read");
    assert!(own_reads_meet(at, at + 8), "a change would not see the read");
    drop(held);
    assert!(!own_reads_meet(at, at + 8));
    assert!(!slot.taken.load(SeqCst), "the read did not free its orphaned slot");
    assert!(!slot.orphan.load(SeqCst));
}

#[test]
fn a_read_in_its_own_slot_holds_off_a_change_over_its_bytes() {
    let at = BASE;
    let held = title_memory_reading_now(at, 4096).expect("no change registered over these bytes");
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let change = scope.spawn(|| {
            let _c = title_memory_remapping(at + 1024, 4096);
            done.store(true, SeqCst);
        });
        // A change elsewhere does not wait for the read.
        drop(title_memory_remapping(at + 0x10_0000, 4096));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!done.load(SeqCst), "the change began under a read over its bytes");
        drop(held);
        change.join().unwrap();
    });
    assert!(done.load(SeqCst));
}

#[test]
fn no_read_begins_over_a_change_and_others_still_begin() {
    let at = BASE + 0x100_0000;
    let change = title_memory_remapping(at, 8192);
    assert!(title_memory_reading_now(at + 4096, 16).is_none());
    // Bytes the change does not touch (taken through the list: a
    // change is registered).
    let other = title_memory_reading_now(at + 0x10_0000, 16);
    assert!(other.is_some());
    drop(other);
    drop(change);
    assert!(title_memory_reading_now(at + 4096, 16).is_some());
}

/// The check after publishing: a change counted after the first look
/// (here: before publishing, on bytes the read does not touch) still
/// sends the read to the list, its slot emptied again.
#[test]
fn a_change_counted_after_the_first_look_still_sends_the_read_to_the_list() {
    let at = BASE + 0x500_0000;
    let slot = own_slot().expect("a free slot");
    let change = title_memory_remapping(at + 0x10_0000, 4096);
    assert!(publish_own(slot, at, at + 64).is_none(), "a read stayed in its slot with a change registered");
    assert_eq!(slot.end.load(SeqCst), 0, "the slot was not emptied");
    drop(change);
}

#[test]
fn slots_of_ended_threads_are_taken_again() {
    // More threads than slots, one after another: each ends before the
    // next begins, so each finds a slot.
    for _ in 0..OWN_SLOTS * 2 {
        std::thread::spawn(|| {
            assert!(own_slot().is_some(), "a slot was not freed when its thread ended");
            let r = title_memory_reading_now(BASE + 0x200_0000, 64);
            assert!(r.is_some());
        })
        .join()
        .unwrap();
    }
}

#[test]
fn a_thread_reading_twice_keeps_the_second_in_the_list() {
    let at = BASE + 0x300_0000;
    let a = title_memory_reading_now(at, 64).unwrap();
    let b = title_memory_reading_now(at + 4096, 64).unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let change = scope.spawn(|| {
            let _c = title_memory_remapping(at + 4096, 64);
            done.store(true, SeqCst);
        });
        std::thread::sleep(Duration::from_millis(50));
        drop(a);
        std::thread::sleep(Duration::from_millis(50));
        assert!(!done.load(SeqCst), "the change began under the second read");
        drop(b);
        change.join().unwrap();
    });
}

/// A change that unwinds while it waits for a read leaves the list and
/// the count with it (dropping its span does both).
#[test]
fn a_change_that_unwinds_while_waiting_leaves_no_trace() {
    let at = BASE + 0x700_0000;
    let id = {
        let mut s = spans();
        s.next += 1;
        let id = s.next;
        s.changes.push((id, at, at + 4096, false));
        CHANGES_LIVE.fetch_add(1, SeqCst);
        id
    };
    // What `title_memory_remapping` holds from the count on, dropped
    // as an unwind would drop it.
    let unwound = std::panic::catch_unwind(|| {
        let _held = Span(id, true);
        panic!("the wait unwinds");
    });
    assert!(unwound.is_err());
    assert!(!spans().changes.iter().any(|c| c.0 == id));
}

/// Readers and changers over the same few blocks, many times over: a
/// block is never read while a change of it is under way. Each side
/// marks the block while it holds it and checks the other's mark.
#[test]
fn reads_and_changes_never_overlap_under_contention() {
    const BLOCKS: usize = 4;
    const BLOCK: usize = 4096;
    let at = BASE + 0x400_0000;
    let readers: [AtomicUsize; BLOCKS] = std::array::from_fn(|_| AtomicUsize::new(0));
    let changing: [AtomicBool; BLOCKS] = std::array::from_fn(|_| AtomicBool::new(false));
    let stop = AtomicBool::new(false);
    let (reads, refused, changes) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let own_before = own_taken();
    std::thread::scope(|scope| {
        for t in 0..6 {
            let (readers, changing, stop, reads, refused) = (&readers, &changing, &stop, &reads, &refused);
            scope.spawn(move || {
                let mut i = t;
                while !stop.load(SeqCst) {
                    i = (i * 7 + 3) % BLOCKS;
                    let Some(_r) = (if i % 2 == 0 {
                        title_memory_reading_now(at + i * BLOCK + 8, 64)
                    } else {
                        Some(title_memory_reading(at + i * BLOCK + 8, 64))
                    }) else {
                        refused.fetch_add(1, SeqCst);
                        continue;
                    };
                    readers[i].fetch_add(1, SeqCst);
                    assert!(!changing[i].load(SeqCst), "read in place during a change of its block");
                    std::hint::spin_loop();
                    readers[i].fetch_sub(1, SeqCst);
                    reads.fetch_add(1, SeqCst);
                }
            });
        }
        for t in 0..2 {
            let (readers, changing, stop, changes) = (&readers, &changing, &stop, &changes);
            scope.spawn(move || {
                let mut i = t;
                while !stop.load(SeqCst) {
                    i = (i + 1) % BLOCKS;
                    // Some time with no change registered, for reads to
                    // take their own slots and changes to meet them there.
                    for _ in 0..(i + 1) * 200 {
                        std::hint::spin_loop();
                    }
                    let _c = title_memory_remapping(at + i * BLOCK, BLOCK);
                    changing[i].store(true, SeqCst);
                    assert_eq!(readers[i].load(SeqCst), 0, "change under way during a read of its block");
                    std::hint::spin_loop();
                    changing[i].store(false, SeqCst);
                    changes.fetch_add(1, SeqCst);
                }
            });
        }
        // Until there is enough of both to tell, not a fixed time.
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let (r, own) = (reads.load(SeqCst), own_taken() - own_before);
            if r > 20_000 && changes.load(SeqCst) > 1_000 && own > 1_000 && own < r {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, SeqCst);
    });
    let (r, c, own) = (reads.load(SeqCst), changes.load(SeqCst), own_taken() - own_before);
    assert!(r > 1000 && c > 100, "too little contention to tell: {r} reads, {c} changes");
    assert!(own > 100 && own < r, "both ways should be taken: {own} of {r} reads in own slots");
    // This test's changes all left the list (the count is shared with
    // other tests running at the same time, so not that).
    let end = at + BLOCKS * BLOCK;
    assert!(!spans().changes.iter().any(|c| meet(c.1, c.2, at, end)), "a change was left in the list");
}

/// Micro-benchmark (run by hand with `--ignored --nocapture`): reads
/// in place begun and ended per second by 8 threads at once, in their
/// own slots against the spans' list.
#[test]
#[ignore]
fn bench_reads_in_place_own_slots_against_the_list() {
    /// `remap`: a change of bytes no reader reads is held on another
    /// thread for the whole run.
    fn run(own: bool, remap: bool) -> f64 {
        const THREADS: usize = 8;
        const EACH: usize = 400_000;
        let (held, done) = (AtomicBool::new(false), AtomicBool::new(false));
        std::thread::scope(|outer| {
            if remap {
                let (held, done) = (&held, &done);
                outer.spawn(move || {
                    let _c = title_memory_remapping(BASE + 0x1800_0000, 0x1000);
                    held.store(true, SeqCst);
                    while !done.load(SeqCst) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                });
                while !held.load(SeqCst) {
                    std::hint::spin_loop();
                }
            }
            let rate = run_readers(own, THREADS, EACH);
            done.store(true, SeqCst);
            rate
        })
    }
    fn run_readers(own: bool, threads: usize, each: usize) -> f64 {
        let start = Instant::now();
        std::thread::scope(|scope| {
            for t in 0..threads {
                scope.spawn(move || {
                    let at = BASE + 0x800_0000 + t * 0x10_0000;
                    for k in 0..each {
                        let end = at + 64 + (k & 63);
                        let r = if own { title_memory_reading_now(at, 64 + (k & 63)) } else { read_listed_now(at, end) };
                        std::hint::black_box(&r);
                    }
                });
            }
        });
        (threads * each) as f64 / start.elapsed().as_secs_f64()
    }
    for remap in [false, true] {
        for round in 0..3 {
            let (list, own) = (run(false, remap), run(true, remap));
            let with = if remap { "an unrelated change held" } else { "no change" };
            println!("{with}, round {round}: list {:.1} M reads/s, own slots {:.1} M reads/s ({:.2}x)", list / 1e6, own / 1e6, own / list);
        }
    }
}
