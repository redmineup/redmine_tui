//! Drawing of the Screens an extension declared (ADR-0016): a `board` as columns of cards, a `series` as a chart. Plain
//! ratatui blocks and the Braille canvas; no image protocol. A terminal without color (`NO_COLOR`) shows the card color as a
//! letter.
use crate::app::{App, CardMenu, Drawn, Hit, ScreenState};
use crate::screens::{Board, Data, Item, Series};
use crate::theme::*;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Axis, Bar, BarChart, BarGroup, Block, Borders, Chart, Clear, Dataset, GraphType, Paragraph,
    Wrap,
};
use unicode_width::UnicodeWidthStr;

const MIN_COL: u16 = 18;
const PALETTE: [Color; 6] = [ACCENT, YELLOW, GREEN, MAUVE, RED, TEAL];

fn dim() -> Style {
    Style::default().fg(MUTED)
}

fn hit(app: &App, r: Rect, h: Hit) {
    app.hits.borrow_mut().push((r, h));
}

/// The nine Board colors; an unknown name is drawn as no color.
pub fn color(name: &str) -> Option<Color> {
    Some(match name {
        "green" => GREEN,
        "blue" => ACCENT,
        "turquoise" => TEAL,
        "lightgreen" => Color::Rgb(208, 242, 205),
        "yellow" => YELLOW,
        "orange" => PEACH,
        "red" => RED,
        "purple" => MAUVE,
        "gray" => SUBTEXT,
        _ => return None,
    })
}

fn letter(name: &str) -> char {
    match name {
        "green" => 'g',
        "lightgreen" => 'G',
        "blue" => 'b',
        "turquoise" => 't',
        "yellow" => 'y',
        "orange" => 'o',
        "red" => 'r',
        "purple" => 'p',
        "gray" => '.',
        _ => ' ',
    }
}

fn fit(t: &str, w: usize) -> String {
    if t.width() <= w {
        return t.to_string();
    }
    let mut out = String::new();
    for c in t.chars() {
        if out.width() + 1 >= w {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

pub fn draw(f: &mut Frame, a: Rect, app: &App) {
    let Some(s) = app.scr.as_ref() else { return };
    let [tabs, body, note] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(2),
    ])
    .areas(a);
    header(f, tabs, app, s);
    match (&s.data, &s.err, s.rx.is_some()) {
        (_, Some(e), _) => {
            let t = format!("{e}\n\nr retry · Esc back");
            f.render_widget(
                Paragraph::new(t)
                    .style(Style::default().fg(RED))
                    .wrap(Wrap { trim: true }),
                body,
            );
        }
        (None, None, _) => {
            let secs = s.started.elapsed().as_secs();
            f.render_widget(
                Paragraph::new(format!(
                    "⏳ Loading {}… {secs}s   Esc cancels",
                    s.decl.title
                ))
                .style(Style::default().fg(YELLOW)),
                body,
            );
        }
        (Some(Data::Board(b)), None, _) => board(f, body, app, s, b),
        (Some(Data::Series(c)), None, _) => chart(f, body, c),
    }
    let n = match &s.data {
        Some(Data::Board(b)) => b.note.clone(),
        Some(Data::Series(c)) => c.note.clone(),
        None => String::new(),
    };
    f.render_widget(
        Paragraph::new(n).style(dim()).wrap(Wrap { trim: true }),
        note,
    );
}

fn header(f: &mut Frame, a: Rect, app: &App, s: &ScreenState) {
    let mut sp = vec![Span::raw(" ")];
    let mut x = a.x + 1;
    for (i, d) in app.ui_screens.iter().enumerate() {
        let t = format!(" {} ", d.title);
        let w = t.width() as u16;
        if x + w > a.x + a.width {
            break;
        }
        hit(
            app,
            Rect {
                x,
                y: a.y,
                width: w,
                height: 1,
            },
            Hit::ScreenTab(i),
        );
        let st = if i == s.idx {
            Style::default()
                .fg(PANEL)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            dim()
        };
        sp.push(Span::styled(t, st));
        sp.push(Span::raw(" "));
        x += w + 1;
    }
    let scope = s
        .scope
        .as_ref()
        .map(|x| format!(" · {}: {}", x.decl.title, x.label))
        .unwrap_or_default();
    sp.push(Span::styled(format!("  {}{scope}", s.project.1), dim()));
    if let Some(Data::Board(b)) = &s.data
        && !b.subtitle.is_empty()
    {
        sp.push(Span::styled(
            format!(" · {}", b.subtitle),
            Style::default().fg(GREEN),
        ));
    }
    if s.data.is_some() && s.rx.is_some() {
        sp.push(Span::styled("  ⏳ refreshing", Style::default().fg(YELLOW)));
    }
    f.render_widget(Paragraph::new(Line::from(sp)), a);
}

/// A folded column: its borders and one column of vertical text.
const FOLDED: u16 = 3;
/// The narrowest a column can be dragged.
pub const MIN_DRAG: u16 = 14;
pub const CARD_H: u16 = 4;

/// Widths of the columns to draw from `left`, as (column, x offset, width). `cols` is (folded, dragged width) per column;
/// the window always holds `sel`.
pub fn layout(
    width: u16,
    cols: &[(bool, Option<u16>)],
    wide: Option<usize>,
    left: usize,
    sel: usize,
) -> (usize, Vec<(usize, u16, u16)>) {
    let n = cols.len();
    let min = |i: usize| {
        if cols[i].0 {
            FOLDED
        } else {
            MIN_COL.min(width)
        }
    };
    let fits = |from: usize, to: usize| {
        (from..=to).map(min).map(u32::from).sum::<u32>() <= u32::from(width)
    };
    let mut left = left.min(sel).min(n.saturating_sub(1));
    while left < sel && !fits(left, sel) {
        left += 1;
    }
    while left > 0 && fits(left - 1, n - 1) {
        left -= 1;
    }
    let mut end = left;
    while end + 1 < n && fits(left, end + 1) {
        end += 1;
    }
    let shown: Vec<usize> = (left..=end).collect();
    let open: Vec<usize> = shown.iter().copied().filter(|&i| !cols[i].0).collect();
    let folded = (shown.len() - open.len()) as u16 * FOLDED;
    let room = u32::from(width.saturating_sub(folded));
    let set: Vec<u32> = open
        .iter()
        .filter_map(|&i| cols[i].1.map(u32::from))
        .collect();
    let usual = if set.is_empty() {
        100
    } else {
        set.iter().sum::<u32>() / set.len() as u32
    };
    let mut weight: Vec<u32> = open
        .iter()
        .map(|&i| cols[i].1.map_or(usual, u32::from).max(1))
        .collect();
    if let Some(k) = open.iter().position(|&i| Some(i) == wide) {
        let others: u32 = weight
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != k)
            .map(|(_, w)| *w)
            .sum();
        weight[k] = (others * 3 / 2).max(1);
    }
    let total: u32 = weight.iter().sum::<u32>().max(1);
    let floor = u32::from(MIN_DRAG).min(room / open.len().max(1) as u32);
    let mut widths: Vec<u32> = weight
        .iter()
        .map(|w| (room * w / total).max(floor))
        .collect();
    // Rounding and the floor leave a few cells over or short: the widest column takes or gives them.
    if let Some(k) = (0..widths.len()).max_by_key(|&k| widths[k]) {
        let sum: u32 = widths.iter().sum();
        widths[k] = (widths[k] + room).saturating_sub(sum);
    }
    let mut x = 0;
    let mut next = widths.into_iter();
    let out = shown
        .into_iter()
        .map(|i| {
            let w = if cols[i].0 {
                FOLDED
            } else {
                next.next().unwrap_or(0) as u16
            };
            let at = (i, x, w);
            x += w;
            at
        })
        .collect();
    (left, out)
}

/// `top` over `base`, `k` of the way.
fn mix(top: Color, base: Color, k: f32) -> Color {
    match (top, base) {
        (Color::Rgb(a, b, c), Color::Rgb(x, y, z)) => {
            let m = |t: u8, u: u8| (f32::from(u) + (f32::from(t) - f32::from(u)) * k) as u8;
            Color::Rgb(m(a, x), m(b, y), m(c, z))
        }
        _ => base,
    }
}

/// The subject in at most two lines of `w` cells, broken at a space where there is one.
fn two_lines(t: &str, w: usize) -> (String, String) {
    if t.width() <= w {
        return (t.to_string(), String::new());
    }
    let mut cut = 0;
    let mut used = 0;
    for (i, c) in t.char_indices() {
        used += c.to_string().width();
        if used > w {
            break;
        }
        cut = i + c.len_utf8();
    }
    if !t[cut..].starts_with(' ')
        && let Some(space) = t[..cut].rfind(' ')
        && space > 0
    {
        cut = space;
    }
    (
        t[..cut].trim_end().to_string(),
        fit(t[cut..].trim_start(), w),
    )
}

fn card_lines(
    item: &Item,
    w: usize,
    bar: Span<'static>,
    text: Style,
    quiet: Style,
) -> Vec<Line<'static>> {
    let inner = w.saturating_sub(2);
    let badge = item
        .badge
        .as_ref()
        .map(|b| format!("{b}sp"))
        .unwrap_or_default();
    let id = format!("#{}", item.id);
    // Where the whole tracker name does not fit, its first letter.
    let kind = item.kind.as_deref().unwrap_or("");
    let room = inner.saturating_sub(id.width() + badge.width() + 2);
    let kind: String = if kind.width() <= room {
        kind.to_string()
    } else {
        kind.chars().take(room.min(1)).collect()
    };
    let gap = inner.saturating_sub(id.width() + 1 + kind.width() + badge.width());
    let (one, two) = two_lines(&item.title, inner);
    let mut progress = match item.progress {
        Some(p) if p > 0 => {
            let full = usize::from((p + 10) / 20);
            format!("{}{} {p}%", "━".repeat(full), "─".repeat(5 - full))
        }
        _ => String::new(),
    };
    // In a narrow card the number alone, so that the name stays readable.
    if let Some(p) = item.progress.filter(|_| {
        !progress.is_empty()
            && inner.saturating_sub(progress.width() + 1)
                < item.meta.as_deref().map_or(0, |m| m.width().min(8))
    }) {
        progress = format!("{p}%");
    }
    let who = fit(
        item.meta.as_deref().unwrap_or(""),
        inner.saturating_sub(progress.width() + 1),
    );
    let space = inner.saturating_sub(who.width() + progress.width());
    let line = |spans: Vec<Span<'static>>| {
        let mut v = vec![bar.clone()];
        v.extend(spans);
        Line::from(v)
    };
    vec![
        line(vec![
            Span::styled(format!("{id} "), Style::default().fg(ACCENT)),
            Span::styled(kind, quiet),
            Span::raw(" ".repeat(gap)),
            Span::styled(badge, Style::default().fg(MAUVE)),
        ]),
        line(vec![Span::styled(one, text)]),
        line(vec![Span::styled(two, text)]),
        line(vec![
            Span::styled(who, quiet),
            Span::raw(" ".repeat(space)),
            Span::styled(progress, Style::default().fg(GREEN)),
        ]),
    ]
}

/// The card's left bar (its Board color, or the letter of it without color) and background.
fn card_look(item: &Item, selected: bool, plain: bool) -> (Span<'static>, Color) {
    let tint = item.color.as_deref().and_then(color);
    let bg = if selected {
        mix(ACCENT, CARD, 0.28)
    } else {
        tint.map_or(CARD, |c| mix(c, CARD, 0.16))
    };
    let bar = match item.color.as_deref() {
        Some(c) if plain => Span::raw(letter(c).to_string()),
        _ if selected => Span::styled("▌", Style::default().fg(ACCENT)),
        _ => Span::styled("▌", Style::default().fg(tint.unwrap_or(MUTED))),
    };
    (bar, bg)
}

fn board(f: &mut Frame, a: Rect, app: &App, s: &ScreenState, b: &Board) {
    let n = b.columns.len();
    if n == 0 || a.width < 4 {
        f.render_widget(Paragraph::new("Nothing to show").style(dim()), a);
        return;
    }
    let cols: Vec<(bool, Option<u16>)> = b
        .columns
        .iter()
        .map(|c| {
            (
                s.is_folded(c),
                app.cfg
                    .board_widths
                    .get(&format!("{}/{}", app.cfg.active, c.value))
                    .copied(),
            )
        })
        .collect();
    let wide = s
        .wide
        .as_ref()
        .and_then(|v| b.columns.iter().position(|c| &c.value == v));
    let (left, shown) = layout(a.width, &cols, wide, s.left.get(), s.col.min(n - 1));
    s.left.set(left);
    let mut drawn = vec![];
    let plain = std::env::var_os("NO_COLOR").is_some();
    let drag = app.card_drag.filter(|d| d.moved);
    let held = drag.and_then(|d| crate::app::find_card(b, d.id).map(|(c, r)| (d, c, r)));
    // Read from the last frame: this one is not drawn yet.
    let over = held.and_then(|(d, from, _)| {
        app.column_at(d.at.0)
            .filter(|&c| c != from || s.decl.ordered)
    });
    let slot = held
        .and_then(|(d, ..)| app.drop_slot(d.at.0, d.at.1))
        .filter(|_| s.decl.ordered);
    let mut marker = None;
    for &(ci, x, w) in &shown {
        let col = &b.columns[ci];
        let area = Rect {
            x: a.x + x,
            y: a.y,
            width: w,
            height: a.height,
        };
        let on = ci == s.col;
        let refused = held.is_some_and(|(_, from, r)| {
            let t = &b.columns[from].items[r].targets;
            ci != from && !t.is_empty() && !t.contains(&col.value)
        });
        let border = if over == Some(ci) {
            Style::default().fg(if refused { RED } else { GREEN })
        } else if held.is_none() && on {
            Style::default().fg(ACCENT)
        } else if refused {
            Style::default().fg(SURFACE0)
        } else {
            dim()
        };
        let block = Block::default().borders(Borders::ALL).border_style(border);
        let inner = block.inner(area);
        f.render_widget(block, area);
        hit(app, area, Hit::Column(ci));
        if cols[ci].0 {
            drawn.push(Drawn {
                col: ci,
                x: area.x,
                width: w,
                y: inner.y,
                first: col.items.len(),
            });
            let label = format!("{} {}", col.title, col.items.len());
            let down: Vec<Line> = label
                .chars()
                .take(inner.height as usize)
                .map(|c| {
                    Line::styled(
                        c.to_string(),
                        if on {
                            Style::default().fg(ACCENT)
                        } else {
                            dim()
                        },
                    )
                })
                .collect();
            f.render_widget(Paragraph::new(down), inner);
            hit(app, area, Hit::Fold(ci));
            continue;
        }
        let name = format!(
            " {} {} ",
            fit(&col.title, usize::from(w.saturating_sub(10))),
            col.items.len()
        );
        let head = Style::default()
            .fg(if on { ACCENT } else { SUBTEXT })
            .add_modifier(Modifier::BOLD);
        f.render_widget(
            Paragraph::new(Span::styled(name, head)),
            Rect {
                x: area.x + 1,
                y: area.y,
                width: w.saturating_sub(5).max(1),
                height: 1,
            },
        );
        hit(app, Rect { height: 1, ..area }, Hit::ColHead(ci));
        let fold = Rect {
            x: area.x + w.saturating_sub(4),
            y: area.y,
            width: 3,
            height: 1,
        };
        f.render_widget(Paragraph::new(Span::styled(" − ", dim())), fold);
        hit(app, fold, Hit::Fold(ci));
        let per = CARD_H + 1;
        let rows = usize::from((inner.height + 1) / per).max(1);
        let mut top = if on { s.top.get() } else { 0 };
        if on {
            if s.row < top {
                top = s.row;
            }
            if s.row >= top + rows {
                top = s.row + 1 - rows;
            }
            s.top.set(top);
        }
        drawn.push(Drawn {
            col: ci,
            x: area.x,
            width: w,
            y: inner.y,
            first: top,
        });
        if let Some((_, at)) = slot.filter(|s| s.0 == ci) {
            let y = inner.y + at.saturating_sub(top).min(rows) as u16 * per;
            marker = Some(Rect {
                x: inner.x,
                y: y.saturating_sub(1).min(area.bottom() - 1),
                width: inner.width,
                height: 1,
            });
        }
        for (r, item) in col.items.iter().enumerate().skip(top).take(rows) {
            let y = inner.y + (r - top) as u16 * per;
            let ra = Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: CARD_H.min(inner.bottom().saturating_sub(y)),
            };
            hit(app, ra, Hit::Card(ci, r));
            let source = held.is_some_and(|(d, ..)| d.id == item.id);
            let (bar, bg) = card_look(item, on && r == s.row && held.is_none(), plain);
            let text = Style::default().fg(if source { MUTED } else { TEXT });
            let quiet = Style::default().fg(if source { MUTED } else { SUBTEXT });
            let st = if source {
                Style::default()
            } else {
                Style::default().bg(bg)
            };
            f.render_widget(
                Paragraph::new(card_lines(item, usize::from(ra.width), bar, text, quiet)).style(st),
                ra,
            );
        }
        let hidden = col.items.len().saturating_sub(top + rows);
        if hidden > 0 {
            f.render_widget(
                Paragraph::new(Span::styled(format!(" ↓ {hidden} "), dim())),
                Rect {
                    x: area.x + 2,
                    y: area.bottom() - 1,
                    width: w.saturating_sub(4),
                    height: 1,
                },
            );
        }
    }
    *s.drawn.borrow_mut() = drawn;
    // Where two open columns meet, their borders are the handle that resizes them.
    for p in shown.windows(2) {
        let ((l, x, w), (r, _, _)) = (p[0], p[1]);
        if !cols[l].0 && !cols[r].0 {
            hit(
                app,
                Rect {
                    x: a.x + x + w - 1,
                    y: a.y + 1,
                    width: 2,
                    height: a.height.saturating_sub(1),
                },
                Hit::ColBorder(l, r),
            );
        }
    }
    // The held card, drawn over everything at whole cells.
    if let Some((d, c, r)) = held {
        let item = &b.columns[c].items[r];
        let width = d.width.min(a.width);
        let x =
            d.at.0
                .saturating_sub(d.grab.0)
                .clamp(a.x, a.right().saturating_sub(width));
        let y =
            d.at.1
                .saturating_sub(d.grab.1)
                .clamp(a.y, a.bottom().saturating_sub(CARD_H));
        let ra = Rect {
            x,
            y,
            width,
            height: CARD_H.min(a.height),
        };
        let (bar, _) = card_look(item, true, plain);
        f.render_widget(Clear, ra);
        let st = Style::default().bg(mix(ACCENT, CARD, 0.4));
        let text = Style::default().fg(TEXT).add_modifier(Modifier::BOLD);
        f.render_widget(
            Paragraph::new(card_lines(
                item,
                usize::from(width),
                bar,
                text,
                Style::default().fg(TEXT),
            ))
            .style(st),
            ra,
        );
    }
    // Over the held card, so the place stays visible.
    if let Some(m) = marker {
        let line = "━".repeat(usize::from(m.width));
        f.render_widget(
            Paragraph::new(Span::styled(line, Style::default().fg(GREEN))),
            m,
        );
    }
}

/// The card menu, at the pointer and kept on screen.
pub fn menu(f: &mut Frame, app: &App, m: &CardMenu) {
    let full = f.area();
    let key = |k: KeyCode| match k {
        KeyCode::Enter => "↵".to_string(),
        KeyCode::Char(c) => c.to_string(),
        _ => String::new(),
    };
    let w = 26.min(full.width);
    let h = (m.items.len() as u16 + 2).min(full.height);
    let r = Rect {
        x: m.at.0.min(full.width - w),
        y: m.at.1.min(full.height - h),
        width: w,
        height: h,
    };
    f.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(PANEL))
        .title(format!(" #{} ", m.id));
    let inner = block.inner(r);
    f.render_widget(block, r);
    for (i, (label, k)) in m.items.iter().enumerate().take(usize::from(inner.height)) {
        let row = Rect {
            y: inner.y + i as u16,
            height: 1,
            ..inner
        };
        let st = if i == m.sel {
            Style::default().fg(PANEL).bg(ACCENT)
        } else {
            Style::default().fg(TEXT)
        };
        let pad = usize::from(inner.width).saturating_sub(label.width() + 3);
        f.render_widget(
            Paragraph::new(format!(" {label}{}{} ", " ".repeat(pad), key(*k))).style(st),
            row,
        );
        hit(app, row, Hit::MenuRow(i));
    }
}

fn ymax(c: &Series, stacked: bool) -> f64 {
    let n = c.x.len();
    let mut m = 0f64;
    for i in 0..n {
        let col: Vec<f64> = c
            .series
            .iter()
            .map(|s| s.values.get(i).copied().unwrap_or(0.0))
            .collect();
        m = m.max(if stacked {
            col.iter().sum()
        } else {
            col.iter().cloned().fold(0.0, f64::max)
        });
    }
    if m <= 0.0 { 1.0 } else { m }
}

fn x_labels(c: &Series) -> Vec<String> {
    let n = c.x.len();
    match n {
        0 => vec![],
        1 => vec![c.x[0].clone()],
        _ => vec![c.x[0].clone(), c.x[n / 2].clone(), c.x[n - 1].clone()],
    }
}

fn legend(c: &Series) -> Line<'static> {
    Line::from(
        c.series
            .iter()
            .enumerate()
            .flat_map(|(k, s)| {
                [
                    Span::styled(" ■ ", Style::default().fg(PALETTE[k % PALETTE.len()])),
                    Span::raw(format!("{} ", s.name)),
                ]
            })
            .collect::<Vec<_>>(),
    )
}

pub fn chart(f: &mut Frame, a: Rect, c: &Series) {
    if c.x.is_empty() || c.series.is_empty() {
        f.render_widget(Paragraph::new("No data yet").style(dim()), a);
        return;
    }
    let title = format!(" {} ", c.title);
    if c.series.iter().all(|s| s.style == "bar") {
        let (bars, inner) = (c.series.len() as u16, a.width.saturating_sub(2));
        let need =
            |w: u16, gap: u16, sep: u16| (bars * w + (bars - 1) * gap + sep) * c.x.len() as u16;
        let (width, gap, sep) = [(4, 1, 3), (3, 1, 2), (3, 0, 2), (2, 0, 1), (1, 0, 1)]
            .into_iter()
            .find(|&(w, g, p)| need(w, g, p) <= inner + p)
            .unwrap_or((1, 0, 1));
        let skip = c.x.len().saturating_sub(
            usize::from((inner + sep) / (bars * width + (bars - 1) * gap + sep)).max(1),
        );
        let groups: Vec<BarGroup> =
            c.x.iter()
                .enumerate()
                .skip(skip)
                .map(|(i, x)| {
                    let bars: Vec<Bar> = c
                        .series
                        .iter()
                        .enumerate()
                        .map(|(k, s)| {
                            let v = s.values.get(i).copied().unwrap_or(0.0).max(0.0);
                            Bar::default()
                                .value(v.round() as u64)
                                .style(Style::default().fg(PALETTE[k % PALETTE.len()]))
                        })
                        .collect();
                    BarGroup::default()
                        .label(Line::from(fit(x, 12)))
                        .bars(&bars)
                })
                .collect();
        let legend = legend(c);
        let mut w = BarChart::default()
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(dim())
                    .title(title)
                    .title_bottom(legend),
            )
            .bar_width(width)
            .bar_gap(gap)
            .group_gap(sep);
        for g in groups {
            w = w.data(g);
        }
        f.render_widget(w, a);
        return;
    }
    let stacked = c.series.iter().any(|s| s.style == "area");
    let mut acc = vec![0f64; c.x.len()];
    let mut data: Vec<Vec<(f64, f64)>> = vec![];
    for s in &c.series {
        let pts: Vec<(f64, f64)> = (0..c.x.len())
            .map(|i| {
                let v = s.values.get(i).copied().unwrap_or(0.0);
                if stacked {
                    acc[i] += v;
                    (i as f64, acc[i])
                } else {
                    (i as f64, v)
                }
            })
            .collect();
        data.push(pts);
    }
    let top = ymax(c, stacked) * 1.1;
    let sets: Vec<Dataset> = c
        .series
        .iter()
        .zip(&data)
        .enumerate()
        .map(|(k, (s, pts))| {
            Dataset::default()
                .name(s.name.clone())
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(PALETTE[k % PALETTE.len()]))
                .data(pts)
        })
        .collect();
    let xmax = (c.x.len().max(2) - 1) as f64;
    let w = Chart::new(sets)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(dim())
                .title(title)
                .title_bottom(legend(c)),
        )
        .legend_position(None)
        .x_axis(
            Axis::default()
                .style(dim())
                .bounds([0.0, xmax])
                .labels(x_labels(c)),
        )
        .y_axis(Axis::default().style(dim()).bounds([0.0, top]).labels(vec![
            "0".to_string(),
            format!("{:.0}", top / 2.0),
            format!("{top:.0}"),
        ]));
    f.render_widget(w, a);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::Line as L;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render(c: &Series) -> String {
        let mut t = Terminal::new(TestBackend::new(60, 14)).unwrap();
        t.draw(|f| chart(f, f.area(), c)).unwrap();
        t.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<Vec<_>>()
            .chunks(60)
            .map(|r| r.join(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn series(style: &str) -> Series {
        Series {
            title: "Burn".into(),
            x: vec!["01-05".into(), "01-06".into(), "01-07".into()],
            series: vec![
                L {
                    name: "Remaining".into(),
                    values: vec![5.0, 3.0, 1.0],
                    style: style.into(),
                },
                L {
                    name: "Ideal".into(),
                    values: vec![5.0, 2.5, 0.0],
                    style: style.into(),
                },
            ],
            note: String::new(),
        }
    }

    #[test]
    fn lines_and_stacked_areas_draw_axis_labels_and_a_legend() {
        for st in ["line", "area"] {
            let t = render(&series(st));
            assert!(
                t.contains("Burn") && t.contains("01-05") && t.contains("01-07"),
                "{st}"
            );
            assert!(t.contains("Remaining") && t.contains("Ideal"), "{st}");
        }
    }

    #[test]
    fn bars_draw_group_labels_and_a_legend() {
        let t = render(&series("bar"));
        assert!(t.contains("01-05") && t.contains("Remaining"), "{t}");
    }

    #[test]
    fn columns_fill_the_width_and_the_selected_one_stays_in_view() {
        let cols = [(false, None), (false, None), (false, None), (true, None)];
        let (left, out) = layout(100, &cols, None, 0, 0);
        assert_eq!(left, 0);
        assert_eq!(out.iter().map(|c| c.2).sum::<u16>(), 100);
        assert_eq!(out[3].2, FOLDED);
        let wide = layout(100, &cols, Some(1), 0, 1).1;
        assert!(wide[1].2 > 2 * wide[0].2, "{wide:?}");
        let (left, out) = layout(40, &cols, None, 0, 2);
        assert!(left > 0 && out.iter().any(|c| c.0 == 2), "{out:?}");
        let dragged = layout(90, &[(false, Some(60)), (false, Some(30))], None, 0, 0).1;
        assert_eq!((dragged[0].2, dragged[1].2), (60, 30));
    }

    #[test]
    fn a_long_subject_takes_two_lines_broken_at_a_space() {
        assert_eq!(two_lines("short", 10), ("short".into(), String::new()));
        assert_eq!(
            two_lines("Calendar integration for teams", 12).0,
            "Calendar"
        );
        assert_eq!(two_lines("abcdefghij", 4), ("abcd".into(), "efg…".into()));
    }

    #[test]
    fn many_bars_show_the_latest_days_in_a_narrow_pane() {
        let mut c = series("bar");
        c.x = (1..=30).map(|d| format!("{d:02}")).collect();
        c.series[0].values = vec![1.0; 30];
        c.series[1].values = vec![1.0; 30];
        let t = render(&c);
        assert!(t.contains("30") && !t.contains("01"), "{t}");
    }

    #[test]
    fn the_nine_board_colors_have_a_letter_and_unknown_ones_none() {
        for n in [
            "green",
            "blue",
            "turquoise",
            "lightgreen",
            "yellow",
            "orange",
            "red",
            "purple",
            "gray",
        ] {
            assert!(color(n).is_some() && letter(n) != ' ', "{n}");
        }
        assert!(color("pink").is_none());
    }
}
