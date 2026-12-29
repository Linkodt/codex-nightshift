# Architecture

Codex NightShift is a single Rust binary with an embedded local dashboard. It has no server
component, no database server, and no external service of its own.

```
                 ┌────────────────────────────── CLI (clap) ──────────────────────────────┐
                 │ init · status · doctor · monitor · plan · run · stop · tasks · add     │
                 │ report · config · logs · daemon · dashboard                            │
                 └───────────┬──────────────────────────────────┬───────────────────────────┘
                             │                                  │
                 ┌───────────▼──────────┐            ┌─────────▼─────────┐
                 │ scheduler::decide    │            │ axum dashboard    │
                 │ (pure decision)      │            │ 127.0.0.1 only    │
                 └───────────┬──────────┘            └─────────┬─────────┘
                             │                                  │
        ┌────────────────────┼───────────────────┬───────────────┴────────────┐
        ▼                    ▼                   ▼                            ▼
 quota::fetch_quota   resets::load_reset   tasks::TaskDb / todo_md      store::Store (fs)
        │              feed + merge          (SQLite)                  state, lock, cache
        ▼                    ▼
 app_server.rs        gpt-resets API
 session_files.rs     import JSON
 sleepytoken.rs
        │
        ▼
 runner::execute  ── guard::check (each poll / each second)
        │
        ├── worktree::prepare / commit_all / diff_stats
        ├── executor::{codex, sleepytoken}
        └── report::write (Markdown) + sessions/<run>.json
```

## Modules

| Module | Responsibility |
|---|---|
| `clock.rs` | `Clock` trait, `SystemClock`, `FixedClock` for deterministic tests |
| `timeutil.rs` | timezone detection, local-time resolution, DST-safe night windows, duration parsing/formatting |
| `model.rs` | `QuotaWindow`, `QuotaSnapshot`, window classification (`short` / `weekly` / `other`), staleness |
| `config.rs` | TOML config types with defaults, validation, path resolution, `init_toml` template |
| `store.rs` | State directory layout, atomic JSON writes, run lock, `STOP` request, daemon pid, reports cache |
| `quota/` | Quota adapters: Codex app-server JSON-RPC, Codex JSONL session files, SleepyToken, a snapshot file; `fetch_quota` auto-fallback |
| `resets/` | Reset event model, GPT Resets parser, normalization/merge, import format, polling cadence, attribution |
| `scheduler.rs` | Pure `decide()`: scenario matching → policy → gates → reserve → deadlines → `Decision` |
| `guard.rs` | Pure `check()`: continuous quota protection and stop reasons |
| `tasks.rs` | SQLite task store: CRUD, dependency-aware next task, claims, stale-run recovery, TODO import |
| `todo_md.rs` | `TODO.md` checklist parser |
| `worktree.rs` | Per-task git worktree branches, local commit, diff statistics, scratch repos |
| `executor/` | `Executor` trait + Codex CLI and SleepyToken adapters (`--json` event parsing, session ids) |
| `runner.rs` | Orchestrates one night: lock, plan, task loop, guard polling, stop handling, report/session output |
| `report.rs` | Markdown morning report and JSON session record rendering |
| `daemon.rs` | Background loop calling the scheduler and runner, pid file, stop |
| `web.rs` + `web/index.html` | Embedded local dashboard (axum, static HTML/JS, JSON APIs) |
| `main.rs` | clap CLI, human/JSON output, wiring |

## Data flow of one run

1. `main` loads config (`--config` / env / default), builds a `Store` for the state dir (honouring
   `--state-dir`), and builds the clock (`--now` → `FixedClock`).
2. `quota::fetch_quota` returns a `QuotaFetch { snapshot, error, warnings, source }`; it writes
   the latest snapshot to `cache/quota-latest.json`.
3. `resets::load_reset_feed` reads the cached feed, optionally refreshes it (respecting the
   near-term cadence), merges imported events, deduplicates, and returns events + warnings,
   caching them to `cache/reset-events.json`.
4. `tasks::TaskDb` (SQLite) imports `TODO.md` if `auto_import`; `pending` tasks with satisfied
   dependencies can be claimed.
5. `scheduler::decide` produces a `Decision`. Any command can print it (`--json` included).
6. `runner::execute`:
   - acquires `run.lock` (stale locks from dead processes are archived);
   - recovers stale `running` tasks (crash safety);
   - if the decision says no, writes a skip report and returns;
   - for each task: claims it, prepares a worktree, builds the prompt, runs the executor,
     polls the guard, records progress/result, commits locally (if changed), updates the DB;
   - writes `reports/<date>.md` (+ `reports/latest.md`) and `sessions/<run>.json`;
   - releases the lock.

## State directory

Default `~/.nightshift` (or `$NIGHTSHIFT_HOME`, or `--state-dir`):

| Path | Content |
|---|---|
| `config.toml` | Config written by `init` |
| `tasks.sqlite` | Tasks (`tasks` table) |
| `reports/` | `YYYY-MM-DD.md`, `latest.md`, `YYYY-MM-DD-dry-run.md` |
| `sessions/` | JSON record per run (`<run>.json`, stale locks) |
| `logs/` | Per-task executor logs (`<task>.log`) |
| `progress/` | Per-task progress snapshots written while running |
| `worktrees/` | Git worktrees for tasks |
| `cache/` | Quota snapshot and reset event cache |
| `STOP` | Stop request JSON (`requested_at`, `reason`) |
| `run.lock` | Current run lock (pid, run_id, started_at) |
| `daemon.pid`, `daemon.log` | Daemon bookkeeping |

## Concurrency and crash safety

- `Store::acquire_run_lock` uses an exclusive lock file (`pid`, `run_id`, `started_at`). A lock
  from a dead process is archived under `sessions/` and replaced. A live lock prevents a second
  run (e.g. a daemon and a manual `run` at once).
- On startup the runner recovers any task still marked `running` (from its own aborted run) and
  requeues it, avoiding duplicate completion.
- Tasks have attempts and a persisted result; a completed task is never re-run by a later night.
- `STOP` requests are time-stamped; only requests at/after the session start stop the session.
  The runner clears its stop request at a successful session start.
- SQLite writes are short and synchronous; the DB is the source of truth for tasks.

## Task model

`Task { id, title, description, priority, repo, max_minutes, depends_on[], status, created_at,
updated_at, started_at, completed_at, attempts, branch, worktree, result, run_id, source,
source_ref }`

Statuses: `pending`, `scheduled`, `running`, `paused`, `completed`, `failed`, `blocked`,
`cancelled`. `priority` is an integer (P0 = 0). Dependencies must be `completed` before a task is
eligible. `add` creates ids like `task-001`.

`TODO.md` import: lines like `- [ ] P0 Fix the login page`; the title is hashed to a
`source_ref` so re-running import does not duplicate. Completed checkboxes are ignored.

## Executor abstraction

`executor::Executor` is the extension point (`name`, `available`, start/stop). The request
carries the task, the prompt, the workspace, the log path, the session id for resume, and the
timeout. Current adapters:

- **codex** (default): `codex exec --json --sandbox <sandbox> -C <workspace> --skip-git-repo-check
  [-c sandbox_workspace_write.network_access=<bool>] --output-last-message <file> ... <prompt>`;
  the JSONL stream is parsed for `thread.started`/session id; resume uses
  `codex exec … resume <session_id> <prompt>`.
- **sleepytoken**: `sleepytoken run "<prompt>" --agents codex --max-tasks 1 --out <dir> --repo
  <workspace> …`, limiting its auto-discovery to the single pinned prompt.

The prompt includes the task description, the isolated worktree/branch, the safety rules
(no push/merge/PR/publish), and an instruction to report what was verified. Missing executables
produce an explicit error; a missing SleepyToken is not fatal (Codex can still run).

## Reset event model

`ResetEvent { id, title, stage, reset_type, scope, plans, official, confidence, expected_start,
earliest, latest, actual_at, announced_at, expires_at, forecast_claim, sources[], last_updated }`

- `stage`: `scheduled | watch | landed | unannounced | forecast | rumor`
- `reset_type`: `full | partial | banked | unknown`
- `covers_plan`: scope `all` or plan/plans match — unknown plan is not covered by default.
- GPT Resets mapping: `latest_reset` → landed, `unannounced_reset` → unannounced,
  `active_watch` → watch, `scheduled_reset` → scheduled, `forecast` → forecast.
- Events are merged when ids match or the semantic signature matches (same kind/stage family
  with overlapping time), unioning sources. The GPT Resets attribution string is attached to
  every display: `Data from GPT Resets (CC BY 4.0) — https://gpt-resets.com/`.

## Dashboard

`nightshift dashboard` (default `127.0.0.1:8787`, `--port` override) serves one embedded HTML
page and JSON endpoints: `/api/state` (aggregated snapshot), `/api/plan` (raw `Decision`),
`/api/tasks`, `/api/report`, `/api/stop` (POST emergency stop). The page is self-contained (no
CDN), shows quota cards, reset countdown/timeline, tonight's plan, task list, recent report,
and a stop button. Bind host comes from `dashboard.bind`.

## Testing approach

- Pure scheduler / guard / parser tests use fixture snapshots and events with `FixedClock`.
- `tests/scenarios.rs` (22) maps one-to-one to the acceptance scenarios in
  [TESTING.md](TESTING.md).
- `tests/e2e_fake_agent.rs` (3) runs real runner code with a fake shell "codex" and temporary
  git repositories, including user-stop/requeue and task timeout handling.
- No test spends real quota or uses a real account.
