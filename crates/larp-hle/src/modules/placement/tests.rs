use super::{AudioCores, CONSOLE_PROCESSORS, Mode, fastest_mask, largest_cache_mask, select_cores};

pub(crate) fn frame_counts(physical: usize, smt: bool, efficiency: usize) -> (usize, usize) {
    let width = if smt { 2 } else { 1 };
    let mut cores = (0..physical)
        .map(|i| (1, ((1u64 << width) - 1) << (width * i)))
        .collect::<Vec<_>>();
    cores.extend((0..efficiency).map(|i| (0, 1 << (width * physical + i))));
    let allowed = (1 << (width * physical + efficiency)) - 1;
    let fast = fastest_mask(&cores).unwrap();
    let selected = select_cores(&cores, allowed, fast, fast, Mode::Fast);
    (selected.bound.unwrap_or(allowed as usize).count_ones() as usize, selected.physical)
}

#[test]
fn audio_cores_mode_parsing_defaults_to_fast() {
    for value in [None, Some("fast"), Some("invalid")] {
        assert_eq!(AudioCores::parse(value), AudioCores::Fast);
    }
    assert_eq!(AudioCores::parse(Some(" primary ")), AudioCores::Primary);
    assert_eq!(AudioCores::parse(Some("all")), AudioCores::All);
}

#[test]
fn unknown_topology_estimates_smt_without_overriding_known_core_counts() {
    assert_eq!(super::physical_or_estimate(0, 16), 8);
    assert_eq!(super::physical_or_estimate(0, 1), 1);
    assert_eq!(super::physical_or_estimate(0, 0), 1);
    assert_eq!(super::physical_or_estimate(16, 16), 16);
}

#[test]
fn primary_audio_preserves_translated_title_masks() {
    assert!(!AudioCores::Primary.overrides_title(Mode::Title));
    assert!(AudioCores::Primary.overrides_title(Mode::Fast));
    assert!(!AudioCores::All.overrides_title(Mode::Fast));
}

#[test]
fn primary_mask_extracts_one_logical_cpu_per_physical_fast_core() {
    let uniform: Vec<_> = (0..8).map(|i| (1, 3u64 << (2 * i))).collect();
    let mut hybrid = uniform[..6].to_vec();
    hybrid.extend((12..20).map(|i| (0, 1 << i)));
    let plain: Vec<_> = (0..8).map(|i| (0, 1 << i)).collect();
    for (cores, allowed, fast, primary, physical) in [
        (&uniform, 0xffff, None, Some(0x5555), 8),
        (&hybrid, 0xfffff, Some(0x0fff), Some(0x0555), 6),
        (&plain, 0xff, None, None, 8),
        (&uniform, 0x0002, None, None, 1),
        (&uniform, 0x000e, None, Some(0x0006), 2),
        (&hybrid, 0xff002, Some(2), Some(2), 1),
    ] {
        let mask = fastest_mask(cores).unwrap();
        let selected = select_cores(cores, allowed, mask, mask, Mode::Fast);
        assert_eq!(selected.physical, physical);
        assert_eq!(AudioCores::Fast.mask(selected), fast);
        assert_eq!(AudioCores::Primary.mask(selected), primary);
        assert_eq!(AudioCores::All.mask(selected), None);
        let global = select_cores(cores, allowed, mask, mask, Mode::Primary);
        assert_eq!(global.bound, primary);
        assert_eq!(AudioCores::Fast.mask(global), primary);
        assert_eq!(AudioCores::All.mask(global), None);
    }
    assert_eq!(AudioCores::Primary.mask(Default::default()), None);
}

#[test]
fn title_audio_registers_once_and_reverts_only_successful_registrations() {
    use super::{ProAudio, TITLE_AUDIO, ensure_title_audio};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static REVERTS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "system" fn revert(_: *mut c_void) -> i32 {
        REVERTS.fetch_add(1, Relaxed);
        1
    }
    for success in [false, true] {
        std::thread::spawn(move || {
            for priority in [2, i32::MAX] {
                ensure_title_audio(priority, || panic!("unexpected registration"));
            }
            let mut attempts = 0;
            for _ in 0..3 {
                ensure_title_audio(15, || {
                    attempts += 1;
                    success.then(|| ProAudio { handle: std::ptr::dangling_mut(), revert })
                });
            }
            assert_eq!(attempts, 1);
            assert_eq!(REVERTS.load(Relaxed), 0);
            drop(TITLE_AUDIO.take());
        }).join().unwrap();
        assert_eq!(REVERTS.load(Relaxed), usize::from(success));
    }
}

#[cfg(windows)]
#[test]
fn title_audio_mmcss_reverts_on_self_demotion_and_can_register_again() {
    use super::{ProAudio, THREAD_PRIORITY_TIME_CRITICAL, TITLE_ATTEMPTED, current_thread, set_thread_priority};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    static REVERTS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "system" fn revert(_: *mut std::ffi::c_void) -> i32 {
        REVERTS.fetch_add(1, Relaxed);
        1
    }

    // Use real Windows priority changes on a disposable thread. Only the
    // AVRT calls are simulated so the test also runs without the service.
    std::thread::spawn(|| {
        let thread = current_thread();
        let set = |priority, enabled| {
            set_thread_priority(thread, priority, enabled, || {
                assert!(enabled);
                assert_eq!(priority, THREAD_PRIORITY_TIME_CRITICAL);
                Some(ProAudio { handle: std::ptr::dangling_mut(), revert })
            })
        };
        for (enabled, before) in [(false, 0), (true, 0), (true, 1)] {
            assert_ne!(set(THREAD_PRIORITY_TIME_CRITICAL, enabled), 0);
            assert_eq!(TITLE_ATTEMPTED.get(), enabled);
            assert_eq!(REVERTS.load(Relaxed), before);
            assert_ne!(set(0, enabled), 0);
            assert!(!TITLE_ATTEMPTED.get());
            assert_eq!(REVERTS.load(Relaxed), before + usize::from(enabled));
        }
    }).join().unwrap();
    assert_eq!(REVERTS.load(Relaxed), 2);
}

#[cfg(windows)]
#[test]
fn suspended_title_audio_registers_on_the_target_before_its_first_instruction() {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{GetExitCodeThread, ResumeThread, WaitForSingleObject};

    extern "system" fn entry(_: *mut std::ffi::c_void) -> u32 {
        u32::from(super::TITLE_ATTEMPTED.get())
    }

    // Each process reads the opt-in once. Exercise all settings without
    // changing the environment under other tests.
    let Ok(expected) = std::env::var("VODKA_TEST_AUDIO_MMCSS") else {
        for value in [None, Some("0"), Some("1")] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", std::thread::current().name().unwrap()])
                .env("VODKA_TEST_AUDIO_MMCSS", value.unwrap_or("0"))
                .env_remove("LARP_AUDIO_MMCSS");
            if let Some(value) = value {
                child.env("LARP_AUDIO_MMCSS", value);
            }
            let output = child.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed;"),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };
    for priority in [0, super::THREAD_PRIORITY_TIME_CRITICAL] {
        let thread = super::CreateThread(
            null(), 0, entry as *const _, null_mut(), super::CREATE_SUSPENDED, null_mut(),
        );
        assert!(!thread.is_null());
        let set = super::SetThreadPriority(thread, priority);
        let mut attempted = 0;
        // SAFETY: this test owns the handle. The entry uses no borrowed data
        // and returns whether it attempted MMCSS, independent of OS support.
        let (resumed, wait, read) = unsafe {
            let resumed = ResumeThread(thread);
            let wait = WaitForSingleObject(thread, 5000);
            let read = GetExitCodeThread(thread, &mut attempted);
            CloseHandle(thread);
            (resumed, wait, read)
        };
        assert_ne!(set, 0);
        assert_eq!(resumed, 1);
        assert_eq!(wait, WAIT_OBJECT_0);
        assert_ne!(read, 0);
        assert_eq!(attempted, u32::from(expected == "1" && priority == super::THREAD_PRIORITY_TIME_CRITICAL));
        assert!(!super::TITLE_ATTEMPTED.get());
    }
}

#[test]
fn recording_priority_and_audio_mmcss_require_explicit_opt_in() {
    for value in [None, Some("0"), Some("off"), Some("false"), Some("other")] {
        assert!(!super::priority_opt_in(value));
    }
    for value in [" 1 ", "ON", "true"] {
        assert!(super::priority_opt_in(Some(value)));
    }
}

#[test]
fn recording_priority_respects_title_cap_and_restores_after_nested_phases() {
    use std::cell::Cell;
    for (cap, expected) in [(None, 2), (Some(15), 2), (Some(1), 1), (Some(0), 0), (Some(-2), -2)] {
        let priority = Cell::new(-2);
        let writes = Cell::new(0);
        let get = || priority.get();
        let set = |p| {
            priority.set(p);
            writes.set(writes.get() + 1);
            true
        };
        let result = super::record_at_priority(cap, get, set, || {
            assert_eq!(get(), expected);
            let nested = super::record_at_priority(cap, get, set, get);
            assert_eq!(get(), expected);
            nested
        });
        assert_eq!(result, expected);
        assert_eq!(get(), -2);
        assert_eq!(writes.get(), if expected == -2 { 0 } else { 2 });
    }
}

#[test]
fn recording_priority_leaves_higher_priorities_and_failed_calls_alone() {
    for existing in [2, 15, i32::MAX] {
        let result = super::record_at_priority(None, || existing, |_| panic!("unexpected write"), || 42);
        assert_eq!(result, 42);
    }
    let result = super::record_at_priority(
        None,
        || 0,
        |p| {
            assert_eq!(p, 2);
            false
        },
        || 42,
    );
    assert_eq!(result, 42);
}

#[test]
fn recording_priority_preserves_a_change_during_the_phase() {
    use std::cell::Cell;
    for changed in [-1, 1, 15, i32::MAX] {
        let priority = Cell::new(0);
        super::record_at_priority(
            None,
            || priority.get(),
            |p| {
                priority.set(p);
                true
            },
            || {
                assert_eq!(priority.get(), 2);
                priority.set(changed);
            },
        );
        assert_eq!(priority.get(), changed);
    }
}

#[test]
fn background_affinity_respects_classes_and_process_restrictions() {
    assert_eq!(super::spare_cores(0xffff, 0x0fff), 0xf000);
    assert_eq!(super::spare_cores(0x7fff, 0x0fff), 0);
    assert_eq!(super::spare_cores(0xffff, 0xffff), 0);
    assert_eq!(super::spare_cores(0xf001, 0x0fff), 0);
}

#[test]
fn symmetric_l3_domains_choose_one_console_sized_domain() {
    let first = 0xffff;
    let second = 0xffff_0000;
    assert_eq!(
        largest_cache_mask(&[(32, second), (32, first)], first | second),
        first
    );
}

#[test]
fn symmetric_l3_domains_smaller_than_console_keep_the_union() {
    let first = 0x0fff;
    let second = 0x0fff_0000;
    assert_eq!(
        largest_cache_mask(&[(32, first), (32, second)], first | second),
        first | second
    );
}

#[test]
fn symmetric_l3_tie_uses_the_exact_console_processor_threshold() {
    let fourteen = (1u64 << CONSOLE_PROCESSORS) - 1;
    let second_fourteen = fourteen << 16;
    assert_eq!(
        largest_cache_mask(
            &[(32, second_fourteen), (32, fourteen)],
            fourteen | second_fourteen
        ),
        fourteen
    );

    let thirteen = (1u64 << (CONSOLE_PROCESSORS - 1)) - 1;
    let second_thirteen = thirteen << 16;
    assert_eq!(
        largest_cache_mask(
            &[(32, second_thirteen), (32, thirteen)],
            thirteen | second_thirteen
        ),
        thirteen | second_thirteen
    );
}

#[test]
fn unequal_l3_sizes_keep_the_largest_domain() {
    let first = 0xffff;
    let second = 0xffff_0000;
    assert_eq!(
        largest_cache_mask(&[(32, first), (96, second)], first | second),
        second
    );
}

#[test]
fn a_single_largest_l3_domain_keeps_existing_selection() {
    let larger_cache = 0x0fff;
    let smaller_cache = 0xffff_0000;
    assert_eq!(
        largest_cache_mask(
            &[(96, larger_cache), (32, smaller_cache)],
            larger_cache | smaller_cache
        ),
        larger_cache
    );
}

#[test]
fn selected_l3_mask_is_limited_to_the_fastest_class() {
    let first = 0xffff;
    let fastest = 0x00ff;
    assert_eq!(largest_cache_mask(&[(96, first)], fastest), fastest);
}

#[test]
fn no_l3_cache_data_returns_an_empty_mask() {
    assert_eq!(largest_cache_mask(&[], u64::MAX), 0);
}
