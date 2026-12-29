//! Local task store (SQLite) with priorities, dependencies and crash recovery.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const STATUSES: [&str; 8] = [
    "pending",
    "scheduled",
    "running",
    "paused",
    "completed",
    "failed",
    "blocked",
    "cancelled",
];

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS tasks (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  priority INTEGER NOT NULL DEFAULT 2,
  repo TEXT,
  max_minutes INTEGER NOT NULL DEFAULT 60,
  depends_on TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL DEFAULT 'pending',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  started_at TEXT,
  completed_at TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  branch TEXT,
  worktree TEXT,
  result TEXT,
  run_id TEXT,
  source TEXT NOT NULL DEFAULT 'cli',
  source_ref TEXT
);
CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
"#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub description: String,
    pub priority: i64,
    pub repo: Option<String>,
    pub max_minutes: i64,
    pub depends_on: Vec<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub attempts: i64,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub result: Option<String>,
    pub run_id: Option<String>,
    pub source: String,
    pub source_ref: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewTask {
    pub title: String,
    pub description: String,
    pub priority: i64,
    pub repo: Option<String>,
    pub max_minutes: i64,
    pub depends_on: Vec<String>,
    pub source: String,
    pub source_ref: Option<String>,
}

impl NewTask {
    pub fn new(title: &str) -> Self {
        NewTask {
            title: title.to_string(),
            description: String::new(),
            priority: 2,
            repo: None,
            max_minutes: 60,
            depends_on: vec![],
            source: "cli".into(),
            source_ref: None,
        }
    }
}

fn ts(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339()
}

fn parse_ts(s: Option<String>) -> Option<DateTime<Utc>> {
    s.and_then(|x| {
        DateTime::parse_from_rfc3339(&x)
            .ok()
            .map(|d| d.with_timezone(&Utc))
    })
}

fn row_to_task(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let depends: String = r.get("depends_on")?;
    let depends_on: Vec<String> = serde_json::from_str(&depends).unwrap_or_default();
    Ok(Task {
        id: r.get("id")?,
        title: r.get("title")?,
        description: r.get("description")?,
        priority: r.get("priority")?,
        repo: r.get("repo")?,
        max_minutes: r.get("max_minutes")?,
        depends_on,
        status: r.get("status")?,
        created_at: parse_ts(r.get("created_at")?).unwrap_or_else(Utc::now),
        updated_at: parse_ts(r.get("updated_at")?).unwrap_or_else(Utc::now),
        started_at: parse_ts(r.get("started_at")?),
        completed_at: parse_ts(r.get("completed_at")?),
        attempts: r.get("attempts")?,
        branch: r.get("branch")?,
        worktree: r.get("worktree")?,
        result: r.get("result")?,
        run_id: r.get("run_id")?,
        source: r.get("source")?,
        source_ref: r.get("source_ref")?,
    })
}

const COLS: &str = "id, title, description, priority, repo, max_minutes, depends_on, status, created_at, updated_at, started_at, completed_at, attempts, branch, worktree, result, run_id, source, source_ref";

pub struct TaskDb {
    conn: Connection,
}

impl TaskDb {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
        let conn =
            Connection::open(path).with_context(|| format!("open task DB {}", path.display()))?;
        conn.execute_batch(SCHEMA).context("migrate task DB")?;
        Ok(TaskDb { conn })
    }

    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(TaskDb { conn })
    }

    fn next_id(&self) -> Result<String> {
        let mut stmt = self.conn.prepare("SELECT id FROM tasks")?;
        let ids = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut max = 0u64;
        for id in ids.flatten() {
            if let Some(n) = id.strip_prefix("task-").and_then(|s| s.parse::<u64>().ok()) {
                max = max.max(n);
            }
        }
        Ok(format!("task-{:03}", max + 1))
    }

    pub fn add(&self, new: &NewTask, now: DateTime<Utc>) -> Result<Task> {
        let id = self.next_id()?;
        let deps = serde_json::to_string(&new.depends_on)?;
        self.conn.execute(
            "INSERT INTO tasks (id,title,description,priority,repo,max_minutes,depends_on,status,created_at,updated_at,attempts,source,source_ref) VALUES (?1,?2,?3,?4,?5,?6,?7,'pending',?8,?8,0,?9,?10)",
            params![
                id,
                new.title,
                new.description,
                new.priority.clamp(0, 3),
                new.repo,
                new.max_minutes.max(1),
                deps,
                ts(&now),
                new.source,
                new.source_ref
            ],
        )?;
        self.get(&id)?.context("task just inserted")
    }

    pub fn get(&self, id: &str) -> Result<Option<Task>> {
        let sql = format!("SELECT {COLS} FROM tasks WHERE id = ?1");
        Ok(self
            .conn
            .query_row(&sql, params![id], row_to_task)
            .optional()?)
    }

    pub fn list(&self) -> Result<Vec<Task>> {
        let sql = format!("SELECT {COLS} FROM tasks ORDER BY priority, created_at, id");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_task)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_status(&self, status: &str) -> Result<Vec<Task>> {
        Ok(self
            .list()?
            .into_iter()
            .filter(|t| t.status == status)
            .collect())
    }

    pub fn save(&self, t: &Task) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET title=?2, description=?3, priority=?4, repo=?5, max_minutes=?6, depends_on=?7, status=?8, updated_at=?9, started_at=?10, completed_at=?11, attempts=?12, branch=?13, worktree=?14, result=?15, run_id=?16 WHERE id=?1",
            params![
                t.id,
                t.title,
                t.description,
                t.priority,
                t.repo,
                t.max_minutes,
                serde_json::to_string(&t.depends_on)?,
                t.status,
                ts(&t.updated_at),
                t.started_at.map(|x| ts(&x)),
                t.completed_at.map(|x| ts(&x)),
                t.attempts,
                t.branch,
                t.worktree,
                t.result,
                t.run_id
            ],
        )?;
        Ok(())
    }

    pub fn set_status(&self, id: &str, status: &str, now: DateTime<Utc>) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET status=?2, updated_at=?3 WHERE id=?1",
            params![id, status, ts(&now)],
        )?;
        Ok(())
    }

    fn deps_done(&self, t: &Task) -> Result<bool> {
        for dep in &t.depends_on {
            match self.get(dep)? {
                Some(d) if d.status == "completed" => {}
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Pending tasks whose dependencies are all completed, priority order.
    pub fn eligible(&self) -> Result<Vec<Task>> {
        let mut out = Vec::new();
        for t in self.list()? {
            if (t.status == "pending" || t.status == "scheduled") && self.deps_done(&t)? {
                out.push(t);
            }
        }
        out.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then(a.created_at.cmp(&b.created_at))
                .then(a.id.cmp(&b.id))
        });
        Ok(out)
    }

    pub fn pending_count(&self) -> Result<usize> {
        Ok(self.eligible()?.len())
    }

    /// Pick the next eligible task and mark it running.
    pub fn claim_next(&self, now: DateTime<Utc>, run_id: &str) -> Result<Option<Task>> {
        // Conditional claim: only the writer that actually flips the row from
        // pending/scheduled to running owns the task. A concurrent claimer sees
        // zero affected rows and moves on to the next candidate.
        for mut t in self.eligible()? {
            let changed = self.conn.execute(
                "UPDATE tasks SET status='running', started_at=?2, attempts=attempts+1, run_id=?3, updated_at=?2, completed_at=NULL WHERE id=?1 AND status IN ('pending','scheduled')",
                params![t.id, ts(&now), run_id],
            )?;
            if changed == 1 {
                t.status = "running".into();
                t.started_at = Some(now);
                t.attempts += 1;
                t.run_id = Some(run_id.to_string());
                t.updated_at = now;
                t.completed_at = None;
                return Ok(Some(t));
            }
        }
        Ok(None)
    }

    /// Crash recovery: any task left `running` from another (dead) process goes
    /// back to pending. Rows owned by `current_run_id` are left alone so a
    /// live run can never be reset by a concurrent recovery pass.
    pub fn recover_stale_running(
        &self,
        now: DateTime<Utc>,
        current_run_id: Option<&str>,
    ) -> Result<usize> {
        let n = match current_run_id {
            Some(current) => self.conn.execute(
                "UPDATE tasks SET status='pending', updated_at=?1, run_id=NULL WHERE status='running' AND (run_id IS NULL OR run_id != ?2)",
                params![ts(&now), current],
            )?,
            None => self.conn.execute(
                "UPDATE tasks SET status='pending', updated_at=?1, run_id=NULL WHERE status='running'",
                params![ts(&now)],
            )?,
        };
        Ok(n)
    }

    pub fn import_todo_md(&self, text: &str, now: DateTime<Utc>) -> Result<Vec<Task>> {
        let mut added = Vec::new();
        for item in crate::todo_md::parse_todo_md(text) {
            let exists: Option<String> = self
                .conn
                .query_row(
                    "SELECT id FROM tasks WHERE source_ref = ?1",
                    params![item.key],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some() {
                continue;
            }
            let mut new = NewTask::new(&item.title);
            new.priority = item.priority;
            new.source = "todo_md".into();
            new.source_ref = Some(item.key);
            added.push(self.add(&new, now)?);
        }
        Ok(added)
    }

    pub fn counts(&self) -> Result<Vec<(String, usize)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT status, COUNT(*) FROM tasks GROUP BY status")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn complete(&self, id: &str, result: Option<&str>, now: DateTime<Utc>) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET status='completed', completed_at=?2, updated_at=?2, result=?3 WHERE id=?1",
            params![id, ts(&now), result],
        )?;
        Ok(())
    }

    pub fn fail(&self, id: &str, result: Option<&str>, now: DateTime<Utc>) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET status='failed', updated_at=?2, result=?3, completed_at=?2 WHERE id=?1",
            params![id, ts(&now), result],
        )?;
        Ok(())
    }

    pub fn requeue(&self, id: &str, now: DateTime<Utc>, why: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET status='pending', updated_at=?2, run_id=NULL, result=?3 WHERE id=?1",
            params![id, ts(&now), why],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(db: &TaskDb, name: &str, p: i64) -> Task {
        let mut n = NewTask::new(name);
        n.priority = p;
        db.add(&n, Utc::now()).unwrap()
    }

    #[test]
    fn priority_and_dependencies() {
        let db = TaskDb::in_memory().unwrap();
        let a = task(&db, "A", 1);
        let b = task(&db, "B", 0);
        let mut nc = NewTask::new("C");
        nc.depends_on = vec![a.id.clone()];
        let c = db.add(&nc, Utc::now()).unwrap();
        assert_eq!(db.eligible().unwrap().len(), 2);
        let claimed = db.claim_next(Utc::now(), "run-1").unwrap().unwrap();
        assert_eq!(claimed.id, b.id);
        db.complete(&b.id, None, Utc::now()).unwrap();
        let claimed = db.claim_next(Utc::now(), "run-1").unwrap().unwrap();
        assert_eq!(claimed.id, a.id);
        assert!(db.eligible().unwrap().iter().all(|t| t.id != c.id));
        db.complete(&a.id, None, Utc::now()).unwrap();
        assert!(db.eligible().unwrap().iter().any(|t| t.id == c.id));
    }

    #[test]
    fn recovered_running_tasks_become_pending() {
        let db = TaskDb::in_memory().unwrap();
        let t = task(&db, "A", 0);
        db.claim_next(Utc::now(), "run-1").unwrap().unwrap();
        assert_eq!(db.recover_stale_running(Utc::now(), None).unwrap(), 1);
        assert_eq!(db.get(&t.id).unwrap().unwrap().status, "pending");
        assert_eq!(
            db.claim_next(Utc::now(), "run-2")
                .unwrap()
                .unwrap()
                .attempts,
            2
        );
    }

    #[test]
    fn todo_import_is_idempotent() {
        let db = TaskDb::in_memory().unwrap();
        let text = "- [ ] P0 one\n- [ ] P1 two\n";
        assert_eq!(db.import_todo_md(text, Utc::now()).unwrap().len(), 2);
        assert_eq!(db.import_todo_md(text, Utc::now()).unwrap().len(), 0);
        assert_eq!(db.list().unwrap().len(), 2);
    }
}
