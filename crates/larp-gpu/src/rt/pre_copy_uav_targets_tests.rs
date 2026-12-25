#[test]
fn pre_copy_uav_targets_includes_dest_and_positions_pool_without_duplicates() {
    use super::pre_copy_uav_targets;

    // Distinct AS buffers + positions copy: barriers all three in one batch.
    let (targets, len) = pre_copy_uav_targets(1u32, 2, Some(3));
    assert_eq!(&targets[..len], &[1, 2, 3]);

    // Distinct AS buffers without positions copy: barriers source and destination.
    let (targets, len) = pre_copy_uav_targets(1u32, 2, None);
    assert_eq!(&targets[..len], &[1, 2]);

    // Suballocated source and destination in the same buffer + positions copy: deduplicates AS buffer.
    let (targets, len) = pre_copy_uav_targets(1u32, 1, Some(3));
    assert_eq!(&targets[..len], &[1, 3]);

    // Same AS buffer and no positions copy: single barrier.
    let (targets, len) = pre_copy_uav_targets(1u32, 1, None);
    assert_eq!(&targets[..len], &[1]);
}
