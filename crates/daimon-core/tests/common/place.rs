//! A conversation in a real directory, for the files a turn makes.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use daimon_core::contract::{AdapterEvent, Capabilities, Request, SteerAck};
use daimon_core::engine::NewConversation;
use daimon_core::files::digest;
use daimon_core::ids::{AttemptId, HarnessName, HumanId, OriginalId, SessionId, TurnId};
use daimon_core::model::{
    Audience, Delivery, DeliveryKind, Embodiment, InputKind, ResultPart, Surface, TurnFile,
    TurnResult,
};
use daimon_core::{CoreConfig, Store};

use crate::common::{Sim, c, caps, config, human};

pub struct Place {
    pub dir: tempfile::TempDir,
    pub s: Sim,
    pub sid: SessionId,
}

pub fn settings(dir: &Path) -> CoreConfig {
    let mut config = config();
    config.adapter.outputs = Some(dir.join("outputs").display().to_string());
    config
}

/// A conversation whose workspace is a real directory.
pub fn place() -> Place {
    place_with(caps())
}

pub fn place_with(caps: Capabilities) -> Place {
    place_in(caps, true)
}

/// `stored`: its core can restart.
pub fn place_in(caps: Capabilities, stored: bool) -> Place {
    place_of(caps, stored, |_| ())
}

pub fn place_of(caps: Capabilities, stored: bool, set: impl FnOnce(&mut CoreConfig)) -> Place {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ws")).unwrap();
    let store = if stored {
        Store::open(&dir.path().join("core.sqlite")).unwrap()
    } else {
        Store::memory().unwrap()
    };
    let mut config = settings(dir.path());
    set(&mut config);
    let mut s = Sim::with(config, store, caps);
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
        .select_harness(t, &c("a"), HarnessName::new("h"), Some(human()), None)
        .unwrap();
    s.drain();
    s.boot(&sid);
    Place { dir, s, sid }
}

pub fn file_at(path: &Path, body: &[u8]) -> TurnFile {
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

pub fn done(text: &str, files: Vec<TurnFile>) -> TurnResult {
    let parts = (!text.is_empty()).then(|| ResultPart {
        text: text.into(),
        audience: None,
    });
    TurnResult::Completed {
        parts: parts.into_iter().collect(),
        files,
    }
}

/// A text for one person only: nobody asked in private.
pub fn private(text: &str) -> TurnResult {
    let id = HumanId::new("100");
    TurnResult::completed(vec![ResultPart {
        text: text.into(),
        audience: Some(Audience::Human { id }),
    }])
}

impl Place {
    pub fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }

    pub fn run(&mut self, result: TurnResult) -> (OriginalId, TurnId) {
        let asked = self.s.say("a", "make it");
        let (turn, _) = self.s.start(&self.sid);
        self.s.outcome(&self.sid, &turn, result);
        (asked, turn)
    }

    pub fn all(&self, kind: DeliveryKind) -> Vec<Delivery> {
        let mut all = self.s.obs().deliveries;
        all.retain(|d| d.kind == kind);
        all
    }

    pub fn one(&self) -> Delivery {
        let files = self.all(DeliveryKind::File);
        assert_eq!(files.len(), 1, "{files:?}");
        files[0].clone()
    }

    pub fn notices(&self) -> Vec<String> {
        let all = self.all(DeliveryKind::Notice);
        all.into_iter().map(|d| d.text).collect()
    }

    pub fn kept(&self, f: &TurnFile) -> Option<Vec<u8>> {
        self.s.core.file(&f.digest).unwrap()
    }

    pub fn sending(&mut self, d: &Delivery) {
        let t = self.s.t();
        self.s.core.delivery_sending(t, &d.id).unwrap();
    }

    pub fn publish(&mut self, d: &Delivery) {
        self.sending(d);
        let t = self.s.t();
        self.s.core.delivery_published(t, &d.id, None).unwrap();
    }

    /// Publishes it, unless it already is (a later original joined it).
    pub fn publish_pending(&mut self, d: &Delivery) {
        let current = self.s.obs().deliveries.into_iter().find(|k| k.id == d.id);
        if current.is_some_and(|k| k.state == daimon_core::model::DeliveryState::Pending) {
            self.publish(d);
        }
    }

    pub fn web(&mut self) -> OriginalId {
        let (surface, kind) = (Surface::Web, InputKind::Text);
        self.s
            .say_as("a", "and this", surface, kind, human(), Audience::Everyone)
    }

    /// A message offered to the turn that runs: from the turn's own place,
    /// the only one whose messages are steered into it (`SabioAstra` r3
    /// #1797-3). Its answers are told apart by what they cover.
    pub fn steer(&mut self) -> (OriginalId, AttemptId) {
        let (surface, kind) = (Surface::Telegram, InputKind::Text);
        let id = self
            .s
            .say_as("a", "and this", surface, kind, human(), Audience::Everyone);
        (id, self.offered())
    }

    pub fn offered(&mut self) -> AttemptId {
        let sent = self
            .s
            .take_request(&self.sid, |r| matches!(r, Request::Steer { .. }));
        let Some(Request::Steer { input, .. }) = sent else {
            panic!("no steer");
        };
        input.attempt
    }

    /// The core dies, and its worker with it; the next ones know nothing.
    pub fn restart(&mut self) {
        let path = self.dir.path().join("core.sqlite");
        self.s = Sim::reopen(&path, settings(self.dir.path()), caps(), self.s.now);
        let sid = self.sid.clone();
        self.s.boot(&sid);
    }

    pub fn acknowledge(&mut self, attempt: &AttemptId, ack: SteerAck) {
        let attempt = attempt.clone();
        self.s.event(
            &self.sid,
            AdapterEvent::Steered {
                attempt,
                ack,
                unread: false,
            },
        );
    }

    /// The files that answer `original`.
    pub fn files_for(&self, original: &OriginalId) -> Vec<Delivery> {
        let mut all = self.all(DeliveryKind::File);
        all.retain(|d| d.covers.contains(original));
        all
    }

    /// The files that answer something else than `original`.
    pub fn files_besides(&self, original: &OriginalId) -> Vec<Delivery> {
        let mut all = self.all(DeliveryKind::File);
        all.retain(|d| !d.covers.contains(original));
        all
    }

    pub fn files_to(&self, surface: Surface) -> Vec<Delivery> {
        let mut all = self.all(DeliveryKind::File);
        all.retain(|d| d.destination.surface == surface);
        all
    }
}
