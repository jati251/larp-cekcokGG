use super::*;

#[test]
fn saving_indexes_the_same_complete_shaders_as_replay() {
    for (count, len) in [(2, 8), (256, 2048)] {
        let mut bytes = SHADERS_TAG.to_vec();
        for i in 0..count {
            bytes.extend_from_slice(&(len as u32).to_le_bytes());
            bytes.extend_from_slice(&vec![i as u8; len]);
        }
        let whole = bytes.len() as u64;
        bytes.extend_from_slice(&[255, 255, 255, 255, 1, 2]);
        let (keys, saved) = index_records(bytes.as_slice(), SHADERS_TAG, |body| {
            Some(blake3::hash(body).to_hex()[..16].to_owned())
        }).unwrap();
        let (replay, read) = parse_shaders(bytes.as_slice(), None).unwrap();
        assert_eq!((saved, read), (whole, whole));
        assert_eq!((keys.len(), replay.len()), (count, count));
        for i in 0..count {
            let body = vec![i as u8; len];
            let hash = blake3::hash(&body).to_hex();
            assert!(keys.contains(&hash[..16]));
            let StoredShader::Bytes(full, container) = &replay[&hash[..16]] else {
                panic!("parsing should leave the container unresolved");
            };
            assert_eq!(*full, blake3::hash(&body));
            assert_eq!(container, &body);
        }
    }
}

#[test]
fn saving_stops_at_the_same_invalid_pipeline_as_replay() {
    let mut bytes = TAG.to_vec();
    for body in [Record::new(false).body(), vec![1, 255], Record::new(true).body()] {
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&body);
    }
    let (records, whole) = parse(&bytes);
    let (keys, saved) = index_records(bytes.as_slice(), TAG, indexed_key).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(keys, HashSet::from([records[0].key()]));
    assert_eq!(saved, whole);
}

#[test]
fn pipeline_hints_accept_a_utf8_signature_only_at_byte_zero() {
    let a = "0123456789abcdef0123456789abcdef";
    let b = "fedcba9876543210fedcba9876543210";
    for ending in ["", "\n", "\r\n"] {
        let text = format!("\u{feff}{a}{ending}");
        let reader = BufReader::with_capacity(1, text.as_bytes());
        assert_eq!(read_key_lines(reader), HashSet::from([a.to_owned()]));
    }
    for prefix in ["", "\u{feff}", "\u{feff}\u{feff}"] {
        let text = format!("{prefix}{a}0\n\u{feff}{a}\n{b}");
        assert_eq!(read_key_lines(text.as_bytes()), HashSet::from([b.to_owned()]));
    }
}

#[test]
fn embedded_signatures_reject_only_the_affected_hint() {
    let a = "0123456789abcdef0123456789abcdef";
    let b = "fedcba9876543210fedcba9876543210";
    let c = "11111111111111111111111111111111";
    for bad in [format!("\u{feff}{b}"), format!("{}\u{feff}{}", &b[..16], &b[16..])] {
        let text = format!("{a}\r\n{bad}\r\n{c}");
        assert_eq!(read_key_lines(text.as_bytes()), HashSet::from([a.to_owned(), c.to_owned()]));
    }
}

#[test]
fn malformed_pipeline_hints_cannot_hide_later_drawn_or_quad_keys() -> io::Result<()> {
    let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("larp-hints-{}-{nonce}", std::process::id()));
    let a = "0123456789abcdef0123456789abcdef";
    let b = "fedcba9876543210fedcba9876543210";
    let mut bytes = format!("{a}\r\n{a}\nshort\n{}\n", a.to_uppercase()).into_bytes();
    bytes.extend([0xff, b'\n']);
    bytes.extend(std::iter::repeat_n(b'1', 64 * 1024));
    bytes.extend_from_slice(format!("{a}\n{a}{b}\n{b}").as_bytes());
    std::fs::write(&path, &bytes)?;
    let keys = read_keys(&path);
    assert_eq!(std::fs::read(&path)?, bytes);
    std::fs::remove_file(path)?;
    assert!(keys.contains(b), "a valid final line after invalid UTF-8 was lost");
    assert_eq!(keys, HashSet::from([a.to_owned(), b.to_owned()]));
    Ok(())
}

#[test]
fn hint_scan_stops_on_a_read_error_without_accepting_the_incomplete_line() {
    struct Failed;
    impl Read for Failed {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read stopped"))
        }
    }

    let a = "0123456789abcdef0123456789abcdef";
    let b = "fedcba9876543210fedcba9876543210";
    // The error arrives after 32 bytes but before an actual delimiter or EOF.
    for suffix in [b, &"x".repeat(128)] {
        let input = format!("{a}\n{suffix}");
        let reader = BufReader::with_capacity(3, input.as_bytes().chain(Failed));
        assert_eq!(read_key_lines(reader), HashSet::from([a.to_owned()]));
    }
}

#[test]
fn text_keys_append_once_per_line_and_read_as_a_set() -> io::Result<()> {
    let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("larp-keys-{}-{nonce}", std::process::id()));
    let one = format!("{:032x}", 1);
    let two = format!("{:032x}", 2);
    append_keys(&path, &[one.clone(), two.clone()])?;
    append_keys(&path, std::slice::from_ref(&one))?;
    assert_eq!(std::fs::read_to_string(&path)?, format!("{one}\n{two}\n{one}\n"));
    assert_eq!(read_keys(&path), HashSet::from([one, two]));
    std::fs::remove_file(path)
}

#[test]
fn a_key_appended_after_a_torn_last_line_is_read_back() -> io::Result<()> {
    let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("larp-keys-torn-{}-{nonce}", std::process::id()));
    let whole = "0123456789abcdef0123456789abcdef";
    let last = "00112233445566778899aabbccddeeff";
    let next = "fedcba9876543210fedcba9876543210".to_owned();
    // Cut after the first newline, anywhere in the second key, or just before its newline.
    for end in 0..=last.len() {
        let prefix = format!("{whole}\n{}", &last[..end]);
        std::fs::write(&path, &prefix)?;
        append_keys(&path, std::slice::from_ref(&next))?;
        let after = read_keys(&path);
        let bytes = std::fs::read(&path)?;
        std::fs::remove_file(&path)?;
        assert!(after.contains(whole));
        assert!(after.contains(&next), "new key lost after {end} bytes of the last key");
        if end == last.len() {
            assert!(after.contains(last));
        }
        let separator = if end == 0 { "" } else { "\n" };
        assert_eq!(bytes, format!("{prefix}{separator}{next}\n").as_bytes());
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn an_unreadable_cache_is_not_treated_as_empty() -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("larp-locked-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&dir)?;
    assert_eq!(load_disk(&dir)?.shaders_whole, 0);
    let shader = dir.join(SHADERS_FILE);
    let pipeline = dir.join(FILE);
    let shaders_whole = append(&shader, 0, SHADERS_TAG, [b"first".as_slice()].into_iter())?;
    let body = Record::new(false).body();
    let whole = append(&pipeline, 0, TAG, [body.as_slice()].into_iter())?;
    for path in [&pipeline, &shader] {
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(path)?;
        assert!(load_disk(&dir).is_err());
        drop(lock);
        let disk = load_disk(&dir)?;
        assert_eq!((disk.whole, disk.shaders_whole), (whole, shaders_whole));
        assert_eq!((disk.keys.len(), disk.shaders.len()), (1, 1));
    }
    std::fs::remove_file(shader)?;
    std::fs::remove_file(pipeline)?;
    std::fs::remove_dir(dir)
}

#[test]
fn append_replaces_an_incomplete_tail_and_writes_the_tag_once() -> std::io::Result<()> {
    let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("larp-created-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let path = dir.join(SHADERS_FILE);
    let large = vec![3; 2 * 1024 * 1024];
    let whole = append(&path, 0, SHADERS_TAG, [large.as_slice()].into_iter())?;
    let mut expected = SHADERS_TAG.to_vec();
    expected.extend_from_slice(&(large.len() as u32).to_le_bytes());
    expected.extend_from_slice(&large);
    assert_eq!(whole, expected.len() as u64);
    std::fs::OpenOptions::new().append(true).open(&path)?.write_all(&[20, 0, 0, 0, 1, 2, 3, 4])?;
    let indexed = load_disk(&dir)?;
    assert_eq!(indexed.shaders_whole, whole);
    assert_eq!(indexed.shaders.len(), 1);
    let end = append(&path, indexed.shaders_whole, SHADERS_TAG, [b"ok".as_slice()].into_iter())?;
    expected.extend_from_slice(&[2, 0, 0, 0, b'o', b'k']);
    assert_eq!(end, expected.len() as u64);
    assert_eq!(std::fs::read(&path)?, expected);
    std::fs::remove_file(path)?;
    std::fs::remove_dir(dir)
}
