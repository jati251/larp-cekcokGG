use super::*;
use crate::cardmem::Figures;

fn fixture(policy: AliasPolicy, tiled: bool) -> (Vec<Vec<[usize; 2]>>, Vec<Vec<bool>>) {
    // The first two share all their pages. The third shares only
    // one, and the last is disjoint from all the others.
    let mut pages = vec![
        vec![[0, 1], [0, 2]],
        vec![[0, 1], [0, 2]],
        vec![[0, 2], [0, 3]],
        vec![[1, 2]],
    ];
    let mut by_page = HashMap::new();
    for (i, here) in pages.iter().enumerate() {
        for &page in here {
            by_page.entry(page).or_insert_with(Vec::new).push(i);
        }
    }
    let shares = policy.sharing(&[26, 10, 28, 28], &mut pages, &by_page, tiled);
    (pages, shares)
}

#[test]
fn tiled_opt_in_never_bypasses_hardware_requirements() {
    let tier = D3D12_TILED_RESOURCES_TIER_2.0;
    assert!(!alias_tiled(false, true, tier));
    assert!(!alias_tiled(true, false, tier));
    assert!(!alias_tiled(true, true, tier - 1));
    assert!(alias_tiled(true, true, tier));
    assert!(alias_tiled(true, true, D3D12_TILED_RESOURCES_TIER_3.0));
}

#[test]
fn water_copy_is_disjoint_in_placed_and_tiled_layouts() {
    let policy = AliasPolicy::new(None, None, None);
    assert_eq!(policy.own, [26]);
    assert!(policy.automatic);
    let p = PAGE as u64;
    let (_, placed) = fixture(policy.clone(), false);
    assert!(placed[0].iter().all(|&v| !v));
    assert!(placed.iter().all(|row| !row[0]));
    assert!(placed[1][2] && placed[2][1]);
    let sizes = [(2 * p, p), (2 * p, p), (2 * p, p), (p, p)];
    let packed: Vec<_> = sizes.iter().enumerate().map(|(address, &(size, alignment))| {
        Packed { size, alignment, heap: 0, address }
    }).collect();
    let (offsets, _) = pack(&packed, &placed, 1);
    assert_eq!(offsets, [0, 2 * p, 2 * p, 4 * p]);
    let (pages, tiled) = fixture(policy, true);
    assert_eq!(tiled, placed);
    for whole in [[false; 4], [false, true, false, false], [true, false, false, false]] {
        let (offsets, maps, _) = tile_layout(&sizes, &whole, &pages, &tiled);
        let tiles = |i: usize| {
            maps[i].clone().unwrap_or_else(|| {
                let from = (offsets[i] / p) as u32;
                (from..from + (sizes[i].0 / p) as u32).collect()
            })
        };
        let water = tiles(0);
        for i in 1..4 {
            assert!(tiles(i).iter().all(|t| !water.contains(t)));
        }
    }
}

#[test]
fn empty_own_restores_sharing_and_explicit_lists_override_the_default() {
    let (pages, baseline) = fixture(AliasPolicy::new(Some(""), None, None), true);
    assert!(pages.iter().all(|p| !p.is_empty()));
    assert!(baseline[0][1] && baseline[0][2] && baseline[1][2]);
    assert!(baseline[3].iter().all(|&v| !v));
    let policy = AliasPolicy::new(Some("10, 28  invalid"), Some("26"), None);
    assert_eq!(policy.own, [10, 28]);
    let (_, shares) = fixture(policy, true);
    assert!(shares.iter().flatten().all(|&v| !v));
    let (_, forced) = fixture(AliasPolicy::new(Some("26"), Some("26"), Some("0")), true);
    assert!(!forced[0][1] && forced[1][2]);
}

#[test]
fn whole_and_fraction_thresholds_use_the_original_guest_page_counts() {
    let (pages, shares) = fixture(AliasPolicy::new(Some(""), Some("26"), None), true);
    assert!(shares[0][1] && !shares[0][2] && shares[1][2]);
    assert!(pages[0].is_empty() || pages[2].is_empty());
    for (setting, partial) in [("0.5", true), ("0.51", false), ("2", false), ("-1", true), ("NaN", true)] {
        let (_, shares) = fixture(AliasPolicy::new(Some(""), None, Some(setting)), true);
        assert!(shares[0][1]);
        assert_eq!(shares[0][2], partial);
        assert_eq!(shares[1][2], partial);
        assert!(shares[3].iter().all(|&v| !v));
    }
}

#[test]
fn automatic_isolation_keeps_streaming_reserve_on_an_eight_gib_card() {
    let auto = AliasPolicy::new(None, None, None);
    let memory = Figures { system: 8 << 30, budget: 7 << 30, used: 5 << 30 };
    let room = memory.target() - memory.used - memory.reserve();
    assert!(auto.fits(Some(memory), room));
    assert!(!auto.fits(Some(memory), room + 1));
    assert!(!auto.fits(Some(Figures { used: 8 << 30, ..memory }), 1));
    assert!(!auto.fits(None, 1));
    let forced = AliasPolicy::new(Some("26"), None, None);
    assert!(forced.fits(None, 1));
}
