//! What a microphone heard (#2189), while a release that does not know it
//! serves. That one would take what waits as the message of any module, answer
//! it past its limit, and write again without where it was heard whatever it
//! touches. So what waits is set aside before it opens, in a record that it
//! does not read, with what it would lose of the rest ([`Core::set_heard_aside`]);
//! and it is put back before this release serves again ([`Core::serves_again`]).
//! Nothing of it is dropped, answered nor told meanwhile. One that a turn has
//! is not set aside, nor is a request that another conversation made on
//! something heard, begun or not: they end here first, which holds the crossing
//! ([`Core::crossing_waits`]), or a person closes them ([`Core::close_projects`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::commission::{for_person, rests};
use super::{Core, back::Way};
use crate::error::CoreError;
use crate::ids::{ConsultationId, ConversationId, DeliveryId, OriginalId, Timestamp};
use crate::model::{Aloud, ConsultationState, Heard, Original, Phase};

/// The document's kind, and the id of the only one.
pub(super) const KIND: &str = "heard_aside";
const ALL: &str = "all";

/// Where an original was heard, and on what it was asked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Origin {
    #[serde(skip_serializing_if = "Option::is_none")]
    heard: Option<Heard>,
    #[serde(skip_serializing_if = "Option::is_none")]
    on_heard: Option<Heard>,
}

/// How much was heard in a conversation, and that it came past its cap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Count {
    heard: u32,
    past: bool,
}

/// What an earlier release neither takes nor can lose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct HeardAside {
    /// What waits, whole: that release does not have it.
    waiting: Vec<Original>,
    /// Of what it has, what it does not write again.
    origins: BTreeMap<OriginalId, Origin>,
    asked_on: BTreeMap<ConsultationId, Heard>,
    aloud: BTreeMap<DeliveryId, Aloud>,
    counts: BTreeMap<ConversationId, Count>,
}

fn waits(o: &Original) -> bool {
    o.heard().is_some() && matches!(o.phase, Phase::Queued | Phase::RetainedUnsent { .. })
}

impl Core {
    /// What of it stands here now.
    fn heard_here(&self) -> HeardAside {
        let s = &self.state;
        let origins = s.originals.values().filter(|o| !waits(o)).filter_map(|o| {
            let of = Origin {
                heard: o.heard().cloned(),
                on_heard: o.asked_on().cloned(),
            };
            (of != Origin::default()).then(|| (o.id.clone(), of))
        });
        let asked = s.consultations.values();
        let read = s.deliveries.values();
        let counts = s.conversations.values().map(|c| {
            let (heard, past) = (c.automatic.heard, c.automatic.heard_past);
            (c.id.clone(), Count { heard, past })
        });
        HeardAside {
            waiting: s.originals.values().filter(|o| waits(o)).cloned().collect(),
            origins: origins.collect(),
            asked_on: asked
                .filter_map(|c| Some((c.id.clone(), c.on_heard.clone()?)))
                .collect(),
            aloud: read
                .filter_map(|d| Some((d.id.clone(), d.aloud.clone()?)))
                .collect(),
            counts: counts.filter(|(_, c)| *c != Count::default()).collect(),
        }
    }

    /// Whether an earlier release would take or lose something that was heard.
    #[must_use]
    pub fn owes_heard_aside(&self) -> bool {
        self.state.heard_aside.is_none() && self.heard_here() != HeardAside::default()
    }

    /// What was heard and a turn has now, and what was asked here on something
    /// heard and has not ended, by its conversation.
    #[must_use]
    pub fn heard_begun(&self) -> Vec<(ConversationId, OriginalId)> {
        let begun = |o: &&Original| {
            o.heard().is_some() && matches!(o.phase, Phase::Submitting | Phase::Accepted)
                || o.asked_on().is_some() && !rests(o)
        };
        let all = self.state.originals.values().filter(begun);
        all.map(|o| (o.conversation.clone(), o.id.clone()))
            .collect()
    }

    /// Whether the release that is wanted knows what was heard.
    fn heard_way(&self) -> Way {
        let next = self.config.successor.as_ref().filter(|_| self.wanted());
        match next.map(|s| s.knows_heard()) {
            None | Some(Some(true)) => Way::On,
            Some(None) => Way::Unknown,
            Some(Some(false)) => Way::Back,
        }
    }

    /// What of it holds the crossing, in words.
    pub(super) fn heard_waits(&self) -> Option<String> {
        let (_, open) = self.heard_open().into_iter().next()?;
        let why = match self.heard_way() {
            Way::On => return None,
            Way::Unknown => {
                "whether the other release knows that is not known yet, and is asked again"
            }
            Way::Back => "the other release is from before that, and would lose it",
        };
        Some(format!("{open} is open ({why})"))
    }

    /// Whether that ends with no turn that runs now ([`Core::projects_stay`]).
    pub(super) fn heard_stays(&self) -> bool {
        let open = self.heard_open();
        open.iter().any(|(id, _)| !self.may_run(id)) && !matches!(self.heard_way(), Way::On)
    }

    /// What a conversation here asked of another one on something heard, and is
    /// open: also one that the ledger does not have yet. A wait, and what is asked
    /// of the person, go to no other release.
    pub(super) fn asked_on_heard(&self) -> Vec<(ConversationId, ConsultationId)> {
        let all = self.state.consultations.values();
        all.filter(|c| c.on_heard.is_some() && c.state == ConsultationState::Open)
            .filter(|c| c.wait().is_none() && !for_person(c))
            .map(|c| (c.from.clone(), c.id.clone()))
            .collect()
    }

    /// All of it that an earlier release would lose the origin of, by its
    /// conversation, in words: it ends here first.
    #[must_use]
    pub fn heard_open(&self) -> Vec<(ConversationId, String)> {
        let begun = self.heard_begun().into_iter();
        let begun = begun.map(|(of, id)| {
            (
                of,
                format!("{id}, which a microphone heard or was asked on it,"),
            )
        });
        let asked = self.asked_on_heard().into_iter();
        let asked = asked.map(|(of, id)| {
            (
                of,
                format!("request {id}, made on what a microphone heard,"),
            )
        });
        begun.chain(asked).collect()
    }

    /// Sets aside what was heard, for whoever opens an earlier release with
    /// this one down. Twice is as once. Until [`Core::serves_again`] puts it
    /// back, nothing is dispatched here.
    ///
    /// # Errors
    /// Something of it is open ([`Core::heard_open`]), or the store's.
    pub fn set_heard_aside(&mut self, now: Timestamp) -> Result<(), CoreError> {
        self.run(now, |core| {
            if let Some((_, open)) = core.heard_open().first() {
                return Err(CoreError::Rejected(format!("{open} is open")));
            }
            if !core.owes_heard_aside() {
                return Ok(());
            }
            let aside = core.heard_here();
            for o in &aside.waiting {
                core.dirty.insert(("original", o.id.0.clone()));
                core.state.idx.original(o, false);
                core.state.originals.remove(&o.id);
                if let Some(key) = o.key() {
                    core.state.dedup.remove(&key);
                }
            }
            core.keep_heard(Some(aside));
            Ok(())
        })
    }

    fn keep_heard(&mut self, aside: Option<HeardAside>) -> Option<HeardAside> {
        self.dirty.insert((KIND, ALL.into()));
        std::mem::replace(&mut self.state.heard_aside, aside)
    }

    /// Puts back what was set aside. What the earlier release wrote since
    /// stands, with what it lost; a cap that was reached holds again until a
    /// person writes here, or there is room.
    pub(super) fn put_heard_back(&mut self) {
        if self.state.heard_aside.is_none() {
            return;
        }
        let aside = self.keep_heard(None).unwrap_or_default();
        for o in aside.waiting {
            self.store_original(o);
        }
        for (id, of) in aside.origins {
            let Some(mut o) = self.state.originals.get(&id).cloned() else {
                continue;
            };
            let Some(envelope) = o.envelope.as_mut() else {
                continue;
            };
            (envelope.heard, envelope.on_heard) = (of.heard, of.on_heard);
            self.store_original(o);
        }
        // Who gave each is known again, also of two that had the same id.
        self.state.index_keys();
        for (id, heard) in aside.asked_on {
            if let Some(mut c) = self.state.consultations.get(&id).cloned() {
                c.on_heard = Some(heard);
                self.put_consultation(c);
            }
        }
        for (id, aloud) in aside.aloud {
            if let Some(mut d) = self.state.deliveries.get(&id).cloned() {
                d.aloud = Some(aloud);
                self.put_delivery(d);
            }
        }
        for (id, count) in aside.counts {
            if let Some(mut c) = self.state.conversations.get(&id).cloned() {
                (c.automatic.heard, c.automatic.heard_past) = (count.heard, count.past);
                self.put_conversation(c);
            }
        }
    }
}
