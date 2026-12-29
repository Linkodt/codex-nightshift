# Scheduling policy

This document explains how `nightshift plan` reaches a decision and how `nightshift run`
enforces it. The implementation is in [src/scheduler.rs](../src/scheduler.rs),
[src/guard.rs](../src/guard.rs) and [src/runner.rs](../src/runner.rs).

## 1. Build the inputs

- **Clock**: real time, or `--now RFC3339` for tests and dry runs.
- **Quota** (`QuotaSnapshot`): 5-hour window(s), weekly window(s), other limit windows. A window
  is "weekly" when its duration is ≥ 4 days, "short" when ≤ 24 h. If a window's reset time has
  passed, its remaining quota is treated as 100% (the source may not yet have refreshed).
- **Reset events**: normalized from GPT Resets and/or the import file. Only events that
  `covers_plan(plan)` are considered (scope `all`, or matching plans; an unknown plan never gets
  a blanket assumption).
- **Context**: pending task count, whether you appear active, whether another Codex process runs.

The night window is the current one if now is inside it, otherwise tonight's next `start`→`end`
window in the configured timezone. Windows that cross midnight and DST are handled by
`timeutil::upcoming_night`.

## 2. Match scenarios

A scenario matches when its condition holds. Several can match at once.

| Scenario | Match condition |
|---|---|
| `already_reset` | A landed/unannounced reset (not a banked card) covering the plan has `actual_at` in the last `recent_reset_window_hours` (12 h default) — or the quota shows the new cycle |
| `confirmed_reset` | Official `scheduled` event (not banked), covering the plan, with `expected_start` within `[window.start − 1h, window.end + 2h]` and after the recent window start |
| `vague_official_reset` | Official `watch` event (not banked) covering the plan whose `[earliest, expires_at]` overlaps the night window |
| `normal_weekly_reset` | The weekly window's reset time is in `(now, window.end]` |
| `short_window_only` | A short window resets in the window and no weekly reset does |
| `third_party_forecast` | A `forecast` event covering the plan exists |
| `normal_day` | Nothing above matched |

The reported scenario is the highest-priority match:
`already_reset` (70) > `confirmed_reset` (60) > `vague_official_reset` (50) >
`normal_weekly_reset` (40) > `short_window_only` (30) > `third_party_forecast` (20) >
`normal_day` (10). All matches are listed in `matched_scenarios` so you can see what was
considered.

Reserves among matches: when a scenario is enabled, its `weekly_reserve_percent` is used; the
highest reserve among enabled matches wins. Disabled scenarios never cause a run.

## 3. Decide

The decision (`Decision` JSON) contains `should_run`, `scenario`, `reason_code`, `explanation`,
`weekly_reserve_percent`, `weekly_remaining`, `short_remaining`, `planned_start`, `planned_end`,
`stop_conditions`, resets and `warnings`.

Gate order (first match explains the skip):

| `reason_code` | Meaning |
|---|---|
| `quota_unknown` / `no_weekly_window` | No quota snapshot or no weekly window → stay idle |
| `quota_stale` | Snapshot older than `quota.max_age_minutes` → stay idle |
| `policy_disabled` / `recent_reset` | The selected scenario's policy is disabled (recent_reset when it is `already_reset`) |
| `user_active` | You are still using the computer → don't compete |
| `other_codex` | Another Codex process is running → let it work |
| `rate_limited` | Codex reports a rate limit |
| `reserve` | Weekly remaining is at or below the policy reserve |
| `short_reserve` | Short-window remaining is at or below `short_window_reserve_percent` |
| `no_tasks` | Pending tasks below `minimum_pending_tasks` → don't invent tasks to burn quota |
| `window_too_short` | Planned end is not after the start |
| `run` | All gates passed |

`already_reset` always skips (the fresh quota round is protected) — it is a hard protection,
not a policy toggle.

The two activity gates (`user_active`, `other_codex`) are evaluated from local state:
macOS reads the HID idle time (active if idle < 120 s) and scans `libproc` for another `codex`
process; Linux uses `xprintidle` when a display is present and `ps`. If a detector cannot
answer, the run fails closed (treated as busy). The runner excludes its own agent child from the
scan. `--assume-idle` (CLI) or `ActivitySnapshot` (tests) overrides both detectors for
deterministic previews.

### Planned stop time

`planned_end` is the earliest of:

- `window.end` (your wake time);
- `now + max_session_minutes`;
- **every** matched scenario's deadline minus `safety_buffer_minutes` — a confirmed reset time, the weekly reset, and an active official hint's `expires_at`; the earliest one wins even when another scenario was selected;
- quotas and other hard stops, which are evaluated continuously by the guard (below).

If the resulting end is not after the start, the night is skipped (`window_too_short`).

### Stop conditions listed in the plan

`stop_conditions` explains each bound in human-readable form: `wake_time`, `confirmed_reset`,
`weekly_reset`, `reset_deadline` (a hint's expiry), `session_limit`, `quota_reserve`,
`reset_detected`, `user_stop`, `quota_unavailable`. The machine-readable guard codes are listed
in the next section.

## 4. Guard while running

The runner re-reads quota every `quota.poll_seconds` (60 s default), checks the stop file and
the sleep/wake deadline every second, and re-checks the other inputs while a task is running.
A stop is **the first condition that fires**, recorded as `stop_reason`:

| Guard code | Meaning |
|---|---|
| `quota_unavailable` | Quota source failed / returned nothing |
| `quota_stale` | Snapshot older than the max age |
| `snapshot_older_than_start` | The snapshot we planned on predates the session start |
| `reserve_reached` | Weekly remaining ≤ policy reserve |
| `short_reserve_reached` | Short-window remaining ≤ short reserve |
| `reset_detected` | The target weekly reset landed (reset time passed, or a fresh weekly window/cycle appeared) |
| `reset_time_changed` | Weekly `resets_at` moved by more than the tolerance → re-evaluate, don't guess |
| `used_percent_dropped` | Weekly used% fell sharply (new cycle landed early) |
| `new_window_appeared` | A new weekly window/limit appeared |
| `official_reset_landed` | Official feed reports a reset landed after the session started |
| `account_changed` | The account fingerprint changed → stop rather than spend someone else's quota |
| `planned_end` | Reached the planned end (wake time / safety deadline / limit) |
| `reset_deadline` | Official hint window expired |
| `user_stop` | `nightshift stop` or the `STOP` file |
| `user_active` / `concurrent_codex` | You (or another Codex run) became active mid-session |

**A short-window (5-hour) refresh is never a weekly-reset stop.** For the weekly window the
guard compares reset time, used%, window count and cycle identity. A change in weekly
`resets_at` of more than ~60 s, a used% drop of 30 points or more, a new weekly window, or
passing the old reset time all count as the target reset.

On any stop the runner: stops assigning new tasks → sends the executor a stop signal (SIGTERM to
the child process group, then kill) → records progress → marks the task requeued → snapshots the
stop reason → writes the report and session JSON. A crash/restart takes the run lock, recovers
stale `running` tasks back to pending, and will not duplicate an already-completed task.

## 5. Why this is safe by default

- Predictions (forecast), hints without a time, a banked reset card, and short-window refreshes
  never start a session under defaults.
- A confirmed reset has to be official, timed, not banked, cover your plan, and land inside the
  window.
- A reset that already landed makes NightShift protect the new quota instead of spending it.
- No tasks means no run. NightShift does not generate valueless tasks to use up quota.

## 6. Honest limits

Quota is polled, not streamed; another Codex process or a very fast in-flight request can spend
past a threshold between two checks. There is no way to promise zero overshoot. The guard stops
as soon as it observes a boundary, but in-flight requests at the exact boundary may still finish.

Reset sources can be late, incomplete or wrong; the feed's `forecast` is explicitly a
probability, not a commitment. Money/credit features (redeeming reset cards, buying credits) are
never performed automatically. Times from public posts can be vague; NightShift treats a hint as
a hint.
