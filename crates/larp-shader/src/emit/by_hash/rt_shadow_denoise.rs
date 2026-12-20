//! RT local shadow denoiser missing `1/9` fix (ported from PengVIn).
//!
//! `CS_DenoiseShadowMaskPoissonDisc` (`0x75e7806f`) and its `Packed` twin
//! (`0xc2ba2d31`) run only when RT local shadows are enabled (e.g. PS5 Pro
//! preset or `rt_local_shadows != low`).
//!
//! Each 8x8 tile is one wave64. After the Poisson disc pass, lanes passing a
//! gate (`tile class > 10`, no penumbra) sum a stride-2 3x3 neighborhood of
//! linear shadow (center + 8 `ds_bpermute` reads, 8 `v_add_f32`) without
//! dividing by 9. Every lane then stores `(penumbra << 6) | u32(sqrt(v) * 63 + 0.5)`
//! into the R8_UINT atlas. A lit sum gives `sqrt(9) * 63 = 189`, overflowing
//! the 6 shadow bits into the 2 penumbra bits and producing banded shadows
//! because readers decode `& 63`.
//!
//! Only the summed lanes execute the last add (the gate's `s_cbranch_execz`
//! lands right after it). Redirecting that add into a 4-dword tail in the
//! `s_code_end` padding behind `s_endpgm` performs `add`, `mul 1/9`, and jumps
//! back — fixing only the gated lanes while leaving every other lane intact.

/// `1.0 / 9.0` as IEEE-754 f32 bits.
const NINTH: u32 = 0x3DE3_8E39;
/// `s_code_end` padding word behind `s_endpgm`.
const CODE_END: u32 = 0xBF9F_0000;

/// FNV-1a 32-bit digest matching PengVIn's `pengvin_shader::spirv::program_id`.
pub(super) fn program_id(code: &[u8]) -> u32 {
    code.iter()
        .fold(0x811c_9dc5u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// `s_branch` from byte offset `at` to byte offset `to`.
const fn branch(at: usize, to: usize) -> u32 {
    0xBF82_0000 | (((to as i32 - (at as i32 + 4)) / 4) as u16 as u32)
}

type Words = [(usize, u32, u32); 5];

const fn words(at: usize, add: u32, tail: usize, mul: u32) -> Words {
    [
        (at, add, branch(at, tail)),
        (tail, CODE_END, add),
        (tail + 4, CODE_END, mul),
        (tail + 8, CODE_END, NINTH),
        (tail + 12, CODE_END, branch(tail + 12, at + 4)),
    ]
}

pub(super) struct Fix {
    pub program: u32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub name: &'static str,
    pub len: usize,
    pub words: Words,
}

pub(super) const FIXES: &[Fix] = &[
    Fix {
        program: 0x75e7_806f,
        name: "CS_DenoiseShadowMaskPoissonDisc_e4fc30f2_Wrapped",
        len: 10_496,
        words: words(0x27a0, 0x0618_2B16, 0x2808, 0x1018_18FF),
    },
    Fix {
        program: 0xc2ba_2d31,
        name: "CS_DenoiseShadowMaskPoissonDiscPacked_e4fc30f2_Wrapped",
        len: 10_624,
        words: words(0x2820, 0x060C_2D18, 0x2888, 0x100C_0CFF),
    },
];

fn word_at(code: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(code[at..at + 4].try_into().expect("four bytes"))
}

/// Returns the matching [`Fix`] if `code` matches its length, FNV-1a id, and
/// all five original words exactly.
pub(super) fn match_fix(code: &[u8]) -> Option<&'static Fix> {
    if !FIXES.iter().any(|f| f.len == code.len()) {
        return None;
    }
    let id = program_id(code);
    let fix = FIXES.iter().find(|f| f.program == id && f.len == code.len())?;
    fix.words
        .iter()
        .all(|&(at, old, _)| word_at(code, at) == old)
        .then_some(fix)
}

/// Applies the `1/9` fix in place when `code` matches one of [`FIXES`].
pub(super) fn apply(code: &mut [u8]) -> Option<&'static Fix> {
    let fix = match_fix(code)?;
    for &(at, _, new) in &fix.words {
        code[at..at + 4].copy_from_slice(&new.to_le_bytes());
    }
    Some(fix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_and_ninth_constant_match_isa() {
        assert_eq!(branch(0x27a0, 0x2808), 0xBF82_0019);
        assert_eq!(branch(0x2814, 0x27a4), 0xBF82_FFE3);
        assert_eq!(branch(0x2820, 0x2888), 0xBF82_0019);
        assert_eq!(branch(0x2894, 0x2824), 0xBF82_FFE3);
        assert_eq!(f32::from_bits(NINTH), 1.0 / 9.0);
    }

    #[test]
    fn words_encode_expected_vop2_add_and_mul() {
        let vop2 = |op: u32, dst: u32, src0: u32, src1: u32| op << 25 | dst << 17 | src1 << 9 | src0;
        for (f, v, a, b) in [(&FIXES[0], 12, 22, 21), (&FIXES[1], 6, 24, 22)] {
            let add = f.words[0].1;
            assert_eq!(add, vop2(3, v, 256 + a, b), "{}", f.name);
            assert_eq!(f.words[1].2, add);
            assert_eq!(f.words[2].2, vop2(8, v, 255, v), "{}", f.name);
        }
    }

    #[test]
    fn rejects_wrong_length_and_modified_words() {
        for f in FIXES {
            let mut code = vec![0u8; f.len];
            for &(at, old, _) in &f.words {
                code[at..at + 4].copy_from_slice(&old.to_le_bytes());
            }
            // Length/word mismatch always returns None (and program_id won't collide).
            assert!(match_fix(&code[..f.len - 4]).is_none());
            assert!(match_fix(&code).is_none());
        }
    }
}
