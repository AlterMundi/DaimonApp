//! What a start of this topic opens, as one value: the only thing that says
//! whether what a release accepted is still what the next process will read.
//! `daimon-entry check` returns it with its answer, `daimon-entry sources`
//! alone; the running entry and `core_topics.py` ask the release that would
//! start for it, and compare.
//!
//! Every path is the one a start opens: this program, the configuration by the
//! name it was given, what it names resolved to the release (`current/` in it
//! is that release), and each harness's MCP server list with what that names.
//! Of each it takes where it leads through every link, whether it is a link
//! itself, its type, mode, owner and content. The configuration is walked
//! whole, so a setting added later is a source without a word here. A
//! directory and a database, which a running topic writes, count without
//! their content. The value is a digest: it shows nothing of the files.

use std::fmt::Write as _;
use std::fs::{File, Metadata};
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

use rustix::fs::OFlags;
use serde_json::Value;

use crate::release::{Release, resolved};

/// What a start makes itself: the directory it makes it in.
const MADE: [&str; 3] = ["ready_file", "door", "publication_socket"];
/// A larger file (a harness) is known by its size and times.
const WHOLE: u64 = 4 * 1024 * 1024;
/// How every SQLite database begins.
const DATABASE: &[u8] = b"SQLite format 3\0";

/// All that a start with this configuration, on this release, opens now.
pub(crate) fn fingerprint(config: &Path, release: Option<&Release>) -> String {
    let mut found = String::new();
    if let Ok(program) = std::env::current_exe() {
        source(&mut found, &program);
    }
    source(&mut found, config);
    if let Ok(value) = resolved(config, release) {
        walk(&mut found, &value, "", release);
    }
    daimon_core::files::digest(found.as_bytes())
}

/// `daimon-entry sources <config.json>`: `{"release", "sources"}`.
pub(crate) fn cli(args: &[String]) -> i32 {
    let Some(path) = args.first() else {
        eprintln!("usage: daimon-entry sources <config.json>");
        return 2;
    };
    let release = Release::here();
    let sources = fingerprint(Path::new(path), release.as_ref());
    let release = release.as_ref().map(Release::name);
    println!(
        "{}",
        serde_json::json!({ "release": release, "sources": sources })
    );
    0
}

fn walk(found: &mut String, value: &Value, key: &str, release: Option<&Release>) {
    match value {
        Value::String(text) => {
            // Alone, or as `--option=/path`.
            let path = match text.split_once('=') {
                Some((_, path)) if !text.starts_with('/') => path,
                _ => text,
            };
            if !path.starts_with('/') {
                return;
            }
            let path = Path::new(path);
            if MADE.contains(&key) {
                return source(found, path.parent().unwrap_or(path));
            }
            source(found, path);
            if key == "mcp_servers"
                && let Ok(list) = resolved(path, release)
            {
                walk(found, &list, "", release);
            }
        }
        Value::Array(all) => {
            for v in all {
                walk(found, v, key, release);
            }
        }
        Value::Object(all) => {
            for (k, v) in all {
                walk(found, v, k, release);
            }
        }
        _ => {}
    }
}

/// One of them. Its custody and its content are of the same open file.
fn source(found: &mut String, path: &Path) {
    let link = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink());
    let leads = (path, link, path.canonicalize());
    let _ = write!(found, "{leads:?}");
    // Never waits for the other end of a pipe.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NONBLOCK.bits().cast_signed())
        .open(path);
    let of = match &file {
        Ok(file) => file.metadata(),
        Err(_) => std::fs::metadata(path),
    };
    if let Ok(m) = &of {
        let _ = write!(found, " mode={:o} owner={}:{}", m.mode(), m.uid(), m.gid());
    }
    let content = match (file, of) {
        (Ok(file), Ok(m)) if m.is_file() => content(file, &m),
        (Err(e), _) | (_, Err(e)) => Err(e),
        _ => Ok(String::new()),
    };
    let _ = match content {
        Ok(content) => writeln!(found, " {content}"),
        Err(e) => writeln!(found, " unread={:?}", e.kind()),
    };
}

fn content(mut file: File, m: &Metadata) -> std::io::Result<String> {
    let mut body = Vec::new();
    let start = DATABASE.len() as u64;
    (&mut file).take(start).read_to_end(&mut body)?;
    if body == DATABASE {
        return Ok("database".into());
    }
    if m.len() > WHOLE {
        let (at, ns) = (m.mtime(), m.mtime_nsec());
        return Ok(format!("file={}:{}:{at}.{ns}", m.ino(), m.len()));
    }
    file.take(WHOLE).read_to_end(&mut body)?;
    Ok(daimon_core::files::digest(&body))
}

#[cfg(test)]
#[path = "../tests/unit/sources.rs"]
mod tests;
