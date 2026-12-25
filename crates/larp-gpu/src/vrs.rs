//! Hardware Variable Rate Shading (VRS) forwarding and cekcokGG Dynamic Foveated VRS+/VRS++.
//!
//! Controlled by `LARP_VRS`:
//! - `off`: disabled completely (zero D3D12 VRS calls).
//! - `on`: forwards RAGE's native `RSSetShadingRate` (Tier 1 / Tier 2 base rate).
//! - `foveated`: forwards native VRS and applies a Tier-2 foveated `R8_UINT`
//!   Shading Rate Image (`1x1` center ellipse `<= 0.68`, `2x1`/`1x2` mid-ring
//!   `0.68..=0.86`, `2x2` outer periphery `> 0.86`) on eligible full-resolution
//!   color render targets.
//! - `foveated-aggressive` / `turbo`: tighter Tier-2 foveated Shading Rate Image
//!   (`VRS++`: `1x1` center ellipse `<= 0.55`, `2x1`/`1x2` mid-ring `0.55..=0.76`,
//!   `2x2` outer periphery `> 0.76`).
//! - `auto` / unset: `foveated-aggressive` on handheld 720p, `off` on Intel Arc,
//!   Pascal 4GB (SW-VRS), or `ultra-light` (prevents `2x2`/`4x2` coarse blocks on
//!   moving asphalt when paired with DLSS Performance + `draw_scale`), and `on`
//!   (native content-aware RAGE VRS) on other desktop GPUs. Forced foveation
//!   (`VRS+`/`VRS++`) remains opt-in via `LARP_VRS=foveated` or
//!   `LARP_VRS=foveated-aggressive`.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R8_UINT, DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R10G10B10A2_TYPELESS, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16_FLOAT,
    DXGI_FORMAT_R16G16_TYPELESS, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16G16B16A16_TYPELESS,
    DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32_TYPELESS, DXGI_SAMPLE_DESC,
};
use windows::core::{IUnknown, Interface};

use crate::host::{Host, HostList};

/// D3D12 shading rate byte/enum constants (`D3D12_SHADING_RATE`).
pub const RATE_1X1: u8 = 0x0;
pub const RATE_1X2: u8 = 0x1;
pub const RATE_2X1: u8 = 0x4;
pub const RATE_2X2: u8 = 0x5;
pub const RATE_2X4: u8 = 0x6;
pub const RATE_4X2: u8 = 0x9;
pub const RATE_4X4: u8 = 0xA;

/// D3D12 shading rate combiner constants (`D3D12_SHADING_RATE_COMBINER`).
pub const COMBINER_PASSTHROUGH: u32 = 0;
pub const COMBINER_OVERRIDE: u32 = 1;
pub const COMBINER_MIN: u32 = 2;
pub const COMBINER_MAX: u32 = 3;
pub const COMBINER_SUM: u32 = 4;

/// Tier 0 (`Still`) inner foveated radius (`VRS+`): 100% native `1x1` center sharpness.
const FOVEA_INNER_RADIUS: f32 = 0.62;
/// Tier 0 (`Still`) mid-periphery ring outer radius (`VRS+`): `2x1` left/right, `1x2` top/bottom; `> 0.82` uses `2x2`.
const FOVEA_MID_RADIUS: f32 = 0.82;
/// Tier 0 (`Still`) aggressive Turbo (`VRS++`) inner sharp `1x1` focus ellipse radius.
const FOVEA_AGGRESSIVE_INNER_RADIUS: f32 = 0.55;
/// Tier 0 (`Still`) aggressive Turbo (`VRS++`) mid-periphery ring outer radius (`2x1`/`1x2`; `> 0.76` uses `2x2`).
const FOVEA_AGGRESSIVE_MID_RADIUS: f32 = 0.76;

/// Tier 1 (`Moving`) tighter ellipse radii for `VRS+` and `VRS++`.
const FOVEA_MOVING_INNER_RADIUS: f32 = 0.52;
const FOVEA_MOVING_MID_RADIUS: f32 = 0.72;
const FOVEA_AGGRESSIVE_MOVING_INNER_RADIUS: f32 = 0.48;
const FOVEA_AGGRESSIVE_MOVING_MID_RADIUS: f32 = 0.68;

/// Tier 2 (`FastPan`) tightest crisp focus center (`0.42 / 0.64`) with `2x2` outer periphery
/// and optional `2x4`/`4x2` beyond `0.86` when `AdditionalShadingRatesSupported` is true.
const FOVEA_FAST_INNER_RADIUS: f32 = 0.42;
const FOVEA_FAST_MID_RADIUS: f32 = 0.64;
const FOVEA_FAST_EXTREME_RADIUS: f32 = 0.86;

/// VelocityVRS camera-motion hysteresis thresholds (per frame).
const ANGULAR_TIER1_ENTER: f32 = 0.012;
const ANGULAR_TIER2_ENTER: f32 = 0.040;
const LINEAR_TIER1_ENTER: f32 = 0.16;
const LINEAR_TIER2_ENTER: f32 = 0.50;
const ANGULAR_TIER1_EXIT: f32 = 0.006;
const ANGULAR_TIER2_EXIT: f32 = 0.024;
const LINEAR_TIER1_EXIT: f32 = 0.10;
const LINEAR_TIER2_EXIT: f32 = 0.32;
/// Consecutive calm frames held before stepping down one VelocityVRS tier
/// (~18 frames prevents per-frame SRI flickering).
const HOLD_FRAMES_STEP_DOWN: u8 = 18;

/// Motion-velocity adaptive VRS tier selecting which pre-uploaded SRI in the
/// 3-tier immutable bank is bound on eligible full-resolution color targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum MotionTier {
    /// Camera still or slow movement: widest `1x1` center ellipse.
    Still = 0,
    /// Moderate camera turning or driving speed: tighter ellipse.
    Moving = 1,
    /// Fast camera pan or high-speed motion: tightest crisp center (`0.42 / 0.64`)
    /// with `2x2` outer periphery and optional `2x4`/`4x2` extreme corners.
    FastPan = 2,
}

impl MotionTier {
    pub const ALL: [MotionTier; 3] = [MotionTier::Still, MotionTier::Moving, MotionTier::FastPan];

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => MotionTier::Moving,
            2 => MotionTier::FastPan,
            _ => MotionTier::Still,
        }
    }

    #[inline]
    pub const fn as_usize(self) -> usize {
        self as usize
    }
}

/// Fast-escalate / slow-decay hysteresis state machine for VelocityVRS.
#[derive(Debug, Clone, Copy)]
struct VelocityTracker {
    tier: MotionTier,
    calm_frames: u8,
}

impl VelocityTracker {
    const fn new() -> Self {
        Self {
            tier: MotionTier::Still,
            calm_frames: 0,
        }
    }

    /// Advances the tracker by one frame of `(angular_rad, linear_units)` camera
    /// motion and returns `Some(new_tier)` only when the active tier changes.
    fn update(&mut self, angular_rad: f32, linear_units: f32) -> Option<MotionTier> {
        let ang = if angular_rad.is_finite() && angular_rad > 0.0 {
            angular_rad
        } else {
            0.0
        };
        let lin = if linear_units.is_finite() && linear_units > 0.0 {
            linear_units
        } else {
            0.0
        };

        let wants_tier2 = ang >= ANGULAR_TIER2_ENTER || lin >= LINEAR_TIER2_ENTER;
        let sustains_tier2 = ang >= ANGULAR_TIER2_EXIT || lin >= LINEAR_TIER2_EXIT;
        let wants_tier1 = ang >= ANGULAR_TIER1_ENTER || lin >= LINEAR_TIER1_ENTER;
        let sustains_tier1 = ang >= ANGULAR_TIER1_EXIT || lin >= LINEAR_TIER1_EXIT;

        let prev = self.tier;
        match self.tier {
            MotionTier::Still => {
                if wants_tier2 {
                    self.tier = MotionTier::FastPan;
                    self.calm_frames = 0;
                } else if wants_tier1 {
                    self.tier = MotionTier::Moving;
                    self.calm_frames = 0;
                }
            }
            MotionTier::Moving => {
                if wants_tier2 {
                    self.tier = MotionTier::FastPan;
                    self.calm_frames = 0;
                } else if sustains_tier1 {
                    self.calm_frames = 0;
                } else {
                    self.calm_frames = self.calm_frames.saturating_add(1);
                    if self.calm_frames >= HOLD_FRAMES_STEP_DOWN {
                        self.tier = MotionTier::Still;
                        self.calm_frames = 0;
                    }
                }
            }
            MotionTier::FastPan => {
                if sustains_tier2 {
                    self.calm_frames = 0;
                } else {
                    self.calm_frames = self.calm_frames.saturating_add(1);
                    if self.calm_frames >= HOLD_FRAMES_STEP_DOWN {
                        self.tier = MotionTier::Moving;
                        self.calm_frames = 0;
                    }
                }
            }
        }
        (self.tier != prev).then_some(self.tier)
    }
}

/// Resolved VRS mode for the current run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Completely disabled (`LARP_VRS=off`).
    Off,
    /// Native `RSSetShadingRate` forwarding only (`LARP_VRS=on`).
    On,
    /// Native VRS forwarding + GPU Content-Adaptive Contrast+Motion Tier-2 SRI (`LARP_VRS=cas|adaptive`).
    Adaptive,
    /// Native VRS forwarding + aggressive GPU Content-Adaptive Tier-2 SRI (`LARP_VRS=cas-aggressive|cas+`).
    AdaptiveAggressive,
    /// Native VRS forwarding + cekcokGG Tier-2 Foveated Shading Rate Image (`LARP_VRS=foveated`).
    Foveated,
    /// Native VRS forwarding + tighter Turbo Tier-2 Foveated Shading Rate Image (`LARP_VRS=foveated-aggressive|turbo`).
    FoveatedAggressive,
}

impl Mode {
    /// True when a Tier-2 foveated Shading Rate Image mode (`Foveated` or `FoveatedAggressive`) is active.
    #[inline]
    pub const fn is_foveated(self) -> bool {
        matches!(self, Mode::Foveated | Mode::FoveatedAggressive)
    }

    /// True when a GPU Content-Adaptive Contrast+Motion Tier-2 Shading Rate Image mode is active.
    #[inline]
    pub const fn is_adaptive(self) -> bool {
        matches!(self, Mode::Adaptive | Mode::AdaptiveAggressive)
    }

    /// True when ANY Tier-2 Shading Rate Image mode (GPU CAS-VRS or Foveated VelocityVRS) is active.
    #[inline]
    pub const fn is_sri_mode(self) -> bool {
        matches!(
            self,
            Mode::Adaptive | Mode::AdaptiveAggressive | Mode::Foveated | Mode::FoveatedAggressive
        )
    }
}

/// Raw `LARP_VRS` environment setting before resolving `Auto` against
/// `console::is_turbo()` and `console::is_pc_optimized()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Auto,
    Off,
    On,
    Adaptive,
    AdaptiveAggressive,
    Foveated,
    FoveatedAggressive,
}

/// Cached host GPU VRS capabilities from `D3D12_FEATURE_D3D12_OPTIONS6`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    /// `0` = NotSupported, `1` = Tier 1, `2` = Tier 2.
    pub tier: u8,
    /// Shading rate image tile size in pixels (typically 8, 16, or 32 on Tier 2; 0 otherwise).
    pub tile_size: u32,
    /// Whether `2x4`, `4x2`, and `4x4` rates are supported in addition to `1x1..=2x2`.
    pub additional_rates: bool,
}

/// Uploaded Tier-2 foveated Shading Rate Image (`R8_UINT`, permanently in
/// `D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE`).
pub(crate) struct FoveatedImage {
    pub(crate) resource: ID3D12Resource,
    pub(crate) unknown: IUnknown,
    pub(crate) raw: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) tiles_x: u32,
    pub(crate) tiles_y: u32,
    pub(crate) tile_size: u32,
}

// SAFETY: `ID3D12Resource` and `IUnknown` are free-threaded COM interfaces; the
// texture is immutable and permanently in `D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE`
// once uploaded.
unsafe impl Send for FoveatedImage {}
// SAFETY: as above.
unsafe impl Sync for FoveatedImage {}

/// Pre-uploaded 3-tier immutable Shading Rate Image bank (`Still`, `Moving`,
/// `FastPan`) for a specific `(width, height, tile_size, mode, additional_rates)`.
struct FoveatedBank {
    tiers: [Arc<FoveatedImage>; 3],
    width: u32,
    height: u32,
    tile_size: u32,
    mode: Mode,
    additional_rates: bool,
}

impl FoveatedBank {
    #[inline]
    fn matches(&self, width: u32, height: u32, tile_size: u32, mode: Mode, additional_rates: bool) -> bool {
        self.width == width
            && self.height == height
            && self.tile_size == tile_size
            && self.mode == mode
            && self.additional_rates == additional_rates
    }
}

static CAPS: OnceLock<Caps> = OnceLock::new();
static FOVEATED_CACHE: RwLock<Option<FoveatedBank>> = RwLock::new(None);
static FOVEATED_BUILD_LOCK: Mutex<()> = Mutex::new(());
static FOVEATED_WARNED: AtomicBool = AtomicBool::new(false);
static ACTIVE_TIER: AtomicU8 = AtomicU8::new(MotionTier::Still as u8);
/// Monotonic epoch bumped ONLY when the active VelocityVRS tier changes or a
/// new SRI bank is uploaded (starts at 1 so `0` in `draw::State::default()`
/// always triggers initial synchronization).
static SRI_EPOCH: AtomicU64 = AtomicU64::new(1);
static VELOCITY_TRACKER: Mutex<VelocityTracker> = Mutex::new(VelocityTracker::new());

/// Current monotonic SRI epoch for zero-lock fast-path checking in `draw.rs`.
#[inline]
pub fn sri_epoch() -> u64 {
    SRI_EPOCH.load(Ordering::Acquire)
}

/// Active VelocityVRS motion tier (`Still`, `Moving`, or `FastPan`).
#[inline]
pub fn active_tier() -> MotionTier {
    MotionTier::from_u8(ACTIVE_TIER.load(Ordering::Acquire))
}

/// Updates VelocityVRS camera-motion hysteresis once per frame from the
/// camera's per-frame angular delta (`angular_rad`) and linear displacement
/// (`linear_units`). Updates `ACTIVE_TIER` and bumps `SRI_EPOCH` ONLY when
/// the active tier actually changes.
pub fn update_camera_motion(angular_rad: f32, linear_units: f32) {
    let changed = {
        let mut tracker = VELOCITY_TRACKER.lock().unwrap_or_else(|e| e.into_inner());
        tracker.update(angular_rad, linear_units)
    };
    if let Some(tier) = changed {
        ACTIVE_TIER.store(tier as u8, Ordering::Release);
        SRI_EPOCH.fetch_add(1, Ordering::Release);
    }
}

fn parse_asked(raw: Option<&str>) -> Asked {
    let Some(raw) = raw else {
        return Asked::Auto;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Asked::Auto;
    }
    if trimmed.eq_ignore_ascii_case("off")
        || trimmed == "0"
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.eq_ignore_ascii_case("no")
    {
        return Asked::Off;
    }
    if trimmed.eq_ignore_ascii_case("on")
        || trimmed == "1"
        || trimmed.eq_ignore_ascii_case("native")
        || trimmed.eq_ignore_ascii_case("tier1")
    {
        return Asked::On;
    }
    if trimmed.eq_ignore_ascii_case("cas-aggressive")
        || trimmed.eq_ignore_ascii_case("cas_aggressive")
        || trimmed.eq_ignore_ascii_case("adaptive-aggressive")
        || trimmed.eq_ignore_ascii_case("adaptive_aggressive")
        || trimmed.eq_ignore_ascii_case("cas+")
        || trimmed.eq_ignore_ascii_case("vrs-cas+")
    {
        return Asked::AdaptiveAggressive;
    }
    if trimmed.eq_ignore_ascii_case("cas")
        || trimmed.eq_ignore_ascii_case("adaptive")
        || trimmed.eq_ignore_ascii_case("content")
        || trimmed.eq_ignore_ascii_case("vrs-cas")
    {
        return Asked::Adaptive;
    }
    if trimmed.eq_ignore_ascii_case("foveated-aggressive")
        || trimmed.eq_ignore_ascii_case("foveated_aggressive")
        || trimmed.eq_ignore_ascii_case("turbo")
        || trimmed.eq_ignore_ascii_case("vrs++")
    {
        return Asked::FoveatedAggressive;
    }
    if trimmed.eq_ignore_ascii_case("foveated")
        || trimmed.eq_ignore_ascii_case("vrs+")
        || trimmed.eq_ignore_ascii_case("tier2")
        || trimmed == "2"
    {
        return Asked::Foveated;
    }
    tracing::warn!(value = trimmed, "LARP_VRS: unknown value, falling back to auto");
    Asked::Auto
}

/// Parses `LARP_VRS` (`"auto"` / unset, `"foveated-aggressive"` / `"turbo"`,
/// `"foveated"`, `"on"`, `"off"`) given whether `Console::PcOptimized` and
/// Turbo mode are active.
pub fn parse_mode(raw: Option<&str>, pc_optimized: bool, turbo: bool) -> Mode {
    match parse_asked(raw) {
        Asked::Off => Mode::Off,
        Asked::On => Mode::On,
        Asked::Adaptive => Mode::Adaptive,
        Asked::AdaptiveAggressive => Mode::AdaptiveAggressive,
        Asked::Foveated => Mode::Foveated,
        Asked::FoveatedAggressive => Mode::FoveatedAggressive,
        Asked::Auto => {
            if turbo {
                Mode::FoveatedAggressive
            } else if pc_optimized {
                Mode::Foveated
            } else {
                Mode::On
            }
        }
    }
}

/// Active VRS mode for this process (zero-allocation fast path).
#[inline]
pub fn mode() -> Mode {
    static ASKED: OnceLock<Asked> = OnceLock::new();
    let asked = *ASKED.get_or_init(|| {
        let raw = std::env::var("LARP_VRS").ok();
        parse_asked(raw.as_deref())
    });
    match asked {
        Asked::Off => Mode::Off,
        Asked::On => Mode::On,
        Asked::Adaptive => Mode::Adaptive,
        Asked::AdaptiveAggressive => Mode::AdaptiveAggressive,
        Asked::Foveated => Mode::Foveated,
        Asked::FoveatedAggressive => Mode::FoveatedAggressive,
        Asked::Auto => {
            if crate::console::is_pascal_4gb() {
                // Pascal GP107 lacks hardware VRS.
                Mode::Off
            } else if crate::console::is_handheld() && !crate::host::is_intel_gpu() {
                // Handheld small 720p screens hide peripheral coarse shading well.
                Mode::FoveatedAggressive
            } else if crate::console::is_sweet_spot()
                && !crate::console::is_ultra_light()
                && !crate::host::is_intel_gpu()
            {
                // Sweet-Spot / Max-FPS desktop mode: aggressive GPU Content-Adaptive
                // Contrast+Motion VRS Tier 2 (`VRS·A+`) keeps edges 1x1 while driving
                // flat sky/asphalt/walls/moving tiles to 2x2 across the full render target.
                Mode::AdaptiveAggressive
            } else {
                // Default: native title VRS (`Mode::On`) so G-buffer road decals and
                // subtle ground contrast stay 100% crisp. Opt into CAS-VRS with
                // `LARP_VRS=adaptive` / `LARP_VRS=cas` or `LARP_SWEET_SPOT=1`.
                Mode::On
            }
        }
    }
}

/// Pure helper computing the compact HUD label from `(mode, caps)`.
pub const fn label_for(mode: Mode, caps: Caps) -> Option<&'static str> {
    match mode {
        Mode::Off => None,
        Mode::On => {
            if caps.tier >= 1 {
                Some("VRS")
            } else {
                None
            }
        }
        Mode::Adaptive => {
            if caps.tier >= 2 && caps.tile_size > 0 {
                Some("VRS·A")
            } else if caps.tier >= 1 {
                Some("VRS")
            } else {
                None
            }
        }
        Mode::AdaptiveAggressive => {
            if caps.tier >= 2 && caps.tile_size > 0 {
                Some("VRS·A+")
            } else if caps.tier >= 1 {
                Some("VRS")
            } else {
                None
            }
        }
        Mode::Foveated => {
            if caps.tier >= 2 && caps.tile_size > 0 {
                Some("VRS+")
            } else if caps.tier >= 1 {
                Some("VRS")
            } else {
                None
            }
        }
        Mode::FoveatedAggressive => {
            if caps.tier >= 2 && caps.tile_size > 0 {
                Some("VRS++")
            } else if caps.tier >= 1 {
                Some("VRS")
            } else {
                None
            }
        }
    }
}

/// Compact indicator label for HUD/telemetry:
/// - `Some("VRS++")` when Tier-2 Aggressive Foveated VRS++ (Turbo) is active
/// - `Some("VRS+")` when Tier-2 Dynamic Foveated VRS+ is active
/// - `Some("VRS")` when Tier-1 / native VRS forwarding is active
/// - `None` when disabled or unsupported by the host GPU
pub fn active_label() -> Option<&'static str> {
    let m = mode();
    if m == Mode::Off {
        return None;
    }
    let caps = CAPS.get().copied().or_else(|| crate::host::host().map(caps))?;
    label_for(m, caps)
}

/// Queries and caches host GPU VRS capabilities via `D3D12_FEATURE_D3D12_OPTIONS6`.
pub(crate) fn caps(host: &Host) -> Caps {
    *CAPS.get_or_init(|| {
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS6::default();
        // SAFETY: `CheckFeatureSupport` writes `options` of exact `size_of_val(&options)`.
        let ok = unsafe {
            host.device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS6,
                    (&raw mut options).cast(),
                    size_of_val(&options) as u32,
                )
                .is_ok()
        };
        let c = if ok {
            let tier = match options.VariableShadingRateTier {
                D3D12_VARIABLE_SHADING_RATE_TIER_2 => 2,
                D3D12_VARIABLE_SHADING_RATE_TIER_1 => 1,
                _ => 0,
            };
            Caps {
                tier,
                tile_size: if tier >= 2 { options.ShadingRateImageTileSize } else { 0 },
                additional_rates: options.AdditionalShadingRatesSupported.as_bool(),
            }
        } else {
            Caps::default()
        };
        let m = mode();
        tracing::info!(
            tier = c.tier,
            tile_size = c.tile_size,
            additional_rates = c.additional_rates,
            mode = ?m,
            active = label_for(m, c).unwrap_or("off"),
            "host device: variable rate shading (VRS)"
        );
        c
    })
}

/// True when any Tier-2 Shading Rate Image mode (CAS-VRS or VelocityVRS) is enabled and supported.
#[inline]
pub(crate) fn foveated_active(host: &Host) -> bool {
    if !mode().is_sri_mode() {
        return false;
    }
    let c = caps(host);
    c.tier >= 2 && c.tile_size > 0
}

/// Sanitizes a raw console `D3D12_SHADING_RATE` value against host capabilities.
pub const fn sanitize_shading_rate(raw: u32, additional_rates: bool) -> u32 {
    match raw {
        0x0 | 0x1 | 0x4 | 0x5 => raw,
        0x6 | 0x9 | 0xA => {
            if additional_rates {
                raw
            } else {
                RATE_2X2 as u32
            }
        }
        _ => RATE_1X1 as u32,
    }
}

/// Sanitizes a raw console `D3D12_SHADING_RATE_COMBINER` value.
pub const fn sanitize_combiner(raw: u32) -> u32 {
    if raw <= COMBINER_SUM {
        raw
    } else {
        COMBINER_PASSTHROUGH
    }
}

/// Computes the effective `(base_rate, combiners, use_foveated_sri)` to bind on
/// the host command list for a graphics draw.
pub const fn effective_state(
    mode: Mode,
    caps: Caps,
    title_rate: u32,
    num_rtvs: usize,
    foveated_eligible: bool,
) -> (u32, Option<[u32; 2]>, bool) {
    if matches!(mode, Mode::Off) || caps.tier == 0 {
        return (RATE_1X1 as u32, None, false);
    }
    let rate = sanitize_shading_rate(title_rate, caps.additional_rates);
    if mode.is_sri_mode() && caps.tier >= 2 && caps.tile_size > 0 && foveated_eligible {
        // Balanced GPU CAS-VRS (`Mode::Adaptive`) targets MRT G-buffer passes (`num_rtvs >= 2`)
        // so forward transparent/glass/refraction passes (`num_rtvs == 1`) stay 100% native 1x1
        // with zero 16x16 tile flicker on windows, car glass, or terrariums.
        if matches!(mode, Mode::Adaptive) && num_rtvs < 2 {
            return (rate, None, false);
        }
        let image_combiner = if rate == RATE_1X1 as u32 {
            COMBINER_OVERRIDE
        } else {
            COMBINER_MAX
        };
        return (rate, Some([COMBINER_PASSTHROUGH, image_combiner]), true);
    }
    // Non-eligible target or native-only mode: never bind SRI, always reset combiners to None.
    // On depth-only / shadow passes (num_rtvs == 0) in SRI mode, also reset shading rate to 1x1.
    if mode.is_sri_mode() && num_rtvs == 0 {
        return (RATE_1X1 as u32, None, false);
    }
    (rate, None, false)
}

/// Determines whether a graphics draw's render target configuration is eligible
/// for the Tier-2 foveated Shading Rate Image, enforcing all D3D12 validation rules.
#[allow(clippy::too_many_arguments)]
pub fn is_foveated_eligible(
    num_rtvs: usize,
    rt_width: u32,
    rt_height: u32,
    max_bound_w: u32,
    max_bound_h: u32,
    out_width: u32,
    out_height: u32,
    sample_count: u32,
    viewport_dims: Option<(f32, f32)>,
    sri_tiles_x: u32,
    sri_tiles_y: u32,
    tile_size: u32,
) -> bool {
    // Never apply foveation to depth-only / shadow passes or MSAA targets.
    if num_rtvs == 0 || sample_count != 1 {
        return false;
    }
    if rt_width == 0 || rt_height == 0 || out_width == 0 || out_height == 0 || tile_size == 0 {
        return false;
    }
    // Must be a full-resolution scene target (>= 75% and <= 100% of output size).
    // This rejects shadow maps, half-res buffers, tiny LUTs, and larger-than-output
    // targets such as a 4K UI overlay plane while output is 1080p.
    let min_w = out_width.saturating_mul(3) / 4;
    let min_h = out_height.saturating_mul(3) / 4;
    if rt_width < min_w || rt_height < min_h || rt_width > out_width || rt_height > out_height {
        return false;
    }
    // Reject sub-viewport draws (e.g. minimap, decoration bake corner, small HUD widgets).
    if let Some((vp_w, vp_h)) = viewport_dims
        && (vp_w < rt_width as f32 * 0.75 || vp_h < rt_height as f32 * 0.75)
    {
        return false;
    }
    // Strict D3D12 Tier-2 validation: SRI dimensions must be >= ceil(bound_w / tile_size)
    // x ceil(bound_h / tile_size) across all bound RTVs and DSV.
    let req_tx = max_bound_w.max(rt_width).div_ceil(tile_size);
    let req_ty = max_bound_h.max(rt_height).div_ceil(tile_size);
    sri_tiles_x >= req_tx && sri_tiles_y >= req_ty
}

/// Pure foveated Tier-2 Shading Rate Image generator with configurable inner
/// (`1x1`), mid (`2x1`/`1x2`), and optional extreme (`2x4`/`4x2` when
/// `additional_rates` is supported) normalized ellipse radii.
fn build_foveated_tiles_with_radii(
    width: u32,
    height: u32,
    tile_size: u32,
    inner_radius: f32,
    mid_radius: f32,
    extreme_radius: Option<f32>,
) -> (u32, u32, Vec<u8>) {
    if width == 0 || height == 0 || tile_size == 0 {
        return (0, 0, Vec::new());
    }
    let tiles_x = width.div_ceil(tile_size);
    let tiles_y = height.div_ceil(tile_size);
    let mut data = vec![RATE_1X1; (tiles_x as usize) * (tiles_y as usize)];
    let w_f = width as f32;
    let h_f = height as f32;
    let tile_f = tile_size as f32;
    let inner_r2 = inner_radius * inner_radius;
    let mid_r2 = mid_radius * mid_radius;
    let extreme_r2 = extreme_radius.map(|r| r * r);

    for ty in 0..tiles_y {
        let py = ((ty as f32 + 0.5) * tile_f).min(h_f);
        let ny = (py / h_f) * 2.0 - 1.0;
        let ny2 = ny * ny;
        let row_offset = (ty as usize) * (tiles_x as usize);
        for tx in 0..tiles_x {
            let px = ((tx as f32 + 0.5) * tile_f).min(w_f);
            let nx = (px / w_f) * 2.0 - 1.0;
            let r2 = nx * nx + ny2;
            let rate = if r2 <= inner_r2 {
                RATE_1X1
            } else if r2 <= mid_r2 {
                if nx.abs() >= ny.abs() {
                    RATE_2X1
                } else {
                    RATE_1X2
                }
            } else if let Some(ext_r2) = extreme_r2
                && r2 > ext_r2
            {
                if nx.abs() >= ny.abs() {
                    RATE_2X4
                } else {
                    RATE_4X2
                }
            } else {
                RATE_2X2
            };
            data[row_offset + tx as usize] = rate;
        }
    }
    (tiles_x, tiles_y, data)
}

/// Returns `(inner_radius, mid_radius, extreme_radius_opt)` for a `(mode, tier, additional_rates)` tuple.
const fn radii_for(mode: Mode, tier: MotionTier, additional_rates: bool) -> (f32, f32, Option<f32>) {
    match (mode, tier) {
        (Mode::FoveatedAggressive, MotionTier::Still) => {
            (FOVEA_AGGRESSIVE_INNER_RADIUS, FOVEA_AGGRESSIVE_MID_RADIUS, None)
        }
        (_, MotionTier::Still) => (FOVEA_INNER_RADIUS, FOVEA_MID_RADIUS, None),
        (Mode::FoveatedAggressive, MotionTier::Moving) => {
            (FOVEA_AGGRESSIVE_MOVING_INNER_RADIUS, FOVEA_AGGRESSIVE_MOVING_MID_RADIUS, None)
        }
        (_, MotionTier::Moving) => (FOVEA_MOVING_INNER_RADIUS, FOVEA_MOVING_MID_RADIUS, None),
        (_, MotionTier::FastPan) => (
            FOVEA_FAST_INNER_RADIUS,
            FOVEA_FAST_MID_RADIUS,
            if additional_rates {
                Some(FOVEA_FAST_EXTREME_RADIUS)
            } else {
                None
            },
        ),
    }
}

/// Pure foveated Tier-2 Shading Rate Image generator (`Mode::Foveated`, `MotionTier::Still`):
///
/// Produces `(tiles_x, tiles_y, data)` as an `R8_UINT` row-major tile grid where:
/// - Inner `~68%` radius ellipse (screen center): `0x0` (`1x1` native pixel sharpness)
/// - Mid-periphery ring (`~68%..=86%` radius): `0x4` (`2x1`) on left/right edges or
///   `0x1` (`1x2`) on top/bottom edges
/// - Far outer borders/corners (`> 86%` radius): `0x5` (`2x2`, 1/4 pixel-shader cost)
pub fn build_foveated_tiles(width: u32, height: u32, tile_size: u32) -> (u32, u32, Vec<u8>) {
    build_foveated_tiles_with_radii(
        width,
        height,
        tile_size,
        FOVEA_INNER_RADIUS,
        FOVEA_MID_RADIUS,
        None,
    )
}

/// Pure foveated Tier-2 Shading Rate Image generator for a specific [`Mode`] at `MotionTier::Still`:
/// - `Mode::FoveatedAggressive` (`VRS++`): `0.55` inner `1x1`, `0.55..=0.76` mid `2x1`/`1x2`, `> 0.76` outer `2x2`
/// - Otherwise (`Mode::Foveated`): `0.68` inner `1x1`, `0.68..=0.86` mid `2x1`/`1x2`, `> 0.86` outer `2x2`
pub fn build_foveated_tiles_for_mode(
    mode: Mode,
    width: u32,
    height: u32,
    tile_size: u32,
) -> (u32, u32, Vec<u8>) {
    build_foveated_tiles_for_tier(mode, MotionTier::Still, width, height, tile_size, false)
}

/// Pure VelocityVRS Tier-2 Shading Rate Image generator for a specific `(mode, tier, additional_rates)`.
/// Emits `RATE_2X4` (`0x6`) / `RATE_4X2` (`0x9`) beyond `0.86` radius ONLY on
/// `MotionTier::FastPan` when `additional_rates` is `true`.
pub fn build_foveated_tiles_for_tier(
    mode: Mode,
    tier: MotionTier,
    width: u32,
    height: u32,
    tile_size: u32,
    additional_rates: bool,
) -> (u32, u32, Vec<u8>) {
    let (inner, mid, extreme) = radii_for(mode, tier, additional_rates);
    build_foveated_tiles_with_radii(width, height, tile_size, inner, mid, extreme)
}

/// Ensures the cached 3-tier VelocityVRS Shading Rate Image bank matches
/// `(width, height)` and the active foveated mode, uploading all 3 immutable
/// `D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE` `R8_UINT` `Texture2D`s once when
/// first needed or after a swapchain resize.
pub(crate) fn ensure_foveated_image(host: &Host, width: u32, height: u32) {
    let m = mode();
    if width == 0 || height == 0 || !m.is_foveated() {
        return;
    }
    let c = caps(host);
    if c.tier < 2 || c.tile_size == 0 {
        return;
    }
    // Fast path: read lock check.
    if let Ok(guard) = FOVEATED_CACHE.read()
        && let Some(bank) = guard.as_ref()
        && bank.matches(width, height, c.tile_size, m, c.additional_rates)
    {
        return;
    }
    let _build = FOVEATED_BUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Double-check after acquiring build lock.
    if let Ok(guard) = FOVEATED_CACHE.read()
        && let Some(bank) = guard.as_ref()
        && bank.matches(width, height, c.tile_size, m, c.additional_rates)
    {
        return;
    }
    match upload_foveated_bank(host, width, height, c.tile_size, m, c.additional_rates) {
        Ok(bank) => {
            let tag = label_for(m, c).unwrap_or("VRS+");
            let tiles_x = bank.tiers[0].tiles_x;
            let tiles_y = bank.tiers[0].tiles_y;
            tracing::info!(
                width,
                height,
                tile_size = c.tile_size,
                tiles_x,
                tiles_y,
                additional_rates = c.additional_rates,
                mode = ?m,
                "{tag}: uploaded 3-tier VelocityVRS shading rate image bank"
            );
            {
                let mut guard = FOVEATED_CACHE.write().unwrap_or_else(|e| e.into_inner());
                *guard = Some(bank);
            }
            SRI_EPOCH.fetch_add(1, Ordering::Release);
        }
        Err(error) => {
            if !FOVEATED_WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    width,
                    height,
                    tile_size = c.tile_size,
                    mode = ?m,
                    %error,
                    "VRS+: failed to upload 3-tier VelocityVRS shading rate image bank; falling back to native VRS"
                );
            }
        }
    }
}

/// Returns the cached Tier-2 Shading Rate Image for the current 3D scene render
/// resolution:
/// - In `Mode::Adaptive` / `Mode::AdaptiveAggressive` (GPU CAS-VRS): returns the
///   most recently published GPU-computed contrast+motion `R8_UINT` SRI sized to
///   the active upscaler render resolution (returns `None` on frame 0 until the
///   first upscaler dispatch produces a valid SRI).
/// - In `Mode::Foveated` / `Mode::FoveatedAggressive` (VelocityVRS): sizes the
///   3-tier bank to the active upscaler render resolution (falling back to
///   `swapchain_size()` when native/unscaled) so DLSS Quality/Balanced/Performance
///   3D G-buffer and lighting passes are NEVER rejected by the 75% size filter.
pub(crate) fn foveated_image(host: &Host) -> Option<Arc<FoveatedImage>> {
    let m = mode();
    if !m.is_sri_mode() {
        return None;
    }
    let c = caps(host);
    if c.tier < 2 || c.tile_size == 0 {
        return None;
    }
    if m.is_adaptive() {
        let guard = CAS_ACTIVE_SRI.read().unwrap_or_else(|e| e.into_inner());
        return guard
            .as_ref()
            .filter(|img| img.tile_size == c.tile_size)
            .map(Arc::clone);
    }
    let (out_w, out_h) = crate::dlss::dispatch_sizes()
        .map(|s| (s[0], s[1]))
        .or_else(crate::host::swapchain_size)?;
    let tier = active_tier().as_usize();
    {
        let guard = FOVEATED_CACHE.read().unwrap_or_else(|e| e.into_inner());
        if let Some(bank) = guard.as_ref()
            && bank.matches(out_w, out_h, c.tile_size, m, c.additional_rates)
        {
            return Some(Arc::clone(&bank.tiers[tier]));
        }
    }
    ensure_foveated_image(host, out_w, out_h);
    let guard = FOVEATED_CACHE.read().unwrap_or_else(|e| e.into_inner());
    guard
        .as_ref()
        .filter(|bank| bank.matches(out_w, out_h, c.tile_size, m, c.additional_rates))
        .map(|bank| Arc::clone(&bank.tiers[tier]))
}

fn upload_foveated_bank(
    host: &Host,
    width: u32,
    height: u32,
    tile_size: u32,
    mode: Mode,
    additional_rates: bool,
) -> windows::core::Result<FoveatedBank> {
    let grids = MotionTier::ALL.map(|tier| {
        build_foveated_tiles_for_tier(mode, tier, width, height, tile_size, additional_rates)
    });
    let (tiles_x, tiles_y, _) = &grids[0];
    let (tiles_x, tiles_y) = (*tiles_x, *tiles_y);
    if tiles_x == 0 || tiles_y == 0 {
        return Err(windows::core::Error::empty());
    }

    let tex_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: u64::from(tiles_x),
        Height: tiles_y,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8_UINT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };

    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut total_bytes = 0u64;
    // SAFETY: queries footprint for subresource 0 of `tex_desc`.
    unsafe {
        host.device.GetCopyableFootprints(
            &tex_desc,
            0,
            1,
            0,
            Some(&mut footprint),
            None,
            None,
            Some(&mut total_bytes),
        );
    }

    let default_heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let upload_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: total_bytes.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let upload_heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        ..Default::default()
    };

    let row_pitch = footprint.Footprint.RowPitch as usize;
    let row_bytes = tiles_x as usize;

    let mut resources: Vec<ID3D12Resource> = Vec::with_capacity(3);
    let mut uploads: Vec<ID3D12Resource> = Vec::with_capacity(3);

    for (_, _, tiles) in &grids {
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: valid device, heap props, texture desc, and initial COPY_DEST state.
        unsafe {
            host.device.CreateCommittedResource(
                &default_heap,
                D3D12_HEAP_FLAG_NONE,
                &tex_desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut resource,
            )?;
        }
        let resource = resource.ok_or_else(windows::core::Error::empty)?;

        let mut upload: Option<ID3D12Resource> = None;
        // SAFETY: valid upload buffer allocation.
        unsafe {
            host.device.CreateCommittedResource(
                &upload_heap,
                D3D12_HEAP_FLAG_NONE,
                &upload_desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload,
            )?;
        }
        let upload = upload.ok_or_else(windows::core::Error::empty)?;

        let mut mapped: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: mapping upload buffer to write row-aligned R8_UINT shading rate tiles.
        unsafe {
            upload.Map(0, None, Some(&mut mapped))?;
            let dst_base = mapped.cast::<u8>().add(footprint.Offset as usize);
            for y in 0..tiles_y as usize {
                std::ptr::copy_nonoverlapping(
                    tiles.as_ptr().add(y * row_bytes),
                    dst_base.add(y * row_pitch),
                    row_bytes,
                );
            }
            upload.Unmap(0, None);
        }

        resources.push(resource);
        uploads.push(upload);
    }

    // One-shot direct command list: upload all 3 tiers and transition each
    // COPY_DEST -> SHADING_RATE_SOURCE once permanently (zero per-frame uploads
    // or barriers).
    // SAFETY: valid device creating temporary allocator and direct command list.
    let (allocator, list): (ID3D12CommandAllocator, ID3D12GraphicsCommandList) = unsafe {
        let allocator: ID3D12CommandAllocator =
            host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList =
            host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
        (allocator, list)
    };

    for i in 0..3 {
        let mut dst_loc = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(resources[i].clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let mut src_loc = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(uploads[i].clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        // SAFETY: open direct list, valid source/dest locations; drop cloned COM refs after copy.
        unsafe {
            list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
            std::mem::ManuallyDrop::drop(&mut dst_loc.pResource);
            std::mem::ManuallyDrop::drop(&mut src_loc.pResource);
        }
    }

    let barriers = [
        crate::host::transition(
            &resources[0],
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE,
        ),
        crate::host::transition(
            &resources[1],
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE,
        ),
        crate::host::transition(
            &resources[2],
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE,
        ),
    ];

    // SAFETY: open direct list with valid transition barriers for all 3 textures.
    let record_res = unsafe {
        list.ResourceBarrier(&barriers);
        list.Close()
    };
    record_res?;

    // Execute on graphics queue and wait synchronously so `uploads`, `list`, and `allocator`
    // can be dropped immediately and all 3 textures are guaranteed ready in SHADING_RATE_SOURCE.
    host.run_one_shot(&list)?;
    drop(list);
    drop(allocator);
    drop(uploads);

    let mut tiers_vec: Vec<Arc<FoveatedImage>> = Vec::with_capacity(3);
    for resource in resources {
        let unknown = resource.cast::<IUnknown>()?;
        let raw = resource.as_raw() as usize;
        tiers_vec.push(Arc::new(FoveatedImage {
            resource,
            unknown,
            raw,
            width,
            height,
            tiles_x,
            tiles_y,
            tile_size,
        }));
    }
    let tiers: [Arc<FoveatedImage>; 3] = tiers_vec
        .try_into()
        .map_err(|_| windows::core::Error::empty())?;

    Ok(FoveatedBank {
        tiers,
        width,
        height,
        tile_size,
        mode,
        additional_rates,
    })
}

/// Resets host VRS state to `1x1` with no shading rate image on a direct command list
/// (e.g. before internal helper passes like depth-twin plane draws).
pub(crate) fn reset_on_list(host: &Host, list: &ID3D12GraphicsCommandList7) {
    if mode() == Mode::Off {
        return;
    }
    let c = caps(host);
    if c.tier == 0 {
        return;
    }
    // SAFETY: an open direct command list on a VRS-capable device; List7 inherits List5.
    unsafe {
        if c.tier >= 2 {
            list.RSSetShadingRateImage(None);
        }
        list.RSSetShadingRate(D3D12_SHADING_RATE_1X1, None);
    }
}

// ---------------------------------------------------------------------------
// GPU Content-Adaptive Contrast + Motion VRS Tier 2 (CAS-VRS)
// ---------------------------------------------------------------------------

/// Most recently published GPU-generated CAS-VRS Shading Rate Image, read
/// lock-free/RwLock-fast by `draw.rs::sync_vrs` for all eligible 3D scene draws.
static CAS_ACTIVE_SRI: RwLock<Option<Arc<FoveatedImage>>> = RwLock::new(None);
static CAS_GIVEN_UP: OnceLock<String> = OnceLock::new();
static CAS_PASS: OnceLock<Option<CasVrsPass>> = OnceLock::new();
static CAS_PASSES: AtomicU64 = AtomicU64::new(0);

/// Ring buffer descriptor heap capacity for CAS-VRS (4 views per dispatch:
/// color SRV, motion-vector SRV, previous-frame SRI SRV, current R8_UINT SRI UAV -> 32 in-flight dispatches).
const CAS_VIEWS: u32 = 128;
/// Balanced Weber-contrast threshold for `Mode::Adaptive` (`VRS·A`).
const CAS_THRESH_BALANCED: f32 = 0.048;
/// Aggressive Weber-contrast threshold for `Mode::AdaptiveAggressive` (`VRS·A+`).
const CAS_THRESH_AGGRESSIVE: f32 = 0.075;

#[repr(C)]
#[derive(Clone, Copy)]
struct CasParams {
    render_w: u32,
    render_h: u32,
    tiles_x: u32,
    tiles_y: u32,
    tile_size: u32,
    has_mvec: u32,
    hdr: u32,
    force_1x1: u32,
    thresh_base: f32,
    mv_scale_x: f32,
    mv_scale_y: f32,
    has_prev: u32,
}

const CAS_CONSTANTS: u32 = (size_of::<CasParams>() / 4) as u32;
const _: () = assert!(CAS_CONSTANTS == 12);

const CAS_VRS_HLSL: &str = r#"
cbuffer CasParams : register(b0) {
    uint g_render_w;
    uint g_render_h;
    uint g_tiles_x;
    uint g_tiles_y;
    uint g_tile_size;
    uint g_has_mvec;
    uint g_hdr;
    uint g_force_1x1;
    float g_thresh_base;
    float g_mv_scale_x;
    float g_mv_scale_y;
    uint g_has_prev;
};

Texture2D<float4> g_color    : register(t0);
Texture2D<float4> g_mvec     : register(t1);
Texture2D<uint>   g_prev_sri : register(t2);
RWTexture2D<uint> g_sri      : register(u0);

float perceptual_luma(int2 p, int2 max_p) {
    int2 q = clamp(p, int2(0, 0), max_p);
    float3 c = g_color.Load(int3(q, 0)).rgb;
    c = float3(
        (c.r > 0.0) ? min(c.r, 65000.0) : 0.0,
        (c.g > 0.0) ? min(c.g, 65000.0) : 0.0,
        (c.b > 0.0) ? min(c.b, 65000.0) : 0.0
    );
    float y = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    return (g_hdr != 0u) ? sqrt(y / (1.0 + y)) : saturate(y);
}

[numthreads(8, 8, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint tx = tid.x;
    uint ty = tid.y;
    if (tx >= g_tiles_x || ty >= g_tiles_y) {
        return;
    }
    if (g_force_1x1 != 0u) {
        g_sri[uint2(tx, ty)] = 0u;
        return;
    }

    uint cw = 0u, ch = 0u;
    g_color.GetDimensions(cw, ch);
    int2 max_p = int2((int)min(cw, g_render_w) - 1, (int)min(ch, g_render_h) - 1);
    if (max_p.x < 1 || max_p.y < 1) {
        g_sri[uint2(tx, ty)] = 0u;
        return;
    }

    // Stratified 4x4 luminance probe grid across the tile (16 taps total).
    float step_f = max((float)g_tile_size * 0.25, 1.0);
    float2 origin = float2((float)(tx * g_tile_size), (float)(ty * g_tile_size));

    float l[4][4];
    float min_y = 1e9;
    float max_y = 0.0;
    float sum_y = 0.0;

    [unroll]
    for (uint j = 0u; j < 4u; ++j) {
        int py = (int)(origin.y + ((float)j + 0.5) * step_f);
        [unroll]
        for (uint i = 0u; i < 4u; ++i) {
            int px = (int)(origin.x + ((float)i + 0.5) * step_f);
            float y = perceptual_luma(int2(px, py), max_p);
            l[j][i] = y;
            min_y = min(min_y, y);
            max_y = max(max_y, y);
            sum_y += y;
        }
    }

    float dx_max = 0.0;
    float dy_max = 0.0;
    [unroll]
    for (uint j = 0u; j < 4u; ++j) {
        [unroll]
        for (uint i = 0u; i < 3u; ++i) {
            dx_max = max(dx_max, abs(l[j][i + 1u] - l[j][i]));
        }
    }
    [unroll]
    for (uint j = 0u; j < 3u; ++j) {
        [unroll]
        for (uint i = 0u; i < 4u; ++i) {
            dy_max = max(dy_max, abs(l[j + 1u][i] - l[j][i]));
        }
    }

    // Conservative minimum tile velocity (4 probes): only relaxes shading rate
    // when the entire tile is moving coherently (e.g. fast pan/driving), keeping
    // stationary silhouettes overlapping a moving background at 1x1.
    float mv_min = 0.0;
    if (g_has_mvec != 0u) {
        uint mw = 0u, mh = 0u;
        g_mvec.GetDimensions(mw, mh);
        if (mw > 1u && mh > 1u) {
            float2 mv_ratio = float2((float)mw / max((float)g_render_w, 1.0), (float)mh / max((float)g_render_h, 1.0));
            int2 mv_max_p = int2((int)mw - 1, (int)mh - 1);
            float m0 = 1e9;
            [unroll]
            for (uint j = 0u; j < 2u; ++j) {
                [unroll]
                for (uint i = 0u; i < 2u; ++i) {
                    float2 sp = (origin + float2(((float)i + 0.5) * (float)g_tile_size * 0.5, ((float)j + 0.5) * (float)g_tile_size * 0.5)) * mv_ratio;
                    int2 mp = clamp(int2(sp), int2(0, 0), mv_max_p);
                    float2 v = g_mvec.Load(int3(mp, 0)).xy * float2(g_mv_scale_x, g_mv_scale_y);
                    float mag = (abs(v.x) < 1e4 && abs(v.y) < 1e4) ? length(v) : 0.0;
                    m0 = min(m0, mag);
                }
            }
            mv_min = (m0 < 1e8) ? m0 : 0.0;
        }
    }

    float avg_y = sum_y * 0.0625;
    float range_y = max_y - min_y;
    float denom = max(avg_y, 0.05);
    float cx = dx_max / denom;
    float cy = dy_max / denom;
    float cr = range_y / denom;

    // Dark-glass / specular-reflection guard: keep low-luminance tiles with
    // visible specular glint or subtle reflection detail at crisp 1x1.
    if (avg_y < 0.075 && range_y > 0.020) {
        g_sri[uint2(tx, ty)] = 0u;
        return;
    }

    // Tighten contrast threshold slightly inside the central focus zone so
    // protagonist face/crosshair/HUD remain razor-sharp.
    float nx = ((float)tx + 0.5) / max((float)g_tiles_x, 1.0) * 2.0 - 1.0;
    float ny = ((float)ty + 0.5) / max((float)g_tiles_y, 1.0) * 2.0 - 1.0;
    float center_guard = (abs(nx) < 0.22 && abs(ny) < 0.22) ? 0.72 : 1.0;
    float vel_boost = 1.0 + saturate((mv_min - 3.5) / 16.0) * 0.75;
    float th = g_thresh_base * center_guard * vel_boost;

    // Temporal Schmitt-trigger hysteresis against previous frame's SRI:
    // requires lower contrast (0.80x) to enter coarse shading and higher contrast
    // (1.20x) to exit back to 1x1, eliminating frame-to-frame 16x16 tile flicker.
    uint prev_rate = (g_has_prev != 0u) ? g_prev_sri.Load(int3((int)tx, (int)ty, 0)) : 0u;
    float enter_th = th * 0.80;
    float stay_th = th * 1.20;
    float th_x = ((prev_rate == 4u) || (prev_rate == 5u)) ? stay_th : enter_th;
    float th_y = ((prev_rate == 1u) || (prev_rate == 5u)) ? stay_th : enter_th;
    float th_r = (prev_rate != 0u) ? stay_th : enter_th;

    bool coarse_x = (cx < th_x);
    bool coarse_y = (cy < th_y);

    uint rate = 0u; // RATE_1X1
    if (coarse_x && coarse_y && cr < th_r * 1.40) {
        rate = 5u; // RATE_2X2
    } else if (coarse_x && cr < th_r * 2.0) {
        rate = 4u; // RATE_2X1
    } else if (coarse_y && cr < th_r * 2.0) {
        rate = 1u; // RATE_1X2
    }
    g_sri[uint2(tx, ty)] = rate;
}
"#;

struct CasRing {
    slots: [Arc<FoveatedImage>; 3],
    width: u32,
    height: u32,
    tile_size: u32,
    cursor: usize,
}

struct CasVrsPass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    ring: Mutex<Option<CasRing>>,
}

// SAFETY: D3D12 objects are free-threaded; descriptor slots rotate through a ring
// and `ring` is synchronized via `Mutex`.
unsafe impl Send for CasVrsPass {}
// SAFETY: as above.
unsafe impl Sync for CasVrsPass {}

fn cas_give_up(why: String) {
    if CAS_GIVEN_UP.set(why.clone()).is_ok() {
        tracing::warn!("VRS·A: GPU Content-Adaptive VRS disabled for this run: {why}");
    }
}

/// Maps common typeless DXGI texture formats to concrete float/unorm SRV formats
/// so `CreateShaderResourceView` never fails on typeless G-buffer/color/mvec targets.
pub(crate) const fn srv_format_for(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R16G16_TYPELESS => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        other => other,
    }
}

impl CasVrsPass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        use windows::core::s;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let ranges = [
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 3,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 0,
            },
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                NumDescriptors: 1,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 3,
            },
        ];
        let params = [
            crate::host::root_param_constants(0, CAS_CONSTANTS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: ranges.len() as u32,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let code = crate::host::compile(CAS_VRS_HLSL, s!("main"), s!("cs_5_1"))?;
        // SAFETY: valid D3D12 device, root signature desc, bytecode, and descriptor heap desc.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline: ID3D12PipelineState = device.CreateComputePipelineState(
                &D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                },
            )?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: CAS_VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Self {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                pipeline,
                ring: Mutex::new(None),
            })
        }
    }

    fn next_target(
        &self,
        device: &ID3D12Device,
        width: u32,
        height: u32,
        tile_size: u32,
    ) -> windows::core::Result<Arc<FoveatedImage>> {
        let mut guard = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let needs_rebuild = guard.as_ref().is_none_or(|r| {
            r.width != width || r.height != height || r.tile_size != tile_size
        });
        if needs_rebuild {
            let tiles_x = width.div_ceil(tile_size);
            let tiles_y = height.div_ceil(tile_size);
            if tiles_x == 0 || tiles_y == 0 {
                return Err(windows::core::Error::empty());
            }
            let tex_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: u64::from(tiles_x),
                Height: tiles_y,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8_UINT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            };
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let mut made = Vec::with_capacity(3);
            for _ in 0..3 {
                let mut res: Option<ID3D12Resource> = None;
                // SAFETY: valid R8_UINT UAV texture created in SHADING_RATE_SOURCE.
                unsafe {
                    device.CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &tex_desc,
                        D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE,
                        None,
                        &mut res,
                    )?;
                }
                let resource = res.ok_or_else(windows::core::Error::empty)?;
                let unknown = resource.cast::<IUnknown>()?;
                let raw = resource.as_raw() as usize;
                made.push(Arc::new(FoveatedImage {
                    resource,
                    unknown,
                    raw,
                    width,
                    height,
                    tiles_x,
                    tiles_y,
                    tile_size,
                }));
            }
            let slots: [Arc<FoveatedImage>; 3] = made
                .try_into()
                .map_err(|_| windows::core::Error::empty())?;
            tracing::info!(
                width,
                height,
                tile_size,
                tiles_x,
                tiles_y,
                mode = ?mode(),
                "VRS·A: allocated triple-buffered GPU Content-Adaptive Shading Rate Image ring"
            );
            *guard = Some(CasRing {
                slots,
                width,
                height,
                tile_size,
                cursor: 0,
            });
        }
        let ring = guard.as_mut().expect("CasRing initialized above");
        let idx = ring.cursor % 3;
        ring.cursor = ring.cursor.wrapping_add(1);
        Ok(Arc::clone(&ring.slots[idx]))
    }
}

fn cas_pass(device: &ID3D12Device) -> Option<&'static CasVrsPass> {
    CAS_PASS
        .get_or_init(|| match CasVrsPass::new(device) {
            Ok(p) => Some(p),
            Err(e) => {
                cas_give_up(format!("pipeline init failed ({e})"));
                None
            }
        })
        .as_ref()
}

/// Dispatches the lightweight GPU Content-Adaptive Contrast + Motion VRS Tier-2
/// compute pass reading the pre-upscale HDR `color` and optional `mvec` textures
/// (already in `NON_PIXEL_SHADER_RESOURCE` state during `dlss::dispatch`) and
/// writing the triple-buffered `R8_UINT` Shading Rate Image for the next frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_cas_vrs(
    list: &HostList,
    state: &mut crate::draw::State,
    color: &ID3D12Resource,
    mvec: Option<&ID3D12Resource>,
    render: [u32; 2],
    mv_scale: [f32; 2],
    hdr: bool,
    reset: bool,
) {
    let m = mode();
    if !m.is_adaptive() || CAS_GIVEN_UP.get().is_some() {
        return;
    }
    if render[0] < 64 || render[1] < 64 {
        return;
    }
    let Some(host) = crate::host::host() else {
        return;
    };
    let c = caps(host);
    if c.tier < 2 || c.tile_size == 0 {
        return;
    }
    let Some(pass) = cas_pass(&host.device) else {
        return;
    };
    // SAFETY: live color resource.
    let color_desc = unsafe { color.GetDesc() };
    if color_desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || color_desc.SampleDesc.Count != 1
        || color_desc.Width < u64::from(render[0])
        || color_desc.Height < render[1]
    {
        return;
    }
    let mvec_checked = mvec.filter(|mv| {
        // SAFETY: live motion-vector resource.
        let d = unsafe { mv.GetDesc() };
        d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.SampleDesc.Count == 1
    });
    let dst = match pass.next_target(&host.device, render[0], render[1], c.tile_size) {
        Ok(t) => t,
        Err(e) => {
            cas_give_up(format!("SRI target allocation failed ({e})"));
            return;
        }
    };

    let prev_sri = {
        let guard = CAS_ACTIVE_SRI.read().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|p| p.tiles_x == dst.tiles_x && p.tiles_y == dst.tiles_y && p.raw != dst.raw)
            .map(Arc::clone)
    };
    let has_prev = prev_sri.is_some() && !reset;

    let thresh_base = match m {
        Mode::AdaptiveAggressive => CAS_THRESH_AGGRESSIVE,
        _ => CAS_THRESH_BALANCED,
    };
    let sx = if mv_scale[0].is_finite() && mv_scale[0] != 0.0 { mv_scale[0] } else { 1.0 };
    let sy = if mv_scale[1].is_finite() && mv_scale[1] != 0.0 { mv_scale[1] } else { 1.0 };
    let params = CasParams {
        render_w: render[0],
        render_h: render[1],
        tiles_x: dst.tiles_x,
        tiles_y: dst.tiles_y,
        tile_size: c.tile_size,
        has_mvec: u32::from(mvec_checked.is_some()),
        hdr: u32::from(hdr),
        force_1x1: u32::from(reset),
        thresh_base,
        mv_scale_x: sx,
        mv_scale_y: sy,
        has_prev: u32::from(has_prev),
    };

    let color_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: srv_format_for(color_desc.Format),
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let (mvec_res, mvec_fmt) = match mvec_checked {
        Some(mv) => {
            // SAFETY: live motion-vector resource.
            let d = unsafe { mv.GetDesc() };
            (mv, srv_format_for(d.Format))
        }
        None => (color, srv_format_for(color_desc.Format)),
    };
    let mvec_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: mvec_fmt,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let prev_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8_UINT,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let sri_uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R8_UINT,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
        },
    };

    let slot = (pass.next.fetch_add(1, Ordering::Relaxed) % (CAS_VIEWS / 4)) * 4;
    let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: pass.cpu + ((slot + at) * pass.step) as usize,
    };

    let to_uav = crate::host::transition(
        &dst.resource,
        D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    );
    let to_sri = crate::host::transition(
        &dst.resource,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE,
    );

    crate::cardzones::own(list, "layer: GPU Content-Adaptive VRS (CAS-VRS)");
    let l = &list.list;
    // SAFETY: open direct command list; `color` and `mvec` are in NON_PIXEL_SHADER_RESOURCE
    // from `dlss::dispatch`; `prev_sri` (when present) is bracketed SHADING_RATE_SOURCE ->
    // NON_PIXEL_SHADER_RESOURCE -> SHADING_RATE_SOURCE; `dst` is bracketed SHADING_RATE_SOURCE
    // -> UNORDERED_ACCESS -> SHADING_RATE_SOURCE; all kept alive on `list`.
    unsafe {
        host.device.CreateShaderResourceView(color, Some(&color_srv), cpu(0));
        host.device.CreateShaderResourceView(mvec_res, Some(&mvec_srv), cpu(1));
        if let Some(ref prev) = prev_sri {
            host.device.CreateShaderResourceView(&prev.resource, Some(&prev_srv), cpu(2));
        } else {
            host.device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&prev_srv), cpu(2));
        }
        host.device.CreateUnorderedAccessView(&dst.resource, None::<&ID3D12Resource>, Some(&sri_uav), cpu(3));
        if let Some(ref prev) = prev_sri && has_prev {
            let prev_to_srv = crate::host::transition(
                &prev.resource,
                D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            );
            l.ResourceBarrier(&[to_uav, prev_to_srv]);
        } else {
            l.ResourceBarrier(&[to_uav]);
        }
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetPipelineState(&pass.pipeline);
        l.SetComputeRoot32BitConstants(0, CAS_CONSTANTS, (&raw const params).cast(), 0);
        l.SetComputeRootDescriptorTable(
            1,
            D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) },
        );
        l.Dispatch(dst.tiles_x.div_ceil(8), dst.tiles_y.div_ceil(8), 1);
        if let Some(ref prev) = prev_sri && has_prev {
            let prev_to_sri = crate::host::transition(
                &prev.resource,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE,
            );
            l.ResourceBarrier(&[to_sri, prev_to_sri]);
        } else {
            l.ResourceBarrier(&[to_sri]);
        }
    }
    if let Some(ref prev) = prev_sri {
        list.keep(&prev.resource);
    }
    list.keep(&dst.resource);
    state.after_foreign(list);

    {
        let mut active = CAS_ACTIVE_SRI.write().unwrap_or_else(|e| e.into_inner());
        *active = Some(dst);
    }
    SRI_EPOCH.fetch_add(1, Ordering::Release);
    CAS_PASSES.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests;
