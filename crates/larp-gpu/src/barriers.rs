//! The title's barrier groups and the layer's own waits on host lists.
//!
//! The title records its orderings as barrier groups only (`BarrierX`,
//! `crate::list` `barrier_groups`): PC `D3D12_BARRIER_GROUP`s of buffer and
//! texture barriers, the values PC sync, access and layout constants.
//! Each call becomes a batch (adjacent independent batches may share
//! a host `Barrier` call): its buffer
//! entries as global barriers, one per entry with its four values
//! unchanged (those that order nothing on the host, SyncBefore or
//! SyncAfter NONE, are dropped), and its texture entries as texture
//! barriers on the host textures ([`Read::texture`]). A buffer barrier's
//! resource has no host counterpart: a title buffer's bytes are served by
//! whichever host buffer holds their address (its host copy,
//! `crate::shadow`; the graphics heap's one buffer, `crate::heapfeed`; a
//! piece's buffer, `crate::pieces`), so no one host
//! resource stands for it. The layer's own waits become global barriers
//! that name what follows them ([`Wait`]).
//!
//! # Textures
//!
//! A title texture's host texture is in the layout the title's records
//! state, subresource by subresource, at every point of the order in which
//! the lists are submitted. The title makes that true by itself: it creates
//! the texture with its initial layout (the host texture is made in it,
//! `crate::resource` `hosted`, at its first use or at the first barrier
//! that names it, so that none is recorded without it), records a barrier
//! wherever a use needs another layout, and states a list's first use of a
//! texture in a list of its own that it submits ahead.
//! The layer changes no title texture's
//! layout for a use that mirrors a title command (a draw's targets, a
//! table's views, a copy, a clear, a resolve): the title recorded the
//! layout each needs. A host texture named by enhanced barriers is named by
//! no legacy `ResourceBarrier` (the specification allows the two on one
//! texture only through the common state): a legacy transition of the
//! title's is recorded as the texture barrier it stands for
//! ([`title_transition`]), its other legacy barriers of a texture name no
//! resource (`crate::list` `host_barrier`). The layer's own textures (a
//! depth texture's twins, an object at a loaded handle,
//! `crate::resource::HostTexture::rest`) keep legacy states, and an entry
//! of the title's that names one is not passed.
//!
//! An entry is translated by itself, so the layout before one entry is the
//! layout after the entry before it without the layer keeping any
//! ([`side`]):
//! - SHADER_RESOURCE becomes GENERIC_READ, and an access SHADER_RESOURCE
//!   in a read layout also has COPY_SOURCE, its sync COPY: a texture the
//!   title's shaders read is one the layer's copies read too (frame
//!   generation's copies of the upscaler's inputs, a cast view's copy),
//!   with no barrier of the layer's. A list cannot bracket such a read: it
//!   does not know the layout a texture has at its start.
//! - Layout 31, the back buffer handed to the display (state 22), becomes
//!   the common layout with any access: the layer reads the frame from it
//!   there (`crate::host` `present`).
//! - UNORDERED_ACCESS on a depth texture becomes the common layout with
//!   any access. The host gives a depth texture no unordered access: the
//!   shaders write its colour twin (`crate::resource::Twin`), and the
//!   common layout holds the reads and writes of the copies between the
//!   two, which stand at these entries: behind one that enters the layout
//!   the depth texture is copied to the twin, ahead of one that leaves it
//!   the twin to the depth texture ([`Read::twins`]). The entry's sync
//!   and access are also passed as a global barrier, which orders the
//!   twin's writes and reads: the texture barrier does not name the twin.
//!   A pure shader UAV wait can instead name both legacy twin resources.
//! - Everything else, the subresource range and the flags, is the title's.
//!
//! What the layer records of its own on a title texture outside these: at
//! a submission, ahead of or behind its lists (uploads, the copy back of
//! written textures, the capture, the present), bracketed from and to the
//! layout each subresource has there ([`bracket`]), which each list's
//! entries are applied to when the list is submitted
//! (`crate::host::HostList::layouts_submitted`).
//!
//! An indirect record is ordered before its fetch by the title's barriers
//! alone, passed through, wherever they stand on the one host queue, and by
//! its waits for memory values, which need no barrier: the write a queue
//! waits for ends its `ExecuteCommandLists` call
//! (`crate::host::Host::send_groups`), the waiter's list is sent after it,
//! and D3D12 finishes and flushes a call's work at its completion
//! (DirectX-Specs `D3D12EnhancedBarriers.md`). The layer orders only what it
//! writes itself, the clamp's scratch ([`Wait::ClampAfter`]).
//!
//! With diagnostics each call and each wait of the layer's own is a line of
//! the frame dump's ops file, and the diagnostics report counts them.

use windows::Win32::Graphics::Direct3D12::{
    D3D12_BARRIER_GROUP, D3D12_BARRIER_GROUP_0, D3D12_BARRIER_TYPE_BUFFER, D3D12_BARRIER_TYPE_GLOBAL,
    D3D12_BARRIER_TYPE_TEXTURE, D3D12_BUFFER_BARRIER, D3D12_GLOBAL_BARRIER, D3D12_TEXTURE_BARRIER,
    ID3D12GraphicsCommandList, ID3D12GraphicsCommandList7, ID3D12Resource,
};
use windows::core::Interface;

use crate::host::HostList;

// D3D12_BARRIER_SYNC bits.
pub(crate) const SYNC_NONE: u32 = 0;
pub(crate) const SYNC_ALL: u32 = 0x1;
const SYNC_DRAW: u32 = 0x2;
const SYNC_INDEX_INPUT: u32 = 0x4;
const SYNC_VERTEX_SHADING: u32 = 0x8;
const SYNC_PIXEL_SHADING: u32 = 0x10;
const SYNC_DEPTH_STENCIL: u32 = 0x20;
const SYNC_RENDER_TARGET: u32 = 0x40;
const SYNC_SPLIT: u32 = 0x8000_0000;
pub(crate) const SYNC_COMPUTE_SHADING: u32 = 0x80;
pub(crate) const SYNC_COPY: u32 = 0x200;
const SYNC_RESOLVE: u32 = 0x400;
const SYNC_CLEAR_UAV: u32 = 0x8000;
pub(crate) const SYNC_EXECUTE_INDIRECT: u32 = 0x800;
pub(crate) const SYNC_ALL_SHADING: u32 = 0x1000;
// D3D12_BARRIER_ACCESS bits.
pub(crate) const ACCESS_COMMON: u32 = 0;
const ACCESS_CONSTANT_BUFFER: u32 = 0x2;
const ACCESS_RENDER_TARGET: u32 = 0x8;
pub(crate) const ACCESS_UNORDERED_ACCESS: u32 = 0x10;
const ACCESS_DEPTH_STENCIL_WRITE: u32 = 0x20;
const ACCESS_DEPTH_STENCIL_READ: u32 = 0x40;
pub(crate) const ACCESS_SHADER_RESOURCE: u32 = 0x80;
pub(crate) const ACCESS_INDIRECT_ARGUMENT: u32 = 0x200;
pub(crate) const ACCESS_COPY_DEST: u32 = 0x400;
pub(crate) const ACCESS_COPY_SOURCE: u32 = 0x800;
const ACCESS_RESOLVE_DEST: u32 = 0x1000;
const ACCESS_RESOLVE_SOURCE: u32 = 0x2000;
pub(crate) const ACCESS_NO_ACCESS: u32 = 0x8000_0000;
// D3D12_BARRIER_LAYOUT values; 31 is the console's for a back buffer handed
// to the display.
pub(crate) const LAYOUT_UNDEFINED: u32 = u32::MAX;
pub(crate) const LAYOUT_COMMON: u32 = 0;
const LAYOUT_GENERIC_READ: u32 = 1;
const LAYOUT_RENDER_TARGET: u32 = 2;
pub(crate) const LAYOUT_UNORDERED_ACCESS: u32 = 3;
const LAYOUT_DEPTH_STENCIL_WRITE: u32 = 4;
const LAYOUT_DEPTH_STENCIL_READ: u32 = 5;
const LAYOUT_SHADER_RESOURCE: u32 = 6;
pub(crate) const LAYOUT_COPY_SOURCE: u32 = 7;
pub(crate) const LAYOUT_COPY_DEST: u32 = 8;
const LAYOUT_RESOLVE_SOURCE: u32 = 9;
const LAYOUT_RESOLVE_DEST: u32 = 10;
const LAYOUT_SHADING_RATE_SOURCE: u32 = 11;
const LAYOUT_DIRECT_GENERIC_READ: u32 = 19;
const LAYOUT_DISPLAYED: u32 = 31;

/// The sync bits the title's sync mapping gives (`gctx_state_code_to_barrier_sync`
/// 0x144E3A780; the title's global barrier ORs pending ones): ALL,
/// INDEX_INPUT, VERTEX_SHADING, PIXEL_SHADING, DEPTH_STENCIL, RENDER_TARGET,
/// COMPUTE_SHADING, COPY, RESOLVE, EXECUTE_INDIRECT, ALL_SHADING.
const SYNC_IMAGE: u32 = 0x1 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000;
/// The access bits its access mapping gives (`gctx_state_code_to_barrier_access`
/// 0x144E3A820); NO_ACCESS only alone.
const ACCESS_IMAGE: u32 =
    0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000 | 0x10000;

/// The accesses each texture layout allows, for the layouts no other
/// contains (the specification's "Layout Access Compatibility", a direct
/// queue's): COMMON (SHADER_RESOURCE, COPY_DEST, COPY_SOURCE,
/// UNORDERED_ACCESS), GENERIC_READ (SHADER_RESOURCE, COPY_SOURCE,
/// DEPTH_STENCIL_READ, RESOLVE_SOURCE, SHADING_RATE_SOURCE), RENDER_TARGET,
/// DEPTH_STENCIL_WRITE (with DEPTH_STENCIL_READ), RESOLVE_DEST. The other
/// access bits are a buffer's, which has no layout.
const LAYOUTS: [u32; 5] = [0x80 | 0x400 | 0x800 | 0x10, 0x80 | 0x800 | 0x40 | 0x2000 | 0x10000, 0x8, 0x20 | 0x40, 0x1000];

/// The most groups a title call has (its batch holds 256), and records of
/// one kind (1,024).
const MOST_GROUPS: u32 = 256;
const MOST_RECORDS: u32 = 1024;

const GROUP_TEXTURE: u32 = 1;
const GROUP_BUFFER: u32 = 2;

/// `D3D12_BARRIER_GROUP` as the title builds it.
#[repr(C)]
struct Group {
    kind: u32,
    count: u32,
    records: *const u8,
}

/// `D3D12_BUFFER_BARRIER`.
#[repr(C)]
struct BufferRecord {
    sync: [u32; 2],
    access: [u32; 2],
    resource: usize,
    offset: u64,
    size: u64,
}

/// `D3D12_TEXTURE_BARRIER`, with its `D3D12_BARRIER_SUBRESOURCE_RANGE`
/// (first mip, mips, first slice, slices, first plane, planes).
#[repr(C)]
struct TextureRecord {
    sync: [u32; 2],
    access: [u32; 2],
    layout: [u32; 2],
    resource: usize,
    sub: [u32; 6],
    flags: u32,
    _pad: u32,
}
/// A texture barrier's first mip level when it names every subresource.
const ALL_SUBRESOURCES: u32 = u32::MAX;
const _: () = assert!(size_of::<Group>() == 16);
const _: () = assert!(size_of::<BufferRecord>() == 40);
const _: () = assert!(size_of::<TextureRecord>() == 64);
const _: () = assert!(size_of::<Global>() == size_of::<D3D12_GLOBAL_BARRIER>());
const _: () = assert!(size_of::<Buffer>() == size_of::<D3D12_BUFFER_BARRIER>());
const _: () = assert!(size_of::<Buffer>() == size_of::<BufferRecord>());
const _: () = assert!(size_of::<Texture>() == size_of::<D3D12_TEXTURE_BARRIER>());
const _: () = assert!(size_of::<Texture>() == size_of::<TextureRecord>());

/// A buffer barrier on a host buffer (`D3D12_BUFFER_BARRIER`'s layout):
/// sync and access before and after, the buffer (borrowed: whoever records
/// the barrier holds it), offset 0, and size `u64::MAX` (whole resource, as
/// D3D12 Enhanced Barriers requires for buffer barriers).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Buffer {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
    pub(crate) resource: *mut core::ffi::c_void,
    pub(crate) offset: u64,
    pub(crate) size: u64,
}

/// A texture barrier on a host texture (`D3D12_TEXTURE_BARRIER`'s layout):
/// sync, access and layout before and after, the texture (borrowed: whoever
/// records the barrier holds it), the subresource range (an index with no
/// mip count, all of them for `u32::MAX`; or first mip, mips, first slice,
/// slices, first plane, planes) and the flags (1: discard).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Texture {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
    pub(crate) layout: [u32; 2],
    resource: *mut core::ffi::c_void,
    pub(crate) sub: [u32; 6],
    flags: u32,
}

/// Every subresource of a texture, as a barrier's range.
pub(crate) const WHOLE: [u32; 6] = [ALL_SUBRESOURCES, 0, 0, 0, 0, 0];

/// The title layouts in which the title writes a texture (target,
/// unordered access, depth write, copy and resolve destination, including
/// queue-specific variants): a list whose entry takes a texture to one names it
/// as written for the order between the host queues
/// (`crate::host::HostList::stated`).
fn written_layout(layout: u32) -> bool {
    matches!(layout, 2 | 3 | 4 | 8 | 10 | 20 | 23 | 26 | 29)
}

/// One side of a title texture entry on the host: the layout, access and
/// sync of the title's `(layout, access, sync)` (the module's notes say why
/// each). `depth_unordered`: the texture is a depth texture the title also
/// asks unordered access for.
fn side(layout: u32, access: u32, sync: u32, depth_unordered: bool) -> (u32, u32, u32) {
    // (ALL names every stage: no other bit goes with it. NONE goes with no
    // access.)
    let with_copy = |sync: u32| if sync & SYNC_ALL != 0 || sync == SYNC_NONE { sync } else { sync | SYNC_COPY };
    let (layout, access, sync) = match layout {
        LAYOUT_DISPLAYED => (LAYOUT_COMMON, ACCESS_COMMON, SYNC_ALL),
        LAYOUT_UNORDERED_ACCESS if depth_unordered => {
            if access == ACCESS_NO_ACCESS {
                (LAYOUT_COMMON, access, sync)
            } else {
                (LAYOUT_COMMON, ACCESS_COMMON, with_copy(sync))
            }
        }
        LAYOUT_SHADER_RESOURCE | LAYOUT_GENERIC_READ | LAYOUT_DIRECT_GENERIC_READ => {
            let layout = if layout == LAYOUT_SHADER_RESOURCE { LAYOUT_GENERIC_READ } else { layout };
            if access != ACCESS_NO_ACCESS && access & ACCESS_SHADER_RESOURCE != 0 {
                (layout, access | ACCESS_COPY_SOURCE, with_copy(sync))
            } else {
                (layout, access, sync)
            }
        }
        _ => (layout, access, sync),
    };
    // A title's scope the enhanced barriers do not take (#2389): NONE goes
    // with NO_ACCESS only and ALL stands alone. Widened to ALL, which waits
    // for more, never for less.
    let sync = if sync & SYNC_ALL != 0 || (sync == SYNC_NONE && access != ACCESS_NO_ACCESS) { SYNC_ALL } else { sync };
    (layout, access, sync)
}

/// The layout a title texture's host texture is made in for the layout the
/// title creates it with ([`side`]'s; a texture the title creates in no
/// layout, a member of its alias pool, in the common one: the first
/// barrier that names it leaves UNDEFINED, which any layout may be left
/// as).
pub(crate) fn made_in(layout: u32, depth_unordered: bool) -> u32 {
    match side(layout, ACCESS_COMMON, SYNC_ALL, depth_unordered).0 {
        LAYOUT_UNDEFINED => LAYOUT_COMMON,
        layout => layout,
    }
}

/// A legacy resource state the title creates a texture in, as the layout
/// the enhanced barriers specification gives a texture created in it.
pub(crate) fn state_layout(state: u32) -> u32 {
    match crate::host::texture_state(state) {
        0 => LAYOUT_COMMON,
        0x4 => LAYOUT_RENDER_TARGET,
        0x8 => LAYOUT_UNORDERED_ACCESS,
        0x10 => LAYOUT_DEPTH_STENCIL_WRITE,
        0x20 => LAYOUT_DEPTH_STENCIL_READ,
        0x40 | 0x80 | 0xc0 => LAYOUT_SHADER_RESOURCE,
        0x400 => LAYOUT_COPY_DEST,
        0x800 => LAYOUT_COPY_SOURCE,
        0x1000 => LAYOUT_RESOLVE_DEST,
        0x2000 => LAYOUT_RESOLVE_SOURCE,
        0x100_0000 => LAYOUT_SHADING_RATE_SOURCE,
        // Several read states together: with the depth read, the direct
        // queue's (every host queue is one), which holds it.
        state if state & 0x20 != 0 => LAYOUT_DIRECT_GENERIC_READ,
        _ => LAYOUT_GENERIC_READ,
    }
}

/// Shader and copy accesses allowed by a texture layout on its owning queue.
/// Only queue-specific COMMON layouts permit UAVs on ordinary textures.
fn texture_access_mask(layout: u32) -> u32 {
    const COMMON: u32 = ACCESS_SHADER_RESOURCE | ACCESS_COPY_DEST | ACCESS_COPY_SOURCE;
    match layout {
        LAYOUT_COMMON => COMMON,
        18 | 24 => COMMON | ACCESS_UNORDERED_ACCESS,
        LAYOUT_GENERIC_READ | 19 | 25 => ACCESS_SHADER_RESOURCE | ACCESS_COPY_SOURCE,
        LAYOUT_UNORDERED_ACCESS | 20 | 26 => ACCESS_UNORDERED_ACCESS,
        LAYOUT_SHADER_RESOURCE | 21 | 27 => ACCESS_SHADER_RESOURCE,
        LAYOUT_COPY_SOURCE | 22 | 28 => ACCESS_COPY_SOURCE,
        LAYOUT_COPY_DEST | 23 | 29 => ACCESS_COPY_DEST,
        _ => 0,
    }
}

/// Whether a shader or copy access requires no layout change.
pub(crate) fn holds(layout: u32, access: u32) -> bool {
    access != ACCESS_COMMON && texture_access_mask(layout) & access == access
}

/// Whether `D3D12_BARRIER_SUBRESOURCE_RANGE` `sub` covers flattened
/// `subresource` on a texture of `shape = [mips, slices, planes]`.
pub(crate) fn subresource_in_range(shape: [u32; 3], sub: [u32; 6], subresource: u32) -> bool {
    let [mips, slices, planes] = shape;
    let Some(total) = mips.checked_mul(slices).and_then(|n| n.checked_mul(planes)) else {
        return false;
    };
    if subresource >= total {
        return false;
    }
    if sub[1] == 0 {
        return sub[0] == u32::MAX || sub[0] == subresource;
    }
    let mip = subresource % mips;
    let slice = (subresource / mips) % slices;
    let plane = subresource / (mips * slices);
    mip >= sub[0]
        && mip < sub[0].saturating_add(sub[1])
        && slice >= sub[2]
        && slice < sub[2].saturating_add(sub[3])
        && plane >= sub[4]
        && plane < sub[4].saturating_add(sub[5])
}

/// Resolves the current host layout of flattened `subresource` starting from
/// `initial` and applying barrier `(sub, layout)` entries in recording order.
pub(crate) fn resolve_subresource_layout(
    shape: [u32; 3],
    initial: u32,
    entries: impl IntoIterator<Item = ([u32; 6], u32)>,
    subresource: u32,
) -> Option<u32> {
    let [mips, slices, planes] = shape;
    let total = mips.checked_mul(slices)?.checked_mul(planes)?;
    if subresource >= total {
        return None;
    }
    let mut layout = initial;
    for (sub, stated) in entries {
        if subresource_in_range(shape, sub, subresource) {
            layout = stated;
        }
    }
    Some(layout)
}

/// The texture barriers that take host texture `texture` of a title
/// texture, at a submission (ahead of or behind its lists: the layouts it
/// has are those of the lists submitted, `HostTexture::layouts`), to a
/// layout in which a list of the layer's may use it with `access`
/// ([`ACCESS_COPY_SOURCE`], [`ACCESS_COPY_DEST`] or, for a shader of the
/// layer's that reads it, [`ACCESS_SHADER_RESOURCE`]), and those that take
/// it back: none for a subresource whose layout holds the access. One in
/// no layout (the title's last barrier left it UNDEFINED) is taken from
/// and back to UNDEFINED with no access, as the specification asks.
pub(crate) fn bracket(texture: &crate::resource::HostTexture, access: u32) -> (Vec<Texture>, Vec<Texture>) {
    let mut there = Vec::new();
    let mut back = Vec::new();
    append_bracket(texture, access, &mut there, &mut back);
    (there, back)
}

/// Adapted from @frizzynero's Whiskey v0.1.2. Runtime recording only.
/// Keep the experiment outside the pipeline manifest's LARP_/VKD3D_ inputs.
pub(crate) fn scoped_barriers() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::enabled_by_default("VODKA_SCOPED_BARRIERS"))
}

/// Append only the required layout transitions. In particular, layouts()
/// includes untouched subresources. A synthetic COMMON -> COMMON wait
/// would impose SyncAfter ALL on the title's next barrier for each of them.
pub(crate) fn append_bracket(
    texture: &crate::resource::HostTexture,
    access: u32,
    there: &mut Vec<Texture>,
    back: &mut Vec<Texture>,
) {
    #[cfg(feature = "diagnostics")]
    let start = there.len();
    for (sub, layout) in texture.layouts() {
        if let Some([to, from]) = bracket_range(texture.texture.as_raw(), sub, layout, access) {
            there.push(to);
            back.push(from);
        }
    }
    #[cfg(feature = "diagnostics")]
    stats::add(stats::BRACKETS, (there.len() - start) as u64);
}

fn bracket_range(resource: *mut core::ffi::c_void, sub: [u32; 6], layout: u32, access: u32) -> Option<[Texture; 2]> {
    (!holds(layout, access)).then(|| around_resource(resource, sub, layout, access))
}

/// Coalesced uploads use a global copy wait. Actual scoped layout returns
/// need their own ExecuteCommandLists boundary because the next title
/// SyncBefore is unknown, even if it appears on a different command list.
pub(crate) fn can_prepend_upload(back: &[Texture], scoped: bool) -> bool {
    !scoped || back.is_empty()
}

fn resting_scope(layout: u32, scoped: bool) -> (u32, u32) {
    match layout {
        LAYOUT_UNDEFINED => (SYNC_NONE, ACCESS_NO_ACCESS),
        _ if !scoped => (SYNC_ALL, ACCESS_COMMON),
        LAYOUT_RENDER_TARGET => (SYNC_RENDER_TARGET, ACCESS_RENDER_TARGET),
        LAYOUT_UNORDERED_ACCESS | 20 | 26 => (SYNC_ALL_SHADING | SYNC_CLEAR_UAV, ACCESS_UNORDERED_ACCESS),
        LAYOUT_DEPTH_STENCIL_WRITE => (SYNC_DEPTH_STENCIL, ACCESS_DEPTH_STENCIL_WRITE | ACCESS_DEPTH_STENCIL_READ),
        LAYOUT_DEPTH_STENCIL_READ => (SYNC_DEPTH_STENCIL, ACCESS_DEPTH_STENCIL_READ),
        LAYOUT_SHADER_RESOURCE | 21 | 27 => (SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE),
        LAYOUT_COPY_SOURCE | 22 | 28 => (SYNC_COPY, ACCESS_COPY_SOURCE),
        LAYOUT_COPY_DEST | 23 | 29 => (SYNC_COPY, ACCESS_COPY_DEST),
        LAYOUT_RESOLVE_SOURCE => (SYNC_RESOLVE, ACCESS_RESOLVE_SOURCE),
        LAYOUT_RESOLVE_DEST => (SYNC_RESOLVE, ACCESS_RESOLVE_DEST),
        _ => (SYNC_ALL, ACCESS_COMMON),
    }
}

/// The two barriers that take the subresources `sub` of `texture` from
/// `layout` to the layout of `access` ([`ACCESS_COPY_SOURCE`],
/// [`ACCESS_COPY_DEST`] or [`ACCESS_SHADER_RESOURCE`]) and back.
pub(crate) fn around(texture: &ID3D12Resource, sub: [u32; 6], layout: u32, access: u32) -> [Texture; 2] {
    around_resource(texture.as_raw(), sub, layout, access)
}

fn around_resource(resource: *mut core::ffi::c_void, sub: [u32; 6], layout: u32, access: u32) -> [Texture; 2] {
    let (to, used) = match access {
        ACCESS_COPY_DEST => (LAYOUT_COPY_DEST, SYNC_COPY),
        ACCESS_SHADER_RESOURCE => (LAYOUT_SHADER_RESOURCE, SYNC_ALL_SHADING),
        ACCESS_UNORDERED_ACCESS => (LAYOUT_UNORDERED_ACCESS, SYNC_ALL_SHADING),
        _ => (LAYOUT_COPY_SOURCE, SYNC_COPY),
    };
    let (sync, held) = resting_scope(layout, scoped_barriers());
    // A layout doesn't tell us the preceding barrier's SyncAfter. The
    // incoming sync must cover it even if the only legal access is narrow.
    let before = if layout == LAYOUT_UNDEFINED { SYNC_NONE } else { SYNC_ALL };
    [
        Texture { sync: [before, used], access: [held, access], layout: [layout, to], resource, sub, flags: 0 },
        Texture { sync: [used, sync], access: [access, held], layout: [to, layout], resource, sub, flags: 0 },
    ]
}

/// Transitions all subresources of `texture` from its current `layout` into
/// `UNORDERED_ACCESS` (or emits a same-layout UAV execution/memory barrier
/// when `layout` already allows UAV access) and back.
pub(crate) fn uav_around(texture: &ID3D12Resource, layout: u32) -> [Texture; 2] {
    if holds(layout, ACCESS_UNORDERED_ACCESS) {
        let resource = texture.as_raw();
        return [
            Texture {
                sync: [SYNC_ALL, SYNC_COMPUTE_SHADING],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                layout: [layout, layout],
                resource,
                sub: WHOLE,
                flags: 0,
            },
            Texture {
                sync: [SYNC_COMPUTE_SHADING, SYNC_ALL],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                layout: [layout, layout],
                resource,
                sub: WHOLE,
                flags: 0,
            },
        ];
    }
    around(texture, WHOLE, layout, ACCESS_UNORDERED_ACCESS)
}

pub(crate) fn buffer_barrier(resource: &ID3D12Resource, sync: [u32; 2], access: [u32; 2]) -> Buffer {
    Buffer { sync, access, resource: resource.as_raw(), offset: 0, size: u64::MAX }
}

/// Transitions all subresources of a `LAYOUT_SHADER_RESOURCE` texture into
/// `LAYOUT_UNORDERED_ACCESS` for compute writes and back to `LAYOUT_SHADER_RESOURCE`.
pub(crate) fn srv_to_uav_around(texture: &ID3D12Resource) -> [Texture; 2] {
    use windows::core::Interface;
    let resource = texture.as_raw();
    let sub = [u32::MAX, 0, 0, 0, 0, 0];
    [
        Texture {
            sync: [SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING],
            access: [ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS],
            layout: [LAYOUT_SHADER_RESOURCE, LAYOUT_UNORDERED_ACCESS],
            resource,
            sub,
            flags: 0,
        },
        Texture {
            sync: [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
            layout: [LAYOUT_UNORDERED_ACCESS, LAYOUT_SHADER_RESOURCE],
            resource,
            sub,
            flags: 0,
        },
    ]
}

/// Diagnostics (the pass recorder's and the capture's copies inside a
/// title list): the two barriers around a copy out of the first
/// subresource of title texture `texture` where a command of the title's
/// in the list just used it with legacy state `last`
/// (`crate::host::HostList::last_use`), by the layout that use needs: a
/// target's, an unordered access view's, a written depth plane's. None
/// where the layout holds the copy's read: any use that reads the texture
/// through a shader's view ([`side`]), and unordered access to a depth
/// texture, which is its twin's. (Not told apart: a depth view that
/// writes the stencil plane alone, which has the depth plane in a read
/// layout; a depth view that writes no plane and is not sampled, whose
/// layout, DEPTH_STENCIL_READ, does not hold the copy's read.)
#[cfg(feature = "diagnostics")]
pub(crate) fn read_first(texture: &ID3D12Resource, last: u32, depth: bool) -> Option<[Texture; 2]> {
    let layout = match last {
        0x4 => LAYOUT_RENDER_TARGET,
        0x8 if !depth => LAYOUT_UNORDERED_ACCESS,
        0x10 => LAYOUT_DEPTH_STENCIL_WRITE,
        _ => return None,
    };
    Some(around(texture, [0, 0, 0, 0, 0, 0], layout, ACCESS_COPY_SOURCE))
}

/// One `Barrier` call of the texture barriers `barriers` into `list`, a
/// list of the layer's own (nothing for none).
pub(crate) fn record_textures(list: &ID3D12GraphicsCommandList, barriers: &[Texture]) {
    if barriers.is_empty() {
        return;
    }
    match list.cast::<ID3D12GraphicsCommandList7>() {
        Ok(list7) => {
            // Helper lists have no HostList or saved title batch.
            let compute = crate::queues::async_compute()
                && unsafe { list7.GetType() } == windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_COMPUTE;
            if compute {
                let textures: Vec<_> = barriers.iter().map(sanitize_compute_texture).collect();
                record(&list7, &[], &textures);
            } else {
                record(&list7, &[], barriers);
            }
        }
        Err(e) => crate::host::fail(format_args!("a host list is no ID3D12GraphicsCommandList7 ({e})")),
    }
}

/// The barriers that take the whole of a depth texture from the common
/// layout to DEPTH_STENCIL_WRITE and back: around the pass that draws a
/// depth plane's twin into the plane (`crate::host::HostList::twin_out`),
/// where an entry takes the whole texture out of UNORDERED_ACCESS.
pub(crate) fn depth_written(texture: &crate::resource::HostTexture) -> [Texture; 2] {
    use windows::core::Interface;
    let resource = texture.texture.as_raw();
    let (common, write) = (LAYOUT_COMMON, LAYOUT_DEPTH_STENCIL_WRITE);
    [
        Texture {
            sync: [SYNC_ALL, SYNC_DEPTH_STENCIL],
            access: [ACCESS_COMMON, ACCESS_DEPTH_STENCIL_WRITE],
            layout: [common, write],
            resource,
            sub: WHOLE,
            flags: 0,
        },
        Texture {
            sync: [SYNC_DEPTH_STENCIL, SYNC_ALL],
            access: [ACCESS_DEPTH_STENCIL_WRITE, ACCESS_COMMON],
            layout: [write, common],
            resource,
            sub: WHOLE,
            flags: 0,
        },
    ]
}

/// A global barrier: sync before and after, access before and after
/// (`D3D12_GLOBAL_BARRIER`'s layout).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Global {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
}

/// What a group of an unknown type or an entry with a value outside the
/// title's mappings becomes: everything before, everything after.
pub(crate) const FULL: Global = Global { sync: [SYNC_ALL, SYNC_ALL], access: [ACCESS_COMMON, ACCESS_COMMON] };

impl Global {
    /// Whether what follows it reads indirect arguments behind it: SyncAfter
    /// covers execute-indirect and AccessAfter names indirect arguments or
    /// any access (the test vkd3d-proton makes,
    /// `d3d12_barrier_invalidates_indirect_arguments`).
    pub(crate) fn orders_indirect(&self) -> bool {
        self.sync[1] & (SYNC_ALL | SYNC_EXECUTE_INDIRECT) != 0
            && (self.access[1] == ACCESS_COMMON || self.access[1] & ACCESS_INDIRECT_ARGUMENT != 0)
    }

    /// Whether D3D12 takes its access pair in a global barrier. A global
    /// barrier changes no texture's layout, so it "may not be used in
    /// transitions that otherwise would require a layout change"
    /// (Microsoft's D3D12EnhancedBarriers.md, "Global Barriers"; the debug
    /// layer's id 1331, and the list does not close): the accesses a
    /// texture can be given, before and after together, must be ones a
    /// single layout allows ([`LAYOUTS`]; that this is the runtime's test
    /// is read from its two refusals, DEPTH_STENCIL_WRITE to
    /// SHADER_RESOURCE and the rule for COMMON, not from the
    /// specification). Any access before (COMMON) goes with any after
    /// alone, and NO_ACCESS is no global barrier's.
    fn global_takes(&self) -> bool {
        let [before, after] = self.access;
        if before == ACCESS_COMMON || after == ACCESS_COMMON {
            return after == ACCESS_COMMON && before != ACCESS_NO_ACCESS;
        }
        if before == ACCESS_NO_ACCESS || after == ACCESS_NO_ACCESS {
            return false;
        }
        let textures = (before | after) & LAYOUTS.iter().fold(0, |all, l| all | l);
        LAYOUTS.iter().any(|layout| textures & !layout == 0)
    }

    /// Whether its values are in the image of the title's mappings.
    fn known(&self) -> bool {
        let access = |a: u32| a == ACCESS_NO_ACCESS || a & !ACCESS_IMAGE == 0;
        self.sync.iter().all(|&s| s & !SYNC_IMAGE == 0) && self.access.iter().all(|&a| access(a))
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn text(&self) -> String {
        format!(
            "sync {}>{} access {}>{}",
            sync_name(self.sync[0]),
            sync_name(self.sync[1]),
            access_name(self.access[0]),
            access_name(self.access[1])
        )
    }
}

#[cfg(feature = "diagnostics")]
const SYNC_NAMES: [(u32, &str); 19] = [
    (0x1, "ALL"),
    (0x2, "DRAW"),
    (0x4, "INDEX_INPUT"),
    (0x8, "VERTEX_SHADING"),
    (0x10, "PIXEL_SHADING"),
    (0x20, "DEPTH_STENCIL"),
    (0x40, "RENDER_TARGET"),
    (0x80, "COMPUTE_SHADING"),
    (0x100, "RAYTRACING"),
    (0x200, "COPY"),
    (0x400, "RESOLVE"),
    (0x800, "EXECUTE_INDIRECT"),
    (0x1000, "ALL_SHADING"),
    (0x2000, "NON_PIXEL_SHADING"),
    (0x4000, "EMIT_RTAS_POSTBUILD_INFO"),
    (0x8000, "CLEAR_UAV"),
    (0x80_0000, "BUILD_RTAS"),
    (0x100_0000, "COPY_RTAS"),
    (0x8000_0000, "SPLIT"),
];

#[cfg(feature = "diagnostics")]
const ACCESS_NAMES: [(u32, &str); 18] = [
    (0x1, "VERTEX_BUFFER"),
    (0x2, "CONSTANT_BUFFER"),
    (0x4, "INDEX_BUFFER"),
    (0x8, "RENDER_TARGET"),
    (0x10, "UNORDERED_ACCESS"),
    (0x20, "DEPTH_STENCIL_WRITE"),
    (0x40, "DEPTH_STENCIL_READ"),
    (0x80, "SHADER_RESOURCE"),
    (0x100, "STREAM_OUTPUT"),
    (0x200, "INDIRECT_ARGUMENT"),
    (0x400, "COPY_DEST"),
    (0x800, "COPY_SOURCE"),
    (0x1000, "RESOLVE_DEST"),
    (0x2000, "RESOLVE_SOURCE"),
    (0x4000, "RTAS_READ"),
    (0x8000, "RTAS_WRITE"),
    (0x1_0000, "SHADING_RATE_SOURCE"),
    (0x8000_0000, "NO_ACCESS"),
];

/// The names of the bits of `value`, joined by `|`; bits without a name in
/// hex; `zero` for none.
#[cfg(feature = "diagnostics")]
fn bit_names(value: u32, names: &[(u32, &str)], zero: &str) -> String {
    if value == 0 {
        return zero.to_owned();
    }
    let mut text = String::new();
    let mut left = value;
    for &(bit, name) in names {
        if value & bit != 0 {
            if !text.is_empty() {
                text.push('|');
            }
            text.push_str(name);
            left &= !bit;
        }
    }
    if left != 0 {
        if !text.is_empty() {
            text.push('|');
        }
        text.push_str(&format!("{left:#x}"));
    }
    text
}

#[cfg(feature = "diagnostics")]
fn sync_name(sync: u32) -> String {
    bit_names(sync, &SYNC_NAMES, "NONE")
}

#[cfg(feature = "diagnostics")]
fn access_name(access: u32) -> String {
    bit_names(access, &ACCESS_NAMES, "COMMON")
}

#[cfg(feature = "diagnostics")]
fn layout_name(layout: u32) -> String {
    if layout == u32::MAX { "UNDEFINED".to_owned() } else { layout.to_string() }
}

/// What a title call states, read.
#[derive(Default)]
pub(crate) struct Read {
    /// Entries kept, as global barriers, in the title's order.
    pub(crate) kept: Vec<Global>,
    /// Entries dropped: SyncBefore NONE; SyncAfter NONE (SyncBefore not).
    pub(crate) dropped: [u32; 2],
    /// Whether a kept entry orders execute-indirect after it
    /// ([`Global::orders_indirect`]).
    pub(crate) orders_indirect: bool,
    /// Kept entries given the clamp's read ([`Read::widen`]).
    widened: u32,
    /// Kept entries given any access ([`Read::host_access`]).
    any_access: u32,
    /// The call's texture entries as barriers on the host textures, in the
    /// title's order ([`Read::texture`]), and the host textures they
    /// borrow.
    textures: Vec<Texture>,
    copies: Vec<std::sync::Arc<crate::resource::HostTexture>>,
    /// What each of `textures` says of its texture to the list
    /// (`crate::host::HostList::stated`): its place in `copies`, and
    /// whether the entry goes to a layout the title writes it in.
    says: Vec<(usize, bool)>,
    /// The entries that take a depth texture with a colour twin into
    /// UNORDERED_ACCESS (true) or out of it: the texture's place in
    /// `copies`, its twin and the entry's subresource range. The twin is
    /// given what the depth texture holds behind the first kind, the depth
    /// texture what the twin holds ahead of the second (not where the
    /// other layout is UNDEFINED: nothing is held).
    twins: Vec<(bool, usize, std::sync::Arc<crate::resource::Twin>, [u32; 6])>,
    /// Pure UAV dependencies on the legacy colour and optional plane twin.
    twin_waits: Vec<std::sync::Arc<crate::resource::Twin>>,
    /// Texture entries whose texture has no host texture (the host refused
    /// it): not passed.
    refused: u32,
    /// Diagnostics: resource and index in `textures` for whole-texture
    /// barriers, in recording order, and resources named by a range.
    #[cfg(feature = "diagnostics")]
    told: Vec<(usize, usize)>,
    #[cfg(feature = "diagnostics")]
    ranged_named: Vec<usize>,
    /// Diagnostic entries waiting to be counted after host lookups finish.
    #[cfg(feature = "diagnostics")]
    entries: Vec<(Global, Option<usize>)>,
}

/// The groups of a title call `(count, groups)`, read into `read` (emptied
/// first). A group of an unknown type or with a record count outside
/// 1..=1024, a call of more than 256 groups, and an entry with a value
/// outside the title's mappings, become [`FULL`] (counted).
pub(crate) fn read(count: u32, groups: *const u8, read: &mut Read) {
    read.kept.clear();
    read.dropped = [0; 2];
    read.orders_indirect = false;
    read.widened = 0;
    read.any_access = 0;
    read.textures.clear();
    read.copies.clear();
    read.says.clear();
    read.twins.clear();
    read.twin_waits.clear();
    read.refused = 0;
    #[cfg(feature = "diagnostics")]
    {
        read.told.clear();
        read.ranged_named.clear();
        read.entries.clear();
    }
    if groups.is_null() || count > MOST_GROUPS {
        #[cfg(feature = "diagnostics")]
        stats::add(stats::UNKNOWN_GROUPS, 1);
        read.keep(FULL);
    } else {
        // SAFETY: the title passes `count` groups.
        let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        for group in groups {
            if group.records.is_null() || group.count == 0 || group.count > MOST_RECORDS {
                #[cfg(feature = "diagnostics")]
                stats::add(stats::UNKNOWN_GROUPS, 1);
                read.keep(FULL);
                continue;
            }
            match group.kind {
                GROUP_BUFFER => {
                    // SAFETY: the group holds `count` buffer barriers.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<BufferRecord>(), group.count as usize)
                    };
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::BUFFER_ENTRIES, u64::from(group.count));
                    for r in records {
                        let g = Global { sync: r.sync, access: r.access };
                        #[cfg(feature = "diagnostics")]
                        read.entries.push((g, Some(r.resource)));
                        read.take(g);
                    }
                }
                GROUP_TEXTURE => {
                    // SAFETY: the group holds `count` texture barriers.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<TextureRecord>(), group.count as usize)
                    };
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::TEXTURE_ENTRIES, u64::from(group.count));
                    for r in records {
                        #[cfg(feature = "diagnostics")]
                        read.entries.push((Global { sync: r.sync, access: r.access }, None));
                        read.texture(r);
                    }
                }
                _ => {
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::UNKNOWN_GROUPS, 1);
                    read.keep(FULL);
                }
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    {
        stats::entries(&read.entries);
        stats::add(stats::PASSED, read.kept.len() as u64);
        stats::add(stats::DROPPED_BEFORE, u64::from(read.dropped[0]));
        stats::add(stats::DROPPED_AFTER, u64::from(read.dropped[1]));
        stats::add(stats::CALLS, 1);
        stats::add(stats::TEXTURES_PASSED, read.textures.len() as u64);
        stats::add(stats::TEXTURES_REFUSED, u64::from(read.refused));
        if read.kept.is_empty() && read.textures.is_empty() {
            stats::add(stats::EMPTY_CALLS, 1);
        }
        if read.orders_indirect {
            stats::add(stats::CALLS_ORDERING_INDIRECT, 1);
        }
    }
}

/// `D3D12_BARRIER_FLAG_DISCARD`: prior texture contents are discarded across
/// the layout transition.
const BARRIER_FLAG_DISCARD: u32 = 1;

impl Texture {
    fn discards_contents(&self) -> bool {
        self.flags & BARRIER_FLAG_DISCARD != 0 || self.layout.contains(&LAYOUT_UNDEFINED)
    }

    fn ordering_boundary(&self) -> bool {
        self.flags != 0 || self.layout.contains(&LAYOUT_UNDEFINED)
            || self.access.contains(&ACCESS_NO_ACCESS) || self.sync.iter().any(|s| s & SYNC_SPLIT != 0)
    }
}

/// Queue-specific UAV / COMMON enhanced-barrier layout values that may touch a
/// depth texture's colour twin alongside generic `UNORDERED_ACCESS` / `COMMON`.
fn layout_touches_twin(layout: u32) -> bool {
    matches!(
        layout,
        LAYOUT_COMMON | LAYOUT_UNORDERED_ACCESS | 18 | 20 | 24 | 26
    )
}

/// A legacy resource UAV wait cannot replace a layout change, a split,
/// or the wider ordering implied by COMMON or non-shading stages.
fn pure_twin_wait(r: &TextureRecord) -> bool {
    const SHADING: u32 = SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING | SYNC_COMPUTE_SHADING | SYNC_ALL_SHADING;
    r.flags == 0
        && r.layout == [LAYOUT_UNORDERED_ACCESS; 2]
        && r.access == [ACCESS_UNORDERED_ACCESS; 2]
        && r.sync.iter().all(|&s| s != SYNC_NONE && s & !SHADING == 0)
}

/// Pure decision helper for a depth-twin texture barrier: returns
/// `(emit_global, twin_copy)` where `twin_copy` is `Some(true)` for `twin_in`
/// (`depth -> twin`), `Some(false)` for `twin_out` (`twin -> depth`), or `None`.
fn twin_barrier_actions(from: u32, to: u32, flags: u32) -> (bool, Option<bool>) {
    let emit_global = layout_touches_twin(from) || layout_touches_twin(to);
    let discarded = (flags & BARRIER_FLAG_DISCARD) != 0;
    let copy = if to == LAYOUT_UNORDERED_ACCESS
        && !discarded
        && !matches!(from, LAYOUT_UNORDERED_ACCESS | LAYOUT_UNDEFINED)
    {
        Some(true)
    } else if from == LAYOUT_UNORDERED_ACCESS
        && !discarded
        && !matches!(to, LAYOUT_UNORDERED_ACCESS | LAYOUT_UNDEFINED)
    {
        Some(false)
    } else {
        None
    };
    (emit_global, copy)
}

/// Whether an entry is one half of a split barrier (`SYNC_SPLIT` in either
/// sync slot). Split halves must keep identical access pairs and stay
/// paired (Microsoft's D3D12 Enhanced Barriers spec, "Split Barriers"), so
/// they are never merged, never used to cover another entry, and never
/// dropped by subsumption.
fn has_split(g: Global) -> bool {
    g.sync.iter().any(|&s| s & SYNC_SPLIT != 0)
}

/// Expands the aggregate sync scopes to the scopes they supersede
/// (Microsoft's D3D12 Enhanced Barriers spec, "Aggregate Synchronization
/// Scopes"): `DRAW` supersedes `INDEX_INPUT`, `VERTEX_SHADING`,
/// `PIXEL_SHADING`, `DEPTH_STENCIL` and `RENDER_TARGET`;
/// `ALL_SHADING` supersedes `VERTEX_SHADING`, `PIXEL_SHADING` and
/// `COMPUTE_SHADING`. Every other bit (including `SPLIT`) is kept as-is,
/// so an aggregate made only of its constituents does not claim the
/// aggregate bit itself: coverage stays conservative.
///
/// Adapted from OceanDrive `58d4718b8b` (the same-sync merge and
/// subsumption pass in `victory-gpu`'s `barriers.rs`).
fn expand_sync(s: u32) -> u32 {
    let mut bits = s;
    if s & SYNC_DRAW != 0 {
        bits |= SYNC_INDEX_INPUT | SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING | SYNC_DEPTH_STENCIL | SYNC_RENDER_TARGET;
    }
    if s & SYNC_ALL_SHADING != 0 {
        bits |= SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING | SYNC_COMPUTE_SHADING;
    }
    bits
}

/// Whether sync scope `a` covers every stage of sync scope `b`, with
/// aggregate scopes expanded on both sides ([`expand_sync`]). `ALL`
/// covers everything.
fn sync_covers(a: u32, b: u32) -> bool {
    a & SYNC_ALL != 0 || expand_sync(a) & expand_sync(b) == expand_sync(b)
}

/// Whether access mask `a` covers access mask `b` on one side of a
/// barrier. `ACCESS_COMMON` is a wildcard: as `AccessBefore` it implies
/// the set of all write accesses, and as `AccessAfter` the data must be
/// available for any layout-compatible access (Microsoft's spec), so it
/// covers any specific access -- but never `NO_ACCESS`, which means no
/// access at all and is covered only by itself. Only `COMMON` covers
/// `COMMON`, whose zero value would pass every bitwise subset test.
fn access_covers(a: u32, b: u32) -> bool {
    a == b
        || (a == ACCESS_COMMON && b != ACCESS_NO_ACCESS)
        || (a != ACCESS_NO_ACCESS && b != ACCESS_NO_ACCESS && b != ACCESS_COMMON && a & b == b)
}

/// The union of two access masks for a merged barrier, or `None` when
/// either is `NO_ACCESS`: a `NO_ACCESS` side flushes and invalidates
/// nothing, so unioning it with a real access would invent work the
/// entry never asked for. `COMMON` absorbs any specific access.
fn merge_access(a: u32, b: u32) -> Option<u32> {
    if a == ACCESS_NO_ACCESS || b == ACCESS_NO_ACCESS {
        return None;
    }
    Some(if a == ACCESS_COMMON || b == ACCESS_COMMON { ACCESS_COMMON } else { a | b })
}

/// The `LARP_BARRIER_MERGE=0` kill-switch setting for a raw env value:
/// only `0` (after trimming) disables the merge, anything else --
/// including an unset variable -- leaves it on, so an A/B run differs
/// only by that one variable.
fn barrier_merge_setting(value: Option<&str>) -> bool {
    !matches!(value.map(str::trim), Some("0"))
}

/// Whether the same-sync merge and subsumption in [`dedup_globals`] run
/// (default on; `LARP_BARRIER_MERGE=0` turns them off for A/B runs,
/// leaving only the exact-duplicate removal and `FULL` collapse).
fn barrier_merge_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| barrier_merge_setting(std::env::var("LARP_BARRIER_MERGE").ok().as_deref()))
}

/// Deduplicates, same-sync merges, and subsumption-prunes `Global` barriers
/// in place within a single call (see [`dedup_globals_with`]), collapses the
/// slice to `[FULL]` when `FULL` is already present.
fn dedup_globals(kept: &mut Vec<Global>) {
    dedup_globals_with(kept, barrier_merge_enabled());
}

/// [`dedup_globals`] with the merge and subsumption pass switched by
/// `merge_enabled` (the `LARP_BARRIER_MERGE` kill-switch). When it is
/// on, entries with identical sync masks first merge by unioning both
/// access slots -- only where neither side is `NO_ACCESS` and the
/// combined pair is still one D3D12 takes in a global barrier
/// ([`Global::global_takes`]) -- and an entry then drops when another
/// entry in the same call covers it on both sync and both access slots
/// ([`sync_covers`], [`access_covers`]). Split entries take no part in
/// either step. When it is off, only the exact-duplicate removal and
/// `FULL` collapse below run.
fn dedup_globals_with(kept: &mut Vec<Global>, merge_enabled: bool) {
    if merge_enabled && kept.len() > 1 {
        if kept.contains(&FULL) {
            // `FULL` covers every non-split entry; split halves keep
            // their pairing beside it.
            kept.retain(|&g| has_split(g));
            kept.insert(0, FULL);
            return;
        }
        // 1. Merge entries with identical sync masks when neither uses
        //    `NO_ACCESS` and the combined access pair still satisfies
        //    `Global::global_takes()`.
        let mut merged = smallvec::SmallVec::<[Global; 8]>::with_capacity(kept.len());
        for &g in kept.iter() {
            if has_split(g) {
                merged.push(g);
                continue;
            }
            let mut combined = false;
            for prev in &mut merged {
                if has_split(*prev) {
                    continue;
                }
                if prev.sync == g.sync
                    && let (Some(a0), Some(a1)) =
                        (merge_access(prev.access[0], g.access[0]), merge_access(prev.access[1], g.access[1]))
                {
                    let candidate = Global { sync: prev.sync, access: [a0, a1] };
                    if candidate.global_takes() {
                        *prev = candidate;
                        combined = true;
                        break;
                    }
                }
            }
            if !combined {
                merged.push(g);
            }
        }
        // 2. Drop entries covered on both sync and both access slots by
        //    another entry in the same call (mutually equivalent entries keep
        //    the earliest). Split entries are neither dropped nor coverers.
        let covers = |a: Global, b: Global| {
            sync_covers(a.sync[0], b.sync[0])
                && sync_covers(a.sync[1], b.sync[1])
                && access_covers(a.access[0], b.access[0])
                && access_covers(a.access[1], b.access[1])
        };
        kept.clear();
        for (i, &g) in merged.iter().enumerate() {
            let covered = !has_split(g)
                && merged.iter().enumerate().any(|(j, &other)| {
                    i != j
                        && !has_split(other)
                        && covers(other, g)
                        && !(i < j && covers(g, other))
                });
            if !covered {
                kept.push(g);
            }
        }
        return;
    }
    if kept.len() <= 1 {
        return;
    }
    if kept.contains(&FULL) {
        // `FULL` covers every non-split entry; split halves keep their
        // pairing beside it even when the merge pass is off.
        kept.retain(|&g| has_split(g));
        kept.insert(0, FULL);
        return;
    }
    let mut write = 0;
    for read in 0..kept.len() {
        let g = kept[read];
        if !kept[..write].contains(&g) {
            kept[write] = g;
            write += 1;
        }
    }
    kept.truncate(write);
}

impl Read {
    /// The kept entries that order execute-indirect after them also order
    /// the clamp's read of the record, a compute shader's (`crate::indirect`)
    /// that stands between them and the fetch: SyncAfter EXECUTE_INDIRECT gets
    /// COMPUTE_SHADING, AccessAfter INDIRECT_ARGUMENT gets SHADER_RESOURCE.
    /// (vkd3d-proton's mapping of the two has both already; D3D12 does not
    /// promise it.)
    fn widen(&mut self) {
        for g in &mut self.kept {
            let before = *g;
            if g.sync[1] & SYNC_EXECUTE_INDIRECT != 0 {
                g.sync[1] |= SYNC_COMPUTE_SHADING;
            }
            if g.access[1] & ACCESS_INDIRECT_ARGUMENT != 0 {
                g.access[1] |= ACCESS_SHADER_RESOURCE;
            }
            self.widened += u32::from(*g != before);
        }
    }

    /// The kept entries whose access pair D3D12 refuses in a global barrier
    /// ([`Global::global_takes`]: the title states them of one buffer)
    /// keep their syncs, which order, and name any access before and
    /// after.
    fn host_access(&mut self) {
        for g in &mut self.kept {
            if !g.global_takes() {
                g.access = [ACCESS_COMMON, ACCESS_COMMON];
                self.any_access += 1;
            }
        }
        #[cfg(feature = "diagnostics")]
        stats::add(stats::ANY_ACCESS, u64::from(self.any_access));
    }

    /// One texture entry of a group, as a barrier on the texture's host
    /// texture (made now if it is not: the module's notes), with what it
    /// says to the list and to the texture's twin.
    fn texture(&mut self, r: &TextureRecord) {
        use windows::core::Interface;
        let resource = r.resource as crate::object::This;
        let Some((copy, twin)) = (!resource.is_null()).then(|| crate::resource::host_side(resource)).flatten() else {
            self.refused += 1;
            return;
        };
        // A texture of the layer's own (an object at a loaded handle,
        // `crate::resource::HostTexture::rest`): its uses move it.
        if copy.rest().is_some() {
            return;
        }
        let depth_unordered = crate::resource::depth_and_unordered(resource);
        let resource = copy.texture.as_raw();
        let at = match self.copies.iter().position(|c| std::sync::Arc::ptr_eq(c, &copy)) {
            Some(at) => at,
            None => {
                self.copies.push(copy);
                self.copies.len() - 1
            }
        };
        if let Some(twin) = twin {
            let [from, to] = r.layout;
            let (emit_global, copy) = twin_barrier_actions(from, to, r.flags);
            if emit_global && scoped_barriers() && pure_twin_wait(r) {
                self.twin_waits.push(twin.clone());
            } else if emit_global {
                // The shaders' unordered access is the twin's, a texture the
                // entry does not name: its sync and access also as a global
                // barrier when entering, leaving, or staying in a twin layout.
                self.take(Global { sync: r.sync, access: r.access });
            }
            if let Some(into_twin) = copy {
                self.twins.push((into_twin, at, twin, r.sub));
            }
        }
        self.push_texture(at, resource, r, depth_unordered);
    }

    fn push_texture(&mut self, at: usize, resource: *mut core::ffi::c_void, r: &TextureRecord, depth_unordered: bool) {
        let [before, after] = [0, 1].map(|i| side(r.layout[i], r.access[i], r.sync[i], depth_unordered));
        #[cfg(feature = "diagnostics")]
        if r.sub[1] != 0 || r.sub[0] != ALL_SUBRESOURCES {
            self.ranged_named.push(r.resource);
        } else {
            self.told.push((r.resource, self.textures.len()));
        }
        self.textures.push(Texture {
            sync: [before.2, after.2],
            access: [before.1, after.1],
            layout: [before.0, after.0],
            resource,
            sub: r.sub,
            flags: r.flags,
        });
        // Preserve the title's write intent even when a depth twin or a
        // graphics-only layout is represented by COMMON on the host.
        self.says.push((at, written_layout(r.layout[1])));
    }

    /// Finalize the reusable buffers before publishing any layout. The list,
    /// folded preludes and immediate recording all consume these same tuples.
    fn prepare_for_list(&mut self, compute: bool) {
        self.widen();
        self.host_access();
        dedup_globals(&mut self.kept);
        if compute {
            for global in &mut self.kept {
                *global = sanitize_compute_global(global);
            }
            for texture in &mut self.textures {
                *texture = sanitize_compute_texture(texture);
            }
        }
    }

    fn statements(&self) -> impl Iterator<Item = (usize, &Texture, bool)> {
        self.textures.iter().zip(&self.says).map(|(texture, &(at, written))| (at, texture, written))
    }

    fn keep(&mut self, g: Global) {
        self.orders_indirect |= g.orders_indirect();
        self.kept.push(g);
    }

    /// One entry of a group: kept, dropped, or made [`FULL`].
    fn take(&mut self, g: Global) {
        if !g.known() {
            #[cfg(feature = "diagnostics")]
            stats::add(stats::UNKNOWN_VALUES, 1);
            self.keep(FULL);
        } else if g.sync[0] == SYNC_NONE {
            self.dropped[0] += 1;
        } else if g.sync[1] == SYNC_NONE {
            self.dropped[1] += 1;
        } else {
            self.keep(g);
        }
    }
}

/// The ops line of a title call `(count, groups)` that [`read`] read into
/// `read`: each entry in the title's order, then what was kept, and what the
/// host was given (`recorded`).
#[cfg(feature = "diagnostics")]
pub(crate) fn describe(count: u32, groups: *const u8, read: &Read, recorded: &str) -> String {
    let mut text = String::from("title barriers:");
    if groups.is_null() || count > MOST_GROUPS {
        text.push_str(&format!(" {count} groups at {groups:?}: not read"));
    } else {
        // SAFETY: as in `read`.
        let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        let mut first = true;
        for group in groups {
            let mut entry = |s: String| {
                text.push_str(if first { " " } else { "; " });
                text.push_str(&s);
                first = false;
            };
            match group.kind {
                _ if group.records.is_null() || group.count == 0 || group.count > MOST_RECORDS => {
                    entry(format!("group of type {} with {} records: not read", group.kind, group.count))
                }
                GROUP_BUFFER => {
                    // SAFETY: as in `read`.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<BufferRecord>(), group.count as usize)
                    };
                    for r in records {
                        let range = if (r.offset, r.size) == (0, u64::MAX) {
                            String::new()
                        } else {
                            format!(" range {:#x}+{:#x}", r.offset, r.size)
                        };
                        entry(format!(
                            "buffer {:#x}{range} {}",
                            r.resource,
                            Global { sync: r.sync, access: r.access }.text()
                        ));
                    }
                }
                GROUP_TEXTURE => {
                    // SAFETY: as in `read`.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<TextureRecord>(), group.count as usize)
                    };
                    for r in records {
                        let s = r.sub;
                        entry(format!(
                            "texture {:#x} sub {}+{} {}+{} plane {}+{} {} layout {}>{} flags {:#x}",
                            r.resource,
                            s[0],
                            s[1],
                            s[2],
                            s[3],
                            s[4],
                            s[5],
                            Global { sync: r.sync, access: r.access }.text(),
                            layout_name(r.layout[0]),
                            layout_name(r.layout[1]),
                            r.flags
                        ));
                    }
                }
                kind => entry(format!("group of unknown type {kind} with {} records", group.count)),
            }
        }
    }
    let widened = if read.widened > 0 {
        format!(" ({} given COMPUTE_SHADING / SHADER_RESOURCE for the clamp's read)", read.widened)
    } else {
        String::new()
    };
    let widened = if read.any_access > 0 {
        format!("{widened} ({} given any access: pairs no global barrier takes)", read.any_access)
    } else {
        widened
    };
    text.push_str(&format!(
        " -> {} global{widened}, {} dropped (SyncBefore NONE {}, SyncAfter NONE {}){}; {recorded}",
        read.kept.len(),
        read.dropped[0] + read.dropped[1],
        read.dropped[0],
        read.dropped[1],
        if read.orders_indirect { ", orders execute-indirect" } else { "" },
    ));
    text
}

/// A wait of the layer's own: what follows it, and why.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// Before a copy on the card (`crate::list` `copy_owned`, the texture
    /// and buffer copies of memory the GPU owns).
    CopyBefore,
    /// Between the two copies through a list buffer of `copy_owned`.
    CopyBetween,
    /// After a copy on the card.
    CopyAfter,
    /// Before the byte dump's copies (`LARP_DUMP_DRAW_BYTES`).
    #[cfg(feature = "diagnostics")]
    Dump,
}

impl Wait {
    /// The global barrier it is: from the accesses that may have written
    /// what follows reads, to the access that follows.
    /// - After the clamp: its compute writes before; the fetch after.
    /// - Before a copy: earlier accesses, including copies and uploads
    ///   recorded outside this helper; the copy after, named by its sync.
    /// - Between the two copies through a list buffer: the first copy's
    ///   read of a range the second writes.
    /// - After a copy: its reads and writes before; anything after.
    /// - Before the dump's copies: anything before; the copies after.
    ///
    /// A global barrier whose access before is any (COMMON) has any after:
    /// D3D12 refuses another (the list does not close; vkd3d-proton takes
    /// it), so such a wait names what follows by its sync.
    fn global(self) -> Global {
        match self {
            Wait::CopyBefore => Global { sync: [SYNC_ALL, SYNC_COPY], access: [ACCESS_COMMON, ACCESS_COMMON] },
            Wait::CopyBetween => Global { sync: [SYNC_COPY, SYNC_COPY], access: [ACCESS_COPY_SOURCE, ACCESS_COPY_DEST] },
            Wait::CopyAfter => Global { sync: [SYNC_COPY, SYNC_ALL], access: [ACCESS_COPY_SOURCE | ACCESS_COPY_DEST, ACCESS_COMMON] },
            #[cfg(feature = "diagnostics")]
            Wait::Dump => Global { sync: [SYNC_ALL, SYNC_COPY], access: [ACCESS_COMMON, ACCESS_COMMON] },
        }
    }

    #[cfg(feature = "diagnostics")]
    fn name(self) -> &'static str {
        match self {
            Wait::CopyBefore => "before a copy on the card",
            Wait::CopyBetween => "between the copies through a list buffer",
            Wait::CopyAfter => "after a copy on the card",
            Wait::Dump => "before the dump's copies of the draw above",
        }
    }

    #[cfg(feature = "diagnostics")]
    fn site(self) -> usize {
        match self {
            Wait::CopyBefore => stats::SITE_COPY_BEFORE,
            Wait::CopyBetween => stats::SITE_COPY_BETWEEN,
            Wait::CopyAfter => stats::SITE_COPY_AFTER,
            Wait::Dump => stats::SITE_DUMP,
        }
    }
}

/// Records the wait after an indirect-argument clamp on `list`'s scratch
/// buffer `dst`, scoped strictly to `dst` instead of a global pipeline barrier
/// so unrelated GPU work is not stalled. Leaves the indirect epoch untouched.
pub(crate) fn clamp_after(list: &HostList, dst: &ID3D12Resource) {
    #[cfg(feature = "diagnostics")]
    {
        let global = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
        };
        list.note_op(|| format!("wait (ours, after a clamp): buffer {}", global.text()));
        recorded(list, stats::SITE_CLAMP_AFTER);
        crate::passes::by(stats::SITE_CLAMP_AFTER);
    }
    list.note_gpu_barrier_work();
    let barrier = Buffer {
        sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
        access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
        resource: dst.as_raw(),
        offset: 0,
        size: u64::MAX,
    };
    record_buffers(list, &[barrier]);
}

pub(crate) fn record_buffers(list: &HostList, barriers: &[Buffer]) {
    if barriers.is_empty() {
        return;
    }
    let group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_BUFFER,
        NumBarriers: barriers.len() as u32,
        Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: barriers.as_ptr().cast() },
    };
    // SAFETY: Buffer matches D3D12_BUFFER_BARRIER. Callers hold the
    // resources and the slice through this call on an open list.
    unsafe { list.list7.Barrier(&[group]) };
}

/// Records buffer and texture barriers in a single `ID3D12GraphicsCommandList7::Barrier` call.
pub(crate) fn record_mixed(list: &HostList, buffers: &[Buffer], textures: &[Texture]) {
    let mut groups = [D3D12_BARRIER_GROUP::default(); 2];
    let mut count = 0;
    if !buffers.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_BUFFER,
            NumBarriers: buffers.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: buffers.as_ptr().cast() },
        };
        count += 1;
    }
    if !textures.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: textures.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: textures.as_ptr().cast() },
        };
        count += 1;
    }
    if count > 0 {
        // SAFETY: native group layouts; callers hold all referenced resources.
        unsafe { list.list7.Barrier(&groups[..count]) };
    }
}

fn card_copy_barriers_before(
    compute: bool,
    src: Option<*mut core::ffi::c_void>,
    dst: *mut core::ffi::c_void,
    dst_was_readable: bool,
) -> ([Buffer; 2], usize) {
    let shader_sync = if compute { SYNC_COMPUTE_SHADING } else { SYNC_ALL_SHADING };
    // Graphics root/table descriptors use DATA_STATIC_WHILE_SET_AT_EXECUTE, which
    // requires SYNC_DRAW on direct lists in addition to shader/compute stages.
    let dst_read_sync = if compute { SYNC_COMPUTE_SHADING } else { SYNC_DRAW | SYNC_ALL_SHADING };
    // Scope source waits strictly to GPU buffer writers (UAV shaders, ClearUAV,
    // prior copies), never SYNC_ALL / ACCESS_COMMON, which drains graphics
    // RTV/DSV/OM/RT stages and flushes all caches on every snapshot copy.
    let writer_sync = shader_sync | SYNC_CLEAR_UAV | SYNC_COPY;
    let writer_access = ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST;
    let mut barriers = [Buffer {
        sync: [0, 0],
        access: [0, 0],
        resource: std::ptr::null_mut(),
        offset: 0,
        size: u64::MAX,
    }; 2];
    let mut count = 0;
    if dst_was_readable {
        barriers[count] = Buffer {
            sync: [dst_read_sync, SYNC_COPY],
            access: [ACCESS_CONSTANT_BUFFER | ACCESS_SHADER_RESOURCE, ACCESS_COPY_DEST],
            resource: dst,
            offset: 0,
            size: u64::MAX,
        };
        count += 1;
    }
    if let Some(src) = src {
        barriers[count] = Buffer {
            sync: [writer_sync, SYNC_COPY],
            access: [writer_access, ACCESS_COPY_SOURCE],
            resource: src,
            offset: 0,
            size: u64::MAX,
        };
        count += 1;
    }
    (barriers, count)
}

fn card_copy_barriers_after(
    compute: bool,
    src: Option<*mut core::ffi::c_void>,
    dst: *mut core::ffi::c_void,
) -> ([Buffer; 2], usize) {
    let shader_sync = if compute { SYNC_COMPUTE_SHADING } else { SYNC_ALL_SHADING };
    let dst_read_sync = if compute { SYNC_COMPUTE_SHADING } else { SYNC_DRAW | SYNC_ALL_SHADING };
    // CopyBufferRegion only reads `src`; only subsequent GPU buffer writes need
    // WAR ordering after `SYNC_COPY`, never a full-GPU SYNC_ALL / ACCESS_COMMON stall.
    let writer_sync = shader_sync | SYNC_CLEAR_UAV | SYNC_COPY;
    let writer_access = ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST;
    let mut barriers = [Buffer {
        sync: [SYNC_COPY, dst_read_sync],
        access: [ACCESS_COPY_DEST, ACCESS_CONSTANT_BUFFER | ACCESS_SHADER_RESOURCE],
        resource: dst,
        offset: 0,
        size: u64::MAX,
    }; 2];
    let mut count = 1;
    if let Some(src) = src {
        barriers[count] = Buffer {
            sync: [SYNC_COPY, writer_sync],
            access: [ACCESS_COPY_SOURCE, writer_access],
            resource: src,
            offset: 0,
            size: u64::MAX,
        };
        count += 1;
    }
    (barriers, count)
}

/// Scoped enhanced buffer barriers before copying a GPU shadow into the list's
/// private `card_constants` slab (`HostList::card_constants_at` /
/// `HostList::card_srv_padded`).
///
/// Legacy `D3D12_RESOURCE_BARRIER_TYPE_UAV` only synchronizes UAV <-> UAV and
/// does not establish `SYNC_COPY` / `ACCESS_COPY_SOURCE` visibility after a
/// compute UAV write or enhanced `ALL_SHADING` barrier. Leaving
/// `indirect_epoch` and `synced_twin` untouched preserves cached snapshots and
/// depth-twin sync proofs across private slab copies.
pub(crate) fn card_copy_before(
    list: &HostList,
    src: Option<&ID3D12Resource>,
    dst: &ID3D12Resource,
    dst_was_readable: bool,
) {
    let (barriers, count) = card_copy_barriers_before(
        list.compute,
        src.map(Interface::as_raw),
        dst.as_raw(),
        dst_was_readable,
    );
    if count > 0 {
        record_buffers(list, &barriers[..count]);
    }
}

/// Scoped enhanced buffer barriers after copying into the list's private
/// `card_constants` slab: makes the slab readable as a CBV/SRV and releases
/// the shadow source from `SYNC_COPY` before subsequent GPU writes.
pub(crate) fn card_copy_after(
    list: &HostList,
    src: Option<&ID3D12Resource>,
    dst: &ID3D12Resource,
) {
    let (barriers, count) = card_copy_barriers_after(
        list.compute,
        src.map(Interface::as_raw),
        dst.as_raw(),
    );
    record_buffers(list, &barriers[..count]);
}

/// Only the copy side is known. Keep ALL/COMMON on the other side so
/// earlier uploads and clears, and later indirect reads, stay ordered on
/// both queue types. A self copy still uses the original three global waits.
fn copy_scope(
    phase: Wait,
    src: *mut core::ffi::c_void,
    dst: Option<*mut core::ffi::c_void>,
) -> Option<([Buffer; 2], usize)> {
    if dst == Some(src) || !matches!(phase, Wait::CopyBefore | Wait::CopyAfter) {
        return None;
    }
    let barrier = |resource, access| {
        let mut b = Buffer {
            sync: [SYNC_ALL, SYNC_COPY], access: [ACCESS_COMMON, access],
            resource, offset: 0, size: u64::MAX,
        };
        if phase == Wait::CopyAfter {
            b.sync.reverse();
            b.access.reverse();
        }
        b
    };
    let read = barrier(src, ACCESS_COPY_SOURCE);
    Some(match dst {
        Some(dst) => ([read, barrier(dst, ACCESS_COPY_DEST)], 2),
        None => ([read, read], 1),
    })
}

pub(crate) fn wait_for_copy(list: &HostList, phase: Wait, src: &ID3D12Resource, dst: Option<&ID3D12Resource>) {
    if scoped_barriers()
        && let Some((barriers, count)) = copy_scope(phase, src.as_raw(), dst.map(Interface::as_raw))
    {
        #[cfg(feature = "diagnostics")]
        {
            list.note_op(|| format!("wait (ours, {}): {count} scoped buffer barriers", phase.name()));
            recorded(list, phase.site());
            crate::passes::by(phase.site());
        }
        list.note_gpu_barrier_work();
        list.bump_indirect_epoch();
        record_buffers(list, &barriers[..count]);
    } else {
        wait(list, phase);
    }
}

/// Records the wait `wait` of the layer's own into `list`: its global
/// barrier ([`Wait::global`]).
pub(crate) fn wait(list: &HostList, wait: Wait) {
    #[cfg(feature = "diagnostics")]
    {
        let line = || format!("wait (ours, {}): global {}", wait.name(), wait.global().text());
        if wait == Wait::Dump {
            // (Not the dump's draw's number for what follows.)
            crate::capture::keep_last_op(|| list.note_op(line));
        } else {
            list.note_op(line);
        }
        recorded(list, wait.site());
    }
    #[cfg(feature = "diagnostics")]
    crate::passes::by(wait.site());
    list.note_gpu_barrier_work();
    list.bump_indirect_epoch();
    let global = wait.global();
    let global = if list.compute { sanitize_compute_global(&global) } else { global };
    record(&list.list7, &[global], &[]);
}

/// Sanitizes an enhanced-barrier `D3D12_BARRIER_SYNC` mask for a
/// `D3D12_COMMAND_LIST_TYPE_COMPUTE` command list (`LARP_ASYNC_COMPUTE=1`).
fn compute_sync(sync: u32) -> u32 {
    // ALL, COMPUTE_SHADING, RAYTRACING, COPY, EXECUTE_INDIRECT, ALL_SHADING,
    // NON_PIXEL_SHADING, EMIT_POSTBUILD_INFO, CLEAR_UAV, BUILD/COPY RTAS, SPLIT.
    const VALID: u32 = SYNC_ALL | SYNC_COMPUTE_SHADING | 0x100 | SYNC_COPY | SYNC_EXECUTE_INDIRECT
        | SYNC_ALL_SHADING | 0x2000 | 0x4000 | 0x8000 | 0x80_0000 | 0x100_0000 | SYNC_SPLIT;
    if sync == SYNC_NONE || sync == SYNC_ALL {
        return sync;
    }
    let kept = sync & VALID;
    if kept & SYNC_ALL != 0 {
        return SYNC_ALL;
    }
    if sync & !VALID != 0 {
        kept | SYNC_COMPUTE_SHADING
    } else {
        kept
    }
}

/// Sanitizes one `(sync, access)` side of a global barrier for a
/// `D3D12_COMMAND_LIST_TYPE_COMPUTE` command list (`LARP_ASYNC_COMPUTE=1`).
fn compute_global_side(sync: u32, access: u32) -> (u32, u32) {
    let sync = compute_sync(sync);
    if sync == SYNC_NONE || access == ACCESS_NO_ACCESS {
        return (sync, ACCESS_NO_ACCESS);
    }
    // Valid on COMPUTE global barriers: COMMON(0), CONSTANT_BUFFER(0x2), UAV(0x10),
    // SRV(0x80), INDIRECT_ARGUMENT(0x200), COPY_DEST(0x400), COPY_SOURCE(0x800),
    // RTAS_READ(0x4000), RTAS_WRITE(0x8000).
    const VALID: u32 = 0x2 | 0x10 | 0x80 | 0x200 | 0x400 | 0x800 | 0x4000 | 0x8000;
    if access == ACCESS_COMMON {
        return (sync, ACCESS_COMMON);
    }
    let kept = access & VALID;
    if kept == 0 {
        // Purely graphics-stage access (e.g. RENDER_TARGET / DEPTH_STENCIL): do not
        // accidentally turn it into ACCESS_COMMON on a compute queue (#206).
        (SYNC_NONE, ACCESS_NO_ACCESS)
    } else {
        (sync, kept)
    }
}

/// Sanitizes an enhanced-barrier `D3D12_BARRIER_LAYOUT` value for a
/// `D3D12_COMMAND_LIST_TYPE_COMPUTE` command list.
fn compute_layout(layout: u32) -> u32 {
    match layout {
        LAYOUT_UNDEFINED
        | LAYOUT_COMMON
        | LAYOUT_GENERIC_READ
        | LAYOUT_UNORDERED_ACCESS
        | LAYOUT_SHADER_RESOURCE
        | LAYOUT_COPY_SOURCE
        | LAYOUT_COPY_DEST
        | 24..=29 => layout,
        // DIRECT_QUEUE_* -> COMPUTE_QUEUE_* in the same order. 16 and 17
        // are video encode layouts, outside both ranges.
        18..=23 => layout + 6,
        // Graphics-only layouts (RENDER_TARGET, DEPTH_STENCIL_*, RESOLVE_*, etc.)
        _ => LAYOUT_COMMON,
    }
}

/// Sanitizes one `(sync, access, layout)` side of a texture barrier for a
/// `D3D12_COMMAND_LIST_TYPE_COMPUTE` command list so every `(sync, access, layout)`
/// combination satisfies D3D12 Enhanced Barrier validation rules (#206).
fn compute_texture_side(sync: u32, access: u32, layout: u32) -> (u32, u32, u32) {
    let layout = compute_layout(layout);
    if layout == LAYOUT_UNDEFINED {
        return (SYNC_NONE, ACCESS_NO_ACCESS, LAYOUT_UNDEFINED);
    }
    let sync = compute_sync(sync);
    if sync == SYNC_NONE || access == ACCESS_NO_ACCESS {
        return (sync, ACCESS_NO_ACCESS, layout);
    }
    let layout_mask = texture_access_mask(layout);
    let is_common_layout = matches!(layout, LAYOUT_COMMON | 24);
    let kept = if access == ACCESS_COMMON && !is_common_layout { layout_mask } else { access & layout_mask };
    if kept == 0 && !is_common_layout {
        // Never emit ACCESS_COMMON (0) with a non-COMMON layout on COMPUTE (#206).
        return (SYNC_NONE, ACCESS_NO_ACCESS, layout);
    }
    // Expanding COMMON can introduce accesses outside the original scope,
    // e.g. COPY_SOURCE alongside an SRV in GENERIC_READ.
    let mut sync = sync;
    if !matches!(sync, SYNC_ALL | SYNC_SPLIT) {
        if kept & (ACCESS_COPY_SOURCE | ACCESS_COPY_DEST) != 0 {
            sync |= SYNC_COPY;
        }
        const SHADING: u32 = SYNC_COMPUTE_SHADING | SYNC_ALL_SHADING | 0x100; // includes RAYTRACING
        if (kept & ACCESS_SHADER_RESOURCE != 0 && sync & (SHADING | 0x80_0000) == 0)
            || (kept & ACCESS_UNORDERED_ACCESS != 0 && sync & (SHADING | 0x4000 | 0x8000) == 0)
        {
            sync |= SYNC_COMPUTE_SHADING;
        }
    }
    (sync, kept, layout)
}

fn sanitize_compute_global(b: &Global) -> Global {
    let (sb, ab) = compute_global_side(b.sync[0], b.access[0]);
    let (sa, aa) = compute_global_side(b.sync[1], b.access[1]);
    Global { sync: [sb, sa], access: [ab, aa] }
}

fn sanitize_compute_texture(b: &Texture) -> Texture {
    let (sb, ab, lb) = compute_texture_side(b.sync[0], b.access[0], b.layout[0]);
    let (sa, aa, la) = compute_texture_side(b.sync[1], b.access[1], b.layout[1]);
    Texture { sync: [sb, sa], access: [ab, aa], layout: [lb, la], ..*b }
}

// Adapted from Whiskey v0.1.1. Join consecutive rectangles along just
// one axis. Flat indices (including WHOLE) need the resource shape and
// must never be interpreted as mip ranges.
fn adjacent_transition(a: &Texture, b: &Texture) -> Option<Texture> {
    if a.resource != b.resource || a.sync != b.sync || a.layout != b.layout || a.access != b.access
        || a.ordering_boundary() || b.flags != 0
        || a.sub[4..] != b.sub[4..] || a.sub[5] == 0
    {
        return None;
    }
    let mut joined = *a;
    let mut extended = false;
    for i in [0, 2] {
        let (x, n, y, m) = (a.sub[i], a.sub[i + 1], b.sub[i], b.sub[i + 1]);
        if n == 0 || m == 0 {
            return None;
        }
        if (x, n) == (y, m) {
            continue;
        }
        if extended || x.checked_add(n)? != y {
            return None;
        }
        y.checked_add(m)?;
        joined.sub[i + 1] = n.checked_add(m)?;
        extended = true;
    }
    extended.then_some(joined)
}

fn transition_runs(textures: &[Texture], enabled: bool) -> std::borrow::Cow<'_, [Texture]> {
    use std::borrow::Cow;
    if !enabled {
        return Cow::Borrowed(textures);
    }
    let Some(start) = textures.windows(2).position(|w| adjacent_transition(&w[0], &w[1]).is_some()) else {
        return Cow::Borrowed(textures);
    };
    let mut runs = Vec::with_capacity(textures.len());
    runs.extend_from_slice(&textures[..=start]);
    for &texture in &textures[start + 1..] {
        let mut next = texture;
        // Two complete mip runs can themselves form one slice run.
        while let Some(joined) = runs.last().and_then(|tail| adjacent_transition(tail, &next)) {
            runs.pop();
            next = joined;
        }
        runs.push(next);
    }
    Cow::Owned(runs)
}

/// Only compact the ranges of identical finalized tuples. The original
/// per-entry layouts and write intent have already been published by Read.
fn record(list7: &ID3D12GraphicsCommandList7, globals: &[Global], textures: &[Texture]) {
    record_ordered(globals, textures, 0, |groups| {
        // SAFETY: an open list, and the caller holds all texture resources.
        unsafe { list7.Barrier(groups) };
    });
}

/// D3D12 Enhanced Barriers, "Barrier Ordering": group indices are part of
/// queue order. Keep a texture prefix *before* a subsequent global, even
/// when both calls can share one Barrier. Compact each texture run alone.
fn record_ordered(globals: &[Global], textures: &[Texture], prefix: usize, emit: impl FnOnce(&[D3D12_BARRIER_GROUP])) {
    static RUNS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let enabled = textures.len() > 1 && *RUNS.get_or_init(|| crate::enabled_by_default("LARP_TRANSITION_RUNS"));
    let (before, after) = textures.split_at(prefix);
    let before = transition_runs(before, enabled);
    let after = transition_runs(after, enabled);
    let texture_group = |run: &[Texture]| D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: run.len() as u32,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: run.as_ptr().cast() },
    };
    let mut groups = [D3D12_BARRIER_GROUP::default(); 3];
    let mut count = 0;
    if !before.is_empty() {
        groups[count] = texture_group(&before);
        count += 1;
    }
    if !globals.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: globals.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: globals.as_ptr().cast() },
        };
        count += 1;
    }
    if !after.is_empty() {
        groups[count] = texture_group(&after);
        count += 1;
    }
    // Global and Texture have the native layouts. Both runs live through emit.
    emit(&groups[..count]);
}

/// Finalized barriers from one or more consecutive title calls.
#[derive(Clone, Default)]
pub(crate) struct Batch {
    globals: Vec<Global>,
    textures: Vec<Texture>,
    /// Number of textures queued before the single contiguous global group.
    prefix: usize,
}

// SAFETY: texture pointers reference free-threaded D3D12 resources. The
// originating host list's layout entries hold them until the batch runs.
unsafe impl Send for Batch {}

pub(crate) fn coalesce_list_barriers() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::enabled_by_default("LARP_COALESCE_LIST_BARRIERS"))
}

fn subresources_overlap(a: [u32; 6], b: [u32; 6]) -> bool {
    if a[1] == 0 || b[1] == 0 {
        // Never guess the flattened index of a mip/slice/plane rectangle.
        return a[1] != b[1] || a[0] == ALL_SUBRESOURCES || b[0] == ALL_SUBRESOURCES || a[0] == b[0];
    }
    // A malformed range offers no proof of disjointness.
    let valid = |r: [u32; 6]| [0, 2, 4].into_iter().all(|i| r[i + 1] != 0 && r[i].checked_add(r[i + 1]).is_some());
    !valid(a) || !valid(b) || [0, 2, 4].into_iter().all(|i| a[i] < b[i] + b[i + 1] && b[i] < a[i] + a[i + 1])
}

fn ordering_boundary(globals: &[Global], textures: &[Texture]) -> bool {
    globals.iter().any(|&g| g == FULL || has_split(g) || g.access.contains(&ACCESS_NO_ACCESS))
        || textures.iter().any(Texture::ordering_boundary)
}

fn mixed_barriers_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::enabled_by_default("LARP_COALESCE_MIXED_BARRIERS"))
}

/// A global names no resource. Unless it is buffer-only, keep a separate
/// call for any possible read/write or write/write handoff when coalescing
/// a texture prefix ahead of a global barrier. COMMON can include writes,
/// and unrecognized masks do not prove independence. No sync or access mask
/// is rewritten by this test.
fn mixed_hazard(textures: &[Texture], globals: &[Global]) -> bool {
    const BUFFER_ONLY: u32 = 0x1 | ACCESS_CONSTANT_BUFFER | 0x4 | ACCESS_INDIRECT_ARGUMENT;
    const READS: u32 = BUFFER_ONLY | ACCESS_DEPTH_STENCIL_READ | ACCESS_SHADER_RESOURCE
        | ACCESS_COPY_SOURCE | ACCESS_RESOLVE_SOURCE | 0x10000;
    let read = |access: u32| access != ACCESS_COMMON && access & !READS == 0;
    globals.iter().any(|g| {
        if g.access.iter().all(|&a| a != ACCESS_COMMON && a & !BUFFER_ONLY == 0) {
            return false;
        }
        !read(g.access[0]) || textures.iter().any(|t| !read(t.access[1]))
    })
}

impl Batch {
    pub(crate) fn new(globals: &[Global], textures: &[Texture]) -> Self {
        Self { globals: globals.to_vec(), textures: textures.to_vec(), prefix: 0 }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.globals.is_empty() && self.textures.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.globals.clear();
        self.textures.clear();
        self.prefix = 0;
        // Do not retain an exceptional run spanning many groups on
        // every pooled command list. Keep up to one full group per kind.
        if self.globals.capacity() > MOST_RECORDS as usize {
            self.globals = Vec::new();
        }
        if self.textures.capacity() > MOST_RECORDS as usize {
            self.textures = Vec::new();
        }
    }

    /// A failed merge leaves both sides intact. The caller must record and
    /// clear this batch before accepting the new one.
    pub(crate) fn try_merge(&mut self, globals: &[Global], textures: &[Texture]) -> bool {
        self.try_merge_with(globals, textures, mixed_barriers_enabled())
    }

    fn try_merge_with(&mut self, globals: &[Global], textures: &[Texture], mixed: bool) -> bool {
        if globals.is_empty() && textures.is_empty() {
            return true;
        }
        if !self.is_empty() {
            if self.full() && globals == [FULL] && textures.is_empty() {
                return true;
            }
            if ordering_boundary(&self.globals, &self.textures)
                || ordering_boundary(globals, textures)
                || textures.iter().any(|b| {
                    self.textures.iter().any(|a| a.resource == b.resource && subresources_overlap(a.sub, b.sub))
                })
            {
                return false;
            }
            if !self.textures.is_empty() && !globals.is_empty() {
                // G,T,G needs two distinct global groups. Never deduplicate
                // globals across intervening transitions.
                if !mixed || (!self.globals.is_empty() && self.prefix != self.textures.len())
                    || mixed_hazard(&self.textures, globals)
                {
                    return false;
                }
                self.prefix = self.textures.len();
            }
        }
        if !globals.is_empty() {
            let had_globals = !self.globals.is_empty();
            self.globals.extend_from_slice(globals);
            if had_globals {
                dedup_globals(&mut self.globals);
            }
        }
        self.textures.extend_from_slice(textures);
        true
    }

    pub(crate) fn full(&self) -> bool {
        self.textures.is_empty() && self.globals == [FULL]
    }

    pub(crate) fn record(&self, list: &ID3D12GraphicsCommandList7) {
        if !self.is_empty() {
            record_ordered(&self.globals, &self.textures, self.prefix, |groups| {
                // SAFETY: open list, textures held by the originating host list.
                unsafe { list.Barrier(groups) };
            });
        }
    }
}

/// Folded preludes share exactly the same conflict rules as live lists.
/// Reuse a single scratch batch and never buffer across a prelude command.
fn coalesce_batches(batches: &[Batch], enabled: bool, mut emit: impl FnMut(&Batch)) {
    if !enabled || batches.len() < 2 {
        for batch in batches.iter().filter(|b| !b.is_empty()) {
            emit(batch);
        }
        return;
    }
    let mut pending = Batch::default();
    for batch in batches.iter().filter(|b| !b.is_empty()) {
        // An already coalesced input cannot be flattened back into G,T.
        if batch.prefix != 0 {
            if !pending.is_empty() {
                emit(&pending);
                pending.clear();
            }
            emit(batch);
        } else if !pending.try_merge(&batch.globals, &batch.textures) {
            emit(&pending);
            pending.clear();
            pending.try_merge(&batch.globals, &batch.textures);
        }
    }
    if !pending.is_empty() {
        emit(&pending);
    }
}

pub(crate) fn record_batches(list: &ID3D12GraphicsCommandList7, batches: &[Batch]) {
    coalesce_batches(batches, coalesce_list_barriers(), |batch| batch.record(list));
}

/// A title call `(count, groups)` on `list`: read, and recorded as one
/// `Barrier` call of its buffer entries as global barriers (those
/// ordering execute-indirect widened for the clamp's read,
/// [`Read::widen`]) and its texture entries as texture barriers (nothing
/// when no entry is left), with the copies of depth textures' twins ahead
/// of and behind it ([`Read::twins`]). The list is told what the entries
/// say of each texture (`HostList::stated`). Whether an entry orders
/// execute-indirect after it.
pub(crate) fn title_groups(list: &HostList, count: u32, groups: *const u8) -> bool {
    thread_local! {
        static READ: std::cell::RefCell<Read> = Default::default();
    }
    READ.with_borrow_mut(|read| {
        self::read(count, groups, read);
        read.prepare_for_list(list.compute);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            let recorded = if read.kept.is_empty() && read.textures.is_empty() {
                "nothing recorded".to_owned()
            } else {
                format!(
                    "one Barrier call of {} global and {} texture barriers ({} twins given their depth textures, {} depth textures their twins)",
                    read.kept.len(),
                    read.textures.len(),
                    read.twins.iter().filter(|t| t.0).count(),
                    read.twins.iter().filter(|t| !t.0).count(),
                )
            };
            describe(count, groups, read, &recorded)
        });
        #[cfg(feature = "diagnostics")]
        stated(list, read);
        let mut invalidates_twin = false;
        for (at, texture, says) in read.statements() {
            list.stated(&read.copies[at], texture.sub, texture.layout[1], says);
            invalidates_twin |= texture.discards_contents();
        }
        if invalidates_twin {
            list.invalidate_twin_contents();
        }
        if !read.twins.is_empty() {
            list.flush_pending_barriers();
        }
        for (_, at, twin, sub) in read.twins.iter().filter(|t| !t.0) {
            list.twin_out(&read.copies[*at], twin, *sub);
        }
        if !read.twin_waits.is_empty() {
            // The legacy wait is native work. Flush earlier title batches
            // first and prevent folding this list into a texture-only prelude.
            list.note_gpu_barrier_work();
            for twin in &read.twin_waits {
                list.holds_twin(twin);
            }
            crate::host::order_uav_inputs(&list.list, read.twin_waits.iter().flat_map(|twin| {
                std::iter::once(&twin.colour.texture).chain(twin.plane.iter().map(|plane| &plane.texture))
            }));
        }
        if !(read.kept.is_empty() && read.textures.is_empty()) {
            #[cfg(feature = "diagnostics")]
            crate::passes::by(stats::SITE_TITLE);
            if read.twins.is_empty() {
                list.note_barriers(&read.kept, &read.textures);
            } else {
                list.note_gpu_barrier_work();
            }
            list.bump_indirect_epoch();
            if read.twins.is_empty() && coalesce_list_barriers() {
                list.queue_barriers(&read.kept, &read.textures);
            } else {
                record(&list.list7, &read.kept, &read.textures);
            }
            #[cfg(feature = "diagnostics")]
            recorded(list, stats::SITE_TITLE);
        }
        if invalidates_twin {
            list.invalidate_twin_contents();
        }
        for (_, at, twin, sub) in read.twins.iter().filter(|t| t.0) {
            list.twin_in(&read.copies[*at], twin, *sub);
        }
        // (The list holds the textures from here: `HostList::stated`.)
        read.textures.clear();
        read.copies.clear();
        read.twins.clear();
        read.twin_waits.clear();
        read.orders_indirect
    })
}

/// A legacy transition of the title's (`ResourceBarrier`) of title texture
/// `resource` from state `before` to `after`, of one subresource or all
/// (`u32::MAX`): the texture barrier between the layouts the specification
/// gives the two states, with every access either holds, recorded as a
/// title entry is ([`title_groups`]). A title texture is driven by
/// enhanced barriers alone.
pub(crate) fn title_transition(list: &HostList, resource: usize, subresource: u32, before: u32, after: u32) {
    let record = TextureRecord {
        sync: [SYNC_ALL, SYNC_ALL],
        access: [ACCESS_COMMON, ACCESS_COMMON],
        layout: [state_layout(before), state_layout(after)],
        resource,
        sub: [subresource, 0, 0, 0, 0, 0],
        flags: 0,
        _pad: 0,
    };
    let group = Group { kind: GROUP_TEXTURE, count: 1, records: std::ptr::from_ref(&record).cast() };
    title_groups(list, 1, std::ptr::from_ref(&group).cast());
}

/// The title's wait for earlier work (pipeline sync 0x420) on `list`: a
/// global barrier ALL / COMMON to ALL / COMMON.
pub(crate) fn sync_wait(list: &HostList) {
    #[cfg(feature = "diagnostics")]
    crate::passes::by(stats::SITE_SYNC);
    list.note_barriers(&[FULL], &[]);
    list.bump_indirect_epoch();
    if coalesce_list_barriers() {
        list.queue_barriers(&[FULL], &[]);
    } else {
        record(&list.list7, &[FULL], &[]);
    }
    #[cfg(feature = "diagnostics")]
    recorded(list, stats::SITE_SYNC);
}

/// The title's wait for earlier work as [`sync_wait`] records it.
pub(crate) fn sync_on(list: &ID3D12GraphicsCommandList7) {
    record(list, &[FULL], &[]);
}

/// What `crate::barriers` keeps of a host list's draws and barrier calls
/// (`crate::host::HostList::barrier_marks`), for the list numbered `id`
/// ([`HostList::id`]): taken anew when the number is not the list's now.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
pub(crate) struct Marks {
    id: u64,
    /// A key of the target set of the list's last draw, and the barrier
    /// calls recorded since ([`drawn`]).
    targets: u64,
    since_draw: u32,
    /// Barrier calls of any kind recorded into the list ([`recorded`],
    /// [`other_barrier`]).
    calls: u64,
    /// The title's barrier calls ordering execute-indirect after them, and
    /// its syncs 0x420 ([`title_ordered_indirect`]).
    ordering: u64,
    /// The layout the title's barriers in this list last stated of each
    /// texture they named ([`stated`]): of the whole texture, or none where
    /// its last entry named a range of subresources.
    stated: std::collections::HashMap<usize, Option<u32>>,
    /// The uses in this list of textures no barrier of the list had named,
    /// each its texture, the host state the use needs and the use's place
    /// in the code: counted when the list is submitted ([`submitted`]).
    pending: Vec<(usize, u32, (&'static str, u32))>,
}

#[cfg(feature = "diagnostics")]
fn marks(list: &HostList) -> std::sync::MutexGuard<'_, Marks> {
    let mut marks = list.barrier_marks();
    let id = list.id();
    if marks.id != id {
        *marks = Marks { id, ..Default::default() };
    }
    marks
}

/// Diagnostics: the layouts a title call states of its textures are kept
/// for the list ([`Marks::stated`]), for [`used`] and
/// [`submitted`]. (A texture a call names both whole and by a range counts
/// as named by the range: the call's order between the two is not kept.)
#[cfg(feature = "diagnostics")]
fn stated(list: &HostList, read: &Read) {
    if read.told.is_empty() && read.ranged_named.is_empty() {
        return;
    }
    let mut marks = marks(list);
    for &(resource, index) in &read.told {
        marks.stated.insert(resource, Some(read.textures[index].layout[1]));
    }
    for &resource in &read.ranged_named {
        marks.stated.insert(resource, None);
    }
}

/// The host states a texture in layout `layout` (a `D3D12_BARRIER_LAYOUT`)
/// may be used in, by the enhanced barriers specification's table of the
/// accesses each layout is compatible with: shader reads 0x40 | 0x80, depth
/// read 0x20 and write 0x10, render target 0x4, unordered access 0x8, copy
/// destination 0x400 and source 0x800, resolve destination 0x1000 and
/// source 0x2000; as the host has the title's layout ([`side`]). A layout
/// not in the table holds none.
#[cfg(feature = "diagnostics")]
fn layout_holds(layout: u32) -> u32 {
    const SHADER: u32 = 0x40 | 0x80;
    match layout {
        // COMMON; GENERIC_READ.
        0 => SHADER | 0x400 | 0x800,
        1 => SHADER | 0x800,
        // RENDER_TARGET, UNORDERED_ACCESS, DEPTH_STENCIL_WRITE and _READ,
        // SHADER_RESOURCE, COPY_SOURCE, COPY_DEST, RESOLVE_SOURCE and _DEST.
        2 => 0x4,
        3 => 0x8,
        4 => 0x10 | 0x20,
        5 => 0x20,
        // (GENERIC_READ on the host, [`side`].)
        6 => SHADER | 0x800,
        7 => 0x800,
        8 => 0x400,
        9 => 0x2000,
        10 => 0x1000,
        // The back buffer handed to the display: the common layout on the
        // host ([`side`]).
        31 => SHADER | 0x400 | 0x800,
        // Queue-specific layouts. Only direct generic read also holds
        // depth reads and resolve source.
        18 | 24 => SHADER | 0x400 | 0x800 | 0x8,
        19 => SHADER | 0x800 | 0x20 | 0x2000,
        25 => SHADER | 0x800,
        20 | 26 => 0x8,
        21 | 27 => SHADER,
        22 | 28 => 0x800,
        23 | 29 => 0x400,
        _ => 0,
    }
}

/// Diagnostics: a command of the title's in `list` uses title texture
/// `resource` in a way that needs host state `wanted` (the legacy state of
/// the use: a target, a depth target read or written, a shader's read or
/// unordered access, a copy's or resolve's side), at `at` in the code.
/// Counted by what the title's own barriers said of the texture
/// ([`stats::Moved`]): the layer records no layout change for the use, so
/// the layout the title states must hold it. With a barrier of the texture
/// in the list already, by that; else when the list is submitted
/// ([`submitted`]), by the barriers of the lists submitted before it: the
/// title states a list's first use of a texture in a list of its own,
/// recorded when the lists are submitted and submitted ahead of them
/// (`gctx_barrier_record_transition`'s first uses).
#[cfg(feature = "diagnostics")]
pub(crate) fn used(list: &HostList, resource: usize, wanted: u32, at: &'static std::panic::Location<'static>) {
    use stats::Moved;
    let site = (at.file(), at.line());
    let said = {
        let mut marks = marks(list);
        let Some(&said) = marks.stated.get(&resource) else {
            marks.pending.push((resource, wanted, site));
            return;
        };
        said
    };
    count_move(said, wanted, site, [Moved::Stated, Moved::Other, Moved::Ranged]);
}

/// Diagnostics: `list` is submitted, in the title's order. Its uses of
/// textures no barrier of its own had named ([`used`]) are counted
/// by what the lists submitted before it said, and what its own barriers
/// say is kept for the lists after it ([`stats::NAMED`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn submitted(list: &HostList) {
    use stats::Moved;
    let (pending, stated) = {
        let mut marks = marks(list);
        let stated: Vec<(usize, Option<u32>)> = marks.stated.iter().map(|(&r, &s)| (r, s)).collect();
        (std::mem::take(&mut marks.pending), stated)
    };
    if pending.is_empty() && stated.is_empty() {
        return;
    }
    let said: Vec<Option<Option<u32>>> = {
        let mut named = stats::NAMED.lock().unwrap_or_else(|e| e.into_inner());
        let named = named.get_or_insert_with(Default::default);
        let said = pending.iter().map(|p| named.get(&p.0).copied()).collect();
        named.extend(stated);
        said
    };
    for (&(_, wanted, site), said) in pending.iter().zip(said) {
        match said {
            Some(said) => count_move(said, wanted, site, [Moved::EarlierStated, Moved::EarlierOther, Moved::EarlierRanged]),
            None => count_move(None, wanted, site, [Moved::Never; 3]),
        }
    }
}

/// One use counted ([`stats::MOVED`]): `said`, the layout
/// the title's last barrier left the whole texture in (none: it named a
/// range), holds host state `wanted`, does not, or is none, as `classes`.
#[cfg(feature = "diagnostics")]
fn count_move(said: Option<u32>, wanted: u32, site: (&'static str, u32), classes: [stats::Moved; 3]) {
    // (The common state, no bit: held by the common layouts alone.)
    let holds = |layout: u32| {
        if wanted == 0 { matches!(layout, 0 | 18 | 24) } else { layout_holds(layout) & wanted == wanted }
    };
    let class = match said {
        Some(layout) if holds(layout) => classes[0],
        Some(layout) => {
            let mut other = stats::MOVED_OTHER.lock().unwrap_or_else(|e| e.into_inner());
            *other.get_or_insert_with(Default::default).entry((layout, wanted)).or_insert(0) += 1;
            classes[1]
        }
        None => classes[2],
    };
    let mut moved = stats::MOVED.lock().unwrap_or_else(|e| e.into_inner());
    moved.get_or_insert_with(Default::default).entry(site).or_insert([0; 7])[class as usize] += 1;
}

/// A host barrier call of site `site` was recorded into `list`.
#[cfg(feature = "diagnostics")]
pub(crate) fn recorded(list: &HostList, site: usize) {
    stats::add(site, 1);
    let mut marks = marks(list);
    marks.since_draw += 1;
    marks.calls += 1;
}

/// A barrier call of no site above was recorded into `list` (the title's
/// legacy barriers): for [`epochs`] only.
#[cfg(feature = "diagnostics")]
pub(crate) fn other_barrier(list: &HostList) {
    marks(list).calls += 1;
}

/// A title barrier call with an entry ordering execute-indirect after it,
/// or a sync 0x420, was recorded into `list`: for [`epochs`].
#[cfg(feature = "diagnostics")]
pub(crate) fn title_ordered_indirect(list: &HostList) {
    marks(list).ordering += 1;
}

/// The barrier calls of any kind recorded into `list` so far, and the
/// title's calls ordering execute-indirect ([`Marks`]): what
/// `crate::draw::State`'s count of unordered views compares.
#[cfg(feature = "diagnostics")]
pub(crate) fn epochs(list: &HostList) -> (u64, u64) {
    let marks = marks(list);
    (marks.calls, marks.ordering)
}

/// A draw into the target set `targets` (a key of its handles) is
/// recorded into `list`: the barrier calls recorded since the list's last
/// draw into the same set are counted (each may end a render pass that
/// the draws could have shared).
#[cfg(feature = "diagnostics")]
pub(crate) fn drawn(list: &HostList, targets: u64) {
    let mut marks = marks(list);
    if marks.targets == targets {
        stats::add(stats::BETWEEN_DRAWS, u64::from(marks.since_draw));
    }
    marks.targets = targets;
    marks.since_draw = 0;
}

/// What orders the record of an indirect execution of the title's own
/// record on the host (counted).
#[cfg(feature = "diagnostics")]
pub(crate) enum Execution {
    /// Unclamped, the record in an unordered access range bound earlier in
    /// its host list; whether a title barrier ordering execute-indirect
    /// stands after the last such bind.
    Bound(bool),
    /// Unclamped, the record bound as a UAV nowhere earlier in its host
    /// list (written in another list, or not by a shader).
    Elsewhere,
    /// Clamped (the clamp reads the record in a shader).
    Clamped,
}

/// An indirect execution of the title's record, `first` of its host list.
#[cfg(feature = "diagnostics")]
pub(crate) fn execution(e: Execution, first: bool) {
    stats::add(
        match e {
            Execution::Bound(true) => stats::INDIRECT_BOUND_ORDERED,
            Execution::Bound(false) => stats::INDIRECT_BOUND_OPEN,
            Execution::Elsewhere => stats::INDIRECT_ELSEWHERE,
            Execution::Clamped => stats::INDIRECT_CLAMPED,
        },
        1,
    );
    if first {
        stats::add(stats::INDIRECT_FIRST, 1);
    }
}

/// A command binding an unordered access view that a command which may
/// store bound earlier in its host list, with no barrier call between
/// (`indirect`: an indirect execution), counted.
#[cfg(feature = "diagnostics")]
pub(crate) fn unordered(indirect: bool) {
    stats::add(if indirect { stats::UNORDERED_INDIRECT } else { stats::UNORDERED_OTHER }, 1);
}

/// A pipeline sync of the title's: vt+0x418 (`cache`, a cache write-back
/// or invalidate) or vt+0x420 (a wait for earlier work), counted and noted.
#[cfg(feature = "diagnostics")]
pub(crate) fn sync_seen(list: &HostList, cache: bool, flags: u32, control: u32, recorded: &str) {
    stats::add(if cache { stats::SYNC_418 } else { stats::SYNC_420 }, 1);
    list.note_op(|| {
        format!(
            "pipeline sync {} flags {flags:#x} control {control:#x}: {recorded}",
            if cache { "0x418 (caches)" } else { "0x420 (wait for earlier work)" }
        )
    });
}

#[cfg(feature = "diagnostics")]
pub(crate) mod stats {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::Global;

    pub(crate) const CALLS: usize = 0;
    pub(crate) const BUFFER_ENTRIES: usize = 1;
    pub(crate) const TEXTURE_ENTRIES: usize = 2;
    pub(crate) const PASSED: usize = 3;
    pub(crate) const DROPPED_BEFORE: usize = 4;
    pub(crate) const DROPPED_AFTER: usize = 5;
    pub(crate) const EMPTY_CALLS: usize = 6;
    pub(crate) const UNKNOWN_GROUPS: usize = 7;
    pub(crate) const UNKNOWN_VALUES: usize = 8;
    pub(crate) const CALLS_ORDERING_INDIRECT: usize = 9;
    pub(crate) const INDIRECT_FIRST: usize = 10;
    pub(crate) const INDIRECT_BOUND_ORDERED: usize = 11;
    pub(crate) const INDIRECT_BOUND_OPEN: usize = 12;
    pub(crate) const INDIRECT_ELSEWHERE: usize = 13;
    pub(crate) const INDIRECT_CLAMPED: usize = 14;
    pub(crate) const SITE_TITLE: usize = 15;
    pub(crate) const SITE_COPY_BEFORE: usize = 16;
    pub(crate) const SITE_COPY_BETWEEN: usize = 17;
    pub(crate) const SITE_COPY_AFTER: usize = 18;
    pub(crate) const SITE_DUMP: usize = 19;
    pub(crate) const SITE_SYNC: usize = 20;
    pub(crate) const BETWEEN_DRAWS: usize = 21;
    pub(crate) const SYNC_418: usize = 22;
    pub(crate) const SYNC_420: usize = 23;
    pub(crate) const SITE_CLAMP_AFTER: usize = 24;
    pub(crate) const UNORDERED_INDIRECT: usize = 25;
    pub(crate) const UNORDERED_OTHER: usize = 26;
    pub(crate) const ANY_ACCESS: usize = 27;
    pub(crate) const TEXTURES_PASSED: usize = 28;
    pub(crate) const TEXTURES_REFUSED: usize = 29;
    pub(crate) const BRACKETS: usize = 30;
    pub(crate) const TWINS_IN: usize = 31;
    pub(crate) const TWINS_OUT: usize = 32;
    pub(crate) const TWINS_NOT: usize = 33;
    const COUNTERS: usize = 34;

    static COUNT: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];
    /// All entries by their four values, and buffer entries by object.
    static ENTRIES: Mutex<Option<(HashMap<Global, u64>, HashMap<usize, u64>)>> = Mutex::new(None);

    pub(crate) fn entries(entries: &[(Global, Option<usize>)]) {
        if entries.is_empty() {
            return;
        }
        let mut counts = ENTRIES.lock().unwrap_or_else(|e| e.into_inner());
        let (pairs, objects) = counts.get_or_insert_with(Default::default);
        for &(global, buffer) in entries {
            *pairs.entry(global).or_default() += 1;
            if let Some(buffer) = buffer {
                *objects.entry(buffer).or_default() += 1;
            }
        }
    }

    pub(crate) fn add(c: usize, n: u64) {
        COUNT[c].fetch_add(n, Relaxed);
    }

    /// What the title's barriers said of a texture a command of the
    /// title's uses (`super::used`). The last one in the same list: left the
    /// whole texture in a layout that holds the use; in one that does not;
    /// named a range of its subresources. With none in the list yet, the
    /// last one of the lists submitted before it (`super::submitted`), the
    /// same three. Or no barrier of the title's in a list submitted before
    /// named the texture.
    #[derive(Clone, Copy)]
    pub(crate) enum Moved {
        Stated = 0,
        Other = 1,
        Ranged = 2,
        EarlierStated = 3,
        EarlierOther = 4,
        EarlierRanged = 5,
        Never = 6,
    }
    /// The uses by their place in the code and [`Moved`].
    pub(crate) static MOVED: Mutex<Option<HashMap<(&'static str, u32), [u64; 7]>>> = Mutex::new(None);
    /// Those of [`Moved::Other`] and [`Moved::EarlierOther`] by the
    /// title's layout and the host state the use needs.
    pub(crate) static MOVED_OTHER: Mutex<Option<HashMap<(u32, u32), u64>>> = Mutex::new(None);
    /// The textures a title barrier named in a list submitted so far, each
    /// with the layout the last one left the whole of it in (none: it named
    /// a range), in the order of submission. By the resource object's
    /// address: one made again at an address has what was said of the one
    /// before.
    pub(crate) static NAMED: Mutex<Option<HashMap<usize, Option<u32>>>> = Mutex::new(None);

    /// The barrier lines of the diagnostics report, per frame.
    pub(crate) fn report(frames: f64) {
        let c: Vec<f64> = COUNT.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
        let (pairs, objects) = ENTRIES.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let mut objects: Vec<(usize, u64)> = objects.into_iter().collect();
        objects.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let most = objects.first().map_or_else(
            || "none".to_owned(),
            |&(object, n)| {
                let size = crate::resource::buffer_bytes(object as crate::object::This)
                    .map_or_else(|| "not a title buffer now".to_owned(), |(_, size)| format!("{size:#x} bytes"));
                format!("{:.1} name the most-named object {object:#x} ({size})", n as f64 / frames)
            },
        );
        let others: u64 = objects.iter().skip(1).map(|&(_, n)| n).sum();
        tracing::debug!(
            "  title barriers per frame: {:.1} calls ({:.1} with nothing passed to the host, {:.1} with an entry \
             ordering execute-indirect after it); entries {:.1} buffer, {:.1} texture; of the buffer entries {:.1} \
             kept as global barriers ({:.1} of them given any access, their pair being none a global barrier takes), \
             dropped {:.1} with SyncBefore NONE and {:.1} with SyncAfter NONE; of the texture entries {:.1} passed as \
             texture barriers on their host textures and {:.1} not (the host refused the texture; must be 0); {:.1} \
             groups of an unknown type or count and {:.1} entries with a value outside the title's mappings, each \
             made a full barrier; of the buffer entries {most}, {:.1} name {} other objects",
            c[CALLS],
            c[EMPTY_CALLS],
            c[CALLS_ORDERING_INDIRECT],
            c[BUFFER_ENTRIES],
            c[TEXTURE_ENTRIES],
            c[PASSED],
            c[ANY_ACCESS],
            c[DROPPED_BEFORE],
            c[DROPPED_AFTER],
            c[TEXTURES_PASSED],
            c[TEXTURES_REFUSED],
            c[UNKNOWN_GROUPS],
            c[UNKNOWN_VALUES],
            others as f64 / frames,
            objects.len().saturating_sub(1),
        );
        tracing::debug!(
            "  the layer's own on title textures per frame: {:.1} subresource ranges taken to a copy layout and back at \
             a submission (uploads, the copy back, the capture, the present); at the title's barriers of depth \
             textures with a colour twin, {:.1} twins given what the depth texture holds (entering UNORDERED_ACCESS) \
             and {:.1} depth textures what the twin holds (leaving it), {:.1} not given (a range of a depth texture \
             with a stencil plane; must be 0)",
            c[BRACKETS],
            c[TWINS_IN],
            c[TWINS_OUT],
            c[TWINS_NOT],
        );
        {
            let moved = MOVED.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let other = MOVED_OTHER.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let mut sites: Vec<((&'static str, u32), [u64; 7])> = moved.into_iter().collect();
            sites.sort_by_key(|(_, n)| std::cmp::Reverse(n.iter().sum::<u64>()));
            let mut all = [0u64; 7];
            for (_, n) in &sites {
                for (a, n) in all.iter_mut().zip(n) {
                    *a += n;
                }
            }
            let per = |n: u64| n as f64 / frames;
            let row = |n: &[u64; 7]| {
                let n: Vec<String> = n.iter().map(|&n| format!("{:.1}", per(n))).collect();
                n.join(" / ")
            };
            let by_site: Vec<String> = sites
                .iter()
                .take(16)
                .map(|((file, line), n)| format!("{}:{line} {}", file.rsplit(['/', '\\']).next().unwrap_or(file), row(n)))
                .collect();
            let mut other: Vec<((u32, u32), u64)> = other.into_iter().collect();
            other.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
            let other: Vec<String> = other
                .iter()
                .take(8)
                .map(|((layout, wanted), n)| {
                    format!("layout {} for state {wanted:#x} {:.1}", super::layout_name(*layout), per(*n))
                })
                .collect();
            tracing::debug!(
                "  uses of title textures by the title's commands per frame (once a list and texture and kind of use), by \
                 what the title's barriers said of the texture (its last one in the same list left the whole texture \
                 in a layout that holds the use / in one that does not / named a range of it / none in the list yet, \
                 and the last one of the lists submitted before it left it in a layout that holds the use / in one \
                 that does not / named a range of it / no title barrier submitted before named it: a texture the \
                 title does not track, in the common layout): {} in all; by the use's place in the code: {}; those \
                 in a layout that does not hold the use (must be none): {}",
                row(&all),
                by_site.join("; "),
                if other.is_empty() { "none".to_owned() } else { other.join(", ") },
            );
        }
        let mut pairs: Vec<(Global, u64)> = pairs.into_iter().collect();
        pairs.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let all = pairs.len();
        let top: Vec<String> =
            pairs.iter().take(10).map(|(g, n)| format!("{} {:.1}", g.text(), *n as f64 / frames)).collect();
        tracing::debug!(
            "  title barrier entries per frame by their values, the ten most frequent of {all}: {}",
            top.join(", ")
        );
        tracing::debug!(
            "  indirect executions of the title's own record per frame, by what orders the record: {:.1} unclamped \
             with the record in a UAV range bound earlier in its host list, {:.1} of them with a title barrier \
             ordering execute-indirect after the last such bind and {:.1} with none; {:.1} unclamped with the record \
             bound as a UAV nowhere earlier in its host list (written in another list or not by a shader: the dump's \
             scan places them); {:.1} clamped; {:.1} the first of their host list",
            c[INDIRECT_BOUND_ORDERED] + c[INDIRECT_BOUND_OPEN],
            c[INDIRECT_BOUND_ORDERED],
            c[INDIRECT_BOUND_OPEN],
            c[INDIRECT_ELSEWHERE],
            c[INDIRECT_CLAMPED],
            c[INDIRECT_FIRST],
        );
        tracing::debug!(
            "  commands per frame binding an unordered access view that a command which may store bound earlier in \
             the same host list, with no barrier call between: {:.1} indirect executions, {:.1} draws and dispatches \
             (views: textures by resource, buffers by title range, root views by address and set size, a table \
             entry's first view; views a program picks from the heap by index are not seen)",
            c[UNORDERED_INDIRECT],
            c[UNORDERED_OTHER],
        );
        tracing::debug!(
            "  host barrier calls per frame by site: {:.1} for the title's groups, {:.1} before, {:.1} between and \
             {:.1} after copies on the card, {:.1} before the dump's copies, {:.1} for pipeline syncs, {:.1} after a \
             clamp; {:.1} of these between \
             two draws of one target set in a host list (an upper bound on the render passes they end); pipeline \
             syncs seen: {:.1} 0x420, {:.1} 0x418",
            c[SITE_TITLE],
            c[SITE_COPY_BEFORE],
            c[SITE_COPY_BETWEEN],
            c[SITE_COPY_AFTER],
            c[SITE_DUMP],
            c[SITE_SYNC],
            c[SITE_CLAMP_AFTER],
            c[BETWEEN_DRAWS],
            c[SYNC_420],
            c[SYNC_418],
        );
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod copy_source_layout_tests;
