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
    /// Empty: automatic (see `auth::fixed_scopes`).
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

#[derive(Serialize, Deserialize, Clone)]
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
    /// Board column widths set by dragging a border, keyed `connection/column value`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub board_widths: std::collections::BTreeMap<String, u16>,
    /// Where secrets are stored: `file` for `secrets.json` in the config dir, anything else the OS credential store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secrets: Option<String>,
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
        Cfg { active: String::new(), connections: vec![], recent_messages: d_recent(), context_budget: d_budget(), fixed_page_size: None, text_format: d_fmt(), split: d_split(), board_widths: Default::default(), secrets: None, env_conn: None }
    }
}

/// The one config dir for the TUI and the CLI, in every mode: `REDMINE_TUI_CONFIG_DIR`, else `~/.config/redmine-tui`.
/// Herdr is not consulted (it is only an optional host, ADR-0014).
fn resolve_dir(env_dir: Option<&str>, home: Option<&str>) -> PathBuf {
    env_dir.filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(home.unwrap_or_default()).join(".config/redmine-tui"))
}

pub fn dir() -> PathBuf {
    let d = resolve_dir(std::env::var("REDMINE_TUI_CONFIG_DIR").ok().as_deref(), std::env::var("HOME").ok().as_deref());
    let _ = std::fs::create_dir_all(&d);
    d
}


impl Cfg {
    pub fn load() -> Cfg {
        let mut c = Cfg::read().ok().flatten().unwrap_or_default();
        c.env_conn = env_conn();
        c
    }
    /// What config.toml holds now; None when there is no file.
    pub fn read() -> Result<Option<Cfg>, String> {
        match std::fs::read_to_string(dir().join("config.toml")) {
            Ok(s) => toml::from_str(&s).map(Some).map_err(|e| format!("config.toml is not valid, fix it first: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("config.toml: {e}")),
        }
    }
    /// Takes the Connections and the choice of secret store from the file, where another redmine_tui may have changed them since `load`. Call before
    /// changing one or saving, so that a long-running TUI or login does not undo it.
    pub fn sync(&mut self) -> Result<(), String> {
        if let Some(c) = Cfg::read()? {
            self.connections = c.connections;
            self.secrets = c.secrets;
        }
        Ok(())
    }
    /// Refuses to overwrite a file that does not parse: `load` read it as empty.
    pub fn save(&self) -> Result<(), String> {
        Cfg::read()?;
        let s = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(dir().join("config.toml"), s).map_err(|e| e.to_string())
    }
    pub fn conn(&self, name: &str) -> Option<&Conn> {
        self.connections.iter().find(|c| c.name == name)
    }
}

/// A new Connection with a checked name and address, not saved yet. Shared by the TUI form and `connection add`.
pub fn new_conn(cfg: &Cfg, name: &str, url: &str) -> Result<Conn, String> {
    let (name, url) = (name.trim(), url.trim().trim_end_matches('/'));
    if name.is_empty() || name.contains(':') || name.contains('/') {
        return Err("name required (no ':' or '/')".into());
    }
    if cfg.conn(name).is_some() {
        return Err("name already used".into());
    }
    let u = url::Url::parse(url).map_err(|e| format!("bad URL: {e}"))?;
    let local = matches!(u.host_str(), Some("localhost" | "127.0.0.1"));
    if u.scheme() != "https" && !(u.scheme() == "http" && local) {
        return Err("HTTPS required (http only for localhost)".into());
    }
    Ok(Conn { name: name.into(), url: url.into(), allow_http: u.scheme() == "http", ..Default::default() })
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
        scopes: env_nonempty("REDMINE_OAUTH_SCOPES").map(|s| crate::auth::parse_scopes(&s).unwrap_or(s)).unwrap_or_default(),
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

/// The file that replaces the OS credential store, when one is chosen: `REDMINE_TUI_SECRET_FILE=<path>` (hosts without a
/// keyring, CI, the test stands), else `secrets = "file"` in config.toml (`secrets.json` next to it). A JSON map, created
/// 0600; the OS store is not touched while it is set. See ADR-0015 and ADR-0018.
fn store_path() -> Option<PathBuf> {
    env_nonempty("REDMINE_TUI_SECRET_FILE").map(PathBuf::from).or_else(|| (Cfg::load().secrets.as_deref() == Some("file")).then(|| dir().join("secrets.json")))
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

/// The OS credential store, one entry per Connection and kind (api_key, client_secret, tokens).
#[cfg(not(target_os = "macos"))]
mod os_store {
    fn entry(service: &str, account: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(service, account).map_err(|e| e.to_string())
    }
    pub fn get(service: &str, account: &str) -> Option<String> {
        entry(service, account).ok()?.get_password().ok()
    }
    pub fn set(service: &str, account: &str, v: &str) -> Result<(), String> {
        entry(service, account)?.set_password(v).map_err(|e| e.to_string())
    }
    pub fn del(service: &str, account: &str) {
        if let Ok(e) = entry(service, account) {
            let _ = e.delete_credential();
        }
    }
}

/// The macOS keychain through Apple's `security` tool, as gh and glab do (ADR-0018). An entry belongs to the program that
/// made it, known by its signature; ours changes with every build, that of `security` does not.
#[cfg(target_os = "macos")]
mod os_store {
    use std::io::Write;
    use std::process::{Command, Stdio};

    const TOOL: &str = "/usr/bin/security";
    /// `security -i` reads lines of 4096 bytes and would take the rest of a longer one for the next command.
    const MAX_LINE: usize = 4000;

    pub fn get(service: &str, account: &str) -> Option<String> {
        let o = Command::new(TOOL).args(["find-generic-password", "-s", service, "-a", account, "-w"]).stdin(Stdio::null()).output().ok()?;
        let v = String::from_utf8(o.stdout).ok().filter(|_| o.status.success())?;
        Some(v.strip_suffix('\n').unwrap_or(&v).to_string())
    }

    pub fn set(service: &str, account: &str, v: &str) -> Result<(), String> {
        let line = add_command(service, account, v)?;
        // never `-U`: an update keeps the entry's list of trusted programs, and one made by an older build of ours would
        // ask for the keychain password at every read
        del(service, account);
        if run(&line)? { Ok(()) } else { Err("the macOS keychain refused to store it (is the login keychain unlocked?)".into()) }
    }

    pub fn del(service: &str, account: &str) {
        let _ = Command::new(TOOL).args(["delete-generic-password", "-s", service, "-a", account]).stdin(Stdio::null()).output();
    }

    /// The command goes to stdin, so the secret is never in argv. The tool's own messages may quote it: never shown.
    fn run(line: &str) -> Result<bool, String> {
        let err = |e: std::io::Error| format!("{TOOL}: {e}");
        let mut c = Command::new(TOOL).arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(err)?;
        c.stdin.take().expect("piped").write_all(line.as_bytes()).map_err(err)?;
        Ok(c.wait().map_err(err)?.success())
    }

    pub(super) fn add_command(service: &str, account: &str, v: &str) -> Result<String, String> {
        // a line break would start another command; other non-ASCII text is read back as hex
        if account.chars().any(char::is_control) || !v.chars().all(|c| c == ' ' || c.is_ascii_graphic()) {
            return Err("the secret or the Connection name has characters the macOS keychain tool cannot store".into());
        }
        let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let line = format!("add-generic-password -s {} -a {} -w {}\n", q(service), q(account), q(v));
        if line.len() > MAX_LINE { Err("too long for the macOS keychain; set secrets = \"file\" in config.toml".into()) } else { Ok(line) }
    }
}

const KEYRING_SERVICE: &str = "redmine-tui";
/// Service name before the rename; read as a fallback so stored secrets survive.
const LEGACY_KEYRING_SERVICE: &str = "herdr-redmine";
pub fn secret_get(conn: &str, kind: &str) -> Option<String> {
    let account = format!("{conn}:{kind}");
    if let Some(p) = store_path() {
        return file_load(&p).get(&account).cloned();
    }
    os_store::get(KEYRING_SERVICE, &account).or_else(|| os_store::get(LEGACY_KEYRING_SERVICE, &account))
}
pub fn secret_set(conn: &str, kind: &str, v: &str) -> Result<(), String> {
    let account = format!("{conn}:{kind}");
    if let Some(p) = store_path() {
        let mut m = file_load(&p);
        m.insert(account, v.to_string());
        return file_save(&p, &m);
    }
    os_store::set(KEYRING_SERVICE, &account, v)
}
pub fn secret_del(conn: &str, kind: &str) {
    let account = format!("{conn}:{kind}");
    if let Some(p) = store_path() {
        let mut m = file_load(&p);
        if m.remove(&account).is_some() {
            let _ = file_save(&p, &m);
        }
        return;
    }
    os_store::del(KEYRING_SERVICE, &account);
    os_store::del(LEGACY_KEYRING_SERVICE, &account);
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub const DEFAULT_PORT: u16 = 53682;
pub const OOB_REDIRECT: &str = "urn:ietf:wg:oauth:2.0:oob";

pub fn redirect_uri(c: &Conn) -> String {
    if c.oob {
        return OOB_REDIRECT.into();
    }
    format!("http://127.0.0.1:{}/callback", if c.port == 0 { DEFAULT_PORT } else { c.port })
}

#[cfg(test)]
mod tests {
    use super::{Source, file_load, file_save, resolve, resolve_dir};
    use std::path::PathBuf;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |n| pairs.iter().find(|(k, _)| *k == n).map(|(_, v)| v.to_string())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_keychain_command_quotes_its_values_and_never_becomes_two() {
        use super::os_store::add_command;
        assert_eq!(add_command("s", "my \"c\":k", "a\\b\"c").unwrap(), "add-generic-password -s \"s\" -a \"my \\\"c\\\":k\" -w \"a\\\\b\\\"c\"\n");
        for (account, v) in [("a\nb", "v"), ("a", "v\ndelete-keychain"), ("a", "пароль"), ("a", &"x".repeat(4000))] {
            assert!(add_command("s", account, v).is_err());
        }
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
    fn env_dir_wins() {
        assert_eq!(resolve_dir(Some("/cfg"), Some("/home/u")), PathBuf::from("/cfg"));
    }

    #[test]
    fn without_env_the_default_is_under_home_config() {
        assert_eq!(resolve_dir(Some(""), Some("/home/u")), PathBuf::from("/home/u/.config/redmine-tui"));
        assert_eq!(resolve_dir(None, Some("/home/u")), PathBuf::from("/home/u/.config/redmine-tui"));
    }
}
