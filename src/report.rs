//! Nightly session records and the Markdown morning report.

use crate::config::Config;
use crate::model::QuotaSnapshot;
use crate::resets::ATTRIBUTION;
use crate::scheduler::Decision;
use crate::store::{write_atomic, Store};
use crate::timeutil::{fmt_duration, fmt_local, fmt_local_full, local_date, parse_tz};
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskOutcome {
    pub task_id: String,
    pub title: String,
    /// completed | failed | requeued | dry_run
    pub status: String,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub commit: Option<String>,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub log_path: Option<String>,
    /// Short excerpt of the agent's final message.
    pub result: Option<String>,
    /// Best-effort extraction of test/build lines from the agent's report.
    pub verification: Option<String>,
    pub stop_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub run_id: String,
    pub dry_run: bool,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub decision: Decision,
    pub quota_before: Option<QuotaSnapshot>,
    pub quota_after: Option<QuotaSnapshot>,
    pub executor: String,
    pub reset_feed_origin: String,
    /// Machine reason the session ended: guard kind (quota_reserve,
    /// reset_detected, …), "completed", "no_tasks", "skip", "error".
    pub stop_reason: Option<String>,
    pub stop_detail: Option<String>,
    pub early_reset_detected: bool,
    pub tasks: Vec<TaskOutcome>,
    pub notes: Vec<String>,
}

impl SessionRecord {
    pub fn duration(&self) -> Duration {
        self.ended_at - self.started_at
    }
    pub fn completed_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.status == "completed")
            .count()
    }
    pub fn unfinished_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.status != "completed")
            .count()
    }
    pub fn totals(&self) -> (usize, usize, usize) {
        let mut f = 0;
        let mut a = 0;
        let mut d = 0;
        for t in &self.tasks {
            f += t.files_changed;
            a += t.insertions;
            d += t.deletions;
        }
        (f, a, d)
    }
}

fn tz_of(cfg: &Config) -> chrono_tz::Tz {
    parse_tz(&cfg.timezone).unwrap_or(chrono_tz::UTC)
}

fn quote_opt(s: Option<&str>) -> String {
    match s {
        Some(x) if !x.trim().is_empty() => x.trim().to_string(),
        _ => "—".to_string(),
    }
}

fn quota_summary(q: Option<&QuotaSnapshot>, now: DateTime<Utc>, cfg: &Config) -> String {
    let tz = tz_of(cfg);
    let Some(q) = q else {
        return "unavailable".into();
    };
    let mut parts: Vec<String> = Vec::new();
    match q.weekly_window() {
        Some(w) => parts.push(format!(
            "weekly: {:.1}% left (reset {})",
            w.effective_remaining(now),
            w.effective_resets_at(now)
                .map(|t| fmt_local(t, tz))
                .unwrap_or_else(|| "not reported".into())
        )),
        None => parts.push("weekly: not reported".into()),
    }
    match q.short_window() {
        Some(w) => parts.push(format!(
            "short: {:.1}% left (reset {})",
            w.effective_remaining(now),
            w.effective_resets_at(now)
                .map(|t| fmt_local(t, tz))
                .unwrap_or_else(|| "not reported".into())
        )),
        None => parts.push("short: not reported".into()),
    }
    parts.push(format!(
        "plan {}",
        q.plan_type.clone().unwrap_or_else(|| "unknown".into())
    ));
    parts.push(format!("source {}", q.source));
    parts.push(format!("captured {}", fmt_local_full(q.captured_at, tz)));
    if q.rate_limit_reached {
        parts.push("rate-limited".into());
    }
    if let Some(n) = q.reset_credits_available {
        if n > 0 {
            parts.push(format!("{n} reset card(s) available (not auto-used)"));
        }
    }
    parts.join(" · ")
}

fn verification_line(r: &SessionRecord) -> String {
    let mut out: Vec<String> = Vec::new();
    for t in &r.tasks {
        if let Some(v) = &t.verification {
            out.push(format!("{}: {}", t.task_id, v.replace('\n', " ")));
        }
    }
    if out.is_empty() {
        "No test/build evidence extracted — check the task logs and final messages.".into()
    } else {
        out.join(" | ")
    }
}

/// Render the morning report. Always contains every required section even when
/// the night was skipped.
pub fn render_report(cfg: &Config, r: &SessionRecord) -> String {
    let tz = tz_of(cfg);
    let (files, added, deleted) = r.totals();
    let completed = r.completed_count();
    let unfinished = r.unfinished_count();
    let ver = verification_line(r);
    let mut s = String::new();
    s.push_str(&format!(
        "# Codex NightShift — Morning Report — {}\n\n",
        local_date(r.ended_at, tz)
    ));
    s.push_str(&format!(
        "_run `{}` · {}{} · executor `{}` · generated {}_\n\n",
        r.run_id,
        if r.dry_run { "dry-run" } else { "live run" },
        "",
        r.executor,
        fmt_local_full(r.ended_at, tz)
    ));

    s.push_str("## At a glance\n\n");
    s.push_str(&format!(
        "- **Trigger**: {} — {}\n",
        r.decision.scenario.label(),
        r.decision.reason_code
    ));
    s.push_str(&format!(
        "- **Why**: {}\n",
        r.decision
            .explanation
            .first()
            .cloned()
            .unwrap_or_else(|| "—".into())
    ));
    s.push_str(&format!(
        "- **Quota before**: {}\n",
        quota_summary(r.quota_before.as_ref(), r.started_at, cfg)
    ));
    s.push_str(&format!(
        "- **Quota after**: {}\n",
        quota_summary(r.quota_after.as_ref(), r.ended_at, cfg)
    ));
    s.push_str(&format!(
        "- **Started**: {}\n",
        fmt_local_full(r.started_at, tz)
    ));
    s.push_str(&format!(
        "- **Ended**: {}\n",
        fmt_local_full(r.ended_at, tz)
    ));
    s.push_str(&format!(
        "- **Actual duration**: {}\n",
        fmt_duration(r.duration())
    ));
    s.push_str(&format!("- **Completed**: {} task(s)\n", completed));
    s.push_str(&format!("- **Unfinished**: {}\n", unfinished));
    s.push_str(&format!("- **Files changed**: {files}\n"));
    s.push_str(&format!(
        "- **Lines added / deleted**: +{added} / -{deleted}\n"
    ));
    s.push_str(&format!("- **Tests / build**: {ver}\n"));
    s.push_str(&format!(
        "- **Stop reason**: {}\n",
        r.stop_reason.clone().unwrap_or_else(|| "—".into())
    ));
    s.push_str(&format!(
        "- **Early reset detected**: {}\n",
        if r.early_reset_detected { "yes" } else { "no" }
    ));
    s.push_str("- **Needs your confirmation**: nightshift never pushes, merges or creates PRs. Review each branch and merge it yourself when satisfied.\n\n");

    s.push_str("## 1. Why this night ran (or was skipped)\n\n");
    for line in &r.decision.explanation {
        s.push_str(&format!("- {line}\n"));
    }
    if r.dry_run {
        s.push_str("\n_Dry run: no tasks were executed and no files were changed._\n");
    }
    if !r.notes.is_empty() {
        s.push_str("\nNotes:\n");
        for n in &r.notes {
            s.push_str(&format!("- {n}\n"));
        }
    }

    s.push_str("\n## 2. Quota before → after\n\n");
    s.push_str(&format!(
        "- Before: {}\n- After: {}\n",
        quota_summary(r.quota_before.as_ref(), r.started_at, cfg),
        quota_summary(r.quota_after.as_ref(), r.ended_at, cfg)
    ));
    if let Some(q) = &r.quota_before {
        s.push_str("\n| window | remaining | resets |\n|---|---|---|\n");
        for w in &q.windows {
            s.push_str(&format!(
                "| {} {} | {:.1}% | {} |\n",
                w.limit_id,
                w.label(),
                w.effective_remaining(r.started_at),
                w.resets_at
                    .map(|t| fmt_local(t, tz))
                    .unwrap_or_else(|| "—".into())
            ));
        }
    }

    s.push_str("\n## 3. Plan and timing\n\n");
    s.push_str(&format!(
        "- Planned start: {}\n",
        r.decision
            .planned_start
            .map(|t| fmt_local_full(t, tz))
            .unwrap_or_else(|| "—".into())
    ));
    s.push_str(&format!(
        "- Planned stop: {}\n",
        r.decision
            .planned_end
            .map(|t| fmt_local_full(t, tz))
            .unwrap_or_else(|| "—".into())
    ));
    s.push_str(&format!(
        "- Started: {}\n- Ended: {}\n- Actual duration: {}\n",
        fmt_local_full(r.started_at, tz),
        fmt_local_full(r.ended_at, tz),
        fmt_duration(r.duration())
    ));
    s.push_str(&format!(
        "- Weekly reserve policy: {:.0}%\n",
        r.decision.weekly_reserve_percent
    ));
    s.push_str(&format!(
        "- Next weekly reset: {}\n",
        r.decision
            .next_weekly_reset
            .map(|t| fmt_local_full(t, tz))
            .unwrap_or_else(|| "—".into())
    ));
    s.push_str("- Planned stop conditions:\n");
    for c in &r.decision.stop_conditions {
        s.push_str(&format!(
            "  - `{}` at {} — {}\n",
            c.kind,
            c.at.map(|t| fmt_local(t, tz))
                .unwrap_or_else(|| "any time".into()),
            c.description
        ));
    }

    s.push_str("\n## 4. Tasks\n\n");
    if r.tasks.is_empty() {
        s.push_str("No tasks were attempted.\n");
    } else {
        s.push_str("| task | title | status | branch | files | + | - | commit |\n|---|---|---|---|---|---|---|---|\n");
        for t in &r.tasks {
            s.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                t.task_id,
                t.title.replace('|', "\\|"),
                t.status,
                quote_opt(t.branch.as_deref()),
                t.files_changed,
                t.insertions,
                t.deletions,
                t.commit
                    .as_deref()
                    .map(|c| &c[..c.len().min(8)])
                    .unwrap_or("—")
            ));
        }
    }

    s.push_str("\n## 5. Completed & unfinished\n\n");
    s.push_str(&format!(
        "- Completed: {completed}\n- Unfinished: {unfinished}\n"
    ));
    for t in &r.tasks {
        if t.status != "completed" {
            s.push_str(&format!(
                "- Unfinished {} — {} (status `{}`{})\n",
                t.task_id,
                t.title,
                t.status,
                t.stop_reason
                    .as_deref()
                    .map(|x| format!(", {x}"))
                    .unwrap_or_default()
            ));
        }
    }

    s.push_str("\n## 6. Code changes & branches\n\n");
    if r.tasks.is_empty() {
        s.push_str("No branches or code changes were produced.\n");
    }
    for t in &r.tasks {
        s.push_str(&format!(
            "- **{}** {} — branch `{}`, worktree `{}`, commit `{}`\n",
            t.task_id,
            t.title,
            quote_opt(t.branch.as_deref()),
            quote_opt(t.worktree.as_deref()),
            quote_opt(t.commit.as_deref())
        ));
    }
    s.push_str(&format!(
        "\nTotal: {files} file(s), +{added} / -{deleted} lines.\n"
    ));
    for t in &r.tasks {
        if let Some(res) = &t.result {
            let snippet: String = res.chars().take(700).collect();
            s.push_str(&format!(
                "\n### {} result excerpt\n\n```\n{}\n```\n",
                t.task_id,
                snippet.trim()
            ));
        }
        if let Some(log) = &t.log_path {
            s.push_str(&format!("\nLog: `{log}`\n"));
        }
    }

    s.push_str("\n## 7. Test / build results\n\n");
    s.push_str(&format!("- {ver}\n"));
    s.push_str("- The full agent transcript is in the log path above.\n");

    s.push_str("\n## 8. Needs your confirmation\n\n");
    if r.tasks.iter().any(|t| t.status == "completed") {
        s.push_str("- Review the branch(es) above and merge locally when satisfied (NightShift does not push or merge).\n");
    }
    s.push_str("- Check any agent-claimed test/build output before merging.\n");
    if r.early_reset_detected {
        s.push_str("- A quota reset landed during the session: verify nothing was submitted with paid credits.\n");
    }

    s.push_str("\n## 9. Stop reason\n\n");
    s.push_str(&format!(
        "- {}\n",
        r.stop_reason.clone().unwrap_or_else(|| "—".into())
    ));
    if let Some(d) = &r.stop_detail {
        s.push_str(&format!("- {d}\n"));
    }
    s.push_str(&format!(
        "\n## 10. Early reset detected\n\n- {}\n\n",
        if r.early_reset_detected {
            "Yes — the run stopped and unfinished work stays queued."
        } else {
            "No"
        }
    ));

    let has_reset_events = !r.decision.reset_event_ids.is_empty()
        || r.reset_feed_origin.to_lowercase().contains("gpt");
    if has_reset_events || r.reset_feed_origin.to_lowercase().contains("gpt") {
        s.push_str(&format!("\n---\n\n_{ATTRIBUTION}_\n"));
    }
    s
}

fn safe_name(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Write the report (latest.md and a dated archive copy) and return the
/// archive path. Also prunes old reports per `report.keep`.
pub fn write_report(store: &Store, cfg: &Config, r: &SessionRecord) -> Result<PathBuf> {
    let tz = tz_of(cfg);
    let dir = store.reports_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let md = render_report(cfg, r);
    let date = local_date(r.ended_at, tz);
    let fname = format!("{}-{}.md", date, safe_name(&r.run_id));
    let path = dir.join(&fname);
    write_atomic(&path, md.as_bytes())?;
    write_atomic(&store.latest_report_path(), md.as_bytes())?;
    let _ = store.cleanup_old_reports(cfg.report.keep);
    Ok(path)
}

pub fn report_paths(store: &Store) -> Result<Vec<PathBuf>> {
    let dir = store.reports_dir();
    let mut out: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "md"))
                .filter(|p| p.file_name().is_some_and(|n| n != "latest.md"))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    Ok(out)
}

pub fn latest_report(store: &Store) -> Option<String> {
    std::fs::read_to_string(store.latest_report_path()).ok()
}

#[allow(dead_code)]
pub fn exists(path: &Path) -> bool {
    path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::resets::ResetStage;
    use crate::scheduler::Scenario;

    fn sample_record() -> SessionRecord {
        let now = Utc::now();
        let mut d = crate::scheduler::decide(
            &Config::default(),
            now,
            &crate::scheduler::SchedulerInput {
                quota: None,
                events: &[],
                pending_tasks: 0,
                user_active: false,
                other_codex_running: false,
            },
        );
        d.should_run = true;
        d.reason_code = "run".into();
        d.explanation = vec!["test explanation".into()];
        d.scenario = Scenario::NormalWeeklyReset;
        let _ = ResetStage::Landed;
        SessionRecord {
            run_id: "run-test".into(),
            dry_run: false,
            started_at: now,
            ended_at: now + Duration::minutes(30),
            decision: d,
            quota_before: Some(QuotaSnapshot::sample(now)),
            quota_after: None,
            executor: "codex".into(),
            reset_feed_origin: "none".into(),
            stop_reason: Some("completed".into()),
            stop_detail: None,
            early_reset_detected: false,
            tasks: vec![TaskOutcome {
                task_id: "task-001".into(),
                title: "Fix login".into(),
                status: "completed".into(),
                started_at: Some(now),
                ended_at: Some(now + Duration::minutes(30)),
                files_changed: 2,
                insertions: 10,
                deletions: 3,
                commit: Some("abcdef1234567890".into()),
                branch: Some("nightshift/2026-12-29/task-001".into()),
                worktree: Some("/tmp/wt".into()),
                log_path: Some("/tmp/log".into()),
                result: Some("done".into()),
                verification: Some("cargo test passed".into()),
                stop_reason: None,
            }],
            notes: vec![],
        }
    }

    #[test]
    fn report_has_required_sections() {
        let cfg = Config::default();
        let md = render_report(&cfg, &sample_record());
        for needle in [
            "At a glance",
            "Why this night ran",
            "Quota before",
            "Started",
            "Ended",
            "Actual duration",
            "Completed",
            "Unfinished",
            "Files changed",
            "Lines added",
            "Tests / build",
            "Stop reason",
            "Early reset detected",
            "Needs your confirmation",
            "nightshift/2026-12-29/task-001",
        ] {
            assert!(md.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn report_written_and_paths_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::new(tmp.path().join("state"));
        store.ensure().unwrap();
        let cfg = Config::default();
        let p = write_report(&store, &cfg, &sample_record()).unwrap();
        assert!(p.exists());
        assert!(store.latest_report_path().exists());
        assert!(report_paths(&store).unwrap().iter().any(|x| x == &p));
    }
}
