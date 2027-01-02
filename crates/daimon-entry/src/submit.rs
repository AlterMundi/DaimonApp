//! What the person writes in an app, given by the door of this being for its
//! apps (#1787, `daimon-reception`).
//!
//! The door knows the person by the device that they let in; this entry knows
//! the door, and nothing else. It asks the kernel which process is at the other
//! end (`SO_PEERPIDFD`, which a process that ended cannot pass to the next one
//! with its number), and takes it only from the main process of the unit that
//! its configuration names, as systemd says it. So nothing that a session can
//! say, nor the control group that it puts itself in, makes an original of a
//! person. It does not hold against who rewrites the files of the release: they
//! are of the same user.
//!
//! What is taken goes to the journal of the conversation as what the app sent
//! always did, with the same shape: its order among the rest, a Stop that is
//! typed, a move of the conversation and the same id said twice are there
//! already. Nothing here starts a turn.
//!
//! - **As it was given.** What a microphone heard never comes by here. What the
//!   person dictated in the app is a voice of the app, and comes as the recording
//!   that it is: its place is taken with it, and who writes it down is who writes
//!   down any voice message of this conversation ([`crate::media`]).
//! - **One thing for each identity**, in whatever conversation
//!   (`daimon_engine_flag::FlagStore::give`).
//! - **An order is none of its words.** A Stop, what takes it back and a command
//!   are written as what they are, as the Gateway writes them: who serves the
//!   conversation takes them, and its model reads none. Which of these it is, the
//!   door says ([`Is`]): it read all that was typed, and nobody reads it again here.
//! - **One that sleeps.** A conversation with no entry running has nobody to
//!   take it. The entry of the general one does, and only it: it writes the item
//!   in the journal of the other, which is what wakes it, and keeps nothing of
//!   it here. The door tries the conversation's own entry first; the id keeps it
//!   one if it woke meanwhile.
//! - **None while an earlier release may have it.** One from before this does not
//!   know what a door gives, and would give it a second time: while one is installed,
//!   or serves, or it is not known, nothing is taken, and it is said which
//!   (`daimon_engine_flag::installed`).
//! - **Which door, in a file of its own** ([`Given`]), beside the configuration:
//!   an earlier release reads that one and refuses what it does not know.

use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use daimon_core::model::{ReturnAddress, Surface};
use daimon_engine_flag::{
    ConversationKey, FlagError, Gave, Given as Came, Giving, Is, Way, canonical_key, identity,
    installed, of_all,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Config, Flag, now};

/// Where the journal item, and the envelope of its original, say how it came
/// (`daimon_engine_flag::was_read`).
pub(crate) const DOOR: &str = "door";
/// The most that a person writes at once, in bytes.
const WORDS: usize = 32 * 1024;
/// The most files that go with it.
const FILES: usize = 8;
/// After how long words are not taken any more, as the Gateway has it: any of
/// them could be read as an order, and one about what ran then would stop what
/// runs now. What comes with a file, or is a recording, is content.
const ORDERS: u64 = 30_000;
/// Where that is: in the app, the one place of all the conversations. An answer
/// at the address of the conversation itself is one that the app does not show
/// (`ReturnAddress::shows`).
const PLACE: &str = "app";

/// The file that says which door is this conversation's.
const GIVEN: &str = "reception.json";

/// Who may give here what the person wrote. Without the file, nobody.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    /// The unit of this user that is the door (`daimon-reception`).
    unit: String,
    /// Whether this is the general conversation, which also takes what is for
    /// one that sleeps.
    #[serde(default)]
    general: bool,
}

impl Given {
    fn of(dir: &Path) -> Result<Self, String> {
        let said = std::fs::read_to_string(dir.join(GIVEN)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "this conversation has no door for apps".to_owned(),
            _ => format!("{GIVEN}: {e}"),
        })?;
        serde_json::from_str(&said).map_err(|e| format!("{GIVEN}: {e}"))
    }
}

/// Whether the conversation of the entry of this folder is the general one.
pub(crate) fn is_general(dir: &Path) -> bool {
    Given::of(dir).is_ok_and(|given| given.general)
}

/// What the door gives.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submission {
    /// The conversation that it is for.
    to: String,
    /// The identity that the app gave it, once.
    id: String,
    /// The person, as the door authenticated them.
    person: String,
    /// How the app named it, if the person chose one. Otherwise it went to the
    /// general one, or to the one that its words chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chosen: Option<String>,
    /// The words, for that conversation.
    text: String,
    /// What they are, as the door read them.
    is: Is,
    /// All that they wrote, where its beginning chose the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    typed: Option<String>,
    /// What they said, in place of words. It is not written down yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recording: Option<File>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<File>,
    /// What the client says of itself.
    #[serde(default)]
    client: Value,
    /// Which permission of the person the device has. Never its credential.
    grant: String,
    /// How long before now the person gave it, in milliseconds. None: the app
    /// does not say it, and then it is no order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    given_ago_ms: Option<u64>,
}

/// A file that the door kept beside the flag store
/// (`daimon_engine_flag::stage_gateway_file`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: String,
    media_type: String,
    sha256: String,
    /// Where the person marked it, if it is a picture.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    point: Value,
}

impl Submission {
    /// What it is, with these files.
    fn gave<'a>(&'a self, recording: Option<&'a Value>, files: &'a [Value]) -> Gave<'a> {
        Gave {
            person: &self.person,
            to: &self.to,
            chosen: self.chosen.as_deref(),
            text: &self.text,
            typed: self.typed.as_deref(),
            recording,
            files,
        }
    }

    /// What it asks of who serves the conversation, if it is an order, and how it
    /// is taken.
    fn order(&self) -> Option<(Way, Value)> {
        match &self.is {
            Is::Words => None,
            Is::Control(op) => Some((Way::Control, json!({ "op": op }))),
            Is::Command { name, args } => Some((
                Way::Command,
                json!({"op": "command", "command": name, "args": args}),
            )),
        }
    }

    /// Why it is not taken now, if it is not there already.
    fn late(&self) -> Option<&'static str> {
        const LATE: &str = "it came too late: it was not given";
        let words = self.recording.is_none() && self.files.is_empty();
        let order = || self.is != Is::Words;
        let late = self.given_ago_ms.map_or_else(order, |ago| ago > ORDERS);
        (words && late).then_some(LATE)
    }

    fn check(&self, config: &Config) -> Result<(), String> {
        let plain = |c: char| c.is_ascii_hexdigit() || c == '-';
        let digest = |s: &str| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit());
        if self.person != config.human {
            return Err("its person is not the paired one".into());
        }
        if self.id.len() != 36 || !self.id.chars().all(plain) || self.grant.is_empty() {
            return Err("it has no identity, or no permission".into());
        }
        if self.typed.as_ref().unwrap_or(&self.text).len() > WORDS || self.files.len() > FILES {
            return Err("it is longer than what is taken".into());
        }
        let words = !self.text.trim().is_empty() || !self.files.is_empty();
        if words == self.recording.is_some() {
            return Err("it has words, or is a recording".into());
        }
        if !self
            .files
            .iter()
            .chain(&self.recording)
            .all(|f| digest(&f.sha256))
        {
            return Err("a file has no digest".into());
        }
        let plain = self.recording.is_none() && self.files.is_empty();
        match &self.is {
            Is::Words => Ok(()),
            _ if !plain => Err("an order has nothing attached".into()),
            Is::Control(op) if op == "stop" || op == "resume" => Ok(()),
            Is::Control(_) => Err("it is no order that there is".into()),
            // It is of no one conversation: here nobody takes it for a word of theirs.
            Is::Command { name, args } if of_all(name, args).is_some() => {
                Err("it is not for one conversation".into())
            }
            Is::Command { .. } => Ok(()),
        }
    }

    /// The item of the journal: what `ingress` reads. An earlier release does not
    /// know what a recording is, and gives it as a file of the message. `order`:
    /// what it asks, if it is none of its words.
    fn item(
        &self,
        gave: &Gave<'_>,
        order: Option<&Value>,
        door: &Value,
        by: &str,
        now: u64,
    ) -> Value {
        // As the Gateway names them.
        let author = self
            .person
            .parse::<i64>()
            .map_or(json!(self.person), |n| json!(n));
        let mut item = json!({
            "client_id": self.id, "author": author, "typed": self.typed,
            "return": {"surface": "web", "conversation": PLACE, "message": identity(&self.id)},
            DOOR: {
                "channel": "app", "door": door, "received_by": by, "grant": self.grant, "content": gave.content(),
                "taken_at": now, "given_at": self.given_ago_ms.map(|ago| now.saturating_sub(ago)),
            },
        });
        let more = if let Some(order) = order {
            item["typed"] = gave.typed.unwrap_or(gave.text).into();
            order.clone()
        } else {
            let files: Vec<_> = gave.recording.into_iter().chain(gave.files).collect();
            let spoken = gave.recording.is_some();
            json!({"text": self.text, "voice": spoken, "recording": spoken, "files": files, "client": self.client})
        };
        for (name, value) in more.as_object().into_iter().flatten() {
            item[name] = value.clone();
        }
        item
    }
}

/// Whether it answers what came by this door. Its row in the stream of the app
/// is all that there is to do: no Gateway knows the message.
pub(crate) fn asked_here(answer: &ReturnAddress) -> bool {
    let to = answer.message.as_deref();
    answer.surface == Surface::Web && to.is_some_and(|m| m.starts_with(&identity("")))
}

/// The process at the other end, held while it is looked at.
pub(crate) struct Peer(OwnedFd);

impl Peer {
    pub(crate) fn of(stream: &UnixStream) -> Result<Self, String> {
        nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerPidfd)
            .map(Self)
            .map_err(|e| format!("the kernel does not say who asks: {e}"))
    }

    /// Its number. None once it ended.
    fn pid(&self) -> Option<u32> {
        let about = format!("/proc/self/fdinfo/{}", self.0.as_raw_fd());
        let about = std::fs::read_to_string(about).ok()?;
        about
            .lines()
            .find_map(|l| l.strip_prefix("Pid:"))?
            .trim()
            .parse()
            .ok()
    }

    /// Whether it is the main process of a unit of this user that runs, and what
    /// is known of it then.
    fn is_main_of(&self, unit: &str) -> Result<Value, String> {
        let what = "--property=ActiveState,MainPID,InvocationID";
        let args = ["show", "--all", what, "--", unit];
        let (out, done) = crate::units::ask("systemctl", &args, Duration::from_secs(10))?;
        let of = |name: &str| {
            out.lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
        };
        let main = of("MainPID").filter(|_| done).and_then(|n| n.parse().ok());
        let main = main.filter(|n| *n != 0 && of("ActiveState") == Some("active"));
        self.is(main)?;
        let pid = main.unwrap_or_default();
        let program = std::fs::read_link(format!("/proc/{pid}/exe"));
        // Still the same one: what was read is of it.
        self.is(main)?;
        Ok(json!({
            "unit": unit, "run": of("InvocationID"),
            "program": program.ok().map(|p| p.display().to_string()),
        }))
    }

    fn is(&self, main: Option<u32>) -> Result<(), String> {
        match (main, self.pid()) {
            (Some(main), Some(pid)) if main == pid => Ok(()),
            _ => Err("it does not come from the door of this being".into()),
        }
    }
}

/// Takes what the person wrote: into the journal, once.
pub(crate) fn take(
    config: &Config,
    flag: &Flag,
    said: &Submission,
    who: &Peer,
) -> Result<Value, String> {
    let given = Given::of(&config.dir)?;
    let door = who.is_main_of(&given.unit)?;
    keep(
        config,
        flag,
        said,
        given.general,
        &door,
        &installed::folder()?,
    )
}

fn keep(
    config: &Config,
    flag: &Flag,
    said: &Submission,
    general: bool,
    door: &Value,
    releases: &Path,
) -> Result<Value, String> {
    said.check(config)?;
    let here = config.conversation.id.as_str();
    let key = ConversationKey::new(&said.to);
    let dedup = identity(&said.id);
    let (recording, files) = (said.recording.as_ref().map(|f| json!(f)), json!(said.files));
    let files = files.as_array().map_or(&[][..], Vec::as_slice);
    let gave = said.gave(recording.as_ref(), files);
    let order = said.order();
    let item = said.item(&gave, order.as_ref().map(|(_, it)| it), door, here, now());
    if said.to != here {
        if !general {
            return Err("it is not for this conversation".into());
        }
        // Of this being: its conversations share the chat.
        let chat = |id: &str| id.split_once(':').map(|(chat, _)| chat.to_owned());
        if chat(&said.to) != chat(here) || canonical_key(&said.to).as_deref() != Some(key.as_str())
        {
            return Err("there is no such conversation".into());
        }
        match flag.with(|s| s.stays()) {
            Some(Ok(stays)) if !stays.contains(&said.to) => {}
            Some(Ok(_)) => return Err("that conversation is not opened".into()),
            _ => return Err("the journal cannot be read now".into()),
        }
    }
    let giving = Giving {
        dedup: &dedup,
        gave,
        way: order.as_ref().map_or(Way::Words, |(way, _)| *way),
        item: &item,
        refused: said.late(),
    };
    match flag.with(|s| s.give(giving, releases, now())) {
        Some(Ok(Came::Taken | Came::Again)) => Ok(json!({ "submitted": said.id })),
        Some(Ok(Came::Other)) => Err("another one has this identity".into()),
        Some(Ok(Came::Refused(why))) => Err(why.into()),
        None => Err("the journal cannot be written now".into()),
        Some(Err(e @ FlagError::NotYet(..))) => Err(e.to_string()),
        // It may be there: the door does not say that it was not given.
        Some(Err(e)) => {
            eprintln!("submit: {e}");
            Ok(json!({ "unsure": true }))
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/submit.rs"]
mod tests;
