# AGENTS.md — guide for AI coding agents working on Codex NightShift

This repository is a Rust CLI + embedded local dashboard. Read `README.md` and
`docs/SCHEDULING.md` before changing scheduler or guard logic.

## Commands

```bash
cargo test                          # must stay green: 33 unit + 22 scenario + 9 regression + 4 e2e tests (68)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo build --release
```

Rust toolchain on the maintainer machine: `~/.dsh/im/.cargo/bin`. No network is needed for tests.

## Layout

- `src/scheduler.rs` — `decide()`, pure: scenario match → priority → gates → reserve → deadlines.
- `src/guard.rs` — `check()`, pure: continuous quota protection; returns `GuardVerdict::Stop`.
- `src/resets/mod.rs` — reset event model, GPT Resets parsing, merge, attribution.
- `src/quota/` — app-server / session files / SleepyToken / file snapshot sources.
- `src/runner.rs` — one night: lock → claim → worktree → executor → guard poll → report.
- `src/executor/` — Codex and SleepyToken adapters.
- `src/tasks.rs`, `src/todo_md.rs` — task DB and `TODO.md` import.
- `src/worktree.rs` — isolated branches and local commits.
- `src/store.rs`, `src/config.rs`, `src/model.rs`, `src/timeutil.rs`, `src/clock.rs` — infrastructure.
- `src/web.rs` + `src/web/index.html` — localhost dashboard.
- `tests/scenarios.rs` — the 22 acceptance scenarios; `tests/regressions.rs` — audit regressions;
  `tests/e2e_fake_agent.rs` — fake-agent e2e.
- `docs/` — architecture, scheduling, configuration, testing, privacy/security.

## Invariants — do not regress

1. **Forecasts are never promises.** Only an official, timed, non-banked reset covering the
   user's plan can be a `confirmed_reset`. Vague official hints are opted in only and stop at
   their deadline. Banked reset cards are not automatic refresh.
2. **A short-window (5h) refresh is never a weekly reset.** `short_window_only` is disabled by
   default.
3. **Already-reset protects the new quota** (`already_reset` always skips).
4. **Missing data means stop/skip**, never invent quota windows. Stale snapshot → no run.
5. **The guard stops at the earliest of** deadline, reserve, reset detection/time change,
   used% drop, new window, account change, user stop, user active, concurrent Codex, stale
   quota. Stop → stop assigning → kill child → requeue → record reason.
6. **No automatic spending or publishing**: never redeem reset cards, buy credits, switch
   accounts, push, merge, open PRs, publish, deploy. Only local commits in a worktree.
7. **Attribution**: reset displays must keep `Data from GPT Resets (CC BY 4.0) —
   https://gpt-resets.com/`.
8. **No valueless generated tasks** to burn quota; `minimum_pending_tasks` gates a run.
9. **Tests never use real quota/network** and the dashboard stays self-contained on localhost.
10. **Dashboard API shapes are consumed by `src/web/index.html`**: `/api/plan` is the raw
    `Decision` object; `/api/state` is the aggregate; `/api/tasks` is `{tasks: [...]}`;
    `/api/stop` accepts POST.

## Conventions

- Rust 2021, `anyhow::Result` in app code, small pure functions for the scheduling logic so the
  scenario tests can call them with `FixedClock` + fixtures.
- Use `timeutil`/`clock` for all time handling — do not call `Utc::now()` in logic paths that
  need deterministic tests (runner uses the injected `SharedClock`).
- If you add a config field: give it a serde default, validate it, add it to the docs and to
  `examples/config.example.toml` if relevant.
- New scheduling behaviour → new test in `tests/scenarios.rs` or a unit test plus docs update.
- Keep the 22 scenario test names and their semantic mapping in `docs/TESTING.md` in sync.

## Release

Tag `v*` runs `.github/workflows/release.yml` (builds release binaries for macOS arm64 / Intel
and Linux x86_64 and uploads them to a GitHub Release). CI runs fmt, clippy `-D warnings`, tests
on ubuntu and macOS.
