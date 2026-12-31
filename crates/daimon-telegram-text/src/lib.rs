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
    render_part("", input, "")
}

/// `text` as Telegram's HTML, where it is a part of a long text cut between
/// messages: `before` and `after` are the rest of it. A format that began in
/// an earlier part goes on in it, and one that ends in a later part begins.
/// A mark that the cut goes through is shown in both as it was written.
pub fn render_part(before: &str, text: &str, after: &str) -> String {
    let whole = format!("{before}{text}{after}");
    let shown = before.len()..before.len() + text.len();
    let mut marked = Marked {
        text: &whole,
        cuts: [shown.start, shown.end],
        marks: Vec::new(),
    };
    marked.blocks();
    let output = marked.shown(&shown);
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
    /// Where the part that is shown begins and ends.
    cuts: [usize; 2],
    /// The marks taken out, in order, and what is there instead.
    marks: Vec<(Range<usize>, Shown)>,
}

impl Marked<'_> {
    /// Blocks of code, and the lines that are not in one.
    fn blocks(&mut self) {
        let mut lines = Vec::new();
        let mut at = 0;
        for line in self.text.split_inclusive('\n') {
            lines.push(at..at + line.len());
            at += line.len();
        }
        // The longest fence that closes from each line on.
        let mut closing = vec![0; lines.len() + 1];
        for (n, line) in lines.iter().enumerate().rev() {
            let own = fence(&self.text[line.clone()]).filter(|(_, info)| info.is_empty());
            closing[n] = closing[n + 1].max(own.map_or(0, |(ticks, _)| ticks));
        }
        let mut n = 0;
        while let Some(line) = lines.get(n).cloned() {
            n += 1;
            let begun = fence(&self.text[line.clone()]);
            let Some((ticks, info)) = begun.filter(|(ticks, _)| closing[n] >= *ticks) else {
                let end = line.start + self.text[line.clone()].trim_end().len();
                self.inline(line.start..end, 0);
                continue;
            };
            let class = match info {
                "" => String::new(),
                info => format!(" class=\"language-{}\"", encode_safe(info)),
            };
            let open = Shown::Open(format!("<pre><code{class}>"), "</code></pre>");
            self.marks.push((line.clone(), open));
            while let Some(end) = lines.get(n).cloned() {
                n += 1;
                let closes = fence(&self.text[end.clone()]);
                if closes.is_some_and(|(t, info)| t >= ticks && info.is_empty()) {
                    // With the line break before it; its own one stays.
                    let from = line.end.max(end.start.saturating_sub(1));
                    let to = end.start + self.text[end].trim_end().len();
                    self.marks.push((from..to, Shown::Close));
                    break;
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
                    if let Some((label, url)) = link(text, at)
                        && !self.cuts.iter().any(|c| (at + 1..=url.end).contains(c))
                    {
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

    /// The part between `part`'s ends, with the formats that are open there.
    fn shown(&self, part: &Range<usize>) -> String {
        let mut output = String::new();
        let mut open: Vec<(&str, &str)> = Vec::new();
        let mut at = 0;
        let mut begun = false;
        for (mark, shown) in &self.marks {
            if mark.start >= part.end {
                break;
            }
            if mark.end > part.start {
                if !begun {
                    begun = true;
                    output.extend(open.iter().map(|(tag, _)| *tag));
                }
                self.text_of(at.max(part.start)..mark.start, &mut output);
            }
            at = mark.end;
            let whole = part.start <= mark.start && mark.end <= part.end;
            if mark.end > part.start && !whole {
                self.text_of(
                    mark.start.max(part.start)..mark.end.min(part.end),
                    &mut output,
                );
            }
            match shown {
                Shown::Open(tag, close) => {
                    open.push((tag, close));
                    if begun {
                        output.push_str(tag);
                    }
                }
                Shown::Close => {
                    if let Some((_, close)) = open.pop()
                        && begun
                    {
                        output.push_str(close);
                    }
                }
                Shown::As(text) if whole => output.push_str(text),
                Shown::As(_) => {}
            }
        }
        if !begun {
            output.extend(open.iter().map(|(tag, _)| *tag));
        }
        self.text_of(at.max(part.start)..part.end, &mut output);
        output.extend(open.iter().rev().map(|(_, close)| *close));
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
    fn a_cut_goes_on_with_what_it_left_open() {
        let (a, b) = ("```rs\nlet a;\nle", "t b;\n```\n**end**");
        assert_eq!(
            [render_part("", a, b), render_part(a, b, "")],
            [
                "<pre><code class=\"language-rs\">let a;\nle</code></pre>",
                "<pre><code class=\"language-rs\">t b;</code></pre>\n<b>end</b>"
            ]
        );
        let (a, b) = ("so **bold ", "words** end");
        assert_eq!(
            [render_part("", a, b), render_part(a, b, "")],
            ["so <b>bold </b>", "<b>words</b> end"]
        );
        // What the cut goes through is as it was written, on both sides.
        let (a, b) = ("see [the ", "site](https://a.b) *");
        assert_eq!(
            [render_part("", a, b), render_part(a, b, "*b**")],
            ["see [the ", "site](https:&#x2F;&#x2F;a.b) *<b></b>"]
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

    /// Any text, cut anywhere: well formed, never empty, no longer to read
    /// than what was written, and with every letter and digit of it. A mark
    /// that is gone is of a format that is shown.
    #[test]
    fn any_text_cut_anywhere_keeps_all_that_it_says() {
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
            let mut cuts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
            cuts.push(text.len());
            let (a, b) = (cuts[next(cuts.len())], cuts[next(cuts.len())]);
            let (a, b) = (a.min(b), a.max(b));
            let parts = [(0, a), (a, b), (b, text.len())];
            for (from, to) in parts {
                let part = &text[from..to];
                let html = render_part(&text[..from], part, &text[to..]);
                assert!(well_formed(&html), "{text:?} {part:?} {html}");
                assert!(!html.is_empty());
                let read = plain(&html);
                assert!(
                    units(&read) <= units(part).max(1),
                    "{text:?} {part:?} {html}"
                );
                // What is read of a part is of that part.
                let mut left = letters(part);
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
