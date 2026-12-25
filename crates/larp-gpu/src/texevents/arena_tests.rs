use super::{ARENA, SPARES, Short, ahead, short};

#[test]
fn dedicated_uploads_bypass_an_in_progress_arena() {
    use super::{OWN_UPLOAD, Queue, Want};
    let mut q = Queue { making: true, ..Queue::default() };
    assert!(matches!(q.cut(OWN_UPLOAD, None), Err(Want::Arena)));
    let len = OWN_UPLOAD + 1;
    assert!(matches!(q.cut(len, None), Err(Want::Own(n)) if n == len));
    assert!(q.making);
}

#[test]
fn a_cut_short_of_room_takes_a_spare_then_waits_then_makes() {
    // A spare first, whoever is making.
    assert_eq!(short(1, false, false), Short::Spare);
    assert_eq!(short(2, true, true), Short::Spare);
    // No spare and another making one: wait for it.
    assert_eq!(short(0, true, false), Short::Wait);
    // Nobody making, or waited out: make it.
    assert_eq!(short(0, false, false), Short::Make);
    assert_eq!(short(0, true, true), Short::Make);
}

#[test]
fn early_ahead_asks_at_a_quarter_and_tops_the_spares_up() {
    assert!(!ahead(None, 0, false), "the first arena is the first cut's");
    assert!(!ahead(Some(0), 0, false));
    assert!(!ahead(Some(ARENA / 4), 0, false));
    assert!(ahead(Some(ARENA / 4 + 512), 0, false), "past a quarter");
    // A spare short of the target is made again at once, however little
    // of the current arena is cut (a spare was just installed).
    assert!(ahead(Some(0), SPARES - 1, false));
    assert!(!ahead(Some(ARENA), SPARES, false), "spares full");
    assert!(!ahead(Some(ARENA), 0, true), "one is being made");
    assert!(!ahead(Some(0), SPARES - 1, true), "one is being made");
}
