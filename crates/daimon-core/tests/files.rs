//! The files a turn made (#1555, #1631): kept with the outcome, sent once to
//! whom they are for, and never lost in silence.

mod common;

use std::path::{Path, PathBuf};

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, Capabilities, Request, SteerAck};
use daimon_core::engine::NewConversation;
use daimon_core::files::{MAX_FILE_BYTES, digest};
use daimon_core::ids::{AttemptId, HarnessName, HumanId, OriginalId, SessionId, TurnId};
use daimon_core::model::{
    Audience, Delivery, DeliveryKind, DeliveryState, Embodiment, HoldScope, InputKind,
    ObligationState, ResolveAction, ResultPart, Surface, TurnFile, TurnResult,
};
use daimon_core::{CoreConfig, Store};

struct Place {
    dir: tempfile::TempDir,
    s: Sim,
    sid: SessionId,
}

fn settings(dir: &Path) -> CoreConfig {
    let mut config = config();
    config.adapter.outputs = Some(dir.join("outputs").display().to_string());
    config
}

/// A conversation whose workspace is a real directory.
fn place() -> Place {
    place_with(caps())
}

fn place_with(caps: Capabilities) -> Place {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ws")).unwrap();
    let store = Store::open(&dir.path().join("core.sqlite")).unwrap();
    let mut s = Sim::with(settings(dir.path()), store, caps);
    let t = s.t();
    let new = NewConversation {
        id: c("a"),
        owner: "test".into(),
        participants: vec![HumanId::new("100")],
        workspace: dir.path().join("ws").display().to_string(),
        embodiment: Embodiment {
            being: "b".into(),
            embodiment: "e".into(),
        },
        arbiter: false,
    };
    s.core.create_conversation(t, new).unwrap();
    let t = s.t();
    let sid = s
        .core
        .select_harness(t, &c("a"), HarnessName::new("h"), human(), None)
        .unwrap();
    s.drain();
    s.boot(&sid);
    Place { dir, s, sid }
}

fn file_at(path: &Path, body: &[u8]) -> TurnFile {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    TurnFile {
        path: path.display().to_string(),
        name: path.file_name().unwrap().to_str().unwrap().into(),
        media_type: "application/octet-stream".into(),
        bytes: body.len() as u64,
        digest: digest(body),
        audience: None,
    }
}

fn done(text: &str, files: Vec<TurnFile>) -> TurnResult {
    let parts = (!text.is_empty()).then(|| ResultPart {
        text: text.into(),
        audience: None,
    });
    TurnResult::Completed {
        parts: parts.into_iter().collect(),
        files,
    }
}

impl Place {
    fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }

    fn run(&mut self, result: TurnResult) -> (OriginalId, TurnId) {
        let asked = self.s.say("a", "make it");
        let (turn, _) = self.s.start(&self.sid);
        self.s.outcome(&self.sid, &turn, result);
        (asked, turn)
    }

    fn all(&self, kind: DeliveryKind) -> Vec<Delivery> {
        let mut all = self.s.obs().deliveries;
        all.retain(|d| d.kind == kind);
        all
    }

    fn one(&self) -> Delivery {
        let files = self.all(DeliveryKind::File);
        assert_eq!(files.len(), 1, "{files:?}");
        files[0].clone()
    }

    fn notices(&self) -> Vec<String> {
        let all = self.all(DeliveryKind::Notice);
        all.into_iter().map(|d| d.text).collect()
    }

    fn kept(&self, f: &TurnFile) -> Option<Vec<u8>> {
        self.s.core.file(&f.digest).unwrap()
    }

    fn sending(&mut self, d: &Delivery) {
        let t = self.s.t();
        self.s.core.delivery_sending(t, &d.id).unwrap();
    }

    fn publish(&mut self, d: &Delivery) {
        self.sending(d);
        let t = self.s.t();
        self.s.core.delivery_published(t, &d.id, None).unwrap();
    }

    /// A web message offered to the turn that runs.
    fn steer(&mut self) -> (OriginalId, AttemptId) {
        let (surface, kind) = (Surface::Web, InputKind::Text);
        let id = self
            .s
            .say_as("a", "and this", surface, kind, human(), Audience::Everyone);
        let sent = self
            .s
            .take_request(&self.sid, |r| matches!(r, Request::Steer { .. }));
        let Some(Request::Steer { input, .. }) = sent else {
            panic!("no steer");
        };
        (id, input.attempt)
    }

    fn acknowledge(&mut self, attempt: &AttemptId, ack: SteerAck) {
        let attempt = attempt.clone();
        self.s
            .event(&self.sid, AdapterEvent::Steered { attempt, ack });
    }

    fn files_to(&self, surface: Surface) -> Vec<Delivery> {
        let mut all = self.all(DeliveryKind::File);
        all.retain(|d| d.destination.surface == surface);
        all
    }
}

#[test]
fn a_file_is_kept_with_the_outcome_and_survives_the_workspace_and_a_restart() {
    let mut p = place();
    let mut f = file_at(&p.ws().join("out/model.glb"), b"a model");
    f.media_type = "model/x\r\nX-Other: header".into();
    let (asked, _) = p.run(done("Here it is", vec![f.clone()]));
    std::fs::remove_dir_all(p.ws()).unwrap();
    let d = p.one();
    assert_eq!(
        d.file.as_ref().unwrap().media_type,
        "application/octet-stream"
    );
    assert_eq!(
        (d.text.as_str(), &d.state),
        ("model.glb", &DeliveryState::Pending)
    );
    assert_eq!(d.covers, std::slice::from_ref(&asked));
    assert_eq!(d.destination.conversation, "a@Telegram");

    let path = p.dir.path().join("core.sqlite");
    p.s = Sim::reopen(&path, settings(p.dir.path()), caps(), p.s.now);
    assert_eq!(p.one(), d, "another delivery after a restart");
    assert_eq!(p.kept(&f).as_deref(), Some(&b"a model"[..]));

    // The answer is published when its text and its file are.
    for d in [p.all(DeliveryKind::Answer)[0].clone(), d] {
        assert!(p.s.original(&asked).receipts.publication.is_none());
        p.sending(&d);
        let t = p.s.t();
        p.s.core.delivery_published(t, &d.id, None).unwrap();
    }
    assert!(p.s.original(&asked).receipts.publication.is_some());
    assert_eq!(p.kept(&f), None, "bytes nobody needs are still kept");
}

#[test]
fn a_file_is_sent_once_per_turn_and_digest() {
    let mut p = place();
    let f = file_at(&p.ws().join("a.glb"), b"same");
    let twin = file_at(&p.ws().join("b.glb"), b"same");
    let result = done("Done", vec![f.clone(), twin, f.clone()]);
    let (_, turn) = p.run(result.clone());
    p.s.outcome(&p.sid.clone(), &turn, result);
    let first = p.one();
    // The next turn may send it again; the copy stays while either needs it.
    p.run(done("Again", vec![f.clone()]));
    let files = p.all(DeliveryKind::File);
    assert_eq!(files.len(), 2);
    for (d, kept) in [(first, true), (files[1].clone(), false)] {
        p.sending(&d);
        let t = p.s.t();
        p.s.core.delivery_published(t, &d.id, None).unwrap();
        assert_eq!(p.kept(&f).is_some(), kept);
    }
}

#[test]
fn a_file_the_core_may_not_read_is_refused_and_told() {
    let mut p = place();
    let (ws, out) = (p.ws(), p.dir.path().join("private"));
    let mut secret = file_at(&out.join("secret"), b"secret");
    let mut files = vec![secret.clone()];
    secret.path = ws.join("../private/secret").display().to_string();
    files.push(secret.clone());
    std::os::unix::fs::symlink(out.join("secret"), ws.join("link")).unwrap();
    secret.path = ws.join("link").display().to_string();
    files.push(secret.clone());
    std::os::unix::fs::symlink(&out, ws.join("dir")).unwrap();
    secret.path = ws.join("dir/secret").display().to_string();
    files.push(secret.clone());
    // Another session's outputs, a directory, a file that is gone and one
    // that is not what the adapter saw.
    files.push(file_at(&p.dir.path().join("outputs/other/0"), b"secret"));
    secret.path = ws.display().to_string();
    files.push(secret.clone());
    secret.path = ws.join("gone").display().to_string();
    files.push(secret);
    let mut changed = file_at(&ws.join("changed"), b"before");
    std::fs::write(ws.join("changed"), b"after!").unwrap();
    changed.name = "a/b\n\"c".into();
    files.push(changed);
    for (n, f) in files.iter_mut().enumerate() {
        if f.digest == digest(b"secret") {
            f.name = format!("f{n}");
        }
    }
    p.run(done("Done", files));
    assert!(p.all(DeliveryKind::File).is_empty());
    assert_eq!(
        p.notices(),
        [
            "[Not sent. f0: it is outside the workspace. f1: it is outside the workspace. \
          f2: there is a link in its path. f3: there is a link in its path. \
          f4: it is outside the workspace. f5: it is outside the workspace. \
          f6: it is not there any more. a_b_c: it changed after the turn.]"
        ]
    );
}

#[test]
fn the_copy_in_the_session_s_own_output_directory_is_taken() {
    let mut p = place();
    let own = p.dir.path().join("outputs").join(&p.sid.0).join("0");
    let f = file_at(&own, b"a copy");
    p.run(done("Done", vec![f.clone()]));
    assert_eq!(p.one().file.unwrap().digest, f.digest);
}

#[test]
fn a_file_over_the_limit_is_told_with_its_place() {
    let mut p = place();
    let mut f = file_at(&p.ws().join("big.glb"), b"");
    f.bytes = MAX_FILE_BYTES + 100_000;
    p.run(done("Done", vec![f.clone()]));
    assert!(p.all(DeliveryKind::File).is_empty());
    let told = format!(
        "[Not sent. big.glb: its 50.1 MB are over the limit of 50.0 MB. It stays at {}.]",
        f.path
    );
    assert_eq!(p.notices(), [told]);
}

#[test]
fn a_turn_sends_ten_files_and_says_which_are_left() {
    let mut p = place();
    let files = (0..12).map(|n| file_at(&p.ws().join(format!("f{n}")), &[n]));
    let files: Vec<TurnFile> = files.collect();
    p.run(done("Done", files));
    assert_eq!(p.all(DeliveryKind::File).len(), 10);
    let told =
        "[Not sent. f10: a turn sends at most 10 files. f11: a turn sends at most 10 files.]";
    assert_eq!(p.notices(), [told]);
}

#[test]
fn a_file_goes_only_to_the_audience_it_names() {
    let mut p = place();
    let one = |id: &str| Audience::Human {
        id: HumanId::new(id),
    };
    let sid = p.sid.clone();
    let (surface, kind) = (Surface::Telegram, InputKind::Text);
    let author = daimon_core::model::Author::Human {
        id: HumanId::new("101"),
    };
    p.s.say_as("a", "for me", surface, kind, author, one("101"));
    let (turn, _) = p.s.start(&sid);
    let mut named = file_at(&p.ws().join("named"), b"for 101");
    named.audience = Some(one("101"));
    let unnamed = file_at(&p.ws().join("unnamed"), b"for who asked");
    let mut other = file_at(&p.ws().join("other"), b"for 102");
    other.audience = Some(one("102"));
    p.s.outcome(&sid, &turn, done("Done", vec![named, unnamed, other]));
    let sent = p.all(DeliveryKind::File);
    let went: Vec<&str> = sent.iter().map(|d| d.text.as_str()).collect();
    assert_eq!(went, ["named", "unnamed"]);
    let told = p.all(DeliveryKind::Notice);
    assert_eq!(told.len(), 1);
    assert_eq!(
        told[0].text,
        "[1 file(s) of this turn were not sent: it is not certain who they are for.]"
    );
    assert!(sent.iter().chain(&told).all(|d| d.audience == one("101")));
}

#[test]
fn an_unconfirmed_file_is_told_once_kept_and_never_sent_again_by_itself() {
    for restart in [false, true] {
        let mut p = place();
        let f = file_at(&p.ws().join("m.glb"), b"a model");
        p.run(done("Done", vec![f.clone()]));
        let d = p.one();
        p.sending(&d);
        if restart {
            let path = p.dir.path().join("core.sqlite");
            p.s = Sim::reopen(&path, settings(p.dir.path()), caps(), p.s.now);
        } else {
            let t = p.s.t();
            p.s.core.delivery_unacknowledged(t, &d.id).unwrap();
        }
        assert!(matches!(p.one().state, DeliveryState::Uncertain { .. }));
        assert!(p.kept(&f).is_some());
        let told =
            "[I cannot confirm that m.glb arrived. It is kept and not sent again by itself.]";
        assert_eq!(p.notices(), [told], "restart: {restart}");
        let pending = p.s.core.pending_deliveries(Surface::Telegram);
        assert!(pending.iter().all(|d| d.kind != DeliveryKind::File));
        // Only a human sends it again; a dismissed one is dropped.
        for (action, kept) in [
            (ResolveAction::SendAgain, true),
            (ResolveAction::Dismissed, false),
        ] {
            let t = p.s.t();
            p.s.core.resolve_delivery(t, &d.id, action).unwrap();
            assert_eq!(p.kept(&f).is_some(), kept);
            if kept {
                p.sending(&d);
                let t = p.s.t();
                p.s.core.delivery_unacknowledged(t, &d.id).unwrap();
            }
        }
    }
}

#[test]
fn a_file_without_a_word_answers_the_message() {
    let mut p = place();
    let f = file_at(&p.ws().join("m.glb"), b"a model");
    let (asked, _) = p.run(done("", vec![f]));
    assert_eq!(p.s.outcome_of(&asked), "settled");
    let d = p.one();
    p.sending(&d);
    let t = p.s.t();
    p.s.core.delivery_published(t, &d.id, None).unwrap();
    assert!(p.s.original(&asked).receipts.publication.is_some());
}

#[test]
fn another_conversation_is_told_the_names_only() {
    let mut p = place();
    let f = file_at(&p.ws().join("m.glb"), b"a model");
    let asked = p.s.session_request("a", "make it");
    let (turn, _) = p.s.start(&p.sid.clone());
    p.s.outcome(&p.sid.clone(), &turn, done("Done", vec![f]));
    assert!(p.all(DeliveryKind::File).is_empty());
    let answer = &p.s.obs().logical_answers(&asked)[0];
    let texts: Vec<&str> = answer.parts.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(
        texts,
        ["[It made m.glb, which stays in its workspace.]", "Done"]
    );
}

#[test]
fn a_failed_commit_keeps_no_file() {
    let mut p = place();
    let f = file_at(&p.ws().join("m.glb"), b"a model");
    p.s.say("a", "make it");
    let (turn, _) = p.s.start(&p.sid.clone());
    p.s.core.inject_commit_failures(1);
    let event = || AdapterEvent::Outcome {
        turn: turn.clone(),
        result: done("Done", vec![f.clone()]),
        ran_tool: None,
        stopped_early: None,
    };
    let t = p.s.t();
    assert!(p.s.core.on_adapter(t, &p.sid, event()).is_err());
    assert_eq!(p.kept(&f), None);
    p.s.advance(1);
    assert_eq!(
        p.kept(&f),
        None,
        "a later commit wrote the file of a failed one"
    );
    let t = p.s.t();
    p.s.core.on_adapter(t, &p.sid, event()).unwrap();
    assert!(p.kept(&f).is_some());
}

/// #1554: what a turn brings together is what the harnesses take in one
/// prompt; the rest waits for the next turn, in order.
#[test]
fn a_turn_takes_the_files_that_fit() {
    let mut p = place();
    let sid = p.sid.clone();
    p.s.say("a", "start");
    let (turn, _) = p.s.start(&sid);
    let picture = |n: usize, bytes: u64| daimon_core::model::Attachment {
        name: format!("{n}.png"),
        media_type: "image/png".into(),
        bytes,
        digest: format!("sha256:{n}"),
    };
    let mut sent = Vec::new();
    let sizes = [(5 << 20), 1, 3 << 20, 2 << 20, 1, 1, 1, 1, 1, 1, 1, 1];
    for (n, bytes) in sizes.into_iter().enumerate() {
        let t = p.s.t();
        let incoming = daimon_core::engine::Incoming {
            conversation: c("a"),
            author: human(),
            surface: Surface::Telegram,
            kind: InputKind::File,
            text: String::new(),
            attachments: vec![picture(n, bytes)],
            return_address: daimon_core::model::ReturnAddress {
                surface: Surface::Telegram,
                conversation: "a".into(),
                message: None,
            },
            audience: Audience::Everyone,
            dedup: None,
            envelope: None,
        };
        sent.push(p.s.core.receive(t, incoming).unwrap().original);
    }
    p.s.drain();
    assert_eq!(p.s.core.attached().len(), sizes.len());
    let mut turns = Vec::new();
    let mut turn = turn;
    for _ in 0..4 {
        while let Some(Request::Steer { input, .. }) =
            p.s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
        {
            let (attempt, ack) = (input.attempt, SteerAck::Declined);
            p.s.event(&sid, AdapterEvent::Steered { attempt, ack });
        }
        p.s.complete(&sid, &turn, "ok");
        let (next, inputs) = p.s.start(&sid);
        assert_eq!(inputs[0].original, sent[turns.iter().sum::<usize>()]);
        turns.push(inputs.len());
        turn = next;
    }
    p.s.complete(&sid, &turn, "ok");
    assert_eq!(turns, [1, 2, 8, 1]);
    assert!(p.s.core.attached().is_empty());
}

#[test]
fn a_harness_takes_the_files_it_declares() {
    let kinds = |kinds: &[&str]| {
        let mut caps = caps();
        caps.attachments = kinds.iter().map(ToString::to_string).collect();
        let mut s = Sim::with(config(), Store::memory().unwrap(), caps);
        assert_eq!(
            s.core.takes(&c("a"), "image/png"),
            None,
            "no such conversation"
        );
        s.conversation("a", "alpha");
        ["image/png", "audio/ogg"].map(|t| s.core.takes(&c("a"), t))
    };
    assert_eq!(kinds(&[]), [Some(false), Some(false)]);
    assert_eq!(kinds(&["image/png"]), [Some(true), Some(false)]);
    assert_eq!(kinds(&["audio/*"]), [Some(false), Some(true)]);
    assert_eq!(kinds(&["*/*"]), [Some(true), Some(true)]);
}

#[test]
fn a_refused_file_stays_refused_for_a_late_steer() {
    let mut p = place();
    let sid = p.sid.clone();
    // Another answer's private file waits, with the same content.
    let private = Audience::Human {
        id: HumanId::new("100"),
    };
    let (surface, kind) = (Surface::Telegram, InputKind::Text);
    p.s.say_as("a", "for me", surface, kind, human(), private.clone());
    let (turn, _) = p.s.start(&sid);
    let mine = file_at(&p.ws().join("mine"), b"private");
    p.s.outcome(&sid, &turn, done("Done", vec![mine]));
    assert_eq!(p.one().audience, private);

    p.s.say("a", "make it");
    let (turn, _) = p.s.start(&sid);
    let (_, attempt) = p.steer();
    let outside = file_at(&p.dir.path().join("elsewhere/x"), b"private");
    p.s.outcome(&sid, &turn, done("Done", vec![outside]));
    p.acknowledge(&attempt, SteerAck::Incorporated);
    assert_eq!(p.one().audience, private);
    let told = "[Not sent. x: it is outside the workspace.]";
    assert_eq!(p.notices().iter().filter(|n| *n == told).count(), 2);
}

#[test]
fn a_file_waits_for_a_steer_that_may_be_of_its_turn() {
    for (restart, ack) in [
        (false, SteerAck::Incorporated),
        (true, SteerAck::Incorporated),
        (false, SteerAck::Declined),
    ] {
        let mut p = place();
        let sid = p.sid.clone();
        let f = file_at(&p.ws().join("m.glb"), b"a model");
        p.s.say("a", "make it");
        let (turn, _) = p.s.start(&sid);
        let (steer, attempt) = p.steer();
        p.s.outcome(&sid, &turn, done("", vec![f.clone()]));
        p.publish(&p.one());
        assert!(p.kept(&f).is_some(), "the steer may still need it");
        if restart {
            let path = p.dir.path().join("core.sqlite");
            p.s = Sim::reopen(&path, settings(p.dir.path()), caps(), p.s.now);
        }
        p.acknowledge(&attempt, ack);
        p.acknowledge(&attempt, ack);
        let web = p.files_to(Surface::Web);
        if ack == SteerAck::Declined {
            assert!(web.is_empty());
        } else {
            assert_eq!(web.len(), 1, "{:?}", p.notices());
            assert_eq!(web[0].covers, [steer]);
            p.publish(&web[0]);
        }
        assert_eq!(p.files_to(Surface::Telegram).len(), 1);
        assert_eq!(p.kept(&f), None, "bytes nobody needs are still kept");
    }
}

#[test]
fn a_steer_nobody_settles_keeps_no_file_for_ever() {
    let mut p = place();
    let sid = p.sid.clone();
    let f = file_at(&p.ws().join("m.glb"), b"a model");
    p.s.say("a", "make it");
    let (turn, _) = p.s.start(&sid);
    let (steer, attempt) = p.steer();
    p.s.outcome(&sid, &turn, done("", vec![f.clone()]));
    p.publish(&p.one());
    assert!(p.kept(&f).is_some());
    let path = p.dir.path().join("core.sqlite");
    p.s = Sim::reopen(&path, settings(p.dir.path()), caps(), p.s.now);
    p.s.boot(&sid);
    assert!(p.kept(&f).is_some());
    p.s.say("a", "go on");
    p.s.start(&sid);
    assert_eq!(p.kept(&f), None);
    // Its only answer went: it was told, and a later receipt changes nothing.
    let told = |p: &Place| {
        let all = p.notices();
        all.iter()
            .filter(|n| n.contains("not kept any more"))
            .count()
    };
    assert_eq!((p.s.outcome_of(&steer), told(&p)), ("unanswered".into(), 1));
    p.acknowledge(&attempt, SteerAck::Incorporated);
    assert_eq!((p.s.outcome_of(&steer), told(&p)), ("unanswered".into(), 1));
    let o = p.s.original(&steer);
    assert_eq!(o.obligation.unwrap().state, ObligationState::Released);
    assert!(p.files_to(Surface::Web).is_empty());
}

#[test]
fn a_steer_sent_again_is_answered_by_the_turn_that_still_can() {
    for next in [false, true] {
        let mut p = place();
        let sid = p.sid.clone();
        let f = file_at(&p.ws().join("m.glb"), b"a model");
        p.s.say("a", "make it");
        let (turn, _) = p.s.start(&sid);
        let (steer, attempt) = p.steer();
        p.s.outcome(&sid, &turn, done("", vec![f.clone()]));
        p.publish(&p.one());
        let path = p.dir.path().join("core.sqlite");
        p.s = Sim::reopen(&path, settings(p.dir.path()), caps(), p.s.now);
        p.s.boot(&sid);
        let t = p.s.t();
        let scope = HoldScope::Conversation { id: c("a") };
        let hold =
            p.s.core
                .place_hold(t, &scope, "test".into(), "wait".into(), 60_000, false)
                .unwrap();
        p.s.core
            .resolve(t, &steer, ResolveAction::SendAgain)
            .unwrap();
        assert!(p.kept(&f).is_some());
        if next {
            p.s.core.release_hold(t, &hold).unwrap();
            p.s.drain();
            p.s.start(&sid);
            assert_eq!(p.kept(&f), None);
        }
        p.acknowledge(&attempt, SteerAck::Incorporated);
        assert_eq!(p.files_to(Surface::Web).len(), usize::from(!next));
        let settled = p.s.outcome_of(&steer) == "settled";
        assert_eq!(settled, !next, "{:?}", p.notices());
    }
}

#[test]
fn a_resolved_steer_keeps_no_file() {
    let mut p = place();
    let sid = p.sid.clone();
    let f = file_at(&p.ws().join("m.glb"), b"a model");
    p.s.say("a", "make it");
    let (turn, _) = p.s.start(&sid);
    let (steer, attempt) = p.steer();
    p.s.outcome(&sid, &turn, done("", vec![f.clone()]));
    p.publish(&p.one());
    let path = p.dir.path().join("core.sqlite");
    p.s = Sim::reopen(&path, settings(p.dir.path()), caps(), p.s.now);
    p.s.boot(&sid);
    assert!(p.kept(&f).is_some());
    let t = p.s.t();
    p.s.core
        .resolve(t, &steer, ResolveAction::Dismissed)
        .unwrap();
    assert_eq!(p.kept(&f), None);
    p.acknowledge(&attempt, SteerAck::Incorporated);
    assert_eq!(p.s.outcome_of(&steer), "resolved");
    assert!(p.files_to(Surface::Web).is_empty());
}

#[test]
fn an_output_directory_that_is_a_link_is_refused() {
    let mut p = place();
    let outputs = p.dir.path().join("outputs");
    let mut f = file_at(&outputs.join("other/0"), b"of another session");
    std::os::unix::fs::symlink(outputs.join("other"), outputs.join(&p.sid.0)).unwrap();
    f.path = outputs.join(&p.sid.0).join("0").display().to_string();
    p.run(done("Done", vec![f]));
    assert!(p.all(DeliveryKind::File).is_empty());
    assert_eq!(p.notices(), ["[Not sent. 0: there is a link in its path.]"]);
}

#[test]
fn a_link_above_the_outputs_never_leads_to_another_store() {
    use std::os::unix::fs::symlink;
    for linked_at_start in [false, true] {
        let mut p = place();
        let outputs = p.dir.path().join("outputs");
        let second = p.dir.path().join("second");
        let mut f = file_at(&second.join(&p.sid.0).join("0"), b"of another store");
        std::fs::remove_dir(&outputs).unwrap();
        symlink(&second, &outputs).unwrap();
        if linked_at_start {
            let path = p.dir.path().join("core.sqlite");
            p.s = Sim::reopen(&path, settings(p.dir.path()), caps(), p.s.now);
            p.s.boot(&p.sid.clone());
        }
        f.path = outputs.join(&p.sid.0).join("0").display().to_string();
        p.run(done("Done", vec![f]));
        assert!(p.all(DeliveryKind::File).is_empty());
        assert!(
            p.notices()[0].starts_with("[Not sent. 0: "),
            "{:?}",
            p.notices()
        );
    }
}

#[test]
fn a_directory_above_the_workspace_may_be_a_link_but_not_become_one() {
    use std::os::unix::fs::symlink;
    let mut p = place();
    let (home, real) = (p.dir.path().join("home"), p.dir.path().join("real"));
    for dir in ["real", "other"] {
        file_at(&p.dir.path().join(dir).join("ws/m.glb"), dir.as_bytes());
    }
    symlink(&real, &home).unwrap();
    let t = p.s.t();
    let workspace = home.join("ws").display().to_string();
    p.s.core.relocate(t, &c("a"), workspace.clone()).unwrap();
    p.s.event(&p.sid.clone(), AdapterEvent::Relocated { workspace });
    let declared = |body: &[u8]| TurnFile {
        path: home.join("ws/m.glb").display().to_string(),
        bytes: body.len() as u64,
        digest: digest(body),
        ..file_at(&real.join("ws/m.glb"), b"real")
    };
    p.run(done("Done", vec![declared(b"real")]));
    assert_eq!(p.all(DeliveryKind::File).len(), 1, "{:?}", p.notices());
    std::fs::remove_file(&home).unwrap();
    symlink(p.dir.path().join("other"), &home).unwrap();
    p.run(done("Done", vec![declared(b"other")]));
    assert_eq!(p.all(DeliveryKind::File).len(), 1, "another directory's");
}

#[test]
fn a_text_shown_before_is_not_the_whole_answer_while_its_file_waits() {
    let mut p = place_with(Capabilities {
        part_audiences: false,
        ..caps()
    });
    let f = file_at(&p.ws().join("m.glb"), b"a model");
    let asked = p.s.say("a", "make it");
    let (turn, _) = p.s.start(&p.sid.clone());
    let text = "Here it is".to_string();
    let event = AdapterEvent::Message {
        turn: turn.clone(),
        number: 0,
        text,
    };
    p.s.event(&p.sid.clone(), event);
    let shown = p.s.core.pending_deliveries(Surface::Telegram);
    assert_eq!(shown.len(), 1);
    p.publish(&shown[0]);
    p.s.outcome(&p.sid.clone(), &turn, done("Here it is", vec![f]));
    assert_eq!(p.s.original(&asked).receipts.publication, None);
    p.publish(&p.one());
    assert!(p.s.original(&asked).receipts.publication.is_some());
}

#[test]
fn a_message_whose_only_answer_is_missing_is_unanswered() {
    let mut p = place();
    let mut f = file_at(&p.ws().join("m.glb"), b"a model");
    f.path = p.ws().join("gone").display().to_string();
    let (asked, _) = p.run(done("", vec![f]));
    assert_eq!(p.s.outcome_of(&asked), "unanswered");
    let open = "There is no answer for you but files that could not be sent, so this message \
                has no answer. The conversation goes on: ask again if you still need it.";
    assert_eq!(
        p.notices(),
        ["[Not sent. m.glb: it is not there any more.]", open]
    );
}
