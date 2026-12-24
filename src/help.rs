//! The Help modal, laid out as Herdr's own key help: sections, a key column, a filter, a scrollbar.
use crate::app::App;
use crate::popup::{self, Popup, Search};
use crate::theme::*;
use crate::ui::{bold, dim};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::cell::Cell;

const KEY_W: usize = 26;

#[derive(Default)]
pub struct Help {
    pub filter: String,
    pub filtering: bool,
    pub scroll: usize,
    /// The furthest scroll and the page height, published by `draw`.
    pub max: Cell<usize>,
    pub page: Cell<usize>,
}

impl Help {
    pub fn scroll_by(&mut self, d: i32) {
        let to = self.scroll as i64 + i64::from(d);
        self.scroll = to.clamp(0, self.max.get() as i64) as usize;
    }

    pub fn type_text(&mut self, t: &str) {
        self.filter.push_str(t);
        self.scroll = 0;
    }

    /// Handles a key; false closes the modal.
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let page = self.page.get().max(1) as i32;
        match k.code {
            KeyCode::Down => self.scroll_by(1),
            KeyCode::Up => self.scroll_by(-1),
            KeyCode::PageDown => self.scroll_by(page),
            KeyCode::PageUp => self.scroll_by(-page),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = self.max.get(),
            KeyCode::Esc if self.filtering || !self.filter.is_empty() => {
                self.filter.clear();
                self.filtering = false;
                self.scroll = 0;
            }
            KeyCode::Enter if self.filtering => self.filtering = false,
            KeyCode::Backspace if self.filtering => {
                self.filtering = self.filter.pop().is_some();
                self.scroll = 0;
            }
            KeyCode::Char(c) if self.filtering => self.type_text(&c.to_string()),
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Char('k') => self.scroll_by(-1),
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?' | 'q') => return false,
            _ => {}
        }
        true
    }
}

/// When a section or a row is shown.
#[derive(Clone, Copy, PartialEq)]
enum When {
    Always,
    /// Only inside Herdr (ADR-0014).
    Herdr,
    /// Only outside Herdr.
    Alone,
    /// Only when an extension declares a Screen or a Scope (ADR-0016).
    Screens,
}
use When::*;

type Row = (&'static str, &'static str, When);
type Section = (&'static str, When, &'static [Row]);

const SECTIONS: &[Section] = &[
    (
        "global",
        Always,
        &[
            ("?", "help", Always),
            ("C", "connections", Always),
            ("g", "agent sessions", Herdr),
            ("e", "compact / expanded layout", Always),
            ("F", "text format: auto, textile, markdown", Always),
            ("Q / ctrl+c", "quit", Always),
        ],
    ),
    (
        "issue list",
        Always,
        &[
            ("j / k / up / down", "move", Always),
            ("enter", "open issue, fold group", Always),
            ("tab", "go to the issue pane", Always),
            ("1..3", "issue section", Herdr),
            ("1..2", "issue section", Alone),
            ("left / right", "previous / next page", Always),
            ("< / >", "resize panes", Always),
            ("/", "search", Always),
            ("esc", "clear search", Always),
            ("q", "saved query", Always),
            ("P", "project", Always),
            ("f", "status", Always),
            ("m", "assigned to me / anyone", Always),
            ("s", "sort", Always),
            ("G", "group", Always),
            ("z", "fold all groups", Always),
            ("x", "reset all filters", Always),
            ("r", "refresh", Always),
            ("o", "open in browser", Always),
            ("Y", "copy context", Always),
        ],
    ),
    (
        "issue",
        Always,
        &[
            ("tab", "back to the list", Always),
            ("1", "overview", Always),
            ("2", "conversation", Always),
            ("3", "agents", Herdr),
            ("j / k / pgup / pgdn", "scroll", Always),
            ("left / right", "previous / next issue", Always),
            ("n / N", "next / previous #123 link", Always),
            ("enter", "open the selected link", Always),
            ("b / backspace", "back to the issue before", Always),
            ("esc", "leave the issue", Always),
            ("c", "add note", Always),
            ("s", "status", Always),
            ("p", "priority", Always),
            ("u", "assignee", Always),
            ("d", "download attachment", Always),
            ("a", "work with agent", Herdr),
            ("r", "refresh", Always),
            ("o", "open in browser", Always),
            ("Y", "copy context", Always),
        ],
    ),
    (
        "screens",
        Screens,
        &[
            ("S", "pick a scope", Always),
            ("B", "open a screen from the list", Always),
            ("tab / shift+tab", "next / previous screen", Always),
            ("h / j / k / l / arrows", "move on a board", Always),
            ("enter", "open the issue", Always),
            ("m", "move card to a column", Always),
            ("s", "move card to another scope", Always),
            ("drag a card", "move or reorder, Esc cancels", Always),
            ("J / K", "card down / up in its column", Always),
            ("right click a card", "card menu", Always),
            ("a / y", "assign / copy #id subject", Always),
            ("z or −", "fold a column", Always),
            ("w or double click a title", "widen a column", Always),
            ("drag a column border", "resize columns", Always),
            ("r", "refresh", Always),
            ("esc", "back", Always),
        ],
    ),
    (
        "agent sessions",
        Herdr,
        &[
            ("enter", "open issue", Always),
            ("f", "focus agent pane", Always),
            ("l", "relink", Always),
            ("p", "primary", Always),
            ("d", "unlink", Always),
        ],
    ),
    (
        "context for an agent",
        Herdr,
        &[
            ("j / k", "move", Always),
            ("space", "include / exclude", Always),
            ("x", "redact", Always),
            ("m", "raise budget", Always),
            ("pgup / pgdn", "scroll the preview", Always),
            ("enter", "send", Always),
            ("A", "associate only", Always),
            ("Y", "copy what is shown", Always),
        ],
    ),
    (
        "project tree",
        Always,
        &[
            ("j / k", "move", Always),
            ("left / right", "collapse / expand", Always),
            ("space", "toggle", Always),
            ("*", "expand / collapse all", Always),
            ("/", "filter", Always),
            ("enter", "pick", Always),
            ("a", "all projects", Always),
        ],
    ),
    (
        "picker",
        Always,
        &[
            ("j / k", "move", Always),
            ("/", "filter", Always),
            ("enter", "choose", Always),
            ("esc", "cancel", Always),
        ],
    ),
    (
        "note editor",
        Always,
        &[
            ("enter", "new line", Always),
            ("ctrl+s", "save", Always),
            ("up / down / pgup / pgdn", "scroll", Always),
            ("esc", "close, draft is kept", Always),
        ],
    ),
    (
        "connections",
        Always,
        &[
            ("enter", "connect", Always),
            ("n", "new", Always),
            ("e", "edit", Always),
            ("l", "login", Always),
            ("o", "login with a code", Always),
            ("x", "logout", Always),
            ("D", "delete", Always),
            ("r", "check the status again", Always),
            ("s", "granted scopes", Always),
            ("/", "filter", Always),
            ("esc", "close", Always),
        ],
    ),
    (
        "mouse",
        Always,
        &[
            ("click", "rows, tabs, links, key hints", Always),
            ("click a header", "sort", Always),
            ("click a chip", "change filter, ✕ clears it", Always),
            (
                "double click",
                "open; an issue row also copies #id and subject",
                Always,
            ),
            ("wheel", "scroll", Always),
            ("drag the pane border", "resize panes", Always),
            ("drag in the issue", "select and copy", Always),
            ("double / triple click", "copy word / line", Always),
        ],
    ),
];

/// The sections to show; a filter keeps rows by key or text, or a whole section by its name.
fn sections(
    herdr: bool,
    screens: bool,
    filter: &str,
) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    let on = |w: When| match w {
        Always => true,
        Herdr => herdr,
        Alone => !herdr,
        Screens => screens,
    };
    let q = filter.trim().to_lowercase();
    SECTIONS
        .iter()
        .filter(|s| on(s.1))
        .map(|(name, _, rows)| {
            let whole = name.contains(&q);
            let has = |t: &str| t.to_lowercase().contains(&q);
            let rows = rows
                .iter()
                .filter(|r| on(r.2) && (whole || has(r.0) || has(r.1)))
                .map(|r| (r.0, r.1))
                .collect::<Vec<_>>();
            (*name, rows)
        })
        .filter(|s| !s.1.is_empty())
        .collect()
}

pub fn draw(f: &mut Frame, app: &App, h: &Help) {
    let screens = !app.ui_scopes.is_empty() || !app.ui_screens.is_empty();
    let mut lines: Vec<Line> = vec![];
    for (name, rows) in sections(app.herdr, screens, &h.filter) {
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        lines.push(Line::from(Span::styled(name, bold().fg(ACCENT))));
        for (key, what) in rows {
            lines.push(Line::from(vec![
                Span::styled(format!("{key:<KEY_W$}"), bold().fg(MAUVE)),
                Span::raw(what),
            ]));
        }
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled("nothing matches", dim())));
    }
    let p = Popup {
        title: "Help",
        esc: "close",
        search: Some(Search {
            hint: "press / to filter by command or shortcut",
            filter: &h.filter,
            filtering: h.filtering,
        }),
        foot: if h.filtering {
            "type to filter · scroll ↑↓/pgup/pgdn · keep enter · back esc"
        } else {
            "search / · scroll j/k/↑↓/pgup/pgdn · close esc/enter"
        },
    };
    let body = popup::frame(f, app, &p, popup::TALL);
    let (total, page) = (lines.len(), body.height as usize);
    h.max.set(total.saturating_sub(page));
    h.page.set(page);
    let top = h.scroll.min(h.max.get());
    let shown: Vec<Line> = lines.into_iter().skip(top).take(page).collect();
    f.render_widget(Paragraph::new(shown), body);
    popup::scrollbar(f, body, total, top);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    fn text(herdr: bool, screens: bool, filter: &str) -> String {
        sections(herdr, screens, filter)
            .iter()
            .map(|(n, r)| {
                let rows: String = r.iter().map(|(k, d)| format!("{k}|{d}\n")).collect();
                format!("[{n}]\n{rows}")
            })
            .collect()
    }
    fn press(h: &mut Help, c: KeyCode) -> bool {
        h.key(KeyEvent::new(c, KeyModifiers::NONE))
    }

    #[test]
    fn agent_entries_only_in_herdr() {
        let inside = text(true, true, "");
        for w in ["g|agent sessions", "3|agents", "[context", "1..3|"] {
            assert!(inside.contains(w), "{w}");
        }
        let outside = text(false, true, "");
        assert!(!outside.contains("agent") && !outside.contains("1..3"));
        assert!(outside.contains("1..2|") && outside.contains("2|conversation"));
        assert!(outside.contains("Y|copy context"));
    }

    #[test]
    fn screens_only_when_declared() {
        assert!(text(true, true, "").contains("[screens]"));
        assert!(!text(true, false, "").contains("[screens]"));
    }

    #[test]
    fn keys_fit_their_column() {
        for r in SECTIONS.iter().flat_map(|s| s.2) {
            assert!(r.0.chars().count() < KEY_W, "{}", r.0);
            assert!(r.1.chars().count() + KEY_W < 74, "{}", r.1);
        }
    }

    #[test]
    fn filter_matches_text_key_or_section() {
        assert_eq!(
            text(true, false, "Budget"),
            "[context for an agent]\nm|raise budget\n"
        );
        assert!(text(true, false, "picker").contains("enter|choose"));
        assert_eq!(text(true, false, "zzz"), "");
    }

    #[test]
    fn esc_leaves_the_filter_before_it_closes() {
        let mut h = Help::default();
        assert!(press(&mut h, KeyCode::Char('/')));
        assert!(press(&mut h, KeyCode::Char('q')) && h.filter == "q");
        assert!(press(&mut h, KeyCode::Enter) && !h.filtering && h.filter == "q");
        assert!(press(&mut h, KeyCode::Esc) && h.filter.is_empty());
        assert!(!press(&mut h, KeyCode::Esc));
    }

    #[test]
    fn scroll_stays_within_the_text() {
        let mut h = Help::default();
        h.max.set(3);
        h.page.set(10);
        press(&mut h, KeyCode::PageDown);
        assert_eq!(h.scroll, 3);
        press(&mut h, KeyCode::Char('k'));
        assert_eq!(h.scroll, 2);
        h.scroll_by(-9);
        assert_eq!(h.scroll, 0);
    }
}
