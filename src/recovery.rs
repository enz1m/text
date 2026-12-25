//! Crash recovery for unsaved editable buffers.
//!
//! Reads and conditional writes retain inode-bound authority; stale generations
//! and external replacements cannot overwrite the journal. Malformed or oversized
//! records are quarantined within the limits declared below. Future schemas remain
//! untouched. Disk fingerprint conflicts require an explicit user choice before
//! writing the original path.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use enzui_core::file_watch::FileIdentity;
use enzui_core::quarantine::{
    CustodyIdentity, ExpectedSourceIdentity, QuarantineOutcome, quarantine_sibling_expected,
};
use enzui_core::state_authority::{CustodySnapshot, PublishCustody, StateAuthority};

// On-disk schema version.
pub(crate) const SCHEMA_VERSION: u32 = 1;

// Largest buffer stored inline in `recovery.json`; larger editable buffers
// stream into per-document sibling sidecar files.
pub(crate) const INLINE_RECOVERY_CONTENT_BYTES: usize = 8 * 1024 * 1024;

// Largest single editable buffer protected by crash recovery (matches the
// ordinary editable ceiling).
pub(crate) const MAX_RECOVERY_CONTENT_BYTES: usize =
    crate::large_doc::LARGE_DOCUMENT_THRESHOLD_BYTES as usize;

// Largest number of records retained (active and newest edits kept).
pub(crate) const MAX_RECOVERY_RECORDS: usize = 64;

// Largest complete recovery journal admitted or published.
pub(crate) const MAX_RECOVERY_FILE_BYTES: usize = 64 * 1024 * 1024;

const MAX_DOCUMENT_ID_BYTES: usize = 128;
const MAX_RECOVERY_PATH_BYTES: usize = 4096;
const MAX_METADATA_STRING_BYTES: usize = 128;
const SIDECAR_PREFIX: &str = "recovery-blob-";
const SIDECAR_SUFFIX: &str = ".utf8";
const LOCK_FILENAME: &str = "recovery.lock";
const SHARED_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const UNLOCKED_HYDRATE_ATTEMPTS: usize = 4;
const SHARED_LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(10);
const MAX_SIDECAR_NAME_BYTES: usize = 200;
const SIDECAR_WRITE_BUFFER_BYTES: usize = 256 * 1024;

static LAST_UPDATED_MS: AtomicU64 = AtomicU64::new(0);
static NEXT_EDIT_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_edit_seq() -> u64 {
    NEXT_EDIT_SEQ.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn observe_edit_seq(seq: u64) {
    let next = seq.saturating_add(1);
    NEXT_EDIT_SEQ.fetch_max(next, Ordering::Relaxed);
}

fn default_schema() -> u32 {
    SCHEMA_VERSION
}
fn utf8() -> String {
    "UTF-8".to_owned()
}
fn lf() -> String {
    "LF".to_owned()
}
fn now_ms() -> u64 {
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        });
    let prev = LAST_UPDATED_MS.fetch_max(wall, Ordering::Relaxed);
    wall.max(prev)
}

// The last-known disk identity of a path-backed buffer — the serializable twin
// of [`FileIdentity`] (`(dev, ino) + mtime + len`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DiskFingerprint {
    #[serde(default)]
    pub dev: u64,
    #[serde(default)]
    pub ino: u64,
    #[serde(default)]
    pub mtime_secs: i64,
    #[serde(default)]
    pub mtime_nsec: u32,
    #[serde(default)]
    pub len: u64,
}

impl DiskFingerprint {
    #[must_use]
    pub(crate) fn from_identity(id: FileIdentity) -> Self {
        Self {
            dev: id.inode.0,
            ino: id.inode.1,
            mtime_secs: id.mtime_secs,
            mtime_nsec: id.mtime_nsec,
            len: id.len,
        }
    }

    #[must_use]
    pub(crate) fn same_disk_state(&self, other: &DiskFingerprint) -> bool {
        self == other
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CaretMeta {
    #[serde(default)]
    pub cursor_line: usize,
    #[serde(default)]
    pub cursor_column: usize,
    #[serde(default)]
    pub selection_line: Option<usize>,
    #[serde(default)]
    pub selection_column: Option<usize>,
    #[serde(default)]
    pub scroll_offset: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RecoveryRecord {
    #[serde(default = "default_schema")]
    pub schema: u32,
    // Stable identity of the document across launches (the tab id).
    #[serde(default)]
    pub document_id: String,
    #[serde(default)]
    pub original_path: Option<PathBuf>,
    // Last-known disk identity; `Some` means the file existed at snapshot time.
    #[serde(default)]
    pub fingerprint: Option<DiskFingerprint>,
    // Whether the buffer had never been saved to any path.
    #[serde(default)]
    pub was_untitled: bool,
    // Set when the buffer exceeded [`MAX_RECOVERY_CONTENT_BYTES`]; `content`
    // is then empty and the record is quarantined at load.
    #[serde(default)]
    pub oversized: bool,
    // Encoding of the stored contents, always UTF-8.
    #[serde(default = "utf8")]
    pub encoding: String,
    // Encoding the document is saved in. A separate field, since versions
    // without it accept only UTF-8 in `encoding`.
    #[serde(default = "utf8")]
    pub save_encoding: String,
    #[serde(default = "lf")]
    pub line_ending: String,
    #[serde(default)]
    pub language_override: Option<String>,
    #[serde(default)]
    pub caret: CaretMeta,
    // Authoritative byte length of the buffer at snapshot time. A mismatch
    // with the stored bytes is tamper/truncation and quarantines the record.
    #[serde(default)]
    pub content_bytes: u64,
    // Basename of a sibling UTF-8 sidecar file when the buffer exceeds
    // [`INLINE_RECOVERY_CONTENT_BYTES`]; hydrated into `content` on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_file: Option<String>,
    // The bounded UTF-8 buffer contents (empty on disk when stored in `content_file`).
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub updated_at_ms: u64,
    // Monotonic tiebreaker so edits within the same millisecond have a strict total order.
    #[serde(default)]
    pub edit_seq: u64,
}

impl RecoveryRecord {
    // Worker constructor: `content` is the materialised bounded text (empty
    // when oversized) and `content_bytes` the length captured before
    // materialisation, so an oversized buffer is never cloned.
    #[must_use]
    pub(crate) fn from_content(
        document_id: impl Into<String>,
        content: String,
        content_bytes: u64,
    ) -> Self {
        let oversized =
            usize::try_from(content_bytes).map_or(true, |bytes| bytes > MAX_RECOVERY_CONTENT_BYTES);
        Self {
            schema: SCHEMA_VERSION,
            document_id: document_id.into(),
            original_path: None,
            fingerprint: None,
            was_untitled: true,
            oversized,
            encoding: utf8(),
            save_encoding: utf8(),
            line_ending: lf(),
            language_override: None,
            caret: CaretMeta::default(),
            content_bytes,
            content_file: None,
            content: if oversized { String::new() } else { content },
            updated_at_ms: now_ms(),
            edit_seq: next_edit_seq(),
        }
    }

    #[must_use]
    pub(crate) fn from_sidecar(
        document_id: impl Into<String>,
        content_file: String,
        content_bytes: u64,
    ) -> Self {
        Self {
            schema: SCHEMA_VERSION,
            document_id: document_id.into(),
            original_path: None,
            fingerprint: None,
            was_untitled: true,
            oversized: false,
            encoding: utf8(),
            save_encoding: utf8(),
            line_ending: lf(),
            language_override: None,
            caret: CaretMeta::default(),
            content_bytes,
            content_file: Some(content_file),
            content: String::new(),
            updated_at_ms: now_ms(),
            edit_seq: next_edit_seq(),
        }
    }

    #[must_use]
    pub(crate) fn with_recency(mut self, updated_at_ms: u64, edit_seq: u64) -> Self {
        self.updated_at_ms = updated_at_ms;
        self.edit_seq = edit_seq;
        self
    }

    #[must_use]
    pub(crate) fn with_path(
        mut self,
        path: Option<PathBuf>,
        fingerprint: Option<DiskFingerprint>,
    ) -> Self {
        self.was_untitled = path.is_none();
        self.original_path = path;
        self.fingerprint = fingerprint;
        self
    }

    #[must_use]
    pub(crate) fn with_caret(mut self, caret: CaretMeta) -> Self {
        self.caret = caret;
        self
    }

    #[must_use]
    pub(crate) fn with_metadata(
        mut self,
        save_encoding: impl Into<String>,
        line_ending: impl Into<String>,
        language_override: Option<String>,
    ) -> Self {
        self.save_encoding = save_encoding.into();
        self.line_ending = line_ending.into();
        self.language_override = language_override;
        self
    }

    fn has_valid_metadata(&self) -> bool {
        self.schema == SCHEMA_VERSION
            && !self.oversized
            && !self.document_id.is_empty()
            && self.document_id.len() <= MAX_DOCUMENT_ID_BYTES
            && self.original_path.as_ref().is_none_or(|path| {
                !path.as_os_str().is_empty()
                    && path.as_os_str().as_bytes().len() <= MAX_RECOVERY_PATH_BYTES
            })
            && self.was_untitled == self.original_path.is_none()
            && (self.fingerprint.is_none() || self.original_path.is_some())
            && self.encoding == "UTF-8"
            && self.save_encoding.len() <= MAX_METADATA_STRING_BYTES
            && matches!(self.line_ending.as_str(), "LF" | "CRLF" | "CR" | "Mixed")
            && self
                .language_override
                .as_ref()
                .is_none_or(|value| value.len() <= MAX_METADATA_STRING_BYTES)
            && self.caret.scroll_offset.is_finite()
            && self.caret.scroll_offset >= 0.0
            && usize::try_from(self.content_bytes)
                .is_ok_and(|bytes| bytes <= MAX_RECOVERY_CONTENT_BYTES)
    }

    // A record is well-formed only when it is a known schema, not oversized,
    // and its stored bytes match the authoritative length. Anything else is
    // truncation or tampering and must not be offered as a recovery.
    #[must_use]
    pub(crate) fn is_well_formed(&self) -> bool {
        self.has_valid_metadata()
            && self.content_file.is_none()
            && usize::try_from(self.content_bytes) == Ok(self.content.len())
            && self.content.len() <= MAX_RECOVERY_CONTENT_BYTES
    }
}

// Snapshot lease handed to [`RecoveryStore::publish_leases`] so large buffers
// stream directly from piece-tree chunks without materialising a full `String`.
#[derive(Clone)]
pub(crate) struct LeaseSnapshot {
    pub(crate) id: String,
    pub(crate) version: u64,
    pub(crate) path: Option<PathBuf>,
    pub(crate) fingerprint: Option<DiskFingerprint>,
    pub(crate) caret: CaretMeta,
    pub(crate) save_encoding: &'static str,
    pub(crate) line_ending: &'static str,
    pub(crate) language_override: Option<String>,
    pub(crate) snapshot: enzui_core::chunked_text::TextSnapshot,
    pub(crate) edit_seq: u64,
    pub(crate) is_active: bool,
}

fn sidecar_filename(document_id: &str, generation: u64) -> String {
    let raw = document_id.as_bytes();
    let hex = if raw.len() <= 64 {
        let mut out = String::with_capacity(raw.len() * 2);
        for byte in raw {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{byte:02x}"));
        }
        out
    } else {
        // Two independent 64-bit FNV-1a passes bound long document ids under NAME_MAX.
        let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
        let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
        for &byte in raw {
            h1 ^= u64::from(byte);
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 ^= u64::from(byte).wrapping_add(0x9e);
            h2 = h2.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{h1:016x}{h2:016x}")
    };
    format!("{SIDECAR_PREFIX}{hex}-{generation:016x}{SIDECAR_SUFFIX}")
}

fn is_lower_hex(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_safe_sidecar_name(name: &str) -> bool {
    if name.len() > MAX_SIDECAR_NAME_BYTES {
        return false;
    }
    let Some(rest) = name.strip_prefix(SIDECAR_PREFIX) else {
        return false;
    };
    let Some(body) = rest.strip_suffix(SIDECAR_SUFFIX) else {
        return false;
    };
    let Some((doc_hex, gen_hex)) = body.split_once('-') else {
        return false;
    };
    !doc_hex.is_empty()
        && doc_hex.len() <= 128
        && doc_hex.len().is_multiple_of(2)
        && is_lower_hex(doc_hex)
        && gen_hex.len() == 16
        && is_lower_hex(gen_hex)
}

struct RecoveryDirLock {
    _file: std::fs::File,
}

impl RecoveryDirLock {
    fn open_lock_file(dir: &Path, create: bool) -> io::Result<std::fs::File> {
        use rustix::fs::{Mode, OFlags};
        let dir_fd = rustix::fs::open(
            dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        let flags = if create {
            OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC
        } else {
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC
        };
        let fd = rustix::fs::openat(&dir_fd, LOCK_FILENAME, flags, Mode::RUSR | Mode::WUSR)
            .map_err(io::Error::from)?;
        let file = std::fs::File::from(fd);
        let metadata = file.metadata()?;
        if !metadata.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "recovery lock path is not a regular file",
            ));
        }
        Ok(file)
    }

    fn lock_exclusive(dir: &Path) -> io::Result<Self> {
        let file = Self::open_lock_file(dir, true)?;
        loop {
            match rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive) {
                Ok(()) => return Ok(Self { _file: file }),
                Err(rustix::io::Errno::INTR) => continue,
                Err(err) => return Err(io::Error::from(err)),
            }
        }
    }

    fn try_lock_exclusive(dir: &Path) -> io::Result<Option<Self>> {
        let file = Self::open_lock_file(dir, true)?;
        loop {
            match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(Some(Self { _file: file })),
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::WOULDBLOCK) => return Ok(None),
                Err(err) => return Err(io::Error::from(err)),
            }
        }
    }

    /// Waits a bounded time for a shared lock so a hung writer in another
    /// instance cannot stall startup; without the lock, hydration still runs
    /// and orphan collection is skipped by its own exclusive try-lock.
    fn try_open_shared(dir: &Path) -> Option<Self> {
        let file = Self::open_lock_file(dir, true).ok()?;
        let deadline = std::time::Instant::now() + SHARED_LOCK_WAIT;
        loop {
            match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockShared) {
                Ok(()) => return Some(Self { _file: file }),
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::WOULDBLOCK) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(SHARED_LOCK_POLL);
                }
                Err(_) => return None,
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    static BEFORE_OPEN_SWEEP_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static BEFORE_HYDRATE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_before_hydrate_hook() {
    let hook = BEFORE_HYDRATE_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
fn run_before_open_sweep_hook() {
    BEFORE_OPEN_SWEEP_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

fn current_journal_references(journal_path: &Path, max_bytes: usize) -> Option<BTreeSet<String>> {
    let authority = StateAuthority::open_or_create_tightening(journal_path).ok()?;
    match load(journal_path, &authority, max_bytes) {
        Ok(snapshot) => Some(
            snapshot
                .records
                .iter()
                .filter_map(|r| r.content_file.clone())
                .collect(),
        ),
        Err(LoadError::Missing) => Some(BTreeSet::new()),
        // Refuse GC whenever the on-disk journal cannot be proven valid and current.
        Err(LoadError::Corrupt(_) | LoadError::Refused | LoadError::Future) => None,
    }
}

fn authority_matches_disk(journal_path: &Path, authority: &StateAuthority) -> bool {
    match (
        authority.identity(),
        std::fs::symlink_metadata(journal_path),
    ) {
        (Some(id), Ok(md)) => {
            md.file_type().is_file() && md.dev() == id.device() && md.ino() == id.inode()
        }
        (None, Err(err)) if err.kind() == io::ErrorKind::NotFound => true,
        _ => false,
    }
}

fn hydrate_sidecar(
    dir: &Path,
    filename: &str,
    expected_bytes: usize,
) -> Option<(String, StateAuthority)> {
    if !is_safe_sidecar_name(filename) || expected_bytes > MAX_RECOVERY_CONTENT_BYTES {
        return None;
    }
    let path = dir.join(filename);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.file_type().is_file() || usize::try_from(metadata.len()).ok()? != expected_bytes {
        return None;
    }
    let authority = StateAuthority::open_existing_tightening(&path).ok()?;
    let snapshot = authority.read_bounded(expected_bytes).ok()?;
    let bytes = match snapshot {
        CustodySnapshot::Current {
            bytes,
            overflow: false,
            ..
        } if bytes.len() == expected_bytes => bytes,
        _ => return None,
    };
    let text = String::from_utf8(bytes).ok()?;
    Some((text, authority))
}

fn sweep_orphan_sidecars_under_lock(
    dir: &Path,
    journal_path: &Path,
    max_bytes: usize,
    _lock: &RecoveryDirLock,
) {
    let Some(referenced) = current_journal_references(journal_path, max_bytes) else {
        return;
    };
    let Ok(dir_fd) = rustix::fs::open(
        dir,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    ) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for dent in entries.flatten() {
        let file_name = dent.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !is_safe_sidecar_name(name) || referenced.contains(name) {
            continue;
        }
        let Ok(stat) = rustix::fs::statat(&dir_fd, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
        else {
            continue;
        };
        if rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::RegularFile {
            let _ = rustix::fs::unlinkat(&dir_fd, name, rustix::fs::AtFlags::empty());
        }
    }
}

fn sweep_orphan_sidecars_on_disk(dir: &Path, journal_path: &Path, max_bytes: usize) {
    // Non-blocking acquisition skips GC when another writer is actively staging.
    let Ok(Some(lock)) = RecoveryDirLock::try_lock_exclusive(dir) else {
        return;
    };
    sweep_orphan_sidecars_under_lock(dir, journal_path, max_bytes, &lock);
}

fn remove_unreferenced_sidecars_under_lock(
    dir: &Path,
    journal_path: &Path,
    sidecars: &mut BTreeMap<String, PublishedSidecar>,
    referenced: &BTreeSet<String>,
    lock: &RecoveryDirLock,
) {
    let stale_keys: Vec<String> = sidecars
        .keys()
        .filter(|name| !referenced.contains(*name))
        .cloned()
        .collect();
    for name in stale_keys {
        if let Some(entry) = sidecars.remove(&name) {
            remove_sidecar_if_identity(&dir.join(&name), entry.authority.identity());
        }
    }
    sweep_orphan_sidecars_under_lock(dir, journal_path, MAX_RECOVERY_FILE_BYTES, lock);
}

fn remove_sidecar_if_identity(
    path: &Path,
    expected: Option<enzui_core::state_authority::StateIdentity>,
) {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !md.file_type().is_file() {
        return;
    }
    if let Some(id) = expected
        && (md.dev() != id.device() || md.ino() != id.inode())
    {
        return;
    }
    let _ = std::fs::remove_file(path);
}

// The whole atomic recovery document.
//
// `generation` is stamped by [`RecoveryStore::publish`] and stops an older
// lease replacing a newer publication, such as a slow write resurrecting a
// Discard tombstone. It also seeds the next session's generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RecoverySnapshot {
    #[serde(default = "default_schema")]
    pub version: u32,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub records: Vec<RecoveryRecord>,
}

impl Default for RecoverySnapshot {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            generation: 0,
            records: Vec::new(),
        }
    }
}

impl RecoverySnapshot {
    #[must_use]
    pub(crate) fn from_records_with_evicted(mut records: Vec<RecoveryRecord>) -> (Self, usize) {
        records.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| b.edit_seq.cmp(&a.edit_seq))
                .then_with(|| a.document_id.cmp(&b.document_id))
        });
        let evicted = records.len().saturating_sub(MAX_RECOVERY_RECORDS);
        records.truncate(MAX_RECOVERY_RECORDS);
        (
            Self {
                version: SCHEMA_VERSION,
                generation: 0,
                records,
            },
            evicted,
        )
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_records(records: Vec<RecoveryRecord>) -> Self {
        Self::from_records_with_evicted(records).0
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn partition_well_formed(self) -> (Vec<RecoveryRecord>, usize) {
        let total = self.records.len();
        let mut document_ids = std::collections::HashSet::new();
        let kept: Vec<RecoveryRecord> = self
            .records
            .into_iter()
            .take(MAX_RECOVERY_RECORDS)
            .filter(|record| {
                record.is_well_formed() && document_ids.insert(record.document_id.clone())
            })
            .collect();
        let dropped = total.saturating_sub(kept.len());
        (kept, dropped)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Origin {
    // No recovery file existed — a clean prior shutdown.
    Missing,
    Loaded { dropped: usize },
    // The corrupt file was moved into verified retained-source custody.
    RecoveredFromCorrupt,
    // The file is a newer schema; left byte-for-byte untouched, store disabled.
    ReadOnlyFutureVersion,
    // Quarantine lacked verified durable custody; source bytes remain retained
    // wherever the framework outcome proved them, and writing is disabled.
    QuarantineRefused,
    // No recovery file exists, but its private folder could not be opened or
    // secured, so writing is disabled. Nothing suspicious was found.
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RecoveryDecision {
    // Never path-backed — restore directly as a dirty untitled buffer.
    RestoreUntitled(RecoveryRecord),
    // Path-backed and the disk is provably the same (or was never known and
    // the file is absent) — restore without a conflict prompt.
    RestoreClean(RecoveryRecord),
    // Path-backed and the disk changed since the crash — the user must choose
    // recovered-vs-disk before that path is written.
    Conflict {
        record: RecoveryRecord,
        disk: DiskFingerprint,
    },
    // Path-backed, existed at snapshot time, and is now missing — the user
    // must explicitly Save (recreate) or Save As before that path is written.
    Deleted {
        record: RecoveryRecord,
    },
}

#[must_use]
pub(crate) fn classify(record: RecoveryRecord, disk: Option<DiskFingerprint>) -> RecoveryDecision {
    if record.was_untitled || record.original_path.is_none() {
        return RecoveryDecision::RestoreUntitled(record);
    }
    match (record.fingerprint, disk) {
        // Existed at snapshot time, gone now: a deletion, never a clean restore.
        (Some(_), None) => RecoveryDecision::Deleted { record },
        // Never knew the disk and it is absent: a new file at this path is safe.
        (None, None) => RecoveryDecision::RestoreClean(record),
        // Provably unchanged since the crash.
        (Some(known), Some(cur)) if known.same_disk_state(&cur) => {
            RecoveryDecision::RestoreClean(record)
        }
        // Changed, or no baseline while the file exists: the user must choose.
        (_, Some(cur)) => RecoveryDecision::Conflict { record, disk: cur },
    }
}

#[derive(Debug)]
enum LoadError {
    Missing,
    Corrupt(ExpectedSourceIdentity),
    Refused,
    Future,
}

#[derive(Deserialize)]
struct VersionProbe {
    #[serde(default = "default_schema")]
    version: u32,
}

fn load(
    path: &Path,
    authority: &StateAuthority,
    max_bytes: usize,
) -> Result<RecoverySnapshot, LoadError> {
    let read_limit = match authority.identity() {
        None => return Err(LoadError::Missing),
        Some(identity) => {
            let metadata = std::fs::symlink_metadata(path).map_err(|_| LoadError::Refused)?;
            if !metadata.file_type().is_file()
                || metadata.dev() != identity.device()
                || metadata.ino() != identity.inode()
            {
                return Err(LoadError::Refused);
            }
            let length = usize::try_from(metadata.len()).map_err(|_| LoadError::Refused)?;
            if length > max_bytes {
                return Err(LoadError::Corrupt(ExpectedSourceIdentity::from_dev_ino(
                    identity.device(),
                    identity.inode(),
                )));
            }
            length
        }
    };
    let snapshot = authority
        .read_bounded(read_limit)
        .map_err(|_| LoadError::Refused)?;
    let (bytes, expected) = match snapshot {
        CustodySnapshot::Absent => return Err(LoadError::Missing),
        CustodySnapshot::Current {
            bytes,
            overflow,
            identity,
        } => {
            let expected =
                ExpectedSourceIdentity::from_dev_ino(identity.device(), identity.inode());
            if overflow {
                return Err(LoadError::Corrupt(expected));
            }
            (bytes, expected)
        }
        CustodySnapshot::Lost => return Err(LoadError::Refused),
    };
    let text = String::from_utf8(bytes).map_err(|_| LoadError::Corrupt(expected))?;
    if text.trim().is_empty() {
        return Ok(RecoverySnapshot::default());
    }
    let probe: VersionProbe =
        serde_json::from_str(&text).map_err(|_| LoadError::Corrupt(expected))?;
    if probe.version > SCHEMA_VERSION {
        return Err(LoadError::Future);
    }
    serde_json::from_str(&text).map_err(|_| LoadError::Corrupt(expected))
}

fn quarantine(path: &Path, expected: ExpectedSourceIdentity) -> bool {
    match quarantine_sibling_expected(path, expected) {
        QuarantineOutcome::Moved { custody } => custody
            .paths()
            .iter()
            .any(|path| path.identity() == CustodyIdentity::RetainedSource),
        QuarantineOutcome::CollisionExhausted { .. }
        | QuarantineOutcome::SourceMismatch { .. }
        | QuarantineOutcome::SourceReplaced { .. }
        | QuarantineOutcome::DurabilityUncertain { .. }
        | QuarantineOutcome::PartialCustody { .. }
        | QuarantineOutcome::Refused { .. } => false,
        _ => false,
    }
}

// The app-owned recovery store and its shared publication authority.
//
// The gate serializes every writer while retaining the exact destination inode
// across publications. The desired record set remains app-owned and is passed
// to each publication.
#[derive(Debug)]
struct PublishedSidecar {
    authority: StateAuthority,
    version: Option<u64>,
    len: usize,
}

#[derive(Debug)]
struct RecoveryAuthority {
    dir: PathBuf,
    journal_path: PathBuf,
    authority: Option<StateAuthority>,
    published_generation: u64,
    sidecars: BTreeMap<String, PublishedSidecar>,
    committed_records: BTreeMap<String, RecoveryRecord>,
    committed_versions: BTreeMap<String, u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct RecoveryStore {
    enabled: Arc<AtomicBool>,
    gate: Arc<Mutex<RecoveryAuthority>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PublishOutcome {
    // The snapshot was written and became the on-disk truth.
    Written,
    // The snapshot was written, but `evicted` live records exceeded
    // `MAX_RECOVERY_RECORDS` and were omitted.
    WrittenTruncated { evicted: usize },
    // A newer generation already published; this older write was refused.
    Superseded,
    Skipped,
    // Publication failed or destination custody could not be retained.
    Failed,
}

impl PublishOutcome {
    #[must_use]
    pub(crate) fn committed(self) -> bool {
        matches!(self, Self::Written | Self::WrittenTruncated { .. })
    }
}

impl RecoveryStore {
    // Open the store, returning the offered records and a disclosure origin.
    // A corrupt regular source enables a fresh store only after verified,
    // durable retained-source custody; every other refusal disables writing.
    #[must_use]
    pub(crate) fn open(path: PathBuf) -> (Vec<RecoveryRecord>, Self, Origin) {
        Self::open_with_limit(path, MAX_RECOVERY_FILE_BYTES)
    }

    fn open_with_limit(path: PathBuf, max_bytes: usize) -> (Vec<RecoveryRecord>, Self, Origin) {
        let dir = path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let authority = match StateAuthority::open_or_create_tightening(&path) {
            Ok(authority) => authority,
            Err(error) => {
                eprintln!("recovery: the store could not be opened: {error}");
                // Something at the path that cannot be opened is suspicious;
                // nothing there means the folder itself is the problem.
                let origin = if std::fs::symlink_metadata(&path).is_ok() {
                    Origin::QuarantineRefused
                } else {
                    Origin::Unavailable
                };
                return (Vec::new(), Self::disabled_at(), origin);
            }
        };
        // Shared lock prevents a concurrent writer from unlinking an earlier
        // generation's sidecar while this reader hydrates it.
        let shared_lock = RecoveryDirLock::try_open_shared(&dir);
        let mut authority = authority;
        let mut attempts = 0;
        let loaded = loop {
            let snapshot = match load(&path, &authority, max_bytes) {
                Ok(snapshot) => snapshot,
                Err(error) => break Err(error),
            };
            let generation = snapshot.generation;
            let max_seq = snapshot.records.iter().map(|r| r.edit_seq).max();
            #[cfg(test)]
            run_before_hydrate_hook();
            let hydrated = hydrate_and_partition(snapshot, &dir);
            attempts += 1;
            if shared_lock.is_some() || hydrated.1 == 0 || attempts >= UNLOCKED_HYDRATE_ATTEMPTS {
                break Ok((generation, max_seq, hydrated));
            }
            // Without the lock a writer may commit a newer journal and retire the
            // sidecars this snapshot named; the newer journal then holds the
            // current recovery, so read it again instead of dropping records.
            match StateAuthority::open_or_create_tightening(&path) {
                Ok(fresh)
                    if fresh.identity().map(|id| (id.device(), id.inode()))
                        != authority.identity().map(|id| (id.device(), id.inode())) =>
                {
                    authority = fresh;
                }
                _ => break Ok((generation, max_seq, hydrated)),
            }
        };
        match loaded {
            Ok((generation, max_seq, (records, dropped, sidecars, committed_records))) => {
                if let Some(max_seq) = max_seq {
                    observe_edit_seq(max_seq);
                }
                drop(shared_lock);
                #[cfg(test)]
                run_before_open_sweep_hook();
                sweep_orphan_sidecars_on_disk(&dir, &path, max_bytes);
                (
                    records,
                    Self::enabled_at(
                        dir,
                        path,
                        authority,
                        generation,
                        sidecars,
                        committed_records,
                    ),
                    Origin::Loaded { dropped },
                )
            }
            Err(LoadError::Missing) => {
                drop(shared_lock);
                #[cfg(test)]
                run_before_open_sweep_hook();
                sweep_orphan_sidecars_on_disk(&dir, &path, max_bytes);
                (
                    Vec::new(),
                    Self::enabled_at(dir, path, authority, 0, BTreeMap::new(), BTreeMap::new()),
                    Origin::Missing,
                )
            }
            Err(LoadError::Corrupt(expected)) => {
                drop(shared_lock);
                drop(authority);
                if quarantine(&path, expected)
                    && let Ok(authority) = StateAuthority::create_new(&path)
                {
                    return (
                        Vec::new(),
                        Self::enabled_at(dir, path, authority, 0, BTreeMap::new(), BTreeMap::new()),
                        Origin::RecoveredFromCorrupt,
                    );
                }
                (Vec::new(), Self::disabled_at(), Origin::QuarantineRefused)
            }
            Err(LoadError::Refused) => {
                drop(shared_lock);
                (Vec::new(), Self::disabled_at(), Origin::QuarantineRefused)
            }
            Err(LoadError::Future) => {
                drop(shared_lock);
                (
                    Vec::new(),
                    Self::disabled_at(),
                    Origin::ReadOnlyFutureVersion,
                )
            }
        }
    }

    fn enabled_at(
        dir: PathBuf,
        journal_path: PathBuf,
        authority: StateAuthority,
        generation: u64,
        sidecars: BTreeMap<String, PublishedSidecar>,
        committed_records: BTreeMap<String, RecoveryRecord>,
    ) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(true)),
            gate: Arc::new(Mutex::new(RecoveryAuthority {
                dir,
                journal_path,
                authority: Some(authority),
                published_generation: generation,
                sidecars,
                committed_records,
                committed_versions: BTreeMap::new(),
            })),
        }
    }

    fn disabled_at() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(false)),
            gate: Arc::new(Mutex::new(RecoveryAuthority {
                dir: PathBuf::new(),
                journal_path: PathBuf::new(),
                authority: None,
                published_generation: 0,
                sidecars: BTreeMap::new(),
                committed_records: BTreeMap::new(),
                committed_versions: BTreeMap::new(),
            })),
        }
    }

    // A live-but-disabled store for the boot case where no safe state path
    // could be resolved: it refuses every write.
    #[must_use]
    pub(crate) fn disabled() -> Self {
        Self::disabled_at()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn inert() -> Self {
        Self::disabled()
    }

    #[must_use]
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    // The highest generation published so far (seeds the app's monotonic
    // generation at boot so publications stay ordered across restarts).
    #[must_use]
    pub(crate) fn published_generation(&self) -> u64 {
        self.gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .published_generation
    }

    // Publish a bounded snapshot if `generation` is newer.
    //
    // The retained authority refuses a destination replacement. A publication
    // that rotated custody but missed its durability barrier advances the
    // generation fence, preventing an older writer from replacing its bytes.
    pub(crate) fn publish(
        &self,
        generation: u64,
        mut snapshot: RecoverySnapshot,
    ) -> PublishOutcome {
        let mut state = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if generation <= state.published_generation {
            return PublishOutcome::Superseded;
        }
        if state.authority.is_none() {
            return PublishOutcome::Skipped;
        }
        let dir = state.dir.clone();
        let journal_path = state.journal_path.clone();
        let Ok(lock) = RecoveryDirLock::lock_exclusive(&dir) else {
            return PublishOutcome::Failed;
        };
        let Some(authority) = state.authority.as_mut() else {
            return PublishOutcome::Skipped;
        };
        snapshot.generation = generation;
        let referenced: BTreeSet<String> = snapshot
            .records
            .iter()
            .filter_map(|r| r.content_file.clone())
            .collect();
        let result = authority.publish_with(|output| write_json_bounded(output, &snapshot));
        match result {
            Ok(_) => {
                state.published_generation = generation;
                state.committed_records = snapshot
                    .records
                    .into_iter()
                    .map(|r| (r.document_id.clone(), r))
                    .collect();
                state.committed_versions.clear();
                remove_unreferenced_sidecars_under_lock(
                    &dir,
                    &journal_path,
                    &mut state.sidecars,
                    &referenced,
                    &lock,
                );
                PublishOutcome::Written
            }
            Err(error) => {
                match error.custody() {
                    PublishCustody::Rotated => {
                        state.published_generation = generation;
                        state.committed_records = snapshot
                            .records
                            .into_iter()
                            .map(|r| (r.document_id.clone(), r))
                            .collect();
                        state.committed_versions.clear();
                    }
                    PublishCustody::Lost => {
                        state.authority = None;
                        self.enabled.store(false, Ordering::Release);
                    }
                    PublishCustody::Unchanged => {}
                    _ => {}
                }
                PublishOutcome::Failed
            }
        }
    }

    // Stream large editable buffers into new generation-named sidecar files
    // before publishing `recovery.json`, preserving previously committed records
    // on per-record or journal failure.
    pub(crate) fn publish_leases(
        &self,
        generation: u64,
        leases: Vec<LeaseSnapshot>,
    ) -> PublishOutcome {
        self.publish_leases_inner(generation, leases, false)
    }

    #[cfg(test)]
    pub(crate) fn stage_leases_without_journal_publish(
        &self,
        generation: u64,
        leases: Vec<LeaseSnapshot>,
    ) -> PublishOutcome {
        self.publish_leases_inner(generation, leases, true)
    }

    fn publish_leases_inner(
        &self,
        generation: u64,
        leases: Vec<LeaseSnapshot>,
        abort_before_journal: bool,
    ) -> PublishOutcome {
        let mut state = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if generation <= state.published_generation {
            return PublishOutcome::Superseded;
        }
        if state.authority.is_none() {
            return PublishOutcome::Skipped;
        }
        let dir = state.dir.clone();
        let journal_path = state.journal_path.clone();
        let Ok(lock) = RecoveryDirLock::lock_exclusive(&dir) else {
            return PublishOutcome::Failed;
        };
        if state
            .authority
            .as_ref()
            .is_none_or(|authority| !authority_matches_disk(&journal_path, authority))
        {
            return PublishOutcome::Failed;
        }

        // Omit buffers above the recovery ceiling first so they never consume a
        // record slot; deduplicate by document id with the last entry winning.
        let mut deduped: Vec<LeaseSnapshot> = Vec::with_capacity(leases.len());
        let mut index_by_id: BTreeMap<String, usize> = BTreeMap::new();
        for lease in leases {
            if lease.snapshot.len() > MAX_RECOVERY_CONTENT_BYTES {
                continue;
            }
            if let Some(&existing_idx) = index_by_id.get(&lease.id) {
                deduped[existing_idx] = lease;
            } else {
                index_by_id.insert(lease.id.clone(), deduped.len());
                deduped.push(lease);
            }
        }

        struct RankedLease {
            lease: LeaseSnapshot,
            updated_at_ms: u64,
            edit_seq: u64,
        }

        // One timestamp per batch ensures a millisecond tick mid-loop cannot
        // invert `edit_seq` ordering between two newly edited documents.
        let batch_now_ms = now_ms();
        let mut ranked: Vec<RankedLease> = Vec::with_capacity(deduped.len());
        for lease in deduped {
            let len = lease.snapshot.len();
            let unchanged_prev = state.committed_records.get(&lease.id).filter(|prev| {
                state.committed_versions.get(&lease.id) == Some(&lease.version)
                    && prev.content_bytes == len as u64
                    && (lease.edit_seq == 0 || lease.edit_seq <= prev.edit_seq)
            });
            let (updated_at_ms, edit_seq) = if let Some(prev) = unchanged_prev {
                (prev.updated_at_ms, prev.edit_seq)
            } else {
                let seq = if lease.edit_seq > 0 {
                    observe_edit_seq(lease.edit_seq);
                    lease.edit_seq
                } else {
                    next_edit_seq()
                };
                (batch_now_ms, seq)
            };
            ranked.push(RankedLease {
                lease,
                updated_at_ms,
                edit_seq,
            });
        }

        ranked.sort_by(|a, b| {
            b.lease
                .is_active
                .cmp(&a.lease.is_active)
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                .then_with(|| b.edit_seq.cmp(&a.edit_seq))
                .then_with(|| a.lease.id.cmp(&b.lease.id))
        });

        let evicted = ranked.len().saturating_sub(MAX_RECOVERY_RECORDS);
        ranked.truncate(MAX_RECOVERY_RECORDS);

        let mut records: Vec<RecoveryRecord> = Vec::with_capacity(ranked.len());
        let mut next_versions: BTreeMap<String, u64> = BTreeMap::new();
        let mut newly_staged: Vec<(String, PublishedSidecar)> = Vec::new();
        let mut seen_ids: BTreeSet<String> = BTreeSet::new();
        let mut any_record_failed = false;
        let mut any_record_changed = false;

        for entry in ranked {
            let lease = entry.lease;
            let len = lease.snapshot.len();
            seen_ids.insert(lease.id.clone());
            if len <= INLINE_RECOVERY_CONTENT_BYTES {
                let record = RecoveryRecord::from_content(
                    lease.id.clone(),
                    lease.snapshot.to_string(),
                    len as u64,
                )
                .with_path(lease.path, lease.fingerprint)
                .with_caret(lease.caret)
                .with_metadata(
                    lease.save_encoding,
                    lease.line_ending,
                    lease.language_override,
                )
                .with_recency(entry.updated_at_ms, entry.edit_seq);
                if state.committed_records.get(&lease.id).is_none_or(|prev| {
                    prev.content != record.content || !metadata_matches(prev, &record)
                }) {
                    any_record_changed = true;
                }
                next_versions.insert(lease.id, lease.version);
                records.push(record);
                continue;
            }

            let reusable_blob = state
                .committed_records
                .get(&lease.id)
                .and_then(|prev| prev.content_file.as_ref())
                .filter(|existing_name| {
                    let existing_path = dir.join(existing_name);
                    state.sidecars.get(*existing_name).is_some_and(|existing| {
                        existing.version == Some(lease.version)
                            && existing.len == len
                            && existing.authority.identity().is_some_and(|id| {
                                std::fs::symlink_metadata(&existing_path).is_ok_and(|md| {
                                    md.file_type().is_file()
                                        && md.dev() == id.device()
                                        && md.ino() == id.inode()
                                })
                            })
                    })
                })
                .cloned();

            if let Some(blob_name) = reusable_blob {
                let record = RecoveryRecord::from_sidecar(lease.id.clone(), blob_name, len as u64)
                    .with_path(lease.path, lease.fingerprint)
                    .with_caret(lease.caret)
                    .with_metadata(
                        lease.save_encoding,
                        lease.line_ending,
                        lease.language_override,
                    )
                    .with_recency(entry.updated_at_ms, entry.edit_seq);
                if state
                    .committed_records
                    .get(&lease.id)
                    .is_none_or(|prev| !metadata_matches(prev, &record))
                {
                    any_record_changed = true;
                }
                next_versions.insert(lease.id, lease.version);
                records.push(record);
                continue;
            }

            let blob_name = sidecar_filename(&lease.id, generation);
            let blob_path = dir.join(&blob_name);
            let write_result = StateAuthority::create_new(&blob_path).and_then(|mut blob_auth| {
                match blob_auth.publish_with(|output| {
                    let mut writer =
                        io::BufWriter::with_capacity(SIDECAR_WRITE_BUFFER_BYTES, output);
                    lease.snapshot.write_to(&mut writer)?;
                    writer.flush()
                }) {
                    Ok(_) => Ok(blob_auth),
                    Err(error) => {
                        if error.custody() == PublishCustody::Rotated {
                            remove_sidecar_if_identity(&blob_path, blob_auth.identity());
                        }
                        Err(io::Error::other("sidecar publication failed"))
                    }
                }
            });

            match write_result {
                Ok(blob_auth) => {
                    any_record_changed = true;
                    newly_staged.push((
                        blob_name.clone(),
                        PublishedSidecar {
                            authority: blob_auth,
                            version: Some(lease.version),
                            len,
                        },
                    ));
                    next_versions.insert(lease.id.clone(), lease.version);
                    records.push(
                        RecoveryRecord::from_sidecar(lease.id, blob_name, len as u64)
                            .with_path(lease.path, lease.fingerprint)
                            .with_caret(lease.caret)
                            .with_metadata(
                                lease.save_encoding,
                                lease.line_ending,
                                lease.language_override,
                            )
                            .with_recency(entry.updated_at_ms, entry.edit_seq),
                    );
                }
                Err(_) => {
                    any_record_failed = true;
                    // Preserve this tab's last committed record so a single
                    // sidecar failure neither discards it nor other tabs.
                    if let Some(prev) = state.committed_records.get(&lease.id)
                        && retained_record_is_intact(&dir, prev, &state.sidecars)
                    {
                        if let Some(&prev_version) = state.committed_versions.get(&lease.id) {
                            next_versions.insert(lease.id.clone(), prev_version);
                        }
                        records.push(prev.clone());
                    }
                }
            }
        }

        if state
            .committed_records
            .keys()
            .any(|id| !seen_ids.contains(id))
        {
            any_record_changed = true;
        }

        if abort_before_journal {
            return PublishOutcome::Failed;
        }

        if any_record_failed && !any_record_changed {
            return PublishOutcome::Failed;
        }

        let (mut snapshot, snap_evicted) = RecoverySnapshot::from_records_with_evicted(records);
        let total_evicted = evicted.saturating_add(snap_evicted);
        snapshot.generation = generation;
        let referenced: BTreeSet<String> = snapshot
            .records
            .iter()
            .filter_map(|r| r.content_file.clone())
            .collect();
        let Some(authority) = state.authority.as_mut() else {
            cleanup_staged_sidecars(&dir, newly_staged);
            return PublishOutcome::Skipped;
        };
        let result = authority.publish_with(|output| write_json_bounded(output, &snapshot));
        match result {
            Ok(_) => {
                state.published_generation = generation;
                for (name, sidecar) in newly_staged {
                    state.sidecars.insert(name, sidecar);
                }
                state.committed_records = snapshot
                    .records
                    .into_iter()
                    .map(|r| (r.document_id.clone(), r))
                    .collect();
                state.committed_versions = next_versions;
                remove_unreferenced_sidecars_under_lock(
                    &dir,
                    &journal_path,
                    &mut state.sidecars,
                    &referenced,
                    &lock,
                );
                if any_record_failed {
                    PublishOutcome::Failed
                } else if total_evicted > 0 {
                    PublishOutcome::WrittenTruncated {
                        evicted: total_evicted,
                    }
                } else {
                    PublishOutcome::Written
                }
            }
            Err(error) => {
                match error.custody() {
                    PublishCustody::Rotated => {
                        state.published_generation = generation;
                        for (name, sidecar) in newly_staged {
                            state.sidecars.insert(name, sidecar);
                        }
                        state.committed_records = snapshot
                            .records
                            .into_iter()
                            .map(|r| (r.document_id.clone(), r))
                            .collect();
                        state.committed_versions = next_versions;
                    }
                    PublishCustody::Lost => {
                        state.authority = None;
                        self.enabled.store(false, Ordering::Release);
                        cleanup_staged_sidecars(&dir, newly_staged);
                    }
                    PublishCustody::Unchanged => {
                        cleanup_staged_sidecars(&dir, newly_staged);
                    }
                    _ => {
                        cleanup_staged_sidecars(&dir, newly_staged);
                    }
                }
                PublishOutcome::Failed
            }
        }
    }
}

fn metadata_matches(previous: &RecoveryRecord, current: &RecoveryRecord) -> bool {
    previous.original_path == current.original_path
        && previous.fingerprint == current.fingerprint
        && previous.caret == current.caret
        && previous.encoding == current.encoding
        && previous.save_encoding == current.save_encoding
        && previous.line_ending == current.line_ending
        && previous.language_override == current.language_override
        && previous.content_file == current.content_file
        && previous.content_bytes == current.content_bytes
}

fn retained_record_is_intact(
    dir: &Path,
    record: &RecoveryRecord,
    sidecars: &BTreeMap<String, PublishedSidecar>,
) -> bool {
    let Some(filename) = &record.content_file else {
        return true;
    };
    let path = dir.join(filename);
    let Ok(md) = std::fs::symlink_metadata(&path) else {
        return false;
    };
    if !md.file_type().is_file() || md.len() != record.content_bytes {
        return false;
    }
    sidecars
        .get(filename)
        .and_then(|entry| entry.authority.identity())
        .is_none_or(|id| md.dev() == id.device() && md.ino() == id.inode())
}

fn cleanup_staged_sidecars(dir: &Path, staged: Vec<(String, PublishedSidecar)>) {
    for (name, entry) in staged {
        remove_sidecar_if_identity(&dir.join(&name), entry.authority.identity());
    }
}

fn hydrate_and_partition(
    snapshot: RecoverySnapshot,
    dir: &Path,
) -> (
    Vec<RecoveryRecord>,
    usize,
    BTreeMap<String, PublishedSidecar>,
    BTreeMap<String, RecoveryRecord>,
) {
    let total = snapshot.records.len();
    let mut document_ids = BTreeSet::new();
    let mut kept = Vec::new();
    let mut sidecars = BTreeMap::new();
    let mut committed_records = BTreeMap::new();
    for mut record in snapshot.records.into_iter().take(MAX_RECOVERY_RECORDS) {
        if !record.has_valid_metadata() {
            continue;
        }
        let disk_record = record.clone();
        if let Some(filename) = record.content_file.take() {
            if !record.content.is_empty() {
                continue;
            }
            let Ok(expected_len) = usize::try_from(record.content_bytes) else {
                continue;
            };
            let Some((text, blob_auth)) = hydrate_sidecar(dir, &filename, expected_len) else {
                continue;
            };
            record.content = text;
            if record.is_well_formed() && document_ids.insert(record.document_id.clone()) {
                sidecars.insert(
                    filename,
                    PublishedSidecar {
                        authority: blob_auth,
                        version: None,
                        len: expected_len,
                    },
                );
                committed_records.insert(record.document_id.clone(), disk_record);
                kept.push(record);
            }
        } else if record.is_well_formed() && document_ids.insert(record.document_id.clone()) {
            committed_records.insert(record.document_id.clone(), disk_record);
            kept.push(record);
        }
    }
    let dropped = total.saturating_sub(kept.len());
    (kept, dropped, sidecars, committed_records)
}

struct BoundedWriter<'a> {
    output: &'a mut dyn Write,
    remaining: usize,
}

impl Write for BoundedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "recovery journal exceeds its byte limit",
            ));
        }
        let written = self.output.write(bytes)?;
        self.remaining = self.remaining.saturating_sub(written);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn write_json_bounded(output: &mut dyn Write, snapshot: &RecoverySnapshot) -> io::Result<()> {
    let mut bounded = BoundedWriter {
        output,
        remaining: MAX_RECOVERY_FILE_BYTES,
    };
    serde_json::to_writer(&mut bounded, snapshot).map_err(io::Error::other)
}

// A child module keeps private gates testable within the file-size ceiling.
#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;

#[cfg(test)]
impl RecoveryRecord {
    #[must_use]
    pub(crate) fn new(document_id: impl Into<String>, content: String) -> Self {
        let content_bytes = u64::try_from(content.len()).unwrap_or(u64::MAX);
        Self::from_content(document_id, content, content_bytes)
    }
}
