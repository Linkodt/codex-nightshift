//! State directory layout, atomic writes, pid files and the run lock.

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Store {
    pub root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunLock {
    pub pid: u32,
    pub run_id: String,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StopRequest {
    pub requested_at: DateTime<Utc>,
    #[serde(default)]
    pub reason: Option<String>,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn ensure(&self) -> Result<()> {
        for d in [
            self.root.clone(),
            self.reports_dir(),
            self.logs_dir(),
            self.cache_dir(),
            self.sessions_dir(),
        ] {
            fs::create_dir_all(&d).with_context(|| format!("create {}", d.display()))?;
        }
        Ok(())
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.toml")
    }
    pub fn db_path(&self) -> PathBuf {
        self.root.join("tasks.sqlite")
    }
    pub fn reports_dir(&self) -> PathBuf {
        self.root.join("reports")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }
    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }
    pub fn plans_dir(&self) -> PathBuf {
        self.root.join("plans")
    }
    pub fn progress_dir(&self) -> PathBuf {
        self.root.join("progress")
    }
    pub fn worktrees_dir(&self) -> PathBuf {
        self.root.join("worktrees")
    }
    pub fn run_lock_path(&self) -> PathBuf {
        self.root.join("run.lock")
    }
    pub fn stop_file(&self) -> PathBuf {
        self.root.join("STOP")
    }
    pub fn daemon_pid_file(&self) -> PathBuf {
        self.root.join("daemon.pid")
    }
    pub fn daemon_log(&self) -> PathBuf {
        self.root.join("daemon.log")
    }
    pub fn latest_report_path(&self) -> PathBuf {
        self.reports_dir().join("latest.md")
    }
    pub fn gptresets_cache(&self) -> PathBuf {
        self.cache_dir().join("gptresets-status.json")
    }
    pub fn quota_cache(&self) -> PathBuf {
        self.cache_dir().join("quota-latest.json")
    }
    pub fn events_cache(&self) -> PathBuf {
        self.cache_dir().join("reset-events.json")
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp-{}",
        path.extension().and_then(|e| e.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("rename to {}", path.display()))?;
    Ok(())
}

pub fn write_json_pretty<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_atomic(path, &bytes)
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))
}

#[cfg(unix)]
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
pub fn pid_alive(_pid: u32) -> bool {
    // Unknown on this platform; callers should prefer the lock file contents.
    false
}

/// An acquired exclusive run lock. Dropping it removes the lock file.
#[derive(Debug)]
pub struct RunLockGuard {
    path: PathBuf,
    pub info: RunLock,
}

impl Drop for RunLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Store {
    /// Acquire the run lock. If a previous process crashed, its lock is stale
    /// (pid not alive) and gets archived before the new lock is taken.
    pub fn acquire_run_lock(&self, run_id: &str, now: DateTime<Utc>) -> Result<RunLockGuard> {
        self.ensure()?;
        let path = self.run_lock_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(prev) = serde_json::from_str::<RunLock>(&raw) {
                if pid_alive(prev.pid) && prev.pid != std::process::id() {
                    bail!(
                        "another nightshift run (pid {}, run {}) is in progress",
                        prev.pid,
                        prev.run_id
                    );
                }
                // Stale lock: archive it for the crash-recovery report trail.
                let archive = self
                    .sessions_dir()
                    .join(format!("stale-lock-{}.json", prev.run_id.replace(':', "_")));
                let _ = fs::create_dir_all(self.sessions_dir());
                let _ = fs::write(&archive, &raw);
            }
            let _ = fs::remove_file(&path);
        }
        let info = RunLock {
            pid: std::process::id(),
            run_id: run_id.to_string(),
            started_at: now,
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // create_new prevents a race between two starters.
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("create run lock {}", path.display()))?;
        f.write_all(serde_json::to_string(&info)?.as_bytes())?;
        Ok(RunLockGuard { path, info })
    }

    /// Reads the current run lock, if any.
    pub fn current_run_lock(&self) -> Option<RunLock> {
        fs::read_to_string(self.run_lock_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn request_stop(&self, now: DateTime<Utc>, reason: Option<&str>) -> Result<StopRequest> {
        let req = StopRequest {
            requested_at: now,
            reason: reason.map(str::to_string),
        };
        write_json_pretty(&self.stop_file(), &req)?;
        Ok(req)
    }

    pub fn stop_request(&self) -> Option<StopRequest> {
        fs::read(self.stop_file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
    }

    /// A stop request only affects sessions that started at or before it.
    pub fn stop_requested_since(&self, session_start: DateTime<Utc>) -> Option<StopRequest> {
        self.stop_request()
            .filter(|r| r.requested_at >= session_start)
    }

    pub fn clear_stop(&self) {
        let _ = fs::remove_file(self.stop_file());
    }

    pub fn daemon_pid(&self) -> Option<u32> {
        fs::read_to_string(self.daemon_pid_file())
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|pid| pid_alive(*pid))
    }

    pub fn cleanup_old_reports(&self, keep: usize) -> Result<()> {
        let dir = self.reports_dir();
        if !dir.exists() || keep == 0 {
            return Ok(());
        }
        let mut entries: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(&dir)?
            .filter_map(|e| e.ok())
            .filter(|e| {
                let p = e.path();
                p.extension().map(|x| x == "md").unwrap_or(false)
                    && p.file_name().map(|n| n != "latest.md").unwrap_or(false)
            })
            .filter_map(|e| {
                let md = e.metadata().ok()?;
                Some((md.modified().ok()?, e.path()))
            })
            .collect();
        entries.sort_by_key(|x| std::cmp::Reverse(x.0));
        for (_, p) in entries.into_iter().skip(keep) {
            let _ = fs::remove_file(p);
        }
        Ok(())
    }
}

pub fn ensure_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).with_context(|| format!("create {}", path.display()))?;
    Ok(())
}

#[allow(dead_code)]
pub fn non_empty(s: &str) -> Result<&str> {
    if s.trim().is_empty() {
        Err(anyhow!("empty value"))
    } else {
        Ok(s)
    }
}
