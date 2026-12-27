use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use daimon_core::events::EventKind;
use daimon_core::host::{Host, Launcher};
use daimon_core::ids::{HarnessName, SessionId, SystemClock, Timestamp};
use daimon_core::model::{ReturnAddress, Surface};
use daimon_core::{Core, Store};

use super::*;
use crate::Config;

struct NoHarness;
impl Launcher for NoHarness {
    fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
        None
    }
}

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

fn run(config: &str, more: &[&str]) -> Result<Value, (i32, String)> {
    let args: Vec<String> = std::iter::once(config)
        .chain(more.iter().copied())
        .map(str::to_string)
        .collect();
    let (path, body) = invocation(&args)?;
    ask(path, PATH, &body).map(|out| ok(serde_json::from_str(&out)))
}

/// Two messages cut between `sending` and their POST: listed and settled
/// through the running entry, one each way, journaled with who and why.
#[test]
fn the_operator_settles_uncertain_deliveries_through_the_running_entry() {
    let dir = ok(tempfile::tempdir());
    let secret_file = dir.path().join("control.secret");
    ok(std::fs::write(&secret_file, "k".repeat(40)));
    ok(std::fs::set_permissions(
        &secret_file,
        std::fs::Permissions::from_mode(0o600),
    ));
    let raw = json!({
        "dir": dir.path(), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
        "flag_store": dir.path().join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.path().join("ready"),
        "human": "100", "being": "b", "embodiment": "e", "control_secret": secret_file,
    });
    let config_file = dir.path().join("config.json").display().to_string();
    ok(std::fs::write(&config_file, raw.to_string()));
    let config: Config = ok(serde_json::from_value(raw));
    let open = {
        let config = config.clone();
        move || {
            let store = ok(Store::open(&config.dir.join("core.sqlite")));
            let mut core = ok(Core::open(
                store,
                crate::core_config(&config),
                Timestamp::now(),
            ));
            ok(crate::prepare(&mut core, &config, None));
            core
        }
    };
    let mut core = open();
    for text in ["first words", "second words", "third words"] {
        let to = ReturnAddress {
            surface: Surface::Telegram,
            conversation: "100:8".into(),
            message: None,
        };
        ok(core.notify(Timestamp::now(), to, text.into()));
    }
    let owed = core.pending_deliveries(Surface::Telegram);
    let id = |words: &str| {
        let d = owed.iter().find(|d| d.text == words);
        d.unwrap_or_else(|| panic!("{words}")).id.clone()
    };
    let (first, second, third) = (id("first words"), id("second words"), id("third words"));
    ok(core.delivery_sending(Timestamp::now(), &first));
    ok(core.delivery_sending(Timestamp::now(), &second));
    drop(core); // the cut

    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let host = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut host = Host::new(open(), Box::new(NoHarness), Box::new(SystemClock));
            let _ = tx.send(host.handle());
            let _ = host.run(|| stop.load(Ordering::Relaxed));
        })
    };
    let handle = ok(rx.recv());
    let listener = ok(TcpListener::bind("127.0.0.1:0"));
    let addr = ok(listener.local_addr());
    let control = ok(crate::operator::control_secret(&config));
    {
        let handle = handle.clone();
        std::thread::spawn(move || {
            http::serve(&listener, move |req| {
                serve(&handle, "100:8", control.as_deref(), req)
                    .unwrap_or_else(|| answer(404, "not found"))
            });
        });
    }
    ok(std::fs::write(
        &config.ready_file,
        json!({ "status": addr.to_string() }).to_string(),
    ));
    match http::post(
        &format!("http://{addr}{PATH}"),
        &[("Authorization", "Bearer wrong")],
        b"{}",
        std::time::Duration::from_secs(10),
    ) {
        http::Sent::Answered { status, .. } => assert_eq!(status, 401),
        other => panic!("{other:?}"),
    }

    let listed = ok(run(&config_file, &[]));
    let words: Vec<_> = ok(listed["uncertain"].as_array().ok_or("no list"))
        .iter()
        .map(|d| (d["first_words"].clone(), d["part"].clone()))
        .collect();
    assert_eq!(words.len(), 2, "{listed}");
    assert!(words.contains(&(json!("first words"), json!("1/1"))));
    assert!(listed["uncertain"][0]["since"].is_u64(), "{listed}");

    let revision = |id: &DeliveryId| {
        let listed = ok(run(&config_file, &[]));
        let all = listed["uncertain"].as_array().cloned().unwrap_or_default();
        let one = all.iter().find(|d| d["id"] == id.0);
        one.and_then(|d| d["revision"].as_str())
            .unwrap_or_else(|| panic!("{id}: {listed}"))
            .to_string()
    };
    let settle_at = |id: &DeliveryId, revision: &str, how: &str| {
        let more = [
            "--resolve",
            &id.0,
            "--revision",
            revision,
            "--as",
            how,
            "--reason",
            "I looked",
        ];
        run(&config_file, &more)
    };
    let (at_first, at_second) = (revision(&first), revision(&second));
    assert_ne!(at_first, at_second);
    let settle = |id: &DeliveryId, how: &str| {
        let at = if *id == second { &at_second } else { &at_first };
        settle_at(id, at, how)
    };
    // What is only owed, or not of here, is refused.
    for id in [&third, &DeliveryId::new("d-none")] {
        let refused = settle(id, "send-again").unwrap_err();
        assert!(refused.0 == 1 && refused.1.contains("409"), "{refused:?}");
    }
    ok(settle(&first, "arrived"));
    ok(settle(&second, "send-again"));
    let twice = settle(&first, "send-again").unwrap_err();
    assert!(twice.1.contains("409"), "{twice:?}");
    assert_eq!(ok(run(&config_file, &[])), json!({ "uncertain": [] }));

    let (owed, journal) = call(&handle, |core, _| {
        let owed = core.pending_deliveries(Surface::Telegram);
        let owed: Vec<_> = owed.into_iter().map(|d| d.id).collect();
        let events = ok(core.store().events_after(0, 10_000));
        let settled: Vec<_> = events
            .into_iter()
            .filter_map(|(_, e)| match e.kind {
                EventKind::Delivery {
                    delivery,
                    state,
                    by: Some(by),
                    reason: Some(reason),
                } => Some((delivery, state, by, reason)),
                _ => None,
            })
            .collect();
        (owed, settled)
    })
    .unwrap_or_else(|| panic!("the host is gone"));
    assert!(owed.contains(&second) && owed.contains(&third) && !owed.contains(&first));
    let who =
        |id: &DeliveryId, state: &str| (id.clone(), state.into(), operator(), "I looked".into());
    assert_eq!(journal, [who(&first, "resolved"), who(&second, "pending")]);

    // Sent again and lost again: the same requests, repeated, are refused;
    // the attempt that was looked at now can be settled.
    let id = second.clone();
    call(&handle, move |core, now| {
        ok(core.delivery_sending(now, &id));
        ok(core.delivery_unacknowledged(now, &id));
    });
    let now_at = revision(&second);
    assert_ne!(now_at, at_second);
    for how in ["send-again", "arrived"] {
        let stale = settle(&second, how).unwrap_err();
        assert!(stale.1.contains("409"), "{stale:?}");
        assert_eq!(revision(&second), now_at);
    }
    ok(settle_at(&second, &now_at, "arrived"));
    assert_eq!(ok(run(&config_file, &[])), json!({ "uncertain": [] }));
    stop.store(true, Ordering::Relaxed);
    let _ = call(&handle, |_, _| ());
    let _ = host.join();
}

#[test]
fn a_resolution_is_whole_or_refused_before_the_core_is_asked() {
    assert!(ok(request(b"{}")).is_none());
    for body in [
        r#"{"resolve": "d-1"}"#,
        r#"{"resolve": "d-1", "as": "arrived"}"#,
        r#"{"resolve": "d-1", "as": "arrived", "reason": "r"}"#,
        r#"{"resolve": "d-1", "revision": 5, "as": "arrived", "reason": "r"}"#,
        r#"{"resolve": "d-1", "revision": "5-1", "as": "arrived", "reason": " "}"#,
        r#"{"resolve": "d-1", "revision": "5-1", "as": "dismissed", "reason": "r"}"#,
        r#"{"resolve": 7, "revision": "5-1", "as": "arrived", "reason": "r"}"#,
        r#"{"all": true}"#,
        "[]",
    ] {
        assert!(request(body.as_bytes()).is_err(), "{body}");
    }
    // The command has no default revision, and takes no option twice.
    let whole = "c.json --resolve d-1 --revision 5-1 --as arrived --reason r";
    let args = |line: &str| line.split(' ').map(str::to_string).collect::<Vec<_>>();
    assert!(invocation(&args(whole)).is_ok());
    for line in [
        whole.replace(" --revision 5-1", ""),
        format!("{whole} --resolve d-2"),
    ] {
        let refused = invocation(&args(&line)).unwrap_err();
        assert_eq!(refused.0, 2, "{line}");
    }
}
