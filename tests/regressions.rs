#![allow(clippy::field_reassign_with_default)]
//! Regression tests for the findings of the v0.1.0 audit.
//!
//! Each test pins one concrete failure mode that was fixed after the audit:
//! a scheduler gate that was hardcoded, an event merge that promoted a hint to
//! an official deadline, a lock-drop that removed someone else's lock, and so
//! on. Everything is synthetic: fixed clocks, fixture quota and temp repos.

use chrono::{DateTime, Duration, TimeZone, Utc};
use nightshift::config::Config;
use nightshift::model::{QuotaSnapshot, QuotaWindow, WindowKind};
use nightshift::resets::{merge_events, ResetEvent, ResetKind, ResetStage};
use nightshift::scheduler::{self, Decision, Scenario, SchedulerInput};
use nightshift::store::Store;
use nightshift::tasks::{NewTask, Task, TaskDb};
use nightshift::worktree;

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
}

/// 22:00 in Asia/Shanghai on 2026-12-29.
fn now() -> DateTime<Utc> {
    utc(2026, 12, 29, 14, 0)
}

/// 05:00 Asia/Shanghai on 2026-12-30.
fn weekly_reset() -> DateTime<Utc> {
    utc(2026, 12, 29, 21, 0)
}

fn cfg() -> Config {
    let mut c = Config::default();
    c.timezone = "Asia/Shanghai".into();
    c
}

fn snapshot_with(
    at: DateTime<Utc>,
    weekly_reset: Option<DateTime<Utc>>,
    weekly_used: f64,
    short_reset_at: DateTime<Utc>,
) -> QuotaSnapshot {
    QuotaSnapshot {
        captured_at: at,
        source: "test".into(),
        plan_type: Some("plus".into()),
        account_fingerprint: Some("acct-1".into()),
        primary_limit_id: Some("codex".into()),
        windows: vec![
            QuotaWindow {
                limit_id: "codex".into(),
                limit_name: None,
                slot: "primary".into(),
                kind: WindowKind::Short,
                used_percent: 10.0,
                window_minutes: Some(300),
                resets_at: Some(short_reset_at),
            },
            QuotaWindow {
                limit_id: "codex".into(),
                limit_name: None,
                slot: "secondary".into(),
                kind: WindowKind::Weekly,
                used_percent: weekly_used,
                window_minutes: Some(10080),
                resets_at: weekly_reset,
            },
        ],
        rate_limit_reached: false,
        rate_limit_reached_type: None,
        reset_credits_available: None,
        notes: None,
    }
}

fn snapshot() -> QuotaSnapshot {
    snapshot_with(
        now(),
        Some(weekly_reset()),
        80.0,
        now() + Duration::hours(12),
    )
}

fn event(stage: ResetStage, official: bool, kind: ResetKind) -> ResetEvent {
    ResetEvent {
        id: format!("reg-{}-{}", stage.as_str(), kind.as_str()),
        title: Some("synthetic regression event".into()),
        stage,
        reset_type: kind,
        scope: "all".into(),
        plans: vec![],
        official,
        confidence: 0.9,
        expected_start: None,
        earliest: None,
        latest: None,
        actual_at: None,
        announced_at: Some(now() - Duration::hours(1)),
        expires_at: None,
        forecast_claim: None,
        sources: vec![],
        last_updated: now(),
    }
}

fn decide_with(
    cfg: &Config,
    at: DateTime<Utc>,
    snap: Option<&QuotaSnapshot>,
    events: &[ResetEvent],
    pending: usize,
) -> Decision {
    scheduler::decide(
        cfg,
        at,
        &SchedulerInput {
            quota: snap,
            events,
            pending_tasks: pending,
            user_active: false,
            other_codex_running: false,
        },
    )
}

#[test]
fn already_reset_is_never_runnable_even_if_its_policy_is_enabled() {
    let mut c = cfg();
    c.scheduler.policies.already_reset.enabled = true;
    c.scheduler.policies.already_reset.weekly_reserve_percent = 0.0;
    let q = snapshot();
    let mut e = event(ResetStage::Landed, true, ResetKind::Full);
    e.actual_at = Some(now() - Duration::hours(2));
    e.announced_at = Some(now() - Duration::hours(3));

    let d = decide_with(&c, now(), Some(&q), &[e], 3);

    assert!(!d.should_run, "a landed reset must protect the new quota");
    assert_eq!(d.scenario, Scenario::AlreadyReset);
    assert_eq!(d.reason_code, "recent_reset");
}

#[test]
fn merging_an_unofficial_schedule_with_an_official_hint_does_not_create_a_confirmed_reset() {
    let mut watch = event(ResetStage::Watch, true, ResetKind::Full);
    watch.id = "official-watch".into();
    watch.earliest = Some(utc(2026, 12, 29, 20, 0));
    watch.expires_at = Some(utc(2026, 12, 30, 0, 0));

    let mut scheduled = event(ResetStage::Scheduled, false, ResetKind::Full);
    scheduled.id = "third-party-schedule".into();
    scheduled.expected_start = Some(utc(2026, 12, 29, 20, 0));
    scheduled.confidence = 0.4;

    // Order must not matter: the merged record may never upgrade an
    // unverified schedule to official just because it overlaps a public hint.
    for pair in [
        vec![watch.clone(), scheduled.clone()],
        vec![scheduled.clone(), watch.clone()],
    ] {
        let merged = merge_events(pair);
        assert_eq!(merged.len(), 1);
        assert!(
            !merged[0].official,
            "official must follow the primary record"
        );
        let d = decide_with(&cfg(), now(), Some(&snapshot()), &merged, 3);
        assert_ne!(
            d.scenario,
            Scenario::ConfirmedReset,
            "an unverified schedule is not a confirmed deadline"
        );
    }
}

#[test]
fn planned_end_uses_the_earliest_deadline_across_all_matched_scenarios() {
    // The ordinary weekly reset (21:00Z) is earlier than the announced promo
    // reset (20:00Z). The confirmed promo is the selected scenario, but its
    // 30-minute safety stop lands at 19:30Z, which is later than the weekly
    // reset stop (20:30Z). The plan must end at 18:30Z regardless.
    let q = snapshot_with(
        now(),
        Some(utc(2026, 12, 29, 19, 0)),
        80.0,
        now() + Duration::hours(12),
    );
    let mut e = event(ResetStage::Scheduled, true, ResetKind::Full);
    e.expected_start = Some(utc(2026, 12, 29, 20, 0));
    let d = decide_with(&cfg(), now(), Some(&q), &[e], 3);

    assert_eq!(d.scenario, Scenario::ConfirmedReset);
    assert!(d.matched_scenarios.contains(&Scenario::NormalWeeklyReset));
    assert_eq!(d.planned_end, Some(utc(2026, 12, 29, 18, 30)));
    assert!(d
        .stop_conditions
        .iter()
        .any(|c| c.kind == "reset_deadline" && c.at == Some(utc(2026, 12, 29, 18, 30))));
}

#[test]
fn reserve_is_the_highest_of_all_enabled_matched_policies() {
    let mut c = cfg();
    c.scheduler.policies.vague_official_reset.enabled = true;
    let q = snapshot_with(
        now(),
        Some(weekly_reset()),
        40.0,
        now() + Duration::hours(12),
    );

    let mut confirmed = event(ResetStage::Scheduled, true, ResetKind::Full);
    confirmed.id = "confirmed".into();
    confirmed.expected_start = Some(utc(2026, 12, 29, 20, 0));

    let mut vague = event(ResetStage::Watch, true, ResetKind::Full);
    vague.id = "vague".into();
    vague.earliest = Some(utc(2026, 12, 29, 19, 0));
    vague.expires_at = Some(utc(2026, 12, 29, 22, 0));

    let d = decide_with(&c, now(), Some(&q), &[confirmed, vague], 3);

    assert!(d.should_run, "{:?}", d.reason_code);
    assert_eq!(d.scenario, Scenario::ConfirmedReset);
    assert!(d.matched_scenarios.contains(&Scenario::VagueOfficial));
    assert_eq!(
        d.weekly_reserve_percent, 30.0,
        "both enabled policies apply: the larger reserve wins"
    );
}

#[test]
fn plan_scoped_events_that_cover_different_plans_do_not_merge() {
    let mut plus = event(ResetStage::Scheduled, true, ResetKind::Full);
    plus.id = "plus-only".into();
    plus.scope = "plus".into();
    plus.expected_start = Some(utc(2026, 12, 29, 20, 0));

    let mut team = plus.clone();
    team.id = "team-only".into();
    team.scope = "team".into();

    let merged = merge_events(vec![plus, team]);

    assert_eq!(merged.len(), 2, "different plans are different episodes");
    assert!(merged.iter().any(|e| e.covers_plan(Some("plus"))));
    assert!(merged.iter().any(|e| e.covers_plan(Some("team"))));
}

#[test]
fn config_validation_rejects_bad_timezones_unsafe_binds_and_overflowing_numbers() {
    let good = Config::default();
    assert!(good.validate().is_ok());

    let mut c = Config::default();
    c.timezone = "Mars/Olympus".into();
    assert!(
        c.validate().is_err(),
        "a timezone typo must not fall back to UTC"
    );

    let mut c = Config::default();
    c.dashboard.bind = "0.0.0.0".into();
    assert!(
        c.validate().is_err(),
        "the dashboard must stay loopback-only"
    );
    c.dashboard.bind = "::1".into();
    assert!(c.validate().is_ok());

    let mut c = Config::default();
    c.scheduler.max_session_minutes = 1_000_000_000_000;
    assert!(
        c.validate().is_err(),
        "out-of-range minutes must fail validation"
    );

    let mut c = Config::default();
    c.scheduler.recent_reset_window_hours = 1e300;
    assert!(c.validate().is_err());

    let mut c = Config::default();
    c.scheduler.recent_reset_window_hours = f64::NAN;
    assert!(c.validate().is_err());
}

#[test]
fn dropping_a_run_lock_never_removes_a_foreign_lock() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    store.ensure().unwrap();
    let lock = store.acquire_run_lock("run-mine", now()).unwrap();
    let raw = std::fs::read_to_string(store.run_lock_path()).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    v["token"] = serde_json::Value::String("someone-else's-token".into());
    std::fs::write(store.run_lock_path(), v.to_string()).unwrap();

    drop(lock);

    assert!(
        store.run_lock_path().exists(),
        "a guard must only remove the exact lock file it created"
    );
}

#[test]
fn recovery_leaves_the_current_runs_tasks_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    store.ensure().unwrap();
    let db = TaskDb::open(&store.db_path()).unwrap();
    let t = db
        .add(&NewTask::new("owned by the live runner"), now())
        .unwrap();
    let claimed = db.claim_next(now(), "run-live").unwrap().unwrap();
    assert_eq!(claimed.id, t.id);

    assert_eq!(
        db.recover_stale_running(now(), Some("run-live")).unwrap(),
        0,
        "a restart must not steal the tasks of a runner that is still alive"
    );
    assert_eq!(db.get(&t.id).unwrap().unwrap().status, "running");

    assert_eq!(
        db.recover_stale_running(now(), Some("run-other")).unwrap(),
        1
    );
    assert_eq!(db.get(&t.id).unwrap().unwrap().status, "pending");
}

fn git_in(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn worktree_opt_out_never_auto_commits_the_users_checkout_but_still_reports_the_diff() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&repo, &["init", "-q"]);
    git_in(&repo, &["config", "user.email", "test@example.com"]);
    git_in(&repo, &["config", "user.name", "Test"]);
    std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
    git_in(&repo, &["add", "-A"]);
    git_in(&repo, &["commit", "-q", "-m", "init"]);
    let before = git_in(&repo, &["rev-parse", "HEAD"]);

    let store = Store::new(dir.path().join("state"));
    store.ensure().unwrap();
    let mut c = cfg();
    c.worktree.enabled = false;
    c.worktree.auto_commit = true;

    let task = Task {
        id: "task-001".into(),
        title: "touch the users checkout".into(),
        description: String::new(),
        priority: 1,
        repo: Some(repo.to_string_lossy().to_string()),
        max_minutes: 10,
        depends_on: vec![],
        status: "running".into(),
        created_at: now(),
        updated_at: now(),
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

    let wt = worktree::prepare(&c, &store, &task, now()).unwrap();
    assert!(!wt.managed);
    assert_eq!(wt.path, repo);

    std::fs::write(repo.join("a.txt"), "hello\nplease do not commit me\n").unwrap();
    std::fs::write(repo.join("user-dirty.txt"), "untracked user work\n").unwrap();
    let commit = worktree::commit_all(&c, &wt, &task.id, &task.title).unwrap();
    assert!(
        commit.is_none(),
        "worktree.enabled=false must never auto-commit the user's checkout"
    );
    assert_eq!(git_in(&repo, &["rev-parse", "HEAD"]), before);

    let stats = worktree::diff_stats(&wt, None);
    assert!(
        stats.files_changed >= 1,
        "the diff is still reported against the recorded base: {stats:?}"
    );
}
