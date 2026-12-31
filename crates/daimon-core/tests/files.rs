//! The files a turn made (#1555, #1631): kept with the outcome, sent once to
//! whom they are for, and never lost in silence.

mod common;
#[path = "common/place.rs"]
mod place;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{AdapterEvent, Capabilities, Request, SteerAck};
use daimon_core::events::EventKind;
use daimon_core::files::{MAX_FILE_BYTES, digest};
use daimon_core::ids::{HarnessName, HumanId, OriginalId};
use daimon_core::model::{
    Audience, Delivery, DeliveryKind, DeliveryState, InputKind, ObligationState, RefusalReason,
    ResolveAction, Surface, TurnFile, TurnResult,
};
use place::{Place, done, file_at, place, place_with, private, settings};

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
        // In Spanish and in English: the core does not know the
        // conversation's language (the `BrainStorm` conversation, 2026-12-20).
        let told = "[No puedo confirmar que m.glb haya llegado. Queda guardado y no lo vuelvo a enviar por mi cuenta.]\n\
                    [I cannot confirm that m.glb arrived. It is kept and not sent again by itself.]";
        assert_eq!(p.notices(), [told], "restart: {restart}");
        let pending = p.s.core.pending_deliveries(Surface::Telegram);
        assert!(pending.iter().all(|d| d.kind != DeliveryKind::File));
        // Only a human sends it again; a dismissed one is dropped.
        for (action, kept) in [
            (ResolveAction::SendAgain, true),
            (ResolveAction::Dismissed, false),
        ] {
            let t = p.s.t();
            let by = daimon_core::model::Author::Module {
                name: "test".into(),
            };
            let attempt = p.one().state.attempt().unwrap();
            p.s.core
                .resolve_delivery(
                    t,
                    (&d.id, &attempt),
                    action,
                    by,
                    "looked at Telegram".into(),
                )
                .unwrap();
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
        kept_at: None,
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
            wake: daimon_core::model::WakeClass::Evidence,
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
            p.s.event(
                &sid,
                AdapterEvent::Steered {
                    attempt,
                    ack,
                    unread: false,
                },
            );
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

/// #1844: a file the surface kept for the session to open by its path stays
/// with its original (its bytes are needed until it settles) and is not given
/// to the harness, nor counted in what a turn brings together.
#[test]
fn a_kept_file_stays_with_its_original_and_is_not_given() {
    let mut p = place();
    let sid = p.sid.clone();
    let file = |n: usize, kept_at: Option<&str>| daimon_core::model::Attachment {
        name: format!("{n}.m4a"),
        media_type: "audio/mp4".into(),
        bytes: 90 << 20,
        digest: format!("sha256:{n}"),
        kept_at: kept_at.map(Into::into),
    };
    let mut sent = Vec::new();
    for attachments in [
        vec![file(1, Some("/w/incoming/1.m4a"))],
        vec![file(2, Some("/w/incoming/2.m4a"))],
    ] {
        let t = p.s.t();
        let incoming = daimon_core::engine::Incoming {
            conversation: c("a"),
            author: human(),
            surface: Surface::Telegram,
            kind: InputKind::File,
            text: "[kept at /w/incoming]".into(),
            attachments,
            return_address: daimon_core::model::ReturnAddress {
                surface: Surface::Telegram,
                conversation: "a".into(),
                message: None,
            },
            audience: Audience::Everyone,
            dedup: None,
            envelope: None,
            wake: daimon_core::model::WakeClass::Evidence,
        };
        sent.push(p.s.core.receive(t, incoming).unwrap().original);
    }
    p.s.drain();
    assert_eq!(p.s.core.attached().len(), 2, "kept until they settle");
    let (turn, mut inputs) = p.s.start(&sid);
    while let Some(Request::Steer { input, .. }) =
        p.s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    {
        inputs.push(input);
    }
    assert!(
        inputs.iter().all(|i| i.attachments.is_empty()),
        "{inputs:?}"
    );
    let given: Vec<_> = inputs.iter().map(|i| &i.original).collect();
    assert_eq!(
        given,
        sent.iter().collect::<Vec<_>>(),
        "neither waits for a turn of its own"
    );
    p.s.complete(&sid, &turn, "ok");
}

/// The review of #1850 round 2 (Sabio Astra), finding 1: an original whose
/// turn ended uncertain (or in reconciliation) still waits for the human,
/// who may send it again: its kept file is protected from eviction and from
/// a downgrade until that decision, and no longer after a dismissal.
#[test]
fn a_kept_file_of_an_uncertain_original_waits_for_the_human() {
    let mut p = place();
    let sid = p.sid.clone();
    let t = p.s.t();
    let incoming = daimon_core::engine::Incoming {
        conversation: c("a"),
        author: human(),
        surface: Surface::Telegram,
        kind: InputKind::File,
        text: "[kept at /w/incoming]".into(),
        attachments: vec![daimon_core::model::Attachment {
            name: "1.m4a".into(),
            media_type: "audio/mp4".into(),
            bytes: 90 << 20,
            digest: "sha256:1".into(),
            kept_at: Some("/w/incoming/1.m4a".into()),
        }],
        return_address: daimon_core::model::ReturnAddress {
            surface: Surface::Telegram,
            conversation: "a".into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: None,
        envelope: None,
        wake: daimon_core::model::WakeClass::Evidence,
    };
    let sent = p.s.core.receive(t, incoming).unwrap().original;
    p.s.drain();
    let (turn, _) = p.s.start(&sid);
    p.s.outcome(&sid, &turn, daimon_core::model::TurnResult::Uncertain);
    p.s.drain();
    assert_eq!(
        p.s.core.kept_waiting(),
        vec![sent.clone()],
        "kept for a resend"
    );
    assert!(p.s.core.attached().contains("sha256:1"), "not evicted");
    let t = p.s.t();
    let dismissed = daimon_core::model::ResolveAction::Dismissed;
    p.s.core.resolve(t, &sent, dismissed).unwrap();
    p.s.drain();
    assert!(p.s.core.kept_waiting().is_empty(), "settled by the human");
    assert!(p.s.core.attached().is_empty());
}

/// A voice original is never let go without its text: one that nobody wrote
/// down keeps its sound after it settles; one with its transcript, and any
/// other file, do not hold theirs.
#[test]
fn a_voice_that_nobody_wrote_down_keeps_its_sound_for_good() {
    for (name, kind, kept) in [
        ("voice.ogg", InputKind::File, true),
        ("voice.ogg", InputKind::VoiceTranscript, false),
        ("song.ogg", InputKind::File, false),
    ] {
        let mut p = place();
        let sid = p.sid.clone();
        let t = p.s.t();
        let incoming = daimon_core::engine::Incoming {
            conversation: c("a"),
            author: human(),
            surface: Surface::Telegram,
            kind,
            text: "[kept at /w/incoming]".into(),
            attachments: vec![daimon_core::model::Attachment {
                name: name.into(),
                media_type: "audio/ogg".into(),
                bytes: 9000,
                digest: "sha256:1".into(),
                kept_at: Some("/w/incoming/1.ogg".into()),
            }],
            return_address: daimon_core::model::ReturnAddress {
                surface: Surface::Telegram,
                conversation: "a".into(),
                message: None,
            },
            audience: Audience::Everyone,
            dedup: None,
            envelope: None,
            wake: daimon_core::model::WakeClass::Evidence,
        };
        let sent = p.s.core.receive(t, incoming).unwrap().original;
        p.s.drain();
        assert!(p.s.core.attached().contains("sha256:1"));
        let (turn, _) = p.s.start(&sid);
        p.s.outcome(&sid, &turn, daimon_core::model::TurnResult::Uncertain);
        p.s.drain();
        let t = p.s.t();
        let dismissed = daimon_core::model::ResolveAction::Dismissed;
        p.s.core.resolve(t, &sent, dismissed).unwrap();
        p.s.drain();
        assert!(p.s.core.kept_waiting().is_empty(), "settled");
        assert_eq!(p.s.core.attached().contains("sha256:1"), kept, "{name}");
    }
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
    // One place: it is told there once.
    let told = "[Not sent. x: it is outside the workspace.]";
    assert_eq!(p.notices().iter().filter(|n| *n == told).count(), 1);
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
        // The steer shares the turn's place: the file sent there answers it
        // too, and is never sent twice.
        let web = p.files_for(&steer);
        if ack == SteerAck::Declined {
            assert!(web.is_empty());
        } else {
            assert_eq!(web.len(), 1, "{:?}", p.notices());
            p.publish_pending(&web[0]);
        }
        assert_eq!(p.all(DeliveryKind::File).len(), 1);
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
    p.restart();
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
    assert!(p.files_for(&steer).is_empty());
}

/// Review of #2158, round 4: whom an answer speaks to may change while a
/// message that was sent into its turn has no answer, and no longer than that.
/// Where nobody can say it any more, each part of it says that.
#[test]
fn whom_an_answer_speaks_to_is_open_as_long_as_a_steer_is() {
    use daimon_core::model::SpeaksTo::{Paired, Unknown};
    for (end, speaks_to) in [
        ("taken", Paired),
        ("declined", Paired),
        ("asked in vain", Unknown),
        ("does not open", Unknown),
        ("replaced", Unknown),
    ] {
        let mut p = place();
        let sid = p.sid.clone();
        let f = file_at(&p.ws().join("m.glb"), b"a model");
        p.s.say("a", "make it");
        let (turn, _) = p.s.start(&sid);
        let (_, attempt) = p.steer();
        assert!(!p.s.core.may_answer_more(&turn), "{end}: it runs");
        p.s.outcome(&sid, &turn, done("Done", vec![f]));
        let said = |p: &Place| {
            let of_turn = |d: &Delivery| d.turn.as_ref() == Some(&turn);
            let all = p.s.obs().deliveries.into_iter().filter(of_turn);
            all.map(|d| d.speaks_to).collect::<Vec<_>>()
        };
        assert!(p.s.core.may_answer_more(&turn), "{end}");
        assert_eq!(said(&p), [Some(Paired); 2], "{end}");
        match end {
            "taken" => p.acknowledge(&attempt, SteerAck::Incorporated),
            "declined" => p.acknowledge(&attempt, SteerAck::Declined),
            "replaced" => {
                let (t, other) = (p.s.t(), HarnessName::new("other"));
                (p.s.core
                    .select_harness(t, &c("a"), other, Some(human()), None))
                .unwrap();
            }
            _ => {
                let path = p.dir.path().join("core.sqlite");
                p.s = Sim::reopen(&path, settings(p.dir.path()), caps(), p.s.now);
                assert!(p.s.core.may_answer_more(&turn), "{end}: kept");
                if end == "does not open" {
                    let failed = AdapterEvent::OpenFailed {
                        holder: None,
                        reason: "not now".into(),
                        ended: false,
                        account: false,
                        gone: false,
                        waits: false,
                    };
                    p.s.event(&sid, failed);
                } else {
                    p.s.boot(&sid);
                }
            }
        }
        assert!(!p.s.core.may_answer_more(&turn), "{end}: it is over");
        assert_eq!(said(&p), [Some(speaks_to); 2], "{end}");
    }
}

/// Review of #1711, round 7: sending a message again retires its earlier
/// attempt, whatever the turn of that one had for it.
#[test]
fn a_steer_sent_again_is_answered_by_its_last_attempt_only() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum First {
        Refused,
        Empty,
        Private,
        Text,
        File,
    }
    use First::{Empty, File, Private, Refused, Text};
    let runs = [Refused, Empty, Private, Text, File];
    for (first, second_is_text) in runs.into_iter().zip([false; 5]).chain([(Private, true)]) {
        let mut p = place();
        let sid = p.sid.clone();
        let f = file_at(&p.ws().join("f.glb"), b"the first");
        let g = file_at(&p.ws().join("g.glb"), b"the second");
        p.s.say("a", "make it");
        let (turn, _) = p.s.start(&sid);
        let (steer, old) = p.steer();
        let result = match first {
            Refused => {
                std::fs::remove_file(&f.path).unwrap();
                done("", vec![f.clone()])
            }
            Empty => done("", Vec::new()),
            Private => private("for one person"),
            Text => done("Done", Vec::new()),
            File => done("", vec![f.clone()]),
        };
        p.s.outcome(&sid, &turn, result);
        for d in p.files_besides(&steer) {
            p.publish(&d);
        }
        p.restart();
        let t = p.s.t();
        p.s.core
            .resolve(t, &steer, ResolveAction::SendAgain)
            .unwrap();
        p.s.drain();
        assert_eq!(p.kept(&f), None, "{first:?}: kept for a retired attempt");
        let (turn, inputs) = p.s.start(&sid);
        assert_eq!(inputs.len(), 1);
        let before = (p.s.original(&steer).phase, p.notices());
        p.acknowledge(&old, SteerAck::Incorporated);
        let after = (p.s.original(&steer).phase, p.notices());
        assert_eq!(after, before, "{first:?}: a retired attempt changed it");
        let second = if second_is_text {
            done("The second", Vec::new())
        } else {
            done("", vec![g.clone()])
        };
        p.s.outcome(&sid, &turn, second);
        let web: Vec<Delivery> = p.s.obs().deliveries;
        let web: Vec<&Delivery> = web
            .iter()
            .filter(|d| d.covers.contains(&steer) && d.kind != DeliveryKind::Notice)
            .collect();
        let [answer] = web[..] else {
            panic!("{first:?}: {web:?}");
        };
        let file = answer.file.as_ref().map(|f| &f.digest);
        assert_eq!(file, (!second_is_text).then_some(&g.digest));
        p.publish(answer);
        assert_eq!(p.s.outcome_of(&steer), "settled", "{first:?}");
    }
}

/// The next turn waits for the answer to a steer of the one before, not for a
/// late word about some other turn.
#[test]
fn a_late_word_about_another_turn_does_not_end_the_wait_for_a_steer() {
    let mut p = place();
    let sid = p.sid.clone();
    let f = file_at(&p.ws().join("m.glb"), b"a model");
    p.s.say("a", "make it");
    p.s.start(&sid);
    let (_, cut) = p.steer();
    p.restart();
    p.s.say("a", "go on");
    let (turn, _) = p.s.start(&sid);
    let (steer, attempt) = p.steer();
    p.s.outcome(&sid, &turn, done("", vec![f.clone()]));
    p.publish(&p.one());
    p.s.say("a", "and more");
    p.acknowledge(&cut, SteerAck::Incorporated);
    assert!(p.s.take_prepare(&sid).is_none());
    p.acknowledge(&attempt, SteerAck::Incorporated);
    let [file] = &p.files_for(&steer)[..] else {
        panic!("{:?}", p.notices());
    };
    assert!(file.covers.contains(&steer));
    assert!(p.s.take_prepare(&sid).is_some());
}

/// The last attempt of a message says late that it was part of a turn that has
/// nothing for it: it has no answer, at once, and that is told once.
#[test]
fn a_late_steer_of_a_turn_without_an_answer_for_it_is_never_accepted() {
    for refused in [false, true] {
        let mut p = place();
        let sid = p.sid.clone();
        p.s.say("a", "make it");
        let (turn, _) = p.s.start(&sid);
        let (steer, attempt) = p.steer();
        let outside = file_at(&p.dir.path().join("elsewhere/x"), b"not yours");
        let files = refused.then_some(outside).into_iter().collect();
        p.s.outcome(&sid, &turn, done("", files));
        let events = |p: &Place, after| p.s.core.store().events_after(after, 1_000).unwrap();
        let seen = events(&p, 0).last().unwrap().0;
        p.acknowledge(&attempt, SteerAck::Incorporated);
        p.acknowledge(&attempt, SteerAck::Incorporated);
        let late = events(&p, seen).into_iter();
        let phases: Vec<String> = late
            .filter_map(|(_, e)| match e.kind {
                EventKind::PhaseChanged { original, phase } if original == steer => Some(phase),
                _ => None,
            })
            .collect();
        assert_eq!(phases, ["unanswered"]);
        let of_web = |d: &Delivery| d.covers.contains(&steer);
        let told: Vec<Delivery> = p.s.obs().deliveries.into_iter().filter(of_web).collect();
        let without = told.iter().filter(|d| d.text.contains("has no answer"));
        // A refused file is told once at the place, with the turn's answer.
        assert_eq!((without.count(), told.len()), (1, 1));
    }
}

/// Review of #1711, round 5: the files of an older turn go with the attempt
/// that was sent into it, not with the message.
#[test]
fn a_steer_sent_again_waits_for_the_file_of_its_last_turn() {
    for older in [true, false] {
        let mut p = place();
        let sid = p.sid.clone();
        let f = file_at(&p.ws().join("f.glb"), b"the first");
        let g = file_at(&p.ws().join("g.glb"), b"the second");
        let publish = |p: &mut Place, steer: &OriginalId| {
            for d in p.files_besides(steer) {
                if d.state == DeliveryState::Pending {
                    p.publish(&d);
                }
            }
        };
        p.s.say("a", "make it");
        let (first, _) = p.s.start(&sid);
        let (steer, _) = p.steer();
        let files = older.then(|| f.clone()).into_iter().collect();
        p.s.outcome(&sid, &first, done("Done", files));
        publish(&mut p, &steer);
        p.restart();
        let t = p.s.t();
        p.s.core
            .resolve(t, &steer, ResolveAction::SendAgain)
            .unwrap();
        p.s.drain();
        let (refused, _) = p.s.take_prepare(&sid).unwrap();
        let busy = TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        };
        p.s.outcome(&sid, &refused, busy);
        p.s.say("a", "another");
        let (second, _) = p.s.start(&sid);
        p.s.advance(600);
        let attempt = p.offered();
        p.s.outcome(&sid, &second, done("", vec![g.clone()]));
        publish(&mut p, &steer);
        p.restart();
        assert_eq!(p.kept(&f), None);
        assert!(p.kept(&g).is_some(), "with the older file: {older}");
        p.acknowledge(&attempt, SteerAck::Incorporated);
        let web = p.files_for(&steer);
        assert_eq!(web.len(), 1, "{:?}", p.notices());
        assert_eq!(web[0].file.as_ref().unwrap().digest, g.digest);
        p.publish_pending(&web[0]);
        assert_eq!(
            (p.kept(&g), p.s.outcome_of(&steer)),
            (None, "settled".into())
        );
    }
}

/// No turn comes after the last one of a session that was replaced.
#[test]
fn a_steer_of_a_replaced_session_keeps_no_file() {
    let mut p = place();
    let sid = p.sid.clone();
    let f = file_at(&p.ws().join("m.glb"), b"a model");
    p.s.say("a", "make it");
    let (turn, _) = p.s.start(&sid);
    let (steer, _) = p.steer();
    p.s.outcome(&sid, &turn, done("", vec![f.clone()]));
    p.publish(&p.one());
    let t = p.s.t();
    p.s.core
        .select_harness(t, &c("a"), HarnessName::new("other"), Some(human()), None)
        .unwrap();
    assert_eq!(
        (p.kept(&f), p.s.outcome_of(&steer)),
        (None, "unanswered".into())
    );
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
    p.restart();
    assert!(p.kept(&f).is_some());
    let t = p.s.t();
    p.s.core
        .resolve(t, &steer, ResolveAction::Dismissed)
        .unwrap();
    assert_eq!(p.kept(&f), None);
    p.acknowledge(&attempt, SteerAck::Incorporated);
    assert_eq!(p.s.outcome_of(&steer), "resolved");
    assert!(p.files_for(&steer).is_empty());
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
