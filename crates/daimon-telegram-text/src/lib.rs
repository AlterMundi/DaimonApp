//! A daimon's markdown as Telegram's HTML (`parse_mode: HTML`), for both
//! engines: the old one sends with it, and so does the entry of the new core.
//! It depends on neither.
//!
//! What it gives is always well formed: every tag it opens it closes, in
//! order, also in a text cut anywhere.

#![forbid(unsafe_code)]

use std::fmt::Write as _;

use html_escape::encode_safe;

/// The whole of `input` as Telegram's HTML.
pub fn render_markdown_to_html(input: &str) -> String {
    render_after("", input)
}

/// `text` as Telegram's HTML, where it goes on from `before`: a message that
/// holds a later part of a long text. A block of code, a bold or a code that
/// the cut left open goes on in it.
pub fn render_after(before: &str, text: &str) -> String {
    let whole = format!("{before}{text}");
    let mut output = String::new();
    let mut block: Option<String> = None;
    let mut start = 0;
    // The opening of the block it goes on with, once.
    let mut resumed = false;

    for line in whole.split_inclusive('\n') {
        let at = start;
        start += line.len();
        let shown = start > before.len();
        let ended = line.ends_with('\n');
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if shown && !resumed {
            resumed = true;
            if let Some(language) = &block {
                open_block(&mut output, language);
            }
        }
        if let Some(rest) = line.strip_prefix("```") {
            if block.take().is_some() {
                if shown {
                    output.push_str("</code></pre>");
                    // Not where the cut went through this line: what is shown
                    // of a part is never longer than the part.
                    if at >= before.len() {
                        output.push('\n');
                    }
                }
            } else {
                let language = rest.trim().to_string();
                if shown {
                    open_block(&mut output, &language);
                    output.push('\n');
                }
                block = Some(language);
            }
            continue;
        }
        if !shown {
            continue;
        }
        let from = before.len().saturating_sub(at).min(line.len());
        if block.is_some() {
            output.push_str(&encode_safe(&line[from..]));
            if ended {
                output.push('\n');
            }
            continue;
        }
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(&render_inline(line, from));
    }

    if block.is_some() && resumed {
        output.push_str("</code></pre>");
    }

    // A streaming prefix such as "**" renders to empty tags. Telegram rejects
    // that as empty text; keep the literal prefix until there is visible content.
    if !text.trim().is_empty() && plain(&output).trim().is_empty() {
        encode_safe(text).to_string()
    } else if output.is_empty() {
        "&nbsp;".to_string()
    } else {
        output
    }
}

fn open_block(output: &mut String, language: &str) {
    if language.is_empty() {
        output.push_str("<pre><code>");
    } else {
        let _ = write!(
            output,
            "<pre><code class=\"language-{}\">",
            encode_safe(language)
        );
    }
}

/// What a person reads of a message in Telegram's HTML.
pub fn plain(html: &str) -> String {
    let mut plain = String::new();
    let mut in_tag = false;
    for character in html.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => plain.push(character),
            _ => {}
        }
    }
    html_escape::decode_html_entities(&plain).into_owned()
}

/// `input` in parts of at most `max_chars` characters, cut at a line where
/// there is one.
pub fn split_text(input: &str, max_chars: usize) -> Vec<String> {
    if input.chars().count() <= max_chars {
        return vec![input.to_string()];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;

    for line in input.split_inclusive('\n') {
        let line_len = line.chars().count();
        if current_len + line_len <= max_chars {
            current.push_str(line);
            current_len += line_len;
            continue;
        }

        if !current.is_empty() {
            chunks.push(current);
            current = String::new();
            current_len = 0;
        }

        if line_len <= max_chars {
            current.push_str(line);
            current_len = line_len;
            continue;
        }

        let mut partial = String::new();
        let mut partial_len = 0usize;
        for ch in line.chars() {
            if partial_len >= max_chars {
                chunks.push(partial);
                partial = String::new();
                partial_len = 0;
            }
            partial.push(ch);
            partial_len += 1;
        }
        if !partial.is_empty() {
            current = partial;
            current_len = partial_len;
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    chunks
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Bold,
    Italic,
    Code,
}

impl Style {
    fn name(self) -> &'static str {
        match self {
            Self::Bold => "b",
            Self::Italic => "i",
            Self::Code => "code",
        }
    }
}

/// The styles open at a place of a line, in the order they were opened.
#[derive(Default)]
struct Inline {
    output: String,
    open: Vec<Style>,
}

impl Inline {
    fn tag(&mut self, close: bool, style: Style) {
        let mark = if close { "</" } else { "<" };
        self.output.push_str(mark);
        self.output.push_str(style.name());
        self.output.push('>');
    }

    fn is(&self, style: Style) -> bool {
        self.open.contains(&style)
    }

    /// Opens it, or closes it: one opened after it and still open is closed
    /// around it, for tags that cross are refused.
    fn turn(&mut self, style: Style) {
        let Some(at) = self.open.iter().position(|s| *s == style) else {
            self.tag(false, style);
            self.open.push(style);
            return;
        };
        let inside = self.open.split_off(at + 1);
        for s in inside.iter().rev() {
            self.tag(true, *s);
        }
        self.open.pop();
        self.tag(true, style);
        for s in inside {
            self.tag(false, s);
            self.open.push(s);
        }
    }

    fn close(&mut self) {
        while let Some(style) = self.open.pop() {
            self.tag(true, style);
        }
    }
}

/// One line, from its byte `from` on, with what is open there.
fn render_inline(line: &str, from: usize) -> String {
    let mut inline = Inline::default();
    let chars: Vec<char> = line.chars().collect();
    let from = line[..from].chars().count();
    let mut resumed = from == 0;
    let mut idx = 0usize;

    while idx < chars.len() {
        if !resumed && idx >= from {
            resumed = true;
            inline.output.clear();
            for style in inline.open.clone() {
                inline.tag(false, style);
            }
        }
        if chars[idx] == '`' {
            inline.turn(Style::Code);
            idx += 1;
            continue;
        }
        let code = inline.is(Style::Code);
        if !code && idx + 1 < chars.len() && chars[idx] == '*' && chars[idx + 1] == '*' {
            inline.turn(Style::Bold);
            idx += 2;
            continue;
        }
        if !code && slants(&chars, idx, inline.is(Style::Italic)) {
            inline.turn(Style::Italic);
            idx += 1;
            continue;
        }
        if !code
            && chars[idx] == '['
            && let Some((rendered, consumed)) = try_render_link(&chars[idx..])
            // One that the cut went through is shown as it was written.
            && (resumed || idx + consumed <= from)
        {
            inline.output.push_str(&rendered);
            idx += consumed;
            continue;
        }

        inline
            .output
            .push_str(&encode_safe(&chars[idx].to_string()));
        idx += 1;
    }

    if !resumed {
        return String::new();
    }
    inline.close();
    inline.output
}

/// Whether the mark at `idx` opens or closes an italic. One inside a word
/// (`snake_case`), beside a space (a list, a product), or two underscores
/// together (`__init__.py`), is itself.
fn slants(chars: &[char], idx: usize, open: bool) -> bool {
    let mark = chars[idx];
    if mark != '*' && mark != '_' {
        return false;
    }
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric() || *c == '_');
    let text = |c: Option<&char>| c.is_some_and(|c| !c.is_whitespace());
    let double = |i: usize| chars.get(i) == Some(&'_');
    let opens = |i: usize| {
        text(chars.get(i + 1))
            && !(mark == '_' && (double(i + 1) || i > 0 && word(chars.get(i - 1))))
    };
    let closes = |i: usize| {
        i > 0
            && text(chars.get(i - 1))
            && !(mark == '_' && (double(i - 1) || word(chars.get(i + 1))))
    };
    if open {
        return closes(idx);
    }
    opens(idx) && (idx + 2..chars.len()).any(|i| chars[i] == mark && closes(i))
}

fn try_render_link(slice: &[char]) -> Option<(String, usize)> {
    let closing_label = slice.iter().position(|ch| *ch == ']')?;
    let label: String = slice[1..closing_label].iter().collect();
    if slice.get(closing_label + 1) != Some(&'(') {
        return None;
    }
    let url_end = slice[(closing_label + 2)..]
        .iter()
        .position(|ch| *ch == ')')?;
    let url_start = closing_label + 2;
    let url_stop = url_start + url_end;
    let url: String = slice[url_start..url_stop].iter().collect();
    let consumed = url_stop + 1;
    if is_telegram_link_url(&url) {
        Some((
            format!(
                "<a href=\"{}\">{}</a>",
                encode_safe(&url),
                encode_safe(&label)
            ),
            consumed,
        ))
    } else {
        Some((
            format!("{} ({})", encode_safe(&label), encode_safe(&url)),
            consumed,
        ))
    }
}

fn is_telegram_link_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("tg://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_code_blocks() {
        let rendered = render_markdown_to_html("hello\n```rs\nfn main() {}\n```");
        assert!(rendered.contains("<pre><code class=\"language-rs\">"));
    }

    #[test]
    fn leaves_local_markdown_links_as_text() {
        let rendered = render_markdown_to_html("[repo](/data/projects/repo)");
        assert_eq!(rendered, "repo (&#x2F;data&#x2F;projects&#x2F;repo)");
    }

    #[test]
    fn renders_http_markdown_links_as_anchors() {
        let rendered = render_markdown_to_html("[site](https://example.com)");
        assert_eq!(
            rendered,
            "<a href=\"https:&#x2F;&#x2F;example.com\">site</a>"
        );
    }

    #[test]
    fn does_not_render_markdown_inside_inline_code() {
        let rendered = render_markdown_to_html("`services/internal/project-catalog/**`");
        assert!(rendered.contains("<code>"));
        assert!(rendered.contains("</code>"));
        assert!(!rendered.contains("<b>"));
    }

    #[test]
    fn splits_large_text() {
        let parts = split_text(&"a".repeat(20), 7);
        assert_eq!(parts.len(), 3);
    }

    #[test]
    fn a_mark_that_is_no_format_stays() {
        for text in [
            "run_all_tests and a_b",
            "* one",
            "2 * 3 * 4",
            "a lone *star",
            "_x",
            "__init__.py",
        ] {
            assert_eq!(plain(&render_markdown_to_html(text)), text);
        }
        assert_eq!(
            render_markdown_to_html("*so* and _so_, not a_b_c"),
            "<i>so</i> and <i>so</i>, not a_b_c"
        );
    }

    #[test]
    fn styles_that_cross_are_closed_in_order() {
        assert_eq!(
            render_markdown_to_html("**a *b** c*"),
            "<b>a <i>b</i></b><i> c</i>"
        );
    }

    #[test]
    fn a_cut_goes_on_with_what_it_left_open() {
        assert_eq!(
            render_after("```rs\nlet a;\nle", "t b;\n```\n**end**"),
            "<pre><code class=\"language-rs\">t b;\n</code></pre>\n\n<b>end</b>"
        );
        assert_eq!(
            render_after("so **bold ", "words** end"),
            "<b>words</b> end"
        );
        assert_eq!(render_after("done ```\n**a**\n", "*b*"), "<i>b</i>");
        assert_eq!(
            render_after("see [the ", "site](https://a.b)"),
            "site](https:&#x2F;&#x2F;a.b)"
        );
    }

    /// Whether every tag is closed, in order.
    fn well_formed(html: &str) -> bool {
        let mut open: Vec<String> = Vec::new();
        for tag in html.split('<').skip(1) {
            let Some((tag, _)) = tag.split_once('>') else {
                return false;
            };
            if let Some(name) = tag.strip_prefix('/') {
                if open.pop().as_deref() != Some(name) {
                    return false;
                }
            } else {
                open.push(tag.split(' ').next().unwrap_or("").to_string());
            }
        }
        open.is_empty()
    }

    /// Any text, cut anywhere: well formed, never empty, and what a person
    /// reads of a part is no longer than the part.
    #[test]
    fn any_text_cut_anywhere_is_well_formed_and_no_longer() {
        let pieces = [
            "**",
            "*",
            "_",
            "`",
            "```",
            "\n",
            "```rs\n",
            " ",
            "a",
            "ñ",
            "🐆",
            "[a](b)",
            "[a b](https://c)",
            "<b>",
            "&",
            "](",
            "\r\n",
        ];
        let units = |s: &str| s.encode_utf16().count();
        let mut seed = 7u64;
        let mut next = |n: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(seed >> 33).unwrap_or(0) % n
        };
        for _ in 0..20_000 {
            let text: String = (0..next(14)).map(|_| pieces[next(pieces.len())]).collect();
            let cuts: Vec<usize> = text
                .char_indices()
                .map(|(i, _)| i)
                .chain([text.len()])
                .collect();
            let (before, part) = text.split_at(cuts[next(cuts.len())]);
            let html = render_after(before, part);
            assert!(well_formed(&html), "{before:?} {part:?} {html}");
            assert!(!html.is_empty());
            assert!(
                units(&plain(&html)) <= units(part).max(1),
                "{before:?} {part:?} {html}"
            );
        }
    }
}
