//! yt-cli — YouTube Music from the terminal (TUI + commands).

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use yt_cli::auth::AuthStore;
use yt_cli::client::YtmClient;
use yt_cli::config::ConfigPaths;
use yt_cli::player::{PlayerBackend, PlayerCommand};
use yt_cli::tui;
use yt_cli::{Error, Result};

#[derive(Parser, Debug)]
#[command(
    name = "yt-cli",
    version,
    about = "Play YouTube Music from the terminal (full-screen TUI by default)",
    long_about = "yt-cli: full-screen TUI for searching and playing YouTube Music via mpv + yt-dlp.\n\n\
Run with no arguments for the TUI. Subcommands remain available for scripting.\n\n\
External deps: mpv, yt-dlp on PATH.\n\n\
Keys in TUI: type query → Enter to search → ↑↓ select → Enter to play → Space/p pause·resume → f favorite → v favorites → s stop → q quit."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Launch the full-screen TUI (default when no subcommand is given)
    Tui,
    /// Connect / manage YouTube Music account credentials
    Auth {
        #[command(subcommand)]
        action: AuthCommands,
    },
    /// Search the YouTube Music catalog (plain text)
    Search {
        /// Search query
        query: String,
        /// Filter: songs, videos, albums, artists, playlists
        #[arg(long, short = 'f')]
        filter: Option<String>,
        /// Max results to print
        #[arg(long, short = 'n', default_value_t = 20)]
        limit: usize,
    },
    /// List liked songs (requires auth)
    Liked {
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: usize,
    },
    /// Library surfaces (songs, playlists)
    Library {
        #[command(subcommand)]
        surface: LibraryCommands,
    },
    /// Play a song by video id or YouTube URL (via mpv)
    Play {
        /// Video id or YouTube / YouTube Music URL
        target: String,
        /// Print the player command and exit without starting audio
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
enum AuthCommands {
    /// Import browser headers or oauth JSON and persist under the user config dir
    Connect {
        /// Path to headers JSON (cookie + optional user-agent) or oauth token JSON
        #[arg(long, short = 'H')]
        headers: PathBuf,
    },
    /// Show whether credentials are present and usable
    Status,
}

#[derive(Subcommand, Debug)]
enum LibraryCommands {
    /// Songs added to your library
    Songs {
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: usize,
    },
    /// Playlists in your library
    Playlists {
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: usize,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        None | Some(Commands::Tui) => cmd_tui(),
        Some(Commands::Auth { action }) => cmd_auth(action),
        Some(Commands::Search {
            query,
            filter,
            limit,
        }) => cmd_search(&query, filter.as_deref(), limit),
        Some(Commands::Liked { limit }) => cmd_liked(limit),
        Some(Commands::Library { surface }) => cmd_library(surface),
        Some(Commands::Play { target, dry_run }) => cmd_play(&target, dry_run),
    }
}

fn auth_store() -> Result<AuthStore> {
    Ok(AuthStore::new(ConfigPaths::resolve()?))
}

fn client_optional_auth() -> Result<YtmClient> {
    let store = auth_store()?;
    match store.try_load()? {
        Some(creds) => YtmClient::with_credentials(creds),
        None => YtmClient::anonymous(),
    }
}

fn client_require_auth() -> Result<YtmClient> {
    let store = auth_store()?;
    let creds = store.load()?;
    YtmClient::with_credentials(creds)
}

fn cmd_tui() -> Result<()> {
    let client = client_optional_auth()?;
    tui::run(client)
}

fn cmd_auth(action: AuthCommands) -> Result<()> {
    let store = auth_store()?;
    match action {
        AuthCommands::Connect { headers } => {
            let creds = store.connect_from_file(&headers)?;
            let dest = if creds.auth_type == "oauth" {
                store.paths().oauth.display().to_string()
            } else {
                store.paths().credentials.display().to_string()
            };
            println!("Connected ({}) — credentials saved to {dest}", creds.auth_type);
            Ok(())
        }
        AuthCommands::Status => {
            match store.try_load()? {
                Some(c) => {
                    println!(
                        "authenticated: yes (type={}, usable={})",
                        c.auth_type,
                        c.is_usable()
                    );
                }
                None => println!("authenticated: no"),
            }
            Ok(())
        }
    }
}

fn cmd_search(query: &str, filter: Option<&str>, limit: usize) -> Result<()> {
    let client = client_optional_auth()?;
    let results = client.search(query, filter).map_err(map_network_err)?;
    if results.is_empty() {
        println!("No results for {query:?}");
        return Ok(());
    }
    for (i, r) in results.iter().take(limit).enumerate() {
        let id = r
            .playable_id()
            .map(|s| s.to_string())
            .or_else(|| r.browse_id.clone())
            .unwrap_or_else(|| "-".into());
        println!(
            "{:>3}. [{}] {} — {}  ({})",
            i + 1,
            id,
            r.title,
            r.artists_display(),
            r.result_type
        );
    }
    Ok(())
}

fn cmd_liked(limit: usize) -> Result<()> {
    let client = client_require_auth()?;
    let tracks = client.liked_songs(limit).map_err(map_network_err)?;
    if tracks.is_empty() {
        println!("No liked songs found (empty library or API returned none).");
        return Ok(());
    }
    for (i, t) in tracks.iter().enumerate() {
        println!(
            "{:>3}. [{}] {} — {}",
            i + 1,
            t.video_id,
            t.title,
            t.artists_display()
        );
    }
    Ok(())
}

fn cmd_library(surface: LibraryCommands) -> Result<()> {
    let client = client_require_auth()?;
    match surface {
        LibraryCommands::Songs { limit } => {
            let tracks = client.library_songs(limit).map_err(map_network_err)?;
            if tracks.is_empty() {
                println!("No library songs found.");
                return Ok(());
            }
            for (i, t) in tracks.iter().enumerate() {
                println!(
                    "{:>3}. [{}] {} — {}",
                    i + 1,
                    t.video_id,
                    t.title,
                    t.artists_display()
                );
            }
        }
        LibraryCommands::Playlists { limit } => {
            let playlists = client.library_playlists(limit).map_err(map_network_err)?;
            if playlists.is_empty() {
                println!("No library playlists found.");
                return Ok(());
            }
            for (i, p) in playlists.iter().enumerate() {
                let count = p.count.as_deref().unwrap_or("?");
                println!(
                    "{:>3}. [{}] {} ({})",
                    i + 1,
                    p.playlist_id,
                    p.title,
                    count
                );
            }
        }
    }
    Ok(())
}

fn cmd_play(target: &str, dry_run: bool) -> Result<()> {
    let cmd = PlayerCommand::for_target(target, PlayerBackend::Mpv);
    if dry_run {
        println!("{}", cmd.argv().join(" "));
        return Ok(());
    }
    eprintln!(
        "Playing via {} {} …",
        cmd.program,
        cmd.args.last().map(String::as_str).unwrap_or("")
    );
    eprintln!("(requires mpv and yt-dlp on PATH; Ctrl+C to stop)");
    let status = cmd.spawn_foreground()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Player(format!(
            "player exited with {status}. Check network, video id, and that mpv/yt-dlp work."
        )))
    }
}

fn map_network_err(e: Error) -> Error {
    match &e {
        Error::Http(inner) => Error::Message(format!(
            "network/API request failed: {inner}. Check connectivity; search may work unauthenticated."
        )),
        Error::Api { status, message } => Error::Message(format!(
            "YouTube Music API error (HTTP {status}): {message}"
        )),
        _ => e,
    }
}
