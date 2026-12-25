use super::{POOL_BYTES, POOL_CLASSES, Pool, class_of};

#[test]
fn a_read_takes_the_power_of_two_class_that_holds_it() {
    assert_eq!(class_of(1), Some((0, 4096)));
    assert_eq!(class_of(4096), Some((0, 4096)));
    assert_eq!(class_of(4097), Some((1, 8192)));
    assert_eq!(class_of(3 << 20), Some((10, 4 << 20)));
    assert_eq!(class_of(1 << (12 + POOL_CLASSES - 1)), Some((POOL_CLASSES - 1, 1 << (12 + POOL_CLASSES - 1))));
    assert_eq!(class_of((1 << (12 + POOL_CLASSES - 1)) + 1), None);
}

#[test]
fn blocks_given_back_are_taken_again_by_their_class_up_to_the_cap() {
    let mut pool = Pool::new();
    assert_eq!(pool.take(3, 32 << 10), None);
    assert!(pool.give(3, 32 << 10, 0x1000));
    assert!(pool.give(3, 32 << 10, 0x2000));
    assert_eq!(pool.bytes, 64 << 10);
    // Another class has none.
    assert_eq!(pool.take(4, 64 << 10), None);
    assert_eq!(pool.take(3, 32 << 10), Some(0x2000));
    assert_eq!(pool.take(3, 32 << 10), Some(0x1000));
    assert_eq!(pool.take(3, 32 << 10), None);
    assert_eq!(pool.bytes, 0);
    // Past the cap, the caller frees the block.
    let big = POOL_BYTES / 2;
    assert!(pool.give(15, big, 0x10_0000));
    assert!(pool.give(15, big, 0x20_0000));
    assert!(!pool.give(0, 4096, 0x3000));
    assert_eq!(pool.bytes, POOL_BYTES);
}

/// A buffer's bytes outlive the map's reference while a request holds
/// them, and go back to the pool only with the last.
#[test]
fn a_pooled_block_goes_back_with_its_last_reference() {
    let memory = super::Memory::for_read(10_000);
    assert_eq!(memory.len, 10_000);
    let held = memory.clone();
    drop(memory);
    // SAFETY: the held reference keeps the block; it is ours to write.
    unsafe { std::ptr::write_bytes(held.at, 0x5A, held.len) };
    drop(held);
    // A second buffer of the class works whether it reuses the block or not.
    let next = super::Memory::for_read(9_000);
    // SAFETY: as above.
    unsafe { std::ptr::write_bytes(next.at, 0, next.len) };
    assert!(next.cap >= next.len);
}
