//! P1-1: time entries, versions and issue categories. Pure over the `Api`/`WriteApi` seams (the Server client in
//! production, a fake in tests); no printing, no Ratatui.
//! Request shapes follow Redmine 6.1's REST API (checked against the redmine_6 source, see docs/compat-matrix.md).
use crate::ops::{Error, Paging, Request, TimeFilter};
use crate::reads::{self, Api, Q, count, is_date, project_ref, push_filter, resolve, scrub};
use crate::rm;
use crate::session::map_err;
use crate::writes::{Plan, Verdict, WriteApi, gone};
use serde_json::{Value, json};

type Out = Result<(Value, Option<usize>), Error>;

fn srv(e: rm::Err) -> Error {
    map_err(e, false)
}
fn refs(q: &Q) -> Vec<(&str, String)> {
    q.iter().map(|(k, v)| (k.as_str(), v.clone())).collect()
}
fn is_number(s: &str) -> bool {
    s.trim().trim_start_matches('#').parse::<u64>().is_ok()
}
fn number(s: &str) -> u64 {
    s.trim().trim_start_matches('#').parse().unwrap_or(0)
}
fn invalid(code: &str, msg: String) -> Error {
    Error::validation(code, &msg)
}

pub const SUMMARY_GROUPS: &[&str] = &["user", "project", "activity", "issue", "date"];
pub const VERSION_STATUSES: &[&str] = &["open", "locked", "closed"];
pub const VERSION_SHARINGS: &[&str] = &["none", "descendants", "hierarchy", "tree", "system"];

// ---- reads ----

fn activity_id(api: &dyn Api, a: &str) -> Result<u64, Error> {
    if is_number(a) {
        return Ok(number(a));
    }
    resolve(
        "activity",
        a,
        &reads::named(
            api,
            "/enumerations/time_entry_activities.json",
            "time_entry_activities",
            &[],
        )?,
    )
}

/// `@me`/`me` stay symbolic for filters; a number is an id; a name is looked up (Redmine administrators only without a project).
fn user_value(api: &dyn Api, who: &str) -> Result<String, Error> {
    let w = who.trim();
    if matches!(w, "@me" | "me") {
        return Ok("me".into());
    }
    reads::user_ref(api, w)
}

fn issue_number(v: &str) -> Result<u64, Error> {
    if is_number(v) {
        Ok(number(v))
    } else {
        Err(invalid(
            "invalid_issue",
            format!("issue '{v}' is not an issue id"),
        ))
    }
}

fn check_range(f: &TimeFilter) -> Result<(), Error> {
    for (flag, v) in [("from", &f.from), ("to", &f.to)] {
        if let Some(d) = v
            && !is_date(d.trim())
        {
            return Err(invalid(
                "invalid_date",
                format!("--{flag} '{d}': expected YYYY-MM-DD"),
            ));
        }
    }
    if let (Some(a), Some(b)) = (&f.from, &f.to)
        && a.trim() > b.trim()
    {
        return Err(invalid(
            "invalid_range",
            format!("--from {a} is after --to {b}"),
        ));
    }
    Ok(())
}

fn time_query(api: &dyn Api, f: &TimeFilter) -> Result<Q, Error> {
    check_range(f)?;
    let issue = f.issue.as_deref().map(issue_number).transpose()?;
    let mut q: Q = vec![];
    if let Some(p) = &f.project {
        push_filter(
            &mut q,
            "project_id",
            "=",
            &[crate::writes::project_id(api, p)?.to_string()],
        );
    }
    if let Some(u) = &f.user {
        push_filter(&mut q, "user_id", "=", &[user_value(api, u)?]);
    }
    if let Some(i) = issue {
        push_filter(&mut q, "issue_id", "=", &[i.to_string()]);
    }
    if let Some(a) = &f.activity {
        push_filter(
            &mut q,
            "activity_id",
            "=",
            &[activity_id(api, a)?.to_string()],
        );
    }
    match (&f.from, &f.to) {
        (Some(a), Some(b)) => push_filter(
            &mut q,
            "spent_on",
            "><",
            &[a.trim().to_string(), b.trim().to_string()],
        ),
        (Some(a), None) => push_filter(&mut q, "spent_on", ">=", &[a.trim().to_string()]),
        (None, Some(b)) => push_filter(&mut q, "spent_on", "<=", &[b.trim().to_string()]),
        (None, None) => {}
    }
    q.push(("sort".into(), "spent_on:desc,id:desc".into()));
    Ok(q)
}

fn group_key(e: &Value, by: &str) -> (Value, String) {
    let named = |k: &str| {
        (
            e[k]["id"].clone(),
            e[k]["name"].as_str().unwrap_or("").to_string(),
        )
    };
    match by {
        "user" | "project" | "activity" => named(by),
        "issue" => match e["issue"]["id"].as_u64() {
            Some(i) => (json!(i), format!("#{i}")),
            None => (Value::Null, "(no issue)".into()),
        },
        _ => (
            Value::Null,
            e["spent_on"].as_str().unwrap_or("").to_string(),
        ),
    }
}

fn hundredths(e: &Value) -> i64 {
    (e["hours"].as_f64().unwrap_or(0.0) * 100.0).round() as i64
}
fn hours(h: i64) -> Value {
    json!(h as f64 / 100.0)
}

/// Pages through up to `max_entries` matching entries; the totals cover exactly the rows fetched, and anything short of
/// the Server's total count is reported as incomplete (`complete`, `sections.entries`), never as a finished aggregate.
fn summary(api: &dyn Api, f: &TimeFilter, by: Option<&str>, max_entries: usize) -> Out {
    if let Some(b) = by
        && !SUMMARY_GROUPS.contains(&b)
    {
        let mut e = invalid("invalid_group_by", format!("cannot group by '{b}'"));
        e.details = json!({"allowed": SUMMARY_GROUPS});
        return Err(e);
    }
    if max_entries == 0 {
        return Err(invalid(
            "invalid_max_entries",
            "--max-entries must be at least 1".into(),
        ));
    }
    let q = time_query(api, f)?;
    let (rows, total) = api
        .list(
            "/time_entries.json",
            "time_entries",
            &refs(&q),
            0,
            max_entries,
        )
        .map_err(srv)?;
    let sum: i64 = rows.iter().map(hundredths).sum();
    let mut groups: Vec<(Value, String, i64, usize)> = vec![];
    if let Some(b) = by {
        for e in &rows {
            let (id, key) = group_key(e, b);
            match groups.iter_mut().find(|g| g.1 == key) {
                Some(g) => {
                    g.2 += hundredths(e);
                    g.3 += 1;
                }
                None => groups.push((id, key, hundredths(e), 1)),
            }
        }
        if b == "date" {
            groups.sort_by(|a, c| a.1.cmp(&c.1));
        } else {
            groups.sort_by(|a, c| c.2.cmp(&a.2).then_with(|| a.1.cmp(&c.1)));
        }
    }
    let sections = count(total, rows.len());
    Ok((
        scrub(&json!({
            "total_hours": hours(sum),
            "entries": rows.len(),
            "by": by,
            "groups": groups.iter().map(|(id, key, h, n)| json!({"id": id, "key": key, "hours": hours(*h), "entries": n})).collect::<Vec<_>>(),
            "complete": sections["complete"],
            "sections": {"entries": sections},
        })),
        None,
    ))
}

pub(crate) fn window(items: &[Value], page: Paging) -> Out {
    let rows: Vec<Value> = items
        .iter()
        .skip(page.offset)
        .take(page.limit)
        .cloned()
        .collect();
    Ok((scrub(&Value::Array(rows)), Some(items.len())))
}

fn need_project(kind: &str, input: &str, project: Option<&str>) -> Result<String, Error> {
    project.map(str::to_string).ok_or_else(|| {
        invalid(
            "project_required",
            format!("{kind} '{input}' is a name: pass --project (or use its id)"),
        )
    })
}

/// A number is an id; a name is resolved among the project's own list (exact match, ambiguity is an error).
fn scoped_id(
    api: &dyn Api,
    kind: &str,
    input: &str,
    project: Option<&str>,
    list: &str,
    key: &str,
) -> Result<u64, Error> {
    if is_number(input) {
        return Ok(number(input));
    }
    let slug = project_ref(api, &need_project(kind, input, project)?)?;
    resolve(
        kind,
        input,
        &reads::named(api, &format!("/projects/{slug}/{list}"), key, &[])?,
    )
}

fn version_id(api: &dyn Api, v: &str, project: Option<&str>) -> Result<u64, Error> {
    scoped_id(api, "version", v, project, "versions.json", "versions")
}
fn category_id(api: &dyn Api, c: &str, project: Option<&str>) -> Result<u64, Error> {
    scoped_id(
        api,
        "category",
        c,
        project,
        "issue_categories.json",
        "issue_categories",
    )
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

fn project_list(api: &dyn Api, project: &str, path: &str, key: &str, page: Paging) -> Out {
    let v = api
        .get(
            &format!("/projects/{}/{path}", project_ref(api, project)?),
            &[],
        )
        .map_err(srv)?;
    window(v[key].as_array().map_or(&[][..], Vec::as_slice), page)
}

pub fn read(api: &dyn Api, req: &Request) -> Out {
    match req {
        Request::MembershipList { .. }
        | Request::MembershipGet { .. }
        | Request::RoleList { .. }
        | Request::RoleGet { .. } => crate::memberships::read(api, req),
        Request::WikiList { .. } | Request::WikiGet { .. } => crate::wiki::read(api, req),
        Request::AttachmentGet { .. } | Request::AttachmentDownload { .. } => {
            crate::attachments::read(api, req)
        }
        Request::TimeList { filter, page } => {
            let q = time_query(api, filter)?;
            let (rows, total) = api
                .list(
                    "/time_entries.json",
                    "time_entries",
                    &refs(&q),
                    page.offset,
                    page.limit,
                )
                .map_err(srv)?;
            Ok((scrub(&Value::Array(rows)), Some(total)))
        }
        Request::TimeGet { id } => one(api, &format!("/time_entries/{id}.json"), "time_entry"),
        Request::TimeSummary {
            filter,
            by,
            max_entries,
        } => summary(api, filter, by.as_deref(), *max_entries),
        Request::TimeActivityList => {
            let v = api
                .get("/enumerations/time_entry_activities.json", &[])
                .map_err(srv)?;
            Ok((scrub(&v["time_entry_activities"]), None))
        }
        Request::VersionList { project, page } => {
            project_list(api, project, "versions.json", "versions", *page)
        }
        Request::VersionGet { version, project } => {
            let id = version_id(api, version, project.as_deref())?;
            one(api, &format!("/versions/{id}.json"), "version")
        }
        Request::CategoryList { project, page } => project_list(
            api,
            project,
            "issue_categories.json",
            "issue_categories",
            *page,
        ),
        Request::CategoryGet { category, project } => {
            let id = category_id(api, category, project.as_deref())?;
            one(
                api,
                &format!("/issue_categories/{id}.json"),
                "issue_category",
            )
        }
        _ => Err(Error::new("internal", "not a resource read", 1, false)),
    }
}

// ---- writes ----

fn field_error(code: &str, msg: String, allowed: &[&str]) -> Error {
    let mut e = invalid(code, msg);
    e.details = json!({"allowed": allowed});
    e
}

fn check_time(w: &crate::ops::TimeWrite) -> Result<(), Error> {
    if let Some(h) = &w.hours
        && !h
            .trim()
            .parse::<f64>()
            .is_ok_and(|x| x.is_finite() && x >= 0.0)
    {
        return Err(invalid(
            "invalid_hours",
            format!("--hours '{h}': expected decimal hours such as 1.5"),
        ));
    }
    if let Some(d) = &w.date
        && !is_date(d.trim())
    {
        return Err(invalid(
            "invalid_date",
            format!("--date '{d}': expected YYYY-MM-DD"),
        ));
    }
    if let Some(i) = &w.issue {
        issue_number(i)?;
    }
    if let Some(c) = &w.comments
        && c.chars().count() > 1024
    {
        return Err(invalid(
            "comments_too_long",
            "--comments is longer than Redmine's 1024 characters".into(),
        ));
    }
    Ok(())
}

fn time_fields(w: &crate::ops::TimeWrite) -> Vec<&'static str> {
    [
        ("issue", w.issue.is_some()),
        ("project", w.project.is_some()),
        ("hours", w.hours.is_some()),
        ("activity", w.activity.is_some()),
        ("date", w.date.is_some()),
        ("comments", w.comments.is_some()),
        ("user", w.user.is_some()),
    ]
    .iter()
    .filter(|(_, on)| *on)
    .map(|(n, _)| *n)
    .collect()
}

fn check_version(w: &crate::ops::VersionWrite) -> Result<(), Error> {
    if let Some(s) = &w.status
        && !VERSION_STATUSES.contains(&s.trim())
    {
        return Err(field_error(
            "invalid_status",
            format!("--status '{s}' is not a version status"),
            VERSION_STATUSES,
        ));
    }
    if let Some(s) = &w.sharing
        && !VERSION_SHARINGS.contains(&s.trim())
    {
        return Err(field_error(
            "invalid_sharing",
            format!("--sharing '{s}' is not a version sharing"),
            VERSION_SHARINGS,
        ));
    }
    if let Some(d) = &w.due
        && d.trim() != "none"
        && !is_date(d.trim())
    {
        return Err(invalid(
            "invalid_date",
            format!("--due '{d}': expected YYYY-MM-DD or none"),
        ));
    }
    Ok(())
}

fn version_fields(w: &crate::ops::VersionWrite) -> Vec<&'static str> {
    [
        ("name", w.name.is_some()),
        ("description", w.description.is_some()),
        ("status", w.status.is_some()),
        ("sharing", w.sharing.is_some()),
        ("due", w.due.is_some()),
    ]
    .iter()
    .filter(|(_, on)| *on)
    .map(|(n, _)| *n)
    .collect()
}

fn category_fields(w: &crate::ops::CategoryWrite) -> Vec<&'static str> {
    [
        ("name", w.name.is_some()),
        ("assignee", w.assignee.is_some()),
    ]
    .iter()
    .filter(|(_, on)| *on)
    .map(|(n, _)| *n)
    .collect()
}

fn missing(what: &str, field: &str) -> Error {
    let mut e = invalid("missing_field", format!("{what} needs --{field}"));
    e.details = json!({"field": field});
    e
}

fn blank(v: &Option<String>) -> bool {
    v.as_deref().is_none_or(|s| s.trim().is_empty())
}

/// Validation that needs no Server: runs before any connection is opened.
pub fn precheck(req: &Request) -> Result<(), Error> {
    let no_changes =
        || Error::validation("no_changes", "nothing to update: pass at least one field");
    match req {
        Request::MembershipAdd { .. }
        | Request::MembershipUpdate { .. }
        | Request::MembershipRemove { .. } => crate::memberships::precheck(req),
        Request::WikiUpdate { .. } => crate::wiki::precheck(req),
        Request::AttachmentUpload(_) | Request::AttachmentAttach { .. } => {
            crate::attachments::precheck(req)
        }
        Request::TimeLog(w) => {
            if w.hours.is_none() {
                return Err(missing("time log", "hours"));
            }
            if blank(&w.issue) && blank(&w.project) {
                return Err(missing("time log", "issue or --project"));
            }
            check_time(w)
        }
        Request::TimeUpdate { w, .. } => {
            check_time(w)?;
            if time_fields(w).is_empty() {
                return Err(no_changes());
            }
            Ok(())
        }
        Request::VersionCreate { w, .. } => {
            if blank(&w.name) {
                return Err(missing("version create", "name"));
            }
            check_version(w)
        }
        Request::VersionUpdate { w, .. } => {
            check_version(w)?;
            if version_fields(w).is_empty() {
                return Err(no_changes());
            }
            Ok(())
        }
        Request::CategoryCreate { w, .. } => {
            if blank(&w.name) {
                return Err(missing("category create", "name"));
            }
            Ok(())
        }
        Request::CategoryUpdate { w, .. } => {
            if category_fields(w).is_empty() {
                return Err(no_changes());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Only a delete of numeric ids plans without reading the Server; everything else resolves names or the project.
pub fn plan_reads(req: &Request) -> bool {
    match req {
        Request::TimeDelete { .. }
        | Request::AttachmentUpload(_)
        | Request::AttachmentAttach { .. }
        | Request::AttachmentDelete { .. } => false,
        Request::VersionDelete { version, .. } => !is_number(version),
        Request::CategoryDelete {
            category,
            reassign_to,
            ..
        } => !is_number(category) || reassign_to.is_some(),
        _ => true,
    }
}

fn assignee_value(api: &dyn Api, who: &str, pid: Option<u64>) -> Result<Value, Error> {
    crate::writes::assignee_id(api, who, pid)
}

/// The project a category lives in: the one named, else the one the Server reports for the category.
fn category_project(api: &dyn Api, id: u64, project: Option<&str>) -> Result<u64, Error> {
    if let Some(p) = project {
        return crate::writes::project_id(api, p);
    }
    let v = api
        .get(&format!("/issue_categories/{id}.json"), &[])
        .map_err(srv)?;
    v["issue_category"]["project"]["id"]
        .as_u64()
        .ok_or_else(|| {
            Error::new(
                "bad_response",
                "cannot tell the category's project; pass --project",
                12,
                false,
            )
        })
}

fn put_if<T: Into<Value>>(body: &mut serde_json::Map<String, Value>, k: &str, v: Option<T>) {
    if let Some(v) = v {
        body.insert(k.into(), v.into());
    }
}

fn cleared(v: &str, none: bool) -> String {
    if none && v.trim() == "none" {
        String::new()
    } else {
        v.trim().to_string()
    }
}

fn time_body(api: &dyn Api, w: &crate::ops::TimeWrite) -> Result<Value, Error> {
    let mut b = serde_json::Map::new();
    put_if(&mut b, "issue_id", w.issue.as_deref().map(number));
    if let Some(p) = &w.project {
        b.insert(
            "project_id".into(),
            json!(crate::writes::project_id(api, p)?),
        );
    }
    put_if(
        &mut b,
        "hours",
        w.hours
            .as_deref()
            .map(|h| h.trim().parse::<f64>().unwrap_or(0.0)),
    );
    if let Some(a) = &w.activity {
        b.insert("activity_id".into(), json!(activity_id(api, a)?));
    }
    put_if(
        &mut b,
        "spent_on",
        w.date.as_deref().map(|d| d.trim().to_string()),
    );
    put_if(&mut b, "comments", w.comments.clone());
    if let Some(u) = &w.user {
        let id = match u.trim() {
            "@me" | "me" => {
                let v = api.get("/users/current.json", &[]).map_err(srv)?;
                v["user"]["id"].as_u64().ok_or_else(|| {
                    Error::new("bad_response", "current user has no id", 12, false)
                })?
            }
            n if is_number(n) => number(n),
            n => reads::user_ref(api, n)?.parse().unwrap_or(0),
        };
        b.insert("user_id".into(), json!(id));
    }
    Ok(json!({"time_entry": b}))
}

fn version_body(w: &crate::ops::VersionWrite) -> Value {
    let mut b = serde_json::Map::new();
    put_if(&mut b, "name", w.name.clone());
    put_if(&mut b, "description", w.description.clone());
    put_if(
        &mut b,
        "status",
        w.status.as_deref().map(|s| s.trim().to_string()),
    );
    put_if(
        &mut b,
        "sharing",
        w.sharing.as_deref().map(|s| s.trim().to_string()),
    );
    put_if(
        &mut b,
        "due_date",
        w.due.as_deref().map(|d| cleared(d, true)),
    );
    json!({"version": b})
}

fn plan_of(method: &'static str, path: String, body: Value, changed: Vec<&str>) -> Plan {
    Plan {
        method,
        path,
        body,
        changed: changed.iter().map(|s| s.to_string()).collect(),
        preview: None,
    }
}

pub fn plan(api: &dyn Api, req: &Request) -> Result<Plan, Error> {
    precheck(req)?;
    match req {
        Request::MembershipAdd { .. }
        | Request::MembershipUpdate { .. }
        | Request::MembershipRemove { .. } => crate::memberships::plan(api, req),
        Request::WikiUpdate { .. } | Request::WikiDelete { .. } => crate::wiki::plan(api, req),
        Request::AttachmentUpload(_)
        | Request::AttachmentAttach { .. }
        | Request::AttachmentDelete { .. } => crate::attachments::plan(api, req),
        Request::TimeLog(w) => Ok(plan_of(
            "POST",
            "/time_entries.json".into(),
            time_body(api, w)?,
            time_fields(w),
        )),
        Request::TimeUpdate { id, w } => Ok(plan_of(
            "PUT",
            format!("/time_entries/{id}.json"),
            time_body(api, w)?,
            time_fields(w),
        )),
        Request::TimeDelete { id } => Ok(plan_of(
            "DELETE",
            format!("/time_entries/{id}.json"),
            Value::Null,
            vec![],
        )),
        Request::VersionCreate { project, w } => Ok(plan_of(
            "POST",
            format!("/projects/{}/versions.json", project_ref(api, project)?),
            version_body(w),
            version_fields(w),
        )),
        Request::VersionUpdate {
            version,
            project,
            w,
        } => Ok(plan_of(
            "PUT",
            format!(
                "/versions/{}.json",
                version_id(api, version, project.as_deref())?
            ),
            version_body(w),
            version_fields(w),
        )),
        Request::VersionDelete { version, project } => Ok(plan_of(
            "DELETE",
            format!(
                "/versions/{}.json",
                version_id(api, version, project.as_deref())?
            ),
            Value::Null,
            vec![],
        )),
        Request::CategoryCreate { project, w } => {
            let mut b = serde_json::Map::new();
            put_if(&mut b, "name", w.name.clone());
            if let Some(a) = &w.assignee {
                let pid = crate::writes::project_id(api, project)?;
                b.insert("assigned_to_id".into(), assignee_value(api, a, Some(pid))?);
            }
            Ok(plan_of(
                "POST",
                format!(
                    "/projects/{}/issue_categories.json",
                    project_ref(api, project)?
                ),
                json!({"issue_category": b}),
                category_fields(w),
            ))
        }
        Request::CategoryUpdate {
            category,
            project,
            w,
        } => {
            let id = category_id(api, category, project.as_deref())?;
            let mut b = serde_json::Map::new();
            put_if(&mut b, "name", w.name.clone());
            if let Some(a) = &w.assignee {
                let by_name = !matches!(a.trim(), "none" | "@me" | "me") && !is_number(a);
                let pid = if by_name {
                    Some(category_project(api, id, project.as_deref())?)
                } else {
                    None
                };
                b.insert("assigned_to_id".into(), assignee_value(api, a, pid)?);
            }
            Ok(plan_of(
                "PUT",
                format!("/issue_categories/{id}.json"),
                json!({"issue_category": b}),
                category_fields(w),
            ))
        }
        Request::CategoryDelete {
            category,
            project,
            reassign_to,
        } => {
            let id = category_id(api, category, project.as_deref())?;
            let mut path = format!("/issue_categories/{id}.json");
            if let Some(r) = reassign_to {
                let to = if is_number(r) {
                    number(r)
                } else {
                    let pid = category_project(api, id, project.as_deref())?;
                    resolve(
                        "category",
                        r,
                        &reads::named(
                            api,
                            &format!("/projects/{pid}/issue_categories.json"),
                            "issue_categories",
                            &[],
                        )?,
                    )?
                };
                path.push_str(&format!("?reassign_to_id={to}"));
            }
            Ok(plan_of("DELETE", path, Value::Null, vec![]))
        }
        _ => Err(Error::new("internal", "not a resource write", 1, false)),
    }
}

// ---- verification ----

fn same(want: &Value, have: &Value) -> bool {
    match (want, have) {
        (Value::Number(a), Value::Number(b)) => {
            (a.as_f64().unwrap_or(f64::NAN) - b.as_f64().unwrap_or(f64::NAN)).abs() < 0.005
        }
        (Value::String(a), _) if a.is_empty() => {
            have.is_null() || have.as_str().is_some_and(str::is_empty)
        }
        (Value::String(a), Value::String(b)) => {
            a.replace("\r\n", "\n").trim_end() == b.replace("\r\n", "\n").trim_end()
        }
        _ => want == have,
    }
}

/// Where a request key shows up in the reloaded object.
fn reloaded<'a>(entity: &'a Value, key: &str) -> &'a Value {
    match key {
        "issue_id" => &entity["issue"]["id"],
        "project_id" => &entity["project"]["id"],
        "activity_id" => &entity["activity"]["id"],
        "user_id" => &entity["user"]["id"],
        "assigned_to_id" => &entity["assigned_to"]["id"],
        k => &entity[k],
    }
}

/// User-facing names of the request keys.
fn friendly(key: &str) -> &str {
    match key {
        "issue_id" => "issue",
        "project_id" => "project",
        "activity_id" => "activity",
        "user_id" => "user",
        "spent_on" => "date",
        "due_date" => "due",
        "assigned_to_id" => "assignee",
        k => k,
    }
}

/// Does the reloaded object show every value that was sent? No usable reload at all is "unknown".
fn verified(entity: Option<&Value>, sent: &Value) -> (Verdict, Vec<String>) {
    let Some(e) = entity.filter(|e| !e["id"].is_null()) else {
        return (Verdict::Unknown, vec![]);
    };
    let bad: Vec<String> = sent
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, want)| !same(want, reloaded(e, k)))
                .map(|(k, _)| friendly(k).to_string())
                .collect()
        })
        .unwrap_or_default();
    (
        if bad.is_empty() {
            Verdict::Yes
        } else {
            Verdict::No
        },
        bad,
    )
}

fn srv_w(e: rm::Err) -> Error {
    map_err(e, true)
}

fn no_id(what: &str) -> Error {
    Error::new(
        "bad_response",
        &format!("the Server accepted the {what} but returned no id; reload to check"),
        12,
        false,
    )
}

/// Sends the planned write, then reloads the object and reports `verified` truthfully. A timeout after sending is
/// `ambiguous_write` (exit 9) and is never retried.
pub fn execute_write(api: &dyn WriteApi, req: &Request) -> Result<Value, Error> {
    match req {
        Request::MembershipAdd { .. }
        | Request::MembershipUpdate { .. }
        | Request::MembershipRemove { .. } => return crate::memberships::execute_write(api, req),
        Request::WikiUpdate { .. } | Request::WikiDelete { .. } => {
            return crate::wiki::execute_write(api, req);
        }
        Request::AttachmentUpload(_)
        | Request::AttachmentAttach { .. }
        | Request::AttachmentDelete { .. } => return crate::attachments::execute_write(api, req),
        _ => {}
    }
    let p = plan(api, req)?;
    let report = |id: u64, entity: Option<Value>, key: &str, p: &Plan| {
        let inner = p.body.as_object().and_then(|o| o.values().next()).cloned();
        let entity = entity.map(|e| e[key].clone());
        let (v, bad) = verified(entity.as_ref(), &inner.unwrap_or(Value::Null));
        let mut out = json!({"id": id, "changed": p.changed, "verified": v.json()});
        if v == Verdict::No {
            out["mismatched"] = json!(bad);
        }
        out
    };
    let (key, base) = match req {
        Request::TimeLog(_) | Request::TimeUpdate { .. } => ("time_entry", "/time_entries"),
        Request::VersionCreate { .. } | Request::VersionUpdate { .. } => ("version", "/versions"),
        Request::CategoryCreate { .. } | Request::CategoryUpdate { .. } => {
            ("issue_category", "/issue_categories")
        }
        _ => ("", ""),
    };
    match req {
        Request::TimeLog(_) | Request::VersionCreate { .. } | Request::CategoryCreate { .. } => {
            let r = api.post(&p.path, p.body.clone()).map_err(srv_w)?;
            let id = r[key]["id"].as_u64().ok_or_else(|| no_id(key))?;
            Ok(report(
                id,
                reload(api, &format!("{base}/{id}.json")),
                key,
                &p,
            ))
        }
        Request::TimeUpdate { .. }
        | Request::VersionUpdate { .. }
        | Request::CategoryUpdate { .. } => {
            api.put(&p.path, p.body.clone()).map_err(srv_w)?;
            let id = number(
                p.path
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .trim_end_matches(".json"),
            );
            Ok(report(id, reload(api, &p.path), key, &p))
        }
        Request::TimeDelete { .. }
        | Request::VersionDelete { .. }
        | Request::CategoryDelete { .. } => {
            api.delete(&p.path).map_err(|e| match (req, e) {
                (Request::VersionDelete { .. }, rm::Err::Http(422, t)) if t.is_empty() || t == "{}" => {
                    Error::new(
                        "rejected_by_server",
                        "the Server refused to delete the version: issues still use it (reassign or clear them first)",
                        2,
                        false,
                    )
                }
                (_, e) => srv_w(e),
            })?;
            let bare = p.path.split('?').next().unwrap_or(&p.path);
            let id = number(
                bare.rsplit('/')
                    .next()
                    .unwrap_or("")
                    .trim_end_matches(".json"),
            );
            Ok(json!({"id": id, "verified": gone(api, bare).json()}))
        }
        _ => Err(Error::new("internal", "not a resource write", 1, false)),
    }
}

fn reload(api: &dyn WriteApi, path: &str) -> Option<Value> {
    api.get(path, &[]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{Paging, TimeFilter};
    use crate::rm;
    use serde_json::json;
    use std::cell::RefCell;

    type Call = (String, Vec<(String, String)>);

    /// Lists slice their rows by offset/limit like a Server and report total_count; a path with no route is a 404.
    #[derive(Default)]
    struct Fake {
        gets: Vec<(String, Value)>,
        lists: Vec<(String, String, Vec<Value>)>,
        calls: RefCell<Vec<Call>>,
        writes: RefCell<Vec<(String, String, Value)>>,
        reply: Option<Value>,
        ambiguous: bool,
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
    impl Fake {
        fn replies(mut self, v: Value) -> Self {
            self.reply = Some(v);
            self
        }
        fn times_out(mut self) -> Self {
            self.ambiguous = true;
            self
        }
        fn write(&self, m: &str, p: &str, b: Value) -> Result<Value, rm::Err> {
            self.writes.borrow_mut().push((m.into(), p.into(), b));
            if self.ambiguous {
                Err(rm::Err::Ambiguous("timed out".into()))
            } else {
                Ok(self.reply.clone().unwrap_or(Value::Null))
            }
        }
        fn sent(&self) -> Vec<(String, String, Value)> {
            self.writes.borrow().clone()
        }
        fn get(mut self, p: &str, v: Value) -> Self {
            self.gets.push((p.into(), v));
            self
        }
        fn list(mut self, p: &str, key: &str, rows: Vec<Value>) -> Self {
            self.lists.push((p.into(), key.into(), rows));
            self
        }
        fn record(&self, p: &str, q: &[(&str, String)]) {
            self.calls.borrow_mut().push((
                p.into(),
                q.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            ));
        }
        fn query_of(&self, path: &str) -> Vec<(String, String)> {
            self.calls
                .borrow()
                .iter()
                .rev()
                .find(|(p, _)| p == path)
                .unwrap_or_else(|| panic!("no request to {path}"))
                .1
                .clone()
        }
        fn requests_to(&self, path: &str) -> usize {
            self.calls
                .borrow()
                .iter()
                .filter(|(p, _)| p == path)
                .count()
        }
    }
    impl Api for Fake {
        fn get(&self, p: &str, q: &[(&str, String)]) -> Result<Value, rm::Err> {
            self.record(p, q);
            self.gets
                .iter()
                .find(|(r, _)| r == p)
                .map(|(_, v)| v.clone())
                .ok_or(rm::Err::Http(404, String::new()))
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
            self.record(p, &qq);
            let rows: Vec<Value> = match self.lists.iter().find(|(r, k, _)| r == p && k == key) {
                Some((_, _, rows)) => rows.clone(),
                None => self
                    .gets
                    .iter()
                    .find(|(r, _)| r == p)
                    .map(|(_, v)| v[key].as_array().cloned().unwrap_or_default())
                    .ok_or(rm::Err::Http(404, String::new()))?,
            };
            Ok((
                rows.iter().skip(offset).take(limit).cloned().collect(),
                rows.len(),
            ))
        }
    }

    fn has(q: &[(String, String)], k: &str, v: &str) -> bool {
        q.iter().any(|(a, b)| a == k && b == v)
    }
    fn page() -> Paging {
        Paging {
            offset: 0,
            limit: 25,
        }
    }
    fn entry(
        id: u64,
        user: (u64, &str),
        project: (u64, &str),
        act: &str,
        hours: f64,
        day: &str,
    ) -> Value {
        json!({"id": id, "project": {"id": project.0, "name": project.1}, "issue": {"id": 7},
            "user": {"id": user.0, "name": user.1}, "activity": {"id": 9, "name": act},
            "hours": hours, "comments": format!("c{id}"), "spent_on": day,
            "created_on": "2026-01-01T10:00:00Z", "updated_on": "2026-01-01T10:00:00Z"})
    }
    fn projects() -> Vec<Value> {
        vec![
            json!({"id": 1, "name": "Alpha", "identifier": "alpha"}),
            json!({"id": 2, "name": "Beta", "identifier": "beta"}),
        ]
    }
    fn activities() -> Vec<Value> {
        vec![
            json!({"id": 9, "name": "Development"}),
            json!({"id": 10, "name": "Design"}),
        ]
    }

    // ---- time entries: reads ----

    #[test]
    fn time_list_sends_every_filter_explicitly_and_returns_the_server_window() {
        let api = Fake::default()
            .list("/projects.json", "projects", projects())
            .list(
                "/enumerations/time_entry_activities.json",
                "time_entry_activities",
                activities(),
            )
            .list(
                "/time_entries.json",
                "time_entries",
                vec![entry(
                    1,
                    (5, "Mock User"),
                    (1, "Alpha"),
                    "Development",
                    1.5,
                    "2026-03-02",
                )],
            );
        let f = TimeFilter {
            project: Some("Alpha".into()),
            user: Some("@me".into()),
            issue: Some("#7".into()),
            activity: Some("development".into()),
            from: Some("2026-03-01".into()),
            to: Some("2026-03-31".into()),
        };
        let (rows, total) = read(
            &api,
            &Request::TimeList {
                filter: f,
                page: page(),
            },
        )
        .unwrap();
        assert_eq!(total, Some(1));
        assert_eq!(rows[0]["hours"], 1.5);
        let q = api.query_of("/time_entries.json");
        for (k, v) in [
            ("f[]", "project_id"),
            ("op[project_id]", "="),
            ("v[project_id][]", "1"),
            ("f[]", "user_id"),
            ("v[user_id][]", "me"),
            ("f[]", "issue_id"),
            ("v[issue_id][]", "7"),
            ("f[]", "activity_id"),
            ("v[activity_id][]", "9"),
            ("f[]", "spent_on"),
            ("op[spent_on]", "><"),
            ("v[spent_on][]", "2026-03-01"),
            ("v[spent_on][]", "2026-03-31"),
            ("offset", "0"),
            ("limit", "25"),
        ] {
            assert!(has(&q, k, v), "missing {k}={v} in {q:?}");
        }
    }

    #[test]
    fn time_list_open_ended_dates_use_one_sided_operators() {
        let api = Fake::default().list("/time_entries.json", "time_entries", vec![]);
        let only = |from: Option<&str>, to: Option<&str>| {
            let f = TimeFilter {
                from: from.map(Into::into),
                to: to.map(Into::into),
                ..Default::default()
            };
            read(
                &api,
                &Request::TimeList {
                    filter: f,
                    page: page(),
                },
            )
            .unwrap();
            api.query_of("/time_entries.json")
        };
        let q = only(Some("2026-03-01"), None);
        assert!(has(&q, "op[spent_on]", ">=") && has(&q, "v[spent_on][]", "2026-03-01"));
        let q = only(None, Some("2026-03-31"));
        assert!(has(&q, "op[spent_on]", "<=") && has(&q, "v[spent_on][]", "2026-03-31"));
    }

    #[test]
    fn time_list_rejects_bad_dates_and_issues_before_asking_the_server() {
        let api = Fake::default();
        for f in [
            TimeFilter {
                from: Some("yesterday".into()),
                ..Default::default()
            },
            TimeFilter {
                to: Some("2026-3-1".into()),
                ..Default::default()
            },
            TimeFilter {
                issue: Some("abc".into()),
                ..Default::default()
            },
            TimeFilter {
                from: Some("2026-04-01".into()),
                to: Some("2026-03-01".into()),
                ..Default::default()
            },
        ] {
            let e = read(
                &api,
                &Request::TimeList {
                    filter: f,
                    page: page(),
                },
            )
            .unwrap_err();
            assert_eq!(e.exit_code(), 2, "{}", e.code);
        }
        assert!(api.calls.borrow().is_empty());
    }

    #[test]
    fn unknown_activity_name_lists_the_alternatives() {
        let api = Fake::default().list(
            "/enumerations/time_entry_activities.json",
            "time_entry_activities",
            activities(),
        );
        let f = TimeFilter {
            activity: Some("Testing".into()),
            ..Default::default()
        };
        let e = read(
            &api,
            &Request::TimeList {
                filter: f,
                page: page(),
            },
        )
        .unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("unknown_ref", 5));
        assert_eq!(e.details["allowed"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn time_get_and_activities() {
        let api = Fake::default()
            .get(
                "/time_entries/3.json",
                json!({"time_entry": entry(3, (5, "Mock User"), (1, "Alpha"), "Development", 0.25, "2026-03-02")}),
            )
            .list(
                "/enumerations/time_entry_activities.json",
                "time_entry_activities",
                activities(),
            )
            .get(
                "/enumerations/time_entry_activities.json",
                json!({"time_entry_activities": activities()}),
            );
        let (v, _) = read(&api, &Request::TimeGet { id: 3 }).unwrap();
        assert_eq!(
            (v["id"].as_u64(), v["hours"].as_f64()),
            (Some(3), Some(0.25))
        );
        let (v, _) = read(&api, &Request::TimeActivityList).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(
            read(&api, &Request::TimeGet { id: 99 }).unwrap_err().code,
            "not_found"
        );
    }

    // ---- time summary ----

    fn many(n: u64) -> Vec<Value> {
        (1..=n)
            .map(|i| {
                let (u, name) = if i % 2 == 0 {
                    (5, "Mock User")
                } else {
                    (8, "Ann Lee")
                };
                entry(
                    i,
                    (u, name),
                    (1, "Alpha"),
                    "Development",
                    0.5,
                    &format!("2026-03-{:02}", (i % 28) + 1),
                )
            })
            .collect()
    }
    fn summary(api: &Fake, by: Option<&str>, max: usize) -> (Value, Option<usize>) {
        read(
            api,
            &Request::TimeSummary {
                filter: TimeFilter::default(),
                by: by.map(Into::into),
                max_entries: max,
            },
        )
        .unwrap()
    }

    #[test]
    fn summary_pages_through_every_entry_before_claiming_completeness() {
        let api = Fake::default().list("/time_entries.json", "time_entries", many(230));
        let (v, total) = summary(&api, Some("user"), 5000);
        assert_eq!(total, None);
        assert_eq!(v["entries"], 230);
        assert_eq!(v["total_hours"], 115.0);
        assert_eq!(v["complete"], true);
        assert_eq!(v["sections"]["entries"]["complete"], true);
        let g = v["groups"].as_array().unwrap();
        assert_eq!(g.len(), 2);
        let ann = g.iter().find(|x| x["key"] == "Ann Lee").unwrap();
        assert_eq!(
            (
                ann["id"].as_u64(),
                ann["hours"].as_f64(),
                ann["entries"].as_u64()
            ),
            (Some(8), Some(57.5), Some(115))
        );
    }

    #[test]
    fn summary_over_the_cap_is_incomplete_and_says_how_much_is_missing() {
        let api = Fake::default().list("/time_entries.json", "time_entries", many(230));
        let (v, _) = summary(&api, None, 100);
        assert_eq!(v["complete"], false);
        assert_eq!(v["entries"], 100);
        assert_eq!(v["total_hours"], 50.0);
        assert_eq!(v["sections"]["entries"]["total"], 230);
        assert_eq!(v["sections"]["entries"]["omitted"], 130);
        assert_eq!(v["sections"]["entries"]["complete"], false);
    }

    #[test]
    fn summary_sums_hundredths_without_float_drift_and_groups_by_day_ascending() {
        let rows = vec![
            entry(1, (5, "A"), (1, "Alpha"), "Development", 0.1, "2026-03-02"),
            entry(2, (5, "A"), (1, "Alpha"), "Development", 0.2, "2026-03-02"),
            entry(3, (5, "A"), (2, "Beta"), "Design", 1.25, "2026-03-01"),
        ];
        let api = Fake::default().list("/time_entries.json", "time_entries", rows);
        let (v, _) = summary(&api, Some("date"), 5000);
        assert_eq!(v["total_hours"], 1.55);
        let keys: Vec<&str> = v["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, ["2026-03-01", "2026-03-02"]);
        assert_eq!(v["groups"][1]["hours"], 0.3);
        let (v, _) = summary(&api, Some("project"), 5000);
        assert_eq!(v["groups"][0]["key"], "Beta", "largest group first");
        let (v, _) = summary(&api, Some("activity"), 5000);
        assert_eq!(v["groups"][0]["key"], "Design");
    }

    #[test]
    fn summary_rejects_an_unknown_grouping_and_a_zero_cap() {
        let api = Fake::default();
        let bad = |by: Option<&str>, max| {
            read(
                &api,
                &Request::TimeSummary {
                    filter: TimeFilter::default(),
                    by: by.map(Into::into),
                    max_entries: max,
                },
            )
            .unwrap_err()
        };
        let e = bad(Some("week"), 10);
        assert_eq!(e.code, "invalid_group_by");
        assert!(
            e.details["allowed"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == "user")
        );
        assert_eq!(bad(None, 0).code, "invalid_max_entries");
    }

    // ---- versions and categories: reads ----

    #[test]
    fn version_list_is_project_scoped_and_windowed_locally() {
        let vs: Vec<Value> = (1..=3)
            .map(|i| json!({"id": i, "name": format!("v{i}"), "status": "open", "sharing": "none", "due_date": null}))
            .collect();
        let api = Fake::default().get(
            "/projects/alpha/versions.json",
            json!({"versions": vs, "total_count": 3}),
        );
        let (v, total) = read(
            &api,
            &Request::VersionList {
                project: "alpha".into(),
                page: Paging {
                    offset: 1,
                    limit: 1,
                },
            },
        )
        .unwrap();
        assert_eq!(total, Some(3));
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!(v[0]["name"], "v2");
        let q = api.query_of("/projects/alpha/versions.json");
        assert!(
            !q.iter().any(|(k, _)| k == "offset" || k == "limit"),
            "the Server does not page versions: {q:?}"
        );
    }

    #[test]
    fn version_get_by_id_needs_no_project_and_by_name_needs_one() {
        let api = Fake::default()
            .get(
                "/versions/9.json",
                json!({"version": {"id": 9, "name": "1.0", "status": "open", "sharing": "none", "due_date": "2026-06-30", "spent_hours": 3.5}}),
            )
            .get(
                "/projects/alpha/versions.json",
                json!({"versions": [{"id": 9, "name": "1.0"}, {"id": 10, "name": "1.0.1"}], "total_count": 2}),
            )
            .get("/versions/1.json", json!({"version": {"id": 1, "name": "x"}}));
        let get = |v: &str, p: Option<&str>| {
            read(
                &api,
                &Request::VersionGet {
                    version: v.into(),
                    project: p.map(Into::into),
                },
            )
        };
        assert_eq!(get("9", None).unwrap().0["due_date"], "2026-06-30");
        assert_eq!(api.requests_to("/projects/alpha/versions.json"), 0);
        assert_eq!(get("1.0", Some("alpha")).unwrap().0["id"], 9);
        let e = get("1.0", None).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("project_required", 2));
        assert_eq!(
            get("1", Some("alpha")).unwrap().0["id"],
            1,
            "a number is an id, never a name"
        );
    }

    #[test]
    fn category_list_and_get_by_name() {
        let cats = json!({"issue_categories": [{"id": 4, "name": "UI", "project": {"id": 1, "name": "Alpha"}, "assigned_to": {"id": 8, "name": "Ann Lee"}}, {"id": 5, "name": "API"}], "total_count": 2});
        let api = Fake::default()
            .get("/projects/alpha/issue_categories.json", cats)
            .get(
                "/issue_categories/4.json",
                json!({"issue_category": {"id": 4, "name": "UI", "assigned_to": {"id": 8, "name": "Ann Lee"}}}),
            );
        let (v, total) = read(
            &api,
            &Request::CategoryList {
                project: "alpha".into(),
                page: page(),
            },
        )
        .unwrap();
        assert_eq!((v.as_array().unwrap().len(), total), (2, Some(2)));
        let (v, _) = read(
            &api,
            &Request::CategoryGet {
                category: "ui".into(),
                project: Some("alpha".into()),
            },
        )
        .unwrap();
        assert_eq!(v["assigned_to"]["name"], "Ann Lee");
        let e = read(
            &api,
            &Request::CategoryGet {
                category: "Nope".into(),
                project: Some("alpha".into()),
            },
        )
        .unwrap_err();
        assert_eq!(e.code, "unknown_ref");
    }

    // ---- writes ----

    use crate::ops::{CategoryWrite, TimeWrite, VersionWrite};

    fn tw() -> TimeWrite {
        TimeWrite::default()
    }
    fn stored(id: u64, hours: f64, comments: &str) -> Value {
        json!({"time_entry": {"id": id, "project": {"id": 1, "name": "Alpha"}, "issue": {"id": 7},
            "user": {"id": 5, "name": "Mock User"}, "activity": {"id": 9, "name": "Development"},
            "hours": hours, "comments": comments, "spent_on": "2026-03-02"}})
    }
    fn log(w: TimeWrite) -> Request {
        Request::TimeLog(w)
    }
    fn full_log() -> TimeWrite {
        TimeWrite {
            issue: Some("7".into()),
            hours: Some("1.5".into()),
            activity: Some("development".into()),
            date: Some("2026-03-02".into()),
            comments: Some("fix".into()),
            ..tw()
        }
    }

    #[test]
    fn log_time_sends_decimal_hours_resolves_the_activity_and_verifies_by_reload() {
        let api = Fake::default()
            .list(
                "/enumerations/time_entry_activities.json",
                "time_entry_activities",
                activities(),
            )
            .replies(stored(31, 1.5, "fix"))
            .get("/time_entries/31.json", stored(31, 1.5, "fix"));
        let out = execute_write(&api, &log(full_log())).unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "POST".into(),
                "/time_entries.json".into(),
                json!({"time_entry": {"issue_id": 7, "hours": 1.5, "activity_id": 9, "spent_on": "2026-03-02", "comments": "fix"}})
            )]
        );
        assert_eq!(out["id"], 31);
        assert_eq!(out["verified"], true);
        assert_eq!(
            out["changed"],
            json!(["issue", "hours", "activity", "date", "comments"])
        );
    }

    #[test]
    fn log_time_is_not_verified_when_the_server_stored_something_else() {
        let api = Fake::default()
            .list(
                "/enumerations/time_entry_activities.json",
                "time_entry_activities",
                activities(),
            )
            .replies(stored(31, 1.5, "fix"))
            .get("/time_entries/31.json", stored(31, 1.0, "fix"));
        let out = execute_write(&api, &log(full_log())).unwrap();
        assert_eq!(out["verified"], false);
        assert_eq!(out["mismatched"], json!(["hours"]));
    }

    #[test]
    fn log_time_is_unknown_when_the_reload_fails_and_ambiguous_timeouts_are_never_retried() {
        let api = Fake::default()
            .list(
                "/enumerations/time_entry_activities.json",
                "time_entry_activities",
                activities(),
            )
            .replies(stored(31, 1.5, "fix"));
        assert_eq!(
            execute_write(&api, &log(full_log())).unwrap()["verified"],
            "unknown"
        );
        let api = Fake::default()
            .list(
                "/enumerations/time_entry_activities.json",
                "time_entry_activities",
                activities(),
            )
            .times_out();
        let e = execute_write(&api, &log(full_log())).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_write", 9));
        assert_eq!(api.sent().len(), 1, "one attempt, no blind retry");
    }

    #[test]
    fn log_time_prechecks_run_before_any_request() {
        let bad = |w: TimeWrite| precheck(&log(w)).unwrap_err();
        let ok = full_log;
        assert_eq!(
            bad(TimeWrite {
                hours: None,
                ..ok()
            })
            .code,
            "missing_field"
        );
        assert_eq!(
            bad(TimeWrite {
                issue: None,
                ..ok()
            })
            .code,
            "missing_field",
            "needs an issue or a project"
        );
        for h in ["1:30", "abc", "-1", "NaN", ""] {
            assert_eq!(
                bad(TimeWrite {
                    hours: Some(h.into()),
                    ..ok()
                })
                .code,
                "invalid_hours",
                "{h}"
            );
        }
        assert_eq!(
            bad(TimeWrite {
                date: Some("today".into()),
                ..ok()
            })
            .code,
            "invalid_date"
        );
        assert_eq!(
            bad(TimeWrite {
                issue: Some("x".into()),
                ..ok()
            })
            .code,
            "invalid_issue"
        );
        assert_eq!(
            bad(TimeWrite {
                comments: Some("x".repeat(1025)),
                ..ok()
            })
            .code,
            "comments_too_long"
        );
        assert!(
            precheck(&log(TimeWrite {
                issue: None,
                project: Some("alpha".into()),
                ..ok()
            }))
            .is_ok()
        );
        assert_eq!(
            precheck(&Request::TimeUpdate { id: 1, w: tw() })
                .unwrap_err()
                .code,
            "no_changes"
        );
    }

    #[test]
    fn update_time_sends_only_supplied_fields_and_can_clear_comments() {
        let api = Fake::default().get("/time_entries/31.json", stored(31, 2.0, ""));
        let out = execute_write(
            &api,
            &Request::TimeUpdate {
                id: 31,
                w: TimeWrite {
                    hours: Some("2".into()),
                    comments: Some(String::new()),
                    ..tw()
                },
            },
        )
        .unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "PUT".into(),
                "/time_entries/31.json".into(),
                json!({"time_entry": {"hours": 2.0, "comments": ""}})
            )]
        );
        assert_eq!(
            (out["changed"].clone(), out["verified"].clone()),
            (json!(["hours", "comments"]), json!(true))
        );
    }

    #[test]
    fn delete_is_verified_only_when_the_server_no_longer_has_it() {
        let gone = Fake::default();
        let out = execute_write(&gone, &Request::TimeDelete { id: 31 }).unwrap();
        assert_eq!(
            gone.sent(),
            vec![("DELETE".into(), "/time_entries/31.json".into(), Value::Null)]
        );
        assert_eq!(
            (out["id"].clone(), out["verified"].clone()),
            (json!(31), json!(true))
        );
        let still = Fake::default().get("/time_entries/31.json", stored(31, 1.0, ""));
        assert_eq!(
            execute_write(&still, &Request::TimeDelete { id: 31 }).unwrap()["verified"],
            false
        );
    }

    fn vw() -> VersionWrite {
        VersionWrite::default()
    }
    fn stored_version(v: Value) -> Value {
        let mut base = json!({"id": 9, "name": "1.0", "description": "", "status": "open", "sharing": "none", "due_date": null});
        for (k, x) in v.as_object().unwrap() {
            base[k] = x.clone();
        }
        json!({"version": base})
    }

    #[test]
    fn version_create_sends_supplied_fields_to_the_project_and_catches_a_dropped_sharing() {
        let req = Request::VersionCreate {
            project: "alpha".into(),
            w: VersionWrite {
                name: Some("2.0".into()),
                status: Some("locked".into()),
                sharing: Some("system".into()),
                due: Some("2026-09-01".into()),
                ..vw()
            },
        };
        let api = Fake::default()
            .replies(stored_version(json!({"id": 9, "name": "2.0"})))
            .get(
                "/versions/9.json",
                stored_version(
                    json!({"name": "2.0", "status": "locked", "sharing": "none", "due_date": "2026-09-01"}),
                ),
            );
        let out = execute_write(&api, &req).unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "POST".into(),
                "/projects/alpha/versions.json".into(),
                json!({"version": {"name": "2.0", "status": "locked", "sharing": "system", "due_date": "2026-09-01"}})
            )]
        );
        assert_eq!(
            out["verified"], false,
            "Redmine silently drops a sharing the project may not use"
        );
        assert_eq!(out["mismatched"], json!(["sharing"]));
    }

    #[test]
    fn version_update_by_name_clears_the_due_date_with_none() {
        let api = Fake::default()
            .get(
                "/projects/alpha/versions.json",
                json!({"versions": [{"id": 9, "name": "1.0"}]}),
            )
            .get(
                "/versions/9.json",
                stored_version(json!({"due_date": null})),
            );
        let out = execute_write(
            &api,
            &Request::VersionUpdate {
                version: "1.0".into(),
                project: Some("alpha".into()),
                w: VersionWrite {
                    due: Some("none".into()),
                    ..vw()
                },
            },
        )
        .unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "PUT".into(),
                "/versions/9.json".into(),
                json!({"version": {"due_date": ""}})
            )]
        );
        assert_eq!(out["verified"], true);
    }

    #[test]
    fn version_values_are_validated_locally() {
        let create = |w: VersionWrite| Request::VersionCreate {
            project: "alpha".into(),
            w,
        };
        let code = |w: VersionWrite| precheck(&create(w)).unwrap_err();
        assert_eq!(code(vw()).code, "missing_field");
        let e = code(VersionWrite {
            name: Some("x".into()),
            status: Some("done".into()),
            ..vw()
        });
        assert_eq!(e.code, "invalid_status");
        assert_eq!(e.details["allowed"], json!(["open", "locked", "closed"]));
        let e = code(VersionWrite {
            name: Some("x".into()),
            sharing: Some("all".into()),
            ..vw()
        });
        assert_eq!(e.code, "invalid_sharing");
        assert_eq!(
            code(VersionWrite {
                name: Some("x".into()),
                due: Some("soon".into()),
                ..vw()
            })
            .code,
            "invalid_date"
        );
        assert_eq!(
            precheck(&Request::VersionUpdate {
                version: "9".into(),
                project: None,
                w: vw()
            })
            .unwrap_err()
            .code,
            "no_changes"
        );
    }

    #[test]
    fn version_delete_by_id_needs_no_lookup_and_is_destructive_only_by_verified_absence() {
        let req = Request::VersionDelete {
            version: "9".into(),
            project: None,
        };
        assert!(!plan_reads(&req));
        let api = Fake::default();
        let out = execute_write(&api, &req).unwrap();
        assert_eq!(
            api.sent(),
            vec![("DELETE".into(), "/versions/9.json".into(), Value::Null)]
        );
        assert_eq!(out["verified"], true);
        assert!(plan_reads(&Request::VersionDelete {
            version: "1.0".into(),
            project: Some("alpha".into())
        }));
    }

    #[test]
    fn category_create_resolves_the_assignee_among_project_members() {
        let api = Fake::default()
            .get("/projects/alpha.json", json!({"project": {"id": 1}}))
            .list(
                "/projects/1/memberships.json",
                "memberships",
                vec![json!({"user": {"id": 8, "name": "Ann Lee"}})],
            )
            .replies(json!({"issue_category": {"id": 4}}))
            .get(
                "/issue_categories/4.json",
                json!({"issue_category": {"id": 4, "name": "UI", "assigned_to": {"id": 8, "name": "Ann Lee"}}}),
            );
        let out = execute_write(
            &api,
            &Request::CategoryCreate {
                project: "alpha".into(),
                w: CategoryWrite {
                    name: Some("UI".into()),
                    assignee: Some("Ann Lee".into()),
                },
            },
        )
        .unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "POST".into(),
                "/projects/alpha/issue_categories.json".into(),
                json!({"issue_category": {"name": "UI", "assigned_to_id": 8}})
            )]
        );
        assert_eq!(
            (out["id"].clone(), out["verified"].clone()),
            (json!(4), json!(true))
        );
    }

    #[test]
    fn category_update_clears_the_assignee_and_needs_a_name_or_assignee() {
        let api = Fake::default().get(
            "/issue_categories/4.json",
            json!({"issue_category": {"id": 4, "name": "UI"}}),
        );
        let out = execute_write(
            &api,
            &Request::CategoryUpdate {
                category: "4".into(),
                project: None,
                w: CategoryWrite {
                    name: None,
                    assignee: Some("none".into()),
                },
            },
        )
        .unwrap();
        assert_eq!(
            api.sent(),
            vec![(
                "PUT".into(),
                "/issue_categories/4.json".into(),
                json!({"issue_category": {"assigned_to_id": ""}})
            )]
        );
        assert_eq!(out["verified"], true);
        assert_eq!(
            precheck(&Request::CategoryUpdate {
                category: "4".into(),
                project: None,
                w: CategoryWrite::default()
            })
            .unwrap_err()
            .code,
            "no_changes"
        );
        assert_eq!(
            precheck(&Request::CategoryCreate {
                project: "alpha".into(),
                w: CategoryWrite::default()
            })
            .unwrap_err()
            .code,
            "missing_field"
        );
    }

    #[test]
    fn category_delete_reassigns_by_name_within_the_categorys_own_project() {
        let api = Fake::default()
            .get(
                "/issue_categories/4.json",
                json!({"issue_category": {"id": 4, "name": "UI", "project": {"id": 1, "name": "Alpha"}}}),
            )
            .list(
                "/projects/1/issue_categories.json",
                "issue_categories",
                vec![
                    json!({"id": 4, "name": "UI"}),
                    json!({"id": 5, "name": "API"}),
                ],
            );
        let req = Request::CategoryDelete {
            category: "4".into(),
            project: None,
            reassign_to: Some("api".into()),
        };
        assert!(plan_reads(&req));
        let p = plan(&api, &req).unwrap();
        assert_eq!(
            (p.method, p.path.as_str()),
            ("DELETE", "/issue_categories/4.json?reassign_to_id=5")
        );
        let gone = Fake::default();
        let plain = Request::CategoryDelete {
            category: "4".into(),
            project: None,
            reassign_to: None,
        };
        assert!(!plan_reads(&plain));
        let out = execute_write(&gone, &plain).unwrap();
        assert_eq!(gone.sent()[0].1, "/issue_categories/4.json");
        assert_eq!(out["verified"], true);
    }

    #[test]
    fn dry_run_plans_expose_the_request_without_sending_it() {
        let api = Fake::default().list(
            "/enumerations/time_entry_activities.json",
            "time_entry_activities",
            activities(),
        );
        let p = plan(&api, &log(full_log())).unwrap();
        assert_eq!((p.method, p.path.as_str()), ("POST", "/time_entries.json"));
        assert_eq!(p.body["time_entry"]["activity_id"], 9);
        assert!(api.sent().is_empty());
    }
}
