//! The handover of the served conversation into the new core (R2,
//! docs/runbooks/core-move-conversation.md; mechanism in ADR 0008). The engine flag decides; this entry takes the new
//! core's steps by itself, each one recorded in the flag before the next, so
//! a restart at any point continues from the recorded step.
//!
//! **Incoming (R2, held import).** A conversation the old engine serves, with
//! its history, moves here in place: same key, same thread. The driver runs
//! R2's steps on the old engine (begin, rest, writer, export, position). This
//! entry starts *held* under that handover: it serves nothing (no journal, no
//! Telegram, no door, no status port) until the handover completes. From
//! `positioned` on it:
//!
//! 1. translates the old engine's M1 bundle with the bridge (the one whose
//!    digest the flag recorded at `exported`, nothing else), keeps the
//!    translation beside its store and imports it held (dormant);
//!    `imported`;
//! 2. verifies the copy against the bundle; `verified clean`, or
//!    `verified discrepancies` (the handover aborts, the old engine keeps
//!    the conversation);
//! 3. `flip` (the flag's one conditional write: from here the old engine is
//!    refused as a writer and journals what it receives) and `release`;
//! 4. activates the copy and serves, taking the journal from the recorded
//!    position.
//!
//! Every step is idempotent: the import replaces this core's copy, the
//! verify reads, and a flag step already taken is read back on the next pass.
//! A handover aborted before the flip (a human stop, an expired lease,
//! `recover`, `abort`) leaves the conversation on the old engine and this
//! entry ends without serving.
//!
//! There is no way back: this entry offers no move of a conversation out of
//! the new core (Nicolás, 2026-12-13; the milestone is a one-way migration).
//! After the flip, recovery is a forward fix on the new core.

use std::path::{Path, PathBuf};

use daimon_continuity_bridge::{
    Target, closing_message, left_behind, no_goal_left, old_to_core, read_m1, write_carried_files,
};
use daimon_core::Core;
use daimon_core::engine::ConversationBundle;
use daimon_core::ids::DeliveryId;
use daimon_core::ids::{ConversationId, OriginalId, Timestamp};
use daimon_core::model::Embodiment;
use daimon_core::model::{
    Audience, ConsultationState, Delivery, DeliveryKind, DeliveryState, ReturnAddress, StopRecord,
};
use daimon_engine_flag::{ConversationKey, Engine, FlagError, Handover, Step};
use serde::Deserialize;

use crate::{Config, Flag, LOCAL, ingress, moved, now};

/// The `handover` section of the configuration: what a held start imports.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandoverConfig {
    /// The old engine's continuity bundle (M1, gzip JSON) exported at R2
    /// step 5 for the handover in progress (`telecodex continuity export`).
    pub bundle: PathBuf,
    /// A continuity seed the operator prepared for the conversation's new
    /// native session (who and what the conversation is for, the human's
    /// decisions, open work, where the full history is). Read as a seed file
    /// is (absolute, a regular file of this user, owner-only, UTF-8, at most
    /// 4 MiB). It goes first in the seed of the session the translation opens,
    /// before the bridge's own (the latest turns), so the first turn of the
    /// moved conversation, also one the import carried queued, starts from
    /// it. Without it the bridge's seed alone is given.
    #[serde(default)]
    pub seed_file: Option<PathBuf>,
    /// Tell the human, once the move ends, what did not end well in the
    /// old engine (`daimon_continuity_bridge::closing_message`): a notice
    /// imported with the conversation, published by this core on Telegram
    /// in the conversation's thread; its published receipt closes the move
    /// (runbook). Sessions' and modules' requests are counted in it and the
    /// list is offered; it is kept in `handover/ID.closed-from-sessions.txt`
    /// (0600), which the seed names so the conversation can give it.
    #[serde(default)]
    pub closing_notice: bool,
    /// Of a Topic that moves by itself, instead of that notice: the language
    /// of its person (`es`, else English). What the closing act left of theirs
    /// is written in `handover/ID.left-person.txt`, for whoever moves it to
    /// say once the message that moved it has its answer; the whole of it, and
    /// the answers this conversation never read, in `handover/ID.left.txt`,
    /// which the seed names (`daimon_continuity_bridge::left_behind`).
    #[serde(default)]
    pub left: Option<String>,
}

/// Of one that moves with nobody writing (`scripts/topic/sweep.py`), in a file
/// of its own beside the bundle (`handover-ID.asleep.json`): the configuration
/// outlives the move, and an earlier release refuses there what it does not
/// know. Nobody tells its person what `left` wrote for them: the seed has it
/// whole, for the daimon to say in its first answer, whenever that is.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asleep {
    /// Who keeps it closed, of one that is not to answer until its person
    /// opens it: the hold of a Stop, which `/resume` ends. One that its person
    /// had stopped keeps that Stop.
    #[serde(default)]
    closed: Option<String>,
}

impl Asleep {
    /// None: whoever moves it waits for it, and there is no such file.
    fn beside(bundle: &Path) -> Result<Option<Self>, String> {
        let path = bundle.with_extension("").with_extension("asleep.json");
        let said = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        match std::fs::read(&path) {
            Ok(body) => serde_json::from_slice(&body)
                .map(Some)
                .map_err(|e| said(&e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(said(&e)),
        }
    }
}

/// How a held start ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Held {
    /// The flag names this core the owner and the handover is released:
    /// serve.
    Serve,
    /// The handover ended without the flip: the conversation stays on the
    /// old engine, and this entry serves nothing.
    Aborted(String),
}

/// Where the handover's files are kept (the translation, the export, the
/// writer's evidence), by handover id.
pub(crate) fn files(config: &Config) -> PathBuf {
    config.dir.join("handover")
}

/// Owner and handover of the key, expiring an orphan first (a lease that
/// ran out aborts its handover, as every write of the store does).
fn state(
    flag: &Flag,
    key: &ConversationKey,
) -> Result<(daimon_engine_flag::Owner, Option<Handover>), String> {
    flag.with(|s| {
        s.expire(now())?;
        Ok::<_, FlagError>((s.owner(key)?, s.handover(key)?))
    })
    .ok_or("engine flag store poisoned")?
    .map_err(|e| e.to_string())
}

/// Writes `bytes` to `path` whole or not at all.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

fn bare(digest: &str) -> &str {
    digest.strip_prefix("sha256:").unwrap_or(digest)
}

/// The refusal of a move with a goal, with the steps out.
fn goal_refusal(found: &[String]) -> String {
    format!(
        "not moved: {}. A conversation moves only without a goal, or with its goal cleared. Check the flag first \
         (daimon-engine-flag STORE handover KEY): the held start aborts the handover itself when \
         it can; if one is still in progress, abort it (daimon-engine-flag STORE abort ID REASON). \
         Then keep the goal's text in the continuity seed, have it cleared on the old engine \
         (/goal clear in the topic), read the native goal again with the harness adapter's own \
         goal reader (which never writes \"no goal\" for a session it cannot read), export again with --native-goals FILE and begin a new handover",
        found.join("; ")
    )
}

/// No conversation with a goal is moved (Nicolás, 2026-12-22: "No mudemos
/// sesiones con objetivos"): its goal is cleared first. Every source of the M1
/// bundle is read, not only its summary: the contract's goal list (which
/// must be there), the store's `gateway_goals` table, and the native goal
/// of the effective native session, which must have been read and found
/// none or cleared (`no_goal_left`, the rule of every gate). A native goal
/// that was not read, or could not be read, is its own state and refuses: it
/// is never taken as "no goal". A topic with no native session needs no
/// native read.
pub(crate) fn no_goal(m1: &serde_json::Value) -> Result<(), String> {
    let Some(goals) = m1["contract"]["goals"].as_array() else {
        return Err(goal_refusal(&[
            "the bundle's contract has no goal list (contract.goals missing or not a list)".into(),
        ]));
    };
    let effective = m1["contract"]["native"]["effective"]["session"].as_str();
    // Read, and none left. A cleared goal counts only for the session that moves.
    let none_left = |g: &serde_json::Value| {
        let status = g["status"].as_str();
        g["state"] == "observed"
            && no_goal_left(status)
            && (status == Some("none") || g["native_session"].as_str() == effective)
    };
    let mut found = Vec::new();
    for g in goals {
        match (
            g["kind"].as_str(),
            g["state"].as_str(),
            g["status"].as_str(),
        ) {
            (Some("native"), ..) if none_left(g) => {}
            (Some("native"), Some("observed"), status) => found.push(format!(
                "a native goal ({}) of session {}",
                status.unwrap_or("status not recorded"),
                g["native_session"].as_str().unwrap_or("?")
            )),
            (Some("native"), state, _) => found.push(format!(
                "the native goal of session {} was not read ({}: {})",
                g["native_session"].as_str().unwrap_or("?"),
                state.unwrap_or("no state"),
                g["reason"].as_str().unwrap_or("no reason recorded")
            )),
            (kind, _, status) => found.push(format!(
                "a {} goal ({})",
                kind.unwrap_or("?"),
                status.unwrap_or("status not recorded")
            )),
        }
    }
    let rows = &m1["tables"]["gateway_goals"]["rows"];
    let table = rows.as_array().map_or(0, Vec::len);
    if table > 0 {
        found.push(format!("{table} row(s) in the store's gateway_goals table"));
    }
    if let Some(session) = effective {
        let read = goals
            .iter()
            .any(|g| g["kind"] == "native" && g["native_session"] == session && none_left(g));
        if !read && !found.iter().any(|f| f.contains(session)) {
            found.push(format!(
                "the native goal of the effective native session {session} has no reading of \"none\" or \"cleared\""
            ));
        }
    }
    if found.is_empty() {
        Ok(())
    } else {
        Err(goal_refusal(&found))
    }
}

/// Only a conversation with nothing pending in the old store moves
/// (`SabioFable`'s ruling on #1883): the engine that started the work
/// finishes it, or the closing act closes it before the export. Pending is
/// the old store's own: kept unsent, queued, held, or a turn still running.
/// Uncertain and interrupted are history and move as such.
pub(crate) fn no_pending(m1: &serde_json::Value) -> Result<(), String> {
    let pending = daimon_continuity_bridge::pending(m1);
    if pending.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = pending
        .iter()
        .map(|p| {
            format!(
                "{} {} ({}, {})",
                p["table"].as_str().unwrap_or("?"),
                p["key"],
                p["state"].as_str().unwrap_or("?"),
                p["label"].as_str().unwrap_or("no author")
            )
        })
        .collect();
    Err(format!(
        "not moved: {} item(s) still pending in the old store: {}. Check the flag first \
         (daimon-engine-flag STORE handover KEY) and abort the handover if it is still in \
         progress; then begin again and, once at rest with the writer recorded, close them with \
         the closing act (scripts/continuity_close.py close, from daimon-continuity-bridge \
         pending of a fresh export) before the base export",
        pending.len(),
        named.join("; ")
    ))
}

/// `daimon-entry movable BUNDLE`: what of an export would refuse its move, by
/// the rules of the held start itself, before anybody begins one. Reads the
/// bundle and nothing else; no text of the conversation is printed. A state
/// that the translation does not know refuses it here. With a
/// second path, the list the closing act takes is written there, for its
/// owner alone: it has the beginning of each one.
pub(crate) fn movable(args: &[String]) -> i32 {
    let (path, list) = match args {
        [path] => (path, None),
        [path, list] => (path, Some(list)),
        _ => {
            eprintln!("usage: daimon-entry movable <bundle.json.gz> [<pending.json>]");
            return 2;
        }
    };
    match read_m1(Path::new(path)) {
        Ok(m1) => {
            let unnamed = daimon_continuity_bridge::unrepresented(&m1);
            if !unnamed.is_empty() {
                eprintln!(
                    "the import has no representation for: {}",
                    unnamed.join("; ")
                );
                return 1;
            }
            let pending = daimon_continuity_bridge::pending(&m1);
            if let Some(list) = list {
                let (chat, thread) = (&m1["conversation"]["chat"], &m1["conversation"]["thread"]);
                let said = serde_json::json!({
                    "key": format!("{chat}:{thread}"), "chat": chat, "thread": thread,
                    "pending": pending,
                });
                if let Err(e) = write_whole(Path::new(list), said.to_string().as_bytes()) {
                    eprintln!("{e}");
                    return 1;
                }
            }
            let mut kinds = std::collections::BTreeMap::<String, usize>::new();
            for p in &pending {
                let of = |k: &str| p[k].as_str().unwrap_or("?").to_string();
                *kinds
                    .entry(format!("{} {}", of("table"), of("state")))
                    .or_default() += 1;
            }
            let said = serde_json::json!({
                "goal": no_goal(&m1).err(), "pending": pending.len(), "pending_kinds": kinds,
                "sha256": m1["sha256"],
            });
            println!("{said}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Room for a part's number ("12/34" and a blank line).
const PART_LABEL: usize = 24;

/// A text for the person at `home`, pending until this core publishes it,
/// under an id of the move. One over the surface's limit is in ordered parts,
/// as any answer is: the first under that id, the next ones under it with
/// `-p000002`, `-p000003`... (a fixed width: parts are published in the order
/// of their ids).
pub(crate) fn notices(
    conversation: &ConversationId,
    home: &ReturnAddress,
    first: &str,
    text: &str,
) -> Vec<Delivery> {
    // Several parts carry their number: one sent again later can be placed.
    let limit = home.surface.text_limit().unwrap_or(usize::MAX);
    let mut texts = daimon_core::segment::segments(text, limit);
    if texts.len() > 1 {
        texts = daimon_core::segment::segments(text, limit - PART_LABEL);
        let of = texts.len();
        for (i, t) in texts.iter_mut().enumerate() {
            *t = format!("{}/{of}\n\n{t}", i + 1);
        }
    }
    let parts = u32::try_from(texts.len()).unwrap_or(u32::MAX);
    let created_at = Timestamp::now();
    (0u32..)
        .zip(texts)
        .map(|(part, text)| Delivery {
            id: DeliveryId::new(if part == 0 {
                first.to_owned()
            } else {
                format!("{first}-p{:06}", part + 1)
            }),
            conversation: Some(conversation.clone()),
            turn: None,
            covers: Vec::new(),
            destination: home.clone(),
            audience: Audience::Everyone,
            part,
            parts,
            kind: DeliveryKind::Notice,
            text,
            file: None,
            state: DeliveryState::Pending,
            created_at,
            late: None,
            said: None,
            progress: None,
            quiet: false,
            speaks_to: None,
            cut: None,
            aloud: None,
        })
        .collect()
}

/// The bundle with the closing notice, imported once and verified with the
/// rest: it is published as soon as this core serves the conversation.
pub(crate) fn with_closing_notice(
    bundle: ConversationBundle,
    home: &ReturnAddress,
    handover: &str,
    text: &str,
) -> ConversationBundle {
    let ConversationBundle {
        conversation: id,
        mut docs,
        ..
    } = bundle;
    for notice in notices(&id, home, &format!("d-move-closing-{handover}"), text) {
        if let Ok(v) = serde_json::to_value(&notice) {
            docs.entry("delivery".into())
                .or_default()
                .insert(notice.id.0.clone(), v);
        }
    }
    ConversationBundle::new(id, docs)
}

/// No goal in what is actually imported (fresh or kept translation): any
/// goal document of the conversation refuses, unless it was cleared.
pub(crate) fn no_goal_imported(bundle: &ConversationBundle) -> Result<(), String> {
    let found: Vec<String> = bundle
        .docs
        .get("goal")
        .into_iter()
        .flat_map(|goals| goals.values())
        .filter(|g| {
            !(g["objective"].as_str().is_none_or(str::is_empty)
                || no_goal_left(g["status"].as_str()))
        })
        .map(|g| {
            format!(
                "an imported goal ({})",
                g["status"].as_str().unwrap_or("status not recorded")
            )
        })
        .collect();
    if found.is_empty() {
        Ok(())
    } else {
        Err(goal_refusal(&found))
    }
}

/// The bundle a held start imports for `h`: the translation kept from an
/// earlier pass, or the old engine's M1 bundle translated now. The M1
/// bundle must be the one the flag recorded at `exported` (its digest), and
/// intact; the translation names this entry's conversation, harness and
/// identity, never a default. Its carried files go to this entry's file
/// store. `stopped`: the Stop that waits in the journal of one that sleeps.
/// `silent`: the conversations where nobody answers any more.
pub(crate) fn translated(
    config: &Config,
    h: &Handover,
    stopped: &dyn Fn() -> Result<Option<Timestamp>, String>,
    silent: &dyn Fn() -> Result<Vec<String>, String>,
) -> Result<ConversationBundle, String> {
    let kept = files(config).join(format!("{}.core.json", h.id));
    let conversation = ConversationId::new(&config.conversation.id);
    if let Some(b) = std::fs::read(&kept)
        .ok()
        .and_then(|b| serde_json::from_slice::<ConversationBundle>(&b).ok())
        .filter(|b| b.intact() && b.conversation == conversation)
    {
        no_goal_imported(&b)?;
        return Ok(b);
    }
    let source = config
        .handover
        .as_ref()
        .ok_or("a handover to the new core is in progress: configure handover.bundle (runbook)")?;
    let m1 = read_m1(&source.bundle)?;
    let asleep = Asleep::beside(&source.bundle)?;
    let recorded = h
        .bundle
        .as_deref()
        .ok_or_else(|| format!("handover {} recorded no bundle digest", h.id))?;
    let declared = m1["sha256"].as_str().unwrap_or_default();
    if bare(declared) != bare(recorded) {
        return Err(format!(
            "{} is not the bundle exported for handover {} (digest {declared}, recorded {recorded})",
            source.bundle.display(),
            h.id
        ));
    }
    let mut restamped = m1.clone();
    daimon_continuity_bridge::stamp(&mut restamped);
    if restamped["sha256"] != m1["sha256"] {
        return Err(format!(
            "{} does not match its own digest",
            source.bundle.display()
        ));
    }
    no_goal(&m1)?;
    no_pending(&m1)?;
    let target = Target {
        conversation: config.conversation.id.clone(),
        harness: config.conversation.harness.clone(),
        embodiment: Embodiment {
            being: config.being.clone(),
            embodiment: config.embodiment.clone(),
        },
    };
    let bundle = old_to_core(&m1, &target).map_err(|e| e.to_string())?;
    let mut bundle = ended_where_nobody_answers(bundle, &silent()?)?;
    no_goal_imported(&bundle)?;
    if let Some(path) = &source.seed_file {
        let prepared = crate::operator::seed_file(&path.display().to_string())?;
        bundle = with_prepared_seed(bundle, &prepared)?;
    }
    if source.closing_notice {
        let list = files(config).join(format!("{}.closed-from-sessions.txt", h.id));
        let closing = closing_message(&m1);
        write_whole(&list, closing.internal.as_bytes())?;
        bundle = with_seed_note(bundle, &closing_list_note(&list));
        bundle = with_closing_notice(bundle, &ingress::home(config, None), &h.id, &closing.text);
    }
    if let Some(language) = &source.left {
        let left = left_behind(&m1, language.starts_with("es"));
        let at = |name: &str| files(config).join(format!("{}.{name}", h.id));
        // Whoever opens the Topics, of any release, tells them what is there.
        // Not of one that sleeps: its daimon has it to answer.
        let person = if asleep.is_some() {
            "left-owed.txt"
        } else {
            "left-person.txt"
        };
        write_whole(&at(person), left.person.as_bytes())?;
        write_whole(&at("left.txt"), left.daimon.as_bytes())?;
        write_sounds(&at("left-voices"), &left.sounds)?;
        if !left.daimon.is_empty() {
            let person = !left.person.is_empty() && asleep.is_none();
            bundle = with_seed_note(bundle, &left_note(&at("left.txt"), person));
        }
        if asleep.is_some() && !left.person.is_empty() {
            bundle = with_seed_note(bundle, &owed_note(&left.person));
        }
    }
    if let Some(asleep) = &asleep {
        let closed = asleep.closed.as_deref();
        let stop = stopped()?
            .map(|at| StopRecord::settled(crate::human(config), at))
            .or(closed.map(|by| StopRecord::keeps_closed(by, Timestamp(h.started_at))));
        bundle = held(bundle, stop)?;
    }
    moved::keep(config, h, &source.bundle)?;
    write_carried_files(&m1, &config.attachments())?;
    write_whole(
        &kept,
        &serde_json::to_vec(&bundle).map_err(|e| e.to_string())?,
    )?;
    Ok(bundle)
}

/// The bundle with every consultation that is open to one of `silent` ended,
/// with no answer, and its chain with it, so the ledger asks it of nobody
/// (`ledger::publish`). No answer can come: open, it would be checked as
/// overdue at the first start here, and asked again of a Gateway that refuses
/// it, and each of those begins a turn. The old store keeps it as it was.
fn ended_where_nobody_answers(
    bundle: ConversationBundle,
    silent: &[String],
) -> Result<ConversationBundle, String> {
    let ConversationBundle {
        conversation,
        mut docs,
        ..
    } = bundle;
    let consultations = docs.get_mut("consultation").into_iter().flatten();
    for (id, c) in consultations {
        let nobody = c["to"]
            .as_str()
            .is_some_and(|to| silent.iter().any(|s| s == to));
        if nobody && c["state"]["state"] == "open" {
            // The return it would have had, by the name the bridge gives it.
            let id = id.strip_prefix("c-").unwrap_or(id);
            c["state"] = serde_json::to_value(ConsultationState::Expired {
                original: OriginalId::new(format!("o-consult-return-{id}")),
            })
            .map_err(|e| e.to_string())?;
            c["chain_revoked"] = true.into();
        }
    }
    Ok(ConversationBundle::new(conversation, docs))
}

/// The bundle with the operator's prepared seed first in the seed of the
/// session the translation opened (the one session that carries a seed):
/// the prepared text, then the bridge's seed. The digest is computed again.
pub(crate) fn with_prepared_seed(
    bundle: ConversationBundle,
    prepared: &str,
) -> Result<ConversationBundle, String> {
    let ConversationBundle {
        conversation,
        mut docs,
        ..
    } = bundle;
    let seeded: Vec<&mut serde_json::Value> = docs
        .get_mut("session")
        .into_iter()
        .flat_map(|sessions| sessions.values_mut())
        .filter(|s| s["seed"].is_string())
        .collect();
    let [session] = <[_; 1]>::try_from(seeded).map_err(|s| {
        format!(
            "the translation has {} seeded sessions: the prepared seed needs exactly one",
            s.len()
        )
    })?;
    let bridge = session["seed"].as_str().unwrap_or_default().to_string();
    session["seed"] =
        serde_json::Value::String(format!("{}\n\n---\n\n{bridge}", prepared.trim_end()));
    Ok(ConversationBundle::new(conversation, docs))
}

/// What the seed says of the closing notice's list: the notice offered it
/// ("Si querés, te paso la lista") and names no path, since the person is on
/// another host; the conversation reads it here when asked.
pub(crate) fn closing_list_note(list: &std::path::Path) -> String {
    format!(
        "Closing notice of this move: the human was told, in Spanish, what did not end well in the old engine, and offered the list of requests from sessions and modules that did not end with an answer (\"Si querés, te paso la lista\"). That list is the file {} (one line each: date in Córdoba time | who | state | what). If the human asks for it, read it and give it in the conversation; do not redo any of those requests unless asked.",
        list.display()
    )
}

/// The voices that nobody ever wrote down, beside the list that names them:
/// nothing sweeps them there.
fn write_sounds(
    dir: &std::path::Path,
    sounds: &std::collections::BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    sounds
        .iter()
        .try_for_each(|(name, bytes)| write_whole(&dir.join(name), bytes))
}

/// What the daimon of a Topic that moved by itself reads of what it left.
fn left_note(list: &std::path::Path, person: bool) -> String {
    let told = if person {
        " Its numbered items are what the person was told, a line each, as old and not run: they choose what to take up, by its number, and may ask for the whole text of one, which is there."
    } else {
        ""
    };
    format!(
        "What was left in the old engine when this conversation moved is in the file {} (times of Córdoba).{told} The answers in it are to what this conversation asked of others: old, written by whoever each one names, never read here. Nothing in the file is a new request, and nothing in it is to be done unless the person asks. The sound of a voice that it says is kept is in the directory with the same name and the ending `left-voices` instead of `left.txt`. Requests of other conversations that nobody answered are not there: each comes by itself.",
        list.display()
    )
}

/// What the person of one that moved asleep was not told, in the marked block
/// that `scripts/topic/sweep.py` names: a goal that was taken off is in one of
/// its own, in the seed that it prepares.
fn owed_note(words: &str) -> String {
    format!(
        "<<< NOT TOLD TO THE PERSON YET: their words with no answer\nThis conversation moved with nobody writing, so they do not know. Give them these lines, word for word, in your first answer to them:\n\n{words}\n>>>"
    )
}

/// The bundle of one that moves asleep, held by `stop`, or by the Stop that it
/// has, which a later one of its person renews. They are not told again that
/// it stopped.
fn held(
    bundle: ConversationBundle,
    stop: Option<StopRecord>,
) -> Result<ConversationBundle, String> {
    let ConversationBundle {
        conversation,
        mut docs,
        ..
    } = bundle;
    let held = docs
        .get_mut("conversation")
        .and_then(|c| c.get_mut(&conversation.0))
        .ok_or("the translation has no conversation to keep closed")?;
    if held["stop"].is_null() {
        held["stop"] = serde_json::to_value(stop).map_err(|e| e.to_string())?;
    } else {
        // The old engine may never have seen it end. It does not run, and one
        // that moves is at rest: it is confirmed here, not as a change later.
        let at = match stop.filter(|s| s.by.is_human()) {
            Some(s) => serde_json::to_value(s.at).map_err(|e| e.to_string())?,
            None => held["stop"]["at"].clone(),
        };
        held["stop"]["said"] = true.into();
        held["stop"]["confirmed_at"] = at.clone();
        held["stop"]["at"] = at;
    }
    Ok(ConversationBundle::new(conversation, docs))
}

/// The bundle with `note` after the seed of each seeded session.
pub(crate) fn with_seed_note(bundle: ConversationBundle, note: &str) -> ConversationBundle {
    let ConversationBundle {
        conversation,
        mut docs,
        ..
    } = bundle;
    for session in docs
        .get_mut("session")
        .into_iter()
        .flat_map(|sessions| sessions.values_mut())
        .filter(|s| s["seed"].is_string())
    {
        let seed = session["seed"].as_str().unwrap_or_default().to_string();
        session["seed"] = serde_json::Value::String(format!("{}\n\n{note}", seed.trim_end()));
    }
    ConversationBundle::new(conversation, docs)
}

/// A journey's crash point (debug builds only): the process dies once right
/// after the core import committed and before the flag recorded it.
fn crash_after_import() {
    #[cfg(debug_assertions)]
    if let Some(marker) = std::env::var_os("DAIMON_ENTRY_CRASH_AFTER_IMPORT")
        .map(PathBuf::from)
        .filter(|m| !m.exists())
    {
        let _ = std::fs::write(&marker, b"crashed after import");
        std::process::exit(9);
    }
}

/// Ends a move that must not go on: the old engine keeps the conversation.
/// `Aborted` only once the abort is written; `None` when the handover is not
/// where it was, and its state says what follows. One that is still there is
/// an error: the old engine cannot take the conversation back yet.
fn give_up(
    flag: &Flag,
    key: &ConversationKey,
    h: &Handover,
    reason: String,
) -> Result<Option<Held>, String> {
    let e = match flag.with(|s| s.abort(&h.id, &reason, now())) {
        Some(Ok(_)) => return Ok(Some(Held::Aborted(reason))),
        Some(Err(e)) => e,
        None => return Err("engine flag store poisoned".into()),
    };
    match state(flag, key) {
        Ok((_, still)) if still.as_ref().map(|s| (&s.id, s.step)) != Some((&h.id, h.step)) => {
            Ok(None)
        }
        _ => Err(format!(
            "handover {} is still in progress: {reason}, and its abort failed: {e}{}",
            h.id,
            std::error::Error::source(&e).map_or_else(String::new, |s| format!(": {s}"))
        )),
    }
}

/// The held start (R2 steps 7-10 on the incoming side). `source` gives the
/// bundle for the handover; `wait` is called while the outgoing side's
/// steps are not done yet. Returns once the conversation is this core's
/// (released) or the handover ended without a flip.
pub(crate) fn incoming(
    core: &mut Core,
    flag: &Flag,
    key: &ConversationKey,
    source: &mut dyn FnMut(&Handover) -> Result<ConversationBundle, String>,
    wait: &mut dyn FnMut(),
) -> Result<Held, String> {
    let mut told = None;
    loop {
        let (owner, h) = state(flag, key)?;
        let Some(h) = h else {
            if owner.engine == Some(Engine::New) {
                return Ok(Held::Serve);
            }
            return Ok(Held::Aborted(format!(
                "no handover of {key} to the new core is in progress (aborted, expired or recovered); it stays {}",
                match owner.engine {
                    Some(engine) => format!("on the {engine} engine"),
                    None => "asleep".into(),
                }
            )));
        };
        if h.to != Engine::New {
            return Err(format!(
                "handover {} moves {key} to {}, not here",
                h.id, h.to
            ));
        }
        if told != Some(h.step) {
            eprintln!(
                "daimon-entry: held under handover {} at {}",
                h.id,
                h.step.as_str()
            );
            told = Some(h.step);
        }
        // Only a move that began under this release's acceptance report goes
        // on: whoever began it with another release aborts here, and the old
        // engine keeps the conversation.
        if h.step != Step::Flipped {
            match flag.with(|s| s.unaccepted(&h.id, now())) {
                Some(Ok(None)) => {}
                Some(Ok(Some(why))) => {
                    let reason = format!("not accepted: {why}");
                    match give_up(flag, key, &h, reason)? {
                        Some(ended) => return Ok(ended),
                        None => continue,
                    }
                }
                Some(Err(e)) => return Err(e.to_string()),
                None => return Err("engine flag store poisoned".into()),
            }
        }
        let written = match h.step {
            // The outgoing engine's steps (the driver's): held, nothing served.
            Step::Begun | Step::AtRest | Step::WriterYielded | Step::Exported => {
                wait();
                continue;
            }
            Step::Positioned => {
                let imported = source(&h).and_then(|b| {
                    core.import_conversation(Timestamp::now(), &b)
                        .map_err(|e| e.to_string())
                });
                if let Err(e) = imported {
                    // R2 step 7: an import refused stops the move; the old
                    // engine keeps the conversation.
                    let reason = format!("import refused: {e}");
                    match give_up(flag, key, &h, reason)? {
                        Some(ended) => return Ok(ended),
                        None => continue,
                    }
                }
                crash_after_import();
                flag.with(|s| s.imported(&h.id, now()).map(|_| ()))
            }
            Step::Imported => {
                let discrepancies = source(&h)
                    .and_then(|b| core.verify_conversation(&b).map_err(|e| e.to_string()));
                match discrepancies {
                    Ok(d) if d.is_empty() => {
                        flag.with(|s| s.verified(&h.id, true, now()).map(|_| ()))
                    }
                    found => {
                        let reason = match found {
                            Ok(d) => format!("verify was not clean: {}", d.join("; ")),
                            Err(e) => format!("verify failed: {e}"),
                        };
                        match give_up(flag, key, &h, reason)? {
                            Some(ended) => return Ok(ended),
                            None => continue,
                        }
                    }
                }
            }
            Step::Verified => flag.with(|s| s.flip(&h.id, now).map(|_| ())),
            Step::Flipped => flag.with(|s| s.release(&h.id, now()).map(|_| ())),
        };
        match written {
            Some(Ok(())) => {}
            // Another writer moved it (a stop, an abort, a stale step): the
            // next pass reads where it is.
            Some(Err(e)) => {
                eprintln!("daimon-entry: handover {} step not recorded: {e}", h.id);
                wait();
            }
            None => return Err("engine flag store poisoned".into()),
        }
    }
}

/// After a held start (or a restart after it): the imported copy becomes
/// this core's and runs here. Nothing for a conversation already active.
pub(crate) fn activate(core: &mut Core, conversation: &ConversationId) -> Result<(), String> {
    let known = core
        .observe()
        .conversations
        .iter()
        .any(|c| &c.id == conversation);
    if known && core.is_retired(conversation, LOCAL) {
        core.activate_conversation(Timestamp::now(), conversation, LOCAL)
            .map_err(|e| e.to_string())?;
        eprintln!("daimon-entry: {conversation} imported by a handover runs here now");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use daimon_core::engine::{Incoming, NewConversation};
    use daimon_core::ids::HumanId;
    use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};
    use daimon_core::{CoreConfig, Store};
    use daimon_engine_flag::{FlagStore, WriterEvidence};
    use std::sync::Mutex;

    const KEY: &str = "100:7";

    struct Rig {
        dir: PathBuf,
        bundle: ConversationBundle,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
        r.unwrap_or_else(|e| panic!("{e:?}"))
    }

    fn cfg() -> CoreConfig {
        CoreConfig {
            id_space: "e".into(),
            ..CoreConfig::default()
        }
    }

    /// What the gate of `begin KEY new` leaves in the handover's record.
    fn accepted() -> daimon_engine_flag::acceptance::Accepted {
        daimon_engine_flag::acceptance::Accepted {
            commit: daimon_engine_flag::acceptance::commit().into(),
            report_sha256: String::new(),
            words: std::collections::BTreeMap::new(),
            until: u64::MAX,
            class: None,
            topic_report_sha256: None,
        }
    }

    /// The old engine's conversation with history, as a core bundle (what
    /// the bridge gives from its M1 export): two human messages.
    fn rig(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!(
            "daimon-entry-handover-{name}-{}-{}",
            std::process::id(),
            now()
        ));
        ok(std::fs::create_dir_all(&dir));
        let mut old = ok(Core::open(
            ok(Store::memory()),
            CoreConfig {
                id_space: "o".into(),
                ..CoreConfig::default()
            },
            Timestamp(1_000),
        ));
        let conv = ConversationId::new(KEY);
        ok(old.create_conversation(
            Timestamp(1_001),
            NewConversation {
                id: conv.clone(),
                owner: "imported".into(),
                participants: vec![HumanId::new("100")],
                workspace: "/tmp/w".into(),
                embodiment: Embodiment {
                    being: "b".into(),
                    embodiment: "e".into(),
                },
                arbiter: false,
            },
        ));
        for (n, text) in ["remember the word tamarindo", "and the colour teal"]
            .iter()
            .enumerate()
        {
            ok(old.receive(
                Timestamp(1_010 + n as u64),
                Incoming {
                    conversation: conv.clone(),
                    author: Author::Human {
                        id: HumanId::new("100"),
                    },
                    surface: Surface::Telegram,
                    kind: InputKind::Text,
                    text: (*text).to_string(),
                    attachments: Vec::new(),
                    return_address: ReturnAddress {
                        surface: Surface::Telegram,
                        conversation: KEY.into(),
                        message: None,
                    },
                    audience: Audience::Everyone,
                    dedup: Some(format!("tg:{n}")),
                    envelope: None,
                    wake: daimon_core::model::WakeClass::Evidence,
                },
            ));
        }
        let bundle = ok(old.export_conversation(&conv));
        Rig { dir, bundle }
    }

    impl Rig {
        fn core(&self) -> Core {
            ok(Core::open(
                ok(Store::open(&self.dir.join("core.sqlite"))),
                cfg(),
                Timestamp::now(),
            ))
        }

        fn flag(&self) -> Flag {
            Flag(Mutex::new(ok(FlagStore::open(
                &self.dir.join("flag.sqlite"),
            ))))
        }

        /// R2 steps 1-6, as the driver takes them on the old engine.
        fn positioned(&self, flag: &Flag) -> Handover {
            let key = ConversationKey::new(KEY);
            ok(ok(flag
                .with(|s| {
                    let h = s.begin_with(&key, Engine::New, now(), 600_000, Some(&accepted()))?;
                    s.at_rest(&h.id, now())?;
                    s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), now())?;
                    s.exported(&h.id, &self.bundle.digest, now())?;
                    s.positioned(&h.id, now())
                })
                .ok_or("poisoned")))
        }

        fn run(&self, core: &mut Core, flag: &Flag) -> Held {
            let bundle = self.bundle.clone();
            ok(incoming(
                core,
                flag,
                &ConversationKey::new(KEY),
                &mut |_| Ok(bundle.clone()),
                &mut || panic!("nothing to wait for"),
            ))
        }

        /// What the move must leave: the new core owns the conversation, no
        /// handover, one active copy with every original once, and the old
        /// engine refused as a writer.
        fn moved(mut core: Core, flag: &Flag) {
            let key = ConversationKey::new(KEY);
            ok(activate(&mut core, &ConversationId::new(KEY)));
            let owner = ok(ok(flag.with(|s| s.owner(&key)).ok_or("poisoned")));
            assert_eq!((owner.engine, owner.revision), (Some(Engine::New), 1));
            assert!(ok(ok(flag.with(|s| s.handover(&key)).ok_or("poisoned"))).is_none());
            assert!(!core.is_retired(&ConversationId::new(KEY), LOCAL));
            let view = core.observe();
            let texts: Vec<_> = view
                .originals
                .iter()
                .filter(|o| o.conversation.as_str() == KEY)
                .map(|o| o.text.clone())
                .collect();
            assert_eq!(texts.len(), 2, "{texts:?}");
            // The old engine takes nothing and is admitted nothing directly.
            let refused = flag.with(|s| s.try_direct(&key, Engine::Old, now()));
            assert!(
                matches!(refused, Some(Ok(None))),
                "the old engine admitted as a writer: {refused:?}"
            );
            let claimed = ok(ok(flag
                .with(|s| s.claim(Engine::Old, now(), 50))
                .ok_or("poisoned")));
            assert!(claimed.is_empty(), "{claimed:?}");
            let events: Vec<String> = ok(ok(flag.with(|s| s.history(&key)).ok_or("poisoned")))
                .iter()
                .filter_map(|e| e["event"].as_str().map(str::to_string))
                .collect();
            assert_eq!(
                events.iter().filter(|e| *e == "flipped").count(),
                1,
                "{events:?}"
            );
            assert!(!events.iter().any(|e| e == "aborted"), "{events:?}");
        }
    }

    /// Only a conversation with nothing pending in the old store moves (the
    /// ruling on #1883): each pending row is named; uncertain, interrupted
    /// and closed-by-the-move rows are history.
    #[test]
    fn a_conversation_with_pending_work_is_not_moved() {
        use serde_json::json;
        let m1 = |phase: &str| {
            json!({"conversation": {"chat": 100, "thread": 7, "human": 100},
                   "tables": {"interaction_instructions": {
                       "columns": ["id", "input_id", "session_id", "sequence", "phase", "doc", "instance_id"],
                       "rows": [["i1", "s1", 1, 1, phase, "{\"text\": \"hola\"}", "x"]]}}})
        };
        for phase in ["retained_unsent", "queued"] {
            let refused = no_pending(&m1(phase)).unwrap_err();
            assert!(
                refused.contains("interaction_instructions \"i1\""),
                "{refused}"
            );
            assert!(refused.contains("closing act"), "{refused}");
        }
        for phase in ["uncertain", "cancelled", "accepted"] {
            assert!(no_pending(&m1(phase)).is_ok(), "{phase}");
        }
    }

    /// What was asked of a conversation where nobody answers comes in ended;
    /// what another one may still answer, and what has its answer, as it was.
    #[test]
    fn what_was_asked_where_nobody_answers_comes_in_ended() {
        use serde_json::json;
        let of = |to: &str, state: serde_json::Value| json!({"to": to, "state": state});
        let returned = json!({"state": "returned", "original": "o1"});
        let docs = std::collections::BTreeMap::from([(
            "consultation".to_string(),
            std::collections::BTreeMap::from([
                ("c-a".to_string(), of("100:9", json!({"state": "open"}))),
                ("c-b".to_string(), of("100:8", json!({"state": "open"}))),
                ("c-c".to_string(), of("100:9", returned.clone())),
            ]),
        )]);
        let bundle = ConversationBundle::new(ConversationId::new(KEY), docs);
        let bundle = ok(ended_where_nobody_answers(bundle, &["100:9".to_string()]));
        assert!(bundle.intact());
        let state = |id: &str| bundle.docs["consultation"][id]["state"].clone();
        assert_eq!(
            state("c-a"),
            json!({"state": "expired", "original": "o-consult-return-a"})
        );
        assert_eq!(
            bundle.docs["consultation"]["c-a"]["chain_revoked"],
            json!(true)
        );
        assert_eq!(state("c-b"), json!({"state": "open"}));
        assert_eq!(state("c-c"), returned);
    }

    /// The closing notice is imported with the conversation and published
    /// on Telegram in its thread by this core once it serves it: once.
    #[test]
    fn the_closing_notice_is_published_once_after_the_move() {
        let r = rig("closing");
        let list = std::path::Path::new("/state/core/handover/h1.closed-from-sessions.txt");
        let mut docs = r.bundle.docs.clone();
        docs.entry("session".into()).or_default().insert(
            "b".into(),
            serde_json::json!({"id": "b", "seed": "Continuity seed: latest turns", "state": {"state": "open"}}),
        );
        let seeded = ConversationBundle::new(r.bundle.conversation.clone(), docs);
        let bundle = with_seed_note(seeded, &closing_list_note(list));
        let seeds: Vec<String> = bundle.docs["session"]
            .values()
            .filter_map(|s| s["seed"].as_str().map(str::to_string))
            .collect();
        assert!(!seeds.is_empty(), "no seeded session");
        assert!(
            seeds.iter().all(
                |s| s.ends_with("do not redo any of those requests unless asked.")
                    && s.contains("/state/core/handover/h1.closed-from-sessions.txt")
            ),
            "{seeds:?}"
        );
        let bundle = with_closing_notice(r.bundle.clone(), &on_telegram(), "h1", "cerrados");
        assert!(bundle.intact());
        let mut core = r.core();
        ok(core.import_conversation(Timestamp::now(), &bundle));
        ok(core.import_conversation(Timestamp::now(), &bundle));
        assert!(ok(core.verify_conversation(&bundle)).is_empty());
        ok(core.activate_conversation(Timestamp::now(), &ConversationId::new(KEY), LOCAL));
        let notices: Vec<_> = core
            .pending_deliveries(Surface::Telegram)
            .into_iter()
            .filter(|d| d.id.0 == "d-move-closing-h1")
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].text, "cerrados");
        assert_eq!(notices[0].destination.conversation, KEY);
        assert_eq!(notices[0].kind, DeliveryKind::Notice);
    }

    /// Without Telegram the notice goes to the being's home in the app, whole:
    /// the limit of a message is Telegram's.
    #[test]
    fn a_closing_notice_goes_to_the_app_where_there_is_no_telegram() {
        let r = rig("closing-app");
        let home = ReturnAddress {
            surface: Surface::Web,
            conversation: "100:1".into(),
            message: None,
        };
        let text = "a line\n".repeat(2_000);
        let bundle = with_closing_notice(r.bundle.clone(), &home, "h1", &text);
        let mut core = r.core();
        ok(core.import_conversation(Timestamp::now(), &bundle));
        ok(core.activate_conversation(Timestamp::now(), &ConversationId::new(KEY), LOCAL));
        assert!(core.pending_deliveries(Surface::Telegram).is_empty());
        let told = core.pending_deliveries(Surface::Web);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!((&told[0].destination, &told[0].text), (&home, &text));
    }

    fn on_telegram() -> ReturnAddress {
        ReturnAddress {
            surface: Surface::Telegram,
            conversation: KEY.into(),
            message: None,
        }
    }

    fn notice_parts(core: &Core) -> Vec<Delivery> {
        core.pending_deliveries(Surface::Telegram)
            .into_iter()
            .filter(|d| d.id.0.starts_with("d-move-closing-h1"))
            .collect()
    }

    /// The conversation imported with a closing notice, and served here.
    fn with_notice(r: &Rig, text: &str) -> Core {
        let bundle = with_closing_notice(r.bundle.clone(), &on_telegram(), "h1", text);
        assert!(bundle.intact());
        let mut core = r.core();
        ok(core.import_conversation(Timestamp::now(), &bundle));
        assert!(ok(core.verify_conversation(&bundle)).is_empty());
        ok(core.activate_conversation(Timestamp::now(), &ConversationId::new(KEY), LOCAL));
        core
    }

    /// Telegram refuses a message over 4,096 characters, and the notice
    /// closes the move: a long one goes in numbered parts, in order, nothing
    /// lost (#Sensorial's was 5,924 characters, 2026-12-23), also past 100
    /// parts. Each has its own receipt; a restart leaves only the missing.
    #[test]
    fn a_long_closing_notice_is_published_in_parts() {
        let r = rig("closing-long");
        let line = "- 03/11/2026, vos: un pedido viejo \u{1f4f7} — no sé si se hizo.\n";
        let text = line.repeat(410_000 / line.encode_utf16().count());
        let mut core = with_notice(&r, &text);
        let parts = notice_parts(&core);
        let of = parts.len();
        assert!(of >= 101, "{of}");
        assert_eq!(parts[0].id.0, "d-move-closing-h1");
        let mut whole = String::new();
        for (i, d) in (0u32..).zip(&parts) {
            assert_eq!((d.part, d.parts as usize), (i, of));
            assert!(d.text.encode_utf16().count() <= 4_096);
            let label = format!("{}/{of}\n\n", i + 1);
            whole.push_str(d.text.strip_prefix(&label).unwrap_or("no number"));
        }
        assert_eq!(whole, text);

        for (n, part) in parts.iter().enumerate().take(3) {
            let left: Vec<_> = notice_parts(&core).into_iter().map(|d| d.id).collect();
            let rest: Vec<_> = parts[n..].iter().map(|d| d.id.clone()).collect();
            assert_eq!(left, rest);
            ok(core.delivery_sending(Timestamp::now(), &part.id));
            ok(core.delivery_published(Timestamp::now(), &part.id, Some(format!("{n}"))));
            drop(core);
            core = r.core();
        }
        assert_eq!(notice_parts(&core).len(), of - 3);
    }

    /// A cut after `sending` is stored and before the POST: that part may
    /// have arrived, so it is not sent again by itself and the next one goes
    /// on. An operator settles it, once.
    #[test]
    fn a_part_cut_before_its_post_is_settled_by_the_operator() {
        use daimon_core::model::ResolveAction;
        let conv = ConversationId::new(KEY);
        for action in [ResolveAction::SendAgain, ResolveAction::Settled] {
            let r = rig(&format!("closing-cut-{action:?}"));
            let mut core = with_notice(&r, &"un pedido viejo\n".repeat(600));
            let parts = notice_parts(&core);
            assert_eq!(parts.len(), 3);
            ok(core.delivery_sending(Timestamp::now(), &parts[0].id));
            drop(core);
            let mut core = r.core();
            let owed: Vec<_> = notice_parts(&core).into_iter().map(|d| d.id).collect();
            assert_eq!(owed, [parts[1].id.clone(), parts[2].id.clone()]);
            let uncertain = core.uncertain_deliveries(&conv);
            assert_eq!(uncertain.len(), 1);
            assert_eq!(uncertain[0].id, parts[0].id);
            let attempt = uncertain[0].state.attempt().unwrap_or_default();
            let mut settle = |id: &DeliveryId| {
                let by = crate::operator::operator();
                core.resolve_delivery(
                    Timestamp::now(),
                    (id, &attempt),
                    action,
                    by,
                    "looked".into(),
                )
            };
            assert!(settle(&parts[1].id).is_err(), "a pending one was settled");
            ok(settle(&parts[0].id));
            assert!(settle(&parts[0].id).is_err(), "settled twice");
            assert!(core.uncertain_deliveries(&conv).is_empty());
            let again = notice_parts(&core).iter().any(|d| d.id == parts[0].id);
            assert_eq!(again, action == ResolveAction::SendAgain);
        }
    }

    /// The operator's prepared seed goes first in the one seeded session,
    /// with the bridge's after it, and the bundle stays intact; a bundle
    /// with no seeded session, or more than one, is refused.
    #[test]
    fn a_conversation_with_a_goal_is_not_moved() {
        use serde_json::json;
        let read_none =
            json!({"kind": "native", "state": "observed", "status": "none", "native_session": "n"});
        let with = |goals: serde_json::Value, rows: serde_json::Value, session: Option<&str>| {
            json!({"contract": {"goals": goals, "native": {"effective": {"session": session}}},
                   "tables": {"gateway_goals": {"columns": ["status"], "rows": rows}}})
        };
        // Goal-free: a reading of none for the effective session, no table row.
        assert!(no_goal(&with(json!([read_none.clone()]), json!([]), Some("n"))).is_ok());
        // Cleared, as the refusal asks: the harness keeps the goal's record.
        let native = |status: &str, session: &str| json!({"kind": "native", "state": "observed", "status": status, "native_session": session});
        assert!(no_goal(&with(json!([native("cleared", "n")]), json!([]), Some("n"))).is_ok());
        // The same rule in both gates, status by status.
        for (status, moves) in [
            ("none", true),
            ("cleared", true),
            ("active", false),
            ("paused", false),
            ("complete", false),
            ("failed", false),
        ] {
            let listed = with(json!([native(status, "n")]), json!([]), Some("n"));
            assert_eq!(no_goal(&listed).is_ok(), moves, "listed {status}");
            let docs = [(
                "goal".to_string(),
                [("n".to_string(), json!({"objective": "o", "status": status}))].into(),
            )];
            let imported = ConversationBundle::new(ConversationId::new("c"), docs.into());
            assert_eq!(
                no_goal_imported(&imported).is_ok(),
                moves,
                "imported {status}"
            );
        }
        // Cleared in another session says nothing of the one that moves.
        for goals in [
            json!([native("cleared", "m")]),
            json!([native("cleared", "m"), read_none.clone()]),
        ] {
            assert!(no_goal(&with(goals, json!([]), Some("n"))).is_err());
        }
        // A topic with no native session needs no native read.
        assert!(no_goal(&with(json!([]), json!([]), None)).is_ok());
        for (why, m1) in [
            (
                "gateway goal in the list",
                with(
                    json!([{"kind": "gateway", "state": "observed", "status": "paused"}]),
                    json!([]),
                    None,
                ),
            ),
            (
                "active native goal",
                with(
                    json!([{"kind": "native", "state": "observed", "status": "active", "native_session": "n"}]),
                    json!([]),
                    Some("n"),
                ),
            ),
            (
                "unread native goal",
                with(
                    json!([{"kind": "native", "state": "unknown", "native_session": "n"}]),
                    json!([]),
                    Some("n"),
                ),
            ),
            // SabioAstra r1: an empty list with the goal still in the table.
            (
                "table row, empty list",
                with(json!([]), json!([["active"]]), None),
            ),
            (
                "effective session never read",
                with(json!([]), json!([]), Some("n")),
            ),
            (
                "reading of another session",
                with(
                    json!([{"kind": "native", "state": "observed", "status": "none", "native_session": "m"}]),
                    json!([]),
                    Some("n"),
                ),
            ),
            ("no goal list", json!({"contract": {}})),
            ("goal list not a list", json!({"contract": {"goals": {}}})),
        ] {
            let refused = no_goal(&m1).err().unwrap_or_default();
            assert!(
                refused.starts_with("not moved: ") && refused.contains("abort"),
                "{why}: {refused}"
            );
        }
    }

    #[test]
    fn a_prepared_seed_goes_first_in_the_seeded_session() {
        let r = rig("seed");
        let mut docs = r.bundle.docs.clone();
        let sessions = docs.entry("session".into()).or_default();
        sessions.insert(
            "a".into(),
            serde_json::json!({"id": "a", "seed": null, "state": {"state": "archived"}}),
        );
        sessions.insert(
            "b".into(),
            serde_json::json!({"id": "b", "seed": "Continuity seed: latest turns", "state": {"state": "open"}}),
        );
        let bundle = ConversationBundle::new(r.bundle.conversation.clone(), docs.clone());
        let given = ok(with_prepared_seed(bundle, "# Who you are here\n\n"));
        assert!(given.intact());
        assert_eq!(
            given.docs["session"]["b"]["seed"],
            "# Who you are here\n\n---\n\nContinuity seed: latest turns"
        );
        assert!(given.docs["session"]["a"]["seed"].is_null());
        docs.entry("session".into()).or_default().remove("b");
        let none = ConversationBundle::new(r.bundle.conversation.clone(), docs);
        assert!(with_prepared_seed(none, "x").is_err());
    }

    /// One that moves closed is imported held, by whoever left it so, and what
    /// its person is owed is for its daimon to say.
    #[test]
    fn one_kept_closed_is_imported_held() {
        let r = rig("kept-closed");
        assert_eq!(ok(held(r.bundle.clone(), None)).docs, r.bundle.docs);
        let closed = |by, at| Some(StopRecord::keeps_closed(by, Timestamp(at)));
        let bundle = ok(held(r.bundle.clone(), closed("sweep", 5)));
        let again = ok(held(bundle.clone(), closed("another", 9)));
        assert_eq!(bundle.digest, again.digest);
        let mut core = r.core();
        ok(core.import_conversation(Timestamp::now(), &bundle));
        assert!(ok(core.verify_conversation(&bundle)).is_empty());
        ok(activate(&mut core, &ConversationId::new(KEY)));
        assert!(core.stopped(&ConversationId::new(KEY)));
        assert!(owed_note("1. today").contains("word for word"));
    }

    /// A Stop that the old engine never saw end is over here: nothing changes
    /// in what was imported before it is verified.
    #[test]
    fn one_whose_old_stop_never_ended_is_imported_stopped() {
        let r = rig("never-ended");
        let human = Author::Human {
            id: HumanId::new("100"),
        };
        let mut bundle = r.bundle.clone();
        let stop = StopRecord {
            confirmed_at: None,
            ..StopRecord::settled(human.clone(), Timestamp(5))
        };
        let conversations = bundle.docs.get_mut("conversation");
        let kept = conversations.and_then(|c| c.get_mut(KEY));
        ok(kept.ok_or("the fixture has it"))["stop"] = ok(serde_json::to_value(stop));
        let old = ConversationBundle::new(bundle.conversation, bundle.docs);
        let bundle = ok(held(old.clone(), None));
        let mut core = r.core();
        ok(core.import_conversation(Timestamp::now(), &bundle));
        ok(core.tick(Timestamp::now()));
        assert!(ok(core.verify_conversation(&bundle)).is_empty());
        let conv = ConversationId::new(KEY);
        ok(activate(&mut core, &conv));
        assert!(core.stopped(&conv));
        assert!(core.stopped_with(&conv, Timestamp(5)));
        assert!(!core.stopped_with(&conv, Timestamp(6)), "one of now");

        // Its person said it again while it slept.
        let again = StopRecord::settled(human, Timestamp(7));
        let bundle = ok(held(old, Some(again)));
        let mut core = rig("said-again").core();
        ok(core.import_conversation(Timestamp::now(), &bundle));
        ok(activate(&mut core, &conv));
        assert!(core.stopped_with(&conv, Timestamp(6)));
    }

    #[test]
    fn a_held_start_imports_verifies_flips_and_releases() {
        let r = rig("journey");
        let flag = r.flag();
        r.positioned(&flag);
        let mut core = r.core();
        assert_eq!(r.run(&mut core, &flag), Held::Serve);
        Rig::moved(core, &flag);
    }

    /// A move begun with no acceptance report, or with another release's,
    /// moves nothing: it aborts and the old engine keeps the conversation.
    #[test]
    fn a_move_with_no_acceptance_of_this_release_aborts() {
        let word = daimon_engine_flag::acceptance::Accepted {
            words: [("a-row".into(), "telegram:1".into())].into(),
            ..accepted()
        };
        for (name, given) in [
            ("none", None),
            (
                "other",
                Some(daimon_engine_flag::acceptance::Accepted {
                    commit: "another".into(),
                    ..accepted()
                }),
            ),
            // Valid when it began, and over since.
            (
                "over",
                Some(daimon_engine_flag::acceptance::Accepted {
                    until: now() - 1,
                    ..accepted()
                }),
            ),
            // Its word served another conversation's move meanwhile.
            ("spent", Some(word.clone())),
        ] {
            let r = rig(&format!("unaccepted-{name}"));
            let flag = r.flag();
            let key = ConversationKey::new(KEY);
            ok(ok(flag
                .with(|s| s.begin_with(&key, Engine::New, now(), 600_000, given.as_ref()))
                .ok_or("poisoned")));
            let other = ConversationKey::new("100:9");
            ok(ok(flag
                .with(|s| s.assign_with(&other, Engine::New, now, Some(&word)))
                .ok_or("poisoned")));
            let mut core = r.core();
            let held = r.run(&mut core, &flag);
            assert!(
                matches!(&held, Held::Aborted(why) if why.starts_with("not accepted")),
                "{held:?}"
            );
            let owner = ok(ok(flag.with(|s| s.owner(&key)).ok_or("poisoned")));
            assert_eq!(owner.engine, Some(Engine::Old));
            assert!(ok(ok(flag.with(|s| s.handover(&key)).ok_or("poisoned"))).is_none());
        }
    }

    /// Not accepted, not imported, not verified: each ends the move, and says
    /// so only once the abort is written.
    #[test]
    fn an_abort_that_is_not_written_is_an_error() {
        for step in [
            "not accepted",
            "already let go",
            "import refused",
            "verify failed",
        ] {
            let r = rig(&format!("unwritten-{}", step.replace(' ', "-")));
            let flag = r.flag();
            let key = ConversationKey::new(KEY);
            if step == "not accepted" {
                ok(ok(flag
                    .with(|s| s.begin(&key, Engine::New, now(), 600_000))
                    .ok_or("poisoned")));
            } else if step == "already let go" {
                // Another topic moves with its word meanwhile.
                let word = daimon_engine_flag::acceptance::Accepted {
                    words: [("a-row".into(), "telegram:1".into())].into(),
                    ..accepted()
                };
                let other = ConversationKey::new("100:9");
                ok(ok(flag
                    .with(|s| {
                        s.begin_with(&key, Engine::New, now(), 600_000, Some(&word))?;
                        s.assign_with(&other, Engine::New, now, Some(&word))
                    })
                    .ok_or("poisoned")));
            } else {
                r.positioned(&flag);
            }
            let db = ok(rusqlite::Connection::open(r.dir.join("flag.sqlite")));
            ok(db.execute_batch(
                "CREATE TRIGGER full BEFORE INSERT ON history WHEN NEW.event LIKE '%\"aborted\"%'
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END",
            ));
            // Read once for the import, never again for the verify.
            let mut reads = 0;
            let mut run = |core: &mut Core| {
                incoming(
                    core,
                    &flag,
                    &key,
                    &mut |_| {
                        reads += 1;
                        if step == "verify failed" && reads == 1 {
                            return Ok(r.bundle.clone());
                        }
                        Err("unreadable".into())
                    },
                    &mut || panic!("nothing to wait for"),
                )
            };
            let mut core = r.core();
            let said = run(&mut core).err().unwrap_or_default();
            assert!(said.contains(step) && said.contains("disk full"), "{said}");
            assert!(ok(ok(flag.with(|s| s.handover(&key)).ok_or("poisoned"))).is_some());
            // The next start ends it.
            ok(db.execute_batch("DROP TRIGGER full"));
            assert!(matches!(ok(run(&mut core)), Held::Aborted(_)));
            assert!(ok(ok(flag.with(|s| s.handover(&key)).ok_or("poisoned"))).is_none());
        }
    }

    /// Another writer changed the handover before this one gave it up: what is
    /// written there decides, not the reason it had.
    #[test]
    fn a_change_meanwhile_decides_instead_of_the_abort() {
        for flipped in [false, true] {
            let r = rig(&format!("meanwhile-{flipped}"));
            let flag = r.flag();
            let key = ConversationKey::new(KEY);
            let id = r.positioned(&flag).id;
            let held = ok(incoming(
                &mut r.core(),
                &flag,
                &key,
                &mut |_| {
                    ok(ok(flag
                        .with(|s| {
                            if flipped {
                                s.imported(&id, now())?;
                                s.verified(&id, true, now())?;
                                s.flip(&id, now).map(|_| ())
                            } else {
                                s.abort(&id, "human stop", now()).map(|_| ())
                            }
                        })
                        .ok_or("poisoned")));
                    Err("unreadable".into())
                },
                &mut || panic!("nothing to wait for"),
            ));
            match held {
                Held::Serve => assert!(flipped),
                Held::Aborted(why) => assert!(!flipped && !why.contains("unreadable"), "{why}"),
            }
            let owner = ok(ok(flag.with(|s| s.owner(&key)).ok_or("poisoned")));
            assert_eq!(owner.engine == Some(Engine::New), flipped);
            assert!(ok(ok(flag.with(|s| s.handover(&key)).ok_or("poisoned"))).is_none());
        }
    }

    /// A held start that comes before the driver positioned the journal
    /// waits, serving nothing, then completes.
    #[test]
    fn a_held_start_waits_for_the_outgoing_steps() {
        let r = rig("wait");
        let flag = r.flag();
        let key = ConversationKey::new(KEY);
        let h = ok(ok(flag
            .with(|s| s.begin_with(&key, Engine::New, now(), 600_000, Some(&accepted())))
            .ok_or("poisoned")));
        let mut core = r.core();
        let bundle = r.bundle.clone();
        let mut waits = 0;
        let held = ok(incoming(
            &mut core,
            &flag,
            &key,
            &mut |_| Ok(bundle.clone()),
            &mut || {
                waits += 1;
                // Nothing of the conversation is here while it waits.
                let _ = flag.with(|s| match waits {
                    1 => s.at_rest(&h.id, now()).map(|_| ()),
                    2 => s
                        .writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), now())
                        .map(|_| ()),
                    3 => s.exported(&h.id, &r.bundle.digest, now()).map(|_| ()),
                    _ => s.positioned(&h.id, now()).map(|_| ()),
                });
            },
        ));
        assert_eq!((held, waits), (Held::Serve, 4));
        Rig::moved(core, &flag);
    }

    /// A crash at each point of the held import: the restart (a new core
    /// on the same store, the same flag) continues from the recorded step,
    /// with one copy and one flip.
    #[test]
    fn a_crash_at_any_point_of_the_import_resumes() {
        for crash in [
            "imported in the core",
            "imported",
            "verified",
            "flipped",
            "released",
        ] {
            let r = rig(&crash.replace(' ', "-"));
            let flag = r.flag();
            let h = r.positioned(&flag);
            {
                let mut core = r.core();
                ok(core.import_conversation(Timestamp::now(), &r.bundle));
                let steps: &[&str] = match crash {
                    "imported in the core" => &[],
                    "imported" => &["imported"],
                    "verified" => &["imported", "verified"],
                    "flipped" => &["imported", "verified", "flip"],
                    _ => &["imported", "verified", "flip", "release"],
                };
                for step in steps {
                    ok(ok(flag
                        .with(|s| match *step {
                            "imported" => s.imported(&h.id, now()).map(|_| ()),
                            "verified" => s.verified(&h.id, true, now()).map(|_| ()),
                            "flip" => s.flip(&h.id, now).map(|_| ()),
                            _ => s.release(&h.id, now()).map(|_| ()),
                        })
                        .ok_or("poisoned")));
                }
                // The process dies here.
            }
            let mut core = r.core();
            assert_eq!(r.run(&mut core, &flag), Held::Serve, "{crash}");
            Rig::moved(core, &flag);
        }
    }

    /// Rollback before the flip: the handover is aborted (`abort`, a human
    /// stop, `recover`) while the entry is held or after it crashed
    /// mid-import. The old engine keeps the conversation and takes what was
    /// journaled meanwhile; the entry serves nothing and its copy stays
    /// dormant.
    #[test]
    fn an_aborted_handover_leaves_the_conversation_on_the_old_engine() {
        let r = rig("rollback");
        let flag = r.flag();
        let key = ConversationKey::new(KEY);
        let h = r.positioned(&flag);
        {
            let mut core = r.core();
            ok(core.import_conversation(Timestamp::now(), &r.bundle));
        }
        // Meanwhile the human wrote: journaled, for whoever owns it.
        ok(ok(flag
            .with(|s| {
                s.admit(
                    &key,
                    Engine::Old,
                    daimon_engine_flag::EntryPoint::Telegram,
                    daimon_engine_flag::IngressKind::Human,
                    "tg:9",
                    &serde_json::json!({"update_id": 9}),
                    now(),
                )
            })
            .ok_or("poisoned")));
        ok(ok(flag
            .with(|s| s.abort(&h.id, "rollback by the operator", now()))
            .ok_or("poisoned")));
        let mut core = r.core();
        let held = r.run(&mut core, &flag);
        assert!(matches!(held, Held::Aborted(_)), "{held:?}");
        let owner = ok(ok(flag.with(|s| s.owner(&key)).ok_or("poisoned")));
        assert_eq!((owner.engine, owner.revision), (Some(Engine::Old), 0));
        assert!(
            core.is_retired(&ConversationId::new(KEY), LOCAL),
            "the copy runs here"
        );
        // The old engine takes the journaled message; the new core cannot.
        let new = flag.with(|s| s.claim(Engine::New, now(), 50));
        assert!(matches!(new, Some(Ok(ref v)) if v.is_empty()), "{new:?}");
        let old = ok(ok(flag
            .with(|s| s.claim(Engine::Old, now(), 50))
            .ok_or("poisoned")));
        assert_eq!(
            old.iter().map(|e| e.dedup.as_str()).collect::<Vec<_>>(),
            ["tg:9"]
        );
    }

    /// A verify that is not clean aborts the handover: nothing flips.
    #[test]
    fn a_verify_that_is_not_clean_aborts() {
        let r = rig("verify");
        let flag = r.flag();
        r.positioned(&flag);
        let mut core = r.core();
        let mut other = r.bundle.clone();
        let mut calls = 0;
        let held = ok(incoming(
            &mut core,
            &flag,
            &ConversationKey::new(KEY),
            &mut |_| {
                calls += 1;
                if calls > 1 {
                    // The bundle verified is not the one imported.
                    other
                        .docs
                        .entry("original".into())
                        .or_default()
                        .insert("o-extra".into(), serde_json::json!({}));
                    other = ConversationBundle::new(other.conversation.clone(), other.docs.clone());
                }
                Ok(other.clone())
            },
            &mut || {},
        ));
        assert!(
            matches!(held, Held::Aborted(ref r) if r.contains("not clean")),
            "{held:?}"
        );
        let owner = ok(ok(flag
            .with(|s| s.owner(&ConversationKey::new(KEY)))
            .ok_or("poisoned")));
        assert_eq!(owner.engine, Some(Engine::Old));
    }
}
