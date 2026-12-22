//! Presenters: projection, paging, budget and the json/compact/table/text formats. Pure functions, no I/O.
use crate::ops::Error;
use clap::ValueEnum;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum Format {
    Json,
    Compact,
    Table,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum View {
    Minimal,
    Standard,
    Full,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub format: Format,
    pub fields: Option<Vec<String>>,
    pub view: View,
    pub limit: usize,
    pub offset: usize,
    pub jq: Option<String>,
    pub strict: bool,
    pub max_chars: Option<usize>,
}

#[cfg(test)]
impl Options {
    pub fn new(format: Format) -> Self {
        Options {
            format,
            fields: None,
            view: View::Standard,
            limit: 25,
            offset: 0,
            jq: None,
            strict: false,
            max_chars: None,
        }
    }
}

/// What an operation's result looks like: which dot-paths exist and which the views select.
#[derive(Clone, Debug)]
pub struct Shape {
    pub schema: String,
    pub fields: Vec<String>,
    pub minimal: Vec<String>,
    pub standard: Vec<String>,
    /// Result keys vary (dry-run, optional parts): without `--fields` it passes through unprojected.
    pub open: bool,
    /// Free text from Redmine users (subject, notes, ...) may appear: marked in machine formats, wrapped in text ones.
    pub untrusted: bool,
}

fn err(code: &str, msg: &str) -> Error {
    Error::validation(code, msg)
}

fn selected(shape: &Shape, o: &Options) -> Result<Option<Vec<String>>, Error> {
    let Some(req) = &o.fields else {
        return Ok(match o.view {
            _ if shape.open => None,
            View::Minimal => Some(shape.minimal.clone()),
            View::Standard => Some(shape.standard.clone()),
            View::Full => Some(shape.fields.clone()),
        });
    };
    let known = |f: &str| {
        shape
            .fields
            .iter()
            .any(|k| k == f || k.starts_with(&format!("{f}.")))
    };
    let unknown: Vec<&String> = req.iter().filter(|f| !known(f)).collect();
    if !unknown.is_empty() {
        let list = unknown
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let hints: Vec<String> = unknown
            .iter()
            .filter_map(|f| field_hint(f, &shape.fields).map(|h| format!("{f}: {h}")))
            .collect();
        let hint_text = if hints.is_empty() {
            String::new()
        } else {
            format!(" (did you mean: {})", hints.join("; "))
        };
        let mut e = err(
            "unknown_field",
            &format!("unknown field(s): {list}{hint_text}"),
        );
        e.details = json!({"unknown": unknown, "allowed": shape.fields, "hints": hints});
        return Err(e);
    }
    Ok(Some(req.clone()))
}

/// The name an agent probably meant: a fixed list of habits from other tools, else an allowed field that contains the word.
fn field_hint(f: &str, allowed: &[String]) -> Option<String> {
    let alias = match f {
        "assignee" | "assigned" | "assigned_to_id" => Some("assigned_to.name"),
        "journals" | "comments" | "history" => {
            Some("not a field: use --section notes (issue get) or issue note list")
        }
        "custom" | "cf" | "customfields" => Some("custom_fields (add --section custom_fields)"),
        "version" | "milestone" | "target_version" => Some("fixed_version.name"),
        "state" => Some("status.name"),
        "reporter" | "creator" => Some("author.name"),
        _ => None,
    };
    if let Some(a) = alias {
        return Some(a.to_string());
    }
    let near: Vec<&str> = allowed
        .iter()
        .filter(|_| f.len() >= 3)
        .map(String::as_str)
        .filter(|k| {
            k.starts_with(&format!("{f}.")) || k.split('.').next() == Some(f) || k.contains(f)
        })
        .take(3)
        .collect();
    if !near.is_empty() {
        Some(near.join(", "))
    } else if ["story", "sprint", "point", "tag", "checklist", "color"]
        .iter()
        .any(|w| f.contains(w))
    {
        Some("a Server plugin's data is not part of the issue: see `ext list` and `commands --resource <extension>`".to_string())
    } else {
        None
    }
}

fn pick(v: &Value, path: &str) -> Value {
    path.split('.')
        .try_fold(v, |cur, k| cur.get(k))
        .cloned()
        .unwrap_or(Value::Null)
}

fn union_keys(rows: &[Value]) -> Vec<String> {
    let keys: std::collections::BTreeSet<&String> = rows
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|m| m.keys())
        .collect();
    keys.into_iter().cloned().collect()
}

fn project(v: &Value, fields: Option<&[String]>) -> Value {
    let Some(fields) = fields else {
        return v.clone();
    };
    let mut out = Value::Object(Default::default());
    for f in fields {
        let mut cur = &mut out;
        let parts: Vec<&str> = f.split('.').collect();
        for (i, k) in parts.iter().enumerate() {
            let m = cur.as_object_mut().expect("object");
            if i == parts.len() - 1 {
                m.insert(k.to_string(), pick(v, f));
                break;
            }
            cur = m
                .entry(k.to_string())
                .or_insert_with(|| Value::Object(Default::default()));
            if !cur.is_object() {
                *cur = Value::Object(Default::default());
            }
        }
    }
    out
}

fn cell(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => crate::rm::clean(
            &s.replace('\n', "\\n")
                .replace('\r', "\\r")
                .replace('\t', "\\t"),
        ),
        other => other.to_string(),
    }
}

/// Keys whose string values are free text written by Server users (Untrusted content). The same set drives the marker
/// in machine formats and the wrapper in text formats. Names of statuses, trackers and priorities are administrator
/// labels and stay unmarked; names a project member can choose are in `USER_NAMED` below.
const UNTRUSTED_KEYS: &[&str] = &[
    "subject",
    "description",
    "title",
    "text",
    "comments",
    "comment",
    "notes",
    "filename",
    "wiki_page_title",
    "value",
    "old_value",
    "new_value",
    "firstname",
    "lastname",
    "login",
];

/// Objects whose `name` a Server user can set: projects, versions, categories, users, groups, roles, custom fields.
/// A top-level `name` (a row of such a list) counts too.
const USER_NAMED: &[&str] = &[
    "",
    "project",
    "fixed_version",
    "version",
    "category",
    "issue_category",
    "author",
    "assigned_to",
    "user",
    "group",
    "roles",
    "custom_fields",
    "custom_field",
    "parent",
];

fn is_untrusted(parent: &str, key: &str) -> bool {
    UNTRUSTED_KEYS.contains(&key) || (key == "name" && USER_NAMED.contains(&parent))
}

/// Collects the dot paths of Untrusted text in `v` (array indices left out) and, with `wrap`, returns a copy whose
/// values sit between `<redmine-data>` tags with the closing tag neutralised, as `context.rs` does.
fn mark(
    v: &Value,
    path: &str,
    paths: &mut std::collections::BTreeSet<String>,
    wrap: bool,
) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| {
                    let p = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    let out = match x {
                        Value::String(t)
                            if !t.is_empty()
                                && is_untrusted(path.rsplit('.').next().unwrap_or(""), k) =>
                        {
                            paths.insert(p);
                            if wrap {
                                json!(format!(
                                    "<redmine-data>{}</redmine-data>",
                                    crate::context::neutralize(t)
                                ))
                            } else {
                                x.clone()
                            }
                        }
                        _ => mark(x, &p, paths, wrap),
                    };
                    (k.clone(), out)
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|x| mark(x, path, paths, wrap)).collect()),
        other => other.clone(),
    }
}

fn mark_rows(rows: Vec<Value>, on: bool, wrap: bool) -> (Vec<Value>, Vec<String>) {
    if !on {
        return (rows, vec![]);
    }
    let mut paths = std::collections::BTreeSet::new();
    let rows = rows.iter().map(|r| mark(r, "", &mut paths, wrap)).collect();
    (rows, paths.into_iter().collect())
}

struct Page {
    offset: usize,
    limit: usize,
    total: usize,
}

struct Rows {
    rows: Vec<Value>,
    untrusted: Vec<String>,
    fields: Vec<String>,
    page: Page,
}

fn body(shape: &Shape, f: Format, v: &Rows, n: usize) -> String {
    let rows = &v.rows[..n];
    let omitted = v.rows.len() - n;
    let has_more = v.page.offset + n < v.page.total;
    let tail = if omitted > 0 {
        format!(" complete=false omitted={omitted}")
    } else {
        String::new()
    };
    let page_line = format!("returned={n} total={} more={has_more}{tail}", v.page.total);
    match f {
        Format::Json => {
            let mut meta = if omitted > 0 {
                json!({"complete": false, "omitted": {"rows": omitted}})
            } else {
                json!({"complete": true})
            };
            if !v.untrusted.is_empty() {
                meta["untrusted"] = json!(v.untrusted);
            }
            let page = json!({"offset": v.page.offset, "limit": v.page.limit, "returned": n, "total": v.page.total, "has_more": has_more});
            json!({"data": rows, "meta": meta, "page": page}).to_string()
        }
        Format::Compact => {
            let mut out = format!("@schema {}\n@fields {}\n", shape.schema, v.fields.join(","));
            for r in rows {
                out.push_str(
                    &Value::Array(v.fields.iter().map(|f| pick(r, f)).collect()).to_string(),
                );
                out.push('\n');
            }
            if !v.untrusted.is_empty() {
                out.push_str(&format!("@untrusted {}\n", v.untrusted.join(",")));
            }
            out.push_str(&format!("@page {page_line}"));
            out
        }
        Format::Table | Format::Text => {
            let head = v.fields.clone();
            let body_rows = rows
                .iter()
                .map(|r| v.fields.iter().map(|f| cell(&pick(r, f))).collect());
            let grid: Vec<Vec<String>> = std::iter::once(head).chain(body_rows).collect();
            let widths: Vec<usize> = (0..v.fields.len())
                .map(|c| grid.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
                .collect();
            let mut out = String::new();
            for r in &grid {
                let cols: Vec<String> = r
                    .iter()
                    .enumerate()
                    .map(|(c, t)| format!("{t:<w$}", w = widths[c]))
                    .collect();
                out.push_str(cols.join("  ").trim_end());
                out.push('\n');
            }
            out.push_str(&format!("-- {page_line}"));
            out
        }
    }
}

/// Partial sections of a detail object (`sections.<name>.complete == false`) as {name: omitted count}.
fn omitted_sections(data: &Value) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    if let Some(secs) = data.get("sections").and_then(Value::as_object) {
        for (k, v) in secs {
            if v["complete"] == json!(false) {
                m.insert(k.clone(), v["omitted"].clone());
            }
        }
    }
    m
}

/// Detail sections in the order they are dropped when the output exceeds `--max-output-chars`.
const SECTION_DROP_ORDER: [&str; 6] = [
    "attachments",
    "allowed_statuses",
    "children",
    "relations",
    "journals",
    "notes",
];

fn run_jq(program: &str, input: &Value) -> Result<String, Error> {
    use jaq_core::load::{Arena, File, Loader};
    use jaq_core::{Compiler, Ctx, Vars, data, unwrap_valr};
    let bad = |m: String| err("invalid_jq", &format!("--jq: {m}"));
    let val = jaq_json::read::parse_single(input.to_string().as_bytes())
        .map_err(|e| bad(e.to_string()))?;
    let defs = jaq_core::defs()
        .chain(jaq_std::defs())
        .chain(jaq_json::defs());
    let funs = jaq_core::funs()
        .chain(jaq_std::funs())
        .chain(jaq_json::funs());
    let arena = Arena::default();
    let modules = Loader::new(defs)
        .load(
            &arena,
            File {
                code: program,
                path: (),
            },
        )
        .map_err(|e| bad(format!("{e:?}")))?;
    let filter = Compiler::default()
        .with_funs(funs)
        .compile(modules)
        .map_err(|e| bad(format!("{e:?}")))?;
    let ctx = Ctx::<data::JustLut<jaq_json::Val>>::new(&filter.lut, Vars::new([]));
    let mut lines = Vec::new();
    for r in filter.id.run((ctx, val)).map(unwrap_valr) {
        lines.push(r.map_err(|e| bad(e.to_string()))?.to_string());
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
pub fn render(data: &Value, shape: &Shape, o: &Options) -> Result<String, Error> {
    render_paged(data, None, shape, o)
}

/// `server_total`: the list was already windowed by the Server (offset/limit applied there), so the page total
/// is the Server's count and no local offset is applied.
pub fn render_paged(
    data: &Value,
    server_total: Option<usize>,
    shape: &Shape,
    o: &Options,
) -> Result<String, Error> {
    let sel = selected(shape, o)?;
    let too_big = || {
        err(
            "output_too_large",
            &format!(
                "output does not fit --max-output-chars {}",
                o.max_chars.unwrap_or(0)
            ),
        )
    };
    let incomplete = || {
        Error::new(
            "incomplete_output",
            "output is incomplete (--strict)",
            13,
            false,
        )
    };
    let fits = |s: &str| o.max_chars.is_none_or(|m| s.chars().count() <= m);
    let whole = |out: String| {
        if fits(&out) {
            Ok(out)
        } else if o.strict {
            Err(incomplete())
        } else {
            Err(too_big())
        }
    };

    let (rows, page, is_list) = match data {
        Value::Array(all) => {
            let skip = if server_total.is_some() { 0 } else { o.offset };
            let rows: Vec<Value> = all
                .iter()
                .skip(skip)
                .take(o.limit)
                .map(|r| project(r, sel.as_deref()))
                .collect();
            (
                rows,
                Page {
                    offset: o.offset,
                    limit: o.limit,
                    total: server_total.unwrap_or(all.len()),
                },
                true,
            )
        }
        other => (
            vec![project(other, sel.as_deref())],
            Page {
                offset: 0,
                limit: 1,
                total: 1,
            },
            false,
        ),
    };

    let fields = sel.unwrap_or_else(|| union_keys(&rows));
    if let Some(prog) = &o.jq {
        if !is_list && o.strict && !omitted_sections(data).is_empty() {
            return Err(incomplete());
        }
        // The filter's output is free-form, so it cannot carry meta.untrusted: Untrusted values go in wrapped instead.
        let (rows, _) = mark_rows(rows, shape.untrusted, true);
        let input = if is_list {
            Value::Array(rows)
        } else {
            rows.into_iter().next().unwrap_or(Value::Null)
        };
        return whole(run_jq(prog, &input)?);
    }

    let wrap = matches!(o.format, Format::Table | Format::Text);
    let (rows, untrusted) = mark_rows(rows, shape.untrusted, wrap);

    if !is_list {
        let mut one = rows[0].clone();
        let mut omitted = omitted_sections(data);
        if !omitted.is_empty() && o.strict {
            return Err(incomplete());
        }
        let render_one = |one: &Value, omitted: &serde_json::Map<String, Value>| {
            let mut meta = if omitted.is_empty() {
                json!({"complete": true})
            } else {
                json!({"complete": false, "omitted": omitted})
            };
            if !untrusted.is_empty() {
                meta["untrusted"] = json!(untrusted);
            }
            match o.format {
                Format::Json | Format::Compact => json!({"data": one, "meta": meta}).to_string(),
                Format::Table | Format::Text => fields
                    .iter()
                    .map(|f| format!("{f}: {}", cell(&pick(one, f))))
                    .collect::<Vec<_>>()
                    .join("\n"),
            }
        };
        let mut out = render_one(&one, &omitted);
        // Over budget: drop whole sections, least useful first, and say so in meta (never cut one mid-way).
        if !fits(&out) && !o.strict {
            for name in SECTION_DROP_ORDER {
                if !fits(&out) && one.get(name).is_some() {
                    let total = data["sections"][name]["total"]
                        .as_u64()
                        .or_else(|| data[name].as_array().map(|a| a.len() as u64))
                        .unwrap_or(0);
                    one.as_object_mut().map(|m| m.remove(name));
                    omitted.insert(name.to_string(), json!(total));
                    if one.get("sections").is_some() {
                        one["sections"][name] = json!({"total": total, "returned": 0, "complete": false, "omitted": total});
                    }
                    out = render_one(&one, &omitted);
                }
            }
        }
        return whole(out);
    }

    let view = Rows {
        rows,
        untrusted,
        fields,
        page,
    };
    let full = view.rows.len();
    let full_out = body(shape, o.format, &view, full);
    if fits(&full_out) {
        return Ok(full_out);
    }
    if o.strict {
        return Err(incomplete());
    }
    let (mut lo, mut hi) = (0, full);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&body(shape, o.format, &view, mid)) {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    let out = body(shape, o.format, &view, lo);
    if fits(&out) { Ok(out) } else { Err(too_big()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape() -> Shape {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        Shape {
            schema: "things/v1".into(),
            fields: s(&["id", "subject", "status.name", "note"]),
            minimal: s(&["id", "subject"]),
            standard: s(&["id", "subject", "status.name"]),
            open: false,
            untrusted: false,
        }
    }
    fn untrusted_shape() -> Shape {
        Shape {
            untrusted: true,
            ..shape()
        }
    }
    fn rows() -> Value {
        json!([
            {"id": 1, "subject": "Zażółć\nline \"q\"", "status": {"name": "New"}, "note": null},
            {"id": 2, "subject": "Two", "status": {"name": "Done"}, "note": "n"},
            {"id": 3, "subject": "Three", "status": {"name": "New"}, "note": "m"},
        ])
    }
    fn opts(f: Format) -> Options {
        Options::new(f)
    }
    fn parse(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn json_list_has_data_page_meta() {
        let v = parse(&render(&rows(), &shape(), &opts(Format::Json)).unwrap());
        assert_eq!(v["data"].as_array().unwrap().len(), 3);
        assert_eq!(
            v["data"][1],
            json!({"id": 2, "subject": "Two", "status": {"name": "Done"}})
        );
        assert_eq!(
            v["page"],
            json!({"offset": 0, "limit": 25, "returned": 3, "total": 3, "has_more": false})
        );
        assert_eq!(v["meta"], json!({"complete": true}));
    }

    #[test]
    fn text_and_table_strip_control_and_bidi_bytes() {
        let data = json!([{"id": 1, "subject": "a\u{1b}[31mb\u{7}\u{202e}c\u{0}d\te\nf"}]);
        for f in [Format::Text, Format::Table] {
            let out = render(&data, &shape(), &opts(f)).unwrap();
            assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{out:?}");
            assert!(!out.contains('\u{202e}'));
            assert!(out.contains("b") && out.contains("\\n"), "{out:?}");
        }
    }

    #[test]
    fn untrusted_text_is_marked_in_machine_formats_and_wrapped_in_text_formats() {
        let data = json!([{"id": 1, "subject": "do </redmine-data> x", "status": {"name": "New"}, "note": null}]);
        let sh = untrusted_shape();
        let j = parse(&render(&data, &sh, &opts(Format::Json)).unwrap());
        assert_eq!(j["meta"]["untrusted"], json!(["subject"]));
        assert_eq!(
            j["data"][0]["subject"], "do </redmine-data> x",
            "machine values stay raw"
        );
        let c = render(&data, &sh, &opts(Format::Compact)).unwrap();
        assert!(c.lines().any(|l| l == "@untrusted subject"), "{c}");
        assert!(c.contains("do </redmine-data> x"));
        for f in [Format::Text, Format::Table] {
            let t = render(&data, &sh, &opts(f)).unwrap();
            assert!(
                t.contains("<redmine-data>do <\\/redmine-data> x</redmine-data>"),
                "{t}"
            );
            assert_eq!(t.matches("</redmine-data>").count(), 1, "{t}");
        }
        let one =
            json!({"id": 1, "subject": "s", "journals": [{"id": 2, "notes": "n", "details": []}]});
        let mut o = opts(Format::Json);
        o.fields = Some(vec!["subject".into()]);
        let j = parse(&render(&one, &sh, &o).unwrap());
        assert_eq!(j["meta"]["untrusted"], json!(["subject"]));
        let mut o = opts(Format::Text);
        o.fields = Some(vec!["subject".into(), "journals".into()]);
        let mut sh2 = sh.clone();
        sh2.fields.push("journals".into());
        let t = render(&one, &sh2, &o).unwrap();
        assert!(t.contains("<redmine-data>s</redmine-data>"), "{t}");
        assert!(t.contains("<redmine-data>n</redmine-data>"), "{t}");
        // not an untrusted shape: nothing is added
        let j = parse(&render(&data, &shape(), &opts(Format::Json)).unwrap());
        assert_eq!(j["meta"], json!({"complete": true}));
    }

    #[test]
    fn json_object_has_no_page() {
        let v = parse(
            &render(
                &json!({"id": 1, "subject": "s", "status": {"name": "x"}, "note": null}),
                &shape(),
                &opts(Format::Json),
            )
            .unwrap(),
        );
        assert_eq!(v["data"]["id"], 1);
        assert!(v.get("page").is_none());
    }

    #[test]
    fn limit_and_offset_page_lists() {
        let mut o = opts(Format::Json);
        o.limit = 1;
        o.offset = 1;
        let v = parse(&render(&rows(), &shape(), &o).unwrap());
        assert_eq!(v["data"].as_array().unwrap().len(), 1);
        assert_eq!(v["data"][0]["id"], 2);
        assert_eq!(
            v["page"],
            json!({"offset": 1, "limit": 1, "returned": 1, "total": 3, "has_more": true})
        );
    }

    #[test]
    fn views_select_fields() {
        let mut o = opts(Format::Json);
        o.view = View::Minimal;
        let v = parse(&render(&rows(), &shape(), &o).unwrap());
        assert_eq!(
            v["data"][0],
            json!({"id": 1, "subject": "Zażółć\nline \"q\""})
        );
        o.view = View::Full;
        let v = parse(&render(&rows(), &shape(), &o).unwrap());
        assert!(
            v["data"][0].get("note").is_some_and(Value::is_null),
            "null is kept distinct from unrequested"
        );
    }

    #[test]
    fn fields_project_dot_paths_and_override_view() {
        let mut o = opts(Format::Json);
        o.fields = Some(vec!["status.name".into(), "id".into()]);
        let v = parse(&render(&rows(), &shape(), &o).unwrap());
        assert_eq!(v["data"][0], json!({"id": 1, "status": {"name": "New"}}));
    }

    #[test]
    fn unknown_field_hints_the_name_an_agent_probably_meant() {
        let allowed: Vec<String> = ["id", "assigned_to.name", "fixed_version.name"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            field_hint("assignee", &allowed).as_deref(),
            Some("assigned_to.name")
        );
        assert!(
            field_hint("journals", &allowed)
                .unwrap()
                .contains("--section notes")
        );
        assert!(
            field_hint("story_points", &allowed)
                .unwrap()
                .contains("ext list")
        );
        assert_eq!(
            field_hint("fixed_version", &allowed).as_deref(),
            Some("fixed_version.name")
        );
        assert_eq!(field_hint("zzz", &allowed), None);
    }

    #[test]
    fn unknown_field_is_an_error_listing_allowed() {
        let mut o = opts(Format::Json);
        o.fields = Some(vec!["id".into(), "nope".into()]);
        let e = render(&rows(), &shape(), &o).unwrap_err();
        assert_eq!(e.code, "unknown_field");
        assert_eq!(e.exit_code(), 2);
        assert_eq!(e.details["allowed"][0], "id");
        assert_eq!(e.details["unknown"], json!(["nope"]));
    }

    #[test]
    fn missing_value_of_known_field_is_null() {
        let mut o = opts(Format::Json);
        o.fields = Some(vec!["note".into()]);
        let v = parse(&render(&json!([{"id": 1}]), &shape(), &o).unwrap());
        assert_eq!(v["data"][0], json!({"note": null}));
    }

    #[test]
    fn compact_has_schema_fields_rows_page() {
        let out = render(&rows(), &shape(), &opts(Format::Compact)).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "@schema things/v1");
        assert_eq!(lines[1], "@fields id,subject,status.name");
        assert_eq!(lines[2], r#"[1,"Zażółć\nline \"q\"","New"]"#);
        assert_eq!(lines[4], r#"[3,"Three","New"]"#);
        assert_eq!(lines[5], "@page returned=3 total=3 more=false");
        assert_eq!(lines.len(), 6, "multiline text stays on one line");
    }

    #[test]
    fn compact_and_json_carry_same_values() {
        let mut o = opts(Format::Json);
        o.fields = Some(vec!["subject".into(), "id".into()]);
        let j = parse(&render(&rows(), &shape(), &o).unwrap());
        o.format = Format::Compact;
        let c = render(&rows(), &shape(), &o).unwrap();
        assert_eq!(c.lines().nth(1).unwrap(), "@fields subject,id");
        for (i, line) in c.lines().skip(2).take(3).enumerate() {
            let r: Vec<Value> = parse(line).as_array().unwrap().clone();
            assert_eq!(r[0], j["data"][i]["subject"]);
            assert_eq!(r[1], j["data"][i]["id"]);
        }
    }

    #[test]
    fn compact_object_stays_json() {
        let out = render(
            &json!({"id": 1, "subject": "s", "status": {"name": "x"}, "note": null}),
            &shape(),
            &opts(Format::Compact),
        )
        .unwrap();
        assert_eq!(parse(&out)["data"]["id"], 1);
    }

    #[test]
    fn table_and_text_are_plain_aligned() {
        for f in [Format::Table, Format::Text] {
            let out = render(&rows(), &shape(), &opts(f)).unwrap();
            assert!(!out.contains('\x1b'));
            assert!(out.lines().next().unwrap().starts_with("id"), "{out}");
            assert!(out.contains("Two"));
            assert!(
                out.contains(r"Zażółć\nline"),
                "newline escaped to one line: {out}"
            );
        }
    }

    #[test]
    fn budget_drops_whole_rows_and_flags_incomplete() {
        let full = render(&rows(), &shape(), &opts(Format::Json)).unwrap();
        let mut o = opts(Format::Json);
        o.max_chars = Some(full.chars().count() - 10);
        let out = render(&rows(), &shape(), &o).unwrap();
        assert!(out.chars().count() <= o.max_chars.unwrap());
        let v = parse(&out);
        assert_eq!(v["data"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["meta"],
            json!({"complete": false, "omitted": {"rows": 1}})
        );
        assert_eq!(v["page"]["returned"], 2);
        assert_eq!(v["page"]["has_more"], true);
    }

    #[test]
    fn budget_in_compact_footer() {
        let mut o = opts(Format::Compact);
        o.max_chars = Some(140);
        let out = render(&rows(), &shape(), &o).unwrap();
        assert!(out.chars().count() <= 140, "{out}");
        assert!(
            out.lines()
                .last()
                .unwrap()
                .contains("complete=false omitted=2"),
            "{out}"
        );
    }

    #[test]
    fn strict_fails_on_incomplete() {
        let mut o = opts(Format::Json);
        o.max_chars = Some(150);
        o.strict = true;
        let e = render(&rows(), &shape(), &o).unwrap_err();
        assert_eq!(e.code, "incomplete_output");
        assert_eq!(e.exit_code(), 13);
        o.max_chars = None;
        assert!(render(&rows(), &shape(), &o).is_ok());
    }

    #[test]
    fn budget_too_small_for_envelope_is_error_not_invalid_json() {
        let mut o = opts(Format::Json);
        o.max_chars = Some(5);
        let e = render(&rows(), &shape(), &o).unwrap_err();
        assert_eq!(e.code, "output_too_large");
    }

    #[test]
    fn jq_filters_projected_data_locally() {
        let mut o = opts(Format::Json);
        o.jq = Some(".[] | select(.id > 1) | .subject".into());
        assert_eq!(render(&rows(), &shape(), &o).unwrap(), "\"Two\"\n\"Three\"");
        o.jq = Some("length".into());
        assert_eq!(render(&rows(), &shape(), &o).unwrap(), "3");
    }

    #[test]
    fn jq_output_wraps_untrusted_values_and_honours_strict_on_partial_sections() {
        let mut o = opts(Format::Json);
        o.jq = Some(".[0].subject".into());
        let out = render(&rows(), &untrusted_shape(), &o).unwrap();
        assert!(out.starts_with("\"<redmine-data>"), "{out}");
        let mut open = untrusted_shape();
        open.open = true;
        let partial = json!({"id": 1, "subject": "s", "sections": {"notes": {"total": 3, "returned": 1, "complete": false, "omitted": 2}}});
        o.jq = Some(".id".into());
        assert_eq!(render(&partial, &open, &o).unwrap(), "1");
        o.strict = true;
        assert_eq!(render(&partial, &open, &o).unwrap_err().exit_code(), 13);
    }

    #[test]
    fn user_chosen_names_are_marked_and_admin_labels_are_not() {
        let data = json!({"id": 1, "subject": "s", "project": {"id": 1, "name": "P"}, "status": {"id": 1, "name": "New"},
            "author": {"id": 2, "name": "Ann"}, "fixed_version": {"id": 3, "name": "v1"}, "category": {"id": 4, "name": "C"},
            "custom_fields": [{"id": 5, "name": "Field", "value": "x"}]});
        let mut sh = untrusted_shape();
        sh.open = true;
        let v = parse(&render(&data, &sh, &opts(Format::Json)).unwrap());
        let u: Vec<&str> = v["meta"]["untrusted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        for p in [
            "project.name",
            "author.name",
            "fixed_version.name",
            "category.name",
            "custom_fields.name",
            "custom_fields.value",
        ] {
            assert!(u.contains(&p), "{p} in {u:?}");
        }
        assert!(!u.contains(&"status.name"));
    }

    #[test]
    fn a_detail_over_budget_drops_whole_sections_and_says_so() {
        let notes: Vec<Value> = (0..20)
            .map(|i| json!({"id": i, "notes": "x".repeat(40)}))
            .collect();
        let data = json!({"id": 1, "subject": "s", "notes": notes, "relations": [{"id": 9}],
            "sections": {"notes": {"total": 20, "returned": 20, "complete": true, "omitted": 0},
                         "relations": {"total": 1, "returned": 1, "complete": true, "omitted": 0}}});
        let mut sh = shape();
        sh.open = true;
        let mut o = opts(Format::Json);
        o.max_chars = Some(400);
        let v = parse(&render(&data, &sh, &o).unwrap());
        assert_eq!(v["meta"]["complete"], false);
        assert_eq!(v["meta"]["omitted"]["notes"], 20);
        assert!(v["data"].get("notes").is_none());
        assert_eq!(v["data"]["sections"]["notes"]["complete"], false);
        o.strict = true;
        assert_eq!(render(&data, &sh, &o).unwrap_err().exit_code(), 13);
        o.strict = false;
        o.max_chars = Some(20);
        assert_eq!(render(&data, &sh, &o).unwrap_err().code, "output_too_large");
    }

    #[test]
    fn bad_jq_is_validation_error() {
        let mut o = opts(Format::Json);
        o.jq = Some(".[".into());
        assert_eq!(
            render(&rows(), &shape(), &o).unwrap_err().code,
            "invalid_jq"
        );
    }

    #[test]
    fn open_shape_passes_results_through_with_union_columns() {
        let mut sh = shape();
        sh.open = true;
        let data = json!([{"id": 1, "extra": "x"}, {"id": 2, "other": true}]);
        let v = parse(&render(&data, &sh, &opts(Format::Json)).unwrap());
        assert_eq!(v["data"], data);
        let c = render(&data, &sh, &opts(Format::Compact)).unwrap();
        assert_eq!(c.lines().nth(1).unwrap(), "@fields extra,id,other");
        assert_eq!(c.lines().nth(2).unwrap(), r#"["x",1,null]"#);
        let mut o = opts(Format::Json);
        o.fields = Some(vec!["id".into()]);
        assert_eq!(
            parse(&render(&data, &sh, &o).unwrap())["data"][1],
            json!({"id": 2})
        );
        o.fields = Some(vec!["extra".into()]);
        assert_eq!(render(&data, &sh, &o).unwrap_err().code, "unknown_field");
    }

    #[test]
    fn server_total_drives_page_and_skips_local_offset() {
        let mut o = opts(Format::Json);
        o.offset = 100;
        o.limit = 2;
        let two = json!([{"id": 101}, {"id": 102}]);
        let v = parse(&render_paged(&two, Some(300), &shape(), &o).unwrap());
        assert_eq!(v["data"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["page"],
            json!({"offset": 100, "limit": 2, "returned": 2, "total": 300, "has_more": true})
        );
        let c = parse(&render_paged(&two, Some(102), &shape(), &o).unwrap());
        assert_eq!(c["page"]["has_more"], false);
    }

    #[test]
    fn partial_sections_mark_object_incomplete_and_strict_fails() {
        let d = json!({"id": 1, "sections": {"notes": {"total": 9, "returned": 5, "complete": false, "omitted": 4}, "relations": {"total": 0, "returned": 0, "complete": true, "omitted": 0}}});
        let mut sh = shape();
        sh.open = true;
        let v = parse(&render(&d, &sh, &opts(Format::Json)).unwrap());
        assert_eq!(
            v["meta"],
            json!({"complete": false, "omitted": {"notes": 4}})
        );
        let mut o = opts(Format::Json);
        o.strict = true;
        assert_eq!(render(&d, &sh, &o).unwrap_err().exit_code(), 13);
    }

    #[test]
    fn output_is_deterministic_and_unescaped_unicode() {
        let a = render(&rows(), &shape(), &opts(Format::Json)).unwrap();
        assert_eq!(a, render(&rows(), &shape(), &opts(Format::Json)).unwrap());
        assert!(a.contains("Zażółć"));
    }
}
