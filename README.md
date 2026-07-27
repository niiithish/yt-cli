# yt-cli

Full-screen terminal player for [YouTube Music](https://music.youtube.com).

Search the catalog, pick a track, and play audio — all from a TUI powered by **mpv** and **yt-dlp**. Optional account connect for liked songs and library playlists.

Uses the unofficial YouTube Music Innertube/web API (same family as [ytmusicapi](https://github.com/sigma67/ytmusicapi)). That surface can change without notice.

![Rust](https://img.shields.io/badge/rust-1.70%2B-orange)
![License](https://img.shields.io/badge/license-MIT-blue)

## Features

- **Full-screen TUI** (default) — search, browse results, play in the background
- **Search cache** — repeated queries load instantly from `~/.config/yt-cli/search_cache.json` (1h TTL)
- **Favorites** — star tracks locally (`f`), browse them with `v` (stored in `favorites.json`)
- **Pause / resume** — `Space` or `p` toggles playback via mpv IPC
- **Scriptable CLI** — `search`, `play`, `liked`, `library` for one-shot use
- **No account required** for public search + playback
- Optional **browser-cookie auth** for liked songs and library lists

## Requirements

| Dependency | Purpose |
|------------|---------|
| [Rust](https://rustup.rs/) 1.70+ | Build from source |
| [mpv](https://mpv.io/) | Audio playback |
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) | Resolve YouTube streams for mpv |

**yt-cli itself never needs root.** Install it as your normal user with Cargo.

If `mpv` / `yt-dlp` are missing, install them with your package manager (that step often asks for admin rights because packages go under `/usr` — same as installing any other system tool):

```bash
# only if you don't already have them
pacman -S mpv yt-dlp          # Arch (use sudo only if your setup requires it)
# apt install mpv yt-dlp      # Debian / Ubuntu
```

Check: `which mpv yt-dlp`

## Install

### One-liner (recommended)

From anywhere (clones into `~/.local/src/yt-cli` if needed):

```bash
curl -fsSL https://raw.githubusercontent.com/niiithish/yt-cli/main/install.sh | bash
```

Or from a checkout:

```bash
git clone https://github.com/niiithish/yt-cli.git
cd yt-cli
./install.sh
```

The script:

- installs **Rust/cargo** via rustup if missing (user install, no root)
- checks for **mpv** / **yt-dlp** (suggests how to add them if missing)
- runs `cargo install --path .` → `~/.cargo/bin/yt-cli` (**no sudo**)

### Manual

```bash
git clone https://github.com/niiithish/yt-cli.git
cd yt-cli
cargo install --path .
```

Ensure `~/.cargo/bin` is on your `PATH` (`source ~/.cargo/env` after a fresh rustup).

Or run without installing:

```bash
cargo run --release
```

## Quick start (TUI)

```bash
yt-cli
```

| Key | Action |
|-----|--------|
| Type + **Enter** | Search (search box focused; cached if recent) |
| **/** or **i** | Focus search box |
| **↑↓** / **j** **k** | Move selection |
| **Enter** | Play selected track (mpv, background) |
| **Space** / **p** | Pause / resume (or play if nothing is playing) |
| **P** / **R** | Explicit pause / resume |
| **f** | Toggle favorite on selected track |
| **v** | Toggle favorites list ↔ search results |
| **s** | Stop playback |
| **q** / **Ctrl+C** / **Ctrl+D** | Quit |

## CLI commands

| Command | Auth? | Description |
|---------|-------|-------------|
| `yt-cli` / `yt-cli tui` | no | Full-screen TUI |
| `yt-cli search <query>` | no | Print search results (id, title, artist) |
| `yt-cli play <id-or-url>` | no | Play with mpv (foreground) |
| `yt-cli play <id> --dry-run` | no | Print player command only |
| `yt-cli liked` | yes | List liked songs |
| `yt-cli library songs` | yes | Library songs |
| `yt-cli library playlists` | yes | Library playlists |
| `yt-cli auth connect --headers <file>` | — | Import browser headers / OAuth JSON |
| `yt-cli auth status` | — | Show auth state |

### Examples

```bash
yt-cli search "Oasis Wonderwall"
yt-cli play ZrOKjDZOtkA
yt-cli play "https://music.youtube.com/watch?v=ZrOKjDZOtkA"
```

## Optional: connect your account

Public search and play work without login. For **liked songs** and **library**, import browser headers from music.youtube.com:

1. Sign in at https://music.youtube.com
2. DevTools → Network → any `youtubei/v1` request
3. Save headers to JSON (Cookie must include `__Secure-3PAPISID`):

```json
{
  "cookie": "SID=...; __Secure-3PAPISID=...; ...",
  "user-agent": "Mozilla/5.0 ...",
  "x-goog-authuser": "0"
}
```

4. Import:

```bash
yt-cli auth connect --headers ./headers.json
yt-cli liked
yt-cli library playlists
```

Credentials are stored under `~/.config/yt-cli/` and are **never** committed. Do not share your cookie file.

## Project layout

```
src/
  main.rs      # CLI entry
  tui.rs       # Full-screen UI (ratatui)
  client.rs    # YouTube Music Innertube client
  parse.rs     # Response parsers
  player.rs    # mpv / yt-dlp + IPC pause/resume
  cache.rs     # Search result cache
  favorites.rs # Local favorites store
  auth.rs      # Credential load / save
  config.rs    # Config paths
fixtures/      # Sample API JSON for tests
```

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

## Disclaimer

This project is not affiliated with Google or YouTube. It uses undocumented APIs that may break. Use responsibly and respect YouTube’s Terms of Service.

## License

MIT
