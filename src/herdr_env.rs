//! The one place that decides whether this process runs inside a Herdr pane.

/// Inside Herdr = both pane and workspace env set (non-empty) and the `herdr` CLI reachable.
/// `cli_reachable` runs only when the env is set, so standalone start never touches the binary.
pub fn detect_from(
    pane: Option<&str>,
    workspace: Option<&str>,
    cli_reachable: impl FnOnce() -> bool,
) -> bool {
    let set = |v: Option<&str>| v.is_some_and(|s| !s.is_empty());
    set(pane) && set(workspace) && cli_reachable()
}

fn cli_reachable() -> bool {
    let bin = std::env::var("HERDR_BIN_PATH")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "herdr".into());
    std::process::Command::new(bin)
        .arg("--version")
        .output()
        .is_ok()
}

/// Message for a failed `--action open`: a missing `herdr` binary means "not under Herdr", said plainly.
pub fn open_error(e: &str) -> String {
    if e.starts_with("cannot run herdr") {
        format!(
            "--action open requires Herdr: the herdr CLI is not reachable. Run it from Herdr, or set HERDR_BIN_PATH. ({e})"
        )
    } else {
        e.to_string()
    }
}

pub fn detect() -> bool {
    let pane = std::env::var("HERDR_PANE_ID").ok();
    let ws = std::env::var("HERDR_WORKSPACE_ID").ok();
    detect_from(pane.as_deref(), ws.as_deref(), cli_reachable)
}

#[cfg(test)]
mod tests {
    use super::detect_from;

    fn set(v: &str) -> Option<&str> {
        Some(v)
    }

    #[test]
    fn inside_when_pane_workspace_and_cli_present() {
        assert!(detect_from(set("p1"), set("w1"), || true));
    }

    #[test]
    fn outside_when_env_unset_or_empty_and_cli_never_probed() {
        let probe = || panic!("herdr CLI must not be probed without the env");
        assert!(!detect_from(None, None, probe));
        assert!(!detect_from(set("p1"), None, probe));
        assert!(!detect_from(None, set("w1"), probe));
        assert!(!detect_from(set(""), set("w1"), probe));
        assert!(!detect_from(set("p1"), set(""), probe));
    }

    #[test]
    fn outside_when_cli_unreachable() {
        assert!(!detect_from(set("p1"), set("w1"), || false));
    }
}
