# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project adheres to
[Semantic Versioning](https://semver.org/).

## [0.1.1] — 2026-12-29

Maintenance release: fixes for the 20 audit findings. No breaking changes.

### Fixed

- Activity gates (`user_active`, `other_codex_running`) are now wired into `plan`, `run`, the
  dashboard and the daemon; `--assume-idle` keeps previews deterministic.
- Policy reserve is the highest value among all enabled matched policies, and every matched
  scenario contributes its deadline (earliest deadline wins).
- `already_reset` can never run, even when its policy entry is enabled.
- Event merging never promotes an unofficial scheduled event to official, and events covering
  different plans are no longer merged.
- Config validation rejects unknown timezones, non-loopback `dashboard.bind` values and
  out-of-range numeric settings instead of panicking or silently falling back to UTC.
- Run lock is published atomically with an owner token; a guard never removes another run's
  lock. Task claims are conditional updates and crash recovery leaves the current run's tasks
  alone. Guard polling no longer blocks the STOP/deadline loop, and the whole process group is
  cleaned up on stop.
- Task-state writes are checked; the worktree opt-out never auto-commits the user's checkout
  and still reports a diff against the recorded base.
- `--json`/`plan` outputs always carry the GPT Resets attribution, `plan` lists the same
  eligible tasks as its count, IPv6 dashboard URLs are bracketed, event source links accept
  only http(s), and the inert `-v` flag was removed.

### Tests

- 68 tests: 33 unit, 22 scheduler scenarios, 9 audit regressions (`tests/regressions.rs`),
  4 fake-agent e2e (`tests/e2e_fake_agent.rs`).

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
