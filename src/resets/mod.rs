//! OpenAI ad-hoc reset monitoring.
//!
//! Sources: GPT Resets public API (CC BY 4.0), the raw GPT Resets status
//! document saved to a file, a generic imported event list, and the built-in
//! canonical event model. Predictions are never treated as commitments.

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

use crate::config::Config;
use crate::store::Store;

pub const ATTRIBUTION: &str = "Data from GPT Resets (CC BY 4.0) — https://gpt-resets.com/";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResetStage {
    /// Official announcement with a concrete time.
    Scheduled,
    /// Official hint / watch; time may be vague.
    Watch,
    /// A reset that actually landed.
    Landed,
    /// A reset observed on the user's meter without a vendor announcement.
    Unannounced,
    /// Third-party probability forecast, not a promise.
    Forecast,
    /// Official joke, rumor or speculation.
    Rumor,
}

impl ResetStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResetStage::Scheduled => "scheduled",
            ResetStage::Watch => "watch",
            ResetStage::Landed => "landed",
            ResetStage::Unannounced => "unannounced",
            ResetStage::Forecast => "forecast",
            ResetStage::Rumor => "rumor",
        }
    }
    fn rank(&self) -> u8 {
        match self {
            ResetStage::Landed => 6,
            ResetStage::Unannounced => 5,
            ResetStage::Scheduled => 4,
            ResetStage::Watch => 3,
            ResetStage::Forecast => 2,
            ResetStage::Rumor => 1,
        }
    }
    pub fn is_landed(&self) -> bool {
        matches!(self, ResetStage::Landed | ResetStage::Unannounced)
    }
    pub fn label(&self) -> &'static str {
        match self {
            ResetStage::Scheduled => "scheduled (official, timed)",
            ResetStage::Watch => "official hint (time may be vague)",
            ResetStage::Landed => "landed (confirmed reset)",
            ResetStage::Unannounced => "unannounced reset observed",
            ResetStage::Forecast => "third-party forecast (not a promise)",
            ResetStage::Rumor => "rumor / joke / speculation",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResetKind {
    Full,
    Partial,
    /// A banked reset card the user may hold — never a scheduled auto refresh.
    Banked,
    Unknown,
}

impl ResetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResetKind::Full => "full",
            ResetKind::Partial => "partial",
            ResetKind::Banked => "banked",
            ResetKind::Unknown => "unknown",
        }
    }
}

fn default_scope() -> String {
    "all".to_string()
}

fn parse_kind(v: Option<&Value>) -> ResetKind {
    match v
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "full" | "full_reset" => ResetKind::Full,
        "partial" | "partial_reset" => ResetKind::Partial,
        "banked" | "banked_reset" | "credit" | "reset_credit" => ResetKind::Banked,
        _ => ResetKind::Unknown,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EventSource {
    pub provider: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub published_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub official: bool,
}

/// A canonical reset-related event. Fields that a source does not provide stay
/// `None` — never filled with guesses.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResetEvent {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    pub stage: ResetStage,
    #[serde(default = "default_kind")]
    pub reset_type: ResetKind,
    #[serde(default = "default_scope")]
    pub scope: String,
    #[serde(default)]
    pub plans: Vec<String>,
    #[serde(default)]
    pub official: bool,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub expected_start: Option<DateTime<Utc>>,
    #[serde(default)]
    pub earliest: Option<DateTime<Utc>>,
    #[serde(default)]
    pub latest: Option<DateTime<Utc>>,
    #[serde(default)]
    pub actual_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub announced_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub forecast_claim: Option<f64>,
    #[serde(default)]
    pub sources: Vec<EventSource>,
    pub last_updated: DateTime<Utc>,
}

fn default_kind() -> ResetKind {
    ResetKind::Unknown
}

fn parse_dt(v: Option<&Value>) -> Option<DateTime<Utc>> {
    let v = v?;
    if let Some(s) = v.as_str() {
        return DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.with_timezone(&Utc));
    }
    if let Some(n) = v.as_i64() {
        return DateTime::from_timestamp(n, 0);
    }
    if let Some(o) = v.as_object() {
        for k in ["from", "start", "at", "min"] {
            if let Some(d) = parse_dt(o.get(k)) {
                return Some(d);
            }
        }
    }
    None
}

fn is_official_author(author: &str) -> bool {
    let a = author.to_ascii_lowercase();
    [
        "thsottiaux",
        "openai",
        "openaidevs",
        "openaidev",
        "chatgptapp",
    ]
    .contains(&a.as_str())
}

fn source_from_author(
    provider: &str,
    author: Option<&str>,
    url: Option<&str>,
    text: Option<&str>,
    published_at: Option<DateTime<Utc>>,
) -> EventSource {
    let official = author.map(is_official_author).unwrap_or(false);
    EventSource {
        provider: provider.to_string(),
        author: author.map(str::to_string),
        url: url.map(str::to_string),
        text: text.map(str::to_string),
        published_at,
        official,
    }
}

fn details_from_source(
    v: &Value,
    provider: &str,
    default_time: Option<DateTime<Utc>>,
) -> EventSource {
    let author = v.get("author").and_then(|x| x.as_str());
    let url = v.get("url").and_then(|x| x.as_str());
    let text = v.get("text").and_then(|x| x.as_str());
    let published = parse_dt(v.get("announced_at")).or(default_time);
    source_from_author(provider, author, url, text, published)
}

fn str_of<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(|x| x.as_str()))
}

/// Convert a GPT Resets `/api/v1/status` document (or any saved copy of it)
/// into canonical events.
pub fn events_from_gptresets_status(value: &Value, now: DateTime<Utc>) -> Result<Vec<ResetEvent>> {
    let meta = value.get("meta");
    let data = value
        .get("data")
        .ok_or_else(|| anyhow!("GPT Resets document has no `data`"))?;
    if !data.is_object() {
        bail!("GPT Resets `data` is not an object");
    }
    let provider = "gpt-resets";
    let generated: DateTime<Utc> = meta
        .and_then(|m| parse_dt(m.get("generated_at")))
        .or_else(|| parse_dt(data.get("checked_at")))
        .unwrap_or(now);
    let mut events: Vec<ResetEvent> = Vec::new();

    if let Some(lr) = data
        .get("latest_reset")
        .filter(|v| v.is_object() && !v.is_null())
    {
        let id = str_of(lr, &["id"])
            .map(|s| format!("gptresets:landed:{s}"))
            .unwrap_or_else(|| format!("gptresets:landed:{}", generated.timestamp()));
        let actual = parse_dt(lr.get("announced_at"))
            .or(parse_dt(lr.get("reset_at")))
            .or(Some(generated));
        let mut sources = vec![];
        if let Some(src) = lr.get("source") {
            sources.push(details_from_source(src, provider, actual));
        }
        if let Some(related) = lr.get("related").and_then(|r| r.as_array()) {
            for r in related {
                sources.push(details_from_source(r, provider, actual));
            }
        }
        let official = sources.iter().any(|s| s.official);
        let verification = str_of(lr, &["verification"]).unwrap_or("");
        events.push(ResetEvent {
            id,
            title: lr
                .get("text")
                .and_then(|t| t.as_str())
                .map(|s| s.chars().take(120).collect()),
            stage: ResetStage::Landed,
            reset_type: parse_kind(lr.get("reset_type")),
            scope: str_of(lr, &["scope"]).unwrap_or("all").to_string(),
            plans: vec![],
            official,
            confidence: if verification.eq_ignore_ascii_case("confirmed") {
                0.98
            } else {
                0.85
            },
            expected_start: actual,
            earliest: actual,
            latest: actual,
            actual_at: actual,
            announced_at: parse_dt(lr.get("announced_at")).or(actual),
            expires_at: parse_dt(lr.get("usable_until")),
            forecast_claim: None,
            sources,
            last_updated: generated,
        });
    }

    if let Some(u) = data
        .get("unannounced_reset")
        .filter(|v| v.is_object() && !v.is_null())
    {
        let actual = parse_dt(u.get("announced_at"))
            .or_else(|| parse_dt(u.get("observed_at")))
            .or(Some(generated));
        let id = str_of(u, &["id"])
            .map(|s| format!("gptresets:unannounced:{s}"))
            .unwrap_or_else(|| {
                format!(
                    "gptresets:unannounced:{}",
                    actual.map(|d| d.timestamp()).unwrap_or(0)
                )
            });
        events.push(ResetEvent {
            id,
            title: Some("Reset observed without a vendor announcement".into()),
            stage: ResetStage::Unannounced,
            reset_type: parse_kind(u.get("reset_type")),
            scope: str_of(u, &["scope"]).unwrap_or("all").to_string(),
            plans: vec![],
            official: false,
            confidence: 0.6,
            expected_start: actual,
            earliest: actual,
            latest: actual,
            actual_at: actual,
            announced_at: None,
            expires_at: None,
            forecast_claim: None,
            sources: vec![],
            last_updated: generated,
        });
    }

    if let Some(w) = data
        .get("active_watch")
        .filter(|v| v.is_object() && !v.is_null())
    {
        let observed = parse_dt(w.get("observed_at")).or(Some(generated));
        let expires = parse_dt(w.get("expires_at"));
        let forecast_window = w.get("forecast_window");
        let earliest = parse_dt(forecast_window).or(observed);
        let expected = parse_dt(forecast_window);
        let author = str_of(w, &["author"]);
        let official = author.map(is_official_author).unwrap_or(false);
        let level = str_of(w, &["level"]).unwrap_or("elevated");
        let mut sources = vec![source_from_author(
            provider,
            author,
            str_of(w, &["tweet_url"]),
            w.get("text").and_then(|t| t.as_str()),
            observed,
        )];
        if let Some(hints) = w.get("episode_hints").and_then(|h| h.as_array()) {
            for h in hints {
                sources.push(source_from_author(
                    provider,
                    h.get("author").and_then(|a| a.as_str()),
                    h.get("tweet_url").and_then(|a| a.as_str()),
                    h.get("text").and_then(|t| t.as_str()),
                    parse_dt(h.get("observed_at")),
                ));
            }
        }
        events.push(ResetEvent {
            id: format!(
                "gptresets:watch:{}",
                str_of(w, &["tweet_id"]).unwrap_or("active")
            ),
            title: w
                .get("text")
                .and_then(|t| t.as_str())
                .map(|s| s.chars().take(120).collect()),
            stage: ResetStage::Watch,
            reset_type: parse_kind(w.get("reset_type")),
            scope: str_of(w, &["scope"]).unwrap_or("all").to_string(),
            plans: vec![],
            official,
            confidence: match level {
                "strong" => 0.7,
                "elevated" => 0.55,
                _ => 0.45,
            },
            expected_start: expected,
            earliest,
            latest: expires,
            actual_at: None,
            announced_at: observed,
            expires_at: expires,
            forecast_claim: None,
            sources,
            last_updated: generated,
        });
    }

    if let Some(s) = data
        .get("scheduled_reset")
        .filter(|v| v.is_object() && !v.is_null())
    {
        let scheduled = parse_dt(s.get("scheduled_for"));
        let author = str_of(s, &["author"]);
        let official = author.map(is_official_author).unwrap_or(false);
        let status = str_of(s, &["status"]).unwrap_or("pending");
        let confidence = match status {
            "pending" => 0.75,
            "awaiting_confirmation" => 0.5,
            _ => 0.6,
        };
        let observed = parse_dt(s.get("observed_at")).or(Some(generated));
        events.push(ResetEvent {
            id: format!(
                "gptresets:scheduled:{}",
                str_of(s, &["tweet_id"]).unwrap_or("event")
            ),
            title: s
                .get("text")
                .and_then(|t| t.as_str())
                .map(|s| s.chars().take(120).collect()),
            stage: ResetStage::Scheduled,
            reset_type: parse_kind(s.get("reset_type")),
            scope: str_of(s, &["scope"]).unwrap_or("all").to_string(),
            plans: vec![],
            official,
            confidence,
            expected_start: scheduled,
            earliest: scheduled,
            latest: scheduled,
            actual_at: None,
            announced_at: observed,
            expires_at: None,
            forecast_claim: None,
            sources: vec![source_from_author(
                provider,
                author,
                str_of(s, &["tweet_url"]),
                s.get("text").and_then(|t| t.as_str()),
                observed,
            )],
            last_updated: generated,
        });
    }

    if let Some(f) = data
        .get("forecast")
        .filter(|v| v.is_object() && !v.is_null())
    {
        let claim = f.get("claim").and_then(|c| c.as_f64());
        events.push(ResetEvent {
            id: format!(
                "gptresets:forecast:{}:{}",
                str_of(f, &["mode"]).unwrap_or("week"),
                str_of(f, &["by"]).unwrap_or("unknown")
            ),
            title: Some("Third-party forecast (not an official promise)".into()),
            stage: ResetStage::Forecast,
            reset_type: ResetKind::Full,
            scope: "all".into(),
            plans: vec![],
            official: false,
            confidence: claim.unwrap_or(0.5),
            expected_start: None,
            earliest: None,
            latest: parse_dt(f.get("by")),
            actual_at: None,
            announced_at: None,
            expires_at: parse_dt(f.get("by")),
            forecast_claim: claim,
            sources: vec![EventSource {
                provider: provider.into(),
                author: None,
                url: Some("https://gpt-resets.com/".into()),
                text: Some("Third-party probability forecast".into()),
                published_at: None,
                official: false,
            }],
            last_updated: generated,
        });
    }

    Ok(events)
}

/// Accept a canonical `ResetEvent[]`, `{"events": [...]}`, or a GPT Resets
/// status document. This is the external-event import interface.
pub fn parse_events_value(value: &Value, now: DateTime<Utc>) -> Result<Vec<ResetEvent>> {
    if let Some(arr) = value.as_array() {
        return serde_json::from_value(Value::Array(arr.clone()))
            .context("parse canonical reset events");
    }
    if let Some(events) = value.get("events") {
        return serde_json::from_value(events.clone()).context("parse events[]");
    }
    if value.get("data").is_some() {
        return events_from_gptresets_status(value, now);
    }
    bail!("unrecognized reset-event document (expected ResetEvent[], {{events:[...]}} or a GPT Resets status JSON)")
}

pub fn generated_at_of(value: &Value, now: DateTime<Utc>) -> DateTime<Utc> {
    value
        .get("meta")
        .and_then(|m| m.get("generated_at"))
        .and_then(|g| parse_dt(Some(g)))
        .or_else(|| value.get("generated_at").and_then(|g| parse_dt(Some(g))))
        .or_else(|| {
            value
                .get("data")
                .and_then(|d| d.get("checked_at"))
                .and_then(|g| parse_dt(Some(g)))
        })
        .unwrap_or(now)
}

fn anchor(e: &ResetEvent) -> Option<DateTime<Utc>> {
    e.actual_at
        .or(e.expected_start)
        .or(e.earliest)
        .or(e.announced_at)
}

fn coverage_overlaps(a: &ResetEvent, b: &ResetEvent) -> bool {
    let all = |e: &ResetEvent| {
        e.scope.eq_ignore_ascii_case("all") || e.plans.iter().any(|p| p.eq_ignore_ascii_case("all"))
    };
    if all(a) || all(b) {
        return true;
    }
    if a.scope.eq_ignore_ascii_case(&b.scope) {
        return true;
    }
    a.plans
        .iter()
        .any(|x| b.plans.iter().any(|y| x.eq_ignore_ascii_case(y)))
}

fn same_episode(a: &ResetEvent, b: &ResetEvent) -> bool {
    if a.stage.is_landed() != b.stage.is_landed() {
        return false;
    }
    // Two plan-scoped announcements that cover different plans are different
    // episodes; merging them would silently erase one plan's coverage.
    if !coverage_overlaps(a, b) {
        return false;
    }
    // Banked reset cards are unrelated to automatic full resets.
    let kind_compatible = a.reset_type == b.reset_type
        || a.reset_type == ResetKind::Unknown
        || b.reset_type == ResetKind::Unknown;
    if !kind_compatible {
        return false;
    }
    let (Some(x), Some(y)) = (anchor(a), anchor(b)) else {
        return false;
    };
    let delta = (x - y).num_minutes().abs();
    if a.stage.is_landed() {
        delta <= 120
    } else {
        // Upcoming events: overlap if their uncertainty intervals touch, or
        // their anchors are within two hours.
        let overlap = match (
            a.earliest.or(a.expected_start),
            a.latest.or(a.expires_at),
            b.earliest.or(b.expected_start),
            b.latest.or(b.expires_at),
        ) {
            (Some(a1), Some(a2), Some(b1), Some(b2)) => a1 <= b2 && b1 <= a2,
            _ => false,
        };
        overlap || delta <= 120
    }
}

fn merge_into(mut a: ResetEvent, b: ResetEvent) -> ResetEvent {
    // Prefer the more advanced stage's primary fields.
    let primary = if b.stage.rank() > a.stage.rank() {
        b.clone()
    } else {
        a.clone()
    };
    a.stage = primary.stage;
    a.reset_type = if primary.reset_type != ResetKind::Unknown {
        primary.reset_type
    } else {
        a.reset_type
    };
    if primary.id.len() < a.id.len() {
        a.id = primary.id.clone();
    }
    // The winning (more advanced) record is authoritative for officialness;
    // an unofficial hint must not turn into an official promise just because
    // it merged with a record that happens to be official.
    a.official = primary.official;
    if primary.title.is_some() {
        a.title = primary.title.clone();
    }
    if primary.expected_start.is_some() {
        a.expected_start = primary.expected_start;
    }
    if primary.actual_at.is_some() {
        a.actual_at = primary.actual_at;
    }
    if primary.announced_at.is_some() {
        a.announced_at = primary.announced_at;
    }
    if primary.forecast_claim.is_some() {
        a.forecast_claim = primary.forecast_claim;
    }
    a.earliest = match (a.earliest, b.earliest) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    a.latest = match (a.latest, b.latest) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    };
    a.expires_at = match (a.expires_at, b.expires_at) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    };
    a.confidence = a.confidence.max(b.confidence);
    a.last_updated = a.last_updated.max(b.last_updated);
    if a.scope != "all" && b.scope == "all" {
        a.scope = "all".into();
    } else if !a.scope.eq_ignore_ascii_case(&b.scope) && !b.scope.is_empty() {
        // Preserve both plan scopes as plan entries so covers_plan still sees
        // the union after merging two differently scoped reports.
        for s in [a.scope.clone(), b.scope.clone()] {
            if !a.plans.iter().any(|p| p.eq_ignore_ascii_case(&s)) {
                a.plans.push(s);
            }
        }
    }
    for p in b.plans {
        if !a.plans.contains(&p) {
            a.plans.push(p);
        }
    }
    for s in b.sources {
        let dup = a
            .sources
            .iter()
            .any(|x| x.provider == s.provider && x.url == s.url && x.author == s.author);
        if !dup {
            a.sources.push(s);
        }
    }
    a
}

/// Deterministically merge same-id and same-episode events (dedupe sources).
pub fn merge_events(events: Vec<ResetEvent>) -> Vec<ResetEvent> {
    let mut out: Vec<ResetEvent> = Vec::new();
    for e in events {
        if let Some(pos) = out.iter().position(|x| x.id == e.id) {
            let old = out.remove(pos);
            out.push(merge_into(e, old));
            continue;
        }
        if let Some(pos) = out.iter().position(|x| {
            same_episode(x, &e) && !x.stage.is_landed()
                || (same_episode(x, &e) && x.stage.is_landed())
        }) {
            let old = out.remove(pos);
            out.push(merge_into(e, old));
            continue;
        }
        out.push(e);
    }
    out.sort_by(|a, b| anchor(a).cmp(&anchor(b)).then(a.id.cmp(&b.id)));
    out
}

impl ResetEvent {
    /// Does this event apply to the current plan? Unknown scope is not assumed
    /// to cover the user.
    pub fn covers_plan(&self, plan: Option<&str>) -> bool {
        let scope = self.scope.to_ascii_lowercase();
        if scope == "all" {
            return true;
        }
        if self.plans.iter().any(|p| p == "all") {
            return true;
        }
        match plan {
            Some(p) => {
                scope == p.to_ascii_lowercase()
                    || self.plans.iter().any(|x| x.eq_ignore_ascii_case(p))
            }
            None => false,
        }
    }

    pub fn is_upcoming(&self) -> bool {
        !self.stage.is_landed()
    }

    pub fn stage_rank(&self) -> u8 {
        self.stage.rank()
    }
}

/// Human-facing snapshot of all known reset-related events.
#[derive(Debug, Clone, Default)]
pub struct ResetFeed {
    pub events: Vec<ResetEvent>,
    pub generated_at: Option<DateTime<Utc>>,
    pub origin: String,
    pub warnings: Vec<String>,
}

impl ResetFeed {
    pub fn next_landed_since(&self, since: DateTime<Utc>) -> Option<&ResetEvent> {
        self.events
            .iter()
            .filter(|e| e.stage.is_landed() && e.actual_at.is_some_and(|t| t >= since))
            .max_by_key(|e| e.actual_at)
    }
}

/// How often should the reset feed be refreshed?
pub fn poll_minutes(cfg: &Config, events: &[ResetEvent], now: DateTime<Utc>) -> i64 {
    let horizon = now + chrono::Duration::minutes(cfg.resets.near_term_horizon_minutes);
    let near = events.iter().any(|e| {
        e.stage == ResetStage::Scheduled
            && e.expected_start.is_some_and(|t| t >= now && t <= horizon)
    });
    if near {
        cfg.resets
            .near_term_poll_minutes
            .min(cfg.resets.poll_minutes)
            .max(1)
    } else {
        cfg.resets.poll_minutes.max(1)
    }
}

fn read_value(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse JSON {}", path.display()))
}

fn feed_from_value(value: &Value, now: DateTime<Utc>, origin: &str) -> ResetFeed {
    let generated = generated_at_of(value, now);
    match parse_events_value(value, now) {
        Ok(evs) => ResetFeed {
            events: merge_events(evs),
            generated_at: Some(generated),
            origin: origin.to_string(),
            warnings: vec![],
        },
        Err(e) => ResetFeed {
            events: vec![],
            generated_at: None,
            origin: origin.to_string(),
            warnings: vec![format!("reset feed: {e:#}")],
        },
    }
}

async fn fetch_status(cfg: &Config) -> Result<Value> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(
            cfg.resets.request_timeout_seconds.max(3),
        ))
        .user_agent(format!(
            "codex-nightshift/{} (+https://github.com/Linkodt/codex-nightshift)",
            crate::VERSION
        ))
        .build()?;
    let resp = client
        .get(&cfg.resets.gptresets_url)
        .send()
        .await
        .context("GET GPT Resets status")?;
    let status = resp.status();
    if !status.is_success() {
        bail!("GPT Resets returned HTTP {status}");
    }
    let v: Value = resp.json().await.context("decode GPT Resets JSON")?;
    Ok(v)
}

/// Load reset events from an override file, a configured local file, the
/// import file, or (network) GPT Resets — falling back to the last cache.
pub async fn load_reset_feed(
    cfg: &Config,
    store: &Store,
    now: DateTime<Utc>,
    file_override: Option<&Path>,
    fresh: bool,
) -> ResetFeed {
    let mut feed = ResetFeed {
        origin: "none".into(),
        ..Default::default()
    };

    if let Some(p) = file_override {
        let v = match read_value(p) {
            Ok(v) => v,
            Err(e) => {
                return ResetFeed {
                    origin: p.display().to_string(),
                    warnings: vec![format!("{e:#}")],
                    ..Default::default()
                }
            }
        };
        feed = feed_from_value(&v, now, &p.display().to_string());
    } else if let Some(p) = cfg
        .resets
        .gptresets_file
        .as_deref()
        .map(crate::config::expand_path)
    {
        let v = match read_value(&p) {
            Ok(v) => v,
            Err(e) => {
                return ResetFeed {
                    origin: p.display().to_string(),
                    warnings: vec![format!("{e:#}")],
                    ..Default::default()
                }
            }
        };
        feed = feed_from_value(&v, now, &p.display().to_string());
    } else if let Some(p) = cfg
        .resets
        .import_file
        .as_deref()
        .map(crate::config::expand_path)
    {
        let v = match read_value(&p) {
            Ok(v) => v,
            Err(e) => {
                return ResetFeed {
                    origin: p.display().to_string(),
                    warnings: vec![format!("{e:#}")],
                    ..Default::default()
                }
            }
        };
        feed = feed_from_value(&v, now, &p.display().to_string());
    } else if !cfg.resets.enabled {
        if let Ok(v) = crate::store::read_json::<Value>(&store.gptresets_cache()) {
            feed = feed_from_value(&v, now, "cached GPT Resets status (monitoring disabled)");
        } else {
            feed.origin = "disabled".into();
            feed.warnings
                .push("reset monitoring is disabled (resets.enabled = false)".into());
        }
    } else {
        // Try a fresh-enough cache first.
        let cached = crate::store::read_json::<Value>(&store.gptresets_cache()).ok();
        let cached_generated = cached
            .as_ref()
            .and_then(|v| parse_dt(v.get("meta").and_then(|m| m.get("generated_at"))))
            .or_else(|| cached.as_ref().and_then(|v| parse_dt(v.get("checked_at"))));
        let cache_fresh = cached_generated.is_some_and(|g| {
            (now - g).num_minutes() < cfg.resets.max_age_minutes && (now - g).num_minutes() >= -2
        });
        if !fresh && cache_fresh {
            feed = feed_from_value(cached.as_ref().unwrap(), now, "cached GPT Resets status");
        } else {
            match fetch_status(cfg).await {
                Ok(v) => {
                    let _ = crate::store::write_json_pretty(&store.gptresets_cache(), &v);
                    feed = feed_from_value(&v, now, "GPT Resets API (live)");
                }
                Err(e) => {
                    if let Some(v) = &cached {
                        feed = feed_from_value(v, now, "cached GPT Resets status (network failed)");
                        feed.warnings
                            .push(format!("GPT Resets fetch failed: {e:#}"));
                    } else {
                        feed.origin = "GPT Resets API (failed)".into();
                        feed.warnings
                            .push(format!("GPT Resets fetch failed: {e:#}"));
                    }
                }
            }
        }
    }

    // Always merge an external import file on top when configured.
    if file_override.is_none() {
        if let Some(p) = cfg
            .resets
            .import_file
            .as_deref()
            .map(crate::config::expand_path)
        {
            if cfg.resets.gptresets_file.is_none()
                && cfg.resets.import_file.is_some()
                && feed.events.is_empty()
            {
                // already loaded above
            } else if let Ok(v) = read_value(&p) {
                match parse_events_value(&v, now) {
                    Ok(extra) => {
                        let mut all = feed.events.clone();
                        all.extend(extra);
                        feed.events = merge_events(all);
                    }
                    Err(e) => feed
                        .warnings
                        .push(format!("import file {}: {e:#}", p.display())),
                }
            }
        }
    }

    if feed.events.is_empty() && feed.warnings.is_empty() && feed.origin == "none" {
        feed.warnings.push("no reset events available".into());
    }
    feed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base() -> Value {
        json!({
            "meta": {"api_version": "v1", "generated_at": "2026-12-29T03:04:20.000Z", "attribution": {"text": "Data from GPT Resets (CC BY 4.0)", "license": "CC BY 4.0"}},
            "data": {
                "latest_reset": {"id": "landed-1", "kind": "reset", "reset_type": "full", "scope": "all",
                    "announced_at": "2026-12-28T23:25:00.000Z", "usable_until": null, "text": "codex reset", "announced": true,
                    "source": {"type": "x_post", "author": "thsottiaux", "url": "https://x.com/thsottiaux/status/1"},
                    "related": []},
                "unannounced_reset": null,
                "active_watch": {"level": "elevated", "reset_type": "full", "forecast_window": null, "expires_at": "2026-12-30T20:00:00.000Z",
                    "tweet_id": "t1", "tweet_url": "https://x.com/thsottiaux/status/2", "author": "thsottiaux", "text": "maybe soon",
                    "context_text": null, "observed_at": "2026-12-29T01:00:00.000Z", "episode_hints": []},
                "scheduled_reset": null,
                "forecast": {"claim": 0.789, "mode": "week", "days": 7, "bound_days": 7, "by": "2027-01-05T00:00:00.000Z"},
                "checked_at": "2026-12-29T03:04:20.000Z"
            }
        })
    }

    #[test]
    fn parses_status_into_events() {
        let now = Utc::now();
        let evs = events_from_gptresets_status(&base(), now).unwrap();
        assert_eq!(evs.len(), 3);
        let landed = evs.iter().find(|e| e.stage == ResetStage::Landed).unwrap();
        assert_eq!(
            landed.actual_at.unwrap(),
            "2026-12-28T23:25:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert!(landed.official);
        assert_eq!(landed.reset_type, ResetKind::Full);
        let watch = evs.iter().find(|e| e.stage == ResetStage::Watch).unwrap();
        assert_eq!(
            watch.expires_at.unwrap(),
            "2026-12-30T20:00:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert!(watch.official);
        let f = evs
            .iter()
            .find(|e| e.stage == ResetStage::Forecast)
            .unwrap();
        assert_eq!(f.forecast_claim, Some(0.789));
        assert!(!f.official);
    }

    #[test]
    fn banked_cards_are_not_scheduled() {
        let mut v = base();
        v["data"]["scheduled_reset"] = json!({"scheduled_for": "2026-12-29T06:00:00Z", "reset_type": "banked", "status": "pending",
            "observed_at": "2026-12-29T01:00:00Z", "tweet_id": "t2", "tweet_url": "https://x.com/thsottiaux/status/3",
            "author": "thsottiaux", "text": "gift"});
        let evs = events_from_gptresets_status(&v, Utc::now()).unwrap();
        let s = evs.iter().find(|e| e.id.contains("scheduled")).unwrap();
        assert_eq!(s.reset_type, ResetKind::Banked);
        assert_eq!(s.stage, ResetStage::Scheduled);
    }

    #[test]
    fn duplicates_merge_sources() {
        let v = base();
        let evs = events_from_gptresets_status(&v, Utc::now()).unwrap();
        let dup = evs[0].clone();
        let mut dup2 = dup.clone();
        dup2.id = "other-source".into();
        dup2.sources = vec![EventSource {
            provider: "manual".into(),
            author: None,
            url: Some("https://example.com".into()),
            text: None,
            published_at: None,
            official: false,
        }];
        let merged = merge_events(vec![dup, dup2]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].sources.len(), 2);
    }

    #[test]
    fn coverage_is_never_assumed_for_unknown_scope() {
        let ev = ResetEvent {
            id: "x".into(),
            title: None,
            stage: ResetStage::Scheduled,
            reset_type: ResetKind::Full,
            scope: "enterprise".into(),
            plans: vec![],
            official: true,
            confidence: 0.8,
            expected_start: None,
            earliest: None,
            latest: None,
            actual_at: None,
            announced_at: None,
            expires_at: None,
            forecast_claim: None,
            sources: vec![],
            last_updated: Utc::now(),
        };
        assert!(!ev.covers_plan(Some("plus")));
        assert!(ev.covers_plan(Some("enterprise")));
    }

    #[test]
    fn poll_interval_shortens_near_scheduled_reset() {
        let cfg = Config::default();
        let now: DateTime<Utc> = "2026-12-29T03:00:00Z".parse().unwrap();
        let mut ev = ResetEvent {
            id: "s".into(),
            title: None,
            stage: ResetStage::Scheduled,
            reset_type: ResetKind::Full,
            scope: "all".into(),
            plans: vec![],
            official: true,
            confidence: 0.8,
            expected_start: Some(now + chrono::Duration::minutes(30)),
            earliest: None,
            latest: None,
            actual_at: None,
            announced_at: None,
            expires_at: None,
            forecast_claim: None,
            sources: vec![],
            last_updated: now,
        };
        assert_eq!(poll_minutes(&cfg, &[ev.clone()], now), 5);
        ev.expected_start = Some(now + chrono::Duration::hours(30));
        assert_eq!(poll_minutes(&cfg, &[ev], now), 15);
    }
}
