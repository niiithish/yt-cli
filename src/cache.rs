//! Disk-backed search result cache with TTL.

use crate::error::{Error, Result};
use crate::parse::SearchResult;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default time-to-live for cached search results (1 hour).
pub const DEFAULT_TTL_SECS: u64 = 60 * 60;

/// Soft cap on number of query entries kept on disk.
const MAX_ENTRIES: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    results: Vec<SearchResult>,
    /// Unix timestamp (seconds) when the entry was stored.
    cached_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct CacheFile {
    entries: HashMap<String, CacheEntry>,
}

/// Search result cache keyed by filter + normalized query.
#[derive(Debug, Clone)]
pub struct SearchCache {
    path: PathBuf,
    ttl: Duration,
    data: CacheFile,
}

impl SearchCache {
    /// Load cache from `path`, or start empty if missing/corrupt.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let data = Self::read_file(&path).unwrap_or_default();
        Self {
            path,
            ttl: Duration::from_secs(DEFAULT_TTL_SECS),
            data,
        }
    }

    /// Load with a custom TTL (useful for tests).
    pub fn load_with_ttl(path: impl Into<PathBuf>, ttl: Duration) -> Self {
        let mut cache = Self::load(path);
        cache.ttl = ttl;
        cache
    }

    /// Build the cache key for a query + optional filter.
    pub fn key(query: &str, filter: Option<&str>) -> String {
        let q = query.trim().to_lowercase();
        let f = filter.unwrap_or("").trim().to_lowercase();
        format!("{f}\0{q}")
    }

    /// Return cached results if present and not expired.
    pub fn get(&self, query: &str, filter: Option<&str>) -> Option<Vec<SearchResult>> {
        let key = Self::key(query, filter);
        let entry = self.data.entries.get(&key)?;
        if self.is_expired(entry) {
            return None;
        }
        Some(entry.results.clone())
    }

    /// Store results for a query and persist to disk.
    pub fn put(&mut self, query: &str, filter: Option<&str>, results: Vec<SearchResult>) -> Result<()> {
        let key = Self::key(query, filter);
        self.data.entries.insert(
            key,
            CacheEntry {
                results,
                cached_at: now_secs(),
            },
        );
        self.evict_if_needed();
        self.save()
    }

    /// Number of entries currently held (including expired until next save/evict).
    pub fn len(&self) -> usize {
        self.data.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.entries.is_empty()
    }

    fn is_expired(&self, entry: &CacheEntry) -> bool {
        let age = now_secs().saturating_sub(entry.cached_at);
        age >= self.ttl.as_secs()
    }

    fn evict_if_needed(&mut self) {
        // Drop expired first.
        let ttl = self.ttl.as_secs();
        let now = now_secs();
        self.data
            .entries
            .retain(|_, e| now.saturating_sub(e.cached_at) < ttl);

        if self.data.entries.len() <= MAX_ENTRIES {
            return;
        }
        // Drop oldest until under cap.
        let mut keys: Vec<(String, u64)> = self
            .data
            .entries
            .iter()
            .map(|(k, e)| (k.clone(), e.cached_at))
            .collect();
        keys.sort_by_key(|(_, t)| *t);
        let drop_n = self.data.entries.len() - MAX_ENTRIES;
        for (k, _) in keys.into_iter().take(drop_n) {
            self.data.entries.remove(&k);
        }
    }

    fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                Error::Config(format!("failed to create {}: {e}", parent.display()))
            })?;
        }
        let json = serde_json::to_string_pretty(&self.data)?;
        std::fs::write(&self.path, json).map_err(|e| {
            Error::Config(format!("failed to write cache {}: {e}", self.path.display()))
        })?;
        Ok(())
    }

    fn read_file(path: &Path) -> Option<CacheFile> {
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::SearchResult;
    use tempfile::tempdir;

    fn sample(title: &str, id: &str) -> SearchResult {
        SearchResult {
            title: title.into(),
            video_id: Some(id.into()),
            artists: vec!["Artist".into()],
            result_type: "song".into(),
            browse_id: None,
            category: None,
        }
    }

    #[test]
    fn put_and_get_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("cache.json");
        let mut cache = SearchCache::load(&path);
        cache
            .put("Wonderwall", Some("songs"), vec![sample("Wonderwall", "abc")])
            .unwrap();

        let hit = cache.get("wonderwall", Some("songs")).unwrap();
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].title, "Wonderwall");

        // Reload from disk
        let reloaded = SearchCache::load(&path);
        assert!(reloaded.get("Wonderwall", Some("songs")).is_some());
    }

    #[test]
    fn expired_entries_miss() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("cache.json");
        let mut cache = SearchCache::load_with_ttl(&path, Duration::from_secs(0));
        // ttl 0 means anything with age >= 0 is expired after put (age will be 0, age >= 0)
        // Wait — age 0 >= 0 is true, so get immediately expires. Use ttl of 0 carefully.
        cache
            .put("q", None, vec![sample("T", "id1")])
            .unwrap();
        // With TTL of 0 seconds, entry is always expired.
        assert!(cache.get("q", None).is_none());
    }

    #[test]
    fn key_normalizes_case_and_whitespace() {
        assert_eq!(
            SearchCache::key("  Foo Bar  ", Some("Songs")),
            SearchCache::key("foo bar", Some("songs"))
        );
    }
}
