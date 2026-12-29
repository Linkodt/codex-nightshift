//! Codex NightShift — CLI entry point.

use anyhow::{Context, Result};
use chrono_tz::Tz;
use clap::{Parser, Subcommand};
use nightshift::activity::{self, ActivitySnapshot};
use nightshift::clock::{self, SharedClock};
use nightshift::config::{self, Config};
use nightshift::daemon;
use nightshift::model::QuotaSnapshot;
use nightshift::quota;
use nightshift::resets::{self, ResetEvent};
use nightshift::runner::{self, RunOptions};
use nightshift::scheduler::{self, Decision, SchedulerInput};
use nightshift::store::Store;
use nightshift::tasks::{NewTask, Task, TaskDb};
use nightshift::timeutil;
use nightshift::web;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "nightshift",
    version,
    about = "Codex NightShift — turn expiring Codex quota into valuable code while you sleep",
    long_about = "Codex NightShift monitors your Codex quota and official reset announcements, decides whether tonight is worth working, runs TODO tasks in isolated git worktrees, stops before a reset burns your new quota, and writes a morning report."
)]
struct Cli {
    /// Path to the TOML configuration file (default: ~/.nightshift/config.toml)
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Override the state directory (config file, database, reports, logs)
    #[arg(long, global = true, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// Use a fixed "now" for deterministic planning, e.g. 2026-12-29T22:00:00+08:00
    #[arg(long, global = true, value_name = "TIME")]
    now: Option<String>,
    /// Read quota from a snapshot file (equivalent to quota.source=file)
    #[arg(long, global = true, value_name = "FILE")]
    quota_file: Option<PathBuf>,
    /// Read reset events from a local JSON file instead of the network feed
    #[arg(long, global = true, value_name = "FILE")]
    resets_file: Option<PathBuf>,
    /// Print machine-readable JSON where supported
    #[arg(long, global = true)]
    json: bool,
    /// Treat this machine as idle with no other Codex running (deterministic previews/tests)
    #[arg(long, global = true)]
    assume_idle: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create config, state directories and a TODO.md template
    Init {
        /// Overwrite an existing config file
        #[arg(long)]
        force: bool,
    },
    /// Show quota, the next reset, tonight's decision and process status
    Status,
    /// Check the installation: binaries, config, state directory, quota sources
    Doctor,
    /// Show quota windows and reset events (use --watch to keep monitoring)
    Monitor {
        /// Keep monitoring, sleeping this many seconds between refreshes
        #[arg(long, value_name = "SECONDS")]
        watch: Option<u64>,
    },
    /// Explain the plan for the coming night (never runs tasks)
    Plan,
    /// Run eligible tasks for this night window (--dry-run only explains)
    Run {
        /// Explain what would happen without starting any executor
        #[arg(long)]
        dry_run: bool,
        /// Executor override: codex or sleepytoken
        #[arg(long)]
        executor: Option<String>,
    },
    /// Request an emergency stop (a running session stops at its next check)
    Stop {
        #[arg(long)]
        reason: Option<String>,
    },
    /// List tasks from the local task database
    Tasks,
    /// Add a task to the local task database
    Add {
        /// Task title
        title: String,
        /// Longer task description / acceptance criteria
        #[arg(long)]
        description: Option<String>,
        /// Priority P0 (highest) … P3
        #[arg(long, default_value = "P2")]
        priority: String,
        /// Git repository the task belongs to
        #[arg(long, value_name = "PATH")]
        repo: Option<String>,
        /// Maximum runtime for this task in minutes
        #[arg(long, value_name = "MINUTES")]
        max_minutes: Option<i64>,
        /// Task id that must be completed before this one
        #[arg(long = "depends-on", value_name = "TASK_ID")]
        depends_on: Vec<String>,
    },
    /// Show the latest morning report or list all reports
    Report {
        #[arg(long)]
        list: bool,
        /// Print a report by filename or path
        #[arg(long, value_name = "FILE")]
        file: Option<String>,
    },
    /// Show or manage configuration
    Config {
        #[command(subcommand)]
        cmd: Option<ConfigCmd>,
    },
    /// Tail run logs
    Logs {
        #[arg(long)]
        list: bool,
        #[arg(long, default_value_t = 80)]
        lines: usize,
        #[arg(long, value_name = "FILE")]
        file: Option<String>,
    },
    /// Background daemon: wake up at the night window and run the plan
    Daemon {
        #[command(subcommand)]
        cmd: DaemonCmd,
    },
    /// Serve the local web dashboard (127.0.0.1)
    #[command(alias = "serve")]
    Dashboard {
        /// Override the configured port
        #[arg(long)]
        port: Option<u16>,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Print the effective configuration (TOML)
    Show,
    /// Print the configuration file path
    Path,
    /// Write a fresh default config
    Init {
        #[arg(long)]
        force: bool,
    },
    /// Validate the configuration
    Validate,
}

#[derive(Subcommand)]
enum DaemonCmd {
    /// Start the daemon in the background
    Start,
    /// Stop the daemon
    Stop,
    /// Run the daemon loop in the foreground (internal)
    #[command(hide = true)]
    Run,
}

fn tz_of(cfg: &Config) -> Tz {
    timeutil::parse_tz(&cfg.timezone).unwrap_or(chrono_tz::UTC)
}

fn make_clock(cfg: &Config, now: &Option<String>) -> Result<SharedClock> {
    match now {
        Some(s) => Ok(clock::fixed(timeutil::parse_now(s, tz_of(cfg))?)),
        None => Ok(clock::system()),
    }
}

fn load_config(cli: &Cli) -> Result<(Config, PathBuf)> {
    let path = config::default_config_path(cli.config.as_deref());
    let mut cfg = Config::load(&path)?;
    if let Some(sd) = &cli.state_dir {
        cfg.state_dir = Some(sd.display().to_string());
    }
    cfg.validate()
        .with_context(|| format!("invalid configuration in {}", path.display()))?;
    Ok((cfg, path))
}

fn store_of(cfg: &Config) -> Store {
    Store::new(cfg.state_dir())
}

fn print_quota(q: &QuotaSnapshot, now: chrono::DateTime<chrono::Utc>, tz: Tz, cfg: &Config) {
    let age = q.age_seconds(now);
    let stale = if q.is_stale(now, cfg.quota.max_age_minutes) {
        "  ⚠ STALE"
    } else {
        ""
    };
    println!(
        "Quota plan: {}  ·  source: {}  ·  captured {} ({} ago){}",
        q.plan_type.as_deref().unwrap_or("unknown"),
        q.source,
        timeutil::fmt_local(q.captured_at, tz),
        timeutil::fmt_duration(chrono::Duration::seconds(age)),
        stale
    );
    if q.windows.is_empty() {
        println!("  (no quota windows in snapshot)");
    }
    for w in &q.windows {
        println!(
            "  {:<26} used {:5.1}%  left {:5.1}%  resets {}  window {}",
            w.label(),
            w.used_percent,
            w.effective_remaining(now),
            w.effective_resets_at(now)
                .map(|t| timeutil::fmt_local(t, tz))
                .unwrap_or_else(|| "—".into()),
            w.window_minutes
                .map(|m| format!("{m}m"))
                .unwrap_or_else(|| "—".into())
        );
    }
    if q.rate_limit_reached {
        println!(
            "  rate limited: yes ({})",
            q.rate_limit_reached_type.as_deref().unwrap_or("unknown")
        );
    }
    if let Some(n) = q.reset_credits_available {
        println!("  reset cards available: {n} (NightShift never redeems them)");
    }
    if let Some(n) = &q.notes {
        println!("  note: {n}");
    }
}

fn print_events(events: &[ResetEvent], tz: Tz, warnings: &[String], origin: &str) {
    println!("\nReset events ({} · source: {origin})", events.len());
    for e in events {
        let official = if e.official {
            "official"
        } else {
            "third-party"
        };
        println!(
            "  [{}] {} · {} · {} · confidence {:.2}",
            e.stage.as_str(),
            e.reset_type.as_str(),
            official,
            e.title.clone().unwrap_or_else(|| e.id.clone()),
            e.confidence
        );
        println!(
            "      expected {} · earliest {} · latest {} · actual {} · expires {}",
            e.expected_start
                .map(|t| timeutil::fmt_local(t, tz))
                .unwrap_or_else(|| "—".into()),
            e.earliest
                .map(|t| timeutil::fmt_local(t, tz))
                .unwrap_or_else(|| "—".into()),
            e.latest
                .map(|t| timeutil::fmt_local(t, tz))
                .unwrap_or_else(|| "—".into()),
            e.actual_at
                .map(|t| timeutil::fmt_local(t, tz))
                .unwrap_or_else(|| "—".into()),
            e.expires_at
                .map(|t| timeutil::fmt_local(t, tz))
                .unwrap_or_else(|| "—".into()),
        );
        for s in &e.sources {
            println!(
                "      source: {} {} {}",
                s.provider,
                s.author.as_deref().unwrap_or(""),
                s.url.as_deref().unwrap_or("")
            );
        }
    }
    if !events.is_empty() {
        println!("  {}", resets::ATTRIBUTION);
    }
    for w in warnings {
        println!("  warning: {w}");
    }
}

fn print_decision(d: &Decision, tz: Tz) {
    println!(
        "\nTonight's plan — {}",
        if d.should_run { "RUN" } else { "DO NOT RUN" }
    );
    println!(
        "  scenario     : {} ({})",
        d.scenario.key(),
        d.scenario.label()
    );
    println!("  reason       : {}", d.reason_code);
    if let Some(t) = d.planned_start {
        println!("  planned start: {}", timeutil::fmt_local_full(t, tz));
    }
    if let Some(t) = d.planned_end {
        println!("  planned stop : {}", timeutil::fmt_local_full(t, tz));
    }
    println!(
        "  weekly reserve: {:.0}%  ·  weekly left: {}  ·  5h left: {}",
        d.weekly_reserve_percent,
        d.weekly_remaining
            .map(|x| format!("{x:.1}%"))
            .unwrap_or_else(|| "—".into()),
        d.short_remaining
            .map(|x| format!("{x:.1}%"))
            .unwrap_or_else(|| "—".into())
    );
    println!(
        "  next weekly reset: {}",
        d.next_weekly_reset
            .map(|t| timeutil::fmt_local(t, tz))
            .unwrap_or_else(|| "—".into())
    );
    println!(
        "  next 5h reset    : {}",
        d.next_short_reset
            .map(|t| timeutil::fmt_local(t, tz))
            .unwrap_or_else(|| "—".into())
    );
    println!(
        "  night window     : {} → {}",
        timeutil::fmt_local(d.window_start, tz),
        timeutil::fmt_local(d.window_end, tz)
    );
    println!("\n  Why:");
    for line in &d.explanation {
        println!("   • {line}");
    }
    if !d.stop_conditions.is_empty() {
        println!("\n  Planned stop conditions:");
        for c in &d.stop_conditions {
            println!(
                "   • {:<22} {} — {}",
                c.kind,
                c.at.map(|t| timeutil::fmt_local(t, tz))
                    .unwrap_or_else(|| "—".into()),
                c.description
            );
        }
    }
    for w in &d.warnings {
        println!("  warning: {w}");
    }
}

fn print_tasks(tasks: &[Task], tz: Tz) {
    if tasks.is_empty() {
        println!("No tasks. Add one with: nightshift add \"Fix the docs\" --priority P1");
        return;
    }
    println!(
        "{:<10} {:<9} {:<9} {:<3} {:<40} {:<13} {:<6}",
        "ID", "STATUS", "PRIORITY", "RUN", "TITLE", "UPDATED", "ATT"
    );
    for t in tasks {
        let title: String = if t.title.chars().count() > 38 {
            format!("{}…", t.title.chars().take(37).collect::<String>())
        } else {
            t.title.clone()
        };
        println!(
            "{:<10} {:<9} {:<9} P{:<2} {:<40} {:<13} {:<6}",
            t.id,
            t.status,
            if t.status == "running" {
                t.run_id.as_deref().unwrap_or("")
            } else {
                ""
            },
            t.priority,
            title,
            timeutil::fmt_local(t.updated_at, tz),
            t.attempts
        );
    }
}

fn parse_priority(s: &str) -> Result<i64> {
    let cleaned = s.trim().trim_start_matches(['p', 'P']);
    let n: i64 = cleaned
        .parse()
        .with_context(|| format!("priority must look like P0, P1, P2 or P3 (got `{s}`)"))?;
    if !(0..=3).contains(&n) {
        anyhow::bail!("priority must be between P0 and P3 (got `{s}`)");
    }
    Ok(n)
}

fn list_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut files: Vec<_> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    files
}

fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

async fn build_state(
    cfg: &Config,
    store: &Store,
    now: chrono::DateTime<chrono::Utc>,
    cli: &Cli,
) -> (
    quota::QuotaFetch,
    resets::ResetFeed,
    Decision,
    Vec<Task>,
    Vec<(String, usize)>,
) {
    let qf = quota::fetch_quota(cfg, now, cli.quota_file.as_deref()).await;
    if let Some(s) = &qf.snapshot {
        let _ = quota::save_quota_cache(store, s);
    }
    let feed = resets::load_reset_feed(cfg, store, now, cli.resets_file.as_deref(), false).await;
    let (tasks, pending, counts) = match TaskDb::open(&store.db_path()) {
        Ok(db) => (
            db.list().unwrap_or_default(),
            db.pending_count().unwrap_or(0),
            db.counts().unwrap_or_default(),
        ),
        Err(_) => (vec![], 0, vec![]),
    };
    let activity = if cli.assume_idle {
        ActivitySnapshot::quiet()
    } else {
        activity::detect(&[], &[])
    };
    let decision = scheduler::decide(
        cfg,
        now,
        &SchedulerInput {
            quota: qf.snapshot.as_ref(),
            events: &feed.events,
            pending_tasks: pending,
            user_active: activity.user_active,
            other_codex_running: activity.other_codex_running,
        },
    );
    (qf, feed, decision, tasks, counts)
}

async fn run_command(cli: &Cli) -> Result<()> {
    let (mut cfg, config_path) = load_config(cli)?;
    let store = store_of(&cfg);
    let clock = make_clock(&cfg, &cli.now)?;
    let tz = tz_of(&cfg);

    match &cli.cmd {
        Cmd::Init { force } => {
            store.ensure()?;
            let mut created = Vec::new();
            if !config_path.exists() || *force {
                if let Some(parent) = config_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&config_path, Config::init_toml())?;
                created.push(format!("config   {}", config_path.display()));
            } else {
                println!(
                    "• config already exists (use --force to overwrite): {}",
                    config_path.display()
                );
            }
            let todo_path = std::path::Path::new(&cfg.tasks.file);
            if !todo_path.exists() {
                std::fs::write(
                    todo_path,
                    "# Codex NightShift — TODO\n\nAdd one task per line using a Markdown checkbox, for example:\n\n    `- [ ] P1 Improve the README quick start`\n\nPriorities: P0 (highest) to P3 (lowest). Only lines that start with `- [ ]`\nare imported. You can also run `nightshift add \"…\"`.\n",
                )?;
                created.push(format!("todo     {}", todo_path.display()));
            }
            created.push(format!("state    {}", cfg.state_dir().display()));
            println!("Codex NightShift {} initialized.", nightshift::VERSION);
            for c in &created {
                println!("  ✓ {c}");
            }
            println!("\nNext steps:");
            println!("  nightshift doctor     # verify production and reset sources");
            println!("  nightshift status     # see quota and tonight's decision");
            println!("  nightshift plan       # read the complete plan");
            println!("  nightshift run --dry-run");
            println!("  nightshift daemon start");
            Ok(())
        }
        Cmd::Status => {
            store.ensure()?;
            let now = clock.now();
            let (qf, feed, decision, _tasks, counts) = build_state(&cfg, &store, now, cli).await;
            let pid = store.daemon_pid();
            if cli.json {
                let counts_map: serde_json::Map<String, Value> =
                    counts.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                let out = json!({
                    "now": now, "version": nightshift::VERSION,
                    "quota": qf.snapshot, "quota_error": qf.error, "quota_source": qf.source,
                    "decision": decision, "events": feed.events,
                    "feed_origin": feed.origin, "feed_warnings": feed.warnings,
                    "daemon": {"alive": pid.is_some(), "pid": pid},
                    "run_lock": store.current_run_lock(),
                    "stop_request": store.stop_request(),
                    "task_counts": counts_map,
                    "attribution": resets::ATTRIBUTION,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            println!(
                "Codex NightShift {} — {}",
                nightshift::VERSION,
                timeutil::fmt_local_full(now, tz)
            );
            println!(
                "config: {} · state: {}",
                config_path.display(),
                cfg.state_dir().display()
            );
            match (&qf.snapshot, &qf.error) {
                (Some(q), _) => print_quota(q, now, tz, &cfg),
                (None, e) => println!(
                    "Quota unavailable: {}",
                    e.as_deref().unwrap_or("unknown error")
                ),
            }
            for w in &qf.warnings {
                println!("  warning: {w}");
            }
            print_events(&feed.events, tz, &feed.warnings, &feed.origin);
            print_decision(&decision, tz);
            let lock = store.current_run_lock();
            println!(
                "\nDaemon: {}",
                match (pid, &lock) {
                    (Some(p), Some(l)) => format!("running (pid {p}); active run {}", l.run_id),
                    (Some(p), None) => format!("running (pid {p}); no active run"),
                    (None, Some(l)) => format!(
                        "not running; but run lock held by pid {} ({})",
                        l.pid, l.run_id
                    ),
                    (None, None) => "not running".into(),
                }
            );
            if let Some(s) = store.stop_request() {
                println!(
                    "⚠ Stop requested at {}: {}",
                    timeutil::fmt_local(s.requested_at, tz),
                    s.reason.as_deref().unwrap_or("")
                );
            }
            if !counts.is_empty() {
                let c: Vec<String> = counts.iter().map(|(k, v)| format!("{k}={v}")).collect();
                println!("Tasks: {}", c.join(", "));
            }
            Ok(())
        }
        Cmd::Doctor => {
            store.ensure()?;
            let now = clock.now();
            let mut bad = 0usize;
            let mut warn = 0usize;
            let mut check = |ok: bool, line: String, critical: bool| {
                if ok {
                    println!("  ✓ {line}");
                } else {
                    println!("  ✗ {line}");
                    if critical {
                        bad += 1
                    } else {
                        warn += 1
                    }
                }
            };
            println!("Codex NightShift doctor");
            check(
                config_path.exists(),
                format!(
                    "config file {} ({})",
                    if config_path.exists() {
                        "found"
                    } else {
                        "missing — defaults in use; run nightshift init"
                    },
                    config_path.display()
                ),
                false,
            );
            check(
                cfg.validate().is_ok(),
                "configuration is valid".into(),
                true,
            );
            check(
                cfg.state_dir().exists(),
                format!("state directory {}", cfg.state_dir().display()),
                true,
            );
            let probe = cfg.state_dir().join(".doctor-write-test");
            let writable = std::fs::write(&probe, b"ok").is_ok();
            let _ = std::fs::remove_file(&probe);
            check(writable, "state directory is writable".into(), true);
            match TaskDb::open(&store.db_path()) {
                Ok(db) => check(
                    true,
                    format!(
                        "task database opens ({} tasks)",
                        db.list().map(|t| t.len()).unwrap_or(0)
                    ),
                    true,
                ),
                Err(e) => check(false, format!("task database: {e}"), true),
            }
            match std::process::Command::new("git").arg("--version").output() {
                Ok(o) if o.status.success() => check(
                    true,
                    format!(
                        "git is available: {}",
                        String::from_utf8_lossy(&o.stdout).trim()
                    ),
                    true,
                ),
                _ => check(false, "git is not available on PATH".into(), true),
            }
            check(
                quota::which_program(&cfg.executors.codex.bin).is_some(),
                format!(
                    "Codex CLI `{}` {} (app-server + executor)",
                    cfg.executors.codex.bin,
                    if quota::which_program(&cfg.executors.codex.bin).is_some() {
                        "found"
                    } else {
                        "not found on PATH"
                    }
                ),
                false,
            );
            check(
                quota::which_program(&cfg.executors.sleepytoken.bin).is_some(),
                format!(
                    "SleepyToken `{}` {} (optional executor)",
                    cfg.executors.sleepytoken.bin,
                    if quota::which_program(&cfg.executors.sleepytoken.bin).is_some() {
                        "found"
                    } else {
                        "not found (optional)"
                    }
                ),
                false,
            );

            let qf = quota::fetch_quota(&cfg, now, cli.quota_file.as_deref()).await;
            match &qf.snapshot {
                Some(q) => {
                    let stale = q.is_stale(now, cfg.quota.max_age_minutes);
                    check(
                        !stale,
                        format!(
                            "quota source `{}` (plan {}, {} windows, age {}s{})",
                            q.source,
                            q.plan_type.as_deref().unwrap_or("unknown"),
                            q.windows.len(),
                            q.age_seconds(now),
                            if stale { ", STALE" } else { "" }
                        ),
                        true,
                    );
                }
                None => check(
                    false,
                    format!(
                        "quota unavailable: {}",
                        qf.error.as_deref().unwrap_or("no source")
                    ),
                    true,
                ),
            }
            for w in &qf.warnings {
                println!("    · {w}");
            }
            let feed =
                resets::load_reset_feed(&cfg, &store, now, cli.resets_file.as_deref(), false).await;
            check(
                feed.warnings.is_empty(),
                format!(
                    "reset feed `{}` ({} events, generated {})",
                    feed.origin,
                    feed.events.len(),
                    feed.generated_at
                        .map(|t| timeutil::fmt_local(t, tz))
                        .unwrap_or_else(|| "—".into())
                ),
                false,
            );
            for w in &feed.warnings {
                println!("    · {w}");
            }
            let pid = store.daemon_pid();
            println!(
                "  · daemon: {}",
                pid.map(|p| format!("running (pid {p})"))
                    .unwrap_or_else(|| "not running".into())
            );
            println!("\n{} critical problem(s), {} warning(s).", bad, warn);
            if bad > 0 {
                anyhow::bail!("nightshift doctor found {bad} critical problem(s)");
            }
            Ok(())
        }
        Cmd::Monitor { watch } => {
            store.ensure()?;
            loop {
                let now = clock.now();
                let qf = quota::fetch_quota(&cfg, now, cli.quota_file.as_deref()).await;
                let feed =
                    resets::load_reset_feed(&cfg, &store, now, cli.resets_file.as_deref(), false)
                        .await;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "now": now, "quota": qf.snapshot, "quota_error": qf.error, "quota_source": qf.source,
                            "events": feed.events, "feed_origin": feed.origin, "feed_warnings": feed.warnings,
                            "attribution": resets::ATTRIBUTION,
                        }))?
                    );
                } else {
                    println!("\n=== {} ===", timeutil::fmt_local_full(now, tz));
                    match &qf.snapshot {
                        Some(q) => print_quota(q, now, tz, &cfg),
                        None => println!(
                            "Quota unavailable: {}",
                            qf.error.as_deref().unwrap_or("unknown error")
                        ),
                    }
                    print_events(&feed.events, tz, &feed.warnings, &feed.origin);
                    let next_poll = resets::poll_minutes(&cfg, &feed.events, now);
                    println!("\nNext reset check: {next_poll} min (accelerated to {} min when a timed reset is near)", cfg.resets.near_term_poll_minutes);
                }
                match watch {
                    Some(secs) if *secs > 0 => {
                        tokio::time::sleep(std::time::Duration::from_secs(*secs)).await
                    }
                    _ => break,
                }
            }
            Ok(())
        }
        Cmd::Plan => {
            store.ensure()?;
            let now = clock.now();
            let (qf, feed, decision, tasks, _counts) = build_state(&cfg, &store, now, cli).await;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "now": now, "decision": decision,
                        "quota": qf.snapshot, "quota_error": qf.error,
                        "events": feed.events, "feed_origin": feed.origin,
                        "tasks": tasks,
                        "attribution": resets::ATTRIBUTION,
                    }))?
                );
                return Ok(());
            }
            println!(
                "Codex NightShift plan — {}",
                timeutil::fmt_local_full(now, tz)
            );
            match &qf.snapshot {
                Some(q) => print_quota(q, now, tz, &cfg),
                None => println!(
                    "Quota unavailable: {}",
                    qf.error.as_deref().unwrap_or("unknown error")
                ),
            }
            print_decision(&decision, tz);
            if !feed.events.is_empty() {
                println!("\n{}", resets::ATTRIBUTION);
            }
            let eligible = TaskDb::open(&store.db_path())
                .and_then(|db| db.eligible())
                .unwrap_or_default();
            println!(
                "\nEligible tasks ({}) — shown in queue order:",
                eligible.len()
            );
            for t in eligible.iter().take(20) {
                println!(
                    "  {} P{} {} (max {} min)",
                    t.id, t.priority, t.title, t.max_minutes
                );
            }
            if decision.should_run {
                println!("\nThis is a plan only. Run `nightshift run` to execute it (or `nightshift run --dry-run` to preview).");
            }
            Ok(())
        }
        Cmd::Run { dry_run, executor } => {
            store.ensure()?;
            let opts = RunOptions {
                dry_run: *dry_run,
                executor: executor.clone(),
                quota_file: cli.quota_file.clone(),
                resets_file: cli.resets_file.clone(),
                activity_override: if cli.assume_idle {
                    Some(ActivitySnapshot::quiet())
                } else {
                    None
                },
            };
            let res = runner::run(&cfg, &store, &clock, &opts).await?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "record": res.record, "report_path": res.report_path.display().to_string(),
                    }))?
                );
            } else {
                println!("{}", res.report_markdown);
                println!("\nReport saved to {}", res.report_path.display());
            }
            Ok(())
        }
        Cmd::Stop { reason } => {
            store.ensure()?;
            let now = clock.now();
            let req = store.request_stop(now, reason.as_deref())?;
            println!(
                "🛑 Stop requested at {} ({}).",
                timeutil::fmt_local(req.requested_at, tz),
                req.reason.as_deref().unwrap_or("no reason")
            );
            println!("A running session checks the STOP file at least every second and stops at its next guard check.");
            println!("Unfinished tasks stay queued. Clear with `nightshift run` after the stop request is consumed.");
            Ok(())
        }
        Cmd::Tasks => {
            store.ensure()?;
            let db = TaskDb::open(&store.db_path())?;
            let tasks = db.list()?;
            let counts = db.counts()?;
            if cli.json {
                let cm: serde_json::Map<String, Value> =
                    counts.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({"tasks": tasks, "counts": cm}))?
                );
            } else {
                print_tasks(&tasks, tz);
                if !counts.is_empty() {
                    let c: Vec<String> = counts.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    println!("\n{}", c.join(", "));
                }
            }
            Ok(())
        }
        Cmd::Add {
            title,
            description,
            priority,
            repo,
            max_minutes,
            depends_on,
        } => {
            store.ensure()?;
            let now = clock.now();
            let db = TaskDb::open(&store.db_path())?;
            let prio = parse_priority(priority)?;
            let mut new = NewTask::new(title);
            new.priority = prio;
            new.description = description.clone().unwrap_or_default();
            if let Some(r) = repo {
                new.repo = Some(config::expand_path(r).display().to_string());
            }
            if let Some(m) = max_minutes {
                if *m <= 0 {
                    anyhow::bail!("--max-minutes must be positive");
                }
                new.max_minutes = *m;
            }
            new.depends_on = depends_on.clone();
            let task = db.add(&new, now)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&task)?);
            } else {
                println!("✓ Added {} [P{}]: {}", task.id, task.priority, task.title);
            }
            Ok(())
        }
        Cmd::Report { list, file } => {
            store.ensure()?;
            if *list {
                let files: Vec<_> = list_files(&store.reports_dir())
                    .into_iter()
                    .filter(|p| p.file_name().map(|n| n != "latest.md").unwrap_or(true))
                    .collect();
                if files.is_empty() {
                    println!("No reports yet.");
                } else {
                    for f in files {
                        println!("{}", f.display());
                    }
                }
                return Ok(());
            }
            let text = if let Some(f) = file {
                let p = if std::path::Path::new(f).exists() {
                    PathBuf::from(f)
                } else {
                    store.reports_dir().join(f)
                };
                std::fs::read_to_string(&p)
                    .with_context(|| format!("read report {}", p.display()))?
            } else {
                std::fs::read_to_string(store.latest_report_path())
                    .context("no report yet — run `nightshift run --dry-run` first")?
            };
            println!("{text}");
            Ok(())
        }
        Cmd::Config { cmd: sub } => match sub {
            None | Some(ConfigCmd::Show) => {
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &json!({"path": config_path.display().to_string(), "config": cfg})
                        )?
                    );
                } else {
                    println!("# {}\n{}", config_path.display(), cfg.to_toml()?);
                }
                Ok(())
            }
            Some(ConfigCmd::Path) => {
                println!("{}", config_path.display());
                Ok(())
            }
            Some(ConfigCmd::Init { force }) => {
                if config_path.exists() && !*force {
                    anyhow::bail!(
                        "config exists at {} (use --force to overwrite)",
                        config_path.display()
                    );
                }
                if let Some(p) = config_path.parent() {
                    std::fs::create_dir_all(p)?;
                }
                std::fs::write(&config_path, Config::init_toml())?;
                println!("Wrote {}", config_path.display());
                Ok(())
            }
            Some(ConfigCmd::Validate) => {
                println!("✓ configuration is valid: {}", config_path.display());
                Ok(())
            }
        },
        Cmd::Logs { list, lines, file } => {
            store.ensure()?;
            let mut files: Vec<PathBuf> = list_files(&store.logs_dir())
                .into_iter()
                .filter(|p| p.extension().map(|x| x == "log").unwrap_or(false))
                .collect();
            files.sort_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
            if store.daemon_log().exists() {
                files.push(store.daemon_log());
            }
            if *list {
                if files.is_empty() {
                    println!("No logs yet.");
                } else {
                    for f in &files {
                        println!("{}", f.display());
                    }
                }
                return Ok(());
            }
            let chosen = match file {
                Some(f) => {
                    if PathBuf::from(f).exists() {
                        PathBuf::from(f)
                    } else {
                        files
                            .iter()
                            .find(|p| {
                                p.file_name()
                                    .map(|n| n.to_string_lossy() == f.as_str())
                                    .unwrap_or(false)
                            })
                            .cloned()
                            .with_context(|| format!("log not found: {f}"))?
                    }
                }
                None => files.last().cloned().context("no logs yet")?,
            };
            let text = std::fs::read_to_string(&chosen)?;
            println!("# {} (last {} lines)", chosen.display(), lines);
            println!("{}", tail_lines(&text, *lines));
            Ok(())
        }
        Cmd::Daemon { cmd } => match cmd {
            DaemonCmd::Start => {
                store.ensure()?;
                let pid = daemon::start(&cfg, &store, &config_path, cli.state_dir.as_deref())?;
                println!(
                    "🌙 NightShift daemon started (pid {pid}). Log: {}",
                    store.daemon_log().display()
                );
                println!("It wakes at the night window, runs the plan, and writes a morning report. Stop with: nightshift daemon stop");
                Ok(())
            }
            DaemonCmd::Stop => {
                store.ensure()?;
                let stopped = daemon::stop(&store)?;
                println!(
                    "{}",
                    if stopped {
                        "Daemon stopped."
                    } else {
                        "Daemon was not running."
                    }
                );
                Ok(())
            }
            DaemonCmd::Run => {
                store.ensure()?;
                daemon::run_foreground(&cfg, &store, &clock).await
            }
        },
        Cmd::Dashboard { port } => {
            if let Some(p) = port {
                cfg.dashboard.port = *p;
            }
            store.ensure()?;
            web::serve(cfg, store, clock).await
        }
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    match run_command(&cli).await {
        Ok(()) => {}
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    }
}
