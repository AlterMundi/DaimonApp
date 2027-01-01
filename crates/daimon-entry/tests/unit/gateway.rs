use super::*;
use daimon_core::ids::{DeliveryId, Timestamp};
use daimon_core::model::{Audience, DeliveryKind, ReturnAddress};
use serde_json::json;

#[test]
fn the_gateway_gets_the_core_delivery_id_and_its_app_address() {
    let config: Config = serde_json::from_value(json!({
        "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
        "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    let d = Delivery {
        id: DeliveryId::new("e-d1"),
        conversation: None,
        turn: None,
        covers: Vec::new(),
        destination: ReturnAddress {
            surface: Surface::Web,
            conversation: "100:1".into(),
            message: Some("input-1".into()),
        },
        audience: Audience::Everyone,
        part: 0,
        parts: 1,
        kind: DeliveryKind::Answer,
        text: "hola".into(),
        file: None,
        state: DeliveryState::Pending,
        created_at: Timestamp(1),
        late: None,
        said: None,
        progress: None,
        quiet: false,
        speaks_to: None,
        cut: None,
        aloud: None,
    };
    let g = handed(&config, &d, None);
    assert_eq!(
        (
            g.id.as_str(),
            g.conversation.as_str(),
            g.destination.as_str()
        ),
        ("e-d1", "100:8", "100:1")
    );
    assert_eq!(g.message.as_deref(), Some("input-1"));
    assert_eq!(g.text, "hola");
}

/// `SabioAstra` r3 #1797-4: a Web delivery a crash left `sending` is handed
/// again after the restart; when that fails (the flag store unavailable)
/// it is kept and handed at the next pass, not forgotten.
#[test]
fn a_delivery_left_sending_is_retried_until_handed() {
    use daimon_core::host::{Host, Launcher};
    use daimon_core::ids::{HarnessName, SessionId, SystemClock};
    use daimon_core::{Core, Store};
    use daimon_engine_flag::{Engine, FlagStore};
    use std::sync::{Arc, Mutex};
    struct NoHarness;
    impl Launcher for NoHarness {
        fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
            None
        }
    }
    let dir = std::env::temp_dir().join(format!("entry-gateway-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config: Config = serde_json::from_value(json!({
        "dir": dir, "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
        "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
        "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap();
    let mut store = FlagStore::open(&config.flag_store).unwrap();
    store
        .assign(&ConversationKey::new("100:8"), Engine::New, 1)
        .unwrap();
    let flag = Arc::new(crate::Flag(Mutex::new(store)));
    let (tx, rx) = std::sync::mpsc::channel();
    let host_config = config.clone();
    std::thread::spawn(move || {
        let mut core = Core::open(
            Store::memory().unwrap(),
            crate::core_config(&host_config),
            Timestamp::now(),
        )
        .unwrap();
        crate::prepare(&mut core, &host_config, None).unwrap();
        let mut host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
        let _ = tx.send(host.handle());
        let _ = host.run(|| false);
    });
    let handle = rx.recv().unwrap();
    let web = ReturnAddress {
        surface: Surface::Web,
        conversation: "100:1".into(),
        message: Some("in-1".into()),
    };
    call(&handle, move |core, now| {
        core.notify(now, web, "hola".into())
    })
    .unwrap()
    .unwrap();
    let id = call(&handle, |core, _| core.pending_deliveries(Surface::Web)).unwrap()[0]
        .id
        .clone();
    let sending = id.clone();
    call(&handle, move |core, now| {
        core.delivery_sending(now, &sending)
    })
    .unwrap()
    .unwrap();
    // The restart finds it sending; the flag store is unavailable.
    let mut left = left_over(&handle);
    assert_eq!(left.len(), 1);
    let poisoner = flag.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poisoner.0.lock().unwrap();
        panic!("poison the flag store");
    })
    .join();
    let mut told = HashSet::new();
    let mut reports = PendingReports::new();
    assert_eq!(
        pass(&handle, &config, &flag, &mut left, &mut reports, &mut told),
        Some(true)
    );
    assert_eq!(left.len(), 1, "kept for the next pass");
    // Available again: handed at the next pass and published.
    flag.0.clear_poison();
    assert_eq!(
        pass(&handle, &config, &flag, &mut left, &mut reports, &mut told),
        Some(false)
    );
    assert!(left.is_empty());
    let state = call(&handle, move |core, _| {
        core.observe()
            .deliveries
            .into_iter()
            .find(|d| d.id == id)
            .map(|d| d.state)
    })
    .unwrap();
    assert!(
        matches!(state, Some(DeliveryState::Published { .. })),
        "{state:?}"
    );
    let rows = flag
        .with(|s| s.gateway_pending(10))
        .unwrap()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "hola");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `SabioAstra` r6 #1797-3: the Gateway got the delivery, and both the
/// record of its publication and any later record failed. The writer
/// holds what it knows and records it at a later pass: the delivery ends
/// published, the Gateway got it once, and it is never left `sending`.
#[test]
fn a_handed_delivery_whose_record_fails_is_published_later() {
    use daimon_core::host::{Host, Launcher};
    use daimon_core::ids::{HarnessName, SessionId, SystemClock};
    use daimon_core::{Core, Store};
    use daimon_engine_flag::{Engine, FlagStore};
    use std::sync::{Arc, Mutex};
    struct NoHarness;
    impl Launcher for NoHarness {
        fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
            None
        }
    }
    let dir = std::env::temp_dir().join(format!("entry-gateway-r6-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config: Config = serde_json::from_value(json!({
        "dir": dir, "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
        "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
        "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap();
    let mut store = FlagStore::open(&config.flag_store).unwrap();
    store
        .assign(&ConversationKey::new("100:8"), Engine::New, 1)
        .unwrap();
    let flag = Arc::new(crate::Flag(Mutex::new(store)));
    let (tx, rx) = std::sync::mpsc::channel();
    let host_config = config.clone();
    std::thread::spawn(move || {
        let mut core = Core::open(
            Store::memory().unwrap(),
            crate::core_config(&host_config),
            Timestamp::now(),
        )
        .unwrap();
        crate::prepare(&mut core, &host_config, None).unwrap();
        let mut host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
        let _ = tx.send(host.handle());
        let _ = host.run(|| false);
    });
    let handle = rx.recv().unwrap();
    let web = ReturnAddress {
        surface: Surface::Web,
        conversation: "100:1".into(),
        message: Some("in-1".into()),
    };
    call(&handle, move |core, now| {
        core.notify(now, web, "hola".into())
    })
    .unwrap()
    .unwrap();
    let id = call(&handle, |core, _| core.pending_deliveries(Surface::Web)).unwrap()[0]
        .id
        .clone();
    // `sending` commits; the next two commits fail.
    call(&handle, |core, _| core.inject_commit_failures_after(1, 2)).unwrap();
    let mut left = Vec::new();
    let mut told = HashSet::new();
    let mut reports = PendingReports::new();
    let state = |handle: &HostHandle| {
        let id = id.clone();
        call(handle, move |core, _| {
            core.observe()
                .deliveries
                .into_iter()
                .find(|d| d.id == id)
                .map(|d| d.state)
        })
        .unwrap()
    };
    assert_eq!(
        pass(&handle, &config, &flag, &mut left, &mut reports, &mut told),
        Some(true)
    );
    assert!(matches!(
        state(&handle),
        Some(DeliveryState::Sending { .. })
    ));
    assert_eq!(reports.len(), 1, "the Gateway's receipt is held");
    for _ in 0..4 {
        pass(&handle, &config, &flag, &mut left, &mut reports, &mut told);
    }
    assert!(reports.is_empty());
    let now = state(&handle);
    assert!(
        matches!(now, Some(DeliveryState::Published { .. })),
        "{now:?}"
    );
    let rows = flag
        .with(|s| s.gateway_pending(10))
        .unwrap()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(rows.len(), 1, "handed once");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `SabioAstra` r3 #1797-4: a file is handed as a file (name, type,
/// digest and size), not as its name in the text.
#[test]
fn a_file_is_handed_as_a_file() {
    let config: Config = serde_json::from_value(json!({
        "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
        "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap();
    let file: daimon_core::model::TurnFile = serde_json::from_value(json!({
        "path": "/w/r.pdf", "name": "r.pdf", "media_type": "application/pdf", "bytes": 3,
        "digest": format!("sha256:{}", "a".repeat(64))
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    let d = Delivery {
        id: DeliveryId::new("e-f1"),
        conversation: None,
        turn: None,
        covers: Vec::new(),
        destination: ReturnAddress {
            surface: Surface::Web,
            conversation: "100:1".into(),
            message: None,
        },
        audience: Audience::Everyone,
        part: 0,
        parts: 1,
        kind: DeliveryKind::Answer,
        text: String::new(),
        file: Some(file),
        state: DeliveryState::Pending,
        created_at: Timestamp(1),
        late: None,
        said: None,
        progress: None,
        quiet: false,
        speaks_to: None,
        cut: None,
        aloud: None,
    };
    let g = handed(&config, &d, None);
    assert_eq!(g.text, "", "no file name pretends to be the file");
    let f = g.file.unwrap();
    assert_eq!((f.name.as_str(), f.sha256.len(), f.bytes), ("r.pdf", 64, 3));
}

/// #1785: only a batch that no turn had is offered again after a Stop, and
/// only an answered one is reviewed. Unanswered, uncertain and
/// reconciliation keep their uncertainty (`SabioAstra` r4 #1797-5).
#[test]
fn only_an_answer_is_a_review() {
    use daimon_core::ids::TurnId;
    use daimon_core::model::InterruptCause;
    let outcome = |phase: &Phase| super::outcome(phase, true);
    assert_eq!(outcome(&Phase::Interrupted), JournalOutcome::Dropped);
    assert_eq!(
        super::outcome(&Phase::Interrupted, false),
        JournalOutcome::NotRun,
        "no turn ever had it"
    );
    assert_eq!(outcome(&Phase::Answered), JournalOutcome::Reviewed);
    assert_eq!(
        outcome(&Phase::Unanswered {
            turn: TurnId::new("t")
        }),
        JournalOutcome::Unreviewed
    );
    assert_eq!(
        outcome(&Phase::Uncertain {
            since: Timestamp(1),
            told: true
        }),
        JournalOutcome::Unreviewed
    );
    assert_eq!(
        outcome(&Phase::Reconciliation {
            cause: InterruptCause::QuotaAfterWork { observed_spend: 1 }
        }),
        JournalOutcome::Unreviewed
    );
}
