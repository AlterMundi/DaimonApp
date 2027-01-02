//! Owner-local integrating conversation. No second model/session writer.
use super::*;
use crate::interaction::{Instruction, TransportPhase as P, explicit_selector};

pub(super) fn profile(shared: &AppShared) -> Result<crate::interaction::InteractionConfig> {
    shared.store.interaction_profile(
        shared
            .config
            .interaction
            .as_ref()
            .context("Missing interaction profile")?,
    )
}
/// [`profile`] on the heap, for a function that reads it in many branches: its
/// several kilobytes otherwise take room in that frame once per branch.
#[inline(never)]
pub(super) fn boxed_profile(
    shared: &AppShared,
) -> Result<Box<crate::interaction::InteractionConfig>> {
    profile(shared).map(Box::new)
}

pub(super) fn enrolled(shared: &AppShared, key: SessionKey) -> bool {
    profile(shared).is_ok_and(|c| c.chat_id == key.chat_id && c.target(key.thread_id).is_some())
}

pub(super) fn instruction_available(shared: &AppShared, instruction: &Instruction) -> bool {
    enrolled(shared, instruction.target)
        || shared
            .store
            .conversation_pinned_instruction(instruction.human_id, &instruction.id)
            .unwrap_or(false)
}

/// Whether this Gateway itself sends on a `#Topic ...` typed in the app to the
/// general: it names one other conversation. It never waits in the general's
/// journal.
pub(super) fn picked_for_gateway(app: &App, key: SessionKey, text: &str) -> Result<bool> {
    let Some((name, _)) = explicit_selector(text) else {
        return Ok(false);
    };
    let Ok(cfg) = profile(&app.shared) else {
        return Ok(false);
    };
    Ok(key == cfg.entry() && matches!(cfg.resolve(name)[..], [topic] if topic != key))
}

pub(super) fn label(shared: &AppShared, key: SessionKey) -> String {
    let cfg = profile(shared).ok();
    let fallback = format!("t{}", key.thread_id);
    let name = cfg
        .as_ref()
        .and_then(|c| c.targets.iter().find(|t| t.topic_id == key.thread_id))
        .map(|t| t.name.clone())
        .unwrap_or_else(|| fallback.clone());
    if name == fallback
        && cfg.as_ref().is_some_and(|c| {
            c.chat_id == key.chat_id && shared.store.session_creator(key).ok() == Some(c.human_id)
        })
        && let Ok(Some(session)) = shared.store.get_session(key)
        && let Some(title) = session.session_title
        && !title.trim().is_empty()
        && title.len() <= 200
        && !title.chars().any(char::is_control)
    {
        return title.trim().to_owned();
    }
    name
}

/// Hands a session request to the conversation that serves it on the new
/// engine, through its local door (#1694). The instruction stays queued here:
/// one the door did not take is sent again by `resend_through_doors`, and its
/// result comes back as an event of the obligation ledger.
async fn hand_through_door(
    app: &App,
    i: &Instruction,
    door: &std::path::Path,
    obligation: &str,
    visible: bool,
    request: serde_json::Value,
) -> Result<()> {
    let store = &app.shared.store;
    let flag = &app.shared.engine_flag;
    // A Stop since the request was admitted withdraws it.
    if !flag.door_due(&i.id)
        || i.admission_epoch.as_deref() != Some(store.stop_admission_epoch(i.target)?.as_str())
    {
        return Ok(());
    }
    submit_through_door(app, i, door, obligation, visible, request).await
}

async fn submit_through_door(
    app: &App,
    i: &Instruction,
    door: &std::path::Path,
    obligation: &str,
    visible: bool,
    mut request: serde_json::Value,
) -> Result<()> {
    use crate::engine_flag::Handed;
    let store = &app.shared.store;
    let flag = &app.shared.engine_flag;
    let sent = async {
        request["to"] = serde_json::json!(crate::engine_flag::key(i.target).as_str());
        let parent = store
            .engine_flag_human_parent(obligation)?
            .context("The request stands on no human original of this Gateway")?;
        flag.bind_request(
            obligation,
            &daimon_engine_flag::request_content(
                request["text"].as_str().unwrap_or_default(),
                &parent,
                visible,
            ),
        )?;
        request["parent"] = parent;
        request["report_to_topic"] = serde_json::json!(visible);
        crate::engine_door::submit(door, &request).await
    }
    .await;
    match sent {
        Ok(original) => {
            flag.door_answered(&i.id, Handed::Accepted(original));
            Ok(())
        }
        Err(error) => {
            if flag.door_answered(&i.id, Handed::Waiting(format!("{error:#}"))) {
                tracing::warn!(instruction = %i.id, "Request to the new core kept, to send again: {error:#}");
            }
            Err(error)
        }
    }
}

/// The open requests a door has not taken yet: those it refused or missed,
/// and after a restart of this Gateway each one once more.
pub(super) async fn resend_through_doors(app: &App) {
    let flag = &app.shared.engine_flag;
    if !flag.has_doors() {
        return;
    }
    let Ok(open) = app.shared.store.engine_flag_open_requests(None) else {
        return;
    };
    for o in open {
        let Some(target) = super::telegram_ingress::conversation_key(o.executor.as_str()) else {
            continue;
        };
        if !matches!(flag.door(target), Ok(Some(_))) || !flag.door_due(&o.instruction) {
            continue;
        }
        if let Ok(Some(human)) = app
            .shared
            .store
            .engine_flag_instruction_human(&o.instruction)
        {
            // What waited for its topic to open, and this Gateway started again.
            let _ = app.shared.store.requeue_for_door(&o.instruction);
            // Its reason is recorded, and logged once.
            let _ = dispatch(app, &o.instruction, human).await;
        }
    }
}

/// A message that this Gateway took and did not hand over, because it stopped
/// or failed in between, is handed again after two minutes.
pub(super) async fn recover_stalled_queue(app: &App) {
    let stalled = match app.shared.store.interaction_stalled_queued(120) {
        Ok(stalled) => stalled,
        Err(error) => {
            tracing::warn!("What was handed to nobody yet is not read: {error:#}");
            return;
        }
    };
    for (id, human) in stalled {
        if let Err(error) = dispatch(app, &id, human).await {
            tracing::error!(instruction = %id, "Still handed to nobody: {error:#}");
        }
    }
}

pub(super) async fn dispatch(app: &App, id: &str, human: i64) -> Result<()> {
    let i = app
        .shared
        .store
        .interaction_instruction(id, human)?
        .context("Interaction input missing")?;
    if i.phase != P::Queued {
        return Ok(());
    }
    // Who asked, when a session did: the requesting session and its
    // request, so the entry attributes the words to that session
    // (review r6) and the obligation has one identity in the ledger, whose
    // events return to the requester through its owner (review r8).
    let request = app
        .shared
        .store
        .interaction_author(&i.id, i.human_id)
        .ok()
        .flatten()
        .filter(|a| a["kind"] == "session_request")
        .and_then(|a| {
            let caller = serde_json::from_value::<SessionKey>(a["session"].clone()).ok()?;
            let visible = a["report_to_topic"] == true;
            Some((caller, a["local_request"].as_str()?.to_string(), visible))
        });
    // Core rewrite entry (docs/core-rewrite-entry.md): a conversation of an
    // entry never receives an instruction that a human routed from another
    // topic: the entry has no path to answer at that origin, and an answer
    // anywhere else is the wrong destination. Nor, with no door and
    // `cross_engine` off, a session request. The instruction is cancelled
    // before it is journaled (its card shows it).
    let door = app.shared.engine_flag.door(i.target)?;
    // #1785: the human's message routed from DaimonApp (web or voice) is
    // journaled with its return address: the new core answers it in the app,
    // through this Gateway. Once journaled it is settled here (its journal
    // receipt kept), so no queue recovery admits it again; a crash before
    // that admits it again under the same key, which the flag and the core
    // refuse.
    let flag = &app.shared.engine_flag;
    let asleep = flag.asleep(i.target)?;
    if request.is_none() && flag.enabled() {
        let source = app.shared.store.interaction_source(&i.id, human)?;
        let of_app = source.channel == "conversation" && source.origin.message_id.is_none();
        // Whether the conversation they chose is still that one is decided here
        // once, before any admission. If it is proven that it is
        // not, the message goes to none, and its card shows it. If a Stop or a
        // maintenance holds it, or anything could not be read, it stays queued,
        // they are told, and it comes here again when that ends
        // (`release_waiting_choices`), unless they withdraw it. What the journal
        // already has goes on.
        let dedup = format!("instruction:{}", i.id);
        if of_app {
            use crate::store::ChoiceDecision as Choice;
            let given = || Ok(flag.admitted(&dedup)?.is_some());
            let store = &app.shared.store;
            match store.conversation_choice_decide(human, &i.id, i.target, &given)? {
                Choice::Goes => {}
                Choice::Settled(proof) => {
                    if let Some(proof) = proof {
                        tracing::info!(instruction = %i.id, "Message for a chosen conversation cancelled: {proof}");
                    }
                    return Ok(());
                }
                // Held where nobody answers any more, it would wait for nothing:
                // it is kept, and they are told so.
                Choice::Waits(None) if flag.nobody_answers(i.target)? => {}
                Choice::Waits(unread) => {
                    if let Some(error) = &unread {
                        tracing::warn!(instruction = %i.id, "Where a message goes is not known yet: {error:#}");
                    }
                    let at = SessionKey::new(source.origin.chat_id, Some(source.origin.thread_id));
                    super::new_core::say_waits(
                        app,
                        i.target,
                        &source.event_id,
                        at,
                        unread.is_none(),
                    );
                    return Ok(());
                }
            }
        }
        if of_app {
            let entry = SessionKey::new(source.origin.chat_id, Some(source.origin.thread_id));
            // Its files go with it, as with a message to the general.
            let (files, visual) = app
                .shared
                .store
                .interaction_captured_media(&i.id, i.human_id)?;
            let files = super::new_core::staged_files(app, &files, visual.as_ref())?;
            let client = app.shared.store.interaction_client_surface(&i.id, human)?;
            app.shared.engine_flag.admit(
                i.target,
                crate::engine_flag::EntryPoint::SessionRequest,
                crate::engine_flag::IngressKind::Return,
                &dedup,
                || {
                    serde_json::json!({
                        "instruction": i.id, "dedup": dedup, "text": i.text, "author": human,
                        "files": files, "client": client,
                        "return": super::new_core::web_return(entry, &source.event_id),
                    })
                },
            )?;
            app.shared
                .store
                .interaction_journaled_for_new_core(&i.id, human, &dedup)?;
            if asleep {
                super::new_core::say_asleep(app, i.target, &source.event_id, Some(entry));
            }
            return Ok(());
        }
    }
    if app.shared.engine_flag.foreign(i.target)?
        && (request.is_none() || (door.is_none() && !app.shared.engine_flag.cross_engine()))
    {
        tracing::info!(instruction = %i.id, "Routed instruction to a conversation of an entry cancelled before admission");
        app.shared
            .store
            .interaction_cancel_unsent(&i.id, i.human_id)?;
        return Ok(());
    }
    // A request its requester withdrew is never sent, a
    // released scheduled one included (review r11). By its id (review r12):
    // the ledger's withdrawal reaches this store's row, with no pass over
    // every open request.
    if let Some((caller, obligation, _)) = &request {
        if app.shared.engine_flag.withdrawn(obligation)? {
            app.shared
                .store
                .engine_flag_reconcile_requests(&[], std::slice::from_ref(obligation))?;
        }
        if !app.shared.store.engine_flag_request_open(obligation)? {
            return Ok(());
        }
        // A request of the new core (#1728) is ordered in the ledger
        // against its requester's Stop.
        if !app.shared.engine_flag.may_hand(*caller, obligation)? {
            return Ok(());
        }
    }
    // What a conversation asks of a topic that sleeps stays queued here, whoever
    // asked is told (`answer_new_engine`), and it is handed to the topic once it
    // opened.
    if asleep && request.is_some() {
        return Ok(());
    }
    // The text travels with the item: the entry serves it from the journal.
    let payload = || {
        let mut payload = serde_json::json!({
            "instruction": i.id, "dedup": format!("instruction:{}", i.id), "text": i.text,
        });
        if let Some((caller, obligation, _)) = &request {
            let title = app
                .shared
                .store
                .get_session(*caller)
                .ok()
                .flatten()
                .and_then(|s| s.session_title);
            payload["from"] = serde_json::json!(format!("{}:{}", caller.chat_id, caller.thread_id));
            payload["from_name"] = serde_json::json!(title);
            payload["obligation"] = serde_json::json!(obligation);
        }
        payload
    };
    if let (Some(door), Some((_, obligation, visible))) = (door, &request) {
        return hand_through_door(app, &i, &door, obligation, *visible, payload()).await;
    }
    app.shared.engine_flag.admit(
        i.target,
        crate::engine_flag::EntryPoint::SessionRequest,
        crate::engine_flag::IngressKind::Return,
        &format!("instruction:{}", i.id),
        payload,
    )
}
