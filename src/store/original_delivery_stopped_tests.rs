//! `DELIVERY_STOPPED` was written again to read the recorded refusals once. Its
//! first form is kept here, and only here, as the reference: both are asked
//! about the same rows, and every answer has to be the same.
use super::super::routing::{PAIRED_ORIGINAL, PAIRED_ORIGINAL_SOURCES};
use super::super::silence::CIRCUIT_PROBE_AFTER_SQL;
use super::tests::{copies, fixture_store, routed_original};
use super::*;
use rusqlite::types::Value as Sql;

const REFERENCE: &str = "(SELECT count(*) FROM turns refused
    JOIN turn_failure_reasons why ON why.turn_id=refused.id
      AND why.reason IN ('gateway_submission_not_recorded','console_draft_not_submitted')
    JOIN bot_state root ON root.key='execution_root:'||refused.id AND root.value=json_quote(i.id)
    WHERE refused.session_id=i.session_id AND refused.id>coalesce((SELECT max(done.id) FROM turns done
      WHERE done.session_id=i.session_id AND done.status='completed'),0))>=6";

const NOT_RECORDED: &str = "gateway_submission_not_recorded";
const NOT_SUBMITTED: &str = "console_draft_not_submitted";
const OTHER_REASON: &str = "native_failure_receipt_missing";
const FAR: &str = "2100-01-01T00:00:00+00:00";
/// Turn ids of the cases; the fixture's own turn is below them.
const FIRST: i64 = 1000;
const ORIGINALS: i64 = 12;

struct Cases {
    file: tempfile::NamedTempFile,
    store: Store,
    sessions: [i64; 3],
    cutoff: String,
}

struct Turn<'a> {
    session: i64,
    status: &'a str,
    reason: Option<&'a str>,
    /// `bot_state.value` of its execution root, as it is stored.
    root: Option<String>,
    at: &'a str,
}

fn quoted(id: &str) -> String {
    serde_json::to_string(id).unwrap()
}

fn refused(session: i64, id: &str) -> Turn<'static> {
    Turn {
        session,
        status: "failed",
        reason: Some(NOT_RECORDED),
        root: Some(quoted(id)),
        at: "2026-12-23T10:00:00+00:00",
    }
}

fn completed(session: i64) -> Turn<'static> {
    Turn {
        session,
        status: "completed",
        reason: None,
        root: None,
        at: "2026-12-23T10:00:00+00:00",
    }
}

impl Cases {
    /// Retained originals `o-1`.. over three sessions, copies of one that the
    /// ordinary path admitted and refused. Every third one is a late packet.
    fn new() -> Result<Self> {
        let (file, store, key, session) = fixture_store()?;
        let defaults = super::super::tests::defaults();
        let mut sessions = [session; 3];
        for (slot, thread) in [(1, 8), (2, 9)] {
            sessions[slot] = store
                .ensure_session(SessionKey::new(100, Some(thread)), 100, &defaults)?
                .id;
        }
        let cutoff = store.original_delivery_cutoff(None)?;
        let (seed, local) = routed_original(&store, key, session, 91)?;
        store.finish_routed_portable(
            &seed,
            local,
            &json!({"phase":"not_submitted","reason":NOT_RECORDED}),
            None,
            None,
        )?;
        {
            let mut conn = store.conn.lock().unwrap();
            let tx = conn.transaction()?;
            let of = format!("o.id='{}'", seed.id);
            copies(
                &tx,
                "incoming_updates",
                "o.update_id=91",
                ORIGINALS,
                &[("update_id", "1000+k")],
            )?;
            copies(
                &tx,
                "interaction_sources",
                &format!("o.id='{}'", seed.input_id),
                ORIGINALS,
                &[
                    ("id", "'s-'||k"),
                    ("event_id", "CAST(1000+k AS TEXT)"),
                    ("update_id", "1000+k"),
                ],
            )?;
            let session = format!(
                "CASE k%3 WHEN 0 THEN {} WHEN 1 THEN {} ELSE {} END",
                sessions[0], sessions[1], sessions[2]
            );
            copies(
                &tx,
                "interaction_instructions",
                &of,
                ORIGINALS,
                &[
                    ("id", "'o-'||k"),
                    ("input_id", "'s-'||k"),
                    ("sequence", "o.sequence+k"),
                    ("session_id", &session),
                ],
            )?;
            // The seed itself does not take part.
            tx.execute(
                "UPDATE interaction_instructions SET phase='cancelled' WHERE id=?1",
                [&seed.id],
            )?;
            tx.execute(
                "INSERT INTO late_original_packets(id,human_id,session_id,instruction,originals,mode,created_at)
                 SELECT 'packet-'||id,100,session_id,id,'[]','automatic','2026-12-23' FROM interaction_instructions
                 WHERE id IN ('o-3','o-4','o-5','o-6')",
                [],
            )?;
            tx.commit()?;
        }
        Ok(Self {
            file,
            store,
            sessions,
            cutoff,
        })
    }

    /// The session of an original.
    fn of(&self, id: &str) -> i64 {
        let conn = self.store.conn.lock().unwrap();
        conn.query_row(
            "SELECT session_id FROM interaction_instructions WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .unwrap()
    }

    /// Replace the turns of the case by these, oldest first.
    fn turns(&self, turns: &[Turn<'_>]) -> Result<()> {
        let mut conn = self.store.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM turn_failure_reasons", [])?;
        tx.execute(
            "DELETE FROM bot_state WHERE key LIKE 'execution_root:%'",
            [],
        )?;
        tx.execute("DELETE FROM turns WHERE id>=?1", [FIRST])?;
        for (id, turn) in (FIRST..).zip(turns) {
            tx.execute(
                "INSERT INTO turns(id,session_id,from_user_id,prompt,status,started_at,completed_at)
                 VALUES(?1,?2,100,'case',?3,?4,?4)",
                params![id, turn.session, turn.status, turn.at],
            )?;
            if let Some(reason) = turn.reason {
                tx.execute(
                    "INSERT INTO turn_failure_reasons(turn_id,reason) VALUES(?1,?2)",
                    params![id, reason],
                )?;
            }
            if let Some(root) = &turn.root {
                tx.execute(
                    "INSERT INTO bot_state(key,value) VALUES('execution_root:'||?1,?2)",
                    params![id, root],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Both forms for every instruction there is, as a value and under NOT:
    /// the same, and always the integer 0 or 1. Gives the originals they stop.
    fn compare(&self, case: &str) -> Result<Vec<String>> {
        let conn = self.store.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT i.id,{REFERENCE},{DELIVERY_STOPPED},NOT ({REFERENCE}),NOT ({DELIVERY_STOPPED})
             FROM interaction_instructions i ORDER BY i.rowid"
        ))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    [row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?],
                ))
            })?
            .collect::<rusqlite::Result<Vec<(_, [Sql; 4])>>>()?;
        let mut stopped = Vec::new();
        for (id, [old, new, not_old, not_new]) in rows {
            assert!(
                matches!(old, Sql::Integer(0 | 1)) && matches!(new, Sql::Integer(0 | 1)),
                "{case}: {id:?} {old:?} {new:?}"
            );
            assert_eq!(old, new, "{case}: {id:?}");
            assert_eq!(not_old, not_new, "{case}: NOT {id:?}");
            assert_ne!(new, not_new, "{case}: NOT {id:?}");
            if new == Sql::Integer(1) {
                stopped.push(id.unwrap_or_else(|| "NULL".into()));
            }
        }
        Ok(stopped)
    }

    /// The five statements that use it, taken from the source, each with one
    /// form and with the other: the same rows, with the same types.
    fn compare_uses(&self, case: &str) -> Result<[usize; 5]> {
        let conn = self.store.conn.lock().unwrap();
        let window: [&dyn rusqlite::ToSql; 2] = [&FAR, &None::<String>];
        let mut found = [0; 5];
        let uses = uses();
        assert_eq!(uses.len(), 5, "A use of DELIVERY_STOPPED is not compared");
        for (slot, (place, sql)) in uses.iter().enumerate() {
            let mut asked: Vec<Vec<&dyn rusqlite::ToSql>> = Vec::new();
            let ids = (1..=ORIGINALS)
                .map(|k| format!("o-{k}"))
                .collect::<Vec<_>>();
            match *place {
                "delivery_stopped_on" => {
                    asked.extend(ids.iter().map(|id| vec![id as &dyn rusqlite::ToSql]))
                }
                "original_delivery_candidates" => {
                    asked.push(vec![&self.cutoff, &100, &FAR, &1000, &None::<String>])
                }
                "late_originals_on" => asked.extend(
                    self.sessions
                        .iter()
                        .map(|session| vec![&100, session, window[0], window[1]]),
                ),
                "late_original_sessions" => asked.push(vec![&100, window[0], window[1]]),
                "late_packets_unsent" => asked.push(vec![&100, &FAR]),
                other => panic!("A new use of DELIVERY_STOPPED: {other}"),
            }
            for params in asked {
                let rows = |form: &str| -> Result<Vec<Vec<Sql>>> {
                    let mut stmt = conn.prepare(&sql.replace("{DELIVERY_STOPPED}", form))?;
                    let width = stmt.column_count();
                    Ok(stmt
                        .query_map(params.as_slice(), |row| {
                            (0..width).map(|column| row.get(column)).collect()
                        })?
                        .collect::<rusqlite::Result<_>>()?)
                };
                let new = rows(DELIVERY_STOPPED)?;
                assert_eq!(rows(REFERENCE)?, new, "{case}: {place}");
                found[slot] += new.len();
                if *place == "delivery_stopped_on" {
                    assert!(
                        matches!(new[..], [ref row] if matches!(row[..], [Sql::Integer(0 | 1)]))
                    );
                }
            }
        }
        Ok(found)
    }
}

/// The function and the SQL of every statement of the two files that uses the
/// constant, with everything else it names put in.
fn uses() -> Vec<(&'static str, String)> {
    let late = include_str!("late_originals.rs");
    let constant = |name: &str| {
        let from = late.find(&format!("const {name}: &str = \"")).unwrap();
        late[from..].split('"').nth(1).unwrap().to_owned()
    };
    let mut found = Vec::new();
    for source in [include_str!("original_delivery.rs"), late] {
        let source = source.split("#[cfg(test)]").next().unwrap();
        for (at, _) in source.match_indices("{DELIVERY_STOPPED}") {
            let start = source[..at].rfind('"').unwrap() + 1;
            let end = at + source[at..].find('"').unwrap();
            let function = source[..at]
                .rsplit("fn ")
                .next()
                .unwrap()
                .split('(')
                .next()
                .unwrap();
            let sql = source[start..end]
                .replace("{sources}", PAIRED_ORIGINAL_SOURCES)
                .replace("{paired}", PAIRED_ORIGINAL)
                .replace("{probe}", CIRCUIT_PROBE_AFTER_SQL)
                .replace("{ATTEMPT_PREFIX}", ATTEMPT_PREFIX)
                .replace("{LATE_SOURCES}", &constant("LATE_SOURCES"))
                .replace("{LATE_ELIGIBLE}", &constant("LATE_ELIGIBLE"));
            found.push((function, sql));
        }
    }
    found
}

#[test]
fn both_forms_agree_on_the_named_cases() -> Result<()> {
    let cases = Cases::new()?;
    let (id, other) = ("o-3", "o-6");
    let s = cases.of(id);
    assert_eq!(s, cases.of(other));
    let elsewhere = cases.of("o-1");
    let many = |count: usize, session: i64, id: &str| {
        (0..count).map(|_| refused(session, id)).collect::<Vec<_>>()
    };
    let check = |case: &str, turns: Vec<Turn<'_>>, stopped: &[&str]| -> Result<()> {
        cases.turns(&turns)?;
        assert_eq!(cases.compare(case)?, stopped, "{case}");
        cases.compare_uses(case)?;
        Ok(())
    };
    let with = |mut turns: Vec<Turn<'static>>, at: usize, change: &dyn Fn(&mut Turn<'static>)| {
        change(&mut turns[at]);
        turns
    };
    let after = |first: Vec<Turn<'static>>, then: Vec<Turn<'static>>| {
        first.into_iter().chain(then).collect::<Vec<_>>()
    };

    check("nothing", vec![], &[])?;
    // Five, six, seven, in a session with no completed turn and after one.
    for (count, stopped) in [(5, &[][..]), (6, &[id][..]), (7, &[id][..])] {
        check("no completed turn", many(count, s, id), stopped)?;
        check(
            "after a completed turn",
            after(vec![completed(s)], many(count, s, id)),
            stopped,
        )?;
        check(
            "before a completed turn",
            after(many(count, s, id), vec![completed(s)]),
            &[],
        )?;
        check(
            "around a completed turn",
            after(
                after(many(3, s, id), vec![completed(s)]),
                many(count, s, id),
            ),
            stopped,
        )?;
    }
    check(
        "both reasons count together",
        with(many(6, s, id), 2, &|t| t.reason = Some(NOT_SUBMITTED)),
        &[id],
    )?;

    // Another session: its refusals do not count, its completed turns do not free.
    check("refusals of another session", many(7, elsewhere, id), &[])?;
    check(
        "three here and three there",
        after(many(3, s, id), many(3, elsewhere, id)),
        &[],
    )?;
    check(
        "a completed turn of another session",
        after(many(6, s, id), vec![completed(elsewhere)]),
        &[id],
    )?;
    check(
        "two originals of one session",
        after(many(6, s, id), many(6, s, other)),
        &[id, other],
    )?;
    check(
        "ten refusals shared by two originals of one session",
        after(many(5, s, id), many(5, s, other)),
        &[],
    )?;

    // A refused turn that ends as completed afterwards, its reason still there.
    let ends = |count, at| with(many(count, s, id), at, &|t| t.status = "completed");
    check("the last of six completes later", ends(6, 5), &[])?;
    check("the third of six completes later", ends(6, 2), &[])?;
    check("the first of six completes later", ends(6, 0), &[])?;
    check("the first of seven completes later", ends(7, 0), &[id])?;
    check(
        "one of six is still running",
        with(many(6, s, id), 5, &|t| t.status = "running"),
        &[id],
    )?;

    // The order is the one of the turns, not of their times.
    let same = "2026-12-23T10:00:00+00:00";
    check(
        "the same time as the completed turn before them",
        after(
            vec![Turn {
                at: same,
                ..completed(s)
            }],
            many(6, s, id),
        ),
        &[id],
    )?;
    check(
        "the same time as the completed turn after them",
        after(
            many(6, s, id),
            vec![Turn {
                at: same,
                ..completed(s)
            }],
        ),
        &[],
    )?;
    check(
        "an earlier time than the completed turn before them",
        after(
            vec![Turn {
                at: "2027-01-01T00:00:00+00:00",
                ..completed(s)
            }],
            many(6, s, id),
        ),
        &[id],
    )?;

    // Missing and odd values.
    check("no root", with(many(6, s, id), 1, &|t| t.root = None), &[])?;
    check(
        "no reason",
        with(many(6, s, id), 1, &|t| t.reason = None),
        &[],
    )?;
    check(
        "another reason",
        with(many(6, s, id), 1, &|t| t.reason = Some(OTHER_REASON)),
        &[],
    )?;
    for root in ["", "null", "o-3", "\"\"", "\"nobody\"", " \"o-3\""] {
        check(
            "a root that names no original",
            many(6, s, id)
                .into_iter()
                .map(|turn| Turn {
                    root: Some(root.into()),
                    ..turn
                })
                .collect(),
            &[],
        )?;
        check(
            "such roots next to six good ones",
            after(
                many(6, s, id),
                many(7, s, id)
                    .into_iter()
                    .map(|turn| Turn {
                        root: Some(root.into()),
                        ..turn
                    })
                    .collect(),
            ),
            &[id],
        )?;
    }
    cases.turns(&many(6, s, id))?;
    {
        let conn = cases.store.conn.lock().unwrap();
        // Reasons and roots of turns that are not there.
        conn.execute("DELETE FROM turns WHERE id=?1", [FIRST])?;
        conn.execute(
            "INSERT OR REPLACE INTO turn_failure_reasons VALUES(?1,?2)",
            params![FIRST, NOT_RECORDED],
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO bot_state VALUES('execution_root:'||?1,?2)",
            params![FIRST, quoted(id)],
        )?;
    }
    assert!(cases.compare("a refusal without its turn")?.is_empty());
    cases.compare_uses("a refusal without its turn")?;

    // The schema refuses a null everywhere but in the two text keys.
    {
        let conn = cases.store.conn.lock().unwrap();
        for sql in [
            "UPDATE turns SET session_id=NULL",
            "UPDATE turn_failure_reasons SET reason=NULL",
            "UPDATE bot_state SET value=NULL",
            "UPDATE interaction_instructions SET session_id=NULL",
        ] {
            assert!(conn.execute(sql, []).is_err(), "{sql}");
        }
        conn.execute(
            "INSERT INTO bot_state(key,value) VALUES(NULL,?1)",
            [quoted(id)],
        )?;
        copies(
            &conn,
            "interaction_instructions",
            "o.id='o-3'",
            1,
            &[("id", "NULL"), ("input_id", "'s-1'"), ("sequence", "900")],
        )?;
    }
    check("a null original and no root for it", many(6, s, id), &[id])?;
    check(
        "a null original and roots that say null",
        many(6, s, id)
            .into_iter()
            .map(|turn| Turn {
                root: Some("null".into()),
                ..turn
            })
            .collect(),
        &["NULL"],
    )?;
    Ok(())
}

/// Random histories, always the same ones: few originals get most refusals, so
/// that the counts fall around six, and completed turns fall between them.
#[test]
fn both_forms_agree_on_generated_histories() -> Result<()> {
    let cases = Cases::new()?;
    let ids = (1..=ORIGINALS)
        .map(|k| format!("o-{k}"))
        .collect::<Vec<_>>();
    let mut state = 0x1927_u64;
    let mut pick = move |below: u64| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) % below
    };
    let (mut stopped, mut going, mut uses) = (0, 0, [0; 5]);
    for round in 0..300 {
        let hot = pick(ORIGINALS as u64);
        let busy = 1 + pick(60);
        let turns = (0..pick(60))
            .map(|_| {
                let id = &ids[if pick(4) > 0 {
                    hot
                } else {
                    pick(ORIGINALS as u64)
                } as usize];
                let own = cases.of(id);
                Turn {
                    session: if pick(12) > 0 {
                        own
                    } else {
                        cases.sessions[pick(3) as usize]
                    },
                    status: match pick(12 * busy) {
                        0..=11 => "completed",
                        12 | 13 => "running",
                        _ => "failed",
                    },
                    reason: match pick(12) {
                        0 => None,
                        1 => Some(OTHER_REASON),
                        2..=5 => Some(NOT_SUBMITTED),
                        _ => Some(NOT_RECORDED),
                    },
                    root: match pick(16) {
                        0 => None,
                        1 => Some("null".into()),
                        2 => Some(id.clone()),
                        _ => Some(quoted(id)),
                    },
                    at: ["2026-12-23T10:00:00+00:00", "2026-12-22T10:00:00+00:00"]
                        [pick(2) as usize],
                }
            })
            .collect::<Vec<_>>();
        cases.turns(&turns)?;
        let case = format!("round {round}");
        let found = cases.compare(&case)?.len();
        stopped += found;
        going += ORIGINALS as usize - found;
        for (sum, rows) in uses.iter_mut().zip(cases.compare_uses(&case)?) {
            *sum += rows;
        }
    }
    // Both answers came up often, and every statement had rows to compare.
    assert!(stopped > 100 && going > 1000, "{stopped} {going}");
    assert!(uses.iter().all(|rows| *rows > 300), "{uses:?}");
    Ok(())
}

/// When the count is read. A statement sees the store as it was at its first
/// row, whichever form it uses, and the loop reads its list whole, under the
/// store lock, before it delivers the first original of it. What is recorded
/// after that is in the next read for both forms.
#[test]
fn both_forms_read_a_refusal_recorded_during_a_pass_at_the_same_moment() -> Result<()> {
    let cases = Cases::new()?;
    let (first, second) = ("o-3", "o-6");
    let session = cases.of(second);
    let five = || (0..5).map(|_| refused(session, second)).collect::<Vec<_>>();
    let sixth = |conn: &Connection, id: i64| -> Result<()> {
        conn.execute(
            "INSERT INTO turns(id,session_id,from_user_id,prompt,status,started_at)
             VALUES(?1,?2,100,'case','failed','2026-12-23')",
            params![id, session],
        )?;
        conn.execute(
            "INSERT INTO turn_failure_reasons VALUES(?1,?2)",
            params![id, NOT_RECORDED],
        )?;
        conn.execute(
            "INSERT INTO bot_state VALUES('execution_root:'||?1,?2)",
            params![id, quoted(second)],
        )?;
        Ok(())
    };

    // Within one statement: another connection records the sixth refusal of the
    // second original after the first one was read.
    for form in [REFERENCE, DELIVERY_STOPPED] {
        cases.turns(&five())?;
        let sql = format!(
            "SELECT i.id,{form} FROM interaction_instructions i WHERE i.id IN (?1,?2) ORDER BY i.sequence"
        );
        let read = |after_first: &dyn Fn() -> Result<()>| -> Result<Vec<(String, bool)>> {
            let conn = cases.store.conn.lock().unwrap();
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query([first, second])?;
            let mut got = Vec::new();
            while let Some(row) = rows.next()? {
                got.push((row.get(0)?, row.get(1)?));
                if got.len() == 1 {
                    after_first()?;
                }
            }
            Ok(got)
        };
        let writer = Connection::open(cases.file.path())?;
        let during = read(&|| sixth(&writer, FIRST + 5))?;
        assert_eq!(during, [(first.into(), false), (second.into(), false)]);
        let next = read(&|| Ok(()))?;
        assert_eq!(next, [(first.into(), false), (second.into(), true)]);
    }

    // Across the pass: the list, then the refusal, then the delivery.
    let (_, sql) = uses()
        .into_iter()
        .find(|(place, _)| *place == "original_delivery_candidates")
        .unwrap();
    let list = |form: &str| -> Result<Vec<String>> {
        let conn = cases.store.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql.replace("{DELIVERY_STOPPED}", form))?;
        Ok(stmt
            .query_map(params![cases.cutoff, 100, FAR, 16, None::<String>], |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<_>>()?)
    };
    cases.turns(&five())?;
    let (old, new) = (list(REFERENCE)?, list(DELIVERY_STOPPED)?);
    assert_eq!(old, new);
    assert!(new.iter().any(|id| id == second));
    sixth(&cases.store.conn.lock().unwrap(), FIRST + 5)?;
    assert!(cases.store.original_delivery_stopped(second)?);
    let (old, new) = (list(REFERENCE)?, list(DELIVERY_STOPPED)?);
    assert_eq!(old, new);
    assert!(new.iter().all(|id| id != second));
    Ok(())
}

/// What the loop does with its list, by its own calls and with an original
/// that is refused for real. Neither the list nor the count is read again
/// before each delivery, so one whose sixth refusal another path records after
/// the list was read is still taken once more (#1953). The count never decided this
/// inside the loop: the list is the same with both forms.
#[test]
fn both_forms_give_the_loop_the_same_list_when_the_sixth_refusal_comes_after_it() -> Result<()> {
    let (_file, store, key, session) = fixture_store()?;
    let cutoff = store.original_delivery_cutoff(None)?;
    let (_, sql) = uses()
        .into_iter()
        .find(|(place, _)| *place == "original_delivery_candidates")
        .unwrap();
    let list = |form: &str| -> Result<Vec<String>> {
        let conn = store.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql.replace("{DELIVERY_STOPPED}", form))?;
        Ok(stmt
            .query_map(params![cutoff, 100, FAR, 16, None::<String>], |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<_>>()?)
    };
    let (original, mut local) = routed_original(&store, key, session, 71)?;
    let refuse = |local: i64| -> Result<()> {
        let input = store.interaction_instruction(&original.id, 100)?.unwrap();
        store.finish_routed_portable(
            &input,
            local,
            &json!({"phase":"not_submitted","reason":NOT_RECORDED}),
            None,
            None,
        )?;
        Ok(())
    };
    let again = || -> Result<i64> {
        assert!(store.interaction_recover_telegram_owner(&original.id, 100)?);
        let input = store.interaction_instruction(&original.id, 100)?.unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: input.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        Ok(store.begin_routed_portable(&input, &request)?.unwrap().0)
    };
    for _ in 0..4 {
        refuse(local)?;
        local = again()?;
    }
    refuse(local)?;
    // The loop reads its list: five refusals, both forms list the original.
    let old = list(REFERENCE)?;
    let read = store
        .original_delivery_candidates(100, &cutoff, None, 16)?
        .into_iter()
        .map(|candidate| candidate.id)
        .collect::<Vec<_>>();
    assert_eq!(old.len(), 1);
    assert_eq!(old[0], original.id);
    assert_eq!(old, read);
    // Another path tries it and records the sixth.
    refuse(again()?)?;
    assert!(store.original_delivery_stopped(&original.id)?);
    assert!(list(REFERENCE)?.is_empty() && list(DELIVERY_STOPPED)?.is_empty());
    // The loop comes to it: its delivery does not ask for the count.
    assert!(store.interaction_recover_telegram_owner(&read[0], 100)?);
    Ok(())
}
