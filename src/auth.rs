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

fn token_request(c: &Conn, secret: Option<&str>, form: &[(&str, &str)]) -> Result<Tokens, String> {
    let url = format!("{}/oauth/token", c.url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).redirects(0).build();
    let mut f = vec![("client_id", c.client_id.as_str())];
    if let Some(s) = secret {
        f.push(("client_secret", s));
    }
    f.extend_from_slice(form);
    let v: serde_json::Value = agent.post(&url).send_form(&f).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
    let access = v["access_token"].as_str().ok_or("no access_token in response")?.to_string();
    let expires_at = v["expires_in"].as_u64().map(|s| cfg::now() + s).unwrap_or(0);
    Ok(Tokens { access, refresh: v["refresh_token"].as_str().map(String::from), expires_at })
}

pub fn refresh(c: &Conn, secret: Option<&str>, t: &Tokens) -> Result<Tokens, String> {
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

/// Gives the authorization code the user pasted (out-of-band mode only); polls `cancel` while it waits.
pub type CodeReader<'a> = &'a dyn Fn(&AtomicBool) -> Result<String, String>;

/// Opens the browser, waits on the loopback listener (or, for an out-of-band Connection, for the pasted code), exchanges the code. Blocks up to 3 minutes.
pub fn login(c: &Conn, secret: Option<&str>, cancel: Arc<AtomicBool>, announce: impl Fn(String), read_code: CodeReader) -> Result<Tokens, String> {
    login_with(c, secret, cancel, announce, true, read_code)
}

/// `open_browser` false (headless): only `announce` the authorization URL and wait for the redirect to the loopback port.
pub fn login_with(c: &Conn, secret: Option<&str>, cancel: Arc<AtomicBool>, announce: impl Fn(String), open_browser: bool, read_code: CodeReader) -> Result<Tokens, String> {
    let l = if c.oob {
        None
    } else {
        let port = if c.port == 0 { 53682 } else { c.port };
        let l = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e}"))?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        Some(l)
    };
    let verifier = rand_b64(32);
    let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
    let state = rand_b64(16);
    // passive: the user presses Authorize on the application page (the redirect, or for `oob` the shown code, comes from there); no state or challenge exists to send or check
    let passive = c.passive;
    let url = if passive { format!("{}/oauth/applications", c.url.trim_end_matches('/')) } else { auth_url(c, &state, &challenge) };
    announce(url.clone());
    if open_browser && !passive {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let _ = std::process::Command::new(opener).arg(&url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
    }

    let redirect = cfg::redirect_uri(c);
    let code = match &l {
        Some(l) => loopback_code(l, &cancel, (!passive).then_some(state.as_str()))?,
        None => {
            let pasted = read_code(&cancel)?;
            let code = pasted.trim().trim_start_matches("Authorization code:").trim().to_string();
            if code.is_empty() {
                return Err("empty authorization code".into());
            }
            code
        }
    };
    let mut form = vec![("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", &redirect)];
    if !passive {
        form.push(("code_verifier", &verifier));
    }
    token_request(c, secret, &form)
}

/// Waits on the loopback listener for the redirect to `/callback` and returns its `code`.
fn loopback_code(l: &TcpListener, cancel: &AtomicBool, state: Option<&str>) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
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
        if state.is_some() && q.get("state").map(String::as_str) != state {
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
                return Ok(code.clone());
            }
            None => reply(&mut s, "400 Bad Request", "Missing code"),
        }
    }
}
