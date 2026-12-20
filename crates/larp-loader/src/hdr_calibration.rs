//! HDR calibration launch race fix (ported from PengVIn).
//!
//! The title loads the saved profile on a worker thread while the main thread
//! runs renderer init. The renderer only reads HDR calibration from its
//! settings listener (registered during stage 2 of renderer init at
//! `+0x1e777e0`). When the profile applies before stage 2 returns, HDR
//! calibration silently stays at the renderer's default.
//!
//! Until stage 2 returns (bounded by `HOLD_LIMIT`), `pending_apply` holds the
//! pending block and the `SettingsManager::update` wrapper re-raises the
//! pending flag (`+0x2488`), so the very next update applies the saved profile
//! with all listeners registered.
//!
//! `SettingsManager::update` (`+0xcab420`) is shared with `apps/larp/src/hooks.rs`
//! via [`on_update_exit`] so the site is never detoured twice.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::detour::detour;

/// Retail title build verified for these sites.
pub use crate::RETAIL_BUILD as BUILD;

const FN_PENDING_APPLY_RVA: usize = 0x224_6720;
const FN_RENDER_INIT_RVA: usize = 0x1e7_77e0;
const RENDER_INIT_LISTENERS_STAGE: u32 = 2;

const OFF_PENDING_FLAG: usize = 0x2488;
const OFF_PENDING_BLOCK: usize = 0x0f40;
const OFF_HDR_CALIBRATION: usize = 0x0484;
const HOLD_LIMIT: Duration = Duration::from_secs(20);

static ORIG_PENDING_APPLY: AtomicUsize = AtomicUsize::new(0);
static ORIG_RENDER_INIT: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static LISTENERS_READY: AtomicBool = AtomicBool::new(false);
static HELD_SINCE: OnceLock<Instant> = OnceLock::new();
static HELD_NOW: AtomicBool = AtomicBool::new(false);
static HELD_APPLIED: AtomicBool = AtomicBool::new(false);

/// True while a pending settings block is being held back for stage 2 init.
pub fn holding() -> bool {
    ACTIVE.load(Ordering::Acquire)
        && HELD_SINCE.get().is_some()
        && !LISTENERS_READY.load(Ordering::Acquire)
}

/// True once [`install`] has armed the HDR calibration hooks for this run.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

fn should_hold(listeners_ready: bool, elapsed: Duration) -> bool {
    !listeners_ready && elapsed < HOLD_LIMIT
}

fn pending_hdr(manager: usize) -> u32 {
    // SAFETY: `manager` is the title's SettingsManager with its pending block.
    unsafe { ((manager + OFF_PENDING_BLOCK + OFF_HDR_CALIBRATION) as *const u32).read_unaligned() }
}

unsafe extern "win64" fn hk_pending_apply(manager: usize) -> u64 {
    // SAFETY: initialized with the verified original entry before detouring.
    let orig: extern "win64" fn(usize) -> u64 =
        unsafe { std::mem::transmute(ORIG_PENDING_APPLY.load(Ordering::Acquire)) };
    if manager <= 0x10000 || !ACTIVE.load(Ordering::Acquire) {
        return orig(manager);
    }
    if LISTENERS_READY.load(Ordering::Acquire) {
        if HELD_SINCE.get().is_some() && !HELD_APPLIED.swap(true, Ordering::AcqRel) {
            tracing::info!(
                hdr_calibration = pending_hdr(manager),
                "hdr_calibration: applying held settings after listener registration"
            );
        }
        return orig(manager);
    }
    let since = *HELD_SINCE.get_or_init(|| {
        tracing::info!(
            hdr_calibration = pending_hdr(manager),
            "hdr_calibration: holding pending settings until renderer init stage 2"
        );
        Instant::now()
    });
    if !should_hold(false, since.elapsed()) {
        LISTENERS_READY.store(true, Ordering::Release);
        tracing::warn!("hdr_calibration: stage 2 wait timed out; applying held settings now");
        return orig(manager);
    }
    HELD_NOW.store(true, Ordering::Release);
    0
}

unsafe extern "win64" fn hk_render_init(stage: u32) -> u64 {
    // SAFETY: initialized with the verified original entry before detouring.
    let orig: extern "win64" fn(u32) -> u64 =
        unsafe { std::mem::transmute(ORIG_RENDER_INIT.load(Ordering::Acquire)) };
    let result = orig(stage);
    if stage == RENDER_INIT_LISTENERS_STAGE && !LISTENERS_READY.swap(true, Ordering::AcqRel) {
        tracing::info!(
            held = HELD_SINCE.get().is_some(),
            "hdr_calibration: renderer init stage 2 returned; held settings apply next update"
        );
    }
    result
}

/// Called right after `SettingsManager::update` returns so the pending flag
/// stays raised whenever `hk_pending_apply` deferred the block.
///
/// # Safety
/// `manager` is the title's `SettingsManager` passed to `SettingsManager::update`.
pub unsafe fn on_update_exit(manager: usize) {
    if ACTIVE.load(Ordering::Acquire) && manager > 0x10000 && HELD_NOW.swap(false, Ordering::AcqRel)
    {
        // SAFETY: pending flag byte inside the live SettingsManager object.
        unsafe { ((manager + OFF_PENDING_FLAG) as *mut u8).write_volatile(1) };
    }
}

/// Installs the `pending_apply` and `render_init` hooks when HDR is enabled.
/// Call only after the shared `SettingsManager::update` detour is in place (or
/// ensure `apps/larp/src/hooks.rs` installs `m.update` when this returns `true`).
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) -> bool {
    if blake3_hex != BUILD {
        return false;
    }
    let hooks: [(&str, usize, &[u8], usize, &AtomicUsize); 2] = [
        (
            "SettingsManager pending apply",
            FN_PENDING_APPLY_RVA,
            &[0x80, 0xB9, 0x8B, 0x24, 0x00, 0x00, 0x00],
            hk_pending_apply as *const () as usize,
            &ORIG_PENDING_APPLY,
        ),
        (
            "renderer init",
            FN_RENDER_INIT_RVA,
            &[0x41, 0x56, 0x56, 0x57, 0x53],
            hk_render_init as *const () as usize,
            &ORIG_RENDER_INIT,
        ),
    ];
    // Pre-verify every site's bounds and expected bytes before placing any detour
    // so a mismatch never leaves `pending_apply` half-hooked.
    for (name, rva, displaced, _, _) in hooks {
        if rva + displaced.len() > size {
            LISTENERS_READY.store(true, Ordering::Release);
            ACTIVE.store(false, Ordering::Release);
            tracing::warn!(name, rva = format_args!("{rva:#x}"), "hdr_calibration: site out of image bounds");
            return false;
        }
        // SAFETY: bounds checked above against the mapped title image.
        let current = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, displaced.len()) };
        if current != displaced {
            LISTENERS_READY.store(true, Ordering::Release);
            ACTIVE.store(false, Ordering::Release);
            tracing::warn!(name, rva = format_args!("{rva:#x}"), "hdr_calibration: unexpected prologue bytes");
            return false;
        }
    }
    for (name, rva, displaced, hook, original) in hooks {
        // SAFETY: checked whole instructions with no RIP-relative fields, before title runs.
        let placed = unsafe { detour(base + rva, displaced, &[], hook, original) };
        if let Err(err) = placed {
            LISTENERS_READY.store(true, Ordering::Release);
            ACTIVE.store(false, Ordering::Release);
            tracing::warn!(name, %err, "hdr_calibration: hook not placed");
            return false;
        }
    }
    ACTIVE.store(true, Ordering::Release);
    tracing::info!("hdr_calibration: waiting for renderer init stage 2 before applying HDR profile");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_decision_respects_ready_and_timeout() {
        assert!(should_hold(false, Duration::from_secs(0)));
        assert!(should_hold(false, HOLD_LIMIT - Duration::from_millis(1)));
        assert!(!should_hold(false, HOLD_LIMIT));
        assert!(!should_hold(true, Duration::from_secs(0)));
    }
}
