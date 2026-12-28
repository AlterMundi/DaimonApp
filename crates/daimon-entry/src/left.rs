//! The commands of the model that go on in a group of their own
//! (`scripts/topic/work-scope`) with nothing that runs now to answer for them:
//! the worker that began them died first, or they left their parents. That is
//! work of the conversation: it does not go to another release meanwhile, and
//! `deploy-topic.sh` asks the same (`releases.py`, `left`). Nobody ends one for
//! it, as its group says whose it was and not that it is to end.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use daimon_core::process;

/// The words of each one of the Topic whose unit this process is in, each with
/// its PID, its group and how a person ends it. `answers` has below it what is
/// not one of them. What cannot be read is an error, and not none.
pub(crate) fn here(answers: Option<u32>) -> Result<Vec<String>, String> {
    let own = std::fs::read_to_string("/proc/self/cgroup");
    own.and_then(|own| of(Path::new("/sys/fs/cgroup"), &own, answers))
        .map_err(|e| format!("what goes on in the groups of its commands cannot be read: {e}"))
}

fn of(root: &Path, own: &str, answers: Option<u32>) -> io::Result<Vec<String>> {
    let own = root.join(own.trim().trim_start_matches("0::/"));
    let unit = own.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let Some(unit) = (unit.strip_suffix(".service")).filter(|u| u.starts_with("daimon-")) else {
        return Ok(Vec::new()); // It is no unit of a Topic: its commands are nobody's by name.
    };
    let above = own
        .ancestors()
        .skip(1)
        .take_while(|at| at.starts_with(root));
    let mut slices = above.map(|at| at.join("work.slice"));
    let Some(all) = slices.find(|at| at.is_dir()) else {
        return Ok(Vec::new()); // None was ever made.
    };
    let of_it = format!("run-{unit}.");
    let mut said = Vec::new();
    for scope in std::fs::read_dir(all)? {
        let scope = scope?;
        let name = scope.file_name().to_string_lossy().into_owned();
        if name.starts_with(&of_it) && name.strip_suffix(".scope").is_some() {
            said.extend(alone(&scope.path(), answers)?.map(|(pid, line)| {
                format!("PID {pid} goes on unattended until it ends, or: systemctl --user stop {name} (`{line}`)")
            }));
        }
    }
    said.sort();
    Ok(said)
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
            let below = below?;
            if below.file_type()?.is_dir() {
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
