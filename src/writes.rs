//! Core write operations (P0-5): issue create/update/delete, notes, relations.
//! Pure over the `WriteApi` seam (the Server client in production, a fake in tests); no printing, no Ratatui.
//! A write counts as done only when the reloaded Server copy shows it: `verified` is true, false or "unknown", never assumed.
use crate::ops::{Error, IssueWrite, Request};
use crate::reads::Api;
use crate::rm::{self, Client};
use serde_json::{Value, json};

pub trait WriteApi: Api {
    fn post(&self, path: &str, body: Value) -> Result<Value, rm::Err>;
    fn put(&self, path: &str, body: Value) -> Result<Value, rm::Err>;
    fn delete(&self, path: &str) -> Result<Value, rm::Err>;
    /// Uploads a local file; the answer carries `upload.id` and `upload.token`.
    fn upload(
        &self,
        _filename: &str,
        _content_type: Option<&str>,
        _file: &std::path::Path,
    ) -> Result<Value, rm::Err> {
        Err(rm::Err::Net("uploads are not available here".into()))
    }
}

impl WriteApi for Client {
    fn upload(
        &self,
        filename: &str,
        content_type: Option<&str>,
        file: &std::path::Path,
    ) -> Result<Value, rm::Err> {
        Client::upload(self, filename, content_type, file)
    }
    fn post(&self, path: &str, body: Value) -> Result<Value, rm::Err> {
        Client::post(self, path, body)
    }
    fn put(&self, path: &str, body: Value) -> Result<Value, rm::Err> {
        Client::put(self, path, body)
    }
    fn delete(&self, path: &str) -> Result<Value, rm::Err> {
        Client::delete(self, path)
    }
}

/// The one request a write would send, after names are resolved and the workflow is checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub method: &'static str,
    pub path: String,
    pub body: Value,
    pub changed: Vec<String>,
    /// What the write changes, when the plan could read it (a role update's before and after); shown by dry-run.
    pub preview: Option<Value>,
}

/// Create and update read the Server to resolve names and check the workflow; every other write plans offline.
pub fn plan_reads(req: &Request) -> bool {
    matches!(req, Request::IssueCreate(_) | Request::IssueUpdate { .. })
}

/// Stands in for the Server when a plan needs no reads.
pub struct Offline;
impl Api for Offline {
    fn get(&self, _: &str, _: &[(&str, String)]) -> Result<Value, rm::Err> {
        Err(rm::Err::Net("offline plan".into()))
    }
    fn list(
        &self,
        _: &str,
        _: &str,
        _: &[(&str, String)],
        _: usize,
        _: usize,
    ) -> Result<(Vec<Value>, usize), rm::Err> {
        Err(rm::Err::Net("offline plan".into()))
    }
}

/// Validation that needs no Server: runs before any connection is opened.
pub fn precheck(req: &Request) -> Result<(), Error> {
    match req {
        Request::IssueCreate(w) => {
            for (name, v) in [("project", &w.project), ("subject", &w.subject)] {
                if v.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    let mut e =
                        Error::validation("missing_field", &format!("issue create needs --{name}"));
                    e.details = json!({"field": name});
                    return Err(e);
                }
            }
            check_values(w)
        }
        Request::IssueUpdate { w, .. } => {
            check_values(w)?;
            if fields(w).is_empty() {
                return Err(Error::validation(
                    "no_changes",
                    "nothing to update: pass at least one field",
                ));
            }
            Ok(())
        }
        Request::IssueNoteAdd { text, .. } if text.trim().is_empty() => {
            Err(Error::validation("empty_note", "note text is empty"))
        }
        Request::IssueRelationAdd {
            id,
            target,
            kind,
            delay,
        } => {
            if !RELATION_TYPES.contains(&kind.as_str()) {
                let mut e = Error::validation(
                    "invalid_relation_type",
                    &format!("unknown relation type '{kind}'"),
                );
                e.details = json!({"allowed": RELATION_TYPES});
                return Err(e);
            }
            if delay.is_some() && !matches!(kind.as_str(), "precedes" | "follows") {
                return Err(Error::validation(
                    "delay_not_allowed",
                    "--delay applies only to precedes and follows",
                ));
            }
            if id == target {
                return Err(Error::validation(
                    "self_relation",
                    "an issue cannot be related to itself",
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub const RELATION_TYPES: &[&str] = &[
    "relates",
    "duplicates",
    "duplicated",
    "blocks",
    "blocked",
    "precedes",
    "follows",
    "copied_to",
    "copied_from",
];

/// Supplied fields in canonical order: (user-facing name, request key).
const FIELDS: &[(&str, &str)] = &[
    ("project", "project_id"),
    ("tracker", "tracker_id"),
    ("subject", "subject"),
    ("description", "description"),
    ("status", "status_id"),
    ("priority", "priority_id"),
    ("assignee", "assigned_to_id"),
    ("category", "category_id"),
    ("version", "fixed_version_id"),
    ("parent", "parent_issue_id"),
    ("start", "start_date"),
    ("due", "due_date"),
    ("estimated_hours", "estimated_hours"),
    ("done_ratio", "done_ratio"),
    ("private", "is_private"),
    ("custom_fields", "custom_fields"),
];

fn fields(w: &IssueWrite) -> Vec<&'static str> {
    let s = |v: &Option<String>| v.is_some();
    let set = [
        s(&w.project),
        s(&w.tracker),
        s(&w.subject),
        s(&w.description),
        s(&w.status),
        s(&w.priority),
        s(&w.assignee),
        s(&w.category),
        s(&w.version),
        s(&w.parent),
        s(&w.start),
        s(&w.due),
        s(&w.estimated_hours),
        s(&w.done_ratio),
        w.private.is_some(),
        !w.cf.is_empty(),
    ];
    FIELDS
        .iter()
        .zip(set)
        .filter(|(_, on)| *on)
        .map(|((n, _), _)| *n)
        .collect()
}

fn invalid(code: &str, msg: String) -> Error {
    Error::validation(code, &msg)
}

fn parent_id(p: &str) -> Result<Option<u64>, Error> {
    let p = p.trim();
    if p == "none" {
        return Ok(None);
    }
    p.trim_start_matches('#').parse().map(Some).map_err(|_| {
        invalid(
            "invalid_parent",
            format!("--parent '{p}' is not an issue id or 'none'"),
        )
    })
}

fn check_values(w: &IssueWrite) -> Result<(), Error> {
    for (flag, v) in [("start", &w.start), ("due", &w.due)] {
        if let Some(d) = v
            && d.trim() != "none"
            && !crate::reads::is_date(d.trim())
        {
            return Err(invalid(
                "invalid_date",
                format!("--{flag} '{d}': expected YYYY-MM-DD or none"),
            ));
        }
    }
    if let Some(h) = &w.estimated_hours
        && h.trim() != "none"
        && !h
            .trim()
            .parse::<f64>()
            .is_ok_and(|x| x.is_finite() && x >= 0.0)
    {
        return Err(invalid(
            "invalid_number",
            format!("--estimated-hours '{h}': expected a non-negative number or none"),
        ));
    }
    if let Some(r) = &w.done_ratio
        && !r.trim().parse::<u8>().is_ok_and(|x| x <= 100)
    {
        return Err(invalid(
            "invalid_number",
            format!("--done-ratio '{r}': expected 0-100"),
        ));
    }
    if let Some(p) = &w.parent {
        parent_id(p)?;
    }
    for c in &w.cf {
        custom_field(c)?;
    }
    Ok(())
}

fn custom_field(c: &str) -> Result<Value, Error> {
    let bad = || {
        invalid(
            "invalid_cf",
            format!("--cf '{c}': expected ID=VALUE with a numeric id"),
        )
    };
    let (id, v) = c.split_once('=').ok_or_else(bad)?;
    let id: u64 = id.trim().parse().map_err(|_| bad())?;
    Ok(json!({"id": id, "value": v}))
}

/// A repeated id (`--cf 3=a --cf 3=b`) is one multi-value field: Redmine takes the last of two entries with one id.
fn group_custom_fields(cf: &[String]) -> Result<Vec<Value>, Error> {
    let mut out: Vec<(Value, Vec<Value>)> = vec![];
    for c in cf {
        let f = custom_field(c)?;
        match out.iter_mut().find(|(id, _)| *id == f["id"]) {
            Some((_, vs)) => vs.push(f["value"].clone()),
            None => out.push((f["id"].clone(), vec![f["value"].clone()])),
        }
    }
    Ok(out
        .into_iter()
        .map(|(id, mut vs)| {
            let value = if vs.len() == 1 {
                vs.remove(0)
            } else {
                Value::Array(vs)
            };
            json!({"id": id, "value": value})
        })
        .collect())
}

/// A custom field value as a sorted list of strings: a scalar is one value, an array is its members.
fn cf_values(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = match v {
        Value::Array(a) => a
            .iter()
            .map(|x| x.as_str().unwrap_or("").to_string())
            .collect(),
        Value::Null => vec![],
        x => vec![x.as_str().unwrap_or("").to_string()],
    };
    out.retain(|x| !x.is_empty());
    out.sort();
    out
}

fn srv(e: rm::Err) -> Error {
    crate::session::map_err(e, false)
}
fn srv_w(e: rm::Err) -> Error {
    crate::session::map_err(e, true)
}

fn is_number(s: &str) -> bool {
    s.trim().parse::<u64>().is_ok()
}

fn named_id(api: &dyn Api, kind: &str, input: &str, path: &str, key: &str) -> Result<u64, Error> {
    if let Ok(n) = input.trim().parse::<u64>() {
        return Ok(n);
    }
    crate::reads::resolve(kind, input, &crate::reads::named(api, path, key, &[])?)
}

pub(crate) fn project_id(api: &dyn Api, p: &str) -> Result<u64, Error> {
    if let Ok(n) = p.trim().parse::<u64>() {
        return Ok(n);
    }
    let r = crate::reads::project_ref(api, p)?;
    if let Ok(n) = r.parse::<u64>() {
        return Ok(n);
    }
    let v = api.get(&format!("/projects/{r}.json"), &[]).map_err(srv)?;
    v["project"]["id"]
        .as_u64()
        .ok_or_else(|| Error::new("bad_response", "project has no id", 12, false))
}

pub(crate) fn assignee_id(api: &dyn Api, who: &str, pid: Option<u64>) -> Result<Value, Error> {
    let w = who.trim();
    if w == "none" {
        return Ok(json!(""));
    }
    if matches!(w, "@me" | "me") {
        let v = api.get("/users/current.json", &[]).map_err(srv)?;
        return v["user"]["id"]
            .as_u64()
            .map(|i| json!(i))
            .ok_or_else(|| Error::new("bad_response", "current user has no id", 12, false));
    }
    if let Ok(n) = w.parse::<u64>() {
        return Ok(json!(n));
    }
    let pid = pid
        .ok_or_else(|| Error::new("bad_response", "cannot tell the issue's project", 12, false))?;
    let (items, _) = api
        .list(
            &format!("/projects/{pid}/memberships.json"),
            "memberships",
            &[],
            0,
            1000,
        )
        .map_err(srv)?;
    let cands: Vec<(u64, String)> = items
        .iter()
        .filter_map(|m| {
            Some((
                m["user"]["id"].as_u64()?,
                m["user"]["name"].as_str()?.to_string(),
            ))
        })
        .collect();
    Ok(json!(crate::reads::resolve("user", w, &cands)?))
}

/// What the Server must tell us about the issue being updated: its project and the statuses the workflow allows.
fn current_issue(api: &dyn Api, id: u64) -> Result<Value, Error> {
    let v = api
        .get(
            &format!("/issues/{id}.json"),
            &[("include", "allowed_statuses".into())],
        )
        .map_err(srv)?;
    Ok(v["issue"].clone())
}

fn project_scoped(
    api: &dyn Api,
    kind: &str,
    input: &str,
    pid: Option<u64>,
    path: &str,
    key: &str,
) -> Result<Value, Error> {
    let i = input.trim();
    if i == "none" {
        return Ok(json!(""));
    }
    if is_number(i) {
        return Ok(json!(i.parse::<u64>().unwrap_or(0)));
    }
    let pid = pid
        .ok_or_else(|| Error::new("bad_response", "cannot tell the issue's project", 12, false))?;
    Ok(json!(named_id(
        api,
        kind,
        i,
        &format!("/projects/{pid}/{path}"),
        key
    )?))
}

fn build(api: &dyn Api, w: &IssueWrite, existing: Option<(u64, &Value)>) -> Result<Plan, Error> {
    let new_project = w
        .project
        .as_deref()
        .map(|p| project_id(api, p))
        .transpose()?;
    let pid = new_project.or_else(|| existing.and_then(|(_, i)| i["project"]["id"].as_u64()));
    let mut body = serde_json::Map::new();
    let mut put = |k: &str, v: Value| {
        body.insert(k.into(), v);
    };
    if let Some(p) = new_project {
        put("project_id", json!(p));
    }
    if let Some(t) = &w.tracker {
        put(
            "tracker_id",
            json!(named_id(api, "tracker", t, "/trackers.json", "trackers")?),
        );
    }
    if let Some(s) = &w.subject {
        put("subject", json!(s));
    }
    if let Some(d) = &w.description {
        put("description", json!(d));
    }
    if let Some(s) = &w.status {
        let id = named_id(api, "status", s, "/issue_statuses.json", "issue_statuses")?;
        if let Some((_, issue)) = existing
            && issue["status"]["id"].as_u64() != Some(id)
            && let Some(allowed) = issue["allowed_statuses"].as_array()
            && !allowed.iter().any(|a| a["id"].as_u64() == Some(id))
        {
            let mut e = Error::validation(
                "invalid_status",
                &format!("status '{s}' is not allowed for this issue by the workflow"),
            );
            e.details = json!({"allowed": allowed.iter().map(|a| json!({"id": a["id"], "name": a["name"]})).collect::<Vec<_>>()});
            return Err(e);
        }
        put("status_id", json!(id));
    }
    if let Some(p) = &w.priority {
        put(
            "priority_id",
            json!(named_id(
                api,
                "priority",
                p,
                "/enumerations/issue_priorities.json",
                "issue_priorities"
            )?),
        );
    }
    if let Some(a) = &w.assignee {
        put("assigned_to_id", assignee_id(api, a, pid)?);
    }
    if let Some(c) = &w.category {
        put(
            "category_id",
            project_scoped(
                api,
                "category",
                c,
                pid,
                "issue_categories.json",
                "issue_categories",
            )?,
        );
    }
    if let Some(v) = &w.version {
        put(
            "fixed_version_id",
            project_scoped(api, "version", v, pid, "versions.json", "versions")?,
        );
    }
    if let Some(p) = &w.parent {
        put(
            "parent_issue_id",
            parent_id(p)?.map_or(json!(""), |n| json!(n)),
        );
    }
    for (key, v) in [("start_date", &w.start), ("due_date", &w.due)] {
        if let Some(d) = v {
            put(key, json!(if d.trim() == "none" { "" } else { d.trim() }));
        }
    }
    if let Some(h) = &w.estimated_hours {
        put(
            "estimated_hours",
            if h.trim() == "none" {
                json!("")
            } else {
                json!(h.trim().parse::<f64>().unwrap_or(0.0))
            },
        );
    }
    if let Some(r) = &w.done_ratio {
        put("done_ratio", json!(r.trim().parse::<u8>().unwrap_or(0)));
    }
    if let Some(p) = w.private {
        put("is_private", json!(p));
    }
    if !w.cf.is_empty() {
        put("custom_fields", Value::Array(group_custom_fields(&w.cf)?));
    }
    let (method, path) = match existing {
        Some((id, _)) => ("PUT", format!("/issues/{id}.json")),
        None => ("POST", "/issues.json".to_string()),
    };
    Ok(Plan {
        method,
        path,
        body: json!({"issue": body}),
        changed: fields(w).iter().map(|s| s.to_string()).collect(),
        preview: None,
    })
}

pub fn plan(api: &dyn Api, req: &Request) -> Result<Plan, Error> {
    precheck(req)?;
    let simple = |method, path: String, body: Value| {
        Ok(Plan {
            method,
            path,
            body,
            changed: vec![],
            preview: None,
        })
    };
    match req {
        Request::IssueCreate(w) => build(api, w, None),
        Request::IssueUpdate { id, w } => {
            let by_name = |v: &Option<String>| {
                v.as_deref()
                    .is_some_and(|s| !is_number(s) && !matches!(s.trim(), "none" | "@me" | "me"))
            };
            let needs_project = w.project.is_none()
                && (by_name(&w.category) || by_name(&w.version) || by_name(&w.assignee));
            let issue = if w.status.is_some() || needs_project {
                current_issue(api, *id)?
            } else {
                Value::Null
            };
            build(api, w, Some((*id, &issue)))
        }
        Request::IssueDelete { id } => simple("DELETE", format!("/issues/{id}.json"), Value::Null),
        Request::IssueNoteAdd { id, text, private } => {
            let mut b = json!({"notes": text});
            if *private {
                b["private_notes"] = json!(true);
            }
            simple("PUT", format!("/issues/{id}.json"), json!({"issue": b}))
        }
        Request::IssueRelationAdd {
            id,
            target,
            kind,
            delay,
        } => {
            let mut b = json!({"issue_to_id": target, "relation_type": kind});
            if let Some(d) = delay {
                b["delay"] = json!(d);
            }
            simple(
                "POST",
                format!("/issues/{id}/relations.json"),
                json!({"relation": b}),
            )
        }
        Request::IssueRelationRemove { relation_id } => simple(
            "DELETE",
            format!("/relations/{relation_id}.json"),
            Value::Null,
        ),
        _ => Err(Error::new("internal", "not a write operation", 1, false)),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Verdict {
    Yes,
    No,
    Unknown,
}

impl Verdict {
    pub(crate) fn json(self) -> Value {
        match self {
            Verdict::Yes => json!(true),
            Verdict::No => json!(false),
            Verdict::Unknown => json!("unknown"),
        }
    }
}

fn norm(v: &Value) -> String {
    v.as_str()
        .unwrap_or("")
        .replace("\r\n", "\n")
        .trim_end()
        .to_string()
}

/// Does the reloaded issue show what was sent? A value the Server omits counts as not applied (Redmine omits empty associations,
/// so a cleared value is satisfied by absence). No usable reload at all is "unknown".
fn compare(issue: &Value, sent: &Value) -> (Verdict, Vec<String>) {
    if issue["id"].is_null() {
        return (Verdict::Unknown, vec![]);
    }
    let mut bad = vec![];
    for (name, key) in FIELDS {
        let Some(want) = sent["issue"].get(*key) else {
            continue;
        };
        let cleared = want == &json!("");
        let ok = match *key {
            "subject" | "description" => norm(&issue[*key]) == norm(want),
            "start_date" | "due_date" => {
                issue[*key].as_str().unwrap_or("") == want.as_str().unwrap_or("")
            }
            "estimated_hours" if cleared => issue[*key].is_null(),
            "estimated_hours" => issue[*key]
                .as_f64()
                .is_some_and(|h| (h - want.as_f64().unwrap_or(f64::NAN)).abs() < 1e-9),
            "done_ratio" | "is_private" => issue[*key] == *want,
            "custom_fields" => want.as_array().is_some_and(|ws| {
                ws.iter().all(|c| {
                    issue["custom_fields"].as_array().is_some_and(|have| {
                        have.iter().any(|h| {
                            h["id"] == c["id"] && cf_values(&h["value"]) == cf_values(&c["value"])
                        })
                    })
                })
            }),
            _ => {
                let rel = match *key {
                    "assigned_to_id" => "assigned_to",
                    "fixed_version_id" => "fixed_version",
                    "parent_issue_id" => "parent",
                    k => k.trim_end_matches("_id"),
                };
                if cleared {
                    issue[rel]["id"].is_null()
                } else {
                    issue[rel]["id"] == *want
                }
            }
        };
        if !ok {
            bad.push(name.to_string());
        }
    }
    (
        if bad.is_empty() {
            Verdict::Yes
        } else {
            Verdict::No
        },
        bad,
    )
}

fn reload(api: &dyn WriteApi, path: &str, q: &[(&str, String)]) -> Option<Value> {
    api.get(path, q).ok()
}

pub(crate) fn gone(api: &dyn WriteApi, path: &str) -> Verdict {
    match api.get(path, &[]) {
        Err(rm::Err::Http(404, _)) => Verdict::Yes,
        Ok(_) => Verdict::No,
        Err(_) => Verdict::Unknown,
    }
}

fn written(id: u64, p: &Plan, issue: Option<Value>) -> Value {
    let (v, bad) = match issue {
        Some(i) => compare(&i["issue"], &p.body),
        None => (Verdict::Unknown, vec![]),
    };
    let mut out = json!({"id": id, "changed": p.changed, "verified": v.json()});
    if v == Verdict::No {
        out["mismatched"] = json!(bad);
    }
    out
}

pub fn execute(api: &dyn WriteApi, req: &Request) -> Result<Value, Error> {
    let p = plan(api, req)?;
    let no_id = |what: &str| {
        Error::new(
            "bad_response",
            &format!("the Server accepted the {what} but returned no id; reload to check"),
            12,
            false,
        )
    };
    match req {
        Request::IssueCreate(_) => {
            let r = api.post(&p.path, p.body.clone()).map_err(srv_w)?;
            let id = r["issue"]["id"].as_u64().ok_or_else(|| no_id("issue"))?;
            Ok(written(
                id,
                &p,
                reload(api, &format!("/issues/{id}.json"), &[]),
            ))
        }
        Request::IssueUpdate { id, .. } => {
            api.put(&p.path, p.body.clone()).map_err(srv_w)?;
            Ok(written(*id, &p, reload(api, &p.path, &[])))
        }
        Request::IssueDelete { id } => {
            api.delete(&p.path).map_err(srv_w)?;
            Ok(json!({"id": id, "verified": gone(api, &p.path).json()}))
        }
        Request::IssueNoteAdd { id, text, private } => {
            let q = [("include", "journals".to_string())];
            let before = api.get(&p.path, &q).map_err(srv)?;
            let last = before["issue"]["journals"].as_array().map_or(0, |j| {
                j.iter().filter_map(|x| x["id"].as_u64()).max().unwrap_or(0)
            });
            // A new identical Note by someone else must not verify ours, so the author is part of the match.
            let me = api
                .get("/users/current.json", &[])
                .ok()
                .and_then(|u| u["user"]["id"].as_u64());
            api.put(&p.path, p.body.clone()).map_err(srv_w)?;
            let after = reload(api, &p.path, &q);
            let hit = after.as_ref().and_then(|a| {
                a["issue"]["journals"].as_array()?.iter().find(|j| {
                    j["id"].as_u64().unwrap_or(0) > last
                        && norm(&j["notes"]) == norm(&json!(text))
                        && me.is_none_or(|m| j["user"]["id"].as_u64() == Some(m))
                })
            });
            // Unknown, not verified, when the Server does not show who wrote it or whether it is private.
            let certain =
                me.is_some() && (!*private || hit.is_some_and(|j| j["private_notes"].is_boolean()));
            let verified = match (&after, hit) {
                (None, _) => Verdict::Unknown,
                (_, Some(j)) if *private && j["private_notes"].as_bool() == Some(false) => {
                    Verdict::No
                }
                (_, Some(_)) if certain => Verdict::Yes,
                (_, Some(_)) => Verdict::Unknown,
                _ => Verdict::No,
            };
            Ok(
                json!({"id": id, "note_id": hit.map_or(Value::Null, |j| j["id"].clone()), "private": private, "verified": verified.json()}),
            )
        }
        Request::IssueRelationAdd {
            id,
            target,
            kind,
            delay,
        } => {
            let r = api.post(&p.path, p.body.clone()).map_err(srv_w)?;
            let rid = r["relation"]["id"]
                .as_u64()
                .ok_or_else(|| no_id("relation"))?;
            let verified = match api.get(&format!("/relations/{rid}.json"), &[]) {
                Ok(v) => {
                    let rel = &v["relation"];
                    // Redmine stores follows/blocked/duplicated/copied_from as the opposite type with the issues swapped.
                    let (from, to, stored) = match kind.as_str() {
                        "follows" => (target, id, "precedes"),
                        "blocked" => (target, id, "blocks"),
                        "duplicated" => (target, id, "duplicates"),
                        "copied_from" => (target, id, "copied_to"),
                        k => (id, target, k),
                    };
                    if rel["issue_id"] == json!(from)
                        && rel["issue_to_id"] == json!(to)
                        && rel["relation_type"] == json!(stored)
                    {
                        Verdict::Yes
                    } else {
                        Verdict::No
                    }
                }
                Err(rm::Err::Http(404, _)) => Verdict::No,
                Err(_) => Verdict::Unknown,
            };
            let mut out = json!({"id": rid, "issue_id": id, "issue_to_id": target, "relation_type": kind, "verified": verified.json()});
            if let Some(d) = delay {
                out["delay"] = json!(d);
            }
            Ok(out)
        }
        Request::IssueRelationRemove { relation_id } => {
            api.delete(&p.path).map_err(srv_w)?;
            Ok(json!({"id": relation_id, "verified": gone(api, &p.path).json()}))
        }
        _ => Err(Error::new("internal", "not a write operation", 1, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    type Reply = Result<Value, u16>; // Err(status): 0 = no connection, else the HTTP status
    #[derive(Default)]
    struct Fake {
        routes: Vec<(String, RefCell<VecDeque<Reply>>)>,
        writes: RefCell<Vec<(String, String, Value)>>,
        post_reply: Option<Value>,
        write_fails_ambiguous: bool,
    }
    impl Fake {
        fn with(mut self, p: &str, v: Value) -> Self {
            self.routes
                .push((p.into(), RefCell::new(VecDeque::from([Ok(v)]))));
            self
        }
        fn seq(mut self, p: &str, v: Vec<Reply>) -> Self {
            self.routes.push((p.into(), RefCell::new(v.into())));
            self
        }
        fn err(self, p: &str, code: u16) -> Self {
            self.seq(p, vec![Err(code)])
        }
        fn posts(mut self, v: Value) -> Self {
            self.post_reply = Some(v);
            self
        }
        fn ambiguous(mut self) -> Self {
            self.write_fails_ambiguous = true;
            self
        }
        fn reply(&self, p: &str) -> Result<Value, rm::Err> {
            let (_, q) = self
                .routes
                .iter()
                .find(|(r, _)| r == p)
                .ok_or(rm::Err::Http(404, String::new()))?;
            let mut q = q.borrow_mut();
            let r = if q.len() > 1 {
                q.pop_front().unwrap()
            } else {
                q.front().cloned().unwrap()
            };
            r.map_err(|c| {
                if c == 0 {
                    rm::Err::Net("down".into())
                } else {
                    rm::Err::Http(c, String::new())
                }
            })
        }
        fn write(&self, m: &str, p: &str, b: Value) -> Result<Value, rm::Err> {
            self.writes.borrow_mut().push((m.into(), p.into(), b));
            if self.write_fails_ambiguous {
                Err(rm::Err::Ambiguous("timed out".into()))
            } else {
                Ok(self.post_reply.clone().unwrap_or(Value::Null))
            }
        }
        fn sent(&self) -> Vec<(String, String, Value)> {
            self.writes.borrow().clone()
        }
    }
    impl Api for Fake {
        fn get(&self, p: &str, _q: &[(&str, String)]) -> Result<Value, rm::Err> {
            self.reply(p)
        }
        fn list(
            &self,
            p: &str,
            key: &str,
            _q: &[(&str, String)],
            _o: usize,
            _l: usize,
        ) -> Result<(Vec<Value>, usize), rm::Err> {
            let v = self.reply(p)?;
            let items = v[key].as_array().cloned().unwrap_or_default();
            let n = items.len();
            Ok((items, n))
        }
    }
    impl WriteApi for Fake {
        fn post(&self, p: &str, b: Value) -> Result<Value, rm::Err> {
            self.write("POST", p, b)
        }
        fn put(&self, p: &str, b: Value) -> Result<Value, rm::Err> {
            self.write("PUT", p, b)
        }
        fn delete(&self, p: &str) -> Result<Value, rm::Err> {
            self.write("DELETE", p, Value::Null)
        }
    }

    fn w() -> IssueWrite {
        IssueWrite::default()
    }
    fn issue77() -> Value {
        json!({"issue": {"id": 77, "subject": "S", "description": "d", "project": {"id": 1, "name": "Alpha"}}})
    }
    fn statuses() -> Value {
        json!({"issue_statuses": [{"id": 1, "name": "New"}, {"id": 2, "name": "In Progress"}, {"id": 3, "name": "Resolved"}, {"id": 4, "name": "Resolved late"}, {"id": 5, "name": "Closed"}]})
    }
    fn issue5(status: u64, allowed: &[(u64, &str)]) -> Value {
        json!({"issue": {"id": 5, "subject": "S", "project": {"id": 1, "name": "Alpha"}, "status": {"id": status, "name": "x"}, "allowed_statuses": allowed.iter().map(|(i, n)| json!({"id": i, "name": n})).collect::<Vec<_>>()}})
    }
    fn update(id: u64, w: IssueWrite) -> Request {
        Request::IssueUpdate { id, w }
    }

    // ---- create ----

    #[test]
    fn create_sends_only_supplied_fields_returns_id_and_verifies_by_reload() {
        let api = Fake::default()
            .with("/projects/alpha.json", json!({"project": {"id": 1}}))
            .posts(issue77())
            .with("/issues/77.json", issue77());
        let req = Request::IssueCreate(IssueWrite {
            project: Some("alpha".into()),
            subject: Some("S".into()),
            description: Some("d".into()),
            ..w()
        });
        let out = execute(&api, &req).unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "POST".to_string(),
                "/issues.json".to_string(),
                json!({"issue": {"project_id": 1, "subject": "S", "description": "d"}})
            )]
        );
        assert_eq!(out["id"], 77);
        assert_eq!(out["verified"], true);
        assert_eq!(out["changed"], json!(["project", "subject", "description"]));
    }

    #[test]
    fn create_needs_project_and_subject_and_sends_nothing() {
        let api = Fake::default();
        let e = execute(
            &api,
            &Request::IssueCreate(IssueWrite {
                subject: Some("S".into()),
                ..w()
            }),
        )
        .unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("missing_field", 2));
        let e = execute(
            &api,
            &Request::IssueCreate(IssueWrite {
                project: Some("1".into()),
                ..w()
            }),
        )
        .unwrap_err();
        assert_eq!(e.code, "missing_field");
        assert!(api.sent().is_empty());
    }

    #[test]
    fn create_body_covers_every_field_kind() {
        let api = Fake::default()
            .with("/trackers.json", json!({"trackers": [{"id": 1, "name": "Bug"}, {"id": 3, "name": "Feature"}]}))
            .with("/enumerations/issue_priorities.json", json!({"issue_priorities": [{"id": 5, "name": "Normal"}, {"id": 6, "name": "High"}]}))
            .with("/projects/1/versions.json", json!({"versions": [{"id": 9, "name": "1.0"}]}))
            .with("/projects/1/issue_categories.json", json!({"issue_categories": [{"id": 4, "name": "UI"}]}))
            .with("/projects/1/memberships.json", json!({"memberships": [{"id": 1, "user": {"id": 8, "name": "Ann Lee"}}]}))
            .posts(json!({"issue": {"id": 78}}))
            .with("/issues/78.json", json!({"issue": {"id": 78}}));
        let req = Request::IssueCreate(IssueWrite {
            project: Some("1".into()),
            subject: Some("S".into()),
            tracker: Some("feature".into()),
            priority: Some("High".into()),
            version: Some("1.0".into()),
            category: Some("ui".into()),
            assignee: Some("ann lee".into()),
            parent: Some("#12".into()),
            start: Some("2026-01-02".into()),
            due: Some("2026-02-03".into()),
            estimated_hours: Some("1.5".into()),
            done_ratio: Some("30".into()),
            private: Some(true),
            cf: vec!["3=ACME".into()],
            ..w()
        });
        execute(&api, &req).unwrap();
        assert_eq!(
            api.sent()[0].2,
            json!({"issue": {"project_id": 1, "subject": "S", "tracker_id": 3, "priority_id": 6, "fixed_version_id": 9, "category_id": 4, "assigned_to_id": 8, "parent_issue_id": 12,
                "start_date": "2026-01-02", "due_date": "2026-02-03", "estimated_hours": 1.5, "done_ratio": 30, "is_private": true, "custom_fields": [{"id": 3, "value": "ACME"}]}})
        );
    }

    #[test]
    fn invalid_values_are_validation_errors_before_any_write() {
        let api = Fake::default();
        for (f, code) in [
            (
                IssueWrite {
                    start: Some("2026-1-2".into()),
                    ..w()
                },
                "invalid_date",
            ),
            (
                IssueWrite {
                    due: Some("tomorrow".into()),
                    ..w()
                },
                "invalid_date",
            ),
            (
                IssueWrite {
                    estimated_hours: Some("abc".into()),
                    ..w()
                },
                "invalid_number",
            ),
            (
                IssueWrite {
                    done_ratio: Some("150".into()),
                    ..w()
                },
                "invalid_number",
            ),
            (
                IssueWrite {
                    parent: Some("x".into()),
                    ..w()
                },
                "invalid_parent",
            ),
            (
                IssueWrite {
                    cf: vec!["nope".into()],
                    ..w()
                },
                "invalid_cf",
            ),
        ] {
            let e = execute(&api, &update(5, f)).unwrap_err();
            assert_eq!((e.code.as_str(), e.exit_code()), (code, 2));
        }
        assert!(api.sent().is_empty());
    }

    // ---- update ----

    #[test]
    fn update_resolves_names_checks_workflow_and_sends_only_explicit_fields() {
        let api = Fake::default()
            .with("/issues/5.json", issue5(1, &[(1, "New"), (3, "Resolved")]))
            .with("/issue_statuses.json", statuses())
            .with("/users/current.json", json!({"user": {"id": 5}}));
        let out = execute(
            &api,
            &update(
                5,
                IssueWrite {
                    status: Some("resolved".into()),
                    assignee: Some("@me".into()),
                    ..w()
                },
            ),
        )
        .unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "PUT".to_string(),
                "/issues/5.json".to_string(),
                json!({"issue": {"status_id": 3, "assigned_to_id": 5}})
            )]
        );
        assert_eq!(out["id"], 5);
        assert_eq!(out["changed"], json!(["status", "assignee"]));
    }

    #[test]
    fn status_outside_the_workflow_is_invalid_status_with_allowed_list_and_no_write() {
        let api = Fake::default()
            .with("/issues/5.json", issue5(1, &[(1, "New"), (3, "Resolved")]))
            .with("/issue_statuses.json", statuses());
        let e = execute(
            &api,
            &update(
                5,
                IssueWrite {
                    status: Some("Closed".into()),
                    ..w()
                },
            ),
        )
        .unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.exit_code(), e.retryable),
            ("invalid_status", 2, false)
        );
        assert_eq!(
            e.details["allowed"],
            json!([{"id": 1, "name": "New"}, {"id": 3, "name": "Resolved"}])
        );
        assert!(api.sent().is_empty());
    }

    #[test]
    fn ambiguous_status_name_lists_alternatives_and_writes_nothing() {
        let api = Fake::default()
            .with(
                "/issues/5.json",
                issue5(1, &[(3, "Resolved"), (4, "Resolved late")]),
            )
            .with("/issue_statuses.json", statuses());
        let e = execute(
            &api,
            &update(
                5,
                IssueWrite {
                    status: Some("Resolved l".into()),
                    ..w()
                },
            ),
        )
        .unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_ref", 6));
        let e = execute(
            &api,
            &update(
                5,
                IssueWrite {
                    status: Some("Resol".into()),
                    ..w()
                },
            ),
        )
        .unwrap_err();
        assert_eq!(e.exit_code(), 6);
        assert!(api.sent().is_empty());
    }

    #[test]
    fn update_without_fields_is_rejected() {
        let api = Fake::default();
        let e = execute(&api, &update(5, w())).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("no_changes", 2));
    }

    #[test]
    fn clearing_assignee_and_parent_sends_empty_values() {
        let api = Fake::default().with("/issues/5.json", json!({"issue": {"id": 5}}));
        execute(
            &api,
            &update(
                5,
                IssueWrite {
                    assignee: Some("none".into()),
                    parent: Some("none".into()),
                    ..w()
                },
            ),
        )
        .unwrap();
        assert_eq!(
            api.sent()[0].2,
            json!({"issue": {"assigned_to_id": "", "parent_issue_id": ""}})
        );
    }

    #[test]
    fn verified_is_true_false_or_unknown_by_what_the_reload_shows() {
        let upd = |reload: Reply| {
            let api = Fake::default().seq("/issues/5.json", vec![reload]);
            execute(
                &api,
                &update(
                    5,
                    IssueWrite {
                        subject: Some("New subject".into()),
                        ..w()
                    },
                ),
            )
            .unwrap()
        };
        let ok = upd(Ok(json!({"issue": {"id": 5, "subject": "New subject"}})));
        assert_eq!(ok["verified"], true);
        let stale = upd(Ok(json!({"issue": {"id": 5, "subject": "Old"}})));
        assert_eq!(
            (stale["verified"].clone(), stale["mismatched"].clone()),
            (json!(false), json!(["subject"]))
        );
        assert_eq!(upd(Err(500))["verified"], "unknown");
        assert_eq!(upd(Err(0))["verified"], "unknown");
    }

    #[test]
    fn ambiguous_update_is_never_retried() {
        let api = Fake::default().ambiguous();
        let e = execute(
            &api,
            &update(
                5,
                IssueWrite {
                    subject: Some("x".into()),
                    ..w()
                },
            ),
        )
        .unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.exit_code(), e.retryable),
            ("ambiguous_write", 9, false)
        );
        assert_eq!(api.sent().len(), 1);
    }

    #[test]
    fn plan_describes_the_request_without_sending() {
        let api = Fake::default()
            .with("/issues/5.json", issue5(1, &[(3, "Resolved")]))
            .with("/issue_statuses.json", statuses());
        let p = plan(
            &api,
            &update(
                5,
                IssueWrite {
                    status: Some("Resolved".into()),
                    ..w()
                },
            ),
        )
        .unwrap();
        assert_eq!((p.method, p.path.as_str()), ("PUT", "/issues/5.json"));
        assert_eq!(p.body, json!({"issue": {"status_id": 3}}));
        assert!(api.sent().is_empty());
        let p = plan(&api, &Request::IssueDelete { id: 9 }).unwrap();
        assert_eq!((p.method, p.path.as_str()), ("DELETE", "/issues/9.json"));
    }

    // ---- delete ----

    #[test]
    fn delete_verifies_absence_and_is_honest_when_unsure() {
        let gone = Fake::default().err("/issues/9.json", 404);
        assert_eq!(
            execute(&gone, &Request::IssueDelete { id: 9 }).unwrap()["verified"],
            true
        );
        let still = Fake::default().with("/issues/9.json", json!({"issue": {"id": 9}}));
        assert_eq!(
            execute(&still, &Request::IssueDelete { id: 9 }).unwrap()["verified"],
            false
        );
        let unsure = Fake::default().err("/issues/9.json", 500);
        assert_eq!(
            execute(&unsure, &Request::IssueDelete { id: 9 }).unwrap()["verified"],
            "unknown"
        );
    }

    // ---- notes ----

    fn journals(notes: &[(u64, &str)]) -> Value {
        json!({"issue": {"id": 5, "journals": notes.iter().map(|(i, n)| json!({"id": i, "notes": n, "private_notes": false, "user": {"id": 5}})).collect::<Vec<_>>()}})
    }
    fn me(f: Fake) -> Fake {
        f.with("/users/current.json", json!({"user": {"id": 5}}))
    }
    fn add_note(id: u64, text: &str, private: bool) -> Request {
        Request::IssueNoteAdd {
            id,
            text: text.into(),
            private,
        }
    }

    #[test]
    fn note_add_verifies_a_new_journal_not_an_older_identical_one() {
        let api = me(Fake::default().seq(
            "/issues/5.json",
            vec![
                Ok(journals(&[(3, "hi")])),
                Ok(journals(&[(3, "hi"), (4, "hi")])),
            ],
        ));
        let out = execute(&api, &add_note(5, "hi", false)).unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "PUT".to_string(),
                "/issues/5.json".to_string(),
                json!({"issue": {"notes": "hi"}})
            )]
        );
        assert_eq!(
            (out["verified"].clone(), out["note_id"].clone()),
            (json!(true), json!(4))
        );
        let api = me(Fake::default().seq(
            "/issues/5.json",
            vec![Ok(journals(&[(3, "hi")])), Ok(journals(&[(3, "hi")]))],
        ));
        assert_eq!(
            execute(&api, &add_note(5, "hi", false)).unwrap()["verified"],
            false,
            "the old identical note must not count"
        );
    }

    #[test]
    fn a_new_identical_note_by_another_user_does_not_verify_ours() {
        let theirs = json!({"issue": {"id": 5, "journals": [
            {"id": 4, "notes": "hi", "private_notes": false, "user": {"id": 9}}]}});
        let api = me(Fake::default().seq(
            "/issues/5.json",
            vec![Ok(journals(&[(3, "old")])), Ok(theirs)],
        ));
        assert_eq!(
            execute(&api, &add_note(5, "hi", false)).unwrap()["verified"],
            false
        );
    }

    #[test]
    fn without_a_known_current_user_a_matching_note_is_unknown_not_verified() {
        let api = Fake::default().seq(
            "/issues/5.json",
            vec![Ok(journals(&[])), Ok(journals(&[(4, "hi")]))],
        );
        assert_eq!(
            execute(&api, &add_note(5, "hi", false)).unwrap()["verified"],
            "unknown"
        );
    }

    #[test]
    fn a_private_note_is_verified_only_when_the_server_says_it_is_private() {
        let after = |flag: Value| {
            let mut j = json!({"id": 4, "notes": "x", "user": {"id": 5}});
            if !flag.is_null() {
                j["private_notes"] = flag;
            }
            Ok(json!({"issue": {"id": 5, "journals": [j]}}))
        };
        for (flag, want) in [
            (json!(true), json!(true)),
            (json!(false), json!(false)),
            (Value::Null, json!("unknown")),
        ] {
            let api = me(Fake::default().seq(
                "/issues/5.json",
                vec![Ok(journals(&[])), after(flag.clone())],
            ));
            assert_eq!(
                execute(&api, &add_note(5, "x", true)).unwrap()["verified"],
                want,
                "{flag}"
            );
        }
    }

    #[test]
    fn clearing_estimated_hours_is_verified_by_absence() {
        let api = Fake::default();
        let w = IssueWrite {
            estimated_hours: Some("none".into()),
            ..w()
        };
        let body = plan(&api, &update(5, w)).unwrap().body;
        assert_eq!(body, json!({"issue": {"estimated_hours": ""}}));
        assert_eq!(compare(&json!({"id": 5}), &body).0, Verdict::Yes);
        assert_eq!(
            compare(&json!({"id": 5, "estimated_hours": 2.0}), &body).0,
            Verdict::No
        );
    }

    #[test]
    fn multi_value_custom_fields_compare_as_sets_and_repeated_cf_are_grouped() {
        let api = Fake::default();
        let w = IssueWrite {
            cf: vec!["3=a".into(), "3=b".into(), "4=x".into()],
            ..w()
        };
        let body = plan(&api, &update(5, w)).unwrap().body;
        assert_eq!(
            body["issue"]["custom_fields"],
            json!([{"id": 3, "value": ["a", "b"]}, {"id": 4, "value": "x"}])
        );
        let have = |v: Value| json!({"id": 5, "custom_fields": [{"id": 3, "value": v, "multiple": true}, {"id": 4, "value": "x"}]});
        assert_eq!(compare(&have(json!(["b", "a"])), &body).0, Verdict::Yes);
        assert_eq!(compare(&have(json!(["a"])), &body).0, Verdict::No);
        assert_eq!(compare(&have(json!("a")), &body).0, Verdict::No);
    }

    #[test]
    fn private_flag_is_sent_only_when_explicit() {
        let api = Fake::default().with("/issues/5.json", journals(&[]));
        execute(&api, &add_note(5, "x", true)).unwrap();
        assert_eq!(
            api.sent()[0].2,
            json!({"issue": {"notes": "x", "private_notes": true}})
        );
        assert_eq!(
            plan(&api, &add_note(5, "x", false)).unwrap().body,
            json!({"issue": {"notes": "x"}})
        );
    }

    #[test]
    fn empty_note_rejected_and_missing_issue_stops_before_the_write() {
        let api = Fake::default().err("/issues/5.json", 404);
        assert_eq!(
            execute(&api, &add_note(5, "  ", false)).unwrap_err().code,
            "empty_note"
        );
        let e = execute(&api, &add_note(5, "x", false)).unwrap_err();
        assert_eq!(e.exit_code(), 5);
        assert!(api.sent().is_empty());
    }

    #[test]
    fn ambiguous_note_is_never_retried_and_never_duplicated() {
        let api = Fake::default()
            .with("/issues/5.json", journals(&[]))
            .ambiguous();
        let e = execute(&api, &add_note(5, "x", false)).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_write", 9));
        assert_eq!(api.sent().len(), 1);
    }

    // ---- relations ----

    fn rel_add(kind: &str, delay: Option<u32>) -> Request {
        Request::IssueRelationAdd {
            id: 5,
            target: 6,
            kind: kind.into(),
            delay,
        }
    }

    #[test]
    fn relation_add_posts_type_target_and_delay_and_returns_the_relation_id() {
        let created = json!({"relation": {"id": 31, "issue_id": 5, "issue_to_id": 6, "relation_type": "precedes", "delay": 2}});
        let api = Fake::default()
            .posts(created.clone())
            .with("/relations/31.json", created);
        let out = execute(&api, &rel_add("precedes", Some(2))).unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "POST".to_string(),
                "/issues/5/relations.json".to_string(),
                json!({"relation": {"issue_to_id": 6, "relation_type": "precedes", "delay": 2}})
            )]
        );
        assert_eq!(
            (
                out["id"].clone(),
                out["issue_id"].clone(),
                out["issue_to_id"].clone(),
                out["verified"].clone()
            ),
            (json!(31), json!(5), json!(6), json!(true))
        );
    }

    #[test]
    fn reversed_relation_types_verify_against_the_swapped_stored_form() {
        for (kind, stored) in [
            ("follows", "precedes"),
            ("blocked", "blocks"),
            ("duplicated", "duplicates"),
            ("copied_from", "copied_to"),
        ] {
            let created = json!({"relation": {"id": 31, "issue_id": 6, "issue_to_id": 5, "relation_type": stored}});
            let api = Fake::default()
                .posts(created.clone())
                .with("/relations/31.json", created);
            let out = execute(&api, &rel_add(kind, None)).unwrap();
            assert_eq!(out["verified"], json!(true), "{kind}");
        }
        let wrong = json!({"relation": {"id": 31, "issue_id": 5, "issue_to_id": 6, "relation_type": "precedes"}});
        let api = Fake::default()
            .posts(wrong.clone())
            .with("/relations/31.json", wrong);
        assert_eq!(
            execute(&api, &rel_add("follows", None)).unwrap()["verified"],
            json!(false)
        );
    }

    #[test]
    fn relation_type_and_delay_are_validated() {
        let api = Fake::default();
        let e = execute(&api, &rel_add("blocking", None)).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.exit_code()),
            ("invalid_relation_type", 2)
        );
        assert!(
            e.details["allowed"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "blocks")
        );
        let e = execute(&api, &rel_add("blocks", Some(1))).unwrap_err();
        assert_eq!(e.code, "delay_not_allowed");
        assert!(api.sent().is_empty());
    }

    #[test]
    fn relation_remove_uses_the_relation_id_and_verifies_absence() {
        let api = Fake::default().err("/relations/31.json", 404);
        let out = execute(&api, &Request::IssueRelationRemove { relation_id: 31 }).unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "DELETE".to_string(),
                "/relations/31.json".to_string(),
                Value::Null
            )]
        );
        assert_eq!(
            (out["id"].clone(), out["verified"].clone()),
            (json!(31), json!(true))
        );
        let api = Fake::default().with("/relations/31.json", json!({"relation": {"id": 31}}));
        assert_eq!(
            execute(&api, &Request::IssueRelationRemove { relation_id: 31 }).unwrap()["verified"],
            false
        );
    }
}
