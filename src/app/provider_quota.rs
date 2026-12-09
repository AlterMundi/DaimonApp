//! Provider quota evidence and the plain quota notice.
//!
//! Gateway never answers a topic through another provider because its own is
//! exhausted (Nicolás, 2026-12-08). A topic whose provider is out of quota
//! tells the paired human once, with the reset, and waits; switching provider
//! is only ever an explicit human decision. Rotation among accounts of the
//! same provider (the Claude account pool) is unaffected.
//! See docs/provider-quota.md.
use super::*;
use crate::execution::Harness;

const LEXICON: &str = include_str!("../../dashboard/alert_lexicon.json");

/// How long a Codex usage limit is assumed to last when Codex names no reset.
pub(super) const UNKNOWN_RESET_SECONDS: i64 = 3600;

/// The provider's name as the human knows it.
fn display_name(harness: Harness) -> &'static str {
    crate::store::provider_quota::display_name(harness)
}

/// The instant until which Codex is known to be exhausted: a recorded usage
/// limit, or a current rate-limit window at 100%.
pub(super) async fn codex_exhausted_until(shared: &Arc<AppShared>) -> Option<i64> {
    if let Ok(Some(until)) = shared.store.provider_exhausted_until(Harness::Codex) {
        return Some(until);
    }
    let snapshot = super::turns::latest_limits_snapshot_from_shared(shared)
        .await
        .ok()
        .flatten()?;
    let now = Utc::now().timestamp();
    [snapshot.primary.as_ref(), snapshot.secondary.as_ref()]
        .into_iter()
        .flatten()
        .filter(|window| window.used_percent.is_some_and(|used| used >= 100.0))
        .filter_map(|window| window.resets_at.filter(|reset| *reset > now))
        .max()
}

/// Codex's structured classification of a usage-limit failure.
pub(super) fn usage_limited(error: &serde_json::Value) -> bool {
    let info = &error["codexErrorInfo"];
    info == "usageLimitExceeded" || info.get("usageLimitExceeded").is_some()
}

/// Codex reported a usage limit: remember until when, so the general's
/// refused original waits for the reset on Codex (see general_quota).
pub(super) async fn codex_usage_limited(shared: &Arc<AppShared>) {
    let window = UNKNOWN_RESET_SECONDS;
    // The refusal is newer than any cached reading: read the windows afresh.
    *shared.limits_cache.lock().await = None;
    let snapshot_reset = super::turns::latest_limits_snapshot_from_shared(shared)
        .await
        .ok()
        .flatten()
        .and_then(|snapshot| {
            [snapshot.primary, snapshot.secondary]
                .into_iter()
                .flatten()
                .filter(|window| window.used_percent.is_some_and(|used| used >= 100.0))
                .filter_map(|window| window.resets_at)
                .max()
        })
        .filter(|reset| *reset > Utc::now().timestamp());
    let until = snapshot_reset.unwrap_or_else(|| Utc::now().timestamp() + window);
    if shared
        .store
        .provider_exhaustion_record(Harness::Codex, until, "usageLimitExceeded")
        .is_err()
    {
        tracing::warn!("Codex usage limit evidence was not retained");
    }
}

/// The plain notice for a topic that waits for its own provider's quota
/// reset, in the paired human's language, with the reset in UTC.
pub(crate) fn quota_wait_text(
    language: crate::config::HumanRequestLanguage,
    harness: Harness,
    resets_at: Option<i64>,
    resumes: bool,
) -> String {
    let follow = if resumes && resets_at.is_some() {
        "resume"
    } else {
        "saved"
    };
    quota_wait_text_with(language, harness, resets_at, follow)
}

/// The same notice with an explicit follow-up line from the lexicon
/// (`resume`, `queued` or `saved`).
pub(crate) fn quota_wait_text_with(
    language: crate::config::HumanRequestLanguage,
    harness: Harness,
    resets_at: Option<i64>,
    follow: &str,
) -> String {
    let lexicon: serde_json::Value =
        serde_json::from_str(LEXICON).expect("the alert lexicon is valid JSON");
    let section = &lexicon["provider_quota_wait"];
    let tag = match language {
        crate::config::HumanRequestLanguage::Es => "es",
        crate::config::HumanRequestLanguage::En => "en",
    };
    let words = if section[tag].is_object() {
        &section[tag]
    } else {
        &section["en"]
    };
    let reset = resets_at.and_then(|reset| chrono::DateTime::from_timestamp(reset, 0));
    let template = match reset {
        Some(reset) if reset.date_naive() != Utc::now().date_naive() => words["until_day"].as_str(),
        Some(_) => words["until"].as_str(),
        None => words["unknown"].as_str(),
    }
    .unwrap_or_default();
    let follow = words[follow]
        .as_str()
        .unwrap_or_default()
        .replace("{provider}", display_name(harness));
    format!(
        "{} {}",
        template
            .replace("{provider}", display_name(harness))
            .replace(
                "{time}",
                &reset
                    .map(|t| t.format("%H:%M").to_string())
                    .unwrap_or_default(),
            )
            .replace(
                "{date}",
                &reset
                    .map(|t| t.format("%d/%m").to_string())
                    .unwrap_or_default(),
            ),
        follow
    )
}

#[cfg(test)]
#[test]
fn quota_wait_text_names_the_reset_in_the_human_language() {
    // Every non-Claude provider names itself, never Claude Code.
    for harness in [Harness::Qwen, Harness::MiniMax, Harness::Antigravity] {
        for language in [
            crate::config::HumanRequestLanguage::Es,
            crate::config::HumanRequestLanguage::En,
        ] {
            let text = quota_wait_text(language, harness, None, false);
            assert!(
                text.starts_with(display_name(harness)) && !text.contains("Claude"),
                "{text}"
            );
        }
    }
    use crate::config::HumanRequestLanguage::{En, Es};
    let reset = (Utc::now() + chrono::Duration::days(2)).timestamp();
    let when = chrono::DateTime::from_timestamp(reset, 0).unwrap();
    let es = quota_wait_text(Es, Harness::Muse, Some(reset), true);
    assert_eq!(
        es,
        format!(
            "Muse agotó su cuota de suscripción. Vuelve a estar disponible el {} a las {} UTC. Tu mensaje quedó guardado y lo retomo automáticamente en ese momento; no hace falta que lo reenvíes.",
            when.format("%d/%m"),
            when.format("%H:%M")
        )
    );
    let en = quota_wait_text(En, Harness::Muse, Some(reset), false);
    assert!(en.starts_with("Muse has used up its subscription quota. It is available again on "));
    assert!(en.ends_with("Your message is saved; write again once it is available to continue."));
    let unknown = quota_wait_text(En, Harness::Muse, None, true);
    assert_eq!(
        unknown,
        "Muse has used up its subscription quota and did not say when it resets. Your message is saved; write again once it is available to continue."
    );
    // Every language in the lexicon carries the same keys as English.
    let lexicon: serde_json::Value = serde_json::from_str(LEXICON).unwrap();
    let section = lexicon["provider_quota_wait"].as_object().unwrap();
    let keys = |tag: &str| {
        let mut keys: Vec<_> = section[tag].as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    for (tag, value) in section {
        if value.is_object() {
            assert_eq!(keys(tag), keys("en"), "{tag}");
        }
    }
}
