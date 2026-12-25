//! The card's memory as one budget for the whole layer: what the system
//! allows, what the layer aims to stay under, and what each pool may be
//! asked to give up for it.
//!
//! The system accounts a budget of the card's own memory to the process and
//! does not refuse what goes past it: it moves the excess to the PC's
//! memory, the card then reads it from there, and frames take seconds until
//! the device is removed (two release runs on a card with a budget of
//! 7.1 GB, as a Series S: 11.8 and 13.6 GB in use at the removal). Nothing
//! of the title's sizes itself by the host's card (its budgets are constants
//! by console), so the bound is the layer's to keep. `crate::hostmem` is
//! the account of what each pool holds; this module is what is done with it.
//!
//! **The figures.** The system's budget and use ([`figures`]) are asked once
//! a frame and held: every reader in a frame goes by the same figures, and
//! a copy made on a title thread costs no call into the system. The launch
//! may name a lower budget (`larp run --card-budget`, [`ask`]): for a
//! card other programs share, and for a run on a large card that is to
//! behave as a small one.
//!
//! **The target** is the budget less a margin ([`Figures::target`]): the
//! system's budget moves by hundreds of MB while a title runs, and what no
//! pool names (the runtime's and the driver's own) grows with it. The layer
//! aims to keep the use at or under the target.
//!
//! **The classes.** A pool is of one class ([`Class`]), which says what is
//! done with it when the use nears the target, in this order:
//! - a cache is dropped (the kept mip textures, `crate::mips` `Store::trim`;
//!   free space of the layer's heaps);
//! - what can be placed in the PC's memory instead is placed there
//!   ([`may_place`], asked when a copy is made);
//! - the title's own demand is left to the title, which bounds it by its
//!   stream budget: that budget stepped down while the world ran had the
//!   title retry refused loads tens of thousands of times a frame and shed
//!   slowly, so nothing here moves it; the player can ask for coarser
//!   streamed textures (the texture detail, [`ask_texture_drop`]), and the
//!   streaming pressure ([`Pressure`]) thins far textures first while the
//!   pool refuses or the card is past its target, which the title then
//!   streams by its own level choice;
//! - the rest is required and is never refused.
//!
//! What was given up is counted in every build and said with the account's
//! line ([`line`]).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::hostmem::Pool;

pub(crate) mod placeline;

/// What may be done with a pool's memory when the use nears the target
/// (module comment), in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// Held to save work, made again from what the title or the layer still
    /// has: dropped first.
    Cache = 0,
    /// On the card for speed, with a variant in the PC's memory.
    Placeable,
    /// What the title streams, bounded by its own stream budget.
    TitleDemand,
    /// What the title's frame cannot do without.
    Required,
}

/// Every class, in [`Class`]'s order, with its name in the line.
pub(crate) const CLASSES: [(Class, &str); 4] = [
    (Class::Cache, "cache"),
    (Class::Placeable, "placeable"),
    (Class::TitleDemand, "the title's streaming"),
    (Class::Required, "required"),
];

/// The class of `pool`'s memory on the card. The streamed textures are two
/// classes in one pool: the kept ones are a cache, counted apart by the
/// caller (`crate::mips::kept_bytes`).
pub(crate) fn class(pool: Pool) -> Class {
    match pool {
        Pool::Streamed | Pool::Geometry => Class::TitleDemand,
        Pool::Copies | Pool::Bind => Class::Placeable,
        Pool::Textures
        | Pool::FedHeap
        | Pool::RayTracing
        | Pool::FrameGen
        | Pool::Sharpen
        | Pool::RayReconstruction
        | Pool::Upload
        | Pool::ReadBack
        | Pool::Diagnostics
        | Pool::AliasPool => Class::Required,
    }
}

/// The budget the launch asked for, in bytes; 0: the system's.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The launch names a budget of the card's memory (`larp run
/// --card-budget`), in bytes: it takes the place of the system's where it
/// is lower. Call before the title runs.
pub fn ask(budget: Option<u64>) {
    ASKED.store(budget.unwrap_or(0), Relaxed);
    if let Some(b) = budget {
        tracing::info!("card memory: budget {} MB (--card-budget); the lower of it and the system's holds", b >> 20);
    }
}

/// The card's memory as the layer goes by it, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// The budget: the system's, or the launch's where that is lower.
    pub(crate) budget: u64,
    /// The system's own budget.
    pub(crate) system: u64,
    /// The card's own memory in use, by the system's count.
    pub(crate) used: u64,
}

impl Figures {
    /// What the layer aims to stay under: the budget less a thirty-second
    /// of it, at least [`MARGIN_LEAST`].
    /// (LarpCity PR #5691.)
    pub(crate) fn target(&self) -> u64 {
        self.budget.saturating_sub((self.budget / 32).max(MARGIN_LEAST))
    }

    /// Respect a lower launch budget. A zero DXGI budget gives no usable limit.
    pub(crate) fn over_budget(&self) -> bool {
        self.budget != 0 && self.used > self.budget
    }

    /// Adapted from Testgithub-cpu's VODKA #1377. Keep the nearest band
    /// whole within the margin. Past the budget, allow both near-band
    /// drops as in VGLALALA's vodka-rdna 9cd83d07, even without refusals.
    fn pressure_floor(&self) -> u32 {
        if self.over_budget() {
            MOST_PRESSURE
        } else if self.budget != 0 && self.used > self.target() {
            CARD_OVER_MOST
        } else {
            0
        }
    }

    /// The free space the streamed textures' heaps are held at while the
    /// use is near the target (`crate::mips` `Store::trim`): what the
    /// textures of the next frames take with no heap made. A sixteenth of
    /// the budget, between [`RESERVE_LEAST`] and [`RESERVE_MOST`].
    pub(crate) fn reserve(&self) -> u64 {
        (self.budget / 16).clamp(RESERVE_LEAST, RESERVE_MOST)
    }
}

/// The least margin between the budget and the target. (A sixteenth of the
/// budget, at least 256 MB, held a 6 GB card at 4.7-4.8 GB of a budget of
/// 5226 MB that never moved, with streamed textures thinned for want of
/// room.)
/// (LarpCity PR #5691.)
const MARGIN_LEAST: u64 = 160 << 20;
/// The bounds of [`Figures::reserve`].
const RESERVE_LEAST: u64 = 256 << 20;
const RESERVE_MOST: u64 = 1 << 30;

/// How long figures are held when no frame begins (a load).
const HELD: Duration = Duration::from_millis(50);

/// The last look at the system: the frame and the time of it, what it
/// gave, and the published texture and copy heap bytes then.
#[derive(Clone, Copy, Default)]
struct Look {
    frame: u64,
    at: Option<Instant>,
    figures: Option<Figures>,
    heaps: u64,
    slabs: u64,
    placed: u64,
    over_since: Option<u64>,
}

static LOOK: Mutex<Look> = Mutex::new(Look {
    frame: 0, at: None, figures: None, heaps: 0, slabs: 0, placed: 0, over_since: None,
});

/// The figures of this frame and the streamed textures' heaps' bytes at the
/// look that gave them, plus copies admitted since. Ask the system on the
/// first call of a frame and after [`HELD`] where none begins.
fn look() -> Look {
    let mut l = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    refresh_look(&mut l);
    *l
}

fn refresh_look(l: &mut Look) {
    let frame = crate::frame::current();
    if l.at.is_some_and(|at| l.frame == frame && at.elapsed() < HELD) {
        return;
    }
    // Only published slabs may be absorbed by this sample. Reservations
    // still in CreateHeap remain charged across a frame boundary.
    l.slabs = crate::ownedslab::stats().1;
    l.record(frame, fresh_figures());
    l.heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
    l.placed = 0;
    l.at = Some(Instant::now());
    add(LOOKS, 1);
    if pressure_figures(l.figures).is_some_and(|f| f.used > f.target()) {
        add(LOOKS_OVER, 1);
    }
}

/// A zero budget gives no pressure signal. Keep the raw sample for accounting.
fn pressure_figures(card: Option<Figures>) -> Option<Figures> {
    card.filter(|f| f.budget != 0)
}

/// Sample after a large allocation without resetting this frame's placement accounting.
pub(crate) fn fresh_figures() -> Option<Figures> {
    let asked = ASKED.load(Relaxed);
    crate::host::host().and_then(|h| h.video_memory()).map(|[system, used, ..]| Figures {
        budget: if asked == 0 { system } else { system.min(asked) },
        system,
        used,
    })
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().figures
}

/// The texture detail the player asked for (`larp_game` `settings.rs`
/// `Target::TextureDetail`): how many levels below the title's choice every
/// streamed texture is asked for, 0 to 2. The title's own band choice is
/// replaced whole by one that takes this many bands off its answer
/// (`apps/larp` `hooks.rs` `stream_band`); the title then drops the
/// levels through its own jobs and sets its own views. Textures loaded
/// whole with their resource have no bands and keep every level.
static TEXTURE_DROP: AtomicU64 = AtomicU64::new(0);

/// Whether the title's band choice is the layer's (`stream_band` placed).
static TEXTURE_DROP_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The player's texture detail: `levels` below the title's choice.
pub fn ask_texture_drop(levels: u32) {
    let levels = levels.min(MOST_TEXTURE_DROP);
    if TEXTURE_DROP.swap(u64::from(levels), Relaxed) != u64::from(levels) {
        tracing::info!("card memory: streamed textures {levels} levels below the title's choice");
    }
}

/// The most levels [`ask_texture_drop`] takes: the bands are four, and the
/// coarsest stays.
const MOST_TEXTURE_DROP: u32 = 2;

/// The levels below the title's choice; read at every band the title
/// chooses.
pub fn texture_drop() -> u32 {
    TEXTURE_DROP.load(Relaxed) as u32
}

/// The levels below the title's choice for a texture the title put in
/// `band` (0 the coarsest, 3 the finest and nearest): the player's texture
/// detail, or the streaming pressure's where that asks for more
/// ([`Pressure`]). Called at every band the title chooses; the pressure is
/// stepped by the frame ([`pressure_tick`]), not here: the title chooses
/// bands only when it looks at a texture again, which may be seldom.
/// (LarpCity PR #5691.)
pub fn band_drop(band: u32) -> u32 {
    BAND_CALLS.fetch_add(1, Relaxed);
    texture_drop().max(adaptive_drop(PRESSURE_LEVEL.load(Relaxed) as u32, band))
}

/// Bands chosen since the start, for the pressure's periodic line.
static BAND_CALLS: AtomicU64 = AtomicU64::new(0);

/// The levels the streaming pressure `level` takes off a texture in `band`:
/// the farthest bands first, the nearest last, so what is in front of the
/// camera keeps its detail longest.
///
/// | level | bands 0-1 (far) | band 2 | band 3 (near) |
/// |-------|-----------------|--------|---------------|
/// | 0     | 0               | 0      | 0             |
/// | 1     | 1               | 0      | 0             |
/// | 2     | 1               | 1      | 0             |
/// | 3     | 2               | 1      | 1             |
/// | 4     | 2               | 2      | 2             |
/// (LarpCity PR #5691.)
pub(crate) fn adaptive_drop(level: u32, band: u32) -> u32 {
    let far = band <= 1;
    match level {
        0 => 0,
        1 => u32::from(far),
        2 => u32::from(band <= 2),
        3 => 1 + u32::from(far),
        _ => MOST_TEXTURE_DROP,
    }
}

/// The streaming pressure: how far the streamed textures are thinned below
/// the title's choice, by distance ([`adaptive_drop`]), so the title's
/// streamed pool and the card hold what is near and needed now.
///
/// The title's streaming is sized for a console's memory. On a small card
/// its pool fills, and the title then retries the loads refused at the
/// pool's budget without end: tens of millions of refusals a minute, each
/// under its pager's lock, the CPU spent on them and the refused models
/// (roads, faces) and their lighting left out (#3080). Thinning far textures
/// gives that room back to what is near, which the title then streams by its
/// own jobs; its own priorities and prefetch by motion stay its own.
///
/// Stepped once a frame: up one level after [`RAISE_FRAMES`] frames in a row
/// with refusals the elastic budget cannot absorb or below the card's
/// [pressure floor](Figures::pressure_floor). Down one after a calm of
/// [`LOWER_FRAMES`] frames (no refusals, the pool under nine tenths of its
/// budget, pressure above the card's floor), the calm
/// asked for doubling each time a lowering is undone soon after
/// ([`BOUNCE_FRAMES`]), up to [`MOST_BOUNCES`] doublings. A card with room
/// stays at level 0: nothing changes there.
/// (LarpCity PR #5691.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pressure {
    pub(crate) level: u32,
    /// Frames in a row under pressure, and calm.
    hot: u32,
    calm: u32,
    /// Lowerings undone soon after, which lengthen the calm asked for.
    bounces: u32,
    /// Frames since the last lowering (saturating).
    since_lower: u32,
}

/// One frame's figures for [`Pressure::step`].
/// (LarpCity PR #5691.)
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sample {
    /// Refusals remaining after accounting for an increase in the pool budget.
    pub(crate) refused: u64,
    /// The pool's use in thousandths of its budget.
    pub(crate) pool_milli: u64,
    /// The level the card alone asks for, or zero without a usable budget.
    pub(crate) card_floor: u32,
}

pub(crate) const MOST_PRESSURE: u32 = 4;
/// The most the card past its target but within budget asks for (far and middle
/// bands thinned, the nearest whole).
const CARD_OVER_MOST: u32 = 2;
const RAISE_FRAMES: u32 = 8;
const LOWER_FRAMES: u32 = 450;
const BOUNCE_FRAMES: u32 = 300;
const MOST_BOUNCES: u32 = 3;

impl Default for Pressure {
    fn default() -> Self {
        Self::NEW
    }
}

impl Pressure {
    /// At level 0, with no lowering behind it.
    const NEW: Pressure = Pressure { level: 0, hot: 0, calm: 0, bounces: 0, since_lower: u32::MAX };

    /// Steps by one frame's figures; the new level if it changed.
    pub(crate) fn step(&mut self, s: Sample) -> Option<u32> {
        self.since_lower = self.since_lower.saturating_add(1);
        // The lowering held: ask for less calm again, at any level. A small
        // card rarely reaches level 0 (#3040).
        if self.since_lower != u32::MAX && self.since_lower.is_multiple_of(BOUNCE_FRAMES) {
            self.bounces = self.bounces.saturating_sub(1);
        }
        // Use the same floor for raising and recovery. A return to the
        // margin allows levels 4 and 3 to unwind while still holding 2.
        let floor = if s.refused > 0 { MOST_PRESSURE } else { s.card_floor };
        if self.level < floor {
            self.calm = 0;
            self.hot += 1;
            if self.hot >= RAISE_FRAMES {
                self.hot = 0;
                if self.since_lower < BOUNCE_FRAMES {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                    // One lowering is undone once, and earns no decay.
                    self.since_lower = u32::MAX;
                }
                self.level += 1;
                return Some(self.level);
            }
            return None;
        }
        self.hot = 0;
        if s.pool_milli >= 900 || self.level == floor {
            self.calm = 0;
            return None;
        }
        self.calm += 1;
        if self.level > 0 && self.calm >= LOWER_FRAMES << self.bounces {
            self.calm = 0;
            self.level -= 1;
            self.since_lower = 0;
            return Some(self.level);
        }
        None
    }
}

/// [`Pressure::level`], read at every band.
static PRESSURE_LEVEL: AtomicU64 = AtomicU64::new(0);
/// The frame the pressure was last stepped in.
static PRESSURE_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
/// The pressure, cumulative refusal counts and observations since the last summary.
static PRESSURE: Mutex<(Pressure, Refusals, BudgetWindow)> =
    Mutex::new((Pressure::NEW, Refusals { budget: 0, space: 0 }, BudgetWindow::EMPTY));

/// A brief spike or budget cut can be gone by the next summary (#1236, #1239).
/// Adapted from hodenbaer's VODKA #1201 (1d8e69f1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BudgetWindow {
    samples: u64,
    over_target: u64,
    at_budget: u64,
    min_headroom_mb: Option<i64>,
    refused: u64,
}

impl BudgetWindow {
    const EMPTY: Self = Self { samples: 0, over_target: 0, at_budget: 0, min_headroom_mb: None, refused: 0 };

    fn observe(&mut self, frame: u64, card: Option<Figures>, refused: u64) -> Option<(Figures, Self)> {
        // Count all pool refusals, including ones the elastic budget can absorb.
        // Keep the interval if DXGI has no usable budget on the summary frame.
        self.refused = self.refused.saturating_add(refused);
        let f = card.filter(|f| f.budget != 0)?;
        self.samples += 1;
        self.over_target += u64::from(f.used > f.target());
        self.at_budget += u64::from(f.used >= f.budget);
        // Pair usage with this sample's effective budget. Subtract before
        // rounding down to MiB so even a one-byte overrun stays negative.
        let room = ((i128::from(f.budget) - i128::from(f.used)) >> 20) as i64;
        self.min_headroom_mb = Some(self.min_headroom_mb.map_or(room, |min| min.min(room)));
        frame.is_multiple_of(SUMMARY_FRAMES).then(|| (f, std::mem::replace(self, Self::EMPTY)))
    }
}

#[derive(Default)]
struct Refusals {
    budget: u64,
    space: u64,
}

impl Refusals {
    // The same budget delta drives the elastic step and its pressure decision.
    fn sample(&mut self, budget: u64, space: u64) -> Self {
        let delta = Self { budget: budget.saturating_sub(self.budget), space: space.saturating_sub(self.space) };
        *self = Self { budget, space };
        delta
    }
}

/// A budget refusal while the pool is growing can be retried with more room.
/// An allocation that did not fit the arena still needs relief. Use the actual
/// increase, including the last step to the ceiling (adapted from Ki4o112's
/// VODKA #1174 and #1199 for #962).
fn shortage(refused: u64, space: u64, budget: u64, next_budget: Option<u64>) -> u64 {
    if next_budget.is_some_and(|next| next > budget) { space } else { refused }
}

/// Steps the pressure once for the title's frame `frame`; called as the
/// frame begins (`crate::frame`). A second call for the same frame does
/// nothing.
/// (LarpCity PR #5691: compaction cadence hook.)
pub(crate) fn pressure_tick(frame: u64) {
    let last = PRESSURE_FRAME.load(Relaxed);
    if last == frame || PRESSURE_FRAME.compare_exchange(last, frame, Relaxed, Relaxed).is_err() {
        return;
    }
    let card = figures();
    // Only this function accesses PRESSURE, always by try_lock. Serialize
    // the sample and elastic step so two ticks cannot consume the same event.
    let Ok(mut g) = PRESSURE.try_lock() else { return };
    let Some((budget_total, space_total, used, budget)) = crate::pager::pressure_sample() else { return };
    let (p, seen, window) = &mut *g;
    let delta = seen.sample(budget_total, space_total);
    let refused = delta.budget.saturating_add(delta.space);
    // Without a usable budget, keep the pool size and count real refusals.
    let next_budget = pressure_figures(card)
        .and_then(|f| crate::pager::elastic_tick(f.used, texture_heap_room(), f.target(), delta.budget));
    let card_floor = card.as_ref().map_or(0, Figures::pressure_floor);
    let pool_milli = if budget == 0 { 0 } else { (u128::from(used) * 1000 / u128::from(budget)) as u64 };
    let shortage = shortage(refused, delta.space, budget, next_budget);
    if let Some(level) = p.step(Sample { refused: shortage, pool_milli, card_floor }) {
        PRESSURE_LEVEL.store(u64::from(level), Relaxed);
        tracing::info!(
            level,
            pool_mb = used >> 20,
            budget_mb = budget >> 20,
            refused,
            shortage,
            card_over = card_floor != 0,
            card_over_budget = card_floor == MOST_PRESSURE,
            "streaming pressure: far streamed textures thinned to level {level} of {MOST_PRESSURE} (0: as the title \
             chooses); the nearest keep their detail longest"
        );
    }
    if let Some((f, interval)) = window.observe(frame, card, refused) {
        let level = p.level;
        drop(g);
        summary(level, used, budget, refused, f, interval);
    }
}

/// Free space in the texture heaps the pool's next textures are placed in,
/// less one heap (the allocator keeps one empty): room under the card's
/// target for the elastic budget (`crate::pager`).
/// (LarpCity PR #5691.)
fn texture_heap_room() -> u64 {
    crate::texheap::bytes().map_or(0, |[heaps, taken]| {
        heaps.saturating_sub(taken).saturating_sub(crate::texheap::block())
    })
}

/// Frames between two [`summary`] lines (about half a minute at 30).
const SUMMARY_FRAMES: u64 = 900;

// Adapted from readmet3xt-lab/Beer-by-Foxhound 8605958 (GPL-3.0-or-later).
// Sample only for the periodic summary. Missing counters must not look like
// zero headroom when a query is unsupported.
#[cfg(windows)]
fn host_memory_mb() -> [Option<u64>; 4] {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut process = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    let mut system = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: our current process and two writable structures of the declared sizes.
    let process_ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut process, process.cb) } != 0;
    // SAFETY: dwLength names the size of the provided output structure.
    let system_ok = unsafe { GlobalMemoryStatusEx(&mut system) } != 0;
    [
        process_ok.then_some(process.WorkingSetSize as u64 >> 20),
        process_ok.then_some(process.PagefileUsage as u64 >> 20),
        system_ok.then_some(system.ullAvailPhys >> 20),
        system_ok.then_some(system.ullAvailPageFile >> 20),
    ]
}

/// The card's memory in one line, in every build: the use against the
/// budget and target, the streamed textures' heaps and what they hold, the
/// compaction (`crate::mips` `compact`), the pool and the pressure. The
/// figures a run on a small card is judged by.
/// (LarpCity PR #5691.)
fn summary(level: u32, pool: u64, pool_budget: u64, refused: u64, f: Figures, interval: BudgetWindow) {
    let mb = |b: u64| b >> 20;
    let (heaps, taken) = crate::texheap::blocks()
        .zip(crate::texheap::bytes())
        .map_or((0, 0), |([_, pooled, all], [_, taken])| (pooled, taken.saturating_sub(all.saturating_sub(pooled))));
    let [moved, moved_bytes, dropped, no_room] = crate::mips::compacted();
    let a = crate::hostmem::now();
    let pools = a
        .largest(crate::hostmem::Place::Card)
        .iter()
        .map(|(pool, bytes)| format!("{pool:?} {}", mb(*bytes)))
        .collect::<Vec<_>>()
        .join(", ");
    let free = mb(a.free[crate::hostmem::Place::Card as usize]);
    let (slab_live, slab_kept) = crate::ownedslab::stats();
    let rt = crate::rt::memory();
    #[cfg(windows)]
    let [ram_mb, committed_mb, pc_ram_free_mb, pc_commit_free_mb] = host_memory_mb();
    #[cfg(not(windows))]
    let [ram_mb, committed_mb, pc_ram_free_mb, pc_commit_free_mb] = [None::<u64>; 4];
    tracing::info!(
        pools = %pools,
        ram_mb,
        committed_mb,
        pc_ram_free_mb,
        pc_commit_free_mb,
        free_in_layer_heaps_mb = free,
        card_mb = mb(f.used),
        budget_mb = mb(f.budget),
        target_mb = mb(f.target()),
        budget_samples = interval.samples,
        over_target_samples = interval.over_target,
        at_budget_samples = interval.at_budget,
        min_headroom_mb = interval.min_headroom_mb,
        window_refused = interval.refused,
        heaps_mb = mb(heaps),
        taken_mb = mb(taken),
        kept_mb = mb(crate::mips::kept_bytes()),
        moved,
        moved_mb = mb(moved_bytes),
        dropped,
        no_room,
        pool_mb = mb(pool),
        pool_budget_mb = mb(pool_budget),
        refused,
        level,
        // (Each host pipeline's code lies in the card's memory in no pool:
        // what the driver holds grows with them.)
        pipelines = { let [made, loaded, ..] = crate::pipeline::host_counts(); made + loaded },
        // Logical copies overlap their physical heaps. Never add these gauges.
        copies_owned_mb = mb(crate::shadow::owned_copies()[1] + crate::shadow::uploaded_copies()[1]),
        copies_mapped_win_mb = mb(crate::shadow::MAPPED[0].load(Relaxed)),
        copies_slab_live_mb = mb(slab_live),
        copies_slab_kept_mb = mb(slab_kept),
        rt_slabs = mb(rt.slabs),
        rt_leased = mb(rt.leased),
        rt_slab_count = rt.slab_count,
        rt_own_slabs = rt.own_slabs,
        rt_title_in_slabs = mb(rt.title_in_slabs),
        rt_positions_held = mb(rt.positions_held),
        rt_positions_used = mb(rt.positions_used),
        rt_blocks_held = mb(rt.blocks_held),
        rt_transient = mb(rt.transient),
        rt_live_tables = mb(rt.live_tables),
        compact_unread = rt.compact_unread,
        compacted = rt.compacted,
        compacted_from_mb = mb(rt.compacted_from),
        compacted_to_mb = mb(rt.compacted_to),
        compactions_abandoned = rt.compactions_abandoned,
        "card memory summary"
    );
    #[cfg(feature = "diagnostics")]
    placeline::pressure_log::summary();
}

/// The streaming pressure's level now, for the menu and the panel.
/// (LarpCity PR #5691.)
pub fn pressure_level() -> u32 {
    PRESSURE_LEVEL.load(Relaxed) as u32
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect.
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        String::new()
    } else {
        "not in effect: the title's band choice is not the layer's on this build".to_owned()
    }
}

/// Price both texture and DEFAULT copy heap growth since the DXGI sample.
/// Published and in-flight slab capacity are counted once in reserved().
pub(crate) fn may_grow(bytes: u64) -> bool {
    may_grow_after(look(), crate::texheap::bytes().map(|[heaps, _]| heaps), crate::ownedslab::reserved(), bytes)
}

fn may_grow_after(l: Look, heaps: Option<u64>, slabs: u64, bytes: u64) -> bool {
    let Some(f) = l.figures else { return true };
    let grown = heaps.map_or(0, |heaps| heaps.saturating_sub(l.heaps));
    fits_growth(f.target(), f.used, l.placed, grown, slabs.saturating_sub(l.slabs), bytes)
}

fn fits_growth(target: u64, used: u64, placed: u64, grown: u64, slabs: u64, bytes: u64) -> bool {
    u128::from(used) + u128::from(placed) + u128::from(grown) + u128::from(slabs) + u128::from(bytes)
        <= u128::from(target)
}

/// Whether a copy of title memory of `bytes` may be made in the card's
/// memory instead of the PC's (`crate::shadow`): with it the use stays
/// under the copy admission limit ([`copy_placement_cap`]). Copies are made as
/// the world loads, before its textures and targets are on the card: the
/// fifth is theirs.
/// With no figures, it may. What was allowed since the frame's look is
/// counted with the use: a load makes many copies between two looks.
pub(crate) fn may_place(bytes: u64) -> bool {
    let mut look = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    refresh_look(&mut look);
    let Some(f) = look.figures else { return true };
    if bytes > look.room(f) {
        return false;
    }
    look.placed += bytes;
    true
}

impl Look {
    fn record(&mut self, frame: u64, figures: Option<Figures>) {
        if frame < self.frame || frame > self.frame.saturating_add(1) {
            self.over_since = None;
        }
        if pressure_figures(figures).is_some_and(|f| f.used > f.target()) {
            self.over_since.get_or_insert(frame);
        } else {
            self.over_since = None;
        }
        self.frame = frame;
        self.figures = figures;
    }

    fn demote_due(&self, pending: u64, force: bool) -> bool {
        let Some(f) = pressure_figures(self.figures) else { return false };
        let sustained = self.over_since.is_some_and(|first| self.frame.saturating_sub(first) >= 2);
        (force || f.budget < SHARE_UNDER)
            && (f.used >= f.budget || sustained)
            && f.used.saturating_sub(pending) > f.target().saturating_sub(128 << 20)
    }

    fn room(&self, f: Figures) -> u64 {
        static RESERVE: std::sync::LazyLock<Option<u64>> = std::sync::LazyLock::new(|| {
            std::env::var("LARP_COPY_ADMIT_RESERVE_MB").ok()?.trim().parse::<u64>().ok()
                .map(|mib| mib.saturating_mul(1 << 20))
        });
        let upscaler = upscaler_on() || (*RESERVE != Some(0) && crate::xefg::presents());
        let cap = copy_placement_cap(f.budget, upscaler, *RESERVE);
        let slabs = crate::ownedslab::reserved().saturating_sub(self.slabs);
        cap.saturating_sub(f.used).saturating_sub(self.placed).saturating_sub(slabs)
    }
}

/// Keep the placement reserve separate from texture pressure and compaction.
/// An explicit zero restores the original cap, including its RR/FG allowance.
fn copy_placement_cap(budget: u64, upscaler: bool, reserve: Option<u64>) -> u64 {
    let room = match reserve {
        Some(0) => return placement_cap(budget, upscaler),
        Some(bytes) => bytes,
        None if budget >= SHARE_UNDER => 0,
        None if upscaler => 768 << 20,
        None => 512 << 20,
    };
    (budget / 10 * 8).saturating_sub(room).max(budget / 2)
}

/// Nonblocking recheck for the shadow owner. The caller owns the mode
/// switch and supplies bytes already scheduled for release.
#[allow(dead_code)]
pub(crate) fn demote_due(pending: u64, force: bool) -> bool {
    LOOK.try_lock().is_ok_and(|l| {
        l.frame == crate::frame::current() && l.at.is_some_and(|at| at.elapsed() < HELD) && l.demote_due(pending, force)
    })
}

/// Arm the promotion cooldown after publishing a cold mirror demotion.
#[allow(dead_code)]
pub(crate) fn note_demotion(frame: u64) {
    placeline::COOLDOWN_UNTIL.fetch_max(frame.saturating_add(600), Relaxed);
}

/// What the copies leave on a card under [`SHARE_UNDER`] for Ray
/// Reconstruction or frame generation, past the fifth: their own targets
/// and input copies, and what NGX and Streamline make for themselves, which
/// no pool names. An estimate, not a measurement: at a 1440p render the
/// guides are about 100 MB and frame generation's input copies 30 to 45 MB
/// a frame held, and the runtimes' own share is not reported.
const UPSCALER_ROOM: u64 = 512 << 20;

/// The legacy placement limit, still used for texture compaction: four
/// fifths of the budget, less [`UPSCALER_ROOM`] on a card under
/// [`SHARE_UNDER`] with Ray Reconstruction or frame generation on. A copy
/// past it is placed in the PC's memory, which costs reads over the bus;
/// past the budget the system pages and the device is removed.
fn placement_cap(budget: u64, upscaler: bool) -> u64 {
    let cap = budget / 10 * 8;
    if upscaler && budget < SHARE_UNDER { cap.saturating_sub(UPSCALER_ROOM) } else { cap }
}

/// Whether Ray Reconstruction or frame generation is on, so takes card
/// memory of its own ([`placement_cap`]).
fn upscaler_on() -> bool {
    crate::rr::ready() || crate::dlssfg::generated_each() > 0
}

/// Start checking for stranded texture memory once sampled use passes the
/// legacy placement cap, or sooner if the card is within 256 MiB of its target.
/// A copy can still spill earlier because [`may_place`] also counts the
/// request and placements since the sample. Adapted from Arkenoz's VODKA #1008.
pub(crate) fn compaction_threshold(f: Figures) -> u64 {
    compaction_threshold_for(f, upscaler_on())
}

pub(crate) fn compaction_threshold_for(f: Figures, upscaler: bool) -> u64 {
    f.target().saturating_sub(256 << 20).min(placement_cap(f.budget, upscaler))
}

fn placement_room() -> u64 {
    let mut look = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    refresh_look(&mut look);
    look.figures.map_or(0, |f| look.room(f))
}

/// Whether the host copies of the title's alias pool share memory as the
/// title's resources share pages (`crate::poolheap`): on a card whose
/// budget is under [`SHARE_UNDER`]. Sharing saves memory and nothing else,
/// so a card with room keeps a host copy of its own for each resource.
/// `LARP_ALIAS_SHARE=1` or `0` says it for the run, whatever the card.
pub(crate) fn share_pool() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| match std::env::var("LARP_ALIAS_SHARE").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        });
    // By the first figures there are, and then for the run: the budget
    // moves while the title runs, and a pool laid out is not taken apart.
    static BY_BUDGET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_BUDGET.get() {
        Some(&share) => share,
        None => figures().is_some_and(|f| *BY_BUDGET.get_or_init(|| f.budget < SHARE_UNDER)),
    })
}

/// Whether the card's budget is under [`SHARE_UNDER`] (e.g. 8 GB GPUs),
/// independent of `LARP_ALIAS_SHARE`: used to pick smaller streamed-texture
/// pool blocks to curb heap slack and WDDM paging near the VRAM budget.
pub(crate) fn tight_budget() -> bool {
    static TIGHT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    match TIGHT.get() {
        Some(&tight) => tight,
        None => figures().is_some_and(|f| *TIGHT.get_or_init(|| f.budget < SHARE_UNDER)),
    }
}

/// The budget under which the alias pool's host copies share memory
/// ([`share_pool`]) and tight-budget trims apply: covers up to 12 GB cards
/// (whose DXGI budget is ~10.4–11.5 GiB).
const SHARE_UNDER: u64 = 12 << 30;

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes.
pub(crate) const KEPT_DROPPED: usize = 2;
pub(crate) const KEPT_DROPPED_BYTES: usize = 3;
/// Textures placed in a heap made past the target (no room in the heaps
/// there were), and textures larger than a heap, given one of their own.
pub(crate) const PAST_TARGET: usize = 4;
pub(crate) const OWN_HEAP: usize = 5;
/// Streamed textures placed; those of them placed on 4 KiB, and the bytes
/// that took less than the default alignment would have
/// (`crate::texheap`).
pub(crate) const PLACED: usize = 6;
pub(crate) const PLACED_SMALL: usize = 7;
pub(crate) const PLACED_SMALL_SAVED: usize = 8;
const COUNTS: usize = 9;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// The budget's part of the account's line (`crate::hostmem` `line`), with
/// `kept` bytes of kept textures and the account `a`; the counts are since
/// the last call.
pub(crate) fn line(a: &crate::hostmem::Account, kept: u64) -> String {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].swap(0, Relaxed));
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else {
        return "; the card's budget: the system reports no figures, so nothing is bounded".to_owned();
    };
    let mut by = [0u64; CLASSES.len()];
    for (pool, bytes) in a.largest(crate::hostmem::Place::Card) {
        by[class(pool) as usize] += bytes;
    }
    // The kept textures are the streamed pool's cache; the heaps' free
    // space is nobody's.
    let kept = kept.min(by[Class::TitleDemand as usize]);
    by[Class::TitleDemand as usize] -= kept;
    by[Class::Cache as usize] += kept + a.free[crate::hostmem::Place::Card as usize];
    let named: u64 = by.iter().sum();
    by[Class::Required as usize] += f.used.saturating_sub(named);
    let classes = CLASSES.iter().map(|&(class, name)| format!("{name} {}", mb(by[class as usize]))).collect::<Vec<_>>().join(", ");
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all]| {
        let taken = crate::texheap::bytes().map_or(0, |[_, taken]| taken.saturating_sub(all.saturating_sub(pooled)));
        let [moved, moved_bytes, dropped, no_room] = crate::mips::compacted();
        format!(
            "; the streamed textures' heaps: {blocks} blocks ({} MB pooled, {} MB of them taken), {} MB in heaps of one \
             texture; compacted since the start: {moved} textures moved ({} MB), {dropped} kept ones dropped from \
             sparse heaps, {no_room} moves with no room",
            mb(pooled),
            mb(taken),
            mb(all.saturating_sub(pooled)),
            mb(moved_bytes)
        )
    });
    format!(
        "; the card's budget: target {} of a budget of {}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; since the last line: {} of {} looks over the target, {} kept textures dropped for \
         it ({} MB), {} textures placed in a heap made past it, {} given a heap of their own; of {} streamed textures \
         placed {} on 4 KiB, {} MB less than at 64 KiB",
        mb(f.target()),
        mb(f.budget),
        if f.budget < f.system { " (--card-budget)" } else { "" },
        if f.used > f.target() { "over" } else { "under" },
        mb(f.used.abs_diff(f.target())),
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
    )
}

#[cfg(test)]
mod tests;
