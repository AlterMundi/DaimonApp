//! What comes back to a consultation from outside this core.

use crate::error::CoreError;
use crate::ids::{ConsultationId, OriginalId, Timestamp};
use crate::model::{Commission, CommissionState, Consultation, ConsultationState, Producer};
use crate::provenance::Told;

use super::Core;

/// What a return that comes from outside this core is known by.
///
/// A return has one id for good: the one of the original it was born as. Every
/// copy of it, on any engine, is an original with that id, and every package
/// names it, so taking it in is an insertion only where it is not there yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReturnKey {
    /// Born here, from this event of a ledger.
    Event(String),
    /// Born elsewhere, with this id.
    Given(OriginalId),
}

/// The answers a consultation gave whoever asked, oldest first.
fn returns_of(c: &Consultation) -> Vec<OriginalId> {
    match (&c.commission, &c.state) {
        (Some(m), _) => m.returns.clone(),
        (None, ConsultationState::Returned { original }) => vec![original.clone()],
        (None, _) => Vec::new(),
    }
}

impl Core {
    /// A return for a commission that is over: its owner reads it, and it
    /// stays over. Nothing of a chain the human stopped is read.
    fn keep_evidence(
        &mut self,
        mut c: Consultation,
        told: &Told,
        key: Option<ReturnKey>,
    ) -> Option<OriginalId> {
        if c.chain_revoked {
            return None;
        }
        let id = self.queue_return(&c, told, key);
        let mut m = c.commission.take().unwrap_or_else(|| Commission {
            state: CommissionState::Done,
            returns: returns_of(&c),
            ..Commission::default()
        });
        m.returns.push(id.clone());
        c.commission = Some(m);
        self.put_consultation(c);
        Some(id)
    }

    /// A consultation return carried from the Gateway: closes the
    /// consultation here and queues its return original, exactly as a
    /// local answer would, and keeps the answer as authored (`answer`,
    /// carried with it) on the consultation. A second delivery changes
    /// nothing. `key` is what the return is known by, in the same step
    /// (#1728): a ledger's event finds it again, and one born elsewhere keeps
    /// its id. `state`: what it says of the commission; only one that closes it
    /// closes the consultation, and any other is given to its owner and leaves
    /// it open. One born elsewhere for a commission closed meanwhile is given
    /// too, and opens nothing. `told`: its text, with its provenance.
    pub fn receive_consultation_return(
        &mut self,
        now: Timestamp,
        consultation: &ConsultationId,
        told: &Told,
        answer: Option<String>,
        key: Option<ReturnKey>,
        state: CommissionState,
    ) -> Result<Option<OriginalId>, CoreError> {
        self.run(now, |core| {
            let Some(mut c) = core.state.consultations.get(consultation).cloned() else {
                return Ok(None);
            };
            let known = match &key {
                Some(ReturnKey::Event(event)) => {
                    core.state
                        .dedup
                        .contains_key(&(c.from.clone(), Producer::Own, event.clone()))
                }
                Some(ReturnKey::Given(id)) => core.state.originals.contains_key(id),
                None => false,
            };
            if known {
                return Ok(None);
            }
            if c.state != ConsultationState::Open {
                let given = matches!(key, Some(ReturnKey::Given(_)));
                return Ok(given.then(|| core.keep_evidence(c, told, key)).flatten());
            }
            c.answer = answer;
            core.put_consultation(c);
            Ok(core.give_result(consultation, told, state, key))
        })
    }
}
