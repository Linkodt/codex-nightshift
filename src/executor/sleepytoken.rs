//! SleepyToken executor adapter: `sleepytoken run <prompt> --agents codex
//! --max-tasks 1 --run-minutes N --out <dir> --repo <workspace>`.
//!
//! We always pass an explicit prompt and `--max-tasks 1`, and constrain the
//! repo + run minutes, so SleepyToken's own auto-discovery cannot execute more
//! tasks than the one NightShift queued.

use crate::config::Config;
use crate::executor::{ExecRequest, ExecSpec, Executor};
use crate::quota::which_program;

#[derive(Debug, Clone)]
pub struct SleepyTokenExecutor {
    pub bin: String,
    pub extra_args: Vec<String>,
    pub run_minutes: Option<u64>,
}

impl SleepyTokenExecutor {
    pub fn from_config(cfg: &Config) -> Self {
        let c = &cfg.executors.sleepytoken;
        SleepyTokenExecutor {
            bin: c.bin.clone(),
            extra_args: c.extra_args.clone(),
            run_minutes: c.run_minutes,
        }
    }
}

impl Executor for SleepyTokenExecutor {
    fn name(&self) -> &'static str {
        "sleepytoken"
    }

    fn available(&self) -> bool {
        which_program(&self.bin).is_some()
    }

    fn spec(&self, req: &ExecRequest) -> ExecSpec {
        let minutes = self.run_minutes.unwrap_or(req.max_minutes.max(1) as u64);
        let out = req
            .log_path
            .parent()
            .map(|p| p.join(format!("sleepytoken-{}", req.task_id)))
            .unwrap_or_else(|| req.workspace.join(".nightshift-sleepytoken"));
        let mut args: Vec<String> = vec![
            "run".into(),
            req.prompt.clone(),
            "--agents".into(),
            "codex".into(),
            "--max-tasks".into(),
            "1".into(),
            "--run-minutes".into(),
            minutes.to_string(),
            "--out".into(),
            out.display().to_string(),
            "--repo".into(),
            req.workspace.display().to_string(),
        ];
        for a in &self.extra_args {
            args.push(a.clone());
        }
        ExecSpec {
            program: self.bin.clone(),
            args,
            cwd: Some(req.workspace.clone()),
            env: vec![],
        }
    }

    fn session_id_from_line(&self, _line: &str) -> Option<String> {
        None
    }

    fn resume_supported(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn sleepytoken_command_is_constrained() {
        let e = SleepyTokenExecutor::from_config(&Config::default());
        let req = ExecRequest {
            task_id: "task-001".into(),
            title: "t".into(),
            prompt: "fix it".into(),
            workspace: PathBuf::from("/tmp/ws"),
            log_path: PathBuf::from("/tmp/logs/task-001.log"),
            last_message_path: PathBuf::from("/tmp/last.txt"),
            max_minutes: 30,
            resume_session_id: None,
        };
        let s = e.spec(&req);
        let joined = s.args.join(" ");
        assert!(joined.contains("--max-tasks 1"));
        assert!(joined.contains("--agents codex"));
        assert!(joined.contains("--run-minutes 30"));
        assert!(joined.contains("--repo /tmp/ws"));
        assert!(joined.contains("--out /tmp/logs/sleepytoken-task-001"));
        assert_eq!(s.args[1], "fix it");
        assert!(!e.resume_supported());
    }
}
