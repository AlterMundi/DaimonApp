//! Results of operations done outside the core, kept until the core has
//! recorded them (review of #1777, #1779 and #1798, round 4).
//!
//! A writer or host that acts outside the core (a Telegram send, edit,
//! reaction or topic creation; a check of a waiting goal's condition) learns
//! a result the moment the outside answers: done, proven not done, or perhaps
//! done. That answer is the only evidence there is, and asking the outside
//! again would repeat the operation. So every such writer keeps one rule:
//! the result is held in a [`PendingReports`] before the core is asked to
//! record it, and it leaves only once the core confirms the record. A record
//! that fails (a store write, a commit rolled back) is retried, the record
//! alone and never the operation, until it lands. A positive, a negative and
//! an uncertain result take the same path. While one is held the writer
//! starts nothing new outside: what it does next may depend on it.
//!
//! The core's side is idempotent. A report it has no place for any more (it
//! recorded it already, or something later settled the operation: a person
//! resolved it, a Stop withdrew it) is refused with a typed error that is not
//! a failure to write; [`PendingReports::record`] reads that as settled and
//! drops it. Only a failure to write ([`CoreError::unrecorded`]) keeps it.
//!
//! The reports live in memory, with the writer that made the operation. A
//! crash loses them with it: the core then still shows the operation in
//! flight (`sending`, `creating`, a check out), and its restart rule already
//! takes that as perhaps done and never repeats it.

use std::fmt;

use crate::engine::Core;
use crate::error::CoreError;
use crate::ids::Timestamp;

/// A known result of one operation done outside the core.
pub trait Report: Send + 'static {
    /// The operation and the step it reports (`"unsent d-1"`): one report
    /// per operation and step is held.
    fn operation(&self) -> String;

    /// Records it in the core.
    fn record(&self, core: &mut Core, now: Timestamp) -> Result<(), CoreError>;
}

/// The results a writer knows and the core has not recorded yet, in the
/// order they were learned.
pub struct PendingReports<R> {
    held: Vec<R>,
}

impl<R> Default for PendingReports<R> {
    fn default() -> Self {
        Self { held: Vec::new() }
    }
}

impl<R> fmt::Debug for PendingReports<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingReports")
            .field("held", &self.held.len())
            .finish()
    }
}

/// What one [`PendingReports::record`] did.
#[derive(Debug, Default)]
pub struct Recorded {
    /// Reports the core recorded now.
    pub recorded: usize,
    /// Reports the core had no place for (recorded already, or the operation
    /// settled otherwise), with its answer: dropped.
    pub settled: Vec<(String, CoreError)>,
    /// The report the core could not write, and why: it and every later one
    /// are kept for the next try.
    pub failed: Option<(String, CoreError)>,
}

impl<R: Report> PendingReports<R> {
    /// None held.
    pub fn new() -> Self {
        Self::default()
    }

    /// Holds a result as soon as it is known, before any record of it. A
    /// report of the same operation and step held already is replaced.
    pub fn hold(&mut self, report: R) {
        let operation = report.operation();
        self.held.retain(|r| r.operation() != operation);
        self.held.push(report);
    }

    /// Asks the core to record every report held, oldest first. A report
    /// leaves when it is recorded or settled; the first that cannot be
    /// written stops the pass, and it and the rest are kept.
    pub fn record(&mut self, core: &mut Core, now: Timestamp) -> Recorded {
        let mut out = Recorded::default();
        let mut held = std::mem::take(&mut self.held).into_iter();
        for report in held.by_ref() {
            match report.record(core, now) {
                Ok(()) => out.recorded += 1,
                Err(e) if e.unrecorded() => {
                    out.failed = Some((report.operation(), e));
                    self.held.push(report);
                    break;
                }
                Err(e) => out.settled.push((report.operation(), e)),
            }
        }
        self.held.extend(held);
        out
    }

    /// Whether a report of this operation and step is held.
    pub fn holds(&self, operation: &str) -> bool {
        self.held.iter().any(|r| r.operation() == operation)
    }

    /// Whether none is held.
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// How many are held.
    pub fn len(&self) -> usize {
        self.held.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{CoreConfig, NewConversation};
    use crate::ids::{ConversationId, HumanId};
    use crate::model::Embodiment;
    use crate::store::Store;

    /// Creates a conversation: the simplest record that commits.
    struct Create(&'static str);

    impl Report for Create {
        fn operation(&self) -> String {
            format!("create {}", self.0)
        }

        fn record(&self, core: &mut Core, now: Timestamp) -> Result<(), CoreError> {
            core.create_conversation(
                now,
                NewConversation {
                    id: ConversationId::new(self.0),
                    owner: "test".into(),
                    participants: vec![HumanId::new("100")],
                    workspace: format!("/w/{}", self.0),
                    embodiment: Embodiment {
                        being: "b".into(),
                        embodiment: "e".into(),
                    },
                    arbiter: false,
                },
            )
        }
    }

    fn core() -> Core {
        let store = Store::memory().unwrap_or_else(|e| panic!("{e}"));
        Core::open(store, CoreConfig::default(), Timestamp(1_000)).unwrap_or_else(|e| panic!("{e}"))
    }

    /// A failed write keeps the report and the ones after it, in order; the
    /// next pass records them, and a report already recorded (the core
    /// refuses it as existing) is settled, never kept forever.
    #[test]
    fn a_failed_record_is_kept_and_retried_alone() {
        let mut core = core();
        let mut reports = PendingReports::new();
        reports.hold(Create("a"));
        reports.hold(Create("b"));
        core.inject_commit_failures(1);
        let first = reports.record(&mut core, Timestamp(2_000));
        assert_eq!(first.recorded, 0);
        assert!(first.failed.is_some());
        assert_eq!(reports.len(), 2);
        assert!(reports.holds("create a") && reports.holds("create b"));
        let second = reports.record(&mut core, Timestamp(3_000));
        assert_eq!(second.recorded, 2);
        assert!(reports.is_empty());
        reports.hold(Create("a"));
        let again = reports.record(&mut core, Timestamp(4_000));
        assert_eq!(again.recorded, 0);
        assert_eq!(again.settled.len(), 1, "{again:?}");
        assert!(reports.is_empty());
    }

    /// The same operation and step is held once.
    #[test]
    fn one_report_per_operation() {
        let mut reports = PendingReports::new();
        reports.hold(Create("a"));
        reports.hold(Create("a"));
        assert_eq!(reports.len(), 1);
    }
}
