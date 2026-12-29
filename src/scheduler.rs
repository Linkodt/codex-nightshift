//! The scheduling engine: decide whether the coming night window should run,
//! which policy applies, how much weekly quota to reserve and when to stop.

use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

use crate::config::{Config, Policies, PolicyRule};
use crate::model::QuotaSnapshot;
use crate::model::WindowKind;
use crate::resets::{ResetEvent, ResetKind, ResetStage};
use crate::timeutil::{fmt_local, parse_tz, upcoming_night, NightWindow};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scenario {
    /// A new round already landed very recently: protect the fresh quota.
    AlreadyReset,
    /// Official announcement of a timed automatic reset that covers the user.
    ConfirmedReset,
    /// Official hint with a vague time.
    VagueOfficial,
    /// The ordinary weekly quota resets inside the coming night window.
    NormalWeeklyReset,
    /// Only the rolling short window refreshes — never a weekly reset.
    ShortWindowOnly,
    /// Only a third-party probability forecast exists — not a promise.
    ThirdPartyForecast,
    /// No reset is expected: an ordinary workday.
    NormalDay,
}

impl Scenario {
    pub fn key(&self) -> &'static str {
        match self {
            Scenario::AlreadyReset => "already_reset",
            Scenario::ConfirmedReset => "confirmed_reset",
            Scenario::VagueOfficial => "vague_official_reset",
            Scenario::NormalWeeklyReset => "normal_weekly_reset",
            Scenario::ShortWindowOnly => "short_window_only",
            Scenario::ThirdPartyForecast => "third_party_forecast",
            Scenario::NormalDay => "normal_day",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Scenario::AlreadyReset => "a new quota round already landed — protect the fresh quota",
            Scenario::ConfirmedReset => "official confirmed reset with a time, covering this plan",
            Scenario::VagueOfficial => "official hint about a reset, time not specific",
            Scenario::NormalWeeklyReset => "ordinary weekly quota reset during the night window",
            Scenario::ShortWindowOnly => "only the short rolling window refreshes",
            Scenario::ThirdPartyForecast => "only a third-party forecast exists (not a promise)",
            Scenario::NormalDay => "ordinary workday — no reset expected",
        }
    }

    pub fn policy<'a>(&self, p: &'a Policies) -> &'a PolicyRule {
        match self {
            Scenario::AlreadyReset => &p.already_reset,
            Scenario::ConfirmedReset => &p.confirmed_reset,
            Scenario::VagueOfficial => &p.vague_official_reset,
            Scenario::NormalWeeklyReset => &p.normal_weekly_reset,
            Scenario::ShortWindowOnly => &p.short_window_only,
            Scenario::ThirdPartyForecast => &p.third_party_forecast,
            Scenario::NormalDay => &p.normal_day,
        }
    }

    /// Higher = more specific / more important when several scenarios match.
    pub fn priority(&self) -> u8 {
        match self {
            Scenario::AlreadyReset => 70,
            Scenario::ConfirmedReset => 60,
            Scenario::VagueOfficial => 50,
            Scenario::NormalWeeklyReset => 40,
            Scenario::ShortWindowOnly => 30,
            Scenario::ThirdPartyForecast => 20,
            Scenario::NormalDay => 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StopCondition {
    pub kind: String,
    pub at: Option<DateTime<Utc>>,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Decision {
    pub now: DateTime<Utc>,
    pub should_run: bool,
    pub scenario: Scenario,
    pub reason_code: String,
    pub explanation: Vec<String>,
    pub weekly_reserve_percent: f64,
    pub weekly_remaining: Option<f64>,
    pub short_remaining: Option<f64>,
    pub planned_start: Option<DateTime<Utc>>,
    pub planned_end: Option<DateTime<Utc>>,
    pub stop_conditions: Vec<StopCondition>,
    pub next_weekly_reset: Option<DateTime<Utc>>,
    pub next_short_reset: Option<DateTime<Utc>>,
    pub next_reset: Option<DateTime<Utc>>,
    pub matched_scenarios: Vec<Scenario>,
    pub reset_event_ids: Vec<String>,
    pub warnings: Vec<String>,
    pub window_start: DateTime<Utc>,
    pub window_end: DateTime<Utc>,
}

pub struct SchedulerInput<'a> {
    pub quota: Option<&'a QuotaSnapshot>,
    pub events: &'a [ResetEvent],
    pub pending_tasks: usize,
    /// Whether the user appears to be actively using the computer right now.
    pub user_active: bool,
    /// Whether a Codex process other than ours is already running.
    pub other_codex_running: bool,
}

fn tz_of(cfg: &Config) -> Tz {
    parse_tz(&cfg.timezone).unwrap_or(chrono_tz::UTC)
}

fn fmt(dt: DateTime<Utc>, tz: Tz) -> String {
    fmt_local(dt, tz)
}

fn event_interval(e: &ResetEvent) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    let a = e.earliest.or(e.expected_start).or(e.announced_at);
    let b = e.latest.or(e.expires_at).or(e.expected_start);
    (a, b)
}

/// Evaluate the coming/current night window.
pub fn decide(cfg: &Config, now: DateTime<Utc>, input: &SchedulerInput) -> Decision {
    let tz = tz_of(cfg);
    let sc = &cfg.scheduler;
    let night_start = crate::timeutil::parse_hm(&cfg.night.start)
        .unwrap_or_else(|_| chrono::NaiveTime::from_hms_opt(23, 0, 0).expect("valid time"));
    let night_end = crate::timeutil::parse_hm(&cfg.night.end)
        .unwrap_or_else(|_| chrono::NaiveTime::from_hms_opt(7, 30, 0).expect("valid time"));
    let window: NightWindow = upcoming_night(now, tz, night_start, night_end);

    let mut d = Decision {
        now,
        should_run: false,
        scenario: Scenario::NormalDay,
        reason_code: "unset".into(),
        explanation: Vec::new(),
        weekly_reserve_percent: 0.0,
        weekly_remaining: None,
        short_remaining: None,
        planned_start: None,
        planned_end: None,
        stop_conditions: Vec::new(),
        next_weekly_reset: None,
        next_short_reset: None,
        next_reset: None,
        matched_scenarios: Vec::new(),
        reset_event_ids: Vec::new(),
        warnings: Vec::new(),
        window_start: window.start,
        window_end: window.end,
    };

    let quota = input.quota;
    let weekly = quota.and_then(|q| q.weekly_window());
    let short = quota.and_then(|q| q.short_window());
    d.weekly_remaining = weekly.map(|w| w.effective_remaining(now));
    d.short_remaining = short.map(|w| w.effective_remaining(now));
    d.next_weekly_reset = weekly.and_then(|w| w.effective_resets_at(now));
    d.next_short_reset = short.and_then(|w| w.effective_resets_at(now));

    match quota {
        None => {
            d.explanation
                .push("Quota is unavailable: no snapshot could be read.".into());
            d.reason_code = "quota_unknown".into();
            return d;
        }
        Some(q) => {
            d.explanation.push(format!(
                "Quota source: {} (captured {}; {}s old).",
                q.source,
                fmt(q.captured_at, tz),
                q.age_seconds(now)
            ));
            if let Some(p) = q.plan_type.as_deref() {
                d.explanation.push(format!("Plan type: {p}."));
            }
            if q.is_stale(now, cfg.quota.max_age_minutes) {
                d.warnings.push(format!(
                    "Quota snapshot is stale: older than {} minutes.",
                    cfg.quota.max_age_minutes
                ));
            }
        }
    }

    if let Some(w) = weekly {
        let reset = match w.effective_resets_at(now) {
            Some(t) => format!(
                "resets {} (in {})",
                fmt(t, tz),
                crate::timeutil::fmt_duration(t - now)
            ),
            None => "reset time unknown".to_string(),
        };
        d.explanation.push(format!(
            "Weekly quota: {:.1}% left (used {:.1}%), {}.",
            w.remaining_percent(),
            w.used_percent,
            reset
        ));
    } else {
        d.explanation
            .push("Weekly quota window: not reported by the source (not fabricated).".into());
    }
    if let Some(w) = short {
        let reset = w
            .effective_resets_at(now)
            .map(|t| {
                format!(
                    "resets {} (in {})",
                    fmt(t, tz),
                    crate::timeutil::fmt_duration(t - now)
                )
            })
            .unwrap_or_else(|| "reset time unknown".to_string());
        d.explanation.push(format!(
            "Short rolling window: {:.1}% left, {} minutes, {}.",
            w.remaining_percent(),
            w.window_minutes.unwrap_or(0),
            reset
        ));
    } else {
        d.explanation.push(
            "Short window: not present in this plan/source (this does not block scheduling)."
                .into(),
        );
    }

    let plan = quota.and_then(|q| q.plan_type.as_deref());
    let recent_start = now - Duration::minutes((sc.recent_reset_window_hours * 60.0) as i64);

    // --- match every scenario that applies ---------------------------------
    let mut matched: Vec<Scenario> = Vec::new();
    let mut matched_ids: Vec<String> = Vec::new();

    let landed_recent: Vec<&ResetEvent> = input
        .events
        .iter()
        .filter(|e| {
            e.stage.is_landed()
                && e.reset_type != ResetKind::Banked
                && e.covers_plan(plan)
                && e.actual_at.is_some_and(|t| t >= recent_start && t <= now)
        })
        .collect();
    if !landed_recent.is_empty() {
        matched.push(Scenario::AlreadyReset);
        for e in &landed_recent {
            matched_ids.push(e.id.clone());
            d.explanation.push(format!(
                "A reset landed at {} — within the last {} hours. Protecting the new quota round is the priority.",
                e.actual_at.map(|t| fmt(t, tz)).unwrap_or_default(),
                sc.recent_reset_window_hours
            ));
        }
    }

    let confirmed: Vec<&ResetEvent> = input
        .events
        .iter()
        .filter(|e| {
            e.stage == ResetStage::Scheduled
                && e.official
                && e.reset_type != ResetKind::Banked
                && e.covers_plan(plan)
                && e.expected_start.is_some_and(|t| {
                    t >= window.start - Duration::hours(1)
                        && t <= window.end + Duration::hours(2)
                        && t > recent_start
                })
        })
        .collect();
    if !confirmed.is_empty() {
        matched.push(Scenario::ConfirmedReset);
        for e in &confirmed {
            matched_ids.push(e.id.clone());
            d.explanation.push(format!(
                "Official timed reset announced for {} (confidence {:.2}, covers plan {:?}).",
                e.expected_start.map(|t| fmt(t, tz)).unwrap_or_default(),
                e.confidence,
                plan
            ));
        }
    }

    let vague: Vec<&ResetEvent> = input
        .events
        .iter()
        .filter(|e| {
            e.stage == ResetStage::Watch
                && e.official
                && e.reset_type != ResetKind::Banked
                && e.covers_plan(plan)
                && {
                    let (a, b) = event_interval(e);
                    match (a, b) {
                        (Some(a), Some(b)) => a <= window.end && b >= window.start,
                        (Some(a), None) => a <= window.end,
                        _ => false,
                    }
                }
        })
        .collect();
    if !vague.is_empty() {
        matched.push(Scenario::VagueOfficial);
        for e in &vague {
            matched_ids.push(e.id.clone());
            d.explanation.push(format!(
                "Official hint (not a timed commitment) is active until {} (confidence {:.2}).",
                e.expires_at
                    .map(|t| fmt(t, tz))
                    .unwrap_or_else(|| "unknown".into()),
                e.confidence
            ));
        }
    }

    let weekly_due = d
        .next_weekly_reset
        .is_some_and(|t| t > now && t <= window.end);
    if weekly_due {
        matched.push(Scenario::NormalWeeklyReset);
        d.explanation.push(format!(
            "The ordinary weekly quota resets at {} — inside this night window.",
            d.next_weekly_reset.map(|t| fmt(t, tz)).unwrap_or_default()
        ));
    }

    let short_due = d
        .next_short_reset
        .is_some_and(|t| t > now && t <= window.end);
    if short_due && !weekly_due {
        matched.push(Scenario::ShortWindowOnly);
        d.explanation.push(format!(
            "Only the short rolling window refreshes at {} — this is NOT a weekly reset and never justifies spending weekly quota by itself.",
            d.next_short_reset.map(|t| fmt(t, tz)).unwrap_or_default()
        ));
    }

    let forecast: Vec<&ResetEvent> = input
        .events
        .iter()
        .filter(|e| e.stage == ResetStage::Forecast && e.covers_plan(plan))
        .collect();
    if !forecast.is_empty() {
        matched.push(Scenario::ThirdPartyForecast);
        for e in &forecast {
            matched_ids.push(e.id.clone());
            d.explanation.push(format!(
                "Third-party forecast claim {:.0}% (not an official promise; never a basis to spend quota by itself).",
                e.forecast_claim.unwrap_or(e.confidence) * 100.0
            ));
        }
    }

    if matched.is_empty() {
        matched.push(Scenario::NormalDay);
        d.explanation
            .push("No reset is expected in this window: ordinary workday policy.".into());
    }

    // Choose the most specific matching scenario.
    let scenario = *matched.iter().max_by_key(|s| s.priority()).unwrap();
    d.scenario = scenario;
    d.matched_scenarios = matched;
    d.reset_event_ids = matched_ids;

    // next_reset: soonest plausible reset anchor from events / weekly reset.
    let mut anchors: Vec<DateTime<Utc>> = Vec::new();
    if let Some(t) = d.next_weekly_reset {
        anchors.push(t);
    }
    for e in input
        .events
        .iter()
        .filter(|e| e.covers_plan(plan) && !e.stage.is_landed())
    {
        if matches!(e.stage, ResetStage::Scheduled | ResetStage::Watch) {
            if let Some(t) = e.expected_start.or(e.earliest) {
                if t > now {
                    anchors.push(t);
                }
            }
            if let Some(t) = e.expires_at {
                if t > now {
                    anchors.push(t);
                }
            }
        }
    }
    d.next_reset = anchors.into_iter().min();

    let rule = scenario.policy(&cfg.scheduler.policies).clone();

    // The reserve is the most conservative (highest) reserve among all enabled
    // scenarios that matched this night — not just the scenario that was
    // selected for display. When nothing matched is enabled the selected
    // scenario's reserve is still reported for the explanation.
    let highest_enabled_reserve = d
        .matched_scenarios
        .iter()
        .map(|s| s.policy(&cfg.scheduler.policies))
        .filter(|p| p.enabled)
        .map(|p| p.weekly_reserve_percent)
        .fold(f64::NEG_INFINITY, f64::max);
    d.weekly_reserve_percent = if highest_enabled_reserve.is_finite() {
        highest_enabled_reserve
    } else {
        rule.weekly_reserve_percent
    };
    let reserve_percent = d.weekly_reserve_percent;

    let start = window.start.max(now);
    d.planned_start = Some(start);

    // --- stop conditions and planned end -----------------------------------
    let buffer = Duration::minutes(cfg.scheduler.safety_buffer_minutes);
    let mut end = window.end;
    d.stop_conditions.push(StopCondition {
        kind: "wake".into(),
        at: Some(window.end),
        description: format!(
            "End of the night window / wake time ({})",
            fmt(window.end, tz)
        ),
    });
    let max_end = start + Duration::minutes(cfg.scheduler.max_session_minutes);
    d.stop_conditions.push(StopCondition {
        kind: "max_duration".into(),
        at: Some(max_end),
        description: format!(
            "Maximum session duration ({} minutes)",
            cfg.scheduler.max_session_minutes
        ),
    });
    end = end.min(max_end);

    // Earliest deadline from every matched reset signal (not only the
    // scenario that was selected for display).
    if d.matched_scenarios.contains(&Scenario::ConfirmedReset) {
        if let Some(t) = confirmed.iter().filter_map(|e| e.expected_start).min() {
            let deadline = t - buffer;
            d.stop_conditions.push(StopCondition {
                kind: "reset_deadline".into(),
                at: Some(deadline),
                description: format!(
                    "Stop {} before the announced reset at {}",
                    crate::timeutil::fmt_duration(buffer),
                    fmt(t, tz)
                ),
            });
            end = end.min(deadline);
        }
    }
    if d.matched_scenarios.contains(&Scenario::NormalWeeklyReset) {
        if let Some(t) = d.next_weekly_reset {
            let deadline = t - buffer;
            d.stop_conditions.push(StopCondition {
                kind: "reset_deadline".into(),
                at: Some(deadline),
                description: format!(
                    "Stop {} before the weekly reset at {}",
                    crate::timeutil::fmt_duration(buffer),
                    fmt(t, tz)
                ),
            });
            end = end.min(deadline);
        }
    }
    if d.matched_scenarios.contains(&Scenario::VagueOfficial) {
        if let Some(t) = vague.iter().filter_map(|e| e.expires_at).min() {
            let deadline = t - buffer;
            d.stop_conditions.push(StopCondition {
                kind: "reset_deadline".into(),
                at: Some(deadline),
                description: format!(
                    "Stop {} before the official hint window expires ({})",
                    crate::timeutil::fmt_duration(buffer),
                    fmt(t, tz)
                ),
            });
            end = end.min(deadline);
        }
    }
    d.stop_conditions.push(StopCondition {
        kind: "quota_reserve".into(),
        at: None,
        description: format!(
            "Weekly remaining reaches the {:.0}% reserve",
            reserve_percent
        ),
    });
    d.stop_conditions.push(StopCondition {
        kind: "reset_detected".into(),
        at: None,
        description: "A new weekly reset lands, the reset time changes, used% drops abruptly, or a new window appears".into(),
    });
    d.stop_conditions.push(StopCondition {
        kind: "user_stop".into(),
        at: None,
        description: "A user stop request (nightshift stop / STOP file)".into(),
    });
    d.stop_conditions.push(StopCondition {
        kind: "quota_unavailable".into(),
        at: None,
        description: "Quota becomes unavailable/stale or the account changes".into(),
    });

    // --- gating checks -----------------------------------------------------
    if weekly.is_none() {
        d.reason_code = "no_weekly_window".into();
        d.explanation.push(
            "No weekly quota window is available: cannot confirm the target reset, so do not run."
                .into(),
        );
        return d;
    }
    let q = quota.unwrap();
    if q.is_stale(now, cfg.quota.max_age_minutes) {
        d.reason_code = "quota_stale".into();
        d.explanation.push(format!(
            "Quota data is stale ({}s old > {} min limit): stop/stay idle by default.",
            q.age_seconds(now),
            cfg.quota.max_age_minutes
        ));
        return d;
    }
    // A recent reset is a hard stop that protects the new quota. It must
    // never be runnable, even when a user enables the `already_reset` policy.
    if scenario == Scenario::AlreadyReset {
        d.reason_code = "recent_reset".into();
        d.explanation.push(
            "A reset landed recently: protect the fresh quota and do not run in the same cycle."
                .into(),
        );
        return d;
    }
    if !rule.enabled {
        d.reason_code = "policy_disabled".into();
        d.explanation.push(format!(
            "Policy for scenario `{}` is disabled by default → will not run. Enable scheduler.policies.{}.enabled to opt in.",
            scenario.key(),
            scenario.key()
        ));
        return d;
    }
    if input.user_active {
        d.reason_code = "user_active".into();
        d.explanation
            .push("The user is still active: do not compete with daytime work.".into());
        return d;
    }
    if input.other_codex_running {
        d.reason_code = "other_codex".into();
        d.explanation.push(
            "Another Codex process is already running: let it work instead of competing.".into(),
        );
        return d;
    }
    if q.rate_limit_reached {
        d.reason_code = "rate_limited".into();
        d.explanation
            .push("Codex currently reports a rate limit; waiting rather than starting.".into());
        return d;
    }

    let wr = d.weekly_remaining.unwrap_or(0.0);
    if wr <= reserve_percent {
        d.reason_code = "reserve".into();
        d.explanation.push(format!(
            "Weekly quota remaining {:.1}% is at or below the {:.0}% reserve threshold.",
            wr, reserve_percent
        ));
        return d;
    }
    if let Some(sr) = d.short_remaining {
        if sr <= cfg.scheduler.short_window_reserve_percent {
            d.reason_code = "short_reserve".into();
            d.explanation.push(format!(
                "Short-window remaining {:.1}% is at or below the {:.0}% short-window reserve.",
                sr, cfg.scheduler.short_window_reserve_percent
            ));
            return d;
        }
    }
    if input.pending_tasks < cfg.scheduler.minimum_pending_tasks.max(1) {
        d.reason_code = "no_tasks".into();
        d.explanation.push(format!(
            "Only {} pending task(s) — at least {} required. Not generating valueless tasks to burn quota.",
            input.pending_tasks, cfg.scheduler.minimum_pending_tasks
        ));
        return d;
    }

    let end = end.min(window.end);
    d.planned_end = Some(end);
    if end <= start {
        d.reason_code = "window_too_short".into();
        d.explanation.push(format!(
            "No usable time left: planned end {} is not after start {}.",
            fmt(end, tz),
            fmt(start, tz)
        ));
        return d;
    }

    d.should_run = true;
    d.reason_code = "run".into();
    d.explanation.push(format!(
        "Policy `{}` is enabled: reserve {:.0}% of weekly quota; will run in this window.",
        scenario.key(),
        reserve_percent
    ));
    d.explanation.push(format!(
        "Planned run: {} → {} ({}).",
        fmt(start, tz),
        fmt(end, tz),
        crate::timeutil::fmt_duration(end - start)
    ));
    d
}

/// Ensure scenarios whose hourly window is used for display all exist.
pub fn scenario_from_key(key: &str) -> Option<Scenario> {
    Some(match key {
        "already_reset" => Scenario::AlreadyReset,
        "confirmed_reset" => Scenario::ConfirmedReset,
        "vague_official_reset" => Scenario::VagueOfficial,
        "normal_weekly_reset" => Scenario::NormalWeeklyReset,
        "short_window_only" => Scenario::ShortWindowOnly,
        "third_party_forecast" => Scenario::ThirdPartyForecast,
        "normal_day" => Scenario::NormalDay,
        _ => return None,
    })
}

/// A tiny helper used by tests and demos to build a weekly window.
pub fn weekly_window_of(q: &QuotaSnapshot) -> Option<&crate::model::QuotaWindow> {
    q.main_windows()
        .into_iter()
        .find(|w| w.kind == WindowKind::Weekly)
}
