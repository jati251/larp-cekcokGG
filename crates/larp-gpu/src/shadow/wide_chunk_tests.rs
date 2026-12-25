use super::{Job, wide};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn wide_executes_empty_single_chunked_and_concurrent_batches() {
    wide(Vec::new());

    let one = Arc::new(AtomicUsize::new(0));
    let one_ref = one.clone();
    wide(vec![Box::new(move || {
        one_ref.fetch_add(1, Ordering::Relaxed);
    })]);
    assert_eq!(one.load(Ordering::Relaxed), 1);

    const N: usize = 96;
    let seen: Arc<Vec<AtomicUsize>> = Arc::new((0..N).map(|_| AtomicUsize::new(0)).collect());
    let jobs = (0..N)
        .map(|i| {
            let seen = seen.clone();
            Box::new(move || {
                seen[i].fetch_add(1, Ordering::Relaxed);
            }) as Job
        })
        .collect();
    wide(jobs);
    for (i, c) in seen.iter().enumerate() {
        assert_eq!(c.load(Ordering::Relaxed), 1, "job {i} ran unexpected count");
    }

    std::thread::scope(|s| {
        for t in 0..4 {
            s.spawn(move || {
                let count = Arc::new(AtomicUsize::new(0));
                let jobs = (0..32)
                    .map(|_| {
                        let count = count.clone();
                        Box::new(move || {
                            count.fetch_add(1, Ordering::Relaxed);
                        }) as Job
                    })
                    .collect();
                wide(jobs);
                assert_eq!(count.load(Ordering::Relaxed), 32, "thread {t}");
            });
        }
    });
}

#[test]
fn wide_handles_zero_and_one_job_batches() {
    for _ in 0..32 {
        wide(Vec::new());

        let ran = Arc::new(AtomicUsize::new(0));
        let ran_ref = ran.clone();
        wide(vec![Box::new(move || {
            ran_ref.fetch_add(1, Ordering::Relaxed);
        })]);
        assert_eq!(ran.load(Ordering::Relaxed), 1);
    }

    let single_ran = Arc::new(AtomicUsize::new(0));
    let single_ran_ref = single_ran.clone();
    let single_panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wide(vec![Box::new(move || {
            if single_ran_ref.fetch_add(1, Ordering::Relaxed) == 0 {
                panic!("single-job panic");
            }
        }) as Job]);
    }));
    assert!(single_panic.is_err());
    assert_eq!(single_ran.load(Ordering::Relaxed), 1);

    let both = Arc::new(AtomicUsize::new(0));
    let jobs = (0..2)
        .map(|_| {
            let both = both.clone();
            Box::new(move || {
                both.fetch_add(1, Ordering::Relaxed);
            }) as Job
        })
        .collect();
    wide(jobs);
    assert_eq!(both.load(Ordering::Relaxed), 2);
}

#[test]
fn wide_stress_many_workers_tiny_batches_execute_once() {
    let warmup = Arc::new(AtomicUsize::new(0));
    let (w1, w2) = (warmup.clone(), warmup.clone());
    wide(vec![
        Box::new(move || {
            w1.fetch_add(1, Ordering::Relaxed);
        }),
        Box::new(move || {
            w2.fetch_add(1, Ordering::Relaxed);
        }),
    ]);
    assert_eq!(warmup.load(Ordering::Relaxed), 2);

    const WORKERS: usize = 8;
    const ROUNDS: usize = 500;
    std::thread::scope(|s| {
        for t in 0..WORKERS {
            s.spawn(move || {
                for round in 0..ROUNDS {
                    let n = 1 + ((round + t) % 8);
                    let seen: Arc<Vec<AtomicUsize>> =
                        Arc::new((0..n).map(|_| AtomicUsize::new(0)).collect());
                    let jobs = (0..n)
                        .map(|i| {
                            let seen = seen.clone();
                            Box::new(move || {
                                seen[i].fetch_add(1, Ordering::Relaxed);
                            }) as Job
                        })
                        .collect();
                    wide(jobs);
                    for (i, count) in seen.iter().enumerate() {
                        assert_eq!(
                            count.load(Ordering::Relaxed),
                            1,
                            "worker {t} round {round} job {i}/{n} ran unexpected count"
                        );
                    }
                }
            });
        }
    });
}

#[test]
fn wide_panic_runs_same_chunk_siblings_and_wakes_submitter() {
    // 64 jobs => chunk_size() == 4, so each 4-job slice is one claimed chunk.
    // Panics at 0, 5, 18, 63 cover first, middle, and last positions in a chunk.
    const N: usize = 64;
    let panic_indices = [0usize, 5, 18, 63];
    let seen: Arc<Vec<AtomicUsize>> = Arc::new((0..N).map(|_| AtomicUsize::new(0)).collect());
    let threads: Arc<Vec<Mutex<Option<std::thread::ThreadId>>>> =
        Arc::new((0..N).map(|_| Mutex::new(None)).collect());

    let jobs: Vec<Job> = (0..N)
        .map(|i| {
            let seen = seen.clone();
            let threads = threads.clone();
            let should_panic = panic_indices.contains(&i);
            Box::new(move || {
                *threads[i].lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(std::thread::current().id());
                seen[i].fetch_add(1, Ordering::Relaxed);
                if should_panic {
                    panic!("intentional wide job panic at {i}");
                }
            }) as Job
        })
        .collect();

    let concurrent_seen: Arc<Vec<AtomicUsize>> =
        Arc::new((0..N).map(|_| AtomicUsize::new(0)).collect());
    let concurrent_jobs: Vec<Job> = (0..N)
        .map(|i| {
            let concurrent_seen = concurrent_seen.clone();
            Box::new(move || {
                concurrent_seen[i].fetch_add(1, Ordering::Relaxed);
            }) as Job
        })
        .collect();

    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wide(jobs)));
        let _ = tx.send(res);
    });
    let (tx_other, rx_other) = std::sync::mpsc::channel();
    let handle_other = std::thread::spawn(move || {
        let res =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wide(concurrent_jobs)));
        let _ = tx_other.send(res);
    });

    let res = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("wide() submitter hung after panicking chunk jobs");
    let err = res.expect_err("wide() should propagate the first job panic");
    let msg = err
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| err.downcast_ref::<&'static str>().copied())
        .unwrap_or("");
    assert!(msg.starts_with("intentional wide job panic at "), "unexpected panic: {msg:?}");
    handle.join().expect("submitter wrapper thread failed");

    let res_other = rx_other
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("concurrent wide() submitter hung");
    assert!(res_other.is_ok(), "concurrent healthy batch should not inherit foreign panic");
    handle_other.join().expect("concurrent wrapper thread failed");

    for (i, count) in seen.iter().enumerate() {
        assert_eq!(count.load(Ordering::Relaxed), 1, "job {i} ran unexpected count");
    }
    for (i, count) in concurrent_seen.iter().enumerate() {
        assert_eq!(count.load(Ordering::Relaxed), 1, "concurrent job {i} ran unexpected count");
    }

    // Verify all 4 jobs in each panicking chunk shared the same thread and still ran.
    for chunk_start in [0usize, 4, 16, 60] {
        let first = threads[chunk_start]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .expect("chunk start ran");
        for offset in 1..4 {
            let sibling = threads[chunk_start + offset]
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .expect("chunk sibling ran");
            assert_eq!(
                sibling,
                first,
                "job {} should share chunk thread with {}",
                chunk_start + offset,
                chunk_start
            );
        }
    }

    // Verify pool workers survived and continue serving new batches without hanging.
    let after = Arc::new(AtomicUsize::new(0));
    let follow_up: Vec<Job> = (0..16)
        .map(|_| {
            let after = after.clone();
            Box::new(move || {
                after.fetch_add(1, Ordering::Relaxed);
            }) as Job
        })
        .collect();
    let (tx2, rx2) = std::sync::mpsc::channel();
    let handle2 = std::thread::spawn(move || {
        wide(follow_up);
        let _ = tx2.send(());
    });
    rx2.recv_timeout(std::time::Duration::from_secs(5))
        .expect("worker pool hung on follow-up batch after panic");
    handle2.join().expect("follow-up wrapper thread failed");
    assert_eq!(after.load(Ordering::Relaxed), 16);
}
