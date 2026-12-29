//! Quota acquisition: one snapshot model, four interchangeable sources.
//!
//! Ordering in `auto` mode: Codex app-server → Codex session files →
//! SleepyToken status. A file override exists for deterministic demos/tests.

pub mod app_server;
pub mod session_files;
pub mod sleepytoken;

use crate::config::Config;
use crate::model::QuotaSnapshot;
use crate::store::Store;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct QuotaFetch {
    pub snapshot: Option<QuotaSnapshot>,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub source: String,
}

impl QuotaFetch {
    fn failure(source: &str, error: String, warnings: Vec<String>) -> Self {
        QuotaFetch {
            snapshot: None,
            error: Some(error),
            warnings,
            source: source.to_string(),
        }
    }
}

fn executable(p: &Path) -> bool {
    let Ok(md) = std::fs::metadata(p) else {
        return false;
    };
    if !md.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Is `bin` runnable? Accepts an explicit path or looks it up in `PATH`.
pub fn which_program(bin: &str) -> Option<PathBuf> {
    if bin.trim().is_empty() {
        return None;
    }
    let p = Path::new(bin);
    if bin.contains('/') {
        return executable(p).then(|| p.to_path_buf());
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(bin))
            .find(|c| executable(c))
    })
}

pub fn snapshot_from_file(path: &Path) -> Result<QuotaSnapshot> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read quota file {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse quota snapshot {}", path.display()))
}

pub fn save_quota_cache(store: &Store, snapshot: &QuotaSnapshot) -> Result<()> {
    store.ensure()?;
    crate::store::write_json_pretty(&store.quota_cache(), snapshot)?;
    Ok(())
}

/// Fetch a quota snapshot according to `quota.source`.
pub async fn fetch_quota(
    cfg: &Config,
    now: DateTime<Utc>,
    file_override: Option<&Path>,
) -> QuotaFetch {
    let qc = &cfg.quota;
    let requested = if file_override.is_some() {
        "file"
    } else {
        qc.source.as_str()
    };

    match requested {
        "file" => {
            let path = match file_override
                .map(Path::to_path_buf)
                .or_else(|| qc.file.as_deref().map(crate::config::expand_path))
            {
                Some(p) => p,
                None => {
                    return QuotaFetch::failure(
                        "file",
                        "quota.source=file but quota.file is not set".into(),
                        vec![],
                    )
                }
            };
            match snapshot_from_file(&path) {
                Ok(s) => QuotaFetch {
                    snapshot: Some(s),
                    error: None,
                    warnings: vec![],
                    source: "file".into(),
                },
                Err(e) => QuotaFetch::failure("file", format!("{e:#}"), vec![]),
            }
        }
        "app_server" => match app_server::fetch_app_server(qc, now).await {
            Ok(s) => QuotaFetch {
                snapshot: Some(s),
                error: None,
                warnings: vec![],
                source: "app-server".into(),
            },
            Err(e) => QuotaFetch::failure("app-server", format!("{e:#}"), vec![]),
        },
        "session_files" => match session_files::fetch_session_files(qc, now) {
            Ok(s) => QuotaFetch {
                snapshot: Some(s),
                error: None,
                warnings: vec![],
                source: "session-file".into(),
            },
            Err(e) => QuotaFetch::failure("session-file", format!("{e:#}"), vec![]),
        },
        "sleepytoken" => match sleepytoken::fetch_sleepytoken(qc, now).await {
            Ok(s) => QuotaFetch {
                snapshot: Some(s),
                error: None,
                warnings: vec![],
                source: "sleepytoken".into(),
            },
            Err(e) => QuotaFetch::failure("sleepytoken", format!("{e:#}"), vec![]),
        },
        _ => {
            // auto
            let mut warnings = Vec::new();

            if which_program(&qc.codex_bin).is_none() {
                warnings.push(format!(
                    "quota: `{}` not found on PATH — skipped app-server",
                    qc.codex_bin
                ));
            } else {
                match app_server::fetch_app_server(qc, now).await {
                    Ok(s) => {
                        return QuotaFetch {
                            snapshot: Some(s),
                            error: None,
                            warnings,
                            source: "app-server".into(),
                        }
                    }
                    Err(e) => warnings.push(format!("quota: app-server failed: {e:#}")),
                }
            }

            match session_files::fetch_session_files(qc, now) {
                Ok(s) => {
                    return QuotaFetch {
                        snapshot: Some(s),
                        error: None,
                        warnings,
                        source: "session-file".into(),
                    }
                }
                Err(e) => warnings.push(format!("quota: session files failed: {e:#}")),
            }

            if which_program(&qc.sleepytoken_bin).is_none() {
                warnings.push(format!(
                    "quota: `{}` not found on PATH — skipped sleepytoken",
                    qc.sleepytoken_bin
                ));
            } else {
                match sleepytoken::fetch_sleepytoken(qc, now).await {
                    Ok(s) => {
                        return QuotaFetch {
                            snapshot: Some(s),
                            error: None,
                            warnings,
                            source: "sleepytoken".into(),
                        }
                    }
                    Err(e) => warnings.push(format!("quota: sleepytoken failed: {e:#}")),
                }
            }

            let error = warnings.join("\n");
            QuotaFetch::failure("auto", error, warnings)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[tokio::test]
    async fn file_source_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let snap = QuotaSnapshot::sample(now);
        let p = dir.path().join("quota.json");
        std::fs::write(&p, serde_json::to_string(&snap).unwrap()).unwrap();
        let cfg = Config::default();
        let f = fetch_quota(&cfg, now, Some(&p)).await;
        assert!(f.snapshot.is_some(), "{:?}", f.error);
        assert_eq!(f.snapshot.unwrap().source, snap.source);
    }

    #[tokio::test]
    async fn file_source_missing_is_error() {
        let dir = tempfile::tempdir().unwrap();
        let f = fetch_quota(
            &Config::default(),
            Utc::now(),
            Some(&dir.path().join("nope.json")),
        )
        .await;
        assert!(f.snapshot.is_none());
        assert!(f.error.unwrap().contains("quota file"));
    }
}
