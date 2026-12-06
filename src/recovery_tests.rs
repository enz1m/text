use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("text-app-recovery-{}-{}", std::process::id(), n));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_private(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).expect("write private recovery source");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .expect("set recovery source mode");
}

#[test]
fn partition_quarantines_malformed_and_duplicate_identities() {
    crate::test_fixture::with_locale(|| {
        let good = RecoveryRecord::new("a", "ok".to_owned());
        let duplicate = RecoveryRecord::new("a", "other".to_owned());
        let mut bad = RecoveryRecord::new("b", "ok".to_owned());
        bad.content_bytes = 1234;
        let snapshot = RecoverySnapshot::from_records(vec![good, duplicate, bad]);
        let (kept, dropped) = snapshot.partition_well_formed();
        assert_eq!(kept.len(), 1);
        assert_eq!(dropped, 2);
    });
}

#[test]
fn a_future_version_is_left_untouched_and_disables_writing() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let raw = format!("{{\"version\":{},\"records\":[]}}", SCHEMA_VERSION + 5);
        write_private(&path, raw.as_bytes());
        let (records, store, origin) = RecoveryStore::open(path.clone());
        assert!(records.is_empty());
        assert!(!store.is_enabled());
        assert_eq!(origin, Origin::ReadOnlyFutureVersion);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        assert_eq!(
            store.publish(1, RecoverySnapshot::default()),
            PublishOutcome::Skipped
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
    });
}

#[cfg(unix)]
#[test]
fn a_symlink_has_no_admitted_identity_and_is_left_untouched() {
    crate::test_fixture::with_locale(|| {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new();
        let victim = dir.path("victim.secret");
        std::fs::write(&victim, "TOP SECRET").expect("victim");
        let link = dir.path("recovery.json");
        symlink(&victim, &link).expect("symlink");

        let (records, store, origin) = RecoveryStore::open(link.clone());
        assert!(records.is_empty());
        assert!(!store.is_enabled());
        assert_eq!(origin, Origin::QuarantineRefused);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "TOP SECRET");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    });
}

fn content_snapshot(id: &str, text: &str) -> RecoverySnapshot {
    RecoverySnapshot::from_records(vec![RecoveryRecord::new(id, text.to_owned())])
}

#[test]
fn a_delayed_old_writer_cannot_overtake_a_concurrent_tombstone() {
    crate::test_fixture::with_locale(|| {
        use std::thread;
        use std::time::Duration;

        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let (_records, store, _origin) = RecoveryStore::open(path.clone());

        let delayed = store.clone();
        let old_writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            delayed.publish(6, content_snapshot("d", "unsaved work"))
        });

        let tombstone = store.publish(7, RecoverySnapshot::default());
        let stale = old_writer.join().expect("old writer thread");

        assert_eq!(tombstone, PublishOutcome::Written);
        assert_eq!(stale, PublishOutcome::Superseded);

        let (records, _store2, _origin2) = RecoveryStore::open(path);
        assert!(records.is_empty());
    });
}

fn make_lease(id: &str, version: u64, text: String) -> LeaseSnapshot {
    LeaseSnapshot {
        id: id.to_owned(),
        version,
        path: None,
        fingerprint: None,
        caret: CaretMeta::default(),
        line_ending: "LF",
        language_override: None,
        snapshot: enzui_core::chunked_text::TextStore::from_string(text)
            .current()
            .clone(),
        edit_seq: 0,
        is_active: false,
    }
}

#[test]
fn large_buffer_above_inline_limit_streams_to_sidecar_and_recovers_intact() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let (_records, store, _origin) = RecoveryStore::open(path.clone());

        let big_len = INLINE_RECOVERY_CONTENT_BYTES + 1024 * 1024;
        let big_text = "a".repeat(big_len);
        let lease = make_lease("tab-big", 1, big_text.clone());
        assert_eq!(
            store.publish_leases(1, vec![lease.clone()]),
            PublishOutcome::Written,
            "large editable buffer must publish via sidecar"
        );

        let journal_meta = std::fs::metadata(&path).expect("recovery.json metadata");
        assert!(
            journal_meta.len() < 4096,
            "recovery.json must hold only metadata for sidecar records, got {} bytes",
            journal_meta.len()
        );
        let blob_path = dir.path(&sidecar_filename("tab-big", 1));
        let blob_meta_1 = std::fs::symlink_metadata(&blob_path).expect("sidecar file exists");
        assert_eq!(
            blob_meta_1.len() as usize,
            big_len,
            "sidecar length must match buffer bytes"
        );
        assert_eq!(
            blob_meta_1.permissions().mode() & 0o077,
            0,
            "sidecar must be owner-only"
        );

        let small = make_lease("tab-small", 1, "hello".to_owned());
        assert_eq!(
            store.publish_leases(2, vec![lease, small]),
            PublishOutcome::Written,
            "mixed publication must succeed"
        );
        let blob_meta_2 = std::fs::symlink_metadata(&blob_path).expect("sidecar still exists");
        assert_eq!(
            blob_meta_1.ino(),
            blob_meta_2.ino(),
            "unchanged large buffer sidecar must not be rewritten"
        );

        let (records, reopened, origin) = RecoveryStore::open(path);
        assert_eq!(
            origin,
            Origin::Loaded { dropped: 0 },
            "no records may be dropped"
        );
        assert_eq!(
            records.len(),
            2,
            "both small and large buffers must recover"
        );
        let recovered_big = records
            .iter()
            .find(|r| r.document_id == "tab-big")
            .expect("large record recovered");
        assert_eq!(
            recovered_big.content.len(),
            big_len,
            "recovered byte length must match"
        );
        assert_eq!(
            recovered_big.content, big_text,
            "recovered bytes must match"
        );

        assert_eq!(
            reopened.publish(3, RecoverySnapshot::default()),
            PublishOutcome::Written,
            "tombstone must publish"
        );
        assert!(
            !blob_path.exists(),
            "obsolete sidecar must be removed after tombstone commits"
        );
    });
}

#[cfg(unix)]
#[test]
fn symlinked_sidecar_is_rejected_without_following() {
    crate::test_fixture::with_locale(|| {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let (_records, store, _origin) = RecoveryStore::open(path.clone());

        let big_len = INLINE_RECOVERY_CONTENT_BYTES + 64;
        let lease = make_lease("tab-link", 1, "b".repeat(big_len));
        assert_eq!(
            store.publish_leases(1, vec![lease]),
            PublishOutcome::Written
        );
        let blob_path = dir.path(&sidecar_filename("tab-link", 1));
        let victim = dir.path("secret.txt");
        std::fs::write(&victim, "b".repeat(big_len)).expect("write victim");
        std::fs::remove_file(&blob_path).expect("remove real sidecar");
        symlink(&victim, &blob_path).expect("plant symlink");

        let (records, _store2, origin) = RecoveryStore::open(path);
        assert!(records.is_empty(), "symlinked sidecar must be refused");
        assert_eq!(origin, Origin::Loaded { dropped: 1 });
        assert!(std::fs::symlink_metadata(&blob_path).unwrap().is_symlink());
    });
}

#[test]
fn buffer_above_recovery_cap_is_omitted_instead_of_writing_malformed_record() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let (_records, store, _origin) = RecoveryStore::open(path.clone());

        let over_cap = make_lease("tab-huge", 1, "z".repeat(MAX_RECOVERY_CONTENT_BYTES + 1));
        let small = make_lease("tab-ok", 1, "kept".to_owned());
        assert_eq!(
            store.publish_leases(1, vec![over_cap, small]),
            PublishOutcome::Written
        );

        let (records, _store2, origin) = RecoveryStore::open(path);
        assert_eq!(
            origin,
            Origin::Loaded { dropped: 0 },
            "over-cap buffers must never produce malformed records"
        );
        assert_eq!(records.len(), 1, "recoverable tab must still survive");
        assert_eq!(records[0].document_id, "tab-ok", "document id must match");
        assert_eq!(records[0].content, "kept", "recovered content must match");
    });
}

#[test]
fn crash_after_changed_sidecar_length_preserves_prior_recovery() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let (_records, store, _origin) = RecoveryStore::open(path.clone());

        let v1_len = INLINE_RECOVERY_CONTENT_BYTES + 1024;
        let v1_text = "a".repeat(v1_len);
        assert_eq!(
            store.publish_leases(1, vec![make_lease("tab-crash", 1, v1_text.clone())]),
            PublishOutcome::Written,
            "initial large buffer must publish"
        );
        let blob_v1 = dir.path(&sidecar_filename("tab-crash", 1));
        assert!(blob_v1.exists(), "generation-1 sidecar must exist");

        let v2_text = "b".repeat(v1_len + 4096);
        assert_eq!(
            store.stage_leases_without_journal_publish(
                2,
                vec![make_lease("tab-crash", 2, v2_text)],
            ),
            PublishOutcome::Failed,
            "simulated crash before journal commit must report failure"
        );
        let blob_v2 = dir.path(&sidecar_filename("tab-crash", 2));
        assert!(
            blob_v2.exists(),
            "generation-2 sidecar was staged before the simulated crash"
        );
        assert!(
            blob_v1.exists(),
            "generation-1 sidecar must remain untouched before journal commit"
        );

        let (records, _reopened, origin) = RecoveryStore::open(path);
        assert_eq!(
            origin,
            Origin::Loaded { dropped: 0 },
            "prior committed recovery must hydrate without drops"
        );
        assert_eq!(records.len(), 1, "prior large record must survive");
        assert_eq!(
            records[0].content, v1_text,
            "prior generation content must remain intact"
        );
        assert!(
            !blob_v2.exists(),
            "unreferenced orphan sidecar must be garbage-collected on open"
        );
        assert!(
            blob_v1.exists(),
            "referenced generation-1 sidecar must stay on disk"
        );
    });
}

#[test]
fn later_sidecar_failure_preserves_earlier_recovery_and_other_tabs() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let (_records, store, _origin) = RecoveryStore::open(path.clone());

        let base_len = INLINE_RECOVERY_CONTENT_BYTES + 2048;
        let first_v1 = "a".repeat(base_len);
        let second_v1 = "b".repeat(base_len);
        assert_eq!(
            store.publish_leases(
                1,
                vec![
                    make_lease("tab-first", 1, first_v1),
                    make_lease("tab-second", 1, second_v1.clone()),
                ],
            ),
            PublishOutcome::Written,
            "initial two-tab batch must publish"
        );
        let first_blob_v1 = dir.path(&sidecar_filename("tab-first", 1));
        let second_blob_v1 = dir.path(&sidecar_filename("tab-second", 1));
        assert!(first_blob_v1.exists(), "first tab gen-1 sidecar must exist");
        assert!(
            second_blob_v1.exists(),
            "second tab gen-1 sidecar must exist"
        );

        // Obstruction at the second tab's generation-2 target forces a per-record failure.
        let obstacle = dir.path(&sidecar_filename("tab-second", 2));
        std::fs::create_dir(&obstacle).expect("create obstacle dir");

        let first_v2 = "c".repeat(base_len + 4096);
        let second_v2 = "d".repeat(base_len + 8192);
        assert_eq!(
            store.publish_leases(
                2,
                vec![
                    make_lease("tab-first", 2, first_v2.clone()),
                    make_lease("tab-second", 2, second_v2),
                ],
            ),
            PublishOutcome::Failed,
            "batch with a failing sidecar must report failure"
        );

        let (records, _reopened, origin) = RecoveryStore::open(path);
        assert_eq!(
            origin,
            Origin::Loaded { dropped: 0 },
            "neither tab's valid recovery may be dropped"
        );
        assert_eq!(records.len(), 2, "both tabs must remain recoverable");
        let recovered_first = records
            .iter()
            .find(|r| r.document_id == "tab-first")
            .expect("first tab recovered");
        let recovered_second = records
            .iter()
            .find(|r| r.document_id == "tab-second")
            .expect("second tab recovered");
        assert_eq!(
            recovered_first.content, first_v2,
            "healthy tab must retain its newer published revision"
        );
        assert_eq!(
            recovered_second.content, second_v1,
            "failing tab must retain its previously committed revision"
        );
        assert!(
            !first_blob_v1.exists(),
            "superseded sidecar for updated tab must be removed"
        );
        assert!(
            second_blob_v1.exists(),
            "retained sidecar for failing tab must remain on disk"
        );
    });
}

#[test]
fn stale_open_sweep_preserves_currently_referenced_sidecar() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let big = INLINE_RECOVERY_CONTENT_BYTES + 4096;
        let v1_text = "a".repeat(big);
        let v2_text = "b".repeat(big + 1);

        let (_, first, _) = RecoveryStore::open(path.clone());
        assert_eq!(
            first.publish_leases(1, vec![make_lease("tab-live", 1, v1_text.clone())]),
            PublishOutcome::Written,
            "generation 1 must publish"
        );

        let (_, second, _) = RecoveryStore::open(path.clone());
        let second = std::sync::Mutex::new(Some(second));
        let v2_for_hook = v2_text.clone();
        // Publish generation 2 after the stale reader hydrates generation 1 and before its sweep.
        BEFORE_OPEN_SWEEP_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                let outcome = second
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                    .expect("second writer")
                    .publish_leases(2, vec![make_lease("tab-live", 2, v2_for_hook)]);
                assert_eq!(outcome, PublishOutcome::Written);
            }));
        });

        let (old_records, _, _) = RecoveryStore::open(path.clone());
        assert_eq!(old_records.len(), 1);
        assert_eq!(old_records[0].content, v1_text);

        let live_blob = dir.path(&sidecar_filename("tab-live", 2));
        assert!(
            live_blob.exists(),
            "stale open sweep must not delete the sidecar referenced by the current journal"
        );

        let (records, _, origin) = RecoveryStore::open(path);
        assert_eq!(origin, Origin::Loaded { dropped: 0 });
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].content, v2_text);
    });
}

#[test]
fn missing_journal_open_and_active_writer_preserve_sidecars() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let big = INLINE_RECOVERY_CONTENT_BYTES + 4096;
        let v1_text = "c".repeat(big);

        let (_, writer, _) = RecoveryStore::open(path.clone());
        let writer = std::sync::Mutex::new(Some(writer));
        let v1_for_hook = v1_text.clone();
        BEFORE_OPEN_SWEEP_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                let outcome = writer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                    .expect("concurrent writer")
                    .publish_leases(1, vec![make_lease("tab-fresh", 1, v1_for_hook)]);
                assert_eq!(outcome, PublishOutcome::Written);
            }));
        });

        let (missing_records, _, missing_origin) = RecoveryStore::open(path.clone());
        assert!(missing_records.is_empty());
        assert_eq!(missing_origin, Origin::Missing);

        let live_blob = dir.path(&sidecar_filename("tab-fresh", 1));
        assert!(
            live_blob.exists(),
            "missing-journal open sweep must see the newly published journal on disk"
        );

        let (records, _, origin) = RecoveryStore::open(path.clone());
        assert_eq!(origin, Origin::Loaded { dropped: 0 });
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].content, v1_text);

        // Holding the directory write lock models a writer staging a blob before journal commit.
        let active_lock = RecoveryDirLock::lock_exclusive(&dir.0).expect("acquire write lock");
        let staged_blob = dir.path(&sidecar_filename("tab-fresh", 2));
        write_private(&staged_blob, b"staged");
        sweep_orphan_sidecars_on_disk(&dir.0, &path, MAX_RECOVERY_FILE_BYTES);
        assert!(
            staged_blob.exists(),
            "sweep must skip while a writer holds the recovery directory lock"
        );
        drop(active_lock);

        sweep_orphan_sidecars_on_disk(&dir.0, &path, MAX_RECOVERY_FILE_BYTES);
        assert!(
            !staged_blob.exists(),
            "unreferenced staged blob is collected once no writer holds the lock"
        );
        assert!(live_blob.exists(), "referenced blob stays intact");
    });
}

#[test]
fn stale_store_publication_is_refused_without_touching_newer_sidecar() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let big = INLINE_RECOVERY_CONTENT_BYTES + 4096;

        let (_, first, _) = RecoveryStore::open(path.clone());
        assert_eq!(
            first.publish_leases(1, vec![make_lease("tab-live", 1, "a".repeat(big))]),
            PublishOutcome::Written
        );
        let gen1 = dir.path(&sidecar_filename("tab-live", 1));
        assert!(gen1.exists());

        let (_, second, _) = RecoveryStore::open(path.clone());
        let v2_text = "b".repeat(big + 1);
        assert_eq!(
            second.publish_leases(2, vec![make_lease("tab-live", 2, v2_text.clone())]),
            PublishOutcome::Written
        );
        let gen2 = dir.path(&sidecar_filename("tab-live", 2));
        assert!(gen2.exists());
        assert!(!gen1.exists());

        assert_eq!(
            first.publish_leases(2, vec![make_lease("tab-other", 1, "small".to_owned())]),
            PublishOutcome::Failed
        );
        let (records, _, origin) = RecoveryStore::open(path);
        assert!(gen2.exists());
        assert_eq!(origin, Origin::Loaded { dropped: 0 });
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].content, v2_text);
    });
}

#[cfg(unix)]
#[test]
fn orphan_gc_only_removes_unreferenced_regular_matching_blobs() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let big = INLINE_RECOVERY_CONTENT_BYTES + 1024;

        let (_, store, _) = RecoveryStore::open(path.clone());
        assert_eq!(
            store.publish_leases(1, vec![make_lease("tab-safe", 1, "a".repeat(big))]),
            PublishOutcome::Written
        );
        let keep = dir.path(&sidecar_filename("tab-safe", 1));
        let outside = dir.path("outside");
        std::fs::create_dir(&outside).unwrap();
        let victim = outside.join("victim");
        std::fs::write(&victim, "keep").unwrap();

        let orphan = dir.path("recovery-blob-deadbeef-0000000000000009.utf8");
        std::fs::write(&orphan, "orphan").unwrap();
        let non_matching_legacy = dir.path("recovery-blob-deadbeef.utf8");
        std::fs::write(&non_matching_legacy, "keep-legacy").unwrap();
        let non_matching_odd = dir.path("recovery-blob-abc-0000000000000009.utf8");
        std::fs::write(&non_matching_odd, "keep-odd").unwrap();
        let unrelated = dir.path("notes.txt");
        std::fs::write(&unrelated, "keep-notes").unwrap();
        let link = dir.path("recovery-blob-cafe-0000000000000009.utf8");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let namesake_dir = dir.path("recovery-blob-f00d-0000000000000009.utf8");
        std::fs::create_dir(&namesake_dir).unwrap();

        let _ = RecoveryStore::open(path);
        assert!(keep.exists());
        assert!(!orphan.exists());
        assert!(non_matching_legacy.exists());
        assert!(non_matching_odd.exists());
        assert!(unrelated.exists());
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        assert!(namesake_dir.is_dir());

        // Future-version journals must not trigger sidecar deletion.
        let future_dir = TempDir::new();
        let future_path = future_dir.path("recovery.json");
        let future_raw = format!("{{\"version\":{},\"records\":[]}}", SCHEMA_VERSION + 5);
        write_private(&future_path, future_raw.as_bytes());
        let future_blob = future_dir.path("recovery-blob-deadbeef-0000000000000001.utf8");
        write_private(&future_blob, b"future");
        let (_, future_store, future_origin) = RecoveryStore::open(future_path);
        assert!(!future_store.is_enabled());
        assert_eq!(future_origin, Origin::ReadOnlyFutureVersion);
        assert!(future_blob.exists());
    });
}

#[test]
fn same_millisecond_record_cap_preserves_newest_and_active_records_and_reports_eviction() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let big = INLINE_RECOVERY_CONTENT_BYTES + 1024;
        let old_text = "a".repeat(big);
        let new_text = "b".repeat(big + 1);

        let (_, store, _) = RecoveryStore::open(path.clone());
        assert_eq!(
            store.publish_leases(1, vec![make_lease("tab-old", 1, old_text.clone())]),
            PublishOutcome::Written
        );

        let mut batch = Vec::new();
        for i in 0..MAX_RECOVERY_RECORDS {
            batch.push(make_lease(&format!("tab-{i}"), 1, "small".to_owned()));
        }
        batch.push(make_lease("tab-new", 1, new_text.clone()));
        assert_eq!(
            store.publish_leases(2, batch),
            PublishOutcome::WrittenTruncated { evicted: 1 },
            "over-cap publication must report the number of evicted live records"
        );

        let (records, _, origin) = RecoveryStore::open(path.clone());
        assert_eq!(origin, Origin::Loaded { dropped: 0 });
        assert_eq!(records.len(), MAX_RECOVERY_RECORDS);
        let recovered_new = records
            .iter()
            .find(|r| r.document_id == "tab-new")
            .expect("newest edited large buffer must survive same-millisecond cap");
        assert_eq!(recovered_new.content, new_text);

        // An active older tab and the newest edit both survive when over the cap.
        let mut active_old = make_lease("tab-old", 1, old_text.clone());
        active_old.is_active = true;
        let mut active_batch = vec![active_old];
        for i in 0..MAX_RECOVERY_RECORDS {
            active_batch.push(make_lease(&format!("tab-b-{i}"), 1, "small".to_owned()));
        }
        active_batch.push(make_lease("tab-newest", 1, new_text.clone()));
        assert_eq!(
            store.publish_leases(3, active_batch),
            PublishOutcome::WrittenTruncated { evicted: 2 }
        );

        let (records2, _, origin2) = RecoveryStore::open(path);
        assert_eq!(origin2, Origin::Loaded { dropped: 0 });
        assert_eq!(records2.len(), MAX_RECOVERY_RECORDS);
        assert_eq!(
            records2
                .iter()
                .find(|r| r.document_id == "tab-old")
                .expect("active tab must survive cap eviction")
                .content,
            old_text
        );
        assert_eq!(
            records2
                .iter()
                .find(|r| r.document_id == "tab-newest")
                .expect("newest tab must survive cap eviction")
                .content,
            new_text
        );

        let shared_ts = now_ms();
        let mut raw_records: Vec<RecoveryRecord> = (0..=MAX_RECOVERY_RECORDS)
            .map(|i| {
                let mut rec = RecoveryRecord::new(format!("rec-{i}"), "body".to_owned());
                rec.updated_at_ms = shared_ts;
                rec
            })
            .collect();
        raw_records.reverse();
        let (snap, evicted) = RecoverySnapshot::from_records_with_evicted(raw_records);
        assert_eq!(evicted, 1);
        assert_eq!(snap.records.len(), MAX_RECOVERY_RECORDS);
        assert!(
            snap.records
                .iter()
                .any(|r| r.document_id == format!("rec-{MAX_RECOVERY_RECORDS}")),
            "highest edit sequence survives equal-timestamp truncation regardless of input order"
        );
        assert!(
            !snap.records.iter().any(|r| r.document_id == "rec-0"),
            "oldest edit sequence is the record evicted"
        );
    });
}

#[test]
fn startup_creates_missing_lock_and_holds_it_while_hydrating() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let big = INLINE_RECOVERY_CONTENT_BYTES + 4096;
        let (_, store, _) = RecoveryStore::open(path.clone());
        assert_eq!(
            store.publish_leases(1, vec![make_lease("tab-live", 1, "a".repeat(big))]),
            PublishOutcome::Written
        );
        std::fs::remove_file(dir.path(LOCK_FILENAME)).expect("remove lock file");

        let held = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held_in_hook = std::sync::Arc::clone(&held);
        let lock_dir = dir.0.clone();
        BEFORE_OPEN_SWEEP_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                held_in_hook.store(
                    dir_lock_path_exists(&lock_dir),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }));
        });
        let (records, _, origin) = RecoveryStore::open(path);
        assert_eq!(origin, Origin::Loaded { dropped: 0 });
        assert_eq!(records.len(), 1);
        assert!(
            held.load(std::sync::atomic::Ordering::Relaxed),
            "startup must create the lock file instead of hydrating unlocked"
        );
    });
}

fn dir_lock_path_exists(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(LOCK_FILENAME)).is_ok_and(|m| m.file_type().is_file())
}

#[test]
fn startup_does_not_wait_indefinitely_on_a_held_writer_lock() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let (_, store, _) = RecoveryStore::open(path.clone());
        assert_eq!(
            store.publish_leases(1, vec![make_lease("tab-live", 1, "short".to_owned())]),
            PublishOutcome::Written
        );
        let writer = RecoveryDirLock::lock_exclusive(&dir.0).expect("writer lock");
        let started = std::time::Instant::now();
        let (records, _, _) = RecoveryStore::open(path);
        let waited = started.elapsed();
        drop(writer);
        assert_eq!(records.len(), 1);
        assert!(
            waited >= SHARED_LOCK_WAIT,
            "startup waits the full bound for a held writer"
        );
        assert!(
            waited < SHARED_LOCK_WAIT * 3,
            "startup gives up on a writer that never releases"
        );
    });
}

#[test]
fn unlocked_startup_rereads_journal_when_a_writer_retires_its_sidecar() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.path("recovery.json");
        let big = INLINE_RECOVERY_CONTENT_BYTES + 4096;
        let v2_text = "b".repeat(big + 1);
        let (_, first, _) = RecoveryStore::open(path.clone());
        assert_eq!(
            first.publish_leases(1, vec![make_lease("tab-live", 1, "a".repeat(big))]),
            PublishOutcome::Written
        );
        let (_, second, _) = RecoveryStore::open(path.clone());

        // A writer holds the lock past the startup bound, then publishes generation 2
        // and retires generation 1's sidecar before the unlocked reader hydrates it.
        let writer = RecoveryDirLock::lock_exclusive(&dir.0).expect("writer lock");
        let v2_for_hook = v2_text.clone();
        BEFORE_HYDRATE_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                drop(writer);
                assert_eq!(
                    second.publish_leases(2, vec![make_lease("tab-live", 2, v2_for_hook)]),
                    PublishOutcome::Written
                );
            }));
        });

        let (records, _, origin) = RecoveryStore::open(path);
        assert_eq!(origin, Origin::Loaded { dropped: 0 });
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].content, v2_text);
    });
}
