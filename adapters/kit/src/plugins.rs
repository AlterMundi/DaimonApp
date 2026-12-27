//! The plugins the daimon's owner selected for Claude (`--plugin-dir`, #1630).
//! A directory is a plugin, or a catalog of skills, which Claude gets as the
//! plugin the old engine makes of it. Each is checked at each native start;
//! one that does not pass is left out, with its reason in `plugins.json` in
//! the state directory, and the session runs without it.

use std::collections::HashSet;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::custody::{own, own_directory};
use crate::driver::Kit;

/// The report of the latest native start, in the state directory.
pub const REPORT: &str = "plugins.json";
/// The plugin made of a catalog, as the old engine names it: its skills are
/// known as `compaii-shared:NAME`.
const CATALOG: &str = "compaii-shared";
/// What a plugin may hold beside Markdown and its license. Anything else could
/// run on its own: hooks, monitors, language servers.
const PARTS: [&str; 11] = [
    ".claude-plugin",
    ".mcp.json",
    "skills",
    "commands",
    "agents",
    "scripts",
    "references",
    "assets",
    "docs",
    ".git",
    ".gitignore",
];
/// What its manifest may set, for the same reason. Its MCP servers are the
/// harness's to keep out, as with the owner's list.
const FIELDS: [&str; 10] = [
    "$schema",
    "name",
    "version",
    "description",
    "author",
    "homepage",
    "repository",
    "license",
    "keywords",
    "mcpServers",
];
const MAX_FILES: usize = 10_000;

/// What a native start gives the harness.
#[derive(Debug, Default)]
pub struct Plugins {
    /// The plugins' directories.
    pub directories: Vec<PathBuf>,
    report: Vec<Value>,
}

/// A directory that passed.
#[derive(Debug)]
struct Passed {
    name: String,
    /// A catalog's skills, and those left out with the reason.
    skills: Option<(Vec<String>, Vec<Value>)>,
}

/// Everything below `path`, links followed, is this user's, writable by nobody
/// else and inside `root`.
fn held(root: &Path, path: &Path, seen: &mut HashSet<PathBuf>) -> Result<(), String> {
    let real = std::fs::canonicalize(path).map_err(|_| "a link or file cannot be read")?;
    if !real.starts_with(root) {
        return Err("a link leads out of the directory".into());
    }
    if seen.contains(&real) {
        return Ok(());
    }
    let info = std::fs::metadata(&real).map_err(|e| format!("a file cannot be read: {e}"))?;
    let mode = info.permissions().mode();
    // The old engine's rule: the user's own group is the user.
    let group = info.gid() == rustix::process::getgid().as_raw();
    if !own(&info) || mode & 0o002 != 0 || (mode & 0o020 != 0 && !group) {
        return Err("a file that another user owns or can write".into());
    }
    let directory = info.is_dir();
    if !directory && !info.is_file() {
        return Err("something that is neither a file nor a directory".into());
    }
    seen.insert(real.clone());
    if seen.len() > MAX_FILES {
        return Err("too many files".into());
    }
    if directory {
        for name in names(&real)? {
            held(root, &real.join(name), seen)?;
        }
    }
    Ok(())
}

fn names(directory: &Path) -> Result<Vec<String>, String> {
    let unreadable = |e: std::io::Error| format!("the directory cannot be read: {e}");
    let mut names = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(unreadable)? {
        let name = entry.map_err(unreadable)?.file_name();
        names.push(name.into_string().map_err(|_| "a name is not text")?);
    }
    names.sort_unstable();
    Ok(names)
}

/// Names the old engine takes for a skill.
fn skill_name(name: &str) -> bool {
    name.len() <= 80
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
}

fn check(directory: &Path) -> Result<Passed, String> {
    own_directory(directory)?;
    let root = std::fs::canonicalize(directory).map_err(|e| e.to_string())?;
    if std::fs::symlink_metadata(root.join(".claude-plugin")).is_ok() {
        return plugin(&root);
    }
    let (mut skills, mut left_out) = (Vec::new(), Vec::new());
    for name in names(&root)?.into_iter().filter(|n| skill_name(n)) {
        if !root.join(&name).join("SKILL.md").is_file() {
            continue;
        }
        // The owner may put a skill in the catalog as a link to where it is
        // kept: what it holds must then stay in there.
        let linked = std::fs::symlink_metadata(root.join(&name)).is_ok_and(|m| m.is_symlink());
        let kept = linked.then(|| std::fs::canonicalize(root.join(&name)).ok());
        let within = kept.flatten().unwrap_or_else(|| root.clone());
        match held(&within, &root.join(&name), &mut HashSet::new()) {
            Ok(()) => skills.push(name),
            Err(reason) => left_out.push(json!({ "name": name, "reason": reason })),
        }
    }
    if skills.is_empty() {
        return Err("it holds neither a plugin nor a skill that can be given".into());
    }
    Ok(Passed {
        name: CATALOG.into(),
        skills: Some((skills, left_out)),
    })
}

fn plugin(root: &Path) -> Result<Passed, String> {
    held(root, root, &mut HashSet::new())?;
    for name in names(root)? {
        let text = Path::new(&name).extension().is_some_and(|e| e == "md");
        if !text && !name.starts_with("LICENSE") && !PARTS.contains(&name.as_str()) {
            return Err(format!(
                "it holds {name}: only skills, commands, agents and their files are given, nothing that runs on its own"
            ));
        }
    }
    let manifest = std::fs::read(root.join(".claude-plugin/plugin.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let fields = manifest.as_ref().and_then(Value::as_object);
    let fields = fields.ok_or("its manifest is missing or is not a JSON object")?;
    if let Some(field) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("its manifest sets {field}, which is not given"));
    }
    let name = fields.get("name").and_then(Value::as_str);
    let name = name.filter(|n| skill_name(n));
    Ok(Passed {
        name: name.ok_or("its manifest has no valid name")?.into(),
        skills: None,
    })
}

/// The plugin made of the catalog's skills: links, so it follows the catalog.
fn make(at: &Path, directory: &Path, skills: &[String]) -> std::io::Result<()> {
    if at.exists() {
        std::fs::remove_dir_all(at)?;
    }
    std::fs::create_dir_all(at.join(".claude-plugin"))?;
    std::fs::create_dir(at.join("skills"))?;
    let manifest = json!({ "name": CATALOG, "version": "1.0.0" });
    std::fs::write(at.join(".claude-plugin/plugin.json"), manifest.to_string())?;
    for name in skills {
        symlink(directory.join(name), at.join("skills").join(name))?;
    }
    Ok(())
}

/// The plugins that can be given now; a catalog's is made at `made`.
fn select(directories: &[PathBuf], made: &Path) -> Plugins {
    let mut plugins = Plugins::default();
    let mut taken = HashSet::new();
    for directory in directories {
        let passed = check(directory).and_then(|p| {
            if !taken.insert(p.name.clone()) {
                return Err("another plugin has its name".into());
            }
            if let Some((skills, _)) = &p.skills {
                make(made, directory, skills).map_err(|e| format!("it cannot be given: {e}"))?;
            }
            Ok(p)
        });
        plugins.report.push(match passed {
            Ok(Passed { name, skills }) => {
                let mut entry =
                    json!({ "directory": directory, "name": name, "state": "configured" });
                if let Some((_, left_out)) = skills {
                    plugins.directories.push(made.to_path_buf());
                    entry["skills_left_out"] = json!(left_out);
                } else {
                    plugins.directories.push(directory.clone());
                }
                entry
            }
            Err(reason) => {
                json!({ "directory": directory, "state": "left_out", "reason": reason })
            }
        });
    }
    plugins
}

impl Kit {
    /// The owner's plugins for a start of the native session. Once the harness
    /// runs with them, [`Kit::plugins_applied`] reports it.
    pub fn plugins(&self, native: &str) -> Plugins {
        let made = format!("plugin-{}", crate::journal::safe(native));
        select(&self.args.plugins, &self.args.state_dir.join(made))
    }

    /// The harness now runs with these plugins: writes the report.
    pub fn plugins_applied(&self, plugins: &Plugins) {
        if !self.args.plugins.is_empty() {
            // `report` adds the harness, as for every report.
            self.report(REPORT, &json!({ "plugins": plugins.report }));
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/plugins.rs"]
mod tests;
