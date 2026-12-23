//! Proxy from the environment, the way curl reads it. ureq's own `try_proxy_from_env` knows no `NO_PROXY` and would send
//! `localhost` to the proxy too.

/// An agent builder for requests to `url`, going through the proxy the environment names for it.
pub fn agent(url: &str) -> ureq::AgentBuilder {
    let b = ureq::AgentBuilder::new();
    match choose(url, |n| std::env::var(n).ok()) {
        Some(p) => b.proxy(p),
        None => b,
    }
}

/// `HTTPS_PROXY` (or `HTTP_PROXY` for plain http), else `ALL_PROXY`, either case. A value ureq cannot use (SOCKS) is
/// passed over.
fn choose(url: &str, env: impl Fn(&str) -> Option<String>) -> Option<ureq::Proxy> {
    let url = url::Url::parse(url).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    if host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|a| a.is_loopback())
    {
        return None;
    }
    let either = |n: &str| env(n).or_else(|| env(&n.to_lowercase()));
    let port = url.port_or_known_default();
    if either("NO_PROXY").is_some_and(|list| excluded(&list, host, port)) {
        return None;
    }
    let by_scheme = if url.scheme() == "https" {
        "HTTPS_PROXY"
    } else {
        "HTTP_PROXY"
    };
    [by_scheme, "ALL_PROXY"]
        .iter()
        .filter_map(|n| either(n))
        .find_map(|v| ureq::Proxy::new(v.trim()).ok())
}

/// One `NO_PROXY` entry: `*`, a host, or a domain (covering its subdomains), optionally with a port.
fn excluded(list: &str, host: &str, port: Option<u16>) -> bool {
    list.split(',').map(str::trim).any(|e| {
        let (name, only) = match e.rsplit_once(':') {
            Some((n, p)) if !n.contains(':') => (n, p.parse::<u16>().ok()),
            _ => (e, None),
        };
        let name = name
            .trim_start_matches('*')
            .trim_start_matches('.')
            .to_lowercase();
        let matches = e == "*"
            || (!name.is_empty()
                && (host == name || host.strip_suffix(&name).is_some_and(|h| h.ends_with('.'))));
        matches && only.is_none_or(|p| port == Some(p))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn used(url: &str, vars: &[(&str, &str)]) -> bool {
        choose(url, |n| {
            vars.iter().find(|v| v.0 == n).map(|v| v.1.to_string())
        })
        .is_some()
    }

    #[test]
    fn the_proxy_follows_the_scheme_and_skips_loopback_and_no_proxy() {
        let p = [("HTTPS_PROXY", "http://10.0.0.1:1082")];
        assert!(used("https://www.redmineup.com", &p));
        assert!(!used("http://redmine.example", &p));
        assert!(used(
            "http://redmine.example",
            &[("http_proxy", "10.0.0.1:1082")]
        ));
        assert!(used(
            "https://redmine.example",
            &[("ALL_PROXY", "http://10.0.0.1:1082")]
        ));
        for local in [
            "https://localhost:3000",
            "https://127.0.0.1",
            "https://[::1]:3000",
        ] {
            assert!(!used(local, &p), "{local}");
        }
        let no = |list| !used("https://www.redmineup.com", &[p[0], ("NO_PROXY", list)]);
        assert!(
            no("redmineup.com")
                && no("a.b, .redmineup.com")
                && no("*")
                && no("www.redmineup.com:443")
        );
        assert!(!no("up.com") && !no("www.redmineup.com:8080") && !no(""));
    }
}
