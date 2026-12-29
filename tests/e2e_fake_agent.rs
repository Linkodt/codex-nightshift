#![allow(clippy::field_reassign_with_default)]
//! End-to-end runner tests against a fake `codex` binary.
//!
//! These tests never call the real Codex CLI or touch real quota. The fake
//! agent is a tiny shell script that writes a file into its isolated
//! worktree, prints a Codex-style JSON event line and writes the final
//! message file NightShift asks for.

use chrono::{DateTime, Duration, TimeZone, Utc};
use nightshift::activity::ActivitySnapshot;
use nightshift::clock::{self, FixedClock};
use nightshift::config::Config;
use nightshift::model::{QuotaSnapshot, QuotaWindow, WindowKind};
use nightshift::runner::{self, RunOptions};
use nightshift::store::Store;
use nightshift::tasks::{NewTask, TaskDb};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
}

fn quota(at: DateTime<Utc>) -> QuotaSnapshot {
    QuotaSnapshot {
        captured_at: at,
        source: "test".into(),
        plan_type: Some("plus".into()),
        account_fingerprint: Some("acct-e2e".into()),
        primary_limit_id: Some("codex".into()),
        windows: vec![
            QuotaWindow {
                limit_id: "codex".into(),
                limit_name: None,
                slot: "primary".into(),
                kind: WindowKind::Short,
                used_percent: 10.0,
                window_minutes: Some(300),
                resets_at: Some(at + Duration::hours(12)),
            },
            QuotaWindow {
                limit_id: "codex".into(),
                limit_name: None,
                slot: "secondary".into(),
                kind: WindowKind::Weekly,
                used_percent: 80.0,
                window_minutes: Some(10080),
                resets_at: Some(utc(2026, 12, 29, 21, 0)),
            },
        ],
        rate_limit_reached: false,
        rate_limit_reached_type: None,
        reset_credits_available: None,
        notes: None,
    }
}

fn write_script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

const FAKE_OK: &str = r#"#!/bin/bash
out=""
prev=""
for a in "$@"; do
  if [ "$prev" = "--output-last-message" ]; then out="$a"; fi
  prev="$a"
done
echo "fake change from agent" >> agent-changes.txt
printf '{"type":"thread.started","thread_id":"fake-thread-1"}\n'
printf '{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}\n'
if [ -n "$out" ]; then
  printf 'Implemented the fake task.\n\nVerification: cargo test --quiet passed\n' > "$out"
fi
exit 0
"#;

const FAKE_SLEEP: &str = r#"#!/bin/bash
sleep 30
exit 0
"#;

struct Env {
    _dir: tempfile::TempDir,
    cfg: Config,
    store: Store,
    at: DateTime<Utc>,
    quota_file: std::path::PathBuf,
    resets_file: std::path::PathBuf,
}

fn setup(script_body: &str) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = Store::new(root.join("state"));
    store.ensure().unwrap();
    let at = utc(2026, 12, 29, 15, 30); // 23:30 in Asia/Shanghai
    let quota_file = root.join("quota.json");
    std::fs::write(&quota_file, serde_json::to_string(&quota(at)).unwrap()).unwrap();
    let resets_file = root.join("resets.json");
    std::fs::write(&resets_file, r#"{"events":[]}"#).unwrap();

    let script = write_script(root, "fake-codex.sh", script_body);
    let mut cfg = Config::default();
    cfg.timezone = "Asia/Shanghai".into();
    cfg.tasks.auto_import = false;
    cfg.quota.poll_seconds = 1;
    cfg.quota.source = "file".into();
    cfg.quota.file = Some(quota_file.to_string_lossy().to_string());
    cfg.executors.codex.bin = script.to_string_lossy().to_string();
    cfg.resets.enabled = false;

    Env {
        _dir: dir,
        cfg,
        store,
        at,
        quota_file,
        resets_file,
    }
}

fn opts(env: &Env) -> RunOptions {
    RunOptions {
        dry_run: false,
        executor: None,
        quota_file: Some(env.quota_file.clone()),
        resets_file: Some(env.resets_file.clone()),
        activity_override: Some(ActivitySnapshot::quiet()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_fake_codex_completes_a_task_in_an_isolated_worktree() {
    let env = setup(FAKE_OK);
    let db = TaskDb::open(&env.store.db_path()).unwrap();
    let t = db.add(&NewTask::new("Add a fake feature"), env.at).unwrap();

    let clk = clock::fixed(env.at);
    let result = runner::run(&env.cfg, &env.store, &clk, &opts(&env))
        .await
        .unwrap();

    assert_eq!(
        result.record.stop_reason.as_deref(),
        Some("completed"),
        "{:?}",
        result.record.stop_detail
    );
    assert_eq!(result.record.tasks.len(), 1);
    let o = &result.record.tasks[0];
    assert_eq!(o.task_id, t.id);
    assert_eq!(o.status, "completed");
    assert!(o.files_changed >= 1, "{o:?}");
    assert!(o.commit.is_some());
    assert!(o.branch.as_deref().unwrap_or("").starts_with("nightshift/"));
    assert!(o
        .verification
        .as_deref()
        .unwrap_or("")
        .contains("cargo test"));

    let done = db.get(&t.id).unwrap().unwrap();
    assert_eq!(done.status, "completed");
    assert_eq!(done.attempts, 1);

    // The committed change lives in the task's isolated worktree.
    let wt = o.worktree.as_ref().unwrap();
    let content = std::fs::read_to_string(Path::new(wt).join("agent-changes.txt")).unwrap();
    assert!(content.contains("fake change from agent"));
    let log = std::fs::read_to_string(o.log_path.as_ref().unwrap()).unwrap();
    assert!(log.contains("thread.started"));

    // A morning report and the session record were persisted.
    assert!(result.report_path.exists());
    let md = &result.report_markdown;
    assert!(md.contains(&t.id) || md.contains("Add a fake feature"));
    assert!(!md.is_empty());
    let sessions = std::fs::read_dir(env.store.sessions_dir()).unwrap().count();
    assert!(sessions >= 1);
    // Lock and STOP are not left behind.
    assert!(!env.store.run_lock_path().exists());
    assert!(!env.store.stop_file().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_user_stop_requeues_the_task_and_stops_the_agent() {
    let env = setup(FAKE_SLEEP);
    let db = TaskDb::open(&env.store.db_path()).unwrap();
    let t = db
        .add(&NewTask::new("A task the user stops"), env.at)
        .unwrap();

    let store_for_stop = env.store.clone();
    let at = env.at;
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        store_for_stop
            .request_stop(at, Some("e2e test stop"))
            .unwrap();
    });

    let clk = clock::fixed(env.at);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(25),
        runner::run(&env.cfg, &env.store, &clk, &opts(&env)),
    )
    .await
    .expect("runner should exit promptly after STOP")
    .unwrap();

    assert_eq!(
        result.record.stop_reason.as_deref(),
        Some("user_stop"),
        "{:?}",
        result.record.stop_detail
    );
    assert_eq!(result.record.tasks.len(), 1);
    assert_eq!(result.record.tasks[0].status, "requeued");
    let again = db.get(&t.id).unwrap().unwrap();
    assert_eq!(
        again.status, "pending",
        "stopped task must go back to the queue"
    );
    assert!(!env.store.run_lock_path().exists());
    assert!(env.store.stop_file().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_hanging_agent_is_killed_at_the_task_timeout() {
    let env = setup(FAKE_SLEEP);
    let db = TaskDb::open(&env.store.db_path()).unwrap();
    let mut nt = NewTask::new("A hanging task");
    nt.max_minutes = 1;
    let t = db.add(&nt, env.at).unwrap();

    let fixed = FixedClock::new(env.at);
    let ticker = fixed.clone();
    tokio::spawn(async move {
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            ticker.advance(Duration::seconds(6));
        }
    });
    let clk: Arc<dyn nightshift::clock::Clock> = Arc::new(fixed);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(25),
        runner::run(&env.cfg, &env.store, &clk, &opts(&env)),
    )
    .await
    .expect("runner should exit promptly after the timeout")
    .unwrap();

    assert_eq!(result.record.tasks.len(), 1);
    assert_eq!(result.record.tasks[0].status, "failed");
    assert_eq!(
        result.record.tasks[0].stop_reason.as_deref(),
        Some("task_timeout")
    );
    let failed = db.get(&t.id).unwrap().unwrap();
    assert_eq!(failed.status, "failed");
    assert!(failed.result.unwrap_or_default().contains("timeout"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_user_activity_gate_is_wired_into_the_runner() {
    let env = setup(FAKE_OK);
    let db = TaskDb::open(&env.store.db_path()).unwrap();
    let t = db
        .add(
            &NewTask::new("should not run while the user is active"),
            env.at,
        )
        .unwrap();

    let mut o = opts(&env);
    o.activity_override = Some(ActivitySnapshot {
        user_active: true,
        other_codex_running: false,
    });
    let clk = clock::fixed(env.at);
    let result = runner::run(&env.cfg, &env.store, &clk, &o).await.unwrap();

    assert_eq!(
        result.record.stop_reason.as_deref(),
        Some("skip:user_active"),
        "{:?}",
        result.record.stop_detail
    );
    assert!(result.record.tasks.is_empty());
    assert_eq!(db.get(&t.id).unwrap().unwrap().status, "pending");
    assert!(!env.store.run_lock_path().exists());
}
