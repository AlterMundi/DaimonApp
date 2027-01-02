//! How much the files take that rows name, and the end of each: that of its row.

use std::path::Path;

use daimon_engine_flag::{all_kept, let_go_gateway_file};
use daimon_stream::Reader;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::{Config, Refusal};

/// The files that are kept because rows name them ([`files`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Files {
    /// How many.
    pub files: usize,
    /// How much they take.
    pub bytes: u64,
    /// How many of them no row names.
    pub not_named: usize,
    /// How much those take.
    pub not_named_bytes: u64,
    /// How many went now.
    pub let_go: usize,
}

/// How much the files take that rows name, which live for as long as those.
/// `goes`: one that no row names is let go of. For as long as the store of the old
/// Gateway is beside the index, its rows name them too: some of them may not be in
/// the index yet.
pub fn files(config: &Config, goes: bool) -> Result<Files, Refusal> {
    let not = |e: &dyn std::fmt::Display| Refusal::Unavailable(format!("the files: {e}"));
    let store = (config.files.as_ref()).ok_or_else(|| not(&"`files` is not said"))?;
    // What is kept first: a row that comes later names one that is not here.
    let all = all_kept(store).map_err(|e| not(&e))?;
    let mut named = Reader::open(&config.index, &config.person)?.files()?;
    named.extend(old_files(&config.index).map_err(|e| not(&e))?);
    let mut told = Files::default();
    for (sha, bytes, _) in all {
        (told.files, told.bytes) = (told.files + 1, told.bytes + bytes);
        if named.contains(&sha) {
            continue;
        }
        told.not_named += 1;
        told.not_named_bytes += bytes;
        if goes && let_go_gateway_file(store, &sha).map_err(|e| not(&e))? {
            told.let_go += 1;
        }
    }
    Ok(told)
}

fn old_files(index: &Path) -> rusqlite::Result<Vec<String>> {
    let old = index.with_file_name("telegram.sqlite3");
    if !old.exists() {
        return Ok(Vec::new());
    }
    let old = Connection::open_with_flags(old, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    old.busy_timeout(std::time::Duration::from_secs(5))?;
    let sql =
        "SELECT DISTINCT f.value->>'$.sha256' FROM integrator_stream s,json_each(s.doc,'$.files') f
               WHERE json_valid(s.doc) AND f.value->>'$.sha256' IS NOT NULL";
    let mut all = old.prepare(sql)?;
    all.query_map([], |r| r.get(0))?.collect()
}
