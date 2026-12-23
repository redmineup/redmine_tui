use crate::auth::{self, Tokens};
use crate::cfg::{self, Conn};
use serde_json::Value;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

#[derive(Debug)]
pub enum Err {
    Http(u16, String), // server answered
    Net(String),       // request never reached the server / local problem
    Ambiguous(String), // non-idempotent write may or may not have been applied
    Redirect(String),  // a redirect to another host was refused; credentials were not sent there
    Auth(String),
    Parse(String),
}

impl std::fmt::Display for Err {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Err::Http(403, b) if b.is_empty() => write!(f, "permission denied (HTTP 403)"),
            Err::Http(403, b) => write!(f, "permission denied (HTTP 403): {b}"),
            Err::Http(c, b) if b.is_empty() => write!(f, "server error HTTP {c}"),
            Err::Http(c, b) => write!(f, "HTTP {c}: {b}"),
            Err::Net(e) => write!(f, "connection problem: {e}"),
            Err::Ambiguous(e) => write!(f, "no answer ({e}); the write may or may not have been applied"),
            Err::Redirect(h) => write!(f, "the Server redirected to another host ({h}); refusing to send credentials there"),
            Err::Auth(e) => write!(f, "authentication: {e}"),
            Err::Parse(e) => write!(f, "invalid response: {e}"),
        }
    }
}

enum Cred {
    Key(String),
    Oauth { tokens: Tokens, secret: Option<String>, from: cfg::Source },
}

pub struct Client {
    pub conn: Conn,
    agent: ureq::Agent,
    cred: Mutex<Cred>,
    /// Never refresh tokens that came from the environment (see `keep_env_tokens`).
    keep_env: bool,
}

/// HTTPS only; plain http just for a loopback host with `allow_http`.
pub fn check_url(conn: &Conn) -> Result<(), String> {
    let u = url::Url::parse(&conn.url).map_err(|e| format!("bad URL: {e}"))?;
    let local = matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
    if u.scheme() != "https" && !(conn.allow_http && local) {
        return Err("HTTPS required (plain http only allowed for localhost with allow_http)".into());
    }
    Ok(())
}

/// Strips terminal control sequences and bidi overrides from remote text.
pub fn clean(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => o.push('\n'),
            '\t' => o.push_str("    "),
            '\r' => {}
            c if c.is_control() => {}
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' => {}
            c => o.push(c),
        }
    }
    o
}

pub fn s(v: &Value) -> String {
    match v {
        Value::String(x) => clean(x),
        Value::Null => String::new(),
        o => clean(&o.to_string()),
    }
}

impl Client {
    pub fn new(conn: &Conn) -> Result<Client, String> {
        check_url(conn)?;
        let cred = if conn.auth == "apikey" {
            let (k, _) = cfg::credential(&conn.name, "api_key").ok_or_else(|| {
                format!("no API key stored; edit the connection, pipe it to --store-secret, or set {}", cfg::env_vars(&conn.name, "api_key")[0])
            })?;
            Cred::Key(k)
        } else {
            let (t, from) = cfg::credential(&conn.name, "tokens")
                .ok_or_else(|| format!("not logged in; run 'auth login' (or press l in Connections), or set {}", cfg::env_vars(&conn.name, "tokens")[0]))?;
            let tokens = auth::parse_tokens(&t).ok_or_else(|| format!("the stored tokens ({}) are not valid; log in again", from.label()))?;
            let secret = cfg::credential(&conn.name, "client_secret").map(|(s, _)| s);
            Cred::Oauth { tokens, secret, from }
        };
        let agent = crate::proxy::agent(&conn.url)
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(25))
            .redirects(0)
            .build();
        Ok(Client { conn: conn.clone(), agent, cred: Mutex::new(cred), keep_env: false })
    }

    fn base(&self) -> &str {
        self.conn.url.trim_end_matches('/')
    }

    fn cred(&self) -> MutexGuard<'_, Cred> {
        self.cred.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Replaces the access token `old`. The lock is held over the request, so concurrent reads refresh once: Redmine
    /// revokes a refresh token when it is used.
    fn refresh(&self, old: &str) -> Result<(), Err> {
        let mut c = self.cred();
        if let Cred::Oauth { tokens, secret, from } = &mut *c && tokens.access == old {
            if self.keep_env && matches!(from, cfg::Source::Env(_)) {
                return Err(Err::Auth("the token from the environment has expired".into()));
            }
            // Every Client of this process takes its turn here, and another may have refreshed the stored tokens already.
            static TURN: Mutex<()> = Mutex::new(());
            let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            if *from == cfg::Source::Keyring
                && let Some(t) = cfg::credential(&self.conn.name, "tokens").and_then(|(t, _)| auth::parse_tokens(&t))
                && t.access != old
            {
                *tokens = t;
                return Ok(());
            }
            let n = auth::refresh(&self.conn, secret.as_deref(), tokens).map_err(|e| Err::Auth(format!("{e}; run 'auth login' to log in again")))?;
            match from {
                cfg::Source::Keyring => {
                    let _ = auth::save_tokens(&self.conn.name, &n);
                }
                cfg::Source::Env(var) => eprintln!(
                    "note: the OAuth tokens came from {var} and were refreshed in memory only; they cannot be persisted from the environment, so update {var} (or run 'auth login') before the old refresh token is needed again"
                ),
            }
            *tokens = n;
        }
        Ok(())
    }

    /// For a background check: a refreshed environment token could not be saved and would break the one in use.
    pub fn keep_env_tokens(&mut self) {
        self.keep_env = true;
    }

    /// Whether the Server answers at all: one request without credentials.
    pub fn reach(&self) -> Result<(), Err> {
        match self.agent.get(&format!("{}/users/current.json", self.base())).call() {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(c, r)) => Err(Err::Http(c, err_text(r))),
            Err(ureq::Error::Transport(t)) => Err(Err::Net(t.to_string())),
        }
    }

    fn fresh(&self) -> Result<(), Err> {
        let due = match &*self.cred() {
            Cred::Oauth { tokens, .. } if tokens.expires_at != 0 && cfg::now() + 60 > tokens.expires_at => Some(tokens.access.clone()),
            _ => None,
        };
        due.map_or(Ok(()), |old| self.refresh(&old))
    }

    /// Signs `r`; also returns the OAuth access token it used.
    fn with_auth(&self, r: ureq::Request) -> (ureq::Request, Option<String>) {
        match &*self.cred() {
            Cred::Key(k) => (r.set("X-Redmine-API-Key", k), None),
            Cred::Oauth { tokens, .. } => (r.set("Authorization", &format!("Bearer {}", tokens.access)), Some(tokens.access.clone())),
        }
    }

    fn send(&self, method: &str, url: &str, q: &[(&str, String)], body: Body) -> Result<ureq::Response, Err> {
        self.send_as(method, url, q, body, "application/json", None)
    }

    fn send_as(&self, method: &str, url: &str, q: &[(&str, String)], body: Body, accept: &str, timeout: Option<Duration>) -> Result<ureq::Response, Err> {
        for attempt in 0..2 {
            self.fresh()?;
            let (r, token) = self.with_auth(self.agent.request(method, url));
            let mut r = r.set("Accept", accept);
            if let Some(t) = timeout {
                r = r.timeout(t);
            }
            for (k, v) in q {
                r = r.query(k, v);
            }
            let res = match &body {
                Body::None => r.call(),
                Body::Json(j) => r.send_json(j.clone()),
                Body::File(path, len) => match std::fs::File::open(path) {
                    Ok(f) => r.set("Content-Type", "application/octet-stream").set("Content-Length", &len.to_string()).send(f),
                    Err(e) => return Err(Err::Net(format!("cannot read {}: {e}", path.display()))),
                },
            };
            match res {
                Ok(x) => return Ok(x),
                Err(ureq::Error::Status(401, _)) if attempt == 0 && token.is_some() => self.refresh(token.as_deref().unwrap_or(""))?, // 401: not processed, safe to retry
                Err(ureq::Error::Status(c, resp)) => return Err(Err::Http(c, err_text(resp))),
                Err(ureq::Error::Transport(t)) => {
                    use ureq::ErrorKind::*;
                    let unsent = matches!(t.kind(), Dns | ConnectionFailed | InvalidUrl | UnknownScheme | InsecureRequestHttpsOnly);
                    return Err(if method == "GET" || unsent { Err::Net(t.to_string()) } else { Err::Ambiguous(t.to_string()) });
                }
            }
        }
        Err(Err::Auth("token rejected after refresh; log in again".into()))
    }

    fn json(&self, method: &str, path: &str, q: &[(&str, String)], body: Body) -> Result<Value, Err> {
        let r = self.send(method, &format!("{}{}", self.base(), path), q, body)?;
        let t = r.into_string().map_err(|e| Err::Parse(e.to_string()))?;
        if t.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&t).map_err(|e| Err::Parse(e.to_string()))
    }

    pub fn get(&self, path: &str, q: &[(&str, String)]) -> Result<Value, Err> {
        self.json("GET", path, q, Body::None)
    }
    pub fn post(&self, path: &str, body: Value) -> Result<Value, Err> {
        self.json("POST", path, &[], Body::Json(body))
    }
    pub fn put(&self, path: &str, body: Value) -> Result<Value, Err> {
        self.json("PUT", path, &[], Body::Json(body))
    }
    pub fn delete(&self, path: &str) -> Result<Value, Err> {
        self.json("DELETE", path, &[], Body::None)
    }
    /// Streams `path` (on the configured Server) into `out`. Credentials go only to the configured origin: a redirect
    /// within it is followed (at most 3 hops), a redirect anywhere else is refused before any request is made to it.
    pub fn stream(&self, path: &str, out: &mut dyn std::io::Write) -> Result<u64, Err> {
        let origin = url::Url::parse(&self.conn.url).map_err(|e| Err::Net(e.to_string()))?;
        let mut url = format!("{}{}", self.base(), path);
        for _ in 0..4 {
            let r = self.send_as("GET", &url, &[], Body::None, "*/*", Some(TRANSFER))?;
            if !(300..400).contains(&r.status()) {
                return std::io::copy(&mut r.into_reader(), out)
                    .map_err(|e| Err::Net(format!("download interrupted: {e}")));
            }
            let loc = r.header("Location").unwrap_or("").to_string();
            let next = url::Url::parse(&url)
                .and_then(|u| u.join(&loc))
                .map_err(|_| {
                    Err::Net(format!("redirect to an invalid location '{}'", clean(&loc)))
                })?;
            let same = next.scheme() == origin.scheme()
                && next.host_str() == origin.host_str()
                && next.port_or_known_default() == origin.port_or_known_default();
            if !same {
                return Err(Err::Redirect(clean(next.host_str().unwrap_or("?"))));
            }
            url = next.to_string();
        }
        Err(Err::Net("too many redirects".into()))
    }

    /// Uploads a file as an anonymous attachment (`POST /uploads.json`) and returns the response (`upload.token`).
    pub fn upload(
        &self,
        filename: &str,
        content_type: Option<&str>,
        file: &std::path::Path,
    ) -> Result<Value, Err> {
        let len = std::fs::metadata(file)
            .map_err(|e| Err::Net(format!("cannot read {}: {e}", file.display())))?
            .len();
        let mut q = vec![("filename", filename.to_string())];
        if let Some(c) = content_type {
            q.push(("content_type", c.to_string()));
        }
        let r = self.send_as(
            "POST",
            &format!("{}/uploads.json", self.base()),
            &q,
            Body::File(file.to_path_buf(), len),
            "application/json",
            Some(TRANSFER),
        )?;
        let t = r.into_string().map_err(|e| Err::Parse(e.to_string()))?;
        serde_json::from_str(&t).map_err(|e| Err::Parse(e.to_string()))
    }

    /// Paged list: returns (items, total_count). Redmine caps one request at 100 rows, so a taller page is fetched in chunks.
    pub fn list(&self, path: &str, key: &str, q: &[(&str, String)], offset: usize, limit: usize) -> Result<(Vec<Value>, usize), Err> {
        let mut items: Vec<Value> = vec![];
        let mut total = 0;
        while items.len() < limit {
            let chunk = (limit - items.len()).min(100);
            let mut qq: Vec<(&str, String)> = q.to_vec();
            qq.push(("offset", (offset + items.len()).to_string()));
            qq.push(("limit", chunk.to_string()));
            let v = self.get(path, &qq)?;
            let got = v[key].as_array().cloned().unwrap_or_default();
            total = v["total_count"].as_u64().map(|x| x as usize).unwrap_or(offset + items.len() + got.len());
            let n = got.len();
            items.extend(got);
            if n < chunk || offset + items.len() >= total {
                break;
            }
        }
        Ok((items, total))
    }
}

enum Body {
    None,
    Json(Value),
    /// A local file sent as the raw request body (reopened on a retry, never held in memory).
    File(std::path::PathBuf, u64),
}

/// Uploads and downloads may run much longer than an API call.
const TRANSFER: Duration = Duration::from_secs(600);

fn err_text(r: ureq::Response) -> String {
    let t = r.into_string().unwrap_or_default();
    if let Ok(v) = serde_json::from_str::<Value>(&t)
        && let Some(a) = v["errors"].as_array() {
            return clean(&a.iter().map(|e| e.as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join("; "));
        }
    if t.trim_start().starts_with('<') { String::new() } else { clean(&t.chars().take(200).collect::<String>()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn a_download_by_id_signs_the_request_for_either_auth_mode() {
        let oauth = Cred::Oauth {
            tokens: auth::parse_tokens("tok").unwrap(),
            secret: None,
            from: cfg::Source::Env("T".into()),
        };
        for (cred, header) in [(Cred::Key("key1".into()), "X-Redmine-API-Key: key1"), (oauth, "Authorization: Bearer tok")] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", l.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let mut c = l.accept().unwrap().0;
                let mut buf = [0; 4096];
                let n = c.read(&mut buf).unwrap();
                c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc").unwrap();
                String::from_utf8_lossy(&buf[..n]).into_owned()
            });
            let conn: Conn = toml::from_str(&format!("name = \"c\"\nurl = \"{url}\"\nauth = \"x\"\nallow_http = true\n")).unwrap();
            let client = Client { conn, agent: ureq::AgentBuilder::new().redirects(0).build(), cred: Mutex::new(cred), keep_env: false };
            let mut out = vec![];
            assert_eq!(client.stream("/attachments/download/31", &mut out).unwrap(), 3);
            let req = server.join().unwrap();
            assert!(req.starts_with("GET /attachments/download/31 ") && req.contains(header), "{req}");
        }
    }
}
