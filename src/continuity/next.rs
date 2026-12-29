//! What would serve the next turn of a conversation of this engine: its harness
//! and its model, by the same functions that its turns use
//! (`store::next_harness_on`, `app::next_turn_on`, `CodexRunner::next_model`).
//! Read only: a move to the new core opens the conversation with it, and the
//! harness of its last turn may be another one.
use super::{Args, Result, goals, open_read_only, store_path};
use crate::models::SessionKey;
use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// `{harness, model: NAME | null, effort: NAME | null, temporary: the turns
/// left of a model chosen for some turns only | null, unread: why the model or
/// the effort is not known | null, seed: TEXT | null}`. A null model or effort
/// is the harness's own default, when `unread` is null too. `seed` is the history
/// that the next turn would carry to the harness it goes to, if one is staged:
/// words of the conversation, never for a log.
pub(super) fn read(args: &Args) -> Result<Value> {
    let (chat, thread) = goals::topic(args)?;
    let config = goals::config(args)?;
    let conn = open_read_only(&store_path(args)?)?;
    on(&conn, &config, SessionKey::new(chat, Some(thread)))
}

fn on(conn: &Connection, config: &crate::config::Config, key: SessionKey) -> Result<Value> {
    let profile = config
        .interaction
        .as_ref()
        .context("The profile has no [interaction]")?;
    let (session, model, effort): (i64, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT id, model, reasoning_effort FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .context("no such conversation")?;
    let (harness, worker) = crate::store::next_harness_on(conn, profile, key)?;
    let next = match worker {
        Some((engine, worker)) => crate::app::next_turn_on(conn, engine, worker, session)?,
        None => {
            let (model, effort) = goals::codex(config)
                .with_session_profiles(config.codex.session_profiles.clone())
                .next_model(key, model.as_deref(), effort)?;
            crate::app::NextModel {
                model,
                effort,
                ..Default::default()
            }
        }
    };
    let seed = match harness {
        crate::execution::Harness::Claude => {
            crate::store::staged_continuity_seed_on(conn, key, session)?
        }
        _ => None,
    };
    Ok(
        json!({"harness": harness.name(), "model": next.model, "effort": next.effort,
        "temporary": next.temporary, "unread": next.unread, "seed": seed}),
    )
}
