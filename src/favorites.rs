//! Local favorites store (persisted under the user config directory).

use crate::error::{Error, Result};
use crate::parse::SearchResult;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A favorited track (stable by video id).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Favorite {
    pub video_id: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    /// Unix timestamp (seconds) when favorited.
    #[serde(default)]
    pub added_at: u64,
}

impl Favorite {
    pub fn from_search_result(r: &SearchResult) -> Option<Self> {
        let video_id = r.playable_id()?.to_string();
        Some(Self {
            video_id,
            title: r.title.clone(),
            artists: r.artists.clone(),
            added_at: now_secs(),
        })
    }

    pub fn artists_display(&self) -> String {
        if self.artists.is_empty() {
            "—".into()
        } else {
            self.artists.join(", ")
        }
    }

    /// Convert to a [`SearchResult`] so the TUI list can reuse play logic.
    pub fn to_search_result(&self) -> SearchResult {
        SearchResult {
            title: self.title.clone(),
            video_id: Some(self.video_id.clone()),
            artists: self.artists.clone(),
            result_type: "favorite".into(),
            browse_id: None,
            category: Some("favorites".into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct FavoritesFile {
    /// video_id → favorite
    items: HashMap<String, Favorite>,
}

/// Disk-backed favorites list.
#[derive(Debug, Clone)]
pub struct FavoritesStore {
    path: PathBuf,
    data: FavoritesFile,
}

impl FavoritesStore {
    /// Load favorites from `path`, or start empty if missing/corrupt.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let data = Self::read_file(&path).unwrap_or_default();
        Self { path, data }
    }

    pub fn contains(&self, video_id: &str) -> bool {
        self.data.items.contains_key(video_id)
    }

    pub fn len(&self) -> usize {
        self.data.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.items.is_empty()
    }

    /// Favorites newest-first.
    pub fn list(&self) -> Vec<Favorite> {
        let mut items: Vec<_> = self.data.items.values().cloned().collect();
        items.sort_by(|a, b| b.added_at.cmp(&a.added_at).then(a.title.cmp(&b.title)));
        items
    }

    /// As playable search results (newest first).
    pub fn as_search_results(&self) -> Vec<SearchResult> {
        self.list().into_iter().map(|f| f.to_search_result()).collect()
    }

    /// Add or replace a favorite. Returns true if newly added.
    pub fn add(&mut self, fav: Favorite) -> Result<bool> {
        let is_new = !self.data.items.contains_key(&fav.video_id);
        self.data.items.insert(fav.video_id.clone(), fav);
        self.save()?;
        Ok(is_new)
    }

    /// Remove by video id. Returns true if it was present.
    pub fn remove(&mut self, video_id: &str) -> Result<bool> {
        let removed = self.data.items.remove(video_id).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// Toggle favorite from a search result. Returns `(is_now_favorite, title)`.
    pub fn toggle_from_result(&mut self, r: &SearchResult) -> Result<(bool, String)> {
        let Some(id) = r.playable_id() else {
            return Err(Error::Message("item has no playable id".into()));
        };
        let title = r.title.clone();
        if self.contains(id) {
            self.remove(id)?;
            Ok((false, title))
        } else {
            let fav = Favorite::from_search_result(r)
                .ok_or_else(|| Error::Message("item has no playable id".into()))?;
            self.add(fav)?;
            Ok((true, title))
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
            Error::Config(format!(
                "failed to write favorites {}: {e}",
                self.path.display()
            ))
        })?;
        Ok(())
    }

    fn read_file(path: &Path) -> Option<FavoritesFile> {
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

fn now_secs() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn result(title: &str, id: &str) -> SearchResult {
        SearchResult {
            title: title.into(),
            video_id: Some(id.into()),
            artists: vec!["A".into()],
            result_type: "song".into(),
            browse_id: None,
            category: None,
        }
    }

    #[test]
    fn toggle_add_and_remove() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("favorites.json");
        let mut store = FavoritesStore::load(&path);

        let (on, _) = store.toggle_from_result(&result("Song", "vid1")).unwrap();
        assert!(on);
        assert!(store.contains("vid1"));
        assert_eq!(store.len(), 1);

        let (off, _) = store.toggle_from_result(&result("Song", "vid1")).unwrap();
        assert!(!off);
        assert!(!store.contains("vid1"));

        let reloaded = FavoritesStore::load(&path);
        assert!(reloaded.is_empty());
    }

    #[test]
    fn list_newest_first() {
        let dir = tempdir().unwrap();
        let mut store = FavoritesStore::load(dir.path().join("f.json"));
        store
            .add(Favorite {
                video_id: "a".into(),
                title: "Old".into(),
                artists: vec![],
                added_at: 1,
            })
            .unwrap();
        store
            .add(Favorite {
                video_id: "b".into(),
                title: "New".into(),
                artists: vec![],
                added_at: 99,
            })
            .unwrap();
        let list = store.list();
        assert_eq!(list[0].video_id, "b");
        assert_eq!(list[1].video_id, "a");
    }
}
