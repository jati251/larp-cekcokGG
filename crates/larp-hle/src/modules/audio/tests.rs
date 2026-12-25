use super::*;

#[test]
fn active_slots_follow_enable_disable_and_single_worker_fallback() {
    let mut words = [[0u32; 16]; 130];
    let xma = Xma::new(words.as_mut_ptr() as usize, words.len() as u32);
    let mut busy = Vec::new();
    let mut wakes = Vec::new();
    for index in [0, 63, 64, 129, 64] {
        xma.enable(index, |i| wakes.push(i));
    }
    assert_eq!(wakes, [0, 63, 64, 129, 64]);
    assert_eq!(xma.pump_partition(&mut busy, 0, 2), 2);
    assert_eq!(xma.pump_partition(&mut busy, 1, 2), 2);
    assert_eq!(xma.pump_partition(&mut busy, 0, 1), 4);
    for index in [0, 64, 64] {
        xma.disable(index);
    }
    assert_eq!(xma.pump_partition(&mut busy, 0, 2), 0);
    assert_eq!(xma.pump_partition(&mut busy, 1, 2), 2);
    for index in [63, 129] {
        xma.disable(index);
    }
    assert!(xma.active_mask.iter().all(|word| word.load(Ordering::Acquire) == 0));
    assert_eq!(xma.pump_partition(&mut busy, 0, 1), 0);
}

#[test]
fn enable_between_idle_scan_and_park_wakes_the_owner() {
    let mut words = [[0u32; 16]; 2];
    let xma = Xma::new(words.as_mut_ptr() as usize, 2);
    let (tx, rx) = std::sync::mpsc::channel();
    let (ready, scanned) = std::sync::mpsc::channel();
    let notified = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut busy = Vec::new();
            assert_eq!(xma.pump_partition(&mut busy, 1, 2), 0);
            ready.send(()).unwrap();
            // Force the wake before park, without an intervening blocking wait
            // on this thread that could consume the unpark token.
            let deadline = Instant::now() + Duration::from_secs(2);
            while !notified.load(Ordering::Relaxed) {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            std::thread::park_timeout(Duration::from_secs(5));
            tx.send(xma.pump_partition(&mut busy, 1, 2)).unwrap();
        });
        scanned.recv_timeout(Duration::from_secs(2)).unwrap();
        let threads = [std::thread::current(), worker.thread().clone()];
        xma.enable(1, |i| {
            assert_eq!(xma.active_mask[0].load(Ordering::Acquire), 2);
            unpark_decoder_slot(&threads, i);
        });
        notified.store(true, Ordering::Relaxed);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        worker.join().unwrap();
    });
    xma.disable(1);
}

#[test]
fn ready_pcm_reaches_the_ring_before_decoding_ahead() {
    let (ptr, apu) = heap_alloc(BLOCK_BYTES, 256).unwrap();
    let mut words = [0; 16];
    words[7] = apu;
    let context = Context(words.as_mut_ptr());
    context.set_field(0, 22, 5, 1);
    context.set_field(1, 31, 1, 1);
    let ring = Mutex::new(Taken::default());
    let tuning = Tuning {
        priority: false,
        lead_ms: 60,
        hold: Duration::from_secs(1),
        refill: true,
    };
    let mut voice = Voice::new(new_buffers(60), 0);
    voice.pcm.extend([42; SAMPLES_PER_BLOCK]);
    // No input left. Looking ahead would already mark it invalid.
    assert!(step_tuned(0, context, &mut voice, &ring, &tuning));
    assert_eq!(context.field(1, 31, 1), 0);
    assert_eq!(voice.trace.produced, SAMPLES_PER_BLOCK);
    assert!(voice.dry_since.is_none());
    assert_eq!(context.get(2), 0);
    assert!(!step_tuned(0, context, &mut voice, &ring, &tuning));
    assert!(voice.dry_since.is_some());
    assert_eq!(context.field(2, 26, 5), INPUT_INVALID);
    heap_free(ptr);
}

#[test]
fn wrapped_pcm_blocks_match_vec_drain_through_reuse_and_padded_tails() {
    let (ptr, apu) = heap_alloc(BLOCK_BYTES * 3, 256).unwrap();
    let mut words = [0; 16];
    words[7] = apu;
    let context = Context(words.as_mut_ptr());
    context.set_field(0, 22, 5, 3);
    context.set_field(1, 31, 1, 1);
    let mut voice = Voice::new((VecDeque::with_capacity(271), vec![], vec![]), 0);
    let mut reference = Vec::new();
    let mut wrapped = false;
    let mut write = 0;
    for step in 0..100 {
        if step == 50 {
            voice = Voice::new(voice.into_buffers(), 0);
            reference.clear();
            assert!(voice.pcm.is_empty());
        }
        let n = if reference.is_empty() { 181 } else { SAMPLES_PER_BLOCK };
        let samples = (0..n).map(|i| ((step * 257 + i) as i16).wrapping_mul(193));
        voice.pcm.extend(samples.clone());
        reference.extend(samples);
        wrapped |= voice.pcm.as_slices().0.len() < SAMPLES_PER_BLOCK;
        voice.ended = step % 17 == 16;
        while reference.len() >= SAMPLES_PER_BLOCK || (voice.ended && !reference.is_empty()) {
            context.set_field(0, 27, 5, write);
            let next = fill_block(context, &mut voice, Writer::Decoder).unwrap();
            assert_eq!(next, (write + 1) % 3);
            let mut expected = [0; BLOCK_BYTES];
            let count = reference.len().min(SAMPLES_PER_BLOCK);
            for (dst, sample) in expected.chunks_exact_mut(2).zip(reference.drain(..count)) {
                dst.copy_from_slice(&sample.to_le_bytes());
            }
            // SAFETY: the test owns the three blocks and the write finished.
            let actual = unsafe {
                std::slice::from_raw_parts(ptr.add(write as usize * BLOCK_BYTES), BLOCK_BYTES)
            };
            assert_eq!(actual, expected);
            assert_eq!(voice.pcm, reference);
            write = next;
        }
    }
    assert!(wrapped);
    heap_free(ptr);
}

#[test]
fn mixer_defers_a_busy_mapping_without_consuming_pcm_and_decoder_retries() {
    let (ptr, apu) = heap_alloc(BLOCK_BYTES, 256).unwrap();
    let mut words = [0; 16];
    words[7] = apu;
    let context = Context(words.as_mut_ptr());
    context.set_field(0, 22, 5, 1);
    context.set_field(1, 31, 1, 1);
    let mut voice = Voice::new(new_buffers(60), 0);
    voice.pcm.extend([-1234, 42]);
    voice.ended = true;

    {
        let _heap = HEAP.write().unwrap();
        assert_eq!(fill_block(context, &mut voice, Writer::Mixer), None);
        // SAFETY: this test owns the block and the mapping is write-locked.
        assert_eq!(unsafe { std::slice::from_raw_parts(ptr, BLOCK_BYTES) }, &[0; BLOCK_BYTES]);
        assert_eq!(voice.pcm.len(), 2);
        assert_eq!((voice.trace.produced, voice.trace.peak), (0, 0));
    }
    // A ring that extends past the block must fail even on its first write.
    context.set_field(0, 22, 5, 2);
    assert_eq!(fill_block(context, &mut voice, Writer::Decoder), None);
    assert_eq!(voice.pcm.len(), 2);
    context.set_field(0, 22, 5, 1);
    let write = fill_block(context, &mut voice, Writer::Decoder).unwrap();
    publish(context, write);
    assert_eq!(context.field(1, 31, 1), 0);
    assert_eq!(voice.trace.peak, 1234);
    assert!(voice.pcm.is_empty());
    // SAFETY: this test owns the block and the synchronous copy finished.
    let out = unsafe { std::slice::from_raw_parts(ptr, BLOCK_BYTES) };
    assert_eq!(&out[..4], &[0x2e, 0xfb, 42, 0]);
    assert!(out[4..].iter().all(|&b| b == 0));
    heap_free(ptr);
}

#[test]
fn a_ring_write_excludes_new_pins_and_mixer_writes_only_on_its_allocation() {
    let (ptr, apu) = heap_alloc(BLOCK_BYTES, 256).unwrap();
    let (other_ptr, other) = heap_alloc(BLOCK_BYTES, 256).unwrap();
    {
        let heap = HEAP.read().unwrap();
        let (block, _) = heap.lookup(apu, BLOCK_BYTES).unwrap();
        heap.with_writable(apu, BLOCK_BYTES, Writer::Decoder, |_| {
            // The pin registry must stay locked through the write itself.
            assert!(matches!(block.inputs.try_lock(), Err(std::sync::TryLockError::WouldBlock)));
            assert!(heap.with_writable(apu, BLOCK_BYTES, Writer::Mixer, |_| ()).is_none());
            assert!(heap.with_writable(other, BLOCK_BYTES, Writer::Mixer, |_| ()).is_some());
        })
        .unwrap();
    }
    heap_free(ptr);
    heap_free(other_ptr);
}

#[test]
fn a_pin_in_a_later_ring_block_prevents_the_first_write_until_drop() {
    let (ptr, apu) = heap_alloc(BLOCK_BYTES * 2, 256).unwrap();
    let mut words = [0; 16];
    words[7] = apu;
    let context = Context(words.as_mut_ptr());
    context.set_field(0, 22, 5, 2);
    context.set_field(1, 31, 1, 1);
    let mut voice = Voice::new(new_buffers(60), 0);
    voice.pcm.extend([42; SAMPLES_PER_BLOCK]);
    // SAFETY: the second block is left read-only until the pin drops.
    let pin = unsafe { Input::pin(apu + BLOCK_BYTES as u32, BLOCK_BYTES) }.unwrap();
    assert_eq!(fill_block(context, &mut voice, Writer::Decoder), None);
    assert_eq!(voice.pcm.len(), SAMPLES_PER_BLOCK);
    assert_eq!(pin.bytes(), &[0; BLOCK_BYTES]);
    drop(pin);
    assert_eq!(fill_block(context, &mut voice, Writer::Decoder), Some(1));
    heap_free(ptr);
}

#[test]
fn submit_notifies_synchronously_during_frame_extraction() {
    let (ptr, apu) = heap_alloc(xma::PACKET_BYTES + 4, xma::PACKET_BYTES).unwrap();
    let notification = apu + xma::PACKET_BYTES as u32;
    // SAFETY: the packet stays read-only until both decoder pins drop.
    let pin = || unsafe { Input::pin(apu, xma::PACKET_BYTES) }.unwrap();
    let first = pin();
    let second = pin();
    drop(first);
    let data = second.bytes();
    // Simulate a preempted decoder. The mixer must complete before the
    // decoder resumes, including when the word shares its allocation.
    let (tx, rx) = std::sync::mpsc::channel();
    let mixer = std::thread::spawn(move || {
        let mut acp = std::ptr::null_mut();
        assert_eq!(AcpHalCreate(&mut acp), S_OK);
        let result = submit(acp, ADVANCE_XMA_READ, 1, 0, std::ptr::null(), notification);
        release(acp);
        tx.send(result).unwrap();
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), S_OK);
    mixer.join().unwrap();
    // SAFETY: the mixer has returned and this word is outside the packet.
    assert_eq!(unsafe { ptr.add(xma::PACKET_BYTES).cast::<u32>().read() }, 1);
    {
        let heap = HEAP.read().unwrap();
        assert!(!heap.notify(apu));
        assert!(heap.with_writable(apu, BLOCK_BYTES, Writer::Decoder, |_| ()).is_none());
    }
    let mut acp = std::ptr::null_mut();
    assert_eq!(AcpHalCreate(&mut acp), S_OK);
    assert_eq!(submit(acp, ADVANCE_XMA_READ, 1, 0, std::ptr::null(), apu), E_INVALIDARG);
    release(acp);
    heap_free(ptr);
    // Unmapping cannot invalidate a slice still in use by a decoder.
    assert_eq!(data, &[0; xma::PACKET_BYTES]);
}

#[test]
fn notifications_require_a_complete_aligned_word() {
    let (ptr, apu) = heap_alloc(7, 16).unwrap();
    {
        let heap = HEAP.read().unwrap();
        heap.notify(apu + 1);
        heap.notify(apu + 4);
        // SAFETY: this test owns all seven bytes and the mapping is stable.
        assert_eq!(unsafe { ptr.cast::<[u8; 7]>().read() }, [0; 7]);
        heap.notify(apu);
        // SAFETY: as above.
        assert_eq!(unsafe { ptr.cast::<[u8; 7]>().read() }, [1, 0, 0, 0, 0, 0, 0]);
    }
    heap_free(ptr);
}

#[test]
fn voice_buffers_reused_after_disable() {
    let pool = Mutex::new(vec![new_buffers(60)]);
    let mut voice = Voice::new(take_buffers(&pool, 60), 0);
    voice.pcm.push_back(7);
    voice.frame.push(8);
    voice.encoded.push(9);
    let pcm = voice.pcm.as_slices().0.as_ptr();
    let frame = voice.frame.as_ptr();
    let encoded = voice.encoded.as_ptr();

    give_buffers(&pool, voice.into_buffers());
    let mut voice = Voice::new(take_buffers(&pool, 60), 0);
    assert!(voice.pcm.is_empty() && voice.frame.is_empty() && voice.encoded.is_empty());
    voice.pcm.push_back(0);
    assert_eq!(voice.pcm.as_slices().0.as_ptr(), pcm);
    assert_eq!(voice.frame.as_ptr(), frame);
    assert_eq!(voice.encoded.as_ptr(), encoded);
}

#[test]
fn ring_blocks_wrap_at_the_ring_size() {
    assert_eq!(advance_block(4, 1, 5), 0);
    assert_eq!(advance_block(31, u32::MAX, 7), 6);

    let mut words = [0; 16];
    let context = Context(words.as_mut_ptr());
    context.set_field(0, 22, 5, 5);
    context.set_field(1, 31, 1, 1);
    context.set_field(9, 0, 5, 31);
    publish(context, 1);
    assert_eq!(context.field(0, 27, 5), 1);
    assert_eq!(context.field(1, 31, 1), 0);
}

#[test]
fn dry_hold_keeps_the_tail_until_refill_or_timeout() {
    let mut words = [0; 16];
    let context = Context(words.as_mut_ptr());
    let mut tuning = Tuning {
        priority: false,
        lead_ms: 60,
        hold: Duration::from_secs(60),
        refill: true,
    };
    let mut voice = Voice::new(new_buffers(60), 0);
    voice.pcm.push_back(23);
    voice.decoder = Some(xma::Decoder::new(1, 48_000));

    assert!(!input_ready(context, &mut voice, &tuning, 0));
    assert!(voice.dry_since.is_some() && !voice.ended);
    assert_eq!(context.field(2, 26, 6), INPUT_INVALID | (1 << 5));
    assert!(input_ready(context, &mut voice, &tuning, 1));
    assert!(voice.dry_since.is_none() && !voice.ended);
    assert_eq!(context.field(2, 26, 6), 0);
    assert_eq!(voice.pcm.len(), 1);
    assert_eq!(voice.pcm.front(), Some(&23));

    tuning.hold = Duration::from_millis(1);
    voice.dry_since = Some(Instant::now() - tuning.hold);
    assert!(!input_ready(context, &mut voice, &tuning, 0));
    assert!(voice.dry_since.is_none() && voice.ended);
    assert_eq!(voice.pcm.len(), 1 + xma::FRAME_SAMPLES / 2);
    tuning.refill = false;
    assert!(!input_ready(context, &mut voice, &tuning, 2));
    tuning.refill = true;
    assert!(input_ready(context, &mut voice, &tuning, 2));
    assert!(!voice.ended);
    assert_eq!(context.field(2, 26, 6), 0);
}

#[test]
fn mmcss_failure_hint_only_when_registration_failed() {
    assert!(mmcss_failure_hint(true, false).is_some_and(|hint| hint.contains("Get-Service MMCSS")));
    assert!(mmcss_failure_hint(true, true).is_none());
    assert!(mmcss_failure_hint(false, false).is_none());
}

#[test]
fn heap_range_check_rejects_overflow_and_out_of_bounds() {
    assert!(heap_range_fits(16, 8, 8));
    assert!(heap_range_fits(16, 16, 0));
    assert!(!heap_range_fits(16, 8, 9));
    assert!(!heap_range_fits(16, usize::MAX - 7, 16));
}
