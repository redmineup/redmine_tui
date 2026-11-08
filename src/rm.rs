use crate::auth::{self, Tokens};
use crate::cfg::{self, Conn};
use serde_json::Value;
use std::cell::RefCell;
use std::time::Duration;

#[derive(Debug)]
pub enum Err {
    Http(u16, String), // server answered
    Net(String),       // request never reached the server / local problem
    Ambiguous(String), // non-idempotent write may or may not have been applied
    Auth(String),
    Parse(String),
}

impl std::fmt::Display for Err {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Err::Http(403, _) => write!(f, "permission denied (HTTP 403)"),
            Err::Http(c, b) if b.is_empty() => write!(f, "server error HTTP {c}"),
            Err::Http(c, b) => write!(f, "HTTP {c}: {b}"),
            Err::Net(e) => write!(f, "connection problem: {e}"),
            Err::Ambiguous(e) => write!(f, "no answer ({e}); the write may or may not have been applied"),
            Err::Auth(e) => write!(f, "authentication: {e}"),
            Err::Parse(e) => write!(f, "invalid response: {e}"),
        }
    }
}

enum Cred {
    Key(String),
    Oauth { tokens: Tokens, secret: String },
}

pub struct Client {
    pub conn: Conn,
    agent: ureq::Agent,
    cred: RefCell<Cred>,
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
        let u = url::Url::parse(&conn.url).map_err(|e| format!("bad URL: {e}"))?;
        let local = matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
        if u.scheme() != "https" && !(conn.allow_http && local) {
            return Err("HTTPS required (plain http only allowed for localhost with allow_http)".into());
        }
        let cred = if conn.auth == "apikey" {
            Cred::Key(cfg::secret_get(&conn.name, "api_key").ok_or("no API key stored; edit the connection")?)
        } else {
            let tokens: Tokens = cfg::secret_get(&conn.name, "tokens")
                .and_then(|t| serde_json::from_str(&t).ok())
                .ok_or("not logged in; press l in Connections")?;
            let secret = cfg::secret_get(&conn.name, "client_secret").ok_or("no client secret stored")?;
            Cred::Oauth { tokens, secret }
        };
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(25))
            .redirects(0)
            .build();
        Ok(Client { conn: conn.clone(), agent, cred: RefCell::new(cred) })
    }

    fn base(&self) -> &str {
        self.conn.url.trim_end_matches('/')
    }

    fn refresh(&self) -> Result<(), Err> {
        let mut c = self.cred.borrow_mut();
        if let Cred::Oauth { tokens, secret } = &mut *c {
            let n = auth::refresh(&self.conn, secret, tokens).map_err(Err::Auth)?;
            let _ = cfg::secret_set(&self.conn.name, "tokens", &serde_json::to_string(&n).unwrap_or_default());
            *tokens = n;
        }
        Ok(())
    }

    fn fresh(&self) -> Result<(), Err> {
        let due = matches!(&*self.cred.borrow(), Cred::Oauth { tokens, .. } if tokens.expires_at != 0 && cfg::now() + 60 > tokens.expires_at);
        if due { self.refresh() } else { Ok(()) }
    }

    fn with_auth(&self, r: ureq::Request) -> ureq::Request {
        match &*self.cred.borrow() {
            Cred::Key(k) => r.set("X-Redmine-API-Key", k),
            Cred::Oauth { tokens, .. } => r.set("Authorization", &format!("Bearer {}", tokens.access)),
        }
    }

    fn is_oauth(&self) -> bool {
        matches!(&*self.cred.borrow(), Cred::Oauth { .. })
    }

    fn send(&self, method: &str, url: &str, q: &[(&str, String)], body: Body) -> Result<ureq::Response, Err> {
        for attempt in 0..2 {
            self.fresh()?;
            let mut r = self.with_auth(self.agent.request(method, url)).set("Accept", "application/json");
            for (k, v) in q {
                r = r.query(k, v);
            }
            let res = match &body {
                Body::None => r.call(),
                Body::Json(j) => r.send_json(j.clone()),
            };
            match res {
                Ok(x) => return Ok(x),
                Err(ureq::Error::Status(401, _)) if attempt == 0 && self.is_oauth() => self.refresh()?, // 401: not processed, safe to retry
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
    pub fn put(&self, path: &str, body: Value) -> Result<Value, Err> {
        self.json("PUT", path, &[], Body::Json(body))
    }
    /// Only follows URLs on the configured host, so credentials never go elsewhere.
    pub fn download(&self, url: &str, dest: &std::path::Path) -> Result<u64, Err> {
        let (a, b) = (url::Url::parse(url).ok(), url::Url::parse(&self.conn.url).ok());
        match (a, b) {
            (Some(a), Some(b)) if a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default() => {}
            _ => return Err(Err::Net("attachment URL is on a different host; refusing to send credentials".into())),
        }
        let r = self.send("GET", url, &[], Body::None)?;
        let mut f = std::fs::File::create(dest).map_err(|e| Err::Net(e.to_string()))?;
        std::io::copy(&mut r.into_reader(), &mut f).map_err(|e| Err::Net(e.to_string()))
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
}

fn err_text(r: ureq::Response) -> String {
    let t = r.into_string().unwrap_or_default();
    if let Ok(v) = serde_json::from_str::<Value>(&t) {
        if let Some(a) = v["errors"].as_array() {
            return clean(&a.iter().map(|e| e.as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join("; "));
        }
    }
    if t.trim_start().starts_with('<') { String::new() } else { clean(&t.chars().take(200).collect::<String>()) }
}
