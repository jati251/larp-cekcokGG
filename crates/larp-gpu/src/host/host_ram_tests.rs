use super::*;

#[test]
fn floor_is_opt_in_and_bounded() {
    for value in [None, Some(""), Some("bad"), Some("-1"), Some(" 0 ")] {
        assert_eq!(host_ram_floor_mb(value), 0);
    }
    assert_eq!(host_ram_floor_mb(Some(" 768 ")), 768);
    assert_eq!(host_ram_floor_mb(Some("999999999")), 1 << 26);
}

#[test]
fn disabled_adds_no_query_and_preserves_idle_sampling() {
    let low = AtomicBool::new(false);
    assert_eq!(update_shadow_ram(&low, 0, false, || panic!("unexpected RAM query")), None);
    assert_eq!(update_shadow_ram(&low, 0, true, || Some(0)), Some(0));
    assert!(!low.load(Ordering::Relaxed));
}

#[test]
fn sweep_reuses_one_sample_and_recovers_even_without_windows() {
    let low = AtomicBool::new(false);
    let floor = 768 << 20;
    let available = update_shadow_ram(&low, 768, true, || Some(floor - 1));
    assert_eq!(available, Some(floor - 1));
    assert!(low.load(Ordering::Relaxed));
    update_shadow_ram(&low, 768, false, || Some(floor));
    assert!(!low.load(Ordering::Relaxed));
    update_shadow_ram(&low, 768, false, || Some(0));
    assert!(low.load(Ordering::Relaxed));
    update_shadow_ram(&low, 768, false, || None);
    assert!(!low.load(Ordering::Relaxed));
}
