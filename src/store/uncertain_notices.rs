//! What the person reads about an original that stays uncertain and is never
//! sent again: its turn was cut, the console ended it with an API error, or a
//! correction of it has no native receipt (#2052).
//!
//! The notice is a row of the topic publication journal, written in the same
//! transaction that settles the original. The journal's insert trigger shows
//! it once in DaimonApp, and its drain owns the Telegram send: a row that was
//! not sent is sent after a restart, a send of unknown outcome is not repeated.

/// Rechecked when the row is claimed and again in the transaction that sends:
/// an original settled since then gets no late notice. One on its way again
/// keeps it waiting (`NOTICE_WAITS`), and if that ends in another cut it still
/// holds. So it does for one of the general proven unsent since then.
pub(super) const SCOPE: &str = r#"(p.kind='uncertain_original_notice' AND (
    EXISTS(SELECT 1 FROM interaction_instructions i JOIN interaction_sources x ON x.id=i.input_id
      WHERE i.id=p.source AND x.human_id=p.human_id AND i.phase='uncertain')
    OR EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=p.source AND c.human_id=p.human_id
        AND c.local_turn=t.id
        AND c.phase IN ('claude_unconfirmed','claude_rejected','retained_unsent'))))"#;

/// It answers the original where it was written. One that the person wrote to
/// the general in the app goes to Telegram only where the general is shown.
pub(super) const DIRECT: &str = "(p.kind='uncertain_original_notice'
    AND (NOT EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=p.source)
      OR EXISTS(SELECT 1 FROM general_telegram_originals o WHERE o.input_id=p.source)))";
