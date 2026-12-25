#[test]
fn only_pausing_dlss_keeps_streamline_resources() {
    use super::{Generator, retain_when_off};
    assert!(retain_when_off(Some(Generator::Dlss)));
    assert!(!retain_when_off(Some(Generator::Fsr)));
    assert!(!retain_when_off(None));
}

use super::{Arc, AtomicBool, COPY_SLOTS, CopySlot, continuous_interval, copy_slot, dlss_status, recent_presents};

#[test]
fn resize_requires_both_owners_before_any_commit() {
    use super::{Finished, ResizeError, preflight, retire_completed};
    use std::time::{Instant, Duration};
    let now = Instant::now();
    for (sent, seen, error) in [
        ([7, 7], [7, 6], ResizeError::TimedOut([7, 6])),
        ([7, 7], [6, 7], ResizeError::TimedOut([6, 7])),
        ([7, 7], [u64::MAX, 6], ResizeError::Removed(0)),
        ([7, 7], [7, u64::MAX], ResizeError::Removed(1)),
        ([0, 0], [u64::MAX, 0], ResizeError::Removed(0)),
        ([0, 7], [0, 6], ResizeError::TimedOut([0, 6])),
        ([7, 0], [6, 0], ResizeError::TimedOut([6, 0])),
    ] {
        let mut holds = vec![(7, Arc::new(7))];
        let weak = Arc::downgrade(&holds[0].1);
        let mut commit = |done: [Finished; 2]| retire_completed(&mut holds, done[0]);
        let first = preflight(sent, now, || now, || seen, |_| panic!()).map(&mut commit);
        assert_eq!(first, Err(error));
        assert!(weak.upgrade().is_some());
        preflight(sent, now, || now, || [7, 8], |_| panic!()).map(commit).unwrap();
        assert!(weak.upgrade().is_none());
    }
    for sent in [[0, 0], [0, 7], [7, 0], [7, 7]] {
        assert_eq!(preflight(sent, now, || now, || sent, |_| panic!()), Ok(sent.map(Finished)));
    }
    let t = std::cell::Cell::new(now);
    let deadline = now + Duration::from_micros(250);
    let mut sleeps = Vec::new();
    let done = preflight([7, 7], deadline, || t.get(),
        || [7, if t.get() == deadline { 7 } else { 6 }],
        |d| { sleeps.push(d.as_micros()); t.set(t.get() + d); });
    assert_eq!(sleeps, [200, 50]);
    assert_eq!(done, Ok([Finished(7); 2]));
}

#[test]
fn stopped_lists_drain_once_before_nonblocking_pool_trim() {
    use super::{completion, next_signal, retire_completed, trim_copies, Relaxed};
    use std::sync::Mutex;
    let retry = AtomicBool::new(true);
    let pair = Arc::new(7);
    let pool = Mutex::new(vec![pair.clone()]);
    let mut retiring = vec![(7, pair.clone())];
    let weak = Arc::downgrade(&pair);
    for value in [6, 6, u64::MAX, 7, 7, 8] {
        if let Some(done) = completion(value) {
            retire_completed(&mut retiring, done);
            assert_eq!(done.0 >= 7, retiring.is_empty());
        } else {
            assert_eq!(retiring.len(), 1);
        }
        trim_copies(&pool, &retry, || true);
        assert!(retry.load(Relaxed));
    }
    drop(pair);
    let guard = pool.lock().unwrap();
    trim_copies(&pool, &retry, || panic!());
    assert!(retry.load(Relaxed));
    drop(guard);
    trim_copies(&pool, &retry, || false);
    assert!(weak.upgrade().is_some());
    trim_copies(&pool, &retry, || true);
    assert!(weak.upgrade().is_none());
    assert!(!retry.load(Relaxed));
    assert_eq!(next_signal(6), Some(7));
    assert_eq!(next_signal(u64::MAX - 1), None);
    assert_eq!(next_signal(u64::MAX), None);
}

#[test]
fn transitions_and_shared_only_capture_preserve_live_readers() {
    use super::{Generator, keep_inputs, selected};
    for generator in Generator::BOTH {
        assert_eq!(selected((generator, 0)), None);
        assert_eq!(selected((generator, 1)), Some(generator));
        for requested in [0, 1] {
            assert!(keep_inputs(true, 0, true, requested));
            assert!(!keep_inputs(true, 0, false, requested));
            assert!(keep_inputs(false, 1, false, requested));
            assert_eq!(keep_inputs(false, 0, false, requested), requested > 0);
        }
    }
}

#[test]
fn stale_success_or_miss_cannot_overwrite_a_new_pose() {
    use super::{AtomicU64, Publication, Release, current_inputs, publish_current};
    use std::sync::Mutex;
    let epoch = AtomicU64::new(7);
    let pending = Mutex::new((None, None));
    let pool = Mutex::new(Vec::<u8>::new());
    let publish = |captured, key, pose| publish_current(&pending, &epoch, captured, || true, |state| {
        if key != 0 { state.0 = pose; }
        state.1 = pose;
        pose.is_none()
    });
    assert_eq!(publish(7, 1, Some(1)), Publication::Accepted { cut: false });
    {
        let mut queue = pending.lock().unwrap();
        epoch.fetch_add(1, Release);
        *queue = (None, None);
    }
    assert_eq!(publish(8, 2, Some(2)), Publication::Accepted { cut: false });
    assert!(current_inputs(&pool, &epoch, 7).is_none());
    for (key, pose) in [(1, Some(1)), (1, None), (0, None)] {
        assert_eq!(publish(7, key, pose), Publication::Stale);
        assert_eq!(*pending.lock().unwrap(), (Some(2), Some(2)));
    }
    assert_eq!(publish(8, 0, None), Publication::Accepted { cut: true });
    assert_eq!(*pending.lock().unwrap(), (Some(2), None));
}

#[test]
fn pacer_startup_is_cached_including_failure() {
    for result in [Ok(()), Err("no gameplay host"), Err("OS spawn error")] {
        let slot = std::sync::OnceLock::new();
        assert_eq!(super::start_worker(&slot, || result.map_err(str::to_owned)), result);
        assert_eq!(super::start_worker(&slot, || panic!()), result);
    }
}

#[test]
fn pair_deadline_is_relative_to_actual_entry_even_when_present_blocks() {
    use super::{Cadence, Duration, Instant, Show};
    let us = Duration::from_micros;
    let t = Instant::now();
    for period in [33334, 25000, 16668] {
        for prep in [0, 6000, 9000] {
            let mut cadence = Cadence::default();
            assert_eq!(cadence.arrive(t, true), None);
            assert!(!cadence.permit(t, false));
            let entry = t + us(period + prep);
            assert_eq!(cadence.arrive(t + us(period), true), Some(us(period)));
            assert!(cadence.permit(entry, false));
            for block in [0, period / 2, period / 2 + 2000] {
                let show = Show::Called { entered: entry, returned: entry + us(block), hr: 0 };
                let due = show.due(us(period)).unwrap();
                assert_eq!(due - entry, us(period / 2));
                if period == 16668 && prep == 9000 { assert_eq!(due - (t + us(period)), us(17334)); }
                assert_eq!(due.saturating_duration_since(entry + us(block)), us((period / 2).saturating_sub(block)));
                cadence.kept = Some(due);
                cadence.paired = true;
                assert!(!cadence.permit(due, false));
                assert!(!cadence.permit(due + us(period / 2), true));
                assert!(cadence.permit(entry + us(period), false));
                assert!(!cadence.permit(due + us(period), false));
            }
        }
    }
}

#[test]
fn pause_focus_and_recovery_reseed_the_estimate() {
    use super::{Cadence, Duration, Instant};
    let mut c = Cadence::default();
    let t = Instant::now();
    let ms = Duration::from_millis;
    assert_eq!(c.arrive(t, true), None);
    assert_eq!(c.arrive(t + ms(20), true), Some(ms(20)));
    assert_eq!(c.arrive(t + ms(50), true), Some(ms(30)));
    assert_eq!(c.interval, Some(ms(25)));
    assert_eq!(c.arrive(t + ms(151), true), None);
    assert_eq!(c.interval, None);
    assert_eq!(c.arrive(t + ms(152), true), Some(ms(1)));
    assert_eq!(c.interval, Some(ms(4)));
    assert_eq!(c.arrive(t + ms(153), false), None);
    assert_eq!(c.arrive(t + ms(200), true), None);
    assert_eq!(c.arrive(t + ms(216), true), Some(ms(16)));
    assert_eq!(c.interval, Some(ms(16)));
}

#[test]
fn kept_retries_only_before_a_call_and_never_creates_a_failed_pair() {
    use super::{Duration, Instant, Show, deliver_kept};
    let t = Instant::now();
    for hr in [-1, 0, 1] {
        let mut calls = 0;
        let show = deliver_kept(true, || {
            calls += 1;
            Show::Called { entered: t, returned: t, hr }
        });
        assert_eq!(calls, 1);
        assert_eq!(show.due(Duration::from_millis(20)).is_some(), hr == 0);
    }
    for paired in [true, false] {
        let mut calls = 0;
        let show = deliver_kept(paired, || { calls += 1; Show::NotSubmitted });
        assert_eq!(calls, if paired { 2 } else { 1 });
        assert!(show.due(Duration::from_millis(20)).is_none());
    }
}

#[test]
fn guide_copy_brackets_queue_specific_srvs_on_the_recording_list() {
    use crate::barriers::{ACCESS_SHADER_RESOURCE, holds, resolve_subresource_layout};
    let shape = [2, 2, 2];
    let entries = [([1, 0, 0, 0, 0, 0], 21), ([7, 0, 0, 0, 0, 0], 27)];
    let mut changes = Vec::new();
    super::guide_transitions(
        shape,
        |i| resolve_subresource_layout(shape, if i < 4 { 19 } else { 25 }, entries, i),
        |sub, layout| changes.push((sub[0], layout)),
    ).unwrap();
    assert_eq!(changes, [(1, 21), (7, 27)]);
    assert!(changes.iter().all(|&(_, layout)| holds(layout, ACCESS_SHADER_RESOURCE)));
}

#[test]
fn frame_history_ignores_the_old_camera_on_reset_then_resumes_motion() {
    use super::View;
    let translation = |x| [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [x, 0.0, 0.0, 1.0]];
    let camera = |x: f64| View {
        to_world: translation(x),
        from_world: translation(-x),
        to_clip: translation(0.0),
        from_clip: translation(0.0),
        near: 0.1,
        far: 100.0,
        fov: 1.0,
        aspect: 1.0,
    };
    let mut constants = crate::streamline::Constants::default();
    let mut earlier = None;
    for (x, requested, expected_reset, motion) in [
        (2.0, false, true, 0.0),
        (5.0, false, false, 3.0),
        (90.0, true, true, 0.0),
        (91.0, false, false, 1.0),
    ] {
        let current = camera(x);
        assert_eq!(current.set_history(&mut constants, earlier.as_ref(), requested), expected_reset);
        assert_eq!(constants.reset, u8::from(expected_reset));
        assert_eq!(constants.clip_to_prev_clip, super::single(&translation(motion)));
        assert_eq!(constants.prev_clip_to_clip, super::single(&translation(-motion)));
        earlier = Some(current);
    }
}

#[test]
fn nr_preserves_warp_only_inputs_and_explicit_misses() {
    for value in [Some(7), None] {
        let mut slot = Some(value);
        assert_eq!(super::read_nr(&mut slot, true, |i| Some(*i)), value);
        assert_eq!(slot, Some(value));
        assert_eq!(super::read_nr(&mut slot, false, |i| Some(*i)), value);
        assert_eq!(slot, None);
        assert_eq!(super::read_nr(&mut slot, false, |i| Some(*i)), None);
    }
}

#[test]
fn distortion_field_and_warped_picture_are_paired() {
    use crate::framewarp::WarpPath::{FrameGeneration, RotationField};
    for recorded in [false, true] {
        assert!(!super::use_warped_picture(None, true, recorded));
        assert!(!super::use_warped_picture(Some(RotationField), false, recorded));
        assert!(!super::use_warped_picture(Some(FrameGeneration), false, recorded));
        assert!(super::use_warped_picture(Some(FrameGeneration), true, recorded));
        assert_eq!(super::use_warped_picture(Some(RotationField), true, recorded), recorded);
    }
}

#[test]
fn dlss_support_status_fits_f10_and_preserves_other_failures() {
    // settings/menu.rs reserves one column at each edge of its 76-column panel.
    for code in [2, 3, 4, 6, 7, 42, i32::MIN, i32::MAX] {
        let why = format!("DLSS: {}", crate::streamline::support_error(code));
        let text = super::unavailable_status(&why);
        assert!(text.starts_with(&format!("DLSS error {code} - ")));
        assert!(text.chars().count() <= 74, "{text}");
        assert!(super::unavailable_status(&format!("{why}; FSR: missing")).ends_with("; FSR: missing."));
    }
    for why in ["FSR: missing", "DLSS: no camera", "DLSS: no camera; FSR: missing"] {
        assert_eq!(super::unavailable_status(why), format!("Not there: {why}."));
    }
}

#[test]
fn abandoned_recording_cannot_clear_or_replay_inputs_after_pointer_reuse() {
    use super::{This, discard_pending, record_pending, submit_pending};
    let ids = [0u32; 2];
    let [a, b]: [This; 2] = ids.each_ref().map(|id| std::ptr::from_ref(id).cast());
    for stale in [None, Some("discarded")] {
        let mut pending = Vec::new();
        record_pending(&mut pending, a as usize, stale);
        record_pending(&mut pending, b as usize, Some("valid"));
        discard_pending(&mut pending, a as usize);
        let mut seen = Vec::new();
        submit_pending(&mut pending, &[b, a], |input| seen.push(input));
        assert_eq!(seen, [Some("valid")]);
    }
}

#[test]
fn frame_history_recovers_after_a_missed_copy_with_one_reset() {
    use super::{This, carry_reset, discard_pending, record_pending, submit_pending};

    let ids = [0u32; 2];
    let [a, b]: [This; 2] = ids.each_ref().map(|id| std::ptr::from_ref(id).cast());
    // The bool represents the input's reset flag, without GPU resources.
    let mut pending = Vec::new();
    let record = |p: &mut Vec<(usize, Option<bool>)>, list: This, mut next: Option<bool>| {
        let key = list as usize;
        let prior = p.iter_mut().find(|(k, _)| *k == key).map(|(_, input)| input);
        carry_reset(prior, &mut next, |flag| flag);
        record_pending(p, key, next);
    };
    let present = |p: &mut Vec<(usize, Option<bool>)>, lists: &[This]| {
        let mut submitted: Option<Option<bool>> = None;
        for list in lists {
            submit_pending(p, std::slice::from_ref(list), |mut input| {
                carry_reset(submitted.as_mut(), &mut input, |flag| flag);
                submitted = Some(input);
            });
        }
        submitted.flatten()
    };
    for previous in [None, Some(true), Some(false)] {
        for same in [true, false] {
            record(&mut pending, a, previous);
            record(&mut pending, if same { a } else { b }, Some(false));
            assert_eq!(present(&mut pending, &[a, b]), Some(previous.unwrap_or(true)));
            record(&mut pending, b, Some(false));
            assert_eq!(present(&mut pending, &[b]), Some(false));
        }
    }
    record(&mut pending, a, None);
    discard_pending(&mut pending, a as usize);
    record(&mut pending, a, Some(false));
    assert_eq!(present(&mut pending, &[a]), Some(false));
    record(&mut pending, a, Some(true));
    record(&mut pending, b, None);
    assert_eq!(present(&mut pending, &[a, b]), None);
    let others = [0u32; COPY_SLOTS];
    record(&mut pending, a, None);
    for id in &others {
        record(&mut pending, std::ptr::from_ref(id).cast(), Some(false));
    }
    record(&mut pending, b, Some(false));
    assert_eq!(present(&mut pending, &[a, b]), Some(true));
    assert_eq!(pending.len(), COPY_SLOTS);
    record(&mut pending, a, None);
    record(&mut pending, b, Some(false));
    assert_eq!(present(&mut pending, &[b, a]), None);
}

#[test]
fn missed_upscale_invalidates_only_the_matching_submission() {
    use super::{This, record_pending, submit_pending};

    // Only addresses are compared. No command list or GPU resources are needed.
    let ids = [0u32; 3];
    let [a, b, unrelated]: [This; 3] = ids.each_ref().map(|id| std::ptr::from_ref(id).cast());
    let mut pending = Vec::new();
    let mut submitted = Some("previous");
    record_pending(&mut pending, a as usize, Some("stale"));
    record_pending(&mut pending, b as usize, Some("other"));
    record_pending(&mut pending, a as usize, None);
    submit_pending(&mut pending, &[unrelated], |input| submitted = input);
    assert_eq!(submitted, Some("previous"));
    submit_pending(&mut pending, &[b], |input| submitted = input);
    assert_eq!(submitted, Some("other"));
    submit_pending(&mut pending, &[a], |input| submitted = input);
    assert_eq!(submitted, None);
    assert!(pending.is_empty());

    // A later success on the same list supersedes a miss. Submission order wins.
    record_pending(&mut pending, a as usize, None);
    record_pending(&mut pending, a as usize, Some("recovered"));
    record_pending(&mut pending, b as usize, None);
    let mut events = Vec::new();
    submit_pending(&mut pending, &[b, a, b], |input| events.push(input));
    assert_eq!(events, [None, Some("recovered")]);
    assert!(pending.is_empty());
}

#[test]
fn dlss_status_separates_configured_and_reported_frames() {
    assert_eq!(dlss_status(3, 1, None), "DLSS: taken at the title's next present. 4x requested, cap 2x.");
    let mut seen = 0;
    assert!(dlss_status(1, 3, Some(seen)).contains("waiting for samples"));
    // A reported 1 stays 1 even during F9's five-present grace period.
    for _ in 0..5 {
        seen = recent_presents(seen, true, Some((0, 1, 1)));
    }
    assert_eq!(dlss_status(1, 3, Some(seen)), "DLSS 2x configured, recent average 1.0x.");
    assert_eq!(
        dlss_status(3, 1, Some(seen)),
        "DLSS 2x configured, recent average 1.0x. 4x requested, cap 2x."
    );
    for _ in 0..4 {
        seen = recent_presents(seen, true, Some((0, 2, 1)));
    }
    assert!(dlss_status(1, 3, Some(seen)).ends_with("1.5x."));
    for _ in 0..4 {
        seen = recent_presents(seen, true, Some((0, 2, 1)));
    }
    assert!(dlss_status(1, 3, Some(seen)).ends_with("2.0x."));
}

#[test]
fn reset_present_is_discarded_when_its_count_arrives() {
    let skip = AtomicBool::new(false);
    let mut history = 0;
    for (reset, count, expected) in [(false, 3, 3), (true, 3, 0), (false, 1, 0), (false, 3, 3)] {
        history = recent_presents(history, continuous_interval(&skip, reset), Some((0, count, 3)));
        assert_eq!(history, expected);
    }
}

#[test]
fn dlss_status_discards_stale_and_unavailable_counts() {
    let prior = recent_presents(0, true, Some((0, 4, 3)));
    assert!(dlss_status(3, 3, Some(prior)).ends_with("4.0x."));
    assert_eq!(recent_presents(prior, false, Some((0, 4, 3))), 0);
    for invalid in [None, Some((1, 2, 1)), Some((0, 0, 1)), Some((0, u32::MAX, 1))] {
        assert_eq!(recent_presents(prior, true, invalid), 0);
    }
}

#[test]
fn input_copy_pool_uses_only_idle_slots() {
    let pool: Vec<_> = (0..COPY_SLOTS).map(Arc::new).collect();
    let mut in_flight = pool.clone();
    assert_eq!(copy_slot(&pool[..COPY_SLOTS - 1], |_| true), Some(CopySlot::New));
    assert_eq!(copy_slot(&pool, |_| true), None);

    let last = COPY_SLOTS - 1;
    in_flight.pop();
    assert_eq!(copy_slot(&pool, |&key| key == last), Some(CopySlot::Reuse(last)));
    assert_eq!(copy_slot(&pool, |&key| key == 0), Some(CopySlot::Replace(last)));
}
