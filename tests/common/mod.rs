//! Shared harness of tests/ext_*.rs: the real binary against the mock Redmine with one extension registered by an
//! operator. Secrets go through `--store-secret` into a per-test file store, never the OS keychain.
#![allow(dead_code)]

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);
pub const BIN: &str = env!("CARGO_BIN_EXE_redmine_tui");

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {} / {}",
                self.stdout, self.stderr
            )
        })
    }
    /// The extension's result; asserts success.
    pub fn result(&self) -> Value {
        assert_eq!(self.code, 0, "{}", self.stderr);
        self.json()["data"]["result"].clone()
    }
    /// The extension's own error code (exit 14); null when the host refused first.
    pub fn ext_code(&self) -> Value {
        serde_json::from_str::<Value>(&self.stderr)
            .unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {}", self.stderr))["error"]
            ["details"]["extension_code"]
            .clone()
    }
}

/// A throwaway config dir, one Connection to its own mock Server, the extension registered under `name`.
pub struct Stand {
    dir: PathBuf,
    mock: Child,
    port: u16,
}

impl Stand {
    pub fn new(name: &str, ext_path: &str) -> Stand {
        Stand::new_env(name, ext_path, &[])
    }

    /// Like `new`, with extra environment variables for the mock Server (`MOCK_NO_TAGS=1`, ...).
    pub fn new_env(name: &str, ext_path: &str, env: &[(&str, &str)]) -> Stand {
        let id = format!(
            "ext-{name}-{}-{}",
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
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3 starts the mock");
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
            .env("REDMINE_TUI_CONFIG_DIR", &s.dir)
            .env("REDMINE_TUI_SECRET_FILE", s.dir.join("secrets.json"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(b"k3y").unwrap();
        assert!(c.wait().unwrap().success());
        let o = s.run(&["--profile", "operator", "ext", "register", name, ext_path]);
        assert_eq!(o.code, 0, "{}", o.stderr);
        s
    }

    pub fn run(&self, args: &[&str]) -> Out {
        let o = Command::new(BIN)
            .args(args)
            .env_remove("REDMINE_TUI_PROFILE")
            .env_remove("REDMINE_URL")
            .env_remove("REDMINE_API_KEY")
            .env("REDMINE_TUI_CONFIG_DIR", &self.dir)
            .env("REDMINE_TUI_SECRET_FILE", self.dir.join("secrets.json"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        Out {
            code: o.status.code().unwrap(),
            stdout: String::from_utf8(o.stdout).unwrap(),
            stderr: String::from_utf8(o.stderr).unwrap(),
        }
    }

    /// `ext run` under `profile`.
    pub fn ext(&self, profile: &str, cmd: &str, args: Value) -> Out {
        let a = args.to_string();
        self.run(&[
            "--profile",
            profile,
            "ext",
            "run",
            cmd,
            "--args",
            &a,
            "--format",
            "json",
        ])
    }

    /// `ext run --dry-run` as an operator.
    pub fn dry(&self, cmd: &str, args: Value) -> Out {
        let a = args.to_string();
        self.run(&[
            "--profile",
            "operator",
            "--dry-run",
            "ext",
            "run",
            cmd,
            "--args",
            &a,
            "--format",
            "json",
        ])
    }

    /// The declared commands of one extension namespace.
    pub fn declared(&self, resource: &str) -> Vec<Value> {
        let o = self.run(&[
            "commands",
            "--resource",
            resource,
            "--limit",
            "50",
            "--format",
            "json",
        ]);
        assert_eq!(o.code, 0, "{}", o.stderr);
        o.json()["data"].as_array().unwrap().clone()
    }

    fn mock_get(&self, path: &str) -> Value {
        ureq::get(&format!("http://127.0.0.1:{}{path}", self.port))
            .call()
            .unwrap()
            .into_json()
            .unwrap()
    }

    /// Write requests the Server saw: (method, path, body).
    pub fn writes(&self) -> Vec<(String, String, Value)> {
        self.mock_get("/__bodies")["writes"]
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

    /// Raw GET (path, query string) pairs the Server saw.
    pub fn gets(&self) -> Vec<(String, String)> {
        self.mock_get("/__raw")["gets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| (g[0].as_str().unwrap().into(), g[1].as_str().unwrap().into()))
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
