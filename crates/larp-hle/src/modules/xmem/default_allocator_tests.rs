use super::*;

// After a free the heap may immediately reuse that address in another test.
static ALLOC_TEST: Mutex<()> = Mutex::new(());

#[test]
fn a_free_that_names_no_live_block_frees_nothing() {
    let _guard = ALLOC_TEST.lock().unwrap();
    let block = XMemAllocDefault(1000, 0);
    assert!(!block.is_null());
    assert!(registry_for(block as usize).lock().unwrap().contains_key(&(block as usize)));
    // Interior and foreign pointers free nothing and keep the live entry.
    XMemFreeDefault((block as *const u8).wrapping_add(8) as *mut _, 0);
    XMemFreeDefault(0x1_0000usize as *mut _, 0);
    assert!(registry_for(block as usize).lock().unwrap().contains_key(&(block as usize)));
    // The real free removes it; a second free is a no-op.
    XMemFreeDefault(block, 0);
    assert!(!registry_for(block as usize).lock().unwrap().contains_key(&(block as usize)));
    XMemFreeDefault(block, 0);
}

#[test]
fn a_forged_header_does_not_change_the_free() {
    let _guard = ALLOC_TEST.lock().unwrap();
    let block = XMemAllocDefault(1000, 0);
    assert!(!block.is_null());
    // SAFETY: this test owns the block and its two-word prefix.
    unsafe {
        (block as *mut u8)
            .sub(HEADER)
            .cast::<[usize; 2]>()
            .write([2048, 32]);
    }
    XMemFreeDefault(block, 0);
    assert!(!registry_for(block as usize).lock().unwrap().contains_key(&(block as usize)));
}

#[test]
fn registry_shards_mix_aligned_addresses_and_support_cross_thread_frees() {
    let _guard = ALLOC_TEST.lock().unwrap();
    for (i, shard) in REGISTRY.iter().enumerate() {
        assert!(std::ptr::eq(registry_for(i << 6), &**shard));
        assert!(std::ptr::eq(registry_for(i << 14), &**shard));
    }
    // Keep the blocks live until all producers finish, then free each
    // group on a different thread. No address can be reused during checks.
    let groups = std::thread::scope(|scope| {
        let workers = [(); 4].map(|_| {
            scope.spawn(|| {
                let mut group = Vec::new();
                for n in 1..=64 {
                    let user = XMemAllocDefault(n * 64, 0) as usize;
                    assert_ne!(user, 0);
                    assert!(registry_for(user).lock().unwrap().contains_key(&user));
                    group.push(user);
                }
                group
            })
        });
        workers.map(|worker| worker.join().unwrap())
    });
    std::thread::scope(|scope| {
        for group in groups {
            scope.spawn(move || {
                for user in group {
                    XMemFreeDefault(user as *mut _, 0);
                    assert!(!registry_for(user).lock().unwrap().contains_key(&user));
                }
            });
        }
    });
}

#[test]
fn a_failed_registry_reserve_records_nothing() {
    let registry = Mutex::new(HashMap::new());
    let layout = layout(1000, 0).expect("a plain block's layout");
    let failed = register_block(&registry, 42, layout, |map| map.try_reserve(usize::MAX));
    assert!(!failed, "an impossible reserve fails");
    assert!(registry.lock().unwrap().is_empty(), "nothing is recorded on failure");
    let recorded = register_block(&registry, 42, layout, |map| map.try_reserve(1));
    assert!(recorded);
    assert_eq!(registry.lock().unwrap().get(&42), Some(&layout));
}

#[test]
fn an_allocation_whose_registration_fails_is_null() {
    let block = alloc_default(1000, 0, |_, _| false);
    assert!(block.is_null());
}
