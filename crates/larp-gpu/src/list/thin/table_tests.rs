use super::*;

/// Methods of the list table that a list written down may keep as they
/// are: they do not touch the list's host side, or only for PIX (a
/// front list has no host list, so its markers are logged only).
fn kept_as_is() -> [*const (); 6] {
    [
        super::super::list_query as *const (),
        super::super::list_release as *const (),
        object::parent_device as *const (),
        super::super::list_type as *const (),
        super::super::ignored_state as *const (),
        super::super::driver_hint as *const (),
    ]
}

/// Every method the list table implements is written down by a list
/// whose calls are written down, or is one of [`kept_as_is`]: a method
/// added to the table later and not written down would reach the front
/// list, which has no host list, and its call would be lost.
#[test]
fn every_implemented_list_method_is_written_down_or_kept_on_purpose() {
    let missing = object::d3d12_object(object::missing_table::<LIST, 160>());
    let kept = kept_as_is();
    for newer in [false, true] {
        let plain = super::super::list_table(newer);
        let thin = table(newer);
        for slot in 0..160 {
            if plain[slot] == missing[slot] {
                assert_eq!(thin[slot], missing[slot], "slot {slot} (newer {newer}) is new in the thin table only");
                continue;
            }
            if kept.contains(&plain[slot]) {
                continue;
            }
            assert_ne!(
                thin[slot], plain[slot],
                "slot {slot} (newer {newer}): implemented by the list table but not written down (thin::MINE)"
            );
        }
    }
}
