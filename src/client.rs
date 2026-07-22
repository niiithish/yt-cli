//! YouTube Music Innertube HTTP client.

use crate::auth::Credentials;
use crate::error::{Error, Result};
use crate::parse::{
    parse_library_playlists_response, parse_liked_songs_response, parse_search_response,
    LibraryPlaylist, SearchResult, Track,
};
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE, COOKIE, USER_AGENT};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

const YTM_BASE: &str = "https://music.youtube.com/youtubei/v1/";
const YTM_ORIGIN: &str = "https://music.youtube.com";
const DEFAULT_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0";
/// Public API key used by the web client (same as ytmusicapi).
const YTM_API_KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX30";

/// Client for YouTube Music Innertube endpoints.
pub struct YtmClient {
    http: Client,
    credentials: Option<Credentials>,
}

impl YtmClient {
    /// Unauthenticated client (public search works).
    pub fn anonymous() -> Result<Self> {
        Ok(Self {
            http: build_http_client()?,
            credentials: None,
        })
    }

    /// Authenticated client.
    pub fn with_credentials(credentials: Credentials) -> Result<Self> {
        Ok(Self {
            http: build_http_client()?,
            credentials: Some(credentials),
        })
    }

    pub fn is_authenticated(&self) -> bool {
        self.credentials
            .as_ref()
            .map(|c| c.is_usable())
            .unwrap_or(false)
    }

    /// Search the public (or authenticated) catalog.
    pub fn search(&self, query: &str, filter: Option<&str>) -> Result<Vec<SearchResult>> {
        let mut body = self.base_body();
        body["query"] = json!(query);
        if let Some(f) = filter {
            if let Some(params) = search_params(f) {
                body["params"] = json!(params);
            }
        }
        let response = self.post("search", body)?;
        parse_search_response(&response)
    }

    /// Liked songs playlist (`LM`).
    pub fn liked_songs(&self, limit: usize) -> Result<Vec<Track>> {
        self.require_auth()?;
        // Browse liked music playlist
        let mut body = self.base_body();
        body["browseId"] = json!("VLLM");
        // Some clients use playlistId LM with browse
        let response = self.post("browse", body).or_else(|_| {
            let mut body = self.base_body();
            body["browseId"] = json!("LM");
            self.post("browse", body)
        })?;
        let mut tracks = parse_liked_songs_response(&response)?;
        if tracks.len() > limit {
            tracks.truncate(limit);
        }
        Ok(tracks)
    }

    /// Library songs (songs added to library, not necessarily liked).
    pub fn library_songs(&self, limit: usize) -> Result<Vec<Track>> {
        self.require_auth()?;
        let mut body = self.base_body();
        body["browseId"] = json!("FEmusic_liked_videos");
        let response = self.post("browse", body)?;
        let mut tracks = parse_liked_songs_response(&response)?;
        if tracks.len() > limit {
            tracks.truncate(limit);
        }
        Ok(tracks)
    }

    /// Library playlists.
    pub fn library_playlists(&self, limit: usize) -> Result<Vec<LibraryPlaylist>> {
        self.require_auth()?;
        let mut body = self.base_body();
        body["browseId"] = json!("FEmusic_liked_playlists");
        let response = self.post("browse", body)?;
        let mut playlists = parse_library_playlists_response(&response)?;
        if playlists.len() > limit {
            playlists.truncate(limit);
        }
        Ok(playlists)
    }

    fn require_auth(&self) -> Result<()> {
        if self.is_authenticated() {
            Ok(())
        } else {
            Err(Error::NotAuthenticated)
        }
    }

    fn base_body(&self) -> Value {
        let version = client_version();
        json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": version,
                    "hl": "en",
                    "gl": "US"
                },
                "user": {}
            }
        })
    }

    fn post(&self, endpoint: &str, body: Value) -> Result<Value> {
        let url = format!("{YTM_BASE}{endpoint}?alt=json&key={YTM_API_KEY}");
        let headers = self.build_headers()?;
        let response = self
            .http
            .post(&url)
            .headers(headers)
            .json(&body)
            .send()
            .map_err(Error::Http)?;

        let status = response.status().as_u16();
        let text = response.text().map_err(Error::Http)?;
        if status >= 400 {
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .map(str::to_string)
                })
                .unwrap_or(text);
            return Err(Error::Api { status, message });
        }
        serde_json::from_str(&text).map_err(Error::Json)
    }

    fn build_headers(&self) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            HeaderName::from_static("origin"),
            HeaderValue::from_static(YTM_ORIGIN),
        );
        headers.insert(
            HeaderName::from_static("x-origin"),
            HeaderValue::from_static(YTM_ORIGIN),
        );
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(
                self.credentials
                    .as_ref()
                    .and_then(|c| c.headers.get("user-agent").map(String::as_str))
                    .unwrap_or(DEFAULT_UA),
            )
            .unwrap_or_else(|_| HeaderValue::from_static(DEFAULT_UA)),
        );

        if let Some(creds) = &self.credentials {
            if let Ok(auth) = creds.authorization_header() {
                if let Ok(hv) = HeaderValue::from_str(&auth) {
                    headers.insert(AUTHORIZATION, hv);
                }
            }
            if let Some(cookie) = creds.cookie() {
                if let Ok(hv) = HeaderValue::from_str(cookie) {
                    headers.insert(COOKIE, hv);
                }
            }
            // Pass through useful extra headers
            for key in ["x-goog-authuser", "x-goog-visitor-id"] {
                if let Some(val) = creds.headers.get(key) {
                    if let (Ok(name), Ok(hv)) = (
                        HeaderName::from_bytes(key.as_bytes()),
                        HeaderValue::from_str(val),
                    ) {
                        headers.insert(name, hv);
                    }
                }
            }
        }

        Ok(headers)
    }
}

fn build_http_client() -> Result<Client> {
    Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .gzip(true)
        .build()
        .map_err(Error::Http)
}

fn client_version() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86400)
        .unwrap_or(0);
    // Approximate YYYYMMDD from unix days is non-trivial; use chrono-free format via utc date
    let datetime = chrono::Utc::now().format("%Y%m%d").to_string();
    let _ = days;
    format!("1.{datetime}.01.00")
}

/// Search filter params (songs filter), matching ytmusicapi encoding.
fn search_params(filter: &str) -> Option<String> {
    match filter {
        "songs" => Some("EgWKAQIIAWoMEA4QChADEAQQCRAF".into()),
        "videos" => Some("EgWKAQIQAWoMEA4QChADEAQQCRAF".into()),
        "albums" => Some("EgWKAQIYAWoMEA4QChADEAQQCRAF".into()),
        "artists" => Some("EgWKAQIgAWoMEA4QChADEAQQCRAF".into()),
        "playlists" => Some("Eg-KAQwIABAAGAAgACgBMABqChAEEAMQCRAFEAo%3D".into()),
        _ => None,
    }
}

/// Parse search JSON through the same pipeline the live client uses after HTTP.
pub fn search_from_json(value: &Value) -> Result<Vec<SearchResult>> {
    parse_search_response(value)
}

/// Parse liked songs JSON through the same pipeline as the live client.
pub fn liked_from_json(value: &Value) -> Result<Vec<Track>> {
    parse_liked_songs_response(value)
}

/// Parse library playlists JSON through the same pipeline as the live client.
pub fn library_playlists_from_json(value: &Value) -> Result<Vec<LibraryPlaylist>> {
    parse_library_playlists_response(value)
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
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn client_pipeline_search_from_json() {
        let results = search_from_json(&fixture("search_response.json")).unwrap();
        assert!(!results.is_empty());
        assert!(results.iter().any(|r| r.playable_id().is_some()));
    }

    #[test]
    fn client_pipeline_liked_from_json() {
        let tracks = liked_from_json(&fixture("liked_songs_response.json")).unwrap();
        assert!(!tracks.is_empty());
        assert!(!tracks[0].video_id.is_empty());
    }

    #[test]
    fn search_params_songs_encoded() {
        let p = search_params("songs").unwrap();
        assert!(p.starts_with("EgWKAQ"));
    }
}
