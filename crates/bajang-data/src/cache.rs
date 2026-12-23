//! Local disk cache: JSON bar snapshots keyed by sanitized
//! `(symbol, timeframe)`, written atomically, read with TTL awareness.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::types::{Bar, DataError, Timeframe};

/// Process-wide counter so temp filenames are unique even across rapid
/// writes to the same key.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// File-backed bar cache rooted at a single directory.
#[derive(Debug, Clone)]
pub struct FileBarCache {
    dir: PathBuf,
}

/// Sanitize a symbol into a safe filename fragment: keep alphanumerics,
/// replace everything else with `_`. `GC=F` -> `GC_F`, `^TNX` -> `_TNX`.
fn sanitize_symbol(symbol: &str) -> String {
    let mut out = String::with_capacity(symbol.len());
    for c in symbol.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push('_');
    }
    out
}

fn cache_filename(symbol: &str, tf: Timeframe) -> String {
    format!("{}.{}.json", sanitize_symbol(symbol), tf.key())
}

fn now_unix_secs() -> Result<i64, DataError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .map_err(|e| DataError::CacheIo(format!("system clock before unix epoch: {e}")))
}

impl FileBarCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Full path of the cache file for a key.
    pub fn file_path(&self, symbol: &str, tf: Timeframe) -> PathBuf {
        self.dir.join(cache_filename(symbol, tf))
    }

    /// Atomically write a bar snapshot.
    ///
    /// Strategy: write to a unique sibling temp file (`create_new(true)` so
    /// no clobber), `sync_all`, then `rename` into place. On any error the
    /// temp file is removed (best-effort) and the error propagates.
    pub fn put(&self, symbol: &str, tf: Timeframe, bars: &[Bar]) -> Result<(), DataError> {
        fs::create_dir_all(&self.dir)
            .map_err(|e| DataError::CacheIo(format!("create cache dir {}: {e}", self.dir.display())))?;

        let final_path = self.file_path(symbol, tf);
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = self.dir.join(format!(
            ".{}.tmp-{}-{}",
            cache_filename(symbol, tf),
            std::process::id(),
            seq
        ));

        let result = self.write_atomic(&tmp_path, &final_path, bars);
        if result.is_err() {
            // Guarded cleanup: ignore missing-file errors.
            let _ = fs::remove_file(&tmp_path);
        }
        result
    }

    fn write_atomic(&self, tmp_path: &Path, final_path: &Path, bars: &[Bar]) -> Result<(), DataError> {
        let json = serde_json::to_string(bars)
            .map_err(|e| DataError::CacheIo(format!("serialize bars: {e}")))?;

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp_path)
            .map_err(|e| DataError::CacheIo(format!("create temp {}: {e}", tmp_path.display())))?;
        file.write_all(json.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.sync_all())
            .map_err(|e| {
                let _ = fs::remove_file(tmp_path);
                DataError::CacheIo(format!("write temp {}: {e}", tmp_path.display()))
            })?;
        drop(file);

        fs::rename(tmp_path, final_path).map_err(|e| {
            let _ = fs::remove_file(tmp_path);
            DataError::CacheIo(format!("rename to {}: {e}", final_path.display()))
        })
    }

    /// Read cached bars if present and fresher than `max_age_secs`.
    ///
    /// - missing file -> `Ok(None)`
    /// - expired (mtime older than `max_age_secs`) -> `Ok(None)`
    /// - unreadable/corrupt JSON -> `Err(DataError)` (never crashes, never
    ///   silently treats corrupt data as a cache miss)
    pub fn get(&self, symbol: &str, tf: Timeframe, max_age_secs: i64) -> Result<Option<Vec<Bar>>, DataError> {
        let path = self.file_path(symbol, tf);
        if !path.exists() {
            return Ok(None);
        }

        let meta = fs::metadata(&path)
            .map_err(|e| DataError::CacheIo(format!("stat {}: {e}", path.display())))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .ok_or_else(|| DataError::CacheIo(format!("unreadable mtime for {}", path.display())))?;
        let now = now_unix_secs()?;
        if now.saturating_sub(mtime) > max_age_secs {
            return Ok(None); // expired
        }

        let mut file = File::open(&path)
            .map_err(|e| DataError::CacheIo(format!("open {}: {e}", path.display())))?;
        let mut raw = String::new();
        file.read_to_string(&mut raw)
            .map_err(|e| DataError::CacheIo(format!("read {}: {e}", path.display())))?;
        let bars: Vec<Bar> = serde_json::from_str(&raw)
            .map_err(|e| DataError::CacheIo(format!("corrupt cache {}: {e}", path.display())))?;
        Ok(Some(bars))
    }

    /// Remove a cached snapshot. Missing file is not an error.
    pub fn remove(&self, symbol: &str, tf: Timeframe) -> Result<(), DataError> {
        match fs::remove_file(self.file_path(symbol, tf)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(DataError::CacheIo(format!("remove cache file: {e}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bars() -> Vec<Bar> {
        vec![
            Bar { timestamp: 1000, open: 1.0, high: 2.0, low: 0.5, close: 1.5, volume: 10.0 },
            Bar { timestamp: 2000, open: 1.5, high: 2.5, low: 1.0, close: 2.0, volume: 20.0 },
        ]
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bajang-data-test-{}-{}-{}",
            tag,
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn round_trip_preserves_bars() {
        let dir = temp_dir("roundtrip");
        let cache = FileBarCache::new(&dir);
        let bars = sample_bars();
        cache.put("GC=F", Timeframe::H1, &bars).unwrap();

        let loaded = cache.get("GC=F", Timeframe::H1, 3600).unwrap().unwrap();
        assert_eq!(loaded, bars);
        // cache file lives at the sanitized key path
        assert!(cache.file_path("GC=F", Timeframe::H1).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_key_is_none() {
        let dir = temp_dir("missing");
        let cache = FileBarCache::new(&dir);
        assert_eq!(cache.get("NOPE", Timeframe::M5, 60).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn expired_entry_is_none() {
        let dir = temp_dir("expiry");
        let cache = FileBarCache::new(&dir);
        cache.put("XAUUSD=X", Timeframe::D1, &sample_bars()).unwrap();
        // Backdate the file mtime by an hour via a second write with old mtime:
        // simplest deterministic route — rewrite with max_age 0 and sleep 1s.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(cache.get("XAUUSD=X", Timeframe::D1, 0).unwrap(), None);
        // ...but a generous TTL still sees it
        assert!(cache.get("XAUUSD=X", Timeframe::D1, 86400).unwrap().is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_cache_is_error_not_panic() {
        let dir = temp_dir("corrupt");
        let cache = FileBarCache::new(&dir);
        fs::write(cache.file_path("^TNX", Timeframe::M15), b"{not json").unwrap();
        let err = cache.get("^TNX", Timeframe::M15, 3600).unwrap_err();
        assert!(matches!(err, DataError::CacheIo(_)), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sanitization_is_safe_and_distinct() {
        assert_eq!(sanitize_symbol("GC=F"), "GC_F");
        assert_eq!(sanitize_symbol("^TNX"), "_TNX");
        assert_eq!(sanitize_symbol("BRK/B"), "BRK_B");
        assert_eq!(sanitize_symbol("../../etc/passwd"), "______etc_passwd");
        assert_eq!(sanitize_symbol(""), "_");
        // sanitization is lossy by design (`=` and `-` both map to `_`)
        assert_eq!(sanitize_symbol("GC=F"), sanitize_symbol("GC-F"));
        // but distinct symbols with distinct fragments do not collide on disk
        let dir = temp_dir("sanitize");
        let cache = FileBarCache::new(&dir);
        let a = cache.file_path("GC=F", Timeframe::H1);
        let b = cache.file_path("GC=F2", Timeframe::H1);
        assert_ne!(a, b);
        let c = cache.file_path("GC=F", Timeframe::D1);
        assert_ne!(a, c); // timeframe is part of the key
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn put_creates_nested_dirs_and_leaves_no_temp_files() {
        let dir = temp_dir("nested");
        let nested = dir.join("a").join("b");
        let cache = FileBarCache::new(&nested);
        cache.put("ES=F", Timeframe::M5, &sample_bars()).unwrap();
        assert!(cache.get("ES=F", Timeframe::M5, 3600).unwrap().is_some());
        let leftovers: Vec<_> = fs::read_dir(&nested)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
