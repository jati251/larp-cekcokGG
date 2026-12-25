use super::*;

#[test]
fn scatter_partition_separates_aligned_and_unaligned_disjointly() {
    // Source, destination offset, source offset and length. Include a
    // large span, repeated sources and a late overwrite inside a dword.
    let spans = [
        (7, 0, 4, 16_392),
        (8, 16_396, 0, 12),
        (7, 16_412, 32, 8),
        (8, 16_421, 16, 1),
        (7, 16_424, 21, 2),
        (9, 16_427, 3, 3),
        (9, 16_400, 6, 1),
        (8, 16_432, 5, 4),
    ];
    let upload = |index: usize| {
        let (from, at, offset, len) = spans[index];
        copy_stream::Upload { to: 1, from, at, offset, len, class: CopyClass::Heap as usize }
    };
    let mut expected = vec![None; 16_436];
    for (source, at, offset, len) in spans {
        for i in 0..len {
            expected[(at + i) as usize] = Some((source, offset + i));
        }
    }
    let mut scratch = ScatterScratch::take();
    copy_stream::prepare(spans.len(), upload).emit(upload, |index, at, offset, len| {
        scratch.push(spans[index].0, index, at, offset, len);
    });
    let mut actual = vec![None; expected.len()];
    let mut record = |index: usize, at: u64, offset: u64, len: u64| {
        for i in 0..len {
            let byte = &mut actual[(at + i) as usize];
            assert!(byte.replace((spans[index].0, offset + i)).is_none(), "overlapping output");
        }
    };
    assert_eq!(scratch.active_groups().len(), 2);
    for group in scratch.active_groups() {
        for entry in &group.entries {
            assert_eq!((entry.src_off | entry.dst_off) & 3, 0);
            assert!((1..=4096).contains(&entry.len_dw));
            record(group.source_index, entry.dst_off.into(), entry.src_off.into(), u64::from(entry.len_dw) * 4);
        }
    }
    for &(index, at, offset, len) in &scratch.unaligned {
        assert_ne!((at | offset | len) & 3, 0);
        record(index, at, offset, len);
    }
    assert_eq!(actual, expected);

    // A subsequent copy-only drain must see none of the retained groups.
    drop(scratch);
    let mut scratch = ScatterScratch::take();
    scratch.push(8, 0, 1, 0, 3);
    assert!(scratch.active_groups().is_empty());
    assert_eq!(scratch.unaligned, [(0, 1, 0, 3)]);
}

#[test]
fn scatter_falls_back_only_on_non_heap_or_4gb_overflow() {
    let max = u64::from(u32::MAX);
    let mut copy = CopyUp { class: CopyClass::Heap, to: 1, from: 2, at: max - 3, offset: 1, len: 3 };
    assert!(scatter_eligible(&copy, &1));
    assert!(!scatter_eligible(&copy, &2));
    copy.class = CopyClass::Object;
    assert!(!scatter_eligible(&copy, &1));
    copy.class = CopyClass::Heap;
    copy.at += 1;
    assert!(!scatter_eligible(&copy, &1));
    copy.at = 0;
    copy.offset = max - 3;
    assert!(scatter_eligible(&copy, &1));
    copy.offset += 1;
    assert!(!scatter_eligible(&copy, &1));
    copy.offset = u64::MAX;
    assert!(!scatter_eligible(&copy, &1));
}

#[test]
#[ignore = "run alone on a hardware adapter with LARP_D3D12_DEBUG=1 and heap scatter enabled"]
fn scatter_mixed_writes_reach_raw_and_element_alias_in_both_send_modes() {
    const LINE: u64 = 1 << 16;
    const BYTES: u64 = 1_000 * 12 + 36;
    let host = host().expect("D3D12 host");
    let messages = host.messages.as_ref().expect("enable the D3D12 debug layer");
    assert!(heap_scatter_on(), "set LARP_HEAP_SCATTER=1");
    let mut submitted = host.submitted.lock().unwrap();
    assert_eq!(submissions(), (0, 0), "run this test alone");
    // As in Shadow::on_element, place a second buffer one 64 KiB line
    // into the heap so the same bytes start on its 12-byte element grid.
    let (dst, heap) = host.uav_buffer_in_heap(Pool::FedHeap, 2 * LINE).unwrap();
    let alias = host.uav_buffer_from(&heap, LINE, LINE).unwrap();
    crate::shadow::note_fed_element_alias();
    let barrier = scatter_alias_barrier(&dst);
    assert_eq!(barrier.Type, D3D12_RESOURCE_BARRIER_TYPE_ALIASING);
    // SAFETY: the aliasing variant, with dst live.
    unsafe {
        assert_eq!(barrier.Anonymous.Aliasing.pResourceBefore.as_ref(), Some(&dst));
        assert!(barrier.Anonymous.Aliasing.pResourceAfter.is_none());
    }
    let (src, data) = host.upload_buffer(Pool::Upload, LINE).unwrap();
    let readback = host.read_back_buffer(Pool::ReadBack, 2 * BYTES).unwrap();
    // SAFETY: the isolated device and the debug queue live through both sends.
    unsafe { messages.ClearStoredMessages() };
    // Non-prelude (async compute) drains must stay on the copy queue so
    // compute and graphics do not serialize against each other.
    {
        let number = STARTED.fetch_add(1, Ordering::AcqRel) + 1;
        let mut copies = Vec::new();
        let mut expected = Vec::new();
        for i in 0..1_017u64 {
            // Separate the source spans so the copy planner cannot fold them.
            let (offset, len) = match i {
                0..1_000 => (i * 16, 12),
                1_000..1_015 => (i * 16 + 1, 2),
                _ => (i * 16 + 1, 3),
            };
            let at = LINE + expected.len() as u64;
            let bytes = (i * 31 + number).to_le_bytes().repeat(2);
            let bytes = &bytes[..len as usize];
            expected.extend_from_slice(bytes);
            // SAFETY: each span fits in the upload. We wait before reusing it.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.add(offset as usize), bytes.len()) };
            copies.push(CopyUp { class: CopyClass::Heap, to: &dst, from: &src, at, offset, len });
        }
        assert_eq!(expected.len(), BYTES as usize);
        assert!(!host.heap_scatter_send(number, &copies, None));
        let mut prelude = PreludeSends::default();
        let before = *host.waited.lock().unwrap();
        assert!(host.heap_scatter_send(number, &copies, Some(&mut prelude)));
        assert!(host.sends_made.load(Ordering::Relaxed));
        assert_eq!(*host.waited.lock().unwrap(), before);
        let (lease, list) = host.small_list().unwrap();
        // SAFETY: both placed buffers cover BYTES. Read the alias first in
        // the same execution batch as deferred scatter, then switch to raw.
        unsafe {
            list.CopyBufferRegion(&readback, 0, &alias, 0, BYTES);
            list.ResourceBarrier(&[scatter_alias_barrier(&alias)]);
            list.CopyBufferRegion(&readback, BYTES, &dst, LINE, BYTES);
            list.Close().unwrap();
            prelude.push(list.cast().unwrap());
            let scatter = prelude.heap_scatter.unwrap();
            host.flush_prelude_sends(&mut submitted, &mut prelude);
            assert_eq!(scatter.sent_graphics_fence.load(Ordering::Acquire), submitted[crate::queues::GRAPHICS]);
            host.fences[crate::queues::GRAPHICS]
                .SetEventOnCompletion(submitted[crate::queues::GRAPHICS], HANDLE::default()).unwrap();
            host.device.GetDeviceRemovedReason().unwrap();
            let mut ptr = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut ptr)).unwrap();
            let result = std::slice::from_raw_parts(ptr.cast::<u8>(), (2 * BYTES) as usize).to_vec();
            readback.Unmap(0, Some(&D3D12_RANGE::default()));
            assert_eq!(&result[..BYTES as usize], &expected, "alias");
            assert_eq!(&result[BYTES as usize..], &expected, "raw");
        }
        keep_small(number, (lease, list), Vec::new());
        FINISHED.store(number, Ordering::Release);
        bury(number);
    }
    // SAFETY: size each aligned message buffer from the debug queue.
    unsafe {
        for i in 0..messages.GetNumStoredMessages() {
            let mut size = 0;
            messages.GetMessage(i, None, &mut size).unwrap();
            let mut buffer = vec![0u64; size.div_ceil(8)];
            let msg = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
            messages.GetMessage(i, Some(msg), &mut size).unwrap();
            let description = std::slice::from_raw_parts((*msg).pDescription, (*msg).DescriptionByteLength);
            assert!((*msg).Severity.0 > D3D12_MESSAGE_SEVERITY_WARNING.0, "{}", String::from_utf8_lossy(description));
        }
    }
}

#[test]
fn scatter_range_accepts_in_bounds_and_rejects_32bit_byte_overflow() {
    assert_eq!(checked_scatter_range(0, 0), Some((0, 0)));
    assert_eq!(checked_scatter_range(10, 74), Some((10, 64)));
    assert_eq!(
        checked_scatter_range(MAX_SCATTER_ENTRIES - 1, MAX_SCATTER_ENTRIES),
        Some(((MAX_SCATTER_ENTRIES - 1) as u32, 1))
    );
    // Past 32-bit `idx * 16` addressable limit -> must fall back to CopyBufferRegion.
    assert_eq!(checked_scatter_range(0, MAX_SCATTER_ENTRIES + 1), None);
    assert_eq!(checked_scatter_range(MAX_SCATTER_ENTRIES, MAX_SCATTER_ENTRIES + 1), None);
    // Inverted range -> rejected.
    assert_eq!(checked_scatter_range(5, 4), None);
}
