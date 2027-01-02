//! Who serves the person reads the index here, and never writes it.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Row, params};

use crate::{Conversation, Error, Index, Line, Words};

const ROW: &str = "SELECT seq,kind,source,key,at,shown,core,doc,id,part,links FROM stream";

/// The index, open to read it.
#[derive(Debug)]
pub struct Reader {
    conn: Connection,
}

/// Some rows, the oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    /// Them.
    pub rows: Vec<Line>,
    /// Whether there are others with a greater number.
    pub more: bool,
    /// Whether there are others with a smaller one, in the same conversation if
    /// one was asked for. Known only of a page that was read backwards.
    pub earlier: bool,
}

impl Reader {
    /// Opens the one of `person`. One that is not there yet is not made.
    pub fn open(path: &Path, person: &str) -> Result<Self, Error> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        if Index::is_there(&conn, person)? {
            Ok(Self { conn })
        } else {
            Err(Error::Other)
        }
    }

    /// Which index it is: another one has other numbers.
    pub fn epoch(&self) -> Result<String, Error> {
        let sql = "SELECT epoch FROM being";
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }

    /// Holds what is read on one state of the index, until it is dropped. What
    /// reads within it takes its own hold for nothing.
    pub fn still(&self) -> Result<Option<rusqlite::Transaction<'_>>, Error> {
        if self.conn.is_autocommit() {
            return Ok(Some(self.conn.unchecked_transaction()?));
        }
        Ok(None)
    }

    /// Up to `limit` rows with a number greater than `seq`.
    pub fn after(&self, seq: i64, limit: usize) -> Result<Page, Error> {
        let sql = format!("{ROW} WHERE seq>?1 ORDER BY seq LIMIT ?2");
        let mut rows = self.rows(&sql, params![seq, past(limit)])?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        Ok(Page {
            rows,
            more,
            earlier: false,
        })
    }

    /// The last `limit` rows with a number smaller than `seq` (0: the last of
    /// all), of one conversation if `shown` says which.
    pub fn before(&self, seq: i64, shown: Option<&str>, limit: usize) -> Result<Page, Error> {
        // One state of the file for all that the page says.
        let _still = self.still()?;
        let top = if seq == 0 { i64::MAX } else { seq };
        let mut rows = if let Some(shown) = shown {
            let sql = format!("{ROW} WHERE shown=?1 AND seq<?2 ORDER BY seq DESC LIMIT ?3");
            self.rows(&sql, params![shown, top, past(limit)])?
        } else {
            let sql = format!("{ROW} WHERE seq<?1 ORDER BY seq DESC LIMIT ?2");
            self.rows(&sql, params![top, past(limit)])?
        };
        let earlier = rows.len() > limit;
        rows.truncate(limit);
        rows.reverse();
        let newest = rows.last().map_or((seq - 1).max(0), |r| r.seq);
        let more = (self.conn)
            .prepare_cached("SELECT 1 FROM stream WHERE seq>?1 LIMIT 1")?
            .exists([newest])?;
        Ok(Page {
            rows,
            more,
            earlier,
        })
    }

    /// The numbers that there are after one, the smallest first.
    pub fn numbers(&self, after: i64, limit: usize) -> Result<Vec<i64>, Error> {
        let sql = "SELECT seq FROM stream WHERE seq>?1 ORDER BY seq LIMIT ?2";
        let mut all = self.conn.prepare_cached(sql)?;
        let all = all.query_map(params![after, past(limit) - 1], |r| r.get(0))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// The row with a number.
    pub fn one(&self, seq: i64) -> Result<Option<Line>, Error> {
        let mut one = self.conn.prepare_cached(&format!("{ROW} WHERE seq=?1"))?;
        Ok(one.query_row([seq], line).optional()?)
    }

    /// When something was last said where it is seen: of its last messages, the
    /// latest by its own time, since what is settled late is written late. In
    /// seconds since 1970.
    pub fn last(&self, shown: &str) -> Result<Option<f64>, Error> {
        let sql = "SELECT unixepoch(MAX(at),'subsec') FROM (SELECT at FROM stream
              WHERE shown=?1 AND (doc IS NOT NULL OR json_array_length(links,'$.files')>0)
                AND CASE kind
                  WHEN 'original' THEN links->>'$.role' IN ('human','peer')
                  WHEN 'reply' THEN ifnull(links->>'$.internal',0)=0
                  ELSE source='topic_publications' AND links->>'$.kind' IN (
                    'handoff_acknowledgement','portable_handoff_input',
                    'portable_report_request','handoff_request') END
              ORDER BY seq DESC LIMIT 20)";
        let mut last = self.conn.prepare_cached(sql)?;
        Ok(last.query_row([shown], |r| r.get(0))?)
    }

    /// Whether the person said something where it is seen, or was told something
    /// there, after that moment (in milliseconds since 1970). What others asked
    /// the daimon there is not for them.
    pub fn news(&self, shown: &str, after: u64) -> Result<bool, Error> {
        let sql = "SELECT EXISTS(SELECT 1 FROM stream
              WHERE shown=?1 AND unixepoch(at,'subsec')*1000>?2
                AND (doc IS NOT NULL OR json_array_length(links,'$.files')>0)
                AND CASE kind
                  WHEN 'original' THEN links->>'$.role'='human'
                  WHEN 'reply' THEN ifnull(links->>'$.internal',0)=0
                  ELSE 0 END)";
        let after = i64::try_from(after).unwrap_or(i64::MAX);
        let mut news = self.conn.prepare_cached(sql)?;
        Ok(news.query_row(params![shown, after], |r| r.get(0))?)
    }

    /// The digests of the files that rows name.
    pub fn files(&self) -> Result<BTreeSet<String>, Error> {
        let sql = "SELECT DISTINCT f.value->>'$.sha256' FROM stream,json_each(links,'$.files') f
                   WHERE f.value->>'$.sha256' IS NOT NULL";
        let mut all = self.conn.prepare(sql)?;
        let all = all.query_map([], |r| r.get(0))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// What is known of each conversation. Empty where nobody said it yet.
    pub fn conversations(&self) -> Result<Vec<Conversation>, Error> {
        let sql = "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='conversations'";
        if !self.conn.prepare_cached(sql)?.exists([])? {
            return Ok(Vec::new());
        }
        let sql = "SELECT id,topic,session,store,name,status FROM conversations ORDER BY id";
        let mut all = self.conn.prepare_cached(sql)?;
        let all = all.query_map([], |r| {
            Ok(Conversation {
                id: r.get(0)?,
                topic: r.get(1)?,
                session: r.get(2)?,
                store: r.get::<_, String>(3)?.into(),
                name: r.get(4)?,
                status: r.get(5)?,
            })
        })?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    fn rows(&self, sql: &str, with: impl rusqlite::Params) -> Result<Vec<Line>, Error> {
        let mut all = self.conn.prepare_cached(sql)?;
        let all = all.query_map(with, line)?;
        Ok(all.collect::<Result<_, _>>()?)
    }
}

/// One more than a limit: whether there is more.
fn past(limit: usize) -> i64 {
    i64::try_from(limit).map_or(i64::MAX, |l| l.saturating_add(1))
}

fn line(r: &Row<'_>) -> rusqlite::Result<Line> {
    let doc: Option<String> = r.get(7)?;
    let doc = match doc.as_deref() {
        Some("original") => Some("original"),
        Some("delivery") => Some("delivery"),
        _ => None,
    };
    let words = match (r.get(6)?, doc, r.get(8)?) {
        (Some(core), Some(doc), Some(id)) => Some(Words {
            core,
            doc,
            id,
            part: r.get(9)?,
        }),
        _ => None,
    };
    Ok(Line {
        seq: r.get(0)?,
        kind: r.get(1)?,
        source: r.get(2)?,
        key: r.get(3)?,
        at: r.get(4)?,
        shown: r.get(5)?,
        words,
        links: r.get(10)?,
    })
}

#[cfg(test)]
#[path = "../tests/unit/read.rs"]
mod tests;
