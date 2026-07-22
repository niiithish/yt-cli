//! Credential import, persistence, and reload for YouTube Music auth.

use crate::config::ConfigPaths;
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Stored authentication material for the YouTube Music web client.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Credentials {
    /// Raw request headers (cookie, user-agent, x-goog-authuser, etc.).
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Auth kind: "browser" (cookie/SAPISID) or "oauth".
    #[serde(default = "default_auth_type")]
    pub auth_type: String,
    /// Optional OAuth fields when auth_type is oauth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

fn default_auth_type() -> String {
    "browser".into()
}

impl Credentials {
    /// Create browser credentials from a headers map (case-normalized keys).
    pub fn from_headers(headers: HashMap<String, String>) -> Result<Self> {
        let mut normalized = HashMap::new();
        for (k, v) in headers {
            normalized.insert(k.to_lowercase(), v);
        }
        if !normalized.contains_key("cookie") {
            return Err(Error::Auth(
                "headers must include a Cookie value for browser auth".into(),
            ));
        }
        Ok(Self {
            headers: normalized,
            auth_type: "browser".into(),
            access_token: None,
            refresh_token: None,
            expires_at: None,
        })
    }

    /// Parse credentials from a JSON value (headers object or ytmusicapi-style file).
    pub fn from_json_value(value: &Value) -> Result<Self> {
        // OAuth token shape: has access_token
        if let Some(access) = value.get("access_token").and_then(|v| v.as_str()) {
            return Ok(Self {
                headers: HashMap::new(),
                auth_type: "oauth".into(),
                access_token: Some(access.to_string()),
                refresh_token: value
                    .get("refresh_token")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                expires_at: value
                    .get("expires_at")
                    .and_then(|v| v.as_i64())
                    .or_else(|| value.get("expires").and_then(|v| v.as_i64())),
            });
        }

        // Browser headers: either flat object of header name -> value, or nested under "headers"
        let map = if let Some(obj) = value.get("headers").and_then(|h| h.as_object()) {
            obj
        } else if let Some(obj) = value.as_object() {
            obj
        } else {
            return Err(Error::Auth(
                "expected JSON object of headers or oauth token".into(),
            ));
        };

        let mut headers = HashMap::new();
        for (k, v) in map {
            if k == "auth_type" || k == "access_token" || k == "refresh_token" || k == "expires_at" {
                continue;
            }
            if let Some(s) = v.as_str() {
                headers.insert(k.clone(), s.to_string());
            }
        }
        Self::from_headers(headers)
    }

    /// Load credentials from a JSON file on disk.
    pub fn load_from_file(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|e| {
            Error::Auth(format!("failed to read {}: {e}", path.display()))
        })?;
        let value: Value = serde_json::from_str(&text)?;
        Self::from_json_value(&value)
    }

    /// Persist credentials as JSON.
    pub fn save_to_file(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        fs::write(path, text)?;
        Ok(())
    }

    /// Cookie header value if present.
    pub fn cookie(&self) -> Option<&str> {
        self.headers
            .get("cookie")
            .or_else(|| self.headers.get("Cookie"))
            .map(String::as_str)
    }

    /// Extract SAPISID from cookie for SAPISIDHASH authorization.
    pub fn sapisid(&self) -> Result<String> {
        let cookie = self.cookie().ok_or_else(|| {
            Error::Auth("missing cookie header".into())
        })?;
        extract_cookie_value(cookie, "__Secure-3PAPISID")
            .or_else(|| extract_cookie_value(cookie, "SAPISID"))
            .ok_or_else(|| {
                Error::Auth(
                    "cookie missing __Secure-3PAPISID / SAPISID (required for browser auth)".into(),
                )
            })
    }

    /// Origin used for SAPISIDHASH (defaults to music.youtube.com).
    pub fn origin(&self) -> String {
        self.headers
            .get("origin")
            .or_else(|| self.headers.get("x-origin"))
            .cloned()
            .unwrap_or_else(|| "https://music.youtube.com".into())
    }

    /// Build Authorization header value for browser auth (SAPISIDHASH).
    pub fn authorization_header(&self) -> Result<String> {
        if self.auth_type == "oauth" {
            if let Some(token) = &self.access_token {
                return Ok(format!("Bearer {token}"));
            }
            return Err(Error::Auth("oauth credentials missing access_token".into()));
        }
        let sapisid = self.sapisid()?;
        let origin = self.origin();
        Ok(sapisidhash_authorization(&sapisid, &origin))
    }

    /// Whether this credential set can authenticate API calls.
    pub fn is_usable(&self) -> bool {
        if self.auth_type == "oauth" {
            return self.access_token.is_some();
        }
        self.cookie().is_some() && self.sapisid().is_ok()
    }
}

/// SAPISIDHASH Authorization header: `SAPISIDHASH {ts}_{sha1(ts sapisid origin)}`.
pub fn sapisidhash_authorization(sapisid: &str, origin: &str) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    sapisidhash_authorization_at(sapisid, origin, ts)
}

/// Deterministic SAPISIDHASH for a fixed timestamp (testable).
pub fn sapisidhash_authorization_at(sapisid: &str, origin: &str, unix_ts: u64) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("{unix_ts} {sapisid} {origin}").as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("SAPISIDHASH {unix_ts}_{hex}")
}

fn extract_cookie_value(cookie: &str, name: &str) -> Option<String> {
    for part in cookie.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// High-level auth store bound to config paths.
pub struct AuthStore {
    paths: ConfigPaths,
}

impl AuthStore {
    pub fn new(paths: ConfigPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &ConfigPaths {
        &self.paths
    }

    /// Import credentials from a headers/oauth JSON file and persist them.
    pub fn connect_from_file(&self, source: &Path) -> Result<Credentials> {
        let creds = Credentials::load_from_file(source)?;
        if !creds.is_usable() {
            return Err(Error::Auth(
                "imported credentials are incomplete (need cookie+SAPISID or access_token)".into(),
            ));
        }
        self.paths.ensure_root()?;
        let dest = if creds.auth_type == "oauth" {
            &self.paths.oauth
        } else {
            &self.paths.credentials
        };
        creds.save_to_file(dest)?;
        Ok(creds)
    }

    /// Load persisted credentials (browser first, then oauth).
    pub fn load(&self) -> Result<Credentials> {
        if self.paths.credentials.is_file() {
            return Credentials::load_from_file(&self.paths.credentials);
        }
        if self.paths.oauth.is_file() {
            return Credentials::load_from_file(&self.paths.oauth);
        }
        Err(Error::NotAuthenticated)
    }

    /// Try load; returns None if missing.
    pub fn try_load(&self) -> Result<Option<Credentials>> {
        match self.load() {
            Ok(c) => Ok(Some(c)),
            Err(Error::NotAuthenticated) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn sapisidhash_is_deterministic() {
        let auth = sapisidhash_authorization_at("SAPISIDVALUE", "https://music.youtube.com", 1_700_000_000);
        assert!(auth.starts_with("SAPISIDHASH 1700000000_"));
        // Recompute independently
        let mut hasher = Sha1::new();
        hasher.update(b"1700000000 SAPISIDVALUE https://music.youtube.com");
        let digest = hasher.finalize();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(auth, format!("SAPISIDHASH 1700000000_{hex}"));
    }

    #[test]
    fn extract_sapisid_from_cookie() {
        let cookie = "VISITOR_INFO1_LIVE=abc; __Secure-3PAPISID=secret123; other=1";
        assert_eq!(
            extract_cookie_value(cookie, "__Secure-3PAPISID").as_deref(),
            Some("secret123")
        );
    }

    #[test]
    fn from_headers_json_and_persist_roundtrip() {
        let dir = tempdir().unwrap();
        let paths = ConfigPaths::under(dir.path().to_path_buf());
        let store = AuthStore::new(paths);

        let source = dir.path().join("import.json");
        let headers = json!({
            "cookie": "SID=x; __Secure-3PAPISID=mysapisid; HSID=y",
            "user-agent": "Mozilla/5.0",
            "x-goog-authuser": "0"
        });
        fs::write(&source, serde_json::to_string_pretty(&headers).unwrap()).unwrap();

        let connected = store.connect_from_file(&source).unwrap();
        assert_eq!(connected.auth_type, "browser");
        assert!(connected.is_usable());

        let reloaded = store.load().unwrap();
        assert_eq!(reloaded.cookie(), connected.cookie());
        assert_eq!(reloaded.sapisid().unwrap(), "mysapisid");
        let auth = reloaded.authorization_header().unwrap();
        assert!(auth.starts_with("SAPISIDHASH "));
    }

    #[test]
    fn oauth_from_json() {
        let value = json!({
            "access_token": "ya29.token",
            "refresh_token": "1//refresh",
            "expires_at": 9999999999_i64
        });
        let creds = Credentials::from_json_value(&value).unwrap();
        assert_eq!(creds.auth_type, "oauth");
        assert_eq!(creds.authorization_header().unwrap(), "Bearer ya29.token");
    }

    #[test]
    fn missing_cookie_rejected() {
        let mut headers = HashMap::new();
        headers.insert("user-agent".into(), "x".into());
        assert!(Credentials::from_headers(headers).is_err());
    }
}
