//! External player invocation (mpv + yt-dlp / ytdl) with optional IPC pause/resume.

use crate::error::{Error, Result};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

/// Preferred playback backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerBackend {
    /// `mpv` with ytdl for YouTube URLs.
    Mpv,
}

impl PlayerBackend {
    pub fn binary(self) -> &'static str {
        match self {
            PlayerBackend::Mpv => "mpv",
        }
    }
}

/// Fully constructed external player command (argv).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl PlayerCommand {
    /// Build argv to play a YouTube video id or full URL via mpv/yt-dlp.
    pub fn for_video_id(video_id: &str, backend: PlayerBackend) -> Self {
        let url = video_url(video_id);
        match backend {
            PlayerBackend::Mpv => {
                // Prefer system yt-dlp for stream resolution when available.
                let ytdl_path = find_on_path("yt-dlp").or_else(|| find_on_path("youtube-dl"));
                let mut args = vec![
                    "--no-video".into(),
                    format!("--ytdl-format={}", best_audio_format()),
                ];
                if let Some(path) = ytdl_path {
                    args.push(format!(
                        "--script-opts=ytdl_hook-ytdl_path={}",
                        path.display()
                    ));
                }
                args.push(url);
                Self {
                    program: backend.binary().into(),
                    args,
                }
            }
        }
    }

    /// Build from a raw URL or id (ids that look like 11-char YouTube ids).
    pub fn for_target(target: &str, backend: PlayerBackend) -> Self {
        let id = extract_video_id(target).unwrap_or_else(|| target.to_string());
        Self::for_video_id(&id, backend)
    }

    /// Argv as a Vec suitable for Command::args (program separate).
    pub fn argv(&self) -> Vec<String> {
        let mut v = vec![self.program.clone()];
        v.extend(self.args.clone());
        v
    }

    /// Spawn the player process (foreground; inherits stdio).
    pub fn spawn_foreground(&self) -> Result<std::process::ExitStatus> {
        check_player_available(&self.program)?;
        let status = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .map_err(|e| {
                Error::Player(format!(
                    "failed to start {}: {e}. Install mpv and yt-dlp on PATH.",
                    self.program
                ))
            })?;
        Ok(status)
    }

    /// Spawn the player in the background (stdio null). Returns the child process.
    /// Extra quiet flags for mpv so the TUI is not flooded.
    pub fn spawn_background(&self) -> Result<Child> {
        check_player_available(&self.program)?;
        let mut cmd = Command::new(&self.program);
        // Keep TUI clean: no terminal control, no video, quiet logs.
        if self.program == "mpv" || self.program.ends_with("/mpv") {
            cmd.arg("--no-terminal")
                .arg("--really-quiet")
                .arg("--force-window=no");
        }
        cmd.args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                Error::Player(format!(
                    "failed to start {}: {e}. Install mpv and yt-dlp on PATH.",
                    self.program
                ))
            })
    }
}

/// Background playback session with mpv JSON IPC for pause/resume.
#[derive(Debug)]
pub struct PlayerSession {
    child: Child,
    ipc_path: PathBuf,
    paused: bool,
}

impl PlayerSession {
    /// Start background playback of `video_id` with an IPC socket for control.
    pub fn start(video_id: &str) -> Result<Self> {
        let mut cmd = PlayerCommand::for_video_id(video_id, PlayerBackend::Mpv);
        let ipc_path = ipc_socket_path();
        // Remove stale socket so mpv can bind.
        let _ = std::fs::remove_file(&ipc_path);
        cmd.args
            .insert(0, format!("--input-ipc-server={}", ipc_path.display()));

        let child = cmd.spawn_background()?;
        // Give mpv a moment to create the socket (stream resolve may be slow).
        wait_for_socket(&ipc_path, Duration::from_secs(8))?;

        Ok(Self {
            child,
            ipc_path,
            paused: false,
        })
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Pause playback. No-op if already paused.
    pub fn pause(&mut self) -> Result<()> {
        self.send_pause(true)?;
        self.paused = true;
        Ok(())
    }

    /// Resume playback. No-op if already playing.
    pub fn resume(&mut self) -> Result<()> {
        self.send_pause(false)?;
        self.paused = false;
        Ok(())
    }

    /// Toggle pause. Returns `true` if now paused.
    pub fn toggle_pause(&mut self) -> Result<bool> {
        if self.paused {
            self.resume()?;
        } else {
            self.pause()?;
        }
        Ok(self.paused)
    }

    /// Non-blocking check whether the player process has exited.
    /// Returns `Some(status_code)` if finished.
    pub fn try_wait(&mut self) -> Result<Option<i32>> {
        match self.child.try_wait() {
            Ok(Some(status)) => Ok(Some(status.code().unwrap_or(-1))),
            Ok(None) => Ok(None),
            Err(e) => Err(Error::Player(format!("wait on player: {e}"))),
        }
    }

    /// Kill the player process and clean up the IPC socket.
    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.ipc_path);
    }

    fn send_pause(&self, pause: bool) -> Result<()> {
        let cmd = format!(
            r#"{{"command":["set_property","pause",{}]}}"#,
            if pause { "true" } else { "false" }
        );
        self.ipc_send(&cmd)
    }

    fn ipc_send(&self, line: &str) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::net::UnixStream;
            let mut stream = UnixStream::connect(&self.ipc_path).map_err(|e| {
                Error::Player(format!(
                    "mpv IPC connect failed ({}): {e}. Is mpv still running?",
                    self.ipc_path.display()
                ))
            })?;
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
            stream
                .write_all(line.as_bytes())
                .and_then(|_| stream.write_all(b"\n"))
                .map_err(|e| Error::Player(format!("mpv IPC write failed: {e}")))?;
            // Drain a bit of response so mpv stays happy; ignore parse errors.
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = line;
            Err(Error::Player(
                "pause/resume via mpv IPC is only supported on Unix".into(),
            ))
        }
    }
}

impl Drop for PlayerSession {
    fn drop(&mut self) {
        self.stop();
    }
}

fn ipc_socket_path() -> PathBuf {
    let pid = std::process::id();
    std::env::temp_dir().join(format!("yt-cli-mpv-{pid}.sock"))
}

fn wait_for_socket(path: &Path, timeout: Duration) -> Result<()> {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if path.exists() {
            // Brief settle so the server is accepting.
            thread::sleep(Duration::from_millis(50));
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    // Soft-fail: pause may not work until socket appears, but playback can continue.
    // Callers still get a session; IPC commands will error until ready.
    Ok(())
}

/// Canonical watch URL for a video id.
pub fn video_url(video_id: &str) -> String {
    if video_id.starts_with("http://") || video_id.starts_with("https://") {
        video_id.to_string()
    } else {
        format!("https://www.youtube.com/watch?v={video_id}")
    }
}

/// Extract a YouTube video id from a URL or bare id.
pub fn extract_video_id(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if !input.contains("://") && !input.contains('/') && input.len() >= 11 {
        // bare id (allow slightly longer for safety)
        let id = input.split_whitespace().next()?;
        if id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Some(id.to_string());
        }
    }
    // youtube.com/watch?v=
    if let Some(idx) = input.find("v=") {
        let rest = &input[idx + 2..];
        let id = rest
            .split('&')
            .next()
            .unwrap_or(rest)
            .split('#')
            .next()
            .unwrap_or(rest);
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    // youtu.be/ID
    if let Some(idx) = input.find("youtu.be/") {
        let rest = &input[idx + "youtu.be/".len()..];
        let id = rest
            .split('?')
            .next()
            .unwrap_or(rest)
            .split('/')
            .next()
            .unwrap_or(rest);
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    // music.youtube.com/watch?v=
    None
}

fn best_audio_format() -> &'static str {
    "bestaudio/best"
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // Common absolute locations on this host
    for p in [format!("/usr/bin/{name}"), format!("/usr/local/bin/{name}")] {
        let pb = PathBuf::from(&p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

fn check_player_available(program: &str) -> Result<()> {
    if find_on_path(program).is_some() || Path::new(program).is_file() {
        return Ok(());
    }
    Err(Error::Player(format!(
        "player `{program}` not found on PATH. Install mpv (and yt-dlp for stream resolution)."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_mpv_command_for_known_id() {
        let cmd = PlayerCommand::for_video_id("dQw4w9WgXcQ", PlayerBackend::Mpv);
        assert_eq!(cmd.program, "mpv");
        assert!(
            cmd.args.iter().any(|a| a == "--no-video"),
            "expected --no-video in {:?}",
            cmd.args
        );
        assert!(
            cmd.args
                .iter()
                .any(|a| a.contains("ytdl-format") || a.contains("bestaudio")),
            "expected ytdl format flag in {:?}",
            cmd.args
        );
        let url = video_url("dQw4w9WgXcQ");
        assert!(
            cmd.args.iter().any(|a| a == &url || a.contains("dQw4w9WgXcQ")),
            "expected video url/id in {:?}",
            cmd.args
        );
        let argv = cmd.argv();
        assert_eq!(argv[0], "mpv");
        assert!(argv.len() >= 3);
    }

    #[test]
    fn extract_id_from_urls() {
        assert_eq!(
            extract_video_id("dQw4w9WgXcQ").as_deref(),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            extract_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            extract_video_id("https://youtu.be/dQw4w9WgXcQ?t=10").as_deref(),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            extract_video_id("https://music.youtube.com/watch?v=ZrOKjDZOtkA&list=RD").as_deref(),
            Some("ZrOKjDZOtkA")
        );
    }

    #[test]
    fn for_target_accepts_url() {
        let cmd = PlayerCommand::for_target(
            "https://www.youtube.com/watch?v=ZrOKjDZOtkA",
            PlayerBackend::Mpv,
        );
        assert!(cmd.args.iter().any(|a| a.contains("ZrOKjDZOtkA")));
    }

    #[test]
    fn ipc_socket_path_uses_pid() {
        let p = ipc_socket_path();
        assert!(p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("yt-cli-mpv-"));
    }
}
