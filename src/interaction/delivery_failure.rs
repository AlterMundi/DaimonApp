//! Gateway's own account of a delivery step it could not finish.
//!
//! A failed turn used to collapse into `Value::Null` and a generic bubble.
//! Gateway knows more than the human at that point: which stage failed, how
//! sure it is about native exposure, and what it does next. That account is
//! kept with the original (`$.gateway_failure`) and drives the human notice
//! and the owner status. The cause is a coarse class; the raw error text stays
//! in the local store and is never shown to the human.

/// What Gateway does next for one original, from its current receipts.
pub(crate) fn next_action(
    phase: &str,
    accepted: bool,
    preparation_failure: Option<&str>,
    late: bool,
    publication: &str,
) -> &'static str {
    match phase {
        _ if late => "delivered_as_late_context",
        "retained_unsent" if preparation_failure == Some("claude_resume_session_missing") => {
            "human_selects_new_session"
        }
        "retained_unsent" => "gateway_redelivers_automatically",
        "queued" | "submitting" | "steering" => "in_progress",
        "accepted" | "uncertain" if publication == "published" => "none",
        "accepted" | "uncertain" if publication == "uncertain" => {
            "publication_uncertain_not_repeated"
        }
        "accepted" | "uncertain" if publication == "partial" => "publish_remaining_parts",
        "accepted" => "publish_pending_reply",
        "uncertain" if accepted => "recover_native_reply_without_replay",
        "uncertain" => "kept_uncertain_never_replayed",
        "rejected" => "held_until_provider_capacity",
        "cancelled" => "none",
        _ => "inspect",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_comes_next_follows_the_receipts() {
        assert_eq!(
            next_action("retained_unsent", false, None, false, "not_started"),
            "gateway_redelivers_automatically"
        );
        assert_eq!(
            next_action("uncertain", true, None, false, "pending"),
            "recover_native_reply_without_replay"
        );
        assert_eq!(
            next_action("uncertain", false, None, false, "not_started"),
            "kept_uncertain_never_replayed"
        );
        assert_eq!(
            next_action("accepted", true, None, false, "partial"),
            "publish_remaining_parts"
        );
        assert_eq!(
            next_action("accepted", true, None, false, "published"),
            "none"
        );
    }
}
