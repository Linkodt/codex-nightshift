//! Quota guards: re-checked continuously while a run is in flight.
//!
//! The guard is a pure function of the baseline captured when the session
//! started, the latest quota snapshot, and a handful of environment signals.
//! Every stop condition is a hard stop: stop assigning, stop the child, save
//! progress, requeue the task.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::model::{QuotaSnapshot, WindowKind};
use crate::resets::ResetEvent;
use crate::scheduler::Decision;
use crate::store::StopRequest;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuardStop {
    QuotaUnavailable {
        detail: String,
    },
    QuotaStale {
        age_seconds: i64,
        max_age_minutes: i64,
    },
    ReserveReached {
        window: String,
        remaining: f64,
        threshold: f64,
    },
    ShortReserveReached {
        remaining: f64,
        threshold: f64,
    },
    ResetDetected {
        detail: String,
    },
    ResetTimeChanged {
        was: Option<DateTime<Utc>>,
        now: Option<DateTime<Utc>>,
        detail: String,
    },
    UsedPercentDropped {
        was: f64,
        now: f64,
    },
    NewWindowAppeared {
        detail: String,
    },
    OfficialResetLanded {
        detail: String,
    },
    AccountChanged {
        was: String,
        now: String,
    },
    PlannedEnd {
        at: DateTime<Utc>,
        detail: String,
    },
    UserStop {
        reason: Option<String>,
    },
    UserActive {
        detail: String,
    },
    ConcurrentCodex {
        detail: String,
    },
    ResetDeadline {
        at: DateTime<Utc>,
    },
    SnapshotOlderThanStart {
        detail: String,
    },
}

impl GuardStop {
    pub fn kind(&self) -> &'static str {
        match self {
            GuardStop::QuotaUnavailable { .. } => "quota_unavailable",
            GuardStop::QuotaStale { .. } => "quota_stale",
            GuardStop::ReserveReached { .. } => "reserve_reached",
            GuardStop::ShortReserveReached { .. } => "short_reserve_reached",
            GuardStop::ResetDetected { .. } => "reset_detected",
            GuardStop::ResetTimeChanged { .. } => "reset_time_changed",
            GuardStop::UsedPercentDropped { .. } => "used_percent_dropped",
            GuardStop::NewWindowAppeared { .. } => "new_window_appeared",
            GuardStop::OfficialResetLanded { .. } => "official_reset_landed",
            GuardStop::AccountChanged { .. } => "account_changed",
            GuardStop::PlannedEnd { .. } => "planned_end",
            GuardStop::UserStop { .. } => "user_stop",
            GuardStop::UserActive { .. } => "user_active",
            GuardStop::ConcurrentCodex { .. } => "concurrent_codex",
            GuardStop::ResetDeadline { .. } => "reset_deadline",
            GuardStop::SnapshotOlderThanStart { .. } => "snapshot_older_than_start",
        }
    }

    pub fn detail(&self) -> String {
        match self {
            GuardStop::QuotaUnavailable { detail } => format!("quota unavailable: {detail}"),
            GuardStop::QuotaStale {
                age_seconds,
                max_age_minutes,
            } => {
                format!("quota data is stale: {age_seconds}s old (limit {max_age_minutes} min)")
            }
            GuardStop::ReserveReached {
                window,
                remaining,
                threshold,
            } => {
                format!("{window} remaining {remaining:.1}% <= reserve {threshold:.0}%")
            }
            GuardStop::ShortReserveReached {
                remaining,
                threshold,
            } => {
                format!("short window remaining {remaining:.1}% <= reserve {threshold:.0}%")
            }
            GuardStop::ResetDetected { detail } => format!("target reset detected: {detail}"),
            GuardStop::ResetTimeChanged { was, now, detail } => {
                format!("weekly reset time changed: {was:?} → {now:?} ({detail})")
            }
            GuardStop::UsedPercentDropped { was, now } => {
                format!("weekly used% dropped abruptly: {was:.1} → {now:.1} (quota refilled)")
            }
            GuardStop::NewWindowAppeared { detail } => {
                format!("a new weekly window appeared: {detail}")
            }
            GuardStop::OfficialResetLanded { detail } => format!("official reset landed: {detail}"),
            GuardStop::AccountChanged { was, now } => format!("account changed: {was} → {now}"),
            GuardStop::PlannedEnd { at, detail } => format!("planned end {at}: {detail}"),
            GuardStop::UserStop { reason } => format!(
                "user stop requested{}",
                reason
                    .as_ref()
                    .map(|r| format!(": {r}"))
                    .unwrap_or_default()
            ),
            GuardStop::UserActive { detail } => format!("user active: {detail}"),
            GuardStop::ConcurrentCodex { detail } => {
                format!("another Codex process is running: {detail}")
            }
            GuardStop::ResetDeadline { at } => format!("reset deadline {at} reached"),
            GuardStop::SnapshotOlderThanStart { detail } => {
                format!("snapshot older than session start: {detail}")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuardBaseline {
    pub started_at: DateTime<Utc>,
    pub weekly_reset_at: Option<DateTime<Utc>>,
    pub weekly_remaining: Option<f64>,
    pub weekly_used: Option<f64>,
    pub account_fingerprint: Option<String>,
    pub planned_end: DateTime<Utc>,
    pub reserve_percent: f64,
    pub short_reserve_percent: f64,
    pub max_age_minutes: i64,
}

impl GuardBaseline {
    pub fn from_decision(
        d: &Decision,
        quota: &QuotaSnapshot,
        cfg: &Config,
        started_at: DateTime<Utc>,
    ) -> GuardBaseline {
        let weekly = quota.weekly_window();
        GuardBaseline {
            started_at,
            weekly_reset_at: weekly
                .and_then(|w| w.effective_resets_at(started_at))
                .or(d.next_weekly_reset),
            weekly_remaining: weekly.map(|w| w.remaining_percent()),
            weekly_used: weekly.map(|w| w.used_percent),
            account_fingerprint: quota.account_fingerprint.clone(),
            planned_end: d.planned_end.unwrap_or(d.window_end),
            reserve_percent: d.weekly_reserve_percent,
            short_reserve_percent: cfg.scheduler.short_window_reserve_percent,
            max_age_minutes: cfg.quota.max_age_minutes,
        }
    }
}

pub struct GuardContext<'a> {
    pub now: DateTime<Utc>,
    pub quota: Option<&'a QuotaSnapshot>,
    pub quota_error: Option<&'a str>,
    pub baseline: &'a GuardBaseline,
    pub user_stop: Option<&'a StopRequest>,
    /// An official landed (or unannounced) reset event that is relevant and
    /// occurred at/after the session start.
    pub landed_event: Option<&'a ResetEvent>,
    pub user_active: bool,
    pub other_codex_running: bool,
}

#[derive(Debug, Clone)]
pub enum GuardVerdict {
    Continue,
    Stop(GuardStop),
}

pub fn check(ctx: &GuardContext) -> GuardVerdict {
    use GuardVerdict::*;

    if let Some(s) = ctx.user_stop {
        if s.requested_at >= ctx.baseline.started_at {
            return Stop(GuardStop::UserStop {
                reason: s.reason.clone(),
            });
        }
    }

    if ctx.now >= ctx.baseline.planned_end {
        return Stop(GuardStop::PlannedEnd {
            at: ctx.baseline.planned_end,
            detail: "planned end reached".into(),
        });
    }

    let quota = match ctx.quota {
        Some(q) => q,
        None => {
            return Stop(GuardStop::QuotaUnavailable {
                detail: ctx.quota_error.unwrap_or("no quota snapshot").to_string(),
            })
        }
    };

    if let (Some(a), Some(b)) = (
        &ctx.baseline.account_fingerprint,
        &quota.account_fingerprint,
    ) {
        if a != b {
            return Stop(GuardStop::AccountChanged {
                was: a.clone(),
                now: b.clone(),
            });
        }
    }

    if quota.is_stale(ctx.now, ctx.baseline.max_age_minutes) {
        return Stop(GuardStop::QuotaStale {
            age_seconds: quota.age_seconds(ctx.now),
            max_age_minutes: ctx.baseline.max_age_minutes,
        });
    }

    if let Some(ev) = ctx.landed_event {
        return Stop(GuardStop::OfficialResetLanded {
            detail: format!(
                "{} at {:?} — a new quota round started",
                ev.id, ev.actual_at
            ),
        });
    }

    // --- weekly window invariants (the short window is NOT checked here) ----
    let weekly = quota
        .main_windows()
        .into_iter()
        .find(|w| w.kind == WindowKind::Weekly);
    match weekly {
        None => {
            if ctx.baseline.weekly_remaining.is_some() {
                return Stop(GuardStop::ResetTimeChanged {
                    was: ctx.baseline.weekly_reset_at,
                    now: None,
                    detail: "the weekly window disappeared from the snapshot".into(),
                });
            }
        }
        Some(w) => {
            let now_reset = w.effective_resets_at(ctx.now);
            if let Some(was) = ctx.baseline.weekly_reset_at {
                match now_reset {
                    Some(now_r) if (now_r - was).num_seconds().abs() > 60 => {
                        return Stop(GuardStop::ResetTimeChanged {
                            was: Some(was),
                            now: Some(now_r),
                            detail: "the weekly window's reset time moved".into(),
                        });
                    }
                    None if ctx.now >= was => {
                        // The old reset time has passed and the window is gone /
                        // has rolled over: that is the target reset landing.
                        return Stop(GuardStop::ResetDetected {
                            detail: format!(
                                "weekly reset time {was} has passed and the window rolled over"
                            ),
                        });
                    }
                    _ => {}
                }
            }
            if let Some(was_used) = ctx.baseline.weekly_used {
                if w.used_percent + 30.0 <= was_used {
                    return Stop(GuardStop::UsedPercentDropped {
                        was: was_used,
                        now: w.used_percent,
                    });
                }
            }
            if ctx.baseline.weekly_reset_at.is_none()
                && w.resets_at.is_some()
                && ctx.baseline.weekly_remaining.is_none()
            {
                return Stop(GuardStop::NewWindowAppeared {
                    detail: "weekly window with a new reset time appeared".into(),
                });
            }
        }
    }

    // Baseline had no weekly window and now one exists.
    if ctx.baseline.weekly_remaining.is_none() && weekly.is_some() {
        return Stop(GuardStop::NewWindowAppeared {
            detail: "a weekly window appeared where the baseline had none".into(),
        });
    }

    // --- reserve thresholds -------------------------------------------------
    if let Some(w) = weekly {
        let remaining = w.effective_remaining(ctx.now);
        if remaining <= ctx.baseline.reserve_percent {
            return Stop(GuardStop::ReserveReached {
                window: "weekly".into(),
                remaining,
                threshold: ctx.baseline.reserve_percent,
            });
        }
    }
    if let Some(w) = quota
        .main_windows()
        .into_iter()
        .find(|w| w.kind == WindowKind::Short)
    {
        let remaining = w.effective_remaining(ctx.now);
        if remaining <= ctx.baseline.short_reserve_percent {
            return Stop(GuardStop::ShortReserveReached {
                remaining,
                threshold: ctx.baseline.short_reserve_percent,
            });
        }
    }

    if ctx.user_active {
        return Stop(GuardStop::UserActive {
            detail: "user activity detected during the run".into(),
        });
    }
    if ctx.other_codex_running {
        return Stop(GuardStop::ConcurrentCodex {
            detail: "another codex process appeared during the run".into(),
        });
    }

    Continue
}

/// A small closure-based test helper.
#[cfg(test)]
pub fn refusal(v: GuardVerdict) -> Option<GuardStop> {
    match v {
        GuardVerdict::Stop(s) => Some(s),
        GuardVerdict::Continue => None,
    }
}
