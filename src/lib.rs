//! YouTube Music CLI library: auth, Innertube client, parsers, player, and TUI.

pub mod auth;
pub mod client;
pub mod config;
pub mod error;
pub mod parse;
pub mod player;
pub mod tui;

pub use auth::{AuthStore, Credentials};
pub use client::YtmClient;
pub use config::ConfigPaths;
pub use error::{Error, Result};
pub use parse::{LibraryPlaylist, SearchResult, Track};
pub use player::{PlayerBackend, PlayerCommand};
