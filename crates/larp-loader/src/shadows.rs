//! Universal directional sun shadow enhancements (ported from PengVIn).
//!
//! Works on every D3D12 GPU (NVIDIA, AMD, Intel) because `4096x16384` is
//! within D3D12's 16,384 maximum Texture2D dimension:
//! - Enlarges the 2:1 Series X sun shadow atlas from `2048x8192` to
//!   `4096x16384` (`LARP_SUN_SHADOWS=high` / `ultra`).
//! - Trims C2 horizontally toward the forward view edge while preserving the
//!   caster-to-projection ratio (`trim_bounds`).
//! - Extends cascade split planes (`C1 *= 2.0`, `C2 *= 3.10`, and `C3 *= 5.0`
//!   when Long Shadows is enabled).
//! - Lifts the 4th-cascade restriction flag (`+0x84D_DF24`) and scales C3
//!   light depth (`LONG_SHADOW_DEPTH_FACTOR = 6.0`) when Long Shadows is on.
//! - Compensates projected caster-size cutoffs (`record+0x2EB0` / `0x2EB4`).
//!
//! Controlled via `LARP_SUN_SHADOWS`:
//! - unset / `off` / `native`: title defaults (no hooks installed)
//! - `high` / `4k`: 4K atlas + C2 trim + extended C1/C2 planes
//! - `long`: extended 4th cascade + long shadows (stock atlas)
//! - `ultra` / `4k-long`: both 4K atlas/C2 trim AND long shadows

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::detour::{DetourError, call_site};

/// Retail title build verified for these sites.
pub use crate::RETAIL_BUILD as BUILD;

const WIDTH: u32 = 4096;
const _: () = assert!(4 * WIDTH <= 1 << 14);
const TRIM: f32 = 0.13;
const REACH: f32 = 5.0;
const DEPTH_FACTOR_VAL: f32 = 6.0;
const RESTRICTION_FLAG_RVA: usize = 0x84D_DF24;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SunShadowConfig {
    pub atlas_4k: bool,
    pub long: bool,
}

impl SunShadowConfig {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "" | "off" | "0" | "native" | "default" => None,
            "high" | "4k" | "1" => Some(Self { atlas_4k: true, long: false }),
            "long" => Some(Self { atlas_4k: false, long: true }),
            "ultra" | "4k_long" | "max" | "high_long" => Some(Self { atlas_4k: true, long: true }),
            _ => None,
        }
    }

    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("LARP_SUN_SHADOWS").ok()?;
        let parsed = Self::parse(&raw);
        if parsed.is_none()
            && !matches!(raw.trim().to_ascii_lowercase().as_str(), "" | "off" | "0" | "native" | "default")
        {
            tracing::warn!(value = %raw.trim(), "shadows: unrecognized LARP_SUN_SHADOWS; leaving title defaults");
        }
        parsed
    }
}

#[derive(Clone, Copy)]
struct CallSite {
    rva: usize,
    bytes: [u8; 5],
}

impl CallSite {
    fn target(self) -> usize {
        let rel = i32::from_le_bytes([self.bytes[1], self.bytes[2], self.bytes[3], self.bytes[4]]);
        (self.rva as isize + 5 + rel as isize) as usize
    }
}

const SIZING: [CallSite; 4] = [
    CallSite { rva: 0xCC_38E6, bytes: [0xE8, 0xC5, 0x52, 0x02, 0x01] },
    CallSite { rva: 0xCC_39E2, bytes: [0xE8, 0xC9, 0x51, 0x02, 0x01] },
    CallSite { rva: 0x5A4_0F85, bytes: [0xE8, 0x26, 0x7C, 0x2A, 0xFC] },
    CallSite { rva: 0x5AD_0AAE, bytes: [0xE8, 0xFD, 0x80, 0x21, 0xFC] },
];
const LEVELS: CallSite = CallSite { rva: 0x1CE_8C0B, bytes: [0xE8, 0x70, 0x6A, 0x5A, 0x01] };
const DEPTH_SITE: CallSite = CallSite { rva: 0x97_E579, bytes: [0xE8, 0xD2, 0x1B, 0x00, 0x00] };
const RESTRICTION: CallSite = CallSite { rva: 0x98_0721, bytes: [0xE8, 0xFA, 0xB7, 0x4E, 0x04] };
const FIT_SITE: CallSite = CallSite { rva: 0x97_E023, bytes: [0xE8, 0x98, 0x25, 0x00, 0x00] };
const PUBLISH: CallSite = CallSite { rva: 0x97_F542, bytes: [0xE8, 0x39, 0x0D, 0xA5, 0x04] };

static CONFIG: OnceLock<SunShadowConfig> = OnceLock::new();
static AVAILABLE: AtomicBool = AtomicBool::new(false);
static RESOLUTION: AtomicUsize = AtomicUsize::new(0);
static DISABLED: AtomicUsize = AtomicUsize::new(0);
static SIZE_FN: AtomicUsize = AtomicUsize::new(0);
static LEVELS_FN: AtomicUsize = AtomicUsize::new(0);
static DEPTH_FN: AtomicUsize = AtomicUsize::new(0);
static NEXT_FN: AtomicUsize = AtomicUsize::new(0);
static FLAGS_PTR: AtomicUsize = AtomicUsize::new(0);
static FIT_ACTIVE: AtomicBool = AtomicBool::new(false);
static DEEP: AtomicBool = AtomicBool::new(false);
static DEPTH_FACTOR: f32 = DEPTH_FACTOR_VAL;

type SizeFn = unsafe extern "win64" fn(*mut [u32; 2], u32, u32, u8, *mut u32);
type LevelsFn = unsafe extern "win64" fn(u32) -> u32;
type ResolutionFn = extern "win64" fn() -> u32;
type DisabledFn = extern "win64" fn(u32) -> u8;

unsafe extern "win64" fn hk_size(
    out: *mut [u32; 2],
    preset: u32,
    alternate: u32,
    slot: u8,
    aux: *mut u32,
) {
    // SAFETY: all four verified callers share the exact 2:1 Series X sizing signature.
    unsafe {
        let original = std::mem::transmute::<usize, SizeFn>(SIZE_FN.load(Ordering::Acquire));
        original(out, preset, alternate, slot, aux);
        if !AVAILABLE.load(Ordering::Acquire) || alternate != 0 || slot > 1 {
            return;
        }
        if preset != 2 {
            static WARNED_PRESET: OnceLock<()> = OnceLock::new();
            if WARNED_PRESET.set(()).is_ok() {
                tracing::warn!(
                    preset,
                    "shadows: 4K sun shadow atlas requires Console = Xbox Series X (preset 2); keeping stock atlas"
                );
            }
            return;
        }
        let w = 2048 >> slot;
        if *out != [w, 4 * w] {
            return;
        }
        if !aux.is_null() {
            if slot == 1 {
                let levels = std::mem::transmute::<usize, LevelsFn>(LEVELS_FN.load(Ordering::Acquire));
                *aux = levels(WIDTH);
            }
            static LOGGED_AUX: [OnceLock<()>; 2] = [OnceLock::new(), OnceLock::new()];
            if LOGGED_AUX[slot as usize].set(()).is_ok() {
                tracing::info!(slot, width = WIDTH, height = WIDTH * 4, auxiliary = *aux, "shadows: 4K sun shadow atlas requested");
            }
        }
        *out = [WIDTH, 4 * WIDTH];
    }
}

#[unsafe(naked)]
unsafe extern "win64" fn after_count() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {ready}], 0", "je 2f",
        "cmp edi, 3", "jne 2f",
        "mov r10, [rip + {flag}]",
        "cmp byte ptr [r10], 1", "jne 2f",
        "mov byte ptr [r10], 0",
        "2:", "jmp qword ptr [rip + {next}]",
        ready = sym AVAILABLE,
        flag = sym FLAGS_PTR,
        next = sym NEXT_FN,
    );
}

thread_local! {
    static PREVIOUS: Cell<Option<[f32; 2]>> = const { Cell::new(None) };
}

fn centre(lo: &[f32; 4], hi: &[f32; 4]) -> [f32; 2] {
    [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5]
}

fn trim_bounds(lo: &mut [f32; 4], hi: &mut [f32; 4], previous: [f32; 2], sphere: &mut [f32; 4]) {
    let span = [hi[0] - lo[0], hi[1] - lo[1]];
    let mid = centre(lo, hi);
    let dx = mid[0] - previous[0];
    let dy = mid[1] - previous[1];
    let distance = dx.hypot(dy);
    if !span.iter().all(|d| d.is_finite() && *d > 0.0) || !(0.1..500.0).contains(&distance) {
        return;
    }
    if !sphere.iter().all(|v| v.is_finite()) || sphere[3] <= 0.0 {
        return;
    }
    let trim = (1.0 - 155.412 / span[0].min(span[1])).clamp(0.0, 0.25);
    let shift = span[0].min(span[1]) * trim * 0.5 / distance;
    for i in 0..2 {
        let inset = span[i] * (trim * 0.5);
        let bias = (mid[i] - previous[i]) * shift;
        sphere[i] += bias;
        lo[i] += inset + bias;
        hi[i] += bias - inset;
    }
    sphere[3] *= 1.0 - trim;
}

extern "win64" fn fit_middle(
    lo: &mut [f32; 4],
    hi: &mut [f32; 4],
    index: usize,
    sphere: &mut [f32; 4],
) {
    if index == 1 {
        PREVIOUS.set(Some(centre(lo, hi)));
        return;
    }
    let Some(previous) = PREVIOUS.take() else {
        return;
    };
    trim_bounds(lo, hi, previous, sphere);
}

#[unsafe(naked)]
unsafe extern "win64" fn before_depth() {
    core::arch::naked_asm!(
        "cmp r12, 1", "jne 4f", "cmp r13, 4", "jne 2f", "jmp 5f",
        "4:", "cmp r12, 2", "jne 3f", "cmp r13, 8", "jne 2f", "5:",
        "cmp byte ptr [rip + {fit_active}], 0", "je 2f",
        "lea r10, [rsp + 0x3c8]", "cmp r8, r10", "jne 2f",
        "lea r10, [rsp + 0x3b8]", "cmp r9, r10", "jne 2f",
        "push rcx", "push rdx", "push r8", "push r9",
        "mov rcx, r8", "mov rdx, r9", "mov r8, r12", "lea r9, [rsp + 0x2b8]",
        "sub rsp, 40", "call {middle}",
        "add rsp, 40", "pop r9", "pop r8", "pop rdx", "pop rcx", "jmp 2f",
        "3:", "cmp r12, 3", "jne 2f", "cmp r13, 12", "jne 2f",
        "cmp byte ptr [rip + {active}], 0", "je 2f",
        "lea r10, [rsp + 0x388]", "cmp [rsp + 0x48], r10", "jne 2f",
        "vmovss xmm4, dword ptr [r10]",
        "vmulss xmm4, xmm4, dword ptr [rip + {factor}]",
        "vmovss dword ptr [r10], xmm4",
        "2:", "jmp qword ptr [rip + {next}]",
        middle = sym fit_middle,
        fit_active = sym FIT_ACTIVE,
        active = sym DEEP,
        factor = sym DEPTH_FACTOR,
        next = sym DEPTH_FN,
    );
}

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
struct Fit {
    middle: bool,
    outer: bool,
}

fn fit_planes(planes: &mut [[f32; 4]; 4], cfg: SunShadowConfig) -> Fit {
    let v = planes.map(|p| p[0]);
    if !v.iter().all(|x| x.is_finite() && *x > 0.0)
        || !v.windows(2).all(|p| p[0] < p[1])
        || *planes != v.map(|d| [d; 4])
    {
        return Fit::default();
    }
    let outer = cfg.long && v[3] * REACH < 2000.0;
    if outer {
        planes[3] = [v[3] * REACH; 4];
    }
    let middle = cfg.atlas_4k && v[2] * 3.10 < planes[3][0];
    if middle {
        planes[2] = [v[2] * 3.10; 4];
        planes[1] = [v[1] * 2.0; 4];
    }
    Fit { middle, outer }
}

#[unsafe(naked)]
unsafe extern "win64" fn before_fit() -> u32 {
    core::arch::naked_asm!("lea rcx, [rsp + 0x188]", "jmp {}", sym fit);
}

unsafe extern "win64" fn fit(planes: *mut [[f32; 4]; 4]) -> u32 {
    // SAFETY: initialized with the verified getter before hooking.
    let original = unsafe { std::mem::transmute::<usize, ResolutionFn>(RESOLUTION.load(Ordering::Acquire)) };
    let result = original();
    // SAFETY: frame +0x180..+0x1bf holds the four far split planes.
    let planes = unsafe { &mut *planes };
    let cfg = CONFIG.get().copied().unwrap_or_default();
    let applied = if AVAILABLE.load(Ordering::Acquire) {
        let atlas_active = cfg.atlas_4k && result == WIDTH;
        if cfg.atlas_4k && !atlas_active {
            static WARNED_WIDTH: OnceLock<()> = OnceLock::new();
            if WARNED_WIDTH.set(()).is_ok() {
                tracing::warn!(
                    width = result,
                    expected = WIDTH,
                    "shadows: 4K sun shadow atlas inactive (requires Console = Xbox Series X); skipping C1/C2 trim"
                );
            }
        }
        fit_planes(planes, SunShadowConfig { atlas_4k: atlas_active, long: cfg.long })
    } else {
        Fit::default()
    };
    FIT_ACTIVE.store(applied.middle, Ordering::Release);
    DEEP.store(applied.outer, Ordering::Release);
    result
}

#[unsafe(naked)]
unsafe extern "win64" fn before_publish(_mode: u32) -> u8 {
    core::arch::naked_asm!("mov rdx, rsi", "lea r8, [rsp + 0xe8]", "jmp {}", sym publish);
}

unsafe extern "win64" fn publish(mode: u32, record: *mut u8, selector: *mut i32) -> u8 {
    // SAFETY: initialized with the verified predicate before hooking.
    let original = unsafe { std::mem::transmute::<usize, DisabledFn>(DISABLED.load(Ordering::Acquire)) };
    let disabled = original(mode);
    if AVAILABLE.load(Ordering::Acquire) && disabled == 0 {
        let fit = Fit {
            middle: FIT_ACTIVE.load(Ordering::Acquire),
            outer: DEEP.load(Ordering::Acquire),
        };
        // SAFETY: title owns the aligned record through +0x2EB8.
        unsafe { adjust(record, selector, fit) };
    }
    disabled
}

unsafe fn adjust(record: *mut u8, selector: *mut i32, fit: Fit) {
    // SAFETY: caller provides the live cascade publication record and selector.
    unsafe {
        if !matches!(*selector, 3 | 4) {
            return;
        }
        let inner = record.add(0x2EB0).cast::<f32>();
        if fit.middle {
            let effective = 3.10 * (1.0 - TRIM);
            *inner /= effective * effective;
        }
        if fit.outer {
            let outer = record.add(0x2EB4).cast::<f32>();
            let w2 = *record.add(0x2DAC).cast::<f32>();
            let w3 = *record.add(0x2DBC).cast::<f32>();
            if (*outer).is_finite() && *outer > 0.0 {
                *outer /= REACH * REACH;
                if w2 > 0.0 && w3 > w2 && w2.is_finite() && w3.is_finite() {
                    let target = *inner * (w3 / w2).powi(2);
                    if target > 0.0 && target < *outer {
                        *outer = target;
                    }
                }
            }
            *selector = 4;
        }
    }
}

/// Verifies all call sites and installs the sun shadow hooks for `cfg`.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(
    blake3_hex: &str,
    base: usize,
    size: usize,
    cfg: SunShadowConfig,
) -> Result<bool, DetourError> {
    if blake3_hex != BUILD || (!cfg.atlas_4k && !cfg.long) {
        return Ok(false);
    }
    // Check every site before patching any.
    for site in SIZING.into_iter().chain([LEVELS, DEPTH_SITE, RESTRICTION, FIT_SITE, PUBLISH]) {
        if site.rva + 5 > size {
            return Err(DetourError::OtherCode(base + site.rva));
        }
        // SAFETY: bounds checked above.
        let cur = unsafe { std::slice::from_raw_parts((base + site.rva) as *const u8, 5) };
        if cur != site.bytes {
            return Err(DetourError::OtherCode(base + site.rva));
        }
    }
    RESOLUTION.store(base + FIT_SITE.target(), Ordering::Release);
    DISABLED.store(base + PUBLISH.target(), Ordering::Release);
    SIZE_FN.store(base + SIZING[0].target(), Ordering::Release);
    LEVELS_FN.store(base + LEVELS.target(), Ordering::Release);
    DEPTH_FN.store(base + DEPTH_SITE.target(), Ordering::Release);
    NEXT_FN.store(base + RESTRICTION.target(), Ordering::Release);
    FLAGS_PTR.store(base + RESTRICTION_FLAG_RVA, Ordering::Release);

    // SAFETY: all sites verified above, no title threads running yet.
    unsafe {
        if cfg.atlas_4k {
            for site in SIZING {
                call_site(base + site.rva, &site.bytes, hk_size as *const () as usize)?;
            }
        }
        call_site(base + DEPTH_SITE.rva, &DEPTH_SITE.bytes, before_depth as *const () as usize)?;
        if cfg.long {
            call_site(base + RESTRICTION.rva, &RESTRICTION.bytes, after_count as *const () as usize)?;
        }
        call_site(base + FIT_SITE.rva, &FIT_SITE.bytes, before_fit as *const () as usize)?;
        call_site(base + PUBLISH.rva, &PUBLISH.bytes, before_publish as *const () as usize)?;
    }
    let _ = CONFIG.set(cfg);
    AVAILABLE.store(true, Ordering::Release);
    tracing::info!(atlas_4k = cfg.atlas_4k, long = cfg.long, width = WIDTH, "shadows: enhanced sun shadows enabled");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sun_shadow_env_modes() {
        assert_eq!(SunShadowConfig::parse("off"), None);
        assert_eq!(SunShadowConfig::parse("high"), Some(SunShadowConfig { atlas_4k: true, long: false }));
        assert_eq!(SunShadowConfig::parse("long"), Some(SunShadowConfig { atlas_4k: false, long: true }));
        assert_eq!(SunShadowConfig::parse("ultra"), Some(SunShadowConfig { atlas_4k: true, long: true }));
        assert_eq!(SunShadowConfig::parse("4k-long"), Some(SunShadowConfig { atlas_4k: true, long: true }));
    }

    #[test]
    fn planes_and_trim_match_pengvin_math() {
        let mut planes = [3.5, 11.0, 40.0, 159.0].map(|v| [v; 4]);
        let applied = fit_planes(&mut planes, SunShadowConfig { atlas_4k: true, long: true });
        assert_eq!(applied, Fit { middle: true, outer: true });
        assert_eq!(planes[1], [22.0; 4]);
        assert_eq!(planes[2], [124.0; 4]);
        assert_eq!(planes[3], [795.0; 4]);

        let mut lo = [-100.0, -100.0, -90.0, 1.0];
        let mut hi = [100.0, 100.0, 110.0, 2.0];
        let mut sphere = [0.0, 0.0, 10.0, 98.0];
        trim_bounds(&mut lo, &mut hi, [-40.0, 0.0], &mut sphere);
        assert!((centre(&lo, &hi)[0] - sphere[0]).abs() < 1e-5);
        assert!((hi[0] - lo[0] - 155.412).abs() < 0.001);
        assert_eq!(hi[0], 100.0);
    }

    #[test]
    fn caster_cutoffs_compensate_each_enlarged_cascade() {
        let mut record = [0f32; 0x2EB8 / 4];
        record[0x2DAC / 4] = 40.0;
        record[0x2DBC / 4] = 200.0;
        record[0x2EB0 / 4] = 0.01;
        record[0x2EB4 / 4] = 50.0;
        let mut count = 3;
        unsafe { adjust(record.as_mut_ptr().cast(), &mut count, Fit { middle: true, outer: true }) };
        let c2 = record[0x2EB0 / 4];
        let c3 = record[0x2EB4 / 4];
        assert!(c2 < 0.01);
        assert_eq!(count, 4);
        assert_eq!(c3, c2 * 25.0);
    }
}
