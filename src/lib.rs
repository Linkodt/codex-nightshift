//! Codex NightShift — let expiring Codex quota become useful code while you sleep.
//!
//! The crate exposes its modules so the scheduler, guard, and parsers can be
//! tested without touching the network, a real Codex installation, or real quota.

pub mod activity;
pub mod clock;
pub mod config;
pub mod daemon;
pub mod executor;
pub mod guard;
pub mod model;
pub mod quota;
pub mod report;
pub mod resets;
pub mod runner;
pub mod scheduler;
pub mod store;
pub mod tasks;
pub mod timeutil;
pub mod todo_md;
pub mod web;
pub mod worktree;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
