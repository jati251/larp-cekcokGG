use super::*;

fn push(file: &mut Vec<u8>, bytes: &[u8]) {
    file.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    file.extend_from_slice(bytes);
}

fn container<'a>(stored: &'a HashMap<String, StoredShader>, bytes: &[u8]) -> &'a [u8] {
    let hash = blake3::hash(bytes);
    let StoredShader::Bytes(full, body) = &stored[&hash.to_hex()[..16]] else {
        panic!("replay should resolve shaders lazily");
    };
    assert_eq!(*full, hash);
    assert_eq!(body, bytes);
    body
}

#[test]
fn replay_stops_at_every_torn_header_length_and_body() {
    let mut file = SHADERS_TAG.to_vec();
    let mut ends = vec![file.len()];
    let records = [b"first".as_slice(), b"", b"second", b"first"];
    for bytes in records {
        push(&mut file, bytes);
        ends.push(file.len());
    }
    for end in 0..=file.len() {
        let (stored, whole) = parse_shaders(&file[..end], None).unwrap();
        let complete = ends.partition_point(|&size| size <= end);
        assert_eq!(whole, ends[..complete].last().copied().unwrap_or(0) as u64);
        let bodies = &records[..complete.saturating_sub(1)];
        assert_eq!(stored.len(), bodies.len().min(3));
        for bytes in bodies {
            container(&stored, bytes);
        }
    }
    file[0] ^= 1;
    let (stored, whole) = parse_shaders(file.as_slice(), None).unwrap();
    assert!(stored.is_empty());
    assert_eq!(whole, 0);
}

#[test]
fn selected_replay_keeps_only_requested_complete_containers() {
    assert!(selected_containers(&HashSet::new()).is_empty());
    let mut file = SHADERS_TAG.to_vec();
    push(&mut file, b"unused");
    push(&mut file, b"wanted");
    let complete = file.len();
    push(&mut file, b"last");
    let wanted = blake3::hash(b"wanted").to_hex();
    let last = blake3::hash(b"last").to_hex();
    let absent = blake3::hash(b"absent").to_hex();
    let needed = HashSet::from([&wanted[..16], &last[..16], &absent[..16]]);
    for end in 0..=file.len() {
        let (selected, whole) = parse_shaders(&file[..end], Some(&needed)).unwrap();
        let (_, unfiltered_whole) = parse_shaders(&file[..end], None).unwrap();
        assert_eq!(whole, unfiltered_whole);
        assert_eq!(selected.len(), usize::from(end >= complete) + usize::from(end == file.len()));
        if end >= complete {
            container(&selected, b"wanted");
        }
        if end == file.len() {
            container(&selected, b"last");
        }
    }
}

#[test]
fn empty_runs_count_every_length_and_keep_their_place_in_file_order() {
    let mut file = SHADERS_TAG.to_vec();
    file.resize(file.len() + 4 * 65536, 0);
    push(&mut file, b"middle");
    push(&mut file, b"");
    push(&mut file, b"");
    let end = file.len();
    file.extend_from_slice(&[0; 3]);

    let mut seen = Vec::new();
    let whole = read_records(file.as_slice(), SHADERS_TAG, |body| {
        seen.push(std::mem::take(body));
        true
    })
    .unwrap();
    assert_eq!(whole, end as u64);
    assert_eq!(seen, [b"".as_slice(), b"middle", b""]);
    let (stored, whole) = parse_shaders(file.as_slice(), None).unwrap();
    assert_eq!(whole, end as u64);
    assert_eq!(stored.len(), 2);
    container(&stored, b"");
    container(&stored, b"middle");

    // An empty pipeline is invalid. Do not skip ahead to a later valid record.
    let mut pipelines = TAG.to_vec();
    push(&mut pipelines, b"");
    push(&mut pipelines, &Record::new(false).body());
    let (keys, saved) = index_records(pipelines.as_slice(), TAG, indexed_key).unwrap();
    assert!(keys.is_empty());
    assert_eq!(saved, TAG.len() as u64);
}

#[test]
fn large_records_cross_buffers_and_read_errors_discard_partial_results() {
    struct Failed(io::ErrorKind);
    impl Read for Failed {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(self.0.into())
        }
    }

    let mut file = SHADERS_TAG.to_vec();
    for _ in 0..BATCH_RECORDS {
        push(&mut file, b"previous");
    }
    let previous = file.len();
    let bytes = vec![42; IO_BUFFER + 3];
    push(&mut file, &bytes);
    let (stored, whole) = parse_shaders(BufReader::with_capacity(31, file.as_slice()), None).unwrap();
    assert_eq!(whole, file.len() as u64);
    assert_eq!(stored.len(), 2);
    container(&stored, b"previous");
    container(&stored, &bytes);
    let hash = blake3::hash(b"previous").to_hex();
    let needed = HashSet::from([&hash[..16]]);
    for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::UnexpectedEof] {
        for end in [3, previous + 1, file.len() - 1, file.len()] {
            for filter in [None, Some(&needed)] {
                let error = parse_shaders(file[..end].chain(Failed(kind)), filter).err().unwrap();
                assert_eq!(error.kind(), kind);
            }
        }
    }
}

#[test]
fn parallel_hashes_keep_the_last_buffer_for_each_key_across_batches() {
    let hash = blake3::hash(&[0; 2048]).to_hex();
    let needed = HashSet::from([&hash[..16]]);
    for (filter, count) in [(None, 128), (Some(&needed), 1)] {
        let mut stored = HashMap::new();
        for _ in 0..2 {
            let mut batch: Vec<_> = (0..257).map(|i| vec![(i % 128) as u8; 2048]).collect();
            // Equal bytes have equal hashes. Track allocations to tell which copy won.
            let last = batch.last().unwrap().as_ptr();
            index_shader_batch(&mut stored, &mut batch, 257 * 2048, 4, filter);
            assert!(batch.is_empty());
            assert_eq!(stored.len(), count);
            assert_eq!(container(&stored, &[0; 2048]).as_ptr(), last);
            for i in 1..count {
                container(&stored, &[i as u8; 2048]);
            }
        }
    }
}

#[test]
fn replay_hands_off_the_container_once_and_shares_the_result() {
    let bytes = b"stored vertex shader for replay".to_vec();
    let ptr = bytes.as_ptr();
    let mut stored = StoredShader::Bytes(blake3::hash(&bytes), bytes);

    let first = stored.resolve("vertex");
    assert_eq!(first.container.as_ptr(), ptr);
    assert!(matches!(&stored, StoredShader::Shared(shader) if Arc::ptr_eq(shader, &first)));
    let again = stored.resolve("pixel");
    assert!(Arc::ptr_eq(&again, &first));
    assert_eq!(again.stage, "vertex");

    let live = super::super::shader("vertex", b"stored vertex shader for replay");
    assert!(Arc::ptr_eq(&live, &first));
}

#[test]
fn replay_reuses_a_title_shader_and_discards_the_duplicate_bytes() {
    let mut bytes = b"shader already supplied by title".to_vec();
    let live = super::super::shader("pixel", &bytes);
    let mut stored = StoredShader::Bytes(blake3::hash(&bytes), bytes.clone());
    bytes.fill(0);

    let replayed = stored.resolve("compute");
    assert_eq!(replayed.stage, "pixel");
    assert!(Arc::ptr_eq(&live, &replayed));
    assert_eq!(replayed.container, b"shader already supplied by title");
    assert!(matches!(stored, StoredShader::Shared(_)));
}
