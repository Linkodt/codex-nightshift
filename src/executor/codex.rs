//! Codex CLI executor adapter (`codex exec`).

use crate::config::Config;
use crate::executor::{ExecRequest, ExecSpec, Executor};
use crate::quota::which_program;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct CodexExecutor {
    pub bin: String,
    pub model: Option<String>,
    pub extra_args: Vec<String>,
    pub sandbox: String,
    pub network_access: bool,
    pub json_events: bool,
}

impl CodexExecutor {
    pub fn from_config(cfg: &Config) -> Self {
        let c = &cfg.executors.codex;
        CodexExecutor {
            bin: c.bin.clone(),
            model: c.model.clone(),
            extra_args: c.extra_args.clone(),
            sandbox: c.sandbox.clone(),
            network_access: c.network_access,
            json_events: c.json_events,
        }
    }
}

impl Executor for CodexExecutor {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn available(&self) -> bool {
        which_program(&self.bin).is_some()
    }

    fn spec(&self, req: &ExecRequest) -> ExecSpec {
        let mut args: Vec<String> = vec!["exec".into()];
        if self.json_events {
            args.push("--json".into());
        }
        args.push("--sandbox".into());
        args.push(self.sandbox.clone());
        args.push("--cd".into());
        args.push(req.workspace.display().to_string());
        args.push("--skip-git-repo-check".into());
        args.push("--color".into());
        args.push("never".into());
        args.push("--output-last-message".into());
        args.push(req.last_message_path.display().to_string());
        if let Some(m) = &self.model {
            if !m.trim().is_empty() {
                args.push("--model".into());
                args.push(m.clone());
            }
        }
        args.push("-c".into());
        args.push(format!(
            "sandbox_workspace_write.network_access={}",
            self.network_access
        ));
        for a in &self.extra_args {
            args.push(a.clone());
        }

        if let Some(session) = &req.resume_session_id {
            args.push("resume".into());
            args.push("--".into());
            args.push(session.clone());
            args.push(req.prompt.clone());
        } else {
            args.push("--".into());
            args.push(req.prompt.clone());
        }

        ExecSpec {
            program: self.bin.clone(),
            args,
            cwd: Some(req.workspace.clone()),
            env: vec![],
        }
    }

    fn session_id_from_line(&self, line: &str) -> Option<String> {
        session_id_from_json_line(line)
    }
}

/// Parse a resumable thread/session id from one line of `codex exec --json` output.
pub fn session_id_from_json_line(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    find_session_field(&v)
}

fn find_session_field(v: &Value) -> Option<String> {
    const KEYS: [&str; 4] = ["thread_id", "session_id", "conversation_id", "threadId"];
    match v {
        Value::Object(map) => {
            for k in KEYS {
                if let Some(s) = map.get(k).and_then(|x| x.as_str()) {
                    if !s.is_empty() && s != "null" {
                        return Some(s.to_string());
                    }
                }
            }
            map.values().find_map(find_session_field)
        }
        Value::Array(items) => items.iter().find_map(find_session_field),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::path::PathBuf;

    fn req(resume: Option<&str>) -> ExecRequest {
        ExecRequest {
            task_id: "task-001".into(),
            title: "t".into(),
            prompt: "do the thing".into(),
            workspace: PathBuf::from("/tmp/ws"),
            log_path: PathBuf::from("/tmp/log"),
            last_message_path: PathBuf::from("/tmp/last.txt"),
            max_minutes: 30,
            resume_session_id: resume.map(str::to_string),
        }
    }

    #[test]
    fn command_includes_safety_flags() {
        let e = CodexExecutor::from_config(&Config::default());
        let s = e.spec(&req(None));
        let joined = s.args.join(" ");
        assert!(joined.contains("--sandbox workspace-write"), "{joined}");
        assert!(joined.contains("--skip-git-repo-check"));
        assert!(joined.contains("sandbox_workspace_write.network_access=false"));
        assert!(joined.contains("--output-last-message"));
        assert!(joined.contains("exec --json"));
        assert_eq!(s.args.last().unwrap(), "do the thing");
    }

    #[test]
    fn resume_uses_codex_exec_resume() {
        let e = CodexExecutor::from_config(&Config::default());
        let s = e.spec(&req(Some("thread-123")));
        let pos = s.args.iter().position(|a| a == "resume").unwrap();
        assert_eq!(s.args[pos + 1], "--");
        assert_eq!(s.args[pos + 2], "thread-123");
    }

    #[test]
    fn session_id_is_parsed() {
        let e = CodexExecutor::from_config(&Config::default());
        assert_eq!(
            e.session_id_from_line(r#"{"type":"thread.started","thread_id":"01abc"}"#),
            Some("01abc".into())
        );
        assert_eq!(e.session_id_from_line("plain text"), None);
    }
}
