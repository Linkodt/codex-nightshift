//! A tiny local dashboard (phase 2) served on 127.0.0.1 only.
//!
//! The HTML/JS is embedded in the binary, so `nightshift dashboard` needs no
//! Node.js build step. All data stays on this machine.

use crate::clock::SharedClock;
use crate::config::Config;
use crate::quota;
use crate::resets;
use crate::scheduler;
use crate::store::Store;
use crate::tasks::TaskDb;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

const INDEX: &str = include_str!("web/index.html");

#[derive(Clone)]
struct AppState {
    cfg: Arc<Config>,
    store: Arc<Store>,
    clock: SharedClock,
}

async fn index() -> Html<&'static str> {
    Html(INDEX)
}

fn assemble(
    st: &AppState,
    now: chrono::DateTime<chrono::Utc>,
    quota_fetch: &quota::QuotaFetch,
    feed: &resets::ResetFeed,
    decision: &scheduler::Decision,
    tasks: &[crate::tasks::Task],
) -> Value {
    let pid = st.store.daemon_pid();
    json!({
        "now": now,
        "generated_at": now,
        "quota": quota_fetch.snapshot,
        "quota_error": quota_fetch.error,
        "quota_source": quota_fetch.source,
        "quota_warnings": quota_fetch.warnings,
        "decision": decision,
        "events": feed.events,
        "feed_origin": feed.origin,
        "feed_warnings": feed.warnings,
        "tasks": tasks,
        "daemon": { "alive": pid.is_some(), "pid": pid },
        "run_lock": st.store.current_run_lock(),
        "attribution": resets::ATTRIBUTION,
        "config": { "bind": { "host": &st.cfg.dashboard.bind, "port": st.cfg.dashboard.port } },
        "version": crate::VERSION,
    })
}

async fn api_state(State(st): State<AppState>) -> Json<Value> {
    let now = st.clock.now();
    let quota_fetch = quota::fetch_quota(&st.cfg, now, None).await;
    if let Some(s) = &quota_fetch.snapshot {
        let _ = quota::save_quota_cache(&st.store, s);
    }
    let feed = resets::load_reset_feed(&st.cfg, &st.store, now, None, false).await;

    let (tasks, pending) = match TaskDb::open(&st.store.db_path()) {
        Ok(db) => (
            db.list().unwrap_or_default(),
            db.pending_count().unwrap_or(0),
        ),
        Err(_) => (vec![], 0),
    };

    let act = crate::activity::detect(&[], &[]);
    let decision = scheduler::decide(
        &st.cfg,
        now,
        &scheduler::SchedulerInput {
            quota: quota_fetch.snapshot.as_ref(),
            events: &feed.events,
            pending_tasks: pending,
            user_active: act.user_active,
            other_codex_running: act.other_codex_running,
        },
    );

    Json(assemble(&st, now, &quota_fetch, &feed, &decision, &tasks))
}

async fn api_plan(State(st): State<AppState>) -> Json<Value> {
    let now = st.clock.now();
    let quota_fetch = quota::fetch_quota(&st.cfg, now, None).await;
    let feed = resets::load_reset_feed(&st.cfg, &st.store, now, None, false).await;
    let pending = TaskDb::open(&st.store.db_path())
        .and_then(|d| d.pending_count())
        .unwrap_or(0);
    let act = crate::activity::detect(&[], &[]);
    let decision = scheduler::decide(
        &st.cfg,
        now,
        &scheduler::SchedulerInput {
            quota: quota_fetch.snapshot.as_ref(),
            events: &feed.events,
            pending_tasks: pending,
            user_active: act.user_active,
            other_codex_running: act.other_codex_running,
        },
    );
    Json(json!(decision))
}

async fn api_tasks(State(st): State<AppState>) -> Json<Value> {
    let tasks = TaskDb::open(&st.store.db_path())
        .and_then(|d| d.list())
        .unwrap_or_default();
    Json(json!({ "tasks": tasks }))
}

async fn api_report(State(st): State<AppState>) -> Response {
    match std::fs::read_to_string(st.store.latest_report_path()) {
        Ok(text) => ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response(),
        Err(_) => "(no report yet)".into_response(),
    }
}

#[derive(Deserialize, Default)]
struct StopBody {
    #[serde(default)]
    reason: Option<String>,
}

async fn api_stop(State(st): State<AppState>, body: Option<Json<StopBody>>) -> Response {
    let reason = body
        .as_ref()
        .and_then(|b| b.0.reason.clone())
        .unwrap_or_else(|| "dashboard emergency stop".to_string());
    match st.store.request_stop(st.clock.now(), Some(&reason)) {
        Ok(_) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "reason": reason })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// Serve the dashboard until the process is stopped.
pub async fn serve(cfg: Config, store: Store, clock: SharedClock) -> anyhow::Result<()> {
    store.ensure()?;
    let st = AppState {
        cfg: Arc::new(cfg),
        store: Arc::new(store),
        clock,
    };
    let host = st.cfg.dashboard.bind.clone();
    let port = st.cfg.dashboard.port;
    // IPv6 literals need brackets in a host:port socket address and URL.
    let addr_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let addr = format!("{addr_host}:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!("Codex NightShift dashboard: http://{addr_host}:{port}");
    eprintln!("Local only. Press Ctrl+C to stop.");
    let app = Router::new()
        .route("/", get(index))
        .route("/api/state", get(api_state))
        .route("/api/plan", get(api_plan))
        .route("/api/tasks", get(api_tasks))
        .route("/api/report", get(api_report))
        .route("/api/stop", post(api_stop))
        .with_state(st);
    axum::serve(listener, app).await?;
    Ok(())
}
