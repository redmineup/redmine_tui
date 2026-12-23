//! The Connections popup without its drawing: live Connection status and granted Scopes by Redmine module.

use crate::cfg::{self, Conn};
use crate::rm::{Client, Err};
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

const WORKERS: usize = 4;

/// Connection status: what the last check of a Connection found.
#[derive(Clone, Debug, PartialEq)]
pub enum Health {
    Checking,
    Connected,
    Unauthorized,
    Forbidden,
    Unreachable,
    ServerError(u16),
    NotLoggedIn,
    /// Anything else, in the Server's or the client's words.
    Other(String),
}

impl Health {
    pub fn label(&self) -> String {
        match self {
            Health::Checking => "Checking…".into(),
            Health::Connected => "Connected".into(),
            Health::Unauthorized => "Unauthorized".into(),
            Health::Forbidden => "Forbidden".into(),
            Health::Unreachable => "Unreachable".into(),
            Health::ServerError(c) => format!("Server error {c}"),
            Health::NotLoggedIn => "Not logged in".into(),
            Health::Other(m) => m.clone(),
        }
    }
}

fn classify(e: &Err) -> Health {
    match e {
        Err::Http(401, _) | Err::Auth(_) => Health::Unauthorized,
        Err::Http(403, _) => Health::Forbidden,
        Err::Http(c @ 500.., _) => Health::ServerError(*c),
        Err::Http(c, _) => Health::Other(format!("Error {c}")),
        Err::Net(_) | Err::Ambiguous(_) => Health::Unreachable,
        Err::Redirect(_) => Health::Other("Redirects away".into()),
        _ => Health::Other("Bad answer".into()),
    }
}

/// One check: never starts a login, and leaves tokens taken from the environment alone (a refreshed token could not be
/// saved there, and the old one would stop working).
pub fn probe(conn: &Conn) -> Health {
    let kind = if conn.auth == "apikey" {
        "api_key"
    } else {
        "tokens"
    };
    if cfg::credential(&conn.name, kind).is_none() {
        return Health::NotLoggedIn;
    }
    let mut client = match Client::new(conn) {
        Ok(c) => c,
        Err(m) => return Health::Other(m),
    };
    client.keep_env_tokens();
    match client.get("/users/current.json", &[]) {
        Ok(_) => Health::Connected,
        // a failed token refresh says nothing about why: ask the Server without credentials
        Err(Err::Auth(_)) => match client.reach() {
            Err(e @ (Err::Net(_) | Err::Http(500.., _))) => classify(&e),
            _ => Health::Unauthorized,
        },
        Err(e) => classify(&e),
    }
}

type Probe = Arc<dyn Fn(&Conn) -> Health + Send + Sync>;

/// Checks Connections a few at a time. An answer counts only if nothing about its Connection changed since it was asked.
pub struct Checker {
    pub status: HashMap<String, Health>,
    epoch: HashMap<String, u64>,
    queue: VecDeque<(Conn, u64)>,
    running: usize,
    tx: Sender<(String, u64, Health)>,
    rx: Receiver<(String, u64, Health)>,
    probe: Probe,
}

impl Default for Checker {
    fn default() -> Self {
        Checker::new(Arc::new(probe))
    }
}

impl Checker {
    fn new(probe: Probe) -> Checker {
        let (tx, rx) = channel();
        Checker {
            status: HashMap::new(),
            epoch: HashMap::new(),
            queue: VecDeque::new(),
            running: 0,
            tx,
            rx,
            probe,
        }
    }

    /// Asks again. The last answer stays on screen until the new one arrives, unless `forget` is set.
    pub fn check(&mut self, conn: &Conn, forget: bool) {
        let e = self.epoch.entry(conn.name.clone()).or_default();
        *e += 1;
        let e = *e;
        if forget {
            self.status.remove(&conn.name);
        }
        self.status
            .entry(conn.name.clone())
            .or_insert(Health::Checking);
        self.queue.retain(|q| q.0.name != conn.name);
        self.queue.push_back((conn.clone(), e));
        self.start();
    }

    /// The Connection is gone.
    pub fn forget(&mut self, name: &str) {
        *self.epoch.entry(name.to_string()).or_default() += 1;
        self.status.remove(name);
        self.queue.retain(|q| q.0.name != name);
    }

    #[cfg(test)]
    fn busy(&self) -> bool {
        self.running > 0
    }

    /// True when a status changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((name, epoch, health)) = self.rx.try_recv() {
            self.running -= 1;
            if self.epoch.get(&name) == Some(&epoch) {
                self.status.insert(name, health);
                changed = true;
            }
        }
        self.start();
        changed
    }

    fn start(&mut self) {
        while self.running < WORKERS {
            let Some((conn, epoch)) = self.queue.pop_front() else {
                return;
            };
            self.running += 1;
            let (tx, probe) = (self.tx.clone(), self.probe.clone());
            std::thread::spawn(move || {
                let h = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe(&conn)))
                    .unwrap_or(Health::Other("Check failed".into()));
                let _ = tx.send((conn.name, epoch, h));
            });
        }
    }
}

/// Core permissions by project module (Redmine's `lib/redmine/preparation.rb`). Only a label for reading a token's
/// Scopes: nothing is ever granted or inferred from it.
const MODULES: [(&str, &str); 11] = [
    (
        "Project",
        "view_project search_project add_project edit_project close_project delete_project select_project_publicity \
         select_project_modules view_members manage_members manage_versions add_subprojects manage_public_queries \
         save_queries use_webhooks",
    ),
    (
        "Issues",
        "view_issues add_issues edit_issues edit_own_issues copy_issues manage_issue_relations manage_subtasks \
         set_issues_private set_own_issues_private add_issue_notes edit_issue_notes edit_own_issue_notes \
         view_private_notes set_notes_private delete_issues view_issue_watchers add_issue_watchers \
         delete_issue_watchers import_issues manage_categories",
    ),
    (
        "Time tracking",
        "view_time_entries log_time edit_time_entries edit_own_time_entries manage_project_activities \
         log_time_for_other_users import_time_entries",
    ),
    ("News", "view_news manage_news comment_news"),
    (
        "Documents",
        "view_documents add_documents edit_documents delete_documents",
    ),
    ("Files", "view_files manage_files"),
    (
        "Wiki",
        "view_wiki_pages view_wiki_edits export_wiki_pages edit_wiki_pages rename_wiki_pages delete_wiki_pages \
         delete_wiki_pages_attachments view_wiki_page_watchers add_wiki_page_watchers delete_wiki_page_watchers \
         protect_wiki_pages manage_wiki",
    ),
    (
        "Repository",
        "view_changesets browse_repository commit_access manage_related_issues manage_repository",
    ),
    (
        "Forums",
        "view_messages add_messages edit_messages edit_own_messages delete_messages delete_own_messages \
         view_message_watchers add_message_watchers delete_message_watchers manage_boards",
    ),
    ("Calendar", "view_calendar"),
    ("Gantt", "view_gantt"),
];

pub const ADMINISTRATION: &str = "Administration";
pub const OTHER: &str = "Other / plugin scopes";

/// The Scopes of a token by module, each once, exactly as the Server named them. Empty modules are left out.
pub fn grouped(scopes: &[String]) -> Vec<(&'static str, Vec<String>)> {
    let mut left: Vec<&String> = scopes.iter().collect();
    left.sort();
    left.dedup();
    let mut out = vec![];
    for (module, names) in MODULES {
        let have: Vec<String> = names
            .split_whitespace()
            .filter(|n| left.iter().any(|s| s == n))
            .map(String::from)
            .collect();
        left.retain(|s| !have.contains(s));
        out.push((module, have));
    }
    let admin = left.iter().any(|s| *s == "admin");
    out.push((
        ADMINISTRATION,
        admin.then(|| "admin".to_string()).into_iter().collect(),
    ));
    out.push((
        OTHER,
        left.into_iter()
            .filter(|s| *s != "admin")
            .cloned()
            .collect(),
    ));
    out.retain(|g| !g.1.is_empty());
    out
}

/// "Granted scopes (8) · Issues 3 · Wiki 3 · +2 more": as many modules as fit in `width`.
pub fn summary(scopes: &[String], width: usize) -> String {
    let groups = grouped(scopes);
    let total: usize = groups.iter().map(|g| g.1.len()).sum();
    let mut s = format!("Granted scopes ({total})");
    for (n, (module, names)) in groups.iter().enumerate() {
        let part = format!(" · {module} {}", names.len());
        let rest = format!(" · +{} more", groups.len() - n);
        if s.chars().count() + part.chars().count() + rest.chars().count() > width {
            s.push_str(&rest);
            break;
        }
        s.push_str(&part);
    }
    s
}

/// The popup over the workspace; dialogs opened from it are drawn on top and return to it.
#[derive(Default)]
pub struct List {
    pub filter: String,
    pub filtering: bool,
    pub top: Cell<usize>,
}

impl List {
    /// Indexes of the Connections the filter keeps.
    pub fn visible(&self, conns: &[Conn]) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        let keep = |c: &Conn| format!("{} {}", c.name, c.url).to_lowercase().contains(&f);
        (0..conns.len()).filter(|&i| keep(&conns[i])).collect()
    }
}

#[derive(Debug, PartialEq)]
pub enum Row {
    Module {
        name: &'static str,
        count: usize,
        open: bool,
    },
    Scope(String),
}

/// The "Granted scopes" viewer.
pub struct Scopes {
    pub conn: String,
    pub groups: Vec<(&'static str, Vec<String>)>,
    pub sel: usize,
    pub closed: HashSet<&'static str>,
    pub filter: String,
    pub filtering: bool,
    pub top: Cell<usize>,
}

impl Scopes {
    pub fn new(conn: &str, scopes: &[String]) -> Scopes {
        Scopes {
            conn: conn.into(),
            groups: grouped(scopes),
            sel: 0,
            closed: HashSet::new(),
            filter: String::new(),
            filtering: false,
            top: Cell::new(0),
        }
    }

    /// A search shows every match, closed modules included; a module name matches all of its Scopes.
    pub fn rows(&self) -> Vec<Row> {
        let f = self.filter.to_lowercase();
        let mut rows = vec![];
        for (name, scopes) in &self.groups {
            let whole = name.to_lowercase().contains(&f);
            let hit: Vec<&String> = scopes.iter().filter(|s| whole || s.contains(&f)).collect();
            if hit.is_empty() {
                continue;
            }
            let open = !f.is_empty() || !self.closed.contains(name);
            rows.push(Row::Module {
                name,
                count: hit.len(),
                open,
            });
            if open {
                rows.extend(hit.into_iter().map(|s| Row::Scope(s.clone())));
            }
        }
        rows
    }

    pub fn toggle(&mut self, module: &'static str) {
        if !self.closed.remove(module) {
            self.closed.insert(module);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    fn names(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn scopes_are_grouped_by_module_and_unknown_ones_are_kept() {
        let s = names(
            "view_wiki_edits admin view_issues view_wiki_pages helpdesk_view log_time view_issues add_issues",
        );
        assert_eq!(
            grouped(&s),
            vec![
                ("Issues", names("view_issues add_issues")),
                ("Time tracking", names("log_time")),
                ("Wiki", names("view_wiki_pages view_wiki_edits")),
                (ADMINISTRATION, names("admin")),
                (OTHER, names("helpdesk_view")),
            ]
        );
        assert_eq!(
            summary(&s, 200),
            "Granted scopes (7) · Issues 2 · Time tracking 1 · Wiki 2 · Administration 1 · Other / plugin scopes 1"
        );
        assert_eq!(
            summary(&s, 60),
            "Granted scopes (7) · Issues 2 · Time tracking 1 · +3 more"
        );
        assert_eq!(summary(&[], 60), "Granted scopes (0)");
    }

    #[test]
    fn the_viewer_collapses_and_searches_by_identifier_or_module() {
        let mut v = Scopes::new("c", &names("view_issues add_issues view_wiki_pages"));
        v.toggle("Issues");
        assert_eq!(v.rows().len(), 3);
        v.filter = "add".into();
        assert_eq!(
            v.rows(),
            vec![
                Row::Module {
                    name: "Issues",
                    count: 1,
                    open: true
                },
                Row::Scope("add_issues".into())
            ]
        );
        v.filter = "wiki".into();
        assert_eq!(v.rows()[1], Row::Scope("view_wiki_pages".into()));
    }

    #[test]
    fn errors_become_statuses() {
        assert_eq!(classify(&Err::Http(401, "".into())), Health::Unauthorized);
        assert_eq!(classify(&Err::Http(403, "".into())), Health::Forbidden);
        assert_eq!(
            classify(&Err::Http(502, "".into())),
            Health::ServerError(502)
        );
        assert_eq!(classify(&Err::Net("x".into())), Health::Unreachable);
    }

    #[test]
    fn a_late_answer_does_not_overwrite_a_newer_one_and_workers_are_bounded() {
        let (open, gate) = channel::<()>();
        let gate = Mutex::new(gate);
        let mut c = Checker::new(Arc::new(move |conn: &Conn| {
            if conn.url == "slow" {
                let _ = gate.lock().unwrap().recv();
                return Health::Unreachable;
            }
            Health::Connected
        }));
        let conn = |name: &str, url: &str| Conn {
            name: name.into(),
            url: url.into(),
            ..Default::default()
        };
        c.check(&conn("a", "slow"), false);
        c.check(&conn("gone", "slow"), false);
        c.check(&conn("a", "fast"), false); // asked again before the first answer
        c.forget("gone");
        for n in 0..6 {
            c.check(&conn(&format!("x{n}"), "fast"), false);
        }
        assert!(c.running <= WORKERS);
        let _ = open.send(());
        let _ = open.send(());
        let t = Instant::now();
        while c.busy() {
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "checks did not finish"
            );
            c.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(c.status["a"], Health::Connected);
        assert_eq!(c.status["x5"], Health::Connected);
        assert!(!c.status.contains_key("gone"));
    }
}
