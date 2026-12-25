use super::*;

#[test]
fn precomputed_slots_equal_collected_slots() {
    use crate::pipeline::host::{BundlePlan, promoted_slots};
    let mut state = State::default();
    for slot in 0..6 {
        state.set_table_noted(false, slot, 0x2000 + u64::from(slot) * 32, Some(0xAA));
    }
    let roots = &state.graphics;
    let tables = &state.table_slots[0];
    let mut seed = 0x7145u32;
    for distinct in 0..=6 {
        for _ in 0..128 {
            let mut srvs = Vec::new();
            let mut table = Vec::new();
            let mut bundle = BundlePlan { param: 0, count: 0, entries: Vec::new() };
            let mut cbvs = Vec::new();
            for i in 0..distinct * 4 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let slot = if i < distinct { i } else { seed % distinct } as u8;
                match seed >> 30 {
                    0 => srvs.push((0, slot, i, 0, 0)),
                    1 => table.push((0, slot, i, 0, 0)),
                    2 => bundle.entries.push((0, 0, slot, i, 0)),
                    _ => cbvs.push((slot, i, 0)),
                }
            }
            let bundle = (!bundle.entries.is_empty()).then_some(&bundle);
            let old = collect_promoted_table_slots(&srvs, &table, bundle, &cbvs, roots, tables);
            let new = promoted_slots(&srvs, &table, bundle, &cbvs)
                .and_then(|slots| snapshot_promoted_slots(&slots, roots, tables, 0));
            assert_eq!(new, old);
            assert_eq!(new.is_some(), distinct <= PROMOTED_STAGE_MAX_TABLES as u32);
        }
    }
}

fn make_epoch() -> PromotedStageEpoch {
    PromotedStageEpoch {
        list_id: 10,
        refresh_epoch: 1,
        indirect_epoch: 2,
        stage_seq: 3,
        stage_moved: 4,
        published: 8,
        texture_writes: 5,
        objects_emptied: 6,
        live_serial: 7,
        heap_key: 0xDEAD_BEEF,
    }
}

fn insert_entry(
    state: &mut State,
    stage_ptr: usize,
    pso_raw: usize,
    compute: bool,
    slot: u8,
    shifts: u32,
    srv_val: u64,
    cbv_val: u64,
) -> PromotedTableSnapshot {
    let roots = if compute { &state.compute } else { &state.graphics };
    let table_slots = &state.table_slots[usize::from(compute)];
    let snap = snapshot_table_slot(roots, table_slots, slot, state.promoted_stage_cache.transient_fill_gen).expect("described table slot");
    let mut tables = [PromotedTableSnapshot::default(); PROMOTED_STAGE_MAX_TABLES];
    tables[0] = snap;
    let cache = &mut state.promoted_stage_cache;
    let epoch = cache.epoch;
    let mut pending = PendingStage::new(epoch, tables, 1);
    pending.push(PromotedStageArg { value: srv_val, param: 1, kind: Arg::Srv }, true);
    pending.push(PromotedStageArg { value: cbv_val, param: 2, kind: Arg::Cbv }, true);
    assert!(cache.finish(&pending, shifts, stage_ptr, pso_raw, compute, epoch.texture_writes, epoch.stage_moved));
    snap
}

#[test]
fn promoted_stage_cache_mru_replaces_lru_without_swapping() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    state.promoted_stage_cache.sync_epoch(make_epoch());
    let stage = 0x5000;
    let set = promoted_stage_set(stage);
    let lookup = |state: &mut State, pso| {
        state.promoted_stage_cache.lookup(stage, pso, false, &state.graphics, &state.table_slots[0])
    };
    let snap = insert_entry(&mut state, stage, 1, false, 0, 3, 11, 12);
    insert_entry(&mut state, stage, 2, false, 0, 4, 21, 22);
    assert_eq!(lookup(&mut state, 2), Some((set, 1)));
    assert_eq!(lookup(&mut state, 1), Some((set, 0)));
    insert_entry(&mut state, stage, 3, false, 0, 5, 31, 32);
    assert_eq!(lookup(&mut state, 2), None);
    assert_eq!(lookup(&mut state, 3), Some((set, 1)));
    assert_eq!(lookup(&mut state, 1), Some((set, 0)));
    let entry = state.promoted_stage_cache.entry(set, 0);
    assert_eq!(entry.promoted_srv_shifts, 3);
    assert_eq!(&entry.tables[..usize::from(entry.table_count)], &[snap]);
    assert_eq!(entry.srv_table_len, 1);
    assert_eq!(&entry.args[..usize::from(entry.total_len)], &[
        PromotedStageArg { value: 11, param: 1, kind: Arg::Srv },
        PromotedStageArg { value: 12, param: 2, kind: Arg::Cbv },
    ]);

    // Refresh the matching MRU way, even though the other way is LRU.
    insert_entry(&mut state, stage, 1, false, 0, 6, 41, 42);
    assert_eq!(lookup(&mut state, 1), Some((set, 0)));
    assert_eq!(state.promoted_stage_cache.entry(set, 0).args[0].value, 41);
    assert_eq!(lookup(&mut state, 3), Some((set, 1)));
}

#[test]
fn promoted_stage_cache_hit_ping_pong_and_root_invalidation() {
    let mut state = State::default();
    let epoch = make_epoch();
    state.promoted_stage_cache.sync_epoch(epoch);

    // Undescribed table (Described::None) must never be snapshot/cached.
    state.set_table_noted(false, 0, 0x1000, None);
    assert!(snapshot_table_slot(&state.graphics, &state.table_slots[0], 0, state.promoted_stage_cache.transient_fill_gen).is_none());

    // Transient fill A at 0x2000 -> insert & hit.
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0x3, 0xA000, 0xA100);

    let hit = state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .expect("hit for table A");
    let e = state.promoted_stage_cache.entry(hit.0, hit.1);
    assert_eq!(e.promoted_srv_shifts, 0x3);
    assert_eq!(e.args[0].value, 0xA000);
    assert_eq!(e.args[1].value, 0xA100);

    // Redundant set_table with same address and noted=None keeps the hit.
    state.set_table_noted(false, 0, 0x2000, None);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_some());

    // A fresh fill at a new address advances the transient ring generation.
    state.set_table_noted(false, 0, 0x3000, Some(0xBB));
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_none());
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0x1, 0xB000, 0xB100);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_some());

    // Ring wrap: refilling the same address must also invalidate the binding.
    state.set_table_noted(false, 0, 0x3000, Some(0xBB));
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_none());

    // Re-insert for 0x3000, then overwrite root slot 0 with Root::View -> must miss!
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0x2, 0xB200, 0xB300);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_some());
    state.set_view(false, 0, 0x4000, 64);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_none());

    // Different pso_raw (ABA protection on stage_ptr) or compute flag must miss.
    state.set_table_noted(false, 0, 0x3000, Some(0xCC));
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 0xC000, 0xC100);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9001, false, &state.graphics, &state.table_slots[0])
        .is_none());
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, true, &state.compute, &state.table_slots[1])
        .is_none());
}

fn hit(state: &mut State) -> bool {
    state.promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_some()
}

const LIST_RESETS: [fn(&mut State); 4] = [
    State::tables_done,
    State::clear,
    |s| s.begin_raw_list(2),
    |s| {
        assert!(s.try_table_slots(|s| {
            s.held_raw_bufs.hold(6, || {});
            None
        }).is_none());
    },
];

#[test]
fn fed_table_srv_cache_l1_reuses_and_invalidates_on_epoch_and_rollback() {
    let mut state = State::default();
    state.begin_raw_list(1);
    let key = (7, 0x1004, 64);
    let cache = &mut state.fed_table_srv_cache;
    assert_eq!(cache.entries.len(), 256);
    cache.insert(key, 9, 4, false);
    assert_eq!(cache.get(key, false), Some((9, 4)));
    assert_eq!(cache.get(key, true), None);
    cache.insert(key, 10, 4, true);
    assert_eq!(cache.get(key, true), Some((10, 4)));
    assert_eq!(cache.get(key, false), Some((10, 4)));
    let other = (1..).map(|i| (7, key.1 + i * 16, 64))
        .find(|&k| FedTableSrvCache::index(k) == FedTableSrvCache::index(key)).unwrap();
    cache.insert(other, 11, 4, false);
    assert_eq!(cache.get(key, false), None);
    assert_eq!(cache.get(other, false), Some((11, 4)));
    cache.clear();
    assert_eq!(cache.get(other, false), None);
    cache.epoch = 1;
    cache.insert(key, 12, 4, true);
    cache.epoch = u16::MAX;
    cache.clear();
    assert_eq!(cache.get(key, true), None);

    let direct = (7, 0x1004, 0, 64, false);
    let shadow = (7, 0x1004, 0, 64, true);
    assert_eq!(state.table_raw_slot(direct, |_| Some(9)), Some((9, true)));
    assert_eq!(state.table_raw_slot(shadow, |_| Some(10)), Some((10, true)));
    assert_eq!(state.table_raw_slot(shadow, |_| None), Some((10, false)));
    for reset in LIST_RESETS {
        state.fed_table_srv_cache.insert(key, 13, 4, true);
        reset(&mut state);
        assert_eq!(state.fed_table_srv_cache.get(key, false), None);
    }
}

#[test]
fn held_raw_bufs_dedups_within_list_and_clears_on_reset_and_rollback() {
    let mut state = State::default();
    let mut holds = Vec::new();
    state.begin_raw_list(1);
    for id in [1, 2, 3, 4, 1, 2, 3, 4, 5, 5] {
        state.held_raw_bufs.hold(id, || holds.push(id));
    }
    assert_eq!(holds, [1, 2, 3, 4, 5]);
    state.begin_raw_list(1);
    state.held_raw_bufs.hold(5, || panic!("same list"));
    for reset in LIST_RESETS {
        reset(&mut state);
        assert_eq!(state.held_raw_bufs.ids, [0; 4]);
        state.held_raw_bufs.hold(5, || holds.push(5));
        state.held_raw_bufs.hold(5, || panic!("second hold"));
    }
    assert_eq!(holds.len(), 9);
}

#[test]
fn promoted_stage_cache_survives_transient_fill_for_persistent_stage_and_invalidates_transient() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x1000, Some(1));
    state.table_slots[0][0].described = Described::Persistent(u32::MAX);
    state.set_table_noted(false, 1, 0x2000, Some(2));
    state.promoted_stage_cache.sync_epoch(make_epoch());
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 1, 2);
    insert_entry(&mut state, 0x6000, 0x9000, false, 1, 0, 3, 4);
    let transient_hit = |s: &mut State| s.promoted_stage_cache
        .lookup(0x6000, 0x9000, false, &s.graphics, &s.table_slots[0]).is_some();
    assert!(hit(&mut state) && transient_hit(&mut state));
    state.set_table_noted(true, 3, 0x2000, Some(2));
    assert!(hit(&mut state));
    assert!(!transient_hit(&mut state));
    state.promoted_stage_cache.transient_fill_gen = u64::MAX;
    state.set_table_noted(false, 1, 0x2000, Some(2));
    assert!(!hit(&mut state));
}

#[test]
fn flat_bundle_cache_and_bundle_record_cache_exact_hit_collision_and_invalidation() {
    let mut state = State::default();
    let flat = &mut state.bundle_cache;
    // Force identical hashes through multiple growths. Neither heap,
    // kind, order nor a changed slot can alias another immutable run.
    for i in 0..400 {
        flat.insert(17, 7, false, &[i, 55], 500 + i);
    }
    for i in 0..400 {
        assert_eq!(flat.lookup(17, 7, false, &[i, 55]), Some(500 + i));
    }
    assert_eq!(flat.lookup(17, 8, false, &[1, 55]), None);
    assert_eq!(flat.lookup(17, 7, true, &[1, 55]), None);
    assert_eq!(flat.lookup(17, 7, false, &[55, 1]), None);
    flat.generation = u32::MAX;
    flat.clear();
    flat.insert(17, 7, false, &[1, 54], 85);
    assert_eq!(flat.lookup(17, 7, false, &[1, 55]), None);

    let mut plan = crate::pipeline::host::BundlePlan {
        param: 3, count: 2, entries: vec![(0, 0, 0, 0, 11), (1, 0xFF, 0, 1, 2)],
    };
    let a = [[1, 2, 3, 4], [0; 4]];
    let b = [[1, 2, 3, 4], [0, 0, 0, 1]];
    let c = [[1, 2, 3, 5], [0; 4]];
    let cache = &mut state.bundle_records;
    let scope = make_epoch();
    cache.sync(scope);
    cache.insert(7, &plan, &a, 42, 3);
    cache.insert(7, &plan, &b, 43, 2);
    assert_eq!(cache.lookup(7, &plan, &c), None);
    assert_eq!(cache.lookup(7, &plan, &a), Some((42, 3)));
    cache.insert(7, &plan, &c, 44, 1);
    assert_eq!(cache.lookup(7, &plan, &b), None);
    assert_eq!(cache.lookup(7, &plan, &a), Some((42, 3)));
    plan.entries[0].4 = 2;
    assert_eq!(cache.lookup(7, &plan, &a), None);
    plan.entries[0].4 = 11;
    for changed in [
        PromotedStageEpoch { list_id: 99, ..scope }, PromotedStageEpoch { heap_key: 99, ..scope },
        PromotedStageEpoch { live_serial: 99, ..scope }, PromotedStageEpoch { stage_seq: 99, ..scope },
        PromotedStageEpoch { stage_moved: 99, ..scope }, PromotedStageEpoch { published: 99, ..scope },
        PromotedStageEpoch { refresh_epoch: 99, ..scope }, PromotedStageEpoch { indirect_epoch: 99, ..scope },
        PromotedStageEpoch { texture_writes: 99, ..scope }, PromotedStageEpoch { objects_emptied: 99, ..scope },
    ] {
        cache.sync(scope);
        cache.insert(7, &plan, &a, 42, 3);
        cache.sync(changed);
        assert_eq!(cache.lookup(7, &plan, &a), None);
    }
    for reset in LIST_RESETS {
        state.bundle_cache.insert(17, 7, false, &[1, 55], 42);
        state.bundle_records.sync(scope);
        state.bundle_records.insert(7, &plan, &a, 42, 3);
        reset(&mut state);
        assert_eq!(state.bundle_cache.lookup(17, 7, false, &[1, 55]), None);
        assert_eq!(state.bundle_records.lookup(7, &plan, &a), None);
    }
}

#[test]
fn bundle_batch_rereads_ring_records_and_rejects_mixed_or_incomplete_tables() {
    let mut state = State::default();
    let mut heap = crate::descriptor::test_view_heap();
    let mut data = [[0u64; 4]; 32];
    heap.start = data.as_mut_ptr() as u64;
    state.set_table_noted(false, 0, heap.start, Some(1));
    let mut plan = crate::pipeline::host::BundlePlan {
        param: 3, count: 2, entries: vec![(0, 0, 0, 2, 11), (1, 0xFF, 0, 1, 2)],
    };
    let mut records = [[0; 4]; BUNDLE_RECORDS];
    for value in [7, 8, 7] {
        data[2] = [value; 4];
        state.set_table_noted(false, 0, heap.start, Some(1));
        assert!(state.read_bundle_records(false, &heap, &plan, &mut records).is_some());
        assert_eq!(records[..2], [data[2], data[1]]);
    }
    plan.entries[1].2 = 1;
    assert!(state.read_bundle_records(false, &heap, &plan, &mut records).is_none());
    plan.entries[1].2 = 0;
    plan.entries[1].3 = 31;
    state.set_table_noted(false, 0, heap.start + 4, Some(1));
    assert!(state.read_bundle_records(false, &heap, &plan, &mut records).is_none());
    plan.count = 19;
    assert!(state.read_bundle_records(false, &heap, &plan, &mut records).is_none());
}

#[test]
fn transient_fill_through_an_alias_invalidates_the_original_slot() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    state.promoted_stage_cache.sync_epoch(make_epoch());
    for compute in [false, true] {
        insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 1, 2);
        assert!(hit(&mut state));
        state.set_table_noted(compute, 3, 0x2000, Some(0xAA));
        assert!(!hit(&mut state));
    }
}

#[test]
fn stage_move_between_stages_rejects_the_previous_binding() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    // Model an entry from just before the move without mutating the
    // global descriptor registry shared with other tests.
    let before = PromotedStageEpoch {
        stage_moved: crate::descriptor::stage::moved().wrapping_sub(1),
        ..make_epoch()
    };
    state.promoted_stage_cache.sync_epoch(before);
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 1, 2);
    assert!(hit(&mut state));
    let next = state.promoted_stage_cache.begin_stage(before);
    assert_ne!(next.stage_moved, before.stage_moved);
    assert!(!hit(&mut state));
}

const NULL_SRV: u64 = 0xD000;
const REAL_SRV: u64 = 0xD040;

/// One bind of stage 0x5000 on the same graphics list, in draw order:
/// look up the cache, otherwise resolve every promoted view (sharing one
/// steady flag, as a bundle does) and offer the result to the cache.
/// `resolve` gives the bound handle and updates the shared steady flag.
/// Returns the bound handle, whether it was replayed and whether the
/// fresh resolution was inserted.
fn bind(state: &mut State, resolve: impl FnOnce(&mut State, &mut bool) -> u64) -> (u64, bool, bool) {
    let epoch = make_epoch();
    state.promoted_stage_cache.sync_epoch(epoch);
    if let Some((set, way)) =
        state.promoted_stage_cache.lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
    {
        return (state.promoted_stage_cache.entry(set, way).args[0].value, true, false);
    }
    let snap = snapshot_table_slot(&state.graphics, &state.table_slots[0], 0, state.promoted_stage_cache.transient_fill_gen).expect("described table slot");
    let mut tables = [PromotedTableSnapshot::default(); PROMOTED_STAGE_MAX_TABLES];
    tables[0] = snap;
    let mut pending = PendingStage::new(epoch, tables, 1);
    let mut steady = true;
    let value = resolve(state, &mut steady);
    pending.push(PromotedStageArg { value, param: 3, kind: Arg::Table }, steady);
    let inserted = state.promoted_stage_cache.finish(
        &pending,
        0,
        0x5000,
        0x9000,
        false,
        epoch.texture_writes,
        epoch.stage_moved,
    );
    (value, false, inserted)
}

/// Resolve a single view or a real bundle plan, substituting only the
/// result of stage::take and the host slots for this device-free test.
fn refused_then_published(views: u8, missed_at: u8, miss: crate::descriptor::stage::Got) {
    use crate::descriptor::stage::Got;
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    let bundle = crate::pipeline::host::BundlePlan {
        param: 3,
        count: views,
        entries: (0..views).map(|i| (i, 0xFF, 0, u32::from(i), 2)).collect(),
    };
    let resolve = |mut miss: Option<Got>, steady: &mut bool| {
        let published = miss.is_none();
        let mut entry = |_, i, _, steady: &mut bool| {
            let missed = if i == u32::from(missed_at) { miss.take() } else { None };
            let got = missed.unwrap_or_else(|| Got::Direct(View::Shader(1, None)));
            match promoted_take(got, steady)? {
                PromotedTake::Null => Some((9, 0)),
                PromotedTake::Direct(_) => Some((10, 0)),
                PromotedTake::Staged(_) => unreachable!(),
            }
        };
        let slot = if views == 1 {
            entry(0, 0, 2, steady).unwrap().0
        } else {
            let mut slots = vec![u32::MAX; usize::from(views)];
            assert!(resolve_bundle_entries(&bundle, &mut slots, &mut 0, steady, entry));
            slots[usize::from(missed_at)]
        };
        assert_eq!(*steady, published);
        if slot == 9 { NULL_SRV } else { REAL_SRV }
    };
    assert_eq!(bind(&mut state, |_, steady| resolve(Some(miss), steady)), (NULL_SRV, false, false));
    assert_eq!(bind(&mut state, |_, steady| resolve(None, steady)), (REAL_SRV, false, true));
    assert_eq!(bind(&mut state, |_, _| panic!("a steady stage must be replayed")), (REAL_SRV, true, false));
}

#[test]
fn refused_promoted_view_is_never_replayed_single() {
    use crate::descriptor::stage::Got;
    refused_then_published(1, 0, Got::Refused(View::Shader(1, None)));
    refused_then_published(1, 0, Got::Gone);
}

#[test]
fn refused_promoted_view_is_never_replayed_bundled() {
    use crate::descriptor::stage::Got;
    for missed_at in 0..3 {
        refused_then_published(3, missed_at, Got::Refused(View::Shader(1, None)));
        refused_then_published(3, missed_at, Got::Gone);
    }
}

const HELD_KEY: (usize, u32, u32, u8) = (7, 21, 33, 2);

// Use the list's real single-slot cursor and simulate the host's resource
// holds by slot number so the tests don't need a device or a COM object.
fn resolve_held(state: &mut State, steady: &mut bool, holds: &mut Vec<u32>, ready: bool) -> (u32, u32) {
    if let Some(hit) = state.cached_placeholder(HELD_KEY, steady) {
        return hit;
    }
    let slot = state.singles.take(HELD_KEY.0).unwrap();
    let (kind, resource) = HeldViewKind::resolve(&View::Shader(1, None), ready.then_some(slot), || slot);
    holds.push(resource);
    let binding = PromotedTableSlot { slot, bias: 0, steady: Some(Steady::Texture), texture_writes: 5 };
    state.bind_promoted_held(HELD_KEY, binding, kind, false, steady)
}

#[test]
fn placeholder_reuses_one_slot_per_list() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    state.singles = SingleSlots { heap: 7, remaining: 9..15 };
    let mut holds = Vec::new();
    for _ in 0..3 {
        let result = bind(&mut state, |s, steady| {
            let (slot, bias) = resolve_held(s, steady, &mut holds, false);
            assert!(!*steady);
            assert_eq!(bias, 0);
            u64::from(slot)
        });
        assert_eq!(result, (9, false, false));
    }
    assert_eq!(holds, [9]);
    assert_eq!(state.singles.remaining, 10..15);
    assert!(state.table_srv_slot_cache.is_empty());
    assert!(state.promoted_stage_cache.sets.is_none());
}

#[test]
fn placeholder_retries_when_published_or_moved() {
    use crate::descriptor::stage;
    let mut state = State::default();
    state.singles = SingleSlots { heap: 7, remaining: 9..15 };
    let mut holds = Vec::new();
    let moved = stage::moved();
    state.prepare_table_srv_cache((12, 4), 2, moved);
    let other = (7, 22, 33, 11);
    state.table_srv_slot_cache.insert(other, PromotedTableSlot::buffer(8, 4));
    let mut steady = true;
    assert_eq!(resolve_held(&mut state, &mut steady, &mut holds, false), (9, 0));
    assert!(!steady);

    stage::note_published();
    state.prepare_table_srv_cache((12, 4), 2, moved);
    assert_eq!(state.table_srv_slot_cache[&other].slot, 8);
    steady = true;
    assert_eq!(resolve_held(&mut state, &mut steady, &mut holds, false), (10, 0));
    assert!(!steady);

    state.prepare_table_srv_cache((12, 4), 2, moved.wrapping_add(1));
    steady = true;
    assert_eq!(resolve_held(&mut state, &mut steady, &mut holds, true), (11, 0));
    assert!(steady);
    assert!(state.placeholder_slots.is_empty());
    assert_eq!(state.table_srv_slot_cache[&HELD_KEY].slot, 11);
    assert_eq!(holds, [9, 10, 11]);
    assert_eq!(state.singles.remaining, 12..15);
}

#[test]
fn bundle_with_placeholder_hits_bundle_cache() {
    let mut state = State::default();
    state.singles = SingleSlots { heap: 7, remaining: 9..15 };
    state.bundle_slots = SingleSlots { heap: 7, remaining: 40..48 };
    let bundle = crate::pipeline::host::BundlePlan {
        param: 3,
        count: 2,
        entries: vec![(0, 0xFF, 0, 0, 2), (1, 0xFF, 0, 1, 2)],
    };
    let mut holds = Vec::new();
    for _ in 0..2 {
        let mut steady = true;
        let mut slots = [u32::MAX; 2];
        let all = resolve_bundle_entries(&bundle, &mut slots, &mut 0, &mut steady, |_, i, _, steady| {
            Some(if i == 0 { (3, 0) } else { resolve_held(&mut state, steady, &mut holds, false) })
        });
        assert!(!steady);
        assert!(all);
        let first = state.finish_bundle(&slots, 7, ResourceType::Srv, |s, sources| {
            assert_eq!(sources, [3, 9]);
            s.bundle_slots.run(7, sources.len() as u32)
        });
        assert_eq!(first, Some(40));
    }
    assert_eq!(state.bundle_slots.remaining, 42..48);
    assert_eq!(state.bundle_cache.copies.len(), 1);
    assert_eq!(state.bundle_cache.pool, [3, 9]);
    assert_eq!(holds, [9]);
}

#[test]
fn bundle_keys_preserve_inline_and_wider_register_spans() {
    for count in [8, 9, 16, 18, 19, 48, 49, 255] {
        let mut state = State::default();
        let mut inline = [u32::MAX; BUNDLE_INLINE];
        let mut wide = Vec::new();
        let slots = bundle_slots(count, &mut inline, &mut wide);
        assert_eq!(slots, vec![u32::MAX; usize::from(count)]);
        for (i, slot) in slots.iter_mut().enumerate() {
            *slot = i as u32;
        }
        let start = state.finish_bundle(slots, 7, ResourceType::Srv, |_, sources| {
            assert_eq!(sources, slots);
            Some(42)
        });
        assert_eq!(start, Some(42));
        assert_eq!(&state.bundle_cache.pool[..], slots);
        let hit = state.finish_bundle(slots, 7, ResourceType::Srv, |_, _| panic!("already copied"));
        assert_eq!(hit, Some(42));
        assert_eq!(wide.is_empty(), usize::from(count) <= BUNDLE_INLINE);
    }
}

#[test]
fn constant_raw_srv_cache_follows_cbv_key() {
    let mut state = State::default();
    state.singles = SingleSlots { heap: 7, remaining: 9..15 };
    let key = (7, 0x1004, 64);
    let mut bind_cpu = |refresh, indirect, seq| {
        state.prepare_cbv_cache((12, refresh), indirect, seq);
        *state.const_raw_srv.entry(key).or_insert_with(|| state.singles.take(7).unwrap())
    };
    assert_eq!(bind_cpu(4, 8, 2), 9);
    assert_eq!(bind_cpu(4, 8, 2), 9);
    assert_eq!(bind_cpu(5, 8, 2), 10); // defer_copy ended earlier refreshes
    assert_eq!(bind_cpu(5, 9, 2), 11);
    assert_eq!(bind_cpu(5, 9, 3), 12);
}

#[test]
fn transient_zero_is_not_steady_or_cached() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    let key = (7, 3, 16);
    // Exhausted scratch binds the nonzero address of the zero buffer.
    // Retrying under the very same epochs must see the new snapshot.
    let resolve = |s: &mut State, steady: &mut bool, scratch| {
        if let Some((gpu, _)) = s.cached_srv(key) {
            return gpu;
        }
        let (gpu, _) = s.bind_srv_snapshot(key, scratch, |why| {
            why.mark(steady);
            (NULL_SRV, 0)
        });
        assert_eq!(*steady, gpu == REAL_SRV);
        gpu
    };
    for missing in [None, Some(0)] {
        assert_eq!(bind(&mut state, |s, steady| resolve(s, steady, missing)), (NULL_SRV, false, false));
        assert!(!state.srv_gpu_cache.contains_key(&key));
        assert!(!state.srv_pad_gpu_cache.contains_key(&key));
    }
    assert_eq!(bind(&mut state, |s, steady| resolve(s, steady, Some(REAL_SRV))), (REAL_SRV, false, true));
    assert_eq!(state.cached_srv(key), Some((REAL_SRV, 0)));
}

#[test]
fn same_shape_placeholder_is_replaced_on_the_next_bind() {
    // Stand-ins can be a neutral texture with its own hold or a shaped
    // null. Neither may survive publication under the same descriptor key.
    for fallback in [Some(1), None] {
        let mut state = State::default();
        state.set_table_noted(false, 0, 0x2000, Some(0xAA));
        let key = (7, 21, 33, 2);
        let view = View::Shader(1, None);
        let resolve = |state: &mut State, steady: &mut bool, published: bool| {
            state.prepare_table_srv_cache((12, 4), 2, 1);
            assert!(!state.table_srv_slot_cache.contains_key(&key));
            assert!(state.cached_placeholder(key, steady).is_none());
            let made = published.then_some((Some(2), 0, 2));
            let (kind, (resource, bias, shape)) = HeldViewKind::resolve(&view, made, || (fallback, 0, 2));
            assert_eq!(resource, if published { Some(2) } else { fallback });
            assert_eq!(shape, key.3);
            let slot = if published { 10 } else { 9 };
            // Even a successful readability check cannot repair a slot
            // that was already published with a stand-in.
            let binding = PromotedTableSlot { slot, bias, steady: Some(Steady::Texture), texture_writes: 5 };
            assert_eq!(state.bind_promoted_held(key, binding, kind, false, steady), (slot, 0));
            assert_eq!(*steady, published);
            if published { REAL_SRV } else { NULL_SRV }
        };
        assert_eq!(bind(&mut state, |s, steady| resolve(s, steady, false)), (NULL_SRV, false, false));
        assert!(state.table_srv_slot_cache.is_empty());
        crate::descriptor::stage::note_published();
        assert_eq!(bind(&mut state, |s, steady| resolve(s, steady, true)), (REAL_SRV, false, true));
        assert_eq!(state.table_srv_slot_cache[&key].slot, 10);
        assert_eq!(bind(&mut state, |_, _| panic!("real view is replayed")), (REAL_SRV, true, false));
    }
}

#[test]
fn described_null_stays_cacheable() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    let key = (7, 21, 33, 2);
    let described = |state: &mut State, steady: &mut bool| {
        let (kind, ()) = HeldViewKind::resolve(&View::Shader(0, None), None, || ());
        assert_eq!(kind, HeldViewKind::DescribedNull);
        let binding = PromotedTableSlot { slot: 9, bias: 0, steady: Some(Steady::Any), texture_writes: 5 };
        state.bind_promoted_held(key, binding, kind, false, steady);
        NULL_SRV
    };
    assert_eq!(bind(&mut state, described), (NULL_SRV, false, true));
    assert_eq!(state.table_srv_slot_cache[&key].slot, 9);
    assert_eq!(bind(&mut state, |_, _| panic!("described null is replayed")), (NULL_SRV, true, false));
}

#[test]
fn promoted_null_mark_only_clears() {
    for (why, start, end) in [
        (PromotedNull::Described, true, true),
        (PromotedNull::Described, false, false),
        (PromotedNull::Missed, true, false),
        (PromotedNull::Missed, false, false),
    ] {
        let mut steady = start;
        why.mark(&mut steady);
        assert_eq!(steady, end, "{why:?}");
    }
}

#[test]
fn pending_stage_keeps_srv_and_cbv_split() {
    let mut pending = PendingStage::new(make_epoch(), [PromotedTableSnapshot::default(); PROMOTED_STAGE_MAX_TABLES], 0);
    pending.push(PromotedStageArg { value: 1, param: 0, kind: Arg::Srv }, true);
    pending.push(PromotedStageArg { value: 2, param: 1, kind: Arg::Table }, true);
    pending.push(PromotedStageArg { value: 3, param: 2, kind: Arg::Cbv }, true);
    assert_eq!((pending.srv_table_len, pending.total_len, pending.all_steady), (2, 3, true));
    pending.push(PromotedStageArg { value: 4, param: 3, kind: Arg::Cbv }, false);
    assert_eq!((pending.srv_table_len, pending.total_len, pending.all_steady), (2, 4, false));
}

#[test]
fn finish_refuses_changed_texture_writes_or_stage_moves() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    let epoch = make_epoch();
    let snap = snapshot_table_slot(&state.graphics, &state.table_slots[0], 0, state.promoted_stage_cache.transient_fill_gen).unwrap();
    let mut tables = [PromotedTableSnapshot::default(); PROMOTED_STAGE_MAX_TABLES];
    tables[0] = snap;
    let pending = PendingStage::new(epoch, tables, 1);
    let cache = &mut state.promoted_stage_cache;
    assert!(!cache.finish(&pending, 0, 0x5000, 0x9000, false, epoch.texture_writes + 1, epoch.stage_moved));
    assert!(!cache.finish(&pending, 0, 0x5000, 0x9000, false, epoch.texture_writes, epoch.stage_moved + 1));
    assert!(cache.finish(&pending, 0, 0x5000, 0x9000, false, epoch.texture_writes, epoch.stage_moved));
}

#[test]
fn first_raw_buffer_bind_skips_stage_cache_but_keeps_the_list_slot() {
    let mut state = State::default();
    let key = (7, 21, 33, 11);
    let mut steady = true;
    assert_eq!(state.insert_promoted_raw_srv(key, 9, 4, &mut steady), (9, 4));
    assert!(!steady);
    let mut pending = PendingStage::new(make_epoch(), [PromotedTableSnapshot::default(); PROMOTED_STAGE_MAX_TABLES], 0);
    let arg = PromotedStageArg { value: REAL_SRV, param: 3, kind: Arg::Table };
    pending.push(arg, steady);
    let epoch = pending.epoch;
    assert!(!state.promoted_stage_cache.finish(
        &pending, 0, 0x5000, 0x9000, false, epoch.texture_writes, epoch.stage_moved,
    ));

    let slot = state.table_srv_slot_cache.get_mut(&key).unwrap();
    let got = slot.reuse(ResourceType::Srv, false, 77, || panic!("a buffer slot is already readable"));
    assert_eq!(got.ok(), Some((9, 4)));
    assert!(slot.steady.is_some());
}

#[test]
fn direct_create_cbv_invalidates_persistent_promoted_entry() {
    // Persistent table discovery is process-wide and intentionally
    // one-shot. Keep this synthetic registry out of all other tests.
    const CHILD: &str = "TEST_DIRECT_CBV_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, "1")
            .status().unwrap();
        assert!(status.success());
        return;
    }
    #[repr(align(32))]
    struct Slot([u32; 8]);
    let mut slot = Slot([0; 8]);
    let handle = slot.0.as_mut_ptr() as u64;
    let layout = [0u64, 1, 0]; // one slot at byte offset 8
    let object = [layout.as_ptr() as u64, handle];
    let array = [object.as_ptr() as usize];
    let made = 1u8;
    crate::tablefill::persistent_tables(array.as_ptr() as usize, 1, &raw const made as usize, 0, 8);
    let mut state = State::default();
    state.set_table_noted(false, 0, handle, None);
    assert_eq!(state.table_slots[0][0].described, Described::Persistent(0));
    crate::descriptor::create_cbv(std::ptr::null(), &[0x1000, 0, 256, 0], handle);
    state.promoted_stage_cache.sync_epoch(make_epoch());
    let snap = insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 1, 0x1000);
    assert!(hit(&mut state));
    crate::descriptor::create_cbv(std::ptr::null(), &[0x2000, 0, 256, 0], handle);
    assert!(!persistent_tables_unchanged(&[snap]));
    assert!(!hit(&mut state));
}

#[test]
fn promoted_stage_cache_invalidates_on_write_texture_and_all_epochs_read_write_read() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    let base = make_epoch();

    // Simulate v0.7.3 `read -> write -> read` sequence:
    // 1) Read at indirect_epoch=2 populates cache and hits on consecutive read.
    state.promoted_stage_cache.sync_epoch(base);
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 0x1000, 0x2000);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_some());

    // 2) Intervening GPU write / barrier / dispatch / UAV draw advances `indirect_epoch` -> MUST miss!
    let mut after_write = base;
    after_write.indirect_epoch += 1;
    state.promoted_stage_cache.sync_epoch(after_write);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_none());

    // 3) Re-read after write re-populates with updated GPU VA.
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 0x3000, 0x4000);
    let hit = state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .expect("hit after re-read");
    assert_eq!(state.promoted_stage_cache.entry(hit.0, hit.1).args[0].value, 0x3000);

    // Verify EVERY single epoch component invalidates immediately.
    let mut current = after_write;
    let bumps: [fn(&mut PromotedStageEpoch); 9] = [
        |e| e.texture_writes += 1,
        |e| e.refresh_epoch += 1,
        |e| e.stage_seq += 1,
        |e| e.stage_moved += 1,
        |e| e.published += 1,
        |e| e.objects_emptied += 1,
        |e| e.live_serial += 1,
        |e| e.heap_key += 0x100,
        |e| e.list_id += 1,
    ];
    for bump in bumps {
        bump(&mut current);
        state.promoted_stage_cache.sync_epoch(current);
        assert!(state
            .promoted_stage_cache
            .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
            .is_none());
        insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 0x5000, 0x6000);
        assert!(state
            .promoted_stage_cache
            .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
            .is_some());
    }
}

#[test]
fn promoted_stage_cache_invalidates_on_tables_done_clear_reset_and_gen_wrap() {
    let mut state = State::default();
    let populate_slots = |state: &mut State| {
        state.placeholder_slots.insert(HELD_KEY, PlaceholderSlot { slot: 9, bias: 0 });
        state.const_raw_srv.insert((7, 0x1004, 64), 10);
    };
    let check_slots = |state: &State| {
        assert!(state.placeholder_slots.is_empty());
        assert!(state.const_raw_srv.is_empty());
    };
    let epoch = make_epoch();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    state.promoted_stage_cache.sync_epoch(epoch);
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 0x1000, 0x2000);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_some());

    // `tables_done` invalidates.
    populate_slots(&mut state);
    state.tables_done();
    check_slots(&state);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_none());

    // Re-populate, then `reset` / `clear` invalidates.
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    state.promoted_stage_cache.sync_epoch(epoch);
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 0x1000, 0x2000);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_some());
    populate_slots(&mut state);
    state.reset(std::ptr::null());
    check_slots(&state);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_none());

    populate_slots(&mut state);
    state.clear();
    check_slots(&state);

    // Generation u32::MAX wraparound must clear stale ways so gen=1 cannot alias old entries.
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    state.promoted_stage_cache.sync_epoch(epoch);
    state.promoted_stage_cache.generation = 1;
    insert_entry(&mut state, 0x5000, 0x9000, false, 0, 0, 0x1000, 0x2000);
    state.promoted_stage_cache.generation = u32::MAX;
    state.promoted_stage_cache.bump_generation();
    assert_eq!(state.promoted_stage_cache.generation, 1);
    check_slots(&state);
    assert!(state
        .promoted_stage_cache
        .lookup(0x5000, 0x9000, false, &state.graphics, &state.table_slots[0])
        .is_none());
}
