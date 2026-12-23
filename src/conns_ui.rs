//! Drawing of the Connections popup and of the Granted scopes viewer.

use crate::app::{App, Hit, Modal};
use crate::cfg::Conn;
use crate::conns::{self, Health, Row, Scopes};
use crate::popup::{self, Popup, Search, flat};
use crate::theme::*;
use crate::ui::{active, bold, cursor, dim, hit};
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

const FOOT: [&[(&str, &str, char)]; 2] = [
    &[
        ("Enter", "connect", '\n'),
        ("n", "new", 'n'),
        ("e", "edit", 'e'),
        ("l", "login", 'l'),
        ("o", "login with code", 'o'),
        ("x", "logout", 'x'),
    ],
    &[
        ("D", "delete", 'D'),
        ("r", "refresh", 'r'),
        ("s", "scopes", 's'),
        ("/", "filter", '/'),
        ("?", "help", '?'),
        ("q", "quit", 'q'),
    ],
];

/// Whether the hinted key can do anything with the selected Connection.
fn usable(app: &App, key: char) -> bool {
    let c = app.cfg.connections.get(app.conn_sel);
    match key {
        '\n' => c.is_some_and(|c| c.auth == "oauth" || app.conn_ok(c)),
        'l' | 'o' => c.is_some_and(|c| c.auth == "oauth"),
        'x' => c.is_some_and(|c| app.conn_ok(c)),
        'D' | 's' | 'r' | 'e' => c.is_some(),
        'q' => app.client.is_none(), // with a Server behind the popup, Esc closes it
        _ => true,
    }
}

fn fit(s: &str, w: usize) -> String {
    crate::ui::fit(s, w)
}

fn status_style(h: Option<&Health>) -> Style {
    let color = match h {
        Some(Health::Connected) => GREEN,
        Some(Health::Checking) | None => SUBTEXT,
        Some(Health::NotLoggedIn) => YELLOW,
        Some(_) => RED,
    };
    Style::default().fg(color)
}

fn auth_label(c: &Conn) -> &'static str {
    if c.auth == "apikey" {
        "API key"
    } else {
        "OAuth"
    }
}

/// One or two lines: everything on one when it fits, else the address and Auth mode go below.
fn row(app: &App, c: &Conn, width: usize) -> Vec<Line<'static>> {
    let on = app.client.is_some() && app.cfg.active == c.name;
    let dot = Span::styled(
        if on { "● " } else { "○ " },
        Style::default().fg(if on { GREEN } else { SUBTEXT }),
    );
    let health = app.checker.status.get(&c.name);
    let status = health.map_or(String::new(), Health::label);
    let status = Span::styled(fit(&status, 16), status_style(health));
    let url = c
        .url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let auth = auth_label(c);
    let room = width.saturating_sub(2 + 16);
    if c.name.width() <= 20 && url.width() + 2 + 20 + 1 + 8 <= room {
        let rest = room - 21 - 8;
        return vec![Line::from(vec![
            dot,
            Span::raw(format!("{} ", fit(&c.name, 20))),
            Span::styled(format!("{} {auth:<8}", fit(url, rest - 1)), dim()),
            status,
        ])];
    }
    vec![
        Line::from(vec![dot, Span::raw(fit(&c.name, room)), status]),
        Line::from(Span::styled(
            fit(&format!("  {url} · {auth}"), width),
            dim(),
        )),
    ]
}

fn about(app: &App, width: usize) -> String {
    let Some(c) = app.cfg.connections.get(app.conn_sel) else {
        return String::new();
    };
    if c.auth == "apikey" {
        return "Permissions inherited from user role".into();
    }
    match app.scopes.get(&c.name) {
        Some(s) => format!("{} · s Details", conns::summary(s, width * 2 - 14)),
        None if app.conn_ok(c) => {
            "Granted scopes: unknown (l logs in again and records them)".into()
        }
        None => "Not logged in".into(),
    }
}

pub fn list(f: &mut Frame, app: &App, st: &conns::List) {
    let vis = st.visible(&app.cfg.connections);
    let width = popup::text_width(f) as usize;
    let mut lines: Vec<(usize, Line)> = vec![];
    for &i in &vis {
        for mut l in row(app, &app.cfg.connections[i], width) {
            if i == app.conn_sel {
                l = cursor(l, true);
            }
            lines.push((i, l));
        }
    }
    // list, blank, two summary lines, message, two footer lines
    const BELOW: usize = 6;
    let search = Some(Search {
        hint: "press / to filter",
        filter: &st.filter,
        filtering: st.filtering,
    });
    let p = Popup {
        title: "Connections",
        esc: if app.client.is_some() { "close" } else { "" },
        search,
        foot: "",
    };
    let body = popup::frame(f, app, &p, lines.len().max(1) + BELOW - 1);
    if (body.height as usize) < BELOW {
        return;
    }
    // the frame's own foot row and the gap above it are ours too
    let body = Rect {
        height: body.height + 2,
        ..body
    };
    let h = body.height as usize - BELOW;
    let first = lines.iter().position(|l| l.0 == app.conn_sel).unwrap_or(0);
    let last = lines.iter().rposition(|l| l.0 == app.conn_sel).unwrap_or(0);
    let top = popup::follow(popup::follow(st.top.get(), last, h), first, h);
    st.top.set(top);
    let list = Rect {
        height: h as u16,
        ..body
    };
    for (n, (i, _)) in lines.iter().enumerate().skip(top).take(h) {
        let y = body.y + (n - top) as u16;
        hit(
            app,
            Rect {
                y,
                height: 1,
                ..body
            },
            Hit::ConnRow(*i),
        );
    }
    popup::scrollbar(f, list, lines.len(), top);
    let shown: Vec<Line> = if lines.is_empty() {
        let none = if app.cfg.connections.is_empty() {
            "No connections yet. Press n to add one."
        } else {
            "nothing matches"
        };
        vec![Line::from(Span::styled(none, dim()))]
    } else {
        lines.into_iter().skip(top).take(h).map(|l| l.1).collect()
    };
    f.render_widget(Paragraph::new(shown), list);

    let at = |n: usize| Rect {
        y: body.y + (h + n) as u16,
        height: 1,
        ..body
    };
    for (n, t) in flat(&about(app, width), width as u16)
        .into_iter()
        .take(2)
        .enumerate()
    {
        f.render_widget(Paragraph::new(Span::styled(t, dim())), at(1 + n));
    }
    let (msg, color) = match app.loading() {
        Some(l) => (l, YELLOW),
        None => (app.msg.0.clone(), if app.msg.1 { RED } else { GREEN }),
    };
    let msg = Span::styled(fit(&msg, width), Style::default().fg(color));
    f.render_widget(Paragraph::new(msg), at(3));
    for (n, keys) in FOOT.iter().enumerate() {
        let row = at(4 + n);
        let mut x = row.x;
        let mut spans = vec![];
        for (label, what, key) in keys.iter().filter(|k| usable(app, k.2)) {
            let w = (label.width() + 1 + what.width()) as u16;
            let code = match key {
                '\n' => KeyCode::Enter,
                c => KeyCode::Char(*c),
            };
            hit(app, Rect { x, width: w, ..row }, Hit::Key(code));
            x += w + 3;
            spans.push(Span::styled(label.to_string(), bold().fg(ACCENT)));
            spans.push(Span::styled(format!(" {what}   "), dim()));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), row);
    }
}

pub fn scopes(f: &mut Frame, app: &App, v: &Scopes) {
    let rows = v.rows();
    let width = popup::text_width(f);
    let note = "Your Redmine roles still apply on top. After the application's scopes change, l logs in again.";
    let note = flat(note, width);
    let mut lines: Vec<(usize, Line)> = vec![];
    for (n, r) in rows.iter().enumerate() {
        let (text, style) = match r {
            Row::Module { name, count, open } => (
                format!("{} {name} ({count})", if *open { "▾" } else { "▸" }),
                bold(),
            ),
            Row::Scope(s) => (format!("    {s}"), Style::default()),
        };
        for t in flat(&text, width) {
            let l = Line::from(Span::styled(t, style));
            lines.push((n, if n == v.sel { cursor(l, true) } else { l }));
        }
    }
    let title = format!("Granted scopes · {}", v.conn);
    let search = Some(Search {
        hint: "press / to filter",
        filter: &v.filter,
        filtering: v.filtering,
    });
    let p = Popup {
        title: &title,
        esc: "back",
        search,
        foot: "move j/k/↑↓ · open/close enter · copy y · filter /",
    };
    let body = popup::frame(f, app, &p, popup::TALL);
    let h = (body.height as usize).saturating_sub(note.len() + 1);
    if h == 0 {
        return;
    }
    let at = lines.iter().position(|l| l.0 == v.sel).unwrap_or(0);
    let top = popup::follow(v.top.get(), at, h);
    v.top.set(top);
    let list = Rect {
        height: h as u16,
        ..body
    };
    for (y, (n, _)) in lines.iter().skip(top).take(h).enumerate() {
        let y = body.y + y as u16;
        hit(
            app,
            Rect {
                y,
                height: 1,
                ..body
            },
            Hit::PickRow(*n),
        );
    }
    popup::scrollbar(f, list, lines.len(), top);
    let shown: Vec<Line> = if lines.is_empty() {
        vec![Line::from(Span::styled("nothing matches", dim()))]
    } else {
        lines.into_iter().skip(top).take(h).map(|l| l.1).collect()
    };
    f.render_widget(Paragraph::new(shown), list);
    let below = Rect {
        y: body.y + h as u16 + 1,
        height: note.len() as u16,
        ..body
    };
    let note: Vec<Line> = note
        .into_iter()
        .map(|t| Line::from(Span::styled(t, active().fg(SUBTEXT))))
        .collect();
    f.render_widget(Paragraph::new(note), below);
}

/// The popup lives under whatever dialog was opened from it.
pub fn draw(f: &mut Frame, app: &App) {
    let Some(st) = &app.conns else { return };
    app.hits.borrow_mut().clear();
    hit(app, f.area(), Hit::None);
    if matches!(app.modal, Modal::None | Modal::Pick(_)) {
        list(f, app, st);
    }
}
