//! The order of the being (`daimon-stream`, #1787): it follows the table of the
//! app's stream, apart from who writes it.
//!
//! - **The table is what there is to do.** Nothing waits in memory to be
//!   written: a thread of its own reads the rows of this conversation from the
//!   table, a page at a time, and gives the index those that it does not have.
//!   So an index that is locked, full or of somebody else holds neither the
//!   stream nor its next message, and is made whole later with nothing lost.
//! - **It needs no news to be whole.** As it starts it looks at all that the
//!   table has of this conversation, so what a release that does not know the
//!   index wrote comes too. After a failure it tries again by itself, each time
//!   later, up to a minute.
//! - **One thing the table does not say**: in which original of the core a
//!   message of Matrix came. Who writes the row says it here, for all that the
//!   history has as it starts and for each new one. None is left out, since the
//!   table alone cannot tell it later: what waits is two ids of a message that
//!   the history of this process has whole.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use daimon_stream::{Conversation, FILE, Index, Line, Words, topic};
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Row, params};

/// How many rows are read and written at once.
const PAGE: u32 = 500;
/// The longest that it waits after a failure.
const LATEST: Duration = Duration::from_secs(60);
/// Who writes the rows of a conversation of the core.
const SOURCES: [&str; 3] = ["core_deliveries", "core_originals", "core_turns"];

/// Where the rows of a conversation are.
#[derive(Debug, Clone)]
pub(crate) struct Place {
    /// The store with the table. The index is beside it.
    pub store: PathBuf,
    pub human: String,
    /// What every key of this conversation starts with. It ends with `/`.
    pub scope: String,
    pub home: String,
    /// The store of its core.
    pub core: PathBuf,
    /// The chat and the thread of its session there.
    pub chat: i64,
    pub thread: Option<i64>,
    /// Its title, where the store has none.
    pub name: String,
    /// What the being is called.
    pub being: String,
    /// The folder of its entry, where it says whether it is the general one.
    pub dir: PathBuf,
    /// Where its entry says how it is.
    pub status: String,
}

#[derive(Default)]
struct News {
    some: bool,
    ends: bool,
    /// Of messages of Matrix, by the key of their row: the original of the core
    /// that has them.
    batches: BTreeMap<String, String>,
}

#[derive(Default)]
struct Shared(Mutex<News>, Condvar);

impl Shared {
    fn news(&self) -> MutexGuard<'_, News> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Who follows the table, in a thread of its own until this is dropped.
pub(crate) struct Order {
    shared: Arc<Shared>,
}

impl Order {
    pub(crate) fn follow(place: Place) -> Self {
        let shared = Arc::new(Shared::default());
        let its = shared.clone();
        let thread = std::thread::Builder::new()
            .name("being-stream".into())
            .spawn(move || Follower::new(place).run(&its));
        if let Err(e) = &thread {
            eprintln!("daimon-entry: {FILE}: nobody follows the stream: {e}");
        }
        Self { shared }
    }

    /// The table has more. `batches`: the keys of messages of Matrix that are
    /// there, each with the original that has it. It never waits.
    pub(crate) fn more(&self, batches: impl IntoIterator<Item = (String, String)>) {
        let mut news = self.shared.news();
        news.batches.extend(batches);
        news.some = true;
        self.shared.1.notify_one();
    }
}

impl Drop for Order {
    fn drop(&mut self) {
        self.shared.news().ends = true;
        self.shared.1.notify_one();
    }
}

/// How far the table was read.
enum Read {
    /// All of this conversation, by key: the source and the last key and kind,
    /// and the number from which it goes on by number.
    All(usize, String, String, i64),
    /// All until this number.
    After(i64),
}

struct Follower {
    place: Place,
    /// What is after every key of the scope: `0` follows the `/` it ends with.
    end: String,
    table: Option<Connection>,
    index: Option<Index>,
    read: Option<Read>,
    /// What the index was told of this conversation.
    known: Option<Conversation>,
}

impl Follower {
    fn new(place: Place) -> Self {
        let end = format!("{}0", place.scope.trim_end_matches('/'));
        Self {
            place,
            end,
            table: None,
            index: None,
            read: None,
            known: None,
        }
    }

    fn run(mut self, shared: &Shared) {
        let mut told: Option<String> = None;
        let mut later = Duration::from_secs(1);
        loop {
            let mut news = shared.news();
            if news.ends {
                return;
            }
            news.some = false;
            // What it lacks of before goes in before what is new.
            let whole = matches!(self.read, Some(Read::After(_)));
            let batches: Vec<_> = (news.batches.iter().take(PAGE as usize))
                .filter(|_| whole)
                .map(|(key, original)| (key.clone(), original.clone()))
                .collect();
            drop(news);
            let done = self.step(&batches);
            // Nobody waits for what is said or closed here.
            let failed = match &done {
                Ok(_) => {
                    if told.take().is_some() {
                        eprintln!("daimon-entry: {FILE}: it is written again");
                    }
                    later = Duration::from_secs(1);
                    None
                }
                Err(why) => {
                    (self.table, self.index, self.known) = (None, None, None);
                    if told.as_ref() != Some(why) {
                        eprintln!("daimon-entry: {FILE}: {why}; it is tried again later");
                    }
                    told = Some(why.clone());
                    let wait = later;
                    later = (later * 2).min(LATEST);
                    Some(wait)
                }
            };
            let mut news = shared.news();
            if let Ok(more) = done {
                for (key, original) in &batches {
                    if news.batches.get(key) == Some(original) {
                        news.batches.remove(key);
                    }
                }
                if more || news.some || !news.batches.is_empty() {
                    continue;
                }
            }
            // After a failure, what comes does not hurry it.
            let _news = if let Some(wait) = failed {
                let ends = (shared.1).wait_timeout_while(news, wait, |n| !n.ends);
                ends.unwrap_or_else(PoisonError::into_inner).0
            } else {
                let some = shared.1.wait_while(news, |n| !n.some && !n.ends);
                some.unwrap_or_else(PoisonError::into_inner)
            };
        }
    }

    /// Gives the index a page of what it may not have. Whether there may be more.
    fn step(&mut self, batches: &[(String, String)]) -> Result<bool, String> {
        let failed = |e: rusqlite::Error| format!("the app's stream is not read: {e}");
        if self.table.is_none() {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let table = Connection::open_with_flags(&self.place.store, flags).map_err(failed)?;
            (table.busy_timeout(Duration::from_secs(5))).map_err(failed)?;
            self.table = Some(table);
        }
        let Some(table) = &self.table else {
            return Ok(false);
        };
        let (mut lines, read, more) = self.page(table).map_err(failed)?;
        let known = self.conversation(table).map_err(failed)?;
        for (key, original) in batches {
            let row = table
                .prepare_cached(
                    "SELECT seq,kind,source,source_key,at,doc FROM integrator_stream
                     WHERE source='core_originals' AND source_key=?1 AND kind='original'",
                )
                .and_then(|mut one| one.query_row([key], held).optional())
                .map_err(failed)?;
            let line = row.and_then(|row| self.line(row, Some(original)));
            lines.extend(line);
        }
        if !lines.is_empty() || self.known.as_ref() != Some(&known) {
            self.give(&lines, &known)?;
            self.known = Some(known);
        }
        self.read = Some(read);
        Ok(more)
    }

    /// What who reads the rows has to know of this conversation. Its session is
    /// the person's own one only.
    fn conversation(&self, table: &Connection) -> rusqlite::Result<Conversation> {
        let of = &self.place;
        let sql = "SELECT id,codex_thread_id,session_title FROM sessions
                   WHERE chat_id=?1 AND thread_id IS ?2 AND creator_user_id=?3";
        let found = (table.prepare_cached(sql)?)
            .query_row(params![of.chat, of.thread, of.human], |r| {
                let session: i64 = r.get(0)?;
                let native: Option<String> = r.get(1)?;
                Ok((session, native, r.get::<_, Option<String>>(2)?))
            })
            .optional()?;
        let mut it = Conversation {
            id: of.home.clone(),
            topic: None,
            session: None,
            store: of.core.clone(),
            name: of.name.clone(),
            status: Some(of.status.clone()),
        };
        if let Some((session, native, title)) = found {
            it.topic = Some(topic(session, of.chat, of.thread, native.as_deref()));
            it.session = Some(session);
            it.name = title.filter(|t| !t.is_empty()).unwrap_or(it.name);
            // The general one is where the person talks to the being: it has its
            // name, and not one that was taken from what was said first.
            if crate::submit::is_general(&of.dir) && !self.named(table)? {
                it.name.clone_from(&of.being);
            }
        }
        Ok(it)
    }

    /// Whether the person gave this conversation its name. Only the store of the
    /// Gateway says it, and it is read only here.
    fn named(&self, table: &Connection) -> rusqlite::Result<bool> {
        let of = &self.place;
        let sql = "SELECT EXISTS(SELECT 1 FROM bot_state b JOIN sessions s
                   ON b.key='session_title_owner:'||s.chat_id||':'||s.thread_id
                   WHERE s.chat_id=?1 AND s.thread_id IS ?2 AND s.session_title<>'')";
        (table.prepare_cached(sql)?).query_row(params![of.chat, of.thread], |r| r.get(0))
    }

    fn page(&self, table: &Connection) -> rusqlite::Result<(Vec<Line>, Read, bool)> {
        let started;
        let read = if let Some(read) = &self.read {
            read
        } else {
            let sql = "SELECT ifnull(max(seq),0) FROM integrator_stream";
            let newest = table.query_row(sql, [], |r| r.get(0))?;
            started = Read::All(0, self.place.scope.clone(), String::new(), newest);
            &started
        };
        match read {
            Read::All(source, key, kind, newest) => {
                let rows: Vec<Held> = table
                    .prepare_cached(
                        "SELECT seq,kind,source,source_key,at,doc FROM integrator_stream
                         WHERE source=?1 AND (source_key,kind)>(?2,?3) AND source_key<?4
                         ORDER BY source_key,kind LIMIT ?5",
                    )?
                    .query_map(params![SOURCES[*source], key, kind, self.end, PAGE], held)?
                    .collect::<Result<_, _>>()?;
                let next = match rows.last() {
                    Some(last) if rows.len() == PAGE as usize => {
                        Read::All(*source, last.key.clone(), last.kind.clone(), *newest)
                    }
                    _ if source + 1 < SOURCES.len() => {
                        Read::All(source + 1, self.place.scope.clone(), String::new(), *newest)
                    }
                    _ => Read::After(*newest),
                };
                let lines = rows.into_iter().filter_map(|row| self.line(row, None));
                Ok((lines.collect(), next, true))
            }
            Read::After(seq) => {
                let rows: Vec<Held> = table
                    .prepare_cached(
                        "SELECT seq,kind,source,source_key,at,doc FROM integrator_stream
                         WHERE seq>?1 ORDER BY seq LIMIT ?2",
                    )?
                    .query_map(params![seq, PAGE], held)?
                    .collect::<Result<_, _>>()?;
                let more = rows.len() == PAGE as usize;
                let next = Read::After(rows.last().map_or(*seq, |last| last.seq));
                let mine = |row: &Held| {
                    SOURCES.contains(&row.source.as_str())
                        && (self.place.scope.as_str()..self.end.as_str())
                            .contains(&row.key.as_str())
                };
                let lines = rows.into_iter().filter(mine);
                let lines = lines.filter_map(|row| self.line(row, None));
                Ok((lines.collect(), next, more))
            }
        }
    }

    /// A row of the table as the index has it. None: it is a message of Matrix,
    /// and nobody said yet which original (`batch`) has it.
    fn line(&self, row: Held, batch: Option<&String>) -> Option<Line> {
        let id = row.key.strip_prefix(&self.place.scope)?;
        let matrix = id.strip_prefix("matrix:");
        let words = match (row.kind.as_str(), matrix) {
            ("original", Some(message)) => Some(("original", batch?.clone(), Some(message))),
            ("original", None) => Some(("original", id.to_owned(), None)),
            ("reply", None) => Some(("delivery", id.to_owned(), None)),
            // What the being sent over Matrix says itself which document has
            // it. One from before they were kept in the core has none.
            ("reply", Some(_)) => sent_as(row.doc.as_deref()).map(|d| ("delivery", d, None)),
            _ => None,
        };
        let words = words.map(|(doc, id, part)| Words {
            core: self.place.home.clone(),
            doc,
            id,
            part: part.map(str::to_owned),
        });
        Some(Line {
            seq: row.seq,
            kind: row.kind,
            source: row.source,
            at: row.at,
            shown: Some(self.place.home.clone()),
            words,
            links: row.doc?,
            key: row.key,
        })
    }

    fn give(&mut self, lines: &[Line], known: &Conversation) -> Result<(), String> {
        let mut index = if let Some(index) = self.index.take() {
            index
        } else {
            let path = self.place.store.with_file_name(FILE);
            Index::open(&path, &self.place.human).map_err(|e| e.to_string())?
        };
        index.knows(known).map_err(|e| e.to_string())?;
        for l in index.put(lines).map_err(|e| e.to_string())? {
            eprintln!(
                "daimon-entry: {FILE}: {} {} is not at {}: something else is there",
                l.source, l.key, l.seq
            );
        }
        self.index = Some(index);
        Ok(())
    }
}

/// The document that a row names.
fn sent_as(doc: Option<&str>) -> Option<String> {
    let doc: serde_json::Value = serde_json::from_str(doc?).ok()?;
    Some(doc["delivery"].as_str()?.to_owned())
}

/// A row of the table.
struct Held {
    seq: i64,
    kind: String,
    source: String,
    key: String,
    at: String,
    doc: Option<String>,
}

fn held(r: &Row<'_>) -> rusqlite::Result<Held> {
    Ok(Held {
        seq: r.get(0)?,
        kind: r.get(1)?,
        source: r.get(2)?,
        key: r.get(3)?,
        at: r.get(4)?,
        doc: r.get(5)?,
    })
}
