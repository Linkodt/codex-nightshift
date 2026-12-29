//! Executor adapters. NightShift builds a command spec and supervises the
//! process; anything that can run a prompt in a workspace can be adapted.
//!
//! Phase-1 adapters: Codex CLI (`codex exec`) and SleepyToken (`sleepytoken run`).

pub mod codex;
pub mod sleepytoken;

use crate::config::Config;
use crate::quota::which_program;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ExecRequest {
    pub task_id: String,
    pub title: String,
    pub prompt: String,
    pub workspace: PathBuf,
    pub log_path: PathBuf,
    pub last_message_path: PathBuf,
    pub max_minutes: i64,
    pub resume_session_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExecSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

impl ExecSpec {
    /// A copy-paste-friendly rendering (arguments may contain newlines).
    pub fn display_line(&self) -> String {
        let mut s = self.program.clone();
        for a in &self.args {
            let shown = if a.contains('\n') || a.chars().count() > 400 {
                let one: String = a.chars().take(80).collect();
                format!("{:?}…({} chars)", one, a.chars().count())
            } else if a.contains(' ') {
                format!("{a:?}")
            } else {
                a.clone()
            };
            s.push(' ');
            s.push_str(&shown);
        }
        s
    }
}

/// An executor adapter: describes how to launch the agent and how to read the
/// session id it emits, so a stopped task can be resumed later.
pub trait Executor: Send + Sync {
    fn name(&self) -> &'static str;
    fn available(&self) -> bool;
    fn spec(&self, req: &ExecRequest) -> ExecSpec;
    /// Extract a resumable session/thread id from one line of agent output.
    fn session_id_from_line(&self, line: &str) -> Option<String>;
    fn resume_supported(&self) -> bool {
        true
    }
}

/// Build the prompt handed to the agent.
pub fn build_prompt(
    task_id: &str,
    title: &str,
    description: &str,
    workspace: &std::path::Path,
) -> String {
    format!(
        "You are working autonomously during a Codex NightShift session in an ISOLATED git worktree.\n\
         \n\
         Task ID: {task_id}\n\
         Task: {title}\n\
         \n\
         {description}\n\
         \n\
         Workspace (your current directory): {ws}\n\
         \n\
         Hard rules:\n\
         - Only change files inside this workspace. Do not touch any other repository or the user's original working tree.\n\
         - Never push, merge, create pull requests, publish, deploy, change production, delete unrelated files, or make paid purchases.\n\
         - Run the relevant tests or build for your change.\n\
         - If you cannot finish, write a short progress note to NIGHTSHIFT_PROGRESS.md so the next attempt can resume.\n\
         - Finish with a concise report: what changed, how it was verified, what the user must confirm.\n",
        ws = workspace.display()
    )
}

pub fn resolve(cfg: &Config, requested: Option<&str>) -> Box<dyn Executor> {
    let wanted = requested.unwrap_or(cfg.executors.default.as_str());
    match wanted {
        "sleepytoken" => {
            let e = sleepytoken::SleepyTokenExecutor::from_config(cfg);
            if e.available() {
                return Box::new(e);
            }
            // Graceful fallback to Codex when SleepyToken is not installed.
            Box::new(codex::CodexExecutor::from_config(cfg))
        }
        _ => Box::new(codex::CodexExecutor::from_config(cfg)),
    }
}

pub fn available_names(cfg: &Config) -> Vec<(&'static str, bool)> {
    vec![
        ("codex", which_program(&cfg.executors.codex.bin).is_some()),
        (
            "sleepytoken",
            which_program(&cfg.executors.sleepytoken.bin).is_some(),
        ),
    ]
}
