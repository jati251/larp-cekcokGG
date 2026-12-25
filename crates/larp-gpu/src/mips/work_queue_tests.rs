use super::*;
use std::sync::Barrier;
use std::time::Duration;

#[test]
fn pool_sizing_caps_small_and_large_hosts() {
    for n in [1, 4, 8, 10, 12, 14, 16] {
        assert_eq!(pool_workers(n), 2);
    }
    assert_eq!(pool_workers(18), 3);
    assert_eq!(pool_workers(24), 4);
    assert_eq!(pool_workers(64), 4);
}

#[test]
fn full_queue_returns_job_and_shutdown_drains_in_order() {
    let q = WorkQueue::new(2);
    q.try_push(10).unwrap();
    q.try_push(20).unwrap();
    assert_eq!(q.try_push(30), Err((Given::Full, 30)));
    assert_eq!(q.pop(), Some(10));
    q.try_push(30).unwrap();
    q.close();
    assert_eq!(q.try_push(40), Err((Given::Stopped, 40)));
    assert_eq!(q.pop(), Some(20));
    assert_eq!(q.pop(), Some(30));
    assert_eq!(q.pop(), None);
}

#[test]
fn dropping_producer_wakes_all_idle_consumers() {
    let workers = Workers { queue: Arc::new(WorkQueue::<usize>::new(1)) };
    let (done, completed) = mpsc::channel();
    let start = Arc::new(Barrier::new(5));
    let mut threads = Vec::new();
    for _ in 0..4 {
        let (q, start, done) = (workers.queue.clone(), start.clone(), done.clone());
        threads.push(std::thread::spawn(move || {
            start.wait();
            done.send(q.pop()).unwrap();
        }));
    }
    start.wait();
    drop(workers);
    for _ in 0..4 {
        assert_eq!(completed.recv_timeout(Duration::from_secs(5)), Ok(None));
    }
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn workers_can_run_two_jobs_before_either_finishes() {
    type Job = (mpsc::Sender<std::thread::ThreadId>, mpsc::Receiver<()>);
    let workers = Workers::start("test-mips", 2, |(started, release): Job| {
        started.send(std::thread::current().id()).unwrap();
        let _ = release.recv_timeout(Duration::from_secs(5));
    }).unwrap();
    let (started, active) = mpsc::channel();
    let (first, wait_first) = mpsc::channel();
    let (second, wait_second) = mpsc::channel();
    workers.queue.try_push((started.clone(), wait_first)).unwrap();
    workers.queue.try_push((started, wait_second)).unwrap();
    let a = active.recv_timeout(Duration::from_secs(3)).unwrap();
    let b = active.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_ne!(a, b);
    first.send(()).unwrap();
    second.send(()).unwrap();
}

#[test]
fn multiple_producers_and_consumers_deliver_each_job_once() {
    const N: usize = 1024;
    let q = Arc::new(WorkQueue::new(7));
    let mut consumers = Vec::new();
    for _ in 0..3 {
        let q = q.clone();
        consumers.push(std::thread::spawn(move || {
            std::iter::from_fn(|| q.pop()).collect::<Vec<_>>()
        }));
    }
    std::thread::scope(|scope| {
        for producer in 0..4 {
            let q = q.clone();
            scope.spawn(move || {
                for i in 0..N {
                    let id = producer * N + i;
                    while let Err((why, returned)) = q.try_push(id) {
                        assert_eq!((why, returned), (Given::Full, id));
                        std::thread::yield_now();
                    }
                }
            });
        }
    });
    q.close();
    let mut got: Vec<_> = consumers.into_iter().flat_map(|h| h.join().unwrap()).collect();
    got.sort_unstable();
    assert_eq!(got, (0..4 * N).collect::<Vec<_>>());
}
