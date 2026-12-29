# Testing and acceptance scenarios

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Tests never spend real quota and never need a real account, Codex install, SleepyToken install or
network. They use:

- `FixedClock` (`--now` equivalent) and fixture `QuotaSnapshot` JSON;
- hand-built reset events in various stages;
- temporary directories, temporary git repositories, and a **fake shell "agent"**
  (`tests/e2e_fake_agent.rs`).

Current suite: **68 tests** = 33 unit tests (parsers, config, store, scheduler decision, guard,
worktree, todo parser, executors, reset merge, report, activity detection, daemon pid guard) +
**22 scenario tests** (`tests/scenarios.rs`) + **9 audit regression tests**
(`tests/regressions.rs`) + **4 end-to-end fake-agent tests** (`tests/e2e_fake_agent.rs`).

The regression tests pin the findings of the v0.1.0 audit: the combined deadlines and reserves,
unconditional `already_reset`, official/unofficial merge ordering and plan coverage, config
validation, run-lock ownership, run-aware crash recovery and the worktree opt-out never
auto-committing the user's checkout. The fourth e2e test checks that the user-activity gate is
wired into the runner (`--assume-idle` / `ActivitySnapshot` override keep tests deterministic).

## The 22 acceptance scenarios

Each scenario is a test named `sNN_…` in [`tests/scenarios.rs`](../tests/scenarios.rs). They test
the real scheduler / guard / resets / executor code paths (not mocks of the decision).

| # | Required scenario | Test | What it asserts |
|---:|---|---|---|
| 01 | Tomorrow is a normal weekly reset | `s01_normal_weekly_reset_tomorrow_runs_with_5_percent_reserve` | runs `normal_weekly_reset`, 5% reserve, ends 30 min before the reset |
| 02 | Official confirmed promo reset tomorrow | `s02_confirmed_official_timed_reset_runs_with_10_percent_reserve` | runs `confirmed_reset`, 10% reserve |
| 03 | Official says reset tomorrow, no time | `s03_official_vague_hint_is_conservative_and_opt_in` | `vague_official_reset` is disabled by default; opt-in runs with 30% reserve and stops at the hint deadline |
| 04 | Promo reset happens 2 h early | `s04_promo_reset_moves_earlier_by_two_hours_guard_stops` | running guard stops with `reset_detected`/early landing, not by waiting for the old time |
| 05 | Promo reset delayed | `s05_promo_reset_delayed_guard_stops` | reset time changed → stop/re-assess (`reset_time_changed`) rather than spending blindly |
| 06 | Third-party forecast only | `s06_third_party_forecast_alone_never_runs` | disabled / never a basis to run |
| 07 | Banked reset card | `s07_banked_reset_cards_are_not_a_scheduled_reset` | a banked `scheduled` event is not `confirmed_reset`; no run by default |
| 08 | Only 5-hour window refresh | `s08_short_window_refresh_alone_is_not_a_weekly_reset` | `short_window_only`, disabled by default; a short refresh never counts as weekly reset |
| 09 | Remaining quota below threshold | `s09_remaining_weekly_quota_below_threshold_does_not_run` | skip `reserve`; guard `reserve_reached` mid-run |
| 10 | User starts using Codex mid-run | `s10_user_starts_using_codex_during_the_run_stops` | guard `user_active` → stop |
| 11 | Network interruption during run | `s11_network_interruption_stops_the_run` | quota fetch failure → `quota_unavailable` stop |
| 12 | Sleep and wake | `s12_sleep_and_wake_stops_at_planned_end_and_reset_drop_is_detected` | stops at `planned_end`; abrupt weekly used% drop → `used_percent_dropped` |
| 13 | Same reset reported by multiple sources | `s13_duplicate_source_reports_merge_into_one_event` | merge/dedupe into one event with multiple sources |
| 14 | Running across midnight | `s14_cross_midnight_window_is_handled` | window spans midnight; no stale-data false positive after 00:00 |
| 15 | All TODOs completed | `s15_all_todos_completed_means_no_run` | `no_tasks`, does not invent work |
| 16 | Agent hangs or exits abnormally | `s16_agent_hanging_or_exiting_abnormally_is_classified` | hanging → timeout classification; non-zero exit → failed/blocked classification |
| 17 | Local quota data stale | `s17_local_quota_data_stale_means_no_run` | skip `quota_stale` |
| 18 | Weekly reset happens during a task | `s18_weekly_reset_during_task_stops_immediately` | `reset_detected`/`official_reset_landed` → stop, requeue, no new task |
| 19 | SleepyToken not installed | `s19_sleepytoken_not_installed_falls_back_to_codex` | missing SleepyToken yields a clear message; Codex fallback still available |
| 20 | Current plan has no 5-hour window | `s20_plan_without_5h_window_can_still_run` | missing short window is not fabricated and does not block a valid weekly-reset night |
| 21 | Promo reset overlaps weekly reset | `s21_promo_reset_overlapping_weekly_reset_prefers_confirmed_and_reserves_10` | confirmed reset wins (priority), reserve 10% |
| 22 | Crash/restart does not duplicate tasks | `s22_crash_restart_does_not_duplicate_running_tasks` | stale lock handled, interrupted `running` task recovered once, requeued, not duplicated |

Additional unit tests cover: quota parsers (Codex app-server camelCase payload, Codex session
snake_case JSONL, SleepyToken status), quota staleness/classification, reset merging, GPT Resets
mapping, config validation and defaults, store lock/stop behavior, TODO.md parsing, worktree
branch naming/commit/diff stats, report rendering, executor JSONL parsing and the task DB.

## End-to-end fake agent tests

`tests/e2e_fake_agent.rs` runs the real runner with a temporary git repository, a temporary state
directory, an injected quota fixture and a bash script as the Codex binary:

1. `e2e_fake_codex_completes_a_task_in_an_isolated_worktree` — the task completes, the branch is
   `nightshift/…`, a local commit exists, files changed > 0, the report and session JSON exist,
   the worktree contains the agent's edit, the task is completed with one attempt.
2. `e2e_user_stop_requeues_the_task_and_stops_the_agent` — a stop request during a slow fake
   agent produces `user_stop`, requeues the task, removes the lock and leaves a `STOP` file.
3. `e2e_hanging_agent_is_killed_at_the_task_timeout` — a clock that advances quickly hits the
   per-task timeout, the agent is killed and the task is recorded as `task_timeout`/failed.

## Manual smoke sequence

```bash
export NIGHTSHIFT_HOME=/tmp/nightshift-smoke
cargo run -- init
cargo run -- --now 2026-12-29T23:30:00+08:00 \
  --quota-file examples/quota-snapshot.sample.json \
  --resets-file examples/reset-events.sample.json plan
cargo run -- --quota-file examples/quota-snapshot.sample.json add "Demo task" --priority P1
cargo run -- --now 2026-12-29T23:30:00+08:00 \
  --quota-file examples/quota-snapshot.sample.json \
  --resets-file examples/reset-events.sample.json run --dry-run
cargo run -- dashboard --port 8787
```

`doctor` performs a live check of the reset feed and the real Codex/SleepyToken installations; it
is not a fixture test.

## Known untested surfaces in v0.1.0

- No live Codex CLI / real account end-to-end run is included in CI (no credentials); the Codex
  executor is covered by parser tests and the fake-agent e2e.
- The live GPT Resets network fetch is covered by parsing tests from a saved sample; CI does not
  depend on external network availability.
- The daemon's real background lifecycle is smoke-tested manually, not in CI.
- Windows is not yet validated.
