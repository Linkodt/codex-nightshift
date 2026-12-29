//! Background daemon: wakes periodically, evaluates the plan, and starts a
//! night session when the scheduler says "run".

use crate::clock::SharedClock;
use crate::config::{expand_path, Config};
use crate::quota::fetch_quota;
use crate::resets::load_reset_feed;
use crate::runner::{self, RunOptions};
use crate::scheduler::{decide, SchedulerInput};
use crate::store::Store;
use crate::tasks::TaskDb;
use anyhow::{bail, Context, Result};
use chrono::Utc;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

pub fn start(
    cfg: &Config,
    store: &Store,
    config_path: &Path,
    state_override: Option<&Path>,
) -> Result<u32> {
    store.ensure()?;
    let me = std::process::id();
    let pidfile = store.daemon_pid_file();
    if let Some(pid) = store.daemon_pid() {
        if pid != me {
            bail!("daemon already running (pid {pid})");
        }
    }
    // Reserve the daemon slot atomically: two concurrent `start` calls must
    // not both spawn a daemon. The reservation holds our own pid until the
    // child takes over.
    for attempt in 0..3 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pidfile)
        {
            Ok(mut f) => {
                use std::io::Write;
                write!(f, "{me}")?;
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Some(pid) = store.daemon_pid() {
                    if pid != me {
                        bail!("daemon already running (pid {pid})");
                    }
                }
                // Stale or unreadable pid file from a dead daemon.
                let _ = std::fs::remove_file(&pidfile);
                if attempt == 2 {
                    bail!("could not claim daemon pid file {}", pidfile.display());
                }
            }
            Err(e) => {
                return Err(e).with_context(|| format!("create {}", pidfile.display()));
            }
        }
    }

    let exe = std::env::current_exe().context("locate nightshift binary")?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(store.daemon_log())
        .with_context(|| format!("open {}", store.daemon_log().display()))?;
    let log2 = log.try_clone()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--config").arg(config_path);
    if let Some(s) = state_override {
        cmd.arg("--state-dir").arg(s);
    }
    if let Ok(v) = std::env::var("NIGHTSHIFT_CONFIG") {
        cmd.env("NIGHTSHIFT_CONFIG", v);
    }
    cmd.arg("daemon").arg("run");
    cmd.env("NIGHTSHIFT_DAEMON_STARTER", me.to_string());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log2));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            if store.daemon_pid() == Some(me) {
                let _ = std::fs::remove_file(&pidfile);
            }
            return Err(e).context("spawn nightshift daemon");
        }
    };
    let pid = child.id();
    std::fs::write(&pidfile, pid.to_string())?;
    let _ = cfg;
    Ok(pid)
}

pub fn stop(store: &Store) -> Result<bool> {
    let Some(pid) = store.daemon_pid() else {
        return Ok(false);
    };
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, libc::SIGTERM);
    }
    // Give it a moment to exit, then force it.
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(100));
        if !crate::store::pid_alive(pid) {
            break;
        }
    }
    if crate::store::pid_alive(pid) {
        #[cfg(unix)]
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    let _ = std::fs::remove_file(store.daemon_pid_file());
    Ok(true)
}

struct PidGuard {
    path: std::path::PathBuf,
    pid: u32,
}

impl Drop for PidGuard {
    fn drop(&mut self) {
        // Only remove the pid file if it still names this process. A daemon
        // that lost a race must never delete the winner's pid file.
        if let Ok(text) = std::fs::read_to_string(&self.path) {
            if text.trim().parse::<u32>().ok() == Some(self.pid) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

async fn sleep_secs(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs.max(1))).await;
}

/// Foreground daemon loop (`nightshift daemon run`, usually spawned detached).
pub async fn run_foreground(cfg: &Config, store: &Store, clock: &SharedClock) -> Result<()> {
    store.ensure()?;
    let me = std::process::id();
    let pidfile = store.daemon_pid_file();
    let starter = std::env::var("NIGHTSHIFT_DAEMON_STARTER")
        .ok()
        .and_then(|s| s.parse::<u32>().ok());
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pidfile)
    {
        Ok(mut f) => {
            use std::io::Write;
            write!(f, "{me}")?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = store.daemon_pid();
            if existing == Some(me) {
                // `start` already recorded our pid.
            } else if existing.is_some() && existing == starter {
                // Our parent's reservation: take ownership.
                std::fs::write(&pidfile, me.to_string())?;
            } else if let Some(pid) = existing {
                bail!("daemon already running (pid {pid})");
            } else {
                bail!("daemon pid file {} is unreadable", pidfile.display());
            }
        }
        Err(e) => return Err(e).with_context(|| format!("create {}", pidfile.display())),
    }
    let _pid_guard = PidGuard {
        path: pidfile,
        pid: me,
    };
    eprintln!(
        "[{}] nightshift daemon started (pid {})",
        Utc::now().to_rfc3339(),
        std::process::id()
    );

    loop {
        if let Some(pid) = store.daemon_pid() {
            if pid != std::process::id() {
                return Ok(()); // another daemon took over
            }
        }
        let now = clock.now();
        let q = fetch_quota(cfg, now, None).await;
        let feed = load_reset_feed(cfg, store, now, None, false).await;
        let db = match TaskDb::open(&store.db_path()) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("[{}] cannot open task db: {e:#}", now.to_rfc3339());
                sleep_secs(cfg.daemon.heartbeat_seconds).await;
                continue;
            }
        };
        if cfg.tasks.auto_import {
            if let Ok(text) = std::fs::read_to_string(expand_path(&cfg.tasks.file)) {
                let _ = db.import_todo_md(&text, now);
            }
        }
        let pending = db.pending_count().unwrap_or(0);
        let act = crate::activity::detect(&[], &[]);
        let decision = decide(
            cfg,
            now,
            &SchedulerInput {
                quota: q.snapshot.as_ref(),
                events: &feed.events,
                pending_tasks: pending,
                user_active: act.user_active,
                other_codex_running: act.other_codex_running,
            },
        );

        if decision.should_run {
            if let Some(start) = decision.planned_start {
                if now < start {
                    let wait = (start - now).num_seconds().max(1) as u64;
                    eprintln!(
                        "[{}] plan says run; waiting {}s until {}",
                        now.to_rfc3339(),
                        wait,
                        start.to_rfc3339()
                    );
                    sleep_secs(wait.min(15)).await;
                    continue;
                }
            }
            eprintln!(
                "[{}] starting session: scenario={} reason={}",
                now.to_rfc3339(),
                decision.scenario.key(),
                decision.reason_code
            );
            match runner::run(cfg, store, clock, &RunOptions::default()).await {
                Ok(res) => {
                    eprintln!(
                        "[{}] session {} finished: stop={:?} completed={} unfinished={}",
                        clock.now().to_rfc3339(),
                        res.record.run_id,
                        res.record.stop_reason,
                        res.record.completed_count(),
                        res.record.unfinished_count()
                    );
                }
                Err(e) => {
                    eprintln!("[{}] session error: {e:#}", clock.now().to_rfc3339());
                }
            }
            // Do not spin inside the same night window: wait until it ends.
            let after = clock.now();
            if after < decision.window_end {
                let wait = (decision.window_end - after).num_seconds().max(1) as u64 + 1;
                eprintln!(
                    "[{}] sleeping {}s until the night window ends",
                    after.to_rfc3339(),
                    wait
                );
                sleep_secs(wait.min(3600)).await;
            } else {
                sleep_secs(cfg.daemon.heartbeat_seconds).await;
            }
            continue;
        }

        sleep_secs(cfg.daemon.heartbeat_seconds).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_guard_only_removes_the_pid_file_it_owns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.pid");
        std::fs::write(&path, "4242\n").unwrap();

        // A daemon that lost the startup race must leave the winner's file.
        drop(PidGuard {
            path: path.clone(),
            pid: 9999,
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "4242");

        // The actual owner removes its own file on drop.
        drop(PidGuard {
            path: path.clone(),
            pid: 4242,
        });
        assert!(!path.exists());
    }
}
