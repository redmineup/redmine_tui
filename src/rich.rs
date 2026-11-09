//! Markdown and Textile (via a Markdown conversion) rendered to styled lines; fenced code is syntax-highlighted.
use crate::rm::clean;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use regex::Regex;
use std::sync::OnceLock;
use syntect::easy::HighlightLines;
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn cached(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).unwrap())
}

macro_rules! re {
    ($p:expr) => {{
        static R: OnceLock<Regex> = OnceLock::new();
        cached(&R, $p)
    }};
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fmt {
    Auto,
    Textile,
    Markdown,
}

impl Fmt {
    pub fn next(self) -> Fmt {
        match self {
            Fmt::Auto => Fmt::Textile,
            Fmt::Textile => Fmt::Markdown,
            Fmt::Markdown => Fmt::Auto,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Fmt::Auto => "auto",
            Fmt::Textile => "textile",
            Fmt::Markdown => "markdown",
        }
    }
    pub fn parse(s: &str) -> Fmt {
        match s {
            "textile" => Fmt::Textile,
            "markdown" => Fmt::Markdown,
            _ => Fmt::Auto,
        }
    }
}

fn syntaxes() -> &'static SyntaxSet {
    static S: OnceLock<SyntaxSet> = OnceLock::new();
    S.get_or_init(two_face::syntax::extra_newlines)
}
fn theme() -> &'static syntect::highlighting::Theme {
    static T: OnceLock<two_face::theme::EmbeddedLazyThemeSet> = OnceLock::new();
    T.get_or_init(two_face::theme::extra).get(two_face::theme::EmbeddedThemeName::CatppuccinMocha)
}

const CODE_BG: Color = Color::Rgb(30, 30, 46);

fn highlight(code: &str, lang: &str) -> Vec<Line<'static>> {
    let ss = syntaxes();
    let syn = (!lang.is_empty()).then(|| ss.find_syntax_by_token(lang)).flatten().unwrap_or_else(|| ss.find_syntax_plain_text());
    let mut h = HighlightLines::new(syn, theme());
    let mut out = vec![];
    for l in LinesWithEndings::from(code) {
        let spans: Vec<Span<'static>> = match h.highlight_line(l, ss) {
            Ok(r) => r
                .into_iter()
                .map(|(st, t)| {
                    let c = st.foreground;
                    Span::styled(t.trim_end_matches('\n').to_string(), Style::default().fg(Color::Rgb(c.r, c.g, c.b)).bg(CODE_BG))
                })
                .collect(),
            Err(_) => vec![Span::styled(l.trim_end_matches('\n').to_string(), Style::default().bg(CODE_BG))],
        };
        let mut spans = spans;
        spans.insert(0, Span::styled(" ", Style::default().bg(CODE_BG)));
        out.push(Line::from(spans));
    }
    out
}

/// Which markup the text looks like. Redmine's API does not say, so score the markers.
pub fn detect(t: &str) -> Fmt {
    static R: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (tx, md) = R.get_or_init(|| {
        (
            Regex::new(r#"(?m)^(h[1-6]\.\s|bq\.\s|p[<>=()]*\.\s|\|_\.)|<pre>|(^|\s)"[^"\n]+":\S+|(^|\s)!\S+!(\s|$)|^\s*@[^@\n]+@\s*$"#).unwrap(),
            Regex::new(r"(?m)^#{1,6}\s|^```|\*\*[^*\n]+\*\*|\]\([^)\n]+\)|^>\s|^\|[-: |]+\|\s*$").unwrap(),
        )
    });
    if tx.find_iter(t).count() > md.find_iter(t).count() { Fmt::Textile } else { Fmt::Markdown }
}

pub fn textile_to_md(t: &str) -> String {
    static R: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let rules = R.get_or_init(|| {
        let r = |p: &str, s| (Regex::new(p).unwrap(), s);
        vec![
            r(r#"(^|[\s(\[])\*([^\s*](?:[^*\n]*[^\s*])?)\*($|[\s.,;:!?)\]])"#, "${1}**${2}**${3}"),
            r(r#"(^|[\s(\[])_([^\s_](?:[^_\n]*[^\s_])?)_($|[\s.,;:!?)\]])"#, "${1}*${2}*${3}"),
            r(r#"(^|[\s(\[])-([^\s-](?:[^-\n]*[^\s-])?)-($|[\s.,;:!?)\]])"#, "${1}~~${2}~~${3}"),
            r(r#"@([^@\n]+)@"#, "`${1}`"),
            r(r#""([^"\n]+)":(https?://[^\s<]+|/[^\s<]*)"#, "[${1}](${2})"),
            r(r#"!([^\s!]+\.(?:png|jpe?g|gif|svg|webp))!"#, "![image](${1})"),
        ]
    });
    let hdr = Regex::new(r"^h([1-6])[<>=()]*\.\s+(.*)$").unwrap();
    let list = Regex::new(r"^([*#]+)\s+(.*)$").unwrap();
    let cellp = Regex::new(r"^[_<>=^~/\\\d()]*\.\s*").unwrap();
    let mut out: Vec<String> = vec![];
    let mut in_pre = false;
    let mut pre_dot = false;
    let mut table: Vec<Vec<String>> = vec![];
    let flush_table = |table: &mut Vec<Vec<String>>, out: &mut Vec<String>| {
        for (i, r) in table.iter().enumerate() {
            out.push(format!("| {} |", r.join(" | ")));
            if i == 0 {
                out.push(format!("|{}|", vec!["---"; r.len()].join("|")));
            }
        }
        if !table.is_empty() {
            out.push(String::new());
        }
        table.clear();
    };
    for raw in t.replace("\r\n", "\n").lines() {
        let line = raw.trim_end();
        if in_pre {
            let close = line.contains("</pre>") || (pre_dot && line.trim().is_empty());
            let body = line.replace("</code>", "").replace("</pre>", "");
            if close {
                if !body.trim().is_empty() {
                    out.push(body);
                }
                out.push("```".into());
                in_pre = false;
            } else {
                out.push(body);
            }
            continue;
        }
        if let Some(rest) = line.trim_start().strip_prefix("<pre>").or_else(|| line.trim_start().strip_prefix("pre. ")) {
            let lang = re!(r#"<code class="(\w+)""#).captures(rest).map(|c| c[1].to_string()).unwrap_or_default();
            let rest = re!(r"<code[^>]*>").replace(rest, "").to_string();
            pre_dot = line.trim_start().starts_with("pre. ");
            out.push(format!("```{lang}"));
            if rest.contains("</pre>") {
                out.push(rest.replace("</code>", "").replace("</pre>", ""));
                out.push("```".into());
            } else {
                if !rest.trim().is_empty() {
                    out.push(rest);
                }
                in_pre = true;
            }
            continue;
        }
        if line.starts_with('|') && line.ends_with('|') && line.len() > 1 {
            let cells = line[1..line.len() - 1].split('|').map(|c| cellp.replace(c.trim(), "").trim().to_string()).collect();
            table.push(cells);
            continue;
        }
        flush_table(&mut table, &mut out);
        let mut l = line.to_string();
        if let Some(c) = hdr.captures(&l) {
            out.push(format!("{} {}", "#".repeat(c[1].parse().unwrap_or(1)), &c[2]));
            continue;
        }
        if let Some(rest) = l.strip_prefix("bq. ") {
            l = format!("> {rest}");
        } else if let Some(c) = list.captures(&l) {
            let ind = "  ".repeat(c[1].len() - 1);
            let m = if c[1].starts_with('#') { "1." } else { "-" };
            l = format!("{ind}{m} {}", &c[2]);
        } else if let Some(c) = re!(r"^p[<>=()]*\.\s+(.*)$").captures(&l) {
            l = c[1].to_string();
        }
        for (re, rep) in rules {
            l = re.replace_all(&l, *rep).to_string();
        }
        out.push(l.replace("<notextile>", "").replace("</notextile>", ""));
    }
    flush_table(&mut table, &mut out);
    out.join("\n")
}

struct R {
    lines: Vec<Line<'static>>,
    cur: Vec<Span<'static>>,
    styles: Vec<Style>,
    lists: Vec<Option<u64>>,
    marker: Option<String>,
    quote: usize,
    code: Option<(String, String)>,
    html_pre: Option<String>,
    link: Vec<String>,
    table: Option<Vec<Vec<String>>>,
    cell: Option<String>,
    in_item_tight: bool,
    width: usize,
}

impl R {
    fn style(&self) -> Style {
        self.styles.last().copied().unwrap_or_default()
    }
    fn prefix(&mut self) -> Vec<Span<'static>> {
        let mut p = vec![];
        for _ in 0..self.quote {
            p.push(Span::styled("▎ ", Style::default().fg(Color::DarkGray)));
        }
        let depth = self.lists.len();
        if depth > 0 {
            let ind = "  ".repeat(depth - 1);
            match self.marker.take() {
                Some(m) => p.push(Span::raw(format!("{ind}{m}"))),
                None => p.push(Span::raw(format!("{ind}  "))),
            }
        }
        p
    }
    fn flush(&mut self) {
        if self.cur.is_empty() {
            return;
        }
        let mut l = self.prefix();
        l.append(&mut self.cur);
        self.lines.push(Line::from(l));
    }
    fn blank(&mut self) {
        self.flush();
        if self.lines.last().map(|l| !l.spans.is_empty()).unwrap_or(false) {
            self.lines.push(Line::default());
        }
    }
    fn text(&mut self, t: &str) {
        if let Some(c) = &mut self.cell {
            c.push_str(t);
        } else if let Some((_, b)) = &mut self.code {
            b.push_str(t);
        } else if let Some(b) = &mut self.html_pre {
            b.push_str(t);
        } else {
            let st = self.style();
            self.cur.push(Span::styled(t.to_string(), st));
        }
    }
    fn render_table(&mut self, rows: Vec<Vec<String>>) {
        let n = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if n == 0 {
            return;
        }
        let mut w: Vec<usize> = (0..n).map(|i| rows.iter().map(|r| r.get(i).map(|c| c.width()).unwrap_or(0)).max().unwrap_or(0)).collect();
        // A row is sum(w + 2 padding) + (n - 1) separators; shrink the widest column until it fits.
        let budget = self.width.max(n * 5);
        while w.iter().map(|x| x + 2).sum::<usize>() + (n - 1) > budget {
            let (i, m) = w.iter().enumerate().max_by_key(|(_, x)| **x).map(|(i, x)| (i, *x)).unwrap();
            if m <= 3 {
                break;
            }
            w[i] -= 1;
        }
        let cut = |c: &str, width: usize| -> String {
            if c.width() <= width {
                return c.to_string();
            }
            let mut o = String::new();
            for ch in c.chars() {
                if o.width() + ch.width().unwrap_or(0) + 1 > width {
                    break;
                }
                o.push(ch);
            }
            o.push('…');
            o
        };
        for (ri, r) in rows.iter().enumerate() {
            let mut sp = vec![];
            for (i, &wi) in w.iter().enumerate().take(n) {
                let c = cut(r.get(i).map(String::as_str).unwrap_or(""), wi);
                let pad = wi.saturating_sub(c.width());
                let st = if ri == 0 { Style::default().add_modifier(Modifier::BOLD) } else { Style::default() };
                sp.push(Span::styled(format!(" {c}{} ", " ".repeat(pad)), st));
                if i + 1 < n {
                    sp.push(Span::styled("│", Style::default().fg(Color::DarkGray)));
                }
            }
            self.lines.push(Line::from(sp));
            if ri == 0 {
                self.lines.push(Line::from(Span::styled(w.iter().map(|x| "─".repeat(x + 2)).collect::<Vec<_>>().join("┼"), Style::default().fg(Color::DarkGray))));
            }
        }
        self.lines.push(Line::default());
    }
}

fn strip_tags(h: &str) -> String {
    Regex::new(r"<[^>]*>").unwrap().replace_all(h, "").to_string()
}

fn markdown(src: &str, width: usize) -> Vec<Line<'static>> {
    let mut r = R { lines: vec![], cur: vec![], styles: vec![], lists: vec![], marker: None, quote: 0, code: None, html_pre: None, link: vec![], table: None, cell: None, in_item_tight: false, width };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for ev in Parser::new_ext(src, opts) {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    r.flush();
                    let c = match level {
                        HeadingLevel::H1 => Color::Rgb(245, 194, 231),
                        HeadingLevel::H2 => Color::Rgb(250, 179, 135),
                        _ => Color::Rgb(137, 180, 250),
                    };
                    let mut st = Style::default().fg(c).add_modifier(Modifier::BOLD);
                    if level == HeadingLevel::H1 {
                        st = st.add_modifier(Modifier::UNDERLINED);
                    }
                    r.styles.push(st);
                }
                Tag::BlockQuote(_) => {
                    r.flush();
                    r.quote += 1;
                }
                Tag::CodeBlock(k) => {
                    r.flush();
                    let lang = match k {
                        CodeBlockKind::Fenced(l) => l.split_whitespace().next().unwrap_or("").to_string(),
                        _ => String::new(),
                    };
                    r.code = Some((lang, String::new()));
                }
                Tag::List(first) => {
                    r.flush();
                    r.lists.push(first);
                }
                Tag::Item => {
                    r.flush();
                    let m = match r.lists.last_mut() {
                        Some(Some(n)) => {
                            let s = format!("{n}. ");
                            *n += 1;
                            s
                        }
                        _ => "• ".to_string(),
                    };
                    r.marker = Some(m);
                    r.in_item_tight = true;
                }
                Tag::Emphasis => r.styles.push(r.style().add_modifier(Modifier::ITALIC)),
                Tag::Strong => r.styles.push(r.style().add_modifier(Modifier::BOLD)),
                Tag::Strikethrough => r.styles.push(r.style().add_modifier(Modifier::CROSSED_OUT)),
                Tag::Link { dest_url, .. } => {
                    r.link.push(dest_url.to_string());
                    r.styles.push(r.style().fg(Color::Rgb(137, 180, 250)).add_modifier(Modifier::UNDERLINED));
                }
                Tag::Image { dest_url, .. } => {
                    r.link.push(dest_url.to_string());
                    r.text("[image: ");
                }
                Tag::Table(_) => {
                    r.flush();
                    r.table = Some(vec![]);
                }
                Tag::TableHead | Tag::TableRow => {
                    if let Some(t) = &mut r.table {
                        t.push(vec![]);
                    }
                }
                Tag::TableCell => r.cell = Some(String::new()),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    if r.lists.is_empty() { r.blank() } else { r.flush() }
                }
                TagEnd::Heading(_) => {
                    r.styles.pop();
                    r.blank();
                }
                TagEnd::BlockQuote(_) => {
                    r.flush();
                    r.quote = r.quote.saturating_sub(1);
                    if r.quote == 0 {
                        r.blank();
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, body)) = r.code.take() {
                        if !lang.is_empty() {
                            r.lines.push(Line::from(Span::styled(format!(" {lang} "), Style::default().fg(Color::DarkGray).bg(CODE_BG))));
                        }
                        r.lines.extend(highlight(&body, &lang));
                        r.lines.push(Line::default());
                    }
                }
                TagEnd::List(_) => {
                    r.flush();
                    r.lists.pop();
                    if r.lists.is_empty() {
                        r.blank();
                    }
                }
                TagEnd::Item => r.flush(),
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                    r.styles.pop();
                }
                TagEnd::Link => {
                    r.styles.pop();
                    if let Some(u) = r.link.pop() {
                        let shown = r.cur.last().map(|s| s.content.to_string()).unwrap_or_default();
                        if shown != u {
                            r.cur.push(Span::styled(format!(" ({u})"), Style::default().fg(Color::DarkGray)));
                        }
                    }
                }
                TagEnd::Image => {
                    r.link.pop();
                    r.text("]");
                }
                TagEnd::TableCell => {
                    if let (Some(c), Some(t)) = (r.cell.take(), &mut r.table)
                        && let Some(row) = t.last_mut() {
                            row.push(c);
                        }
                }
                TagEnd::Table => {
                    if let Some(t) = r.table.take() {
                        r.render_table(t);
                    }
                }
                _ => {}
            },
            Event::Text(t) => r.text(&t),
            Event::Code(c) => {
                if let Some(cell) = &mut r.cell {
                    cell.push_str(&c);
                } else {
                    r.cur.push(Span::styled(format!(" {c} "), Style::default().fg(Color::Rgb(249, 226, 175)).bg(CODE_BG)));
                }
            }
            Event::SoftBreak | Event::HardBreak => r.flush(),
            Event::Rule => {
                r.flush();
                r.lines.push(Line::from(Span::styled("─".repeat(40), Style::default().fg(Color::DarkGray))));
            }
            Event::TaskListMarker(done) => r.cur.push(Span::raw(if done { "[x] " } else { "[ ] " })),
            Event::Html(h) | Event::InlineHtml(h) => {
                let lower = h.to_lowercase();
                if lower.contains("<pre") {
                    r.html_pre = Some(String::new());
                    let rest = strip_tags(&h);
                    if let Some(b) = &mut r.html_pre {
                        b.push_str(&rest);
                    }
                }
                if lower.contains("</pre>") {
                    if let Some(b) = r.html_pre.take() {
                        r.flush();
                        r.lines.extend(highlight(&b, ""));
                        r.lines.push(Line::default());
                    }
                } else if r.html_pre.is_some() {
                    let s = strip_tags(&h);
                    if !lower.contains("<pre") {
                        r.text(&s);
                    }
                } else if lower.starts_with("<br") {
                    r.flush();
                } else {
                    let s = strip_tags(&h);
                    if !s.trim().is_empty() {
                        r.text(&s);
                    }
                }
            }
            _ => {}
        }
    }
    r.flush();
    while r.lines.last().map(|l| l.spans.is_empty()).unwrap_or(false) {
        r.lines.pop();
    }
    r.lines
}

/// `rich == false` shows the source as it is (cleaned of control characters).
pub fn render(text: &str, fmt: Fmt, rich: bool, width: usize) -> Vec<Line<'static>> {
    let t = clean(text);
    if !rich {
        return t.lines().map(|l| Line::raw(l.to_string())).collect();
    }
    let f = if fmt == Fmt::Auto { detect(&t) } else { fmt };
    let md = if f == Fmt::Textile { textile_to_md(&t) } else { t };
    markdown(&md, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(l: &[Line]) -> String {
        l.iter().map(|x| x.spans.iter().map(|s| s.content.to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn textile_becomes_rendered_text() {
        let t = "h2. Steps\n\n* one *bold*\n* two\n\n<pre><code class=\"ruby\">puts 1\n</code></pre>\n\n|_.A|_.B|\n|1|2|\n\nsee \"docs\":https://x.io";
        assert_eq!(detect(t), Fmt::Textile);
        let o = plain(&render(t, Fmt::Auto, true, 80));
        assert!(o.contains("Steps") && !o.contains("h2.") && o.contains("• one bold") && o.contains("puts 1") && o.contains("A │ B") && o.contains("docs (https://x.io)"), "{o}");
    }

    #[test]
    fn wide_tables_shrink_to_the_pane() {
        let t = "|a|b|\n|---|---|\n|aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa|bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb|";
        let l = render(t, Fmt::Markdown, true, 40);
        assert!(l.iter().all(|x| x.spans.iter().map(|s| s.content.width()).sum::<usize>() <= 40), "{:?}", plain(&l));
        assert!(plain(&l).contains('…'));
    }

    #[test]
    fn markdown_code_is_highlighted_and_raw_mode_is_untouched() {
        let t = "# Title\n\n```ruby\ndef x; end\n```\n\n**b** and `c`";
        assert_eq!(detect(t), Fmt::Markdown);
        let l = render(t, Fmt::Auto, true, 80);
        let colors: std::collections::HashSet<_> = l.iter().flat_map(|x| x.spans.iter()).filter_map(|s| s.style.fg).collect();
        assert!(colors.len() > 2, "expected syntax colours");
        assert_eq!(plain(&render(t, Fmt::Auto, false, 80)), t);
    }
}
