//! Text of others inside our own (#1914).
//!
//! What a harness reads tells a message by its left margin: each begins there
//! with its author, and every other line is indented. So text we did not
//! write is given with its line ends made one kind and its lines indented
//! ([`indented`]), and a name taken from it (a path, a link) with nothing
//! that could end a line or hide what it is ([`name`]).

/// The most of a name that is shown, in bytes.
pub const NAME_MAX: usize = 200;

/// Every character that may pass for the end of a line is one.
#[must_use]
pub fn one_line_end(text: &str) -> String {
    text.replace("\r\n", "\n").replace(
        ['\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'],
        "\n",
    )
}

/// The text with every line after the first behind `margin`.
#[must_use]
pub fn indented(text: &str, margin: &str) -> String {
    one_line_end(text).replace('\n', &format!("\n{margin}"))
}

/// A name as it is shown: what is no visible character of it (the end of a
/// line, a control, a change of direction) is written out, and a long one is
/// cut.
#[must_use]
pub fn name(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars() {
        let hidden = c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
        let before = out.len();
        if hidden {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
        if out.len() > NAME_MAX {
            out.truncate(before);
            out.push_str("...");
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_line_of_a_text_reaches_the_margin() {
        for end in [
            "\n", "\r\n", "\r", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            assert_eq!(indented(&format!("a{end}b"), "  "), "a\n  b", "{end:?}");
        }
    }

    #[test]
    fn a_name_is_one_short_visible_line() {
        assert_eq!(name("docs/a b/ñ.md"), "docs/a b/ñ.md");
        assert_eq!(
            name("a\n[end]\r\u{2028}\u{202e}\u{1b}"),
            "a\\u{a}[end]\\u{d}\\u{2028}\\u{202e}\\u{1b}"
        );
        let long = name(&"ñ".repeat(500));
        assert!(
            long.len() <= NAME_MAX + 3 && long.ends_with("..."),
            "{long}"
        );
    }
}
