use super::*;

#[test]
fn both_final_gathers_split_through_native_5k2k() {
    assert!(OVER.windows(2).all(|pair| pair[0] < pair[1]));
    for hash in ["2dc364df5d3278b8", "940c2635dc1312f4"] {
        assert_eq!(bounded(hash), None, "{hash}");
        assert_eq!(split_flags(hash), IN_PARTS | FINAL_GATHER);
    }
    for hash in OVER {
        if !matches!(*hash, "2dc364df5d3278b8" | "940c2635dc1312f4") {
            assert_eq!(split_flags(hash), IN_PARTS);
        }
    }
    for (width, height, parts) in [
        (2560u32, 1440u32, 2),
        (2400, 1728, 2),
        (2480, 1792, 3),
        (2560, 1856, 3),
        (2960, 1664, 3),
        (3440, 1440, 3),
        (2960, 2144, 4),
        (5120, 1440, 4),
        (3840, 2160, 4),
        (3840, 2176, 4), // padded to 136 tile rows
        (5120, 2160, 6),
        (5120, 2176, 6),
    ] {
        let groups = width.div_ceil(16) * height.div_ceil(16) * 8;
        assert_eq!(groups.div_ceil(PART), parts, "{width}x{height}");
        assert!(groups <= SPLIT * PART, "{width}x{height}");
    }
}

// #904 (rinsrevenge): check the proposed eight parts against actual
// render grids. A display resolution alone does not give the group count.
#[test]
fn final_gather_capacity_depends_on_render_grid_and_checkerboarding() {
    for (width, height, parts) in [
        (5120u32, 1440u32, 4), // 7680x2160 at 2/3 scale (#508)
        (3840, 2400, 5),
        (5120, 2160, 6),
        (7680, 2160, 8),
        (7680, 2176, 8), // padded to 136 rows
        (7680, 4320, 16),
    ] {
        let tiles = width.div_ceil(16) * height.div_ceil(16);
        assert_eq!((tiles * 8).div_ceil(PART), parts, "{width}x{height}");
        // At four groups per tile, even the padded 32:9 grid fits
        // today's split wherever the unsplit one-group tile passes fit.
        assert_eq!(tiles <= PART, parts <= 8);
        assert_eq!(tiles * 4 <= SPLIT * PART, parts <= 8);
    }
}

#[test]
fn split_records_fit_the_host_signature_and_scratch() {
    assert_eq!(PART, 65_535);
    assert_eq!(SPLIT_BYTES, 72);
    assert_eq!(BUDGET, 1 << 27);
    let source = clamp_source(SPLIT);
    assert!(source.contains(&format!("static const uint SPLIT = {SPLIT}u;")));
    assert!(source.contains("static const uint GROUPS = 1u << 20;"));
    assert!(source.contains(&format!("static const uint BUDGET = {BUDGET}u;")));
    assert_eq!(SPLIT * PART, 393_210);
    assert_eq!(SPLIT * PART / 8, 49_151);
    assert_eq!(Some(PART_BYTES as u32), min_stride(2));
    assert_eq!(validate_layout((2, PART_BYTES as u32, SPLIT), 0, None), Some(SPLIT_BYTES));
    assert_eq!(SPLIT_BYTES, size_of::<[[u32; 3]; SPLIT as usize]>() as u64);
}

#[cfg(windows)]
#[test]
#[ignore = "requires a physical AMD D3D12 adapter"]
fn amd_hardware_clamp_readback() -> windows::core::Result<()> {
    let device = crate::host::amd_test_device()?;
    let (records, words) = amd_readback::<{ SPLIT as usize }>(&device, 345_600, 0)?;
    assert_eq!(records, [PART, PART, PART, PART, PART, 17_925].map(|x| [x, 1, 1]));
    assert_eq!(words[0], 345_600 * 64);
    assert_eq!(words[5], 0);

    let (records, words) = amd_readback::<4>(&device, 2 * PART + 7, 0)?;
    assert_eq!(records, [[PART, 1, 1], [PART, 1, 1], [7, 1, 1], [0, 1, 1]]);
    assert_eq!(words[0], (2 * PART + 7) * 64);

    let (records, words) = amd_readback::<4>(&device, 230_400, 0)?;
    assert_eq!(records, [PART, PART, PART, 33_795].map(|x| [x, 1, 1]));
    assert_eq!(words[0], 230_400 * 64);
    assert_eq!(words[5], 0);

    // Compare the same 480 x 136 full-rate request with #904's eight
    // parts, on isolated buffers only. Never execute the generated work.
    let groups = 480 * 136 * 8;
    let (records, words) = amd_readback::<4>(&device, groups, 0)?;
    assert_eq!(records, [PART, 0, 0, 0].map(|x| [x, 1, 1]));
    assert_eq!(words[0], PART * 64);
    assert_eq!(words[5], 1);

    let cost = groups * 64;
    let (records, words) = amd_readback::<8>(&device, groups, BUDGET - cost)?;
    assert_eq!(records, [PART, PART, PART, PART, PART, PART, PART, 63_495].map(|x| [x, 1, 1]));
    assert_eq!(words[0], BUDGET);
    assert_eq!(words[5], 0);

    let (records, words) = amd_readback::<8>(&device, groups, BUDGET - cost + 1)?;
    assert_eq!(records, [[0; 3]; 8]);
    assert_eq!(words[0], BUDGET);
    assert_eq!(words[5], 1);
    Ok(())
}

#[cfg(windows)]
fn amd_readback<const N: usize>(
    device: &ID3D12Device,
    groups: u32,
    spent: u32,
) -> windows::core::Result<([[u32; 3]; N], [u32; 10])> {
    use crate::host::transition;
    use std::time::{Duration, Instant};
    use windows::core::Interface;

    let clamp = if N == SPLIT as usize {
        make_for(device)?
    } else {
        make_from(device, &clamp_source(N as u32))?
    };
    let split_bytes = N as u64 * PART_BYTES;
    // Only four tiny committed buffers. No global host, pools, or presentation.
    let buffer = |kind, bytes, state| -> windows::core::Result<ID3D12Resource> {
        let mut desc = crate::poolheap::buffer_desc(bytes);
        if kind != D3D12_HEAP_TYPE_DEFAULT {
            desc.Flags = D3D12_RESOURCE_FLAG_NONE;
        }
        let heap = D3D12_HEAP_PROPERTIES {
            Type: kind,
            ..Default::default()
        };
        let mut resource = None;
        // SAFETY: the heap, buffer description and out pointer live through creation.
        unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                state,
                None,
                &mut resource,
            )?
        };
        resource.ok_or_else(windows::core::Error::empty)
    };
    const BUDGET_BYTES: u64 = 10 * 4;
    let upload = buffer(
        D3D12_HEAP_TYPE_UPLOAD,
        PART_BYTES + BUDGET_BYTES,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )?;
    let budget = buffer(
        D3D12_HEAP_TYPE_DEFAULT,
        BUDGET_BYTES,
        D3D12_RESOURCE_STATE_COPY_DEST,
    )?;
    let dst = buffer(
        D3D12_HEAP_TYPE_DEFAULT,
        split_bytes,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    )?;
    let back = buffer(
        D3D12_HEAP_TYPE_READBACK,
        split_bytes + BUDGET_BYTES,
        D3D12_RESOURCE_STATE_COPY_DEST,
    )?;
    let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    let direct = D3D12_COMMAND_LIST_TYPE_DIRECT;
    // SAFETY: the upload holds one argument and ten initialized budget words.
    // All resources stay alive through submission and fence completion.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        upload.Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr))?;
        ptr.cast::<[u32; 3]>().write_unaligned([groups, 1, 1]);
        let mut initial = [0u32; 10];
        initial[0] = spent;
        ptr.cast::<u8>().add(PART_BYTES as usize).cast::<[u32; 10]>().write_unaligned(initial);
        upload.Unmap(0, None);

        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: direct,
            ..Default::default()
        })?;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(direct)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, direct, &allocator, None)?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        list.CopyBufferRegion(&budget, 0, &upload, PART_BYTES, BUDGET_BYTES);
        list.ResourceBarrier(&[transition(&budget, D3D12_RESOURCE_STATE_COPY_DEST, uav)]);
        // One clamp group only. The generated indirect records are never executed.
        assert!(record_clamp_at(
            &clamp,
            &list,
            (&dst, 0),
            budget.GetGPUVirtualAddress(),
            (&upload, 0),
            None,
            (2, PART_BYTES as u32, 1),
            split_flags("2dc364df5d3278b8")
        ));
        list.ResourceBarrier(&[
            transition(&dst, uav, D3D12_RESOURCE_STATE_COPY_SOURCE),
            transition(&budget, uav, D3D12_RESOURCE_STATE_COPY_SOURCE),
        ]);
        list.CopyBufferRegion(&back, 0, &dst, 0, split_bytes);
        list.CopyBufferRegion(&back, split_bytes, &budget, 0, BUDGET_BYTES);
        list.Close()?;
        queue.ExecuteCommandLists(&[Some(list.cast()?)]);
        queue.Signal(&fence, 1)?;
        let start = Instant::now();
        while fence.GetCompletedValue() < 1 {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "AMD clamp fence timed out"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        device.GetDeviceRemovedReason()?;

        let mut mapped = std::ptr::null_mut();
        back.Map(0, None, Some(&mut mapped))?;
        let records = mapped.cast::<[[u32; 3]; N]>().read_unaligned();
        let words = mapped
            .cast::<u8>()
            .add(split_bytes as usize)
            .cast::<[u32; 10]>()
            .read_unaligned();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        eprintln!("AMD clamp readback parts={N} groups={groups} spent={spent}: {records:?}, budget {words:?}");
        let probe = cfg!(feature = "diagnostics");
        assert_eq!(words[3], if probe { groups } else { 0 });
        assert_eq!(words[4], u32::from(probe && groups > N as u32 * PART));
        assert_eq!(words[6], 1);
        Ok((records, words))
    }
}

// Adapted from larpcity/larp via KleynArt's #601. Read the real clamp
// output so a shader regression cannot pass by matching a CPU model.
fn split_on_card(given: [u32; 3]) -> [[u32; 3]; SPLIT as usize] {
    split_on_card_for("2dc364df5d3278b8", given)
}

fn split_on_card_for(hash: &str, given: [u32; 3]) -> [[u32; 3]; SPLIT as usize] {
    use crate::hostmem::Pool;

    let host = host().expect("D3D12 host");
    let (src, data) = host.upload_buffer(Pool::Upload, PART_BYTES).unwrap();
    // SAFETY: the mapped upload buffer holds one dispatch record.
    unsafe { data.cast::<[u32; 3]>().write_unaligned(given) };
    let clamp = host.new_list().unwrap();
    let (dst, at) = bound_split(&clamp, (&src, 0), hash).unwrap();
    clamp.close();
    host.execute(&[&clamp]);

    let back = host.read_back_buffer(Pool::ReadBack, SPLIT_BYTES).unwrap();
    let copy = host.new_list().unwrap();
    // SAFETY: the clamp has completed and both ranges cover SPLIT records.
    unsafe { copy.list.CopyBufferRegion(&back, 0, &dst, at, SPLIT_BYTES) };
    copy.note_gpu_work();
    copy.close();
    host.execute(&[&copy]);
    // SAFETY: execute waits for the copy. Read the mapped records before unmapping.
    let records = unsafe {
        let mut mapped = std::ptr::null_mut();
        back.Map(0, None, Some(&mut mapped)).unwrap();
        let records = mapped.cast::<[[u32; 3]; SPLIT as usize]>().read_unaligned();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        records
    };
    clamp.release();
    copy.release();
    records
}

#[test]
#[ignore = "requires D3D12 to run the clamp and read back its records"]
fn water_resolve_records_preserve_every_group_at_native_4k() {
    for (tiles, expected) in [
        (16_383, [65_532, 0, 0, 0, 0, 0]),
        (16_384, [PART, 1, 0, 0, 0, 0]),
        (240 * 135, [PART, 64_065, 0, 0, 0, 0]),
        (240 * 136, [PART, 65_025, 0, 0, 0, 0]),
    ] {
        let records = split_on_card_for("9a33a94e28209a2f", [4 * tiles, 1, 1]);
        assert_eq!(records, expected.map(|x| [x, 1, 1]));
    }
}

#[test]
#[ignore = "requires D3D12 to run the clamp and read back its records"]
fn the_card_writes_every_group_into_one_part() {
    for (given, expected) in [
        (0, [0, 0, 0, 0, 0, 0]),
        (1, [1, 0, 0, 0, 0, 0]),
        (PART, [PART, 0, 0, 0, 0, 0]),
        (PART + 1, [PART, 1, 0, 0, 0, 0]),
        (131_070, [PART, PART, 0, 0, 0, 0]),
        (131_071, [PART, PART, 1, 0, 0, 0]),
        (16_384 * 8, [PART, PART, 2, 0, 0, 0]),
        (153_920, [PART, PART, 22_850, 0, 0, 0]),
        (3 * PART, [PART, PART, PART, 0, 0, 0]),
        (3 * PART + 1, [PART, PART, PART, 1, 0, 0]),
        (259_200, [PART, PART, PART, 62_595, 0, 0]),
        (262_140, [PART, PART, PART, PART, 0, 0]),
        (262_141, [PART, PART, PART, PART, 1, 0]),
        (345_600, [PART, PART, PART, PART, PART, 17_925]),
        (393_210, [PART; 6]),
        // Beyond capacity the original single-dispatch clamp still applies.
        (393_211, [PART, 0, 0, 0, 0, 0]),
        (u32::MAX, [PART, 0, 0, 0, 0, 0]),
    ] {
        assert_eq!(split_on_card([given, 1, 1]), expected.map(|x| [x, 1, 1]), "{given}");
    }
    // Multi-dimensional dispatches must never opt into the extended X range.
    let mut expected = [[0, 2, 1]; SPLIT as usize];
    expected[0][0] = PART;
    assert_eq!(split_on_card([PART + 1, 2, 1]), expected);
}

#[test]
fn expand_rect_vertices_scales_three_to_six() {
    assert_eq!(expand_rect_vertices(0), 0);
    assert_eq!(expand_rect_vertices(1), 0);
    assert_eq!(expand_rect_vertices(2), 0);
    assert_eq!(expand_rect_vertices(3), 6);
    assert_eq!(expand_rect_vertices(6), 12);
    assert_eq!(expand_rect_vertices(9), 18);
    assert_eq!(expand_rect_vertices(300), 600);
    assert_eq!(expand_rect_vertices(u32::MAX), u32::MAX);
}

#[test]
fn validate_layout_accepts_draw_and_indexed_rect_expand() {
    assert_eq!(validate_layout((0, 16, 4), 0, None), Some(64));
    assert_eq!(validate_layout((1, 20, 4), 4, Some(8)), Some(80));
    assert_eq!(validate_layout((0, 12, 1), 0, None), None);
    assert_eq!(validate_layout((1, 16, 1), 0, None), None);
    assert_eq!(validate_layout((0, 16, 1), 2, None), None);
    assert_eq!(validate_layout((0, 16, 1), 0, Some(2)), None);
}

#[test]
fn indirect_clamp_source_compiles_with_rect_expand() {
    let source = clamp_source(SPLIT);
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the HLSL source and entry strings live through the call.
    let res = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("clamp"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = res {
        let msg = errors.map(|b| {
            // SAFETY: valid D3DBlob memory.
            let slice = unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()) };
            String::from_utf8_lossy(slice).into_owned()
        });
        panic!("indirect SOURCE failed to compile ({e}): {msg:?}");
    }
    assert!(code.is_some());
}
