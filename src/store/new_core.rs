//! What the old Gateway keeps of the new core's work, as the backend of its
//! conversations (#1785): the answers it shows in DaimonApp and the app
//! originals it journaled for the new core.
use super::*;
use serde_json::{Value, json};

impl Store {
    /// Shows a new-core answer in the app conversation of `entry`, where the
    /// paired human wrote: one completed local turn of that conversation's
    /// session, on its current native thread, carrying the answer as its final
    /// item. The presentation reads it as the conversation's answer and the
    /// app's audio client speaks it, as any answer there. Keyed by the core's
    /// delivery id: showing the same delivery again changes nothing. Returns
    /// the receipt (`native:ROWID`). A conversation with no native thread to
    /// read it on gets a visible original notice instead (`notice:ID`), which
    /// names the answer's `file` as a message of the new core does: its bytes
    /// are in the flag store. Only an answer of a thread needs a store of the
    /// app for it (`keeps`), and says so where there is none.
    ///
    /// A delivery is named by the producing conversation and its id (each
    /// entry numbers its own). The same name with other text is refused: an
    /// explicit conflict, never the receipt of what was shown before.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_core_answer_show(
        &self,
        human: i64,
        entry: SessionKey,
        delivery: &str,
        conversation: &str,
        text: &str,
        asked_by: Option<&Value>,
        file: Option<&daimon_engine_flag::GatewayFile>,
        keeps: bool,
    ) -> Result<String> {
        anyhow::ensure!(
            !delivery.is_empty(),
            "A new-core answer needs its delivery id"
        );
        let item = format!("newcore:{conversation}:{delivery}");
        let on_thread = match file {
            Some(file) if !keeps => format!(
                "{text}\n[file {}: this Gateway keeps no files for the app; it is not shown here]",
                file.name
            ),
            _ => text.to_owned(),
        };
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let shown: Option<(i64, String)> = tx
            .query_row(
                "SELECT rowid, text FROM interaction_native_messages WHERE item_id=?1",
                [&item],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((rowid, shown)) = shown {
            anyhow::ensure!(
                shown == on_thread,
                "New-core delivery {delivery} of {conversation} was shown with other text"
            );
            return Ok(format!("native:{rowid}"));
        }
        let noticed: Option<(i64, String)> = tx
            .query_row(
                "SELECT id, COALESCE(json_extract(details_json,'$.answer'), json_extract(details_json,'$.text')) FROM audit_log WHERE action='canonical_routing_notice'
                 AND json_extract(details_json,'$.new_core_delivery')=?1
                 AND json_extract(details_json,'$.conversation')=?2",
                params![delivery, conversation],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((id, shown)) = noticed {
            // An earlier release kept the longer text of one with a file.
            anyhow::ensure!(
                shown == text || shown == on_thread,
                "New-core delivery {delivery} of {conversation} was shown with other text"
            );
            return Ok(format!("notice:{id}"));
        }
        let (session, native) = super::presentation::entry_on(&tx, human, entry)?;
        if native.is_empty() {
            // The delivery ends here, with its file, and never waits for a
            // thread that may come later (SabioAstra r4 #1797-4).
            let mut details = json!({
                "origin": {"chat_id": entry.chat_id, "thread_id": entry.thread_id, "message_id": null},
                "native": null, "text": text, "answer": text, "visible": true,
                "new_core_delivery": delivery, "conversation": conversation});
            if let Some(file) = file {
                details["files"] = json!([file]);
            }
            if let Some(whose) = asked_by {
                details["asked_by"] = whose.clone();
            }
            tx.execute(
                "INSERT INTO audit_log(actor_user_id, action, details_json, created_at)
                 VALUES (NULL, 'canonical_routing_notice', ?1, ?2)",
                params![details.to_string(), now_string()],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            return Ok(format!("notice:{id}"));
        }
        let now = now_string();
        tx.execute(
            "INSERT INTO turns(session_id, from_user_id, prompt, status, assistant_text, started_at,
               completed_at, native_thread_id, execution_harness, asked_by)
             VALUES(?1, ?2, ?3, 'completed', ?4, ?5, ?5, ?6, 'codex', ?7)",
            params![
                session,
                human,
                format!("[answer of the new core's {conversation}]"),
                on_thread,
                now,
                native,
                asked_by.map(ToString::to_string)
            ],
        )?;
        let local = tx.last_insert_rowid();
        super::interaction::record_native_message_on(
            &tx,
            local,
            &native,
            &format!("newcore-turn:{conversation}:{delivery}"),
            &item,
            Some("final_answer"),
            &on_thread,
        )?;
        let rowid: i64 = tx.query_row(
            "SELECT rowid FROM interaction_native_messages WHERE item_id=?1",
            [&item],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(format!("native:{rowid}"))
    }

    /// Whether [`Self::new_core_answer_show`] keeps this delivery.
    pub(crate) fn new_core_answer_shown(&self, conversation: &str, delivery: &str) -> Result<bool> {
        Ok(self.conn.lock().expect("store mutex poisoned").query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_native_messages WHERE item_id=?1)
                 OR EXISTS(SELECT 1 FROM audit_log WHERE action='canonical_routing_notice'
                     AND json_extract(details_json,'$.new_core_delivery')=?2
                     AND json_extract(details_json,'$.conversation')=?3)",
            params![
                format!("newcore:{conversation}:{delivery}"),
                delivery,
                conversation
            ],
            |r| r.get(0),
        )?)
    }

    /// The native item that shows a new-core answer: `(local turn, native
    /// thread, native turn, item)`, to carry its file. None for a notice.
    pub(crate) fn new_core_answer_item(
        &self,
        conversation: &str,
        delivery: &str,
    ) -> Result<Option<(i64, String, String, String)>> {
        let item = format!("newcore:{conversation}:{delivery}");
        Ok(self
            .conn
            .lock()
            .expect("store mutex poisoned")
            .query_row(
                "SELECT local_turn, native_thread, native_turn, item_id FROM interaction_native_messages WHERE item_id=?1",
                [&item],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?)
    }

    /// An app original (a voice capture, once transcribed) now waits in the
    /// flag journal for the new core, which answers it: its phase says so and
    /// no native route of this engine takes it.
    pub(crate) fn conversation_input_journaled(&self, human: i64, id: &str) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute(
            "UPDATE conversation_inputs SET phase='journaled' WHERE id=?1 AND human_id=?2
               AND phase IN ('retained','queued','preparing')",
            params![id, human],
        )?;
        Ok(())
    }

    /// The same original, when the journal gives it back to this engine: it is
    /// retained here again, to go on. One that went on already is as it is.
    /// `None`: no row of it.
    pub(crate) fn conversation_input_back(
        &self,
        human: i64,
        id: &str,
    ) -> Result<Option<super::ConversationInput>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE conversation_inputs SET phase='retained', instance_id=?3
             WHERE id=?1 AND human_id=?2 AND phase='journaled'",
            params![id, human, self.instance_id],
        )?;
        let known: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_inputs WHERE id=?1 AND human_id=?2)",
            params![id, human],
            |r| r.get(0),
        )?;
        known
            .then(|| super::conversation_inputs::read_on(&conn, id, human))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn store() -> (tempfile::NamedTempFile, Store, SessionKey) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &crate::store::tests::defaults()).unwrap();
        let entry = SessionKey::new(100, Some(1));
        store
            .ensure_session(entry, 100, &crate::store::tests::defaults())
            .unwrap();
        (file, store, entry)
    }

    #[test]
    fn a_new_core_answer_is_the_conversations_answer_once() {
        let (_file, s, entry) = store();
        s.set_session_codex_thread(entry, "entry-native").unwrap();
        let first = s
            .new_core_answer_show(100, entry, "e-d1", "100:8", "hola", None, None, true)
            .unwrap();
        assert!(first.starts_with("native:"), "{first}");
        // The same delivery again: the same receipt, nothing new.
        let again = s
            .new_core_answer_show(100, entry, "e-d1", "100:8", "hola", None, None, true)
            .unwrap();
        assert_eq!(first, again);
        let page = s
            .interaction_presentation_page_publications(
                100, entry, 0, 0, None, None, None, None, false,
            )
            .unwrap();
        let answers: Vec<&Value> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "integrator_answer")
            .collect();
        assert_eq!(answers.len(), 1, "{page}");
        assert_eq!(answers[0]["preview"], "hola");
        // Readable as the spoken source the audio client asks for.
        assert_ne!(answers[0]["current"], false, "{page}");
        assert_ne!(answers[0]["native_binding_current"], false, "{page}");
    }

    /// SabioAstra r3 #1797-1: the same delivery id from two conversations is
    /// two answers, each shown once; other text under the same conversation
    /// and id is refused.
    #[test]
    fn a_new_core_answer_is_named_by_its_conversation() {
        let (_file, s, entry) = store();
        s.set_session_codex_thread(entry, "entry-native").unwrap();
        let eight = s
            .new_core_answer_show(
                100,
                entry,
                "d-e0000000007",
                "100:8",
                "from eight",
                None,
                None,
                true,
            )
            .unwrap();
        let nine = s
            .new_core_answer_show(
                100,
                entry,
                "d-e0000000007",
                "100:9",
                "from nine",
                None,
                None,
                true,
            )
            .unwrap();
        assert_ne!(eight, nine);
        assert!(
            s.new_core_answer_show(
                100,
                entry,
                "d-e0000000007",
                "100:8",
                "changed",
                None,
                None,
                true
            )
            .is_err()
        );
        let page = s
            .interaction_presentation_page_publications(
                100, entry, 0, 0, None, None, None, None, false,
            )
            .unwrap();
        let answers = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "integrator_answer")
            .count();
        assert_eq!(answers, 2, "{page}");
    }

    #[test]
    fn without_a_native_thread_the_answer_is_a_visible_notice_once() {
        let (_file, s, entry) = store();
        let first = s
            .new_core_answer_show(100, entry, "e-d2", "100:8", "hola", None, None, true)
            .unwrap();
        assert!(first.starts_with("notice:"), "{first}");
        assert_eq!(
            s.new_core_answer_show(100, entry, "e-d2", "100:8", "hola", None, None, true)
                .unwrap(),
            first
        );
    }

    /// The file of an answer that no thread carries is in the event that the
    /// app reads, with what is needed to open it. A store that an earlier
    /// release made says it too from the moment this one opens it.
    #[test]
    fn without_a_native_thread_the_file_goes_with_the_notice() {
        let (file, s, entry) = store();
        s.conn
            .lock()
            .unwrap()
            .execute_batch(
                "DROP TRIGGER integrator_stream_original_notices_insert;
                 CREATE TRIGGER integrator_stream_original_notices_insert AFTER INSERT ON audit_log
                 BEGIN SELECT 1; END;",
            )
            .unwrap();
        drop(s);
        let s = Store::open(file.path(), &[100], &crate::store::tests::defaults()).unwrap();
        let plot = daimon_engine_flag::GatewayFile {
            name: "plot.png".into(),
            media_type: "image/png".into(),
            sha256: "a".repeat(64),
            bytes: 7,
        };
        let show = |id: &str, file, keeps| {
            s.new_core_answer_show(100, entry, id, "100:1", "the plot", None, file, keeps)
                .unwrap()
        };
        let first = show("d1", Some(&plot), false);
        assert!(first.starts_with("notice:"), "{first}");
        assert_eq!(show("d1", Some(&plot), true), first);
        show("d2", None, true);
        let docs: Vec<(String, Value)> = {
            let conn = s.conn.lock().unwrap();
            let mut rows = conn
                .prepare(
                    "SELECT text, doc FROM integrator_stream WHERE source='audit_log' ORDER BY seq",
                )
                .unwrap();
            let rows = rows
                .query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))
                .unwrap();
            rows.map(|r| r.unwrap())
                .map(|(text, doc)| (text, serde_json::from_str(&doc).unwrap()))
                .collect()
        };
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0].0, "the plot");
        assert_eq!(docs[0].1["files"], json!([plot]));
        assert_eq!(docs[0].1["kind"], "original_notice");
        assert!(docs[1].1.get("files").is_none(), "{docs:?}");
        assert_eq!(docs[1].1["origin"]["thread_id"], 1);
        // On a thread, the app opens it from its own store: with none, it says so.
        s.set_session_codex_thread(entry, "entry-native").unwrap();
        let on_thread = show("d3", Some(&plot), false);
        assert_eq!(show("d3", Some(&plot), false), on_thread);
        let said: String = s
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT text FROM interaction_native_messages WHERE item_id='newcore:100:1:d3'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            said.contains("plot.png: this Gateway keeps no files"),
            "{said}"
        );
    }

    /// An answer that is not the person's says whose it is wherever the app
    /// reads it, on a thread or with none; one of the person's says nothing.
    #[test]
    fn an_answer_that_is_not_the_persons_says_whose_it_is() {
        let (_file, s, entry) = store();
        let round = json!({"kind": "heartbeat"});
        let show = |id: &str, whose| {
            s.new_core_answer_show(100, entry, id, "100:8", id, whose, None, true)
                .unwrap()
        };
        show("a round", Some(&round));
        show("an answer", None);
        s.set_session_codex_thread(entry, "entry-native").unwrap();
        show("a round on a thread", Some(&round));
        show("an answer on a thread", None);
        let conn = s.conn.lock().unwrap();
        let said: Vec<(String, Value)> = conn
            .prepare("SELECT text, doc FROM integrator_stream WHERE kind='reply' ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .map(|(text, doc)| {
                let doc: Value = serde_json::from_str(&doc).unwrap();
                (text, doc.get("asked_by").cloned().unwrap_or_default())
            })
            .collect();
        assert_eq!(
            said,
            [
                ("a round".into(), round.clone()),
                ("an answer".into(), Value::Null),
                ("a round on a thread".into(), round),
                ("an answer on a thread".into(), Value::Null),
            ]
        );
    }
}
