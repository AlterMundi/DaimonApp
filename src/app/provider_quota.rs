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

/// The reset a Codex usage-limit message states, in Codex's fixed English
/// wording: "try again at 3:05 PM" (today), "try again at Dec 10th, 2026
/// 3:05 AM" (local time of the host running Codex) or "try again in 2 days
/// 3 hours 5 minutes". None when no reset in the future is stated.
pub(super) fn stated_codex_reset(message: &str, now: DateTime<chrono::Local>) -> Option<i64> {
    use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
    if let Some((_, rest)) = message.split_once("try again in ") {
        let words: Vec<&str> = rest.split_whitespace().collect();
        let mut seconds = 0i64;
        for pair in words.chunks(2) {
            let [count, unit] = pair else { break };
            let Ok(count) = count.parse::<i64>() else {
                break;
            };
            let unit = unit.trim_end_matches(['.', ',']);
            let scale = match unit.trim_end_matches('s') {
                "day" => 86400,
                "hour" => 3600,
                "minute" => 60,
                "second" => 1,
                _ => break,
            };
            seconds = seconds.checked_add(count.checked_mul(scale)?)?;
            if unit.len() != pair[1].len() {
                break;
            }
        }
        return (seconds > 0).then(|| now.timestamp() + seconds);
    }
    let (_, rest) = message.split_once("try again at ")?;
    let stated = rest.split('.').next()?.trim();
    let words: Vec<&str> = stated.split_whitespace().collect();
    let naive = match words.as_slice() {
        [time, meridiem] => NaiveDateTime::new(
            now.date_naive(),
            NaiveTime::parse_from_str(&format!("{time} {meridiem}"), "%I:%M %p").ok()?,
        ),
        [month, day, year, time, meridiem] => {
            let day = day
                .trim_end_matches(',')
                .trim_end_matches(|c: char| c.is_ascii_alphabetic());
            let date =
                NaiveDate::parse_from_str(&format!("{month} {day} {year}"), "%b %d %Y").ok()?;
            NaiveDateTime::new(
                date,
                NaiveTime::parse_from_str(&format!("{time} {meridiem}"), "%I:%M %p").ok()?,
            )
        }
        _ => return None,
    };
    let reset = chrono::Local
        .from_local_datetime(&naive)
        .earliest()?
        .timestamp();
    (reset > now.timestamp()).then_some(reset)
}

/// Codex reported a usage limit: remember until when, so the general's
/// refused original waits for the reset on Codex (see general_quota). A
/// reset the refusal states wins over the rate-limit windows, and
/// UNKNOWN_RESET_SECONDS applies only when neither states one.
pub(super) async fn codex_usage_limited(shared: &Arc<AppShared>, error: &serde_json::Value) {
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
    let now = chrono::Local::now();
    let stated = ["message", "additionalDetails"]
        .into_iter()
        .filter_map(|field| error[field].as_str())
        .find_map(|text| stated_codex_reset(text, now));
    let until = stated
        .or(snapshot_reset)
        .unwrap_or_else(|| Utc::now().timestamp() + window);
    if shared
        .store
        .provider_exhaustion_record(Harness::Codex, until, "usageLimitExceeded")
        .is_err()
    {
        tracing::warn!("Codex usage limit evidence was not retained");
    }
}

/// The plain notice for a topic that waits for its own provider's quota
/// reset, in the paired human's language, with the reset in Argentina time.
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
    let reset = resets_at
        .and_then(|reset| chrono::DateTime::from_timestamp(reset, 0))
        .map(crate::limits::people_time);
    let today = crate::limits::people_time(Utc::now()).date_naive();
    let template = match reset {
        Some(reset) if reset.date_naive() != today => words["until_day"].as_str(),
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
    let when = crate::limits::people_time(chrono::DateTime::from_timestamp(reset, 0).unwrap());
    let es = quota_wait_text(Es, Harness::Muse, Some(reset), true);
    assert_eq!(
        es,
        format!(
            "Muse agotó su cuota de suscripción. Se espera que vuelva a estar disponible el {} a las {} (hora de Argentina). Tu mensaje quedó guardado y voy a intentar retomarlo automáticamente cuando vuelva a haber cuota. Si una hora después de ese horario no tenés respuesta, escribime de nuevo.",
            when.format("%d/%m"),
            when.format("%H:%M")
        )
    );
    let en = quota_wait_text(En, Harness::Muse, Some(reset), false);
    assert!(en.starts_with(
        "Muse has used up its subscription quota. It is expected to be available again on "
    ));
    assert!(en.ends_with("Your message is saved; write again once it is available to continue."));
    let unknown = quota_wait_text(En, Harness::Muse, None, true);
    assert_eq!(
        unknown,
        "Muse has used up its subscription quota and did not say when it resets. Your message is saved; write again once it is available to continue."
    );
    let en = quota_wait_text(En, Harness::Codex, Some(reset), true);
    assert!(en.ends_with("I will try to continue it automatically once there is quota again. If you have no answer one hour after that time, write to me again."), "{en}");
    // A Claude original waits for room, with a reset or without one: the way
    // out names a moment that exists in both cases.
    for resets_at in [Some(reset), None] {
        let es = quota_wait_text_with(Es, Harness::Claude, resets_at, "queued");
        assert!(es.ends_with("Tu mensaje quedó guardado y le llega a Claude cuando vuelva a tener capacidad. Si una hora después de ese horario no tenés respuesta (o mañana a esta hora, si no figura un horario), escribime de nuevo."), "{es}");
        let en = quota_wait_text_with(En, Harness::Claude, resets_at, "queued");
        assert!(en.ends_with("Your message is saved and will reach Claude once it has room again. If you have no answer one hour after that time (or by this time tomorrow, if no time is given), write to me again."), "{en}");
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stated_codex_reset_is_parsed_and_an_unstated_one_is_not() {
        use chrono::{Local, NaiveDate, TimeZone};
        let at = |y, m, d, h, min| {
            Local
                .from_local_datetime(
                    &NaiveDate::from_ymd_opt(y, m, d)
                        .unwrap()
                        .and_hms_opt(h, min, 0)
                        .unwrap(),
                )
                .earliest()
                .unwrap()
        };
        let now = at(2026, 12, 8, 10, 0);
        let prefix =
            "You've hit your usage limit. Upgrade to Pro (https://example.invalid/pricing), or";
        assert_eq!(
            stated_codex_reset(
                &format!("{prefix} try again at Dec 10th, 2026 3:05 AM."),
                now
            ),
            Some(at(2026, 12, 10, 3, 5).timestamp())
        );
        assert_eq!(
            stated_codex_reset(
                &format!("{prefix} try again at Jan 1st, 2027 12:30 PM."),
                now
            ),
            Some(at(2027, 1, 1, 12, 30).timestamp())
        );
        // Codex states only the time when the reset is today.
        assert_eq!(
            stated_codex_reset(&format!("{prefix} try again at 3:05 PM."), now),
            Some(at(2026, 12, 8, 15, 5).timestamp())
        );
        assert_eq!(
            stated_codex_reset(
                &format!("{prefix} try again in 1 day 2 hours 5 minutes."),
                now
            ),
            Some(now.timestamp() + 86400 + 7200 + 300)
        );
        // A reset already past, an unstated one or a changed wording yields nothing.
        assert_eq!(
            stated_codex_reset(&format!("{prefix} try again at 9:05 AM."), now),
            None
        );
        assert_eq!(
            stated_codex_reset(&format!("{prefix} try again later."), now),
            None
        );
        assert_eq!(stated_codex_reset("usageLimitExceeded", now), None);
        assert_eq!(
            stated_codex_reset(&format!("{prefix} try again at sometime soon."), now),
            None
        );
    }
}
