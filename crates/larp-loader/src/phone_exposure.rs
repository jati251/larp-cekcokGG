//! Phone exposure easing fix (ported from PengVIn).
//!
//! Taking out or putting away the phone sets/clears script timecycle modifier
//! `0x89fc4a95` (depth of field behind the phone). Both paths call `+0x5b7d8f0`
//! with `3`, writing `3` to the exposure history-reset counter (`+0x7659800`).
//! For those 3 frames, auto exposure drops its averaged history and jumps ~0.5
//! stop brighter/darker.
//!
//! Restoring the counter's prior value only when the phone's modifier is set
//! or cleared keeps the blur/modifier intact while leaving exposure easing
//! smooth. Every other modifier and camera cut keeps its original reset.

use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize};

use crate::detour::detour;

/// Retail title build verified for these sites.
pub const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

const SET: usize = 0x3c2_3680;
const SET_HEAD: [u8; 6] = [0x48, 0x83, 0xec, 0x28, 0x89, 0xca];
const CLEAR: usize = 0x3c3_5f40;
const CLEAR_HEAD: [u8; 10] = [0x48, 0xb8, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x80, 0x3f];

const COUNTER: usize = 0x765_9800;
const SCRIPT_MODIFIER: usize = 0xab4_bb04;
const REQUEST: u32 = 3;
const PHONE: u32 = 0x89fc_4a95;

static ORIG_SET: AtomicUsize = AtomicUsize::new(0);
static ORIG_CLEAR: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);
static PHONE_INDEX: AtomicI32 = AtomicI32::new(-1);

fn fnv1a_64(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

fn keep_counter(counter: &AtomicU32, phone: bool, call: impl FnOnce()) {
    let before = counter.load(Relaxed);
    call();
    if phone {
        let _ = counter.compare_exchange(REQUEST, before, Relaxed, Relaxed);
    }
}

fn is_phone(current: i32, phone: i32) -> bool {
    current >= 0 && current == phone
}

fn counter(base: usize) -> &'static AtomicU32 {
    // SAFETY: aligned u32 in the title's mapped image, valid for the process.
    unsafe { AtomicU32::from_ptr((base + COUNTER) as *mut u32) }
}

fn script_modifier(base: usize) -> i32 {
    // SAFETY: i32 in the title's mapped image.
    unsafe { ((base + SCRIPT_MODIFIER) as *const i32).read_volatile() }
}

unsafe extern "win64" fn hk_set(hash: u32) -> u64 {
    // SAFETY: initialized with the verified original entry before detouring.
    let title = unsafe {
        std::mem::transmute::<usize, unsafe extern "win64" fn(u32) -> u64>(ORIG_SET.load(Acquire))
    };
    let base = BASE.load(Relaxed);
    let mut made = 0;
    keep_counter(counter(base), hash == PHONE, || {
        // SAFETY: forwards the original argument to the title function.
        made = unsafe { title(hash) };
    });
    if hash == PHONE {
        PHONE_INDEX.store(script_modifier(base), Relaxed);
    }
    made
}

unsafe extern "win64" fn hk_clear() -> u64 {
    // SAFETY: initialized with the verified original entry before detouring.
    let title = unsafe {
        std::mem::transmute::<usize, unsafe extern "win64" fn() -> u64>(ORIG_CLEAR.load(Acquire))
    };
    let base = BASE.load(Relaxed);
    let phone = is_phone(script_modifier(base), PHONE_INDEX.load(Relaxed));
    let mut made = 0;
    keep_counter(counter(base), phone, || {
        // SAFETY: forwards to the original title function.
        made = unsafe { title() };
    });
    made
}

/// Verifies all four code regions and installs the phone exposure hooks.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) -> bool {
    if blake3_hex != BUILD {
        return false;
    }
    let regions = [
        (SET, 0x30, 0x2ed4_31b6_379c_cea2),
        (CLEAR, 0x2c, 0xac2b_57c5_5cde_c7c1),
        (0x5b7_d8f0, 7, 0x6479_7bed_5051_5227),
        (0x555_30a0, 0x1a5, 0x9e59_3af1_0098_09ac),
    ];
    for (at, len, expect) in regions {
        if at + len > size
            // SAFETY: bounds checked above against mapped image size.
            || fnv1a_64(unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) }) != expect
        {
            tracing::info!(
                "phone_exposure: title bytes differ, leaving phone exposure reset unchanged"
            );
            return false;
        }
    }
    BASE.store(base, Relaxed);
    let hooks: [(&str, usize, &[u8], usize, &AtomicUsize); 2] = [
        ("set", SET, &SET_HEAD, hk_set as *const () as usize, &ORIG_SET),
        ("clear", CLEAR, &CLEAR_HEAD, hk_clear as *const () as usize, &ORIG_CLEAR),
    ];
    for (name, at, head, hook, orig) in hooks {
        // SAFETY: checked whole instructions with no RIP-relative operands, before title runs.
        if let Err(err) = unsafe { detour(base + at, head, &[], hook, orig) } {
            tracing::warn!(name, %err, "phone_exposure: hook not placed");
            return false;
        }
    }
    tracing::info!("phone_exposure: phone modifier preserves smooth auto-exposure easing");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_counter_only_for_phone_request() {
        for (label, phone, before, after, want) in [
            ("idle phone", true, 0, REQUEST, 0),
            ("pending cut reset", true, 2, REQUEST, 2),
            ("other modifier", false, 0, REQUEST, REQUEST),
            ("counted down mid-call", true, 0, 2, 2),
        ] {
            let c = AtomicU32::new(before);
            keep_counter(&c, phone, || c.store(after, Relaxed));
            assert_eq!(c.load(Relaxed), want, "{label}");
        }
    }

    #[test]
    fn phone_modifier_match_rejects_negative_and_other() {
        assert!(is_phone(3553, 3553));
        assert!(!is_phone(63, 3553));
        assert!(!is_phone(-1, -1));
    }
}
