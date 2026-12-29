# Contributing to Codex NightShift

Thanks for helping! This project loves small, well-tested changes.

## Development setup

```bash
git clone https://github.com/Linkodt/codex-nightshift.git
cd codex-nightshift
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Rust stable is expected. The acceptance list lives in [docs/TESTING.md](docs/TESTING.md); the
scheduling rules are in [docs/SCHEDULING.md](docs/SCHEDULING.md). Read [AGENTS.md](AGENTS.md) for
the invariants that must not regress.

## Ground rules

- **Never spend real quota in tests.** Use `FixedClock`, fixture quota snapshots and fake agents.
  Do not make CI depend on network access or an authenticated Codex install.
- **Never treat a forecast as a promise.** New reset sources must preserve provenance, separate
  confirmed / announced / vague / landed / banked / forecast, and keep the GPT Resets attribution.
- **Keep guards conservative.** If quota is missing, stale or ambiguous, default to stop/skip.
- **Safety defaults stay.** No auto push/merge/PR/publish; no auto redeem/buy/switch-account;
  worktree isolation by default; prompt boundaries are not the only boundary.
- Add or update a test for every scheduling or guard change, and update the docs when the policy
  or config changes.
- Keep the dashboard self-contained (no CDN) and bound to localhost.

## Pull requests

1. Open an issue first for larger changes.
2. Keep the title focused: `scheduler: ...`, `quota: ...`, `docs: ...`.
3. Run the three commands above.
4. Describe what changed, why, and which tests cover it.

## Commit style

Short imperative subjects, optional body. Example: `scheduler: stop when the weekly reset time
shifts`.

## Adding an executor

Implement the `Executor` trait in `src/executor/`, return explicit errors when the binary is
missing, limit external agents to the one pinned task, and add parser tests with sample output.
Update the docs and the default executor list.

## Reporting security issues

See [SECURITY.md](SECURITY.md). Do not file public issues with exploit details.
