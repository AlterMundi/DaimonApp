use super::{ONE_REQUEST, REQUESTS, REVOKED, UNDELIVERED};
use crate::{FlagError, FlagStore};

/// What is read for each event is found by a key: no step goes through a whole
/// table, so an event costs the same with a day of history or with a year.
#[test]
fn an_event_reads_no_whole_table() -> Result<(), FlagError> {
    let store = FlagStore::memory()?;
    let request = format!("{REQUESTS} {ONE_REQUEST}");
    for (sql, args) in [(request.as_str(), 3), (REVOKED, 1), (UNDELIVERED, 1)] {
        let mut plan = store.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let steps = plan
            .query_map(rusqlite::params_from_iter(vec!["x"; args]), |r| {
                r.get::<_, String>(3)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        assert!(steps.iter().any(|s| s.starts_with("SEARCH")), "{steps:?}");
        assert!(!steps.iter().any(|s| s.starts_with("SCAN")), "{steps:?}");
    }
    Ok(())
}
