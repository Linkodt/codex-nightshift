# Configuration reference

NightShift reads one TOML file. Resolution order for the config path:

1. `--config PATH`
2. `$NIGHTSHIFT_CONFIG`
3. `$NIGHTSHIFT_HOME/config.toml`
4. `~/.nightshift/config.toml`

The state directory is `state_dir` (below), then `$NIGHTSHIFT_HOME`, then `~/.nightshift`.
`nightshift init` writes a commented default config and creates the state directory.

A commented example lives at [`examples/config.example.toml`](../examples/config.example.toml).
Unknown keys are rejected, so typos fail loudly (`nightshift config validate`).

## Top level

| Key | Default | Meaning |
|---|---|---|
| `version` | `1` | Config schema version; only `1` is accepted |
| `timezone` | `"system"` | IANA timezone (`Asia/Shanghai`) or `system` (detect from the OS) |
| `state_dir` | unset | Override the state directory (`~/.nightshift` / `$NIGHTSHIFT_HOME`) |
| `night` | see below | Night-window boundaries |
| `scheduler` | see below | Policy table and scheduler knobs |
| `quota` | see below | Quota source configuration |
| `resets` | see below | Reset feed / imported events |
| `executors` | see below | Executor adapters |
| `tasks` | see below | TODO file and task defaults |
| `worktree` | see below | Git isolation |
| `report` | see below | Report retention |
| `daemon` | see below | Background daemon cadence |
| `dashboard` | see below | Local dashboard bind address |

## `[night]`

| Key | Default | Meaning |
|---|---|---|
| `start` | `"23:00"` | Local time when the night window opens |
| `end` | `"07:30"` | Local time when the night window closes (may be after midnight) |

The window handles cross-midnight, timezone and DST changes. If the current time is still inside
tonight's window (e.g. 02:00), that window is used; otherwise the next window is planned.

## `[scheduler]`

| Key | Default | Meaning |
|---|---|---|
| `safety_buffer_minutes` | `30` | Stop this long before the expected reset / hint deadline |
| `max_session_minutes` | `480` | Upper bound for one night session |
| `short_window_reserve_percent` | `5.0` | Do not start / stop when the short (5h) window is at or below this |
| `minimum_pending_tasks` | `1` | Skip the night if fewer pending tasks exist |
| `recent_reset_window_hours` | `12.0` | A landed reset newer than this triggers `already_reset` |

### `[scheduler.policies.<scenario>]`

Every scenario has the same two fields:

| Field | Meaning |
|---|---|
| `enabled` | Whether this scenario is allowed to start a session |
| `weekly_reserve_percent` | Required weekly quota remaining; 100 effectively disables it |

Scenario keys and defaults:

| Scenario key | `enabled` | `weekly_reserve_percent` |
|---|---:|---:|
| `normal_weekly_reset` | `true` | `5.0` |
| `confirmed_reset` | `true` | `10.0` |
| `vague_official_reset` | `false` | `30.0` |
| `third_party_forecast` | `false` | `100.0` |
| `normal_day` | `false` | `100.0` |
| `short_window_only` | `false` | `100.0` |
| `already_reset` | `false` | `100.0` |

See [SCHEDULING.md](SCHEDULING.md) for what each scenario means and how several matches are
resolved. `already_reset` always skips when matched, even if enabled.

## `[quota]`

| Key | Default | Meaning |
|---|---|---|
| `source` | `"auto"` | `auto`, `app_server`, `session_files`, `sleepytoken`, or `file` |
| `file` | unset | Path to a `QuotaSnapshot` JSON (required for `source = "file"`) |
| `max_age_minutes` | `15` | Older snapshots are stale → scheduler skips, guard stops |
| `poll_seconds` | `60` | How often the running guard re-reads quota |
| `codex_bin` | `"codex"` | Codex executable for the app-server quota query |
| `sleepytoken_bin` | `"sleepytoken"` | SleepyToken executable |
| `app_server_timeout_seconds` | `25` | Timeout for the app-server request |
| `session_scan_files` | `5` | Newest session files examined |
| `session_max_age_days` | `14` | Session files older than this are ignored |
| `codex_home` | unset | Override `$CODEX_HOME` / `~/.codex` |

`source = "auto"` tries, in order: app-server → session files → SleepyToken. Failures are
reported as warnings; missing windows are never fabricated. `--quota-file PATH` overrides the
source for one command.

`QuotaSnapshot` JSON shape (see [`examples/quota-snapshot.sample.json`](../examples/quota-snapshot.sample.json)):

```json
{
  "captured_at": "2026-12-29T15:30:00Z",
  "source": "fixture",
  "plan_type": "plus",
  "account_fingerprint": "acct-demo-01",
  "primary_limit_id": "codex",
  "windows": [
    { "limit_id": "codex", "slot": "primary", "kind": "short", "used_percent": 10.0,
      "window_minutes": 300, "resets_at": "2026-12-30T00:30:00Z" },
    { "limit_id": "codex", "slot": "secondary", "kind": "weekly", "used_percent": 74.0,
      "window_minutes": 10080, "resets_at": "2026-12-29T21:00:00Z" }
  ],
  "rate_limit_reached": false,
  "reset_credits_available": null
}
```

`kind` is one of `short`, `weekly`, `other` (or inferred from `window_minutes`).

## `[resets]`

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Fetch the public GPT Resets feed |
| `gptresets_url` | `https://gpt-resets.com/api/v1/status` | Feed URL |
| `gptresets_file` | unset | Read a saved status JSON instead of the network |
| `import_file` | unset | Extra canonical events file (`{"events":[...]}` or an array) |
| `poll_minutes` | `15` | Normal refresh cadence |
| `near_term_poll_minutes` | `5` | Faster cadence while a specific near-term reset is announced |
| `near_term_horizon_minutes` | `120` | What counts as "near term" |
| `max_age_minutes` | `60` | Feed cache older than this is considered stale |
| `request_timeout_seconds` | `20` | HTTP timeout |

`--resets-file PATH` overrides the feed document for one command. Imported event fields:

`id`, `title`, `stage` (`scheduled | watch | landed | unannounced | forecast | rumor`),
`reset_type` (`full | partial | banked | unknown`), `scope` (default `"all"`), `plans` (array),
`official`, `confidence` (0–1), `expected_start`, `earliest`, `latest`, `actual_at`,
`announced_at`, `expires_at`, `forecast_claim` (0–1), `sources` (array of
`{provider, author, url, text, published_at, official}`), `last_updated`. Timestamps are RFC 3339.

Reset data is from **GPT Resets** and requires attribution under CC BY 4.0. CLI, JSON and
dashboard output include: `Data from GPT Resets (CC BY 4.0) — https://gpt-resets.com/`.

## `[executors]`

`default = "codex"` (or `"sleepytoken"`). `run --executor` and `nightshift plan` respect the
config; `run --executor` overrides for one run.

### `[executors.codex]`

| Key | Default | Meaning |
|---|---|---|
| `bin` | `"codex"` | Codex CLI executable |
| `model` | unset | `--model` override |
| `extra_args` | `[]` | Extra CLI arguments inserted before the prompt |
| `sandbox` | `"workspace-write"` | `--sandbox` value (`read-only` or `workspace-write`) |
| `network_access` | `false` | Passed as `-c sandbox_workspace_write.network_access=false` |
| `json_events` | `true` | Read JSONL events (captures thread/session id for resume) |

### `[executors.sleepytoken]`

| Key | Default | Meaning |
|---|---|---|
| `bin` | `"sleepytoken"` | SleepyToken executable |
| `extra_args` | `[]` | Extra args |
| `run_minutes` | unset | `--run-minutes` value |

NightShift calls SleepyToken with a pinned prompt and `--agents codex --max-tasks 1`, so its
auto-discovery cannot run extra tasks.

## `[tasks]`

| Key | Default | Meaning |
|---|---|---|
| `file` | `"TODO.md"` | Markdown checklist to import (relative to CWD) |
| `auto_import` | `true` | Import on commands that read the task list |
| `default_max_minutes` | `60` | Per-task timeout when not set on the task |

Checklist lines accepted: `- [ ] P0 title`, `- [ ] [P1] title`, `- [ ] title` (P2). Completed
`- [x]` lines are ignored; imported items are de-duplicated by a source hash.

## `[worktree]`

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Use an isolated git worktree per task (recommended) |
| `auto_commit` | `true` | Local commit of the task's changes (never push) |
| `base` | unset | Base ref for the branch |
| `root` | unset | Where worktrees live (default `<state>/worktrees`) |

Tasks without a git repo use a scratch repository under the state directory, so they are still
isolated from your source tree. Branches are named `nightshift/<YYYY-MM-DD>/<task-id>`.

## `[report]`, `[daemon]`, `[dashboard]`

| Key | Default | Meaning |
|---|---|---|
| `report.keep` | `60` | Number of old reports kept |
| `daemon.heartbeat_seconds` | `300` | Daemon evaluation interval |
| `dashboard.bind` | `"127.0.0.1"` | Bind host — loopback only (`127.0.0.1`, `::1`); other values are rejected by config validation |
| `dashboard.port` | `8787` | Dashboard port (`--port` overrides) |

## Environment variables

| Variable | Meaning |
|---|---|
| `NIGHTSHIFT_HOME` | State directory; default config path too |
| `NIGHTSHIFT_CONFIG` | Default config file path |
| `CODEX_HOME` | Codex home for session scanning (`quota.codex_home` overrides) |

## Fixture / deterministic flags

`--now RFC3339` freezes the clock; `--quota-file` and `--resets-file` replace the quota and reset
inputs. `--assume-idle` overrides the user-activity / other-Codex detector, so deterministic previews
do not depend on who is using the computer. They are meant for tests, dry runs and demos. A bad
timezone, a non-loopback `dashboard.bind` or an overflowing duration is rejected by
`nightshift config validate`.
