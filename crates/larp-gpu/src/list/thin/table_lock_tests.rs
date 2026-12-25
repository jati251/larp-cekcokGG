use super::*;

/// No lock of table `i` is held for writing.
fn free(i: usize) -> bool {
    LOCKS[i][..lanes()].iter().all(|s| s.0.try_read().is_ok())
}

#[test]
fn a_rewrite_covers_the_inline_lane_and_every_worker_until_drop() {
    const TABLE: usize = 23;
    let rewrite = Rewriting::begin();
    table_writing(TABLE as u32);
    table_writing(TABLE as u32);
    assert_eq!(HELD.with_borrow(Vec::len), lanes());
    for shard in &LOCKS[TABLE][..lanes()] {
        assert!(matches!(shard.0.try_read(), Err(std::sync::TryLockError::WouldBlock)));
    }
    drop(rewrite);
    assert!(free(TABLE));
    assert!(HELD.with_borrow(Vec::is_empty));
}

#[test]
fn a_rewrite_keeps_draws_from_the_tables_it_writes_and_no_others() {
    // Outside a rewrite nothing is taken.
    table_writing(6);
    assert!(free(6));
    let rewrite = Rewriting::begin();
    assert!(free(6) && free(9));
    table_writing(6);
    table_writing(6);
    assert!(!free(6) && free(9));
    // A second table of the same rewrite (a block's setter binding another).
    table_writing(9);
    assert!(!free(6) && !free(9));
    drop(rewrite);
    assert!(free(6) && free(9) && !rewriting());
}
