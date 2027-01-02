use super::{
    EVENTS_OF, IN_STATE, NOT_RECEIVED, OF_STATE, ONE_REQUEST, OPEN_OF, REQUESTS, REVOKED,
    UNANSWERED, UNDELIVERED, events_sql, obligations_sql,
};
use crate::store::unapplied_sql;
use crate::{FlagError, FlagStore};

fn steps(store: &FlagStore, sql: &str, args: usize) -> Result<Vec<String>, FlagError> {
    let mut plan = store.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let steps = plan
        .query_map(rusqlite::params_from_iter(vec!["x"; args]), |r| {
            r.get::<_, String>(3)
        })?
        .collect::<Result<_, _>>()?;
    Ok(steps)
}

/// What is read for each event is found by a key: no step goes through a whole
/// table, so an event costs the same with a day of history or with a year.
#[test]
fn an_event_reads_no_whole_table() -> Result<(), FlagError> {
    let store = FlagStore::memory()?;
    let request = format!("{REQUESTS} {ONE_REQUEST}");
    for (sql, args) in [(request.as_str(), 3), (REVOKED, 1), (UNDELIVERED, 1)] {
        let steps = steps(&store, sql, args)?;
        assert!(steps.iter().any(|s| s.starts_with("SEARCH")), "{steps:?}");
        assert!(!steps.iter().any(|s| s.starts_with("SCAN")), "{steps:?}");
    }
    Ok(())
}

/// What is asked again and again while nothing happens reads what is open, and
/// not the history: each with its own index.
#[test]
fn what_waits_is_read_by_its_index() -> Result<(), FlagError> {
    let store = FlagStore::memory()?;
    for (sql, args, index) in [
        (EVENTS_OF.into(), 1, "obligation_events_by_obligation"),
        (obligations_sql(OF_STATE), 1, "obligations_by_state"),
        (obligations_sql(OPEN_OF), 1, "obligations_open_of"),
        (obligations_sql(UNANSWERED), 1, "obligations_by_state"),
        (
            obligations_sql(UNANSWERED),
            1,
            "obligation_events_by_obligation",
        ),
        (events_sql(NOT_RECEIVED), 0, "obligation_events_undelivered"),
        (format!("{REQUESTS} {IN_STATE}"), 1, "requests_by_state"),
        (unapplied_sql(), 1, "journal_unapplied"),
    ] {
        let steps = steps(&store, &sql, args)?;
        assert!(
            steps.iter().any(|s| s.contains(index)),
            "{index}: {steps:?}"
        );
        // The index of what has no receipt holds only those: it is read whole.
        assert!(
            !steps
                .iter()
                .any(|s| s.starts_with("SCAN") && !s.contains("obligation_events_undelivered")),
            "{index}: {steps:?}"
        );
    }
    Ok(())
}
