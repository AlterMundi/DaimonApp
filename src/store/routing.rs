//! Publication reservations and reply bindings for the interaction controller.
use super::*;
use crate::interaction::{Delivery, Instruction, ReturnRoute};

/// Joins for a paired original's source, Telegram update and Conversation input.
pub(super) const PAIRED_ORIGINAL_SOURCES: &str =
    "JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
    LEFT JOIN interaction_session_authors a ON a.input_id=s.id
    LEFT JOIN incoming_updates tg ON tg.update_id=s.update_id AND s.channel LIKE 'telegram:%'
    LEFT JOIN conversation_inputs web ON web.id=s.event_id AND s.channel='conversation'
       AND web.human_id=s.human_id AND web.session_id=i.session_id AND web.retired=0";
/// A direct paired-human original: no attributed author, no Tribu source.
pub(super) const PAIRED_ORIGINAL: &str =
    "a.input_id IS NULL AND json_type(s.doc,'$.tribu_source') IS NOT 'object'
    AND ((json_extract(web.doc,'$.paired_actor')=1)
         OR (json_extract(tg.payload_json,'$.message.from.id')=s.human_id
             AND (json_extract(tg.payload_json,'$.direct_human_text')=1
               OR json_extract(tg.payload_json,'$.direct_human_attachment')=1)))";

pub(super) fn delivery_freshness(conn: &Connection, delivery: &Delivery) -> Result<(bool, bool)> {
    let local = conn.query_row(
        "SELECT r.local_turn FROM interaction_deliveries d JOIN interaction_results r ON r.id=d.result_id
         WHERE d.id=?1",
        [&delivery.id],
        |row| row.get(0),
    ).optional()?;
    delivery_freshness_at(conn, delivery, local, None)
}

/// Freshness of a delivery as seen by the input that quotes it. That input's
/// own amendment of the delivered request is the reply being prepared, not a
/// pending correction that makes the quoted text stale.
pub(super) fn delivery_freshness_quoted(
    conn: &Connection,
    delivery: &Delivery,
    quoting: &str,
) -> Result<(bool, bool)> {
    let local = conn.query_row(
        "SELECT r.local_turn FROM interaction_deliveries d JOIN interaction_results r ON r.id=d.result_id
         WHERE d.id=?1",
        [&delivery.id],
        |row| row.get(0),
    ).optional()?;
    delivery_freshness_at(conn, delivery, local, Some(quoting))
}

fn delivery_freshness_at(
    conn: &Connection,
    delivery: &Delivery,
    local: Option<i64>,
    quoting: Option<&str>,
) -> Result<(bool, bool)> {
    let mut current = delivery.declared;
    let mut correction = false;
    for request in delivery.requests() {
        let (fresh, pending) = freshness_at(
            conn,
            request,
            &delivery.covered,
            delivery.declared,
            local,
            quoting,
        )?;
        current &= fresh;
        correction |= pending;
    }
    Ok((current, correction))
}

pub(super) fn freshness(
    conn: &Connection,
    request: &str,
    covered: &[String],
    declared: bool,
) -> Result<(bool, bool)> {
    freshness_at(conn, request, covered, declared, None, None)
}

fn freshness_at(
    conn: &Connection,
    request: &str,
    covered: &[String],
    declared: bool,
    local: Option<i64>,
    quoting: Option<&str>,
) -> Result<(bool, bool)> {
    let mut stmt=conn.prepare("SELECT i.id,i.phase,i.doc FROM interaction_request_links l JOIN interaction_instructions i ON i.id=l.instruction_id WHERE l.request_id=? AND i.phase NOT IN ('rejected','cancelled') ORDER BY i.sequence")?;
    let rows = stmt
        .query_map([request], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut current = declared && !rows.is_empty();
    let mut correction = false;
    for (id, phase, doc) in rows {
        let i: Instruction = serde_json::from_str(&doc)?;
        let included = phase == "accepted" && covered.contains(&id);
        current &= included;
        if quoting == Some(id.as_str()) {
            continue;
        }
        if matches!(i.relation, crate::interaction::RequestRelation::Amends(_)) && !included {
            // Prior publication can settle this correction for the same request
            // without changing what the current result actually declared.
            let settled = if declared && phase == "accepted" {
                if let Some(local) = local {
                    confirmed_prior_correction(conn, request, &i, local)?
                } else {
                    false
                }
            } else {
                false
            };
            correction |= !settled;
        }
    }
    Ok((current, correction))
}

fn confirmed_prior_correction(
    conn: &Connection,
    request: &str,
    instruction: &Instruction,
    current: i64,
) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM interaction_delivery_requests member
             JOIN interaction_public_deliveries d ON d.id=member.delivery_id
             JOIN interaction_results r ON r.id=d.result_id
             JOIN turns prior ON prior.id=r.local_turn
             JOIN turns next ON next.id=?1 AND next.session_id=prior.session_id
                AND next.from_user_id=prior.from_user_id
                AND next.execution_generation=prior.execution_generation
             JOIN conversation_entry_generations g ON g.session_id=next.session_id
                AND g.generation=next.execution_generation
             WHERE member.request_id=?2 AND d.human_id=?3 AND d.phase='delivered'
               AND prior.id=?4 AND prior.id<next.id AND prior.status='completed'
               AND r.native_thread=?5 AND r.native_turn=?6
               AND EXISTS(SELECT 1 FROM interaction_delivery_parts p
                   WHERE p.delivery_id=d.id AND p.message_id=d.message_id)
               AND EXISTS(SELECT 1 FROM json_each(r.claim,'$.completed') c WHERE c.value=?2)
               AND EXISTS(SELECT 1 FROM json_each(r.claim,'$.covered') c WHERE c.value=?7)
         )",
        params![
            current,
            request,
            instruction.human_id,
            instruction.local_turn,
            instruction.native_thread,
            instruction.native_turn,
            instruction.id
        ],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

pub(super) fn bind_message(
    conn: &Connection,
    route: &ReturnRoute,
    human: i64,
    session: i64,
    requests: &[String],
) -> Result<()> {
    let doc = serde_json::to_string(requests)?;
    if conn.execute(
        "INSERT OR IGNORE INTO interaction_message_bindings VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            route.chat_id,
            route.thread_id,
            route.message_id,
            human,
            session,
            doc
        ],
    )? == 0
    {
        let original:(i64,i64,String)=conn.query_row("SELECT human_id,session_id,requests FROM interaction_message_bindings WHERE chat_id=?1 AND thread_id=?2 AND message_id=?3",params![route.chat_id,route.thread_id,route.message_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        if original != (human, session, doc) {
            return Err(anyhow!("Interaction reply binding is immutable"));
        }
    }
    Ok(())
}

impl Store {
    pub(super) fn init_routing(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS interaction_results(id TEXT PRIMARY KEY,local_turn INTEGER NOT NULL,native_thread TEXT NOT NULL,native_turn TEXT NOT NULL,item_id TEXT NOT NULL,body TEXT NOT NULL,claim TEXT,UNIQUE(native_thread,native_turn,item_id));
             CREATE INDEX IF NOT EXISTS interaction_results_by_local_history ON interaction_results(local_turn,native_thread);
          CREATE TABLE IF NOT EXISTS interaction_deliveries(id TEXT PRIMARY KEY,result_id TEXT NOT NULL REFERENCES interaction_results(id),request_id TEXT NOT NULL REFERENCES interaction_requests(id),human_id INTEGER NOT NULL,phase TEXT NOT NULL,doc TEXT NOT NULL,message_id INTEGER,instance_id TEXT NOT NULL,UNIQUE(result_id,request_id));
             CREATE INDEX IF NOT EXISTS interaction_deliveries_by_request ON interaction_deliveries(request_id);
          CREATE TABLE IF NOT EXISTS interaction_delivery_parts(delivery_id TEXT NOT NULL REFERENCES interaction_deliveries(id),part INTEGER NOT NULL,text TEXT NOT NULL,message_id INTEGER,PRIMARY KEY(delivery_id,part));
          CREATE TABLE IF NOT EXISTS interaction_message_bindings(chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,message_id INTEGER NOT NULL,human_id INTEGER NOT NULL,session_id INTEGER NOT NULL,requests TEXT NOT NULL,PRIMARY KEY(chat_id,thread_id,message_id));
          CREATE TABLE IF NOT EXISTS interaction_clarifications(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,doc TEXT NOT NULL,phase TEXT NOT NULL,question_chat INTEGER,question_thread INTEGER,question_message INTEGER);")?;
        let tx = conn.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS interaction_delivery_requests(delivery_id TEXT NOT NULL REFERENCES interaction_deliveries(id),request_id TEXT NOT NULL REFERENCES interaction_requests(id),PRIMARY KEY(delivery_id,request_id));
          INSERT OR IGNORE INTO interaction_delivery_requests SELECT id,request_id FROM interaction_deliveries;")?;
        tx.execute("UPDATE interaction_deliveries SET phase=CASE WHEN phase='sending' THEN 'uncertain' ELSE 'reserved' END WHERE phase IN ('preparing','sending') AND instance_id!=?",[&self.instance_id])?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn init_delivery_audiences(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        // Original return coordinates are provenance, not a publication grant.
        // The fallback qualifies old records without rewriting receipts/history.
        conn.execute_batch(r#"CREATE VIEW IF NOT EXISTS interaction_public_deliveries AS
          SELECT d.rowid AS rowid,d.* FROM interaction_deliveries d
          WHERE COALESCE(json_extract(d.doc,'$.internal'),
            EXISTS(SELECT 1 FROM interaction_requests q JOIN interaction_session_authors a ON a.input_id=q.input_id WHERE q.id=d.request_id)
            OR (EXISTS(SELECT 1 FROM interaction_results z JOIN interaction_instructions i ON json_extract(i.doc,'$.local_turn')=z.local_turn
                  JOIN interaction_session_authors a ON a.input_id=i.input_id JOIN json_each(i.doc,'$.requests') req
                  WHERE z.id=d.result_id AND req.value=d.request_id)
                AND NOT EXISTS(SELECT 1 FROM interaction_results z JOIN interaction_instructions i ON (json_extract(i.doc,'$.local_turn')=z.local_turn OR EXISTS(SELECT 1 FROM json_each(z.claim,'$.completed') done WHERE done.value=d.request_id))
                  JOIN json_each(i.doc,'$.requests') req WHERE z.id=d.result_id AND req.value=d.request_id
                  AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=i.input_id)
                  AND (z.claim IS NULL OR EXISTS(SELECT 1 FROM json_each(z.claim,'$.covered') cov WHERE cov.value=i.id))))
          )=0;"#)?;
        Ok(())
    }

    /// What this Gateway took longer than `age_secs` ago and handed to nobody yet,
    /// in the order it came: (instruction id, human). What waits for the
    /// conversation that its person chose is released on its own.
    pub(crate) fn interaction_stalled_queued(&self, age_secs: i64) -> Result<Vec<(String, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT i.id,s.human_id FROM interaction_instructions i
             JOIN interaction_sources s ON s.id=i.input_id
             WHERE i.phase='queued' AND julianday('now')-julianday(s.created_at)>?1/86400.0
             AND NOT EXISTS(SELECT 1 FROM bot_state b WHERE b.key='choice_waits:'||i.id)
             ORDER BY i.session_id,i.sequence",
        )?;
        Ok(stmt
            .query_map([age_secs], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn interaction_unfinished(&self, id: &str, human: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("UPDATE interaction_instructions SET phase=CASE WHEN phase='queued' THEN 'retained_unsent' ELSE 'uncertain' END WHERE id=?1 AND input_id IN (SELECT id FROM interaction_sources WHERE human_id=?2) AND phase IN ('queued','submitting','steering')",params![id,human])?;
        Ok(())
    }

    pub fn interaction_source(
        &self,
        id: &str,
        human: i64,
    ) -> Result<crate::interaction::SourceInput> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        source_on(&conn, id, human)
    }
}

pub(super) fn source_on(
    conn: &Connection,
    id: &str,
    human: i64,
) -> Result<crate::interaction::SourceInput> {
    let raw:String=conn.query_row("SELECT s.doc FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id WHERE i.id=?1 AND s.human_id=?2",params![id,human],|r|r.get(0))?;
    Ok(serde_json::from_str(&raw)?)
}
