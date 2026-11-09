use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub struct Live {
    pub agent: String,
    pub session: Option<String>,
    pub pane: String,
    pub status: String,
    pub cwd: String,
    pub workspace: String,
    pub title: String,
}

pub fn workspace() -> String {
    std::env::var("HERDR_WORKSPACE_ID").unwrap_or_default()
}

pub fn herdr(args: &[&str]) -> Result<Value, String> {
    let bin = std::env::var("HERDR_BIN_PATH").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "herdr".into());
    let o = Command::new(bin).args(args).output().map_err(|e| format!("cannot run herdr: {e}"))?;
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
    if !o.status.success() || v.get("error").is_some() {
        let m = v["error"]["message"].as_str().map(String::from).unwrap_or_else(|| String::from_utf8_lossy(&o.stderr).trim().to_string());
        return Err(format!("herdr {}: {m}", args.first().unwrap_or(&"")));
    }
    Ok(v)
}

fn parse(a: &Value) -> Live {
    let g = |k: &str| a[k].as_str().unwrap_or("").to_string();
    Live {
        agent: g("agent"),
        session: a["agent_session"]["value"].as_str().map(String::from),
        pane: g("pane_id"),
        status: g("agent_status"),
        cwd: g("cwd"),
        workspace: g("workspace_id"),
        title: g("terminal_title_stripped"),
    }
}

pub fn list() -> Result<Vec<Live>, String> {
    let v = herdr(&["agent", "list"])?;
    Ok(v["result"]["agents"].as_array().map(|a| a.iter().map(parse).collect()).unwrap_or_default())
}

fn find_pane_id(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => m.get("pane_id").and_then(|x| x.as_str()).map(String::from).or_else(|| m.values().find_map(find_pane_id)),
        Value::Array(a) => a.iter().find_map(find_pane_id),
        _ => None,
    }
}

pub fn focus(pane: &str) -> Result<(), String> {
    herdr(&["agent", "focus", pane]).map(|_| ())
}

pub fn prompt(pane: &str, text: &str) -> Result<(), String> {
    herdr(&["agent", "prompt", pane, text]).map(|_| ())
}

/// New agent in a split of the current pane, cwd = the plugin pane's cwd (the workspace's directory).
pub fn start(kind: &str, name: &str) -> Result<Live, String> {
    let cwd = std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let cur = std::env::var("HERDR_PANE_ID").map_err(|_| "not running inside a herdr pane".to_string())?;
    let v = herdr(&["pane", "split", &cur, "--direction", "right", "--cwd", &cwd, "--no-focus"])?;
    let pane = find_pane_id(&v["result"]).ok_or("herdr did not return the new pane id")?;
    herdr(&["agent", "start", name, "--kind", kind, "--pane", &pane])?;
    let g = herdr(&["agent", "get", &pane])?;
    Ok(parse(g["result"].get("agent").unwrap_or(&g["result"])))
}

/// Pipe `text` into the first clipboard tool that exists.
pub fn copy(text: &str) -> Result<(), String> {
    let tools: [(&str, &[&str]); 4] = [("pbcopy", &[]), ("wl-copy", &[]), ("xclip", &["-selection", "clipboard"]), ("xsel", &["--clipboard", "--input"])];
    for (cmd, args) in tools {
        let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { continue };
        if let Some(mut si) = child.stdin.take() {
            let _ = si.write_all(text.as_bytes());
        }
        return if child.wait().map(|s| s.success()).unwrap_or(false) { Ok(()) } else { Err(format!("{cmd} failed")) };
    }
    Err("no clipboard tool found: install wl-clipboard, xclip or xsel".into())
}
