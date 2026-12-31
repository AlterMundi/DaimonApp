//! Splitting a published text into ordered parts within a surface's length
//! limit (a Telegram message holds at most 4,096 characters, counted in
//! UTF-16 code units). The parts are written as deliveries with the result,
//! before anything is posted, so each part has its own receipt and a
//! restart neither reposts a published part nor loses an unposted one.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A part of a text, and how it stands in it.
pub type Piece = (String, Cut);

/// What a part of a long text cannot say of itself, for a surface that shows
/// the text's markdown: written by whoever cuts it, as it is cut. The default
/// is a whole text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Cut {
    /// The line that opened the block of code it begins in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
    /// How many backticks the longest line has that may close a block after
    /// it: one that is open where it ends goes on, if this is enough.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub closes: usize,
    /// Its first line began in the part before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub begun: bool,
    /// Its last line goes on in the part after.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goes_on: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The backticks of a line that begins or ends a block of code, and what it
/// says after them: one word (the language), or nothing. As the renderer has
/// it (`fence` in `daimon-telegram-text`, which knows nothing of the core); a
/// test of the entry holds them together.
fn fence(line: &str) -> Option<(usize, &str)> {
    let line = line.trim();
    let info = line.trim_start_matches('`');
    let ticks = line.len() - info.len();
    let info = info.trim_start();
    let one = !info.contains(|c: char| c == '`' || c.is_whitespace());
    (ticks >= 3 && one).then_some((ticks, info))
}

/// [`segments`], each with how it stands in `text`. A line that a cut goes
/// through opens and closes nothing.
#[must_use]
pub fn pieces(text: &str, limit: usize) -> Vec<Piece> {
    let parts = segments(text, limit);
    let mut lines: Vec<(usize, Option<(usize, &str)>)> = Vec::new();
    let mut from = 0;
    let mut cuts: Vec<usize> = Vec::new();
    for part in &parts {
        cuts.push(from);
        from += part.len();
    }
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let end = at + line.len();
        let whole = !cuts.iter().any(|c| at < *c && *c < end);
        lines.push((at, fence(line).filter(|_| whole)));
        at = end;
    }
    // The longest that closes from each line on.
    let mut closes = vec![0; lines.len() + 1];
    for (n, (_, fence)) in lines.iter().enumerate().rev() {
        let own = fence.filter(|(_, info)| info.is_empty());
        closes[n] = closes[n + 1].max(own.map_or(0, |(ticks, _)| ticks));
    }
    let mut out: Vec<Piece> = Vec::new();
    let mut open: Option<(usize, &str)> = None;
    let mut n = 0;
    for (part, from) in parts.into_iter().zip(cuts) {
        while let Some((_, fence)) = lines.get(n).filter(|(at, _)| *at < from) {
            n += 1;
            open = match (open, fence) {
                (Some((ticks, _)), Some((t, ""))) if *t >= ticks => None,
                (None, Some((ticks, info))) if closes[n] >= *ticks => Some((*ticks, info)),
                (open, _) => open,
            };
        }
        let begun = lines.get(n).map_or(at, |(at, _)| *at) != from;
        if let Some((_, before)) = out.last_mut() {
            (before.closes, before.goes_on) = (closes[n], begun);
        }
        let block = open.map(|(ticks, info)| format!("{}{info}", "`".repeat(ticks)));
        let cut = Cut {
            block,
            begun,
            ..Cut::default()
        };
        out.push((part, cut));
    }
    out
}

/// A character that belongs to the one before it (a combining mark, a
/// variation selector, a skin tone, a tag or a joiner): never the first
/// character of a part.
fn attached(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200C..=0x200D
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
            | 0xE0000..=0xE007F
            | 0xE0100..=0xE01EF
    )
}

/// `text`, or its beginning and `mark` when it takes more than `limit`
/// UTF-16 code units (the mark apart), cut where a part would end.
#[must_use]
pub fn shortened(text: &str, limit: usize, mark: &str) -> String {
    if text.encode_utf16().count() <= limit {
        return text.to_owned();
    }
    let first = segments(text, limit).into_iter().next().unwrap_or_default();
    format!("{}{mark}", first.trim_end())
}

/// `text`, or `mark` and its end when it takes more than `limit` UTF-16 code
/// units, both in the limit; it begins at a word where there is one near.
/// Nothing when only a few would fit.
#[must_use]
pub fn ending(text: &str, limit: usize, mark: &str) -> String {
    const FEW: usize = 40;
    if text.encode_utf16().count() <= limit {
        return text.to_owned();
    }
    if limit < FEW {
        return String::new();
    }
    let mut room = limit - mark.encode_utf16().count();
    let mut from = text.len();
    let mut word = None;
    for (at, c) in text.char_indices().rev() {
        let Some(left) = room.checked_sub(c.len_utf16()) else {
            break;
        };
        room = left;
        from = at;
        if c.is_whitespace() {
            word = Some(at);
        }
    }
    // The first word may be cut, and a mark may lack its letter: from the
    // next one, unless it is a long way.
    let from = word.filter(|w| w - from <= limit / 4).unwrap_or(from);
    let rest = text[from..].trim_start_matches(|c: char| c.is_whitespace() || attached(c));
    format!("{mark}{rest}")
}

/// Splits `text` into ordered parts of at most `limit` UTF-16 code units
/// each, whose concatenation is `text` exactly. A part ends after a blank
/// line, a line break or a space in its second half when there is one, and
/// never inside a character or before a character attached to the previous
/// one (unless a single cluster exceeds the limit). A text within the limit
/// is one part; an empty text is one empty part.
#[must_use]
pub fn segments(text: &str, limit: usize) -> Vec<String> {
    let limit = limit.max(2);
    let mut out = Vec::new();
    let mut rest = text;
    while rest.encode_utf16().count() > limit {
        // The longest prefix within the limit, on a character boundary.
        let mut units = 0;
        let mut end = 0;
        for (i, c) in rest.char_indices() {
            if units + c.len_utf16() > limit {
                break;
            }
            units += c.len_utf16();
            end = i + c.len_utf8();
        }
        let window = &rest[..end];
        let half = window.len() / 2;
        let mut cut = ["\n\n", "\n", " "]
            .iter()
            .find_map(|sep| {
                window
                    .rfind(sep)
                    .map(|i| i + sep.len())
                    .filter(|&i| i > half)
            })
            .unwrap_or(end);
        // Never start the next part with an attached character.
        while cut > 0 && rest[cut..].chars().next().is_some_and(attached) {
            cut = rest[..cut].char_indices().next_back().map_or(0, |(i, _)| i);
        }
        if cut == 0 {
            cut = end;
        }
        out.push(rest[..cut].to_string());
        rest = &rest[cut..];
    }
    out.push(rest.to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(s: &str) -> usize {
        s.encode_utf16().count()
    }

    #[test]
    fn a_short_text_is_one_part() {
        assert_eq!(segments("hola", 4_096), vec!["hola".to_string()]);
        assert_eq!(segments("", 4_096), vec![String::new()]);
    }

    #[test]
    fn parts_are_within_the_limit_ordered_and_whole() {
        let text = format!(
            "{}\n\n{}",
            "palabra ".repeat(400),
            "ñandú 🐆 café ".repeat(500)
        );
        let parts = segments(&text, 4_096);
        assert!(parts.len() >= 2, "{}", parts.len());
        assert!(parts.iter().all(|p| units(p) <= 4_096 && !p.is_empty()));
        assert_eq!(parts.concat(), text);
        // The first part ends at the blank line, not in a word.
        assert!(parts[0].ends_with("\n\n"));
    }

    #[test]
    fn a_text_with_no_break_is_cut_on_a_character_boundary() {
        let text = "🐆".repeat(3_000); // 6,000 UTF-16 units, no space.
        let parts = segments(&text, 4_096);
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|p| units(p) <= 4_096));
        assert_eq!(parts.concat(), text);
    }

    #[test]
    fn an_attached_character_stays_with_its_base() {
        // "e" + combining acute, repeated: never split between them.
        let text = "e\u{301}".repeat(3_000);
        let parts = segments(&text, 4_095);
        assert_eq!(parts.concat(), text);
        for p in &parts[1..] {
            assert!(
                !p.chars().next().is_some_and(attached),
                "a part starts attached"
            );
        }
        assert!(parts.iter().all(|p| units(p) <= 4_095));
    }

    #[test]
    fn a_part_says_what_the_cut_left_open() {
        let text = "ab\n```rs\nlet a = 1;\nlet b;\n```\nand then the end";
        let parts = pieces(text, 24);
        let said: Vec<_> = (parts.iter())
            .map(|(t, c)| (t.as_str(), c.block.as_deref(), c.closes, c.begun, c.goes_on))
            .collect();
        assert_eq!(
            said,
            [
                ("ab\n```rs\nlet a = 1;\n", None, 3, false, false),
                ("let b;\n```\nand then the ", Some("```rs"), 0, false, true),
                ("end", None, 0, true, false),
            ]
        );
        // A block that never ends is none, and a whole text says nothing.
        assert!(
            pieces("```\naaaa\nbbbb\ncccc", 9)
                .iter()
                .all(|(_, c)| c.block.is_none())
        );
        assert_eq!(
            pieces("```\nx", 99),
            [("```\nx".to_string(), Cut::default())]
        );
        assert_eq!(
            serde_json::to_string(&Cut::default()).ok().as_deref(),
            Some("{}")
        );
    }

    #[test]
    fn an_end_is_within_the_limit_and_cuts_no_character() {
        for text in ["🐆", "e\u{301}", "ñandú 🐆 café ", "👩\u{200d}🔬 "].map(|t| t.repeat(3_000))
        {
            for limit in [40, 41, 1_000, 4_095, 4_096] {
                let end = ending(&text, limit, "… ");
                let rest = end.strip_prefix("… ").unwrap_or_default();
                assert!(units(&end) <= limit && units(&end) > limit / 2, "{limit}");
                assert!(text.ends_with(rest) && !rest.is_empty());
                assert!(!rest.chars().next().is_some_and(attached), "{limit}");
            }
        }
        assert_eq!(ending("🐆🐆", 4, "… "), "🐆🐆");
        assert_eq!(ending(&"🐆".repeat(50), 39, "… "), "");
    }
}
