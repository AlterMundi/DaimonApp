//! A topic whose console cannot start, or whose turns keep failing, raises one
//! alert to the daimon's own general (integrating) conversation per episode,
//! and one resolution once a turn there completes again. The human-facing
//! notice and the Alerts incident stay those of the turn-failure guard; this
//! journal only decides what the daimon is told and when. It observes settled
//! turns: it starts, retries or replays no work in the failing topic.
use super::*;

/// Consecutive failed turns that open an episode when the console could not
/// start or was held by a dialog (#Refactor, 2026-12-09: every turn failed at
/// start for almost three hours and nobody was told).
pub(crate) const CONSOLE_FAILURE_STREAK: usize = 2;
/// Any other run of failed turns uses the turn-failure guard's threshold.
pub(crate) const FAILURE_STREAK: usize = super::turn_failure_guard::FAILURE_STREAK;
/// The streak must be recent and fall within this window.
pub(crate) const WINDOW_SECONDS: i64 = super::turn_failure_guard::FAILURE_WINDOW_SECONDS;
const RECENT_TURNS: i64 = 4000;

/// A failure class that means the console itself could not take the turn: it
/// exited or failed at start, or a dialog/login held its composer.
pub(crate) fn console_blocked(reason: &str) -> bool {
    [
        "start_failed",
        "console_exited",
        "permission_waiting",
        "dialog",
        "quota_menu",
        "login",
        // Every turn of the topic fails before reaching Claude until its
        // native session is found again: announce at the second one.
        "topic_native_session_unavailable",
    ]
    .iter()
    .any(|class| reason.contains(class))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TopicAlertStage {
    Open,
    Resolved,
}

impl TopicAlertStage {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
        }
    }
}

/// One alert stage the daimon has not been told yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TopicFailureAlert {
    pub incident: String,
    pub stage: TopicAlertStage,
    pub session: i64,
    pub chat_id: i64,
    pub thread_id: i64,
    pub title: Option<String>,
    pub reason: String,
    pub failures: i64,
    pub first_failed_at: i64,
    pub last_failed_at: i64,
    /// The packet retained for this stage, once built; reused verbatim so a
    /// requeue never changes the delivery's content.
    pub body: Option<String>,
}

fn parse(at: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|t| t.timestamp())
}

impl Store {
    pub(super) fn init_topic_failure_alerts(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS topic_failure_alerts(
                   incident TEXT PRIMARY KEY,session_id INTEGER NOT NULL,human_id INTEGER NOT NULL,
                   first_turn INTEGER NOT NULL,last_turn INTEGER NOT NULL,failures INTEGER NOT NULL,
                   reason TEXT NOT NULL,first_failed_at INTEGER NOT NULL,last_failed_at INTEGER NOT NULL,
                   opened_at INTEGER NOT NULL,resolved_at INTEGER,
                   open_body TEXT,open_done INTEGER NOT NULL DEFAULT 0,
                   resolved_body TEXT,resolved_done INTEGER NOT NULL DEFAULT 0);
                 CREATE INDEX IF NOT EXISTS topic_failure_alerts_open
                   ON topic_failure_alerts(session_id) WHERE resolved_at IS NULL;",
            )?;
        Ok(())
    }

    /// Open, refresh or resolve episodes for the human's topics (never the
    /// general conversation itself, which cannot be told about its own
    /// console) and return the stages the daimon still has to be told.
    pub(crate) fn topic_failure_alerts_prepare(
        &self,
        human: i64,
        general_session: Option<i64>,
        now: i64,
    ) -> Result<Vec<TopicFailureAlert>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let sessions: Vec<i64> = {
            let mut q = tx.prepare(
                "SELECT session_id FROM topic_failure_alerts WHERE human_id=?1 AND resolved_at IS NULL
                 UNION
                 SELECT DISTINCT t.session_id FROM turns t JOIN sessions s ON s.id=t.session_id
                 WHERE t.id>=(SELECT COALESCE(MAX(id),0)-?2 FROM turns)
                   AND t.status='failed' AND s.creator_user_id=?1 AND t.from_user_id=?1",
            )?;
            q.query_map(params![human, RECENT_TURNS], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for session in sessions {
            if Some(session) == general_session {
                continue;
            }
            let open: Option<(String, i64)> = tx
                .query_row(
                    "SELECT incident,first_turn FROM topic_failure_alerts
                     WHERE session_id=?1 AND human_id=?2 AND resolved_at IS NULL",
                    params![session, human],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((incident, first)) = open {
                let completed: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM turns WHERE session_id=?1 AND id>=?2 AND status='completed')",
                    params![session, first],
                    |r| r.get(0),
                )?;
                if completed {
                    tx.execute(
                        "UPDATE topic_failure_alerts SET resolved_at=?2 WHERE incident=?1",
                        params![incident, now],
                    )?;
                } else {
                    // Later failures of the same episode refresh it; the daimon
                    // is not told again.
                    tx.execute(
                        "UPDATE topic_failure_alerts SET
                           failures=failures+(SELECT COUNT(*) FROM turns WHERE session_id=?2 AND status='failed' AND id>last_turn),
                           last_turn=COALESCE((SELECT MAX(id) FROM turns WHERE session_id=?2 AND status='failed'),last_turn)
                         WHERE incident=?1",
                        params![incident, session],
                    )?;
                }
                continue;
            }
            let latest: Vec<(i64, String, Option<String>, Option<String>)> = {
                let mut q = tx.prepare(
                    "SELECT t.id,t.status,t.completed_at,r.reason FROM turns t
                     LEFT JOIN turn_failure_reasons r ON r.turn_id=t.id
                     WHERE t.session_id=?1 AND t.status IN ('completed','failed')
                     ORDER BY t.id DESC LIMIT ?2",
                )?;
                q.query_map(params![session, FAILURE_STREAK as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<rusqlite::Result<_>>()?
            };
            let reason = latest
                .first()
                .and_then(|(_, _, _, reason)| reason.clone())
                .unwrap_or_else(|| "unclassified".into());
            let streak = if console_blocked(&reason) {
                CONSOLE_FAILURE_STREAK
            } else {
                FAILURE_STREAK
            };
            if latest.len() < streak
                || latest[..streak]
                    .iter()
                    .any(|(_, status, _, _)| status != "failed")
            {
                continue;
            }
            let (Some(newest), Some(oldest)) = (
                latest[0].2.as_deref().and_then(parse),
                latest[streak - 1].2.as_deref().and_then(parse),
            ) else {
                continue;
            };
            if now - newest > WINDOW_SECONDS || newest - oldest > WINDOW_SECONDS {
                continue;
            }
            let first = latest[streak - 1].0;
            tx.execute(
                "INSERT OR IGNORE INTO topic_failure_alerts
                   (incident,session_id,human_id,first_turn,last_turn,failures,reason,
                    first_failed_at,last_failed_at,opened_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    format!("topic-failures-{session}-{first}"),
                    session,
                    human,
                    first,
                    latest[0].0,
                    streak as i64,
                    reason,
                    oldest,
                    newest,
                    now
                ],
            )?;
        }
        // The newest failure time and reason follow the episode.
        tx.execute(
            "UPDATE topic_failure_alerts SET
               last_failed_at=COALESCE((SELECT CAST(strftime('%s',t.completed_at) AS INTEGER) FROM turns t
                 WHERE t.id=topic_failure_alerts.last_turn),last_failed_at),
               reason=COALESCE((SELECT r.reason FROM turn_failure_reasons r
                 WHERE r.turn_id=topic_failure_alerts.last_turn),reason)
             WHERE human_id=?1 AND resolved_at IS NULL",
            [human],
        )?;
        // A resolution is only told when the opening was; an episode that
        // ended before the daimon was told needs no message at all.
        tx.execute(
            "UPDATE topic_failure_alerts SET open_done=1,resolved_done=1
             WHERE human_id=?1 AND resolved_at IS NOT NULL AND open_body IS NULL",
            [human],
        )?;
        let due = {
            let mut q = tx.prepare(
                "SELECT a.incident,CASE WHEN a.open_done=0 THEN 'open' ELSE 'resolved' END,
                        a.session_id,s.chat_id,s.thread_id,s.session_title,a.reason,a.failures,
                        a.first_failed_at,a.last_failed_at,
                        CASE WHEN a.open_done=0 THEN a.open_body ELSE a.resolved_body END
                 FROM topic_failure_alerts a JOIN sessions s ON s.id=a.session_id
                 WHERE a.human_id=?1 AND (a.open_done=0 OR (a.resolved_at IS NOT NULL AND a.resolved_done=0))
                 ORDER BY a.opened_at,a.incident",
            )?;
            q.query_map([human], |r| {
                Ok(TopicFailureAlert {
                    incident: r.get(0)?,
                    stage: if r.get::<_, String>(1)? == "open" {
                        TopicAlertStage::Open
                    } else {
                        TopicAlertStage::Resolved
                    },
                    session: r.get(2)?,
                    chat_id: r.get(3)?,
                    thread_id: r.get(4)?,
                    title: r.get(5)?,
                    reason: r.get(6)?,
                    failures: r.get(7)?,
                    first_failed_at: r.get(8)?,
                    last_failed_at: r.get(9)?,
                    body: r.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(due)
    }

    /// Retain the packet of one stage the first time it is built and return
    /// the retained one, so every attempt carries the same content.
    pub(crate) fn topic_failure_alert_body(
        &self,
        incident: &str,
        stage: TopicAlertStage,
        body: &str,
    ) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let column = match stage {
            TopicAlertStage::Open => "open_body",
            TopicAlertStage::Resolved => "resolved_body",
        };
        conn.execute(
            &format!(
                "UPDATE topic_failure_alerts SET {column}=?2 WHERE incident=?1 AND {column} IS NULL"
            ),
            params![incident, body],
        )?;
        conn.query_row(
            &format!("SELECT {column} FROM topic_failure_alerts WHERE incident=?1"),
            [incident],
            |r| r.get(0),
        )
        .optional()?
        .flatten()
        .context("Topic failure alert missing")
    }

    /// The daimon was told (or its one delivery settled otherwise): this
    /// stage is never offered again.
    pub(crate) fn topic_failure_alert_done(
        &self,
        incident: &str,
        stage: TopicAlertStage,
    ) -> Result<()> {
        let column = match stage {
            TopicAlertStage::Open => "open_done",
            TopicAlertStage::Resolved => "resolved_done",
        };
        self.conn.lock().expect("store mutex poisoned").execute(
            &format!("UPDATE topic_failure_alerts SET {column}=1 WHERE incident=?1"),
            [incident],
        )?;
        Ok(())
    }
}

#[cfg(test)]
impl Store {
    /// A settled turn of a topic with its worker failure reason (fixtures).
    pub(crate) fn settled_turn_for_test(
        &self,
        key: SessionKey,
        human: i64,
        status: &str,
        reason: Option<&str>,
    ) -> Result<i64> {
        let session = self.get_session(key)?.context("Session missing")?.id;
        let request = TurnRequest {
            session_key: key,
            from_user_id: human,
            prompt: "synthetic".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let id = self.record_turn_started(session, &request)?;
        self.record_turn_finished(id, status, None)?;
        if let Some(reason) = reason {
            let conn = self.conn.lock().expect("store mutex poisoned");
            super::turn_failure_guard::retain_failure_reason_on(
                &conn,
                id,
                &serde_json::json!({"phase":"not_submitted","reason":reason}),
            )?;
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (tempfile::NamedTempFile, Store, i64, i64) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let topic = store
            .ensure_session(
                SessionKey::new(100, Some(7)),
                100,
                &super::super::tests::defaults(),
            )
            .unwrap();
        let general = store
            .ensure_session(
                SessionKey::new(100, Some(1)),
                100,
                &super::super::tests::defaults(),
            )
            .unwrap();
        (file, store, topic.id, general.id)
    }

    fn turn(store: &Store, thread: i64, status: &str, reason: Option<&str>) -> i64 {
        let request = TurnRequest {
            session_key: SessionKey::new(100, Some(thread)),
            from_user_id: 100,
            prompt: "synthetic".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let session = store.get_session(request.session_key).unwrap().unwrap().id;
        let id = store.record_turn_started(session, &request).unwrap();
        store.record_turn_finished(id, status, None).unwrap();
        if let Some(reason) = reason {
            let conn = store.conn.lock().unwrap();
            super::super::turn_failure_guard::retain_failure_reason_on(
                &conn,
                id,
                &json!({"phase":"not_submitted","reason":reason}),
            )
            .unwrap();
        }
        id
    }

    #[test]
    fn console_start_failures_alert_the_daimon_once_and_resolve_once() {
        let (_file, store, topic, general) = fixture();
        let now = Utc::now().timestamp();
        let start = "console_unit_start_failed";
        turn(&store, 7, "completed", None);
        turn(&store, 7, "failed", Some(start));
        assert!(
            store
                .topic_failure_alerts_prepare(100, Some(general), now)
                .unwrap()
                .is_empty(),
            "One failed start is not an episode"
        );
        turn(&store, 7, "failed", Some(start));
        let due = store
            .topic_failure_alerts_prepare(100, Some(general), now)
            .unwrap();
        assert_eq!(due.len(), 1, "Two failed console starts open an episode");
        let open = &due[0];
        assert_eq!(open.stage, TopicAlertStage::Open);
        assert_eq!(open.session, topic);
        assert_eq!(open.reason, start);
        assert_eq!(open.failures, 2);
        assert_eq!(open.body, None);

        // The packet is retained once; a rebuilt one never replaces it.
        assert_eq!(
            store
                .topic_failure_alert_body(&open.incident, open.stage, "first")
                .unwrap(),
            "first"
        );
        assert_eq!(
            store
                .topic_failure_alert_body(&open.incident, open.stage, "second")
                .unwrap(),
            "first"
        );
        store
            .topic_failure_alert_done(&open.incident, open.stage)
            .unwrap();
        for _ in 0..4 {
            turn(&store, 7, "failed", Some(start));
            assert!(
                store
                    .topic_failure_alerts_prepare(100, Some(general), now)
                    .unwrap()
                    .is_empty(),
                "Later failures of the episode do not tell the daimon again"
            );
        }
        turn(&store, 7, "completed", None);
        let resolved = store
            .topic_failure_alerts_prepare(100, Some(general), now)
            .unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].stage, TopicAlertStage::Resolved);
        assert_eq!(resolved[0].incident, open.incident);
        assert_eq!(resolved[0].failures, 6);
        store
            .topic_failure_alert_done(&open.incident, TopicAlertStage::Resolved)
            .unwrap();
        assert!(
            store
                .topic_failure_alerts_prepare(100, Some(general), now)
                .unwrap()
                .is_empty()
        );
        // A later run is a new episode.
        turn(&store, 7, "failed", Some("console_permission_waiting"));
        turn(&store, 7, "failed", Some("console_permission_waiting"));
        let again = store
            .topic_failure_alerts_prepare(100, Some(general), now)
            .unwrap();
        assert_eq!(again.len(), 1);
        assert_ne!(again[0].incident, open.incident);
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM incoming_updates", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0,
            "The alert starts no work in the failing topic"
        );
    }

    #[test]
    fn an_unavailable_native_session_is_announced_at_the_second_failure() {
        let (_file, store, topic, general) = fixture();
        let now = Utc::now().timestamp();
        let unavailable = "topic_native_session_unavailable";
        turn(&store, 7, "completed", None);
        turn(&store, 7, "failed", Some(unavailable));
        assert!(
            store
                .topic_failure_alerts_prepare(100, Some(general), now)
                .unwrap()
                .is_empty()
        );
        turn(&store, 7, "failed", Some(unavailable));
        let due = store
            .topic_failure_alerts_prepare(100, Some(general), now)
            .unwrap();
        assert_eq!(due.len(), 1, "Two in a row open an episode for the daimon");
        assert_eq!(due[0].stage, TopicAlertStage::Open);
        assert_eq!(due[0].session, topic);
        assert_eq!(due[0].reason, unavailable);
        assert_eq!(due[0].failures, 2);
    }

    #[test]
    fn other_failures_need_three_and_stale_or_general_failures_raise_nothing() {
        let (_file, store, _topic, general) = fixture();
        let now = Utc::now().timestamp();
        turn(&store, 7, "failed", Some("console_writer_busy"));
        turn(&store, 7, "failed", Some("console_writer_busy"));
        assert!(
            store
                .topic_failure_alerts_prepare(100, Some(general), now)
                .unwrap()
                .is_empty(),
            "Two ordinary failures are not an episode"
        );
        assert!(
            store
                .topic_failure_alerts_prepare(100, Some(general), now + WINDOW_SECONDS + 60)
                .unwrap()
                .is_empty(),
            "An old streak is not announced as current"
        );
        turn(&store, 7, "failed", Some("console_writer_busy"));
        assert_eq!(
            store
                .topic_failure_alerts_prepare(100, Some(general), now)
                .unwrap()
                .len(),
            1
        );
        // The general conversation is never told about its own console.
        turn(&store, 1, "failed", Some("console_unit_start_failed"));
        turn(&store, 1, "failed", Some("console_unit_start_failed"));
        let due = store
            .topic_failure_alerts_prepare(100, Some(general), now)
            .unwrap();
        assert!(due.iter().all(|alert| alert.session != general));
        // Another human's topics are not observed.
        assert!(
            store
                .topic_failure_alerts_prepare(200, None, now)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_episode_that_ends_before_the_daimon_is_told_stays_quiet() {
        let (_file, store, _topic, general) = fixture();
        let now = Utc::now().timestamp();
        turn(&store, 7, "failed", Some("console_start_failed"));
        turn(&store, 7, "failed", Some("console_start_failed"));
        assert_eq!(
            store
                .topic_failure_alerts_prepare(100, Some(general), now)
                .unwrap()
                .len(),
            1
        );
        turn(&store, 7, "completed", None);
        assert!(
            store
                .topic_failure_alerts_prepare(100, Some(general), now)
                .unwrap()
                .is_empty(),
            "No opening was told, so there is nothing to resolve"
        );
    }
}
