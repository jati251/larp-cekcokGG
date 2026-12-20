//! Universal tree LOD distance multiplier (ported from PengVIn).
//!
//! Scales tree mesh detail independently of the final 3D cutoff while keeping
//! billboard requests early, group activation ranges extended, map residency
//! request radii enlarged, and the fade band consistent in both directions.
//!
//! Controlled via `LARP_TREE_LOD=<1..=10>` (default unset / `1.0` — no hooks
//! installed when left at default).

use std::cell::RefCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use crate::detour::{DetourError, call_site, detour};

/// Retail title build verified for these sites.
pub const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

pub const DEFAULT: f32 = 1.0;
pub const MIN: f32 = DEFAULT;
pub const MAX: f32 = 10.0;
const MAX_DISTANCE: u16 = 500;
const FADE_WIDTH: u16 = 20;
const FADE_START: u16 = MAX_DISTANCE - FADE_WIDTH;
const BILLBOARD_SCALE_BUDGET: f32 = 1.5;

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

const BOUNDS_RVA: usize = 0x548_32E0;
const BOUNDS_ENTRY: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55];
const CLASSIFY: CallSite = CallSite { rva: 0x23D_861E, bytes: [0xE8, 0x6D, 0x03, 0x00, 0x00] };
const APPROACH: CallSite = CallSite { rva: 0x23D_4EEB, bytes: [0xE8, 0xE0, 0x4E, 0xCC, 0xFE] };
const ACTIVATION: CallSite = CallSite { rva: 0x4F2_C0DF, bytes: [0xE8, 0xAC, 0x29, 0x00, 0x00] };
const MODEL: CallSite = CallSite { rva: 0x68_DA29, bytes: [0xE8, 0x42, 0x97, 0x7D, 0x04] };
const REFRESH: CallSite = CallSite { rva: 0x4E6_6FC3, bytes: [0xE8, 0xA8, 0x01, 0x00, 0x00] };
const INSTANCE: CallSite = CallSite { rva: 0xDE_1DE7, bytes: [0xE8, 0x44, 0xE7, 0x28, 0x04] };
const BATCHES: CallSite = CallSite { rva: 0x556_436D, bytes: [0xE8, 0xDE, 0x2E, 0x90, 0xFF] };
const MESH: CallSite = CallSite { rva: 0x557_9D65, bytes: [0xE8, 0x76, 0xB9, 0x8E, 0xFF] };
const FADE: CallSite = CallSite { rva: 0x4E6_538F, bytes: [0xE8, 0x4C, 0x03, 0x00, 0x00] };
const SELECTION: CallSite = CallSite { rva: 0x4EC_70D1, bytes: [0xE8, 0x0A, 0x6F, 0x1A, 0xFB] };
const COVERAGE: CallSite = CallSite { rva: 0xDE_1E4B, bytes: [0xE8, 0x10, 0x21, 0x39, 0x04] };

const MAP_STORE_RVA: usize = 0xA02_4230;
const GROUP_VTABLE_RVA: usize = 0x62E_6BF0;
const TYPES_RVA: usize = 0x767_65A8;
const TREE_VTABLE_RVA: usize = 0x646_D6D0;

static APPROACH_FN: AtomicUsize = AtomicUsize::new(0);
static MAP_STORE: AtomicUsize = AtomicUsize::new(0);
static ACTIVATION_FN: AtomicUsize = AtomicUsize::new(0);
static GROUP_VTABLE: AtomicUsize = AtomicUsize::new(0);
static TYPES: AtomicUsize = AtomicUsize::new(0);
static SELECTION_FN: AtomicUsize = AtomicUsize::new(0);
static COVERAGE_FN: AtomicUsize = AtomicUsize::new(0);
static DRAWABLE_FN: AtomicUsize = AtomicUsize::new(0);
static TREE_VTABLE: AtomicUsize = AtomicUsize::new(0);
static BOUNDS_FN: AtomicUsize = AtomicUsize::new(0);
static CLASSIFY_FN: AtomicUsize = AtomicUsize::new(0);
static MAP_REVISION: AtomicUsize = AtomicUsize::new(0);
static MODEL_FN: AtomicUsize = AtomicUsize::new(0);
static INSTANCE_FN: AtomicUsize = AtomicUsize::new(0);
static BATCHES_FN: AtomicUsize = AtomicUsize::new(0);

static SCALE: AtomicU32 = AtomicU32::new(DEFAULT.to_bits());
static AVAILABLE: AtomicBool = AtomicBool::new(false);

pub fn scale_from_env() -> Option<f32> {
    let raw = std::env::var("LARP_TREE_LOD").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("off") || trimmed.eq_ignore_ascii_case("default") {
        return None;
    }
    let val = trimmed.parse::<f32>().ok().filter(|v| v.is_finite())?;
    let clamped = val.clamp(MIN, MAX).round();
    (clamped > DEFAULT).then_some(clamped)
}

fn current_multiplier() -> f32 {
    if AVAILABLE.load(Ordering::Acquire) {
        f32::from_bits(SCALE.load(Ordering::Relaxed))
    } else {
        DEFAULT
    }
}

fn scaled(stock: f32, multiplier: f32) -> f32 {
    if multiplier == DEFAULT || !stock.is_finite() || stock <= 0.0 {
        stock
    } else {
        stock * multiplier
    }
}

fn request_scale(stock: f32, multiplier: f32) -> f32 {
    scaled(stock, multiplier.min(DEFAULT))
}

fn extended_start(stock: f32, multiplier: f32, limit: f32) -> f32 {
    let desired = scaled(stock, multiplier);
    if multiplier > DEFAULT && stock.is_finite() && stock > 0.0 {
        desired.min(stock.max(limit))
    } else {
        desired
    }
}

fn handoff(stock: f32, multiplier: f32) -> f32 {
    extended_start(stock, multiplier, f32::from(FADE_START))
}

fn billboard_start(stock: f32, multiplier: f32) -> f32 {
    extended_start(stock, multiplier, f32::from(FADE_START) / BILLBOARD_SCALE_BUDGET)
}

fn instance_end(stock: f32, multiplier: f32) -> f32 {
    let start = handoff(stock, multiplier);
    if start > stock && stock > 0.0 {
        start + f32::from(FADE_WIDTH)
    } else {
        start
    }
}

fn request_radius2(stock: f32, outer: f32) -> f32 {
    if outer <= DEFAULT || stock <= 0.0 || !stock.is_finite() {
        return stock;
    }
    let radius = stock.sqrt();
    let extra = (radius * (outer - DEFAULT)).min(f32::from(MAX_DISTANCE) * (1.0 - outer.recip()));
    (radius + extra).powi(2).max(stock)
}

fn activation_range(stock: u16, model: u32, outer: f32) -> u16 {
    if stock == u16::MAX || model == 0 || outer <= DEFAULT {
        return stock;
    }
    let base = model.min(u32::from(stock)) as u16;
    let reach = (f32::from(base) * outer).ceil() as u16;
    let margin = stock - base;
    margin.saturating_add(reach.min(base.max(FADE_START))).min(u16::MAX - 1)
}

fn fade_factor(stock: f32, multiplier: f32, distance: u32) -> f32 {
    let factor = scaled(stock, multiplier);
    if multiplier > DEFAULT && distance != 0 && stock.is_finite() && stock > 0.0 {
        factor.min(stock.max(f32::from(FADE_START) / distance as f32))
    } else {
        factor
    }
}

fn coverage_width(end: f32, width: f32, multiplier: f32) -> f32 {
    if multiplier <= DEFAULT || end <= 0.0 || width < 0.0 || !end.is_finite() || !width.is_finite() {
        return width;
    }
    width + (end - end / multiplier)
}

#[repr(C, align(32))]
#[derive(Clone, Copy)]
struct Radii([f32; 8]);

#[derive(PartialEq)]
struct RequestKey {
    revision: usize,
    multiplier: f32,
    count: usize,
    records: usize,
    occupancy: usize,
    flags: usize,
    radii: usize,
}

#[derive(Default)]
struct Requests {
    key: Option<RequestKey>,
    occupied: Vec<u8>,
    expanded: Vec<Radii>,
    changed: usize,
}

#[repr(C, align(16))]
struct Spatial([MaybeUninit<usize>; 34]);

#[repr(C, align(16))]
struct Group([MaybeUninit<usize>; 28]);

#[repr(C, align(16))]
struct Band([f32; 4]);

thread_local! {
    static REQUESTS: RefCell<Requests> = RefCell::default();
    static ROWS: RefCell<Vec<MaybeUninit<u128>>> = const { RefCell::new(Vec::new()) };
}

extern "win64" fn hk_model(metadata: usize) -> f32 {
    let original = unsafe { std::mem::transmute::<usize, extern "win64" fn(usize) -> f32>(MODEL_FN.load(Ordering::Acquire)) };
    let stock = original(metadata);
    if metadata == 0 {
        return stock;
    }
    billboard_start(stock, current_multiplier())
}

extern "win64" fn hk_instance(index: u32, size: f32) -> f32 {
    let original = unsafe { std::mem::transmute::<usize, extern "win64" fn(u32, f32) -> f32>(INSTANCE_FN.load(Ordering::Acquire)) };
    instance_end(original(index, size), current_multiplier())
}

extern "win64" fn hk_batches() -> f32 {
    let original = unsafe { std::mem::transmute::<usize, extern "win64" fn() -> f32>(BATCHES_FN.load(Ordering::Acquire)) };
    request_scale(original(), current_multiplier())
}

extern "win64" fn hk_bounds_changed(grid: usize, slot: u32, bounds: usize, sphere: usize) {
    let original = unsafe { std::mem::transmute::<usize, extern "win64" fn(usize, u32, usize, usize)>(BOUNDS_FN.load(Ordering::Acquire)) };
    original(grid, slot, bounds, sphere);
    if grid == MAP_STORE.load(Ordering::Relaxed) + 0xc8 {
        MAP_REVISION.fetch_add(1, Ordering::Release);
    }
}

extern "win64" fn hk_classify(slot: u32, descriptor: usize) {
    let original = unsafe { std::mem::transmute::<usize, extern "win64" fn(u32, usize)>(CLASSIFY_FN.load(Ordering::Acquire)) };
    original(slot, descriptor);
    MAP_REVISION.fetch_add(1, Ordering::Release);
}

unsafe fn mesh_map(store: usize, i: usize) -> bool {
    unsafe {
        let used = *((store + 0x60) as *const *const u8);
        if *used.add(i / 8) & (1 << (i % 8)) == 0 {
            return false;
        }
        let entry = *((store + 0x38) as *const usize) + i * 0x30;
        *((entry + 0x20) as *const u32) == 0x0208_23ff && *((entry + 0x28) as *const u32) == 0x401
    }
}

unsafe fn approach_input(
    grid: usize,
    store: usize,
    x: f32,
    outer: f32,
    scratch: &mut Requests,
) -> Option<Spatial> {
    unsafe {
        let word = |offset: usize| *((grid + offset) as *const usize);
        let count = *((grid + 0x4c) as *const u32) as usize;
        if outer <= DEFAULT
            || count == 0
            || !x.is_finite()
            || word(8) != store
            || *((grid + 0x24) as *const u8) != 0
            || *((store + 0x40) as *const u32) != 0x30
            || count > *((store + 0x44) as *const u32) as usize
            || count > 0x3f_ffff
            || *((store + 0x38) as *const usize) == 0
            || *((store + 0x60) as *const usize) == 0
            || [0x18, 0x50, 0x60, 0x70, 0x80].iter().any(|&off| word(off) == 0)
        {
            return None;
        }
        let key = RequestKey {
            revision: MAP_REVISION.load(Ordering::Acquire),
            multiplier: outer,
            count,
            records: *((store + 0x38) as *const usize),
            occupancy: *((store + 0x60) as *const usize),
            flags: word(0x18),
            radii: word(0x80),
        };
        let occupied = std::slice::from_raw_parts(key.occupancy as *const u8, count.div_ceil(8));
        if scratch.key.as_ref() != Some(&key) || scratch.occupied != occupied {
            let blocks = count.div_ceil(8);
            scratch.expanded.resize(blocks, Radii([0.0; 8]));
            std::ptr::copy_nonoverlapping(key.radii as *const Radii, scratch.expanded.as_mut_ptr(), blocks);
            let flags = key.flags as *const u16;
            let mut changed = 0;
            for i in 0..count {
                if *flags.add(i) >> 9 == 4 && mesh_map(store, i) {
                    let r2 = &mut scratch.expanded[i / 8].0[i % 8];
                    *r2 = request_radius2(*r2, outer);
                    changed += 1;
                }
            }
            scratch.occupied.clear();
            scratch.occupied.extend_from_slice(occupied);
            scratch.changed = changed;
            scratch.key = Some(key);
        }
        if scratch.changed == 0 {
            return None;
        }
        let mut copy = Spatial([MaybeUninit::uninit(); 34]);
        for off in [8, 0x18, 0x20, 0x48, 0x50, 0x60, 0x70, 0x108] {
            copy.0[off / 8] = ((grid + off) as *const MaybeUninit<usize>).read();
        }
        copy.0[0x80 / 8].write(scratch.expanded.as_ptr() as usize);
        Some(copy)
    }
}

extern "win64" fn hk_approach(grid: usize, bounds: usize, mask: u32, visit: usize, point: u8) {
    let original = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(usize, usize, u32, usize, u8)>(APPROACH_FN.load(Ordering::Acquire))
    };
    let outer = current_multiplier();
    let store = MAP_STORE.load(Ordering::Relaxed);
    if outer <= DEFAULT || point != 1 || mask & 0x10 == 0 || grid != store + 0xc8 {
        return original(grid, bounds, mask, visit, point);
    }
    REQUESTS.with(|storage| {
        let Ok(mut scratch) = storage.try_borrow_mut() else {
            return original(grid, bounds, mask, visit, point);
        };
        let local = unsafe {
            let x = (*(bounds as *const f32) + *((bounds + 16) as *const f32)) * 0.5;
            approach_input(grid, store, x, outer, &mut scratch)
        };
        let input = local.as_ref().map_or(grid, |g| std::ptr::from_ref(g) as usize);
        original(input, bounds, mask, visit, point);
    });
}

unsafe fn tree_model(actor: usize, class: usize, types: usize) -> Option<u32> {
    unsafe {
        if actor == 0 || (actor as *const usize).read_unaligned() != class {
            return None;
        }
        let index = ((actor + 0xec) as *const u32).read_unaligned();
        if index == u32::MAX || types == 0 || ((types + index as usize * 0xe0 + 0x24) as *const u8).read() == 0 {
            return None;
        }
        Some(((actor + 0xe8) as *const u32).read_unaligned())
    }
}

unsafe fn adjusted_group(
    group: usize,
    start: usize,
    count: usize,
    outer: f32,
    scratch: &mut Vec<MaybeUninit<u128>>,
    class: usize,
    types: usize,
) -> Option<Group> {
    unsafe {
        let flags = ((group + 0x28) as *const u16).read_unaligned();
        let compact = flags & 1 != 0;
        let (offset, stride, field) = if compact { (0x70, 4, 0) } else { (8, 80, 24) };
        let rows = ((group + offset) as *const usize).read_unaligned();
        let actors = if compact { ((group + 0x50) as *const usize).read_unaligned() } else { rows };
        if rows == 0 || actors == 0 {
            return None;
        }
        let data = rows + start * stride;
        let mut copy = None;
        for i in 0..count {
            let at = i * stride + field;
            let word = ((data + at) as *const u32).read_unaligned();
            if (word >> 16) & 15 != 12 {
                continue;
            }
            let ptr = actors + (start + i) * if compact { 8 } else { stride };
            let actor = (ptr as *const usize).read_unaligned();
            let Some(model) = tree_model(actor, class, types) else {
                continue;
            };
            let range = activation_range(word as u16, model, outer);
            if range == word as u16 {
                continue;
            }
            if copy.is_none() {
                let mut header = Group([MaybeUninit::new(0); 28]);
                header.0[5].write(flags as usize);
                if compact {
                    std::ptr::copy_nonoverlapping(
                        (group + 0x50) as *const MaybeUninit<usize>,
                        header.0.as_mut_ptr().add(10),
                        18,
                    );
                }
                let bytes = (count * stride).next_multiple_of(16);
                scratch.resize(bytes / 16, MaybeUninit::uninit());
                let dst = scratch.as_mut_ptr().cast::<MaybeUninit<u8>>();
                std::ptr::copy_nonoverlapping(data as *const MaybeUninit<u8>, dst, bytes);
                header.0[offset / 8].write((dst as usize).wrapping_sub(start * stride));
                copy = Some(header);
            }
            scratch.as_mut_ptr().cast::<u8>().add(at).cast::<u16>().write_unaligned(range);
        }
        copy
    }
}

extern "win64" fn hk_activation(ctx: usize, out: usize, group: usize, count: *mut i32) {
    let original = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(usize, usize, usize, *mut i32)>(ACTIVATION_FN.load(Ordering::Acquire))
    };
    let outer = current_multiplier();
    if outer <= DEFAULT || unsafe { *count } <= 0 {
        return original(ctx, out, group, count);
    }
    ROWS.with(|storage| {
        let Ok(mut rows) = storage.try_borrow_mut() else {
            return original(ctx, out, group, count);
        };
        let local = unsafe {
            let start = ((ctx + 0x1ec) as *const u32).read_unaligned() as usize;
            let types = (TYPES.load(Ordering::Relaxed) as *const usize).read_unaligned();
            adjusted_group(group, start, *count as usize, outer, &mut rows, GROUP_VTABLE.load(Ordering::Relaxed), types)
        };
        let input = local.as_ref().map_or(group, |g| std::ptr::from_ref(g) as usize);
        original(ctx, out, input, count);
    });
}

unsafe fn is_tree(this: usize) -> bool {
    unsafe {
        (this as *const usize).read_unaligned() == TREE_VTABLE.load(Ordering::Relaxed)
            && ((this + 0x320) as *const usize).read_unaligned() != 0
    }
}

extern "win64" fn hk_selection(this: usize, pass: usize, view: usize, stock: f32, output: usize) -> usize {
    let original = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(usize, usize, usize, f32, usize) -> usize>(SELECTION_FN.load(Ordering::Acquire))
    };
    let multiplier = current_multiplier();
    let value = if multiplier != DEFAULT && unsafe { is_tree(this) } {
        scaled(stock, multiplier)
    } else {
        stock
    };
    original(this, pass, view, value, output)
}

fn drawable_scale(this: usize, final_fade: bool) -> f32 {
    let original = unsafe { std::mem::transmute::<usize, extern "win64" fn(usize) -> f32>(DRAWABLE_FN.load(Ordering::Acquire)) };
    let stock = original(this);
    let multiplier = current_multiplier();
    if multiplier == DEFAULT || !unsafe { is_tree(this) } {
        return stock;
    }
    if final_fade {
        let distance = unsafe { ((this + 0x2b4) as *const u32).read_unaligned() };
        fade_factor(stock, multiplier, distance)
    } else {
        scaled(stock, multiplier)
    }
}

extern "win64" fn hk_mesh(this: usize) -> f32 {
    drawable_scale(this, false)
}

extern "win64" fn hk_fade(this: usize) -> f32 {
    drawable_scale(this, true)
}

extern "win64" fn hk_coverage(
    region: usize,
    masks: usize,
    count: u32,
    origin: usize,
    ends: *const Band,
    widths: *const Band,
) {
    let original = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(usize, usize, u32, usize, *const Band, *const Band)>(COVERAGE_FN.load(Ordering::Acquire))
    };
    let multiplier = current_multiplier();
    if multiplier <= DEFAULT || !(2..=4).contains(&count) {
        return original(region, masks, count, origin, ends, widths);
    }
    let mut expanded = Band(unsafe { (*widths).0 });
    for i in 0..(count as usize - 1) {
        expanded.0[i] = coverage_width(unsafe { (*ends).0[i] }, expanded.0[i], multiplier);
    }
    original(region, masks, count, origin, ends, &expanded);
}

/// Verifies all 12 sites and installs the tree LOD hooks with `multiplier` in `1..=10`.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(
    blake3_hex: &str,
    base: usize,
    size: usize,
    multiplier: f32,
) -> Result<bool, DetourError> {
    if blake3_hex != BUILD || !multiplier.is_finite() || multiplier <= DEFAULT {
        return Ok(false);
    }
    if MODEL.target() != REFRESH.target() {
        return Err(DetourError::OtherCode(base + REFRESH.rva));
    }
    if MESH.target() != FADE.target() {
        return Err(DetourError::OtherCode(base + FADE.rva));
    }
    if BOUNDS_RVA + BOUNDS_ENTRY.len() > size
        || unsafe { std::slice::from_raw_parts((base + BOUNDS_RVA) as *const u8, BOUNDS_ENTRY.len()) }
            != BOUNDS_ENTRY
    {
        return Err(DetourError::OtherCode(base + BOUNDS_RVA));
    }
    for site in [CLASSIFY, APPROACH, ACTIVATION, MODEL, REFRESH, INSTANCE, BATCHES, MESH, FADE, SELECTION, COVERAGE] {
        if site.rva + 5 > size
            || unsafe { std::slice::from_raw_parts((base + site.rva) as *const u8, 5) } != site.bytes
        {
            return Err(DetourError::OtherCode(base + site.rva));
        }
    }

    let factor = multiplier.clamp(MIN, MAX).round();
    SCALE.store(factor.to_bits(), Ordering::Relaxed);
    MAP_STORE.store(base + MAP_STORE_RVA, Ordering::Relaxed);
    CLASSIFY_FN.store(base + CLASSIFY.target(), Ordering::Release);
    APPROACH_FN.store(base + APPROACH.target(), Ordering::Release);
    GROUP_VTABLE.store(base + GROUP_VTABLE_RVA, Ordering::Relaxed);
    TYPES.store(base + TYPES_RVA, Ordering::Relaxed);
    ACTIVATION_FN.store(base + ACTIVATION.target(), Ordering::Release);
    TREE_VTABLE.store(base + TREE_VTABLE_RVA, Ordering::Relaxed);
    DRAWABLE_FN.store(base + MESH.target(), Ordering::Release);
    COVERAGE_FN.store(base + COVERAGE.target(), Ordering::Release);
    SELECTION_FN.store(base + SELECTION.target(), Ordering::Release);
    MODEL_FN.store(base + MODEL.target(), Ordering::Release);
    INSTANCE_FN.store(base + INSTANCE.target(), Ordering::Release);
    BATCHES_FN.store(base + BATCHES.target(), Ordering::Release);

    // SAFETY: all 12 sites verified above before any title thread runs.
    unsafe {
        detour(base + BOUNDS_RVA, &BOUNDS_ENTRY, &[], hk_bounds_changed as *const () as usize, &BOUNDS_FN)?;
        call_site(base + CLASSIFY.rva, &CLASSIFY.bytes, hk_classify as *const () as usize)?;
        call_site(base + APPROACH.rva, &APPROACH.bytes, hk_approach as *const () as usize)?;
        call_site(base + ACTIVATION.rva, &ACTIVATION.bytes, hk_activation as *const () as usize)?;
        call_site(base + MODEL.rva, &MODEL.bytes, hk_model as *const () as usize)?;
        call_site(base + REFRESH.rva, &REFRESH.bytes, hk_model as *const () as usize)?;
        call_site(base + INSTANCE.rva, &INSTANCE.bytes, hk_instance as *const () as usize)?;
        call_site(base + BATCHES.rva, &BATCHES.bytes, hk_batches as *const () as usize)?;
        call_site(base + MESH.rva, &MESH.bytes, hk_mesh as *const () as usize)?;
        call_site(base + FADE.rva, &FADE.bytes, hk_fade as *const () as usize)?;
        call_site(base + SELECTION.rva, &SELECTION.bytes, hk_selection as *const () as usize)?;
        call_site(base + COVERAGE.rva, &COVERAGE.bytes, hk_coverage as *const () as usize)?;
    }
    AVAILABLE.store(true, Ordering::Release);
    tracing::info!(multiplier = factor, "tree_lod: extended tree LOD distance multiplier enabled");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_and_billboard_ranges_stay_matched() {
        assert_eq!(billboard_start(135.0, 1.0), 135.0);
        assert_eq!(billboard_start(135.0, 2.0), 270.0);
        assert_eq!(billboard_start(135.0, 10.0) * 1.5, 480.0);
        assert_eq!(billboard_start(550.0, 10.0), 550.0);
        assert_eq!(instance_end(135.0 * 1.5, 2.0), 425.0);
        assert_eq!(instance_end(135.0 * 1.5, 10.0), 500.0);
        assert_eq!(handoff(120.0, 10.0), 480.0);
        assert_eq!(handoff(30.0, 10.0), 300.0);
        assert_eq!(activation_range(12000, 12000, MAX), 12000);
        assert_eq!(MODEL.target(), REFRESH.target());
        assert_eq!(MESH.target(), FADE.target());
    }
}
