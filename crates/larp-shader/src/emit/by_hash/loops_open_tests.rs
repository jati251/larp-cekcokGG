use super::*;

/// The nine tiled shadow programs that leave the cautious stall guard out.
const SHADOWS: [u64; 9] = [
    0xd7db57731ada919b,
    0xb4b0427232707598,
    0xabd7a22106898c66,
    0xf133e35efed2a48a,
    0x20b78ee12ecdb57d,
    0xce79e9eba7ae0348,
    0xfa0bd10a35bfef3c,
    0x922e1d0ee1e19a85,
    0xbe6ce5d849d51127,
];

/// CS_TV_Tiled, the water program the cautious guard was written for.
const WATER: u64 = 0x5dc3b25986622949;

#[test]
fn the_table_holds_the_nine_shadow_programs_and_nothing_else() {
    let mut table = LOOPS_OPEN.to_vec();
    table.sort_unstable();
    let mut shadows = SHADOWS.to_vec();
    shadows.sort_unstable();
    assert_eq!(table, shadows);
}

#[test]
fn every_shadow_program_is_also_stripped_gone() {
    // The table only narrows STRIPPED_GONE: a program outside it never reaches the guard.
    for h in SHADOWS {
        assert!(stripped_gone_of(h), "{h:#018x}");
    }
}

#[test]
fn the_water_program_keeps_the_cautious_guard() {
    // It is stripped like the shadows, so only this table keeps the guard on for it.
    assert!(stripped_gone_of(WATER));
    assert!(!LOOPS_OPEN.contains(&WATER));
}

#[test]
fn tables_name_each_program_once() {
    let tables: [(&str, Vec<u64>); 15] = [
        ("TABLE", TABLE.iter().map(|e| e.0).collect()),
        ("WHOLE", WHOLE.iter().map(|e| e.0).collect()),
        ("PROFILES", PROFILES.iter().map(|e| e.0).collect()),
        ("OWN_BARRIERS", OWN_BARRIERS.iter().map(|e| e.0).collect()),
        ("IDLE_LDS_READS", IDLE_LDS_READS.to_vec()),
        ("ALIKE", ALIKE.to_vec()),
        ("HALF_WAVE_LDS", HALF_WAVE_LDS.to_vec()),
        ("BATCHED_LANE_READS", BATCHED_LANE_READS.to_vec()),
        ("COUNTED_VIEWS", COUNTED_VIEWS.to_vec()),
        ("CHOSEN_SAMPLERS", CHOSEN_SAMPLERS.to_vec()),
        ("ORDERED_VIEWS", ORDERED_VIEWS.to_vec()),
        ("EXCHANGED_ADDS", EXCHANGED_ADDS.to_vec()),
        ("BOUNDED_SCALAR_READS", BOUNDED_SCALAR_READS.to_vec()),
        ("STRIPPED_GONE", STRIPPED_GONE.to_vec()),
        ("LOOPS_OPEN", LOOPS_OPEN.to_vec()),
    ];
    for (name, table) in tables {
        let mut seen = std::collections::HashSet::new();
        let twice: Vec<String> = table
            .iter()
            .filter(|&&h| !seen.insert(h))
            .map(|h| format!("{h:016x}"))
            .collect();
        assert!(twice.is_empty(), "{name} names {twice:?} more than once");
    }
}

/// The decoration blur's two programs, and no other, read their table's SRV with bounds.
#[test]
fn bounded_scalar_reads_name_the_decoration_blur_only() {
    for h in [0xfd67_a8f1_ed9d_bd52, 0x99c7_7b68_6a2d_332c] {
        let on = Lowering { bounded_scalar_reads: true, ..Lowering::default() };
        assert_eq!(lowering_of(h), on, "{h:016x}");
    }
    assert!(!lowering_of(0xfd67_a8f1_ed9d_bd53).bounded_scalar_reads);
    assert_eq!(BOUNDED_SCALAR_READS.len(), 2);
}
