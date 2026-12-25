//! Host copies of memory the GPU owns outside the title's alias pool
//! (`crate::shadow`'s owned copies), placed in heaps shared by many.
//!
//! Each such copy was a committed buffer of its own. Making one is a call
//! into the kernel, 1 to 3 ms on an RTX 5060, on the title's render thread
//! that binds the view asking for it. A frame reset made about 210 of them
//! in one frame (190 to 370 ms of the reset's stall), and the world's entry
//! 2,320 (640 ms). Placing a buffer in a heap made already takes
//! microseconds.
//!
//! Local copies use separate heaps for GPU-owned and uploaded buffers.
//! A resource's private COM tag retires its range on final release. After
//! outstanding submissions finish, reuse starts with a GPU clear before any reads or uploads.
//! Shared buffers and the opt-out path only place into fresh ranges.
//! Larger copies and failed placements fall back to committed buffers.
//! Growth stays within twice the live bytes plus [`SLACK`] ([`may_grow`]).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::{Acquire, AcqRel, Relaxed, Release}};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, ID3D12Heap, ID3D12Resource,
};

/// Legacy and system memory heap capacity.
const HEAP: u64 = 16 << 20;
/// Maximum size eligible for placement.
const LARGEST: u64 = 1 << 20;
/// A buffer's placement alignment.
const ALIGN: u64 = 1 << 16;
/// What the heaps kept may hold past twice the copies alive.
const SLACK: u64 = 64 << 20;

/// The bytes of copies placed and alive, and of the heaps that hold them
/// (with the one placed in now).
#[derive(Default)]
struct Counts {
    live: AtomicU64,
    kept: AtomicU64,
    // Includes unpublished heaps during CreateHeap. Never use this as a
    // DXGI sample baseline: the driver may not have allocated them yet.
    reserved: AtomicU64,
}

static COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
    reserved: AtomicU64::new(0),
};

/// A heap's share of `Counts::kept`, given back when the last copy in it
/// and the heap's turn as the one placed in are over.
struct Book {
    counts: &'static Counts,
    capacity: u64,
    published: bool,
}

impl Drop for Book {
    fn drop(&mut self) {
        if self.published {
            self.counts.kept.fetch_sub(self.capacity, Relaxed);
        }
        self.counts.reserved.fetch_sub(self.capacity, Relaxed);
    }
}

/// Only bump placements are charged to the shadow. Reusable slots are
/// charged to the resource, including any later descriptor and list pins.
pub(crate) struct Placed {
    book: Option<Arc<Book>>,
    bytes: u64,
}

impl Drop for Placed {
    fn drop(&mut self) {
        if let Some(book) = &self.book {
            book.counts.live.fetch_sub(self.bytes, Relaxed);
        }
    }
}

/// Where in a heap whose next free offset is `next` a buffer of `size`
/// bytes goes (the offset, and the next free one after it); `None` if it
/// does not fit.
fn fit(next: u64, size: u64, capacity: u64) -> Option<(u64, u64)> {
    let at = next.checked_next_multiple_of(ALIGN)?;
    let end = at.checked_add(size.checked_next_multiple_of(ALIGN)?)?;
    (end <= capacity).then_some((at, end))
}

/// Whether one more heap may be made for a copy of `size` bytes, with
/// `live` bytes of copies alive and `kept` bytes of heaps kept.
fn may_grow(live: u64, kept: u64, size: u64, capacity: u64) -> bool {
    kept.saturating_add(capacity)
        <= live
            .saturating_add(size)
            .saturating_mul(2)
            .saturating_add(SLACK)
}

const CLASSES: usize = (LARGEST / ALIGN) as usize;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Shared,
    Legacy,
    Owned,
    Uploaded,
}

impl Kind {
    fn bin(self, bytes: u64) -> usize {
        match self {
            Self::Shared | Self::Legacy => 0,
            Self::Owned => (bytes / ALIGN - 1) as usize,
            Self::Uploaded => CLASSES + (bytes / ALIGN - 1) as usize,
        }
    }

    // Adapted from likecrank-dotcom (#2008). Only shrink new heaps.
    fn capacity(self, bytes: u64, slack: u64) -> u64 {
        if matches!(self, Self::Legacy | Self::Shared) {
            return HEAP;
        }
        let slots = if slack >= 128 << 20 { 2 } else if slack >= 64 << 20 { 4 } else { 8 };
        bytes * slots.min((2 << 20) / bytes)
    }
}

struct Now<H> {
    heap: H,
    next: u64,
    book: Arc<Book>,
    last_used: u64,
}

impl<H: Clone> Now<H> {
    fn place(&mut self, bytes: u64) -> Option<(H, u64, Placed)> {
        let (at, end) = fit(self.next, bytes, self.book.capacity)?;
        self.next = end;
        self.last_used = crate::host::moment();
        self.book.counts.live.fetch_add(bytes, Relaxed);
        Some((self.heap.clone(), at, Placed { book: Some(self.book.clone()), bytes }))
    }
}

struct Slabs<H> {
    counts: &'static Counts,
    bins: [Option<Now<H>>; CLASSES * 2],
}

impl<H> Slabs<H> {
    const fn new(counts: &'static Counts) -> Self {
        Self { counts, bins: [const { None }; CLASSES * 2] }
    }
}

/// Reserve while serialized with other producers. The unpublished book
/// rolls back on failure, unwind or losing a race. Neither creation nor
/// final driver release runs under the placement lock (#1644).
fn allocate<H: Clone>(
    slabs: &Mutex<Slabs<H>>,
    size: u64,
    kind: Kind,
    allow: impl FnOnce(u64) -> bool,
    make: impl FnOnce(u64) -> Option<H>,
) -> Option<(H, u64, Placed)> {
    if size == 0 || size > LARGEST {
        return None;
    }
    let bytes = size.next_multiple_of(ALIGN);
    let index = kind.bin(bytes);
    let mut locked = slabs.lock().unwrap_or_else(|e| e.into_inner());
    let counts = locked.counts;
    let bin = &mut locked.bins[index];
    if let Some(hit) = bin.as_mut().and_then(|n| n.place(bytes)) {
        // Full heaps need no open-bin reference.
        let full = bin.take_if(|n| n.next == n.book.capacity);
        drop(locked);
        drop(full);
        return Some(hit);
    }
    // Release the book before checking the budget. Keep the driver
    // reference until the lock is free, even if growth is refused.
    let gone = bin.take().map(|n| n.heap);
    let live = counts.live.load(Relaxed);
    let reserved = counts.reserved.load(Relaxed);
    let capacity = kind.capacity(bytes, reserved.saturating_sub(live));
    let admitted = may_grow(live, reserved, bytes, capacity)
        && (kind == Kind::Shared || allow(capacity));
    let reservation = admitted.then(|| {
        counts.reserved.fetch_add(capacity, Relaxed);
        Book { counts, capacity, published: false }
    });
    drop(locked);
    drop(gone);
    let mut book = reservation?;
    let heap = make(capacity)?;
    let mut locked = slabs.lock().unwrap_or_else(|e| e.into_inner());
    let bin = &mut locked.bins[index];
    if let Some(hit) = bin.as_mut().and_then(|n| n.place(bytes)) {
        let full = bin.take_if(|n| n.next == n.book.capacity);
        drop(locked);
        drop(full);
        // The unused heap drops before its reservation.
        return Some(hit);
    }
    counts.kept.fetch_add(capacity, Relaxed);
    book.published = true;
    let mut now = Now { heap, next: 0, book: Arc::new(book), last_used: 0 };
    let placed = now.place(bytes);
    let replaced = bin.replace(now);
    drop(locked);
    drop(replaced);
    placed
}

// The two heap types have different budgets and mapping requirements.
// Do not let system memory occupancy prevent a VRAM allocation or vice
// versa. Neither of these bump allocators reuses ranges.
static SHARED_COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
    reserved: AtomicU64::new(0),
};
static SLABS: Mutex<Slabs<ID3D12Heap>> = Mutex::new(Slabs::new(&COUNTS));
static SHARED: Mutex<Slabs<ID3D12Heap>> = Mutex::new(Slabs::new(&SHARED_COUNTS));

#[derive(Clone, Copy, PartialEq, Eq)]
enum PoolKind {
    Owned,
    Uploaded,
}

struct ReuseHeap<H> {
    id: u64,
    heap: H,
    size: u64,
    zeroed_hwm: u64,
    free: BTreeMap<u64, u64>,
    live_bytes: u64,
    free_bytes: u64,
    empty_since: Option<u64>,
    _book: Book,
}

impl<H> ReuseHeap<H> {
    fn candidate(&self, bytes: u64, can_zero: bool) -> Option<u64> {
        if self.size - self.zeroed_hwm >= bytes {
            return Some(self.zeroed_hwm);
        }
        if !can_zero {
            return None;
        }
        self.free.iter().find_map(|(&at, &len)| (len >= bytes).then_some(at))
    }

    fn take(&mut self, offset: u64, bytes: u64) -> bool {
        let needs_zero = offset < self.zeroed_hwm;
        if needs_zero {
            let len = self.free.remove(&offset).unwrap();
            if len > bytes {
                self.free.insert(offset + bytes, len - bytes);
            }
        } else {
            self.zeroed_hwm += bytes;
        }
        self.empty_since = None;
        self.live_bytes += bytes;
        self.free_bytes -= bytes;
        needs_zero
    }

    fn give(&mut self, mut offset: u64, bytes: u64) {
        let mut len = bytes;
        if let Some((&at, &prev)) = self.free.range(..offset).next_back()
            && at + prev == offset
        {
            self.free.remove(&at);
            offset = at;
            len += prev;
        }
        if let Some(next) = self.free.remove(&(offset + len)) {
            len += next;
        }
        self.free.insert(offset, len);
        self.live_bytes -= bytes;
        self.free_bytes += bytes;
        if self.live_bytes == 0 {
            self.empty_since = Some(crate::host::moment());
        }
    }
}

struct ReuseSlabs<H> {
    pools: Mutex<[Vec<ReuseHeap<H>>; 2]>,
    counts: &'static Counts,
    over_budget: fn() -> bool,
}

static REUSE_SLABS: ReuseSlabs<ID3D12Heap> = ReuseSlabs::new(&COUNTS, tight_over_budget);

fn over_budget() -> bool {
    crate::cardmem::figures().is_some_and(|f| f.over_budget())
}

fn tight_over_budget() -> bool {
    crate::cardmem::tight_budget() && over_budget()
}

fn reuse_capacity(tight: bool) -> u64 {
    if tight { 4 << 20 } else { 8 << 20 }
}

// Refusing a slab sends each buffer to a separate committed allocation,
// which can cost more memory than growing even on a tight budget.
fn growth_allowed(explicit: bool, cap: u64, may_grow: impl FnOnce(u64) -> bool) -> bool {
    !explicit || may_grow(cap)
}

impl<H> ReuseSlabs<H> {
    const fn new(counts: &'static Counts, over_budget: fn() -> bool) -> Self {
        Self { pools: Mutex::new([Vec::new(), Vec::new()]), counts, over_budget }
    }

    fn sweep(&self, idle: impl Fn(u64) -> bool) {
        let mut gone = Vec::new();
        let Ok(mut pools) = self.pools.try_lock() else { return };
        for pool in pools.iter_mut() {
            gone.extend(pool.extract_if(.., |h| h.empty_since.is_some_and(&idle)));
        }
        drop(pools);
        drop(gone);
    }
}

impl<H: Clone> ReuseSlabs<H> {
    fn allocate(
        &'static self, pool: PoolKind, size: u64, capacity: u64, can_zero: bool,
        allow: impl FnOnce(u64) -> bool, make: impl FnOnce(u64) -> Option<H>,
    ) -> Option<Slot<H>> {
        if size == 0 || size > LARGEST {
            return None;
        }
        let bytes = size.next_multiple_of(ALIGN);
        let counts = self.counts;
        let place = |heaps: &mut Vec<ReuseHeap<H>>| {
            // Minimum free space among fitting heaps, without sorting or
            // making a temporary vector on every allocation.
            let (h, offset) = heaps.iter_mut()
                .filter(|h| h.free_bytes >= bytes)
                .filter_map(|h| h.candidate(bytes, can_zero).map(|at| (h, at)))
                .min_by_key(|(h, _)| h.free_bytes)?;
            let needs_zero = h.take(offset, bytes);
            counts.live.fetch_add(bytes, Relaxed);
            Some(Slot { slabs: self, pool, heap: h.heap.clone(), heap_id: h.id, offset, bytes, needs_zero })
        };
        let mut pools = self.pools.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = place(&mut pools[pool as usize]) {
            return Some(hit);
        }
        if !may_grow(counts.live.load(Relaxed), counts.reserved.load(Relaxed), bytes, capacity)
            || !allow(capacity)
        {
            return None;
        }
        counts.reserved.fetch_add(capacity, Relaxed);
        let mut book = Book { counts, capacity, published: false };
        drop(pools);
        let heap = make(capacity)?;
        let mut pools = self.pools.lock().unwrap_or_else(|e| e.into_inner());
        let heaps = &mut pools[pool as usize];
        if let Some(hit) = place(heaps) {
            drop(pools);
            drop(heap);
            return Some(hit);
        }
        counts.kept.fetch_add(capacity, Relaxed);
        book.published = true;
        heaps.push(ReuseHeap {
            id: crate::host::fresh_id(), heap, size: capacity, zeroed_hwm: 0,
            free: BTreeMap::new(), live_bytes: 0, free_bytes: capacity,
            empty_since: None, _book: book,
        });
        place(heaps)
    }
}

/// Moved into the COM tag on success. Failed resource creation returns
/// the reservation synchronously. The heap reference outlives the return.
struct Slot<H: 'static> {
    slabs: &'static ReuseSlabs<H>,
    pool: PoolKind,
    heap: H,
    heap_id: u64,
    offset: u64,
    bytes: u64,
    needs_zero: bool,
}

impl<H> Drop for Slot<H> {
    fn drop(&mut self) {
        let mut pools = self.slabs.pools.lock().unwrap_or_else(|e| e.into_inner());
        let heaps = &mut pools[self.pool as usize];
        let Some(index) = heaps.iter().position(|h| h.id == self.heap_id) else { return };
        heaps[index].give(self.offset, self.bytes);
        self.slabs.counts.live.fetch_sub(self.bytes, Relaxed);
        if heaps[index].live_bytes != 0 {
            return;
        }
        let other = heaps.iter().position(|h| h.id != self.heap_id && h.live_bytes == 0);
        let gone = other.is_some().then(|| heaps.swap_remove(index));
        drop(pools);
        drop(gone);
        if !(self.slabs.over_budget)() {
            return;
        }
        // Reclaim the last empty spare when tight and over budget, querying
        // cardmem outside the pool lock to preserve lock ordering.
        let mut pools = self.slabs.pools.lock().unwrap_or_else(|e| e.into_inner());
        let heaps = &mut pools[self.pool as usize];
        let spare = heaps.iter().position(|h| h.live_bytes == 0).map(|i| heaps.swap_remove(i));
        drop(pools);
        drop(spare);
    }
}

const SLOT_TAG_GUID: GUID = GUID::from_u128(0x5a91_6b22_1939_4f86_a8da_561b_e265_cd84);

#[repr(C)]
struct SlotTag<H: 'static> {
    methods: &'static IUnknown_Vtbl,
    refs: AtomicU32,
    slot: Slot<H>,
}

impl<H: Send + Sync> SlotTag<H> {
    const METHODS: IUnknown_Vtbl = IUnknown_Vtbl {
        QueryInterface: Self::query, AddRef: Self::add_ref, Release: Self::release,
    };

    fn unknown(slot: Slot<H>) -> IUnknown {
        let tag = Box::new(Self { methods: &Self::METHODS, refs: AtomicU32::new(1), slot });
        // SAFETY: repr(C) with the IUnknown vtable first, one owned reference.
        unsafe { IUnknown::from_raw(Box::into_raw(tag).cast()) }
    }

    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, S_OK};
        if out.is_null() {
            return E_POINTER;
        }
        // SAFETY: the caller supplies a live tag and interface pointers.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Self::add_ref(this);
                *out = this;
                return S_OK;
            }
            *out = std::ptr::null_mut();
        }
        E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live tag of this vtable's type.
        unsafe { &*this.cast::<Self>() }.refs.fetch_add(1, Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: this call consumes one owned tag reference.
        let left = unsafe { &*this.cast::<Self>() }.refs.fetch_sub(1, AcqRel) - 1;
        if left == 0 {
            // SAFETY: last reference to the Box allocated by unknown.
            let tag = unsafe { Box::from_raw(this.cast::<Self>()) };
            // Slot owns both the range and the heap. A new copy-queue clear
            // must wait for every submission that could still use these bytes.
            crate::host::retire(tag.slot);
        }
        left
    }
}

static ZERO_SOURCE: OnceLock<Option<ID3D12Resource>> = OnceLock::new();
static PENDING_ZEROS: Mutex<Vec<(ID3D12Resource, u64)>> = Mutex::new(Vec::new());
static ZEROS_WAITING: AtomicBool = AtomicBool::new(false);

pub(crate) fn zero_source() -> Option<&'static ID3D12Resource> {
    ZERO_SOURCE.get_or_init(|| crate::host::host()?.uav_buffer(crate::hostmem::Pool::Copies, LARGEST)).as_ref()
}

fn queue_zero<T>(pending: &Mutex<Vec<(T, u64)>>, waiting: &AtomicBool, needs_zero: bool, dst: &T, size: u64)
where T: Clone {
    if needs_zero {
        let mut queue = pending.lock().unwrap_or_else(|e| e.into_inner());
        queue.push((dst.clone(), size));
        waiting.store(true, Release);
    }
}

pub(crate) fn zeros_waiting() -> bool {
    ZEROS_WAITING.load(Acquire)
}

pub(crate) fn take_pending_zeros() -> Vec<(ID3D12Resource, u64)> {
    let mut queue = PENDING_ZEROS.lock().unwrap_or_else(|e| e.into_inner());
    ZEROS_WAITING.store(false, Release);
    std::mem::take(&mut *queue)
}

pub(crate) fn stats() -> (u64, u64) {
    (COUNTS.live.load(Relaxed), COUNTS.kept.load(Relaxed))
}

pub(crate) fn reserved() -> u64 {
    COUNTS.reserved.load(Relaxed)
}

fn budget_gate_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::perf_flags::env_bool(&ON, "LARP_COPY_SLAB_BUDGET", "gate copy slab growth on card budget")
}

fn trim_idle<H>(slabs: &Mutex<Slabs<H>>, idle: impl Fn(u64) -> bool) {
    let Ok(mut locked) = slabs.try_lock() else { return };
    let mut gone = Vec::new();
    for bin in &mut locked.bins {
        if let Some(now) = bin.take_if(|n| Arc::strong_count(&n.book) == 1 && idle(n.last_used)) {
            gone.push(now);
        }
    }
    drop(locked);
    drop(gone);
}

/// Called by the once-per-second host sweep. External resource references
/// still retain their heap through poolheap::hold or their slot tag.
pub(crate) fn sweep() {
    if !enabled() {
        return;
    }
    let Some(f) = crate::cardmem::figures().filter(|f| f.budget != 0) else { return };
    let (ms, frames) = if f.used > f.target() {
        (2_000, 60)
    } else if crate::cardmem::tight_budget() || f.used > f.target().saturating_sub(512 << 20) {
        (10_000, 300)
    } else {
        return;
    };
    let idle = |stamp| crate::host::long_ago(stamp, ms, frames);
    if reuse_enabled() {
        REUSE_SLABS.sweep(|stamp| f.over_budget() || idle(stamp));
    } else {
        trim_idle(&SLABS, idle);
    }
}

/// Owned-copy slab placement defaults on (VGLALALA, vodka#1634).
fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::perf_flags::env_bool(&ON, "LARP_COPY_SLAB", "owned-copy slab heaps")
}

fn reuse_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    crate::perf_flags::env_bool(&ON, "LARP_COPY_SLAB_REUSE", "reuse freed copy-slab slots")
}

fn bins_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_COPY_SLAB_BINS").is_ok_and(|v| v.trim() == "1");
        tracing::info!(on, "perf: bin bump copy slabs by producer and size (LARP_COPY_SLAB_BINS)");
        on
    })
}

pub(crate) fn log_mode() {
    enabled();
    reuse_enabled();
    bins_enabled();
    budget_gate_enabled();
}

fn local_place(size: u64, kind: Kind) -> Option<(ID3D12Heap, u64, Placed)> {
    let kind = if bins_enabled() { kind } else { Kind::Legacy };
    let gate = budget_gate_enabled();
    place_owned(&SLABS, size, enabled(), kind, |cap| growth_allowed(gate, cap, crate::cardmem::may_grow), |cap| make(false, cap))
}

fn place_owned<H: Clone>(
    slabs: &Mutex<Slabs<H>>,
    size: u64,
    enabled: bool,
    kind: Kind,
    allow: impl FnOnce(u64) -> bool,
    make: impl FnOnce(u64) -> Option<H>,
) -> Option<(H, u64, Placed)> {
    if !enabled {
        return None;
    }
    allocate(slabs, size, kind, allow, make)
}

fn reuse_buffer(size: u64, pool: PoolKind) -> Option<(ID3D12Resource, Placed)> {
    let host = crate::host::host()?;
    let tight = crate::cardmem::tight_budget();
    let slot = REUSE_SLABS.allocate(
        pool, size, reuse_capacity(tight), !matches!(ZERO_SOURCE.get(), Some(None)),
        |cap| growth_allowed(budget_gate_enabled(), cap, crate::cardmem::may_grow),
        |cap| make(false, cap),
    )?;
    let needs_zero = slot.needs_zero;
    if needs_zero {
        zero_source()?;
    }
    let buffer = match pool {
        PoolKind::Owned => host.owned_title_buffer(size, Some((&slot.heap, slot.offset)))?,
        PoolKind::Uploaded => host.uav_buffer_from(&slot.heap, slot.offset, size)?,
    };
    let unknown = SlotTag::unknown(slot);
    // SAFETY: the resource retains the tag through its final COM release.
    if let Err(error) = unsafe { buffer.SetPrivateDataInterface(&SLOT_TAG_GUID, &unknown) } {
        // Quarantine the range and its heap even if the driver kept a reference.
        std::mem::forget(unknown);
        tracing::warn!(%error, "copy slab tag refused, retiring slot permanently");
        return None;
    }
    // Clear only the resource width. Padding to the next slot is inaccessible.
    queue_zero(&PENDING_ZEROS, &ZEROS_WAITING, needs_zero, &buffer, size);
    crate::host::note_buffer("unordered access", &buffer, size);
    Some((buffer, Placed { book: None, bytes: 0 }))
}

pub(crate) fn owned_buffer(size: u64) -> Option<(ID3D12Resource, Placed)> {
    if !enabled() || size == 0 || size > LARGEST {
        return None;
    }
    if reuse_enabled() {
        return reuse_buffer(size, PoolKind::Owned);
    }
    let (heap, offset, placed) = local_place(size, Kind::Owned)?;
    let buffer = crate::host::host()?.owned_title_buffer(size, Some((&heap, offset)))?;
    crate::poolheap::hold(&buffer, &heap).then_some((buffer, placed))
}

/// Adapted from larpcity/larp#5400. Retain the heap on the resource
/// itself before publishing it, including when it is a staging buffer
/// whose lifetime can extend past the shadow's.
pub(crate) fn shadow_buffer(size: u64, shared: bool) -> Option<(ID3D12Resource, Placed)> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if size == 0 || size > LARGEST || !crate::perf_flags::env_bool(&ON, "LARP_SHADOW_SLABS", "pool small shadow buffers") {
        return None;
    }
    if !shared && enabled() && reuse_enabled() {
        return reuse_buffer(size, PoolKind::Uploaded);
    }
    let (heap, offset, placed) = if shared {
        allocate(&SHARED, size, Kind::Shared, |_| unreachable!(), |cap| make(true, cap))?
    } else {
        local_place(size, Kind::Uploaded)?
    };
    let buffer = crate::host::host()?.uav_buffer_from(&heap, offset, size)?;
    if !crate::poolheap::hold(&buffer, &heap) {
        return None;
    }
    crate::host::note_buffer(if shared { "shared" } else { "unordered access" }, &buffer, size);
    Some((buffer, placed))
}

fn properties(shared: bool) -> D3D12_HEAP_PROPERTIES {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, D3D12_HEAP_TYPE_CUSTOM, D3D12_MEMORY_POOL_L0,
    };
    if shared {
        D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        }
    } else {
        D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }
    }
}

fn make(shared: bool, capacity: u64) -> Option<ID3D12Heap> {
    let host = crate::host::host()?;
    let counts = if shared { &SHARED_COUNTS } else { &COUNTS };
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: capacity,
        Properties: properties(shared),
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        static SAID: [std::sync::Once; 2] = [const { std::sync::Once::new() }; 2];
        SAID[usize::from(shared)].call_once(|| {
            tracing::warn!(error = ?made.err(), shared, "host copies: no heap to place them in: each is made on its own (said once)")
        });
        return None;
    };
    crate::hostmem::heap(crate::hostmem::Pool::Copies, &heap);
    crate::host::name(&heap, || if shared { "shared buffer copies".to_owned() } else { "GPU buffer copies".to_owned() });
    tracing::debug!(
        shared,
        live_mb = counts.live.load(Relaxed) >> 20,
        kept_mb = (counts.kept.load(Relaxed) + capacity) >> 20,
        "host copies: a heap made for buffer copies"
    );
    Some(heap)
}

#[cfg(test)]
mod tests;
