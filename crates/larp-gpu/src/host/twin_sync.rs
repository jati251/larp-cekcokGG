//! Prelude batching, twin depth/colour sync tracking, and send-group planning.

use std::sync::OnceLock;

use super::{GPU_BARRIERS, GPU_COMMANDS, GPU_TWIN_SYNCED, Repeat};

pub(super) enum PreludeWork<T> {
    Sync,
    Fills(Vec<T>),
    TitleBarriers(Vec<crate::barriers::Batch>),
}

/// Keep a lone barrier recording intact. Only look ahead for a merge if
/// there is no open tail or pending work and this fence group continues.
pub(super) fn can_fold_here(
    has_title_tail: bool,
    has_prelude: bool,
    write_mark: bool,
    next: impl FnOnce() -> Option<(u8, Repeat, bool)>,
) -> bool {
    has_title_tail
        || has_prelude
        || (!write_mark
            && next().is_some_and(|(work, repeat, fills)| {
                work == GPU_BARRIERS || (repeat.again && repeat.syncs) || fills
            }))
}

pub(super) fn can_append_prelude(unique: bool, write_mark: bool, separate: bool) -> bool {
    unique && !write_mark && !separate
}

pub(super) fn share_trailing_prelude(has_title_tail: bool, has_prelude: bool, enabled: bool) -> bool {
    enabled && has_prelude && !has_title_tail
}

#[inline(always)]
pub(super) fn work_after_command(work: u8, preserves_twin: impl FnOnce() -> bool) -> u8 {
    if work == GPU_TWIN_SYNCED && preserves_twin() {
        GPU_TWIN_SYNCED
    } else {
        GPU_COMMANDS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TwinSync {
    pub(super) depth: usize,
    pub(super) colour: usize,
    pub(super) mips: [u32; 2],
    pub(super) slices: [u32; 2],
}

impl TwinSync {
    pub(super) fn for_copy(
        depth: usize,
        colour: usize,
        sub: [u32; 6],
        shape: [u32; 3],
        has_plane_pass: bool,
    ) -> Option<Self> {
        // Where there is also a depth plane pass, equality of the copied
        // stencil plane says nothing about the depth plane.
        let [mips, slices, planes] = shape;
        if has_plane_pass || mips == 0 || slices == 0 {
            return None;
        }
        let [first_mip, mip_count, first_slice, slice_count, first_plane, plane_count] = sub;
        let (mips, slices) = if sub == crate::barriers::WHOLE {
            ([0, mips], [0, slices])
        } else if planes != 1 {
            return None;
        } else if mip_count == 0 {
            // With NumMipLevels zero, the first field is a flat index.
            let (mip, slice) = (first_mip % mips, first_mip / mips);
            if slice >= slices {
                return None;
            }
            ([mip, mip + 1], [slice, slice + 1])
        } else {
            let end_mip = first_mip.checked_add(mip_count)?;
            let end_slice = first_slice.checked_add(slice_count)?;
            if end_mip > mips || end_slice > slices || slice_count == 0 || first_plane != 0 || plane_count != 1 {
                return None;
            }
            ([first_mip, end_mip], [first_slice, end_slice])
        };
        Some(Self { depth, colour, mips, slices })
    }

    pub(super) fn covers(self, next: Self) -> bool {
        self.depth == next.depth
            && self.colour == next.colour
            && self.mips[0] <= next.mips[0]
            && next.mips[1] <= self.mips[1]
            && self.slices[0] <= next.slices[0]
            && next.slices[1] <= self.slices[1]
    }

    // A copy makes both sides equal, independent of its direction.
    // Grow that proof only by a single adjacent or overlapping strip.
    // A hole, an L shape or two uncovered ends requires the original copy.
    pub(super) fn extend(self, next: Self) -> Option<(Self, [u32; 6])> {
        if self.depth != next.depth || self.colour != next.colour {
            return None;
        }
        let mut union = self;
        let mut strip = next;
        let (old, new, span, needed) = if self.mips == next.mips {
            (self.slices, next.slices, &mut union.slices, &mut strip.slices)
        } else if self.slices == next.slices {
            (self.mips, next.mips, &mut union.mips, &mut strip.mips)
        } else {
            return None;
        };
        if old[0] <= new[0] && new[0] <= old[1] && old[1] < new[1] {
            span[1] = new[1];
            needed[0] = old[1];
        } else if new[0] < old[0] && old[0] <= new[1] && new[1] <= old[1] {
            span[0] = new[0];
            needed[1] = old[0];
        } else {
            return None;
        }
        let [m, end_m] = strip.mips;
        let [s, end_s] = strip.slices;
        Some((union, [m, end_m - m, s, end_s - s, 0, 1]))
    }

    pub(super) fn is_whole(self, [mips, slices, planes]: [u32; 3]) -> bool {
        planes == 1 && self.mips == [0, mips] && self.slices == [0, slices]
    }
}

/// `LARP_TWIN_VERSIONING` (default on): multi-pair depth/twin sync tracking
/// and per-resource invalidation so unrelated writes and buffer-only compute
/// dispatches do not force redundant 4K depth/twin copies.
pub(crate) fn twin_versioning() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::perf_flags::opt_flag("LARP_TWIN_VERSIONING"))
}

/// Allow a wholly empty padded SRV to use the shared zero buffer.
pub(crate) fn shadow_pad_elide() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::perf_flags::opt_flag("LARP_SHADOW_PAD_ELIDE"))
}

/// Tracks up to 8 simultaneously synchronized `(depth, colour)` pairs on a
/// single command list (`LARP_TWIN_VERSIONING`).
#[derive(Default, Debug, Clone)]
pub(super) struct TwinSyncTracker {
    pub(super) entries: Vec<TwinSync>,
}

impl TwinSyncTracker {
    const CAP: usize = 8;

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn covers(&self, next: TwinSync) -> bool {
        self.entries.iter().any(|e| e.covers(next))
    }

    pub(super) fn extend(&self, next: TwinSync) -> Option<(TwinSync, [u32; 6])> {
        self.entries.iter().find_map(|e| e.extend(next))
    }

    pub(super) fn record(&mut self, entry: TwinSync) {
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find(|e| e.depth == entry.depth && e.colour == entry.colour)
        {
            *slot = entry;
            return;
        }
        if self.entries.len() >= Self::CAP {
            self.entries.remove(0);
        }
        self.entries.push(entry);
    }

    /// Called only while synchronized. The caller clears the tracker when
    /// this returns false, just as it does for an arbitrary GPU command.
    pub(super) fn retain_after_write(&mut self, dest: usize, versioned: bool) -> bool {
        if !versioned {
            return false;
        }
        self.invalidate_resource(dest);
        !self.is_empty()
    }

    pub(super) fn invalidate_resource(&mut self, raw: usize) {
        self.entries.retain(|e| e.depth != raw && e.colour != raw);
    }
}

pub(super) fn plane_range(sub: [u32; 6], [mips, slices, planes]: [u32; 3]) -> Option<[u32; 6]> {
    let stride = mips.checked_mul(slices)?;
    if stride == 0 || planes == 0 {
        return None;
    }
    if sub == crate::barriers::WHOLE {
        return Some([0, mips, 0, slices, 0, planes]);
    }
    if sub[1] == 0 {
        let index = sub[0];
        return (index / stride < planes).then_some([
            index % mips,
            1,
            index % stride / mips,
            1,
            index / stride,
            1,
        ]);
    }
    for (range, end) in sub.chunks_exact(2).zip([mips, slices, planes]) {
        if range[1] == 0 || range[0].checked_add(range[1])? > end {
            return None;
        }
    }
    Some(sub)
}

pub(super) fn queue_barriers<T>(work: &mut Vec<PreludeWork<T>>, batches: Vec<crate::barriers::Batch>) {
    let mut previous_full = ends_in_full_wait(work);
    let keep = |batch: &crate::barriers::Batch| {
        let full = batch.full();
        !(std::mem::replace(&mut previous_full, full) && full)
    };
    if let Some(PreludeWork::TitleBarriers(queued)) = work.last_mut() {
        queued.extend(batches.into_iter().filter(keep));
    } else {
        let mut batches = batches;
        batches.retain(keep);
        if !batches.is_empty() {
            work.push(PreludeWork::TitleBarriers(batches));
        }
    }
}

pub(super) fn ends_in_full_wait<T>(work: &[PreludeWork<T>]) -> bool {
    match work.last() {
        Some(PreludeWork::Sync) => true,
        Some(PreludeWork::TitleBarriers(batches)) => batches.last().is_some_and(crate::barriers::Batch::full),
        _ => false,
    }
}

/// Join neighboring copies or consecutive full waits within a group. A
/// full wait between copies stays in that order on the shared list.
pub(super) fn queue_prelude<T>(work: &mut Vec<PreludeWork<T>>, sync: bool, mut fills: Vec<T>) {
    if sync && !ends_in_full_wait(work) {
        work.push(PreludeWork::Sync);
    }
    if !fills.is_empty() {
        if let Some(PreludeWork::Fills(queued)) = work.last_mut() {
            queued.append(&mut fills);
        } else {
            work.push(PreludeWork::Fills(fills));
        }
    }
}

/// A compare shares the open copy-back list when there is one.
pub(super) fn new_tail_list_if_needed<T>(has_copybacks: bool, make: impl FnOnce() -> T) -> Option<T> {
    (!has_copybacks).then(make)
}

/// Action for one group boundary in [`super::Host::send_groups`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum GroupAction {
    /// Submit `lists[start..end]` and signal a fresh fence value.
    ExecuteAndSignal(usize, usize),
    /// No lists ran since the previous group boundary: reuse its fence mark.
    ReusePreviousMark,
    /// Leading empty boundary before any list ran: signal the queue as-is.
    SignalEmpty,
}

/// Plans `ExecuteCommandLists` slices and fence signals for `ends`, avoiding
/// redundant `Signal` calls when skipped no-op lists collapse adjacent write
/// boundaries onto the same `lists` index.
pub(super) fn plan_group_actions(ends: &[usize]) -> impl Iterator<Item = GroupAction> + '_ {
    let mut start = 0;
    ends.iter().enumerate().map(move |(group, &end)| {
        if start != end {
            let action = GroupAction::ExecuteAndSignal(start, end);
            start = end;
            action
        } else if group != 0 {
            GroupAction::ReusePreviousMark
        } else {
            GroupAction::SignalEmpty
        }
    })
}
