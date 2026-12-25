#[test]
fn decode_and_positions_shaders_compile() {
    use super::{D3DCompile, DECODE, ID3DBlob, PCSTR, POSITIONS, s};

    for (name, src) in [("DECODE", DECODE), ("POSITIONS", POSITIONS)] {
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: static source string and entry/target literals live for the call.
        let res = unsafe {
            D3DCompile(
                src.as_ptr().cast(),
                src.len(),
                PCSTR::null(),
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
        assert!(res.is_ok(), "{name} shader failed to compile: {res:?}");
        let blob = code.expect("compiled DXBC blob");
        // SAFETY: valid COM blob returned by D3DCompile.
        assert!(unsafe { blob.GetBufferSize() } > 0);
    }
}

#[test]
fn decode_and_positions_enforce_bounds_and_nan_sanitize_on_gpu() {
    use super::{DECODE, DECODE_ROOT, POSITIONS, POSITIONS_ROOT, Pass, pass};
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    let Some(host) = crate::host::host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    let decode = pass(&host.device, "test decode", DECODE, &DECODE_ROOT)
        .expect("DECODE PSO");
    let positions = pass(&host.device, "test positions", POSITIONS, &POSITIONS_ROOT)
        .expect("POSITIONS PSO");

    let queue_desc = D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
        ..Default::default()
    };
    // SAFETY: standalone D3D12 objects created on the live host device for this test.
    let (queue, alloc, list, fence): (
        ID3D12CommandQueue,
        ID3D12CommandAllocator,
        ID3D12GraphicsCommandList,
        ID3D12Fence,
    ) = unsafe {
        let q = host.device.CreateCommandQueue(&queue_desc).unwrap();
        let a = host
            .device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap();
        let l: ID3D12GraphicsCommandList = host
            .device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)
            .unwrap();
        l.Close().unwrap();
        let f = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        (q, a, l, f)
    };

    let make_buf = |heap_type: D3D12_HEAP_TYPE,
                    size: u64,
                    flags: D3D12_RESOURCE_FLAGS,
                    state: D3D12_RESOURCE_STATES|
     -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut out: Option<ID3D12Resource> = None;
        // SAFETY: valid buffer creation parameters.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
                .unwrap();
        }
        out.unwrap()
    };

    let mut fence_val = 0u64;
    let mut dispatch = |p: &Pass, srvs: u32, input: &[u8], constants: &[u32], out_len: usize| -> Vec<u8> {
        let in_size = input.len().max(256) as u64;
        let out_size = out_len.max(256) as u64;
        let upload = make_buf(
            D3D12_HEAP_TYPE_UPLOAD,
            in_size,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        );
        let poison = make_buf(
            D3D12_HEAP_TYPE_UPLOAD,
            out_size,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        );
        let output = make_buf(
            D3D12_HEAP_TYPE_DEFAULT,
            out_size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let readback = make_buf(
            D3D12_HEAP_TYPE_READBACK,
            out_size,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        // SAFETY: mapped CPU pointers match buffer sizes; command list submitted and awaited before readback.
        unsafe {
            let mut ptr = std::ptr::null_mut();
            upload.Map(0, None, Some(&mut ptr)).unwrap();
            std::ptr::write_bytes(ptr.cast::<u8>(), 0, in_size as usize);
            std::ptr::copy_nonoverlapping(input.as_ptr(), ptr.cast::<u8>(), input.len());
            upload.Unmap(0, None);

            let mut pptr = std::ptr::null_mut();
            poison.Map(0, None, Some(&mut pptr)).unwrap();
            std::ptr::write_bytes(pptr.cast::<u8>(), 0xEE, out_size as usize);
            poison.Unmap(0, None);

            alloc.Reset().unwrap();
            list.Reset(&alloc, Some(&p.pso)).unwrap();
            list.CopyBufferRegion(&output, 0, &poison, 0, out_size);
            list.ResourceBarrier(&[crate::host::transition(
                &output,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            list.SetComputeRootSignature(&p.root);
            list.SetComputeRoot32BitConstants(
                0,
                constants.len() as u32,
                constants.as_ptr().cast(),
                0,
            );
            for slot in 1..=srvs {
                list.SetComputeRootShaderResourceView(slot, upload.GetGPUVirtualAddress());
            }
            list.SetComputeRootUnorderedAccessView(srvs + 1, output.GetGPUVirtualAddress());
            list.Dispatch(1, 1, 1);
            list.ResourceBarrier(&[crate::host::transition(
                &output,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&readback, 0, &output, 0, out_size);
            list.Close().unwrap();

            let cmd: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
            queue.ExecuteCommandLists(&[Some(cmd)]);
            fence_val += 1;
            queue.Signal(&fence, fence_val).unwrap();
            while fence.GetCompletedValue() < fence_val {
                std::thread::yield_now();
            }

            let mut rptr = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut rptr)).unwrap();
            let mut res = vec![0u8; out_len];
            std::ptr::copy_nonoverlapping(rptr.cast::<u8>(), res.as_mut_ptr(), out_len);
            readback.Unmap(0, None);
            res
        }
    };
    let mut run_pass = |p: &Pass, input: &[u8], constants: &[u32], out_len: usize| {
        dispatch(p, 1, input, constants, out_len)
    };
    let run_decode = |run: &mut dyn FnMut(&Pass, &[u8], &[u32], usize) -> Vec<u8>,
                      ib: &[u8],
                      ib_bytes: u32,
                      bias: u32,
                      triangles: u32,
                      swap: bool,
                      vertex_count: u32|
     -> Vec<u16> {
        let bytes = run(
            &decode,
            ib,
            &[triangles, u32::from(swap), bias, vertex_count, ib_bytes],
            12,
        );
        bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    };

    let pack_tri = |block: u32, c0: u32, c1: u32, c2: u32| -> u32 {
        (block << 21) | (c2 << 14) | (c1 << 7) | c0
    };
    let build_meshlet = |bias: usize,
                         blocks: u32,
                         words: u32,
                         base: u32,
                         tris: &[u32],
                         indices: &[u16]|
     -> (Vec<u8>, u32) {
        let mut buf = vec![0u8; bias];
        buf.extend_from_slice(&blocks.to_le_bytes());
        buf.extend_from_slice(&words.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        // 16-byte block record: dword0 bit14 = base>>16, dword1 low16 = base & 0xFFFF.
        let r0 = ((base >> 16) & 1) << 14;
        let r1 = base & 0xFFFF;
        buf.extend_from_slice(&r0.to_le_bytes());
        buf.extend_from_slice(&r1.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        for &t in tris {
            buf.extend_from_slice(&t.to_le_bytes());
        }
        for &idx in indices {
            buf.extend_from_slice(&idx.to_le_bytes());
        }
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
        let ib_bytes = (buf.len() - bias) as u32;
        // Append non-zero sentinel indices past ib_bytes so an unchecked OOB read
        // would decode non-zero values rather than zeros.
        for sentinel in 1u16..=64 {
            buf.extend_from_slice(&sentinel.to_le_bytes());
        }
        (buf, ib_bytes)
    };

    // 1. Valid 2-triangle decode with bias=4, both unswapped and swapped.
    let tris = [pack_tri(0, 0, 1, 2), pack_tri(0, 1, 2, 3)];
    let (valid_buf, valid_len) = build_meshlet(4, 1, 2, 0, &tris, &[10, 20, 30, 40]);
    assert_eq!(
        run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 50),
        vec![10, 20, 30, 20, 30, 40]
    );
    assert_eq!(
        run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, true, 50),
        vec![30, 20, 10, 40, 30, 20]
    );

    // 2. Hostile header: blocks exceeds ib_bytes.
    let (hostile_blocks, hb_len) = build_meshlet(0, 1000, 2, 0, &tris, &[10, 20, 30, 40]);
    assert_eq!(
        run_decode(&mut run_pass, &hostile_blocks, hb_len, 0, 2, false, 50),
        vec![0; 6]
    );

    // 3. Hostile header: words = u32::MAX (overflows 4 * words without subtraction check).
    let (hostile_overflow, ho_len) =
        build_meshlet(0, 1, u32::MAX, 0, &tris, &[10, 20, 30, 40]);
    assert_eq!(
        run_decode(&mut run_pass, &hostile_overflow, ho_len, 0, 2, false, 50),
        vec![0; 6]
    );

    // 4. Hostile header: words fits u32 multiply but exceeds ib_bytes.
    let (hostile_words, hw_len) = build_meshlet(0, 1, 64, 0, &tris, &[10, 20, 30, 40]);
    assert_eq!(
        run_decode(&mut run_pass, &hostile_words, hw_len, 0, 2, false, 50),
        vec![0; 6]
    );

    // 5. Hostile block base pointing past ib_bytes into trailing sentinel indices.
    let (hostile_base, base_len) = build_meshlet(0, 1, 2, 16, &tris, &[10, 20, 30, 40]);
    assert_eq!(
        run_decode(&mut run_pass, &hostile_base, base_len, 0, 2, false, 50),
        vec![0; 6]
    );

    // 6. Hostile triangle referencing block id >= blocks.
    let bad_id_tris = [pack_tri(1, 0, 1, 2), pack_tri(0, 1, 2, 3)];
    let (bad_id_buf, bad_id_len) = build_meshlet(0, 1, 2, 0, &bad_id_tris, &[10, 20, 30, 40]);
    assert_eq!(
        run_decode(&mut run_pass, &bad_id_buf, bad_id_len, 0, 2, false, 50),
        vec![0, 0, 0, 20, 30, 40]
    );

    // 7. VertexCount guard: index 40 >= 35 turns tri 1 degenerate; vertex_count == 0 turns all degenerate.
    assert_eq!(
        run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 35),
        vec![10, 20, 30, 0, 0, 0]
    );
    assert_eq!(
        run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 0),
        vec![0; 6]
    );

    // 8. Truncated header (ib_bytes < 12).
    assert_eq!(
        run_decode(&mut run_pass, &valid_buf, 8, 4, 2, false, 50),
        vec![0; 6]
    );
    // 9. POSITIONS sanitization: finite passes through; NaN, Inf, and |coord| > 1e10 map to quiet NaN.
    let build_pos = |offset: [f32; 3], scale: [f32; 3]| -> Vec<u8> {
        let mut b = Vec::with_capacity(40);
        for f in offset {
            b.extend_from_slice(&f.to_le_bytes());
        }
        b.extend_from_slice(&2u32.to_le_bytes()); // mode 2: identity xyz
        for f in scale {
            b.extend_from_slice(&f.to_le_bytes());
        }
        b.extend_from_slice(&0u32.to_le_bytes());
        // Vertex 0: q = (1, 1, 1) -> d0 = (1<<8) | 1, d1 = 1<<16.
        b.extend_from_slice(&((1u32 << 8) | 1u32).to_le_bytes());
        b.extend_from_slice(&(1u32 << 16).to_le_bytes());
        b
    };
    let to_u32s = |bytes: Vec<u8>| -> Vec<u32> {
        bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    };
    let ok_pos = to_u32s(run_pass(
        &positions,
        &build_pos([1.0, 2.0, 3.0], [0.5, 0.5, 0.5]),
        &[1, 8, 0, 0],
        12,
    ));
    assert_eq!(
        ok_pos,
        vec![1.5f32.to_bits(), 2.5f32.to_bits(), 3.5f32.to_bits()]
    );
    for bad_offset in [
        [f32::NAN, 0.0, 0.0],
        [0.0, f32::INFINITY, 0.0],
        [0.0, 0.0, -2.0e10],
    ] {
        let out = to_u32s(run_pass(
            &positions,
            &build_pos(bad_offset, [1.0, 1.0, 1.0]),
            &[1, 8, 0, 0],
            12,
        ));
        assert_eq!(out, vec![0x7FC0_0000; 3], "failed to sanitize {bad_offset:?}");
    }

    // TRIANGLES reads the index and vertex streams through aliased root SRVs.
    // The two triangles alternate halfword alignment. Poison the unused fourth
    // component and include an out-of-range index (clamped to the last vertex).
    use super::{TRIANGLES, TRIANGLES_ROOT};
    let triangles = pass(&host.device, "test triangle copies", TRIANGLES, &TRIANGLES_ROOT).expect("TRIANGLES PSO");
    for (format, one) in [(10, 0x3c00u16), (11, 0xffff), (13, 0x7fff)] {
        for (vbias, ibias, index_size) in [(0, 0, 2), (2, 2, 2), (2, 4, 4), (0, 0, 0)] {
            let mut input = [0xa5u8; 96];
            let mut expected = vec![1, 0, 2];
            let order = if index_size == 0 { [0, 1, 2, 3, 4, 5] } else { [6, 4, 5, 4, 65535, 6] };
            for (i, index) in order.into_iter().enumerate() {
                let at = ibias + i * index_size;
                input[at..at + index_size].copy_from_slice(&u32::to_le_bytes(index)[..index_size]);
                for axis in 0..3 {
                    let v = index.min(7) as usize;
                    let on = v & (1 << axis) != 0;
                    let offset = vbias + 8 * v + 2 * axis;
                    let component = if on { one } else { 0 };
                    input[offset..offset + 2].copy_from_slice(&component.to_le_bytes());
                    expected.push(if on { 1.0f32.to_bits() } else { 0 });
                }
            }
            let constants = [
                2, 0, 0, 1, format, 8, 8, vbias as u32, index_size as u32, ibias as u32, 0, 0, 64, 0, 0, 0,
            ];
            let actual = dispatch(&triangles, TRIANGLES_ROOT.srvs, &input, &constants, expected.len() * 4);
            assert_eq!(to_u32s(actual), expected, "format {format}, biases {vbias}/{ibias}, indices {index_size}");
        }
    }
}
