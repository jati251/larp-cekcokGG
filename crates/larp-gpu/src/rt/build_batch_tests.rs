use super::{
    BuildBatch, InstanceBatch, InstanceWait, LastDecode, changed_position_views, instance_table, ordered_scratch_addresses,
    scratch_range,
};
use std::sync::Arc;

#[test]
fn decode_sharing_checks_the_full_view_and_every_shader_constant() {
    fn check<const N: usize>(params: [u32; N]) {
        let mut pass = LastDecode::default();
        let mut calls = 0usize;
        assert_eq!(pass.output(0x1000, params, 0x8000, || calls += 1), 0x8000);
        assert_eq!(pass.output(0x1000, params, 0x8100, || panic!("duplicate")), 0x8000);
        // Identical low address bits and constants, different GPU mapping.
        assert_eq!(pass.output(0x1_0000_1000, params, 0x8200, || calls += 1), 0x8200);
        assert_eq!(calls, 2);
        for i in 0..N {
            let mut changed = params;
            changed[i] ^= 1;
            assert_eq!(pass.output(0x1_0000_1000, changed, 0x8300, || calls += 1), 0x8300);
            assert_eq!(pass.output(0x1_0000_1000, params, 0x8400, || calls += 1), 0x8400);
        }
        assert_eq!(calls, 2 + 2 * N);
    }
    check([77, 1, 4, 512, 4096]); // triangles, swap, bias, vertex bound, stream bound
    check([512, 12, 8, 0]); // vertices, stride, bias, reserved
}

#[test]
fn refits_and_independent_recordings_never_inherit_decode_addresses() {
    let params = [512, 12, 8, 0];
    let mut first = LastDecode::default();
    let mut concurrent = LastDecode::default();
    let mut calls = 0;
    assert_eq!(first.output(0x1000, params, 0x8000, || calls += 1), 0x8000);
    assert_eq!(concurrent.output(0x1000, params, 0x9000, || calls += 1), 0x9000);
    assert_eq!(first.output(0x1000, params, 0x8100, || panic!("lost first result")), 0x8000);
    // A refit refreshes the same source address in a new recording call.
    let mut refit = LastDecode::default();
    assert_eq!(refit.output(0x1000, params, 0xa000, || calls += 1), 0xa000);
    assert_eq!(calls, 3);
}

#[test]
fn scratch_ranges_follow_address_order_and_ignore_duplicate_starts() {
    let inputs = [0x5000, 0x1000, 0, 0x1100, 0x1000];
    let sorted = ordered_scratch_addresses(&inputs);
    assert_eq!(scratch_range(&sorted, 0x1000, 0x1000), 0x100);
    assert_eq!(scratch_range(&sorted, 0x1100, 0x200), 0x200);
    assert_eq!(scratch_range(&sorted, 0x5000, 0x800), 0x800);
    assert_eq!(inputs[0], 0x5000);
    assert!(matches!(ordered_scratch_addresses(&sorted), std::borrow::Cow::Borrowed(_)));
}

#[test]
fn position_views_rebind_only_when_their_gpu_address_changes() {
    let mut previous = None;
    assert_eq!(changed_position_views(&mut previous, [0, 2, 3, 4]), [true; 4]);
    assert_eq!(changed_position_views(&mut previous, [0, 2, 3, 4]), [false; 4]);
    assert_eq!(changed_position_views(&mut previous, [0, 5, 3, 6]), [false, true, false, true]);
    assert_eq!(changed_position_views(&mut previous, [0, 5, 3, 6]), [false; 4]);
}

#[test]
fn instance_dispatches_bind_once_and_wait_for_prior_work_or_a_reused_array() {
    let mut instances = InstanceBatch::default();
    assert_eq!(instances.push(0x1000, false), (true, InstanceWait::PriorWork));
    assert_eq!(instances.push(0x2000, true), (false, InstanceWait::None));
    assert_eq!(instances.push(0x1000, true), (false, InstanceWait::SameArray));
    assert_eq!(instances.push(0x2000, true), (false, InstanceWait::None));
    assert_eq!(instances.push(0x2000, true), (false, InstanceWait::SameArray));

    let mut with_decodes = InstanceBatch::default();
    assert_eq!(with_decodes.push(0x1000, true), (true, InstanceWait::None));
}

#[test]
fn instance_upload_reuses_only_the_same_snapshot_and_retries_failure() {
    let first = Arc::new(1);
    let second = Arc::new(1);
    let mut cached = None;
    assert_eq!(instance_table(&mut cached, &first, |_| Some([16, 32])), Some([16, 32]));
    assert_eq!(instance_table(&mut cached, &first, |_| panic!("already uploaded")), Some([16, 32]));
    assert_eq!(instance_table(&mut cached, &second, |_| None), None);
    assert_eq!(instance_table(&mut cached, &first, |_| panic!("failed upload did not replace it")), Some([16, 32]));
    assert_eq!(instance_table(&mut cached, &second, |_| Some([48, 64])), Some([48, 64]));
}

#[test]
fn interleaved_scratch_and_results_end_the_batch() {
    let mut batch = BuildBatch::default();
    assert!(!batch.push(false, 0x1000, 0x200, 0x8000, 0x200));
    assert!(batch.push(false, 0x8100, 0x200, 0x9000, 0x200));
    assert!(batch.push(false, 0x6000, 0x200, 0x8000, 0x200));
}

#[test]
fn builds_share_an_end_barrier_until_result_scratch_or_level_changes() {
    let mut batch = BuildBatch::default();
    assert!(!batch.push(false, 0x1000, 0x100, 0x8000, 0x100));
    assert!(!batch.push(false, 0x1100, 0x100, 0x8100, 0x100));
    assert!(batch.push(false, 0x1200, 0x100, 0x8180, 0x100));
    assert!(!batch.push(false, 0x1000, 0x100, 0x8000, 0x100));
    assert!(batch.push(false, 0x1000, 0x100, 0x9000, 0x100));
    assert!(batch.push(true, 0x2000, 0x100, 0xA000, 0x100));
    assert!(!batch.push(true, 0x2100, 0x100, 0xA100, 0x100));
    assert!(batch.push(false, 0x3000, 0x100, 0xB000, 0x100));
}
