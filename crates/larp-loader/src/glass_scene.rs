//! Underwater glass quarter-size scene copy fix (ported from PengVIn, #2158).
//!
//! When the camera is under water, the title draws glass a second time after
//! water. The set-up of that pass binds the quarter-size copy of the scene
//! made for it, then tests the pass type and overwrites the copy with its
//! black default. Glass then leaves what is behind it times `(1 - alpha)`,
//! turning opaque glass black.
//!
//! Replacing the 8-byte pass-type test at `+0x205046` with one that also reads
//! the set-up's quarter-copy flag (`dil`) keeps the copy bound for that pass
//! while preserving the title's behavior for every other caller.

use crate::detour::{DetourError, patch};

/// Retail title build verified for this site.
pub const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// `mov eax, esi; or eax, 0x20; cmp eax, 0x2B` before `je 0x20533E`.
const DEFAULT_TEST_RVA: usize = 0x20_5046;
const DEFAULT_TEST_OLD: [u8; 8] = [0x89, 0xF0, 0x83, 0xC8, 0x20, 0x83, 0xF8, 0x2B];

/// `lea eax, [rsi-0xB]; and al, 0xDF; or al, dil`:
/// zero (for the `je` after it) when `esi` is `0xB` or `0x2B` and `dil` is 0.
const DEFAULT_TEST_NEW: [u8; 8] = [0x8D, 0x46, 0xF5, 0x24, 0xDF, 0x40, 0x08, 0xF8];

/// Applies the underwater glass scene-copy fix if `blake3_hex` matches the
/// supported build and the site bytes match exactly.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) -> Result<bool, DetourError> {
    if blake3_hex != BUILD {
        return Ok(false);
    }
    if DEFAULT_TEST_RVA + DEFAULT_TEST_OLD.len() > size {
        return Err(DetourError::OtherCode(base + DEFAULT_TEST_RVA));
    }
    // SAFETY: checked whole instructions in code yet to run, same length,
    // writes only eax and sets ZF for the following `je`.
    unsafe { patch(base + DEFAULT_TEST_RVA, &DEFAULT_TEST_OLD, &DEFAULT_TEST_NEW) }?;
    tracing::info!(
        rva = format_args!("{DEFAULT_TEST_RVA:#x}"),
        "glass_scene: keeping quarter-size refraction copy bound underwater (#2158)"
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_takes_default(pass: u32) -> bool {
        (pass | 0x20) == 0x2B
    }

    fn new_takes_default(pass: u32, flag_reg: u32) -> bool {
        let al = ((pass.wrapping_sub(0x0B)) as u8 & 0xDF) | (flag_reg as u8);
        al == 0
    }

    #[test]
    fn keeps_copy_only_when_flag_is_set() {
        let old_hits: Vec<u32> = (0..0x100).filter(|&p| old_takes_default(p)).collect();
        let new_clear: Vec<u32> = (0..0x100)
            .filter(|&p| new_takes_default(p, 0xA5A5_A500))
            .collect();
        let new_set: Vec<u32> = (0..0x100)
            .filter(|&p| new_takes_default(p, 0xA5A5_A501))
            .collect();
        assert_eq!(old_hits, [0x0B, 0x2B]);
        assert_eq!(new_clear, [0x0B, 0x2B]);
        assert!(new_set.is_empty());
        assert_eq!(DEFAULT_TEST_OLD.len(), DEFAULT_TEST_NEW.len());
    }
}
