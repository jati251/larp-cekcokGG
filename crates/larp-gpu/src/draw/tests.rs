use super::*;

#[test]
fn sent_static_masks_are_consumed_once_and_isolated_by_bind_point() {
    // CBV, SRV, RTAS, static table, volatile SRV/UAV tables, sampler, UAV.
    let args = [Arg::Cbv, Arg::Srv, Arg::Srv, Arg::Table, Arg::Table, Arg::Table, Arg::Table, Arg::Uav];
    let send = |sent: &mut Sent, compute| {
        args.iter().enumerate().fold(0u64, |mask, (i, &arg)| {
            mask | (u64::from(sent.update(compute, i as u32, arg, 123)) << i)
        })
    };
    let mut sent = Sent::default();
    for compute in [false, true] {
        sent.begin(compute, (1, 0, 0, 0));
        assert_eq!(send(&mut sent, compute), 0xff);
        assert_eq!(send(&mut sent, compute), 0);
        sent.at(compute, 8).kind = Some(Arg::Constants);
    }
    for (epochs, expected) in [
        ((1, 0, 0, 0), 0), ((1, 1, 0, 0), 15), ((1, 1, 1, 0), 15), ((1, 1, 1, 1), 4),
    ] {
        sent.sync_epochs(false, epochs, 15, 4);
        assert_eq!(send(&mut sent, false), expected);
        assert_eq!(send(&mut sent, false), 0);
        assert_eq!(sent.at(false, 8).kind, Some(Arg::Constants));
        assert_eq!(send(&mut sent, true), 0);
    }
    // A dropped compute bind consumed only its first parameter.
    sent.sync_epochs(true, (1, 1, 1, 1), 15, 4);
    assert!(sent.update(true, 0, Arg::Cbv, 123));
    sent.sync_epochs(true, (1, 1, 1, 2), 15, 4);
    assert_eq!(send(&mut sent, true), 14);
    assert_eq!(send(&mut sent, false), 0);
    sent.sync_epochs(false, (2, 1, 1, 1), 15, 4);
    assert_eq!(sent.at(false, 8).kind, None);
    assert_eq!(send(&mut sent, false), 0xff);
    sent.begin(false, (2, 1, 1, 1)); // root or heap reset
    assert_eq!(send(&mut sent, false), 0xff);
    assert!(sent.update(false, 63, Arg::Srv, 1));
    assert!(!sent.update(false, 63, Arg::Srv, 1));
    sent.sync_epochs(false, (2, 2, 1, 1), 1 << 63, 0);
    assert_eq!(sent.dirty[0] & sent.visited, 1 << 63);
    assert!(sent.update(false, 63, Arg::Srv, 1));
    for _ in 0..2 {
        assert!(sent.update(false, 64, Arg::Srv, 1));
    }
}

#[test]
fn rectangles_refuse_a_vertex_range_whose_u32_sum_wraps() {
    let (first, count, stride, size) = (0xffff_fff0u32, 0x20u32, 4u64, 4096u64);
    // The u32 sum wraps to 16 vertices, 64 bytes: inside the buffer.
    assert_eq!(u64::from(first.wrapping_add(count)) * stride, 64);
    assert!(!vertices_fit(first, count, stride, size));
    assert!(vertices_fit(100, 300, 16, 6400));
    assert!(!vertices_fit(100, 301, 16, 6400));
    assert!(!vertices_fit(u32::MAX, u32::MAX, u64::MAX, u64::MAX));
}

#[test]
fn records_eq_nonzero_requires_every_bit_and_rejects_null() {
    assert!(!records_eq_nonzero(&[0; 4], &[0; 4]));
    for i in 0..4 {
        for bit in 0..64 {
            let mut a = [0; 4];
            a[i] = 1 << bit;
            assert!(records_eq_nonzero(&a, &a));
            assert!(!records_eq_nonzero(&a, &[0; 4]));
            let mut b = a;
            b[(i + 1) % 4] = 1;
            assert!(!records_eq_nonzero(&a, &b));
        }
    }
}

#[test]
fn read_entry_memo_requires_matching_slot_and_ready() {
    let mut memo = StagedMemo { enabled: true, ..Default::default() };
    let mut seen = Seen::default();
    seen.named.set(2);
    memo.insert(42, 12, true, 0, 0);
    let read = |seen: &mut Seen, word| memo.read_again(42, (10, 3), word, seen, |s, n, texture| {
        s.ready_with(n, ResourceType::Srv, texture, |_| {})
    });
    assert_eq!(read(&mut seen, 12), None);
    seen.texture.set(2);
    assert_eq!(read(&mut seen, 12), Some((true, Lasts::Textures)));
    assert_eq!(read(&mut seen, 11), None);
    seen.empty_list_bits();
    assert_eq!(read(&mut seen, 12), None);
}

fn transient_fixture() -> (Built, Seen, StagedScope) {
    let scope = StagedScope { heap_key: 1, list_id: 2, live_serial: 3, moved: 4, seq: 5, published: 6 };
    let mut seen = Seen::default();
    seen.named.set(0);
    seen.named.set(1);
    let mut built = Built {
        made: true, layout: 100, count: 2, chunk: 7, offset: 128, heap: 1, list: 2, live: 3,
        counts: Counts { moved: 4, ..Default::default() },
        entries: vec![((Lasts::Textures as u32) << LASTS_SHIFT) | (crate::tablefill::SRV << crate::tablefill::CLASS_SHIFT),
                      1 | (crate::tablefill::SRV << crate::tablefill::CLASS_SHIFT)],
        records: vec![[1, 2, 3, 4], [5, 6, 7, 8]], words: vec![10, 11], at: vec![1, 2],
        ..Default::default()
    };
    built.owe();
    (built, seen, scope)
}

#[test]
fn transient_alternating_collision_chain_requires_exact_records_and_shape() {
    let (a, seen, scope) = transient_fixture();
    let mut cache = TransientTableCache::default();
    cache.sync(0, scope);
    let h = TransientTableCache::hash(a.layout, a.count, &a.entries, &a.records);
    let mut b = Built::default();
    b.copy_standing(&a);
    b.offset = 256;
    b.records[1][3] ^= 1;
    let find = |cache: &mut TransientTableCache, built: &Built| {
        cache.lookup(h, built.layout, built.count, &built.entries, &built.records).map(|b| b.offset)
    };
    cache.remember(h, &a, (10, 2), 99, &seen);
    assert_eq!(find(&mut cache, &b), None);
    cache.remember(h, &b, (10, 2), 99, &seen); // force a full hash collision
    assert_eq!(find(&mut cache, &a), Some(128));
    assert_eq!(find(&mut cache, &b), Some(256));
    let mut other = Built::default();
    other.copy_standing(&a);
    other.entries[0] ^= 1 << crate::tablefill::CLASS_SHIFT;
    assert_eq!(find(&mut cache, &other), None);
    other.copy_standing(&a);
    other.records[0] = [0; 4];
    assert_eq!(find(&mut cache, &other), None);
    other.copy_standing(&a);
    other.count += 1;
    assert_eq!(find(&mut cache, &other), None);
    other.count -= 1;
    other.layout += 1;
    assert_eq!(find(&mut cache, &other), None);
    assert_eq!(find(&mut cache, &a), Some(128));
    cache.remember(h, &other, (10, 2), 99, &seen);
    assert_eq!(find(&mut cache, &b), None); // LRU
    assert_eq!(find(&mut cache, &a), Some(128));
}

#[test]
fn transient_scope_and_rollback_never_reuse_released_placements() {
    let (a, seen, scope) = transient_fixture();
    let mut state = State::default();
    let prime = |cache: &mut TransientTableCache| {
        cache.sync(0, scope);
        cache.remember(3, &a, (10, 2), 99, &seen);
    };
    let hits = |cache: &mut TransientTableCache| cache.lookup(3, a.layout, a.count, &a.entries, &a.records).is_some();
    for (part, changed) in [
        (1, scope), (0, StagedScope { heap_key: 7, ..scope }), (0, StagedScope { list_id: 7, ..scope }),
        (0, StagedScope { live_serial: 7, ..scope }), (0, StagedScope { moved: 7, ..scope }),
        (0, StagedScope { seq: 7, ..scope }), (0, StagedScope { published: 7, ..scope }),
    ] {
        let cache = &mut state.transient_tables;
        prime(cache);
        assert!(hits(cache));
        cache.sync(part, changed);
        assert!(!hits(cache));
        cache.sync(0, scope);
        assert!(!hits(cache));
    }
    for reset in [State::tables_done, State::clear] {
        prime(&mut state.transient_tables);
        reset(&mut state);
        state.transient_tables.sync(0, scope);
        assert!(!hits(&mut state.transient_tables));
    }
    prime(&mut state.transient_tables);
    assert!(state.try_table_slots(|_| None).is_none());
    state.transient_tables.sync(0, scope);
    assert!(!hits(&mut state.transient_tables));
    prime(&mut state.transient_tables);
    state.transient_tables.generation = u32::MAX;
    state.transient_tables.sync(1, scope);
    assert!(state.transient_tables.sets.is_empty());
}

#[test]
fn transient_rejects_null_refused_temporary_and_snapshot_entries() {
    let (mut b, mut seen, _) = transient_fixture();
    let eligible = |b: &Built, seen: &Seen| b.cacheable_transient((10, 2), 99, seen);
    assert!(eligible(&b, &seen));
    for own in [Own::Refused, Own::View, Own::Deferred, Own::Place] {
        b.entries[0] = (own as u32) << OWN_SHIFT;
        assert!(!eligible(&b, &seen)); // includes Constants::At even before an epoch change
    }
    b.words[0] = larp_shader::emit::CONSTANTS_IN_HEAP | 42;
    assert!(eligible(&b, &seen));
    b.entries[0] = 0;
    b.words[0] = 99;
    assert!(!eligible(&b, &seen));
    b.words[0] = 10;
    b.records[0] = [0; 4];
    assert!(!eligible(&b, &seen));
    b.records[0] = [1; 4];
    b.count = TRANSIENT_MAX_SLOTS + 1;
    assert!(!eligible(&b, &seen));
    b.count = 2;
    seen.named.clear();
    assert!(!eligible(&b, &seen));
}

#[test]
fn transient_hit_keeps_owed_reads_and_rechecks_readiness() {
    let (mut a, mut seen, _) = transient_fixture();
    let reads = Reads { named: &[], bits: &[], picks: &[0, 1], slot_bits: None };
    let mut hit = Built::default();
    hit.found.push(3);
    hit.copy_standing(&a);
    assert!(hit.found.is_empty());
    assert_eq!((hit.chunk, hit.offset), (7, 128));
    seen.read.set(1);
    let check = |b: &mut Built, seen: &mut Seen| b.check_transient_reads(reads, |word, kind, texture| {
        seen.ready_with((word - 10) as usize, kind, texture, |_| {}).is_some()
    });
    check(&mut hit, &mut seen);
    assert_eq!(hit.owed, 1);
    assert!(hit.owes(0) && !hit.owes(1));
    assert!(!hit.ready_for(reads)); // read_entry must run
    seen.texture.set(0);
    hit.copy_standing(&a);
    check(&mut hit, &mut seen);
    assert!(hit.ready_for(reads));
    for (now, slot) in [(Counts { textures: 1, ..a.counts }, 0), (Counts { buffers: 1, ..a.counts }, 1)] {
        hit.copy_standing(&a);
        hit.mark_dirty_owed(hit.counts.dirty_mask(now));
        assert_eq!(hit.owed, 1);
        assert!(hit.owes(slot));
    }
    a.entries[1] |= OWED;
    a.owe();
    hit.copy_standing(&a);
    check(&mut hit, &mut seen);
    assert!(hit.owes(1) && !hit.ready_for(reads));
}

#[test]
fn staged_memo_invalidates_on_scope_changes_and_epoch_wrap() {
    let mut memo = StagedMemo { enabled: true, ..Default::default() };
    let scope = StagedScope { heap_key: 1, list_id: 2, live_serial: 3, moved: 4, seq: 5, published: 6 };
    let mut seen = Seen::default();
    seen.named.set(2);
    let key = StagedMemo::key(&crate::descriptor::Record { generation: 3, i: 11, carried: [0; 5] });
    assert_eq!(key, (3 << 32) | 11);
    let mut hit = |memo: &StagedMemo, key, region| {
        memo.repeat(key, region, &mut seen, true, Some(11), |_, n, texture| {
            assert_eq!(n, 2);
            assert!(!texture);
            Some(Lasts::Buffers)
        }).map(|(e, _)| (e.slot, e.shape, e.bias()))
    };
    for changed in [
        StagedScope { heap_key: 7, ..scope },
        StagedScope { list_id: 7, ..scope },
        StagedScope { live_serial: 7, ..scope },
        StagedScope { moved: 7, ..scope },
        StagedScope { seq: 7, ..scope },
        StagedScope { published: 7, ..scope },
    ] {
        memo.sync(scope);
        memo.insert(key, 12, false, 11, 12);
        memo.sync(scope);
        assert_eq!(hit(&memo, key, (10, 3)), Some((12, 11, 12)));
        assert_eq!(hit(&memo, key, (10, 2)), None);
        assert_eq!(hit(&memo, key, (13, 3)), None);
        memo.sync(changed);
        assert_eq!(hit(&memo, key, (10, 3)), None);
        assert_eq!(memo.entries[StagedMemo::index(key)].key, key);
    }
    memo.insert(key, 12, false, 10, 0);
    assert_eq!(hit(&memo, key, (10, 3)), None); // typed view needs reinterpretation
    memo.epoch = 1;
    memo.insert(key, 12, false, 11, 12);
    memo.epoch = u16::MAX;
    memo.observe_move(99);
    assert_eq!(memo.epoch, 1);
    assert_eq!(hit(&memo, key, (10, 3)), None);
    memo.insert(0, 12, false, 11, 0);
    assert_eq!(hit(&memo, 0, (10, 3)), None);
    let collision = (1..).find(|&k| StagedMemo::index(k) == StagedMemo::index(key)).unwrap();
    memo.insert(collision, 12, false, 11, 0);
    assert_eq!(hit(&memo, key, (10, 3)), None);
}

#[test]
fn staged_memo_respects_seen_ready_and_does_not_skip_readable() {
    let mut memo = StagedMemo { enabled: true, ..Default::default() };
    let mut seen = Seen::default();
    let mut readable_calls = 0;
    let mut bind = |memo: &StagedMemo, seen: &mut Seen, kind, read, invalidate| {
        let result = memo.repeat(42, (10, 4), seen, read, None, |seen, n, texture| {
            seen.ready_with(n, kind, texture, |seen| {
                if invalidate {
                    seen.empty_list_bits();
                }
            })
        });
        if result.is_none() && read {
            readable_calls += 1;
        }
        result.map(|(_, lasts)| lasts)
    };
    memo.insert(42, 12, true, 2, 0);
    seen.texture.set(2);
    assert_eq!(bind(&memo, &mut seen, ResourceType::Srv, true, false), None); // unnamed
    seen.named.set(2);
    assert_eq!(bind(&memo, &mut seen, ResourceType::Srv, true, false), Some(Some(Lasts::Textures)));
    assert_eq!(bind(&memo, &mut seen, ResourceType::Uav, true, false), None);
    assert_eq!(bind(&memo, &mut seen, ResourceType::Srv, true, true), None);
    assert_eq!(bind(&memo, &mut seen, ResourceType::Srv, false, false), Some(None)); // owed
    memo.insert(42, 12, false, 11, 4);
    seen.read.set(2);
    assert_eq!(bind(&memo, &mut seen, ResourceType::Srv, true, false), Some(Some(Lasts::Buffers)));
    assert_eq!(bind(&memo, &mut seen, ResourceType::Srv, true, true), None);
    seen.object_read.set(2);
    assert_eq!(bind(&memo, &mut seen, ResourceType::Srv, true, false), Some(Some(Lasts::Opening)));
    seen.object_read.clear();
    assert_eq!(bind(&memo, &mut seen, ResourceType::Srv, true, false), None);
    assert_eq!(readable_calls, 5);
}

#[test]
fn table_const_raw_srv_reuses_within_epoch_and_invalidates_on_refresh_or_indirect_epoch() {
    let mut state = State::default();
    state.singles = SingleSlots { heap: 7, remaining: 9..32 };
    let key = (7, 0x1004, 256, 256, false);
    let bind = |s: &mut State, key| s.table_raw_slot(key, |s| s.singles.take(7)).unwrap();
    state.prepare_cbv_cache((12, 4), 8, 2);
    assert_eq!(bind(&mut state, key), (9, true));
    state.prepare_cbv_cache((12, 4), 8, 2);
    assert_eq!(bind(&mut state, key), (9, false));
    for other in [
        (8, 0x1004, 256, 256, false), (7, 0x2004, 256, 256, false),
        (7, 0x1004, 512, 256, false), (7, 0x1004, 256, 64, false),
    ] {
        assert!(state.table_raw_slot(other, |_| None).is_none());
    }
    let new = (7, 0x1004, 512, 256, false);
    assert!(state.try_table_slots(|s| {
        assert_eq!(bind(s, new), (10, true));
        None
    }).is_none());
    assert_eq!(bind(&mut state, key), (9, false));
    assert_eq!(bind(&mut state, new), (10, true));
    for (list, refresh, indirect, seq) in [(12, 5, 8, 2), (12, 5, 9, 2), (12, 5, 9, 3), (13, 5, 9, 3)] {
        state.prepare_cbv_cache((list, refresh), indirect, seq);
        assert!(state.table_const_raw_srv.is_empty());
        assert!(bind(&mut state, key).1);
    }
    state.tables_done();
    assert!(state.table_const_raw_srv.is_empty());
    state.table_const_raw_srv.insert(key, 9);
    state.clear();
    assert!(state.table_const_raw_srv.is_empty());
}

#[test]
fn world_draws_track_continuous_frames_and_reset_on_a_light_frame() {
    let world = WorldDraws::new();
    assert_eq!(world.elapsed(), None);
    assert!(!world.presented(499));
    assert!(world.presented(999));
    let start = world.since_ms.load(Ordering::Relaxed);
    assert_ne!(start, 0);
    assert!(world.elapsed().is_some());
    assert!(world.presented(1600));
    assert_eq!(world.since_ms.load(Ordering::Relaxed), start);
    assert!(!world.presented(2099));
    assert_eq!(world.elapsed(), None);
    assert!(world.presented(2599));
    assert!(world.elapsed().is_some());
    assert!(!world.presented(0));
    assert_eq!(world.elapsed(), None);
}

#[test]
fn promoted_texture_write_refreshes_only_texture_readiness_and_keeps_both_slots() {
    let mut state = State::default();
    let buffer = (7, 3, 1, 11);
    let texture = (7, 4, 1, 2);
    state.prepare_table_srv_cache((12, 4), 2, 1);
    state.table_srv_slot_cache.insert(buffer, PromotedTableSlot::buffer(17, 4));
    state.table_srv_slot_cache.insert(
        texture,
        PromotedTableSlot { slot: 18, bias: 0, steady: Some(Steady::Texture), texture_writes: 8 },
    );
    let mut reads = 0;
    for writes in [8, 9, 9] {
        state.prepare_table_srv_cache((12, 4), 2, 1);
        let slot = state.table_srv_slot_cache.get_mut(&buffer).unwrap();
        assert_eq!(slot.reuse(ResourceType::Srv, false, writes, || panic!("buffer refreshed")).unwrap(), (17, 4));
        let slot = state.table_srv_slot_cache.get_mut(&texture).unwrap();
        let binding = slot.reuse(ResourceType::Srv, false, writes, || {
            reads += 1;
            Ok(Some(Steady::Texture))
        });
        assert_eq!(binding.unwrap(), (18, 0));
        assert_eq!(reads, writes - 8);
    }
    state.prepare_table_srv_cache((12, 5), 2, 1);
    assert!(state.table_srv_slot_cache.is_empty());
}

#[test]
fn promoted_table_hits_repeat_unsteady_reads_and_writes_unless_staged() {
    let mut slot = PromotedTableSlot { slot: 17, bias: 4, steady: None, texture_writes: 0 };
    let mut reads = 0;
    for _ in 0..2 {
        let binding = slot.reuse(ResourceType::Srv, false, 0, || {
            reads += 1;
            Ok(None)
        });
        assert_eq!(binding.unwrap(), (17, 4));
    }
    assert_eq!(reads, 2);
    assert!(slot.reuse(ResourceType::Srv, false, 0, || Err(UploadUnavailable)).is_err());
    assert!(slot.reuse(ResourceType::Srv, true, 0, || panic!("already staged")).is_ok());

    let mut steady = PromotedTableSlot { steady: Some(Steady::Read), ..slot };
    assert!(steady.reuse(ResourceType::Srv, false, 0, || panic!("still ready")).is_ok());
    assert!(steady.reuse(ResourceType::Uav, false, 0, || Err(UploadUnavailable)).is_err());
    assert!(steady.reuse(ResourceType::Uav, true, 0, || panic!("already declared")).is_ok());
}

#[test]
fn promoted_piece_read_write_read_replaces_the_cpu_snapshot() {
    let mut state = State::default();
    let key = (7, 3, 16);
    let direct = (8, 1, 16);
    let system = [1u8, 2, 3, 4];
    let mut scratch = [0xff; 16];
    let mut read = |epoch, unwritten: Option<u64>| {
        state.prepare_srv_cache((12, 4), epoch, 2);
        if let Some(hit) = state.cached_srv(key) {
            return hit;
        }
        match unwritten {
            Some(from) => state.pad_unwritten_piece(key, from, system.len(), 0x9000, &mut scratch).unwrap(),
            None => state.cache_srv_snapshot(key, 0xa000),
        }
    };
    assert_eq!(read(4, Some(system.as_ptr() as u64)), (0x9000, 0));
    let other = [0xffu8; 4];
    assert_eq!(read(4, Some(other.as_ptr() as u64)), (0x9000, 0)); // scratch hit, no second CPU read
    // gpu_written makes readable_unwritten return None for the same piece.
    assert_eq!(read(5, None), (0xa000, 0));
    assert_eq!(&scratch[..4], &system);
    assert_eq!(&scratch[4..], &[0; 12]);
    assert!(!state.srv_gpu_cache.contains_key(&key));
    state.srv_gpu_cache.insert(direct, (0xb000, 4));
    state.prepare_srv_cache((12, 4), 6, 2);
    assert_eq!(state.cached_srv(key), None);
    assert_eq!(state.cached_srv(direct), Some((0xb000, 4)));
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated D3D12 device and buffer registry"]
fn promoted_constants_after_unrelated_barrier_reuse_cpu_scratch() {
    let list = crate::host::host().expect("D3D12 host").new_list().unwrap();
    let mut state = State::default();
    list.bump_indirect_epoch();
    let mut bytes = [0u8; 512];
    let base = bytes.as_mut_ptr() as u64;
    let address = base + 4;
    crate::shadow::register(1, base, bytes.len() as u64);
    let shadow = crate::shadow::find(address, 16).unwrap();
    assert_ne!(shadow.gpu(address) % 256, 0);
    let mut slot = [0u64; 4];
    let handle = slot.as_mut_ptr() as u64;
    crate::descriptor::create_cbv(std::ptr::null_mut(), &[address as u32, (address >> 32) as u32, 16, 0], handle);
    state.set_table(false, 0, handle);
    state.prepare_cbv_cache(list.refresh_key(), list.indirect_epoch(), crate::descriptor::stage::seq());
    let first = state.promoted_cbv_gpu(&list, false, 0, 0).unwrap();
    assert_ne!(first, 0);
    assert_eq!(state.cbv_gpu_cache[&(address, 16)].gpu, first);
    assert_eq!(state.cbv_gpu_cache[&(address, 16)].fill, Some(CbvFill::Title));
    let reuse = State::cbv_scratch_reuse_enabled();
    list.bump_indirect_epoch();
    state.prepare_cbv_cache(list.refresh_key(), list.indirect_epoch(), crate::descriptor::stage::seq());
    let second = state.promoted_cbv_gpu(&list, false, 0, 0).unwrap();
    if reuse {
        assert_eq!(second, first);
    } else {
        assert_ne!(second, first);
    }
    state.set_table(true, 0, handle);
    assert_eq!(state.promoted_cbv_gpu(&list, true, 0, 0).unwrap(), second);
    assert_eq!(state.promoted_srv_gpu(&list, true, 0, 0, 16, &mut true).unwrap(), (second, 0));
    let fills = list.table_fill_destinations(address);
    let expected_fills = if reuse { 1 } else { 2 };
    assert_eq!(fills.len(), expected_fills);
    let short = state.promoted_srv_gpu(&list, false, 0, 0, 32, &mut true).unwrap();
    assert_ne!(short.0, second);
    let both = list.table_fill_destinations(address);
    assert_eq!(both.len(), expected_fills + 1);
    // A loose window starting in the null page is declined. No memory
    // at this synthetic address is read or submitted.
    assert!(crate::shadow::find(0x10004, 16).is_none());
    assert!(state.promoted_constant_shadow(&list, 0x10004, 16).unwrap().is_none());
    shadow.gpu_writes(&list, address + 16, 4);
    assert_eq!(promoted_mirror_source(&list, address, 16), PromotedSource::Cpu);
    shadow.gpu_writes(&list, address + 12, 4);
    list.bump_indirect_epoch();
    state.prepare_cbv_cache(list.refresh_key(), list.indirect_epoch(), crate::descriptor::stage::seq());
    assert_eq!(promoted_mirror_source(&list, address, 16), PromotedSource::Card);
    assert_ne!(state.promoted_cbv_gpu(&list, false, 0, 0).unwrap(), second);
    assert!(!state.cbv_gpu_cache.contains_key(&(address, 16)));
    list.close();
    for value in [0x25, 0x76] {
        bytes[4..20].fill(value);
        crate::host::host().unwrap().execute(&[&list]);
        let mut actual = [0u8; 32];
        assert!(crate::host::read_title(fills[expected_fills - 1] as *const u8, &mut actual[..16]));
        assert_eq!(&actual[..16], &[value; 16]);
        assert!(crate::host::read_title(both[expected_fills] as *const u8, &mut actual));
        assert_eq!(&actual[..16], &[value; 16]);
        assert_eq!(&actual[16..], &[0; 16]);
    }
    list.reset();
    state.prepare_cbv_cache(list.refresh_key(), list.indirect_epoch(), crate::descriptor::stage::seq());
    assert!(state.cbv_gpu_cache.is_empty());
    list.close();
    list.release();
    crate::shadow::unregister(1, base);
}

#[test]
fn promoted_shadow_is_optional_only_for_ordered_cpu_fills() {
    let missing = || Ok(None::<u64>);
    assert!(PromotedSource::Cpu.shadow::<u64>(|| panic!("unnecessary lookup")).unwrap().is_none());
    assert!(PromotedSource::Flight.shadow(missing).unwrap().is_none());
    assert!(PromotedSource::Flight.shadow::<u64>(|| Err(UploadUnavailable)).is_err());
    assert!(PromotedSource::Card.shadow(missing).is_err());
}

#[test]
fn promoted_same_list_write_forces_card_reads_for_padded_srv_and_cbv() {
    let mut state = State::default();
    let srv = (7, 3, 16);
    let cbv = (0x1004, 4);
    let no_flights = |_, _| false;
    state.prepare_srv_cache((12, 4), 0, 2);
    state.prepare_cbv_cache((12, 4), 0, 2);
    assert_eq!(promoted_source(cbv.0 as usize, 4, false, no_flights), PromotedSource::Cpu);
    state.cache_srv_snapshot(srv, 0x9000);
    state.cache_cbv(cbv, 0x9100, Some(CbvFill::Title));

    // A store on this list advances the epoch before it is a flight.
    // Both reads miss and must use the shadow, even on a second miss
    // after the caches have already observed the new epoch.
    for epoch in [1, 1, 2] {
        state.prepare_srv_cache((12, 4), epoch, 2);
        state.prepare_cbv_cache((12, 4), epoch, 2);
        assert_eq!(state.cached_srv(srv), None);
        assert_eq!(state.cached_cbv_with(cbv, CbvFill::Title, true, || {
            promoted_source(cbv.0 as usize, cbv.1 as usize, true, no_flights) == PromotedSource::Cpu
        }), None);
        assert_eq!(promoted_source(cbv.0 as usize, cbv.1 as usize, true, no_flights), PromotedSource::Card);
    }
}

#[test]
fn promoted_cpu_fills_exclude_in_flight_writes_to_the_source() {
    let writes = |from, to| from < 0x1020 && 0x1010 < to;
    assert_eq!(promoted_source(0x1000, 20, false, writes), PromotedSource::Flight);
    assert_eq!(promoted_source(0x101c, 8, false, writes), PromotedSource::Flight);
    assert_eq!(promoted_source(0x1000, 16, false, writes), PromotedSource::Cpu); // only the zero padding overlaps
    assert_eq!(promoted_source(0x1020, 4, false, writes), PromotedSource::Cpu);
    assert_eq!(promoted_source(0x101c, 8, true, writes), PromotedSource::Card);
}

#[test]
fn promoted_cbv_scratch_expires_on_indirect_epoch_change() {
    let mut state = State::default();
    let range = (0x1004, 64);
    state.prepare_cbv_cache((12, 4), 8, 2);
    state.cache_cbv(range, 0x9000, None);
    state.prepare_cbv_cache((12, 4), 8, 2);
    assert_eq!(state.cached_cbv(range, CbvFill::Title, || panic!()), Some(0x9000));
    state.prepare_cbv_cache((12, 4), 9, 2);
    assert_eq!(state.cached_cbv(range, CbvFill::Title, || panic!()), None);
    assert!(state.cbv_gpu_cache.is_empty());
}

#[test]
fn deferred_cbvs_revalidate_independently_and_raw_slots_expire() {
    let mut s = State::default();
    let a = (0x10004, 16);
    let b = (0x20004, 32);
    s.prepare_cbv_cache((1, 2), 0, 3);
    s.cache_cbv(a, 0x100, Some(CbvFill::Title));
    s.cache_cbv(b, 0x200, Some(CbvFill::Fed));
    for heap in [1, 2] {
        s.const_raw_srv.insert((heap, a.0, a.1), heap as u32);
    }
    s.prepare_cbv_cache((1, 2), 0, 3);
    assert_eq!(s.const_raw_srv.len(), 2);
    assert_eq!(s.cached_cbv((a.0, 15), CbvFill::Title, || panic!()), None);
    s.prepare_cbv_cache((1, 2), 8, 3);
    assert!(s.const_raw_srv.is_empty());
    assert_eq!(s.cached_cbv_with(a, CbvFill::Title, true, || true), Some(0x100));
    assert_eq!(s.cached_cbv_with(a, CbvFill::Title, true, || panic!()), Some(0x100));
    assert_eq!(s.cbv_gpu_cache[&b].epoch, 0);
    s.prepare_cbv_cache((1, 2), 12, 3);
    assert_eq!(s.cached_cbv_with(b, CbvFill::Fed, true, || true), Some(0x200));
    assert_eq!(s.cached_cbv_with(a, CbvFill::Fed, true, || panic!()), None);
    s.prepare_cbv_cache((1, 2), 13, 3);
    assert_eq!(s.cached_cbv_with(b, CbvFill::Fed, true, || false), None);
    assert!(s.cbv_gpu_cache.is_empty());
    // A failed allocation does not cache the temporary zero.
    s.cache_cbv(b, 0, None);
    assert_eq!(s.cached_cbv_with(b, CbvFill::Fed, true, || panic!()), None);
    s.cache_cbv(b, 0x300, None);
    assert_eq!(s.cached_cbv_with(b, CbvFill::Fed, true, || panic!()), Some(0x300));
}

#[test]
fn disabled_cbv_revalidation_always_misses_stale_epoch_entries() {
    let mut s = State::default();
    let range = (0x10004, 16);
    s.prepare_cbv_cache((1, 2), 4, 3);
    s.cache_cbv(range, 0x100, Some(CbvFill::Title));
    assert_eq!(s.cached_cbv_with(range, CbvFill::Title, false, || panic!()), Some(0x100));
    s.prepare_cbv_cache((1, 2), 5, 3);
    assert_eq!(s.cached_cbv_with(range, CbvFill::Title, false, || panic!()), None);
    assert!(s.cbv_gpu_cache.is_empty());
}

#[test]
fn cbv_scope_and_epoch_reuse_invalidate_all_entries() {
    let mut s = State::default();
    for (id, refresh, epoch, seq) in [(2, 1, 5, 1), (1, 2, 5, 1), (1, 1, 5, 2), (1, 2, 6, 2), (1, 1, 0, 1)] {
        s.prepare_cbv_cache((1, 1), 5, 1);
        s.cache_cbv((0x10004, 16), 0x100, Some(CbvFill::Title));
        s.const_raw_srv.insert((1, 0x10004, 16), 7);
        s.prepare_cbv_cache((id, refresh), epoch, seq);
        assert!(s.cbv_gpu_cache.is_empty() && s.const_raw_srv.is_empty());
    }
}

#[test]
fn cbv_revalidation_rejects_ambiguous_sources_and_uses_exact_bytes() {
    use crate::host::FillDisposition::*;
    for kind in [CbvFill::Fed, CbvFill::Title] {
        assert_eq!(kind.deferred(AtClose, true), None);
        assert_eq!(kind.deferred(Redirected, true), None);
        assert_eq!(kind.deferred(DeferredOriginal, false), None);
        assert_eq!(kind.deferred(DeferredOriginal, true), Some(kind));
    }
    let mut s = State::default();
    let range = (0x10004u64, 16u32);
    for (from, to, late, expected) in [
        (0x10003, 0x10004, true, true), (0x10003, 0x10005, true, false),
        (0x10013, 0x10014, true, false), (0x10014, 0x10015, true, true),
        (0x10000, 0x10100, true, false), (0x10000, 0x10100, false, true),
    ] {
        s.prepare_cbv_cache((1, 1), 0, 1);
        s.cache_cbv(range, 0x100, Some(CbvFill::Title));
        s.prepare_cbv_cache((1, 1), 1, 1);
        let hit = s.cached_cbv_with(range, CbvFill::Title, true, || {
            promoted_source(range.0 as usize, range.1 as usize, false,
                |a, b| late && a < to && from < b) == PromotedSource::Cpu
        });
        assert_eq!(hit.is_some(), expected);
    }
    assert!(!s.cbv_fill_range((u64::MAX - 3, 4)));
    s.upload_block(range.0 + 15, 1);
    assert!(!s.cbv_fill_range(range));
    assert!(s.cbv_fill_range((range.0, 15)));
    let bytes = [0u8; 64];
    let base = bytes.as_ptr() as usize;
    assert!(crate::regions::take(base + 15, 4));
    let partial = s.cbv_fill_range((base as u64, 16));
    let adjacent = s.cbv_fill_range((base as u64, 15));
    assert!(crate::regions::untake(base + 15));
    assert!(!partial && adjacent);
}

#[test]
fn resolved_quad_mask_suppresses_only_empty_draws_without_stage_stores() {
    assert!(skip_masked_draw(Quad::Pixels(0, false), || false));
    assert!(!skip_masked_draw(Quad::Pixels(0, false), || true));
    assert!(!skip_masked_draw(Quad::Pixels(1, true), || panic!("visible")));
    assert!(!skip_masked_draw(Quad::Whole, || panic!("whole")));
}

#[test]
fn indexed_rectangles_request_a_lazy_pipeline_before_classifying_it() {
    use IndexedDraw::{Ready, Unavailable, Unsupported};

    const TRIANGLE_LIST: u32 = 4;
    let indexed = Ready { pipeline: 42, expand_rects: false };
    let expanded = Ready { pipeline: 42, expand_rects: true };
    let mut requests = 0;
    let mut request = || {
        requests += 1;
        (requests > 1).then_some((42, RectMode::GeometryShader))
    };
    assert_eq!(resolve_indexed(RECTANGLES, &mut request), Unavailable);
    assert_eq!(resolve_indexed(RECTANGLES, request), indexed);
    assert_eq!(requests, 2);

    let draw = |topology, mode| resolve_indexed(topology, || Some((42, mode)));
    assert_eq!(draw(RECTANGLES, RectMode::None), Unsupported);
    assert_eq!(draw(RECTANGLES, RectMode::ExpandTriangles), expanded);
    assert_eq!(draw(TRIANGLE_LIST, RectMode::None), indexed);
    assert_eq!(draw(TRIANGLE_LIST, RectMode::ExpandTriangles), indexed);
}

#[cfg(feature = "diagnostics")]
#[test]
fn preparation_failures_separate_steps_and_paths_across_workers() {
    use PrepFailure::{Bind, Geometry, Pipeline, Setup};
    use PrepPath::{Direct, Indirect};

    let shards = [DrawCounterShard::new(), DrawCounterShard::new()];
    shards[0].failed(Direct, Pipeline);
    shards[1].failed(Direct, Pipeline);
    shards[0].failed(Direct, Geometry);
    shards[1].failed(Indirect, Bind);
    shards[0].failed(Indirect, Setup);
    shards[1].failed(Indirect, Setup);
    assert_eq!(Direct.take(&shards), [2, 0, 1, 0]);
    assert_eq!(Indirect.take(&shards), [0, 1, 0, 2]);
}

#[cfg(feature = "diagnostics")]
#[test]
fn preparation_failure_drains_only_consume_the_requested_interval_and_path() {
    use PrepFailure::{Bind, Geometry, Pipeline, Setup};
    use PrepPath::{Direct, Indirect};

    let shards = [DrawCounterShard::new()];
    shards[0].failed(Indirect, Pipeline);
    shards[0].failed(Direct, Bind);
    assert_eq!(Direct.take(&shards), [0, 1, 0, 0]);
    assert_eq!(Direct.take(&shards), [0; 4]);
    shards[0].failed(Direct, Setup);
    shards[0].failed(Indirect, Geometry);
    assert_eq!(Indirect.take(&shards), [1, 0, 1, 0]);
    assert_eq!(Indirect.take(&shards), [0; 4]);
    assert_eq!(Direct.take(&shards), [0, 0, 0, 1]);
}

#[test]
fn graphics_bind_marker_matches_the_dump_layout() {
    use std::mem::{offset_of, size_of};

    assert_eq!(size_of::<GraphicsBindMarker>(), 80);
    assert_eq!(offset_of!(GraphicsBindMarker, tag), 0);
    assert_eq!(offset_of!(GraphicsBindMarker, blob), 8);
    assert_eq!(offset_of!(GraphicsBindMarker, list_id), 40);
    assert_eq!(offset_of!(GraphicsBindMarker, list), 48);
    assert_eq!(offset_of!(GraphicsBindMarker, pso), 56);
    assert_eq!(offset_of!(GraphicsBindMarker, root), 64);
    assert_eq!(offset_of!(GraphicsBindMarker, mesh), 72);
    assert_eq!(offset_of!(GraphicsBindMarker, prewarmed), 73);
    assert_eq!(offset_of!(GraphicsBindMarker, compute_list), 74);
    assert_eq!(offset_of!(GraphicsBindMarker, compute_pso), 75);
    assert_eq!(offset_of!(GraphicsBindMarker, has_pso_unk), 76);
    assert_eq!(offset_of!(GraphicsBindMarker, has_root_unk), 77);
}

#[test]
fn complete_binding_after_a_missing_target_must_refresh_the_gbuffer() {
    let resolve = |handle: u64| (handle != 0).then_some(handle);
    let incomplete = [1, 2, 0, 3, 4, 5, 6];
    let surviving: Vec<_> = incomplete.into_iter().filter_map(resolve).collect();
    let complete = [1, 2, 3, 4, 5, 6];
    assert!(!same_target_views(incomplete.len(), &surviving, &complete, resolve));
    assert!(same_target_views(complete.len(), &surviving, &complete, resolve));
    assert!(!same_target_views(complete.len(), &surviving, &[1, 2, 0, 4, 5, 6], resolve));
    assert!(!same_target_views(complete.len(), &surviving, &[1, 2, 4, 3, 5, 6], resolve));
}

#[test]
fn persistent_snapshot_keeps_whole_records_and_out_of_layout_halves_across_rewrites() {
    let mut table = [[1u64, 2, 3, 4], [5, 6, 7, 8], [9, 10, 11, 12]];
    let built = Built {
        entries: vec![2 | (crate::tablefill::UAV << crate::tablefill::CLASS_SHIFT), 0, 3],
        ..Default::default()
    };
    let reads = Reads { named: &[], bits: &[], picks: &[], slot_bits: None };
    let mut snapshot = TableSnapshot::default();
    let capture = |snapshot: &mut TableSnapshot, table: &[[u64; 4]]| {
        snapshot.capture(&built, None, true, 0, reads, &[8, 24], |k| {
            table_handle(table.as_ptr() as u64, table.len() as u32, k)
        });
    };
    capture(&mut snapshot, &table);
    table.fill([99; 4]);
    let address = table.as_ptr() as u64;
    assert_eq!(crate::descriptor::record_words(table_handle(address, 3, 2)), [99; 4]);
    assert_eq!(table_handle(address, 3, 3), 0);
    assert_eq!(snapshot.entries, [[9, 10, 11, 12], [1, 2, 3, 4], [0; 4]]);
    assert_eq!(snapshot.halves, [[5, 6, 7, 8], [0; 4]]);
    capture(&mut snapshot, &table);
    assert_eq!(snapshot.entries, [[99; 4], [99; 4], [0; 4]]);
    assert_eq!(snapshot.halves, [[99; 4], [0; 4]]);
    assert!(built.records.is_empty());
}

#[test]
fn transient_half_dwords_stays_on_standing_fast_path() {
    let mut heap = crate::descriptor::test_view_heap();
    let mut records = [[0u64; 4]; 32];
    heap.start = records.as_mut_ptr() as u64;
    let mut live = crate::descriptor::stage::Live::default();
    live.begin();
    let reads = Reads { named: &[], bits: &[], picks: &[1], slot_bits: None };
    let halves = [8, 9];
    let mut built = Built {
        made: true,
        words: vec![13, 17],
        count: 2,
        chunk: 7,
        offset: 96,
        ..Default::default()
    };
    let words = built.words.as_ptr();
    let now = Counts::default();
    assert!(!built.reuse_standing(now, reads, 2, true, &halves, |_, _| true));
    // R16_UINT uses the standing words. R16_FLOAT needs exactly one
    // unsigned twin, even when two half dwords name the same entry.
    for format in [57, 54] {
        let desc = [format, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        crate::descriptor::create_srv(std::ptr::null(), std::ptr::null(), &desc, heap.start + 32);
        let mut snapshot = TableSnapshot::default();
        snapshot.capture(&built, Some(heap.start), true, 0, reads, &halves, |k| table_handle(heap.start, 32, k));
        let mut expected = Vec::new();
        half_twins(&live, &halves, &snapshot.halves, &mut expected);
        assert!(built.reuse_standing(now, reads, 2, false, &halves, |_, _| false));
        let mut twins = Vec::new();
        snapshot.capture_halves(&halves, |k| table_handle(heap.start, view_records_in(&heap, heap.start), k));
        half_twins(&live, &halves, &snapshot.halves, &mut twins);
        assert_eq!(twins, expected);
        assert_eq!(twins.len(), usize::from(format == 54));
        let placed = built.placement(3, At::Slot(3), 2, !twins.is_empty(), None);
        if format == 57 {
            let p = placed.unwrap();
            assert!(matches!(p.source, Source::Table(At::Slot(3))));
            assert_eq!((p.slot, p.chunk, p.offset, p.len), (3, 7, 96, 2));
        } else {
            assert!(placed.is_none());
            assert!(matches!(&twins[0].2, View::Shader(_, Some(desc)) if desc[0] == 57));
        }
        assert!(built.made);
        assert_eq!(built.words, [13, 17]);
        assert_eq!(built.words.as_ptr(), words);
    }
}

#[test]
fn persistent_byte_view_miss_requires_a_guarded_snapshot() {
    let mut built = Built {
        made: true,
        words: vec![13, 17],
        bytes: vec![1],
        chunk: 7,
        offset: 96,
        ..Default::default()
    };
    let reads = Reads { named: &[], bits: &[2], picks: &[], slot_bits: Some(&[2]) };
    let now = Counts::default();
    assert!(!built.reuse_standing(now, reads, 2, true, &[], |_, _| false));
    assert!(built.reuse_standing(now, reads, 2, true, &[], |chunk, offset| (chunk, offset) == (7, 96)));
}

#[test]
fn boxed_lists_are_reused_after_reset() {
    let mut state = State::default();
    state.set_table_noted(false, 0, 0x2000, Some(0xAA));
    let transient = std::ptr::from_ref(state.built_mut(false, At::Slot(0)).as_ref());
    let persistent = std::ptr::from_ref(state.built_mut(false, At::Persistent(1)).as_ref());
    state.reset(std::ptr::null());
    assert_eq!(std::ptr::from_ref(state.built_mut(false, At::Slot(0)).as_ref()), transient);
    assert_eq!(std::ptr::from_ref(state.built_mut(false, At::Persistent(1)).as_ref()), persistent);
}

#[test]
fn standing_snapshot_refreshes_named_and_picked_entries_in_layout_order() {
    let mut built = Built {
        entries: vec![65 | OWED, 1 | OWED, 7],
        at: vec![0; 66],
        words: vec![0; 66],
        ..Default::default()
    };
    built.at[65] = 1;
    built.at[1] = 2;
    built.at[7] = 3;
    built.owe();
    let mut named = vec![None; 66];
    named[65] = Some(ResourceType::Srv);
    let reads = Reads { named: &named, bits: &[0, 2], picks: &[1, 3, 7, 65, 100], slot_bits: None };
    let mut snapshot = TableSnapshot::default();
    let mut records = [[42u64; 4]; 66];
    let table = records.as_ptr() as u64;
    snapshot.capture(&built, Some(table), true, 0, reads, &[8], |k| table_handle(table, 66, k));
    records = std::array::from_fn(|k| [k as u64; 4]);
    let table = records.as_ptr() as u64;
    let mut visited = Vec::new();
    snapshot.capture(&built, None, false, 0, reads, &[], |k| {
        visited.push(k);
        table_handle(table, 66, k)
    });
    assert_eq!(visited, [65, 1]);
    assert_eq!(snapshot.entries[..2], [[65; 4], [1; 4]]);
    assert!(snapshot.halves.is_empty());

    // A buffer invalidation makes slot 7 owed again. It also needs
    // its record when the stage takes a byte view without owed work.
    let dirty = built.counts.dirty_mask(Counts { buffers: 1, ..Default::default() });
    records[7] = [107; 4];
    snapshot.capture(&built, None, false, dirty, reads, &[], |k| table_handle(records.as_ptr() as u64, 66, k));
    assert_eq!(snapshot.entries[2], [107; 4]);
    built.bytes.push(7);
    records[7] = [207; 4];
    snapshot.capture(&built, None, false, 0, reads, &[], |k| table_handle(records.as_ptr() as u64, 66, k));
    assert_eq!(snapshot.entries[2], [207; 4]);
}

#[test]
fn standing_snapshot_limits_guarded_reads_to_owed_and_slot_views() {
    let mut built = Built {
        entries: vec![65, 1 | OWED, 2, 3, 64 | OWED, 66],
        at: vec![0; 67],
        words: vec![0; 67],
        bytes: vec![65, 2, 3, 66],
        ..Default::default()
    };
    for (i, &e) in built.entries.iter().enumerate() {
        built.at[(e & crate::tablefill::INDEX) as usize] = i as u16 + 1;
    }
    built.owe();
    let mut named = [None; 67];
    for k in [1, 2, 3] {
        named[k] = Some(ResourceType::Srv);
    }
    let reads = Reads { named: &named, bits: &[0b1110], picks: &[2, 64, 65, 66], slot_bits: Some(&[4, 2]) };
    let mut snapshot = TableSnapshot::default();
    let records: [[u64; 4]; 67] = std::array::from_fn(|k| [k as u64; 4]);
    let mut visit = |reads, dirty| {
        let mut visited = Vec::new();
        snapshot.capture(&built, None, false, dirty, reads, &[3 * 8], |k| {
            visited.push(k);
            table_handle(records.as_ptr() as u64, 67, k)
        });
        assert_eq!(snapshot.halves, [[3; 4]]);
        visited
    };
    // The final read is the independent half view. A named pick is read once.
    assert_eq!(visit(reads, 0), [1, 2, 64, 65, 3]);
    assert_eq!(visit(Reads { slot_bits: Some(&[]), ..reads }, 0), [1, 64, 3]);
    assert_eq!(visit(Reads { slot_bits: None, ..reads }, 0), [1, 2, 3, 64, 65, 66, 3]);
    assert_eq!(visit(reads, 1 << Lasts::Buffers as u8), [1, 2, 3, 64, 65, 66, 3]);
}

#[test]
fn compact_entry_preserves_every_walk_flag_and_layout_bit() {
    assert_eq!(size_of::<Option<Entry>>(), 8);
    let layout = (1 << LASTS_SHIFT) - 1;
    for own in [Own::None, Own::View, Own::Refused, Own::Place, Own::Deferred] {
        for lasts in [Lasts::Buffers, Lasts::Opening, Lasts::List, Lasts::Textures] {
            for owed in [false, true] {
                let entry = Entry { word: u32::MAX, owed, lasts, own };
                let bits = walked(u32::MAX, &entry);
                assert_eq!(bits & layout, layout);
                assert_eq!(bits & OWED != 0, owed);
                assert_eq!(Lasts::of(bits), lasts);
                assert!(Own::of(bits) == own);
            }
        }
    }
}

#[test]
fn table_scratch_survives_a_failed_bind_and_drops_oversized_storage_on_reset() {
    let mut state = State::default();
    state.clear();
    assert!(state.scratch.tables.is_none());
    let failed = state.with_table_scratch(|_, scratch| {
        scratch.words.push(7);
        scratch.starts.push(Placed { slot: 0, source: Source::Own(0), len: 1, chunk: 0, offset: 0 });
        scratch.twins.push((0, View::Constant(1, 8), View::Constant(2, 8)));
        None::<()>
    });
    assert!(failed.is_none());
    let saved = state.scratch.tables.as_deref().unwrap();
    assert!(saved.twins.is_empty());
    let ptr = std::ptr::from_ref(saved);
    state.with_table_scratch(|_, scratch| {
        assert_eq!(std::ptr::from_ref(scratch), ptr);
        assert!(scratch.words.is_empty() && scratch.starts.is_empty());
        scratch.words.reserve(crate::host::KEEP_BYTES / size_of::<u32>() + 1);
        scratch.snapshot.entries.reserve(crate::host::KEEP_BYTES / size_of::<[u64; 4]>() + 1);
        scratch.snapshot.halves.push([1; 4]);
        scratch.selected.push(2);
        scratch.twins.push((2, View::Constant(3, 8), View::Constant(4, 8)));
        scratch.viewed.push((2, ResourceType::Srv, 0));
        scratch.kinds.push(Some(ResourceType::Srv));
    });
    assert!(state.scratch.tables.as_deref().unwrap().twins.is_empty());
    state.clear();
    let saved = state.scratch.tables.as_deref().unwrap();
    assert_eq!(saved.words.capacity(), 0);
    assert_eq!(saved.snapshot.entries.capacity(), 0);
    assert!(saved.snapshot.halves.is_empty());
    assert!(saved.selected.is_empty() && saved.viewed.is_empty() && saved.kinds.is_empty());
}

#[test]
fn a_direct_entry_restands_with_the_staged_slot_after_a_move() {
    let mut built = Built { entries: vec![0], words: vec![0], at: vec![0], ..Default::default() };
    let direct = Entry { word: 17, owed: false, lasts: Lasts::List, own: Own::View };
    assert!(built.write_entry(0, 0, [0; 4], &direct));
    built.owe();
    let reads = Reads { named: &[], bits: &[1], picks: &[], slot_bits: None };
    let now = Counts { moved: 1, ..Default::default() };
    assert!(!built.reuse_standing(now, reads, 1, false, &[], |_, _| false));
    let staged = Entry { word: 42, owed: false, lasts: Lasts::Textures, own: Own::None };
    assert!(built.write_entry(0, 0, [0; 4], &staged));
    built.owe();
    built.counts = now;
    assert!(built.reuse_standing(now, reads, 1, false, &[], |_, _| false));
    assert_eq!(built.words, [42]);
    assert_eq!(built.entries[0] >> OWN_SHIFT, Own::None as u32);
}

#[test]
fn descriptor_rebuild_updates_the_binding_and_owed_work_with_or_without_snapshots() {
    // Entry zero names slot 65, in the second word of the owed mask.
    let mut built = Built::default();
    built.entries.push(65);
    built.words.resize(66, 0);
    built.at.resize(66, 0);
    built.prepare_snapshots(0);
    let pending = Entry { word: 17, owed: true, lasts: Lasts::Textures, own: Own::None };
    assert!(built.write_entry(0, 0, [1; 4], &pending));
    built.owe();
    assert_eq!((built.words[65], built.at[65]), (17, 1));
    assert!(built.owes(65) && !built.owes(0));
    assert_eq!(built.records.capacity(), 0);

    // A transient fill can resolve to the same slot with different work.
    built.prepare_snapshots(1);
    let ready = Entry { word: 17, owed: false, lasts: Lasts::List, own: Own::Place };
    assert!(!built.write_entry(0, 1, [2; 4], &ready));
    built.owe();
    assert!(!built.owes(65));
    assert_eq!(Lasts::of(built.entries[0]), Lasts::List);
    assert_eq!(built.records[0], [2; 4]);

    built.prepare_snapshots(0);
    let replacement = Entry { word: 19, ..pending };
    assert!(built.write_entry(0, 0, [3; 4], &replacement));
    built.owe();
    assert_eq!(built.words[65], 19);
    assert!(built.owes(65));
    assert!(built.records.is_empty());
}

#[test]
fn forgetting_a_heap_drops_only_that_heaps_picks() {
    let (gone, kept) = (usize::MAX - 1, usize::MAX - 2);
    {
        let mut guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = guard.get_or_insert_with(Default::default);
        picks.insert(gone, Picks::default());
        picks.insert(kept, Picks::default());
    }

    forget_heap_at(gone);

    let guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
    let picks = guard.as_ref().expect("the cache is made");
    assert!(!picks.contains_key(&gone), "the destroyed heap's picks must go");
    assert!(picks.contains_key(&kept), "another heap's picks must stay");
    drop(guard);
    forget_heap_at(kept);
}

#[test]
fn standing_byte_views_respect_slot_and_read_masks() {
    let mut named = [None; 64];
    named[63] = Some(ResourceType::Srv);
    let reads = Reads { named: &named, bits: &[1 << 63], picks: &[64], slot_bits: None };
    assert!(!reads.needs_byte_views(&[]));
    assert!(reads.needs_byte_views(&[127]));
    assert!(!Reads { slot_bits: Some(&[]), ..reads }.needs_byte_views(&[63, 64]));

    let slots = Reads { slot_bits: Some(&[1 << 63, 3]), ..reads };
    assert!(slots.needs_byte_views(&[63]));
    assert!(slots.needs_byte_views(&[64]));
    assert!(!Reads { slot_bits: Some(&[1, 2]), ..reads }.needs_byte_views(&[63, 64]));
    assert!(!slots.needs_byte_views(&[65, 128]));
}

#[test]
fn upload_refusal_leaves_root_uav_vacant_and_an_ordinary_null_cached() {
    let mut slots = crate::host::FastMap::default();
    let address = Some(0x20000);
    let failed = root_uav_slot(&mut slots, 7, address, |_| Err(UploadUnavailable), |_| panic!("took a slot"));
    assert!(failed.is_none());
    assert!(slots.is_empty());

    let retry = root_uav_slot(&mut slots, 7, address, |_| Ok(None), |view| {
        assert!(view.is_none());
        Some(42)
    });
    assert!(matches!(retry, Some((42, None))));
    let hit = root_uav_slot(&mut slots, 7, address, |_| panic!("resolved again"), |_| panic!("made again"));
    assert!(matches!(hit, Some((42, None))));
    let unset = root_uav_slot(&mut slots, 7, None, |_| panic!("unset address"), |_| Some(43));
    assert!(matches!(unset, Some((43, None))));
}

#[test]
fn upload_refusal_does_not_supply_zero_bias() {
    let roots = [Root::View(0x20004, 0)];
    assert!(view_bias(&roots, &[], 0, |_| Err(UploadUnavailable)).is_err());
    assert_eq!(view_bias(&roots, &[], 0, |_| Ok(None)).unwrap(), 0);
    assert_eq!(view_bias(&roots, &[], 0, |_| Ok(Some(4))).unwrap(), 4);
    assert_eq!(view_bias(&roots, &[], 1, |_| panic!("unset view")).unwrap(), 0);
}

#[test]
fn upload_refusal_only_blocks_stages_that_read_the_missing_slot() {
    // A scratch CBV already owns the last dynamic slot. A staged UAV
    // still owes a read. Neither depends on the missing middle SRV.
    let mut built = Built {
        made: true,
        words: vec![17, 0, 23],
        entries: vec![0, 1, 2],
        at: vec![1, 2, 3],
        ..Built::default()
    };
    built.reset_owing();
    let scratch = Entry { word: 17, owed: false, lasts: Lasts::List, own: Own::Place };
    let missing = Entry::unavailable(false, 0).unwrap();
    let uav = Entry { word: 23, owed: true, lasts: Lasts::Buffers, own: Own::None };
    built.write_entry(0, 0, [2; 4], &scratch);
    built.write_entry(1, 0, [3; 4], &missing);
    built.write_entry(2, 0, [4; 4], &uav);
    let mut mask = 0;
    built.note_owed(1, missing.owed, missing.lasts, &mut mask);
    built.note_owed(2, uav.owed, uav.lasts, &mut mask);
    let first = Reads { named: &[], bits: &[1], picks: &[], slot_bits: None };
    let second = Reads { bits: &[2], ..first };
    let selected = Reads { picks: &[1], ..first };
    assert_eq!(built.words, [17, 0, 23]);
    assert!(built.ready_for(first));
    assert!(!built.ready_for(second));
    assert!(!built.ready_for(selected));
    assert!(Entry::unavailable(true, 0).is_none());
    assert!(Own::of(built.entries[1]) == Own::Deferred);
    assert!(Own::of(built.entries[2]) != Own::Deferred);
    // A moved staged slot or a matching carried record cannot require
    // another dynamic slot for the unread descriptor.
    let kept = Some((Own::of(built.entries[1]), built.words[1]));
    let retaken = Entry::keep_deferred(false, kept).unwrap();
    assert!(retaken.owed && retaken.word == 0);
    assert_eq!(walked(built.entries[1], &retaken), built.entries[1]);
    assert!(Entry::keep_deferred(true, kept).is_none());
    assert!(Entry::keep_deferred(false, Some((Own::None, 0))).is_none());
    assert!(Entry::keep_deferred(false, None).is_none());
    let original = built.entries.clone();
    let recovered = Entry { word: 19, owed: false, lasts: Lasts::List, own: Own::None };
    assert!(built.resolve_deferred(1, 1, &recovered));
    assert!(built.made && built.ready_for(second) && built.ready_for(selected));
    assert_eq!(built.words, [17, 19, 23]);
    assert_eq!(built.entries[0], original[0]);
    assert_eq!(built.entries[2], original[2]);
    assert!(built.owes(2) && !built.owes(1));
    assert_eq!(built.owed, 1);
}

#[test]
fn upload_refusal_discards_partial_retake_and_restores_unused_slots() {
    let mut state = State::default();
    state.singles = SingleSlots { heap: 7, remaining: 12..14 };
    state.list_views.insert((7, 1), 11);
    state.byte_views.insert((8, [1; 4], 0), 12);
    let mut built = Built { made: true, words: vec![11], ..Built::default() };
    for prior in [false, true] {
        built.prior = prior;
        let result = state.try_stand(&mut built, |state, built| {
            let slot = state.singles.take(7)?;
            assert_eq!(slot, 12);
            built.words[0] = slot;
            state.list_views.insert((7, 0), slot);
            // Fail after a refill on an unregistered synthetic heap.
            assert_eq!(state.singles.take(7), Some(13));
            state.dynamic.push((7, 30, SINGLES_AT_ONCE));
            state.singles = SingleSlots { heap: 7, remaining: 31..30 + SINGLES_AT_ONCE };
            state.list_views.insert((7, 2), 30);
            state.last_list_view = (7, 2, 30);
            None
        });
        assert!(result.is_none());
        assert!(!built.made && !built.prior);
        assert!(state.dynamic.is_empty());
        assert!(!state.has_list_view(7, 2));
        assert_eq!(state.list_views.len(), 1);
        assert_eq!(state.list_views[&(7, 1)], 11);
        assert_eq!(state.byte_views[&(8, [1; 4], 0)], 12);
    }
    let result = state.try_table_slots(|state| {
        let slot = state.singles.take(7)?;
        state.byte_views.insert((7, [2; 4], 0), slot);
        None
    });
    assert!(result.is_none());
    assert!(!state.byte_views.contains_key(&(7, [2; 4], 0)));
    state.try_table_slots(|state| {
        let slot = state.singles.take(7)?;
        state.byte_views.insert((7, [2; 4], 0), slot);
        Some(())
    }).unwrap();
    assert_eq!(state.byte_views[&(7, [2; 4], 0)], 12);
    assert_eq!(state.singles.take(7), Some(13));
}

#[test]
fn exact_bundle_refill_preserves_both_unused_descriptor_ranges() {
    let mut state = State::default();
    // One single from a batch of 16, then a 25-view bundle from a batch of 64.
    state.dynamic.push((7, 2, 16));
    state.singles = SingleSlots { heap: 7, remaining: 3..18 };
    state.hold_bundle_batch(7, 18, 25, 64);
    // Neither tail fits 48. The new allocation has no tail of its own.
    state.hold_bundle_batch(7, 82, 48, 48);
    assert_eq!(state.dynamic, [(7, 2, 16), (7, 18, 64), (7, 82, 48)]);
    assert_eq!(state.singles.remaining.len() + state.bundle_slots.remaining.len(), 54);
    assert_eq!(state.singles.run(7, 15), Some(3));
    assert_eq!(state.bundle_slots.run(7, 39), Some(43));
    assert_eq!(state.singles.take(7), None);
    assert_eq!(state.bundle_slots.run(7, 1), None);
}

#[test]
fn partial_bundle_refill_keeps_the_two_larger_same_heap_ranges() {
    for (used, next, single, bundle) in [(1, 25, 3, 68), (2, 24, 67, 4)] {
        let mut state = State::default();
        state.dynamic.push((7, 2, 16));
        state.singles = SingleSlots { heap: 7, remaining: 2 + used..18 };
        state.hold_bundle_batch(7, 18, 25, 64);
        assert_eq!(state.bundle_slots.run(7, next), Some(43));
        // Both old tails (15 and 14) are too short for 24. Under pressure
        // the heap grants 32, so caching the fresh 8 would strand 14.
        state.hold_bundle_batch(7, 82, 24, 32);
        assert_eq!(state.dynamic, [(7, 2, 16), (7, 18, 64), (7, 82, 32)]);
        assert_eq!(state.bundle_slots.run(7, 15), None);
        assert_eq!(state.bundle_slots.run(7, 14), Some(bundle));
        assert_eq!(state.singles.run(7, 15), Some(single));
        assert_eq!(state.bundle_slots.take(7), None);
        assert_eq!(state.singles.take(7), None);
    }
}

#[test]
fn partial_bundle_refill_compares_only_the_displaced_range_on_this_heap() {
    // The fresh 8 wins a tie, replaces 7, and replaces a foreign 14.
    // Keep a local 14 even when the single cursor is on another heap.
    let cases = [(7, 7, 31, 106), (7, 7, 32, 106), (8, 7, 25, 68), (7, 8, 25, 106)];
    for (single_heap, bundle_heap, next, start) in cases {
        let mut state = State::default();
        state.dynamic.push((single_heap, 2, 16));
        state.singles = SingleSlots { heap: single_heap, remaining: 3..18 };
        state.hold_bundle_batch(bundle_heap, 18, 25, 64);
        assert_eq!(state.bundle_slots.run(bundle_heap, next), Some(43));
        state.hold_bundle_batch(7, 82, 24, 32);
        assert_eq!(state.bundle_slots.run(8, 1), None);
        assert_eq!(state.bundle_slots.run(7, 8), Some(start));
        assert_eq!(state.singles.run(single_heap, 15), Some(3));
    }
}

#[test]
fn refused_single_returns_to_the_batch_it_came_from() {
    let mut state = State::default();
    state.singles = SingleSlots { heap: 7, remaining: 12..13 };
    state.bundle_slots = SingleSlots { heap: 7, remaining: 41..43 };
    let slot = state.singles.take(7).unwrap();
    assert!(state.finish_held_view(7, slot, Err(UploadUnavailable)).is_err());
    assert_eq!(state.singles.take(7), Some(12));
    assert_eq!(state.singles.take(7), None);
    for _ in 0..3 {
        let slot = state.bundle_slots.run(7, 1).unwrap();
        assert_eq!(slot, 41);
        assert!(state.finish_held_view(7, slot, Err(UploadUnavailable)).is_err());
        assert_eq!(state.singles.remaining, 13..13);
    }
    assert_eq!(state.bundle_slots.run(7, 2), Some(41));
}

#[test]
fn adjacent_batches_never_reissue_a_published_slot_on_refusal() {
    let mut state = State::default();
    state.singles = SingleSlots { heap: 7, remaining: 12..13 };
    state.bundle_slots = SingleSlots { heap: 7, remaining: 13..15 };
    let published = state.singles.take(7).unwrap();
    assert!(state.finish_held_view(7, published, Ok((None, HeldViewKind::Placeholder))).is_ok());
    assert_eq!(state.singles.take(7), None);
    let refused = state.bundle_slots.run(7, 1).unwrap();
    assert!(state.finish_held_view(7, refused, Err(UploadUnavailable)).is_err());
    assert_eq!(state.singles.remaining, 13..13);
    assert_eq!(state.bundle_slots.run(7, 2), Some(13));

    // The same numeric cursor on another heap must never match.
    state.singles = SingleSlots { heap: 8, remaining: 16..18 };
    state.bundle_slots = SingleSlots { heap: 7, remaining: 15..16 };
    let refused = state.bundle_slots.run(7, 1).unwrap();
    assert!(state.finish_held_view(7, refused, Err(UploadUnavailable)).is_err());
    assert_eq!(state.singles.remaining, 16..18);
    assert_eq!(state.bundle_slots.remaining, 15..16);
}

#[test]
fn single_slots_are_taken_in_order_from_the_current_heap() {
    let mut slots = SingleSlots { heap: 4, remaining: 12..14 };
    assert_eq!(slots.take(4), Some(12));
    assert_eq!(slots.take(4), Some(13));
    assert_eq!(slots.take(4), None);
    let mut slots = SingleSlots { heap: 4, remaining: 14..16 };
    assert_eq!(slots.take(5), None);
    assert_eq!(slots.take(4), None);
}

#[test]
fn fixed_function_state_equality_checks_exact_bits() {
    let vp1 = D3D12_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: 1920.0,
        Height: 1080.0,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    };
    let mut vp_neg_zero = vp1;
    vp_neg_zero.TopLeftX = -0.0;
    assert!(viewports_eq(&[vp1], &[vp1]));
    assert!(!viewports_eq(&[vp1], &[vp_neg_zero]));
    assert!(!viewports_eq(&[vp1], &[vp1, vp1]));

    let r1 = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    let r2 = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
    assert!(rects_eq(&[r1], &[r1]));
    assert!(!rects_eq(&[r1], &[r2]));

    assert!(f32_array_eq(&[0.0, 1.0], &[0.0, 1.0]));
    assert!(!f32_array_eq(&[0.0, 1.0], &[-0.0, 1.0]));
    assert!(f32_array_eq(&[f32::NAN, 1.0], &[f32::NAN, 1.0]));
}

#[test]
fn promoted_scratch_addresses_expire_on_table_release_and_state_clear() {
    let mut state = State::default();
    for reset in [State::tables_done, State::clear] {
        state.cache_cbv((0x1004, 64), 0x2000, Some(CbvFill::Fed));
        state.fed_srv_pad_cache.insert((0x1004, 4, 16), 0x2100);
        reset(&mut state);
        assert!(state.cbv_gpu_cache.is_empty());
        assert!(state.fed_srv_pad_cache.is_empty());
    }
}

#[test]
fn state_clear_and_replay_flags_behave_consistently() {
    let mut s = State::default();
    s.topology = 4;
    s.topology_set = true;
    s.host_topology = Some(4);
    s.host_pipeline = 0x1234;
    s.host_roots = [0x11, 0x22];
    s.host_heaps = [0x33, 0x44];

    s.mark_replay_needed(true);
    assert!(s.pending_replay);
    assert!(s.dirty_targets);
    assert_eq!(s.host_pipeline, 0);
    assert_eq!(s.host_roots, [0; 2]);
    assert_eq!(s.host_heaps, [0; 2]);
    assert_eq!(s.host_topology, None);
    assert!(s.topology_set);

    s.clear();
    assert!(s.pending_replay);
    assert!(!s.dirty_targets);
    assert!(!s.topology_set);
    assert_eq!(s.topology, 0);
}

#[test]
fn convergence_reserves_only_the_space_needed_at_chunk_rollover() {
    let mut slab = PlaceSlab::default();
    let mut room = 1 << 20;
    let mut words = vec![0u32; room];
    // One short table and sixteen maximum-length tables. A slab refill
    // for the first copy would force another chunk for the rest.
    for len in [4, 16 * usize::from(u16::MAX)] {
        slab.place_with(
            1,
            PlaceRequest::Converge(len),
            |n| {
                let offset = words.len() - room;
                room = room.checked_sub(n.next_multiple_of(4))?;
                Some(((), 1, offset as u64 * 4, words[offset..].as_mut_ptr()))
            },
            |_, _| Some(()),
        ).unwrap();
    }
    assert_eq!(room, 12);
}

#[test]
fn place_slab_geometric_refills_alignment_isolation_and_oom_fallback() {
    assert_eq!(PlaceSlab::align_words(0), Some(4));
    assert_eq!(PlaceSlab::align_words(1), Some(4));
    assert_eq!(PlaceSlab::align_words(4), Some(4));
    assert_eq!(PlaceSlab::align_words(5), Some(8));
    assert_eq!(PlaceSlab::align_words(usize::MAX), None);

    struct MockArena {
        base: [*mut u32; 2],
        used: [usize; 2],
        calls: Vec<usize>,
    }
    impl MockArena {
        fn alloc(&mut self, words: usize, idx: usize) -> Option<(usize, usize, u64, *mut u32)> {
            self.calls.push(words);
            let aligned = words.max(1).next_multiple_of(4);
            let chunk = if idx == 0 { 0x1000usize } else { 0x2000usize };
            if self.used[idx] + aligned > 16384 {
                return None;
            }
            let pos = self.used[idx];
            self.used[idx] += aligned;
            // SAFETY: `pos + aligned <= 16384` inside the live arena buffer.
            Some((chunk, chunk, pos as u64 * 4, unsafe { self.base[idx].add(pos) }))
        }
    }

    let mut arena0 = vec![0u32; 16384];
    let mut arena1 = vec![0u32; 16384];
    let mut mock = MockArena {
        base: [arena0.as_mut_ptr(), arena1.as_mut_ptr()],
        used: [0, 0],
        calls: Vec::new(),
    };
    let mut viewed_chunks = std::collections::HashSet::new();
    let mut slab = PlaceSlab::default();

    // First small request allocates a 256-word slab, then carves without extra allocs.
    let (c0, off0, p0) = slab
        .place_with(
            1,
            PlaceRequest::Table(5),
            |w| mock.alloc(w, 0),
            |c, buf| {
                if viewed_chunks.contains(&c) {
                    return Some(());
                }
                buf?;
                viewed_chunks.insert(c);
                Some(())
            },
        )
        .unwrap();
    assert_eq!((c0, off0), (0x1000, 0));
    assert_eq!(mock.calls, [PLACE_SLAB_MIN_WORDS]);
    // SAFETY: `p0` has at least 5 words reserved in `arena0`.
    unsafe { std::slice::from_raw_parts_mut(p0, 5) }.copy_from_slice(&[11, 12, 13, 14, 15]);

    let (c1, off1, p1) = slab
        .place_with(
            1,
            PlaceRequest::Table(1),
            |w| mock.alloc(w, 0),
            |c, buf| {
                if viewed_chunks.contains(&c) {
                    return Some(());
                }
                buf?;
                viewed_chunks.insert(c);
                Some(())
            },
        )
        .unwrap();
    assert_eq!((c1, off1), (0x1000, 32));
    assert_eq!(mock.calls.len(), 1, "in-slab carve must not call alloc");
    // SAFETY: `p1` has 4 words reserved at offset 32 bytes (word 8).
    unsafe { *p1 = 99 };
    assert_eq!(slab.active_for(1), (0x1000, PLACE_SLAB_MIN_WORDS - 12, 0x1000));

    // Oversized request (> slab_words / 2) goes direct without clobbering active slab,
    // and updates `latest_chunk` when placed in a newer chunk.
    let (c_big, off_big, _) = slab
        .place_with(
            1,
            PlaceRequest::Table(400),
            |w| mock.alloc(w, 1),
            |c, buf| {
                if viewed_chunks.contains(&c) {
                    return Some(());
                }
                buf?;
                viewed_chunks.insert(c);
                Some(())
            },
        )
        .unwrap();
    assert_eq!((c_big, off_big), (0x2000, 0));
    assert_eq!(mock.calls, [PLACE_SLAB_MIN_WORDS, 400]);
    assert_eq!(slab.active_for(1), (0x1000, PLACE_SLAB_MIN_WORDS - 12, 0x2000));

    // Drain the rest of the first slab, then trigger geometric refills up to MAX.
    let rem = slab.active_for(1).1;
    let _ = slab
        .place_with(1, PlaceRequest::Table(rem), |w| mock.alloc(w, 0), |c, _| viewed_chunks.contains(&c).then_some(()))
        .unwrap();
    assert_eq!(slab.active_for(1).1, 0);

    for expected_slab in [512usize, 1024, PLACE_SLAB_MAX_WORDS, PLACE_SLAB_MAX_WORDS] {
        let before_calls = mock.calls.len();
        let _ = slab
            .place_with(1, PlaceRequest::Table(4), |w| mock.alloc(w, 0), |c, _| viewed_chunks.contains(&c).then_some(()))
            .unwrap();
        assert_eq!(mock.calls[before_calls], expected_slab);
        slab.retire();
        assert_eq!(slab.active_for(1), (0, 0, 0x1000));
    }

    // Heap switch (`view(chunk, None) == None`) refuses to reuse unviewed slab and allocates with buffer.
    let _ = slab
        .place_with(1, PlaceRequest::Table(4), |w| mock.alloc(w, 0), |c, _| viewed_chunks.contains(&c).then_some(()))
        .unwrap();
    let mut heap2_views = std::collections::HashSet::new();
    let before_calls = mock.calls.len();
    let (c_h2, _, _) = slab
        .place_with(
            1,
            PlaceRequest::Table(4),
            |w| mock.alloc(w, 1),
            |c, buf| {
                if heap2_views.contains(&c) {
                    return Some(());
                }
                buf?;
                heap2_views.insert(c);
                Some(())
            },
        )
        .unwrap();
    assert_eq!(c_h2, 0x2000);
    assert_eq!(mock.calls.len(), before_calls + 1);
    assert!(heap2_views.contains(&0x2000));

    // View creation failure leaves slab uncorrupted.
    let snapshot_before = slab.active_for(1);
    let failed = slab.place_with(
        1,
        PlaceRequest::Table(2000),
        |w| mock.alloc(w, 1),
        |_c, _buf| None,
    );
    assert!(failed.is_none());
    assert_eq!(slab.active_for(1), snapshot_before);

    // Slab OOM falls back to exact `alloc(n)` cleanly.
    let mut oom_requests = Vec::new();
    let fell_back = slab.place_with(
        2,
        PlaceRequest::Table(12),
        |w| {
            oom_requests.push(w);
            if w == PLACE_SLAB_MIN_WORDS {
                None
            } else {
                mock.alloc(w, 1)
            }
        },
        |c, _| viewed_chunks.contains(&c).then_some(()),
    );
    assert!(fell_back.is_some());
    assert_eq!(oom_requests, [PLACE_SLAB_MIN_WORDS, 12]);
    // New list resets refill progression and cannot reuse list 1's slab.
    assert_eq!(slab.next_slab_words(3), PLACE_SLAB_MIN_WORDS);
    assert_eq!(slab.active_for(1), (0, 0, 0));

    // Verify the carved writes landed at the exact non-overlapping offsets.
    assert_eq!(&arena0[0..5], &[11, 12, 13, 14, 15]);
    assert_eq!(arena0[8], 99);
}

#[test]
fn choose_target_chunk_prefers_fitting_slab_then_latest_chunk_and_converges() {
    let mk = |slot, source, len, chunk, offset| Placed { slot, source, len, chunk, offset };

    // Single-chunk stage returns its chunk directly.
    let single = [mk(0, Source::Table(At::Slot(0)), 8, 10, 0), mk(1, Source::Table(At::Slot(1)), 12, 10, 32)];
    assert_eq!(choose_target_chunk(&single, false, 20, 100, true, 20), 10);

    // Multi-chunk with an active viewed slab in `starts` that fits `away` picks the slab chunk.
    let multi = [mk(0, Source::Table(At::Slot(0)), 8, 10, 0), mk(1, Source::Table(At::Slot(1)), 12, 20, 0)];
    assert_eq!(choose_target_chunk(&multi, false, 10, 12, true, 20), 10);
    // Unviewed or too-small slab falls through to `latest_chunk`.
    assert_eq!(choose_target_chunk(&multi, false, 10, 12, false, 20), 20);
    assert_eq!(choose_target_chunk(&multi, false, 10, 8, true, 20), 20);

    // Newer `latest_chunk` (30) not yet in `starts = [10, 20]` is targeted directly so
    // an active slab on 30 is preserved and both tables converge in one round.
    assert_eq!(choose_target_chunk(&multi, false, 30, 64, true, 30), 30);

    // Without slab or `latest_chunk`, prefer `Source::Own`, else chunk with most words.
    let with_own = [mk(0, Source::Table(At::Slot(0)), 24, 10, 0), mk(1, Source::Own(0), 4, 20, 0)];
    assert_eq!(choose_target_chunk(&with_own, true, 0, 0, false, 0), 20);
    assert_eq!(choose_target_chunk(&with_own, false, 0, 0, false, 0), 10);

    // End-to-end 3-round convergence simulation with an older slab retired before copying.
    let mut backing = vec![0u32; 1024];
    let base = backing.as_mut_ptr();
    let mut cursor = 0usize;
    let mut slab = PlaceSlab::default();
    // Install an older slab on chunk 10 with only 4 words left, while `latest_chunk` is 20.
    slab.install(7, 10, 0, base, 8, 4);
    slab.note_direct(7, 20);
    let mut starts = [
        mk(0, Source::Own(0), 6, 10, 0),
        mk(1, Source::Own(6), 10, 20, 0),
    ];
    let src_words: [u32; 16] = std::array::from_fn(|i| i as u32 + 1);
    let (slab_chunk, slab_rem, latest_chunk) = slab.active_for(7);
    let mut target = choose_target_chunk(&starts, true, slab_chunk, slab_rem, true, latest_chunk);
    assert_eq!(target, 20);
    let mut rounds = 0;
    for _ in 0..3 {
        let away: usize = starts.iter().filter(|p| p.chunk != target).map(|p| p.len).sum();
        if away == 0 {
            break;
        }
        rounds += 1;
        if slab.list == 7 && slab.chunk != target {
            slab.retire();
        }
        let (chunk, offset, to) = slab
            .place_with(
                7,
                PlaceRequest::Converge(away),
                |w| {
                    let aligned = w.max(1).next_multiple_of(4);
                    let pos = cursor;
                    cursor += aligned;
                    // SAFETY: `cursor <= 1024` within `backing`.
                    Some((20usize, 20usize, pos as u64 * 4, unsafe { base.add(pos) }))
                },
                |_, _| Some(()),
            )
            .unwrap();
        let mut at = 0;
        for p in starts.iter_mut().filter(|p| p.chunk != target) {
            let Source::Own(start) = p.source else { unreachable!() };
            // SAFETY: `away` words reserved at `to`.
            unsafe { std::ptr::copy_nonoverlapping(src_words[start..].as_ptr(), to.add(at), p.len) };
            (p.chunk, p.offset) = (chunk, offset + at as u64 * 4);
            at += p.len;
        }
        target = chunk;
    }
    assert_eq!(rounds, 1);
    assert!(starts.iter().all(|p| p.chunk == 20));
    let word_off = (starts[0].offset / 4) as usize;
    assert_eq!(&backing[word_off..word_off + 6], &[1, 2, 3, 4, 5, 6]);
}

#[test]
fn set_table_noted_preserves_prior_and_resets_clears_slab_and_views() {
    let mut s = State::default();
    s.set_table_noted(false, 0, 0x1000, Some(0xAAA0));
    assert!(!s.table_slots[0][0].built.prior);
    assert!(!s.table_slots[0][0].built.made);
    assert_eq!(s.table_slots[0][0].described, Described::Transient(0xAAA0));

    // Simulate a completed transient build at slot 0.
    s.table_slots[0][0].built.made = true;
    s.table_slots[0][0].built.layout = 0xAAA0;

    // First transient rebind captures `prior = true`; redundant second rebind keeps it.
    s.set_table_noted(false, 0, 0x2000, Some(0xAAA0));
    assert!(s.table_slots[0][0].built.prior);
    assert!(!s.table_slots[0][0].built.made);
    s.set_table_noted(false, 0, 0x3000, Some(0xAAA0));
    assert!(s.table_slots[0][0].built.prior);

    // Intervening unfilled bind followed by a new transient fill still preserves `prior`.
    s.set_table_noted(false, 0, 0x4000, None);
    assert!(s.table_slots[0][0].built.prior);
    s.set_table_noted(false, 0, 0x5000, Some(0xAAA0));
    assert!(s.table_slots[0][0].built.prior);
    assert_eq!(s.table_slots[0][0].described, Described::Transient(0xAAA0));

    // After a failed stand consumes `prior` without setting `made`, `prior` stays false.
    s.table_slots[0][0].built.prior = false;
    s.table_slots[0][0].built.made = false;
    s.set_table_noted(false, 0, 0x6000, Some(0xAAA0));
    assert!(!s.table_slots[0][0].built.prior);

    // `has_list_view` never confuses chunk 0 (`null_constants`) with a scratch chunk view.
    let heap_key = 0xDEADusize;
    s.list_views.insert((heap_key, 0), 7);
    assert!(!s.has_list_view(heap_key, 0));
    s.list_views.insert((heap_key, 0xBEEF), 42);
    assert!(s.has_list_view(heap_key, 0xBEEF));
    assert_eq!(s.last_list_view, (heap_key, 0xBEEF, 42));
    assert!(!s.has_list_view(heap_key + 1, 0xBEEF));

    // `tables_done()` clears slab, list_views, own_table_cache, and SlotTable prior/made.
    s.table_slots[0][0].built.prior = true;
    s.own_table_cache.insert((0xBEEF, 0, 1), (0xBEEF, 64, 8));
    s.place_slab.note_direct(9, 0xBEEF);
    s.tables_done();
    assert!(!s.table_slots[0][0].built.prior);
    assert!(s.list_views.is_empty());
    assert!(s.own_table_cache.is_empty());
    assert_eq!(s.last_list_view, (0, 0, 0));
    assert_eq!(s.place_slab.active_for(9), (0, 0, 0));
}
