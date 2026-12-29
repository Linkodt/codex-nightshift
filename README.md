<div align="center">
  <img src="docs/assets/banner.svg" alt="Codex NightShift — Turn expiring quota into code." width="100%">

  <h1>Codex NightShift</h1>

  <p><b>Put expiring Codex quota to work while you sleep — and stop before the reset.</b></p>

  <p>
    <a href="https://github.com/Linkodt/codex-nightshift/actions/workflows/ci.yml"><img src="https://github.com/Linkodt/codex-nightshift/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="https://github.com/Linkodt/codex-nightshift/releases/tag/v0.1.0"><img src="https://img.shields.io/github/v/release/Linkodt/codex-nightshift?color=7aa2ff&amp;label=release" alt="Release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-7aa2ff.svg" alt="License: MIT"></a>
    <img src="https://img.shields.io/badge/Rust-2021-f6c453.svg" alt="Rust 2021">
    <a href="#testing"><img src="https://img.shields.io/badge/tests-68%20passing-63e6c5.svg" alt="68 tests passing"></a>
  </p>

  <p>
    <a href="#quick-start">Quick start</a> ·
    <a href="#how-it-works">How it works</a> ·
    <a href="#default-scheduling-policy">Scheduling</a> ·
    <a href="#safety-boundaries">Safety</a> ·
    <a href="#cli">CLI</a> ·
    <a href="#documentation-map">Docs</a> ·
    <a href="README.zh-CN.md">简体中文</a>
  </p>
</div>

---

Most Codex quota expires unused. A weekly window is about to reset with 60% left. A five-hour window
is about to refresh. Occasionally OpenAI hands out a full reset. Meanwhile the TODO list keeps
growing and the computer sleeps all night doing nothing.

**Codex NightShift** is a local-first scheduler that decides whether tonight is worth spending Codex
quota on, runs queued coding tasks in isolated git worktrees, and **stops before the quota resets**
so the next working day starts with a fresh, untouched allowance. In the morning you get a report of
what happened.

> **The point is not “burn tokens all night”.** It is knowing **when** an agent should work,
> **how much** of the quota it may spend, and **when it must stop**.

> **Status · v0.1.0 — early, local-first, CLI + local dashboard.** Tested with simulated quota and
> reset events and a fake agent — see [Testing](#testing). Read the
> [safety model](docs/PRIVACY_SECURITY.md) before pointing it at a real repository.

## What it does

| | Capability | What you get |
|:--:|---|---|
| 📊 | **Local quota** | Reads Codex quota through the app-server JSON-RPC API, session files, SleepyToken or a snapshot file — plan, 5-hour and weekly windows, reset times, rate-limit state. Missing windows stay missing; they are never invented. |
| 🔔 | **Reset intelligence** | Keeps *confirmed timed resets*, *vague official hints*, *third-party forecasts*, *landed* and *unannounced* resets, and *banked reset cards* apart. Reads the GPT Resets feed and accepts your own JSON imports. |
| 🧭 | **A visible policy** | A deterministic scheduler explains whether tonight runs, why, how much weekly quota to reserve, and when it plans to stop. |
| 🛡️ | **Quota guard** | Watches remaining quota, reset-time shifts, sudden used% drops, new windows, account changes and stale data. On a stop: stop assigning → stop the agent → requeue → record the reason. |
| 🌿 | **Isolated execution** | One git worktree and branch per task. Codex CLI by default; SleepyToken adapter optional. Local commits only — never an automatic push, merge or PR. |
| 🌅 | **Morning report** | Trigger reason, quota before/after, duration, per-task outcome, diff stats, test output and stop reason — Markdown plus a JSON session record. |
| 🏠 | **Local by design** | No cloud service, no extra LLM API key, no mandatory Docker, no telemetry. The optional dashboard binds to `127.0.0.1` only. |

<div align="center">
  <img src="docs/assets/dashboard.png" alt="Codex NightShift dashboard showing weekly quota left, tonight's plan, quota windows, reset timeline, the task queue and the latest morning report" width="100%">
  <br>
  <sub><b>Local dashboard.</b> Quota at a glance, tonight’s decision, the reset timeline, the queue and the latest report.</sub>
</div>

## How it works

<p align="center">
  <img src="docs/assets/architecture.svg" alt="Architecture: local quota, reset and task signals feed a deterministic scheduler, then a guarded isolated runner produces the morning report" width="100%">
</p>

Quota (Codex app-server → session files → SleepyToken → snapshot file) and reset signals (GPT Resets
feed or your own JSON import) feed a deterministic scheduler. It applies a policy to the most
specific scenario that matches the coming night window, sets a weekly reserve and computes the
earliest stop deadline. The runner then executes tasks one at a time in isolated worktrees while
the guard watches. The morning report is written even when the plan skips. See
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the module map.

## The night, end to end

<p align="center">
  <img src="docs/assets/night-timeline.svg" alt="Night timeline: guarded work from 23:30 to 04:30, a 30 minute safety buffer, the 05:00 weekly reset with fresh quota protected, and the earliest of the guard triggers stopping the run" width="100%">
</p>

<details>
<summary><b>Guard triggers, in text — the earliest one wins</b></summary>

- your wake time (end of the night window);
- the expected reset time minus the safety buffer (default **30 minutes**);
- weekly quota remaining reaching the reserved threshold;
- a target weekly reset detected early / reset time changed / used% dropped / a new window appeared;
- the maximum session length;
- `nightshift stop` (or the `STOP` file), a stale quota source, an unavailable account;
- you becoming active, or another Codex process starting (a scheduler gate).

</details>

Read the full rules, edge cases and limits in [docs/SCHEDULING.md](docs/SCHEDULING.md). Everything is
configurable in TOML.

## Default scheduling policy

The night window is `23:00–07:30` by default (`timezone = "system"`). The scheduler picks the most
specific scenario that matches the coming night and applies its policy. Defaults:

| Situation for the coming night | Default behaviour | Weekly reserve |
|---|---|---:|
| A new round already landed within the last 12 h | **skip** — protect the fresh quota | 100% |
| Official confirmed reset with a specific time that covers your plan | **run** | 10% |
| Official hint about a reset, time not specific | skip (opt-in) | 30% |
| Ordinary weekly quota reset inside the window | **run** | 5% |
| Only the short rolling window refreshes | skip | 100% |
| Only a third-party probability forecast exists | skip | 100% |
| Ordinary day, no reset expected | skip | 100% |

The defaults are conservative: forecasts never count as promises, a banked reset card is not an
automatic refresh, and an ordinary 5-hour window refresh is never treated as a weekly reset. Full
rules, edge cases and limits: [docs/SCHEDULING.md](docs/SCHEDULING.md).

## Compare with SleepyToken

[SleepyToken](https://github.com/erkamyaman/sleepytoken) is a great prior project: it reads agent
quota, proposes ideas, and runs agents until a time on your leftover quota. Codex NightShift focuses
on the decision in front of that loop:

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

**Requirements:** Rust (stable) and git. Real runs need Codex CLI installed and logged in;
SleepyToken is optional.

**Release binaries** — macOS arm64, macOS Intel and Linux x86_64:

[macOS arm64](https://github.com/Linkodt/codex-nightshift/releases/download/v0.1.0/nightshift-aarch64-apple-darwin.tar.gz) ·
[macOS Intel](https://github.com/Linkodt/codex-nightshift/releases/download/v0.1.0/nightshift-x86_64-apple-darwin.tar.gz) ·
[Linux x86_64](https://github.com/Linkodt/codex-nightshift/releases/download/v0.1.0/nightshift-x86_64-unknown-linux-gnu.tar.gz)

**From source:**

```bash
git clone https://github.com/Linkodt/codex-nightshift.git
cd codex-nightshift
cargo install --path . --locked
```

Or build without installing:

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

That fixture is a normal weekly reset night. With an empty queue the scheduler correctly reports
`no_tasks`; add one task first and the plan becomes RUN (23:30–04:30, 5% weekly reserve, weekly
reset at 05:00, 30 min buffer):

```bash
nightshift --now 2026-12-29T23:30:00+08:00 \
  --quota-file examples/quota-snapshot.sample.json \
  --resets-file examples/reset-events.sample.json add "Try the fixture" --priority P1

nightshift --now 2026-12-29T23:30:00+08:00 \
  --quota-file examples/quota-snapshot.sample.json \
  --resets-file examples/reset-events.sample.json plan
```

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
| `nightshift stop` | Write a stop request and signal the running agent |
| `nightshift tasks` / `nightshift add ...` | List tasks / add one (repo, priority, max-minutes, depends-on) |
| `nightshift report [--list] [--file PATH]` | Latest / older morning reports |
| `nightshift config show\|path\|init\|validate` | Inspect or validate configuration |
| `nightshift logs [--list] [--lines N] [--file PATH]` | View logs |
| `nightshift daemon start\|stop` | Manage the background daemon |
| `nightshift dashboard [--port N]` | Local web dashboard (127.0.0.1 only) |

Global flags: `--config PATH`, `--state-dir PATH`, `--now RFC3339`, `--quota-file PATH`,
`--resets-file PATH`, `--assume-idle`, `--json`.

`--assume-idle` treats the machine as idle with no other Codex running; combine it with `--now`
and fixture files for deterministic previews. Without it, active user input or another Codex
process gates a run.

Every `plan` output answers: quota now, the next possible reset and its source, whether we run
tonight and why, planned start/stop, reserve policy, and the tasks that would run.

## Configuration

`nightshift init` writes `~/.nightshift/config.toml` (or `$NIGHTSHIFT_HOME/config.toml`). Every
field and default is documented in [docs/configuration.md](docs/configuration.md); a commented
sample lives in [examples/config.example.toml](examples/config.example.toml). Key settings:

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

| ✅ Allowed by default | ⛔ Not done automatically |
|---|---|
| Edit files **inside its own isolated git worktree** (branch `nightshift/<date>/<task-id>`) | Push a branch, merge into main, open a PR/MR, publish, deploy, or modify production |
| Run tests, builds and documentation generation during the agent run | Read unrelated sensitive information, message third parties, or reply to issues |
| Make a **local** commit when the task produced changes | Delete your original working tree |
| Use a sandboxed Codex executor with the network off by default | Auto-redeem reset cards, auto-buy credits, switch accounts, or use an API key / paid credits |
| — | Auto-discover and execute tasks you never approved |

The Codex executor runs with `--sandbox workspace-write` and network disabled by default. The
executor adapter also supports SleepyToken (`sleepytoken run … --agents codex --max-tasks 1`), but
Codex CLI is the default. Worktree isolation is a safety boundary, **not a full security sandbox**:
review the [privacy & security document](docs/PRIVACY_SECURITY.md) before using NightShift on a
repository with secrets or sensitive data.

**Honest limitations:** quota polling and an in-flight request can overshoot slightly. NightShift
never promises “absolute zero” quota overshoot. It reads public data and can be wrong if a source
is late or wrong; forecasts are labeled as forecasts. This is v0.1 and the tested surface is the
CLI plus the local dashboard.

## Testing

```bash
cargo test              # 68 tests: 33 unit + 22 scheduler scenarios + 9 audit regressions + 4 fake-agent e2e
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Tests never spend real quota: they use simulated clocks, fixture quota snapshots and reset events,
and a fake shell agent. The 22 scenario tests map to the acceptance list in
[docs/TESTING.md](docs/TESTING.md). `tests/regressions.rs` pins the audit fixes (timing,
locking, merge and worktree safety). See also `tests/scenarios.rs`.

## Roadmap

| Shipped in v0.1.0 | Next |
|---|---|
| Scheduler and quota guard | Task-candidate auto-discovery (Codex history, notes, GitHub Issues, `TODO` / `FIXME`, Obsidian, Apple Reminders) with explicit opt-in |
| Quota sources and reset tracking | More executors: Claude Code, Gemini CLI, OpenCode |
| Task queue, worktrees and local commits | macOS menu bar app, launchd installer, Homebrew tap |
| Codex + SleepyToken executors, daemon, morning report, local dashboard | Richer quota history/trend view, Windows validation |

## Documentation map

| | Document | What it covers |
|:--:|---|---|
| 📐 | [Architecture](docs/ARCHITECTURE.md) | Module map, data flow, storage layout |
| 🕒 | [Scheduling](docs/SCHEDULING.md) | Scenario matching, reserves, guard rules, edge cases |
| 🔒 | [Privacy & security](docs/PRIVACY_SECURITY.md) | Trust boundaries, what leaves the machine, the safety model |
| ⚙️ | [Configuration](docs/configuration.md) | Every field and its default |
| 🧪 | [Testing](docs/TESTING.md) | The 22 acceptance scenarios and how to verify them |
| 🤝 | [Contributing](CONTRIBUTING.md) · [AGENTS.md](AGENTS.md) · [Security](SECURITY.md) | How to contribute, a guide for AI agents, how to report a vulnerability |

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
