//! The model-free gate (design §5.4, §9.1, §10.2): observations become
//! occurrences with keys that never repeat, retained in a bounded backlog
//! and drained fairly into batches.
//!
//! - Every key carries the record's sequence number (`n<seq>`, durable,
//!   never reset by pruning, a source's removal or an import), then what it
//!   is about: `attention:<source>:n<seq>:<scope>:<item>:e<episode>:t<transition>`
//!   for a state item (the episode increments on each opening, the
//!   transition on each change within it), `…:e<episode>:r<k>` for a
//!   reminder, `attention:<source>:n<seq>:slot:<ms>` for a schedule slot and
//!   `attention:<source>:n<seq>:gap:<ms>` for a gap. Parts are
//!   percent-encoded, so two different parts never encode alike.
//! - A change of an open item is replaceable by a newer change of the same
//!   episode while nothing else of that item follows it in the backlog; an
//!   opening and a clearance are latched, and order is kept.
//! - Only a whole read clears: a partial read applies openings and changes,
//!   never a resolution or an absence.
//! - A full share retains nothing more of its source and records a gap; the
//!   gap is offered as its own occurrence once the share is below its
//!   limits (a gap is small and reserved apart, so it always fits).

use std::fmt::Write as _;

use crate::config::{AttentionConfig, BacklogLimits, SourceConfig, SourceKind};
use crate::schedule;
use crate::source::{Observation, ObservedItem, Read};
use crate::state::{Body, Gap, ItemState, MAX_TRACKED, Occurrence, OccurrenceKind, SourceState};

/// The dedup prefix of every key the module writes.
pub const PREFIX: &str = "attention:";

/// A key part, percent-encoded (every byte but `A-Z a-z 0-9 . _ -`), so the
/// encoding is unambiguous; a long one is named by its digest under `%h`,
/// which no encoding produces.
pub fn part(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    if out.len() > 96 {
        use sha2::{Digest as _, Sha256};
        return format!("%h{:x}", Sha256::digest(s.as_bytes()))[..34].to_string();
    }
    out
}

/// The next number of the record's sequence.
fn next(seq: &mut u64) -> u64 {
    *seq += 1;
    *seq
}

fn item_key(source: &str, seq: u64, item: &ItemState) -> String {
    format!(
        "{PREFIX}{}:n{seq}:{}:{}:e{}",
        part(source),
        part(&item.scope),
        part(&item.id),
        item.episode
    )
}

/// A scope or id as shown in a text (at most 128 bytes).
fn shown(s: &str) -> String {
    if s.len() <= 128 {
        return s.to_string();
    }
    let mut end = 128;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// An item's tracked identity: its scope and id, each encoded, so two
/// different pairs never join alike (review #1855 r2 §2).
pub fn identity(scope: &str, id: &str) -> String {
    use crate::source::component;
    format!("{}\n{}", component(scope), component(id))
}

/// The field (encoded pointer) of a collection member's scope.
fn field_of(scope: &str) -> Option<&str> {
    scope.split_once('#').map(|(field, _)| field)
}

/// What one observation changed.
#[derive(Debug, Default)]
pub struct Gated {
    /// Occurrences to retain, in order.
    pub occurrences: Vec<Occurrence>,
}

/// Applies one observation to its source's state (design §9.1): returns the
/// occurrences it yields. A failed read changes no item; a partial one
/// opens and changes, never clears.
pub fn observe(
    state: &mut SourceState,
    config: &SourceConfig,
    o: &Observation,
    seq: &mut u64,
) -> Gated {
    let mut out = Gated::default();
    let h = &mut state.health;
    h.last_check_at = Some(o.at);
    let (items, partial) = match &o.read {
        Read::Failed { reason } => {
            h.failures = h.failures.saturating_add(1);
            h.reason = Some(reason.clone());
            h.failing_since.get_or_insert(o.at);
            return out;
        }
        Read::Items { items, partial } => (items, partial.clone()),
        // A cursored inbox is applied by the step ([`crate::inbox::apply`]).
        Read::Inbox(_) => return out,
    };
    // A field that held a collection and now holds a separate value is a
    // malformed read of that collection: partial, its value never an item
    // (review #1855 r2 §2).
    let mut partial = partial;
    let mut broken = std::collections::BTreeSet::new();
    for item in items {
        match field_of(&item.scope) {
            Some(field) => {
                state.collections.insert(field.to_string());
            }
            None if state.collections.contains(&item.scope) => {
                broken.insert(item.scope.clone());
            }
            None => {}
        }
    }
    if !broken.is_empty() {
        let note = format!(
            "{} no longer hold(s) a collection",
            broken.iter().cloned().collect::<Vec<_>>().join(", ")
        );
        partial = Some(match partial {
            Some(p) => format!("{p}; {note}"),
            None => note,
        });
    }
    let h = &mut state.health;
    h.failures = 0;
    h.reason = None;
    h.failing_since = None;
    h.last_success_at = Some(o.at);
    h.partial.clone_from(&partial);
    let whole = partial.is_none();
    let mut seen = std::collections::BTreeSet::new();
    for item in items {
        if field_of(&item.scope).is_none() && broken.contains(&item.scope) {
            continue;
        }
        if config
            .min_severity
            .is_some_and(|min| item.severity.is_none_or(|s| s < min))
        {
            continue;
        }
        let id = identity(&item.scope, &item.id);
        seen.insert(id.clone());
        if !whole && !item.open {
            // A resolution in a partial read proves nothing (review
            // review #1855 §3): only a whole read clears.
            continue;
        }
        if let Some(occ) = transition(state, &config.id, &id, item, o.at, seq) {
            out.occurrences.push(occ);
        }
    }
    if whole {
        // Absence in a whole read is evidence of clearance.
        let gone: Vec<String> = state
            .items
            .iter()
            .filter(|(k, i)| i.open && !seen.contains(*k))
            .map(|(k, _)| k.clone())
            .collect();
        for k in gone {
            let Some(item) = state.items.get_mut(&k) else {
                continue;
            };
            item.open = false;
            item.transition += 1;
            item.seen_at = o.at;
            let n = next(seq);
            out.occurrences.push(occurrence(
                &config.id,
                n,
                item,
                OccurrenceKind::Cleared,
                "went away",
                None,
                o.at,
            ));
        }
    }
    forget_closed(state);
    out
}

/// One item's transition, if its revision moved.
fn transition(
    state: &mut SourceState,
    source: &str,
    id: &str,
    seen: &ObservedItem,
    at: u64,
    seq: &mut u64,
) -> Option<Occurrence> {
    let revision = seen.revision();
    if !state.items.contains_key(id) {
        state.items.insert(
            id.to_string(),
            ItemState {
                scope: seen.scope.clone(),
                id: seen.id.clone(),
                revision,
                open: seen.open,
                episode: u32::from(seen.open),
                transition: u32::from(seen.open),
                severity: seen.severity,
                opened_at: at,
                seen_at: at,
                reminders: 0,
            },
        );
        let item = state.items.get(id)?;
        // A closed item seen for the first time is only tracked.
        return seen.open.then(|| {
            occurrence(
                source,
                next(seq),
                item,
                OccurrenceKind::Opened,
                &seen.summary,
                Some(&seen.evidence),
                at,
            )
        });
    }
    let item = state.items.get_mut(id)?;
    item.seen_at = at;
    // The same revision in the same state is nothing new; a closed item
    // seen open again (identical or not) is a new episode (review
    // #1855 §3: an incident that left the report and returns).
    if item.revision == revision && item.open == seen.open {
        return None;
    }
    item.revision = revision;
    item.severity = seen.severity;
    let kind = match (item.open, seen.open) {
        (false, true) => {
            item.episode += 1;
            item.transition = 1;
            item.reminders = 0;
            item.opened_at = at;
            OccurrenceKind::Opened
        }
        (true, true) => {
            item.transition += 1;
            OccurrenceKind::Changed
        }
        (true, false) => {
            item.transition += 1;
            OccurrenceKind::Cleared
        }
        // A closed item that changes while closed: nothing to offer.
        (false, false) => return None,
    };
    item.open = seen.open;
    Some(occurrence(
        source,
        next(seq),
        item,
        kind,
        &seen.summary,
        Some(&seen.evidence),
        at,
    ))
}

fn occurrence(
    source: &str,
    seq: u64,
    item: &ItemState,
    kind: OccurrenceKind,
    summary: &str,
    evidence: Option<&str>,
    at: u64,
) -> Occurrence {
    let what = match kind {
        OccurrenceKind::Opened => "opened",
        OccurrenceKind::Changed => "changed",
        OccurrenceKind::Cleared => "cleared",
        _ => "",
    };
    let severity = item
        .severity
        .map(|s| format!(" [{}]", format!("{s:?}").to_lowercase()))
        .unwrap_or_default();
    let about = format!("{source}\n{}", identity(&item.scope, &item.id));
    Occurrence {
        key: format!("{}:t{}", item_key(source, seq, item), item.transition),
        source: source.to_string(),
        kind,
        replaces: (kind == OccurrenceKind::Changed).then(|| format!("{about}\ne{}", item.episode)),
        item: Some(about),
        severity: item.severity,
        text: format!(
            "{source} · {} {} {what}{severity}: {summary}",
            shown(&item.scope),
            shown(&item.id)
        ),
        observed_at: at,
        pinned: None,
        again: None,
        evidence: evidence.map(str::to_string),
    }
}

/// Forgets the oldest closed items past the bound (open ones are kept).
fn forget_closed(state: &mut SourceState) {
    while state.items.len() > MAX_TRACKED {
        let oldest = state
            .items
            .iter()
            .filter(|(_, i)| !i.open)
            .min_by_key(|(_, i)| i.seen_at)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                state.items.remove(&k);
            }
            None => break,
        }
    }
}

/// The reminders due now: for each open item, only the latest one.
pub fn reminders(
    state: &mut SourceState,
    config: &SourceConfig,
    now: u64,
    seq: &mut u64,
) -> Vec<Occurrence> {
    let Some(every) = config.remind_after_ms else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in state.items.values_mut().filter(|i| i.open) {
        let k = now.saturating_sub(item.opened_at) / every;
        if k >= 1 && k > item.reminders {
            item.reminders = k;
            let about = format!("{}\n{}", config.id, identity(&item.scope, &item.id));
            out.push(Occurrence {
                key: format!("{}:r{k}", item_key(&config.id, next(seq), item)),
                source: config.id.clone(),
                kind: OccurrenceKind::Reminder,
                replaces: Some(format!("{about}\nreminder\ne{}", item.episode)),
                item: Some(about),
                severity: item.severity,
                text: format!(
                    "{} · {} {} still open (reminder {k})",
                    config.id,
                    shown(&item.scope),
                    shown(&item.id)
                ),
                observed_at: now,
                pinned: None,
                again: None,
                evidence: None,
            });
        }
    }
    out
}

/// The schedule slot due now, if the source is a schedule and its current
/// slot was not offered. A daily schedule's first slot is seeded, not
/// offered; an interval schedule offers its first slot at once.
pub fn slot(
    state: &mut SourceState,
    config: &SourceConfig,
    now: u64,
    seq: &mut u64,
) -> Option<Occurrence> {
    let SourceKind::Schedule {
        every_ms,
        utc_slots,
        text,
    } = &config.kind
    else {
        return None;
    };
    let current = schedule::current_slot(now, *every_ms, utc_slots)?;
    let first = state.last_slot.is_none();
    if state.last_slot.is_some_and(|last| last >= current) {
        return None;
    }
    state.last_slot = Some(current);
    state.health.last_check_at = Some(now);
    state.health.last_success_at = Some(now);
    if first && every_ms.is_none() {
        return None;
    }
    let name = schedule::utc(current);
    Some(Occurrence {
        // The slot by its millisecond: two slots never share a key.
        key: format!("{PREFIX}{}:n{}:slot:{current}", part(&config.id), next(seq)),
        source: config.id.clone(),
        kind: OccurrenceKind::Slot,
        replaces: None,
        item: None,
        severity: None,
        text: format!("{} · {name}: {text}", config.id),
        observed_at: now,
        pinned: None,
        again: None,
        evidence: None,
    })
}

/// Retains an occurrence in its source's share. A change takes the place
/// of the older change of the same item and episode only when nothing else
/// of that item follows it (order and latched events are kept), and only
/// within the share's bytes; a full share retains nothing and records a
/// gap. True when retained.
pub fn retain(body: &mut Body, limits: BacklogLimits, occ: Occurrence) -> bool {
    let (count, bytes) = share(body, &occ.source);
    if let (Some(id), Some(item)) = (&occ.replaces, &occ.item)
        && let Some(last) = body
            .backlog
            .iter()
            .rposition(|o| o.item.as_deref() == Some(item.as_str()))
        && body.backlog[last].replaces.as_deref() == Some(id.as_str())
    {
        let grown = bytes - body.backlog[last].bytes() + occ.bytes();
        if grown <= limits.max_bytes {
            body.backlog[last] = occ;
            return true;
        }
        lost(body, &occ);
        return false;
    }
    if count >= limits.max_items || bytes + occ.bytes() > limits.max_bytes {
        lost(body, &occ);
        return false;
    }
    body.backlog.push(occ);
    true
}

/// Whether an occurrence fits its source's share as it is (a replayable
/// source waits instead of losing it).
pub fn fits(body: &Body, limits: BacklogLimits, occ: &Occurrence) -> bool {
    let (count, bytes) = share(body, &occ.source);
    count < limits.max_items && bytes + occ.bytes() <= limits.max_bytes
}

/// Records an occurrence the share (or the record) could not retain.
pub fn lost(body: &mut Body, occ: &Occurrence) {
    let state = body.sources.entry(occ.source.clone()).or_default();
    state.backlog_full = true;
    let g = state.gap.get_or_insert(Gap {
        count: 0,
        from: occ.observed_at,
        to: occ.observed_at,
    });
    g.count += 1;
    g.to = occ.observed_at;
}

/// A source's share of the backlog: occurrences and bytes (its gap signals
/// are reserved apart and not counted).
fn share(body: &Body, source: &str) -> (usize, usize) {
    body.backlog
        .iter()
        .filter(|o| o.source == source && o.kind != OccurrenceKind::Gap)
        .fold((0, 0), |(n, b), o| (n + 1, b + o.bytes()))
}

/// Signals each recorded gap as its own occurrence once its share is below
/// its limits and no signal of that source still waits.
pub fn signal_gaps(body: &mut Body, limits: BacklogLimits) {
    let sources: Vec<String> = body.sources.keys().cloned().collect();
    for source in sources {
        let Some(gap) = body.sources.get(&source).and_then(|s| s.gap.clone()) else {
            continue;
        };
        let (count, bytes) = share(body, &source);
        let waiting = body
            .backlog
            .iter()
            .any(|o| o.source == source && o.kind == OccurrenceKind::Gap);
        if waiting || count >= limits.max_items || bytes >= limits.max_bytes {
            // Still full: the gap stays recorded and grows.
            continue;
        }
        body.next_seq += 1;
        let occ = Occurrence {
            key: format!(
                "{PREFIX}{}:n{}:gap:{}",
                part(&source),
                body.next_seq,
                gap.from
            ),
            source: source.clone(),
            kind: OccurrenceKind::Gap,
            replaces: None,
            item: None,
            severity: None,
            text: format!(
                "{source} · {} observation(s) between {} and {} were not retained (backlog full); read the source itself",
                gap.count,
                schedule::utc(gap.from),
                schedule::utc(gap.to)
            ),
            observed_at: gap.to,
            pinned: None,
            again: None,
            evidence: None,
        };
        body.backlog.push(occ);
        let Some(state) = body.sources.get_mut(&source) else {
            continue;
        };
        state.gap = None;
        state.backlog_full = false;
    }
}

/// Takes the next batch's members from the backlog: round-robin across
/// the configured sources, starting after the one the last batch began
/// with, at most `max_items` members within the batch's inline bytes after
/// its framing. Each member fits its share (the driver folds evidence to
/// it), so the final prompt never exceeds `max_inline_bytes`. Occurrences
/// of a source no longer configured wait, kept, until reconciled.
pub fn drain(body: &mut Body, config: &AttentionConfig) -> Vec<Occurrence> {
    let mut order: Vec<String> = Vec::new();
    for o in &body.backlog {
        if !order.contains(&o.source) && config.source(&o.source).is_some() {
            order.push(o.source.clone());
        }
    }
    order.sort();
    if let Some(after) = &body.drained_after
        && let Some(i) = order.iter().position(|s| s > after)
    {
        order.rotate_left(i);
    }
    let budget = config
        .batch
        .max_inline_bytes
        .saturating_sub(config.framing());
    let mut taken: Vec<Occurrence> = Vec::new();
    let mut bytes = 0usize;
    let mut first_source = None;
    'rounds: loop {
        let mut progressed = false;
        for source in &order {
            if taken.len() >= config.batch.max_items {
                break 'rounds;
            }
            let Some(i) = body.backlog.iter().position(|o| &o.source == source) else {
                continue;
            };
            let weight = body.backlog[i].text.len() + 8;
            if !taken.is_empty() && bytes + weight > budget {
                break 'rounds;
            }
            let o = body.backlog.remove(i);
            bytes += weight;
            first_source.get_or_insert_with(|| o.source.clone());
            taken.push(o);
            progressed = true;
        }
        if !progressed {
            break;
        }
    }
    if let Some(s) = first_source {
        body.drained_after = Some(s);
    }
    taken
}
