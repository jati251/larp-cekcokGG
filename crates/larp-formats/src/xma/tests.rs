use super::*;

/// Pack `(value, bit_count)` pairs MSB-first for `Bits`.
fn pack_bits(fields: &[(u32, u32)]) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut cur = 0u8;
    let mut used = 0u32;
    let mut total = 0usize;
    for &(val, count) in fields {
        for shift in (0..count).rev() {
            cur = (cur << 1) | (((val >> shift) & 1) as u8);
            used += 1;
            total += 1;
            if used == 8 {
                out.push(cur);
                cur = 0;
                used = 0;
            }
        }
    }
    if used > 0 {
        out.push(cur << (8 - used));
    }
    (out, total)
}

fn subframe_quant_step(quant_fields: &[(u32, u32)]) -> i32 {
    let mut dec = Decoder::new(1, 48_000);
    dec.ch[0].num_subframes = 1;
    dec.ch[0].subframe_len[0] = FRAME_SAMPLES;
    // Subframe header for 1 channel: fill=0, reserved=0, transmit_coefs=1,
    // transmit_num_vec_coeffs=0, followed by the 6-bit step and any extensions.
    let mut fields = vec![(0, 1), (0, 1), (1, 1), (0, 1)];
    fields.extend_from_slice(quant_fields);
    let (data, end) = pack_bits(&fields);
    let mut b = Bits::new(&data, end);
    let _ = dec.subframe(&mut b);
    dec.ch[0].quant_step
}

#[test]
fn quant_step_extension_handles_exact_and_short_bit_boundaries() {
    // Exact 5-bit boundary (b.consumed() + 5 == b.end): step=-32 (0b100000), ext=1.
    assert_eq!(subframe_quant_step(&[(0b10_0000, 6), (1, 5)]), 90 - 32 - 1);
    // Zero bits remaining for extension: must not reuse initial 6-bit step.
    assert_eq!(subframe_quant_step(&[(0b10_0000, 6)]), 90 - 32);
    assert_eq!(subframe_quant_step(&[(0b01_1111, 6)]), 90 + 31);
    // Loop terminates after reading 31 with < 5 bits left: must not double-count 31.
    assert_eq!(
        subframe_quant_step(&[(0b01_1111, 6), (31, 5)]),
        90 + 31 + 31
    );
    assert_eq!(
        subframe_quant_step(&[(0b10_0000, 6), (31, 5), (0, 4)]),
        90 - 32 - 31
    );
    // Multi-chunk extension with extra bits remaining.
    assert_eq!(
        subframe_quant_step(&[(0b10_0000, 6), (31, 5), (5, 5), (0, 8)]),
        90 - 32 - 31 - 5
    );
    assert_eq!(
        subframe_quant_step(&[(0b01_1111, 6), (31, 5), (5, 5), (0, 8)]),
        90 + 31 + 31 + 5
    );
}

#[test]
fn truncated_quant_extension_still_fails_full_decode_and_keeps_timing() {
    // Fixed tile, no gain or trim. The last complete group requests
    // another five bits, but only four remain and there are no coefficients.
    let bits = LENGTH_BITS + 11 + 4 + 6 + 5 + 4;
    let (data, end) = pack_bits(&[
        (bits, LENGTH_BITS), (1, 1), (0, 10), (0b0010, 4), (31, 6), (31, 5), (15, 4),
    ]);
    let mut dec = Decoder::new(1, 48_000);
    let mut out = Vec::new();
    assert!(dec.decode(&data, end, &mut out).is_err());
    assert_eq!(dec.ch[0].quant_step, 152);
    assert_eq!(out, vec![0; FRAME_SAMPLES]);
}

#[test]
fn frame_scratch_crosses_a_skipped_packet_and_reuses_capacity() {
    let mut data = vec![0; 4 * PACKET_BYTES];
    let offset = (PACKET_BITS - HEADER_BITS - 16) as u32;
    data[..4].copy_from_slice(&((1u32 << 26) | (offset << 11) | 1).to_be_bytes());
    data[PACKET_BYTES - 2..PACKET_BYTES].copy_from_slice(&[0, 80]);
    let continuation = 2 * PACKET_BYTES + 4;
    data[continuation..continuation + 3].copy_from_slice(&[0xab, 0xcd, 0xef]);
    let next_packet = 3 * PACKET_BYTES;
    data[next_packet..next_packet + 4]
        .copy_from_slice(&((1u32 << 26) | (8 << 11)).to_be_bytes());
    data[next_packet + 5..next_packet + 7].copy_from_slice(&[0, 32]);

    let mut scratch = Vec::with_capacity(16);
    let capacity = scratch.capacity();
    let first = read_frame_into(&data, PACKET_BITS - 16, &mut scratch).unwrap();
    assert_eq!(first.bits, 40);
    assert_eq!(first.next, Some(3 * PACKET_BITS + HEADER_BITS + 8));
    assert_eq!(scratch, [0, 80, 0xab, 0xcd, 0xef]);
    let second = read_frame_into(&data, first.next.unwrap(), &mut scratch).unwrap();
    assert_eq!(second.bits, 16);
    assert_eq!(second.next, None);
    assert_eq!(scratch, [0, 32]);
    assert_eq!(scratch.capacity(), capacity);
}

#[test]
fn imdct_matches_reversed_dct_iv_for_every_subframe_size() {
    for n in [128, 256, 512] {
        let input: Vec<_> = (0..n).map(|i| ((i * 17) as f32 * 0.031).sin()).collect();
        let mut output = vec![0.0; n];
        let scale = 0.125;
        imdct_half(
            &input,
            &mut output,
            scale,
            Kernels::configured(),
            &mut [[0.0; FRAME_SAMPLES / 2]; 2],
        );
        for (j, &sample) in output.iter().enumerate() {
            let bin = n as f64 - j as f64 - 0.5;
            let expected: f64 = input
                .iter()
                .enumerate()
                .map(|(k, &x)| {
                    let angle = std::f64::consts::PI / n as f64 * (k as f64 + 0.5) * bin;
                    f64::from(x) * angle.cos()
                })
                .sum();
            assert!(
                (sample - expected as f32 * scale).abs() < 1e-5,
                "n={n}, sample={j}"
            );
        }
    }
}

#[test]
fn synthesis_requires_both_cpu_features_and_respects_opt_out() {
    let scalar = Kernels::select(Some("0"));
    let auto = Kernels::select(None);
    assert_eq!(auto, Kernels::select(Some("1")));
    assert_eq!(scalar, Kernels::select(Some(" 0 ")));
    #[cfg(target_arch = "x86_64")]
    assert_eq!(
        auto.uses_avx2_fma(),
        is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma")
    );
    #[cfg(not(target_arch = "x86_64"))]
    assert_eq!(auto, scalar);
    assert_eq!(
        Kernels::configured(),
        Kernels::select(std::env::var("LARP_XMA_SIMD").ok().as_deref())
    );
}

#[test]
fn imdct_agrees_with_scalar_for_audio_and_exceptional_inputs() {
    let mut rng = Rng(0x8f4a_b123);
    for n in [8, 16, 32, 64, 128, 256, 512] {
        let mut input = vec![0.0; n];
        let mut scalar = vec![0.0; n];
        let mut fast = vec![0.0; n];
        for case in 0..40 {
            for (i, x) in input.iter_mut().enumerate() {
                *x = match case {
                    0 => 0.0,
                    1 => -0.0,
                    2 => f32::from_bits(i as u32 + 1),
                    3 => {
                        if i == n / 2 {
                            f32::NAN
                        } else {
                            1.0
                        }
                    }
                    4 => {
                        if i == n - 1 {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    5 => {
                        if i % 2 == 0 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    _ => (rng.next() as i32) as f32 / 65536.0,
                };
            }
            let scale = 2.0 / n as f32 / 32768.0;
            imdct_half(
                &input,
                &mut scalar,
                scale,
                Kernels::select(Some("0")),
                &mut [[0.0; FRAME_SAMPLES / 2]; 2],
            );
            imdct_half(
                &input,
                &mut fast,
                scale,
                Kernels::select(None),
                &mut [[0.0; FRAME_SAMPLES / 2]; 2],
            );
            for (i, (&x, &y)) in scalar.iter().zip(&fast).enumerate() {
                assert!(
                    (x.is_nan() && y.is_nan()) || x.to_bits() == y.to_bits(),
                    "n={n} case={case} sample={i}: {x} ({:#010x}) vs {y} ({:#010x})",
                    x.to_bits(),
                    y.to_bits(),
                );
            }
        }
    }
}

#[test]
fn overlap_matches_scalar_including_unaligned_tails_and_special_values() {
    let mut rng = Rng(0x52ab_1389);
    let edge = [
        0.0,
        -0.0,
        f32::from_bits(1),
        -f32::MIN_POSITIVE,
        f32::NAN,
        f32::INFINITY,
    ];
    for n in (0..=65).chain([127, 128, 129, 255, 256, 511, 512, 513]) {
        let window = sine_window(n + 1);
        for special in [false, true] {
            let mut scalar: Vec<f32> = (0..n + 2)
                .map(|i| {
                    if special {
                        edge[i % edge.len()]
                    } else {
                        rng.next() as i32 as f32 / 1e9
                    }
                })
                .collect();
            let mut fast = scalar.clone();
            window_overlap(&mut scalar[1..=n], &window[1..]);
            Kernels::select(None).window_overlap(&mut fast[1..=n], &window[1..]);
            for (i, (&x, &y)) in scalar.iter().zip(&fast).enumerate() {
                assert!(
                    (x.is_nan() && y.is_nan()) || x.to_bits() == y.to_bits(),
                    "n={n} sample={i}: {x} vs {y}"
                );
            }
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> usize {
        (self.next() % n) as usize
    }
}

/// A frame of a built stream: where it starts, its bits, and where
/// the readers must say the next one starts.
struct Built {
    start: usize,
    bits: usize,
    data: Vec<u8>,
    next: Option<usize>,
}

/// A well-formed stream of `own` packets, each followed by 0-2 packets
/// of another stream: frames of random lengths laid end to end, some
/// crossing packets (and the foreign ones between), some followed by
/// padding to the end of their packet.
fn build_stream(rng: &mut Rng, own: usize) -> (Vec<u8>, Vec<Built>) {
    const PAYLOAD: usize = PACKET_BITS - HEADER_BITS;
    let skips: Vec<usize> = (0..own).map(|_| rng.below(3)).collect();
    let mut at = vec![0usize; own];
    for k in 1..own {
        at[k] = at[k - 1] + 1 + skips[k - 1];
    }
    let total = at[own - 1] + 1 + skips[own - 1];
    // Foreign packets claim frames of their own; no reader may look.
    let mut data = vec![0xffu8; total * PACKET_BYTES];
    for &p in &at {
        data[p * PACKET_BYTES..(p + 1) * PACKET_BYTES].fill(0);
    }
    let bit_at = |k: usize, o: usize| at[k] * PACKET_BITS + HEADER_BITS + o;
    let mut began = vec![0u32; own];
    let mut first = vec![0u32; own];
    let mut frames: Vec<Built> = Vec::new();
    let (mut k, mut o) = (0, 0);
    loop {
        let bits = match rng.below(4) {
            0 => 300 + rng.below(200),
            1 => 16_000 + rng.below(16_000),
            _ => 300 + rng.below(5000),
        };
        if (own - k) * PAYLOAD - o < bits {
            break;
        }
        let start = bit_at(k, o);
        if let Some(previous) = frames.last_mut()
            && previous.next.is_none()
        {
            previous.next = Some(start);
        }
        began[k] += 1;
        let mut frame = vec![0u8; bits.div_ceil(8)];
        for i in 0..bits {
            let bit = if i < LENGTH_BITS as usize {
                (bits >> (LENGTH_BITS as usize - 1 - i)) & 1
            } else {
                rng.below(2)
            } as u8;
            if o == PAYLOAD {
                (k, o) = (k + 1, 0);
            }
            let pos = bit_at(k, o);
            data[pos / 8] |= bit << (7 - pos % 8);
            frame[i / 8] |= bit << (7 - i % 8);
            o += 1;
        }
        if bit_at(k, 0) > start {
            first[k] = o as u32;
        }
        // Padding after the frame: the next one opens the next packet.
        let pad = o == PAYLOAD || began[k] == 63 || rng.below(4) == 0;
        frames.push(Built {
            start,
            bits,
            data: frame,
            next: None,
        });
        if pad {
            (k, o) = (k + 1, 0);
            if k == own {
                break;
            }
        }
    }
    for k in 0..own {
        let header = (began[k] << 26) | (first[k] << 11) | skips[k] as u32;
        data[at[k] * PACKET_BYTES..][..4].copy_from_slice(&header.to_be_bytes());
    }
    (data, frames)
}

#[test]
fn frame_readers_walk_well_formed_streams_alike() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let (mut walked, mut crossings, mut seeks) = (0, 0, 0);
    for _ in 0..40 {
        let (data, frames) = build_stream(&mut rng, 6);
        walked += frames.len();
        let mut scratch = Vec::new();
        let mut cursor = PacketCursor::default();
        for frame in &frames {
            let plain = read_frame_into(&data, frame.start, &mut scratch).unwrap();
            assert_eq!((plain.bits, plain.start), (frame.bits, frame.start));
            assert_eq!(plain.next, frame.next, "frame at {}", frame.start);
            assert_eq!(scratch, frame.data);
            let stepped =
                read_frame_into_with_cursor(&data, frame.start, &mut scratch, &mut cursor)
                    .unwrap();
            assert_eq!((stepped.bits, stepped.next), (frame.bits, frame.next));
            assert_eq!(scratch, frame.data);
            crossings += usize::from(
                frame.start / PACKET_BITS != (frame.start + frame.bits - 1) / PACKET_BITS,
            );
            // Seek back while the cursor still holds the next frame's index.
            if cursor.frame_index.is_some() {
                let mut seek = cursor;
                let sought =
                    read_frame_into_with_cursor(&data, frame.start, &mut scratch, &mut seek)
                        .unwrap();
                assert_eq!((sought.bits, sought.next), (frame.bits, frame.next));
                assert_eq!(scratch, frame.data);
                seeks += 1;
            }
        }
        assert_eq!(cursor, PacketCursor::default());
    }
    assert!(
        walked > 300 && crossings > 40 && seeks > 0,
        "{walked} frames, {crossings} crossings, {seeks} seeks"
    );
}

#[test]
fn frame_readers_refuse_what_is_not_a_frame() {
    assert!(packet(&[0; 3], 0).is_none());
    assert!(packet(&[0; PACKET_BYTES], 1).is_none());
    assert!(packet(&[0; 4], usize::MAX).is_none());
    let header = packet(&[0x0b, 0xff, 0xfd, 0x07], 0).unwrap();
    assert_eq!(
        (header.frames, header.first_frame_bit, header.skip),
        (2, 0x7fff, 7)
    );

    let mut data = vec![0u8; PACKET_BYTES];
    data[..4].copy_from_slice(&(1u32 << 26).to_be_bytes());
    // A length that does not cover its own field, then the padding mark.
    data[4..6].copy_from_slice(&[0, 15 << 1]);
    assert!(read_frame(&data, HEADER_BITS).is_none());
    data[4..6].copy_from_slice(&[0xff, 0xfe]);
    assert!(read_frame(&data, HEADER_BITS).is_none());
    // A frame longer than what is left of the buffer.
    data[4..6].copy_from_slice(&[0x7f, 0xfc]);
    assert!(read_frame(&data, HEADER_BITS).is_none());
    assert!(read_frame(&data, PACKET_BITS).is_none());
    assert!(read_frame(&data, usize::MAX).is_none());
    let mut cursor = PacketCursor {
        expected_bit: Some(HEADER_BITS),
        frame_index: Some(1),
        ..PacketCursor::default()
    };
    let mut scratch = vec![1, 2, 3];
    assert!(read_frame_into_with_cursor(&[], 0, &mut scratch, &mut cursor).is_none());
    assert_eq!(cursor, PacketCursor::default());
}

// The original five-byte lookahead, independent of reservoir state.
fn reference_peek(data: &[u8], pos: usize) -> u32 {
    let mut v = 0u64;
    for i in 0..5 {
        v = v << 8 | u64::from(*data.get(pos / 8 + i).unwrap_or(&0));
    }
    (v << (24 + pos % 8) >> 32) as u32
}

#[test]
fn reservoir_matches_byte_reader_at_every_offset_width_and_tail() {
    let mut rng = Rng(0xb02e_fe43);
    for len in 0..=32 {
        let data: Vec<_> = (0..len).map(|_| rng.next() as u8).collect();
        for pos in 0..=len * 8 + 33 {
            let v = reference_peek(&data, pos);
            for n in 0..=32 {
                let end = (len * 8).saturating_sub(n % 8);
                let mut b = Bits::new(&data, end);
                b.skip(pos);
                assert_eq!(b.peek32(), v);
                assert_eq!(b.consumed(), pos);
                let expected = (u64::from(v) >> (32 - n)) as u32;
                assert_eq!(b.read(n as u32), expected);
                assert_eq!(b.peek32(), reference_peek(&data, pos + n));
                assert_eq!(b.consumed(), pos + n);
                assert_eq!(b.overread(), pos + n > end);
                if n != 0 {
                    let mut signed = Bits::new(&data, end);
                    signed.skip(pos);
                    assert_eq!(signed.signed(n as u32), (v as i32) >> (32 - n));
                }
            }
        }
    }
}

#[test]
fn reservoir_mixed_reads_skips_and_vlc_match_reference_through_eof() {
    let mut rng = Rng(0x10fc_374b);
    for len in 0..256 {
        let data: Vec<_> = (0..len).map(|_| rng.next() as u8).collect();
        let end = rng.below(len * 8 + 9);
        let mut b = Bits::new(&data, end);
        let mut pos = 0;
        while pos < len as usize * 8 + 96 {
            let v = reference_peek(&data, pos);
            match rng.below(5) {
                0 => {
                    assert_eq!(b.bit(), v >> 31 != 0);
                    pos += 1;
                }
                1 => {
                    let n = rng.below(98);
                    b.skip(n);
                    pos += n;
                }
                2 => {
                    // Canonical code ranges in table order, independent
                    // of the primary and secondary lookup tables.
                    let mut limit = 0u64;
                    let &(symbol, width) = SCALE
                        .iter()
                        .find(|&&(_, width)| {
                            limit += 1u64 << (32 - width);
                            u64::from(v) < limit
                        })
                        .unwrap();
                    assert_eq!(codes().scale.read(&mut b), i32::from(symbol) - 60);
                    pos += usize::from(width);
                }
                3 => {
                    let n = 1 + rng.below(32);
                    assert_eq!(b.signed(n as u32), (v as i32) >> (32 - n));
                    pos += n;
                }
                _ => {
                    let n = rng.below(33);
                    assert_eq!(b.read(n as u32), (u64::from(v) >> (32 - n)) as u32);
                    pos += n;
                }
            }
            assert_eq!(b.consumed(), pos);
            assert_eq!(b.overread(), pos > end);
        }
    }
}

#[test]
fn wide_frame_copy_preserves_truncated_packet_prefixes() {
    for shift in 0..8 {
        let mut data = [0xadu8; PACKET_BYTES + 48];
        data[..4].copy_from_slice(&(1u32 << 26).to_be_bytes());
        let start = PACKET_BITS - 128 + shift;
        let bits = 333usize;
        let word = ((bits as u32) << (32 - LENGTH_BITS - shift as u32)).to_be_bytes();
        data[start / 8..start / 8 + 4].copy_from_slice(&word);
        for len in PACKET_BYTES - 16..=data.len() {
            let data = &data[..len];
            let mut cursor = Cursor { data, pos: start };
            let mut expected = Vec::new();
            let has_length = cursor.bits(LENGTH_BITS).is_some();
            cursor.pos = start;
            let complete = has_length
                && (0..bits).step_by(8).all(|at| {
                    let n = (bits - at).min(8) as u32;
                    let Some(v) = cursor.bits(n) else {
                        return false;
                    };
                    expected.push((v << (8 - n)) as u8);
                    true
                });
            let mut actual = Vec::new();
            assert_eq!(
                read_frame_into(data, start, &mut actual).is_some(),
                complete
            );
            assert_eq!(actual, expected, "shift={shift} len={len}");
        }
    }
}

#[test]
fn frame_bit_reader_reads_msb_first_and_zeros_past_the_end() {
    let data = [0b1010_0101, 0xc3, 0xff];
    let mut b = Bits::new(&data, 24);
    assert_eq!(b.read(0), 0);
    assert!(b.bit());
    assert_eq!(b.read(3), 0b010);
    assert_eq!(b.signed(4), 5);
    assert_eq!(b.signed(4), -4);
    assert_eq!(b.read(12), 0x3ff);
    assert!(!b.overread());
    assert_eq!(b.read(32), 0);
    assert_eq!(b.consumed(), 56);
    assert!(b.overread());

    // `ff_wma_get_large_val`: 8, 16, 24 or 31 bits after up to three flags.
    for (bytes, value, used) in [
        ([0x55, 0x80, 0, 0, 0], 0xab, 9),
        ([0xaa, 0xf3, 0x40, 0, 0], 0xabcd, 18),
        ([0xd5, 0x79, 0xbd, 0xe0, 0], 0xabcdef, 27),
        ([0xff, 0xff, 0xff, 0xff, 0xc0], 0x7fff_ffff, 34),
    ] {
        let mut b = Bits::new(&bytes, 40);
        assert_eq!(large_value(&mut b), value);
        assert_eq!(b.consumed(), used);
    }
}

/// Every table is a complete prefix code, and reading a code gives its
/// symbol and takes its length: the codes are handed out in table order,
/// each the next free one of its length.
#[test]
fn code_tables_are_complete_and_read_back() {
    fn check(name: &str, vlc: &Vlc, entries: &[(i32, u8)]) {
        let mut code = 0u64;
        for &(symbol, len) in entries {
            assert!((1..=32).contains(&len), "{name}");
            // The code, then ones: a longer code must not be taken for it.
            let word = code as u32 | (u32::MAX >> 1 >> (len - 1));
            let bytes = word.to_be_bytes();
            let mut b = Bits::new(&bytes, 32);
            assert_eq!(vlc.read(&mut b), symbol, "{name}: code {code:#x}/{len}");
            assert_eq!(
                b.consumed(),
                usize::from(len),
                "{name}: code {code:#x}/{len}"
            );
            code += 1 << (32 - len);
        }
        assert_eq!(code, 1 << 32, "{name}");
    }
    let pairs = |t: &[(u16, u8)], offset: i32| -> Vec<(i32, u8)> {
        t.iter().map(|&(s, l)| (s as i32 + offset, l)).collect()
    };
    let split = |syms: &[u16], lens: &[u8], offset: i32| -> Vec<(i32, u8)> {
        syms.iter()
            .zip(lens)
            .map(|(&s, &l)| (s as i32 + offset, l))
            .collect()
    };
    let codes = codes();
    check("scale", &codes.scale, &pairs(&SCALE, -60));
    check("scale_rl", &codes.scale_rl, &pairs(&SCALE_RL, 0));
    check("coef0", &codes.coef[0], &split(&COEF0_SYMS, &COEF0_LENS, 0));
    check("coef1", &codes.coef[1], &pairs(&COEF1, 0));
    check("vec4", &codes.vec4, &split(&VEC4_SYMS, &VEC4_LENS, -1));
    check("vec2", &codes.vec2, &pairs(&VEC2, -1));
    check("vec1", &codes.vec1, &pairs(&VEC1, 0));
    // What the decoder indexes with a symbol is as long as the alphabet.
    assert!(COEF0_SYMS.iter().all(|&s| usize::from(s) < COEF0_RUN.len()));
    assert!(COEF1.iter().all(|&(s, _)| usize::from(s) < COEF1_RUN.len()));
    assert!(
        SCALE_RL
            .iter()
            .all(|&(s, _)| usize::from(s) < SCALE_RL_RUN.len())
    );
}

#[test]
fn band_layout_tiles_every_subframe_size() {
    for rate in [8_000, 24_000, 32_000, 44_100, 48_000, 96_000] {
        let d = Decoder::new(2, rate);
        for i in 0..BLOCK_SIZES {
            let bands = d.num_sfb[i];
            let offsets = &d.sfb_offsets[i][..=bands];
            assert!((1..MAX_BANDS).contains(&bands), "{rate} Hz, size {i}");
            assert_eq!(offsets[0], 0);
            assert_eq!(offsets[bands], FRAME_SAMPLES >> i);
            assert!(
                offsets.windows(2).all(|w| w[0] < w[1]),
                "{rate} Hz, size {i}"
            );
            for x in 0..BLOCK_SIZES {
                assert!(
                    d.sf_offsets[i][x][..bands]
                        .iter()
                        .all(|&v| v < d.num_sfb[x])
                );
            }
            // A size's bands map onto themselves.
            assert!(d.sf_offsets[i][i][..bands].iter().copied().eq(0..bands));
        }
    }
    assert_eq!(Decoder::new(0, 48_000).channels(), 1);
    assert_eq!(Decoder::new(6, 48_000).channels(), 2);
}

/// The shortest frame there is: one 512-sample subframe per channel
/// with no coefficients.
fn silent_frame(channels: usize) -> (Vec<u8>, usize) {
    // Tiling fixed, no post-processing (stereo), gain 0, no trim; then
    // the subframe: no fill bits, reserved 0, no channel transform
    // (stereo: the bit, then "none"), no channel sends coefficients.
    let body: &[u8] = if channels == 2 {
        &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]
    } else {
        &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    };
    let bits = LENGTH_BITS as usize + body.len();
    let mut data = vec![0u8; bits.div_ceil(8)];
    data[..2].copy_from_slice(&((bits as u16) << 1).to_be_bytes());
    for (i, &bit) in body.iter().enumerate() {
        let pos = LENGTH_BITS as usize + i;
        data[pos / 8] |= bit << (7 - pos % 8);
    }
    (data, bits)
}

#[test]
fn non_silent_xma2_packets_match_scalar_through_flush() {
    // Generated 48 kHz XMA2 packets (zero padding omitted), also
    // decoded with FFmpeg. Each contains 512, 2x256, 4x128 and 512
    // sample tiles, two run-level coefficients per channel per tile,
    // and, for stereo, a mid/side transform across all bands.
    let mono: &[u8] = &[
        0x10, 0x00, 0x01, 0x00, 0x00, 0xad, 0x00, 0x0c, 0x00, 0x03, 0xff, 0xff, 0xf8, 0x62,
        0xb4, 0x03, 0xa6, 0x80, 0x06, 0x00, 0x03, 0xff, 0xff, 0x0c, 0x56, 0x60, 0x02, 0x0e,
        0x2b, 0x40, 0x58, 0x7f, 0x00, 0x18, 0x00, 0x1f, 0xff, 0x86, 0x2b, 0x30, 0x02, 0x0e,
        0x2b, 0x30, 0x04, 0x06, 0x2b, 0x30, 0x06, 0x0e, 0x2b, 0x40, 0x2b, 0x40, 0x03, 0x00,
        0x00, 0xff, 0xff, 0xfe, 0x18, 0xac,
    ];
    let stereo: &[u8] = &[
        0x10, 0x00, 0x01, 0x00, 0x01, 0x23, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x00, 0xff, 0xff,
        0xfe, 0x7f, 0xff, 0xff, 0x0c, 0x56, 0x7d, 0x56, 0x80, 0xca, 0xd0, 0x00, 0x1e, 0x00,
        0x00, 0x00, 0x3f, 0xff, 0xf3, 0xff, 0xff, 0x0c, 0x56, 0x7d, 0x56, 0x1e, 0x00, 0x00,
        0x40, 0x07, 0x15, 0x9b, 0x55, 0xa0, 0x50, 0x3f, 0x80, 0x01, 0xe0, 0x00, 0x00, 0x0f,
        0xff, 0xcf, 0xff, 0xc3, 0x15, 0x9f, 0x55, 0x87, 0x80, 0x00, 0x40, 0x07, 0x15, 0x9b,
        0x55, 0x87, 0x80, 0x00, 0x80, 0x03, 0x15, 0x9f, 0x55, 0x87, 0x80, 0x00, 0xc0, 0x07,
        0x15, 0x9b, 0x55, 0xa0, 0x24, 0x60, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x1f, 0xff, 0xff,
        0xcf, 0xff, 0xff, 0xe1, 0x8a, 0xcf, 0xaa, 0xc0,
    ];
    for (channels, payload) in [(1, mono), (2, stereo)] {
        let mut packet = [0; PACKET_BYTES];
        packet[..payload.len()].copy_from_slice(payload);
        let mut scalar = Decoder::new(channels, 48_000);
        scalar.kernels = Kernels::select(Some("0"));
        let mut fast = scalar.clone();
        fast.kernels = Kernels::select(None);
        let (mut expected, mut actual) = (Vec::new(), Vec::new());
        let mut next = Some(HEADER_BITS);
        for tile in [512, 256, 128, 512] {
            let frame = read_frame(&packet, next.unwrap()).unwrap();
            scalar
                .decode(&frame.data, frame.bits, &mut expected)
                .unwrap();
            fast.decode(&frame.data, frame.bits, &mut actual).unwrap();
            assert_eq!(fast.ch[0].prev_block_len, tile);
            assert_eq!(actual, expected);
            next = frame.next;
        }
        assert_eq!(next, None);
        scalar.flush(&mut expected);
        fast.flush(&mut actual);
        assert_eq!(actual, expected);
        assert_eq!(
            actual.len(),
            channels * (4 * FRAME_SAMPLES + FRAME_SAMPLES / 2)
        );
        assert!(actual.iter().any(|&sample| sample != 0));
        let digest = actual
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .fold(0xcbf29ce484222325u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
            });
        // Full pre-reservoir decode, including overlap and flush.
        assert_eq!(
            digest,
            if channels == 1 {
                0x5ce8a6a69eb88af7
            } else {
                0x1ecd511abd2ac042
            }
        );
        // FFmpeg's first 12 interleaved s16 samples align at sample
        // 576 per channel here, since our decoder retains the lead-in.
        let reference: &[i16] = if channels == 1 {
            &[-33, -31, -29, -27, -25, -24, -22, -20, -18, -17, -15, -13]
        } else {
            &[-77, 11, -73, 11, -69, 11, -66, 11, -62, 11, -58, 11]
        };
        assert_eq!(&actual[576 * channels..][..reference.len()], reference);
    }
}

#[test]
fn decoder_keeps_the_timing_of_silent_and_broken_frames() {
    for channels in [1, 2] {
        let mut d = Decoder::new(channels, 48_000);
        let (data, bits) = silent_frame(channels);
        let mut out = Vec::new();
        assert_eq!(d.decode(&data, bits, &mut out), Ok(()));
        assert_eq!(out, vec![0; FRAME_SAMPLES * channels]);
        // Cut short, the frame is an error and still a frame of silence.
        assert!(d.decode(&data[..2], 16, &mut out).is_err());
        assert!(d.decode(&[], 0, &mut out).is_err());
        assert!(d.decode(&[0xff; 64], 512, &mut out).is_err());
        assert_eq!(out, vec![0; 4 * FRAME_SAMPLES * channels]);
        assert_eq!(d.decode(&data, bits, &mut out), Ok(()));
        d.flush(&mut out);
        assert_eq!(
            out,
            vec![0; (5 * FRAME_SAMPLES + FRAME_SAMPLES / 2) * channels]
        );
    }
}

#[test]
fn pcm_kernels_match_scalar_at_all_half_steps_random_values_and_tails() {
    let mut rng = Rng(0xd7a2_b501);
    let mut values = Vec::new();
    for v in [
        0.0,
        f32::from_bits(1),
        f32::MIN_POSITIVE,
        f32::MAX,
        f32::NAN,
        f32::from_bits(0x7f80_0001),
        f32::INFINITY,
        0.49999997,
        0.5,
        1.0,
        1.5,
        32767.4 / 32768.0,
        32767.6 / 32768.0,
        32768.4 / 32768.0,
        32768.5 / 32768.0,
        32768.6 / 32768.0,
    ] {
        values.extend([v, -v]);
    }
    // Each rounding boundary plus its immediate f32 neighbors.
    for i in 0..32768 {
        let half = ((i as f32 + 0.5) / 32768.0).to_bits();
        for bits in half - 1..=half + 1 {
            let v = f32::from_bits(bits);
            values.extend([v, -v]);
        }
    }
    for _ in 0..100_000 {
        values.push(rng.next() as i32 as f32 / 1073741824.0);
        values.push(f32::from_bits(rng.next() as u32));
    }
    let reversed: Vec<_> = values.iter().rev().copied().collect();
    for kernel in [
        Kernels::select(None),
        #[cfg(target_arch = "x86_64")]
        Kernels::sse2(),
    ] {
        for n in (0..=33).chain([values.len()]) {
            for channels in [1, 2] {
                let mut out = vec![12345; n * channels + 2];
                let right = (channels == 2).then_some(&reversed[..n]);
                kernel.pcm(&values[..n], right, &mut out[1..1 + n * channels]);
                assert_eq!((out[0], out[n * channels + 1]), (12345, 12345));
                for i in 0..n {
                    assert_eq!(out[1 + i * channels], to_i16(values[i]), "{kernel:?} i={i}");
                    if let Some(r) = right {
                        assert_eq!(out[2 + i * channels], to_i16(r[i]), "{kernel:?} i={i}");
                    }
                }
            }
        }
    }
}

#[test]
fn samples_round_and_saturate() {
    assert_eq!(to_i16(0.0), 0);
    assert_eq!(to_i16(1.0), i16::MAX);
    assert_eq!(to_i16(-1.0), i16::MIN);
    assert_eq!(to_i16(1e9), i16::MAX);
    assert_eq!(to_i16(-1e9), i16::MIN);
    assert_eq!(to_i16(1.5 / 32768.0), 2);
    assert_eq!(to_i16(-1.5 / 32768.0), -2);
    assert_eq!(to_i16(f32::NAN), 0);
    assert_eq!(
        [log2(0), log2(1), log2(2), log2(511), log2(512)],
        [0, 0, 1, 8, 9]
    );
}
