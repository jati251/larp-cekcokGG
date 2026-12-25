use super::*;

#[test]
fn copy_source_holds_only_compatible_layouts() {
    for layout in [LAYOUT_COMMON, LAYOUT_GENERIC_READ, LAYOUT_COPY_SOURCE, LAYOUT_DIRECT_GENERIC_READ] {
        assert!(holds(layout, ACCESS_COPY_SOURCE), "layout {layout} should allow COPY_SOURCE");
    }
    for layout in [
        LAYOUT_RENDER_TARGET,
        LAYOUT_UNORDERED_ACCESS,
        LAYOUT_COPY_DEST,
        LAYOUT_SHADER_RESOURCE,
        LAYOUT_UNDEFINED,
    ] {
        assert!(!holds(layout, ACCESS_COPY_SOURCE), "layout {layout} must be bracketed before COPY_SOURCE");
    }
}

#[test]
fn multi_subresource_nonzero_mip_and_slice_layouts_require_copy_source_bracket() {
    // 4 mips x 3 array slices x 1 plane (12 subresources total)
    let shape = [4, 3, 1];
    let mip2_slice0 = 2; // mip 2, slice 0
    let mip1_slice2 = 1 + 2 * 4; // mip 1, slice 2 => flattened index 9

    let entries = [
        // Whole texture starts in shader resource
        (WHOLE, LAYOUT_SHADER_RESOURCE),
        // Transition mip 2, slice 0 (single-subresource index) to render target
        ([mip2_slice0, 0, 0, 0, 0, 0], LAYOUT_RENDER_TARGET),
        // Transition mips 1..3 of slices 1..3 (range) to UAV
        ([1, 2, 1, 2, 0, 1], LAYOUT_UNORDERED_ACCESS),
        // Unrelated transition on slice 0 mip 0 must not overwrite mip 2 or slice 2
        ([0, 0, 0, 0, 0, 0], LAYOUT_COPY_SOURCE),
    ];

    let rt_layout = resolve_subresource_layout(shape, LAYOUT_COMMON, entries, mip2_slice0).unwrap();
    assert_eq!(rt_layout, LAYOUT_RENDER_TARGET);
    assert!(!holds(rt_layout, ACCESS_COPY_SOURCE));

    let uav_layout = resolve_subresource_layout(shape, LAYOUT_COMMON, entries, mip1_slice2).unwrap();
    assert_eq!(uav_layout, LAYOUT_UNORDERED_ACCESS);
    assert!(!holds(uav_layout, ACCESS_COPY_SOURCE));

    // Mip 0, slice 0 was moved to COPY_SOURCE and needs no layout bracket
    let copy_layout = resolve_subresource_layout(shape, LAYOUT_COMMON, entries, 0).unwrap();
    assert_eq!(copy_layout, LAYOUT_COPY_SOURCE);
    assert!(holds(copy_layout, ACCESS_COPY_SOURCE));

    // Out-of-bounds subresource returns None
    assert_eq!(resolve_subresource_layout(shape, LAYOUT_COMMON, entries, 12), None);
}

#[test]
fn compute_barrier_sanitization_avoids_invalid_combinations() {
    // Global barrier with graphics-only access (RENDER_TARGET=0x8) must not turn
    // into ACCESS_COMMON paired with COMPUTE_SHADING.
    let g = sanitize_compute_global(&Global {
        sync: [0x40, SYNC_COMPUTE_SHADING],
        access: [0x8, ACCESS_SHADER_RESOURCE],
    });
    assert_eq!(g.sync, [SYNC_NONE, SYNC_COMPUTE_SHADING]);
    assert_eq!(g.access, [ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE]);

    // Texture barrier with graphics-only access (DEPTH_STENCIL_READ=0x40) on a
    // non-COMMON layout (GENERIC_READ) must not emit ACCESS_COMMON(0).
    let t = sanitize_compute_texture(&Texture {
        sync: [SYNC_DEPTH_STENCIL, SYNC_COMPUTE_SHADING],
        access: [0x40, ACCESS_UNORDERED_ACCESS],
        layout: [LAYOUT_GENERIC_READ, LAYOUT_UNORDERED_ACCESS],
        resource: std::ptr::null_mut(),
        sub: WHOLE,
        flags: 0,
    });
    assert_eq!(t.sync, [SYNC_NONE, SYNC_COMPUTE_SHADING]);
    assert_eq!(t.access, [ACCESS_NO_ACCESS, ACCESS_UNORDERED_ACCESS]);
    assert_eq!(t.layout, [LAYOUT_GENERIC_READ, LAYOUT_UNORDERED_ACCESS]);

    // LAYOUT_UNDEFINED forces SYNC_NONE + ACCESS_NO_ACCESS.
    let u = sanitize_compute_texture(&Texture {
        sync: [SYNC_ALL, SYNC_COMPUTE_SHADING],
        access: [ACCESS_COMMON, ACCESS_UNORDERED_ACCESS],
        layout: [LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS],
        resource: std::ptr::null_mut(),
        sub: WHOLE,
        flags: 0,
    });
    assert_eq!(u.sync, [SYNC_NONE, SYNC_COMPUTE_SHADING]);
    assert_eq!(u.access, [ACCESS_NO_ACCESS, ACCESS_UNORDERED_ACCESS]);

    // DIRECT_QUEUE_GENERIC_READ (19) maps to COMPUTE_QUEUE_GENERIC_READ (25) and
    // strips graphics-only access bits while keeping SHADER_RESOURCE.
    let d = sanitize_compute_texture(&Texture {
        sync: [0x10, SYNC_COPY],
        access: [0x40 | ACCESS_SHADER_RESOURCE, ACCESS_COPY_DEST],
        layout: [LAYOUT_DIRECT_GENERIC_READ, LAYOUT_COPY_DEST],
        resource: std::ptr::null_mut(),
        sub: WHOLE,
        flags: 0,
    });
    assert_eq!(d.sync, [SYNC_COMPUTE_SHADING, SYNC_COPY]);
    assert_eq!(d.access, [ACCESS_SHADER_RESOURCE, ACCESS_COPY_DEST]);
    assert_eq!(d.layout, [25, LAYOUT_COPY_DEST]);
}

#[test]
fn compute_layouts_and_access_masks_match_the_sdk() {
    use windows::Win32::Graphics::Direct3D12::*;
    let read = ACCESS_SHADER_RESOURCE | ACCESS_COPY_SOURCE;
    let common = read | ACCESS_COPY_DEST;
    let pairs = [
        (D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COMMON, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COMMON, common | ACCESS_UNORDERED_ACCESS),
        (D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_GENERIC_READ, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_GENERIC_READ, read),
        (D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_UNORDERED_ACCESS, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS),
        (D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_SHADER_RESOURCE, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE),
        (D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COPY_SOURCE, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_SOURCE, ACCESS_COPY_SOURCE),
        (D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COPY_DEST, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_DEST, ACCESS_COPY_DEST),
    ];
    for (direct, compute, mask) in pairs {
        let expected = compute.0 as u32;
        for layout in [direct.0 as u32, expected] {
            assert_eq!(compute_texture_side(SYNC_ALL, ACCESS_IMAGE, layout), (SYNC_ALL, mask, expected));
            assert_eq!(written_layout(layout), matches!(expected, 26 | 29));
            for access in [ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, ACCESS_COPY_SOURCE, ACCESS_COPY_DEST] {
                assert_eq!(holds(layout, access), mask & access != 0);
            }
        }
    }
    for layout in [LAYOUT_COMMON, D3D12_BARRIER_LAYOUT_VIDEO_ENCODE_READ.0 as u32, D3D12_BARRIER_LAYOUT_VIDEO_ENCODE_WRITE.0 as u32] {
        assert_eq!(compute_texture_side(SYNC_ALL, ACCESS_IMAGE, layout), (SYNC_ALL, common, LAYOUT_COMMON));
    }
    assert!(!holds(LAYOUT_COMMON, ACCESS_UNORDERED_ACCESS));
    assert_eq!(compute_texture_side(SYNC_COMPUTE_SHADING, ACCESS_COMMON, 19), (SYNC_COMPUTE_SHADING | SYNC_COPY, read, 25));
    assert_eq!(compute_global_side(SYNC_ALL, 0x30_c000), (SYNC_ALL, 0xc000));
    assert_eq!(compute_sync(D3D12_BARRIER_SYNC_CLEAR_UNORDERED_ACCESS_VIEW.0 as u32), 0x8000);
}

#[test]
fn direct_compute_direct_tracks_emitted_mips_and_folded_batches() {
    // Each side is (sync, access, layout). Queue-specific layouts stay
    // local to their queue. Both handoffs use a shared layout.
    type Side = (u32, u32, u32);
    let mut layouts = [LAYOUT_RENDER_TARGET; 3];
    let mut submit = |compute: bool, sub: [u32; 6], input: [Side; 2], expected: [Side; 2], written: bool| {
        let record = TextureRecord {
            sync: input.map(|s| s.0),
            access: input.map(|s| s.1),
            layout: input.map(|s| s.2),
            resource: 1,
            sub,
            flags: 0,
            _pad: 0,
        };
        let mut read = Read::default();
        read.push_texture(0, std::ptr::null_mut(), &record, false);
        read.prepare_for_list(compute);
        let folded = Batch::new(&read.kept, &read.textures);
        assert!(!folded.full());
        let (at, stated, write) = read.statements().next().unwrap();
        assert_eq!((at, write), (0, written));
        for texture in [stated, &folded.textures[0]] {
            assert_eq!(texture.sync, expected.map(|s| s.0));
            assert_eq!(texture.access, expected.map(|s| s.1));
            assert_eq!(texture.layout, expected.map(|s| s.2));
            assert_eq!(texture.sub, sub);
        }
        let shape = [3, 1, 1];
        for (mip, layout) in layouts.iter_mut().enumerate() {
            if subresource_in_range(shape, sub, mip as u32) {
                assert_eq!(*layout, stated.layout[0], "mip {mip} before transition");
            }
            let entries = [(stated.sub, stated.layout[1])];
            *layout = resolve_subresource_layout(shape, *layout, entries, mip as u32).unwrap();
        }
        layouts
    };
    let target = (SYNC_RENDER_TARGET, 0x8, LAYOUT_RENDER_TARGET);
    let common = (SYNC_ALL, ACCESS_COMMON, LAYOUT_COMMON);
    let first_two = [0, 2, 0, 1, 0, 1];
    let mip0 = [0; 6];
    let mip1 = [1, 0, 0, 0, 0, 0];
    let uav = (SYNC_PIXEL_SHADING, ACCESS_UNORDERED_ACCESS, 20);
    let srv = (SYNC_PIXEL_SHADING, ACCESS_SHADER_RESOURCE, 21);
    let src = (SYNC_COPY, ACCESS_COPY_SOURCE, 22);
    let dst = (SYNC_COPY, ACCESS_COPY_DEST, 23);
    let cuav = (SYNC_COMPUTE_SHADING, ACCESS_UNORDERED_ACCESS, 26);
    let csrv = (SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE, 27);
    let csrc = (SYNC_COPY, ACCESS_COPY_SOURCE, 28);
    let cdst = (SYNC_COPY, ACCESS_COPY_DEST, 29);
    assert_eq!(submit(false, WHOLE, [target, common], [target, common], false), [0; 3]);
    assert_eq!(submit(true, first_two, [common, uav], [common, cuav], true), [26, 26, 0]);
    assert_eq!(submit(true, mip0, [uav, srv], [cuav, csrv], false), [27, 26, 0]);
    assert_eq!(submit(true, mip0, [srv, src], [csrv, csrc], false), [28, 26, 0]);
    assert_eq!(submit(true, mip1, [uav, dst], [cuav, cdst], true), [28, 29, 0]);
    assert_eq!(submit(true, mip0, [src, common], [csrc, common], false), [0, 29, 0]);
    assert_eq!(submit(true, mip1, [dst, common], [cdst, common], false), [0; 3]);
    assert_eq!(submit(false, WHOLE, [common, uav], [common, uav], true), [20; 3]);
    assert_eq!(submit(false, WHOLE, [uav, srv], [uav, srv], false), [21; 3]);
}

#[test]
fn scoped_copy_waits_cover_both_buffers_and_leave_self_copies_global() {
    let src = std::ptr::without_provenance_mut(1);
    let dst = std::ptr::without_provenance_mut(2);
    let (before, n) = copy_scope(Wait::CopyBefore, src, Some(dst)).unwrap();
    let (after, m) = copy_scope(Wait::CopyAfter, src, Some(dst)).unwrap();
    assert_eq!((n, m), (2, 2));
    for (i, (resource, access)) in [(src, ACCESS_COPY_SOURCE), (dst, ACCESS_COPY_DEST)].into_iter().enumerate() {
        let (a, b) = (before[i], after[i]);
        assert_eq!((a.resource, b.resource), (resource, resource));
        assert_eq!((a.offset, a.size, b.offset, b.size), (0, u64::MAX, 0, u64::MAX));
        assert_eq!(a.sync, [SYNC_ALL, SYNC_COPY]);
        assert_eq!(b.sync, [SYNC_COPY, SYNC_ALL]);
        assert_eq!(a.access, [ACCESS_COMMON, access]);
        assert_eq!(b.access, [access, ACCESS_COMMON]);
        assert_eq!(compute_global_side(SYNC_COPY, access), (SYNC_COPY, access));
    }
    let (read, n) = copy_scope(Wait::CopyBefore, src, None).unwrap();
    assert_eq!((n, read[0].resource, read[0].access), (1, src, [ACCESS_COMMON, ACCESS_COPY_SOURCE]));
    for wait in [Wait::CopyBefore, Wait::CopyBetween, Wait::CopyAfter] {
        assert!(copy_scope(wait, src, Some(src)).is_none());
    }
}

#[test]
fn prepended_common_upload_cannot_leave_all_before_a_narrow_title_barrier() {
    let resource = std::ptr::without_provenance_mut(1);
    let untouched = [1, 0, 0, 0, 0, 0];
    for layout in [LAYOUT_COMMON, 18] {
        for sub in [WHOLE, untouched] {
            // The helper and the title list share one ExecuteCommandLists.
            // Only mip 0 was copied, but layouts() can also name mip 1.
            let back = bracket_range(resource, sub, layout, ACCESS_COPY_DEST).map(|[_, from]| from);
            assert!(can_prepend_upload(back.as_slice(), true));
            let mut title = Read::default();
            let record = TextureRecord {
                sync: [SYNC_PIXEL_SHADING, SYNC_RENDER_TARGET],
                access: [ACCESS_SHADER_RESOURCE, ACCESS_RENDER_TARGET],
                layout: [layout, LAYOUT_RENDER_TARGET],
                resource: 1,
                sub: untouched,
                flags: 0,
                _pad: 0,
            };
            title.push_texture(0, resource, &record, false);
            title.prepare_for_list(false);
            // The global copy wait must leave the title's narrow barrier
            // as the first texture barrier on this mip in the batch.
            let mut sequence = back.iter().chain(&title.textures)
                .filter(|t| t.resource == resource && subresources_overlap(t.sub, untouched));
            let first = sequence.next().unwrap();
            assert_eq!(first.sync[0], SYNC_PIXEL_SHADING);
            assert!(!sync_covers(first.sync[0], SYNC_ALL));
            assert!(sequence.next().is_none());
        }
    }
}

#[test]
fn scoped_upload_with_a_required_layout_return_stays_out_of_the_title_batch() {
    let resource = std::ptr::without_provenance_mut(1);
    for layout in [LAYOUT_COMMON, 18, 24, LAYOUT_COPY_DEST, 23, 29] {
        assert!(bracket_range(resource, WHOLE, layout, ACCESS_COPY_DEST).is_none());
    }
    let mip = [1, 0, 0, 0, 0, 0];
    let [to, back] = bracket_range(resource, mip, LAYOUT_GENERIC_READ, ACCESS_COPY_DEST).unwrap();
    assert_eq!(to.layout, [LAYOUT_GENERIC_READ, LAYOUT_COPY_DEST]);
    assert_eq!(back.layout, [LAYOUT_COPY_DEST, LAYOUT_GENERIC_READ]);
    assert_eq!(back.sub, mip);
    let (_, _, before) = side(LAYOUT_GENERIC_READ, ACCESS_SHADER_RESOURCE, SYNC_PIXEL_SHADING, false);
    assert!(!sync_covers(before, back.sync[1]));
    assert!(!can_prepend_upload(&[back], true));
    assert!(can_prepend_upload(&[back], false));
}

#[test]
fn resting_scopes_preserve_common_undefined_and_queue_specific_layouts() {
    for scoped in [true, false] {
        assert_eq!(resting_scope(LAYOUT_UNDEFINED, scoped), (SYNC_NONE, ACCESS_NO_ACCESS));
        for layout in [LAYOUT_COMMON, LAYOUT_GENERIC_READ, 18, 19, 24, 25, 31] {
            assert_eq!(resting_scope(layout, scoped), (SYNC_ALL, ACCESS_COMMON));
        }
    }
    for (layout, sync, access) in [
        (LAYOUT_RENDER_TARGET, SYNC_RENDER_TARGET, ACCESS_RENDER_TARGET),
        (LAYOUT_DEPTH_STENCIL_WRITE, SYNC_DEPTH_STENCIL, ACCESS_DEPTH_STENCIL_WRITE | ACCESS_DEPTH_STENCIL_READ),
        (LAYOUT_DEPTH_STENCIL_READ, SYNC_DEPTH_STENCIL, ACCESS_DEPTH_STENCIL_READ),
        (LAYOUT_RESOLVE_SOURCE, SYNC_RESOLVE, ACCESS_RESOLVE_SOURCE),
        (LAYOUT_RESOLVE_DEST, SYNC_RESOLVE, ACCESS_RESOLVE_DEST),
        (LAYOUT_SHADER_RESOURCE, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE),
        (LAYOUT_UNORDERED_ACCESS, SYNC_ALL_SHADING | SYNC_CLEAR_UAV, ACCESS_UNORDERED_ACCESS),
        (LAYOUT_COPY_DEST, SYNC_COPY, ACCESS_COPY_DEST),
        (LAYOUT_COPY_SOURCE, SYNC_COPY, ACCESS_COPY_SOURCE),
    ] {
        assert_eq!(resting_scope(layout, false), (SYNC_ALL, ACCESS_COMMON));
        assert_eq!(resting_scope(layout, true), (sync, access));
    }
    for layout in 20..=23 {
        let (sync, access) = resting_scope(layout, true);
        assert_eq!(access, texture_access_mask(layout));
        assert_eq!(compute_texture_side(sync, access, layout), (sync, access, layout + 6));
        assert_eq!(resting_scope(layout + 6, true), (sync, access));
    }
}

#[test]
fn mutual_coverage_globals_keep_earliest_in_both_orders() {
    let a = Global { sync: [0x1000; 2], access: [ACCESS_UNORDERED_ACCESS; 2] };
    let b = Global { sync: [0x1080; 2], access: [ACCESS_UNORDERED_ACCESS; 2] };
    let mut ab = vec![a, b];
    dedup_globals_with(&mut ab, true);
    assert_eq!(ab, vec![a]);
    let mut ba = vec![b, a];
    dedup_globals_with(&mut ba, true);
    assert_eq!(ba, vec![b]);
}

#[test]
fn card_copy_never_drains_all_stages_or_flushes_common_access() {
    use windows::Win32::Graphics::Direct3D12::{D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_SYNC_ALL};
    let src = 0x1000usize as *mut core::ffi::c_void;
    let dst = 0x2000usize as *mut core::ffi::c_void;
    for compute in [false, true] {
        for source in [None, Some(src)] {
            for (buffers, count) in [
                card_copy_barriers_before(compute, source, dst, false),
                card_copy_barriers_before(compute, source, dst, true),
                card_copy_barriers_after(compute, source, dst),
            ] {
                for barrier in &buffers[..count] {
                    for side in 0..2 {
                        assert_eq!(barrier.sync[side] & D3D12_BARRIER_SYNC_ALL.0 as u32, 0);
                        // COMMON is zero, not a flag that can be masked off.
                        assert_ne!(barrier.access[side], D3D12_BARRIER_ACCESS_COMMON.0 as u32);
                    }
                }
            }
        }
    }
}

#[test]
fn host_card_copies_bracket_every_copy_with_scoped_barriers() {
    let host = include_str!("../host.rs");
    for name in ["card_constants_at", "card_srv_padded"] {
        let (_, tail) = host.split_once(&format!("fn {name}(")).unwrap();
        let (body, _) = tail.split_once("\n    }").unwrap();
        let (before, rest) = body.split_once("crate::barriers::card_copy_before(").unwrap();
        let (copies, after) = rest.split_once("crate::barriers::card_copy_after(").unwrap();
        assert!(copies.contains("CopyBufferRegion("), "{name}");
        assert!(!before.contains("CopyBufferRegion(") && !after.contains("CopyBufferRegion("), "{name}");
        for legacy in ["ResourceBarrier(", "uav_barrier_for", "order_uav_inputs", "SYNC_ALL"] {
            assert!(!body.contains(legacy), "{name} uses {legacy}");
        }
    }
}

#[test]
fn card_copy_barriers_synchronize_source_and_slab_for_direct_and_compute_lists() {
    use windows::Win32::Graphics::Direct3D12::*;
    let src = 0x1000usize as *mut core::ffi::c_void;
    let dst = 0x2000usize as *mut core::ffi::c_void;
    let readable = (D3D12_BARRIER_ACCESS_CONSTANT_BUFFER | D3D12_BARRIER_ACCESS_SHADER_RESOURCE).0 as u32;
    // Anchor the 4-byte UAV counter and DATA_STATIC_WHILE_SET_AT_EXECUTE
    // descriptor scopes to the SDK independently of the local bit constants.
    let writer_access = (D3D12_BARRIER_ACCESS_UNORDERED_ACCESS | D3D12_BARRIER_ACCESS_COPY_DEST).0 as u32;
    let shading = D3D12_BARRIER_SYNC_ALL_SHADING.0 as u32;
    let dispatch = D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 as u32;
    assert_eq!(SYNC_COPY, D3D12_BARRIER_SYNC_COPY.0 as u32);
    assert_eq!(ACCESS_COPY_SOURCE, D3D12_BARRIER_ACCESS_COPY_SOURCE.0 as u32);

    for (compute, expected_shader_sync, expected_dst_read_sync) in [
        (false, shading, D3D12_BARRIER_SYNC_DRAW.0 as u32 | shading),
        (true, dispatch, dispatch),
    ] {
        let expected_writer_sync = expected_shader_sync | D3D12_BARRIER_SYNC_CLEAR_UNORDERED_ACCESS_VIEW.0 as u32 | SYNC_COPY;

        // Fresh slab + GPU shadow source: scoped buffer-writer -> COPY/COPY_SOURCE (no SYNC_ALL).
        let (before, n) = card_copy_barriers_before(compute, Some(src), dst, false);
        assert_eq!(n, 1);
        assert_eq!(before[0].resource, src);
        assert_eq!(before[0].sync, [expected_writer_sync, SYNC_COPY]);
        assert_eq!(before[0].access, [writer_access, ACCESS_COPY_SOURCE]);

        // Already-readable slab + GPU shadow source: both dst and src synchronized without SYNC_ALL.
        let (before, n) = card_copy_barriers_before(compute, Some(src), dst, true);
        assert_eq!(n, 2);
        assert_eq!(before[0].resource, dst);
        assert_eq!(before[0].sync, [expected_dst_read_sync, SYNC_COPY]);
        assert_eq!(before[0].access, [readable, ACCESS_COPY_DEST]);
        assert_eq!(before[1].resource, src);
        assert_eq!(before[1].sync, [expected_writer_sync, SYNC_COPY]);
        assert_eq!(before[1].access, [writer_access, ACCESS_COPY_SOURCE]);

        // Zero-pad-only fill (no shadow source): nothing before on fresh slab, only dst on reused slab.
        assert_eq!(card_copy_barriers_before(compute, None, dst, false).1, 0);
        let (before, n) = card_copy_barriers_before(compute, None, dst, true);
        assert_eq!(n, 1);
        assert_eq!(before[0].resource, dst);
        assert_eq!(before[0].sync, [expected_dst_read_sync, SYNC_COPY]);
        assert_eq!(before[0].access, [readable, ACCESS_COPY_DEST]);

        // After copy with shadow source: dst becomes readable and src gets WAR barrier for GPU buffer writers only.
        let (after, n) = card_copy_barriers_after(compute, Some(src), dst);
        assert_eq!(n, 2);
        assert_eq!(after[0].resource, dst);
        assert_eq!(after[0].sync, [SYNC_COPY, expected_dst_read_sync]);
        assert_eq!(after[0].access, [ACCESS_COPY_DEST, readable]);
        assert_eq!(after[1].resource, src);
        assert_eq!(after[1].sync, [SYNC_COPY, expected_writer_sync]);
        assert_eq!(after[1].access, [ACCESS_COPY_SOURCE, writer_access]);

        // After zero-pad-only copy: only dst transitions to shader readable.
        let (after, n) = card_copy_barriers_after(compute, None, dst);
        assert_eq!(n, 1);
        assert_eq!(after[0].resource, dst);
        assert_eq!(after[0].sync, [SYNC_COPY, expected_dst_read_sync]);
        assert_eq!(after[0].access, [ACCESS_COPY_DEST, readable]);
    }
}
