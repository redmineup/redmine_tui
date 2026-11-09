use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

/// Text selected with the mouse in the Detail pane; positions are (wrapped line, display column) of the content, so scrolling keeps them.
pub struct Sel {
    pub id: i64,
    pub tab: usize,
    pub anchor: (usize, usize),
    pub extent: (usize, usize),
    pub live: bool,
}

impl Sel {
    pub fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.extent { (self.anchor, self.extent) } else { (self.extent, self.anchor) }
    }

    /// The columns of line `l` covered by the selection, end exclusive.
    pub fn cols(&self, l: usize) -> Option<(usize, usize)> {
        let (lo, hi) = self.ordered();
        (l >= lo.0 && l <= hi.0).then(|| (if l == lo.0 { lo.1 } else { 0 }, if l == hi.0 { hi.1 + 1 } else { usize::MAX }))
    }
}

fn hit(col: usize, w: usize, a: usize, b: usize) -> bool {
    col < b && col + w.max(1) > a
}

/// The selected text, one line per wrapped line, trailing blanks trimmed.
pub fn text(lines: &[String], lo: (usize, usize), hi: (usize, usize)) -> String {
    (lo.0..=hi.0)
        .filter_map(|l| {
            let line = lines.get(l)?;
            let (a, b) = (if l == lo.0 { lo.1 } else { 0 }, if l == hi.0 { hi.1 + 1 } else { usize::MAX });
            let mut col = 0;
            let mut s = String::new();
            for ch in line.chars() {
                let w = ch.width().unwrap_or(0);
                if hit(col, w, a, b) {
                    s.push(ch);
                }
                col += w;
            }
            Some(s.trim_end().to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The run of non-blank characters under `col` (inclusive display columns); a blank selects just itself.
pub fn word(line: &str, col: usize) -> (usize, usize) {
    let mut cells = vec![];
    let mut c = 0;
    for ch in line.chars() {
        let w = ch.width().unwrap_or(0);
        cells.push((ch, c, c + w.max(1) - 1));
        c += w;
    }
    let Some(i) = cells.iter().position(|x| col >= x.1 && col <= x.2) else { return (col, col) };
    if cells[i].0.is_whitespace() {
        return (cells[i].1, cells[i].2);
    }
    let (mut a, mut b) = (i, i);
    while a > 0 && !cells[a - 1].0.is_whitespace() {
        a -= 1;
    }
    while b + 1 < cells.len() && !cells[b + 1].0.is_whitespace() {
        b += 1;
    }
    (cells[a].1, cells[b].2)
}

/// Reverse the cells of `line` in display columns `a..b`.
pub fn highlight(line: Line<'static>, a: usize, b: usize) -> Line<'static> {
    let (style, alignment) = (line.style, line.alignment);
    let mut out: Vec<Span<'static>> = vec![];
    let mut col = 0;
    for sp in line.spans {
        for ch in sp.content.chars() {
            let w = ch.width().unwrap_or(0);
            let st = if hit(col, w, a, b) { sp.style.add_modifier(Modifier::REVERSED) } else { sp.style };
            match out.last_mut() {
                Some(l) if l.style == st => l.content.to_mut().push(ch),
                _ => out.push(Span::styled(ch.to_string(), st)),
            }
            col += w;
        }
    }
    Line { spans: out, style, alignment }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_spans_lines_and_trims() {
        let l = vec!["hello world  ".to_string(), "second".into(), "third line".into()];
        assert_eq!(text(&l, (0, 6), (0, 10)), "world");
        assert_eq!(text(&l, (0, 6), (2, 4)), "world\nsecond\nthird");
        assert_eq!(text(&l, (1, 0), (9, 9)), "second\nthird line");
    }

    #[test]
    fn word_is_a_non_blank_run() {
        assert_eq!(word("see #123, ok", 5), (4, 8));
        assert_eq!(word("a  b", 1), (1, 1));
        assert_eq!(word("ab", 9), (9, 9));
        assert_eq!(text(&["see #123, ok".to_string()], (0, 4), (0, 8)), "#123,");
    }

    #[test]
    fn highlight_reverses_only_the_range() {
        let h = highlight(Line::raw("abcd"), 1, 3);
        let rev: Vec<(String, bool)> = h.spans.iter().map(|s| (s.content.to_string(), s.style.add_modifier.contains(Modifier::REVERSED))).collect();
        assert_eq!(rev, vec![("a".into(), false), ("bc".into(), true), ("d".into(), false)]);
    }
}
