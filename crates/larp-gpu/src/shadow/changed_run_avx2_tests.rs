use super::changed_runs;

#[test]
fn changed_runs_preserve_boundaries_and_unequal_lengths() {
    for len in [0, 1, 31, 32, 33, 63, 64, 65, 95, 96, 97, 130] {
        let old = vec![42; len + 1];
        for offset in [0, 23, 29, 31, 32, 59, 63, 65, 95] {
            for bits in 0u32..256 {
                let mut now = old[..len].to_vec();
                let mut expected = Vec::new();
                for bit in 0..8 {
                    let pos = offset + bit;
                    if pos < len && bits & (1 << bit) != 0 {
                        now[pos] ^= 17;
                        if let Some((begin, count)) = expected.last_mut()
                            && *begin + *count == pos
                        {
                            *count += 1;
                        } else {
                            expected.push((pos, 1));
                        }
                    }
                }
                assert_eq!(changed_runs(&now, &old), expected);
                assert_eq!(changed_runs(&old, &now), expected);
            }
        }
    }
}

#[test]
fn changed_runs_handle_whole_blocks_and_dense_transitions() {
    let old = vec![0; 65_536];
    let mut now = vec![1; old.len()];
    assert_eq!(changed_runs(&now, &old), [(0, old.len())]);
    for byte in now.iter_mut().skip(1).step_by(2) {
        *byte = 0;
    }
    let expected: Vec<_> = (0..old.len()).step_by(2).map(|offset| (offset, 1)).collect();
    assert_eq!(changed_runs(&now, &old), expected);
    assert!(changed_runs(&old, &old).is_empty());
}

#[cfg(target_arch = "x86_64")]
#[test]
fn changed_runs_avx2_matches_scalar_on_random_buffers() {
    if !std::is_x86_feature_detected!("avx2") {
        return;
    }

    // Fixed seed for reproducible failures. Vary the density of changes so
    // that equal bytes and runs spanning multiple blocks are both common.
    let mut seed = 0x4683_abcd_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as u8
    };
    for len in (0..=129).chain([255, 256, 257, 65_535, 65_536]) {
        for density in [0, 8, 128, 248] {
            let longer = len + 1 + usize::from(next() % 32);
            let was: Vec<_> = (0..longer).map(|_| next()).collect();
            let mut now = was.clone();
            for byte in &mut now {
                if next() < density {
                    *byte ^= next() | 1;
                }
            }
            for (n, m) in [(len, len), (len, longer), (longer, len)] {
                let (now, was) = (&now[..n], &was[..m]);
                let expected = super::changed_runs_scalar(now, was);
                // SAFETY: The runtime check above guarantees AVX2 support.
                let actual = unsafe { super::changed_runs_avx2(now, was) };
                assert_eq!(actual, expected, "now={n}, was={m}, density={density}");
            }
        }
    }
}
