use super::{prepend_batch, submission_marks};

#[test]
fn async_prelude_exposes_upload_mark_without_advancing_title_writes() {
    for active in [true, false] {
        let mut prefix = vec![0; 2];
        let mut target = vec![1; 8];
        let mut ends = vec![5];
        let split = prepend_batch(&mut prefix, &mut target, &mut ends, active);
        assert_eq!(split, active);
        if active {
            assert_eq!(ends, [2, 7]);
            assert_eq!(submission_marks(&[41, 42], 43, split), (41, &[42][..]));
            assert_eq!(submission_marks(&[41], 42, split), (41, &[][..]));
        } else {
            assert_eq!(ends, [7]);
            assert_eq!(submission_marks(&[42], 43, split), (42, &[42][..]));
            assert_eq!(submission_marks(&[], 42, split), (42, &[][..]));
        }
    }
    let mut ends = vec![0, 0];
    assert!(prepend_batch(&mut vec![1], &mut vec![2], &mut ends, true));
    assert_eq!(ends, [1, 1, 1]);
}

#[test]
fn prepend_batch_preserves_order_and_shifts_group_ends() {
    let mut prefix = vec!["obj", "mip"];
    let mut target = vec!["title0", "title1", "title2", "copyback"];
    let mut ends = vec![2, 4];

    assert!(!prepend_batch(&mut prefix, &mut target, &mut ends, false));

    assert!(prefix.is_empty());
    assert_eq!(target, ["obj", "mip", "title0", "title1", "title2", "copyback"]);
    assert_eq!(ends, [4, 6]);
}

#[test]
fn prepend_batch_noop_when_prefix_empty() {
    let mut prefix: Vec<&str> = Vec::new();
    let mut target = vec!["title0", "title1"];
    let mut ends = vec![1];

    assert!(!prepend_batch(&mut prefix, &mut target, &mut ends, false));

    assert!(prefix.is_empty());
    assert_eq!(target, ["title0", "title1"]);
    assert_eq!(ends, [1]);
}

#[test]
fn prepend_batch_handles_empty_target_lists() {
    let mut prefix = vec!["obj"];
    let mut target: Vec<&str> = Vec::new();
    let mut ends: Vec<usize> = Vec::new();

    assert!(!prepend_batch(&mut prefix, &mut target, &mut ends, true));

    assert!(prefix.is_empty());
    assert_eq!(target, ["obj"]);
    assert!(ends.is_empty());
}
