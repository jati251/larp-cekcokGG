use super::*;

fn with_map_pool(mut budget: u64, pages: u32, test: impl FnOnce(&Locked, &mut State)) {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    use windows_sys::Win32::System::Memory::{
        MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    struct Arena(*mut std::ffi::c_void);
    impl Drop for Arena {
        fn drop(&mut self) {
            // SAFETY: the reservation made below, no longer in use.
            assert_ne!(unsafe { VirtualFree(self.0, 0, MEM_RELEASE) }, 0);
        }
    }
    // SAFETY: reserves a private arena; State commits only its pages.
    let arena = Arena(unsafe {
        VirtualAlloc(std::ptr::null(), pages as usize * PAGE, MEM_RESERVE, PAGE_READWRITE)
    });
    assert!(!arena.0.is_null());
    let (mut used, mut peak, mut starved) = (0u64, 0u64, 0u8);
    extern "system" fn unlock(_: usize) {}
    let title = Title {
        lock: 0,
        lock_fn: 0,
        unlock_fn: unlock as *const () as usize,
        used: (&raw mut used) as usize,
        budget: (&raw mut budget) as usize,
        starved: (&raw mut starved) as usize,
        peak: (&raw mut peak) as usize,
        categories: 0,
    };
    // This isolated pool has no concurrent users and needs no title lock.
    let t = Locked(&title);
    let mut st = State::new(arena.0 as usize, pages);
    test(&t, &mut st);
    assert!(t.used() <= t.budget());
    assert_eq!(t.used(), st.counted);
}

fn resource_map(virtuals: u8, sizes: &[u64]) -> Vec<u64> {
    let mut map = vec![0; 2 + 3 * sizes.len()];
    map[0] = u64::from(virtuals) | ((sizes.len() as u64 - u64::from(virtuals)) << 8);
    for (i, &size) in sizes.iter().enumerate() {
        map[4 + 3 * i] = size;
    }
    map
}

#[test]
fn elastic_shrink_rechecks_allocations_under_the_title_lock() {
    let base = ELASTIC_STEP;
    let raised = base * 2;
    let step = |used, budget| elastic_next(budget, base, raised, used, 0, ELASTIC_CALM, 0, 0, raised);
    with_map_pool(raised, 1, |t, _| {
        assert_eq!(step(t.used(), t.budget()), base);
        // A hand-out crosses the proposed budget before the updater gets the lock.
        t.set_used(base + PAGE as u64);
        assert_eq!(apply_elastic_step(t, step), None);
        assert_eq!(t.budget(), raised);
        assert!(t.allows(0));
        t.set_used(0);
        assert_eq!(apply_elastic_step(t, step), Some(base));
        assert_eq!(t.budget(), base);
    });
}

#[test]
fn elastic_shrinks_past_target_despite_refusals_and_stops_at_the_floor() {
    let step = ELASTIC_STEP;
    let base = 2 * step;
    let target = 10 * step;
    let next = |budget, used, card, room| elastic_next(budget, base, 6 * step, used, 1, 0, card, room, target);
    let used = base + 1;
    let raised = 5 * step;
    let over = target + 1;
    assert_eq!(next(raised, used, over, 0), 4 * step);
    assert_eq!(next(4 * step, used, over, 0), 3 * step);
    assert_eq!(next(3 * step, used, over, 0), 3 * step);
    assert_eq!(next(base, 0, over, 0), base);
    assert_eq!(next(raised, used, target, 0), raised);
    // Growth still takes precedence when a full step fits in reusable space.
    assert_eq!(next(raised, used, over, step), raised - step);
    let ceiling = next(raised, used, over, step + 1);
    assert_eq!(ceiling, raised + step);
    assert_eq!(next(ceiling, used, over, step + 1), ceiling);
    assert_eq!(next(ceiling, used, over, 0), raised);
}

#[test]
fn the_elastic_budget_rises_for_a_scene_while_the_card_has_room_and_never_drops_under_the_use() {
    // (LarpCity PR #5691: the elastic budget.)
    const MB: u64 = 1 << 20;
    let (base, most) = (2400 * MB, 3968 * MB);
    let target = 4899 * MB;
    // Refused at the budget, the card with room: one step up a frame.
    assert_eq!(elastic_next(base, base, most, base, 500, 0, 2700 * MB, 0, target), base + ELASTIC_STEP);
    // Not past the title's own.
    assert_eq!(elastic_next(most, base, most, most, 500, 0, 2700 * MB, 0, target), most);
    // The card at its target: refused as before, no rise.
    assert_eq!(elastic_next(base, base, most, base, 500, 0, target, 0, target), base);
    // At its target with room in the texture heaps: that room counts.
    assert_eq!(elastic_next(base, base, most, base, 500, 0, target, 200 * MB, target), base + ELASTIC_STEP);
    // Less room than a step: no rise.
    assert_eq!(elastic_next(base, base, most, base, 500, 0, target, ELASTIC_STEP / 2, target), base);
    // Room never lowers it: calm or past the target it goes down as before.
    assert_eq!(elastic_next(3000 * MB, base, most, 1500 * MB, 0, 1, target + MB, 500 * MB, target), 3000 * MB - ELASTIC_STEP);
    // Calm: a step down a frame, toward the lowered budget.
    let raised = 3000 * MB;
    assert_eq!(elastic_next(raised, base, most, 1500 * MB, 0, ELASTIC_CALM, 4000 * MB, 0, target), raised - ELASTIC_STEP);
    // Never under the pool's use (rounded up to a step).
    assert_eq!(elastic_next(raised, base, most, 2990 * MB, 0, ELASTIC_CALM, 4000 * MB, 0, target), raised);
    // The card past its target lowers it without the calm, still not under the use.
    assert_eq!(elastic_next(raised, base, most, 2500 * MB, 0, 1, 5000 * MB, 0, target), raised - ELASTIC_STEP);
    // Not calm yet and the card with room: it stays.
    assert_eq!(elastic_next(raised, base, most, 1500 * MB, 0, 10, 4000 * MB, 0, target), raised);
    // At the lowered budget nothing goes lower.
    assert_eq!(elastic_next(base, base, most, 100 * MB, 0, ELASTIC_CALM, 6000 * MB, 0, target), base);
}

#[test]
fn category_scaling_preserves_the_native_pool_for_required_loads() {
    const MIB: u64 = 1 << 20;
    with_map_pool(3977 * MIB, 2, |t, _| {
        // Captured from the Series S session that stalled at a 2500 MiB
        // total pool and recovered with only that total restored.
        let mut categories = [1029, 96, 100, 80, 100, 16, 8, 16, 1, 0].map(|mb| mb * MIB);
        let title = Title { categories: (&raw mut categories) as usize, ..*t.0 };
        // SAFETY: isolated live counters and category array, no workers.
        let changed = unsafe { scale_categories(&title, 2500 * MIB) }.unwrap();
        assert_eq!(categories, [
            678232064, 63242240, 65863680, 52690944, 65863680,
            10485760, 5242880, 10485760, 655360, 0,
        ]);
        assert_eq!(changed[0], [1029 * MIB, categories[0]]);
        assert_eq!(t.budget(), 3977 * MIB);
        // The recovered session needed about 3799 MiB despite those
        // reduced category targets. Its required loads must still fit.
        assert!(t.allows(3799 * MIB));
    });
}

#[test]
fn category_scaling_leaves_default_and_nonreducing_targets_alone() {
    const MIB: u64 = 1 << 20;
    for (native, target) in [
        (3977 * MIB, 0),
        (3977 * MIB, 3977 * MIB),
        (3977 * MIB, 6000 * MIB),
        (0, 2500 * MIB),
    ] {
        with_map_pool(native, 1, |t, _| {
            let original = [1029, 96, 100, 80, 100, 16, 8, 16, 1, 0].map(|mb| mb * MIB);
            let mut categories = original;
            let title = Title { categories: (&raw mut categories) as usize, ..*t.0 };
            // SAFETY: isolated live counters and category array.
            assert_eq!(unsafe { scale_categories(&title, target) }, None);
            assert_eq!(categories, original);
            assert_eq!(t.budget(), native);
        });
    }
}

#[test]
fn map_reuses_both_small_page_classes_at_the_budget() {
    with_map_pool(2 * PAGE as u64, 4, |t, st| {
        let cpu = st.slots(t, 1, false, &mut Attempt::default()).unwrap();
        let gpu = st.slots(t, 1, true, &mut Attempt::default()).unwrap();
        assert_eq!(t.used(), t.budget());
        let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
        // SAFETY: a live map with two chunks and an isolated pool.
        assert!(unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(map[3] as usize, cpu + SLOT);
        assert_eq!(map[6] as usize, gpu + SLOT);
        assert_eq!(t.used(), 2 * PAGE as u64);
    });
}

#[test]
fn map_reserves_blocks_before_charging_small_pages() {
    with_map_pool(2 * PAGE as u64, 4, |t, st| {
        // One block and separate CPU/GPU small pages need three pages.
        let mut map = resource_map(2, &[PAGE as u64, SLOT as u64, SLOT as u64]);
        // SAFETY: a live map with three chunks and an isolated pool.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.blocks.is_empty());
        assert!(st.small.is_empty());
    });
    with_map_pool(3 * PAGE as u64, 4, |t, st| {
        let mut map = resource_map(2, &[PAGE as u64, SLOT as u64, SLOT as u64]);
        // SAFETY: the same map fits when all three pages can be charged.
        assert!(unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 3 * PAGE as u64);
        assert_eq!(st.blocks.len(), 1);
        assert_eq!(st.small.len(), 2);
    });
}

#[test]
fn map_signals_pressure_when_separate_small_pages_exhaust_the_budget() {
    with_map_pool(PAGE as u64, 4, |t, st| {
        let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
        // SAFETY: a live map with two chunks and an isolated pool.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.small.is_empty());
        // SAFETY: the fixture's live pressure byte.
        assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 1);
    });
}

#[test]
fn map_does_not_treat_fragmented_slots_as_a_free_page() {
    with_map_pool(PAGE as u64, 4, |t, st| {
        let live = st.slots(t, 15, false, &mut Attempt::default()).unwrap();
        let mut map = resource_map(1, &[2 * SLOT as u64]);
        // SAFETY: a live map with one chunk and an isolated pool.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), PAGE as u64);
        assert_eq!(st.small[&st.page_of(live).unwrap()].used, 0x7fff);
    });
}

#[test]
fn map_rollback_preserves_slots_owned_by_an_earlier_map() {
    with_map_pool(PAGE as u64, 4, |t, st| {
        let live = st.slots(t, 1, false, &mut Attempt::default()).unwrap();
        let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
        // SAFETY: CPU slots fit, but the GPU chunk needs another page.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), PAGE as u64);
        assert_eq!(st.small.len(), 1);
        assert_eq!(st.small[&st.page_of(live).unwrap()].used, 1);
    });
}

#[test]
fn map_returns_reserved_block_budget_after_arena_exhaustion() {
    with_map_pool(4 * PAGE as u64, 2, |t, st| {
        let mut map = resource_map(1, &[PAGE as u64; 3]);
        // SAFETY: a live map with three chunks and an isolated pool.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.blocks.is_empty());
    });
}

fn assert_overflowing_map_refused_before_allocation(sizes: &[u64]) {
    with_map_pool(u64::MAX, 4, |t, st| {
        let mut map = resource_map(1, sizes);
        let before = map.clone();
        // SAFETY: a live map and isolated pool; rejected sizes must not
        // reach the arena allocator, even with an unrestricted budget.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.blocks.is_empty());
        assert!(st.small.is_empty());
        // SAFETY: the fixture's live pressure byte.
        assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 1);
        assert_eq!(map, before, "even an earlier valid chunk must stay untouched");
    });
}

#[test]
fn map_refuses_chunk_rounding_overflow_before_allocating() {
    for size in [u64::MAX, u64::MAX - 4095, u64::MAX - 0xFFFE] {
        assert_overflowing_map_refused_before_allocation(&[PAGE as u64, size]);
    }
}

#[test]
fn map_refuses_block_reservation_sum_overflow_before_allocating() {
    // Each chunk can be rounded individually, but their sum cannot.
    assert_overflowing_map_refused_before_allocation(&[1 << 63, 1 << 63]);
    assert_overflowing_map_refused_before_allocation(&[
        PAGE as u64,
        u64::MAX - 0xFFFF,
    ]);
}

#[test]
fn map_accepts_largest_roundable_size_before_checking_arena_capacity() {
    with_map_pool(u64::MAX, 2, |t, st| {
        let mut map = resource_map(1, &[u64::MAX - 0xFFFF]);
        let before = map.clone();
        // SAFETY: the size can be rounded and reserved without overflow;
        // the isolated two-page arena must refuse it for lack of room.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.blocks.is_empty());
        // SAFETY: the fixture's live pressure byte. This is an arena
        // capacity refusal, not an invalid budget estimate.
        assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 0);
        assert_eq!(map, before);
    });
}

#[test]
fn auto_category_target_only_lowers_small_cards_without_an_asked_budget() {
    const MIB: u64 = 1 << 20;
    assert_eq!(auto_category_target(2000 * MIB, 8 << 30, 8 << 30, false), 2000 * MIB);
    assert_eq!(auto_category_target(2000 * MIB, 16 << 30, 16 << 30, false), 2000 * MIB);
    assert_eq!(auto_category_target(0, 8 << 30, 8 << 30, false), ((8 << 30) / 3) & !0xFFFF);
    assert_eq!(auto_category_target(0, 6 << 30, 8 << 30, false), 2 << 30);
    assert_eq!(auto_category_target(0, 8 << 30, 16 << 30, false), 0);
    assert_eq!(auto_category_target(0, 4 << 30, 16 << 30, false), 0);
    assert_eq!(auto_category_target(0, 10 << 30, 10 << 30, false), 0);
    assert_eq!(auto_category_target(0, 16 << 30, 16 << 30, false), 0);
    assert_eq!(auto_category_target(0, 0, 0, false), 0);
    assert_eq!(auto_category_target(0, 8 << 30, 0, false), 0);
}

#[test]
fn auto_category_target_on_nvidia_under_wine_is_a_third_at_most_3000_mb() {
    const MIB: u64 = 1 << 20;
    // An asked-for target still stands.
    assert_eq!(auto_category_target(5000 * MIB, 10 << 30, 12 << 30, true), 5000 * MIB);
    // Any card size: a third, at most 3000 MB.
    assert_eq!(auto_category_target(0, 10302 * MIB, 12 << 30, true), 3000 * MIB);
    assert_eq!(auto_category_target(0, 22 << 30, 24 << 30, true), 3000 * MIB);
    assert_eq!(auto_category_target(0, 7 << 30, 8 << 30, true), ((7 << 30) / 3) & !0xFFFF);
    assert_eq!(auto_category_target(0, 0, 0, true), 0);
}

static TEST_SERIAL: Mutex<()> = Mutex::new(());
thread_local! {
    pub(super) static LAST_BLOCK_UNMAP: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
}
static TEST_TITLE_LOCK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TEST_WRITING: AtomicUsize = AtomicUsize::new(0);
pub(super) static FAIL_DECOMMIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TEST_USED: AtomicU64 = AtomicU64::new(0);
static TEST_BUDGET: AtomicU64 = AtomicU64::new(0);
static TEST_STARVED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static TEST_PEAK: AtomicU64 = AtomicU64::new(0);
static TEST_CATEGORIES: [AtomicU64; CATEGORIES] = [const { AtomicU64::new(0) }; CATEGORIES];

extern "system" fn test_lock(addr: usize) {
    let flag = unsafe { &*(addr as *const std::sync::atomic::AtomicBool) };
    while flag.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        std::hint::spin_loop();
    }
}

extern "system" fn test_unlock(addr: usize) {
    let flag = unsafe { &*(addr as *const std::sync::atomic::AtomicBool) };
    flag.store(false, Ordering::Release);
}

struct TestArena {
    base: usize,
}

impl TestArena {
    fn open(pages: usize, budget: u64) -> Self {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
        TEST_HEADROOM.store(8 << 30, Relaxed);
        TEST_TITLE_LOCK.store(false, Ordering::Release);
        TEST_USED.store(0, Relaxed);
        TEST_BUDGET.store(budget, Relaxed);
        TEST_STARVED.store(0, Relaxed);
        TEST_PEAK.store(0, Relaxed);
        install(
            Title {
                lock: std::ptr::addr_of!(TEST_TITLE_LOCK) as usize,
                lock_fn: (test_lock as extern "system" fn(usize)) as usize,
                unlock_fn: (test_unlock as extern "system" fn(usize)) as usize,
                used: TEST_USED.as_ptr() as usize,
                budget: TEST_BUDGET.as_ptr() as usize,
                starved: TEST_STARVED.as_ptr() as usize,
                peak: TEST_PEAK.as_ptr() as usize,
                categories: TEST_CATEGORIES[0].as_ptr() as usize,
            },
            |at, len| (at..at + len).contains(&TEST_WRITING.load(Relaxed)),
            None,
        );
        let len = pages * PAGE;
        let ptr = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE, PAGE_NOACCESS) };
        assert!(!ptr.is_null(), "VirtualAlloc reserve failed");
        let base = ptr as usize;
        open(base, len);
        Self { base }
    }
}

impl Drop for TestArena {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        FAIL_DECOMMIT.store(false, Relaxed);
        TEST_WRITING.store(0, Relaxed);
        clear_arena();
        TEST_HEADROOM.store(u64::MAX, Relaxed);
        // SAFETY: clear_arena drained all batches before release.
        let ok = unsafe { VirtualFree(self.base as *mut _, 0, MEM_RELEASE) };
        assert_ne!(ok, 0, "VirtualFree release failed");
    }
}

const WAIT_READY_TIMEOUT: Duration = Duration::from_secs(5);

impl RefusalKind {
    fn waiters(self) -> &'static AtomicUsize {
        match self {
            Self::Budget => &BUDGET_FREE.waiters[0],
            Self::CpuSlots(n) => &CPU_SLOT_FREE.waiters[Self::slot_index(n)],
            Self::GpuSlots(n) => &GPU_SLOT_FREE.waiters[Self::slot_index(n)],
        }
    }

    fn wait_lock(self) -> &'static Mutex<u64> {
        match self {
            Self::Budget => &BUDGET_FREE.wait.0,
            Self::CpuSlots(_) => &CPU_SLOT_FREE.wait.0,
            Self::GpuSlots(_) => &GPU_SLOT_FREE.wait.0,
        }
    }
}

struct ParkedWaiter {
    kind: RefusalKind,
    handle: Option<std::thread::JoinHandle<Duration>>,
}

impl ParkedWaiter {
    fn join(mut self) -> Duration {
        self.handle.take().expect("waiter already joined").join().expect("waiter thread should join")
    }
}

impl Drop for ParkedWaiter {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            match self.kind {
                RefusalKind::Budget => BUDGET_FREE.notify_up_to(1),
                RefusalKind::CpuSlots(_) => CPU_SLOT_FREE.notify_up_to(MAX_REUSABLE_SLOTS),
                RefusalKind::GpuSlots(_) => GPU_SLOT_FREE.notify_up_to(MAX_REUSABLE_SLOTS),
            }
            let _ = handle.join();
        }
    }
}

fn spawn_parked_waiter(kind: RefusalKind, backoff: Duration) -> ParkedWaiter {
    let waiters_before = kind.waiters().load(Ordering::SeqCst);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let handle = std::thread::spawn(move || {
        reset_refusal_spin();
        for _ in 0..REFUSAL_SPIN_THRESHOLD {
            backoff_refusal_with(kind, backoff);
        }
        let wait_start = std::time::Instant::now();
        backoff_refusal_with_hook(kind, backoff, move || {
            let _ = ready_tx.send(());
        });
        wait_start.elapsed()
    });
    let waiter = ParkedWaiter { kind, handle: Some(handle) };
    ready_rx
        .recv_timeout(WAIT_READY_TIMEOUT)
        .expect("waiter should reach condvar wait boundary before timeout");
    let _guard = kind.wait_lock().lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        kind.waiters().load(Ordering::SeqCst),
        waiters_before + 1,
        "waiter exited condvar wait before the test thread acquired the wait-boundary lock"
    );
    waiter
}

fn assert_all_waiters_zero() {
    assert_eq!(BUDGET_FREE.waiters[0].load(Ordering::SeqCst), 0);
    assert!(CPU_SLOT_FREE.waiters.iter().all(|w| w.load(Ordering::SeqCst) == 0));
    assert!(GPU_SLOT_FREE.waiters.iter().all(|w| w.load(Ordering::SeqCst) == 0));
}

fn single_virtual_map(size: u64) -> [u8; 40] {
    let mut map = [0u8; 40];
    map[0] = 1;
    map[1] = 0;
    map[32..40].copy_from_slice(&size.to_le_bytes());
    map
}

fn single_physical_map(size: u64) -> [u8; 40] {
    let mut map = [0u8; 40];
    map[0] = 0;
    map[1] = 1;
    map[32..40].copy_from_slice(&size.to_le_bytes());
    map
}

fn mixed_small_map(virtual_size: u64, physical_size: u64) -> [u8; 64] {
    let mut map = [0u8; 64];
    map[0] = 1;
    map[1] = 1;
    map[32..40].copy_from_slice(&virtual_size.to_le_bytes());
    map[56..64].copy_from_slice(&physical_size.to_le_bytes());
    map
}

fn map_dest(map: &[u8; 40]) -> usize {
    u64::from_le_bytes(map[24..32].try_into().expect("destination slice is 8 bytes")) as usize
}

#[test]
fn warm_cap_scales_with_system_commit_headroom() {
    assert_eq!(warm_cap_for_headroom(None), WARM_CAP_NORMAL);
    assert_eq!(warm_cap_for_headroom(Some(16 << 30)), WARM_CAP_NORMAL);
    assert_eq!(warm_cap_for_headroom(Some(HEADROOM_LOW)), WARM_CAP_NORMAL);
    assert_eq!(warm_cap_for_headroom(Some(HEADROOM_LOW - 1)), WARM_CAP_LOW);
    assert_eq!(warm_cap_for_headroom(Some(HEADROOM_CRITICAL)), WARM_CAP_LOW);
    assert_eq!(warm_cap_for_headroom(Some(HEADROOM_CRITICAL - 1)), WARM_CAP_CRITICAL);
    assert_eq!(warm_cap_for_headroom(Some(0)), WARM_CAP_CRITICAL);
}

#[test]
fn warm_pool_reuses_lifo_within_order_and_evicts_oldest_globally() {
    let mut pool = WarmPool::default();
    assert_eq!(pool.bytes, 0);
    pool.push(1, 0, 1);
    pool.push(2, 1, 2);
    pool.push(5, 0, 1);
    assert_eq!(pool.bytes, 4 * PAGE as u64);

    // LIFO within order 0 pops page 5 before page 1.
    assert_eq!(pool.pop_for(0).map(|b| (b.page, b.committed)), Some((5, 1)));
    assert_eq!(pool.bytes, 3 * PAGE as u64);

    // New push at order 2 gets seq 3; global oldest is order 0 (page 1), then order 1 (page 2).
    pool.push(8, 2, 4);
    assert_eq!(pool.bytes, 7 * PAGE as u64);
    let mut pending = Vec::new();
    assert!(pool.evict_oldest(&mut pending));
    assert!(pool.evict_oldest(&mut pending));
    assert_eq!(
        pending.iter().map(|p| (p.page, p.order, p.committed)).collect::<Vec<_>>(),
        vec![(1, Some(0), 1), (2, Some(1), 2)]
    );
    assert_eq!(pool.bytes, 4 * PAGE as u64);

    pool.evict_over(0, &mut pending);
    assert_eq!(pool.bytes, 0);
    assert_eq!(pending.len(), 3);
}

#[test]
fn warm_pool_reuses_real_arena_blocks_and_small_pages_without_commit_churn() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _arena = TestArena::open(8, 16 * PAGE as u64);

    let commits0 = FRAME[COMMITS].load(Relaxed);
    let decommits0 = FRAME[DECOMMITS].load(Relaxed);
    let hits0 = FRAME[WARM_HITS].load(Relaxed);
    let misses0 = FRAME[WARM_MISSES].load(Relaxed);
    let committed0 = COMMITTED.load(Relaxed);

    let mut map = resource_map(2, &[2 * PAGE as u64, SLOT as u64]);
    // SAFETY: valid test map header and chunk array.
    assert!(unsafe { alloc_map(map.as_mut_ptr().cast()) });
    let first_block = map[3];
    let first_small = map[6];
    assert_eq!(FRAME[WARM_MISSES].load(Relaxed), misses0 + 2);
    assert_eq!(FRAME[COMMITS].load(Relaxed), commits0 + 2);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 3 * PAGE as u64);

    // SAFETY: map holds the live allocations from above.
    unsafe { free_map(map.as_mut_ptr().cast()) };
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits0);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 3 * PAGE as u64);

    // Re-allocating must hit LIFO warm entries with zero commit/decommit syscalls.
    let mut map2 = resource_map(2, &[2 * PAGE as u64, SLOT as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(map2.as_mut_ptr().cast()) });
    assert_eq!(map2[3], first_block);
    assert_eq!(map2[6], first_small);
    assert_eq!(FRAME[WARM_HITS].load(Relaxed), hits0 + 2);
    assert_eq!(FRAME[COMMITS].load(Relaxed), commits0 + 2);
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits0);

    // SAFETY: map2 is live.
    unsafe { free_map(map2.as_mut_ptr().cast()) };
}

#[test]
fn warm_pool_handles_partial_tail_commit_and_shrinking_reuse() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _arena = TestArena::open(8, 16 * PAGE as u64);

    let commits0 = FRAME[COMMITS].load(Relaxed);
    let decommits0 = FRAME[DECOMMITS].load(Relaxed);
    let hits0 = FRAME[WARM_HITS].load(Relaxed);
    let committed0 = COMMITTED.load(Relaxed);

    let mut grow_map = resource_map(1, &[3 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(grow_map.as_mut_ptr().cast()) });
    let base_addr = grow_map[3];
    // SAFETY: live map.
    unsafe { free_map(grow_map.as_mut_ptr().cast()) };
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 3 * PAGE as u64);

    // Growing from 3 pages to 4 pages in order 2 hits warm and commits only the 4th page.
    let mut full_map = resource_map(1, &[4 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(full_map.as_mut_ptr().cast()) });
    assert_eq!(full_map[3], base_addr);
    assert_eq!(FRAME[WARM_HITS].load(Relaxed), hits0 + 1);
    assert_eq!(FRAME[COMMITS].load(Relaxed), commits0 + 2);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 4 * PAGE as u64);
    // SAFETY: live map.
    unsafe { free_map(full_map.as_mut_ptr().cast()) };

    // Shrinking from 4 pages back to 3 pages in order 2 hits warm and trims the 4th page.
    let mut shrink_map = resource_map(1, &[3 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(shrink_map.as_mut_ptr().cast()) });
    assert_eq!(shrink_map[3], base_addr);
    assert_eq!(FRAME[WARM_HITS].load(Relaxed), hits0 + 2);
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits0 + 1);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 3 * PAGE as u64);

    // SAFETY: live map.
    unsafe { free_map(shrink_map.as_mut_ptr().cast()) };
    assert_eq!(state().as_ref().expect("open").counted, 0);
}

#[test]
fn warm_pool_evicts_on_critical_headroom_and_drains_on_buddy_miss_and_drop() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let arena = TestArena::open(4, 16 * PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);

    // Fragment all 4 pages with four 1-page warm entries.
    let mut four_ones = resource_map(4, &[PAGE as u64, PAGE as u64, PAGE as u64, PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(four_ones.as_mut_ptr().cast()) });
    // SAFETY: live map.
    unsafe { free_map(four_ones.as_mut_ptr().cast()) };
    assert_eq!(state().as_ref().expect("open").warm.bytes, 4 * PAGE as u64);

    // Allocating one 4-page block (order 2) stages warm reclaim and retries without refusal.
    let decommits_before_drain = FRAME[DECOMMITS].load(Relaxed);
    let refused_room0 = FRAME[REFUSED_ROOM].load(Relaxed);
    let refused_total0 = REFUSED_FOR_SPACE.load(Relaxed);
    let mut whole = resource_map(1, &[4 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(whole.as_mut_ptr().cast()) });
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits_before_drain + 4);
    assert_eq!(FRAME[REFUSED_ROOM].load(Relaxed), refused_room0);
    assert_eq!(REFUSED_FOR_SPACE.load(Relaxed), refused_total0);
    assert_eq!(state().as_ref().expect("open").warm.bytes, 0);

    // Under critical headroom (< 3 GiB), free_map stages deferred decommit outside locks.
    TEST_HEADROOM.store(HEADROOM_CRITICAL - 1, Relaxed);
    let decommits_before_crit = FRAME[DECOMMITS].load(Relaxed);
    // SAFETY: live map.
    unsafe { free_map(whole.as_mut_ptr().cast()) };
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits_before_crit + 1);
    assert_eq!(COMMITTED.load(Relaxed), committed0);

    // Re-warm under healthy headroom, then verify Drop decommits cleanly before MEM_RELEASE.
    TEST_HEADROOM.store(8 << 30, Relaxed);
    let mut rewarm = resource_map(1, &[2 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(rewarm.as_mut_ptr().cast()) });
    // SAFETY: live map.
    unsafe { free_map(rewarm.as_mut_ptr().cast()) };
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 2 * PAGE as u64);

    drop(arena);
    assert_eq!(COMMITTED.load(Relaxed), committed0);
}

fn query_page_state(addr: usize) -> u32 {
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, VirtualQuery,
    };
    let mut mbi = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::uninit();
    // SAFETY: `mbi` is writable for `size_of::<MEMORY_BASIC_INFORMATION>()`.
    let queried = unsafe {
        VirtualQuery(
            addr as *const _,
            mbi.as_mut_ptr(),
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    assert_ne!(queried, 0, "VirtualQuery failed");
    // SAFETY: initialized by `VirtualQuery`.
    unsafe { mbi.assume_init() }.State
}

#[test]
fn shrinking_reuse_rollback_absorbs_pending_tail_and_success_trims_outside_locks() {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE};

    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _arena = TestArena::open(8, 16 * PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);

    let mut four = resource_map(1, &[4 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(four.as_mut_ptr().cast()) });
    let base_addr = four[3] as usize;
    // SAFETY: live map.
    unsafe { free_map(four.as_mut_ptr().cast()) };

    // Map fails on second chunk after chunk 0 shrinks 4->3; rollback must absorb the tail.
    let decommits0 = FRAME[DECOMMITS].load(Relaxed);
    let mut fail_after_shrink = resource_map(2, &[3 * PAGE as u64, 10 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(!unsafe { alloc_map(fail_after_shrink.as_mut_ptr().cast()) });
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits0);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 4 * PAGE as u64);
    assert_eq!(state().as_ref().expect("open").warm.bytes, 4 * PAGE as u64);

    // Successful shrinking reuse trims the 4th page outside locks before returning.
    let mut three = resource_map(1, &[3 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(three.as_mut_ptr().cast()) });
    assert_eq!(three[3] as usize, base_addr);
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits0 + 1);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 3 * PAGE as u64);
    for p in 0..3 {
        assert_eq!(query_page_state(base_addr + p * PAGE), MEM_COMMIT);
    }
    assert_eq!(query_page_state(base_addr + 3 * PAGE), MEM_RESERVE);

    // SAFETY: live map.
    unsafe { free_map(three.as_mut_ptr().cast()) };
}

#[test]
fn storage_destination_stays_committed_and_unavailable_until_write_finishes() {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE};
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let arena = TestArena::open(1, PAGE as u64);
    TEST_HEADROOM.store(0, Relaxed);
    let mut map = single_virtual_map(SLOT as u64);
    assert!(unsafe { alloc_map(map.as_mut_ptr()) });
    TEST_WRITING.store(arena.base + SLOT - 1, Relaxed);
    unsafe { free_map(map.as_mut_ptr()) };
    reclaim_kept();
    assert!(!unsafe { alloc_map(map.as_mut_ptr()) });
    assert_eq!(query_page_state(arena.base), MEM_COMMIT);
    assert_eq!(TEST_USED.load(Relaxed), 0);
    TEST_WRITING.store(0, Relaxed);
    assert!(unsafe { alloc_map(map.as_mut_ptr()) });
    assert_eq!(map_dest(&map), arena.base);
    unsafe { free_map(map.as_mut_ptr()) };
    assert_eq!(query_page_state(arena.base), MEM_RESERVE);
}

#[test]
fn publication_keeps_window_and_whole_page_lengths_with_their_base() {
    let publication = ArenaPublication::new();
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            start.wait();
            for _ in 0..10_000 {
                publication.publish(PAGE, PAGE + 1);
                publication.publish(0, 0);
                publication.publish(4 * PAGE, 2 * PAGE + 3);
            }
        });
        start.wait();
        for _ in 0..10_000 {
            assert!([(0, 0), (PAGE, PAGE + 1), (4 * PAGE, 2 * PAGE + 3)].contains(&publication.window()));
            assert!([(0, 0), (PAGE, PAGE), (4 * PAGE, 2 * PAGE)].contains(&publication.arena()));
        }
    });
    assert_eq!(publication.window(), (4 * PAGE, 2 * PAGE + 3));
    assert_eq!(publication.arena(), (4 * PAGE, 2 * PAGE));
}

#[test]
fn reopening_same_base_preserves_a_storage_destination() {
    use windows_sys::Win32::System::Memory::MEM_COMMIT;
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let arena = TestArena::open(2, 2 * PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);
    let mut first = single_virtual_map(PAGE as u64);
    assert!(unsafe { alloc_map(first.as_mut_ptr()) });
    TEST_WRITING.store(arena.base + SLOT, Relaxed);
    unsafe { free_map(first.as_mut_ptr()) };

    open(arena.base, 2 * PAGE);
    let mut second = single_virtual_map(PAGE as u64);
    assert!(unsafe { alloc_map(second.as_mut_ptr()) });
    assert_eq!(map_dest(&second), arena.base + PAGE);
    assert!(!unsafe { alloc_map(first.as_mut_ptr()) });
    assert_eq!(query_page_state(arena.base), MEM_COMMIT);
    TEST_WRITING.store(0, Relaxed);
    assert!(unsafe { alloc_map(first.as_mut_ptr()) });
    assert_eq!(map_dest(&first), arena.base);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 2 * PAGE as u64);
    unsafe {
        free_map(first.as_mut_ptr());
        free_map(second.as_mut_ptr());
    }
    drop(arena);
    assert_eq!(COMMITTED.load(Relaxed), committed0);
}

#[test]
fn shifted_reopen_after_clear_keeps_only_overlapping_storage_pages() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let arena = TestArena::open(4, 4 * PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);
    let mut block = single_virtual_map(4 * PAGE as u64);
    assert!(unsafe { alloc_map(block.as_mut_ptr()) });
    TEST_WRITING.store(arena.base + 2 * PAGE + SLOT, Relaxed);
    unsafe { free_map(block.as_mut_ptr()) };
    clear_arena();
    open(arena.base + PAGE, 2 * PAGE);
    reclaim_kept();
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 3 * PAGE as u64);
    let mut one = single_virtual_map(PAGE as u64);
    assert!(unsafe { alloc_map(one.as_mut_ptr()) });
    assert_eq!(map_dest(&one), arena.base + PAGE);
    let mut other = single_virtual_map(PAGE as u64);
    assert!(!unsafe { alloc_map(other.as_mut_ptr()) });
    unsafe { free_map(one.as_mut_ptr()) };

    open(arena.base, 4 * PAGE);
    assert!(!unsafe { alloc_map(block.as_mut_ptr()) });
    TEST_WRITING.store(0, Relaxed);
    assert!(unsafe { alloc_map(block.as_mut_ptr()) });
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 4 * PAGE as u64);
    unsafe { free_map(block.as_mut_ptr()) };
    drop(arena);
    assert_eq!(COMMITTED.load(Relaxed), committed0);
}

#[test]
fn failed_decommits_keep_whole_blocks_and_shrinking_tails_until_retry() {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE};
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let arena = TestArena::open(4, 4 * PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);
    let mut four = single_virtual_map(4 * PAGE as u64);
    assert!(unsafe { alloc_map(four.as_mut_ptr()) });
    unsafe { free_map(four.as_mut_ptr()) };
    let mut three = single_virtual_map(3 * PAGE as u64);
    FAIL_DECOMMIT.store(true, Relaxed);
    assert!(unsafe { alloc_map(three.as_mut_ptr()) });
    let tail = arena.base + 3 * PAGE;
    assert_eq!(query_page_state(tail), MEM_COMMIT);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 4 * PAGE as u64);
    reclaim_kept();
    assert_eq!(query_page_state(tail), MEM_RESERVE);
    assert_eq!(query_page_state(arena.base), MEM_COMMIT);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 3 * PAGE as u64);

    TEST_HEADROOM.store(0, Relaxed);
    FAIL_DECOMMIT.store(true, Relaxed);
    unsafe { free_map(three.as_mut_ptr()) };
    assert_eq!(query_page_state(arena.base), MEM_COMMIT);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 3 * PAGE as u64);
    assert!(state().as_ref().unwrap().buddy.free.iter().all(BTreeSet::is_empty));
    assert!(unsafe { alloc_map(four.as_mut_ptr()) });
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 4 * PAGE as u64);
    unsafe { free_map(four.as_mut_ptr()) };
    assert_eq!(COMMITTED.load(Relaxed), committed0);
}

#[test]
fn a_free_during_a_tail_retry_cannot_race_growing_reuse() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let arena = TestArena::open(4, 4 * PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);
    let mut four = single_virtual_map(4 * PAGE as u64);
    let mut three = single_virtual_map(3 * PAGE as u64);
    for fail_retry in [false, true] {
        assert!(unsafe { alloc_map(four.as_mut_ptr()) });
        unsafe { free_map(four.as_mut_ptr()) };
        FAIL_DECOMMIT.store(true, Relaxed);
        assert!(unsafe { alloc_map(three.as_mut_ptr()) });
        // Pause the retry after releasing STATE, before VirtualFree.
        let retry = state().as_mut().unwrap().take_pending().unwrap();
        unsafe { free_map(three.as_mut_ptr()) };
        assert!(!unsafe { alloc_map(four.as_mut_ptr()) });
        FAIL_DECOMMIT.store(fail_retry, Relaxed);
        finish_decommits(Some(retry));
        let pages = if fail_retry { 4 } else { 3 };
        assert_eq!(COMMITTED.load(Relaxed), committed0 + pages * PAGE as u64);
        assert!(unsafe { alloc_map(four.as_mut_ptr()) });
        assert_eq!(map_dest(&four), arena.base);
        assert_eq!(COMMITTED.load(Relaxed), committed0 + 4 * PAGE as u64);
        unsafe { free_map(four.as_mut_ptr()) };
        reclaim_kept();
        assert_eq!(COMMITTED.load(Relaxed), committed0);
    }
}

#[test]
fn tail_retry_return_evicts_from_an_already_full_warm_pool() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _arena = TestArena::open(8, 8 * PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);
    let cap = 4 * PAGE as u64;
    for fail_retry in [false, true] {
        let mut other = single_virtual_map(cap);
        let mut four = single_virtual_map(cap);
        let mut three = single_virtual_map(3 * PAGE as u64);
        assert!(unsafe { alloc_map(other.as_mut_ptr()) });
        assert!(unsafe { alloc_map(four.as_mut_ptr()) });
        unsafe { free_map(four.as_mut_ptr()) };
        FAIL_DECOMMIT.store(true, Relaxed);
        assert!(unsafe { alloc_map(three.as_mut_ptr()) });
        let retry = state().as_mut().unwrap().take_pending().unwrap();
        unsafe {
            free_map(three.as_mut_ptr());
            free_map(other.as_mut_ptr());
        }
        // Model a cap of one block without committing a production-size pool.
        state().as_mut().unwrap().warm_cap = cap;
        FAIL_DECOMMIT.store(fail_retry, Relaxed);
        finish_decommits(Some(retry));
        {
            let g = state();
            let st = g.as_ref().unwrap();
            assert_eq!(st.warm.bytes, if fail_retry { cap } else { 3 * PAGE as u64 });
            assert_eq!(st.pending_decommits.len(), 1);
            let evicted = &st.pending_decommits[0];
            assert_eq!(st.address(evicted.page), map_dest(&other));
            assert_eq!((evicted.order, evicted.committed), (Some(2), 4));
        }
        reclaim_kept();
        assert_eq!(COMMITTED.load(Relaxed), committed0);
    }
}

#[test]
fn critical_headroom_with_completed_resting_block_preserves_matching_warm_block() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _arena = TestArena::open(8, 16 * PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);

    // Warm one matching 2-page block and commit a separate 1-page block to rest in `resting`.
    let mut setup = resource_map(2, &[2 * PAGE as u64, PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(setup.as_mut_ptr().cast()) });
    let warm_addr = setup[3] as usize;
    // Hold an interior destination of the second block across free.
    TEST_WRITING.store(setup[6] as usize + SLOT, Relaxed);
    unsafe { free_map(setup.as_mut_ptr().cast()) };
    {
        let g = state();
        let st = g.as_ref().unwrap();
        assert_eq!(st.resting.len(), 1);
        assert_eq!(st.warm.bytes, 2 * PAGE as u64);
    }
    TEST_WRITING.store(0, Relaxed);
    TEST_HEADROOM.store(HEADROOM_CRITICAL - 1, Relaxed);
    let hits0 = FRAME[WARM_HITS].load(Relaxed);
    let commits0 = FRAME[COMMITS].load(Relaxed);
    let decommits0 = FRAME[DECOMMITS].load(Relaxed);
    let mut req = resource_map(1, &[2 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(req.as_mut_ptr().cast()) });
    assert_eq!(req[3] as usize, warm_addr);
    assert_eq!(FRAME[WARM_HITS].load(Relaxed), hits0 + 1);
    assert_eq!(FRAME[COMMITS].load(Relaxed), commits0);
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits0 + 1);
    assert_eq!(state().as_ref().expect("open").warm.bytes, 0);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + 2 * PAGE as u64);

    // SAFETY: live map.
    unsafe { free_map(req.as_mut_ptr().cast()) };
}

#[test]
fn warm_reuse_by_earlier_chunk_reclaims_for_buddy_coalescing_without_refusal() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let arena = TestArena::open(4, 16 * PAGE as u64);

    // Allocate four 1-page blocks cleanly at pages 0, 1, 2, 3.
    let mut p0 = resource_map(1, &[PAGE as u64]);
    let mut p1 = resource_map(1, &[PAGE as u64]);
    let mut p2 = resource_map(1, &[PAGE as u64]);
    let mut p3 = resource_map(1, &[PAGE as u64]);
    // SAFETY: valid test maps.
    assert!(unsafe { alloc_map(p0.as_mut_ptr().cast()) });
    assert!(unsafe { alloc_map(p1.as_mut_ptr().cast()) });
    assert!(unsafe { alloc_map(p2.as_mut_ptr().cast()) });
    assert!(unsafe { alloc_map(p3.as_mut_ptr().cast()) });

    // Free pages 0 and 3 under critical headroom so buddy owns them; keep page 1 live.
    TEST_HEADROOM.store(HEADROOM_CRITICAL - 1, Relaxed);
    // SAFETY: live maps.
    unsafe {
        free_map(p0.as_mut_ptr().cast());
        free_map(p3.as_mut_ptr().cast());
    }
    // Free page 2 under healthy headroom so only page 2 sits warm.
    TEST_HEADROOM.store(8 << 30, Relaxed);
    // SAFETY: live map.
    unsafe { free_map(p2.as_mut_ptr().cast()) };
    assert_eq!(state().as_ref().expect("open").warm.bytes, PAGE as u64);

    // Request [1, 2]: chunk 0 consumes warm page 2, blocking [2, 3] coalescing unless rolled
    // back, drained, and retried with zero refusal counter bumps.
    let decommits0 = FRAME[DECOMMITS].load(Relaxed);
    let refused_room0 = FRAME[REFUSED_ROOM].load(Relaxed);
    let refused_maps0 = FRAME[REFUSED_MAPS].load(Relaxed);
    let refused_total0 = REFUSED_FOR_SPACE.load(Relaxed);

    let mut req = resource_map(2, &[PAGE as u64, 2 * PAGE as u64]);
    // SAFETY: valid test map.
    assert!(unsafe { alloc_map(req.as_mut_ptr().cast()) });
    assert_eq!(req[3] as usize, arena.base);
    let pair_addr = req[6] as usize;
    assert_eq!(pair_addr, arena.base + 2 * PAGE);
    assert_eq!(FRAME[DECOMMITS].load(Relaxed), decommits0 + 1);
    assert_eq!(FRAME[REFUSED_ROOM].load(Relaxed), refused_room0);
    assert_eq!(FRAME[REFUSED_MAPS].load(Relaxed), refused_maps0);
    assert_eq!(REFUSED_FOR_SPACE.load(Relaxed), refused_total0);

    // SAFETY: live maps.
    unsafe {
        free_map(req.as_mut_ptr().cast());
        free_map(p1.as_mut_ptr().cast());
    }
}

#[test]
fn reclaim_is_bounded_and_only_decommits_returned_pages() {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE};
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _arena = TestArena::open(32, 32 * PAGE as u64);
    let mut pinned = single_virtual_map(PAGE as u64);
    let mut returned = resource_map(20, &[PAGE as u64; 20]);
    assert!(unsafe { alloc_map(pinned.as_mut_ptr()) });
    assert!(unsafe { alloc_map(returned.as_mut_ptr().cast()) });
    unsafe { free_map(returned.as_mut_ptr().cast()) };
    reclaim_kept();
    assert_eq!(state().as_ref().unwrap().warm.bytes, 4 * PAGE as u64);
    reclaim_kept();
    assert_eq!(state().as_ref().unwrap().warm.bytes, 0);
    for i in 0..20 {
        assert_eq!(query_page_state(returned[3 + 3 * i] as usize), MEM_RESERVE);
    }
    assert_eq!(query_page_state(map_dest(&pinned)), MEM_COMMIT);
    unsafe { free_map(pinned.as_mut_ptr()) };
}

#[test]
fn reopening_same_base_waits_for_in_flight_decommit_batch() {
    for fail in [false, true] {
        reopen_during_decommit(fail);
    }
}

fn reopen_during_decommit(fail: bool) {
    use windows_sys::Win32::System::Memory::MEM_COMMIT;
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let arena = TestArena::open(1, PAGE as u64);
    let committed0 = COMMITTED.load(Relaxed);
    let base = arena.base;
    let mut first = single_virtual_map(PAGE as u64);
    assert!(unsafe { alloc_map(first.as_mut_ptr()) });
    unsafe { free_map(first.as_mut_ptr()) };
    let batch = {
        let mut g = state();
        let st = g.as_mut().unwrap();
        st.warm.evict_over(0, &mut st.pending_decommits);
        st.take_pending().unwrap()
    };
    assert_eq!(ACTIVE_DECOMMITS.load(Ordering::Acquire), 1);
    let old_gen = batch.arena_gen;
    let worker = std::thread::spawn(move || open(base, PAGE));
    // Wait until the previous state is detached, rather than assuming
    // that the worker has started after a fixed sleep.
    let deadline = std::time::Instant::now() + WAIT_READY_TIMEOUT;
    while state().is_some() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(!worker.is_finished());
    assert_eq!(query_page_state(base), MEM_COMMIT);
    FAIL_DECOMMIT.store(fail, Relaxed);
    finish_decommits(Some(batch));
    worker.join().unwrap();
    assert_eq!(ACTIVE_DECOMMITS.load(Ordering::Acquire), 0);
    assert_ne!(state().as_ref().unwrap().arena_gen, old_gen);
    assert!(unsafe { alloc_map(first.as_mut_ptr()) });
    assert_eq!(map_dest(&first), base);
    assert_eq!(query_page_state(base), MEM_COMMIT);
    assert_eq!(COMMITTED.load(Relaxed), committed0 + PAGE as u64);
    unsafe { free_map(first.as_mut_ptr()) };
    drop(arena);
    assert_eq!(COMMITTED.load(Relaxed), committed0);
}

#[test]
fn release_cannot_wrap_the_streaming_budget_counter() {
    with_map_pool(PAGE as u64, 1, |t, _| {
        let before = BREACHES.load(Relaxed);
        t.set_used(1);
        t.release_used(PAGE as u64);
        assert_eq!(t.used(), 0);
        assert_eq!(BREACHES.load(Relaxed), before + 1);
    });
}

#[test]
fn three_page_map_rejects_bad_frees_then_returns_its_whole_buddy() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let page = PAGE as u64;
    let arena = TestArena::open(4, 4 * page);
    let before = BREACHES.load(Relaxed);
    let epochs = || [BUDGET_FREE.epoch(0), CPU_SLOT_FREE.epoch(14), GPU_SLOT_FREE.epoch(14)];
    let initial = epochs();
    let mut map = single_physical_map(2 * page + 1);
    assert!(unsafe { alloc_map(map.as_mut_ptr()) });
    assert_eq!(TEST_PEAK.load(Relaxed), 3 * page);
    LAST_BLOCK_UNMAP.set(None);
    for bad in [4 * page, 2 * page, u64::MAX, 0] {
        map[32..].copy_from_slice(&bad.to_le_bytes());
        unsafe { free_map(map.as_mut_ptr()) };
        assert_eq!(TEST_USED.load(Relaxed), 3 * page);
        assert_eq!(state().as_ref().unwrap().counted, 3 * page);
        assert_eq!(epochs(), initial);
        assert_eq!(LAST_BLOCK_UNMAP.get(), None);
    }
    map[32..].copy_from_slice(&(2 * page + 1).to_le_bytes());
    map[..2].copy_from_slice(&[1, 0]); // Wrong class.
    unsafe { free_map(map.as_mut_ptr()) };
    assert_eq!(epochs(), initial);
    map[..2].copy_from_slice(&[0, 1]);
    let waiter = spawn_parked_waiter(RefusalKind::Budget, WAIT_READY_TIMEOUT);
    unsafe { free_map(map.as_mut_ptr()) };
    assert!(waiter.join() < Duration::from_secs(1));
    assert_eq!(LAST_BLOCK_UNMAP.take(), Some((arena.base, 3 * PAGE)));
    assert_eq!(epochs(), initial.map(|n| n + 1));
    unsafe { free_map(map.as_mut_ptr()) };
    assert_eq!(LAST_BLOCK_UNMAP.get(), None);
    assert_eq!(epochs(), initial.map(|n| n + 1));
    assert_eq!(BREACHES.load(Relaxed), before + 6);
    assert_eq!(TEST_USED.load(Relaxed), 0);
    assert_eq!(state().as_ref().unwrap().counted, 0);
    let mut full = single_virtual_map(4 * page);
    assert!(unsafe { alloc_map(full.as_mut_ptr()) });
    assert_eq!(map_dest(&full), arena.base);
    unsafe { free_map(full.as_mut_ptr()) };
    assert_eq!(TEST_USED.load(Relaxed), 0);
}

#[test]
fn mixed_rollback_returns_even_unattempted_blocks_and_preserves_prior_slots() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let page = PAGE as u64;
    let _arena = TestArena::open(8, 5 * page);
    let mut pinned = single_virtual_map(1);
    assert!(unsafe { alloc_map(pinned.as_mut_ptr()) });
    // CPU slot reuses pinned. The GPU slot needs a sixth charged
    // page once both blocks have been reserved.
    let mut map = resource_map(2, &[1, page, 1, 3 * page]);
    let epoch = BUDGET_FREE.epoch(0);
    assert!(!unsafe { alloc_map(map.as_mut_ptr().cast()) });
    assert_eq!(TEST_USED.load(Relaxed), page);
    assert_eq!(BUDGET_FREE.epoch(0), epoch);
    {
        let guard = state();
        let st = guard.as_ref().unwrap();
        assert_eq!(st.counted, page);
        assert!(st.blocks.is_empty());
        assert_eq!(st.small[&0].used, 1);
    }
    unsafe { free_map(pinned.as_mut_ptr()) };
    TEST_BUDGET.store(6 * page, Relaxed);
    assert!(unsafe { alloc_map(map.as_mut_ptr().cast()) });
    assert_eq!(TEST_USED.load(Relaxed), 6 * page);
    unsafe { free_map(map.as_mut_ptr().cast()) };
    assert_eq!(TEST_USED.load(Relaxed), 0);
    assert_eq!(state().as_ref().unwrap().counted, 0);
}

#[test]
fn public_trim_wakes_only_fitting_cpu_slots_until_the_page_empties() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _arena = TestArena::open(1, PAGE as u64);
    let mut map = single_virtual_map(PAGE as u64);
    assert!(unsafe { alloc_map(map.as_mut_ptr()) });
    let epochs = || [BUDGET_FREE.epoch(0), CPU_SLOT_FREE.epoch(11), CPU_SLOT_FREE.epoch(12), GPU_SLOT_FREE.epoch(0)];
    let [budget, cpu12, cpu13, gpu] = epochs();
    map[2] = 4;
    unsafe { free_map(map.as_mut_ptr()) };
    assert_eq!(epochs(), [budget, cpu12 + 1, cpu13, gpu]);
    assert_eq!(TEST_USED.load(Relaxed), PAGE as u64);
    assert_eq!(state().as_ref().unwrap().small[&0].used, 15);
    map[2] = 0;
    map[32..].copy_from_slice(&((4 * SLOT) as u64).to_le_bytes());
    unsafe { free_map(map.as_mut_ptr()) };
    assert_eq!(epochs(), [budget + 1, cpu12 + 2, cpu13 + 1, gpu + 1]);
    assert_eq!(TEST_USED.load(Relaxed), 0);
}

#[test]
fn refusal_streak_yields_only_after_threshold_and_resets_on_epoch_change() {
    reset_refusal_spin();
    let kind = RefusalKind::CpuSlots(2);
    for _ in 0..REFUSAL_SPIN_THRESHOLD {
        assert_eq!(refusal_backoff(note_refusal(kind, 4)), RefusalBackoff::Spin);
    }
    assert_eq!(refusal_backoff(note_refusal(kind, 4)), RefusalBackoff::Yield);
    assert_eq!(note_refusal(kind, 5), 1);
    reset_refusal_spin();
}

#[test]
fn sustained_refusal_sleep_is_bounded() {
    assert_eq!(refusal_backoff(16), RefusalBackoff::Spin);
    for count in [17, 64] {
        assert_eq!(refusal_backoff(count), RefusalBackoff::Yield);
    }
    for count in [65, 100_000, u32::MAX] {
        assert_eq!(refusal_backoff(count), RefusalBackoff::Sleep(Duration::from_millis(1)));
    }
}

#[test]
fn refusal_backoff_skips_short_bursts_and_times_out() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_refusal_spin();

    let t0 = std::time::Instant::now();
    for _ in 0..REFUSAL_SPIN_THRESHOLD {
        backoff_refusal_with(RefusalKind::Budget, Duration::from_millis(200));
    }
    assert!(t0.elapsed() < Duration::from_millis(50), "short bursts must not sleep");

    reset_refusal_spin();
    let t1 = std::time::Instant::now();
    for _ in 0..REFUSAL_SPIN_THRESHOLD {
        backoff_refusal_with(RefusalKind::Budget, Duration::from_millis(200));
    }
    assert!(t1.elapsed() < Duration::from_millis(50), "reset_refusal_spin must restore burst budget");

    notify_freed(true, FreedSlots::default());
    let t2 = std::time::Instant::now();
    for _ in 0..REFUSAL_SPIN_THRESHOLD {
        backoff_refusal_with(RefusalKind::Budget, Duration::from_millis(200));
    }
    assert!(t2.elapsed() < Duration::from_millis(50), "notify_freed(true, _) must restore budget burst");

    let wait_start = std::time::Instant::now();
    backoff_refusal_with(RefusalKind::Budget, Duration::from_millis(60));
    let waited = wait_start.elapsed();
    assert!(waited >= Duration::from_millis(35), "timeout path must park until backoff expires (waited {waited:?})");
    assert_all_waiters_zero();
}

#[test]
fn refusal_backoff_wakes_promptly_at_wait_boundary() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert_all_waiters_zero();

    let waiter = spawn_parked_waiter(RefusalKind::Budget, Duration::from_secs(5));
    notify_freed(true, FreedSlots::default());

    let waited = waiter.join();
    assert!(waited < Duration::from_secs(1), "notify_freed should wake parked waiter promptly (waited {waited:?})");
    assert_all_waiters_zero();
}

#[test]
fn slot_only_free_keeps_budget_backoff_throttled_until_last_slot_empties_page() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let breaches_before = BREACHES.load(Relaxed);
    let _arena = TestArena::open(4, (2 * PAGE) as u64);

    let mut map_a = single_virtual_map(SLOT as u64);
    let mut map_b = single_virtual_map(SLOT as u64);
    assert!(unsafe { alloc_map(map_a.as_mut_ptr()) });
    assert!(unsafe { alloc_map(map_b.as_mut_ptr()) });
    assert_eq!(map_dest(&map_a) / PAGE, map_dest(&map_b) / PAGE, "both small chunks must share one 64 KiB page");
    assert_eq!(TEST_USED.load(Relaxed), PAGE as u64);

    let mut map_big = single_virtual_map((2 * PAGE) as u64);
    reset_refusal_spin();
    for _ in 0..REFUSAL_SPIN_THRESHOLD {
        assert!(!unsafe { alloc_map(map_big.as_mut_ptr()) });
    }
    assert_eq!(TEST_STARVED.load(Relaxed), 1);

    let budget_epoch_before = BUDGET_FREE.epoch(0);
    let cpu_epoch_before = CPU_SLOT_FREE.epoch(0);
    let gpu_epoch_before = GPU_SLOT_FREE.epoch(0);

    let cpu_slot_waiter = spawn_parked_waiter(RefusalKind::CpuSlots(1), Duration::from_secs(5));
    let budget_waiter = spawn_parked_waiter(RefusalKind::Budget, Duration::from_millis(250));

    unsafe { free_map(map_a.as_mut_ptr()) };

    assert_eq!(TEST_USED.load(Relaxed), PAGE as u64, "partially occupied small page stays charged");
    assert_eq!(BUDGET_FREE.epoch(0), budget_epoch_before, "slot-only free must not advance BUDGET_FREE");
    assert_eq!(GPU_SLOT_FREE.epoch(0), gpu_epoch_before, "CPU slot-only free must not advance GPU_SLOT_FREE");
    assert_eq!(CPU_SLOT_FREE.epoch(0), cpu_epoch_before + 1, "CPU slot-only free must advance CPU_SLOT_FREE");

    let cpu_waited = cpu_slot_waiter.join();
    assert!(cpu_waited < Duration::from_secs(1));
    let budget_waited = budget_waiter.join();
    assert!(budget_waited >= Duration::from_millis(120));

    let empty_waiter = spawn_parked_waiter(RefusalKind::Budget, Duration::from_secs(5));
    unsafe { free_map(map_b.as_mut_ptr()) };
    assert_eq!(TEST_USED.load(Relaxed), 0);
    assert_eq!(BUDGET_FREE.epoch(0), budget_epoch_before + 1);
    let empty_waited = empty_waiter.join();
    assert!(empty_waited < Duration::from_secs(1));

    assert!(unsafe { alloc_map(map_big.as_mut_ptr()) });
    unsafe { free_map(map_big.as_mut_ptr()) };
    assert_eq!(TEST_USED.load(Relaxed), 0);
    assert_all_waiters_zero();
    assert_eq!(BREACHES.load(Relaxed), breaches_before);
}

#[test]
fn partial_handout_budget_refusal_stays_throttled_across_unrelated_slot_churn() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let breaches_before = BREACHES.load(Relaxed);
    let _arena = TestArena::open(6, (3 * PAGE) as u64);

    let mut cpu_pinned = single_virtual_map((15 * SLOT) as u64);
    let mut gpu_pinned_a = single_physical_map((15 * SLOT) as u64);
    let mut gpu_pinned_b = single_physical_map(SLOT as u64);
    assert!(unsafe { alloc_map(cpu_pinned.as_mut_ptr()) });
    assert!(unsafe { alloc_map(gpu_pinned_a.as_mut_ptr()) });
    assert!(unsafe { alloc_map(gpu_pinned_b.as_mut_ptr()) });
    assert_eq!(TEST_USED.load(Relaxed), (2 * PAGE) as u64);

    let mut mixed = mixed_small_map((2 * SLOT) as u64, SLOT as u64);
    reset_refusal_spin();
    for _ in 0..REFUSAL_SPIN_THRESHOLD {
        assert!(!unsafe { alloc_map(mixed.as_mut_ptr()) });
    }
    assert_eq!(TEST_USED.load(Relaxed), (2 * PAGE) as u64);

    let budget_epoch_before = BUDGET_FREE.epoch(0);
    let gpu1_epoch_before = GPU_SLOT_FREE.epoch(0);

    let gpu_slot_wake = spawn_parked_waiter(RefusalKind::GpuSlots(1), Duration::from_secs(5));
    unsafe { free_map(gpu_pinned_b.as_mut_ptr()) };
    assert_eq!(BUDGET_FREE.epoch(0), budget_epoch_before);
    assert_eq!(GPU_SLOT_FREE.epoch(0), gpu1_epoch_before + 1);
    assert!(gpu_slot_wake.join() < Duration::from_secs(1));
    assert!(unsafe { alloc_map(mixed.as_mut_ptr()) });
    unsafe {
        free_map(mixed.as_mut_ptr());
        free_map(gpu_pinned_a.as_mut_ptr());
        free_map(cpu_pinned.as_mut_ptr());
    }
    assert_eq!(TEST_USED.load(Relaxed), 0);
    assert_all_waiters_zero();
    assert_eq!(BREACHES.load(Relaxed), breaches_before);
}
