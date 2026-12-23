use crate::app::*;
use crate::context::other_end;
use crate::popup::{self, flat, Popup, Search};
use crate::rm::s;
use crate::theme::*;
use regex::Regex;
use std::sync::OnceLock;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn is_expanded(app: &App) -> bool {
    app.expanded.unwrap_or_else(|| ratatui::crossterm::terminal::size().map(|(w, _)| w >= 100).unwrap_or(false))
}

pub fn dim() -> Style {
    Style::default().fg(MUTED)
}
pub fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}
/// The active tab and the selected link: a solid accent block, as Herdr's buttons.
pub fn active() -> Style {
    bold().fg(PANEL).bg(ACCENT)
}
/// Paints the cursor row; muted text is lifted so it stays readable on the fill.
fn cursor(mut l: Line<'static>, focused: bool) -> Line<'static> {
    let (bg, lifted) = if focused { (CURSOR, TEXT) } else { (SURFACE1, SUBTEXT) };
    for sp in l.spans.iter_mut().filter(|sp| sp.style.fg == Some(MUTED)) {
        sp.style.fg = Some(lifted);
    }
    l.style(Style::default().bg(bg))
}
/// Clears `r` and paints a modal's surface on it.
pub fn panel(f: &mut Frame, r: Rect) {
    f.render_widget(Clear, r);
    f.buffer_mut().set_style(r, Style::default().fg(TEXT).bg(PANEL));
}
pub fn hit(app: &App, r: Rect, h: Hit) {
    app.hits.borrow_mut().push((r, h));
}
fn date(v: &Value) -> String {
    s(v).chars().take(16).collect::<String>().replace('T', " ")
}
fn short_date(v: &Value) -> String {
    s(v).chars().skip(5).take(11).collect::<String>().replace('T', " ")
}

/// Truncates with an ellipsis and pads to exactly `w` columns.
fn fit(t: &str, w: usize) -> String {
    let mut o = String::new();
    let mut cw = 0;
    for c in t.chars() {
        let a = c.width().unwrap_or(0);
        if cw + a > w {
            break;
        }
        o.push(c);
        cw += a;
    }
    if o.width() < t.width() && w > 0 {
        while o.width() + 1 > w {
            o.pop();
        }
        o.push('…');
    }
    let pad = w.saturating_sub(o.width());
    o + &" ".repeat(pad)
}

pub fn centered(a: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(a.width), h.min(a.height));
    Rect { x: a.x + (a.width - w) / 2, y: a.y + (a.height - h) / 2, width: w, height: h }
}

fn kv(k: &str, v: String) -> Line<'static> {
    Line::from(vec![Span::styled(format!("{k}: "), dim()), Span::raw(v)])
}

fn focus_border(on: bool) -> Style {
    Style::default().fg(if on { ACCENT } else { MUTED })
}

pub fn draw(f: &mut Frame, app: &App) {
    app.hits.borrow_mut().clear();
    let full = f.area();
    f.buffer_mut().set_style(full, Style::default().fg(TEXT));
    let [head, chips_a, body, msg, bar_a] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(3), Constraint::Length(1), Constraint::Length(1)]).areas(f.area());
    let view = match app.view {
        View::Conns => "Connections",
        View::Issues => "Issues",
        View::Detail => "Issue",
        View::Agents => "Agents",
        View::Screens => "Screens",
    };
    let mut h = vec![Span::styled(" redmine_tui ", bold().fg(ACCENT))];
    if app.client.is_some() {
        h.push(Span::raw(format!("{} ({}) ", app.cfg.active, app.user)));
    } else {
        h.push(Span::styled("not connected ", Style::default().fg(YELLOW)));
    }
    h.push(Span::styled(format!("· {view} "), dim()));
    if let Some(b) = app.busy.clone().or_else(|| app.loading()) {
        h.push(Span::styled(format!("⏳ {b}"), Style::default().fg(YELLOW)));
    }
    f.render_widget(Paragraph::new(Line::from(h)), head);

    if matches!(app.view, View::Issues | View::Detail) {
        chips(f, app, chips_a);
    }

    let wide = is_expanded(app);
    match app.view {
        View::Conns => conns(f, body, app),
        View::Issues | View::Detail if wide => {
            let lw = (body.width as u32 * app.split as u32 / 100) as u16;
            let (l, r) = (Rect { width: lw, ..body }, Rect { x: body.x + lw, width: body.width - lw, ..body });
            app.split_area.set((body.x, body.width));
            issue_list(f, l, app);
            hit(app, r, Hit::DetailArea);
            right_pane(f, r, app);
            hit(app, Rect { x: body.x + lw.saturating_sub(1), y: body.y, width: 2, height: body.height }, Hit::Divider);
        }
        View::Issues => issue_list(f, body, app),
        View::Detail => {
            hit(app, body, Hit::DetailArea);
            detail(f, body, app);
        }
        View::Agents => agents(f, body, app),
        View::Screens => crate::screens_ui::draw(f, body, app),
    }

    f.render_widget(Paragraph::new(Span::styled(app.msg.0.clone(), if app.msg.1 { Style::default().fg(RED) } else { Style::default().fg(GREEN) })), msg);
    bottom_bar(f, app, bar_a);
    modal(f, app);
}

// ---------- header chips ----------

fn chips(f: &mut Frame, app: &App, a: Rect) {
    let fl = &app.filters;
    let mut x = a.x + 1;
    let mut sp: Vec<Span> = vec![Span::raw(" ")];
    let mut add = |label: String, chip: Chip, clearable: bool, active: bool| {
        let text = format!(" {label} ");
        let w = text.width() as u16;
        let cw = if clearable { 2 } else { 0 };
        if x + w + cw + 1 > a.x + a.width {
            return;
        }
        let st = if active { Style::default().bg(SURFACE1) } else { dim() };
        hit(app, Rect { x, y: a.y, width: w, height: 1 }, Hit::Chip(chip.clone(), false));
        sp.push(Span::styled(text, st));
        x += w;
        if clearable {
            hit(app, Rect { x, y: a.y, width: 2, height: 1 }, Hit::Chip(chip, true));
            sp.push(Span::styled("✕ ", st.fg(RED)));
            x += 2;
        }
        sp.push(Span::raw(" "));
        x += 1;
    };
    match &fl.project {
        Some((_, n)) => add(format!("Project: {n}"), Chip::Project, true, true),
        None => add("All projects".into(), Chip::Project, false, false),
    }
    if let Some((_, n, _)) = &fl.query {
        add(format!("Query: {n}"), Chip::Query, true, true);
    }
    if let Some(t) = &fl.search {
        add(format!("Subject: {t}"), Chip::Search, true, true);
    }
    if fl.query.is_none() {
        let st = match fl.status.as_str() {
            "*" => "all".to_string(),
            o if o.parse::<i64>().is_ok() => app.statuses.iter().find(|x| x.0.to_string() == o).map(|x| x.1.clone()).unwrap_or(o.into()),
            o => o.to_string(),
        };
        add(format!("Status: {st}"), Chip::Status, fl.status != "open", fl.status != "open");
        if fl.mine {
            add("Assigned to me".into(), Chip::Mine, true, true);
        } else {
            add("Anyone".into(), Chip::Mine, false, false);
        }
    }
    let (sf, desc) = fl.sort.clone().unwrap_or(("updated_on".into(), true));
    add(format!("Sort: {} {}", field_label(&SORT_FIELDS, &sf), if desc { "↓" } else { "↑" }), Chip::Sort, fl.sort.is_some(), fl.sort.is_some());
    match &fl.scope {
        Some(sc) => add(format!("{}: {}", sc.decl.title, sc.label), Chip::Scope, true, true),
        None if !app.ui_scopes.is_empty() && fl.project.is_some() => add("Scope: none".into(), Chip::Scope, false, false),
        None => {}
    }
    match &fl.group {
        Some(g) => add(format!("Group: {}", field_label(&GROUP_FIELDS, g)), Chip::Group, true, true),
        None => add("Group: none".into(), Chip::Group, false, false),
    }
    f.render_widget(Paragraph::new(Line::from(sp)), a);
}

// ---------- bottom bar ----------

fn bar_hints(view: View, herdr: bool) -> Vec<(&'static str, &'static str, KeyCode)> {
    let mut h: Vec<(&'static str, &'static str, KeyCode)> = match view {
        View::Conns => vec![("Enter", "connect", KeyCode::Enter), ("n", "new", KeyCode::Char('n')), ("l", "login", KeyCode::Char('l')), ("o", "login with a code", KeyCode::Char('o')), ("x", "logout", KeyCode::Char('x')), ("D", "delete", KeyCode::Char('D')), ("Esc", "back", KeyCode::Esc), ("?", "help", KeyCode::Char('?'))],
        View::Issues => vec![("Tab", "issue", KeyCode::Tab), ("←→", "page", KeyCode::Right), ("/", "search", KeyCode::Char('/')), ("q", "query", KeyCode::Char('q')), ("P", "project", KeyCode::Char('P')), ("f", "status", KeyCode::Char('f')), ("s", "sort", KeyCode::Char('s')), ("G", "group", KeyCode::Char('G')), ("x", "reset", KeyCode::Char('x')), ("Y", "copy", KeyCode::Char('Y')), ("?", "help", KeyCode::Char('?'))],
        View::Detail => vec![("Tab", "list", KeyCode::Tab), ("1-3", "section", KeyCode::Char('1')), ("←→", "prev/next", KeyCode::Right), ("n", "link", KeyCode::Char('n')), ("b", "back", KeyCode::Char('b')), ("d", "download", KeyCode::Char('d')), ("c", "note", KeyCode::Char('c')), ("s", "status", KeyCode::Char('s')), ("p", "priority", KeyCode::Char('p')), ("u", "assignee", KeyCode::Char('u')), ("a", "agent", KeyCode::Char('a')), ("Y", "copy", KeyCode::Char('Y')), ("?", "help", KeyCode::Char('?'))],
        View::Agents => vec![("Enter", "open issue", KeyCode::Enter), ("f", "focus", KeyCode::Char('f')), ("l", "relink", KeyCode::Char('l')), ("p", "primary", KeyCode::Char('p')), ("d", "unlink", KeyCode::Char('d')), ("Esc", "back", KeyCode::Esc)],
        View::Screens => vec![("Enter", "issue", KeyCode::Enter), ("Tab", "screen", KeyCode::Tab), ("r", "refresh", KeyCode::Char('r')), ("S", "scope", KeyCode::Char('S')), ("Esc", "back", KeyCode::Esc), ("?", "help", KeyCode::Char('?'))],
    };
    if !herdr {
        h.retain(|x| x.0 != "a" || view != View::Detail);
        for x in h.iter_mut().filter(|x| x.0 == "1-3") {
            x.0 = "1-2";
        }
    }
    h
}

/// Hints for the view plus what registered extensions add (ADR-0016): nothing when none declared a Screen or Scope.
fn bar_hints_for(app: &App) -> Vec<(&'static str, &'static str, KeyCode)> {
    let mut h = bar_hints(app.view.clone(), app.herdr);
    match app.view {
        View::Issues => {
            let at = h.iter().position(|x| x.0 == "G").map_or(h.len(), |i| i + 1);
            let mut extra = vec![];
            if !app.ui_scopes.is_empty() && app.filters.project.is_some() {
                extra.push(("S", "scope", KeyCode::Char('S')));
            }
            if app.screens_ready() {
                extra.push(("B", "screens", KeyCode::Char('B')));
            }
            h.splice(at..at, extra);
        }
        View::Screens => {
            let mut extra = vec![];
            if app.scr.as_ref().is_some_and(|s| s.decl.mv.is_some()) {
                extra.push(("m", "move", KeyCode::Char('m')));
            }
            if app.scr.as_ref().is_some_and(|s| s.scope.as_ref().is_some_and(|x| x.decl.mv.is_some())) {
                extra.push(("s", "to scope", KeyCode::Char('s')));
            }
            h.splice(1..1, extra);
        }
        // on the Agents section these keys act on the selected session
        View::Detail if app.detail.as_ref().is_some_and(|d| d.tab == 2) => {
            h.retain(|x| x.0 != "p" && x.0 != "d");
            let at = h.iter().position(|x| x.0 == "c").unwrap_or(h.len());
            h.splice(at..at, bar_hints(View::Agents, true).into_iter().filter(|x| matches!(x.0, "f" | "l" | "p" | "d")));
        }
        _ => {}
    }
    h.retain(|x| usable(app, x.0));
    h
}

/// Whether the hinted key can do anything now; one that would only answer with an error is not shown.
fn usable(app: &App, key: &str) -> bool {
    let session = |issue| app.arows(issue).get(app.arow_sel).cloned();
    match app.view {
        View::Conns => {
            let c = app.cfg.connections.get(app.conn_sel);
            match key {
                "Enter" => c.is_some_and(|c| c.auth == "oauth" || app.conn_ok(c)),
                "l" | "o" => c.is_some_and(|c| c.auth == "oauth"),
                "x" => c.is_some_and(|c| app.conn_ok(c)),
                "D" => c.is_some(),
                "Esc" => app.client.is_some(),
                _ => true,
            }
        }
        View::Issues => match key {
            "Tab" | "Y" => app.cur_id().is_some_and(|id| app.detail_err.as_ref().is_none_or(|e| e.0 != id)),
            "←→" => app.has_page(-1) || app.has_page(1),
            "x" => app.filters.any(),
            _ => true,
        },
        View::Detail => {
            let Some(d) = &app.detail else { return true };
            let filled = |k: &str| d.issue[k].as_array().is_some_and(|a| !a.is_empty());
            match key {
                "←→" => app.issues.items.len() > 1 || app.has_page(-1) || app.has_page(1),
                "n" => !app.links.borrow().is_empty(),
                "b" => !app.nav.is_empty(),
                // the Server lists the statuses the workflow allows; one that does not send the list is asked on save
                "s" => match d.issue["allowed_statuses"].as_array() {
                    Some(a) => a.iter().any(|x| x["id"] != d.issue["status"]["id"]),
                    None => !app.statuses.is_empty(),
                },
                "f" => session(Some(d.id)).is_some_and(|r| r.1.is_some()),
                "l" => session(Some(d.id)).is_some(),
                "p" | "d" if d.tab == 2 => session(Some(d.id)).is_some(),
                "p" => !app.priorities.is_empty(),
                "d" => filled("attachments"),
                _ => true,
            }
        }
        View::Agents => match key {
            "Enter" => session(None).is_some_and(|r| r.0.conn == app.cfg.active),
            "f" => session(None).is_some_and(|r| r.1.is_some()),
            "l" | "p" | "d" => session(None).is_some(),
            _ => true,
        },
        View::Screens => match key {
            "Enter" | "s" => app.card().is_some(),
            "m" => app.card().is_some() && app.board().is_some_and(|b| b.columns.len() > 1),
            "Tab" => app.ui_screens.len() > 1,
            "S" => !app.ui_scopes.is_empty(),
            _ => true,
        },
    }
}

fn detail_tabs(herdr: bool, notes: usize) -> Vec<String> {
    let mut t = vec!["1 Overview".to_string(), format!("2 Conversation ({notes})")];
    if herdr {
        t.push("3 Agents".into());
    }
    t
}

fn bottom_bar(f: &mut Frame, app: &App, a: Rect) {
    f.render_widget(Block::new().style(Style::default().bg(SURFACE0)), a);
    let hints = bar_hints_for(app);
    // right side: pagination
    let mut right: Vec<Span> = vec![];
    let mut rw = 0u16;
    if matches!(app.view, View::Issues | View::Detail) {
        let is = &app.issues;
        let ps = app.page_size();
        let (from, to) = if is.total == 0 { (0, 0) } else { (is.offset + 1, is.offset + is.items.len()) };
        let pages = is.total.div_ceil(ps).max(1);
        let info = format!(" {from}-{to}/{} · page {}/{pages}{} ", is.total, is.offset / ps + 1, if is.stale { " · STALE" } else { "" });
        let (iw, aw) = (info.width() as u16, 3u16);
        rw = iw + 2 * aw;
        let x0 = a.x + a.width.saturating_sub(rw);
        hit(app, Rect { x: x0, y: a.y, width: aw, height: 1 }, Hit::Page(-1));
        hit(app, Rect { x: x0 + aw + iw, y: a.y, width: aw, height: 1 }, Hit::Page(1));
        let arrow = |d| if app.has_page(d) { bold() } else { dim() };
        right = vec![Span::styled(" ‹ ", arrow(-1)), Span::styled(info, Style::default().fg(ACCENT)), Span::styled(" › ", arrow(1))];
    }
    let mut sp: Vec<Span> = vec![Span::raw(" ")];
    let mut x = a.x + 1;
    for (k, l, code) in hints {
        let w = (k.width() + l.width() + 2) as u16;
        if x + w + rw + 1 > a.x + a.width {
            break;
        }
        hit(app, Rect { x, y: a.y, width: w, height: 1 }, Hit::Key(code));
        sp.push(Span::styled(k.to_string(), bold().fg(ACCENT)));
        sp.push(Span::styled(format!(" {l}  "), Style::default().fg(SUBTEXT)));
        x += w + 1;
    }
    f.render_widget(Paragraph::new(Line::from(sp)).style(Style::default().bg(SURFACE0)), a);
    if rw > 0 {
        let ra = Rect { x: a.x + a.width.saturating_sub(rw), y: a.y, width: rw.min(a.width), height: 1 };
        f.render_widget(Paragraph::new(Line::from(right)).style(Style::default().bg(SURFACE0)), ra);
    }
}

// ---------- connections / list ----------

fn conns(f: &mut Frame, a: Rect, app: &App) {
    let inner = Block::bordered().inner(a);
    let mut lines = vec![];
    for (i, c) in app.cfg.connections.iter().enumerate() {
        let active = app.client.is_some() && app.cfg.active == c.name;
        let st = if active { "● active" } else if app.conn_ok(c) { "○ credentials stored" } else { "✗ not logged in" };
        let mut l = Line::raw(fit(&format!("{:<18} {:<40} {:<7} {}", c.name, c.url, c.auth, st), inner.width as usize));
        if i == app.conn_sel {
            l = cursor(l, true);
        }
        if (i as u16) < inner.height {
            hit(app, Rect { x: inner.x, y: inner.y + i as u16, width: inner.width, height: 1 }, Hit::ConnRow(i));
        }
        lines.push(l);
    }
    if lines.is_empty() {
        lines.push(Line::raw("No connections yet. Press n to add one."));
    }
    if let Some(sc) = app.cfg.connections.get(app.conn_sel).and_then(|c| app.scopes.get(&c.name)) {
        lines.push(Line::raw(""));
        lines.push(Line::raw(format!("Granted scopes ({}); your Redmine roles still apply on top. Press l to log in again after the application changed.", sc.len())));
        lines.push(Line::from(Span::styled(sc.join(" "), dim())));
    }
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::bordered().border_style(focus_border(true)).title(" Redmine connections ")), a);
}

fn issue_list(f: &mut Frame, a: Rect, app: &App) {
    let focused = app.view == View::Issues;
    let is = &app.issues;
    let block = Block::bordered().border_style(focus_border(focused)).title(format!(" Issues{} ", if is.stale { " · STALE" } else { "" }));
    let inner = block.inner(a);
    f.render_widget(block, a);
    hit(app, a, Hit::ListArea);
    if inner.height < 2 || inner.width < 12 {
        return;
    }
    let w = inner.width as usize;
    // Extra columns only when the issue itself is not on screen (compact layout); beside the issue pane the list stays narrow.
    let (sw, aw, uw) = if is_expanded(app) { (0, 0, 0) } else if w >= 90 { (12, 16, 11) } else if w >= 56 { (12, 0, 11) } else { (0, 0, 0) };
    let idw = 7;
    let gaps = 1 + [sw, aw, uw].iter().filter(|x| **x > 0).count();
    let subj = w.saturating_sub(idw + sw + aw + uw + gaps);
    let (sf, desc) = app.filters.sort.clone().unwrap_or(("updated_on".into(), true));
    let arrow = |key: &str| if sf == key { if desc { " ▼" } else { " ▲" } } else { "" };

    // header with sortable columns
    let mut hs: Vec<Span> = vec![];
    let mut x = inner.x;
    let mut col = |name: &str, key: &str, width: usize, hs: &mut Vec<Span>| {
        if width == 0 {
            return;
        }
        hit(app, Rect { x, y: inner.y, width: width as u16, height: 1 }, Hit::Header(key.to_string()));
        let st = if sf == key { bold().fg(ACCENT) } else { dim() };
        hs.push(Span::styled(fit(&format!("{name}{}", arrow(key)), width), st));
        hs.push(Span::raw(" "));
        x += width as u16 + 1;
    };
    col("#", "id", idw, &mut hs);
    col("Subject", "subject", subj, &mut hs);
    col("Status", "status", sw, &mut hs);
    col("Assignee", "assigned_to", aw, &mut hs);
    col("Updated", "updated_on", uw, &mut hs);
    f.render_widget(Paragraph::new(Line::from(hs)), Rect { height: 1, ..inner });

    let rows_h = (inner.height - 1) as usize;
    app.page_rows.set(rows_h);
    let top = {
        let t = is.top.get();
        let t = if is.sel < t { is.sel } else if is.sel >= t + rows_h { is.sel + 1 - rows_h } else { t };
        is.top.set(t);
        t
    };
    let mut lines = vec![];
    for (n, row) in is.rows.iter().enumerate().skip(top).take(rows_h) {
        let mut l = match row {
            RowKind::Group(label, cnt, col) => {
                let t = fit(&format!("{} {label}  ({cnt})", if *col { "▸" } else { "▾" }), w);
                Line::from(Span::styled(t, bold().bg(SURFACE0)))
            }
            RowKind::Issue(i) => {
                let it = &is.items[*i];
                let mut sp = vec![Span::styled(fit(&format!("#{}", s(&it["id"])), idw), Style::default().fg(ACCENT)), Span::raw(" "), Span::raw(fit(&s(&it["subject"]), subj))];
                if sw > 0 {
                    sp.push(Span::styled(format!(" {}", fit(&s(&it["status"]["name"]), sw)), dim()));
                }
                if aw > 0 {
                    sp.push(Span::styled(format!(" {}", fit(&s(&it["assigned_to"]["name"]), aw)), dim()));
                }
                if uw > 0 {
                    sp.push(Span::styled(format!(" {}", fit(&short_date(&it["updated_on"]), uw)), dim()));
                }
                Line::from(sp)
            }
        };
        let y = inner.y + 1 + (n - top) as u16;
        hit(app, Rect { x: inner.x, y, width: inner.width, height: 1 }, Hit::Row(n));
        if n == is.sel {
            l = cursor(l, focused);
        }
        lines.push(l);
    }
    if is.rows.is_empty() {
        lines.push(Line::from(Span::styled("No issues match the current filters (x to reset).", dim())));
    }
    f.render_widget(Paragraph::new(lines), Rect { y: inner.y + 1, height: inner.height - 1, ..inner });
}

// ---------- right pane ----------

fn right_pane(f: &mut Frame, a: Rect, app: &App) {
    let cur = app.cur_id();
    if let (Some((eid, msg)), Some(id)) = (&app.detail_err, cur)
        && *eid == id {
            let l = vec![Line::from(Span::styled(format!("#{id}: {msg}"), Style::default().fg(RED))), Line::from(Span::styled("r retries", dim()))];
            return f.render_widget(Paragraph::new(l).wrap(Wrap { trim: false }).block(Block::bordered().border_style(focus_border(false))), a);
        }
    match (&app.detail, cur) {
        (Some(d), Some(id)) if d.id == id || app.pinned() => detail(f, a, app),
        (_, Some(_)) => placeholder(f, a, app),
        _ => f.render_widget(Paragraph::new(Span::styled("Select an issue (group rows expand with Enter).", dim())).block(Block::bordered().border_style(focus_border(false))), a),
    }
}

/// Shown for the instant before the full issue arrives: what the list already carries.
fn placeholder(f: &mut Frame, a: Rect, app: &App) {
    let Some(i) = app.cur_issue() else { return };
    let mut l = vec![
        Line::from(Span::styled(format!("#{} {}", s(&i["id"]), s(&i["subject"])), bold())),
        Line::from(format!("{} · {} · {}", s(&i["project"]["name"]), s(&i["tracker"]["name"]), s(&i["status"]["name"]))),
        Line::from(Span::styled("loading full issue…", dim())),
        Line::raw(""),
    ];
    l.extend(app.rendered(&s(&i["description"]), (a.width as usize).saturating_sub(2)));
    f.render_widget(Paragraph::new(l).wrap(Wrap { trim: false }).block(Block::bordered().border_style(focus_border(false))), a);
}

pub struct LinkPos {
    id: i64,
    order: usize,
    line: usize,
    x: u16,
    w: u16,
}

fn link_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(^|[\s(\[,;:])#(\d+)").unwrap())
}

/// Hard-wraps styled lines to `width` columns (so nothing is re-flowed later) and turns `#123` into links.
pub fn wrap(lines: &[Line<'static>], width: usize, sel: Option<usize>) -> (Vec<Line<'static>>, Vec<LinkPos>) {
    let width = width.max(8);
    let code_bg = Some(SURFACE0);
    let (mut out, mut links, mut order) = (vec![], vec![], 0usize);
    for line in lines {
        let chars: Vec<(char, Style)> = line.spans.iter().flat_map(|sp| sp.content.chars().map(move |c| (c, line.style.patch(sp.style)))).collect();
        if chars.is_empty() {
            out.push(Line::default());
            continue;
        }
        let text: String = chars.iter().map(|c| c.0).collect();
        let mut byte_to_char = vec![0usize; text.len() + 1];
        for (ci, (bi, ch)) in text.char_indices().enumerate() {
            for k in 0..ch.len_utf8() {
                byte_to_char[bi + k] = ci;
            }
        }
        byte_to_char[text.len()] = chars.len();
        let mut link_of: Vec<Option<(i64, usize)>> = vec![None; chars.len()];
        for cap in link_re().captures_iter(&text) {
            let (d, id) = (cap.get(2).unwrap(), cap[2].parse::<i64>().unwrap_or(0));
            let (cs, ce) = (byte_to_char[d.start() - 1], byte_to_char[d.end()]);
            if chars[cs].1.bg == code_bg || id == 0 {
                continue;
            }
            for slot in &mut link_of[cs..ce] {
                *slot = Some((id, order));
            }
            order += 1;
        }
        let mut i = 0;
        while i < chars.len() {
            let (mut w, mut j, mut last_space) = (0usize, i, None);
            while j < chars.len() {
                let cw = chars[j].0.width().unwrap_or(0);
                if w + cw > width {
                    break;
                }
                w += cw;
                if chars[j].0 == ' ' {
                    last_space = Some(j);
                }
                j += 1;
            }
            let end = if j < chars.len() { match last_space { Some(sp) if sp > i => sp + 1, _ => j.max(i + 1) } } else { j };
            let mut spans: Vec<Span<'static>> = vec![];
            let mut x = 0u16;
            let mut seg: Option<(i64, usize, u16, u16)> = None;
            for k in i..end {
                let (ch, mut st) = chars[k];
                let cw = ch.width().unwrap_or(0) as u16;
                match link_of[k] {
                    Some((id, ord)) => {
                        st = st.fg(ACCENT).add_modifier(Modifier::UNDERLINED);
                        if sel == Some(ord) {
                            st = st.patch(active());
                        }
                        match &mut seg {
                            Some((sid, sord, _, sw)) if *sid == id && *sord == ord => *sw += cw,
                            _ => {
                                if let Some((sid, sord, sx, sw)) = seg.take() {
                                    links.push(LinkPos { id: sid, order: sord, line: out.len(), x: sx, w: sw });
                                }
                                seg = Some((id, ord, x, cw));
                            }
                        }
                    }
                    None => {
                        if let Some((sid, sord, sx, sw)) = seg.take() {
                            links.push(LinkPos { id: sid, order: sord, line: out.len(), x: sx, w: sw });
                        }
                    }
                }
                match spans.last_mut() {
                    Some(last) if last.style == st => last.content.to_mut().push(ch),
                    _ => spans.push(Span::styled(ch.to_string(), st)),
                }
                x += cw;
            }
            if let Some((sid, sord, sx, sw)) = seg.take() {
                links.push(LinkPos { id: sid, order: sord, line: out.len(), x: sx, w: sw });
            }
            out.push(Line::from(spans));
            i = end;
        }
    }
    (out, links)
}

fn rule(w: usize) -> Line<'static> {
    Line::from(Span::styled("─".repeat(w), dim()))
}

fn detail(f: &mut Frame, a: Rect, app: &App) {
    let Some(d) = &app.detail else { return };
    let focused = app.view == View::Detail;
    let i = &d.issue;
    let [th, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(a);
    let tabs = detail_tabs(app.herdr, d.notes.len());
    let mut tl: Vec<Span> = vec![Span::raw(" ")];
    let mut x = th.x + 1;
    for (n, t) in tabs.iter().enumerate() {
        let text = format!(" {t} ");
        let w = text.width() as u16;
        hit(app, Rect { x, y: th.y, width: w, height: 1 }, Hit::Tab(n));
        tl.push(Span::styled(text, if n == d.tab { active() } else { dim() }));
        tl.push(Span::raw(" "));
        x += w + 1;
    }
    f.render_widget(Paragraph::new(Line::from(tl)), th);
    let trail: String = app.nav.iter().map(|x| format!("#{x} › ")).collect();
    let block = Block::bordered().border_style(focus_border(focused)).title(format!(" {trail}#{} {} ", d.id, s(&i["subject"])));
    let inner = block.inner(body);
    f.render_widget(block, body);
    let width = inner.width as usize;
    let mut l: Vec<Line> = vec![];
    if d.partial {
        l.push(match &app.detail_err {
            Some((id, e)) if *id == d.id => Line::from(Span::styled(format!("#{id}: {e} (r retries)"), Style::default().fg(RED))),
            _ => Line::from(Span::styled("loading full issue…", dim())),
        });
    }
    match d.tab {
        0 => {
            l.push(Line::from(Span::styled(format!("{} · {} · {} · {}", s(&i["project"]["name"]), s(&i["tracker"]["name"]), s(&i["status"]["name"]), s(&i["priority"]["name"])), bold())));
            l.push(kv("Assignee", s(&i["assigned_to"]["name"])));
            l.push(kv("Author", s(&i["author"]["name"])));
            l.push(kv("Created", date(&i["created_on"])));
            l.push(kv("Updated", date(&i["updated_on"])));
            for (k, key) in [("Start", "start_date"), ("Due", "due_date")] {
                if !i[key].is_null() {
                    l.push(kv(k, s(&i[key])));
                }
            }
            for (k, v) in [("Done", i["done_ratio"].as_i64().map(|x| format!("{x}%"))), ("Estimated", i["estimated_hours"].as_f64().map(|x| format!("{x} h"))), ("Version", Some(s(&i["fixed_version"]["name"]))), ("Category", Some(s(&i["category"]["name"]))), ("Parent", i["parent"]["id"].as_i64().map(|x| format!("#{x}")))] {
                if let Some(v) = v.filter(|v| !v.is_empty()) {
                    l.push(kv(k, v));
                }
            }
            for cf in i["custom_fields"].as_array().into_iter().flatten() {
                let v = match &cf["value"] {
                    Value::Array(a) => a.iter().map(s).collect::<Vec<_>>().join(", "),
                    o => s(o),
                };
                if !v.is_empty() {
                    l.push(kv(&s(&cf["name"]), v));
                }
            }
            l.push(Line::raw(""));
            l.push(rule(width));
            l.extend(app.rendered(&s(&i["description"]), width));
            let rel: Vec<String> = i["relations"].as_array().into_iter().flatten().map(|r| format!("{} #{}", s(&r["relation_type"]).replace('_', " "), other_end(r, d.id))).chain(i["children"].as_array().into_iter().flatten().map(|c| format!("child #{} {}", s(&c["id"]), s(&c["subject"])))).collect();
            if !rel.is_empty() {
                l.push(Line::raw(""));
                l.push(Line::from(Span::styled("Related issues (n / click to open, b to go back)", dim())));
                l.extend(rel.into_iter().map(Line::raw));
            }
            if let Some(at) = i["attachments"].as_array().filter(|a| !a.is_empty()) {
                l.push(Line::raw(""));
                l.push(Line::from(Span::styled("Attachments (d to download)", dim())));
                l.extend(at.iter().map(|x| Line::raw(format!("{} · {} bytes · {}", s(&x["filename"]), s(&x["filesize"]), s(&x["author"]["name"])))));
            }
        }
        1 => {
            for (n, note) in d.notes.iter().enumerate() {
                if n > 0 {
                    l.push(rule(width));
                }
                l.push(Line::from(vec![Span::styled(note.who.clone(), bold().fg(ACCENT)), Span::styled(format!("  {}{}", date(&Value::String(note.when.clone())), if note.private { "  · private" } else { "" }), dim())]));
                l.extend(app.rendered(&note.body, width));
            }
            if l.is_empty() {
                l.push(Line::from(Span::styled("No notes.", dim())));
            }
        }
        _ => {
            let rows = app.arows(Some(d.id));
            if rows.is_empty() {
                l.push(Line::raw("No agent sessions associated with this issue. Press a to start or attach one."));
            }
            for (n, (a, live)) in rows.iter().enumerate() {
                l.push(agent_line(a.primary, &a.agent, live.as_ref(), &a.subject, n == app.arow_sel, false));
                if (n as u16) < inner.height {
                    hit(app, Rect { x: inner.x, y: inner.y + n as u16, width: inner.width, height: 1 }, Hit::AgentRow(n));
                }
            }
            app.max_scroll.set(0);
            app.dtext.borrow_mut().clear();
            app.links.borrow_mut().clear();
            return f.render_widget(Paragraph::new(l), inner);
        }
    }
    let (mut lines, links) = wrap(&l, width, d.link_sel);
    let h = inner.height as usize;
    let max = lines.len().saturating_sub(h);
    app.max_scroll.set(max);
    app.detail_h.set(h);
    let eff = (d.scroll as usize).min(max);
    *app.dtext.borrow_mut() = lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    app.dinner.set(inner);
    app.dscroll.set(eff);
    if let Some(sl) = app.sel.as_ref().filter(|x| x.id == d.id && x.tab == d.tab) {
        for n in eff..(eff + h).min(lines.len()) {
            if let Some((a, b)) = sl.cols(n) {
                lines[n] = crate::select::highlight(std::mem::take(&mut lines[n]), a, b);
            }
        }
    }
    let mut firsts: Vec<(i64, usize)> = vec![];
    let mut seen = std::collections::HashSet::new();
    for lp in &links {
        if seen.insert(lp.order) {
            firsts.push((lp.id, lp.line));
        }
        if lp.line >= eff && lp.line < eff + h {
            hit(app, Rect { x: inner.x + lp.x, y: inner.y + (lp.line - eff) as u16, width: lp.w, height: 1 }, Hit::IssueLink(lp.id));
        }
    }
    *app.links.borrow_mut() = firsts;
    f.render_widget(Paragraph::new(lines.into_iter().skip(eff).take(h).collect::<Vec<_>>()), inner);
}

fn agent_line(primary: bool, agent: &str, live: Option<&crate::agent::Live>, extra: &str, selected: bool, with_issue: bool) -> Line<'static> {
    let (mark, st) = match live {
        Some(l) => (Span::styled("● ", Style::default().fg(GREEN)), format!("{} [{}] {}", l.agent, l.status, l.pane)),
        None => (Span::styled("○ ", Style::default().fg(RED)), format!("{agent} — session unavailable (l to relink)")),
    };
    let t = if with_issue { format!("{extra}  ←  {st}") } else { st };
    let mut line = Line::from(vec![mark, Span::raw(format!("{}{}", if primary { "★ " } else { "" }, t))]);
    if selected {
        line = cursor(line, true);
    }
    line
}

fn agents(f: &mut Frame, a: Rect, app: &App) {
    let rows = app.arows(None);
    let inner = Block::bordered().inner(a);
    let mut l: Vec<Line> = vec![];
    if rows.is_empty() {
        l.push(Line::raw("No issue↔agent associations in this workspace."));
    }
    for (n, (x, live)) in rows.iter().enumerate() {
        l.push(agent_line(x.primary, &x.agent, live.as_ref(), &format!("{} #{} {}", x.conn, x.issue_id, x.subject), n == app.arow_sel, true));
        if (n as u16) < inner.height {
            hit(app, Rect { x: inner.x, y: inner.y + n as u16, width: inner.width, height: 1 }, Hit::AgentRow(n));
        }
    }
    f.render_widget(Paragraph::new(l).block(Block::bordered().border_style(focus_border(true)).title(format!(" Agent sessions in workspace {} ", app.workspace))), a);
}

// ---------- modals ----------

fn modal(f: &mut Frame, app: &App) {
    let full = f.area();
    if !matches!(app.modal, Modal::None) {
        app.hits.borrow_mut().clear();
        hit(app, full, Hit::None);
    }
    match &app.modal {
        Modal::None => {}
        Modal::Help(h) => crate::help::draw(f, app, h),
        Modal::Wait(t) => {
            let lines = flat(t, popup::text_width(f));
            let p = Popup { title: "Waiting for authorization", esc: "cancel", search: None, foot: "" };
            let body = popup::frame(f, app, &p, lines.len());
            f.render_widget(Paragraph::new(lines.into_iter().map(Line::raw).collect::<Vec<_>>()), body);
        }
        Modal::Form(fm) => {
            let w = popup::text_width(f);
            let mut l: Vec<Line> = vec![];
            if !fm.help.is_empty() {
                l.extend(flat(&fm.help, w).into_iter().map(|t| Line::from(Span::styled(t, dim()))));
                l.push(Line::raw(""));
            }
            let lw = fm.fields.iter().map(|x| x.label.width() + 2).max().unwrap_or(0).max(16);
            let mut last = 0; // the row where the edited value ends
            for (n, x) in fm.fields.iter().enumerate().filter(|(n, _)| fm.shown(*n)) {
                let v = if x.secret { "•".repeat(x.val.chars().count()) } else { x.val.clone() };
                let cur = if n == fm.sel { "▏" } else { "" };
                for (k, part) in flat(&format!("{v}{cur}"), w.saturating_sub(lw as u16)).into_iter().enumerate() {
                    let label = fit(if k == 0 { &x.label } else { "" }, lw);
                    l.push(Line::from(vec![Span::styled(label, if n == fm.sel { bold().fg(ACCENT) } else { dim() }), Span::raw(part)]));
                }
                if n == fm.sel {
                    last = l.len() - 1;
                }
            }
            let foot = if fm.fields.len() > 1 { "next tab · previous shift+tab · clear ctrl+u · submit enter" } else { "clear ctrl+u · submit enter" };
            let body = popup::frame(f, app, &Popup { title: &fm.title, esc: "cancel", search: None, foot }, l.len());
            let top = popup::follow(0, last, body.height as usize);
            popup::scrollbar(f, body, l.len(), top);
            f.render_widget(Paragraph::new(l.into_iter().skip(top).collect::<Vec<_>>()), body);
        }
        Modal::Pick(p) => {
            let vis = p.visible();
            let search = Some(Search { hint: "press / to filter", filter: &p.filter, filtering: p.filtering });
            let foot = if p.filtering { "type to filter · move ↑↓ · keep enter · back esc" } else { "search / · move j/k/↑↓/pgup/pgdn · choose enter" };
            // sized by all items, so that the window does not jump while filtering
            let body = popup::frame(f, app, &Popup { title: &p.title, esc: "close", search, foot }, p.items.len().max(1));
            hit(app, body, Hit::PickArea);
            let h = body.height as usize;
            let t = popup::follow(p.top.get(), p.sel, h);
            p.top.set(t);
            let mut lines = vec![];
            for (n, &i) in vis.iter().enumerate().skip(t).take(h) {
                let mut l = Line::raw(fit(&p.items[i].0.replace('\n', " "), body.width as usize));
                if n == p.sel {
                    l = cursor(l, true);
                }
                hit(app, Rect { y: body.y + (n - t) as u16, height: 1, ..body }, Hit::PickRow(n));
                lines.push(l);
            }
            if vis.is_empty() {
                lines.push(Line::from(Span::styled("nothing matches", dim())));
            }
            popup::scrollbar(f, body, vis.len(), t);
            f.render_widget(Paragraph::new(lines), body);
        }
        Modal::Tree(t) => {
            let vis = t.visible();
            let search = Some(Search { hint: "press / to filter", filter: &t.filter, filtering: t.filtering });
            let foot = if t.filtering { "type to filter · move ↑↓ · keep enter · back esc" } else { "search / · expand →/← · expand all * · all projects a · pick enter" };
            let title = format!("Projects · {} of {} shown", vis.len(), t.nodes.len());
            let body = popup::frame(f, app, &Popup { title: &title, esc: "close", search, foot }, popup::TALL);
            hit(app, body, Hit::TreeArea);
            let h = body.height as usize;
            let top = popup::follow(t.top.get(), t.sel, h);
            t.top.set(top);
            let mut lines = vec![];
            for (n, &i) in vis.iter().enumerate().skip(top).take(h) {
                let nd = &t.nodes[i];
                let arrow = if t.has_kids(nd.id) { if t.open(nd.id) { "▾ " } else { "▸ " } } else { "  " };
                let cur = app.filters.project.as_ref().map(|p| p.0) == Some(nd.id);
                let mut l = Line::from(vec![Span::raw("  ".repeat(nd.depth)), Span::styled(arrow, Style::default().fg(ACCENT)), Span::styled(nd.name.clone(), if cur { bold().fg(GREEN) } else { Style::default() }), Span::styled(format!("  {}", nd.ident), dim())]);
                if n == t.sel {
                    l.spans.push(Span::raw(" ".repeat((body.width as usize).saturating_sub(l.width()))));
                    l = cursor(l, true);
                }
                let y = body.y + (n - top) as u16;
                hit(app, Rect { y, height: 1, ..body }, Hit::TreeRow(n));
                if t.has_kids(nd.id) {
                    hit(app, Rect { x: body.x + (nd.depth * 2) as u16, y, width: 2, height: 1 }, Hit::TreeArrow(n));
                }
                lines.push(l);
            }
            if vis.is_empty() {
                lines.push(Line::from(Span::styled("no projects match", dim())));
            }
            popup::scrollbar(f, body, vis.len(), top);
            f.render_widget(Paragraph::new(lines), body);
        }
        Modal::Editor(e) => {
            let lines = flat(&format!("{}▏", e.buf), popup::text_width(f));
            let body = popup::frame(f, app, &Popup { title: &e.title, esc: "close", search: None, foot: "save ctrl+s · new line enter · scroll ↑↓/pgup/pgdn · esc keeps the draft" }, popup::TALL);
            let max = lines.len().saturating_sub(body.height as usize);
            e.up.set(e.up.get().min(max));
            let top = max - e.up.get();
            popup::scrollbar(f, body, lines.len(), top);
            f.render_widget(Paragraph::new(lines.into_iter().skip(top).map(Line::raw).collect::<Vec<_>>()), body);
        }
        Modal::Ctx(c) => {
            let tgt = match &c.target {
                Target::New(k) => format!("new {k} session"),
                Target::Existing(l) => format!("existing {}", l.pane),
            };
            let p = Popup { title: &format!("Context → {tgt}"), esc: "close", search: None, foot: "toggle space · redact x · budget m · send enter · associate A · copy Y" };
            let body = popup::frame(f, app, &p, popup::TALL);
            let list_h = (c.items.len() as u16).min(body.height * 2 / 5);
            let [list, _, head, state, _, text_a] = Layout::vertical([Constraint::Length(list_h), Constraint::Length(1), Constraint::Length(1), Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)]).areas(body);
            hit(app, list, Hit::PickArea);
            let h = list.height as usize;
            let t0 = popup::follow(0, c.sel, h);
            let lines: Vec<Line> = c.items.iter().enumerate().skip(t0).take(h).map(|(n, x)| {
                let l = Line::raw(fit(&format!("[{}] {:<16} {}", if x.on { "x" } else { " " }, x.group, x.label.replace('\n', " ")), list.width as usize));
                if n == c.sel { cursor(l, true) } else { l }
            }).collect();
            popup::scrollbar(f, list, c.items.len(), t0);
            f.render_widget(Paragraph::new(lines), list);
            f.render_widget(Paragraph::new(Span::styled("exactly what the agent will receive", bold().fg(ACCENT))), head);
            f.render_widget(Paragraph::new(Span::styled(format!("redact {} · budget {} · scroll pgup/pgdn", if c.redact { "ON" } else { "off" }, c.budget), dim())), state);
            let (subject, id) = app.detail.as_ref().map(|d| (s(&d.issue["subject"]), d.id)).unwrap_or_default();
            let text = flat(&crate::context::render(&app.cfg.active, id, &subject, &c.items, c.redact, c.budget), text_a.width);
            let top = c.scroll.get().min(text.len().saturating_sub(text_a.height as usize));
            c.scroll.set(top);
            popup::scrollbar(f, text_a, text.len(), top);
            f.render_widget(Paragraph::new(text.into_iter().skip(top).take(text_a.height as usize).map(Line::raw).collect::<Vec<_>>()), text_a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_tabs_have_agents_only_in_herdr() {
        assert_eq!(detail_tabs(true, 4), ["1 Overview", "2 Conversation (4)", "3 Agents"]);
        assert_eq!(detail_tabs(false, 4), ["1 Overview", "2 Conversation (4)"]);
    }

    #[test]
    fn bar_hints_hide_agent_keys_outside_herdr() {
        let keys = |v, h| bar_hints(v, h).iter().map(|x| x.0).collect::<Vec<_>>();
        assert!(keys(View::Detail, true).contains(&"a") && keys(View::Detail, true).contains(&"1-3"));
        assert!(!keys(View::Detail, false).contains(&"a"));
        assert!(keys(View::Detail, false).contains(&"1-2"));
        assert!(!keys(View::Detail, false).contains(&"1-3"));
        assert_eq!(keys(View::Issues, true), keys(View::Issues, false));
    }

    #[test]
    fn copy_hint_is_shown_in_both_modes() {
        for herdr in [true, false] {
            for v in [View::Issues, View::Detail] {
                assert!(bar_hints(v, herdr).iter().any(|x| x.0 == "Y" && x.1 == "copy"), "{herdr}");
            }
        }
    }
}
