//! The global Stop as a bounded transaction (docs/session-stop.md).
//!
//! A global Stop stops every owned conversation, holds for a fixed window and
//! then resumes by itself: the existing coordinator's resume continues the
//! work that was active, the heartbeat producers a Stop leaves on an earlier
//! admission epoch are re-armed, goal and quota recovery is woken, and the
//! result is verified. Anything short of a verified return is reverted: the
//! operation's fence is released (nothing is replayed), producers are re-armed
//! again and an alert is raised for the owner daimon. The human never has to
//! lift a global Stop for the system to work again.
//!
//! The transaction is retained in `bot_state` so a restart continues it: an
//! operation still holding resumes when its hold ends, and one that the
//! restart left unconfirmed is reverted.
use super::*;
use crate::store::StopOperation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The transaction's fixed windows.
#[derive(Clone, Copy, Debug)]
pub(super) struct Timing {
    /// Between the observed stop and the automatic resume.
    pub hold: Duration,
    /// How long the automatic resume may take to verify before it is reverted.
    pub verify: Duration,
}
/// The production windows: a five-minute hold, two minutes to verify.
pub(super) const PRODUCTION: Timing = Timing {
    hold: Duration::from_secs(300),
    verify: Duration::from_secs(120),
};
const SCHEMA: &str = "daimon-gateway.stop-transaction/v1";
/// Heartbeat producer states that do not observe anything.
const RETIRED: [&str; 2] = ["binding_retired", "purpose_retired"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Transaction {
    pub schema: String,
    pub operation: String,
    pub human: i64,
    /// `stopping`, `holding`, `resuming`, then `verified` or `reverted`.
    pub phase: String,
    pub hold_until_unix_ms: i64,
    /// Every heartbeat producer of this human and its state before the Stop.
    pub before: Vec<(i64, String)>,
    #[serde(default)]
    pub detail: Option<String>,
}

fn key(operation: &str) -> String {
    format!("stop_transaction:{operation}")
}

fn save(app: &App, transaction: &Transaction) -> Result<()> {
    app.shared.store.save_bot_state(
        &key(&transaction.operation),
        &serde_json::to_string(transaction)?,
    )
}

pub(crate) fn read(app: &App, operation: &str) -> Result<Option<Transaction>> {
    app.shared
        .store
        .bot_state_value(&key(operation))?
        .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
        .transpose()
}

/// Begin a global Stop as a transaction: what works is recorded before the
/// Stop moves the admission epoch, then a fresh operation is stopped, held,
/// resumed and verified. A repeated request returns the existing operation.
pub(super) fn start(
    app: &App,
    human: i64,
    nonce: &str,
    timing: Timing,
) -> Result<(StopOperation, bool)> {
    let before = app.shared.store.heartbeat_producer_states(human, false)?;
    let (op, fresh) = app.shared.store.stop_begin(human, nonce)?;
    if fresh {
        begin(app, &op, before, timing)?;
    }
    Ok((op, fresh))
}

fn begin(app: &App, op: &StopOperation, before: Vec<(i64, String)>, timing: Timing) -> Result<()> {
    let transaction = Transaction {
        schema: SCHEMA.into(),
        operation: op.id.clone(),
        human: op.human,
        phase: "stopping".into(),
        hold_until_unix_ms: 0,
        before,
        detail: None,
    };
    save(app, &transaction)?;
    let worker = app.clone();
    let operation = op.clone();
    tokio::spawn(async move {
        stopping::run_stop(worker.clone(), operation).await;
        run(worker, transaction, timing).await;
    });
    Ok(())
}

/// Continue every transaction a restart interrupted.
pub(super) async fn recover(app: App) -> Result<()> {
    for raw in app.shared.store.stop_transactions_open()? {
        let transaction: Transaction = serde_json::from_str(&raw)?;
        let worker = app.clone();
        tokio::spawn(async move {
            // The hold is already recorded; a restart never extends it.
            run(worker, transaction, PRODUCTION).await;
        });
    }
    Ok(())
}

async fn run(app: App, mut transaction: Transaction, timing: Timing) {
    if let Err(error) = advance(&app, &mut transaction, timing).await {
        revert(&app, &mut transaction, &format!("{error:#}")).await;
    }
}

async fn advance(app: &App, transaction: &mut Transaction, timing: Timing) -> Result<()> {
    let (human, id) = (transaction.human, transaction.operation.clone());
    if transaction.phase == "stopping" {
        let op = app.shared.store.stop_read(human, &id)?;
        anyhow::ensure!(
            op.phase == "stopped",
            "The Stop was not observed on every conversation (operation {})",
            op.phase
        );
        transaction.phase = "holding".into();
        transaction.hold_until_unix_ms =
            Utc::now().timestamp_millis() + i64::try_from(timing.hold.as_millis())?;
        save(app, transaction)?;
    }
    if transaction.phase == "holding" {
        let remaining = transaction.hold_until_unix_ms - Utc::now().timestamp_millis();
        if remaining > 0 {
            sleep(Duration::from_millis(remaining.unsigned_abs())).await;
        }
        transaction.phase = "resuming".into();
        save(app, transaction)?;
        stopping::resume(app, human, &id).await?;
    }
    anyhow::ensure!(
        transaction.phase == "resuming",
        "Unexpected transaction phase {}",
        transaction.phase
    );
    let deadline = Instant::now() + timing.verify;
    loop {
        let failures = verify(app, transaction)?;
        if failures.is_empty() {
            transaction.phase = "verified".into();
            transaction.detail = None;
            save(app, transaction)?;
            tracing::info!(operation = %id, "Global Stop resumed and verified by itself");
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("Resume did not verify: {}", failures.join("; "));
        }
        sleep(Duration::from_secs(1)).await;
    }
}

/// What still keeps the system from working as before the Stop. Re-arms the
/// heartbeat producers and wakes goal and quota recovery on every pass.
fn verify(app: &App, transaction: &Transaction) -> Result<Vec<String>> {
    let op = app
        .shared
        .store
        .stop_read(transaction.human, &transaction.operation)?;
    let mut failures = vec![];
    match op.phase.as_str() {
        "resumed" => {}
        "resuming" => failures.push("continuations are not all accepted yet".to_owned()),
        other => bail!("The operation ended {other} instead of resumed"),
    }
    for target in &op.targets {
        if app.shared.store.stop_fenced(target.key)? {
            failures.push(format!("topic {} is still held", target.key.thread_id));
        }
    }
    failures.extend(producers_back(app, transaction)?);
    app.shared.goal_recovery_wakeup.notify_one();
    Ok(failures)
}

/// Heartbeat producers that worked before the Stop and do not now, after
/// re-arming them on the current admission epoch.
fn producers_back(app: &App, transaction: &Transaction) -> Result<Vec<String>> {
    let after = app
        .shared
        .store
        .heartbeat_producer_states(transaction.human, true)?;
    Ok(transaction
        .before
        .iter()
        .filter(|(_, state)| !RETIRED.contains(&state.as_str()))
        .filter_map(|(session, _)| {
            let now = after
                .iter()
                .find(|(s, _)| s == session)
                .map(|(_, s)| s.as_str());
            (now.is_none_or(|state| RETIRED.contains(&state)))
                .then(|| format!("heartbeat producer {session} is {}", now.unwrap_or("gone")))
        })
        .collect())
}

/// Return to the state before the Stop as far as it can be without replaying
/// anything: release the fence, re-arm producers, wake recovery, and raise an
/// alert naming what could not be restored.
async fn revert(app: &App, transaction: &mut Transaction, reason: &str) {
    let released = release(app, transaction);
    let producers = producers_back(app, transaction).unwrap_or_else(|e| vec![e.to_string()]);
    app.shared.goal_recovery_wakeup.notify_one();
    let detail = format!(
        "{reason}. Reverted: the Stop's hold was {}; {}",
        match &released {
            Ok(()) => "released".to_owned(),
            Err(error) => format!("not released ({error:#})"),
        },
        if producers.is_empty() {
            "every heartbeat producer that worked before observes again".to_owned()
        } else {
            format!("still not restored: {}", producers.join("; "))
        }
    );
    tracing::error!(operation = %transaction.operation, detail, "Global Stop reverted");
    transaction.phase = "reverted".into();
    transaction.detail = Some(detail.clone());
    if let Err(error) = save(app, transaction) {
        tracing::error!(%error, "Global Stop revert record unavailable");
    }
    if let Some(settings) = app.shared.config.goal_recovery.alerts.as_ref()
        && settings.human_id == transaction.human
        && let Err(error) =
            app.shared
                .store
                .stop_transaction_alert(settings, &transaction.operation, &detail)
    {
        tracing::error!(%error, "Global Stop revert alert unavailable");
    }
}

fn release(app: &App, transaction: &Transaction) -> Result<()> {
    let mut op = app
        .shared
        .store
        .stop_read(transaction.human, &transaction.operation)?;
    if matches!(
        op.phase.as_str(),
        "resumed" | "resumed_with_failures" | "released" | "superseded"
    ) {
        return Ok(());
    }
    let previous = op.phase.clone();
    op.phase = "released".into();
    app.shared.store.stop_save(&op, &previous)?;
    stopping::wake_created_topic_inputs(app, &op);
    Ok(())
}

/// The transaction as `/stop status` shows it.
pub(super) fn status(app: &App, operation: &str) -> Value {
    match read(app, operation) {
        Ok(Some(t)) => {
            json!({"phase":t.phase,"hold_until_unix_ms":t.hold_until_unix_ms,"detail":t.detail})
        }
        _ => Value::Null,
    }
}
