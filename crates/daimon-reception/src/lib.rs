//! The door of a being for the apps of its person (#1787): what they ask, in
//! the documents of Gateway client API v1.
//!
//! - **It decides nothing.** The order is in the index of the being, and the
//!   words in the core of each conversation. It reads them, and writes neither.
//! - **Of one person.** Everything here is the paired person's: who asks is
//!   known before, by who serves this.
//! - **What is not there is said so.** A row whose words are not kept is given
//!   all the same, without them and saying it; one whose words cannot be read
//!   now is an error, so that nobody takes the page as whole.

#![forbid(unsafe_code)]

mod accept;
mod cores;
mod files;
mod give;
mod grants;
mod live;
mod permits;
mod program;
mod seen;
pub mod serve;
mod sounds;
mod stands;
mod tail;
mod topics;
mod voice;
mod works;
mod wrong;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use daimon_client::v1::{
    Conversations, EventText, INSTRUCTION_READ, Instructions, OriginalId, STREAM_PAGE, StreamEvent,
    StreamFile, StreamInstructions, StreamPage, Topic,
};
use daimon_engine_flag::FlagStore;
use daimon_stream::{Conversation, Line, Page, Reader};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use accept::{Accepts, Operator};
use accept::{Asks, Chosen};
use cores::{Cores, Lacks};
pub use files::{Files, files};
pub use grants::{Device, Grants, Unknown};
pub use permits::{Act, Authority, Gives, Permits};
pub use sounds::Sounds;
use stands::{Stands, stands};
pub use tail::{Kept, Missed, Tail};
pub use topics::{Row, Topics, list};
pub use voice::{Reads, Voices};

/// The identity of the documents of the stream.
const STREAM: &str = "daimon.gateway-stream/v1";
/// From how many characters a text says how long it is.
const LONG: usize = 4000;

/// Whose door it is, and where its index is.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The paired person, as the index names them.
    pub person: String,
    /// The index of the being (`being-stream.sqlite3`).
    pub index: PathBuf,
    /// The conversation that is the general one, as a row calls it.
    #[serde(default)]
    pub main: Option<String>,
    /// Where it answers, to serve (`127.0.0.1:PORT`).
    #[serde(default)]
    pub listen: Option<std::net::SocketAddr>,
    /// The devices of the person, to serve.
    #[serde(default)]
    pub devices: Option<Grants>,
    /// How the person accepts a device here. Without it, none is accepted.
    #[serde(default)]
    pub accepts: Option<Accepts>,
    /// The store beside which the files that come with a message are kept, which
    /// is that of the entries (`flag_store`). Without it, nothing is taken here.
    #[serde(default)]
    pub files: Option<PathBuf>,
    /// What who watches the alerts writes for the person. Without it, this door
    /// has none to tell.
    #[serde(default)]
    pub alerts: Option<PathBuf>,
    /// Who reads aloud. Without it, nothing is read.
    #[serde(default)]
    pub reads: Option<Reads>,
    /// A folder of its own, where it writes until where the stream was told.
    /// Without it, that ends with the process.
    #[serde(default)]
    pub state: Option<PathBuf>,
    /// Where the recordings are kept for some time. Without it, none is.
    #[serde(default)]
    pub sounds: Option<Sounds>,
}

impl Config {
    /// What is said in that file, and of the voices beside it.
    pub fn read(path: &std::path::Path) -> Result<Self, String> {
        let wrong = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        let text = std::fs::read_to_string(path).map_err(|e| wrong(&e))?;
        let mut config: Self = serde_json::from_str(&text).map_err(|e| wrong(&e))?;
        if let Some(reads) = &mut config.reads {
            reads.beside(path)?;
        }
        Ok(config)
    }
}

/// The devices that have access now, and by where each one goes: `door`, or still
/// the `web`. With their names and no credential.
pub fn devices(config: &Config) -> Result<Vec<serde_json::Value>, String> {
    let (person, grants, state) = kept(config)?;
    seen::devices(grants, person, state).map_err(|e| format!("{e:?}"))
}

/// The voice that reads aloud here, and who chose it and when, if somebody did.
pub fn voice(config: &Config) -> Result<serde_json::Value, String> {
    let reads = config.reads.as_ref().ok_or("nobody reads aloud here")?;
    let chosen = (reads.chosen(config.state.as_deref())).map_err(|e| format!("{e:?}"))?;
    let now = reads.reads(chosen.as_ref());
    let chosen = (chosen.as_ref()).filter(|c| c.voice == now && c.by_them());
    Ok(serde_json::json!({"voice": now, "chosen": chosen}))
}

/// The apps that wait to be a device of the person: the code that each one shows,
/// what it says that it is, and when it asked.
pub fn asks(config: &Config) -> Result<Vec<serde_json::Value>, String> {
    let (person, grants, state) = kept(config)?;
    (Asks::new(Some(state)).all(grants, person)).map_err(|e| format!("{e:?}"))
}

/// Accepts one of them for the person, in the name of the operator: the one with
/// this code, or the only one. What it says is `accepted` with which one it was,
/// `choose` with those that wait, or `nobody`.
pub fn approve(
    config: &Config,
    code: Option<&str>,
    by: &Operator<'_>,
) -> Result<serde_json::Value, String> {
    let (person, grants, state) = kept(config)?;
    let done = Asks::new(Some(state)).approve(grants, person, code, by);
    Ok(match done.map_err(|e| format!("{e:?}"))? {
        Chosen::Accepted(one) => serde_json::json!({"state": "accepted", "device": one}),
        Chosen::Choose(all) => serde_json::json!({"state": "choose", "waiting": all}),
        Chosen::Nobody => serde_json::json!({"state": "nobody"}),
    })
}

/// Whose devices they are, where they are kept, and the folder of the door.
fn kept(config: &Config) -> Result<(i64, &grants::Grants, &std::path::Path), String> {
    let person = (config.person.parse())
        .map_err(|_| format!("the person {} is not a number", config.person))?;
    let grants = config.devices.as_ref().ok_or("the devices are not said")?;
    let state = config.state.as_ref().ok_or("its own folder is not said")?;
    Ok((person, grants, state))
}

/// What an app asks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "operation", deny_unknown_fields)]
pub enum Ask {
    /// A page of the stream.
    #[serde(rename = "stream.events")]
    Events {
        /// Only what came after this number.
        #[serde(default)]
        after: i64,
        /// The last ones before this number; 0: of all.
        before: Option<i64>,
        /// Of this topic only; with `before`.
        topic: Option<String>,
        /// Only where these instructions stand, and no events.
        instructions: Option<Vec<String>>,
    },
    /// The conversations, and how each one is now.
    #[serde(rename = "topic.list")]
    Topics {
        /// Those that the person put away, and not the others.
        #[serde(default)]
        archived: bool,
    },
    /// The whole text of one event.
    #[serde(rename = "event.text")]
    Text {
        /// Its number.
        seq: i64,
    },
    /// A file of an event. Its answer is the bytes ([`Door::file`]).
    #[serde(rename = "file.read")]
    File {
        /// Its number.
        seq: i64,
        /// The file, by what the event says.
        sha256: String,
    },
}

/// What it answers.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Answer {
    /// To `stream.events`.
    Page(Box<StreamPage>),
    /// To `stream.events` that names instructions.
    Standing(StreamInstructions),
    /// To `topic.list`.
    Topics(Box<Conversations>),
    /// To `event.text`.
    Text(EventText),
    /// To `file.read`: what it is; the bytes go apart.
    File(StreamFile),
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// It is not asked as the contract says.
    Invalid,
    /// There is no such event, or it has no such file.
    Unknown,
    /// It was there, and is no longer kept.
    Gone,
    /// It cannot be read now, and why: for the record, not for who asks.
    Unavailable(String),
}

impl From<Lacks> for Refusal {
    fn from(e: Lacks) -> Self {
        match e {
            Lacks::Gone => Self::Gone,
            Lacks::Now(why) => Self::Unavailable(why),
        }
    }
}

impl From<daimon_stream::Error> for Refusal {
    fn from(e: daimon_stream::Error) -> Self {
        Self::Unavailable(e.to_string())
    }
}

/// The door, open.
#[derive(Debug)]
pub struct Door {
    index: Reader,
    cores: Cores,
    /// Where it is what the person put away.
    store: Option<PathBuf>,
}

/// The conversations, by what a row calls them.
type Known = HashMap<String, Conversation>;

impl Door {
    /// The greatest number that there is.
    pub fn newest(&self) -> Result<i64, Refusal> {
        let last = self.index.before(0, None, 1)?.rows;
        Ok(last.last().map_or(0, |row| row.seq))
    }

    /// Which index it is.
    pub(crate) fn epoch(&self) -> Result<String, Refusal> {
        Ok(self.index.epoch()?)
    }

    /// The numbers that there are after one, the smallest first.
    pub fn numbers(&self, after: i64, limit: usize) -> Result<Vec<i64>, Refusal> {
        Ok(self.index.numbers(after, limit)?)
    }

    /// The conversations, and when something was last said in each.
    /// `archived`: those that are away, and not the others.
    pub fn topics(&self, archived: bool) -> Result<Vec<Row>, Refusal> {
        // One state of the index for all that the list says.
        let _now = self.index.still()?;
        let (all, away) = (self.conversations()?, self.away()?);
        let all = (all.into_iter()).filter(|c| away.contains(&c.id) == archived);
        all.map(|c| {
            let last = self.index.last(&c.id)?;
            Ok((c, last))
        })
        .collect()
    }

    /// The conversations, as they are known here.
    pub fn conversations(&self) -> Result<Vec<Conversation>, Refusal> {
        Ok(self.index.conversations()?)
    }

    /// Those that the person put away, and where nothing was said to them or by
    /// them since: what comes later brings one back by itself, by whatever way it
    /// came, so nothing that is for them stays out of sight.
    fn away(&self) -> Result<BTreeSet<String>, Refusal> {
        let Some(store) = self.store.as_ref().filter(|s| s.exists()) else {
            return Ok(BTreeSet::new());
        };
        let said = FlagStore::read_only(store).and_then(|s| s.all_put_away());
        let said = said.map_err(|e| Refusal::Unavailable(format!("what is away: {e}")))?;
        let mut away = BTreeSet::new();
        for it in said.into_iter().filter(|it| it.away) {
            let id = it.conversation.as_str();
            if !self.index.news(id, it.at)? {
                away.insert(id.to_owned());
            }
        }
        Ok(away)
    }

    /// Where a message that the person gave stands now.
    pub(crate) fn stands(
        &mut self,
        config: &Config,
        journal: &Path,
        id: &OriginalId,
    ) -> Result<Stands, Refusal> {
        let all = self.index.conversations()?;
        stands(config, journal, &all, &mut self.cores, id)
    }

    /// Opens the index. What it points to is opened when it is asked for.
    pub fn open(config: &Config) -> Result<Self, Refusal> {
        Self::at(&config.index, &config.person, config.files.clone())
    }

    fn at(index: &Path, person: &str, store: Option<PathBuf>) -> Result<Self, Refusal> {
        Ok(Self {
            index: Reader::open(index, person)?,
            cores: Cores::of(person, store.clone()),
            store,
        })
    }

    /// Answers what is here. How the conversations are is asked to others
    /// ([`list`]).
    pub fn answer(&mut self, ask: &Ask) -> Result<Answer, Refusal> {
        match ask {
            Ask::Events {
                after: 0,
                before: None,
                topic: None,
                instructions: Some(named),
            } => standing(named).map(Answer::Standing),
            Ask::Events {
                after,
                before,
                topic,
                instructions: None,
            } => {
                let page = self.page(*after, *before, topic.as_deref())?;
                Ok(Answer::Page(Box::new(page)))
            }
            Ask::Events {
                instructions: Some(_),
                ..
            }
            | Ask::Topics { .. } => Err(Refusal::Invalid),
            Ask::Text { seq } => self.text(*seq).map(Answer::Text),
            Ask::File { seq, sha256 } => Ok(Answer::File(self.file(*seq, sha256)?.0)),
        }
    }

    fn known(&self) -> Result<Known, Refusal> {
        let all = self.index.conversations()?;
        Ok(all.into_iter().map(|c| (c.id.clone(), c)).collect())
    }

    fn page(
        &mut self,
        after: i64,
        before: Option<i64>,
        topic: Option<&str>,
    ) -> Result<StreamPage, Refusal> {
        if after < 0 || before.is_some_and(|b| b < 0 || after != 0) {
            return Err(Refusal::Invalid);
        }
        // One state of the index: a row never comes without its conversation.
        let now = self.index.still()?;
        let known = self.known()?;
        let only = match topic {
            None => None,
            Some(topic) => {
                let one = known.values().find(|c| c.topic.as_deref() == Some(topic));
                let one = one.filter(|_| before.is_some());
                Some(one.ok_or(Refusal::Invalid)?.id.clone())
            }
        };
        let Page {
            rows,
            more,
            earlier,
        } = match before {
            None => self.index.after(after, STREAM_PAGE)?,
            Some(before) => self.index.before(before, only.as_deref(), STREAM_PAGE)?,
        };
        drop(now);
        let items = (rows.iter())
            .map(|row| self.event(row, &known))
            .collect::<Result<Vec<_>, _>>()?;
        let first = items.first().map(|i| i.seq);
        let last = items.last().map(|i| i.seq);
        Ok(StreamPage {
            schema: STREAM.into(),
            instructions: Some(Instructions::default()),
            after: last.unwrap_or(before.map_or(after, |b| (b - 1).max(0))),
            more,
            before: before.map(|b| first.unwrap_or(b)),
            earlier: before.map(|_| earlier),
            topic: topic.map(|t| Topic(t.to_owned())),
            items,
        })
    }

    /// A row as an app reads it: its words, and what it says beside them.
    fn event(&mut self, row: &Line, known: &Known) -> Result<StreamEvent, Refusal> {
        let text = match self.words(row, known) {
            Ok(text) => text,
            Err(Lacks::Gone) => None,
            Err(now) => return Err(now.into()),
        };
        let doc = serde_json::from_str::<Option<Map<String, Value>>>(&row.links);
        let mut doc = doc.ok().flatten();
        if let Some(doc) = &mut doc {
            if row.kind == "original"
                && doc.get("role").is_some_and(|role| role == "human")
                && let Some(another) = self.another(row, known)?
            {
                doc.insert("role".into(), "peer".into());
                doc.insert("author".into(), another.into());
            }
            // How its text is cut is of the row that it was made from.
            doc.remove("cut");
            doc.remove("chars");
            match text.as_ref().map(|t| t.chars().count()) {
                Some(chars) if chars >= LONG => {
                    doc.insert("chars".into(), chars.into());
                }
                None if row.words.is_some() => {
                    doc.insert("gone".into(), true.into());
                }
                _ => {}
            }
        }
        let shown = row.shown.as_ref().and_then(|shown| known.get(shown));
        Ok(StreamEvent {
            seq: row.seq,
            topic: shown.and_then(|c| c.topic.clone()).map(Topic),
            session_id: shown.and_then(|c| c.session),
            kind: row.kind.clone(),
            source: row.source.clone(),
            key: row.key.clone(),
            at: row.at.clone(),
            text,
            doc,
        })
    }

    /// Who wrote a row that says that the person did, if its document says another.
    /// One with no words has no document, and is as it was written.
    fn another(&mut self, row: &Line, known: &Known) -> Result<Option<String>, Refusal> {
        let Some(at) = &row.words else {
            return Ok(None);
        };
        match known.get(&at.core) {
            Some(of) => Ok(self.cores.another(of, at)?),
            None => Ok(Some("author unknown".into())),
        }
    }

    /// The words of a row; none where it has none.
    fn words(&mut self, row: &Line, known: &Known) -> Result<Option<String>, Lacks> {
        let Some(at) = &row.words else {
            return Ok(None);
        };
        let of = known.get(&at.core).ok_or(Lacks::Gone)?;
        self.cores.text(of, at).map(Some)
    }

    fn row(&self, seq: i64) -> Result<Line, Refusal> {
        self.index.one(seq)?.ok_or(Refusal::Unknown)
    }

    fn text(&mut self, seq: i64) -> Result<EventText, Refusal> {
        let row = self.row(seq)?;
        let known = self.known()?;
        Ok(EventText {
            schema: STREAM.into(),
            seq,
            text: self.words(&row, &known)?.unwrap_or_default(),
        })
    }

    /// What an event says aloud: its text, if the daimon said it in the dialogue.
    /// A notice or an order is never read.
    pub(crate) fn aloud(&mut self, seq: i64) -> Result<String, Refusal> {
        let row = self.row(seq)?;
        let links: Value = serde_json::from_str(&row.links).unwrap_or_default();
        let dialogue = ["answer", "progress", "original_notice"].map(Value::from);
        // what the harness answered before there were cores has no kind
        let before = [
            "turns",
            "interaction_native_messages",
            "interaction_results",
        ];
        let answered = before.contains(&row.source.as_str())
            && links["kind"].is_null()
            && links["internal"] != true;
        if row.kind != "reply" || !(answered || dialogue.contains(&links["kind"])) {
            return Err(Refusal::Invalid);
        }
        let known = self.known()?;
        self.words(&row, &known)?.ok_or(Refusal::Gone)
    }

    /// A file of an event, and its bytes.
    pub fn file(&mut self, seq: i64, sha256: &str) -> Result<(StreamFile, Vec<u8>), Refusal> {
        let row = self.row(seq)?;
        let links: BTreeMap<String, Value> = serde_json::from_str(&row.links).unwrap_or_default();
        let file = (links.get("files").and_then(Value::as_array).into_iter())
            .flatten()
            .filter_map(|f| StreamFile::deserialize(f).ok())
            .find(|f| f.sha256 == sha256)
            .ok_or(Refusal::Unknown)?;
        let at = row.words.as_ref().ok_or(Refusal::Gone)?;
        let known = self.known()?;
        let of = known.get(&at.core).ok_or(Refusal::Gone)?;
        let body = self.cores.file(of, at, sha256)?;
        Ok((file, body))
    }
}

/// Where instructions stand. They are of the old Gateway: no core has any, and
/// one that is not known is not named.
fn standing(named: &[String]) -> Result<StreamInstructions, Refusal> {
    if named.is_empty() || named.len() > INSTRUCTION_READ {
        return Err(Refusal::Invalid);
    }
    Ok(StreamInstructions {
        schema: STREAM.into(),
        instructions: Instructions::default(),
    })
}

#[cfg(test)]
#[path = "../../daimon-engine-flag/tests/releases/mod.rs"]
mod releases;

#[cfg(test)]
#[path = "../tests/unit/door.rs"]
mod tests;
