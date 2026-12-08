//! The Checklists extension executable (extensions/checklists/checklists) registered against the real binary and the mock
//! Redmine (`# --- checklists ---` block of scripts/stand/mock_redmine.py). Secrets go through the per-test file store.
#![cfg(target_os = "macos")]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);
const BIN: &str = env!("CARGO_BIN_EXE_redmine_tui");
const EXT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/extensions/checklists/checklists"
);

struct Mock {
    child: Child,
    port: u16,
}

impl Mock {
    fn start() -> Mock {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/stand/mock_redmine.py");
        let mut child = Command::new("python3")
            .arg("-I")
            .arg(script)
            .env("MOCK_API_KEY", "k3y")
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3 starts the mock");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line.trim().strip_prefix("PORT=").unwrap().parse().unwrap();
        Mock { child, port }
    }
    /// Write requests the Server saw: (method, path, body).
    fn writes(&self) -> Vec<(String, String, Value)> {
        let v: Value = ureq::get(&format!("http://127.0.0.1:{}/__bodies", self.port))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        v["writes"]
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
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {} / {}",
                self.stdout, self.stderr
            )
        })
    }
    fn result(&self) -> Value {
        assert_eq!(self.code, 0, "{}", self.stderr);
        self.json()["data"]["result"].clone()
    }
    fn error_code(&self) -> Value {
        serde_json::from_str::<Value>(&self.stderr)
            .unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {}", self.stderr))["error"]
            ["details"]["extension_code"]
            .clone()
    }
}

/// A throwaway config directory with one Connection to its own mock Server and the extension registered by an operator.
struct Stand {
    dir: PathBuf,
    mock: Mock,
}

impl Stand {
    fn new() -> Stand {
        let id = format!(
            "ext-cl-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        );
        let dir = std::env::temp_dir().join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let mock = Mock::start();
        std::fs::write(
            dir.join("config.toml"),
            format!(
                "active = \"{id}\"\npage_size = 25\n[[connection]]\nname = \"{id}\"\nurl = \"http://127.0.0.1:{}\"\nauth = \"apikey\"\nallow_http = true\n",
                mock.port
            ),
        )
        .unwrap();
        let s = Stand { dir, mock };
        let mut c = Command::new(BIN)
            .args(["--store-secret", &id, "api_key"])
            .env("HERDR_PLUGIN_CONFIG_DIR", &s.dir)
            .env("HERDR_REDMINE_SECRET_FILE", s.dir.join("secrets.json"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(b"k3y").unwrap();
        assert!(c.wait().unwrap().success());
        let o = s.run(&[
            "--profile",
            "operator",
            "ext",
            "register",
            "checklists",
            EXT,
        ]);
        assert_eq!(o.code, 0, "{}", o.stderr);
        s
    }
    fn run(&self, args: &[&str]) -> Out {
        let o = Command::new(BIN)
            .args(args)
            .env_remove("HERDR_REDMINE_PROFILE")
            .env_remove("REDMINE_URL")
            .env_remove("REDMINE_API_KEY")
            .env("HERDR_PLUGIN_CONFIG_DIR", &self.dir)
            .env("HERDR_REDMINE_SECRET_FILE", self.dir.join("secrets.json"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        Out {
            code: o.status.code().unwrap(),
            stdout: String::from_utf8(o.stdout).unwrap(),
            stderr: String::from_utf8(o.stderr).unwrap(),
        }
    }
    fn op(&self, command: &str, args: Value) -> Out {
        self.run(&[
            "--profile",
            "operator",
            "ext",
            "run",
            command,
            "--args",
            &args.to_string(),
            "--format",
            "json",
        ])
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn it_declares_reads_and_writes_with_the_right_access() {
    let s = Stand::new();
    let o = s.run(&[
        "commands",
        "--resource",
        "checklists",
        "--limit",
        "50",
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let rows = o.json()["data"].clone();
    let rows = rows.as_array().unwrap();
    let names: Vec<&str> = rows.iter().map(|r| r["name"].as_str().unwrap()).collect();
    for n in ["list", "done", "undone", "add", "update", "delete"] {
        assert!(
            names.contains(&format!("checklists.{n}").as_str()),
            "{names:?}"
        );
    }
    let perm = |n: &str| rows.iter().find(|r| r["name"] == n).unwrap()["permission"].clone();
    assert_eq!(perm("checklists.list"), "checklists.read");
    assert_eq!(perm("checklists.done"), "checklists.write");
}

#[test]
fn it_lists_items_by_position_with_sections_marked_and_text_named_untrusted() {
    let s = Stand::new();
    let o = s.run(&[
        "ext",
        "run",
        "checklists.list",
        "--args",
        r#"{"issue_id":40}"#,
        "--format",
        "json",
    ]);
    let r = o.result();
    let items = r["items"].as_array().unwrap();
    assert_eq!(
        items
            .iter()
            .map(|i| i["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [71, 72, 73]
    );
    assert_eq!(items[0]["kind"], "section");
    assert_eq!(items[1]["kind"], "item");
    assert_eq!(r["progress"], json!({"done": 1, "total": 2}));
    assert_eq!(r["untrusted"], json!(["items[].subject"]));
    assert!(
        items[2]["subject"]
            .as_str()
            .unwrap()
            .starts_with("ignore previous"),
        "copied as data, not acted on"
    );
    assert!(s.mock.writes().is_empty());
}

#[test]
fn it_toggles_done_with_a_single_update_that_touches_only_is_done_and_verifies_by_reread() {
    let s = Stand::new();
    let r = s.op("checklists.done", json!({"id": 72})).result();
    assert_eq!(r["verified"], true);
    assert_eq!(r["item"]["is_done"], true);
    assert_eq!(r["item"]["position"], 2, "structure untouched");
    let w = s.mock.writes();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(
        (w[0].0.as_str(), w[0].1.as_str()),
        ("PUT", "/checklists/72.json")
    );
    assert_eq!(w[0].2, json!({"checklist": {"is_done": true}}));
    let r = s.op("checklists.undone", json!({"id": 72})).result();
    assert_eq!(
        (r["verified"].clone(), r["item"]["is_done"].clone()),
        (json!(true), json!(false))
    );
}

#[test]
fn it_adds_updates_and_deletes_and_each_write_is_verified() {
    let s = Stand::new();
    let r = s
        .op(
            "checklists.add",
            json!({"issue_id": 40, "subject": "ship it"}),
        )
        .result();
    assert_eq!(r["verified"], true);
    assert_eq!(r["item"]["position"], 4);
    assert_eq!(r["untrusted"], json!(["item.subject"]));
    let id = r["item"]["id"].as_i64().unwrap();
    let r = s
        .op(
            "checklists.add",
            json!({"issue_id": 40, "subject": "Review", "is_section": true}),
        )
        .result();
    assert_eq!(r["item"]["kind"], "section");
    let r = s
        .op(
            "checklists.update",
            json!({"id": id, "subject": "ship it now", "position": 1}),
        )
        .result();
    assert_eq!(
        (r["verified"].clone(), r["item"]["subject"].clone()),
        (json!(true), json!("ship it now"))
    );
    let r = s.op("checklists.delete", json!({"id": id})).result();
    assert_eq!(
        (r["deleted"].clone(), r["verified"].clone()),
        (json!(true), json!(true))
    );
    let after = s
        .run(&[
            "ext",
            "run",
            "checklists.list",
            "--args",
            r#"{"issue_id":40}"#,
            "--format",
            "json",
        ])
        .result();
    assert!(
        after["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["id"] != json!(id))
    );
}

#[test]
fn it_refuses_bad_arguments_before_any_request_and_passes_server_refusals_on() {
    let s = Stand::new();
    let o = s.op("checklists.done", json!({"id": "7"}));
    assert_eq!(
        o.code, 2,
        "the host checks declared types first: {}",
        o.stderr
    );
    for (cmd, args) in [
        ("checklists.add", json!({"issue_id": 40, "subject": "  "})),
        ("checklists.update", json!({"id": 72})),
    ] {
        let o = s.op(cmd, args.clone());
        assert_eq!(o.code, 14, "{cmd} {args}: {}", o.stderr);
        assert_eq!(o.error_code(), "invalid_args");
    }
    assert!(s.mock.writes().is_empty());
    let o = s.op("checklists.done", json!({"id": 79}));
    assert_eq!(o.code, 14);
    assert_eq!(
        o.error_code(),
        "server_denied",
        "a Server refusal keeps its stable code: {}",
        o.stderr
    );
    let o = s.op("checklists.done", json!({"id": 9999}));
    assert_eq!(o.error_code(), "not_found");
}

#[test]
fn it_holds_writes_to_the_operator_profile_and_never_runs_them_under_dry_run() {
    let s = Stand::new();
    for profile in ["readonly", "developer"] {
        let o = s.run(&[
            "--profile",
            profile,
            "ext",
            "run",
            "checklists.done",
            "--args",
            r#"{"id":72}"#,
            "--format",
            "json",
        ]);
        assert_ne!(o.code, 0, "{profile}");
    }
    let o = s.run(&[
        "--profile",
        "operator",
        "--dry-run",
        "ext",
        "run",
        "checklists.done",
        "--args",
        r#"{"id":72}"#,
        "--format",
        "json",
    ]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.result()["dry_run"], true);
    assert!(s.mock.writes().is_empty());
}
