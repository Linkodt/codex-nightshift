//! Git isolation: every code task runs in its own `git worktree` on its own
//! branch (`nightshift/<date>/<task-id>`), so the user's checkout is untouched.
//! Tasks without a repository get a private scratch repository.

use crate::config::{expand_path, Config};
use crate::store::Store;
use crate::tasks::Task;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Datelike, Utc};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct PreparedWorktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    /// Base commit/ref used to compute the diff (None for a scratch repo with
    /// no initial commit).
    pub base_ref: Option<String>,
    pub scratch: bool,
    pub reused: bool,
    /// True only for a worktree NightShift created or owns. Auto-commit is
    /// never allowed in the user's own checkout (worktree.enabled = false).
    pub managed: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct DiffStats {
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub commit: Option<String>,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .with_context(|| format!("run git {} in {}", args.join(" "), dir.display()))?;
    if !out.status.success() {
        bail!(
            "git {} failed in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn is_git_repo(path: &Path) -> bool {
    path.is_dir()
        && Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["rev-parse", "--is-inside-work-tree"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
}

pub fn branch_name(now: DateTime<Utc>, task_id: &str) -> String {
    format!(
        "nightshift/{:04}-{:02}-{:02}/{}",
        now.year(),
        now.month(),
        now.day(),
        task_id
    )
}

pub fn worktree_root(cfg: &Config, store: &Store) -> PathBuf {
    cfg.worktree
        .root
        .as_deref()
        .map(expand_path)
        .unwrap_or_else(|| store.worktrees_dir())
}

/// Prepare the isolated workspace for a task. Reuses the recorded worktree on
/// a retry so agent progress is not thrown away.
pub fn prepare(
    cfg: &Config,
    store: &Store,
    task: &Task,
    now: DateTime<Utc>,
) -> Result<PreparedWorktree> {
    if let Some(existing) = task.worktree.as_deref() {
        let p = PathBuf::from(existing);
        if p.is_dir() {
            return Ok(PreparedWorktree {
                path: p,
                branch: task.branch.clone(),
                base_ref: None,
                scratch: task.repo.is_none(),
                reused: true,
                managed: true,
            });
        }
    }

    let repo = match task.repo.as_deref() {
        Some(r) if !r.trim().is_empty() => Some(expand_path(r)),
        _ => None,
    };

    if let Some(repo) = &repo {
        if !repo.exists() {
            bail!("task repo does not exist: {}", repo.display());
        }
        if !cfg.worktree.enabled {
            // Explicit opt-out: run directly in the repository. Still never
            // push/merge/auto-commit automatically: the user's checkout may
            // contain unrelated work that must not be swept into a commit.
            let head = git(repo, &["rev-parse", "HEAD"])
                .ok()
                .filter(|x| !x.is_empty());
            return Ok(PreparedWorktree {
                path: repo.clone(),
                branch: None,
                base_ref: head,
                scratch: false,
                reused: true,
                managed: false,
            });
        }
        if !is_git_repo(repo) {
            bail!("task repo is not a git work tree: {}", repo.display());
        }
        let root = worktree_root(cfg, store);
        std::fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
        let path = root.join(format!("{}__{}", task.id, sanitize_slug(&task.title)));
        let branch = branch_name(now, &task.id);

        if path.is_dir() {
            return Ok(PreparedWorktree {
                path,
                branch: Some(branch),
                base_ref: None,
                scratch: false,
                reused: true,
                managed: true,
            });
        }

        let base = cfg
            .worktree
            .base
            .clone()
            .unwrap_or_else(|| git(repo, &["rev-parse", "HEAD"]).unwrap_or_default());
        let branch_exists = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["rev-parse", "--verify", &format!("refs/heads/{branch}")])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        let path_s = path.to_string_lossy().to_string();
        if branch_exists {
            git(repo, &["worktree", "add", &path_s, &branch])
                .with_context(|| format!("attach existing worktree branch {branch}"))?;
        } else {
            let mut args: Vec<&str> = vec!["worktree", "add", "-b", &branch, &path_s];
            if !base.is_empty() {
                args.push(&base);
            }
            git(repo, &args).with_context(|| format!("create worktree {branch}"))?;
        }
        return Ok(PreparedWorktree {
            path,
            branch: Some(branch),
            base_ref: if base.is_empty() { None } else { Some(base) },
            scratch: false,
            reused: false,
            managed: true,
        });
    }

    // No repository: private scratch repo under the worktree root.
    let root = worktree_root(cfg, store);
    std::fs::create_dir_all(&root)?;
    let path = root.join(format!("{}__scratch", task.id));
    if path.is_dir() && path.join(".git").exists() {
        let branch =
            git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|_| "main".into());
        return Ok(PreparedWorktree {
            path,
            branch: Some(branch),
            base_ref: None,
            scratch: true,
            reused: true,
            managed: true,
        });
    }
    std::fs::create_dir_all(&path)?;
    git(&path, &["init", "-q"])?;
    let scratch_branch = branch_name(now, &task.id);
    let _ = git(&path, &["checkout", "-q", "-b", &scratch_branch]);
    let _ = std::fs::write(
        path.join("NIGHTSHIFT_TASK.md"),
        format!("# {}\n\n{}\n", task.title, task.description),
    );
    // Seed the scratch repo with an initial commit so the agent's changes can
    // be diffed against a real parent (and an empty task is still a valid repo).
    git(&path, &["add", "-A"])?;
    git(
        &path,
        &[
            "-c",
            "user.name=Codex NightShift",
            "-c",
            "user.email=nightshift@localhost",
            "commit",
            "-q",
            "-m",
            "nightshift: initialize scratch workspace",
        ],
    )?;
    Ok(PreparedWorktree {
        path,
        branch: Some(scratch_branch),
        base_ref: None,
        scratch: true,
        reused: false,
        managed: true,
    })
}

pub fn sanitize_slug(input: &str) -> String {
    let mut s: String = input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let s = s.trim_matches('-');
    s.chars().take(32).collect()
}

/// Stage and commit every change inside the isolated worktree (never pushes).
pub fn commit_all(
    cfg: &Config,
    wt: &PreparedWorktree,
    task_id: &str,
    title: &str,
) -> Result<Option<String>> {
    if !wt.managed {
        // Never commit in the user's own checkout: worktree.enabled = false
        // means report the diff, leave the repository state untouched.
        return Ok(None);
    }
    if !cfg.worktree.auto_commit {
        return Ok(None);
    }
    let status = git(&wt.path, &["status", "--porcelain"])?;
    if status.trim().is_empty() {
        return Ok(None);
    }
    git(&wt.path, &["add", "-A"])?;
    let msg = format!("nightshift: {task_id} — {title}");
    let out = Command::new("git")
        .arg("-C")
        .arg(&wt.path)
        .args([
            "-c",
            "user.name=Codex NightShift",
            "-c",
            "user.email=nightshift@localhost",
            "commit",
            "-q",
            "-m",
            &msg,
        ])
        .output()
        .context("git commit")?;
    if !out.status.success() {
        bail!(
            "git commit failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let hash = git(&wt.path, &["rev-parse", "HEAD"])?;
    Ok(Some(hash))
}

/// Count changed files / lines versus the base ref (or the working tree for
/// scratch repos / worktree-disabled runs without a base).
pub fn diff_stats(wt: &PreparedWorktree, commit: Option<&str>) -> DiffStats {
    let mut stats = DiffStats::default();
    let range: Option<String> = match (&wt.base_ref, commit) {
        (Some(base), Some(_)) if !base.is_empty() => Some(format!("{base}..HEAD")),
        (Some(base), None) if !base.is_empty() => {
            // No commit was made (worktree-disabled run or auto_commit off):
            // count the working tree against the recorded base SHA.
            Some(base.clone())
        }
        (_, Some(_)) => Some("HEAD~1..HEAD".to_string()),
        _ => None,
    };
    if let Some(range) = range {
        let out = git(&wt.path, &["diff", "--numstat", &range]).or_else(|_| {
            // A root commit (no parent) is diffed against Git's empty tree.
            git(
                &wt.path,
                &[
                    "diff",
                    "--numstat",
                    "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
                    "HEAD",
                ],
            )
        });
        if let Ok(out) = out {
            for line in out.lines() {
                let mut parts = line.split('\t');
                let a = parts.next().unwrap_or("");
                let d = parts.next().unwrap_or("");
                stats.files_changed += 1;
                stats.insertions += a.parse::<usize>().unwrap_or(0);
                stats.deletions += d.parse::<usize>().unwrap_or(0);
            }
        }
    }
    stats.commit = commit.map(str::to_string);
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::tasks::NewTask;
    use std::process::Command as Cmd;

    fn git_ok(dir: &Path, args: &[&str]) {
        let st = Cmd::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(st.success());
    }

    fn setup_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git_ok(dir, &["init", "-q"]);
        git_ok(dir, &["config", "user.email", "t@example.com"]);
        git_ok(dir, &["config", "user.name", "t"]);
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        git_ok(dir, &["add", "-A"]);
        git_ok(dir, &["commit", "-q", "-m", "init"]);
    }

    #[test]
    fn worktree_is_isolated_and_committed() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        setup_repo(&repo);
        let store = Store::new(tmp.path().join("state"));
        store.ensure().unwrap();
        let cfg = Config::default();
        let now = Utc::now();
        let task = Task {
            id: "task-001".into(),
            title: "Fix the thing".into(),
            description: "".into(),
            priority: 1,
            repo: Some(repo.display().to_string()),
            max_minutes: 10,
            depends_on: vec![],
            status: "running".into(),
            created_at: now,
            updated_at: now,
            started_at: None,
            completed_at: None,
            attempts: 1,
            branch: None,
            worktree: None,
            result: None,
            run_id: None,
            source: "test".into(),
            source_ref: None,
        };
        let wt = prepare(&cfg, &store, &task, now).unwrap();
        assert!(wt.path != repo);
        assert!(wt.branch.as_deref().unwrap().starts_with("nightshift/"));
        std::fs::write(wt.path.join("b.txt"), "new\n").unwrap();
        let c = commit_all(&cfg, &wt, "task-001", "Fix the thing").unwrap();
        assert!(c.is_some());
        let st = diff_stats(&wt, c.as_deref());
        assert_eq!(st.files_changed, 1);
        assert_eq!(st.insertions, 1);
        // Original working tree untouched.
        assert!(!repo.join("b.txt").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "hello\n"
        );
        let _ = NewTask::new("x");
    }

    #[test]
    fn scratch_repo_for_tasks_without_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::new(tmp.path().join("state"));
        store.ensure().unwrap();
        let cfg = Config::default();
        let now = Utc::now();
        let task = Task {
            id: "task-002".into(),
            title: "Write docs".into(),
            description: "d".into(),
            priority: 2,
            repo: None,
            max_minutes: 10,
            depends_on: vec![],
            status: "running".into(),
            created_at: now,
            updated_at: now,
            started_at: None,
            completed_at: None,
            attempts: 1,
            branch: None,
            worktree: None,
            result: None,
            run_id: None,
            source: "test".into(),
            source_ref: None,
        };
        let wt = prepare(&cfg, &store, &task, now).unwrap();
        assert!(wt.scratch);
        assert!(wt.path.join(".git").exists());
        std::fs::write(wt.path.join("note.md"), "hi\n").unwrap();
        assert!(commit_all(&cfg, &wt, "task-002", "Write docs")
            .unwrap()
            .is_some());
    }

    #[test]
    fn slug_is_safe() {
        assert_eq!(sanitize_slug("Fix Login Page!!"), "fix-login-page");
    }
}
