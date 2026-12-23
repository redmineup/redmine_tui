use crate::cfg::{self, Conn};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Clone)]
pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_at: u64, // 0 = unknown
    /// The scopes the Server granted, as it listed them with the token; None for tokens stored before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl Tokens {
    pub fn scopes(&self) -> Option<Vec<String>> {
        self.scope.as_ref().map(|s| s.split_whitespace().map(String::from).collect())
    }
    pub fn admin_warning(&self) -> Option<&'static str> {
        let admin = self.scopes()?.iter().any(|x| x == "admin");
        admin.then_some("warning: the granted scopes include 'admin': for a Redmine administrator the token has full administrator rights")
    }
}

/// Stores the tokens of a Connection. A very long scope list may not fit the OS store; it is only shown to the user, so the
/// tokens are then kept without it.
pub fn save_tokens(conn: &str, t: &Tokens) -> Result<(), String> {
    let set = |t: &Tokens| cfg::secret_set(conn, "tokens", &serde_json::to_string(t).map_err(|e| e.to_string())?);
    set(t).or_else(|_| set(&Tokens { scope: None, ..t.clone() }))
}

/// Permission names of core Redmine (6.1 to 7.0), the names its OAuth applications use as scopes. `admin` is left out on
/// purpose: it is only requested when the user names it. Asked for together with what the Server publishes, and only
/// through an authorization endpoint that narrows the request to what the application has.
const CORE_SCOPES: &str = "view_project search_project add_project edit_project close_project delete_project select_project_publicity \
select_project_modules view_members manage_members manage_versions add_subprojects manage_public_queries save_queries view_issues \
add_issues edit_issues edit_own_issues copy_issues manage_issue_relations manage_subtasks set_issues_private set_own_issues_private \
add_issue_notes edit_issue_notes edit_own_issue_notes view_private_notes set_notes_private delete_issues view_issue_watchers \
add_issue_watchers delete_issue_watchers import_issues manage_categories view_time_entries log_time edit_time_entries \
edit_own_time_entries manage_project_activities log_time_for_other_users import_time_entries view_news manage_news comment_news \
view_documents add_documents edit_documents delete_documents view_files manage_files view_wiki_pages view_wiki_edits \
export_wiki_pages edit_wiki_pages rename_wiki_pages delete_wiki_pages delete_wiki_pages_attachments view_wiki_page_watchers \
add_wiki_page_watchers delete_wiki_page_watchers protect_wiki_pages manage_wiki view_changesets browse_repository commit_access \
manage_related_issues manage_repository view_messages add_messages edit_messages edit_own_messages delete_messages \
delete_own_messages view_message_watchers add_message_watchers delete_message_watchers manage_boards view_calendar view_gantt";

/// What earlier versions wrote into every new Connection; nobody chose it, so it means "automatic".
const OLD_DEFAULT_SCOPES: &str = "view_issues edit_issues add_issue_notes";

/// The scopes the user fixed for this Connection; None means automatic.
pub fn fixed_scopes(c: &Conn) -> Option<&str> {
    let s = c.scopes.trim();
    (!s.is_empty() && s != OLD_DEFAULT_SCOPES).then_some(s)
}

/// A scope list typed or pasted by the user (spaces, commas or new lines), sorted, so it never equals the old default.
pub fn parse_scopes(s: &str) -> Result<String, String> {
    let mut v: Vec<&str> = s.split(|c: char| c.is_whitespace() || c == ',').filter(|x| !x.is_empty()).collect();
    if let Some(bad) = v.iter().find(|x| !scope_name(x)) {
        return Err(format!("'{bad}' is not a scope: use permission names such as view_issues, separated by spaces"));
    }
    v.sort_unstable();
    v.dedup();
    Ok(v.join(" "))
}

fn scope_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Where the browser is sent and what is asked for there.
#[derive(Debug, Clone, PartialEq)]
pub struct Grant {
    endpoint: String,
    pub scopes: String,
}

/// How this Connection can log in. `Ok(None)`: the scopes are automatic, but the Server does not publish an authorization
/// endpoint that narrows them, and plain Redmine refuses a request naming one scope too many: the user has to choose
/// between the application page (`passive`) and a list from the administrator. `Err` is a connection problem.
pub fn grant(c: &Conn) -> Result<Option<Grant>, String> {
    let own = format!("{}/oauth/authorize", c.url.trim_end_matches('/'));
    if c.passive {
        return Ok(Some(Grant { endpoint: own, scopes: String::new() }));
    }
    if let Some(s) = fixed_scopes(c) {
        return Ok(Some(Grant { endpoint: own, scopes: s.to_string() }));
    }
    let url = format!("{}/.well-known/oauth-authorization-server", c.url.trim_end_matches('/'));
    let agent = crate::proxy::agent(&c.url).timeout(Duration::from_secs(20)).redirects(0).build();
    let meta = match agent.get(&url).call() {
        Ok(r) => r.into_string().ok().and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok()),
        Err(ureq::Error::Status(code, _)) if code == 429 || code >= 500 => return Err(format!("the Server answered HTTP {code}, try again later")),
        Err(ureq::Error::Status(..)) => None,
        Err(ureq::Error::Transport(t)) => return Err(format!("connection error: {t}")),
    };
    Ok(meta.and_then(|m| narrowing(&c.url, &m)))
}

/// The published authorization endpoint, when it is this Server's own and not plain `/oauth/authorize` (which does not
/// narrow the scopes). An endpoint elsewhere is ignored: the user is never sent to another host on the Server's word.
fn narrowing(base: &str, meta: &serde_json::Value) -> Option<Grant> {
    let base = url::Url::parse(base.trim_end_matches('/')).ok()?;
    let e = url::Url::parse(meta["authorization_endpoint"].as_str()?).ok()?;
    let root = base.path().trim_end_matches('/');
    let rest = e.path().strip_prefix(root)?;
    if e.origin() != base.origin() || !rest.starts_with('/') || rest.trim_end_matches('/') == "/oauth/authorize" {
        return None;
    }
    let mut v: Vec<&str> = CORE_SCOPES.split_whitespace().collect();
    v.extend(meta["scopes_supported"].as_array()?.iter().filter_map(|x| x.as_str()).filter(|x| scope_name(x) && *x != "admin"));
    v.sort_unstable();
    v.dedup();
    Some(Grant { endpoint: e.to_string(), scopes: v.join(" ") })
}

/// Tokens as stored in the keyring or `REDMINE_OAUTH_TOKENS_<CONN>`: the JSON of `Tokens`, or a bare access token.
pub fn parse_tokens(s: &str) -> Option<Tokens> {
    let s = s.trim();
    if s.starts_with('{') {
        return serde_json::from_str(s).ok();
    }
    (!s.is_empty()).then(|| Tokens { access: s.to_string(), refresh: None, expires_at: 0, scope: None })
}

fn rand_b64(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    B64.encode(b)
}

fn auth_url(c: &Conn, g: &Grant, state: &str, challenge: &str) -> Result<String, String> {
    let mut u = url::Url::parse(&g.endpoint).map_err(|e| format!("bad URL: {e}"))?;
    u.query_pairs_mut()
        .append_pair("client_id", &c.client_id)
        .append_pair("redirect_uri", &cfg::redirect_uri(c))
        .append_pair("response_type", "code")
        .append_pair("scope", &g.scopes)
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256");
    Ok(u.to_string())
}

/// The Server knows the client ID (it let the user authorize) but not the secret that came with it, or none came.
pub const BAD_CLIENT: &str = "the Server wants a client secret for this application, and it is missing or wrong. Either store the secret, or have the application made non-confidential on the Server (oauth_applications.confidential = false)";

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let b = r.into_string().unwrap_or_default();
            if b.contains("\"invalid_client\"") {
                return BAD_CLIENT.into();
            }
            format!("token endpoint HTTP {code}: {}", b.chars().take(200).collect::<String>())
        }
        ureq::Error::Transport(t) => format!("connection error: {t}"),
    }
}

fn token_request(c: &Conn, secret: Option<&str>, form: &[(&str, &str)]) -> Result<Tokens, String> {
    let url = format!("{}/oauth/token", c.url.trim_end_matches('/'));
    let agent = crate::proxy::agent(&c.url).timeout(Duration::from_secs(20)).redirects(0).build();
    let mut f = vec![("client_id", c.client_id.as_str())];
    if let Some(s) = secret {
        f.push(("client_secret", s));
    }
    f.extend_from_slice(form);
    let v: serde_json::Value = agent.post(&url).send_form(&f).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
    let access = v["access_token"].as_str().ok_or("no access_token in response")?.to_string();
    let expires_at = v["expires_in"].as_u64().map(|s| cfg::now() + s).unwrap_or(0);
    Ok(Tokens { access, refresh: v["refresh_token"].as_str().map(String::from), expires_at, scope: v["scope"].as_str().map(crate::rm::clean) })
}

pub fn refresh(c: &Conn, secret: Option<&str>, t: &Tokens) -> Result<Tokens, String> {
    let r = t.refresh.as_deref().ok_or("no refresh token")?;
    let mut n = token_request(c, secret, &[("grant_type", "refresh_token"), ("refresh_token", r)])?;
    if n.refresh.is_none() {
        n.refresh = t.refresh.clone();
    }
    if n.scope.is_none() {
        n.scope = t.scope.clone();
    }
    Ok(n)
}

/// Whether the Server has the OAuth routes (Redmine 6.1+): `/oauth/authorize` answers something other than 404.
/// `Err` is a connection problem, not an answer.
pub fn server_supports_oauth(c: &Conn) -> Result<bool, String> {
    let url = format!("{}/oauth/authorize", c.url.trim_end_matches('/'));
    let agent = crate::proxy::agent(&c.url).timeout(Duration::from_secs(20)).redirects(0).build();
    match agent.get(&url).call() {
        Ok(_) => Ok(true),
        Err(ureq::Error::Status(404, _)) => Ok(false),
        Err(ureq::Error::Status(..)) => Ok(true),
        Err(ureq::Error::Transport(t)) => Err(format!("connection error: {t}")),
    }
}

/// Gives the authorization code the user pasted (out-of-band mode only); polls `cancel` while it waits.
pub type CodeReader<'a> = &'a dyn Fn(&AtomicBool) -> Result<String, String>;

/// Runs the authorization-code flow for a `grant`: waits on the loopback listener (or, for an out-of-band Connection, for
/// the pasted code) and exchanges the code. Blocks up to 3 minutes. `announce` gets the URL and the redirect address;
/// `open_browser` false (headless) only announces.
pub fn login(c: &Conn, g: &Grant, secret: Option<&str>, cancel: Arc<AtomicBool>, announce: impl Fn(String, String), open_browser: bool, read_code: CodeReader) -> Result<Tokens, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into()); // while the Server was asked for the grant: do not open a browser any more
    }
    let mut c = c.clone();
    let l = if c.oob {
        None
    } else {
        let l = listen(&c)?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        c.port = l.local_addr().map_err(|e| e.to_string())?.port();
        Some(l)
    };
    let c = &c;
    let verifier = rand_b64(32);
    let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
    let state = rand_b64(16);
    // passive: the user presses Authorize on the application page (the redirect, or for `oob` the shown code, comes from there); no state or challenge exists to send or check
    let passive = c.passive;
    let url = if passive { format!("{}/oauth/applications", c.url.trim_end_matches('/')) } else { auth_url(c, g, &state, &challenge)? };
    announce(url.clone(), cfg::redirect_uri(c));
    if open_browser && !passive {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let _ = std::process::Command::new(opener).arg(&url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
    }

    let redirect = cfg::redirect_uri(c);
    let (code, browser) = match &l {
        Some(l) => loopback_code(l, &cancel, (!passive).then_some(state.as_str())).map(|(c, s)| (c, Some(s)))?,
        None => {
            let pasted = read_code(&cancel)?;
            let code = pasted.trim().trim_start_matches("Authorization code:").trim().to_string();
            if code.is_empty() {
                return Err("empty authorization code".into());
            }
            (code, None)
        }
    };
    let mut form = vec![("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", &redirect)];
    if !passive {
        form.push(("code_verifier", &verifier));
    }
    let r = token_request(c, secret, &form);
    // the browser waits for this: a code alone is not a login yet
    if let Some(mut s) = browser {
        match &r {
            Ok(_) => reply(&mut s, "200 OK", "redmine_tui: logged in"),
            Err(_) => reply(&mut s, "502 Bad Gateway", "redmine_tui: login failed, the reason is shown there"),
        }
    }
    r
}

fn reply(s: &mut TcpStream, code: &str, msg: &str) {
    let body = format!("<html><body><h3>{msg}</h3>You can close this tab.</body></html>");
    let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

/// The Connection's loopback port. A busy default port is replaced by a free one: Redmine ignores the port of a
/// 127.0.0.1 redirect (RFC 8252). Not for a port the user chose (it may be forwarded) nor for the application page, whose
/// link carries the registered port.
fn listen(c: &Conn) -> Result<TcpListener, String> {
    let port = if c.port == 0 { cfg::DEFAULT_PORT } else { c.port };
    match TcpListener::bind(("127.0.0.1", port)) {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && port == cfg::DEFAULT_PORT && !c.passive => {
            TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("cannot listen on 127.0.0.1: {e}"))
        }
        r => r.map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e}")),
    }
}

/// Waits on the loopback listener for the redirect to `/callback` and returns its `code` with the browser's connection, still to be answered.
fn loopback_code(l: &TcpListener, cancel: &AtomicBool, state: Option<&str>) -> Result<(String, TcpStream), String> {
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
            Some(code) => return Ok((code.clone(), s)),
            None => reply(&mut s, "400 Bad Request", "Missing code"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conn(scopes: &str) -> Conn {
        Conn { url: "https://r.example/redmine".into(), client_id: "cid".into(), scopes: scopes.into(), ..Default::default() }
    }

    #[test]
    fn only_a_list_somebody_chose_is_fixed() {
        assert_eq!(fixed_scopes(&conn("")), None);
        assert_eq!(fixed_scopes(&conn(OLD_DEFAULT_SCOPES)), None);
        assert_eq!(fixed_scopes(&conn("view_issues")), Some("view_issues"));
        // the same three names given by the user stay a choice
        let pasted = parse_scopes("view_issues, edit_issues\nadd_issue_notes").unwrap();
        assert_eq!(fixed_scopes(&conn(&pasted)), Some("add_issue_notes edit_issues view_issues"));
        assert!(parse_scopes("View issues").is_err());
    }

    #[test]
    fn a_narrowing_endpoint_gets_every_known_scope_but_admin() {
        let m = json!({"authorization_endpoint": "https://r.example/redmine/mcp/authorize", "scopes_supported": ["view_deals", "view_issues", "admin", "x&y"]});
        let g = narrowing("https://r.example/redmine/", &m).unwrap();
        let v: Vec<&str> = g.scopes.split(' ').collect();
        assert_eq!(g.endpoint, "https://r.example/redmine/mcp/authorize");
        assert!(v.contains(&"view_deals") && v.contains(&"log_time"));
        assert!(!v.contains(&"admin") && !v.contains(&"x&y"));
        assert_eq!(v.iter().filter(|x| **x == "view_issues").count(), 1);
    }

    #[test]
    fn plain_and_foreign_endpoints_are_not_used() {
        for e in ["https://r.example/redmine/oauth/authorize", "https://evil.example/redmine/mcp/authorize", "http://r.example/redmine/mcp/authorize", "https://r.example/other/authorize", "https://r.example/redmineX/authorize"] {
            assert_eq!(narrowing("https://r.example/redmine", &json!({"authorization_endpoint": e, "scopes_supported": []})), None, "{e}");
        }
    }

    #[test]
    fn a_busy_default_port_is_replaced_but_a_chosen_one_is_not() {
        let busy = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let c = Conn { port: busy.local_addr().unwrap().port(), ..conn("") };
        assert!(listen(&c).is_err());
        let _default = TcpListener::bind(("127.0.0.1", cfg::DEFAULT_PORT)); // ours or somebody else's: busy either way
        assert!(listen(&conn("")).is_ok());
        assert!(listen(&Conn { passive: true, ..conn("") }).is_err());
    }

    #[test]
    fn tokens_stored_before_scopes_were_kept_still_load() {
        assert_eq!(parse_tokens(r#"{"access":"a","refresh":null,"expires_at":0}"#).unwrap().scopes(), None);
    }
}
