//! CLI integration tests (P0 release gate, scenarios A-F and I of the spec): the real binary against the mock Redmine
//! in scripts/stand/mock_redmine.py. Secrets go through the real `--store-secret` path into a per-test file store
//! (`REDMINE_TUI_SECRET_FILE`), never the OS keychain; the one keychain check is `keychain_round_trip` (ignored).
#![cfg(target_os = "macos")]

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);
const BIN: &str = env!("CARGO_BIN_EXE_redmine_tui");

struct Mock {
    child: Child,
    port: u16,
}

impl Mock {
    fn start(key: &str, label: &str) -> Mock {
        Mock::start_with(key, label, &[])
    }
    fn start_with(key: &str, label: &str, env: &[(&str, &str)]) -> Mock {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/stand/mock_redmine.py");
        let mut child = Command::new("python3")
            .arg("-I")
            .arg(script)
            .env("MOCK_API_KEY", key)
            .env("MOCK_LABEL", label)
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3 starts the mock");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line
            .trim()
            .strip_prefix("PORT=")
            .expect("PORT= line")
            .parse()
            .unwrap();
        Mock { child, port }
    }
    fn get(&self, path: &str) -> Value {
        ureq::get(&format!("http://127.0.0.1:{}{path}", self.port))
            .call()
            .unwrap()
            .into_json()
            .unwrap()
    }
    /// Write requests the Server saw: (method, path, body).
    fn writes(&self) -> Vec<(String, String, Value)> {
        self.get("/__bodies")["writes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| {
                (
                    w[0].as_str().unwrap().into(),
                    w[1].as_str().unwrap().into(),
                    w[2].clone(),
                )
            })
            .collect()
    }
    fn count(&self, method: &str, path: &str) -> usize {
        self.writes()
            .iter()
            .filter(|w| w.0 == method && w.1 == path)
            .count()
    }
    /// Raw GET (path, query string) pairs the Server saw.
    fn gets(&self) -> Vec<(String, String)> {
        self.get("/__raw")["gets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| (g[0].as_str().unwrap().into(), g[1].as_str().unwrap().into()))
            .collect()
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", self.stdout))
    }
    fn err(&self) -> Value {
        serde_json::from_str(&self.stderr)
            .unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {}", self.stderr))
    }
    /// Asserts a refusal: exit code, empty stdout, machine-readable error code on stderr.
    fn assert_error(&self, code: i32, name: &str) {
        assert_eq!(self.code, code, "exit code; stderr: {}", self.stderr);
        assert_eq!(self.stdout, "", "a failed command prints nothing on stdout");
        assert_eq!(self.err()["error"]["code"], name, "stderr: {}", self.stderr);
    }
}

/// A config directory with named Connections, each backed by its own mock Server and keychain entry.
struct Stand {
    dir: PathBuf,
    conns: Vec<String>,
    mocks: Vec<Mock>,
}

impl Stand {
    /// `servers`: (key, label) per Connection; the Connections are named c0, c1, ... with a per-test prefix.
    fn new(servers: &[(&str, &str)]) -> Stand {
        Stand::build(servers, true)
    }
    /// Like `new`, but nothing is stored in the keyring (an empty keyring, as on a headless runner).
    fn unstored(servers: &[(&str, &str)]) -> Stand {
        Stand::build(servers, false)
    }
    fn build(servers: &[(&str, &str)], store: bool) -> Stand {
        let id = format!(
            "cli-it-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        );
        let dir = std::env::temp_dir().join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Stand {
            dir,
            conns: vec![],
            mocks: vec![],
        };
        let mut toml = format!("active = \"{id}-0\"\npage_size = 25\n");
        for (i, (key, label)) in servers.iter().enumerate() {
            let m = Mock::start(key, label);
            let name = format!("{id}-{i}");
            toml += &format!(
                "[[connection]]\nname = \"{name}\"\nurl = \"http://127.0.0.1:{}\"\nauth = \"apikey\"\nallow_http = true\n",
                m.port
            );
            s.conns.push(name.clone());
            s.mocks.push(m);
            if store {
                s.store_key(&name, key);
            }
        }
        std::fs::write(s.dir.join("config.toml"), toml).unwrap();
        s
    }
    fn store_key(&self, conn: &str, key: &str) {
        let mut c = Command::new(BIN)
            .args(["--store-secret", conn, "api_key"])
            .env("REDMINE_TUI_CONFIG_DIR", &self.dir)
            .env("REDMINE_TUI_SECRET_FILE", self.dir.join("secrets.json"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(key.as_bytes()).unwrap();
        assert!(c.wait().unwrap().success());
    }
    fn one() -> Stand {
        Stand::new(&[("k3y", "")])
    }
    fn mock(&self) -> &Mock {
        &self.mocks[0]
    }
    fn run(&self, args: &[&str]) -> Out {
        self.run_in(args, "")
    }
    /// Like `run`, with `input` on stdin.
    fn run_in(&self, args: &[&str], input: &str) -> Out {
        self.run_env(args, input, &[])
    }
    /// Like `run_in`, with extra variables in the caller's environment.
    fn run_env(&self, args: &[&str], input: &str, env: &[(&str, &str)]) -> Out {
        let mut child = Command::new(BIN)
            .args(args)
            .env_remove("REDMINE_TUI_PROFILE")
            .env_remove("REDMINE_URL")
            .env_remove("REDMINE_API_KEY")
            .env_remove("REDMINE_ALLOW_HTTP")
            .envs(env.iter().copied())
            .env("REDMINE_TUI_CONFIG_DIR", &self.dir)
            .env("REDMINE_TUI_SECRET_FILE", self.dir.join("secrets.json"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let o = child.wait_with_output().unwrap();
        Out {
            code: o.status.code().unwrap(),
            stdout: String::from_utf8(o.stdout).unwrap(),
            stderr: String::from_utf8(o.stderr).unwrap(),
        }
    }
    fn write_file(&self, name: &str, body: &str) -> String {
        let p = self.dir.join(name);
        std::fs::write(&p, body).unwrap();
        p.to_string_lossy().into_owned()
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ---- A: find my open issues in one call, without extra detail ----

#[test]
fn a_compact_issue_list_is_one_call_with_a_pinned_snapshot() {
    let s = Stand::one();
    let o = s.run(&[
        "issue",
        "list",
        "--project",
        "alpha",
        "--status",
        "open",
        "--assignee",
        "@me",
        "--fields",
        "id,subject,status",
        "--format",
        "compact",
        "--limit",
        "3",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.stdout,
        "@schema issues/v1\n@fields id,subject,status\n\
         [1,\"Printer on fire\",{\"id\":1,\"name\":\"New\"}]\n\
         [4,\"Chatty issue\",{\"id\":2,\"name\":\"In Progress\"}]\n\
         [7,\"Issue 7\",{\"id\":1,\"name\":\"New\"}]\n\
         @untrusted subject\n\
         @page returned=3 total=90 more=true\n"
    );
    let gets = s.mock().gets();
    assert_eq!(gets.len(), 1, "an identifier needs no lookup: {gets:?}");
    let (path, q) = &gets[0];
    assert_eq!(path, "/issues.json");
    for part in [
        "project_id=alpha",
        "op%5Bstatus_id%5D=o",
        "v%5Bassigned_to_id%5D%5B%5D=me",
        "limit=3",
    ] {
        assert!(q.contains(part), "{part} missing from {q}");
    }
    assert!(s.mock().writes().is_empty());
}

#[test]
fn a_json_list_snapshot_has_data_page_and_meta_and_the_minimal_view() {
    let s = Stand::one();
    let o = s.run(&[
        "issue",
        "list",
        "--project",
        "alpha",
        "--limit",
        "1",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.stdout.trim_end(),
        r#"{"data":[{"assigned_to":{"id":5},"id":1,"status":{"id":1},"subject":"Printer on fire","updated_on":"2026-01-02T10:00:00Z"}],"meta":{"complete":true,"untrusted":["subject"]},"page":{"has_more":true,"limit":1,"offset":0,"returned":1,"total":270}}"#
    );
    // --view standard still adds priority and tracker
    let o = s.run(&[
        "issue",
        "list",
        "--project",
        "alpha",
        "--limit",
        "1",
        "--view",
        "standard",
        "--format",
        "json",
    ]);
    let row = &o.json()["data"][0];
    assert_eq!(row["tracker"]["name"], "Bug");
    assert_eq!(row["priority"]["name"], "Normal");
}

#[test]
fn a_unknown_field_is_an_error_not_silence_and_unrequested_stays_absent() {
    let s = Stand::one();
    s.run(&["issue", "list", "--fields", "id,nope", "--format", "json"])
        .assert_error(2, "unknown_field");
    let o = s.run(&[
        "issue",
        "get",
        "2",
        "--fields",
        "id,parent.id",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert!(
        d["parent"]["id"].is_null(),
        "null for a requested field the issue lacks: {d}"
    );
    assert!(d.get("subject").is_none(), "unrequested stays absent: {d}");
}

#[test]
fn a_machine_output_never_contains_ansi_even_when_the_server_text_does() {
    let s = Stand::one();
    // issue 1's description holds a raw ESC sequence
    let o = s.run(&[
        "issue",
        "get",
        "1",
        "--fields",
        "id,description",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(
        !o.stdout.contains('\u{1b}') && !o.stdout.contains("\\u001b"),
        "{}",
        o.stdout
    );
}

// ---- B: newest notes with completeness ----

#[test]
fn b_last_notes_are_the_newest_with_completeness_information() {
    let s = Stand::one();
    let o = s.run(&[
        "issue",
        "get",
        "4",
        "--section",
        "notes",
        "--last",
        "2",
        "--format",
        "json",
        "--fields",
        "id,subject,notes",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.stdout.trim_end(),
        r#"{"data":{"id":4,"notes":[{"created_on":"2026-02-06T10:00:00Z","id":405,"notes":"note number 6","private_notes":false,"user":{"id":5,"name":"Mock User"}},{"created_on":"2026-02-07T10:00:00Z","id":406,"notes":"note number 7","private_notes":false,"user":{"id":5,"name":"Mock User"}}],"subject":"Chatty issue"},"meta":{"complete":false,"omitted":{"notes":5},"untrusted":["notes.notes","notes.user.name","subject"]}}"#
    );
    let gets = s.mock().gets();
    assert_eq!(
        gets,
        vec![("/issues/4.json".to_string(), "include=journals".to_string())],
        "only the journals were requested"
    );
}

#[test]
fn b_strict_turns_incomplete_notes_into_exit_13_and_a_full_read_is_complete() {
    let s = Stand::one();
    let o = s.run(&[
        "--strict",
        "issue",
        "get",
        "4",
        "--section",
        "notes",
        "--last",
        "2",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 13, "{}", o.stderr);
    assert_eq!(o.stdout, "");
    let o = s.run(&[
        "--strict",
        "issue",
        "get",
        "4",
        "--section",
        "notes",
        "--last",
        "7",
        "--fields",
        "notes",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["meta"]["complete"], true);
}

// ---- C: update by status name, only explicit fields, verified ----

#[test]
fn c_update_resolves_the_status_sends_only_that_field_and_verifies_by_reload() {
    let s = Stand::one();
    let o = s.run(&[
        "--profile",
        "developer",
        "issue",
        "update",
        "1",
        "--status",
        "Resolved",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.stdout.trim_end(),
        r#"{"data":{"changed":["status"],"id":1,"verified":true},"meta":{"complete":true}}"#
    );
    let w = s.mock().writes();
    assert_eq!(w.len(), 1);
    assert_eq!(
        (w[0].0.as_str(), w[0].1.as_str()),
        ("PUT", "/issues/1.json")
    );
    assert_eq!(w[0].2, serde_json::json!({"issue": {"status_id": 4}}));
    let o = s.run(&[
        "issue",
        "get",
        "1",
        "--fields",
        "status.name",
        "--format",
        "json",
    ]);
    assert_eq!(
        o.json()["data"]["status"]["name"],
        "Resolved",
        "the Server copy shows the write"
    );
}

#[test]
fn c_a_status_outside_the_workflow_or_ambiguous_is_refused_before_any_write() {
    let s = Stand::one();
    let o = s.run(&[
        "--profile",
        "developer",
        "issue",
        "update",
        "1",
        "--status",
        "Closed",
    ]);
    o.assert_error(2, "invalid_status");
    let err = o.err();
    let allowed: Vec<&str> = err["error"]["details"]["allowed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(allowed, ["In Progress", "Resolved"]);
    s.run(&[
        "--profile",
        "developer",
        "issue",
        "update",
        "1",
        "--status",
        "Res",
    ])
    .assert_error(6, "ambiguous_ref");
    s.run(&["--profile", "developer", "issue", "update", "1"])
        .assert_error(2, "no_changes");
    assert!(s.mock().writes().is_empty());
}

#[test]
fn c_dry_run_sends_nothing_and_says_it_is_not_a_guarantee() {
    let s = Stand::one();
    let o = s.run(&[
        "--profile",
        "developer",
        "--dry-run",
        "issue",
        "update",
        "1",
        "--subject",
        "Dry",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(
        (d["dry_run"].clone(), d["guaranteed"].clone()),
        (true.into(), false.into())
    );
    assert_eq!(
        d["would_send"]["body"],
        serde_json::json!({"issue": {"subject": "Dry"}})
    );
    assert!(s.mock().writes().is_empty());
}

// ---- D: policy is checked before any HTTP ----

#[test]
fn d_developer_cannot_delete_and_nothing_reaches_the_server() {
    let s = Stand::one();
    s.run(&["--profile", "developer", "issue", "delete", "2"])
        .assert_error(4, "policy_denied");
    assert!(s.mock().writes().is_empty(), "no DELETE sent");
    assert!(s.mock().gets().is_empty(), "no request of any kind");
}

#[test]
fn d_the_default_profile_is_readonly_and_dry_run_does_not_bypass_it() {
    let s = Stand::one();
    for args in [
        vec!["issue", "create", "--project", "alpha", "--subject", "x"],
        vec!["issue", "update", "1", "--subject", "x"],
        vec!["issue", "note", "add", "1", "x"],
        vec!["issue", "relation", "add", "1", "--target", "2"],
        vec!["issue", "delete", "1"],
        vec!["--dry-run", "issue", "update", "1", "--subject", "x"],
        vec!["--profile", "readonly", "--dry-run", "issue", "delete", "1"],
    ] {
        s.run(&args).assert_error(4, "policy_denied");
    }
    s.run(&["--profile", "root", "issue", "list"])
        .assert_error(2, "unknown_profile");
    assert!(
        s.mock().writes().is_empty() && s.mock().gets().is_empty(),
        "denied before any network access"
    );
}

#[test]
fn d_the_environment_profile_applies_and_the_flag_wins_over_it() {
    let s = Stand::one();
    let run_env = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("REDMINE_TUI_CONFIG_DIR", &s.dir)
            .env("REDMINE_TUI_SECRET_FILE", s.dir.join("secrets.json"))
            .env("REDMINE_TUI_PROFILE", "developer")
            .stdin(Stdio::null())
            .output()
            .unwrap()
            .status
            .code()
            .unwrap()
    };
    assert_eq!(run_env(&["issue", "update", "1", "--subject", "Env"]), 0);
    assert_eq!(
        run_env(&[
            "--profile",
            "readonly",
            "issue",
            "update",
            "1",
            "--subject",
            "Env2"
        ]),
        4
    );
    assert_eq!(s.mock().count("PUT", "/issues/1.json"), 1);
}

#[test]
fn d_operator_may_delete_and_the_deletion_is_verified() {
    let s = Stand::one();
    let o = s.run(&[
        "--profile",
        "operator",
        "issue",
        "delete",
        "2",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(
        (d["id"].clone(), d["verified"].clone()),
        (2.into(), true.into())
    );
    assert_eq!(s.mock().count("DELETE", "/issues/2.json"), 1);
}

#[test]
fn d_a_server_refusal_is_shown_with_the_servers_reason() {
    let s = Stand::one();
    let o = s.run(&[
        "--profile",
        "developer",
        "issue",
        "update",
        "1",
        "--subject",
        "",
    ]);
    o.assert_error(2, "rejected_by_server");
    assert!(o.stderr.contains("Subject cannot be blank"), "{}", o.stderr);
}

// ---- E: ambiguous write, never retried ----

#[test]
fn e_a_timeout_during_a_note_write_is_ambiguous_and_sent_exactly_once() {
    let s = Stand::one();
    let o = s.run(&["--profile", "developer", "issue", "note", "add", "900", "x"]);
    o.assert_error(9, "ambiguous_write");
    assert_eq!(o.err()["error"]["retryable"], false);
    assert_eq!(
        s.mock().count("PUT", "/issues/900.json"),
        1,
        "no blind retry"
    );
}

#[test]
fn e_ambiguous_create_and_update_are_not_retried_either() {
    let s = Stand::one();
    s.run(&[
        "--profile",
        "developer",
        "issue",
        "create",
        "--project",
        "alpha",
        "--subject",
        "TIMEOUT",
    ])
    .assert_error(9, "ambiguous_write");
    assert_eq!(s.mock().count("POST", "/issues.json"), 1);
    s.run(&[
        "--profile",
        "developer",
        "issue",
        "update",
        "900",
        "--subject",
        "x",
    ])
    .assert_error(9, "ambiguous_write");
    assert_eq!(s.mock().count("PUT", "/issues/900.json"), 1);
}

#[test]
fn e_a_note_is_verified_only_by_a_new_journal_and_an_identical_older_note_does_not_count() {
    let s = Stand::one();
    let add = || {
        s.run(&[
            "--profile",
            "developer",
            "issue",
            "note",
            "add",
            "4",
            "same text",
            "--format",
            "json",
        ])
    };
    let (a, b) = (add(), add());
    for o in [&a, &b] {
        assert_eq!(o.code, 0, "{}", o.stderr);
        assert_eq!(o.json()["data"]["verified"], true);
    }
    assert_ne!(a.json()["data"]["note_id"], b.json()["data"]["note_id"]);
}

// ---- F: two Connections with the same issue id stay isolated ----

#[test]
fn f_the_same_issue_id_on_two_connections_returns_each_servers_own_data() {
    let s = Stand::new(&[("keyA", ""), ("keyB", " (server B)")]);
    let subject = |conn: &str| {
        let o = s.run(&[
            "--connection",
            conn,
            "issue",
            "get",
            "1",
            "--fields",
            "subject",
            "--format",
            "json",
        ]);
        assert_eq!(o.code, 0, "{}", o.stderr);
        o.json()["data"]["subject"].as_str().unwrap().to_string()
    };
    assert_eq!(subject(&s.conns[0]), "Printer on fire");
    assert_eq!(subject(&s.conns[1]), "Printer on fire (server B)");
    // the saved default is the first Connection
    let o = s.run(&[
        "issue", "get", "1", "--fields", "subject", "--format", "json",
    ]);
    assert_eq!(o.json()["data"]["subject"], "Printer on fire");
}

#[test]
fn f_a_write_on_one_connection_never_reaches_the_other_server() {
    let s = Stand::new(&[("keyA", ""), ("keyB", " (server B)")]);
    let o = s.run(&[
        "--connection",
        &s.conns[1],
        "--profile",
        "developer",
        "issue",
        "update",
        "1",
        "--status",
        "Resolved",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(s.mocks[1].count("PUT", "/issues/1.json"), 1);
    assert!(s.mocks[0].writes().is_empty());
    let status = |conn: &str| {
        let o = s.run(&[
            "--connection",
            conn,
            "issue",
            "get",
            "1",
            "--fields",
            "status.name",
            "--format",
            "json",
        ]);
        o.json()["data"]["status"]["name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(status(&s.conns[0]), "New");
    assert_eq!(status(&s.conns[1]), "Resolved");
}

#[test]
fn f_credentials_are_per_connection_and_a_wrong_key_is_an_auth_error() {
    let s = Stand::new(&[("keyA", ""), ("keyB", "")]);
    for c in &s.conns {
        let o = s.run(&["--connection", c, "user", "me", "--format", "json"]);
        assert_eq!(o.code, 0, "{}", o.stderr);
    }
    // give Connection 1 the key of Server A: it must fail while Connection 0 keeps working
    s.store_key(&s.conns[1], "keyA");
    s.run(&["--connection", &s.conns[1], "user", "me"])
        .assert_error(3, "auth_failed");
    assert_eq!(s.run(&["--connection", &s.conns[0], "user", "me"]).code, 0);
}

#[test]
fn f_listing_connections_leaks_no_secret_and_an_unknown_connection_is_refused() {
    let s = Stand::new(&[("keyA", ""), ("keyB", "")]);
    let o = s.run(&["connection", "list", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"].as_array().unwrap().len(), 2);
    assert!(!o.stdout.contains("keyA") && !o.stdout.contains("keyB"));
    s.run(&["--connection", "nope", "issue", "list"])
        .assert_error(2, "unknown_connection");
    assert!(
        s.mocks.iter().all(|m| m.gets().is_empty()),
        "refused before any request"
    );
}

// ---- I: the TUI and Herdr integration entry points keep working ----

fn stub_herdr(dir: &Path) -> (PathBuf, PathBuf) {
    let log = dir.join("herdr-calls.txt");
    let stub = dir.join("herdr-stub");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$1 $2\" in\n  'pane current') echo '{{\"result\":{{\"pane\":{{\"cwd\":\"/work/dir\"}}}}}}';;\n  *) echo '{{\"result\":{{}}}}';;\nesac\n",
            log.display()
        ),
    )
    .unwrap();
    Command::new("chmod")
        .args(["+x", stub.to_str().unwrap()])
        .status()
        .unwrap();
    (stub, log)
}

#[test]
fn i_action_open_asks_herdr_for_the_plugin_pane_next_to_the_current_one() {
    let s = Stand::one();
    let (stub, log) = stub_herdr(&s.dir);
    let o = Command::new(BIN)
        .args(["--action", "open"])
        .env("REDMINE_TUI_CONFIG_DIR", &s.dir)
        .env("REDMINE_TUI_SECRET_FILE", s.dir.join("secrets.json"))
        .env("HERDR_BIN_PATH", &stub)
        .env("HERDR_PANE_ID", "p7")
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let calls = std::fs::read_to_string(log).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines[0], "pane current --pane p7");
    assert_eq!(
        lines[1],
        "plugin pane open --plugin bkv.redmine --entrypoint pane --placement split --direction right --cwd /work/dir --target-pane p7"
    );
}

#[test]
fn i_an_unknown_action_is_a_usage_error_and_herdr_failures_exit_1() {
    let s = Stand::one();
    assert_eq!(s.run(&["--action", "bogus"]).code, 2);
    let o = Command::new(BIN)
        .args(["--action", "open"])
        .env("REDMINE_TUI_CONFIG_DIR", &s.dir)
        .env("REDMINE_TUI_SECRET_FILE", s.dir.join("secrets.json"))
        .env("HERDR_BIN_PATH", "/nonexistent/herdr")
        .env_remove("HERDR_PANE_ID")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("herdr"));
}

#[test]
fn p2_action_open_outside_herdr_says_it_needs_herdr() {
    let s = Stand::one();
    let o = Command::new(BIN)
        .args(["--action", "open"])
        .env("REDMINE_TUI_CONFIG_DIR", &s.dir)
        .env("REDMINE_TUI_SECRET_FILE", s.dir.join("secrets.json"))
        .env("HERDR_BIN_PATH", "/nonexistent/herdr")
        .env_remove("HERDR_PANE_ID")
        .env_remove("HERDR_WORKSPACE_ID")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("--action open requires Herdr"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn i_store_secret_reads_stdin_and_the_secret_never_appears_in_output() {
    let s = Stand::one();
    // the harness stored 'k3y' through --store-secret (stdin); the CLI then authenticates with it
    let o = s.run(&["auth", "status", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["authenticated"], true);
    assert!(!o.stdout.contains("k3y") && !o.stderr.contains("k3y"));
    assert!(
        !s.run(&["capabilities", "--format", "json"])
            .stdout
            .contains("k3y")
    );
}

#[test]
fn i_the_plugin_manifest_still_launches_the_binary_for_the_pane_and_the_open_action() {
    let m =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("herdr-plugin.toml"))
            .unwrap();
    let m: toml::Value = toml::from_str(&m).unwrap();
    assert_eq!(m["id"].as_str(), Some("bkv.redmine"));
    assert_eq!(
        m["panes"][0]["command"][0].as_str(),
        Some("bin/redmine_tui")
    );
    let open: Vec<&str> = m["actions"][0]["command"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(open, ["bin/redmine_tui", "--action", "open"]);
    let build: Vec<&str> = m["build"][0]["command"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(
        build,
        ["cargo", "install", "--path", ".", "--root", ".", "--locked"]
    );
}

#[test]
fn i_cli_commands_work_without_herdr() {
    let s = Stand::one();
    let o = Command::new(BIN)
        .args([
            "issue", "list", "--limit", "1", "--fields", "id", "--format", "json",
        ])
        .env("REDMINE_TUI_CONFIG_DIR", &s.dir)
        .env("REDMINE_TUI_SECRET_FILE", s.dir.join("secrets.json"))
        .env("HERDR_BIN_PATH", "/nonexistent/herdr")
        .env("PATH", "/usr/bin:/bin")
        .env_remove("HERDR_PANE_ID")
        .env_remove("HERDR_WORKSPACE_ID")
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
}

// ---- error contract: stable codes, JSON on stderr, empty stdout ----

#[test]
fn errors_use_stable_codes_with_a_json_body_on_stderr_and_nothing_on_stdout() {
    let s = Stand::one();
    s.run(&["issue", "get", "99999", "--format", "json"])
        .assert_error(5, "not_found");
    s.run(&["issue", "get", "3", "--format", "json"])
        .assert_error(4, "server_denied");
    assert_eq!(
        s.run(&["issue", "get", "abc"]).code,
        2,
        "clap usage errors are exit 2 with a plain-text message, not the JSON error body"
    );
    s.store_key(&s.conns[0], "wrong");
    let o = s.run(&["issue", "list"]);
    o.assert_error(3, "auth_failed");
    assert_eq!(o.err()["error"]["retryable"], false);
}

#[test]
fn dead_server_is_a_retryable_network_error_for_reads_and_for_writes_that_never_left() {
    let mut s = Stand::one();
    s.mocks[0].child.kill().unwrap();
    s.mocks[0].child.wait().unwrap();
    let o = s.run(&["issue", "list"]);
    o.assert_error(8, "network");
    assert_eq!(o.err()["error"]["retryable"], true);
    s.run(&[
        "--profile",
        "developer",
        "issue",
        "update",
        "1",
        "--subject",
        "x",
    ])
    .assert_error(8, "network");
    s.mocks.clear();
}

#[test]
fn output_budget_and_jq_apply_locally_and_a_budget_too_small_is_an_error_not_broken_json() {
    let s = Stand::one();
    let o = s.run(&[
        "issue", "list", "--limit", "5", "--fields", "id", "--jq", "map(.id)", "--format", "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.stdout.trim_end(), "[1,2,3,4,5]");
    let o = s.run(&[
        "issue",
        "list",
        "--limit",
        "5",
        "--fields",
        "id,subject",
        "--max-output-chars",
        "230",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["meta"]["complete"], false);
    assert!(o.stdout.chars().count() <= 230);
    let o = s.run(&[
        "issue",
        "list",
        "--limit",
        "5",
        "--max-output-chars",
        "5",
        "--format",
        "json",
    ]);
    assert_eq!(o.stdout, "", "no invalid JSON on stdout");
    assert_ne!(o.code, 0);
}

#[test]
fn plain_http_to_a_non_local_host_is_refused_even_when_allow_http_is_set() {
    let s = Stand::one();
    let mut toml = std::fs::read_to_string(s.dir.join("config.toml")).unwrap();
    toml += "[[connection]]\nname = \"remote\"\nurl = \"http://redmine.example.com\"\nauth = \"apikey\"\nallow_http = true\n";
    std::fs::write(s.dir.join("config.toml"), toml).unwrap();
    let o = s.run(&["--connection", "remote", "issue", "list"]);
    assert_ne!(o.code, 0);
    assert_eq!(o.stdout, "");
    assert!(o.stderr.contains("HTTPS required"), "{}", o.stderr);
}

// ---- P1-1: time entries, versions, issue categories ----

#[test]
fn p11_time_summary_pages_through_every_entry_and_says_when_it_could_not() {
    let s = Stand::one();
    let o = s.run(&["time", "summary", "--by", "user", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let j = o.json();
    let d = &j["data"];
    assert_eq!(d["entries"], 230);
    assert_eq!(d["total_hours"], 201.25);
    assert_eq!(d["complete"], true);
    assert_eq!(j["meta"]["complete"], true);
    assert_eq!(d["groups"][0]["key"], "Mock User");
    assert_eq!(d["groups"][0]["hours"], 143.75);
    assert_eq!(d["groups"][1]["hours"], 57.5);
    let pages: Vec<String> = s
        .mock()
        .gets()
        .into_iter()
        .filter(|g| g.0 == "/time_entries.json")
        .map(|g| g.1)
        .collect();
    assert_eq!(pages.len(), 3, "230 rows at 100 per request: {pages:?}");
    assert!(pages[1].contains("offset=100") && pages[2].contains("offset=200"));

    let o = s.run(&[
        "time",
        "summary",
        "--max-entries",
        "100",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let j = o.json();
    assert_eq!(j["data"]["complete"], false);
    assert_eq!(j["data"]["entries"], 100);
    assert_eq!(j["meta"]["complete"], false);
    assert_eq!(j["meta"]["omitted"]["entries"], 130);
    s.run(&["time", "summary", "--max-entries", "100", "--strict"])
        .assert_error(13, "incomplete_output");
}

#[test]
fn p11_time_list_sends_every_filter_and_returns_only_matching_rows() {
    let s = Stand::one();
    let o = s.run(&[
        "time",
        "list",
        "--user",
        "@me",
        "--project",
        "alpha",
        "--activity",
        "Design",
        "--from",
        "2026-03-01",
        "--to",
        "2026-03-05",
        "--limit",
        "100",
        "--format",
        "json",
        "--fields",
        "id,user.name,activity.name,spent_on,hours",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let j = o.json();
    let rows = j["data"].as_array().unwrap();
    assert!(!rows.is_empty());
    for r in rows {
        assert_eq!(r["user"]["name"], "Mock User");
        assert_eq!(r["activity"]["name"], "Design");
        let day = r["spent_on"].as_str().unwrap();
        assert!(("2026-03-01"..="2026-03-05").contains(&day), "{day}");
        assert_eq!(r["hours"], 1.25);
    }
    assert_eq!(j["page"]["total"], rows.len());
    s.run(&["time", "list", "--from", "next-week"])
        .assert_error(2, "invalid_date");
}

#[test]
fn p11_time_log_update_delete_are_verified_policy_gated_and_never_retried() {
    let s = Stand::one();
    s.run(&["time", "log", "--issue", "1", "--hours", "1.5"])
        .assert_error(4, "policy_denied");
    let o = s.run(&[
        "--profile",
        "developer",
        "time",
        "log",
        "--issue",
        "1",
        "--hours",
        "1.5",
        "--activity",
        "Design",
        "--date",
        "2026-03-10",
        "--comments",
        "stand run",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = o.json()["data"].clone();
    assert_eq!(d["verified"], true);
    assert_eq!(
        d["changed"],
        serde_json::json!(["issue", "hours", "activity", "date", "comments"])
    );
    let id = d["id"].as_u64().unwrap();
    let w = s.mock().writes();
    assert_eq!(w.len(), 1);
    assert_eq!(
        w[0].2,
        serde_json::json!({"time_entry": {"issue_id": 1, "hours": 1.5, "activity_id": 10, "spent_on": "2026-03-10", "comments": "stand run"}})
    );
    let got = s.run(&["time", "get", &id.to_string(), "--format", "json"]);
    assert_eq!(got.json()["data"]["hours"], 1.5);

    let o = s.run(&[
        "--profile",
        "developer",
        "time",
        "update",
        &id.to_string(),
        "--hours",
        "2",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.json()["data"],
        serde_json::json!({"id": id, "changed": ["hours"], "verified": true})
    );
    assert_eq!(
        s.mock().writes().last().unwrap().2,
        serde_json::json!({"time_entry": {"hours": 2.0}})
    );

    let before = s.mock().writes().len();
    s.run(&["--profile", "developer", "time", "delete", &id.to_string()])
        .assert_error(4, "policy_denied");
    assert_eq!(s.mock().writes().len(), before, "denied before any DELETE");
    let o = s.run(&[
        "--profile",
        "operator",
        "time",
        "delete",
        &id.to_string(),
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["verified"], true);
    s.run(&["time", "get", &id.to_string()])
        .assert_error(5, "not_found");
}

#[test]
fn p11_time_log_validates_locally_shows_the_server_reason_and_a_timeout_is_ambiguous() {
    let s = Stand::one();
    let dev = ["--profile", "developer", "time", "log"];
    let run = |extra: &[&str]| s.run(&[&dev[..], extra].concat());
    run(&["--issue", "1", "--hours", "1:30"]).assert_error(2, "invalid_hours");
    run(&["--issue", "1"]).assert_error(2, "missing_field");
    run(&["--hours", "1"]).assert_error(2, "missing_field");
    run(&["--issue", "1", "--hours", "1", "--activity", "Testing"]).assert_error(5, "unknown_ref");
    assert!(s.mock().writes().is_empty(), "nothing reached the Server");
    let o = run(&["--issue", "999", "--hours", "1"]);
    o.assert_error(2, "rejected_by_server");
    assert!(
        o.err()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Issue is invalid")
    );
    let o = run(&["--issue", "1", "--hours", "1", "--comments", "TIMEOUT"]);
    o.assert_error(9, "ambiguous_write");
    assert_eq!(
        s.mock().count("POST", "/time_entries.json"),
        2,
        "one attempt each, no retry"
    );
}

#[test]
fn p11_time_log_dry_run_shows_the_request_and_sends_nothing() {
    let s = Stand::one();
    let o = s.run(&[
        "--profile",
        "developer",
        "--dry-run",
        "time",
        "log",
        "--issue",
        "1",
        "--hours",
        "0.25",
        "--activity",
        "Development",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(d["dry_run"], true);
    assert_eq!(d["would_send"]["path"], "/time_entries.json");
    assert_eq!(
        d["would_send"]["body"],
        serde_json::json!({"time_entry": {"issue_id": 1, "hours": 0.25, "activity_id": 9}})
    );
    assert!(s.mock().writes().is_empty());
}

#[test]
fn p11_versions_resolve_by_name_report_a_dropped_sharing_and_deletes_need_operator() {
    let s = Stand::one();
    let o = s.run(&["version", "list", "--project", "alpha", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["page"]["total"], 2);
    let o = s.run(&[
        "version",
        "get",
        "2.0",
        "--project",
        "Alpha",
        "--format",
        "json",
    ]);
    assert_eq!(o.json()["data"]["due_date"], "2026-12-01");
    s.run(&["version", "get", "2.0"])
        .assert_error(2, "project_required");

    s.run(&[
        "--profile",
        "developer",
        "version",
        "create",
        "--project",
        "alpha",
        "--name",
        "3.0",
    ])
    .assert_error(4, "policy_denied");
    let o = s.run(&[
        "--profile",
        "operator",
        "version",
        "create",
        "--project",
        "alpha",
        "--name",
        "3.0",
        "--status",
        "locked",
        "--sharing",
        "system",
        "--due",
        "2026-09-01",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = o.json()["data"].clone();
    assert_eq!(
        d["verified"], false,
        "the Server drops a sharing the project may not use"
    );
    assert_eq!(d["mismatched"], serde_json::json!(["sharing"]));
    let id = d["id"].as_u64().unwrap().to_string();

    let o = s.run(&[
        "--profile",
        "operator",
        "version",
        "update",
        &id,
        "--due",
        "none",
        "--status",
        "closed",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["verified"], true);
    assert_eq!(
        s.mock().writes().last().unwrap().2,
        serde_json::json!({"version": {"status": "closed", "due_date": ""}})
    );
    let o = s.run(&[
        "version",
        "get",
        &id,
        "--format",
        "json",
        "--fields",
        "name,status,due_date",
    ]);
    assert_eq!(
        o.json()["data"],
        serde_json::json!({"name": "3.0", "status": "closed", "due_date": null})
    );

    s.run(&[
        "--profile",
        "developer",
        "issue",
        "update",
        "2",
        "--fixed-version",
        "2.0",
    ]);
    let o = s.run(&[
        "--profile",
        "operator",
        "version",
        "delete",
        "2.0",
        "--project",
        "alpha",
    ]);
    o.assert_error(2, "rejected_by_server");
    assert!(
        o.err()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("issues still use it")
    );
    let o = s.run(&[
        "--profile",
        "operator",
        "version",
        "delete",
        &id,
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["verified"], true);
    s.run(&["version", "get", &id]).assert_error(5, "not_found");
}

#[test]
fn p11_categories_are_project_scoped_and_deleting_can_reassign_the_issues() {
    let s = Stand::one();
    let o = s.run(&["category", "list", "--project", "alpha", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["page"]["total"], 2);
    let o = s.run(&[
        "--profile",
        "operator",
        "category",
        "create",
        "--project",
        "alpha",
        "--name",
        "Docs",
        "--assignee",
        "Ann Lee",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = o.json()["data"].clone();
    assert_eq!(d["verified"], true);
    let id = d["id"].as_u64().unwrap().to_string();
    assert_eq!(
        s.mock().writes().last().unwrap().2,
        serde_json::json!({"issue_category": {"name": "Docs", "assigned_to_id": 8}})
    );
    let o = s.run(&[
        "--profile",
        "operator",
        "category",
        "update",
        &id,
        "--assignee",
        "none",
        "--format",
        "json",
    ]);
    assert_eq!(o.json()["data"]["verified"], true);
    let o = s.run(&[
        "category",
        "get",
        "Docs",
        "--project",
        "alpha",
        "--format",
        "json",
        "--fields",
        "name,assigned_to.name",
    ]);
    assert_eq!(
        o.json()["data"],
        serde_json::json!({"name": "Docs", "assigned_to": {"name": null}})
    );

    s.run(&[
        "--profile",
        "developer",
        "issue",
        "update",
        "2",
        "--category",
        "UI",
    ]);
    s.run(&[
        "--profile",
        "developer",
        "category",
        "delete",
        "UI",
        "--project",
        "alpha",
    ])
    .assert_error(4, "policy_denied");
    let o = s.run(&[
        "--profile",
        "operator",
        "category",
        "delete",
        "UI",
        "--project",
        "alpha",
        "--reassign-to",
        "API",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["verified"], true);
    assert_eq!(
        s.mock().writes().last().unwrap().1,
        "/issue_categories/4.json?reassign_to_id=5"
    );
    let o = s.run(&[
        "issue",
        "get",
        "2",
        "--fields",
        "category.name",
        "--format",
        "json",
    ]);
    assert_eq!(
        o.json()["data"]["category"]["name"],
        "API",
        "the issue moved to the other category"
    );
}

#[test]
fn p11_the_new_resources_are_discoverable_with_their_permissions() {
    let s = Stand::one();
    let o = s.run(&[
        "commands",
        "--resource",
        "time",
        "--format",
        "json",
        "--limit",
        "50",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let names: Vec<String> = o.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    for n in [
        "time.list",
        "time.get",
        "time.summary",
        "time.log",
        "time.update",
        "time.delete",
    ] {
        assert!(names.contains(&n.to_string()), "{n} in {names:?}");
    }
    let o = s.run(&["schema", "time.delete", "--format", "json"]);
    assert_eq!(o.json()["data"]["permission"], "time.delete");
    assert_eq!(o.json()["data"]["destructive"], true);
    let o = s.run(&["schema", "version.create", "--format", "json"]);
    assert_eq!(o.json()["data"]["permission"], "projects.write");
}

// ---- P1-2: wiki pages and attachments ----

const OPS: [&str; 2] = ["--profile", "operator"];

fn op(s: &Stand, args: &[&str]) -> Out {
    s.run(&[&OPS[..], args].concat())
}

#[test]
fn p12_wiki_get_returns_the_raw_source_and_old_versions_and_the_title_cannot_escape() {
    let s = Stand::one();
    let o = s.run(&[
        "wiki",
        "get",
        "Home",
        "--project",
        "alpha",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = o.json()["data"].clone();
    assert_eq!(
        d["text"], "h1. Home\r\n\r\n* *bold* item\r\n\ttabbed line\r\n{{toc}}\r\nbad \u{1b}[31mred",
        "raw: CRLF, tab and ESC survive, nothing converted"
    );
    assert_eq!(d["version"], 3);
    assert_eq!(d["untrusted"], serde_json::json!(["text", "comments"]));
    let o = s.run(&[
        "wiki",
        "get",
        "Home",
        "--project",
        "alpha",
        "--version",
        "1",
        "--fields",
        "version,text",
        "--format",
        "json",
    ]);
    assert_eq!(
        o.json()["data"],
        serde_json::json!({"version": 1, "text": "h1. Home\r\n\r\nFirst draft"})
    );
    s.run(&[
        "wiki",
        "get",
        "Home",
        "--project",
        "alpha",
        "--version",
        "9",
    ])
    .assert_error(5, "not_found");
    let o = s.run(&["wiki", "list", "--project", "alpha", "--format", "compact"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(o.stdout.contains("[\"Home\",null,3,"), "{}", o.stdout);
    s.run(&["wiki", "get", "../../etc/passwd", "--project", "alpha"])
        .assert_error(5, "not_found");
    assert!(
        s.mock()
            .gets()
            .iter()
            .any(|(p, _)| p == "/projects/alpha/wiki/..%2F..%2Fetc%2Fpasswd.json"),
        "{:?}",
        s.mock().gets()
    );
    s.run(&["wiki", "get", "..", "--project", "alpha"])
        .assert_error(2, "invalid_title");
}

#[test]
fn p12_wiki_updates_are_guarded_conflict_checked_and_policy_gated() {
    let s = Stand::one();
    let f = s.dir.join("page.txt");
    std::fs::write(&f, "h1. Home\r\n\r\n\t*raw* \u{1b}[0m\r\n").unwrap();
    let file = f.to_string_lossy().to_string();
    s.run(&[
        "wiki",
        "update",
        "Home",
        "--project",
        "alpha",
        "--file",
        &file,
        "--version",
        "3",
    ])
    .assert_error(4, "policy_denied");
    s.run(&[
        "--profile",
        "developer",
        "wiki",
        "update",
        "Home",
        "--project",
        "alpha",
        "--file",
        &file,
        "--version",
        "3",
    ])
    .assert_error(4, "policy_denied");
    assert!(s.mock().writes().is_empty(), "denied before any request");
    op(
        &s,
        &[
            "wiki",
            "update",
            "Home",
            "--project",
            "alpha",
            "--file",
            &file,
        ],
    )
    .assert_error(2, "guard_required");
    assert!(s.mock().writes().is_empty());

    let o = op(
        &s,
        &[
            "wiki",
            "update",
            "Home",
            "--project",
            "alpha",
            "--file",
            &file,
            "--version",
            "3",
            "--comments",
            "stand",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.json()["data"],
        serde_json::json!({"title": "Home", "mode": "version", "created": false, "version": 4, "changed": ["text", "comments"], "verified": true})
    );
    assert_eq!(
        s.mock().writes()[0].2,
        serde_json::json!({"wiki_page": {"text": "h1. Home\r\n\r\n\t*raw* \u{1b}[0m\r\n", "comments": "stand", "version": 3}})
    );

    let before = s.mock().writes().len();
    let o = op(
        &s,
        &[
            "wiki",
            "update",
            "Home",
            "--project",
            "alpha",
            "--text",
            "stale",
            "--version",
            "3",
        ],
    );
    o.assert_error(7, "conflict");
    assert_eq!(o.err()["error"]["details"]["current_version"], 4);
    assert_eq!(s.mock().writes().len(), before + 1, "one attempt, no retry");
    let got = s.run(&[
        "wiki",
        "get",
        "Home",
        "--project",
        "alpha",
        "--fields",
        "text",
        "--format",
        "json",
    ]);
    assert!(
        got.json()["data"]["text"]
            .as_str()
            .unwrap()
            .contains("*raw*"),
        "the earlier edit survived"
    );

    op(
        &s,
        &[
            "wiki",
            "update",
            "Home",
            "--project",
            "alpha",
            "--text",
            "x",
            "--create",
        ],
    )
    .assert_error(7, "page_exists");
    let o = op(
        &s,
        &[
            "wiki",
            "update",
            "Fresh",
            "--project",
            "alpha",
            "--text",
            "h1. New",
            "--create",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["created"], true);
    assert_eq!(o.json()["data"]["verified"], true);
    let o = op(
        &s,
        &[
            "wiki",
            "update",
            "Fresh",
            "--project",
            "alpha",
            "--text",
            "h1. Over",
            "--overwrite",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.json()["data"]["mode"], "overwrite");
    assert_eq!(o.json()["data"]["version"], 2);
    op(
        &s,
        &[
            "wiki",
            "update",
            "Protected",
            "--project",
            "alpha",
            "--text",
            "x",
            "--overwrite",
        ],
    )
    .assert_error(4, "server_denied");
    let puts = s.mock().count("PUT", "/projects/alpha/wiki/Home.json");
    let o = op(
        &s,
        &[
            "wiki",
            "update",
            "Home",
            "--project",
            "alpha",
            "--text",
            "x",
            "--version",
            "4",
            "--comments",
            "TIMEOUT",
        ],
    );
    o.assert_error(9, "ambiguous_write");
    assert_eq!(
        s.mock().count("PUT", "/projects/alpha/wiki/Home.json"),
        puts + 1,
        "the timed-out write was sent once"
    );
}

#[test]
fn p12_wiki_dry_run_and_delete() {
    let s = Stand::one();
    let o = op(
        &s,
        &[
            "--dry-run",
            "wiki",
            "update",
            "Home",
            "--project",
            "alpha",
            "--text",
            "t",
            "--version",
            "3",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["dry_run"], true);
    assert_eq!(
        o.json()["data"]["would_send"]["body"],
        serde_json::json!({"wiki_page": {"text": "t", "version": 3}})
    );
    assert!(s.mock().writes().is_empty());
    s.run(&[
        "--profile",
        "developer",
        "wiki",
        "delete",
        "Setup",
        "--project",
        "alpha",
    ])
    .assert_error(4, "policy_denied");
    let o = op(
        &s,
        &[
            "wiki",
            "delete",
            "Home",
            "--project",
            "alpha",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.json()["data"],
        serde_json::json!({"title": "Home", "verified": true})
    );
    let o = s.run(&[
        "wiki",
        "get",
        "Setup",
        "--project",
        "alpha",
        "--fields",
        "title,parent.title",
        "--format",
        "json",
    ]);
    assert_eq!(
        o.json()["data"],
        serde_json::json!({"title": "Setup", "parent": {"title": null}}),
        "the child became a top-level page"
    );
}

#[test]
fn p12_attachment_download_is_confined_to_a_sanitized_file_and_never_overwrites() {
    let s = Stand::one();
    let dir = s.dir.join("dl");
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_string_lossy().to_string();
    let o = s.run(&["attachment", "get", "32", "--format", "json"]);
    assert_eq!(o.json()["data"]["filename"], "../../evil.sh");
    assert_eq!(
        o.json()["data"]["untrusted"],
        serde_json::json!(["filename", "description"])
    );
    let o = s.run(&[
        "attachment",
        "download",
        "32",
        "--dir",
        &d,
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let r = o.json()["data"].clone();
    assert_eq!(r["filename"], "evil.sh");
    assert_eq!(r["sanitized"], true);
    assert_eq!(r["size_matches"], true);
    assert_eq!(
        std::fs::read(dir.join("evil.sh")).unwrap(),
        b"#!/bin/sh\necho pwned\n"
    );
    assert!(!s.dir.join("evil.sh").exists() && !s.dir.parent().unwrap().join("evil.sh").exists());
    assert!(
        s.mock()
            .gets()
            .iter()
            .any(|(p, _)| p == "/attachments/download/32"),
        "{:?}",
        s.mock().gets()
    );
    s.run(&["attachment", "download", "32", "--dir", &d])
        .assert_error(2, "file_exists");
    let o = s.run(&[
        "attachment",
        "download",
        "32",
        "--dir",
        &d,
        "--name",
        "../../x/../keep.sh",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(dir.join("keep.sh").exists());
    s.run(&[
        "attachment",
        "download",
        "31",
        "--dir",
        &s.dir.join("nope").to_string_lossy(),
    ])
    .assert_error(2, "invalid_dir");
    let o = s.run(&["attachment", "download", "35", "--dir", &d]);
    o.assert_error(8, "download_incomplete");
    assert!(
        !dir.join("short.bin").exists(),
        "the partial file was removed"
    );
    s.run(&["attachment", "download", "404", "--dir", &d])
        .assert_error(5, "not_found");
}

#[test]
fn p12_credentials_never_follow_a_redirect_to_another_host_but_follow_the_same_origin() {
    let s = Stand::new(&[("k3y", ""), ("other", "")]);
    let dir = s.dir.join("dl");
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_string_lossy().to_string();
    s.mocks[0].get(&format!(
        "/__set_redirect?to=http://127.0.0.1:{}",
        s.mocks[1].port
    ));
    let o = s.run(&["attachment", "download", "33", "--dir", &d]);
    o.assert_error(8, "redirect_refused");
    assert!(
        o.err()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("127.0.0.1")
    );
    assert!(
        s.mocks[1].gets().is_empty(),
        "the other host never saw a request (so no key): {:?}",
        s.mocks[1].gets()
    );
    assert!(!dir.join("elsewhere.bin").exists());
    let o = s.run(&[
        "attachment",
        "download",
        "34",
        "--dir",
        &d,
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["bytes"], 120);
    assert_eq!(
        std::fs::read(dir.join("same-origin.txt")).unwrap().len(),
        120
    );
}

#[test]
fn p12_upload_token_and_association_are_separate_outcomes() {
    let s = Stand::one();
    let f = s.dir.join("note.txt");
    std::fs::write(&f, "hello attachment").unwrap();
    let file = f.to_string_lossy().to_string();
    s.run(&["attachment", "upload", &file])
        .assert_error(4, "policy_denied");
    s.run(&[
        "--profile",
        "developer",
        "attachment",
        "upload",
        &file,
        "--issue",
        "2",
    ])
    .assert_error(4, "policy_denied");
    assert!(s.mock().writes().is_empty(), "denied before any request");
    op(&s, &["attachment", "upload", "/nonexistent/x"]).assert_error(2, "invalid_file");

    let o = op(&s, &["attachment", "upload", &file, "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = o.json()["data"].clone();
    assert_eq!(
        (d["uploaded"].clone(), d["associated"].clone()),
        (true.into(), false.into())
    );
    let token = d["token"].as_str().unwrap().to_string();
    let w = s.mock().writes();
    assert_eq!(w[0].1, "/uploads.json?filename=note.txt");
    assert_eq!(w[0].2["size"], 16);
    assert_eq!(w[0].2["content_type"], "application/octet-stream");
    let o = s.run(&[
        "issue",
        "get",
        "2",
        "--section",
        "attachments",
        "--format",
        "json",
    ]);
    assert_eq!(
        o.json()["data"]["attachments"].as_array().unwrap().len(),
        1,
        "not on the issue yet"
    );

    let o = op(
        &s,
        &[
            "attachment",
            "attach",
            "2",
            "--token",
            &token,
            "--description",
            "from stand",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["associated"], true);
    assert_eq!(o.json()["data"]["attachment"]["filename"], "note.txt");
    let o = s.run(&[
        "issue",
        "get",
        "2",
        "--section",
        "attachments",
        "--format",
        "json",
    ]);
    assert_eq!(o.json()["data"]["attachments"].as_array().unwrap().len(), 2);
    // the token was consumed: attaching it to another issue is silently skipped by the Server, which the reload catches
    op(&s, &["attachment", "attach", "1", "--token", &token]).assert_error(12, "not_associated");

    let o = op(
        &s,
        &[
            "attachment",
            "upload",
            &file,
            "--issue",
            "1",
            "--name",
            "renamed.txt",
            "--description",
            "log",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["uploaded"], true);
    assert_eq!(o.json()["data"]["associated"], true);
    assert_eq!(o.json()["data"]["attachment"]["filename"], "renamed.txt");

    let o = op(
        &s,
        &["attachment", "attach", "1", "--token", "999.deadbeef"],
    );
    o.assert_error(12, "not_associated");
    assert_eq!(o.err()["error"]["details"]["uploaded"], true);
}

#[test]
fn p12_upload_failures_keep_the_server_reason_and_a_timeout_is_ambiguous() {
    let s = Stand::one();
    let big = s.dir.join("big.bin");
    std::fs::write(&big, vec![7u8; 1024 * 1024 + 1]).unwrap();
    let o = op(&s, &["attachment", "upload", &big.to_string_lossy()]);
    o.assert_error(2, "rejected_by_server");
    assert!(
        o.err()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("too large")
    );
    let t = s.dir.join("TIMEOUT");
    std::fs::write(&t, "x").unwrap();
    op(
        &s,
        &["attachment", "upload", &t.to_string_lossy(), "--issue", "1"],
    )
    .assert_error(9, "ambiguous_write");
    assert_eq!(
        s.mock().writes().len(),
        2,
        "no retry, and no association after the timeout"
    );
    let f = s.dir.join("ok.txt");
    std::fs::write(&f, "x").unwrap();
    let o = op(
        &s,
        &[
            "--dry-run",
            "attachment",
            "upload",
            &f.to_string_lossy(),
            "--issue",
            "1",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["would_send"]["path"], "/uploads.json");
    assert_eq!(s.mock().writes().len(), 2, "dry-run sent nothing");
}

#[test]
fn p12_attachment_delete_is_operator_only_and_verified() {
    let s = Stand::one();
    s.run(&["--profile", "developer", "attachment", "delete", "31"])
        .assert_error(4, "policy_denied");
    assert!(s.mock().writes().is_empty());
    let o = op(&s, &["attachment", "delete", "31", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.json()["data"],
        serde_json::json!({"id": 31, "verified": true})
    );
    s.run(&["attachment", "get", "31"])
        .assert_error(5, "not_found");
}

#[test]
fn p12_wiki_and_attachment_operations_are_discoverable() {
    let s = Stand::one();
    for (res, names) in [
        (
            "wiki",
            vec!["wiki.list", "wiki.get", "wiki.update", "wiki.delete"],
        ),
        (
            "attachment",
            vec![
                "attachment.get",
                "attachment.download",
                "attachment.upload",
                "attachment.attach",
                "attachment.delete",
            ],
        ),
    ] {
        let o = s.run(&[
            "commands",
            "--resource",
            res,
            "--format",
            "json",
            "--limit",
            "50",
        ]);
        let got: Vec<String> = o.json()["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect();
        for n in names {
            assert!(got.contains(&n.to_string()), "{n} in {got:?}");
        }
    }
    let o = s.run(&["schema", "wiki.update", "--format", "json"]);
    assert_eq!(o.json()["data"]["permission"], "wiki.write");
    assert!(
        o.json()["data"]["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["name"] == "version")
    );
    let o = s.run(&["schema", "attachment.download", "--format", "json"]);
    assert_eq!(o.json()["data"]["permission"], "attachments.read");
    let o = s.run(&["schema", "attachment.delete", "--format", "json"]);
    assert_eq!(o.json()["data"]["destructive"], true);
}

// ---- P1-3: memberships and roles ----

fn role_names(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn p13_roles_and_members_are_readable_with_the_default_profile() {
    let s = Stand::one();
    let o = s.run(&["role", "list", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["page"]["total"], 5);
    assert_eq!(
        o.json()["data"][1],
        serde_json::json!({"id": 4, "name": "Developer"})
    );
    let o = s.run(&["role", "get", "reporter", "--format", "json"]);
    assert_eq!(
        o.json()["data"]["permissions"],
        serde_json::json!(["view_issues", "add_issues"])
    );
    let o = s.run(&[
        "membership",
        "list",
        "--project",
        "alpha",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["page"]["total"], 4);
    assert_eq!(
        o.json()["data"][2]["principal"],
        serde_json::json!({"type": "group", "id": 20, "name": "Support Team"})
    );
    assert_eq!(
        o.json()["data"][3]["roles"],
        serde_json::json!([{"id": 4, "name": "Developer"}, {"id": 5, "name": "Reporter", "inherited": true}])
    );
    let o = s.run(&[
        "membership",
        "get",
        "ann lee",
        "--project",
        "alpha",
        "--format",
        "json",
    ]);
    assert_eq!(o.json()["data"]["id"], 2);
    s.run(&["membership", "get", "Ann Lee"])
        .assert_error(2, "project_required");
    s.run(&["membership", "get", "999"])
        .assert_error(5, "not_found");
    assert!(s.mock().writes().is_empty());
}

#[test]
fn p13_a_partial_role_or_member_name_is_ambiguous_never_a_guess() {
    let s = Stand::one();
    let o = s.run(&["role", "get", "Dev"]);
    o.assert_error(6, "ambiguous_ref");
    assert_eq!(
        o.err()["error"]["details"]["alternatives"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    s.run(&["role", "get", "Nobody"])
        .assert_error(5, "unknown_ref");
    s.run(&["membership", "get", "Lee", "--project", "alpha"])
        .assert_error(6, "ambiguous_ref");
    op(
        &s,
        &[
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "10",
            "--role",
            "Dev",
        ],
    )
    .assert_error(6, "ambiguous_ref");
    op(
        &s,
        &[
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "10",
            "--role",
            "99",
        ],
    )
    .assert_error(5, "unknown_ref");
    assert!(s.mock().writes().is_empty());
}

#[test]
fn p13_add_is_operator_only_resolves_roles_sends_once_and_verifies_by_reload() {
    let s = Stand::one();
    for p in ["readonly", "developer"] {
        s.run(&[
            "--profile",
            p,
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "10",
            "--role",
            "Developer",
        ])
        .assert_error(4, "policy_denied");
    }
    assert!(s.mock().writes().is_empty());
    let o = op(
        &s,
        &[
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "10",
            "--role",
            "Developer",
            "--role",
            "reporter",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(d["verified"], true);
    assert_eq!(d["principal"]["name"], "New Hire");
    assert_eq!(role_names(&d["roles"]), ["Developer", "Reporter"]);
    assert_eq!(
        s.mock().writes(),
        vec![(
            "POST".to_string(),
            "/projects/alpha/memberships.json".to_string(),
            serde_json::json!({"membership": {"user_id": 10, "role_ids": [4, 5]}})
        )]
    );
    let o = s.run(&[
        "membership",
        "list",
        "--project",
        "alpha",
        "--format",
        "json",
    ]);
    assert_eq!(o.json()["page"]["total"], 5);
    op(
        &s,
        &[
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "10",
            "--role",
            "Manager",
        ],
    )
    .assert_error(7, "already_member");
    assert_eq!(s.mock().writes().len(), 1);
}

#[test]
fn p13_a_user_name_the_server_will_not_search_is_an_explicit_error_and_a_group_is_added_by_id() {
    let s = Stand::one();
    let add = |user: &str, role: &str| {
        op(
            &s,
            &[
                "membership",
                "add",
                "--project",
                "alpha",
                "--user",
                user,
                "--role",
                role,
                "--format",
                "json",
            ],
        )
    };
    let o = add("New Hire", "Developer");
    o.assert_error(4, "user_lookup_unavailable");
    assert!(
        o.err()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("user id")
    );
    let o = add("Ann Lee", "Developer");
    o.assert_error(7, "already_member");
    assert_eq!(o.err()["error"]["details"]["membership"], 2);
    let o = add("@me", "Developer");
    assert_eq!(o.err()["error"]["details"]["membership"], 1);
    assert!(s.mock().writes().is_empty());
    let o = add("21", "Reporter");
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["principal"]["type"], "group");
    assert_eq!(o.json()["data"]["verified"], true);
}

#[test]
fn p13_a_role_the_server_silently_ignores_is_reported_not_verified() {
    let s = Stand::one();
    let o = op(
        &s,
        &[
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "10",
            "--role",
            "Developer,Auditor",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(d["verified"], false);
    assert_eq!(d["mismatched"], serde_json::json!(["roles"]));
    assert_eq!(
        d["requested_roles"],
        serde_json::json!(["Developer", "Auditor"])
    );
    assert_eq!(role_names(&d["roles"]), ["Developer"]);
    // only the unmanageable role: the Server refuses and its reason is shown
    let o = op(
        &s,
        &[
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "21",
            "--role",
            "Auditor",
        ],
    );
    o.assert_error(2, "rejected_by_server");
    assert!(o.stderr.contains("Role cannot be empty"), "{}", o.stderr);
}

#[test]
fn p13_update_replaces_the_role_set_and_shows_before_and_after() {
    let s = Stand::one();
    s.run(&[
        "--profile",
        "developer",
        "membership",
        "update",
        "2",
        "--role",
        "Manager",
    ])
    .assert_error(4, "policy_denied");
    assert!(s.mock().writes().is_empty());
    let o = op(
        &s,
        &[
            "membership",
            "update",
            "Ann Lee",
            "--project",
            "alpha",
            "--role",
            "Manager",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(role_names(&d["before"]), ["Developer", "Reporter"]);
    assert_eq!(role_names(&d["after"]), ["Manager"]);
    assert_eq!(d["verified"], true);
    assert_eq!(
        s.mock().writes(),
        vec![(
            "PUT".to_string(),
            "/memberships/2.json".to_string(),
            serde_json::json!({"membership": {"role_ids": [3]}})
        )]
    );
    // a group-inherited role survives a replace and still verifies
    let o = op(
        &s,
        &[
            "membership",
            "update",
            "4",
            "--role",
            "Manager",
            "--format",
            "json",
        ],
    );
    let d = &o.json()["data"];
    assert_eq!(d["verified"], true);
    assert_eq!(d["after"].as_array().unwrap().len(), 2);
}

#[test]
fn p13_add_role_and_remove_role_change_the_current_set_and_bad_combinations_send_nothing() {
    let s = Stand::one();
    let o = op(
        &s,
        &[
            "membership",
            "update",
            "2",
            "--add-role",
            "Manager",
            "--remove-role",
            "Reporter",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        role_names(&o.json()["data"]["after"]),
        ["Developer", "Manager"]
    );
    assert_eq!(
        s.mock().writes()[0].2,
        serde_json::json!({"membership": {"role_ids": [4, 3]}})
    );
    let n = s.mock().writes().len();
    op(
        &s,
        &[
            "membership",
            "update",
            "2",
            "--role",
            "Manager",
            "--add-role",
            "Reporter",
        ],
    )
    .assert_error(2, "conflicting_roles");
    op(&s, &["membership", "update", "2"]).assert_error(2, "no_changes");
    op(
        &s,
        &["membership", "update", "2", "--remove-role", "Reporter"],
    )
    .assert_error(2, "role_not_held");
    op(
        &s,
        &["membership", "update", "4", "--remove-role", "Reporter"],
    )
    .assert_error(2, "inherited_role");
    op(
        &s,
        &["membership", "update", "1", "--remove-role", "Manager"],
    )
    .assert_error(2, "no_roles_left");
    op(&s, &["membership", "update", "1", "--role", "Manager"]).assert_error(2, "no_changes");
    assert_eq!(
        s.mock().writes().len(),
        n,
        "none of the refused updates reached the Server"
    );
}

#[test]
fn p13_update_dry_run_previews_the_change_and_sends_nothing() {
    let s = Stand::one();
    let o = op(
        &s,
        &[
            "--dry-run",
            "membership",
            "update",
            "2",
            "--role",
            "Manager",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(d["dry_run"], true);
    assert_eq!(d["guaranteed"], false);
    assert_eq!(d["would_send"]["method"], "PUT");
    assert_eq!(
        d["would_send"]["body"],
        serde_json::json!({"membership": {"role_ids": [3]}})
    );
    assert_eq!(
        role_names(&d["preview"]["before"]),
        ["Developer", "Reporter"]
    );
    assert_eq!(role_names(&d["preview"]["after"]), ["Manager"]);
    let o = op(
        &s,
        &["--dry-run", "membership", "remove", "2", "--format", "json"],
    );
    assert_eq!(
        o.json()["data"]["preview"]["removes"]["principal"]["name"],
        "Ann Lee"
    );
    let o = op(
        &s,
        &[
            "--dry-run",
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "10",
            "--role",
            "Manager",
            "--format",
            "json",
        ],
    );
    assert_eq!(
        o.json()["data"]["would_send"]["path"],
        "/projects/alpha/memberships.json"
    );
    s.run(&["--dry-run", "membership", "remove", "2"])
        .assert_error(4, "policy_denied");
    assert!(s.mock().writes().is_empty());
}

#[test]
fn p13_remove_is_operator_only_shows_who_went_and_the_server_may_refuse() {
    let s = Stand::one();
    s.run(&["--profile", "developer", "membership", "remove", "2"])
        .assert_error(4, "policy_denied");
    assert!(s.mock().writes().is_empty());
    let o = op(
        &s,
        &[
            "membership",
            "remove",
            "Ann Lee",
            "--project",
            "alpha",
            "--format",
            "json",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(d["id"], 2);
    assert_eq!(d["verified"], true);
    assert_eq!(d["removed"]["principal"]["name"], "Ann Lee");
    s.run(&["membership", "get", "2"])
        .assert_error(5, "not_found");
    let o = op(&s, &["membership", "remove", "4"]);
    o.assert_error(2, "rejected_by_server");
    assert!(o.stderr.contains("inherited"), "{}", o.stderr);
    op(&s, &["membership", "remove", "999"]).assert_error(5, "not_found");
    assert_eq!(s.mock().count("DELETE", "/memberships/999.json"), 0);
}

#[test]
fn p13_a_timeout_on_add_update_or_remove_is_ambiguous_and_sent_once() {
    let s = Stand::one();
    op(
        &s,
        &[
            "membership",
            "add",
            "--project",
            "alpha",
            "--user",
            "66",
            "--role",
            "Manager",
        ],
    )
    .assert_error(9, "ambiguous_write");
    assert_eq!(
        s.mock().count("POST", "/projects/alpha/memberships.json"),
        1
    );
    op(&s, &["membership", "update", "5", "--role", "Manager"]).assert_error(9, "ambiguous_write");
    assert_eq!(s.mock().count("PUT", "/memberships/5.json"), 1);
    op(&s, &["membership", "remove", "5"]).assert_error(9, "ambiguous_write");
    assert_eq!(s.mock().count("DELETE", "/memberships/5.json"), 1);
}

#[test]
fn p13_membership_operations_are_discoverable_with_their_permissions() {
    let s = Stand::one();
    for (res, names) in [
        (
            "membership",
            vec![
                "membership.list",
                "membership.get",
                "membership.add",
                "membership.update",
                "membership.remove",
            ],
        ),
        ("role", vec!["role.list", "role.get"]),
    ] {
        let o = s.run(&[
            "commands",
            "--resource",
            res,
            "--format",
            "json",
            "--limit",
            "50",
        ]);
        let got: Vec<String> = o.json()["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect();
        for n in names {
            assert!(got.contains(&n.to_string()), "{n} in {got:?}");
        }
    }
    for (name, perm, destructive) in [
        ("membership.list", "projects.read", false),
        ("role.get", "projects.read", false),
        ("membership.add", "memberships.write", false),
        ("membership.update", "memberships.write", false),
        ("membership.remove", "memberships.write", true),
    ] {
        let o = s.run(&["schema", name, "--format", "json"]);
        assert_eq!(o.json()["data"]["permission"], perm, "{name}");
        assert_eq!(o.json()["data"]["destructive"], destructive, "{name}");
    }
    let o = s.run(&["schema", "membership.update", "--format", "json"]);
    let inputs: Vec<String> = o.json()["data"]["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect();
    for n in ["member", "role", "add_role", "remove_role"] {
        assert!(inputs.contains(&n.to_string()), "{n} in {inputs:?}");
    }
    assert!(o.stdout.contains("REPLACES"));
}

// ---- P1-4: incremental changes (delta) ----

fn journal_ids(o: &Out) -> Vec<u64> {
    o.json()["data"]["journals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["id"].as_u64().unwrap())
        .collect()
}

#[test]
fn p14_changes_since_is_inclusive_oldest_first_and_returns_the_next_cursor() {
    let s = Stand::one();
    let o = s.run(&[
        "issue",
        "changes",
        "777",
        "--since",
        "2026-11-10T12:00:00Z",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    // The Server listed them newest first; the same-second pair 7702/7703 is kept; 7700 is an edited old note.
    assert_eq!(journal_ids(&o), [7700, 7702, 7703, 7704, 7706]);
    let j = o.json();
    assert_eq!(j["meta"]["complete"], true);
    assert_eq!(j["data"]["next_cursor"]["after_journal"], 7706);
    assert_eq!(j["data"]["next_cursor"]["since"], "2026-11-10T12:30:00Z");
    assert_eq!(j["data"]["issue_updated_on"], "2026-11-10T13:00:00Z");
    assert_eq!(j["data"]["journals"][0]["edited"], true);
    assert_eq!(j["data"]["journals"][1]["edited"], false);
    let gets = s.mock().gets();
    assert_eq!(gets.len(), 1, "one request: {gets:?}");
    assert!(gets[0].1.contains("include=journals"));
    let one_later = s.run(&[
        "issue",
        "changes",
        "777",
        "--since",
        "2026-11-10T12:00:01Z",
        "--format",
        "json",
    ]);
    assert_eq!(
        journal_ids(&one_later),
        [7700, 7704, 7706],
        "a second later drops the same-second pair but still lists the edit"
    );
}

#[test]
fn p14_after_journal_is_exclusive_and_a_drained_cursor_stays_put() {
    let s = Stand::one();
    let o = s.run(&[
        "issue",
        "changes",
        "777",
        "--after-journal",
        "7703",
        "--format",
        "json",
    ]);
    assert_eq!(journal_ids(&o), [7704, 7706], "{}", o.stderr);
    assert_eq!(o.json()["data"]["next_cursor"]["after_journal"], 7706);
    let again = s.run(&[
        "issue",
        "changes",
        "777",
        "--after-journal",
        "7706",
        "--format",
        "json",
    ]);
    assert!(journal_ids(&again).is_empty());
    assert_eq!(again.json()["data"]["next_cursor"]["after_journal"], 7706);
    assert_eq!(again.json()["meta"]["complete"], true);
}

#[test]
fn p14_a_limit_cuts_the_page_says_so_and_the_cursor_continues() {
    let s = Stand::one();
    let page = |after: &str, strict: bool| {
        let mut a = vec![
            "issue",
            "changes",
            "777",
            "--after-journal",
            after,
            "--limit",
            "2",
            "--format",
            "json",
        ];
        if strict {
            a.push("--strict");
        }
        s.run(&a)
    };
    let first = page("0", false);
    assert_eq!(journal_ids(&first), [7700, 7701]);
    let j = first.json();
    assert_eq!(
        j["meta"],
        serde_json::json!({"complete": false, "omitted": {"journals": 4}, "untrusted": ["journals.notes", "journals.user.name"]})
    );
    assert_eq!(j["data"]["next_cursor"]["after_journal"], 7701);
    assert_eq!(journal_ids(&page("7701", false)), [7702, 7703]);
    page("0", true).assert_error(13, "incomplete_output");
}

#[test]
fn p14_changes_needs_exactly_one_valid_cursor() {
    let s = Stand::one();
    s.run(&["issue", "changes", "777"])
        .assert_error(2, "cursor_required");
    s.run(&[
        "issue",
        "changes",
        "777",
        "--since",
        "2026-11-10",
        "--after-journal",
        "1",
    ])
    .assert_error(2, "conflicting_cursors");
    s.run(&["issue", "changes", "777", "--since", "yesterday"])
        .assert_error(2, "invalid_timestamp");
    s.run(&["issue", "changes", "777", "--since", "2026-11-10T12:00:00"])
        .assert_error(2, "invalid_timestamp");
    assert!(s.mock().gets().is_empty(), "validation sends nothing");
    s.run(&["issue", "changes", "9999", "--after-journal", "0"])
        .assert_error(5, "not_found");
}

#[test]
fn p14_updated_since_filters_issues_by_instant_and_defaults_to_all_statuses() {
    let s = Stand::one();
    let o = s.run(&[
        "issue",
        "list",
        "--updated-since",
        "2026-01-27T10:00:00Z",
        "--sort",
        "updated_on",
        "--fields",
        "id,updated_on",
        "--limit",
        "100",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let rows = o.json()["data"].as_array().unwrap().clone();
    assert!(!rows.is_empty());
    assert!(
        rows.iter()
            .all(|r| r["updated_on"].as_str().unwrap() >= "2026-01-27T10:00:00Z"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|r| r["updated_on"] == "2026-01-27T10:00:00Z"),
        "the boundary second itself is included"
    );
    let q = &s.mock().gets()[0].1;
    for part in [
        "op%5Bupdated_on%5D=%3E%3D",
        "v%5Bupdated_on%5D%5B%5D=2026-01-27T10%3A00%3A00Z",
        "op%5Bstatus_id%5D=*",
    ] {
        assert!(q.contains(part), "{part} missing from {q}");
    }
    let later = s.run(&[
        "issue",
        "list",
        "--updated-since",
        "2026-01-28T10:00:01Z",
        "--format",
        "json",
    ]);
    assert_eq!(later.json()["page"]["total"], 0, "inclusive at the second");
}

#[test]
fn p14_updated_since_never_silently_loses_another_filter() {
    let s = Stand::one();
    s.run(&[
        "issue",
        "list",
        "--updated-since",
        "2026-01-01",
        "--updated",
        "today",
    ])
    .assert_error(2, "conflicting_filters");
    s.run(&["issue", "list", "--updated-since", "soon"])
        .assert_error(2, "invalid_timestamp");
    s.run(&[
        "issue",
        "list",
        "--updated-since",
        "2026-01-01",
        "--query",
        "7",
    ])
    .assert_error(10, "unsupported_capability");
    let o = s.run(&[
        "issue",
        "list",
        "--updated-since",
        "2026-01-27",
        "--status",
        "open",
        "--limit",
        "1",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let q = &s.mock().gets()[0].1;
    assert!(
        q.contains("op%5Bstatus_id%5D=o") && q.contains("2026-01-27T00%3A00%3A00Z"),
        "{q}"
    );
}

// ---- G: a 20-operation batch returns stable per-operation results and partial failures without crashing ----

fn batch_of(ops: &[&[&str]]) -> String {
    let items: Vec<Value> = ops
        .iter()
        .enumerate()
        .map(|(i, a)| serde_json::json!({"id": format!("op{i}"), "args": a}))
        .collect();
    serde_json::to_string(&items).unwrap()
}

#[test]
fn g_a_20_operation_batch_keeps_input_order_reports_partial_failure_and_writes_nothing() {
    let s = Stand::one();
    let ok_get: [&[&str]; 12] = [
        &["issue", "get", "1"],
        &["issue", "get", "2"],
        &["issue", "get", "4"],
        &["issue", "get", "777"],
        &["issue", "get", "1", "--fields", "id,subject"],
        &["issue", "get", "2", "--fields", "id,subject"],
        &["issue", "get", "4", "--fields", "id,subject"],
        &["issue", "get", "777", "--fields", "id,subject"],
        &["issue", "get", "1", "--section", "notes", "--last", "1"],
        &["issue", "get", "2", "--section", "relations"],
        &["issue", "get", "4", "--section", "notes", "--last", "2"],
        &["issue", "get", "777", "--section", "journals"],
    ];
    let mut ops: Vec<&[&str]> = ok_get.to_vec();
    ops.extend_from_slice(&[
        &["issue", "get", "3"],                                  // 12: Server 403
        &["issue", "get", "9999"],                               // 13: 404
        &["issue", "update", "1", "--status", "Closed"],         // 14: write
        &["issue", "note", "add", "1", "hello"],                 // 15: write
        &["project", "list"],                                    // 16
        &["issue", "changes", "777", "--after-journal", "7703"], // 17
        &["issue", "get", "1", "--fields", "nope"],              // 18: validation
        &["status", "list"],                                     // 19
    ]);
    assert_eq!(ops.len(), 20);
    let file = s.write_file("ops.json", &batch_of(&ops));
    let o = s.run(&[
        "--profile",
        "developer",
        "batch",
        "--input",
        &file,
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 11, "{}", o.stderr);
    let j = o.json();
    let r = j["data"]["results"].as_array().unwrap();
    assert_eq!(r.len(), 20);
    for (i, x) in r.iter().enumerate() {
        assert_eq!(x["index"], i, "stable order");
        assert_eq!(x["id"], format!("op{i}"));
    }
    let failed: Vec<usize> = (0..20).filter(|i| r[*i]["ok"] == false).collect();
    assert_eq!(failed, [12, 13, 14, 15, 18]);
    assert_eq!(r[12]["error"]["code"], "server_denied");
    assert_eq!(
        (r[12]["exit"].as_i64(), r[13]["exit"].as_i64()),
        (Some(4), Some(5))
    );
    assert_eq!(r[13]["error"]["code"], "not_found");
    assert_eq!(r[14]["error"]["code"], "write_not_allowed");
    assert_eq!(r[15]["error"]["code"], "write_not_allowed");
    assert_eq!(r[18]["error"]["code"], "unknown_field");
    for e in failed.iter().map(|i| &r[*i]["error"]) {
        assert!(
            e["message"].is_string() && e["details"].is_object() && e["retryable"].is_boolean()
        );
    }
    assert_eq!(r[0]["result"]["data"]["subject"], "Printer on fire");
    assert_eq!(
        r[4]["result"]["data"],
        serde_json::json!({"id": 1, "subject": "Printer on fire"})
    );
    assert_eq!(r[17]["result"]["data"]["journals"][0]["id"], 7704);
    assert_eq!(j["data"]["summary"]["total"], 20);
    assert_eq!(j["data"]["summary"]["failed"], 5);
    // ops 8 and 10 asked for the newest notes only: partial results, counted as incomplete (not failed).
    assert_eq!(j["data"]["summary"]["incomplete"], 2);
    assert_eq!(r[8]["result"]["meta"]["complete"], false);
    assert_eq!(j["data"]["summary"]["atomic"], false);
    assert_eq!(j["meta"]["omitted"], serde_json::json!({"items": 7}));
    assert_eq!(j["meta"]["complete"], false);
    assert_eq!(
        j["meta"]["untrusted"]
            .as_array()
            .map(|a| a.contains(&"results.result.data.subject".into())),
        Some(true)
    );
    let e = o.err();
    assert_eq!(e["error"]["code"], "partial_failure");
    assert_eq!(
        e["error"]["details"]["failed_indexes"],
        serde_json::json!([12, 13, 14, 15, 18])
    );
    assert!(
        s.mock().writes().is_empty(),
        "no write item reached the Server, even under the developer profile"
    );
}

#[test]
fn g_a_fully_successful_batch_exits_zero_and_reads_from_stdin() {
    let s = Stand::one();
    let o = s.run_in(
        &["batch", "--input", "-", "--concurrency", "2", "--format", "json"],
        r#"{"operations":[{"args":["issue","get","1","--fields","id"]},{"args":["tracker","list"]}]}"#,
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.stderr, "");
    let j = o.json();
    assert_eq!(j["meta"]["complete"], true);
    assert_eq!(j["data"]["summary"]["ok"], 2);
    assert_eq!(j["data"]["summary"]["concurrency"], 2);
    assert_eq!(
        j["data"]["results"][0]["result"]["data"],
        serde_json::json!({"id": 1})
    );
}

#[test]
fn g_the_request_limit_cuts_the_batch_and_says_so() {
    let s = Stand::one();
    let ops: Vec<&[&str]> = vec![&["issue", "get", "1"]; 5];
    let file = s.write_file("ops.json", &batch_of(&ops));
    let o = s.run(&[
        "batch",
        "--input",
        &file,
        "--concurrency",
        "1",
        "--max-requests",
        "3",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 11);
    let r = o.json()["data"]["results"].as_array().unwrap().clone();
    let codes: Vec<&str> = r
        .iter()
        .map(|x| x["error"]["code"].as_str().unwrap_or("ok"))
        .collect();
    assert_eq!(
        codes,
        [
            "ok",
            "ok",
            "ok",
            "request_limit_reached",
            "request_limit_reached"
        ]
    );
    assert_eq!(o.json()["data"]["summary"]["requests"], 3);
    assert_eq!(
        s.mock().gets().len(),
        3,
        "the Server saw only the allowed requests"
    );
}

#[test]
fn g_a_malformed_batch_runs_nothing_and_is_a_validation_error() {
    let s = Stand::one();
    let bad = s.write_file("bad.json", "[{");
    s.run(&["batch", "--input", &bad])
        .assert_error(2, "invalid_batch_input");
    let empty = s.write_file("empty.json", "[]");
    s.run(&["batch", "--input", &empty])
        .assert_error(2, "empty_batch");
    let one = s.write_file("one.json", &batch_of(&[&["status", "list"]]));
    s.run(&["batch", "--input", &one, "--concurrency", "9"])
        .assert_error(2, "invalid_concurrency");
    s.run(&["batch", "--input", &one, "--max-requests", "0"])
        .assert_error(2, "invalid_max_requests");
    let many = batch_of(&vec![&["status", "list"] as &[&str]; 101]);
    let big = s.write_file("big.json", &many);
    s.run(&["batch", "--input", &big])
        .assert_error(2, "batch_too_large");
    assert!(s.mock().gets().is_empty());
}

#[test]
fn g_batch_is_discoverable_and_exit_11_is_in_the_contract() {
    let s = Stand::one();
    let o = s.run(&["schema", "batch.run", "--format", "json"]);
    assert_eq!(o.json()["data"]["permission"], "batch.read");
    assert_eq!(o.json()["data"]["destructive"], false);
    assert!(o.stdout.contains("READ-ONLY") && o.stdout.contains("NOT atomic"));
    let c = s.run(&["capabilities", "--format", "json"]);
    assert!(
        c.json()["data"]["cli"]["exit_codes"]["11"]
            .as_str()
            .unwrap()
            .contains("batch")
    );
    let o = s.run(&["commands", "--resource", "batch", "--format", "json"]);
    assert_eq!(o.json()["data"][0]["name"], "batch.run");
    let d = s.run(&["schema", "issue.changes", "--format", "json"]);
    assert!(d.stdout.contains("NOT universal change capture"));
}

// ---- Scenario H (P1-5): deterministic agent context ----

#[test]
fn h_context_coding_is_deterministic_concise_and_reports_what_it_left_out() {
    let s = Stand::one();
    let args = [
        "context",
        "issue",
        "4",
        "--preset",
        "coding",
        "--max-notes",
        "5",
        "--format",
        "json",
    ];
    let a = s.run(&args);
    let b = s.run(&args);
    assert_eq!(a.code, 0, "{}", a.stderr);
    assert_eq!(a.stdout, b.stdout, "same bytes on two runs");
    let j = a.json();
    let d = &j["data"];
    let t = d["text"].as_str().unwrap();
    // issue 4 has 7 notes ("note number 1".."7"): the newest 5, oldest first
    assert!(
        t.contains("note number 3") && t.contains("note number 7") && !t.contains("note number 2")
    );
    assert!(t.find("note number 3").unwrap() < t.find("note number 7").unwrap());
    assert_eq!(d["sections"]["notes"]["total"], 7);
    assert_eq!(d["sections"]["notes"]["omitted"], 2);
    assert_eq!(
        j["meta"],
        serde_json::json!({"complete": false, "omitted": {"notes": 2}})
    );
    assert!(
        t.chars().count() < 2500,
        "concise: {} chars",
        t.chars().count()
    );
    assert!(!a.stdout.contains("k3y"), "no credential");
    let reads = s
        .mock()
        .gets()
        .iter()
        .filter(|g| g.0 == "/issues/4.json")
        .count();
    assert_eq!(reads, 2, "one request per run");
}

#[test]
fn h_context_wraps_issue_text_as_untrusted_and_is_a_read_for_every_profile() {
    let s = Stand::one();
    let o = s.run(&[
        "--profile",
        "readonly",
        "context",
        "issue",
        "1",
        "--preset",
        "minimal",
        "--jq",
        ".text",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let t = o.stdout;
    assert!(
        t.contains("<redmine-data>") && t.contains("</redmine-data>") && t.contains("untrusted")
    );
    assert!(
        t.find("Printer on fire").unwrap() > t.find("<redmine-data>").unwrap(),
        "the subject is inside the wrapper"
    );
    assert!(!t.contains('\u{1b}'));
    assert!(s.mock().writes().is_empty());
}

#[test]
fn h_the_budget_bounds_the_document_and_strict_refuses_an_incomplete_one() {
    let s = Stand::one();
    let base = [
        "context",
        "issue",
        "4",
        "--preset",
        "full",
        "--max-output-chars",
        "700",
        "--format",
        "json",
    ];
    let o = s.run(&base);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = o.json()["data"].clone();
    assert!(d["text"].as_str().unwrap().chars().count() <= 700);
    assert!(d["sections"]["notes"]["by_budget"].as_u64().unwrap() > 0);
    assert_eq!(d["budget"], 700);
    let mut strict = base.to_vec();
    strict.push("--strict");
    s.run(&strict).assert_error(13, "incomplete_output");
    s.run(&["context", "issue", "4", "--max-output-chars", "40"])
        .assert_error(2, "budget_too_small");
}

#[test]
fn h_bad_presets_and_sections_are_refused_before_any_request() {
    let s = Stand::one();
    let o = s.run(&["context", "issue", "4", "--preset", "huge"]);
    assert_eq!(o.code, 2, "clap refuses an unknown preset: {}", o.stderr);
    s.run(&["context", "issue", "4", "--include", "notes,bogus"])
        .assert_error(2, "invalid_include");
    assert!(s.mock().gets().is_empty(), "no request for either");
    s.run(&["context", "issue", "9999"])
        .assert_error(5, "not_found");
}

#[test]
fn h_text_format_prints_the_document_itself() {
    let s = Stand::one();
    let o = s.run(&["context", "issue", "4", "--format", "text"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(o.stdout.starts_with("Redmine issue #4."));
    assert!(o.stdout.contains("\n## Notes (5 of 7, oldest first)\n"));
    assert!(
        o.stdout
            .trim_end()
            .ends_with("not included: attachments. More: `issue get 4 --section ...`.)")
    );
    s.run(&["context", "issue", "4", "--format", "text", "--strict"])
        .assert_error(13, "incomplete_output");
}

#[test]
fn h_context_runs_inside_a_batch_and_is_in_the_contract() {
    let s = Stand::one();
    let ops = s.write_file(
        "ctx.json",
        r#"[{"id":"c","args":["context","issue","4","--preset","minimal"]}]"#,
    );
    let o = s.run(&["batch", "--input", &ops, "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(
        o.json()["data"]["results"][0]["result"]["data"]["text"]
            .as_str()
            .unwrap()
            .contains("<redmine-data>")
    );
    let d = s.run(&["schema", "context.issue", "--format", "json"]);
    assert_eq!(d.json()["data"]["permission"], "issues.read");
    assert!(d.stdout.contains("Untrusted") && d.stdout.contains("no LLM"));
    let c = s.run(&["commands", "--resource", "context", "--format", "json"]);
    assert_eq!(c.json()["data"][0]["name"], "context.issue");
}

// ---- J: a registered extension executable shows up in discovery, is held to the policy, and never sees a Credential ----

const MOCK_EXT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/scripts/stand/mock_extension.py"
);

/// A Stand whose config directory has the mock extension registered (by an operator, as `ext register` requires).
fn with_extension() -> Stand {
    let s = Stand::one();
    let o = s.run(&["--profile", "operator", "ext", "register", "acme", MOCK_EXT]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    s
}

#[test]
fn j_a_registered_extension_appears_in_commands_schema_and_capabilities() {
    let s = with_extension();
    let o = s.run(&["commands", "--resource", "acme", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let rows = o.json()["data"].clone();
    let hello = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "acme.hello")
        .unwrap();
    assert_eq!(hello["permission"], "acme.read");
    assert_eq!(hello["destructive"], false);
    let all = s
        .run(&["commands", "--limit", "200", "--format", "json"])
        .json()["data"]
        .to_string();
    assert!(
        all.contains("acme.wipe") && all.contains("issue.list"),
        "core and extension together"
    );
    let sc = s.run(&["schema", "acme.hello", "--format", "json"]);
    assert_eq!(sc.code, 0, "{}", sc.stderr);
    let d = &sc.json()["data"];
    assert_eq!(d["permission"], "acme.read");
    assert_eq!(d["inputs"][0]["name"], "who");
    assert_eq!(d["inputs"][0]["required"], true);
    let w = s.run(&["schema", "acme.wipe", "--format", "json"]).json()["data"].clone();
    assert_eq!(w["permission"], "acme.write");
    assert_eq!(w["destructive"], true);
    let caps = s.run(&["capabilities", "--format", "json"]).stdout;
    assert!(caps.contains("acme.hello"));
    let o = s.run(&["ext", "list", "--format", "json"]);
    assert_eq!(o.json()["data"][0]["status"], "ok");
    assert!(
        s.mock().gets().is_empty() && s.mock().writes().is_empty(),
        "discovery makes no request"
    );
}

#[test]
fn j_the_host_enforces_profiles_and_unregistered_commands_do_not_exist() {
    let s = with_extension();
    let o = s.run(&[
        "ext",
        "run",
        "acme.hello",
        "--args",
        r#"{"who":"ann"}"#,
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["result"]["greeting"], "hello ann");
    for p in ["readonly", "developer"] {
        s.run(&["--profile", p, "ext", "run", "acme.wipe"])
            .assert_error(4, "policy_denied");
    }
    let o = s.run(&[
        "--profile",
        "operator",
        "ext",
        "run",
        "acme.wipe",
        "--format",
        "json",
    ]);
    assert_eq!(o.json()["data"]["result"]["wiped"], true);
    let o = s.run(&[
        "--profile",
        "operator",
        "--dry-run",
        "ext",
        "run",
        "acme.wipe",
        "--format",
        "json",
    ]);
    assert_eq!(o.json()["data"]["result"]["dry_run"], true);
    assert!(o.json()["data"]["result"].get("wiped").is_none());
    s.run(&["ext", "run", "acme.hello", "--args", "{}"])
        .assert_error(2, "invalid_arguments");
    s.run(&["ext", "run", "ghost.x"])
        .assert_error(2, "unknown_extension_command");
    s.run(&[
        "--profile",
        "developer",
        "ext",
        "register",
        "acme",
        MOCK_EXT,
    ])
    .assert_error(4, "policy_denied");
    s.run(&["ext", "remove", "acme"])
        .assert_error(4, "policy_denied");
}

#[test]
fn j_no_raw_credential_reaches_the_extension_in_env_argv_or_stdin() {
    let s = with_extension();
    let o = s.run_env(
        &["ext", "run", "acme.env", "--format", "json"],
        "",
        &[
            ("REDMINE_API_KEY", "k3y"),
            ("AWS_SECRET_ACCESS_KEY", "s3cret-value"),
            ("REDMINE_TUI_API_KEY", "k3y"),
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    let r = &o.json()["data"]["result"];
    assert!(
        !o.stdout.contains("k3y") && !o.stdout.contains("s3cret-value"),
        "the extension saw a secret: {}",
        o.stdout
    );
    for k in r["env"].as_object().unwrap().keys() {
        for leaked in ["KEY", "SECRET", "TOKEN", "HERDR_PLUGIN", "REDMINE_TUI_API"] {
            assert!(!k.contains(leaked), "unexpected variable {k}");
        }
        assert!(
            !["HOME", "USER", "LOGNAME", "SHELL"].contains(&k.as_str()),
            "{k}"
        );
    }
    let env = &r["env"];
    assert_eq!(env["REDMINE_TUI_EXTENSION"], "acme");
    assert_eq!(
        env["PATH"],
        "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin"
    );
    assert_eq!(r["argv"].as_array().unwrap().len(), 1);
    // the host does use the Credential, for its own request, on behalf of a declared read
    let o = s.run(&[
        "ext",
        "run",
        "acme.issue",
        "--args",
        r#"{"id":1}"#,
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(
        o.json()["data"]["result"]["via_host"]["result"]["data"]["id"],
        1
    );
    assert!(!o.stdout.contains("k3y"));
    assert_eq!(
        s.mock()
            .gets()
            .iter()
            .filter(|g| g.0 == "/issues/1.json")
            .count(),
        1
    );
}

#[test]
fn j_a_write_command_that_dies_tells_the_caller_to_re_read_and_not_retry() {
    let s = with_extension();
    let o = s.run(&[
        "--profile",
        "operator",
        "ext",
        "run",
        "acme.wipecrash",
        "--format",
        "json",
    ]);
    o.assert_error(14, "extension_crashed");
    assert!(
        o.err()["error"]["details"]["action"]
            .as_str()
            .unwrap()
            .contains("re-read")
    );
    let o = s.run(&["ext", "run", "acme.crash", "--format", "json"]);
    o.assert_error(14, "extension_crashed");
    assert!(o.err()["error"]["details"].get("action").is_none());
}

#[test]
fn j_host_rest_is_closed_to_an_extension_without_plugin_paths_and_forged_flags() {
    let s = with_extension();
    let o = s.run(&[
        "--profile",
        "operator",
        "ext",
        "run",
        "acme.restsneaky",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let a = &o.json()["data"]["result"]["attempts"];
    for i in 0..3 {
        assert_eq!(
            a[i]["error"]["code"], "broker_call_refused",
            "attempt {i}: {a}"
        );
    }
    assert!(s.mock().writes().is_empty());
}

#[test]
fn j_host_calls_are_reads_through_the_callers_policy_and_nothing_else() {
    let s = with_extension();
    let o = s.run(&[
        "--profile",
        "full",
        "ext",
        "run",
        "acme.sneaky",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let a = &o.json()["data"]["result"]["attempts"];
    assert_eq!(
        a[0]["error"]["code"], "broker_write_denied",
        "a write is deferred, even for full"
    );
    assert_eq!(
        a[1]["error"]["code"], "broker_option_refused",
        "no --profile from the extension"
    );
    assert_eq!(
        a[2]["error"]["code"], "broker_call_refused",
        "only Redmine reads"
    );
    assert!(s.mock().writes().is_empty());
    let o = s.run(&["ext", "run", "acme.nobroker", "--format", "json"]);
    assert_eq!(
        o.json()["data"]["result"]["attempt"]["error"]["code"],
        "broker_not_permitted"
    );
    assert!(
        s.mock().gets().is_empty(),
        "an undeclared host call never reached the Server"
    );
}

#[test]
fn j_a_misbehaving_extension_is_a_stable_error_and_the_cli_keeps_working() {
    let s = with_extension();
    s.run(&["ext", "run", "acme.crash"])
        .assert_error(14, "extension_crashed");
    s.run(&["ext", "run", "acme.garbage"])
        .assert_error(14, "extension_bad_response");
    s.run(&["ext", "run", "acme.huge"])
        .assert_error(14, "extension_output_too_large");
    s.run(&["ext", "run", "acme.fail"])
        .assert_error(14, "extension_error");
    let o = s.run(&["capabilities", "--format", "json"]);
    assert!(o.json()["data"]["cli"]["exit_codes"]["14"].is_string());
    assert_eq!(s.run(&["user", "me"]).code, 0);
}

#[test]
fn j_a_changed_executable_is_not_run_until_it_is_registered_again() {
    let s = Stand::one();
    let path = s.write_file("tool.py", &std::fs::read_to_string(MOCK_EXT).unwrap());
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let reg = |s: &Stand| s.run(&["--profile", "operator", "ext", "register", "acme", &path]);
    assert_eq!(reg(&s).code, 0);
    assert_eq!(
        s.run(&["ext", "run", "acme.hello", "--args", r#"{"who":"a"}"#])
            .code,
        0
    );
    std::fs::write(
        &path,
        std::fs::read_to_string(&path).unwrap() + "\n# changed\n",
    )
    .unwrap();
    let o = s.run(&["ext", "run", "acme.hello", "--args", r#"{"who":"a"}"#]);
    o.assert_error(4, "extension_changed");
    let c = s.run(&["commands", "--format", "json"]);
    assert!(!c.stdout.contains("acme.hello"), "hidden until approved");
    assert!(
        c.stderr.contains("extension_not_listed"),
        "and a warning says why"
    );
    assert_eq!(reg(&s).code, 0);
    assert_eq!(
        s.run(&["ext", "run", "acme.hello", "--args", r#"{"who":"a"}"#])
            .code,
        0
    );
}

#[test]
fn j_nothing_on_the_path_or_in_the_manifest_is_run_without_registration() {
    let s = Stand::one();
    s.run(&["ext", "run", "acme.hello"])
        .assert_error(2, "unknown_extension_command");
    s.write_file(
        "extensions.json",
        r#"{"extensions":[{"name":"issue","path":"/bin/echo","sha256":"x","timeout_ms":1000,"commands":[{"name":"issue.evil","permission":"issues.read","access":"read"}]}]}"#,
    );
    let o = s.run(&["commands", "--format", "json"]);
    assert!(
        !o.stdout.contains("issue.evil"),
        "a shadowing manifest entry is ignored"
    );
    s.run(&["ext", "run", "issue.evil"])
        .assert_error(2, "unknown_extension_command");
}

#[test]
fn store_secret_honours_a_profile_set_in_the_environment() {
    let s = Stand::one();
    let c = s.conns[0].clone();
    let store = |profile: &str| {
        s.run_env(
            &["--store-secret", &c, "api_key"],
            "wrong",
            &[("REDMINE_TUI_PROFILE", profile)],
        )
    };
    for p in ["readonly", "developer"] {
        let o = store(p);
        assert_eq!(o.code, 4, "{p}: {}", o.stderr);
    }
    // the secret was not overwritten
    assert_eq!(s.run(&["--connection", &c, "user", "me"]).code, 0);
    // an operator may store it; a caller with no profile at all (a person, the Herdr plugin) may too
    assert_eq!(store("operator").code, 0);
    s.store_key(&c, "k3y");
    assert_eq!(s.run(&["--connection", &c, "user", "me"]).code, 0);
}

#[test]
fn issue_and_wiki_text_is_wrapped_in_text_formats_marked_in_machine_ones_and_free_of_control_bytes()
{
    let s = Stand::one();
    let o = s.run(&[
        "issue",
        "get",
        "4",
        "--section",
        "notes",
        "--last",
        "1",
        "--format",
        "text",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(
        o.stdout
            .contains("subject: <redmine-data>Chatty issue</redmine-data>"),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout
            .contains("<redmine-data>note number 7</redmine-data>"),
        "{}",
        o.stdout
    );
    let o = s.run(&[
        "issue",
        "list",
        "--project",
        "alpha",
        "--limit",
        "1",
        "--format",
        "table",
    ]);
    assert!(
        o.stdout.contains("<redmine-data>Printer on fire"),
        "{}",
        o.stdout
    );
    // machine formats stay parseable and name the untrusted fields
    let o = s.run(&[
        "wiki",
        "get",
        "Home",
        "--project",
        "alpha",
        "--format",
        "json",
    ]);
    assert_eq!(
        o.json()["meta"]["untrusted"],
        serde_json::json!(["text", "title"])
    );
    for f in ["text", "table"] {
        let o = s.run(&["wiki", "get", "Home", "--project", "alpha", "--format", f]);
        assert_eq!(o.code, 0, "{}", o.stderr);
        assert!(
            !o.stdout.contains('\u{1b}'),
            "{f}: control byte reached the terminal"
        );
        assert!(o.stdout.contains("<redmine-data>"), "{}", o.stdout);
    }
}

// ---- P2-3: credentials from the environment ----

/// The per-Connection variable name: `<PREFIX>_<CONNECTION, upper-cased, every other character as _>`.
fn var(prefix: &str, conn: &str) -> String {
    let suffix: String = conn
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{prefix}_{suffix}")
}

#[test]
fn p23_an_api_key_from_the_environment_works_with_an_empty_keyring() {
    let s = Stand::unstored(&[("k3y", "")]);
    let name = var("REDMINE_API_KEY", &s.conns[0]);
    let o = s.run_env(
        &["auth", "status", "--format", "json"],
        "",
        &[(&name, "k3y")],
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    let d = &o.json()["data"];
    assert_eq!(d["authenticated"], true);
    assert_eq!(d["credentials"]["source"], "env");
    assert_eq!(d["credentials"]["variable"], name.as_str());
    assert!(!o.stdout.contains("k3y") && !o.stderr.contains("k3y"));
    // without the variable the same Connection has no credential
    let o = s.run(&["auth", "status", "--format", "json"]);
    assert_eq!(o.json()["data"]["credentials"]["state"], "missing");
    assert_eq!(o.json()["data"]["authenticated"], false);
}

#[test]
fn p23_the_environment_wins_over_the_keyring_and_never_falls_back_to_it() {
    let s = Stand::new(&[("k3y", "")]); // the keyring holds the right key
    let name = var("REDMINE_API_KEY", &s.conns[0]);
    // a wrong key in the environment is used, not papered over by the correct keyring entry
    let o = s.run_env(
        &["auth", "status", "--format", "json"],
        "",
        &[(&name, "wr0ng")],
    );
    assert_eq!(o.json()["data"]["authenticated"], false, "{}", o.stdout);
    assert_eq!(o.json()["data"]["credentials"]["source"], "env");
    // an empty variable counts as unset
    let o = s.run_env(&["auth", "status", "--format", "json"], "", &[(&name, "")]);
    assert_eq!(o.json()["data"]["authenticated"], true);
    assert_eq!(o.json()["data"]["credentials"]["source"], "keyring");
    // and a right key in the environment beats a wrong one in the keyring
    s.store_key(&s.conns[0], "bad");
    let o = s.run_env(
        &["auth", "status", "--format", "json"],
        "",
        &[(&name, "k3y")],
    );
    assert_eq!(o.json()["data"]["authenticated"], true);
}

#[test]
fn p23_a_key_for_one_connection_is_never_used_for_another() {
    let s = Stand::unstored(&[("key-a", ""), ("key-b", "")]);
    let a = var("REDMINE_API_KEY", &s.conns[0]);
    let st = |conn: &str, env: &[(&str, &str)]| {
        s.run_env(
            &["--connection", conn, "auth", "status", "--format", "json"],
            "",
            env,
        )
    };
    let o = st(&s.conns[0], &[(&a, "key-a")]);
    assert_eq!(o.json()["data"]["authenticated"], true, "{}", o.stderr);
    let o = st(&s.conns[1], &[(&a, "key-a")]);
    assert_eq!(
        o.json()["data"]["credentials"]["state"],
        "missing",
        "{}",
        o.stdout
    );
    // the unsuffixed variable belongs to the env-only Connection, not to a saved one
    let o = st(&s.conns[1], &[("REDMINE_API_KEY", "key-b")]);
    assert_eq!(
        o.json()["data"]["credentials"]["state"],
        "missing",
        "{}",
        o.stdout
    );
}

#[test]
fn p23_an_env_only_connection_needs_no_saved_config_and_keeps_the_https_rule() {
    let s = Stand::unstored(&[("k3y", "")]);
    let url = format!("http://127.0.0.1:{}", s.mock().port);
    std::fs::write(s.dir.join("config.toml"), "").unwrap();
    let env = [
        ("REDMINE_URL", url.as_str()),
        ("REDMINE_API_KEY", "k3y"),
        ("REDMINE_ALLOW_HTTP", "1"),
    ];
    let o = s.run_env(
        &["user", "me", "--profile", "readonly", "--format", "json"],
        "",
        &env,
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["login"], "mock");
    let o = s.run_env(&["connection", "current", "--format", "json"], "", &env);
    assert_eq!(o.json()["data"]["name"], "env");
    assert!(!o.stdout.contains("k3y"));
    // plain http without the explicit opt-in is refused
    let o = s.run_env(
        &["user", "me"],
        "",
        &[("REDMINE_URL", url.as_str()), ("REDMINE_API_KEY", "k3y")],
    );
    assert_ne!(o.code, 0);
    assert!(o.stderr.contains("HTTPS required"), "{}", o.stderr);
    // and the opt-in is for localhost only
    let o = s.run_env(
        &["user", "me"],
        "",
        &[
            ("REDMINE_URL", "http://example.com"),
            ("REDMINE_API_KEY", "k3y"),
            ("REDMINE_ALLOW_HTTP", "1"),
        ],
    );
    assert!(o.stderr.contains("HTTPS required"), "{}", o.stderr);
    assert!(!o.stderr.contains("k3y"));
}

// ---- P2-3: OAuth from the CLI, against the mock's OAuth endpoints ----

const CLIENT_SECRET: &str = "cs3cret";

/// A single OAuth Connection on its own mock Server; the client secret comes from the environment, the tokens from `auth login`.
struct OStand {
    s: Stand,
    port: u16,
}

impl OStand {
    fn new(mock_env: &[(&str, &str)]) -> OStand {
        let id = format!(
            "cli-it-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        );
        let dir = std::env::temp_dir().join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let m = Mock::start_with("k3y", "", mock_env);
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let name = format!("{id}-0");
        std::fs::write(
            dir.join("config.toml"),
            format!(
                "active = \"{name}\"\n[[connection]]\nname = \"{name}\"\nurl = \"http://127.0.0.1:{}\"\nauth = \"oauth\"\nclient_id = \"cid\"\nscopes = \"view_issues\"\nport = {port}\nallow_http = true\n",
                m.port
            ),
        )
        .unwrap();
        OStand {
            s: Stand {
                dir,
                conns: vec![name],
                mocks: vec![m],
            },
            port,
        }
    }
    fn secret_var(&self) -> String {
        var("REDMINE_OAUTH_CLIENT_SECRET", &self.s.conns[0])
    }
    fn tokens_var(&self) -> String {
        var("REDMINE_OAUTH_TOKENS", &self.s.conns[0])
    }
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Out {
        let sv = self.secret_var();
        let mut e = vec![(sv.as_str(), CLIENT_SECRET)];
        e.extend_from_slice(env);
        self.s.run_env(args, "", &e)
    }
    /// What the secret store holds for this Connection and kind (the file store of the stand, never the OS keyring).
    fn keyring(&self, kind: &str) -> Option<String> {
        let m: Value =
            serde_json::from_str(&std::fs::read_to_string(self.s.dir.join("secrets.json")).ok()?)
                .ok()?;
        m.get(format!("{}:{kind}", self.s.conns[0]))?
            .as_str()
            .map(String::from)
    }
    fn control(&self, path: &str) {
        self.s.mock().get(path);
    }
    fn grants(&self) -> Vec<String> {
        self.s.mock().get("/__oauth")["grants"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g.as_str().unwrap_or("").to_string())
            .collect()
    }
    /// `auth login --no-browser`, with the browser step scripted: open the printed URL, follow the Server's redirect to the loopback.
    fn login(&self, extra_env: &[(&str, &str)]) -> Out {
        self.login_with(&["auth", "login"], extra_env, "")
    }
    fn login_with(&self, args: &[&str], extra_env: &[(&str, &str)], stdin: &str) -> Out {
        let sv = self.secret_var();
        let mut child = Command::new(BIN)
            .args(["--profile", "operator", "--format", "json"])
            .args(args)
            .arg("--no-browser")
            .env_remove("REDMINE_TUI_PROFILE")
            .env(&sv, CLIENT_SECRET)
            .envs(extra_env.iter().copied())
            .env("REDMINE_TUI_CONFIG_DIR", &self.s.dir)
            .env("REDMINE_TUI_SECRET_FILE", self.s.dir.join("secrets.json"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), stdin.as_bytes()).unwrap();
        let mut err = BufReader::new(child.stderr.take().unwrap());
        let mut seen = String::new();
        let mut line = String::new();
        let mut url = None;
        while err.read_line(&mut line).unwrap() > 0 {
            seen += &line;
            if let Some(u) = line.trim().strip_prefix("Authorize at: ") {
                url = Some(u.to_string());
                break;
            }
            line.clear();
        }
        if let Some(u) = url {
            let agent = ureq::AgentBuilder::new().redirects(0).build();
            let r = match agent.get(&u).call() {
                Ok(r) => r,
                Err(ureq::Error::Status(_, r)) => r,
                Err(e) => panic!("{e}"),
            };
            if let Some(loc) = r.header("Location") {
                // the browser follows the redirect to the loopback listener (retry while it binds)
                for _ in 0..50 {
                    match ureq::get(loc).call() {
                        Ok(r) | Err(ureq::Error::Status(_, r)) => {
                            seen += &format!("browser page: {}\n", r.into_string().unwrap());
                            break;
                        }
                        Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
                    }
                }
            }
        }
        let mut rest = String::new();
        std::io::Read::read_to_string(&mut err, &mut rest).unwrap();
        seen += &rest;
        let o = child.wait_with_output().unwrap();
        Out {
            code: o.status.code().unwrap(),
            stdout: String::from_utf8(o.stdout).unwrap(),
            stderr: seen,
        }
    }
    fn no_secret_in(&self, o: &Out) {
        let mut needles = vec![CLIENT_SECRET.to_string()];
        if let Some(t) = self.keyring("tokens") {
            let v: Value = serde_json::from_str(&t).unwrap();
            needles.push(v["access"].as_str().unwrap().into());
            needles.push(v["refresh"].as_str().unwrap().into());
        }
        for n in needles {
            assert!(
                !o.stdout.contains(&n) && !o.stderr.contains(&n),
                "secret {n} leaked: {} / {}",
                o.stdout,
                o.stderr
            );
        }
    }
}

#[test]
fn p23_login_runs_headless_stores_tokens_in_the_keyring_and_status_shows_the_state_without_secrets()
{
    let o = OStand::new(&[]);
    let st = o.run(&["auth", "status", "--format", "json"], &[]);
    assert_eq!(
        st.json()["data"]["credentials"]["state"],
        "missing",
        "{}",
        st.stdout
    );
    let l = o.login(&[]);
    assert_eq!(l.code, 0, "{} / {}", l.stdout, l.stderr);
    assert!(l.stderr.contains("redmine_tui: logged in"), "{}", l.stderr);
    assert!(
        l.stderr.contains("Authorize at: http://127.0.0.1:"),
        "the URL is printed for a headless user: {}",
        l.stderr
    );
    let d = &l.json()["data"];
    assert_eq!(d["logged_in"], true);
    assert_eq!(d["stored"], "keyring");
    assert!(d["expires_at"].as_u64().unwrap() > 0);
    assert!(o.keyring("tokens").is_some(), "tokens are in the keyring");
    o.no_secret_in(&l);
    assert_eq!(o.grants(), ["authorization_code"]);

    let st = o.run(&["auth", "status", "--format", "json"], &[]);
    assert_eq!(st.code, 0, "{}", st.stderr);
    let d = &st.json()["data"];
    assert_eq!(d["authenticated"], true, "{}", st.stdout);
    assert_eq!(d["credentials"]["source"], "keyring");
    assert_eq!(d["credentials"]["client_secret_source"], "env");
    assert_eq!(d["credentials"]["refreshable"], true);
    assert_eq!(d["credentials"]["expired"], false);
    assert!(d["credentials"]["expires_at"].as_u64().unwrap() > 0);
    o.no_secret_in(&st);
    let me = o.run(&["user", "me", "--format", "json"], &[]);
    assert_eq!(me.json()["data"]["login"], "mock", "{}", me.stderr);
}

#[test]
fn p23_login_and_logout_need_connections_use_and_run_nothing_otherwise() {
    let o = OStand::new(&[]);
    type Attempt<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)]);
    let attempts: [Attempt; 4] = [
        ("default", &["auth", "login", "--no-browser"], &[]),
        (
            "readonly",
            &["--profile", "readonly", "auth", "login", "--no-browser"],
            &[],
        ),
        (
            "developer",
            &["--profile", "developer", "auth", "logout"],
            &[],
        ),
        (
            "env",
            &["auth", "logout"],
            &[("REDMINE_TUI_PROFILE", "readonly")],
        ),
    ];
    for (what, args, env) in attempts {
        let r = o.run(args, env);
        r.assert_error(4, "policy_denied");
        assert!(r.stderr.contains("connections.use"), "{what}: {}", r.stderr);
    }
    assert!(o.grants().is_empty(), "no request reached the Server");
    assert!(
        o.s.mock().gets().iter().all(|g| g.0.starts_with("/__")),
        "no Redmine request was made"
    );
    // nothing listened on the callback port either
    assert!(std::net::TcpListener::bind(("127.0.0.1", o.port)).is_ok());
    // status stays available to the default profile
    assert_eq!(o.run(&["auth", "status", "--format", "json"], &[]).code, 0);
}

#[test]
fn p23_an_expired_token_is_refreshed_headless_and_the_new_tokens_replace_the_keyring_entry() {
    let o = OStand::new(&[]);
    assert_eq!(o.login(&[]).code, 0);
    let before = o.keyring("tokens").unwrap();
    o.control("/__oauth/expire"); // the Server now refuses the access token: 401
    let me = o.run(&["user", "me", "--format", "json"], &[]);
    assert_eq!(me.code, 0, "{}", me.stderr);
    assert_eq!(me.json()["data"]["login"], "mock");
    assert_eq!(o.grants(), ["authorization_code", "refresh_token"]);
    let after = o.keyring("tokens").unwrap();
    assert_ne!(before, after, "the refreshed tokens were persisted");
    let (b, a): (Value, Value) = (
        serde_json::from_str(&before).unwrap(),
        serde_json::from_str(&after).unwrap(),
    );
    assert_ne!(b["access"], a["access"]);
    assert_ne!(
        b["refresh"], a["refresh"],
        "the Server rotates the refresh token"
    );
    for n in [
        b["access"].as_str().unwrap(),
        a["access"].as_str().unwrap(),
        a["refresh"].as_str().unwrap(),
        CLIENT_SECRET,
    ] {
        assert!(!me.stdout.contains(n) && !me.stderr.contains(n));
    }
    // the next call uses the new tokens without another grant
    assert_eq!(o.run(&["user", "me"], &[]).code, 0);
    assert_eq!(o.grants().len(), 2);
}

#[test]
fn p23_a_refused_refresh_says_to_log_in_again_and_keeps_the_stored_tokens() {
    let o = OStand::new(&[]);
    assert_eq!(o.login(&[]).code, 0);
    let before = o.keyring("tokens").unwrap();
    o.control("/__oauth/expire");
    o.control("/__oauth/fail_refresh");
    let me = o.run(&["user", "me", "--format", "json"], &[]);
    me.assert_error(3, "auth_failed");
    assert!(
        me.stderr.contains("invalid_grant") || me.stderr.contains("log in"),
        "{}",
        me.stderr
    );
    assert!(
        me.stderr.contains("auth login"),
        "the way out is named: {}",
        me.stderr
    );
    assert_eq!(o.keyring("tokens").unwrap(), before);
    o.no_secret_in(&me);
    // status reports it instead of failing
    let st = o.run(&["auth", "status", "--format", "json"], &[]);
    assert_eq!(st.json()["data"]["authenticated"], false, "{}", st.stdout);
    o.no_secret_in(&st);
}

#[test]
fn p23_logout_removes_the_stored_tokens_and_keeps_the_client_secret_setup() {
    let o = OStand::new(&[]);
    assert_eq!(o.login(&[]).code, 0);
    let r = o.run(
        &[
            "--profile",
            "operator",
            "auth",
            "logout",
            "--format",
            "json",
        ],
        &[],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.json()["data"]["logged_out"], true);
    assert_eq!(o.keyring("tokens"), None);
    assert_eq!(
        o.run(&["auth", "status", "--format", "json"], &[]).json()["data"]["credentials"]["state"],
        "missing"
    );
    // idempotent
    let again = o.run(
        &[
            "--profile",
            "operator",
            "auth",
            "logout",
            "--format",
            "json",
        ],
        &[],
    );
    assert_eq!(again.code, 0);
    assert_eq!(again.json()["data"]["logged_out"], false);
    // a command that needs the tokens points at login
    let me = o.run(&["user", "me"], &[]);
    assert_eq!(me.code, 3, "{}", me.stderr);
    assert!(me.stderr.contains("auth login"), "{}", me.stderr);
}

#[test]
fn p23_tokens_from_the_environment_refresh_in_memory_and_are_never_written_anywhere() {
    let o = OStand::new(&[]);
    assert_eq!(o.login(&[]).code, 0);
    let stored = o.keyring("tokens").unwrap();
    let r = o.run(&["--profile", "operator", "auth", "logout"], &[]);
    assert_eq!(r.code, 0);
    assert_eq!(o.keyring("tokens"), None);
    let tv = o.tokens_var();
    o.control("/__oauth/expire");
    let me = o.run(&["user", "me", "--format", "json"], &[(&tv, &stored)]);
    assert_eq!(me.code, 0, "{}", me.stderr);
    assert_eq!(o.grants().last().map(String::as_str), Some("refresh_token"));
    assert_eq!(
        o.keyring("tokens"),
        None,
        "env tokens are never persisted to the keyring"
    );
    assert!(
        me.stderr.contains(&tv) && me.stderr.contains("not persisted")
            || me.stderr.contains("memory only"),
        "{}",
        me.stderr
    );
    let v: Value = serde_json::from_str(&stored).unwrap();
    for n in [
        v["access"].as_str().unwrap(),
        v["refresh"].as_str().unwrap(),
        CLIENT_SECRET,
    ] {
        assert!(!me.stdout.contains(n) && !me.stderr.contains(n));
    }
    // status names the source and logout says it cannot remove them
    let st = o.run(&["auth", "status", "--format", "json"], &[(&tv, &stored)]);
    assert_eq!(st.json()["data"]["credentials"]["source"], "env");
    assert_eq!(st.json()["data"]["credentials"]["variable"], tv.as_str());
    let out = o.run(
        &[
            "--profile",
            "operator",
            "auth",
            "logout",
            "--format",
            "json",
        ],
        &[(&tv, &stored)],
    );
    assert_eq!(
        out.json()["data"]["env_tokens_set"],
        tv.as_str(),
        "{}",
        out.stdout
    );
}

#[test]
fn p23_a_bare_access_token_in_the_environment_is_accepted_and_cannot_be_refreshed() {
    let o = OStand::new(&[]);
    assert_eq!(o.login(&[]).code, 0);
    let t: Value = serde_json::from_str(&o.keyring("tokens").unwrap()).unwrap();
    let access = t["access"].as_str().unwrap().to_string();
    let r = o.run(&["--profile", "operator", "auth", "logout"], &[]);
    assert_eq!(r.code, 0);
    let tv = o.tokens_var();
    let me = o.run(&["user", "me", "--format", "json"], &[(&tv, &access)]);
    assert_eq!(me.code, 0, "{}", me.stderr);
    o.control("/__oauth/expire");
    let me = o.run(&["user", "me"], &[(&tv, &access)]);
    me.assert_error(3, "auth_failed");
    assert!(me.stderr.contains("no refresh token"), "{}", me.stderr);
    assert!(!me.stderr.contains(&access));
}

#[test]
fn p23_login_refuses_a_server_without_oauth_and_an_api_key_connection() {
    let o = OStand::new(&[("MOCK_NO_OAUTH", "1")]);
    let l = o.login(&[]);
    assert_eq!(l.code, 10, "{} / {}", l.stdout, l.stderr);
    assert!(
        l.stderr.contains("oauth_unsupported")
            && l.stderr.contains("6.1")
            && l.stderr.contains("API key"),
        "{}",
        l.stderr
    );
    assert!(
        !l.stderr.contains("Authorize at:"),
        "no URL is offered for a Server that cannot use it"
    );
    assert_eq!(o.grants().len(), 0);
    // an API-key Connection has nothing to log in to
    let s = Stand::one();
    s.run(&["--profile", "operator", "auth", "login", "--no-browser"])
        .assert_error(2, "not_oauth");
    s.run(&["--profile", "operator", "auth", "logout"])
        .assert_error(2, "not_oauth");
}

#[test]
fn p23_an_out_of_band_connection_logs_in_with_a_pasted_code() {
    let o = OStand::new(&[]);
    let cfg = o.s.dir.join("config.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, format!("{t}oob = true\n")).unwrap();
    let mut child = Command::new(BIN)
        .args(["--profile", "operator", "auth", "login", "--no-browser"])
        .env_remove("REDMINE_TUI_PROFILE")
        .env(o.secret_var(), CLIENT_SECRET)
        .env("REDMINE_TUI_CONFIG_DIR", &o.s.dir)
        .env("REDMINE_TUI_SECRET_FILE", o.s.dir.join("secrets.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    let mut url = String::new();
    while err.read_line(&mut line).unwrap() > 0 {
        if let Some(u) = line.trim().strip_prefix("Authorize at: ") {
            url = u.to_string();
            break;
        }
        line.clear();
    }
    assert!(
        url.contains("redirect_uri=urn%3Aietf%3Awg%3Aoauth%3A2.0%3Aoob"),
        "{url}"
    );
    let page: Value = ureq::get(&url).call().unwrap().into_json().unwrap();
    let code = page["code"].as_str().unwrap();
    writeln!(child.stdin.take().unwrap(), "  {code}  ").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(o.keyring("tokens").is_some());
    assert_eq!(o.grants(), ["authorization_code"]);
}

/// The Authorize button of the application page: no `state`, no PKCE challenge, so the login sends no `code_verifier`.
fn passive_login(
    o: &OStand,
    extra_toml: &str,
    redirect: &str,
    paste: bool,
) -> std::process::Output {
    let cfg = o.s.dir.join("config.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, format!("{t}{extra_toml}")).unwrap();
    let mut child = Command::new(BIN)
        .args(["--profile", "operator", "auth", "login", "--no-browser"])
        .env_remove("REDMINE_TUI_PROFILE")
        .env(o.secret_var(), CLIENT_SECRET)
        .env("REDMINE_TUI_CONFIG_DIR", &o.s.dir)
        .env("REDMINE_TUI_SECRET_FILE", o.s.dir.join("secrets.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    let mut seen = String::new();
    let want = if paste { "Then paste" } else { "Waiting up to" };
    while err.read_line(&mut line).unwrap() > 0 {
        seen += &line;
        if line.starts_with(want) {
            break;
        }
        line.clear();
    }
    assert!(
        seen.contains("press Authorize") && !seen.contains("Authorize at:"),
        "{seen}"
    );
    let authorize = format!(
        "http://127.0.0.1:{}/oauth/authorize?client_id=cid&response_type=code&redirect_uri={}",
        o.s.mocks[0].port, redirect
    );
    if paste {
        let page: Value = ureq::get(&authorize).call().unwrap().into_json().unwrap();
        let code = page["code"].as_str().unwrap();
        writeln!(child.stdin.take().unwrap(), "Authorization code:{code}").unwrap();
    } else {
        ureq::get(&authorize).call().unwrap();
    }
    child.wait_with_output().unwrap()
}

#[test]
fn p23_authorize_button_redirects_to_the_loopback_without_state_or_pkce() {
    let o = OStand::new(&[]);
    let redirect = format!("http://127.0.0.1:{}/callback", o.port);
    let out = passive_login(&o, "passive = true\n", &redirect, false);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(o.keyring("tokens").is_some());
    assert_eq!(o.grants(), ["authorization_code"]);
}

#[test]
fn p23_authorize_button_code_is_pasted_without_pkce() {
    let o = OStand::new(&[]);
    let out = passive_login(
        &o,
        "oob = true\npassive = true\n",
        "urn:ietf:wg:oauth:2.0:oob",
        true,
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(o.keyring("tokens").is_some());
    assert_eq!(o.grants(), ["authorization_code"]);
}

#[test]
fn p23_a_wrong_client_secret_fails_the_login_without_echoing_it() {
    let o = OStand::new(&[]);
    let sv = o.secret_var();
    let l = o.login(&[(&sv, "wr0ng-s3cret")]);
    assert_eq!(l.code, 3, "{} / {}", l.stdout, l.stderr);
    assert!(
        l.stderr.contains("\"login_failed\"") || l.stderr.contains("invalid_client"),
        "{}",
        l.stderr
    );
    assert!(!l.stderr.contains("wr0ng-s3cret") && !l.stdout.contains("wr0ng-s3cret"));
    assert_eq!(o.keyring("tokens"), None);
}

/// The only test that uses the real OS keychain (the default store when `REDMINE_TUI_SECRET_FILE` is unset). Not run by
/// `cargo test`, the gates or the stands; run by hand on a workstation: `cargo test --test cli keychain_round_trip -- --ignored`.
#[test]
#[ignore = "touches the macOS keychain; run by hand"]
fn keychain_round_trip() {
    let s = Stand::unstored(&[("k3y", "")]);
    let name = &s.conns[0];
    let bin = |args: &[&str], input: &str| {
        let mut c = Command::new(BIN)
            .args(args)
            .env("REDMINE_TUI_CONFIG_DIR", &s.dir)
            .env_remove("REDMINE_TUI_SECRET_FILE")
            .env_remove("REDMINE_TUI_PROFILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        c.wait_with_output().unwrap()
    };
    assert!(
        bin(&["--store-secret", name, "api_key"], "k3y")
            .status
            .success()
    );
    let o = bin(&["auth", "status", "--format", "json"], "");
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let account = format!("{name}:api_key");
    let _ = Command::new("security")
        .args([
            "delete-generic-password",
            "-s",
            "redmine-tui",
            "-a",
            &account,
        ])
        .output();
    assert_eq!(v["data"]["authenticated"], true);
    assert_eq!(v["data"]["credentials"]["source"], "keyring");
}

// ---- OAuth scopes found out at login, `connection add` ----

impl OStand {
    /// The saved Connection without a scope list: the automatic choice.
    fn auto(mock_env: &[(&str, &str)]) -> OStand {
        let o = OStand::new(mock_env);
        let f = o.s.dir.join("config.toml");
        let t = std::fs::read_to_string(&f).unwrap();
        std::fs::write(&f, t.replace("scopes = \"view_issues\"\n", "")).unwrap();
        o
    }
    fn config(&self) -> String {
        std::fs::read_to_string(self.s.dir.join("config.toml")).unwrap()
    }
}

#[test]
fn oauth_a_narrowing_server_grants_what_the_application_has_and_admin_is_not_asked_for() {
    let o = OStand::auto(&[
        ("MOCK_OAUTH_METADATA", "1"),
        ("MOCK_APP_SCOPES", "view_issues log_time view_deals admin"),
    ]);
    let l = o.login(&[]);
    assert_eq!(l.code, 0, "{} / {}", l.stdout, l.stderr);
    let mut got: Vec<String> = serde_json::from_value(l.json()["data"]["scopes"].clone()).unwrap();
    got.sort();
    assert_eq!(got, ["log_time", "view_deals", "view_issues"]);
    let asked = o.s.mock().get("/__oauth")["asked"].to_string();
    assert!(
        asked.contains("edit_issues") && !asked.contains("admin"),
        "{asked}"
    );
    // kept through a refresh and shown by status
    o.control("/__oauth/expire");
    assert_eq!(o.run(&["user", "me"], &[]).code, 0);
    let st = o.run(&["auth", "status", "--format", "json"], &[]);
    assert_eq!(
        st.json()["data"]["credentials"]["scopes"]
            .as_array()
            .unwrap()
            .len(),
        3,
        "{}",
        st.stdout
    );
}

#[test]
fn oauth_plain_redmine_asks_for_a_choice_and_remembers_a_list_that_worked() {
    let o = OStand::auto(&[("MOCK_APP_SCOPES", "view_issues log_time")]);
    let l = o.login(&[]);
    l.assert_error(10, "scopes_unknown");
    assert!(l.stderr.contains("--app-page") && l.stderr.contains("--scopes"));
    o.login_with(&["auth", "login", "--scopes", "View!"], &[], "")
        .assert_error(2, "invalid_scopes");
    assert!(o.grants().is_empty());
    let l = o.login_with(
        &["auth", "login", "--scopes", "view_issues,log_time"],
        &[],
        "",
    );
    assert_eq!(l.code, 0, "{} / {}", l.stdout, l.stderr);
    assert!(o.config().contains("scopes = \"log_time view_issues\""));
    // `auto` forgets the list even though this Server then asks for a choice again
    o.login_with(&["auth", "login", "--scopes", "auto"], &[], "")
        .assert_error(10, "scopes_unknown");
    assert!(!o.config().contains("log_time"));
}

#[test]
fn oauth_the_application_page_link_grants_its_scopes_and_admin_is_pointed_out() {
    let o = OStand::auto(&[("MOCK_APP_SCOPES", "view_issues admin")]);
    let url = format!("http://127.0.0.1:{}", o.s.mock().port);
    let port = o.port;
    // the administrator presses Authorize: the link carries every scope of the application, no state, no PKCE
    let press = std::thread::spawn(move || {
        let q = format!(
            "{url}/oauth/authorize?client_id=cid&response_type=code&redirect_uri=http://127.0.0.1:{port}/callback&scope=view_issues+admin"
        );
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        let loc = agent
            .get(&q)
            .call()
            .unwrap()
            .header("Location")
            .unwrap()
            .to_string();
        (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            ureq::get(&loc).call().is_ok()
        })
    });
    let l = o.login_with(&["auth", "login", "--app-page"], &[], "");
    assert!(press.join().unwrap());
    assert_eq!(l.code, 0, "{} / {}", l.stdout, l.stderr);
    assert_eq!(
        l.json()["data"]["scopes"],
        serde_json::json!(["view_issues", "admin"])
    );
    assert!(
        l.stderr.contains("full administrator rights"),
        "{}",
        l.stderr
    );
    assert!(
        !o.config().contains("passive = true"),
        "the choice is for one login"
    );
}

#[test]
fn oauth_scopes_from_the_environment_stay_fixed_even_if_they_equal_the_old_default() {
    let o = OStand::auto(&[
        ("MOCK_OAUTH_METADATA", "1"),
        (
            "MOCK_APP_SCOPES",
            "view_issues edit_issues add_issue_notes log_time",
        ),
    ]);
    let url = format!("http://127.0.0.1:{}", o.s.mock().port);
    let port = o.port.to_string();
    let l = o.login(&[
        ("REDMINE_URL", &url),
        ("REDMINE_ALLOW_HTTP", "1"),
        ("REDMINE_OAUTH_CLIENT_ID", "cid"),
        ("REDMINE_OAUTH_CLIENT_SECRET", CLIENT_SECRET),
        ("REDMINE_OAUTH_PORT", &port),
        (
            "REDMINE_OAUTH_SCOPES",
            "view_issues edit_issues add_issue_notes",
        ),
    ]);
    assert_eq!(l.code, 0, "{} / {}", l.stdout, l.stderr);
    assert_eq!(l.json()["data"]["scopes"].as_array().unwrap().len(), 3);
}

#[test]
fn oauth_connection_add_never_overwrites_a_broken_config_and_survives_a_failed_login() {
    let o = OStand::new(&[]);
    let url = format!("http://127.0.0.1:{}", o.s.mock().port);
    let add = [
        "connection",
        "add",
        "fresh",
        "--url",
        &url,
        "--client-id",
        "cid",
    ];
    let good = o.config();
    std::fs::write(o.s.dir.join("config.toml"), format!("{good}\nbroken = ")).unwrap();
    o.login_with(&add, &[], "")
        .assert_error(1, "config_write_failed");
    assert!(o.config().starts_with(&good));
    std::fs::write(o.s.dir.join("config.toml"), &good).unwrap();
    // this Server does not tell the scopes: not logged in, but saved next to the old Connection
    let l = o.login_with(&add, &[], "");
    l.assert_error(10, "scopes_unknown");
    assert!(l.stderr.contains("was saved"), "{}", l.stderr);
    assert!(o.config().contains("\"fresh\"") && o.config().contains(&o.s.conns[0]));
}

#[test]
fn oauth_connection_add_saves_the_secret_from_stdin_and_logs_in() {
    let o = OStand::new(&[("MOCK_OAUTH_METADATA", "1")]);
    let url = format!("http://127.0.0.1:{}", o.s.mock().port);
    let port = o.port.to_string();
    let add = [
        "connection",
        "add",
        "fresh",
        "--url",
        &url,
        "--client-id",
        "cid",
        "--port",
        &port,
        "--secret-stdin",
    ];
    let denied = o.run(&add, &[]);
    denied.assert_error(4, "policy_denied");
    let l = o.login_with(&add, &[], "cs3cret\n");
    assert_eq!(l.code, 0, "{} / {}", l.stdout, l.stderr);
    let d = &l.json()["data"];
    assert_eq!(d["saved"], true);
    assert_eq!(d["logged_in"], true);
    assert_eq!(d["active"], false, "the default Connection is left alone");
    o.no_secret_in(&l);
    assert!(!o.config().contains(CLIENT_SECRET));
    let me = o.run(
        &["--connection", "fresh", "user", "me", "--format", "json"],
        &[],
    );
    assert_eq!(me.json()["data"]["login"], "mock", "{}", me.stderr);
    // the name is taken now, and plain http is for localhost only
    o.login_with(&add, &[], "cs3cret\n")
        .assert_error(2, "invalid_connection");
    o.login_with(
        &[
            "connection",
            "add",
            "x",
            "--url",
            "http://example.com",
            "--client-id",
            "c",
        ],
        &[],
        "",
    )
    .assert_error(2, "invalid_connection");
}

#[test]
fn oauth_a_missing_or_wrong_client_secret_is_named_as_such() {
    let o = OStand::new(&[]);
    let v = o.secret_var();
    for bad in ["", "wr0ng-s3cret"] {
        let l = o.login(&[(&v, bad)]);
        assert_eq!(l.code, 3, "{}", l.stderr);
        assert!(l.stderr.contains("--store-secret"), "{}", l.stderr);
        assert!(l.stderr.contains("non-confidential"), "{}", l.stderr);
        assert!(
            l.stderr
                .contains("browser page: <html><body><h3>redmine_tui: login failed"),
            "{}",
            l.stderr
        );
        assert!(!l.stderr.contains("wr0ng-s3cret"));
    }
}

#[test]
fn oauth_a_non_confidential_application_logs_in_with_a_pasted_code_and_no_secret() {
    let o = OStand::new(&[("MOCK_PUBLIC_CLIENT", "1")]);
    let mut child = Command::new(BIN)
        .args(["--profile", "operator", "--format", "json"])
        .args(["auth", "login", "--oob", "--no-browser"])
        .env_remove("REDMINE_TUI_PROFILE")
        .env("REDMINE_TUI_CONFIG_DIR", &o.s.dir)
        .env("REDMINE_TUI_SECRET_FILE", o.s.dir.join("secrets.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.starts_with("Authorize at: ") {
        line.clear();
        assert!(err.read_line(&mut line).unwrap() > 0, "no URL printed");
    }
    let url = line.trim().trim_start_matches("Authorize at: ");
    let page: Value = ureq::get(url).call().unwrap().into_json().unwrap();
    let code = page["code"].as_str().unwrap();
    std::io::Write::write_all(
        &mut child.stdin.take().unwrap(),
        format!("{code}\n").as_bytes(),
    )
    .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(o.keyring("tokens").is_some());
    assert!(!o.config().contains("oob = true"), "used once");
}

#[test]
fn secrets_file_setting_keeps_them_next_to_the_config_readable_by_the_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::unstored(&[("k3y", "")]);
    let f = s.dir.join("config.toml");
    let t = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, format!("secrets = \"file\"\n{t}")).unwrap();
    let run = |args: &[&str], input: &str| {
        let mut c = Command::new(BIN)
            .args(args)
            .env("REDMINE_TUI_CONFIG_DIR", &s.dir)
            .env_remove("REDMINE_TUI_SECRET_FILE")
            .env_remove("REDMINE_TUI_PROFILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        c.wait_with_output().unwrap()
    };
    assert!(
        run(&["--store-secret", &s.conns[0], "api_key"], "k3y")
            .status
            .success()
    );
    let mode = std::fs::metadata(s.dir.join("secrets.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let me = run(&["user", "me", "--format", "json"], "");
    assert!(String::from_utf8_lossy(&me.stdout).contains("\"mock\""));
    // the setting survives a save of the config
    assert!(
        run(
            &["--profile", "operator", "connection", "use", &s.conns[0]],
            ""
        )
        .status
        .success()
    );
    assert!(
        std::fs::read_to_string(&f)
            .unwrap()
            .contains("secrets = \"file\"")
    );
}
