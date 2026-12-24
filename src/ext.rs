//! External extension executables (P1-6, ADR-0013): registered by absolute path, content-hashed, spoken to over a
//! versioned JSON-lines protocol, run with a scrubbed environment. Never auto-discovered, never given a Credential.
use crate::ops::{Error, REGISTRY, Request};
use crate::policy;
use crate::session::Ctx;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{BufRead, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

pub const PROTOCOL: u64 = 1;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const MAX_TIMEOUT_MS: u64 = 120_000;
const MAX_LINE: usize = 1 << 20;
const MAX_TOTAL: usize = 4 << 20;
const MANIFEST: &str = "extensions.json";
/// The only search path an extension sees: a fixed one, never the caller's.
const SAFE_PATH: &str = "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin";
const RESERVED: &[&str] = &[
    "ext",
    "extension",
    "extensions",
    "host",
    "redmine",
    "core",
    "meta",
];

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Input {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub description: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExtCommand {
    pub name: String,
    #[serde(default)]
    pub summary: String,
    pub permission: String,
    /// `read` or `write`: what the extension declares it does. The host maps it to a profile; it cannot verify it.
    pub access: String,
    #[serde(default)]
    pub destructive: bool,
    /// May ask the host for Redmine reads while it runs (`host.call`).
    #[serde(default)]
    pub broker_reads: bool,
    #[serde(default)]
    pub inputs: Vec<Input>,
    /// What an agent must know to use the command well (shown by `schema`); the extension's own help.
    #[serde(default)]
    pub caveats: Vec<String>,
}

/// One Redmine endpoint an extension declares it needs through `host.rest`, recorded at registration under the executable's
/// hash. The host knows no extension by name: what a program may reach is what it declared when the operator registered it
/// (the registration output lists it). `:id` is a decimal number, everything else in `path` is literal. `query` lists the
/// only parameter names that may be sent, `body` the only request-body leaves as dotted paths (`[]` for array items), so a
/// field the extension has no business setting cannot be smuggled through.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct RestRule {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub query: Vec<String>,
    #[serde(default)]
    pub body: Vec<String>,
}

/// A write command of the same extension that carries out a Move: it takes `{id, value}` (ADR-0016).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MoveDecl {
    pub command: String,
    /// Cards keep an order: a Board Move may then also carry `order`, the target column's ids as dropped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ordered: bool,
}

/// A read-only view the TUI draws (ADR-0016): `kind` is `board` or `series`, `command` a read command of the same
/// extension that is called with the selected Scope value. `move` (boards only) is the write command that moves an Issue
/// to another column.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Screen {
    pub name: String,
    pub title: String,
    pub command: String,
    pub kind: String,
    #[serde(default, rename = "move", skip_serializing_if = "Option::is_none")]
    pub mv: Option<MoveDecl>,
}

/// A named set of a Project's Issues the user picks in the Project context: `list_command` (read) answers
/// `[{value, label, hint?}]`, `filter` is the Server `f[]` filter that selects the Issues of one choice (ADR-0016).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Scope {
    pub name: String,
    pub title: String,
    pub list_command: String,
    pub filter: String,
    #[serde(default, rename = "move", skip_serializing_if = "Option::is_none")]
    pub mv: Option<MoveDecl>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Extension {
    pub name: String,
    pub path: String,
    pub sha256: String,
    #[serde(default)]
    pub version: String,
    pub timeout_ms: u64,
    pub commands: Vec<ExtCommand>,
    #[serde(default)]
    pub rest: Vec<RestRule>,
    #[serde(default)]
    pub screens: Vec<Screen>,
    #[serde(default)]
    pub scopes: Vec<Scope>,
}

#[derive(Serialize, Deserialize, Default)]
struct Manifest {
    #[serde(default)]
    extensions: Vec<Extension>,
}

fn err(code: &str, msg: &str) -> Error {
    Error::validation(code, msg)
}

fn ident(s: &str) -> bool {
    let mut c = s.chars();
    s.len() <= 32
        && c.next().is_some_and(|c| c.is_ascii_lowercase())
        && c.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn reserved(name: &str) -> bool {
    RESERVED.contains(&name)
        || REGISTRY.iter().any(|s| s.resource == name)
        || policy::KNOWN
            .iter()
            .any(|p| p.split('.').next() == Some(name))
}

fn check_name(name: &str) -> Result<(), Error> {
    if ident(name) && !reserved(name) {
        return Ok(());
    }
    let mut e = err(
        "invalid_extension_name",
        &format!(
            "'{name}' is not a valid extension name: lowercase letters, digits, '_' and '-', starting with a letter, at most 32, and not a core resource or permission name"
        ),
    );
    e.details = json!({"reserved": RESERVED});
    Err(e)
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(200).collect()
}

fn bad_decl(ext: &str, why: String) -> Error {
    err(
        "invalid_extension_declaration",
        &format!("extension '{ext}': {why}"),
    )
}

/// A declared command may only name itself and its permission inside the extension's own namespace.
fn validate_command(ext: &str, v: &Value) -> Result<ExtCommand, Error> {
    let mut c: ExtCommand = serde_json::from_value(v.clone())
        .map_err(|e| bad_decl(ext, format!("command declaration: {e}")))?;
    let op = c.name.strip_prefix(&format!("{ext}."));
    if !op.is_some_and(ident) {
        return Err(bad_decl(
            ext,
            format!("command '{}' must be '{ext}.<operation>'", c.name),
        ));
    }
    if !c
        .permission
        .strip_prefix(&format!("{ext}."))
        .is_some_and(ident)
    {
        return Err(bad_decl(
            ext,
            format!(
                "command '{}': permission '{}' must be '{ext}.<name>'",
                c.name, c.permission
            ),
        ));
    }
    if !["read", "write"].contains(&c.access.as_str()) {
        return Err(bad_decl(
            ext,
            format!("command '{}': access must be 'read' or 'write'", c.name),
        ));
    }
    if c.destructive && c.access != "write" {
        return Err(bad_decl(
            ext,
            format!("command '{}': only a write can be destructive", c.name),
        ));
    }
    for (i, inp) in c.inputs.iter().enumerate() {
        if !ident(&inp.name.replace('_', "-"))
            || !["string", "integer", "boolean"].contains(&inp.ty.as_str())
            || c.inputs[..i].iter().any(|o| o.name == inp.name)
        {
            return Err(bad_decl(
                ext,
                format!(
                    "command '{}': input '{}' needs a unique name and type string, integer or boolean",
                    c.name, inp.name
                ),
            ));
        }
    }
    c.summary = clean(&c.summary);
    c.caveats = c.caveats.iter().take(8).map(|x| clean(x)).collect();
    for inp in &mut c.inputs {
        inp.description = clean(&inp.description);
    }
    Ok(c)
}

/// Parameters and body fields that could change how Redmine reads the request, never allowed whatever an extension declares.
const FORBIDDEN_NAMES: &[&str] = &["key", "api_key", "_method", "format", "callback"];

fn validate_rest(ext: &str, v: &Value) -> Result<Vec<RestRule>, Error> {
    let list: Vec<RestRule> = match v {
        Value::Null => vec![],
        v => serde_json::from_value(v.clone())
            .map_err(|e| bad_decl(ext, format!("`rest` declaration: {e}")))?,
    };
    if list.len() > 64 {
        return Err(bad_decl(ext, "`rest` has more than 64 rules".into()));
    }
    let name_ok = |n: &str| {
        !n.is_empty()
            && n.len() <= 64
            && n.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_[].".contains(&c))
    };
    for r in &list {
        let path_ok = r.path.starts_with('/')
            && r.path.ends_with(".json")
            && r.path.len() <= 200
            && r.path
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/_-.:".contains(&c))
            && !r.path.contains("..")
            && !r.path.contains("//");
        if !["GET", "POST", "PUT", "DELETE"].contains(&r.method.as_str()) || !path_ok {
            return Err(bad_decl(
                ext,
                format!(
                    "rest rule '{} {}': a method GET, POST, PUT or DELETE and a literal path ending in .json (`:id` for a number)",
                    r.method, r.path
                ),
            ));
        }
        for n in r.query.iter().chain(&r.body) {
            let first = n.split(['.', '[']).next().unwrap_or("");
            if !name_ok(n) || FORBIDDEN_NAMES.contains(&first) {
                return Err(bad_decl(
                    ext,
                    format!(
                        "rest rule '{} {}': '{n}' is not an allowed parameter or body field name",
                        r.method, r.path
                    ),
                ));
            }
        }
    }
    Ok(list)
}

fn validate_all(ext: &str, cmds: &[Value]) -> Result<Vec<ExtCommand>, Error> {
    let mut out: Vec<ExtCommand> = vec![];
    for v in cmds {
        let c = validate_command(ext, v)?;
        if out.iter().any(|o| o.name == c.name) {
            return Err(bad_decl(
                ext,
                format!("command '{}' declared twice", c.name),
            ));
        }
        out.push(c);
    }
    Ok(out)
}

/// The command an extension names in a declaration must be its own and have the access the use needs.
fn own_command<'a>(
    ext: &str,
    cmds: &'a [ExtCommand],
    name: &str,
    access: &str,
    what: &str,
) -> Result<&'a ExtCommand, Error> {
    match cmds.iter().find(|c| c.name == name) {
        Some(c) if c.access == access => Ok(c),
        Some(_) => Err(bad_decl(
            ext,
            format!("{what}: '{name}' must be a {access} command"),
        )),
        None => Err(bad_decl(
            ext,
            format!("{what}: '{name}' is not a command of '{ext}'"),
        )),
    }
}

fn validate_move(
    ext: &str,
    cmds: &[ExtCommand],
    mv: &Option<MoveDecl>,
    what: &str,
) -> Result<(), Error> {
    if let Some(m) = mv {
        own_command(ext, cmds, &m.command, "write", &format!("{what} move"))?;
    }
    Ok(())
}

fn validate_screens(ext: &str, cmds: &[ExtCommand], v: &Value) -> Result<Vec<Screen>, Error> {
    let list = match v {
        Value::Null => return Ok(vec![]),
        Value::Array(a) => a,
        _ => return Err(bad_decl(ext, "`screens` must be an array".into())),
    };
    let mut out: Vec<Screen> = vec![];
    for x in list {
        let mut sc: Screen = serde_json::from_value(x.clone())
            .map_err(|e| bad_decl(ext, format!("screen declaration: {e}")))?;
        let what = format!("screen '{}'", sc.name);
        if !ident(&sc.name) || out.iter().any(|o| o.name == sc.name) {
            return Err(bad_decl(ext, format!("{what}: needs a unique name")));
        }
        if !["board", "series"].contains(&sc.kind.as_str()) {
            return Err(bad_decl(
                ext,
                format!("{what}: kind must be board or series"),
            ));
        }
        if sc.kind == "series" && sc.mv.is_some() {
            return Err(bad_decl(
                ext,
                format!("{what}: only a board can declare a move"),
            ));
        }
        own_command(ext, cmds, &sc.command, "read", &what)?;
        validate_move(ext, cmds, &sc.mv, &what)?;
        sc.title = clean(&sc.title);
        out.push(sc);
    }
    Ok(out)
}

fn validate_scopes(ext: &str, cmds: &[ExtCommand], v: &Value) -> Result<Vec<Scope>, Error> {
    let list = match v {
        Value::Null => return Ok(vec![]),
        Value::Array(a) => a,
        _ => return Err(bad_decl(ext, "`scopes` must be an array".into())),
    };
    let mut out: Vec<Scope> = vec![];
    for x in list {
        let mut sc: Scope = serde_json::from_value(x.clone())
            .map_err(|e| bad_decl(ext, format!("scope declaration: {e}")))?;
        let what = format!("scope '{}'", sc.name);
        if !ident(&sc.name) || out.iter().any(|o| o.name == sc.name) {
            return Err(bad_decl(ext, format!("{what}: needs a unique name")));
        }
        if sc.filter.is_empty()
            || !sc
                .filter
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            || FORBIDDEN_NAMES.contains(&sc.filter.as_str())
        {
            return Err(bad_decl(
                ext,
                format!(
                    "{what}: filter must be a Redmine filter name (lowercase letters, digits, '_')"
                ),
            ));
        }
        own_command(ext, cmds, &sc.list_command, "read", &what)?;
        validate_move(ext, cmds, &sc.mv, &what)?;
        sc.title = clean(&sc.title);
        out.push(sc);
    }
    Ok(out)
}

fn manifest_path(dir: &Path) -> PathBuf {
    dir.join(MANIFEST)
}

fn load(dir: &Path) -> Result<Manifest, Error> {
    let bad = |m: String| Error::new("extension_manifest_invalid", &m, 1, false);
    match std::fs::read_to_string(manifest_path(dir)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Manifest::default()),
        Err(e) => Err(bad(e.to_string())),
        Ok(s) => serde_json::from_str(&s).map_err(|e| bad(format!("{MANIFEST}: {e}"))),
    }
}

fn save(dir: &Path, m: &Manifest) -> Result<(), Error> {
    let p = manifest_path(dir);
    let tmp = p.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(m).expect("manifest serializes");
    std::fs::write(&tmp, body)
        .and_then(|_| std::fs::rename(&tmp, &p))
        .map_err(|e| Error::new("extension_manifest_write_failed", &e.to_string(), 1, false))
}

fn file_hash(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// `ok`, `changed` (content differs from what was registered) or `missing`.
fn status(e: &Extension) -> &'static str {
    match file_hash(&e.path) {
        None => "missing",
        Some(h) if h == e.sha256 => "ok",
        Some(_) => "changed",
    }
}

fn warn(code: &str, msg: &str) {
    eprintln!("{}", json!({"warning": {"code": code, "message": msg}}));
}

/// Registered extensions whose manifest entry is still well formed. A hand-edited entry that shadows core is dropped
/// (`command_rows` says so on stderr).
fn valid(dir: &Path) -> Result<Vec<Extension>, Error> {
    let mut out = vec![];
    for e in load(dir)?.extensions {
        let decl: Vec<Value> = e.commands.iter().map(|c| json!(c)).collect();
        if check_name(&e.name).is_ok()
            && validate_all(&e.name, &decl).is_ok()
            && validate_screens(&e.name, &e.commands, &json!(e.screens)).is_ok()
            && validate_scopes(&e.name, &e.commands, &json!(e.scopes)).is_ok()
        {
            out.push(e);
        }
    }
    Ok(out)
}

enum Incoming {
    Line(String),
    Eof,
    TooLong,
}

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Incoming>,
    deadline: Instant,
    total: usize,
    next_id: u64,
    ext: String,
}

type Broker<'a> = &'a mut dyn FnMut(&Value) -> Result<Value, Error>;

/// What the host lets one running command ask of the broker: its own extension name and whether it was declared
/// `access: write`. Decided by the host from the registration, never read from the extension's messages.
pub struct Grant<'a> {
    pub ext: &'a str,
    pub write: bool,
    /// What the extension declared at registration (`RestRule`); nothing else is reachable through `host.rest`.
    pub rest: &'a [RestRule],
}
pub type HostBroker<'a> = &'a mut dyn FnMut(&Value, &Grant) -> Result<Value, Error>;

fn crashed(ext: &str, why: &str, code: Option<i32>) -> Error {
    let mut e = Error::new(
        "extension_crashed",
        &format!("extension '{ext}' {why}"),
        14,
        false,
    );
    e.details = json!({"extension": ext, "exit_status": code});
    e
}

impl Session {
    /// The hash is checked right before the spawn; the window between the check and the exec is not closed (docs/security.md).
    fn start(e: &Extension, timeout_ms: u64) -> Result<Session, Error> {
        let s = status(e);
        if s != "ok" {
            let (code, what) = if s == "missing" {
                ("extension_missing", "is gone")
            } else {
                ("extension_changed", "changed since it was registered")
            };
            let mut x = Error::new(
                code,
                &format!(
                    "extension '{}' {what}; it was not run. Inspect it, then `ext register {} {}` again to approve",
                    e.name, e.name, e.path
                ),
                4,
                false,
            );
            x.details = json!({"extension": e.name, "path": e.path, "registered_sha256": e.sha256});
            return Err(x);
        }
        let mut child = Command::new(&e.path)
            .env_clear()
            .env("PATH", SAFE_PATH)
            .env("REDMINE_TUI_EXTENSION", &e.name)
            .env("REDMINE_TUI_PROTOCOL", PROTOCOL.to_string())
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|x| {
                Error::new(
                    "extension_spawn_failed",
                    &format!("extension '{}' did not start: {x}", e.name),
                    14,
                    false,
                )
            })?;
        let stdin = child.stdin.take();
        let mut out = child.stdout.take().expect("piped");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut r = std::io::BufReader::new(&mut out);
            loop {
                let mut buf = Vec::new();
                let n = (&mut r)
                    .take(MAX_LINE as u64 + 1)
                    .read_until(b'\n', &mut buf);
                let msg = match n {
                    Ok(0) | Err(_) => Incoming::Eof,
                    Ok(_) if buf.len() > MAX_LINE && buf.last() != Some(&b'\n') => {
                        Incoming::TooLong
                    }
                    Ok(_) => Incoming::Line(String::from_utf8_lossy(&buf).into_owned()),
                };
                let last = !matches!(msg, Incoming::Line(_));
                if tx.send(msg).is_err() || last {
                    return;
                }
            }
        });
        Ok(Session {
            child,
            stdin,
            rx,
            deadline: Instant::now() + Duration::from_millis(timeout_ms),
            total: 0,
            next_id: 0,
            ext: e.name.clone(),
        })
    }

    fn send(&mut self, v: &Value) -> Result<(), Error> {
        let line = format!("{v}\n");
        let ok = self
            .stdin
            .as_mut()
            .is_some_and(|s| s.write_all(line.as_bytes()).and_then(|_| s.flush()).is_ok());
        if ok {
            Ok(())
        } else {
            Err(self.died("closed its input"))
        }
    }

    fn died(&mut self, why: &str) -> Error {
        let _ = self.child.kill();
        let code = self.child.wait().ok().and_then(|s| s.code());
        crashed(&self.ext, &format!("{why} (exit status {code:?})"), code)
    }

    fn recv(&mut self) -> Result<String, Error> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        match self.rx.recv_timeout(left) {
            Ok(Incoming::Line(l)) => {
                self.total += l.len();
                if self.total > MAX_TOTAL {
                    return Err(self.too_large());
                }
                Ok(l)
            }
            Ok(Incoming::TooLong) => Err(self.too_large()),
            Ok(Incoming::Eof) | Err(RecvTimeoutError::Disconnected) => {
                Err(self.died("stopped before answering"))
            }
            Err(RecvTimeoutError::Timeout) => Err(self.timed_out()),
        }
    }

    fn timed_out(&mut self) -> Error {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let mut e = Error::new(
            "extension_timeout",
            &format!(
                "extension '{}' did not answer in time and was killed",
                self.ext
            ),
            14,
            false,
        );
        e.details = json!({"extension": self.ext});
        e
    }

    fn too_large(&mut self) -> Error {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let mut e = Error::new(
            "extension_output_too_large",
            &format!(
                "extension '{}' sent more than the host accepts and was killed",
                self.ext
            ),
            14,
            false,
        );
        e.details = json!({"extension": self.ext, "max_line_bytes": MAX_LINE, "max_total_bytes": MAX_TOTAL});
        e
    }

    fn call(&mut self, method: &str, params: Value, broker: Broker) -> Result<Value, Error> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"protocol": PROTOCOL, "id": id, "method": method, "params": params}))?;
        loop {
            let line = self.recv()?;
            let msg: Value = serde_json::from_str(&line).map_err(|_| self.bad("is not JSON"))?;
            if let Some(m) = msg.get("method").and_then(Value::as_str) {
                let rid = msg.get("id").cloned().unwrap_or(Value::Null);
                let reply = if m == "host.call" {
                    match broker(&msg["params"]) {
                        Ok(r) => json!({"id": rid, "result": r}),
                        Err(e) => {
                            json!({"id": rid, "error": {"code": e.code, "message": e.message}})
                        }
                    }
                } else {
                    json!({"id": rid, "error": {"code": "unknown_method", "message": format!("the host has no method '{m}'")}})
                };
                self.send(&reply)?;
                continue;
            }
            if msg.get("id") != Some(&json!(id)) {
                return Err(self.bad("answered a different request"));
            }
            if let Some(e) = msg.get("error") {
                let mut x = Error::new(
                    "extension_error",
                    &format!(
                        "extension '{}' reported an error: {}",
                        self.ext,
                        clean(e["message"].as_str().unwrap_or("no message"))
                    ),
                    14,
                    false,
                );
                x.details = json!({"extension": self.ext, "extension_code": clean(e["code"].as_str().unwrap_or(""))});
                return Err(x);
            }
            return msg
                .get("result")
                .cloned()
                .ok_or_else(|| self.bad("answered without result or error"));
        }
    }

    fn bad(&mut self, why: &str) -> Error {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let mut e = Error::new(
            "extension_bad_response",
            &format!("extension '{}' sent a response that {why}", self.ext),
            14,
            false,
        );
        e.details = json!({"extension": self.ext});
        e
    }

    /// Asks the extension to stop, then reaps it; a nonzero exit is a crash even after a good answer.
    fn shutdown(&mut self) -> Result<(), Error> {
        self.next_id += 1;
        let id = self.next_id;
        let _ =
            self.send(&json!({"protocol": PROTOCOL, "id": id, "method": "shutdown", "params": {}}));
        let grace = Duration::from_secs(2);
        let _ = self.rx.recv_timeout(grace);
        self.stdin = None;
        let end = Instant::now() + grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(st)) if st.code() == Some(0) => return Ok(()),
                Ok(Some(st)) => {
                    let c = st.code();
                    return Err(crashed(&self.ext, &format!("exited with status {c:?}"), c));
                }
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                _ => return Err(self.timed_out()),
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn refuse_broker(_: &Value) -> Result<Value, Error> {
    Err(err(
        "broker_unavailable",
        "no host calls during initialize or commands",
    ))
}

fn initialize(s: &mut Session, name: &str) -> Result<String, Error> {
    let init = s.call(
        "initialize",
        json!({"host": "redmine_tui", "host_version": env!("CARGO_PKG_VERSION"), "protocol": PROTOCOL}),
        &mut refuse_broker,
    )?;
    if init["protocol"] != json!(PROTOCOL) {
        let mut e = err(
            "extension_protocol_mismatch",
            &format!(
                "extension '{name}' speaks protocol {}, this host speaks {PROTOCOL}",
                init["protocol"]
            ),
        );
        e.details = json!({"host_protocol": PROTOCOL});
        return Err(e);
    }
    if init["name"] != json!(name) {
        return Err(err(
            "extension_name_mismatch",
            &format!("the executable calls itself {}, not '{name}'", init["name"]),
        ));
    }
    Ok(clean(init["version"].as_str().unwrap_or("")))
}

/// initialize + commands, with the declaration checked against the registered name.
fn handshake(s: &mut Session, name: &str) -> Result<Declared, Error> {
    let version = initialize(s, name)?;
    let cmds = s.call("commands", json!({}), &mut refuse_broker)?;
    let list = cmds["commands"]
        .as_array()
        .ok_or_else(|| bad_decl(name, "`commands` must answer {\"commands\": [...]}".into()))?;
    let commands = validate_all(name, list)?;
    let screens = validate_screens(name, &commands, &cmds["screens"])?;
    let scopes = validate_scopes(name, &commands, &cmds["scopes"])?;
    Ok(Declared {
        version,
        commands,
        rest: validate_rest(name, &cmds["rest"])?,
        screens,
        scopes,
    })
}

struct Declared {
    version: String,
    commands: Vec<ExtCommand>,
    rest: Vec<RestRule>,
    screens: Vec<Screen>,
    scopes: Vec<Scope>,
}

/// Records an executable after running it once (`initialize`, `commands`, `shutdown`) to read what it declares.
pub fn register(
    dir: &Path,
    name: &str,
    path: &str,
    timeout_ms: Option<u64>,
) -> Result<Value, Error> {
    check_name(name)?;
    let timeout_ms = timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    if timeout_ms == 0 || timeout_ms > MAX_TIMEOUT_MS {
        return Err(err(
            "invalid_timeout",
            &format!("--timeout-ms must be 1 to {MAX_TIMEOUT_MS}"),
        ));
    }
    let invalid = |why: &str| err("extension_path_invalid", &format!("'{path}': {why}"));
    if !Path::new(path).is_absolute() {
        return Err(invalid(
            "give an absolute path; extensions are never looked up on PATH",
        ));
    }
    let real = std::fs::canonicalize(path).map_err(|_| invalid("no such file"))?;
    let meta = std::fs::metadata(&real).map_err(|_| invalid("cannot read it"))?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(invalid("not an executable file"));
    }
    if meta.permissions().mode() & 0o022 != 0 {
        return Err(err(
            "extension_unsafe_path",
            &format!(
                "'{path}' is writable by group or others: anyone who can write it could swap the code after registration"
            ),
        ));
    }
    let real = real.to_string_lossy().into_owned();
    let sha256 = file_hash(&real).ok_or_else(|| invalid("cannot read it"))?;
    let mut ext = Extension {
        name: name.into(),
        path: real,
        sha256,
        version: String::new(),
        timeout_ms,
        commands: vec![],
        rest: vec![],
        screens: vec![],
        scopes: vec![],
    };
    let mut s = Session::start(&ext, timeout_ms)?;
    let d = handshake(&mut s, name)?;
    s.shutdown()?;
    ext.version = d.version;
    ext.commands = d.commands;
    ext.rest = d.rest;
    ext.screens = d.screens;
    ext.scopes = d.scopes;
    let mut m = load(dir)?;
    m.extensions.retain(|e| e.name != name);
    m.extensions.push(ext.clone());
    save(dir, &m)?;
    Ok(describe(&ext))
}

fn describe(e: &Extension) -> Value {
    json!({"name": e.name, "path": e.path, "sha256": e.sha256, "version": e.version, "timeout_ms": e.timeout_ms,
        "status": status(e), "commands": e.commands.iter().map(|c| &c.name).collect::<Vec<_>>(),
        "rest": e.rest.iter().map(|r| format!("{} {}", r.method, r.path)).collect::<Vec<_>>(),
        "screens": e.screens.iter().map(|x| json!({"name": x.name, "title": x.title, "kind": x.kind})).collect::<Vec<_>>(),
        "scopes": e.scopes.iter().map(|x| json!({"name": x.name, "title": x.title, "filter": x.filter})).collect::<Vec<_>>()})
}

/// `(extension, declaration)` rows: the Screens and the Scopes.
pub type Declarations = (Vec<(String, Screen)>, Vec<(String, Scope)>);

/// Screens and Scopes of the registered extensions that are intact (hash matches), as `(extension, declaration)`: what the
/// TUI offers. Nothing is run.
pub fn ui_declarations(dir: &Path) -> Declarations {
    let mut screens = vec![];
    let mut scopes = vec![];
    for e in valid(dir).unwrap_or_default() {
        if status(&e) != "ok" {
            continue;
        }
        screens.extend(e.screens.iter().map(|x| (e.name.clone(), x.clone())));
        scopes.extend(e.scopes.iter().map(|x| (e.name.clone(), x.clone())));
    }
    (screens, scopes)
}

pub fn list(dir: &Path) -> Result<Vec<Value>, Error> {
    Ok(valid(dir)?.iter().map(describe).collect())
}

pub fn remove(dir: &Path, name: &str) -> Result<Value, Error> {
    let mut m = load(dir)?;
    let n = m.extensions.len();
    m.extensions.retain(|e| e.name != name);
    if m.extensions.len() == n {
        let mut e = err(
            "unknown_extension",
            &format!("no extension '{name}' is registered"),
        );
        e.details = json!({"allowed": m.extensions.iter().map(|e| &e.name).collect::<Vec<_>>()});
        return Err(e);
    }
    save(dir, &m)?;
    Ok(json!({"removed": name}))
}

fn check_args(c: &ExtCommand, args: &Value) -> Result<(), Error> {
    let bad = |m: String| {
        let mut e = err("invalid_arguments", &format!("{}: {m}", c.name));
        e.details = json!({"inputs": c.inputs.iter().map(|i| json!({"name": i.name, "type": i.ty, "required": i.required})).collect::<Vec<_>>()});
        e
    };
    let Some(obj) = args.as_object() else {
        return Err(bad("--args must be a JSON object".into()));
    };
    for k in obj.keys() {
        if !c.inputs.iter().any(|i| &i.name == k) {
            return Err(bad(format!("unknown argument '{k}'")));
        }
    }
    for i in &c.inputs {
        match obj.get(&i.name) {
            None if i.required => {
                return Err(bad(format!("missing required argument '{}'", i.name)));
            }
            None => {}
            Some(v) => {
                let ok = match i.ty.as_str() {
                    "string" => v.is_string(),
                    "integer" => v.is_i64() || v.is_u64(),
                    _ => v.is_boolean(),
                };
                if !ok {
                    return Err(bad(format!("argument '{}' must be a {}", i.name, i.ty)));
                }
            }
        }
    }
    Ok(())
}

/// Runs one declared command. Order: find it, policy, arguments, (dry-run of a write stops here), hash check, spawn.
/// `broker` answers `host.call` requests (only for commands that declared `broker_reads`).
pub fn run(
    dir: &Path,
    command: &str,
    args: &Value,
    profile: policy::Profile,
    dry_run: bool,
    broker: HostBroker,
) -> Result<Value, Error> {
    let exts = valid(dir)?;
    let Some((e, c)) = exts.iter().find_map(|e| {
        e.commands
            .iter()
            .find(|c| c.name == command)
            .map(|c| (e, c))
    }) else {
        let mut x = err(
            "unknown_extension_command",
            &format!("no registered extension declares '{command}'"),
        );
        x.details = json!({"allowed": exts.iter().flat_map(|e| e.commands.iter().map(|c| &c.name)).collect::<Vec<_>>()});
        return Err(x);
    };
    let declared_move = !c.destructive
        && (e
            .screens
            .iter()
            .any(|x| x.mv.as_ref().is_some_and(|m| m.command == c.name))
            || e.scopes
                .iter()
                .any(|x| x.mv.as_ref().is_some_and(|m| m.command == c.name)));
    policy::check_extension(profile, &c.name, &c.permission, &c.access, declared_move)?;
    check_args(c, args)?;
    if dry_run && c.access == "write" {
        return Ok(
            json!({"dry_run": true, "would_run": c.name, "access": c.access, "destructive": c.destructive, "args": args, "guaranteed": false}),
        );
    }
    let mut s = Session::start(e, e.timeout_ms)?;
    initialize(&mut s, &e.name)?;
    let grant = Grant {
        ext: &e.name,
        write: c.access == "write",
        rest: &e.rest,
    };
    let mut gate = |p: &Value| {
        if c.broker_reads {
            broker(p, &grant)
        } else {
            Err(Error::new(
                "broker_not_permitted",
                &format!("'{}' did not declare broker_reads", c.name),
                4,
                false,
            ))
        }
    };
    let out = s
        .call(
            "execute",
            json!({"command": c.name, "args": args, "dry_run": dry_run, "profile": profile.name()}),
            &mut gate,
        )
        .map_err(|mut x| {
            if grant.write && matches!(x.code.as_str(), "extension_timeout" | "extension_crashed") {
                x.details = json!({"action": "the command may have changed Redmine before it stopped: re-read the resource to learn whether it did; do not blindly retry"});
            }
            x
        })?;
    s.shutdown()?;
    Ok(out)
}

/// Rows for `commands`: only extensions whose content still matches what was registered. Never executes anything.
pub fn command_rows(dir: &Path) -> Vec<Value> {
    let exts = match valid(dir) {
        Ok(v) => v,
        Err(e) => {
            warn(&e.code, &e.message);
            return vec![];
        }
    };
    for e in load(dir).map(|m| m.extensions).unwrap_or_default() {
        if !exts.iter().any(|v| v.name == e.name) {
            warn(
                "extension_manifest_entry_ignored",
                &format!("manifest entry '{}' is invalid and ignored", e.name),
            );
        }
    }
    let mut rows = vec![];
    for e in exts {
        if status(&e) != "ok" {
            warn(
                "extension_not_listed",
                &format!(
                    "extension '{}' changed or is missing and is not listed; re-register it to approve",
                    e.name
                ),
            );
            continue;
        }
        for c in &e.commands {
            rows.push(json!({"name": c.name, "resource": e.name, "summary": c.summary, "permission": c.permission, "destructive": c.destructive}));
        }
    }
    rows
}

/// `schema` of an extension command, or `None` when no registered extension declares `op`.
pub fn schema(dir: &Path, op: &str) -> Result<Option<Value>, Error> {
    let exts = valid(dir)?;
    let Some((e, c)) = exts
        .iter()
        .find_map(|e| e.commands.iter().find(|c| c.name == op).map(|c| (e, c)))
    else {
        return Ok(None);
    };
    if status(e) != "ok" {
        return Err(Error::new(
            "extension_changed",
            &format!(
                "extension '{}' changed or is missing; re-register it to approve",
                e.name
            ),
            4,
            false,
        ));
    }
    let inputs: Vec<Value> = c.inputs.iter().map(|i| json!({"name": i.name, "type": i.ty, "required": i.required, "enum": [], "default": null, "description": i.description})).collect();
    let schema = format!("{}/v1", c.name);
    Ok(Some(json!({
        "name": c.name, "resource": e.name, "summary": c.summary, "permission": c.permission, "destructive": c.destructive,
        "kind": "object", "schema": schema, "inputs": inputs,
        "output": {"kind": "object", "schema": schema, "fields": [], "views": {"minimal": [], "standard": [], "full": []}},
        "caveats": c.caveats.iter().cloned().chain([
            "Extension command: run it with `ext run`. Its output is whatever the executable returns; the CLI does not verify it and its text is Untrusted content.".to_string(),
            format!("Declared access: {}; the profile needed is {}.", c.access, if c.access == "write" { "operator" } else { "any" }),
            (if c.broker_reads { "May ask the host for Redmine reads (under your profile and Connection)." } else { "Asks the host for nothing." }).to_string(),
        ]).collect::<Vec<_>>(),
    })))
}

/// Core discovery (`ops::execute`) plus the registered extensions' commands. Executes no extension.
pub fn discover(req: &Request, dir: &Path) -> Result<Value, Error> {
    match req {
        Request::Commands { resource } => {
            let names: Vec<String> = valid(dir)?.into_iter().map(|e| e.name).collect();
            if let Some(r) = resource.as_ref().filter(|r| names.contains(r)) {
                return Ok(Value::Array(
                    command_rows(dir)
                        .into_iter()
                        .filter(|row| row["resource"] == json!(r))
                        .collect(),
                ));
            }
            match crate::ops::execute(req) {
                Ok(Value::Array(mut core)) if resource.is_none() => {
                    core.extend(command_rows(dir));
                    Ok(Value::Array(core))
                }
                Err(mut e) if e.code == "unknown_resource" => {
                    if let Some(a) = e.details["allowed"].as_array_mut() {
                        a.extend(names.iter().map(|n| json!(n)));
                    }
                    Err(e)
                }
                other => other,
            }
        }
        Request::Schema { op } => match schema(dir, op)? {
            Some(v) => Ok(v),
            None => crate::ops::execute(req),
        },
        Request::Capabilities => {
            let mut v = crate::ops::execute(req)?;
            if let Some(ops) = v["operations"].as_array_mut() {
                for r in command_rows(dir) {
                    ops.push(json!({"name": r["name"], "permission": r["permission"], "destructive": r["destructive"], "implemented": true, "server": "unknown", "policy": "unknown", "authorization": "unknown"}));
                }
            }
            Ok(v)
        }
        _ => crate::ops::execute(req),
    }
}

/// A host-authorized Redmine read for an extension. The same parser, the same policy and the same Connection as a
/// command typed by the caller; no profile or Connection choice, no write, no recursion. The extension only ever sees data.
fn host_call(ctx: &Ctx, p: &Value, g: &Grant) -> Result<Value, Error> {
    let refused = |code: &str, msg: &str| Error::new(code, msg, 4, false);
    if p.get("rest").is_some() {
        return host_rest(ctx, p, g);
    }
    let argv: Option<Vec<String>> = p["argv"]
        .as_array()
        .filter(|a| !a.is_empty())
        .and_then(|a| a.iter().map(|x| x.as_str().map(String::from)).collect());
    let Some(argv) = argv else {
        return Err(err(
            "broker_invalid_call",
            "host.call needs params.argv: a non-empty array of strings, the arguments of one read command",
        ));
    };
    let mut args = vec!["redmine_tui".to_string()];
    args.extend(argv);
    let (g, req) = match crate::cli::route(&args) {
        crate::cli::Route::Run(g, req) => (g, req),
        crate::cli::Route::Usage(e) => {
            return Err(err(
                "broker_invalid_call",
                e.to_string().lines().next().unwrap_or("invalid arguments"),
            ));
        }
        _ => return Err(refused("broker_call_refused", "not a Redmine read command")),
    };
    if g.profile.is_some() || g.connection.is_some() {
        return Err(refused(
            "broker_option_refused",
            "--profile and --connection are the caller's choice, not the extension's",
        ));
    }
    let name = req.name();
    let spec = REGISTRY.iter().find(|s| s.name == name);
    if req.is_extension()
        || matches!(
            name,
            "batch.run"
                | "attachment.download"
                | "connection.use"
                | "connection.add"
                | "auth.login"
                | "auth.logout"
        )
        || spec.is_none()
    {
        return Err(refused(
            "broker_call_refused",
            &format!("'{name}' cannot be called by an extension; only Redmine reads can"),
        ));
    }
    if spec.is_some_and(policy::is_write) {
        return Err(refused(
            "broker_write_denied",
            &format!("'{name}' is a write; brokered writes are not available to extensions"),
        ));
    }
    let own = Ctx {
        profile: ctx.profile.clone(),
        connection: ctx.connection.clone(),
        dry_run: false,
    };
    let (data, total) = crate::session::run_paged(&req, &own)?;
    Ok(json!({"data": data, "total": total}))
}

fn seg_matches(pat: &str, seg: &str) -> bool {
    match pat.strip_prefix(":id") {
        Some(suffix) => seg.strip_suffix(suffix).is_some_and(|n| {
            !n.is_empty() && n.len() <= 12 && n.bytes().all(|c| c.is_ascii_digit())
        }),
        None => pat == seg,
    }
}

fn path_matches(pat: &str, path: &str) -> bool {
    let (ps, xs): (Vec<&str>, Vec<&str>) = (pat.split('/').collect(), path.split('/').collect());
    ps.len() == xs.len() && ps.iter().zip(&xs).all(|(p, x)| seg_matches(p, x))
}

fn leaves(v: &Value, at: &str, out: &mut Vec<String>) {
    match v {
        Value::Object(m) if m.is_empty() => out.push(at.to_string()),
        Value::Array(a) if a.is_empty() => out.push(format!("{at}[]")),
        Value::Object(m) => m.iter().for_each(|(k, x)| {
            leaves(
                x,
                &if at.is_empty() {
                    k.clone()
                } else {
                    format!("{at}.{k}")
                },
                out,
            )
        }),
        Value::Array(a) => a.iter().for_each(|x| leaves(x, &format!("{at}[]"), out)),
        _ => out.push(at.to_string()),
    }
}

/// Everything the host checks before a `host.rest` call touches the network; returns the query to send.
fn check_rest<'a>(g: &Grant, rest: &'a Value) -> Result<Vec<(&'a str, String)>, Error> {
    let refused = |code: &str, msg: String| Error::new(code, &msg, 4, false);
    let (Some(method), Some(path)) = (rest["method"].as_str(), rest["path"].as_str()) else {
        return Err(err(
            "broker_invalid_call",
            "host.rest needs rest.method and rest.path",
        ));
    };
    let Some(e) = g
        .rest
        .iter()
        .find(|e| e.method == method && path_matches(&e.path, path))
    else {
        return Err(refused(
            "broker_call_refused",
            format!(
                "{method} {path} is not a path '{}' declared when it was registered",
                g.ext
            ),
        ));
    };
    if method != "GET" && !g.write {
        return Err(refused(
            "broker_write_denied",
            "this command is not declared access=write; brokered writes are only for write commands".into(),
        ));
    }
    let query = match rest.get("query") {
        None | Some(Value::Null) => vec![],
        Some(Value::Object(m)) => {
            let bad = |k: &str| {
                refused(
                    "broker_invalid_call",
                    format!("query parameter '{k}' is not allowed here"),
                )
            };
            let one = |k: &'a str, v: &Value| match v {
                Value::String(x) => Some((k, x.clone())),
                Value::Number(x) => Some((k, x.to_string())),
                _ => None,
            };
            let mut out = vec![];
            for (k, v) in m {
                if !e.query.iter().any(|q| q == k) {
                    return Err(bad(k));
                }
                // an array repeats the parameter (`f[]=a&f[]=b`), allowed for the names that end in `[]`
                let vals: Vec<&Value> = match v {
                    Value::Array(a) if k.ends_with("[]") => a.iter().collect(),
                    v => vec![v],
                };
                for v in vals {
                    out.push(one(k.as_str(), v).ok_or_else(|| bad(k))?);
                }
            }
            out
        }
        _ => return Err(err("broker_invalid_call", "rest.query must be an object")),
    };
    let mut got = vec![];
    if let Some(b) = rest.get("body").filter(|b| !b.is_null()) {
        leaves(b, "", &mut got);
    }
    if let Some(bad) = got.iter().find(|l| !e.body.iter().any(|b| b == *l)) {
        let name = if bad.is_empty() {
            "(a bare value)"
        } else {
            bad
        };
        return Err(refused(
            "broker_invalid_call",
            format!("request body field '{name}' is not allowed here"),
        ));
    }
    Ok(query)
}

/// `host.rest`: one allowlisted Redmine plugin call, under the caller's Connection. A write only for a command declared
/// `access: write` (the host's `Grant`, not a field the extension sends), which the profile already had to allow before
/// the program started. Writes are never retried and their result is not verified here.
fn host_rest(ctx: &Ctx, p: &Value, g: &Grant) -> Result<Value, Error> {
    let r = &p["rest"];
    let query = check_rest(g, r)?;
    let own = Ctx {
        profile: ctx.profile.clone(),
        connection: ctx.connection.clone(),
        dry_run: false,
    };
    let (method, path) = (
        r["method"].as_str().unwrap_or(""),
        r["path"].as_str().unwrap_or(""),
    );
    let data = crate::session::rest_call(&own, method, path, &query, r.get("body").cloned())?;
    Ok(json!({"data": data}))
}

/// Entry for every `ext` request (called by `session` before the generic dispatch).
pub fn execute(req: &Request, ctx: &Ctx, env_profile: Option<&str>) -> Result<Value, Error> {
    let profile = policy::resolve(ctx.profile.as_deref(), env_profile)?;
    let spec = REGISTRY.iter().find(|s| s.name == req.name());
    policy::check(
        profile,
        spec.ok_or_else(|| {
            Error::new("unknown_capability", "operation not in registry", 4, false)
        })?,
    )?;
    let dir = crate::cfg::dir();
    match req {
        Request::ExtRegister {
            name,
            path,
            timeout_ms,
        } if ctx.dry_run => Ok(
            json!({"dry_run": true, "would_register": name, "path": path, "timeout_ms": timeout_ms, "guaranteed": false}),
        ),
        Request::ExtRegister {
            name,
            path,
            timeout_ms,
        } => register(&dir, name, path, *timeout_ms),
        Request::ExtList => Ok(Value::Array(list(&dir)?)),
        Request::ExtRemove { name } if ctx.dry_run => {
            Ok(json!({"dry_run": true, "would_remove": name, "guaranteed": false}))
        }
        Request::ExtRemove { name } => remove(&dir, name),
        Request::ExtRun { command, args } => {
            let args: Value = match args {
                None => json!({}),
                Some(t) => serde_json::from_str(t).map_err(|e| {
                    err(
                        "invalid_arguments",
                        &format!("--args is not valid JSON: {e}"),
                    )
                })?,
            };
            crate::session::forget_client();
            let result = run(&dir, command, &args, profile, ctx.dry_run, &mut |p, g| {
                host_call(ctx, p, g)
            });
            crate::session::forget_client();
            Ok(json!({"command": command, "result": result?}))
        }
        _ => Err(Error::new("internal", "not an extension request", 1, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "ext-ut-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn mock() -> String {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/stand/mock_extension.py"
        )
        .into()
    }

    /// A tiny extension named `name` that declares exactly `cmds` (a JSON array) and nothing else.
    fn declaring(dir: &Path, name: &str, cmds: &str) -> String {
        let p = dir.join(format!("{name}.py"));
        std::fs::write(
            &p,
            format!(
                "#!/usr/bin/env python3\nimport json, sys\nfor l in sys.stdin:\n m = json.loads(l)\n r = {{'protocol': 1, 'name': '{name}'}} if m['method'] == 'initialize' else {{'commands': json.loads('''{cmds}''')}}\n print(json.dumps({{'id': m['id'], 'result': r}}), flush=True)\n if m['method'] == 'commands': break\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn rest(method: &str, path: &str, extra: Value) -> Value {
        let mut v = json!({"method": method, "path": path});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    /// What a made-up extension "declared" at registration: the host knows no extension by name.
    fn declared() -> Vec<RestRule> {
        let rule = |method: &str, path: &str, query: &[&str], body: &[&str]| RestRule {
            method: method.into(),
            path: path.into(),
            query: query.iter().map(|s| s.to_string()).collect(),
            body: body.iter().map(|s| s.to_string()).collect(),
        };
        vec![
            rule("GET", "/things/:id/parts.json", &[], &[]),
            rule("GET", "/things/:id.json", &["include"], &[]),
            rule("POST", "/things.json", &[], &["thing.name", "thing.color"]),
            rule("PUT", "/things/:id.json", &[], &["thing.name"]),
            rule("DELETE", "/things/:id.json", &[], &[]),
            rule(
                "PUT",
                "/records/:id.json",
                &[],
                &["record.tag_list[]", "record.add_tag_list[]"],
            ),
            rule(
                "GET",
                "/records.json",
                &["f[]", "op[tags]", "v[tags][]", "limit"],
                &[],
            ),
        ]
    }

    fn code(write: bool, r: Value) -> String {
        let rules = declared();
        let g = Grant {
            ext: "demo",
            write,
            rest: &rules,
        };
        check_rest(&g, &r)
            .map(|_| "ok".into())
            .unwrap_or_else(|e| e.code)
    }

    #[test]
    fn rest_reaches_only_what_the_extension_declared_and_only_whole_paths_with_numeric_ids() {
        let none = json!({});
        for (path, want) in [
            ("/things/12/parts.json", "ok"),
            ("/things/12.json", "ok"),
            ("/things/12/parts.json?x=1", "broker_call_refused"),
            ("/things/1x/parts.json", "broker_call_refused"),
            ("/things//parts.json", "broker_call_refused"),
            ("/things/12/parts/extra.json", "broker_call_refused"),
            ("/things/12/other.json", "broker_call_refused"),
            ("/users/current.json", "broker_call_refused"),
        ] {
            assert_eq!(code(false, rest("GET", path, none.clone())), want, "{path}");
        }
        assert_eq!(
            code(false, rest("PATCH", "/things/12.json", none.clone())),
            "broker_call_refused"
        );
        let rules: Vec<RestRule> = vec![];
        let g = Grant {
            ext: "bare",
            write: true,
            rest: &rules,
        };
        assert_eq!(
            check_rest(&g, &rest("GET", "/things/1.json", none))
                .unwrap_err()
                .code,
            "broker_call_refused",
            "an extension that declared nothing reaches nothing"
        );
    }

    #[test]
    fn rest_writes_need_the_grant_a_known_body_and_known_query_names() {
        let body = json!({"body": {"thing": {"name": "x", "color": "#fff"}}});
        assert_eq!(code(true, rest("POST", "/things.json", body.clone())), "ok");
        assert_eq!(
            code(false, rest("POST", "/things.json", body)),
            "broker_write_denied"
        );
        for extra in [
            json!({"thing": {"name": "x", "owner": 1}}),
            json!({"thing": {"name": "x"}, "key": "k"}),
            json!({"thing": {"name": {"deep": 1}}}),
            json!({"_method": "DELETE"}),
        ] {
            let r = rest("POST", "/things.json", json!({"body": extra.clone()}));
            assert_eq!(code(true, r), "broker_invalid_call", "{extra}");
        }
        assert_eq!(
            code(true, rest("POST", "/things.json", json!({"body": "x"}))),
            "broker_invalid_call"
        );
        let get = |q: Value| rest("GET", "/things/3.json", json!({"query": q}));
        assert_eq!(code(false, get(json!({"include": "parts"}))), "ok");
        for q in [
            json!({"_method": "DELETE"}),
            json!({"key": "k"}),
            json!({"include[]": "x"}),
            json!({"include": {"a": 1}}),
        ] {
            assert_eq!(code(false, get(q.clone())), "broker_invalid_call", "{q}");
        }
        assert_eq!(
            code(
                false,
                rest(
                    "GET",
                    "/things/3.json",
                    json!({"body": {"thing": {"name": "x"}}})
                )
            ),
            "broker_invalid_call",
            "a GET carries no body"
        );
    }

    #[test]
    fn rest_arrays_repeat_a_parameter_only_where_it_ends_in_brackets_and_empty_ones_still_count() {
        let put = |body: Value| rest("PUT", "/records/9.json", json!({"body": body}));
        assert_eq!(
            code(
                true,
                put(json!({"record": {"tag_list": ["a"], "add_tag_list": []}}))
            ),
            "ok"
        );
        for bad in [
            json!({"record": {"status_id": 3}}),
            json!({"record": {"status_id": []}}),
            json!({"record": {"tag_list": "a"}}),
            json!({"record": {"notes": "x", "tag_list": ["a"]}}),
        ] {
            assert_eq!(code(true, put(bad.clone())), "broker_invalid_call", "{bad}");
        }
        let find = |q: Value| rest("GET", "/records.json", json!({"query": q}));
        let ok = json!({"f[]": ["a", "b"], "op[tags]": "=", "v[tags][]": ["x", "y"], "limit": 1});
        assert_eq!(code(false, find(ok)), "ok");
        for q in [
            json!({"f[]": ["a"], "op[subject]": "~"}),
            json!({"project_id": 1}),
            json!({"limit": [1, 2]}),
            json!({"f[]": [{"a": 1}]}),
        ] {
            assert_eq!(code(false, find(q.clone())), "broker_invalid_call", "{q}");
        }
    }

    #[test]
    fn a_declaration_cannot_open_what_the_host_never_allows() {
        let ok = json!([{"method": "GET", "path": "/things/:id.json", "query": ["limit", "f[]"], "body": []}]);
        assert_eq!(validate_rest("demo", &ok).unwrap().len(), 1);
        assert!(validate_rest("demo", &Value::Null).unwrap().is_empty());
        for bad in [
            json!([{"method": "GET", "path": "/things/:id.json", "query": ["key"]}]),
            json!([{"method": "POST", "path": "/things.json", "body": ["_method"]}]),
            json!([{"method": "POST", "path": "/things.json", "body": ["key.x"]}]),
            json!([{"method": "PATCH", "path": "/things.json"}]),
            json!([{"method": "GET", "path": "things.json"}]),
            json!([{"method": "GET", "path": "/things"}]),
            json!([{"method": "GET", "path": "/../admin.json"}]),
            json!([{"method": "GET", "path": "/things.json?x=1"}]),
            json!([{"method": "GET", "path": "/things.json", "query": ["a b"]}]),
            json!({"method": "GET"}),
        ] {
            assert_eq!(
                validate_rest("demo", &bad).unwrap_err().code,
                "invalid_extension_declaration",
                "{bad}"
            );
        }
    }

    #[test]
    fn register_records_commands_and_hash_and_lists_them() {
        let dir = tmp();
        let r = register(&dir, "acme", &mock(), None).unwrap();
        assert_eq!(r["name"], "acme");
        assert_eq!(r["status"], "ok");
        assert_eq!(r["sha256"].as_str().unwrap().len(), 64);
        let rows = list(&dir).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "acme");
        assert_eq!(rows[0]["status"], "ok");
        assert!(
            rows[0]["commands"]
                .as_array()
                .unwrap()
                .contains(&json!("acme.hello"))
        );
        let c = command_rows(&dir);
        let hello = c.iter().find(|r| r["name"] == "acme.hello").unwrap();
        assert_eq!(hello["resource"], "acme");
        assert_eq!(hello["permission"], "acme.read");
        assert_eq!(hello["destructive"], false);
        let wipe = c.iter().find(|r| r["name"] == "acme.wipe").unwrap();
        assert_eq!(wipe["destructive"], true);
    }

    #[test]
    fn registration_refuses_unsafe_paths_and_bad_names() {
        let dir = tmp();
        let code = |r: Result<Value, Error>| r.unwrap_err().code;
        assert_eq!(
            code(register(&dir, "acme", "mock_extension.py", None)),
            "extension_path_invalid"
        );
        assert_eq!(
            code(register(&dir, "acme", "/no/such/file", None)),
            "extension_path_invalid"
        );
        assert_eq!(
            code(register(&dir, "Bad Name", &mock(), None)),
            "invalid_extension_name"
        );
        let open = dir.join("open.py");
        std::fs::copy(mock(), &open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(
            code(register(&dir, "acme", open.to_str().unwrap(), None)),
            "extension_unsafe_path"
        );
        let plain = dir.join("plain.py");
        std::fs::copy(mock(), &plain).unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            code(register(&dir, "acme", plain.to_str().unwrap(), None)),
            "extension_path_invalid"
        );
        assert_eq!(
            code(register(&dir, "acme", &mock(), Some(0))),
            "invalid_timeout"
        );
        assert!(list(&dir).unwrap().is_empty(), "nothing was recorded");
    }

    #[test]
    fn names_cannot_shadow_core_resources_or_permissions() {
        let dir = tmp();
        for reserved in ["issue", "meta", "issues", "time", "ext", "connection"] {
            let p = declaring(&dir, reserved, "[]");
            assert_eq!(
                register(&dir, reserved, &p, None).unwrap_err().code,
                "invalid_extension_name",
                "{reserved}"
            );
        }
    }

    #[test]
    fn declarations_must_stay_in_their_namespace_and_be_well_formed() {
        let dir = tmp();
        let cases = [
            (
                r#"[{"name":"issue.list","permission":"acme.read","access":"read"}]"#,
                "foreign command name",
            ),
            (
                r#"[{"name":"acme.a.b","permission":"acme.read","access":"read"}]"#,
                "dotted operation",
            ),
            (
                r#"[{"name":"acme.x","permission":"issues.read","access":"read"}]"#,
                "core permission",
            ),
            (
                r#"[{"name":"acme.x","permission":"other.read","access":"read"}]"#,
                "foreign permission",
            ),
            (
                r#"[{"name":"acme.x","permission":"acme.read","access":"admin"}]"#,
                "unknown access",
            ),
            (
                r#"[{"name":"acme.x","permission":"acme.read","access":"read","destructive":true}]"#,
                "read cannot be destructive",
            ),
            (
                r#"[{"name":"acme.x","permission":"acme.read","access":"read"},{"name":"acme.x","permission":"acme.read","access":"read"}]"#,
                "duplicate",
            ),
            (
                r#"[{"name":"acme.x","permission":"acme.read","access":"read","inputs":[{"name":"a","type":"blob"}]}]"#,
                "input type",
            ),
        ];
        for (cmds, why) in cases {
            let p = declaring(&dir, "acme", cmds);
            let e = register(&dir, "acme", &p, None).unwrap_err();
            assert_eq!(e.code, "invalid_extension_declaration", "{why}: {e:?}");
        }
        let p = declaring(&dir, "acme", "[]");
        let wrong = register(&dir, "other", &p, None).unwrap_err();
        assert_eq!(wrong.code, "extension_name_mismatch");
        assert!(list(&dir).unwrap().is_empty());
    }

    #[test]
    fn a_changed_executable_is_refused_and_hidden_from_discovery() {
        let dir = tmp();
        let path = dir.join("ext.py");
        std::fs::copy(mock(), &path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        register(&dir, "acme", path.to_str().unwrap(), None).unwrap();
        assert!(!command_rows(&dir).is_empty());
        let mut body = std::fs::read_to_string(&path).unwrap();
        body.push_str("\n# tampered\n");
        std::fs::write(&path, body).unwrap();
        assert_eq!(list(&dir).unwrap()[0]["status"], "changed");
        assert!(command_rows(&dir).is_empty());
        let again = register(&dir, "acme", path.to_str().unwrap(), None).unwrap();
        assert_eq!(
            again["status"], "ok",
            "re-registering approves the new content"
        );
        assert!(!command_rows(&dir).is_empty());
        remove(&dir, "acme").unwrap();
        assert!(list(&dir).unwrap().is_empty());
        assert_eq!(remove(&dir, "acme").unwrap_err().code, "unknown_extension");
    }

    fn ready(timeout_ms: Option<u64>) -> PathBuf {
        let dir = tmp();
        register(&dir, "acme", &mock(), timeout_ms).unwrap();
        dir
    }

    fn go(dir: &Path, cmd: &str, args: Value, p: policy::Profile) -> Result<Value, Error> {
        run(dir, cmd, &args, p, false, &mut |_, _| {
            Err(err("broker_unavailable", "none in this test"))
        })
    }

    #[test]
    fn execute_returns_what_the_extension_answered() {
        let dir = ready(None);
        let r = go(
            &dir,
            "acme.hello",
            json!({"who": "bob"}),
            policy::Profile::ReadOnly,
        );
        assert_eq!(r.unwrap(), json!({"greeting": "hello bob"}));
    }

    #[test]
    fn the_host_enforces_policy_before_it_touches_the_executable() {
        let dir = tmp();
        let own = dir.join("own.py");
        std::fs::copy(mock(), &own).unwrap();
        std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o755)).unwrap();
        register(&dir, "acme", own.to_str().unwrap(), None).unwrap();
        std::fs::remove_file(&own).unwrap();
        for p in [policy::Profile::ReadOnly, policy::Profile::Developer] {
            let e = go(&dir, "acme.wipe", json!({}), p).unwrap_err();
            assert_eq!(
                (e.code.as_str(), e.exit_code()),
                ("policy_denied", 4),
                "{p:?}"
            );
        }
        let e = go(
            &dir,
            "acme.hello",
            json!({"who": "x"}),
            policy::Profile::ReadOnly,
        )
        .unwrap_err();
        assert_eq!(
            e.code, "extension_missing",
            "allowed by policy, then the missing file is the problem"
        );
        let e = go(&dir, "acme.nope", json!({}), policy::Profile::Full).unwrap_err();
        assert_eq!(e.code, "unknown_extension_command");
        assert!(
            e.details["allowed"]
                .as_array()
                .unwrap()
                .contains(&json!("acme.hello"))
        );
    }

    #[test]
    fn an_operator_may_run_a_write_and_dry_run_never_starts_the_executable() {
        let dir = ready(None);
        let r = go(&dir, "acme.wipe", json!({}), policy::Profile::Operator).unwrap();
        assert_eq!(r, json!({"wiped": true}));
        let r = run(
            &dir,
            "acme.wipe",
            &json!({}),
            policy::Profile::Operator,
            true,
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(r["dry_run"], true);
        assert_eq!(r["would_run"], "acme.wipe");
        assert!(r.get("wiped").is_none());
        let r = run(
            &dir,
            "acme.hello",
            &json!({"who": "x"}),
            policy::Profile::ReadOnly,
            true,
            &mut |_, _| Err(err("x", "x")),
        )
        .unwrap();
        assert_eq!(
            r,
            json!({"greeting": "hello x"}),
            "a read still runs under --dry-run"
        );
    }

    #[test]
    fn arguments_are_checked_against_the_declared_inputs() {
        let dir = ready(None);
        for (args, why) in [
            (json!({}), "required missing"),
            (json!({"who": "a", "extra": 1}), "unknown argument"),
            (json!({"who": 5}), "wrong type"),
            (json!([1]), "not an object"),
        ] {
            let e = go(&dir, "acme.hello", args, policy::Profile::Full).unwrap_err();
            assert_eq!(
                (e.code.as_str(), e.exit_code()),
                ("invalid_arguments", 2),
                "{why}"
            );
        }
    }

    #[test]
    fn a_misbehaving_extension_gives_a_stable_error_and_the_host_survives() {
        let dir = ready(Some(4000));
        let started = Instant::now();
        let p = policy::Profile::ReadOnly;
        let e = go(&dir, "acme.hang", json!({}), p).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("extension_timeout", 14));
        assert!(
            started.elapsed() < Duration::from_secs(12),
            "killed at the deadline"
        );
        let e = go(&dir, "acme.crash", json!({}), p).unwrap_err();
        assert_eq!(e.code, "extension_crashed");
        assert_eq!(e.details["exit_status"], 3);
        assert_eq!(
            go(&dir, "acme.garbage", json!({}), p).unwrap_err().code,
            "extension_bad_response"
        );
        assert_eq!(
            go(&dir, "acme.huge", json!({}), p).unwrap_err().code,
            "extension_output_too_large"
        );
        let e = go(&dir, "acme.fail", json!({}), p).unwrap_err();
        assert_eq!(e.code, "extension_error");
        assert_eq!(e.details["extension_code"], "boom");
        assert_eq!(
            go(&dir, "acme.hello", json!({"who": "still here"}), p).unwrap()["greeting"],
            "hello still here"
        );
    }

    #[test]
    fn the_extension_sees_a_scrubbed_environment_and_no_secret_in_what_it_is_sent() {
        let dir = ready(None);
        let r = go(&dir, "acme.env", json!({}), policy::Profile::ReadOnly).unwrap();
        let env = r["env"].as_object().unwrap();
        assert_eq!(env["REDMINE_TUI_EXTENSION"], "acme");
        assert_eq!(env["REDMINE_TUI_PROTOCOL"], "1");
        for k in [
            "HOME",
            "USER",
            "REDMINE_TUI_CONFIG_DIR",
            "REDMINE_TUI_PROFILE",
        ] {
            assert!(!env.contains_key(k), "{k} leaked");
        }
        assert_eq!(r["argv"].as_array().unwrap().len(), 1, "nothing in argv");
        let sent = r["stdin"].to_string();
        assert!(
            !sent.to_lowercase().contains("key") && !sent.contains("token"),
            "{sent}"
        );
    }

    #[test]
    fn host_calls_need_the_declaration_and_go_through_the_callers_broker() {
        let dir = ready(None);
        let mut seen = vec![];
        let r = run(
            &dir,
            "acme.issue",
            &json!({"id": 7}),
            policy::Profile::ReadOnly,
            false,
            &mut |p, _| {
                seen.push(p["argv"].clone());
                Ok(json!({"id": 7}))
            },
        )
        .unwrap();
        assert_eq!(seen, vec![json!(["issue", "get", "7"])]);
        assert_eq!(r["via_host"], json!({"id": "b1", "result": {"id": 7}}));
        let r = run(
            &dir,
            "acme.nobroker",
            &json!({}),
            policy::Profile::Full,
            false,
            &mut |_, _| panic!("must not be called"),
        )
        .unwrap();
        assert_eq!(r["attempt"]["error"]["code"], "broker_not_permitted");
    }
}
