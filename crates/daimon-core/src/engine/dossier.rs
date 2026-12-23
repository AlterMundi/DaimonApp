//! The dossier of each project (#1784): written by the core with the results
//! it records, and by whoever rules through the `dossier` call. What each
//! holds and how it reads is [`crate::dossier`]; the entry writes the files.

use std::fmt::Write as _;

use super::children::child_id;
use super::commission::is_request;
use super::control::said;
use super::{Core, brake::is_return};
use crate::contract::{ControllerRefusal, ControllerReply};
use crate::dossier::{
    Dossier, DossierEntry, DossierFile, DossierFiles, Entry, NOTES_MAX, Ruling, bounded, cut,
};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConsultationId, ConversationId, OriginalId, SessionId, Timestamp};
use crate::margin;
use crate::model::{
    Audience, Author, CommissionState, ConsultScope, Consultation, ConsultationState, Conversation,
    ObligationState, Original, Phase, ProjectMark, Turn, TurnResult, Visibility,
};

/// Lines of the index a continuity block carries, and rulings of one project
/// the `project_index` call lists.
const INDEX_LINES: usize = 12;
const INDEX_RULINGS: usize = 20;
/// Failures of the files' writer: the first retry, and the longest.
const RETRY_MS: u64 = 30_000;
const RETRY_MAX_MS: u64 = 60 * 60 * 1000;

fn refused(reason: ControllerRefusal) -> ControllerReply {
    ControllerReply::Refused { reason }
}

fn not(why: impl Into<String>) -> ControllerReply {
    ControllerReply::NotDone { why: why.into() }
}

impl Core {
    // ---- what it holds --------------------------------------------------

    fn entries_of(&self, id: &ConversationId) -> Vec<&DossierEntry> {
        let all = self.state.dossier_entries.values();
        let mut of: Vec<&DossierEntry> = all.filter(|e| &e.dossier == id).collect();
        of.sort_by_key(|e| e.seq);
        of
    }

    /// A project's dossier as whoever rules reads it, and the revision of its
    /// notes.
    pub(crate) fn dossier_now(&self, id: &ConversationId) -> (Option<String>, u64) {
        let dossier = self.state.dossiers.get(id);
        dossier.map_or((None, 0), |d| {
            (Some(d.current(&self.entries_of(id))), d.revision)
        })
    }

    fn dossier_of(&self, parent: &ConversationId, project: &str) -> Dossier {
        let id = child_id(parent, project);
        let held = self.state.dossiers.get(&id).cloned();
        held.unwrap_or_else(|| Dossier::new(id, parent.clone(), project))
    }

    /// Writes one thing down, in the operation it belongs to.
    fn write_down(&mut self, parent: &ConversationId, project: &str, what: Entry) {
        let mut d = self.dossier_of(parent, project);
        d.seq += 1;
        let entry = DossierEntry {
            id: self.next_id("e"),
            dossier: d.id.clone(),
            seq: d.seq,
            at: self.now,
            what,
        };
        self.put_dossier_entry(entry);
        self.put_dossier(d);
    }

    /// Who asked for something, and by which id they know it.
    fn asked_by(o: &Original) -> (String, String) {
        let request = o.consultation.as_ref().map_or(&o.id.0, |c| &c.0).clone();
        match &o.author {
            Author::Session {
                id, name, request, ..
            } => (name.clone().unwrap_or_else(|| id.clone()), request.clone()),
            Author::Human { id } => (format!("human:{id}"), request),
            Author::Conversation { id } => (id.0.clone(), request),
            Author::Module { name } => (name.clone(), request),
            Author::ExternalWriter { label } => (label.clone(), request),
            Author::Core => ("the Gateway".into(), request),
        }
    }

    /// The same, in one line.
    pub(crate) fn request_named(o: &Original) -> String {
        let (by, request) = Self::asked_by(o);
        format!("{request} of {by}")
    }

    /// Where a request about a project stands, and what it asked.
    fn asked_what(&self, o: &Original) -> (CommissionState, String) {
        let c = o.consultation.as_ref().filter(|_| is_request(o));
        match c.and_then(|c| self.state.consultations.get(c)) {
            Some(c) => (c.stand(), c.question.clone()),
            None => (
                o.commission
                    .as_ref()
                    .map_or(CommissionState::Answered, |m| m.state),
                o.text.clone(),
            ),
        }
    }

    /// The project an original is written down for, with the conversation
    /// that was asked: where projects have conversations of their own, a
    /// request that names one, wherever it was worked.
    fn written_for(&self, o: &Original) -> Option<(ConversationId, String)> {
        self.config.project_conversations?;
        let own = self.state.is_child(&o.conversation);
        let asked = is_request(o) || matches!(o.author, Author::Session { .. });
        let due = if own {
            asked
        } else {
            o.project.is_some() && (asked || self.answered_here(o))
        };
        let project = self.project_of(o).filter(|_| due)?;
        Some((self.address_of(&o.conversation), project))
    }

    /// A turn ended: what it answered about a project is written down with
    /// the answer itself, so a ruling is never given without its record.
    pub(crate) fn dossier_after(&mut self, turn: &Turn, result: &TurnResult) {
        if matches!(result, TurnResult::RefusedBeforeWork { .. }) {
            return;
        }
        let answer: Vec<&str> = match result {
            TurnResult::Completed { parts, .. } => parts.iter().map(|p| p.text.as_str()).collect(),
            _ => Vec::new(),
        };
        let answer = bounded(&answer.join("\n\n"));
        let mut done: Vec<String> = Vec::new();
        for oid in &turn.originals {
            let Ok(o) = self.original(oid) else { continue };
            // Sent again later: this turn never had it.
            if matches!(o.phase, Phase::Queued | Phase::RetainedUnsent { .. }) {
                continue;
            }
            let Some((parent, project)) = self.written_for(&o) else {
                continue;
            };
            if matches!(o.audience, Audience::Human { .. }) {
                self.write_down(&parent, &project, Entry::Private);
                continue;
            }
            // One that came back to be answered here is its writer's.
            let written = o.refers_to.as_ref().filter(|_| !is_request(&o));
            let asked = written.and_then(|h| self.original(h).ok());
            let asked = asked.as_ref().unwrap_or(&o);
            let (asked_by, request) = Self::asked_by(asked);
            if done.contains(&request) {
                continue;
            }
            let (state, question) = self.asked_what(asked);
            // What it reported goes with its answer, or stands for one.
            let reported = self.reported(&o, turn);
            let answer = match (answer.is_empty(), reported) {
                (true, None) => continue,
                (true, Some(said)) => bounded(&said),
                (false, None) => answer.clone(),
                (false, Some(said)) => bounded(&format!("{answer}\n\n{said}")),
            };
            done.push(request.clone());
            let ruling = Ruling {
                asked_by,
                request,
                question: bounded(crate::project::unaddressed(&question)),
                answer,
                state,
                turn: Some(turn.id.clone()),
                guide: turn.project.as_ref().and_then(|p| p.revision.clone()),
                again: self.read_again(turn, &project),
                stands: self.project_says(turn),
                main: !self.state.is_child(&turn.conversation),
            };
            self.write_down(&parent, &project, Entry::Ruling(Box::new(ruling)));
        }
    }

    /// What a turn reported of a request, beside its answer.
    fn reported(&self, o: &Original, turn: &Turn) -> Option<String> {
        let asked = o.consultation.as_ref();
        let c = asked.and_then(|c| self.state.consultations.get(c));
        let m = c
            .and_then(|c| c.commission.as_ref())
            .or(o.commission.as_ref())?;
        let of = m
            .reports
            .iter()
            .filter(|r| r.turn.as_ref() == Some(&turn.id));
        let lines: Vec<String> = of.map(crate::model::Report::line).collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The harness compacted while the turn ran: the revision its project's
    /// guide was given again at, or none (an empty one).
    fn read_again(&self, turn: &Turn, project: &str) -> Option<String> {
        let s = self.state.sessions.get(&turn.session)?;
        let during = |at: &Timestamp| *at >= turn.started_at;
        let given = s.restorations.iter().filter(|r| during(&r.compacted));
        let again = given
            .filter_map(|r| r.project.as_ref().filter(|p| p.id == project))
            .next_back()
            .and_then(|p| p.revision.clone());
        let compacted = turn.project.as_ref().is_some_and(|p| p.compacted)
            || s.compacted.as_ref().is_some_and(during)
            || again.is_some();
        compacted.then(|| again.unwrap_or_default())
    }

    /// A report made apart from the turn that had the request is an answer of
    /// its own.
    pub(crate) fn dossier_apart(
        &mut self,
        request: &OriginalId,
        text: &str,
        state: CommissionState,
    ) {
        let Ok(o) = self.original(request) else {
            return;
        };
        let Some((parent, project)) = self.written_for(&o) else {
            return;
        };
        let (asked_by, request) = Self::asked_by(&o);
        let (_, question) = self.asked_what(&o);
        let ruling = Ruling {
            asked_by,
            request,
            question: bounded(crate::project::unaddressed(&question)),
            answer: bounded(text),
            state,
            turn: None,
            guide: None,
            again: None,
            stands: None,
            main: !self.state.is_child(&o.conversation),
        };
        self.write_down(&parent, &project, Entry::Ruling(Box::new(ruling)));
    }

    // ---- the calls ------------------------------------------------------

    /// The project a call means: the one it names, else the one worked for.
    fn meant(
        &self,
        conv: &Conversation,
        live: Option<&Turn>,
        project: Option<&str>,
    ) -> Result<String, Box<ControllerReply>> {
        if let Some(name) = project {
            // One with a dossier is known here also when the list lost it.
            let at = self.address_of(&conv.id);
            if self.state.dossiers.contains_key(&child_id(&at, name)) {
                return Ok(name.into());
            }
            return self.project_named(name).map_err(|u| Box::new(u.into()));
        }
        live.and_then(|t| t.project.as_ref().map(|p| p.id.clone()))
            .or_else(|| conv.project.clone())
            .ok_or_else(|| Box::new(not("Name the project: this turn works for none.")))
    }

    pub(crate) fn dossier_op(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        project: Option<&str>,
        of: Option<&str>,
        notes: Option<String>,
        revision: Option<u64>,
    ) -> ControllerReply {
        if self.config.project_conversations.is_none() {
            return not(
                "This entry keeps no dossiers (its `project_conversations` setting is off).",
            );
        }
        let project = match self.meant(conv, live, project) {
            Ok(project) => project,
            Err(reply) => return *reply,
        };
        if let Some(of) = of {
            return self.others_dossier(&project, of);
        }
        let parent = self.address_of(&conv.id);
        let mut d = self.dossier_of(&parent, &project);
        let Some(notes) = notes else {
            let others = match self.others(&project) {
                Ok(all) if all.is_empty() => String::new(),
                Ok(all) => {
                    let names: Vec<&str> = all.iter().map(|(name, _)| name.as_str()).collect();
                    format!("\nAlso kept by: {} (read one with `of`).", names.join(", "))
                }
                Err(why) => format!("\nThose of others cannot be read: {why}."),
            };
            return said(format!("{}{others}", d.current(&self.entries_of(&d.id))));
        };
        if conv.parent.is_some() && conv.id != d.id {
            return not(format!(
                "The notes of project {project} are written in its own conversation or in the main one."
            ));
        }
        let notes = margin::one_line_end(notes.trim());
        if notes.len() > NOTES_MAX {
            return not(format!(
                "The notes have {} bytes and at most {NOTES_MAX} fit: close what is over (the record by month keeps every ruling and the people's words) and point at files instead of copying them.",
                notes.len()
            ));
        }
        if revision != Some(d.revision) {
            return not(format!(
                "The notes are at revision {} and you replace {}: read them again, take in what changed, and write them with revision {}.",
                d.revision,
                revision.map_or("none".into(), |r| r.to_string()),
                d.revision
            ));
        }
        d.notes = notes;
        d.revision += 1;
        d.seq += 1;
        d.noted = Some((self.now, conv.id.clone()));
        let now = d.revision;
        if conv.id == d.id
            && let Some(sid) = &conv.session
            && let Some(mut s) = self.state.sessions.get(sid).cloned()
        {
            s.notes = Some(now);
            self.put_session(s);
        }
        self.put_dossier(d);
        said(format!(
            "The notes of project {project} are at revision {now}."
        ))
    }

    fn others(&self, project: &str) -> Result<Vec<(String, String)>, String> {
        let source = self.config.dossiers.as_ref();
        source.map_or_else(|| Ok(Vec::new()), |d| d.others(project))
    }

    fn others_dossier(&self, project: &str, of: &str) -> ControllerReply {
        let all = match self.others(project) {
            Ok(all) => all,
            Err(why) => return not(format!("Those of others cannot be read: {why}.")),
        };
        if let Some((name, text)) = all.iter().find(|(n, _)| n.eq_ignore_ascii_case(of.trim())) {
            return said(format!(
                "Kept by {name}; theirs, and only theirs to change:\n{}",
                margin::one_line_end(text)
            ));
        }
        let names: Vec<&str> = all.iter().map(|(n, _)| n.as_str()).collect();
        not(if names.is_empty() {
            format!("Nobody else keeps a dossier of project {project} here.")
        } else {
            format!(
                "Of project {project} there are those of: {}.",
                names.join(", ")
            )
        })
    }

    pub(crate) fn index_op(&self, conv: &Conversation, project: Option<&str>) -> ControllerReply {
        if self.config.project_conversations.is_none() {
            return not("This entry keeps no index (its `project_conversations` setting is off).");
        }
        let at = self.address_of(&conv.id);
        let Some(name) = project else {
            let lines = self.index_lines(&at, usize::MAX);
            return said(if lines.is_empty() {
                "Nothing was asked about any project yet.".into()
            } else {
                lines.join("\n")
            });
        };
        let project = match self.meant(conv, None, Some(name)) {
            Ok(project) => project,
            Err(reply) => return *reply,
        };
        let id = child_id(&at, &project);
        let mut out = self
            .index_line(&id)
            .unwrap_or_else(|| format!("- {project}: nothing yet"));
        let entries = self.entries_of(&id);
        for e in entries.iter().rev().take(INDEX_RULINGS) {
            let _ = write!(out, "\n  {}", Self::index_entry(e));
        }
        for open in self.projects().iter().filter(|p| p.conversation == id) {
            for line in &open.open {
                let _ = write!(out, "\n  open: {line}");
            }
        }
        said(out)
    }

    fn index_entry(e: &DossierEntry) -> String {
        let at = &e.at.rfc3339()[..16];
        match &e.what {
            Entry::Words { by, text, .. } => format!("{at} {by} said: «{}»", cut(text, 200)),
            Entry::Private => {
                format!("{at} a private message, handled in the main conversation; not told here")
            }
            Entry::Ruling(r) => format!(
                "{at} {} asked by {} as {}{}: «{}» → {} (guide {})",
                r.state.as_str(),
                r.asked_by,
                r.request,
                if r.main {
                    ", handled in the main conversation"
                } else {
                    ""
                },
                cut(&r.question, 200),
                r.verdict(),
                r.again
                    .as_deref()
                    .filter(|a| !a.is_empty())
                    .or(r.guide.as_deref())
                    .unwrap_or("not known")
            ),
        }
    }

    /// One line per project: what was last ruled, and how it stands.
    pub(crate) fn index_lines(&self, parent: &ConversationId, most: usize) -> Vec<String> {
        let views = self.projects();
        let mine = views.iter().filter(|p| &p.parent == parent);
        mine.filter_map(|p| self.index_line(&p.conversation))
            .take(most)
            .collect()
    }

    fn index_line(&self, id: &ConversationId) -> Option<String> {
        let p = self
            .projects()
            .into_iter()
            .find(|p| &p.conversation == id)?;
        let entries = self.entries_of(id);
        let ruled = |e: &&&DossierEntry| matches!(e.what, Entry::Ruling(_));
        let rulings = entries.iter().filter(ruled).count();
        let last = entries.iter().rev().find(ruled);
        let last = last.map_or_else(String::new, |e| format!("; last {}", Self::index_entry(e)));
        let private = entries.iter().filter(|e| e.what == Entry::Private).count();
        let private = if private == 0 {
            String::new()
        } else {
            format!(", {private} private handled here")
        };
        let mut now = Vec::new();
        if p.here {
            now.push("worked in the main conversation".to_string());
        }
        if p.stopped {
            now.push("stopped".into());
        }
        if p.running {
            now.push("at work now".into());
        }
        if p.queued > 0 {
            let why = p.waits_for.map_or_else(String::new, |w| format!(" ({w})"));
            now.push(format!("{} waiting{why}", p.queued));
        }
        if !p.open.is_empty() {
            now.push(format!("{} open", p.open.len()));
        }
        if let Some(why) = p.file.error {
            now.push(format!("its files could not be written: {why}"));
        }
        let now = if now.is_empty() {
            "nothing open".into()
        } else {
            now.join(", ")
        };
        Some(format!(
            "- {}: {rulings} ruling(s){private}; {now}; notes at revision {}{last}",
            p.project, p.notes
        ))
    }

    /// The index in a continuity block of whoever is asked.
    pub(crate) fn index_block(&self, conv: &ConversationId) -> String {
        if self.config.project_conversations.is_none() || self.state.is_child(conv) {
            return String::new();
        }
        let lines = self.index_lines(conv, INDEX_LINES);
        if lines.is_empty() {
            return lines.concat();
        }
        let lines: Vec<String> = lines.iter().map(|l| cut(l, 400)).collect();
        format!(
            "\nThe projects you are asked about, each in its own conversation (project_index has more):\n{}\n",
            lines.join("\n")
        )
    }

    // ---- a person's words -----------------------------------------------

    /// The person a turn serves: who wrote to it, or whose question comes
    /// back to it.
    pub(crate) fn person_of(&self, turn: &Turn) -> Option<Original> {
        turn.originals
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .filter_map(|o| match &o.refers_to {
                Some(h) if is_return(o) => self.state.originals.get(h),
                _ => Some(o),
            })
            .find(|o| self.human_authority(o))
            .cloned()
    }

    /// What a turn serves goes to its project's conversation, a person's
    /// words as theirs. What was written in private is not passed on: it
    /// comes back at once, to be answered here with the project's guide.
    pub(crate) fn project_tell(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        project: &str,
        note: &str,
    ) -> ControllerReply {
        if self.config.project_conversations.is_none() {
            return not(
                "This entry keeps no conversation per project (its `project_conversations` setting is off): answer here; the `project` call gives you its guide.",
            );
        }
        let project = match self.project_named(project) {
            Ok(project) => project,
            Err(unknown) => return unknown.into(),
        };
        let Some(turn) = live else {
            return refused(ControllerRefusal::NoOriginal);
        };
        let here = turn.originals.iter().any(|o| {
            let o = self.state.originals.get(o);
            o.is_some_and(|o| {
                self.answered_here(o) && self.project_of(o).as_deref() == Some(&project)
            })
        });
        if here {
            return not(format!(
                "It came back to be answered here, with the guide of project {project}: answer it now, in this turn."
            ));
        }
        let passed = turn.consultations.iter().find(|c| {
            let c = self.state.consultations.get(c);
            c.is_some_and(|c| c.to == child_id(&conv.id, &project))
        });
        if let Some(c) = passed {
            return not(format!(
                "It was passed on in this turn already, as {c}: end the turn."
            ));
        }
        if self.consult_depth(live) >= self.config.consult_chain_limit {
            return refused(ControllerRefusal::ConsultationChainTooLong);
        }
        let person = self.person_of(turn);
        let question = match (&person, note) {
            (None, "") => {
                return not(
                    "No person's words are in this turn: say in `note` what the project's conversation is to do.",
                );
            }
            (None, note) => note.to_string(),
            (Some(o), "") => o.text.clone(),
            (Some(o), note) => format!(
                "{}\n\n[Beside it, from the main conversation and not from whoever wrote it: {note}]",
                o.text
            ),
        };
        let mark = ProjectMark {
            id: project.clone(),
            revision: None,
        };
        let private = person
            .as_ref()
            .is_some_and(|o| matches!(o.audience, Audience::Human { .. }));
        let to = if private {
            conv.id.clone()
        } else {
            self.worked_at(&conv.id, Some(&project))
        };
        if to == conv.id {
            let Some(person) = person else {
                return not(format!(
                    "Project {project} is worked in this conversation now: do it here; the `project` call gives you its guide."
                ));
            };
            let why = if private {
                "It was written to you in private, so it was not passed on to the project's conversation."
            } else {
                "The project is worked in this conversation now."
            };
            let cid = self.open_here(conv, turn, &person, question, mark);
            if !private {
                self.words_down(&conv.id, &project, &person);
            }
            if let Some(c) = self.state.consultations.get(&cid).cloned() {
                self.answer_here(&c, why);
            }
            return said(format!(
                "{why} It comes back to you in the next turn, with the guide of project {project}: end this one without answering it, and answer it there."
            ));
        }
        let original = person.as_ref().map(|o| o.id.clone());
        let cid = self.open_consultation(
            conv,
            live,
            original,
            None,
            &conv.id,
            question,
            ConsultScope::Conversation,
            Visibility::Shared,
            Some(mark),
        );
        if let Some(person) = person {
            let request = self
                .state
                .consultations
                .get(&cid)
                .map(|c| c.request.clone());
            if let Some(mut o) = request.and_then(|r| self.original(&r).ok()) {
                o.author = person.author.clone();
                o.attachments.clone_from(&person.attachments);
                self.store_original(o);
            }
            self.words_down(&conv.id, &project, &person);
        }
        ControllerReply::Ok {
            goal: None,
            consultation: Some(cid.clone()),
            topic: None,
            note: Some(format!(
                "Passed to the conversation of project {project} as {cid}, in the words of whoever wrote it. Its answer comes back here as a message. End your turn; it is not answered yet."
            )),
        }
    }

    fn words_down(&mut self, parent: &ConversationId, project: &str, person: &Original) {
        let words = Entry::Words {
            by: Self::asked_by(person).0,
            text: bounded(&person.text),
            original: person.id.clone(),
        };
        self.write_down(parent, project, words);
    }

    /// The question of a person that this conversation answers itself, in a
    /// turn of its own: open only until [`Core::answer_here`].
    fn open_here(
        &mut self,
        conv: &Conversation,
        turn: &Turn,
        person: &Original,
        question: String,
        project: ProjectMark,
    ) -> ConsultationId {
        let cid = ConsultationId::new(self.next_id("c"));
        let request = OriginalId::new(self.next_id("o"));
        self.put_consultation(Consultation {
            id: cid.clone(),
            from: conv.id.clone(),
            to: child_id(&conv.id, &project.id),
            original: Some(person.id.clone()),
            effective_author: person.effective_author(),
            return_to: conv.id.clone(),
            visibility: Visibility::Private,
            scope: ConsultScope::Conversation,
            question,
            request,
            state: ConsultationState::Open,
            deadline: self.now.plus(self.config.consultation_deadline_ms),
            result: Vec::new(),
            opened_at: self.now,
            answer: None,
            goal_revision: None,
            chain_revoked: false,
            depth: self.consult_depth(Some(turn)),
            stopped_early: None,
            commission: None,
            project: Some(project),
        });
        if let Ok(mut o) = self.original(&person.id) {
            if let Some(ob) = o.obligation.as_mut() {
                ob.state = ObligationState::AwaitingConsultation {
                    consultation: cid.clone(),
                };
            }
            self.put_original(o);
        }
        self.count_consult_round(&conv.id, Some(turn));
        if let Some(mut t) = self.state.turns.get(&turn.id).cloned() {
            t.consultations.push(cid.clone());
            self.put_turn(t);
        }
        self.emit(EventKind::ConsultationOpened {
            consultation: cid.clone(),
        });
        cid
    }

    /// The notes of its project were written elsewhere since this session had
    /// them: the next turn begins with them.
    pub(crate) fn notes_changed(
        &mut self,
        sid: &SessionId,
        conv: &ConversationId,
    ) -> Option<String> {
        if !self.state.is_child(conv) {
            return None;
        }
        let d = self.state.dossiers.get(conv)?.clone();
        let mut s = self.state.sessions.get(sid)?.clone();
        if s.notes == Some(d.revision) {
            return None;
        }
        s.notes = Some(d.revision);
        self.put_session(s);
        Some(format!(
            "\n[core: the notes of this project's dossier were written again in the main conversation, and are at revision {}:\n    {}]",
            d.revision,
            margin::indented(&d.notes, "    ")
        ))
    }

    // ---- its files ------------------------------------------------------

    /// The dossiers whose files do not hold all of them yet, as they are to
    /// be written now.
    #[must_use]
    pub fn dossiers_due(&self, now: Timestamp) -> Vec<DossierFiles> {
        let due = |d: &&Dossier| d.file.seq < d.seq && d.file.retry_at.is_none_or(|at| at <= now);
        let all = self.state.dossiers.values().filter(due);
        all.map(|d| {
            let entries = self.entries_of(&d.id);
            DossierFiles {
                id: d.id.clone(),
                project: d.project.clone(),
                seq: d.seq,
                current: d.current(&entries),
                months: d.months(&entries, d.file.seq),
            }
        })
        .collect()
    }

    /// What became of writing them. A failure loses nothing: it is told once
    /// to the human, and tried again ever more rarely.
    ///
    /// # Errors
    /// The store's.
    pub fn dossier_written(
        &mut self,
        now: Timestamp,
        id: &ConversationId,
        seq: u64,
        result: Result<(), String>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let Some(mut d) = core.state.dossiers.get(id).cloned() else {
                return Ok(());
            };
            match result {
                Ok(()) => {
                    d.file = DossierFile {
                        seq,
                        at: Some(now),
                        ..DossierFile::default()
                    };
                }
                Err(why) => {
                    let wait = RETRY_MS.saturating_mul(1 << d.file.failures.min(16));
                    d.file.failures += 1;
                    d.file.retry_at = Some(now.plus(wait.min(RETRY_MAX_MS)));
                    if !d.file.told {
                        d.file.told = core.notice_home(
                            &d.parent,
                            Vec::new(),
                            format!(
                                "[Project {}] Its dossier could not be written to its files: {why}. Nothing of it is lost: it is kept here and tried again.",
                                d.project
                            ),
                        );
                    }
                    d.file.error = Some(why);
                }
            }
            core.put_dossier(d);
            Ok(())
        })
    }
}
