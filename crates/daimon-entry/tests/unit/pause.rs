use std::collections::{BTreeMap, BTreeSet, VecDeque};

use daimon_core::contract::{AdapterEvent, ControllerOp, Request, SteerAck, WaitCondition};
use daimon_core::engine::people_time;
use daimon_core::ids::{AttemptId, OriginalId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    AuthorEvidence, ConsultationState, InterruptCause, Phase, RefusalReason, ReturnAddress,
    Surface, TurnResult,
};
use daimon_engine_flag::{FlagStore, PauseAsk, PauseCame};

use super::*;
use crate::ingress::{control, resume_and_tell_goal};
use crate::ledger::sim::{self, Sim};

#[test]
fn a_clock_set_back_in_the_middle_gives_it_no_more_time() {
    let (at, length) = (1_000_000_000, 900_000);
    let row = Pause {
        id: "tg:1".into(),
        person: "100".into(),
        at,
        number: 1,
        until: at + length,
        ended: None,
        since: at,
    };
    let (mut seen, start) = (Seen::default(), Instant::now());
    let after = |ms| start + Duration::from_millis(ms);
    assert!(seen.holds(&row, at, start));
    // Ten minutes in, the clock goes nine back.
    assert!(seen.holds(&row, at + 60_000, after(600_000)));
    assert!(!seen.holds(&row, at + 360_001, after(length + 1)));
    // Another order has its own time.
    let other = Pause {
        id: "tg:2".into(),
        ..row
    };
    assert!(seen.holds(&other, at + 360_001, after(length + 1)));
}

/// What happens, in any order.
#[derive(Debug, Clone, Copy)]
enum Act {
    /// The person writes in this Topic: a message, a Stop or a Resume.
    Say,
    Stop,
    Resume,
    /// Or to the Gateway: a pause of so many seconds, or its end.
    StopAll(u64),
    ResumeAll,
    /// The entry takes what they wrote here next.
    Local,
    /// The Gateway takes one that it has not read, in any order; or one again.
    Global(usize),
    Replay(usize),
    /// The entry reads the row.
    Look,
    Time(u64),
    /// The clock of the host is corrected backwards.
    Back(u64),
    /// The harness takes the turn that it is given, or refuses it.
    Take,
    Refuse,
    /// It takes a message into its turn, or does not, or says so only later.
    Steer(u8),
    Late,
    /// Its turn ends, cut where it was asked to; it says that nothing runs.
    End,
    Rest,
    /// The entry starts again.
    Restart,
}
use Act::{
    Back, End, Global, Late, Local, Look, Refuse, Replay, Rest, Restart, Resume, ResumeAll, Say,
    Steer, Stop, StopAll, Take, Time,
};

/// When the person wrote it: the second, and the number of the update.
type At = (u64, u64);

const TOPIC: &str = "100:8";
/// The Topic waits for this time from the start on.
const WAIT: u64 = 60_000;

/// A host with one Topic, and what somebody who sees all of it knows.
struct World {
    dir: tempfile::TempDir,
    s: Sim,
    sid: SessionId,
    /// How far behind its host's clock was set, and when all began.
    behind: u64,
    began: Instant,
    seen: Seen,
    flag: Arc<Flag>,
    number: u64,
    here: VecDeque<(At, Act)>,
    everywhere: Vec<(At, Act)>,
    read: Vec<(At, Act)>,
    /// The person's last word on everything, and the pause that it left.
    last: At,
    pause: Option<(At, u64)>,
    /// Their last Resume here.
    resumed: At,
    /// The entry read the row since it changed.
    looked: bool,
    /// The time that went by for what the Topic waits for, whatever the clock
    /// said: not while a pause held it, which is until then by the clock.
    waited: u64,
    held_until: u64,
    counted_at: u64,
    /// It came, with the clock set back by so much until then.
    came: Option<u64>,
    said: BTreeMap<OriginalId, At>,
    turn: Option<TurnId>,
    late: Vec<(AttemptId, OriginalId, TurnId)>,
    /// The turns that took each thing in, what a Stop vetoed, and the turns
    /// that were being prepared then.
    given: BTreeMap<OriginalId, BTreeSet<TurnId>>,
    vetoed: BTreeSet<OriginalId>,
    before_stop: BTreeSet<TurnId>,
    told: usize,
}

fn core_config() -> daimon_core::CoreConfig {
    daimon_core::CoreConfig {
        turn_deadline_ms: 100_000_000,
        prepare_deadline_ms: 100_000_000,
        ..sim::config()
    }
}

fn caps() -> daimon_core::contract::Capabilities {
    daimon_core::contract::Capabilities {
        halt: true,
        ..sim::caps()
    }
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = daimon_core::Store::open(&dir.path().join("core")).unwrap();
        let mut s = Sim::with(core_config(), store, caps());
        s.now = 1_000_000;
        let sid = s.conversation(TOPIC, "alpha");
        s.say(TOPIC, "wait a minute");
        let (turn, _) = s.start(&sid);
        let op = ControllerOp::GoalWait {
            reason: "it bakes".into(),
            on: WaitCondition::Time { after_ms: WAIT },
            deadline_ms: None,
            every_ms: None,
        };
        let call = AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op,
        };
        s.event(&sid, call);
        let counted_at = s.now;
        s.complete(&sid, &turn, "I wait");
        let flag = FlagStore::open(&dir.path().join("flag")).unwrap();
        let mut world = Self {
            dir,
            s,
            sid,
            behind: 0,
            began: Instant::now(),
            seen: Seen::default(),
            flag: Arc::new(Flag(std::sync::Mutex::new(flag))),
            number: 10,
            here: VecDeque::new(),
            everywhere: Vec::new(),
            read: Vec::new(),
            last: (0, 0),
            pause: None,
            resumed: (0, 0),
            looked: true,
            waited: 0,
            held_until: 0,
            counted_at,
            came: None,
            said: BTreeMap::new(),
            turn: None,
            late: Vec::new(),
            given: BTreeMap::new(),
            vetoed: BTreeSet::new(),
            before_stop: BTreeSet::new(),
            told: 0,
        };
        world.serve();
        world
    }

    fn serve(&mut self) {
        let now = self.s.t();
        before_serving(&mut self.s.core, now, &sim::c(TOPIC), &self.flag);
        self.s.drain();
        self.looked = true;
    }

    /// The pause of everything that stands by the person's last word.
    fn stands(&self) -> Option<(At, u64)> {
        self.pause.filter(|(_, until)| self.s.now < *until)
    }

    fn do_it(&mut self, act: Act) {
        match act {
            Say | Stop | Resume => {
                let at = self.writes();
                self.here.push_back((at, act));
            }
            StopAll(_) | ResumeAll => {
                let at = self.writes();
                self.everywhere.push((at, act));
            }
            Local => {
                if let Some((at, wrote)) = self.here.pop_front() {
                    self.local(at, wrote);
                }
            }
            Global(n) if !self.everywhere.is_empty() => {
                let one = self.everywhere.remove(n % self.everywhere.len());
                self.decide(one);
                self.read.push(one);
            }
            Replay(n) if !self.read.is_empty() => self.decide(self.read[n % self.read.len()]),
            Global(_) | Replay(_) => {}
            Look => self.look(),
            Time(ms) => self.time(ms),
            Back(ms) => {
                self.goes_by();
                self.s.now -= ms;
                self.counted_at = self.s.now;
                self.behind += ms;
            }
            Take => self.take(false),
            Refuse => self.take(true),
            Steer(how) => self.steer(how),
            Late => {
                if let Some((attempt, o, turn)) = self.late.pop() {
                    self.of_one(&turn, [&o].into_iter());
                    self.given.entry(o).or_default().insert(turn);
                    self.steered(attempt, SteerAck::Incorporated);
                }
            }
            End => self.end(),
            Rest => {
                if let Some(order) = self.s.halts.get(&self.sid).copied() {
                    let (runs, background) = (None, Vec::new());
                    let rests = AdapterEvent::Halted {
                        order,
                        runs,
                        background,
                    };
                    self.s.event(&self.sid, rests);
                }
            }
            Restart => {
                let now = self.s.now;
                drop(std::mem::replace(&mut self.s, Sim::new()));
                let core = self.dir.path().join("core");
                self.s = Sim::reopen(&core, core_config(), caps(), now);
                // Never the keys of an earlier run, whatever the clock says.
                self.s.seq = u32::try_from(now + self.behind).unwrap();
                self.seen = Seen::default();
                self.turn = None;
                self.serve();
            }
        }
        self.workers();
        self.holds(act);
    }

    fn writes(&mut self) -> At {
        self.number += 1;
        ((self.s.t().0 + self.behind) / 1_000, self.number)
    }

    /// The Gateway reads it, and announces what it did.
    fn decide(&mut self, (at, wrote): (At, Act)) {
        let now = self.s.t().0;
        let until = match wrote {
            StopAll(seconds) => Some((at.0 + seconds) * 1_000),
            _ => None,
        };
        let asks = match until {
            Some(until) if until > now => PauseAsk::Stand("100".into(), until),
            Some(_) => PauseAsk::Refused,
            None => PauseAsk::End,
        };
        let place = (at.0 * 1_000, at.1);
        let came = self.flag.with(|s| s.decide_pause(place, &asks, now));
        let came = came.unwrap().unwrap();
        let had = self.stands();
        let right = match &asks {
            _ if at <= self.last => PauseCame::Before,
            PauseAsk::Stand(..) => PauseCame::Stands,
            PauseAsk::End if had.is_some() => PauseCame::Ended,
            _ => PauseCame::Nothing,
        };
        assert_eq!(came, right, "{wrote:?} of {at:?}");
        self.last = self.last.max(at);
        if matches!(came, PauseCame::Stands | PauseCame::Ended) {
            self.goes_by();
            self.held_until = until.unwrap_or(0);
            self.pause = until.map(|until| (at, until));
            self.looked = false;
        }
    }

    fn look(&mut self) {
        let now = self.s.t();
        let over = self.seen.over.clone();
        if let Some(row) = newest(&self.flag).filter(|row| over.as_ref() != Some(&row.id)) {
            let went_by = self.began + Duration::from_millis(now.0 + self.behind);
            let holds = self.seen.holds(&row, now.0, went_by);
            self.seen.over = (!holds).then(|| row.id.clone());
            let conv = sim::c(TOPIC);
            let state = apply(&mut self.s.core, now, &conv, (&row, holds)).unwrap();
            self.s.drain();
            if let Some((state, detail)) = state.filter(|_| holds) {
                let said = (state, detail.as_str());
                let key = ConversationKey::new(TOPIC);
                let said = self
                    .flag
                    .with(|s| s.answer_pause(&row.id, &key, said, now.0));
                said.unwrap().unwrap();
                if state == PauseState::Lifted {
                    self.goes_by();
                    self.held_until = 0;
                }
            }
        }
        self.looked = true;
    }

    /// What the person wrote in the Topic.
    fn local(&mut self, at: At, wrote: Act) {
        let sent = Timestamp(at.0 * 1_000);
        let conv = sim::c(TOPIC);
        if matches!(wrote, Say) {
            let o = self.s.say_update(TOPIC, "a word", sent, at.1);
            self.said.insert(o, at);
            return;
        }
        let now = self.s.t();
        let (core, human) = (&mut self.s.core, sim::human());
        if matches!(wrote, Stop) {
            control(core, now, &conv, "stop", &human, AuthorEvidence::Carried).unwrap();
            self.vetoed.extend(self.given.keys().cloned());
            self.vetoed
                .extend(self.late.iter().map(|(_, o, _)| o.clone()));
            let prepares = self.s.sent.iter().filter_map(|(_, r)| match r {
                Request::Prepare { turn, .. } => Some(turn.clone()),
                _ => None,
            });
            self.before_stop.extend(prepares);
            self.s.drain();
            return;
        }
        let reply = ReturnAddress {
            surface: Surface::Telegram,
            conversation: TOPIC.into(),
            message: None,
        };
        let asked = Order::telegram(sent, at.1);
        resume_and_tell_goal(core, now, &conv, &human, reply, Some(asked)).unwrap();
        let (stopped, paused) = (core.stopped(&conv), core.paused(&conv));
        if !stopped || core.resume_kept(&conv) {
            self.resumed = self.resumed.max(at);
        }
        self.s.drain();
        let told = self.s.obs().deliveries.pop().unwrap().text;
        let right = match () {
            () if stopped => told.starts_with("Not resumed"),
            () if paused => told.contains("you paused everything after you wrote this"),
            () => told.starts_with("Resumed") || told.starts_with("Nothing to resume"),
        };
        assert!(right, "stopped {stopped}, paused {paused}: {told}");
    }

    /// The turn that waits is taken, as far as the core still wants it.
    fn take(&mut self, refuse: bool) {
        if self.turn.is_some() {
            return;
        }
        let Some((turn, inputs)) = self.s.take_prepare(&self.sid) else {
            return;
        };
        let vetoed = inputs.iter().any(|i| self.vetoed.contains(&i.original));
        assert!(
            !vetoed || self.before_stop.contains(&turn),
            "prepared after the veto: {inputs:?}"
        );
        self.s
            .event(&self.sid, AdapterEvent::Prepared { turn: turn.clone() });
        let commit = |r: &Request| matches!(r, Request::Commit { turn: t } if *t == turn);
        if self.s.take_request(&self.sid, commit).is_none() {
            return;
        }
        assert!(!vetoed && !self.s.core.stopped(&sim::c(TOPIC)), "a veto");
        self.of_one(&turn, inputs.iter().map(|i| &i.original));
        for i in &inputs {
            self.may_work(&i.original, i.text.contains("paused everything"));
        }
        if refuse {
            let refused = TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            };
            return self.s.outcome(&self.sid, &turn, refused);
        }
        for i in inputs {
            let (turn, attempt) = (turn.clone(), i.attempt);
            let taken = self.given.entry(i.original).or_default();
            taken.insert(turn.clone());
            self.s
                .event(&self.sid, AdapterEvent::Accepted { turn, attempt });
        }
        self.turn = Some(turn);
    }

    /// What was cut goes on with what the same turn had, and with nothing else,
    /// from the start of a turn to its end.
    fn of_one<'a>(&'a self, turn: &TurnId, more: impl Iterator<Item = &'a OriginalId>) {
        let before = |o| {
            self.given
                .get(o)
                .and_then(|all| all.range(..turn).next_back())
        };
        let has = self.given.iter().filter(|(_, all)| all.contains(turn));
        let all: Vec<_> = has.map(|(o, _)| o).chain(more).collect();
        let had: BTreeSet<_> = all.iter().map(|o| before(o)).collect();
        assert!(had.len() < 2, "one turn, {turn:?}, for {all:?} of {had:?}");
    }

    /// Nothing but what the person wrote after the order in a pause, and
    /// nothing twice but what was cut, which says so.
    fn may_work(&self, o: &OriginalId, again: bool) {
        assert!(!self.vetoed.contains(o), "after a veto");
        if let Some(p) = self.s.core.pause_of(&sim::c(TOPIC)) {
            let at = self.said.get(o).expect("a word of the person");
            let sent = Order::telegram(Timestamp(at.0 * 1_000), at.1);
            assert!(!again && sent > p.order, "in the pause: {at:?}");
        }
        let turns = self.s.obs().turns;
        let before = self.given.get(o).into_iter().flatten();
        let mut before = before.map(|id| turns.iter().find(|t| t.id == *id).unwrap());
        let cut = |r: &Option<TurnResult>| matches!(r, Some(TurnResult::Interrupted { .. }));
        assert!(before.all(|t| cut(&t.result)), "it was not cut");
        assert_eq!(again, self.given.contains_key(o), "a continuation says so");
    }

    fn steer(&mut self, how: u8) {
        let steer = |r: &Request| matches!(r, Request::Steer { .. });
        let Some(Request::Steer { turn, input }) = self.s.take_request(&self.sid, steer) else {
            return;
        };
        let (attempt, o) = (input.attempt, input.original);
        self.of_one(&turn, [&o].into_iter());
        match how {
            0 => {
                self.given.entry(o).or_default().insert(turn);
                self.steered(attempt, SteerAck::Incorporated);
            }
            1 => self.steered(attempt, SteerAck::Declined),
            _ => self.late.push((attempt, o, turn)),
        }
    }

    fn steered(&mut self, attempt: AttemptId, ack: SteerAck) {
        let unread = false;
        let steered = AdapterEvent::Steered {
            attempt,
            ack,
            unread,
        };
        self.s.event(&self.sid, steered);
    }

    fn end(&mut self) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        let asked = |r: &Request| matches!(r, Request::Interrupt { turn: t } if *t == turn);
        if self.s.take_request(&self.sid, asked).is_some() {
            let cut = TurnResult::interrupted(InterruptCause::Requested);
            self.s.outcome(&self.sid, &turn, cut);
        } else {
            self.s.complete(&self.sid, &turn, "done");
        }
    }

    /// The host ends and starts the workers that the core asks for.
    fn workers(&mut self) {
        if std::mem::take(&mut self.s.ended).is_empty() {
            // One asked for at the start, or after a Stop.
        } else {
            self.s.sent.clear();
            self.turn = None;
            self.s.exit(&self.sid);
        }
        if !std::mem::take(&mut self.s.started).is_empty() {
            self.s.boot(&self.sid);
        }
    }

    /// What has to hold after anything that happens.
    fn holds(&mut self, act: Act) {
        for (_, r) in &self.s.sent {
            if let Request::Steer { turn, input } = r {
                self.of_one(turn, [&input.original].into_iter());
            }
        }
        let (core, conv) = (&self.s.core, sim::c(TOPIC));
        let row = self.flag.with(|s| s.pause()).unwrap().unwrap();
        let row = row.filter(|r| r.holds(self.s.now));
        let row = row.map(|r| ((r.at / 1_000, r.number), r.until));
        assert_eq!(row, self.stands(), "the person's last word on everything");
        let paused = self.stands().filter(|(order, _)| self.resumed < *order);
        // A date that came is seen at the next tick, and does not come again
        // where the clock went back over it.
        let sure = |(_, until): (At, u64)| self.s.now + self.behind < until;
        if self.looked
            && self.stands().is_none_or(sure)
            && matches!(act, Look | Time(_) | Local | Restart)
        {
            let has = core.pause_of(&conv).map(|p| p.until.0);
            assert_eq!(has, paused.map(|(_, until)| until), "here");
        }
        let obs = self.s.obs();
        let new = &obs.deliveries[self.told.min(obs.deliveries.len())..];
        for d in new.iter().filter(|d| d.text.starts_with("What was here")) {
            let until = core.pause_of(&conv).expect("a pause").until;
            assert!(d.text.contains(&people_time(until)), "{}", d.text);
        }
        self.told = obs.deliveries.len();
        if let Some(p) = core.pause_of(&conv).filter(|p| p.told) {
            let told = obs.deliveries.iter().rev();
            let mut told = told.filter(|d| d.text.starts_with("Paused with the rest"));
            let told = &told.next().expect("it was told").text;
            assert!(told.contains(&people_time(p.until)), "{told}");
        }
        // Whoever waits for the answer to what was cut knows until when.
        if let Some(p) = core.pause_of(&conv).filter(|_| !core.stopped(&conv)) {
            let mut waits = obs.originals.iter().filter(|o| o.phase == Phase::Queued);
            let told = p.told || !waits.any(|o| self.given.contains_key(&o.id));
            assert!(told, "held, and not told");
        }
        self.goes_by();
        if self.came.is_none() && self.over() {
            assert!(self.waited >= WAIT, "after {} ms", self.waited);
            self.came = Some(self.behind);
        }
    }

    fn over(&self) -> bool {
        self.s.obs().consultations[0].state != ConsultationState::Open
    }

    fn goes_by(&mut self) {
        let now = self.s.now;
        let from = std::mem::replace(&mut self.counted_at, now);
        self.waited += now - from - now.min(self.held_until).saturating_sub(from);
    }

    /// A tick sees each time that came by then, where nothing held the Topic
    /// when it began. It is judged at the tick: after it a Stop may end, and
    /// the clock goes on. It may be as late as the clock was set back.
    fn time(&mut self, ms: u64) {
        let conv = sim::c(TOPIC);
        let held = self.s.core.paused(&conv) || self.s.core.stopped(&conv);
        self.s.advance(ms);
        self.goes_by();
        let due = self.looked && !held && self.waited >= WAIT + self.behind;
        assert!(self.over() || !due, "not after {} ms", self.waited);
    }

    /// All is read and done, and nothing is lost.
    fn settle(&mut self) {
        while !self.everywhere.is_empty() {
            self.do_it(Global(0));
        }
        for _ in 0..60 {
            let conv = sim::c(TOPIC);
            let stopped = self.s.core.stopped(&conv) && !self.s.core.resume_kept(&conv);
            if self.here.is_empty() && stopped {
                self.do_it(Resume);
            }
            for act in [Local, Look, Late, Take, Steer(0), End, Rest, Time(5_000)] {
                self.do_it(act);
            }
        }
        for o in self.s.obs().originals {
            let right = match o.phase {
                Phase::Answered => true,
                Phase::Interrupted | Phase::Uncertain { .. } => {
                    self.given.contains_key(&o.id)
                        || self.late.iter().any(|(_, l, _)| *l == o.id)
                        || !o.attempts.is_empty()
                }
                _ => false,
            };
            assert!(right, "{o:?}");
        }
    }
}

/// By how much the clock had been set back when what it waits for came.
fn play(acts: &[Act]) -> Option<u64> {
    let mut world = World::new();
    for act in acts {
        world.do_it(*act);
    }
    world.settle();
    world.came
}

/// The same sequence for the same seed; the clock may be set back, or not.
#[allow(clippy::cast_possible_truncation)] // All under 40.
fn sequence(seed: u64, back: bool) -> Vec<Act> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut pick = move |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 16) % n
    };
    let one = |_| match pick(40) {
        0 if back => Back(10 + pick(4_000)),
        0..4 => Say,
        4 | 5 => Stop,
        6..9 => Resume,
        9 | 10 => StopAll(1 + pick(40)),
        11 => ResumeAll,
        12..18 => Local,
        18..21 => Global(pick(8) as usize),
        21 => Replay(pick(8) as usize),
        22..25 => Look,
        25..28 => Time(10 + pick(2_000)),
        28 => Time(pick(30_000)),
        29..32 => Take,
        32 => Refuse,
        33 | 34 => Steer(pick(3) as u8),
        35 => Late,
        36 | 37 => End,
        38 => Rest,
        _ => Restart,
    };
    (0..80).map(one).collect()
}

/// What was found once, step by step.
#[test]
fn what_failed_once_holds() {
    // Cut by a pause, given again at its end, and stopped before it is taken,
    // or after it was refused.
    let cut = [Say, Local, Take, StopAll(20), Global(0), Look, End, Rest];
    let stopped = [Stop, Local, Take, Rest, Resume, Local, Rest, Time(1_000)];
    let taken = [Time(20_000), Look, Rest];
    let refused = [Time(20_000), Look, Refuse];
    // A Resume that waits for the Stop to be seen through, and an order of the
    // same second, before it or after it.
    let kept = [Take, End, Stop, Local, Rest, Restart];
    let resume_first = [Resume, StopAll(30), Local, Global(0), Look, Restart, Rest];
    let order_first = [StopAll(30), Resume, Global(0), Look, Local, Restart, Rest];
    // One that was read long ago, once another took its place and ended.
    let again = [
        StopAll(40),
        Global(0),
        Look,
        Time(2_000),
        StopAll(40),
        Global(0),
    ];
    let ended = [
        Time(1_000),
        ResumeAll,
        Global(0),
        Replay(0),
        Look,
        Replay(1),
    ];
    // Replaced just before its date, with nobody serving, and seen after it.
    let replaced = [
        StopAll(10),
        Global(0),
        Look,
        Time(9_800),
        StopAll(30),
        Global(0),
    ];
    let seen_late = [Time(900), Restart, Look, Time(31_000), Look];
    // A Resume that waits for the Stop comes into its own in the tick in which
    // the time of a wait came.
    let waited = [Time(22_060), Time(24_216), Stop, Local, Restart];
    let late_resume = [Resume, Local, Time(14_457)];
    // Asked twice while it waits: the second is answered too, and counts.
    let paused = [Say, Stop, Local, Local, StopAll(32), Global(0), Take, Look];
    let asked = [Restart, Resume, StopAll(29), Global(0), Local, Look];
    let asked_again = [Resume, Local, Look];
    // Stopped by a clock that was set back to before the work began.
    let back = [Back(2_000)];
    // A new message, and the end of the pause before the cut is seen.
    let and_new = [Say, Local, Take, StopAll(20), Global(0), Look, Say, Local];
    let ends_first = [ResumeAll, Global(0), Look, End, Rest, Take];
    let lifted = [Resume, Local, End, Rest, Take];
    let taken_in = [Steer(0), Restart, Look, Steer(2), Late, End];
    let found: [&[&[Act]]; 11] = [
        &[&cut, &taken, &stopped],
        &[&cut, &refused, &stopped],
        &[&kept, &resume_first],
        &[&kept, &order_first],
        &[&again, &ended],
        &[&replaced, &seen_late],
        &[&waited, &late_resume],
        &[&paused, &asked, &asked_again],
        &[&cut, &back, &stopped],
        &[&and_new, &ends_first, &taken_in],
        &[&and_new, &lifted, &taken_in],
    ];
    for acts in found {
        assert!(play(&acts.concat()).is_some(), "it never came");
    }
}

/// Whatever happens, in whatever order: no work after a veto, one continuation
/// at most of what a pause cut, the person's last word holds, and what they
/// were told is what holds, also after a restart.
#[test]
fn whatever_happens_the_persons_last_word_holds() {
    let set = |name| std::env::var(name).ok()?.parse().ok();
    let more = set("PAUSE_SEQUENCES").unwrap_or(20);
    let any = set("PAUSE_FROM").unwrap_or(Timestamp::now().0);
    // These failed once.
    let once = [
        251_850, 252_095, 252_535, 252_960, 253_719, 254_081, 254_388, 2_227_234,
    ];
    let once = once.map(|n| 1_798_372_000_000 + n);
    // And these where a new message came into what goes on.
    let shared = [5_002, 5_091, 5_093, 5_119];
    let steady = (1..=40).chain(once).chain(shared);
    let steady = steady.map(|seed| (seed, false));
    let once = [369_127, 369_167, 369_335, 370_690, 371_675];
    let once = once.map(|n| 1_798_379_000_000 + n);
    let set_back = (1..=40).chain(once).chain([5_236, 5_520]);
    let set_back = set_back.map(|seed| (seed, true));
    // One in four, so that most are held to the millisecond.
    let any = (any..any + more).map(|seed| (seed, seed % 4 == 0));
    let (mut failed, mut came, mut exact) = (Vec::new(), 0, 0);
    for (seed, back) in steady.chain(set_back).chain(any) {
        let by = std::panic::catch_unwind(|| play(&sequence(seed, back)));
        let Ok(by) = by else {
            failed.push((seed, back));
            continue;
        };
        came += u32::from(by.is_some());
        exact += u32::from(by == Some(0));
    }
    println!("its time came in {came}, {exact} of them with no margin");
    assert!(failed.is_empty(), "seeds {failed:?}");
}
