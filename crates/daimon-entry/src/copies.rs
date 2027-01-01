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
//!   the app for everyone and speaks to them ([`Delivery::speaks_to`], decided
//!   when it was made; what does not say is not copied): the final
//!   answer, its files, and the core's own notices about either or about the
//!   conversation (its goal). The rule for an answer is where it went, not
//!   what its turn began with: one that a worker's end opened goes to where
//!   the person wrote last. Never a text written on the way to an answer, an
//!   internal message, or anything for one person alone.
//! - **And what a microphone heard**, under where and when: no client wrote it,
//!   so every one is shown it.
//! - **When it is in the app.** It is copied after our side gave it to the
//!   app, or may have: no proof that a device has it.
//! - **Nothing that is known later.** What a turn gives is not copied where its
//!   harness had not said, as it ended, whether it took a message sent into it
//!   ([`daimon_core::model::Turn::took_unsaid`]); nor is a text that comes after
//!   its turn ([`Delivery::late`]).
//! - **To the topic of this conversation**, whichever window of the app it was
//!   written in or shown in.
//! - **By the way an answer goes** (`telegram.rs`): the same writes, format,
//!   pacing, budget and rate limit. Without a sound. When deliveries go
//!   through the shared outbox (#2151), copies go with them, and this file's
//!   receipts end.
//! - **At most once.** The place in it that the write ends at is on the disk
//!   before the write. A start that finds it goes on from there, and so does
//!   one whose answer was lost: under the heading the first message had, so
//!   that nothing of it is there twice or missing. Only what is proven not
//!   sent (no connection, a rate limit) stays owed, for a day.
//! - **Holding nothing.** One that cannot be marked, or is held, is passed
//!   over: it takes no place of the bot's writes, and nothing waits for it.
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
use daimon_core::margin::name;
use daimon_core::model::{
    Audience, Delivery, DeliveryKind, DeliveryState, Heard, InputKind, Original, ResolveAction,
    ReturnAddress, SpeaksTo, Surface, TurnFile,
};
use daimon_core::segment::{self, Cut};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::stream::number;
use crate::telegram::Wording;
use crate::{Config, call, now};

/// How long a copy that could not be sent stays owed: as long as what the
/// person attached is kept.
const OWED_FOR: u64 = 24 * 60 * 60 * 1_000;
/// The most copies owed, and the most messages whose answers may name them.
const MOST: usize = 256;

/// One thing to copy, by its id in the core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Owed {
    id: String,
    /// Since when.
    since: u64,
    /// Up to where it was sent: bytes of its text (the heading too), and then
    /// one for each file.
    at: usize,
    /// Up to where the write goes that is on its way, or was when the process
    /// ended.
    to: Option<usize>,
    /// The heading its first message had.
    heading: Option<String>,
}

impl Owed {
    fn new(id: String, since: u64) -> Self {
        Self {
            id,
            since,
            at: 0,
            to: None,
            heading: None,
        }
    }

    /// What was on its way may be there: never written again.
    fn went(&mut self) {
        self.at = self.to.take().unwrap_or(self.at);
    }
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
    /// Except these: what the app does not have yet, and a text of a turn that
    /// goes on, which may prove to be the answer.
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
    /// The record could not be written, which is told once.
    unwritten: bool,
}

/// One message of a copy, as the send loop writes any other. The delivery is
/// of the loop alone: the core never had it.
pub(crate) struct Copy {
    pub delivery: Delivery,
    pub wording: Wording,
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
        kept.owed.iter_mut().for_each(Owed::went);
        let mut copies = Self {
            path,
            ready: config.ready_file.clone(),
            kept,
            after: None,
            unwritten: false,
        };
        copies.save();
        copies
    }

    /// Written whole and synced, then renamed into place.
    fn save(&mut self) -> bool {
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
        let written = write();
        if let Err(e) = &written
            && !self.unwritten
        {
            eprintln!("daimon-entry: {} is not written: {e}", self.path.display());
        }
        self.unwritten = written.is_err();
        written.is_ok()
    }

    /// Looks at what the core recorded since the last time. False when the
    /// core is gone.
    pub(crate) fn look(&mut self, handle: &HostHandle) -> bool {
        let (after, kept) = (self.after, self.kept.clone());
        let Some(news) = call(handle, move |core, _| {
            let (_, at) = core.store().outbox_bounds().ok()?;
            (after != Some(at)).then(|| (at, core.sequence(), found(core, &kept)))
        }) else {
            return false;
        };
        let was = self.kept.clone();
        if let Some((at, sequence, (owed, waits))) = news {
            let since = now();
            self.after = Some(at);
            self.kept.seen = sequence;
            self.kept.waits = waits;
            let owed = owed.into_iter().map(|(id, heading)| Owed {
                heading,
                ..Owed::new(id, since)
            });
            self.kept.owed.extend(owed);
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

    /// Whether anything is owed.
    pub(crate) fn owes(&self) -> bool {
        !self.kept.owed.is_empty()
    }

    /// The next message to write, marked as on its way on the disk. `words`:
    /// only if it is what the person wrote, which goes before any answer. None
    /// when nothing can go now, or it cannot be marked.
    pub(crate) fn next(
        &mut self,
        handle: &HostHandle,
        config: &Config,
        words: bool,
    ) -> Option<Copy> {
        let kept = self.kept.clone();
        let who = crate::body::name_of_human(config);
        let (over, next) = call(handle, move |core, _| {
            let mut over = Vec::new();
            for owed in &kept.owed {
                match message(core, owed, &kept, who.as_deref()) {
                    Next::Over => over.push(owed.id.clone()),
                    Next::Held => {}
                    Next::Is(copy, owed) => return (over, Some((copy, owed))),
                }
            }
            (over, None)
        })?;
        self.kept.owed.retain(|o| !over.contains(&o.id));
        let next = next.filter(|(_, o)| !words || o.id.starts_with("o-") && o.at == 0);
        let Some((copy, marked)) = next else {
            if !over.is_empty() {
                self.save();
            }
            return None;
        };
        let owed = self.kept.owed.iter_mut().find(|o| o.id == marked.id)?;
        let was = std::mem::replace(owed, marked);
        if self.save() {
            return Some(*copy);
        }
        if let Some(owed) = self.kept.owed.iter_mut().find(|o| o.id == was.id) {
            *owed = was;
        }
        None
    }

    fn on_its_way(&mut self) -> Option<&mut Owed> {
        self.kept.owed.iter_mut().find(|o| o.to.is_some())
    }

    /// Proven not sent: it is owed as it was.
    pub(crate) fn unsent(&mut self) {
        if let Some(o) = self.on_its_way() {
            o.to = None;
        }
        self.save();
    }

    /// It is there as this message, or nobody can tell: either way it is
    /// never written again.
    pub(crate) fn sent(&mut self, message: Option<String>, last: bool) {
        let Some(o) = self.on_its_way() else {
            return;
        };
        let (id, first) = (o.id.clone(), o.at == 0);
        o.went();
        if let Some(message) = message.filter(|_| first && id.starts_with("o-")) {
            self.kept.messages.push((id.clone(), message));
            let many = self.kept.messages.len().saturating_sub(MOST);
            self.kept.messages.drain(..many);
        }
        if last {
            self.kept.owed.retain(|o| o.id != id);
        }
        self.save();
    }
}

/// Whether it is what the paired person wrote in the app, for everyone here.
fn written(core: &Core, o: &Original, home: &str) -> bool {
    o.conversation.0 == home
        && o.surface == Surface::Web
        && core.wrote_paired(o)
        && o.audience == Audience::Everyone
        // The same message given again: they wrote it once.
        && o.again.is_none()
}

/// Whether it is what was heard in this conversation.
fn overheard(o: &Original, home: &str) -> bool {
    o.conversation.0 == home && o.heard().is_some()
}

/// What became of one delivery.
enum Verdict {
    Copy,
    Wait,
    No,
}

fn verdict(core: &Core, d: &Delivery) -> Verdict {
    let dismissed = DeliveryState::Resolved {
        action: ResolveAction::Dismissed,
    };
    if d.destination.surface != Surface::Web
        || d.audience != Audience::Everyone
        || d.late.is_some()
        || d.state == dismissed
    {
        return Verdict::No;
    }
    let copied = match d.kind {
        DeliveryKind::Progress => {
            let goes_on = (d.turn.as_ref()).is_some_and(|t| core.turn_goes_on(t));
            return if goes_on { Verdict::Wait } else { Verdict::No };
        }
        DeliveryKind::Answer => !on_the_way(core, d),
        DeliveryKind::File => true,
        // One about no message that names the place it answers is what a
        // command of the app got.
        DeliveryKind::Notice => {
            let of_the_conversation = d.conversation.is_some() && d.destination.message.is_none();
            d.turn.is_some() || !d.covers.is_empty() || of_the_conversation
        }
    };
    if !copied || d.speaks_to != Some(SpeaksTo::Paired) {
        Verdict::No
    } else if matches!(
        d.state,
        DeliveryState::Pending | DeliveryState::Sending { .. }
    ) {
        Verdict::Wait
    } else {
        Verdict::Copy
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

/// What is new to copy, in order, and what is not known yet. What was heard has
/// its heading already: a release that knows nothing of it, and finds it owed,
/// would say that the person wrote it.
fn found(core: &Core, kept: &Kept) -> (Vec<(String, Option<String>)>, BTreeSet<String>) {
    let new = |id: &str| {
        number(id).filter(|n| *n > kept.seen && *n >= kept.first || kept.waits.contains(id))
    };
    let mut waits = BTreeSet::new();
    let mut copied = Vec::new();
    // An answer goes after everything recorded before its last part.
    let mut last: BTreeMap<_, u64> = BTreeMap::new();
    for (n, d) in core.deliveries().filter_map(|d| Some((new(&d.id.0)?, d))) {
        match verdict(core, d) {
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
            let at = (at.unwrap_or(n), rank(d.kind), d.part, n);
            (at, (d.id.0.clone(), None))
        })
        .collect();
    line.extend(
        core.originals()
            .filter(|o| written(core, o, &kept.of) || overheard(o, &kept.of))
            .filter_map(|o| {
                let heading = o.heard().map(heard_at);
                Some(((new(&o.id.0)?, 0, 0, 0), (o.id.0.clone(), heading)))
            }),
    );
    line.sort();
    (line.into_iter().map(|(_, id)| id).collect(), waits)
}

/// Where and when it was heard, and who it seems to be.
fn heard_at(heard: &Heard) -> String {
    let (place, microphone) = (name(&heard.place), name(&heard.microphone));
    let mut said = format!("Oído en {place} ({microphone}) · {}", heard.when());
    if let Some(who) = &heard.seems {
        said = format!("{said} · parece {}", name(who));
        if let Some(sure) = heard.percent() {
            said = format!("{said} ({sure} %)");
        }
    }
    if let Some(cap) = heard.past() {
        said = format!(
            "{said} · retenido: pasó el tope de {} por hora y {} por día",
            cap.hour, cap.day
        );
    }
    said
}

/// Who wrote it, and from which client, in the words the app shows
/// (`dashboard/web/integrator-stream.js`).
fn heading(o: &Original, who: Option<&str>) -> String {
    if let Some(heard) = o.heard() {
        return heard_at(heard);
    }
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

/// What the person wrote, without the lines that the door wrote before it for
/// the model, of where they marked a picture (`WebFiles` in `ingress.rs`): the
/// mark is in the app.
fn own_words(o: &Original) -> &str {
    let marked = o.envelope.as_ref().and_then(|e| e.marked).unwrap_or(0);
    // A text of only marks lost the end of its last line.
    o.text.get(marked..).unwrap_or("")
}

/// What there is to write of something that is owed.
enum Next {
    /// Nothing more.
    Over,
    /// Nothing now.
    Held,
    /// This, and how it is owed while it is on its way.
    Is(Box<Copy>, Owed),
}

/// The message that is next of what is owed.
fn message(core: &Core, owed: &Owed, kept: &Kept, who: Option<&str>) -> Next {
    let of = |id: &str| {
        let mut all = kept.messages.iter();
        all.find(|(o, _)| o == id).map(|(_, m)| m.clone())
    };
    let mut heading_now = owed.heading.clone();
    let mut whole = true;
    let (text, files, to) = if let Some(o) = core.originals().find(|o| o.id.0 == owed.id) {
        let heading = heading_now.get_or_insert_with(|| heading(o, who));
        let text = format!("{heading}\n{}", own_words(o));
        let files = o.attachments.iter().map(|f| TurnFile {
            path: String::new(),
            name: f.name.clone(),
            media_type: f.media_type.clone(),
            bytes: f.bytes,
            digest: f.digest.clone(),
            audience: None,
        });
        (text.trim_end().to_owned(), files.collect(), of(&owed.id))
    } else {
        let Some(d) = core.deliveries().find(|d| d.id.0 == owed.id) else {
            return Next::Over;
        };
        match verdict(core, d) {
            Verdict::Copy => {}
            Verdict::Wait => return Next::Held,
            Verdict::No => return Next::Over,
        }
        whole = d.cut() == Some(Cut::default());
        // The text of a file is its name.
        let files: Vec<TurnFile> = d.file.iter().cloned().collect();
        let empty = !files.is_empty() || d.text.trim().is_empty();
        let text = if empty { String::new() } else { d.text.clone() };
        (text, files, d.covers.iter().find_map(|o| of(&o.0)))
    };
    let all = text.len() + files.len();
    let (end, (part, cut), file) = if let Some(rest) = text.get(owed.at..).filter(|t| !t.is_empty())
    {
        let limit = Surface::Telegram.text_limit().unwrap_or(usize::MAX);
        // Cut from its beginning each time, for the same parts.
        let mut from = 0;
        let mut parts = segment::pieces(&text, limit).into_iter();
        let same = parts.find(|(part, _)| {
            from += part.len();
            from - part.len() == owed.at
        });
        let (part, cut) = match same {
            Some((part, cut)) => (part, Some(cut).filter(|_| whole)),
            None => (segment::segments(rest, limit).swap_remove(0), None),
        };
        (owed.at + part.len(), (part, cut), None)
    } else {
        let next = owed.at.checked_sub(text.len());
        let Some(file) = next.and_then(|n| files.get(n)) else {
            return Next::Over;
        };
        (owed.at + 1, (file.name.clone(), None), Some(file.clone()))
    };
    let wording = match &heading_now {
        Some(heading) => Wording::Theirs {
            heading: heading.len().saturating_sub(owed.at),
        },
        None => Wording::Markdown(vec![(part.len(), cut)]),
    };
    let copy = Copy {
        wording,
        last: end >= all,
        delivery: Delivery {
            id: DeliveryId::new(format!("copy:{}:{}", owed.id, owed.at)),
            conversation: None,
            turn: None,
            covers: Vec::new(),
            destination: ReturnAddress {
                surface: Surface::Telegram,
                conversation: kept.of.clone(),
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
            text: part,
            file,
            state: DeliveryState::Pending,
            created_at: Timestamp(owed.since),
            late: None,
            said: None,
            progress: None,
            quiet: true,
            speaks_to: None,
            cut: None,
            aloud: None,
        },
    };
    let marked = Owed {
        to: Some(end),
        heading: heading_now,
        ..owed.clone()
    };
    Next::Is(Box::new(copy), marked)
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
