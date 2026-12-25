use super::*;

#[test]
fn fault_lookup_skips_either_busy_shadow_table() {
    let busy = BUFFERS.write().unwrap();
    assert!(near(1).contains("unavailable (buffers)"));
    drop(busy);
    let _busy = LOOSE.write().unwrap();
    assert!(near(1).contains("unavailable (loose)"));
}

#[test]
fn empty_sweep_still_refreshes_the_ram_gate_without_a_lock() {
    let loose = RwLock::new(BTreeMap::<_, Arc<()>>::new());
    let mut sampled = false;
    let_go_idle_from(
        &loose,
        &Mutex::new(Vec::new()),
        |have_windows| {
            assert!(!have_windows);
            assert!(loose.try_write().is_ok());
            sampled = true;
            None
        },
        |_, _| panic!("checked an empty map"),
        |_| panic!("retired an empty batch"),
    );
    assert!(sampled);
}

#[test]
fn handout_during_sampling_prevents_eviction_but_not_card_pruning() {
    let key = (1, 4);
    let loose = RwLock::new(BTreeMap::from([(key, Arc::new(4))]));
    let live = Arc::downgrade(&loose.read().unwrap()[&key]);
    let dead = Arc::new(0);
    let carded = Mutex::new(vec![Arc::downgrade(&dead), live.clone()]);
    drop(dead);
    let mut held = None;
    let_go_idle_from(
        &loose,
        &carded,
        |have_windows| {
            assert!(have_windows);
            held = Some(loose.try_write().unwrap()[&key].clone());
            Some(0)
        },
        |_, _| panic!("checked a window held by a second owner"),
        |_| panic!("retired a live window"),
    );
    assert!(Arc::ptr_eq(&loose.read().unwrap()[&key], &held.unwrap()));
    let cards = carded.lock().unwrap();
    assert_eq!(cards.len(), 1);
    assert!(cards[0].ptr_eq(&live));
}

#[test]
fn eligibility_is_locked_and_retirement_uses_one_unlocked_batch() {
    for (available, expected_ms) in [(None, 10_000), (Some(0), 2_000), (Some(3 << 30), 5_000)] {
        let loose = RwLock::new(BTreeMap::from([
            ((1, 4), Arc::new(4)),
            ((2, 8), Arc::new(8)),
            ((3, 20), Arc::new(20)),
        ]));
        let mut retired = Vec::new();
        let_go_idle_from(
            &loose,
            &Mutex::new(Vec::new()),
            |_| available,
            |window, idle_ms| {
                assert!(loose.try_read().is_err());
                assert_eq!(idle_ms, expected_ms);
                *window != 8
            },
            |gone| {
                let map = loose.try_write().unwrap();
                assert_eq!(map.len(), 1);
                assert!(map.contains_key(&(2, 8)));
                retired = gone;
            },
        );
        assert_eq!(retired, [Arc::new(4), Arc::new(20)]);
    }
}

#[test]
fn idle_sweep_skips_write_lock_when_pre_filter_finds_no_candidates() {
    let key = (1, 4);
    let loose = RwLock::new(BTreeMap::from([(key, Arc::new(4))]));
    let dead = Arc::new(0);
    let carded = Mutex::new(vec![Arc::downgrade(&dead)]);
    drop(dead);
    // Hold a shared read guard across the sweep: if `let_go_idle_with`
    // attempted `loose.write()`, this would deadlock; instead it skips
    // the write lock and still prunes dead entries from `carded`.
    let _reader = loose.read().unwrap();
    let_go_idle_with(
        &loose,
        &carded,
        |have_windows| {
            assert!(have_windows);
            Some(0)
        },
        |_, _| false,
        |_, _| panic!("write-locked idle check ran with no candidates"),
        |_| panic!("retired an empty batch"),
    );
    assert!(carded.lock().unwrap().is_empty());
    assert_eq!(loose.read().unwrap().len(), 1);
}
