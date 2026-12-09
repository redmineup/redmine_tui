//! Core read operations (P0-4): projects, users, metadata, issues, search, saved queries.
//! Pure over the `Api` seam (the Server client in production, a fake in tests); no printing, no Ratatui.
//! Request shapes follow Redmine's REST API (verified against the redmine_6 source): `/issues.json` with `f[]`/`op[]`/`v[][]`
//! filters, `include=` for associations, `/search.json` (project scope via `/projects/:id/search.json`), `query_id`.
use crate::ops::{Error, IssueFilter, Paging, Request, SearchArgs};
use crate::rm::{self, Client};
use crate::session::map_err;
use serde_json::{Map, Value, json};

pub trait Api {
    fn get(&self, path: &str, q: &[(&str, String)]) -> Result<Value, rm::Err>;
    fn list(
        &self,
        path: &str,
        key: &str,
        q: &[(&str, String)],
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Value>, usize), rm::Err>;
    /// Streams a Server path (never a caller-supplied URL) into `out`; returns the byte count.
    fn stream(&self, _path: &str, _out: &mut dyn std::io::Write) -> Result<u64, rm::Err> {
        Err(rm::Err::Net("downloads are not available here".into()))
    }
}

impl Api for Client {
    fn stream(&self, path: &str, out: &mut dyn std::io::Write) -> Result<u64, rm::Err> {
        Client::stream(self, path, out)
    }
    fn get(&self, path: &str, q: &[(&str, String)]) -> Result<Value, rm::Err> {
        Client::get(self, path, q)
    }
    fn list(
        &self,
        path: &str,
        key: &str,
        q: &[(&str, String)],
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Value>, usize), rm::Err> {
        Client::list(self, path, key, q, offset, limit)
    }
}

pub(crate) type Q = Vec<(String, String)>;
type Out = Result<(Value, Option<usize>), Error>;

fn refs(q: &Q) -> Vec<(&str, String)> {
    q.iter().map(|(k, v)| (k.as_str(), v.clone())).collect()
}
fn srv(e: rm::Err) -> Error {
    map_err(e, false)
}
pub fn unsupported(msg: &str) -> Error {
    Error::new("unsupported_capability", msg, 10, false)
}

/// Strips terminal control sequences from every string of remote data (newlines kept).
pub fn scrub(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(rm::clean(s)),
        Value::Array(a) => Value::Array(a.iter().map(scrub).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), scrub(v))).collect()),
        other => other.clone(),
    }
}

// ---- name / id resolution ----

fn alternatives(c: &[(u64, String)]) -> Value {
    json!(
        c.iter()
            .map(|(id, n)| json!({"id": id, "name": n}))
            .collect::<Vec<_>>()
    )
}

fn uniq(c: Vec<&(u64, String)>) -> Vec<(u64, String)> {
    let mut out: Vec<(u64, String)> = vec![];
    for (id, n) in c {
        if !out.iter().any(|(i, _)| i == id) {
            out.push((*id, n.clone()));
        }
    }
    out
}

/// A number is an id. A name must match exactly (case-insensitive); anything looser is an ambiguity error with alternatives
/// (exit 6), never a guess. No match at all is exit 5.
pub fn resolve(kind: &str, input: &str, cands: &[(u64, String)]) -> Result<u64, Error> {
    let input = input.trim();
    if let Ok(n) = input.parse::<u64>() {
        return Ok(n);
    }
    let low = input.to_lowercase();
    let exact = uniq(
        cands
            .iter()
            .filter(|(_, n)| n.to_lowercase() == low)
            .collect(),
    );
    let ambiguous = |alts: Vec<(u64, String)>, why: &str| {
        let mut e = Error::new(
            "ambiguous_ref",
            &format!("{kind} '{input}' {why}; use one of the ids"),
            6,
            false,
        );
        e.details = json!({"kind": kind, "input": input, "alternatives": alternatives(&alts)});
        e
    };
    match exact.len() {
        1 => Ok(exact[0].0),
        0 => {
            let part = uniq(
                cands
                    .iter()
                    .filter(|(_, n)| !low.is_empty() && n.to_lowercase().contains(&low))
                    .collect(),
            );
            if part.is_empty() {
                let mut e = Error::new(
                    "unknown_ref",
                    &format!("no {kind} named '{input}'"),
                    5,
                    false,
                );
                e.details = json!({"kind": kind, "input": input, "allowed": alternatives(&uniq(cands.iter().collect()))});
                Err(e)
            } else {
                Err(ambiguous(part, "has no exact match, only partial matches"))
            }
        }
        _ => Err(ambiguous(exact, "matches several")),
    }
}

pub(crate) fn named(
    api: &dyn Api,
    path: &str,
    key: &str,
    q: &[(&str, String)],
) -> Result<Vec<(u64, String)>, Error> {
    let (items, _) = api.list(path, key, q, 0, 1000).map_err(srv)?;
    Ok(items
        .iter()
        .filter_map(|i| Some((i["id"].as_u64()?, i["name"].as_str()?.to_string())))
        .collect())
}

fn resolve_many(
    api: &dyn Api,
    kind: &str,
    path: &str,
    key: &str,
    input: &str,
) -> Result<Vec<String>, Error> {
    let mut cache: Option<Vec<(u64, String)>> = None;
    let mut out = vec![];
    for part in input.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if part.parse::<u64>().is_err() && cache.is_none() {
            cache = Some(named(api, path, key, &[])?);
        }
        out.push(resolve(kind, part, cache.as_deref().unwrap_or(&[]))?.to_string());
    }
    if out.is_empty() {
        return Err(Error::validation(
            "empty_filter",
            &format!("empty {kind} filter"),
        ));
    }
    Ok(out)
}

fn is_identifier(p: &str) -> bool {
    !p.is_empty()
        && p.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Id or identifier is passed through; anything else is a project name, resolved against the visible projects.
pub(crate) fn project_ref(api: &dyn Api, p: &str) -> Result<String, Error> {
    let p = p.trim();
    if is_identifier(p) {
        return Ok(p.to_string());
    }
    let (items, _) = api
        .list("/projects.json", "projects", &[], 0, 1000)
        .map_err(srv)?;
    let mut cands: Vec<(u64, String)> = vec![];
    for i in &items {
        if let Some(id) = i["id"].as_u64() {
            cands.extend(i["name"].as_str().map(|n| (id, n.to_string())));
            cands.extend(i["identifier"].as_str().map(|n| (id, n.to_string())));
        }
    }
    Ok(resolve("project", p, &cands)?.to_string())
}

pub(crate) fn user_ref(api: &dyn Api, who: &str) -> Result<String, Error> {
    let w = who.trim();
    if w.parse::<u64>().is_ok() {
        return Ok(w.to_string());
    }
    let (items, _) = api
        .list("/users.json", "users", &[("name", w.to_string())], 0, 100)
        .map_err(srv)?;
    let mut cands: Vec<(u64, String)> = vec![];
    for u in &items {
        if let Some(id) = u["id"].as_u64() {
            cands.push((
                id,
                format!(
                    "{} {}",
                    u["firstname"].as_str().unwrap_or(""),
                    u["lastname"].as_str().unwrap_or("")
                )
                .trim()
                .to_string(),
            ));
            cands.extend(u["login"].as_str().map(|l| (id, l.to_string())));
        }
    }
    Ok(resolve("user", w, &cands)?.to_string())
}

// ---- issue filters ----

pub(crate) fn push_filter(q: &mut Q, name: &str, op: &str, vals: &[String]) {
    q.push(("f[]".into(), name.into()));
    q.push((format!("op[{name}]"), op.into()));
    for v in vals {
        q.push((format!("v[{name}][]"), v.clone()));
    }
}

pub(crate) fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && s.chars()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// `2026-01-05` (that day), `>=D`, `<=D`, `D1..D2` (between), `>t-7` / `<t-7` / `t-7` (days ago), today, yesterday, week, month, year, none, any.
fn date_filter(flag: &str, v: &str) -> Result<(String, Vec<String>), Error> {
    let bad = || {
        Error::validation(
            "invalid_date",
            &format!(
                "--{flag} '{v}': expected YYYY-MM-DD, >=D, <=D, D1..D2, >t-N, today, yesterday, week, month, year, none or any"
            ),
        )
    };
    let v = v.trim();
    let simple = match v {
        "today" => Some("t"),
        "yesterday" => Some("ld"),
        "week" => Some("w"),
        "month" => Some("m"),
        "year" => Some("y"),
        "none" => Some("!*"),
        "any" => Some("*"),
        _ => None,
    };
    if let Some(op) = simple {
        return Ok((op.into(), vec![]));
    }
    if let Some((a, b)) = v.split_once("..") {
        return if is_date(a) && is_date(b) {
            Ok(("><".into(), vec![a.into(), b.into()]))
        } else {
            Err(bad())
        };
    }
    for op in [">=", "<="] {
        if let Some(d) = v.strip_prefix(op) {
            return if is_date(d) {
                Ok((op.into(), vec![d.into()]))
            } else {
                Err(bad())
            };
        }
    }
    if is_date(v) {
        return Ok(("=".into(), vec![v.into()]));
    }
    let rel = v.trim_start_matches(['<', '>']);
    if let Some(rest) = rel.strip_prefix('t')
        && let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-')
        && rest[1..].parse::<u32>().is_ok()
    {
        let lead = &v[..v.len() - rel.len()];
        return Ok((format!("{lead}t{sign}"), vec![rest[1..].into()]));
    }
    Err(bad())
}

const SORTABLE: &[&str] = &[
    "id",
    "subject",
    "status",
    "priority",
    "tracker",
    "project",
    "assigned_to",
    "author",
    "category",
    "fixed_version",
    "parent",
    "created_on",
    "updated_on",
    "closed_on",
    "start_date",
    "due_date",
    "done_ratio",
    "estimated_hours",
];

fn check_sort(s: &str) -> Result<(), Error> {
    for part in s.split(',') {
        let (col, dir) = part.split_once(':').unwrap_or((part, "asc"));
        if !SORTABLE.contains(&col) || !["asc", "desc"].contains(&dir) {
            let mut e = Error::validation(
                "invalid_sort",
                &format!("--sort '{part}': unknown column or direction"),
            );
            e.details = json!({"allowed": SORTABLE, "direction": ["asc", "desc"]});
            return Err(e);
        }
    }
    Ok(())
}

fn issue_filters_set(f: &IssueFilter) -> Vec<&'static str> {
    let mut v = vec![];
    for (n, set) in [
        ("status", f.status.is_some()),
        ("tracker", f.tracker.is_some()),
        ("assignee", f.assignee.is_some()),
        ("priority", f.priority.is_some()),
        ("parent", f.parent.is_some()),
        ("created", f.created.is_some()),
        ("updated", f.updated.is_some()),
        ("updated-since", f.updated_since.is_some()),
        ("start", f.start.is_some()),
        ("due", f.due.is_some()),
        ("cf", !f.cf.is_empty()),
        ("sort", f.sort.is_some()),
    ] {
        if set {
            v.push(n);
        }
    }
    v
}

fn saved_query(api: &dyn Api, which: &str) -> Result<Value, Error> {
    let (items, _) = api
        .list("/queries.json", "queries", &[], 0, 1000)
        .map_err(srv)?;
    let cands: Vec<(u64, String)> = items
        .iter()
        .filter_map(|i| Some((i["id"].as_u64()?, i["name"].as_str()?.to_string())))
        .collect();
    let id = resolve("query", which, &cands)?;
    items
        .into_iter()
        .find(|i| i["id"].as_u64() == Some(id))
        .ok_or_else(|| {
            let mut e = Error::new(
                "unknown_ref",
                &format!("no visible saved query with id {id}"),
                5,
                false,
            );
            e.details = json!({"kind": "query", "allowed": alternatives(&cands)});
            e
        })
}

pub fn issue_params(api: &dyn Api, f: &IssueFilter) -> Result<Q, Error> {
    let mut q: Q = vec![];
    if let Some(which) = &f.query {
        let set = issue_filters_set(f);
        if !set.is_empty() {
            return Err(unsupported(&format!(
                "a saved query cannot be combined with --{}: the Server applies the query's own criteria and would discard them",
                set.join(", --")
            )));
        }
        let sq = saved_query(api, which)?;
        q.push(("query_id".into(), sq["id"].to_string()));
        match (sq["project_id"].as_u64(), &f.project) {
            (Some(p), None) => q.push(("project_id".into(), p.to_string())),
            (Some(_), Some(_)) => {
                return Err(unsupported(
                    "this saved query belongs to one project; drop --project",
                ));
            }
            (None, Some(p)) => q.push(("project_id".into(), project_ref(api, p)?)),
            (None, None) => {}
        }
        return Ok(q);
    }
    if let Some(p) = &f.project {
        q.push(("project_id".into(), project_ref(api, p)?));
    }
    // A delta read must see issues that were closed since: closed ones are included unless a status is asked for.
    let default_status = if f.updated_since.is_some() {
        "all"
    } else {
        "open"
    };
    match f.status.as_deref().map(str::trim).unwrap_or(default_status) {
        "open" => push_filter(&mut q, "status_id", "o", &[]),
        "closed" => push_filter(&mut q, "status_id", "c", &[]),
        "all" | "*" => push_filter(&mut q, "status_id", "*", &[]),
        names => {
            let ids = resolve_many(
                api,
                "status",
                "/issue_statuses.json",
                "issue_statuses",
                names,
            )?;
            push_filter(&mut q, "status_id", "=", &ids)
        }
    }
    if let Some(t) = &f.tracker {
        push_filter(
            &mut q,
            "tracker_id",
            "=",
            &resolve_many(api, "tracker", "/trackers.json", "trackers", t)?,
        );
    }
    if let Some(p) = &f.priority {
        push_filter(
            &mut q,
            "priority_id",
            "=",
            &resolve_many(
                api,
                "priority",
                "/enumerations/issue_priorities.json",
                "issue_priorities",
                p,
            )?,
        );
    }
    match f.assignee.as_deref().map(str::trim) {
        None => {}
        Some("@me" | "me") => push_filter(&mut q, "assigned_to_id", "=", &["me".into()]),
        Some("none") => push_filter(&mut q, "assigned_to_id", "!*", &[]),
        Some(w) => push_filter(&mut q, "assigned_to_id", "=", &[user_ref(api, w)?]),
    }
    if let Some(p) = &f.parent {
        let id: u64 = p.trim().trim_start_matches('#').parse().map_err(|_| {
            Error::validation(
                "invalid_parent",
                &format!("--parent '{p}' is not an issue id"),
            )
        })?;
        push_filter(&mut q, "parent_id", "=", &[id.to_string()]);
    }
    for (flag, field, v) in [
        ("created", "created_on", &f.created),
        ("updated", "updated_on", &f.updated),
        ("start", "start_date", &f.start),
        ("due", "due_date", &f.due),
    ] {
        if let Some(v) = v {
            let (op, vals) = date_filter(flag, v)?;
            push_filter(&mut q, field, &op, &vals);
        }
    }
    if let Some(since) = &f.updated_since {
        if f.updated.is_some() {
            return Err(Error::validation(
                "conflicting_filters",
                "--updated-since and --updated both filter updated_on: use one",
            ));
        }
        push_filter(
            &mut q,
            "updated_on",
            ">=",
            &[crate::delta::format_ts(crate::delta::parse_ts(since)?)],
        );
        if f.sort.is_none() {
            q.push(("sort".into(), "updated_on".into()));
        }
    }
    if !f.cf.is_empty() {
        let known = api.get("/custom_fields.json", &[]).map_err(|e| match e {
            rm::Err::Http(403 | 404, _) => unsupported("custom field filters cannot be verified: the Server only lets administrators read /custom_fields.json, and Redmine silently ignores unknown filters"),
            e => srv(e),
        })?;
        let ids: Vec<u64> = known["custom_fields"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c["id"].as_u64()).collect())
            .unwrap_or_default();
        for c in &f.cf {
            let (id, v) = c.split_once('=').ok_or_else(|| {
                Error::validation("invalid_cf", &format!("--cf '{c}': expected ID=VALUE"))
            })?;
            let id: u64 = id.trim().parse().map_err(|_| {
                Error::validation(
                    "invalid_cf",
                    &format!("--cf '{c}': custom field id must be a number"),
                )
            })?;
            if !ids.contains(&id) {
                let mut e = Error::new("unknown_ref", &format!("no custom field {id}"), 5, false);
                e.details = json!({"allowed": ids});
                return Err(e);
            }
            push_filter(&mut q, &format!("cf_{id}"), "=", &[v.to_string()]);
        }
    }
    if let Some(s) = &f.sort {
        check_sort(s)?;
        q.push(("sort".into(), s.clone()));
    }
    Ok(q)
}

// ---- issue detail sections ----

pub const SECTIONS: &[&str] = &[
    "description",
    "custom_fields",
    "notes",
    "journals",
    "relations",
    "attachments",
    "children",
    "allowed_statuses",
];
const FETCHED: &[&str] = &[
    "notes",
    "journals",
    "relations",
    "attachments",
    "children",
    "allowed_statuses",
];

pub fn check_sections(sections: &[String], last: Option<usize>) -> Result<(), Error> {
    for s in sections {
        if !SECTIONS.contains(&s.as_str()) {
            let mut e = Error::validation("invalid_section", &format!("unknown section '{s}'"));
            e.details = json!({"allowed": SECTIONS});
            return Err(e);
        }
    }
    if let Some(n) = last {
        if n == 0 {
            return Err(Error::validation(
                "invalid_last",
                "--last must be at least 1",
            ));
        }
        if !sections.iter().any(|s| s == "notes" || s == "journals") {
            return Err(Error::validation(
                "last_without_section",
                "--last applies to --section notes or journals",
            ));
        }
    }
    Ok(())
}

fn include_for(sections: &[String]) -> String {
    let mut inc: Vec<&str> = vec![];
    for s in sections {
        let i = if s == "notes" || s == "journals" {
            "journals"
        } else {
            s.as_str()
        };
        if FETCHED.contains(&s.as_str()) && !inc.contains(&i) {
            inc.push(i);
        }
    }
    inc.join(",")
}

pub(crate) fn journal_row(j: &Value, details: bool) -> Value {
    let mut o = json!({"id": j["id"], "user": {"id": j["user"]["id"], "name": j["user"]["name"]}, "created_on": j["created_on"], "notes": j["notes"], "private_notes": j["private_notes"].as_bool().unwrap_or(false)});
    if details {
        o["details"] = j["details"].clone();
    }
    o
}

pub(crate) fn count(total: usize, returned: usize) -> Value {
    json!({"total": total, "returned": returned, "complete": returned == total, "omitted": total - returned})
}

/// Turns the raw issue into the detail object: base fields, plus only the requested sections, with completeness per section.
fn detail(issue: &Value, sections: &[String], last: Option<usize>) -> Result<Value, Error> {
    let mut out = Map::new();
    for (k, v) in issue.as_object().cloned().unwrap_or_default() {
        if ![
            "journals",
            "relations",
            "attachments",
            "children",
            "allowed_statuses",
        ]
        .contains(&k.as_str())
        {
            out.insert(k, v);
        }
    }
    let mut meta = Map::new();
    let empty = vec![];
    let arr = |k: &str| issue[k].as_array().unwrap_or(&empty).clone();
    let has = |s: &str| sections.iter().any(|x| x == s);
    for s in ["notes", "journals"] {
        if !has(s) {
            continue;
        }
        let mut all: Vec<Value> = arr("journals")
            .into_iter()
            .filter(|j| s == "journals" || j["notes"].as_str().is_some_and(|n| !n.is_empty()))
            .collect();
        // The Server's journal order follows the caller's preference: fix it by (created_on, id) so --last means newest.
        all.sort_by(|a, b| {
            (a["created_on"].as_str(), a["id"].as_i64())
                .cmp(&(b["created_on"].as_str(), b["id"].as_i64()))
        });
        let total = all.len();
        let from = last.map_or(0, |n| total.saturating_sub(n));
        let rows: Vec<Value> = all[from..]
            .iter()
            .map(|j| journal_row(j, s == "journals"))
            .collect();
        meta.insert(s.into(), count(total, rows.len()));
        out.insert(s.into(), Value::Array(rows));
    }
    if has("relations") {
        let rows: Vec<Value> = arr("relations").iter().map(|r| json!({"id": r["id"], "issue_id": r["issue_id"], "issue_to_id": r["issue_to_id"], "relation_type": r["relation_type"], "delay": r["delay"]})).collect();
        meta.insert("relations".into(), count(rows.len(), rows.len()));
        out.insert("relations".into(), Value::Array(rows));
    }
    if has("attachments") {
        let rows: Vec<Value> = arr("attachments")
            .iter()
            .map(|a| json!({"id": a["id"], "filename": a["filename"], "filesize": a["filesize"], "content_type": a["content_type"], "description": a["description"], "created_on": a["created_on"], "author": {"id": a["author"]["id"], "name": a["author"]["name"]}}))
            .collect();
        meta.insert("attachments".into(), count(rows.len(), rows.len()));
        out.insert("attachments".into(), Value::Array(rows));
    }
    if has("children") {
        let rows = arr("children");
        meta.insert("children".into(), count(rows.len(), rows.len()));
        out.insert("children".into(), Value::Array(rows));
    }
    if has("allowed_statuses") {
        if issue.get("allowed_statuses").is_none() {
            return Err(unsupported(
                "this Server does not return allowed_statuses for an issue (needs Redmine 5.0 or newer)",
            ));
        }
        let rows = arr("allowed_statuses");
        meta.insert("allowed_statuses".into(), count(rows.len(), rows.len()));
        out.insert("allowed_statuses".into(), Value::Array(rows));
    }
    if !meta.is_empty() {
        out.insert("sections".into(), Value::Object(meta));
    }
    if let Some(Value::Array(cf)) = out.get_mut("custom_fields") {
        compact_custom_fields(cf);
        if cf.is_empty() {
            out.remove("custom_fields");
        }
    }
    Ok(scrub(&Value::Object(out)))
}

/// Tokens: a custom field with no value says nothing, and `multiple` is recoverable from the shape of `value` (an array).
fn compact_custom_fields(cf: &mut Vec<Value>) {
    cf.retain(|f| match &f["value"] {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    });
    for f in cf.iter_mut() {
        if let Some(o) = f.as_object_mut() {
            o.remove("multiple");
        }
    }
}

// ---- operations ----

fn listing(api: &dyn Api, path: &str, key: &str, q: &Q, page: Paging) -> Out {
    let (items, total) = api
        .list(path, key, &refs(q), page.offset, page.limit)
        .map_err(srv)?;
    Ok((scrub(&Value::Array(items)), Some(total)))
}

fn plain(api: &dyn Api, path: &str, key: &str, q: &[(&str, String)]) -> Out {
    let v = api.get(path, q).map_err(srv)?;
    Ok((scrub(&v[key]), None))
}

fn one(api: &dyn Api, path: &str, key: &str) -> Out {
    let v = api.get(path, &[]).map_err(srv)?;
    if v[key].is_null() {
        return Err(Error::new(
            "bad_response",
            &format!("response has no '{key}'"),
            12,
            false,
        ));
    }
    Ok((scrub(&v[key]), None))
}

const SEARCH_TYPES: &[&str] = &[
    "issues",
    "news",
    "documents",
    "changesets",
    "wiki_pages",
    "messages",
    "projects",
];

fn search(api: &dyn Api, a: &SearchArgs, page: Paging) -> Out {
    if a.q.trim().is_empty() {
        return Err(Error::validation("empty_query", "search text is empty"));
    }
    let mut q: Q = vec![("q".into(), a.q.clone())];
    for t in &a.types {
        if !SEARCH_TYPES.contains(&t.as_str()) {
            let mut e = Error::validation("invalid_type", &format!("unknown search type '{t}'"));
            e.details = json!({"allowed": SEARCH_TYPES});
            return Err(e);
        }
        q.push((t.clone(), "1".into()));
    }
    if a.open_issues {
        q.push(("open_issues".into(), "1".into()));
    }
    if a.titles_only {
        q.push(("titles_only".into(), "1".into()));
    }
    let path = match &a.project {
        Some(p) => format!("/projects/{}/search.json", project_ref(api, p)?),
        None => "/search.json".into(),
    };
    listing(api, &path, "results", &q, page)
}

fn user_status(s: &str) -> Result<&'static str, Error> {
    match s {
        "active" | "1" => Ok("1"),
        "registered" | "2" => Ok("2"),
        "locked" | "3" => Ok("3"),
        _ => Err(Error::validation(
            "invalid_status",
            &format!("unknown user status '{s}'"),
        )),
    }
}

pub fn execute(api: &dyn Api, req: &Request) -> Out {
    match req {
        Request::ProjectList { page } => listing(api, "/projects.json", "projects", &vec![], *page),
        Request::ProjectGet { project } => one(
            api,
            &format!("/projects/{}.json", project_ref(api, project)?),
            "project",
        ),
        Request::UserList { name, status, page } => {
            let mut q: Q = vec![];
            if let Some(n) = name {
                q.push(("name".into(), n.clone()));
            }
            if let Some(s) = status {
                q.push(("status".into(), user_status(s)?.into()));
            }
            listing(api, "/users.json", "users", &q, *page)
        }
        Request::UserGet { user } => {
            let path = if matches!(user.trim(), "@me" | "me") {
                "/users/current.json".to_string()
            } else {
                format!("/users/{}.json", user_ref(api, user)?)
            };
            one(api, &path, "user")
        }
        Request::StatusList => plain(api, "/issue_statuses.json", "issue_statuses", &[]),
        Request::TrackerList => plain(api, "/trackers.json", "trackers", &[]),
        Request::PriorityList => plain(
            api,
            "/enumerations/issue_priorities.json",
            "issue_priorities",
            &[],
        ),
        Request::FieldList => match api.get("/custom_fields.json", &[]) {
            Ok(v) => Ok((scrub(&v["custom_fields"]), None)),
            Err(rm::Err::Http(403, _)) => Err(unsupported(
                "custom fields are only readable by Redmine administrators on this Server",
            )),
            Err(e) => Err(srv(e)),
        },
        Request::IssueAllowedStatuses { id } => {
            let v = api
                .get(
                    &format!("/issues/{id}.json"),
                    &[("include", "allowed_statuses".into())],
                )
                .map_err(srv)?;
            match v["issue"].get("allowed_statuses") {
                Some(a) => Ok((scrub(a), None)),
                None => Err(unsupported(
                    "this Server does not return allowed_statuses for an issue (needs Redmine 5.0 or newer)",
                )),
            }
        }
        Request::IssueList { filter, page } => {
            let q = issue_params(api, filter)?;
            listing(api, "/issues.json", "issues", &q, *page)
        }
        Request::IssueGet { id, sections, last } => {
            check_sections(sections, *last)?;
            let inc = include_for(sections);
            let q: Vec<(&str, String)> = if inc.is_empty() {
                vec![]
            } else {
                vec![("include", inc)]
            };
            let v = api.get(&format!("/issues/{id}.json"), &q).map_err(srv)?;
            if v["issue"].is_null() {
                return Err(Error::new(
                    "bad_response",
                    "response has no 'issue'",
                    12,
                    false,
                ));
            }
            Ok((detail(&v["issue"], sections, *last)?, None))
        }
        Request::IssueNoteList { id, last } => {
            check_sections(&["notes".into()], *last)?;
            let v = api
                .get(
                    &format!("/issues/{id}.json"),
                    &[("include", "journals".into())],
                )
                .map_err(srv)?;
            if v["issue"].is_null() {
                return Err(Error::new(
                    "bad_response",
                    "response has no 'issue'",
                    12,
                    false,
                ));
            }
            let d = detail(&v["issue"], &["notes".into()], *last)?;
            Ok((d["notes"].clone(), None))
        }
        Request::ContextIssue { id, opts } => {
            crate::ctxread::validate(opts)?;
            let v = api
                .get(
                    &format!("/issues/{id}.json"),
                    &[("include", "journals,relations,children,attachments".into())],
                )
                .map_err(srv)?;
            if v["issue"].is_null() {
                return Err(Error::new(
                    "bad_response",
                    "response has no 'issue'",
                    12,
                    false,
                ));
            }
            Ok((crate::ctxread::build(&v["issue"], opts)?, None))
        }
        Request::IssueChanges {
            id,
            since,
            after_journal,
            limit,
        } => crate::delta::changes(api, *id, since.as_deref(), *after_journal, *limit),
        Request::IssueRelationList { id } => {
            let v = api
                .get(&format!("/issues/{id}/relations.json"), &[])
                .map_err(srv)?;
            let rows: Vec<Value> = v["relations"].as_array().map(|a| a.iter().map(|r| json!({"id": r["id"], "issue_id": r["issue_id"], "issue_to_id": r["issue_to_id"], "relation_type": r["relation_type"], "delay": r["delay"]})).collect()).unwrap_or_default();
            Ok((scrub(&Value::Array(rows)), None))
        }
        r if r.is_resource_read() => crate::resources::read(api, r),
        Request::IssueSearch(a) => {
            let a = SearchArgs {
                types: vec!["issues".into()],
                ..a.clone()
            };
            search(
                api,
                &a,
                a.page.unwrap_or(Paging {
                    offset: 0,
                    limit: 25,
                }),
            )
        }
        Request::SearchAll(a) => search(
            api,
            a,
            a.page.unwrap_or(Paging {
                offset: 0,
                limit: 25,
            }),
        ),
        Request::QueryList { page } => listing(api, "/queries.json", "queries", &vec![], *page),
        Request::QueryGet { query } => Ok((scrub(&saved_query(api, query)?), None)),
        _ => Err(Error::new("internal", "not a read operation", 1, false)),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn empty_custom_fields_and_the_multiple_flag_are_not_printed() {
        let issue = json!({"id": 1, "custom_fields": [
            {"id": 98, "name": "MR", "multiple": true, "value": []},
            {"id": 7, "name": "Env", "multiple": true, "value": ["a", "b"]},
            {"id": 8, "name": "Ref", "value": ""},
            {"id": 9, "name": "Ver", "value": "1.2"}]});
        let d = detail(&issue, &[], None).unwrap();
        assert_eq!(
            d["custom_fields"],
            json!([{"id": 7, "name": "Env", "value": ["a", "b"]}, {"id": 9, "name": "Ver", "value": "1.2"}])
        );
        let none = detail(
            &json!({"id": 1, "custom_fields": [{"id": 98, "multiple": true, "value": []}]}),
            &[],
            None,
        )
        .unwrap();
        assert!(none.get("custom_fields").is_none());
    }
    use super::*;
    use std::cell::RefCell;

    type Call = (String, Vec<(String, String)>);
    #[derive(Default)]
    struct Fake {
        routes: Vec<(String, Value)>,
        calls: RefCell<Vec<Call>>,
    }
    impl Fake {
        fn with(mut self, p: &str, v: Value) -> Self {
            self.routes.push((p.into(), v));
            self
        }
        fn route(&self, p: &str, q: &[(&str, String)]) -> Result<Value, rm::Err> {
            self.calls.borrow_mut().push((
                p.into(),
                q.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            ));
            self.routes
                .iter()
                .find(|(r, _)| r == p)
                .map(|(_, v)| v.clone())
                .ok_or(rm::Err::Http(404, String::new()))
        }
        fn last(&self) -> Call {
            self.calls.borrow().last().unwrap().clone()
        }
    }
    impl Api for Fake {
        fn get(&self, p: &str, q: &[(&str, String)]) -> Result<Value, rm::Err> {
            self.route(p, q)
        }
        fn list(
            &self,
            p: &str,
            key: &str,
            q: &[(&str, String)],
            offset: usize,
            limit: usize,
        ) -> Result<(Vec<Value>, usize), rm::Err> {
            let mut qq = q.to_vec();
            qq.push(("offset", offset.to_string()));
            qq.push(("limit", limit.to_string()));
            let v = self.route(p, &qq)?;
            Ok((
                v[key].as_array().cloned().unwrap_or_default(),
                v["total_count"].as_u64().unwrap_or(0) as usize,
            ))
        }
    }
    fn has(q: &Q, k: &str, v: &str) -> bool {
        q.iter().any(|(a, b)| a == k && b == v)
    }
    fn statuses() -> Value {
        json!({"issue_statuses": [{"id": 1, "name": "New"}, {"id": 2, "name": "In Progress"}, {"id": 3, "name": "In Review"}, {"id": 5, "name": "Closed"}]})
    }
    fn page() -> Paging {
        Paging {
            offset: 0,
            limit: 25,
        }
    }

    #[test]
    fn resolve_numbers_exact_names_and_ambiguity() {
        let c = vec![
            (1, "Bug".to_string()),
            (2, "Bug report".to_string()),
            (3, "Task".to_string()),
        ];
        assert_eq!(resolve("tracker", "7", &c).unwrap(), 7);
        assert_eq!(
            resolve("tracker", "bug", &c).unwrap(),
            1,
            "exact beats partial, case-insensitive"
        );
        let e = resolve("tracker", "Bu", &c).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_ref", 6));
        assert_eq!(e.details["alternatives"].as_array().unwrap().len(), 2);
        let e = resolve("tracker", "Zzz", &c).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("unknown_ref", 5));
        let dup = vec![(1, "Same".to_string()), (2, "Same".to_string())];
        assert_eq!(resolve("project", "same", &dup).unwrap_err().exit_code(), 6);
        let alias = vec![(1, "Ann Lee".to_string()), (1, "alee".to_string())];
        assert_eq!(
            resolve("user", "alee", &alias).unwrap(),
            1,
            "one id under two names is not ambiguous"
        );
    }

    #[test]
    fn default_issue_list_is_open_and_explicit() {
        let api = Fake::default();
        let q = issue_params(&api, &IssueFilter::default()).unwrap();
        assert!(has(&q, "f[]", "status_id") && has(&q, "op[status_id]", "o"));
        assert!(
            !q.iter().any(|(k, _)| k == "status_id"),
            "short params are ignored once f[] is present"
        );
    }

    #[test]
    fn filters_become_f_op_v_triples() {
        let api = Fake::default()
            .with("/issue_statuses.json", statuses())
            .with(
                "/trackers.json",
                json!({"trackers": [{"id": 1, "name": "Bug"}]}),
            );
        let f = IssueFilter {
            project: Some("development".into()),
            status: Some("new, in progress".into()),
            tracker: Some("bug".into()),
            assignee: Some("@me".into()),
            parent: Some("#9".into()),
            updated: Some(">=2026-01-02".into()),
            created: Some("2026-01-01..2026-02-01".into()),
            due: Some(">t-7".into()),
            sort: Some("updated_on:desc".into()),
            ..Default::default()
        };
        let q = issue_params(&api, &f).unwrap();
        assert!(has(&q, "project_id", "development"));
        assert!(
            has(&q, "op[status_id]", "=")
                && has(&q, "v[status_id][]", "1")
                && has(&q, "v[status_id][]", "2")
        );
        assert!(
            has(&q, "v[tracker_id][]", "1")
                && has(&q, "v[assigned_to_id][]", "me")
                && has(&q, "v[parent_id][]", "9")
        );
        assert!(has(&q, "op[updated_on]", ">=") && has(&q, "v[updated_on][]", "2026-01-02"));
        assert!(has(&q, "op[created_on]", "><") && has(&q, "v[created_on][]", "2026-02-01"));
        assert!(has(&q, "op[due_date]", ">t-") && has(&q, "v[due_date][]", "7"));
        assert!(has(&q, "sort", "updated_on:desc"));
    }

    #[test]
    fn status_keywords_and_unknown_status() {
        let api = Fake::default().with("/issue_statuses.json", statuses());
        for (s, op) in [("closed", "c"), ("all", "*"), ("open", "o")] {
            let q = issue_params(
                &api,
                &IssueFilter {
                    status: Some(s.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(has(&q, "op[status_id]", op), "{s}");
        }
        let e = issue_params(
            &api,
            &IssueFilter {
                status: Some("In".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_ref", 6));
        assert_eq!(e.details["alternatives"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn bad_dates_sorts_and_parents_are_validation_errors() {
        let api = Fake::default();
        for f in [
            IssueFilter {
                updated: Some("yesterdayish".into()),
                ..Default::default()
            },
            IssueFilter {
                created: Some("2026-1-1".into()),
                ..Default::default()
            },
            IssueFilter {
                sort: Some("nope:desc".into()),
                ..Default::default()
            },
            IssueFilter {
                sort: Some("id:sideways".into()),
                ..Default::default()
            },
            IssueFilter {
                parent: Some("abc".into()),
                ..Default::default()
            },
        ] {
            assert_eq!(issue_params(&api, &f).unwrap_err().exit_code(), 2, "{f:?}");
        }
    }

    #[test]
    fn custom_field_filter_needs_verification_else_capability_error() {
        let f = IssueFilter {
            cf: vec!["3=ACME".into()],
            ..Default::default()
        };
        let denied = Fake::default();
        let e = issue_params(&denied, &f).unwrap_err();
        assert_eq!(
            e.exit_code(),
            10,
            "404 or 403 alike must not be treated as 'filter fine'"
        );
        let api =
            Fake::default().with("/custom_fields.json", json!({"custom_fields": [{"id": 3}]}));
        assert!(has(&issue_params(&api, &f).unwrap(), "v[cf_3][]", "ACME"));
        let e = issue_params(
            &api,
            &IssueFilter {
                cf: vec!["4=x".into()],
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(e.exit_code(), 5);
    }

    #[test]
    fn saved_query_runs_only_alone() {
        let api = Fake::default().with("/queries.json", json!({"queries": [{"id": 7, "name": "My bugs"}, {"id": 8, "name": "Proj q", "project_id": 4}], "total_count": 2}));
        let q = issue_params(
            &api,
            &IssueFilter {
                query: Some("my bugs".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            q,
            vec![("query_id".to_string(), "7".to_string())],
            "no f[] and no status default beside query_id"
        );
        let q = issue_params(
            &api,
            &IssueFilter {
                query: Some("8".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(has(&q, "project_id", "4"));
        let e = issue_params(
            &api,
            &IssueFilter {
                query: Some("7".into()),
                status: Some("closed".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.exit_code()),
            ("unsupported_capability", 10)
        );
        assert!(e.message.contains("status"));
        let e = issue_params(
            &api,
            &IssueFilter {
                query: Some("8".into()),
                project: Some("x".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(e.exit_code(), 10);
    }

    #[test]
    fn list_returns_server_total_and_window() {
        let api = Fake::default().with(
            "/issues.json",
            json!({"issues": [{"id": 101}], "total_count": 300}),
        );
        let (v, total) = execute(
            &api,
            &Request::IssueList {
                filter: IssueFilter::default(),
                page: Paging {
                    offset: 100,
                    limit: 1,
                },
            },
        )
        .unwrap();
        assert_eq!((v.as_array().unwrap().len(), total), (1, Some(300)));
        let (_, q) = api.last();
        assert!(
            q.contains(&("offset".into(), "100".into()))
                && q.contains(&("limit".into(), "1".into()))
        );
    }

    fn issue() -> Value {
        let j = |id, n: &str| json!({"id": id, "user": {"id": 1, "name": "A"}, "created_on": "t", "notes": n, "details": [{"x": 1}]});
        json!({"id": 5, "subject": "s", "description": "d\u{1b}[31m", "journals": [j(1, "one"), j(2, ""), j(3, "three"), j(4, "four")],
               "relations": [{"id": 9, "issue_id": 5, "issue_to_id": 6, "relation_type": "blocks"}], "attachments": [], "children": [{"id": 7, "subject": "c"}], "allowed_statuses": [{"id": 2, "name": "X"}]})
    }

    #[test]
    fn detail_without_sections_has_no_associations_and_scrubs() {
        let d = detail(&issue(), &[], None).unwrap();
        for k in [
            "notes",
            "journals",
            "relations",
            "attachments",
            "children",
            "allowed_statuses",
            "sections",
        ] {
            assert!(d.get(k).is_none(), "{k} must not appear unrequested");
        }
        assert_eq!(d["description"], "d[31m");
    }

    #[test]
    fn notes_last_n_newest_with_completeness() {
        let d = detail(&issue(), &["notes".into()], Some(2)).unwrap();
        let ids: Vec<u64> = d["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_u64().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec![3, 4],
            "the empty-notes journal is not a note; newest two, oldest first"
        );
        assert!(d["notes"][0].get("details").is_none());
        assert_eq!(
            d["sections"]["notes"],
            json!({"total": 3, "returned": 2, "complete": false, "omitted": 1})
        );
        let all = detail(&issue(), &["notes".into()], None).unwrap();
        assert_eq!(all["sections"]["notes"]["complete"], true);
        let j = detail(&issue(), &["journals".into()], None).unwrap();
        assert_eq!(j["journals"].as_array().unwrap().len(), 4);
        assert!(j["journals"][1].get("details").is_some());
    }

    #[test]
    fn last_n_is_chronological_whatever_order_the_server_used() {
        let j = |id: u64, t: &str| json!({"id": id, "created_on": t, "notes": format!("n{id}"), "details": []});
        let iss = json!({"id": 5, "journals": [j(3, "2026-01-03T00:00:00Z"), j(2, "2026-01-02T00:00:00Z"), j(1, "2026-01-01T00:00:00Z")]});
        let d = detail(&iss, &["notes".into()], Some(2)).unwrap();
        let ids: Vec<u64> = d["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_u64().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec![2, 3],
            "newest two, oldest first, even for a reverse-ordered Server"
        );
    }

    #[test]
    fn other_sections_and_missing_allowed_statuses() {
        let secs: Vec<String> = ["relations", "attachments", "children", "allowed_statuses"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let d = detail(&issue(), &secs, None).unwrap();
        assert_eq!(d["relations"][0]["relation_type"], "blocks");
        assert_eq!(d["children"][0]["id"], 7);
        assert_eq!(d["sections"]["attachments"]["total"], 0);
        let mut old = issue();
        old.as_object_mut().unwrap().remove("allowed_statuses");
        assert_eq!(
            detail(&old, &["allowed_statuses".into()], None)
                .unwrap_err()
                .exit_code(),
            10
        );
    }

    #[test]
    fn section_validation() {
        assert_eq!(
            check_sections(&["bogus".into()], None).unwrap_err().code,
            "invalid_section"
        );
        assert_eq!(
            check_sections(&[], Some(3)).unwrap_err().code,
            "last_without_section"
        );
        assert_eq!(
            check_sections(&["notes".into()], Some(0)).unwrap_err().code,
            "invalid_last"
        );
        assert!(check_sections(&["notes".into(), "description".into()], Some(3)).is_ok());
    }

    #[test]
    fn issue_get_fetches_only_requested_includes() {
        let api = Fake::default().with("/issues/5.json", json!({"issue": issue()}));
        execute(
            &api,
            &Request::IssueGet {
                id: 5,
                sections: vec![],
                last: None,
            },
        )
        .unwrap();
        assert!(api.last().1.is_empty(), "bare issue by default");
        execute(
            &api,
            &Request::IssueGet {
                id: 5,
                sections: vec!["notes".into(), "journals".into(), "relations".into()],
                last: None,
            },
        )
        .unwrap();
        assert_eq!(
            api.last().1,
            vec![("include".to_string(), "journals,relations".to_string())]
        );
    }

    #[test]
    fn search_shapes() {
        let api = Fake::default()
            .with(
                "/search.json",
                json!({"results": [{"id": 1}], "total_count": 40}),
            )
            .with(
                "/projects/alpha/search.json",
                json!({"results": [], "total_count": 0}),
            );
        let a = SearchArgs {
            q: "printer".into(),
            types: vec!["wiki_pages".into()],
            open_issues: true,
            ..Default::default()
        };
        let (_, t) = execute(&api, &Request::SearchAll(a.clone())).unwrap();
        assert_eq!(t, Some(40));
        let (p, q) = api.last();
        assert_eq!(p, "/search.json");
        assert!(
            q.contains(&("q".into(), "printer".into()))
                && q.contains(&("wiki_pages".into(), "1".into()))
                && q.contains(&("open_issues".into(), "1".into()))
        );
        execute(
            &api,
            &Request::IssueSearch(SearchArgs {
                q: "x".into(),
                project: Some("alpha".into()),
                ..Default::default()
            }),
        )
        .unwrap();
        let (p, q) = api.last();
        assert_eq!(p, "/projects/alpha/search.json");
        assert!(q.contains(&("issues".into(), "1".into())));
        assert_eq!(
            execute(
                &api,
                &Request::SearchAll(SearchArgs {
                    q: "x".into(),
                    types: vec!["bogus".into()],
                    ..Default::default()
                })
            )
            .unwrap_err()
            .code,
            "invalid_type"
        );
        assert_eq!(
            execute(
                &api,
                &Request::SearchAll(SearchArgs {
                    q: " ".into(),
                    ..Default::default()
                })
            )
            .unwrap_err()
            .code,
            "empty_query"
        );
    }

    #[test]
    fn project_by_name_is_resolved_with_ambiguity() {
        let api = Fake::default().with("/projects.json", json!({"projects": [{"id": 1, "name": "Alpha Sales", "identifier": "a-s"}, {"id": 2, "name": "Alpha Support", "identifier": "a-sup"}], "total_count": 2}));
        assert_eq!(
            project_ref(&api, "alpha-x").unwrap(),
            "alpha-x",
            "identifier passes through"
        );
        assert_eq!(project_ref(&api, "Alpha Sales").unwrap(), "1");
        let e = project_ref(&api, "Alpha S").unwrap_err();
        assert_eq!(e.exit_code(), 6);
        assert_eq!(e.details["alternatives"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn denied_field_list_is_a_capability_error_and_allowed_statuses_op() {
        let api = Fake::default();
        let _ = api;
        struct Deny;
        impl Api for Deny {
            fn get(&self, _: &str, _: &[(&str, String)]) -> Result<Value, rm::Err> {
                Err(rm::Err::Http(403, String::new()))
            }
            fn list(
                &self,
                _: &str,
                _: &str,
                _: &[(&str, String)],
                _: usize,
                _: usize,
            ) -> Result<(Vec<Value>, usize), rm::Err> {
                Err(rm::Err::Http(403, String::new()))
            }
        }
        assert_eq!(
            execute(&Deny, &Request::FieldList).unwrap_err().exit_code(),
            10
        );
        assert_eq!(
            execute(&Deny, &Request::ProjectList { page: page() })
                .unwrap_err()
                .exit_code(),
            4
        );
        let ok = Fake::default().with("/issues/5.json", json!({"issue": issue()}));
        assert_eq!(
            execute(&ok, &Request::IssueAllowedStatuses { id: 5 })
                .unwrap()
                .0[0]["name"],
            "X"
        );
    }

    #[test]
    fn note_list_returns_newest_notes_with_privacy_and_asks_only_for_journals() {
        let api = Fake::default().with("/issues/5.json", json!({"issue": issue()}));
        let (v, total) = execute(
            &api,
            &Request::IssueNoteList {
                id: 5,
                last: Some(2),
            },
        )
        .unwrap();
        assert_eq!(total, None);
        let ids: Vec<u64> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, vec![3, 4]);
        assert_eq!(v[0]["private_notes"], false);
        assert!(v[0].get("details").is_none());
        assert_eq!(
            api.last().1,
            vec![("include".to_string(), "journals".to_string())]
        );
        let (all, _) = execute(&api, &Request::IssueNoteList { id: 5, last: None }).unwrap();
        assert_eq!(all.as_array().unwrap().len(), 3);
        assert_eq!(
            execute(
                &api,
                &Request::IssueNoteList {
                    id: 5,
                    last: Some(0)
                }
            )
            .unwrap_err()
            .code,
            "invalid_last"
        );
    }

    #[test]
    fn relation_list_keeps_relation_ids_apart_from_issue_ids() {
        let api = Fake::default().with("/issues/5/relations.json", json!({"relations": [{"id": 31, "issue_id": 5, "issue_to_id": 6, "relation_type": "precedes", "delay": 2}]}));
        let (v, _) = execute(&api, &Request::IssueRelationList { id: 5 }).unwrap();
        assert_eq!(
            v[0],
            json!({"id": 31, "issue_id": 5, "issue_to_id": 6, "relation_type": "precedes", "delay": 2})
        );
        assert!(
            Request::IssueRelationList { id: 5 }.is_read()
                && Request::IssueNoteList { id: 5, last: None }.is_read()
        );
        assert!(!Request::IssueRelationRemove { relation_id: 1 }.is_read());
    }
}
