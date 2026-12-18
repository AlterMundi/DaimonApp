//! The MCP servers Muse would start by itself. No argument turns those off
//! (1.4.29), so with an owner's list it is started only where there is none.

use std::path::{Path, PathBuf};

use daimon_adapter_kit::Args;
use serde_json::Value;

/// The first file that gives Muse a server of its own: the settings of its
/// user, or the `.mcp.json` of the workspace and of the folders above it in the
/// same repository. A plugin's is seen only in what Muse then says it runs.
pub(super) fn servers(args: &Args, workspace: &Path) -> Option<PathBuf> {
    let env = |name: &str| {
        let of = args.env.iter().rev().find(|(k, _)| k == name);
        of.map(|(_, v)| PathBuf::from(v))
    };
    let homes = [
        env("XDG_CONFIG_HOME"),
        env("HOME").map(|h| h.join(".config")),
    ];
    let settings = homes
        .into_iter()
        .flatten()
        .map(|h| h.join("muse/settings.json"));
    let root = workspace.ancestors().find(|d| d.join(".git").exists());
    let root = root.unwrap_or(workspace);
    let folders = workspace.ancestors().take_while(|d| d.starts_with(root));
    settings
        .chain(folders.map(|d| d.join(".mcp.json")))
        .find(|path| {
            let Ok(text) = std::fs::read(path) else {
                return path.exists();
            };
            let Ok(file) = serde_json::from_slice::<Value>(&text) else {
                return true;
            };
            let servers = &file["mcpServers"];
            !servers.is_null()
                && servers
                    .as_object()
                    .is_none_or(|s| s.values().any(|s| s["enabled"] != false))
        })
}
