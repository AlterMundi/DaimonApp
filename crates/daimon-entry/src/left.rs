//! The commands of the model that go on in a group of their own
//! (`scripts/topic/work-scope`) with nothing that runs now to answer for them:
//! the worker that began them died first, or they left their parents. That is
//! work of the conversation: it does not go to another release meanwhile, and
//! `deploy-topic.sh` asks this same (`daimon-entry left UNIT`). Nobody ends one
//! for it, as its group says whose it was and not that it is to end.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;

use daimon_core::process;
use serde_json::json;

const GROUPS: &str = "/sys/fs/cgroup";

/// The words of each one of the Topic whose entry this process is, each with
/// its PID, its group and how a person ends it. What cannot be read is an
/// error, and not none.
pub(crate) fn here() -> Result<Vec<String>, String> {
    let own = std::fs::read_to_string("/proc/self/cgroup");
    own.and_then(|own| of_own(Path::new(GROUPS), &own, std::process::id()))
        .map_err(unread)
}

/// The same of the Topic whose configuration this is, whoever asks: its unit
/// has the name of the directory of its state (`scripts/topic/releases.py`).
pub(crate) fn of_config(config: &Path) -> Result<Vec<String>, String> {
    match unit_of(config).map_err(unread)? {
        Some(unit) => of_unit(&unit).map_err(unread),
        None => Ok(Vec::new()), // Of no Topic: its commands are nobody's by name.
    }
}

/// `daimon-entry left UNIT`: `{"ok": true, "left": [WORDS]}`, or its error.
pub(crate) fn cli(args: &[String]) -> i32 {
    let [unit] = args else {
        eprintln!("usage: daimon-entry left daimon-NAME");
        return 2;
    };
    let read = of_unit(unit);
    let ok = read.is_ok();
    let said = match read {
        Ok(left) => json!({ "ok": true, "left": left }),
        Err(e) => json!({ "ok": false, "error": unread(e) }),
    };
    println!("{said}");
    i32::from(!ok)
}

#[allow(clippy::needless_pass_by_value, reason = "for map_err")]
fn unread(e: io::Error) -> String {
    format!("what goes on in the groups of its commands cannot be read: {e}")
}

fn unit_of(config: &Path) -> io::Result<Option<String>> {
    let at = std::path::absolute(config)?;
    let name = at.parent().and_then(Path::file_name);
    let name = name.and_then(|n| n.to_str()).unwrap_or_default();
    Ok(name.starts_with("daimon-").then(|| name.to_owned()))
}

/// By what systemd says now of it and of its own group.
fn of_unit(unit: &str) -> io::Result<Vec<String>> {
    let main = show("MainPID", Some(unit))?;
    let main: u32 = main.parse().map_err(io::Error::other)?;
    let manager = show("ControlGroup", None)?;
    let manager = manager
        .strip_prefix('/')
        .ok_or_else(|| io::Error::other("systemd does not say its group"))?;
    let all = Path::new(GROUPS).join(manager).join("work.slice");
    among(&all, unit, (main != 0).then_some(main)).map(Option::unwrap_or_default)
}

fn show(what: &str, of: Option<&str>) -> io::Result<String> {
    let said = Command::new("systemctl")
        .args(["--user", "show", "-p", what, "--value"])
        .args(of)
        .output()?;
    if !said.status.success() {
        return Err(io::Error::other(format!(
            "systemctl ended with {}",
            said.status
        )));
    }
    Ok(String::from_utf8_lossy(&said.stdout).trim().to_owned())
}

/// By the group that the entry reads of itself, as it looks often.
fn of_own(root: &Path, own: &str, main: u32) -> io::Result<Vec<String>> {
    let own = root.join(own.trim().trim_start_matches("0::/"));
    let unit = own.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let Some(unit) = (unit.strip_suffix(".service")).filter(|u| u.starts_with("daimon-")) else {
        return Ok(Vec::new()); // It is no unit of a Topic.
    };
    let above = own.ancestors().skip(1);
    for at in above.take_while(|at| at.starts_with(root)) {
        if let Some(said) = among(&at.join("work.slice"), unit, Some(main))? {
            return Ok(said);
        }
    }
    Ok(Vec::new()) // None was ever made.
}

/// Those of `unit` in this slice, or None where there is no such slice. What
/// has `answers` above it is not one of them.
fn among(slice: &Path, unit: &str, answers: Option<u32>) -> io::Result<Option<Vec<String>>> {
    let Some(scopes) = there(std::fs::read_dir(slice))? else {
        return Ok(None);
    };
    let of_it = format!("run-{unit}.");
    let mut said = Vec::new();
    for scope in scopes {
        let Some(scope) = there(scope)? else { continue };
        let name = scope.file_name().to_string_lossy().into_owned();
        if name.starts_with(&of_it) && name.strip_suffix(".scope").is_some() {
            said.extend(alone(&scope.path(), answers)?.map(|(pid, line)| {
                format!("PID {pid} goes on unattended until it ends, or: systemctl --user stop {name} (`{line}`)")
            }));
        }
    }
    said.sort();
    Ok(Some(said))
}

/// One that goes on in this group, where nothing in it is below `answers`.
fn alone(scope: &Path, answers: Option<u32>) -> io::Result<Option<(u32, String)>> {
    let mut found = None;
    let mut groups: Vec<PathBuf> = vec![scope.to_owned()];
    while let Some(group) = groups.pop() {
        let Some(pids) = there(std::fs::read_to_string(group.join("cgroup.procs")))? else {
            continue;
        };
        for pid in pids.split_whitespace().filter_map(|p| p.parse().ok()) {
            match process::is_below(pid, answers)? {
                Some(true) => return Ok(None),
                Some(false) if found.is_none() => found = line(pid)?.map(|line| (pid, line)),
                _ => {}
            }
        }
        for below in there(std::fs::read_dir(&group))?.into_iter().flatten() {
            let Some(below) = there(below)? else { continue };
            if there(below.file_type())?.is_some_and(|t| t.is_dir()) {
                groups.push(below.path());
            }
        }
    }
    Ok(found)
}

/// The start of its command line; none where it ended, and of the helper of
/// builds that stays by itself, which is no work for the gate of a stop either.
fn line(pid: u32) -> io::Result<Option<String>> {
    let read = |what| there(std::fs::read(format!("/proc/{pid}/{what}")));
    let (Some(name), Some(line)) = (read("comm")?, read("cmdline")?) else {
        return Ok(None);
    };
    let line = String::from_utf8_lossy(&line).replace('\0', " ");
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok((name.trim_ascii() != b"sccache").then(|| line.chars().take(60).collect()))
}

/// None of what is gone, a group or a process.
fn there<T>(read: io::Result<T>) -> io::Result<Option<T>> {
    let gone = [rustix::io::Errno::NODEV, rustix::io::Errno::SRCH].map(|e| Some(e.raw_os_error()));
    match read {
        Err(e) if e.kind() == ErrorKind::NotFound || gone.contains(&e.raw_os_error()) => Ok(None),
        read => read.map(Some),
    }
}

#[cfg(test)]
#[path = "../tests/unit/left.rs"]
mod tests;
