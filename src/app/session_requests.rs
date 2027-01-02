//! Nonblocking local dependencies: native workers never hold a tool response
//! waiting for another capacity slot. Canonical results return as attributed context.
use super::*;
use serde_json::json;

/// The topics a selector names, as `session_request` reads it: the
/// profile's selector, else a target's whole title (`interaction_select`).
fn selected(
    store: &Store,
    cfg: &crate::interaction::InteractionConfig,
    selector: &str,
) -> Result<Vec<crate::models::SessionKey>> {
    let selector = selector
        .strip_prefix("/self#")
        .or_else(|| selector.strip_prefix('#'))
        .unwrap_or(selector);
    if selector == "general" {
        return Ok(vec![cfg.entry()]);
    }
    let mut named = store.interaction_select(cfg, selector)?;
    // The entry is no target, but its topic has a title too.
    if cfg.resolve(selector).is_empty() && store.interaction_entry_titled(cfg, selector)? {
        named.push(cfg.entry());
    }
    Ok(named)
}

/// How long a request of the new core waits for a store that fails before
/// it is refused. This process counts it: a restart gives the store as long
/// again.
const STORE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(600);

/// The requests conversations of the new core asked (#1728), taken from
/// the ledger on every pass. A store that fails leaves the request for the
/// next pass, for [`STORE_PATIENCE`]; anything else that keeps it from being
/// taken refuses it at once, with why, so the asker never waits in silence.
/// The ledger decides between a refusal and an obligation: one refused never
/// runs, also when this Gateway's store had admitted it.
pub(super) async fn of_new_engine(app: &App) {
    of_new_engine_within(app, STORE_PATIENCE).await;
}

pub(super) async fn of_new_engine_within(app: &App, patience: std::time::Duration) {
    let flag = &app.shared.engine_flag;
    let Ok(pending) = flag.new_engine_requests() else {
        return;
    };
    for r in pending {
        let taken = match take(app, &r).await {
            Ok(Some(reason)) => flag.refuse(&r, &reason),
            Ok(None) => Ok(()),
            Err(error) if !store_failed(&error) => flag.refuse(
                &r,
                &format!("{error:#}. The request did not run and will not."),
            ),
            Err(error) if flag.untaken_for(&r) >= patience => flag.refuse(
                &r,
                &format!(
                    "This Gateway could not record the request in its stores ({error:#}). It did \
                     not run and will not; ask again later, or ask a conversation of the new core."
                ),
            ),
            Err(error) => Err(error),
        };
        if let Err(error) = taken {
            tracing::warn!(consultation = %r.consultation, "A request of the new core waits: {error:#}");
        }
    }
}

/// Whether the error is a store's (this Gateway's or the flag's), which
/// decides nothing about the request.
fn store_failed(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(..))
        )
    })
}

/// The names a request can use, for one that named no topic or several.
fn names(store: &Store, cfg: &crate::interaction::InteractionConfig) -> Result<String> {
    let mut names = vec!["general".to_string()];
    for label in store.interaction_target_labels(cfg)? {
        let shown = label["display_name"].as_str().unwrap_or_default();
        let id = label["stable_selector"].as_str().unwrap_or_default();
        names.push(format!("{shown} ({id})"));
    }
    let (total, shown) = (names.len(), names.len().min(60));
    names.truncate(shown);
    let more = if total > shown {
        format!(" and {} more", total - shown)
    } else {
        String::new()
    };
    Ok(format!("{}{more}", names.join(", ")))
}

/// One request of the new core. One this Gateway's store already admitted
/// (a pass that failed before the ledger had it) goes on with the target it
/// was admitted for, and nothing is resolved or refused again. Any other has
/// the same selector and admission as this Gateway's own, with the core's
/// consultation as its request id and its audience. It stands on the message of the human its turn serves, else on
/// the asking conversation itself, whatever opened its turn
/// ([`Store::new_engine_parent`]); its author is that conversation either
/// way. Its obligation is registered in the ledger, which orders it against
/// the requester's Stop (a withdrawn request is taken withdrawn, and never
/// sent). `Some`: why it is refused, and what the asker can do.
async fn take(app: &App, r: &daimon_engine_flag::Request) -> Result<Option<String>> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Asked {
        selector: String,
        text: String,
        parent: Option<String>,
        private: bool,
    }
    let refused = |reason: String| Ok(Some(reason));
    let flag = &app.shared.engine_flag;
    let store = &app.shared.store;
    let caller = super::telegram_ingress::conversation_key(r.requester.as_str());
    if let Some(caller) = caller
        && let Some((call, i)) = store.new_engine_admitted(caller, &r.consultation)?
    {
        return hand(app, &call, &i).await;
    }
    let Ok(asked) = serde_json::from_value::<Asked>(r.body.clone()) else {
        return refused(
            "This Gateway does not read the shape of the request: the asking entry and the \
             Gateway are of different versions. Nothing was sent; ask a conversation of the \
             new core instead."
                .into(),
        );
    };
    let (Some(caller), Some(config)) = (caller, app.shared.config.interaction.as_ref()) else {
        return refused(
            "This Gateway serves no topics to ask (no [interaction] section, or the asking \
             conversation is no topic). Nothing was sent; ask a conversation of the new core \
             instead."
                .into(),
        );
    };
    let human = config.human_id;
    let cfg = store.interaction_profile(config)?;
    let targets = selected(store, &cfg, &asked.selector)?;
    let [target] = targets[..] else {
        return refused(if targets.is_empty() {
            format!(
                "No topic is named {:?}. Nothing was sent. Ask again with one of these names: {}.",
                asked.selector,
                names(store, &cfg)?
            )
        } else {
            let ids: Vec<_> = targets
                .iter()
                .map(|t| {
                    if *t == cfg.entry() {
                        "general".into()
                    } else {
                        format!("t{}", t.thread_id)
                    }
                })
                .collect();
            format!(
                "{} topics are named {:?}. Nothing was sent. Ask again with one of: {}.",
                targets.len(),
                asked.selector,
                ids.join(", ")
            )
        });
    };
    if target == caller {
        return refused(
            "The request names the asking conversation itself. Nothing was sent; ask another \
             topic."
                .into(),
        );
    }
    if cfg.arbiter(target).is_some() {
        return refused(
            "That topic is an arbiter and takes nothing from this Gateway. Nothing was sent; \
             ask it by the name its entry gives it."
                .into(),
        );
    }
    if flag.refuses_cross_engine(target)? {
        return refused(
            "That topic runs on the new core and this Gateway has no door to it. Nothing was \
             sent. Ask it by the name its own entry gives it, which needs no Gateway; the \
             operator can add its door to [engine_flag.doors]."
                .into(),
        );
    }
    if target != cfg.entry() && store.session_archived(target)? {
        return refused(
            "That topic is archived. Nothing was sent; ask another topic, or the human to \
             restore it."
                .into(),
        );
    }
    let update = asked
        .parent
        .as_deref()
        .and_then(|p| p.strip_prefix("tg:")?.parse().ok());
    // A conversation born on the new core has no session here: its parent
    // gets an inert anchor (`new_engine_parent`), only while the flag says
    // the new core owns it.
    let anchor = flag
        .foreign(caller)?
        .then_some(&app.shared.session_defaults);
    let name = flag.conversation_name(caller)?;
    let Some(parent) = store.new_engine_parent(
        caller,
        name.as_deref(),
        human,
        update,
        app.shared.bot_id,
        anchor,
    )?
    else {
        return refused(
            "The ledger does not say that the new core owns the asking conversation (it may \
             be moving). Nothing was sent; ask again once the move is over."
                .into(),
        );
    };
    let across = flag.door(target)?.is_some();
    // The requests of the requester still waiting for an answer: its limit
    // counts those (`session_request_admission`).
    let open: Vec<String> = flag
        .open_obligations_of(caller)?
        .into_iter()
        .map(|o| o.id)
        .collect();
    // Its native turn is the consultation.
    let admitted = store.session_request_admission(
        caller,
        human,
        crate::engine_flag::NEW_ENGINE,
        &r.consultation,
        &parent,
        &r.consultation,
        target,
        &asked.text,
        &tokio_util::sync::CancellationToken::new(),
        None,
        Some(&cfg),
        asked.private.then_some(false),
        across,
        Some(&open),
    );
    // Decided unless the store failed; no row: the topic has no session.
    let (call, i, _) = match admitted {
        Err(e) if store_failed(&e) => return Err(e),
        Err(e) if e.is::<crate::store::SessionDependencyLimit>() => {
            return refused(format!(
                "{} requests of this conversation are still waiting for an answer, which is the \
                 limit. Nothing was sent; ask again once one of them is answered, or withdraw one.",
                crate::store::MAX_LOCAL_SESSION_DEPENDENCIES
            ));
        }
        Err(e) => {
            let no_session = e.chain().any(|c| {
                matches!(
                    c.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::QueryReturnedNoRows)
                )
            });
            return refused(if no_session {
                "That topic has no session here yet. Nothing was sent; ask another topic, or the \
                 human to write in it once."
                    .into()
            } else {
                format!("{e:#}. Nothing was sent.")
            });
        }
        Ok(admitted) => admitted,
    };
    hand(app, &call, &i).await
}

/// Registers the obligation of an admitted request, which takes it in the
/// ledger (or is withdrawn from the start, when the requester withdrew the
/// request or this Gateway refused it), and sends it if nothing has. What
/// fails before the ledger has it is tried again.
async fn hand(
    app: &App,
    call: &crate::store::SessionRequest,
    i: &crate::interaction::Instruction,
) -> Result<Option<String>> {
    let flag = &app.shared.engine_flag;
    flag.register_obligation(&call.obligation(i.target, &i.id))?;
    if i.phase == crate::interaction::TransportPhase::Queued
        && i.local_turn.is_none()
        && let Err(error) = super::routing::dispatch(app, &i.id, call.human).await
    {
        tracing::warn!(request = %call.id, "A request of the new core waits for its dispatch: {error:#}");
    }
    Ok(None)
}

/// How long the requests of the new core are left to this Gateway's own
/// recovery before their asker is told.
#[derive(Clone, Copy)]
pub(super) struct Patience {
    /// Between two looks.
    pub(super) look: std::time::Duration,
    /// For one that ended with no answer (recovery may take it up again).
    /// This process counts it: after a restart recovery has as long again.
    pub(super) ended: std::time::Duration,
    /// For one that has not started, since the ledger has it taken (a
    /// restart does not start it again).
    pub(super) queued: std::time::Duration,
}

const PATIENCE: Patience = Patience {
    look: std::time::Duration::from_secs(2),
    ended: std::time::Duration::from_secs(30),
    queued: std::time::Duration::from_secs(600),
};

/// Tells the conversations of the new core what becomes of the requests
/// this Gateway took: an answer the ledger missed (a crash between the two
/// stores, or a failed write) goes now, whatever was told before; one that
/// ended with none is over, with why; one that waits says so once. The table
/// of its states is in `docs/core-rewrite-entry.md`.
pub(super) fn answer_new_engine(app: &App) {
    if app.shared.engine_flag.look_due(PATIENCE.look)
        && let Err(error) = answer_new_engine_within(app, PATIENCE)
    {
        tracing::warn!("The requests of the new core cannot be read: {error:#}");
    }
}

/// Emits the results of a request the ledger does not have. A result that is
/// there as final is never emitted again under another disposition.
fn answers_of(
    app: &App,
    taken: &daimon_engine_flag::TakenConsultation,
    standing: &crate::store::NewEngineStanding,
) -> Result<()> {
    use daimon_engine_flag::EventKind::{Completed, FinalUnconfirmed, Progress};
    let mut failed = Ok(());
    for delivery in &standing.results {
        let sent = (|| {
            let Some((kind, result)) = app.shared.store.engine_flag_result_kind(&delivery.id)?
            else {
                return Ok(());
            };
            let mut known = vec![Completed, FinalUnconfirmed];
            if kind == Progress {
                known.push(Progress);
            }
            let has = |kind| {
                let id = answer_event(&taken.obligation.id, kind, &result);
                taken.events.contains(&id)
            };
            if known.into_iter().any(has) {
                return Ok(());
            }
            returned(app.clone(), delivery, standing.call.human)
        })();
        if let Err(error) = sent {
            app.shared.engine_flag.answers_missing();
            tracing::warn!(request = %taken.obligation.id, "An answer to the new core waits: {error:#}");
            failed = Err(error);
        }
    }
    failed
}

/// The id of one logical result as an event of its request.
fn answer_event(request: &str, kind: daimon_engine_flag::EventKind, result: &str) -> String {
    format!("{request}:{}:{result}", kind.as_str())
}

pub(super) fn answer_new_engine_within(app: &App, patience: Patience) -> Result<()> {
    let flag = &app.shared.engine_flag;
    let mut waiting = Vec::new();
    for taken in flag.consultations()? {
        let of = &taken.obligation;
        let Some(caller) = super::telegram_ingress::conversation_key(of.requester.as_str()) else {
            continue;
        };
        // One request that cannot be read does not hold the others.
        let standing = flag.foreign(caller).and_then(|foreign| {
            Ok(if foreign {
                app.shared.store.new_engine_standing(&of.id, true)?
            } else {
                None
            })
        });
        let standing = match standing {
            Ok(Some(standing)) => standing,
            Ok(None) => continue,
            Err(error) => {
                flag.answers_missing();
                tracing::warn!(request = %of.id, "A request of the new core cannot be read: {error:#}");
                continue;
            }
        };
        let kept = answers_of(app, &taken, &standing).is_err();
        if !taken.ended {
            waiting.push((taken, standing, kept));
        }
    }
    let states = waiting.iter().map(|(taken, s, kept)| {
        let state = format!("{}:{:?}:{kept}", s.target.id, s.state);
        (taken.obligation.id.clone(), state)
    });
    let since = flag.waits_since(states.collect());
    for (taken, standing, kept) in waiting {
        let id = &taken.obligation.id;
        let seen = since.get(id).copied().unwrap_or_default();
        let Some((last, what, why)) = notice(flag, &taken, &standing, kept, seen, patience) else {
            continue;
        };
        let event = format!("{id}:gateway:{what}:{}", standing.target.id);
        if matches!(what, "unopened" | "stays") {
            let text = format!("[Gateway] The request is blocked. {why}");
            if let Err(error) = flag.tell_asked(&taken.obligation.executor, what, true, &text) {
                tracing::warn!(request = %id, "A notice to the new core waits: {error:#}");
            }
            continue;
        }
        let (kind, text) = if last {
            (
                daimon_engine_flag::EventKind::FinalUnconfirmed,
                format!("[Gateway] The request got no answer. {why}"),
            )
        } else {
            (
                daimon_engine_flag::EventKind::Progress,
                format!("[Gateway] The request waits. {why}"),
            )
        };
        if let Err(error) = flag.emit_notice(id, &event, kind, &text) {
            tracing::warn!(request = %id, "A notice to the new core waits: {error:#}");
        }
    }
    Ok(())
}

/// What the asker of an unanswered request is told now, if anything: whether
/// it is over, the notice's name and why. `kept`: it has an answer the ledger
/// did not take, so nothing says there is none. `seen`: how long this process
/// has seen it as it is.
fn notice(
    flag: &crate::engine_flag::EngineFlag,
    taken: &daimon_engine_flag::TakenConsultation,
    standing: &crate::store::NewEngineStanding,
    kept: bool,
    seen: std::time::Duration,
    patience: Patience,
) -> Option<(bool, &'static str, String)> {
    use crate::engine_flag::Handed;
    use crate::store::NewEngineState as State;
    if kept {
        return (seen >= patience.ended).then(|| {
            (
                false,
                "kept",
                "Its topic wrote an answer and this Gateway could not hand it over yet. It is \
                 kept and sent again by itself. Do not send the request again."
                    .to_string(),
            )
        });
    }
    let door = match flag.handed(&standing.target.id) {
        // Its answer comes from the new core's own event.
        Some(Handed::Accepted(_)) => return None,
        Some(Handed::Waiting(reason)) => Some(reason),
        None => None,
    };
    let queued =
        std::time::Duration::from_millis(crate::engine_flag::now().saturating_sub(taken.taken_at));
    let target = standing.target.target;
    let nobody = flag.nobody_answers(target).unwrap_or(false);
    if let (State::Queued, None, true) = (&standing.state, &door, nobody) {
        let said = |e: &String| e.contains(daimon_engine_flag::OPENER);
        return (seen >= patience.ended && !taken.events.iter().any(said)).then(|| {
            (
                false,
                "stays",
                "Nobody answers in that topic any more. Yours is not delivered: withdraw it."
                    .to_string(),
            )
        });
    }
    match (&standing.state, door) {
        (State::Decided(why), _) => Some((true, "decided", why.clone())),
        (State::Ended(why), _) if seen >= patience.ended => {
            let wrote = standing.results.last().map_or_else(String::new, |d| {
                format!(
                    "\n\nThe last it wrote, which it did not declare as the answer:\n{}",
                    d.body
                )
            });
            Some((true, "ended", format!("{why}{wrote}")))
        }
        (State::Queued, Some(reason)) if seen >= patience.ended => Some((
            false,
            "door",
            format!(
                "The entry of that topic does not take it yet ({reason}). It is kept and sent \
                 again by itself. Do not send it again."
            ),
        )),
        // Whoever opens it says the rest (`FlagStore::tell_asked`).
        (State::Queued, None) if flag.asleep(standing.target.target).unwrap_or(false) => {
            // After a restart of the host the opener starts some moments later.
            (seen >= patience.ended * 3).then(|| {
                (
                    false,
                    "unopened",
                    "That topic is not open yet, and nothing opens it now. Yours is kept, and \
                     given to it if it opens later: do not send it again. Withdraw it if it is \
                     not needed any more."
                        .to_string(),
                )
            })
        }
        // Seen here a while too: a restart sends again what a door had taken.
        (State::Queued, None) if queued >= patience.queued && seen >= patience.ended => Some((
            false,
            "queued",
            "It has not started: the topic is busy or its worker is not available. It is kept \
             and starts by itself. Do not send it again."
                .to_string(),
        )),
        _ => None,
    }
}

pub(super) fn returned(
    app: App,
    delivery: &crate::interaction::Delivery,
    human: i64,
) -> Result<()> {
    // The result is an event of the cross-session obligation, with the
    // disposition this helper declared; the requester's entry delivers it.
    if app.shared.engine_flag.enabled()
        && let Some(call) = app
            .shared
            .store
            .engine_flag_request_of(&delivery.request_id, &delivery.id)?
    {
        // One event per logical result (the native result id), classified
        // once by the native rule; a result that rule returns nothing for
        // (a declaration that does not cover the helper) emits nothing.
        let Some((kind, result)) = app.shared.store.engine_flag_result_kind(&delivery.id)? else {
            return Ok(());
        };
        let obligation = call.obligation(delivery.target, &call.target_instruction);
        let event = answer_event(&call.id, kind, &result);
        let parts = json!([{"delivery": delivery.id, "text": delivery.body}]);
        // The ledger knows of a withdrawal here before the event exists
        // (review r10): the new core never sees it open.
        let flag = &app.shared.engine_flag;
        let body = json!({"text": delivery.body, "parts": parts});
        let written = flag
            .register_obligation(&obligation)
            .and_then(|()| flag.reconcile_withdrawals(&app.shared.store))
            .and_then(|()| flag.emit_answer(&obligation, &event, kind, &body));
        if written.is_err() {
            flag.answers_missing();
        }
        return written;
    }
    let Some(config) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    let config = app.shared.store.interaction_profile(config)?;
    let returned =
        app.shared
            .store
            .interaction_session_return_scoped(&delivery.id, human, &config)?;
    if returned.is_some() {
        // A visible Codex handoff may have queued its result notices.
        let _ = super::topic_publications::recover_handoffs(app.shared.clone());
    }
    if let Some(i) = returned {
        tokio::spawn(async move {
            let _ = super::routing::dispatch(&app, &i.id, human).await;
        });
    }
    Ok(())
}
