//! What directs a conversation and is kept in files of its owner, and where
//! its work resumes (#1914). The entry says which files those are
//! ([`Direction`]); the core gives them back when the harness compacts, as
//! they are at that moment and never as they were when the session started.

/// One of those files, read now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DirectionFile {
    /// Its path, as the session can open it.
    pub path: String,
    /// It directs the conversation: given whole, or cut where it is too long.
    /// Otherwise a place to resume from, which may only be named.
    pub directs: bool,
    /// Its size in bytes.
    pub bytes: u64,
    /// The digest of what it holds (`sha256:...`). Absent: not read.
    pub sha256: Option<String>,
    /// Its text. Absent: it is not text, or too long to read.
    pub text: Option<String>,
    /// Why it could not be read, in words.
    pub gap: Option<String>,
}

/// Where those files are read. Called on the core's thread: it reads a few
/// small files of the owner's, bounded by the implementation.
pub trait Direction: Send + Sync + std::fmt::Debug {
    /// Each file as it is now, in the owner's order.
    fn now(&self, workspace: &str) -> Vec<DirectionFile>;
}
