//! The numbers of the Topics of a being that has no Telegram, which gives none:
//! one counter per chat, for the Gateway (a Topic opened in the app) and every
//! entry (one that a conversation asked for).

use rusqlite::{OptionalExtension as _, params};

use crate::FlagError;
use crate::store::FlagStore;

impl FlagStore {
    /// The number of the Topic that `wanted` names (a creation, by its id), taken
    /// once: asked again, it is the same. Above every Topic of that chat this
    /// store knows, and above `highest`, the last one that who asks knows of.
    /// `None`: nobody ever said here which the last one is (the Gateway does, and
    /// its store has Topics that this one does not), so none is known to be free.
    pub fn local_topic(
        &mut self,
        chat: i64,
        wanted: &str,
        highest: Option<i64>,
    ) -> Result<Option<i64>, FlagError> {
        let tx = self.tx()?;
        let taken = format!("local_topic_of:{chat}:{wanted}");
        let last = format!("local_topic_last:{chat}");
        let number = |key: &str| {
            tx.query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key = ?1",
                [key],
                |r| r.get::<_, i64>(0),
            )
            .optional()
        };
        if let Some(topic) = number(&taken)? {
            return Ok(Some(topic));
        }
        let Some(known) = number(&last)?.max(highest) else {
            return Ok(None);
        };
        let here: i64 = tx.query_row(
            "SELECT COALESCE(MAX(CAST(substr(conversation, length(?1) + 1) AS INTEGER)), 0)
             FROM (SELECT conversation FROM owners UNION SELECT conversation FROM journal
                   UNION SELECT id FROM conversations)
             WHERE substr(conversation, 1, length(?1)) = ?1",
            [format!("{chat}:")],
            |r| r.get(0),
        )?;
        let topic = known.max(here).saturating_add(1);
        for key in [&taken, &last] {
            tx.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES(?1, ?2)",
                params![key, topic.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(Some(topic))
    }

    /// The last Topic of the chat that the Gateway knows of: none up to it is
    /// given.
    pub fn local_topics_until(&mut self, chat: i64, highest: i64) -> Result<(), FlagError> {
        let last = format!("local_topic_last:{chat}");
        // The Gateway says it each time it looks: read first, so that nothing is
        // written when nothing is new.
        let known: Option<i64> = self
            .conn
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key = ?1",
                [&last],
                |r| r.get(0),
            )
            .optional()?;
        if known.is_some_and(|known| known >= highest) {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value
             WHERE CAST(excluded.value AS INTEGER) > CAST(value AS INTEGER)",
            params![last, highest.to_string()],
        )?;
        Ok(())
    }
}
