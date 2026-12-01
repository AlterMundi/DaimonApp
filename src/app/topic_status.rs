//! Read-only Telegram topic status, using the selected harness's own observations.
use super::*;
use crate::{codex_history::read_thread_runtime, limits::RateLimitWindow};
use serde_json::Value;

const UNKNOWN: &str = "not reported";

#[derive(Default)]
struct Execution {
    harness: &'static str,
    state: String,
    next_model: Option<String>,
    next_effort: Option<String>,
    observed_model: Option<String>,
    observed_effort: Option<String>,
    approval: Option<String>,
    sandbox: Option<String>,
    context: Option<String>,
    short_quota: Option<String>,
    weekly_quota: Option<String>,
    subscription: Option<String>,
    goal: Option<String>,
}

impl Execution {
    fn render(self, cwd: &Path, activity: Option<&str>) -> String {
        let mut text = format!(
            "- Harness: {}\n- State: {}\n- Working directory: {}",
            self.harness,
            self.state,
            literal(&cwd.display().to_string())
        );
        for (label, value) in [
            ("Next model", self.next_model.as_deref()),
            ("Next effort", self.next_effort.as_deref()),
            ("Observed model", self.observed_model.as_deref()),
            ("Observed effort", self.observed_effort.as_deref()),
            ("Approval", self.approval.as_deref()),
            ("Sandbox", self.sandbox.as_deref()),
            ("Context used", self.context.as_deref()),
            ("Session quota", self.short_quota.as_deref()),
            ("Weekly quota", self.weekly_quota.as_deref()),
            ("Claude subscription", self.subscription.as_deref()),
            ("Current activity", activity),
            ("Goal", self.goal.as_deref()),
        ] {
            text.push_str(&format!(
                "\n- {label}: {}",
                literal(value.unwrap_or(UNKNOWN))
            ));
        }
        text
    }
}

fn literal(value: &str) -> String {
    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let mut line: String = chars.by_ref().take(650).collect();
    if chars.next().is_some() {
        line.push('…');
    }
    presentation::escape_markdown_label(&line)
}

fn quota(available: Option<f64>, reset: Option<i64>) -> Option<String> {
    let available = available?.clamp(0., 100.);
    let mut text = format!("{available:.0}% available");
    if let Some(reset) = reset.and_then(|time| DateTime::from_timestamp(time, 0)) {
        text.push_str(&format!(" · resets {} UTC", reset.format("%b %d %H:%M")));
    }
    Some(text)
}

fn codex_quota(window: &RateLimitWindow) -> Option<String> {
    quota(
        window.used_percent.map(|percent| 100. - percent),
        window.resets_at,
    )
}

fn portable_quota(runtime: &Value, window: &str) -> Option<String> {
    quota(
        runtime[format!("{window}_available_percent")].as_f64(),
        runtime[format!("{window}_resets_at")].as_i64(),
    )
}

fn portable_subscription(status: &execution_status::ClaudeSubscriptionStatus) -> String {
    let mut label = format!("{} · {}", status.account, status.state.unwrap_or(UNKNOWN));
    if let Some(expiry) = status
        .expires
        .and_then(|time| DateTime::from_timestamp(time, 0))
    {
        label.push_str(&format!(
            " · expires {} UTC",
            expiry.format("%Y-%m-%d %H:%M")
        ));
    }
    label
}

fn describe_goal(status: Option<&str>, objective: Option<&str>) -> Option<String> {
    Some(format!("{} · {}", status?, objective?))
}

impl App {
    pub(super) async fn send_topic_status(
        &self,
        key: SessionKey,
        human: i64,
        message: &Message,
    ) -> Result<()> {
        let session = self.ensure_session(key, human)?;
        let store = &self.shared.store;
        let portable = self.shared.config.interaction.as_ref().and_then(|profile| {
            routing::portable_topic(&self.shared, key).map(|(engine, _)| (profile, engine))
        });
        if store.topic_publication_owner(key)? != Some(human) {
            // Allowed participants retain basic topic status. Account, goal,
            // activity and delivery observations belong to the paired owner.
            let (heading, harness) = match portable {
                Some((_, engine)) => (
                    format!(
                        "**Current Telegram session:** {}",
                        literal(&session_title_label(&session, &message.chat))
                    ),
                    model_selection::harness_label(engine),
                ),
                None => (format_session_status(&session, &message.chat), "Codex"),
            };
            let details = Execution {
                harness,
                state: if session.busy { "busy" } else { "idle" }.into(),
                next_model: if portable.is_none() {
                    session.model
                } else {
                    None
                },
                next_effort: if portable.is_none() {
                    session.reasoning_effort
                } else {
                    None
                },
                approval: if portable.is_none() {
                    Some(session.approval_policy)
                } else {
                    None
                },
                sandbox: if portable.is_none() {
                    Some(session.sandbox_mode)
                } else {
                    None
                },
                ..Execution::default()
            };
            return self
                .publish_topic_status(
                    message,
                    &format!("{heading}\n{}", details.render(&session.cwd, None)),
                )
                .await;
        }
        let (session, harness, mut text, details) = if let Some((profile, engine)) = portable {
            let runtime = execution_status::portable_runtime(&self.shared, profile, engine).await;
            let subscription = runtime.subscription.as_ref().map(portable_subscription);
            let runtime = runtime.for_topic(Some(session.id));
            let next =
                model_selection::next_turn_from_runtime(&self.shared, key, engine, &runtime)?;
            let (started, queued) =
                store.routed_portable_status(session.id, human, engine.name())?;
            let state = match started {
                Some(started) => {
                    let elapsed = DateTime::parse_from_rfc3339(&started)
                        .ok()
                        .map(|time| (Utc::now().timestamp() - time.timestamp()).max(0));
                    match elapsed {
                        Some(seconds) => format!("working · {}m {}s", seconds / 60, seconds % 60),
                        None => "working".into(),
                    }
                }
                None => "idle".into(),
            };
            let goal = match store.gateway_goal(key, human)? {
                Some(goal) => describe_goal(goal["status"].as_str(), goal["objective"].as_str()),
                None => Some("none".into()),
            };
            let observed_model = store.last_native_model(session.id, human, engine.name())?;
            let details = Execution {
                harness: model_selection::harness_label(engine),
                state: format!("{state} · messages waiting: {queued}"),
                next_model: next.model,
                next_effort: next.effort,
                observed_model,
                short_quota: portable_quota(&runtime, "session"),
                weekly_quota: portable_quota(&runtime, "weekly"),
                subscription,
                goal,
                ..Execution::default()
            };
            let title = session_title_label(&session, &message.chat);
            (
                session,
                engine.name(),
                format!("**Current Telegram session:** {}", literal(&title)),
                details,
            )
        } else {
            let session = self.resolve_session_codex_binding(session)?;
            let thread = session.codex_thread_id.as_deref();
            let runtime = thread.and_then(|thread| {
                read_thread_runtime(&default_codex_home(), thread)
                    .ok()
                    .flatten()
            });
            let bounded = Duration::from_secs(3);
            let (goal, rates) = tokio::join!(
                async {
                    match thread {
                        Some(thread) => {
                            match tokio::time::timeout(bounded, self.shared.codex.get_goal(thread))
                                .await
                            {
                                Ok(Ok(Some(goal))) => {
                                    describe_goal(Some(&goal.status), Some(&goal.objective))
                                }
                                Ok(Ok(None)) => Some("none".into()),
                                _ => None,
                            }
                        }
                        None => Some("none".into()),
                    }
                },
                tokio::time::timeout(bounded, self.shared.codex.read_rate_limits())
            );
            let rates = rates.ok().and_then(Result::ok).flatten();
            let details = Execution {
                harness: "Codex",
                state: if session.busy {
                    "busy"
                } else if let Some(state) = runtime.as_ref().and_then(|r| r.activity_state) {
                    state.status_label()
                } else if thread.is_some() {
                    "idle in Gateway · native state not reported"
                } else {
                    "idle"
                }
                .into(),
                next_model: session
                    .model
                    .clone()
                    .or_else(|| self.shared.config.codex.default_model.clone()),
                next_effort: session
                    .reasoning_effort
                    .clone()
                    .or_else(|| self.shared.config.codex.default_reasoning_effort.clone()),
                observed_model: runtime.as_ref().and_then(|r| r.model.clone()),
                observed_effort: runtime.as_ref().and_then(|r| r.reasoning_effort.clone()),
                approval: runtime
                    .as_ref()
                    .and_then(|r| r.approval_policy.clone())
                    .or_else(|| Some(session.approval_policy.clone())),
                sandbox: runtime
                    .as_ref()
                    .and_then(|r| r.sandbox_mode.clone())
                    .or_else(|| Some(session.sandbox_mode.clone())),
                context: runtime.as_ref().and_then(|r| {
                    Some(format!(
                        "last input: {} / {} tokens",
                        r.last_input_tokens?, r.context_window?
                    ))
                }),
                short_quota: rates
                    .as_ref()
                    .and_then(|r| r.primary.as_ref())
                    .and_then(codex_quota),
                weekly_quota: rates
                    .as_ref()
                    .and_then(|r| r.secondary.as_ref())
                    .and_then(codex_quota),
                subscription: None,
                goal,
            };
            let heading = format_session_status(&session, &message.chat);
            (session, "codex", heading, details)
        };
        let activity = store.topic_status_activity(session.id, human, harness)?;
        text.push('\n');
        text.push_str(&details.render(&session.cwd, activity.as_deref()));

        let recovery = store.goal_recovery_summary_if_owned(human, key)?;
        if let Some(latest) = recovery.as_ref().map(|value| &value["recovery"]["latest"])
            && let Some(state) = latest["state"].as_str()
        {
            let enabled = recovery
                .as_ref()
                .and_then(|r| r["recovery"]["effective_enabled"].as_bool());
            let availability = match enabled {
                Some(true) => "enabled",
                Some(false) => "disabled",
                None => UNKNOWN,
            };
            text.push_str(&format!(
                "\n- Goal recovery: {availability} · retained {} · {} attempt(s)",
                literal(state),
                latest["attempts"].as_u64().unwrap_or(0)
            ));
            if state == "waiting"
                && enabled == Some(true)
                && let Some(due) = latest["next_attempt_at"].as_i64()
            {
                text.push_str(&format!(
                    " · next check in {}s",
                    (due - Utc::now().timestamp()).max(0)
                ));
            }
        }

        let (pending, unconfirmed, rejected, uncertain_inputs) =
            store.topic_status_deliveries(session.id, human, key)?;
        let native = store.native_delivery_status(key, human)?;
        text.push_str(&format!("\n- Pending Gateway deliveries: {pending} · {unconfirmed} unconfirmed · {rejected} rejected{native}"));

        let stops = store.stop_metadata(human)?;
        let stop = if store.stop_fenced(key)? {
            "held"
        } else {
            "clear"
        };
        text.push_str(&format!("\n- Stop: {stop}"));
        for operation in stops.as_array().into_iter().flatten() {
            if let (Some(id), Some(state)) = (operation["id"].as_str(), operation["state"].as_str())
            {
                text.push_str(&format!(
                    "\n  - Coordinated Stop {} · {}",
                    literal(id),
                    literal(state)
                ));
            }
        }

        let merges = store.merge_status(key, human)?;
        text.push_str(&format!("\n\n{merges}"));
        let updates = store.uncertain_update_ids(human, key)?;
        text.push_str(&format!(
            "\n\nUnconfirmed inputs: {} Gateway inputs · {} Telegram updates.",
            uncertain_inputs,
            updates.len()
        ));
        if !updates.is_empty() {
            text.push_str(&format!(" Telegram update IDs: `{updates:?}`."));
        }
        if uncertain_inputs > 0 || !updates.is_empty() {
            text.push_str(" Review the conversation before retrying.");
        }

        // Goal and activity belong to this exact topic. The ordinary status
        // fallback can publish to chat root when Telegram loses a topic.
        if store.topic_publication_owner(key)? != Some(human) {
            return Ok(());
        }
        self.publish_topic_status(message, &text).await
    }

    async fn publish_topic_status(&self, message: &Message, text: &str) -> Result<()> {
        for part in split_text(text, self.shared.config.max_text_chunk.min(1900)) {
            self.shared
                .telegram
                .send_message(SendMessage::html(
                    message.chat.id,
                    message.message_thread_id,
                    render_markdown_to_html(&part),
                ))
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_execution_fields_for_codex_and_claude_even_when_unreported() {
        for harness in ["Codex", "Claude Code"] {
            let text = Execution {
                harness,
                state: "idle".into(),
                next_effort: Some("medium".into()),
                goal: describe_goal(Some("paused"), Some("Retain the checkpoint")),
                ..Execution::default()
            }
            .render(Path::new("/workspace"), None);
            assert!(text.contains(&format!("Harness: {harness}")));
            for expected in [
                "Working directory: /workspace",
                "Next effort: medium",
                "Observed model: not reported",
                "Context used: not reported",
                "Current activity: not reported",
                "Goal: paused · Retain the checkpoint",
            ] {
                assert!(text.contains(expected), "{text}");
            }
        }
    }

    #[test]
    fn quotas_show_actual_zero_without_inventing_unreported_windows() {
        let runtime =
            serde_json::json!({"session_available_percent":0,"session_resets_at":1760000000});
        assert_eq!(portable_quota(&runtime, "weekly"), None);
        assert!(
            portable_quota(&runtime, "session")
                .unwrap()
                .starts_with("0% available · resets ")
        );
    }
}
