//! The handover of the served conversation between the engines (R2/R3,
//! docs/runbooks/core-move-conversation.md and core-rollback-conversation.md;
//! mechanism in ADR 0008). The engine flag decides; this entry takes the new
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
//! **Outgoing (R3, the way back).** While this entry serves, a handover
//! begun from the new engine (`begin KEY old`) is taken here: the handover
//! hold, rest, the external writer's evidence (kept on disk before the
//! worker ends), `at-rest`, `writer`, the export (written beside the store,
//! `exported` with its digest) and `positioned`. The driver translates and
//! imports it into the old engine and flips; once the flag names the old
//! engine, this copy retires (its worker ends, it stays dormant) and the
//! entry ends. An aborted handover releases the hold and the worker comes
//! back.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use daimon_continuity_bridge::{Target, old_to_core, read_m1, write_carried_files};
use daimon_core::Core;
use daimon_core::engine::{ConversationBundle, HANDOVER_HOLD, WriterYield};
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::Embodiment;
use daimon_engine_flag::{ConversationKey, Engine, FlagError, Handover, Step, WriterEvidence};
use serde::Deserialize;

use crate::{Config, Flag, LOCAL, call, now};

/// A handover hold's reason names its handover after this prefix.
const HOLD_REASON: &str = "handover ";
/// The owner name of a copy this core gave away.
const MOVED: &str = "moved";
/// How long the external writer has to yield before the handover is aborted
/// (the conversation stays here).
const WRITER_GRACE: Duration = Duration::from_secs(60);

/// The `handover` section of the configuration: what a held start imports.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandoverConfig {
    /// The old engine's continuity bundle (M1, gzip JSON) exported at R2
    /// step 5 for the handover in progress (`telecodex continuity export`).
    pub bundle: PathBuf,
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
fn files(config: &Config) -> PathBuf {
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
fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), String> {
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

/// The bundle a held start imports for `h`: the translation kept from an
/// earlier pass, or the old engine's M1 bundle translated now. The M1
/// bundle must be the one the flag recorded at `exported` (its digest), and
/// intact; the translation names this entry's conversation, harness and
/// identity, never a default. Its carried files go to this entry's file
/// store.
pub(crate) fn translated(config: &Config, h: &Handover) -> Result<ConversationBundle, String> {
    let kept = files(config).join(format!("{}.core.json", h.id));
    let conversation = ConversationId::new(&config.conversation.id);
    if let Some(b) = std::fs::read(&kept)
        .ok()
        .and_then(|b| serde_json::from_slice::<ConversationBundle>(&b).ok())
        .filter(|b| b.intact() && b.conversation == conversation)
    {
        return Ok(b);
    }
    let source = config
        .handover
        .as_ref()
        .ok_or("a handover to the new core is in progress: configure handover.bundle (runbook)")?;
    let m1 = read_m1(&source.bundle)?;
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
    let target = Target {
        conversation: config.conversation.id.clone(),
        harness: config.conversation.harness.clone(),
        embodiment: Embodiment {
            being: config.being.clone(),
            embodiment: config.embodiment.clone(),
        },
    };
    let bundle = old_to_core(&m1, &target).map_err(|e| e.to_string())?;
    write_carried_files(&m1, &config.attachments())?;
    write_whole(
        &kept,
        &serde_json::to_vec(&bundle).map_err(|e| e.to_string())?,
    )?;
    Ok(bundle)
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
            if owner.engine == Engine::New {
                return Ok(Held::Serve);
            }
            return Ok(Held::Aborted(format!(
                "no handover of {key} to the new core is in progress (aborted, expired or recovered); it stays on the {} engine",
                owner.engine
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
                    let _ = flag.with(|s| s.abort(&h.id, &reason, now()));
                    return Ok(Held::Aborted(reason));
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
                        let _ = flag.with(|s| s.verified(&h.id, false, now()));
                        return Ok(Held::Aborted(reason));
                    }
                }
            }
            Step::Verified => flag.with(|s| s.flip(&h.id, now()).map(|_| ())),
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

fn evidence_file(config: &Config, id: &str) -> PathBuf {
    files(config).join(format!("{id}.writer.json"))
}

fn kept_evidence(config: &Config, id: &str) -> Option<WriterYield> {
    std::fs::read(evidence_file(config, id))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
}

/// The outgoing side's progress through one handover (in memory; what must
/// survive a restart is in the flag or on disk).
#[derive(Default)]
pub(crate) struct Outgoing {
    asked: Option<(String, Instant)>,
}

/// While the entry serves: the way back (R3) when the flag begins it, the
/// hold of an aborted one released, and the end once the flag names the
/// old engine.
pub(crate) fn watch(handle: &HostHandle, config: &Config, flag: &Flag) {
    let key = ConversationKey::new(&config.conversation.id);
    let mut out = Outgoing::default();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        match state(flag, &key) {
            Ok((owner, _)) if owner.engine != Engine::New => {
                // Flipped back: this copy retires and the entry ends, so the
                // native session has one writer, the old engine.
                let conv = ConversationId::new(&config.conversation.id);
                let retired = call(handle, move |core, now| {
                    if core.is_retired(&conv, LOCAL) {
                        return Ok(());
                    }
                    core.retire_conversation(now, &conv, MOVED)
                });
                if matches!(retired, Some(Ok(()))) {
                    eprintln!(
                        "daimon-entry: the engine flag names {} the owner of {key}: retired here, ending",
                        owner.engine
                    );
                    std::process::exit(0);
                }
                eprintln!("daimon-entry: retirement of {key} not done yet: {retired:?}");
            }
            Ok((_, Some(h))) if h.from == Engine::New => {
                if let Err(e) = step_out(handle, config, flag, &h, &mut out) {
                    eprintln!("daimon-entry: handover {} on hold here: {e}", h.id);
                }
            }
            Ok((_, current)) => release_orphans(handle, config, current.map(|h| h.id)),
            Err(e) => eprintln!("daimon-entry: engine flag not readable: {e}"),
        }
    }
}

/// Releases a handover hold whose handover is no longer in progress (a
/// stop, an expired lease, `recover`, `abort`): the worker comes back.
fn release_orphans(handle: &HostHandle, config: &Config, current: Option<String>) {
    let conv = ConversationId::new(&config.conversation.id);
    let released = call(handle, move |core, now| {
        let orphan = core.holds_of(&conv).iter().any(|h| {
            h.owner == HANDOVER_HOLD
                && h.reason
                    .strip_prefix(HOLD_REASON)
                    .is_some_and(|hid| Some(hid) != current.as_deref())
        });
        if orphan {
            core.release_handover(now, &conv).map(|()| true)
        } else {
            Ok(false)
        }
    });
    if let Some(Ok(true)) = released {
        eprintln!(
            "daimon-entry: a handover ended without its flip; the conversation serves here again"
        );
    }
}

/// One pass of the outgoing steps (R3 steps 2-6 on this core).
fn step_out(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    h: &Handover,
    out: &mut Outgoing,
) -> Result<(), String> {
    let conv = ConversationId::new(&config.conversation.id);
    let id = h.id.clone();
    let host_gone = || "host gone".to_string();
    match h.step {
        Step::Begun => {
            // The hold: no new turn, no native continuation; a running turn
            // finishes first.
            let (c, reason) = (conv.clone(), format!("{HOLD_REASON}{id}"));
            let rest = call(handle, move |core, now| {
                core.hold_for_handover(now, &c, &reason)?;
                core.rest(&c)
            })
            .ok_or_else(host_gone)?
            .map_err(|e| e.to_string())?;
            if !rest.quiet() {
                return Ok(());
            }
            if kept_evidence(config, &id).is_none() {
                if out.asked.as_ref().is_none_or(|(a, _)| *a != id) {
                    let (c, hid) = (conv.clone(), id.clone());
                    call(handle, move |core, now| core.yield_writer(now, &c, &hid))
                        .ok_or_else(host_gone)?
                        .map_err(|e| e.to_string())?;
                    out.asked = Some((id.clone(), Instant::now()));
                }
                let c = conv.clone();
                let evidence = call(handle, move |core, _| core.writer_yield(&c))
                    .ok_or_else(host_gone)?
                    .map_err(|e| e.to_string())?;
                let Some(evidence) = evidence else {
                    if out
                        .asked
                        .as_ref()
                        .is_some_and(|(_, at)| at.elapsed() > WRITER_GRACE)
                    {
                        // No evidence: the conversation stays here.
                        let _ = flag.with(|s| {
                            s.abort(&id, "no evidence that the external writer yielded", now())
                        });
                    }
                    return Ok(());
                };
                // Kept before the worker ends: a restart after it finds it.
                write_whole(
                    &evidence_file(config, &id),
                    &serde_json::to_vec(&evidence).map_err(|e| e.to_string())?,
                )?;
            }
            let c = conv.clone();
            let rest = call(handle, move |core, now| {
                if core.rest(&c)?.worker {
                    core.end_writer(now, &c)?;
                }
                core.rest(&c)
            })
            .ok_or_else(host_gone)?
            .map_err(|e| e.to_string())?;
            if rest.at_rest() {
                // Refused while a direct admission or a reserved item is
                // unsettled: the next pass tries again.
                flag.with(|s| s.at_rest(&id, now()).map(|_| ()))
                    .ok_or("flag poisoned")?
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        Step::AtRest => {
            let evidence = match kept_evidence(config, &id) {
                Some(WriterYield::NotDeclared) => Some(WriterEvidence::NotDeclared),
                Some(WriterYield::Yielded { evidence }) => {
                    Some(WriterEvidence::Yielded { evidence })
                }
                None => None,
            };
            flag.with(|s| s.writer_yielded(&id, evidence, now()).map(|_| ()))
                .ok_or("flag poisoned")?
                .map_err(|e| e.to_string())
        }
        Step::WriterYielded => {
            let c = conv.clone();
            let bundle = call(handle, move |core, _| core.export_conversation(&c))
                .ok_or_else(host_gone)?
                .map_err(|e| e.to_string())?;
            let path = files(config).join(format!("{id}.core.json"));
            write_whole(
                &path,
                &serde_json::to_vec(&bundle).map_err(|e| e.to_string())?,
            )?;
            flag.with(|s| s.exported(&id, &bundle.digest, now()).map(|_| ()))
                .ok_or("flag poisoned")?
                .map_err(|e| e.to_string())?;
            eprintln!(
                "daimon-entry: handover {id} exported to {} ({})",
                path.display(),
                bundle.digest
            );
            Ok(())
        }
        Step::Exported => flag
            .with(|s| s.positioned(&id, now()).map(|_| ()))
            .ok_or("flag poisoned")?
            .map_err(|e| e.to_string()),
        // The driver's steps on the old engine; the hold stays.
        Step::Positioned | Step::Imported | Step::Verified | Step::Flipped => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daimon_core::engine::{Incoming, NewConversation};
    use daimon_core::ids::HumanId;
    use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};
    use daimon_core::{CoreConfig, Store};
    use daimon_engine_flag::FlagStore;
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
                    let h = s.begin(&key, Engine::New, now(), 600_000)?;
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
            assert_eq!((owner.engine, owner.revision), (Engine::New, 1));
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

    #[test]
    fn a_held_start_imports_verifies_flips_and_releases() {
        let r = rig("journey");
        let flag = r.flag();
        r.positioned(&flag);
        let mut core = r.core();
        assert_eq!(r.run(&mut core, &flag), Held::Serve);
        Rig::moved(core, &flag);
    }

    /// A held start that comes before the driver positioned the journal
    /// waits, serving nothing, then completes.
    #[test]
    fn a_held_start_waits_for_the_outgoing_steps() {
        let r = rig("wait");
        let flag = r.flag();
        let key = ConversationKey::new(KEY);
        let h = ok(ok(flag
            .with(|s| s.begin(&key, Engine::New, now(), 600_000))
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
                            "flip" => s.flip(&h.id, now()).map(|_| ()),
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
        assert_eq!((owner.engine, owner.revision), (Engine::Old, 0));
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
        assert_eq!(owner.engine, Engine::Old);
    }
}
