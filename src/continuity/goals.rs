//! The goals a conversation of this engine has, and their clearing before its
//! move to the new core: no conversation moves with a goal. Read and cleared
//! through each goal's own route: this store's `gateway_goals`, and Codex's
//! app-server for a native one. A Claude session's native goal is read by its
//! adapter (`adapters/claude/goal-read.py`) and needs a turn to be cleared, so
//! it is never cleared here.
use super::{Args, Result, USAGE, build, conversations, open_read_only, store_path, store_tables};
use crate::codex::CodexRunner;
use anyhow::{Context, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};

fn wait<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(work))
}

pub(super) fn topic(args: &Args) -> Result<(i64, i64)> {
    let named = args.options.get("topic").context(USAGE)?;
    let (chat, thread) = named.split_once(':').context("--topic CHAT:THREAD")?;
    Ok((chat.parse()?, thread.parse()?))
}

pub(super) fn config(args: &Args) -> Result<crate::config::Config> {
    let path = args.options.get("config").context(USAGE)?;
    Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
}

/// `{gateway: its whole row | null, native: {harness, session} | null,
/// selected: the harness chosen for it, when it never ran a turn | null,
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
    let bundle = build(
        &conn,
        &tables,
        c,
        &files,
        false,
        &Value::Null,
        super::Media::default(),
    )?;
    let gateway = row(&conn, chat, thread)?;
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
        "selected": bundle["contract"]["native"]["recorded"]["selection_harness"],
        "sessions": claude_sessions(&conn, c.session)?}))
}

const ROW: &str = "json_object('human_id',human_id,'id',id,'objective',objective,'status',status,'parent_instruction',parent_instruction,
    'rounds',rounds,'last_instruction',last_instruction,'pending_dispatch',pending_dispatch,'detail',detail,'updated_at',updated_at)";

/// The Gateway's own goal, whole: what a move that fails puts back.
fn row(conn: &Connection, chat: i64, thread: i64) -> Result<Option<Value>> {
    let found: Option<String> = conn
        .query_row(
            &format!("SELECT {ROW} FROM gateway_goals WHERE chat_id=?1 AND thread_id=?2"),
            params![chat, thread],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.as_deref().map(serde_json::from_str).transpose()?)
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

pub(super) fn codex(config: &crate::config::Config) -> CodexRunner {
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
    let moving = || -> Result<String> {
        ledger
            .handover(&daimon_engine_flag::ConversationKey::topic(chat, thread))?
            .filter(|h| {
                h.to == daimon_engine_flag::Engine::New
                    && matches!(
                        h.step,
                        daimon_engine_flag::Step::AtRest | daimon_engine_flag::Step::WriterYielded
                    )
            })
            .map(|h| h.id)
            .context("a goal is cleared only while its conversation moves, at rest")
    };
    let id = moving()?;
    let before = read(args)?;
    if let Some(why) = before["unread"].as_str() {
        ensure!(before["native"]["harness"] == "claude", "not read: {why}");
    }
    let mut conn = Connection::open(store_path(args)?)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM gateway_goals WHERE chat_id=?1 AND thread_id=?2",
        params![chat, thread],
    )?;
    // What a round of it still had queued is not sent any more (`/goal clear`),
    // and `restore` knows by it that nobody took a goal in hand since.
    intend(&tx, chat, thread, &cleared_by(&id))?;
    tx.commit()?;
    // Its mark is there before the harness's own goal goes: cut from here on,
    // `restore` still knows that nobody else took it.
    moving()?;
    for (session, goal) in before["reads"].as_object().into_iter().flatten() {
        if !goal["goal"].is_null() {
            wait(codex(&settings).clear_goal(session))?;
        }
    }
    let after = read(args)?;
    let left = after["reads"]
        .as_object()
        .is_some_and(|r| r.values().any(|g| !g["goal"].is_null()));
    if left || !after["gateway"].is_null() {
        bail!("the goal is still there after its clear");
    }
    Ok(json!({"cleared": true, "reads": after["reads"]}))
}

/// The goal intent that the clear of this move leaves. A `/goal` of the person,
/// a session's, and a Stop each write their own over it.
fn cleared_by(id: &str) -> String {
    format!("move:{id}")
}

fn intend(tx: &Connection, chat: i64, thread: i64, intent: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![format!("goal_intent:{chat}:{thread}"), intent],
    )?;
    Ok(())
}

/// Puts back what [`clear`] took, for a move that ended without the flip, each
/// by its own route and as it was: a paused one is paused. `--from` is what
/// `goals` said before the clear. Only while nobody touched the goal since, no
/// Stop holds the conversation, and it is this engine's: else it refuses, and
/// what it found stays. What does not read back the same is taken off again.
/// One that was never cleared is found as it was, and that is well.
pub(super) fn restore(args: &Args) -> Result<Value> {
    let (chat, thread) = topic(args)?;
    let settings = config(args)?;
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(
        args.options.get("from").context(USAGE)?,
    )?)?;
    let intent = cleared_by(args.options.get("move").context(USAGE)?);
    let flag = settings
        .engine_flag
        .as_ref()
        .context("The profile has no [engine_flag]")?;
    let ledger = daimon_engine_flag::FlagStore::open(&flag.store)?;
    let key = daimon_engine_flag::ConversationKey::topic(chat, thread);
    let mut conn = Connection::open(store_path(args)?)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    // The Gateway's row is what it goes on with by itself: it comes last.
    let untouched = |conn: &Connection| -> Result<()> {
        ensure!(
            ledger.owner(&key)?.kept_by() == daimon_engine_flag::Engine::Old
                && ledger.handover(&key)?.is_none(),
            "its conversation is not this engine's, or moves"
        );
        ensure!(
            !crate::store::stop_fences(conn, chat, thread)?,
            "a Stop holds its conversation"
        );
        let now: Option<String> = conn
            .query_row(
                "SELECT value FROM bot_state WHERE key=?1",
                [format!("goal_intent:{chat}:{thread}")],
                |r| r.get(0),
            )
            .optional()?;
        ensure!(
            now.as_deref() == Some(&intent),
            "somebody took its goal in hand since the move, or it was never cleared"
        );
        Ok(())
    };
    let mut native = Vec::new();
    for (session, read) in saved["reads"].as_object().into_iter().flatten() {
        let goal = &read["goal"];
        if goal.is_null() {
            continue;
        }
        let runner = codex(&settings);
        if let Some(now) = wait(runner.get_goal(session))? {
            ensure!(same(&json!(now), goal), "it has another goal now");
            continue;
        }
        untouched(&conn)?;
        ensure!(
            goal["tokenBudget"].is_null() || goal["tokensUsed"] == 0,
            "part of its token budget is spent, and a new one would have all of it again"
        );
        let set = wait(runner.set_goal(
            session,
            json!({"objective": goal["objective"], "status": goal["status"], "tokenBudget": goal["tokenBudget"]}),
        ));
        let back = wait(runner.get_goal(session));
        if set.is_err() || !matches!(&back, Ok(Some(g)) if same(&json!(g), goal)) {
            wait(runner.clear_goal(session))?;
            bail!("its goal did not read back as it was, and is off");
        }
        native.push(session.clone());
    }
    let mine = &saved["gateway"];
    if !mine.is_null() && row(&conn, chat, thread)?.as_ref() != Some(mine) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let put = untouched(&tx).and_then(|()| {
            tx.execute(
                "INSERT INTO gateway_goals(chat_id,thread_id,human_id,id,objective,status,parent_instruction,rounds,last_instruction,pending_dispatch,detail,updated_at)
                 SELECT ?1,?2,j->>'human_id',j->>'id',j->>'objective',j->>'status',j->>'parent_instruction',j->>'rounds',j->>'last_instruction',
                        j->>'pending_dispatch',j->>'detail',j->>'updated_at' FROM (SELECT ?3 AS j)",
                params![chat, thread, mine.to_string()],
            )?;
            ensure!(row(&tx, chat, thread)?.as_ref() == Some(mine), "its goal did not read back as it was");
            Ok(())
        });
        if let Err(why) = put {
            drop(tx);
            // None or all: the person is told the text of both.
            for session in native {
                wait(codex(&settings).clear_goal(&session))?;
            }
            return Err(why);
        }
        tx.commit()?;
    }
    Ok(json!({"restored": true}))
}

fn same(now: &Value, then: &Value) -> bool {
    ["objective", "status", "tokenBudget"]
        .iter()
        .all(|k| now[*k] == then[*k])
}
