//! What the paired person writes in DaimonApp, and what is answered there,
//! shown in this conversation's Telegram topic too: whoever has more than one
//! client sees the whole conversation in each. The other way is `stream.rs`.
//!
//! A copy is a view of what the core already recorded, never a record of it:
//! it is no original, no delivery and no obligation, so it starts no turn,
//! answers nothing, closes nothing and is nobody's word a second time. The
//! core does not know of it, and nothing waits for it.
//!
//! - **What is copied.** The person's own message (text and files), under who
//!   wrote it and from which client, as the door recorded it; and what went to
//!   the app for everyone: the final answer, its files, and the core's own
//!   notices about either or about the conversation (its goal). The rule for an answer is where it went, not what
//!   its turn began with: one that a worker's end opened goes to where the
//!   person wrote last. Never a text written on the way to an answer, an
//!   internal message, or anything for one person alone.
//! - **Once.** Each has the id of what it copies. An answer that this topic
//!   got as its own is not copied, nor one that went to two places of the app
//!   a second time.
//! - **To the topic of this conversation**, whichever window of the app it was
//!   written in or shown in.
//! - **By the way an answer goes** (`telegram.rs`): the same writes, format,
//!   pacing, budget and rate limit. Without a sound. When deliveries go
//!   through the shared outbox (#2151), copies go with them, and this file's
//!   receipts end.
//! - **At most once.** `sending` is on the disk before the write. A start that
//!   finds it takes it as sent, and so is one whose answer was lost. Only what
//!   is proven not sent (no connection, a rate limit) stays owed, for a day.
//! - **In order.** One line: a message goes before what answers it.
//! - **From here on.** `copies.json` begins at the core's newest id, with no
//!   history. It begins again so where another release served in between (its
//!   process id is in the ready file, which every release writes) or the store
//!   was put back: what was missed is not told late, all at once. No ready file
//!   says nothing of another release, and drops nothing.
//!
//! The file is bounded: ids only, what is owed for a day at most, and a fixed
//! number of messages to reply to. The bytes of a file are where they already
//! were (the core, the app's own copy, what the person attached): none is kept
//! for this.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use daimon_core::Core;
use daimon_core::files::MAX_FILE_BYTES;
use daimon_core::host::HostHandle;
use daimon_core::ids::{DeliveryId, Timestamp};
use daimon_core::model::{
    Attachment, Audience, Author, Delivery, DeliveryKind, DeliveryState, InputKind, Original,
    ResolveAction, ReturnAddress, Surface, TurnFile,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::stream::{number, visible_to};
use crate::{Config, call, media, now};

/// How long a copy that could not be sent stays owed: as long as what the
/// person attached is kept.
const OWED_FOR: u64 = 24 * 60 * 60 * 1_000;
/// The most copies owed, and the most messages whose answers may name them.
const MOST: usize = 256;

/// One thing to copy, by its id in the core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Owed {
    id: String,
    /// The message of it that comes next: a long text or a file takes its own.
    next: u32,
    /// That one is on its way, or was when the process ended.
    sending: bool,
    /// Since when.
    since: u64,
}

/// What is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    /// The conversation.
    of: String,
    /// The process that served last with this file, as its ready file said.
    pid: Option<u64>,
    /// The first id it looks at.
    first: u64,
    /// Everything up to this id was looked at.
    seen: u64,
    /// Except these: a text of a turn that goes on, which may prove to be the
    /// answer.
    waits: BTreeSet<String>,
    owed: Vec<Owed>,
    /// The Telegram message of what the person wrote.
    messages: Vec<(String, String)>,
}

impl Kept {
    fn from_here(of: &str, sequence: u64) -> Self {
        Self {
            of: of.to_owned(),
            pid: None,
            first: sequence + 1,
            seen: sequence,
            waits: BTreeSet::new(),
            owed: Vec::new(),
            messages: Vec::new(),
        }
    }
}

/// The process id in the ready file: of the last release that served.
fn served(ready: &Path) -> Option<u64> {
    let said: Value = serde_json::from_slice(&std::fs::read(ready).ok()?).ok()?;
    said["pid"].as_u64()
}

/// The copies of one conversation.
pub(crate) struct Copies {
    path: PathBuf,
    ready: PathBuf,
    kept: Kept,
    /// The core's outbox position looked at.
    after: Option<u64>,
}

/// One message of a copy, as the send loop writes any other. The delivery is
/// of the loop alone: the core never had it.
pub(crate) struct Copy {
    pub delivery: Delivery,
    /// What its text goes on from.
    pub before: String,
    /// Nothing more of it follows.
    pub last: bool,
}

impl Copies {
    /// Before anything is served, and before this process writes its ready
    /// file.
    pub(crate) fn open(config: &Config, sequence: u64) -> Self {
        let path = config.dir.join("copies.json");
        let of = &config.conversation.id;
        let kept = match std::fs::read(&path).map(|raw| serde_json::from_slice::<Kept>(&raw)) {
            Ok(Ok(kept))
                if kept.of == *of
                    && kept.seen <= sequence
                    && served(&config.ready_file).is_none_or(|p| Some(p) == kept.pid) =>
            {
                Some(kept)
            }
            Ok(_) => {
                eprintln!(
                    "daimon-entry: copies of the app in Telegram go on from here: another release served meanwhile, or their record is not of this conversation as it is"
                );
                None
            }
            Err(_) => None,
        };
        let mut kept = kept.unwrap_or_else(|| Kept::from_here(of, sequence));
        for owed in kept.owed.iter_mut().filter(|o| o.sending) {
            // It may be there: never written again.
            owed.next += 1;
            owed.sending = false;
        }
        let copies = Self {
            path,
            ready: config.ready_file.clone(),
            kept,
            after: None,
        };
        copies.save();
        copies
    }

    /// Written whole and synced, then renamed into place.
    fn save(&self) -> bool {
        let new = self.path.with_extension("json.new");
        let write = || -> std::io::Result<()> {
            let mut f = std::fs::File::create(&new)?;
            f.write_all(&serde_json::to_vec(&self.kept)?)?;
            f.sync_all()?;
            std::fs::rename(&new, &self.path)?;
            if let Some(dir) = self.path.parent() {
                std::fs::File::open(dir)?.sync_all()?;
            }
            Ok(())
        };
        match write() {
            Ok(()) => true,
            Err(e) => {
                eprintln!("daimon-entry: {} is not written: {e}", self.path.display());
                false
            }
        }
    }

    /// Looks at what the core recorded since the last time. False when the
    /// core is gone.
    pub(crate) fn look(&mut self, handle: &HostHandle, config: &Config) -> bool {
        let (after, kept) = (self.after, self.kept.clone());
        let human = config.human.clone();
        let Some(news) = call(handle, move |core, _| {
            let (_, at) = core.store().outbox_bounds().ok()?;
            (after != Some(at)).then(|| (at, core.sequence(), found(core, &kept, &human)))
        }) else {
            return false;
        };
        let was = self.kept.clone();
        if let Some((at, sequence, (owed, waits))) = news {
            let since = now();
            self.after = Some(at);
            self.kept.seen = sequence;
            self.kept.waits = waits;
            self.kept.owed.extend(owed.into_iter().map(|id| Owed {
                id,
                next: 0,
                sending: false,
                since,
            }));
        }
        let me = u64::from(std::process::id());
        if self.kept.pid != Some(me) && served(&self.ready) == Some(me) {
            self.kept.pid = Some(me);
        }
        let old = now().saturating_sub(OWED_FOR);
        let before = self.kept.owed.len();
        self.kept.owed.retain(|o| o.since >= old);
        let many = self.kept.owed.len().saturating_sub(MOST);
        self.kept.owed.drain(..many);
        let left = before - self.kept.owed.len();
        if left > 0 {
            eprintln!("daimon-entry: {left} copies of the app were not sent to Telegram in time");
        }
        // How far it looked is written with what it found: from an earlier
        // point it finds the same again, and nothing of it was sent.
        let found = |k: &Kept| (k.owed.clone(), k.waits.clone(), k.pid);
        if found(&self.kept) != found(&was) {
            self.save();
        }
        true
    }

    /// Whether anything is owed. `words`: only whether the next is what the
    /// person wrote, which goes before any answer.
    pub(crate) fn owes(&self, words: bool) -> bool {
        (self.kept.owed.first()).is_some_and(|o| !words || o.id.starts_with("o-") && o.next == 0)
    }

    /// The next message to write, marked as on its way on the disk. None when
    /// nothing is owed, or it cannot be marked.
    pub(crate) fn next(&mut self, handle: &HostHandle, config: &Config) -> Option<Copy> {
        loop {
            let owed = self.kept.owed.first()?.clone();
            let who = crate::body::name_of_human(config);
            let (home, messages) = (config.conversation.id.clone(), self.kept.messages.clone());
            let copy = call(handle, move |core, _| {
                message(core, &owed, &home, who.as_deref(), &messages)
            })?;
            let Some(copy) = copy else {
                // Nothing more of it.
                self.kept.owed.remove(0);
                if !self.save() {
                    return None;
                }
                continue;
            };
            self.kept.owed.first_mut()?.sending = true;
            if self.save() {
                return Some(copy);
            }
            self.kept.owed.first_mut()?.sending = false;
            return None;
        }
    }

    /// Proven not sent: it is owed as it was.
    pub(crate) fn unsent(&mut self) {
        if let Some(o) = self.kept.owed.first_mut() {
            o.sending = false;
        }
        self.save();
    }

    /// It is there as this message, or nobody can tell: either way it is
    /// never written again.
    pub(crate) fn sent(&mut self, message: Option<String>, last: bool) {
        let Some(o) = self.kept.owed.first_mut() else {
            return;
        };
        o.sending = false;
        o.next += 1;
        if let Some(message) = message.filter(|_| o.next == 1 && o.id.starts_with("o-")) {
            self.kept.messages.push((o.id.clone(), message));
            let many = self.kept.messages.len().saturating_sub(MOST);
            self.kept.messages.drain(..many);
        }
        if last {
            self.kept.owed.remove(0);
        }
        self.save();
    }
}

/// Whether it is what the paired person wrote in the app, for everyone here.
fn written(o: &Original, home: &str, human: &str) -> bool {
    o.conversation.0 == home
        && o.surface == Surface::Web
        && matches!(&o.author, Author::Human { id } if id.0 == human)
        && o.audience == Audience::Everyone
        // The same message given again: they wrote it once.
        && o.again.is_none()
}

/// What became of one delivery.
enum Verdict {
    Copy,
    Wait,
    No,
}

fn verdict(core: &Core, d: &Delivery, human: &str, kept: &Kept) -> Verdict {
    let dismissed = DeliveryState::Resolved {
        action: ResolveAction::Dismissed,
    };
    if d.destination.surface != Surface::Web
        || d.audience != Audience::Everyone
        || d.state == dismissed
    {
        return Verdict::No;
    }
    let same = |x: &&Delivery| (&x.turn, &x.late) == (&d.turn, &d.late);
    let answers = |x: &Delivery| matches!(x.kind, DeliveryKind::Answer | DeliveryKind::File);
    let known = d.turn.is_some() || d.late.is_some();
    let here = known
        && core.deliveries().filter(same).any(|x| {
            x.destination.surface == Surface::Telegram
                && answers(x)
                && visible_to(&x.audience, human)
        });
    let twice = core.deliveries().any(|x| {
        x.destination.surface == Surface::Web
            && x.audience == d.audience
            && number(&x.id.0) < number(&d.id.0)
            && known
            && same(&x)
            && (x.kind, x.part, x.parts, &x.text) == (d.kind, d.part, d.parts, &d.text)
            && x.file.as_ref().map(|f| &f.digest) == d.file.as_ref().map(|f| &f.digest)
    });
    let ok = match d.kind {
        DeliveryKind::Progress => {
            let goes_on = (d.turn.as_ref()).is_some_and(|t| core.turn_goes_on(t));
            return if goes_on { Verdict::Wait } else { Verdict::No };
        }
        DeliveryKind::Answer => !on_the_way(core, d),
        DeliveryKind::File => true,
        // About what was copied, beside an answer that is, or of its own.
        DeliveryKind::Notice => {
            let about = core.originals().any(|o| {
                d.covers.contains(&o.id)
                    && written(o, &kept.of, human)
                    && number(&o.id.0).is_some_and(|n| n >= kept.first)
            });
            let beside = d.turn.is_some()
                && core.deliveries().filter(same).any(|x| {
                    x.destination.surface == Surface::Web && x.audience == d.audience && answers(x)
                });
            // Of the conversation itself (its goal, a Stop), which the core says
            // only where a person wrote last. What answers a command names it.
            let own = d.turn.is_none()
                && d.covers.is_empty()
                && d.conversation.is_some()
                && d.destination.message.is_none();
            about || beside || own
        }
    };
    // What was said to somebody else alone, as what they wrote.
    let answers_human = |paired: bool| {
        core.originals().any(|o| {
            d.covers.contains(&o.id)
                && matches!(&o.author, Author::Human { id } if (id.0 == human) == paired)
        })
    };
    let theirs = answers_human(false) && !answers_human(true);
    if ok && !here && !twice && !theirs {
        Verdict::Copy
    } else {
        Verdict::No
    }
}

/// Whether a text of an answer was given while its turn worked, and another
/// came after it. The app has each as a message, and the core counts them as
/// parts of the answer once the turn ends; in Telegram such a text is
/// progress, and the answer is the last one.
fn on_the_way(core: &Core, d: &Delivery) -> bool {
    d.said.is_some()
        && core.deliveries().any(|x| {
            x.kind == DeliveryKind::Answer
                && (&x.turn, &x.late) == (&d.turn, &d.late)
                && x.destination == d.destination
                && x.audience == d.audience
                && x.said != d.said
                && x.part > d.part
        })
}

/// What is new to copy, in order, and what is not known yet.
fn found(core: &Core, kept: &Kept, human: &str) -> (Vec<String>, BTreeSet<String>) {
    let new = |id: &str| {
        number(id).filter(|n| *n > kept.seen && *n >= kept.first || kept.waits.contains(id))
    };
    let mut waits = BTreeSet::new();
    let mut copied = Vec::new();
    // An answer goes after everything recorded before its last part.
    let mut last: BTreeMap<_, u64> = BTreeMap::new();
    for (n, d) in core.deliveries().filter_map(|d| Some((new(&d.id.0)?, d))) {
        match verdict(core, d, human, kept) {
            Verdict::No => {}
            Verdict::Wait => {
                waits.insert(d.id.0.clone());
            }
            Verdict::Copy => {
                let of = (d.turn.clone(), d.late.clone());
                if of != (None, None) {
                    let at = last.entry(of).or_default();
                    *at = n.max(*at);
                }
                copied.push((n, d));
            }
        }
    }
    let rank = |k: DeliveryKind| match k {
        DeliveryKind::File => 1,
        DeliveryKind::Notice => 2,
        DeliveryKind::Answer | DeliveryKind::Progress => 0,
    };
    let mut line: Vec<_> = copied
        .into_iter()
        .map(|(n, d)| {
            let at = last.get(&(d.turn.clone(), d.late.clone())).copied();
            ((at.unwrap_or(n), rank(d.kind), d.part, n), d.id.0.clone())
        })
        .collect();
    line.extend(
        core.originals()
            .filter(|o| written(o, &kept.of, human))
            .filter_map(|o| Some(((new(&o.id.0)?, 0, 0, 0), o.id.0.clone()))),
    );
    line.sort();
    (line.into_iter().map(|(_, id)| id).collect(), waits)
}

/// Who wrote it, and from which client, in the words the app shows
/// (`dashboard/web/integrator-stream.js`).
fn heading(o: &Original, who: Option<&str>) -> String {
    let client = o.envelope.as_ref().and_then(|e| e.client.as_ref());
    let (surface, device) = client.map_or((None, None), |c| {
        (Some(c.surface.as_str()), c.device.as_deref())
    });
    let mut said = match surface {
        Some("daimonapp-web") => "DaimonApp web".to_owned(),
        Some("holodeck") => "Holodeck".to_owned(),
        _ => "DaimonApp".to_owned(),
    };
    if let Some(device) = device {
        let device = match device {
            "phone" => "teléfono",
            "tablet" => "tableta",
            "desktop" => "computadora",
            "headset" => "visor",
            other => other,
        };
        said = format!("{said} ({device})");
    }
    if o.kind == InputKind::VoiceTranscript || surface == Some("voice") {
        said.push_str(" · voz");
    }
    who.map_or_else(|| said.clone(), |who| format!("{who} · {said}"))
}

/// Without the lines that tell the model where the person marked a picture
/// (`web_files` in `ingress.rs`): the mark is in the app.
fn own_words(mut text: &str) -> &str {
    while text.starts_with(crate::ingress::MARKED) {
        text = text.split_once('\n').map_or("", |(_, rest)| rest);
    }
    text
}

/// One message of a copy: words, or a file.
enum Piece {
    Words(String, String),
    File(TurnFile),
}

fn words(text: &str) -> Vec<Piece> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let limit = Surface::Telegram.text_limit().unwrap_or(usize::MAX);
    let mut before = String::new();
    let mut out = Vec::new();
    for part in daimon_core::segment::segments(text, limit) {
        out.push(Piece::Words(before.clone(), part.clone()));
        before.push_str(&part);
    }
    out
}

fn attached(f: &Attachment) -> TurnFile {
    TurnFile {
        path: String::new(),
        name: f.name.clone(),
        media_type: f.media_type.clone(),
        bytes: f.bytes,
        digest: f.digest.clone(),
        audience: None,
    }
}

/// The message that is next of what is owed, or none when there is no more.
fn message(
    core: &Core,
    owed: &Owed,
    home: &str,
    who: Option<&str>,
    messages: &[(String, String)],
) -> Option<Copy> {
    let of = |id: &str| {
        messages
            .iter()
            .find(|(o, _)| o == id)
            .map(|(_, m)| m.clone())
    };
    let (pieces, to) = if let Some(o) = core.originals().find(|o| o.id.0 == owed.id) {
        let said = own_words(media::without_note(&o.text, &o.attachments));
        let text = format!("**{}**\n{said}", heading(o, who));
        let mut pieces = words(text.trim_end());
        pieces.extend(o.attachments.iter().map(|f| Piece::File(attached(f))));
        (pieces, of(&owed.id))
    } else {
        let d = core.deliveries().find(|d| d.id.0 == owed.id)?;
        let pieces = match &d.file {
            Some(file) => vec![Piece::File(file.clone())],
            None => words(&d.text),
        };
        (pieces, d.covers.iter().find_map(|o| of(&o.0)))
    };
    let last = pieces.len() <= owed.next as usize + 1;
    let piece = pieces.into_iter().nth(usize::try_from(owed.next).ok()?)?;
    let (text, file, before) = match piece {
        Piece::Words(before, text) => (text, None, before),
        Piece::File(file) => (file.name.clone(), Some(file), String::new()),
    };
    Some(Copy {
        before,
        last,
        delivery: Delivery {
            id: DeliveryId::new(format!("copy:{}:{}", owed.id, owed.next)),
            conversation: None,
            turn: None,
            covers: Vec::new(),
            destination: ReturnAddress {
                surface: Surface::Telegram,
                conversation: home.to_owned(),
                message: to,
            },
            audience: Audience::Everyone,
            part: 0,
            parts: 1,
            kind: if file.is_some() {
                DeliveryKind::File
            } else {
                DeliveryKind::Answer
            },
            text,
            file,
            state: DeliveryState::Pending,
            created_at: Timestamp(owed.since),
            late: None,
            said: None,
            progress: None,
            quiet: true,
        },
    })
}

/// The bytes of a file that is sent: the core's own, the copy the app was
/// given, or what the person attached.
pub(crate) fn bytes(handle: &HostHandle, config: &Config, digest: &str) -> Option<Vec<u8>> {
    let of = digest.to_owned();
    if let Some(Ok(Some(bytes))) = call(handle, move |core, _| core.file(&of)) {
        return Some(bytes);
    }
    let sha = digest.trim_start_matches("sha256:");
    daimon_engine_flag::read_gateway_file(&config.flag_store, sha, MAX_FILE_BYTES)
        .ok()
        .or_else(|| std::fs::read(config.attachments().join(sha)).ok())
}

#[cfg(test)]
#[path = "../tests/unit/copies.rs"]
mod tests;
