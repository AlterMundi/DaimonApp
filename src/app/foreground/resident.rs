//! The independently supervised transport for the existing foreground JSONL protocol.
use crate::interaction::ResidentWorkerConfig;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::mpsc,
};

const PROTOCOL: &str = "daimon.resident-worker/v1";
const BROKER_FRAME_BYTES: u64 = 529_408;
const ATTACH_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn verify_console_receipt_boundary(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    input_id: &str,
    native: &str,
) -> Result<bool> {
    use rusqlite::{Connection, OpenFlags};
    let path = config
        .state_root
        .join(attempt.simple().to_string())
        .join("journal.sqlite");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    // A controller reply is part of collecting the original, not a new
    // native submission. Retain its exact call/reply pair in the proof.
    let read_frames = |sql: &str| -> Result<Vec<Value>> {
        let mut query = db.prepare(sql)?;
        let rows = query.query_map([BROKER_FRAME_BYTES], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|row| Ok(serde_json::from_slice(&row?)?)).collect()
    };
    let input = read_frames(
        "SELECT CAST(frame AS BLOB) FROM input
        WHERE status='written' AND length(frame)<=?1 ORDER BY seq LIMIT 33",
    )?;
    let output = read_frames(
        "SELECT CAST(frame AS BLOB) FROM output
        WHERE length(frame)<=?1 ORDER BY seq LIMIT 33",
    )?;
    let complete_journal: bool = db.query_row(
        "SELECT (SELECT count(*) FROM input)=?1
             AND (SELECT count(*) FROM output)=?2
             AND (SELECT count(*) FROM terminal)=1",
        (input.len(), output.len()),
        |row| row.get(0),
    )?;
    ensure!(complete_journal, "Incomplete console collector journal");
    let closed: String = db.query_row("SELECT status FROM terminal", [], |row| row.get(0))?;
    ensure!(
        matches!(closed.as_str(), "exited" | "explicit_abort")
            && console_terminal_frames(&input, &output, input_id, &attempt.to_string(), native),
        "Terminal recovery requires one committed original and a retired collector"
    );
    Ok(closed == "explicit_abort")
}

fn console_terminal_frames(
    input: &[Value],
    output: &[Value],
    original: &str,
    attempt: &str,
    native: &str,
) -> bool {
    let ([start, decision, replies @ ..], [prepared, events @ ..]) = (input, output) else {
        return false;
    };
    if input.len() > 32
        || output.len() > 32
        || input.iter().chain(output).any(|frame| {
            frame["schema"] != "daimon-gateway.claude-turn/v2"
                || frame["inputId"] != original
                || frame["sessionId"] != attempt
        })
        || start["type"] != "start"
        || decision["type"] != "submission_decision"
        || decision["committed"] != true
        || prepared["type"] != "prepare_submission"
        || prepared["nativeSessionId"] != native
    {
        return false;
    }
    let mut calls = Vec::new();
    let mut ready = false;
    let mut accepted = false;
    for (index, frame) in events.iter().enumerate() {
        match frame["type"].as_str() {
            Some("steer_ready") if !ready => ready = true,
            Some("input_accepted") if !accepted && frame["nativeSessionId"] == native => {
                accepted = true;
            }
            Some("controller_call") if frame["nativeSessionId"] == native => {
                let Some(id) = frame["callId"].as_u64().filter(|id| *id > 0) else {
                    return false;
                };
                if calls.last().is_some_and(|previous| *previous >= id) {
                    return false;
                }
                calls.push(id);
            }
            Some("outcome")
                if index + 1 == events.len()
                    && frame["outcome"]["phase"] == "uncertain"
                    && frame["outcome"]["sessionId"] == native
                    && frame["outcome"]["steerSubmitted"]
                        .as_array()
                        .is_some_and(Vec::is_empty) => {}
            _ => return false,
        }
    }
    replies.len() == calls.len()
        && replies.iter().zip(calls).all(|(reply, call)| {
            reply["type"] == "controller_reply" && reply["callId"].as_u64() == Some(call)
        })
}

/// Recover a single correction absorbed by a console command after its collector closed.
pub(super) fn verify_late_command_correction(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    correction: &str,
    native: &str,
) -> Result<()> {
    use rusqlite::{Connection, OpenFlags};
    let db = Connection::open_with_flags(
        config
            .state_root
            .join(attempt.simple().to_string())
            .join("journal.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let frames = |sql: &str| -> Result<Vec<Value>> {
        let mut query = db.prepare(sql)?;
        let rows = query.query_map([BROKER_FRAME_BYTES], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|row| Ok(serde_json::from_slice(&row?)?)).collect()
    };
    let input = frames(
        "SELECT CAST(frame AS BLOB) FROM input WHERE status='written' AND length(frame)<=?1 ORDER BY seq LIMIT 4",
    )?;
    let output = frames(
        "SELECT CAST(frame AS BLOB) FROM output WHERE length(frame)<=?1 ORDER BY seq LIMIT 4",
    )?;
    let terminal: bool = db.query_row(
        "SELECT (SELECT count(*) FROM input)=3 AND (SELECT count(*) FROM output)=3
            AND count(*)=1 AND min(status)='exited' AND min(code)=0 FROM terminal",
        [],
        |row| row.get(0),
    )?;
    let attempt = attempt.to_string();
    ensure!(
        terminal
            && input.len() == 3
            && output.len() == 3
            && input
                .iter()
                .chain(&output)
                .all(|frame| frame["schema"] == "daimon-gateway.claude-turn/v2"
                    && frame["inputId"] == root
                    && frame["sessionId"] == attempt)
            && input[0]["type"] == "start"
            && input[0]["nativeGoalCommand"] == true
            && input[1]["type"] == "submission_decision"
            && input[1]["committed"] == true
            && input[1]["steering"] == true
            && input[2]["type"] == "steer"
            && input[2]["id"] == correction
            && output[0]["type"] == "prepare_submission"
            && output[0]["nativeSessionId"] == native
            && output[1]["type"] == "steer_ready"
            && output[2]["type"] == "outcome"
            && output[2]["outcome"]["phase"] == "completed"
            && output[2]["outcome"]["sessionId"] == native
            && output[2]["outcome"]["steerSubmitted"] == json!([correction]),
        "Broker does not prove the exact retired command and its only correction"
    );
    Ok(())
}

/// The resident console never writes an original before a committed decision.
pub(super) fn verify_console_draft_not_submitted(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    original: &str,
    native: &str,
) -> Result<()> {
    let (input, output) = retired_console_frames(config, attempt, original)?;
    let ([start, decision], [prepared, result]) = (input.as_slice(), output.as_slice()) else {
        anyhow::bail!("Console draft attempt includes other activity");
    };
    ensure!(
        start["type"] == "start"
            && start["humanOriginal"] == true
            && start["nativeGoalCommand"] != true
            && start["resume"]["sessionId"] == native
            && start["resume"]["scope"].is_string()
            && decision["type"] == "submission_decision"
            && decision["committed"] == true
            && prepared["type"] == "prepare_submission"
            && prepared["nativeSessionId"] == native
            && result["type"] == "outcome"
            && result["outcome"]
                == json!({
                    "phase":"uncertain","sessionId":native,
                    "reason":"console_draft_unconfirmed","steerSubmitted":[]
                }),
        "Console receipt does not prove the draft was held before Enter"
    );
    Ok(())
}

/// The resident console never writes an original before a committed decision.
pub(super) fn verify_unreleased_console_original(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    original: &str,
    native: &str,
) -> Result<()> {
    use rusqlite::{Connection, OpenFlags};
    let db = Connection::open_with_flags(
        config
            .state_root
            .join(attempt.simple().to_string())
            .join("journal.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let (start, prepared): (String, String) = db
        .query_row(
            "SELECT CAST(i.frame AS TEXT),CAST(o.frame AS TEXT) FROM input i,output o
         WHERE i.seq=1 AND i.status='written' AND o.seq=1
           AND length(i.frame)<=?1 AND length(o.frame)<=?1
           AND (SELECT count(*) FROM input)=1 AND (SELECT count(*) FROM output)=1
           AND (SELECT count(*) FROM terminal)=1
           AND EXISTS(SELECT 1 FROM terminal WHERE status='exited' AND code<>0)",
            [BROKER_FRAME_BYTES],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .context("No terminal, unreleased console receipt")?;
    let start: Value = serde_json::from_str(&start)?;
    let prepared: Value = serde_json::from_str(&prepared)?;
    let attempt = attempt.to_string();
    ensure!(
        start["type"] == "start"
            && prepared["type"] == "prepare_submission"
            && prepared["nativeSessionId"] == native
            && [start, prepared]
                .iter()
                .all(|frame| frame["schema"] == "daimon-gateway.claude-turn/v2"
                    && frame["inputId"] == original
                    && frame["sessionId"] == attempt),
        "Console receipt coordinates changed"
    );
    Ok(())
}

/// A retired worker reported completion for an earlier reply while its final
/// accepted correction lacked a result. Keep the correction accepted.
pub(super) fn verify_unanswered_console_correction(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    correction: &str,
    native: &str,
) -> Result<()> {
    let (written, observed) = retired_console_frames(config, attempt, root)?;
    ensure!(
        written[0]["type"] == "start"
            && written[1]["type"] == "submission_decision"
            && written[1]["committed"] == true
            && observed[0]["type"] == "prepare_submission"
            && observed[0]["nativeSessionId"] == native,
        "Console preparation or native binding changed"
    );
    ensure!(
        written[2..]
            .iter()
            .all(|frame| matches!(frame["type"].as_str(), Some("steer" | "controller_reply"))),
        "Console attempt contains additional controls"
    );
    let steers = written[2..]
        .iter()
        .filter(|frame| frame["type"] == "steer")
        .map(|frame| {
            frame["id"]
                .as_str()
                .context("Missing console correction ID")
        })
        .collect::<Result<Vec<_>>>()?;
    let ids = |kind| -> Result<Vec<&str>> {
        observed
            .iter()
            .filter(|frame| frame["type"] == kind)
            .map(|frame| {
                frame["ids"]
                    .as_array()
                    .context("Malformed console correction receipt")
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .map(|id| id.as_str().context("Invalid console correction receipt"))
            .collect()
    };
    let terminal = observed.last().context("No terminal collector outcome")?;
    let accepted = ids("steer_accepted")?;
    let answered = ids("steer_result")?;
    ensure!(
        steers
            .split_last()
            .is_some_and(|(last, earlier)| *last == correction && earlier == answered)
            && accepted == steers
            && terminal["type"] == "outcome"
            && terminal["outcome"]["phase"] == "completed"
            && terminal["outcome"]["sessionId"] == native
            && terminal["outcome"]["steerSubmitted"] == json!(steers),
        "Console journal does not isolate one last accepted, unanswered correction"
    );
    Ok(())
}

fn retired_console_frames(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let directory = config.state_root.join(attempt.simple().to_string());
    ensure!(
        directory.join("released").is_file(),
        "Console worker has not been released"
    );
    closed_console_frames(config, attempt, root)
}

fn closed_console_frames(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
) -> Result<(Vec<Value>, Vec<Value>)> {
    use rusqlite::{Connection, OpenFlags};
    let directory = config.state_root.join(attempt.simple().to_string());
    let db = Connection::open_with_flags(
        directory.join("journal.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let exited: bool = db.query_row(
        "SELECT count(*)=1 AND min(status)='exited' AND min(code)=0
            AND (SELECT count(*)=max(seq) FROM input)
            AND (SELECT count(*)=max(seq) FROM output) FROM terminal",
        [],
        |r| r.get(0),
    )?;
    ensure!(exited, "Console worker did not exit cleanly");
    let mut input =
        db.prepare("SELECT CAST(frame AS BLOB),status FROM input ORDER BY seq LIMIT 129")?;
    let mut written = Vec::new();
    for row in input.query_map([], |r| {
        Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))
    })? {
        let (bytes, state) = row?;
        ensure!(
            state == "written" && bytes.len() <= BROKER_FRAME_BYTES as usize,
            "Unconfirmed console input write"
        );
        written.push(serde_json::from_slice::<Value>(&bytes)?);
    }
    let mut output = db.prepare("SELECT CAST(frame AS BLOB) FROM output ORDER BY seq LIMIT 129")?;
    let mut observed = Vec::new();
    for row in output.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
        let bytes = row?;
        ensure!(
            bytes.len() <= BROKER_FRAME_BYTES as usize,
            "Oversized console receipt"
        );
        observed.push(serde_json::from_slice::<Value>(&bytes)?);
    }
    let attempt = attempt.to_string();
    ensure!(
        written.len() < 129
            && observed.len() < 129
            && written.len() >= 2
            && !observed.is_empty()
            && written
                .iter()
                .chain(&observed)
                .all(|frame| frame["schema"] == "daimon-gateway.claude-turn/v2"
                    && frame["inputId"] == root
                    && frame["sessionId"] == attempt),
        "Console attempt coordinates changed"
    );
    Ok((written, observed))
}

pub(super) fn completed_console_outcome(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    native: &str,
) -> Result<Value> {
    let (input, output) = closed_console_frames(config, attempt, root)?;
    let mut outcome = completed_console_frames(&input, &output, native)?;
    outcome["residentAttempt"] = json!(attempt);
    outcome["residentSchema"] = json!("daimon-gateway.claude-turn/v2");
    outcome["residentOutputCursor"] = json!(output.len());
    Ok(outcome)
}

fn completed_console_frames(input: &[Value], output: &[Value], native: &str) -> Result<Value> {
    let [start, decision, writes @ ..] = input else {
        anyhow::bail!("Console original was not committed");
    };
    let [prepared, events @ .., terminal] = output else {
        anyhow::bail!("Console outcome was not retained");
    };
    let mut outcome = terminal["outcome"].clone();
    ensure!(
        start["type"] == "start"
            && start["resume"]["sessionId"] == native
            && decision["type"] == "submission_decision"
            && decision["committed"] == true
            && prepared["type"] == "prepare_submission"
            && prepared["nativeSessionId"] == native
            && terminal["type"] == "outcome"
            && outcome["phase"] == "completed"
            && super::submitted_worker_outcome_matches(
                crate::interaction::ForegroundEngine::Claude,
                Some(native),
                None,
                false,
                false,
                &outcome
            )
            && outcome.get("steerResults").is_none(),
        "Console outcome does not match the committed original"
    );
    let mut submitted = Vec::new();
    let mut replies = Vec::new();
    for frame in writes {
        match frame["type"].as_str() {
            Some("steer") => {
                let id = frame["id"].as_str().context("Missing steer ID")?;
                ensure!(!submitted.contains(&id), "Duplicate steer");
                submitted.push(id);
            }
            Some("controller_reply") => replies.push(&frame["callId"]),
            _ => anyhow::bail!("Unrecognized console write"),
        }
    }
    let mut accepted = std::collections::HashSet::new();
    let mut calls = Vec::new();
    let mut results = Vec::new();
    let mut original_accepted = false;
    for frame in events {
        match frame["type"].as_str() {
            Some("steer_ready") => {}
            Some("input_accepted") if !original_accepted && frame["nativeSessionId"] == native => {
                original_accepted = true;
            }
            Some("controller_call") if frame["nativeSessionId"] == native => {
                ensure!(
                    frame["callId"].as_u64() == Some(calls.len() as u64 + 1),
                    "Unexpected controller call"
                );
                calls.push(&frame["callId"]);
            }
            Some("steer_accepted") => {
                for id in frame["ids"].as_array().context("Missing accepted steers")? {
                    let id = id.as_str().context("Missing accepted steer ID")?;
                    ensure!(
                        submitted.contains(&id) && accepted.insert(id.to_owned()),
                        "Unmatched steer receipt"
                    );
                }
            }
            Some("steer_result") => results.push(json!({"ids":frame["ids"],"text":frame["text"]})),
            _ => anyhow::bail!("Unrecognized console event"),
        }
    }
    ensure!(
        original_accepted
            && calls == replies
            && (outcome["steerSubmitted"] == json!(submitted)
                || (submitted.is_empty() && outcome["steerSubmitted"].is_null()))
            && accepted.len() == submitted.len()
            && results
                .iter()
                .filter_map(|result| result["ids"].as_array())
                .map(Vec::len)
                .sum::<usize>()
                == submitted.len()
            && results.iter().all(|result| result["ids"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty())
                && (result["text"].is_null()
                    || result["text"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty() && text.len() <= 65536))),
        "Incomplete console acceptance or controller receipts"
    );
    super::validate_steer_outcome(
        crate::execution::Harness::Claude,
        submitted.len(),
        |id| submitted.contains(&id),
        &outcome,
        &results,
        &accepted,
    )?;
    outcome["steerSubmitted"] = json!(submitted);
    outcome["steerResults"] = json!(results);
    outcome["residentPreparedScope"] = json!(
        prepared["sessionScope"]
            .as_str()
            .context("Missing prepared scope")?
    );
    Ok(outcome)
}

#[cfg(test)]
#[test]
fn completed_console_recovers_two_steers_without_replaying_any_write() {
    let input = [
        json!({"type":"start","resume":{"sessionId":"native","scope":"previous"}}),
        json!({"type":"submission_decision","committed":true}),
        json!({"type":"steer","id":"first"}),
        json!({"type":"controller_reply","callId":1}),
        json!({"type":"steer","id":"second"}),
    ];
    let mut output = [
        json!({"type":"prepare_submission","nativeSessionId":"native","sessionScope":"current"}),
        json!({"type":"steer_ready"}),
        json!({"type":"input_accepted","nativeSessionId":"native"}),
        json!({"type":"steer_accepted","ids":["first"]}),
        json!({"type":"controller_call","callId":1,"nativeSessionId":"native"}),
        json!({"type":"steer_accepted","ids":["second"]}),
        json!({"type":"steer_result","ids":["first","second"],"text":null}),
        json!({"type":"outcome","outcome":{"sessionId":"native","phase":"completed","text":"Reply","steerSubmitted":["first","second"]}}),
    ];
    let outcome = completed_console_frames(&input, &output, "native").unwrap();
    assert_eq!(outcome["text"], "Reply");
    assert_eq!(outcome["residentPreparedScope"], "current");
    assert_eq!(
        outcome["steerResults"][0]["ids"],
        json!(["first", "second"])
    );
    assert!(completed_console_frames(&input, &output, "another").is_err());
    output[4]["callId"] = json!(2);
    assert!(completed_console_frames(&input, &output, "native").is_err());
    output[4]["callId"] = json!(1);
    output[6]["ids"] = json!(["first", "first"]);
    assert!(completed_console_frames(&input, &output, "native").is_err());
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct InterruptedConsoleSteers {
    pub(super) accepted: Vec<uuid::Uuid>,
    pub(super) uncertain: Vec<uuid::Uuid>,
    pub(super) stop: Option<uuid::Uuid>,
}

/// A clean collector exit proves the interrupt boundary. It cannot settle a
/// correction whose paste had no native acknowledgment.
pub(super) fn verify_interrupted_console(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    native: &str,
) -> Result<InterruptedConsoleSteers> {
    let (input, output) = retired_console_frames(config, attempt, root)?;
    interrupted_console_steers(&input, &output, native)
}

fn interrupted_console_steers(
    input: &[Value],
    output: &[Value],
    native: &str,
) -> Result<InterruptedConsoleSteers> {
    let terminal = output.last().context("No terminal collector outcome")?;
    ensure!(
        input.len() >= 4
            && input[0]["type"] == "start"
            && input[1]["type"] == "submission_decision"
            && input[1]["committed"] == true
            && input[1]["targetedInterrupt"] == true
            && input[1]["steering"] == true
            && input
                .last()
                .is_some_and(|frame| frame["type"] == "interrupt")
            && output[0]["type"] == "prepare_submission"
            && output[0]["nativeSessionId"] == native
            && output
                .iter()
                .filter(|frame| frame["type"] == "input_accepted")
                .map(|frame| &frame["nativeSessionId"])
                .eq([&json!(native)])
            && terminal["type"] == "outcome"
            && terminal["outcome"]["sessionId"] == native
            && terminal["outcome"]["phase"] == "uncertain"
            && terminal["outcome"]["reason"] == "console_interrupted_with_corrections",
        "No confirmed interruption for this console session"
    );
    let mut submitted = Vec::new();
    for frame in &input[2..input.len() - 1] {
        match frame["type"].as_str() {
            Some("controller_reply") => {}
            Some("steer") => submitted.push(frame["id"].as_str().context("Missing correction ID")?),
            _ => anyhow::bail!("Unexpected input during console interruption"),
        }
    }
    let mut accepted = Vec::new();
    let mut stop = None;
    for frame in &output[1..output.len() - 1] {
        match frame["type"].as_str() {
            Some(
                "input_accepted"
                | "steer_ready"
                | "controller_call"
                | "session_usage"
                | "activity"
                | "progress"
                | "checkpoint"
                | "steer_tool_decision",
            ) => {}
            Some("steer_accepted") => {
                for id in frame["ids"]
                    .as_array()
                    .context("Invalid correction receipt")?
                {
                    accepted.push(id.as_str().context("Missing correction receipt ID")?);
                }
            }
            Some("steer_stop") => {
                let (id, _) = super::steer_stop(frame).context("Invalid console stop order")?;
                ensure!(stop.replace(id).is_none(), "Duplicate console stop order");
            }
            _ => anyhow::bail!("Unexpected output during console interruption"),
        }
    }
    let attempted = terminal["outcome"]["steerSubmitted"]
        .as_array()
        .context("Missing interrupted correction accounting")?
        .iter()
        .map(|id| id.as_str().context("Invalid interrupted correction ID"))
        .collect::<Result<Vec<_>>>()?;
    if let Some(stop) = stop {
        ensure!(
            submitted.contains(&stop) && !attempted.contains(&stop),
            "Stop order was not withdrawn before the native paste"
        );
    }
    ensure!(
        !accepted.is_empty()
            && submitted
                .iter()
                .copied()
                .filter(|id| attempted.contains(id))
                .eq(attempted.iter().copied())
            && attempted
                .iter()
                .copied()
                .filter(|id| accepted.contains(id))
                .eq(accepted.iter().copied()),
        "Console correction accounting differs from the interrupt journal"
    );
    let unique: std::collections::HashSet<_> = submitted.iter().collect();
    ensure!(
        unique.len() == submitted.len(),
        "Duplicate correction receipts"
    );
    for id in &submitted {
        uuid::Uuid::parse_str(id)?;
    }
    let uncertain = attempted
        .iter()
        .filter(|id| !accepted.contains(id))
        .map(|id| uuid::Uuid::parse_str(id))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let accepted = accepted
        .into_iter()
        .map(uuid::Uuid::parse_str)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(InterruptedConsoleSteers {
        accepted,
        uncertain,
        stop: stop.map(uuid::Uuid::parse_str).transpose()?,
    })
}

/// A targeted abort after the submission decision does not settle the
/// original. It does prove the collector ended without any correction writes.
pub(super) fn verify_aborted_claude_collector(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    native: &str,
    scope: &str,
) -> Result<()> {
    use rusqlite::{Connection, OpenFlags};
    let db = Connection::open_with_flags(
        config
            .state_root
            .join(attempt.simple().to_string())
            .join("journal.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let read = |sql: &str| -> Result<Vec<Value>> {
        let mut stmt = db.prepare(sql)?;
        let rows = stmt.query_map([BROKER_FRAME_BYTES], |r| r.get::<_, Vec<u8>>(0))?;
        rows.map(|row| Ok(serde_json::from_slice(&row?)?)).collect()
    };
    let input = read(
        "SELECT CAST(frame AS BLOB) FROM input
        WHERE status='written' AND length(frame)<=?1 ORDER BY seq LIMIT 4",
    )?;
    let output = read(
        "SELECT CAST(frame AS BLOB) FROM output
        WHERE length(frame)<=?1 ORDER BY seq LIMIT 2",
    )?;
    let retired: bool = db.query_row(
        "SELECT (SELECT count(*) FROM input)=3 AND (SELECT count(*) FROM output)=1
             AND (SELECT count(*) FROM terminal)=1
             AND EXISTS(SELECT 1 FROM terminal WHERE status='explicit_abort' AND code=-9)",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        retired,
        "No exact targeted abort for the retired Claude collector"
    );
    let ([start, decision, interrupt], [prepared]) = (input.as_slice(), output.as_slice()) else {
        anyhow::bail!("The retired collector has missing or additional frames");
    };
    let attempt = attempt.to_string();
    ensure!(
        input
            .iter()
            .chain(&output)
            .all(|frame| frame["schema"] == "daimon-gateway.claude-turn/v2"
                && frame["inputId"] == root
                && frame["sessionId"] == attempt)
            && start["type"] == "start"
            && start["resume"] == json!({"sessionId":native,"scope":scope})
            && decision["type"] == "submission_decision"
            && decision["committed"] == true
            && decision["observeAcceptance"] == true
            && decision["targetedInterrupt"] == true
            && interrupt["type"] == "interrupt"
            && prepared["type"] == "prepare_submission"
            && prepared["nativeSessionId"] == native
            && prepared["sessionScope"] == scope
            && prepared["targetedInterrupt"] == true,
        "The aborted collector does not match the existing native session"
    );
    Ok(())
}

/// A writer whose broker recorded its terminal state can no longer write to
/// the native session once its service unit is gone as well (the unit uses
/// `KillMode=control-group`). Every frame must belong to this original and
/// its pinned native session. The original's own effect stays uncertain: this
/// proof only lets a later, distinct, known-unsent original resume the session.
/// `broker_gone`: the caller found nothing answering the broker's socket, so a
/// journal without a terminal row (a host reboot took the broker) is accepted.
pub(super) fn verify_terminated_claude_writer(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    native: &str,
    scope: &str,
    accepted: bool,
    broker_gone: bool,
) -> Result<()> {
    use rusqlite::{Connection, OpenFlags};
    const FRAMES: usize = 1025;
    let db = Connection::open_with_flags(
        config
            .state_root
            .join(attempt.simple().to_string())
            .join("journal.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let terminal: i64 = db.query_row("SELECT count(*) FROM terminal", [], |r| r.get(0))?;
    ensure!(
        terminal == 1 || (broker_gone && terminal == 0),
        "The Claude writer has no terminal receipt"
    );
    let read = |sql: &str| -> Result<Vec<Value>> {
        let mut stmt = db.prepare(sql)?;
        let rows = stmt.query_map([BROKER_FRAME_BYTES], |r| r.get::<_, Vec<u8>>(0))?;
        rows.map(|row| Ok(serde_json::from_slice(&row?)?)).collect()
    };
    let input = read(&format!(
        "SELECT CAST(frame AS BLOB) FROM input WHERE length(frame)<=?1 ORDER BY seq LIMIT {FRAMES}"
    ))?;
    let output = read(&format!(
        "SELECT CAST(frame AS BLOB) FROM output WHERE length(frame)<=?1 ORDER BY seq LIMIT {FRAMES}"
    ))?;
    let complete: bool = db.query_row(
        "SELECT (SELECT count(*) FROM input)=?1 AND (SELECT count(*) FROM output)=?2",
        [input.len() as i64, output.len() as i64],
        |r| r.get(0),
    )?;
    ensure!(
        complete && input.len() < FRAMES && output.len() < FRAMES,
        "The Claude writer journal is incomplete or oversized"
    );
    let attempt = attempt.to_string();
    ensure!(
        input.iter().chain(&output).all(|frame| {
            frame["schema"] == "daimon-gateway.claude-turn/v2"
                && frame["inputId"] == root
                && frame["sessionId"] == attempt
                && frame
                    .get("nativeSessionId")
                    .is_none_or(|session| session == native)
        }),
        "The Claude writer journal belongs to another original or session"
    );
    let Some(start) = input.first() else {
        anyhow::bail!("The Claude writer never started");
    };
    // A turn writes to the session it resumed or to the one it created; a
    // created one exists only once Claude took the original.
    let created = accepted
        && start["resume"].is_null()
        && start["freshNativeSessionId"] == native
        && output.first().is_some_and(|prepared| {
            prepared["type"] == "prepare_submission"
                && prepared["nativeSessionId"] == native
                && prepared["sessionScope"] == scope
        });
    ensure!(
        start["type"] == "start"
            && (created || start["resume"] == json!({"sessionId": native, "scope": scope})),
        "The Claude writer neither resumed nor created the pinned native session"
    );
    let observed = output
        .iter()
        .any(|frame| frame["type"] == "input_accepted" && frame["nativeSessionId"] == native);
    ensure!(
        observed == accepted,
        "Native acceptance differs from the retained original"
    );
    Ok(())
}

/// True only when nothing answers the attempt's broker socket any more: the
/// path is gone or refuses connections (a reboot leaves a stale path or none).
/// A live listener, or any other error, proves nothing.
pub(super) fn broker_gone(config: &ResidentWorkerConfig, attempt: uuid::Uuid) -> bool {
    let socket = config
        .state_root
        .join(attempt.simple().to_string())
        .join("worker.sock");
    match std::os::unix::net::UnixStream::connect(socket) {
        Ok(_) => false,
        Err(error) => matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
        ),
    }
}

/// A resident writer that can no longer write or be reattached: systemd
/// reports its unit inactive or failed and its broker is gone. The socket is
/// probed only after the unit, so a running worker is never touched.
pub(super) async fn resident_writer_gone(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
) -> bool {
    writer_unit_gone(config, attempt).await && broker_gone(config, attempt)
}

/// True only when systemd reports that the attempt's unit is not running.
/// Any error leaves the proof incomplete.
pub(super) async fn writer_unit_gone(config: &ResidentWorkerConfig, attempt: uuid::Uuid) -> bool {
    let systemctl = config.systemd_run.with_file_name("systemctl");
    if !systemctl.is_absolute() {
        return false;
    }
    let unit = format!("daimon-worker-{}.service", attempt.simple());
    let status = tokio::process::Command::new(systemctl)
        .args(["--user", "show", "--property=ActiveState", "--value", &unit])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(5), status).await {
        Ok(Ok(output)) if output.status.success() => matches!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "inactive" | "failed"
        ),
        _ => false,
    }
}

/// An SDK worker was killed and reaped after the original reached Claude,
/// with no other writes. Its reply remains uncertain; its writer is retired.
pub(super) fn verify_retired_claude_sdk(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    native: &str,
    scope: &str,
) -> Result<()> {
    use rusqlite::{Connection, OpenFlags};
    let db = Connection::open_with_flags(
        config
            .state_root
            .join(attempt.simple().to_string())
            .join("journal.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let frames: (String, String, String, String) = db.query_row(
        "SELECT CAST(s.frame AS TEXT),CAST(d.frame AS TEXT),CAST(p.frame AS TEXT),CAST(a.frame AS TEXT)
         FROM input s,input d,output p,output a
         WHERE s.seq=1 AND d.seq=2 AND p.seq=1 AND a.seq=2
           AND s.status='written' AND d.status='written'
           AND length(s.frame)<=?1 AND length(d.frame)<=?1 AND length(p.frame)<=?1 AND length(a.frame)<=?1
           AND (SELECT count(*) FROM input)=2 AND (SELECT count(*) FROM output)=2
           AND (SELECT count(*) FROM terminal)=1
           AND EXISTS(SELECT 1 FROM terminal WHERE status='explicit_abort' AND code=-9)",
        [BROKER_FRAME_BYTES],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).context("No retired SDK worker with exactly one accepted original")?;
    let [start, decision, prepared, accepted] =
        [frames.0, frames.1, frames.2, frames.3].map(|frame| serde_json::from_str::<Value>(&frame));
    let (start, decision, prepared, accepted) = (start?, decision?, prepared?, accepted?);
    let attempt = attempt.to_string();
    ensure!(
        [&start, &decision, &prepared, &accepted]
            .iter()
            .all(|frame| frame["schema"] == "daimon-gateway.claude-turn/v2"
                && frame["inputId"] == root
                && frame["sessionId"] == attempt)
            && start["type"] == "start"
            && start["resume"] == json!({"sessionId":native,"scope":scope})
            && decision["type"] == "submission_decision"
            && decision["committed"] == true
            && decision["observeAcceptance"] == true
            && prepared["type"] == "prepare_submission"
            && prepared["nativeSessionId"] == native
            && prepared["sessionScope"] == scope
            && accepted["type"] == "input_accepted"
            && accepted["nativeSessionId"] == native,
        "Retired SDK worker did not accept an original in this pinned session"
    );
    Ok(())
}

/// A terminal quota result retires the SDK writer even when work and steers
/// ran before the limit. This verifies a boundary, never the earlier effects.
/// Confirm a retired local goal command without inferring whether Claude
/// installed the goal. This only permits a later, distinct input to resume.
pub(super) fn verify_unconfirmed_claude_goal(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    native: &str,
    scope: &str,
) -> Result<bool> {
    let (input, output) = retired_console_frames(config, attempt, root)?;
    if output
        .last()
        .is_some_and(|frame| frame["outcome"]["reason"] == "console_turn_deadline")
    {
        accepted_goal_deadline(&input, &output, native, scope)?;
        return Ok(true);
    }
    unconfirmed_claude_goal(&input, &output, native, scope)?;
    Ok(false)
}

fn accepted_goal_deadline(
    input: &[Value],
    output: &[Value],
    native: &str,
    scope: &str,
) -> Result<()> {
    let ([start, decision, steers @ ..], [prepared, ready, accepted, events @ .., terminal]) =
        (input, output)
    else {
        anyhow::bail!("No accepted native goal deadline");
    };
    ensure!(
        start["type"] == "start"
            && start["nativeGoalCommand"] == true
            && start["resume"] == json!({"sessionId": native, "scope": scope})
            && decision["type"] == "submission_decision"
            && decision["committed"] == true
            && prepared["type"] == "prepare_submission"
            && prepared["nativeSessionId"] == native
            && prepared["sessionScope"] == scope
            && ready["type"] == "steer_ready"
            && accepted["type"] == "input_accepted"
            && accepted["nativeSessionId"] == native
            && terminal["type"] == "outcome"
            && terminal["outcome"]["phase"] == "uncertain"
            && terminal["outcome"]["reason"] == "console_turn_deadline"
            && terminal["outcome"]["sessionId"] == native,
        "Goal deadline does not match the accepted native turn"
    );
    let mut submitted = Vec::new();
    for steer in steers {
        let id = steer["id"].as_str().context("Missing steer ID")?;
        ensure!(
            steer["type"] == "steer"
                && uuid::Uuid::parse_str(id).is_ok()
                && !submitted.contains(&id),
            "Unexpected input during the goal deadline"
        );
        submitted.push(id);
    }
    let mut confirmed = Vec::new();
    for event in events {
        match event["type"].as_str() {
            Some("steer_accepted") => {
                for id in event["ids"].as_array().context("Missing steer receipts")? {
                    let id = id.as_str().context("Invalid steer receipt")?;
                    ensure!(
                        submitted.contains(&id) && !confirmed.contains(&id),
                        "Unexpected steer receipt"
                    );
                    confirmed.push(id);
                }
            }
            Some("steer_reply")
                if event["id"]
                    .as_str()
                    .is_some_and(|id| confirmed.contains(&id)) => {}
            _ => anyhow::bail!("Unreconciled event during the goal deadline"),
        }
    }
    ensure!(
        submitted.len() == confirmed.len()
            && terminal["outcome"]["steerSubmitted"] == json!(submitted),
        "Goal deadline contains an unconfirmed steer"
    );
    Ok(())
}

#[test]
fn accepted_goal_deadline_requires_every_submitted_steer_receipt() -> Result<()> {
    let steer = "670730ef-6863-5b34-9b2a-47496a36147f";
    let input = [
        json!({"type":"start","nativeGoalCommand":true,"resume":{"sessionId":"native","scope":"scope"}}),
        json!({"type":"submission_decision","committed":true}),
        json!({"type":"steer","id":steer}),
    ];
    let mut output = [
        json!({"type":"prepare_submission","nativeSessionId":"native","sessionScope":"scope"}),
        json!({"type":"steer_ready"}),
        json!({"type":"input_accepted","nativeSessionId":"native"}),
        json!({"type":"steer_accepted","ids":[steer]}),
        json!({"type":"outcome","outcome":{"phase":"uncertain","reason":"console_turn_deadline",
            "sessionId":"native","steerSubmitted":[steer]}}),
    ];
    accepted_goal_deadline(&input, &output, "native", "scope")?;
    assert!(accepted_goal_deadline(&input, &output, "native", "other_scope").is_err());
    output[3]["ids"] = json!([]);
    assert!(accepted_goal_deadline(&input, &output, "native", "scope").is_err());
    Ok(())
}

fn unconfirmed_claude_goal(
    input: &[Value],
    output: &[Value],
    native: &str,
    scope: &str,
) -> Result<()> {
    let [start, decision] = input else {
        anyhow::bail!("A goal receipt cannot retire pending steers");
    };
    let [prepared, ready, terminal] = output else {
        anyhow::bail!("Expected a retired, unconfirmed native goal command");
    };
    ensure!(
        start["type"] == "start"
            && start["nativeGoalCommand"] == true
            && start["resume"] == json!({"sessionId":native,"scope":scope})
            && decision["type"] == "submission_decision"
            && decision["committed"] == true
            && prepared["type"] == "prepare_submission"
            && prepared["nativeSessionId"] == native
            && prepared["sessionScope"] == scope
            && ready["type"] == "steer_ready"
            && terminal["type"] == "outcome"
            && terminal["outcome"]["phase"] == "uncertain"
            && terminal["outcome"]["sessionId"] == native
            && terminal["outcome"]["reason"] == "console_native_goal_unverified"
            && terminal["outcome"]["steerSubmitted"] == json!([]),
        "No released idle console goal boundary for this native scope"
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn unconfirmed_goal_retires_only_a_released_local_command_without_steers() -> Result<()> {
    let input = vec![
        json!({"type":"start","nativeGoalCommand":true,"resume":{"sessionId":"native","scope":"scope"}}),
        json!({"type":"submission_decision","committed":true}),
    ];
    let mut output = vec![
        json!({"type":"prepare_submission","nativeSessionId":"native","sessionScope":"scope"}),
        json!({"type":"steer_ready"}),
        json!({"type":"outcome","outcome":{"phase":"uncertain","sessionId":"native",
               "reason":"console_native_goal_unverified","steerSubmitted":[]}}),
    ];
    unconfirmed_claude_goal(&input, &output, "native", "scope")?;
    assert!(unconfirmed_claude_goal(&input, &output, "native", "different").is_err());
    output[2]["outcome"]["steerSubmitted"] = json!(["steer"]);
    assert!(unconfirmed_claude_goal(&input, &output, "native", "scope").is_err());
    Ok(())
}

pub(super) fn verify_claude_sdk_quota_terminal(
    config: &ResidentWorkerConfig,
    attempt: uuid::Uuid,
    root: &str,
    native: &str,
    scope: &str,
) -> Result<()> {
    let (input, output) = retired_console_frames(config, attempt, root)?;
    sdk_quota_terminal(&input, &output, native, scope)
}

fn sdk_quota_terminal(input: &[Value], output: &[Value], native: &str, scope: &str) -> Result<()> {
    let [start, decision, remaining @ ..] = input else {
        anyhow::bail!("No committed SDK original");
    };
    let prepared = output.first().context("No SDK preparation receipt")?;
    let terminal = output.last().context("No SDK terminal outcome")?;
    ensure!(
        start["type"] == "start"
            && start["resume"] == json!({"sessionId":native,"scope":scope})
            && decision["type"] == "submission_decision"
            && decision["committed"] == true
            && prepared["type"] == "prepare_submission"
            && prepared["nativeSessionId"] == native
            && prepared["sessionScope"] == scope
            && terminal["type"] == "outcome"
            && terminal["outcome"]["phase"] == "subscription_limited"
            && terminal["outcome"]["sessionId"] == native
            && terminal["outcome"]["terminalObserved"] == true
            && remaining
                .iter()
                .all(|frame| matches!(frame["type"].as_str(), Some("controller_reply" | "steer"))),
        "No terminal quota result for this pinned SDK session"
    );
    let submitted: Vec<_> = remaining
        .iter()
        .filter(|frame| frame["type"] == "steer")
        .map(|frame| &frame["id"])
        .collect();
    let accepted: Vec<_> = output
        .iter()
        .filter(|frame| frame["type"] == "steer_accepted")
        .map(|frame| {
            frame["ids"]
                .as_array()
                .context("Invalid SDK correction receipt")
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    // A broker write is not native acceptance. The reaped terminal is a
    // writer boundary even when queued steers never reached the SDK. Preserve
    // those inputs' existing dispositions; this proof grants only a resume.
    let reported = terminal["outcome"]["steerSubmitted"]
        .as_array()
        .context("SDK quota outcome omitted its native steer ledger")?;
    let mut written = submitted.iter();
    ensure!(
        accepted.iter().copied().eq(reported.iter())
            && reported.iter().all(|id| written.any(|wire| *wire == id))
            && submitted.iter().all(|id| id.as_str().is_some_and(
                |id| uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id)
            ))
            && submitted
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                == submitted.len(),
        "SDK quota journal has an unresolved native steer",
    );
    Ok(())
}

#[test]
fn sdk_quota_boundary_requires_the_exact_terminal_and_all_steers() -> Result<()> {
    let native = "1a29903d-f42c-4ac3-8be8-88f2c56caffa";
    let steer = "2a29903d-f42c-4ac3-8be8-88f2c56caffa";
    let input = [
        json!({"type":"start","resume":{"sessionId":native,"scope":"exact"}}),
        json!({"type":"submission_decision","committed":true}),
        json!({"type":"controller_reply"}),
        json!({"type":"steer","id":steer}),
        json!({"type":"steer","id":"3a29903d-f42c-4ac3-8be8-88f2c56caffa"}),
    ];
    let prepared =
        json!({"type":"prepare_submission","nativeSessionId":native,"sessionScope":"exact"});
    let receipt = json!({"type":"steer_accepted","ids":[steer]});
    let mut terminal = json!({"type":"outcome","outcome":{
        "phase":"subscription_limited","terminalObserved":true,"sessionId":native,
        "workObserved":true,"steerSubmitted":[steer]}});
    sdk_quota_terminal(
        &input,
        &[prepared.clone(), receipt.clone(), terminal.clone()],
        native,
        "exact",
    )?;
    assert!(
        sdk_quota_terminal(
            &input,
            &[prepared.clone(), terminal.clone()],
            native,
            "exact"
        )
        .is_err()
    );
    terminal["outcome"]["terminalObserved"] = json!(false);
    assert!(sdk_quota_terminal(&input, &[prepared, receipt, terminal], native, "exact").is_err());
    Ok(())
}

/// The terminal receipt of a broker the host took down before it wrote one.
const BROKER_GONE: &str = "broker_gone";

type Request = (Value, tokio::sync::oneshot::Sender<Result<Value>>);

#[derive(Clone)]
struct Broker(mpsc::Sender<Request>);

impl Broker {
    async fn request(&self, request: Value) -> Result<Value> {
        let (reply, response) = tokio::sync::oneshot::channel();
        self.0
            .send((request, reply))
            .await
            .map_err(|_| anyhow::anyhow!("Resident worker connection closed"))?;
        response
            .await
            .context("Resident worker receipt unavailable")?
    }
}

pub(super) struct ResidentInput {
    broker: Broker,
    seq: u64,
}

impl ResidentInput {
    pub(super) async fn abort(&self) -> Result<()> {
        let response = self.broker.request(json!({"operation":"abort"})).await?;
        ensure!(
            response["aborted"] == true,
            "Resident worker abort was not confirmed"
        );
        Ok(())
    }

    pub(super) async fn send(&mut self, frame: Value) -> Result<()> {
        let response = self
            .broker
            .request(json!({"operation":"input","seq":self.seq,"frame":frame}))
            .await?;
        ensure!(
            response["status"] == "written",
            "Resident worker did not confirm the input write"
        );
        self.seq += 1;
        Ok(())
    }
}

pub(super) enum WorkerObservation {
    Frame(Value),
    Exited,
}

pub(super) struct ResidentOutput {
    broker: Broker,
    cursor: u64,
}

impl ResidentOutput {
    pub(super) fn cursor(&self) -> u64 {
        self.cursor
    }

    async fn next(&mut self) -> Result<Value> {
        let mut delay = 20;
        loop {
            let value = self
                .broker
                .request(json!({"operation":"output","after":self.cursor}))
                .await?;
            if value["pending"] != true {
                return Ok(value);
            }
            tokio::time::sleep(Duration::from_millis(delay)).await;
            delay = (delay * 2).min(160);
        }
    }

    pub(super) async fn receive(&mut self) -> Result<Value> {
        match self.observe().await? {
            WorkerObservation::Frame(frame) => Ok(frame),
            WorkerObservation::Exited => {
                anyhow::bail!("Resident worker exited without a native outcome")
            }
        }
    }

    pub(super) async fn observe(&mut self) -> Result<WorkerObservation> {
        let value = self.next().await?;
        if let Some(terminal) = value.get("terminal") {
            ensure!(
                matches!(
                    terminal["status"].as_str(),
                    Some("exited" | "unconfirmed_output" | "explicit_abort" | BROKER_GONE)
                ) && terminal["code"].as_i64().is_some(),
                "Resident worker terminal receipt is invalid"
            );
            return Ok(WorkerObservation::Exited);
        }
        ensure!(
            value["cursor"].as_u64() == Some(self.cursor + 1),
            "Resident worker output sequence changed"
        );
        let frame = value["frame"]
            .as_object()
            .context("Resident worker did not provide an output frame")?;
        self.cursor += 1;
        Ok(WorkerObservation::Frame(Value::Object(frame.clone())))
    }

    pub(super) async fn finish(&mut self) -> Result<()> {
        let value = self.next().await?;
        ensure!(
            value["terminal"]["status"] == BROKER_GONE
                || (value["terminal"]["status"] == "exited" && value["terminal"]["code"] == 0),
            "Resident worker exited without a verified outcome"
        );
        Ok(())
    }
}

async fn read(stream: &mut BufReader<UnixStream>) -> Result<Value> {
    let mut line = Vec::new();
    let n = stream
        .take(BROKER_FRAME_BYTES + 1)
        .read_until(b'\n', &mut line)
        .await?;
    ensure!(
        n as u64 <= BROKER_FRAME_BYTES && line.last() == Some(&b'\n'),
        "Invalid resident worker response"
    );
    Ok(serde_json::from_slice(&line)?)
}

async fn exchange(stream: &mut BufReader<UnixStream>, request: Value) -> Result<Value> {
    let mut line = serde_json::to_vec(&request)?;
    line.push(b'\n');
    ensure!(
        line.len() as u64 <= BROKER_FRAME_BYTES,
        "Resident worker request exceeds its bound"
    );
    stream.get_mut().write_all(&line).await?;
    let response = read(stream).await?;
    ensure!(
        response.get("error").is_none(),
        "Resident worker refused the operation"
    );
    Ok(response)
}

pub(super) async fn launch(
    config: &ResidentWorkerConfig,
    command: &[String],
    attempt: &str,
) -> Result<(ResidentInput, ResidentOutput)> {
    use std::{os::unix::fs::MetadataExt, process::Stdio};
    ensure!(
        config.systemd_run.is_absolute()
            && config.state_root.is_absolute()
            && config
                .broker_command
                .first()
                .is_some_and(|program| std::path::Path::new(program).is_absolute()),
        "Resident worker launcher, broker and state must be configured with absolute paths"
    );
    let attempt =
        uuid::Uuid::parse_str(attempt).context("Resident worker attempt requires a UUID")?;
    let root = tokio::fs::symlink_metadata(&config.state_root).await?;
    // The directory and its contents are created and retained by the receiver.
    ensure!(
        root.is_dir() && root.uid() == unsafe { libc::geteuid() } && root.mode() & 0o777 == 0o700,
        "Resident worker state root must be a private receiver directory"
    );
    let state = config.state_root.join(attempt.simple().to_string());
    let socket = state.join("worker.sock");
    ensure!(
        state
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "Resident worker attempt already exists"
    );
    let unit = format!("daimon-worker-{}.service", attempt.simple());
    let mut working_directory = std::ffi::OsString::from("--working-directory=");
    working_directory.push(std::env::current_dir()?);
    let mut launcher = tokio::process::Command::new(&config.systemd_run);
    launcher
        .args([
            "--user",
            "--collect",
            "--quiet",
            "--unit",
            &unit,
            "--property=Type=exec",
            "--property=TimeoutStopSec=5",
            "--property=RuntimeMaxSec=24h",
            "--property=KillMode=control-group",
        ])
        .arg(working_directory)
        .arg("--")
        .args(&config.broker_command)
        .arg("--state")
        .arg(&state)
        .arg("--")
        .args(command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let launch = launcher.kill_on_drop(true).status();
    ensure!(
        tokio::time::timeout(ATTACH_TIMEOUT, launch)
            .await??
            .success(),
        "Resident worker service launch was not confirmed"
    );
    attach_new(socket, attempt.to_string()).await
}

pub(super) struct ReattachedWorker {
    pub input: ResidentInput,
    pub output: ResidentOutput,
    pub replied_call: u64,
    pub controller: bool,
    pub steer_ids: Vec<String>,
    pub goal_clear_ids: Vec<String>,
    pub live_goal_clear: bool,
    pub interrupt_sent: bool,
    pub targeted_interrupt: bool,
    pub steering: bool,
    /// The worker may cut one safe tool call for a paired human's correction.
    pub steer_modes: Option<crate::app::steer_modes::SteerModes>,
    pub progress_after: u64,
    pub workspace: Option<PathBuf>,
    /// The owner released the original to the native worker.
    pub committed: bool,
}

/// Claim only the retained process and verify the owner had released the
/// original. No input frame is sent by this collector. With `gone` the caller
/// proved the unit and its broker gone: the same receipts are then read from
/// the journal the broker left, where a last write may be unconfirmed.
pub(super) async fn reattach_committed(
    config: &ResidentWorkerConfig,
    gone: bool,
    input: &str,
    attempt: &str,
    schema: &str,
    cursor: u64,
) -> Result<ReattachedWorker> {
    let id = uuid::Uuid::parse_str(attempt)?;
    let state = config.state_root.join(id.simple().to_string());
    let binding = json!({"schema":schema,"inputId":input,"sessionId":attempt});
    let broker = if gone {
        retained_broker(&state.join("journal.sqlite"), binding)?
    } else {
        let socket = state.join("worker.sock");
        let stream = connect(&socket, &binding, cursor).await?;
        collect(stream, socket, binding, attempt.to_owned())
    };
    let confirmed = |receipt: &Value| receipt["status"] == "written" || gone;
    let (
        committed,
        seq,
        last_call,
        controller,
        steering,
        steer_ids,
        goal_clear_ids,
        live_goal_clear,
        interrupt_sent,
        targeted_interrupt,
        steer_modes,
        progress_after,
        workspace,
    ) = tokio::time::timeout(ATTACH_TIMEOUT, async {
        let start = broker
            .request(json!({"operation":"input_receipt","after":0}))
            .await?;
        ensure!(
            start["seq"] == 1 && confirmed(&start) && start["receipt"]["type"] == "start",
            "Resident native start is unconfirmed"
        );
        let controller = start["receipt"]["controller"] == true;
        let workspace = start["receipt"]["workspace"].as_str().map(PathBuf::from);
        let decision = broker
            .request(json!({"operation":"input_receipt","after":1}))
            .await?;
        let committed = decision["seq"] == 2
            && confirmed(&decision)
            && decision["receipt"]["type"] == "submission_decision"
            && decision["receipt"]["committed"] == true;
        // The host may have gone down before the release was written.
        ensure!(
            committed
                || (gone
                    && (decision["pending"] == true
                        || decision["receipt"]["type"] == "submission_decision")),
            "Resident original release was not confirmed"
        );
        let progress_after = broker.request(json!({"operation":"status"})).await?["lastOutput"]
            .as_u64()
            .filter(|last| *last >= cursor)
            .context("Resident worker did not report its output position")?;
        let mut seq = 2;
        let mut last_call = 0;
        let steering = decision["receipt"]["steering"] == true;
        let steer_modes = steering
            .then(|| crate::app::steer_modes::SteerModes::from_frame(&decision["receipt"]))
            .flatten();
        let live_goal_clear = steering && decision["receipt"]["liveGoalClear"] == true;
        let mut steer_ids = Vec::new();
        let mut goal_clear_ids = Vec::new();
        let mut interrupt_sent = false;
        let targeted_interrupt = decision["receipt"]["targetedInterrupt"] == true;
        loop {
            let receipt = broker
                .request(json!({"operation":"input_receipt","after":seq}))
                .await?;
            if receipt["pending"] == true {
                break;
            }
            ensure!(
                receipt["seq"].as_u64() == Some(seq + 1) && confirmed(&receipt),
                "Resident input requires independent reconciliation"
            );
            let frame = &receipt["receipt"];
            match frame["type"].as_str() {
                Some("controller_reply")
                    if controller && frame["callId"].as_u64() == Some(last_call + 1) =>
                {
                    last_call += 1
                }
                Some("steer") if steering && steer_ids.len() < super::MAX_WORKER_STEERS => {
                    let id = frame["id"]
                        .as_str()
                        .context("Resident steer has no retained ID")?;
                    ensure!(
                        !steer_ids.iter().any(|prior| prior == id),
                        "Resident steer ID was repeated"
                    );
                    steer_ids.push(id.to_owned());
                }
                Some("interrupt") if targeted_interrupt && !interrupt_sent => {
                    interrupt_sent = true;
                }
                Some("goal_clear")
                    if live_goal_clear && goal_clear_ids.len() < super::MAX_WORKER_STEERS =>
                {
                    let id = frame["operationId"]
                        .as_str()
                        .context("Resident goal control has no retained ID")?;
                    ensure!(
                        uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id)
                            && !goal_clear_ids.iter().any(|prior| prior == id),
                        "Resident goal control ID changed or was repeated"
                    );
                    goal_clear_ids.push(id.to_owned());
                }
                _ => anyhow::bail!("Resident input requires independent reconciliation"),
            }
            seq += 1;
        }
        Ok::<_, anyhow::Error>((
            committed,
            seq,
            last_call,
            controller,
            steering,
            steer_ids,
            goal_clear_ids,
            live_goal_clear,
            interrupt_sent,
            targeted_interrupt,
            steer_modes,
            progress_after,
            workspace,
        ))
    })
    .await??;
    // Rebuild correction results from immutable output, regardless of which
    // acknowledgements the departing collector had already applied.
    let read_from = if steering { 1 } else { cursor };
    Ok(ReattachedWorker {
        input: ResidentInput {
            broker: broker.clone(),
            seq: seq + 1,
        },
        output: ResidentOutput {
            broker,
            cursor: read_from,
        },
        replied_call: last_call,
        controller,
        steer_ids,
        goal_clear_ids,
        live_goal_clear,
        interrupt_sent,
        targeted_interrupt,
        steering,
        steer_modes,
        progress_after,
        workspace,
        committed,
    })
}

pub(super) async fn release_settled(
    config: &ResidentWorkerConfig,
    input_id: &str,
    outcome: &Value,
) -> Result<()> {
    let Some(attempt) = outcome["residentAttempt"].as_str() else {
        return Ok(());
    };
    let id = uuid::Uuid::parse_str(attempt)?;
    let cursor = outcome["residentOutputCursor"]
        .as_u64()
        .context("Resident result had no output cursor")?;
    let schema = outcome["residentSchema"]
        .as_str()
        .context("Resident result had no protocol schema")?;
    let socket = config
        .state_root
        .join(id.simple().to_string())
        .join("worker.sock");
    let binding = json!({"schema":schema,"inputId":input_id,"sessionId":attempt});
    let mut stream = connect(&socket, &binding, cursor).await?;
    let release = tokio::time::timeout(
        ATTACH_TIMEOUT,
        exchange(&mut stream, json!({"operation":"release","after":cursor})),
    )
    .await??;
    ensure!(
        release["released"] == true,
        "Resident worker release was not confirmed"
    );
    Ok(())
}

/// Attempt selection is checked before collecting any journal frames.
async fn connect(
    socket: &std::path::Path,
    binding: &Value,
    cursor: u64,
) -> Result<BufReader<UnixStream>> {
    tokio::time::timeout(ATTACH_TIMEOUT, async {
        loop {
            let stream = match UnixStream::connect(socket).await {
                Ok(stream) => stream,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let mut stream = BufReader::new(stream);
            if read(&mut stream).await?["attached"] != true {
                drop(stream);
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let status = exchange(&mut stream, json!({"operation":"status"})).await?;
            ensure!(
                status["protocol"] == PROTOCOL
                    && status["binding"] == *binding
                    && status["lastOutput"]
                        .as_u64()
                        .is_some_and(|last| last >= cursor),
                "Resident worker protocol, attempt binding or output position changed"
            );
            return Ok(stream);
        }
    })
    .await
    .context("Resident worker collector lease did not become reachable")?
}

async fn attach_new(socket: PathBuf, attempt: String) -> Result<(ResidentInput, ResidentOutput)> {
    let stream = connect(&socket, &Value::Null, 0).await?;
    let broker = collect(stream, socket, Value::Null, attempt);
    Ok((
        ResidentInput {
            broker: broker.clone(),
            seq: 1,
        },
        ResidentOutput { broker, cursor: 0 },
    ))
}

/// Answers the collector's read requests from the journal of a broker that no
/// longer exists. It accepts no write: nothing can reach the native worker.
fn retained_broker(journal: &std::path::Path, binding: Value) -> Result<Broker> {
    use rusqlite::{Connection, OpenFlags};
    // Writable only so that SQLite can roll back a commit the reboot cut in
    // half; a read-only connection cannot open such a journal at all.
    let journal = Connection::open_with_flags(journal, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .context("The journal of the gone resident worker is unavailable")?;
    let (requests, mut queue) = mpsc::channel::<Request>(2);
    tokio::spawn(async move {
        while let Some((request, response)) = queue.recv().await {
            let _ = response.send(retained_receipt(&journal, &binding, &request));
        }
    });
    Ok(Broker(requests))
}

fn retained_receipt(
    journal: &rusqlite::Connection,
    binding: &Value,
    request: &Value,
) -> Result<Value> {
    use rusqlite::OptionalExtension;
    let next = |sql: &str| -> Result<Option<(u64, Value, String)>> {
        let row: Option<(u64, Vec<u8>, String)> = journal
            .query_row(sql, [request["after"].as_u64()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        row.map(|(seq, bytes, status)| {
            ensure!(
                bytes.len() as u64 <= BROKER_FRAME_BYTES,
                "Oversized retained frame"
            );
            let frame: Value = serde_json::from_slice(&bytes)?;
            ensure!(
                ["schema", "inputId", "sessionId"]
                    .iter()
                    .all(|key| frame[key] == binding[key]),
                "The retained journal belongs to another attempt"
            );
            Ok((seq, frame, status))
        })
        .transpose()
    };
    match request["operation"].as_str() {
        Some("status") => Ok(json!({"lastOutput": journal.query_row(
            "SELECT coalesce(max(seq),0) FROM output",
            [],
            |row| row.get::<_, u64>(0),
        )?})),
        Some("input_receipt") => Ok(
            match next(
                "SELECT seq,CAST(frame AS BLOB),status FROM input WHERE seq>?1 ORDER BY seq LIMIT 1",
            )? {
                Some((seq, frame, status)) => json!({"seq":seq,"status":status,"receipt":frame}),
                None => json!({"pending":true}),
            },
        ),
        Some("output") => {
            if let Some((cursor, frame, _)) = next(
                "SELECT seq,CAST(frame AS BLOB),'' FROM output WHERE seq>?1 ORDER BY seq LIMIT 1",
            )? {
                return Ok(json!({"cursor":cursor,"frame":frame}));
            }
            let mut rows = journal.prepare("SELECT status,code FROM terminal LIMIT 2")?;
            let rows = rows
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<Vec<(String, Option<i64>)>>>()?;
            match rows.as_slice() {
                [] => Ok(json!({"terminal":{"status":BROKER_GONE,"code":-1}})),
                [(status, code)] => Ok(json!({"terminal":{"status":status,"code":code}})),
                _ => anyhow::bail!("The retained journal has several terminal receipts"),
            }
        }
        _ => anyhow::bail!("Nothing can be written to a resident worker that is gone"),
    }
}

fn collect(
    mut stream: BufReader<UnixStream>,
    socket: PathBuf,
    mut binding: Value,
    attempt: String,
) -> Broker {
    let (requests, mut queue) = mpsc::channel::<Request>(2);
    tokio::spawn(async move {
        while let Some((request, response)) = queue.recv().await {
            // This task owns the wire exchange even if a caller drops its
            // receive future while steering. A later request cannot read the
            // acknowledgement to a different operation.
            let initial =
                (request["operation"] == "input" && request["seq"] == 1).then(|| &request["frame"]);
            if let Some(frame) = initial {
                binding = json!({"schema":frame["schema"],"inputId":frame["inputId"],"sessionId":attempt});
            }
            let result =
                tokio::time::timeout(ATTACH_TIMEOUT, exchange(&mut stream, request.clone()))
                    .await
                    .context("Resident worker did not return a receipt")
                    .and_then(|value| value);
            let result = if result.is_err()
                && request["operation"] == "output"
                && !binding.is_null()
                && let Some(cursor) = request["after"].as_u64()
            {
                // An output read never writes to the native worker. Reattach to
                // its exact lease and repeat only that read, from the same cursor.
                drop(stream);
                match connect(&socket, &binding, cursor).await {
                    Ok(fresh) => {
                        stream = fresh;
                        tokio::time::timeout(ATTACH_TIMEOUT, exchange(&mut stream, request))
                            .await
                            .context("Resident worker did not return a reattached receipt")
                            .and_then(|value| value)
                    }
                    Err(error) => {
                        let _ = response.send(Err(error));
                        break;
                    }
                }
            } else {
                result
            };
            let failed = result.is_err();
            let _ = response.send(result);
            if failed {
                break;
            }
        }
    });
    Broker(requests)
}

#[cfg(test)]
mod unreleased_console_tests {
    use super::*;

    #[test]
    fn console_terminal_recovery_keeps_matched_controller_receipts() {
        let frame = |kind: &str, extra: Value| {
            let mut frame = json!({"schema":"daimon-gateway.claude-turn/v2",
                "type":kind,"inputId":"original","sessionId":"attempt"});
            frame
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            frame
        };
        let mut input = vec![
            frame("start", json!({})),
            frame("submission_decision", json!({"committed":true})),
            frame("controller_reply", json!({"callId":1})),
        ];
        let output = vec![
            frame("prepare_submission", json!({"nativeSessionId":"native"})),
            frame("steer_ready", json!({})),
            frame("input_accepted", json!({"nativeSessionId":"native"})),
            frame(
                "controller_call",
                json!({"nativeSessionId":"native","callId":1}),
            ),
        ];
        assert!(console_terminal_frames(
            &input, &output, "original", "attempt", "native"
        ));
        assert!(console_terminal_frames(
            &input[..2],
            &output[..1],
            "original",
            "attempt",
            "native"
        ));
        let mut retired = vec![
            output[0].clone(),
            frame(
                "outcome",
                json!({"outcome":{"phase":"uncertain","sessionId":"native","steerSubmitted":[]}}),
            ),
        ];
        assert!(console_terminal_frames(
            &input[..2],
            &retired,
            "original",
            "attempt",
            "native"
        ));
        retired[1]["outcome"]["steerSubmitted"] = json!(["some-correction"]);
        assert!(!console_terminal_frames(
            &input[..2],
            &retired,
            "original",
            "attempt",
            "native"
        ));
        assert!(!console_terminal_frames(
            &input[..2],
            &output,
            "original",
            "attempt",
            "native"
        ));
        input[2]["callId"] = json!(2);
        assert!(!console_terminal_frames(
            &input, &output, "original", "attempt", "native"
        ));
        input[2] = frame("steer", json!({"callId":1}));
        assert!(!console_terminal_frames(
            &input, &output, "original", "attempt", "native"
        ));
    }

    #[test]
    fn sdk_abort_proof_rejects_an_existing_outcome_or_a_different_scope() -> Result<()> {
        let root = tempfile::tempdir()?;
        let attempt = uuid::Uuid::new_v4();
        let directory = root.path().join(attempt.simple().to_string());
        std::fs::create_dir(&directory)?;
        let db = rusqlite::Connection::open(directory.join("journal.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE input(seq INTEGER,frame BLOB,status TEXT);
             CREATE TABLE output(seq INTEGER,frame BLOB);
             CREATE TABLE terminal(status TEXT,code INTEGER);",
        )?;
        let frame = |event: Value| {
            let mut frame = json!({"schema":"daimon-gateway.claude-turn/v2",
                "inputId":"root","sessionId":attempt});
            frame
                .as_object_mut()
                .unwrap()
                .extend(event.as_object().unwrap().clone());
            frame.to_string()
        };
        let start = frame(json!({"type":"start","resume":{"sessionId":"native","scope":"scope"}}));
        let decision =
            frame(json!({"type":"submission_decision","committed":true,"observeAcceptance":true}));
        let prepared = frame(
            json!({"type":"prepare_submission","nativeSessionId":"native","sessionScope":"scope"}),
        );
        let accepted = frame(json!({"type":"input_accepted","nativeSessionId":"native"}));
        db.execute(
            "INSERT INTO input VALUES(1,?1,'written'),(2,?2,'written')",
            [start, decision],
        )?;
        db.execute(
            "INSERT INTO output VALUES(1,?1),(2,?2)",
            [prepared, accepted],
        )?;
        db.execute("INSERT INTO terminal VALUES('explicit_abort',-9)", [])?;
        let config = ResidentWorkerConfig {
            state_root: root.path().into(),
            broker_command: vec![],
            systemd_run: PathBuf::new(),
        };
        verify_retired_claude_sdk(&config, attempt, "root", "native", "scope")?;
        assert!(verify_retired_claude_sdk(&config, attempt, "root", "native", "other").is_err());
        db.execute(
            "INSERT INTO output VALUES(3,?1)",
            [frame(json!({"type":"outcome"}))],
        )?;
        assert!(verify_retired_claude_sdk(&config, attempt, "root", "native", "scope").is_err());
        Ok(())
    }

    #[test]
    fn terminated_writer_proof_requires_its_own_frames_and_acceptance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let attempt = uuid::Uuid::new_v4();
        let directory = root.path().join(attempt.simple().to_string());
        std::fs::create_dir(&directory)?;
        let db = rusqlite::Connection::open(directory.join("journal.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE input(seq INTEGER,frame BLOB,status TEXT);
             CREATE TABLE output(seq INTEGER,frame BLOB);
             CREATE TABLE terminal(status TEXT,code INTEGER);",
        )?;
        let frame = |event: Value| {
            let mut frame = json!({"schema":"daimon-gateway.claude-turn/v2",
                "inputId":"root","sessionId":attempt});
            frame
                .as_object_mut()
                .unwrap()
                .extend(event.as_object().unwrap().clone());
            frame.to_string()
        };
        db.execute(
            "INSERT INTO input VALUES(1,?1,'written'),(2,?2,'written'),(3,?3,'written')",
            [
                frame(json!({"type":"start","resume":{"sessionId":"native","scope":"scope"}})),
                frame(json!({"type":"submission_decision","committed":true})),
                frame(json!({"type":"steer","id":"correction"})),
            ],
        )?;
        db.execute("INSERT INTO output VALUES(1,?1),(2,?2)", [
            frame(json!({"type":"prepare_submission","nativeSessionId":"native","sessionScope":"scope"})),
            frame(json!({"type":"input_accepted","nativeSessionId":"native"})),
        ])?;
        let config = ResidentWorkerConfig {
            state_root: root.path().into(),
            broker_command: vec![],
            systemd_run: PathBuf::new(),
        };
        // A live writer has no terminal receipt yet.
        assert!(
            verify_terminated_claude_writer(
                &config, attempt, "root", "native", "scope", true, false
            )
            .is_err()
        );
        // A reboot took the broker before it wrote one (#2052): its dead
        // socket stands in for the receipt, with the same frame checks.
        verify_terminated_claude_writer(&config, attempt, "root", "native", "scope", true, true)?;
        assert!(
            verify_terminated_claude_writer(
                &config, attempt, "root", "native", "other", true, true
            )
            .is_err()
        );
        db.execute("INSERT INTO terminal VALUES('exited',1)", [])?;
        verify_terminated_claude_writer(&config, attempt, "root", "native", "scope", true, false)?;
        // Gateway's receipt must agree with the journal about acceptance.
        assert!(
            verify_terminated_claude_writer(
                &config, attempt, "root", "native", "scope", false, false
            )
            .is_err()
        );
        assert!(
            verify_terminated_claude_writer(
                &config, attempt, "root", "native", "other", true, false
            )
            .is_err()
        );
        assert!(
            verify_terminated_claude_writer(
                &config, attempt, "other", "native", "scope", true, false
            )
            .is_err()
        );
        // The turn that created the session (Eko topic 69921) retires the same.
        db.execute(
            "UPDATE input SET frame=?1 WHERE seq=1",
            [frame(
                json!({"type":"start","resume":null,"freshNativeSessionId":"native"}),
            )],
        )?;
        verify_terminated_claude_writer(&config, attempt, "root", "native", "scope", true, false)?;
        assert!(
            verify_terminated_claude_writer(
                &config, attempt, "root", "native", "other", true, false
            )
            .is_err()
        );
        db.execute(
            "UPDATE input SET frame=?1 WHERE seq=1",
            [frame(
                json!({"type":"start","resume":null,"freshNativeSessionId":"elsewhere"}),
            )],
        )?;
        assert!(
            verify_terminated_claude_writer(
                &config, attempt, "root", "native", "scope", true, false
            )
            .is_err()
        );
        db.execute(
            "UPDATE input SET frame=?1 WHERE seq=1",
            [frame(
                json!({"type":"start","resume":{"sessionId":"native","scope":"scope"}}),
            )],
        )?;
        db.execute(
            "INSERT INTO output VALUES(3,?1)",
            [frame(
                json!({"type":"input_accepted","nativeSessionId":"elsewhere"}),
            )],
        )?;
        assert!(
            verify_terminated_claude_writer(
                &config, attempt, "root", "native", "scope", true, false
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn aborted_collector_proof_rejects_a_steer_or_changed_scope() -> Result<()> {
        let root = tempfile::tempdir()?;
        let attempt = uuid::Uuid::new_v4();
        let directory = root.path().join(attempt.simple().to_string());
        std::fs::create_dir(&directory)?;
        let db = rusqlite::Connection::open(directory.join("journal.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE input(seq INTEGER,frame BLOB,status TEXT);
             CREATE TABLE output(seq INTEGER,frame BLOB);
             CREATE TABLE terminal(status TEXT,code INTEGER);",
        )?;
        let frame = |event: Value| {
            let mut frame = json!({"schema":"daimon-gateway.claude-turn/v2",
                "inputId":"root","sessionId":attempt});
            frame
                .as_object_mut()
                .unwrap()
                .extend(event.as_object().unwrap().clone());
            frame.to_string()
        };
        db.execute("INSERT INTO input VALUES(1,?1,'written'),(2,?2,'written'),(3,?3,'written')", [
            frame(json!({"type":"start","resume":{"sessionId":"native","scope":"scope"}})),
            frame(json!({"type":"submission_decision","committed":true,"observeAcceptance":true,"targetedInterrupt":true})),
            frame(json!({"type":"interrupt"})),
        ])?;
        db.execute("INSERT INTO output VALUES(1,?1)", [
            frame(json!({"type":"prepare_submission","nativeSessionId":"native","sessionScope":"scope","targetedInterrupt":true})),
        ])?;
        db.execute("INSERT INTO terminal VALUES('explicit_abort',-9)", [])?;
        let config = ResidentWorkerConfig {
            state_root: root.path().into(),
            broker_command: vec![],
            systemd_run: PathBuf::new(),
        };
        verify_aborted_claude_collector(&config, attempt, "root", "native", "scope")?;
        assert!(
            verify_aborted_claude_collector(&config, attempt, "root", "native", "other").is_err()
        );
        db.execute(
            "INSERT INTO input VALUES(4,?1,'written')",
            [frame(json!({"type":"steer"}))],
        )?;
        assert!(
            verify_aborted_claude_collector(&config, attempt, "root", "native", "scope").is_err()
        );
        Ok(())
    }

    #[test]
    fn interruption_recovery_requires_the_same_session_and_every_correction() -> Result<()> {
        let correction = uuid::Uuid::new_v4();
        let native = "pinned-session";
        let mut input = vec![
            json!({"type":"start"}),
            json!({"type":"submission_decision","committed":true,"steering":true,"targetedInterrupt":true}),
            json!({"type":"steer","id":correction}),
            json!({"type":"interrupt"}),
        ];
        let mut output = vec![
            json!({"type":"prepare_submission","nativeSessionId":native}),
            json!({"type":"input_accepted","nativeSessionId":native}),
            json!({"type":"steer_tool_decision","toolUseId":"toolu_1","tool":"Bash",
                "decision":"deferred","reason":"writes_file"}),
            json!({"type":"steer_accepted","ids":[correction]}),
            json!({"type":"outcome","outcome":{"phase":"uncertain","sessionId":native,
                "reason":"console_interrupted_with_corrections","steerSubmitted":[correction]}}),
        ];
        assert_eq!(
            interrupted_console_steers(&input, &output, native)?,
            InterruptedConsoleSteers {
                accepted: vec![correction],
                uncertain: vec![],
                stop: None,
            }
        );
        assert!(interrupted_console_steers(&input, &output, "other").is_err());
        let accepted = output.remove(3);
        assert!(interrupted_console_steers(&input, &output, native).is_err());
        output.insert(3, accepted);
        let stop = uuid::Uuid::new_v4();
        let pending = uuid::Uuid::new_v4();
        input.insert(3, json!({"type":"steer","id":stop}));
        input.insert(4, json!({"type":"steer","id":pending}));
        output.insert(
            3,
            json!({"schema":"s","inputId":"i","sessionId":"x",
            "type":"steer_stop","reason":"stop_phrase","id":stop}),
        );
        output.last_mut().unwrap()["outcome"]["steerSubmitted"] = json!([correction, pending]);
        assert_eq!(
            interrupted_console_steers(&input, &output, native)?,
            InterruptedConsoleSteers {
                accepted: vec![correction],
                uncertain: vec![pending],
                stop: Some(stop),
            }
        );
        output.last_mut().unwrap()["outcome"]["steerSubmitted"] =
            json!([correction, stop, pending]);
        assert!(interrupted_console_steers(&input, &output, native).is_err());
        output.last_mut().unwrap()["outcome"]["steerSubmitted"] = json!([correction, pending]);
        input.pop();
        assert!(interrupted_console_steers(&input, &output, native).is_err());
        Ok(())
    }

    #[test]
    fn recovery_requires_terminal_without_any_decision_frame() -> Result<()> {
        let root = tempfile::tempdir()?;
        let attempt = uuid::Uuid::new_v4();
        let directory = root.path().join(attempt.simple().to_string());
        std::fs::create_dir(&directory)?;
        let db = rusqlite::Connection::open(directory.join("journal.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE input(seq INTEGER,frame BLOB,status TEXT);
             CREATE TABLE output(seq INTEGER,frame BLOB);
             CREATE TABLE terminal(status TEXT,code INTEGER);",
        )?;
        let mut frame = json!({"schema":"daimon-gateway.claude-turn/v2",
            "inputId":"original","sessionId":attempt,"type":"start"});
        db.execute(
            "INSERT INTO input VALUES(1,?1,'written')",
            [frame.to_string()],
        )?;
        frame["type"] = json!("prepare_submission");
        frame["nativeSessionId"] = json!("original-native");
        db.execute("INSERT INTO output VALUES(1,?1)", [frame.to_string()])?;
        let config = ResidentWorkerConfig {
            state_root: root.path().into(),
            broker_command: vec![],
            systemd_run: PathBuf::new(),
        };
        assert!(
            verify_unreleased_console_original(&config, attempt, "original", "original-native")
                .is_err()
        );
        db.execute("INSERT INTO terminal VALUES('exited',1)", [])?;
        verify_unreleased_console_original(&config, attempt, "original", "original-native")?;
        assert!(
            verify_unreleased_console_original(&config, attempt, "other", "original-native")
                .is_err()
        );
        db.execute("INSERT INTO input VALUES(2,'{}','unconfirmed')", [])?;
        assert!(
            verify_unreleased_console_original(&config, attempt, "original", "original-native")
                .is_err()
        );
        Ok(())
    }
}
