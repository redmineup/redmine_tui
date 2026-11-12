//! P1-3: project memberships and roles. List/get/add/update/remove memberships, role lookup and role/user resolution by
//! name or id. Pure over the `Api`/`WriteApi` seams. Request shapes follow Redmine 6.1 (see docs/compat-matrix.md).
use crate::ops::{Error, Request};
use crate::reads::{Api, named, project_ref, resolve, scrub};
use crate::resources::window;
use crate::rm;
use crate::session::map_err;
use crate::writes::{Plan, WriteApi};
use serde_json::{Value, json};

type Out = Result<(Value, Option<usize>), Error>;

fn srv(e: rm::Err) -> Error {
    map_err(e, false)
}

fn id_of(s: &str) -> Option<u64> {
    s.trim().trim_start_matches('#').parse().ok()
}

/// A membership as the CLI shows it: the Server's `user` or `group` key becomes one `principal`, so a caller never has to
/// know which of the two a member is. Inherited roles (from a group) keep their `inherited` flag.
fn normalize(m: &Value) -> Value {
    let (kind, who) = if m["group"].is_object() {
        ("group", &m["group"])
    } else {
        ("user", &m["user"])
    };
    scrub(&json!({"id": m["id"], "project": m["project"],
        "principal": {"type": kind, "id": who["id"], "name": who["name"]}, "roles": m["roles"]}))
}

fn member_of(v: &Value) -> Result<&Value, Error> {
    if v["membership"].is_null() {
        return Err(Error::new(
            "bad_response",
            "response has no 'membership'",
            12,
            false,
        ));
    }
    Ok(&v["membership"])
}

fn role_candidates(api: &dyn Api) -> Result<Vec<(u64, String)>, Error> {
    named(api, "/roles.json", "roles", &[])
}

/// All members of a project (the Server pages at 100; `named`'s sibling `list` fetches every page).
fn project_members(api: &dyn Api, slug: &str) -> Result<Vec<Value>, Error> {
    Ok(api
        .list(
            &format!("/projects/{slug}/memberships.json"),
            "memberships",
            &[],
            0,
            1000,
        )
        .map_err(srv)?
        .0)
}

/// A membership id: a number is the membership's own id (not a user id); a name is an exact member name in --project.
fn member_id(api: &dyn Api, member: &str, project: Option<&str>) -> Result<u64, Error> {
    if let Some(n) = id_of(member) {
        return Ok(n);
    }
    let Some(project) = project else {
        return Err(Error::validation(
            "project_required",
            &format!("member '{member}' is a name: pass --project (or use the membership id)"),
        ));
    };
    let slug = project_ref(api, project)?;
    let cands: Vec<(u64, String)> = project_members(api, &slug)?
        .iter()
        .filter_map(|m| {
            let n = normalize(m);
            Some((
                n["id"].as_u64()?,
                n["principal"]["name"].as_str()?.to_string(),
            ))
        })
        .collect();
    resolve("member", member, &cands)
}

pub fn read(api: &dyn Api, req: &Request) -> Out {
    match req {
        Request::RoleList { page } => {
            let (rows, _) = api
                .list("/roles.json", "roles", &[], 0, 1000)
                .map_err(srv)?;
            window(&rows, *page)
        }
        Request::RoleGet { role } => {
            let id = resolve("role", role, &role_candidates(api)?)?;
            let v = api.get(&format!("/roles/{id}.json"), &[]).map_err(srv)?;
            if v["role"].is_null() {
                return Err(Error::new(
                    "bad_response",
                    "response has no 'role'",
                    12,
                    false,
                ));
            }
            Ok((scrub(&v["role"]), None))
        }
        Request::MembershipList { project, page } => {
            let slug = project_ref(api, project)?;
            let (rows, total) = api
                .list(
                    &format!("/projects/{slug}/memberships.json"),
                    "memberships",
                    &[],
                    page.offset,
                    page.limit,
                )
                .map_err(srv)?;
            Ok((
                Value::Array(rows.iter().map(normalize).collect()),
                Some(total),
            ))
        }
        Request::MembershipGet { member, project } => {
            let id = member_id(api, member, project.as_deref())?;
            let v = api
                .get(&format!("/memberships/{id}.json"), &[])
                .map_err(srv)?;
            Ok((normalize(member_of(&v)?), None))
        }
        _ => Err(Error::new("internal", "not a membership read", 1, false)),
    }
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

fn missing(what: &str) -> Error {
    Error::validation("missing_field", &format!("membership needs {what}"))
}

/// Validation that needs no Server: runs before any connection is opened.
pub fn precheck(req: &Request) -> Result<(), Error> {
    match req {
        Request::MembershipAdd { user, roles, .. } => {
            if blank(user) {
                return Err(missing("--user (id, @me or a name)"));
            }
            if roles.is_empty() || roles.iter().any(|r| blank(r)) {
                return Err(missing("at least one --role"));
            }
            Ok(())
        }
        Request::MembershipUpdate { member, change, .. } => {
            if blank(member) {
                return Err(missing(
                    "the membership (an id, or an exact member name with --project)",
                ));
            }
            let all = [&change.replace, &change.add, &change.remove];
            if all.iter().all(|l| l.is_empty()) {
                return Err(Error::validation(
                    "no_changes",
                    "nothing to update: pass --role (replaces the whole set), --add-role or --remove-role",
                ));
            }
            if all.iter().any(|l| l.iter().any(|r| blank(r))) {
                return Err(missing("a role name or id after every role flag"));
            }
            let lower = |l: &[String]| -> Vec<String> {
                l.iter().map(|r| r.trim().to_lowercase()).collect()
            };
            let (add, remove) = (lower(&change.add), lower(&change.remove));
            if !change.replace.is_empty() && (!add.is_empty() || !remove.is_empty()) {
                return Err(Error::validation(
                    "conflicting_roles",
                    "--role replaces the whole role set: do not combine it with --add-role or --remove-role",
                ));
            }
            if add.iter().any(|r| remove.contains(r)) {
                return Err(Error::validation(
                    "conflicting_roles",
                    "a role is in both --add-role and --remove-role",
                ));
            }
            Ok(())
        }
        Request::MembershipRemove { member, .. } if blank(member) => Err(missing(
            "the membership (an id, or an exact member name with --project)",
        )),
        _ => Ok(()),
    }
}

fn unknown_role_id(id: u64, cands: &[(u64, String)]) -> Error {
    let mut e = Error::new(
        "unknown_ref",
        &format!("no role with id {id}; `role list` shows the roles that can be given"),
        5,
        false,
    );
    e.details = json!({"kind": "role", "input": id.to_string(),
        "allowed": cands.iter().map(|(i, n)| json!({"id": i, "name": n})).collect::<Vec<_>>()});
    e
}

/// Roles by id or exact name, in the order given and without duplicates. An id must be a role the Server lets
/// members have (its `roles.json`), so a typo is an error here and not a silently dropped role there.
fn resolve_roles(api: &dyn Api, inputs: &[String]) -> Result<Vec<(u64, String)>, Error> {
    resolve_roles_in(&role_candidates(api)?, inputs)
}

fn resolve_roles_in(
    cands: &[(u64, String)],
    inputs: &[String],
) -> Result<Vec<(u64, String)>, Error> {
    let mut out: Vec<(u64, String)> = vec![];
    for input in inputs {
        let id = match id_of(input) {
            Some(n) if cands.iter().any(|c| c.0 == n) => n,
            Some(n) => return Err(unknown_role_id(n, cands)),
            None => resolve("role", input, cands)?,
        };
        if !out.iter().any(|(i, _)| *i == id) {
            let name = cands
                .iter()
                .find(|c| c.0 == id)
                .map(|c| c.1.clone())
                .unwrap_or_default();
            out.push((id, name));
        }
    }
    Ok(out)
}

fn principal_of(m: &Value) -> Option<u64> {
    m["user"]["id"]
        .as_u64()
        .or_else(|| m["group"]["id"].as_u64())
}

/// A user (or group) id for `add`: a number is the principal's id, `@me` is the token's user, a name is looked up with
/// `users.json`. Redmine lets only administrators search users, so without that right a name works only for someone
/// who already is a member of the project; anything else is an explicit error, never a guess.
fn principal_id(api: &dyn Api, who: &str, members: &[Value]) -> Result<u64, Error> {
    let w = who.trim();
    if let Some(n) = id_of(w) {
        return Ok(n);
    }
    if matches!(w, "@me" | "me") {
        let v = api.get("/users/current.json", &[]).map_err(srv)?;
        return v["user"]["id"]
            .as_u64()
            .ok_or_else(|| Error::new("bad_response", "current user has no id", 12, false));
    }
    match crate::reads::user_ref(api, w) {
        Ok(id) => Ok(id.parse().unwrap_or(0)),
        Err(e) if e.code == "server_denied" => {
            let cands: Vec<(u64, String)> = members
                .iter()
                .filter_map(|m| {
                    Some((
                        principal_of(m)?,
                        normalize(m)["principal"]["name"].as_str()?.to_string(),
                    ))
                })
                .collect();
            match resolve("user", w, &cands) {
                Err(x) if x.code == "unknown_ref" => {
                    let mut e = Error::new(
                        "user_lookup_unavailable",
                        &format!(
                            "cannot look up user '{w}' by name: Redmine lets only administrators search users, and '{w}' is not a member of this project yet; pass the numeric user id"
                        ),
                        4,
                        false,
                    );
                    e.details = json!({"input": w, "action": "use the user id (Administration > Users, or the user's profile URL); a group is added by its id the same way"});
                    Err(e)
                }
                other => other,
            }
        }
        Err(e) => Err(e),
    }
}

fn already_member(m: &Value) -> Error {
    let n = normalize(m);
    let mut e = Error::new(
        "already_member",
        &format!(
            "'{}' is already a member of this project (membership {})",
            n["principal"]["name"].as_str().unwrap_or("?"),
            n["id"]
        ),
        7,
        false,
    );
    e.details = json!({"membership": n["id"], "roles": n["roles"],
        "action": "change the roles with `membership update`"});
    e
}

fn ids(roles: &[(u64, String)]) -> Vec<u64> {
    roles.iter().map(|r| r.0).collect()
}

fn names(roles: &[(u64, String)]) -> Vec<String> {
    roles.iter().map(|r| r.1.clone()).collect()
}

pub fn plan(api: &dyn Api, req: &Request) -> Result<Plan, Error> {
    precheck(req)?;
    match req {
        Request::MembershipAdd {
            project,
            user,
            roles,
        } => {
            let slug = project_ref(api, project)?;
            let roles = resolve_roles(api, roles)?;
            let members = project_members(api, &slug)?;
            let uid = principal_id(api, user, &members)?;
            if let Some(m) = members.iter().find(|m| principal_of(m) == Some(uid)) {
                return Err(already_member(m));
            }
            Ok(Plan {
                method: "POST",
                path: format!("/projects/{slug}/memberships.json"),
                body: json!({"membership": {"user_id": uid, "role_ids": ids(&roles)}}),
                changed: vec!["user".into(), "roles".into()],
                preview: Some(json!({"principal_id": uid, "roles": names(&roles)})),
            })
        }
        Request::MembershipUpdate {
            member,
            project,
            change,
        } => {
            let shown = current_member(api, member, project.as_deref())?;
            let target = target_roles(&role_candidates(api)?, &shown, change)?;
            let id = shown["id"].as_u64().unwrap_or(0);
            let inherited: Vec<Value> = shown["roles"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|r| r["inherited"].as_bool() == Some(true))
                        .map(scrub)
                        .collect()
                })
                .unwrap_or_default();
            let after: Vec<Value> = inherited
                .into_iter()
                .chain(target.iter().map(|r| role_obj(r.0, &r.1, false)))
                .collect();
            let n = normalize(&shown);
            Ok(Plan {
                method: "PUT",
                path: format!("/memberships/{id}.json"),
                body: json!({"membership": {"role_ids": ids(&target)}}),
                changed: vec!["roles".into()],
                preview: Some(json!({"membership": id, "principal": n["principal"],
                    "before": n["roles"], "after": after})),
            })
        }
        Request::MembershipRemove { member, project } => {
            let shown = current_member(api, member, project.as_deref())?;
            let id = shown["id"].as_u64().unwrap_or(0);
            Ok(Plan {
                method: "DELETE",
                path: format!("/memberships/{id}.json"),
                body: Value::Null,
                changed: vec![],
                preview: Some(json!({"removes": normalize(&shown)})),
            })
        }
        _ => Err(Error::new("internal", "not a membership write", 1, false)),
    }
}

fn current_member(api: &dyn Api, member: &str, project: Option<&str>) -> Result<Value, Error> {
    let id = member_id(api, member, project)?;
    let v = api
        .get(&format!("/memberships/{id}.json"), &[])
        .map_err(srv)?;
    Ok(member_of(&v)?.clone())
}

fn role_obj(id: u64, name: &str, inherited: bool) -> Value {
    if inherited {
        json!({"id": id, "name": name, "inherited": true})
    } else {
        json!({"id": id, "name": name})
    }
}

/// The role set an update asks for, from the roles the member holds now. `--role` is the whole new set; otherwise the
/// directly held roles plus `add` minus `remove`. Inherited roles (from a group) can neither be set nor removed here.
fn target_roles(
    cands: &[(u64, String)],
    shown: &Value,
    c: &crate::ops::RoleChange,
) -> Result<Vec<(u64, String)>, Error> {
    let inherited = inherited_ids_of(shown);
    let held: Vec<(u64, String)> = shown["roles"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|r| r["inherited"].as_bool() != Some(true))
                .filter_map(|r| Some((r["id"].as_u64()?, rm::s(&r["name"]))))
                .collect()
        })
        .unwrap_or_default();
    let target = if !c.replace.is_empty() {
        resolve_roles_in(cands, &c.replace)?
    } else {
        let mut t = held.clone();
        for r in resolve_roles_in(cands, &c.remove)? {
            if inherited.contains(&r.0) && !held.iter().any(|h| h.0 == r.0) {
                let mut e = Error::validation(
                    "inherited_role",
                    &format!(
                        "role '{}' is inherited from a group and cannot be removed from this membership",
                        r.1
                    ),
                );
                e.details = json!({"role": r.1, "action": "change the group's membership, or remove the member"});
                return Err(e);
            }
            if !held.iter().any(|h| h.0 == r.0) {
                let mut e = Error::validation(
                    "role_not_held",
                    &format!("the member does not have role '{}'", r.1),
                );
                e.details = json!({"held": names(&held)});
                return Err(e);
            }
            t.retain(|x| x.0 != r.0);
        }
        for r in resolve_roles_in(cands, &c.add)? {
            if !t.iter().any(|x| x.0 == r.0) {
                t.push(r);
            }
        }
        t
    };
    if target.is_empty() {
        return Err(Error::validation(
            "no_roles_left",
            "a membership needs at least one role: use `membership remove` to remove the member",
        ));
    }
    let (mut a, mut b) = (ids(&target), ids(&held));
    a.sort_unstable();
    b.sort_unstable();
    if a == b {
        return Err(Error::validation(
            "no_changes",
            "the member already has exactly these roles; nothing to update",
        ));
    }
    Ok(target)
}

fn srv_w(e: rm::Err) -> Error {
    map_err(e, true)
}

fn role_ids_of(m: &Value) -> Vec<u64> {
    m["roles"]
        .as_array()
        .map(|a| a.iter().filter_map(|r| r["id"].as_u64()).collect())
        .unwrap_or_default()
}

fn inherited_ids_of(m: &Value) -> Vec<u64> {
    m["roles"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|r| r["inherited"].as_bool() == Some(true))
                .filter_map(|r| r["id"].as_u64())
                .collect()
        })
        .unwrap_or_default()
}

/// Do the roles on the reloaded membership equal the ones that were sent, plus whatever is inherited from a group?
fn roles_match(shown: &Value, sent: &[u64]) -> bool {
    let mut want: Vec<u64> = sent.to_vec();
    want.extend(inherited_ids_of(shown));
    want.sort_unstable();
    want.dedup();
    let mut have = role_ids_of(shown);
    have.sort_unstable();
    have.dedup();
    want == have
}

fn reload(api: &dyn WriteApi, id: u64) -> Option<Value> {
    let v = api.get(&format!("/memberships/{id}.json"), &[]).ok()?;
    (!v["membership"].is_null()).then(|| v["membership"].clone())
}

pub fn execute_write(api: &dyn WriteApi, req: &Request) -> Result<Value, Error> {
    let p = plan(api, req)?;
    match req {
        Request::MembershipAdd { .. } => {
            let r = api.post(&p.path, p.body.clone()).map_err(srv_w)?;
            let id = r["membership"]["id"].as_u64().ok_or_else(|| {
                Error::new(
                    "bad_response",
                    "the Server accepted the membership but returned no id; list the project's members to check",
                    12,
                    false,
                )
            })?;
            let uid = p.body["membership"]["user_id"].as_u64().unwrap_or(0);
            let sent: Vec<u64> = p.body["membership"]["role_ids"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            let reloaded = reload(api, id);
            let shown = normalize(reloaded.as_ref().unwrap_or(&r["membership"]));
            let mut out = json!({"id": id, "principal": shown["principal"], "roles": shown["roles"],
                "changed": p.changed});
            let mut bad = vec![];
            match &reloaded {
                None => out["verified"] = json!("unknown"),
                Some(m) => {
                    if principal_of(m) != Some(uid) {
                        bad.push("user");
                    }
                    if !roles_match(m, &sent) {
                        bad.push("roles");
                    }
                    out["verified"] = json!(bad.is_empty());
                }
            }
            if !bad.is_empty() {
                out["mismatched"] = json!(bad);
                out["requested_roles"] = p
                    .preview
                    .as_ref()
                    .map_or(Value::Null, |v| v["roles"].clone());
            }
            Ok(out)
        }
        Request::MembershipUpdate { .. } => {
            let pv = p.preview.clone().unwrap_or(Value::Null);
            let id = pv["membership"].as_u64().unwrap_or(0);
            api.put(&p.path, p.body.clone()).map_err(srv_w)?;
            let sent: Vec<u64> = p.body["membership"]["role_ids"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            let reloaded = reload(api, id);
            let mut out = json!({"id": id, "principal": pv["principal"], "before": pv["before"],
                "changed": p.changed});
            match &reloaded {
                None => {
                    out["after"] = Value::Null;
                    out["verified"] = json!("unknown");
                }
                Some(m) => {
                    out["after"] = normalize(m)["roles"].clone();
                    let ok = roles_match(m, &sent);
                    out["verified"] = json!(ok);
                    if !ok {
                        out["mismatched"] = json!(["roles"]);
                        out["requested_roles"] = pv["after"].clone();
                    }
                }
            }
            Ok(out)
        }
        Request::MembershipRemove { .. } => {
            let pv = p.preview.clone().unwrap_or(Value::Null);
            api.delete(&p.path).map_err(|e| match e {
                rm::Err::Http(422, t) if t.is_empty() || t == "{}" => Error::new(
                    "rejected_by_server",
                    "the Server refused to remove the member: a role is inherited from a group, or one of its roles is one you may not manage",
                    2,
                    false,
                ),
                e => srv_w(e),
            })?;
            Ok(json!({"id": pv["removes"]["id"], "removed": pv["removes"],
                "verified": crate::writes::gone(api, &p.path).json()}))
        }
        _ => Err(Error::new("internal", "not a membership write", 1, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{Paging, RoleChange};
    use crate::rm;
    use serde_json::json;
    use std::cell::RefCell;

    #[derive(Clone)]
    struct M {
        id: u64,
        group: bool,
        uid: u64,
        name: &'static str,
        roles: Vec<(u64, bool)>,
    }

    const ROLES: &[(u64, &str)] = &[
        (3, "Manager"),
        (4, "Developer"),
        (5, "Reporter"),
        (6, "Developer (external)"),
        (7, "Auditor"),
    ];
    const USERS: &[(u64, &str, &str)] = &[
        (5, "mock", "Mock User"),
        (8, "ann", "Ann Lee"),
        (10, "newhire", "New Hire"),
    ];

    fn role_name(id: u64) -> &'static str {
        ROLES.iter().find(|r| r.0 == id).map_or("?", |r| r.1)
    }

    type Write = (String, String, Value);

    /// A tiny Redmine: roles, project `alpha` (id 1) memberships, administrator-only /users.json.
    struct Srv {
        members: RefCell<Vec<M>>,
        admin: bool,
        /// Roles the API user may not manage: Redmine drops them silently on create and update.
        unmanaged: Vec<u64>,
        post_err: Option<fn() -> rm::Err>,
        put_err: Option<fn() -> rm::Err>,
        delete_err: Option<fn() -> rm::Err>,
        /// Answers 204 to a delete but keeps the member.
        keep: bool,
        no_reload: bool,
        writes: RefCell<Vec<Write>>,
        next: RefCell<u64>,
    }
    impl Srv {
        fn new() -> Srv {
            let m = |id, group, uid, name, roles: &[(u64, bool)]| M {
                id,
                group,
                uid,
                name,
                roles: roles.to_vec(),
            };
            Srv {
                members: RefCell::new(vec![
                    m(1, false, 5, "Mock User", &[(3, false)]),
                    m(2, false, 8, "Ann Lee", &[(4, false), (5, false)]),
                    m(3, true, 20, "Support Team", &[(5, false)]),
                    m(4, false, 9, "Other Person", &[(4, false), (5, true)]),
                ]),
                admin: false,
                unmanaged: vec![],
                post_err: None,
                put_err: None,
                delete_err: None,
                keep: false,
                no_reload: false,
                writes: RefCell::new(vec![]),
                next: RefCell::new(100),
            }
        }
        fn json(&self, m: &M) -> Value {
            let key = if m.group { "group" } else { "user" };
            json!({"id": m.id, "project": {"id": 1, "name": "Alpha"}, key: {"id": m.uid, "name": m.name},
                "roles": m.roles.iter().map(|(r, inh)| if *inh {json!({"id": r, "name": role_name(*r), "inherited": true})} else {json!({"id": r, "name": role_name(*r)})}).collect::<Vec<_>>()})
        }
        fn writes(&self) -> Vec<Write> {
            self.writes.borrow().clone()
        }
    }
    fn not_found() -> rm::Err {
        rm::Err::Http(404, String::new())
    }
    impl Api for Srv {
        fn get(&self, p: &str, _: &[(&str, String)]) -> Result<Value, rm::Err> {
            if p == "/users/current.json" {
                return Ok(json!({"user": {"id": 5, "login": "mock"}}));
            }
            if let Some(id) = p
                .strip_prefix("/roles/")
                .and_then(|r| r.strip_suffix(".json"))
            {
                let id: u64 = id.parse().map_err(|_| not_found())?;
                let (_, n) = ROLES.iter().find(|r| r.0 == id).ok_or_else(not_found)?;
                return Ok(
                    json!({"role": {"id": id, "name": n, "assignable": true, "issues_visibility": "all", "permissions": ["view_issues", "add_issues"]}}),
                );
            }
            if let Some(id) = p
                .strip_prefix("/memberships/")
                .and_then(|r| r.strip_suffix(".json"))
            {
                if self.no_reload && !self.writes.borrow().is_empty() {
                    return Err(rm::Err::Net("gone".into()));
                }
                let id: u64 = id.parse().map_err(|_| not_found())?;
                let ms = self.members.borrow();
                let m = ms.iter().find(|m| m.id == id).ok_or_else(not_found)?;
                return Ok(json!({"membership": self.json(m)}));
            }
            Err(not_found())
        }
        fn list(
            &self,
            p: &str,
            _key: &str,
            q: &[(&str, String)],
            offset: usize,
            limit: usize,
        ) -> Result<(Vec<Value>, usize), rm::Err> {
            let page = |rows: Vec<Value>| {
                let n = rows.len();
                (rows.into_iter().skip(offset).take(limit).collect(), n)
            };
            match p {
                "/roles.json" => Ok(page(
                    ROLES
                        .iter()
                        .map(|(i, n)| json!({"id": i, "name": n}))
                        .collect(),
                )),
                "/projects/alpha/memberships.json" => Ok(page(
                    self.members.borrow().iter().map(|m| self.json(m)).collect(),
                )),
                "/users.json" if !self.admin => Err(rm::Err::Http(403, String::new())),
                "/users.json" => {
                    let name = q
                        .iter()
                        .find(|(k, _)| *k == "name")
                        .map_or("", |(_, v)| v.as_str())
                        .to_lowercase();
                    Ok(page(
                        USERS
                            .iter()
                            .filter(|(_, l, n)| {
                                l.contains(&name) || n.to_lowercase().contains(&name)
                            })
                            .map(|(i, l, n)| {
                                let (f, s) = n.split_once(' ').unwrap_or((n, ""));
                                json!({"id": i, "login": l, "firstname": f, "lastname": s})
                            })
                            .collect(),
                    ))
                }
                _ => Err(not_found()),
            }
        }
    }
    impl WriteApi for Srv {
        fn post(&self, p: &str, b: Value) -> Result<Value, rm::Err> {
            self.writes
                .borrow_mut()
                .push(("POST".into(), p.into(), b.clone()));
            if let Some(e) = self.post_err {
                return Err(e());
            }
            assert_eq!(p, "/projects/alpha/memberships.json");
            let uid = b["membership"]["user_id"].as_u64().unwrap();
            let name = USERS
                .iter()
                .find(|u| u.0 == uid)
                .map_or("Support Team", |u| u.2);
            let roles: Vec<(u64, bool)> = b["membership"]["role_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_u64().unwrap())
                .filter(|r| !self.unmanaged.contains(r))
                .map(|r| (r, false))
                .collect();
            if roles.is_empty() {
                return Err(rm::Err::Http(422, "Role cannot be empty".into()));
            }
            let id = {
                let mut n = self.next.borrow_mut();
                *n += 1;
                *n
            };
            let m = M {
                id,
                group: uid == 21,
                uid,
                name,
                roles,
            };
            let out = json!({"membership": self.json(&m)});
            self.members.borrow_mut().push(m);
            Ok(out)
        }
        fn put(&self, p: &str, b: Value) -> Result<Value, rm::Err> {
            self.writes
                .borrow_mut()
                .push(("PUT".into(), p.into(), b.clone()));
            if let Some(e) = self.put_err {
                return Err(e());
            }
            let id: u64 = p
                .strip_prefix("/memberships/")
                .and_then(|r| r.strip_suffix(".json"))
                .unwrap()
                .parse()
                .unwrap();
            let mut ms = self.members.borrow_mut();
            let m = ms.iter_mut().find(|m| m.id == id).ok_or_else(not_found)?;
            let wanted: Vec<u64> = b["membership"]["role_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_u64().unwrap())
                .collect();
            let mut roles: Vec<(u64, bool)> = m
                .roles
                .iter()
                .filter(|(r, inh)| *inh || self.unmanaged.contains(r))
                .cloned()
                .collect();
            for r in wanted {
                if !self.unmanaged.contains(&r) && !roles.iter().any(|x| x.0 == r) {
                    roles.push((r, false));
                }
            }
            if roles.is_empty() {
                return Err(rm::Err::Http(422, "Role cannot be empty".into()));
            }
            m.roles = roles;
            Ok(Value::Null)
        }
        fn delete(&self, p: &str) -> Result<Value, rm::Err> {
            self.writes
                .borrow_mut()
                .push(("DELETE".into(), p.into(), Value::Null));
            if let Some(e) = self.delete_err {
                return Err(e());
            }
            if self.keep {
                return Ok(Value::Null);
            }
            let id: u64 = p
                .strip_prefix("/memberships/")
                .and_then(|r| r.strip_suffix(".json"))
                .unwrap()
                .parse()
                .unwrap();
            let mut ms = self.members.borrow_mut();
            let i = ms.iter().position(|m| m.id == id).ok_or_else(not_found)?;
            if ms[i].roles.iter().any(|r| r.1) {
                return Err(rm::Err::Http(422, String::new()));
            }
            ms.remove(i);
            Ok(Value::Null)
        }
    }

    fn page() -> Paging {
        Paging {
            offset: 0,
            limit: 25,
        }
    }
    fn list(project: &str) -> Request {
        Request::MembershipList {
            project: project.into(),
            page: page(),
        }
    }
    fn get(member: &str, project: Option<&str>) -> Request {
        Request::MembershipGet {
            member: member.into(),
            project: project.map(Into::into),
        }
    }

    // ---- roles ----

    #[test]
    fn role_list_returns_id_and_name_with_the_total() {
        let (rows, total) = read(&Srv::new(), &Request::RoleList { page: page() }).unwrap();
        assert_eq!(total, Some(5));
        assert_eq!(rows[0], json!({"id": 3, "name": "Manager"}));
        assert_eq!(rows.as_array().unwrap().len(), 5);
    }

    #[test]
    fn role_get_resolves_an_exact_name_and_shows_permissions() {
        let (r, _) = read(
            &Srv::new(),
            &Request::RoleGet {
                role: "developer".into(),
            },
        )
        .unwrap();
        assert_eq!(r["id"], 4);
        assert_eq!(r["permissions"], json!(["view_issues", "add_issues"]));
    }

    #[test]
    fn a_partial_role_name_is_ambiguous_with_alternatives_never_a_guess() {
        let e = read(&Srv::new(), &Request::RoleGet { role: "Dev".into() }).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_ref", 6));
        let alts = e.details["alternatives"].as_array().unwrap();
        assert_eq!(alts.len(), 2);
        let e = read(
            &Srv::new(),
            &Request::RoleGet {
                role: "Nobody".into(),
            },
        )
        .unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("unknown_ref", 5));
    }

    // ---- reads ----

    #[test]
    fn list_normalizes_users_and_groups_to_a_principal_and_keeps_inherited_roles() {
        let (rows, total) = read(&Srv::new(), &list("alpha")).unwrap();
        assert_eq!(total, Some(4));
        assert_eq!(
            rows[0],
            json!({"id": 1, "project": {"id": 1, "name": "Alpha"},
                "principal": {"type": "user", "id": 5, "name": "Mock User"}, "roles": [{"id": 3, "name": "Manager"}]})
        );
        assert_eq!(
            rows[2]["principal"],
            json!({"type": "group", "id": 20, "name": "Support Team"})
        );
        assert_eq!(
            rows[3]["roles"],
            json!([{"id": 4, "name": "Developer"}, {"id": 5, "name": "Reporter", "inherited": true}])
        );
        assert!(rows[0].get("user").is_none());
    }

    #[test]
    fn list_uses_the_servers_paging_and_reports_its_total() {
        let (rows, total) = read(
            &Srv::new(),
            &Request::MembershipList {
                project: "alpha".into(),
                page: Paging {
                    offset: 1,
                    limit: 2,
                },
            },
        )
        .unwrap();
        assert_eq!(total, Some(4));
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["id"], 2);
    }

    #[test]
    fn get_by_membership_id_needs_no_project_and_a_name_needs_one() {
        let (m, _) = read(&Srv::new(), &get("2", None)).unwrap();
        assert_eq!(m["principal"]["name"], "Ann Lee");
        let e = read(&Srv::new(), &get("Ann Lee", None)).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("project_required", 2));
        let (m, _) = read(&Srv::new(), &get("ann lee", Some("alpha"))).unwrap();
        assert_eq!(m["id"], 2);
        let (g, _) = read(&Srv::new(), &get("Support Team", Some("alpha"))).unwrap();
        assert_eq!(g["principal"]["type"], "group");
    }

    #[test]
    fn get_by_a_partial_name_is_ambiguous_and_an_unknown_id_is_not_found() {
        let e = read(&Srv::new(), &get("Lee", Some("alpha"))).unwrap_err();
        assert_eq!(e.exit_code(), 6);
        let e = read(&Srv::new(), &get("999", None)).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("not_found", 5));
    }

    #[test]
    fn remote_text_is_stripped_of_terminal_escapes() {
        let s = Srv::new();
        s.members.borrow_mut()[0].name = "Evil \u{1b}[31mred";
        let (rows, _) = read(&s, &list("alpha")).unwrap();
        assert_eq!(rows[0]["principal"]["name"], "Evil [31mred");
    }

    fn add(user: &str, roles: &[&str]) -> Request {
        Request::MembershipAdd {
            project: "alpha".into(),
            user: user.into(),
            roles: roles.iter().map(|r| r.to_string()).collect(),
        }
    }

    // ---- add ----

    #[test]
    fn add_sends_only_the_user_and_the_resolved_role_ids_and_verifies_by_reload() {
        let s = Srv::new();
        let out = execute_write(&s, &add("10", &["Developer", "reporter"])).unwrap();
        assert_eq!(
            s.writes(),
            vec![(
                "POST".into(),
                "/projects/alpha/memberships.json".into(),
                json!({"membership": {"user_id": 10, "role_ids": [4, 5]}})
            )]
        );
        assert_eq!(out["verified"], true);
        assert_eq!(out["id"], 101);
        assert_eq!(out["changed"], json!(["user", "roles"]));
        assert_eq!(
            out["roles"],
            json!([{"id": 4, "name": "Developer"}, {"id": 5, "name": "Reporter"}])
        );
        assert!(out.get("mismatched").is_none());
    }

    #[test]
    fn add_resolves_a_user_name_for_an_administrator_and_a_numeric_id_without_any_lookup() {
        let mut s = Srv::new();
        s.admin = true;
        let p = plan(&s, &add("New Hire", &["Manager"])).unwrap();
        assert_eq!(p.body["membership"]["user_id"], 10);
        assert_eq!(p.method, "POST");
        let s = Srv::new();
        assert_eq!(
            plan(&s, &add("10", &["3"])).unwrap().body["membership"]["user_id"],
            10
        );
    }

    #[test]
    fn add_by_a_name_the_server_will_not_search_is_an_explicit_error_not_a_guess() {
        let s = Srv::new();
        let e = plan(&s, &add("newhire", &["Manager"])).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.exit_code()),
            ("user_lookup_unavailable", 4)
        );
        assert!(e.message.contains("user id"), "{}", e.message);
        assert!(s.writes().is_empty());
    }

    #[test]
    fn add_resolves_a_name_among_the_projects_existing_members_when_the_server_will_not_search() {
        let s = Srv::new();
        let e = plan(&s, &add("Ann Lee", &["Manager"])).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.exit_code()),
            ("already_member", 7),
            "{}",
            e.message
        );
        assert_eq!(e.details["membership"], 2);
        assert!(
            e.details["action"]
                .as_str()
                .unwrap()
                .contains("membership update")
        );
        let e = plan(&s, &add("@me", &["Manager"])).unwrap_err();
        assert_eq!(e.code, "already_member");
        assert_eq!(e.details["membership"], 1);
    }

    #[test]
    fn add_refuses_an_existing_member_before_any_write() {
        let s = Srv::new();
        let e = execute_write(&s, &add("9", &["Manager"])).unwrap_err();
        assert_eq!(e.code, "already_member");
        assert!(s.writes().is_empty());
    }

    #[test]
    fn add_refuses_an_ambiguous_or_unknown_role_before_any_write() {
        let s = Srv::new();
        let e = execute_write(&s, &add("10", &["Dev"])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_ref", 6));
        let e = execute_write(&s, &add("10", &["99"])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("unknown_ref", 5));
        let e = execute_write(&s, &add("10", &["Nobody"])).unwrap_err();
        assert_eq!(e.exit_code(), 5);
        assert!(s.writes().is_empty());
    }

    #[test]
    fn add_needs_a_user_and_at_least_one_role_checked_without_the_server() {
        for (r, field) in [
            (add("", &["Manager"]), "user"),
            (add("10", &[]), "role"),
            (add("10", &[" "]), "role"),
        ] {
            let e = precheck(&r).unwrap_err();
            assert_eq!(e.code, "missing_field");
            assert!(e.message.contains(field), "{}", e.message);
        }
        assert!(precheck(&add("10", &["Manager"])).is_ok());
    }

    #[test]
    fn a_role_the_server_silently_drops_is_reported_as_not_verified() {
        let mut s = Srv::new();
        s.unmanaged = vec![3];
        let out = execute_write(&s, &add("10", &["Manager", "Developer"])).unwrap();
        assert_eq!(out["verified"], false);
        assert_eq!(out["mismatched"], json!(["roles"]));
        assert_eq!(out["requested_roles"], json!(["Manager", "Developer"]));
        assert_eq!(out["roles"], json!([{"id": 4, "name": "Developer"}]));
    }

    #[test]
    fn add_shows_the_servers_reason_for_a_refusal() {
        let mut s = Srv::new();
        s.unmanaged = vec![3];
        let e = execute_write(&s, &add("10", &["Manager"])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("rejected_by_server", 2));
        assert!(e.message.contains("Role cannot be empty"), "{}", e.message);
    }

    #[test]
    fn a_timeout_on_add_is_ambiguous_sent_once_and_never_retried_or_reloaded() {
        let mut s = Srv::new();
        s.post_err = Some(|| rm::Err::Ambiguous("timeout".into()));
        let e = execute_write(&s, &add("10", &["Manager"])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_write", 9));
        assert_eq!(s.writes().len(), 1);
    }

    #[test]
    fn an_unreadable_reload_is_unknown_not_verified() {
        let mut s = Srv::new();
        s.no_reload = true;
        let out = execute_write(&s, &add("10", &["Manager"])).unwrap();
        assert_eq!(out["verified"], "unknown");
        assert_eq!(out["id"], 101);
    }

    #[test]
    fn a_group_is_added_by_its_principal_id_and_shows_as_a_group() {
        let s = Srv::new();
        let out = execute_write(&s, &add("21", &["Reporter"])).unwrap();
        assert_eq!(out["principal"]["type"], "group");
        assert_eq!(out["verified"], true);
    }

    fn update(member: &str, replace: &[&str], add: &[&str], remove: &[&str]) -> Request {
        let v = |x: &[&str]| x.iter().map(|r| r.to_string()).collect::<Vec<_>>();
        Request::MembershipUpdate {
            member: member.into(),
            project: Some("alpha".into()),
            change: RoleChange {
                replace: v(replace),
                add: v(add),
                remove: v(remove),
            },
        }
    }
    fn put_body(roles: &[u64]) -> Value {
        json!({"membership": {"role_ids": roles}})
    }

    // ---- update: --role replaces the whole set, --add-role/--remove-role change it ----

    #[test]
    fn update_with_role_replaces_the_whole_set_and_shows_before_and_after() {
        let s = Srv::new();
        let out = execute_write(&s, &update("Ann Lee", &["Manager"], &[], &[])).unwrap();
        assert_eq!(
            s.writes(),
            vec![("PUT".into(), "/memberships/2.json".into(), put_body(&[3]))]
        );
        assert_eq!(
            out["before"],
            json!([{"id": 4, "name": "Developer"}, {"id": 5, "name": "Reporter"}])
        );
        assert_eq!(out["after"], json!([{"id": 3, "name": "Manager"}]));
        assert_eq!(out["verified"], true);
        assert_eq!(out["changed"], json!(["roles"]));
        assert_eq!(out["id"], 2);
        assert_eq!(out["principal"]["name"], "Ann Lee");
    }

    #[test]
    fn replace_keeps_the_roles_inherited_from_a_group_and_still_verifies() {
        let s = Srv::new();
        let out = execute_write(&s, &update("4", &["Manager"], &[], &[])).unwrap();
        assert_eq!(s.writes()[0].2, put_body(&[3]));
        assert_eq!(
            out["after"],
            json!([{"id": 5, "name": "Reporter", "inherited": true}, {"id": 3, "name": "Manager"}])
        );
        assert_eq!(out["verified"], true);
    }

    #[test]
    fn add_role_and_remove_role_change_the_current_set_instead_of_replacing_it() {
        let s = Srv::new();
        let out = execute_write(&s, &update("2", &[], &["Manager"], &[])).unwrap();
        assert_eq!(s.writes()[0].2, put_body(&[4, 5, 3]));
        assert_eq!(out["verified"], true);
        assert_eq!(out["after"].as_array().unwrap().len(), 3);
        let s = Srv::new();
        let out = execute_write(&s, &update("2", &[], &[], &["Reporter"])).unwrap();
        assert_eq!(s.writes()[0].2, put_body(&[4]));
        assert_eq!(out["after"], json!([{"id": 4, "name": "Developer"}]));
        let s = Srv::new();
        execute_write(&s, &update("2", &[], &["Manager"], &["Developer"])).unwrap();
        assert_eq!(s.writes()[0].2, put_body(&[5, 3]));
    }

    #[test]
    fn dry_run_plan_previews_before_and_after_without_writing() {
        let s = Srv::new();
        let p = plan(&s, &update("2", &["Manager"], &[], &[])).unwrap();
        assert_eq!((p.method, p.path.as_str()), ("PUT", "/memberships/2.json"));
        assert_eq!(p.body, put_body(&[3]));
        let v = p.preview.unwrap();
        assert_eq!(v["principal"]["name"], "Ann Lee");
        assert_eq!(v["before"].as_array().unwrap().len(), 2);
        assert_eq!(v["after"], json!([{"id": 3, "name": "Manager"}]));
        assert!(s.writes().is_empty());
    }

    #[test]
    fn removing_an_inherited_or_unheld_role_is_refused_before_any_write() {
        let s = Srv::new();
        let e = execute_write(&s, &update("4", &[], &[], &["Reporter"])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("inherited_role", 2));
        let e = execute_write(&s, &update("2", &[], &[], &["Manager"])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("role_not_held", 2));
        assert!(s.writes().is_empty());
    }

    #[test]
    fn a_member_cannot_be_left_without_roles_and_a_no_op_is_not_sent() {
        let s = Srv::new();
        let e = execute_write(&s, &update("1", &[], &[], &["Manager"])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("no_roles_left", 2));
        assert!(e.message.contains("membership remove"), "{}", e.message);
        let e = execute_write(&s, &update("1", &["Manager"], &[], &[])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("no_changes", 2));
        let e = execute_write(&s, &update("1", &[], &["3"], &[])).unwrap_err();
        assert_eq!(e.code, "no_changes");
        assert!(s.writes().is_empty());
    }

    #[test]
    fn update_flags_are_checked_without_the_server() {
        let e = precheck(&update("2", &[], &[], &[])).unwrap_err();
        assert_eq!(e.code, "no_changes");
        let e = precheck(&update("2", &["Manager"], &["Developer"], &[])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("conflicting_roles", 2));
        let e = precheck(&update("2", &[], &["Manager"], &["manager"])).unwrap_err();
        assert_eq!(e.code, "conflicting_roles");
        assert!(precheck(&update("2", &["Manager"], &[], &[])).is_ok());
        assert!(precheck(&update("2", &[], &["Manager"], &["Developer"])).is_ok());
    }

    #[test]
    fn update_resolves_roles_and_the_member_name_with_ambiguity_errors() {
        let s = Srv::new();
        let e = execute_write(&s, &update("2", &["Dev"], &[], &[])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_ref", 6));
        let e = execute_write(&s, &update("Lee", &["Manager"], &[], &[])).unwrap_err();
        assert_eq!(e.exit_code(), 6);
        let r = Request::MembershipUpdate {
            member: "Ann Lee".into(),
            project: None,
            change: RoleChange {
                replace: vec!["Manager".into()],
                ..Default::default()
            },
        };
        assert_eq!(execute_write(&s, &r).unwrap_err().code, "project_required");
        assert!(s.writes().is_empty());
    }

    #[test]
    fn a_role_the_server_keeps_because_it_may_not_be_managed_is_not_verified() {
        let mut s = Srv::new();
        s.unmanaged = vec![7];
        s.members.borrow_mut()[1].roles = vec![(7, false), (4, false)];
        let out = execute_write(&s, &update("2", &["Manager"], &[], &[])).unwrap();
        assert_eq!(out["verified"], false);
        assert_eq!(out["mismatched"], json!(["roles"]));
        assert_eq!(
            out["after"],
            json!([{"id": 7, "name": "Auditor"}, {"id": 3, "name": "Manager"}])
        );
    }

    #[test]
    fn update_timeout_is_ambiguous_once_and_a_refusal_keeps_the_servers_reason() {
        let mut s = Srv::new();
        s.put_err = Some(|| rm::Err::Ambiguous("timeout".into()));
        let e = execute_write(&s, &update("2", &["Manager"], &[], &[])).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_write", 9));
        assert_eq!(s.writes().len(), 1);
        let mut s = Srv::new();
        s.put_err = Some(|| rm::Err::Http(422, "Role cannot be empty".into()));
        let e = execute_write(&s, &update("2", &["Manager"], &[], &[])).unwrap_err();
        assert_eq!(e.exit_code(), 2);
        assert!(e.message.contains("Role cannot be empty"));
    }

    #[test]
    fn update_with_an_unreadable_reload_is_unknown_and_shows_no_after() {
        let mut s = Srv::new();
        s.no_reload = true;
        // no_reload only bites after a write, so the plan still reads the member
        let out = execute_write(&s, &update("2", &["Manager"], &[], &[])).unwrap();
        assert_eq!(out["verified"], "unknown");
        assert_eq!(out["after"], Value::Null);
    }

    fn remove(member: &str) -> Request {
        Request::MembershipRemove {
            member: member.into(),
            project: Some("alpha".into()),
        }
    }

    // ---- remove ----

    #[test]
    fn remove_deletes_by_membership_id_shows_who_was_removed_and_verifies_it_is_gone() {
        let s = Srv::new();
        let out = execute_write(&s, &remove("2")).unwrap();
        assert_eq!(
            s.writes(),
            vec![("DELETE".into(), "/memberships/2.json".into(), Value::Null)]
        );
        assert_eq!(out["id"], 2);
        assert_eq!(out["verified"], true);
        assert_eq!(out["removed"]["principal"]["name"], "Ann Lee");
        assert_eq!(out["removed"]["roles"].as_array().unwrap().len(), 2);
        assert_eq!(s.members.borrow().len(), 3);
    }

    #[test]
    fn remove_by_name_needs_the_project_and_an_ambiguous_name_deletes_nothing() {
        let s = Srv::new();
        assert_eq!(execute_write(&s, &remove("support team")).unwrap()["id"], 3);
        let s = Srv::new();
        assert_eq!(
            execute_write(&s, &remove("Lee")).unwrap_err().exit_code(),
            6
        );
        let r = Request::MembershipRemove {
            member: "Ann Lee".into(),
            project: None,
        };
        assert_eq!(execute_write(&s, &r).unwrap_err().code, "project_required");
        assert!(s.writes().is_empty());
    }

    #[test]
    fn remove_of_an_unknown_membership_is_not_found_before_any_delete() {
        let s = Srv::new();
        let e = execute_write(&s, &remove("999")).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("not_found", 5));
        assert!(s.writes().is_empty());
    }

    #[test]
    fn a_member_the_server_will_not_delete_is_an_explicit_refusal_naming_the_likely_reason() {
        let s = Srv::new();
        let e = execute_write(&s, &remove("4")).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("rejected_by_server", 2));
        assert!(e.message.contains("inherited"), "{}", e.message);
        assert_eq!(s.members.borrow().len(), 4);
    }

    #[test]
    fn remove_that_leaves_the_member_is_not_verified_and_a_timeout_is_ambiguous_once() {
        let mut s = Srv::new();
        s.keep = true;
        let out = execute_write(&s, &remove("2")).unwrap();
        assert_eq!(out["verified"], false);
        let mut s = Srv::new();
        s.delete_err = Some(|| rm::Err::Ambiguous("timeout".into()));
        let e = execute_write(&s, &remove("2")).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("ambiguous_write", 9));
        assert_eq!(s.writes().len(), 1);
        let mut s = Srv::new();
        s.no_reload = true;
        assert_eq!(
            execute_write(&s, &remove("2")).unwrap()["verified"],
            "unknown"
        );
    }

    #[test]
    fn remove_dry_run_plan_shows_the_member_it_would_remove() {
        let s = Srv::new();
        let p = plan(&s, &remove("2")).unwrap();
        assert_eq!(
            (p.method, p.path.as_str()),
            ("DELETE", "/memberships/2.json")
        );
        assert_eq!(
            p.preview.unwrap()["removes"]["principal"]["name"],
            "Ann Lee"
        );
        assert!(s.writes().is_empty());
    }
}
