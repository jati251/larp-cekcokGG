use super::*;

#[test]
fn guarded_is_sorted_and_unique() {
    assert!(GUARDED.windows(2).all(|w| w[0] < w[1]), "GUARDED must be sorted for its binary search");
}

#[test]
fn every_guarded_program_is_found() {
    assert!(guarded("3592426e3e9142d8"));
    assert!(guarded("b58eb3ca6ee46427"));
    for h in GUARDED {
        assert!(guarded(h), "{h}");
    }
    assert!(!guarded("0000000000000000"));
}

#[test]
fn indirect_records_use_the_supplied_buffers_even_with_wider_aliases() {
    let args = Buffer { base: 0x10000, width: 76, offset: 64 };
    let count = Buffer { base: 0x20000, width: 8, offset: 4 };
    for kind in [2, 10] {
        let spec = (kind, 12, 1);
        let r = records(spec, args, Some(count)).unwrap();
        assert_eq!((r.address, r.bytes, r.counter), (0x10040, 12, Some(0x20004)));
        assert!(records(spec, Buffer { width: 75, ..args }, None).is_none());
        assert!(records(spec, Buffer { offset: 62, ..args }, None).is_none());
        assert!(records(spec, args, Some(Buffer { width: 7, ..count })).is_none());
        assert!(records(spec, args, Some(Buffer { offset: 2, ..count })).is_none());
        assert!(records((kind, 12, 2), args, Some(count)).is_none());
    }
    let end = Buffer { base: 0x2000, width: 16, offset: 16 };
    assert!(records((0, 16, 1), end, None).is_none());
    let empty = records((0, 16, 0), end, None).unwrap();
    assert_eq!((empty.address, empty.bytes), (0x2010, 0));
    assert!(records((0, 16, 0), Buffer { offset: 20, ..end }, None).is_none());
}

#[test]
fn indirect_records_check_both_ends_and_preserve_64_bit_ranges() {
    let args = Buffer { base: 4096, width: u64::MAX, offset: 0 };
    let spec = (1, 24, 2);
    assert_eq!(records(spec, args, None).unwrap().bytes, 48);
    assert!(records((1, 16, 1), args, None).is_none());
    assert!(records((1, 21, 1), args, None).is_none());
    assert!(records(spec, Buffer { offset: u64::MAX - 3, ..args }, None).is_none());
    assert!(records(spec, Buffer { base: u64::MAX - 15, ..args }, None).is_none());
    assert!(records(spec, Buffer { base: u64::MAX - 15, offset: 16, ..args }, None).is_none());
    assert!(records(spec, args, Some(Buffer { base: u64::MAX - 3, ..args })).is_none());
    let big = (2, 16, 1 << 28);
    assert_eq!(records(big, args, None).unwrap().bytes, 1 << 32);
    assert_eq!(validate_layout(big, 0, None), None);
}

#[test]
fn indirect_host_offsets_and_scratch_dispatch_must_fit() {
    assert!(aligned_offsets(0, Some(4)));
    assert!(!aligned_offsets(2, Some(4)));
    assert!(!aligned_offsets(4, Some(2)));
    let limit = PART * RECORDS_PER_GROUP;
    assert_eq!(validate_layout((2, 12, limit), 0, None), Some(u64::from(limit) * 12));
    assert_eq!(validate_layout((2, 12, limit + 1), 0, None), None);
    assert!(record_bytes((2, 12, limit + 1), 0, None).is_some());
}

#[test]
fn guarded_dispatch_layout_preserves_padding_and_checks_offsets() {
    assert_eq!(validate_layout((2, 12, 1), 0, None), Some(12));
    assert_eq!(validate_layout((2, 16, 3), 4, Some(8)), Some(48));
    assert_eq!(validate_layout((2, 8, 1), 0, None), None);
    assert_eq!(validate_layout((2, 12, 1), 0, Some(2)), None);
    assert_eq!(validate_layout((2, 16, u32::MAX), 0, None), None);
}

#[test]
fn guarded_programs_otherwise_run_unclamped() {
    // The guard matters only where `bounded` would run the record as made.
    for h in GUARDED {
        assert!(bounded(h).is_some(), "{h} is already executed in parts");
    }
}
