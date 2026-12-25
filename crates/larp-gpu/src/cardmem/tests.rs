use super::*;

const GIB: u64 = 1 << 30;
/// A Series S-like budget: what the system gives an 8 GB card.
const EIGHT_GB_BUDGET: u64 = 71 * GIB / 10;

#[test]
fn zero_budget_skips_pressure_sampling_but_keeps_refusals() {
    let invalid = Figures { budget: 0, system: 0, used: 4 * GIB };
    let sample = pressure_figures(Some(invalid));
    assert!(sample.is_none());
    assert_eq!(shortage(7, 2, GIB, sample.map(|f| f.target())), 7);
    let valid = Figures { budget: 3 * GIB, system: 3 * GIB, ..invalid };
    assert!(pressure_figures(Some(valid)).is_some_and(|f| f.used > f.target()));
}

#[test]
fn growth_counts_copies_since_sample() {
    assert!(fits_growth(100, 70, 10, 15, 0, 5));
    assert!(!fits_growth(100, 70, 10, 15, 0, 6));
    assert!(fits_growth(100, 70, 0, 15, 0, 6));
    assert!(!fits_growth(u64::MAX, u64::MAX, 1, 0, 0, 1));
}

#[test]
fn heap_growth_check_counts_copies_admitted_since_the_look() {
    let f = Figures { budget: 8 * GIB, system: 8 * GIB, used: 6 * GIB };
    let room = f.target() - f.used;
    // 64 MiB of heap growth since the look, and copies admitted since.
    let grown = 64 << 20;
    let at_look = GIB;
    let heaps = Some(at_look + grown);
    let mut l = Look { figures: Some(f), heaps: at_look, ..Look::default() };
    assert!(may_grow_after(l, heaps, 0, room - grown));
    l.placed = 1;
    assert!(!may_grow_after(l, heaps, 0, room - grown));
    assert!(may_grow_after(l, heaps, 0, room - grown - 1));
    assert!(may_grow_after(Look::default(), heaps, u64::MAX, u64::MAX));
}

#[test]
fn slab_growth_and_in_flight_capacity_are_priced_once() {
    let slab = 16 << 20;
    let mut f = Figures { budget: 8 * GIB, system: 8 * GIB, used: 0 };
    f.used = f.target() - slab - 3;
    let l = Look { figures: Some(f), slabs: GIB, heaps: GIB, placed: 1, ..Look::default() };
    assert!(may_grow_after(l, Some(GIB + 2), GIB, slab));
    assert!(!may_grow_after(l, Some(GIB + 2), GIB + slab, slab));
    assert!(may_grow_after(l, Some(GIB + 2), GIB + slab, 0));
    assert!(!may_grow_after(l, Some(GIB + 2), GIB + slab, 1));
    assert!(may_grow_after(l, Some(GIB + 2), 0, slab));
}

#[cfg(windows)]
#[test]
fn summary_samples_process_and_system_memory() {
    let [ram, committed, ram_free, commit_free] = host_memory_mb();
    assert!(ram.is_some_and(|mb| mb > 0));
    assert!(committed.is_some());
    assert!(ram_free.is_some());
    assert!(commit_free.is_some());
}

#[test]
fn budget_window_pairs_each_use_with_its_effective_budget_and_resets_after_reporting() {
    let mut window = BudgetWindow::EMPTY;
    let f = Figures { budget: 7 * GIB, system: 8 * GIB, used: 7 * GIB - (16 << 20) };
    assert!(window.observe(1, Some(f), 2).is_none());
    assert_eq!(window.min_headroom_mb, Some(16));
    let capped = Figures { budget: 5 * GIB, used: 5 * GIB, ..f };
    assert!(window.observe(2, Some(capped), 0).is_none());
    assert_eq!(window.min_headroom_mb, Some(0));
    assert!(window.observe(3, Some(Figures { used: capped.used + 1, ..capped }), 4).is_none());
    let recovered = Figures { used: f.target(), ..f };
    let (last, report) = window.observe(SUMMARY_FRAMES, Some(recovered), 1).unwrap();
    assert_eq!(last.used, f.target());
    assert_eq!(report.min_headroom_mb, Some(-1));
    assert_eq!((report.samples, report.over_target, report.at_budget, report.refused), (4, 3, 2, 7));
    assert_eq!(window, BudgetWindow::EMPTY);
    let (_, next) = window.observe(2 * SUMMARY_FRAMES, Some(f), 0).unwrap();
    assert_eq!((next.samples, next.min_headroom_mb, next.refused), (1, Some(16), 0));
}

#[test]
fn budget_window_retains_refusals_and_prior_samples_until_a_valid_summary() {
    let mut window = BudgetWindow::EMPTY;
    let f = Figures { budget: 7 * GIB, system: 8 * GIB, used: 7 * GIB + 1 };
    assert!(window.observe(1, Some(f), 0).is_none());
    assert!(window.observe(SUMMARY_FRAMES, None, 12).is_none());
    assert!(window.observe(2 * SUMMARY_FRAMES, Some(Figures { budget: 0, ..f }), 3).is_none());
    let (_, report) = window.observe(3 * SUMMARY_FRAMES, Some(Figures { used: 0, ..f }), 0).unwrap();
    assert_eq!((report.samples, report.over_target, report.at_budget, report.refused), (2, 1, 1, 15));
    assert_eq!(report.min_headroom_mb, Some(-1));
}

#[test]
fn an_eight_gb_card_keeps_room_for_the_upscaler_and_frame_generation() {
    let plain = placement_cap(EIGHT_GB_BUDGET, false);
    let upscaled = placement_cap(EIGHT_GB_BUDGET, true);
    assert_eq!(plain, EIGHT_GB_BUDGET / 10 * 8, "with neither on, as before");
    assert_eq!(plain - upscaled, UPSCALER_ROOM);
    assert_eq!(copy_placement_cap(EIGHT_GB_BUDGET, true, Some(0)), upscaled);
    assert_eq!(copy_placement_cap(EIGHT_GB_BUDGET, false, Some(0)), plain);
}

#[test]
fn demotion_needs_consecutive_samples_and_stops_at_projected_headroom() {
    let mut l = Look::default();
    let mut f = Figures { budget: 6 * GIB, system: 6 * GIB, used: 0 };
    f.used = f.target() + 1;
    for frame in [1, 1, 2, 4, 5] {
        l.record(frame, Some(f));
        assert!(!l.demote_due(0, false));
    }
    l.record(6, Some(f));
    assert!(l.demote_due(128 << 20, false));
    assert!(!l.demote_due((128 << 20) + 1, false));
    l.record(7, None);
    assert!(!l.demote_due(0, true));
    l.record(8, Some(Figures { used: f.budget, ..f }));
    assert!(l.demote_due(0, false));
    l.record(9, Some(Figures { used: SHARE_UNDER, budget: SHARE_UNDER, ..f }));
    assert!(!l.demote_due(0, false));
    assert!(l.demote_due(0, true));
    l.record(10, Some(Figures { budget: 0, ..f }));
    assert!(!l.demote_due(0, true));
}

#[test]
fn tight_copy_reserve_does_not_move_pressure_or_compaction() {
    for budget in [5226 << 20, 7064 << 20, SHARE_UNDER, 11500 << 20] {
        let f = Figures { budget, system: budget, used: 0 };
        let base = budget / 10 * 8;
        for upscaler in [false, true] {
            let tight = budget < SHARE_UNDER;
            let reserve = if !tight { 0 } else if upscaler { 768 << 20 } else { 512 << 20 };
            let legacy = base - if tight && upscaler { UPSCALER_ROOM } else { 0 };
            assert_eq!(copy_placement_cap(budget, upscaler, None), base - reserve);
            assert_eq!(copy_placement_cap(budget, upscaler, Some(0)), legacy);
            assert_eq!(copy_placement_cap(budget, upscaler, Some(u64::MAX)), budget / 2);
            assert_eq!(copy_placement_cap(budget, upscaler, Some(1 << 20)), base - (1 << 20));
            assert_eq!(compaction_threshold_for(f, upscaler), legacy);
            assert_eq!(f.target(), budget - budget / 32);
        }
    }
    assert_eq!(copy_placement_cap(GIB, true, None), GIB / 2);
}

#[test]
fn cards_with_room_place_as_before_with_the_upscaler_on() {
    for budget in [SHARE_UNDER, 15 * GIB, 16 * GIB, 22 * GIB, 24 * GIB] {
        assert_eq!(placement_cap(budget, true), budget / 10 * 8, "budget {} MB", budget >> 20);
        assert_eq!(placement_cap(budget, false), budget / 10 * 8);
    }
}

#[test]
fn the_target_is_unchanged_by_the_upscaler_room() {
    // (LarpCity PR #5691: the margin is a thirty-second now.)
    let f = Figures { budget: EIGHT_GB_BUDGET, system: EIGHT_GB_BUDGET, used: 0 };
    assert_eq!(f.target(), EIGHT_GB_BUDGET - EIGHT_GB_BUDGET / 32);
}

#[test]
fn compaction_threshold_aligns_with_placement_cap() {
    let card = |budget| Figures { budget, system: budget, used: 0 };
    let f = card(EIGHT_GB_BUDGET);
    let plain = compaction_threshold_for(f, false);
    assert_eq!(plain, placement_cap(f.budget, false));
    assert!(plain < f.target() - (256 << 20));
    assert_eq!(compaction_threshold_for(f, true), plain - UPSCALER_ROOM);
    for budget in [SHARE_UNDER, 16 * GIB] {
        assert_eq!(compaction_threshold_for(card(budget), true), placement_cap(budget, false));
    }
    // On a small budget the existing target margin can be tighter.
    let tiny = card(2 * GIB);
    assert_eq!(compaction_threshold_for(tiny, false), tiny.target() - (256 << 20));
    assert_eq!(compaction_threshold_for(card(256 << 20), false), 0);
}

// LarpCity PR #5691: the streaming pressure.
const PRESSED: Sample = Sample { refused: 1000, pool_milli: 1000, card_floor: 0 };
const CALM: Sample = Sample { refused: 0, pool_milli: 700, card_floor: 0 };
const OVER_TARGET: Sample = Sample { card_floor: CARD_OVER_MOST, ..CALM };

fn run(p: &mut Pressure, s: Sample, frames: u32) -> Vec<u32> {
    (0..frames).filter_map(|_| p.step(s)).collect()
}

#[test]
fn far_bands_are_thinned_first_and_the_nearest_last() {
    for level in 0..=MOST_PRESSURE {
        for band in 0..3 {
            assert!(adaptive_drop(level, band) >= adaptive_drop(level, band + 1), "level {level} band {band}");
        }
        if level < MOST_PRESSURE {
            for band in 0..=3 {
                assert!(adaptive_drop(level, band) <= adaptive_drop(level + 1, band));
            }
        }
    }
    assert_eq!((0..=3).map(|b| adaptive_drop(0, b)).collect::<Vec<_>>(), [0, 0, 0, 0]);
    assert_eq!((0..=3).map(|b| adaptive_drop(1, b)).collect::<Vec<_>>(), [1, 1, 0, 0]);
    assert_eq!((0..=3).map(|b| adaptive_drop(2, b)).collect::<Vec<_>>(), [1, 1, 1, 0]);
    assert_eq!((0..=3).map(|b| adaptive_drop(3, b)).collect::<Vec<_>>(), [2, 2, 1, 1]);
    assert_eq!((0..=3).map(|b| adaptive_drop(MOST_PRESSURE, b)).collect::<Vec<_>>(), [2, 2, 2, 2]);
}

#[test]
fn a_card_with_room_is_never_thinned() {
    let mut p = Pressure::default();
    assert!(run(&mut p, CALM, 10_000).is_empty());
    assert!(run(&mut p, Sample { pool_milli: 950, ..CALM }, 10_000).is_empty());
    assert_eq!(p.level, 0);
}

#[test]
fn budget_growth_prevents_thinning_until_the_pool_stops_growing() {
    let mut p = Pressure::default();
    let mut budget = 3977 << 20;
    for _ in 0..RAISE_FRAMES * MOST_PRESSURE {
        let next = budget + (32 << 20);
        let refused = shortage(102, 0, budget, Some(next));
        assert_eq!(p.step(Sample { refused, ..PRESSED }), None);
        budget = next;
    }
    assert_eq!(p.level, 0);
    let refused = shortage(102, 0, budget, None);
    assert_eq!(run(&mut p, Sample { refused, ..PRESSED }, RAISE_FRAMES), [1]);
    assert_eq!(shortage(102, 0, budget, Some(budget)), 102);
    assert_eq!(shortage(102, 0, budget, Some(budget - 1)), 102);
}

#[test]
fn a_space_refusal_is_counted_once_across_growing_and_steady_frames() {
    for grows_first in [true, false] {
        let mut seen = Refusals::default();
        for delayed in [false, true] {
            let mut charges = 0;
            for i in 0..2 {
                let grows = grows_first == (i == 0);
                let budget = seen.budget + u64::from(grows);
                let space = seen.space + u64::from(delayed == (i == 1));
                let d = seen.sample(budget, space);
                let next = (d.budget > 0).then_some(2);
                charges += shortage(d.budget + d.space, d.space, 1, next);
            }
            assert_eq!(charges, 1);
        }
    }
}

#[test]
fn pool_growth_does_not_hide_arena_or_card_pressure() {
    let mut p = Pressure::default();
    let mixed = shortage(102, 2, 4 * GIB, Some(4 * GIB + (32 << 20)));
    assert_eq!(mixed, 2);
    assert_eq!(run(&mut p, Sample { refused: mixed, ..PRESSED }, RAISE_FRAMES), [1]);
    let covered = shortage(102, 0, 4 * GIB, Some(4 * GIB + (32 << 20)));
    let over = Sample { refused: covered, card_floor: CARD_OVER_MOST, ..PRESSED };
    assert_eq!(run(&mut p, over, RAISE_FRAMES * MOST_PRESSURE), [CARD_OVER_MOST]);
}

#[test]
fn refusals_raise_fast_and_calm_lowers_slowly() {
    let mut p = Pressure::default();
    assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * MOST_PRESSURE), [1, 2, 3, 4]);
    // Held at the most.
    assert!(run(&mut p, PRESSED, 1000).is_empty());
    // A full pool that takes what it asks for holds the level.
    assert!(run(&mut p, Sample { pool_milli: 990, ..CALM }, 10_000).is_empty());
    assert_eq!(run(&mut p, CALM, LOWER_FRAMES - 1), Vec::<u32>::new());
    assert_eq!(run(&mut p, CALM, 1), [3]);
    // The card past its target presses as refusals do.
    let mut q = Pressure::default();
    assert_eq!(run(&mut q, OVER_TARGET, RAISE_FRAMES), [1]);
}

#[test]
fn a_small_cards_target_leaves_a_thirty_second_of_its_budget() {
    let f = |budget: u64| Figures { budget, system: budget, used: 0 };
    // A 6 GB laptop's budget: 5226 MB, the target 163 MB under it.
    assert_eq!(f(5226 << 20).target() >> 20, 5226 - 5226 / 32 - 1);
    // A small budget keeps the least margin.
    assert_eq!(f(4096 << 20).target(), (4096 - 160) << 20);
    // A large one a thirty-second.
    assert_eq!(f(16 << 30).target(), (16 << 30) - (512 << 20));
}

#[test]
fn the_card_past_its_target_thins_far_bands_only_and_holds() {
    let mut p = Pressure::default();
    // Raised to the card's most and held there, however long.
    assert_eq!(run(&mut p, OVER_TARGET, 100_000), (1..=CARD_OVER_MOST).collect::<Vec<_>>());
    // Refusals raise past it; the card past its target alone then
    // lowers back to its most, not below.
    let hot = Sample { refused: 5, pool_milli: 1000, ..OVER_TARGET };
    assert_eq!(run(&mut p, hot, RAISE_FRAMES * 2), [3, 4]);
    let levels = run(&mut p, OVER_TARGET, 1_000_000);
    assert_eq!(levels.last(), Some(&CARD_OVER_MOST));
    assert!(levels.iter().all(|&l| l >= CARD_OVER_MOST));
}

#[test]
fn only_usage_past_a_valid_budget_can_thin_near_bands_without_refusals() {
    for budget in [EIGHT_GB_BUDGET, 16 * GIB] {
        let f = Figures { budget, system: budget, used: 0 };
        for (used, floor) in [
            (0, 0),
            (f.target(), 0),
            (f.target() + 1, 2),
            (budget, 2),
            (budget + 1, 4),
        ] {
            assert_eq!(Figures { used, ..f }.pressure_floor(), floor);
        }
    }
    assert_eq!(Figures { budget: 0, system: 0, used: GIB }.pressure_floor(), 0);
}

#[test]
fn sustained_card_overruns_raise_to_four_then_recover_through_the_margin() {
    // #1905: both the moving DXGI budget and a lower launch cap.
    for (budget, used) in [(6629_u64, 6813_u64), (5800, 6377)] {
        let f = Figures { budget: budget << 20, system: 6629 << 20, used: used << 20 };
        let over = Sample { card_floor: f.pressure_floor(), ..CALM };
        let mut p = Pressure::default();
        for level in 1..=4 {
            assert!(run(&mut p, over, RAISE_FRAMES - 1).is_empty());
            assert_eq!(p.step(over), Some(level));
        }
        assert!(run(&mut p, over, 10_000).is_empty());
        let margin = Sample { card_floor: Figures { used: f.budget, ..f }.pressure_floor(), ..CALM };
        assert_eq!(run(&mut p, margin, LOWER_FRAMES * 3), [3, 2]);
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES * 2), [1, 0]);
    }
}

#[test]
fn brief_budget_crossings_reset_the_raise_and_recovery_timers() {
    let mut p = Pressure::default();
    assert_eq!(run(&mut p, OVER_TARGET, RAISE_FRAMES * 2), [1, 2]);
    let over = Sample { card_floor: MOST_PRESSURE, ..CALM };
    for _ in 0..10 {
        assert!(run(&mut p, over, RAISE_FRAMES - 1).is_empty());
        assert_eq!(p.step(OVER_TARGET), None);
    }
    assert_eq!(run(&mut p, over, RAISE_FRAMES * 2), [3, 4]);
    assert!(run(&mut p, OVER_TARGET, LOWER_FRAMES - 1).is_empty());
    assert_eq!(p.step(over), None);
    assert!(run(&mut p, OVER_TARGET, LOWER_FRAMES - 1).is_empty());
    assert_eq!(p.step(OVER_TARGET), Some(3));
    assert_eq!(run(&mut p, over, RAISE_FRAMES), [4]);
    assert!(run(&mut p, OVER_TARGET, LOWER_FRAMES * 2 - 1).is_empty());
    assert_eq!(p.step(OVER_TARGET), Some(3));
}

#[test]
fn a_lowering_undone_soon_after_asks_for_a_longer_calm() {
    let mut p = Pressure::default();
    run(&mut p, PRESSED, RAISE_FRAMES * 2);
    assert_eq!(p.level, 2);
    assert_eq!(run(&mut p, CALM, LOWER_FRAMES), [1]);
    // Pressed again at once: a bounce.
    assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES), [2]);
    assert_eq!(p.bounces, 1);
    assert!(run(&mut p, CALM, LOWER_FRAMES * 2 - 1).is_empty());
    assert_eq!(run(&mut p, CALM, 1), [1]);
    // Bounces are bounded.
    for _ in 0..10 {
        run(&mut p, PRESSED, RAISE_FRAMES);
        run(&mut p, CALM, LOWER_FRAMES << MOST_BOUNCES);
    }
    assert!(p.bounces <= MOST_BOUNCES);
}
