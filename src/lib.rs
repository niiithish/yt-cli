//! YouTube Music CLI library: auth, Innertube client, parsers, player, and TUI.

pub mod auth;
pub mod cache;
pub mod client;
pub mod config;
pub mod error;
pub mod favorites;
pub mod parse;
pub mod player;
pub mod tui;

pub use auth::{AuthStore, Credentials};
pub use cache::SearchCache;
pub use client::YtmClient;
pub use config::ConfigPaths;
pub use error::{Error, Result};
pub use favorites::{Favorite, FavoritesStore};
pub use parse::{LibraryPlaylist, SearchResult, Track};
pub use player::{PlayerBackend, PlayerCommand, PlayerSession};
