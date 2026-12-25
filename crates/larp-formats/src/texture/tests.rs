use super::*;

#[test]
fn volume_depth_pitch_must_cover_the_last_active_row() {
    let pixels = [1, 2, 0xcc, 0xcc, 3, 4, 5, 6, 0xcc, 0xcc, 7, 8];
    for swizzle in [Swizzle::LINEAR, Swizzle::SW_4KB_S] {
        let layout = Layout::new(&Desc {
            dimension: Dimension::Tex3d,
            depth: 2,
            width: 2,
            height: 2,
            mips: 2,
            element_bytes: 1,
            block: 1,
            samples: 1,
            swizzle,
        })
        .unwrap();
        let mut tiled = vec![0xaa; layout.size as usize];
        let mut back = [0xcc; 12];
        for pitch in [0, 5] {
            assert_eq!(
                layout.tile(&mut tiled, 0, 0, &pixels, 4, pitch),
                Err(Error::TooSmall)
            );
            assert!(tiled.iter().all(|&b| b == 0xaa));
            assert_eq!(
                layout.detile(&tiled, 0, 0, &mut back, 4, pitch),
                Err(Error::TooSmall)
            );
            assert_eq!(back, [0xcc; 12]);
        }
        // The next slice may start immediately after the last active pixel.
        layout.tile(&mut tiled, 0, 0, &pixels, 4, 6).unwrap();
        layout.detile(&tiled, 0, 0, &mut back, 4, 6).unwrap();
        assert_eq!(back, pixels);
        // Mip 1 has only one slice and needs no depth pitch.
        layout.tile(&mut tiled, 1, 0, &[42], 1, 0).unwrap();
        let mut mip = [0];
        layout.detile(&tiled, 1, 0, &mut mip, 1, 0).unwrap();
        assert_eq!(mip, [42]);
    }
}

fn verify_roundtrip(desc: Desc, mip: u32, slice: u32, extra_pitch: usize) {
    verify_roundtrip_after(desc, mip, slice, extra_pitch, &|| {});
}

fn verify_roundtrip_after(
    desc: Desc,
    mip: u32,
    slice: u32,
    extra_pitch: usize,
    ready: &dyn Fn(),
) {
    let layout = Layout::new(&desc).expect("valid layout");
    let m = &layout.mips[mip as usize];
    let n = desc.element_bytes as usize;
    let row_bytes = m.width as usize * n;
    let row_pitch = row_bytes + extra_pitch;
    let depth_pitch = row_pitch * m.height as usize;

    let mut tiled = vec![0u8; layout.size as usize];
    for (i, b) in tiled.iter_mut().enumerate() {
        *b = ((i.wrapping_mul(131) ^ (i >> 7)) & 0xFF) as u8;
    }
    let mut linear = vec![0xAAu8; depth_pitch * m.depth as usize];
    ready();
    layout
        .detile(&tiled, mip, slice, &mut linear, row_pitch, depth_pitch)
        .expect("detile");

    let step_x = (m.width / 17).max(1);
    let step_y = (m.height / 17).max(1);
    for z in 0..m.depth {
        let z_coord = if desc.dimension == Dimension::Tex3d {
            z
        } else {
            slice
        };
        for y in (0..m.height).step_by(step_y as usize) {
            for x in (0..m.width).step_by(step_x as usize) {
                let off = layout.offset(mip, x, y, z_coord).unwrap() as usize;
                let lin = z as usize * depth_pitch + y as usize * row_pitch + x as usize * n;
                assert_eq!(&linear[lin..lin + n], &tiled[off..off + n]);
            }
        }
    }

    let mut retiled = vec![0u8; layout.size as usize];
    layout
        .tile(&mut retiled, mip, slice, &linear, row_pitch, depth_pitch)
        .expect("tile");
    let mut redetiled = vec![0x55u8; depth_pitch * m.depth as usize];
    layout
        .detile(&retiled, mip, slice, &mut redetiled, row_pitch, depth_pitch)
        .expect("re-detile");
    for z in 0..m.depth as usize {
        for y in 0..m.height as usize {
            let off = z * depth_pitch + y * row_pitch;
            assert_eq!(
                &redetiled[off..off + row_bytes],
                &linear[off..off + row_bytes]
            );
        }
    }
}

#[test]
fn detile_of_a_large_mip_bands_its_tile_rows() {
    for extra_pitch in [0, 64] {
        verify_roundtrip(
            Desc {
                dimension: Dimension::Tex2d,
                width: 2048,
                height: 2048,
                depth: 1,
                mips: 1,
                element_bytes: 4,
                block: 1,
                samples: 1,
                swizzle: Swizzle::SW_64KB_S,
            },
            0,
            0,
            extra_pitch,
        );
    }
}

#[test]
fn detile_of_a_3d_mip_bands_rows_across_its_slices() {
    for extra_pitch in [0, 64] {
        verify_roundtrip(
            Desc {
                dimension: Dimension::Tex3d,
                width: 256,
                height: 256,
                depth: 64,
                mips: 1,
                element_bytes: 4,
                block: 1,
                samples: 1,
                swizzle: Swizzle::SW_64KB_S,
            },
            0,
            0,
            extra_pitch,
        );
    }
}

#[test]
fn detile_helpers_are_bounded_across_callers() {
    let busy = AtomicUsize::new(0);
    let a = Helpers::take(&busy, 3);
    assert_eq!(a.0, 3);
    let b = Helpers::take(&busy, 3);
    assert_eq!(b.0, 0);
    drop(a);
    let c = Helpers::take(&busy, 2);
    let d = Helpers::take(&busy, 3);
    assert_eq!((c.0, d.0), (2, 1));
    drop((b, c, d));
    assert_eq!(busy.load(Ordering::SeqCst), 0);

    let peak = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..2000 {
                    let h = Helpers::take(&busy, 3);
                    peak.fetch_max(busy.load(Ordering::SeqCst), Ordering::SeqCst);
                    drop(h);
                }
            });
        }
    });
    assert!(peak.load(Ordering::SeqCst) <= DETILE_HELPERS);
    assert_eq!(busy.load(Ordering::SeqCst), 0);
}

#[test]
fn large_detiles_at_once_share_the_helpers() {
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|s| {
        for extra_pitch in [0, 64, 0, 64] {
            let start = &start;
            s.spawn(move || {
                verify_roundtrip_after(
                    Desc {
                        dimension: Dimension::Tex2d,
                        width: 2048,
                        height: 2048,
                        depth: 1,
                        mips: 1,
                        element_bytes: 4,
                        block: 1,
                        samples: 1,
                        swizzle: Swizzle::SW_64KB_S,
                    },
                    0,
                    0,
                    extra_pitch,
                    &|| {
                        start.wait();
                    },
                );
            });
        }
    });
}

fn desc(
    dimension: Dimension,
    [width, height, depth]: [u32; 3],
    mips: u32,
    element_bytes: u32,
    block: u32,
    swizzle: Swizzle,
) -> Desc {
    Desc {
        dimension,
        width,
        height,
        depth,
        mips,
        element_bytes,
        block,
        samples: 1,
        swizzle,
    }
}

fn fill_pattern(buf: &mut [u8], seed: u64) {
    let mut x = seed ^ 0x9e37_79b9_7f4a_7c15;
    for chunk in buf.chunks_mut(8) {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        let bytes = x.wrapping_mul(0x2545_f491_4f6c_dd1d).to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
}

fn verify_layout(d: Desc, extra_row_pad: usize) {
    let layout = Layout::new(&d).expect("valid layout");
    assert!(layout.addressable());
    let mut tiled = vec![0u8; layout.size as usize];
    fill_pattern(&mut tiled, 0x1234_5678);
    let bpe = d.element_bytes as usize;
    let slices = if d.dimension == Dimension::Tex3d {
        1
    } else {
        layout.slices
    };

    for mip in 0..d.mips {
        let m = &layout.mips[mip as usize];
        let row_bytes = m.width as usize * bpe;
        let row_pitch = (row_bytes + extra_row_pad).next_multiple_of(256);
        let depth_pitch = row_pitch * m.height as usize;
        let linear_len = depth_pitch * m.depth as usize;
        let mut linear = vec![0xAAu8; linear_len];

        for slice in 0..slices {
            linear.fill(0xAA);
            layout
                .detile(&tiled, mip, slice, &mut linear, row_pitch, depth_pitch)
                .unwrap();
            let mut retiled = vec![0x5Au8; layout.size as usize];
            layout
                .tile(&mut retiled, mip, slice, &linear, row_pitch, depth_pitch)
                .unwrap();

            for z in 0..m.depth {
                let z_arg = if d.dimension == Dimension::Tex3d {
                    z
                } else {
                    slice
                };
                for y in 0..m.height {
                    for x in 0..m.width {
                        let off = layout.offset(mip, x, y, z_arg).unwrap() as usize;
                        let lin =
                            z as usize * depth_pitch + y as usize * row_pitch + x as usize * bpe;
                        assert_eq!(
                            &linear[lin..lin + bpe],
                            &tiled[off..off + bpe],
                            "detile {d:?} m={mip} ({x},{y},{z})"
                        );
                        assert_eq!(
                            &retiled[off..off + bpe],
                            &tiled[off..off + bpe],
                            "tile {d:?} m={mip} ({x},{y},{z})"
                        );
                    }
                }
            }

            // Also verify detile on a truncated buffer of exact `bytes_from(mip)` length.
            let min_bytes = layout.bytes_from(mip) as usize;
            if min_bytes < tiled.len() {
                let mut linear_min = vec![0x55u8; linear_len];
                layout
                    .detile(
                        &tiled[..min_bytes],
                        mip,
                        slice,
                        &mut linear_min,
                        row_pitch,
                        depth_pitch,
                    )
                    .unwrap();
                for z in 0..m.depth {
                    for y in 0..m.height {
                        let row = z as usize * depth_pitch + y as usize * row_pitch;
                        assert_eq!(
                            &linear_min[row..row + row_bytes],
                            &linear[row..row + row_bytes]
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn detile_and_tile_match_offset_across_2d_swizzles_sizes_and_mips() {
    let swizzles = [
        Swizzle::LINEAR,
        Swizzle::SW_256B_S,
        Swizzle::SW_256B_D,
        Swizzle::SW_4KB_S,
        Swizzle::SW_4KB_D,
        Swizzle::SW_64KB_S,
        Swizzle::SW_64KB_D,
    ];
    // Power-of-two, odd, non-block-aligned, partial/multi macro-tiles, and mip tails.
    let shapes: &[(u32, u32, u32, u32)] = &[
        (1, 1, 1, 1),
        (3, 5, 1, 1),
        (13, 7, 1, 4),
        (65, 67, 1, 7),
        (128, 128, 2, 8),
        (260, 132, 1, 5),
    ];
    for swizzle in swizzles {
        for &bpe in &[1u32, 2, 4, 8, 16] {
            let blk = if bpe >= 8 { 4 } else { 1 };
            for &(w, h, depth, mips) in shapes {
                verify_layout(
                    desc(
                        Dimension::Tex2d,
                        [w * blk, h * blk, depth],
                        mips,
                        bpe,
                        blk,
                        swizzle,
                    ),
                    0,
                );
            }
        }
    }
}

#[test]
fn detile_and_tile_match_offset_for_non_minimal_pitch_and_odd_blocks() {
    for swizzle in [
        Swizzle::SW_64KB_S,
        Swizzle::SW_64KB_D,
        Swizzle::SW_4KB_S,
        Swizzle::SW_4KB_D,
    ] {
        for &bpe in &[1u32, 2, 4, 8, 16] {
            verify_layout(
                desc(Dimension::Tex2d, [197, 131, 1], 4, bpe, 1, swizzle),
                512,
            );
        }
    }
}

#[test]
fn odd_bc_mips_accept_the_exact_tiled_prefix() {
    for element_bytes in [8, 16] {
        let d = desc(
            Dimension::Tex2d,
            [517, 269, 1],
            8,
            element_bytes,
            4,
            Swizzle::SW_4KB_D,
        );
        verify_layout(d, 17);

        let layout = Layout::new(&d).unwrap();
        // Test both a standard mip and the first mip sharing the tail.
        for mip in [1, layout.first_tail_mip] {
            let m = &layout.mips[mip as usize];
            let row_pitch = m.width as usize * element_bytes as usize + 5;
            let depth_pitch = row_pitch * m.height as usize;
            let mut linear = vec![0x3C; depth_pitch];
            let tiled_len = layout.bytes_from(mip) as usize;
            assert!(tiled_len < layout.size as usize);
            let mut tiled = vec![0x5A; tiled_len];

            layout.tile(&mut tiled, mip, 0, &linear, row_pitch, depth_pitch).unwrap();
            layout.detile(&tiled, mip, 0, &mut linear, row_pitch, depth_pitch).unwrap();
            assert!(linear.iter().all(|&b| b == 0x3C));

            assert_eq!(
                layout.tile(&mut tiled[..tiled_len - 1], mip, 0, &linear, row_pitch, depth_pitch),
                Err(Error::TooSmall)
            );
            assert_eq!(
                layout.detile(&tiled[..tiled_len - 1], mip, 0, &mut linear, row_pitch, depth_pitch),
                Err(Error::TooSmall)
            );
        }
    }
}

#[test]
fn thick_3d_slabs_repeat_the_whole_mip_chain() {
    let d = desc(Dimension::Tex3d, [128, 128, 64], 8, 4, 1, Swizzle::SW_64KB_S);
    let layout = Layout::new(&d).unwrap();
    assert_eq!(layout.block, [32, 32, 16]);
    assert_eq!(layout.slices, 4);
    assert_eq!(layout.first_tail_mip, 3);
    assert_eq!(layout.mips[2].offset, 64 * 1024);
    assert_eq!(layout.mips[1].offset, 128 * 1024);
    assert_eq!(layout.mips[0].offset, 384 * 1024);
    assert_eq!(layout.slice_size, 1408 * 1024);
    assert_eq!(layout.size, 4 * 1408 * 1024);
    assert_eq!(layout.offset(0, 0, 0, 16).unwrap(), 1792 * 1024);
    assert_eq!(layout.offset(1, 0, 0, 16).unwrap(), 1536 * 1024);
    for mip in layout.first_tail_mip..d.mips {
        let tail = layout.mips[mip as usize].tail.unwrap();
        assert_eq!(layout.offset(mip, 0, 0, 0).unwrap(), u64::from(tail.offset));
    }
    verify_layout(d, 0);
}

// Seed each copy direction independently at the first texel of slab 1.
// A round trip alone also passes when both copies use the wrong stride.
fn check_second_slab_rgba8(layout: &Layout, address: usize) {
    assert_eq!(layout.offset(0, 0, 0, 16).unwrap(), address as u64);
    let row = layout.desc.width as usize * 4;
    let depth = row * layout.desc.height as usize;
    let at = 16 * depth;
    let mut linear = vec![0; depth * layout.desc.depth as usize];
    let mut tiled = vec![0; layout.size as usize];
    tiled[address..address + 4].copy_from_slice(&[1, 2, 3, 4]);
    layout
        .detile(&tiled, 0, 0, &mut linear, row, depth)
        .unwrap();
    assert_eq!(&linear[at..at + 4], &[1, 2, 3, 4]);

    tiled.fill(0);
    linear.fill(0);
    linear[at..at + 4].copy_from_slice(&[5, 6, 7, 8]);
    layout.tile(&mut tiled, 0, 0, &linear, row, depth).unwrap();
    assert_eq!(&tiled[address..address + 4], &[5, 6, 7, 8]);
}

#[test]
fn thick_3d_full_chain_matches_gfx10_slab_addresses() {
    // larpcity/larp#3845. Per 16-slice slab, addrlib places one 64 KiB
    // tail block, one block of mip 1 and four blocks of mip 0.
    let tex = Texture::new(&texture(Dimension::Tex3d, [64, 64, 32], 0, 28)).unwrap();
    let layout = &tex.planes[0].layout;
    assert_eq!(layout.block, [32, 32, 16]);
    assert_eq!(layout.first_tail_mip, 2);
    assert_eq!(layout.slices, 2);
    assert_eq!(layout.slice_size, 0x60000);
    assert_eq!(tex.size, 0xc0000);
    assert_eq!(layout.bytes_from(1), 0xc0000);
    assert_eq!(layout.offset(2, 0, 0, 0).unwrap(), 0x8000);
    assert_eq!(layout.offset(1, 0, 0, 0).unwrap(), 0x10000);
    assert_eq!(layout.offset(0, 0, 0, 0).unwrap(), 0x20000);
    check_second_slab_rgba8(layout, 0x80000);
}

#[test]
fn thick_3d_deep_tail_repeats_in_every_slab() {
    let d = desc(Dimension::Tex3d, [16, 16, 64], 7, 4, 1, Swizzle::SW_64KB_S);
    let layout = Layout::new(&d).unwrap();
    assert_eq!(layout.first_tail_mip, 0);
    assert!(layout.mips.iter().all(|m| m.tail.is_some()));
    assert_eq!(layout.slices, 4);
    assert_eq!(layout.slice_size, 0x10000);
    assert_eq!(layout.size, 0x40000);
    // GFX10 SW_64K_S3 places the first tail mip at x=16 (address bit 15).
    check_second_slab_rgba8(&layout, 0x18000);
    assert_eq!(layout.offset(0, 0, 0, 48).unwrap(), 0x38000);
    verify_layout(d, 0);

    let no_chain = Layout::new(&Desc { mips: 1, ..d }).unwrap();
    assert_eq!(no_chain.size, 4 * 64 * 1024);
    assert_eq!(no_chain.offset(0, 0, 0, 48).unwrap(), 3 * 64 * 1024);
}

#[test]
fn thick_3d_partial_slabs_reserve_whole_chains() {
    for (depth, slabs) in [(8, 1), (17, 2)] {
        let d = desc(
            Dimension::Tex3d,
            [64, 64, depth],
            7,
            4,
            1,
            Swizzle::SW_64KB_S,
        );
        let layout = Layout::new(&d).unwrap();
        assert_eq!(layout.slices, slabs);
        assert_eq!(layout.size, u64::from(slabs) * 0x60000);
        assert_eq!(layout.offset(0, 0, 0, depth), Err(Error::Invalid));
        let last = if depth == 8 { 0x20490 } else { 0x80000 };
        assert_eq!(layout.offset(0, 0, 0, depth - 1).unwrap(), last);

        let single = Layout::new(&Desc { mips: 1, ..d }).unwrap();
        assert_eq!(single.slice_size, 0x40000);
        assert_eq!(single.size, u64::from(slabs) * 0x40000);
        assert_eq!(single.mips[0].depth_pitch, slabs * 16);
    }
}

#[test]
fn thick_3d_bc_blocks_match_gfx10_at_the_far_corner() {
    // Altroo's compiled addrlib case on larpcity/larp#4123. Coordinates
    // are in 16-byte blocks, including the partial blocks at both edges.
    let d = desc(Dimension::Tex3d, [61, 53, 31], 6, 16, 4, Swizzle::SW_64KB_S);
    let layout = Layout::new(&d).unwrap();
    assert_eq!(layout.offset(0, 15, 13, 30).unwrap(), 0x3fee0);
}

#[test]
fn detile_and_tile_match_offset_for_3d_thick_and_1d() {
    for swizzle in [Swizzle::LINEAR, Swizzle::SW_4KB_S, Swizzle::SW_64KB_S] {
        for &bpe in &[1u32, 2, 4, 8, 16] {
            verify_layout(desc(Dimension::Tex3d, [35, 19, 19], 4, bpe, 1, swizzle), 0);
        }
    }
    for swizzle in [
        Swizzle::LINEAR,
        Swizzle::SW_256B_S,
        Swizzle::SW_4KB_S,
        Swizzle::SW_64KB_S,
    ] {
        for &bpe in &[1u32, 4, 16] {
            verify_layout(desc(Dimension::Tex1d, [137, 1, 3], 3, bpe, 1, swizzle), 0);
        }
    }
}

#[test]
fn detile_and_tile_handle_unaligned_slices_and_tight_pitches() {
    let layout = Layout::new(&desc(
        Dimension::Tex2d,
        [133, 71, 1],
        1,
        4,
        1,
        Swizzle::SW_64KB_S,
    ))
    .unwrap();
    let m = &layout.mips[0];
    let row_pitch = m.width as usize * 4 + 3;
    let depth_pitch = row_pitch * m.height as usize;
    let mut tiled_buf = vec![0u8; layout.size as usize + 3];
    fill_pattern(&mut tiled_buf, 0xABCD_EF01);
    let tiled = &tiled_buf[1..1 + layout.size as usize];
    let mut linear_buf = vec![0xEEu8; depth_pitch + 3];
    let linear = &mut linear_buf[1..1 + depth_pitch];
    let mut retiled_buf = vec![0x33u8; layout.size as usize + 3];
    let retiled = &mut retiled_buf[1..1 + layout.size as usize];

    layout
        .detile(tiled, 0, 0, linear, row_pitch, depth_pitch)
        .unwrap();
    layout
        .tile(retiled, 0, 0, linear, row_pitch, depth_pitch)
        .unwrap();
    for y in 0..m.height {
        for x in 0..m.width {
            let off = layout.offset(0, x, y, 0).unwrap() as usize;
            let lin = y as usize * row_pitch + x as usize * 4;
            assert_eq!(&linear[lin..lin + 4], &tiled[off..off + 4]);
            assert_eq!(&retiled[off..off + 4], &tiled[off..off + 4]);
        }
    }
}

#[test]
fn swizzle_tables_select_coalesced_strips_for_all_thin_patterns() {
    for block_idx in 0..3 {
        for elem_log2 in 0..5 {
            assert_eq!(
                SWIZZLE_TABLES[0][elem_log2][block_idx].strip,
                StripKind::Rows4x16
            );
        }
        assert_eq!(SWIZZLE_TABLES[1][0][block_idx].strip, StripKind::SingleRow);
        assert_eq!(SWIZZLE_TABLES[1][1][block_idx].strip, StripKind::Rows4x16);
        assert_eq!(SWIZZLE_TABLES[1][2][block_idx].strip, StripKind::Rows4x16);
        assert_eq!(SWIZZLE_TABLES[1][3][block_idx].strip, StripKind::Rows2x16);
        assert_eq!(SWIZZLE_TABLES[1][4][block_idx].strip, StripKind::Rows2x32);
    }
}

#[test]
fn formats_give_their_element_and_whether_stencil_is_a_plane() {
    let of = |bytes, block, stencil| {
        Some(Format {
            bytes,
            block,
            stencil,
        })
    };
    // R32G32B32A32_FLOAT, R8G8B8A8_UNORM, R8_UNORM, B5G6R5_UNORM.
    assert_eq!(format(2), of(16, 1, false));
    assert_eq!(format(28), of(4, 1, false));
    assert_eq!(format(61), of(1, 1, false));
    assert_eq!(format(85), of(2, 1, false));
    // D32_FLOAT_S8X24_UINT, D24_UNORM_S8_UINT; D32_FLOAT and D16_UNORM
    // have no stencil.
    assert_eq!(format(20), of(4, 1, true));
    assert_eq!(format(45), of(4, 1, true));
    assert_eq!(format(40), of(4, 1, false));
    assert_eq!(format(55), of(2, 1, false));
    // BC1, BC4 in 8-byte blocks; BC3, BC5, BC7 in 16-byte ones.
    assert_eq!(format(71), of(8, 4, false));
    assert_eq!(format(80), of(8, 4, false));
    assert_eq!(format(77), of(16, 4, false));
    assert_eq!(format(83), of(16, 4, false));
    assert_eq!(format(98), of(16, 4, false));
    // UNKNOWN, R32G32B32_FLOAT, R1_UNORM, R8G8_B8G8_UNORM, NV12.
    for dxgi in [0, 6, 66, 68, 103] {
        assert_eq!(format(dxgi), None);
    }
}

fn texture(dimension: Dimension, size: [u32; 3], mips: u32, format: u32) -> TextureDesc {
    TextureDesc {
        dimension,
        width: size[0],
        height: size[1],
        depth_or_array: size[2],
        mips,
        format,
        samples: 1,
        swizzle: Swizzle::SW_64KB_S,
    }
}

#[test]
fn a_stencil_plane_follows_the_depth_plane_at_its_own_alignment() {
    // D24_UNORM_S8_UINT: 4-byte depth in 128x128 blocks, 1-byte stencil
    // in 256x256 ones.
    let d = texture(Dimension::Tex2d, [200, 64, 1], 1, 45);

    let tiled = Texture::new(&d).unwrap();
    let linear = Texture::new(&TextureDesc {
        swizzle: Swizzle::LINEAR,
        ..d
    })
    .unwrap();

    let planes = |t: &Texture| -> Vec<(u64, bool, u32, u64)> {
        t.planes
            .iter()
            .map(|p| {
                (
                    p.offset,
                    p.stencil,
                    p.layout.desc.element_bytes,
                    p.layout.size,
                )
            })
            .collect()
    };
    assert_eq!(
        planes(&tiled),
        [(0, false, 4, 2 << 16), (2 << 16, true, 1, 1 << 16)]
    );
    assert_eq!((tiled.size, tiled.alignment), (3 << 16, 1 << 16));
    // Rows of 256 bytes or a multiple: 200 texels take 1024 and 256.
    assert_eq!(
        planes(&linear),
        [(0, false, 4, 64 * 1024), (64 * 1024, true, 1, 64 * 256)]
    );
    assert_eq!((linear.size, linear.alignment), (64 * 1280, 256));
    // D32_FLOAT is one plane.
    let depth_only = Texture::new(&TextureDesc { format: 40, ..d }).unwrap();
    assert_eq!(planes(&depth_only), [(0, false, 4, 2 << 16)]);
}

#[test]
fn no_mip_count_means_the_full_chain_of_the_largest_side() {
    let mips = |d: TextureDesc| Texture::new(&d).map(|t| t.planes[0].layout.desc.mips);

    assert_eq!(mips(texture(Dimension::Tex2d, [64, 5, 1], 0, 28)), Ok(7));
    assert_eq!(mips(texture(Dimension::Tex2d, [1, 1, 1], 0, 28)), Ok(1));
    assert_eq!(mips(texture(Dimension::Tex2d, [100, 300, 1], 0, 28)), Ok(9));
    // An array's size is no side; a 3D texture's depth is.
    assert_eq!(mips(texture(Dimension::Tex2d, [4, 4, 64], 0, 28)), Ok(3));
    assert_eq!(mips(texture(Dimension::Tex3d, [4, 4, 64], 0, 28)), Ok(7));
    assert_eq!(mips(texture(Dimension::Tex2d, [64, 64, 1], 3, 28)), Ok(3));
    // A format without a layout, and no size.
    assert_eq!(
        mips(texture(Dimension::Tex2d, [64, 64, 1], 1, 6)),
        Err(Error::Invalid)
    );
    assert_eq!(
        mips(texture(Dimension::Tex2d, [0, 64, 1], 0, 28)),
        Err(Error::Invalid)
    );
}

#[test]
fn descriptions_that_make_no_texture_are_refused() {
    let good = desc(Dimension::Tex2d, [64, 64, 1], 1, 4, 1, Swizzle::SW_64KB_S);
    assert!(Layout::new(&good).is_ok());
    let bad = [
        Desc { width: 0, ..good },
        Desc {
            height: MAX_EXTENT + 1,
            ..good
        },
        Desc { depth: 0, ..good },
        Desc { mips: 0, ..good },
        Desc {
            mips: MAX_MIPS + 1,
            ..good
        },
        Desc {
            element_bytes: 3,
            ..good
        },
        Desc {
            element_bytes: 32,
            ..good
        },
        Desc { block: 2, ..good },
        Desc { samples: 3, ..good },
        Desc {
            samples: 16,
            ..good
        },
        // Multisampling is for 2D textures without mips.
        Desc {
            samples: 4,
            mips: 2,
            ..good
        },
        Desc {
            samples: 4,
            dimension: Dimension::Tex3d,
            ..good
        },
        Desc {
            dimension: Dimension::Tex1d,
            ..good
        },
        // No such mode, and one a 3D texture cannot use.
        Desc {
            swizzle: Swizzle(3),
            ..good
        },
        Desc {
            dimension: Dimension::Tex3d,
            swizzle: Swizzle::SW_256B_S,
            ..good
        },
    ];
    for d in bad {
        assert_eq!(Layout::new(&d), Err(Error::Invalid), "{d:?}");
    }
}

#[test]
fn positions_outside_a_mip_and_xor_modes_have_no_offset() {
    let d = desc(Dimension::Tex2d, [64, 32, 2], 3, 4, 1, Swizzle::SW_64KB_S);
    let layout = Layout::new(&d).unwrap();

    assert!(layout.offset(2, 15, 7, 1).is_ok());
    assert_eq!(layout.offset(2, 16, 7, 1), Err(Error::Invalid));
    assert_eq!(layout.offset(2, 15, 8, 1), Err(Error::Invalid));
    assert_eq!(layout.offset(2, 15, 7, 2), Err(Error::Invalid));
    assert_eq!(layout.offset(3, 0, 0, 0), Err(Error::Invalid));
    assert_eq!(
        (layout.subresource_depth(2), layout.subresource_depth(3)),
        (1, 0)
    );

    let xor = Layout::new(&Desc {
        swizzle: Swizzle::SW_64KB_S_X,
        ..d
    })
    .unwrap();
    assert!(!xor.addressable());
    assert_eq!(xor.size, layout.size);
    assert_eq!(xor.offset(0, 0, 0, 0), Err(Error::Unsupported));
    assert_eq!(xor.offset(0, 64, 0, 0), Err(Error::Invalid));
    let mut linear = [0; 64 * 32 * 4];
    let tiled = vec![0; xor.size as usize];
    assert_eq!(
        xor.detile(&tiled, 0, 0, &mut linear, 256, 0),
        Err(Error::Unsupported)
    );
}

#[test]
fn copies_refuse_buffers_and_pitches_too_small_for_the_mip() {
    let d = desc(Dimension::Tex2d, [64, 32, 2], 1, 4, 1, Swizzle::SW_4KB_S);
    let layout = Layout::new(&d).unwrap();
    let mut tiled = vec![0; layout.size as usize];
    let mut linear = vec![0; 256 * 32];

    assert_eq!(layout.detile(&tiled, 0, 1, &mut linear, 256, 0), Ok(()));
    assert_eq!(layout.tile(&mut tiled, 0, 1, &linear, 256, 0), Ok(()));
    // No such mip or slice.
    assert_eq!(
        layout.detile(&tiled, 1, 0, &mut linear, 256, 0),
        Err(Error::Invalid)
    );
    assert_eq!(
        layout.detile(&tiled, 0, 2, &mut linear, 256, 0),
        Err(Error::Invalid)
    );
    // Rows closer than their bytes, and rows that leave the buffer: the
    // last one needs only its own bytes.
    let too_small = Err(Error::TooSmall);
    assert_eq!(layout.detile(&tiled, 0, 0, &mut linear, 255, 0), too_small);
    assert_eq!(layout.detile(&tiled, 0, 0, &mut linear, 257, 0), too_small);
    assert_eq!(
        layout.detile(&tiled, 0, 0, &mut linear, usize::MAX, 0),
        too_small
    );
    let last = 31 * 256 + 255;
    assert_eq!(
        layout.detile(&tiled, 0, 0, &mut linear[..last], 256, 0),
        too_small
    );
    assert_eq!(
        layout.tile(&mut tiled, 0, 0, &linear[..last], 256, 0),
        too_small
    );
    // Tiled memory short of the texture.
    let short = layout.size as usize - 1;
    assert_eq!(
        layout.detile(&tiled[..short], 0, 0, &mut linear, 256, 0),
        too_small
    );
    assert_eq!(
        layout.tile(&mut tiled[..short], 0, 0, &linear, 256, 0),
        too_small
    );
}

#[test]
#[ignore = "benchmark"]
fn texture_detile_tile_throughput() {
    use std::hint::black_box;
    use std::time::Instant;

    let cases: &[(&str, Desc, usize)] = &[
        (
            "4K BC7 SW_64KB_S (16B)",
            desc(Dimension::Tex2d, [4096, 4096, 1], 1, 16, 4, Swizzle::SW_64KB_S),
            32,
        ),
        (
            "4K BC1 SW_64KB_S (8B)",
            desc(Dimension::Tex2d, [4096, 4096, 1], 1, 8, 4, Swizzle::SW_64KB_S),
            64,
        ),
        (
            "2K RGBA8 SW_64KB_S (4B)",
            desc(Dimension::Tex2d, [2048, 2048, 1], 1, 4, 1, Swizzle::SW_64KB_S),
            32,
        ),
        (
            "2K R16 SW_64KB_S (2B)",
            desc(Dimension::Tex2d, [2048, 2048, 1], 1, 2, 1, Swizzle::SW_64KB_S),
            64,
        ),
        (
            "2K R8 SW_64KB_S (1B)",
            desc(Dimension::Tex2d, [2048, 2048, 1], 1, 1, 1, Swizzle::SW_64KB_S),
            64,
        ),
        (
            "4K BC7 SW_64KB_D (16B)",
            desc(Dimension::Tex2d, [4096, 4096, 1], 1, 16, 4, Swizzle::SW_64KB_D),
            32,
        ),
        (
            "2K RGBA8 SW_64KB_D (4B)",
            desc(Dimension::Tex2d, [2048, 2048, 1], 1, 4, 1, Swizzle::SW_64KB_D),
            32,
        ),
        (
            "1K BC7 SW_4KB_S (16B)",
            desc(Dimension::Tex2d, [1024, 1024, 1], 1, 16, 4, Swizzle::SW_4KB_S),
            256,
        ),
    ];

    for &(label, d, iters) in cases {
        let layout = Layout::new(&d).unwrap();
        let m = &layout.mips[0];
        let row_pitch = (m.width as usize * d.element_bytes as usize).next_multiple_of(256);
        let depth_pitch = row_pitch * m.height as usize;
        let bytes = m.width as usize * m.height as usize * d.element_bytes as usize;
        let mut tiled = vec![0u8; layout.size as usize];
        fill_pattern(&mut tiled, 0xCAFE_BABE);
        let mut linear = vec![0u8; depth_pitch];

        layout
            .detile(&tiled, 0, 0, &mut linear, row_pitch, depth_pitch)
            .unwrap();
        let t0 = Instant::now();
        for _ in 0..iters {
            layout
                .detile(
                    black_box(&tiled),
                    0,
                    0,
                    black_box(&mut linear),
                    row_pitch,
                    depth_pitch,
                )
                .unwrap();
        }
        let dt_detile = t0.elapsed();

        layout
            .tile(&mut tiled, 0, 0, &linear, row_pitch, depth_pitch)
            .unwrap();
        let t1 = Instant::now();
        for _ in 0..iters {
            layout
                .tile(
                    black_box(&mut tiled),
                    0,
                    0,
                    black_box(&linear),
                    row_pitch,
                    depth_pitch,
                )
                .unwrap();
        }
        let dt_tile = t1.elapsed();

        let total_gb = (bytes * iters) as f64 / 1e9;
        eprintln!(
            "{label:<25} detile: {:6.2} GB/s ({:6.2} ms/tex) | tile: {:6.2} GB/s ({:6.2} ms/tex)",
            total_gb / dt_detile.as_secs_f64(),
            dt_detile.as_secs_f64() * 1e3 / iters as f64,
            total_gb / dt_tile.as_secs_f64(),
            dt_tile.as_secs_f64() * 1e3 / iters as f64,
        );
    }

    let d = desc(
        Dimension::Tex2d,
        [4096, 4096, 1],
        13,
        16,
        4,
        Swizzle::SW_64KB_S,
    );
    let t2 = Instant::now();
    for _ in 0..100_000 {
        black_box(Layout::new(black_box(&d)).unwrap());
    }
    eprintln!(
        "Layout::new (4K BC7 13m):  {:6.1} ns/call",
        t2.elapsed().as_secs_f64() * 1e9 / 100_000.0
    );
}
