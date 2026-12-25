use super::*;
use std::ffi::OsStr;

#[test]
fn all_rcas_and_cas_shader_variants_compile_cleanly() {
    use windows::core::s;
    for filter in [Mode::Rcas, Mode::Cas] {
        for hdr in [false, true] {
            let hlsl = source(filter, hdr, false);
            let bytecode = crate::host::compile(&hlsl, s!("main"), s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("{} (hdr={hdr}, tiled=false) failed to compile: {e}", filter.label()));
            assert!(bytecode.len() > 64, "{} (hdr={hdr}) bytecode unexpectedly tiny", filter.label());
        }
    }

    // The opt-in groupshared 10x10-tile linear HDR RCAS variant compiles
    // cleanly and produces distinct shader bytecode from the default.
    let default_hlsl = source(Mode::Rcas, true, false);
    let tiled_hlsl = source(Mode::Rcas, true, true);
    assert!(default_hlsl.starts_with("#define SHARPEN_HDR 1\n#define SHARPEN_CAS 0\n#define SHARPEN_RCAS_TILE 0\n"));
    assert!(tiled_hlsl.starts_with("#define SHARPEN_HDR 1\n#define SHARPEN_CAS 0\n#define SHARPEN_RCAS_TILE 1\n"));
    let default_bc = crate::host::compile(&default_hlsl, s!("main"), s!("cs_5_1"))
        .expect("default linear HDR RCAS must compile");
    let tiled_bc = crate::host::compile(&tiled_hlsl, s!("main"), s!("cs_5_1"))
        .expect("tiled linear HDR RCAS must compile");
    assert!(tiled_bc.len() > 64, "tiled linear HDR RCAS bytecode unexpectedly tiny");
    assert_ne!(default_bc, tiled_bc, "tiled opt-in must emit a distinct groupshared shader");

    // SDR RCAS and CAS must stay identical even when tile opt-in is passed.
    assert_eq!(source(Mode::Rcas, false, true), source(Mode::Rcas, false, false));
    assert_eq!(source(Mode::Cas, false, true), source(Mode::Cas, false, false));
    assert_eq!(source(Mode::Cas, true, true), source(Mode::Cas, true, false));
}

#[test]
fn rcas_tile_switch_defaults_off_and_gates_only_linear_hdr_rcas() {
    assert!(!rcas_tile_flag_on(None));
    for off in ["", " ", "0", "off", "OFF", "Off", "false", "FALSE", "no", "2", " 0 \r\n", "\toff "] {
        assert!(!rcas_tile_flag_on(Some(OsStr::new(off))), "{off:?} must keep tiled RCAS off");
    }
    for on in ["1", "on", "ON", "On", "true", "TRUE", "True", " 1 ", "\ton\r\n", " true "] {
        assert!(rcas_tile_flag_on(Some(OsStr::new(on))), "{on:?} must enable tiled RCAS");
    }

    for mode in [Mode::Rcas, Mode::Cas] {
        for hdr in [false, true] {
            for opt_in in [false, true] {
                assert_eq!(
                    uses_rcas_tile(mode, hdr, opt_in),
                    mode == Mode::Rcas && hdr && opt_in,
                    "mode={mode:?} hdr={hdr} opt_in={opt_in}"
                );
            }
        }
    }
}

#[test]
fn mode_and_strength_round_trip_and_clamp() {
    assert_eq!(Mode::from_u32(0), Mode::Rcas);
    assert_eq!(Mode::from_u32(1), Mode::Cas);
    assert_eq!(Mode::from_u32(99), Mode::Rcas);
    assert_eq!(Mode::Rcas.index(false), 0);
    assert_eq!(Mode::Rcas.index(true), 1);
    assert_eq!(Mode::Cas.index(false), 2);
    assert_eq!(Mode::Cas.index(true), 3);

    ask(0.35);
    assert!((strength() - 0.35).abs() < 1e-6);
    ask(2.0);
    assert_eq!(strength(), 1.0);
    ask(-1.0);
    assert_eq!(strength(), 0.0);
    ask(f64::NAN);
    assert_eq!(strength(), 0.0);

    ask_mode(1);
    assert_eq!(mode(), Mode::Cas);
    ask_mode(0);
    assert_eq!(mode(), Mode::Rcas);
}

fn hlsl_sanitize(c: [f32; 3]) -> [f32; 3] {
    let f = |v: f32| if v > 0.0 { v.min(65000.0) } else { 0.0 };
    [f(c[0]), f(c[1]), f(c[2])]
}

fn hlsl_max3(v: [f32; 3]) -> f32 {
    v[0].max(v[1].max(v[2]))
}

fn hlsl_to_work_hdr_and_max(raw: [f32; 3]) -> [f32; 4] {
    let c = hlsl_sanitize(raw);
    let m = hlsl_max3(c);
    let tm = (m / (1.0 + m)).sqrt();
    let w = if m > 1e-6 {
        let scale = tm / m;
        [c[0] * scale, c[1] * scale, c[2] * scale]
    } else {
        [0.0, 0.0, 0.0]
    };
    [w[0], w[1], w[2], m]
}

fn hlsl_from_work_hdr(t: [f32; 3], max_linear: f32) -> [f32; 3] {
    let t = [t[0].max(0.0), t[1].max(0.0), t[2].max(0.0)];
    let tm = hlsl_max3(t);
    if tm <= 1e-6 {
        return [0.0, 0.0, 0.0];
    }
    let u = tm.min(0.9999);
    let u2 = u * u;
    let m = (u2 / (1.0 - u2).max(1e-4)).min(max_linear * 1.25 + 0.25);
    let scale = m / tm;
    [t[0] * scale, t[1] * scale, t[2] * scale]
}

fn hlsl_rcas(b: [f32; 3], d: [f32; 3], e: [f32; 3], f: [f32; 3], h: [f32; 3], s: f32) -> [f32; 3] {
    let luma = |c: [f32; 3]| 0.25 * c[0] + 0.5 * c[1] + 0.25 * c[2];
    let (bl, dl, el, fl, hl) = (luma(b), luma(d), luma(e), luma(f), luma(h));
    let mut nz = 0.25 * (bl + dl + fl + hl) - el;
    let max_l = bl.max(dl).max(fl.max(hl)).max(el);
    let min_l = bl.min(dl).min(fl.min(hl)).min(el);
    nz = (nz.abs() * (1.0 / (max_l - min_l).max(1e-5))).clamp(0.0, 1.0);
    nz = -0.5 * nz + 1.0;

    let mut lobe_rgb = [0.0f32; 3];
    for ch in 0..3 {
        let mn4 = b[ch].min(d[ch]).min(f[ch].min(h[ch]));
        let mx4 = b[ch].max(d[ch]).max(f[ch].max(h[ch]));
        let hit_min = mn4.min(e[ch]) * (1.0 / (4.0 * mx4).max(1e-5));
        let hit_max = (1.0 - mx4.max(e[ch])) * (1.0 / (4.0 * mn4 - 4.0).min(-1e-5));
        lobe_rgb[ch] = (-hit_min).max(hit_max);
    }
    let lobe = (-0.1875f32).max(hlsl_max3(lobe_rgb).min(0.0)) * s * nz;
    let inv = 1.0 / (4.0 * lobe + 1.0);
    [
        (lobe * (b[0] + d[0] + f[0] + h[0]) + e[0]) * inv,
        (lobe * (b[1] + d[1] + f[1] + h[1]) + e[1]) * inv,
        (lobe * (b[2] + d[2] + f[2] + h[2]) + e[2]) * inv,
    ]
}

fn make_hdr_pattern(tex_w: usize, tex_h: usize, seed: u32) -> Vec<[f32; 4]> {
    let mut s = seed.wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s
    };
    let special = [
        -3.5f32,
        -0.0,
        0.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        5e-7,
        1e-6,
        1.0001e-6,
        0.05,
        0.18,
        0.75,
        1.0,
        12.5,
        1000.0,
        65000.0,
        90000.0,
    ];
    let mut pixels = Vec::with_capacity(tex_w * tex_h);
    for y in 0..tex_h {
        for x in 0..tex_w {
            let idx = y * tex_w + x;
            let rgb = if idx < special.len() {
                let v = special[idx];
                [v, special[(idx + 5) % special.len()], special[(idx + 11) % special.len()]]
            } else if (x ^ y) & 1 == 0 && (x + y) % 5 == 0 {
                // High-contrast 1px specular impulse to exercise RCAS denoise and peak clamp.
                [250.0, 0.02, 12.0]
            } else {
                let mut c = [0.0f32; 3];
                for ch in &mut c {
                    let u = (next() & 0xFFFF) as f32 / 65535.0;
                    *ch = (u * u * u) * 64.0;
                }
                c
            };
            let alpha = ((next() & 0xFF) as f32 / 255.0) * 2.0 - 0.5;
            pixels.push([rgb[0], rgb[1], rgb[2], alpha]);
        }
    }
    pixels
}

#[test]
fn tiled_hdr_rcas_matches_direct_reference_bit_for_bit_including_odd_edges_and_sync() {
    let sentinel = [0.75f32, 0.25, 0.5, 0.125];
    let cases = [
        (1usize, 1usize, 1usize, 1usize),
        (7, 5, 7, 5),
        (8, 8, 8, 8),
        (9, 7, 9, 7),
        (1, 11, 1, 11),
        (11, 1, 11, 1),
        (13, 17, 13, 17),
        (24, 24, 13, 11), // sub-extent: exercises clamping at (width-1, height-1) and untouched dst border
    ];

    for (case_i, &(tex_w, tex_h, width, height)) in cases.iter().enumerate() {
        let src = make_hdr_pattern(tex_w, tex_h, (case_i as u32) + 1);
        let load_clamped = |px: i32, py: i32| -> [f32; 4] {
            let qx = px.clamp(0, (width as i32 - 1).max(0)) as usize;
            let qy = py.clamp(0, (height as i32 - 1).max(0)) as usize;
            src[qy * tex_w + qx]
        };

        for &strength in &[-0.5f32, 0.0, 0.25, 0.5, 1.0, 1.5] {
            let s = strength.clamp(0.0, 1.0);

            // Direct 5-tap reference pass.
            let mut dst_ref = vec![sentinel; tex_w * tex_h];
            for y in 0..height {
                for x in 0..width {
                    let (ix, iy) = (x as i32, y as i32);
                    let center = load_clamped(ix, iy);
                    let b_lin = hlsl_sanitize([load_clamped(ix, iy - 1)[0], load_clamped(ix, iy - 1)[1], load_clamped(ix, iy - 1)[2]]);
                    let d_lin = hlsl_sanitize([load_clamped(ix - 1, iy)[0], load_clamped(ix - 1, iy)[1], load_clamped(ix - 1, iy)[2]]);
                    let e_lin = hlsl_sanitize([center[0], center[1], center[2]]);
                    let f_lin = hlsl_sanitize([load_clamped(ix + 1, iy)[0], load_clamped(ix + 1, iy)[1], load_clamped(ix + 1, iy)[2]]);
                    let h_lin = hlsl_sanitize([load_clamped(ix, iy + 1)[0], load_clamped(ix, iy + 1)[1], load_clamped(ix, iy + 1)[2]]);

                    let b = hlsl_to_work_hdr_and_max(b_lin);
                    let d = hlsl_to_work_hdr_and_max(d_lin);
                    let e = hlsl_to_work_hdr_and_max(e_lin);
                    let f = hlsl_to_work_hdr_and_max(f_lin);
                    let h = hlsl_to_work_hdr_and_max(h_lin);

                    let max_lin = hlsl_max3(b_lin)
                        .max(hlsl_max3(d_lin))
                        .max(hlsl_max3(f_lin).max(hlsl_max3(h_lin)))
                        .max(hlsl_max3(e_lin));
                    let out = hlsl_rcas(
                        [b[0], b[1], b[2]],
                        [d[0], d[1], d[2]],
                        [e[0], e[1], e[2]],
                        [f[0], f[1], f[2]],
                        [h[0], h[1], h[2]],
                        s,
                    );
                    let lin = hlsl_from_work_hdr(out, max_lin);
                    dst_ref[y * tex_w + x] = [lin[0], lin[1], lin[2], center[3]];
                }
            }

            // Tiled 8x8 workgroup + 10x10 groupshared simulation matching the HLSL shader.
            let mut dst_tiled = vec![sentinel; tex_w * tex_h];
            let groups_x = width.div_ceil(GROUP_DIM as usize);
            let groups_y = height.div_ceil(GROUP_DIM as usize);
            for gy in 0..groups_y {
                for gx in 0..groups_x {
                    let mut tile: [[Option<[f32; 4]>; 10]; 10] = [[None; 10]; 10];
                    let mut writes = [[0u32; 10]; 10];
                    let mut centers = [[0.0f32; 4]; 64];
                    let mut e_taps = [[0.0f32; 4]; 64];
                    let mut synced_threads = 0u32;
                    let origin_x = (gx * 8) as i32;
                    let origin_y = (gy * 8) as i32;

                    // Phase 1: all 64 threads load interior + warp 0 loads 32 halo cells.
                    for gtid_y in 0..8usize {
                        for gtid_x in 0..8usize {
                            let gi = gtid_y * 8 + gtid_x;
                            let center = load_clamped(origin_x + gtid_x as i32, origin_y + gtid_y as i32);
                            let e_tap = hlsl_to_work_hdr_and_max([center[0], center[1], center[2]]);
                            centers[gi] = center;
                            e_taps[gi] = e_tap;
                            tile[gtid_y + 1][gtid_x + 1] = Some(e_tap);
                            writes[gtid_y + 1][gtid_x + 1] += 1;

                            if gi < 32 {
                                let is_vertical = (gi >> 4) & 1;
                                let is_far = (gi >> 3) & 1;
                                let lane = gi & 7;
                                let side = is_far * 9;
                                let (tx, ty) = if is_vertical != 0 { (side, lane + 1) } else { (lane + 1, side) };
                                let halo = load_clamped(origin_x + tx as i32 - 1, origin_y + ty as i32 - 1);
                                tile[ty][tx] = Some(hlsl_to_work_hdr_and_max([halo[0], halo[1], halo[2]]));
                                writes[ty][tx] += 1;
                            }
                            synced_threads += 1;
                        }
                    }

                    // Barrier invariants: full 64-thread participation, zero races, 96 cells filled.
                    assert_eq!(synced_threads, 64, "all 64 threads must reach GroupMemoryBarrierWithGroupSync");
                    for ty in 0..10usize {
                        for tx in 0..10usize {
                            let is_corner = (tx == 0 || tx == 9) && (ty == 0 || ty == 9);
                            assert_eq!(
                                writes[ty][tx],
                                u32::from(!is_corner),
                                "tile[{ty}][{tx}] write count mismatch"
                            );
                        }
                    }

                    // Phase 2: only in-bounds threads filter and store to g_dst.
                    for gtid_y in 0..8usize {
                        for gtid_x in 0..8usize {
                            let tid_x = gx * 8 + gtid_x;
                            let tid_y = gy * 8 + gtid_y;
                            if tid_x >= width || tid_y >= height {
                                continue;
                            }
                            let gi = gtid_y * 8 + gtid_x;
                            let b_tap = tile[gtid_y][gtid_x + 1].expect("top neighbor written before sync");
                            let d_tap = tile[gtid_y + 1][gtid_x].expect("left neighbor written before sync");
                            let e_tap = e_taps[gi];
                            let f_tap = tile[gtid_y + 1][gtid_x + 2].expect("right neighbor written before sync");
                            let h_tap = tile[gtid_y + 2][gtid_x + 1].expect("bottom neighbor written before sync");

                            let max_lin = b_tap[3]
                                .max(d_tap[3])
                                .max(f_tap[3].max(h_tap[3]))
                                .max(e_tap[3]);
                            let out = hlsl_rcas(
                                [b_tap[0], b_tap[1], b_tap[2]],
                                [d_tap[0], d_tap[1], d_tap[2]],
                                [e_tap[0], e_tap[1], e_tap[2]],
                                [f_tap[0], f_tap[1], f_tap[2]],
                                [h_tap[0], h_tap[1], h_tap[2]],
                                s,
                            );
                            let lin = hlsl_from_work_hdr(out, max_lin);
                            dst_tiled[tid_y * tex_w + tid_x] = [lin[0], lin[1], lin[2], centers[gi][3]];
                        }
                    }
                }
            }

            for y in 0..tex_h {
                for x in 0..tex_w {
                    let idx = y * tex_w + x;
                    assert_eq!(
                        dst_tiled[idx].map(f32::to_bits),
                        dst_ref[idx].map(f32::to_bits),
                        "mismatch at ({x},{y}) for tex={tex_w}x{tex_h} extent={width}x{height} strength={strength}"
                    );
                    if x >= width || y >= height {
                        assert_eq!(
                            dst_tiled[idx].map(f32::to_bits),
                            sentinel.map(f32::to_bits),
                            "out-of-extent pixel ({x},{y}) modified for tex={tex_w}x{tex_h} extent={width}x{height}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "requires a D3D12 device"]
fn gpu_tiled_hdr_rcas_matches_default_byte_for_byte() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    fn make_resource(
        device: &ID3D12Device,
        heap_type: D3D12_HEAP_TYPE,
        desc: &D3D12_RESOURCE_DESC,
        state: D3D12_RESOURCE_STATES,
    ) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
        let mut out = None;
        // SAFETY: valid heap and resource descriptions; `out` receives the created COM pointer.
        unsafe {
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut out)
        }
        .expect("committed resource");
        out.expect("created resource")
    }

    fn make_buffer(
        device: &ID3D12Device,
        heap_type: D3D12_HEAP_TYPE,
        size: u64,
        state: D3D12_RESOURCE_STATES,
    ) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(256),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        make_resource(device, heap_type, &desc, state)
    }

    fn copy_loc(
        resource: &ID3D12Resource,
        footprint: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    ) -> D3D12_TEXTURE_COPY_LOCATION {
        let (kind, location) = match footprint {
            Some(fp) => (
                D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: fp },
            ),
            None => (
                D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            ),
        };
        D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: borrows the live COM resource through command recording.
            pResource: unsafe { std::mem::transmute_copy(resource) },
            Type: kind,
            Anonymous: location,
        }
    }

    fn fill_rows(format: DXGI_FORMAT, tex_w: usize, tex_h: usize, row_pitch: usize, seed: u32) -> (Vec<u8>, Vec<u8>) {
        let total = row_pitch * tex_h;
        let mut src = vec![0u8; total];
        let mut sentinel = vec![0u8; total];
        match format {
            DXGI_FORMAT_R32G32B32A32_FLOAT => {
                let pixels = make_hdr_pattern(tex_w, tex_h, seed);
                let sent_px = [0.75f32, 0.25, 0.5, 0.125];
                for y in 0..tex_h {
                    for x in 0..tex_w {
                        let off = y * row_pitch + x * 16;
                        for (c, v) in pixels[y * tex_w + x].iter().enumerate() {
                            src[off + c * 4..off + c * 4 + 4].copy_from_slice(&v.to_le_bytes());
                        }
                        for (c, v) in sent_px.iter().enumerate() {
                            sentinel[off + c * 4..off + c * 4 + 4].copy_from_slice(&v.to_le_bytes());
                        }
                    }
                }
            }
            DXGI_FORMAT_R16G16B16A16_FLOAT => {
                let special_f16: [u16; 12] = [
                    0x0000, // +0.0
                    0x8000, // -0.0
                    0xBC00, // -1.0
                    0x0001, // smallest subnormal
                    0x3400, // 0.25
                    0x3C00, // 1.0
                    0x4900, // 10.0
                    0x63D0, // 1000.0
                    0x7BFF, // 65504.0
                    0x7C00, // +Inf
                    0xFC00, // -Inf
                    0x7E00, // NaN
                ];
                let finite_alpha: [u16; 4] = [0x0000, 0x3800, 0x3C00, 0x4000];
                let mut s = seed.wrapping_mul(0x9E37_79B9) ^ 0x517C_C1B7;
                let mut next = || {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    s
                };
                let sent_px: [u16; 4] = [0x3A00, 0x3400, 0x3800, 0x3C00];
                for y in 0..tex_h {
                    for x in 0..tex_w {
                        let idx = y * tex_w + x;
                        let off = y * row_pitch + x * 8;
                        let px = if idx < special_f16.len() {
                            [
                                special_f16[idx],
                                special_f16[(idx + 3) % special_f16.len()],
                                special_f16[(idx + 7) % special_f16.len()],
                                finite_alpha[idx % finite_alpha.len()],
                            ]
                        } else {
                            // Biased positive finite half-floats (exponent 0..29).
                            let mut h = [0u16; 4];
                            for ch in 0..3 {
                                let r = next();
                                let exp = (r % 30) as u16;
                                let mant = ((r >> 8) & 0x03FF) as u16;
                                h[ch] = (exp << 10) | mant;
                            }
                            h[3] = finite_alpha[(next() as usize) % finite_alpha.len()];
                            h
                        };
                        for (c, v) in px.iter().enumerate() {
                            src[off + c * 2..off + c * 2 + 2].copy_from_slice(&v.to_le_bytes());
                        }
                        for (c, v) in sent_px.iter().enumerate() {
                            sentinel[off + c * 2..off + c * 2 + 2].copy_from_slice(&v.to_le_bytes());
                        }
                    }
                }
            }
            DXGI_FORMAT_R11G11B10_FLOAT => {
                let mut s = seed.wrapping_mul(0x9E37_79B9) ^ 0x243F_6A88;
                let mut next = || {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    s
                };
                let sent_word: u32 = (14 << 6) | ((14 << 6) << 11) | ((14 << 5) << 22);
                for y in 0..tex_h {
                    for x in 0..tex_w {
                        let off = y * row_pitch + x * 4;
                        let r_bits = ((next() % 31) << 6) | (next() & 0x3F);
                        let g_bits = ((next() % 31) << 6) | (next() & 0x3F);
                        let b_bits = ((next() % 31) << 5) | (next() & 0x1F);
                        let word = r_bits | (g_bits << 11) | (b_bits << 22);
                        src[off..off + 4].copy_from_slice(&word.to_le_bytes());
                        sentinel[off..off + 4].copy_from_slice(&sent_word.to_le_bytes());
                    }
                }
            }
            DXGI_FORMAT_R8G8B8A8_UNORM => {
                let mut s = seed.wrapping_mul(0x9E37_79B9) ^ 0x1337_BEEF;
                let mut next = || {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    s
                };
                for y in 0..tex_h {
                    for x in 0..tex_w {
                        let off = y * row_pitch + x * 4;
                        src[off..off + 4].copy_from_slice(&next().to_le_bytes());
                        sentinel[off..off + 4].copy_from_slice(&[0xC0, 0x40, 0x80, 0xFF]);
                    }
                }
            }
            other => panic!("unsupported test format {}", other.0),
        }
        (src, sentinel)
    }

    // SAFETY: all D3D12 COM objects, buffers, and descriptors live until the GPU fence completes.
    unsafe {
        // The host enables the debug layer before creating its device.
        // Enabling it here would invalidate devices used by other tests.
        let device: ID3D12Device = crate::host::host().expect("D3D12 host").device.cast().unwrap();
        let messages: Option<ID3D12InfoQueue> = device.cast().ok();
        let mut first = messages.as_ref().map_or(0, |q| q.GetNumStoredMessages());

        let pass = Pass::new(&device).expect("sharpen pass");
        let pso_hdr_ref = pass.make_with(&device, Mode::Rcas, true, false).expect("default HDR RCAS PSO");
        let pso_hdr_tiled = pass.make_with(&device, Mode::Rcas, true, true).expect("tiled HDR RCAS PSO");
        let pso_sdr_ref = pass.make_with(&device, Mode::Rcas, false, false).expect("default SDR RCAS PSO");
        let pso_sdr_opt = pass.make_with(&device, Mode::Rcas, false, true).expect("opt-in SDR RCAS PSO");

        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .expect("command queue");
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
        let event = CreateEventW(None, false, false, None).expect("fence event");
        let mut fence_value = 0u64;

        struct Case {
            format: DXGI_FORMAT,
            bpp: usize,
            hdr: bool,
            tex_w: u32,
            tex_h: u32,
            width: u32,
            height: u32,
            strength: f32,
        }

        let cases = [
            // Full 32-bit float parity across odd edges, 1x1, sub-extent clamping, and strength bounds.
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 1, tex_h: 1, width: 1, height: 1, strength: 0.75 },
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 7, tex_h: 5, width: 7, height: 5, strength: 0.5 },
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 8, tex_h: 8, width: 8, height: 8, strength: 1.0 },
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 9, tex_h: 7, width: 9, height: 7, strength: 0.35 },
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 13, tex_h: 19, width: 13, height: 19, strength: 0.8 },
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 65, tex_h: 33, width: 65, height: 33, strength: 0.6 },
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 24, tex_h: 24, width: 13, height: 11, strength: 0.75 },
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 17, tex_h: 13, width: 17, height: 13, strength: 0.0 },
            Case { format: DXGI_FORMAT_R32G32B32A32_FLOAT, bpp: 16, hdr: true, tex_w: 17, tex_h: 13, width: 17, height: 13, strength: 1.5 },
            // Primary runtime HDR output format (R16G16B16A16_FLOAT).
            Case { format: DXGI_FORMAT_R16G16B16A16_FLOAT, bpp: 8, hdr: true, tex_w: 1, tex_h: 1, width: 1, height: 1, strength: 0.75 },
            Case { format: DXGI_FORMAT_R16G16B16A16_FLOAT, bpp: 8, hdr: true, tex_w: 9, tex_h: 7, width: 9, height: 7, strength: 0.5 },
            Case { format: DXGI_FORMAT_R16G16B16A16_FLOAT, bpp: 8, hdr: true, tex_w: 24, tex_h: 24, width: 13, height: 11, strength: 0.85 },
            Case { format: DXGI_FORMAT_R16G16B16A16_FLOAT, bpp: 8, hdr: true, tex_w: 65, tex_h: 33, width: 65, height: 33, strength: 1.0 },
            // Packed HDR format (R11G11B10_FLOAT).
            Case { format: DXGI_FORMAT_R11G11B10_FLOAT, bpp: 4, hdr: true, tex_w: 24, tex_h: 24, width: 15, height: 9, strength: 0.9 },
            // SDR RCAS parity when tile opt-in is requested.
            Case { format: DXGI_FORMAT_R8G8B8A8_UNORM, bpp: 4, hdr: false, tex_w: 24, tex_h: 24, width: 13, height: 11, strength: 0.65 },
        ];

        let mut ran_hdr_f32 = false;
        let mut ran_hdr_f16 = false;

        for (case_i, c) in cases.iter().enumerate() {
            if !usable(&device, c.format) {
                continue;
            }
            if c.format == DXGI_FORMAT_R32G32B32A32_FLOAT {
                ran_hdr_f32 = true;
            }
            if c.format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                ran_hdr_f16 = true;
            }

            let tex_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(c.tex_w),
                Height: c.tex_h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: c.format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut total_bytes = 0u64;
            device.GetCopyableFootprints(&tex_desc, 0, 1, 0, Some(&mut footprint), None, None, Some(&mut total_bytes));
            let row_pitch = footprint.Footprint.RowPitch as usize;
            let row_bytes = c.tex_w as usize * c.bpp;
            let buf_bytes = (row_pitch * c.tex_h as usize).max(total_bytes as usize);

            let (src_bytes, sentinel_bytes) = fill_rows(c.format, c.tex_w as usize, c.tex_h as usize, row_pitch, (case_i as u32) + 1);

            let src_tex = make_resource(&device, D3D12_HEAP_TYPE_DEFAULT, &tex_desc, D3D12_RESOURCE_STATE_COPY_DEST);
            let dst_ref = make_resource(&device, D3D12_HEAP_TYPE_DEFAULT, &tex_desc, D3D12_RESOURCE_STATE_COPY_DEST);
            let dst_tiled = make_resource(&device, D3D12_HEAP_TYPE_DEFAULT, &tex_desc, D3D12_RESOURCE_STATE_COPY_DEST);
            let upload_src = make_buffer(&device, D3D12_HEAP_TYPE_UPLOAD, buf_bytes as u64, D3D12_RESOURCE_STATE_GENERIC_READ);
            let upload_sent = make_buffer(&device, D3D12_HEAP_TYPE_UPLOAD, buf_bytes as u64, D3D12_RESOURCE_STATE_GENERIC_READ);
            let readback_ref = make_buffer(&device, D3D12_HEAP_TYPE_READBACK, buf_bytes as u64, D3D12_RESOURCE_STATE_COPY_DEST);
            let readback_tiled = make_buffer(&device, D3D12_HEAP_TYPE_READBACK, buf_bytes as u64, D3D12_RESOURCE_STATE_COPY_DEST);

            let mut ptr = std::ptr::null_mut();
            upload_src.Map(0, None, Some(&mut ptr)).expect("map src upload");
            std::ptr::copy_nonoverlapping(src_bytes.as_ptr(), ptr.cast::<u8>(), src_bytes.len());
            upload_src.Unmap(0, None);

            let mut ptr = std::ptr::null_mut();
            upload_sent.Map(0, None, Some(&mut ptr)).expect("map sentinel upload");
            std::ptr::copy_nonoverlapping(sentinel_bytes.as_ptr(), ptr.cast::<u8>(), sentinel_bytes.len());
            upload_sent.Unmap(0, None);

            let cpu = |slot: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + (slot * pass.step) as usize };
            let gpu = |slot: u32| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) };
            let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: c.format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: c.format,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
                },
            };
            device.CreateShaderResourceView(&src_tex, Some(&srv_desc), cpu(0));
            device.CreateUnorderedAccessView(&dst_ref, None::<&ID3D12Resource>, Some(&uav_desc), cpu(1));
            device.CreateShaderResourceView(&src_tex, Some(&srv_desc), cpu(2));
            device.CreateUnorderedAccessView(&dst_tiled, None::<&ID3D12Resource>, Some(&uav_desc), cpu(3));

            let alloc: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .expect("command allocator");
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .expect("command list");

            list.CopyTextureRegion(&copy_loc(&src_tex, None), 0, 0, 0, &copy_loc(&upload_src, Some(footprint)), None);
            list.CopyTextureRegion(&copy_loc(&dst_ref, None), 0, 0, 0, &copy_loc(&upload_sent, Some(footprint)), None);
            list.CopyTextureRegion(&copy_loc(&dst_tiled, None), 0, 0, 0, &copy_loc(&upload_sent, Some(footprint)), None);
            list.ResourceBarrier(&[
                crate::host::transition(&src_tex, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                crate::host::transition(&dst_ref, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                crate::host::transition(&dst_tiled, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            ]);

            let params = Params { width: c.width, height: c.height, strength: c.strength, _pad: 0 };
            let (pso_a, pso_b) = if c.hdr { (&pso_hdr_ref, &pso_hdr_tiled) } else { (&pso_sdr_ref, &pso_sdr_opt) };
            list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
            list.SetComputeRootSignature(&pass.root);
            list.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const params).cast(), 0);

            list.SetPipelineState(pso_a);
            list.SetComputeRootDescriptorTable(1, gpu(0));
            list.Dispatch(c.width.div_ceil(GROUP_DIM), c.height.div_ceil(GROUP_DIM), 1);

            list.SetPipelineState(pso_b);
            list.SetComputeRootDescriptorTable(1, gpu(2));
            list.Dispatch(c.width.div_ceil(GROUP_DIM), c.height.div_ceil(GROUP_DIM), 1);

            list.ResourceBarrier(&[
                crate::host::transition(&dst_ref, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
                crate::host::transition(&dst_tiled, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
            ]);
            list.CopyTextureRegion(&copy_loc(&readback_ref, Some(footprint)), 0, 0, 0, &copy_loc(&dst_ref, None), None);
            list.CopyTextureRegion(&copy_loc(&readback_tiled, Some(footprint)), 0, 0, 0, &copy_loc(&dst_tiled, None), None);
            list.Close().expect("close list");

            queue.ExecuteCommandLists(&[Some(list.cast().expect("command list"))]);
            fence_value += 1;
            queue.Signal(&fence, fence_value).expect("signal fence");
            fence.SetEventOnCompletion(fence_value, event).expect("set fence event");
            let _ = WaitForSingleObject(event, INFINITE);

            let mut ref_ptr = std::ptr::null_mut();
            let mut tiled_ptr = std::ptr::null_mut();
            readback_ref.Map(0, None, Some(&mut ref_ptr)).expect("map ref readback");
            readback_tiled.Map(0, None, Some(&mut tiled_ptr)).expect("map tiled readback");
            let ref_bytes = std::slice::from_raw_parts(ref_ptr.cast::<u8>(), buf_bytes);
            let tiled_bytes = std::slice::from_raw_parts(tiled_ptr.cast::<u8>(), buf_bytes);

            for y in 0..c.tex_h as usize {
                let start = y * row_pitch;
                let end = start + row_bytes;
                assert_eq!(
                    &tiled_bytes[start..end],
                    &ref_bytes[start..end],
                    "GPU byte mismatch on row {y} (format={} hdr={} tex={}x{} extent={}x{} strength={})",
                    c.format.0,
                    c.hdr,
                    c.tex_w,
                    c.tex_h,
                    c.width,
                    c.height,
                    c.strength
                );
                if y >= c.height as usize {
                    assert_eq!(
                        &tiled_bytes[start..end],
                        &sentinel_bytes[start..end],
                        "GPU tiled shader modified out-of-extent row {y} (tex={}x{} extent={}x{})",
                        c.tex_w,
                        c.tex_h,
                        c.width,
                        c.height
                    );
                } else if c.width < c.tex_w {
                    let tail_start = start + c.width as usize * c.bpp;
                    assert_eq!(
                        &tiled_bytes[tail_start..end],
                        &sentinel_bytes[tail_start..end],
                        "GPU tiled shader modified out-of-extent columns on row {y} (tex={}x{} extent={}x{})",
                        c.tex_w,
                        c.tex_h,
                        c.width,
                        c.height
                    );
                }
            }

            readback_ref.Unmap(0, None);
            readback_tiled.Unmap(0, None);

            if let Some(messages) = &messages {
                let mut errors = Vec::new();
                let end = messages.GetNumStoredMessages();
                for i in first..end {
                    let mut size = 0;
                    if messages.GetMessage(i, None, &mut size).is_err() || size == 0 {
                        continue;
                    }
                    let mut storage = vec![0u64; size.div_ceil(8)];
                    let message = storage.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    if messages.GetMessage(i, Some(message), &mut size).is_ok()
                        && (*message).Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0
                    {
                        let text = std::slice::from_raw_parts(
                            (*message).pDescription,
                            (*message).DescriptionByteLength,
                        );
                        errors.push(String::from_utf8_lossy(text).into_owned());
                    }
                }
                assert!(
                    errors.is_empty(),
                    "D3D12 debug errors (format={} extent={}x{}): {errors:?}",
                    c.format.0,
                    c.width,
                    c.height
                );
                first = end;
            }
        }

        let _ = CloseHandle(event);
        assert!(ran_hdr_f32 && ran_hdr_f16, "mandatory HDR float formats must be tested on D3D12");
    }
}
