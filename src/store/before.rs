//! What a store from before the new core has in it, for the tests of whoever
//! still reads that. Nothing of the Gateway writes it any more.
use super::*;

/// What happened to a message of the app with the harness.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ConversationInputEvent {
    Queue,
    Begin { local_turn: i64, steer: bool },
    Accepted { local_turn: i64 },
}

impl Store {
    fn before(&self, sql: &str, values: impl rusqlite::Params) {
        let conn = self.conn.lock().expect("store mutex poisoned");
        assert_eq!(conn.execute(sql, values).unwrap(), 1, "{sql}");
    }

    pub(crate) fn turn_status(&self, turn: i64) -> String {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row("SELECT status FROM turns WHERE id=?1", [turn], |r| r.get(0))
            .unwrap()
    }

    pub(crate) fn set_session_codex_thread(&self, key: SessionKey, native: &str) -> Result<()> {
        self.before(
            "UPDATE sessions SET codex_thread_id=?3,force_fresh_thread=0 WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id, native],
        );
        Ok(())
    }

    pub(crate) fn clear_session_conversation(&self, key: SessionKey) -> Result<()> {
        self.before(
            "UPDATE sessions SET codex_thread_id=NULL,force_fresh_thread=1,busy=0,last_assistant_text=NULL
             WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id],
        );
        Ok(())
    }

    pub(crate) fn set_session_title(&self, key: SessionKey, title: Option<&str>) -> Result<()> {
        self.before(
            "UPDATE sessions SET session_title=?3 WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id, title],
        );
        Ok(())
    }

    pub(crate) fn set_session_busy(&self, key: SessionKey, busy: bool) -> Result<()> {
        self.before(
            "UPDATE sessions SET busy=?3 WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id, busy],
        );
        Ok(())
    }

    pub(crate) fn set_session_cwd(&self, key: SessionKey, cwd: &Path) -> Result<()> {
        self.before(
            "UPDATE sessions SET cwd=?3 WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id, cwd.display().to_string()],
        );
        Ok(())
    }

    pub(crate) fn record_turn_native_thread(&self, turn: i64, native: &str) -> Result<()> {
        self.before(
            "UPDATE turns SET native_thread_id=?2 WHERE id=?1",
            params![turn, native],
        );
        Ok(())
    }

    pub(crate) fn record_turn_finished(
        &self,
        turn: i64,
        status: &str,
        text: Option<&str>,
    ) -> Result<()> {
        self.before(
            "UPDATE turns SET status=?2,assistant_text=COALESCE(?3,assistant_text),completed_at=?4 WHERE id=?1",
            params![turn, status, text, now_string()],
        );
        Ok(())
    }

    pub(crate) fn record_native_message(
        &self,
        turn: i64,
        native: &str,
        native_turn: &str,
        item: &str,
        phase: Option<&str>,
        text: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        interaction::record_native_message_on(&conn, turn, native, native_turn, item, phase, text)
    }

    pub(crate) fn interaction_admit(
        &self,
        source: &crate::interaction::SourceInput,
        target: SessionKey,
        relation: crate::interaction::RequestRelation,
    ) -> Result<(crate::interaction::Instruction, bool)> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let admitted = interaction::admit_on(&tx, source, target, relation, &self.instance_id)?;
        tx.commit()?;
        Ok(admitted)
    }

    /// Where an instruction was with the harness, as its turn left it.
    pub(crate) fn interaction_transport(
        &self,
        id: &str,
        human: i64,
        turn: i64,
        phase: crate::interaction::TransportPhase,
        native_turn: Option<&str>,
    ) -> Result<crate::interaction::Instruction> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut one = interaction::instruction_on(&conn, id, human)?.expect("the instruction");
        let native: Option<String> = conn.query_row(
            "SELECT native_thread_id FROM turns WHERE id=?1",
            [turn],
            |r| r.get(0),
        )?;
        one.phase = phase;
        one.local_turn = Some(turn);
        one.native_thread = native.or(one.native_thread);
        one.native_turn = native_turn.map(str::to_owned).or(one.native_turn);
        conn.execute(
            "UPDATE interaction_instructions SET phase=?2,doc=?3 WHERE id=?1",
            params![id, phase.as_str(), serde_json::to_string(&one)?],
        )?;
        Ok(one)
    }

    /// The final answer of a turn to one instruction, kept for where it was asked.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn interaction_record_result(
        &self,
        id: &str,
        human: i64,
        turn: i64,
        native: &str,
        native_turn: &str,
        item: &str,
        text: &str,
        _unreported: bool,
    ) -> Result<Vec<crate::interaction::Delivery>> {
        self.record_native_message(turn, native, native_turn, item, Some("final_answer"), text)?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        let asked = interaction::instruction_on(&conn, id, human)?.expect("the instruction");
        let source: String = conn.query_row(
            "SELECT s.doc FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id WHERE i.id=?1",
            [id],
            |r| r.get(0),
        )?;
        let source: crate::interaction::SourceInput = serde_json::from_str(&source)?;
        let (result, delivery) = (format!("result:{item}"), format!("delivery:{item}"));
        let body = crate::interaction::visible_answer(text).trim();
        conn.execute(
            "INSERT INTO interaction_results(id,local_turn,native_thread,native_turn,item_id,body) VALUES(?1,?2,?3,?4,?5,?6)",
            params![result, turn, native, native_turn, item, body],
        )?;
        let one = crate::interaction::Delivery {
            id: delivery.clone(),
            request_id: asked.requests[0].clone(),
            request_ids: asked.requests.clone(),
            target: asked.target,
            origin: source.origin,
            body: body.into(),
            covered: vec![id.into()],
            declared: true,
            completed: true,
            current: true,
            correction_pending: false,
            internal: Some(false),
            phase: "reserved".into(),
        };
        conn.execute(
            "INSERT INTO interaction_deliveries(id,result_id,request_id,human_id,phase,doc,instance_id) VALUES(?1,?2,?3,?4,'reserved',?5,?6)",
            params![delivery, result, one.request_id, human, serde_json::to_string(&one)?, self.instance_id],
        )?;
        for request in &one.request_ids {
            conn.execute(
                "INSERT INTO interaction_delivery_requests VALUES(?1,?2)",
                params![delivery, request],
            )?;
        }
        Ok(vec![one])
    }

    /// The generation of its conversation in which an instruction came.
    pub(crate) fn interaction_bind_epoch(&self, id: &str, human: i64, epoch: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut one = interaction::instruction_on(&conn, id, human)?.expect("the instruction");
        one.admission_epoch = Some(epoch.to_owned());
        conn.execute(
            "UPDATE interaction_instructions SET doc=?2 WHERE id=?1",
            params![id, serde_json::to_string(&one)?],
        )?;
        Ok(())
    }

    pub(crate) fn conversation_input_event(
        &self,
        human: i64,
        id: &str,
        event: ConversationInputEvent,
    ) -> Result<ConversationInput> {
        use ConversationInputEvent as E;
        let (phase, turn) = match event {
            E::Queue => ("queued", None),
            E::Begin { local_turn, steer } => {
                (if steer { "steering" } else { "sending" }, Some(local_turn))
            }
            E::Accepted { local_turn } => ("accepted", Some(local_turn)),
        };
        self.before(
            "UPDATE conversation_inputs SET phase=?3,local_turn=?4 WHERE id=?1 AND human_id=?2",
            params![id, human, phase, turn],
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = conversation_inputs::read_on(&conn, id, human)?;
        if phase == "queued" && !input.native.is_empty() {
            conn.execute(
                "INSERT OR REPLACE INTO conversation_returns(human_id,native_thread,source_input,selected_at) VALUES(?1,?2,?3,?4)",
                params![human, input.native, id, now_string()],
            )?;
        }
        Ok(input)
    }

    pub(crate) fn mark_update_queued(&self, update: i64) -> Result<()> {
        self.before(
            "UPDATE incoming_updates SET status='queued' WHERE update_id=?1",
            [update],
        );
        Ok(())
    }

    pub(crate) fn link_update_turn(&self, update: i64, turn: i64) -> Result<()> {
        self.before(
            "UPDATE incoming_updates SET status='started',turn_id=?2 WHERE update_id=?1",
            [update, turn],
        );
        Ok(())
    }

    pub(crate) fn topic_projection_register(
        &self,
        turn: i64,
        human: i64,
        _key: SessionKey,
    ) -> Result<()> {
        self.before(
            "INSERT INTO topic_projection_turns(local_turn,human_id) VALUES(?1,?2)",
            [turn, human],
        );
        Ok(())
    }

    /// Tasks that a turn of the Gateway left for the person.
    pub(crate) fn save_human_tasks(
        &self,
        key: SessionKey,
        tasks: &[(String, HumanInteraction)],
    ) -> Result<()> {
        let session = self.get_session(key)?.expect("the session").id;
        for (client, item) in tasks {
            self.before(
                "INSERT INTO human_interactions(id,session_id,requester,native_thread,local_turn,
                 kind,state,instance_id,client_id,payload_json,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,'task','pending',?6,?7,?8,?9,?9)",
                params![
                    item.id,
                    session,
                    item.requester,
                    item.native_thread,
                    item.local_turn,
                    self.instance_id,
                    client,
                    serde_json::to_string(item)?,
                    now_string()
                ],
            );
        }
        Ok(())
    }

    /// A commission from a session of the Gateway's own.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn interaction_session_request_scoped(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        turn: &str,
        parent: &str,
        client: &str,
        target: SessionKey,
        text: &str,
        closed: &tokio_util::sync::CancellationToken,
        portable: Option<i64>,
        config: Option<&crate::interaction::InteractionConfig>,
        report_to_topic: Option<bool>,
    ) -> Result<(
        session_requests::SessionRequest,
        crate::interaction::Instruction,
        bool,
    )> {
        self.session_request_admission(
            caller,
            human,
            native,
            turn,
            parent,
            client,
            target,
            text,
            closed,
            portable,
            config,
            report_to_topic,
            false,
            None,
        )
    }
}
