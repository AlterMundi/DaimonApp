//! Tell the human (Alerts) and the daimon's general conversation when the
//! standing identity file is invalid, and again once it is valid (#1602).
//! Each pass of the alert loop reads the file as a turn would, so a bad edit is found
//! within one pass even when no turn runs; a serving read that finds a new
//! fault wakes the loop at once. Nothing is retried or replayed here.
use super::*;
use crate::store::{IdentityAlert, TopicAlertStage};

/// The general delivery kind of these alerts.
pub(crate) const KIND: &str = "standing_identity_alert";

pub(super) async fn run(
    app: &App,
    human: i64,
    alerts: Option<&crate::config::GoalRecoveryAlerts>,
) -> Result<()> {
    let Some(identity) = &app.shared.config.identity_prompt else {
        return Ok(());
    };
    let fault = identity.probe();
    let store = &app.shared.store;
    let alerts = alerts.filter(|settings| settings.human_id == human);
    let pending = store.identity_alerts_observe(fault.as_ref(), alerts, Utc::now().timestamp())?;
    let cfg = super::routing::profile(&app.shared)?;
    if cfg.human_id != human || super::general::claude(&app.shared, cfg.entry()).is_none() {
        return Ok(());
    }
    for alert in pending {
        let source = format!("{}:{}", alert.incident, alert.stage.name());
        match super::general::deliver_alert(app, human, cfg.entry(), KIND, &source, &body(&alert))
            .await
        {
            Ok(true) => store.identity_alert_done(&alert.incident, alert.stage)?,
            Ok(false) => {}
            Err(_) => tracing::warn!("A standing identity alert to the general remains pending"),
        }
    }
    Ok(())
}

fn body(alert: &IdentityAlert) -> String {
    match alert.stage {
        TopicAlertStage::Open => {
            let served = if alert.fallback {
                "Every daimon is running on the last valid revision until it is fixed; your edit is not in effect."
            } else {
                "No valid earlier revision is kept, so turns that need the identity are retained, not sent, until it is fixed."
            };
            format!(
                "[Gateway alert: standing identity]\nThe standing identity file is invalid: {}.\n{served}\nFix the file and write it with `daimon-gateway --identity-write CONFIG CANDIDATE` (check first with `--identity-check`); the writer refuses an invalid text. The human was alerted too.\nIncident: {}",
                alert.reason, alert.incident
            )
        }
        TopicAlertStage::Resolved => format!(
            "[Gateway alert: standing identity]\nThe standing identity file is valid again and is served as written.\nIncident: {} (resolved)",
            alert.incident
        ),
    }
}
