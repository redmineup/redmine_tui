//! The frame every modal is drawn in, so they all look like Help: one width, centered, a title with
//! an Esc button, an optional filter line, key hints at the bottom, a scrollbar.
use crate::app::{App, Hit};
use crate::theme::*;
use crate::ui::{active, bold, centered, dim, hit, panel, wrap};
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

const WIDTH: u16 = 78;
const MAX_HEIGHT: u16 = 32;
/// Asks for the tallest modal.
pub const TALL: usize = MAX_HEIGHT as usize;
/// Columns of text in a modal: borders, the left pad and the scrollbar taken off.
const TEXT: u16 = WIDTH - 4;

pub struct Search<'a> {
    pub hint: &'a str,
    pub filter: &'a str,
    pub filtering: bool,
}

pub struct Popup<'a> {
    pub title: &'a str,
    /// What Esc does, on the button.
    pub esc: &'a str,
    pub search: Option<Search<'a>>,
    pub foot: &'a str,
}

/// Plain text wrapped to `width` columns, nothing dropped.
pub fn flat(text: &str, width: u16) -> Vec<String> {
    let lines: Vec<Line> = text.split('\n').map(|l| Line::raw(l.to_string())).collect();
    let plain = |l: Line| l.spans.iter().map(|s| s.content.as_ref()).collect();
    let (out, _) = wrap(&lines, width as usize, None);
    out.into_iter().map(plain).collect()
}

/// Columns a modal's text will have on this screen.
pub fn text_width(f: &Frame) -> u16 {
    TEXT.min(f.area().width.saturating_sub(4))
}

/// Draws the frame, tall enough for `rows` when the screen allows, and returns the area for them.
pub fn frame(f: &mut Frame, app: &App, p: &Popup, rows: usize) -> Rect {
    let back = p.search.as_ref();
    let back = back.is_some_and(|s| s.filtering || !s.filter.is_empty());
    let esc = format!("  esc {}  ", if back { "back" } else { p.esc });
    let full = f.area();
    let esc_w = esc.len() as u16;
    let title = flat(p.title, text_width(f).saturating_sub(esc_w + 1));
    let head = title.len() as u16 + u16::from(p.search.is_some()) + 1;
    let height = (rows.min(TALL) as u16 + head + 4)
        .min(MAX_HEIGHT)
        .min(full.height.saturating_sub(2));
    let r = centered(full, WIDTH, height);
    panel(f, r);
    let block = Block::bordered().border_style(Style::default().fg(ACCENT));
    let i = block.inner(r);
    f.render_widget(block, r);
    if i.height < head + 3 || i.width < 20 {
        return Rect::default();
    }
    let area = Rect {
        x: i.x + 1,
        width: i.width - 2,
        ..i
    };
    let row = |n: u16| Rect {
        y: area.y + n,
        height: 1,
        ..area
    };

    for (n, t) in title.iter().enumerate() {
        let t = Span::styled(t.clone(), bold());
        f.render_widget(Paragraph::new(t), row(n as u16));
    }
    let button = Rect {
        x: i.right() - esc_w,
        width: esc_w,
        ..row(0)
    };
    if !p.esc.is_empty() {
        f.render_widget(Paragraph::new(Span::styled(esc, active())), button);
        hit(app, button, Hit::Key(KeyCode::Esc));
    }

    if let Some(s) = &p.search {
        let line = if s.filtering {
            Span::raw(format!("/ {}▏", s.filter))
        } else if !s.filter.is_empty() {
            Span::raw(format!("/ {}", s.filter))
        } else {
            Span::styled(format!("/ {}", s.hint), dim())
        };
        f.render_widget(Paragraph::new(line), row(head - 2));
    }
    let foot = Paragraph::new(Span::styled(p.foot, dim()));
    f.render_widget(foot, row(i.height - 1));
    Rect {
        y: area.y + head,
        height: i.height - head - 2,
        ..area
    }
}

/// The scrollbar right of `body`, drawn only when `total` rows do not fit.
pub fn scrollbar(f: &mut Frame, body: Rect, total: usize, top: usize) {
    let page = body.height as usize;
    if page == 0 {
        return;
    }
    let len = (page * page / total.max(1)).clamp(1, page);
    let max = total.saturating_sub(page);
    let Some(at) = (top.min(max) * (page - len)).checked_div(max) else {
        return;
    };
    let bar: Vec<Line> = (0..page)
        .map(|n| {
            let on = (at..at + len).contains(&n);
            let color = if on { SUBTEXT } else { SURFACE1 };
            Line::from(Span::styled("▐", Style::default().fg(color)))
        })
        .collect();
    let track = Rect {
        x: body.right(),
        width: 1,
        ..body
    };
    f.render_widget(Paragraph::new(bar), track);
}

/// The first row to show so that row `sel` stays visible, moving `top` as little as possible.
pub fn follow(top: usize, sel: usize, page: usize) -> usize {
    top.clamp((sel + 1).saturating_sub(page.max(1)), sel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_keeps_every_character() {
        assert_eq!(flat("a\n\nb ", 20), ["a", "", "b "]);
        assert_eq!(flat("0123456789ab", 10).concat(), "0123456789ab");
        assert_eq!(flat("", 10), [""]);
    }

    #[test]
    fn follow_keeps_the_selection_on_the_page() {
        assert_eq!(follow(0, 4, 5), 0);
        assert_eq!(follow(0, 5, 5), 1);
        assert_eq!(follow(8, 3, 5), 3);
        assert_eq!(follow(2, 4, 5), 2);
        assert_eq!(follow(0, 4, 0), 4); // no room for the body
    }
}
