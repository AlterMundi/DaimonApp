//! What only Antigravity (`agy acp`) has beside the protocol the family
//! shares (#1629): its quota refusal and `agy usage`, its names for MCP tools,
//! the servers it starts by itself, and the images of a prompt.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use daimon_adapter_kit::{Args, End, Server};
use daimon_core::contract::TurnInput;
use daimon_core::model::Attachment;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// The refusal of an exhausted model quota, word for word. Its error code has
/// not been observed, so nothing else counts as one.
const QUOTA_REFUSAL: &str = "You have exhausted your quota on this model.";
const MAX_QUOTA_MESSAGE: usize = 2048;
const USAGE_DEADLINE: Duration = Duration::from_secs(8);
const MAX_USAGE_BYTES: u64 = 64 * 1024;
/// The kit's limit for the standing text (the owner's words, the body's
/// orientation and block, the kit's line), and the adapter's line.
const MAX_IDENTITY_BYTES: usize =
    daimon_adapter_kit::context::MAX_STANDING_BYTES + 2 + crate::SHORT_FIRST.len();
/// The images a harness takes, and their bounds in one prompt.
pub(crate) const IMAGES: [&str; 2] = ["image/png", "image/jpeg"];
const MAX_IMAGES: usize = 8;
const MAX_IMAGE_BYTES: u64 = 4 * 1024 * 1024;

/// How a `session/prompt` error ends its turn. `worked`: the agent had shown
/// any activity for it. Only a proven refusal may be sent again by itself.
/// With `accounts`, a 429 is one too: another account may take the prompt. Its
/// words prove nothing where they only contain those of a refusal.
pub(crate) fn refusal(
    error: &Value,
    worked: bool,
    args: &Args,
    model: &str,
    accounts: bool,
) -> End {
    let message = error["message"].as_str().unwrap_or_default();
    let status = |code: u64| error["code"] == code || error["data"]["status"] == code;
    if message.len() <= MAX_QUOTA_MESSAGE && (is_quota(message) || (accounts && status(429))) {
        let reset = instant(message);
        return End::Quota {
            reset: if worked {
                None
            } else {
                reset.or_else(|| usage(args).and_then(|u| reset_of(&u, model)))
            },
            worked,
        };
    }
    if !worked && (status(503) || status(529)) {
        return End::Busy;
    }
    End::Failed(format!("session/prompt: {error}"))
}

/// The refusal itself, alone or with its whole reset and nothing else: not a
/// text that quotes it, or says more.
fn is_quota(message: &str) -> bool {
    let Some(rest) = message.trim().strip_prefix(QUOTA_REFUSAL) else {
        return false;
    };
    let when = rest
        .strip_prefix(" It resets at ")
        .and_then(|r| r.strip_suffix('.'));
    rest.is_empty() || when.is_some_and(|at| utc(at).is_some())
}

/// Who asked for a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asker {
    /// The one person, conversation or module who wrote it.
    author: String,
    /// Where the answer goes and who reads it.
    place: String,
}

impl Asker {
    /// None when it is not one, or not known.
    pub(crate) fn of(inputs: &[TurnInput]) -> Option<Self> {
        let first = inputs.first()?;
        let same = |i: &TurnInput| i.author == first.author && i.place == first.place;
        Some(Self {
            author: first.author.clone(),
            place: first.place.clone().filter(|_| inputs.iter().all(same))?,
        })
    }
}

/// The agent ends a prompt when its work in the background is over only since
/// this version, by its own change log; before, any tool could report later.
const OLDEST: [u32; 3] = [1, 5, 15];

pub(crate) fn supported(init: &Value) -> Result<(), String> {
    let version = init["agentInfo"]["version"].as_str().unwrap_or_default();
    let parts: Option<Vec<u32>> = version.split('.').map(|p| p.parse().ok()).collect();
    if parts.is_some_and(|p| p.as_slice() >= OLDEST.as_slice()) {
        return Ok(());
    }
    Err(format!(
        "agy 1.5.15 or later is needed, and this is {version:?}"
    ))
}

/// Whether a tool call starts a daemon, which its prompt does not wait for: a
/// command or a schedule with `IsDaemon`. One of them without its arguments
/// may; a later update that names none tells nothing.
pub(crate) fn is_daemon(call: &Value) -> Option<bool> {
    if !matches!(
        call["name"].as_str(),
        None | Some("run_command" | "schedule")
    ) {
        return Some(false);
    }
    match call["rawInput"].as_object().filter(|raw| !raw.is_empty()) {
        Some(raw) => Some(!matches!(
            raw.get("IsDaemon"),
            None | Some(Value::Bool(false))
        )),
        None => (call["sessionUpdate"] != "tool_call_update").then_some(true),
    }
}

/// The milliseconds since the epoch of `YYYY-MM-DDTHH:MM:SS[.FRACTION]Z`.
pub(crate) fn utc(time: &str) -> Option<u64> {
    fn fields(text: &str, by: char, widths: [usize; 3]) -> Option<[u64; 3]> {
        let mut parts = text.split(by);
        let mut out = [0; 3];
        for (n, width) in out.iter_mut().zip(widths) {
            let digits = |p: &&str| p.len() == width && p.bytes().all(|b| b.is_ascii_digit());
            *n = parts.next().filter(digits)?.parse().ok()?;
        }
        parts.next().is_none().then_some(out)
    }
    let (date, clock) = time.strip_suffix('Z')?.split_once('T')?;
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, "0"));
    if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let [year, month, day] = fields(date, '-', [4, 2, 2])?;
    let [hour, minute, second] = fields(clock, ':', [2, 2, 2])?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let length = match month {
        2 => 28 + u64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let valid = year >= 1970 && (1..=12).contains(&month) && (1..=length).contains(&day);
    if !valid || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Days since 1970-01-01, in years that begin in March.
    let y = year - u64::from(month < 3);
    let in_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = 365 * y + y / 4 - y / 100 + y / 400 + in_year - 719_468;
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1_000)
}

/// The same, for a time still to come.
fn future(time: &str) -> Option<u64> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    utc(time).filter(|at| u128::from(*at) > now.as_millis())
}

/// The one UTC instant a message names; none when it names several.
fn instant(message: &str) -> Option<u64> {
    let named: HashSet<&str> = message
        .split(|c: char| !(c.is_ascii_alphanumeric() || ":.-".contains(c)))
        .map(|w| w.trim_end_matches('.'))
        .filter(|w| utc(w).is_some())
        .collect();
    let mut named = named.into_iter();
    named
        .next()
        .filter(|_| named.next().is_none())
        .and_then(future)
}

/// The account's quota as `agy usage --json` tells it, without a model. It runs
/// with the agent's own environment.
pub(crate) fn usage(args: &Args) -> Option<Value> {
    let mut child = Command::new(args.native.as_ref()?)
        .args(["usage", "--json"])
        .env_clear()
        .envs(args.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.take(MAX_USAGE_BYTES + 1).read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let deadline = Instant::now() + USAGE_DEADLINE;
    let read = rx.recv_timeout(USAGE_DEADLINE).ok();
    let mut status = None;
    while read.is_some() && status.is_none() && Instant::now() < deadline {
        status = child.try_wait().ok()?;
        std::thread::sleep(Duration::from_millis(20));
    }
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let bytes = read.filter(|b| b.len() as u64 <= MAX_USAGE_BYTES)?;
    status.filter(std::process::ExitStatus::success)?;
    serde_json::from_slice(&bytes).ok()
}

/// The efforts `agy models` names after a model (agy 1.6.0).
pub(crate) const LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];

/// The model and the effort of the configuration. `agy models` names both at
/// once (`gemini-4-neon-high`), ACP selects them apart: such a name is the
/// model and its effort, which `effort` may only repeat.
pub(crate) fn chosen(args: &Args) -> Result<(Option<String>, Option<String>), String> {
    let effort = args.option("effort").map(String::from);
    let Some(model) = args.option("model") else {
        return Ok((None, effort));
    };
    let Some((base, level)) = model.rsplit_once('-').filter(|(_, l)| LEVELS.contains(l)) else {
        return Ok((Some(model.into()), effort));
    };
    if let Some(e) = effort.filter(|e| e != level) {
        return Err(format!("model {model} names effort {level}, effort is {e}"));
    }
    Ok((Some(base.into()), Some(level.into())))
}

fn key(model: &str) -> String {
    let words: Vec<String> = model
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    words.join("-")
}

/// An account's quota for one model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Quota {
    /// Every bucket has some.
    pub(crate) left: bool,
    /// When all of them do again: the latest reset of the empty ones.
    pub(crate) reset: Option<u64>,
}

fn reset_of(usage: &Value, model: &str) -> Option<u64> {
    quota_of(usage, model)?.reset
}

/// The quota of the one group that lists the model. Nothing when any of it is
/// unclear.
pub(crate) fn quota_of(usage: &Value, model: &str) -> Option<Quota> {
    if usage["status"] != "SUCCESS" || usage["command"]["name"] != "usage" || key(model).is_empty()
    {
        return None;
    }
    let lists = |group: &&Value| {
        let models = group["description"].as_str().unwrap_or_default();
        let models = models.split_once(':').map_or(models, |(_, m)| m);
        models.split(',').any(|m| key(m) == key(model))
    };
    let mut groups = usage["command"]["data"]["groups"]
        .as_array()?
        .iter()
        .filter(lists);
    let group = groups.next().filter(|_| groups.next().is_none())?;
    let buckets = group["buckets"].as_array().filter(|b| !b.is_empty())?;
    let (mut left, mut latest) = (true, None);
    for bucket in buckets {
        if bucket["disabled"] == true {
            // Another one is empty (agy 1.5.32); it may name no reset.
            left = false;
            continue;
        }
        let time = bucket["reset_time"].as_str()?;
        utc(time)?;
        if bucket["remaining_fraction"].as_f64()? <= 0.0 {
            left = false;
            latest = latest.max(Some(future(time)?));
        }
    }
    Some(Quota {
        left,
        reset: latest,
    })
}

/// The standing identity at the rank of the system prompt, for a new session
/// and for a loaded one (the agent does not repeat an equal text).
pub(crate) fn identity(init: &Value, text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    if init["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"] != true {
        return Err("the agent does not take the standing identity at system rank".into());
    }
    if text.len() > MAX_IDENTITY_BYTES || text.contains('\0') {
        return Err(format!(
            "the standing identity is over {MAX_IDENTITY_BYTES} bytes or holds a NUL"
        ));
    }
    Ok(json!({ "antigravity": { "systemPrompt": { "append": text } } }))
}

/// With an owner's list, whether this tool call may run: the agent's own
/// tools, and of MCP only what the list gives. The agent names an MCP tool
/// `mcp_SERVER_TOOL`, or calls it through `call_mcp_tool`; a malformed call of
/// that is never taken for a tool of its own, and a name that can be read as
/// tools of several servers needs the grant of each.
pub(crate) fn allowed(call: &Value, servers: &[Server]) -> bool {
    let gives = |s: &Server, tool: &str| s.tools.is_empty() || s.tools.iter().any(|t| t == tool);
    match call["name"].as_str() {
        Some("call_mcp_tool") => {
            let raw = &call["rawInput"];
            let arguments = raw.get("Arguments").is_none_or(Value::is_object);
            let (Some(server), Some(tool)) = (raw["ServerName"].as_str(), raw["ToolName"].as_str())
            else {
                return false;
            };
            arguments && servers.iter().any(|s| s.name == server && gives(s, tool))
        }
        Some(name) => name.strip_prefix("mcp_").is_none_or(|rest| {
            let mut read = servers.iter().filter_map(|s| {
                let tool = rest.strip_prefix(s.name.as_str())?.strip_prefix('_')?;
                Some(gives(s, tool))
            });
            read.next() == Some(true) && read.all(|given| given)
        }),
        None => false,
    }
}

/// What `agy` starts with of its own default customizations (`--option
/// customizations=`): `default`, or no option, keeps them: its builtin skills
/// and its swarm plugin, which its Orchestrator mode works with (owner's
/// policy: a harness keeps its native skills unless they compete with ours).
/// `none` passes `--include-default-customizations=false`. Either way the
/// agent starts no MCP server of its own beyond `own_servers`, and only the
/// tools of the list are granted (`allowed`).
pub(crate) fn customizations(args: &Args) -> Result<Vec<String>, String> {
    match args.option("customizations") {
        None | Some("default") => Ok(Vec::new()),
        Some("none") => Ok(vec!["--include-default-customizations=false".into()]),
        Some(other) => Err(format!("customizations {other:?}: default or none")),
    }
}

/// The MCP servers the agent would start by itself, from where it looks for
/// them (see `docs/core-rewrite-entry.md`): their names, when each is one the
/// owner selected for this harness (`listed`), so that the agent runs nothing
/// else. Otherwise the place of the first one that is not, or that cannot be
/// read as a list of servers: a plugin, a file that is not plain JSON.
/// `agy` 1.6.0 starts the servers of `config/mcp_config.json` with its
/// default customizations or without them (`customizations`). An empty
/// `mcp_config.json`, as agy writes it with no servers, starts none.
pub(crate) fn own_servers(
    args: &Args,
    workspace: &Path,
    listed: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, PathBuf> {
    let mut named = args.native_args.iter();
    let mut gemini = None;
    while let Some(a) = named.next() {
        if a == "--gemini-dir" {
            gemini = named.next().map(PathBuf::from);
        } else if let Some(dir) = a.strip_prefix("--gemini-dir=") {
            gemini = Some(dir.into());
        }
    }
    let env = |name: &str| {
        args.env
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    };
    let gemini = gemini
        .or_else(|| env("ANTIGRAVITY_GEMINI_DIR").map(PathBuf::from))
        .or_else(|| env("HOME").map(|h| Path::new(h).join(".gemini")));
    let roots = gemini.iter().map(|g| g.join("config")).chain(
        workspace
            .ancestors()
            .flat_map(|d| [d.join(".agents"), d.join("_agents")]),
    );
    let mut found_names = Vec::new();
    for path in
        roots.flat_map(|r| ["mcp_config.json", "plugins", "plugins.json"].map(|n| r.join(n)))
    {
        if path.is_dir() {
            if std::fs::read_dir(&path).map_or(true, |mut d| d.next().is_some()) {
                return Err(path);
            }
            continue;
        }
        let Ok(text) = std::fs::read(&path) else {
            if path.exists() {
                return Err(path);
            }
            continue;
        };
        // agy writes `mcp_config.json` empty when it has no servers: it starts
        // none from it (Ratios, 2026-12-19).
        if path.ends_with("mcp_config.json") && text.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let servers = path
            .ends_with("mcp_config.json")
            .then(|| serde_json::from_slice::<Value>(&text).ok())
            .flatten()
            .and_then(|v| config_servers(&v));
        match servers {
            Some(found) if found.iter().all(|n| listed(n)) => found_names.extend(found),
            _ => return Err(path),
        }
    }
    found_names.sort();
    found_names.dedup();
    Ok(found_names)
}

/// The servers a `mcp_config.json` starts: those of `mcpServers` that are not
/// `disabled`. None when it says anything else that may start one.
fn config_servers(config: &Value) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for (key, value) in config.as_object()? {
        match (key.as_str(), value.as_object()) {
            ("mcpServers", Some(servers)) => names.extend(
                servers
                    .iter()
                    .filter(|(_, s)| s["disabled"] != true)
                    .map(|(name, _)| name.clone()),
            ),
            // An empty list of anything starts nothing.
            (_, Some(other)) if other.is_empty() => {}
            _ => return None,
        }
    }
    Some(names)
}

/// The images of a prompt as content blocks, read from the adapter's
/// directory of originals (`--option attachments=DIR`), where each file is
/// named by its SHA-256. The content is checked against that name.
pub(crate) fn images<'a>(
    args: &Args,
    attachments: impl Iterator<Item = &'a Attachment>,
) -> Result<Vec<Value>, String> {
    let mut left = MAX_IMAGE_BYTES;
    let mut blocks = Vec::new();
    for a in attachments.filter(|a| IMAGES.contains(&a.media_type.as_str())) {
        let of = |reason: &str| format!("image {}: {reason}", a.digest);
        let dir = args.option("attachments").ok_or_else(|| {
            of("the adapter has no directory of originals (--option attachments=DIR)")
        })?;
        let hex = a.digest.strip_prefix("sha256:").unwrap_or(&a.digest);
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(of("not a SHA-256 digest"));
        }
        let path = Path::new(dir).join(hex);
        if !path.is_file() {
            return Err(of("not in the directory of originals"));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .and_then(|f| f.take(left + 1).read_to_end(&mut bytes))
            .map_err(|e| of(&e.to_string()))?;
        if bytes.len() as u64 > left || blocks.len() == MAX_IMAGES {
            return Err(of("over 8 images or 4 MiB in one prompt"));
        }
        if format!("{:x}", Sha256::digest(&bytes)) != hex.to_ascii_lowercase() {
            return Err(of("the content does not have this digest"));
        }
        left -= bytes.len() as u64;
        blocks.push(
            json!({ "type": "image", "mimeType": a.media_type, "data": STANDARD.encode(&bytes) }),
        );
    }
    Ok(blocks)
}

#[cfg(test)]
#[path = "../tests/unit/antigravity.rs"]
mod tests;
