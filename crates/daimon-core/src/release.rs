//! The release this process runs from. The files of a conversation name none:
//! they write `{release}`, and each process reads its own directory there, so
//! that two releases serve side by side and never mix their parts.

use std::path::{Path, PathBuf};

/// How a configuration names the directory of the release that reads it.
pub const RELEASE: &str = "{release}";

/// The directory of the release this executable is of (`REL/bin/PROGRAM`),
/// wherever the link that started it points now. None where it is of none.
#[must_use]
pub fn dir() -> Option<PathBuf> {
    of(&std::env::current_exe().ok()?)
}

fn of(program: &Path) -> Option<PathBuf> {
    let bin = program.parent()?;
    let release = bin.parent()?;
    (bin.file_name()? == "bin").then(|| release.to_path_buf())
}

/// A configuration, which is JSON, with every [`RELEASE`] resolved: the one
/// place where that is done.
///
/// # Errors
/// It names a release and this process is of none: it is never read as it is.
pub fn resolved(json: Vec<u8>) -> Result<Vec<u8>, String> {
    resolve(json, dir().as_deref())
}

fn resolve(json: Vec<u8>, release: Option<&Path>) -> Result<Vec<u8>, String> {
    let text = match String::from_utf8(json) {
        Ok(text) if text.contains(RELEASE) => text,
        // What is wrong with it is for its reader to say.
        Ok(text) => return Ok(text.into_bytes()),
        Err(e) => return Ok(e.into_bytes()),
    };
    let release = release
        .and_then(Path::to_str)
        .ok_or("it names `{release}`, and this program does not run from a release's `bin`")?;
    let quoted = serde_json::to_string(release).map_err(|e| e.to_string())?;
    Ok(text
        .replace(RELEASE, &quoted[1..quoted.len() - 1])
        .into_bytes())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_configuration_names_the_release_that_reads_it() {
        let written = br#"{"a": ["{release}/bin/x", 1], "c": "-c={release}/s"}"#.to_vec();
        let release = of(Path::new("/r/a \"b\"/bin/daimon-entry"));
        let read = resolve(written.clone(), release.as_deref()).unwrap_or_default();
        let read: Value = serde_json::from_slice(&read).unwrap_or_default();
        assert_eq!(
            read,
            json!({"a": ["/r/a \"b\"/bin/x", 1], "c": "-c=/r/a \"b\"/s"})
        );
        // A path with the name in it is no path.
        assert!(resolve(written, of(Path::new("/target/debug/x")).as_deref()).is_err());
        let plain = b"{ \"d\": \"/e\" }".to_vec();
        assert_eq!(resolve(plain.clone(), None), Ok(plain));
    }
}
