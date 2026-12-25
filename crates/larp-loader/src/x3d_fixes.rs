//! Retail `1.0.2.1` X3D crash fixes ported from PengVIn `x3d_fixes.rs` (originally `mythical-larp`
//! and `VIne-xmem`). `job_contexts::pool_size` is intentionally omitted here because
//! `apps/larp/src/hooks.rs::capacities()` is the sole owner of that hook in this checkout.
//!
//! 1. **`fwPool` 8-worker load race (`+0x524_7960`)**: serialized with a Windows recursive
//!    `CRITICAL_SECTION` (plus empty-slot fast path and starter-only load job).
//! 2. **Null interior bounds scan (`+0x50E_7329`)**: returns a 16-byte aligned inverted AABB
//!    when `[rbx + r13 + 0x188]` is null so the existing `vcmpleps` check skips the slot cleanly.
//! 3. **Early global cbuf upload (`+0x4E3_10F0`)**: skips `table != 0 && buf == 0` until ring
//!    pool 1 is initialized, preventing the boot `int3` at `+0x31f50`.

use std::cell::UnsafeCell;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::site_util::holds;

/// # Safety
/// `base..base + size` must be the mapped title image before title threads start.
pub unsafe fn install(hash: &str, base: usize, size: usize) {
    if hash != crate::RETAIL_BUILD {
        return;
    }
    unsafe {
        fw_pool_guard::install(base, size);
        interior_pool_aabb::install(base, size);
        global_cbuf_upload::install(base, size);
    }
}

pub mod fw_pool_guard {
    use super::*;
    use windows_sys::Win32::System::Threading::{
        CRITICAL_SECTION, EnterCriticalSection, InitializeCriticalSectionAndSpinCount,
        LeaveCriticalSection, TryEnterCriticalSection,
    };

    pub const FWPOOL_RVA: usize = 0x524_7960;
    pub const FWPOOL_PROLOGUE: [u8; 16] = [
        0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC,
        0x48,
    ];
    pub const EMPTY_TEST_RVA: usize = FWPOOL_RVA + 0x10;
    pub const EMPTY_TEST: [u8; 40] = [
        0x48, 0x8B, 0x05, 0x61, 0x53, 0x56, 0x02, 0x41, 0x89, 0xCC, 0x41, 0xC1, 0xEC, 0x05, 0x42,
        0x8B, 0x04, 0xA0, 0x0F, 0xA3, 0xC8, 0x72, 0x11, 0x48, 0x83, 0xC4, 0x48, 0x5B, 0x5D, 0x5F,
        0x5E, 0x41, 0x5C, 0x41, 0x5D, 0x41, 0x5E, 0x41, 0x5F, 0xC3,
    ];
    pub const PENDING_RVA: usize = 0x77A_CCD8;
    pub const LOAD_JOB_RVA: usize = 0x267_7460;
    pub const LOAD_JOB: [u8; 81] = [
        0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x41, 0x10, 0x48, 0x89, 0xCE, 0xBF,
        0x20, 0x00, 0x00, 0x00, 0xF0, 0x0F, 0xC1, 0x38, 0x8B, 0x05, 0x57, 0xE8, 0x05, 0x05, 0x39,
        0xC7, 0x73, 0x1F, 0x8D, 0x5F, 0x20, 0x39, 0xD8, 0x0F, 0x42, 0xD8, 0x39, 0xDF, 0x73, 0x0D,
        0x89, 0xF9, 0xE8, 0xCC, 0x04, 0xBD, 0x02, 0xFF, 0xC7, 0x39, 0xFB, 0x75, 0xF3, 0x48, 0x8B,
        0x46, 0x10, 0xEB, 0xCE, 0x48, 0x8B, 0x46, 0x18, 0xF0, 0xFF, 0x00, 0xB0, 0x01, 0x48, 0x83,
        0xC4, 0x20, 0x5B, 0x5F, 0x5E, 0xC3,
    ];

    static PENDING: AtomicUsize = AtomicUsize::new(0);
    static FWPOOL_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static FWPOOL_INIT: Once = Once::new();

    struct CriticalSection(UnsafeCell<CRITICAL_SECTION>);
    unsafe impl Send for CriticalSection {}
    unsafe impl Sync for CriticalSection {}

    static FWPOOL_CS: CriticalSection = CriticalSection(UnsafeCell::new(unsafe { std::mem::zeroed() }));

    fn lock_ptr() -> *mut CRITICAL_SECTION {
        FWPOOL_INIT.call_once(|| unsafe {
            let _ = InitializeCriticalSectionAndSpinCount(FWPOOL_CS.0.get(), 4000);
        });
        FWPOOL_CS.0.get()
    }

    struct LeaveGuard(*mut CRITICAL_SECTION);
    impl Drop for LeaveGuard {
        fn drop(&mut self) {
            unsafe { LeaveCriticalSection(self.0) };
        }
    }

    fn empty(slot_idx: u32) -> bool {
        let pending = PENDING.load(Ordering::Relaxed) as *const *const u32;
        if pending.is_null() {
            return false;
        }
        let word = unsafe { pending.read().add(slot_idx as usize >> 5).read() };
        word >> (slot_idx & 31) & 1 == 0
    }

    #[repr(C)]
    pub struct LoadJob {
        _head: [u64; 2],
        _next: *const std::sync::atomic::AtomicU32,
        ended: *const std::sync::atomic::AtomicU32,
    }

    extern "win64" fn leave_to_the_starter(job: *const LoadJob) -> u8 {
        unsafe { &*(*job).ended }.fetch_add(1, Ordering::SeqCst);
        1
    }

    extern "win64" fn guarded_fw_pool_worker(slot_idx: u32) {
        if empty(slot_idx) {
            return;
        }
        let cs = lock_ptr();
        unsafe {
            if TryEnterCriticalSection(cs) == 0 {
                EnterCriticalSection(cs);
            }
        }
        let _leave = LeaveGuard(cs);
        let orig: extern "win64" fn(u32) =
            unsafe { std::mem::transmute(FWPOOL_ORIGINAL.load(Ordering::Acquire)) };
        orig(slot_idx);
    }

    pub(super) unsafe fn install(base: usize, size: usize) {
        if !unsafe { holds(base, size, FWPOOL_RVA, &FWPOOL_PROLOGUE) } {
            tracing::warn!("x3d_fixes: fwPool guard site mismatch; left untouched");
            return;
        }
        if unsafe { holds(base, size, EMPTY_TEST_RVA, &EMPTY_TEST) } && PENDING_RVA + 8 <= size {
            PENDING.store(base + PENDING_RVA, Ordering::Relaxed);
        }
        let _ = lock_ptr();
        match unsafe {
            crate::detour(
                base + FWPOOL_RVA,
                &FWPOOL_PROLOGUE,
                &[],
                guarded_fw_pool_worker as *const () as usize,
                &FWPOOL_ORIGINAL,
            )
        } {
            Ok(()) => tracing::info!("x3d_fixes: fwPool 8-worker load guard placed"),
            Err(e) => tracing::warn!(error = %e, "x3d_fixes: fwPool guard not placed"),
        }
        if unsafe { holds(base, size, LOAD_JOB_RVA, &LOAD_JOB) } {
            match unsafe {
                crate::replace(
                    base + LOAD_JOB_RVA,
                    &LOAD_JOB,
                    leave_to_the_starter as *const () as usize,
                )
            } {
                Ok(_) => tracing::info!("x3d_fixes: fwPool load job handed to starter thread"),
                Err(e) => tracing::warn!(error = %e, "x3d_fixes: fwPool load job not replaced"),
            }
        }
    }
}

pub mod interior_pool_aabb {
    use super::*;

    pub const CALL_RVA: usize = 0x50E_7329;
    pub const CALL_BYTES: [u8; 5] = [0xE8, 0xE2, 0x02, 0x00, 0x00];
    pub const CONTEXT_RVA: usize = 0x50E_7321;
    pub const CONTEXT_BYTES: [u8; 41] = [
        0x4A, 0x8B, 0x8C, 0x2B, 0x88, 0x01, 0x00, 0x00, 0xE8, 0xE2, 0x02, 0x00, 0x00, 0xC5, 0xF8,
        0x28, 0x08, 0xC5, 0xF8, 0x28, 0x50, 0x10, 0xC5, 0xF0, 0xC2, 0xC2, 0x02, 0xC5, 0xF8, 0x50,
        0xC0, 0xF6, 0xD0, 0xA8, 0x07, 0x0F, 0x85, 0x9C, 0x00, 0x00, 0x00,
    ];
    pub const CALLEE_RVA: usize = 0x50E_7610;
    pub const CALLEE_BYTES: [u8; 5] = [0x48, 0x8D, 0x41, 0x70, 0xC3];
    pub const AABB_OFFSET: usize = 0x70;

    #[repr(C, align(16))]
    struct EmptyAabb {
        min: [f32; 4],
        max: [f32; 4],
    }

    static EMPTY_AABB: EmptyAabb = EmptyAabb {
        min: [1.0, 1.0, 1.0, 0.0],
        max: [-1.0, -1.0, -1.0, 0.0],
    };
    static NULL_SKIPPED: AtomicU64 = AtomicU64::new(0);

    #[cold]
    #[inline(never)]
    fn null_fallback() -> usize {
        let skipped = NULL_SKIPPED.fetch_add(1, Ordering::Relaxed) + 1;
        if skipped == 1 || skipped.is_power_of_two() {
            tracing::info!(skipped, "x3d_fixes: skipped null interior bounds pointer");
        }
        (&raw const EMPTY_AABB) as usize
    }

    pub extern "win64" fn guarded(obj: usize) -> usize {
        if obj != 0 { obj + AABB_OFFSET } else { null_fallback() }
    }

    pub(super) unsafe fn install(base: usize, size: usize) {
        if !unsafe {
            holds(base, size, CONTEXT_RVA, &CONTEXT_BYTES)
                && holds(base, size, CALLEE_RVA, &CALLEE_BYTES)
                && holds(base, size, CALL_RVA, &CALL_BYTES)
        } {
            tracing::warn!("x3d_fixes: interior pool AABB site mismatch; left untouched");
            return;
        }
        match unsafe { crate::call_site(base + CALL_RVA, &CALL_BYTES, guarded as *const () as usize) } {
            Ok(()) => tracing::info!("x3d_fixes: interior pool AABB null guard placed"),
            Err(e) => tracing::warn!(error = %e, "x3d_fixes: interior pool AABB guard not placed"),
        }
    }
}

pub mod global_cbuf_upload {
    use super::*;

    pub const UPLOAD_RVA: usize = 0x4E3_10F0;
    pub const UPLOAD_PROLOGUE: [u8; 10] = [0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x70];
    pub const RING1_BASE_RVA: usize = 0x77A_E318;
    pub const RING1_STATE_RVA: usize = 0x77A_E348;

    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static RING1_BASE: AtomicUsize = AtomicUsize::new(0);
    static RING1_STATE: AtomicUsize = AtomicUsize::new(0);
    static READY: AtomicBool = AtomicBool::new(false);
    static SKIPPED: AtomicU64 = AtomicU64::new(0);

    #[inline]
    pub fn should_skip(table: u64, buf: u64, ring1_base: u64, ring1_state: u64) -> bool {
        table != 0 && buf == 0 && (ring1_base == 0 || ring1_state == 0)
    }

    extern "win64" fn guarded(ctx: u64, table: u64, buf: u64) -> u64 {
        let original: extern "win64" fn(u64, u64, u64) -> u64 =
            unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
        if table == 0 || buf != 0 || READY.load(Ordering::Acquire) {
            return original(ctx, table, buf);
        }
        let ring1_base = unsafe { (RING1_BASE.load(Ordering::Relaxed) as *const u64).read_volatile() };
        std::sync::atomic::fence(Ordering::Acquire);
        let ring1_state = unsafe { (RING1_STATE.load(Ordering::Relaxed) as *const u64).read_volatile() };
        if should_skip(table, buf, ring1_base, ring1_state) {
            let skipped = SKIPPED.fetch_add(1, Ordering::Relaxed) + 1;
            if skipped.is_power_of_two() {
                tracing::info!(skipped, "x3d_fixes: skipped early global cbuf upload before ring pool 1 init");
            }
            return 0;
        }
        READY.store(true, Ordering::Release);
        original(ctx, table, buf)
    }

    pub(super) unsafe fn install(base: usize, size: usize) {
        if !unsafe { holds(base, size, UPLOAD_RVA, &UPLOAD_PROLOGUE) }
            || RING1_BASE_RVA + 8 > size
            || RING1_STATE_RVA + 8 > size
        {
            tracing::warn!("x3d_fixes: global cbuf upload guard site mismatch; left untouched");
            return;
        }
        RING1_BASE.store(base + RING1_BASE_RVA, Ordering::Relaxed);
        RING1_STATE.store(base + RING1_STATE_RVA, Ordering::Relaxed);
        READY.store(false, Ordering::Relaxed);
        match unsafe {
            crate::detour(
                base + UPLOAD_RVA,
                &UPLOAD_PROLOGUE,
                &[],
                guarded as *const () as usize,
                &ORIGINAL,
            )
        } {
            Ok(()) => tracing::info!("x3d_fixes: early global cbuf upload guard placed"),
            Err(e) => tracing::warn!(error = %e, "x3d_fixes: global cbuf upload guard not placed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_behave_as_expected() {
        assert!(global_cbuf_upload::should_skip(1, 0, 0, 1));
        assert!(global_cbuf_upload::should_skip(1, 0, 1, 0));
        assert!(!global_cbuf_upload::should_skip(0, 0, 0, 0));
        assert!(!global_cbuf_upload::should_skip(1, 1, 0, 0));
        assert!(!global_cbuf_upload::should_skip(1, 0, 1, 1));
        assert_eq!(interior_pool_aabb::guarded(0x1000), 0x1070);
        let fallback = interior_pool_aabb::guarded(0);
        assert_eq!(fallback % 16, 0);
    }
}
