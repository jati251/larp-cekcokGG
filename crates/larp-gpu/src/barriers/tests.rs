use super::*;

fn transition(mip: u32, slice: u32) -> Texture {
    Texture {
        sync: [SYNC_COMPUTE_SHADING; 2],
        access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
        layout: [20, 21],
        resource: std::ptr::null_mut(),
        sub: [mip, 1, slice, 1, 0, 1],
        flags: 0,
    }
}

fn folded(batches: &[Batch], enabled: bool) -> Vec<Batch> {
    let mut out = Vec::new();
    coalesce_batches(batches, enabled, |batch| out.push(batch.clone()));
    out
}

#[test]
fn clearing_a_pending_batch_reuses_storage_without_replaying_stale_barriers() {
    let mut batch = Batch::new(&[FULL], &[transition(0, 0)]);
    let capacity = (batch.globals.capacity(), batch.textures.capacity());
    batch.clear();
    assert!(batch.is_empty());
    assert_eq!((batch.globals.capacity(), batch.textures.capacity()), capacity);
    assert!(batch.try_merge(&[], &[transition(1, 0)]));
    assert!(batch.globals.is_empty());
    assert_eq!(batch.textures.len(), 1);
    assert_eq!(batch.textures[0].sub, transition(1, 0).sub);
    batch.globals.reserve(MOST_RECORDS as usize + 1);
    batch.textures.reserve(MOST_RECORDS as usize + 1);
    batch.clear();
    assert_eq!((batch.globals.capacity(), batch.textures.capacity()), (0, 0));
}

#[test]
fn transition_runs_join_only_complete_mip_and_slice_rectangles() {
    let input = [transition(1, 2), transition(2, 2), transition(1, 3), transition(2, 3), transition(1, 4)];
    let off = transition_runs(&input, false);
    assert_eq!(off.as_ptr(), input.as_ptr());
    let runs = transition_runs(&input, true);
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].sub, [1, 2, 2, 2, 0, 1]);
    assert_eq!(runs[1].sub, input[4].sub);
    for sub in 0..60 {
        let count = |entries: &[Texture]| entries.iter().filter(|t| subresource_in_range([6, 5, 2], t.sub, sub)).count();
        assert_eq!(count(&runs), count(&input));
    }
    let slices = [transition(2, 3), transition(2, 4), transition(2, 5)];
    assert_eq!(transition_runs(&slices, true)[0].sub, [2, 1, 3, 3, 0, 1]);
}

#[test]
fn transition_runs_never_bridge_gaps_scopes_or_ambiguous_ranges() {
    let first = transition(0, 0);
    let next = transition(1, 0);
    for other in [
        first, transition(2, 0), transition(1, 1),
        Texture { layout: [20, 22], ..next },
        Texture { access: [ACCESS_COMMON; 2], ..next },
        Texture { sync: [SYNC_ALL; 2], ..next },
        Texture { resource: std::ptr::dangling_mut(), ..next },
        Texture { flags: BARRIER_FLAG_DISCARD, ..next },
        Texture { sub: WHOLE, ..next },
        Texture { sub: [1, 0, 0, 0, 0, 0], ..next },
        Texture { sub: [1, 1, 0, 1, 1, 1], ..next },
        Texture { sub: [1, u32::MAX, 0, 1, 0, 1], ..next },
    ] {
        let input = [first, other];
        let unchanged = transition_runs(&input, true);
        assert_eq!(unchanged.as_ptr(), input.as_ptr());
    }
    let split = [first, next].map(|t| Texture { sync: [SYNC_COMPUTE_SHADING, SYNC_SPLIT], ..t });
    assert_eq!(transition_runs(&split, true).len(), 2);
}

#[test]
fn consecutive_batches_split_at_any_overlapping_transition_and_keep_order() {
    let first = transition(0, 0);
    let other = Texture { resource: std::ptr::dangling_mut(), ..first };
    let chained = Texture { layout: [21, 22], ..first };
    let input = [
        Batch::new(&[], &[first]), Batch::default(), Batch::new(&[], &[transition(1, 0), other]),
        Batch::new(&[], &[chained]), Batch::new(&[], &[transition(0, 1)]),
    ];
    assert_eq!(folded(&input, false).len(), 4);
    let out = folded(&input, true);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].textures.len(), 3);
    assert_eq!(out[0].textures[2].resource, other.resource);
    assert_eq!(out[1].textures.len(), 2);
    assert_eq!(out[1].textures[0].layout, chained.layout);
    let range = [2, 3, 1, 2, 0, 1];
    for sub in [WHOLE, [0; 6], [4, 2, 2, 2, 0, 1], [7, 1, 5, 0, 0, 1]] {
        assert!(subresources_overlap(range, sub));
        assert!(subresources_overlap(sub, range));
    }
    for sub in [[5, 1, 1, 2, 0, 1], [2, 3, 3, 1, 0, 1], [2, 3, 1, 2, 1, 1]] {
        assert!(!subresources_overlap(range, sub));
    }
    assert!(!subresources_overlap([0; 6], [1, 0, 0, 0, 0, 0]));
    assert!(subresources_overlap([0; 6], [u32::MAX, 0, 0, 1, 0, 1]));
}

#[test]
fn coalescing_deduplicates_globals_without_subsuming_common() {
    let common = Global { sync: [SYNC_COMPUTE_SHADING; 2], access: [ACCESS_COMMON; 2] };
    let specific = Global { sync: [SYNC_ALL_SHADING; 2], access: [ACCESS_SHADER_RESOURCE; 2] };
    for order in [[common, specific], [specific, common]] {
        let mut pending = Batch::default();
        for g in [order[0], order[1], order[0]] {
            assert!(pending.try_merge(&[g], &[]));
        }
        assert_eq!(pending.globals, order);
    }
    let full = Batch::new(&[FULL], &[]);
    let out = folded(&[full.clone(), full], true);
    assert_eq!(out.len(), 1);
    assert!(out[0].full());
}

#[test]
fn split_discard_and_explicit_ordering_boundaries_survive_coalescing() {
    let a = transition(0, 0);
    let b = transition(1, 0);
    let plain = Batch::new(&[], &[a]);
    let global = Global { sync: [SYNC_COMPUTE_SHADING; 2], access: [ACCESS_UNORDERED_ACCESS; 2] };
    let split = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_SPLIT], ..global };
    for fence in [
        Batch::new(&[FULL], &[]), Batch::new(&[split], &[]),
        Batch::new(&[], &[Texture { sync: split.sync, ..b }]),
        Batch::new(&[], &[Texture { flags: BARRIER_FLAG_DISCARD, ..b }]),
        Batch::new(&[], &[Texture { layout: [LAYOUT_UNDEFINED, 21], ..b }]),
        Batch::new(&[], &[Texture { access: [ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE], ..b }]),
    ] {
        assert_eq!(folded(&[plain.clone(), fence, plain.clone()], true).len(), 3);
    }
    // A UAV write scope can conflict with the transition to a shader read.
    let mut pending = plain;
    assert!(!pending.try_merge(&[global], &[b]));
    assert!(pending.globals.is_empty());
    assert_eq!(pending.textures.len(), 1);
    pending.clear();
    assert!(pending.try_merge(&[global], &[b]));
}

#[test]
fn mixed_groups_keep_native_order_masks_and_transition_run_boundaries() {
    let a = transition(0, 0);
    let b = transition(1, 0);
    let g = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_PIXEL_SHADING], access: [ACCESS_SHADER_RESOURCE; 2] };
    let mut pending = Batch::new(&[], &[a]);
    assert!(!pending.try_merge_with(&[g], &[], false));
    assert!(pending.try_merge_with(&[g], &[], true));
    assert!(pending.try_merge_with(&[g], &[], true));
    assert_eq!(pending.globals, [g]);
    assert_eq!(pending.prefix, 1);
    record_ordered(&pending.globals, &pending.textures, pending.prefix, |groups| {
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].Type, D3D12_BARRIER_TYPE_TEXTURE);
        assert_eq!(groups[1].Type, D3D12_BARRIER_TYPE_GLOBAL);
    });

    pending.clear();
    assert_eq!(pending.prefix, 0);
    assert!(pending.try_merge_with(&[], &[a], true));
    assert!(pending.try_merge_with(&[g], &[b], true));
    assert!(!pending.try_merge_with(&[g], &[], true), "cannot fold across a second transition");
    record_ordered(&pending.globals, &pending.textures, pending.prefix, |groups| {
        assert_eq!(groups.len(), 3);
        assert!(groups.iter().all(|group| group.NumBarriers == 1));
        assert_eq!(groups[1].Type, D3D12_BARRIER_TYPE_GLOBAL);
        // SAFETY: record_ordered borrows these native-layout arrays for the callback.
        assert_eq!(unsafe { *groups[1].Anonymous.pGlobalBarriers.cast::<Global>() }, g);
        for (group, expected) in [(&groups[0], a), (&groups[2], b)] {
            assert_eq!(group.Type, D3D12_BARRIER_TYPE_TEXTURE);
            // SAFETY: each texture group has exactly one live Texture.
            let entry = unsafe { *group.Anonymous.pTextureBarriers.cast::<Texture>() };
            assert_eq!((entry.sync, entry.access, entry.layout, entry.sub),
                (expected.sync, expected.access, expected.layout, expected.sub));
        }
    });
    let read_first = Texture { access: [ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS], layout: [21, 20], ..a };
    let mut reverse = Batch::new(&[g], &[]);
    assert!(reverse.try_merge_with(&[], &[read_first], true));
    record_ordered(&reverse.globals, &reverse.textures, reverse.prefix, |groups| {
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].Type, D3D12_BARRIER_TYPE_GLOBAL);
        assert_eq!(groups[1].Type, D3D12_BARRIER_TYPE_TEXTURE);
    });
    assert!(!reverse.try_merge_with(&[g], &[], true));
    let input = [Batch::new(&[], &[a]), Batch::new(&[g], &[])];
    assert_eq!(folded(&input, true).len(), if mixed_barriers_enabled() { 1 } else { 2 });
    assert_eq!(folded(&input, false).len(), 2);
}

#[test]
fn mixed_groups_reject_raw_war_waw_and_unknown_access_in_texture_first_and_preserve_g_then_t() {
    let read = ACCESS_SHADER_RESOURCE;
    let write = ACCESS_UNORDERED_ACCESS;
    for first in [read, write, ACCESS_COMMON, ACCESS_NO_ACCESS, 0x4000_0000] {
        for second in [read, write, ACCESS_COMMON, ACCESS_NO_ACCESS, 0x4000_0000] {
            let mut t = transition(0, 0);
            let mut g = Global { sync: [SYNC_COMPUTE_SHADING; 2], access: [read; 2] };
            t.access[1] = first;
            g.access[0] = second;
            let mut pending = Batch::new(&[], &[t]);
            let merged = pending.try_merge_with(&[g], &[], true);
            assert_eq!(merged, first == read && second == read, "T->G {first:x} {second:x}");
            if !merged {
                assert_eq!(pending.prefix, 0);
                assert!(pending.globals.is_empty());
                assert!(!pending.textures.is_empty());
            }
        }
    }
    // Baseline G-then-T (e.g. UAV flush followed by RT->SRV transition)
    // must keep coalescing both when mixed=false (A/B parity) and mixed=true.
    for mixed in [false, true] {
        let g = Global { sync: [SYNC_COMPUTE_SHADING; 2], access: [write, read] };
        let mut t = transition(0, 0);
        t.access = [write, read];
        let mut pending = Batch::new(&[g], &[]);
        assert!(pending.try_merge_with(&[], &[t], mixed), "G->T parity mixed={mixed}");
        assert_eq!(pending.prefix, 0);
    }
}

#[test]
fn mixed_groups_respect_splits_discard_full_and_overlapping_layouts() {
    let a = transition(0, 0);
    let g = Global { sync: [SYNC_COMPUTE_SHADING; 2], access: [ACCESS_CONSTANT_BUFFER; 2] };
    for side in 0..2 {
        let mut split = g;
        split.sync[side] = SYNC_SPLIT;
        let mut no_access = g;
        no_access.access[side] = ACCESS_NO_ACCESS;
        for fence in [FULL, split, no_access] {
            assert!(!Batch::new(&[], &[a]).try_merge_with(&[fence], &[], true));
            assert!(!Batch::new(&[fence], &[]).try_merge_with(&[], &[a], true));
        }
        let mut undefined = a;
        undefined.layout[side] = LAYOUT_UNDEFINED;
        let mut inactive = a;
        inactive.access[side] = ACCESS_NO_ACCESS;
        for fence in [undefined, inactive, Texture { sync: split.sync, ..a }, Texture { flags: BARRIER_FLAG_DISCARD, ..a }] {
            assert!(!Batch::new(&[], &[fence]).try_merge_with(&[g], &[], true));
            assert!(!Batch::new(&[g], &[]).try_merge_with(&[], &[fence], true));
        }
    }
    let mut pending = Batch::new(&[], &[a]);
    for sub in [a.sub, WHOLE, [0, 2, 0, 1, 0, 1]] {
        assert!(!pending.try_merge_with(&[g], &[Texture { sub, layout: [21, 20], ..a }], true));
        assert!(pending.globals.is_empty() && pending.prefix == 0);
    }
    assert!(pending.try_merge_with(&[g], &[], true));
    assert!(!pending.try_merge_with(&[], &[a], true));
}

#[test]
fn coalesced_ranges_match_every_finalized_direct_and_compute_statement() {
    for compute in [false, true] {
        let mut read = Read::default();
        for mip in [1, 2] {
            let t = transition(mip, 1);
            let title = TextureRecord {
                sync: [SYNC_PIXEL_SHADING; 2], access: t.access, layout: t.layout, resource: 1,
                sub: t.sub, flags: 0, _pad: 0,
            };
            read.push_texture(0, t.resource, &title, false);
        }
        read.prepare_for_list(compute);
        let input: Vec<_> = read.textures.iter().map(|t| Batch::new(&[], std::slice::from_ref(t))).collect();
        let out = folded(&input, true);
        assert_eq!(out.len(), 1);
        let runs = transition_runs(&out[0].textures, true);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].layout, if compute { [26, 27] } else { [20, 21] });
        assert_eq!(runs[0].sync, if compute { [SYNC_COMPUTE_SHADING; 2] } else { [SYNC_PIXEL_SHADING; 2] });
        assert_eq!(runs[0].sub, [1, 2, 1, 1, 0, 1]);
        for sub in 0..8 {
            let published = read.statements().map(|(_, t, _)| (t.sub, t.layout[1]));
            let emitted = runs.iter().map(|t| (t.sub, t.layout[1]));
            assert_eq!(
                resolve_subresource_layout([4, 2, 1], LAYOUT_COMMON, published, sub),
                resolve_subresource_layout([4, 2, 1], LAYOUT_COMMON, emitted, sub),
            );
        }
    }
}

#[test]
fn only_discard_or_undefined_layout_invalidates_twin_contents_at_a_barrier() {
    let barrier = Texture {
        sync: [SYNC_ALL; 2],
        access: [ACCESS_COMMON; 2],
        layout: [LAYOUT_DEPTH_STENCIL_WRITE, LAYOUT_GENERIC_READ],
        resource: std::ptr::null_mut(),
        sub: WHOLE,
        flags: 0,
    };
    assert!(!barrier.discards_contents());
    assert!(Texture { flags: BARRIER_FLAG_DISCARD, ..barrier }.discards_contents());
    assert!(Texture { layout: [LAYOUT_UNDEFINED, LAYOUT_COMMON], ..barrier }.discards_contents());
    assert!(Texture { layout: [LAYOUT_COMMON, LAYOUT_UNDEFINED], ..barrier }.discards_contents());
}

#[test]
fn twin_scoping_only_accepts_unambiguous_shader_uav_waits() {
    let mut r = TextureRecord {
        sync: [SYNC_COMPUTE_SHADING, SYNC_PIXEL_SHADING],
        access: [ACCESS_UNORDERED_ACCESS; 2],
        layout: [LAYOUT_UNORDERED_ACCESS; 2],
        resource: 1, sub: WHOLE, flags: 0, _pad: 0,
    };
    assert!(pure_twin_wait(&r));
    for side in 0..2 {
        let sync = r.sync[side];
        for other in [SYNC_ALL, SYNC_SPLIT, SYNC_NONE, SYNC_COMPUTE_SHADING | SYNC_COPY] {
            r.sync[side] = other;
            assert!(!pure_twin_wait(&r));
        }
        r.sync[side] = sync;
        r.access[side] = ACCESS_COMMON;
        assert!(!pure_twin_wait(&r));
        r.access[side] = ACCESS_UNORDERED_ACCESS;
        r.layout[side] = LAYOUT_COMMON;
        assert!(!pure_twin_wait(&r));
        r.layout[side] = LAYOUT_UNORDERED_ACCESS;
    }
    r.flags = BARRIER_FLAG_DISCARD;
    assert!(!pure_twin_wait(&r));
}

#[test]
fn twin_barrier_actions_gates_global_and_discard() {
    // Non-UAV transitions on a depth texture never touch its colour twin.
    assert_eq!(twin_barrier_actions(LAYOUT_DEPTH_STENCIL_WRITE, LAYOUT_SHADER_RESOURCE, 0), (false, None));
    assert_eq!(twin_barrier_actions(LAYOUT_SHADER_RESOURCE, LAYOUT_DEPTH_STENCIL_WRITE, 0), (false, None));
    assert_eq!(twin_barrier_actions(LAYOUT_DEPTH_STENCIL_WRITE, LAYOUT_DEPTH_STENCIL_READ, 0), (false, None));

    // Entering UNORDERED_ACCESS: global barrier + twin_in unless discarded or UNDEFINED.
    assert_eq!(twin_barrier_actions(LAYOUT_DEPTH_STENCIL_WRITE, LAYOUT_UNORDERED_ACCESS, 0), (true, Some(true)));
    assert_eq!(
        twin_barrier_actions(LAYOUT_DEPTH_STENCIL_WRITE, LAYOUT_UNORDERED_ACCESS, BARRIER_FLAG_DISCARD),
        (true, None)
    );
    assert_eq!(twin_barrier_actions(LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS, 0), (true, None));

    // Leaving UNORDERED_ACCESS: global barrier + twin_out unless discarded or UNDEFINED.
    assert_eq!(twin_barrier_actions(LAYOUT_UNORDERED_ACCESS, LAYOUT_DEPTH_STENCIL_WRITE, 0), (true, Some(false)));
    assert_eq!(
        twin_barrier_actions(LAYOUT_UNORDERED_ACCESS, LAYOUT_DEPTH_STENCIL_WRITE, BARRIER_FLAG_DISCARD),
        (true, None)
    );
    assert_eq!(twin_barrier_actions(LAYOUT_UNORDERED_ACCESS, LAYOUT_UNDEFINED, 0), (true, None));

    // UAV -> UAV keeps global barrier without redundant copy; queue-specific UAV emits global.
    assert_eq!(twin_barrier_actions(LAYOUT_UNORDERED_ACCESS, LAYOUT_UNORDERED_ACCESS, 0), (true, None));
    assert_eq!(twin_barrier_actions(20, LAYOUT_SHADER_RESOURCE, 0), (true, None));
}

#[test]
fn full_wait_folding_keeps_batches_with_texture_transitions() {
    let texture = Texture {
        sync: [SYNC_ALL, SYNC_ALL],
        access: [ACCESS_COMMON, ACCESS_COMMON],
        layout: [0, 1],
        resource: std::ptr::null_mut(),
        sub: WHOLE,
        flags: 0,
    };
    let batch = Batch::new(&[FULL], &[texture]);
    assert!(!batch.full());
    assert_eq!(batch.textures[0].layout, [0, 1]);
    assert_eq!(batch.textures[0].sub, WHOLE);
    assert!(Batch::new(&[FULL], &[]).full());
}

#[test]
fn expand_sync_covers_draw_and_all_shading_aggregates() {
    // Spec aggregates: DRAW = INDEX_INPUT|VERTEX|PIXEL|DEPTH_STENCIL|RENDER_TARGET,
    // ALL_SHADING = VERTEX|PIXEL|COMPUTE (constituent bits checked individually).
    let draw = expand_sync(SYNC_DRAW);
    for bit in [SYNC_INDEX_INPUT, SYNC_VERTEX_SHADING, SYNC_PIXEL_SHADING, SYNC_DEPTH_STENCIL, SYNC_RENDER_TARGET] {
        assert_ne!(draw & bit, 0, "DRAW must supersede {bit:#x}");
    }
    assert_eq!(draw & SYNC_COMPUTE_SHADING, 0, "DRAW must not claim compute shading");
    let shading = expand_sync(SYNC_ALL_SHADING);
    for bit in [SYNC_VERTEX_SHADING, SYNC_PIXEL_SHADING, SYNC_COMPUTE_SHADING] {
        assert_ne!(shading & bit, 0, "ALL_SHADING must supersede {bit:#x}");
    }
    assert_eq!(shading & SYNC_DEPTH_STENCIL, 0, "ALL_SHADING must not claim depth-stencil");
    // Non-aggregates pass through, and SPLIT is preserved.
    assert_eq!(expand_sync(SYNC_COPY), SYNC_COPY);
    assert_ne!(expand_sync(SYNC_SPLIT | SYNC_COMPUTE_SHADING) & SYNC_SPLIT, 0);
}

#[test]
fn sync_and_access_covers_are_conservative() {
    assert!(sync_covers(SYNC_ALL, SYNC_COPY));
    assert!(sync_covers(SYNC_DRAW, SYNC_VERTEX_SHADING));
    assert!(sync_covers(SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING));
    assert!(sync_covers(SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING));
    assert!(!sync_covers(SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING));
    assert!(!sync_covers(SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING, SYNC_ALL_SHADING));
    // COMMON is a wildcard for specific accesses, never for NO_ACCESS.
    assert!(access_covers(ACCESS_COMMON, ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE));
    assert!(access_covers(ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE));
    assert!(!access_covers(ACCESS_COMMON, ACCESS_NO_ACCESS));
    assert!(!access_covers(ACCESS_UNORDERED_ACCESS, ACCESS_NO_ACCESS));
    assert!(access_covers(ACCESS_NO_ACCESS, ACCESS_NO_ACCESS));
    assert!(!access_covers(ACCESS_NO_ACCESS, ACCESS_UNORDERED_ACCESS));
    assert!(!access_covers(ACCESS_SHADER_RESOURCE, ACCESS_COMMON));
    assert!(access_covers(ACCESS_COMMON, ACCESS_COMMON));
    // NO_ACCESS never merges; COMMON absorbs a specific access.
    assert_eq!(merge_access(ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE), None);
    assert_eq!(merge_access(ACCESS_SHADER_RESOURCE, ACCESS_NO_ACCESS), None);
    assert_eq!(merge_access(ACCESS_COMMON, ACCESS_SHADER_RESOURCE), Some(ACCESS_COMMON));
    assert_eq!(
        merge_access(ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE),
        Some(ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE)
    );
}

#[test]
fn dedup_globals_merges_same_sync_and_prunes_subsumed_safely() {
    // Ported from OceanDrive 58d4718b8b.
    let g1 = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let g2 = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_SHADER_RESOURCE, ACCESS_COPY_SOURCE] };
    let g3 = Global { sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let no_acc = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE] };
    let incompatible = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_DEPTH_STENCIL_WRITE, ACCESS_DEPTH_STENCIL_WRITE] };

    // Same-sync compatible accesses merge into one barrier.
    let mut mergeable = vec![g1, g2];
    dedup_globals_with(&mut mergeable, true);
    assert_eq!(
        mergeable,
        vec![Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
            access: [ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE | ACCESS_COPY_SOURCE],
        }]
    );

    // `ACCESS_NO_ACCESS` and layout-incompatible pairs are preserved separately:
    // the merged candidate would fail `global_takes()`, and nothing covers either.
    let mut preserve = vec![g1, no_acc, incompatible];
    dedup_globals_with(&mut preserve, true);
    assert_eq!(preserve, vec![g1, no_acc, incompatible]);

    // Broader aggregate sync + same access subsumes the narrower entry.
    let mut subsumed = vec![g1, g3];
    dedup_globals_with(&mut subsumed, true);
    assert_eq!(subsumed, vec![g3]);
}

#[test]
fn dedup_globals_subsumes_via_aggregates_and_common() {
    // DRAW covers a vertex/pixel entry on both slots (different syncs: no merge).
    let narrow = Global { sync: [SYNC_VERTEX_SHADING, SYNC_PIXEL_SHADING], access: [ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE] };
    let draw = Global { sync: [SYNC_DRAW, SYNC_DRAW], access: [ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE] };
    let mut via_draw = vec![narrow, draw];
    dedup_globals_with(&mut via_draw, true);
    assert_eq!(via_draw, vec![draw]);

    // ACCESS_COMMON on the covering entry subsumes a specific access.
    let specific = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let common = Global { sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING], access: [ACCESS_COMMON, ACCESS_COMMON] };
    let mut via_common = vec![specific, common];
    dedup_globals_with(&mut via_common, true);
    assert_eq!(via_common, vec![common]);

    // The wider sync alone cannot cover COMMON with a specific access.
    let shading = Global { sync: [SYNC_ALL_SHADING; 2], access: [ACCESS_SHADER_RESOURCE; 2] };
    let compute = Global { sync: [SYNC_COMPUTE_SHADING; 2], access: [ACCESS_COMMON; 2] };
    for order in [[shading, compute], [compute, shading]] {
        let mut kept = order.to_vec();
        dedup_globals_with(&mut kept, true);
        assert_eq!(kept, order);
    }

    // Coverage must hold on BOTH sync and BOTH access slots: a broader
    // SyncBefore alone does not drop the narrower entry.
    let half = Global { sync: [SYNC_ALL_SHADING, SYNC_COPY], access: [ACCESS_COMMON, ACCESS_COMMON] };
    let mut not_covered = vec![specific, half];
    dedup_globals_with(&mut not_covered, true);
    assert_eq!(not_covered, vec![specific, half]);
}

#[test]
fn dedup_globals_preserves_no_access_and_split_entries() {
    // A COMMON-access entry must not subsume a NO_ACCESS entry.
    let no_acc = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE] };
    let common = Global { sync: [SYNC_ALL, SYNC_ALL], access: [ACCESS_COMMON, ACCESS_SHADER_RESOURCE] };
    let mut keep_no_access = vec![no_acc, common];
    dedup_globals_with(&mut keep_no_access, true);
    assert_eq!(keep_no_access, vec![no_acc, common]);

    // Split halves are never merged (identical sync, unionable accesses)
    // and never dropped, even beside a broader non-split entry; a split
    // entry is also never a coverer for a narrower non-split entry.
    let split_a = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_SPLIT], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let split_b = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_SPLIT], access: [ACCESS_SHADER_RESOURCE, ACCESS_COPY_SOURCE] };
    let broad = Global { sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let narrow = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let mut splits = vec![split_a, split_b];
    dedup_globals_with(&mut splits, true);
    assert_eq!(splits, vec![split_a, split_b]);
    let mut split_beside_broad = vec![split_a, broad];
    dedup_globals_with(&mut split_beside_broad, true);
    assert_eq!(split_beside_broad, vec![split_a, broad]);
    let mut split_not_coverer = vec![narrow, split_a];
    dedup_globals_with(&mut split_not_coverer, true);
    assert_eq!(split_not_coverer, vec![narrow, split_a]);
    // FULL collapses non-split entries but keeps split halves.
    let mut full_with_split = vec![narrow, FULL, split_a];
    dedup_globals_with(&mut full_with_split, true);
    assert_eq!(full_with_split, vec![FULL, split_a]);
}

#[test]
fn barrier_merge_kill_switch_disables_merge_and_subsumption() {
    assert!(barrier_merge_setting(None));
    assert!(barrier_merge_setting(Some("1")));
    assert!(barrier_merge_setting(Some("")));
    assert!(!barrier_merge_setting(Some("0")));
    assert!(!barrier_merge_setting(Some(" 0 ")));

    let g1 = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let g2 = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_SHADER_RESOURCE, ACCESS_COPY_SOURCE] };
    // Off: the mergeable pair survives untouched (exact dedup only).
    let mut off = vec![g1, g2, g1];
    dedup_globals_with(&mut off, false);
    assert_eq!(off, vec![g1, g2]);
    // Off: FULL still collapses non-split entries but keeps split halves.
    let split = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_SPLIT], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let mut off_full = vec![g1, FULL, g2, split];
    dedup_globals_with(&mut off_full, false);
    assert_eq!(off_full, vec![FULL, split]);
}

#[test]
fn dedup_globals_removes_duplicates_and_collapses_under_full() {
    let a = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
    let b = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT], access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT] };

    let mut kept = vec![a, a, b, a, b];
    dedup_globals(&mut kept);
    assert_eq!(kept, vec![a, b]);

    let mut with_full = vec![a, FULL, b];
    dedup_globals(&mut with_full);
    assert_eq!(with_full, vec![FULL]);

    let mut single = vec![a];
    dedup_globals(&mut single);
    assert_eq!(single, vec![a]);
}

#[test]
fn sync_none_is_kept_only_with_no_access() {
    let cases = [
        (LAYOUT_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE, false),
        (LAYOUT_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS, true),
        (LAYOUT_COPY_DEST, ACCESS_COPY_DEST, false),
        (LAYOUT_RENDER_TARGET, ACCESS_COMMON, false),
    ];
    for (layout, access, depth_unordered) in cases {
        let (_, actual_access, sync) = side(layout, access, SYNC_NONE, depth_unordered);
        assert_ne!(actual_access, ACCESS_NO_ACCESS);
        assert_eq!(sync, SYNC_ALL);
    }
    assert_eq!(
        side(LAYOUT_SHADER_RESOURCE, ACCESS_NO_ACCESS, SYNC_NONE, false),
        (LAYOUT_GENERIC_READ, ACCESS_NO_ACCESS, SYNC_NONE)
    );
    assert_eq!(side(LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_NONE, false), (LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_NONE));
}

#[test]
fn sync_all_is_never_combined_with_other_scopes() {
    let (_, _, sync) = side(LAYOUT_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE, SYNC_ALL | SYNC_COPY, false);
    assert_eq!(sync, SYNC_ALL);
}
