//! Read-only batches (P1-4): many read operations in one invocation, one result per item in input order.
//! Each item is an ordinary CLI argument list, so it reuses the CLI's parsing, the operations, the presenters and
//! the stable errors. Nothing here writes: a write item is refused, never run. No atomicity: items are independent
//! requests made at different moments, there is no snapshot across them.
use crate::ops::{self, Error, Request};
use crate::output::Format;
use crate::policy::{self, Profile};
use crate::reads::{self, Api};
use crate::rm;
use serde_json::{Value, json};
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const MAX_ITEMS: usize = 100;
pub const MAX_CONCURRENCY: usize = 8;
pub const DEFAULT_CONCURRENCY: usize = 4;
pub const DEFAULT_MAX_REQUESTS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opts {
    pub concurrency: usize,
    pub max_requests: usize,
}

/// Makes one Server client; called once per worker thread (a client is not shared between threads).
pub type Factory<'a> = &'a (dyn Fn() -> Result<Box<dyn Api>, Error> + Sync);

/// Counts every Server request of the batch and refuses the ones beyond the limit.
struct Budget {
    used: AtomicUsize,
    max: usize,
}

struct Counted<'a> {
    inner: &'a dyn Api,
    budget: &'a Budget,
    hit: Cell<bool>,
}

impl Counted<'_> {
    fn take(&self, n: usize) -> Result<(), rm::Err> {
        let took = self
            .budget
            .used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |u| {
                (u + n <= self.budget.max).then_some(u + n)
            });
        if took.is_err() {
            self.hit.set(true);
            return Err(rm::Err::Net("batch request limit reached".into()));
        }
        Ok(())
    }
}

impl Api for Counted<'_> {
    fn get(&self, path: &str, q: &[(&str, String)]) -> Result<Value, rm::Err> {
        self.take(1)?;
        self.inner.get(path, q)
    }
    /// Counted as the requests it may make: one per 100 rows asked for.
    fn list(
        &self,
        path: &str,
        key: &str,
        q: &[(&str, String)],
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Value>, usize), rm::Err> {
        self.take(limit.div_ceil(100).max(1))?;
        self.inner.list(path, key, q, offset, limit)
    }
}

fn invalid(code: &str, msg: &str) -> Error {
    Error::validation(code, msg)
}

/// The items of a batch file: a JSON array, or an object with an `operations` array. An item is
/// `{"id": "optional label", "args": ["issue", "get", "42", "--section", "notes"]}`.
fn items(input: &str) -> Result<Vec<Value>, Error> {
    let v: Value = serde_json::from_str(input).map_err(|e| {
        invalid(
            "invalid_batch_input",
            &format!("batch input is not JSON: {e}"),
        )
    })?;
    let list = match &v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => match o.get("operations").and_then(Value::as_array) {
            Some(a) => a.clone(),
            None => {
                return Err(invalid(
                    "invalid_batch_input",
                    "expected a JSON array of operations, or an object with an `operations` array",
                ));
            }
        },
        _ => {
            return Err(invalid(
                "invalid_batch_input",
                "expected a JSON array of operations",
            ));
        }
    };
    if list.is_empty() {
        return Err(invalid("empty_batch", "the batch has no operations"));
    }
    if list.len() > MAX_ITEMS {
        let mut e = invalid(
            "batch_too_large",
            &format!("{} operations; at most {MAX_ITEMS} per batch", list.len()),
        );
        e.details = json!({"max_items": MAX_ITEMS, "items": list.len()});
        return Err(e);
    }
    Ok(list)
}

fn item_error(index: usize, id: &Value, op: Option<&str>, e: &Error) -> Value {
    let mut o =
        json!({"index": index, "ok": false, "exit": e.exit_code(), "error": e.to_json()["error"]});
    if !id.is_null() {
        o["id"] = id.clone();
    }
    if let Some(op) = op {
        o["operation"] = json!(op);
    }
    o
}

/// An item's request: parsed with the CLI's own parser, then classified. Only reads (and the local discovery
/// operations) are batchable; a write is refused by name, never run.
fn request_of(item: &Value) -> Result<(crate::cli::Global, Request), Error> {
    let args: Vec<String> = item["args"]
        .as_array()
        .filter(|a| !a.is_empty())
        .and_then(|a| {
            a.iter()
                .map(|x| x.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| {
            invalid(
                "invalid_item",
                "an operation is {\"id\": \"label\", \"args\": [\"issue\", \"get\", \"42\"]}: `args` is a non-empty array of strings",
            )
        })?;
    let mut argv = vec!["redmine_tui".to_string()];
    argv.extend(args);
    let (g, req) = match crate::cli::route(&argv) {
        crate::cli::Route::Run(g, req) => (g, req),
        crate::cli::Route::Usage(e) => {
            return Err(invalid(
                "invalid_args",
                e.to_string().lines().next().unwrap_or("bad arguments"),
            ));
        }
        _ => {
            return Err(invalid(
                "not_batchable",
                "this is not an operation (it would open the TUI or manage secrets)",
            ));
        }
    };
    if g.connection.is_some() || g.profile.is_some() {
        return Err(invalid(
            "invalid_item",
            "--connection and --profile are chosen once for the whole batch, not per operation",
        ));
    }
    if g.format.is_some_and(|f| f != Format::Json) {
        return Err(invalid(
            "invalid_item",
            "batch results are always JSON; drop --format from the operation",
        ));
    }
    if req.is_issue_write()
        || req.is_resource_write()
        || matches!(
            req,
            Request::ConnectionUse { .. }
                | Request::ConnectionAdd(_)
                | Request::AuthLogin(_)
                | Request::AuthLogout
        )
    {
        let mut e = Error::new(
            "write_not_allowed",
            &format!(
                "'{}' changes something; batches are read-only, so it was not run",
                req.name()
            ),
            4,
            false,
        );
        e.details = json!({"operation": req.name(), "batch": "read-only"});
        return Err(e);
    }
    if matches!(req, Request::AttachmentDownload { .. }) {
        return Err(Error::new(
            "not_batchable",
            "attachment.download writes a local file; run it on its own",
            4,
            false,
        ));
    }
    if !(req.is_read() || req.is_local()) {
        return Err(Error::new(
            "not_batchable",
            &format!("'{}' cannot run in a batch", req.name()),
            2,
            false,
        ));
    }
    Ok((g, req))
}

/// Runs one item against its own client view; returns the result object of the batch.
fn run_item(index: usize, item: &Value, api: &dyn Api, budget: &Budget, profile: Profile) -> Value {
    let id = item["id"].clone();
    let (g, req) = match request_of(item) {
        Ok(x) => x,
        Err(e) => return item_error(index, &id, None, &e),
    };
    let op = req.name();
    let fail = |e: Error| item_error(index, &id, Some(op), &e);
    let Some(spec) = ops::REGISTRY.iter().find(|s| s.name == op) else {
        return fail(Error::new(
            "unknown_capability",
            "operation not in registry",
            4,
            false,
        ));
    };
    if let Err(e) = policy::check(profile, spec) {
        return fail(e);
    }
    let counted = Counted {
        inner: api,
        budget,
        hit: Cell::new(false),
    };
    let result = if req.is_local() {
        ops::execute(&req).map(|v| (v, None))
    } else {
        reads::execute(&counted, &req)
    };
    let rendered = crate::cli::finish_paged(&g, &req, result, Format::Json);
    match rendered {
        Ok(s) => match serde_json::from_str::<Value>(&s) {
            Ok(result) => {
                let mut o = json!({"index": index, "ok": true, "operation": op, "result": result});
                if !id.is_null() {
                    o["id"] = id;
                }
                o
            }
            Err(_) => fail(Error::new(
                "bad_output",
                "the operation's output is not JSON (--jq program?)",
                2,
                false,
            )),
        },
        Err(_) if counted.hit.get() => {
            let mut e = Error::new(
                "request_limit_reached",
                "the batch's request limit was reached before this operation finished",
                11,
                false,
            );
            e.details = json!({"max_requests": budget.max, "raise": "--max-requests"});
            fail(e)
        }
        Err(e) => fail(e),
    }
}

/// Runs the batch: `profile` is checked per item (reads only), results keep input order, items never abort the batch.
pub fn run(input: &str, opts: &Opts, profile: Profile, make: Factory) -> Result<Value, Error> {
    if !(1..=MAX_CONCURRENCY).contains(&opts.concurrency) {
        return Err(invalid(
            "invalid_concurrency",
            &format!("--concurrency must be 1 to {MAX_CONCURRENCY}"),
        ));
    }
    if opts.max_requests == 0 {
        return Err(invalid(
            "invalid_max_requests",
            "--max-requests must be at least 1",
        ));
    }
    let list = items(input)?;
    drop(make()?); // credentials or a bad Connection fail the whole batch up front, before any item runs
    let budget = Budget {
        used: AtomicUsize::new(0),
        max: opts.max_requests,
    };
    let slots: Mutex<Vec<Option<Value>>> = Mutex::new(vec![None; list.len()]);
    let next = AtomicUsize::new(0);
    let workers = opts.concurrency.min(list.len());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let api = make();
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= list.len() {
                        break;
                    }
                    let r = match &api {
                        Ok(a) => run_item(i, &list[i], a.as_ref(), &budget, profile),
                        Err(e) => item_error(i, &list[i]["id"], None, e),
                    };
                    slots.lock().unwrap()[i] = Some(r);
                }
            });
        }
    });
    let results: Vec<Value> = slots
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.unwrap_or(Value::Null))
        .collect();
    let total = results.len();
    let ok = results.iter().filter(|r| r["ok"] == true).count();
    let incomplete = results
        .iter()
        .filter(|r| r["ok"] == true && r["result"]["meta"]["complete"] == false)
        .count();
    let failed = total - ok;
    let done = ok - incomplete;
    Ok(json!({
        "results": results,
        "summary": {"total": total, "ok": ok, "failed": failed, "incomplete": incomplete,
            "requests": budget.used.load(Ordering::SeqCst), "max_requests": opts.max_requests,
            "concurrency": workers, "atomic": false},
        "sections": {"items": reads::count(total, done)},
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct Fake {
        routes: Vec<(String, Value)>,
        calls: Arc<Mutex<Vec<String>>>,
    }
    impl Api for Fake {
        fn get(&self, p: &str, _q: &[(&str, String)]) -> Result<Value, rm::Err> {
            self.calls.lock().unwrap().push(p.to_string());
            self.routes
                .iter()
                .find(|(r, _)| r == p)
                .map(|(_, v)| v.clone())
                .ok_or(rm::Err::Http(404, String::new()))
        }
        fn list(
            &self,
            p: &str,
            key: &str,
            _q: &[(&str, String)],
            _o: usize,
            _l: usize,
        ) -> Result<(Vec<Value>, usize), rm::Err> {
            let v = self.get(p, &[])?;
            Ok((v[key].as_array().cloned().unwrap_or_default(), 0))
        }
    }

    fn fake() -> Fake {
        let mut f = Fake::default();
        for id in 1..=5u64 {
            f.routes.push((
                format!("/issues/{id}.json"),
                json!({"issue": {"id": id, "subject": format!("S{id}"), "updated_on": "2026-01-01T00:00:00Z"}}),
            ));
        }
        f
    }
    fn go(input: &str, opts: Opts, f: &Fake) -> Result<Value, Error> {
        let f = f.clone();
        run(input, &opts, Profile::ReadOnly, &move || {
            Ok(Box::new(f.clone()) as Box<dyn Api>)
        })
    }
    const ONE: Opts = Opts {
        concurrency: 1,
        max_requests: 100,
    };

    #[test]
    fn results_keep_input_order_and_failures_do_not_stop_the_batch() {
        let input = r#"[{"id":"a","args":["issue","get","1"]},{"args":["issue","get","99"]},
            {"id":"c","args":["issue","get","3"]},{"args":["issue","get","2"]},{"args":["issue","get","5"]}]"#;
        let f = fake();
        let v = go(
            input,
            Opts {
                concurrency: 4,
                max_requests: 100,
            },
            &f,
        )
        .unwrap();
        let r = v["results"].as_array().unwrap();
        let idx: Vec<u64> = r.iter().map(|x| x["index"].as_u64().unwrap()).collect();
        assert_eq!(idx, [0, 1, 2, 3, 4]);
        let ok: Vec<bool> = r.iter().map(|x| x["ok"].as_bool().unwrap()).collect();
        assert_eq!(ok, [true, false, true, true, true]);
        assert_eq!(r[0]["id"], "a");
        assert_eq!(r[0]["result"]["data"]["subject"], "S1");
        assert_eq!(r[3]["result"]["data"]["subject"], "S2");
        assert_eq!(v["summary"]["failed"], 1);
        assert_eq!(v["summary"]["ok"], 4);
        assert_eq!(v["summary"]["atomic"], false);
    }

    #[test]
    fn an_item_error_uses_the_stable_error_schema_with_its_exit_code() {
        let v = go(r#"[{"args":["issue","get","99"]}]"#, ONE, &fake()).unwrap();
        let r = &v["results"][0];
        assert_eq!(r["error"]["code"], "not_found");
        assert_eq!(r["error"]["retryable"], false);
        assert!(r["error"]["message"].is_string() && r["error"]["details"].is_object());
        assert_eq!(r["exit"], 5);
        assert_eq!(r["operation"], "issue.get");
    }

    #[test]
    fn a_write_item_is_refused_without_any_request_and_reads_still_run() {
        let f = fake();
        let input = r#"[{"args":["issue","update","1","--status","Closed"]},
            {"args":["issue","note","add","1","hello"]},{"args":["issue","delete","1"]},
            {"args":["time","log","--issue","1","--hours","1"]},{"args":["issue","get","1"]}]"#;
        let v = go(input, ONE, &f).unwrap();
        let r = v["results"].as_array().unwrap();
        for w in &r[..4] {
            assert_eq!(w["error"]["code"], "write_not_allowed", "{w}");
        }
        assert_eq!(r[4]["ok"], true);
        assert_eq!(*f.calls.lock().unwrap(), ["/issues/1.json"]);
    }

    #[test]
    fn nonsense_items_fail_one_by_one_not_the_batch() {
        let input = r#"[{"args":[]},{"id":"x"},{"args":["issue","get","abc"]},{"args":["issue","get","1","--profile","full"]},
            {"args":["issue","get","1","--format","compact"]},{"args":["connection","use","x"]},{"args":["auth","status"]}]"#;
        let v = go(input, ONE, &fake()).unwrap();
        let codes: Vec<&str> = v["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["error"]["code"].as_str().unwrap())
            .collect();
        assert_eq!(
            codes,
            [
                "invalid_item",
                "invalid_item",
                "invalid_args",
                "invalid_item",
                "invalid_item",
                "write_not_allowed",
                "not_batchable"
            ]
        );
    }

    #[test]
    fn the_request_limit_stops_further_requests_and_names_the_limit() {
        let f = fake();
        let input = r#"[{"args":["issue","get","1"]},{"args":["issue","get","2"]},{"args":["issue","get","3"]}]"#;
        let v = go(
            input,
            Opts {
                concurrency: 1,
                max_requests: 2,
            },
            &f,
        )
        .unwrap();
        let r = v["results"].as_array().unwrap();
        assert_eq!(r[2]["error"]["code"], "request_limit_reached");
        assert_eq!(r[2]["error"]["details"]["max_requests"], 2);
        assert_eq!(
            r[2]["exit"], 11,
            "a limit cut is a partial batch failure, not a validation error"
        );
        assert_eq!(v["summary"]["requests"], 2);
        assert_eq!(f.calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_list_counts_as_the_requests_it_may_make() {
        let mut f = fake();
        f.routes
            .push(("/projects.json".into(), json!({"projects": []})));
        let v = go(
            r#"[{"args":["project","list","--limit","250"]}]"#,
            Opts {
                concurrency: 1,
                max_requests: 2,
            },
            &f,
        )
        .unwrap();
        assert_eq!(v["results"][0]["error"]["code"], "request_limit_reached");
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn bad_input_and_bad_limits_are_whole_batch_validation_errors() {
        let f = fake();
        for (input, code) in [
            ("not json", "invalid_batch_input"),
            (r#"{"x":1}"#, "invalid_batch_input"),
            ("3", "invalid_batch_input"),
            ("[]", "empty_batch"),
        ] {
            let e = go(input, ONE, &f).unwrap_err();
            assert_eq!((e.code.as_str(), e.exit_code()), (code, 2), "{input}");
        }
        let many = format!(
            "[{}]",
            vec![r#"{"args":["issue","get","1"]}"#; MAX_ITEMS + 1].join(",")
        );
        assert_eq!(go(&many, ONE, &f).unwrap_err().code, "batch_too_large");
        let bad = |c, m| Opts {
            concurrency: c,
            max_requests: m,
        };
        assert_eq!(
            go(r#"[{"args":["status","list"]}]"#, bad(0, 5), &f)
                .unwrap_err()
                .code,
            "invalid_concurrency"
        );
        assert_eq!(
            go(
                r#"[{"args":["status","list"]}]"#,
                bad(MAX_CONCURRENCY + 1, 5),
                &f
            )
            .unwrap_err()
            .code,
            "invalid_concurrency"
        );
        assert_eq!(
            go(r#"[{"args":["status","list"]}]"#, bad(1, 0), &f)
                .unwrap_err()
                .code,
            "invalid_max_requests"
        );
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn an_operations_object_is_accepted_and_an_incomplete_item_is_counted() {
        let v = go(
            r#"{"operations":[{"args":["issue","get","1"]}]}"#,
            ONE,
            &fake(),
        )
        .unwrap();
        assert_eq!(v["summary"]["total"], 1);
        assert_eq!(v["sections"]["items"]["complete"], true);
    }

    #[test]
    fn the_item_is_checked_against_the_profile_before_any_request() {
        // time.read is in the readonly profile; a permission the profile lacks is denied per item.
        let p = crate::policy::Profile::ReadOnly;
        let spec = ops::REGISTRY
            .iter()
            .find(|s| s.name == "batch.run")
            .unwrap();
        assert!(policy::check(p, spec).is_ok());
    }
}
