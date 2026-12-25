use super::*;
use std::fs;
use std::sync::Mutex;

fn containers(root: &Path) -> Vec<(String, PathBuf)> {
    summaries(root).into_iter().map(|v| (v.name, v.dir.parent().unwrap().to_owned())).collect()
}

#[test]
fn quota_uses_only_complete_versions_and_refreshes_between_operations() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let first = container_dir(root, "first");
    let second = container_dir(root, "second");
    commit(&first, 1, "first", "", &[("one", Source::Data(b"123")), ("two", Source::Data(b"45"))]).unwrap();
    commit(&second, 1, "second", "", &[("three", Source::Data(b"abc"))]).unwrap();
    fs::create_dir(first.join("v2")).unwrap();
    fs::write(first.join("v2/manifest"), manifest("first", "", &["torn"])).unwrap();
    assert_eq!(used_bytes(root), 8);
    let update = Update {
        dir: first.clone(), name: "first".into(), display: None,
        changes: vec![("one".into(), Some(b"6".to_vec()))],
    };
    let old = current(&first).unwrap().unwrap();
    let credit = old.replaced_bytes(&update.changes);
    assert_eq!(credit, 3);
    assert_eq!(no_room(3, credit, QUOTA, 3), None);
    assert_eq!(update.submit(), S_OK);
    assert_eq!(used_bytes(root), 6);
    let reported: Vec<_> = summaries(root).into_iter().map(|v| (v.name, v.count, v.bytes)).collect();
    assert_eq!(reported, [("first".to_owned(), 2, 3), ("second".to_owned(), 1, 3)]);
    assert_eq!(current(&first).unwrap().unwrap().blob_sizes, [1, 2]);
    fs::write(second.join("v1/0"), b"abcd").unwrap();
    assert_eq!(used_bytes(root), 7);
}

pub(super) struct Fixture(pub(super) PathBuf);

impl Fixture {
    pub(super) fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("larp-legacy-{}-{unique}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Capture the actual fields on this test thread without installing a global logger.
#[derive(Clone, Default)]
struct Warnings(std::sync::Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for Warnings {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool { true }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut line = event.metadata().level().to_string();
        event.record(&mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
            line.push_str(&format!(" {}={value:?}", field.name()));
        });
        self.0.lock().unwrap().push(line);
    }
}

#[test]
fn discovery_warns_only_when_no_committed_version_is_readable() {
    extern "system" fn count(_: *const BlobInfo, context: *mut c_void) -> bool {
        // SAFETY: enumerate passes a live, exclusive counter for this call.
        unsafe { *context.cast::<usize>() += 1 };
        true
    }
    let fixture = Fixture::new();
    let root = &fixture.0;
    let name = "private_slot";
    let dir = container_dir(root, name);
    let c = Container { dir: dir.clone(), name: name.into() };
    let enumerate = || {
        let mut calls = 0_usize;
        let null = std::ptr::null();
        let context = (&raw mut calls).cast();
        assert_eq!(enumerate_blobs(null, &c, null.cast(), context, Some(count)), S_OK);
        calls
    };
    let log = Warnings::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    assert_eq!(enumerate(), 0);
    fs::create_dir(&dir).unwrap();
    assert!(containers(root).is_empty());
    assert_eq!(enumerate(), 0);
    commit(&dir, 1, name, "private_display", &[]).unwrap();
    assert_eq!(enumerate(), 0);
    commit(&dir, 2, name, "", &[("private_blob", Source::Data(b"kept"))]).unwrap();
    fs::create_dir(dir.join("v3")).unwrap();
    assert_eq!(containers(root).len(), 1);
    assert_eq!(enumerate(), 1);
    assert!(log.0.lock().unwrap().is_empty());

    fs::remove_file(dir.join("v2/0")).unwrap();
    for _ in 0..3 {
        assert!(containers(root).is_empty());
        assert_eq!(enumerate(), 0);
    }
    assert!(dir.join("v2/manifest").exists());
    let lines = log.0.lock().unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for (line, op) in lines.iter().zip(["discover_container", "enumerate_blobs"]) {
        assert!(line.starts_with("WARN") && line.contains(op) && line.contains("category="));
        assert!(!line.contains("private") && !line.contains("larp-legacy-"));
        assert!(!line.contains("no complete committed") && !line.contains("hresult"));
    }
}

#[test]
fn provider_and_update_failures_keep_their_codes_and_hide_private_data() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let blocked = root.join("private.file");
    fs::write(&blocked, b"keep").unwrap();
    let log = Warnings::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    assert!(matches!(Provider::open(&blocked, Some("private_config")), Err(NO_ACCESS)));
    assert_eq!(fs::read(blocked).unwrap(), b"keep");
    assert_eq!(no_room(1, 1, QUOTA, 1), None);
    assert_eq!(no_room(1, 0, QUOTA, 0), Some(QUOTA_EXCEEDED));
    assert_eq!(no_room(1, 1, QUOTA, 0), Some(OUT_OF_LOCAL_STORAGE));

    let mut update = Arc::new(Update {
        name: "private_slot".into(), dir: container_dir(root, "private_slot"),
        display: None, changes: Vec::new(),
    });
    let mut bytes = vec![0; MAX_UPDATE + 1];
    let hr = write_blob(
        std::ptr::null(), &mut update, c"private_blob".as_ptr(), bytes.as_ptr(), bytes.len(),
    );
    assert_eq!(hr, UPDATE_TOO_BIG);
    let update = Arc::make_mut(&mut update);
    assert!(update.changes.is_empty());
    bytes.pop();
    update.changes.push(("private_blob".into(), Some(bytes)));
    update.changes.push(("extra".into(), Some(vec![0])));
    assert_eq!(update.submit(), UPDATE_TOO_BIG);
    assert!(!update.dir.exists());

    let lines = log.0.lock().unwrap();
    assert_eq!(lines.len(), 5, "{lines:?}");
    for (line, (label, hr)) in lines.iter().zip([
        ("create_provider", NO_ACCESS), ("quota_exceeded", QUOTA_EXCEEDED),
        ("insufficient_disk_space", OUT_OF_LOCAL_STORAGE), ("write_blob", UPDATE_TOO_BIG),
        ("submit_update", UPDATE_TOO_BIG),
    ]) {
        assert!(line.starts_with("WARN") && line.contains("operation=") && line.contains("category="));
        assert!(line.contains(label) && line.contains(&format!("hresult=0x{:08X}", hr as u32)));
        assert!(!line.contains("private") && !line.contains("larp-legacy-"));
    }
}

#[test]
fn migration_waits_for_every_blob_and_preserves_unrelated_files() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let old = root.join("SARC0001");
    let dir = container_dir(root, "SARC0001");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("save"), b"story").unwrap();
    fs::write(old.join("save.bak"), b"personal backup").unwrap();
    fs::write(old.join("my notes"), b"personal notes").unwrap();
    fs::create_dir(root.join("notes.gone")).unwrap();
    fs::write(old.join(".display"), b"Slot 1").unwrap();
    fs::create_dir(old.join("checkpoint")).unwrap();
    fs::write(old.join("checkpoint/inside"), b"more").unwrap();
    assert!(containers(root).is_empty());
    let update = Update { dir: dir.clone(), name: "SARC0001".into(), display: None,
        changes: vec![("note".into(), Some(b"new".to_vec()))] };
    assert_eq!(update.submit(), NO_ACCESS);
    assert!(!dir.exists());
    assert_eq!(fs::read(old.join("save")).unwrap(), b"story");
    assert_eq!(fs::read(old.join("checkpoint/inside")).unwrap(), b"more");

    fs::rename(old.join("checkpoint"), old.join("kept.folder")).unwrap();
    fs::write(old.join("checkpoint"), b"more").unwrap();
    for _ in 0..2 {
        assert_eq!(containers(root), [("SARC0001".to_string(), dir.clone())]);
    }
    let c = Container { name: "SARC0001".into(), dir };
    assert_eq!(read(&c, None).unwrap(), [
        ("checkpoint".to_string(), b"more".to_vec()),
        ("save".to_string(), b"story".to_vec()),
    ]);
    assert_eq!(current(&c.dir).unwrap().unwrap().display, "Slot 1");
    assert!(!old.join("save").exists());
    assert_eq!(delete(root, "SARC0001"), S_OK);
    assert!(containers(root).is_empty());
    assert_eq!(fs::read(old.join("save.bak")).unwrap(), b"personal backup");
    assert_eq!(fs::read(old.join("my notes")).unwrap(), b"personal notes");
    assert!(root.join("notes.gone").is_dir());
    assert_eq!(fs::read(old.join("kept.folder/inside")).unwrap(), b"more");
}

#[test]
fn coexistence_and_invalid_display_do_not_erase_legacy_data() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let old = root.join("slot");
    let dir = container_dir(root, "slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("save"), b"legacy").unwrap();
    fs::write(old.join(".display"), b"\xff\xfe").unwrap();
    assert!(containers(root).is_empty());
    assert!(!dir.exists());
    fs::write(old.join(".display"), "Slot").unwrap();
    commit(&dir, 1, "slot", "", &[("save", Source::Data(b"current"))]).unwrap();
    assert_eq!(containers(root), [("slot".to_owned(), dir.clone())]);
    assert_eq!(fs::read(old.join("save")).unwrap(), b"legacy");
    assert_eq!(fs::read(dir.join("v1/0")).unwrap(), b"current");
    assert_eq!(delete(root, "slot"), S_OK);
    for _ in 0..2 {
        assert!(containers(root).is_empty());
    }
    let backup = dir.with_extension("legacy");
    assert_eq!(fs::read(backup.join("save")).unwrap(), b"legacy");
    assert_eq!(fs::read(backup.join(".display")).unwrap(), b"Slot");
    assert!(!old.exists());
}

#[test]
fn deleting_a_slot_with_partial_cleanup_keeps_prior_backups_and_starts_fresh() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let dir = container_dir(root, "slot");
    let old = root.join("slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("checkpoint"), b"leftover").unwrap();
    fs::write(old.join("save.bak"), b"personal backup").unwrap();
    let backup = dir.with_extension("legacy");
    fs::create_dir(&backup).unwrap();
    fs::write(backup.join("save"), b"previous backup").unwrap();
    commit(&dir, 1, "slot", "", &[
        ("checkpoint", Source::Data(b"leftover")),
        ("save", Source::Data(b"complete")),
    ]).unwrap();
    assert_eq!(delete(root, "slot"), S_OK);
    assert!(containers(root).is_empty());
    assert_eq!(fs::read(backup.join("save")).unwrap(), b"previous backup");
    let retained = dir.with_extension("legacy.1");
    assert_eq!(fs::read(retained.join("checkpoint")).unwrap(), b"leftover");
    assert_eq!(fs::read(retained.join("save.bak")).unwrap(), b"personal backup");

    // A subsequent update also probes the old name without enumeration.
    let update = Update { dir: dir.clone(), name: "slot".into(), display: None,
        changes: vec![("save".into(), Some(b"new".to_vec()))] };
    assert_eq!(update.submit(), S_OK);
    assert_eq!(read(&Container { name: "slot".into(), dir }, None).unwrap(),
        [("save".to_string(), b"new".to_vec())]);
    assert_eq!(delete(root, "slot"), S_OK);
    assert!(containers(root).is_empty());
    assert_eq!(fs::read(retained.join("checkpoint")).unwrap(), b"leftover");
}

#[test]
fn deleting_an_unmigrated_slot_keeps_it_out_of_later_enumerations() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let old = root.join("slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("save"), b"recoverable").unwrap();
    fs::write(old.join(".display"), b"\xff\xfe").unwrap();
    assert!(containers(root).is_empty());
    let dir = container_dir(root, "slot");
    assert!(!dir.exists());
    assert_eq!(delete(root, "slot"), S_OK);
    let backup = dir.with_extension("legacy");
    assert_eq!(fs::read(backup.join("save")).unwrap(), b"recoverable");
    fs::write(backup.join(".display"), "Readable again").unwrap();
    assert!(containers(root).is_empty());
    assert_eq!(delete(root, "slot"), S_OK);
    assert!(!old.exists());
    let missing = root.join("missing");
    assert_eq!(delete(&missing, "slot"), S_OK);
    assert!(!missing.exists());
}

#[test]
fn new_slots_never_probe_overlong_or_case_folded_legacy_paths() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let old = root.join("Slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("save"), b"other case").unwrap();
    // Keep provider-wide quota accounting from migrating this slot.
    fs::write(old.join(".display"), b"\xff\xfe").unwrap();
    let long = format!("{}x", "a.".repeat(127));
    assert!(valid_container(&long) && file_name(&long).len() > 255);
    for name in ["slot", long.as_str()] {
        assert!(legacy_dir(root, name).unwrap().is_none());
        let dir = container_dir(root, name);
        let update = Update { dir: dir.clone(), name: name.into(), display: None,
            changes: vec![("new".into(), Some(b"fresh".to_vec()))] };
        assert_eq!(update.submit(), S_OK);
        assert_eq!(read(&Container { name: name.into(), dir }, None).unwrap(),
            [("new".to_string(), b"fresh".to_vec())]);
        assert_eq!(delete(root, name), S_OK);
        assert_eq!(fs::read(old.join("save")).unwrap(), b"other case");
    }
    assert_eq!(legacy_dir(root, "Slot").unwrap(), Some(old));
}

#[test]
fn a_conflicting_legacy_path_does_not_count_as_a_missing_save() {
    let fixture = Fixture::new();
    let old = fixture.0.join("slot");
    fs::write(&old, b"personal file").unwrap();
    let dir = container_dir(&fixture.0, "slot");
    let update = Update { dir: dir.clone(), name: "slot".into(), display: None,
        changes: vec![("save".into(), Some(b"new".to_vec()))] };
    assert_eq!(update.submit(), NO_ACCESS);
    assert!(!dir.exists());
    assert_eq!(delete(&fixture.0, "slot"), NO_ACCESS);
    assert_eq!(fs::read(old).unwrap(), b"personal file");
}

#[cfg(windows)]
#[test]
fn a_failed_quarantine_leaves_the_current_version_live() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new();
    let root = &fixture.0;
    let old = root.join("slot");
    let dir = container_dir(root, "slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("save"), b"old").unwrap();
    commit(&dir, 1, "slot", "", &[("save", Source::Data(b"active"))]).unwrap();
    // Open a directory without FILE_SHARE_DELETE to exercise a real rename failure.
    let lock = fs::OpenOptions::new().read(true).share_mode(3)
        .custom_flags(0x0200_0000).open(&old).unwrap();
    assert_eq!(delete(root, "slot"), NO_ACCESS);
    assert_eq!(fs::read(dir.join("v1/0")).unwrap(), b"active");
    assert_eq!(fs::read(old.join("save")).unwrap(), b"old");
    drop(lock);
    assert_eq!(delete(root, "slot"), S_OK);
    assert!(containers(root).is_empty());
}

#[cfg(windows)]
#[test]
fn a_locked_blob_is_retryable_without_shadowing_the_old_save() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new();
    let old = fixture.0.join("slot");
    fs::create_dir(&old).unwrap();
    let save = old.join("save");
    fs::write(&save, b"locked").unwrap();
    let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&save).unwrap();
    assert!(containers(&fixture.0).is_empty());
    assert!(!container_dir(&fixture.0, "slot").exists());
    drop(lock);
    assert_eq!(fs::read(&save).unwrap(), b"locked");
    let dir = container_dir(&fixture.0, "slot");
    let update = Update { dir: dir.clone(), name: "slot".into(), display: None,
        changes: vec![("note".into(), Some(b"new".to_vec()))] };
    assert_eq!(update.submit(), S_OK);
    assert_eq!(read(&Container { name: "slot".into(), dir }, None).unwrap(), [
        ("note".to_string(), b"new".to_vec()), ("save".to_string(), b"locked".to_vec())
    ]);
    assert!(!old.exists());
}

#[test]
fn copied_blob_survives_removal_of_its_source() {
    let fixture = Fixture::new();
    let source = fixture.0.join("source");
    let target = fixture.0.join("target");
    fs::write(&source, b"kept").unwrap();
    copy_flushed(&source, &target).unwrap();
    fs::remove_file(&source).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"kept");
    assert!(copy_flushed(&source, &target).is_err());
}
