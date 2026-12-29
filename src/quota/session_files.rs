//! Fallback quota source: the newest `rate_limits` sample inside Codex session
//! JSONL files (`~/.codex/sessions/**/*.jsonl`).
//!
//! Session lines are snake_case: `used_percent`, `window_minutes`, `resets_at`.

use anyhow::{bail, Context, Result};
use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::config::QuotaConfig;
use crate::model::{classify_window, QuotaSnapshot, QuotaWindow};

/// Recursively find `rate_limits` objects that actually contain a window.
fn find_rate_limits(value: &Value) -> Option<Value> {
    fn has_window(limits: &Value) -> bool {
        ["primary", "secondary"].iter().any(|key| {
            limits
                .get(*key)
                .and_then(|w| w.get("used_percent"))
                .and_then(Value::as_f64)
                .is_some()
        })
    }
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get("rate_limits") {
                if v.is_object() && has_window(v) {
                    return Some(v.clone());
                }
            }
            map.values().find_map(find_rate_limits)
        }
        Value::Array(items) => items.iter().find_map(find_rate_limits),
        _ => None,
    }
}

fn window(limits: &Value, key: &str, slot: &str) -> Option<QuotaWindow> {
    let w = limits.get(key)?;
    let used = w.get("used_percent").and_then(Value::as_f64)?;
    let minutes = w.get("window_minutes").and_then(Value::as_u64);
    let resets = w
        .get("resets_at")
        .and_then(Value::as_i64)
        .and_then(|s| Utc.timestamp_opt(s, 0).single());
    Some(QuotaWindow {
        limit_id: "codex".into(),
        limit_name: None,
        slot: slot.into(),
        kind: classify_window(minutes, slot),
        used_percent: used,
        window_minutes: minutes,
        resets_at: resets,
    })
}

/// Build a snapshot from the text of a session file.
pub fn snapshot_from_session_text(
    text: &str,
    captured_at: DateTime<Utc>,
    origin: Option<&Path>,
) -> Option<QuotaSnapshot> {
    let limits = text
        .lines()
        .rev()
        .filter(|l| l.contains("\"rate_limits\""))
        .find_map(|l| {
            serde_json::from_str::<Value>(l)
                .ok()
                .and_then(|v| find_rate_limits(&v))
        })?;

    let mut windows = Vec::new();
    if let Some(w) = window(&limits, "primary", "primary") {
        windows.push(w);
    }
    if let Some(w) = window(&limits, "secondary", "secondary") {
        windows.push(w);
    }
    if windows.is_empty() {
        return None;
    }
    let reached_type = limits
        .get("rate_limit_reached_type")
        .filter(|v| !v.is_null())
        .and_then(|v| v.as_str())
        .map(str::to_string);
    Some(QuotaSnapshot {
        captured_at,
        source: "session-file".into(),
        plan_type: limits
            .get("plan_type")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        account_fingerprint: None,
        primary_limit_id: Some("codex".into()),
        windows,
        rate_limit_reached: reached_type.is_some(),
        rate_limit_reached_type: reached_type,
        reset_credits_available: None,
        notes: origin.map(|p| format!("last rate_limits sample in {}", p.display())),
    })
}

fn read_tail(path: &Path, bytes: u64) -> Result<String> {
    let mut f = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(bytes);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).to_string())
}

fn find_jsonl(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            find_jsonl(&p, out);
        } else if p.extension().map(|e| e == "jsonl").unwrap_or(false) {
            out.push(p);
        }
    }
}

pub fn codex_home(qc: &QuotaConfig) -> PathBuf {
    if let Some(p) = &qc.codex_home {
        return crate::config::expand_path(p);
    }
    if let Ok(v) = std::env::var("CODEX_HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    crate::config::home_dir().join(".codex")
}

/// Scan the newest session files and return the latest rate-limits snapshot.
/// `captured_at` is the session file's mtime, so staleness can be detected.
pub fn fetch_session_files(qc: &QuotaConfig, now: DateTime<Utc>) -> Result<QuotaSnapshot> {
    let sessions = codex_home(qc).join("sessions");
    let mut files = Vec::new();
    find_jsonl(&sessions, &mut files);
    if files.is_empty() {
        bail!("no Codex session files found under {}", sessions.display());
    }

    let max_age = chrono::Duration::days(qc.session_max_age_days.max(1));
    let mut ranked: Vec<(SystemTime, PathBuf)> = files
        .into_iter()
        .filter_map(|p| {
            let md = fs::metadata(&p).ok()?;
            let mtime: DateTime<Utc> = md.modified().ok()?.into();
            if now - mtime > max_age {
                return None;
            }
            Some((md.modified().ok()?, p))
        })
        .collect();
    ranked.sort_by_key(|x| std::cmp::Reverse(x.0));
    ranked.truncate(qc.session_scan_files.max(1));
    if ranked.is_empty() {
        bail!(
            "no Codex session file newer than {} days",
            qc.session_max_age_days
        );
    }

    for (mtime, path) in ranked {
        let captured: DateTime<Utc> = mtime.into();
        if let Ok(tail) = read_tail(&path, 256 * 1024) {
            if let Some(s) = snapshot_from_session_text(&tail, captured, Some(&path)) {
                return Ok(s);
            }
        }
        // Fallback: a rate_limits sample may be buried deeper in the file.
        if let Ok(bytes) = fs::read(&path) {
            if bytes.len() <= 200 * 1024 * 1024 {
                let text = String::from_utf8_lossy(&bytes);
                if let Some(s) = snapshot_from_session_text(&text, captured, Some(&path)) {
                    return Ok(s);
                }
            }
        }
    }
    bail!(
        "no usable rate_limits sample in the newest Codex session files under {}",
        sessions.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sleepytoken_style_session_line() {
        let text = concat!(
            "{\"type\":\"session_meta\"}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"rate_limits\":{\"primary\":{\"used_percent\":44.0,\"window_minutes\":300,\"resets_at\":1893456000},\"secondary\":{\"used_percent\":7.0,\"resets_at\":1894000000}}}}\n",
            "{\"msg\":\"rate_limits\"}\n",
            "{\"rate_limits\":[]}\n"
        );
        let snap = snapshot_from_session_text(text, Utc::now(), None).unwrap();
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.short_window().unwrap().remaining_percent(), 56.0);
        assert_eq!(snap.weekly_window().unwrap().remaining_percent(), 93.0);
        assert_eq!(
            snap.weekly_window().unwrap().kind,
            crate::model::WindowKind::Weekly
        );
    }

    #[test]
    fn skips_malformed_objects_and_uses_latest_valid() {
        let text = concat!(
            "{\"rate_limits\":{\"primary\":{\"used_percent\":25.0,\"resets_at\":1893456000}}}\n",
            "{\"rate_limits\":false}\n",
            "{\"rate_limits\":1}\n",
            "{\"rate_limits\":null}\n"
        );
        let snap = snapshot_from_session_text(text, Utc::now(), None).unwrap();
        assert_eq!(snap.short_window().unwrap().used_percent, 25.0);
    }

    #[test]
    fn returns_none_when_no_windows() {
        assert!(snapshot_from_session_text(
            "{\"rate_limits\":{\"primary\":null}}",
            Utc::now(),
            None
        )
        .is_none());
    }
}
