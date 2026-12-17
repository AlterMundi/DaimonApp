//! What only Goose (`goose acp`, #1632) has beside the protocol the family
//! shares: the one account it may use, a home of its own, the owner's MCP
//! servers as its whole selection, its steer, and what its refusals mean.
//!
//! Goose takes a provider, a key and extensions from its environment, from
//! its configuration and from `/etc/goose`. Here all of it comes from the
//! adapter's options, and Goose starts only where nothing else can decide.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use daimon_adapter_kit::{Args, End, Native, SteerAnswer, custody};
use daimon_core::ids::AttemptId;
use serde_json::{Value, json};

/// The official endpoint: `deepseek` is served nowhere else.
const DEEPSEEK: &str = "https://api.deepseek.com";
/// What Goose is given of the configured environment. Anything else could
/// choose an account or a way to it (`GOOSE_*`, `OPENAI_*`, a proxy).
const ENVIRONMENT: [&str; 6] = ["HOME", "PATH", "LANG", "LC_ALL", "TZ", "TMPDIR"];
/// A configuration every Goose of this machine reads, whatever its home.
const MACHINE_CONFIG: &str = "/etc/goose/config.yaml";
const MAX_KEY: usize = 4096;
/// How Goose tells an error of its provider as if it were the answer.
const FAULT: &str = "Ran into this error: ";

pub(crate) const METHODS: &str = "_goose/unstable/session/";

/// The one account of this adapter. Goose reaches both kinds through its
/// OpenAI-compatible client.
pub(crate) struct Provider {
    host: String,
    model: String,
    key: String,
}

impl Provider {
    /// The account exactly as the options name it. The reason never holds a
    /// value that could be a secret.
    pub(crate) fn of(args: &Args) -> Result<Self, String> {
        let option = |name: &str| {
            let value = args.option(name).filter(|v| !v.is_empty());
            value.ok_or_else(|| format!("goose needs its provider's {name} (--option {name}=...)"))
        };
        let (name, host) = (option("provider")?, option("host")?);
        let served = match name {
            "deepseek" => host == DEEPSEEK,
            "local" => host.strip_prefix("http://127.0.0.1:").is_some_and(|port| {
                port.parse::<u16>()
                    .is_ok_and(|n| n > 0 && n.to_string() == port)
            }),
            _ => return Err("goose: unknown provider (known: deepseek, local)".into()),
        };
        if !served {
            return Err(format!(
                "goose: {name} is not at the configured host (deepseek: {DEEPSEEK}, local: http://127.0.0.1:PORT)"
            ));
        }
        if name == "deepseek" && args.option("pay-per-use") != Some("allowed") {
            return Err(
                "goose: deepseek is paid per use, and the owner has not allowed that (pay_per_use)"
                    .into(),
            );
        }
        let key = custody::secret(Path::new(option("key-file")?))
            .map_err(|e| format!("goose: the key of the provider: {e}"))?;
        if key.is_empty() || key.len() > MAX_KEY || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("goose: the file of the provider's key holds no key".into());
        }
        Ok(Self {
            host: host.into(),
            model: option("model")?.into(),
            key,
        })
    }

    /// What Goose gets over the configured environment.
    pub(crate) fn environment(&self, root: &Path) -> Vec<(String, String)> {
        let root = root.display().to_string();
        [
            ("HOME", root.as_str()),
            ("GOOSE_PATH_ROOT", &root),
            ("GOOSE_PROVIDER", "openai"),
            ("GOOSE_MODEL", &self.model),
            ("OPENAI_HOST", &self.host),
            ("OPENAI_API_KEY", &self.key),
            // Its tools are only the owner's servers.
            ("GOOSE_MODE", "auto"),
            ("GOOSE_DISABLE_KEYRING", "1"),
            ("GOOSE_DISABLE_SESSION_NAMING", "true"),
            ("GOOSE_DISABLE_SKILLS", "true"),
            ("GOOSE_SLASH_COMMANDS_ENABLED", "false"),
            ("GOOSE_TELEMETRY_OFF", "1"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .to_vec()
    }

    /// The agent works with this account's client and no other.
    pub(crate) fn selected(state: &Value) -> Result<(), String> {
        let options = state["configOptions"].as_array();
        let provider = options.and_then(|o| o.iter().find(|o| o["id"] == "provider"));
        match provider.map(|p| &p["currentValue"]) {
            Some(v) if v == "openai" => Ok(()),
            _ => Err("goose did not take the configured provider".into()),
        }
    }

    fn redacted(&self, text: &str) -> String {
        text.replace(&self.key, "[redacted]")
    }
}

/// What can be checked before anything starts.
pub(crate) fn check(args: &Args) -> Result<(), String> {
    if let Some((name, _)) = args
        .env
        .iter()
        .find(|(k, _)| !ENVIRONMENT.contains(&k.as_str()))
    {
        return Err(format!(
            "goose takes no {name} from its environment (only {})",
            ENVIRONMENT.join(", ")
        ));
    }
    Provider::of(args).map(drop)
}

/// The first thing that Goose would run or obey beside its options when it
/// starts in `workspace`: the machine's configuration, and the plugins of a
/// project, whose hooks are commands.
fn foreign(machine: &Path, workspace: &Path) -> Option<PathBuf> {
    let plugins = workspace.join(".agents").join("plugins");
    let any = std::fs::read_dir(&plugins).is_ok_and(|mut d| d.next().is_some());
    machine
        .exists()
        .then(|| machine.to_path_buf())
        .or_else(|| any.then_some(plugins))
}

pub(crate) fn alone(workspace: &Path) -> Result<(), String> {
    foreign(Path::new(MACHINE_CONFIG), workspace).map_or(Ok(()), |path| {
        Err(format!(
            "goose would also obey what is not the owner's selection: {}",
            path.display()
        ))
    })
}

/// Goose's own directory: its sessions stay, and no configuration does.
pub(crate) fn home(state_dir: &Path) -> Result<PathBuf, String> {
    let root = state_dir.join("goose");
    let made = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root);
    made.map_err(|e| format!("goose's directory: {e}"))?;
    for kept in ["config", ".config", ".agents"] {
        match std::fs::remove_dir_all(root.join(kept)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("goose's {kept}: {e}"));
            }
            _ => {}
        }
    }
    Ok(root)
}

/// The names and keys of the servers a session has, as Goose lists them.
pub(crate) fn servers(list: &Value) -> Result<Vec<(String, String)>, String> {
    let entries = list["extensions"]
        .as_array()
        .ok_or("goose does not list its extensions")?;
    let of = |e: &Value| {
        let name = e["extension"]["server"]["name"].as_str();
        let key = e["extensionKey"].as_str().unwrap_or_default().to_string();
        // Anything but a server has no such name, and is never wanted.
        (name.unwrap_or_default().to_string(), key)
    };
    Ok(entries.iter().map(of).collect())
}

/// A server that a stored session still has and the owner no longer selected,
/// in a form that runs nothing.
pub(crate) fn stub(name: &str) -> Value {
    json!({ "name": name, "command": "/bin/false", "args": [], "env": [] })
}

/// Goose says that a steer is queued; only its own message in the run says
/// that the model got it. What is still queued when the run ends is dropped.
#[derive(Default)]
pub(crate) struct Steers {
    /// The run a steer can join.
    run: Option<String>,
    /// The steers it queued, by its id of their message.
    queued: HashMap<String, AttemptId>,
    /// Messages it took before it answered for them.
    taken: HashSet<String>,
}

impl Steers {
    pub(crate) fn run(&self) -> Option<&str> {
        self.run.as_deref()
    }

    /// Its answer to a steer.
    pub(crate) fn answered(&mut self, attempt: AttemptId, answer: &Value, out: &mut Vec<Native>) {
        let message = answer["result"]["messageId"].as_str().unwrap_or_default();
        let running =
            self.run.is_some() && self.run.as_deref() == answer["result"]["runId"].as_str();
        let answer = if self.taken.remove(message) {
            SteerAnswer::Joined
        } else if running && !message.is_empty() {
            self.queued.insert(message.into(), attempt);
            return;
        } else {
            SteerAnswer::Declined
        };
        out.push(Native::SteerAck { attempt, answer });
    }

    /// What an update tells about runs and steers; true when that is all.
    pub(crate) fn update(&mut self, u: &Value, out: &mut Vec<Native>) -> bool {
        let goose = &u["_meta"]["goose"];
        if u["sessionUpdate"] == "session_info_update" {
            if let Some(run) = goose.get("activeRunId") {
                self.run = run.as_str().map(str::to_string);
            }
            return true;
        }
        if u["sessionUpdate"] != "user_message_chunk" || goose["steer"] != true {
            return false;
        }
        let message = u["messageId"].as_str().unwrap_or_default();
        match self.queued.remove(message) {
            Some(attempt) => out.push(Native::SteerAck {
                attempt,
                answer: SteerAnswer::Joined,
            }),
            None => {
                self.taken.insert(message.into());
            }
        }
        true
    }

    /// The run is over.
    pub(crate) fn over(&mut self, out: &mut Vec<Native>) {
        self.run = None;
        self.taken.clear();
        out.extend(self.queued.drain().map(|(_, attempt)| Native::SteerAck {
            attempt,
            answer: SteerAnswer::Declined,
        }));
    }
}

/// The text of an error that Goose writes where the answer goes. The model's
/// own messages name the model.
pub(crate) fn fault(u: &Value) -> Option<String> {
    let text = u["content"]["text"].as_str()?.strip_prefix(FAULT)?;
    let own = u["sessionUpdate"] == "agent_message_chunk"
        && u["_meta"]["goose"].get("inference").is_none();
    own.then(|| text.to_string())
}

/// How a `session/prompt` error ends its turn. `worked`: the model had
/// written, thought or called a tool. Goose itself tried a busy provider
/// several times before it says so.
pub(crate) fn refusal(error: &Value, fault: Option<&str>, worked: bool, by: &Provider) -> End {
    let message = error["message"].as_str().unwrap_or_default();
    let said = fault.unwrap_or_else(|| message.strip_prefix(FAULT).unwrap_or(message));
    eprintln!("goose: {}", by.redacted(said));
    if error["data"]["reason"] == "credits_exhausted" {
        return End::Quota {
            reset: None,
            worked,
        };
    }
    if worked {
        return End::Failed(format!("session/prompt: {}", by.redacted(said)));
    }
    let busy = ["Rate limit exceeded", "Server error"];
    if busy.iter().any(|b| said.starts_with(b)) {
        End::Busy
    } else {
        End::Unavailable
    }
}

#[cfg(test)]
#[path = "../tests/unit/goose.rs"]
mod tests;
