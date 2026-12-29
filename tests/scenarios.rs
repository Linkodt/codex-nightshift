#![allow(clippy::field_reassign_with_default)]
//! Acceptance scenarios for the scheduling engine and the quota guard.
//!
//! One test per scenario from docs/TESTING.md — every key scheduling decision
//! is exercised with a frozen clock, synthetic quota snapshots and synthetic
//! reset events. Nothing here touches real quota.

use chrono::{DateTime, Duration, TimeZone, Utc};
use nightshift::config::Config;
use nightshift::executor;
use nightshift::guard::{self, GuardBaseline, GuardContext, GuardVerdict};
use nightshift::model::{QuotaSnapshot, QuotaWindow, WindowKind};
use nightshift::resets::{merge_events, ResetEvent, ResetKind, ResetStage};
use nightshift::scheduler::{self, Decision, Scenario, SchedulerInput};
use nightshift::store::Store;
use nightshift::tasks::{NewTask, TaskDb};

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
}

/// 22:00 in Asia/Shanghai on 2026-12-29.
fn now() -> DateTime<Utc> {
    utc(2026, 12, 29, 14, 0)
}

/// 05:00 Asia/Shanghai on 2026-12-30 — inside the 23:00–07:30 night window.
fn weekly_reset() -> DateTime<Utc> {
    utc(2026, 12, 29, 21, 0)
}

fn cfg() -> Config {
    let mut c = Config::default();
    c.timezone = "Asia/Shanghai".into();
    c
}

fn short_window(resets_at: DateTime<Utc>, used: f64) -> QuotaWindow {
    QuotaWindow {
        limit_id: "codex".into(),
        limit_name: None,
        slot: "primary".into(),
        kind: WindowKind::Short,
        used_percent: used,
        window_minutes: Some(300),
        resets_at: Some(resets_at),
    }
}

fn weekly_window(resets_at: DateTime<Utc>, used: f64) -> QuotaWindow {
    QuotaWindow {
        limit_id: "codex".into(),
        limit_name: None,
        slot: "secondary".into(),
        kind: WindowKind::Weekly,
        used_percent: used,
        window_minutes: Some(10080),
        resets_at: Some(resets_at),
    }
}

/// A snapshot captured at `at` whose weekly window resets at `weekly_reset`.
/// `short_reset_at` lets short-window-only scenarios be expressed explicitly.
fn snapshot_with(
    at: DateTime<Utc>,
    weekly_reset: Option<DateTime<Utc>>,
    weekly_used: f64,
    short_reset_at: DateTime<Utc>,
) -> QuotaSnapshot {
    let mut windows = vec![short_window(short_reset_at, 10.0)];
    if let Some(r) = weekly_reset {
        windows.push(weekly_window(r, weekly_used));
    }
    QuotaSnapshot {
        captured_at: at,
        source: "test".into(),
        plan_type: Some("plus".into()),
        account_fingerprint: Some("acct-1".into()),
        primary_limit_id: Some("codex".into()),
        windows,
        rate_limit_reached: false,
        rate_limit_reached_type: None,
        reset_credits_available: None,
        notes: None,
    }
}

/// Default snapshot for the "normal weekly reset tomorrow" setup. The short
/// window resets outside the night window so it never matches.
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
        id: format!("test-{}-{}", stage.as_str(), kind.as_str()),
        title: Some("synthetic test event".into()),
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

fn decide_and_assert_scenario(
    cfg: &Config,
    snap: &QuotaSnapshot,
    events: &[ResetEvent],
) -> Decision {
    decide_with(cfg, snap.captured_at, Some(snap), events, 3)
}

fn baseline(cfg: &Config, d: &Decision, q: &QuotaSnapshot, at: DateTime<Utc>) -> GuardBaseline {
    GuardBaseline::from_decision(d, q, cfg, at)
}

fn context<'a>(
    at: DateTime<Utc>,
    q: Option<&'a QuotaSnapshot>,
    b: &'a GuardBaseline,
) -> GuardContext<'a> {
    GuardContext {
        now: at,
        quota: q,
        quota_error: None,
        baseline: b,
        user_stop: None,
        landed_event: None,
        user_active: false,
        other_codex_running: false,
    }
}

fn is_stop(v: &GuardVerdict) -> Option<String> {
    match v {
        GuardVerdict::Continue => None,
        GuardVerdict::Stop(s) => Some(s.kind().to_string()),
    }
}

// ─────────────────────────── scenarios 1–9 ────────────────────────────────

#[test]
fn s01_normal_weekly_reset_tomorrow_runs_with_5_percent_reserve() {
    let cfg = cfg();
    let q = snapshot();
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    assert!(d.should_run, "{:?}", d.reason_code);
    assert_eq!(d.scenario, Scenario::NormalWeeklyReset);
    assert_eq!(d.weekly_reserve_percent, 5.0);
    assert_eq!(d.planned_start, Some(utc(2026, 12, 29, 15, 0))); // 23:00 local
    assert_eq!(d.planned_end, Some(weekly_reset() - Duration::minutes(30)));
    assert!(d.explanation.iter().any(|x| x.contains("weekly")));
    assert!(d.stop_conditions.iter().any(|c| c.kind == "quota_reserve"));
}

#[test]
fn s02_confirmed_official_timed_reset_runs_with_10_percent_reserve() {
    let cfg = cfg();
    let q = snapshot_with(
        now(),
        Some(utc(2027, 1, 5, 21, 0)),
        40.0,
        now() + Duration::hours(12),
    );
    let mut e = event(ResetStage::Scheduled, true, ResetKind::Full);
    e.expected_start = Some(utc(2026, 12, 29, 19, 0)); // 03:00 local — inside the window
    e.confidence = 1.0;
    let d = decide_and_assert_scenario(&cfg, &q, &[e]);
    assert!(d.should_run, "{:?}", d.reason_code);
    assert_eq!(d.scenario, Scenario::ConfirmedReset);
    assert_eq!(d.weekly_reserve_percent, 10.0);
    assert_eq!(d.planned_end, Some(utc(2026, 12, 29, 18, 30))); // reset − 30 min buffer
    assert!(d
        .reset_event_ids
        .contains(&"test-scheduled-full".to_string()));
}

#[test]
fn s03_official_vague_hint_is_conservative_and_opt_in() {
    let mut cfg = cfg();
    let q = snapshot_with(
        now(),
        Some(utc(2027, 1, 5, 21, 0)),
        40.0,
        now() + Duration::hours(12),
    );
    let mut e = event(ResetStage::Watch, true, ResetKind::Full);
    e.earliest = Some(now());
    e.expires_at = Some(utc(2026, 12, 29, 20, 0)); // 04:00 local
    let d = decide_and_assert_scenario(&cfg, &q, &[e.clone()]);
    assert!(!d.should_run, "vague hint must be off by default");
    assert_eq!(d.scenario, Scenario::VagueOfficial);
    assert_eq!(d.reason_code, "policy_disabled");
    assert_eq!(d.weekly_reserve_percent, 30.0);
    // opt in: conservative 30% reserve and stop before the hint window expires
    cfg.scheduler.policies.vague_official_reset.enabled = true;
    let d2 = decide_and_assert_scenario(&cfg, &q, &[e]);
    assert!(d2.should_run, "{:?}", d2.reason_code);
    assert_eq!(d2.weekly_reserve_percent, 30.0);
    assert_eq!(d2.planned_end, Some(utc(2026, 12, 29, 19, 30)));
}

#[test]
fn s04_promo_reset_moves_earlier_by_two_hours_guard_stops() {
    let cfg = cfg();
    let q = snapshot();
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    let b = baseline(&cfg, &d, &q, now());
    let at = now() + Duration::minutes(30);
    let mut moved = q.clone();
    moved.captured_at = at;
    // weekly reset was 21:00Z; now it is 19:00Z — two hours earlier.
    for w in moved.windows.iter_mut() {
        if w.kind == WindowKind::Weekly {
            w.resets_at = Some(utc(2026, 12, 29, 19, 0));
        }
    }
    let mut c = context(at, Some(&moved), &b);
    c.quota_error = None;
    let kind = is_stop(&guard::check(&c)).expect("guard must stop on an earlier reset time");
    assert_eq!(kind, "reset_time_changed");
}

#[test]
fn s05_promo_reset_delayed_guard_stops() {
    let cfg = cfg();
    let q = snapshot();
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    let b = baseline(&cfg, &d, &q, now());
    let at = now() + Duration::minutes(30);
    let mut moved = q.clone();
    moved.captured_at = at;
    for w in moved.windows.iter_mut() {
        if w.kind == WindowKind::Weekly {
            w.resets_at = Some(utc(2026, 12, 29, 23, 0)); // delayed by two hours
        }
    }
    let c = context(at, Some(&moved), &b);
    assert_eq!(
        is_stop(&guard::check(&c)).as_deref(),
        Some("reset_time_changed")
    );
}

#[test]
fn s06_third_party_forecast_alone_never_runs() {
    let cfg = cfg();
    let q = snapshot_with(
        now(),
        Some(utc(2027, 1, 5, 21, 0)),
        40.0,
        now() + Duration::hours(12),
    );
    let mut e = event(ResetStage::Forecast, false, ResetKind::Full);
    e.forecast_claim = Some(0.79);
    e.confidence = 0.79;
    let d = decide_and_assert_scenario(&cfg, &q, &[e]);
    assert!(!d.should_run);
    assert_eq!(d.scenario, Scenario::ThirdPartyForecast);
    assert_eq!(d.reason_code, "policy_disabled");
    assert!(d
        .explanation
        .iter()
        .any(|x| x.contains("not an official promise")));
}

#[test]
fn s07_banked_reset_cards_are_not_a_scheduled_reset() {
    let cfg = cfg();
    let mut q = snapshot_with(
        now(),
        Some(utc(2027, 1, 5, 21, 0)),
        40.0,
        now() + Duration::hours(12),
    );
    q.reset_credits_available = Some(3);
    let mut e = event(ResetStage::Scheduled, true, ResetKind::Banked);
    e.expected_start = Some(utc(2026, 12, 29, 19, 0));
    let d = decide_and_assert_scenario(&cfg, &q, &[e]);
    assert!(!d.should_run);
    assert_eq!(d.scenario, Scenario::NormalDay);
    assert!(!d.matched_scenarios.contains(&Scenario::ConfirmedReset));
    assert_eq!(d.reason_code, "policy_disabled");
    // A reset bank is never consumed or counted as an automatic refresh.
    assert_eq!(q.reset_credits_available, Some(3));
}

#[test]
fn s08_short_window_refresh_alone_is_not_a_weekly_reset() {
    let cfg = cfg();
    let q = snapshot_with(
        now(),
        Some(utc(2027, 1, 5, 21, 0)),
        40.0,
        utc(2026, 12, 29, 17, 0),
    );
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    assert!(!d.should_run);
    assert_eq!(d.scenario, Scenario::ShortWindowOnly);
    assert_eq!(d.reason_code, "policy_disabled");
    assert!(d.matched_scenarios.contains(&Scenario::ShortWindowOnly));
    assert!(!d.matched_scenarios.contains(&Scenario::NormalWeeklyReset));
}

#[test]
fn s09_remaining_weekly_quota_below_threshold_does_not_run() {
    let cfg = cfg();
    let q = snapshot_with(
        now(),
        Some(weekly_reset()),
        97.0,
        now() + Duration::hours(12),
    );
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    assert!(!d.should_run);
    assert_eq!(d.scenario, Scenario::NormalWeeklyReset);
    assert_eq!(d.reason_code, "reserve");
    // And a low short window also gates the run.
    let short = snapshot_with(
        now(),
        Some(weekly_reset()),
        80.0,
        now() + Duration::hours(12),
    );
    let mut short = short;
    short.windows[0].used_percent = 96.0;
    let d2 = decide_and_assert_scenario(&cfg, &short, &[]);
    assert!(!d2.should_run);
    assert_eq!(d2.reason_code, "short_reserve");
}

// ────────────────────────── scenarios 10–18 ────────────────────────────────

#[test]
fn s10_user_starts_using_codex_during_the_run_stops() {
    let mut cfg = cfg();
    let q = snapshot();
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    let b = baseline(&cfg, &d, &q, now());
    let mut c = context(now() + Duration::minutes(5), Some(&q), &b);
    c.user_active = true;
    assert_eq!(is_stop(&guard::check(&c)).as_deref(), Some("user_active"));

    // At planning time an active user is also respected.
    cfg.scheduler.policies.normal_weekly_reset.enabled = true;
    let active = scheduler::decide(
        &cfg,
        now(),
        &SchedulerInput {
            quota: Some(&q),
            events: &[],
            pending_tasks: 3,
            user_active: true,
            other_codex_running: false,
        },
    );
    assert!(!active.should_run);
    assert_eq!(active.reason_code, "user_active");
}

#[test]
fn s11_network_interruption_stops_the_run() {
    let cfg = cfg();
    let q = snapshot();
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    let b = baseline(&cfg, &d, &q, now());
    let c = GuardContext {
        now: now() + Duration::minutes(5),
        quota: None,
        quota_error: Some("network unreachable"),
        baseline: &b,
        user_stop: None,
        landed_event: None,
        user_active: false,
        other_codex_running: false,
    };
    assert_eq!(
        is_stop(&guard::check(&c)).as_deref(),
        Some("quota_unavailable")
    );
}

#[test]
fn s12_sleep_and_wake_stops_at_planned_end_and_reset_drop_is_detected() {
    let cfg = cfg();
    let q = snapshot();
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    let b = baseline(&cfg, &d, &q, now());
    // The machine slept through the planned end; a fresh snapshot is available.
    let wake = d.planned_end.unwrap() + Duration::minutes(1);
    let fresh = snapshot_with(wake, Some(weekly_reset()), 80.0, wake + Duration::hours(12));
    let c = context(wake, Some(&fresh), &b);
    assert_eq!(is_stop(&guard::check(&c)).as_deref(), Some("planned_end"));

    // Waking to a refilled weekly window (used% dropped abruptly) must stop.
    let at = now() + Duration::minutes(20);
    let refilled = snapshot_with(at, Some(weekly_reset()), 5.0, at + Duration::hours(12));
    let c2 = context(at, Some(&refilled), &b);
    let kind = is_stop(&guard::check(&c2)).unwrap();
    assert!(
        kind == "used_percent_dropped" || kind == "reset_time_changed",
        "unexpected {kind}"
    );
}

#[test]
fn s13_duplicate_source_reports_merge_into_one_event() {
    let mut a = event(ResetStage::Scheduled, true, ResetKind::Full);
    a.id = "same-event".into();
    a.expected_start = Some(utc(2026, 12, 29, 19, 0));
    a.sources.push(nightshift::resets::EventSource {
        provider: "openai".into(),
        author: Some("OpenAI".into()),
        url: Some("https://example.test/a".into()),
        text: None,
        published_at: None,
        official: true,
    });
    let mut b = a.clone();
    b.sources = vec![nightshift::resets::EventSource {
        provider: "gpt-resets".into(),
        author: Some("thsottiaux".into()),
        url: Some("https://example.test/b".into()),
        text: None,
        published_at: None,
        official: true,
    }];
    let merged = merge_events(vec![a, b]);
    assert_eq!(merged.len(), 1);
    assert!(merged[0].sources.len() >= 2);
}

#[test]
fn s14_cross_midnight_window_is_handled() {
    let cfg = cfg();
    // 23:30 local: the window has already started and crosses midnight.
    let late = utc(2026, 12, 29, 15, 30);
    let q_late = snapshot_with(late, Some(weekly_reset()), 80.0, late + Duration::hours(12));
    let d = decide_with(&cfg, late, Some(&q_late), &[], 3);
    assert!(d.should_run, "{:?}", d.reason_code);
    assert_eq!(d.window_end, utc(2026, 12, 29, 23, 30)); // 07:30 next day local
    assert_eq!(d.planned_start, Some(late));
    assert!(d.planned_end.unwrap() < d.window_end);

    // 00:30 local is still inside the same (previous-day-started) night window.
    let after_midnight = utc(2026, 12, 29, 16, 30);
    let q_after = snapshot_with(
        after_midnight,
        Some(weekly_reset()),
        80.0,
        after_midnight + Duration::hours(12),
    );
    let d2 = decide_with(&cfg, after_midnight, Some(&q_after), &[], 3);
    assert_eq!(d2.window_end, utc(2026, 12, 29, 23, 30));
    assert_eq!(d2.planned_start, Some(after_midnight));
    assert!(d2.should_run, "{:?}", d2.reason_code);
}

#[test]
fn s15_all_todos_completed_means_no_run() {
    let cfg = cfg();
    let q = snapshot();
    let d = decide_with(&cfg, now(), Some(&q), &[], 0);
    assert!(!d.should_run);
    assert_eq!(d.reason_code, "no_tasks");
    assert!(d.explanation.iter().any(|x| x.contains("valueless")));
}

#[test]
fn s16_agent_hanging_or_exiting_abnormally_is_classified() {
    // A hang is bounded by the per-task timeout; a non-zero exit becomes a
    // failed task. The full runner path is covered by tests/e2e_fake_agent.rs;
    // here we assert the task record/status machinery is deterministic.
    let db = TaskDb::in_memory().unwrap();
    let t = db.add(&NewTask::new("hanging task"), now()).unwrap();
    let claimed = db.claim_next(now(), "run-test").unwrap().unwrap();
    assert_eq!(claimed.id, t.id);
    assert_eq!(claimed.status, "running");
    assert_eq!(claimed.attempts, 1);
    // Abnormal exit path → failed, with the error retained for the report.
    db.fail(&claimed.id, Some("executor failed: exit code 7"), now())
        .unwrap();
    let after = db.get(&claimed.id).unwrap().unwrap();
    assert_eq!(after.status, "failed");
    assert!(after.result.unwrap().contains("exit code 7"));
}

#[test]
fn s17_local_quota_data_stale_means_no_run() {
    let cfg = cfg();
    let old = now() - Duration::minutes(45);
    let q = snapshot_with(old, Some(weekly_reset()), 80.0, now() + Duration::hours(12));
    let d = decide_with(&cfg, now(), Some(&q), &[], 3);
    assert!(!d.should_run);
    assert_eq!(d.reason_code, "quota_stale");
    assert!(d.warnings.iter().any(|w| w.contains("stale")));

    // Also unrecoverable by the guard: stale snapshots stop a live run.
    let fresh = snapshot();
    let d2 = decide_and_assert_scenario(&cfg, &fresh, &[]);
    let b = baseline(&cfg, &d2, &fresh, now());
    let c = context(now() + Duration::minutes(30), Some(&q), &b);
    assert_eq!(is_stop(&guard::check(&c)).as_deref(), Some("quota_stale"));
}

#[test]
fn s18_weekly_reset_during_task_stops_immediately() {
    let cfg = cfg();
    let q = snapshot();
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    let b = baseline(&cfg, &d, &q, now());
    let after = weekly_reset() + Duration::minutes(1);
    let mut rolled = snapshot_with(
        after,
        Some(utc(2027, 1, 6, 21, 0)),
        2.0,
        after + Duration::hours(12),
    );
    rolled.windows[1].resets_at = Some(utc(2027, 1, 6, 21, 0));
    // The ordinary planned end already fell 30 minutes before the reset; this
    // guard test simulates a session that was allowed to run past it so that
    // the reset detection branch itself is exercised.
    let mut b_after = b.clone();
    b_after.planned_end = after + Duration::hours(1);
    let c = context(after, Some(&rolled), &b_after);
    let kind = is_stop(&guard::check(&c)).expect("guard must stop once the weekly reset lands");
    assert!(
        kind == "reset_time_changed" || kind == "reset_detected" || kind == "used_percent_dropped",
        "got {kind}"
    );

    // An official landed event is an immediate stop too.
    let mut landed = event(ResetStage::Landed, true, ResetKind::Full);
    landed.actual_at = Some(after);
    let fresh = snapshot_with(
        after,
        Some(utc(2027, 1, 6, 21, 0)),
        20.0,
        after + Duration::hours(12),
    );
    let mut c2 = context(after, Some(&fresh), &b_after);
    c2.landed_event = Some(&landed);
    assert_eq!(
        is_stop(&guard::check(&c2)).as_deref(),
        Some("official_reset_landed")
    );
}

// ────────────────────────── scenarios 19–22 ────────────────────────────────

#[test]
fn s19_sleepytoken_not_installed_falls_back_to_codex() {
    let mut cfg = cfg();
    cfg.executors.sleepytoken.bin = "/definitely/not/installed/sleepytoken".into();
    cfg.executors.codex.bin = "codex".into();
    let names = executor::available_names(&cfg);
    assert!(names.iter().any(|(n, ok)| *n == "sleepytoken" && !*ok));
    let e = executor::resolve(&cfg, Some("sleepytoken"));
    assert_eq!(
        e.name(),
        "codex",
        "missing SleepyToken should fall back to the default Codex executor"
    );
    // Auto quota source also does not fail hard when SleepyToken is absent.
    let q = snapshot();
    let d = decide_with(&cfg, now(), Some(&q), &[], 2);
    assert!(d.should_run, "{:?}", d.reason_code);
}

#[test]
fn s20_plan_without_5h_window_can_still_run() {
    let cfg = cfg();
    let mut q = snapshot();
    q.windows.retain(|w| w.kind != WindowKind::Short);
    assert!(q.short_window().is_none());
    let d = decide_and_assert_scenario(&cfg, &q, &[]);
    assert!(d.should_run, "{:?}", d.reason_code);
    assert_eq!(d.short_remaining, None);
    assert!(d
        .explanation
        .iter()
        .any(|x| x.contains("not present in this plan")));
}

#[test]
fn s21_promo_reset_overlapping_weekly_reset_prefers_confirmed_and_reserves_10() {
    let cfg = cfg();
    let q = snapshot(); // weekly resets at 21:00Z inside the window
    let mut e = event(ResetStage::Scheduled, true, ResetKind::Full);
    e.id = "promo".into();
    e.expected_start = Some(utc(2026, 12, 29, 20, 0));
    let d = decide_and_assert_scenario(&cfg, &q, &[e]);
    assert!(d.should_run);
    assert_eq!(
        d.scenario,
        Scenario::ConfirmedReset,
        "a confirmed reset outranks the ordinary weekly reset"
    );
    assert!(d.matched_scenarios.contains(&Scenario::NormalWeeklyReset));
    assert!(d.matched_scenarios.contains(&Scenario::ConfirmedReset));
    assert_eq!(d.weekly_reserve_percent, 10.0);
    assert_eq!(d.planned_end, Some(utc(2026, 12, 29, 19, 30)));
}

#[test]
fn s22_crash_restart_does_not_duplicate_running_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    store.ensure().unwrap();
    let db = TaskDb::open(&store.db_path()).unwrap();
    let t = db.add(&NewTask::new("survive a crash"), now()).unwrap();
    let claimed = db.claim_next(now(), "run-before-crash").unwrap().unwrap();
    assert_eq!(claimed.id, t.id);
    // Run lock is exclusive: a second concurrent session is refused...
    let lock = store.acquire_run_lock("run-before-crash", now()).unwrap();
    drop(lock);
    // A live lock held by a different process is refused.
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let foreign = serde_json::json!({"pid": child.id(), "run_id": "foreign", "started_at": now()});
    std::fs::write(store.run_lock_path(), foreign.to_string()).unwrap();
    assert!(store.acquire_run_lock("run-after-crash", now()).is_err());
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(store.run_lock_path());
    // ...and after a crash the stale `running` task goes back to pending
    // exactly once, without being completed or duplicated.
    let recovered = db
        .recover_stale_running(now() + Duration::minutes(1), None)
        .unwrap();
    assert_eq!(recovered, 1);
    let again = db.get(&t.id).unwrap().unwrap();
    assert_eq!(again.status, "pending");
    assert_eq!(again.attempts, 1);
    assert_eq!(db.list().unwrap().len(), 1);
    let claimed_again = db
        .claim_next(now() + Duration::minutes(1), "run-after-crash")
        .unwrap()
        .unwrap();
    assert_eq!(claimed_again.id, t.id);
    assert_eq!(claimed_again.attempts, 2);
    assert_eq!(db.list().unwrap().len(), 1);
    // A new run can acquire the lock now that the old one is gone.
    let lock2 = store
        .acquire_run_lock("run-after-crash", now() + Duration::minutes(1))
        .unwrap();
    drop(lock2);
}
