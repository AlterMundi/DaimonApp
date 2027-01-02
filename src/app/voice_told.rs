//! Tell a conversation of the new core that a voice message for it, sent in the
//! app, could not be written down (#2187), or that its transcription never began
//! (#2193). The person sees that in the app; the daimon would not know that
//! anything was said.
//!
//! Nothing is kept for it: what is owed are such clips of the last `HOURS`
//! whose notice is not in the conversation's journal, read again in each pass of
//! the alert loop, so a crash after the clip was written loses none.
//!
//! It goes only where the clip was for when it was captured: what that was is
//! kept with the clip, and another place is never chosen later.
use super::*;
use serde_json::json;
use std::collections::BTreeSet;

/// Only a clip captured in the hours before a pass is told. They count back from
/// each pass, not from when this version was installed: its first pass also
/// tells the clips that failed or never began under the earlier one in that
/// time, and never an older one.
const HOURS: i64 = 24;

/// `gone`: the clips of the last pass whose destination is no more, each said
/// once in the log.
pub(super) fn run(app: &App, human: i64, gone: &mut BTreeSet<String>) -> Result<()> {
    let since = (Utc::now() - chrono::Duration::hours(HOURS)).to_rfc3339();
    let store = &app.shared.store;
    let clips = store.conversation_voice_unwritten(human, &since)?;
    gone.retain(|id| clips.iter().any(|(clip, _)| clip.id == *id));
    for (clip, at) in clips {
        if let Err(error) = tell(app, &clip, &at, gone) {
            tracing::warn!(input_id = clip.id, "A failed clip is not told: {error:#}");
        }
    }
    Ok(())
}

fn tell(
    app: &App,
    clip: &crate::store::ConversationInput,
    at: &str,
    gone: &mut BTreeSet<String>,
) -> Result<()> {
    use crate::engine_flag::{EntryPoint, IngressKind};
    let flag = &app.shared.engine_flag;
    let routed =
        (clip.reply.as_ref()).is_some_and(crate::store::ConversationReply::routes_by_gateway);
    let (to, session, retired) = if routed {
        let chosen = clip.focus.as_ref().context("It kept no destination")?;
        (chosen.target, chosen.session, chosen.retired)
    } else {
        (clip.entry, clip.session, false)
    };
    let dedup = format!("alert:voice_failure:{}", clip.id);
    if crate::client_surface::ClientSurface::is_deploy_canary(clip.client)
        || !super::new_core::owned_by_new(app, to)
        || flag.journal_applied(to, &dedup)?.is_some()
    {
        return Ok(());
    }
    let store = &app.shared.store;
    let began = clip.phase != "retained_unsent";
    let mut state = json!({});
    super::conversation_inputs::decorate_voice(app, clip, &Default::default(), &mut state)?;
    let why_not = if began {
        state["voice_again"]["why_not"].as_str()
    } else {
        store.conversation_voice_again_refusal(clip)?
    };
    let again = match why_not {
        Some("silence" | "live_voice") => return Ok(()),
        // The last three pass by themselves.
        None | Some("held" | "moving" | "owner_unreadable") => true,
        Some(_) => false,
    };
    if retired || !store.conversation_session_owned(clip.human, to, session)? {
        if gone.insert(clip.id.clone()) {
            tracing::warn!(
                input_id = clip.id,
                "A failed clip is not told: the conversation it was for is gone"
            );
        }
        return Ok(());
    }
    let kept = super::conversation_inputs::voice_original(app, &clip.id).is_file();
    let text = text(app, clip, at, began, kept, again);
    let route = flag.admit(
        to,
        EntryPoint::Alert,
        IngressKind::Return,
        &dedup,
        || json!({"module": "alerts", "kind": "voice_failure", "dedup": dedup, "text": text}),
    )?;
    // Not journaled: it just moved, and a later pass looks again.
    drop(flag.confirm_on_drop(route));
    Ok(())
}

fn text(
    app: &App,
    clip: &crate::store::ConversationInput,
    at: &str,
    began: bool,
    kept: bool,
    again: bool,
) -> String {
    let profile = app.shared.config.interaction.as_ref();
    let human = profile
        .and_then(|cfg| cfg.original_delivery.human_name.as_deref())
        .unwrap_or("your human");
    let client = clip
        .client
        .map_or_else(String::new, |client| format!(" from {}", client.label()));
    let at = crate::store::utc_minute(at);
    let kept = if kept { " Its sound is kept." } else { "" };
    let how = if began {
        "could not be written down and did not reach you"
    } else {
        "was not written down: its transcription never began, and it did not reach you"
    };
    let why = clip.voice_failure_cause.filter(|c| c.failed().not_started);
    let why = why.map_or_else(String::new, |cause| {
        let called = match cause.provider_called {
            Some(false) => "No provider was called",
            _ => "Whether a provider was called is not known",
        };
        let tries = cause.tries.unwrap_or(1);
        let tries = if tries == 1 { "once".into() } else { format!("{tries} times") };
        format!(
            " The command that writes it down could not begin on this host: what it needs \
             (a module, a program or its binding) is missing there. {called}; it was tried {tries}. \
             Every later voice message fails the same way until the host is repaired."
        )
    });
    let way = if again {
        "ask for it again in the app (\"Transcribe again\") or write it"
    } else {
        "record it again or write it"
    };
    format!(
        "[Gateway alert: voice message not received]\n\
         A voice message that {human} sent you at {at}{client} {how}. \
         What it says is not known.{kept}{why}\n\
         In the app {human} sees that it was not sent, and can {way}.\n\
         This is a notice of the system, not something {human} said."
    )
}
