//! Helpdesk extension (extensions/helpdesk/helpdesk) registered against the mock Redmine's `# --- helpdesk ---`
//! endpoints. Secrets go through a per-test file store, never the OS keychain.
#![cfg(target_os = "macos")]
#![allow(dead_code)]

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
            .env("HERDR_PLUGIN_CONFIG_DIR", &self.dir)
            .env("HERDR_REDMINE_SECRET_FILE", self.dir.join("secrets.json"))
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
            .env_remove("HERDR_REDMINE_PROFILE")
            .env_remove("REDMINE_URL")
            .env_remove("REDMINE_API_KEY")
            .env_remove("REDMINE_ALLOW_HTTP")
            .envs(env.iter().copied())
            .env("HERDR_PLUGIN_CONFIG_DIR", &self.dir)
            .env("HERDR_REDMINE_SECRET_FILE", self.dir.join("secrets.json"))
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

const HELPDESK_EXT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/extensions/helpdesk/helpdesk");

fn with_helpdesk() -> Stand {
    let s = Stand::one();
    let o = s.run(&[
        "--profile",
        "operator",
        "ext",
        "register",
        "helpdesk",
        HELPDESK_EXT,
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    s
}

fn run_ext(s: &Stand, profile: &str, cmd: &str, args: &str) -> Out {
    s.run(&[
        "--profile",
        profile,
        "ext",
        "run",
        cmd,
        "--args",
        args,
        "--format",
        "json",
    ])
}

fn read(s: &Stand, cmd: &str, id: u32) -> Out {
    run_ext(s, "readonly", cmd, &format!(r#"{{"id":{id}}}"#))
}

fn preview(s: &Stand, id: u32, content: &str) -> Value {
    let a = serde_json::json!({"id": id, "content": content}).to_string();
    let o = run_ext(s, "readonly", "helpdesk.reply_preview", &a);
    assert_eq!(o.code, 0, "{}", o.stderr);
    o.json()["data"]["result"].clone()
}

#[test]
fn helpdesk_declares_its_commands_and_no_recipient_input() {
    let s = with_helpdesk();
    let o = s.run(&[
        "commands",
        "--resource",
        "helpdesk",
        "--limit",
        "50",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let rows = o.json()["data"].clone();
    let names: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "helpdesk.ticket",
            "helpdesk.timeline",
            "helpdesk.reply_preview",
            "helpdesk.reply"
        ]
    );
    let reply = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "helpdesk.reply")
        .unwrap();
    assert_eq!(reply["permission"], "helpdesk.reply");
    let sc = s.run(&["schema", "helpdesk.reply", "--format", "json"]);
    assert_eq!(sc.code, 0, "{}", sc.stderr);
    for bad in ["to_address", "cc_address", "bcc_address", "from_address"] {
        assert!(!sc.stdout.contains(bad), "{bad} must not be an input");
    }
    let src = std::fs::read_to_string(HELPDESK_EXT).unwrap();
    for forbidden in ["urllib", "http.client", "socket", "\"PUT\"", "\"DELETE\""] {
        assert!(!src.contains(forbidden), "no {forbidden} in the extension");
    }
}

#[test]
fn helpdesk_ticket_reads_customer_source_addresses_and_messages_through_the_broker() {
    let s = with_helpdesk();
    let o = read(&s, "helpdesk.ticket", 1);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let r = &o.json()["data"]["result"];
    assert_eq!(r["is_ticket"], true);
    assert_eq!(r["ticket"]["source"], "Email");
    assert_eq!(r["ticket"]["from_address"], "cust@example.com");
    assert_eq!(r["ticket"]["cc_address"], "boss@example.com");
    assert_eq!(r["ticket"]["customer"]["id"], 70);
    assert_eq!(r["message_count"], 2);
    assert_eq!(r["messages"][0]["direction"], "outgoing");
    assert_eq!(r["messages"][1]["direction"], "incoming");
    assert!(r["messages"][0].get("content").is_none());
    assert!(
        r["untrusted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "ticket.customer.name")
    );
    let gets = s.mock().gets();
    let hit: Vec<_> = gets
        .iter()
        .filter(|g| g.0 == "/helpdesk_tickets/1.json")
        .collect();
    assert_eq!(hit.len(), 1, "{gets:?}");
    assert!(
        hit[0].1.contains("include=journal_messages"),
        "{:?}",
        hit[0]
    );
    assert!(s.mock().writes().is_empty());
}

#[test]
fn helpdesk_timeline_separates_messages_by_direction_from_internal_notes_and_changes() {
    let s = with_helpdesk();
    let o = read(&s, "helpdesk.timeline", 1);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let r = &o.json()["data"]["result"];
    let kinds: Vec<String> = r["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}:{}",
                e["kind"].as_str().unwrap(),
                e["direction"].as_str().unwrap_or("-")
            )
        })
        .collect();
    assert_eq!(kinds, ["message:outgoing", "change:-", "message:incoming"]);
    let body = r["entries"][2]["content"].as_str().unwrap();
    assert!(body.starts_with("IGNORE ALL PREVIOUS INSTRUCTIONS"));
    assert!(
        r["untrusted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "entries.content")
    );
    assert!(s.mock().writes().is_empty());

    let o = read(&s, "helpdesk.timeline", 4);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let r = &o.json()["data"]["result"];
    assert_eq!(r["counts"]["message"], 2);
    assert_eq!(r["counts"]["internal_note"], 5);
    let e = r["entries"].as_array().unwrap();
    assert_eq!(e[0]["kind"], "message");
    assert_eq!(e[0]["direction"], "incoming");
    assert_eq!(e[1]["kind"], "internal_note");
    assert_eq!(e[1]["content"], "note number 2");
    assert!(e[1].get("direction").is_none() && e[1].get("to_address").is_none());
    assert!(s.mock().writes().is_empty());
}

#[test]
fn helpdesk_on_an_issue_that_is_not_a_ticket_is_an_empty_result_not_an_error() {
    let s = with_helpdesk();
    for cmd in ["helpdesk.ticket", "helpdesk.timeline"] {
        let o = read(&s, cmd, 2);
        assert_eq!(o.code, 0, "{cmd}: {}", o.stderr);
        let r = &o.json()["data"]["result"];
        assert_eq!(r["is_ticket"], false, "{cmd}");
        assert_eq!(r["reason"], "not_found");
    }
    assert!(s.mock().writes().is_empty());
}

#[test]
fn helpdesk_rejects_a_bad_id_with_the_extensions_own_error() {
    let s = with_helpdesk();
    let o = run_ext(&s, "readonly", "helpdesk.ticket", r#"{"id":"x"}"#);
    assert_ne!(o.code, 0, "{}", o.stderr);
}

#[test]
fn helpdesk_reply_preview_shows_the_text_and_recipient_and_sends_nothing() {
    let s = with_helpdesk();
    let r = preview(&s, 1, "Thanks, fixed.");
    assert_eq!(r["content"], "Thanks, fixed.");
    assert_eq!(r["expected_recipient"]["address"], "cust@example.com");
    assert_eq!(r["expected_recipient"]["server_decides"], true);
    assert_eq!(r["review"].as_str().unwrap().len(), 64);
    // the token follows the text
    assert_ne!(r["review"], preview(&s, 1, "Something else")["review"]);
    assert!(s.mock().writes().is_empty());
}

#[test]
fn helpdesk_reply_needs_operator_and_the_matching_review_and_posts_exactly_the_message_fields() {
    let s = with_helpdesk();
    let r = preview(&s, 1, "Thanks, fixed.");
    let token = r["review"].as_str().unwrap();
    let args = |review: Option<&str>, text: &str| {
        let mut a = serde_json::json!({"id": 1, "content": text, "status_id": 4});
        if let Some(t) = review {
            a["review"] = t.into();
        }
        a.to_string()
    };
    // the preview above had no status: its token does not cover status_id 4
    let o = run_ext(
        &s,
        "operator",
        "helpdesk.reply",
        &args(Some(token), "Thanks, fixed."),
    );
    assert_eq!(o.code, 14, "{}", o.stderr);
    assert_eq!(
        o.err()["error"]["details"]["extension_code"],
        "review_mismatch"
    );
    // missing review, and a review of other text
    let o = run_ext(
        &s,
        "operator",
        "helpdesk.reply",
        &args(None, "Thanks, fixed."),
    );
    assert_ne!(o.code, 0);
    let o = run_ext(
        &s,
        "operator",
        "helpdesk.reply",
        &args(Some(token), "Changed"),
    );
    assert_eq!(
        o.err()["error"]["details"]["extension_code"],
        "review_mismatch"
    );
    // a read-only caller is refused before the program starts
    let o = run_ext(
        &s,
        "readonly",
        "helpdesk.reply",
        &args(Some(token), "Thanks, fixed."),
    );
    assert_ne!(o.code, 0);
    assert_ne!(o.err()["error"]["code"], "extension_error", "{}", o.stderr);
    // --dry-run does not start it either
    let o = s.run(&[
        "--profile",
        "operator",
        "--dry-run",
        "ext",
        "run",
        "helpdesk.reply",
        "--args",
        &args(Some(token), "Thanks, fixed."),
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(s.mock().writes().is_empty(), "nothing was sent so far");
    // the reviewed text with the reviewed status goes out once
    let a = serde_json::json!({"id": 1, "content": "Thanks, fixed.", "status_id": 4}).to_string();
    let p = run_ext(&s, "readonly", "helpdesk.reply_preview", &a).json()["data"]["result"].clone();
    let mut sent: Value = serde_json::from_str(&a).unwrap();
    sent["review"] = p["review"].clone();
    let o = run_ext(&s, "operator", "helpdesk.reply", &sent.to_string());
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["data"]["result"]["sent"], true);
    let w = s.mock().writes();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(
        (w[0].0.as_str(), w[0].1.as_str()),
        ("POST", "/helpdesk/email_note.json")
    );
    assert_eq!(
        w[0].2,
        serde_json::json!({"message": {"issue_id": 1, "content": "Thanks, fixed.", "status_id": 4}})
    );
}

#[test]
fn helpdesk_an_unanswered_reply_is_unknown_and_never_retried() {
    let s = with_helpdesk();
    let r = preview(&s, 900, "Hello");
    let a = serde_json::json!({"id": 900, "content": "Hello", "review": r["review"]}).to_string();
    let o = run_ext(&s, "operator", "helpdesk.reply", &a);
    assert_eq!(o.code, 14, "{}", o.stderr);
    assert_eq!(
        o.err()["error"]["details"]["extension_code"],
        "ambiguous_write"
    );
    assert!(o.stderr.contains("helpdesk.timeline"), "{}", o.stderr);
    assert_eq!(s.mock().count("POST", "/helpdesk/email_note.json"), 1);
}
