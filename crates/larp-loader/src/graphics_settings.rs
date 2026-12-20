//! Per-setting graphics overrides written over whichever `presets.zmt` preset
//! the title loads (ported from PengVIn).
//!
//! `CSystemSettings_ApplyNamedPreset` (`+0x1d704f0`) calls
//! `parManager_DeserializeNode` (`+0x4079490`) at `+0x1d706aa` with `r9` pointing
//! to the `CSettingsData` container it fills. This module redirects that single
//! call to run the original and then write validated member overrides into
//! `fwGraphicsSettings` (`+0x460`) and `fwAdvancedGraphicsSettings` (`+0x4e0`).
//!
//! Every overridden member is checked against the title's own parser descriptor
//! table (structure name hash/size, offset entry, member name hash, and parser
//! type byte) before the hook is installed; any mismatch refuses installation.
//!
//! Controlled via `LARP_GRAPHICS_OVERRIDES` as comma-separated `key=value` pairs,
//! e.g. `rt_local_shadows=high,hair_quality=ultra,reflection_quality=high`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::detour::{DetourError, call_site};

/// Retail title build verified for these sites and parser descriptors.
pub use crate::RETAIL_BUILD as BUILD;

pub const SYSTEM: usize = 0x450;
pub const GRAPHICS: usize = SYSTEM + 0x10;
pub const ADVANCED: usize = SYSTEM + 0x90;
const SYSTEM_SIZE: usize = 0x2a8;

/// Game's `fwGraphicsQuality` enum (`0xaae5818c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Quality {
    Low = 0,
    Medium = 1,
    High = 2,
    Ultra = 3,
}

impl Quality {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" | "0" => Some(Self::Low),
            "medium" | "med" | "1" => Some(Self::Medium),
            "high" | "2" => Some(Self::High),
            "ultra" | "3" => Some(Self::Ultra),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Quality,
    Int,
    Bool,
    Float,
}

/// Typed parser member value and its parser type byte.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Quality(i32),
    Int(i32),
    Bool(bool),
    Float(f32),
}

impl Value {
    pub const fn parser_type(self) -> u8 {
        match self {
            Value::Quality(_) => 0x0e,
            Value::Int(_) => 0x05,
            Value::Bool(_) => 0x00,
            Value::Float(_) => 0x07,
        }
    }

    pub fn byte_len(self) -> usize {
        if matches!(self, Value::Bool(_)) { 1 } else { 4 }
    }

    fn write_into(self, dst: &mut [u8]) {
        match self {
            Value::Quality(v) | Value::Int(v) => dst[..4].copy_from_slice(&v.to_le_bytes()),
            Value::Bool(v) => dst[0] = u8::from(v),
            Value::Float(v) => dst[..4].copy_from_slice(&v.to_le_bytes()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Structure {
    pub in_container: usize,
    pub descriptor: usize,
    pub name_hash: u32,
    pub size: u32,
}

pub const FW_GRAPHICS: Structure = Structure {
    in_container: GRAPHICS,
    descriptor: 0x6c3_7010,
    name_hash: 0x299f_3ebe,
    size: 0x80,
};
pub const FW_ADVANCED: Structure = Structure {
    in_container: ADVANCED,
    descriptor: 0x6c3_8580,
    name_hash: 0x66dc_3753,
    size: 0x148,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberSpec {
    pub key: &'static str,
    pub name: &'static str,
    pub of: Structure,
    pub index: usize,
    pub at: usize,
    pub record: usize,
    pub kind: ValueKind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Field {
    pub spec: MemberSpec,
    pub value: Value,
}

impl Field {
    pub const fn in_container(&self) -> usize {
        self.spec.of.in_container + self.spec.at
    }
}

const fn m(
    key: &'static str,
    name: &'static str,
    of: Structure,
    index: usize,
    at: usize,
    record: usize,
    kind: ValueKind,
) -> MemberSpec {
    MemberSpec { key, name, of, index, at, record, kind }
}

use ValueKind::{Bool, Float, Int, Quality as Q};

/// Verified parser member specifications from retail `game_scarlett_master.exe` 1.0.2.1.
pub const MEMBERS: &[MemberSpec] = &[
    m("ambient_lighting_quality", "ambientLightingQuality", FW_GRAPHICS, 8, 0x34, 0x6c36_c3f, Q),
    m("sun_shadow_quality", "directionalShadowQuality", FW_GRAPHICS, 11, 0x40, 0x6c36_cce, Q),
    m("global_illumination_quality", "globalIlluminationQuality", FW_GRAPHICS, 13, 0x48, 0x6c36_d31, Q),
    m("hair_quality", "hairQuality", FW_GRAPHICS, 15, 0x50, 0x6c36_d94, Q),
    m("lighting_quality", "lightingQuality", FW_GRAPHICS, 16, 0x54, 0x6c36_dcb, Q),
    m("local_shadow_quality", "localShadowQuality", FW_GRAPHICS, 17, 0x58, 0x6c36_e02, Q),
    m("mirror_quality", "mirrorQuality", FW_GRAPHICS, 18, 0x5c, 0x6c36_e39, Q),
    m("particle_quality", "particleQuality", FW_GRAPHICS, 19, 0x60, 0x6c36_e70, Q),
    m("reflection_quality", "reflectionQuality", FW_GRAPHICS, 20, 0x64, 0x6c36_ea7, Q),
    m("subsurface_scatter_quality", "subsurfaceScatterQuality", FW_GRAPHICS, 21, 0x68, 0x6c36_ede, Q),
    m("tessellation", "tessellation", FW_GRAPHICS, 23, 0x70, 0x6c36_f4c, Q),
    m("texture_quality", "textureQuality", FW_GRAPHICS, 24, 0x74, 0x6c36_f83, Q),
    m("alpha_transmission", "alphaTransmission", FW_ADVANCED, 0, 0x14, 0x6c37_687, Q),
    m("bvh_quality", "bvhQuality", FW_ADVANCED, 1, 0x18, 0x6c37_6be, Q),
    m("damage_models_enabled", "damageModelsEnabled", FW_ADVANCED, 2, 0x1c, 0x6c37_6f5, Bool),
    m("decal_quality", "decalQuality", FW_ADVANCED, 3, 0x20, 0x6c37_721, Q),
    m("decoration_resolution_shift", "decorationResolutionShift", FW_ADVANCED, 4, 0x24, 0x6c37_758, Int),
    m("deepsurface_quality", "deepsurfaceQuality", FW_ADVANCED, 5, 0x28, 0x6c37_784, Q),
    m("directional_screen_space_shadow_quality", "directionalScreenSpaceShadowQuality", FW_ADVANCED, 6, 0x2c, 0x6c37_7bb, Float),
    m("fur_display_quality", "furDisplayQuality", FW_ADVANCED, 8, 0x34, 0x6c37_813, Q),
    m("grass_lod", "grassLod", FW_ADVANCED, 9, 0x38, 0x6c37_84a, Float),
    m("hair_gpu_memory_budget", "hairGpuMemoryBudget", FW_ADVANCED, 10, 0x3c, 0x6c37_876, Q),
    m("hair_simulation_quality", "hairSimulationQuality", FW_ADVANCED, 11, 0x40, 0x6c37_8ad, Q),
    m("lod_scale", "lodScale", FW_ADVANCED, 12, 0x44, 0x6c37_8e4, Float),
    m("max_tex_upgrades_per_frame", "maxTexUpgradesPerFrame", FW_ADVANCED, 27, 0x80, 0x6c37_b78, Int),
    m("texture_streaming_quality", "textureStreamingQuality", FW_ADVANCED, 28, 0x84, 0x6c37_ba4, Q),
    m("motion_blur", "motionBlur", FW_ADVANCED, 30, 0x8c, 0x6c37_c07, Bool),
    m("motion_blur_limit", "motionBlurLimit", FW_ADVANCED, 31, 0x90, 0x6c37_c33, Float),
    m("motion_blur_scale", "motionBlurScale", FW_ADVANCED, 32, 0x94, 0x6c37_c5f, Float),
    m("particle_lighting_quality", "particleLightingQuality", FW_ADVANCED, 33, 0x98, 0x6c37_c8b, Q),
    m("pom_quality", "POMQuality", FW_ADVANCED, 36, 0xa4, 0x6c37_d30, Q),
    m("rt_directional_shadows", "rtDirectionalShadows", FW_ADVANCED, 37, 0xa8, 0x6c37_d67, Q),
    m("rt_local_shadows", "rtLocalShadows", FW_ADVANCED, 38, 0xac, 0x6c37_d9e, Q),
    m("rt_lod_light_shadows", "rtLODLightShadows", FW_ADVANCED, 39, 0xb0, 0x6c37_dd5, Bool),
    m("rt_dynamic_shadows", "rtDynamicShadows", FW_ADVANCED, 40, 0xb1, 0x6c37_e01, Bool),
    m("scattering_volume_quality", "scatteringVolumeQuality", FW_ADVANCED, 42, 0xb8, 0x6c37_e64, Q),
    m("shadow_alpha_shadow_quality", "shadowAlphaShadowQuality", FW_ADVANCED, 43, 0xbc, 0x6c37_e9b, Q),
    m("shadow_alpha_tinted_shadows", "shadowAlphaTintedShadows", FW_ADVANCED, 44, 0xc0, 0x6c37_ed2, Bool),
    m("shadow_grass_shadows", "shadowGrassShadows", FW_ADVANCED, 45, 0xc4, 0x6c37_efe, Q),
    m("shadow_long_shadows", "shadowLongShadows", FW_ADVANCED, 46, 0xc8, 0x6c37_f35, Bool),
    m("shadow_particle_shadows", "shadowParticleShadows", FW_ADVANCED, 47, 0xc9, 0x6c37_f61, Bool),
    m("shadow_soft_shadows", "shadowSoftShadows", FW_ADVANCED, 48, 0xcc, 0x6c37_f8d, Q),
    m("sharpen_enabled", "sharpenEnabled", FW_ADVANCED, 49, 0xd0, 0x6c37_fc4, Bool),
    m("ssro_sample_count", "ssroSampleCount", FW_ADVANCED, 51, 0xd8, 0x6c38_01c, Int),
    m("terrain_quality", "terrainQuality", FW_ADVANCED, 52, 0xdc, 0x6c38_048, Q),
    m("terrain_shadow_quality", "terrainShadowQuality", FW_ADVANCED, 53, 0xe0, 0x6c38_07f, Q),
    m("transfer_queues_enabled", "transferQueuesEnabled", FW_ADVANCED, 54, 0xe4, 0x6c38_0b6, Bool),
    m("tree_quality", "treeQuality", FW_ADVANCED, 55, 0xe8, 0x6c38_0e2, Q),
    m("tree_tessellation_enabled", "treeTessellationEnabled", FW_ADVANCED, 56, 0xec, 0x6c38_119, Bool),
    m("imposter_quality", "imposterQuality", FW_ADVANCED, 57, 0xf0, 0x6c38_145, Q),
    m("vehicle_lod_bias", "vehicleLodBias", FW_ADVANCED, 58, 0xf4, 0x6c38_17c, Float),
    m("vehicle_max_texture_quality", "vehicleMaxTextureQuality", FW_ADVANCED, 59, 0xf8, 0x6c38_1a8, Q),
    m("vehicle_hd_count", "vehicleHDCount", FW_ADVANCED, 60, 0xfc, 0x6c38_1df, Int),
    m("volumetrics_lighting_quality", "volumetricsLightingQuality", FW_ADVANCED, 61, 0x100, 0x6c38_20b, Q),
    m("volumetrics_raymarch_quality", "volumetricsRaymarchQuality", FW_ADVANCED, 62, 0x104, 0x6c38_242, Q),
    m("volumetrics_raymarch_resolution_unclamped", "volumetricsRaymarchResolutionUnclamped", FW_ADVANCED, 63, 0x108, 0x6c38_279, Bool),
    m("water_lighting_quality", "waterLightingQuality", FW_ADVANCED, 64, 0x10c, 0x6c38_2a5, Q),
    m("water_reflection_res_x", "waterReflectionResX", FW_ADVANCED, 65, 0x110, 0x6c38_2dc, Int),
    m("water_reflection_res_y", "waterReflectionResY", FW_ADVANCED, 66, 0x114, 0x6c38_308, Int),
    m("water_reflection_ssr", "waterReflectionSSR", FW_ADVANCED, 67, 0x118, 0x6c38_334, Bool),
    m("water_simulation_quality", "waterSimulationQuality", FW_ADVANCED, 70, 0x124, 0x6c38_3ce, Q),
    m("water_surface_wave_sim_quality", "waterSurfaceWaveSimQuality", FW_ADVANCED, 71, 0x128, 0x6c38_405, Q),
    m("water_tessellation_quality", "waterTessellationQuality", FW_ADVANCED, 72, 0x12c, 0x6c38_43c, Q),
    m("weapon_max_texture_quality", "weaponMaxTextureQuality", FW_ADVANCED, 73, 0x130, 0x6c38_473, Q),
    m("world_height_shadow_quality", "worldHeightShadowQuality", FW_ADVANCED, 74, 0x134, 0x6c38_4aa, Float),
    m("vrs_enabled", "vrsEnabled", FW_ADVANCED, 76, 0x139, 0x6c38_502, Bool),
    m("timecycle_quality", "timecycleQuality", FW_ADVANCED, 77, 0x13c, 0x6c38_52e, Q),
    m("manual_mip_bias", "manualMipBias", FW_ADVANCED, 78, 0x140, 0x6c38_565, Float),
];

/// Jenkins one-at-a-time hash matching the title's parser metadata (case-sensitive).
pub const fn name_hash(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let mut h: u32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        h = h.wrapping_add(bytes[i] as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Some(true),
        "false" | "0" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn parse_value(kind: ValueKind, raw: &str) -> Option<Value> {
    match kind {
        ValueKind::Quality => Quality::parse(raw).map(|q| Value::Quality(q as i32)),
        ValueKind::Int => raw.trim().parse::<i32>().ok().map(Value::Int),
        ValueKind::Bool => parse_bool(raw).map(Value::Bool),
        ValueKind::Float => raw.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(Value::Float),
    }
}

/// Parses comma-separated `key=value` overrides (e.g. `rt_local_shadows=high,lod_scale=1.5`).
pub fn parse_overrides(raw: &str) -> Vec<Field> {
    let mut fields = Vec::new();
    for entry in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((key, val)) = entry.split_once('=') else {
            tracing::warn!(entry, "graphics_settings: expected key=value pair");
            continue;
        };
        let key_norm = key.trim().to_ascii_lowercase().replace('-', "_");
        let Some(&spec) = MEMBERS.iter().find(|s| s.key == key_norm || s.name.eq_ignore_ascii_case(key.trim())) else {
            tracing::warn!(key = %key.trim(), "graphics_settings: unknown setting key");
            continue;
        };
        let Some(value) = parse_value(spec.kind, val) else {
            tracing::warn!(key = spec.key, value = %val.trim(), "graphics_settings: invalid value");
            continue;
        };
        fields.retain(|f: &Field| f.spec.key != spec.key);
        fields.push(Field { spec, value });
    }
    fields
}

/// Reads `LARP_GRAPHICS_OVERRIDES` from the process environment.
pub fn requested_from_env() -> Vec<Field> {
    match std::env::var("LARP_GRAPHICS_OVERRIDES") {
        Ok(raw) if !raw.trim().is_empty() => parse_overrides(&raw),
        _ => Vec::new(),
    }
}

pub fn write_fields(container: &mut [u8], fields: &[Field]) {
    for field in fields {
        let at = field.in_container();
        let len = field.value.byte_len();
        if at + len <= container.len() {
            field.value.write_into(&mut container[at..at + len]);
        }
    }
}

struct Site {
    at: usize,
    what: &'static str,
    bytes: &'static [u8],
}

const CALL: Site = Site {
    at: 0x1d7_0698,
    what: "preset parManager_DeserializeNode call",
    bytes: &[
        0x49, 0x8b, 0x57, 0x08, 0x48, 0x89, 0xf1, 0x49, 0x89, 0xc0, 0x49, 0x89, 0xf9, 0xc6, 0x44, 0x24, 0x20, 0x00,
        0xe8, 0xe1, 0x8d, 0x30, 0x02, 0x48, 0x8b, 0x7c, 0x24, 0x40, 0x89, 0xc6, 0xeb, 0x02,
    ],
};
const CALL_AT: usize = 0x1d7_06aa;
const DESERIALIZE: usize = 0x407_9490;

const GRAPHICS_READS: [Site; 2] = [
    Site { at: 0x224_3602, what: "CSystemSettings_Apply reflectionQuality read", bytes: &[0x8b, 0x4e, 0x74] },
    Site { at: 0x224_3775, what: "CSystemSettings_Apply localShadowQuality read", bytes: &[0x83, 0x7e, 0x68, 0x03] },
];

const SYSTEM_DESCRIPTOR: Site = Site {
    at: 0x6c3_9278,
    what: "CSystemSettings parser descriptor",
    bytes: &[0x3d, 0xe8, 0xad, 0xbb, 0xa8, 0x02, 0x00, 0x00, 0x80, 0x0d, 0x10, 0x00, 0x00, 0x00, 0x90, 0x00],
};
const CONTAINER_OFFSETS: Site = Site {
    at: 0x6c3_8ef8,
    what: "CSettingsData parser descriptor",
    bytes: &[0x61, 0x7c, 0x08, 0x35, 0xf8, 0x06, 0x00, 0x00, 0x80, 0x05, 0x10, 0x00, 0x00, 0x00, 0x50, 0x04],
};

static FIELDS: OnceLock<Vec<Field>> = OnceLock::new();
static BASE: AtomicUsize = AtomicUsize::new(0);
static DONE: OnceLock<()> = OnceLock::new();

extern "win64" fn deserialized(node_name: usize, node: usize, structure: usize, container: usize, check: u8) -> u64 {
    let base = BASE.load(Ordering::Acquire);
    // SAFETY: verified title `parManager_DeserializeNode` signature.
    let original = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(usize, usize, usize, usize, u8) -> u64>(base + DESERIALIZE)
    };
    let done = original(node_name, node, structure, container, check);
    if done as u8 != 0 && container != 0 {
        let fields = FIELDS.get().map_or(&[][..], Vec::as_slice);
        // SAFETY: title just filled `container` with `SYSTEM + SYSTEM_SIZE` bytes of settings data.
        let image = unsafe { std::slice::from_raw_parts_mut(container as *mut u8, SYSTEM + SYSTEM_SIZE) };
        write_fields(image, fields);
        if DONE.set(()).is_ok() {
            let names: Vec<_> = fields.iter().map(|f| f.spec.key).collect();
            tracing::info!(
                count = fields.len(),
                settings = %names.join(", "),
                "graphics_settings: overrides applied over loaded preset"
            );
        }
    }
    done
}

unsafe fn check_site(base: usize, size: usize, site: &Site) -> Result<(), DetourError> {
    if site.at + site.bytes.len() > size {
        return Err(DetourError::OtherCode(base + site.at));
    }
    // SAFETY: bounds checked against mapped title image above.
    let cur = unsafe { std::slice::from_raw_parts((base + site.at) as *const u8, site.bytes.len()) };
    if cur == site.bytes {
        Ok(())
    } else {
        tracing::warn!(what = site.what, rva = format_args!("{:#x}", site.at), "graphics_settings: unexpected bytes");
        Err(DetourError::OtherCode(base + site.at))
    }
}

unsafe fn field_differs(base: usize, size: usize, field: &Field) -> Option<String> {
    let read = |at: usize, len: usize| -> Option<&[u8]> {
        (at + len <= size).then(|| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
    };
    let d = field.spec.of.descriptor;
    let mut head = [0u8; 8];
    head[..4].copy_from_slice(&field.spec.of.name_hash.to_le_bytes());
    head[4..].copy_from_slice(&field.spec.of.size.to_le_bytes());
    if read(d + 0x10, 8)? != head {
        return Some(format!("descriptor +{d:#x} mismatch"));
    }
    let entry = read(d + 0x1c + 4 * field.spec.index, 4)?;
    if entry != [0, 0, field.spec.at as u8, (field.spec.at >> 8) as u8] {
        return Some(format!("{}: offset entry {} mismatch", field.spec.name, field.spec.index));
    }
    let record = read(field.spec.record, 5)?;
    let hash = u32::from_le_bytes(record[..4].try_into().ok()?);
    if hash != name_hash(field.spec.name) || record[4] != field.value.parser_type() {
        return Some(format!("{}: record +{:#x} mismatch", field.spec.name, field.spec.record));
    }
    None
}

/// Validates every requested field against the title's parser metadata and
/// installs the `parManager_DeserializeNode` override hook.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(
    blake3_hex: &str,
    base: usize,
    size: usize,
    fields: Vec<Field>,
) -> Result<bool, DetourError> {
    if blake3_hex != BUILD || fields.is_empty() {
        return Ok(false);
    }
    for site in [&CALL, &GRAPHICS_READS[0], &GRAPHICS_READS[1], &SYSTEM_DESCRIPTOR, &CONTAINER_OFFSETS] {
        // SAFETY: caller guarantees mapped title image.
        unsafe { check_site(base, size, site)? };
    }
    for field in &fields {
        if field.in_container() + field.value.byte_len() > SYSTEM + SYSTEM_SIZE {
            tracing::warn!(key = field.spec.key, "graphics_settings: field extends past CSystemSettings");
            return Ok(false);
        }
        // SAFETY: caller guarantees mapped title image.
        if let Some(why) = unsafe { field_differs(base, size, field) } {
            tracing::warn!(reason = %why, "graphics_settings: parser table mismatch; not installing");
            return Ok(false);
        }
    }
    let count = fields.len();
    if FIELDS.set(fields).is_err() {
        return Ok(false);
    }
    BASE.store(base, Ordering::Release);
    let old: [u8; 5] = CALL.bytes[18..23].try_into().expect("five bytes");
    // SAFETY: call site bytes verified above before any title thread starts.
    unsafe { call_site(base + CALL_AT, &old, deserialized as *const () as usize)? };
    tracing::info!(count, "graphics_settings: override hook installed at +{CALL_AT:#x}");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_writes_overrides_correctly() {
        let fields = parse_overrides("rt_local_shadows=high,hair_quality=ultra,lod_scale=1.5,water_reflection_ssr=false,rt_local_shadows=ultra");
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0].spec.key, "hair_quality");
        assert_eq!(fields[0].value, Value::Quality(Quality::Ultra as i32));
        assert_eq!(fields[1].spec.key, "lod_scale");
        assert_eq!(fields[1].value, Value::Float(1.5));
        assert_eq!(fields[2].spec.key, "water_reflection_ssr");
        assert_eq!(fields[2].value, Value::Bool(false));
        assert_eq!(fields[3].spec.key, "rt_local_shadows");
        assert_eq!(fields[3].value, Value::Quality(Quality::Ultra as i32));

        let mut buf = vec![0u8; SYSTEM + SYSTEM_SIZE];
        buf[fields[2].in_container()] = 1;
        write_fields(&mut buf, &fields);
        assert_eq!(buf[fields[2].in_container()], 0);
        let at = fields[3].in_container();
        assert_eq!(i32::from_le_bytes(buf[at..at + 4].try_into().unwrap()), 3);
    }

    #[test]
    fn ignores_unknown_and_invalid_entries() {
        let fields = parse_overrides("bogus=1,lod_scale=nan,hair_quality=extreme,no_equals,mirror_quality=high");
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].spec.key, "mirror_quality");
    }

    #[test]
    fn jenkins_hash_is_stable() {
        assert_eq!(name_hash("rtLocalShadows"), 3_690_778_640);
        assert_ne!(name_hash("rtLocalShadows"), name_hash("rtlocalshadows"));
    }
}
