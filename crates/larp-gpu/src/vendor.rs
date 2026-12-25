//! Host adapter policy. Only the selected adapter publishes translator settings.
//! Candidate selection, the guest DXGI shim and offline translation are distinct.
use std::env::VarError;
use std::sync::{LazyLock, OnceLock};

use larp_shader::emit;

pub(crate) const AMD: u32 = 0x1002;
pub(crate) const NVIDIA: u32 = 0x10de;
const INTEL: u32 = 0x8086;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Other(u32),
}

impl From<u32> for Vendor {
    fn from(id: u32) -> Self {
        match id {
            NVIDIA => Self::Nvidia,
            AMD => Self::Amd,
            INTEL => Self::Intel,
            other => Self::Other(other),
        }
    }
}

impl Vendor {
    fn id(self) -> u32 {
        match self {
            Self::Nvidia => NVIDIA,
            Self::Amd => AMD,
            Self::Intel => INTEL,
            Self::Other(id) => id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GpuFamily {
    Rdna2,
    Rdna3,
    Rdna4,
    NvidiaBlackwell,
    Other,
}

impl GpuFamily {
    fn detect(vendor: Vendor, device: u32, name: &str) -> Self {
        match vendor {
            Vendor::Amd => match device {
                // Only the reported Navi 31-33 IDs are known safe for glass.
                // The RX 7600M XT (73F0) sits inside an older Navi range.
                0x744C | 0x747E | 0x73F0 | 0x7480 | 0x7483 | 0x7499 | 0x749F => Self::Rdna3,
                0x7550 | 0x7590 => Self::Rdna4,
                id if emit::rdna2_device(id) => Self::Rdna2,
                _ => Self::Other,
            },
            Vendor::Nvidia if blackwell(name) => Self::NvidiaBlackwell,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TranslatorPolicy {
    pub wine: bool,
    pub join_edges: bool,
    pub loop_exit: bool,
    pub uniform_first_lane: bool,
    pub kill_exclusions: &'static [u64],
    pub promoted_cbv_shift: bool,
}

impl TranslatorPolicy {
    fn resolve(
        wine: bool,
        native_amd: bool,
        family: GpuFamily,
        read: impl Fn(&str) -> Result<String, VarError>,
    ) -> Self {
        let enabled = |name| read(name).is_ok_and(|v| v.trim() == "1");
        Self {
            wine,
            // VGLALALA, vodka-rdna #164. Keep Wine on the original CFG.
            join_edges: match read("LARP_JOIN_EDGES").as_deref().map(str::trim) {
                Ok("1") => true,
                Ok("0") => false,
                _ => native_amd,
            },
            loop_exit: enabled("LARP_LOOP_EXIT"),
            uniform_first_lane: enabled("LARP_UNIFORM_FIRST_LANE"),
            // #1928 and VGLALALA's vodka-rdna #87: native glass only.
            kill_exclusions: if native_amd && family != GpuFamily::Rdna2 {
                &[0xc5d4_ff74_b695_d1f2]
            } else {
                &[]
            },
            promoted_cbv_shift: read("LARP_PROMOTED_CBV_SHIFT")
                .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TranslationProfile {
    Nvidia,
    Amd,
    AmdRdna2,
    AmdRdna4,
    AmdWine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranslationFixture {
    pub vendor_id: u32,
    pub device_id: u32,
    pub wine: bool,
    pub max_wave: u32,
    pub null_slot: u32,
}

impl TranslationProfile {
    pub const ALL: [Self; 5] = [Self::Nvidia, Self::Amd, Self::AmdRdna2, Self::AmdRdna4, Self::AmdWine];

    pub fn name(self) -> &'static str {
        emit::key::PROFILES[self as usize]
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    pub fn fixture(self) -> TranslationFixture {
        let (vendor_id, device_id, max_wave) = match self {
            Self::Nvidia => (NVIDIA, 0x2484, 32),
            Self::Amd | Self::AmdWine => (AMD, 0x744c, 64),
            Self::AmdRdna2 => (AMD, 0x73df, 64),
            Self::AmdRdna4 => (AMD, 0x7550, 64),
        };
        TranslationFixture {
            vendor_id,
            device_id,
            wine: self == Self::AmdWine,
            max_wave,
            null_slot: 999_999,
        }
    }
}

pub(crate) struct HostPolicy {
    pub translator: TranslatorPolicy,
    pub translation_supported: bool,
    pub vendor: Vendor,
    pub device_id: u32,
    pub family: GpuFamily,
    // Queried only for the native Blackwell shadow workaround.
    pub driver_version: Option<u64>,
    pub shadow_od: bool,
    pub journal_startup_psos: bool,
    pub static_sampler_order_nvidia: bool,
    pub adaptive_driver_cache: bool,
    pub skip_amd_glass_prepass: bool,
    glass_setting: &'static str,
    pub compiler_guard: bool,
    pub pipeline_worker_cap: Option<usize>,
    pub probe_large_heap: bool,
    pub radeon_descriptor_holds: bool,
    pub cbv_stride_word: bool,
    pub tiles_after_copies: bool,
    pub tiled_alias_allowed: bool,
    pub whole_buffers: bool,
    pub limit_pager_budget: bool,
    pub drop_unbuilt_rt: bool,
    pub keep_blas_compaction: bool,
    pub compact_prebuilt_rt: bool,
    pub keep_updatable_rt_whole: bool,
    pub order_rt_position_copies: bool,
    // Snapshot for reporting. The translator owns this switch and its override.
    pub bvh_fences: bool,
}

impl HostPolicy {
    fn detect(
        vendor: Vendor,
        device_id: u32,
        name: &str,
        wine: bool,
        umd: impl FnOnce() -> Option<u64>,
        read: impl Fn(&str) -> Result<String, VarError>,
    ) -> Self {
        let family = GpuFamily::detect(vendor, device_id, name);
        let amd = vendor == Vendor::Amd;
        let native_nvidia = vendor == Vendor::Nvidia && !wine;
        let nvidia_wine = vendor == Vendor::Nvidia && wine;
        let driver_version = if !wine && family == GpuFamily::NvidiaBlackwell {
            umd()
        } else {
            None
        };
        // VGLALALA #1161, vodka-rdna #27 and v1.3.0 (#41, #47). The breakable-glass
        // prepass can hang or crash amdxc64 on RDNA 2 and 4. Resolve the override
        // once for both offline preparation and live creation, even with cached blobs.
        let (glass, glass_setting) = if amd {
            glass_override(read("LARP_AMD_GLASS_PREPASS"))
        } else {
            (None, "n/a")
        };
        let setting = |key: &str| read(key).ok();
        // Native AMD remains opt-in. Pool layout also checks both hardware tiers.
        let tiled_alias_allowed = match setting("LARP_ALIAS_TILED").as_deref().map(str::trim) {
            Some("0") => false,
            Some("1") => !wine,
            _ => !amd && !wine,
        };
        Self {
            translator: TranslatorPolicy::resolve(wine, amd && !wine, family, &read),
            translation_supported: match vendor {
                Vendor::Nvidia => name.split_ascii_whitespace().any(|s| s.eq_ignore_ascii_case("RTX")),
                Vendor::Amd => matches!(family, GpuFamily::Rdna2 | GpuFamily::Rdna3 | GpuFamily::Rdna4),
                _ => false,
            },
            vendor,
            device_id,
            family,
            driver_version,
            shadow_od: affected_shadow_driver(driver_version),
            journal_startup_psos: amd && wine,
            static_sampler_order_nvidia: native_nvidia,
            adaptive_driver_cache: native_nvidia,
            skip_amd_glass_prepass: amd && !glass.unwrap_or(family == GpuFamily::Rdna3),
            glass_setting,
            compiler_guard: cfg!(all(windows, target_env = "msvc", target_arch = "x86_64"))
                && compiler_guard(amd, wine, setting("LARP_COMPILER_GUARD").as_deref()),
            pipeline_worker_cap: amd.then_some(8),
            probe_large_heap: probe_large_heap(wine, amd, setting("LARP_UNCAPPED_VIEWS").as_deref()),
            radeon_descriptor_holds: amd,
            cbv_stride_word: amd,
            tiles_after_copies: new_tiles_after_copies(amd, setting("LARP_TILES_AFTER_COPIES").as_deref()),
            tiled_alias_allowed,
            whole_buffers: setting("LARP_WINE_NO_SPARSE").map_or(nvidia_wine, |v| v.trim() != "0"),
            limit_pager_budget: nvidia_wine,
            drop_unbuilt_rt: drop_unbuilt_for(amd, setting("LARP_DROP_UNBUILT_RT").as_deref()),
            keep_blas_compaction: amd,
            // Restrict the default to native NVIDIA. Clancy reported device
            // loss on the RX 9000 series during prebuilt copies.
            compact_prebuilt_rt: match setting("LARP_RT_COMPACT_PREBUILT").as_deref().map(str::trim) {
                Some("0") => false,
                Some("1") => true,
                _ => native_nvidia,
            },
            keep_updatable_rt_whole: nvidia_wine,
            order_rt_position_copies: nvidia_wine,
            bvh_fences: amd,
        }
    }

    pub(crate) fn defaults(
        vendor: Vendor,
        device: u32,
        name: &str,
        wine: bool,
        umd: impl FnOnce() -> Option<u64>,
    ) -> Self {
        Self::detect(vendor, device, name, wine, umd, |_| Err(VarError::NotPresent))
    }

    pub(crate) fn skip_glass(&self, hash: &str) -> bool {
        self.skip_amd_glass_prepass && hash.eq_ignore_ascii_case("cad3ecfdcdcf2a7d")
    }

    /// Adapted from @lysergia25's larpcity/larp #6204 and @dekrom's #4021.
    /// On NVIDIA under vkd3d-proton, refitting a compacted structure can fault
    /// the GPU (Xid 13/109). The size answer and the copy must agree.
    pub(crate) fn keep_whole(&self, updatable: bool) -> bool {
        self.keep_updatable_rt_whole && updatable
    }

    pub(crate) fn order_position_copies(&self, copied: bool) -> bool {
        self.order_rt_position_copies && copied
    }

    fn log(&self) {
        let quirks = [
            (self.shadow_od, "shadow-od"),
            (self.journal_startup_psos, "journal-startup-psos"),
            (self.static_sampler_order_nvidia, "sampler-order"),
            (self.adaptive_driver_cache, "adaptive-cache"),
            (self.skip_amd_glass_prepass, "skip-glass"),
            (self.compiler_guard, "compiler-guard"),
            (!self.probe_large_heap, "portable-heap"),
            (self.radeon_descriptor_holds, "descriptor-holds"),
            (self.cbv_stride_word, "cbv-stride"),
            (self.tiles_after_copies, "tiles-after-copies"),
            (self.tiled_alias_allowed, "tiled-alias-allowed"),
            (self.whole_buffers, "whole-buffers"),
            (self.limit_pager_budget, "pager-cap"),
            (self.drop_unbuilt_rt, "drop-unbuilt-rt"),
            (self.keep_blas_compaction, "blas-compaction"),
            (self.compact_prebuilt_rt, "compact-prebuilt-rt"),
            (self.keep_updatable_rt_whole, "whole-updatable-rt"),
            (self.order_rt_position_copies, "order-position-copies"),
            (self.bvh_fences, "bvh-fences"),
            (emit::heap_first_lane_enabled(), "heap-first-lane"),
            (emit::coherent_views_enabled(), "coherent-views"),
            (emit::no_live_quads(), "no-live-quads"),
            (emit::classifier_uint(), "classifier-uint"),
        ];
        let driver = self.driver_version.map(|v| {
            format!(
                "{}.{}.{}.{}",
                v >> 48,
                (v >> 32) & 0xffff,
                (v >> 16) & 0xffff,
                v & 0xffff
            )
        });
        let active: Vec<_> = quirks.into_iter().filter_map(|(on, name)| on.then_some(name)).collect();
        tracing::info!(
            vendor = ?self.vendor, family = ?self.family,
            vendor_id = format_args!("{:#06x}", self.vendor.id()),
            device = format_args!("{:#06x}", self.device_id),
            driver = driver.as_deref(), quirks = %active.join(","),
            worker_cap = self.pipeline_worker_cap, LARP_AMD_GLASS_PREPASS = self.glass_setting,
            kills_go_on = emit::kills_go_on_key().as_deref().unwrap_or("off"),
            shader_opt = emit::shader_opt(), float_bits = emit::host_float_bits(),
            "host device: vendor policy"
        );
    }
}

/// Formats a DXGI UMD driver version and, for NVIDIA adapters, its five-digit
/// consumer release suffix matching the launcher's diagnostics formatter.
pub(crate) fn driver_labels(vendor: u32, version: Option<u64>) -> (String, Option<String>) {
    let Some(v) = version.filter(|&v| v != 0) else { return ("unknown".into(), None) };
    let [a, b, c, d] = [48, 32, 16, 0].map(|shift| (v >> shift) & 0xffffu64);
    let release = (Vendor::from(vendor) == Vendor::Nvidia && a != 0 && c % 10 != 0 && d <= 9999).then(|| {
        let digits = c % 10 * 10000 + d;
        format!("{}.{:02}", digits / 100, digits % 100)
    });
    (format!("{a}.{b}.{c}.{d}"), release)
}

static HOST: OnceLock<HostPolicy> = OnceLock::new();
static STAND_IN: OnceLock<TranslationProfile> = OnceLock::new();
static PUBLICATION: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn selected() -> bool {
    HOST.get().is_some()
}

fn publish_translator_facts(policy: &HostPolicy, wave: Option<u32>, null_slot: Option<u32>) {
    emit::set_host_nvidia(policy.vendor == Vendor::Nvidia);
    emit::set_host_amd(policy.vendor == Vendor::Amd);
    emit::set_host_rdna2(policy.family == GpuFamily::Rdna2);
    let rx_9000 = emit::set_host_rx_9000(policy.vendor.id(), policy.device_id);
    debug_assert_eq!(rx_9000, policy.family == GpuFamily::Rdna4);
    if let Some(max) = wave {
        emit::set_host_max_wave(max);
    }
    let TranslatorPolicy {
        wine,
        join_edges,
        loop_exit,
        uniform_first_lane,
        kill_exclusions,
        promoted_cbv_shift,
    } = policy.translator;
    emit::set_translator_facts(emit::TranslatorFacts {
        wine,
        join_edges,
        loop_exit,
        uniform_first_lane,
        kill_exclusions,
        promoted_cbv_shift,
    });
    if let Some(slot) = null_slot {
        crate::descriptor::translate_as_host(slot);
    }
}

/// Device-free measurement only. Each fixture owns a fresh process.
pub fn stand_in_for(profile: TranslationProfile) -> Result<(), &'static str> {
    let _guard = PUBLICATION.lock().unwrap();
    if selected() || crate::shader_cache::offline_warp() || std::env::var_os("LARP_WARP").is_some() {
        return Err("a hardware or software adapter was already requested");
    }
    STAND_IN
        .set(profile)
        .map_err(|_| "a translation fixture is already active")?;
    let f = profile.fixture();
    let policy = HostPolicy::detect(
        Vendor::from(f.vendor_id),
        f.device_id,
        "",
        f.wine,
        || None,
        |k| std::env::var(k),
    );
    publish_translator_facts(&policy, Some(f.max_wave), Some(f.null_slot));
    Ok(())
}

/// Pre-device probes and offline WARP must not initialize or lock in a real host.
pub(crate) fn policy() -> &'static HostPolicy {
    /// Offline/pre-init fallback only. Assume native execution (wine = false)
    /// and ignore environment overrides until the host is initialized.
    static UNSELECTED: LazyLock<HostPolicy> =
        LazyLock::new(|| HostPolicy::defaults(Vendor::Other(0), 0, "", false, || None));
    HOST.get().unwrap_or_else(|| &UNSELECTED)
}

/// Before any worker, heap probe or cache key (vodka-rdna 830c64b, 48f5910).
pub(crate) fn init(
    vendor_id: u32,
    device_id: u32,
    name: &str,
    wave: Option<u32>,
    umd: impl FnOnce() -> Option<u64>,
) -> &'static HostPolicy {
    let _guard = PUBLICATION.lock().unwrap();
    assert!(STAND_IN.get().is_none(), "measurement fixtures cannot select a device");
    HOST.get_or_init(|| {
        let vendor = Vendor::from(vendor_id);
        let mut policy = HostPolicy::detect(vendor, device_id, name, crate::host::on_wine(), umd, |key| {
            std::env::var(key)
        });
        publish_translator_facts(&policy, wave, None);
        policy.bvh_fences = emit::bvh_fences_enabled();
        policy.log();
        if let Ok(value) = std::env::var("LARP_ALIAS_TILED") {
            tracing::info!(LARP_ALIAS_TILED = %value.trim(), allowed = policy.tiled_alias_allowed,
                "alias pool: tiled layout policy before heap and tiled resource tier checks");
        }
        policy
    })
}

// Adapted from VGLALALA/vodka-rdna b6572d08, via iceboerg00/larp-amd
// be97eb5 (GPL-3.0). Keep the extra ordering opt-in on other adapters.
fn new_tiles_after_copies(amd: bool, setting: Option<&str>) -> bool {
    match setting.map(str::trim) {
        Some("0") => false,
        Some("1") => true,
        _ => amd,
    }
}

// vkd3d can accept a larger heap even though replacement shaders still
// require the portable layout (PR #204).
fn probe_large_heap(wine: bool, amd: bool, uncapped: Option<&str>) -> bool {
    !wine && (!amd || uncapped.is_some_and(|v| v.trim() == "1"))
}

fn compiler_guard(amd: bool, wine: bool, value: Option<&str>) -> bool {
    amd && !wine && !value.is_some_and(|v| ["0", "off", "false"].iter().any(|s| v.trim().eq_ignore_ascii_case(s)))
}

fn drop_unbuilt_for(amd: bool, asked: Option<&str>) -> bool {
    match asked.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("1" | "on" | "true") => true,
        Some("0" | "off" | "false") => false,
        _ => amd,
    }
}

fn glass_override(value: Result<String, std::env::VarError>) -> (Option<bool>, &'static str) {
    match value.as_deref().map(str::trim) {
        Ok("1") => (Some(true), "1"),
        Ok("0") => (Some(false), "0"),
        Err(std::env::VarError::NotPresent) => (None, "absent"),
        _ => (None, "invalid"),
    }
}

fn blackwell(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let mut words = name.split_ascii_whitespace();
    words.clone().any(|word| word == "BLACKWELL")
        || (!words.clone().any(|word| matches!(word, "ADA" | "QUADRO"))
            && words.any(|word| word == "RTX")
            && words.next().is_some_and(|model| {
                let digits = model
                    .strip_suffix("TI")
                    .or_else(|| model.strip_suffix('D'))
                    .unwrap_or(model);
                matches!(digits.as_bytes(), [b'5', b'0', b'1'..=b'9', b'0'..=b'9'])
            }))
}

fn affected_shadow_driver(umd: Option<u64>) -> bool {
    // DXGI 32.0.16.1692 corresponds to NVIDIA 616.92.
    umd.is_some_and(|version| {
        let build = ((version >> 16) & 0xffff) as u32;
        let revision = (version & 0xffff) as u32;
        revision < 10_000 && (61600..62100).contains(&((build % 10) * 10_000 + revision))
    })
}

#[cfg(test)]
mod tests;
