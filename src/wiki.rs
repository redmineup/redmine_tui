//! P1-2: wiki pages. List, get (current or an older version), update and delete with the raw markup untouched (no
//! Textile/Markdown conversion) and an explicit guard against silent overwrites. Pure over the `Api`/`WriteApi` seams.
//! Request shapes follow Redmine 6.1 (see docs/compat-matrix.md).
use crate::ops::{Error, Request, WikiWrite};
use crate::reads::{Api, project_ref, scrub};
use crate::resources::window;
use crate::rm;
use crate::session::map_err;
use crate::writes::{Plan, Verdict, WriteApi, gone};
use serde_json::{Value, json};

type Out = Result<(Value, Option<usize>), Error>;

fn srv(e: rm::Err) -> Error {
    map_err(e, false)
}
fn srv_w(e: rm::Err) -> Error {
    map_err(e, true)
}

/// One path segment: everything but unreserved characters is percent-encoded, so a title can never add or remove a
/// path component, a query or a fragment.
fn encode(title: &str) -> String {
    let mut o = String::new();
    for b in title.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn page_path(slug: &str, title: &str) -> Result<String, Error> {
    let t = title.trim();
    if t.is_empty() || t == "." || t == ".." || t.chars().any(char::is_control) || t.len() > 255 {
        return Err(Error::validation(
            "invalid_title",
            &format!("'{title}' is not a usable wiki page title"),
        ));
    }
    Ok(format!("/projects/{slug}/wiki/{}.json", encode(t)))
}

fn project_page(api: &dyn Api, project: &str, title: &str) -> Result<String, Error> {
    page_path(&project_ref(api, project)?, title)
}

fn page_of(v: &Value) -> Result<&Value, Error> {
    if v["wiki_page"].is_null() {
        return Err(Error::new(
            "bad_response",
            "response has no 'wiki_page'",
            12,
            false,
        ));
    }
    Ok(&v["wiki_page"])
}

pub fn read(api: &dyn Api, req: &Request) -> Out {
    match req {
        Request::WikiList { project, page } => {
            let slug = project_ref(api, project)?;
            let v = api
                .get(&format!("/projects/{slug}/wiki/index.json"), &[])
                .map_err(srv)?;
            window(
                v["wiki_pages"].as_array().map_or(&[][..], Vec::as_slice),
                *page,
            )
        }
        Request::WikiGet {
            project,
            title,
            version,
            attachments,
        } => {
            let path = project_page(api, project, title)?;
            let mut q: Vec<(&str, String)> = vec![];
            if let Some(n) = version {
                if *n == 0 {
                    return Err(Error::validation(
                        "invalid_version",
                        "--version must be 1 or more",
                    ));
                }
                q.push(("version", n.to_string()));
            }
            if *attachments {
                q.push(("include", "attachments".into()));
            }
            let v = api.get(&path, &q).map_err(srv)?;
            let page = page_of(&v)?;
            let mut out = scrub(page);
            out["text"] = page["text"].clone();
            out["untrusted"] = json!(["text", "comments"]);
            Ok((out, None))
        }
        _ => Err(Error::new("internal", "not a wiki read", 1, false)),
    }
}

fn changed(w: &WikiWrite) -> Vec<&'static str> {
    let mut c = vec![];
    if w.text.is_some() {
        c.push("text");
    }
    if w.comments.is_some() {
        c.push("comments");
    }
    c
}

/// Validation that needs no Server: runs before any connection is opened.
pub fn precheck(req: &Request) -> Result<(), Error> {
    let Request::WikiUpdate { title, w, .. } = req else {
        return Ok(());
    };
    page_path("x", title)?;
    match w.text.as_deref() {
        None => {
            return Err(Error::validation(
                "missing_field",
                "wiki update needs the new text (--text or --file)",
            ));
        }
        Some("") => {
            return Err(Error::validation(
                "empty_text",
                "refusing to replace a page with empty text",
            ));
        }
        Some(_) => {}
    }
    let guards = [w.version.is_some(), w.create, w.overwrite]
        .iter()
        .filter(|g| **g)
        .count();
    if guards == 0 {
        let mut e = Error::validation(
            "guard_required",
            "a wiki update must say how it avoids overwriting someone else's edit",
        );
        e.details = json!({"options": ["--version N (the version you read with `wiki get`)", "--create (the page must not exist)", "--overwrite (replace whatever is there)"]});
        return Err(e);
    }
    if guards > 1 {
        return Err(Error::validation(
            "conflicting_guards",
            "give exactly one of --version, --create, --overwrite",
        ));
    }
    if w.version == Some(0) {
        return Err(Error::validation(
            "invalid_version",
            "--version must be 1 or more",
        ));
    }
    Ok(())
}

fn mode(w: &WikiWrite) -> &'static str {
    if w.create {
        "create"
    } else if w.overwrite {
        "overwrite"
    } else {
        "version"
    }
}

fn body(w: &WikiWrite) -> Value {
    let mut b = serde_json::Map::new();
    if let Some(t) = &w.text {
        b.insert("text".into(), json!(t));
    }
    if let Some(c) = &w.comments {
        b.insert("comments".into(), json!(c));
    }
    if let Some(v) = w.version {
        b.insert("version".into(), json!(v));
    }
    json!({"wiki_page": b})
}

pub fn plan(api: &dyn Api, req: &Request) -> Result<Plan, Error> {
    precheck(req)?;
    match req {
        Request::WikiUpdate { project, title, w } => Ok(Plan {
            method: "PUT",
            path: project_page(api, project, title)?,
            body: body(w),
            changed: changed(w).iter().map(|s| s.to_string()).collect(),
            preview: None,
        }),
        Request::WikiDelete { project, title } => Ok(Plan {
            method: "DELETE",
            path: project_page(api, project, title)?,
            body: Value::Null,
            changed: vec![],
            preview: None,
        }),
        _ => Err(Error::new("internal", "not a wiki write", 1, false)),
    }
}

fn lf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

fn verify(page: Option<&Value>, w: &WikiWrite) -> (Verdict, Vec<&'static str>) {
    let Some(p) = page else {
        return (Verdict::Unknown, vec![]);
    };
    let mut bad = vec![];
    if w.text
        .as_deref()
        .is_some_and(|t| lf(t) != lf(p["text"].as_str().unwrap_or("\u{0}")))
    {
        bad.push("text");
    }
    if w.comments
        .as_deref()
        .is_some_and(|c| lf(c) != lf(p["comments"].as_str().unwrap_or("")))
    {
        bad.push("comments");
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

fn current_version(api: &dyn Api, path: &str) -> Option<u64> {
    api.get(path, &[]).ok()?["wiki_page"]["version"].as_u64()
}

pub fn execute_write(api: &dyn WriteApi, req: &Request) -> Result<Value, Error> {
    let p = plan(api, req)?;
    match req {
        Request::WikiUpdate { title, w, .. } => {
            if w.create {
                match api.get(&p.path, &[]) {
                    Ok(v) => {
                        let mut e = Error::new(
                            "page_exists",
                            &format!(
                                "wiki page '{title}' already exists; --create never replaces a page"
                            ),
                            7,
                            false,
                        );
                        e.details = json!({"current_version": v["wiki_page"]["version"], "action": "read it with `wiki get`, then update with --version"});
                        return Err(e);
                    }
                    Err(rm::Err::Http(404, _)) => {}
                    Err(e) => return Err(srv(e)),
                }
            }
            api.put(&p.path, p.body.clone()).map_err(|e| match e {
                rm::Err::Http(409, _) => {
                    let mut c = Error::new(
                        "conflict",
                        &format!(
                            "wiki page '{title}' changed since version {}; nothing was written",
                            w.version.unwrap_or(0)
                        ),
                        7,
                        false,
                    );
                    c.details = json!({"expected_version": w.version, "current_version": current_version(api, &p.path),
                        "action": "read the page again (`wiki get`), merge your change, and retry with the new --version"});
                    c
                }
                e => srv_w(e),
            })?;
            let reloaded = api.get(&p.path, &[]).ok();
            let page = reloaded
                .as_ref()
                .map(|v| &v["wiki_page"])
                .filter(|p| !p.is_null());
            let (verdict, bad) = verify(page, w);
            let mut out = json!({"title": scrub(&json!(title)), "mode": mode(w), "created": w.create,
                "version": page.map(|p| p["version"].clone()).unwrap_or(Value::Null),
                "changed": changed(w), "verified": verdict.json()});
            if verdict == Verdict::No {
                out["mismatched"] = json!(bad);
            }
            Ok(out)
        }
        Request::WikiDelete { title, .. } => {
            api.delete(&p.path).map_err(srv_w)?;
            Ok(json!({"title": scrub(&json!(title)), "verified": gone(api, &p.path).json()}))
        }
        _ => Err(Error::new("internal", "not a wiki write", 1, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{Paging, Request, WikiWrite};
    use crate::reads::Api;
    use crate::rm;
    use crate::writes::WriteApi;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    type Get = (String, Vec<(String, String)>);

    /// A tiny Redmine wiki: versions per page, 409 on a stale `version`, 201 on create, 204 on update.
    #[derive(Default)]
    struct Srv {
        pages: RefCell<BTreeMap<String, (u64, String, String)>>,
        writes: RefCell<Vec<(String, String, Value)>>,
        gets: RefCell<Vec<Get>>,
        put_err: Option<fn() -> rm::Err>,
        reload_text: Option<&'static str>,
    }
    impl Srv {
        fn with(self, title: &str, version: u64, text: &str) -> Srv {
            self.pages
                .borrow_mut()
                .insert(title.into(), (version, text.into(), "c".into()));
            self
        }
        fn page_json(&self, title: &str, v: u64, text: &str, comments: &str) -> Value {
            json!({"wiki_page": {"title": title, "text": text, "version": v, "comments": comments,
                "author": {"id": 1, "name": "A"}, "created_on": "2026-01-01T00:00:00Z", "updated_on": "2026-01-02T00:00:00Z"}})
        }
    }
    impl Api for Srv {
        fn get(&self, p: &str, q: &[(&str, String)]) -> Result<Value, rm::Err> {
            self.gets.borrow_mut().push((
                p.into(),
                q.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            ));
            if p == "/projects/alpha/wiki/index.json" {
                let rows: Vec<Value> = self.pages.borrow().iter().map(|(t, (v, _, _))| json!({"title": t, "version": v, "created_on": "2026-01-01T00:00:00Z", "updated_on": "2026-01-02T00:00:00Z"})).collect();
                return Ok(json!({"wiki_pages": rows}));
            }
            let title = p
                .strip_prefix("/projects/alpha/wiki/")
                .and_then(|t| t.strip_suffix(".json"))
                .ok_or(rm::Err::Http(404, String::new()))?;
            let pages = self.pages.borrow();
            let (v, text, comments) = pages.get(title).ok_or(rm::Err::Http(404, String::new()))?;
            let want = q
                .iter()
                .find(|(k, _)| *k == "version")
                .map(|(_, v)| v.clone());
            match want {
                Some(w) if w.parse::<u64>().unwrap_or(0) < *v => {
                    Ok(self.page_json(title, w.parse().unwrap(), &format!("old text v{w}"), "old"))
                }
                Some(w) if w.parse::<u64>().unwrap_or(0) > *v => {
                    Err(rm::Err::Http(404, String::new()))
                }
                _ => Ok(self.page_json(title, *v, self.reload_text.unwrap_or(text), comments)),
            }
        }
        fn list(
            &self,
            _: &str,
            _: &str,
            _: &[(&str, String)],
            _: usize,
            _: usize,
        ) -> Result<(Vec<Value>, usize), rm::Err> {
            Err(rm::Err::Http(404, String::new()))
        }
    }
    impl WriteApi for Srv {
        fn post(&self, _: &str, _: Value) -> Result<Value, rm::Err> {
            unreachable!()
        }
        fn put(&self, p: &str, b: Value) -> Result<Value, rm::Err> {
            self.writes
                .borrow_mut()
                .push(("PUT".into(), p.into(), b.clone()));
            if let Some(e) = self.put_err {
                return Err(e());
            }
            let title = p
                .strip_prefix("/projects/alpha/wiki/")
                .and_then(|t| t.strip_suffix(".json"))
                .unwrap()
                .to_string();
            let w = &b["wiki_page"];
            let text = w["text"].as_str().unwrap_or("").to_string();
            let comments = w["comments"].as_str().unwrap_or("").to_string();
            let mut pages = self.pages.borrow_mut();
            match pages.get(&title) {
                Some((cur, _, _)) => {
                    if w["version"].as_u64().is_some_and(|v| v != *cur) {
                        return Err(rm::Err::Http(409, String::new()));
                    }
                    let n = cur + 1;
                    pages.insert(title, (n, text, comments));
                    Ok(Value::Null)
                }
                None => {
                    pages.insert(title.clone(), (1, text.clone(), comments.clone()));
                    Ok(self.page_json(&title, 1, &text, &comments))
                }
            }
        }
        fn delete(&self, p: &str) -> Result<Value, rm::Err> {
            self.writes
                .borrow_mut()
                .push(("DELETE".into(), p.into(), Value::Null));
            let title = p
                .strip_prefix("/projects/alpha/wiki/")
                .and_then(|t| t.strip_suffix(".json"))
                .unwrap();
            self.pages.borrow_mut().remove(title);
            Ok(Value::Null)
        }
    }

    fn get(title: &str, version: Option<u64>) -> Request {
        Request::WikiGet {
            project: "alpha".into(),
            title: title.into(),
            version,
            attachments: false,
        }
    }
    fn update(title: &str, w: WikiWrite) -> Request {
        Request::WikiUpdate {
            project: "alpha".into(),
            title: title.into(),
            w,
        }
    }
    fn based_on(v: u64, text: &str) -> WikiWrite {
        WikiWrite {
            text: Some(text.into()),
            version: Some(v),
            ..Default::default()
        }
    }

    // ---- reads ----

    #[test]
    fn list_returns_titles_with_versions_and_the_total() {
        let api = Srv::default()
            .with("Home", 3, "x")
            .with("Setup", 1, "y")
            .with("Zed", 2, "z");
        let (rows, total) = read(
            &api,
            &Request::WikiList {
                project: "alpha".into(),
                page: Paging {
                    offset: 1,
                    limit: 1,
                },
            },
        )
        .unwrap();
        assert_eq!(total, Some(3));
        assert_eq!(
            rows,
            json!([{"title": "Setup", "version": 1, "created_on": "2026-01-01T00:00:00Z", "updated_on": "2026-01-02T00:00:00Z"}])
        );
    }

    #[test]
    fn get_returns_the_source_text_byte_for_byte_and_marks_it_untrusted() {
        let src = "h1. Title\r\n\t* *bold* \u{1b}[31m red\r\n{{macro}}\r\n";
        let api = Srv::default().with("Home", 4, src);
        let (v, _) = read(&api, &get("Home", None)).unwrap();
        assert_eq!(v["text"], src, "no cleaning, no conversion, no trimming");
        assert_eq!(v["version"], 4);
        assert_eq!(v["untrusted"], json!(["text", "comments"]));
        assert!(api.gets.borrow()[0].1.is_empty(), "no version, no include");
    }

    #[test]
    fn get_can_read_an_older_version_and_ask_for_attachments() {
        let api = Srv::default().with("Home", 4, "current");
        let (v, _) = read(&api, &get("Home", Some(2))).unwrap();
        assert_eq!(
            (v["text"].as_str(), v["version"].as_u64()),
            (Some("old text v2"), Some(2))
        );
        let (_, q) = api.gets.borrow().last().cloned().unwrap();
        assert_eq!(q, vec![("version".to_string(), "2".to_string())]);
        let mut r = get("Home", None);
        if let Request::WikiGet { attachments, .. } = &mut r {
            *attachments = true;
        }
        read(&api, &r).unwrap();
        let (_, q) = api.gets.borrow().last().cloned().unwrap();
        assert_eq!(q, vec![("include".to_string(), "attachments".to_string())]);
        let e = read(&api, &get("Home", Some(9))).unwrap_err();
        assert_eq!(e.code, "not_found");
    }

    #[test]
    fn titles_are_percent_encoded_into_one_path_segment() {
        assert_eq!(
            page_path("alpha", "Home").unwrap(),
            "/projects/alpha/wiki/Home.json"
        );
        assert_eq!(
            page_path("alpha", "A b/c?d#e%f").unwrap(),
            "/projects/alpha/wiki/A%20b%2Fc%3Fd%23e%25f.json"
        );
        assert_eq!(
            page_path("alpha", "Страница").unwrap(),
            "/projects/alpha/wiki/%D0%A1%D1%82%D1%80%D0%B0%D0%BD%D0%B8%D1%86%D0%B0.json"
        );
        for bad in ["", "  ", ".", "..", "a\nb", "a\u{0}b"] {
            assert_eq!(
                page_path("alpha", bad).unwrap_err().code,
                "invalid_title",
                "{bad:?}"
            );
        }
    }

    // ---- writes ----

    #[test]
    fn update_sends_the_expected_version_and_verifies_the_text_afterwards() {
        let api = Srv::default().with("Home", 3, "old");
        let w = WikiWrite {
            comments: Some("why".into()),
            ..based_on(3, "h1. New\r\nbody\t*x*")
        };
        let out = execute_write(&api, &update("Home", w)).unwrap();
        assert_eq!(
            out,
            json!({"title": "Home", "mode": "version", "created": false, "version": 4, "changed": ["text", "comments"], "verified": true})
        );
        assert_eq!(
            api.writes.borrow()[0].2,
            json!({"wiki_page": {"text": "h1. New\r\nbody\t*x*", "comments": "why", "version": 3}}),
            "raw text, no conversion"
        );
    }

    #[test]
    fn a_stale_version_is_a_conflict_that_names_the_current_version_and_writes_nothing_else() {
        let api = Srv::default().with("Home", 5, "theirs");
        let e = execute_write(&api, &update("Home", based_on(3, "mine"))).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("conflict", 7));
        assert_eq!(e.details["expected_version"], 3);
        assert_eq!(e.details["current_version"], 5);
        assert_eq!(api.writes.borrow().len(), 1, "one attempt");
        assert_eq!(
            api.pages.borrow()["Home"].1,
            "theirs",
            "the other edit survives"
        );
    }

    #[test]
    fn create_refuses_an_existing_page_and_never_sends_a_version() {
        let api = Srv::default().with("Home", 2, "keep me");
        let w = WikiWrite {
            text: Some("new".into()),
            create: true,
            ..Default::default()
        };
        let e = execute_write(&api, &update("Home", w.clone())).unwrap_err();
        assert_eq!(e.code, "page_exists");
        assert_eq!(e.details["current_version"], 2);
        assert!(api.writes.borrow().is_empty());
        let out = execute_write(&api, &update("Fresh", w)).unwrap();
        assert_eq!(
            (
                out["mode"].as_str(),
                out["created"].as_bool(),
                out["verified"].as_bool()
            ),
            (Some("create"), Some(true), Some(true))
        );
        assert!(
            api.writes.borrow()[0].2["wiki_page"]
                .get("version")
                .is_none()
        );
    }

    #[test]
    fn overwrite_is_explicit_and_labelled() {
        let api = Srv::default().with("Home", 2, "old");
        let w = WikiWrite {
            text: Some("new".into()),
            overwrite: true,
            ..Default::default()
        };
        let out = execute_write(&api, &update("Home", w)).unwrap();
        assert_eq!(out["mode"], "overwrite");
        assert_eq!(out["version"], 3);
        assert!(
            api.writes.borrow()[0].2["wiki_page"]
                .get("version")
                .is_none()
        );
    }

    #[test]
    fn a_reload_that_does_not_show_the_text_is_not_verified() {
        let api = Srv {
            reload_text: Some("something else"),
            ..Default::default()
        }
        .with("Home", 1, "old");
        let out = execute_write(&api, &update("Home", based_on(1, "new"))).unwrap();
        assert_eq!(out["verified"], false);
        assert_eq!(out["mismatched"], json!(["text"]));
    }

    #[test]
    fn refusals_and_timeouts_keep_the_server_reason_and_are_never_retried() {
        let api = Srv {
            put_err: Some(|| rm::Err::Http(403, String::new())),
            ..Default::default()
        }
        .with("Home", 1, "old");
        let e = execute_write(&api, &update("Home", based_on(1, "new"))).unwrap_err();
        assert_eq!(e.code, "server_denied");
        let api = Srv {
            put_err: Some(|| rm::Err::Ambiguous("t".into())),
            ..Default::default()
        }
        .with("Home", 1, "old");
        let e = execute_write(&api, &update("Home", based_on(1, "new"))).unwrap_err();
        assert_eq!(e.code, "ambiguous_write");
        assert_eq!(api.writes.borrow().len(), 1);
    }

    #[test]
    fn the_guard_is_required_and_exclusive_and_checked_before_any_connection() {
        let bad = |w: WikiWrite| precheck(&update("Home", w)).unwrap_err().code;
        let t = || Some("x".to_string());
        assert_eq!(
            bad(WikiWrite {
                text: t(),
                ..Default::default()
            }),
            "guard_required"
        );
        assert_eq!(
            bad(WikiWrite {
                text: None,
                version: Some(1),
                ..Default::default()
            }),
            "missing_field"
        );
        assert_eq!(
            bad(WikiWrite {
                text: Some(String::new()),
                version: Some(1),
                ..Default::default()
            }),
            "empty_text"
        );
        assert_eq!(
            bad(WikiWrite {
                text: t(),
                version: Some(1),
                create: true,
                ..Default::default()
            }),
            "conflicting_guards"
        );
        assert_eq!(
            bad(WikiWrite {
                text: t(),
                create: true,
                overwrite: true,
                ..Default::default()
            }),
            "conflicting_guards"
        );
        assert_eq!(
            bad(WikiWrite {
                text: t(),
                version: Some(0),
                ..Default::default()
            }),
            "invalid_version"
        );
        assert!(precheck(&update("Home", based_on(2, "x"))).is_ok());
        assert_eq!(
            precheck(&update("..", based_on(2, "x"))).unwrap_err().code,
            "invalid_title"
        );
    }

    #[test]
    fn delete_is_verified_by_the_page_being_gone() {
        let api = Srv::default().with("Home", 1, "x");
        let out = execute_write(
            &api,
            &Request::WikiDelete {
                project: "alpha".into(),
                title: "Home".into(),
            },
        )
        .unwrap();
        assert_eq!(out, json!({"title": "Home", "verified": true}));
        assert_eq!(api.writes.borrow()[0].1, "/projects/alpha/wiki/Home.json");
    }

    #[test]
    fn dry_run_plans_the_put_and_the_delete() {
        let api = Srv::default();
        let p = plan(&api, &update("Home", based_on(2, "x"))).unwrap();
        assert_eq!(
            (p.method, p.path.as_str()),
            ("PUT", "/projects/alpha/wiki/Home.json")
        );
        assert_eq!(p.body["wiki_page"]["version"], 2);
        assert_eq!(p.changed, vec!["text".to_string()]);
        let p = plan(
            &api,
            &Request::WikiDelete {
                project: "alpha".into(),
                title: "Home".into(),
            },
        )
        .unwrap();
        assert_eq!(p.method, "DELETE");
    }
}
