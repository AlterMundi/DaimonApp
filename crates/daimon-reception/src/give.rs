//! What the person writes in an app, given to the entry that takes it.
//!
//! The door keeps nothing of it: the entry of the conversation writes it in its
//! journal, and only then is the app told that it is there. If it cannot be
//! known whether it is, that is said, and the app keeps the words.
//!
//! - **Its own entry first.** If nobody is there, the conversation sleeps, and
//!   the entry of the general one leaves it in the journal of the other. There
//!   is no third way.
//! - **Nothing is given twice.** An entry that may have it is not asked again
//!   here: the same id, given again by the app, is the same original.

use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_client::v1::{Binding, OriginalFile, OriginalSubmit, Reference};
use daimon_engine_flag::{ConversationKey, FlagStore, read_gateway_file, stage_gateway_file};
use daimon_stream::Conversation;
use serde_json::{Value, json};

use crate::grants::sha256;
use crate::{Config, Device};

/// The largest file, and the most that those of a message are, in bytes.
pub(crate) const FILE: u64 = 20 * 1024 * 1024;
const FILES: u64 = 2 * FILE;
/// How many files a message brings.
const MANY: usize = 8;
/// The longest text, in bytes.
const WORDS: usize = 32 * 1024;
/// How long ago at most, in milliseconds: beyond it is not a time.
const LONGEST: u64 = 1_000_000_000_000_000;
/// How long an entry has to say that it has it. It asks who gives it, and
/// writes it to disk.
const WAITS: Duration = Duration::from_secs(25);
/// The most that it answers.
const ANSWER: u64 = 64 * 1024;

/// Why it is not known that it was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Not {
    /// It is not as the contract says.
    Asked(&'static str),
    /// It was not given, and why: for the person.
    Given(String),
    /// It may have been given. Why it is not known, for the record.
    Sure(String),
}

/// What an original names as the being that it is for.
pub(crate) fn binding(config: &Config) -> Binding {
    let of = json!(["reception", config.person, config.main]);
    Binding(sha256(of.to_string()))
}

/// What an original names to go to a conversation.
pub(crate) fn destination(of: &Conversation) -> Option<Reference> {
    let topic = of.topic.as_deref()?;
    Some(Reference {
        source: format!("session:{topic}"),
        revision: sha256(json!(["destination", of.id, topic]).to_string()),
    })
}

/// Keeps the bytes of a file that a message will name.
pub(crate) fn keep(store: &Path, named: &str, bytes: &[u8]) -> Result<OriginalFile, Not> {
    const WRONG: Not = Not::Asked("Original file unavailable, changed or above twenty MiB");
    let named = unquoted(named).ok_or(WRONG)?;
    let file: OriginalFile = serde_json::from_str(&named).map_err(|_| WRONG)?;
    if !is_file(&file) || file.size != bytes.len() as u64 {
        return Err(WRONG);
    }
    // Looked at before it is kept: what is not what it says leaves nothing.
    if daimon_core::files::digest(bytes).trim_start_matches("sha256:") != file.sha256 {
        return Err(WRONG);
    }
    let kept = stage_gateway_file(store, bytes).map_err(|e| Not::Sure(format!("a file: {e}")))?;
    if kept == file.sha256 {
        Ok(file)
    } else {
        Err(Not::Sure("a file was kept under another name".into()))
    }
}

fn is_file(file: &OriginalFile) -> bool {
    let hex = |s: &str| s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let name = &file.name;
    let plain = |c: char| !c.is_control() && c != '/' && c != '\\';
    let word = |s: &str| {
        let of = |b: u8| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b);
        !s.is_empty() && s.bytes().all(of)
    };
    is_id(&file.file_id)
        && file.sha256.len() == 64
        && hex(&file.sha256)
        && (1..=240).contains(&name.len())
        && name.chars().all(plain)
        && name != "."
        && name != ".."
        && file.mime.len() <= 128
        && (file.mime.split_once('/')).is_some_and(|(a, b)| word(a) && word(b))
        && file.size <= FILE
}

/// A UUID, as it is written.
pub(crate) fn is_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// A message on its way: what the entry is told, and who can take it, in order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Message {
    doors: Vec<PathBuf>,
    pub(crate) says: Value,
}

impl Message {
    /// Its words were said aloud, and written down here.
    pub(crate) fn spoken(mut self) -> Self {
        self.says["submit"]["voice"] = true.into();
        self
    }
}

/// What a device of the person gives, as an entry takes it. `late`: how long it
/// took to come in, in milliseconds.
pub(crate) fn message(
    config: &Config,
    store: &Path,
    all: &[Conversation],
    device: &Device,
    original: &OriginalSubmit,
    late: u64,
) -> Result<Message, Not> {
    let OriginalSubmit {
        binding: of,
        id,
        text,
        // What it is, the person accepted; it is not for the app to say.
        client: _,
        given_ago_ms,
        more,
    } = original;
    if !is_id(&id.0) || text.len() > WORDS || text.contains('\0') {
        return Err(Not::Asked("Provide one original message of at most 32 KiB"));
    }
    if given_ago_ms.is_some_and(|ago| ago > LONGEST) {
        return Err(Not::Asked("Say in milliseconds how long ago it was given"));
    }
    if *of != binding(config) {
        return Err(Not::Given(
            "the conversation changed; look at it and send it again".into(),
        ));
    }
    let (mut files, mut reply) = (Vec::new(), None);
    for (name, value) in more {
        match name.as_str() {
            _ if value.is_null() => {}
            "files" => files = attached(store, value)?,
            "reply" => reply = Some(value),
            // Never dropped in silence: it is part of what they send.
            other => {
                return Err(Not::Given(format!("{other} is not taken here yet")));
            }
        }
    }
    if text.trim().is_empty() && files.is_empty() {
        return Err(Not::Asked("A message has words or a file"));
    }
    let main = (all.iter()).find(|c| Some(&c.id) == config.main.as_ref());
    let to = match reply {
        None => main.ok_or_else(|| Not::Given("there is no general conversation here".into()))?,
        Some(named) => {
            let its = |c: &&Conversation| destination(c).is_some_and(|d| json!(d) == *named);
            all.iter().find(its).ok_or_else(|| {
                Not::Given("that conversation is not there, or it changed".to_owned())
            })?
        }
    };
    let doors = doors(store, to, main).map_err(|e| {
        eprintln!("daimon-reception: where the entries are: {e}");
        Not::Given("the conversation cannot be reached now".into())
    })?;
    let mut says = json!({
        "to": to.id, "id": id.0, "person": config.person, "text": text, "files": files,
        "client": {"surface": "daimonapp", "device": device.kind}, "grant": device.id,
    });
    if let Some(ago) = given_ago_ms {
        says["given_ago_ms"] = json!(ago.saturating_add(late));
    }
    Ok(Message {
        doors,
        says: json!({ "submit": says }),
    })
}

/// Where the entry of a conversation is, and after it that of the general one:
/// as each of them said it when it began.
fn doors(
    store: &Path,
    to: &Conversation,
    main: Option<&Conversation>,
) -> Result<Vec<PathBuf>, daimon_engine_flag::FlagError> {
    let store = FlagStore::read_only(store)?;
    let others = main.filter(|m| m.id != to.id);
    let all = std::iter::once(to).chain(others);
    let all = all.map(|c| store.door(&ConversationKey::new(&c.id)));
    Ok(all
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect())
}

/// The files that it names, as the entry reads them. Each one is still kept.
fn attached(store: &Path, named: &Value) -> Result<Vec<Value>, Not> {
    const WRONG: Not = Not::Asked("Select the files again");
    let files: Vec<OriginalFile> = serde_json::from_value(named.clone()).map_err(|_| WRONG)?;
    let all: u64 = files.iter().map(|f| f.size).sum();
    if files.len() > MANY || !files.iter().all(is_file) || all > FILES {
        return Err(WRONG);
    }
    (files.into_iter())
        .map(|f| {
            let kept = read_gateway_file(store, &f.sha256, FILE);
            if kept.is_ok_and(|bytes| bytes.len() as u64 == f.size) {
                Ok(json!({"name": f.name, "media_type": f.mime, "sha256": f.sha256}))
            } else {
                let why = format!("the file {} is no longer kept. Attach it again", f.name);
                Err(Not::Given(why))
            }
        })
        .collect()
}

/// Gives it to the first that is there.
pub(crate) fn give(message: &Message) -> Result<(), Not> {
    for door in &message.doors {
        match UnixStream::connect(door) {
            Ok(to) => return said(&to, &message.says),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {}
            Err(e) => {
                eprintln!("daimon-reception: {}: {e}", door.display());
                return Err(Not::Given("the conversation cannot be reached now".into()));
            }
        }
    }
    Err(Not::Given(
        "nobody is there to take it now. Send it again in a while".into(),
    ))
}

/// What the entry says of it. Once a part of it left, only its word is a no.
fn said(mut to: &UnixStream, says: &Value) -> Result<(), Not> {
    let unsure = |e: std::io::Error| Not::Sure(format!("an entry: {e}"));
    to.set_read_timeout(Some(WAITS)).map_err(unsure)?;
    to.set_write_timeout(Some(WAITS)).map_err(unsure)?;
    to.write_all(format!("{says}\n").as_bytes())
        .map_err(unsure)?;
    let mut line = String::new();
    let mut from = BufReader::new(to.take(ANSWER));
    from.read_line(&mut line).map_err(unsure)?;
    let answer: Value = serde_json::from_str(&line)
        .map_err(|_| Not::Sure("an entry ended without an answer".into()))?;
    if answer["submitted"] == says["submit"]["id"] {
        return Ok(());
    }
    Err(match answer["refused"].as_str() {
        Some(why) => Not::Given(why.to_owned()),
        None => Not::Sure(format!("an entry: {}", answer["unsure"])),
    })
}

/// The text of a header that was written with `%XX`.
fn unquoted(said: &str) -> Option<String> {
    let mut out = Vec::with_capacity(said.len());
    let mut from = said.bytes();
    while let Some(b) = from.next() {
        let digit = |b: Option<u8>| char::from(b?).to_digit(16)?.try_into().ok();
        out.push(if b == b'%' {
            let (high, low): (u8, u8) = (digit(from.next())?, digit(from.next())?);
            high * 16 + low
        } else {
            b
        });
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
#[path = "../tests/unit/give.rs"]
mod tests;
