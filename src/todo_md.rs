//! Minimal TODO.md parser: `- [ ] P0 Fix the login page`.
//!
//! Supported forms (case-insensitive P priority, optional brackets):
//!   - [ ] P0 title
//!   * [ ] [P1] title
//!   - [ ] title            (defaults to P2)
//!
//! Completed `- [x]` items are ignored.

use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct TodoItem {
    pub title: String,
    pub priority: i64,
    /// Stable content-addressed key, used to dedupe imports.
    pub key: String,
    pub line: usize,
}

fn re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*[-*]\s+\[\s\]\s+(?:\[?(P[0-3])\]?\s+)?(.+?)\s*$").expect("todo regex")
    })
}

pub fn item_key(title: &str) -> String {
    let mut h = Sha256::new();
    h.update(title.trim().to_lowercase().as_bytes());
    format!("todo-{}", &hex::encode(h.finalize())[..12])
}

pub fn parse_todo_md(text: &str) -> Vec<TodoItem> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let Some(caps) = re().captures(line) else {
            continue;
        };
        let title = caps.get(2).map(|m| m.as_str().trim()).unwrap_or("");
        if title.is_empty() {
            continue;
        }
        let priority = caps
            .get(1)
            .and_then(|m| {
                m.as_str()
                    .trim_start_matches(['P', 'p'])
                    .parse::<i64>()
                    .ok()
            })
            .unwrap_or(2)
            .clamp(0, 3);
        out.push(TodoItem {
            title: title.to_string(),
            priority,
            key: item_key(title),
            line: idx + 1,
        });
    }
    out
}

/// A friendly starter TODO.md written by `nightshift init` (never overwritten).
pub fn template() -> &'static str {
    "\
# NightShift TODO

Tasks are plain markdown checkboxes. `nightshift run` picks pending tasks by priority
(P0 first) and never invents tasks to burn quota.

- [ ] P1 Write a short usage example for the nightshift plan command
  Add it to the README quickstart.
- [ ] P2 Add a unit test for the quota reserve boundary

Only tasks you write (or explicitly approve from the candidate pool) will run.
"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_priorities() {
        let items = parse_todo_md(
            "- [ ] P0 Fix login\n- [ ] [P1] Docs\n* [ ] no priority\n- [x] done\nnot a task\n",
        );
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].priority, 0);
        assert_eq!(items[0].title, "Fix login");
        assert_eq!(items[1].priority, 1);
        assert_eq!(items[1].title, "Docs");
        assert_eq!(items[2].priority, 2);
    }

    #[test]
    fn keys_are_stable() {
        assert_eq!(item_key("Fix login"), item_key("  fix login "));
        assert_ne!(item_key("Fix login"), item_key("Fix logout"));
    }
}
