use super::*;

#[test]
fn snapshot_pool_caps_at_kept_and_rejects_oversized_single_buffers() {
    let _drain = std::mem::take(&mut *POOL.lock().unwrap_or_else(|e| e.into_inner()));
    give_back(Vec::with_capacity(SNAPSHOT_POOL_KEPT + 4096));
    assert!(POOL.lock().unwrap_or_else(|e| e.into_inner()).is_empty());

    for _ in 0..3 {
        give_back(Vec::with_capacity(30 << 20));
    }
    {
        let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let total: usize = pool.iter().map(Vec::capacity).sum();
        assert!(total <= SNAPSHOT_POOL_KEPT, "total {total} exceeded {SNAPSHOT_POOL_KEPT}");
        assert_eq!(pool.len(), 2);
    }

    let reused = pooled(20 << 20);
    assert!(reused.capacity() >= (20 << 20));
    assert_eq!(POOL.lock().unwrap_or_else(|e| e.into_inner()).len(), 1);
    drop(reused);
    let _drain = std::mem::take(&mut *POOL.lock().unwrap_or_else(|e| e.into_inner()));
}
