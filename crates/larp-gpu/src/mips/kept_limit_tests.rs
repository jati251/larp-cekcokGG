use super::{AtomicU64, CompactionMode, Mips, Relaxed, RwLock, compaction_mode, compaction_pressure, kept_limit, try_trim};
use crate::cardmem::{Figures, compaction_threshold_for};

#[test]
fn contended_trim_leaves_the_frame_available_for_a_split_submission() {
    let mips = RwLock::new(Some(Mips::default()));
    let last = AtomicU64::new(10);
    let worker = mips.write().unwrap();
    assert!(!try_trim(&mips, &last, 11));
    assert_eq!(last.load(Relaxed), 10);
    drop(worker);
    assert!(try_trim(&mips, &last, 11));
    assert!(!try_trim(&mips, &last, 11));
    assert!(try_trim(&mips, &last, 12));
}

#[test]
fn heap_scans_require_pressure_or_an_explicit_override() {
    assert_eq!(compaction_mode(None), CompactionMode::Worker);
    for value in [" WoRkEr ", "unknown"] {
        assert_eq!(compaction_mode(Some(value)), CompactionMode::Worker);
    }
    for value in ["1", " SyNc "] {
        assert_eq!(compaction_mode(Some(value)), CompactionMode::UnderPressure);
    }
    assert_eq!(compaction_mode(Some("0")), CompactionMode::Off);
    assert_eq!(compaction_mode(Some(" Off ")), CompactionMode::Off);
    assert_eq!(compaction_mode(Some(" Always ")), CompactionMode::Always);
    assert_eq!(compaction_pressure(None, false), None);
    assert_eq!(compaction_pressure(None, true), Some(false));
    let invalid = Figures { budget: 0, system: 0, used: 4 << 30 };
    assert_eq!(compaction_pressure(Some((invalid, 0)), false), None);
    assert_eq!(compaction_pressure(Some((invalid, 0)), true), Some(false));
    let f = Figures { budget: 16 << 30, system: 16 << 30, used: 8 << 30 };
    let threshold = compaction_threshold_for(f, false);
    assert_eq!(compaction_pressure(Some((f, threshold)), false), None);
    assert_eq!(compaction_pressure(Some((f, threshold)), true), Some(false));
    let busy = Figures { used: 13 << 30, ..f };
    assert_eq!(compaction_pressure(Some((busy, threshold)), false), Some(false));
}

#[test]
fn compaction_needs_both_movable_slack_and_compatible_destinations() {
    use super::movable_pools;
    const B: u64 = 32 << 20;
    assert!(!movable_pools(8 * B, 4 * B, B, 0, true));
    assert!(!movable_pools(8 * B, 6 * B, B, B, true));
    assert!(!movable_pools(40 * B, 37 * B, B, B, false));
    assert!(movable_pools(40 * B, 37 * B, B, B, true));
    assert!(movable_pools(8 * B, 4 * B, B, B, false));
}

#[test]
fn compaction_wakes_past_the_placement_cap_but_still_requires_fragmentation() {
    const B: u64 = 32 << 20;
    let budget = 71 * (1 << 30) / 10;
    let f = Figures { budget, system: budget, used: 0 };
    let scan = |used, upscaler| {
        compaction_pressure(Some((Figures { used, ..f }, compaction_threshold_for(f, upscaler))), false)
    };
    for upscaler in [false, true] {
        let cap = compaction_threshold_for(f, upscaler);
        assert_eq!(scan(cap, upscaler), None);
        let over = scan(cap + 1, upscaler).unwrap();
        assert!(!over);
        assert!(!crate::texheap::compaction_wanted(40 * B, 37 * B, B, over));
        assert!(crate::texheap::compaction_wanted(40 * B, 30 * B, B, over));
    }
    assert_eq!(scan(compaction_threshold_for(f, true) + 1, false), None);
    assert_eq!(scan(f.target(), false), Some(false));
    let over = scan(f.target() + 1, false).unwrap();
    assert!(over);
    assert!(crate::texheap::compaction_wanted(40 * B, 37 * B, B, over));
}

#[test]
fn the_mip_ceiling_scales_with_the_target_and_honours_explicit_limits() {
    assert_eq!(kept_limit(0, None), 96 << 20);
    assert_eq!(kept_limit(5400 << 20, None), 150 << 20);
    assert_eq!(kept_limit(u64::MAX, None), 192 << 20);
    assert_eq!(kept_limit(7680 << 20, Some(0)), 0);
    assert_eq!(kept_limit(7680 << 20, Some(1024 << 20)), 1024 << 20);
}
