//! Stage two of the visible Telegram receipt: the selected harness natively
//! accepted a human's Telegram original (the model has it and is preparing
//! its reply). Stage one, the Gateway receipt, is set at ingress. The later
//! stages (held, failed, done) are recorded in the reaction lifecycle below.
//!
//! SQLite triggers on the existing acceptance receipts are the only writer,
//! so every harness path records the acceptance in the same transaction as
//! its receipt: Codex native input receipts, and the native acceptance of a
//! direct original routed to Claude (SDK or console), Codex, Antigravity,
//! Muse or another ACP worker, and the native acceptance (or accepted steer)
//! of a Telegram original of a Claude-served general. Each message is
//! reacted to at most once.
use super::unsent_messages::DEBT;
use super::*;

/// Stages older than this are not shown: a late reaction would misreport
/// the stage.
const FRESH_MINUTES: i64 = 10;

impl Store {
    pub(super) fn init_acceptance_reactions(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ACCEPTANCE_REACTIONS_SCHEMA)?;
        migrate_lifecycle(&conn)?;
        conn.execute_batch(&lifecycle_schema())?;
        Ok(())
    }

    /// Claim each fresh, unsent stage of a human original once: its chat,
    /// message and newest stage (`accepted`, `held`, `failed` or `done`).
    /// A stage recorded before the previous one was claimed replaces it, so
    /// only the newest is sent. Older rows are pruned.
    pub(crate) fn claim_reaction_lifecycle(&self) -> Result<Vec<(i64, i64, String)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let now = chrono::Utc::now();
        let fresh = (now - chrono::Duration::minutes(FRESH_MINUTES))
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string();
        let stale = (now - chrono::Duration::days(2))
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string();
        conn.execute(
            "DELETE FROM telegram_acceptance_reactions WHERE observed_at<?1",
            [&stale],
        )?;
        conn.execute(
            &format!(
                "DELETE FROM general_telegram_originals AS o
                 WHERE o.created_at<?1 AND NOT EXISTS(
                   SELECT 1 FROM conversation_inputs c WHERE c.id=o.input_id AND {DEBT})"
            ),
            [&stale],
        )?;
        // Done is final: its row outlives the pruning, so a settlement after
        // it can never downgrade the finished answer.
        conn.execute(
            "DELETE FROM telegram_reaction_lifecycle WHERE observed_at<?1 AND state<>'done'",
            [&stale],
        )?;
        conn.execute(
            "DELETE FROM telegram_reaction_settlements WHERE observed_at<?1",
            [&stale],
        )?;
        conn.execute(
            "DELETE FROM telegram_turn_answers WHERE observed_at<?1",
            [&stale],
        )?;
        let mut claim = conn.prepare_cached(
            "UPDATE telegram_reaction_lifecycle SET claimed_at=?1
             WHERE claimed_at IS NULL AND observed_at>=?2
             RETURNING chat_id,message_id,state",
        )?;
        let mut rows = claim
            .query_map(
                params![now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(), fresh],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            .collect::<rusqlite::Result<Vec<(i64, i64, String)>>>()?;
        rows.sort();
        Ok(rows)
    }

    /// Telegram accepted the answer of the Codex turn `local`: its completed
    /// originals may now show done.
    pub(crate) fn record_turn_answer_sent(&self, local: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO telegram_turn_answers(local_turn,observed_at)
             VALUES(?1,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
            [local],
        )?;
        Ok(())
    }

    /// Remember the Telegram update of a Claude-served general's original,
    /// before it is captured, so its native acceptance can react to it.
    pub(crate) fn general_telegram_origin(&self, input: &str, update: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO general_telegram_originals(input_id,update_id,created_at)
             VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
            params![input, update],
        )?;
        Ok(())
    }
}

const ACCEPTANCE_REACTIONS_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS telegram_acceptance_reactions(
    chat_id INTEGER NOT NULL,
    message_id INTEGER NOT NULL,
    observed_at TEXT NOT NULL,
    claimed_at TEXT,
    PRIMARY KEY(chat_id,message_id));
CREATE TRIGGER IF NOT EXISTS acceptance_reaction_native_input_receipts
AFTER INSERT ON native_input_receipts BEGIN
    INSERT OR IGNORE INTO telegram_acceptance_reactions(chat_id,message_id,observed_at)
    SELECT json_extract(i.payload_json,'$.message.chat.id'),json_extract(i.payload_json,'$.message.message_id'),
           strftime('%Y-%m-%dT%H:%M:%fZ','now')
    FROM incoming_updates i
    WHERE i.update_id=NEW.update_id AND json_valid(i.payload_json)
      AND json_extract(i.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(i.payload_json,'$.message.message_id') IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS acceptance_reaction_interaction_instructions
AFTER UPDATE OF phase,doc ON interaction_instructions
WHEN json_valid(NEW.doc) AND (
    (json_extract(NEW.doc,'$.native_input_accepted')=1
     AND coalesce(json_extract(CASE WHEN json_valid(OLD.doc) THEN OLD.doc END,'$.native_input_accepted'),0)=0)
    OR (NEW.phase='accepted' AND OLD.phase IS NOT 'accepted'))
BEGIN
    INSERT OR IGNORE INTO telegram_acceptance_reactions(chat_id,message_id,observed_at)
    SELECT json_extract(NEW.doc,'$.origin.chat_id'),json_extract(NEW.doc,'$.origin.message_id'),
           strftime('%Y-%m-%dT%H:%M:%fZ','now')
    WHERE json_extract(NEW.doc,'$.origin.message_id') IS NOT NULL
      AND json_extract(NEW.doc,'$.origin.chat_id')=json_extract(NEW.doc,'$.target.chat_id')
      AND json_extract(NEW.doc,'$.origin.thread_id')=json_extract(NEW.doc,'$.target.thread_id');
END;
CREATE TABLE IF NOT EXISTS general_telegram_originals(
    input_id TEXT PRIMARY KEY,
    update_id INTEGER NOT NULL,
    created_at TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS acceptance_reaction_general_telegram_originals
AFTER UPDATE OF phase,doc ON conversation_inputs
WHEN json_valid(NEW.doc) AND (
    (json_extract(NEW.doc,'$.native_input_accepted')=1
     AND coalesce(json_extract(CASE WHEN json_valid(OLD.doc) THEN OLD.doc END,'$.native_input_accepted'),0)=0)
    OR (NEW.phase='accepted' AND OLD.phase IS NOT 'accepted'))
BEGIN
    INSERT OR IGNORE INTO telegram_acceptance_reactions(chat_id,message_id,observed_at)
    SELECT json_extract(i.payload_json,'$.message.chat.id'),json_extract(i.payload_json,'$.message.message_id'),
           strftime('%Y-%m-%dT%H:%M:%fZ','now')
    FROM general_telegram_originals o JOIN incoming_updates i ON i.update_id=o.update_id
    WHERE o.input_id=NEW.id AND json_valid(i.payload_json)
      AND json_extract(i.payload_json,'$.message.from.id')=NEW.human_id
      AND json_extract(i.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(i.payload_json,'$.message.message_id') IS NOT NULL;
END;
";

/// The reaction lifecycle of a human's Telegram original after the Gateway
/// receipt: `accepted` (the harness natively accepted it), `held` (retained
/// unsent for capacity or a usage limit), `failed` (its turn failed without
/// an answer), `cleared` (its turn was interrupted or cancelled, as by a
/// Stop: the working reaction is removed and nothing replaces it) and `done`
/// (its turn completed and the turn's answer was observed sent to Telegram).
/// One row per message holds the newest stage; `claimed_at` is reset when it
/// changes, so each stage is sent at most once. `done` is final: nothing
/// replaces it, and done rows outlive the pruning of the other stages, so a
/// late settlement never downgrades a finished answer. `failed`, `cleared`
/// and `held` replace each other (a refused turn may be retained after it
/// failed), and an acceptance replaces only `held` (the retained original
/// was taken up again).
///
/// SQLite triggers on the existing settle points are the only writers, in
/// the same transaction as the settlement, for every harness. A local turn
/// that settles records a settlement for the Telegram originals of that turn
/// (Codex updates the turn queued, started or settled, or that have a native
/// input receipt, steers included, and any update the journal marks
/// `settled`, such as a steer acknowledged after its turn completed; a direct
/// original routed to Claude, Codex, Antigravity, Muse or another portable
/// worker; the originals of a Claude-served general, steers included; the
/// acknowledged originals a Codex general's quota continuation carries). A
/// failed turn is `failed`, an interrupted or cancelled one `cleared`. A
/// completed turn is `done` only once one of its answer's sends is observed:
/// the Codex turn message Telegram accepted, a delivered routed result with a
/// Telegram message receipt, or a sent part of a projected final answer or
/// a portable exchange publication (the reply of a Claude-served general). Whichever of the
/// settlement and the observed send comes last records `done`; a completed
/// turn whose answer was never observed sent shows no done. An original
/// routed elsewhere by the general settles with the general's own turn: the
/// routed worker's result is not awaited. Held is recorded when a direct
/// routed original is retained unsent, when a Claude-served general's
/// original is refused for a usage window, and when a Codex general's
/// usage-limit refusal is retained for an acknowledged original.
/// Replace the lifecycle triggers of an earlier revision, and widen a
/// lifecycle table created before the `cleared` stage, keeping its rows.
fn migrate_lifecycle(conn: &Connection) -> Result<()> {
    for trigger in LIFECYCLE_TRIGGERS {
        conn.execute_batch(&format!("DROP TRIGGER IF EXISTS {trigger};"))?;
    }
    let sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='telegram_reaction_lifecycle'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if sql.is_some_and(|sql| !sql.contains("'cleared'")) {
        conn.execute_batch(
            "ALTER TABLE telegram_reaction_lifecycle RENAME TO telegram_reaction_lifecycle_v1;
             CREATE TABLE telegram_reaction_lifecycle(
                 chat_id INTEGER NOT NULL,
                 message_id INTEGER NOT NULL,
                 state TEXT NOT NULL CHECK(state IN ('accepted','held','failed','cleared','done')),
                 observed_at TEXT NOT NULL,
                 claimed_at TEXT,
                 PRIMARY KEY(chat_id,message_id));
             INSERT INTO telegram_reaction_lifecycle SELECT * FROM telegram_reaction_lifecycle_v1;
             DROP TABLE telegram_reaction_lifecycle_v1;",
        )?;
    }
    Ok(())
}

fn lifecycle_schema() -> String {
    LIFECYCLE_SCHEMA
        .replace("{UPSERT}", LIFECYCLE_UPSERT)
        .replace("{ACKNOWLEDGED}", ACKNOWLEDGED_UPDATE)
        .replace("{SETTLED_AS}", SETTLED_AS)
        .replace("{NOW}", NOW)
}

const LIFECYCLE_UPSERT: &str = "ON CONFLICT(chat_id,message_id) DO UPDATE SET
    state=excluded.state,observed_at=excluded.observed_at,claimed_at=NULL
    WHERE (excluded.state='done' AND telegram_reaction_lifecycle.state<>'done')
       OR (excluded.state IN ('failed','held','cleared')
           AND telegram_reaction_lifecycle.state NOT IN ('done',excluded.state))
       OR (excluded.state='accepted' AND telegram_reaction_lifecycle.state='held')";

/// A Codex Telegram update `u` that its turn took: queued, started or
/// settled by the journal, or natively received. An unacknowledged or
/// undetermined steer attempt is not.
const ACKNOWLEDGED_UPDATE: &str = "(u.status IN ('queued','started','settled')
           OR EXISTS(SELECT 1 FROM native_input_receipts n WHERE n.update_id=u.update_id))";

/// The settlement outcome of the turn `NEW`.
const SETTLED_AS: &str = "CASE NEW.status WHEN 'completed' THEN 'done'
           WHEN 'failed' THEN 'failed' ELSE 'cleared' END";

const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

/// Lifecycle triggers of earlier schema revisions, replaced at startup.
const LIFECYCLE_TRIGGERS: [&str; 10] = [
    "reaction_lifecycle_accepted",
    "reaction_lifecycle_turn_settled",
    "reaction_lifecycle_update_settled",
    "reaction_lifecycle_routed_held",
    "reaction_lifecycle_general_held",
    "reaction_lifecycle_codex_general_held",
    "reaction_lifecycle_settlement",
    "reaction_lifecycle_answer_observed",
    "reaction_answer_topic_publication",
    "reaction_answer_interaction_delivery",
];

const LIFECYCLE_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS telegram_reaction_lifecycle(
    chat_id INTEGER NOT NULL,
    message_id INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('accepted','held','failed','cleared','done')),
    observed_at TEXT NOT NULL,
    claimed_at TEXT,
    PRIMARY KEY(chat_id,message_id));
CREATE TABLE IF NOT EXISTS telegram_reaction_settlements(
    local_turn INTEGER NOT NULL,
    chat_id INTEGER NOT NULL,
    message_id INTEGER NOT NULL,
    outcome TEXT NOT NULL CHECK(outcome IN ('done','failed','cleared')),
    observed_at TEXT NOT NULL,
    PRIMARY KEY(local_turn,chat_id,message_id,outcome));
CREATE TABLE IF NOT EXISTS telegram_turn_answers(
    local_turn INTEGER PRIMARY KEY,
    observed_at TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS reaction_lifecycle_accepted
AFTER INSERT ON telegram_acceptance_reactions BEGIN
    INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at)
    SELECT NEW.chat_id,NEW.message_id,'accepted',NEW.observed_at WHERE true
    {UPSERT};
END;
CREATE TRIGGER IF NOT EXISTS reaction_lifecycle_settlement
AFTER INSERT ON telegram_reaction_settlements
WHEN NEW.outcome<>'done'
  OR EXISTS(SELECT 1 FROM telegram_turn_answers a WHERE a.local_turn=NEW.local_turn)
BEGIN
    INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at)
    SELECT NEW.chat_id,NEW.message_id,NEW.outcome,NEW.observed_at WHERE true
    {UPSERT};
END;
CREATE TRIGGER IF NOT EXISTS reaction_lifecycle_answer_observed
AFTER INSERT ON telegram_turn_answers BEGIN
    INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at)
    SELECT s.chat_id,s.message_id,'done',NEW.observed_at
    FROM telegram_reaction_settlements s
    WHERE s.local_turn=NEW.local_turn AND s.outcome='done'
    {UPSERT};
END;
CREATE TRIGGER IF NOT EXISTS reaction_answer_topic_publication
AFTER UPDATE OF phase ON topic_publication_parts
WHEN NEW.phase='sent' AND NEW.message_id IS NOT NULL AND OLD.phase IS NOT 'sent'
BEGIN
    INSERT OR IGNORE INTO telegram_turn_answers(local_turn,observed_at)
    SELECT p.local_turn,{NOW} FROM topic_publications p
    WHERE p.id=NEW.publication
      AND (p.kind IN ('portable_general_exchange','portable_topic_exchange','portable_entry_exchange')
        OR (p.kind='native' AND json_valid(p.source) AND EXISTS(SELECT 1 FROM interaction_native_messages m
              WHERE m.native_thread=json_extract(p.source,'$[0]') AND m.native_turn=json_extract(p.source,'$[1]')
                AND m.item_id=json_extract(p.source,'$[2]')
                AND COALESCE(m.phase,'final_answer')='final_answer')));
END;
CREATE TRIGGER IF NOT EXISTS reaction_answer_interaction_delivery
AFTER UPDATE OF phase ON interaction_deliveries
WHEN NEW.phase='delivered' AND NEW.message_id IS NOT NULL AND OLD.phase IS NOT 'delivered'
BEGIN
    INSERT OR IGNORE INTO telegram_turn_answers(local_turn,observed_at)
    SELECT r.local_turn,{NOW} FROM interaction_results r WHERE r.id=NEW.result_id;
END;
CREATE TRIGGER IF NOT EXISTS reaction_lifecycle_turn_settled
AFTER UPDATE OF status ON turns
WHEN NEW.status IS NOT OLD.status
  AND NEW.status IN ('completed','failed','interrupted','cancelled')
BEGIN
    INSERT OR IGNORE INTO telegram_reaction_settlements(local_turn,chat_id,message_id,outcome,observed_at)
    SELECT NEW.id,json_extract(u.payload_json,'$.message.chat.id'),json_extract(u.payload_json,'$.message.message_id'),
           {SETTLED_AS},{NOW}
    FROM incoming_updates u
    WHERE u.turn_id=NEW.id AND json_valid(u.payload_json)
      AND {ACKNOWLEDGED}
      AND json_extract(u.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(u.payload_json,'$.message.message_id') IS NOT NULL;
    INSERT OR IGNORE INTO telegram_reaction_settlements(local_turn,chat_id,message_id,outcome,observed_at)
    SELECT NEW.id,json_extract(u.payload_json,'$.message.chat.id'),json_extract(u.payload_json,'$.message.message_id'),
           {SETTLED_AS},{NOW}
    FROM general_deliveries d JOIN incoming_updates u ON u.turn_id=CAST(d.source AS INTEGER)
    WHERE d.local_turn=NEW.id AND d.kind='quota_continuation' AND json_valid(u.payload_json)
      AND {ACKNOWLEDGED}
      AND json_extract(u.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(u.payload_json,'$.message.message_id') IS NOT NULL;
    INSERT OR IGNORE INTO telegram_reaction_settlements(local_turn,chat_id,message_id,outcome,observed_at)
    SELECT NEW.id,json_extract(i.doc,'$.origin.chat_id'),json_extract(i.doc,'$.origin.message_id'),
           {SETTLED_AS},{NOW}
    FROM interaction_instructions i
    WHERE i.session_id=NEW.session_id AND i.phase IN ('submitting','accepted')
      AND json_valid(i.doc) AND json_extract(i.doc,'$.local_turn')=NEW.id
      AND json_extract(i.doc,'$.origin.message_id') IS NOT NULL
      AND json_extract(i.doc,'$.origin.chat_id')=json_extract(i.doc,'$.target.chat_id')
      AND json_extract(i.doc,'$.origin.thread_id')=json_extract(i.doc,'$.target.thread_id');
    INSERT OR IGNORE INTO telegram_reaction_settlements(local_turn,chat_id,message_id,outcome,observed_at)
    SELECT NEW.id,json_extract(u.payload_json,'$.message.chat.id'),json_extract(u.payload_json,'$.message.message_id'),
           {SETTLED_AS},{NOW}
    FROM conversation_inputs c JOIN general_telegram_originals o ON o.input_id=c.id
    JOIN incoming_updates u ON u.update_id=o.update_id
    WHERE c.local_turn=NEW.id AND c.phase IN ('queued','sending','accepted') AND json_valid(u.payload_json)
      AND json_extract(u.payload_json,'$.message.from.id')=c.human_id
      AND json_extract(u.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(u.payload_json,'$.message.message_id') IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS reaction_lifecycle_update_settled
AFTER UPDATE OF status ON incoming_updates
WHEN NEW.status='settled' AND OLD.status IS NOT 'settled' AND NEW.turn_id IS NOT NULL
  AND json_valid(NEW.payload_json)
BEGIN
    INSERT OR IGNORE INTO telegram_reaction_settlements(local_turn,chat_id,message_id,outcome,observed_at)
    SELECT NEW.turn_id,json_extract(NEW.payload_json,'$.message.chat.id'),
           json_extract(NEW.payload_json,'$.message.message_id'),'done',{NOW}
    WHERE json_extract(NEW.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(NEW.payload_json,'$.message.message_id') IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS reaction_lifecycle_routed_held
AFTER UPDATE OF phase ON interaction_instructions
WHEN NEW.phase='retained_unsent' AND OLD.phase IS NOT 'retained_unsent' AND json_valid(NEW.doc)
BEGIN
    INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at)
    SELECT json_extract(NEW.doc,'$.origin.chat_id'),json_extract(NEW.doc,'$.origin.message_id'),'held',{NOW}
    WHERE json_extract(NEW.doc,'$.origin.message_id') IS NOT NULL
      AND json_extract(NEW.doc,'$.origin.chat_id')=json_extract(NEW.doc,'$.target.chat_id')
      AND json_extract(NEW.doc,'$.origin.thread_id')=json_extract(NEW.doc,'$.target.thread_id')
    {UPSERT};
END;
CREATE TRIGGER IF NOT EXISTS reaction_lifecycle_general_held
AFTER UPDATE OF phase,doc ON conversation_inputs
WHEN NEW.phase='claude_rejected' AND json_valid(NEW.doc)
  AND json_type(NEW.doc,'$.subscription_limit')='object'
  AND NOT (OLD.phase='claude_rejected' AND json_valid(OLD.doc)
           AND json_type(OLD.doc,'$.subscription_limit') IS 'object')
BEGIN
    INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at)
    SELECT json_extract(u.payload_json,'$.message.chat.id'),json_extract(u.payload_json,'$.message.message_id'),'held',{NOW}
    FROM general_telegram_originals o JOIN incoming_updates u ON u.update_id=o.update_id
    WHERE o.input_id=NEW.id AND json_valid(u.payload_json)
      AND json_extract(u.payload_json,'$.message.from.id')=NEW.human_id
      AND json_extract(u.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(u.payload_json,'$.message.message_id') IS NOT NULL
    {UPSERT};
END;
CREATE TRIGGER IF NOT EXISTS reaction_lifecycle_codex_general_held
AFTER INSERT ON general_quota_refusals BEGIN
    INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at)
    SELECT json_extract(u.payload_json,'$.message.chat.id'),json_extract(u.payload_json,'$.message.message_id'),'held',{NOW}
    FROM incoming_updates u
    WHERE u.turn_id=NEW.local_turn AND json_valid(u.payload_json)
      AND {ACKNOWLEDGED}
      AND json_extract(u.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(u.payload_json,'$.message.message_id') IS NOT NULL
    {UPSERT};
END;
";

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, params};

    fn fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,payload_json TEXT NOT NULL);
             CREATE TABLE native_input_receipts(update_id INTEGER PRIMARY KEY,native_thread TEXT NOT NULL,native_turn TEXT NOT NULL,observed_at TEXT NOT NULL);
             CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,phase TEXT NOT NULL,doc TEXT NOT NULL);
             CREATE TABLE conversation_inputs(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,phase TEXT NOT NULL,doc TEXT NOT NULL,local_turn INTEGER);
             ALTER TABLE incoming_updates ADD COLUMN status TEXT NOT NULL DEFAULT 'handled';
             ALTER TABLE incoming_updates ADD COLUMN turn_id INTEGER;
             ALTER TABLE interaction_instructions ADD COLUMN session_id INTEGER NOT NULL DEFAULT 1;
             CREATE TABLE turns(id INTEGER PRIMARY KEY,session_id INTEGER NOT NULL,status TEXT NOT NULL);
             CREATE TABLE general_deliveries(id TEXT PRIMARY KEY,kind TEXT NOT NULL,source TEXT NOT NULL,local_turn INTEGER);
             CREATE TABLE general_quota_refusals(local_turn INTEGER PRIMARY KEY);
             CREATE TABLE topic_publications(id INTEGER PRIMARY KEY,local_turn INTEGER NOT NULL,kind TEXT NOT NULL,source TEXT NOT NULL);
             CREATE TABLE topic_publication_parts(publication INTEGER NOT NULL,part INTEGER NOT NULL,phase TEXT NOT NULL,message_id INTEGER);
             CREATE TABLE interaction_native_messages(native_thread TEXT,native_turn TEXT,item_id TEXT,phase TEXT);
             CREATE TABLE interaction_results(id TEXT PRIMARY KEY,local_turn INTEGER NOT NULL);
             CREATE TABLE interaction_deliveries(id TEXT PRIMARY KEY,result_id TEXT NOT NULL,phase TEXT NOT NULL,message_id INTEGER);",
        )
        .unwrap();
        conn.execute_batch(super::ACCEPTANCE_REACTIONS_SCHEMA)
            .unwrap();
        conn.execute_batch(&super::lifecycle_schema()).unwrap();
        conn
    }

    fn stages(conn: &Connection) -> Vec<(i64, String, bool)> {
        let mut rows = conn
            .prepare(
                "SELECT message_id,state,claimed_at IS NULL FROM telegram_reaction_lifecycle ORDER BY message_id",
            )
            .unwrap();
        rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn stage(conn: &Connection, message: i64) -> Option<String> {
        stages(conn)
            .into_iter()
            .find(|(id, _, _)| *id == message)
            .map(|(_, state, _)| state)
    }

    /// Mark every stage sent, as a claim does.
    fn claim(conn: &Connection) {
        conn.execute(
            "UPDATE telegram_reaction_lifecycle SET claimed_at='claimed'",
            [],
        )
        .unwrap();
    }

    fn settle(conn: &Connection, turn: i64, status: &str) {
        conn.execute(
            "UPDATE turns SET status=?2 WHERE id=?1",
            params![turn, status],
        )
        .unwrap();
    }

    /// Telegram accepted the answer of the Codex turn `turn`.
    fn answer(conn: &Connection, turn: i64) {
        conn.execute(
            "INSERT OR IGNORE INTO telegram_turn_answers VALUES(?1,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
            [turn],
        )
        .unwrap();
    }

    fn reactions(conn: &Connection) -> Vec<(i64, i64)> {
        let mut rows = conn
            .prepare(
                "SELECT chat_id,message_id FROM telegram_acceptance_reactions ORDER BY message_id",
            )
            .unwrap();
        rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn codex_native_input_receipt_records_one_acceptance() {
        let conn = fixture();
        conn.execute(
            "INSERT INTO incoming_updates(update_id,payload_json) VALUES(7,?1)",
            [r#"{"message":{"chat":{"id":100},"message_id":55,"message_thread_id":3}}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO native_input_receipts VALUES(7,'thread','turn','now')",
            [],
        )
        .unwrap();
        assert_eq!(reactions(&conn), vec![(100, 55)]);
    }

    #[test]
    fn general_telegram_original_acceptance_and_accepted_steer_record_once() {
        let conn = fixture();
        conn.execute_batch(
            r#"INSERT INTO incoming_updates(update_id,payload_json) VALUES
                 (8,'{"message":{"chat":{"id":100},"message_id":70,"from":{"id":100}}}'),
                 (9,'{"message":{"chat":{"id":100},"message_id":71,"from":{"id":100}}}'),
                 (10,'{"message":{"chat":{"id":100},"message_id":72,"from":{"id":999}}}');
               INSERT INTO general_telegram_originals VALUES('t1',8,'now'),('t2',9,'now'),('t3',10,'now');
               INSERT INTO conversation_inputs(id,human_id,phase,doc) VALUES
                 ('t1',100,'sending','{}'),('t2',100,'steering','{}'),('t3',100,'sending','{}'),
                 ('app',100,'sending','{}');"#,
        )
        .unwrap();
        // Dispatch alone is not native acceptance.
        conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.local_turn',1)",
            [],
        )
        .unwrap();
        assert!(reactions(&conn).is_empty());
        conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.native_input_accepted',json('true'))
             WHERE id IN ('t1','t3','app')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE conversation_inputs SET phase='accepted' WHERE id='t2'",
            [],
        )
        .unwrap();
        // Repeated receipts and later phases add nothing; another sender's
        // update and an app original are never reacted to.
        conn.execute(
            "UPDATE conversation_inputs SET phase='claude_replied',
               doc=json_set(doc,'$.native_input_accepted',json('true'))",
            [],
        )
        .unwrap();
        assert_eq!(reactions(&conn), vec![(100, 70), (100, 71)]);
    }

    #[test]
    fn portable_direct_acceptance_records_once_and_relays_do_not() {
        let conn = fixture();
        let direct = r#"{"origin":{"chat_id":100,"thread_id":3,"message_id":60},"target":{"chat_id":100,"thread_id":3}}"#;
        let relayed = r#"{"origin":{"chat_id":100,"thread_id":1,"message_id":61},"target":{"chat_id":100,"thread_id":3}}"#;
        conn.execute(
            "INSERT INTO interaction_instructions(id,phase,doc) VALUES('a','submitting',?1)",
            [direct],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO interaction_instructions(id,phase,doc) VALUES('b','submitting',?1)",
            [relayed],
        )
        .unwrap();
        // Preparation alone is not native acceptance.
        conn.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_thread','n')",
            [],
        )
        .unwrap();
        assert!(reactions(&conn).is_empty());
        conn.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true'))",
            [],
        )
        .unwrap();
        conn.execute("UPDATE interaction_instructions SET phase='accepted'", [])
            .unwrap();
        assert_eq!(reactions(&conn), vec![(100, 60)]);
    }

    #[test]
    fn claim_returns_each_fresh_acceptance_once() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            crate::store::Store::open(file.path(), &[100], &super::super::tests::defaults())
                .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO telegram_acceptance_reactions(chat_id,message_id,observed_at) VALUES(100,1,strftime('%Y-%m-%dT%H:%M:%fZ','now')),(100,2,'2000-01-01T00:00:00.000Z')",
                params![],
            )
            .unwrap();
        assert_eq!(
            store.claim_reaction_lifecycle().unwrap(),
            vec![(100, 1, "accepted".to_owned())]
        );
        assert!(store.claim_reaction_lifecycle().unwrap().is_empty());
        // A later stage is claimed once more; a repeated settlement is not.
        let done = "INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at)
             SELECT 100,1,'done',strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE true";
        let upsert = format!("{done} {}", super::LIFECYCLE_UPSERT);
        let conn = store.conn.lock().unwrap();
        conn.execute(&upsert, []).unwrap();
        drop(conn);
        assert_eq!(
            store.claim_reaction_lifecycle().unwrap(),
            vec![(100, 1, "done".to_owned())]
        );
        store.conn.lock().unwrap().execute(&upsert, []).unwrap();
        assert!(store.claim_reaction_lifecycle().unwrap().is_empty());
    }

    /// A lifecycle table created before the cleared stage is widened at
    /// startup with its rows kept, and its triggers are replaced.
    #[test]
    fn an_earlier_lifecycle_table_is_widened_with_its_rows() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            crate::store::Store::open(file.path(), &[100], &super::super::tests::defaults())
                .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "DROP TRIGGER reaction_lifecycle_settlement;
                 DROP TRIGGER reaction_lifecycle_answer_observed;
                 DROP TRIGGER reaction_lifecycle_accepted;
                 DROP TRIGGER reaction_lifecycle_routed_held;
                 DROP TRIGGER reaction_lifecycle_general_held;
                 DROP TRIGGER reaction_lifecycle_codex_general_held;
                 DROP TABLE telegram_reaction_lifecycle;
                 CREATE TABLE telegram_reaction_lifecycle(
                     chat_id INTEGER NOT NULL,
                     message_id INTEGER NOT NULL,
                     state TEXT NOT NULL CHECK(state IN ('accepted','held','failed','done')),
                     observed_at TEXT NOT NULL,
                     claimed_at TEXT,
                     PRIMARY KEY(chat_id,message_id));
                 INSERT INTO telegram_reaction_lifecycle VALUES(100,1,'done','2000-01-01T00:00:00.000Z','sent');",
            )
            .unwrap();
        store.init_acceptance_reactions().unwrap();
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO telegram_reaction_lifecycle VALUES(100,2,'cleared','2000-01-01T00:00:00.000Z',NULL)",
            [],
        )
        .unwrap();
        let rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM telegram_reaction_lifecycle WHERE (message_id=1 AND state='done') OR message_id=2",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 2);
        let triggers: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'reaction_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(triggers, super::LIFECYCLE_TRIGGERS.len() as i64);
    }

    /// Done outlives the pruning of old stages: a settlement days later
    /// still finds the finished answer and never downgrades it.
    #[test]
    fn done_survives_pruning_and_is_never_downgraded() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            crate::store::Store::open(file.path(), &[100], &super::super::tests::defaults())
                .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at,claimed_at) VALUES
                   (100,1,'done','2000-01-01T00:00:00.000Z','sent'),
                   (100,2,'accepted','2000-01-01T00:00:00.000Z','sent');",
            )
            .unwrap();
        assert!(store.claim_reaction_lifecycle().unwrap().is_empty());
        let failed = format!(
            "INSERT INTO telegram_reaction_lifecycle(chat_id,message_id,state,observed_at)
             SELECT 100,message,'failed',strftime('%Y-%m-%dT%H:%M:%fZ','now')
             FROM (SELECT 1 AS message UNION ALL SELECT 2) WHERE true {}",
            super::LIFECYCLE_UPSERT
        );
        store.conn.lock().unwrap().execute(&failed, []).unwrap();
        // The pruned accepted row takes the new stage; done stays done.
        assert_eq!(
            store.claim_reaction_lifecycle().unwrap(),
            vec![(100, 2, "failed".to_owned())]
        );
        let state: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT state FROM telegram_reaction_lifecycle WHERE message_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "done");
    }

    #[test]
    fn codex_turn_settles_its_originals_and_steers_and_never_downgrades() {
        let conn = fixture();
        conn.execute_batch(
            r#"INSERT INTO turns VALUES(1,1,'running'),(2,1,'running');
               INSERT INTO incoming_updates(update_id,payload_json,status,turn_id) VALUES
                 (7,'{"message":{"chat":{"id":100},"message_id":55}}','started',1),
                 (8,'{"message":{"chat":{"id":100},"message_id":56}}','started',1),
                 (9,'{"message":{"chat":{"id":100},"message_id":57}}','steering',1),
                 (10,'{"message":{"chat":{"id":100},"message_id":58}}','started',2);
               INSERT INTO native_input_receipts VALUES(7,'thread','turn','now');"#,
        )
        .unwrap();
        assert_eq!(stages(&conn), vec![(55, "accepted".into(), true)]);
        claim(&conn);
        settle(&conn, 1, "completed");
        // A completed turn whose answer was not observed sent is not done.
        assert_eq!(stages(&conn), vec![(55, "accepted".into(), false)]);
        answer(&conn, 1);
        // The original and the acknowledged steer are done once; an
        // unacknowledged steer attempt is not settled by the turn.
        assert_eq!(
            stages(&conn),
            vec![(55, "done".into(), true), (56, "done".into(), true)]
        );
        claim(&conn);
        // A late receipt or a repeated settlement never replaces done.
        conn.execute(
            "INSERT INTO native_input_receipts VALUES(8,'thread','turn','now')",
            [],
        )
        .unwrap();
        settle(&conn, 1, "failed");
        assert_eq!(
            stages(&conn),
            vec![(55, "done".into(), false), (56, "done".into(), false)]
        );
        settle(&conn, 2, "failed");
        assert_eq!(stage(&conn, 58).as_deref(), Some("failed"));
    }

    /// A turn the human stopped (interrupted or cancelled) only removes the
    /// working reaction: it is cleared, never failed, and a later answer of
    /// another turn still finishes the message.
    #[test]
    fn a_stopped_turn_clears_the_reaction_instead_of_failing() {
        let conn = fixture();
        conn.execute_batch(
            r#"INSERT INTO turns VALUES(1,1,'running'),(2,1,'running');
               INSERT INTO incoming_updates(update_id,payload_json,status,turn_id) VALUES
                 (7,'{"message":{"chat":{"id":100},"message_id":55}}','started',1),
                 (8,'{"message":{"chat":{"id":100},"message_id":56}}','started',2);
               INSERT INTO native_input_receipts VALUES(7,'thread','turn','now');"#,
        )
        .unwrap();
        settle(&conn, 1, "interrupted");
        settle(&conn, 2, "cancelled");
        assert_eq!(
            stages(&conn),
            vec![(55, "cleared".into(), true), (56, "cleared".into(), true)]
        );
    }

    /// Done needs an observed send of the turn's answer, whichever comes
    /// last: a sent part of the projected final answer counts, commentary
    /// does not, and neither does an exchange part that was never sent.
    #[test]
    fn done_waits_for_an_observed_send_of_the_answer() {
        let conn = fixture();
        conn.execute_batch(
            r#"INSERT INTO turns VALUES(1,1,'running');
               INSERT INTO incoming_updates(update_id,payload_json,status,turn_id) VALUES
                 (7,'{"message":{"chat":{"id":100},"message_id":55}}','started',1);
               INSERT INTO interaction_native_messages VALUES('t','n','c','commentary'),('t','n','f','final_answer');
               INSERT INTO topic_publications VALUES
                 (1,1,'native','["t","n","c"]'),(2,1,'native','["t","n","f"]');
               INSERT INTO topic_publication_parts VALUES(1,1,'ready',NULL),(2,1,'ready',NULL);"#,
        )
        .unwrap();
        // Sent before the turn settles: recorded, done once it completes.
        conn.execute(
            "UPDATE topic_publication_parts SET phase='sent',message_id=900 WHERE publication=1",
            [],
        )
        .unwrap();
        settle(&conn, 1, "completed");
        assert_eq!(stage(&conn, 55), None);
        conn.execute(
            "UPDATE topic_publication_parts SET phase='uncertain' WHERE publication=2",
            [],
        )
        .unwrap();
        assert_eq!(stage(&conn, 55), None);
        conn.execute(
            "UPDATE topic_publication_parts SET phase='sent',message_id=901 WHERE publication=2",
            [],
        )
        .unwrap();
        assert_eq!(stage(&conn, 55).as_deref(), Some("done"));
    }

    #[test]
    fn codex_general_quota_refusal_is_held_until_its_continuation_answers() {
        let conn = fixture();
        conn.execute_batch(
            r#"INSERT INTO turns VALUES(1,1,'running'),(2,1,'running');
               INSERT INTO incoming_updates(update_id,payload_json,status,turn_id) VALUES
                 (7,'{"message":{"chat":{"id":100},"message_id":55}}','started',1),
                 (8,'{"message":{"chat":{"id":100},"message_id":57}}','steering',1),
                 (9,'{"message":{"chat":{"id":100},"message_id":58}}','undetermined',1);
               INSERT INTO native_input_receipts VALUES(7,'thread','turn','now');"#,
        )
        .unwrap();
        settle(&conn, 1, "failed");
        assert_eq!(stage(&conn, 55).as_deref(), Some("failed"));
        conn.execute("INSERT INTO general_quota_refusals VALUES(1)", [])
            .unwrap();
        assert_eq!(stage(&conn, 55).as_deref(), Some("held"));
        conn.execute(
            "INSERT INTO general_deliveries VALUES('d','quota_continuation','1',2)",
            [],
        )
        .unwrap();
        settle(&conn, 2, "completed");
        answer(&conn, 2);
        assert_eq!(stage(&conn, 55).as_deref(), Some("done"));
        // Steer attempts the refused turn never acknowledged are neither
        // held by the refusal nor finished by the continuation.
        assert_eq!(stage(&conn, 57), None);
        assert_eq!(stage(&conn, 58), None);
    }

    #[test]
    fn routed_direct_original_is_accepted_held_and_settled_and_relays_are_not() {
        let conn = fixture();
        let direct = r#"{"origin":{"chat_id":100,"thread_id":3,"message_id":60},"target":{"chat_id":100,"thread_id":3}}"#;
        let relayed = r#"{"origin":{"chat_id":100,"thread_id":1,"message_id":61},"target":{"chat_id":100,"thread_id":3}}"#;
        let failing = r#"{"origin":{"chat_id":100,"thread_id":3,"message_id":62},"target":{"chat_id":100,"thread_id":3}}"#;
        conn.execute_batch("INSERT INTO turns VALUES(1,1,'running'),(2,1,'running')")
            .unwrap();
        for (id, doc) in [("a", direct), ("b", relayed), ("c", failing)] {
            conn.execute(
                "INSERT INTO interaction_instructions(id,phase,doc) VALUES(?1,'queued',?2)",
                params![id, doc],
            )
            .unwrap();
        }
        // Retained unsent for capacity: held, before any acceptance.
        conn.execute(
            "UPDATE interaction_instructions SET phase='retained_unsent'",
            [],
        )
        .unwrap();
        assert_eq!(
            stages(&conn),
            vec![(60, "held".into(), true), (62, "held".into(), true)]
        );
        claim(&conn);
        conn.execute(
            "UPDATE interaction_instructions SET phase='submitting',
               doc=json_set(doc,'$.local_turn',CASE id WHEN 'c' THEN 2 ELSE 1 END)",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE interaction_instructions SET phase='accepted',
               doc=json_set(doc,'$.native_input_accepted',json('true')) WHERE id IN ('a','b')",
            [],
        )
        .unwrap();
        // Taken up again: the acceptance replaces held.
        assert_eq!(stage(&conn, 60).as_deref(), Some("accepted"));
        conn.execute_batch(
            "INSERT INTO interaction_results VALUES('r',1);
             INSERT INTO interaction_deliveries VALUES('d','r','sending',NULL);",
        )
        .unwrap();
        settle(&conn, 1, "completed");
        settle(&conn, 2, "failed");
        assert_eq!(stage(&conn, 60).as_deref(), Some("accepted"));
        // The routed result's delivery receipt is the observed answer.
        conn.execute(
            "UPDATE interaction_deliveries SET phase='delivered',message_id=900",
            [],
        )
        .unwrap();
        assert_eq!(
            stages(&conn),
            vec![(60, "done".into(), true), (62, "failed".into(), true)]
        );
    }

    #[test]
    fn claude_general_originals_settle_with_their_turn_or_are_held_at_quota() {
        let conn = fixture();
        conn.execute_batch(
            r#"INSERT INTO turns VALUES(1,1,'running'),(2,1,'running');
               INSERT INTO incoming_updates(update_id,payload_json) VALUES
                 (8,'{"message":{"chat":{"id":100},"message_id":70,"from":{"id":100}}}'),
                 (9,'{"message":{"chat":{"id":100},"message_id":71,"from":{"id":100}}}'),
                 (10,'{"message":{"chat":{"id":100},"message_id":72,"from":{"id":100}}}');
               INSERT INTO general_telegram_originals VALUES('t1',8,'now'),('t2',9,'now'),('t3',10,'now');
               INSERT INTO conversation_inputs VALUES
                 ('t1',100,'sending','{}',1),('t2',100,'steering','{}',1),('t3',100,'sending','{}',2);"#,
        )
        .unwrap();
        conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.native_input_accepted',json('true')) WHERE id='t1'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE conversation_inputs SET phase='accepted' WHERE id='t2'",
            [],
        )
        .unwrap();
        claim(&conn);
        // The steered original finishes with the running turn's answer, once
        // its echo to Telegram is sent.
        conn.execute_batch(
            "INSERT INTO topic_publications VALUES(1,1,'portable_general_exchange','s');
             INSERT INTO topic_publication_parts VALUES(1,1,'ready',NULL);",
        )
        .unwrap();
        settle(&conn, 1, "completed");
        conn.execute(
            "UPDATE topic_publication_parts SET phase='sent',message_id=900",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE conversation_inputs SET phase='claude_replied' WHERE id IN ('t1','t2')",
            [],
        )
        .unwrap();
        // Refused for a usage window before any work: failed, then held.
        settle(&conn, 2, "failed");
        assert_eq!(stage(&conn, 72).as_deref(), Some("failed"));
        conn.execute(
            "UPDATE conversation_inputs SET phase='claude_rejected' WHERE id='t3'",
            [],
        )
        .unwrap();
        conn.execute(
            r#"UPDATE conversation_inputs SET doc=json_set(doc,'$.subscription_limit',json('{"window":"five_hour"}')) WHERE id='t3'"#,
            [],
        )
        .unwrap();
        assert_eq!(
            stages(&conn),
            vec![
                (70, "done".into(), true),
                (71, "done".into(), true),
                (72, "held".into(), true)
            ]
        );
    }
}
