//! The goals a conversation of this engine has, and their clearing before its
//! move to the new core: no conversation moves with a goal. Read and cleared
//! through each goal's own route: this store's `gateway_goals`, and Codex's
//! app-server for a native one. A Claude session's native goal is read by its
//! adapter (`adapters/claude/goal-read.py`) and needs a turn to be cleared, so
//! it is never cleared here.
use super::{Args, Result, USAGE, build, conversations, open_read_only, store_path, store_tables};
use crate::codex::CodexRunner;
use anyhow::{Context, bail, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};

fn wait<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(work))
}

fn topic(args: &Args) -> Result<(i64, i64)> {
    let named = args.options.get("topic").context(USAGE)?;
    let (chat, thread) = named.split_once(':').context("--topic CHAT:THREAD")?;
    Ok((chat.parse()?, thread.parse()?))
}

fn config(args: &Args) -> Result<crate::config::Config> {
    let path = args.options.get("config").context(USAGE)?;
    Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
}

/// `{gateway: {objective, status} | null, native: {harness, session} | null,
/// reads: {SESSION: {goal}}, unread: why | null}`. `reads` is what `export
/// --native-goals` takes. It holds the objectives: for the seed, never a log.
pub(super) fn read(args: &Args) -> Result<Value> {
    let (chat, thread) = topic(args)?;
    let store = store_path(args)?;
    let conn = open_read_only(&store)?;
    let tables = store_tables(&conn)?;
    let selected = conversations(&conn, Some(super::Selector::Topic { chat, thread }))?;
    let c = selected.first().context("no such conversation")?;
    let files = super::files_root_of(&store);
    let bundle = build(&conn, &tables, c, &files, false, &Value::Null, None)?;
    let gateway = conn
        .prepare("SELECT objective, status FROM gateway_goals WHERE chat_id=?1 AND thread_id=?2")?
        .query_map(params![chat, thread], |r| {
            Ok(json!({"objective": r.get::<_, String>(0)?, "status": r.get::<_, String>(1)?}))
        })?
        .next()
        .transpose()?;
    let effective = &bundle["contract"]["native"]["effective"];
    let session = effective["session"].as_str();
    let (mut reads, mut unread) = (json!({}), Value::Null);
    if let Some(session) = session {
        match effective["harness"].as_str() {
            Some("codex") => {
                let goal = wait(codex(&config(args)?).get_goal(session))?;
                reads[session] = json!({"goal": goal});
            }
            Some("claude") => unread = json!("read by the Claude adapter's goal-read.py"),
            None => unread = json!("the session does not say its harness"),
            // The other harnesses have no goal of their own: theirs is the Gateway's.
            Some(_) => reads[session] = json!({"goal": null}),
        }
    }
    Ok(json!({"gateway": gateway, "reads": reads, "unread": unread,
        "native": session.map(|s| json!({"harness": effective["harness"], "session": s})),
        "sessions": claude_sessions(&conn, c.session)?}))
}

/// Every Claude session it had, for the acceptance report.
fn claude_sessions(conn: &Connection, session: i64) -> Result<Vec<String>> {
    let mut found = conn.prepare(
        "SELECT DISTINCT native_thread_id FROM turns WHERE session_id=?1 AND execution_harness='claude'
           AND native_thread_id IS NOT NULL ORDER BY 1",
    )?;
    let rows = found.query_map([session], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn codex(config: &crate::config::Config) -> CodexRunner {
    CodexRunner::new(config.codex.binary.clone())
        .with_shared_app_server(config.codex.shared_app_server)
}

/// Clears both, then reads them again: `{cleared: true}` only when neither is
/// there any more. Only under the conversation's move, at rest: this engine
/// takes nothing of it then, so nobody sets one meanwhile.
pub(super) fn clear(args: &Args) -> Result<Value> {
    let (chat, thread) = topic(args)?;
    let settings = config(args)?;
    let flag = settings
        .engine_flag
        .as_ref()
        .context("The profile has no [engine_flag]")?;
    let ledger = daimon_engine_flag::FlagStore::open(&flag.store)?;
    let moving = || -> Result<()> {
        let h = ledger.handover(&daimon_engine_flag::ConversationKey::topic(chat, thread))?;
        ensure!(
            h.is_some_and(|h| h.to == daimon_engine_flag::Engine::New
                && matches!(
                    h.step,
                    daimon_engine_flag::Step::AtRest | daimon_engine_flag::Step::WriterYielded
                )),
            "a goal is cleared only while its conversation moves, at rest"
        );
        Ok(())
    };
    moving()?;
    let before = read(args)?;
    if let Some(why) = before["unread"].as_str() {
        ensure!(before["native"]["harness"] == "claude", "not read: {why}");
    }
    for (session, goal) in before["reads"].as_object().into_iter().flatten() {
        if !goal["goal"].is_null() {
            wait(codex(&settings).clear_goal(session))?;
        }
    }
    moving()?;
    let mut conn = Connection::open(store_path(args)?)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.execute(
        "DELETE FROM gateway_goals WHERE chat_id=?1 AND thread_id=?2",
        params![chat, thread],
    )? > 0
    {
        // What a round of it still had queued is not sent any more (`/goal clear`).
        tx.execute(
            "INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![
                format!("goal_intent:{chat}:{thread}"),
                uuid::Uuid::now_v7().to_string()
            ],
        )?;
    }
    tx.commit()?;
    let after = read(args)?;
    let left = after["reads"]
        .as_object()
        .is_some_and(|r| r.values().any(|g| !g["goal"].is_null()));
    if left || !after["gateway"].is_null() {
        bail!("the goal is still there after its clear");
    }
    Ok(json!({"cleared": true, "reads": after["reads"]}))
}
