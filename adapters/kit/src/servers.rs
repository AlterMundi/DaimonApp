//! The MCP servers the daimon's owner selected for its harnesses (#1630):
//! one list for every adapter, from the file named by `--mcp-servers`.
//! The format is in docs/core-rewrite-entry.md.
//!
//! A malformed list stops the adapter at start. Afterwards each native start
//! gets the servers that can run now ([`Kit::mcp_servers`]); one that cannot
//! is left out, with its name and reason in `mcp-servers.json` in the state
//! directory, and the session runs without it. The adapter writes that report
//! ([`Kit::mcp_applied`]) once the harness runs with those servers.
//!
//! Reasons and errors name fields and positions, never a configured value.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use daimon_core::ids::ConversationId;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Kit;
use crate::custody::{Custody, private_bytes, secret};

/// The name of the controller's own MCP server; no other may take it.
pub const CONTROLLER: &str = "daimon";
/// The report of the latest native start, in the state directory.
pub const REPORT: &str = "mcp-servers.json";
/// The harnesses a server can be limited to.
pub const HARNESSES: [&str; 5] = ["claude", "codex", "goose", "antigravity", "muse"];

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
    /// Its only tools; all when empty.
    pub tools: Vec<String>,
}

/// What a native start gives the harness.
#[derive(Debug)]
pub struct Offer {
    /// The controller first, then the owner's servers that can run now.
    pub servers: Vec<Server>,
    /// Those the harness runs by its own very same definition
    /// ([`Offer::leave_to_harness`]).
    theirs: Vec<Server>,
    /// The DMK recall bindings among them, accepted (custody checked against
    /// the binding file): the server's name, its being and body.
    bound: Vec<(String, String, String)>,
    /// Those that lack only the Matrix body ([`Offer::waits`]).
    waits: Vec<String>,
    /// What the check of the Matrix body it would sign as said ([`Servers::body`]).
    body: Body,
    /// Which one the owner selected.
    embodiment: Option<String>,
    harness: String,
    report: Vec<Value>,
    /// What it was made for: the controller and the conversation.
    made_for: (Vec<String>, ConversationId),
}

impl Offer {
    /// The being and body of each accepted DMK recall binding it still
    /// gives: one left out ([`Offer::leave_out`]) vouches for no label.
    #[must_use]
    pub fn bodies(&self) -> Vec<(String, String)> {
        // Nor does any while the Matrix body is not verified.
        if self.unverified().is_some() {
            return Vec::new();
        }
        self.bound
            .iter()
            .map(|(_, being, body)| (being.clone(), body.clone()))
            .collect()
    }

    /// What becomes of each of the owner's servers, as it is reported: its name,
    /// its state, and why one is left out.
    pub(crate) fn said(&self) -> &[Value] {
        &self.report
    }

    /// Those left out only because the Matrix body is not verified now.
    pub(crate) fn waits(&self) -> &[String] {
        &self.waits
    }

    /// Why nothing is signed as this session's Matrix body now: its binding is
    /// not verified. None: it is, or the owner selected none for it.
    pub fn unverified(&self) -> Option<&str> {
        self.body.as_ref()?.as_ref().err().map(String::as_str)
    }

    /// It gives the attributed DMK write route: a `dmk_curate` server that
    /// gives `dmk_remember`, accepted for this harness, also where the
    /// harness runs it by its own definition.
    pub fn curates(&self) -> bool {
        self.servers.iter().chain(&self.theirs).any(|s| {
            s.name.contains("dmk_curate")
                && (s.tools.is_empty() || s.tools.iter().any(|t| t == "dmk_remember"))
        })
    }

    /// It gives this topic a Home publisher, named as the gate of a move reads
    /// it (`mcp:home`, `scripts/topic_acceptance.py`).
    pub fn publishes_home(&self) -> bool {
        let mut given = self.servers.iter().chain(&self.theirs);
        given.any(|s| s.name.contains("home"))
    }
}

/// A command line and the variables `/usr/bin/env` puts before it.
fn command_line<'a>(line: &[&'a str]) -> (BTreeMap<&'a str, &'a str>, Vec<&'a str>) {
    let mut env = BTreeMap::new();
    let mut rest = line;
    if let Some(("/usr/bin/env", mut after)) = line.split_first().map(|(c, a)| (*c, a)) {
        while let Some((name, value)) = after.first().and_then(|a| a.split_once('=')) {
            env.insert(name, value);
            after = &after[1..];
        }
        // An option of `env` itself: not taken apart.
        if after.first().is_some_and(|a| !a.starts_with('-')) {
            rest = after;
        } else {
            env.clear();
        }
    }
    (env, rest.to_vec())
}

impl Server {
    /// Whether a stdio server a harness defines (`command`, `args`, `env`)
    /// is this very one: the same program, arguments and variables, where the
    /// owner's selection adds nothing the harness would not keep (a list of
    /// tools, a secret by reference).
    #[must_use]
    pub fn is_the_same(&self, command: &str, args: &[&str], env: &BTreeMap<&str, &str>) -> bool {
        let Transport::Stdio { args: launch, .. } = &self.transport else {
            return false;
        };
        let Some(at) = launch.iter().position(|a| a == "--mcp-exec") else {
            return false;
        };
        if !self.tools.is_empty() || launch[..at].iter().any(|a| a == "--env-file") {
            return false;
        }
        let ours: Vec<&str> = launch[at + 1..].iter().map(String::as_str).collect();
        let theirs: Vec<&str> = std::iter::once(command)
            .chain(args.iter().copied())
            .collect();
        let (mut variables, line) = command_line(&theirs);
        for (name, value) in env {
            variables.entry(name).or_insert(value);
        }
        command_line(&ours) == (variables, line)
    }

    /// The command line of the program itself.
    fn line(&self) -> Option<Vec<String>> {
        let Transport::Stdio { args, .. } = &self.transport else {
            return None;
        };
        let at = args.iter().position(|a| a == "--mcp-exec")?;
        let ours: Vec<&str> = args[at + 1..].iter().map(String::as_str).collect();
        let (_, line) = command_line(&ours);
        Some(line.into_iter().map(String::from).collect())
    }

    /// Its calls go out as the Matrix body, checked before each one: the
    /// harness never runs it by a definition of its own, which has no check.
    #[must_use]
    pub fn signs(&self) -> bool {
        let Transport::Stdio { args, .. } = &self.transport else {
            return false;
        };
        let own = args.iter().take_while(|a| *a != "--mcp-exec");
        own.into_iter().any(|a| a == "--signs-as")
    }

    /// What it takes of an argument that gives all servers: its entry in the
    /// configuration, as JSON, and its name in the approvals.
    fn size(&self) -> usize {
        let config = match &self.transport {
            Transport::Stdio { command, args } => {
                json!({ "type": "stdio", "command": command, "args": args, "env": {} })
            }
            Transport::Http { url } => json!({ "type": "http", "url": url }),
        };
        json!({ &self.name: config }).to_string().len() + "mcp__,".len() + self.name.len()
    }
}

impl Offer {
    /// The owner's servers, without the controller.
    pub fn selected(&self) -> &[Server] {
        &self.servers[1..]
    }

    /// Leaves a server to the harness, whose own configuration defines the
    /// very same one: it is not given again, and the report says whose it is.
    /// One that signs ([`Server::signs`]) stays given.
    pub fn leave_to_harness(&mut self, name: &str) {
        let left = (self.servers.iter()).position(|s| s.name == name && !s.signs());
        if left.is_none() {
            return;
        }
        self.theirs.extend(left.map(|at| self.servers.remove(at)));
        for entry in self.report.iter_mut().filter(|e| e["name"] == name) {
            entry["provided_by"] = json!("harness");
        }
    }

    /// What the harness's own definition of a server left to it limits
    /// (`enabled_tools`), for the report. Null: nothing.
    pub fn kept_with(&mut self, name: &str, field: &str, value: &Value) {
        for entry in self.report.iter_mut().filter(|e| e["name"] == name) {
            if entry["provided_by"] == "harness" && !value.is_null() {
                entry[field] = value.clone();
            }
        }
    }

    /// Takes out a server this harness cannot run as selected.
    pub fn leave_out(&mut self, name: &str, reason: &str) {
        self.servers.retain(|s| s.name != name);
        self.bound.retain(|(server, _, _)| server != name);
        for entry in self.report.iter_mut().filter(|e| e["name"] == name) {
            *entry = json!({ "name": name, "state": "left_out", "reason": reason });
        }
    }
}

#[derive(Debug, Clone)]
struct Selected {
    server: Server,
    /// Variable → the file that holds its value.
    env: BTreeMap<String, PathBuf>,
    harnesses: Option<Vec<String>>,
    custody: Option<Custody>,
}

/// The Matrix body a harness signs as: None where the owner selected none for
/// it (no `matrix_chat` custody), else whether its binding is verified, or why
/// it is not.
pub(crate) type Body = Option<Result<(), String>>;

/// How the report says it.
fn said(body: &Result<(), String>) -> Value {
    match body {
        Ok(()) => json!({ "state": "verified" }),
        Err(reason) => json!({ "state": "unverified", "reason": reason }),
    }
}

/// Reads the list again and checks the body `harness` signs as: before each
/// call of a server that signs ([`crate::launch`]). A list that cannot be read
/// verifies none.
pub(crate) fn body_of(list: &Path, harness: &str) -> Result<(), String> {
    match Servers::load(list)?.body(harness) {
        Some(verdict) => verdict,
        None => Err("the owner's list selects no Matrix body any more".into()),
    }
}

/// The owner's list, and the file it is read from again at each native start.
#[derive(Debug, Clone, Default)]
pub struct Servers {
    path: PathBuf,
    list: Vec<Selected>,
}

/// How often the Matrix body is checked again while a harness runs, and how
/// many looks in a row must be against it.
const LOOK: std::time::Duration = std::time::Duration::from_secs(5);
const LASTS: u32 = 3;

/// What all servers may take together, the controller included. A harness can
/// get them as one argument, and Linux starts nothing with one of 128 KiB.
const ARGUMENT_MAX: usize = 64 * 1024;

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

/// The parse error without what the file holds, which may be a secret written
/// in the wrong place: only serde's own words about what it expected.
fn without_value(e: &serde_json::Error) -> String {
    let text = e.to_string();
    let kinds = [
        "invalid type",
        "invalid value",
        "invalid length",
        "unknown field",
        "unknown variant",
    ];
    if let Some(kind) = kinds.iter().find(|k| text.starts_with(**k)) {
        let expected = text.rfind(", expected").map_or("", |at| &text[at..]);
        return format!("{kind}{expected}");
    }
    if text.starts_with("missing field") || text.starts_with("duplicate field") {
        return text;
    }
    format!("not valid JSON at line {} column {}", e.line(), e.column())
}

fn word(s: &str, extra: &str) -> bool {
    s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_alphabetic() || (c == '_' && extra == "_"))
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

/// HTTPS, or HTTP on the loopback; nowhere a credential could be written.
pub(crate) fn endpoint(url: &str) -> bool {
    let loopback = ["http://127.0.0.1", "http://[::1]"].iter().any(|p| {
        url.strip_prefix(p)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
    });
    (loopback || url.len() > 8 && url.starts_with("https://"))
        && !url.contains(['?', '#', '@'])
        && !url.contains(|c: char| c.is_whitespace() || c.is_control())
}

impl Servers {
    /// The custody of the Matrix body `harness` signs as by this list, and the
    /// body it names.
    fn body_custody(&self, harness: &str) -> Option<(&Custody, &str)> {
        self.list.iter().find_map(|s| {
            let custody = s.custody.as_ref().filter(|_| s.chosen(harness))?;
            match custody {
                Custody::MatrixChat { embodiment_id, .. } => {
                    Some((custody, embodiment_id.as_str()))
                }
                _ => None,
            }
        })
    }

    /// The Matrix body `harness` signs as by this list, checked now.
    pub(crate) fn body(&self, harness: &str) -> Body {
        let (custody, _) = self.body_custody(harness)?;
        // That custody is of the body alone, whatever the conversation.
        Some(
            custody
                .command_line("", &[], &ConversationId::new(""))
                .map(|_| ()),
        )
    }

    /// The same, as the report says it.
    pub(crate) fn body_said(&self, harness: &str) -> Option<Value> {
        self.body(harness).map(|body| said(&body))
    }

    /// The first server of the list whose name has `part` and that gives the
    /// tool `tool` (all its tools, or that one).
    pub fn giving(&self, part: &str, tool: &str) -> Option<String> {
        let s = self.list.iter().find(|s| {
            s.server.name.contains(part)
                && (s.server.tools.is_empty() || s.server.tools.iter().any(|t| t == tool))
        })?;
        Some(s.server.name.clone())
    }

    /// Reads the owner's list, a private file of this user. The error says
    /// what is wrong and where, never a value.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes =
            private_bytes(path, 1024 * 1024).map_err(|e| format!("MCP server list: {e}"))?;
        let list = daimon_core::release::resolved(bytes)
            .and_then(|bytes| Self::parse(&bytes))
            .map_err(|e| format!("MCP server list: {e}"))?;
        let path = path.to_path_buf();
        Ok(Self { path, ..list })
    }

    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let list: ListFile = serde_json::from_slice(bytes).map_err(|e| without_value(&e))?;
        let mut names: Vec<String> = vec![CONTROLLER.into()];
        let mut servers = Vec::new();
        for (n, s) in list.servers.into_iter().enumerate() {
            let at = |e: &str| format!("server {}: {e}", n + 1);
            // "__" separates server and tool in the names harnesses build.
            if !word(&s.name, "_-") || s.name.contains("__") {
                return Err(at("invalid name"));
            }
            let key = s.name.to_ascii_lowercase();
            if key == CONTROLLER {
                return Err(at("the name belongs to the controller"));
            }
            if names.contains(&key) {
                return Err(at("the name is used twice"));
            }
            names.push(key);
            servers.push(Selected::new(s).map_err(|e| at(&e))?);
        }
        Ok(Self {
            list: servers,
            ..Self::default()
        })
    }
}

impl Selected {
    /// The owner selected it for this harness.
    fn chosen(&self, harness: &str) -> bool {
        let named = self.harnesses.as_ref();
        named.is_none_or(|h| h.iter().any(|h| h == harness))
    }

    /// What it does goes out as the body: the tribe's mail, the attributed
    /// memory writes, the Matrix foundation's tools. Reading memory does not.
    fn signs(&self) -> bool {
        let name = &self.server.name;
        matches!(self.custody, Some(Custody::MatrixChat { .. }))
            || ["dmk_curate", "matrix"].iter().any(|n| name.contains(n))
    }

    fn new(s: ServerFile) -> Result<Self, String> {
        let brings_command = s.custody.as_ref().is_some_and(Custody::brings_command);
        let transport = match (s.command, s.url) {
            (None, None) if brings_command && s.args.is_none() => Transport::Stdio {
                command: String::new(),
                args: Vec::new(),
            },
            _ if brings_command => {
                return Err("the custody's connection is the command: give no other".into());
            }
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
        if let (Some(custody), Transport::Stdio { args, .. }) = (&s.custody, &transport) {
            custody.well_formed(args)?;
        }
        let mut env = BTreeMap::new();
        for (name, secret) in s.env {
            if !word(&name, "_") {
                return Err("env has an invalid variable name".into());
            }
            if !secret.file.is_absolute() {
                return Err("env: file must be an absolute path".into());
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
            if chosen.iter().any(|h| !HARNESSES.contains(&h.as_str())) {
                return Err(format!("unknown harness (known: {})", HARNESSES.join(", ")));
            }
        }
        Ok(Self {
            server: Server {
                name: s.name,
                transport,
                tools: s.tools.unwrap_or_default(),
            },
            env,
            harnesses: s.harnesses,
            custody: s.custody,
        })
    }

    /// The server as the harness must start it, if it can run now; none when
    /// the conversation has no such server. Every program starts through the
    /// helper, which gives it none of the harness's environment.
    fn ready(
        &self,
        helper: &str,
        home: Option<&str>,
        conversation: &ConversationId,
        signs_as: Option<&str>,
    ) -> Result<Option<Server>, String> {
        let Transport::Stdio { command, args } = &self.server.transport else {
            return Ok(Some(self.server.clone()));
        };
        let line = match &self.custody {
            None => std::iter::once(command).chain(args).cloned().collect(),
            Some(custody) => match custody.command_line(command, args, conversation) {
                Ok(Some(line)) => line,
                Ok(None) => return Ok(None),
                Err(e) => return Err(format!("custody: {e}")),
            },
        };
        let info = std::fs::metadata(&line[0]).map_err(|e| format!("command: {e}"))?;
        if !info.is_file() || info.permissions().mode() & 0o111 == 0 {
            return Err("command: not an executable file".into());
        }
        let mut launch = Vec::new();
        if let Some(home) = home {
            launch.extend(["--env".into(), format!("HOME={home}")]);
        }
        for (name, file) in &self.env {
            let value = secret(file).map_err(|e| format!("env: {e}"))?;
            if value.is_empty() || value.contains('\0') {
                return Err("env: the file holds no value".into());
            }
            launch.extend(["--env-file".into(), format!("{name}={}", file.display())]);
        }
        for tool in &self.server.tools {
            launch.extend(["--tool".into(), tool.clone()]);
        }
        if let Some(of) = signs_as.filter(|_| self.signs()) {
            launch.extend(["--signs-as".into(), of.into()]);
        }
        launch.push("--mcp-exec".into());
        launch.extend(line);
        Ok(Some(Server {
            name: self.server.name.clone(),
            transport: Transport::Stdio {
                command: helper.into(),
                args: launch,
            },
            tools: self.server.tools.clone(),
        }))
    }
}

impl Kit {
    /// The MCP servers to configure in the harness for a native start of
    /// `conversation`: the controller (its command line is `OpenReq::mcp`),
    /// then the owner's servers for this harness and conversation that can run
    /// now. Once the harness runs with them, [`Kit::mcp_applied`] reports it.
    pub fn mcp_servers(&self, controller: &[String], conversation: &ConversationId) -> Offer {
        let harness = self.listed_as;
        // The offer an open prepared for this same start, once: the body
        // block was told from it, so the harness starts with that result.
        if let Ok(mut prepared) = self.prepared.lock()
            && let Some(offer) = prepared.take_if(|o| {
                o.harness == harness && o.made_for.0 == controller && &o.made_for.1 == conversation
            })
        {
            return offer;
        }
        offer_for(&self.args, harness, controller, conversation)
    }
}

/// The offer of the owner's servers for `harness` and `conversation`, from
/// the adapter's configuration (`Kit::mcp_servers`).
pub(crate) fn offer_for(
    config: &crate::Args,
    harness: &str,
    controller: &[String],
    conversation: &ConversationId,
) -> Offer {
    {
        let (helper, args) = controller
            .split_first()
            .map(|(c, a)| (c.clone(), a.to_vec()))
            .unwrap_or_default();
        let mut offer = Offer {
            servers: vec![Server {
                name: CONTROLLER.into(),
                transport: Transport::Stdio {
                    command: helper.clone(),
                    args,
                },
                tools: Vec::new(),
            }],
            theirs: Vec::new(),
            bound: Vec::new(),
            body: None,
            embodiment: None,
            harness: harness.into(),
            report: Vec::new(),
            waits: Vec::new(),
            made_for: (controller.to_vec(), conversation.clone()),
        };
        let home = config.env.iter().rev().find(|(k, _)| k == "HOME");
        let home = home.map(|(_, v)| v.as_str());
        // The list as it is now: what it no longer holds is not given, and
        // without a list that can be read nothing of the owner's is.
        let (list, unread) = match config.servers.as_ref().map(|s| Servers::load(&s.path)) {
            None => (Vec::new(), None),
            Some(Ok(now)) => (now.list, None),
            Some(Err(e)) => {
                let known = config.servers.clone().unwrap_or_default();
                (known.list, Some(e))
            }
        };
        let known = Servers {
            list,
            ..Servers::default()
        };
        // With no list that can be read nothing is verified.
        offer.body = match (known.body(harness), &unread) {
            (Some(_), Some(e)) => Some(Err(e.clone())),
            (body, _) => body,
        };
        offer.embodiment = known.body_custody(harness).map(|(_, id)| id.to_owned());
        let list = known.list;
        let signs_as = config.servers.as_ref().filter(|_| offer.body.is_some());
        let signs_as = signs_as.map(|s| format!("{harness}={}", s.path.display()));
        let unverified = offer.unverified().map(str::to_string);
        let mut room = ARGUMENT_MAX.saturating_sub(offer.servers[0].size());
        for s in &list {
            let name = &s.server.name;
            let chosen = s.chosen(harness);
            let ready = match &unread {
                Some(e) => Err(e.clone()),
                None if chosen => s
                    .custody
                    .as_ref()
                    .map_or(Ok(()), |c| c.serves(harness))
                    .and_then(|()| match &unverified {
                        // Of the body's own server, below: its own reason.
                        Some(why)
                            if s.signs()
                                && !s.custody.as_ref().is_some_and(Custody::brings_command) =>
                        {
                            let rest = s.ready(&helper, home, conversation, signs_as.as_deref());
                            if matches!(rest, Ok(Some(_))) {
                                offer.waits.push(name.clone());
                            }
                            Err(format!(
                                "the Matrix body it signs as is not verified: {why}"
                            ))
                        }
                        _ => Ok(()),
                    })
                    .and_then(|()| s.ready(&helper, home, conversation, signs_as.as_deref()))
                    .and_then(|s| {
                        let size = s.as_ref().map_or(0, Server::size);
                        room = room.checked_sub(size).ok_or(
                            "with the servers before it, it is too long to start a harness with",
                        )?;
                        Ok(s)
                    }),
                None => Ok(None),
            };
            offer.report.push(match ready {
                Ok(Some(server)) => {
                    if let Some(Custody::DmkRecall {
                        being_ref,
                        body_ref,
                        ..
                    }) = &s.custody
                    {
                        offer.bound.push((
                            server.name.clone(),
                            being_ref.clone(),
                            body_ref.clone(),
                        ));
                    }
                    offer.servers.push(server);
                    json!({ "name": name, "state": "configured" })
                }
                Ok(None) => json!({ "name": name, "state": "not_selected" }),
                Err(reason) => json!({ "name": name, "state": "left_out", "reason": reason }),
            });
        }
        offer
    }
}

/// Whether an adapter wrote this file: a report names its harness (one of the
/// plugins did not before #1892), which an owner's list cannot.
fn is_report(path: &Path) -> bool {
    let body = std::fs::read(path).ok();
    let body: Option<Value> = body.and_then(|b| serde_json::from_slice(&b).ok());
    body.is_some_and(|b| b["harness"].is_string() || b["plugins"].is_array())
}

impl Kit {
    /// The harness could not start again: what it ran with before is not what
    /// runs now. Only what an adapter wrote is removed.
    pub(crate) fn withdraw_reports(&self) {
        for name in [
            REPORT,
            "models.json",
            crate::plugins::REPORT,
            "skills.json",
            "model.json",
            "seat.json",
            "harness.json",
            "context.json",
        ] {
            let path = self.args.state_dir.join(name);
            if is_report(&path) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// The harness now runs with these servers: writes the report.
    pub fn mcp_applied(&mut self, offer: &Offer) {
        self.their_servers = offer.theirs.iter().filter_map(Server::line).collect();
        if self.args.servers.is_none() {
            return;
        }
        for s in offer.report.iter().filter(|s| s["state"] == "left_out") {
            eprintln!("MCP server {} left out: {}", s["name"], s["reason"]);
        }
        let mut report = json!({ "harness": offer.harness, "servers": offer.report });
        if let Some(body) = &offer.body {
            report["body"] = said(body);
            report["body"]["embodiment_id"] = json!(offer.embodiment);
        }
        self.report(REPORT, &report);
    }

    /// Checks the Matrix body again while the harness runs, and reports in
    /// `body.now` what it is when that is not what the harness started with:
    /// the entry then starts it again at rest, with or without what signs. A
    /// verdict against it counts once it lasts, as its host may only be
    /// starting again; until then each call is refused by itself.
    pub(crate) fn watch_body(&mut self) {
        let harness = self.listed_as;
        if self.body_look.is_some_and(|at| at.elapsed() < LOOK) {
            return;
        }
        self.body_look = Some(std::time::Instant::now());
        let Some(list) = &self.args.servers else {
            return;
        };
        if list.body(harness).is_none() {
            return;
        }
        let now = body_of(&list.path, harness);
        self.body_against = if now.is_ok() {
            0
        } else {
            self.body_against + 1
        };
        if (1..LASTS).contains(&self.body_against) {
            return;
        }
        let path = self.args.state_dir.join(REPORT);
        let before = std::fs::read(&path).ok();
        let Some(mut report) = before.and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
            return;
        };
        let Some(body) = report["body"].as_object_mut() else {
            return;
        };
        let (now, was) = (said(&now), body.get("now").cloned());
        let started_so = body["state"] == now["state"];
        if started_so && was.is_some() {
            body.remove("now");
        } else if !started_so && was.as_ref() != Some(&now) {
            body.insert("now".into(), now);
        } else {
            return;
        }
        self.report(REPORT, &report);
    }

    /// What the harness itself says of the servers it was `given`: the ones it
    /// has connected, or None where it does not say, which is never deduced.
    /// The model is told of the others with each prompt. One that is not of
    /// the owner's list is the core's own, reported apart (`core`), also where
    /// there is no list, once it was missing.
    pub fn mcp_connected(&mut self, given: &[String], connected: Option<&[String]>) {
        self.not_connected = connected.map_or_else(Vec::new, |c| {
            given.iter().filter(|n| !c.contains(n)).cloned().collect()
        });
        let path = self.args.state_dir.join(REPORT);
        let before = std::fs::read(&path).ok();
        let before = before.and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let mut report = before.clone().unwrap_or_else(|| json!({ "servers": [] }));
        let listed: Vec<Value> = report["servers"]
            .as_array()
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let own = given
            .iter()
            .filter(|n| !listed.iter().any(|s| s["name"] == n.as_str()));
        let own: Vec<Value> = own
            .zip(std::iter::repeat(connected))
            .filter_map(|(n, c)| Some(json!({ "name": n, "connected": c?.contains(n) })))
            .collect();
        let missing = own.iter().any(|s| s["connected"] == false);
        report["core"] = json!(own);
        for s in report["servers"].as_array_mut().into_iter().flatten() {
            let configured = s["state"] == "configured";
            if let Some(s) = s.as_object_mut().filter(|_| configured) {
                s.remove("connected");
                if let Some(c) = connected {
                    let has = c.iter().any(|n| s["name"] == **n);
                    s.insert("connected".into(), json!(has));
                }
            }
        }
        let kept = before.is_some() || missing;
        if kept && before.as_ref() != Some(&report) {
            self.report(REPORT, &report);
        }
    }

    /// Writes a report of the running harness, whole or not at all, under the
    /// name the entry started this adapter for.
    pub fn report(&self, name: &str, report: &Value) {
        let mut report = report.clone();
        if let Some(harness) = &self.args.harness {
            report["harness"] = json!(harness);
        }
        let path = self.args.state_dir.join(name);
        if path.symlink_metadata().is_ok() && !is_report(&path) {
            eprintln!("{name}: what is there is not a report of an adapter: left as it is");
            return;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        if let Err(e) =
            std::fs::write(&tmp, report.to_string()).and_then(|()| std::fs::rename(&tmp, &path))
        {
            eprintln!("{name}: {e}");
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/servers.rs"]
mod tests;
