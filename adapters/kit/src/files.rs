//! The files a turn made (#1555): a backend names them ([`crate::Native::File`])
//! and they go out with the outcome. Each is copied at once to the directory
//! the core gave for this session, so it is still there, unchanged, when the
//! core takes the outcome, also after the core was away.

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use daimon_core::files::{MAX_FILE_BYTES, digest, open_inside, read};
use daimon_core::model::TurnFile;

/// What is told of a file that no turn can send.
#[must_use]
pub fn ready(name: &str, path: &Path) -> String {
    format!("[{name} is ready in the workspace: {}]", path.display())
}

fn media_type(name: &str) -> &'static str {
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    match end.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "txt" | "md" => "text/plain",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "stl" => "model/stl",
        "obj" => "model/obj",
        _ => "application/octet-stream",
    }
}

/// Declares the turn's file number `n`. One that cannot be read, or is not the
/// content `expected`, is declared as it was named: the core refuses it and
/// tells the person why.
pub(crate) fn declare(
    workspace: &Path,
    outputs: Option<&Path>,
    n: usize,
    path: &Path,
    name: &str,
    expected: Option<String>,
) -> TurnFile {
    let mut f = TurnFile {
        path: path.display().to_string(),
        name: name.to_string(),
        media_type: media_type(name).into(),
        bytes: 0,
        digest: expected.clone().unwrap_or_default(),
        audience: None,
    };
    let Ok((file, bytes)) = open_inside(workspace, path) else {
        return f;
    };
    f.bytes = bytes;
    if bytes > MAX_FILE_BYTES {
        return f;
    }
    let Ok(body) = read(file, MAX_FILE_BYTES) else {
        return f;
    };
    let now = digest(&body);
    if expected.is_some_and(|e| e != now) {
        return f;
    }
    (f.bytes, f.digest) = (body.len() as u64, now);
    if let Some(dir) = outputs {
        match keep(dir, n, &body) {
            Ok(copy) => f.path = copy.display().to_string(),
            Err(e) => eprintln!("no copy of {name} is kept: {e}"),
        }
    }
    f
}

/// Keeps a private copy. The first of a turn takes the place of those of the
/// turn before: the core starts no turn before it has the last outcome.
fn keep(dir: &Path, n: usize, body: &[u8]) -> std::io::Result<PathBuf> {
    if n == 0 && dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    let mut new = std::fs::DirBuilder::new();
    new.recursive(true).mode(0o700).create(dir)?;
    let path = dir.join(n.to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(body)?;
    file.sync_all()?;
    Ok(path)
}
