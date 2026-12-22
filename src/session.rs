//! Session layer for P0-2: resolves profile and Connection, enforces policy before any network access,
//! maps transport failures to stable error codes. Adapters call `run_paged`; no printing here.
use crate::auth;
use crate::cfg::{self, Cfg, Conn};
use crate::ops::{self, Error, LoginOpts, NewConnection, Request};
use crate::policy::{self, Profile};
use crate::rm::{self, Client};
use serde_json::{Value, json};

pub struct Ctx {
    pub profile: Option<String>,
    pub connection: Option<String>,
    pub dry_run: bool,
}

/// Entry point for adapters: policy, Connection, execution; also returns the Server's total count for server-paged lists.
pub fn run_paged(req: &Request, ctx: &Ctx) -> Result<(Value, Option<usize>), Error> {
    let env = std::env::var("REDMINE_TUI_PROFILE").ok();
    run_out_with(req, ctx, &mut Cfg::load(), env.as_deref())
}

/// One Redmine REST call for the extension broker, under the caller's Connection. The path was already checked against
/// the broker allowlist; the policy for writes was checked before the extension started.
pub fn rest_call(
    ctx: &Ctx,
    method: &str,
    path: &str,
    query: &[(&str, String)],
    body: Option<Value>,
) -> Result<Value, Error> {
    CLIENT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().is_none_or(|(n, _)| *n != ctx.connection) {
            let cfg = Cfg::load();
            *slot = Some((
                ctx.connection.clone(),
                client(pick(&cfg, ctx.connection.as_deref())?)?,
            ));
        }
        let cl = &slot.as_ref().expect("just set").1;
        let body = body.unwrap_or_else(|| json!({}));
        let r = match method {
            "GET" => cl.get(path, query),
            "POST" => cl.post(path, body),
            "PUT" => cl.put(path, body),
            _ => cl.delete(path),
        };
        r.map_err(|e| map_err(e, method != "GET"))
    })
}

thread_local! {
    /// The client of the extension run in progress on this thread: one run makes dozens of broker reads, and building a
    /// client each time re-reads the configuration and the credential from the keyring.
    static CLIENT: std::cell::RefCell<Option<(Option<String>, Client)>> = const { std::cell::RefCell::new(None) };
}

/// Drops the cached client; called when an extension run starts and ends, so a changed credential is never reused.
pub fn forget_client() {
    CLIENT.with(|c| *c.borrow_mut() = None);
}

fn run_out_with(
    req: &Request,
    ctx: &Ctx,
    cfg: &mut Cfg,
    env_profile: Option<&str>,
) -> Result<(Value, Option<usize>), Error> {
    if req.is_extension() {
        return crate::ext::execute(req, ctx, env_profile).map(|v| (v, None));
    }
    if let Request::Batch {
        input,
        concurrency,
        max_requests,
    } = req
    {
        let profile = policy::resolve(ctx.profile.as_deref(), env_profile)?;
        let spec = ops::REGISTRY
            .iter()
            .find(|s| s.name == req.name())
            .ok_or_else(|| {
                Error::new("unknown_capability", "operation not in registry", 4, false)
            })?;
        policy::check(profile, spec)?;
        let conn = pick(cfg, ctx.connection.as_deref())?;
        // OAuth tokens refresh in place and are not shared between clients, so those Connections run one item at a time.
        let concurrency = if conn.auth == "apikey" {
            *concurrency
        } else {
            1
        };
        let opts = crate::batch::Opts {
            concurrency,
            max_requests: *max_requests,
        };
        let make = || client(conn).map(|c| Box::new(c) as Box<dyn crate::reads::Api>);
        return crate::batch::run(input, &opts, profile, &make).map(|v| (v, None));
    }
    if !req.is_read() {
        return run_with(req, ctx, cfg, env_profile).map(|v| (v, None));
    }
    let profile = policy::resolve(ctx.profile.as_deref(), env_profile)?;
    let Some(spec) = ops::REGISTRY.iter().find(|s| s.name == req.name()) else {
        return Err(Error::new(
            "unknown_capability",
            "operation not in registry",
            4,
            false,
        ));
    };
    policy::check(profile, spec)?;
    crate::reads::execute(&client(pick(cfg, ctx.connection.as_deref())?)?, req)
}

fn run_with(
    req: &Request,
    ctx: &Ctx,
    cfg: &mut Cfg,
    env_profile: Option<&str>,
) -> Result<Value, Error> {
    let profile = policy::resolve(ctx.profile.as_deref(), env_profile)?;
    let Some(spec) = ops::REGISTRY.iter().find(|s| s.name == req.name()) else {
        return Err(Error::new(
            "unknown_capability",
            "operation not in registry",
            4,
            false,
        ));
    };
    policy::check(profile, spec)?;
    if req.is_local() {
        let mut v = crate::ext::discover(req, &cfg::dir())?;
        if matches!(req, Request::Capabilities) {
            annotate_policy(&mut v, profile);
        }
        return Ok(v);
    }
    if req.is_issue_write() {
        crate::writes::precheck(req)?;
    }
    if req.is_resource_write() {
        crate::resources::precheck(req)?;
    }
    if let (Request::ConnectionAdd(n), true) = (req, ctx.dry_run) {
        let c = new_connection(cfg, n)?;
        return Ok(
            json!({"dry_run": true, "guaranteed": false, "profile": profile.name(), "would_add": describe(&c, cfg)}),
        );
    }
    if policy::is_write(spec) && ctx.dry_run {
        return dry_run(req, profile, || {
            pick(cfg, ctx.connection.as_deref()).and_then(client)
        });
    }
    let conn = || pick(cfg, ctx.connection.as_deref());
    match req {
        Request::ConnectionList => Ok(Value::Array(
            cfg.connections
                .iter()
                .chain(cfg.env_conn.iter().filter(|e| cfg.conn(&e.name).is_none()))
                .map(|c| describe(c, cfg))
                .collect(),
        )),
        Request::ConnectionCurrent => Ok(describe(conn()?, cfg)),
        Request::ConnectionUse { name } => {
            if cfg.conn(name).is_none() {
                return Err(unknown_conn(cfg, name));
            }
            cfg.active = name.clone();
            cfg.save().map_err(config_failed)?;
            Ok(json!({"active": name}))
        }
        Request::AuthStatus => auth_status(conn()?),
        Request::ConnectionAdd(n) => connection_add(cfg, n),
        Request::AuthLogin(o) => {
            let c = conn()?.clone();
            login_and_remember(cfg, &c, o)
        }
        Request::AuthLogout => auth_logout(conn()?),
        Request::UserMe => user_me(&client(conn()?)?),
        r if r.is_issue_write() => crate::writes::execute(&client(conn()?)?, r),
        r if r.is_resource_write() => crate::resources::execute_write(&client(conn()?)?, r),
        _ => unreachable!("reads and local operations are routed before this match"),
    }
}

/// Fills the `policy` state of `capabilities` from the profile in force: `allowed` or `denied` for a known permission.
/// `server` and `authorization` stay `unknown`: nothing here asks the Server.
fn annotate_policy(v: &mut Value, profile: Profile) {
    v["profile"] = json!(profile.name());
    for op in v["operations"].as_array_mut().into_iter().flatten() {
        if let Some(perm) = op["permission"].as_str() {
            op["policy"] = json!(if profile.allows(perm) {
                "allowed"
            } else {
                "denied"
            });
        }
    }
}

fn names(cfg: &Cfg) -> Value {
    json!({"allowed": cfg.connections.iter().map(|c| c.name.clone()).collect::<Vec<_>>()})
}

fn unknown_conn(cfg: &Cfg, name: &str) -> Error {
    let mut e = Error::validation("unknown_connection", &format!("no connection '{name}'"));
    e.details = names(cfg);
    e
}

fn pick<'a>(cfg: &'a Cfg, flag: Option<&str>) -> Result<&'a Conn, Error> {
    // The env-only Connection (REDMINE_URL) is the default when set; a saved Connection of the same name wins when named.
    if let Some(n) = flag {
        if let Some(c) = cfg.conn(n) {
            return Ok(c);
        }
        if let Some(c) = cfg.env_conn.as_ref().filter(|c| c.name == n) {
            return Ok(c);
        }
        return Err(unknown_conn(cfg, n));
    }
    if let Some(c) = &cfg.env_conn {
        return Ok(c);
    }
    let name = &cfg.active;
    if name.is_empty() {
        let mut e = Error::validation(
            "no_connection",
            "no active connection; pass --connection or run 'connection use'",
        );
        e.details = names(cfg);
        return Err(e);
    }
    cfg.conn(name).ok_or_else(|| unknown_conn(cfg, name))
}

/// Never includes secrets or credential values.
fn describe(c: &Conn, cfg: &Cfg) -> Value {
    let active = match &cfg.env_conn {
        Some(e) => e.name == c.name,
        None => c.name == cfg.active,
    };
    json!({"name": c.name, "url": c.url, "auth": c.auth, "active": active})
}

fn client(c: &Conn) -> Result<Client, Error> {
    Client::new(c).map_err(|m| {
        Error::new(
            "no_credentials",
            &format!("connection '{}': {m}", c.name),
            3,
            false,
        )
    })
}

/// Where a credential comes from and its state; never a value. OAuth adds the token expiry and whether a refresh is possible.
fn credentials(c: &Conn) -> Value {
    let src = |s: &cfg::Source| match s {
        cfg::Source::Env(v) => json!({"source": "env", "variable": v}),
        cfg::Source::Keyring => json!({"source": "keyring"}),
    };
    if c.auth == "apikey" {
        return match cfg::credential(&c.name, "api_key") {
            Some((_, s)) => {
                let mut o = src(&s);
                o["state"] = json!("present");
                o
            }
            None => json!({"state": "missing", "variable": cfg::env_vars(&c.name, "api_key")[0]}),
        };
    }
    let tokens = cfg::credential(&c.name, "tokens")
        .and_then(|(t, s)| auth::parse_tokens(&t).map(|t| (t, s)));
    let secret = cfg::credential(&c.name, "client_secret");
    match tokens {
        Some((t, s)) => {
            let mut o = src(&s);
            o["state"] = json!("present");
            if let Some((_, cs)) = secret {
                o["client_secret_source"] = json!(cs.label());
            }
            o["refreshable"] = json!(t.refresh.is_some());
            if t.expires_at != 0 {
                o["expires_at"] = json!(t.expires_at);
                o["expired"] = json!(t.expires_at <= cfg::now());
            }
            if let Some(s) = t.scopes() {
                o["scopes"] = json!(s);
            }
            o
        }
        None => json!({"state": "missing", "tokens_variable": cfg::env_vars(&c.name, "tokens")[0]}),
    }
}

fn oauth_only(c: &Conn) -> Result<(), Error> {
    if c.auth == "oauth" {
        return Ok(());
    }
    Err(Error::validation(
        "not_oauth",
        &format!(
            "connection '{}' uses an API key; login and logout apply to OAuth Connections (Redmine 6.1+)",
            c.name
        ),
    ))
}

/// The variable that supplies tokens for `c` when it is set (a name, never a value).
fn env_tokens_var(c: &Conn) -> Option<String> {
    match cfg::credential(&c.name, "tokens") {
        Some((_, cfg::Source::Env(v))) => Some(v),
        _ => None,
    }
}

fn new_connection(cfg: &Cfg, n: &NewConnection) -> Result<Conn, Error> {
    let bad = |m: String| Error::validation("invalid_connection", &m);
    let mut c = cfg::new_conn(cfg, &n.name, &n.url).map_err(bad)?;
    if n.client_id.trim().is_empty() {
        return Err(bad("client id required".into()));
    }
    c.auth = "oauth".into();
    c.client_id = n.client_id.trim().into();
    c.port = n.port;
    c.oob = n.login.oob;
    if c.oob && n.secret_stdin && !n.no_login {
        return Err(bad(format!(
            "stdin cannot give both the secret and, later, the code: set {} instead of --secret-stdin, or add --no-login and run 'auth login' afterwards",
            cfg::env_vars(&c.name, "client_secret")[0]
        )));
    }
    if let Some(s) = &n.login.scopes {
        c.scopes = chosen_scopes(s)?;
    }
    Ok(c)
}

/// `--scopes`: a list, or `auto` (kept as an empty one).
fn chosen_scopes(s: &str) -> Result<String, Error> {
    if s.trim() == "auto" {
        return Ok(String::new());
    }
    let v = auth::parse_scopes(s).map_err(|m| Error::validation("invalid_scopes", &m))?;
    if v.is_empty() {
        return Err(Error::validation(
            "invalid_scopes",
            "no scopes given; use 'auto' for the automatic choice",
        ));
    }
    Ok(v)
}

fn config_failed(m: String) -> Error {
    Error::new("config_write_failed", &m, 1, false)
}

/// Saves the Connection first and logs in second: a login that fails is repeated with `auth login`.
fn connection_add(cfg: &mut Cfg, n: &NewConnection) -> Result<Value, Error> {
    cfg.sync().map_err(config_failed)?;
    let c = new_connection(cfg, n)?;
    if n.secret_stdin {
        let mut l = String::new();
        std::io::stdin().read_line(&mut l).map_err(|e| {
            Error::validation("no_secret", &format!("cannot read the client secret: {e}"))
        })?;
        if l.trim().is_empty() {
            return Err(Error::validation(
                "no_secret",
                "--secret-stdin: the first line of stdin is empty",
            ));
        }
        cfg::secret_set(&c.name, "client_secret", l.trim())
            .map_err(|m| Error::new("keyring_unavailable", &m, 1, false))?;
    }
    cfg::secret_del(&c.name, "tokens"); // left over from a removed Connection of that name
    cfg.sync().map_err(config_failed)?;
    cfg.connections.push(c.clone());
    if cfg.active.is_empty() {
        cfg.active = c.name.clone();
    }
    cfg.save().map_err(config_failed)?;
    let mut out = json!({"connection": c.name, "saved": true, "active": cfg.active == c.name, "logged_in": false});
    if n.no_login {
        return Ok(out);
    }
    let l = login_and_remember(cfg, &c, &n.login).map_err(|mut e| {
        e.message = format!("the Connection was saved, but not logged in: {}", e.message);
        e
    })?;
    for (k, v) in l.as_object().into_iter().flatten() {
        out[k] = v.clone();
    }
    Ok(out)
}

/// Keeps the scopes the user named for the next login: a list once it worked, `auto` at once (the old list is unwanted
/// whether or not this login succeeds).
fn login_and_remember(cfg: &mut Cfg, saved: &Conn, o: &LoginOpts) -> Result<Value, Error> {
    let mut c = saved.clone();
    c.passive |= o.app_page;
    c.oob |= o.oob;
    let Some(s) = &o.scopes else {
        return auth_login(&c, o.no_browser);
    };
    c.scopes = chosen_scopes(s)?;
    c.passive = false;
    if c.scopes.is_empty() {
        remember_scopes(cfg, &c)?;
        return auth_login(&c, o.no_browser);
    }
    let out = auth_login(&c, o.no_browser)?;
    remember_scopes(cfg, &c)?;
    Ok(out)
}

fn remember_scopes(cfg: &mut Cfg, c: &Conn) -> Result<(), Error> {
    cfg.sync().map_err(config_failed)?;
    // the env-only Connection is not in the file and is never saved
    if let Some(x) = cfg.connections.iter_mut().find(|x| x.name == c.name) {
        x.scopes = c.scopes.clone();
        x.passive = false;
        cfg.save().map_err(config_failed)?;
    }
    Ok(())
}

/// Authorization-code login without the TUI. The URL goes to stderr (stdout stays the result); tokens go to the keyring and
/// nowhere else. Nothing secret is printed.
fn auth_login(c: &Conn, no_browser: bool) -> Result<Value, Error> {
    oauth_only(c)?;
    if c.client_id.is_empty() {
        return Err(Error::validation(
            "no_client_id",
            &format!(
                "connection '{}' has no OAuth client id (set REDMINE_OAUTH_CLIENT_ID for the env-only Connection)",
                c.name
            ),
        ));
    }
    rm::check_url(c).map_err(|m| {
        Error::new(
            "no_credentials",
            &format!("connection '{}': {m}", c.name),
            3,
            false,
        )
    })?;
    let secret = cfg::credential(&c.name, "client_secret").map(|(s, _)| s);
    match auth::server_supports_oauth(c) {
        Ok(true) => {}
        Ok(false) => {
            return Err(Error::new(
                "oauth_unsupported",
                &format!(
                    "the Server of connection '{}' has no OAuth endpoints (Redmine older than 6.1 supports an API key only); use an API key Connection",
                    c.name
                ),
                10,
                false,
            ));
        }
        Err(m) => return Err(Error::new("network", &m, 8, true)),
    }
    let Some(grant) = auth::grant(c).map_err(|m| Error::new("network", &m, 8, true))? else {
        return Err(Error::new(
            "scopes_unknown",
            &format!(
                "the Server does not tell which scopes the application has, and Redmine refuses a login that asks for one it lacks. A Redmine administrator can run 'redmine_tui --profile operator --connection {0} auth login --app-page' and press Authorize on the application page (grants every scope of the application); anyone else asks the administrator for the list and runs 'redmine_tui --profile operator --connection {0} auth login --scopes \"view_issues ...\"'",
                c.name
            ),
            10,
            false,
        ));
    };
    if auth::fixed_scopes(c).is_some() && !c.passive {
        eprintln!(
            "note: asking for a fixed list of scopes; if Redmine calls the scope invalid, the application lacks one of them"
        );
    }
    let announce = |url: String, redirect: String| {
        if c.passive {
            eprintln!("Open the application page {url} and press Authorize.");
            if c.oob {
                eprintln!("Then paste the Authorization code it shows and press Enter:");
            } else {
                eprintln!("Waiting up to 3 minutes for the redirect to {}.", redirect);
            }
            return;
        }
        eprintln!("Authorize at: {url}");
        if c.oob {
            eprintln!(
                "Approve, then paste the authorization code shown by the Server and press Enter:"
            );
        } else {
            eprintln!(
                "Waiting up to 3 minutes for the redirect to {}; on another machine forward that port first (ssh -L).",
                redirect
            );
        }
    };
    let read_code = |_: &std::sync::atomic::AtomicBool| {
        let mut l = String::new();
        std::io::stdin()
            .read_line(&mut l)
            .map_err(|e| format!("cannot read the code: {e}"))?;
        Ok(l)
    };
    let tokens = auth::login(
        c,
        &grant,
        secret.as_deref(),
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        announce,
        !no_browser,
        &read_code,
    )
    .map_err(|m| {
        Error::new(
            "login_failed",
            &if m == auth::BAD_CLIENT {
                format!(
                    "connection '{0}': {m}; store it with 'redmine_tui --store-secret {0} client_secret' (the secret on stdin) and log in again",
                    c.name
                )
            } else {
                format!("connection '{}': {m}", c.name)
            },
            3,
            false,
        )
    })?;
    auth::save_tokens(&c.name, &tokens).map_err(|m| {
        Error::new(
            "keyring_unavailable",
            &format!("logged in, but the tokens cannot be stored in the OS keyring ({m}); they were discarded, nothing was printed. Supply tokens through {} instead", cfg::env_vars(&c.name, "tokens")[0]),
            1,
            false,
        )
    })?;
    let mut out = json!({"connection": c.name, "logged_in": true, "stored": "keyring"});
    if tokens.expires_at != 0 {
        out["expires_at"] = json!(tokens.expires_at);
    }
    if let Some(s) = tokens.scopes() {
        out["scopes"] = json!(s);
    }
    if let Some(w) = tokens.admin_warning() {
        eprintln!("{w}");
    }
    if let Some(v) = env_tokens_var(c) {
        out["env_tokens_set"] = json!(v);
        eprintln!(
            "note: {v} is set and takes precedence over the stored tokens; unset it to use the login"
        );
    }
    Ok(out)
}

/// Deletes the stored tokens (keyring). Idempotent. Tokens from the environment are not ours to remove.
fn auth_logout(c: &Conn) -> Result<Value, Error> {
    oauth_only(c)?;
    let had = cfg::secret_get(&c.name, "tokens").is_some();
    cfg::secret_del(&c.name, "tokens");
    let mut out = json!({"connection": c.name, "logged_out": had});
    if let Some(v) = env_tokens_var(c) {
        out["env_tokens_set"] = json!(v);
    }
    Ok(out)
}

fn auth_status(c: &Conn) -> Result<Value, Error> {
    let cred = credentials(c);
    let mut out =
        json!({"connection": c.name, "auth": c.auth, "credentials": cred, "authenticated": false});
    if cred["state"] != "present" {
        return Ok(out);
    }
    match user_me(&client(c)?) {
        Ok(u) => {
            out["authenticated"] = json!(true);
            out["user"] = u;
            Ok(out)
        }
        Err(e) if e.code == "auth_failed" => {
            out["reason"] = json!(e.message);
            Ok(out)
        }
        Err(e) => Err(e),
    }
}

fn user_me(cl: &Client) -> Result<Value, Error> {
    let v = cl
        .get("/users/current.json", &[])
        .map_err(|e| map_err(e, false))?;
    let u = &v["user"];
    let mut o = serde_json::Map::new();
    for k in ["id", "login", "firstname", "lastname", "mail"] {
        if !u[k].is_null() {
            o.insert(
                k.into(),
                if u[k].is_string() {
                    json!(rm::s(&u[k]))
                } else {
                    u[k].clone()
                },
            );
        }
    }
    Ok(Value::Object(o))
}

fn dry_run(
    req: &Request,
    profile: Profile,
    client: impl FnOnce() -> Result<Client, Error>,
) -> Result<Value, Error> {
    let label = |would_send: Value| {
        json!({"dry_run": true, "guaranteed": false, "profile": profile.name(),
            "note": "nothing was sent; server state may change before a real run", "would_send": would_send})
    };
    if let Request::ConnectionUse { name } = req {
        return Ok(
            json!({"dry_run": true, "guaranteed": false, "profile": profile.name(), "would_set_active": name}),
        );
    }
    if req.is_resource_write() {
        let p = if crate::resources::plan_reads(req) {
            crate::resources::plan(&client()?, req)?
        } else {
            crate::resources::plan(&crate::writes::Offline, req)?
        };
        let mut out = label(json!({"method": p.method, "path": p.path, "body": p.body}));
        out["changed"] = json!(p.changed);
        if let Some(v) = &p.preview {
            out["preview"] = v.clone();
        }
        return Ok(out);
    }
    if !req.is_issue_write() {
        return Err(Error::new(
            "unsupported_dry_run",
            "no dry-run for this operation",
            10,
            false,
        ));
    }
    // Only create/update may read the Server (to resolve names and check the workflow); the rest need no connection.
    let p = if crate::writes::plan_reads(req) {
        crate::writes::plan(&client()?, req)?
    } else {
        crate::writes::plan(&crate::writes::Offline, req)?
    };
    let mut out = label(json!({"method": p.method, "path": p.path, "body": p.body}));
    out["changed"] = json!(p.changed);
    Ok(out)
}

/// Stable codes. A write whose outcome is unknown is never retryable without re-reading first.
pub fn map_err(e: rm::Err, write: bool) -> Error {
    use rm::Err::*;
    let mut o = match &e {
        Http(401, _) | Auth(_) => Error::new("auth_failed", &e.to_string(), 3, false),
        Http(403, _) => Error::new("server_denied", &e.to_string(), 4, false),
        Http(404, _) => Error::new("not_found", &e.to_string(), 5, false),
        Http(409 | 412, _) => Error::new("conflict", &e.to_string(), 7, false),
        Http(422, _) => Error::new("rejected_by_server", &e.to_string(), 2, false),
        Http(502 | 504, _) | Parse(_) if write => {
            Error::new("ambiguous_write", &e.to_string(), 9, false)
        }
        Http(c, _) => Error::new("server_error", &e.to_string(), 12, !write && *c >= 500),
        Redirect(_) => Error::new("redirect_refused", &e.to_string(), 8, false),
        Net(_) => Error::new("network", &e.to_string(), 8, true),
        Ambiguous(_) => Error::new("ambiguous_write", &e.to_string(), 9, false),
        Parse(_) => Error::new("bad_response", &e.to_string(), 12, false),
    };
    if o.code == "ambiguous_write" {
        o.details = json!({"action": "re-read the resource to learn whether the write was applied; do not blindly retry"});
    }
    if matches!(e, Http(..)) {
        // The message carries the Server's own reply text: Untrusted content, like the issue text.
        o.details["untrusted"] = json!(["message"]);
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    fn conn(n: &str) -> Conn {
        Conn {
            name: n.into(),
            url: "http://127.0.0.1:1".into(),
            auth: "apikey".into(),
            allow_http: true,
            ..Default::default()
        }
    }
    fn cfg() -> Cfg {
        Cfg {
            active: "a".into(),
            connections: vec![conn("a"), conn("b")],
            ..Default::default()
        }
    }
    fn ctx(profile: &str) -> Ctx {
        Ctx {
            profile: Some(profile.into()),
            connection: None,
            dry_run: false,
        }
    }

    #[test]
    fn capabilities_report_the_policy_of_the_profile_in_force() {
        let mut v = crate::discovery::capabilities();
        annotate_policy(&mut v, Profile::ReadOnly);
        assert_eq!(v["profile"], "readonly");
        let state = |name: &str| {
            let o = v["operations"]
                .as_array()
                .unwrap()
                .iter()
                .find(|o| o["name"] == name)
                .unwrap();
            (o["policy"].clone(), o["server"].clone())
        };
        assert_eq!(state("issue.list"), (json!("allowed"), json!("unknown")));
        assert_eq!(state("issue.delete").0, json!("denied"));
    }

    #[test]
    fn an_error_echoing_server_text_marks_its_message_untrusted() {
        let e = map_err(rm::Err::Http(422, "Subject cannot be blank".into()), true);
        assert_eq!(
            e.to_json()["error"]["details"]["untrusted"],
            json!(["message"])
        );
        assert_eq!(
            map_err(rm::Err::Net("refused".into()), false).details,
            json!({})
        );
    }

    #[test]
    fn a_proxy_gateway_error_or_an_unreadable_reply_to_a_write_is_ambiguous() {
        for e in [
            rm::Err::Http(502, "bad gateway".into()),
            rm::Err::Http(504, "timeout".into()),
            rm::Err::Parse("body cut".into()),
        ] {
            let w = map_err(e, true);
            assert_eq!(
                (w.code.as_str(), w.exit_code(), w.retryable),
                ("ambiguous_write", 9, false)
            );
        }
        let r = map_err(rm::Err::Http(502, "bad gateway".into()), false);
        assert_eq!((r.code.as_str(), r.exit_code()), ("server_error", 12));
        assert_eq!(
            map_err(rm::Err::Http(500, "x".into()), true).exit_code(),
            12
        );
        assert_eq!(map_err(rm::Err::Parse("x".into()), false).exit_code(), 12);
    }

    #[test]
    fn server_refusals_keep_the_servers_reason() {
        for (code, name, exit) in [
            (403, "server_denied", 4),
            (409, "conflict", 7),
            (422, "rejected_by_server", 2),
        ] {
            let e = map_err(rm::Err::Http(code, "Subject cannot be blank".into()), true);
            assert_eq!((e.code.as_str(), e.exit_code()), (name, exit));
            assert!(
                e.message.contains("Subject cannot be blank"),
                "{code}: {}",
                e.message
            );
        }
    }

    #[test]
    fn list_marks_active_and_leaks_nothing() {
        let v = run_with(&Request::ConnectionList, &ctx("readonly"), &mut cfg(), None).unwrap();
        let a = v.as_array().unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a[0]["active"], true);
        assert_eq!(a[1]["active"], false);
        assert!(!v.to_string().contains("secret"));
    }

    #[test]
    fn current_honours_flag_and_rejects_unknown() {
        let mut c = Ctx {
            connection: Some("b".into()),
            ..ctx("readonly")
        };
        assert_eq!(
            run_with(&Request::ConnectionCurrent, &c, &mut cfg(), None).unwrap()["name"],
            "b"
        );
        c.connection = Some("zz".into());
        let e = run_with(&Request::ConnectionCurrent, &c, &mut cfg(), None).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("unknown_connection", 2));
    }

    #[test]
    fn write_denied_by_policy_before_any_network() {
        // the connection points at a closed port: any request attempt would surface as network/no_credentials, not policy
        let e = run_with(
            &Request::IssueDelete { id: 1 },
            &ctx("developer"),
            &mut cfg(),
            None,
        )
        .unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("policy_denied", 4));
        let e = run_with(
            &Request::IssueNoteAdd {
                id: 1,
                text: "x".into(),
                private: false,
            },
            &ctx("readonly"),
            &mut cfg(),
            None,
        )
        .unwrap_err();
        assert_eq!(e.code, "policy_denied");
    }

    #[test]
    fn denied_even_when_dry_run() {
        let c = Ctx {
            dry_run: true,
            ..ctx("readonly")
        };
        assert_eq!(
            run_with(&Request::IssueDelete { id: 1 }, &c, &mut cfg(), None)
                .unwrap_err()
                .code,
            "policy_denied"
        );
    }

    #[test]
    fn dry_run_is_labelled_non_guaranteed_and_sends_nothing() {
        let c = Ctx {
            dry_run: true,
            ..ctx("operator")
        };
        let v = run_with(&Request::IssueDelete { id: 7 }, &c, &mut cfg(), None).unwrap();
        assert_eq!(v["dry_run"], true);
        assert_eq!(v["guaranteed"], false);
        assert_eq!(v["would_send"]["path"], "/issues/7.json");
    }

    #[test]
    fn env_profile_used_when_no_flag() {
        let c = Ctx {
            profile: None,
            ..ctx("")
        };
        let note = Request::IssueNoteAdd {
            id: 1,
            text: "x".into(),
            private: false,
        };
        assert_eq!(
            run_with(&note, &c, &mut cfg(), None).unwrap_err().code,
            "policy_denied"
        );
        let d = Ctx { dry_run: true, ..c };
        assert_eq!(
            run_with(&note, &d, &mut cfg(), Some("developer")).unwrap()["dry_run"],
            true
        );
    }

    #[test]
    fn error_mapping_codes() {
        use rm::Err::*;
        let t = |e, w| {
            let m = map_err(e, w);
            (m.code.clone(), m.exit_code(), m.retryable)
        };
        assert_eq!(
            t(Http(401, "".into()), false),
            ("auth_failed".into(), 3, false)
        );
        assert_eq!(
            t(Http(403, "".into()), true),
            ("server_denied".into(), 4, false)
        );
        assert_eq!(
            t(Http(404, "".into()), false),
            ("not_found".into(), 5, false)
        );
        assert_eq!(t(Http(409, "".into()), true), ("conflict".into(), 7, false));
        assert_eq!(t(Net("x".into()), true), ("network".into(), 8, true));
        assert_eq!(
            t(Ambiguous("t".into()), true),
            ("ambiguous_write".into(), 9, false)
        );
        assert_eq!(
            t(Http(500, "".into()), false),
            ("server_error".into(), 12, true)
        );
        assert_eq!(
            t(Http(500, "".into()), true),
            ("server_error".into(), 12, false)
        );
    }

    #[test]
    fn reads_are_policy_checked_before_network() {
        let req = Request::IssueGet {
            id: 1,
            sections: vec![],
            last: None,
        };
        assert!(req.is_read());
        // closed port: a readonly profile reaches the client (network/credentials error), never a policy error
        let e = run_out_with(&req, &ctx("readonly"), &mut cfg(), None).unwrap_err();
        assert_ne!(e.code, "policy_denied");
        assert!(!Request::IssueDelete { id: 1 }.is_read() && !Request::UserMe.is_read());
    }

    #[test]
    fn empty_note_is_validation_error() {
        let e = run_with(
            &Request::IssueNoteAdd {
                id: 1,
                text: " ".into(),
                private: false,
            },
            &ctx("developer"),
            &mut cfg(),
            None,
        )
        .unwrap_err();
        assert_eq!(e.code, "empty_note");
    }

    #[test]
    fn every_issue_write_is_denied_by_readonly_before_any_network() {
        use crate::ops::IssueWrite;
        let w = IssueWrite {
            project: Some("p".into()),
            subject: Some("s".into()),
            ..Default::default()
        };
        for req in [
            Request::IssueCreate(w.clone()),
            Request::IssueUpdate { id: 1, w },
            Request::IssueRelationAdd {
                id: 1,
                target: 2,
                kind: "blocks".into(),
                delay: None,
            },
            Request::IssueRelationRemove { relation_id: 3 },
        ] {
            let e = run_with(&req, &ctx("readonly"), &mut cfg(), None).unwrap_err();
            assert_eq!(
                (e.code.as_str(), e.exit_code()),
                ("policy_denied", 4),
                "{req:?}"
            );
        }
    }

    #[test]
    fn validation_runs_before_a_connection_is_opened() {
        let e = run_with(
            &Request::IssueCreate(Default::default()),
            &ctx("developer"),
            &mut cfg(),
            None,
        )
        .unwrap_err();
        assert_eq!(e.code, "missing_field");
        let e = run_with(
            &Request::IssueRelationAdd {
                id: 1,
                target: 2,
                kind: "nope".into(),
                delay: None,
            },
            &ctx("developer"),
            &mut cfg(),
            None,
        )
        .unwrap_err();
        assert_eq!(e.code, "invalid_relation_type");
    }

    #[test]
    fn dry_run_of_offline_writes_names_the_request_and_needs_no_connection() {
        let c = Ctx {
            dry_run: true,
            ..ctx("developer")
        };
        let v = run_with(
            &Request::IssueRelationAdd {
                id: 1,
                target: 2,
                kind: "blocks".into(),
                delay: None,
            },
            &c,
            &mut cfg(),
            None,
        )
        .unwrap();
        assert_eq!(
            (
                v["dry_run"].clone(),
                v["guaranteed"].clone(),
                v["would_send"]["method"].clone(),
                v["would_send"]["path"].clone()
            ),
            (
                json!(true),
                json!(false),
                json!("POST"),
                json!("/issues/1/relations.json")
            )
        );
        let v = run_with(
            &Request::IssueNoteAdd {
                id: 1,
                text: "x".into(),
                private: true,
            },
            &c,
            &mut cfg(),
            None,
        )
        .unwrap();
        assert_eq!(
            v["would_send"]["body"],
            json!({"issue": {"notes": "x", "private_notes": true}})
        );
    }

    #[test]
    fn note_and_relation_lists_are_reads() {
        let e = run_out_with(
            &Request::IssueNoteList { id: 1, last: None },
            &ctx("readonly"),
            &mut cfg(),
            None,
        )
        .unwrap_err();
        assert_ne!(e.code, "policy_denied");
    }
}
