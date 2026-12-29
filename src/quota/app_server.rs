//! Codex app-server quota query (stdio JSON-RPC).
//!
//! Protocol (from openai/codex `app-server-protocol`):
//!   initialize → initialized → account/rateLimits/read
//! The window fields are camelCase here (`usedPercent`, `resetsAt`, ...).

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::config::QuotaConfig;
use crate::model::{classify_window, QuotaSnapshot, QuotaWindow};

fn v_as_f64(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_i64().map(|n| n as f64))
}

fn parse_window(
    v: &Value,
    limit_id: &str,
    limit_name: Option<&str>,
    slot: &str,
) -> Option<QuotaWindow> {
    if !v.is_object() {
        return None;
    }
    let used = v.get("usedPercent").and_then(v_as_f64)?;
    let minutes = v.get("windowDurationMins").and_then(|m| m.as_u64());
    let resets_at = v
        .get("resetsAt")
        .and_then(|r| r.as_i64())
        .and_then(|s| DateTime::from_timestamp(s, 0));
    let kind = classify_window(minutes, slot);
    Some(QuotaWindow {
        limit_id: limit_id.to_string(),
        limit_name: limit_name.map(str::to_string),
        slot: slot.to_string(),
        kind,
        used_percent: used,
        window_minutes: minutes,
        resets_at,
    })
}

fn plan_type_of(v: &Value) -> Option<String> {
    match v.get("planType") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(other) => Some(other.to_string()),
    }
}

/// Turn the `account/rateLimits/read` result object into a snapshot.
pub fn snapshot_from_rate_limits(result: &Value, now: DateTime<Utc>) -> Result<QuotaSnapshot> {
    let rl = result.get("rateLimits").filter(|v| v.is_object());
    let map = result
        .get("rateLimitsByLimitId")
        .and_then(|v| v.as_object());

    // Collect one snapshot per limit id. `rateLimitsByLimitId` takes precedence.
    let mut entries: Vec<(String, Value)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    if let Some(m) = map {
        for (k, v) in m {
            if v.is_object() {
                entries.push((k.clone(), v.clone()));
                seen.push(k.clone());
            }
        }
    }
    if let Some(r) = rl {
        let id = r
            .get("limitId")
            .and_then(|v| v.as_str())
            .unwrap_or("codex")
            .to_string();
        if !seen.contains(&id) {
            entries.push((id, r.clone()));
        }
    }

    if entries.is_empty() {
        bail!("account/rateLimits/read returned no rate-limit snapshot");
    }

    let mut windows: Vec<QuotaWindow> = Vec::new();
    for (id, snap) in &entries {
        let limit_name = snap.get("limitName").and_then(|v| v.as_str());
        for (slot, key) in [("primary", "primary"), ("secondary", "secondary")] {
            if let Some(w) = snap
                .get(key)
                .and_then(|v| parse_window(v, id, limit_name, slot))
            {
                windows.push(w);
            }
        }
    }

    if windows.is_empty() {
        bail!("account/rateLimits/read returned no populated quota window");
    }

    // Main limit: the snapshot's own limitId, else "codex" if present, else first.
    let main_id: String = rl
        .and_then(|r| r.get("limitId"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| {
            if seen.iter().any(|s| s == "codex") {
                Some("codex".to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| entries[0].0.clone());
    let main_snap = entries
        .iter()
        .find(|(id, _)| id == &main_id)
        .map(|(_, v)| v)
        .unwrap_or(&entries[0].1);

    let reached_type = main_snap
        .get("rateLimitReachedType")
        .filter(|v| !v.is_null())
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let reset_credits = result
        .get("rateLimitResetCredits")
        .and_then(|v| v.get("availableCount"))
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);

    let account_fingerprint = result
        .get("accountId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|acct| {
            use sha2::{Digest, Sha256};
            let mut h = Sha256::new();
            h.update(acct.as_bytes());
            format!("acct-{}", &hex::encode(h.finalize())[..16])
        });

    Ok(QuotaSnapshot {
        captured_at: now,
        source: "app-server".into(),
        plan_type: plan_type_of(main_snap),
        account_fingerprint,
        primary_limit_id: Some(main_id),
        windows,
        rate_limit_reached: reached_type.is_some(),
        rate_limit_reached_type: reached_type,
        reset_credits_available: reset_credits,
        notes: None,
    })
}

fn rpc_event_id(line: &str) -> Option<(Value, Value)> {
    let v: Value = serde_json::from_str(line).ok()?;
    let id = v.get("id").cloned();
    id.map(|i| (i, v))
}

/// Ask a (possibly not installed) Codex binary for the latest rate limits.
pub async fn fetch_app_server(cfg: &QuotaConfig, now: DateTime<Utc>) -> Result<QuotaSnapshot> {
    if cfg.codex_bin.trim().is_empty() {
        bail!("quota.codex_bin is empty");
    }
    let timeout = Duration::from_secs(cfg.app_server_timeout_seconds.max(3));
    let mut cmd = Command::new(&cfg.codex_bin);
    cmd.arg("app-server")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().with_context(|| {
        format!(
            "could not start `{} app-server` (is Codex installed and on PATH?)",
            cfg.codex_bin
        )
    })?;
    let mut stdin = child.stdin.take().context("app-server stdin")?;
    let stdout = child.stdout.take().context("app-server stdout")?;
    let stderr = child.stderr.take();

    let mut lines = BufReader::new(stdout).lines();

    let result = tokio::time::timeout(timeout, async {
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {"name": "codex-nightshift", "title": "Codex NightShift", "version": crate::VERSION}
            }
        });
        stdin.write_all(format!("{init}\n").as_bytes()).await?;
        stdin.flush().await?;

        // Wait for the initialize response (skipping unrelated messages).
        loop {
            let line = lines.next_line().await?.ok_or_else(|| anyhow!("app-server exited before initialize response"))?;
            if let Some((id, v)) = rpc_event_id(&line) {
                if id == json!(1) {
                    if let Some(err) = v.get("error") {
                        bail!("initialize failed: {err}");
                    }
                    break;
                }
            }
        }

        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}\n")
            .await?;
        let req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "account/rateLimits/read",
            "params": {}
        });
        stdin.write_all(format!("{req}\n").as_bytes()).await?;
        stdin.flush().await?;

        loop {
            let line = lines.next_line().await?.ok_or_else(|| anyhow!("app-server exited before rateLimits response"))?;
            if let Some((id, v)) = rpc_event_id(&line) {
                if id == json!(2) {
                    if let Some(err) = v.get("error") {
                        bail!("account/rateLimits/read failed: {err}");
                    }
                    return v.get("result").cloned().ok_or_else(|| anyhow!("rateLimits response missing result"));
                }
            }
        }
    })
    .await;

    let _ = child.kill().await;
    let stderr_text = if let Some(mut e) = stderr {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let _ = tokio::time::timeout(Duration::from_millis(500), e.read_to_end(&mut buf)).await;
        String::from_utf8_lossy(&buf).to_string()
    } else {
        String::new()
    };

    match result {
        Ok(Ok(value)) => snapshot_from_rate_limits(&value, now),
        Ok(Err(e)) => bail!(
            "codex app-server quota query failed: {e}{}",
            if stderr_text.trim().is_empty() {
                String::new()
            } else {
                format!(
                    " (stderr: {})",
                    stderr_text.trim().chars().take(300).collect::<String>()
                )
            }
        ),
        Err(_) => bail!(
            "codex app-server quota query timed out after {}s",
            timeout.as_secs()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rate_limits_response() {
        let result = json!({
            "ordinaryUsageAllowed": true,
            "rateLimits": {
                "limitId": "codex",
                "limitName": null,
                "primary": {"usedPercent": 42.0, "windowDurationMins": 300, "resetsAt": 1794600000},
                "secondary": {"usedPercent": 7.0, "windowDurationMins": 10080, "resetsAt": 1795000000},
                "planType": "plus",
                "rateLimitReachedType": null
            },
            "rateLimitsByLimitId": null,
            "rateLimitResetCredits": {"availableCount": 1, "credits": null},
            "accountId": "user-abc"
        });
        let now = Utc::now();
        let snap = snapshot_from_rate_limits(&result, now).unwrap();
        assert_eq!(snap.plan_type.as_deref(), Some("plus"));
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].kind, crate::model::WindowKind::Short);
        assert_eq!(snap.windows[1].kind, crate::model::WindowKind::Weekly);
        assert_eq!(snap.weekly_window().unwrap().remaining_percent(), 93.0);
        assert_eq!(snap.short_window().unwrap().remaining_percent(), 58.0);
        assert_eq!(snap.reset_credits_available, Some(1));
        assert!(!snap.rate_limit_reached);
        assert!(snap
            .account_fingerprint
            .as_ref()
            .unwrap()
            .starts_with("acct-"));
    }

    #[test]
    fn parses_by_limit_id_map() {
        let result = json!({
            "rateLimits": {"limitId": "codex", "primary": null, "secondary": null, "planType": "pro"},
            "rateLimitsByLimitId": {
                "codex": {"limitId": "codex", "planType": "pro",
                    "primary": {"usedPercent": 10.0, "windowDurationMins": 300, "resetsAt": 1794600000},
                    "secondary": {"usedPercent": 55.0, "windowDurationMins": 10080, "resetsAt": 1795000000}},
                "codex-luna": {"limitId": "codex-luna", "limitName": "Luna",
                    "primary": {"usedPercent": 1.0, "windowDurationMins": 300, "resetsAt": 1794600000}}
            }
        });
        let snap = snapshot_from_rate_limits(&result, Utc::now()).unwrap();
        assert_eq!(snap.primary_limit_id.as_deref(), Some("codex"));
        assert_eq!(snap.windows.len(), 3);
        assert_eq!(snap.other_limit_ids(), vec!["codex-luna".to_string()]);
        assert_eq!(snap.weekly_window().unwrap().limit_id, "codex");
    }

    #[test]
    fn no_window_is_an_error_not_fabricated() {
        let result = json!({
            "rateLimits": {"limitId": "codex", "primary": null, "secondary": null},
            "rateLimitsByLimitId": null
        });
        let err = snapshot_from_rate_limits(&result, Utc::now()).unwrap_err();
        assert!(err.to_string().contains("no populated quota window"));
    }
}
