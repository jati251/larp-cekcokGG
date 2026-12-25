use super::*;

#[test]
fn raw_srv_writes_visible_directly_or_publishes_from_shadow() {
    use std::cell::Cell;
    let visible = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 0 };
    let shadow = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 1 };
    let slots = [Cell::new(0), Cell::new(0)];
    write_raw_srv(visible, None, |at| slots[at.ptr].set(1), |_, _| panic!("unexpected copy"));
    assert_eq!((slots[0].get(), slots[1].get()), (1, 0));
    write_raw_srv(visible, Some(shadow), |at| slots[at.ptr].set(2), |dst, src| {
        assert_eq!((dst.ptr, src.ptr), (visible.ptr, shadow.ptr));
        slots[dst.ptr].set(slots[src.ptr].get());
    });
    assert_eq!((slots[0].get(), slots[1].get()), (2, 2));
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device"]
fn raw_at_fast_direct_skips_shadow_and_slot_keep_while_shadow_populates_for_bundle() {
    use std::sync::atomic::Ordering::Acquire;
    let heap = crate::descriptor::test_view_heap();
    let host = heap.host().expect("D3D12 view heap");
    let buffer = host.strides_buffer().unwrap();
    let first = host.dynamic(5).unwrap();
    let held = |index: u32| {
        let bit = index - host.dynamic_base;
        let marked = host.kept_dynamic[bit as usize / 64].load(Acquire) & (1u64 << (bit % 64)) != 0;
        let kept = host.kept[index as usize].lock().unwrap();
        assert_eq!(marked, kept.is_some());
        kept.as_ref() == Some(buffer)
    };
    host.raw_at_fast(first, buffer, 0, 16, false, false);
    host.raw_at_fast(first + 1, buffer, 16, 16, true, false);
    host.raw_at(first + 2, buffer, 32, 16);
    assert!(!held(first) && !held(first + 1) && held(first + 2));
    host.copy_bundle(first + 3, &[first + 1, first + 2]);
    for index in first..first + 5 {
        assert_eq!((host.slot_shift(index), host.slot_shape(index)), (0, 11));
    }
    host.release(first, 5);
    assert!(!held(first + 2));
}

#[test]
fn remake_batch_dedups_identical_tex_desc_srvs() {
    use std::cell::Cell;
    use std::sync::Arc;

    let owner = crate::texevents::Hosted::for_compaction_test(0);
    let mut batch = RemakeBatch::new(true, 10);
    let entries = &mut batch.cache.as_mut().unwrap().entries;
    let cpu = |ptr| D3D12_CPU_DESCRIPTOR_HANDLE { ptr };
    let words = [28, 5, 5768, 0, 1, 4, 0, 2, 0, 0];
    let key = (17, words);
    // Mock D3D12 storage with disjoint title and private CPU ranges.
    let slots = [const { Cell::new(None) }; 64];
    let creates = Cell::new(0);
    let hits = Cell::new(0);
    let mut write = |dst, key| {
        write_batch_srv(
            entries, key, &owner, cpu(dst), |i| Some(cpu(32 + i as usize)),
            |at| {
                creates.set(creates.get() + 1);
                slots[at.ptr].set(Some(key));
                Some(5)
            },
            |dst, src, hit| {
                assert!(src.ptr >= 32);
                hits.set(hits.get() + usize::from(hit));
                slots[dst.ptr].set(slots[src.ptr].get());
            },
        )
    };
    for i in 0..10 {
        assert_eq!(write(i, key), Some(5));
        assert_eq!(slots[i].get(), Some(key));
    }
    assert_eq!((creates.get(), hits.get()), (1, 9));
    // Simulate a translator replacing the first destination, followed
    // by duplicate handles and a change of resource or any SRV word.
    slots[0].set(None);
    assert_eq!(write(1, key), Some(5));
    assert_eq!(slots[1].get(), Some(key));
    assert_eq!(write(0, (18, words)), Some(5));
    for i in 0..10 {
        let mut changed = words;
        changed[i] ^= 1;
        assert_eq!(write(0, (17, changed)), Some(5));
        assert_eq!(slots[0].get(), Some((17, changed)));
    }
    assert_eq!(write(0, key), Some(5));
    assert_eq!(slots[0].get(), Some(key));
    assert_eq!(creates.get(), 12);
    assert_eq!(Arc::strong_count(&owner), 13);
    drop(batch);
    assert_eq!(Arc::strong_count(&owner), 1);
    assert!(RemakeBatch::new(false, 10).cache.as_ref().unwrap().entries.is_empty());
}

#[test]
fn batch_srv_refusal_and_scratch_failure_do_not_seed_the_cache() {
    let mut entries = crate::host::FastMap::default();
    let owner = crate::texevents::Hosted::for_compaction_test(0);
    let dst = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 1 };
    let scratch = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 2 };
    for target in [Some(scratch), None] {
        let shape = write_batch_srv(
            &mut entries, (17, [0; 10]), &owner, dst,
            |_| target,
            |at| {
                assert_eq!(at, target.unwrap_or(dst));
                (at == dst).then_some(4)
            },
            |_, _, _| panic!("invalid scratch copy"),
        );
        assert_eq!(shape, target.is_none().then_some(4));
        assert!(entries.is_empty());
    }
}

#[test]
fn fault_lookup_skips_a_busy_heap_registry() {
    let _busy = GPU_RANGES.lock().unwrap();
    assert!(near_heaps(1).contains("unavailable"));
}

#[test]
fn reset_retries_only_still_kept_matching_slots_and_respects_registry_holds() {
    let key = 7 << 32 | 42;
    let remade = 8 << 32 | 42;
    for expired in [false, true] {
        for over in [false, true] {
            assert_eq!(reset_slot(key, remade, true, expired, over), ResetSlot::Skip);
            assert_eq!(reset_slot(key, key, false, expired, over), ResetSlot::Skip);
            let expected = if expired && over { ResetSlot::Clear } else { ResetSlot::Retry };
            assert_eq!(reset_slot(key, key, true, expired, over), expected);
        }
    }
}

#[test]
fn sampler_initialization_preserves_linear_clamp_after_the_last_title_slot() {
    use std::cell::Cell;
    for count in [0, 1, 127, 128, SAMPLERS - 1, SAMPLERS] {
        let slots = vec![Cell::new(None); SAMPLERS as usize];
        initialize_slots(
            true, count, SAMPLERS,
            |i, desc| slots[i as usize].set(Some(*desc)),
            |total| {
                assert_eq!(null_fill_block_size(total), count);
                for slot in &slots[..total as usize] {
                    slot.set(Some(point_sampler()));
                }
                Ok(())
            },
        ).unwrap();
        for (i, slot) in slots.iter().enumerate() {
            let desc = slot.get().unwrap();
            if i < count as usize {
                assert_eq!(desc.Filter, D3D12_FILTER_MIN_MAG_MIP_POINT);
            } else {
                assert_eq!(desc.Filter, D3D12_FILTER_MIN_MAG_MIP_LINEAR);
                assert_eq!((desc.MinLOD, desc.MaxLOD), (0.0, f32::MAX));
            }
            for mode in [desc.AddressU, desc.AddressV, desc.AddressW] {
                assert_eq!(mode, D3D12_TEXTURE_ADDRESS_MODE_CLAMP);
            }
            assert_eq!(desc.ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);
            assert_eq!(desc.MaxAnisotropy, 1);
        }
    }
}

#[test]
fn view_initialization_copies_the_last_partial_block_to_both_heaps() {
    let mut visible = Vec::new();
    let mut shadow = Vec::new();
    initialize_slots(
        false, 1024, 131_073,
        |_, _| panic!("sampler in view heap"),
        |total| {
            copy_null_blocks(
                total, null_fill_block_size(total), Some(&()),
                |i, n| visible.push((i, n)),
                |_, i, n| shadow.push((i, n)),
            );
            Ok(())
        },
    ).unwrap();
    assert_eq!(visible, [(0, 65536), (65536, 65536), (131072, 1)]);
    assert_eq!(shadow, visible);
}

#[test]
fn view_heap_refuses_missing_cpu_copy_sources_but_samplers_need_none() {
    let result = ViewShadow::for_heap(false, 32, || Err(windows::Win32::Foundation::E_OUTOFMEMORY.into()));
    assert!(matches!(result, Err(e) if e.code() == windows::Win32::Foundation::E_OUTOFMEMORY));
    let sampler = ViewShadow::for_heap(true, 16, || panic!("sampler requested a view shadow"));
    assert!(matches!(sampler, Ok(None)));
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device and queued object uploads"]
fn heap_pass_retries_a_real_failed_upload_without_a_record_change() {
    use crate::shadow::{self, first_upload_tests::{refuse_once, with_object}};
    use std::sync::atomic::Ordering;

    crate::host::host().expect("D3D12 device");
    with_object(|bytes| {
        let heap = crate::descriptor::test_view_heap();
        let host = heap.host().unwrap();
        let mut record = [0u64; 4];
        let handle = record.as_mut_ptr() as u64;
        let view = View::Constant(bytes.as_ptr() as u64, 256);
        assert!(crate::descriptor::write_record(handle, view.clone()));
        let original = record;
        let slot = 2;
        for _ in 0..2 {
            refuse_once(|| host.mirror_for_heap_pass(slot, handle));
            assert_eq!(host.made.lock(slot).get(), 0);
            assert_eq!(host.made_ready[slot as usize].load(Ordering::Acquire), 0);
            assert_eq!(host.buffer_changes(), [slot]);
            assert!(!shadow::owned_sends_waiting());
        }
        host.mirror_for_heap_pass(slot, handle);
        let key = host.made.lock(slot).get();
        assert_ne!(key, 0);
        assert_eq!(host.made_ready[slot as usize].load(Ordering::Acquire), key);
        assert!(host.buffer_changes().is_empty());
        let sends = shadow::owned_sends(0);
        assert_eq!(sends.len(), 1);
        let shown = host.kept[slot as usize].lock().unwrap().clone().unwrap();
        assert_eq!(shown, sends[0].copy.buffer);
        host.mirror_for_heap_pass(slot, handle);
        assert!(!shadow::owned_sends_waiting());
        assert_eq!(record, original);
    });
}

#[test]
fn held_view_distinguishes_empty_descriptors_from_failed_creation() {
    for view in [View::Shader(0, None), View::Unordered(0, 0, None), View::Constant(0, 256), View::Constant(1, 0)] {
        assert_eq!(HeldViewKind::resolve(&view, None, || 9), (HeldViewKind::DescribedNull, 9));
    }
    let mut placed = [0; 16];
    placed[10] = 0x1000;
    for view in [View::Shader(1, None), View::Unordered(1, 0, None), View::Placed(false, [3; 14], placed)] {
        assert_eq!(HeldViewKind::resolve(&view, None, || 9), (HeldViewKind::Placeholder, 9));
        assert_eq!(HeldViewKind::resolve(&view, Some(10), || panic!("unexpected fallback")), (HeldViewKind::Made, 10));
    }
}

#[test]
fn unavailable_mirror_retries_the_same_record_once_per_pass_until_published() {
    use std::sync::atomic::{AtomicU64, Ordering};

    let keys = crate::renderopt::Made::new(2);
    let ready = AtomicU64::new(0);
    let changed = AtomicChangeSet::new(64);
    let key = 1u64 << 32 | 7;
    let index = 1;
    let publish = |result| {
        let mut made = keys.lock(index);
        ready.store(0, Ordering::Release); // make_from invalidates before writing.
        queue_buffer_change(&changed, index, Some(By::HeapPass));
        publish_mirror_key(&mut made, &ready, &changed, index, result);
        (made.get(), ready.load(Ordering::Acquire))
    };

    assert_eq!(publish(Ok(key)), (key, key));
    assert!(drain_buffer_changes(&changed).is_empty());
    // A forced remake of an already published record loses both keys.
    assert_eq!(publish(Err(UploadUnavailable)), (0, 0));
    queue_buffer_change(&changed, index, Some(By::Write));
    assert_eq!(drain_buffer_changes(&changed), [index]);
    assert_eq!(publish(Err(UploadUnavailable)), (0, 0));
    assert_eq!(drain_buffer_changes(&changed), [index]);
    assert_eq!(publish(Ok(key)), (key, key));
    assert!(drain_buffer_changes(&changed).is_empty());
    // Ordinary deferral leaves no key and does not force another pass.
    assert_eq!(publish(Ok(0)), (0, 0));
    assert!(drain_buffer_changes(&changed).is_empty());
}

#[test]
fn ordinary_mirror_reports_the_record_even_when_the_descriptor_is_held() {
    assert!(Mirrored::Held.recorded_view().is_none());
    assert!(Mirrored::Resolved(None).recorded_view().is_none());
    let live = Mirrored::Resolved(Some(View::Constant(256, 64)));
    assert!(matches!(live.recorded_view(), Some(View::Constant(256, 64))));
}

#[test]
fn heap_pass_skips_only_its_own_live_buffer_notification() {
    let changed = AtomicChangeSet::new(64);
    queue_buffer_change(&changed, 1, Some(By::HeapPass));
    queue_buffer_change(&changed, 2, Some(By::Draw));
    queue_buffer_change(&changed, 3, Some(By::Write));
    queue_buffer_change(&changed, 4, Some(By::Drain));
    queue_buffer_change(&changed, 5, None); // Buffer removed.
    queue_buffer_change(&changed, 6, Some(By::HeapPass));
    assert_eq!(drain_buffer_changes(&changed), [2, 3, 4, 5]);
}

#[test]
fn heap_pass_preserves_concurrent_title_writes_after_taking_changes() {
    let changed = AtomicChangeSet::new(64);
    queue_buffer_change(&changed, 1, Some(By::Write));
    let taken = drain_buffer_changes(&changed);
    assert_eq!(taken, [1]);

    let written = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            queue_buffer_change(&changed, 1, Some(By::Write));
            written.wait();
            queue_buffer_change(&changed, 2, Some(By::Write));
            queue_buffer_change(&changed, 3, Some(By::Write));
        });
        written.wait(); // Slot 1 is queued again. Slot 2 can race the pass.
        for index in [1, 2, 4] {
            queue_buffer_change(&changed, index, Some(By::HeapPass));
        }
    });
    assert_eq!(drain_buffer_changes(&changed), [1, 2, 3]);
}

#[test]
fn stride_word_distinguishes_amd_constants_from_null_without_losing_flags() {
    use larp_shader::emit::{SLOT_STRIDE_CBV, VIEW_INTEGER, VIEW_SIGNED, VIEW_STRIDE_BITS};
    for amd in [false, true] {
        assert_eq!(stride_word(None, 0, false, amd), 0);
        for bytes in [1, 4, 16, 2048] {
            for flags in [0, VIEW_INTEGER, VIEW_INTEGER | VIEW_SIGNED] {
                let word = stride_word(Some(bytes), flags, false, amd);
                assert_eq!(word & VIEW_STRIDE_BITS, bytes);
                assert_eq!(word & !VIEW_STRIDE_BITS, flags);
                assert_ne!(word & VIEW_STRIDE_BITS, SLOT_STRIDE_CBV);
            }
        }
    }
    assert_eq!(stride_word(None, 0, true, false), 0);
    assert_eq!(stride_word(None, 0, true, true), SLOT_STRIDE_CBV);
    assert_eq!(SLOT_STRIDE_CBV & (VIEW_INTEGER | VIEW_SIGNED), 0);
}

#[test]
fn cube_views_require_valid_mips_and_complete_faces() {
    const M: u32 = u32::MAX;
    let valid = |dimension, depth, mip, levels, first, count| {
        let shape = D3D12_RESOURCE_DESC { MipLevels: 4, DepthOrArraySize: depth, ..Default::default() };
        let mut words = [0; 10];
        words[1] = dimension;
        words[4..8].copy_from_slice(&[mip, levels, first, count]);
        in_texture_desc(&shape, &words, 4, false)
    };
    assert!(!valid(9, 5, 0, M, 0, 0));
    assert!(valid(9, 6, 3, 1, 0, 0));
    for (depth, first, count, ok) in [
        (5, 0, M, false), (6, 0, M, true), (11, 0, 2, false), (12, 0, 2, true),
        (11, 6, 1, false), (12, 6, 1, true), (11, 6, M, false), (12, 6, M, true),
        (12, 12, 1, false), (12, M, M, false), (12, 0, 0, false), (12, 0, M - 1, false),
        (7, 1, 1, true), (6, 1, 1, false),
    ] {
        assert_eq!(valid(10, depth, 1, M, first, count), ok, "{depth} {first} {count}");
    }
    for dim in [9, 10] {
        for (mip, levels) in [(4, 1), (M, 1), (3, 2), (1, 0), (1, M - 1)] {
            assert!(!valid(dim, 12, mip, levels, 0, 1));
        }
    }
}

#[test]
fn one_texture_description_checks_format_mips_and_slices() {
    let mut shape = D3D12_RESOURCE_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        MipLevels: 4,
        DepthOrArraySize: 3,
        ..Default::default()
    };
    let mut format = shape.Format;
    assert!(fits(&shape, Some(&mut format), false, &[]));
    let mut srv = [0; 10];
    srv[1] = D3D12_SRV_DIMENSION_TEXTURE2DARRAY.0 as u32;
    srv[4..8].copy_from_slice(&[2, 2, 1, 2]);
    assert!(in_texture_desc(&shape, &srv, 4, false));
    srv[5] = 3;
    assert!(!in_texture_desc(&shape, &srv, 4, false));
    srv[5] = u32::MAX;
    assert!(in_texture_desc(&shape, &srv, 4, false));
    srv[7] = 3;
    assert!(!in_texture_desc(&shape, &srv, 4, false));

    let mut uav = [0; 10];
    uav[1] = D3D12_UAV_DIMENSION_TEXTURE2DARRAY.0 as u32;
    uav[2..5].copy_from_slice(&[3, 2, 1]);
    assert!(in_texture_desc(&shape, &uav, 2, true));
    uav[2] = 4;
    assert!(!in_texture_desc(&shape, &uav, 2, true));
    shape.Flags = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
    assert!(!fits(&shape, Some(&mut format), false, &[]));
}

#[test]
fn recycling_only_takes_resources_from_allocated_slots() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    let mut slots = DynamicSlots::new(66, 0);
    slots.next = 63;
    assert_eq!(slots.take(3), Some(63));
    assert_eq!(slots.clear_range_count(64, 65), 1);
    let kept: Vec<_> = (0..67).map(|i| Mutex::new(Some(i))).collect();
    let bits = [AtomicU64::new(1 << 63), AtomicU64::new(0b11)];
    assert_eq!(slots.take_kept(63, 66, 1, &bits, &kept), [64, 66]);
    assert_eq!(slots.clear_range_count(63, 66), 2);
    assert_eq!(bits[1].load(Relaxed), 1);
    assert_eq!(*kept[65].lock().unwrap(), Some(65));
    assert!(slots.take_kept(63, 66, 1, &bits, &kept).is_empty());
}

#[test]
fn typed_buffer_views_require_device_format_support() {
    if host().is_none() {
        eprintln!("no host GPU; skipped");
        return;
    }
    for format in [DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_D32_FLOAT] {
        assert!(!buffer_view_ok(format, 0, 16, 0, false, 4096, false));
        assert!(!buffer_view_ok(format, 0, 16, 0, false, 4096, true));
    }
    for format in [DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_UINT] {
        for uav in [false, true] {
            assert!(buffer_view_ok(format, 2, 16, 0, false, 4096, uav));
            assert!(!buffer_view_ok(format, 1020, 16, 0, false, 4096, uav));
        }
    }
    let format = DXGI_FORMAT_R32G32B32_FLOAT;
    let uav = format_support(format).contains(D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW);
    assert!(buffer_view_ok(format, 0, 16, 0, false, 4096, false));
    assert_eq!(buffer_view_ok(format, 0, 16, 0, false, 4096, true), uav);
}

#[test]
fn promoted_bundles_pack_without_tails_and_shader_slots_stay_fixed() {
    for (size, clamp) in [(PORTABLE_VIEWS, 606_782), (UNCAPPED_VIEWS, 1_703_934)] {
        assert_eq!(title_end(size), clamp);
        assert_eq!(clamp + 1 + SINGLES + STAGED, size - 1);
    }
    // Keep the fixed views and a permanent memory run live throughout.
    // 48-slot bundles take exactly 48 slots, no 64-slot batch tails, so
    // the single slots fill completely before a bundle is refused.
    let mut slots = DynamicSlots::new(SINGLES, 2);
    assert_eq!(slots.take(1024), Some(2));
    let fit = (SINGLES - 1026) / 48;
    for i in 0..fit {
        assert_eq!(slots.take_batch(48, 64), Some((1026 + i * 48, 48)));
    }
    assert_eq!(slots.free, SINGLES - 1026 - fit * 48);
    assert!(slots.free < 48);
    assert_eq!(slots.take_batch(48, 64), None);
    assert_eq!(slots.clear_range_count(1026, 1026 + fit as usize * 48), fit * 48);
    assert_eq!(slots.take(slots.free as usize), Some(1026));
    assert_eq!(slots.take(1), None);
}

#[test]
fn default_split_keeps_the_long_standing_staged_region() {
    assert_eq!((SINGLES, STAGED), (131_072, 262_144));
    assert_eq!(SINGLES + STAGED, LIST_SLOTS);
}

#[test]
fn singles_peak_only_rises() {
    // Process-wide: other tests may raise it concurrently, never lower it.
    let (before, capacity) = singles_peak();
    assert_eq!(capacity, SINGLES);
    note_singles_peak(before.saturating_sub(1), SINGLES);
    assert!(singles_peak().0 >= before);
    note_singles_peak(SINGLES / 2 + 1, SINGLES);
    assert!(singles_peak().0 >= SINGLES / 2 + 1);
    assert!(SINGLES_PEAK_EIGHTH.load(std::sync::atomic::Ordering::Relaxed) >= 4);
}

#[test]
fn fragmented_bundle_retries_only_after_adjacent_slots_are_returned() {
    let mut slots = DynamicSlots::new(130, 2);
    assert_eq!(slots.take(128), Some(2));
    for _ in 0..100 {
        assert_eq!(slots.clear_range_count(2, 34), 32);
        assert_eq!(slots.clear_range_count(66, 98), 32);
        assert_eq!(slots.free, 64);
        assert_eq!(slots.take_batch(48, 64), None);
        assert_eq!(slots.too_long, 48);
        // Neither hole can span a still-live range. Return only the
        // neighboring allocation and reuse the newly joined run.
        assert_eq!(slots.clear_range_count(34, 50), 16);
        assert_eq!(slots.clear_range_count(34, 50), 0);
        assert_eq!(slots.take_batch(48, 64), Some((2, 48)));
        assert_eq!(slots.take(32), Some(66));
        assert_eq!(slots.free, 0);
        assert_eq!(slots.take(1), None);
    }
}

#[test]
fn speculative_batch_failure_still_takes_a_smaller_free_run() {
    let mut slots = DynamicSlots::new(128, 0);
    assert_eq!(slots.take(128), Some(0));
    for first in [0, 48, 96] {
        slots.clear_range_count(first, first + 32);
    }
    assert_eq!(slots.take_batch(16, 64), Some((0, 16)));
    assert_eq!(slots.too_long, 64);
    assert_eq!(slots.free, 80);
}

#[test]
fn dynamic_slots_single_and_runs_across_words() {
    let mut s = DynamicSlots::new(130, 2);
    // Fixed slots 0..2 are reserved; first allocation starts at 2.
    assert_eq!(s.take(1), Some(2));
    assert_eq!(s.take(62), Some(3)); // fills through bit 64 (word 0 + bit 0 of word 1)
    assert_eq!(s.take(65), Some(65)); // fills 65..130 exactly
    assert_eq!(s.take(1), None); // completely full (tail padding bits must not be allocated)

    // Release a non-contiguous middle run and check non-wrapping + wrap-around.
    assert_eq!(s.clear_range_count(60, 70), 10);
    assert_eq!(s.clear_range_count(60, 70), 0); // double release reports 0
    assert_eq!(s.take(11), None);
    assert_eq!(s.take(10), Some(60));
    assert_eq!(s.take(1), None);

    // Release tail [126, 130) and head [2, 6): a run of 5 must NOT wrap across 130->0.
    assert_eq!(s.clear_range_count(126, 130), 4);
    assert_eq!(s.clear_range_count(2, 6), 4);
    assert_eq!(s.take(5), None);
    assert_eq!(s.take(4), Some(126));
    assert_eq!(s.take(4), Some(2));
    assert_eq!(s.take(1), None);
}

#[test]
fn dynamic_slots_wrap_single() {
    let mut s = DynamicSlots::new(70, 1);
    for expected in 1..70 {
        assert_eq!(s.take(1), Some(expected));
    }
    assert_eq!(s.take(1), None);
    // Advance next to 0, free slot 35, allocate -> 35; free slot 10, allocate -> 10 (wrap in same/earlier word).
    assert_eq!(s.clear_range_count(35, 36), 1);
    assert_eq!(s.take(1), Some(35));
    assert_eq!(s.clear_range_count(10, 11), 1);
    assert_eq!(s.take(1), Some(10));
    // Free slot 3 within word 0 while next == 11 (same word, lower bit).
    assert_eq!(s.clear_range_count(3, 4), 1);
    assert_eq!(s.take(1), Some(3));
    assert_eq!(s.take(1), None);
}

#[test]
fn dynamic_slots_find_a_run_across_next() {
    let mut s = DynamicSlots::new(128, 0);
    assert_eq!(s.take(128), Some(0));
    // [60, 70) free, given back in two parts, the search starting at 64.
    assert_eq!(s.clear_range_count(60, 64), 4);
    assert_eq!(s.clear_range_count(64, 70), 6);
    s.next = 64;
    assert_eq!(s.take(11), None);
    assert_eq!(s.take(10), Some(60));
    assert_eq!(s.next, 70);
    assert_eq!(s.take(1), None);
}

#[test]
fn drain_buffer_changes_drains_and_clears_summary_bits() {
    let changed = AtomicChangeSet::new(10_000);
    for i in [0u32, 31, 63, 64, 4095, 4096, 9999] {
        changed.insert(i);
        assert!(changed.contains(i));
    }
    assert!(!changed.contains(1));
    assert!(!changed.contains(10_000));
    let drained = drain_buffer_changes(&changed);
    assert_eq!(drained, [0, 31, 63, 64, 4095, 4096, 9999]);
    assert!(!changed.contains(4096));
    assert!(changed.is_empty());
    assert!(drain_buffer_changes(&changed).is_empty());
}

#[test]
fn mirror_tracks_rewrites_and_reuse_without_losing_adjacent_slots() {
    let buffers = AtomicSlotSet::new(64);
    let changed = AtomicChangeSet::new(64);
    let mirror = crate::renderopt::Mirror::allocate(0, 64);
    let write = |slot, buffer, by| {
        update_buffer_membership(&buffers, &changed, Some(&mirror), slot, buffer, by);
    };
    write(7, true, Some(By::Write));
    write(8, true, Some(By::Write));
    assert_eq!(drain_buffer_changes(&changed), [7, 8]);
    write(7, true, Some(By::HeapPass));
    assert!(changed.is_empty());
    write(7, true, Some(By::Write));
    assert_eq!(drain_buffer_changes(&changed), [7]);
    write(7, false, None);
    assert!(!mirror.is_buffer(7) && mirror.is_buffer(8));
    assert_eq!(drain_buffer_changes(&changed), [7]);
    write(7, false, None);
    assert!(changed.is_empty());
    write(7, true, Some(By::Write));
    assert!(mirror.is_buffer(7) && mirror.is_buffer(8));
    assert_eq!(buffers.collect_all(), [7, 8]);
    assert_eq!(drain_buffer_changes(&changed), [7]);
}

#[test]
fn update_buffer_membership_tracks_transitions_and_heap_pass_without_nesting() {
    let buffers = AtomicSlotSet::new(64);
    let changed = AtomicChangeSet::new(64);
    // Non-buffer write on empty slot: no change queued.
    update_buffer_membership(&buffers, &changed, None, 7, false, Some(By::Write));
    assert!(buffers.is_empty());
    assert!(changed.is_empty());

    // Buffer write inserts and queues.
    update_buffer_membership(&buffers, &changed, None, 7, true, Some(By::Write));
    assert!(buffers.contains(7));
    assert_eq!(drain_buffer_changes(&changed), [7]);

    // HeapPass live buffer refresh keeps membership without re-queueing.
    update_buffer_membership(&buffers, &changed, None, 7, true, Some(By::HeapPass));
    assert!(buffers.contains(7));
    assert!(changed.is_empty());

    // Removal removes from buffers and queues change even when `by` is None.
    update_buffer_membership(&buffers, &changed, None, 7, false, None);
    assert!(!buffers.contains(7));
    assert_eq!(drain_buffer_changes(&changed), [7]);

    // Second removal is a no-op.
    update_buffer_membership(&buffers, &changed, None, 7, false, None);
    assert!(changed.is_empty());
}

#[test]
fn lock_free_buffer_and_changed_bitsets_are_lossless_under_multithreaded_updates() {
    use std::sync::atomic::{AtomicBool, Ordering};

    const SLOTS: u32 = 10_000;
    const THREADS: u32 = 8;
    const PER_THREAD: u32 = 1_024;
    let buffers = AtomicSlotSet::new(SLOTS);
    let changed = AtomicChangeSet::new(SLOTS);
    let writers_done = AtomicBool::new(false);

    let start = std::sync::Barrier::new(THREADS as usize);
    let mut drained_total = vec![false; SLOTS as usize];
    std::thread::scope(|scope| {
        let drain_handle = scope.spawn(|| {
            let mut seen = vec![false; SLOTS as usize];
            while !writers_done.load(Ordering::Acquire) {
                for idx in drain_buffer_changes(&changed) {
                    seen[idx as usize] = true;
                }
                std::thread::yield_now();
            }
            // Final drain after all writers complete must observe every remaining slot.
            for idx in drain_buffer_changes(&changed) {
                seen[idx as usize] = true;
            }
            seen
        });

        let mut handles = Vec::new();
        for tid in 0..THREADS {
            let buffers = &buffers;
            let changed = &changed;
            let start = &start;
            handles.push(scope.spawn(move || {
                start.wait();
                for k in 0..PER_THREAD {
                    // Interleave threads within the same 64-bit words AND across
                    // multiple 4096-slot summary words to maximize word-level contention.
                    let slot = (k * THREADS + tid) % SLOTS;
                    update_buffer_membership(buffers, changed, None, slot, true, Some(By::Write));
                    if k % 4 == 0 {
                        update_buffer_membership(buffers, changed, None, slot, false, None);
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        writers_done.store(true, Ordering::Release);
        drained_total = drain_handle.join().unwrap();
    });

    let mut expected_live = Vec::new();
    for tid in 0..THREADS {
        for k in 0..PER_THREAD {
            let slot = (k * THREADS + tid) % SLOTS;
            assert!(drained_total[slot as usize], "lost change notification for slot {slot}");
            if k % 4 != 0 {
                expected_live.push(slot);
            }
        }
    }
    expected_live.sort_unstable();
    expected_live.dedup();
    assert_eq!(buffers.collect_all(), expected_live);
    assert_eq!(buffers.count(), expected_live.len());
    assert_eq!(buffers.collect_from(4096, 16), expected_live.iter().copied().filter(|&s| s >= 4096).take(16).collect::<Vec<_>>());
    assert!(changed.is_empty());
    assert!(drain_buffer_changes(&changed).is_empty());
}
