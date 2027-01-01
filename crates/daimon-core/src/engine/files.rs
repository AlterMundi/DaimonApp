//! Files a turn made (#1555, #1631). Only those the adapter declares with the
//! outcome are delivered. The core reads each one when it takes the outcome,
//! from the conversation's workspace or the session's output directory and
//! through no link, checks it against its digest and keeps the bytes in the
//! same commit as the result: what becomes of the workspace later changes
//! nothing. Each is one delivery per turn, digest, destination and audience,
//! with the receipts of a text. The bytes are dropped when no delivery needs
//! them any more and no message may still turn out to be answered by their
//! turn; one that can not be any more is told so in that commit. A file that is
//! not sent is always told.

use std::collections::BTreeSet;
use std::collections::btree_map::Entry;
use std::path::Path;

use super::Core;
use super::door::{Stage, To};
use crate::error::CoreError;
use crate::files::{MAX_FILE_BYTES, Root, digest, read, root};
use crate::ids::{ConversationId, OriginalId, Timestamp, TurnId};
use crate::model::{
    Attempt, Audience, Delivery, DeliveryState, Original, Phase, ResultPart, SessionState, Surface,
    Turn, TurnFile, TurnResult, TurnState,
};
use crate::provenance::{Born, Provenance};

/// The most files one turn sends, as the old engine, and their size together.
const MAX_FILES: usize = 10;
const MAX_BYTES: u64 = 2 * MAX_FILE_BYTES;

impl Core {
    /// The bytes of a file that still has to be delivered.
    pub fn file(&self, digest: &str) -> Result<Option<Vec<u8>>, CoreError> {
        self.store.file(digest)
    }

    /// Whether the harness of a conversation takes files of this type; `None`
    /// until its worker has said what it can do.
    #[must_use]
    pub fn takes(&self, conversation: &ConversationId, media_type: &str) -> Option<bool> {
        let session = self
            .state
            .conversations
            .get(conversation)?
            .session
            .clone()?;
        let kinds = self.link(&session).descriptor?.capabilities.attachments;
        let group = media_type.split('/').next().unwrap_or_default();
        Some(kinds.iter().any(|k| {
            k == media_type || k == "*/*" || k.strip_suffix("/*").is_some_and(|g| g == group)
        }))
    }

    /// The workspace of a conversation now: where a file a person sends is
    /// kept for its session to open (#1844).
    /// A project's is its parent's, or where its own session still is.
    #[must_use]
    pub fn workspace(&self, conversation: &ConversationId) -> Option<String> {
        let session = (self.state.conversations.get(conversation)?.session.as_ref())
            .filter(|_| self.state.is_child(conversation));
        let left = session.and_then(|s| self.state.sessions.get(s)?.workspace.clone());
        left.or_else(|| Some(self.main_of(conversation)?.workspace.clone()))
    }

    /// The conversation whose Stop, workspace and standing as an arbiter are
    /// this one's: a project's own keeps no copy of them.
    pub(crate) fn main_of(
        &self,
        conversation: &ConversationId,
    ) -> Option<&crate::model::Conversation> {
        let at = self.state.projects.get(conversation);
        let at = at.and_then(|p| p.parent.as_ref()).unwrap_or(conversation);
        self.state.conversations.get(at)
    }

    /// The Stop that holds a conversation.
    pub(crate) fn stop_of(
        &self,
        conversation: &ConversationId,
    ) -> Option<&crate::model::StopRecord> {
        self.main_of(conversation)?.stop.as_ref()
    }

    /// Whether a conversation is an arbiter.
    pub(crate) fn arbiter(&self, conversation: &ConversationId) -> bool {
        self.main_of(conversation).is_some_and(|c| c.arbiter)
    }

    /// The originals not settled yet (a human may still send one that ended
    /// uncertain again) that carry a file the surface kept for the
    /// session to open by its path (#1844): an engine before it would hand
    /// such a file to the harness as is, so none may wait when it takes over.
    #[must_use]
    pub fn kept_waiting(&self) -> Vec<OriginalId> {
        let originals = self.state.originals.values();
        originals
            .filter(|o| awaited(&o.phase) && o.attachments.iter().any(|a| a.kept_at.is_some()))
            .map(|o| o.id.clone())
            .collect()
    }

    /// Whether the human stopped this conversation and did not resume it.
    #[must_use]
    pub fn stopped(&self, conversation: &ConversationId) -> bool {
        self.stop_of(conversation).is_some()
    }

    /// Whether its Stop is confirmed: until then a person is told
    /// "Stopping", never "Stopped".
    #[must_use]
    pub fn stop_confirmed(&self, conversation: &ConversationId) -> bool {
        let stop = self.stop_of(conversation);
        stop.is_some_and(|s| s.confirmed_at.is_some())
    }

    /// Whether a Stop given `at` that moment is the one that this conversation
    /// moved here with ([`crate::model::StopRecord::settled`]), or from before
    /// it: whoever gave it is not answered now. One given here has what its
    /// door said of who gave it. That it is confirmed says nothing: a worker
    /// that starts withdraws it until it was asked.
    #[must_use]
    pub fn stopped_with(&self, conversation: &ConversationId, at: Timestamp) -> bool {
        let stop = self.stop_of(conversation);
        stop.is_some_and(|s| s.said && s.evidence.is_none() && at <= s.at)
    }

    /// The digests of the files that originals not settled yet still carry,
    /// those a human may still send again included; and those of the voice
    /// notes that nobody wrote down, for good: the sound is all that is left
    /// of what was said (the old engine lost 22 like that, 2026-11-05).
    #[must_use]
    pub fn attached(&self) -> BTreeSet<String> {
        let originals = self.state.originals.values();
        originals
            .filter(|o| awaited(&o.phase) || unheard(o))
            .flat_map(|o| o.attachments.iter().map(|a| a.digest.clone()))
            .collect()
    }

    /// Whether this audience may have the file: the one it names; without a
    /// name, the only audience the turn has.
    fn addressed(&self, turn: &Turn, file: &TurnFile, audience: &Audience) -> bool {
        match &file.audience {
            Some(a) => a == audience,
            None => self.audiences(turn).iter().all(|a| a == audience),
        }
    }

    fn audiences(&self, turn: &Turn) -> Vec<Audience> {
        if turn.originals.is_empty() {
            // A goal continuation.
            return vec![Audience::Everyone];
        }
        let originals = turn.originals.iter();
        originals
            .filter_map(|o| self.state.originals.get(o))
            .map(|o| o.audience.clone())
            .collect()
    }

    /// Whether a result has anything for who asked: a person gets no more of a
    /// refused file than the reason, another session the name of any.
    pub(crate) fn has_for(
        &self,
        turn: &Turn,
        parts: &[ResultPart],
        files: &[TurnFile],
        o: &Original,
    ) -> bool {
        let named = o.return_address.surface == Surface::Internal;
        let mut parts = parts.iter();
        let mut files = files.iter().enumerate();
        parts.any(|p| super::turns::authorized(p, &o.audience))
            || files.any(|(i, f)| {
                (named || turn.refused.get(i) == Some(&None))
                    && self.addressed(turn, f, &o.audience)
            })
    }

    /// Whether a turn declared a file for this audience, sent or not.
    pub(crate) fn had_files_for(&self, turn: &TurnId, audience: &Audience) -> bool {
        self.state.turns.get(turn).is_some_and(|t| match &t.state {
            TurnState::Finished {
                result: TurnResult::Completed { files, .. },
                ..
            } => files.iter().any(|f| self.addressed(t, f, audience)),
            _ => false,
        })
    }

    /// Takes the files of an outcome into its commit: for each, why not.
    pub(crate) fn take_files(&mut self, turn: &Turn, files: &[TurnFile]) -> Vec<Option<String>> {
        let mut bytes = 0_u64;
        let mut refused = Vec::new();
        for (i, f) in files.iter().enumerate() {
            bytes = bytes.saturating_add(f.bytes);
            refused.push(if i >= MAX_FILES {
                Some(format!("a turn sends at most {MAX_FILES} files"))
            } else if bytes > MAX_BYTES {
                Some(format!("a turn sends at most {}", megabytes(MAX_BYTES)))
            } else {
                self.take(turn, f).err()
            });
        }
        refused
    }

    /// A result for another conversation: files go to people only, so it is
    /// told which there are, before the text (which may end in a declaration).
    pub(crate) fn naming_files(
        &self,
        turn: &Turn,
        parts: &[ResultPart],
        files: &[TurnFile],
    ) -> Vec<ResultPart> {
        let audiences = self.audiences(turn);
        let one = audiences.iter().all(|a| *a == audiences[0]);
        let named = files.iter().filter(|f| one || f.audience.is_some());
        named
            .map(|f| ResultPart {
                text: format!(
                    "[It made {}, which stays in its workspace.]",
                    plain(&f.name)
                ),
                audience: f.audience.clone(),
            })
            .chain(parts.iter().cloned())
            .collect()
    }

    /// The files of a result for one destination, now or when a steer turns
    /// out to be part of the turn: what was refused with the outcome stays so.
    pub(crate) fn deliver_files(
        &mut self,
        turn: &Turn,
        files: &[TurnFile],
        stage: Stage,
        to: &To<'_>,
    ) {
        let (destination, audience) = (to.address, to.audience);
        if destination.surface == Surface::Internal {
            return;
        }
        let (mut refused, mut sent) = (Vec::new(), Vec::<TurnFile>::new());
        let mut given = false;
        for (i, f) in files.iter().enumerate() {
            if !self.addressed(turn, f, audience) {
                continue;
            }
            let known = self.state.deliveries.values().any(|d| {
                d.turn.as_ref() == Some(&turn.id)
                    && d.file.as_ref().is_some_and(|k| k.digest == f.digest)
                    && (d.destination.surface, &d.destination.conversation)
                        == (destination.surface, &destination.conversation)
                    && &d.audience == audience
            });
            given |= known;
            if known || sent.iter().any(|s| s.digest == f.digest) {
                continue;
            }
            let why = match turn.refused.get(i) {
                Some(None) if self.kept(&f.digest) => None,
                Some(None) => Some("it is not kept any more"),
                Some(Some(why)) => Some(why.as_str()),
                None => Some("it was not checked"),
            };
            let name = plain(&f.name);
            if let Some(why) = why {
                refused.push(format!("{name}: {why}."));
                continue;
            }
            let mut file = TurnFile { name, ..f.clone() };
            if !f.media_type.chars().all(|c| c.is_ascii_graphic()) {
                file.media_type = "application/octet-stream".into();
            }
            sent.push(file);
        }
        let by = Provenance::of(Born::Turn(turn));
        self.deliver_all(&by, stage, to, sent, given);
        let text = format!("[Not sent. {}]", refused.join(" "));
        // Two messages of one turn that nothing answers are told once.
        let told = self.state.deliveries.values().any(|d| {
            d.turn.as_ref() == Some(&turn.id)
                && d.text == text
                && d.destination.conversation == destination.conversation
                && &d.audience == audience
        });
        if !refused.is_empty() && !told {
            self.system_notice(Some(&turn.id), to, text);
        }
    }

    /// Files for nobody this turn answers: one without an audience in a turn
    /// that has several, or with one that did not ask.
    pub(crate) fn tell_unaddressed(&mut self, turn: &Turn, files: &[TurnFile]) {
        let audiences = self.audiences(turn);
        let nobody = files
            .iter()
            .filter(|f| !audiences.iter().any(|a| self.addressed(turn, f, a)))
            .count();
        if nobody > 0 {
            self.notice_home(
                &turn.conversation,
                turn.originals.clone(),
                format!("[{nobody} file(s) of this turn were not sent: it is not certain who they are for.]"),
            );
        }
    }

    fn kept(&self, digest: &str) -> bool {
        match self.file_writes.get(digest) {
            Some(write) => write.is_some(),
            None => self.store.has_file(digest).unwrap_or(false),
        }
    }

    /// Takes a declared file into this commit, or says why not.
    fn take(&mut self, turn: &Turn, f: &TurnFile) -> Result<(), String> {
        if f.bytes > MAX_FILE_BYTES {
            return Err(format!(
                "its {} are over the limit of {}. It stays at {}",
                megabytes(f.bytes),
                megabytes(MAX_FILE_BYTES),
                f.path
            ));
        }
        let workspace = self.workspace(&turn.conversation);
        let path = Path::new(&f.path);
        let within = |dir: &String| Path::new(dir).is_absolute() && path.starts_with(dir);
        let (file, _) = if let Some(dir) = workspace.filter(within) {
            self.hold_workspace(&dir, false)?.open(path)?
        } else if self.outputs(&turn.session).is_some_and(|d| within(&d)) {
            let outputs = self.output_root.as_ref();
            outputs.ok_or("its directory cannot be read")?.open(path)?
        } else {
            return Err("it is outside the workspace".into());
        };
        let body = read(file, MAX_FILE_BYTES)?;
        if body.len() as u64 != f.bytes || digest(&body) != f.digest {
            return Err("it changed after the turn".into());
        }
        self.file_writes.insert(f.digest.clone(), Some(body));
        Ok(())
    }

    /// Holds a workspace: the directory its name leads to when a worker opens
    /// there (`anew`), so that no link made later leads out of it.
    pub(crate) fn hold_workspace(&mut self, dir: &str, anew: bool) -> Result<&Root, String> {
        if anew {
            self.workspaces.remove(dir);
        }
        Ok(match self.workspaces.entry(dir.to_string()) {
            Entry::Occupied(held) => held.into_mut(),
            Entry::Vacant(new) => new.insert(root(Path::new(dir))?),
        })
    }

    /// The directory an adapter keeps this session's files in.
    pub(crate) fn outputs(&self, session: &crate::ids::SessionId) -> Option<String> {
        let root = self.config.adapter.outputs.as_ref()?;
        Some(Path::new(root).join(&session.0).display().to_string())
    }

    /// The files of a turn's result that the core took.
    fn taken(turn: &Turn) -> impl Iterator<Item = &TurnFile> {
        let files = match &turn.state {
            TurnState::Finished {
                result: TurnResult::Completed { files, .. },
                ..
            } => files.as_slice(),
            _ => &[],
        };
        let taken = files.iter().zip(&turn.refused);
        taken.filter_map(|(f, refused)| refused.is_none().then_some(f))
    }

    /// The one attempt that can still say what became of its message: the last,
    /// while the message waits for that. Sending a message again retires every
    /// earlier attempt for good: a late word of one is evidence, no more.
    pub(crate) fn current(&self, a: &Attempt) -> bool {
        let original = self.state.originals.get(&a.original);
        original.is_some_and(|o| {
            let waits = matches!(o.phase, Phase::Submitting | Phase::Uncertain { .. });
            waits && o.attempts.last() == Some(&a.id)
        })
    }

    /// Nobody has to settle a late answer, so the files of a turn wait for one
    /// until the session's next turn, or its end.
    fn expired(&self, turn: &Turn) -> bool {
        let newer = |t: &Turn| t.session == turn.session && t.started_at > turn.started_at;
        let session = self.state.sessions.get(&turn.session);
        Self::taken(turn).next().is_some()
            && (session.is_none_or(|s| s.state == SessionState::Archived)
                || self.state.turns.values().any(newer))
    }

    /// The messages whose only answer goes with the files of its turn, in this
    /// commit: each is told, and stays without an answer.
    fn close_late(&mut self) {
        let over = |o: &Original| {
            let last = self.state.attempts.get(o.attempts.last()?)?;
            let turn = self.state.turns.get(&last.turn)?;
            let over = matches!(o.phase, Phase::Uncertain { .. }) && self.expired(turn);
            over.then(|| (o.clone(), turn.id.clone()))
        };
        let originals = self.state.originals.values();
        let over: Vec<(Original, TurnId)> = originals.filter_map(over).collect();
        for (o, turn) in over {
            self.force_phase(&o.id, Phase::Unanswered { turn });
            self.release_obligation(&o.id);
            let text = "[It was never confirmed that this message was part of the work it was sent \
                        into, and the files of that work are not kept any more. The message stays \
                        without an answer: ask again if you still need it.]";
            if o.author.is_human() {
                let to = o.return_address.clone();
                self.notice(Some(&o.conversation), to, vec![o.id], text.into());
            } else {
                self.notice_home(&o.conversation, vec![o.id.clone()], text.into());
            }
        }
    }

    /// Drops the files nobody needs any more, with the commit that ends the
    /// need: no delivery of it is open, and no message may still be answered
    /// by the turn that made it.
    pub(crate) fn drop_files(&mut self) -> Result<(), CoreError> {
        let files = self.store.files()?;
        if files.is_empty() && self.file_writes.is_empty() {
            return Ok(());
        }
        self.close_late();
        for digest in files {
            self.file_writes.entry(digest).or_insert(None);
        }
        let mut writes = std::mem::take(&mut self.file_writes);
        writes.retain(|digest, body| match (self.needed(digest), &body) {
            (true, None) => false,
            (true, Some(_)) => true,
            (false, _) => {
                *body = None;
                true
            }
        });
        self.file_writes = writes;
        Ok(())
    }

    fn needed(&self, digest: &str) -> bool {
        let open = |d: &Delivery| {
            d.file.as_ref().is_some_and(|f| f.digest == digest)
                && matches!(
                    d.state,
                    DeliveryState::Pending
                        | DeliveryState::Sending { .. }
                        | DeliveryState::Uncertain { .. }
                )
        };
        let brings = |a: &Attempt| {
            let turn = self.state.turns.get(&a.turn);
            turn.is_some_and(|t| Self::taken(t).any(|f| f.digest == digest) && !self.expired(t))
                && self.current(a)
        };
        self.state.deliveries.values().any(open) || self.state.attempts.values().any(brings)
    }

    /// Nobody knows whether a file arrived: its human is told, once, in
    /// Spanish and in English. The core does not know a conversation's
    /// language, and this notice is the only word the person gets of it
    /// (the `BrainStorm` conversation, 2026-12-20: an English-only notice in a Spanish
    /// conversation).
    pub(crate) fn file_unconfirmed(&mut self, d: &Delivery) {
        if let Some(f) = &d.file {
            let to = To {
                address: &d.destination,
                audience: &d.audience,
                covers: &d.covers,
                whom: d.speaks_to.unwrap_or_default(),
            };
            self.system_notice(d.turn.as_ref(), &to, unconfirmed_notice(&f.name));
        }
    }

    /// Whether a delivery can be sent again: a file needs its bytes, which a
    /// conversation brought from another store does not have.
    pub(crate) fn sendable(&self, d: &Delivery) -> bool {
        d.file.as_ref().is_none_or(|f| self.kept(&f.digest))
    }
}

/// What the person is told of a file nobody knows arrived.
pub(crate) fn unconfirmed_notice(name: &str) -> String {
    format!(
        "[No puedo confirmar que {name} haya llegado. Queda guardado y no lo vuelvo a enviar por mi cuenta.]\n\
         [I cannot confirm that {name} arrived. It is kept and not sent again by itself.]"
    )
}

fn megabytes(bytes: u64) -> String {
    format!("{}.{} MB", bytes / 1_000_000, bytes % 1_000_000 / 100_000)
}

/// A name that is only a name.
fn plain(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| {
            if matches!(c, '/' | '\\' | '"') {
                '_'
            } else {
                c
            }
        })
        .take(120)
        .collect();
    if name.trim().is_empty() {
        "file".into()
    } else {
        name
    }
}

/// Whether an original may still run: by an automatic step, or by the human's
/// explicit decision to send one that ended uncertain, in reconciliation or
/// unanswered again (`Core::resolve`). Its files are needed until then.
/// A voice note that came with no words written down: a surface brings one
/// that was as a voice transcript, and names the sound `voice.ogg`.
fn unheard(o: &Original) -> bool {
    o.kind == crate::model::InputKind::File && o.attachments.iter().any(|a| a.name == "voice.ogg")
}

fn awaited(phase: &Phase) -> bool {
    !matches!(
        phase,
        Phase::Answered | Phase::Interrupted | Phase::Resolved { .. }
    )
}
