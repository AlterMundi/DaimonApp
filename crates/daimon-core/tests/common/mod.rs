//! A simulated adapter driving the core in process, deterministically.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::Path;

use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Capabilities, ContractVersion, Descriptor, IdentityCheck,
    InterruptSupport, NativeGoal, RecoveredTurn, Request, TurnInput,
};
use daimon_core::engine::{Incoming, NewConversation, PauseRow};
use daimon_core::ids::{
    ConversationId, HarnessName, HumanId, Order, OriginalId, RequestId, SessionId, Timestamp,
    TurnId,
};
use daimon_core::model::{
    Audience, Author, EarlyStop, Embodiment, InputKind, ResultPart, ReturnAddress, Surface,
    TurnResult,
};
use daimon_core::observe::{Observation, OriginalView};
use daimon_core::{Core, CoreConfig, Effect, Store};

pub struct Sim {
    pub core: Core,
    pub now: u64,
    pub sent: Vec<(SessionId, Request)>,
    pub ended: Vec<SessionId>,
    /// The number of the last Stop each worker was asked for.
    pub halts: BTreeMap<SessionId, u64>,
    pub started: Vec<(SessionId, HarnessName)>,
    /// The seed of every `open` the worker took, in order.
    pub seeds: Vec<(SessionId, Option<String>)>,
    /// The native session every `open` the worker took asked to resume.
    pub resumed: Vec<(SessionId, Option<String>)>,
    pub caps: BTreeMap<SessionId, Capabilities>,
    pub default_caps: Capabilities,
    pub version: String,
    /// The contract its adapters declare.
    pub contract: ContractVersion,
    pub seq: u32,
    /// Conditions of waiting goals handed to the host, for the test to answer.
    pub watches: Vec<(ConversationId, u64, daimon_core::engine::Watch)>,
    /// Checks the core cancelled.
    pub unwatched: Vec<u64>,
    /// Looks at a project's guide the host was asked for and did not answer.
    pub looks: Vec<(u64, String, Vec<String>)>,
    /// Leaves them so (else the configured source answers at once).
    pub hold_looks: bool,
    /// Reads of the record the host was asked for and did not answer.
    pub reads: Vec<(SessionId, RequestId, Box<daimon_core::history::Recall>)>,
    /// Leaves them so, until [`Self::read_now`].
    pub hold_reads: bool,
    /// How long each conversation stood paused, as the store of its host says.
    pub paused: std::sync::Arc<std::sync::Mutex<Vec<(ConversationId, u64, u64)>>>,
}

pub fn caps() -> Capabilities {
    Capabilities {
        part_audiences: true,
        resume: true,
        steer: true,
        interrupt: Some(InterruptSupport::Native),
        acceptance_receipt: true,
        controller_tools: true,
        native_goal: Some(NativeGoal {
            set: true,
            clear: true,
            pause: false,
        }),
        ..Capabilities::default()
    }
}

pub fn config() -> CoreConfig {
    CoreConfig {
        turn_deadline_ms: 10_000,
        interrupt_grace_ms: 1_000,
        retry_backoff_ms: 500,
        consultation_deadline_ms: 60_000,
        ..CoreConfig::default()
    }
}

pub fn human() -> Author {
    Author::Human {
        id: HumanId::new("100"),
    }
}

pub fn c(id: &str) -> ConversationId {
    ConversationId::new(id)
}

impl Sim {
    pub fn new() -> Self {
        Self::with(config(), Store::memory().unwrap(), caps())
    }

    pub fn with(config: CoreConfig, store: Store, caps: Capabilities) -> Self {
        let core = Core::open(store, config, Timestamp(1_000)).unwrap();
        let mut sim = Self {
            core,
            now: 1_000,
            sent: Vec::new(),
            ended: Vec::new(),
            halts: BTreeMap::new(),
            started: Vec::new(),
            seeds: Vec::new(),
            resumed: Vec::new(),
            caps: BTreeMap::new(),
            default_caps: caps,
            version: "v1".into(),
            contract: CONTRACT_VERSION,
            seq: 0,
            watches: Vec::new(),
            unwatched: Vec::new(),
            looks: Vec::new(),
            hold_looks: false,
            reads: Vec::new(),
            hold_reads: false,
            paused: std::sync::Arc::default(),
        };
        sim.drain();
        sim
    }

    pub fn reopen(path: &Path, config: CoreConfig, caps: Capabilities, now: u64) -> Self {
        let core = Core::open(Store::open(path).unwrap(), config, Timestamp(now)).unwrap();
        let mut sim = Self {
            core,
            now,
            sent: Vec::new(),
            ended: Vec::new(),
            halts: BTreeMap::new(),
            started: Vec::new(),
            seeds: Vec::new(),
            resumed: Vec::new(),
            caps: BTreeMap::new(),
            default_caps: caps,
            version: "v1".into(),
            contract: CONTRACT_VERSION,
            // Never the keys of an earlier run: time moves faster than them.
            seq: u32::try_from(now).unwrap(),
            watches: Vec::new(),
            unwatched: Vec::new(),
            looks: Vec::new(),
            hold_looks: false,
            reads: Vec::new(),
            hold_reads: false,
            paused: std::sync::Arc::default(),
        };
        sim.drain();
        sim
    }

    /// The reads that were held end now.
    pub fn read_now(&mut self) {
        for (session, call, recall) in std::mem::take(&mut self.reads) {
            self.core.recalled(&session, call, recall.run());
        }
        self.drain();
    }

    pub fn t(&mut self) -> Timestamp {
        self.listens(10);
        Timestamp(self.now)
    }

    /// Time goes by, and the core is told that its host listened meanwhile.
    fn listens(&mut self, ms: u64) {
        self.now += ms;
        self.core
            .host_listened(std::time::Duration::from_millis(ms));
    }

    pub fn advance(&mut self, ms: u64) {
        self.listens(ms);
        self.core.tick(Timestamp(self.now)).unwrap();
        self.drain();
    }

    pub fn drain(&mut self) {
        let mut effects = std::collections::VecDeque::from(self.core.take_effects());
        while let Some(e) = effects.pop_front() {
            match e {
                Effect::Start { session, harness } => self.started.push((session, harness)),
                Effect::Send { session, request } => {
                    if let Request::Halt { order, on: true } = request {
                        self.halts.insert(session.clone(), order);
                    }
                    self.sent.push((session, request));
                }
                Effect::End { session, .. } => self.ended.push(session),
                Effect::Watch {
                    conversation,
                    check,
                    watch,
                } => self.watches.push((conversation, check, watch)),
                Effect::Recall {
                    session,
                    call,
                    recall,
                } if self.hold_reads => self.reads.push((session, call, recall)),
                Effect::Recall {
                    session,
                    call,
                    recall,
                } => {
                    self.core.recalled(&session, call, recall.run());
                    effects.extend(self.core.take_effects());
                }
                Effect::Unwatch { check } => self.unwatched.push(check),
                Effect::Look {
                    look,
                    project,
                    since,
                    ..
                } => self.looks.push((look, project, since)),
            }
        }
        if !self.hold_looks {
            self.look();
        }
    }

    /// The host's looks at the guides, answered now.
    pub fn look(&mut self) {
        while !self.looks.is_empty() {
            let (look, project, since) = self.looks.remove(0);
            let source = self.core.config().projects.clone();
            let found = source.expect("a source").look(&project, &since);
            let t = self.t();
            self.core.looked(t, look, &found).unwrap();
            self.drain();
        }
    }

    /// Creates a conversation served by `harness`, with its worker up and open.
    pub fn conversation(&mut self, id: &str, harness: &str) -> SessionId {
        self.conversation_as(id, harness, false)
    }

    pub fn conversation_as(&mut self, id: &str, harness: &str, arbiter: bool) -> SessionId {
        let t = self.t();
        self.core
            .create_conversation(
                t,
                NewConversation {
                    id: c(id),
                    owner: "test".into(),
                    participants: vec![HumanId::new("100")],
                    workspace: format!("/w/{id}"),
                    embodiment: Embodiment {
                        being: "b".into(),
                        embodiment: "e".into(),
                    },
                    arbiter,
                },
            )
            .unwrap();
        // Its host lives on Telegram, as an entry configures it.
        self.core
            .set_home_surface(t, &c(id), Surface::Telegram)
            .unwrap();
        let t = self.t();
        let sid = self
            .core
            .select_harness(t, &c(id), HarnessName::new(harness), Some(human()), None)
            .unwrap();
        self.drain();
        self.boot(&sid);
        sid
    }

    /// The worker of a session announces itself and opens.
    pub fn boot(&mut self, sid: &SessionId) {
        self.boot_with(sid, Vec::new());
    }

    /// The same, with what the last process's worker left.
    pub fn boot_with(&mut self, sid: &SessionId, recovered: Vec<RecoveredTurn>) {
        self.describe(sid);
        if self.take_open(sid) {
            self.event(
                sid,
                AdapterEvent::Opened {
                    native_session: format!("native-{sid}"),
                    identity: IdentityCheck::Attestation {
                        identity: "b@e".into(),
                    },
                    recovered,
                },
            );
        }
    }

    /// Its worker is up, and is asked to open the session.
    pub fn describe(&mut self, sid: &SessionId) {
        let caps = self
            .caps
            .get(sid)
            .cloned()
            .unwrap_or_else(|| self.default_caps.clone());
        let harness = self
            .obs()
            .conversations
            .into_iter()
            .find(|c| c.session.as_ref() == Some(sid))
            .and_then(|c| c.harness)
            .or_else(|| {
                let started = self.started.iter().rev().find(|(s, _)| s == sid);
                started.map(|(_, h)| h.0.clone())
            })
            .unwrap_or_default();
        self.event(
            sid,
            AdapterEvent::Descriptor {
                descriptor: Descriptor {
                    contract: self.contract,
                    harness,
                    version: self.version.clone(),
                    profile: "sim".into(),
                    capabilities: caps,
                },
            },
        );
    }

    pub fn take_open(&mut self, sid: &SessionId) -> bool {
        let pos = self
            .sent
            .iter()
            .position(|(s, r)| s == sid && matches!(r, Request::Open { .. }));
        let Some((
            _,
            Request::Open {
                seed,
                native_session,
                ..
            },
        )) = pos.map(|p| self.sent.remove(p))
        else {
            return false;
        };
        self.seeds.push((sid.clone(), seed));
        self.resumed.push((sid.clone(), native_session));
        true
    }

    pub fn event(&mut self, sid: &SessionId, event: AdapterEvent) {
        let t = self.t();
        self.core.on_adapter(t, sid, event).unwrap();
        self.drain();
    }

    pub fn exit(&mut self, sid: &SessionId) {
        let t = self.t();
        self.core.on_adapter_exit(t, sid).unwrap();
        self.drain();
    }

    pub fn say(&mut self, conv: &str, text: &str) -> OriginalId {
        self.say_as(
            conv,
            text,
            Surface::Telegram,
            InputKind::Text,
            human(),
            Audience::Everyone,
        )
    }

    pub fn say_as(
        &mut self,
        conv: &str,
        text: &str,
        surface: Surface,
        kind: InputKind,
        author: Author,
        audience: Audience,
    ) -> OriginalId {
        self.say_woken(
            conv,
            text,
            surface,
            kind,
            author,
            audience,
            daimon_core::model::WakeClass::Evidence,
        )
    }

    /// The pause of everything of this order stands here, from now.
    pub fn pause(&mut self, conv: &str, order: Order, until: Timestamp) {
        let since = self.t();
        self.out_of_pause(conv);
        self.paused
            .lock()
            .unwrap()
            .push((c(conv), since.0, until.0));
        let all = self.paused.clone();
        self.core.ask_paused(Box::new(move |id, from, to| {
            let all = all.lock().unwrap();
            let here = all.iter().filter(|(c, ..)| c == id);
            let stood = here.map(|(_, a, b)| to.0.min(*b).saturating_sub(from.0.max(*a)));
            Some(stood.sum())
        }));
        let row = PauseRow {
            order,
            since,
            until,
        };
        self.core.set_pause(since, &c(conv), Some(row)).unwrap();
        self.drain();
    }

    /// Its clocks run again from now.
    pub fn out_of_pause(&mut self, conv: &str) {
        for (id, _, until) in self.paused.lock().unwrap().iter_mut() {
            if *id == c(conv) {
                *until = self.now.min(*until);
            }
        }
    }

    /// The person's message, as Telegram dates it; it is received now.
    pub fn say_sent(&mut self, conv: &str, text: &str, at: Timestamp) -> OriginalId {
        self.seq += 1;
        self.say_update(conv, text, at, self.seq.into())
    }

    /// The same, that the door took at `at` and gives only now.
    pub fn say_taken(&mut self, conv: &str, text: &str, at: Timestamp) -> OriginalId {
        self.seq += 1;
        let n = self.seq.into();
        let update = serde_json::json!({"update_id": n, "message": {"date": at.0 / 1_000}});
        let mut envelope = daimon_core::model::SurfaceEnvelope::telegram(&update);
        envelope.taken_at = Some(at);
        self.say_with(conv, text, n, envelope)
    }

    /// The same, of this update.
    pub fn say_update(&mut self, conv: &str, text: &str, at: Timestamp, n: u64) -> OriginalId {
        let update = serde_json::json!({"update_id": n, "message": {"date": at.0 / 1_000}});
        let envelope = daimon_core::model::SurfaceEnvelope::telegram(&update);
        self.say_with(conv, text, n, envelope)
    }

    fn say_with(
        &mut self,
        conv: &str,
        text: &str,
        n: u64,
        envelope: daimon_core::model::SurfaceEnvelope,
    ) -> OriginalId {
        let t = self.t();
        let received = self.core.receive(
            t,
            Incoming {
                conversation: c(conv),
                author: human(),
                surface: Surface::Telegram,
                kind: InputKind::Text,
                text: text.into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: conv.into(),
                    message: Some(format!("m{n}")),
                },
                audience: Audience::Everyone,
                dedup: Some(format!("tg:{n}")),
                envelope: Some(envelope),
                wake: daimon_core::model::WakeClass::Evidence,
            },
        );
        self.drain();
        received.unwrap().original
    }

    /// A module's routine attention (#1823): a heartbeat, a report digest.
    pub fn routine(&mut self, conv: &str, text: &str) -> OriginalId {
        self.say_woken(
            conv,
            text,
            Surface::Internal,
            InputKind::Text,
            Author::Module {
                name: "attention".into(),
            },
            Audience::Everyone,
            daimon_core::model::WakeClass::Routine,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn say_woken(
        &mut self,
        conv: &str,
        text: &str,
        surface: Surface,
        kind: InputKind,
        author: Author,
        audience: Audience,
        wake: daimon_core::model::WakeClass,
    ) -> OriginalId {
        self.seq += 1;
        let t = self.t();
        let r = self
            .core
            .receive(
                t,
                Incoming {
                    conversation: c(conv),
                    author,
                    surface,
                    kind,
                    text: text.into(),
                    attachments: Vec::new(),
                    return_address: ReturnAddress {
                        surface,
                        conversation: format!("{conv}@{surface:?}"),
                        message: Some(format!("m{}", self.seq)),
                    },
                    audience,
                    dedup: Some(format!("u{}", self.seq)),
                    envelope: None,
                    wake,
                },
            )
            .unwrap();
        self.drain();
        r.original
    }

    /// What a microphone heard, as the entry receives it (#2189).
    pub fn hear(&mut self, conv: &str, text: &str) -> OriginalId {
        self.hear_in("kitchen", conv, text)
    }

    /// The same, by the microphone of another place.
    pub fn hear_in(&mut self, place: &str, conv: &str, text: &str) -> OriginalId {
        self.heard(place, conv, text, &serde_json::Value::Null)
    }

    /// The same, where its door counts it, and past its cap or not.
    pub fn hear_counted(&mut self, conv: &str, text: &str, past: bool) -> OriginalId {
        let cap = serde_json::json!({"hour": 30, "day": 200, "past": past});
        self.heard("kitchen", conv, text, &cap)
    }

    fn heard(
        &mut self,
        place: &str,
        conv: &str,
        text: &str,
        cap: &serde_json::Value,
    ) -> OriginalId {
        self.seq += 1;
        let t = self.t();
        let heard = serde_json::json!({"chat_type": null, "raw": null, "heard": {"place": place,
            "microphone": "table", "at": 1_798_000_000_000_u64, "seems": "Ana", "sure": 0.82, "cap": cap}});
        let received = self.core.receive(
            t,
            Incoming {
                conversation: c(conv),
                author: Author::Module {
                    name: "heard, on somebody else's words".into(),
                },
                surface: Surface::Internal,
                kind: InputKind::VoiceTranscript,
                text: text.into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: format!("{conv}@Telegram"),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: Some(format!("heard:h{}", self.seq)),
                envelope: Some(serde_json::from_value(heard).unwrap()),
                wake: daimon_core::model::WakeClass::Routine,
            },
        );
        self.drain();
        received.unwrap().original
    }

    /// A session request of another engine's conversation `100:7`, as the
    /// entries receive it: obligation `r1`, instruction `i1`.
    pub fn session_request(&mut self, conv: &str, text: &str) -> OriginalId {
        let name = "session_request r1 from 100:7".into();
        self.request_from(conv, text, Author::Module { name })
    }

    pub fn request_from(&mut self, conv: &str, text: &str, author: Author) -> OriginalId {
        let t = self.t();
        // Request r1 is instruction i1, r2 is i2.
        let dedup = match &author {
            Author::Session { request, .. } => request.replacen('r', "i", 1),
            _ => "i1".into(),
        };
        let received = self.core.receive(
            t,
            Incoming {
                conversation: c(conv),
                author,
                surface: Surface::Internal,
                kind: InputKind::Text,
                text: text.into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Internal,
                    conversation: conv.into(),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: Some(format!("instruction:{dedup}")),
                envelope: None,
                wake: daimon_core::model::WakeClass::Evidence,
            },
        );
        self.drain();
        received.unwrap().original
    }

    /// Ends a turn whose harness stopped early (#1637): `text` as its one
    /// part, or no part at all.
    pub fn stop_early(
        &mut self,
        sid: &SessionId,
        turn: &TurnId,
        text: Option<&str>,
        stop: (&str, bool),
    ) {
        self.event(
            sid,
            AdapterEvent::Outcome {
                turn: turn.clone(),
                result: TurnResult::Completed {
                    parts: text
                        .map(|text| ResultPart {
                            text: text.into(),
                            audience: None,
                        })
                        .into_iter()
                        .collect(),
                    files: Vec::new(),
                },
                ran_tool: None,
                stopped_early: Some(EarlyStop {
                    reason: stop.0.into(),
                    can_continue: stop.1,
                    ..EarlyStop::default()
                }),
            },
        );
    }

    pub fn module(&mut self, conv: &str, text: &str) -> OriginalId {
        self.say_as(
            conv,
            text,
            Surface::Internal,
            InputKind::Text,
            Author::Module {
                name: "heartbeat".into(),
            },
            Audience::Everyone,
        )
    }

    /// The last prepare sent to a session that is not yet answered.
    pub fn take_prepare(&mut self, sid: &SessionId) -> Option<(TurnId, Vec<TurnInput>)> {
        let pos = self
            .sent
            .iter()
            .position(|(s, r)| s == sid && matches!(r, Request::Prepare { .. }))?;
        match self.sent.remove(pos).1 {
            Request::Prepare { turn, inputs, .. } => Some((turn, inputs)),
            _ => None,
        }
    }

    /// The core's own continuation of the goal, when it started one (a goal
    /// made eligible on an idle conversation goes on at once): prepared and
    /// committed; its turn.
    #[allow(dead_code)]
    pub fn take_core_continuation(&mut self, sid: &SessionId) -> Option<TurnId> {
        let pos = self.sent.iter().position(|(s, r)| {
            s == sid
                && matches!(r, Request::Prepare { inputs, .. }
                    if inputs.iter().any(|i| i.author == "core"))
        })?;
        let Request::Prepare { turn, .. } = self.sent.remove(pos).1 else {
            return None;
        };
        self.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
        let committed = self.take_request(
            sid,
            |r| matches!(r, Request::Commit { turn: t } if *t == turn),
        );
        assert!(committed.is_some(), "commit after prepared");
        Some(turn)
    }

    pub fn take_request(
        &mut self,
        sid: &SessionId,
        pred: impl Fn(&Request) -> bool,
    ) -> Option<Request> {
        let pos = self.sent.iter().position(|(s, r)| s == sid && pred(r))?;
        Some(self.sent.remove(pos).1)
    }

    /// Prepares and commits the pending turn of a session; returns it.
    pub fn start(&mut self, sid: &SessionId) -> (TurnId, Vec<TurnInput>) {
        let (turn, inputs) = self.take_prepare(sid).expect("a prepare was sent");
        self.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
        assert!(
            self.take_request(sid, |r| matches!(r, Request::Commit { .. }))
                .is_some(),
            "commit after prepared"
        );
        for i in &inputs {
            self.event(
                sid,
                AdapterEvent::Accepted {
                    turn: turn.clone(),
                    attempt: i.attempt.clone(),
                },
            );
        }
        (turn, inputs)
    }

    pub fn complete(&mut self, sid: &SessionId, turn: &TurnId, text: &str) {
        self.outcome(
            sid,
            turn,
            TurnResult::Completed {
                parts: vec![ResultPart {
                    text: text.into(),
                    audience: None,
                }],
                files: Vec::new(),
            },
        );
    }

    pub fn outcome(&mut self, sid: &SessionId, turn: &TurnId, result: TurnResult) {
        self.event(
            sid,
            AdapterEvent::Outcome {
                turn: turn.clone(),
                result,
                ran_tool: None,
                stopped_early: None,
            },
        );
    }

    /// Runs the pending turn of a session to completion.
    pub fn serve(&mut self, sid: &SessionId, text: &str) -> TurnId {
        let (turn, _) = self.start(sid);
        self.complete(sid, &turn, text);
        turn
    }

    pub fn obs(&self) -> Observation {
        self.core.observe()
    }

    pub fn original(&self, id: &OriginalId) -> OriginalView {
        self.obs()
            .originals
            .into_iter()
            .find(|o| &o.id == id)
            .unwrap()
    }

    pub fn outcome_of(&self, id: &OriginalId) -> String {
        self.original(id).outcome
    }
}
