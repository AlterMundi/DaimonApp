//! Custody validators of owner-selected MCP servers ([`crate::servers`]): the
//! checks the old engine makes before it registers the same server, no more.
//! Like the old engine, each writes the validated selector into the server's
//! command line itself, so the server cannot be started with another.

use std::io::Read as _;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use daimon_core::ids::ConversationId;
use serde::Deserialize;
use serde_json::Value;

const MATRIX_MODULE: [&str; 4] = ["-I", "-m", "daimon_matrix.agent_chat", "--binding"];
const MATRIX_METHODS: [&str; 4] = [
    "messaging.delivery",
    "messaging.inbox",
    "messaging.reply",
    "messaging.send",
];

/// What must hold for a server to be given to a harness.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Custody {
    /// A file only its owner can read (`adapters/worker-pipes.mjs`); the
    /// server's last argument.
    PrivateFile {
        /// The file.
        path: PathBuf,
    },
    /// The skills catalog: the owner's directory, writable by nobody else
    /// (`adapters/acp/shared-skills.mjs`); the server's last argument.
    SharedSkills {
        /// The catalog.
        directory: PathBuf,
    },
    /// A DMK recall binding of this being and body, as `--binding`
    /// (`adapters/acp/shared-memory.mjs`).
    DmkRecall {
        /// The binding file.
        binding: PathBuf,
        /// The being it must name.
        being_ref: String,
        /// The body it must name.
        body_ref: String,
    },
    /// The current Home publisher grant of the conversation's own topic, as
    /// `--base` and `--credential` (`src/home_publisher.rs`).
    HomePublisher {
        /// The chat whose topics may hold grants.
        chat_id: i64,
        /// The receiving Gateway's origin.
        base: String,
        /// The directory of credentials, `TOPIC.json` each.
        grants: PathBuf,
    },
    /// The old Gateway's general duties for a conversation the new core owns
    /// (#1785): its `interaction_controller` (`daimon-gateway --new-core-mcp
    /// CONFIG CHAT:THREAD`), for the conversation's own topic in this chat.
    /// The Gateway authorizes every call (its configured general, owned by the
    /// new core); here only the conversation is written in.
    GatewayController {
        /// The Gateway's configuration (it names the owner socket).
        config: PathBuf,
        /// The chat whose topics may be given it.
        chat_id: i64,
    },
    /// The messaging grant of this body, on the runtime that observes it
    /// (`adapters/acp/matrix-messaging.mjs`). The connection is the command.
    MatrixChat {
        /// The connection file.
        connection: PathBuf,
        /// The body's authenticated observation binding.
        observation: PathBuf,
        /// The being.
        being_ref: String,
        /// The body.
        embodiment_id: String,
        /// Its incarnation.
        incarnation_id: String,
        /// The body's tribe socket, when it is not beside the socket it is
        /// observed on: another process of the same runtime serves it.
        #[serde(default)]
        messaging_socket: Option<PathBuf>,
        /// Tool schemas as plain objects, for the harnesses that need them.
        #[serde(default)]
        object_tool_schemas: bool,
    },
}

/// The bytes of a regular file of this user that nobody else can read,
/// reached by no symbolic link and having no other name. It never waits for a
/// writer, and the error does not name the path.
pub(crate) fn private_bytes(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let at = |e: std::io::Error| format!("the file cannot be read: {e}");
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
        .map_err(at)?;
    let info = file.metadata().map_err(at)?;
    if !info.is_file() || !own(&info) || info.mode() & 0o077 != 0 || info.nlink() != 1 {
        return Err("not a private file of this user (its own, mode 0600, one name)".into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).map_err(at)?;
    if bytes.len() as u64 > limit {
        return Err(format!("the file exceeds {limit} bytes"));
    }
    Ok(bytes)
}

/// The value a secret's file holds.
pub(crate) fn secret(path: &Path) -> Result<String, String> {
    String::from_utf8(private_bytes(path, 64 * 1024)?)
        .map(|v| v.trim().to_string())
        .map_err(|_| "the file is not text".into())
}

pub(crate) fn own(info: &std::fs::Metadata) -> bool {
    info.uid() == rustix::process::getuid().as_raw()
}

/// A directory of this user that nobody else can write.
pub(crate) fn own_directory(path: &Path) -> Result<(), String> {
    let info = std::fs::metadata(path).map_err(|e| format!("the directory cannot be read: {e}"))?;
    require(
        info.is_dir() && own(&info) && info.mode() & 0o022 == 0,
        "not a directory only this user can write",
    )
}

/// A private JSON file. Its content never reaches the error.
fn private_json(path: &Path, limit: u64) -> Result<Value, String> {
    serde_json::from_slice(&private_bytes(path, limit)?).map_err(|_| "the file is not JSON".into())
}

fn require(ok: bool, reason: &str) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| reason.to_string())
}

/// `arg` could be read as the option `flag`: itself, `flag=...` or an
/// abbreviation (`--`, which would hide the options after it, is one).
fn selects(arg: &str, flag: &str) -> bool {
    let key = arg.split_once('=').map_or(arg, |(k, _)| k);
    key.len() >= 2 && flag.starts_with(key)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn absolute<'a>(v: &'a Value, reason: &str) -> Result<&'a Path, String> {
    v.as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| reason.to_string())
}

impl Custody {
    /// The connection file is the server's whole command.
    pub(crate) fn brings_command(&self) -> bool {
        matches!(self, Self::MatrixChat { .. })
    }

    /// Refuses what the owner's list cannot mean: a relative path, or
    /// arguments that select what custody selects.
    pub(crate) fn well_formed(&self, args: &[String]) -> Result<(), String> {
        let (paths, flags): (Vec<&PathBuf>, &[&str]) = match self {
            Self::PrivateFile { path } => (vec![path], &[]),
            Self::SharedSkills { directory } => (vec![directory], &[]),
            Self::DmkRecall { binding, .. } => (vec![binding], &["--binding"]),
            Self::HomePublisher { base, grants, .. } => {
                require(
                    crate::servers::endpoint(base),
                    "custody: base must be https, or http on the loopback",
                )?;
                (vec![grants], &["--base", "--credential"])
            }
            Self::MatrixChat {
                connection,
                observation,
                messaging_socket,
                ..
            } => (
                [connection, observation]
                    .into_iter()
                    .chain(messaging_socket)
                    .collect(),
                &[],
            ),
            Self::GatewayController { config, .. } => (vec![config], &["--new-core-mcp"]),
        };
        require(
            paths.iter().all(|p| p.is_absolute()),
            "custody: paths must be absolute",
        )?;
        require(
            !args.iter().any(|a| flags.iter().any(|f| selects(a, f))),
            "args must not give an option that custody sets",
        )
    }

    /// A memory binding whose body is a harness's (`codex:itaca:compaii`) is
    /// given to that harness only: DMK names that body as the reader, so a
    /// list copied from another harness's topic would read as the other body.
    pub(crate) fn serves(&self, harness: &str) -> Result<(), String> {
        let Self::DmkRecall { body_ref, .. } = self else {
            return Ok(());
        };
        let named = body_ref.split(':').next().unwrap_or_default();
        require(
            named == harness || !crate::servers::HARNESSES.contains(&named),
            "custody: body_ref names the body of another harness",
        )
    }

    /// Checks custody and returns the server's whole command line, built here
    /// from what was checked; none when the conversation has no such server.
    pub(crate) fn command_line(
        &self,
        command: &str,
        args: &[String],
        conversation: &ConversationId,
    ) -> Result<Option<Vec<String>>, String> {
        let with = |selector: &[&str]| {
            let own = std::iter::once(command).chain(args.iter().map(String::as_str));
            Some(
                own.chain(selector.iter().copied())
                    .map(String::from)
                    .collect(),
            )
        };
        let text = |p: &Path| -> Result<String, String> {
            p.to_str()
                .map(String::from)
                .ok_or_else(|| "the path is not text".into())
        };
        Ok(match self {
            Self::PrivateFile { path } => {
                private_bytes(path, 1024 * 1024)?;
                with(&[&text(path)?])
            }
            Self::SharedSkills { directory } => {
                own_directory(directory)?;
                with(&[&text(directory)?])
            }
            Self::DmkRecall {
                binding,
                being_ref,
                body_ref,
            } => {
                dmk(&private_json(binding, 16 * 1024)?, being_ref, body_ref)?;
                with(&["--binding", &text(binding)?])
            }
            Self::HomePublisher {
                chat_id,
                base,
                grants,
            } => {
                let Some(topic) = topic(conversation, *chat_id) else {
                    return Ok(None);
                };
                let credential = grants.join(format!("{topic}.json"));
                home(&private_json(&credential, 4096)?)?;
                with(&["--base", base, "--credential", &text(&credential)?])
            }
            Self::GatewayController { config, chat_id } => {
                let Some(topic) = topic(conversation, *chat_id) else {
                    return Ok(None);
                };
                let info = std::fs::metadata(config)
                    .map_err(|e| format!("the Gateway configuration cannot be read: {e}"))?;
                require(
                    info.is_file() && own(&info) && info.mode() & 0o022 == 0,
                    "the Gateway configuration is not a file only this user can write",
                )?;
                let home = format!("{chat_id}:{topic}");
                with(&["--new-core-mcp", &text(config)?, &home])
            }
            Self::MatrixChat {
                connection,
                observation,
                being_ref,
                embodiment_id,
                incarnation_id,
                messaging_socket,
                object_tool_schemas,
            } => {
                let mut line = matrix(
                    connection,
                    observation,
                    messaging_socket.as_deref(),
                    [being_ref, embodiment_id, incarnation_id],
                )?;
                line.push("mcp".into());
                if *object_tool_schemas {
                    line.push("--object-tool-schemas".into());
                }
                Some(line)
            }
        })
    }
}

/// The topic of a conversation (`CHAT:TOPIC`, the core's own name for it) in
/// this chat.
fn topic(conversation: &ConversationId, chat_id: i64) -> Option<i64> {
    let (chat, topic) = conversation.as_str().split_once(':')?;
    (chat.parse() == Ok(chat_id)).then_some(())?;
    topic.parse().ok().filter(|t| *t > 0)
}

/// Why there is no memory when the kit was not updated first: what is missing and who can do it.
const NEEDS_DMK: &str = "this DaimonApp needs DMK v4 or later, and the memory binding is of another \
    version: whoever runs this installation updates DMK (docs/tribal-deployment.md)";

fn dmk(v: &Value, being_ref: &str, body_ref: &str) -> Result<(), String> {
    let pool = |p: &Value| {
        p["name"].as_str().is_some_and(|n| {
            n.len() <= 40
                && n.starts_with(|c: char| c.is_ascii_lowercase())
                && n.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
        })
    };
    require(v["schema"] == "dmk.deep-recall.binding/v1", NEEDS_DMK)?;
    require(
        v["being_ref"] == being_ref
            && v["body_ref"] == body_ref
            && v["pools"]
                .as_array()
                .is_some_and(|p| (1..=8).contains(&p.len()) && p.iter().all(pool)),
        "the memory binding is not of the selected being and body",
    )
}

fn home(v: &Value) -> Result<(), String> {
    let topic = |t: &str| {
        t.len() == 24
            && t.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    require(
        v["schema"] == "daimon.home-topic-publisher/v1"
            && v["topic"].as_str().is_some_and(topic)
            && v["authorization"].is_string(),
        "the Home credential is malformed",
    )?;
    require(
        // None: it stands until it is revoked.
        v.get("expires").is_none_or(|e| {
            e.as_i64()
                .is_some_and(|e| e.saturating_mul(1_000) > now_ms())
        }),
        "the Home credential has expired",
    )
}

/// The validated connection's command.
fn matrix(
    connection: &Path,
    observation: &Path,
    elsewhere: Option<&Path>,
    [being_ref, embodiment_id, incarnation_id]: [&String; 3],
) -> Result<Vec<String>, String> {
    const CONNECTION: &str = "the Matrix messaging connection is malformed";
    const BINDING: &str = "the Matrix messaging binding is malformed";
    const OBSERVATION: &str = "the Matrix observation binding is malformed";

    let connection = private_json(connection, 128 * 1024)?;
    let command: Vec<String> =
        serde_json::from_value(connection["command"].clone()).map_err(|_| CONNECTION)?;
    require(
        command.len() == 6
            && Path::new(&command[0]).is_absolute()
            && command[1..5] == MATRIX_MODULE
            && Path::new(&command[5]).is_absolute(),
        CONNECTION,
    )?;

    let binding = private_json(Path::new(&command[5]), 16 * 1024)?;
    require(binding["schema"] == "dm.agent-chat.binding/v1", BINDING)?;
    let client = private_json(absolute(&binding["client_config"], BINDING)?, 16 * 1024)?;
    let observer = private_json(observation, 32 * 1024)?;
    let runtime = &observer["observation"];
    let observed_client =
        private_json(absolute(&runtime["client_config"], OBSERVATION)?, 16 * 1024)?;

    let socket = |v: &Value, reason: &str| -> Result<PathBuf, String> {
        let path = std::fs::canonicalize(absolute(v, reason)?)
            .map_err(|e| format!("Matrix runtime socket: {e}"))?;
        let is_socket = std::fs::metadata(&path).is_ok_and(|m| m.file_type().is_socket());
        require(is_socket, "the Matrix runtime socket is not a socket")?;
        Ok(path)
    };
    let messaging = socket(&binding["socket"], BINDING)?;
    let observing = socket(&runtime["socket"], OBSERVATION)?;
    let standalone_tribe = observing.file_name().is_some_and(|n| n == "matrix.sock")
        && messaging == observing.with_file_name("tribe.sock");
    require(
        messaging == observing
            || standalone_tribe
            || elsewhere.is_some_and(|p| std::fs::canonicalize(p).is_ok_and(|p| p == messaging)),
        "Matrix messaging and identity observation are on different runtimes",
    )?;

    let server = &client["expected_server"];
    let same_server = [
        "body_ref",
        "embodiment_id",
        "incarnation_id",
        "principal_id",
    ]
    .iter()
    .all(|k| server[k].is_string() && server[k] == observed_client["expected_server"][k]);
    require(
        client["schema"] == "dm.local.client-config/v3"
            && observed_client["schema"] == client["schema"]
            && observer["source"]["being_ref"] == *being_ref
            && observer["source"]["embodiment_id"] == *embodiment_id
            && client["runtime_id"].is_string()
            && client["runtime_id"] == observed_client["runtime_id"]
            && server["embodiment_id"] == *embodiment_id
            && server["incarnation_id"] == *incarnation_id
            && same_server,
        "the Matrix messaging grant is not of the selected body",
    )?;
    let capability = &client["capability"];
    let mut methods: Vec<&str> = capability["methods"]
        .as_array()
        .map(|m| m.iter().map(|v| v.as_str().unwrap_or_default()).collect())
        .unwrap_or_default();
    methods.sort_unstable();
    require(
        current(capability) && capability["status"] == "active" && methods == MATRIX_METHODS,
        "the Matrix messaging grant is not active for exactly the messaging methods",
    )?;
    Ok(command)
}

/// The capability is within its validity, in either schema.
fn current(capability: &Value) -> bool {
    let now = now_ms();
    let begun = |v: &Value| v["not_before_ms"].as_i64().is_some_and(|t| t <= now);
    if capability["schema"] == "dm.local.capability/v1" {
        return begun(capability) && capability["not_after_ms"].as_i64().is_some_and(|t| now < t);
    }
    let validity = &capability["validity"];
    capability["schema"] == "dm.local.capability/v2"
        && begun(validity)
        && validity["mode"] == "until-revoked"
        && validity.as_object().is_some_and(|o| o.len() == 2)
}
