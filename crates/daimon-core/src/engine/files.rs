//! Files a turn made (#1555, #1631). Only those the adapter declares with the
//! outcome are delivered. The core reads each one when it takes the outcome,
//! from the conversation's workspace or the session's output directory and
//! through no link, checks it against its digest and keeps the bytes in the
//! same commit as the result: what becomes of the workspace later changes
//! nothing. Each is one delivery per turn, digest, destination and audience,
//! with the receipts of a text. The bytes are dropped when no delivery needs
//! them any more and no message may still turn out to be answered by their
//! turn. A file that is not sent is always told.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::Core;
use crate::error::CoreError;
use crate::files::{MAX_FILE_BYTES, digest, open_inside, read};
use crate::ids::{ConversationId, OriginalId, TurnId};
use crate::model::{
    AttemptState, Audience, Delivery, DeliveryKind, DeliveryState, Original, Phase, ResultPart,
    ReturnAddress, Surface, Turn, TurnFile, TurnResult, TurnState,
};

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

    /// Whether the human stopped this conversation and did not resume it.
    #[must_use]
    pub fn stopped(&self, conversation: &ConversationId) -> bool {
        let found = self.state.conversations.get(conversation);
        found.is_some_and(|c| c.stop.is_some())
    }

    /// The digests of the files that originals not settled yet still carry.
    #[must_use]
    pub fn attached(&self) -> BTreeSet<String> {
        let originals = self.state.originals.values();
        originals
            .filter(|o| !o.phase.is_terminal())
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
        covers: &[OriginalId],
        destination: &ReturnAddress,
        audience: &Audience,
    ) {
        if destination.surface == Surface::Internal {
            return;
        }
        let mut refused = Vec::new();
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
            if known {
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
            let id = self.create_delivery(
                Some(turn.id.clone()),
                covers.to_vec(),
                destination.clone(),
                audience.clone(),
                0,
                1,
                DeliveryKind::File,
                name.clone(),
            );
            if let Some(mut d) = self.state.deliveries.get(&id).cloned() {
                let plain_type = f.media_type.chars().all(|c| c.is_ascii_graphic());
                let mut file = TurnFile { name, ..f.clone() };
                if !plain_type {
                    file.media_type = "application/octet-stream".into();
                }
                d.file = Some(file);
                self.put_delivery(d);
            }
        }
        let text = format!("[Not sent. {}]", refused.join(" "));
        // Two messages of one turn that nothing answers are told once.
        let told = self.state.deliveries.values().any(|d| {
            d.turn.as_ref() == Some(&turn.id)
                && d.text == text
                && d.destination.conversation == destination.conversation
                && &d.audience == audience
        });
        if !refused.is_empty() && !told {
            self.create_delivery(
                Some(turn.id.clone()),
                covers.to_vec(),
                destination.clone(),
                audience.clone(),
                0,
                1,
                DeliveryKind::Notice,
                text,
            );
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
        let workspace = self.state.conversations.get(&turn.conversation);
        let roots = workspace
            .map(|c| PathBuf::from(&c.workspace))
            .into_iter()
            .chain(self.outputs(&turn.session).map(PathBuf::from));
        let path = Path::new(&f.path);
        let root = roots
            .filter(|r| r.is_absolute())
            .find(|r| path.starts_with(r))
            .ok_or("it is outside the workspace")?;
        let (file, _) = open_inside(&root, path)?;
        let body = read(file, MAX_FILE_BYTES)?;
        if body.len() as u64 != f.bytes || digest(&body) != f.digest {
            return Err("it changed after the turn".into());
        }
        self.file_writes.insert(f.digest.clone(), Some(body));
        Ok(())
    }

    /// The directory an adapter keeps this session's files in.
    pub(crate) fn outputs(&self, session: &crate::ids::SessionId) -> Option<String> {
        let root = self.config.adapter.outputs.as_ref()?;
        Some(Path::new(root).join(&session.0).display().to_string())
    }

    /// Drops the files nobody needs any more, with the commit that ends the
    /// need: no delivery of it is open, and no steer of a turn that made it
    /// waits to know whether that turn took it. Nobody has to settle such a
    /// steer, so it waits until the session's next turn at most.
    pub(crate) fn drop_files(&mut self) -> Result<(), CoreError> {
        for digest in self.store.files()? {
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
        let made = |t: &Turn| match &t.state {
            TurnState::Finished {
                result: TurnResult::Completed { files, .. },
                ..
            } => files
                .iter()
                .zip(&t.refused)
                .any(|(f, refused)| f.digest == digest && refused.is_none()),
            _ => false,
        };
        let last = |t: &Turn| {
            let mut turns = self.state.turns.values();
            !turns.any(|n| n.session == t.session && n.started_at > t.started_at)
        };
        let waits = |a: &crate::model::Attempt| {
            let turn = self.state.turns.get(&a.turn);
            a.state == AttemptState::ExposedUnconfirmed
                && turn.is_some_and(|t| made(t) && last(t))
                && self
                    .state
                    .originals
                    .get(&a.original)
                    .is_some_and(|o| matches!(o.phase, Phase::Uncertain { .. }))
        };
        self.state.deliveries.values().any(open) || self.state.attempts.values().any(waits)
    }

    /// Nobody knows whether a file arrived: its human is told, once.
    pub(crate) fn file_unconfirmed(&mut self, d: &Delivery) {
        if let Some(f) = &d.file {
            self.create_delivery(
                d.turn.clone(),
                d.covers.clone(),
                d.destination.clone(),
                d.audience.clone(),
                0,
                1,
                DeliveryKind::Notice,
                format!(
                    "[I cannot confirm that {} arrived. It is kept and not sent again by itself.]",
                    f.name
                ),
            );
        }
    }

    /// Whether a delivery can be sent again: a file needs its bytes, which a
    /// conversation brought from another store does not have.
    pub(crate) fn sendable(&self, d: &Delivery) -> bool {
        d.file.as_ref().is_none_or(|f| self.kept(&f.digest))
    }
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
