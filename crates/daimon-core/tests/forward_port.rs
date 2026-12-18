//! Old-engine changes forward-ported to the core after the rewrite began
//! (docs/core-forward-port.md). Each test names the old-engine PR it
//! carries.

mod common;

use common::Sim;
use daimon_core::Store;
use daimon_core::ids::Timestamp;
use daimon_core::model::{RefusalReason, TurnResult};

/// Old engine #1549 (docs/core-forward-port.md): the wait before an original
/// refused before work is offered again doubles with each refusal of the same
/// original, up to the configured maximum, and the retry is never abandoned.
#[test]
fn retry_after_refusal_doubles_up_to_the_maximum() {
    let mut cfg = common::config();
    cfg.retry_backoff_ms = 1_000;
    cfg.retry_backoff_max_ms = 4_000;
    let mut s = Sim::with(cfg, Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "work");
    // Waits after the 1st..5th refusal: 1 s, 2 s, 4 s, then the 4 s maximum.
    for wait in [1_000, 2_000, 4_000, 4_000, 4_000] {
        let (turn, _) = s.take_prepare(&sid).expect("offered again");
        s.outcome(
            &sid,
            &turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
        assert_eq!(s.outcome_of(&id), "retained_unsent");
        s.advance(wait - 200);
        assert!(
            s.take_prepare(&sid).is_none(),
            "offered again before {wait} ms"
        );
        s.advance(400);
    }
    // Never abandoned: it is offered and served.
    s.serve(&sid, "done");
    assert_eq!(s.outcome_of(&id), "settled");
}

/// The person hears once, with the time as people read it (#1628), that the
/// message waits for quota.
#[test]
fn the_notice_of_a_refusal_names_the_reset_for_a_person() {
    for (reset, text) in [
        (4_102_455_599_000, "23:59 on 2099-12-31 (UTC-3)"),
        (4_107_555_600_000, "00:40 on 2100-03-01 (UTC-3)"),
    ] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "work");
        let (turn, _) = s.take_prepare(&sid).expect("offered");
        s.outcome(
            &sid,
            &turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Quota,
                reset: Some(Timestamp(reset)),
            },
        );
        let seen = format!("{:?}", s.obs());
        let want = format!("Your message is kept and is sent again at {text}.");
        assert_eq!(seen.matches(&want).count(), 1, "{seen}");
    }
}

/// A reset time given by the harness is used as it is.
#[test]
fn a_refusal_with_a_reset_time_waits_for_it() {
    let mut cfg = common::config();
    cfg.retry_backoff_ms = 1_000;
    cfg.retry_backoff_max_ms = 4_000;
    let mut s = Sim::with(cfg, Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "work");
    for _ in 0..3 {
        let (turn, _) = s.take_prepare(&sid).expect("offered again");
        let reset = Timestamp(s.now + 300);
        s.outcome(
            &sid,
            &turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Quota,
                reset: Some(reset),
            },
        );
        assert_eq!(s.outcome_of(&id), "retained_unsent");
        s.advance(400);
    }
    s.serve(&sid, "done");
    assert_eq!(s.outcome_of(&id), "settled");
}
