use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const PLUGIN_ID: &str = "bkv.redmine";

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Conn {
    pub name: String,
    pub url: String,
    pub auth: String, // "oauth" | "apikey"
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub scopes: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub allow_http: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Cfg {
    #[serde(default)]
    pub active: String,
    #[serde(default, rename = "connection")]
    pub connections: Vec<Conn>,
    #[serde(default = "d_recent")]
    pub recent_messages: usize,
    #[serde(default = "d_budget")]
    pub context_budget: usize,
    /// Optional fixed page size; unset means as many rows as fit the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_page_size: Option<usize>,
    #[serde(default = "d_fmt")]
    pub text_format: String,
    /// Width of the issue list as a percentage of the body (dragged with the mouse).
    #[serde(default = "d_split")]
    pub split: u16,
}

fn d_split() -> u16 {
    42
}
fn d_fmt() -> String {
    "auto".into()
}


fn d_recent() -> usize {
    5
}
fn d_budget() -> usize {
    12000
}

impl Default for Cfg {
    fn default() -> Self {
        Cfg { active: String::new(), connections: vec![], recent_messages: d_recent(), context_budget: d_budget(), fixed_page_size: None, text_format: d_fmt(), split: d_split() }
    }
}

pub fn dir() -> PathBuf {
    let d = std::env::var("HERDR_PLUGIN_CONFIG_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let o = std::process::Command::new("herdr").args(["plugin", "config-dir", PLUGIN_ID]).output().ok()?;
            let s = String::from_utf8(o.stdout).ok()?;
            let s = s.trim();
            (o.status.success() && !s.is_empty()).then(|| PathBuf::from(s))
        })
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/herdr-redmine"));
    let _ = std::fs::create_dir_all(&d);
    d
}

impl Cfg {
    pub fn load() -> Cfg {
        std::fs::read_to_string(dir().join("config.toml")).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn save(&self) -> Result<(), String> {
        let s = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(dir().join("config.toml"), s).map_err(|e| e.to_string())
    }
    pub fn conn(&self, name: &str) -> Option<&Conn> {
        self.connections.iter().find(|c| c.name == name)
    }
}

// Credentials live in the OS store, one entry per connection and kind (api_key, client_secret, tokens).
fn entry(conn: &str, kind: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new("herdr-redmine", &format!("{conn}:{kind}")).map_err(|e| e.to_string())
}
pub fn secret_get(conn: &str, kind: &str) -> Option<String> {
    entry(conn, kind).ok()?.get_password().ok()
}
pub fn secret_set(conn: &str, kind: &str, v: &str) -> Result<(), String> {
    entry(conn, kind)?.set_password(v).map_err(|e| e.to_string())
}
pub fn secret_del(conn: &str, kind: &str) {
    if let Ok(e) = entry(conn, kind) {
        let _ = e.delete_credential();
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn redirect_uri(c: &Conn) -> String {
    format!("http://127.0.0.1:{}/callback", if c.port == 0 { 53682 } else { c.port })
}
