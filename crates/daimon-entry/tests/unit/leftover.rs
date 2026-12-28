//! What is known of a process before it is ended is the same wherever it is
//! told: the health, the alert, the notice in the topic and the command.

use std::io::{BufRead as _, BufReader};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};

use daimon_core::contract::AdapterEvent;
use daimon_core::lease::{Lease, Place};
use daimon_core::model::Surface;

use super::*;
use crate::alerts;
use crate::ledger::sim::{Sim, caps, config as core_config};

/// The worker's process: a child that has the lock open, as a worker does.
struct Worker {
    child: std::process::Child,
    process: ProcessId,
}

impl Worker {
    fn signal(&self, sent: rustix::process::Signal) {
        let pid = rustix::process::Pid::from_child(&self.child);
        rustix::process::kill_process(pid, sent).unwrap_or_else(|e| panic!("{e}"));
        while self.process.goes_on() == (sent == rustix::process::Signal::STOP) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

/// What the worker answers now, and what that says.
fn answers() -> [(&'static str, Option<Value>, Option<bool>); 4] {
    let said = |unsaved, rests| Some(json!({ "unsaved": unsaved, "rests": rests }));
    [
        ("silent", None, None),
        ("has one", said(true, true), Some(true)),
        ("has none", said(false, true), Some(false)),
        ("has none and works", said(false, false), None),
    ]
}

#[test]
fn every_surface_says_the_same_of_a_holder() {
    let dir = ok(tempfile::tempdir());
    let state = dir.path().join("adapter");
    ok(std::fs::create_dir(&state));
    let lock = ok(std::fs::File::create(state.join("adapter-x.lock")));
    let child = std::process::Command::new("sleep")
        .arg("600")
        .stdout(lock)
        .spawn();
    let child = ok(child);
    let process = ok(ProcessId::of_child(&child)).unwrap_or_else(|| panic!("it is gone"));
    let worker = Worker { child, process };
    let p = &worker.process;
    // It lets go what this test had open once it runs its own program.
    while p.writes_in(&state).is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let socket = dir.path().join("s");
    let said = Arc::new(Mutex::new(Value::Null));
    let (listener, reply) = (ok(UnixListener::bind(&socket)), said.clone());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut asked = String::new();
            let _ = BufReader::new(&stream).read_line(&mut asked);
            let _ = writeln!(stream, "{}", ok(reply.lock()));
        }
    });
    let mut seen = 0;
    for (answer, reply, now) in answers() {
        for (file, kept, restart, stopped) in
            (0..16).map(|n| (n & 1 > 0, n & 2 > 0, n & 4 > 0, n & 8 > 0))
        {
            let case =
                format!("{answer}, file {file}, kept {kept}, restart {restart}, stopped {stopped}");
            // One that is stopped answers nothing.
            let now = now.filter(|_| !stopped);
            let expected = now.or((file || kept).then_some(true));
            let path = dir.path().join(seen.to_string());
            ok(std::fs::create_dir(&path));
            let config: Config = ok(serde_json::from_value(json!({
                "dir": path, "adapter": {"program": "a", "profile": "p"},
                "conversation": {"id": "c1", "name": "x", "harness": "x"},
                "flag_store": path.join("flag"), "telegram": "http://127.0.0.1:1/bot",
                "status": "127.0.0.1:0", "ready_file": path.join("ready"), "human": "100",
                "being": "b", "embodiment": "e"
            })));
            let store = path.join("core.sqlite");
            let mut s = Sim::with(core_config(), ok(Store::open(&store)), caps());
            let session = s.conversation("c1", "x");
            s.say("c1", "Work");
            let by = |unwritten| Holder {
                pid: p.pid,
                start: p.start,
                stopped,
                session: Some(session.clone()),
                unwritten,
            };
            let fails = |s: &mut Sim, holder: Holder| {
                let event = AdapterEvent::OpenFailed {
                    reason: "it may still write it".into(),
                    ended: false,
                    account: false,
                    gone: false,
                    waits: true,
                    holder: Some(holder),
                };
                s.event(&session, event);
            };
            if kept {
                fails(&mut s, by(Some(true)));
            }
            if restart {
                let at = s.now + 1_000;
                drop(s);
                s = Sim::reopen(&store, core_config(), caps(), at);
            }
            // What the worker that waits hears and reads, as it tells it.
            let record = Lease {
                worker: Some(p.clone()),
                session: Some(session.clone()),
                place: Some(ok(Place::of(&state))),
                socket: if reply.is_some() {
                    socket.clone()
                } else {
                    dir.path().join("none")
                },
                ..Lease::default()
            };
            ok(record.write(&state.join("adapter-x.owner")));
            *ok(said.lock()) = reply.clone().unwrap_or_default();
            lease::say_unwritten(&state, p, file);
            if stopped {
                worker.signal(rustix::process::Signal::STOP);
            }
            let heard = lease::says_unwritten(&state, &session.0, p, ASK);
            assert_eq!(heard, now, "{case}");
            let heard = lease::known_unwritten(heard, lease::unwritten(&state, p));
            fails(&mut s, by(heard));
            while s.obs().conversations[0].failed_opens < 2 {
                let ended = s.ended.len();
                while s.ended.len() == ended {
                    s.advance(60_000);
                }
                s.exit(&session);
                fails(&mut s, by(heard));
            }

            let known = Known::of(&config, &state, &session.0, p);
            assert_eq!(
                (known.unwritten, known.stopped),
                (expected, stopped),
                "{case}"
            );
            let needs = known.needs();
            let person = needs
                .as_ref()
                .is_some_and(|n| n.contains("a person's word"));
            assert_eq!(person, stopped || expected == Some(true), "{case}");
            assert_eq!(
                needs.is_none(),
                !stopped && expected == Some(false),
                "{case}"
            );
            let (obs, at) = (s.obs(), Path::new("/e.json"));
            let health = &alerts::holders(&obs, "c1", at)[0];
            assert_eq!(
                (&health["needs"], &health["unwritten"]),
                (&json!(needs), &json!(expected)),
                "{case}"
            );
            let alert = alerts::held(&obs, "c1", at, &alerts::State::default()).unwrap_or_default();
            let how = needs.unwrap_or_else(|| "See first whether it is at work".into());
            assert!(alert.contains(&how), "{case}: {alert}");
            assert_eq!(
                alert.contains("its end loses it"),
                expected == Some(true),
                "{case}: {alert}"
            );
            let told = s.core.pending_deliveries(Surface::Telegram);
            let [told] = &told[..] else {
                panic!("{case}: {} notices", told.len())
            };
            let words = match expected {
                Some(true) => "Ending it loses that answer",
                Some(false) => "Nothing is lost",
                None => "It is not known",
            };
            assert!(told.text.contains(words), "{case}: {}", told.text);

            if stopped {
                worker.signal(rustix::process::Signal::CONT);
            }
            seen += 1;
        }
    }
    assert_eq!(seen, 64);
}

/// What the entry keeps may say that an answer is lost: where it cannot be read
/// the end is a person's, and no dead end.
#[test]
fn what_cannot_be_read_is_not_taken_for_unknown() {
    let known = |unread| Known {
        stopped: false,
        unwritten: None,
        unread,
    };
    assert!(known(true).takes_a_person() && !known(false).takes_a_person());
    assert_eq!(known(true).flags(), known(false).flags());
    let dir = ok(tempfile::tempdir());
    let store = dir.path().join("core.sqlite");
    assert!(!ok(Store::keeps_unwritten(&store, 1, 1)));
    ok(std::fs::write(
        &store,
        "nothing of the kind, and long enough to be read",
    ));
    assert!(Store::keeps_unwritten(&store, 1, 1).is_err());
}
