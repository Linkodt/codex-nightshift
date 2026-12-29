//! Configuration: TOML file with sane defaults, strict about unknown keys.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::timeutil::{parse_hm, parse_tz};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    /// IANA timezone name, or `system` to follow the OS.
    pub timezone: String,
    /// Where state lives (config, database, reports, logs). Defaults to ~/.nightshift.
    pub state_dir: Option<String>,
    pub night: NightConfig,
    pub scheduler: SchedulerConfig,
    pub quota: QuotaConfig,
    pub resets: ResetsConfig,
    pub executors: ExecutorsConfig,
    pub tasks: TasksConfig,
    pub worktree: WorktreeConfig,
    pub report: ReportConfig,
    pub daemon: DaemonConfig,
    pub dashboard: DashboardConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            timezone: "system".into(),
            state_dir: None,
            night: NightConfig::default(),
            scheduler: SchedulerConfig::default(),
            quota: QuotaConfig::default(),
            resets: ResetsConfig::default(),
            executors: ExecutorsConfig::default(),
            tasks: TasksConfig::default(),
            worktree: WorktreeConfig::default(),
            report: ReportConfig::default(),
            daemon: DaemonConfig::default(),
            dashboard: DashboardConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NightConfig {
    /// Local clock time the night starts.
    pub start: String,
    /// Local clock time the night must end. May be earlier than `start` (crosses midnight).
    pub end: String,
}

impl Default for NightConfig {
    fn default() -> Self {
        Self {
            start: "23:00".into(),
            end: "07:30".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyRule {
    pub enabled: bool,
    pub weekly_reserve_percent: f64,
}

impl PolicyRule {
    fn new(enabled: bool, pct: f64) -> Self {
        Self {
            enabled,
            weekly_reserve_percent: pct,
        }
    }
}

impl Default for PolicyRule {
    fn default() -> Self {
        Self::new(false, 100.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policies {
    /// Tomorrow is the normal weekly quota reset — the safest reason to spend.
    pub normal_weekly_reset: PolicyRule,
    /// An official, time-specific promotional reset covering this account.
    pub confirmed_reset: PolicyRule,
    /// Official hint / active watch without a specific time. Conservative, opt-in.
    pub vague_official_reset: PolicyRule,
    /// Only a third-party probability forecast exists. Never a promise.
    pub third_party_forecast: PolicyRule,
    /// Nothing suggests quota would be lost.
    pub normal_day: PolicyRule,
    /// Only the rolling 5h window refreshes overnight.
    pub short_window_only: PolicyRule,
    /// A fresh quota cycle already landed — protect it.
    pub already_reset: PolicyRule,
}

impl Default for Policies {
    fn default() -> Self {
        Self {
            normal_weekly_reset: PolicyRule::new(true, 5.0),
            confirmed_reset: PolicyRule::new(true, 10.0),
            vague_official_reset: PolicyRule::new(false, 30.0),
            third_party_forecast: PolicyRule::new(false, 100.0),
            normal_day: PolicyRule::new(false, 100.0),
            short_window_only: PolicyRule::new(false, 100.0),
            already_reset: PolicyRule::new(false, 100.0),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SchedulerConfig {
    pub policies: Policies,
    /// Never schedule work that would run into an expected reset: stop this
    /// many minutes before it.
    pub safety_buffer_minutes: i64,
    /// Hard cap for one night's run (minutes from start).
    pub max_session_minutes: i64,
    /// The rolling short window has its own reserve.
    pub short_window_reserve_percent: f64,
    /// Don't start a session for fewer pending tasks than this.
    pub minimum_pending_tasks: usize,
    /// A reset that landed within this window counts as "already reset".
    pub recent_reset_window_hours: f64,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            policies: Policies::default(),
            safety_buffer_minutes: 30,
            max_session_minutes: 480,
            short_window_reserve_percent: 5.0,
            minimum_pending_tasks: 1,
            recent_reset_window_hours: 12.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuotaConfig {
    /// auto | app_server | session_files | sleepytoken | file
    pub source: String,
    /// Snapshot file for `source = "file"` and for `--quota-file`.
    pub file: Option<String>,
    /// Quota older than this is stale: never start, and stop a running session.
    pub max_age_minutes: i64,
    /// How often the guard re-reads quota during a session.
    pub poll_seconds: u64,
    pub codex_bin: String,
    pub sleepytoken_bin: String,
    pub app_server_timeout_seconds: u64,
    pub session_scan_files: usize,
    pub session_max_age_days: i64,
    pub codex_home: Option<String>,
}

impl Default for QuotaConfig {
    fn default() -> Self {
        Self {
            source: "auto".into(),
            file: None,
            max_age_minutes: 15,
            poll_seconds: 60,
            codex_bin: "codex".into(),
            sleepytoken_bin: "sleepytoken".into(),
            app_server_timeout_seconds: 25,
            session_scan_files: 5,
            session_max_age_days: 14,
            codex_home: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResetsConfig {
    pub enabled: bool,
    pub gptresets_url: String,
    /// Local file with a GPT Resets status payload (offline / reproducible runs).
    pub gptresets_file: Option<String>,
    /// Local file with imported external reset events.
    pub import_file: Option<String>,
    /// Normal polling interval for public reset data.
    pub poll_minutes: i64,
    /// Faster polling when a specific near-term reset is announced.
    pub near_term_poll_minutes: i64,
    pub near_term_horizon_minutes: i64,
    /// Cached reset data older than this is not trusted for a start decision.
    pub max_age_minutes: i64,
    pub request_timeout_seconds: u64,
}

impl Default for ResetsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            gptresets_url: "https://gpt-resets.com/api/v1/status".into(),
            gptresets_file: None,
            import_file: None,
            poll_minutes: 15,
            near_term_poll_minutes: 5,
            near_term_horizon_minutes: 120,
            max_age_minutes: 60,
            request_timeout_seconds: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutorsConfig {
    /// codex | sleepytoken
    pub default: String,
    pub codex: CodexExecutorConfig,
    pub sleepytoken: SleepyTokenExecutorConfig,
}

impl Default for ExecutorsConfig {
    fn default() -> Self {
        Self {
            default: "codex".into(),
            codex: CodexExecutorConfig::default(),
            sleepytoken: SleepyTokenExecutorConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CodexExecutorConfig {
    pub bin: String,
    pub model: Option<String>,
    pub extra_args: Vec<String>,
    /// Codex sandbox mode. We intentionally do not use danger-full-access.
    pub sandbox: String,
    /// Network access inside the sandbox (off by default: no accidental push).
    pub network_access: bool,
    /// Ask codex exec for JSONL events so a resumable thread id can be found.
    pub json_events: bool,
}

impl Default for CodexExecutorConfig {
    fn default() -> Self {
        Self {
            bin: "codex".into(),
            model: None,
            extra_args: Vec::new(),
            sandbox: "workspace-write".into(),
            network_access: false,
            json_events: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SleepyTokenExecutorConfig {
    pub bin: String,
    pub extra_args: Vec<String>,
    pub run_minutes: Option<u64>,
}

impl Default for SleepyTokenExecutorConfig {
    fn default() -> Self {
        Self {
            bin: "sleepytoken".into(),
            extra_args: Vec::new(),
            run_minutes: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TasksConfig {
    /// Path (relative to cwd, or absolute) of the TODO.md task inbox.
    pub file: String,
    pub auto_import: bool,
    pub default_max_minutes: i64,
}

impl Default for TasksConfig {
    fn default() -> Self {
        Self {
            file: "TODO.md".into(),
            auto_import: true,
            default_max_minutes: 60,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorktreeConfig {
    pub enabled: bool,
    pub auto_commit: bool,
    /// Optional branch / ref to base new worktrees on.
    pub base: Option<String>,
    /// Where worktrees live; defaults to `<state_dir>/worktrees`.
    pub root: Option<String>,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_commit: true,
            base: None,
            root: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReportConfig {
    pub keep: usize,
}

impl Default for ReportConfig {
    fn default() -> Self {
        Self { keep: 60 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DaemonConfig {
    /// When outside the night window the daemon checks whether a plan appears.
    pub heartbeat_seconds: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            heartbeat_seconds: 300,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DashboardConfig {
    pub bind: String,
    pub port: u16,
}

impl Default for DashboardConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1".into(),
            port: 8787,
        }
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_path(input: &str) -> PathBuf {
    if input == "~" {
        return home_dir();
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(input)
}

/// Default config location: `--config`, then `$NIGHTSHIFT_CONFIG`, then
/// `$NIGHTSHIFT_HOME/config.toml`, then `~/.nightshift/config.toml`.
pub fn default_config_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Ok(v) = std::env::var("NIGHTSHIFT_CONFIG") {
        if !v.trim().is_empty() {
            return expand_path(&v);
        }
    }
    if let Ok(v) = std::env::var("NIGHTSHIFT_HOME") {
        if !v.trim().is_empty() {
            return expand_path(&v).join("config.toml");
        }
    }
    home_dir().join(".nightshift").join("config.toml")
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        if !path.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read config {}", path.display()))?;
        let cfg: Config = toml::from_str(&text)
            .with_context(|| format!("cannot parse config {}", path.display()))?;
        cfg.validate()
            .with_context(|| format!("invalid config {}", path.display()))?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            bail!("unsupported config version {} (expected 1)", self.version);
        }
        if self.night.start == self.night.end {
            bail!("night.start and night.end must differ");
        }
        parse_hm(&self.night.start)?;
        parse_hm(&self.night.end)?;
        // A typo in the timezone must be an error, never a silent UTC fallback.
        parse_tz(&self.timezone)?;
        if self.scheduler.safety_buffer_minutes < 0 || self.scheduler.safety_buffer_minutes > 600 {
            bail!("scheduler.safety_buffer_minutes must be between 0 and 600");
        }
        if self.scheduler.max_session_minutes <= 0 || self.scheduler.max_session_minutes > 1440 {
            bail!("scheduler.max_session_minutes must be between 1 and 1440");
        }
        if !self.scheduler.recent_reset_window_hours.is_finite()
            || !(0.0..=168.0).contains(&self.scheduler.recent_reset_window_hours)
        {
            bail!("scheduler.recent_reset_window_hours must be a finite number between 0 and 168");
        }
        match self.dashboard.bind.parse::<std::net::IpAddr>() {
            Ok(addr) if addr.is_loopback() => {}
            _ => bail!(
                "dashboard.bind must be a loopback address (127.0.0.1 or ::1): the dashboard is local-only"
            ),
        }
        for (name, rule) in self.policies_iter() {
            if !(0.0..=100.0).contains(&rule.weekly_reserve_percent) {
                bail!("scheduler.policies.{name}.weekly_reserve_percent must be within 0..=100");
            }
        }
        if !(0.0..=100.0).contains(&self.scheduler.short_window_reserve_percent) {
            bail!("scheduler.short_window_reserve_percent must be within 0..=100");
        }
        if self.quota.max_age_minutes <= 0 {
            bail!("quota.max_age_minutes must be positive");
        }
        if self.quota.poll_seconds == 0 {
            bail!("quota.poll_seconds must be positive");
        }
        match self.quota.source.as_str() {
            "auto" | "app_server" | "session_files" | "sleepytoken" | "file" => {}
            other => bail!("unknown quota.source {other:?}"),
        }
        match self.executors.default.as_str() {
            "codex" | "sleepytoken" => {}
            other => bail!("unknown executors.default {other:?}"),
        }
        if !matches!(
            self.executors.codex.sandbox.as_str(),
            "read-only" | "workspace-write"
        ) {
            bail!("executors.codex.sandbox must be read-only or workspace-write (danger-full-access is refused)");
        }
        if self.resets.poll_minutes <= 0 || self.resets.near_term_poll_minutes <= 0 {
            bail!("resets poll intervals must be positive");
        }
        if self.resets.near_term_poll_minutes > self.resets.poll_minutes {
            bail!("resets.near_term_poll_minutes must not exceed resets.poll_minutes");
        }
        Ok(())
    }

    pub fn policies_iter(&self) -> Vec<(&'static str, &PolicyRule)> {
        vec![
            (
                "normal_weekly_reset",
                &self.scheduler.policies.normal_weekly_reset,
            ),
            ("confirmed_reset", &self.scheduler.policies.confirmed_reset),
            (
                "vague_official_reset",
                &self.scheduler.policies.vague_official_reset,
            ),
            (
                "third_party_forecast",
                &self.scheduler.policies.third_party_forecast,
            ),
            ("normal_day", &self.scheduler.policies.normal_day),
            (
                "short_window_only",
                &self.scheduler.policies.short_window_only,
            ),
            ("already_reset", &self.scheduler.policies.already_reset),
        ]
    }

    pub fn state_dir(&self) -> PathBuf {
        if let Some(s) = &self.state_dir {
            return expand_path(s);
        }
        if let Ok(v) = std::env::var("NIGHTSHIFT_HOME") {
            if !v.trim().is_empty() {
                return expand_path(&v);
            }
        }
        home_dir().join(".nightshift")
    }

    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).context("serialize config")
    }

    /// Config file written by `nightshift init`.
    pub fn init_toml() -> String {
        let cfg = Config {
            timezone: "system".into(),
            ..Default::default()
        };
        let mut text = cfg.to_toml().unwrap_or_default();
        let header = concat!(
            "# Codex NightShift configuration\n",
            "# Docs: https://github.com/Linkodt/codex-nightshift/blob/main/docs/configuration.md\n",
            "# Times use the IANA timezone below (\"system\" follows the OS).\n\n"
        );
        let mut out = String::new();
        out.push_str(header);
        out.push_str(&text);
        // Turn the whole serialization into a genuinely explanatory sample.
        for (needle, replacement) in [
            (
                "source = \"auto\"",
                "# auto | app_server | session_files | sleepytoken | file\nsource = \"auto\"",
            ),
            (
                "gptresets_url = \"https://gpt-resets.com/api/v1/status\"",
                "# Public data from GPT Resets (CC BY 4.0) — attribution is shown by the CLI/dashboard.\ngptresets_url = \"https://gpt-resets.com/api/v1/status\"",
            ),
        ] {
            out = out.replace(needle, replacement);
        }
        text = out;
        text
    }
}
