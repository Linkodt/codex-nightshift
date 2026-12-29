# Privacy and security

Codex NightShift is a local tool. This document states what it stores, what leaves your machine,
what it will never do automatically, and where its safety boundaries end.

## What data NightShift reads

- **Quota data** from the Codex app-server (`account/rateLimits/read`), Codex session files
  (only the quota/rate-limit fields), SleepyToken `status --json`, or a file you supply.
  Snapshots contain plan type, window used-percent/reset times and an account fingerprint
  (a SHA-256 prefix of the account id — not the token). They do **not** contain auth tokens,
  cookies or session message content.
- **Reset events** from the public GPT Resets API and optional imported JSON.
- **Tasks** you add or put in `TODO.md`, with their repo path/priority/timeout.
- **Repo working tree and git metadata** for tasks, to create an isolated worktree and compute
  diff statistics.

NightShift does not upload credentials, cookies, tokens, or local session content. It has no
telemetry and no analytics endpoint.

## Network calls

| Destination | When | Data sent |
|---|---|---|
| `https://gpt-resets.com/api/v1/status` (configurable, can be disabled) | `doctor`, `status`, `plan`, `monitor`, daemon heartbeat, guard refresh | Nothing but the HTTP request; public feed |
| Codex CLI's own endpoints | While a Codex task is running | Handled by codex and its logged-in account (not by NightShift) |
| SleepyToken's own calls | Only if you choose the SleepyToken executor | Handled by SleepyToken |

The dashboard listens on `127.0.0.1:8787` by default and serves a self-contained page with no
external scripts/CDNs. `dashboard.bind` is restricted to loopback addresses (`127.0.0.1` or `::1`);
config validation rejects any other value because the dashboard exposes quota, task, report and
stop endpoints without authentication (they are designed for localhost).

`reset data` attribution required by the GPT Resets CC BY 4.0 license is included in CLI
`--json` output, the plan text and the dashboard:
`Data from GPT Resets (CC BY 4.0) — https://gpt-resets.com/`.

## Local data

Everything under the state directory (`~/.nightshift` / `$NIGHTSHIFT_HOME`): tasks DB, reports,
session JSON, executor logs, progress snapshots, worktrees, caches, lock/stop files.
Reports and logs may contain task titles/prompts, agent output, diff summaries and paths —
protect the state directory like you protect your repos. Nothing is encrypted at rest.

## What NightShift never does automatically

- redeem reset cards, buy credits, switch accounts, or use an API key/paid credits;
- push branches, merge, open PRs, publish or deploy;
- delete the user's original working tree;
- read unrelated secrets or contact third parties on its own.

These are enforced by construction where possible: the runner makes only local commits and
never runs push/merge; reset-card/credit purchase APIs are not called; the Codex prompt states
the boundary; the Codex executor uses `--sandbox workspace-write` and disables network by
default. The prompt is not the only barrier, but it is also not a guarantee against a
misbehaving model.

## Sandbox and isolation — limits

- **Git worktree per task**: work happens in a separate directory on branch
  `nightshift/<date>/<task-id>`. The user's original checkout is untouched. Tasks without a git
  repo get a scratch repository under the state dir.
- **Codex sandbox**: `codex exec --sandbox workspace-write` with
  `sandbox_workspace_write.network_access=false` by default. This relies on the Codex CLI's own
  sandbox implementation. It is not a hardened VM, and a command inside the task can still read
  files the sandbox permits.
- **No network for the agent** by default (except the Codex CLI's own API traffic — it needs
  that to work). If you set `executors.codex.network_access = true`, you accept the risk.
- The runner stops a child via its process group (SIGTERM then SIGKILL) after a stop condition
  or task timeout.

Recommendations: use a dedicated repo or account for unattended work, avoid store/upload
credentials in the working directory, review the morning report and diff before merging. Do not
treat NightShift as a substitute for a container/VM for untrusted code.

## Public-data limitations

The GPT Resets feed's `forecast` is a probability, not a promise; `active_watch` is a hint based
on public posts; `scheduled_reset` is an announced time, not a guarantee it will happen exactly
then. NightShift treats a missing or unknown quantity as unknown and never fabricates windows.
The quota guard is best-effort: polling intervals and in-flight requests can overshoot a
threshold slightly.

## Reporting a vulnerability

See [../SECURITY.md](../SECURITY.md). Please do not open a public issue with exploit details.
