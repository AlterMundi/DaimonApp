//! The voice that reads the daimon aloud to its person, told to its model. It is
//! a state and no message: the entry says which one it is now
//! ([`Core::set_voice`]), a session is told it when it opens (the block of its
//! body), and one that is open reads it once, at the beginning of the next thing
//! that it reads, if it changed since. It opens no turn, several changes are
//! told as the last one, and nothing of it is stored: what opens again is told
//! again.

use super::Core;
use crate::contract::SpokenVoice;
use crate::ids::{AttemptId, ConversationId, SessionId, TurnId};

/// What the model of a worker was told.
#[derive(Debug, Clone, Default)]
pub(crate) struct Told {
    /// Of no voice, when it opened without one.
    voice: Option<SpokenVoice>,
    /// What carried it, after it opened.
    with: Option<(TurnId, Option<AttemptId>)>,
}

/// The most of a name that is told.
const NAME: usize = 80;

fn name(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(NAME).collect()
}

impl SpokenVoice {
    /// Which one it is, and who chose it and when, in words for the model.
    #[must_use]
    pub fn told(&self) -> String {
        let when = super::continuity::when(self.at);
        let which = self.called.as_deref().map_or_else(
            || "one that is not among those your person can choose".to_owned(),
            |called| format!("\"{}\"", name(called)),
        );
        match &self.by {
            Some(by) => format!(
                "{which}, chosen by your person with \"{}\" on {when}",
                name(by)
            ),
            None => format!("{which}; who set it is not recorded (first seen on {when})"),
        }
    }
}

impl Core {
    /// The voice that reads the daimon aloud now, as the entry finds it: a
    /// session that opens is told it, and one that is open reads it with the
    /// next thing that it reads. None: it is not known, and nothing is said.
    pub fn set_voice(&mut self, voice: Option<SpokenVoice>) {
        if let Some(base) = self.config.adapter.base_context.as_mut() {
            base.voice = voice;
        }
    }

    fn voice(&self) -> Option<&SpokenVoice> {
        self.config.adapter.base_context.as_ref()?.voice.as_ref()
    }

    /// What a worker is told as it opens.
    pub(super) fn voice_at_open(&self) -> Told {
        Told {
            voice: self.voice().cloned(),
            with: None,
        }
    }

    /// The voice, for what the model of this session reads now, if it is another
    /// than the one that it was told.
    fn voice_note(
        &mut self,
        session: &SessionId,
        turn: &TurnId,
        attempt: Option<&AttemptId>,
    ) -> Option<String> {
        let now = self.voice()?.clone();
        let told = &self.links.get(session)?.voice;
        let same = told.voice.as_ref().is_some_and(|v| v.called == now.called);
        if same && !told.with.as_ref().is_some_and(|w| self.never_read(w)) {
            return None;
        }
        let note = format!(
            "[core: the voice in which your answers are read aloud is another one since you were last told. It is now {}. Nobody wrote this to you and it needs no answer.]",
            now.told()
        );
        self.links.get_mut(session)?.voice = Told {
            voice: Some(now),
            with: Some((turn.clone(), attempt.cloned())),
        };
        Some(note)
    }

    /// What the next thing that the model reads begins with: what was heard of
    /// its answers, and the voice that read them if it is another.
    pub(super) fn heard_note(
        &mut self,
        session: &SessionId,
        conv: &ConversationId,
        turn: &TurnId,
        attempt: Option<&AttemptId>,
    ) -> Option<String> {
        let heard = self.aloud_note(conv, turn, attempt);
        let voice = self.voice_note(session, turn, attempt);
        let notes: Vec<String> = heard.into_iter().chain(voice).collect();
        (!notes.is_empty()).then(|| notes.join("\n"))
    }
}
