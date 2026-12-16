//! Custody validators of owner-selected MCP servers ([`crate::servers`]): the
//! checks the old engine makes before it registers the same server, no more.
//! Each also requires the server's command line to use exactly what was
//! validated, which the old engine ensures by building that command itself.

use std::io::Read as _;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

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
    /// A file only its owner can read (`adapters/worker-pipes.mjs`).
    PrivateFile {
        /// The file.
        path: PathBuf,
    },
    /// The skills catalog: the owner's directory, writable by nobody else
    /// (`adapters/acp/shared-skills.mjs`).
    SharedSkills {
        /// The catalog.
        directory: PathBuf,
    },
    /// A DMK recall binding of this being and body
    /// (`adapters/acp/shared-memory.mjs`).
    DmkRecall {
        /// The binding file.
        binding: PathBuf,
        /// The being it must name.
        being_ref: String,
        /// The body it must name.
        body_ref: String,
    },
    /// A current Home publisher grant (the old engine's `registration.mjs`).
    HomePublisher {
        /// The topic's credential.
        credential: PathBuf,
    },
    /// The messaging grant of this body, on the runtime that observes it
    /// (`adapters/acp/matrix-messaging.mjs`).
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
    },
}

/// The bytes of a regular file of this user that nobody else can read,
/// reached by no symbolic link and having no other name.
pub(crate) fn private_bytes(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let at = |e: std::io::Error| format!("{}: {e}", path.display());
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
        .map_err(at)?;
    let info = file.metadata().map_err(at)?;
    if !info.is_file() || !own(&info) || info.mode() & 0o077 != 0 || info.nlink() != 1 {
        return Err(format!(
            "{} is not a private file of this user (its own, mode 0600, one name)",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).map_err(at)?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} exceeds {limit} bytes", path.display()));
    }
    Ok(bytes)
}

fn own(info: &std::fs::Metadata) -> bool {
    info.uid() == rustix::process::getuid().as_raw()
}

/// A private JSON file. Its content never reaches the error.
fn private_json(path: &Path, limit: u64) -> Result<Value, String> {
    serde_json::from_slice(&private_bytes(path, limit)?)
        .map_err(|_| format!("{} is not JSON", path.display()))
}

fn require(ok: bool, reason: &str) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| reason.to_string())
}

/// The server's command line passes `path` as the value of `flag`.
fn uses(argv: &[String], flag: &str, path: &Path) -> Result<(), String> {
    require(
        argv.windows(2)
            .any(|w| w[0] == flag && Path::new(&w[1]) == path),
        &format!("the server is not given {flag} {}", path.display()),
    )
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
    /// Checks custody for the server started by `argv`; the reason if not.
    pub fn check(&self, argv: &[String]) -> Result<(), String> {
        match self {
            Self::PrivateFile { path } => {
                private_bytes(path, 1024 * 1024)?;
                require(
                    argv.iter().any(|a| Path::new(a) == path),
                    &format!("the server is not given {}", path.display()),
                )
            }
            Self::SharedSkills { directory } => {
                let info = std::fs::metadata(directory)
                    .map_err(|e| format!("{}: {e}", directory.display()))?;
                require(
                    info.is_dir() && own(&info) && info.mode() & 0o022 == 0,
                    &format!(
                        "{} is not a directory only this user can write",
                        directory.display()
                    ),
                )?;
                require(
                    argv.iter().any(|a| Path::new(a) == directory),
                    &format!("the server is not given {}", directory.display()),
                )
            }
            Self::DmkRecall {
                binding,
                being_ref,
                body_ref,
            } => {
                dmk(&private_json(binding, 16 * 1024)?, being_ref, body_ref)?;
                uses(argv, "--binding", binding)
            }
            Self::HomePublisher { credential } => {
                home(&private_json(credential, 4096)?)?;
                uses(argv, "--credential", credential)
            }
            Self::MatrixChat {
                connection,
                observation,
                being_ref,
                embodiment_id,
                incarnation_id,
            } => matrix(
                argv,
                connection,
                observation,
                [being_ref, embodiment_id, incarnation_id],
            ),
        }
    }
}

fn dmk(v: &Value, being_ref: &str, body_ref: &str) -> Result<(), String> {
    let pool = |p: &Value| {
        p["name"].as_str().is_some_and(|n| {
            n.len() <= 40
                && n.starts_with(|c: char| c.is_ascii_lowercase())
                && n.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
        })
    };
    require(
        v["schema"] == "hmk.deep-recall.binding/v1"
            && v["being_ref"] == being_ref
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
        v["expires"]
            .as_i64()
            .is_some_and(|e| e.saturating_mul(1_000) > now_ms()),
        "the Home credential has expired",
    )
}

fn matrix(
    argv: &[String],
    connection: &Path,
    observation: &Path,
    [being_ref, embodiment_id, incarnation_id]: [&String; 3],
) -> Result<(), String> {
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
    require(
        argv.windows(7)
            .any(|w| w[..6] == command[..] && w[6] == "mcp"),
        "the server does not run the validated Matrix connection",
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
        messaging == observing || standalone_tribe,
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
    )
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
