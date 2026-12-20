//! Vehicle pool per-object update lock fix (ported from PengVIn, P79d).
//!
//! Holds the title's recursive nodes lock (`sysCriticalSectionToken` at
//! `+0x76b8e70`) across the per-object update `+0xbc0380` (called at
//! `+0x82cd41`), closing the unlocked window that can race with concurrent
//! pool allocations/frees. The update's own acquires nest cleanly inside the
//! recursive lock.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::detour::{DetourError, call_site};

/// Retail title build verified for these sites.
pub use crate::RETAIL_BUILD as BUILD;

/// `sysCriticalSectionToken` acquire/release and the nodes lock.
const ACQUIRE: usize = 0x0000_4b40;
const RELEASE: usize = 0x04d9_dab0;
const RELEASE_HEAD: [u8; 6] = [0x48, 0x8b, 0x01, 0xff, 0x49, 0x10];
const LOCK_NODES: usize = 0x076b_8e70;

/// Per-object update `(object in rcx, size in edx, object + 0x50 in r8, r9) -> rax`
/// and its sole call site.
const UPDATE: usize = 0x00bc_0380;
const UPDATE_CALL: usize = 0x0082_cd41;

static ACQUIRE_AT: AtomicUsize = AtomicUsize::new(0);
static UPDATE_AT: AtomicUsize = AtomicUsize::new(0);
static RELEASE_AT: AtomicUsize = AtomicUsize::new(0);
static LOCK_WORD: AtomicUsize = AtomicUsize::new(0);

fn call_bytes(at: usize, to: usize) -> [u8; 5] {
    let rel = (to as i64 - (at as i64 + 5)) as i32;
    let mut b = [0xE8; 5];
    b[1..].copy_from_slice(&rel.to_le_bytes());
    b
}

extern "win64" fn update_hook(object: usize, size: usize, part: usize, r9: usize) -> usize {
    let lock = LOCK_WORD.load(Ordering::Relaxed);
    // SAFETY: verified title `sysCriticalSectionToken` acquire/release and update signatures.
    let (acquire, release, update) = unsafe {
        (
            std::mem::transmute::<usize, extern "win64" fn(usize)>(
                ACQUIRE_AT.load(Ordering::Relaxed),
            ),
            std::mem::transmute::<usize, extern "win64" fn(usize)>(
                RELEASE_AT.load(Ordering::Relaxed),
            ),
            std::mem::transmute::<usize, extern "win64" fn(usize, usize, usize, usize) -> usize>(
                UPDATE_AT.load(Ordering::Relaxed),
            ),
        )
    };
    acquire(lock);
    let result = update(object, size, part, r9);
    release(lock);
    result
}

/// Verifies the call site and lock release prologue, then wraps the update call
/// under the recursive nodes lock.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) -> Result<bool, DetourError> {
    if blake3_hex != BUILD {
        return Ok(false);
    }
    let expected_call = call_bytes(base + UPDATE_CALL, base + UPDATE);
    for (rva, want) in [(UPDATE_CALL, expected_call.as_slice()), (RELEASE, RELEASE_HEAD.as_slice())] {
        if rva + want.len() > size {
            return Err(DetourError::OtherCode(base + rva));
        }
        // SAFETY: bounds checked above against the mapped title image.
        let found = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, want.len()) };
        if found != want {
            return Err(DetourError::OtherCode(base + rva));
        }
    }
    if ACQUIRE >= size || LOCK_NODES + 8 > size {
        return Err(DetourError::OtherCode(base + ACQUIRE));
    }
    ACQUIRE_AT.store(base + ACQUIRE, Ordering::Release);
    UPDATE_AT.store(base + UPDATE, Ordering::Release);
    RELEASE_AT.store(base + RELEASE, Ordering::Release);
    LOCK_WORD.store(base + LOCK_NODES, Ordering::Release);
    // SAFETY: call site bytes verified above before any title thread starts.
    unsafe {
        call_site(
            base + UPDATE_CALL,
            &expected_call,
            (update_hook as extern "win64" fn(usize, usize, usize, usize) -> usize) as usize,
        )?;
    }
    tracing::info!("vehicle_pool: per-object update +0xbc0380 wrapped under nodes lock");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_bytes_encode_exact_relative_displacement() {
        let b = call_bytes(UPDATE_CALL, UPDATE);
        assert_eq!(b[0], 0xE8);
        let rel = i32::from_le_bytes([b[1], b[2], b[3], b[4]]);
        assert_eq!((UPDATE_CALL as i64 + 5 + rel as i64) as usize, UPDATE);
    }
}
