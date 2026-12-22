//! File-backed JSON journal storage with read-back verification and
//! corrupt-file protection. Parity target: bajang-replay `src/storage.js`
//! (localStorage), with the "Lost Entry & Storage Failure" regression guard:
//! saves are verified by reading back; corrupt data errors without wiping.

use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const JOURNAL_STORAGE_KEY: &str = "bajang.replay.journal.v1";
pub const SCHEMA_VERSION: i64 = 1;

/// One saved practice journal entry (camelCase on the wire, parity with JS).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub id: String,
    pub study_key: String,
    pub study_label: String,
    pub r_value: f64,
    pub r_display: String,
    pub followed_rule: bool,
    pub note: String,
    pub created_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JournalPayload {
    version: i64,
    updated_at: String,
    entries: Vec<JournalEntry>,
}

/// Stable storage error codes — parity with `classifyStorageError` outcomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    Unavailable,
    ReadFailed,
    WriteFailed,
    QuotaExceeded,
    Blocked,
    VerifyFailed,
    Corrupt,
    ClearFailed,
}

impl StorageError {
    pub fn code(&self) -> &'static str {
        match self {
            StorageError::Unavailable => "STORAGE_UNAVAILABLE",
            StorageError::ReadFailed => "STORAGE_READ_FAILED",
            StorageError::WriteFailed => "STORAGE_WRITE_FAILED",
            StorageError::QuotaExceeded => "STORAGE_QUOTA_EXCEEDED",
            StorageError::Blocked => "STORAGE_BLOCKED",
            StorageError::VerifyFailed => "STORAGE_VERIFY_FAILED",
            StorageError::Corrupt => "STORAGE_CORRUPT",
            StorageError::ClearFailed => "STORAGE_CLEAR_FAILED",
        }
    }

    pub fn message(&self) -> String {
        match self {
            StorageError::Unavailable => "Storage is unavailable in this environment.".into(),
            StorageError::ReadFailed => "Storage could not be read.".into(),
            StorageError::WriteFailed => "Storage could not be written.".into(),
            StorageError::QuotaExceeded => "Storage is full. Export the journal before saving more entries.".into(),
            StorageError::Blocked => "Storage is blocked by the browser or operating system.".into(),
            StorageError::VerifyFailed => "Storage did not confirm the save; the journal was not persisted.".into(),
            StorageError::Corrupt => "Stored journal data is corrupt. The file was left untouched.".into(),
            StorageError::ClearFailed => "Stored journal data could not be cleared.".into(),
        }
    }
}

/// Injectability seam mirroring JS localStorage injection.
pub trait StorageBackend {
    fn get(&self, key: &str) -> Result<Option<String>, StorageError>;
    fn set(&self, key: &str, payload: &str) -> Result<(), StorageError>;
    fn remove(&self, key: &str) -> Result<(), StorageError>;
}

/// Monotonic counter for unique temp filenames in `FileBackend::set`, so
/// concurrent saves within one process never collide on the same temp path.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Real backend: one JSON file per key inside a directory.
pub struct FileBackend {
    root: PathBuf,
}

impl FileBackend {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn path_for(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.json"))
    }
}

impl StorageBackend for FileBackend {
    fn get(&self, key: &str) -> Result<Option<String>, StorageError> {
        let path = self.path_for(key);
        match fs::read_to_string(&path) {
            Ok(content) => Ok(Some(content)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(StorageError::ReadFailed),
        }
    }

    fn set(&self, key: &str, payload: &str) -> Result<(), StorageError> {
        fs::create_dir_all(&self.root).map_err(|_| StorageError::WriteFailed)?;
        let live = self.path_for(key);
        // Write to a sibling temp file, fsync, read-back verify, then atomically
        // rename over the live file so a failed/partial write cannot truncate
        // existing journal data. The PID alone is not enough: concurrent saves
        // in the same process would collide on one temp path, so a monotonic
        // counter makes each temp filename unique per save.
        let tmp = self.root.join(format!(
            ".{key}.json.{}.{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        // Tracks whether *this* save created the temp file; on error we only
        // remove it then, never a file another concurrent writer owns.
        let mut created = false;
        let result = (|| -> Result<(), StorageError> {
            let map_io_err = |err: std::io::Error| match err.kind() {
                std::io::ErrorKind::StorageFull => StorageError::QuotaExceeded,
                _ => StorageError::WriteFailed,
            };
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(map_io_err)?;
            created = true;
            file.write_all(payload.as_bytes()).map_err(map_io_err)?;
            file.flush().map_err(|_| StorageError::WriteFailed)?;
            file.sync_all().map_err(|_| StorageError::WriteFailed)?;
            drop(file);
            let read_back = fs::read_to_string(&tmp).map_err(|_| StorageError::VerifyFailed)?;
            if read_back != payload {
                return Err(StorageError::VerifyFailed);
            }
            fs::rename(&tmp, &live).map_err(map_io_err)?;
            Ok(())
        })();
        if result.is_err() && created {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    fn remove(&self, key: &str) -> Result<(), StorageError> {
        let path = self.path_for(key);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(StorageError::ClearFailed),
        }
    }
}

/// File-backed journal store.
pub struct JournalStore {
    backend: Box<dyn StorageBackend>,
}

impl JournalStore {
    /// Open a store whose journal file lives at `<dir>/<JOURNAL_STORAGE_KEY>.json`.
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        Self::with_backend(Box::new(FileBackend::new(dir)))
    }

    pub fn with_backend(backend: Box<dyn StorageBackend>) -> Self {
        Self { backend }
    }

    /// Save entries after stamping `updatedAt`; verifies the save by reading back.
    pub fn save(&self, entries: &[JournalEntry]) -> Result<(), StorageError> {
        let payload = JournalPayload {
            version: SCHEMA_VERSION,
            updated_at: utc_now_rfc3339(),
            entries: entries.to_vec(),
        };
        let serialized = serde_json::to_string(&payload).map_err(|_| StorageError::WriteFailed)?;
        self.backend.set(JOURNAL_STORAGE_KEY, &serialized)?;
        // Read-back verification: never report ok unless the file confirms the save.
        let read_back = self.backend.get(JOURNAL_STORAGE_KEY)?.unwrap_or_default();
        if read_back != serialized {
            return Err(StorageError::VerifyFailed);
        }
        Ok(())
    }

    /// Load entries; missing file is empty; corrupt payload errors without wiping.
    pub fn load(&self) -> Result<Vec<JournalEntry>, StorageError> {
        let raw = match self.backend.get(JOURNAL_STORAGE_KEY)? {
            Some(raw) => raw,
            None => return Ok(Vec::new()),
        };
        // JS parity: only a truly empty string means "no journal"; whitespace-only
        // content fails JSON.parse and is treated as corrupt.
        if raw.is_empty() {
            return Ok(Vec::new());
        }
        let payload: JournalPayload = serde_json::from_str(&raw).map_err(|_| StorageError::Corrupt)?;
        if payload.version != SCHEMA_VERSION {
            return Err(StorageError::Corrupt);
        }
        for entry in &payload.entries {
            if !is_valid_entry(entry) {
                return Err(StorageError::Corrupt);
            }
        }
        Ok(payload.entries)
    }

    /// Remove the journal file and verify it is gone.
    pub fn clear(&self) -> Result<(), StorageError> {
        self.backend.remove(JOURNAL_STORAGE_KEY)?;
        if self.backend.get(JOURNAL_STORAGE_KEY)?.is_some() {
            return Err(StorageError::ClearFailed);
        }
        Ok(())
    }
}

/// Prepend `new_entry`, dropping older entries with the same id.
pub fn merge_journal_entry(existing: &[JournalEntry], new_entry: JournalEntry) -> Vec<JournalEntry> {
    let mut merged = vec![new_entry];
    let first_id = merged[0].id.clone();
    merged.extend(
        existing
            .iter()
            .filter(|entry| entry.id != first_id)
            .cloned(),
    );
    merged
}

fn is_valid_entry(entry: &JournalEntry) -> bool {
    !entry.id.is_empty()
        && !entry.study_key.is_empty()
        && !entry.study_label.is_empty()
        && entry.r_value.is_finite()
        && !entry.r_display.is_empty()
        && !entry.created_at.is_empty()
}

/// Minimal RFC 3339 UTC timestamp (no chrono dependency).
fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year,
        month,
        day,
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// Howard Hinnant's civil_from_days.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, r: f64, followed: bool) -> JournalEntry {
        JournalEntry {
            id: id.into(),
            study_key: "XAUUSD::ib-12-5m::london-open::2026-06".into(),
            study_label: "XAUUSD · Initial Balance (12-bar, 5m)".into(),
            r_value: r,
            r_display: crate::validation::format_r(r),
            followed_rule: followed,
            note: String::new(),
            created_at: "2026-06-15T09:45:00.000Z".into(),
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "bajang-core-test-{}-{}-{}",
            tag,
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Backend whose set() silently drops writes (JS silentDropStorage parity).
    struct SilentDropBackend;
    impl StorageBackend for SilentDropBackend {
        fn get(&self, _key: &str) -> Result<Option<String>, StorageError> {
            Ok(None)
        }
        fn set(&self, _key: &str, _payload: &str) -> Result<(), StorageError> {
            Ok(())
        }
        fn remove(&self, _key: &str) -> Result<(), StorageError> {
            Ok(())
        }
    }

    /// Backend that reports quota exhaustion on write.
    struct QuotaBackend;
    impl StorageBackend for QuotaBackend {
        fn get(&self, _key: &str) -> Result<Option<String>, StorageError> {
            Ok(None)
        }
        fn set(&self, _key: &str, _payload: &str) -> Result<(), StorageError> {
            Err(StorageError::QuotaExceeded)
        }
        fn remove(&self, _key: &str) -> Result<(), StorageError> {
            Ok(())
        }
    }

    /// Backend that reports storage blocked (SecurityError parity).
    struct BlockedBackend;
    impl StorageBackend for BlockedBackend {
        fn get(&self, _key: &str) -> Result<Option<String>, StorageError> {
            Err(StorageError::Blocked)
        }
        fn set(&self, _key: &str, _payload: &str) -> Result<(), StorageError> {
            Err(StorageError::Blocked)
        }
        fn remove(&self, _key: &str) -> Result<(), StorageError> {
            Err(StorageError::Blocked)
        }
    }

    #[test]
    fn round_trip_save_reload_stats_clear() {
        let dir = temp_dir("roundtrip");
        let entries = vec![entry("entry-1", 1.5, true), entry("entry-2", -0.5, false)];

        JournalStore::open(&dir).save(&entries).unwrap();

        // Reload with a *new* store instance — persistence across instances.
        let reloaded = JournalStore::open(&dir).load().unwrap();
        assert_eq!(reloaded, entries);

        let stats = crate::validation::compute_journal_stats(&reloaded);
        assert_eq!(stats.total, 2);
        assert_eq!(stats.followed, 1);
        assert_eq!(stats.broke, 1);
        assert_eq!(stats.adherence_pct, 50);
        assert_eq!(stats.net_r, 1.0);
        assert_eq!(stats.net_r_display, "+1.0R");

        JournalStore::open(&dir).clear().unwrap();
        assert_eq!(JournalStore::open(&dir).load().unwrap().len(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_errors_without_wiping() {
        let dir = temp_dir("corrupt");
        JournalStore::open(&dir).save(&[entry("entry-1", 1.5, true)]).unwrap();

        // Simulate corruption on disk.
        let path = dir.join(format!("{JOURNAL_STORAGE_KEY}.json"));
        let garbage = b"{not-valid-json\x00\x01".to_vec();
        fs::write(&path, &garbage).unwrap();

        let err = JournalStore::open(&dir).load().unwrap_err();
        assert_eq!(err.code(), "STORAGE_CORRUPT");
        assert!(err.message().contains("corrupt"));

        // The corrupt bytes are still on disk — load did not wipe the file.
        assert_eq!(fs::read(&path).unwrap(), garbage);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn whitespace_only_content_is_corrupt() {
        let dir = temp_dir("whitespace");
        let path = dir.join(format!("{JOURNAL_STORAGE_KEY}.json"));
        fs::write(&path, "   \t\n ").unwrap();

        let err = JournalStore::open(&dir).load().unwrap_err();
        assert_eq!(err.code(), "STORAGE_CORRUPT");
        // Corrupt content is left untouched, not silently replaced by empty.
        assert_eq!(fs::read_to_string(&path).unwrap(), "   \t\n ");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_loads_empty() {
        let dir = temp_dir("missing");
        let loaded = JournalStore::open(&dir).load().unwrap();
        assert_eq!(loaded.len(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quota_exceeded_maps_to_storage_code() {
        let store = JournalStore::with_backend(Box::new(QuotaBackend));
        let err = store.save(&[entry("entry-1", 1.5, true)]).unwrap_err();
        assert_eq!(err.code(), "STORAGE_QUOTA_EXCEEDED");
        assert!(err.message().to_lowercase().contains("full"));
    }

    #[test]
    fn silent_drop_fails_read_back_verification() {
        let store = JournalStore::with_backend(Box::new(SilentDropBackend));
        let err = store.save(&[entry("entry-1", 1.5, true)]).unwrap_err();
        assert_eq!(err.code(), "STORAGE_VERIFY_FAILED");
        assert!(err.message().to_lowercase().contains("not confirmed") || err.message().to_lowercase().contains("did not confirm"));
    }

    #[test]
    fn blocked_storage_maps_to_storage_code() {
        let store = JournalStore::with_backend(Box::new(BlockedBackend));
        let err = store.load().unwrap_err();
        assert_eq!(err.code(), "STORAGE_BLOCKED");
    }

    #[test]
    fn merge_dedupes_by_id_newest_first() {
        let e1 = entry("e1", 1.0, true);
        let e2 = entry("e2", -1.0, false);
        let e1_updated = JournalEntry { r_value: 2.0, r_display: "+2.0R".into(), ..entry("e1", 1.0, true) };

        let merged = merge_journal_entry(&[e1.clone(), e2.clone()], e1_updated.clone());
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id, "e1");
        assert_eq!(merged[0].r_value, 2.0);
        assert_eq!(merged[1].id, "e2");

        let merged2 = merge_journal_entry(&merged, e2.clone());
        assert_eq!(merged2.len(), 2);
        assert_eq!(merged2[0].id, "e2");
        assert_eq!(merged2[1].id, "e1");
    }
}