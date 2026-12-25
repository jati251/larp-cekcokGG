//! Shared helpers for byte-verified retail title patches.

/// A 14-byte absolute indirect jump (`jmp qword ptr [rip + 0]`) for x86-64 stubs.
#[inline]
pub(crate) fn absolute_jump(target: usize) -> [u8; 14] {
    let mut out = [0u8; 14];
    out[0] = 0xFF;
    out[1] = 0x25;
    out[6..14].copy_from_slice(&(target as u64).to_le_bytes());
    out
}

/// Checks whether `base + at` holds `expected` entirely within `base..base + size`.
///
/// # Safety
/// `base..base + size` must be readable mapped memory.
#[inline]
pub(crate) unsafe fn holds(base: usize, size: usize, at: usize, expected: &[u8]) -> bool {
    at.checked_add(expected.len()).is_some_and(|end| end <= size)
        // SAFETY: bounds checked above against the mapped image.
        && unsafe { std::slice::from_raw_parts((base + at) as *const u8, expected.len()) } == expected
}
