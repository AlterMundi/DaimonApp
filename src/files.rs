//! Original conversation files: opaque bytes, never executable controller content.
use crate::models::LocalAttachment;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    path::Path,
};
pub const MAX_BYTES: u64 = 20 * 1024 * 1024;
pub const MAX_FILES: usize = 8;
pub(crate) const MAX_TELEGRAM_ALBUM_FILES: usize = 10;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileReference {
    pub file_id: String,
    pub sha256: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
}
impl FileReference {
    pub fn validate(&self) -> Result<()> {
        if uuid::Uuid::parse_str(&self.file_id)
            .ok()
            .is_none_or(|v| v.to_string() != self.file_id)
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.name.is_empty()
            || self.name.len() > 240
            || matches!(self.name.as_str(), "." | "..")
            || self
                .name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
            || self.mime.len() > 128
            || self.mime.split('/').count() != 2
            || self.mime.split('/').any(str::is_empty)
            || !self
                .mime
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/!#$&^_.+-".contains(&b))
            || self.size > MAX_BYTES
        {
            bail!("Invalid bounded original file reference")
        }
        Ok(())
    }
}

/// Files as the Gateway keeps those of the app, for the tests.
#[cfg(test)]
pub(crate) fn kept(db: &Path, given: &[LocalAttachment]) -> Result<Vec<FileReference>> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let directory = std::path::PathBuf::from(format!("{}.files", db.display()));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let mut kept = Vec::new();
    for file in given {
        let bytes = fs::read(&file.path)?;
        let mime = match file.file_name.rsplit_once('.') {
            Some((_, "jpg")) => "image/jpeg",
            Some((_, "png")) => "image/png",
            Some((_, "pdf")) => "application/pdf",
            _ => "application/octet-stream",
        };
        let one = FileReference {
            file_id: uuid::Uuid::now_v7().to_string(),
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            name: file.file_name.clone(),
            mime: mime.into(),
            size: bytes.len() as u64,
        };
        let path = directory.join(&one.sha256);
        fs::write(&path, bytes)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        kept.push(one);
    }
    Ok(kept)
}

fn check_private_directory(directory: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(directory)?;
        if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 {
            bail!("Original files require private owner storage")
        }
    }
    Ok(())
}

pub fn attachments(db: &Path, files: &[FileReference]) -> Result<Vec<LocalAttachment>> {
    attachments_with_limit(db, files, MAX_FILES)
}

fn attachments_with_limit(
    db: &Path,
    files: &[FileReference],
    max_files: usize,
) -> Result<Vec<LocalAttachment>> {
    for reference in files {
        reference.validate()?;
    }
    if files.len() > max_files || files.iter().map(|f| f.size).sum::<u64>() > 2 * MAX_BYTES {
        bail!("Too many original file bytes")
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut result = Vec::new();
    let mut buffer = Vec::new();
    for reference in files {
        reference.validate()?;
        if !ids.insert(&reference.file_id) {
            bail!("Repeated file identity")
        }
        let directory = std::path::PathBuf::from(format!("{}.files", db.display()));
        check_private_directory(&directory)?;
        let path = directory.join(&reference.sha256);
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options.open(&path)?;
        let meta = file.metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
                bail!("Original file is not owner-private")
            }
        }
        if !meta.is_file() || meta.len() != reference.size || meta.len() > MAX_BYTES {
            bail!("Original file size changed")
        }
        let mut hash = Sha256::new();
        buffer.resize(65536, 0);
        let mut remaining = MAX_BYTES + 1;
        loop {
            let limit = remaining.min(buffer.len() as u64) as usize;
            let n = file.read(&mut buffer[..limit])?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            remaining -= n as u64;
            if remaining == 0 {
                bail!("Original file exceeds bounds")
            }
        }
        if format!("{:x}", hash.finalize()) != reference.sha256 {
            bail!("Original file checksum changed")
        }
        result.push(LocalAttachment {
            path,
            file_name: reference.name.clone(),
        });
    }
    Ok(result)
}

pub(crate) fn workspace_marker_matches(folder: &Path, claim: &str) -> Result<bool> {
    anyhow::ensure!(
        std::fs::symlink_metadata(folder)?.is_dir(),
        "Workspace is not a directory"
    );
    let marker = folder.join(".daimon-topic");
    let metadata = match std::fs::symlink_metadata(&marker) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut contents = String::new();
    anyhow::ensure!(
        metadata.is_file() && metadata.len() == claim.len() as u64,
        "Invalid workspace ownership marker"
    );
    let file = std::fs::File::open(marker)?;
    std::io::Read::read_to_string(
        &mut std::io::Read::take(file, claim.len() as u64 + 1),
        &mut contents,
    )?;
    anyhow::ensure!(
        contents == claim,
        "Workspace marker belongs to another allocation"
    );
    Ok(true)
}

/// Traverse held directory FDs, refusing symlinks in every component.
#[cfg(unix)]
pub(crate) fn bounded_file(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;
    anyhow::ensure!(path.is_absolute(), "Projection input must be absolute");
    let mut directory = fs::File::open("/")?;
    let components: Vec<_> = path.components().skip(1).collect();
    anyhow::ensure!(!components.is_empty(), "Projection file required");
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(name) = component else {
            bail!("Canonical projection path required")
        };
        let name = std::ffi::CString::new(name.as_bytes())?;
        let last = index + 1 == components.len();
        #[cfg(target_os = "linux")]
        const DIRECTORY_OPEN: i32 = libc::O_PATH;
        #[cfg(not(target_os = "linux"))]
        const DIRECTORY_OPEN: i32 = libc::O_RDONLY;
        let flags = libc::O_NOFOLLOW
            | libc::O_CLOEXEC
            | if last {
                libc::O_RDONLY | libc::O_NONBLOCK
            } else {
                DIRECTORY_OPEN | libc::O_DIRECTORY
            };
        let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // Each owned FD is closed before advancing; renamed ancestors cannot retarget it.
        directory = unsafe { fs::File::from_raw_fd(fd) };
    }
    anyhow::ensure!(
        directory.metadata()?.is_file() && directory.metadata()?.len() <= maximum,
        "Bounded regular projection input required"
    );
    let mut bytes = Vec::new();
    directory.take(maximum + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= maximum,
        "Projection input grew beyond bound"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn originals_require_exact_bytes_and_safe_metadata() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("state.sqlite");
        let dir = root.path().join("state.sqlite.files");
        std::fs::create_dir(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let raw = b"%PDF-1.4\nfixture\n%%EOF";
        let r = FileReference {
            file_id: uuid::Uuid::now_v7().to_string(),
            sha256: format!("{:x}", Sha256::digest(raw)),
            name: "sketch.pdf".into(),
            mime: "application/pdf".into(),
            size: raw.len() as u64,
        };
        let path = dir.join(&r.sha256);
        std::fs::write(&path, raw).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let items = attachments(&db, std::slice::from_ref(&r)).unwrap();
        assert_eq!(items[0].file_name, "sketch.pdf");
        assert!(attachments(&db, &[r.clone(), r.clone()]).is_err());
        let mut bad = r.clone();
        bad.name = "../escape.pdf".into();
        assert!(bad.validate().is_err());
        bad = r.clone();
        bad.size = u64::MAX;
        assert!(attachments(&db, &[bad.clone(), bad]).is_err());
        std::fs::write(path, b"changed").unwrap();
        assert!(attachments(&db, &[r]).is_err());
    }
}
