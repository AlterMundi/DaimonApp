//! A daimon's markdown as Telegram's HTML (`parse_mode: HTML`), for both
//! engines: the old one sends with it, and so does the entry of the new core.
//! It depends on neither.
//!
//! What it gives is always well formed: every tag it opens it closes, in
//! order, also in a text cut anywhere. And it loses nothing that is read: a
//! mark is taken out only where it is one of a pair that is shown as its
//! format, whole in its line (a block of code: from a line of its own to
//! another). Any other is a character of the text and stays.

#![forbid(unsafe_code)]

use std::ops::Range;

use html_escape::encode_safe;

/// The whole of `input` as Telegram's HTML.
pub fn render_markdown_to_html(input: &str) -> String {
    render_part(input, &Part::default())
}

/// What a part of a long text, cut between messages, cannot say of itself:
/// whoever cuts it does. The default is a whole text.
#[derive(Debug, Clone, Copy, Default)]
pub struct Part<'a> {
    /// The line that opened the block of code it begins in.
    pub block: Option<&'a str>,
    /// The backticks of the longest line after it that may close a block.
    pub closes: usize,
    /// Its first line began in the part before.
    pub begun: bool,
    /// Its last line goes on in the part after.
    pub goes_on: bool,
}

/// `text` as Telegram's HTML, where it is this part of a text: a block of
/// code goes on through a cut, and a line that a cut goes through is shown in
/// both parts as it was written, for no part has its marks whole.
pub fn render_part(text: &str, part: &Part) -> String {
    let mut marked = Marked {
        text,
        marks: Vec::new(),
    };
    marked.blocks(part);
    let output = marked.shown();
    // Of only marks nothing would be read, which Telegram refuses.
    if !text.trim().is_empty() && plain(&output).trim().is_empty() {
        encode_safe(text).to_string()
    } else if output.is_empty() {
        "&nbsp;".to_string()
    } else {
        output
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

/// What a person wrote, as they wrote it, under a heading of ours (or what
/// is left of one after a cut).
pub fn render_said(heading: &str, words: &str) -> String {
    let words = encode_safe(words);
    if heading.is_empty() {
        return words.into_owned();
    }
    format!("<b>{}</b>{words}", encode_safe(heading))
}

/// What stands in the place of a mark.
enum Shown {
    /// A format begins: its tag, and its name.
    Open(String, &'static str),
    /// The format opened last ends.
    Close,
    /// These characters.
    As(&'static str),
}

/// A stretch of a line with one meaning.
enum Token {
    /// Marks of one kind together, that may be of a pair.
    Run(char, Range<usize>),
    /// Code between equal runs of backticks: it all, and what is inside.
    Code(Range<usize>, Range<usize>),
    /// A link: it all, its label, and its address.
    Link(Range<usize>, Range<usize>, Range<usize>),
}

/// How many formats one inside another are looked for.
const DEEP: u32 = 8;

struct Marked<'a> {
    text: &'a str,
    /// The marks taken out, in order, and what is there instead.
    marks: Vec<(Range<usize>, Shown)>,
}

impl Marked<'_> {
    /// Blocks of code, and the lines that are not in one.
    fn blocks(&mut self, part: &Part) {
        let mut lines = Vec::new();
        let mut at = 0;
        for line in self.text.split_inclusive('\n') {
            lines.push(at..at + line.len());
            at += line.len();
        }
        let last = lines.len();
        let cut = |n: usize| n == 0 && part.begun || n + 1 == last && part.goes_on;
        let text = self.text;
        let fences: Vec<_> = (lines.iter().enumerate())
            .map(|(n, line)| fence(&text[line.clone()]).filter(|_| !cut(n)))
            .collect();
        // The longest fence that closes from each line on.
        let mut closing = vec![part.closes; last + 1];
        for (n, own) in fences.iter().enumerate().rev() {
            let own = own.filter(|(_, info)| info.is_empty());
            closing[n] = closing[n + 1].max(own.map_or(0, |(ticks, _)| ticks));
        }
        let mut open = part.block.and_then(fence);
        if let Some((_, info)) = open {
            self.marks.push((0..0, block(info)));
        }
        // Where the line after the one that opened the block begins.
        let mut content = 0;
        for (n, line) in lines.into_iter().enumerate() {
            match (open, fences[n]) {
                (Some((ticks, _)), Some((t, ""))) if t >= ticks => {
                    // With the line break before it; its own one stays.
                    let from = content.max(line.start.saturating_sub(1));
                    let to = line.start + text[line].trim_end().len();
                    self.marks.push((from..to, Shown::Close));
                    open = None;
                }
                (Some(_), _) => {}
                (None, Some((ticks, info))) if closing[n + 1] >= ticks => {
                    content = line.end;
                    self.marks.push((line, block(info)));
                    open = Some((ticks, info));
                }
                _ if cut(n) => {}
                _ => {
                    let end = line.start + text[line.clone()].trim_end().len();
                    self.inline(line.start..end, 0);
                }
            }
        }
    }

    /// The runs of marks, the code and the links of a stretch of a line.
    fn tokens(&self, of: &Range<usize>) -> Vec<Token> {
        let text = &self.text[..of.end];
        let mut out = Vec::new();
        // Lengths of backticks that no other run after them has.
        let mut alone = Vec::new();
        let mut at = of.start;
        while let Some(c) = text[at..].chars().next() {
            let long = |c: char| text[at..].len() - text[at..].trim_start_matches(c).len();
            let run = if "`*_".contains(c) { long(c) } else { 0 };
            let end = at + run;
            match c {
                '`' if !alone.contains(&run) => {
                    if let Some(close) = same_run(&text[end..], run) {
                        let inside = end..end + close;
                        at = inside.end + run;
                        out.push(Token::Code(inside.start - run..at, inside));
                        continue;
                    }
                    alone.push(run);
                    at = end;
                }
                '`' => at = end,
                '*' | '_' => {
                    out.push(Token::Run(c, at..end));
                    at = end;
                }
                '[' => {
                    if let Some((label, url)) = link(text, at) {
                        let whole = at..url.end + 1;
                        at = whole.end;
                        out.push(Token::Link(whole, label, url));
                    } else {
                        at += 1;
                    }
                }
                // Said to be no mark.
                '\\' if text[at + 1..].starts_with(['*', '_', '`', '[']) => at += 2,
                _ => at += c.len_utf8(),
            }
        }
        out
    }

    /// The marks of a stretch of a line.
    fn inline(&mut self, of: Range<usize>, deep: u32) {
        let tokens = self.tokens(&of);
        let mut alone: Vec<(char, usize)> = Vec::new();
        let mut n = 0;
        while let Some(token) = tokens.get(n) {
            n += 1;
            match token {
                Token::Code(whole, inside) => {
                    let open = Shown::Open("<code>".into(), "</code>");
                    self.marks.push((whole.start..inside.start, open));
                    self.marks.push((inside.end..whole.end, Shown::Close));
                }
                Token::Link(whole, label, url) => {
                    let url = &self.text[url.clone()];
                    let (open, close, end) = if is_telegram_link_url(url) {
                        let tag = format!("<a href=\"{}\">", encode_safe(url));
                        (Shown::Open(tag, "</a>"), Shown::Close, whole.end)
                    } else {
                        // Telegram opens no other: the address is shown.
                        (Shown::As(""), Shown::As(" "), label.end + 1)
                    };
                    self.marks.push((whole.start..label.start, open));
                    self.inline(label.clone(), deep + 1);
                    self.marks.push((label.end..end, close));
                }
                Token::Run(c, open) => {
                    let kind = (*c, open.len());
                    let Some(tags) = tags(kind).filter(|_| deep < DEEP) else {
                        continue;
                    };
                    if alone.contains(&kind) || !self.opens(kind, open, &of) {
                        continue;
                    }
                    let Some((pair, close)) = self.end_of(kind, &tokens[n..], &of) else {
                        alone.push(kind);
                        continue;
                    };
                    n += pair + 1;
                    self.marks
                        .push((open.clone(), Shown::Open(tags.0.into(), tags.1)));
                    self.inline(open.end..close.start, deep + 1);
                    self.marks.push((close.clone(), Shown::Close));
                }
            }
        }
    }

    /// Where a format ends: which token, and its mark there. Three stars end
    /// one of two and the one of one that began inside it, or the reverse.
    fn end_of(
        &self,
        kind: (char, usize),
        tokens: &[Token],
        of: &Range<usize>,
    ) -> Option<(usize, Range<usize>)> {
        let mut inside = false;
        for (n, token) in tokens.iter().enumerate() {
            let Token::Run(c, run) = token else { continue };
            let (c, long) = (*c, run.len());
            let both = c == '*' && long == 3 && inside;
            if ((c, long) == kind || c == kind.0 && both) && self.closes(kind, run, of) {
                return Some((n, run.end - kind.1..run.end));
            }
            inside |= c == kind.0 && long + kind.1 == 3 && self.opens((c, long), run, of);
        }
        None
    }

    /// Whether a mark may begin a format.
    fn opens(&self, kind: (char, usize), mark: &Range<usize>, of: &Range<usize>) -> bool {
        let before = self.text[of.start..mark.start].chars().next_back();
        let after = self.text[mark.end..of.end].chars().next();
        against(kind, before, after, ")]}", ")]},;»”")
    }

    /// Whether it may end one.
    fn closes(&self, kind: (char, usize), mark: &Range<usize>, of: &Range<usize>) -> bool {
        let before = self.text[of.start..mark.start].chars().next_back();
        let after = self.text[mark.end..of.end].chars().next();
        against(kind, after, before, "([{", "([{«“")
    }

    /// The text with its formats, all closed where it ends.
    fn shown(&self) -> String {
        let mut output = String::new();
        let mut open = Vec::new();
        let mut at = 0;
        for (mark, shown) in &self.marks {
            self.text_of(at..mark.start, &mut output);
            at = mark.end;
            match shown {
                Shown::Open(tag, close) => {
                    open.push(*close);
                    output.push_str(tag);
                }
                Shown::Close => output.push_str(open.pop().unwrap_or_default()),
                Shown::As(text) => output.push_str(text),
            }
        }
        self.text_of(at..self.text.len(), &mut output);
        output.extend(open.into_iter().rev());
        output
    }

    fn text_of(&self, range: Range<usize>, output: &mut String) {
        if let Some(text) = self.text.get(range) {
            output.push_str(&encode_safe(&text.replace('\r', "")));
        }
    }
}

/// Whether a mark stands against what it marks (`inside`) and out of any word
/// (`2**10`), and not for itself: quoted (`"*"`), in a path (`src/**/*.rs`,
/// where `**a**/**b**` are two marked words) or, one star alone, in a product
/// or a comment (`(a)*b*(c)`, `/*a*/`). `beyond`: the brackets that end what
/// is outside; `never`: what no marked text has at this side.
fn against(
    kind: (char, usize),
    outside: Option<char>,
    inside: Option<char>,
    beyond: &str,
    never: &str,
) -> bool {
    let Some(inside) = inside.filter(|c| !c.is_whitespace() && !never.contains(*c)) else {
        return false;
    };
    outside.is_none_or(|c| {
        let star = kind == ('*', 1) && (c == '/' || beyond.contains(c));
        let path = c == '/' && matches!(inside, '/' | '.');
        !word(c) && c != '\\' && c != inside && !star && !path
    })
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn tags(kind: (char, usize)) -> Option<(&'static str, &'static str)> {
    match kind {
        ('*' | '_', 1) => Some(("<i>", "</i>")),
        ('*', 2) => Some(("<b>", "</b>")),
        ('*', 3) => Some(("<b><i>", "</i></b>")),
        // `__init__.py`
        _ => None,
    }
}

/// A block of code in this language, or none.
fn block(info: &str) -> Shown {
    let class = match info {
        "" => String::new(),
        info => format!(" class=\"language-{}\"", encode_safe(info)),
    };
    Shown::Open(format!("<pre><code{class}>"), "</code></pre>")
}

/// The backticks a line of a block of code begins or ends with, and what it
/// says after them: one word (the language), or nothing.
fn fence(line: &str) -> Option<(usize, &str)> {
    let line = line.trim();
    let info = line.trim_start_matches('`');
    let ticks = line.len() - info.len();
    let info = info.trim_start();
    let one = !info.contains(|c: char| c == '`' || c.is_whitespace());
    (ticks >= 3 && one).then_some((ticks, info))
}

/// Where the next run of exactly `run` backticks is.
fn same_run(text: &str, run: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(next) = text[at..].find('`') {
        let start = at + next;
        let rest = text[start..].trim_start_matches('`');
        at = text.len() - rest.len();
        if at - start == run {
            return Some(start);
        }
    }
    None
}

/// The label and the address of the link that begins at `at`. The address
/// goes to the parenthesis that closes it, with those inside it paired.
fn link(text: &str, at: usize) -> Option<(Range<usize>, Range<usize>)> {
    let label = at + 1..at + 1 + text[at + 1..].find(['[', ']'])?;
    let address = label.end + 2;
    if !text[label.end..].starts_with("](") || text[label.clone()].trim().is_empty() {
        return None;
    }
    let mut open = 0u32;
    for (i, c) in text[address..].char_indices() {
        match c {
            '(' => open += 1,
            ')' if open == 0 => return (i > 0).then_some((label, address..address + i)),
            ')' => open -= 1,
            c if c.is_whitespace() => return None,
            _ => {}
        }
    }
    None
}

fn is_telegram_link_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["http://", "https://", "tg://"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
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

    /// Review of #2158, case 4: each of these lost what it says.
    #[test]
    fn what_is_no_pair_of_marks_stays_as_it_was_written() {
        for text in [
            "¿Cuánto da 2**10? ¿Y 3**4?",
            "Calculá 3*4*5",
            "``` and the result is 30.",
            "```sh\nno end",
            "src/**/*.rs and lib/**/*.rs",
            "a/*.rs b/*.rs",
            "f(**kw) and g(*args, **kw)",
            "(a)*b*(c)",
            "(*a)*(*b)",
            "/*a*/",
            "\"*\" or \"*\", '**' or '**'",
            "[a](https://example.org/a b)",
            "[a](https://example.org/(b)",
            "2*3 *a*b",
        ] {
            let html = render_markdown_to_html(text);
            assert_eq!(plain(&html), text, "{html}");
        }
        let html = render_markdown_to_html("```\nx\n``` and the result is 30.");
        assert_eq!(plain(&html), "```\nx\n``` and the result is 30.");
    }

    #[test]
    fn a_format_in_prose_is_shown() {
        for (text, html) in [
            ("(**importante**)", "(<b>importante</b>)"),
            ("«**así**»", "«<b>así</b>»"),
            ("**Nota:** texto", "<b>Nota:</b> texto"),
            ("**a**/**b**", "<b>a</b>&#x2F;<b>b</b>"),
            ("**a**, **b**. **c**)", "<b>a</b>, <b>b</b>. <b>c</b>)"),
            ("**a**(b), *c*: d", "<b>a</b>(b), <i>c</i>: d"),
            ("***a*** **b _c_**", "<b><i>a</i></b> <b>b <i>c</i></b>"),
            ("**a *b*** **c**", "<b>a <i>b</i></b> <b>c</b>"),
            ("*a **b***", "<i>a <b>b</b></i>"),
            ("|**a**|", "|<b>a</b>|"),
            ("**1,5 kg\\***", "<b>1,5 kg\\*</b>"),
            ("``a ` b``", "<code>a ` b</code>"),
            ("```echo hola```", "<code>echo hola</code>"),
            ("**`a_b`**", "<b><code>a_b</code></b>"),
            (
                "[Title](https://example.org/pages/Title_(film)).",
                "<a href=\"https:&#x2F;&#x2F;example.org&#x2F;pages&#x2F;Title_(film)\">Title</a>.",
            ),
        ] {
            assert_eq!(render_markdown_to_html(text), html);
        }
        // Marks that cross: the first pair.
        assert_eq!(render_markdown_to_html("**a *b** c*"), "<b>a *b</b> c*");
    }

    #[test]
    fn a_part_shows_what_its_cut_says_and_no_more() {
        let part = |text: &str, part: Part| render_part(text, &part);
        let whole = Part::default();
        let rs = Some("```rs");
        // A block goes on in the next part, and one that never ends is none.
        assert_eq!(
            part("**a**\n```rs\nlet a;\n", Part { closes: 3, ..whole }),
            "<b>a</b>\n<pre><code class=\"language-rs\">let a;\n</code></pre>"
        );
        assert_eq!(part("```rs\nlet a;\n", whole), "```rs\nlet a;\n");
        assert_eq!(
            part("(2)**(3)**(4)\n```\n**end**", Part { block: rs, ..whole }),
            "<pre><code class=\"language-rs\">(2)**(3)**(4)</code></pre>\n<b>end</b>"
        );
        // The line that the cut goes through is as it was written.
        let cut = Part {
            begun: true,
            goes_on: true,
            ..whole
        };
        assert_eq!(
            part("words** x\n**so**\nand **bold ", cut),
            "words** x\n<b>so</b>\nand **bold "
        );
        assert_eq!(part("```\n**x**\n```", cut), "```\n<b>x</b>\n```");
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

    /// The letters and digits a person is given: what is read, the language
    /// of a block, and where a link goes.
    fn given(html: &str) -> String {
        let mut all = plain(html);
        for name in ["href=\"", "class=\"language-"] {
            for tag in html.split(name).skip(1) {
                let value = tag.split('"').next().unwrap_or("");
                all.push_str(&html_escape::decode_html_entities(value));
            }
        }
        letters(&all)
    }

    fn letters(text: &str) -> String {
        let mut all: Vec<char> = text.chars().filter(|c| c.is_alphanumeric()).collect();
        all.sort_unstable();
        all.into_iter().collect()
    }

    /// Any text, whole or any part of one: well formed, never empty, no longer to read
    /// than what was written, and with every letter and digit of it. A mark
    /// that is gone is of a format that is shown.
    #[test]
    fn any_text_and_any_part_keeps_all_that_it_says() {
        let pieces = [
            "**",
            "*",
            "_",
            "***",
            "`",
            "``",
            "```",
            "\n",
            "\n```\n",
            "\n```rs\n",
            "``` 30.",
            " ",
            "a",
            "2",
            "ñ",
            "🐆",
            "/",
            ".",
            "(",
            ")",
            "\"",
            "[a](b)",
            "[a b](https://c/d_(e))",
            "[*a*](https://c)",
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
        for _ in 0..40_000 {
            let text: String = (0..next(16)).map(|_| pieces[next(pieces.len())]).collect();
            let html = render_markdown_to_html(&text);
            assert!(well_formed(&html), "{text:?} {html}");
            assert_eq!(given(&html), letters(&text), "{text:?} {html}");
            let marks = |s: &str| s.chars().filter(|c| "*_`[]()".contains(*c)).count();
            let formats = html.contains("<b>")
                || html.contains("<i>")
                || html.contains("<code")
                || html.contains("<a ")
                || text.contains("](b)");
            assert!(
                formats || marks(&plain(&html)) == marks(&text),
                "{text:?} {html}"
            );
            for n in 0..4 {
                let part = Part {
                    block: [None, Some("```"), Some("````rs")][next(3)],
                    closes: [0, 3, 4][next(3)],
                    begun: n & 1 == 1,
                    goes_on: n & 2 == 2,
                };
                let html = render_part(&text, &part);
                assert!(well_formed(&html), "{text:?} {part:?} {html}");
                assert!(!html.is_empty());
                let read = plain(&html);
                assert!(
                    units(&read) <= units(&text).max(1),
                    "{text:?} {part:?} {html}"
                );
                // What is read of a part is of that part.
                let mut left = letters(&text);
                for c in letters(&read).chars() {
                    let at = left.find(c);
                    let at = at.unwrap_or_else(|| panic!("{c} more: {text:?} {part:?} {html}"));
                    left.remove(at);
                }
                // And what is not read is where a link goes, or a language.
                for c in left.chars() {
                    assert!(
                        given(&html).contains(c),
                        "{c} lost: {text:?} {part:?} {html}"
                    );
                }
            }
        }
    }
}
