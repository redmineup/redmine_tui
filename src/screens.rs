//! Screens, Scopes and Moves that extension executables declare and the TUI draws (ADR-0016). Everything here comes from a
//! declaration: the core knows no extension by name. Calls go through the shared operations layer (`session::run_paged`),
//! never by spawning the binary.
use crate::ext::{Scope, Screen};
use crate::ops::Request;
use crate::session::{self, Ctx};
use serde_json::{Value, json};
use std::sync::mpsc::{self, Receiver};

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenDecl {
    pub ext: String,
    pub name: String,
    pub title: String,
    pub command: String,
    pub kind: String,
    pub mv: Option<String>,
    /// The Move takes the order of the cards in a column.
    pub ordered: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScopeDecl {
    pub ext: String,
    pub name: String,
    pub title: String,
    pub list_command: String,
    pub filter: String,
    pub mv: Option<String>,
}

/// A chosen value of a Scope (a sprint, for the Agile extension).
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeSel {
    pub decl: ScopeDecl,
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: i64,
    pub title: String,
    pub badge: Option<String>,
    pub color: Option<String>,
    pub meta: Option<String>,
    /// A short class of the Issue (its tracker), shown after the number.
    pub kind: Option<String>,
    /// Done ratio, 0 to 100.
    pub progress: Option<u16>,
    /// Column values this card may move to; empty when the extension does not say.
    pub targets: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub title: String,
    pub value: String,
    pub items: Vec<Item>,
    /// Drawn folded until the user opens it.
    pub collapsed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub title: String,
    pub subtitle: String,
    pub columns: Vec<Column>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub name: String,
    pub values: Vec<f64>,
    pub style: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub title: String,
    pub x: Vec<String>,
    pub series: Vec<Line>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Board(Board),
    Series(Series),
}

/// A Move waiting for confirmation or running: `command` is the extension's declared write command.
#[derive(Clone, Debug, PartialEq)]
pub struct MoveReq {
    pub command: String,
    pub id: i64,
    pub value: String,
    /// Ids of the target column, comma separated, when the order is to be saved.
    pub order: Option<String>,
    pub what: String,
}

pub fn declared() -> (Vec<ScreenDecl>, Vec<ScopeDecl>) {
    let (screens, scopes) = crate::ext::ui_declarations(&crate::cfg::dir());
    (
        screens
            .into_iter()
            .map(|(e, s)| screen_decl(e, s))
            .collect(),
        scopes.into_iter().map(|(e, s)| scope_decl(e, s)).collect(),
    )
}

fn screen_decl(ext: String, s: Screen) -> ScreenDecl {
    ScreenDecl {
        ext,
        name: s.name,
        title: s.title,
        command: s.command,
        kind: s.kind,
        ordered: s.mv.as_ref().is_some_and(|m| m.ordered),
        mv: s.mv.map(|m| m.command),
    }
}

fn scope_decl(ext: String, s: Scope) -> ScopeDecl {
    ScopeDecl {
        ext,
        name: s.name,
        title: s.title,
        list_command: s.list_command,
        filter: s.filter,
        mv: s.mv.map(|m| m.command),
    }
}

/// Text from the Server or an extension is data: drawn, never acted on, and stripped of control characters.
pub fn text(v: &Value) -> String {
    v.as_str()
        .map(|s| s.chars().filter(|c| !c.is_control()).take(300).collect())
        .unwrap_or_default()
}

fn opt_text(v: &Value) -> Option<String> {
    let t = text(v);
    (!t.is_empty()).then_some(t)
}

fn arr<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    v[key]
        .as_array()
        .ok_or_else(|| format!("the answer has no `{key}` array"))
}

pub fn parse(kind: &str, v: &Value) -> Result<Data, String> {
    match kind {
        "board" => parse_board(v).map(Data::Board),
        "series" => parse_series(v).map(Data::Series),
        k => Err(format!("unknown screen kind '{k}'")),
    }
}

fn parse_board(v: &Value) -> Result<Board, String> {
    let mut columns = vec![];
    for c in arr(v, "columns")? {
        let mut items = vec![];
        for i in arr(c, "items")? {
            let id = i["id"].as_i64().ok_or("an item has no integer `id`")?;
            items.push(Item {
                id,
                title: text(&i["title"]),
                badge: opt_text(&i["badge"]),
                color: opt_text(&i["color"]),
                meta: opt_text(&i["meta"]),
                kind: opt_text(&i["kind"]),
                progress: i["progress"].as_u64().map(|n| n.min(100) as u16),
                targets: i["targets"]
                    .as_array()
                    .map(|a| a.iter().map(text).collect())
                    .unwrap_or_default(),
            });
        }
        columns.push(Column {
            title: text(&c["title"]),
            value: text(&c["value"]),
            items,
            collapsed: c["collapsed"].as_bool().unwrap_or(false),
        });
    }
    Ok(Board {
        title: text(&v["title"]),
        subtitle: text(&v["subtitle"]),
        columns,
        note: text(&v["note"]),
    })
}

fn parse_series(v: &Value) -> Result<Series, String> {
    let x: Vec<String> = arr(v, "x")?.iter().map(text).collect();
    let mut series = vec![];
    for s in arr(v, "series")? {
        let values: Vec<f64> = arr(s, "values")?
            .iter()
            .map(|n| n.as_f64().unwrap_or(0.0))
            .collect();
        let style = match s["style"].as_str() {
            Some(t @ ("line" | "area" | "bar")) => t.to_string(),
            _ => "line".to_string(),
        };
        series.push(Line {
            name: text(&s["name"]),
            values,
            style,
        });
    }
    Ok(Series {
        title: text(&v["title"]),
        x,
        series,
        note: text(&v["note"]),
    })
}

pub fn parse_choices(v: &Value) -> Vec<Choice> {
    v["choices"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| Choice {
                    value: text(&c["value"]),
                    label: text(&c["label"]),
                    hint: text(&c["hint"]),
                })
                .filter(|c| !c.value.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Profile for a call: `REDMINE_TUI_PROFILE` when set (as in the CLI), else `readonly` for reads and `developer` for a Move.
pub fn profile(write: bool) -> String {
    match std::env::var("REDMINE_TUI_PROFILE") {
        Ok(p) if !p.trim().is_empty() => p,
        _ => if write { "developer" } else { "readonly" }.into(),
    }
}

/// One extension command through the shared operations layer; the error is the Server's or the policy's own reason.
pub fn call(command: &str, args: Value, write: bool, connection: &str) -> Result<Value, String> {
    let req = Request::ExtRun {
        command: command.to_string(),
        args: Some(args.to_string()),
    };
    let ctx = Ctx {
        profile: Some(profile(write)),
        connection: Some(connection.to_string()),
        dry_run: false,
    };
    session::run_paged(&req, &ctx)
        .map(|(v, _)| v["result"].clone())
        .map_err(|e| {
            let mut m = e.message.clone();
            if let Some(why) = e.details["extension_code"].as_str() {
                m = format!("{m} [{why}]");
            }
            format!("{m} ({})", e.code)
        })
}

/// Loads a Screen on a background thread; dropping the receiver abandons the result (Esc).
pub fn spawn_load(
    d: ScreenDecl,
    project: i64,
    scope: String,
    connection: String,
) -> Receiver<Result<Data, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let args = json!({"project": project.to_string(), "scope": scope});
        let r = call(&d.command, args, false, &connection).and_then(|v| parse(&d.kind, &v));
        let _ = tx.send(r);
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_is_parsed_and_server_text_loses_control_characters() {
        let v = json!({"title": "B", "columns": [{"title": "New\u{1b}[31m", "value": "1",
            "items": [{"id": 7, "title": "x\ny", "badge": "5", "color": "blue"}]}]});
        let Data::Board(b) = parse("board", &v).unwrap() else {
            panic!()
        };
        assert_eq!(b.columns[0].title, "New[31m");
        assert_eq!(b.columns[0].items[0].title, "xy");
        assert_eq!(b.columns[0].items[0].badge.as_deref(), Some("5"));
        assert_eq!(b.columns[0].items[0].meta, None);
    }

    #[test]
    fn a_board_item_without_an_issue_id_is_refused_not_guessed() {
        let v = json!({"columns": [{"title": "c", "value": "1", "items": [{"title": "t"}]}]});
        assert!(parse("board", &v).is_err());
        assert!(parse("board", &json!({})).is_err());
    }

    #[test]
    fn a_series_keeps_known_styles_and_falls_back_to_line() {
        let v = json!({"title": "T", "x": ["a", "b"], "series": [
            {"name": "s", "values": [1, 2.5], "style": "area"},
            {"name": "u", "values": [0, 0], "style": "weird"}]});
        let Data::Series(s) = parse("series", &v).unwrap() else {
            panic!()
        };
        assert_eq!(s.series[0].style, "area");
        assert_eq!(s.series[0].values, [1.0, 2.5]);
        assert_eq!(s.series[1].style, "line");
        assert!(parse("pie", &v).is_err());
    }

    #[test]
    fn choices_without_a_value_are_dropped() {
        let v =
            json!({"choices": [{"value": "1", "label": "A", "hint": "h"}, {"label": "no value"}]});
        let c = parse_choices(&v);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].label, "A");
    }
}
