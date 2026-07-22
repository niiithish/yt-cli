#!/usr/bin/env bash
# Install yt-cli for the current user (no root required for the app itself).
set -euo pipefail

REPO_URL="${REPO_URL:-https://github.com/niiithish/yt-cli.git}"
INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/src/yt-cli}"

info()  { printf '==> %s\n' "$*"; }
warn()  { printf '!!  %s\n' "$*" >&2; }
die()   { printf 'error: %s\n' "$*" >&2; exit 1; }

need_cmd() {
  command -v "$1" >/dev/null 2>&1
}

# --- Rust / Cargo ---
ensure_cargo() {
  if need_cmd cargo; then
    info "cargo found: $(cargo --version)"
    return
  fi
  info "cargo not found — installing Rust via rustup (user install, no sudo)"
  if ! need_cmd curl; then
    die "curl is required to install rustup. Install curl, then re-run."
  fi
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
  need_cmd cargo || die "cargo still missing after rustup install"
  info "cargo ready: $(cargo --version)"
}

# --- Playback deps (optional auto-install) ---
ensure_player_deps() {
  local missing=()
  need_cmd mpv    || missing+=(mpv)
  need_cmd yt-dlp || missing+=(yt-dlp)

  if ((${#missing[@]} == 0)); then
    info "mpv and yt-dlp found"
    return
  fi

  warn "missing for playback: ${missing[*]}"
  warn "yt-cli will install anyway; search works, play needs mpv + yt-dlp."

  # Only try package managers if the user can use them; never force sudo.
  if need_cmd pacman; then
    if (( EUID == 0 )); then
      info "installing ${missing[*]} with pacman"
      pacman -S --noconfirm --needed "${missing[@]}"
    elif need_cmd sudo && sudo -n true 2>/dev/null; then
      info "installing ${missing[*]} with sudo pacman (passwordless sudo available)"
      sudo pacman -S --noconfirm --needed "${missing[@]}"
    else
      warn "to install playback deps on Arch:  sudo pacman -S ${missing[*]}"
    fi
  elif need_cmd apt-get; then
    if (( EUID == 0 )); then
      apt-get update -qq
      apt-get install -y "${missing[@]}"
    elif need_cmd sudo && sudo -n true 2>/dev/null; then
      sudo apt-get update -qq
      sudo apt-get install -y "${missing[@]}"
    else
      warn "to install playback deps on Debian/Ubuntu:  sudo apt install ${missing[*]}"
    fi
  else
    warn "install mpv and yt-dlp with your package manager, then re-check with: which mpv yt-dlp"
  fi
}

# --- Clone or update sources ---
fetch_sources() {
  # If already inside a yt-cli checkout that has Cargo.toml, use it.
  if [[ -f Cargo.toml ]] && grep -q 'name = "yt-cli"' Cargo.toml 2>/dev/null; then
    INSTALL_DIR="$(pwd)"
    info "using current directory: $INSTALL_DIR"
    return
  fi

  if [[ -d "$INSTALL_DIR/.git" ]]; then
    info "updating $INSTALL_DIR"
    git -C "$INSTALL_DIR" pull --ff-only || warn "git pull failed; using existing tree"
  else
    info "cloning into $INSTALL_DIR"
    mkdir -p "$(dirname "$INSTALL_DIR")"
    git clone "$REPO_URL" "$INSTALL_DIR"
  fi
  cd "$INSTALL_DIR"
}

# --- Build & install binary ---
install_binary() {
  info "building and installing yt-cli into ~/.cargo/bin (user install)"
  cargo install --path . --force
  # shellcheck disable=SC1091
  [[ -f "$HOME/.cargo/env" ]] && source "$HOME/.cargo/env"

  local bin="$HOME/.cargo/bin/yt-cli"
  if [[ ! -x "$bin" ]]; then
    die "install finished but $bin not found"
  fi
  info "installed: $bin ($("$bin" --version 2>/dev/null || echo yt-cli))"
}

path_hint() {
  case ":$PATH:" in
    *":$HOME/.cargo/bin:"*) ;;
    *)
      warn "add Cargo bin to your PATH (add to ~/.bashrc or ~/.zshrc):"
      printf '    export PATH="$HOME/.cargo/bin:$PATH"\n'
      printf '    # or: source "$HOME/.cargo/env"\n'
      ;;
  esac
}

main() {
  info "yt-cli installer"
  ensure_cargo
  ensure_player_deps
  fetch_sources
  install_binary
  path_hint
  echo
  info "done. Launch the TUI with:"
  printf '    yt-cli\n'
}

main "$@"
