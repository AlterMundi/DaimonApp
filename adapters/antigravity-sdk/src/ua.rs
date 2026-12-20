//! The `User-Agent` the bridge sends: agy's own, as the installed agy sends it.
//!
//! Code Assist offers some models only to agy's full `User-Agent`: with a bare
//! `antigravity`, `fetchAvailableModels` does not list Gemini 4 (Carbon, Neon,
//! Hydrogen, Helium) and a call to one answers `404 NOT_FOUND`. agy 1.6.1
//! sends
//!
//! `antigravity/cli/1.6.1 (aidev_client; os_type=linux; arch=amd64; cl=1048171266; auth_method=consumer)`
//!
//! Each part is read from the installed agy when the relay starts, so an
//! update of agy changes it with no change here: the version is what
//! `agy --version` prints, the changelist is the one its build stamp names
//! (`changelist N with baseline N`), the system and architecture are its Go
//! build settings (`GOOS`, `GOARCH`). `auth_method` is `consumer`, agy's own
//! for a signed-in Google account, the only login the bridge uses. The owner
//! may give the whole header instead (`--option user-agent=...`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What the bridge sends when agy's own could not be had. Code Assist then
/// serves the older models only.
pub const BARE: &str = "antigravity";

/// What agy's `User-Agent` is made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    /// `1.6.1`.
    pub version: String,
    /// The changelist of the build, `1048171266`.
    pub changelist: String,
    /// Go's name of the system, `linux`.
    pub os: String,
    /// Go's name of the architecture, `amd64`.
    pub arch: String,
}

impl Build {
    /// The header, as agy writes it.
    pub fn user_agent(&self) -> String {
        format!(
            "antigravity/cli/{} (aidev_client; os_type={}; arch={}; cl={}; auth_method=consumer)",
            self.version, self.os, self.arch, self.changelist
        )
    }
}

/// A value fit for a header part: digits, letters, `.`, `_`, `-`.
fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The version `agy --version` printed (its first line, trimmed).
pub fn parse_version(printed: &str) -> Result<String, String> {
    let v = printed.lines().next().unwrap_or_default().trim();
    let v = v.strip_prefix('v').unwrap_or(v);
    if plain(v) && v.starts_with(|c: char| c.is_ascii_digit()) {
        Ok(v.to_string())
    } else {
        Err(format!("agy --version printed {printed:?}, not a version"))
    }
}

/// The most bytes of `agy --version`'s output kept: its first line is read.
pub const MAX_VERSION_BYTES: usize = 4096;

/// Reads `from` to its end, keeping in `kept` only its first `max` bytes:
/// the rest is read and dropped, so the writer never blocks on a full pipe
/// and what is retained stays bounded.
pub fn keep_first(from: &mut impl Read, kept: &std::sync::Mutex<Vec<u8>>, max: usize) {
    let mut chunk = [0u8; 4096];
    loop {
        match from.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut kept = kept
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let room = max.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
        }
    }
}

/// Runs `agy --version`, for at most ten seconds.
pub fn version_of(agy: &Path) -> Result<String, String> {
    version_within(agy, Duration::from_secs(10))
}

/// Runs `agy --version`, for at most `limit`, reading included: agy (or
/// anything it leaves behind holding its output open) cannot hold the relay
/// longer. Its output is read on a thread; once agy has exited, what it
/// printed is used without waiting for the end of the stream. Whatever is
/// left of its process group is killed.
pub fn version_within(agy: &Path, limit: Duration) -> Result<String, String> {
    use std::os::unix::process::CommandExt as _;
    use std::sync::{Arc, Mutex, mpsc};
    let mut child = Command::new(agy)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("{}: {e}", agy.display()))?;
    let deadline = Instant::now() + limit;
    let printed = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (eof_tx, eof) = mpsc::channel::<()>();
    if let Some(mut stdout) = child.stdout.take() {
        let printed = Arc::clone(&printed);
        std::thread::spawn(move || {
            keep_first(&mut stdout, &printed, MAX_VERSION_BYTES);
            let _ = eof_tx.send(());
        });
    }
    let group = child.id();
    let kill_group = || {
        // The whole group: agy and whatever it started.
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{group}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                kill_group();
                return Err(format!(
                    "agy --version did not answer in {} s",
                    limit.as_secs_f32()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("agy --version: {e}")),
        }
    };
    if !status.success() {
        kill_group();
        return Err(format!("agy --version: {status}"));
    }
    // agy has exited: the end of its output, or else what it printed by the
    // deadline (a descendant may hold the stream open).
    let left = deadline.saturating_duration_since(Instant::now());
    if eof.recv_timeout(left.min(Duration::from_secs(1))).is_err() {
        kill_group();
    }
    let out = String::from_utf8_lossy(
        &printed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    if out.is_empty() {
        return Err("agy --version: no output".into());
    }
    parse_version(&out)
}

/// What a scan of agy's binary found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    /// From `changelist N with baseline`.
    pub changelist: Option<String>,
    /// From the Go build setting `GOOS=`.
    pub os: Option<String>,
    /// From the Go build setting `GOARCH=`.
    pub arch: Option<String>,
}

impl Stamp {
    fn complete(&self) -> bool {
        self.changelist.is_some() && self.os.is_some() && self.arch.is_some()
    }

    /// Looks for the stamp's parts in `buf`.
    fn find(&mut self, buf: &[u8]) {
        let digit = |b: u8| b.is_ascii_digit();
        let word = |b: u8| b.is_ascii_alphanumeric();
        if self.changelist.is_none() {
            self.changelist = value_after(buf, b"changelist ", digit, b" with baseline ");
        }
        if self.os.is_none() {
            self.os = value_after(buf, b"build\tGOOS=", word, b"\n");
        }
        if self.arch.is_none() {
            self.arch = value_after(buf, b"build\tGOARCH=", word, b"\n");
        }
    }
}

/// The first value in `buf` written as `marker VALUE suffix`, its bytes all
/// `accepted`.
fn value_after(
    buf: &[u8],
    marker: &[u8],
    accepted: impl Fn(u8) -> bool,
    suffix: &[u8],
) -> Option<String> {
    for i in memchr::memmem::find_iter(buf, marker) {
        let at = i + marker.len();
        let n = buf[at..].iter().take_while(|&&b| accepted(b)).count();
        if n > 0 && buf[at + n..].starts_with(suffix) {
            let v = std::str::from_utf8(&buf[at..at + n]).ok()?;
            if plain(v) {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Reads agy's binary for its build stamp. The binary is read in pieces that
/// overlap, so a stamp across two pieces is found.
pub fn scan(binary: &Path) -> Result<Stamp, String> {
    const PIECE: usize = 4 * 1024 * 1024;
    const OVERLAP: usize = 256;
    let mut f = std::fs::File::open(binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    let mut stamp = Stamp::default();
    let mut buf = vec![0u8; PIECE + OVERLAP];
    let mut kept = 0usize;
    loop {
        let n = f
            .read(&mut buf[kept..])
            .map_err(|e| format!("{}: {e}", binary.display()))?;
        if n == 0 {
            break;
        }
        let end = kept + n;
        stamp.find(&buf[..end]);
        if stamp.complete() {
            break;
        }
        let keep = OVERLAP.min(end);
        buf.copy_within(end - keep..end, 0);
        kept = keep;
    }
    Ok(stamp)
}

/// Go's name of this machine's architecture, when the binary does not say.
fn go_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    }
}

/// agy's `User-Agent`, read from the installed agy.
pub fn derive(agy: &Path) -> Result<String, String> {
    let version = version_of(agy)?;
    let stamp = scan(agy)?;
    let changelist = stamp.changelist.ok_or_else(|| {
        format!(
            "{}: no build stamp (changelist) in the binary",
            agy.display()
        )
    })?;
    Ok(Build {
        version,
        changelist,
        os: stamp.os.unwrap_or_else(|| std::env::consts::OS.into()),
        arch: stamp.arch.unwrap_or_else(|| go_arch().into()),
    }
    .user_agent())
}

/// The installed agy: the one given, or `agy` on `PATH`, or the one agy's
/// installer puts in `$HOME/.local/bin`.
pub fn find_agy(given: Option<&Path>, path: Option<&str>, home: &Path) -> Option<PathBuf> {
    if let Some(g) = given {
        return Some(g.to_path_buf());
    }
    path.into_iter()
        .flat_map(std::env::split_paths)
        .map(|d| d.join("agy"))
        .chain(std::iter::once(home.join(".local/bin/agy")))
        .find(|p| p.is_file())
}

/// The header the bridge sends: the owner's, or the installed agy's, or (with
/// the reason it is not agy's) the bare one.
pub fn resolve(
    given: Option<&str>,
    agy: Option<&Path>,
    path: Option<&str>,
    home: &Path,
) -> (String, Option<String>) {
    if let Some(ua) = given.map(str::trim).filter(|u| !u.is_empty()) {
        return (ua.to_string(), None);
    }
    let Some(agy) = find_agy(agy, path, home) else {
        return (
            BARE.into(),
            Some("no agy found (give --option agy=PATH or user-agent=...)".into()),
        );
    };
    match derive(&agy) {
        Ok(ua) => (ua, None),
        Err(e) => (BARE.into(), Some(e)),
    }
}

#[cfg(test)]
#[path = "../tests/unit/ua.rs"]
mod tests;
