//! Config and credential file paths under the user config directory.

use crate::error::{Error, Result};
use std::path::PathBuf;

/// Resolved paths for yt-cli configuration.
#[derive(Debug, Clone)]
pub struct ConfigPaths {
    /// Root config directory (e.g. `~/.config/yt-cli`).
    pub root: PathBuf,
    /// Browser headers / cookie credentials JSON.
    pub credentials: PathBuf,
    /// Optional OAuth token JSON (same family as ytmusicapi oauth.json).
    pub oauth: PathBuf,
}

impl ConfigPaths {
    /// Build paths under the platform user config directory.
    pub fn resolve() -> Result<Self> {
        let base = dirs::config_dir().ok_or_else(|| {
            Error::Config("could not resolve user config directory".into())
        })?;
        Ok(Self::under(base.join("yt-cli")))
    }

    /// Build paths under an explicit root (useful for tests).
    pub fn under(root: PathBuf) -> Self {
        let credentials = root.join("credentials.json");
        let oauth = root.join("oauth.json");
        Self {
            root,
            credentials,
            oauth,
        }
    }

    /// Ensure the config root directory exists.
    pub fn ensure_root(&self) -> Result<()> {
        std::fs::create_dir_all(&self.root).map_err(|e| {
            Error::Config(format!("failed to create {}: {e}", self.root.display()))
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn under_builds_credential_paths() {
        let dir = tempdir().unwrap();
        let paths = ConfigPaths::under(dir.path().join("yt-cli"));
        assert!(paths.credentials.ends_with("credentials.json"));
        assert!(paths.oauth.ends_with("oauth.json"));
        paths.ensure_root().unwrap();
        assert!(paths.root.is_dir());
    }
}
