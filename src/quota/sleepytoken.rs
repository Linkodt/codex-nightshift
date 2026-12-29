//! Quota via `sleepytoken status --json`.
//!
//! SleepyToken exposes `left_percent` (the rolling short window) and
//! `weekly_left_percent`, plus only the short window's `resets_at`. Weekly
//! reset timing is therefore marked unknown (we never invent it).

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::QuotaConfig;
use crate::model::{QuotaSnapshot, QuotaWindow, WindowKind};

pub fn snapshot_from_status(value: &Value, now: DateTime<Utc>) -> Result<QuotaSnapshot> {
    let agents = value
        .get("agents")
        .and_then(|a| a.as_array())
        .ok_or_else(|| anyhow!("sleepytoken status JSON has no agents array"))?;
    let codex = agents
        .iter()
        .find(|a| a.get("name").and_then(|n| n.as_str()) == Some("codex"))
        .or_else(|| {
            agents.iter().find(|a| {
                a.get("name")
                    .and_then(|n| n.as_str())
                    .map(|n| n.contains("codex"))
                    .unwrap_or(false)
            })
        })
        .ok_or_else(|| anyhow!("sleepytoken status has no codex agent"))?;

    if codex.get("installed").and_then(|v| v.as_bool()) == Some(false) {
        bail!("sleepytoken reports the codex agent is not installed");
    }

    let left = codex.get("left_percent").and_then(|v| v.as_f64());
    let weekly_left = codex.get("weekly_left_percent").and_then(|v| v.as_f64());
    if left.is_none() && weekly_left.is_none() {
        bail!("sleepytoken has no usage numbers for codex yet");
    }
    let resets_at = codex
        .get("resets_at")
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    let blocked_until = codex
        .get("blocked_until")
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));

    let mut windows = Vec::new();
    if let Some(l) = left {
        windows.push(QuotaWindow {
            limit_id: "codex".into(),
            limit_name: None,
            slot: "primary".into(),
            kind: WindowKind::Short,
            used_percent: (100.0 - l).clamp(0.0, 100.0),
            window_minutes: Some(300),
            resets_at,
        });
    }
    if let Some(w) = weekly_left {
        windows.push(QuotaWindow {
            limit_id: "codex".into(),
            limit_name: None,
            slot: "secondary".into(),
            kind: WindowKind::Weekly,
            used_percent: (100.0 - w).clamp(0.0, 100.0),
            window_minutes: Some(10080),
            // SleepyToken does not expose the weekly reset time.
            resets_at: None,
        });
    }
    let reached = blocked_until.is_some_and(|b| b > now);
    Ok(QuotaSnapshot {
        captured_at: now,
        source: "sleepytoken".into(),
        plan_type: None,
        account_fingerprint: None,
        primary_limit_id: Some("codex".into()),
        windows,
        rate_limit_reached: reached,
        rate_limit_reached_type: None,
        reset_credits_available: None,
        notes: Some("via sleepytoken status --json (weekly reset time is not exposed)".to_string()),
    })
}

/// Run `sleepytoken status --json` with a bounded wait.
pub fn fetch_sleepytoken(qc: &QuotaConfig, now: DateTime<Utc>) -> Result<QuotaSnapshot> {
    let bin = &qc.sleepytoken_bin;
    let mut child = Command::new(bin)
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run `{bin} status --json`"))?;

    let deadline = Instant::now() + Duration::from_secs(qc.app_server_timeout_seconds.max(3));
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                bail!("`{bin} status --json` timed out");
            }
            Err(e) => bail!("waiting for {bin}: {e}"),
        }
    }
    let out = child
        .wait_with_output()
        .context("collect sleepytoken output")?;
    if !out.status.success() {
        bail!(
            "`{bin} status --json` exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
                .trim()
                .chars()
                .take(300)
                .collect::<String>()
        );
    }
    let value: Value = serde_json::from_slice(&out.stdout)
        .with_context(|| format!("`{bin} status --json` did not print valid JSON"))?;
    snapshot_from_status(&value, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_sleepytoken_status() {
        let v = json!({"agents":[{"name":"codex","installed":true,"enabled":true,"left_percent":58.0,"weekly_left_percent":93.0,"resets_at":"2026-12-30T03:00:00+00:00","blocked_until":null}],"pinned":2,"remembered":1});
        let s = snapshot_from_status(&v, Utc::now()).unwrap();
        assert_eq!(s.short_window().unwrap().remaining_percent(), 58.0);
        assert_eq!(s.weekly_window().unwrap().remaining_percent(), 93.0);
        assert!(s.weekly_window().unwrap().resets_at.is_none());
        assert!(s.notes.unwrap().contains("weekly reset time"));
    }

    #[test]
    fn missing_agent_is_error() {
        assert!(snapshot_from_status(&json!({"agents":[]}), Utc::now()).is_err());
    }
}
