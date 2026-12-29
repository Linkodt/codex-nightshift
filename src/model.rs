//! Shared data model for quota snapshots (from Codex, SleepyToken or fixtures).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    /// The rolling short window (typically 5 hours).
    Short,
    /// The weekly window (typically 7 days).
    Weekly,
    /// Another window or a limit that does not fit the two common shapes.
    Other,
}

impl WindowKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            WindowKind::Short => "short",
            WindowKind::Weekly => "weekly",
            WindowKind::Other => "other",
        }
    }
}

/// One rate-limit window. `used_percent` is the vendor's own number; remaining
/// is always derived (never invented) as `100 - used_percent`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuotaWindow {
    pub limit_id: String,
    #[serde(default)]
    pub limit_name: Option<String>,
    /// `primary` / `secondary` (Codex's two slots) or another free-form slot.
    #[serde(default)]
    pub slot: String,
    pub kind: WindowKind,
    pub used_percent: f64,
    #[serde(default)]
    pub window_minutes: Option<u64>,
    #[serde(default)]
    pub resets_at: Option<DateTime<Utc>>,
}

impl QuotaWindow {
    pub fn remaining_percent(&self) -> f64 {
        (100.0 - self.used_percent).clamp(0.0, 100.0)
    }

    /// If the recorded reset time has already passed, the old used% describes a
    /// window that has rolled over. We surface it as full only for display-scale
    /// decisions; staleness checks happen separately.
    pub fn effective_remaining(&self, now: DateTime<Utc>) -> f64 {
        if self.resets_at.is_some_and(|r| r <= now) {
            100.0
        } else {
            self.remaining_percent()
        }
    }

    pub fn effective_resets_at(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.resets_at.filter(|r| *r > now)
    }

    /// A short human label such as "5h window" / "weekly window".
    pub fn label(&self) -> String {
        match self.kind {
            WindowKind::Short => format!(
                "{}h window",
                self.window_minutes.map(|m| m / 60).unwrap_or(5)
            ),
            WindowKind::Weekly => "weekly window".to_string(),
            WindowKind::Other => match self.window_minutes {
                Some(m) if m >= 60 => format!("{}h window", m / 60),
                Some(m) => format!("{m}m window"),
                None => "quota window".to_string(),
            },
        }
    }
}

/// A point-in-time quota snapshot for one account. Missing windows stay missing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuotaSnapshot {
    pub captured_at: DateTime<Utc>,
    /// Where this snapshot came from: `app-server`, `session-file`, `sleepytoken`, `file`.
    pub source: String,
    #[serde(default)]
    pub plan_type: Option<String>,
    /// A non-reversible fingerprint derived from the vendor account ID.
    #[serde(default)]
    pub account_fingerprint: Option<String>,
    #[serde(default)]
    pub primary_limit_id: Option<String>,
    #[serde(default)]
    pub windows: Vec<QuotaWindow>,
    #[serde(default)]
    pub rate_limit_reached: bool,
    #[serde(default)]
    pub rate_limit_reached_type: Option<String>,
    #[serde(default)]
    pub reset_credits_available: Option<u32>,
    #[serde(default)]
    pub notes: Option<String>,
}

impl QuotaSnapshot {
    /// The limit id considered the "main" Codex quota. Windows from other
    /// independent model limits are still shown, but never drive scheduling.
    pub fn main_limit_id(&self) -> Option<&str> {
        if let Some(id) = &self.primary_limit_id {
            if self.windows.iter().any(|w| &w.limit_id == id) {
                return Some(id.as_str());
            }
        }
        self.windows.first().map(|w| w.limit_id.as_str())
    }

    pub fn main_windows(&self) -> Vec<&QuotaWindow> {
        match self.main_limit_id() {
            Some(id) => self.windows.iter().filter(|w| w.limit_id == id).collect(),
            None => Vec::new(),
        }
    }

    pub fn weekly_window(&self) -> Option<&QuotaWindow> {
        self.main_windows()
            .into_iter()
            .find(|w| w.kind == WindowKind::Weekly)
    }

    pub fn short_window(&self) -> Option<&QuotaWindow> {
        self.main_windows()
            .into_iter()
            .find(|w| w.kind == WindowKind::Short)
    }

    /// Other independent model limits (e.g. a separate model quota), for display.
    pub fn other_limit_ids(&self) -> Vec<String> {
        let main = self.main_limit_id().map(str::to_string);
        let mut ids: Vec<String> = self
            .windows
            .iter()
            .map(|w| w.limit_id.clone())
            .filter(|id| Some(id) != main.as_ref())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn age_seconds(&self, now: DateTime<Utc>) -> i64 {
        (now - self.captured_at).num_seconds()
    }

    pub fn is_stale(&self, now: DateTime<Utc>, max_age_minutes: i64) -> bool {
        self.age_seconds(now) > max_age_minutes * 60
    }

    /// True if this snapshot mentions the same account as `other` (when both
    /// fingerprints are known). A change of account is a hard stop.
    pub fn same_account(&self, other: &QuotaSnapshot) -> bool {
        match (&self.account_fingerprint, &other.account_fingerprint) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    }
}

pub fn classify_window(minutes: Option<u64>, slot: &str) -> WindowKind {
    match minutes {
        Some(m) if m >= 4 * 24 * 60 => WindowKind::Weekly,
        Some(m) if m <= 24 * 60 => WindowKind::Short,
        Some(_) => WindowKind::Other,
        None => match slot {
            "primary" => WindowKind::Short,
            "secondary" => WindowKind::Weekly,
            _ => WindowKind::Other,
        },
    }
}

impl QuotaSnapshot {
    /// Deterministic sample used by examples and unit tests (not used for any
    /// actual scheduling decision without an explicit quota-file override).
    pub fn sample(now: DateTime<Utc>) -> QuotaSnapshot {
        QuotaSnapshot {
            captured_at: now,
            source: "file".into(),
            plan_type: Some("plus".into()),
            account_fingerprint: Some("acct-sample".into()),
            primary_limit_id: Some("codex".into()),
            windows: vec![
                QuotaWindow {
                    limit_id: "codex".into(),
                    limit_name: None,
                    slot: "primary".into(),
                    kind: WindowKind::Short,
                    used_percent: 35.0,
                    window_minutes: Some(300),
                    resets_at: Some(now + chrono::Duration::hours(3)),
                },
                QuotaWindow {
                    limit_id: "codex".into(),
                    limit_name: None,
                    slot: "secondary".into(),
                    kind: WindowKind::Weekly,
                    used_percent: 80.0,
                    window_minutes: Some(10080),
                    resets_at: Some(now + chrono::Duration::hours(18)),
                },
            ],
            rate_limit_reached: false,
            rate_limit_reached_type: None,
            reset_credits_available: Some(1),
            notes: Some("sample fixture — not real quota".into()),
        }
    }
}

/// One limit group built from the app-server's `RateLimitSnapshot`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LimitWindows {
    pub limit_id: String,
    pub limit_name: Option<String>,
    pub windows: Vec<QuotaWindow>,
}
