//! The model-free gate (design §5.4, §9.1, §10.2): observations become
//! occurrences with keys that never collide with an earlier one, retained
//! in a bounded backlog and drained fairly into batches.
//!
//! - A state item's key is
//!   `attention:<source>:<scope>:<item>:e<episode>:t<transition>`: the
//!   episode increments on each open transition, the transition on each
//!   change within it, so warning → critical → warning is t1, t2, t3.
//! - A change of an open item is replaceable: a newer one before the offer
//!   takes its place under the newer number. An opening and a clearance are
//!   latched.
//! - Reminders are `…:e<episode>:r<k>`, only the latest *k* after downtime.
//! - Schedule slots are `attention:<source>:slot:<UTC slot>`, the current
//!   slot only.
//! - A full share retains nothing more of its source and records a gap; the
//!   gap is offered as its own occurrence once there is room.

use crate::config::{AttentionConfig, BacklogLimits, SourceConfig, SourceKind};
use crate::schedule;
use crate::source::{Observation, ObservedItem, Read};
use crate::state::{Body, Gap, ItemState, MAX_TRACKED, Occurrence, OccurrenceKind, SourceState};

/// The dedup prefix of every key the module writes.
pub const PREFIX: &str = "attention:";

/// A key part with `:` and control characters escaped, bounded.
fn part(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            ':' => out.push_str("%3A"),
            '%' => out.push_str("%25"),
            c if c.is_control() => out.push('_'),
            c => out.push(c),
        }
    }
    if out.len() > 96 {
        use sha2::{Digest as _, Sha256};
        return format!("h{:x}", Sha256::digest(out.as_bytes()))[..17].to_string();
    }
    out
}

fn item_key(source: &str, item: &ItemState) -> String {
    format!(
        "{PREFIX}{}:{}:{}:e{}",
        part(source),
        part(&item.scope),
        part(&item.id),
        item.episode
    )
}

fn identity(scope: &str, id: &str) -> String {
    format!("{scope}\n{id}")
}

/// What one observation changed.
#[derive(Debug, Default)]
pub struct Gated {
    /// Occurrences to retain, in order.
    pub occurrences: Vec<Occurrence>,
}

/// Applies one observation to its source's state (design §9.1): returns the
/// occurrences it yields. A failed or incomplete read never clears an item.
///
/// # Panics
///
/// Never: an item listed from the state is still in it.
pub fn observe(state: &mut SourceState, config: &SourceConfig, o: &Observation) -> Gated {
    let mut out = Gated::default();
    let h = &mut state.health;
    h.last_check_at = Some(o.at);
    let (items, complete) = match &o.read {
        Read::Failed { reason } => {
            h.failures = h.failures.saturating_add(1);
            h.reason = Some(reason.clone());
            h.failing_since.get_or_insert(o.at);
            return out;
        }
        Read::Items { items, complete } => (items, *complete),
    };
    h.failures = 0;
    h.reason = None;
    h.failing_since = None;
    h.last_success_at = Some(o.at);
    let mut seen = std::collections::BTreeSet::new();
    for item in items {
        if config
            .min_severity
            .is_some_and(|min| item.severity.is_none_or(|s| s < min))
        {
            continue;
        }
        let id = identity(&item.scope, &item.id);
        seen.insert(id.clone());
        if let Some(occ) = transition(state, &config.id, &id, item, o.at) {
            out.occurrences.push(occ);
        }
    }
    if complete {
        // Absence in a complete read is evidence of clearance.
        let gone: Vec<String> = state
            .items
            .iter()
            .filter(|(k, i)| i.open && !seen.contains(*k))
            .map(|(k, _)| k.clone())
            .collect();
        for k in gone {
            let item = state.items.get_mut(&k).expect("listed");
            item.open = false;
            item.transition += 1;
            item.seen_at = o.at;
            out.occurrences.push(occurrence(
                &config.id,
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
        let item = &state.items[id];
        // A closed item seen for the first time is only tracked.
        return seen.open.then(|| {
            occurrence(
                source,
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
    if item.revision == revision {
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
        item,
        kind,
        &seen.summary,
        Some(&seen.evidence),
        at,
    ))
}

fn occurrence(
    source: &str,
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
    Occurrence {
        key: format!("{}:t{}", item_key(source, item), item.transition),
        source: source.to_string(),
        kind,
        replaces: (kind == OccurrenceKind::Changed)
            .then(|| format!("{source}\n{}", identity(&item.scope, &item.id))),
        severity: item.severity,
        text: format!(
            "{source} · {} {} {what}{severity}: {summary}",
            item.scope, item.id
        ),
        observed_at: at,
        pinned: None,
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
pub fn reminders(state: &mut SourceState, config: &SourceConfig, now: u64) -> Vec<Occurrence> {
    let Some(every) = config.remind_after_ms else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in state.items.values_mut().filter(|i| i.open) {
        let k = now.saturating_sub(item.opened_at) / every;
        if k >= 1 && k > item.reminders {
            item.reminders = k;
            out.push(Occurrence {
                key: format!("{}:r{k}", item_key(&config.id, item)),
                source: config.id.clone(),
                kind: OccurrenceKind::Reminder,
                replaces: Some(format!(
                    "{}\nreminder\n{}",
                    config.id,
                    identity(&item.scope, &item.id)
                )),
                severity: item.severity,
                text: format!(
                    "{} · {} {} still open (reminder {k})",
                    config.id, item.scope, item.id
                ),
                observed_at: now,
                pinned: None,
                evidence: None,
            });
        }
    }
    out
}

/// The schedule slot due now, if the source is a schedule and its current
/// slot was not offered. A daily schedule's first slot is seeded, not
/// offered; an interval schedule offers its first slot at once.
pub fn slot(state: &mut SourceState, config: &SourceConfig, now: u64) -> Option<Occurrence> {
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
        key: format!("{PREFIX}{}:slot:{name}", part(&config.id)),
        source: config.id.clone(),
        kind: OccurrenceKind::Slot,
        replaces: Some(format!("{}\nslot", config.id)),
        severity: None,
        text: format!("{} · {name}: {text}", config.id),
        observed_at: now,
        pinned: None,
        evidence: None,
    })
}

/// Retains an occurrence in its source's share: a replaceable one takes the
/// place of the older one of its identity; a full share retains nothing and
/// records a gap. True when retained.
pub fn retain(body: &mut Body, limits: BacklogLimits, occ: Occurrence) -> bool {
    if let Some(id) = &occ.replaces
        && let Some(old) = body
            .backlog
            .iter_mut()
            .find(|o| o.replaces.as_deref() == Some(id))
    {
        *old = occ;
        return true;
    }
    let (count, bytes) = share(body, &occ.source);
    let state = body.sources.entry(occ.source.clone()).or_default();
    if count >= limits.max_items || bytes + occ.bytes() > limits.max_bytes {
        state.backlog_full = true;
        let g = state.gap.get_or_insert(Gap {
            count: 0,
            from: occ.observed_at,
            to: occ.observed_at,
        });
        g.count += 1;
        g.to = occ.observed_at;
        return false;
    }
    body.backlog.push(occ);
    true
}

/// A source's share of the backlog: occurrences and bytes.
fn share(body: &Body, source: &str) -> (usize, usize) {
    body.backlog
        .iter()
        .filter(|o| o.source == source)
        .fold((0, 0), |(n, b), o| (n + 1, b + o.bytes()))
}

/// Signals each recorded gap as its own occurrence once its share has room.
///
/// # Panics
///
/// Never: a source listed from the state is still in it.
pub fn signal_gaps(body: &mut Body, limits: BacklogLimits) {
    let sources: Vec<String> = body.sources.keys().cloned().collect();
    for source in sources {
        let Some(gap) = body.sources[&source].gap.clone() else {
            continue;
        };
        let occ = Occurrence {
            key: format!("{PREFIX}{}:gap:{}", part(&source), gap.from),
            source: source.clone(),
            kind: OccurrenceKind::Gap,
            replaces: None,
            severity: None,
            text: format!(
                "{source} · {} observation(s) between {} and {} were not retained (backlog full); read the source itself",
                gap.count,
                schedule::utc(gap.from),
                schedule::utc(gap.to)
            ),
            observed_at: gap.to,
            pinned: None,
            evidence: None,
        };
        let (count, bytes) = share(body, &source);
        if count >= limits.max_items || bytes + occ.bytes() > limits.max_bytes {
            // Still full: the gap stays recorded.
            continue;
        }
        body.backlog.push(occ);
        let state = body.sources.get_mut(&source).expect("listed");
        state.gap = None;
        state.backlog_full = false;
    }
}

/// Takes the next batch's members from the backlog: round-robin across
/// sources, starting after the one the last batch began with, at most
/// `max_items` members within `max_inline_bytes` of text (the first member
/// always, cut if it must be).
pub fn drain(body: &mut Body, config: &AttentionConfig) -> Vec<Occurrence> {
    let mut order: Vec<String> = Vec::new();
    for o in &body.backlog {
        if !order.contains(&o.source) {
            order.push(o.source.clone());
        }
    }
    order.sort();
    if let Some(after) = &body.drained_after
        && let Some(i) = order.iter().position(|s| s > after)
    {
        order.rotate_left(i);
    }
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
            let weight = body.backlog[i].text.len();
            if !taken.is_empty() && bytes + weight > config.batch.max_inline_bytes {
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
