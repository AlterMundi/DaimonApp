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
//! - **Words only, as they were given.** What a microphone heard never comes by
//!   here, and what the person dictated in the app is a voice of the app.
//! - **One that sleeps.** A conversation with no entry running has nobody to
//!   take it. The entry of the general one does, and only it: it writes the item
//!   in the journal of the other, which is what wakes it, and keeps nothing of
//!   it here. The door tries the conversation's own entry first; the id keeps it
//!   one if it woke meanwhile.
//! - **Which door, in a file of its own** ([`Given`]), beside the configuration:
//!   an earlier release reads that one and refuses what it does not know.

use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use daimon_core::files::digest;
use daimon_core::model::{ReturnAddress, Surface};
use daimon_engine_flag::{
    Admission, ConversationKey, EntryPoint, IngressKind, canonical_key, typed_command,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Config, Flag, now};

/// Where the journal item, and the envelope of its original, say how it came.
pub(crate) const DOOR: &str = "door";
/// The most that a person writes at once, in bytes.
const WORDS: usize = 32 * 1024;
/// The most files that go with it.
const FILES: usize = 8;
/// After how long an order is not one any more, as the Gateway has it: a word
/// about what ran then would stop what runs now.
const ORDERS: u64 = 30_000;
/// How the message begins that an answer to it is addressed to.
const ASKED: &str = "door:";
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
    fn of(config: &Config) -> Result<Self, String> {
        let said = std::fs::read_to_string(config.dir.join(GIVEN)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "this conversation has no door for apps".to_owned(),
            _ => format!("{GIVEN}: {e}"),
        })?;
        serde_json::from_str(&said).map_err(|e| format!("{GIVEN}: {e}"))
    }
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
    text: String,
    /// Whether the words were spoken, and written down here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    voice: bool,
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
    /// What makes the same id the same original: all that the person gave, and
    /// nothing of when or from where it came again.
    fn content(&self) -> String {
        let it = json!([self.to, self.person, self.text, self.voice, self.files]);
        digest(it.to_string().as_bytes())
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
        if self.text.len() > WORDS || self.files.len() > FILES {
            return Err("it is longer than what is taken".into());
        }
        if self.text.trim().is_empty() && self.files.is_empty() {
            return Err("it says nothing".into());
        }
        if !self.files.iter().all(|f| digest(&f.sha256)) {
            return Err("a file has no digest".into());
        }
        Ok(())
    }

    /// The item of the journal: what `ingress::web` reads.
    fn item(&self, door: &Value, by: &str, now: u64) -> Value {
        json!({
            "text": self.text, "client_id": self.id, "author": self.person,
            "voice": self.voice, "files": self.files, "client": self.client,
            "return": {"surface": "web", "conversation": PLACE, "message": format!("{ASKED}{}", self.id)},
            DOOR: {
                "channel": "app", "door": door, "received_by": by, "grant": self.grant, "content": self.content(),
                "taken_at": now, "given_at": self.given_ago_ms.map(|ago| now.saturating_sub(ago)),
            },
        })
    }
}

/// Whether it answers what came by this door. Its row in the stream of the app
/// is all that there is to do: no Gateway knows the message.
pub(crate) fn asked_here(answer: &ReturnAddress) -> bool {
    let to = answer.message.as_deref();
    answer.surface == Surface::Web && to.is_some_and(|m| m.starts_with(ASKED))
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
    let given = Given::of(config)?;
    let door = who.is_main_of(&given.unit)?;
    keep(config, flag, said, given.general, &door)
}

fn keep(
    config: &Config,
    flag: &Flag,
    said: &Submission,
    general: bool,
    door: &Value,
) -> Result<Value, String> {
    said.check(config)?;
    let here = config.conversation.id.as_str();
    let key = ConversationKey::new(&said.to);
    let dedup = format!("web:{}", said.id);
    let item = said.item(door, here, now());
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
    let held = flag.with(|s| {
        // A late order is not given, but one that was taken already is said again.
        let there = s.journal(&key)?.into_iter().find(|e| e.dedup == dedup);
        if let Some(there) = there {
            return Ok(Some(
                there.payload[DOOR]["content"] == item[DOOR]["content"],
            ));
        }
        if said.given_ago_ms.is_none_or(|ago| ago > ORDERS) && typed_command(&said.text).is_some() {
            return Ok(None);
        }
        let (point, kind) = (EntryPoint::Web, IngressKind::Human);
        match s.journal_for_owner(&key, point, kind, &dedup, &item, now())? {
            Admission::Journaled { .. } => Ok(Some(true)),
            // It is not given for who owns it.
            Admission::Direct { id, .. } => s.release_direct(id).map(|()| Some(false)),
        }
    });
    match held {
        Some(Ok(Some(true))) => Ok(json!({ "submitted": said.id })),
        Some(Ok(Some(false))) => Err("another one has this identity".into()),
        Some(Ok(None)) => Err("the order came too late: it was not given".into()),
        None => Err("the journal cannot be written now".into()),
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
