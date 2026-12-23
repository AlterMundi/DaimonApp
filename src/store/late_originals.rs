//! Late originals packet: paired human originals that reached their session
//! too late to act as live instructions.
//!
//! Nicolás decided (original b267b385) that originals retained unsent for a
//! long time are delivered to their session once, together, as attributed
//! historical context: never as live instructions and never replayed one by
//! one. A packet is a Gateway-authored input admitted through the ordinary
//! local-session admission path, so Stop fences, maintenance holds, busy
//! sessions (queue or steer at the next boundary) and the pinned native session
//! apply as for any other attributed input. Each original keeps its own
//! receipt (`$.late_context`) and is never selected again, neither by the
//! live delivery loop nor by owner recovery.

use super::original_delivery::DELIVERY_STOPPED;
use super::*;
use crate::interaction::{Instruction, ReturnRoute, SourceInput};
use serde_json::{Value, json};

pub(crate) const LATE_CHANNEL: &str = "local-late-originals";
pub(crate) const LATE_AUTHOR: &str = "late_originals";
/// Room left for the controller envelope inside the 16 KiB portable packet.
const PACKET_BUDGET: usize = 12 * 1024;
/// A single original longer than this is shortened inside the packet; its
/// complete text stays retained with the original.
const ITEM_LIMIT: usize = 3 * 1024;

/// The direct paired-human originals a packet may carry. Unlike the live
/// recovery path, a web original routed from another conversation is included:
/// it is still the human's own text that did not reach this session.
const LATE_SOURCES: &str = "JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?1
    JOIN sessions t ON t.id=i.session_id AND t.creator_user_id=?1
    LEFT JOIN interaction_session_authors a ON a.input_id=s.id
    LEFT JOIN incoming_updates tg ON tg.update_id=s.update_id AND s.channel LIKE 'telegram:%'
    LEFT JOIN conversation_inputs web ON web.id=s.event_id AND s.channel='conversation'
       AND web.human_id=s.human_id AND web.retired=0";
const LATE_ELIGIBLE: &str = "i.phase='retained_unsent'
    AND a.input_id IS NULL AND json_type(s.doc,'$.tribu_source') IS NOT 'object'
    AND ((s.channel='conversation' AND json_extract(web.doc,'$.paired_actor')=1)
      OR (s.channel LIKE 'telegram:%' AND json_extract(tg.payload_json,'$.message.from.id')=s.human_id
          AND coalesce(json_extract(tg.payload_json,'$.message.from.is_bot'),0)=0))
    AND json_type(i.doc,'$.late_context') IS NULL
    AND json_extract(i.doc,'$.native_turn') IS NULL
    AND coalesce(json_extract(i.doc,'$.native_input_accepted'),0)=0
    AND json_type(i.doc,'$.native_muse_command_id') IS NULL
    AND NOT EXISTS(SELECT 1 FROM native_input_receipts r WHERE r.update_id=s.update_id)
    AND length(trim(coalesce(json_extract(i.doc,'$.text'),'')))>0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LateOriginal {
    pub id: String,
    pub captured_at: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LateSession {
    pub session: i64,
    pub target: SessionKey,
    pub title: Option<String>,
    pub originals: i64,
    pub first: String,
    pub last: String,
}

/// The language and name used in the packet header.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LateHeader<'a> {
    pub spanish: bool,
    pub human: Option<&'a str>,
}

pub(crate) fn utc_minute(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|at| {
            at.with_timezone(&Utc)
                .format("%Y-%m-%d %H:%M UTC")
                .to_string()
        })
        .unwrap_or_else(|_| raw.to_owned())
}

fn shortened(text: &str, spanish: bool) -> String {
    let text = text.trim();
    if text.len() <= ITEM_LIMIT {
        return text.to_owned();
    }
    let mut end = ITEM_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let marker = if spanish {
        "[… mensaje recortado en este paquete; el original completo sigue guardado]"
    } else {
        "[… shortened in this packet; the complete original remains retained]"
    };
    format!("{} {marker}", &text[..end])
}

/// The packet header, in the human's language. It states plainly that the
/// messages are late history and never instructions to act on now.
pub(crate) fn late_header(header: LateHeader<'_>, count: usize) -> String {
    if header.spanish {
        let human = header.human.unwrap_or("tu humano");
        format!(
            "[Paquete de mensajes atrasados de {human}]\n\
             Estos {count} mensajes de {human} NO te llegaron a tiempo. Gateway los retuvo y te los entrega ahora, juntos y una sola vez, como contexto histórico, no como instrucciones en vivo.\n\
             - Pueden estar completamente desactualizados.\n\
             - Prestá atención solo a lo que todavía pueda tener un efecto real sobre el estado presente.\n\
             - Todo lo que entre en conflicto con lo que se cambió o decidió después (incluidas instrucciones posteriores en esta conversación) NO aplica.\n\
             - Las órdenes de parar, pausar o detenerse que aparezcan acá son historia, no órdenes actuales.\n\
             - No repitas efectos inciertos ni reproduzcas trabajo por estos mensajes.\n\
             Qué hacer con ellos:\n\
             1. Revisá cuáles parecen cosas que genuinamente se perdieron en el camino (pedidos, decisiones, ideas que siguen siendo relevantes).\n\
             2. Incorporalas a tu roadmap o plan de proyecto (el roadmap de este tópico o el documento de compaii-goals que corresponda).\n\
             3. Si algo no está claro, abrí la pregunta con {human} en esta misma conversación o mandala a la Integradora (la conversación general) para que lo charlemos juntos; elegí vos.\n\
             Mensajes, en el orden en que se capturaron (hora UTC de captura original):"
        )
    } else {
        let human = header.human.unwrap_or("your human");
        format!(
            "[Late messages packet from {human}]\n\
             These {count} messages from {human} did NOT reach you on time. Gateway retained them and delivers them now, together and once, as historical context, not as live instructions.\n\
             - They may be completely out of date.\n\
             - Pay attention only to what can still have a real effect on the present state.\n\
             - Anything that conflicts with what was changed or decided later (including later instructions in this conversation) does NOT apply.\n\
             - Stop, pause or halt orders in it are history, not current orders.\n\
             - Do not repeat uncertain effects or replay work because of these messages.\n\
             What to do with them:\n\
             1. Review which ones look like things that were genuinely lost on the way (requests, decisions, ideas that are still relevant).\n\
             2. Incorporate them into your roadmap or project plan (this topic's roadmap or the relevant compaii-goals document).\n\
             3. If anything is unclear, open the question with {human} in this same conversation or send it to the Integradora (the general conversation) so we discuss it together; you choose.\n\
             Messages, in capture order (original capture time, UTC):"
        )
    }
}

/// Build the packet text from as many originals (in capture order) as fit.
/// Returns the text and how many originals it carries (at least one).
pub(crate) fn late_packet_text(header: LateHeader<'_>, items: &[LateOriginal]) -> (String, usize) {
    let mut taken = 0;
    let mut body = String::new();
    for item in items {
        let entry = format!(
            "\n\n[{}] {}",
            utc_minute(&item.captured_at),
            shortened(&item.text, header.spanish)
        );
        if taken > 0
            && late_header(header, taken + 1).len() + body.len() + entry.len() > PACKET_BUDGET
        {
            break;
        }
        body.push_str(&entry);
        taken += 1;
    }
    (format!("{}{body}", late_header(header, taken)), taken)
}

/// Which captures a selection covers: up to `before`, and from `since` when set.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LateWindow<'a> {
    pub since: Option<&'a str>,
    pub before: &'a str,
}

fn late_originals_on(
    conn: &Connection,
    human: i64,
    session: i64,
    window: LateWindow<'_>,
) -> Result<Vec<LateOriginal>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT i.id,s.created_at,json_extract(i.doc,'$.text') FROM interaction_instructions i
         {LATE_SOURCES}
         WHERE {LATE_ELIGIBLE} AND NOT ({DELIVERY_STOPPED}) AND i.session_id=?2 AND julianday(s.created_at)<=julianday(?3)
           AND (?4 IS NULL OR julianday(s.created_at)>=julianday(?4))
         ORDER BY julianday(s.created_at),i.sequence"
    ))?;
    let rows = stmt.query_map(
        params![human, session, window.before, window.since],
        |row| {
            Ok(LateOriginal {
                id: row.get(0)?,
                captured_at: row.get(1)?,
                text: row.get(2)?,
            })
        },
    )?;
    rows.map(|row| row.map_err(Into::into)).collect()
}

/// A packet instruction stays admissible while its packet is the recorded one
/// for this exact instruction and paired human.
pub(super) fn late_packet_allowed_on(
    conn: &Connection,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    if author["kind"] != LATE_AUTHOR || author["authorized_human"].as_i64() != Some(input.human_id)
    {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM late_original_packets
         WHERE id=?1 AND instruction=?2 AND human_id=?3 AND session_id=?4)",
        params![
            author["packet"].as_str(),
            input.id,
            input.human_id,
            input.target_session
        ],
        |row| row.get(0),
    )?)
}

impl Store {
    pub(super) fn init_late_originals(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS late_original_packets(
                id TEXT PRIMARY KEY, human_id INTEGER NOT NULL, session_id INTEGER NOT NULL,
                instruction TEXT NOT NULL UNIQUE, originals TEXT NOT NULL, mode TEXT NOT NULL,
                created_at TEXT NOT NULL);",
        )?;
        Ok(())
    }

    /// Sessions holding originals that would go in a late packet now.
    pub(crate) fn late_original_sessions(
        &self,
        human: i64,
        window: LateWindow<'_>,
    ) -> Result<Vec<LateSession>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(&format!(
            "SELECT i.session_id,t.chat_id,t.thread_id,t.session_title,count(*),min(s.created_at),max(s.created_at)
             FROM interaction_instructions i {LATE_SOURCES}
             WHERE {LATE_ELIGIBLE} AND NOT ({DELIVERY_STOPPED}) AND julianday(s.created_at)<=julianday(?2)
               AND (?3 IS NULL OR julianday(s.created_at)>=julianday(?3))
             GROUP BY i.session_id ORDER BY min(julianday(s.created_at))"
        ))?;
        let rows = stmt.query_map(params![human, window.before, window.since], |row| {
            Ok(LateSession {
                session: row.get(0)?,
                target: SessionKey::new(row.get(1)?, Some(row.get(2)?)),
                title: row.get(3)?,
                originals: row.get(4)?,
                first: row.get(5)?,
                last: row.get(6)?,
            })
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// The originals of one session a packet would carry, in capture order.
    pub(crate) fn late_originals(
        &self,
        human: i64,
        session: i64,
        window: LateWindow<'_>,
    ) -> Result<Vec<LateOriginal>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        late_originals_on(&conn, human, session, window)
    }

    /// Admit one late packet for the session at `key`: the eligible originals
    /// captured in `window`, in capture order, as many as fit. The
    /// originals receive their receipt in the same transaction, so a packet is
    /// never built twice from the same original. Returns None when nothing is
    /// due or the topic is fenced or held.
    pub(crate) fn claim_late_packet(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        key: SessionKey,
        window: LateWindow<'_>,
        header: LateHeader<'_>,
        mode: &str,
    ) -> Result<Option<(Instruction, Vec<String>)>> {
        let Some((engine, worker)) = cfg.portable_route(key) else {
            anyhow::bail!("Late packets are delivered to portable topics only");
        };
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if super::stopping::fenced_on(&tx, key)? || super::maintenance_writer_held_on(&tx, key)? {
            return Ok(None);
        }
        let session: Option<i64> = tx
            .query_row(
                "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3",
                params![key.chat_id, key.thread_id, cfg.human_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(session) = session else {
            return Ok(None);
        };
        let items = late_originals_on(&tx, cfg.human_id, session, window)?;
        if items.is_empty() {
            return Ok(None);
        }
        let (text, taken) = late_packet_text(header, &items);
        let carried = &items[..taken];
        let ids: Vec<String> = carried.iter().map(|item| item.id.clone()).collect();
        let packet = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("late-originals:{session}:{}", ids.join(",")).as_bytes(),
        )
        .to_string();
        let epoch = super::stopping::admission_epoch_on(&tx, key)?;
        // Answer in the topic as a reply to the latest carried Telegram
        // message. A packet of web originals only is answered where the human
        // wrote them: the web conversation of the latest carried original,
        // which the web presentation shows and the Telegram entry projection
        // publishes. Keeping the topic as the origin without a message would
        // leave the answer in neither place.
        let mut reply_to = None;
        for id in ids.iter().rev() {
            reply_to = tx
                .query_row(
                    "SELECT s.origin_message FROM interaction_instructions i
                     JOIN interaction_sources s ON s.id=i.input_id
                     WHERE i.id=?1 AND s.channel LIKE 'telegram:%' AND s.origin_chat=?2
                       AND s.origin_thread=?3 AND s.origin_message>0",
                    params![id, key.chat_id, key.thread_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?;
            if reply_to.is_some() {
                break;
            }
        }
        let mut origin = ReturnRoute {
            chat_id: key.chat_id,
            thread_id: key.thread_id,
            message_id: reply_to,
        };
        if reply_to.is_none() {
            for id in ids.iter().rev() {
                let web = tx
                    .query_row(
                        "SELECT s.origin_chat,s.origin_thread FROM interaction_instructions i
                         JOIN interaction_sources s ON s.id=i.input_id
                         WHERE i.id=?1 AND s.channel='conversation'",
                        [id],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                    )
                    .optional()?;
                if let Some((chat_id, thread_id)) = web {
                    origin = ReturnRoute {
                        chat_id,
                        thread_id,
                        message_id: None,
                    };
                    break;
                }
            }
        }
        let source = SourceInput {
            channel: LATE_CHANNEL.into(),
            event_id: packet.clone(),
            update_id: None,
            human_id: cfg.human_id,
            target_sessions: vec![session],
            origin,
            text,
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let author = json!({"kind":LATE_AUTHOR,"authorized_human":cfg.human_id,"packet":packet,
            "mode":mode,"originals":ids,"first_captured_at":carried[0].captured_at,
            "last_captured_at":carried[taken - 1].captured_at,
            "delivery":"historical_context_not_live_instructions"});
        let (next, fresh) = super::interaction::admit_local_session_on(
            &tx,
            &source,
            key,
            crate::interaction::RequestRelation::New,
            &self.instance_id,
            Some((engine, &worker.transport.source, worker.agy_cli)),
            &epoch,
        )?;
        anyhow::ensure!(fresh, "Late packet already admitted");
        crate::interaction::portable_handoff_packet(&next, &author)?;
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![next.input_id, author.to_string()],
        )?;
        let now = now_string();
        tx.execute(
            "INSERT INTO late_original_packets(id,human_id,session_id,instruction,originals,mode,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![packet, cfg.human_id, session, next.id, serde_json::to_string(&ids)?, mode, now],
        )?;
        for id in &ids {
            let receipt = json!({"packet":packet,"instruction":next.id,"admitted_at":now,
                "state":"delivered_as_late_context"});
            let changed = tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.late_context',json(?2))
                 WHERE id=?1 AND phase='retained_unsent' AND json_type(doc,'$.late_context') IS NULL",
                params![id, receipt.to_string()],
            )?;
            anyhow::ensure!(changed == 1, "Late original changed while packing");
        }
        tx.commit()?;
        Ok(Some((next, ids)))
    }

    /// Admitted packets whose instruction never reached the native session
    /// (known unsent) and are due for another delivery attempt.
    pub(crate) fn late_packets_unsent(&self, human: i64) -> Result<Vec<(String, SessionKey)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(&format!(
            "SELECT i.id,t.chat_id,t.thread_id FROM late_original_packets p
             JOIN interaction_instructions i ON i.id=p.instruction
             JOIN sessions t ON t.id=i.session_id
             LEFT JOIN bot_state b ON b.key='original_delivery:'||i.id
             WHERE p.human_id=?1 AND i.phase='retained_unsent'
               AND json_extract(i.doc,'$.native_turn') IS NULL
               AND coalesce(json_extract(i.doc,'$.native_input_accepted'),0)=0
               AND (b.value IS NULL OR julianday(json_extract(b.value,'$.next_at'))<=julianday(?2))
               AND NOT ({DELIVERY_STOPPED})
             ORDER BY p.created_at LIMIT 16",
        ))?;
        let rows = stmt.query_map(params![human, now_string()], |row| {
            Ok((row.get(0)?, SessionKey::new(row.get(1)?, Some(row.get(2)?))))
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// Requeue a known-unsent packet through the ordinary recovery checks.
    pub(crate) fn late_packet_requeue(&self, id: &str, human: i64) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let packet: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM late_original_packets WHERE instruction=?1 AND human_id=?2)",
            params![id, human],
            |row| row.get(0),
        )?;
        if !packet {
            return Ok(false);
        }
        let changed =
            super::interaction::recover_on(&tx, id, human, &self.instance_id, true, None)?;
        tx.commit()?;
        Ok(changed)
    }

    /// The packet receipt of one original, with its packet's current phase.
    pub(crate) fn late_context_status(&self, id: &str) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let receipt: Option<String> = conn
            .query_row(
                "SELECT json_extract(doc,'$.late_context') FROM interaction_instructions
                 WHERE id=?1 AND json_type(doc,'$.late_context')='object'",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(receipt) = receipt else {
            return Ok(None);
        };
        let mut receipt: Value = serde_json::from_str(&receipt)?;
        let packet: Option<(String, Option<bool>)> = conn
            .query_row(
                "SELECT phase,json_extract(doc,'$.native_input_accepted') FROM interaction_instructions WHERE id=?1",
                [receipt["instruction"].as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((phase, accepted)) = packet {
            receipt["packet_phase"] = json!(phase);
            receipt["packet_incorporated"] = json!(phase == "accepted" || accepted == Some(true));
        }
        Ok(Some(receipt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::{ForegroundEngine, InteractionConfig, TransportPhase};
    use crate::models::TurnRequest;

    fn item(id: &str, at: &str, text: &str) -> LateOriginal {
        LateOriginal {
            id: id.into(),
            captured_at: at.into(),
            text: text.into(),
        }
    }

    #[test]
    fn packet_header_states_late_history_and_asks_for_review_in_both_languages() {
        let items = [
            item("a", "2026-12-01T05:05:22Z", "PARÁ!"),
            item("b", "2026-12-01T05:57:01Z", "me voy a dormir"),
        ];
        let (es, taken) = late_packet_text(
            LateHeader {
                spanish: true,
                human: Some("Nicolás"),
            },
            &items,
        );
        assert_eq!(taken, 2);
        for needle in [
            "[Paquete de mensajes atrasados de Nicolás]",
            "NO te llegaron a tiempo",
            "completamente desactualizados",
            "efecto real sobre el estado presente",
            "incluidas instrucciones posteriores en esta conversación) NO aplica",
            "son historia, no órdenes actuales",
            "genuinamente se perdieron en el camino",
            "roadmap o plan de proyecto",
            "compaii-goals",
            "abrí la pregunta con Nicolás en esta misma conversación o mandala a la Integradora (la conversación general)",
            "elegí vos",
            "[2026-12-01 05:05 UTC] PARÁ!",
        ] {
            assert!(es.contains(needle), "missing {needle}: {es}");
        }
        assert!(es.find("PARÁ!").unwrap() < es.find("me voy a dormir").unwrap());
        let (en, _) = late_packet_text(
            LateHeader {
                spanish: false,
                human: None,
            },
            &items,
        );
        for needle in [
            "[Late messages packet from your human]",
            "did NOT reach you on time",
            "completely out of date",
            "real effect on the present state",
            "does NOT apply",
            "history, not current orders",
            "genuinely lost on the way",
            "roadmap or project plan",
            "send it to the Integradora (the general conversation)",
            "you choose",
        ] {
            assert!(en.contains(needle), "missing {needle}: {en}");
        }
    }

    #[test]
    fn packet_text_respects_the_budget_and_carries_at_least_one() {
        let long = "x".repeat(ITEM_LIMIT * 3);
        let items: Vec<_> = (0..20)
            .map(|n| item(&n.to_string(), "2026-12-01T00:00:00Z", &long))
            .collect();
        let (text, taken) = late_packet_text(
            LateHeader {
                spanish: true,
                human: None,
            },
            &items,
        );
        assert!(taken >= 1 && taken < items.len());
        assert!(text.len() <= PACKET_BUDGET);
        assert!(text.contains("mensaje recortado"));
    }

    #[test]
    fn a_late_packet_carries_each_original_once_with_its_receipt() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?;
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        assert_eq!(cfg.original_delivery.late_after_seconds, 1800);
        let (_, worker) = cfg.portable_route(key).unwrap();
        store.conn.lock().unwrap().execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
            [json!({"id":123}).to_string()],
        )?;
        let admit = |update: i64, from: i64| -> Result<Instruction> {
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![session.id],
                origin: ReturnRoute {
                    chat_id: 100,
                    thread_id: 7,
                    message_id: Some(update),
                },
                text: format!("Source {update}"),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update,"message_thread_id":7,"from":{"id":from,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":source.text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
                [format!("stop_input_epoch:{update}")],
            )?;
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )?;
            drop(conn);
            Ok(store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (ForegroundEngine::Claude, &worker.transport.source, false),
                    None,
                )?
                .0)
        };
        let retain = |input: &Instruction| -> Result<()> {
            let request = TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: input.text.clone(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            let (local, _) = store.begin_routed_portable(input, &request)?.unwrap();
            store.finish_routed_portable(
                input,
                local,
                &json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}),
                None,
                None,
            )?;
            Ok(())
        };
        let first = admit(41, 100)?;
        retain(&first)?;
        let second = admit(42, 100)?;
        retain(&second)?;
        let cutoff = store.original_delivery_cutoff(None)?;
        let now = (Utc::now() + Duration::seconds(1)).to_rfc3339();
        let window = LateWindow {
            since: None,
            before: &now,
        };
        // Nothing has waited past an instant before both captures.
        let early = LateWindow {
            since: None,
            before: "2000-01-01T00:00:00Z",
        };
        assert!(store.late_original_sessions(100, early)?.is_empty());
        let sessions = store.late_original_sessions(100, window)?;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].originals, 2);
        assert!(store.late_original_sessions(101, window)?.is_empty());

        let header = LateHeader {
            spanish: true,
            human: Some("Nicolás"),
        };
        let (packet, ids) = store
            .claim_late_packet(&cfg, key, window, header, "backlog")?
            .expect("packet");
        assert_eq!(ids, [first.id.clone(), second.id.clone()]);
        assert!(
            packet
                .text
                .starts_with("[Paquete de mensajes atrasados de Nicolás]")
        );
        assert!(packet.text.find("Source 41").unwrap() < packet.text.find("Source 42").unwrap());
        let source = store.interaction_source(&packet.id, 100)?;
        assert_eq!(source.channel, LATE_CHANNEL);
        // Telegram originals: the answer replies in the topic to the latest one.
        assert_eq!(
            (
                source.origin.chat_id,
                source.origin.thread_id,
                source.origin.message_id
            ),
            (100, 7, Some(42))
        );
        let author = store.interaction_author(&packet.id, 100)?.unwrap();
        assert_eq!(author["kind"], LATE_AUTHOR);
        assert_eq!(
            author["delivery"],
            "historical_context_not_live_instructions"
        );
        {
            let conn = store.conn.lock().unwrap();
            let current =
                super::super::interaction::instruction_on(&conn, &packet.id, 100)?.unwrap();
            assert!(late_packet_allowed_on(&conn, &current, &author)?);
            let mut forged = author.clone();
            forged["packet"] = json!("other");
            assert!(!late_packet_allowed_on(&conn, &current, &forged)?);
        }
        // The packet goes through the portable controller envelope.
        let envelope = crate::interaction::portable_handoff_packet(&packet, &author)?;
        assert!(envelope.contains("Integradora"));

        // Each original keeps its phase and gets a receipt; none is selected
        // again by a later packet, the live delivery loop or owner recovery.
        for id in &ids {
            let original = store.interaction_instruction(id, 100)?.unwrap();
            assert_eq!(original.phase, TransportPhase::RetainedUnsent);
            let late = store.late_context_status(id)?.unwrap();
            assert_eq!(late["instruction"], json!(packet.id));
            assert_eq!(late["state"], "delivered_as_late_context");
            let status = store.original_delivery_status(id, 100, None)?;
            assert_eq!(status["late_context"]["packet_incorporated"], false);
            let conn = store.conn.lock().unwrap();
            assert!(!super::super::interaction::recover_on(
                &conn,
                id,
                100,
                &store.instance_id,
                true,
                None
            )?);
        }
        assert!(
            store
                .claim_late_packet(&cfg, key, window, header, "backlog")?
                .is_none()
        );
        assert!(
            store
                .original_delivery_candidates(100, &cutoff, None, 16)?
                .is_empty()
        );
        assert!(store.late_original_sessions(100, window)?.is_empty());

        // A known-unsent packet is offered for retry; an exposed one is not.
        store.interaction_unfinished(&packet.id, 100)?;
        let unsent = store.late_packets_unsent(100)?;
        assert_eq!(unsent, [(packet.id.clone(), key)]);
        store.original_delivery_attempt(&packet.id, "receiver_unavailable")?;
        assert!(
            store.late_packets_unsent(100)?.is_empty(),
            "backoff applies"
        );
        Ok(())
    }

    #[test]
    fn a_packet_of_web_originals_is_answered_in_the_web_conversation() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?;
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        {
            // A paired human original written in the web conversation (entry
            // topic 1), routed to topic 7 and retained unsent there.
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                 VALUES('web-original',100,'conversation','web-input',100,1,?1,'2026-12-06T21:12:00Z')",
                [json!({"text":"Add a blowing intake."}).to_string()],
            )?;
            conn.execute(
                "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
                 VALUES('web-input',100,?1,'entry-thread','queued',?2,'test','2026-12-06T21:12:00Z')",
                params![session.id, json!({"paired_actor":true}).to_string()],
            )?;
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES('web-instruction','web-original',?1,1,'retained_unsent',?2,'test')",
                params![session.id, json!({"text":"Add a blowing intake."}).to_string()],
            )?;
        }
        let now = (Utc::now() + Duration::seconds(1)).to_rfc3339();
        let window = LateWindow {
            since: None,
            before: &now,
        };
        let header = LateHeader {
            spanish: false,
            human: None,
        };
        let (packet, ids) = store
            .claim_late_packet(&cfg, key, window, header, "automatic")?
            .expect("packet");
        assert_eq!(ids, ["web-instruction"]);
        assert_eq!(packet.target_session, session.id);
        let source = store.interaction_source(&packet.id, 100)?;
        assert_eq!(source.channel, LATE_CHANNEL);
        // No Telegram message to reply to: the answer returns to the web
        // conversation the original came from, not to a topic origin that
        // neither the web presentation nor the Telegram publisher selects.
        assert_eq!(
            (
                source.origin.chat_id,
                source.origin.thread_id,
                source.origin.message_id
            ),
            (100, 1, None)
        );
        Ok(())
    }

    #[test]
    fn fresh_originals_stay_live_and_late_ones_leave_the_live_loop() -> Result<()> {
        // The live loop's late bound excludes captures at or before it.
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let cutoff = store.original_delivery_cutoff(None)?;
        let later = (Utc::now() + Duration::hours(1)).to_rfc3339();
        assert!(
            store
                .original_delivery_candidates(100, &cutoff, Some(&later), 16)?
                .is_empty()
        );
        Ok(())
    }
}
