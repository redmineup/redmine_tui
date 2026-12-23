use crate::cfg;
use rusqlite::{params, Connection};

pub struct Store(Connection);

#[derive(Clone)]
pub struct Assoc {
    pub id: i64,
    pub conn: String,
    pub issue_id: i64,
    pub subject: String,
    pub workspace: String,
    pub agent: String,
    pub session_id: Option<String>,
    pub pane_id: String,
    pub primary: bool,
}

impl Store {
    pub fn open() -> Result<Store, String> {
        let c = Connection::open(cfg::dir().join("state.db")).map_err(|e| e.to_string())?;
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS issue_sessions(
               id INTEGER PRIMARY KEY, conn TEXT NOT NULL, issue_id INTEGER NOT NULL, subject TEXT NOT NULL DEFAULT '',
               workspace TEXT NOT NULL, agent TEXT NOT NULL, session_id TEXT, pane_id TEXT NOT NULL DEFAULT '',
               is_primary INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS ix_is ON issue_sessions(conn, issue_id, workspace);",
        )
        .map_err(|e| e.to_string())?;
        Ok(Store(c))
    }

    fn rows(&self, sql: &str, p: &[&dyn rusqlite::ToSql]) -> Vec<Assoc> {
        let Ok(mut st) = self.0.prepare(sql) else { return vec![] };
        st.query_map(p, |r| {
            Ok(Assoc {
                id: r.get(0)?,
                conn: r.get(1)?,
                issue_id: r.get(2)?,
                subject: r.get(3)?,
                workspace: r.get(4)?,
                agent: r.get(5)?,
                session_id: r.get(6)?,
                pane_id: r.get(7)?,
                primary: r.get::<_, i64>(8)? != 0,
            })
        })
        .map(|it| it.flatten().collect())
        .unwrap_or_default()
    }

    const COLS: &'static str = "id, conn, issue_id, subject, workspace, agent, session_id, pane_id, is_primary";

    pub fn for_issue(&self, conn: &str, issue: i64, ws: &str) -> Vec<Assoc> {
        self.rows(&format!("SELECT {} FROM issue_sessions WHERE conn=?1 AND issue_id=?2 AND workspace=?3 ORDER BY id", Self::COLS), &[&conn, &issue, &ws])
    }
    pub fn for_workspace(&self, ws: &str) -> Vec<Assoc> {
        self.rows(&format!("SELECT {} FROM issue_sessions WHERE workspace=?1 ORDER BY conn, issue_id, id", Self::COLS), &[&ws])
    }

    /// Same session (or same pane while the session id is still unknown) updates in place; otherwise inserts.
    #[allow(clippy::too_many_arguments)]
    pub fn add(&self, conn: &str, issue: i64, subject: &str, ws: &str, agent: &str, session: Option<&str>, pane: &str) -> Result<(), String> {
        let now = cfg::now() as i64;
        let existing = self.for_issue(conn, issue, ws).into_iter().find(|a| match (&a.session_id, session) {
            (Some(x), Some(y)) => x == y,
            (None, _) => a.pane_id == pane,
            _ => false,
        });
        match existing {
            Some(a) => self.0.execute("UPDATE issue_sessions SET updated_at=?1, subject=?2, session_id=COALESCE(?3, session_id), pane_id=?4 WHERE id=?5", params![now, subject, session, pane, a.id]),
            None => self.0.execute(
                "INSERT INTO issue_sessions(conn,issue_id,subject,workspace,agent,session_id,pane_id,is_primary,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,0,?8,?8)",
                params![conn, issue, subject, ws, agent, session, pane, now],
            ),
        }
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Associations follow a renamed Connection.
    pub fn rename_conn(&self, old: &str, new: &str) {
        let _ = self.0.execute("UPDATE issue_sessions SET conn = ?1 WHERE conn = ?2", [new, old]);
    }

    pub fn relink(&self, id: i64, agent: &str, session: Option<&str>, pane: &str) {
        let _ = self.0.execute("UPDATE issue_sessions SET agent=?1, session_id=?2, pane_id=?3, updated_at=?4 WHERE id=?5", params![agent, session, pane, cfg::now() as i64, id]);
    }
    pub fn learn_session(&self, id: i64, session: &str) {
        let _ = self.0.execute("UPDATE issue_sessions SET session_id=?1 WHERE id=?2 AND session_id IS NULL", params![session, id]);
    }
    pub fn delete(&self, id: i64) {
        let _ = self.0.execute("DELETE FROM issue_sessions WHERE id=?1", params![id]);
    }
    pub fn toggle_primary(&self, a: &Assoc) {
        if a.primary {
            let _ = self.0.execute("UPDATE issue_sessions SET is_primary=0 WHERE id=?1", params![a.id]);
        } else {
            let _ = self.0.execute("UPDATE issue_sessions SET is_primary=0 WHERE conn=?1 AND issue_id=?2 AND workspace=?3", params![a.conn, a.issue_id, a.workspace]);
            let _ = self.0.execute("UPDATE issue_sessions SET is_primary=1 WHERE id=?1", params![a.id]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_to_many_and_session_identity() {
        let d = std::env::temp_dir().join(format!("hr-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        unsafe { std::env::set_var("REDMINE_TUI_CONFIG_DIR", &d) };
        let st = Store::open().unwrap();
        st.add("c", 1, "one", "w1", "claude", Some("S1"), "w1:p1").unwrap();
        st.add("c", 2, "two", "w1", "claude", Some("S1"), "w1:p1").unwrap();
        st.add("c", 1, "one", "w1", "claude", Some("S2"), "w1:p2").unwrap();
        st.add("c", 1, "one", "w1", "claude", Some("S1"), "w1:p9").unwrap();
        assert_eq!(st.for_issue("c", 1, "w1").len(), 2);
        assert_eq!(st.for_issue("c", 2, "w1").len(), 1);
        assert_eq!(st.for_issue("c", 1, "w2").len(), 0);
        drop(st);
        let st = Store::open().unwrap();
        assert_eq!(st.for_workspace("w1").len(), 3);
        let a = st.for_issue("c", 1, "w1")[0].clone();
        st.toggle_primary(&a);
        assert!(st.for_issue("c", 1, "w1")[0].primary);
        let _ = std::fs::remove_dir_all(d);
    }
}
