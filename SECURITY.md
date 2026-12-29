# Security policy

Codex NightShift is a local automation tool that can run an AI coding agent on your behalf. It is
designed around conservative defaults: isolated git worktrees, local commits only, a Codex
sandbox, and no automatic spending or publishing.

## Reporting a vulnerability

Please **do not open a public issue** for a vulnerability. Use GitHub's private vulnerability
reporting ("Report a vulnerability" on the Security tab) for this repository, or contact the
maintainer privately. Include:

- affected version / commit,
- a minimal reproduction,
- what the attacker can do and what they need,
- suggested fix if any.

You will get an acknowledgement as soon as possible. This is a hobby/open-source project, so
fixes are best-effort.

## Supported versions

The `main` branch and the latest release are supported.

## Scope

In scope: unsandboxed file deletion, command or network access beyond the documented boundary,
auto-push/merge/publish, auto-spending quota or credits, credential leakage in reports/logs,
dashboard bound to a non-local interface, or a way for a low-trust reset feed to start a run it
should not.

Out of scope: a coding agent being wrong (review its output), the user explicitly enabling
unsafe settings (e.g. network access or bind to 0.0.0.0), quota overshoot caused by polling
latency (documented limitation), vulnerabilities in Codex CLI / SleepyToken / GPT Resets
themselves (report to those projects).

## What we do NOT promise

NightShift is not a hardened security boundary against malicious code you put in a task. Git
worktree isolation and the Codex CLI's `workspace-write` sandbox are useful but not equivalent
to a VM. See [docs/PRIVACY_SECURITY.md](docs/PRIVACY_SECURITY.md).
