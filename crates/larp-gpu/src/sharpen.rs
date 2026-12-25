//! Sharpening of the upscaled picture, one strength for whichever upscaler
//! answers the title's (the layer's settings, [`ask`]): FSR sharpens with
//! its own RCAS, given the strength in its dispatch (`crate::fsr`); DLSS
//! has no sharpening of its own, so a compute pass of ours runs directly on
//! DLSS's output using either **AMD FidelityFX RCAS** (default, with
//! anti-ringing + denoise) or **AMD FidelityFX CAS** (contrast-adaptive
//! micro-contrast), selectable live via [`ask_mode`]. With the title's own
//! upscaler nothing is sharpened.
//!
//! # HDR-safe math (`SHARPEN_HDR`)
//!
//! When the upscaler runs pre-tonemap on linear, scene-referred HDR
//! (`FFX_HDR`), naive sharpening creates dark halos around bright edges and
//! spikes specular highlights into bloom blowups. Both RCAS and CAS wrap
//! their taps in a hue-preserving perceptual Reinhard transform
//! (`tm = sqrt(m / (1 + m))`), run in `[0, 1)`, and invert back to linear
//! HDR with a local neighborhood radiance ceiling so highlights stay crisp
//! without fireflies or halo rings.
//!
//! # Zero-copy dispatch ([`prepare_dlss_target`], [`record_from`])
//!
//! DLSS writes directly into our scratch UAV texture (`src`), then this pass
//! reads `src` (`SRV`) and writes the sharpened image straight into the
//! title's `output` (`UAV`) with zero full-frame copy.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::barriers::{ACCESS_SHADER_RESOURCE, LAYOUT_UNORDERED_ACCESS};
use crate::host::HostList;

#[cfg(feature = "replay")]
pub mod replay;

/// Which sharpening filter runs on DLSS's output ([`ask_mode`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Mode {
    /// AMD FidelityFX RCAS: analytical anti-ringing lobe bounds + single-pixel
    /// noise damping (best default for DLSS + ray tracing).
    Rcas = 0,
    /// AMD FidelityFX CAS: 3x3 contrast-adaptive micro-contrast sharpening.
    Cas = 1,
}

impl Mode {
    fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Cas,
            _ => Self::Rcas,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Rcas => "AMD RCAS",
            Self::Cas => "AMD CAS",
        }
    }

    fn index(self, hdr: bool) -> usize {
        (self as usize) * 2 + usize::from(hdr)
    }
}

/// The strength asked for, 0 (off) to 1, as an `f32`'s bits.
static ASKED: AtomicU32 = AtomicU32::new(0);

/// Which DLSS sharpening filter is selected (`Mode::Rcas` by default).
static MODE: AtomicU32 = AtomicU32::new(Mode::Rcas as u32);

/// Asks for a strength, 0 (off) to 1; taken at the next dispatch.
pub fn ask(strength: f64) {
    let s = if strength.is_finite() { strength.clamp(0.0, 1.0) as f32 } else { 0.0 };
    ASKED.store(s.to_bits(), Relaxed);
}

/// The strength asked for, 0 (off) to 1.
pub fn strength() -> f32 {
    f32::from_bits(ASKED.load(Relaxed))
}

/// Selects the sharpening filter used on DLSS output (`0` = RCAS, `1` = CAS);
/// taken at the next dispatch.
pub fn ask_mode(mode: u32) {
    MODE.store(Mode::from_u32(mode) as u32, Relaxed);
}

/// The currently selected DLSS sharpening filter.
pub fn mode() -> Mode {
    Mode::from_u32(MODE.load(Relaxed))
}

const GROUP_DIM: u32 = 8;

/// Whether `LARP_SHARPEN_RCAS_TILE` enables the groupshared 10x10-tile linear
/// HDR RCAS prototype. Default is off (`false`) until benchmarked; only
/// explicit `1`, `on`, or `true` (case-insensitive, trimmed) opt in.
fn rcas_tile_flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true"))
}

/// Process-wide opt-in switch for the groupshared 10x10-tile linear HDR RCAS
/// shader (`LARP_SHARPEN_RCAS_TILE`, default off). Evaluated lazily only when
/// linear HDR RCAS compiles its pipeline.
fn rcas_tile_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = rcas_tile_flag_on(std::env::var_os("LARP_SHARPEN_RCAS_TILE").as_deref());
        tracing::info!(on, "perf: groupshared 10x10-tile linear HDR RCAS (LARP_SHARPEN_RCAS_TILE)");
        on
    })
}

/// Whether `(mode, hdr)` uses the groupshared 10x10 tile when `tile_opt_in` is
/// requested: strictly linear HDR RCAS only; SDR RCAS and CAS always stay on
/// the direct path.
fn uses_rcas_tile(mode: Mode, hdr: bool, tile_opt_in: bool) -> bool {
    tile_opt_in && mode == Mode::Rcas && hdr
}

/// Views in our heap, used as a ring: a pass writes two (our scratch texture's
/// SRV, the title output's UAV), which last until its list has run.
const VIEWS: u32 = 64;

/// The first subresource, as a barrier's range.
const FIRST: [u32; 6] = [0; 6];

/// Why the pass was given up for the run.
static GIVEN_UP: OnceLock<String> = OnceLock::new();
/// The frame of the last DLSS evaluation ([`prepare_dlss_target`]; 0: none yet)
/// and whether it was linear HDR.
static LAST_DLSS: AtomicU64 = AtomicU64::new(0);
static HDR: AtomicBool = AtomicBool::new(false);
/// Passes recorded since the last report; scratch textures made since start.
static PASSES: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU64 = AtomicU64::new(0);

fn give_up(why: String) {
    if GIVEN_UP.set(why.clone()).is_ok() {
        tracing::warn!("sharpening: DLSS sharpening given up for the run; DLSS's picture is not sharpened: {why}");
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    width: u32,
    height: u32,
    strength: f32,
    _pad: u32,
}

const CONSTANTS: u32 = (size_of::<Params>() / 4) as u32;
const _: () = assert!(CONSTANTS == 4);

const SHADER_BODY: &str = r#"
cbuffer Params : register(b0) {
    uint g_width;
    uint g_height;
    float g_strength;
    uint g_pad;
};

Texture2D<float4> g_src : register(t0);
RWTexture2D<float4> g_dst : register(u0);

float3 sanitize(float3 c) {
    return float3(
        (c.r > 0.0) ? min(c.r, 65000.0) : 0.0,
        (c.g > 0.0) ? min(c.g, 65000.0) : 0.0,
        (c.b > 0.0) ? min(c.b, 65000.0) : 0.0
    );
}

float max3(float3 v) {
    return max(v.r, max(v.g, v.b));
}

float4 load_clamped(int2 p) {
    int2 max_coord = max(int2((int)g_width - 1, (int)g_height - 1), int2(0, 0));
    int2 q = clamp(p, int2(0, 0), max_coord);
    return g_src.Load(int3(q, 0));
}

#if SHARPEN_HDR
// Hue-preserving perceptual Reinhard: maps linear [0, +inf) -> [0, 1)
// with ~gamma-2 perceptual spacing in shadows/midtones and smooth roll-off
// on bright specular highlights. Returns full-precision work-space RGB along
// with `m = max3(c)` so tiled linear HDR RCAS reuses both across neighbors.
float4 to_work_hdr_and_max(float3 raw_rgb) {
    float3 c = sanitize(raw_rgb);
    float m = max3(c);
    float tm = sqrt(m / (1.0 + m));
    float3 w = (m > 1e-6) ? c * (tm / m) : float3(0.0, 0.0, 0.0);
    return float4(w, m);
}
#endif

float3 to_work(float3 c) {
#if SHARPEN_HDR
    return to_work_hdr_and_max(c).rgb;
#else
    return saturate(sanitize(c));
#endif
}

float3 from_work(float3 t, float max_linear) {
#if SHARPEN_HDR
    t = max(t, 0.0);
    float tm = max(t.r, max(t.g, t.b));
    if (tm <= 1e-6) {
        return float3(0.0, 0.0, 0.0);
    }
    float u = min(tm, 0.9999);
    float u2 = u * u;
    float m = u2 / max(1.0 - u2, 1e-4);
    // Bound linear peak relative to local neighborhood so highlights never
    // spike near the Reinhard asymptote into bloom blowups or fireflies.
    m = min(m, max_linear * 1.25 + 0.25);
    return t * (m / tm);
#else
    return saturate(t);
#endif
}

float fast_luma(float3 c) {
    return 0.25 * c.r + 0.5 * c.g + 0.25 * c.b;
}

#if !SHARPEN_CAS
float3 rcas_filter(float3 b, float3 d, float3 e, float3 f, float3 h, float s) {
    // AMD FidelityFX RCAS (Robust Contrast Adaptive Sharpening) with single-
    // pixel denoise damping and analytical anti-ringing lobe bounds.
    float bL = fast_luma(b);
    float dL = fast_luma(d);
    float eL = fast_luma(e);
    float fL = fast_luma(f);
    float hL = fast_luma(h);

    float nz = 0.25 * (bL + dL + fL + hL) - eL;
    float maxL = max(max(max(bL, dL), max(fL, hL)), eL);
    float minL = min(min(min(bL, dL), min(fL, hL)), eL);
    nz = saturate(abs(nz) * rcp(max(maxL - minL, 1e-5)));
    nz = -0.5 * nz + 1.0;

    float3 mn4 = min(min(b, d), min(f, h));
    float3 mx4 = max(max(b, d), max(f, h));

    float3 hitMin = min(mn4, e) * rcp(max(4.0 * mx4, 1e-5));
    float3 hitMax = (1.0 - max(mx4, e)) * rcp(min(4.0 * mn4 - 4.0, -1e-5));
    float3 lobeRGB = max(-hitMin, hitMax);

    // RCAS limit: 0.25 - 1/16 = 0.1875.
    float lobe = max(-0.1875, min(max3(lobeRGB), 0.0)) * s * nz;
    return (lobe * (b + d + f + h) + e) * rcp(4.0 * lobe + 1.0);
}
#endif

#if SHARPEN_RCAS_TILE && SHARPEN_HDR && !SHARPEN_CAS
// 10x10 work-space tile for an 8x8 threadgroup plus its 1-pixel cross halo.
// Each cell stores full-precision float4(to_work(rgb), max3(sanitize(rgb))).
// The 4 diagonal corners (0,0), (9,0), (0,9), (9,9) are never read by RCAS.
groupshared float4 g_tile[10][10];

[numthreads(8, 8, 1)]
void main(
    uint3 tid : SV_DispatchThreadID,
    uint3 gid : SV_GroupID,
    uint3 gtid : SV_GroupThreadID,
    uint gi : SV_GroupIndex
) {
    int2 group_origin = int2(gid.xy * 8u);
    int2 pos = int2(tid.xy);

    // Every thread in the 8x8 group (including out-of-bounds edge threads)
    // loads its clamped interior pixel so neighboring in-bounds edge threads
    // observe the exact same clamped boundary values and all 64 threads reach
    // GroupMemoryBarrierWithGroupSync() unconditionally.
    float4 center = load_clamped(pos);
    float4 e_tap = to_work_hdr_and_max(center.rgb);
    g_tile[gtid.y + 1u][gtid.x + 1u] = e_tap;

    // Warp 0 (gi 0..31) loads the 32 cross-neighborhood halo pixels:
    //   gi  0.. 7 -> top    (lane + 1, 0), offset (lane, -1)
    //   gi  8..15 -> bottom (lane + 1, 9), offset (lane,  8)
    //   gi 16..23 -> left   (0, lane + 1), offset (-1, lane)
    //   gi 24..31 -> right  (9, lane + 1), offset ( 8, lane)
    if (gi < 32u) {
        uint is_vertical = (gi >> 4u) & 1u;
        uint is_far = (gi >> 3u) & 1u;
        uint lane = gi & 7u;
        uint side = is_far * 9u;
        uint2 tile_xy = (is_vertical != 0u) ? uint2(side, lane + 1u) : uint2(lane + 1u, side);
        int2 halo_offset = int2(tile_xy) - int2(1, 1);
        g_tile[tile_xy.y][tile_xy.x] = to_work_hdr_and_max(load_clamped(group_origin + halo_offset).rgb);
    }

    GroupMemoryBarrierWithGroupSync();

    if (tid.x >= g_width || tid.y >= g_height) {
        return;
    }

    float4 b_tap = g_tile[gtid.y     ][gtid.x + 1u];
    float4 d_tap = g_tile[gtid.y + 1u][gtid.x     ];
    float4 f_tap = g_tile[gtid.y + 1u][gtid.x + 2u];
    float4 h_tap = g_tile[gtid.y + 2u][gtid.x + 1u];

    float max_lin = max(max(max(b_tap.w, d_tap.w), max(f_tap.w, h_tap.w)), e_tap.w);
    float s = saturate(g_strength);
    float3 outRGB = rcas_filter(b_tap.rgb, d_tap.rgb, e_tap.rgb, f_tap.rgb, h_tap.rgb, s);

    g_dst[pos] = float4(from_work(outRGB, max_lin), center.a);
}
#else
[numthreads(8, 8, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= g_width || tid.y >= g_height) {
        return;
    }
    int2 pos = int2(tid.xy);
    float4 center = load_clamped(pos);
    float3 b_lin = sanitize(load_clamped(pos + int2( 0, -1)).rgb);
    float3 d_lin = sanitize(load_clamped(pos + int2(-1,  0)).rgb);
    float3 e_lin = sanitize(center.rgb);
    float3 f_lin = sanitize(load_clamped(pos + int2( 1,  0)).rgb);
    float3 h_lin = sanitize(load_clamped(pos + int2( 0,  1)).rgb);

    float3 b = to_work(b_lin);
    float3 d = to_work(d_lin);
    float3 e = to_work(e_lin);
    float3 f = to_work(f_lin);
    float3 h = to_work(h_lin);

    float max_lin = max(max(max(max3(b_lin), max3(d_lin)), max(max3(f_lin), max3(h_lin))), max3(e_lin));
    float s = saturate(g_strength);

#if SHARPEN_CAS
    // AMD FidelityFX CAS (Contrast Adaptive Sharpening) with 3x3 soft min/max.
    float3 a_lin = sanitize(load_clamped(pos + int2(-1, -1)).rgb);
    float3 c_lin = sanitize(load_clamped(pos + int2( 1, -1)).rgb);
    float3 g_lin = sanitize(load_clamped(pos + int2(-1,  1)).rgb);
    float3 i_lin = sanitize(load_clamped(pos + int2( 1,  1)).rgb);
    float3 a = to_work(a_lin);
    float3 c = to_work(c_lin);
    float3 g = to_work(g_lin);
    float3 i = to_work(i_lin);
    max_lin = max(max_lin, max(max(max3(a_lin), max3(c_lin)), max(max3(g_lin), max3(i_lin))));

    float3 mnRGB = min(min(min(d, e), min(f, b)), h);
    float3 mnRGB2 = min(mnRGB, min(min(a, c), min(g, i)));
    mnRGB += mnRGB2;

    float3 mxRGB = max(max(max(d, e), max(f, b)), h);
    float3 mxRGB2 = max(mxRGB, max(max(a, c), max(g, i)));
    mxRGB += mxRGB2;

    float3 rcpMRGB = rcp(max(mxRGB, 1e-5));
    float3 ampRGB = sqrt(saturate(min(mnRGB, 2.0 - mxRGB) * rcpMRGB));

    // Scale linearly from 0.0 (off) to 1.0 (full official CAS peak -1/5) so
    // low values (0.1..0.3) are genuinely subtle instead of jumping straight
    // to -1/8.
    float3 wRGB = ampRGB * (-0.2 * s);
    float3 rcpWeightRGB = rcp(1.0 + 4.0 * wRGB);
    float3 outRGB = (b * wRGB + d * wRGB + f * wRGB + h * wRGB + e) * rcpWeightRGB;
#else
    float3 outRGB = rcas_filter(b, d, e, f, h, s);
#endif

    g_dst[pos] = float4(from_work(outRGB, max_lin), center.a);
}
#endif
"#;

/// The HLSL compute shader source for `mode` (RCAS or CAS), `hdr` (linear HDR
/// or SDR), and optional groupshared 10x10-tile linear HDR RCAS (`tile_opt_in`).
/// Only `(Mode::Rcas, true)` enables the tiled path; SDR RCAS and CAS always
/// emit the direct shader unchanged.
fn source(mode: Mode, hdr: bool, tile_opt_in: bool) -> String {
    format!(
        "#define SHARPEN_HDR {}\n#define SHARPEN_CAS {}\n#define SHARPEN_RCAS_TILE {}\n{SHADER_BODY}",
        u8::from(hdr),
        u8::from(mode == Mode::Cas),
        u8::from(uses_rcas_tile(mode, hdr, tile_opt_in)),
    )
}

/// What the pass records with: the heap of its views, the root signature,
/// pipelines for `(RCAS|CAS) x (SDR|HDR)`, and our scratch texture.
struct Pass {
    #[cfg(feature = "replay")]
    signature: Vec<u8>,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    root: ID3D12RootSignature,
    pipelines: [OnceLock<Option<ID3D12PipelineState>>; 4],
    copy: Mutex<Option<ID3D12Resource>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| Pass::new(device).map_err(|e| give_up(format!("its heap or root signature ({e})"))).ok())
        .as_ref()
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        // t0, then u0.
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
        let params = [
            crate::host::root_param_constants(0, CONSTANTS),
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
        // SAFETY: the description points at the live parameters and ranges;
        // the blob's bytes are used before it is dropped; plain heap creation.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Pass {
                #[cfg(feature = "replay")]
                signature: bytes.to_vec(),
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                pipelines: [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()],
                copy: Mutex::new(None),
            })
        }
    }

    /// The pipeline for `(mode, hdr)`.
    fn pipeline(&self, device: &ID3D12Device, mode: Mode, hdr: bool) -> Option<&ID3D12PipelineState> {
        self.pipelines[mode.index(hdr)]
            .get_or_init(|| {
                let made = self.make(device, mode, hdr);
                made.map_err(|e| give_up(format!("{} pipeline, HDR {hdr} ({e})", mode.label()))).ok()
            })
            .as_ref()
    }

    fn make(&self, device: &ID3D12Device, mode: Mode, hdr: bool) -> windows::core::Result<ID3D12PipelineState> {
        let tile = mode == Mode::Rcas && hdr && rcas_tile_enabled();
        self.make_with(device, mode, hdr, tile)
    }

    fn make_with(
        &self,
        device: &ID3D12Device,
        mode: Mode,
        hdr: bool,
        tile_opt_in: bool,
    ) -> windows::core::Result<ID3D12PipelineState> {
        use windows::core::s;
        let code = crate::host::compile(&source(mode, hdr, tile_opt_in), s!("main"), s!("cs_5_1"))?;
        let pipeline = self.pipeline_from_code(device, &code)?;
        #[cfg(feature = "replay")]
        if mode == Mode::Rcas && hdr && !tile_opt_in {
            replay::remember_pipeline(&self.signature, &code);
        }
        Ok(pipeline)
    }

    #[inline]
    fn pipeline_from_code(
        &self,
        device: &ID3D12Device,
        code: &[u8],
    ) -> windows::core::Result<ID3D12PipelineState> {
        // SAFETY: the description points at the live code and root signature.
        unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
        }
    }

    /// Our scratch UAV texture matching `desc`'s size and format.
    fn copy(&self, device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, mode: Mode, hdr: bool) -> Option<ID3D12Resource> {
        let mut copy = self.copy.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = copy.as_ref() {
            // SAFETY: a live resource.
            let d = unsafe { c.GetDesc() };
            if (d.Width, d.Height, d.Format) == (desc.Width, desc.Height, desc.Format) {
                return Some(c.clone());
            }
        }
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || desc.DepthOrArraySize != 1 || desc.SampleDesc.Count != 1 {
            give_up(format!("the output is no plain 2D texture ({desc:?})"));
            return None;
        }
        if !usable(device, desc.Format) {
            give_up(format!("the output's format {} cannot be loaded and stored by shaders on this host", desc.Format.0));
            return None;
        }
        let made_desc = D3D12_RESOURCE_DESC {
            MipLevels: 1,
            Alignment: 0,
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..*desc
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a texture; starts in UAV layout so DLSS can
        // write directly into it before RCAS/CAS sharpens into the title's output.
        let result = unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &made_desc,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                None,
                &mut made,
            )
        };
        let made = match (result, made) {
            (Ok(()), Some(t)) => t,
            (result, _) => {
                give_up(format!("a scratch target ({}x{}, format {}: {result:?})", desc.Width, desc.Height, desc.Format.0));
                return None;
            }
        };
        crate::hostmem::committed(crate::hostmem::Pool::Sharpen, &heap, &made);
        MADE.fetch_add(1, Relaxed);
        tracing::info!(
            size = format_args!("{}x{}", desc.Width, desc.Height),
            format = desc.Format.0,
            filter = mode.label(),
            space = if hdr { "linear HDR" } else { "SDR" },
            strength = strength(),
            "sharpening: {} on DLSS's picture; scratch target made",
            mode.label(),
        );
        *copy = Some(made.clone());
        Some(made)
    }
}

/// Whether shaders on the host can load from `format` and store to it through
/// a typed unordered access view.
fn usable(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32)
    };
    asked.is_ok()
        && support.Support1.0 & D3D12_FORMAT_SUPPORT1_SHADER_LOAD.0 != 0
        && support.Support1.0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 != 0
        && support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 != 0
}

/// Prepares our scratch UAV texture for DLSS to write directly into when
/// sharpening is active, avoiding a full-frame CopyTextureRegion and barriers
/// on the title's output texture. Returns the scratch texture paired with the
/// captured strength and filter mode so `record_from` always runs with the
/// exact pipeline validated here.
pub(crate) fn prepare_dlss_target(output: *mut c_void, hdr: bool) -> Option<(ID3D12Resource, f32, Mode)> {
    LAST_DLSS.store(crate::frame::current().max(1), Relaxed);
    HDR.store(hdr, Relaxed);
    let strength = strength();
    if strength <= 0.0 || GIVEN_UP.get().is_some() {
        return None;
    }
    let mode = mode();
    // SAFETY: the host texture of the title's output, alive through this call.
    let output = unsafe { ID3D12Resource::from_raw_borrowed(&output) }?;
    let host = crate::host::host()?;
    let pass = pass(&host.device)?;
    let _pipeline = pass.pipeline(&host.device, mode, hdr)?;
    // SAFETY: a live resource.
    let desc = unsafe { output.GetDesc() };
    pass.copy(&host.device, &desc, mode, hdr).map(|src| (src, strength, mode))
}

/// Runs RCAS or CAS sharpening reading directly from `src` (which DLSS just
/// wrote in `LAYOUT_UNORDERED_ACCESS`) and writing into the title's `output`
/// (already in `LAYOUT_UNORDERED_ACCESS`), with zero full-frame copy.
pub(crate) fn record_from(
    list: &HostList,
    state: &mut crate::draw::State,
    src: &ID3D12Resource,
    output: *mut c_void,
    hdr: bool,
    strength: f32,
    mode: Mode,
) {
    if GIVEN_UP.get().is_some() {
        return;
    }
    // SAFETY: the host texture of the title's output, alive through this call.
    let Some(output) = (unsafe { ID3D12Resource::from_raw_borrowed(&output) }) else { return };
    let Some(host) = crate::host::host() else { return };
    let Some(pass) = pass(&host.device) else { return };
    let Some(pipeline) = pass.pipeline(&host.device, mode, hdr) else { return };
    // SAFETY: a live resource.
    let desc = unsafe { output.GetDesc() };
    let (width, height) = (desc.Width as u32, desc.Height);
    let params = Params { width, height, strength, _pad: 0 };
    let slot = pass.next.fetch_add(1, Relaxed) % (VIEWS / 2) * 2;
    #[cfg(feature = "replay")]
    let live = if mode == Mode::Rcas && hdr && !rcas_tile_enabled() {
        replay::live(pass, &host.device, pipeline)
    } else {
        None
    };
    #[cfg(feature = "replay")]
    let pipeline = live.map_or(pipeline, |(chosen, _)| chosen);
    #[cfg(feature = "replay")]
    let capture = if mode == Mode::Rcas && hdr && !rcas_tile_enabled() {
        replay::record::begin(list, src, output, &params)
    } else {
        None
    };
    let [src_to_srv, src_to_uav] = crate::barriers::around(src, FIRST, LAYOUT_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE);
    let zone_name = match mode {
        Mode::Rcas => "layer: AMD RCAS sharpening of DLSS's picture",
        Mode::Cas => "layer: AMD CAS sharpening of DLSS's picture",
    };
    crate::cardzones::own(list, zone_name);
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("{} sharpening (ours): zero-copy sharpen from DLSS scratch into output", mode.label()));
    let l = &list.list;
    // SAFETY: an open list; slots of our heap; `src` kept alive on the list and
    // `output` live; our heap, root signature and pipeline live for the process.
    unsafe {
        crate::barriers::record_textures(l, &[src_to_srv]);
        #[cfg(feature = "replay")]
        if let Some((_, label)) = live {
            crate::cardzones::own(list, label);
        }
        pass.dispatch(
            &host.device, l, pipeline, src, output, desc.Format, slot, &params,
            #[cfg(feature = "replay")]
            None,
        );
        #[cfg(feature = "replay")]
        if live.is_some() {
            crate::cardzones::own(list, "layer: RCAS return to UAV");
        }
        crate::barriers::record_textures(l, &[src_to_uav]);
    }
    #[cfg(feature = "replay")]
    if let Some(capture) = capture {
        capture.finish(list, output);
    }
    list.keep(src);
    state.after_foreign(list);
    PASSES.fetch_add(1, Relaxed);
}

impl Pass {
    /// # Safety
    /// The caller owns the two descriptor slots through GPU completion. The textures
    /// must be live in SRV and UAV state, with the indicated format and extent.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    unsafe fn dispatch(
        &self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        pipeline: &ID3D12PipelineState,
        src: &ID3D12Resource,
        output: &ID3D12Resource,
        format: DXGI_FORMAT,
        slot: u32,
        params: &Params,
        #[cfg(feature = "replay")] timestamps: Option<&ID3D12QueryHeap>,
    ) {
        let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.cpu + ((slot + at) * self.step) as usize,
        };
        let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
            },
        };
        let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
            },
        };
        // SAFETY: the caller provides the live resources, slots and open list.
        unsafe {
            device.CreateShaderResourceView(src, Some(&read), cpu(0));
            crate::shows::wrote(cpu(0), Some(src), "as sharpener's view of DLSS's direct scratch output");
            device.CreateUnorderedAccessView(output, None::<&ID3D12Resource>, Some(&write), cpu(1));
            crate::shows::wrote(cpu(1), Some(output), "as sharpener's view of the upscaled picture");
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(pipeline);
            list.SetComputeRoot32BitConstants(0, CONSTANTS, std::ptr::from_ref(params).cast(), 0);
            list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: self.gpu + u64::from(slot * self.step),
            });
            #[cfg(feature = "replay")]
            if let Some(heap) = timestamps {
                list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            }
            list.Dispatch(params.width.div_ceil(GROUP_DIM), params.height.div_ceil(GROUP_DIM), 1);
            #[cfg(feature = "replay")]
            if let Some(heap) = timestamps {
                list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            }
        }
    }
}

/// For the settings menu: which sharpener runs, or why none.
pub fn status() -> String {
    if strength() <= 0.0 {
        return format!("Off (DLSS filter: {}).", mode().label());
    }
    if let Some(why) = GIVEN_UP.get() {
        return format!("{} failed: {why}.", mode().label());
    }
    match crate::dlss::upscaler() {
        crate::dlss::DLSS if LAST_DLSS.load(Relaxed) != 0 => {
            let space = if HDR.load(Relaxed) { "linear HDR" } else { "SDR" };
            format!("{} on DLSS's picture ({space}).", mode().label())
        }
        crate::dlss::DLSS => format!("{} on DLSS's picture.", mode().label()),
        crate::dlss::FSR => "FSR's own sharpening (RCAS).".to_owned(),
        _ => "The title's own upscaler is not sharpened.".to_owned(),
    }
}

/// The report's line (diagnostics builds), once DLSS has evaluated.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if LAST_DLSS.load(Relaxed) == 0 {
        return;
    }
    tracing::debug!(
        "  sharpening ({} on DLSS's picture) per frame: {:.2} passes; strength {:.2}; since the start {} scratch targets \
         made{}",
        mode().label(),
        PASSES.swap(0, Relaxed) as f64 / frames,
        strength(),
        MADE.load(Relaxed),
        GIVEN_UP.get().map_or(String::new(), |why| format!("; given up: {why}")),
    );
}

#[cfg(test)]
mod tests;
