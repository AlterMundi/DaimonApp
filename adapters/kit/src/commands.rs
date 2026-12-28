//! The commands of the model run each in a group (cgroup) of its own, which
//! systemd-oomd and the kernel can kill alone: the conversation goes on.
//! `work-scope`, of the release this runs from, goes to that group, becomes
//! the command and reports where it is (`commands.json`); a harness says here
//! how its commands come to run through it
//! ([`crate::Backend::through`]).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::{Args, Backend, Kit};

/// Which commands do: `own_group`, `not_made` with the reason (it is told by
/// the entry's alerts), or `with_topic` where it has no way yet.
pub const REPORT: &str = "commands.json";
/// Tells `work-scope` where that is: `HARNESS=FILE`.
const TOLD_IN: &str = "DAIMON_COMMANDS_REPORT";
/// In the environment of an MCP server that its harness starts as it starts a
/// command: it stays in the group of the Topic.
pub const NOT_A_COMMAND: (&str, &str) = ("DAIMON_NO_WORK_SCOPE", "1");

/// The programs of a release that put a command in its own group.
#[derive(Debug, Clone)]
pub struct WorkScope {
    /// `work-scope COMMAND`, or `work-scope LINE_OF_SHELL`.
    pub program: PathBuf,
    /// A folder with a `bash` that runs through it, for a `PATH`.
    pub bash: PathBuf,
}

impl WorkScope {
    /// Those of the release at `dir`; none in one that has not got them.
    fn of(dir: &Path) -> Option<Self> {
        let at = dir.join("scripts/topic");
        let found = Self {
            program: at.join("work-scope"),
            bash: at.join("commands"),
        };
        (found.program.is_file() && found.bash.join("bash").is_file()).then_some(found)
    }
}

/// How the harness's commands reach their own group, set in `args`, and
/// whether one can be made now: the report, none where `work-scope` wrote it.
fn apart(
    args: &mut Args,
    through: impl Fn(&WorkScope, &Args) -> Option<(String, String)>,
    release: Option<&Path>,
) -> Option<Value> {
    let Some(release) = release else {
        return Some(
            json!({ "state": "with_topic", "reason": "this adapter runs from no release" }),
        );
    };
    let Some(scope) = WorkScope::of(release) else {
        return Some(json!({ "state": "not_made", "reason": "this release has no work-scope" }));
    };
    let Some(way) = through(&scope, args) else {
        return Some(json!({ "state": "with_topic", "reason": "this harness has no way yet" }));
    };
    let harness = args.harness.as_deref().unwrap_or_default();
    let file = args.state_dir.join(REPORT);
    let told = (TOLD_IN.into(), format!("{harness}={}", file.display()));
    for (name, value) in [way, told] {
        args.env.retain(|(k, _)| *k != name);
        args.env.push((name, value));
    }
    // It writes the report itself, as each command does when that changes.
    let checked = Command::new(&scope.program)
        .arg("--check")
        .env_clear()
        .envs(args.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status();
    checked
        .err()
        .map(|e| json!({ "state": "not_made", "reason": format!("work-scope does not run: {e}") }))
}

impl Kit {
    /// Before the harness starts. Nothing here keeps it from starting.
    pub(crate) fn commands_apart(&mut self, b: &impl Backend) {
        let release = daimon_core::release::dir();
        let way = |scope: &WorkScope, args: &Args| b.through(scope, args);
        if let Some(report) = apart(&mut self.args, way, release.as_deref()) {
            self.report(REPORT, &report);
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/commands.rs"]
mod tests;
