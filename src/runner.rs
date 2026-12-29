//! The NightShift session runner: plan → claim tasks → supervise → stop on
//! guard conditions → write a morning report.

use crate::activity::{self, ActivitySnapshot};
use crate::clock::SharedClock;
use crate::config::Config;
use crate::executor::{self, build_prompt, ExecRequest, Executor};
use crate::guard::{self, GuardBaseline, GuardContext, GuardStop, GuardVerdict};
use crate::model::QuotaSnapshot;
use crate::quota::fetch_quota;
use crate::report::{write_report, SessionRecord, TaskOutcome};
use crate::resets::load_reset_feed;
use crate::scheduler::{decide, Decision, SchedulerInput};
use crate::store::{write_json_pretty, Store};
use crate::tasks::{Task, TaskDb};
use crate::worktree;
use anyhow::Result;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub dry_run: bool,
    pub executor: Option<String>,
    /// Deterministic quota input (equivalent to `--quota-file`).
    pub quota_file: Option<PathBuf>,
    /// Deterministic reset feed input (equivalent to `--resets-file`).
    pub resets_file: Option<PathBuf>,
    /// Deterministic activity input for tests; None means use the live detectors.
    pub activity_override: Option<ActivitySnapshot>,
}

fn activity_now(
    opts: &RunOptions,
    exclude_pids: &[u32],
    exclude_pgids: &[u32],
) -> ActivitySnapshot {
    match opts.activity_override {
        Some(snapshot) => snapshot,
        None => activity::detect(exclude_pids, exclude_pgids),
    }
}

/// Persist a task state transition, retrying briefly on SQLite busy errors.
/// A state-write failure must never be swallowed: it would leave the task
/// "running" while the report says completed, and a restart would redo it.
fn persist<T>(what: &str, mut op: impl FnMut() -> Result<T>) -> Result<T> {
    let mut last: Option<anyhow::Error> = None;
    for attempt in 0..4 {
        match op() {
            Ok(value) => return Ok(value),
            Err(e) => {
                last = Some(e);
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(25 * (attempt + 1)));
                }
            }
        }
    }
    Err(last.expect("at least one attempt"))
        .map_err(|e| e.context(format!("could not persist {what}")))
}

#[derive(Debug, Clone)]
pub struct RunResult {
    pub record: SessionRecord,
    pub report_path: PathBuf,
    pub report_markdown: String,
}

#[allow(clippy::too_many_arguments)]
fn build_record(
    run_id: String,
    dry_run: bool,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    decision: Decision,
    quota_before: Option<QuotaSnapshot>,
    quota_after: Option<QuotaSnapshot>,
    executor: String,
    reset_feed_origin: String,
    stop_reason: Option<String>,
    stop_detail: Option<String>,
    early_reset_detected: bool,
    tasks: Vec<TaskOutcome>,
    notes: Vec<String>,
) -> SessionRecord {
    SessionRecord {
        run_id,
        dry_run,
        started_at,
        ended_at,
        decision,
        quota_before,
        quota_after,
        executor,
        reset_feed_origin,
        stop_reason,
        stop_detail,
        early_reset_detected,
        tasks,
        notes,
    }
}

async fn finish(cfg: &Config, store: &Store, record: SessionRecord) -> Result<RunResult> {
    let _ = write_json_pretty(
        &store.sessions_dir().join(format!("{}.json", record.run_id)),
        &record,
    );
    let path = write_report(store, cfg, &record)?;
    let md = std::fs::read_to_string(&path).unwrap_or_default();
    Ok(RunResult {
        record,
        report_path: path,
        report_markdown: md,
    })
}

/// Import TODO.md if configured and present.
fn autoload_todo(cfg: &Config, db: &TaskDb, now: DateTime<Utc>) -> usize {
    if !cfg.tasks.auto_import {
        return 0;
    }
    let p = crate::config::expand_path(&cfg.tasks.file);
    let Ok(text) = std::fs::read_to_string(&p) else {
        return 0;
    };
    match db.import_todo_md(&text, now) {
        Ok(new) => new.len(),
        Err(e) => {
            eprintln!("warning: TODO.md import failed: {e:#}");
            0
        }
    }
}

pub async fn run(
    cfg: &Config,
    store: &Store,
    clock: &SharedClock,
    opts: &RunOptions,
) -> Result<RunResult> {
    store.ensure()?;
    let db = TaskDb::open(&store.db_path())?;
    let imported = autoload_todo(cfg, &db, clock.now());
    let mut notes: Vec<String> = Vec::new();
    if imported > 0 {
        notes.push(format!(
            "Imported {imported} new task(s) from {}.",
            cfg.tasks.file
        ));
    }

    let initial_now = clock.now();
    let quota_fetch = fetch_quota(cfg, initial_now, opts.quota_file.as_deref()).await;
    let feed = load_reset_feed(cfg, store, initial_now, opts.resets_file.as_deref(), false).await;
    let pending = db.pending_count()?;
    let activity = activity_now(opts, &[], &[]);
    let mut decision = decide(
        cfg,
        initial_now,
        &SchedulerInput {
            quota: quota_fetch.snapshot.as_ref(),
            events: &feed.events,
            pending_tasks: pending,
            user_active: activity.user_active,
            other_codex_running: activity.other_codex_running,
        },
    );
    let executor_name = opts
        .executor
        .clone()
        .unwrap_or_else(|| cfg.executors.default.clone());
    let mut quota_before = quota_fetch.snapshot.clone();

    if opts.dry_run {
        let eligible = db.eligible()?;
        let outcomes: Vec<TaskOutcome> = eligible
            .iter()
            .map(|t| TaskOutcome {
                task_id: t.id.clone(),
                title: t.title.clone(),
                status: "dry_run".into(),
                branch: Some(worktree::branch_name(initial_now, &t.id)),
                ..Default::default()
            })
            .collect();
        notes.push(format!(
            "Dry run: {} eligible task(s) listed; no agent was started and no files were changed.",
            eligible.len()
        ));
        let record = build_record(
            "dry-run".into(),
            true,
            initial_now,
            clock.now(),
            decision.clone(),
            quota_before.clone(),
            None,
            executor_name,
            feed.origin.clone(),
            Some(
                if decision.should_run {
                    "dry_run"
                } else {
                    "skip"
                }
                .into(),
            ),
            Some(format!(
                "Would {} (scenario {}, reason {}).",
                if decision.should_run {
                    "run tonight"
                } else {
                    "not run"
                },
                decision.scenario.key(),
                decision.reason_code
            )),
            false,
            outcomes,
            notes,
        );
        return finish(cfg, store, record).await;
    }

    let run_id = format!("run-{}", initial_now.format("%Y%m%d-%H%M%S"));
    let _lock = store.acquire_run_lock(&run_id, initial_now)?;
    let recovered = db.recover_stale_running(initial_now, Some(&run_id))?;
    if recovered > 0 {
        notes.push(format!(
            "Recovered {recovered} interrupted task(s) from a previous session back to pending; stale run lock cleaned."
        ));
    }

    let session_start = clock.now();

    // If the decision refers to a future night start, wait for it.
    if decision.should_run {
        if let Some(start) = decision.planned_start {
            while clock.now() < start {
                if store.stop_requested_since(session_start).is_some() {
                    break;
                }
                let remaining = (start - clock.now()).num_seconds().max(0) as u64;
                tokio::time::sleep(Duration::from_secs(remaining.clamp(1, 15))).await;
            }
        }
        // Re-evaluate at the actual start: quota and the feed may have changed.
        let now2 = clock.now();
        let q2 = fetch_quota(cfg, now2, opts.quota_file.as_deref()).await;
        let f2 = load_reset_feed(cfg, store, now2, opts.resets_file.as_deref(), false).await;
        let pending2 = db.pending_count()?;
        let activity2 = activity_now(opts, &[], &[]);
        decision = decide(
            cfg,
            now2,
            &SchedulerInput {
                quota: q2.snapshot.as_ref(),
                events: &f2.events,
                pending_tasks: pending2,
                user_active: activity2.user_active,
                other_codex_running: activity2.other_codex_running,
            },
        );
        quota_before = q2.snapshot.clone();
    }

    let started_at = clock.now();
    if !decision.should_run {
        let reason = format!("skip:{}", decision.reason_code);
        let record = build_record(
            run_id,
            false,
            started_at,
            clock.now(),
            decision.clone(),
            quota_before,
            None,
            executor_name,
            feed.origin.clone(),
            Some(reason),
            Some(format!("Not running tonight: {}", decision.reason_code)),
            false,
            vec![],
            notes,
        );
        return finish(cfg, store, record).await;
    }

    // A user stop requested while we were waiting?
    if let Some(sr) = store.stop_requested_since(session_start) {
        let record = build_record(
            run_id,
            false,
            started_at,
            clock.now(),
            decision.clone(),
            quota_before,
            None,
            executor_name,
            feed.origin.clone(),
            Some("user_stop".into()),
            Some(format!("stop requested: {}", sr.reason.unwrap_or_default())),
            false,
            vec![],
            notes,
        );
        return finish(cfg, store, record).await;
    }

    let Some(baseline_quota) = quota_before.clone() else {
        unreachable!("should_run requires quota");
    };
    let baseline = GuardBaseline::from_decision(&decision, &baseline_quota, cfg, started_at);
    let exec = executor::resolve(cfg, opts.executor.as_deref());
    if !exec.available() {
        notes.push(format!(
            "Executor '{}' is not installed or not on PATH.",
            exec.name()
        ));
        let record = build_record(
            run_id,
            false,
            started_at,
            clock.now(),
            decision.clone(),
            quota_before,
            None,
            exec.name().to_string(),
            feed.origin.clone(),
            Some("executor_unavailable".into()),
            Some(format!("executor '{}' not found on PATH", exec.name())),
            false,
            vec![],
            notes,
        );
        return finish(cfg, store, record).await;
    }

    let mut outcomes: Vec<TaskOutcome> = Vec::new();
    #[allow(unused_assignments)]
    let mut stop_reason: Option<String> = None;
    #[allow(unused_assignments)]
    let mut stop_detail: Option<String> = None;
    let mut early_reset = false;

    loop {
        // Guard check before claiming the next task.
        let activity = activity_now(opts, &[], &[]);
        let (verdict, _snap, _early) = guard_now(
            cfg,
            store,
            clock,
            &baseline,
            started_at,
            opts.quota_file.as_deref(),
            opts.resets_file.as_deref(),
            activity,
        )
        .await;
        if let GuardVerdict::Stop(stop) = verdict {
            if is_reset_kind(stop.kind()) {
                early_reset = true;
            }
            stop_reason = Some(stop.kind().to_string());
            stop_detail = Some(stop.detail());
            break;
        }

        let Some(task) = db.claim_next(clock.now(), &run_id)? else {
            stop_reason = Some("completed".into());
            stop_detail = Some("All eligible tasks are done; no pending task remains.".into());
            break;
        };
        let task_start = clock.now();
        notes.push(format!("Claimed {} — {}", task.id, task.title));

        let tr = execute_task(
            cfg,
            store,
            clock,
            &db,
            &task,
            &baseline,
            started_at,
            exec.as_ref(),
            &run_id,
            opts,
        )
        .await?;
        outcomes.push(tr.outcome);
        if let Some((kind, detail)) = tr.guard_stop {
            if is_reset_kind(&kind) {
                early_reset = true;
            }
            stop_reason = Some(kind);
            stop_detail = Some(detail);
            break;
        }
        let _ = task_start;

        // If the user stopped or the plan end has passed, the next guard pass
        // at the top of the loop will report it. Otherwise continue claiming.
    }

    let ended = clock.now();
    let final_quota = fetch_quota(cfg, ended, opts.quota_file.as_deref())
        .await
        .snapshot;
    let record = build_record(
        run_id,
        false,
        started_at,
        ended,
        decision.clone(),
        quota_before,
        final_quota,
        exec.name().to_string(),
        feed.origin.clone(),
        stop_reason,
        stop_detail,
        early_reset,
        outcomes,
        notes,
    );
    finish(cfg, store, record).await
}

fn is_reset_kind(kind: &str) -> bool {
    matches!(
        kind,
        "reset_detected" | "official_reset_landed" | "used_percent_dropped" | "new_window_appeared"
    )
}

#[allow(clippy::too_many_arguments)]
async fn guard_now(
    cfg: &Config,
    store: &Store,
    clock: &SharedClock,
    baseline: &GuardBaseline,
    started_at: DateTime<Utc>,
    quota_file: Option<&Path>,
    resets_file: Option<&Path>,
    activity: ActivitySnapshot,
) -> (GuardVerdict, Option<QuotaSnapshot>, bool) {
    let now = clock.now();
    let qf = fetch_quota(cfg, now, quota_file).await;
    let feed = load_reset_feed(cfg, store, now, resets_file, false).await;
    let landed = feed
        .events
        .iter()
        .filter(|e| e.stage.is_landed() && e.actual_at.is_some_and(|t| t >= started_at))
        .max_by_key(|e| e.actual_at);
    let user_stop = store.stop_requested_since(started_at);
    let ctx = GuardContext {
        now,
        quota: qf.snapshot.as_ref(),
        quota_error: qf.error.as_deref(),
        baseline,
        user_stop: user_stop.as_ref(),
        landed_event: landed,
        user_active: activity.user_active,
        other_codex_running: activity.other_codex_running,
    };
    let verdict = guard::check(&ctx);
    let early = matches!(&verdict, GuardVerdict::Stop(s) if is_reset_kind(s.kind()));
    (verdict, qf.snapshot, early)
}

struct TaskRunResult {
    outcome: TaskOutcome,
    guard_stop: Option<(String, String)>,
}

#[allow(clippy::too_many_arguments)]
async fn execute_task(
    cfg: &Config,
    store: &Store,
    clock: &SharedClock,
    db: &TaskDb,
    task: &Task,
    baseline: &GuardBaseline,
    session_started: DateTime<Utc>,
    exec: &dyn Executor,
    run_id: &str,
    opts: &RunOptions,
) -> Result<TaskRunResult> {
    let task_start = clock.now();
    let mut outcome = TaskOutcome {
        task_id: task.id.clone(),
        title: task.title.clone(),
        status: "failed".into(),
        started_at: Some(task_start),
        ..Default::default()
    };

    let wt = match worktree::prepare(cfg, store, task, task_start) {
        Ok(w) => w,
        Err(e) => {
            let msg = format!("worktree preparation failed: {e:#}");
            persist("task failure", || {
                db.fail(&task.id, Some(&msg), clock.now())
            })?;
            outcome.ended_at = Some(clock.now());
            outcome.stop_reason = Some("worktree_error".into());
            outcome.result = Some(msg);
            return Ok(TaskRunResult {
                outcome,
                guard_stop: None,
            });
        }
    };
    outcome.branch = wt.branch.clone();
    outcome.worktree = Some(wt.path.display().to_string());
    {
        let mut t = task.clone();
        t.branch = wt.branch.clone();
        t.worktree = Some(wt.path.display().to_string());
        persist("task worktree metadata", || db.save(&t))?;
    }

    let prompt = build_prompt(&task.id, &task.title, &task.description, &wt.path);
    let log_path = store.logs_dir().join(format!("{run_id}-{}.log", task.id));
    let last_message_path = store
        .progress_dir()
        .join(format!("{}-last-message.md", task.id));
    let session_file = store.progress_dir().join(format!("{}.session", task.id));
    let _ = std::fs::create_dir_all(store.logs_dir());
    let _ = std::fs::create_dir_all(store.progress_dir());
    let _ = std::fs::remove_file(&last_message_path);
    let resume_session = if exec.resume_supported() {
        std::fs::read_to_string(&session_file)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let req = ExecRequest {
        task_id: task.id.clone(),
        title: task.title.clone(),
        prompt,
        workspace: wt.path.clone(),
        log_path: log_path.clone(),
        last_message_path: last_message_path.clone(),
        max_minutes: task.max_minutes,
        resume_session_id: resume_session,
    };
    let spec = exec.spec(&req);

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    cmd.env("NIGHTSHIFT_TASK_ID", &task.id)
        .env("NIGHTSHIFT_RUN_ID", run_id)
        .env("NIGHTSHIFT_WORKTREE", &wt.path)
        .env(
            "NIGHTSHIFT_PROGRESS_FILE",
            wt.path.join("NIGHTSHIFT_PROGRESS.md"),
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("failed to spawn {}: {e}", spec.program);
            persist("task failure", || {
                db.fail(&task.id, Some(&msg), clock.now())
            })?;
            outcome.ended_at = Some(clock.now());
            outcome.stop_reason = Some("spawn_error".into());
            outcome.result = Some(msg);
            return Ok(TaskRunResult {
                outcome,
                guard_stop: None,
            });
        }
    };

    let log_file = tokio::fs::File::create(&log_path).await.ok();
    let log_arc = Arc::new(tokio::sync::Mutex::new(log_file));
    let session_id = Arc::new(Mutex::new(None::<String>));

    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let h_out = {
        let log_arc = log_arc.clone();
        let session_id = session_id.clone();
        let capture = exec.name() == "codex";
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if capture {
                    if let Some(s) = executor::codex::session_id_from_json_line(&line) {
                        let mut guard = session_id.lock().unwrap();
                        if guard.is_none() {
                            *guard = Some(s);
                        }
                    }
                }
                if let Some(f) = log_arc.lock().await.as_mut() {
                    let _ = f.write_all(format!("[stdout] {line}\n").as_bytes()).await;
                }
            }
        })
    };
    let h_err = {
        let log_arc = log_arc.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(f) = log_arc.lock().await.as_mut() {
                    let _ = f.write_all(format!("[stderr] {line}\n").as_bytes()).await;
                }
            }
        })
    };

    let task_deadline = task_start + ChronoDuration::minutes(task.max_minutes.max(1));
    let poll = Duration::from_secs(cfg.quota.poll_seconds.max(1));
    let mut next_guard = tokio::time::Instant::now() + poll;
    let mut stop_hit: Option<(String, String)> = None;
    let mut timed_out = false;
    let mut exit_status: Option<std::process::ExitStatus> = None;
    let child_pid = child.id().unwrap_or(0);
    type GuardFuture<'a> =
        Pin<Box<dyn Future<Output = (GuardVerdict, Option<QuotaSnapshot>, bool)> + 'a>>;
    let mut pending_guard: Option<GuardFuture<'_>> = None;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_status = Some(status);
                break;
            }
            Ok(None) => {}
            Err(e) => {
                stop_hit = Some(("wait_error".into(), format!("waiting for executor: {e}")));
                break;
            }
        }
        if pending_guard.is_none() && tokio::time::Instant::now() >= next_guard {
            next_guard = tokio::time::Instant::now() + poll;
            let activity = activity_now(opts, &[child_pid], &[child_pid]);
            pending_guard = Some(Box::pin(guard_now(
                cfg,
                store,
                clock,
                baseline,
                session_started,
                opts.quota_file.as_deref(),
                opts.resets_file.as_deref(),
                activity,
            )));
        }
        if pending_guard.is_some() {
            // Wait for the guard check, but never block the deadline / STOP
            // checks behind slow quota or reset-feed I/O.
            let result = {
                let fut = pending_guard.as_mut().expect("guard future");
                tokio::select! {
                    biased;
                    verdict = fut => Some(verdict),
                    _ = tokio::time::sleep(Duration::from_millis(400)) => None,
                }
            };
            if let Some((verdict, _q, _early)) = result {
                pending_guard = None;
                if let GuardVerdict::Stop(s) = verdict {
                    stop_hit = Some((s.kind().to_string(), s.detail()));
                    break;
                }
            }
        } else {
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        let now = clock.now();
        if now >= task_deadline {
            timed_out = true;
            break;
        }
        if let Some(sr) = store.stop_requested_since(session_started) {
            stop_hit = Some((
                "user_stop".into(),
                format!("stop requested: {}", sr.reason.unwrap_or_default()),
            ));
            break;
        }
        if now >= baseline.planned_end {
            stop_hit = Some((
                "planned_end".into(),
                "planned end of the night window reached".into(),
            ));
            break;
        }
    }
    // Drop any in-flight guard check; its child processes (app-server) are
    // configured with kill_on_drop.
    drop(pending_guard);

    if !matches!(exit_status, Some(s) if s.success()) && stop_hit.is_none() && !timed_out {
        // non-success exit handled below via exit_status
    }

    if exit_status.is_none() {
        terminate_child(&mut child, child_pid).await;
    }
    // A leader exiting (normally or on SIGTERM) can leave grandchildren behind
    // in the same process group. Make sure the whole group is gone.
    cleanup_process_group(child_pid).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), h_out).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), h_err).await;

    if let Some(sid) = session_id.lock().unwrap().clone() {
        let _ = std::fs::write(&session_file, sid);
    }

    let last_message = std::fs::read_to_string(&last_message_path).unwrap_or_default();
    let now = clock.now();
    outcome.ended_at = Some(now);
    outcome.log_path = Some(log_path.display().to_string());
    if !last_message.trim().is_empty() {
        let excerpt: String = last_message.trim().chars().take(4000).collect();
        outcome.result = Some(excerpt);
        outcome.verification = extract_verification(&last_message);
    }
    if let Some((kind, detail)) = &stop_hit {
        stop_hit = Some((kind.clone(), detail.clone()));
    }

    if timed_out {
        persist("task timeout", || {
            db.fail(&task.id, Some("task timeout: max_minutes reached"), now)
        })?;
        outcome.status = "failed".into();
        outcome.stop_reason = Some("task_timeout".into());
        outcome.result = Some(format!(
            "Timed out after {} minute(s); process killed. {}",
            task.max_minutes,
            outcome.result.clone().unwrap_or_default()
        ));
        return Ok(TaskRunResult {
            outcome,
            guard_stop: None,
        });
    }

    if let Some((kind, detail)) = stop_hit {
        let why = format!("{kind}: {detail}");
        persist("task requeue", || db.requeue(&task.id, now, &why))?;
        outcome.status = "requeued".into();
        outcome.stop_reason = Some(kind.clone());
        return Ok(TaskRunResult {
            outcome,
            guard_stop: Some((kind, detail)),
        });
    }

    let status = exit_status.expect("exit status or stop");
    if status.success() {
        match worktree::commit_all(cfg, &wt, &task.id, &task.title) {
            Ok(commit) => {
                let stats = worktree::diff_stats(&wt, commit.as_deref());
                outcome.files_changed = stats.files_changed;
                outcome.insertions = stats.insertions;
                outcome.deletions = stats.deletions;
                outcome.commit = commit.clone();
            }
            Err(e) => {
                let msg = format!("auto-commit failed: {e:#}");
                persist("task failure", || db.fail(&task.id, Some(&msg), now))?;
                outcome.status = "failed".into();
                outcome.stop_reason = Some("commit_error".into());
                outcome.result = Some(msg);
                return Ok(TaskRunResult {
                    outcome,
                    guard_stop: None,
                });
            }
        }
        let short = outcome
            .result
            .clone()
            .unwrap_or_else(|| "completed".into())
            .chars()
            .take(240)
            .collect::<String>();
        persist("task completion", || {
            db.complete(&task.id, Some(&short), now)
        })?;
        outcome.status = "completed".into();
        return Ok(TaskRunResult {
            outcome,
            guard_stop: None,
        });
    }

    let code = status
        .code()
        .map(|c| c.to_string())
        .unwrap_or_else(|| "signal".into());
    let msg = format!("executor exited with {code}");
    persist("task failure", || db.fail(&task.id, Some(&msg), now))?;
    outcome.status = "failed".into();
    outcome.stop_reason = Some("executor_failed".into());
    if outcome.result.is_none() {
        outcome.result = Some(msg);
    }
    Ok(TaskRunResult {
        outcome,
        guard_stop: None,
    })
}

fn extract_verification(text: &str) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let l = line.trim().trim_start_matches(['-', '*', ' ']);
        if l.is_empty() || l.len() > 240 {
            continue;
        }
        let low = l.to_lowercase();
        let kw = low.contains("test")
            || low.contains("build")
            || low.contains("clippy")
            || low.contains("passed")
            || low.contains("failed")
            || l.contains("测试")
            || l.contains("编译")
            || l.contains("通过");
        if kw {
            lines.push(l.to_string());
            if lines.len() >= 5 {
                break;
            }
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("; "))
    }
}

fn process_group_alive(pgid: u32) -> bool {
    #[cfg(unix)]
    {
        pgid != 0 && unsafe { libc::kill(-(pgid as i32), 0) } == 0
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        false
    }
}

/// After the executor leader has exited (or was terminated), make sure no
/// grandchildren remain in its process group.
async fn cleanup_process_group(pgid: u32) {
    #[cfg(unix)]
    if pgid != 0 && process_group_alive(pgid) {
        unsafe {
            libc::kill(-(pgid as i32), libc::SIGTERM);
        }
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if !process_group_alive(pgid) {
                return;
            }
        }
        if process_group_alive(pgid) {
            unsafe {
                libc::kill(-(pgid as i32), libc::SIGKILL);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    #[cfg(not(unix))]
    let _ = pgid;
}

async fn terminate_child(child: &mut tokio::process::Child, pgid: u32) {
    #[cfg(unix)]
    if pgid != 0 {
        unsafe {
            libc::kill(-(pgid as i32), libc::SIGTERM);
        }
    }
    #[cfg(not(unix))]
    let _ = pgid;
    match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            #[cfg(unix)]
            if pgid != 0 {
                unsafe {
                    libc::kill(-(pgid as i32), libc::SIGKILL);
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

/// Convenience accessor used by the CLI status command.
pub fn eligibility_summary(db: &TaskDb) -> Result<String> {
    let counts = db.counts()?;
    Ok(counts
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" "))
}

#[allow(dead_code)]
fn _unused(_: &GuardStop) {}
