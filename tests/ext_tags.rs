//! Tags extension executable (extensions/tags/tags) end to end: the real binary, the mock Redmine and the extension
//! registered by an operator. Secrets go through `--store-secret` into a per-test file store, never the OS keychain.
#![cfg(target_os = "macos")]

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);
const BIN: &str = env!("CARGO_BIN_EXE_redmine_tui");
const EXT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/extensions/tags/tags");

struct Stand {
    dir: PathBuf,
    mock: Child,
    port: u16,
}

impl Stand {
    fn new() -> Stand {
        let id = format!(
            "ext-tags-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        );
        let dir = std::env::temp_dir().join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/stand/mock_redmine.py");
        let mut mock = Command::new("python3")
            .arg("-I")
            .arg(script)
            .env("MOCK_API_KEY", "k3y")
            .env("MOCK_LABEL", "")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(mock.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port: u16 = line.trim().strip_prefix("PORT=").unwrap().parse().unwrap();
        std::fs::write(
            dir.join("config.toml"),
            format!(
                "active = \"{id}\"\npage_size = 25\n[[connection]]\nname = \"{id}\"\nurl = \"http://127.0.0.1:{port}\"\nauth = \"apikey\"\nallow_http = true\n"
            ),
        )
        .unwrap();
        let s = Stand { dir, mock, port };
        let mut c = Command::new(BIN)
            .args(["--store-secret", &id, "api_key"])
            .env("HERDR_PLUGIN_CONFIG_DIR", &s.dir)
            .env("HERDR_REDMINE_SECRET_FILE", s.dir.join("secrets.json"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(b"k3y").unwrap();
        assert!(c.wait().unwrap().success());
        let o = s.run(&["--profile", "operator", "ext", "register", "tags", EXT]);
        assert_eq!(o.0, 0, "{}", o.2);
        s
    }
    /// (exit code, stdout, stderr)
    fn run(&self, args: &[&str]) -> (i32, String, String) {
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
        (
            o.status.code().unwrap(),
            String::from_utf8(o.stdout).unwrap(),
            String::from_utf8(o.stderr).unwrap(),
        )
    }
    fn tags(&self, profile: &str, cmd: &str, args: &str) -> (i32, Value, String) {
        let o = self.run(&[
            "--profile",
            profile,
            "ext",
            "run",
            cmd,
            "--args",
            args,
            "--format",
            "json",
        ]);
        let j = serde_json::from_str(&o.1).unwrap_or(Value::Null);
        (o.0, j, o.2)
    }
    fn writes(&self) -> Vec<(String, String)> {
        let j: Value = ureq::get(&format!("http://127.0.0.1:{}/__log", self.port))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        j["writes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| (w[0].as_str().unwrap().into(), w[1].as_str().unwrap().into()))
            .collect()
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = self.mock.kill();
        let _ = self.mock.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn tags_commands_are_declared_with_the_right_access() {
    let s = Stand::new();
    let o = s.run(&[
        "commands",
        "--resource",
        "tags",
        "--limit",
        "50",
        "--format",
        "json",
    ]);
    assert_eq!(o.0, 0, "{}", o.2);
    let j: Value = serde_json::from_str(&o.1).unwrap();
    let rows = j["data"].as_array().unwrap();
    let get = |n: &str| {
        rows.iter()
            .find(|r| r["name"] == n)
            .unwrap_or_else(|| panic!("{n}: {rows:?}"))
    };
    for n in ["tags.list", "tags.get"] {
        assert_eq!(get(n)["permission"], "tags.read", "{n}");
    }
    for n in ["tags.create", "tags.rename", "tags.delete", "tags.merge"] {
        assert_eq!(get(n)["permission"], "tags.write", "{n}");
    }
    assert_eq!(get("tags.delete")["destructive"], true);
    assert_eq!(get("tags.list")["destructive"], false);
}

#[test]
fn tags_reads_go_through_the_host_for_every_profile() {
    let s = Stand::new();
    let (code, j, err) = s.tags("readonly", "tags.list", r#"{"kind":"issue","limit":2}"#);
    assert_eq!(code, 0, "{err}");
    let r = &j["data"]["result"];
    assert_eq!(r["total_count"], 3);
    assert_eq!(r["tags"].as_array().unwrap().len(), 2);
    assert_eq!(r["tags"][0]["name"], "backend");
    let (code, j, err) = s.tags("readonly", "tags.get", r#"{"id":2}"#);
    assert_eq!(code, 0, "{err}");
    assert_eq!(j["data"]["result"]["tag"]["name"], "front");
    let (code, j, _) = s.tags("readonly", "tags.get", r#"{"id":99}"#);
    assert_eq!(code, 14, "a missing tag is the extension's error: {j}");
    assert!(s.writes().is_empty());
}

#[test]
fn tags_writes_need_operator_and_a_dry_run_changes_nothing() {
    let s = Stand::new();
    for profile in ["readonly", "developer"] {
        let (code, _, _) = s.tags(profile, "tags.create", r#"{"name":"new"}"#);
        assert_ne!(code, 0, "{profile} may not write");
    }
    let o = s.run(&[
        "--profile",
        "operator",
        "--dry-run",
        "ext",
        "run",
        "tags.delete",
        "--args",
        r#"{"id":1}"#,
    ]);
    assert_eq!(o.0, 0, "{}", o.2);
    assert!(s.writes().is_empty(), "{:?}", s.writes());
}

#[test]
fn tags_create_rename_merge_delete_reread_the_server_copy() {
    let s = Stand::new();
    let (code, j, err) = s.tags(
        "operator",
        "tags.create",
        r##"{"name":" urgent ","color":"#ff0000"}"##,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(j["data"]["result"]["tag"]["name"], "urgent");
    let id = j["data"]["result"]["tag"]["id"].as_i64().unwrap();
    let (code, j, err) = s.tags(
        "operator",
        "tags.rename",
        &format!(r#"{{"id":{id},"name":"hot"}}"#),
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(j["data"]["result"]["tag"]["name"], "hot");
    assert_eq!(j["data"]["result"]["tag"]["color"], "#ff0000");
    let (code, j, err) = s.tags(
        "operator",
        "tags.merge",
        r#"{"ids":"2,3","name":"frontend"}"#,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(j["data"]["result"]["tag"]["id"], 3);
    assert_eq!(j["data"]["result"]["tag"]["count"], 3);
    let (code, j, _) = s.tags("readonly", "tags.get", r#"{"id":2}"#);
    assert_eq!(code, 14, "the merged tag is gone: {j}");
    let (code, j, err) = s.tags("operator", "tags.delete", &format!(r#"{{"id":{id}}}"#));
    assert_eq!(code, 0, "{err}");
    assert_eq!(j["data"]["result"]["deleted"]["name"], "hot");
    let w = s.writes();
    for (m, p) in [
        ("POST", "/tags.json"),
        ("PUT", &format!("/tags/{id}.json")),
        ("POST", "/tags/merge.json"),
        ("DELETE", &format!("/tags/{id}.json")),
    ] {
        assert!(w.iter().any(|x| x.0 == m && x.1 == p), "{m} {p} in {w:?}");
    }
}

#[test]
fn tags_bad_arguments_are_refused_by_the_extension_before_any_write() {
    let s = Stand::new();
    for (cmd, args) in [
        ("tags.create", r#"{"name":"  "}"#),
        ("tags.rename", r#"{"id":1}"#),
        ("tags.merge", r#"{"ids":"","name":"x"}"#),
        ("tags.delete", r#"{"id":"1"}"#),
    ] {
        let (code, j, _) = s.tags("operator", cmd, args);
        assert_ne!(code, 0, "{cmd} {args}: {j}");
    }
    assert!(s.writes().is_empty(), "{:?}", s.writes());
}
