//! Universal D3D12 RT local shadow atlas unpack and secondary (hair / non-BVH)
//! shadow composite pass (ported from PengVIn / Hufflez's Linux build).
//!
//! With RT local shadows enabled (`PS5 Pro` preset or `rt_local_shadows != low`),
//! `CS_DenoiseShadowMaskPoissonDisc` writes each `R8_UINT` texel of
//! `g_CShadowMask_BankedFormat3ETargets[idx]` packed as
//! `(penumbra << 6) | round(sqrt(shadow) * 63)` while the 240 `TL_PS_*`
//! lighting shaders read the bound atlas as `byte / 255`.
//!
//! This module provides two internal FXC `cs_5_1` paths (works identically on
//! NVIDIA, AMD, and Intel):
//! - **Unpack** (`secondary == None`): expands `packed` into `target`
//!   (`round(((byte & 63) / 63)^2 * 255)` in exact integer arithmetic).
//! - **Composite** (`secondary == Some(...)`): runs `scan` (combines primary
//!   and secondary 8x8 tile maps in place inside `secondary_map`, emitting work
//!   items) followed by `resolve` (writes `min(unpacked_primary, secondary)`
//!   into `target`).

use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8_UINT, DXGI_FORMAT_R32_UINT};
use windows::core::{Interface, s};

use crate::barriers::{
    ACCESS_COPY_DEST, ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, Buffer,
    SYNC_COMPUTE_SHADING, SYNC_COPY, SYNC_NONE, Texture, WHOLE, around, buffer_barrier, holds,
    record_buffers, record_mixed, record_textures, uav_around,
};
use crate::hostmem::Pool;
use crate::object::This;

const GROUP_UNPACK: u32 = 16;
const GROUP_SCAN: u32 = 16;
const RESOLVE_MAX_GROUPS: u32 = 1024;
/// Matches PengVIn's `WORK_ITEMS = 1 << 20` (8 MiB per work slot); PS5 Pro uses ~294,912 slots.
const MAX_SLOTS: u32 = 1 << 20;
const HEAP_SLOTS_PER_PASS: u32 = 9;
const RING_SLOTS: usize = 8;
const MAX_WORK_SLOTS: usize = 4;

const UNPACK_HLSL: &str = r#"
cbuffer Params : register(b0) {
    uint width;
    uint height;
};
Texture2D<uint> src_atlas : register(t0);
RWTexture2D<uint> dst_atlas : register(u0);

[numthreads(16, 16, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    uint packed = src_atlas.Load(int3(id.xy, 0));
    uint s = packed & 63u;
    dst_atlas[id.xy] = (s * s * 510u + 3969u) / 7938u;
}
"#;

const SCAN_HLSL: &str = r#"
cbuffer Params : register(b0) {
    uint tile_w;
    uint tile_h;
    uint max_slots;
    uint prim_slots;
    uint sec_slots;
};
Texture2D<uint> prim_map : register(t0);
RWTexture2D<uint> sec_map : register(u0);
RWByteAddressBuffer counters : register(u1);
RWByteAddressBuffer work : register(u2);

[numthreads(16, 16, 1)]
void main(uint3 gid : SV_DispatchThreadID) {
    if (gid.x >= tile_w || gid.y >= tile_h) return;
    int2 at = int2(gid.xy);
    uint p = prim_map.Load(int3(at, 0));
    if (p >= 256u + prim_slots) {
        sec_map[at] = 0xffffffffu;
        return;
    }
    uint s = sec_map[at];
    if (s >= 256u + sec_slots) s = 255u;

    uint out_val;
    if (p == 0u || s == 0u) {
        out_val = 0u;
    } else if (p < 256u && s < 256u) {
        out_val = min(p, s);
    } else {
        uint wi = 0u;
        counters.InterlockedAdd(0u, 1u, wi);
        if (wi < max_slots) {
            out_val = 256u + wi;
            work.Store2(wi * 8u, uint2(p, s));
        } else {
            out_val = min(min(p, s), 255u);
        }
    }
    sec_map[at] = out_val;
}
"#;

const RESOLVE_HLSL: &str = r#"
cbuffer Params : register(b0) {
    uint prim_pitch;
    uint sec_pitch;
    uint dst_pitch;
    uint dst_w;
    uint dst_h;
    uint max_slots;
    uint num_groups;
};
Texture2D<uint> prim_atlas : register(t0);
Texture2D<uint> sec_atlas : register(t1);
RWTexture2D<uint> dst_atlas : register(u0);
ByteAddressBuffer counters : register(t2);
ByteAddressBuffer work : register(t3);

int2 slot_origin(uint slot, uint pitch) {
    uint row = slot / pitch;
    return int2((int)((slot - row * pitch) * 8u), (int)(row * 8u));
}

[numthreads(8, 8, 1)]
void main(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint n = min(counters.Load(0u), max_slots);
    int2 off = int2(lid.xy);
    for (uint wi = wg.x; wi < n; wi += num_groups) {
        uint2 item = work.Load2(wi * 8u);
        uint p_val;
        if (item.x >= 256u) {
            uint raw = prim_atlas.Load(int3(slot_origin(item.x - 256u, prim_pitch) + off, 0)) & 63u;
            p_val = (raw * raw * 510u + 3969u) / 7938u;
        } else {
            p_val = item.x;
        }
        uint s_val;
        if (item.y >= 256u) {
            s_val = sec_atlas.Load(int3(slot_origin(item.y - 256u, sec_pitch) + off, 0));
        } else {
            s_val = item.y;
        }
        int2 dst = slot_origin(wi, dst_pitch) + off;
        if (dst.x < (int)dst_w && dst.y < (int)dst_h) {
            dst_atlas[dst] = min(p_val, s_val);
        }
    }
}
"#;

/// Exact integer unpack matching PengVIn's `unpacked`: `round(((p & 63) / 63)^2 * 255)`.
pub const fn unpacked_texel(packed: u32) -> u32 {
    let s = packed & 63;
    (s * s * 510 + 3969) / 7938
}

/// Outcome returned to `larp_loader::rt_local_shadows`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    Unpacked,
    Composited,
}

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

struct Pipelines {
    unpack: Pass,
    scan: Pass,
    resolve: Pass,
    zero_buf: ID3D12Resource,
}

unsafe impl Send for Pipelines {}
unsafe impl Sync for Pipelines {}

struct WorkSlot {
    work_buf: ID3D12Resource,
    counter_buf: ID3D12Resource,
    token: Arc<()>,
    primed: bool,
}

unsafe impl Send for WorkSlot {}

struct WorkRing {
    slots: Vec<WorkSlot>,
    next: usize,
}

static WORK_RING: Mutex<WorkRing> = Mutex::new(WorkRing { slots: Vec::new(), next: 0 });

fn alloc_work_pair(device: &ID3D12Device) -> Result<(ID3D12Resource, ID3D12Resource), String> {
    let host = crate::host::host().ok_or("host device unavailable")?;
    let work_bytes = u64::from(MAX_SLOTS) * 8;
    let work_buf = crate::heaps::buffer(
        device,
        crate::heaps::Kind::Card,
        Pool::RayTracing,
        work_bytes,
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    )
    .or_else(|| host.uav_buffer(Pool::RayTracing, work_bytes))
    .ok_or("failed allocating RT shadow composite work buffer")?;
    let counter_buf = crate::heaps::buffer(
        device,
        crate::heaps::Kind::Card,
        Pool::RayTracing,
        16,
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    )
    .or_else(|| host.uav_buffer(Pool::RayTracing, 16))
    .ok_or("failed allocating RT shadow composite counter buffer")?;
    Ok((work_buf, counter_buf))
}

struct AcquiredWork {
    work_buf: ID3D12Resource,
    counter_buf: ID3D12Resource,
    token: Option<Arc<()>>,
    ring_slot: Option<usize>,
    primed: bool,
}

fn acquire_work_slot(device: &ID3D12Device) -> Result<AcquiredWork, String> {
    let mut ring = WORK_RING.lock().unwrap_or_else(|e| e.into_inner());
    let len = ring.slots.len();
    if let Some(slot) = (0..len)
        .map(|i| (ring.next + i) % len)
        .find(|&s| Arc::strong_count(&ring.slots[s].token) == 1)
    {
        ring.next = (slot + 1) % len;
        let entry = &ring.slots[slot];
        return Ok(AcquiredWork {
            work_buf: entry.work_buf.clone(),
            counter_buf: entry.counter_buf.clone(),
            token: Some(entry.token.clone()),
            ring_slot: Some(slot),
            primed: entry.primed,
        });
    }
    if len < MAX_WORK_SLOTS {
        let (work_buf, counter_buf) = alloc_work_pair(device)?;
        let token = Arc::new(());
        ring.slots.push(WorkSlot {
            work_buf: work_buf.clone(),
            counter_buf: counter_buf.clone(),
            token: token.clone(),
            primed: false,
        });
        let slot = len;
        ring.next = (slot + 1) % ring.slots.len();
        return Ok(AcquiredWork {
            work_buf,
            counter_buf,
            token: Some(token),
            ring_slot: Some(slot),
            primed: false,
        });
    }
    drop(ring);
    let (work_buf, counter_buf) = alloc_work_pair(device)?;
    Ok(AcquiredWork {
        work_buf,
        counter_buf,
        token: None,
        ring_slot: None,
        primed: false,
    })
}

fn mark_work_primed(work: &AcquiredWork) {
    if let Some(slot) = work.ring_slot {
        let mut ring = WORK_RING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = ring.slots.get_mut(slot) {
            entry.primed = true;
        }
    }
}

fn make_compute(
    device: &ID3D12Device,
    hlsl: &str,
    constants: u32,
    srv_count: u32,
    uav_count: u32,
) -> Result<Pass, String> {
    let mut ranges = Vec::new();
    if srv_count > 0 {
        ranges.push(D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: srv_count,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        });
    }
    if uav_count > 0 {
        ranges.push(D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: uav_count,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        });
    }
    let params = [
        crate::host::root_param_constants(0, constants),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
        },
    ];
    let root = crate::host::root_signature_from_params(device, &params)
        .map_err(|e| format!("root signature: {e}"))?;
    let code = crate::host::compile(hlsl, s!("main"), s!("cs_5_1"))
        .map_err(|e| format!("HLSL compile: {e}"))?;
    // SAFETY: valid compiled DXBC blob and live root signature.
    let pso = unsafe {
        device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })
            .map_err(|e| format!("CreateComputePipelineState: {e}"))?
    };
    Ok(Pass { root, pso })
}

fn pipelines(device: &ID3D12Device) -> Result<&'static Pipelines, String> {
    static MADE: OnceLock<Result<Pipelines, String>> = OnceLock::new();
    MADE.get_or_init(|| {
        let unpack = make_compute(device, UNPACK_HLSL, 2, 1, 1)?;
        let scan = make_compute(device, SCAN_HLSL, 5, 1, 3)?;
        let resolve = make_compute(device, RESOLVE_HLSL, 7, 4, 1)?;
        let host = crate::host::host().ok_or("host device unavailable")?;
        let (zero_buf, zero_ptr) = host
            .upload_buffer(Pool::RayTracing, 16)
            .ok_or("failed allocating RT shadow composite zero buffer")?;
        // Zero the persistently mapped 16-byte upload buffer once for counter clears.
        if !zero_ptr.is_null() {
            unsafe { std::ptr::write_bytes(zero_ptr, 0, 16) };
        }
        tracing::info!("rt_shadow_unpack: D3D12 unpack & secondary composite pipelines ready");
        Ok(Pipelines { unpack, scan, resolve, zero_buf })
    })
    .as_ref()
    .map_err(Clone::clone)
}

struct Ring {
    heap: ID3D12DescriptorHeap,
    tokens: Vec<Arc<()>>,
    next: usize,
    stride: usize,
}

unsafe impl Send for Ring {}

static RING: Mutex<Option<Ring>> = Mutex::new(None);

struct AcquiredHeap {
    heap: ID3D12DescriptorHeap,
    base_slot: u32,
    stride: usize,
    token: Option<Arc<()>>,
}

fn acquire_heap_slot(device: &ID3D12Device) -> Result<AcquiredHeap, String> {
    let mut guard = RING.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let heap = unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: HEAP_SLOTS_PER_PASS * RING_SLOTS as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("CreateDescriptorHeap: {e}"))?
        };
        let stride = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
        *guard = Some(Ring {
            heap,
            tokens: (0..RING_SLOTS).map(|_| Arc::new(())).collect(),
            next: 0,
            stride,
        });
    }
    let ring = guard.as_mut().unwrap();
    let len = ring.tokens.len();
    let idx = (0..len)
        .map(|i| (ring.next + i) % len)
        .find(|&s| Arc::strong_count(&ring.tokens[s]) == 1);
    let Some(slot) = idx else {
        // Fallback single-use heap when all ring slots are in flight.
        let heap = unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: HEAP_SLOTS_PER_PASS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("CreateDescriptorHeap (fallback): {e}"))?
        };
        return Ok(AcquiredHeap { heap, base_slot: 0, stride: ring.stride, token: None });
    };
    ring.next = (slot + 1) % len;
    Ok(AcquiredHeap {
        heap: ring.heap.clone(),
        base_slot: slot as u32 * HEAP_SLOTS_PER_PASS,
        stride: ring.stride,
        token: Some(ring.tokens[slot].clone()),
    })
}

fn srv_tex2d(device: &ID3D12Device, cpu: D3D12_CPU_DESCRIPTOR_HANDLE, res: &ID3D12Resource, format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT) {
    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MipLevels: 1,
                ..Default::default()
            },
        },
    };
    unsafe { device.CreateShaderResourceView(res, Some(&desc), cpu) };
}

fn uav_tex2d(device: &ID3D12Device, cpu: D3D12_CPU_DESCRIPTOR_HANDLE, res: &ID3D12Resource, format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT) {
    let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_UAV::default(),
        },
    };
    unsafe { device.CreateUnorderedAccessView(res, None, Some(&desc), cpu) };
}

fn raw_srv_buf(device: &ID3D12Device, cpu: D3D12_CPU_DESCRIPTOR_HANDLE, res: &ID3D12Resource, dwords: u32) {
    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                FirstElement: 0,
                NumElements: dwords,
                StructureByteStride: 0,
                Flags: D3D12_BUFFER_SRV_FLAG_RAW,
            },
        },
    };
    unsafe { device.CreateShaderResourceView(res, Some(&desc), cpu) };
}

fn raw_uav_buf(device: &ID3D12Device, cpu: D3D12_CPU_DESCRIPTOR_HANDLE, res: &ID3D12Resource, dwords: u32) {
    let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_UAV {
                FirstElement: 0,
                NumElements: dwords,
                StructureByteStride: 0,
                CounterOffsetInBytes: 0,
                Flags: D3D12_BUFFER_UAV_FLAG_RAW,
            },
        },
    };
    unsafe { device.CreateUnorderedAccessView(res, None, Some(&desc), cpu) };
}

fn has_duplicate_raw(ptrs: &[*mut core::ffi::c_void]) -> bool {
    for i in 0..ptrs.len() {
        for j in (i + 1)..ptrs.len() {
            if ptrs[i] == ptrs[j] {
                return true;
            }
        }
    }
    false
}

fn srv_pair(tex: &Arc<crate::resource::HostTexture>, layout: u32) -> Option<[Texture; 2]> {
    if holds(layout, ACCESS_SHADER_RESOURCE) {
        return None;
    }
    let sub = if tex.shape() == [1, 1, 1] { WHOLE } else { [0, 0, 0, 0, 0, 0] };
    Some(around(&tex.texture, sub, layout, ACCESS_SHADER_RESOURCE))
}

fn uav_pair(tex: &Arc<crate::resource::HostTexture>, layout: u32) -> Option<[Texture; 2]> {
    if tex.shape() == [1, 1, 1] {
        return Some(uav_around(&tex.texture, layout));
    }
    if holds(layout, ACCESS_UNORDERED_ACCESS) {
        return None;
    }
    Some(around(&tex.texture, [0, 0, 0, 0, 0, 0], layout, ACCESS_UNORDERED_ACCESS))
}

struct BarrierBuf {
    enter: [Texture; 5],
    exit: [Texture; 5],
    len: usize,
}

impl BarrierBuf {
    fn new() -> Self {
        // Zeroed `Texture` slots are never read past `self.len`.
        let empty = unsafe { std::mem::zeroed::<Texture>() };
        Self { enter: [empty; 5], exit: [empty; 5], len: 0 }
    }

    fn push(&mut self, pair: Option<[Texture; 2]>) {
        if let Some([to, back]) = pair {
            self.enter[self.len] = to;
            self.exit[self.len] = back;
            self.len += 1;
        }
    }

    fn enter_slice(&self) -> &[Texture] {
        &self.enter[..self.len]
    }

    fn exit_reversed(&mut self) -> &[Texture] {
        self.exit[..self.len].reverse();
        &self.exit[..self.len]
    }
}

/// Records either the RT local shadow composite (`secondary = Some([primary_map, secondary_map, secondary_atlas])`)
/// or the primary atlas unpack (`secondary = None`) into the title's open command list.
pub fn record_raw(list_ptr: usize, packed_ptr: usize, target_ptr: usize, secondary: Option<[usize; 3]>) -> Outcome {
    if list_ptr == 0 || packed_ptr == 0 || target_ptr == 0 {
        return Outcome::Nothing;
    }
    let Some(host) = crate::host::host() else {
        return Outcome::Nothing;
    };
    let Ok(pipes) = pipelines(&host.device) else {
        return Outcome::Nothing;
    };
    let Some(packed) = crate::resource::host_copy(packed_ptr as This) else {
        return Outcome::Nothing;
    };
    let Some(target) = crate::resource::host_copy(target_ptr as This) else {
        return Outcome::Nothing;
    };
    if has_duplicate_raw(&[packed.texture.as_raw(), target.texture.as_raw()]) {
        return Outcome::Nothing;
    }
    let (packed_desc, target_desc) = unsafe { (packed.texture.GetDesc(), target.texture.GetDesc()) };
    if packed_desc.Format != DXGI_FORMAT_R8_UINT
        || target_desc.Format != DXGI_FORMAT_R8_UINT
        || (target_desc.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0) == 0
    {
        return Outcome::Nothing;
    }

    let sec = secondary.and_then(|[pm, sm, sa]| {
        let pm = crate::resource::host_copy(pm as This)?;
        let sm = crate::resource::host_copy(sm as This)?;
        let sa = crate::resource::host_copy(sa as This)?;
        if has_duplicate_raw(&[
            packed.texture.as_raw(),
            target.texture.as_raw(),
            pm.texture.as_raw(),
            sm.texture.as_raw(),
            sa.texture.as_raw(),
        ]) {
            static WARNED: OnceLock<()> = OnceLock::new();
            if WARNED.set(()).is_ok() {
                tracing::warn!("rt_shadow_unpack: skipping composite due to aliased resource handles");
            }
            return None;
        }
        let (pmd, smd, sad) = unsafe { (pm.texture.GetDesc(), sm.texture.GetDesc(), sa.texture.GetDesc()) };
        if pmd.Format != DXGI_FORMAT_R32_UINT
            || smd.Format != DXGI_FORMAT_R32_UINT
            || sad.Format != DXGI_FORMAT_R8_UINT
            || (smd.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0) == 0
        {
            return None;
        }
        Some((pm, pmd, sm, smd, sa, sad))
    });

    crate::list::with_recording(list_ptr as This, |l, state| {
        // Resolve mid-list layouts under a single `entries` lock before allocating or holding resources.
        let mut barriers = BarrierBuf::new();
        if let Some((ref pm, _, ref sm, _, ref sa, _)) = sec {
            let Some([p_lay, t_lay, pm_lay, sm_lay, sa_lay]) =
                l.layouts0_of_now([&packed, &target, pm, sm, sa])
            else {
                return Outcome::Nothing;
            };
            let (Some(t_pair), Some(sm_pair)) = (uav_pair(&target, t_lay), uav_pair(sm, sm_lay)) else {
                return Outcome::Nothing;
            };
            barriers.push(srv_pair(&packed, p_lay));
            barriers.push(Some(t_pair));
            barriers.push(srv_pair(pm, pm_lay));
            barriers.push(Some(sm_pair));
            barriers.push(srv_pair(sa, sa_lay));
        } else {
            let Some([p_lay, t_lay]) = l.layouts0_of_now([&packed, &target]) else {
                return Outcome::Nothing;
            };
            let Some(t_pair) = uav_pair(&target, t_lay) else {
                return Outcome::Nothing;
            };
            barriers.push(srv_pair(&packed, p_lay));
            barriers.push(Some(t_pair));
        }

        // Acquire all GPU resources before recording any `keep`/`hold` on `HostList`.
        let Ok(heap_acq) = acquire_heap_slot(&host.device) else {
            return Outcome::Nothing;
        };
        let work_acq = if sec.is_some() {
            match acquire_work_slot(&host.device) {
                Ok(w) => Some(w),
                Err(_) => return Outcome::Nothing,
            }
        } else {
            None
        };

        let cpu0 = unsafe { heap_acq.heap.GetCPUDescriptorHandleForHeapStart() };
        let gpu0 = unsafe { heap_acq.heap.GetGPUDescriptorHandleForHeapStart() };
        let cpu_at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: cpu0.ptr + (heap_acq.base_slot + i) as usize * heap_acq.stride,
        };
        let gpu_at = |i: u32| D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: gpu0.ptr + (heap_acq.base_slot + i) as u64 * heap_acq.stride as u64,
        };

        if let Some(tok) = heap_acq.token {
            l.hold(Box::new(tok));
        }
        l.keep(&heap_acq.heap);
        l.keep(&packed.texture);
        l.keep(&target.texture);
        l.note_gpu_work();

        if let (Some((pm, pmd, sm, smd, sa, sad)), Some(work)) = (sec, work_acq) {
            mark_work_primed(&work);
            if let Some(tok) = work.token {
                l.hold(Box::new(tok));
            }
            l.keep(&pm.texture);
            l.keep(&sm.texture);
            l.keep(&sa.texture);
            l.keep(&work.work_buf);
            l.keep(&work.counter_buf);
            l.keep(&pipes.zero_buf);

            let tile_w = (pmd.Width as u32).min(smd.Width as u32);
            let tile_h = pmd.Height.min(smd.Height);
            let prim_pitch = (packed_desc.Width as u32 / 8).max(1);
            let sec_pitch = (sad.Width as u32 / 8).max(1);
            let dst_pitch = (target_desc.Width as u32 / 8).max(1);
            let prim_slots = prim_pitch.saturating_mul(packed_desc.Height / 8);
            let sec_slots = sec_pitch.saturating_mul(sad.Height / 8);
            let dst_slots = dst_pitch.saturating_mul(target_desc.Height / 8);
            let max_slots = MAX_SLOTS.min(dst_slots).max(1);

            // Single 9-slot heap entry: scan = 0..4 (t0, u0, u1, u2), resolve = 4..9 (t0, t1, t2, t3, u0).
            srv_tex2d(&host.device, cpu_at(0), &pm.texture, DXGI_FORMAT_R32_UINT);
            uav_tex2d(&host.device, cpu_at(1), &sm.texture, DXGI_FORMAT_R32_UINT);
            raw_uav_buf(&host.device, cpu_at(2), &work.counter_buf, 4);
            raw_uav_buf(&host.device, cpu_at(3), &work.work_buf, MAX_SLOTS * 2);

            srv_tex2d(&host.device, cpu_at(4), &packed.texture, DXGI_FORMAT_R8_UINT);
            srv_tex2d(&host.device, cpu_at(5), &sa.texture, DXGI_FORMAT_R8_UINT);
            raw_srv_buf(&host.device, cpu_at(6), &work.counter_buf, 4);
            raw_srv_buf(&host.device, cpu_at(7), &work.work_buf, MAX_SLOTS * 2);
            uav_tex2d(&host.device, cpu_at(8), &target.texture, DXGI_FORMAT_R8_UINT);

            let (prev_sync, prev_access) = if work.primed {
                (SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE)
            } else {
                (SYNC_NONE, ACCESS_NO_ACCESS)
            };
            let pre_copy: [Buffer; 2] = [
                buffer_barrier(&work.counter_buf, [prev_sync, SYNC_COPY], [prev_access, ACCESS_COPY_DEST]),
                buffer_barrier(&work.work_buf, [prev_sync, SYNC_COMPUTE_SHADING], [prev_access, ACCESS_UNORDERED_ACCESS]),
            ];
            let copy_to_scan = [buffer_barrier(
                &work.counter_buf,
                [SYNC_COPY, SYNC_COMPUTE_SHADING],
                [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
            )];
            let scan_to_resolve = [
                buffer_barrier(
                    &work.counter_buf,
                    [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                    [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
                ),
                buffer_barrier(
                    &work.work_buf,
                    [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                    [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
                ),
            ];

            record_mixed(l, &pre_copy, barriers.enter_slice());

            let scan_consts = [tile_w, tile_h, max_slots, prim_slots, sec_slots];
            let groups = RESOLVE_MAX_GROUPS.min(max_slots).max(1);
            let resolve_consts = [
                prim_pitch,
                sec_pitch,
                dst_pitch,
                target_desc.Width as u32,
                target_desc.Height,
                max_slots,
                groups,
            ];

            unsafe {
                // Zero composite counter.
                l.list.CopyBufferRegion(&work.counter_buf, 0, &pipes.zero_buf, 0, 16);
            }
            record_buffers(l, &copy_to_scan);

            unsafe {
                // Pass 1: tile scan (single SetDescriptorHeaps for both passes).
                l.list.SetDescriptorHeaps(&[Some(heap_acq.heap)]);
                l.list.SetComputeRootSignature(&pipes.scan.root);
                l.list.SetPipelineState(&pipes.scan.pso);
                l.list.SetComputeRoot32BitConstants(0, 5, scan_consts.as_ptr().cast(), 0);
                l.list.SetComputeRootDescriptorTable(1, gpu_at(0));
                l.list.Dispatch(tile_w.div_ceil(GROUP_SCAN), tile_h.div_ceil(GROUP_SCAN), 1);
            }
            record_buffers(l, &scan_to_resolve);

            unsafe {
                // Pass 2: grid-stride resolve (reuses bound descriptor heap).
                l.list.SetComputeRootSignature(&pipes.resolve.root);
                l.list.SetPipelineState(&pipes.resolve.pso);
                l.list.SetComputeRoot32BitConstants(0, 7, resolve_consts.as_ptr().cast(), 0);
                l.list.SetComputeRootDescriptorTable(1, gpu_at(4));
                l.list.Dispatch(groups, 1, 1);
            }

            record_textures(&l.list, barriers.exit_reversed());

            state.host_heaps_lost();
            Outcome::Composited
        } else {
            let width = (packed_desc.Width as u32).min(target_desc.Width as u32);
            let height = packed_desc.Height.min(target_desc.Height);
            srv_tex2d(&host.device, cpu_at(0), &packed.texture, DXGI_FORMAT_R8_UINT);
            uav_tex2d(&host.device, cpu_at(1), &target.texture, DXGI_FORMAT_R8_UINT);

            record_textures(&l.list, barriers.enter_slice());
            let consts = [width, height];
            unsafe {
                l.list.SetDescriptorHeaps(&[Some(heap_acq.heap)]);
                l.list.SetComputeRootSignature(&pipes.unpack.root);
                l.list.SetPipelineState(&pipes.unpack.pso);
                l.list.SetComputeRoot32BitConstants(0, 2, consts.as_ptr().cast(), 0);
                l.list.SetComputeRootDescriptorTable(1, gpu_at(0));
                l.list.Dispatch(width.div_ceil(GROUP_UNPACK), height.div_ceil(GROUP_UNPACK), 1);
            }
            record_textures(&l.list, barriers.exit_reversed());

            state.host_heaps_lost();
            Outcome::Unpacked
        }
    })
    .unwrap_or(Outcome::Nothing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacked_texel_matches_exact_sqrt_curve() {
        assert_eq!(unpacked_texel(0), 0);
        assert_eq!(unpacked_texel(63), 255);
        // Penumbra bits (top 2 bits) are masked off cleanly.
        assert_eq!(unpacked_texel(0b11_111111), 255);
        assert_eq!(unpacked_texel(0b10_000000), 0);
        for s in 0..=63u32 {
            let want = (((s as f64) / 63.0).powi(2) * 255.0).round() as u32;
            assert_eq!(unpacked_texel(s), want, "s={s}");
        }
    }

    #[test]
    fn duplicate_raw_detects_aliasing() {
        let a = 1usize as *mut core::ffi::c_void;
        let b = 2usize as *mut core::ffi::c_void;
        let c = 3usize as *mut core::ffi::c_void;
        assert!(!has_duplicate_raw(&[a, b, c]));
        assert!(has_duplicate_raw(&[a, b, a]));
        assert!(has_duplicate_raw(&[b, b]));
    }
}
