//! What the old Gateway keeps of the new core's work, as the backend of its
//! conversations (#1785): the answers it shows in DaimonApp and the app
//! originals it journaled for the new core.
use super::*;
use serde_json::json;

impl Store {
    /// Shows a new-core answer in the app conversation of `entry`, where the
    /// paired human wrote: one completed local turn of that conversation's
    /// session, on its current native thread, carrying the answer as its final
    /// item. The presentation reads it as the conversation's answer and the
    /// app's audio client speaks it, as any answer there. Keyed by the core's
    /// delivery id: showing the same delivery again changes nothing. Returns
    /// the receipt (`native:ROWID`). A conversation with no native thread to
    /// read it on gets a visible original notice instead (`notice:ID`); a
    /// notice cannot carry the answer's `file`, and says so.
    ///
    /// A delivery is named by the producing conversation and its id (each
    /// entry numbers its own). The same name with other text is refused: an
    /// explicit conflict, never the receipt of what was shown before.
    pub(crate) fn new_core_answer_show(
        &self,
        human: i64,
        entry: SessionKey,
        delivery: &str,
        conversation: &str,
        text: &str,
        file: Option<&str>,
    ) -> Result<String> {
        anyhow::ensure!(
            !delivery.is_empty(),
            "A new-core answer needs its delivery id"
        );
        let item = format!("newcore:{conversation}:{delivery}");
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
                shown == text,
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
            anyhow::ensure!(
                shown == text,
                "New-core delivery {delivery} of {conversation} was shown with other text"
            );
            return Ok(format!("notice:{id}"));
        }
        let (session, native) = super::presentation::entry_on(&tx, human, entry)?;
        if native.is_empty() {
            // A notice carries no file: the file's way out is said in the
            // notice itself, so the delivery ends here and never waits for a
            // thread that may come later (SabioAstra r4 #1797-4).
            let shown = match file {
                Some(name) => format!(
                    "{text}\n[file {name}: not shown here: this conversation has no thread to carry files yet]"
                ),
                None => text.to_owned(),
            };
            tx.execute(
                "INSERT INTO audit_log(actor_user_id, action, details_json, created_at)
                 VALUES (NULL, 'canonical_routing_notice', ?1, ?2)",
                params![
                    json!({"origin": {"chat_id": entry.chat_id, "thread_id": entry.thread_id, "message_id": null},
                           "native": null, "text": shown, "answer": text, "visible": true,
                           "new_core_delivery": delivery, "conversation": conversation})
                    .to_string(),
                    now_string()
                ],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            return Ok(format!("notice:{id}"));
        }
        let now = now_string();
        tx.execute(
            "INSERT INTO turns(session_id, from_user_id, prompt, status, assistant_text, started_at,
               completed_at, native_thread_id, execution_harness)
             VALUES(?1, ?2, ?3, 'completed', ?4, ?5, ?5, ?6, 'codex')",
            params![
                session,
                human,
                format!("[answer of the new core's {conversation}]"),
                text,
                now,
                native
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
            text,
        )?;
        let rowid: i64 = tx.query_row(
            "SELECT rowid FROM interaction_native_messages WHERE item_id=?1",
            [&item],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(format!("native:{rowid}"))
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
            .new_core_answer_show(100, entry, "e-d1", "100:8", "hola", None)
            .unwrap();
        assert!(first.starts_with("native:"), "{first}");
        // The same delivery again: the same receipt, nothing new.
        let again = s
            .new_core_answer_show(100, entry, "e-d1", "100:8", "hola", None)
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
            .new_core_answer_show(100, entry, "d-e0000000007", "100:8", "from eight", None)
            .unwrap();
        let nine = s
            .new_core_answer_show(100, entry, "d-e0000000007", "100:9", "from nine", None)
            .unwrap();
        assert_ne!(eight, nine);
        assert!(
            s.new_core_answer_show(100, entry, "d-e0000000007", "100:8", "changed", None)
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
            .new_core_answer_show(100, entry, "e-d2", "100:8", "hola", None)
            .unwrap();
        assert!(first.starts_with("notice:"), "{first}");
        assert_eq!(
            s.new_core_answer_show(100, entry, "e-d2", "100:8", "hola", None)
                .unwrap(),
            first
        );
    }
}
