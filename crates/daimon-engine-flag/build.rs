//! Stamps the crate with the commit of the tree it is built from: the gate of
//! a move (`src/acceptance.rs`) accepts the reports of that commit only.
//!
//! `-dirty` is added when a tracked file differs from the commit, and
//! `unstamped` stands for a tree with no git: no report is made for either.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    out.status.success().then(|| text.trim().to_string())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // What moves with a commit, a checkout or a reset; in a linked worktree
    // too. A path that is not there would run this on every build.
    let branch = git(&["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "logs/HEAD"].into_iter().chain(branch.as_deref()) {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            if Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    let commit = git(&["rev-parse", "HEAD"]).map_or_else(
        || "unstamped".to_string(),
        |commit| match git(&["status", "--porcelain", "--untracked-files=no"]).as_deref() {
            Some("") => commit,
            _ => format!("{commit}-dirty"),
        },
    );
    println!("cargo:rustc-env=DAIMON_SOURCE_COMMIT={commit}");
}
