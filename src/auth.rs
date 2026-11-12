use crate::cfg::{self, Conn};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Clone)]
pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_at: u64, // 0 = unknown
}

/// Tokens as stored in the keyring or `REDMINE_OAUTH_TOKENS_<CONN>`: the JSON of `Tokens`, or a bare access token.
pub fn parse_tokens(s: &str) -> Option<Tokens> {
    let s = s.trim();
    if s.starts_with('{') {
        return serde_json::from_str(s).ok();
    }
    (!s.is_empty()).then(|| Tokens { access: s.to_string(), refresh: None, expires_at: 0 })
}

fn rand_b64(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    B64.encode(b)
}

pub fn auth_url(c: &Conn, state: &str, challenge: &str) -> String {
    let mut u = url::Url::parse(&format!("{}/oauth/authorize", c.url.trim_end_matches('/'))).unwrap();
    u.query_pairs_mut()
        .append_pair("client_id", &c.client_id)
        .append_pair("redirect_uri", &cfg::redirect_uri(c))
        .append_pair("response_type", "code")
        .append_pair("scope", &c.scopes)
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256");
    u.to_string()
}

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let b = r.into_string().unwrap_or_default();
            format!("token endpoint HTTP {code}: {}", b.chars().take(200).collect::<String>())
        }
        ureq::Error::Transport(t) => format!("connection error: {t}"),
    }
}

fn token_request(c: &Conn, secret: &str, form: &[(&str, &str)]) -> Result<Tokens, String> {
    let url = format!("{}/oauth/token", c.url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).redirects(0).build();
    let mut f = vec![("client_id", c.client_id.as_str()), ("client_secret", secret)];
    f.extend_from_slice(form);
    let v: serde_json::Value = agent.post(&url).send_form(&f).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
    let access = v["access_token"].as_str().ok_or("no access_token in response")?.to_string();
    let expires_at = v["expires_in"].as_u64().map(|s| cfg::now() + s).unwrap_or(0);
    Ok(Tokens { access, refresh: v["refresh_token"].as_str().map(String::from), expires_at })
}

pub fn refresh(c: &Conn, secret: &str, t: &Tokens) -> Result<Tokens, String> {
    let r = t.refresh.as_deref().ok_or("no refresh token")?;
    let mut n = token_request(c, secret, &[("grant_type", "refresh_token"), ("refresh_token", r)])?;
    if n.refresh.is_none() {
        n.refresh = t.refresh.clone();
    }
    Ok(n)
}

/// Whether the Server has the OAuth routes (Redmine 6.1+): `/oauth/authorize` answers something other than 404.
/// `Err` is a connection problem, not an answer.
pub fn server_supports_oauth(c: &Conn) -> Result<bool, String> {
    let url = format!("{}/oauth/authorize", c.url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).redirects(0).build();
    match agent.get(&url).call() {
        Ok(_) => Ok(true),
        Err(ureq::Error::Status(404, _)) => Ok(false),
        Err(ureq::Error::Status(..)) => Ok(true),
        Err(ureq::Error::Transport(t)) => Err(format!("connection error: {t}")),
    }
}

/// Opens the browser, waits on the loopback listener, exchanges the code. Blocks up to 3 minutes.
pub fn login(c: &Conn, secret: &str, cancel: Arc<AtomicBool>, announce: impl Fn(String)) -> Result<Tokens, String> {
    login_with(c, secret, cancel, announce, true)
}

/// `open_browser` false (headless): only `announce` the authorization URL and wait for the redirect to the loopback port.
pub fn login_with(c: &Conn, secret: &str, cancel: Arc<AtomicBool>, announce: impl Fn(String), open_browser: bool) -> Result<Tokens, String> {
    let port = if c.port == 0 { 53682 } else { c.port };
    let l = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e}"))?;
    l.set_nonblocking(true).map_err(|e| e.to_string())?;
    let verifier = rand_b64(32);
    let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
    let state = rand_b64(16);
    let url = auth_url(c, &state, &challenge);
    announce(url.clone());
    if open_browser {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let _ = std::process::Command::new(opener).arg(&url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
    }

    let deadline = Instant::now() + Duration::from_secs(180);
    let code = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        if Instant::now() > deadline {
            return Err("timed out waiting for browser authorization".into());
        }
        let Ok((mut s, _)) = l.accept() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let _ = s.set_nonblocking(false);
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 8192];
        let n = s.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        let path = req.lines().next().and_then(|l| l.split(' ').nth(1)).unwrap_or("/").to_string();
        let parsed = url::Url::parse(&format!("http://127.0.0.1{path}")).ok();
        let reply = |s: &mut std::net::TcpStream, code: &str, msg: &str| {
            let body = format!("<html><body><h3>{msg}</h3>You can close this tab.</body></html>");
            let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        };
        let Some(u) = parsed.filter(|u| u.path() == "/callback") else {
            reply(&mut s, "404 Not Found", "Not found");
            continue;
        };
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        if q.get("state") != Some(&state) {
            reply(&mut s, "400 Bad Request", "State mismatch");
            continue;
        }
        if let Some(e) = q.get("error") {
            reply(&mut s, "400 Bad Request", "Authorization denied");
            return Err(format!("authorization error: {e} {}", q.get("error_description").cloned().unwrap_or_default()));
        }
        match q.get("code") {
            Some(code) => {
                reply(&mut s, "200 OK", "herdr-redmine: authorized");
                break code.clone();
            }
            None => reply(&mut s, "400 Bad Request", "Missing code"),
        }
    };
    token_request(
        c,
        secret,
        &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &cfg::redirect_uri(c)), ("code_verifier", &verifier)],
    )
}
