use super::{
    ALLOW_COMPACTION, PERFORM_UPDATE, build_write_size, compactable_after_build, compaction_buffer, host_inputs,
    needs_blas_slab, resolved_build_flags,
};

fn rt_policy(wine: bool, nvidia: bool) -> crate::vendor::HostPolicy {
    use crate::vendor::{HostPolicy, Vendor};
    HostPolicy::defaults(if nvidia { Vendor::Nvidia } else { Vendor::Amd }, 0, "", wine, || None)
}

#[test]
fn only_updatable_structures_on_nvidia_wine_refuse_a_stable_compaction() {
    use super::{SizeSlot, Versions, copy_plan};
    let mut versions = Versions::<u64>::new();
    let source = versions.record(256);
    versions.submit(&source, false).unwrap();
    for (wine, nvidia, updatable, whole) in [
        (true, true, true, true),
        (true, true, false, false),
        (false, true, true, false),
        (true, false, true, false),
        (false, false, true, false),
    ] {
        let host = rt_policy(wine, nvidia);
        let keep_whole = host.keep_whole(updatable);
        let mut reported = 0;
        let slot = SizeSlot::new(3, keep_whole, || reported = 4096);
        assert_eq!(slot.index, 3);
        assert_eq!(slot.query, !whole);
        assert_eq!(reported, if whole { 4096 } else { 0 });
        let plan = copy_plan(&versions, None, 4096, true, keep_whole, |n| {
            assert!(!whole, "a full-size clone must not sample a compacted size");
            Some(*n)
        });
        assert_eq!(plan.compact, if whole { None } else { Some(256) });
        assert_eq!(plan.size, if whole { 4096 } else { 256 });
    }
}

#[test]
fn only_nvidia_wine_orders_position_copies_before_builds() {
    for (wine, nvidia) in [(true, true), (true, false), (false, true), (false, false)] {
        let host = rt_policy(wine, nvidia);
        assert!(!host.order_position_copies(false));
        assert_eq!(host.order_position_copies(true), wine && nvidia);
    }
}

#[test]
fn compaction_requires_the_current_query_even_when_an_older_size_fits() {
    let size = |refit, update: Option<u64>| {
        super::checked_compacted_size(1024, refit, Some(&256), update.as_ref(), |n| *n)
    };
    assert_eq!(size(false, None), Some(256));
    assert_eq!(size(true, None), None); // No query on a stripped refit.
    assert_eq!(size(true, Some(0)), None); // Not yet written.
    assert_eq!(size(true, Some(1025)), None);
    assert_eq!(size(true, Some(768)), Some(768));
    assert_eq!(size(true, Some(1024)), Some(1024));
}

#[test]
fn copies_require_disjoint_resolved_gpu_ranges_in_both_directions() {
    use super::disjoint_copy;
    // Different title names may resolve to the same slab address.
    assert!(!disjoint_copy(0x1000, 0x400, 0x1000, 0x100));
    assert!(!disjoint_copy(0x1000, 0x400, 0x1300, 0x200));
    assert!(!disjoint_copy(0x1000, 0x400, 0x0f00, 0x200));
    assert!(disjoint_copy(0x1000, 0x400, 0x1400, 0x200));
    assert!(disjoint_copy(0x1000, 0x400, 0x0f00, 0x100));
    assert!(!disjoint_copy(u64::MAX - 1, 2, 1, 1));
    assert!(!disjoint_copy(1, 1, u64::MAX - 1, 2));
    assert!(!disjoint_copy(1, 0, 2, 1));
}

#[test]
fn promoted_refit_needs_full_storage_even_without_a_sparse_span() {
    let (compact, full) = (39_168, 62_848);
    let flags = 0x05 | ALLOW_COMPACTION;
    for top in [false, true] {
        let resolve = |source, amd| resolved_build_flags(flags | PERFORM_UPDATE, source, top, 123, amd);
        let matching = Some((top, true, flags, 123));
        let mismatch = Some((top, true, flags & !ALLOW_COMPACTION, 123));
        // A matching update still fits the compacted range. NVIDIA's
        // existing compaction workaround also keeps the refit in place.
        for refit in [resolve(matching, true), resolve(mismatch, false)] {
            assert_eq!(build_write_size(refit, full, Some(compact), compact), Some(compact));
            assert_eq!(build_write_size(refit, full, Some(compact + 1), compact), None);
            assert_eq!(build_write_size(refit, full, None, compact), None);
        }
        // An incompatible or lost source forces a full build. Only a
        // BLAS can move to a slab, and only before placement is fixed.
        for rebuild in [resolve(mismatch, true), resolve(None, true)] {
            let size = build_write_size(rebuild, full, Some(compact), full).unwrap();
            assert_eq!(size, full);
            assert_eq!(needs_blas_slab(top, compact, size), !top);
            assert_eq!(build_write_size(rebuild, full, Some(compact), compact), None);
            assert_eq!(build_write_size(rebuild, full, None, full - 1), None);
        }
    }
}

#[test]
fn amd_refits_keep_matching_compaction_flags_for_both_levels() {
    for top in [false, true] {
        let source = (top, true, 0x05 | ALLOW_COMPACTION, 123);
        let flags = source.2 | PERFORM_UPDATE;
        let resolve = |amd| resolved_build_flags(flags, Some(source), top, 123, amd);
        assert_eq!(resolve(true), flags);
        assert_eq!(resolve(false), flags & !ALLOW_COMPACTION);
        let sized = host_inputs(top, source.2, 0, &[], 0);
        let refit = host_inputs(top, resolve(true), 0, &[], 0);
        assert_eq!(refit.Flags.0 as u32, sized.Flags.0 as u32 | PERFORM_UPDATE);
        // Only the AMD update queries a fresh size. A promoted build
        // can share its allocation in the same batch.
        let post = std::cell::OnceCell::new();
        assert_eq!(compaction_buffer(&post, resolve(false), || panic!()), None);
        assert!(post.get().is_none());
        assert_eq!(compaction_buffer(&post, resolve(true), || Some(42)), Some(&42));
        assert_eq!(compaction_buffer(&post, source.2, || panic!()), Some(&42));
    }
}

#[test]
fn amd_rebuilds_with_the_sized_flags_when_refits_are_incompatible() {
    for top in [false, true] {
        for flags in [0x05, 0x05 | ALLOW_COMPACTION] {
            let request = flags | PERFORM_UPDATE;
            let source = (top, true, flags, 123);
            assert_eq!(resolved_build_flags(request, Some(source), top, 123, true), request);
            for incompatible in [
                None,
                Some((top, true, flags ^ ALLOW_COMPACTION, 123)),
                Some((top, false, flags, 123)),
                Some((!top, true, flags, 123)),
                Some((top, true, flags, 124)),
            ] {
                assert_eq!(resolved_build_flags(request, incompatible, top, 123, true), flags);
            }
            assert_eq!(resolved_build_flags(flags, None, top, 123, true), flags);
        }
    }
}

#[test]
fn unflagged_refits_skip_compaction_storage_and_full_builds_share_it() {
    let post = std::cell::OnceCell::new();
    let flags = ALLOW_COMPACTION | 0x20;
    assert_eq!(compaction_buffer(&post, flags & !ALLOW_COMPACTION, || panic!()), None);
    assert!(post.get().is_none());
    // Incompatible refit promoted to a full build.
    assert_eq!(compaction_buffer(&post, flags & !0x20, || Some(42)), Some(&42));
    assert_eq!(compaction_buffer(&post, 0, || panic!()), None);
    assert_eq!(compaction_buffer(&post, ALLOW_COMPACTION, || panic!()), Some(&42));
}

#[test]
fn compaction_allocation_failure_is_not_retried_per_job() {
    let post = std::cell::OnceCell::<Option<u32>>::new();
    assert_eq!(compaction_buffer(&post, ALLOW_COMPACTION, || None), None);
    assert_eq!(compaction_buffer(&post, ALLOW_COMPACTION, || panic!()), None);
}

#[test]
fn in_place_update_preserves_prior_compactability() {
    // A full build with ALLOW_COMPACTION is compactable.
    assert!(compactable_after_build(ALLOW_COMPACTION, false, false));
    // On NVIDIA an in-place update's D3D12 flags have ALLOW_COMPACTION stripped, but the structure
    // stays as compactable as the full build it stands on (#66: C_COMPACT_UNFLAGGED).
    assert!(compactable_after_build(0, true, true));
    // An update of a structure that was never compactable stays not compactable.
    assert!(!compactable_after_build(0, true, false));
    // On AMD even an already compacted copy retains the original flag.
    assert!(!compactable_after_build(ALLOW_COMPACTION, true, false));
    assert!(compactable_after_build(ALLOW_COMPACTION, true, true));
    // A fresh full build without the flag is not compactable, whatever stood there before.
    assert!(!compactable_after_build(0, false, true));
}
