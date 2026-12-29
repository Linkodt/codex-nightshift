# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project adheres to
[Semantic Versioning](https://semver.org/).

## [0.1.0] — 2026-12-29

First public release: a local, testable scheduling MVP.

### Added

- **Quota sources**: Codex app-server JSON-RPC (`account/rateLimits/read`), Codex session files
  (JSONL rate-limit fields), SleepyToken `status --json`, a snapshot file, and auto-fallback.
- **Reset monitoring**: GPT Resets public status feed (CC BY 4.0, attribution shown), canonical
  reset event model and merging, imported event JSON, near-term polling cadence.
- **Scheduler** (`nightshift plan`): seven documented scenarios, configurable policy table,
  weekly/short reserves, planned stop time, explanations and stop conditions.
- **Quota guard** while running: reserve, reset detection, reset-time shift, used% drop, new
  window, official reset landed, account change, stale/unavailable quota, deadlines,
  user-active / concurrent Codex, user stop.
- **Task management**: SQLite task DB, `nightshift add` / `tasks`, dependencies, priority,
  max minutes, disable/pause/cancel, `TODO.md` import (deduplicated), crash recovery/requeue.
- **Executors**: Codex CLI (`codex exec --json`, sandbox/network config, resume via session id),
  SleepyToken adapter (`--max-tasks 1` pinned prompt); explicit missing-binary errors.
- **Git isolation**: per-task `nightshift/<date>/<task-id>` worktree branch, local auto-commit,
  diff stats, scratch repo for non-git tasks.
- **Morning report**: Markdown report (trigger reason, quota before/after, outcomes, diff stats,
  verification, stop reason, skip reason) plus JSON session record.
- **Daemon**: `daemon start` / `stop`, heartbeat evaluation, pid file, logs.
- **Local dashboard**: embedded HTML/JS via axum on `127.0.0.1:8787` — quota cards, reset
  countdown/timeline, tonight's plan, tasks, report, emergency stop.
- **CLI**: init, status, doctor, monitor, plan, run (incl. `--dry-run`), stop, tasks, add,
  report, config, logs, daemon, dashboard; `--json`, deterministic `--now`, `--quota-file`,
  `--resets-file`, `--config`, `--state-dir`.
- **Docs**: README (EN/ZH), architecture, scheduling policy, configuration reference, testing
  matrix (22 acceptance scenarios), privacy & security, contributing, security, AGENTS.
- **Tests**: 54 tests — 29 unit, 22 scheduler scenario, 3 end-to-end fake-agent — with no real
  quota usage. CI workflow (fmt, clippy, test) and a tag-based release workflow.
- **Examples**: quota snapshot, GPT Resets status sample, empty event list, config example.

### Known limitations

- No task auto-discovery yet (Codex history, GitHub Issues, Obsidian, Apple Reminders).
- Only Codex CLI and SleepyToken executors; Claude Code / Gemini CLI / OpenCode are planned.
- No macOS menu bar app, launchd installer or Homebrew formula yet.
- Windows not validated.
- No live real-account end-to-end test in CI.
