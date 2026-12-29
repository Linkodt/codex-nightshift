<div align="center">
<img src="docs/assets/banner.svg" alt="Codex NightShift banner — Turn expiring quota into code." width="100%">

# Codex NightShift

**Turn expiring Codex quota into useful code while you sleep.**

[English](README.md) · [简体中文](README.zh-CN.md)

[![CI](https://github.com/Linkodt/codex-nightshift/actions/workflows/ci.yml/badge.svg)](https://github.com/Linkodt/codex-nightshift/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-7aa2ff.svg)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-2021 edition-f6c453.svg)

</div>

---

Most Codex users pay for quota they never use. A weekly window is about to reset with 60% left. A
rolling window is about to refresh. Occasionally OpenAI hands out a full reset. Meanwhile the TODO
list keeps growing, and your computer sleeps all night doing nothing.

**Codex NightShift** is a local-first scheduler that decides whether tonight is worth spending
Codex quota on, runs queued coding tasks in isolation, and **stops before the quota resets** so the
next working day starts with a fresh, untouched allowance. In the morning you get a report of what
happened.

> The point is not "burn tokens all night". The point is knowing **when** an agent should work,
> **how much** of the quota it may spend, and **when it must stop**.

> **Status: v0.1.0 — early, local-first, CLI + local dashboard.** It is tested with simulated
> quota/reset events and a fake agent; see [Testing](#testing). Review the safety model before
> pointing it at a real repository.

## What it does

- **Reads Codex quota locally** — via the Codex app-server JSON-RPC API, Codex session files, or
  SleepyToken. Shows plan, 5-hour window, weekly window, reset times and rate-limit state. Missing
  windows are shown as missing, never invented.
- **Understands reset events** — reads the GPT Resets status feed (CC BY 4.0), keeps a normalized
  event store, and keeps *confirmed timed resets*, *vague official hints*, *third-party forecasts*,
  *landed resets* and *banked reset cards* apart. You can also import your own events as JSON.
- **Decides with a visible policy table** — a deterministic scheduler explains *why* it will or
  will not run tonight, how much weekly quota to reserve, and when it plans to stop.
- **Guards the quota while it runs** — the guard checks remaining quota, reset time shifts, sudden
  used-percent drops, new windows, account changes and stale data. When the target reset lands it
  stops assigning tasks, stops the agent, requeues unfinished work and records the reason.
- **Runs queued tasks** — `TODO.md` import plus a local SQLite task database. Each code-changing
  task runs in its own git worktree/branch, and NightShift only makes **local commits**.
- **Writes a morning report** — trigger reason, quota before/after, duration, per-task outcome,
  diff stats, test output and stop reason, in Markdown.
- **Stays local** — no cloud service, no extra LLM API key, no Docker, no telemetry. The optional
  dashboard is bound to `127.0.0.1`.

## How a night works

```text
            ┌─────────────────────────┐
            │ 1. Read quota          │  Codex app-server → session files → SleepyToken → file
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 2. Read reset events   │  GPT Resets feed / your imported events
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 3. Plan the night      │  scenario → enabled policy → reserve → stop time
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 4. Run tasks in order  │  isolated git worktree per task → executor
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 5. Guard every poll    │  quota, reset time, used%, account, deadline, stop file
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 6. Morning report      │  Markdown + JSON session record, also for skips
            └─────────────────────────┘
```

## Default scheduling policy

The scheduler picks the most specific scenario that matches the coming night window (default
`23:00–07:30`, timezone `system`), then applies its policy. Defaults:

| Situation for the coming night | Default behaviour | Weekly reserve |
|---|---|---:|
| A new round already landed within the last 12 h | **skip** — protect the fresh quota | 100% |
| Official confirmed reset with a specific time that covers your plan | run | 10% |
| Official hint about a reset, time not specific | skip (opt-in) | 30% |
| Ordinary weekly quota reset inside the window | run | 5% |
| Only the short rolling window refreshes | skip | 100% |
| Only a third-party probability forecast exists | skip | 100% |
| Ordinary day, no reset expected | skip | 100% |

The plan also carries the stop conditions. NightShift stops at the **earliest** of:

- your wake time (end of the night window);
- expected reset time minus the safety buffer (default **30 min**);
- weekly quota remaining reaching the reserved threshold;
- a target weekly reset detected early / reset time changed / used% dropped / new window appeared;
- the maximum session length;
- `nightshift stop` (or the `STOP` file), a stale quota source, an unavailable account;
- the user becoming active or another Codex process starting (scheduler gate).

Read the full rules, edge cases and limits in [docs/SCHEDULING.md](docs/SCHEDULING.md). Everything
is configurable in TOML. The defaults are conservative: forecasts never count as promises, a banked
reset card is not an automatic refresh, and an ordinary 5-hour window refresh is never treated as a
weekly reset.

## Compare with SleepyToken

[SleepyToken](https://github.com/erkamyaman/sleepytoken) is a great prior project: it reads agent
quota, proposes ideas, and runs agents until a time on your leftover quota. Codex NightShift
focuses on the decision in front of that loop:

| | SleepyToken | Codex NightShift |
|---|---|---|
| Core question | Where can I spend leftover tokens until a time? | Is tonight a night worth spending on? How much? When must it stop? |
| Quota sources | Multi-agent quota via CLI | Codex app-server / session files / SleepyToken / file |
| Reset intelligence | — | Official confirmed / vague hint / forecast / landed / banked cards, attribution preserved |
| Stop logic | Time, reserve, custom stop commands | Earliest of deadline, reset detection, reserve, stale data, account change, duration, user stop |
| Output | Morning report | Morning report + JSON session record + optional local dashboard |
| Isolation | Git worktree option | Git worktree per task and **local commits only** |

They compose: NightShift can read quota from `sleepytoken status --json` and use SleepyToken as an
executor. Direct Codex CLI execution is the default. NightShift does not auto-discover or invent
tasks, and when it calls SleepyToken it pins a single real task and limits it to one task.

## Install

Requirements: Rust (stable), git; Codex CLI installed and logged in for real runs; optional
SleepyToken for its quota source/executor.

```bash
git clone https://github.com/Linkodt/codex-nightshift.git
cd codex-nightshift
cargo install --path . --locked
```

Or build locally without installing:

```bash
cargo build --release
./target/release/nightshift --help
```

## Quick start

```bash
nightshift init                    # config + state dir + sample TODO.md in the current directory

nightshift doctor                  # check tools, quota source, reset feed, state
nightshift plan                    # should we run tonight? why? when would we stop?
nightshift add "Add a test for the billing timeout path" --repo ~/code/my-app --priority P0 --max-minutes 45
nightshift plan
nightshift run --dry-run           # show the plan without starting an agent
nightshift run                     # do the work in an isolated worktree
nightshift report                  # read the latest morning report
```

Run the full scheduler dry-run **with fixtures only** (no real quota, network or agent):

```bash
nightshift --now 2026-12-29T23:30:00+08:00 \
  --quota-file examples/quota-snapshot.sample.json \
  --resets-file examples/reset-events.sample.json plan
```

That fixture is a normal weekly reset night: NightShift plans to run from 23:30 to 04:30, keeping
a 5% weekly reserve (weekly reset is 05:00, buffer 30 min).

Optional bits:

```bash
nightshift daemon start             # background daemon: evaluate + run when a plan says go
nightshift daemon stop
nightshift dashboard                # http://127.0.0.1:8787
nightshift monitor --watch 60       # watch quota/reset state in the terminal
nightshift stop                     # emergency stop; the current agent is terminated and requeued
```

## CLI

| Command | What it does |
|---|---|
| `nightshift init` | Create config, state directory and a starter `TODO.md` |
| `nightshift status` | Current quota, reset events, tonight's decision |
| `nightshift doctor` | Diagnostic checks: tools, quota source, reset feed, state |
| `nightshift monitor [--watch N]` | Print quota + reset state, optionally refresh every N seconds |
| `nightshift plan` | Full explanation of tonight's plan and stop conditions |
| `nightshift run [--dry-run] [--executor codex\|sleepytoken]` | Execute the plan (or only record it) |
| `nightshift stop` | Write a stop request (and signal the running agent) |
| `nightshift tasks` / `nightshift add ...` | List tasks / add one (repo, priority, max-minutes, depends-on) |
| `nightshift report [--list] [--file PATH]` | Latest/older morning reports |
| `nightshift config show\|path\|init\|validate` | Inspect or validate configuration |
| `nightshift logs [--list] [--lines N] [--file PATH]` | View logs |
| `nightshift daemon start\|stop` | Manage the background daemon |
| `nightshift dashboard [--port N]` | Local web dashboard (127.0.0.1 only) |

Global flags: `--config PATH`, `--state-dir PATH`, `--now RFC3339`, `--quota-file PATH`,
`--resets-file PATH`, `--json`, `-v`.

Every `plan` output answers: quota now, next possible reset and its source, whether we run tonight
and why, planned start/stop, reserve policy, and the tasks that would run.

## Configuration

`nightshift init` writes `~/.nightshift/config.toml` (or `$NIGHTSHIFT_HOME/config.toml`). See
[docs/configuration.md](docs/configuration.md) for every field and
[examples/config.example.toml](examples/config.example.toml) for a commented sample. A few keys:

```toml
timezone = "system"                  # or "Asia/Shanghai"

[night]
start = "23:00"
end = "07:30"

[scheduler]
safety_buffer_minutes = 30
max_session_minutes = 480
short_window_reserve_percent = 5.0
minimum_pending_tasks = 1

[scheduler.policies.normal_weekly_reset]
enabled = true
weekly_reserve_percent = 5.0

[scheduler.policies.confirmed_reset]
enabled = true
weekly_reserve_percent = 10.0

[scheduler.policies.vague_official_reset]
enabled = false
weekly_reserve_percent = 30.0

[quota]
source = "auto"                      # auto | app_server | session_files | sleepytoken | file
max_age_minutes = 15
poll_seconds = 60

[executors.codex]
bin = "codex"
sandbox = "workspace-write"
network_access = false
```

State lives under `$NIGHTSHIFT_HOME` (default `~/.nightshift`): `tasks.sqlite`, `reports/`,
`sessions/`, `logs/`, `progress/`, `worktrees/`, `cache/`, `STOP`, `run.lock`, `daemon.pid`.

## Safety boundaries

What a task may do by default:

- edit files **inside its own isolated git worktree** (branch `nightshift/<date>/<task-id>`);
- run tests, builds and documentation generation as part of the agent run;
- make a **local** commit, if the task produced changes.

What it must not do by default (and does not do automatically):

- auto-push a branch, auto-merge into main, open a PR/MR, publish, deploy, or modify production;
- read unrelated sensitive information, message third parties, or reply to issues;
- delete your original working tree;
- auto-redeem reset cards, auto-buy credits, switch accounts, or use an API key/paid credits;
- auto-discover and execute tasks you never approved.

The Codex executor runs with `--sandbox workspace-write` and network disabled by default. The
executor adapter also supports SleepyToken (`sleepytoken run … --agents codex --max-tasks 1`), but
Codex CLI is the default. Worktree isolation is a safety boundary, **not a full security sandbox**:
review the [privacy & security document](docs/PRIVACY_SECURITY.md) before using NightShift on a
repository with secrets or sensitive data.

**Honest limitations:** quota polling and an in-flight request can overshoot slightly. NightShift
never promises "absolute zero" quota overshoot. It reads public data and can be wrong if a source
is late or wrong; forecasts are labeled as forecasts. This is a v0.1 and the tested surface is the
CLI plus the local dashboard.

## Testing

```bash
cargo test              # 54 tests: 29 unit + 22 scheduler scenario + 3 end-to-end fake-agent
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Tests never spend real quota: they use simulated clocks, fixture quota snapshots and reset events,
and a fake shell "agent". The 22 scenario tests map to the acceptance list in
[docs/TESTING.md](docs/TESTING.md). See also `tests/scenarios.rs`.

## Roadmap

v0.1.0 ships the scheduler, quota/reset sources, task queue, worktree isolation, Codex +
SleepyToken executors, daemon, morning reports and local dashboard.

Next (not in this release yet):

- auto-discovery of task candidates (Codex history, Markdown notes, GitHub Issues, code
  `TODO`/`FIXME`, Obsidian, Apple Reminders) with explicit opt-in;
- more executors: Claude Code, Gemini CLI, OpenCode;
- macOS menu bar app and a launchd installer, Homebrew tap;
- richer dashboard quota history/trend view and reset timeline;
- Windows validation.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/SCHEDULING.md](docs/SCHEDULING.md),
[docs/PRIVACY_SECURITY.md](docs/PRIVACY_SECURITY.md), [docs/configuration.md](docs/configuration.md)
and [docs/TESTING.md](docs/TESTING.md).

## Credits

- Reset event data: **Data from [GPT Resets](https://gpt-resets.com/) (CC BY 4.0)**. The
  attribution is shown by the CLI and dashboard whenever reset data is displayed.
- [SleepyToken](https://github.com/erkamyaman/sleepytoken) for showing how an agent can spend
  leftover quota on real work; NightShift uses its `status --json` output and its runner when you
  opt in.
- [OpenAI Codex CLI](https://github.com/openai/codex) for the app-server quota API, the JSONL
  session format, and the non-interactive executor.

## Contributing

Issues and PRs are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and
[AGENTS.md](AGENTS.md); security reports should follow [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE) © 2026 Linkodt
