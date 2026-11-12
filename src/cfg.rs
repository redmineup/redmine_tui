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
    /// The application's redirect URI is `urn:ietf:wg:oauth:2.0:oob`: the code is pasted, no loopback port.
    #[serde(default)]
    pub oob: bool,
    /// Login starts from the Redmine application page (its Authorize button): nothing is opened, the loopback port takes
    /// the redirect, which carries no `state` and no PKCE challenge.
    #[serde(default)]
    pub passive: bool,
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
    /// The env-only Connection (`REDMINE_URL`), never saved: see ADR-0015.
    #[serde(skip)]
    pub env_conn: Option<Conn>,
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
        Cfg { active: String::new(), connections: vec![], recent_messages: d_recent(), context_budget: d_budget(), fixed_page_size: None, text_format: d_fmt(), split: d_split(), env_conn: None }
    }
}

/// Set by the standalone TUI: the `herdr` binary is not consulted for the config dir.
static STANDALONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_standalone() {
    STANDALONE.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Plugin config dir: `HERDR_PLUGIN_CONFIG_DIR`, else what `herdr plugin config-dir` says, else `~/.config/herdr-redmine`.
fn resolve_dir(env_dir: Option<&str>, herdr_lookup: impl FnOnce() -> Option<PathBuf>, home: Option<&str>) -> PathBuf {
    env_dir
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(herdr_lookup)
        .unwrap_or_else(|| PathBuf::from(home.unwrap_or_default()).join(".config/herdr-redmine"))
}

pub fn dir() -> PathBuf {
    let lookup = || {
        if STANDALONE.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let o = std::process::Command::new("herdr").args(["plugin", "config-dir", PLUGIN_ID]).output().ok()?;
        let s = String::from_utf8(o.stdout).ok()?;
        let s = s.trim();
        (o.status.success() && !s.is_empty()).then(|| PathBuf::from(s))
    };
    let d = resolve_dir(std::env::var("HERDR_PLUGIN_CONFIG_DIR").ok().as_deref(), lookup, std::env::var("HOME").ok().as_deref());
    let _ = std::fs::create_dir_all(&d);
    d
}


impl Cfg {
    pub fn load() -> Cfg {
        let mut c: Cfg = std::fs::read_to_string(dir().join("config.toml")).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default();
        c.env_conn = env_conn();
        c
    }
    pub fn save(&self) -> Result<(), String> {
        let s = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(dir().join("config.toml"), s).map_err(|e| e.to_string())
    }
    pub fn conn(&self, name: &str) -> Option<&Conn> {
        self.connections.iter().find(|c| c.name == name)
    }
}

/// Name of the Connection built from `REDMINE_URL`; the unsuffixed credential variables belong to it alone.
pub const ENV_CONN: &str = "env";

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// A Connection described by the environment alone: `REDMINE_URL`, and for OAuth `REDMINE_OAUTH_CLIENT_ID`
/// (+ `REDMINE_OAUTH_SCOPES`, `REDMINE_OAUTH_PORT`, `REDMINE_OAUTH_OOB=1` for an out-of-band redirect). Plain http still needs `REDMINE_ALLOW_HTTP=1` and a loopback host.
pub fn env_conn() -> Option<Conn> {
    let url = env_nonempty("REDMINE_URL")?;
    let client_id = env_nonempty("REDMINE_OAUTH_CLIENT_ID");
    Some(Conn {
        name: ENV_CONN.into(),
        url,
        auth: if client_id.is_some() { "oauth" } else { "apikey" }.into(),
        scopes: env_nonempty("REDMINE_OAUTH_SCOPES").unwrap_or_else(|| "view_issues edit_issues add_issue_notes".into()),
        port: env_nonempty("REDMINE_OAUTH_PORT").and_then(|p| p.parse().ok()).unwrap_or(0),
        client_id: client_id.unwrap_or_default(),
        allow_http: env_nonempty("REDMINE_ALLOW_HTTP").as_deref() == Some("1"),
        oob: env_nonempty("REDMINE_OAUTH_OOB").as_deref() == Some("1"),
        passive: env_nonempty("REDMINE_OAUTH_PASSIVE").as_deref() == Some("1"),
    })
}

/// The variables that supply `kind` for `conn`: `REDMINE_API_KEY_<CONN>` and so on; the env-only Connection also
/// reads the unsuffixed name. The suffix is the Connection name upper-cased with every other character as `_`.
pub fn env_vars(conn: &str, kind: &str) -> Vec<String> {
    let base = match kind {
        "api_key" => "REDMINE_API_KEY",
        "client_secret" => "REDMINE_OAUTH_CLIENT_SECRET",
        _ => "REDMINE_OAUTH_TOKENS",
    };
    let suffix: String = conn.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    let mut v = vec![format!("{base}_{suffix}")];
    if conn == ENV_CONN {
        v.push(base.to_string());
    }
    v
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// The name of the variable (never its value).
    Env(String),
    Keyring,
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Source::Env(_) => "env",
            Source::Keyring => "keyring",
        }
    }
}

/// Environment first, then the stored secret; a non-empty variable is final (the store is not consulted, no fallback).
pub fn credential(conn: &str, kind: &str) -> Option<(String, Source)> {
    resolve(conn, kind, env_nonempty, || secret_get(conn, kind))
}

/// `credential` with the two sources passed in, so the precedence can be tested without touching either.
fn resolve(conn: &str, kind: &str, env: impl Fn(&str) -> Option<String>, stored: impl FnOnce() -> Option<String>) -> Option<(String, Source)> {
    for name in env_vars(conn, kind) {
        if let Some(v) = env(&name) {
            return Some((v, Source::Env(name)));
        }
    }
    stored().map(|v| (v, Source::Keyring))
}

/// Opt-in file store for hosts without an OS keyring (containers, CI, the test stands): `HERDR_REDMINE_SECRET_FILE=<path>`
/// replaces the keyring for every stored secret (`--store-secret`, `auth login`, the TUI). A JSON map, created 0600; the OS
/// keyring is not touched while it is set. See ADR-0015.
fn store_path() -> Option<PathBuf> {
    env_nonempty("HERDR_REDMINE_SECRET_FILE").map(PathBuf::from)
}

fn file_load(path: &std::path::Path) -> std::collections::BTreeMap<String, String> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn file_save(path: &std::path::Path, m: &std::collections::BTreeMap<String, String>) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp).map_err(|e| format!("secret file: {e}"))?;
    f.write_all(serde_json::to_string(m).unwrap_or_default().as_bytes()).map_err(|e| format!("secret file: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("secret file: {e}"))
}

// Credentials live in the OS store, one entry per connection and kind (api_key, client_secret, tokens).
fn entry(conn: &str, kind: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new("herdr-redmine", &format!("{conn}:{kind}")).map_err(|e| e.to_string())
}
pub fn secret_get(conn: &str, kind: &str) -> Option<String> {
    if let Some(p) = store_path() {
        return file_load(&p).get(&format!("{conn}:{kind}")).cloned();
    }
    entry(conn, kind).ok()?.get_password().ok()
}
pub fn secret_set(conn: &str, kind: &str, v: &str) -> Result<(), String> {
    if let Some(p) = store_path() {
        let mut m = file_load(&p);
        m.insert(format!("{conn}:{kind}"), v.to_string());
        return file_save(&p, &m);
    }
    entry(conn, kind)?.set_password(v).map_err(|e| e.to_string())
}
pub fn secret_del(conn: &str, kind: &str) {
    if let Some(p) = store_path() {
        let mut m = file_load(&p);
        if m.remove(&format!("{conn}:{kind}")).is_some() {
            let _ = file_save(&p, &m);
        }
        return;
    }
    if let Ok(e) = entry(conn, kind) {
        let _ = e.delete_credential();
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub const OOB_REDIRECT: &str = "urn:ietf:wg:oauth:2.0:oob";

pub fn redirect_uri(c: &Conn) -> String {
    if c.oob {
        return OOB_REDIRECT.into();
    }
    format!("http://127.0.0.1:{}/callback", if c.port == 0 { 53682 } else { c.port })
}

#[cfg(test)]
mod tests {
    use super::{Source, file_load, file_save, resolve, resolve_dir};
    use std::path::PathBuf;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |n| pairs.iter().find(|(k, _)| *k == n).map(|(_, v)| v.to_string())
    }

    #[test]
    fn a_variable_wins_and_the_store_is_not_even_asked() {
        let got = resolve("work", "api_key", env(&[("REDMINE_API_KEY_WORK", "from-env")]), || panic!("store consulted"));
        assert_eq!(got, Some(("from-env".into(), Source::Env("REDMINE_API_KEY_WORK".into()))));
    }

    #[test]
    fn without_a_variable_the_stored_secret_is_used() {
        let got = resolve("work", "api_key", env(&[]), || Some("stored".into()));
        assert_eq!(got, Some(("stored".into(), Source::Keyring)));
        assert_eq!(resolve("work", "api_key", env(&[]), || None), None);
    }

    #[test]
    fn a_variable_of_another_connection_or_the_unsuffixed_one_is_ignored_for_a_saved_connection() {
        let vars = [("REDMINE_API_KEY_OTHER", "x"), ("REDMINE_API_KEY", "y"), ("REDMINE_API_KEY_WORK_2", "z")];
        assert_eq!(resolve("work", "api_key", env(&vars), || None), None);
        // the env-only Connection alone reads the unsuffixed variable
        let got = resolve("env", "api_key", env(&vars), || None);
        assert_eq!(got, Some(("y".into(), Source::Env("REDMINE_API_KEY".into()))));
    }

    #[test]
    fn variable_names_are_per_kind_and_upper_cased_with_other_characters_as_underscore() {
        assert_eq!(super::env_vars("my-conn.1", "api_key"), ["REDMINE_API_KEY_MY_CONN_1"]);
        assert_eq!(super::env_vars("c", "client_secret"), ["REDMINE_OAUTH_CLIENT_SECRET_C"]);
        assert_eq!(super::env_vars("c", "tokens"), ["REDMINE_OAUTH_TOKENS_C"]);
    }

    #[test]
    fn the_secret_file_round_trips_and_is_private() {
        let d = std::env::temp_dir().join(format!("secret-file-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("s.json");
        assert!(file_load(&f).is_empty());
        let mut m = file_load(&f);
        m.insert("c:api_key".into(), "k".into());
        file_save(&f, &m).unwrap();
        assert_eq!(file_load(&f).get("c:api_key").map(String::as_str), Some("k"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn env_dir_wins_and_nothing_else_is_asked() {
        let d = resolve_dir(Some("/cfg"), || panic!("no lookup"), Some("/home/u"));
        assert_eq!(d, PathBuf::from("/cfg"));
    }

    #[test]
    fn herdr_lookup_is_used_when_the_env_is_missing() {
        let d = resolve_dir(None, || Some(PathBuf::from("/from/herdr")), Some("/home/u"));
        assert_eq!(d, PathBuf::from("/from/herdr"));
    }

    #[test]
    fn without_env_and_lookup_the_default_is_under_home_config() {
        let d = resolve_dir(Some(""), || None, Some("/home/u"));
        assert_eq!(d, PathBuf::from("/home/u/.config/herdr-redmine"));
    }
}
