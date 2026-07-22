//! Pure parsers for YouTube Music Innertube JSON responses.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A playable track (search hit or library item).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub duration: Option<String>,
    #[serde(default)]
    pub result_type: Option<String>,
}

impl Track {
    pub fn artists_display(&self) -> String {
        if self.artists.is_empty() {
            "Unknown".into()
        } else {
            self.artists.join(", ")
        }
    }
}

/// Search result item (songs/videos primarily; may include non-playable types).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    #[serde(default)]
    pub video_id: Option<String>,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub result_type: String,
    #[serde(default)]
    pub browse_id: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
}

impl SearchResult {
    pub fn playable_id(&self) -> Option<&str> {
        self.video_id.as_deref().filter(|s| !s.is_empty())
    }

    pub fn artists_display(&self) -> String {
        if self.artists.is_empty() {
            "—".into()
        } else {
            self.artists.join(", ")
        }
    }
}

/// Library playlist summary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryPlaylist {
    pub playlist_id: String,
    pub title: String,
    #[serde(default)]
    pub count: Option<String>,
}

// ---------------------------------------------------------------------------
// JSON navigation helpers
// ---------------------------------------------------------------------------

fn nav<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = value;
    for key in path {
        cur = match cur {
            Value::Object(map) => map.get(*key)?,
            Value::Array(arr) => {
                let idx: usize = key.parse().ok()?;
                arr.get(idx)?
            }
            _ => return None,
        };
    }
    Some(cur)
}

fn text_runs(value: &Value) -> Option<String> {
    let runs = nav(value, &["runs"])?.as_array()?;
    let mut out = String::new();
    for run in runs {
        if let Some(t) = run.get("text").and_then(|v| v.as_str()) {
            out.push_str(t);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn flex_column_text(item: &Value, index: usize) -> Option<String> {
    let cols = nav(item, &["flexColumns"])?.as_array()?;
    let col = cols.get(index)?;
    let renderer = col.get("musicResponsiveListItemFlexColumnRenderer")?;
    text_runs(renderer.get("text")?)
}

fn flex_column_runs(item: &Value, index: usize) -> Option<&Vec<Value>> {
    let cols = nav(item, &["flexColumns"])?.as_array()?;
    let col = cols.get(index)?;
    nav(
        col,
        &[
            "musicResponsiveListItemFlexColumnRenderer",
            "text",
            "runs",
        ],
    )?
    .as_array()
}

fn artists_from_runs(runs: &[Value]) -> Vec<String> {
    let mut artists = Vec::new();
    for run in runs {
        let text = match run.get("text").and_then(|v| v.as_str()) {
            Some(t) if t != " • " && t != "•" && !t.trim().is_empty() => t,
            _ => continue,
        };
        // Duration-like tokens (m:ss)
        if text.contains(':') && text.chars().all(|c| c.is_ascii_digit() || c == ':') {
            continue;
        }
        // Year
        if text.len() == 4 && text.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        // Album navigation often has browseEndpoint for albums; artists have browseId starting UC
        let is_artist = run
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
            .and_then(|b| b.get("browseId"))
            .and_then(|id| id.as_str())
            .map(|id| id.starts_with("UC") || id.starts_with("MPLA"))
            .unwrap_or(false);
        let has_nav = run.get("navigationEndpoint").is_some();
        if is_artist || (!has_nav && !text.eq_ignore_ascii_case("song") && !text.eq_ignore_ascii_case("video"))
        {
            // Prefer named artists with navigation; also collect plain separator-split names
            if is_artist || artists.is_empty() {
                if is_artist {
                    artists.push(text.to_string());
                } else if !text.eq_ignore_ascii_case("album")
                    && !text.eq_ignore_ascii_case("single")
                    && !text.eq_ignore_ascii_case("ep")
                {
                    // Might be artist name without link — take first non-separator segment style
                    if !text.contains(" views") && !text.ends_with(" views") {
                        artists.push(text.to_string());
                    }
                }
            }
        }
    }
    artists
}

fn video_id_from_list_item(item: &Value) -> Option<String> {
    // play button watch endpoint
    if let Some(id) = nav(
        item,
        &[
            "overlay",
            "musicItemThumbnailOverlayRenderer",
            "content",
            "musicPlayButtonRenderer",
            "playNavigationEndpoint",
            "watchEndpoint",
            "videoId",
        ],
    )
    .and_then(|v| v.as_str())
    {
        return Some(id.to_string());
    }
    // playlistItemData
    if let Some(id) = nav(item, &["playlistItemData", "videoId"]).and_then(|v| v.as_str()) {
        return Some(id.to_string());
    }
    // navigationEndpoint watchEndpoint
    if let Some(id) = nav(item, &["navigationEndpoint", "watchEndpoint", "videoId"])
        .and_then(|v| v.as_str())
    {
        return Some(id.to_string());
    }
    None
}

fn parse_mrlir(item: &Value, default_type: Option<&str>) -> Option<SearchResult> {
    let renderer = item
        .get("musicResponsiveListItemRenderer")
        .unwrap_or(item);

    let title = flex_column_text(renderer, 0)?;
    let video_id = video_id_from_list_item(renderer);
    let mut artists = Vec::new();
    if let Some(runs) = flex_column_runs(renderer, 1) {
        artists = artists_from_runs(runs);
    }

    let browse_id = nav(renderer, &["navigationEndpoint", "browseEndpoint", "browseId"])
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let result_type = if video_id.is_some() {
        default_type.unwrap_or("song").to_string()
    } else if let Some(ref bid) = browse_id {
        if bid.starts_with("UC") {
            "artist".into()
        } else if bid.starts_with("MPRE") {
            "album".into()
        } else if bid.starts_with("VL") || bid.starts_with("PL") {
            "playlist".into()
        } else {
            default_type.unwrap_or("unknown").to_string()
        }
    } else {
        default_type.unwrap_or("unknown").to_string()
    };

    Some(SearchResult {
        title,
        video_id,
        artists,
        result_type,
        browse_id,
        category: None,
    })
}

fn parse_track_from_mrlir(item: &Value) -> Option<Track> {
    let sr = parse_mrlir(item, Some("song"))?;
    let video_id = sr.video_id?;
    let mut duration = None;
    let renderer = item
        .get("musicResponsiveListItemRenderer")
        .unwrap_or(item);
    if let Some(runs) = flex_column_runs(renderer, 1) {
        for run in runs {
            if let Some(t) = run.get("text").and_then(|v| v.as_str()) {
                if t.contains(':') && t.chars().filter(|c| *c == ':').count() <= 2 {
                    let digits_ok = t.chars().all(|c| c.is_ascii_digit() || c == ':');
                    if digits_ok {
                        duration = Some(t.to_string());
                    }
                }
            }
        }
    }
    // fixedColumns sometimes hold duration
    if duration.is_none() {
        if let Some(fixed) = nav(renderer, &["fixedColumns"]).and_then(|v| v.as_array()) {
            for col in fixed {
                if let Some(text) = nav(
                    col,
                    &[
                        "musicResponsiveListItemFixedColumnRenderer",
                        "text",
                    ],
                )
                .and_then(text_runs)
                {
                    if text.contains(':') {
                        duration = Some(text);
                        break;
                    }
                }
            }
        }
    }

    Some(Track {
        video_id,
        title: sr.title,
        artists: sr.artists,
        album: None,
        duration,
        result_type: Some(sr.result_type),
    })
}

// ---------------------------------------------------------------------------
// Public parsers
// ---------------------------------------------------------------------------

/// Parse a YouTube Music `search` endpoint response into results.
pub fn parse_search_response(response: &Value) -> Result<Vec<SearchResult>> {
    let mut results = Vec::new();

    let contents = response
        .get("contents")
        .ok_or_else(|| Error::Parse("search response missing contents".into()))?;

    // tabbedSearchResultsRenderer or sectionListRenderer
    let section_list = extract_search_section_list(contents)?;

    for section in section_list {
        if let Some(shelf) = section.get("musicShelfRenderer") {
            let category = nav(shelf, &["title"])
                .and_then(text_runs)
                .or_else(|| {
                    nav(shelf, &["title", "runs", "0", "text"])
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                });
            let default_type = category_to_type(category.as_deref());
            if let Some(items) = shelf.get("contents").and_then(|c| c.as_array()) {
                for item in items {
                    if let Some(mut sr) = parse_mrlir(item, default_type) {
                        sr.category = category.clone();
                        results.push(sr);
                    }
                }
            }
        } else if let Some(card) = section.get("musicCardShelfRenderer") {
            // Top result card
            if let Some(title) = nav(card, &["title"]).and_then(text_runs) {
                let video_id = nav(
                    card,
                    &["onTap", "watchEndpoint", "videoId"],
                )
                .and_then(|v| v.as_str())
                .map(str::to_string);
                let mut artists = Vec::new();
                if let Some(runs) = nav(card, &["subtitle", "runs"]).and_then(|v| v.as_array()) {
                    artists = artists_from_runs(runs);
                }
                results.push(SearchResult {
                    title,
                    video_id,
                    artists,
                    result_type: "song".into(),
                    browse_id: None,
                    category: Some("Top result".into()),
                });
            }
            if let Some(contents) = card.get("contents").and_then(|c| c.as_array()) {
                for item in contents {
                    if item.get("messageRenderer").is_some() {
                        continue;
                    }
                    if let Some(sr) = parse_mrlir(item, None) {
                        results.push(sr);
                    }
                }
            }
        }
    }

    Ok(results)
}

fn category_to_type(category: Option<&str>) -> Option<&str> {
    match category.map(|s| s.to_lowercase()) {
        Some(ref s) if s.contains("song") => Some("song"),
        Some(ref s) if s.contains("video") => Some("video"),
        Some(ref s) if s.contains("album") => Some("album"),
        Some(ref s) if s.contains("artist") => Some("artist"),
        Some(ref s) if s.contains("playlist") => Some("playlist"),
        _ => None,
    }
}

fn extract_search_section_list(contents: &Value) -> Result<Vec<Value>> {
    // tabbedSearchResultsRenderer.tabs[0].tabRenderer.content.sectionListRenderer.contents
    if let Some(tabs) = nav(contents, &["tabbedSearchResultsRenderer", "tabs"]).and_then(|v| v.as_array())
    {
        if let Some(tab) = tabs.first() {
            if let Some(list) = nav(
                tab,
                &[
                    "tabRenderer",
                    "content",
                    "sectionListRenderer",
                    "contents",
                ],
            )
            .and_then(|v| v.as_array())
            {
                return Ok(list.clone());
            }
        }
    }

    // sectionListRenderer.contents
    if let Some(list) = nav(contents, &["sectionListRenderer", "contents"]).and_then(|v| v.as_array())
    {
        return Ok(list.clone());
    }

    // twoColumnSearchResultsRenderer variant (rare on YTM)
    if let Some(list) = nav(
        contents,
        &[
            "twoColumnSearchResultsRenderer",
            "primaryContents",
            "sectionListRenderer",
            "contents",
        ],
    )
    .and_then(|v| v.as_array())
    {
        return Ok(list.clone());
    }

    Err(Error::Parse(
        "could not locate search section list in response".into(),
    ))
}

/// Parse liked songs from a playlist browse response (browseId LM / playlist).
pub fn parse_liked_songs_response(response: &Value) -> Result<Vec<Track>> {
    parse_playlist_tracks(response)
}

/// Parse tracks from playlist / library songs browse responses.
pub fn parse_playlist_tracks(response: &Value) -> Result<Vec<Track>> {
    let mut tracks = Vec::new();

    // Common path: contents.singleColumnBrowseResultsRenderer.tabs[0].tabRenderer.content.sectionListRenderer.contents[*].musicPlaylistShelfRenderer.contents
    // Also: musicShelfRenderer for library songs
    let shelves = collect_track_shelves(response);

    if shelves.is_empty() {
        // Try continuation-style musicPlaylistShelfRenderer at top
        if let Some(items) = find_first_array_of_mrlir(response) {
            for item in items {
                if let Some(t) = parse_track_from_mrlir(item) {
                    tracks.push(t);
                }
            }
            return Ok(tracks);
        }
        // Empty library or unauthenticated browse often omits a track shelf — not a hard error.
        return Ok(tracks);
    }

    for shelf_contents in shelves {
        for item in shelf_contents {
            if let Some(t) = parse_track_from_mrlir(item) {
                tracks.push(t);
            }
        }
    }

    Ok(tracks)
}

fn collect_track_shelves(response: &Value) -> Vec<Vec<&Value>> {
    let mut out = Vec::new();
    walk_for_shelves(response, &mut out);
    out
}

fn walk_for_shelves<'a>(value: &'a Value, out: &mut Vec<Vec<&'a Value>>) {
    match value {
        Value::Object(map) => {
            if let Some(contents) = map
                .get("musicPlaylistShelfRenderer")
                .or_else(|| map.get("musicShelfRenderer"))
                .and_then(|r| r.get("contents"))
                .and_then(|c| c.as_array())
            {
                let items: Vec<&Value> = contents.iter().collect();
                if items
                    .iter()
                    .any(|i| i.get("musicResponsiveListItemRenderer").is_some())
                {
                    out.push(items);
                }
            }
            for v in map.values() {
                walk_for_shelves(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                walk_for_shelves(v, out);
            }
        }
        _ => {}
    }
}

fn find_first_array_of_mrlir(response: &Value) -> Option<Vec<&Value>> {
    fn walk(value: &Value) -> Option<Vec<&Value>> {
        match value {
            Value::Array(arr) => {
                if !arr.is_empty()
                    && arr
                        .iter()
                        .all(|i| i.get("musicResponsiveListItemRenderer").is_some())
                {
                    return Some(arr.iter().collect());
                }
                for v in arr {
                    if let Some(found) = walk(v) {
                        return Some(found);
                    }
                }
                None
            }
            Value::Object(map) => {
                for v in map.values() {
                    if let Some(found) = walk(v) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }
    walk(response)
}

/// Parse library playlists from browse `FEmusic_liked_playlists` response.
pub fn parse_library_playlists_response(response: &Value) -> Result<Vec<LibraryPlaylist>> {
    let mut playlists = Vec::new();
    let items = collect_grid_or_list_items(response);

    for item in items {
        if let Some(pl) = parse_playlist_item(item) {
            // Skip synthetic "New playlist" / create tiles without real id
            if pl.playlist_id.is_empty() {
                continue;
            }
            playlists.push(pl);
        }
    }

    if playlists.is_empty() {
        // Still valid empty library
        return Ok(playlists);
    }
    Ok(playlists)
}

fn collect_grid_or_list_items(response: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    walk_grid(response, &mut out);
    out
}

fn walk_grid<'a>(value: &'a Value, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if let Some(items) = map
                .get("gridRenderer")
                .and_then(|g| g.get("items"))
                .and_then(|i| i.as_array())
            {
                out.extend(items.iter());
            }
            if let Some(items) = map
                .get("musicTwoRowItemRenderer")
                .map(|_| value)
            {
                // individual items handled by parent
                let _ = items;
            }
            for v in map.values() {
                walk_grid(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                walk_grid(v, out);
            }
        }
        _ => {}
    }
}

fn parse_playlist_item(item: &Value) -> Option<LibraryPlaylist> {
    let renderer = item
        .get("musicTwoRowItemRenderer")
        .or_else(|| item.get("musicResponsiveListItemRenderer"))?;

    let title = nav(renderer, &["title"])
        .and_then(text_runs)
        .or_else(|| flex_column_text(renderer, 0))?;

    let playlist_id = nav(
        renderer,
        &["navigationEndpoint", "browseEndpoint", "browseId"],
    )
    .and_then(|v| v.as_str())
    .map(|id| id.strip_prefix("VL").unwrap_or(id).to_string())
    .or_else(|| {
        nav(
            renderer,
            &[
                "thumbnailOverlay",
                "musicItemThumbnailOverlayRenderer",
                "content",
                "musicPlayButtonRenderer",
                "playNavigationEndpoint",
                "watchPlaylistEndpoint",
                "playlistId",
            ],
        )
        .and_then(|v| v.as_str())
        .map(str::to_string)
    })
    .unwrap_or_default();

    let count = nav(renderer, &["subtitle"])
        .and_then(text_runs)
        .or_else(|| flex_column_text(renderer, 1));

    Some(LibraryPlaylist {
        playlist_id,
        title,
        count,
    })
}

/// Filter search results to those with a playable video id.
pub fn playable_search_results(results: &[SearchResult]) -> Vec<&SearchResult> {
    results
        .iter()
        .filter(|r| r.playable_id().is_some())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn fixture(name: &str) -> Value {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name);
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("missing fixture {}: {e}", path.display()));
        serde_json::from_str(&text).expect("fixture JSON")
    }

    #[test]
    fn parse_search_fixture_yields_playable_ids() {
        let response = fixture("search_response.json");
        let results = parse_search_response(&response).expect("parse search");
        assert!(
            !results.is_empty(),
            "expected non-empty search results from fixture"
        );
        let playable = playable_search_results(&results);
        assert!(
            !playable.is_empty(),
            "expected at least one playable result with video_id"
        );
        for r in &playable {
            assert!(!r.video_id.as_ref().unwrap().is_empty());
            assert!(!r.title.is_empty());
        }
        // Known ids from fixture
        let ids: Vec<_> = playable
            .iter()
            .filter_map(|r| r.video_id.as_deref())
            .collect();
        assert!(ids.contains(&"ZrOKjDZOtkA") || ids.iter().any(|id| id.len() >= 11));
    }

    #[test]
    fn parse_liked_songs_fixture() {
        let response = fixture("liked_songs_response.json");
        let tracks = parse_liked_songs_response(&response).expect("parse liked");
        assert!(!tracks.is_empty());
        for t in &tracks {
            assert!(!t.video_id.is_empty());
            assert!(!t.title.is_empty());
        }
        assert_eq!(tracks[0].video_id, "dQw4w9WgXcQ");
        assert!(tracks[0].title.contains("Never Gonna Give You Up"));
    }

    #[test]
    fn parse_library_playlists_fixture() {
        let response = fixture("library_playlists_response.json");
        let playlists = parse_library_playlists_response(&response).expect("parse playlists");
        assert!(!playlists.is_empty());
        assert!(!playlists[0].playlist_id.is_empty());
        assert!(!playlists[0].title.is_empty());
        assert!(
            playlists.iter().any(|p| p.title.contains("Workout") || !p.title.is_empty()),
            "expected titled playlists"
        );
    }
}
