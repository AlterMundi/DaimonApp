//! Commands of the app beside the journal (#1922): who takes them, in what
//! order, and how one nobody takes ends.
#![allow(clippy::unwrap_used)]

use daimon_engine_flag::heard::Receives;
use daimon_engine_flag::{
    COMMAND_WAIT_MS, CommandAdmission, ConversationKey, Engine, EntryPoint, FlagStore, IngressKind,
    WriterEvidence,
};
use serde_json::json;

fn key() -> ConversationKey {
    ConversationKey::new("100:8")
}

fn served() -> FlagStore {
    let mut s = FlagStore::memory().unwrap();
    s.assign(&key(), Engine::New, 1).unwrap();
    s.register_entry(&key(), "Bee", 10).unwrap();
    s
}

fn command(s: &mut FlagStore, dedup: &str, now: u64) -> CommandAdmission {
    s.admit_command(&key(), dedup, &json!({"command": "/status"}), now)
        .unwrap()
}

fn message(s: &mut FlagStore, dedup: &str, now: u64) {
    s.admit(
        &key(),
        Engine::Old,
        EntryPoint::Web,
        IngressKind::Human,
        dedup,
        &json!({}),
        now,
    )
    .unwrap();
}

fn taken(s: &mut FlagStore, now: u64, limit: usize) -> Vec<String> {
    s.claim_conversation(Engine::New, &key(), now, limit)
        .unwrap()
        .into_iter()
        .map(|e| e.dedup)
        .collect()
}

#[test]
fn a_command_keeps_its_place_among_the_journals_items() {
    let mut s = served();
    message(&mut s, "m1", 20);
    command(&mut s, "c1", 21);
    message(&mut s, "m2", 22);
    command(&mut s, "c2", 23);
    assert_eq!(taken(&mut s, 30, 2), ["m1", "c1"]);
    assert_eq!(taken(&mut s, 30, 50), ["m2", "c2"]);
    // Taken and not confirmed: again after a restart, in order; the door
    // waits for them, and so does a handover's rest.
    s.register_entry(&key(), "Bee", 40).unwrap();
    let again = s.unapplied_conversation(Engine::New, &key()).unwrap();
    assert_eq!(again.len(), 4);
    assert!(again.windows(2).all(|w| w[0].seq < w[1].seq));
    for e in &again {
        assert_eq!(s.try_direct(&key(), Engine::New, 41).unwrap(), None);
        s.ack(Engine::New, e.seq).unwrap();
    }
    assert!(s.try_direct(&key(), Engine::New, 41).unwrap().is_some());
    assert!(taken(&mut s, 42, 50).is_empty());
    assert!(s.closed_commands(43).unwrap().is_empty());
}

#[test]
fn the_same_command_is_queued_once_whatever_starts_again() {
    let mut s = served();
    let first = command(&mut s, "web:1", 20);
    s.register_entry(&key(), "Bee", 21).unwrap();
    assert_eq!(command(&mut s, "web:1", 22), first);
    assert_eq!(taken(&mut s, 23, 50), ["web:1"]);
    let known = s.admitted("web:1").unwrap().unwrap();
    s.ack(Engine::New, known.seq).unwrap();
    s.register_entry(&key(), "Bee", 24).unwrap();
    assert_eq!(command(&mut s, "web:1", 25), first);
    assert!(taken(&mut s, 26, 50).is_empty());
}

#[test]
fn only_an_entry_that_said_so_is_given_commands() {
    let mut s = FlagStore::memory().unwrap();
    assert_eq!(command(&mut s, "a", 1), CommandAdmission::OldEngine);
    s.assign(&key(), Engine::New, 1).unwrap();
    assert_eq!(command(&mut s, "a", 2), CommandAdmission::NotTaken);
    s.register_conversation(&key(), "Bee", 3).unwrap();
    assert_eq!(command(&mut s, "a", 4), CommandAdmission::NotTaken);
    s.register_entry(&key(), "Bee", 3).unwrap();
    assert!(matches!(
        command(&mut s, "a", 5),
        CommandAdmission::Queued { .. }
    ));
    // An earlier release takes the conversation over.
    s.register_conversation(&key(), "Bee", 6).unwrap();
    assert_eq!(command(&mut s, "b", 7), CommandAdmission::NotTaken);
    s.register_entry(&key(), "Bee", 8).unwrap();
    s.begin(&key(), Engine::Old, 9, 1_000).unwrap();
    assert_eq!(command(&mut s, "c", 10), CommandAdmission::Moving);
    assert_eq!(s.commands(&key()).unwrap().len(), 1);
}

#[test]
fn an_earlier_entry_sees_none_and_each_is_closed_once() {
    // (the Gateway looked while the earlier entry served, the entry had
    // started it)
    for (looked, took) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut s = served();
        command(&mut s, "c", 20);
        if took {
            assert_eq!(taken(&mut s, 21, 50), ["c"]);
            let seq = s.commands(&key()).unwrap()[0].seq;
            assert!(s.start_command(seq, false, 21).unwrap());
        }
        s.register_conversation(&key(), "Bee", 30).unwrap();
        assert!(s.journal(&key()).unwrap().is_empty());
        if looked {
            assert_eq!(s.closed_commands(31).unwrap().len(), 1);
        }
        s.register_entry(&key(), "Bee", 40).unwrap();
        assert!(taken(&mut s, 41, 50).is_empty(), "{looked} {took}");
        assert!(
            s.unapplied_conversation(Engine::New, &key())
                .unwrap()
                .is_empty()
        );
        // Until it is answered it stays owed.
        for _ in 0..2 {
            let closed = s.closed_commands(42).unwrap();
            assert_eq!(closed.len(), 1);
            assert_eq!(closed[0].uncertain, took);
        }
        let seq = s.closed_commands(43).unwrap()[0].command.seq;
        s.command_answered(seq).unwrap();
        assert!(s.closed_commands(44).unwrap().is_empty());
    }
}

#[test]
fn a_command_is_not_applied_late() {
    let mut s = served();
    command(&mut s, "c", 20);
    assert!(s.closed_commands(21).unwrap().is_empty());
    let late = 21 + COMMAND_WAIT_MS;
    // Whoever looks first: the entry does not take it, the Gateway closes it.
    assert!(taken(&mut s, late, 50).is_empty());
    assert_eq!(s.closed_commands(late).unwrap().len(), 1);
}

#[test]
fn a_conversation_that_changes_engine_leaves_none_behind() {
    let mut s = served();
    command(&mut s, "c", 20);
    let h = s.begin(&key(), Engine::Old, 21, 1_000).unwrap();
    assert!(taken(&mut s, 22, 50).is_empty());
    assert!(s.closed_commands(22).unwrap().is_empty());
    s.abort(&h.id, "test", 23).unwrap();
    assert_eq!(taken(&mut s, 24, 50), ["c"]);
    // Taken: the handover's rest waits until it is confirmed.
    let h = s.begin(&key(), Engine::Old, 25, 1_000).unwrap();
    assert!(s.at_rest(&h.id, 26).is_err());
    let seq = s.commands(&key()).unwrap()[0].seq;
    s.ack(Engine::New, seq).unwrap();
    s.at_rest(&h.id, 27).unwrap();
}

/// #1922 review of a9c83e47, 1: reserved behind an item that waits, a command
/// was not started; it expires as one nobody took, and its entry finds it
/// closed.
#[test]
fn a_reserved_command_expires_until_it_starts() {
    for entry_first in [false, true] {
        let mut s = served();
        message(&mut s, "audio", 20);
        command(&mut s, "c", 21);
        assert_eq!(taken(&mut s, 22, 50), ["audio", "c"]);
        let seq = s.commands(&key()).unwrap()[0].seq;
        assert!(s.closed_commands(23).unwrap().is_empty());
        let late = 22 + COMMAND_WAIT_MS;
        if entry_first {
            assert!(!s.start_command(seq, false, late).unwrap());
        }
        let closed = s.closed_commands(late).unwrap();
        assert_eq!(closed.len(), 1, "{entry_first}");
        assert!(!closed[0].uncertain, "nothing of it was done");
        assert!(!s.start_command(seq, false, late).unwrap());
        let left = s.unapplied_conversation(Engine::New, &key()).unwrap();
        assert_eq!(left.len(), 1, "only the audio: {left:?}");
        // Answered as not applied and compacted since: the copy its entry kept
        // starts nothing (review of 0f794d9b, 2), and the same id sent again
        // is that command, over, never a new one (review of 3c7895f4, 2).
        s.command_answered(seq).unwrap();
        s.compact(late + 2, 1).unwrap();
        let kept = s.commands(&key()).unwrap();
        assert!(kept.len() == 1 && kept[0].payload.is_null(), "{kept:?}");
        assert_eq!(s.admitted("c").unwrap().unwrap().seq, seq);
        let again = command(&mut s, "c", late + 3);
        assert_eq!(again, CommandAdmission::Queued { seq });
        assert_eq!(taken(&mut s, late + 3, 50), Vec::<String>::new());
        assert!(s.closed_commands(late + 3).unwrap().is_empty());
        for applied in [false, true] {
            assert!(!s.start_command(seq, applied, late + 3).unwrap());
        }
    }
}

/// One started and not confirmed: its entry knows whether it applied it, and
/// only without it is it uncertain.
#[test]
fn a_started_command_is_uncertain_only_without_its_entry() {
    let late = 30 + COMMAND_WAIT_MS;
    let started = || {
        let mut s = served();
        command(&mut s, "c", 20);
        taken(&mut s, 21, 50);
        let seq = s.commands(&key()).unwrap()[0].seq;
        assert!(s.start_command(seq, false, 22).unwrap());
        // Tried again soon after (the write failed): it still goes on.
        assert!(s.start_command(seq, false, 23).unwrap());
        (s, seq)
    };
    // Its entry is back too late: applied, it confirms it; else it closes it.
    let (mut s, seq) = started();
    assert!(s.start_command(seq, true, late).unwrap());
    s.ack(Engine::New, seq).unwrap();
    assert!(s.closed_commands(late).unwrap().is_empty());
    let (mut s, seq) = started();
    assert!(!s.start_command(seq, false, late).unwrap());
    assert!(!s.closed_commands(late).unwrap()[0].uncertain);
    // Nobody is back.
    let (mut s, _) = started();
    assert!(s.closed_commands(23).unwrap().is_empty());
    assert!(s.closed_commands(late).unwrap()[0].uncertain);
}

/// #1922 review of a9c83e47, 2: a change of owner closes what waited, also
/// when the conversation is back before anybody looks (an aborted one does
/// not: `a_conversation_that_changes_engine_leaves_none_behind`).
#[test]
fn a_command_does_not_survive_a_change_of_owner() {
    let mut s = served();
    command(&mut s, "c", 20);
    for (to, now) in [(Engine::Old, 21), (Engine::New, 41)] {
        let h = s.begin(&key(), to, now, 1_000).unwrap();
        s.at_rest(&h.id, now).unwrap();
        s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), now)
            .unwrap();
        s.exported(&h.id, "digest", now).unwrap();
        s.positioned(&h.id, now).unwrap();
        s.imported(&h.id, now).unwrap();
        s.verified(&h.id, true, now).unwrap();
        s.flip(&h.id, || now).unwrap();
        s.release(&h.id, now).unwrap();
    }
    s.register_entry(&key(), "Bee", 50).unwrap();
    assert!(taken(&mut s, 51, 50).is_empty());
    let closed = s.closed_commands(52).unwrap();
    assert_eq!(closed.len(), 1);
    assert!(!closed[0].uncertain);
}

/// Named again as an entry names itself, the conversation would take no
/// command any more: that is how an earlier release is known.
#[test]
fn a_renamed_conversation_still_takes_commands_and_the_gateway_takes_its_name_once() {
    let mut s = served();
    s.rename_conversation(&key(), "Plan B").unwrap();
    assert!(matches!(
        command(&mut s, "a", 20),
        CommandAdmission::Queued { .. }
    ));
    let named = s.conversation_named("#plan b").unwrap().unwrap();
    assert_eq!(named, (key(), "Plan B".to_string()));
    let [(conversation, name)] = &s.renames().unwrap()[..] else {
        panic!("not one rename");
    };
    s.rename_conversation(&key(), "Plan C").unwrap();
    s.rename_taken(conversation, name).unwrap();
    assert_eq!(s.renames().unwrap()[0].1, "Plan C", "a later one was lost");
    s.rename_taken(conversation, "Plan C").unwrap();
    assert!(s.renames().unwrap().is_empty());
}

/// What opens the Topics of a being with no Telegram says one sentence to its
/// person: the Gateway is given it once for its id, for the app.
#[test]
fn a_sentence_for_the_app_is_handed_to_the_gateway_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    drop(FlagStore::open(&store).unwrap());
    let say = |text: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_daimon-engine-flag"))
            .arg(&store)
            .args(["say-in-app", "100:9", "100:1", "opener-1", text])
            .status()
            .unwrap()
            .success()
    };
    assert!(say("It could not open.") && say("It could not open."));
    assert!(!say("Something else."));
    let given = FlagStore::open(&store)
        .unwrap()
        .gateway_pending(50)
        .unwrap();
    assert_eq!(given.len(), 1);
    let one = serde_json::to_value(&given[0]).unwrap();
    assert_eq!(one["conversation"], "100:9", "{one}");
    assert_eq!(one["surface"], "web");
    assert_eq!(one["destination"], "100:1");
    assert_eq!(one["text"], "It could not open.");
}

/// What a microphone heard waits for the entry that serves the conversation, as
/// an alert does, once for its id, and nothing out of bounds does (#2189).
#[test]
fn what_was_heard_is_journaled_once_and_within_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    knows_heard(
        &mut FlagStore::open(&path).unwrap(),
        &ConversationKey::new("100:9"),
    );
    installed(dir.path(), &[("core-b", true)]);
    let given = |more: serde_json::Value| {
        let mut all = json!({"text": "Are you there?", "place": "kitchen", "microphone": "table",
            "at": 1_798_000_000_000_u64});
        for (k, v) in more.as_object().unwrap() {
            all[k] = v.clone();
        }
        all
    };
    let heard = |id: &str, given: &serde_json::Value| {
        std::process::Command::new(env!("CARGO_BIN_EXE_daimon-engine-flag"))
            .env("DAIMON_CORE_RELEASES", dir.path().join("releases"))
            .arg(&path)
            .args(["heard", "100:9", id, &given.to_string()])
            .status()
            .unwrap()
            .success()
    };
    let whole = given(json!({"at": 1_767_225_600_000_u64, "seems": "Ana", "sure": 0.82}));
    assert!(heard("mic:1", &whole) && heard("mic:1", &whole));
    for wrong in [
        json!({"text": " "}),
        json!({"text": "x".repeat(4_001)}),
        json!({"place": ""}),
        json!({"microphone": "one\ntwo"}),
        json!({"seems": "x".repeat(81)}),
        json!({"at": 1_767_225_600}),
        json!({"at": 9_999_999_999_999_u64}),
        json!({"at": "now"}),
        json!({"sure": 0.5}),
        json!({"seems": "Ana", "sure": 1.1}),
        json!({"author": "100"}),
    ] {
        let mut given = given(json!({"at": 1_767_225_600_000_u64}));
        for (k, v) in wrong.as_object().unwrap() {
            given[k] = v.clone();
        }
        assert!(!heard("mic:2", &given), "{wrong}");
    }
    let store = FlagStore::open(&path).unwrap();
    let journal = store.journal(&ConversationKey::new("100:9")).unwrap();
    assert_eq!(journal.len(), 1);
    assert_eq!(
        (journal[0].entry, journal[0].kind),
        (EntryPoint::Alert, IngressKind::Return)
    );
    assert_eq!(
        journal[0].payload,
        json!({"module": "heard", "kind": "heard", "dedup": "mic:1", "text": "Are you there?",
            "heard": {"place": "kitchen", "microphone": "table", "at": 1_767_225_600_000_u64,
                "seems": "Ana", "sure": 0.82}})
    );
}

fn heard(id: &str) -> serde_json::Value {
    json!({"module": "heard", "kind": "heard", "dedup": id, "text": "Are you there?",
        "heard": {"place": "kitchen", "microphone": "table", "at": 1}})
}

/// Its entry is of this release, and says so as it starts.
fn knows_heard(s: &mut FlagStore, key: &ConversationKey) {
    s.assign(key, Engine::New, 0).unwrap();
    s.put_back(key, daimon_engine_flag::READS_HEARD).unwrap();
}

/// #2189: what names no conversation goes to the one that receives it, never to
/// a guess; only there the door counts it, by the hour and the day, and what is
/// past that is kept and takes no room.
#[test]
fn what_is_heard_for_the_being_goes_where_it_was_written_and_is_counted_there() {
    const HOUR: u64 = 3_600_000;
    let dir = tempfile::tempdir().unwrap();
    let releases = installed(dir.path(), &[("core-c", true)]);
    let mut s = FlagStore::memory().unwrap();
    assert_eq!(
        s.journal_heard(None, heard("m:0"), &releases, 1).unwrap(),
        None
    );
    assert_eq!(s.receives().unwrap(), None);
    let receives = Receives {
        conversation: key(),
        hour: 2,
        day: 3,
    };
    s.set_receives(&receives).unwrap();
    assert_eq!(s.receives().unwrap(), Some(receives));
    knows_heard(&mut s, &key());
    knows_heard(&mut s, &ConversationKey::new("100:9"));
    let mut hear = |to: Option<&str>, id: &str, at: u64| {
        let to = to.map(ConversationKey::new);
        let taken = s
            .journal_heard(to, heard(id), &releases, at)
            .unwrap()
            .unwrap();
        (taken.conversation.to_string(), taken.held)
    };
    let (here, t) = (key().to_string(), 100 * HOUR);
    for (id, at, held) in [
        ("m:1", t, false),
        ("m:2", t + 1, false),
        ("m:3", t + 2, true),
        ("m:3", t + HOUR + 2, true),
        ("m:4", t + HOUR + 3, false),
        // The day, now.
        ("m:5", t + 3 * HOUR, true),
        ("m:6", t + 25 * HOUR, false),
    ] {
        assert_eq!(hear(None, id, at), (here.clone(), held), "{id} at {at}");
    }
    // Named, it is the same one and the same count.
    assert_eq!(hear(Some("100:8"), "m:7", t + 25 * HOUR), (here, false));
    assert!(hear(None, "m:8", t + 25 * HOUR).1);
    // Another conversation counts none of it here: its turns do, in the core.
    for n in 0..5 {
        let id = format!("o:{n}");
        assert_eq!(hear(Some("100:9"), &id, t), ("100:9".into(), false));
    }
    let cap = |key: &ConversationKey| {
        let journal = s.journal(key).unwrap();
        journal.last().unwrap().payload["heard"]["cap"].clone()
    };
    assert_eq!(cap(&key()), json!({"hour": 2, "day": 3, "past": true}));
    assert_eq!(cap(&ConversationKey::new("100:9")), json!(null));
}

/// Nobody leaves the count by giving it by another way.
#[test]
fn what_was_heard_comes_in_only_where_it_is_counted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    installed(dir.path(), &[("core-b", true)]);
    let run_of = |releases: Option<&str>, args: &[&str]| {
        let mut flag = std::process::Command::new(env!("CARGO_BIN_EXE_daimon-engine-flag"));
        flag.env_remove("DAIMON_CORE_RELEASES");
        let releases = releases.map(|of| ("DAIMON_CORE_RELEASES", dir.path().join(of)));
        let out = flag.envs(releases).arg(&path).args(args).output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };
    let given = json!({"text": "Are you there?", "place": "kitchen", "microphone": "table",
        "at": 1_767_225_600_000_u64})
    .to_string();
    let run = |args: &[&str]| run_of(Some("releases"), args);
    let (code, said) = run_of(None, &["heard", "mic:1", &given]);
    assert_eq!(code, Some(1));
    assert!(said.contains("is of no release"), "{said}");
    let (code, said) = run(&["heard", "mic:1", &given]);
    assert_eq!(code, Some(1));
    assert!(
        said.contains("none receives what comes for the being"),
        "{said}"
    );
    assert_eq!(run(&["receives"]), (Some(0), "null\n".into()));
    assert_eq!(run(&["receives", "100:8", "0", "5"]).0, Some(1));
    assert_eq!(run(&["receives", "100:8", "1", "5"]).0, Some(0));
    // No entry that knows it served there yet.
    let (code, said) = run(&["heard", "mic:1", &given]);
    assert_eq!(code, Some(1));
    assert!(said.contains("nothing was written"), "{said}");
    knows_heard(&mut FlagStore::open(&path).unwrap(), &key());
    let (code, said) = run(&["heard", "mic:1", &given]);
    let said: serde_json::Value = serde_json::from_str(&said).unwrap();
    assert_eq!(code, Some(0));
    assert_eq!(
        (&said["conversation"], &said["held"]),
        (&json!("100:8"), &json!(false))
    );
    let forged = heard("mic:2").to_string();
    let admit = ["admit", "100:8", "old", "alert", "return", "mic:2", &forged];
    assert_eq!(run(&admit).0, Some(1));
    let asks = ["heard-answer", "100:8", "mic:1", "0", "10"];
    assert_eq!(run(&asks).0, Some(1), "no entry serves it");
}

/// An entry asks many times a second whether anything waits. When nothing does
/// it takes no turn of the one writer of the store that the whole host shares.
#[test]
fn an_idle_look_at_the_journal_waits_for_no_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    s.assign(&key(), Engine::New, 1).unwrap();
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let start = std::time::Instant::now();
    assert!(taken(&mut s, 2, 50).is_empty());
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    writer.execute_batch("COMMIT").unwrap();
    message(&mut s, "m1", 3);
    assert_eq!(taken(&mut s, 4, 50), ["m1"]);
}

/// A release that does not know what is heard is given none of it, finds none of
/// it in the journal, and what waited is there again, as it was and taken once,
/// for the one that does.
#[test]
fn what_was_heard_waits_apart_while_an_earlier_release_serves() {
    let dir = tempfile::tempdir().unwrap();
    let releases = installed(dir.path(), &[("core-c", true)]);
    let mut s = FlagStore::memory().unwrap();
    s.assign(&key(), Engine::New, 0).unwrap();
    let here = || Some(key());
    let no = s
        .journal_heard(here(), heard("m:0"), &releases, 1)
        .unwrap_err();
    assert!(no.to_string().contains("knows what is `heard`"), "{no}");
    let now = daimon_engine_flag::READS_HEARD;
    assert_eq!(s.put_back(&key(), now).unwrap(), 0);
    // One that the engine took and did not apply yet, and one that it did not take.
    s.journal_heard(here(), heard("m:1"), &releases, 1).unwrap();
    s.claim_conversation(Engine::New, &key(), 2, 9).unwrap();
    s.journal_heard(here(), heard("m:2"), &releases, 3).unwrap();
    let whole = s.journal(&key()).unwrap();
    assert_eq!(s.set_aside(&key(), now - 1).unwrap(), 2);
    assert_eq!(s.set_aside(&key(), now - 1).unwrap(), 0, "twice is as once");
    assert!(s.journal(&key()).unwrap().is_empty());
    assert!(s.journal_heard(here(), heard("m:3"), &releases, 4).is_err());
    // The earlier one goes on: what comes later takes a later place.
    let other = json!({"kind": "alert", "module": "m", "text": "t", "dedup": "a"});
    let (door, kind) = (EntryPoint::Alert, IngressKind::Return);
    s.journal_for_owner(&key(), door, kind, "a", &other, 5)
        .unwrap();
    let took = s.claim_conversation(Engine::New, &key(), 6, 9).unwrap();
    assert_eq!(took.len(), 1);
    s.ack(Engine::New, took[0].seq).unwrap();
    assert_eq!(s.put_back(&key(), now).unwrap(), 2);
    assert_eq!(s.put_back(&key(), now).unwrap(), 0);
    assert_eq!(s.journal(&key()).unwrap()[..2], whole[..]);
    let waits = s.unapplied_conversation(Engine::New, &key()).unwrap();
    assert_eq!(
        waits, whole,
        "behind what was taken since, it is still taken"
    );
    for e in waits {
        s.ack(Engine::New, e.seq).unwrap();
    }
    assert!(!s.waits(&key(), Engine::New).unwrap());
    assert!(s.journal_heard(here(), heard("m:3"), &releases, 7).is_ok());
}

/// A folder of releases, and whether each says that it keeps where something was
/// heard, with what every such folder has besides.
fn installed(at: &std::path::Path, all: &[(&str, bool)]) -> std::path::PathBuf {
    let releases = at.join("releases");
    for (name, keeps) in all {
        let bin = releases.join(name).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let heard = if *keeps { r#","heard":true"# } else { "" };
        let says = format!(
            "#!/bin/sh\ntouch \"$0.asked\"\necho '{{\"ok\":false,\"state\":6{heard}}}'\nexit 1\n"
        );
        // Not written by this process, whose other tests start programs meanwhile:
        // one of them would keep it open, and it could not be started.
        let mut put = std::process::Command::new("sh");
        put.args(["-c", "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\""]);
        put.arg(bin.join("daimon-entry")).arg(says);
        assert!(put.status().unwrap().success());
    }
    let _ = std::os::unix::fs::symlink(all[0].0, releases.join("current"));
    std::fs::write(releases.join("deploy-log.txt"), "").unwrap();
    releases
}

/// Gives one thing heard and says why not. It is in the journal where it was
/// taken, and nowhere else.
fn hears(s: &mut FlagStore, releases: &std::path::Path, id: &str) -> Result<(), String> {
    let said = s.journal_heard(Some(key()), heard(id), releases, 1);
    let journal = s.journal(&key()).unwrap();
    let there = journal.iter().any(|e| e.payload["dedup"] == id);
    assert_eq!(there, said.is_ok(), "{id}: {said:?}");
    said.map(drop).map_err(|e| e.to_string())
}

/// What is heard is taken only while every release that is installed keeps where
/// it was heard: one that does not is named, and is retired. What cannot be
/// looked at is no yes.
#[test]
fn what_is_heard_is_not_taken_while_a_release_that_would_lose_it_is_installed() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let mut s = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
    knows_heard(&mut s, &key());
    let releases = installed(dir.path(), &[("core-c", true), ("core-b", false)]);
    installed(dir.path(), &[("core-a", false)]);
    let no = hears(&mut s, &releases, "m:1").unwrap_err();
    assert!(
        no.contains(&format!("from {}: core-a, core-b.", releases.display())),
        "{no}"
    );
    std::fs::remove_dir_all(releases.join("core-a")).unwrap();
    // With no program it is none, and nobody starts it.
    std::fs::remove_file(releases.join("core-b/bin/daimon-entry")).unwrap();
    assert_eq!(hears(&mut s, &releases, "m:1"), Ok(()));
    let may = |what: &str, mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(releases.join(what), mode).unwrap();
    };
    for what in ["use.lock", "core-b/bin", ""] {
        may(what, 0o000);
        let no = hears(&mut s, &releases, "m:2").unwrap_err();
        assert!(no.contains("Permission denied"), "{what}: {no}");
        may(what, 0o755);
    }
    assert_eq!(hears(&mut s, &releases, "m:2"), Ok(()));
    std::fs::remove_file(releases.join("core-c/bin/daimon-entry")).unwrap();
    let no = hears(&mut s, &releases, "m:3").unwrap_err();
    assert!(no.contains("no release is in"), "{no}");
    let nowhere = dir.path().join("nowhere");
    assert!(hears(&mut s, &nowhere, "m:3").is_err());
}

/// The releases are looked at, and what was heard is written, with the lock of
/// `daimon-release use`: not while that one changes them, nor it meanwhile.
#[test]
fn no_release_comes_to_serve_while_something_heard_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    knows_heard(&mut s, &key());
    let releases = installed(dir.path(), &[("core-c", true)]);
    let using = std::fs::File::create(releases.join("use.lock")).unwrap();
    using.lock().unwrap();
    let no = hears(&mut s, &releases, "m:1").unwrap_err();
    assert!(no.contains("`daimon-release use` is under way"), "{no}");
    using.unlock().unwrap();
    // The store is busy, so it waits between what it read and what it writes.
    let writes = rusqlite::Connection::open(&path).unwrap();
    writes.execute_batch("BEGIN IMMEDIATE").unwrap();
    let hearing = std::thread::spawn({
        let releases = releases.clone();
        move || hears(&mut s, &releases, "m:1")
    });
    while !releases.join("core-c/bin/daimon-entry.asked").exists() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    for _ in 0..50 {
        assert!(using.try_lock().is_err(), "`use` could change them now");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    writes.execute_batch("COMMIT").unwrap();
    assert_eq!(hearing.join().unwrap(), Ok(()));
    // It is let go of. A program that another test starts just now has it too
    // until it runs, so this waits.
    using.lock().unwrap();
}

/// Nor while a program that does not say so serves any conversation, whoever is
/// named, or it is not known who does. One that nobody serves, or the old
/// engine, holds nothing.
#[test]
fn what_is_heard_is_not_taken_while_another_program_serves() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    knows_heard(&mut s, &key());
    let releases = installed(dir.path(), &[("core-c", true)]);
    let other = ConversationKey::new("100:9");
    let lock = daimon_engine_flag::writer_lock(&std::fs::canonicalize(&path).unwrap(), &other);
    let held = std::fs::File::create(&lock).unwrap();
    held.lock().unwrap();
    assert_eq!(hears(&mut s, &releases, "m:1"), Ok(()), "the old engine");
    s.assign(&other, Engine::New, 1).unwrap();
    // This program, which is of no release.
    let no = hears(&mut s, &releases, "m:2").unwrap_err();
    let process = format!("(process {},", std::process::id());
    assert!(
        no.contains("conversation 100:9 is served") && no.contains(&process),
        "{no}"
    );
    drop(held);
    assert_eq!(hears(&mut s, &releases, "m:2"), Ok(()), "closed");
    // Its lock cannot be looked at: no file has such a name.
    s.assign(&ConversationKey::new("9".repeat(300)), Engine::New, 1)
        .unwrap();
    let no = hears(&mut s, &releases, "m:3").unwrap_err();
    assert!(no.contains("is served now is not known"), "{no}");
}

/// Each thing that waits in the journal: what it says, and the id that whoever
/// brought it gave.
fn waiting(s: &FlagStore) -> Vec<(String, String)> {
    let said = |e: &daimon_engine_flag::JournalEntry, of: &str| {
        e.payload[of].as_str().unwrap_or_default().to_owned()
    };
    let journal = s.journal(&key()).unwrap();
    (journal.iter().map(|e| (said(e, "text"), said(e, "dedup")))).collect()
}

/// An alert, as `daimon-engine-flag STORE alert` writes it. Whether it is one that
/// was given before.
fn alert(s: &mut FlagStore, id: &str) -> bool {
    let payload = json!({"module": "alerts", "kind": "alert", "dedup": id, "text": "An alert"});
    let (door, kind) = (EntryPoint::Alert, IngressKind::Return);
    let given = s.journal_for_owner(&key(), door, kind, id, &payload, 2);
    again(&given.unwrap())
}

fn again(given: &daimon_engine_flag::Admission) -> bool {
    use daimon_engine_flag::Admission;
    match given {
        Admission::Journaled { duplicate, .. } => *duplicate,
        Admission::Direct { .. } => true,
    }
}

/// Who gave something says which it is, and never its id: what a microphone heard
/// and an alert under the same text are two, whichever comes first, and each given
/// again is one. No text is of the microphone alone.
#[test]
fn what_was_heard_and_an_alert_of_the_same_id_are_two_in_any_order() {
    let dir = tempfile::tempdir().unwrap();
    let releases = installed(dir.path(), &[("core-c", true)]);
    for first in ["heard", "alert"] {
        for id in ["tg:1", "heard:tg:1", "gone_back:c-e0000000004"] {
            let mut s = FlagStore::memory().unwrap();
            knows_heard(&mut s, &key());
            let hear = |s: &mut FlagStore| {
                let given = s.journal_heard(Some(key()), heard(id), &releases, 2);
                again(&given.unwrap().unwrap().admission)
            };
            for round in [false, true] {
                let orders = match first {
                    "heard" => [hear(&mut s), alert(&mut s, id)],
                    _ => [alert(&mut s, id), hear(&mut s)],
                };
                assert_eq!(orders, [round, round], "{first} {id}");
            }
            let mut there = vec![
                ("Are you there?".to_owned(), id.to_owned()),
                ("An alert".to_owned(), id.to_owned()),
            ];
            if first == "alert" {
                there.reverse();
            }
            assert_eq!(waiting(&s), there, "{first} {id}");
            let found = s.admitted(id).unwrap().unwrap();
            assert_eq!(found.payload["text"], "An alert", "{first} {id}");
        }
    }
}

/// The text that the journal keeps of something heard is nobody's: who gives the
/// same one, an alert or a command, has it, and it is another from then on. So is
/// that of a release from before, which kept the id as it was given.
#[test]
fn no_id_that_another_gives_is_taken_by_the_row_of_something_heard() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let releases = installed(dir.path(), &[("core-c", true)]);
    let mut s = FlagStore::open(&path).unwrap();
    s.register_entry(&key(), "Bee", 0).unwrap();
    knows_heard(&mut s, &key());
    let hear = |s: &mut FlagStore, id: &str| {
        let given = s.journal_heard(Some(key()), heard(id), &releases, 1);
        again(&given.unwrap().unwrap().admission)
    };
    for id in ["mic:1", "mic:2", "mic:3"] {
        assert!(!hear(&mut s, id));
    }
    let [one, two, three] = &s.journal(&key()).unwrap()[..] else {
        panic!("three were heard");
    };
    let sql = rusqlite::Connection::open(&path).unwrap();
    for (seq, as_before) in [(two.seq, "mic:2"), (three.seq, "command:c")] {
        let row = rusqlite::params![as_before, i64::try_from(seq).unwrap()];
        let n = sql.execute("UPDATE journal SET dedup = ?1 WHERE seq = ?2", row);
        assert_eq!(n.unwrap(), 1);
    }
    assert_eq!(s.journal_applied(&key(), &one.dedup).unwrap(), None);
    assert!(!alert(&mut s, &one.dedup));
    assert!(!alert(&mut s, "mic:2"));
    command(&mut s, "c", 2);
    for id in ["mic:1", "mic:2", "mic:3"] {
        assert!(hear(&mut s, id), "{id} was heard already");
    }
    assert!(alert(&mut s, "mic:2"), "it was given already");
    let given: Vec<String> = waiting(&s).into_iter().map(|(_, id)| id).collect();
    assert_eq!(given, ["mic:1", "mic:2", "mic:3", &one.dedup, "mic:2"]);
    let all = s.claim_conversation(Engine::New, &key(), 3, 50).unwrap();
    assert_eq!(all.len(), 6, "each is taken, and the command");
}

/// What was set aside comes back also where somebody gave its text meanwhile.
#[test]
fn what_was_heard_comes_back_beside_what_the_earlier_release_took_under_its_text() {
    let dir = tempfile::tempdir().unwrap();
    let releases = installed(dir.path(), &[("core-c", true)]);
    let mut s = FlagStore::memory().unwrap();
    knows_heard(&mut s, &key());
    s.journal_heard(Some(key()), heard("tg:1"), &releases, 1)
        .unwrap();
    let text = s.journal(&key()).unwrap()[0].dedup.clone();
    let number = daimon_engine_flag::READS_HEARD;
    s.set_aside(&key(), number - 1).unwrap();
    for id in ["tg:1", &text] {
        assert!(!alert(&mut s, id));
    }
    assert_eq!(s.put_back(&key(), number).unwrap(), 1);
    let given: Vec<String> = waiting(&s).into_iter().map(|(_, id)| id).collect();
    assert_eq!(given, ["tg:1", "tg:1", &text]);
}
