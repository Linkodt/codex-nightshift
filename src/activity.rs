//! Lightweight "is the user active?" / "is another Codex running?" detectors.
//!
//! Both answers protect the user's own work: NightShift should not compete for
//! quota with an awake user or a Codex process that is already working. If a
//! detector cannot answer, we fail closed and treat it as busy.

use std::process::Command;

/// An idle time below this many seconds counts as "the user is active".
pub const IDLE_ACTIVE_THRESHOLD_SECONDS: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActivitySnapshot {
    pub user_active: bool,
    pub other_codex_running: bool,
}

impl ActivitySnapshot {
    /// For tests and fully deterministic fixture runs: no user, no Codex.
    pub fn quiet() -> Self {
        Self::default()
    }
}

/// Detect activity. An unavailable detector is reported as busy (fail closed).
pub fn detect(exclude_pids: &[u32], exclude_pgids: &[u32]) -> ActivitySnapshot {
    ActivitySnapshot {
        user_active: detect_user_active().unwrap_or(true),
        other_codex_running: detect_other_codex(exclude_pids, exclude_pgids).unwrap_or(true),
    }
}

fn detect_user_active() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("ioreg")
            .args(["-c", "IOHIDSystem", "-r", "-d", "1"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let secs = parse_ioreg_idle_seconds(&text)?;
        Some(secs < IDLE_ACTIVE_THRESHOLD_SECONDS)
    }
    #[cfg(target_os = "linux")]
    {
        // A headless machine has no local user session to compete with.
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return Some(false);
        }
        let out = Command::new("xprintidle").output().ok()?;
        if !out.status.success() {
            return None;
        }
        let ms: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        Some(ms / 1000 < IDLE_ACTIVE_THRESHOLD_SECONDS)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Parse the `"HIDIdleTime" = 11066138306375` line (nanoseconds).
pub fn parse_ioreg_idle_seconds(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.split("HIDIdleTime").nth(1) {
            let value = rest.split('=').nth(1)?.trim().trim_matches('"');
            let ns: u64 = value.parse().ok()?;
            return Some(ns / 1_000_000_000);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn detect_other_codex(exclude_pids: &[u32], exclude_pgids: &[u32]) -> Option<bool> {
    let out = Command::new("ps")
        .args(["-eo", "pid=,pgid=,comm=,args="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some(parse_ps_other_codex(
        &text,
        std::process::id(),
        exclude_pids,
        exclude_pgids,
    ))
}

/// Parse `ps -eo pid=,pgid=,comm=,args=` output for another Codex process.
pub fn parse_ps_other_codex(
    text: &str,
    own_pid: u32,
    exclude_pids: &[u32],
    exclude_pgids: &[u32],
) -> bool {
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(pid), Some(pgid), Some(comm)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        let (Ok(pid), Ok(pgid)) = (pid.parse::<u32>(), pgid.parse::<u32>()) else {
            continue;
        };
        if pid == own_pid || exclude_pids.contains(&pid) || exclude_pgids.contains(&pgid) {
            continue;
        }
        let arg0 = it.next().unwrap_or("");
        let name = arg0.rsplit('/').next().unwrap_or(arg0);
        if comm == "codex" || name == "codex" {
            return true;
        }
    }
    false
}

#[cfg(target_os = "macos")]
fn detect_other_codex(exclude_pids: &[u32], exclude_pgids: &[u32]) -> Option<bool> {
    let procs = macos_processes()?;
    let own = std::process::id();
    for (pid, path) in procs {
        if pid == own || exclude_pids.contains(&pid) {
            continue;
        }
        if !exclude_pgids.is_empty() {
            let pgid = unsafe { libc::getpgid(pid as i32) };
            if pgid > 0 && exclude_pgids.contains(&(pgid as u32)) {
                continue;
            }
        }
        let name = path.rsplit('/').next().unwrap_or(&path);
        if name == "codex" {
            return Some(true);
        }
    }
    Some(false)
}

#[cfg(target_os = "macos")]
mod macos_proc {
    use std::ffi::c_void;

    #[link(name = "proc")]
    extern "C" {
        fn proc_listpids(typ: u32, typeinfo: u32, buffer: *mut c_void, buffersize: i32) -> i32;
        fn proc_pidpath(pid: i32, buffer: *mut c_void, buffersize: u32) -> i32;
    }

    /// (pid, executable path) for every process we are allowed to inspect.
    pub fn list() -> Option<Vec<(u32, String)>> {
        unsafe {
            let n = proc_listpids(1, 0, std::ptr::null_mut(), 0);
            if n <= 0 {
                return None;
            }
            let mut pids = vec![0i32; (n as usize / 4) + 64];
            let n2 = proc_listpids(
                1,
                0,
                pids.as_mut_ptr() as *mut c_void,
                (pids.len() * 4) as i32,
            );
            if n2 <= 0 {
                return None;
            }
            pids.truncate(n2 as usize / 4);
            let mut out = Vec::new();
            for p in pids {
                if p <= 0 {
                    continue;
                }
                let mut buf = [0u8; 4096];
                let len = proc_pidpath(p, buf.as_mut_ptr() as *mut c_void, buf.len() as u32);
                if len > 0 {
                    let path = String::from_utf8_lossy(&buf[..len as usize])
                        .trim_end_matches('\0')
                        .to_string();
                    out.push((p as u32, path));
                }
            }
            Some(out)
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_processes() -> Option<Vec<(u32, String)>> {
    macos_proc::list()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn detect_other_codex(_exclude_pids: &[u32], _exclude_pgids: &[u32]) -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ioreg_idle_nanoseconds() {
        let text = "  | |   \"HIDIdleTime\" = 11066138306375\n  | |   \"HIDIdleTime\" = 42\n";
        assert_eq!(parse_ioreg_idle_seconds(text), Some(11066));
        assert_eq!(parse_ioreg_idle_seconds("nothing here"), None);
        assert_eq!(parse_ioreg_idle_seconds("\"HIDIdleTime\" = gone"), None);
    }

    #[test]
    fn finds_another_codex_but_skips_own_and_excluded_processes() {
        let text = "\
  100  100 bash     -bash
  200  200 codex    /opt/homebrew/bin/codex exec
  300  300 node     node /usr/local/bin/codex
";
        assert!(parse_ps_other_codex(text, 1, &[], &[]));
        assert!(!parse_ps_other_codex(text, 200, &[], &[]));
        assert!(!parse_ps_other_codex(text, 1, &[200], &[]));
        assert!(!parse_ps_other_codex(text, 1, &[], &[200]));
        assert!(!parse_ps_other_codex(
            "1 1 bash -bash\n2 2 node /x/app.js",
            3,
            &[],
            &[]
        ));
    }

    #[test]
    fn quiet_snapshot_allows_everything() {
        let q = ActivitySnapshot::quiet();
        assert!(!q.user_active);
        assert!(!q.other_codex_running);
    }
}
