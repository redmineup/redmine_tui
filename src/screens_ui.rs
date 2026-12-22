//! Drawing of the Screens an extension declared (ADR-0016): a `board` as columns of cards, a `series` as a chart. Plain
//! ratatui blocks and the Braille canvas; no image protocol. A terminal without color (`NO_COLOR`) shows the card color as a
//! letter.
use crate::app::{App, Hit, ScreenState};
use crate::screens::{Board, Data, Series};
use crate::theme::*;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Axis, Bar, BarChart, BarGroup, Block, Borders, Chart, Dataset, GraphType, Paragraph, Wrap,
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
    f.render_widget(Paragraph::new(Line::from(sp)), a);
}

fn board(f: &mut Frame, a: Rect, app: &App, s: &ScreenState, b: &Board) {
    let n = b.columns.len();
    if n == 0 || a.width < 4 {
        f.render_widget(Paragraph::new("Nothing to show").style(dim()), a);
        return;
    }
    let visible = ((a.width / MIN_COL) as usize).clamp(1, n);
    let mut left = s.left.get().min(n - visible);
    if s.col < left {
        left = s.col;
    }
    if s.col >= left + visible {
        left = s.col + 1 - visible;
    }
    s.left.set(left);
    let cols = Layout::horizontal(vec![Constraint::Ratio(1, visible as u32); visible]).split(a);
    let plain = std::env::var_os("NO_COLOR").is_some();
    for (k, area) in cols.iter().enumerate() {
        let ci = left + k;
        let col = &b.columns[ci];
        let on = ci == s.col;
        let bs = if on {
            Style::default().fg(ACCENT)
        } else {
            dim()
        };
        let title = format!(
            " {} ({}) ",
            fit(&col.title, area.width.saturating_sub(8) as usize),
            col.items.len()
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(bs)
            .title(title);
        let inner = block.inner(*area);
        f.render_widget(block, *area);
        hit(app, *area, Hit::Column(ci));
        let per = 2usize;
        let rows = (inner.height as usize / per).max(1);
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
        for (r, item) in col.items.iter().enumerate().skip(top).take(rows) {
            let y = inner.y + ((r - top) * per) as u16;
            let ra = Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: per as u16,
            };
            hit(app, ra, Hit::Card(ci, r));
            let selected = on && r == s.row;
            let mut mark = Span::raw(" ");
            if let Some(c) = item.color.as_deref() {
                mark = if plain {
                    Span::raw(format!("{}", letter(c)))
                } else if let Some(col) = color(c) {
                    Span::styled("▌", Style::default().fg(col))
                } else {
                    Span::raw(" ")
                };
            }
            let badge = item
                .badge
                .as_ref()
                .map(|b| format!(" [{b}]"))
                .unwrap_or_default();
            let head = format!("#{} ", item.id);
            let room = (inner.width as usize).saturating_sub(2 + head.width() + badge.width());
            let meta = if selected {
                Style::default().fg(TEXT)
            } else {
                dim()
            };
            let line1 = Line::from(vec![
                mark.clone(),
                Span::styled(head, Style::default().fg(ACCENT)),
                Span::raw(fit(&item.title, room)),
                Span::styled(badge, Style::default().fg(MAUVE)),
            ]);
            let line2 = Line::from(vec![
                mark,
                Span::styled(item.meta.clone().unwrap_or_default(), meta),
            ]);
            let st = if selected {
                Style::default().bg(CURSOR)
            } else {
                Style::default()
            };
            f.render_widget(Paragraph::new(vec![line1, line2]).style(st), ra);
        }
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
        let groups: Vec<BarGroup> =
            c.x.iter()
                .enumerate()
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
            .bar_width(4)
            .bar_gap(1)
            .group_gap(3);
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
