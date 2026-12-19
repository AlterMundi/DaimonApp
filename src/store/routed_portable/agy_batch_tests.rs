//! The Antigravity batch of queued messages: one shared store fixture and
//! the cases each review of #1772 asked for, through settlement.

use super::*;
use std::cell::RefCell;
use std::collections::HashMap;

/// One Antigravity topic (7) of the paired human 100 with agy quota
/// continuation selected: the admission, turn and quota steps that the
/// batching tests share.
struct Agy {
    file: tempfile::NamedTempFile,
    store: Store,
    /// The messages proposed for each turn's prompt when it began.
    proposals: RefCell<HashMap<i64, Vec<String>>>,
    cfg: crate::interaction::InteractionConfig,
    key: SessionKey,
    session: i64,
    owner: Value,
}

const AGY_NATIVE: &str = "4e1b9f97-1b84-4f1c-8c62-3f8b7d2d1b22";

impl Agy {
    fn new() -> Self {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: crate::interaction::InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,"antigravity_quota_resume_topics":[7],
            "targets":[{"topic_id":7,"name":"Antigravity","harness":"antigravity"}],
            "antigravity_foreground":{"interaction_direct":true,"agy_cli":true,
                "worker_command":["/fixture/agy"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))
        .unwrap();
        cfg.validate().unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap().id;
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )
            .unwrap();
        let owner = json!({"beingRef":being,"embodimentId":"embodiment:fixture",
            "incarnationId":"current"});
        Self {
            file,
            store,
            proposals: RefCell::default(),
            cfg,
            key,
            session,
            owner,
        }
    }

    fn raw(update: i64, thread: i64, text: &str) -> Value {
        json!({"update_id":update,"message":{
            "date":0,"message_id":update + 1,"message_thread_id":thread,
            "from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":text}})
    }

    /// A Telegram update journaled by ingress and not yet classified.
    fn receive(&self, update: i64, thread: i64, text: &str) {
        let update: crate::telegram::Update =
            serde_json::from_value(Self::raw(update, thread, text)).unwrap();
        self.store.admit_telegram_update(&update).unwrap();
    }

    /// A read-only command (`/status`) that the Gateway handled itself:
    /// it never becomes an instruction.
    fn handled_command(&self, update: i64, thread: i64, text: &str) {
        self.receive(update, thread, text);
        self.store.begin_update(update).unwrap();
        self.store.finish_update_dispatch(update, true).unwrap();
    }

    /// A direct Telegram text of the human, admitted and queued in the
    /// current Stop generation (journaled first unless it already was).
    fn admit(&self, update: i64, text: &str) -> Instruction {
        let source = SourceInput {
            channel: "telegram:123".into(),
            event_id: update.to_string(),
            update_id: Some(update),
            human_id: 100,
            target_sessions: vec![self.session],
            origin: crate::interaction::ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(update + 1),
            },
            text: text.into(),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        {
            let conn = self.store.conn.lock().unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value)
                 SELECT 'stop_input_epoch:'||?1,coalesce((SELECT value FROM bot_state
                   WHERE key='stop_admission_epoch:100'),'initial')",
                [update],
            )
            .unwrap();
            let mut raw = Self::raw(update, 7, text);
            raw["direct_human_text"] = json!(true);
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)
                ON CONFLICT(update_id) DO UPDATE SET status='processing',payload_json=excluded.payload_json",
                params![update, raw.to_string(), self.store.instance_id, now_string()],
            )
            .unwrap();
        }
        let (_, worker) = self.cfg.portable_route(self.key).unwrap();
        self.store
            .interaction_admit_portable_topic(
                &source,
                self.key,
                (
                    crate::interaction::ForegroundEngine::Antigravity,
                    &worker.transport.source,
                    true,
                ),
                None,
            )
            .unwrap()
            .0
    }

    fn begin(&self, root: &Instruction) -> i64 {
        let request = TurnRequest {
            session_key: self.key,
            from_user_id: 100,
            prompt: root.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let local = self
            .store
            .begin_routed_portable(root, &request)
            .unwrap()
            .unwrap()
            .0;
        let (_, joined) = self.propose(root);
        self.proposals.borrow_mut().insert(local, joined);
        local
    }

    /// The prompt of `root`'s turn and the messages proposed to join it.
    fn propose(&self, root: &Instruction) -> (String, Vec<String>) {
        self.store
            .propose_routed_portable_batch(root, &root.text)
            .unwrap()
    }

    /// The Gateway restarts: the store is opened again by a resident-enabled
    /// successor, which requeues the originals it finds unbound.
    fn restart(self) -> Self {
        let Self {
            file,
            store,
            cfg,
            key,
            session,
            owner,
            ..
        } = self;
        drop(store);
        let store = Store::open_with_external_bot(
            file.path(),
            &[100],
            &super::super::tests::defaults(),
            None,
            true,
        )
        .unwrap();
        store.requeue_rollout_originals(100, 16).unwrap();
        Self {
            file,
            store,
            proposals: RefCell::default(),
            cfg,
            key,
            session,
            owner,
        }
    }

    fn expose(&self, root: &Instruction, local: i64) -> bool {
        self.store
            .expose_routed_portable(
                root,
                local,
                &self.owner,
                &json!({"native_session_id":AGY_NATIVE}),
                false,
                RoutedStartupEvidence {
                    joined: &self.batch(root, local),
                    ..Default::default()
                },
            )
            .unwrap()
    }

    fn finish(&self, root: &Instruction, local: i64, outcome: Value) {
        self.store
            .finish_routed_portable(root, local, &outcome, None, None)
            .unwrap();
    }

    fn answer(&self, root: &Instruction, local: i64) {
        self.finish(
            root,
            local,
            json!({"phase":"completed","sessionId":AGY_NATIVE,"text":"Answer.",
                "terminalObserved":true,"workObserved":true}),
        );
    }

    fn not_submitted(&self, root: &Instruction, local: i64) {
        self.finish(
            root,
            local,
            json!({"phase":"not_submitted","reason":"fixture"}),
        );
    }

    /// agy refuses the submitted prompt for its quota before any work.
    fn refuse(&self, root: &Instruction, local: i64) {
        self.finish(
            root,
            local,
            json!({"phase":"subscription_limited","sessionId":AGY_NATIVE,
                "terminalObserved":true,"workObserved":false,"quotaResumeBound":true,
                "steerSubmitted":[],"gatewayQuotaRecoveryProfile":"agy:fixture",
                "limit":{"window":"provider_tier","resets_at":Utc::now().timestamp() + 3600}}),
        );
    }

    /// A whole turn of `root` that the provider answers.
    fn run(&self, root: &Instruction) -> i64 {
        let local = self.begin(root);
        assert!(self.expose(root, local));
        self.answer(root, local);
        local
    }

    /// A proposed message changed before the exposure: the exposure is
    /// refused, and the attempt ends with that reason (the foreground's
    /// outcome for it).
    fn proposal_changed(&self, root: &Instruction, local: i64) {
        let refused = self
            .store
            .expose_routed_portable(
                root,
                local,
                &self.owner,
                &json!({"native_session_id":AGY_NATIVE}),
                false,
                RoutedStartupEvidence {
                    joined: &self.batch(root, local),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(refused.is::<AgyProposalChanged>());
        self.finish(
            root,
            local,
            json!({"phase":"not_submitted","reason":AGY_PROPOSAL_CHANGED}),
        );
    }

    /// `finish_execution`'s cleanup of its root: a root its own attempt
    /// returned unexposed stays queued; any other is unfinished.
    fn end_of_turn(&self, root: &Instruction) {
        if !self
            .store
            .interaction_returned_unexposed(&root.id, 100)
            .unwrap()
        {
            self.store.interaction_unfinished(&root.id, 100).unwrap();
        }
    }

    fn read(&self, i: &Instruction) -> Instruction {
        self.store
            .interaction_instruction(&i.id, 100)
            .unwrap()
            .unwrap()
    }

    /// The stored row of an instruction: its phase and whole document.
    fn row(&self, i: &Instruction) -> (String, Value) {
        let (phase, doc): (String, String) = self
            .store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT phase,doc FROM interaction_instructions WHERE id=?1",
                [&i.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        (phase, serde_json::from_str(&doc).unwrap())
    }

    fn pass_reset(&self, refused: &Instruction) {
        self.store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions
                 SET doc=json_set(doc,'$.subscription_limit.resets_at',?2) WHERE id=?1",
                params![refused.id, Utc::now().timestamp() - 60],
            )
            .unwrap();
    }

    /// The refusal whose capacity check is due, after counting the check.
    fn due(&self) -> Option<String> {
        self.store
            .due_portable_quota(self.key, 100, "agy:fixture", Harness::Antigravity)
            .unwrap()
            .map(|due| due.0)
    }

    /// The capacity check found room: claim the one continuation.
    fn claim(&self, refused: &Instruction) -> Option<Instruction> {
        let reset: i64 = self
            .store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT json_extract(doc,'$.subscription_limit.resets_at')
                 FROM interaction_instructions WHERE id=?1",
                [&refused.id],
                |row| row.get(0),
            )
            .unwrap();
        self.store
            .claim_portable_quota(
                &self.cfg,
                self.key,
                &refused.id,
                "agy:fixture",
                reset,
                crate::interaction::ForegroundEngine::Antigravity,
            )
            .unwrap()
    }

    fn batch(&self, _root: &Instruction, local: i64) -> Vec<String> {
        self.proposals
            .borrow()
            .get(&local)
            .cloned()
            .unwrap_or_default()
    }

    /// The queued originals the stall watchdog would dispatch.
    fn stalled(&self) -> Vec<String> {
        self.store
            .interaction_stalled_queued(-1)
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// The first message (81), refused for quota before any work with
    /// `joined` in its prompt. Returns each joined message as it was
    /// stored before it joined.
    fn refused_batch(
        &self,
        joined: &[(i64, &str)],
    ) -> (Instruction, Vec<Instruction>, Vec<(String, Value)>) {
        let first = self.admit(81, "First message.");
        let joined: Vec<_> = joined.iter().map(|(u, t)| self.admit(*u, t)).collect();
        let before = joined.iter().map(|i| self.row(i)).collect();
        let local = self.begin(&first);
        assert_eq!(self.batch(&first, local), ids(&joined));
        assert!(self.expose(&first, local));
        self.refuse(&first, local);
        assert_eq!(self.read(&first).phase, Phase::Rejected);
        (first, joined, before)
    }

    /// The one quota continuation of `refused`, claimed after its reset.
    fn continuation(&self, refused: &Instruction) -> Instruction {
        self.pass_reset(refused);
        assert_eq!(self.due(), Some(refused.id.clone()));
        self.claim(refused).expect("the refusal is continued")
    }

    /// The refused original ran once, through its continuation, and is
    /// never continued again.
    fn continued_once(&self, refused: &Instruction, next: &Instruction) {
        assert_eq!(self.read(refused).phase, Phase::Rejected);
        assert_eq!(self.read(next).phase, Phase::Accepted);
        assert!(self.due().is_none() && self.claim(refused).is_none());
    }
}

fn ids<'a>(list: impl IntoIterator<Item = &'a Instruction>) -> Vec<String> {
    list.into_iter().map(|i| i.id.clone()).collect()
}

#[test]
fn antigravity_messages_queued_behind_a_turn_join_the_next_turn_together() {
    // 2026-12-19, #Antigravity: messages the human sent while an agy turn
    // ran were answered one turn each. Antigravity cannot be steered, so
    // the ones queued behind a turn join the next turn's prompt together,
    // in order, and each settles with that turn.
    let agy = Agy::new();
    let first = agy.admit(61, "First message.");
    let local = agy.begin(&first);
    let second = agy.admit(63, "Second message.");
    let third = agy.admit(65, "Third message.");
    let fourth = agy.admit(67, "/new");
    assert!(agy.expose(&first, local));
    agy.answer(&first, local);
    // The next turn takes the second message and the third one with it,
    // in order; a command still keeps a turn of its own.
    let next = agy.begin(&second);
    assert_eq!(agy.batch(&second, next), ids([&third]));
    assert!(agy.expose(&second, next));
    agy.answer(&second, next);
    let (second, third, fourth) = (agy.read(&second), agy.read(&third), agy.read(&fourth));
    assert_eq!(second.phase, Phase::Accepted);
    assert_eq!(
        third.phase,
        Phase::Accepted,
        "the third message joined the turn"
    );
    assert_eq!(third.local_turn, Some(next));
    assert_eq!(third.native_turn, second.native_turn);
    assert_eq!(fourth.phase, Phase::Queued);
    assert_eq!(fourth.local_turn, None);
    assert_eq!(
        ids(&agy.store.interaction_turn_inputs(next, 100).unwrap()),
        ids([&second, &third])
    );
}

#[test]
fn antigravity_batch_stays_within_its_budget_and_the_rest_is_the_next_turn() {
    let agy = Agy::new();
    let first = agy.admit(81, "First message.");
    let local = agy.begin(&first);
    let long = "x".repeat(3500);
    let queued: Vec<_> = (0..5).map(|n| agy.admit(83 + 2 * n, &long)).collect();
    assert!(agy.expose(&first, local));
    agy.answer(&first, local);
    // 4 × 3,500 bytes exceed the 12 KiB prompt: three go together, and
    // the last two stay queued, in order, for the turn after.
    let next = agy.begin(&queued[0]);
    assert_eq!(agy.batch(&queued[0], next), ids(&queued[1..3]));
    assert!(agy.expose(&queued[0], next));
    agy.answer(&queued[0], next);
    for i in &queued[..3] {
        assert_eq!(agy.read(i).phase, Phase::Accepted);
    }
    for i in &queued[3..] {
        assert_eq!(
            (agy.read(i).phase, agy.read(i).local_turn),
            (Phase::Queued, None)
        );
    }
    let after = agy.begin(&queued[3]);
    assert_eq!(agy.batch(&queued[3], after), ids([&queued[4]]));
}

#[test]
fn antigravity_refused_turn_returns_joined_messages_exactly_as_if_they_never_joined() {
    // Batching never reaches the quota recovery. A turn refused before any
    // work (or never submitted) rejects or retains only its root, as on
    // master; each message that joined it is stored again exactly as
    // before it joined, so recovery sees the queue master would have seen
    // and nothing is lost that master did not already lose.
    let agy = Agy::new();
    let (first, joined, before) =
        agy.refused_batch(&[(83, "Second message."), (85, "Third message.")]);
    for (joined, before) in joined.iter().zip(&before) {
        assert_eq!(&agy.row(joined), before, "as if it never joined");
    }
    // As on master, the later originals supersede the refused one: no
    // retry is due, and the queue goes on without waiting for the reset.
    agy.pass_reset(&first);
    assert!(agy.due().is_none() && agy.claim(&first).is_none());
    assert_eq!(agy.stalled(), ids([&joined[0]]));
    let next = agy.begin(&joined[0]);
    assert_eq!(agy.batch(&joined[0], next), ids([&joined[1]]));
    assert!(agy.expose(&joined[0], next));
    agy.answer(&joined[0], next);
    for joined in &joined {
        assert_eq!(agy.read(joined).phase, Phase::Accepted);
    }
    assert_eq!(agy.read(&first).phase, Phase::Rejected);
    // A turn whose prompt was never submitted returns its joined
    // message the same way.
    let root = agy.admit(87, "Fourth message.");
    let later = agy.admit(89, "Fifth message.");
    let stored = agy.row(&later);
    let local = agy.begin(&root);
    assert_eq!(agy.batch(&root, local), ids([&later]));
    agy.not_submitted(&root, local);
    assert_eq!(agy.read(&root).phase, Phase::RetainedUnsent);
    assert_eq!(agy.row(&later), stored);
}

// Review of #1772, round 2: the four cases of one update 85 sent while
// the first message's quota refusal waits for its reset, and a Stop
// released before the retry. Batching takes no part in any of them, so
// each settles as it does on master.

#[test]
fn antigravity_status_after_a_refusal_never_stalls_the_queue() {
    let agy = Agy::new();
    let (first, joined, _) = agy.refused_batch(&[(83, "Second message.")]);
    agy.handled_command(85, 7, "/status");
    let plain = agy.admit(87, "Another message.");
    agy.pass_reset(&first);
    // The queued originals supersede the refusal (as on master); nothing
    // holds the queue, and the next turn takes both messages together.
    assert!(agy.due().is_none() && agy.claim(&first).is_none());
    assert_eq!(agy.stalled(), ids([&joined[0]]));
    let next = agy.begin(&joined[0]);
    assert_eq!(agy.batch(&joined[0], next), ids([&plain]));
    assert!(agy.expose(&joined[0], next));
    agy.answer(&joined[0], next);
    assert_eq!(agy.read(&joined[0]).phase, Phase::Accepted);
    assert_eq!(agy.read(&plain).phase, Phase::Accepted);
    assert_eq!(agy.read(&first).phase, Phase::Rejected);
    assert!(agy.stalled().is_empty());
}

#[test]
fn antigravity_status_between_retry_begin_and_exposure_settles_as_on_master() {
    let agy = Agy::new();
    let (first, _, _) = agy.refused_batch(&[]);
    let next = agy.continuation(&first);
    let local = agy.begin(&next);
    assert!(agy.batch(&next, local).is_empty(), "a retry takes no batch");
    agy.handled_command(85, 7, "/status");
    // Master's supersession rule, unchanged: a newer update of the human
    // in the topic retires the one-shot retry before it is submitted.
    assert!(!agy.expose(&next, local));
    agy.not_submitted(&next, local);
    assert_eq!(agy.read(&next).phase, Phase::RetainedUnsent);
    assert_eq!(agy.read(&first).phase, Phase::Rejected);
    assert!(agy.due().is_none() && agy.claim(&first).is_none());
    assert!(agy.stalled().is_empty());
}

#[test]
fn antigravity_text_received_between_retry_begin_and_exposure_runs_once_after_it() {
    let agy = Agy::new();
    let (first, _, _) = agy.refused_batch(&[]);
    let next = agy.continuation(&first);
    let local = agy.begin(&next);
    agy.receive(85, 7, "One last thought.");
    // As on master, the human's new direction retires the unsent retry.
    assert!(!agy.expose(&next, local));
    agy.not_submitted(&next, local);
    assert_eq!(agy.read(&next).phase, Phase::RetainedUnsent);
    assert_eq!(agy.read(&first).phase, Phase::Rejected);
    assert!(agy.due().is_none() && agy.claim(&first).is_none());
    // The delayed text is admitted and runs once, on its own.
    let late = agy.admit(85, "One last thought.");
    assert_eq!(agy.stalled(), ids([&late]));
    let turn = agy.begin(&late);
    assert!(agy.batch(&late, turn).is_empty());
    assert!(agy.expose(&late, turn));
    agy.answer(&late, turn);
    assert_eq!(agy.read(&late).phase, Phase::Accepted);
    assert!(agy.stalled().is_empty());
}

#[test]
fn antigravity_status_in_another_topic_leaves_the_retry_alone() {
    let agy = Agy::new();
    let (first, _, _) = agy.refused_batch(&[]);
    let next = agy.continuation(&first);
    let local = agy.begin(&next);
    agy.handled_command(85, 8, "/status");
    assert!(agy.expose(&next, local));
    agy.answer(&next, local);
    agy.continued_once(&first, &next);
}

#[test]
fn antigravity_new_work_after_a_released_stop_runs_once_without_the_old_retry() {
    let agy = Agy::new();
    let (first, _, _) = agy.refused_batch(&[]);
    let before = agy.store.stop_admission_epoch(agy.key).unwrap();
    let (mut stop, fresh) = agy.store.stop_begin(100, "fixture-stop").unwrap();
    assert!(fresh && agy.store.stop_fenced(agy.key).unwrap());
    stop.phase = "released".into();
    agy.store.stop_save(&stop, "stopping").unwrap();
    assert!(!agy.store.stop_fenced(agy.key).unwrap());
    assert_ne!(before, agy.store.stop_admission_epoch(agy.key).unwrap());
    let fresh = agy.admit(87, "After the Stop.");
    agy.pass_reset(&first);
    assert!(agy.claim(&first).is_none(), "the old retry is not revived");
    assert_eq!(agy.stalled(), ids([&fresh]));
    agy.run(&fresh);
    assert_eq!(agy.read(&fresh).phase, Phase::Accepted);
    assert_eq!(agy.read(&first).phase, Phase::Rejected);
    assert!(agy.due().is_none() && agy.claim(&first).is_none());
    assert!(agy.stalled().is_empty());
}

#[test]
fn joined_messages_keep_their_order_and_each_its_own_header() {
    let agy = Agy::new();
    let first = agy.admit(61, "one");
    let (prompt, joined) = agy.propose(&first);
    assert_eq!((prompt.as_str(), joined.len()), ("one", 0));
    let second = agy.admit(63, "two");
    let third = agy.admit(65, "three");
    assert_eq!(
        agy.propose(&first),
        (
            format!(
                "one\n\n{AGY_JOINED_MESSAGE}\nFrom: Telegram\ntwo\n\n{AGY_JOINED_MESSAGE}\nFrom: Telegram\nthree"
            ),
            ids([&second, &third])
        )
    );
}

#[test]
fn antigravity_batch_budget_counts_the_rendered_prompt() {
    // The joined texts alone fit 12 KiB; with their headers they do not.
    let agy = Agy::new();
    let first = agy.admit(61, &"a".repeat(4000));
    let second = agy.admit(63, &"b".repeat(4100));
    agy.admit(65, &"c".repeat(4100));
    let (prompt, joined) = agy.propose(&first);
    assert_eq!(joined, ids([&second]));
    assert!(prompt.len() <= 12 * 1024);
}

#[test]
fn antigravity_restart_before_exposure_leaves_the_proposed_messages_in_the_queue() {
    // Review of #1772, round 3: a batch is only a proposed prompt until it is
    // exposed. The Gateway stops while A's turn is prepared; B and C were
    // proposed with it and D arrived after that selection.
    let agy = Agy::new();
    let a = agy.admit(61, "A.");
    let b = agy.admit(63, "B.");
    let c = agy.admit(65, "C.");
    let local = agy.begin(&a);
    assert_eq!(agy.batch(&a, local), ids([&b, &c]));
    let d = agy.admit(67, "D.");
    let agy = agy.restart();
    for i in [&b, &c, &d] {
        let i = agy.read(i);
        assert_eq!(
            (i.phase, i.local_turn),
            (Phase::Queued, None),
            "nothing to undo"
        );
    }
    assert_eq!(agy.stalled(), ids([&b]));
    // The next successful turn takes B with C and D together, once.
    let next = agy.begin(&b);
    assert_eq!(agy.batch(&b, next), ids([&c, &d]));
    assert!(agy.expose(&b, next));
    agy.answer(&b, next);
    for i in [&b, &c, &d] {
        let i = agy.read(i);
        assert_eq!((i.phase, i.local_turn), (Phase::Accepted, Some(next)));
    }
    assert!(agy.stalled().is_empty());
}

#[test]
fn antigravity_exposure_binds_exactly_the_proposed_messages() {
    let agy = Agy::new();
    let a = agy.admit(61, "A.");
    let b = agy.admit(63, "B.");
    let local = agy.begin(&a);
    // Nothing is bound while the turn is prepared.
    assert_eq!(agy.read(&b).local_turn, None);
    let c = agy.admit(65, "C, after the selection.");
    assert!(agy.expose(&a, local));
    agy.answer(&a, local);
    assert_eq!(agy.read(&b).phase, Phase::Accepted);
    let c = agy.read(&c);
    assert_eq!((c.phase, c.local_turn), (Phase::Queued, None));
    assert_eq!(agy.stalled(), ids([&c]));
}

/// A, B and C admitted; A's turn begins with B and C proposed, and the human
/// retires one of them (`input retire-unsent`) before the exposure.
fn proposal_with_a_retired_message(
    agy: &Agy,
    retire: usize,
) -> (Instruction, Vec<Instruction>, i64, (String, Value)) {
    let a = agy.admit(61, "A.");
    let rest = vec![agy.admit(63, "B."), agy.admit(65, "C.")];
    let before = agy.row(&a);
    let local = agy.begin(&a);
    assert_eq!(agy.batch(&a, local), ids(&rest));
    agy.store
        .original_owner_retire_unsent(&rest[retire].id, 100)
        .unwrap();
    (a, rest, local, before)
}

#[test]
fn antigravity_retired_proposed_message_cancels_only_the_proposal() {
    // Review of #1772, rounds 4 and 6: the stale prompt is not sent and the
    // retired message stays retired. A, still authorized and never exposed,
    // is restored as a joined message is, and the ordinary pass takes it
    // first with the surviving message, both accepted once.
    for retire in [0, 1] {
        let agy = Agy::new();
        let (a, rest, local, before) = proposal_with_a_retired_message(&agy, retire);
        let retired = agy.row(&rest[retire]);
        agy.proposal_changed(&a, local);
        assert_eq!(agy.row(&a), before, "restored exactly as it was before");
        agy.end_of_turn(&a);
        let survivor = &rest[1 - retire];
        assert_eq!(agy.stalled(), ids([&a]), "A is the oldest");
        let again = agy.begin(&a);
        assert_eq!(agy.batch(&a, again), ids([survivor]));
        assert!(agy.expose(&a, again));
        agy.answer(&a, again);
        for i in [&a, survivor] {
            let i = agy.read(i);
            assert_eq!((i.phase, i.local_turn), (Phase::Accepted, Some(again)));
        }
        assert_eq!(
            agy.row(&rest[retire]),
            retired,
            "the retired message stays retired"
        );
        assert!(agy.stalled().is_empty());
    }
}

#[test]
fn antigravity_stopped_root_of_a_changed_proposal_is_never_revived() {
    let agy = Agy::new();
    let (a, _, local, _) = proposal_with_a_retired_message(&agy, 1);
    agy.store.stop_begin(100, "fixture-stop").unwrap();
    assert!(!agy.expose(&a, local), "a Stop fences the root itself");
    agy.not_submitted(&a, local);
    agy.end_of_turn(&a);
    let a = agy.read(&a);
    assert_eq!(
        (a.phase, a.local_turn),
        (Phase::RetainedUnsent, Some(local))
    );
}

#[test]
fn antigravity_resident_recovery_selects_the_recorded_execution_root() {
    let agy = Agy::new();
    let a = agy.admit(61, "A.");
    let b = agy.admit(63, "B.");
    let local = agy.begin(&a);
    assert!(agy.expose(&a, local));
    assert_eq!(agy.read(&b).phase, Phase::Submitting);
    agy.store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE turns SET resident_attempt='attempt',resident_output_cursor=0,
             execution_body=coalesce(execution_body,?2) WHERE id=?1",
            params![local, agy.owner.to_string()],
        )
        .unwrap();
    let recoveries = agy.store.resident_recoveries().unwrap();
    assert_eq!(
        recoveries
            .iter()
            .map(|r| r.instruction.id.clone())
            .collect::<Vec<_>>(),
        ids([&a])
    );
}

/// A and B exposed together as one resident attempt; the Gateway restarts and
/// its successor adopts the attempt's one recorded root.
fn adopted_resident_batch() -> (Agy, Instruction, Instruction, i64) {
    let agy = Agy::new();
    let a = agy.admit(61, "A.");
    let b = agy.admit(63, "B.");
    let local = agy.begin(&a);
    assert!(agy.expose(&a, local));
    agy.store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE turns SET resident_attempt='attempt',resident_output_cursor=0,
             execution_body=coalesce(execution_body,?2) WHERE id=?1",
            params![local, agy.owner.to_string()],
        )
        .unwrap();
    let agy = agy.restart();
    let recoveries = agy.store.resident_recoveries().unwrap();
    assert_eq!(
        recoveries
            .iter()
            .map(|r| r.instruction.id.clone())
            .collect::<Vec<_>>(),
        ids([&a])
    );
    assert!(
        agy.store
            .adopt_resident_recovery(&recoveries[0], &[], &[])
            .unwrap()
    );
    (agy, a, b, local)
}

fn writer(agy: &Agy, i: &Instruction) -> Option<String> {
    agy.store
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT instance_id FROM interaction_instructions WHERE id=?1",
            [&i.id],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn antigravity_adoption_moves_the_joined_messages_with_their_root() {
    // Review of #1772, round 4: one collector owns the resident attempt and
    // every message submitted in it.
    let (agy, a, b, local) = adopted_resident_batch();
    let current = Some(agy.store.instance_id.clone());
    assert_eq!(
        (writer(&agy, &a), writer(&agy, &b)),
        (current.clone(), current.clone())
    );
    // Refused before any work: B returns to the queue owned by the
    // collector, and its next turn records its receipt and may start a
    // controller operation of its own.
    agy.refuse(&a, local);
    let b = agy.read(&b);
    assert_eq!((b.phase, b.local_turn), (Phase::Queued, None));
    assert_eq!(writer(&agy, &b), current);
    let next = agy.begin(&b);
    assert!(agy.expose(&b, next));
    let b = agy.read(&b);
    assert!(
        agy.store
            .record_routed_input_acceptance(&b, next, AGY_NATIVE, None, None)
            .unwrap()
    );
    assert!(agy.read(&b).native_input_accepted);
    // An agy CLI turn records its native scope at preparation.
    agy.store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE turns SET execution_native_scope='agy-cli/fixture' WHERE id=?1",
            [next],
        )
        .unwrap();
    let target = SessionKey::new(100, Some(9));
    agy.store
        .ensure_session(target, 100, &super::super::tests::defaults())
        .unwrap();
    agy.store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET codex_thread_id='native-9' WHERE chat_id=100 AND thread_id=9",
            [],
        )
        .unwrap();
    agy.store
        .interaction_session_request_scoped(
            agy.key,
            100,
            AGY_NATIVE,
            &b.id,
            &b.id,
            "fixture",
            target,
            "A scoped request.",
            &Default::default(),
            Some(next),
            None,
            Some(false),
            None,
            false,
        )
        .expect("B is the current accepted parent");
    agy.answer(&b, next);
    assert_eq!(agy.read(&b).phase, Phase::Accepted);
}

#[test]
fn antigravity_adopted_batch_settles_with_its_root_without_replay() {
    for (outcome, phase) in [
        (
            json!({"phase":"completed","sessionId":AGY_NATIVE,"text":"Answer.",
            "terminalObserved":true,"workObserved":true}),
            Phase::Accepted,
        ),
        (
            json!({"phase":"interrupted","sessionId":AGY_NATIVE}),
            Phase::Cancelled,
        ),
        (
            json!({"phase":"uncertain","sessionId":AGY_NATIVE}),
            Phase::Uncertain,
        ),
    ] {
        let (agy, a, b, local) = adopted_resident_batch();
        agy.finish(&a, local, outcome.clone());
        assert_eq!(agy.read(&a).phase, phase, "{outcome}");
        let b = agy.read(&b);
        assert_eq!((b.phase, b.local_turn), (phase, Some(local)), "{outcome}");
        assert!(agy.stalled().is_empty(), "nothing is replayed: {outcome}");
    }
}

/// A and B admitted; A's turn begins with B proposed, the human retires B
/// before the exposure, and the changed proposal is refused unsent.
fn changed_proposal(agy: &Agy) -> (Instruction, i64) {
    let a = agy.admit(61, "A.");
    let b = agy.admit(63, "B.");
    let local = agy.begin(&a);
    assert_eq!(agy.batch(&a, local), ids([&b]));
    agy.store.original_owner_retire_unsent(&b.id, 100).unwrap();
    agy.proposal_changed(&a, local);
    (a, local)
}

/// The end of the attempt (`finish_execution`): A was returned unexposed and
/// stays queued for the ordinary pass.
fn attempt_cleanup(agy: &Agy, a: &Instruction) {
    agy.end_of_turn(a);
}

/// The ordinary admission check refuses the old-generation A, which retires
/// that attempt alone.
fn refused_dispatch(agy: &Agy, a: &Instruction) {
    agy.store.interaction_unfinished(&a.id, 100).unwrap();
    let a = agy.read(a);
    assert_eq!(
        a.phase,
        Phase::RetainedUnsent,
        "a refused stale A is retired"
    );
}

/// D, E, F and G, sent in the new conversation, each 3,500 bytes: D takes E
/// and F within the budget, and G is the next turn. A is never exposed.
fn new_work_runs_after(agy: &Agy, a: &Instruction) {
    let long = "x".repeat(3500);
    let work: Vec<_> = [71, 73, 75, 77]
        .into_iter()
        .map(|update| agy.admit(update, &long))
        .collect();
    assert_eq!(agy.stalled(), ids([&work[0]]));
    let turn = agy.begin(&work[0]);
    assert_eq!(agy.batch(&work[0], turn), ids(&work[1..3]));
    assert!(agy.expose(&work[0], turn));
    agy.answer(&work[0], turn);
    assert_eq!(agy.stalled(), ids([&work[3]]));
    agy.run(&work[3]);
    for i in &work {
        assert_eq!(agy.read(i).phase, Phase::Accepted);
    }
    let a = agy.read(a);
    assert_eq!((a.phase, a.local_turn), (Phase::RetainedUnsent, None));
    assert!(!a.native_input_accepted, "A was never exposed");
    assert!(agy.stalled().is_empty());
}

#[test]
fn antigravity_reset_before_the_solo_retry_is_offered_retires_the_stale_attempt() {
    // Review of #1772, round 5: /new before finish_execution offers A again.
    let agy = Agy::new();
    let (a, _) = changed_proposal(&agy);
    assert!(
        agy.store
            .clear_idle_portable_conversation(agy.key, 100)
            .unwrap()
    );
    attempt_cleanup(&agy, &a);
    assert!(
        !agy.store
            .interaction_target_execution_allowed(&agy.read(&a))
            .unwrap()
    );
    refused_dispatch(&agy, &a);
    new_work_runs_after(&agy, &a);
}

#[test]
fn antigravity_reset_after_the_solo_retry_is_queued_retires_the_stale_attempt() {
    // /new after the solo retry reached the worker queue, before its dispatch.
    let agy = Agy::new();
    let (a, _) = changed_proposal(&agy);
    attempt_cleanup(&agy, &a);
    assert_eq!(agy.read(&a).phase, Phase::Queued, "kept for its solo retry");
    assert!(
        agy.store
            .clear_idle_portable_conversation(agy.key, 100)
            .unwrap()
    );
    assert!(
        !agy.store
            .interaction_target_execution_allowed(&agy.read(&a))
            .unwrap()
    );
    refused_dispatch(&agy, &a);
    new_work_runs_after(&agy, &a);
}

#[test]
fn antigravity_stop_and_release_retire_the_stale_solo_retry() {
    let agy = Agy::new();
    let (a, _) = changed_proposal(&agy);
    attempt_cleanup(&agy, &a);
    let (mut stop, _) = agy.store.stop_begin(100, "fixture-stop").unwrap();
    stop.phase = "released".into();
    agy.store.stop_save(&stop, "stopping").unwrap();
    assert_ne!(
        agy.read(&a).admission_epoch.as_deref(),
        Some(agy.store.stop_admission_epoch(agy.key).unwrap().as_str())
    );
    refused_dispatch(&agy, &a);
    new_work_runs_after(&agy, &a);
}

/// The agy CLI turn `local` records its native scope at preparation, and
/// topic 9 is a native session a request can address.
fn controller_turn(agy: &Agy, local: i64) {
    agy.store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE turns SET execution_native_scope='agy-cli/fixture' WHERE id=?1",
            [local],
        )
        .unwrap();
    agy.store
        .ensure_session(
            SessionKey::new(100, Some(9)),
            100,
            &super::super::tests::defaults(),
        )
        .unwrap();
    agy.store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET codex_thread_id='native-9' WHERE chat_id=100 AND thread_id=9",
            [],
        )
        .unwrap();
}

/// One session request of `root`'s turn `local`, attributed to `parent`.
fn scoped_request(
    agy: &Agy,
    root: &Instruction,
    parent: &Instruction,
    local: i64,
    client: &str,
) -> Result<super::super::session_requests::SessionRequest> {
    agy.store
        .interaction_session_request_scoped(
            agy.key,
            100,
            AGY_NATIVE,
            &root.id,
            &parent.id,
            client,
            SessionKey::new(100, Some(9)),
            "A scoped request.",
            &Default::default(),
            Some(local),
            None,
            Some(false),
            None,
            false,
        )
        .map(|(request, _, _)| request)
}

/// What the controller of `root`'s turn `local` lists as its inputs.
fn controller_inputs(agy: &Agy, root: &Instruction, local: i64) -> Vec<String> {
    ids(&agy
        .store
        .routed_portable_controller_inputs(agy.key, 100, AGY_NATIVE, &root.id, local)
        .unwrap())
}

fn accept_input(agy: &Agy, root: &Instruction, local: i64) {
    let root = agy.read(root);
    assert!(
        agy.store
            .record_routed_input_acceptance(&root, local, AGY_NATIVE, None, None)
            .unwrap()
    );
}

#[test]
fn antigravity_message_alone_is_the_parent_of_its_own_request() {
    // Review of #1772, round 7: B in a turn of its own.
    let agy = Agy::new();
    let b = agy.admit(63, "B.");
    let local = agy.begin(&b);
    assert!(agy.expose(&b, local));
    controller_turn(&agy, local);
    accept_input(&agy, &b, local);
    assert_eq!(controller_inputs(&agy, &b, local), ids([&b]));
    let request = scoped_request(&agy, &b, &b, local, "alone").expect("B is its turn's parent");
    assert_eq!(
        (request.parent_instruction, request.caller_turn),
        (b.id.clone(), b.id.clone())
    );
}

/// A's turn begins with B proposed to join it.
fn joined_turn() -> (Agy, Instruction, Instruction, i64) {
    let agy = Agy::new();
    let a = agy.admit(61, "A.");
    let b = agy.admit(63, "B.");
    let local = agy.begin(&a);
    (agy, a, b, local)
}

/// A and B exposed together; the agy CLI records the turn's scope.
fn expose_joined(agy: &Agy, a: &Instruction, local: i64) {
    assert!(agy.expose(a, local));
    controller_turn(agy, local);
}

#[test]
fn antigravity_joined_message_is_the_parent_of_its_own_request() {
    // Review of #1772, round 7: B joined A's turn keeps its own authority
    // once the native input took it, and A never stands in for it.
    let (agy, a, b, local) = joined_turn();
    // Only proposed: B is no member of the turn yet.
    controller_turn(&agy, local);
    assert!(scoped_request(&agy, &a, &b, local, "proposed").is_err());
    expose_joined(&agy, &a, local);
    // Submitted, not yet accepted by the native input.
    assert!(controller_inputs(&agy, &a, local).is_empty());
    assert!(scoped_request(&agy, &a, &b, local, "submitted").is_err());
    accept_input(&agy, &a, local);
    assert_eq!(controller_inputs(&agy, &a, local), ids([&a, &b]));
    let request = scoped_request(&agy, &a, &b, local, "joined").expect("B is a current member");
    assert_eq!(
        (request.parent_instruction, request.caller_turn),
        (b.id.clone(), a.id.clone())
    );
}

#[test]
fn antigravity_only_a_current_accepted_member_of_the_execution_is_a_parent() {
    // Unaccepted, stale, other-turn, other-writer and other-binding inputs
    // are neither listed nor admitted; the root stays the only parent.
    for (case, change) in [
        (
            "unaccepted",
            "doc=json_set(doc,'$.native_input_accepted',json('false'))",
        ),
        ("stale", "doc=json_set(doc,'$.admission_epoch','stale')"),
        (
            "other-turn",
            "doc=json_set(doc,'$.local_turn',json_extract(doc,'$.local_turn')+1000)",
        ),
        ("other-writer", "instance_id='other-writer'"),
        (
            "other-binding",
            "doc=json_set(doc,'$.native_thread','other-native')",
        ),
    ] {
        let (agy, a, b, local) = joined_turn();
        expose_joined(&agy, &a, local);
        accept_input(&agy, &a, local);
        agy.store
            .conn
            .lock()
            .unwrap()
            .execute(
                &format!("UPDATE interaction_instructions SET {change} WHERE id=?1"),
                [&b.id],
            )
            .unwrap();
        assert_eq!(controller_inputs(&agy, &a, local), ids([&a]), "{case}");
        assert!(scoped_request(&agy, &a, &b, local, case).is_err(), "{case}");
        let request = scoped_request(&agy, &a, &a, local, "root").expect("A stays its parent");
        assert_eq!(request.parent_instruction, a.id, "{case}");
    }
}

/// The returns reserved for turn `local`'s answer: the request IDs each
/// stored delivery is associated with, sorted.
fn returns(agy: &Agy, local: i64) -> Vec<Vec<String>> {
    let conn = agy.store.conn.lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT d.id FROM interaction_deliveries d
             JOIN interaction_results r ON r.id=d.result_id
             WHERE r.local_turn=?1 ORDER BY d.id",
        )
        .unwrap();
    let deliveries: Vec<String> = stmt
        .query_map([local], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    deliveries
        .iter()
        .map(|id| {
            let mut requests: Vec<String> = conn
                .prepare(
                    "SELECT request_id FROM interaction_delivery_requests WHERE delivery_id=?1",
                )
                .unwrap()
                .query_map([id], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            requests.sort();
            requests
        })
        .collect()
}

/// `root`'s turn answers, declaring the requests of `covered` addressed and
/// complete and `deferred` unaddressed (no declaration when `None`).
fn answer_covering(
    agy: &Agy,
    root: &Instruction,
    local: i64,
    declared: Option<(&[&Instruction], &[&Instruction])>,
) {
    let mut text = "Answer.".to_owned();
    if let Some((covered, deferred)) = declared {
        let requests: Vec<String> = covered.iter().flat_map(|i| i.requests.clone()).collect();
        text.push_str(&format!(
            "\n<daimon-result>{}</daimon-result>",
            json!({"requests":requests,"covered":ids(covered.iter().copied()),
                "completed":requests,"deferred":ids(deferred.iter().copied())})
        ));
    }
    agy.finish(
        root,
        local,
        json!({"phase":"completed","sessionId":AGY_NATIVE,"text":text,
            "terminalObserved":true,"workObserved":true}),
    );
}

fn requests_of(inputs: &[&Instruction]) -> Vec<String> {
    let mut requests: Vec<String> = inputs.iter().flat_map(|i| i.requests.clone()).collect();
    requests.sort();
    requests
}

#[test]
fn antigravity_answer_for_a_message_alone_returns_to_it_once() {
    // Review of #1772, round 8.
    let agy = Agy::new();
    let b = agy.admit(63, "B.");
    let local = agy.begin(&b);
    assert!(agy.expose(&b, local));
    accept_input(&agy, &b, local);
    answer_covering(&agy, &b, local, Some((&[&b], &[])));
    assert_eq!(returns(&agy, local), vec![requests_of(&[&b])]);
}

#[test]
fn antigravity_answer_returns_to_each_joined_message_it_covers() {
    // Review of #1772, round 8: the joined messages are accepted with their
    // root before the answer's returns are reserved, once.
    type Case = fn(
        &Instruction,
        &Instruction,
    ) -> (
        Option<(Vec<Instruction>, Vec<Instruction>)>,
        Vec<Instruction>,
    );
    let cases: [(&str, Case); 5] = [
        ("plain answer", |a, _| (None, vec![a.clone()])),
        ("covers A", |a, _| {
            (Some((vec![a.clone()], vec![])), vec![a.clone()])
        }),
        ("covers both", |a, b| {
            (
                Some((vec![a.clone(), b.clone()], vec![])),
                vec![a.clone(), b.clone()],
            )
        }),
        ("covers B", |_, b| {
            (Some((vec![b.clone()], vec![])), vec![b.clone()])
        }),
        ("covers B, defers A", |a, b| {
            (Some((vec![b.clone()], vec![a.clone()])), vec![b.clone()])
        }),
    ];
    for (case, select) in cases {
        let agy = Agy::new();
        let a = agy.admit(61, "A.");
        let b = agy.admit(63, "B.");
        let local = agy.begin(&a);
        // C arrives after the selection: it is not in this turn.
        let c = agy.admit(65, "C.");
        assert!(agy.expose(&a, local));
        accept_input(&agy, &a, local);
        let (declared, expected) = select(&a, &b);
        let declared = declared.as_ref().map(|(covered, deferred)| {
            (
                covered.iter().collect::<Vec<_>>(),
                deferred.iter().collect::<Vec<_>>(),
            )
        });
        answer_covering(
            &agy,
            &a,
            local,
            declared
                .as_ref()
                .map(|(covered, deferred)| (covered.as_slice(), deferred.as_slice())),
        );
        assert_eq!(
            returns(&agy, local),
            vec![requests_of(&expected.iter().collect::<Vec<_>>())],
            "{case}: one delivery, bound to each covered request"
        );
        assert_eq!(
            (agy.read(&a).phase, agy.read(&b).phase),
            (Phase::Accepted, Phase::Accepted),
            "{case}"
        );
        let c = agy.read(&c);
        assert_eq!(
            (c.phase, c.local_turn),
            (Phase::Queued, None),
            "{case}: C waits"
        );
    }
}

#[test]
fn antigravity_answer_naming_a_late_message_does_not_return_to_it() {
    // C arrived after the selection; an answer that names it anyway returns
    // only to the messages of its turn.
    let agy = Agy::new();
    let a = agy.admit(61, "A.");
    let b = agy.admit(63, "B.");
    let local = agy.begin(&a);
    let c = agy.admit(65, "C.");
    assert!(agy.expose(&a, local));
    accept_input(&agy, &a, local);
    answer_covering(&agy, &a, local, Some((&[&a, &b, &c], &[])));
    assert_eq!(returns(&agy, local), vec![requests_of(&[&a, &b])]);
    let c = agy.read(&c);
    assert_eq!((c.phase, c.local_turn), (Phase::Queued, None));
}
