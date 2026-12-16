//! The MCP servers the daimon's owner selected for its harnesses (#1630):
//! one list for every adapter, from the file named by `--mcp-servers`.
//! The format is in docs/core-rewrite-entry.md.
//!
//! A malformed list stops the adapter at start. Afterwards each native start
//! gets the servers that can run now ([`Kit::mcp_servers`]); one that cannot
//! is left out, with its name and reason in `mcp-servers.json` in the state
//! directory, and the session runs without it.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::Kit;
use crate::custody::{Custody, private_bytes};

/// The name of the controller's own MCP server; no other may take it.
pub const CONTROLLER: &str = "daimon";
/// The report of the latest native start, in the state directory.
pub const REPORT: &str = "mcp-servers.json";
/// The harnesses a server can be limited to.
const HARNESSES: [&str; 7] = [
    "claude",
    "codex",
    "qwen",
    "goose",
    "antigravity",
    "muse",
    "minimax",
];

/// How a harness reaches a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// A program speaking MCP on its standard input and output.
    Stdio {
        /// The program.
        command: String,
        /// Its arguments.
        args: Vec<String>,
    },
    /// Streamable HTTP.
    Http {
        /// The endpoint.
        url: String,
    },
}

/// A server to configure in the harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// Its name.
    pub name: String,
    /// How to reach it.
    pub transport: Transport,
}

#[derive(Debug, Clone)]
struct Selected {
    server: Server,
    /// Variable → the file that holds its value.
    env: BTreeMap<String, PathBuf>,
    tools: Vec<String>,
    harnesses: Option<Vec<String>>,
    custody: Option<Custody>,
}

/// The owner's list.
#[derive(Debug, Clone, Default)]
pub struct Servers(Vec<Selected>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListFile {
    servers: Vec<ServerFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerFile {
    name: String,
    command: Option<String>,
    args: Option<Vec<String>>,
    url: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, SecretRef>,
    tools: Option<Vec<String>>,
    harnesses: Option<Vec<String>>,
    custody: Option<Custody>,
}

/// A secret by reference. The adapter's own environment is empty (F16) and the
/// harness's is readable by the model's tools, so the reference is a file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretRef {
    file: PathBuf,
}

/// The parse error without the value it found, which may be a secret written
/// where its reference belongs.
fn without_value(e: &serde_json::Error) -> String {
    let text = e.to_string();
    if text.starts_with("invalid type") || text.starts_with("invalid value") {
        let expected = text.rfind(", expected").map_or("", |at| &text[at..]);
        return format!("invalid value{expected}");
    }
    text
}

fn word(s: &str, extra: &str) -> bool {
    s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_alphabetic() || (c == '_' && extra == "_"))
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

/// HTTPS, or HTTP on the loopback; nowhere a credential could be written.
fn endpoint(url: &str) -> bool {
    let loopback = ["http://127.0.0.1", "http://[::1]"].iter().any(|p| {
        url.strip_prefix(p)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
    });
    (loopback || url.len() > 8 && url.starts_with("https://"))
        && !url.contains(['?', '#', '@'])
        && !url.contains(|c: char| c.is_whitespace() || c.is_control())
}

impl Servers {
    /// Reads the owner's list, a private file of this user. The error says
    /// what is wrong and where, never a value.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes =
            private_bytes(path, 1024 * 1024).map_err(|e| format!("MCP server list: {e}"))?;
        Self::parse(&bytes).map_err(|e| format!("MCP server list {}: {e}", path.display()))
    }

    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let list: ListFile = serde_json::from_slice(bytes).map_err(|e| without_value(&e))?;
        let mut names: Vec<String> = vec![CONTROLLER.into()];
        let mut servers = Vec::new();
        for (n, s) in list.servers.into_iter().enumerate() {
            // "__" separates server and tool in the names harnesses build.
            if !word(&s.name, "_-") || s.name.contains("__") {
                return Err(format!("server {}: invalid name", n + 1));
            }
            let name = s.name.clone();
            let key = name.to_ascii_lowercase();
            if key == CONTROLLER {
                return Err(format!("server {name}: the name belongs to the controller"));
            }
            if names.contains(&key) {
                return Err(format!("server {name}: the name is used twice"));
            }
            names.push(key);
            servers.push(Selected::new(s).map_err(|e| format!("server {name}: {e}"))?);
        }
        Ok(Self(servers))
    }
}

impl Selected {
    fn new(s: ServerFile) -> Result<Self, String> {
        let transport = match (s.command, s.url) {
            (Some(command), None) if Path::new(&command).is_absolute() => Transport::Stdio {
                command,
                args: s.args.unwrap_or_default(),
            },
            (Some(_), None) => return Err("command must be an absolute path".into()),
            (None, Some(url)) => {
                if !endpoint(&url) {
                    return Err(
                        "url must be https, or http on the loopback, with no user, query or fragment"
                            .into(),
                    );
                }
                if s.args.is_some() || !s.env.is_empty() || s.tools.is_some() || s.custody.is_some()
                {
                    return Err("args, env, tools and custody need a command".into());
                }
                Transport::Http { url }
            }
            _ => return Err("give either command or url".into()),
        };
        let mut env = BTreeMap::new();
        for (name, secret) in s.env {
            if !word(&name, "_") {
                return Err("env has an invalid variable name".into());
            }
            if !secret.file.is_absolute() {
                return Err(format!("env {name}: file must be an absolute path"));
            }
            env.insert(name, secret.file);
        }
        if s.tools
            .as_ref()
            .is_some_and(|t| t.is_empty() || t.iter().any(String::is_empty))
        {
            return Err("tools must name at least one tool; leave it out for all".into());
        }
        if let Some(chosen) = &s.harnesses {
            if chosen.is_empty() {
                return Err("harnesses must name at least one; leave it out for all".into());
            }
            if let Some(h) = chosen.iter().find(|h| !HARNESSES.contains(&h.as_str())) {
                return Err(format!(
                    "unknown harness {h} (known: {})",
                    HARNESSES.join(", ")
                ));
            }
        }
        Ok(Self {
            server: Server {
                name: s.name,
                transport,
            },
            env,
            tools: s.tools.unwrap_or_default(),
            harnesses: s.harnesses,
            custody: s.custody,
        })
    }

    /// The server as the harness must start it, if it can run now.
    fn ready(&self, http: bool, helper: &str) -> Result<Server, String> {
        let Transport::Stdio { command, args } = &self.server.transport else {
            return if http {
                Ok(self.server.clone())
            } else {
                Err("this harness takes no HTTP servers".into())
            };
        };
        let info = std::fs::metadata(command).map_err(|e| format!("{command}: {e}"))?;
        if !info.is_file() || info.permissions().mode() & 0o111 == 0 {
            return Err(format!("{command} is not executable"));
        }
        let argv: Vec<String> = std::iter::once(command).chain(args).cloned().collect();
        if let Some(custody) = &self.custody {
            custody.check(&argv).map_err(|e| format!("custody: {e}"))?;
        }
        let mut launch = Vec::new();
        for (name, file) in &self.env {
            let value = std::fs::read_to_string(file)
                .map_err(|e| format!("env {name}: {}: {e}", file.display()))?;
            if value.trim().is_empty() || value.contains('\0') {
                return Err(format!("env {name}: {} holds no value", file.display()));
            }
            launch.extend(["--env-file".into(), format!("{name}={}", file.display())]);
        }
        for tool in &self.tools {
            launch.extend(["--tool".into(), tool.clone()]);
        }
        if launch.is_empty() {
            return Ok(self.server.clone());
        }
        launch.push("--mcp-exec".into());
        launch.extend(argv);
        Ok(Server {
            name: self.server.name.clone(),
            transport: Transport::Stdio {
                command: helper.into(),
                args: launch,
            },
        })
    }
}

impl Kit {
    /// The MCP servers to configure in `harness` for a native start: the
    /// controller (its command line is `OpenReq::mcp`), then the owner's
    /// servers for this harness that can run now. `http`: the harness takes
    /// HTTP servers. Writes the report.
    pub fn mcp_servers(&self, harness: &str, http: bool, controller: &[String]) -> Vec<Server> {
        let (helper, args) = controller
            .split_first()
            .map(|(c, a)| (c.clone(), a.to_vec()))
            .unwrap_or_default();
        let mut given = vec![Server {
            name: CONTROLLER.into(),
            transport: Transport::Stdio {
                command: helper.clone(),
                args,
            },
        }];
        let Some(Servers(list)) = &self.args.servers else {
            return given;
        };
        let mut report = Vec::new();
        for s in list {
            let name = &s.server.name;
            if s.harnesses
                .as_ref()
                .is_some_and(|h| !h.iter().any(|h| h == harness))
            {
                report.push(json!({ "name": name, "state": "not_selected" }));
                continue;
            }
            match s.ready(http, &helper) {
                Ok(server) => {
                    report.push(json!({ "name": name, "state": "configured" }));
                    given.push(server);
                }
                Err(reason) => {
                    eprintln!("MCP server {name} left out: {reason}");
                    report.push(json!({ "name": name, "state": "left_out", "reason": reason }));
                }
            }
        }
        self.report(&json!({ "harness": harness, "servers": report }));
        given
    }

    fn report(&self, report: &Value) {
        let path = self.args.state_dir.join(REPORT);
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        if let Err(e) =
            std::fs::write(&tmp, report.to_string()).and_then(|()| std::fs::rename(&tmp, &path))
        {
            eprintln!("{}: {e}", path.display());
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/servers.rs"]
mod tests;
