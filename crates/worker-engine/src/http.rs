//! HTTP 薄路由：只做 `Executor` / `Console` 的转接，不直接开事务。
//!
//! 路由与旧 worker 一致（PLAN v3 §6.3）：`/healthz` `/capabilities` `/jobs`
//! `/jobs/{id}` `/attempts/{id}` `/metrics` `/observability/summary` `/results`
//! `/leaderboard` `/ui`；`/flags` 本轮只挂占位（W51 接真实实现）。
//!
//! 红线 3：不出现厂家名。
//! 红线 11：只用安全 Rust（PLAN §11）。

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use rvbench_worker_contract::console;
use rvbench_worker_contract::{
    ApiError, JobRecord, LeaderboardPage, LeaderboardQuery, ObservationSummary, RawJson,
    ResultQuery, ResultsPage, WorkerRegistration, WorkerSubmission, decode, terminal,
};
use serde::Deserialize;
use serde_json::json;

use crate::executor::Executor;

/// worker 的全部 HTTP 路由。
///
/// `/ui` 与 `/assets/rvbench-logo.svg` 来自 `rvbench-worker-webui`（静态资源，红线 16）。
pub fn router(worker: Arc<Executor>) -> Router {
    let metrics_console = worker.console();
    Router::new()
        .route("/healthz", get(healthz))
        .route("/capabilities", get(capabilities))
        .route("/jobs", post(submit).get(list))
        .route("/jobs/{id}", get(job).delete(cancel))
        .route("/attempts/{id}", get(attempt))
        .route("/metrics", get(metrics))
        .route("/observability/summary", get(summary))
        .route("/results", get(results))
        .route("/leaderboard", get(leaderboard))
        .route("/flags", get(flags_placeholder))
        .with_state(worker)
        .merge(rvbench_worker_webui::router())
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .layer(axum::middleware::from_fn_with_state(
            metrics_console,
            console::http_metrics,
        ))
}

async fn healthz() -> Json<serde_json::Value> {
    Json(json!({"ok":true,"service":"rvbench-worker","protocol_version":"1.0.0"}))
}

async fn capabilities(
    State(worker): State<Arc<Executor>>,
) -> Result<Json<WorkerRegistration>, ApiError> {
    Ok(Json(worker.registration().await?))
}

async fn submit(
    State(worker): State<Arc<Executor>>,
    RawJson(value): RawJson,
) -> Result<impl IntoResponse, ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(
            worker
                .admit(decode::<WorkerSubmission>("WorkerSubmission", value)?)
                .await?,
        ),
    ))
}

async fn list(State(worker): State<Arc<Executor>>) -> Result<Json<Vec<JobRecord>>, ApiError> {
    Ok(Json(worker.records().await?))
}

#[derive(Deserialize, Default)]
struct Wait {
    wait: Option<u64>,
}

async fn job(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
    Query(query): Query<Wait>,
) -> Result<Json<JobRecord>, ApiError> {
    let until = Instant::now() + Duration::from_secs(query.wait.unwrap_or(0).min(25));
    loop {
        let record = worker.record(&id).await?;
        if terminal(&record.state) || Instant::now() >= until {
            return Ok(Json(record));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn cancel(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
) -> Result<Json<JobRecord>, ApiError> {
    Ok(Json(worker.cancel(&id).await?))
}

async fn attempt(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
) -> Result<Json<JobRecord>, ApiError> {
    Ok(Json(worker.attempt(&id).await?))
}

async fn metrics(State(worker): State<Arc<Executor>>) -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        worker.console().metrics(),
    )
}

async fn summary(State(worker): State<Arc<Executor>>) -> Json<ObservationSummary> {
    let health = serde_json::from_value(json!({
        "status": "unavailable",
        "errors": ["Historical metrics are available through the manager; standalone execution is independent"],
    }))
    .expect("collection health literal must match the contract");
    Json(worker.console().summary(health))
}

async fn results(
    State(worker): State<Arc<Executor>>,
    Query(query): Query<ResultQuery>,
) -> Result<Json<ResultsPage>, ApiError> {
    Ok(Json(worker.console().results(query)?))
}

async fn leaderboard(
    State(worker): State<Arc<Executor>>,
    Query(query): Query<LeaderboardQuery>,
) -> Result<Json<LeaderboardPage>, ApiError> {
    Ok(Json(worker.console().leaderboard(query)?))
}

/// `/flags` 占位：路由先挂上，行为在 W51（Phase 5.2）替换。
async fn flags_placeholder() -> impl IntoResponse {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "error": "not implemented",
            "note": "GET/POST/DELETE /flags is mounted as a reserved route; W51 installs the flag endpoints here",
        })),
    )
}
