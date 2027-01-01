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
//!   message of Matrix came. Who writes the row says it here. Only ids are
//!   kept, and no more than [`MOST`]: what does not fit comes with the next
//!   start, when the history tells it again.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use daimon_stream::{FILE, Index, Line, Words};
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Row, params};

/// How many rows are read and written at once.
const PAGE: u32 = 500;
/// How many messages of Matrix wait for the index, at most.
const MOST: usize = 4096;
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
        for (key, original) in batches {
            if news.batches.len() < MOST || news.batches.contains_key(&key) {
                news.batches.insert(key, original);
            }
        }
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
            let batches: Vec<_> = (news.batches.iter().take(PAGE as usize))
                .map(|(key, original)| (key.clone(), original.clone()))
                .collect();
            drop(news);
            let done = self.step(&batches);
            let mut news = shared.news();
            let failed = match done {
                Ok(more) => {
                    for (key, original) in &batches {
                        if news.batches.get(key) == Some(original) {
                            news.batches.remove(key);
                        }
                    }
                    if told.take().is_some() {
                        eprintln!("daimon-entry: {FILE}: it is written again");
                    }
                    later = Duration::from_secs(1);
                    if more || news.some || !news.batches.is_empty() {
                        continue;
                    }
                    None
                }
                Err(why) => {
                    (self.table, self.index) = (None, None);
                    if told.as_ref() != Some(&why) {
                        eprintln!("daimon-entry: {FILE}: {why}; it is tried again later");
                    }
                    told = Some(why);
                    let wait = later;
                    later = (later * 2).min(LATEST);
                    Some(wait)
                }
            };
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
        if !lines.is_empty() {
            self.give(&lines)?;
        }
        self.read = Some(read);
        Ok(more)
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
            // What the being sent over Matrix has no document in the core yet.
            ("reply", None) => Some(("delivery", id.to_owned(), None)),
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
            shown: self.place.home.clone(),
            words,
            links: row.doc?,
            key: row.key,
        })
    }

    fn give(&mut self, lines: &[Line]) -> Result<(), String> {
        let mut index = if let Some(index) = self.index.take() {
            index
        } else {
            let path = self.place.store.with_file_name(FILE);
            Index::open(&path, &self.place.human).map_err(|e| e.to_string())?
        };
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
