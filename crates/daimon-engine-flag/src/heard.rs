//! What a microphone heard that calls the daimon (#2189), as the module that
//! listens gives it to the conversation it is configured for. Only what calls
//! the daimon comes this way, never all that is heard.
//!
//! The being has one conversation that receives what comes for it and names
//! none ([`Receives`]), made to speak with it. What is heard there does not
//! count as an automatic turn of the core: it is counted here, where it comes
//! in, by the hour and by the day, so that no module leaves the count by the
//! name it gives to what it brings.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::store::{FlagStore, i, journal_in};
use crate::way_back::MayServe;
use crate::{Admission, ConversationKey, EntryPoint, FlagError, IngressKind};

/// The module that brings it.
pub const MODULE: &str = "heard";

/// What the id of each thing heard begins with wherever it is kept: two
/// producers may give the same one.
const KEYS: &str = "heard:";

/// The id under which what was given as `dedup` is kept.
#[must_use]
pub fn key(dedup: &str) -> String {
    format!("{KEYS}{dedup}")
}

/// What was given, of the id under which it is kept.
#[must_use]
pub fn given_as(key: &str) -> &str {
    key.strip_prefix(KEYS).unwrap_or(key)
}

const HOUR: u64 = 3_600_000;

/// The longest that its answer is waited for.
pub const LONGEST_WAIT_MS: u64 = 60_000;

/// The longest text, and the longest name, in characters.
const TEXT: usize = 4_000;
const NAME: usize = 80;
/// How far ahead the clock of a microphone may be, in milliseconds.
const AHEAD: u64 = 5 * 60 * 1_000;
/// 2020-01-01, in milliseconds: a time in seconds is before it.
const SINCE: u64 = 1_577_836_800_000;

/// What is given.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    text: String,
    place: String,
    microphone: String,
    /// When it was said, in milliseconds.
    at: u64,
    seems: Option<String>,
    sure: Option<f64>,
}

/// The journal's payload of what `given` says, heard by `now`.
///
/// # Errors
/// What is missing in it, or out of its bounds.
pub fn payload(dedup: &str, given: &str, now: u64) -> Result<Value, String> {
    let Given {
        text,
        place,
        microphone,
        at,
        seems,
        sure,
    } = serde_json::from_str(given).map_err(|e| e.to_string())?;
    let bounded = |of: &str, most| !of.trim().is_empty() && of.chars().count() <= most;
    let name = |of: &str| bounded(of, NAME) && !of.chars().any(char::is_control);
    let wrong = if !name(&place) || !name(&microphone) || !seems.as_deref().is_none_or(name) {
        format!("place, microphone and seems are names of 1 to {NAME} characters, in one line")
    } else if !bounded(&text, TEXT) {
        format!("text has 1 to {TEXT} characters")
    } else if !(SINCE..=now.saturating_add(AHEAD)).contains(&at) {
        "at is when it was said, in milliseconds since 1970, and not in the future".into()
    } else if !sure.is_none_or(|s| seems.is_some() && (0.0..=1.0).contains(&s)) {
        "sure goes from 0 to 1, and with seems".into()
    } else if dedup.trim().is_empty() {
        "DEDUP is empty".into()
    } else {
        // As `Heard` of the new core's model reads it.
        let mut heard = json!({"place": place, "microphone": microphone, "at": at});
        if let Some(seems) = seems {
            heard["seems"] = seems.into();
        }
        if let Some(sure) = sure {
            heard["sure"] = sure.into();
        }
        return Ok(
            json!({"module": MODULE, "kind": "heard", "dedup": key(dedup), "text": text, "heard": heard}),
        );
    };
    Err(wrong)
}

/// The conversation that receives what comes for the being and names none, and
/// how much may be heard there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receives {
    /// The conversation.
    pub conversation: ConversationKey,
    /// How many in an hour.
    pub hour: u64,
    /// How many in a day.
    pub day: u64,
}

/// How something heard came in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Taken {
    /// Where it is.
    #[serde(flatten)]
    pub admission: Admission,
    /// The conversation it came to.
    pub conversation: ConversationKey,
    /// It came past the cap: it is kept there, with no answer yet.
    pub held: bool,
}

fn receives_in(conn: &Connection) -> Result<Option<Receives>, FlagError> {
    let sql = "SELECT value FROM meta WHERE key = 'receives'";
    let kept: Option<String> = conn.query_row(sql, [], |r| r.get(0)).optional()?;
    Ok(kept.map(|kept| serde_json::from_str(&kept)).transpose()?)
}

/// What was heard there after `since`, without what was past the cap: that got
/// no turn, and who speaks on would never have room again.
fn heard_since(conn: &Connection, to: &ConversationKey, since: u64) -> Result<u64, FlagError> {
    let sql = "SELECT COUNT(*) FROM journal WHERE conversation = ?1 AND at > ?2
        AND entry = 'alert' AND json_extract(payload, '$.heard.cap.past') = 0";
    let n: i64 = conn.query_row(sql, params![to.as_str(), i(since)], |r| r.get(0))?;
    Ok(n.unsigned_abs())
}

/// Why what is heard is not taken now: it may end in a release that does not
/// know it, as the message of any module. One of those that may serve from now on
/// (`may_serve`) is of before it, or does not say what it reads; or a conversation
/// of the new engine is served now by one that is, or that never said. One that no
/// entry serves, closed or never opened, does not count, whatever it was last: what
/// opens it is one of the first two. Nor does one of the old engine, which reads
/// it in no release.
fn not_yet(conn: &Connection, may_serve: &[MayServe]) -> Result<Option<String>, FlagError> {
    let knows = |reads: Option<u64>| reads.is_some_and(|n| n >= u64::from(crate::READS_HEARD));
    let releases = may_serve.iter().filter(|r| !knows(r.reads)).map(|r| {
        let is = if r.back {
            "the release to go back to (if nobody is to, take it out of the folder of the releases)"
        } else {
            "the release that `current` names"
        };
        format!("{}, {is}, does not know it", r.name)
    });
    let mut all = conn.prepare(
        "SELECT o.conversation, c.name FROM owners o LEFT JOIN conversations c ON c.id = o.conversation
         WHERE o.engine = 'new' ORDER BY o.conversation",
    )?;
    let all = all.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
    let mut old = Vec::new();
    for one in all {
        let (key, name): (String, Option<String>) = one?;
        let key = ConversationKey::new(key);
        let reads = crate::store::kept_in(conn, &crate::aside::of(&key))?;
        if !knows(reads.and_then(|n| n.as_u64())) {
            old.push((key, name));
        }
    }
    // Most times there is none, and nobody is asked.
    let locks = if old.is_empty() {
        crate::pauses::Locks::new()
    } else {
        crate::pauses::locked()
    };
    old.retain(|(key, _)| crate::pauses::holder_in(conn, key, &locks).is_some());
    let conversations = old.iter().map(|(key, name)| {
        let name = name.as_deref().unwrap_or("with no name");
        format!(
            "conversation {key} ({name}) is served by a release that does not know it, until it crosses (`daimon-release status`)"
        )
    });
    let why: Vec<String> = releases.chain(conversations).collect();
    Ok((!why.is_empty()).then(|| why.join("; ")))
}

impl FlagStore {
    /// The conversation that receives what comes for the being and names none.
    pub fn receives(&self) -> Result<Option<Receives>, FlagError> {
        receives_in(&self.conn)
    }

    /// Writes it.
    pub fn set_receives(&mut self, receives: &Receives) -> Result<(), FlagError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES('receives', ?1)",
            [serde_json::to_string(receives)?],
        )?;
        Ok(())
    }

    /// Where the entry that serves a conversation has its local door: it says so
    /// as it starts.
    pub fn say_door(&self, key: &ConversationKey, door: &Path) -> Result<(), FlagError> {
        self.keep(&door_of(key), &json!(door))
    }

    /// That door. `None`: no entry with one ever served it.
    pub fn door(&self, key: &ConversationKey) -> Result<Option<PathBuf>, FlagError> {
        let door = self.kept(&door_of(key))?;
        Ok(door.and_then(|d| d.as_str().map(PathBuf::from)))
    }

    /// Gives something heard ([`payload`]) to a conversation, or to the one
    /// that receives what names none, once for its id. `None`: none is named and
    /// none receives it, and nothing is written. Nor is it where the release
    /// that serves that one does not know it ([`FlagError::NotRead`]), nor while
    /// another that may come to have it does not ([`FlagError::NotYet`]): of those
    /// that may serve from now on (`may_serve`, [`crate::way_back`]), or that serve
    /// any conversation now. This is the one way in, whoever names whom.
    pub fn journal_heard(
        &mut self,
        to: Option<ConversationKey>,
        mut payload: Value,
        may_serve: &[MayServe],
        now: u64,
    ) -> Result<Option<Taken>, FlagError> {
        let tx = self.tx()?;
        let receives = receives_in(&tx)?;
        let Some(to) = to.or_else(|| receives.as_ref().map(|r| r.conversation.clone())) else {
            return Ok(None);
        };
        crate::aside::reads(&tx, &to, MODULE)?;
        if let Some(why) = not_yet(&tx, may_serve)? {
            return Err(FlagError::NotYet(why));
        }
        if let Some(Receives { hour, day, .. }) = receives.filter(|r| r.conversation == to) {
            let full = |most, since| Ok::<_, FlagError>(heard_since(&tx, &to, since)? >= most);
            let past =
                full(hour, now.saturating_sub(HOUR))? || full(day, now.saturating_sub(24 * HOUR))?;
            payload["heard"]["cap"] = json!({"hour": hour, "day": day, "past": past});
        }
        let dedup = payload["dedup"].as_str().unwrap_or_default().to_owned();
        let (door, kind) = (EntryPoint::Alert, IngressKind::Return);
        let admission = journal_in(&tx, &to, door, kind, &dedup, &payload, now)?;
        // Of the same one given again, how it came in the first time.
        let held = tx.query_row(
            "SELECT json_extract(payload, '$.heard.cap.past') = 1 FROM journal
             WHERE conversation = ?1 AND dedup = ?2",
            params![to.as_str(), dedup],
            |r| r.get::<_, Option<bool>>(0),
        );
        let held = held.optional()?.flatten().unwrap_or_default();
        tx.commit()?;
        Ok(Some(Taken {
            admission,
            conversation: to,
            held,
        }))
    }
}

fn door_of(key: &ConversationKey) -> String {
    format!("door:{key}")
}

/// Says one line at an entry's local door, and reads its answer.
fn say_at(door: &Path, said: &Value, wait: Duration) -> std::io::Result<Value> {
    let mut stream = UnixStream::connect(door)?;
    stream.set_write_timeout(Some(wait))?;
    stream.set_read_timeout(Some(wait))?;
    stream.write_all(format!("{said}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

/// Rings the bell of the entry at this door, which then reads its journal at
/// once. Nothing depends on it: it looks by itself a moment later, and whoever
/// rings waits for it no more than that.
pub fn ring(door: PathBuf, key: &ConversationKey) {
    const AT_MOST: Duration = Duration::from_millis(100);
    let (done, rung) = std::sync::mpsc::channel();
    let said = json!({ "rings": key });
    std::thread::spawn(move || {
        let _ = say_at(&door, &said, AT_MOST);
        let _ = done.send(());
    });
    let _ = rung.recv_timeout(AT_MOST);
}

/// Asks the entry at this door for what follows the piece `after` of the answer
/// to what was heard as `dedup`, and waits for it up to `wait_ms`.
///
/// # Errors
/// No entry answers there, or it refuses.
pub fn answer(
    door: &Path,
    key: &ConversationKey,
    (dedup, after): (&str, u64),
    wait_ms: u64,
) -> Result<Value, String> {
    let asked = json!({"dedup": dedup, "after": after, "wait_ms": wait_ms});
    let said = json!({"heard_answer": {"of": key, "asked": asked}});
    ask(door, key, &said, wait_ms)
}

/// Says what was heard of a piece of the answer to what was heard as `dedup`,
/// as it was read aloud: `spoken`, `not_spoken`, or `cut` after a text. When it
/// returns the entry has it, so what is given next comes after it.
///
/// # Errors
/// No entry answers there, or it refuses.
pub fn receipt(
    door: &Path,
    key: &ConversationKey,
    (dedup, piece): (&str, u64),
    outcome: &str,
    cut: Option<&str>,
) -> Result<Value, String> {
    let how = match (outcome, cut) {
        ("spoken" | "not_spoken", None) => json!({"outcome": outcome}),
        ("cut", Some(text)) => json!({"outcome": outcome, "text": text}),
        _ => return Err("it is spoken, not_spoken, or cut and the TEXT that was heard".into()),
    };
    let said = json!({"dedup": dedup, "piece": piece, "how": how});
    ask(
        door,
        key,
        &json!({"heard_receipt": {"of": key, "said": said}}),
        0,
    )
}

fn ask(door: &Path, key: &ConversationKey, said: &Value, wait_ms: u64) -> Result<Value, String> {
    let wait = Duration::from_millis(wait_ms) + Duration::from_secs(5);
    let answer = say_at(door, said, wait).map_err(|e| format!("{key} is not served now: {e}"))?;
    match answer["refused"].as_str() {
        Some(why) => Err(why.into()),
        None => Ok(answer),
    }
}
