//! What the person writes in an app, given to the entry that takes it.
//!
//! The door keeps nothing of it: the entry of the conversation writes it in its
//! journal, and only then is the app told that it is there. If it cannot be
//! known whether it is, that is said, and the app keeps the words.
//!
//! - **Its own entry first.** If nobody is there, the conversation sleeps, and
//!   the entry of the general one leaves it in the journal of the other. There
//!   is no third way.
//! - **Its words may choose it.** A message to no conversation in particular
//!   that begins with `#Topic` is for that one, as the Gateway has it, and no
//!   other has a word of it. An order goes to the one that its words and the app
//!   say, and if they do not say one and the same, to none
//!   (`daimon_engine_flag::meant`, which the Gateway asks too).
//! - **Nothing is given twice.** What a door gave is where it went, whatever it
//!   would choose now: the same id, given again by the app, is the same original.
//!   What the app gave by the web is not looked for. An app comes to this door, or
//!   goes back to the web, with nothing on its way or in doubt.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_client::v1::{Binding, OriginalFile, OriginalSubmit, Reference};
use daimon_engine_flag::{
    Chosen, ConversationKey, FlagStore, Gave, Is, Typed, called, for_a_harness, identity, meant,
    read_gateway_file, stage_gateway_file,
};
use daimon_stream::Conversation;
use serde_json::{Value, json};

use crate::grants::sha256;
use crate::{Act, Config, Device};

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
    /// It was given before, and is there.
    again: bool,
}

impl Message {
    /// The conversation that it is for.
    pub(crate) fn to(&self) -> String {
        let to = self.says["submit"]["to"].as_str();
        to.unwrap_or_default().to_owned()
    }
}

/// What they said, as the entry that writes it down is told of it.
pub(crate) fn sound(mime: &str, bytes: &[u8]) -> Value {
    let mime = mime.split(';').next().unwrap_or_default().trim();
    let kind = mime.rsplit('/').next().unwrap_or_default();
    json!({"name": format!("voice.{kind}"), "media_type": mime, "sha256": sha256(bytes)})
}

/// Keeps its bytes where that entry finds them. If it cannot, another one that
/// came with the same identity may have arrived: it is not said that none did.
pub(crate) fn hold(store: &Path, bytes: &[u8]) -> Result<(), Not> {
    let kept = stage_gateway_file(store, bytes);
    kept.map(drop)
        .map_err(|e| Not::Sure(format!("a recording could not be kept: {e}")))
}

/// The conversation that they chose in the app for it, if they chose one.
fn reply(original: &OriginalSubmit) -> Option<&Value> {
    original.more.get("reply").filter(|r| !r.is_null())
}

/// What is asked with it.
pub(crate) fn act(original: &OriginalSubmit) -> Act {
    match reply(original) {
        Some(_) => Act::WriteTo,
        None => Act::Write,
    }
}

/// What a device of the person gives, as an entry takes it. `late`: how long it
/// took to come in, in milliseconds. `recording`: what they said, in place of
/// words ([`sound`]).
pub(crate) fn message(
    config: &Config,
    store: &Path,
    all: &[Conversation],
    device: &Device,
    original: &OriginalSubmit,
    recording: Option<&Value>,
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
    let mut files = Vec::new();
    for (name, value) in more {
        match name.as_str() {
            _ if value.is_null() => {}
            "files" => files = attached(value)?,
            "reply" => {}
            // Never dropped in silence: it is part of what they send.
            other => {
                return Err(Not::Given(format!("{other} is not taken here yet")));
            }
        }
    }
    if text.trim().is_empty() && files.is_empty() && recording.is_none() {
        return Err(Not::Asked("A message has words or a file"));
    }
    // The entry takes it in what it is told of the client: one of an earlier release
    // does not look there, and has it as a file.
    let mut client = json!({"surface": "daimonapp", "device": device.kind});
    if let Some(its) = spoken(&files) {
        client["spoken"] = its.sha256.as_str().into();
    }
    let named: Vec<_> = (files.iter())
        .map(|f| json!({"name": f.name, "media_type": f.mime, "sha256": f.sha256}))
        .collect();
    // As the app names it, which is its to say again wherever that is now.
    let named_one = reply(original).map(|r| r["source"].as_str().unwrap_or_default());
    // Given before, it is where it went, and nothing of now is looked at.
    let gave = Gave {
        person: &config.person,
        to: "",
        chosen: named_one,
        text,
        typed: None,
        recording,
        files: &named,
    };
    if let Some(went) = known(store, &id.0, &gave)? {
        return Ok(Message {
            doors: Vec::new(),
            says: json!({ "submit": {"to": went} }),
            again: true,
        });
    }
    if *of != binding(config) {
        return Err(Not::Given(
            "the conversation changed; look at it and send it again".into(),
        ));
    }
    let chosen = reply(original).map_or(Chosen::Nothing, |named| {
        let its = |c: &&Conversation| destination(c).is_some_and(|d| json!(d) == *named);
        all.iter().find(its).map_or(Chosen::Gone, Chosen::One)
    });
    let goes = || {
        let plain = files.is_empty() && recording.is_none();
        let it = goes(config, store, all, chosen, text, plain)?;
        if it.text.trim().is_empty() && plain {
            return Err(Not::Given("write a message after the selector".into()));
        }
        still(store, &files)?;
        Ok(it)
    };
    let it = goes()?;
    let main = all.iter().find(|c| Some(&c.id) == config.main.as_ref());
    // Their words reach into another conversation as what they choose in the app
    // does, and take the same permission.
    if Some(&it.to.id) != config.main.as_ref() && !device.authority.may(Act::WriteTo) {
        return Err(Not::Given(
            "this app writes only in the general conversation now. Nothing was sent".into(),
        ));
    }
    let doors = doors(store, it.to, main).map_err(|e| {
        eprintln!("daimon-reception: where the entries are: {e}");
        Not::Given("the conversation cannot be reached now".into())
    })?;
    let mut says = json!({
        "to": it.to.id, "id": id.0, "person": config.person, "text": it.text, "is": it.is, "files": named,
        "chosen": named_one,
        "client": client, "grant": device.id,
    });
    if it.text != text {
        says["typed"] = text.as_str().into();
    }
    if let Some(recording) = recording {
        says["recording"] = recording.clone();
    }
    if let Some(ago) = given_ago_ms {
        says["given_ago_ms"] = json!(ago.saturating_add(late));
    }
    Ok(Message {
        doors,
        says: json!({ "submit": says }),
        again: false,
    })
}

/// Where it went, as it was written then, if a door gave it already.
fn known(store: &Path, id: &str, gave: &Gave<'_>) -> Result<Option<String>, Not> {
    let unknown = |e: daimon_engine_flag::FlagError| Not::Sure(format!("an identity: {e}"));
    let store = FlagStore::read_only(store).map_err(unknown)?;
    match store.known(&identity(id)).map_err(unknown)? {
        None => Ok(None),
        Some(there) if there.content == gave.content() => Ok(Some(there.conversation)),
        Some(_) => Err(Not::Given("another one has this identity".into())),
    }
}

/// Where a message goes, and the words that are for that conversation.
struct Goes<'a, 't> {
    to: &'a Conversation,
    text: &'t str,
    is: Is,
}

/// Reads it as the Gateway does.
fn goes<'a, 't>(
    config: &Config,
    store: &Path,
    all: &'a [Conversation],
    chosen: Chosen<&'a Conversation>,
    text: &'t str,
    plain: bool,
) -> Result<Goes<'a, 't>, Not> {
    let typed = Typed::read(text, plain);
    if typed.of_all().is_some() {
        return Err(Not::Given(
            "everything at once is stopped or resumed only by you, writing it in Telegram. Nothing was changed".into(),
        ));
    }
    // It takes back what waits in the store of the Gateway, where nothing of a door is.
    if matches!(&typed.command, Some((name, _)) if name == "/cancel") {
        return Err(Not::Given(
            "/cancel is not done here: what you sent is with its conversation already. Nothing was withdrawn. /stop stops what works".into(),
        ));
    }
    let main = all.iter().find(|c| Some(&c.id) == config.main.as_ref());
    let general = || main.ok_or_else(|| Not::Given("there is no general conversation here".into()));
    if typed.is_order() {
        let names = match typed.selector {
            Some(name) => Some((name, those(store, all, main, name)?)),
            None => None,
        };
        let nothing = "nothing was changed";
        let to = meant(names, chosen, nothing).map_err(Not::Given)?;
        let to = to.map_or_else(general, Ok)?;
        return Ok(Goes {
            to,
            text: typed.body,
            is: typed.is(),
        });
    }
    let is = Is::Words;
    // What they chose in the app gets all that they wrote, as it is.
    match chosen {
        Chosen::Nothing => {}
        Chosen::One(to) if main.is_some_and(|m| m.id == to.id) => {
            return Ok(Goes { to, text, is });
        }
        Chosen::One(to) => return words(to, text),
        Chosen::Gone => {
            let why = "that conversation is not there, or it changed";
            return Err(Not::Given(why.into()));
        }
    }
    let main = general()?;
    if let Some(name) = typed.selector
        && let [to] = those(store, all, Some(main), name)?[..]
    {
        return words(to, typed.body);
    }
    // One that names none of them, or more than one, is a word like another.
    Ok(Goes { to: main, text, is })
}

/// Words for a conversation beside the general one.
fn words<'a, 't>(to: &'a Conversation, text: &'t str) -> Result<Goes<'a, 't>, Not> {
    if for_a_harness(text) {
        let why = "what begins with / is taken by another conversation only as an order, with nothing attached. Nothing was sent";
        return Err(Not::Given(why.into()));
    }
    let is = Is::Words;
    Ok(Goes { to, text, is })
}

/// The conversations beside the general one that a name is of, as each one is
/// called now.
fn those<'a>(
    store: &Path,
    all: &'a [Conversation],
    main: Option<&Conversation>,
    name: &str,
) -> Result<Vec<&'a Conversation>, Not> {
    let unknown = |e: &dyn std::fmt::Display| {
        eprintln!("daimon-reception: what is called {name}: {e}");
        Not::Given("it cannot be known now which conversation that is".into())
    };
    if !store.exists() {
        return Err(unknown(&"there is no store"));
    }
    let names = FlagStore::read_only(store).and_then(|s| s.names());
    let names = names.map_err(|e| unknown(&e))?.into_iter();
    let mut names: HashMap<_, _> = names.map(|(key, name)| (key.0, name)).collect();
    let chat = main
        .and_then(|m| m.id.split_once(':'))
        .map(|(chat, _)| chat);
    let others = all.iter().filter(|c| main.is_none_or(|m| m.id != c.id));
    let all = others.filter_map(|c| {
        let (its, thread) = c.id.split_once(':')?;
        let thread = thread.parse().ok().filter(|_| Some(its) == chat)?;
        let name = names
            .remove(&c.id)
            .map_or_else(|| c.name.as_str().into(), Into::into);
        Some((thread, name, c))
    });
    Ok(called(name, all))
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

/// The files that it names.
fn attached(named: &Value) -> Result<Vec<OriginalFile>, Not> {
    const WRONG: Not = Not::Asked("Select the files again");
    let files: Vec<OriginalFile> = serde_json::from_value(named.clone()).map_err(|_| WRONG)?;
    let all: u64 = files.iter().map(|f| f.size).sum();
    if files.len() > MANY || !files.iter().all(is_file) || all > FILES {
        return Err(WRONG);
    }
    Ok(files)
}

/// The one that is a recording of what they said, to be written down. Of more than one
/// it is not known which.
fn spoken(files: &[OriginalFile]) -> Option<&OriginalFile> {
    let mut all = files.iter().filter(|f| f.spoken);
    let one = all.next().filter(|f| f.mime.starts_with("audio/"))?;
    all.next().is_none().then_some(one)
}

/// The recording that came among the files of a message, and its type.
pub(crate) fn said_beside(store: &Path, original: &OriginalSubmit) -> Option<(String, Vec<u8>)> {
    let files = attached(original.more.get("files")?).ok()?;
    let its = spoken(&files)?;
    let bytes = read_gateway_file(store, &its.sha256, FILE).ok()?;
    Some((its.mime.clone(), bytes))
}

/// Whether each of them is still kept, for the entry to read it.
fn still(store: &Path, files: &[OriginalFile]) -> Result<(), Not> {
    for f in files {
        let kept = read_gateway_file(store, &f.sha256, FILE);
        if kept.is_ok_and(|bytes| bytes.len() as u64 == f.size) {
            continue;
        }
        let why = format!("the file {} is no longer kept. Attach it again", f.name);
        return Err(Not::Given(why));
    }
    Ok(())
}

/// Gives it to the first that is there.
pub(crate) fn give(message: &Message) -> Result<(), Not> {
    if message.again {
        return Ok(());
    }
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
